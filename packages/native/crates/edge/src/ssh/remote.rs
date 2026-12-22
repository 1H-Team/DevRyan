//! What is done on a remote once `ssh` is logged in: one fixed command,
//! `sh -s`, with our script on its stdin, and the port forwards. Nothing that
//! was saved, typed or answered is ever part of a command line, and nothing
//! the remote says is taken for more than the few answers known here.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::process::Stdio;
use std::sync::{PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::plain::plain;
use super::process::{Connection, read_lines};
use crate::shell::ShellError;
use crate::{sys, util};

const SCRIPT: &str = include_str!("remote.js");
/// What our one line of the output starts with; a login file may print others.
const MARK: &str = "devryan-ssh:";
/// The most a step on the remote may answer.
const MOST_OUTPUT: u64 = 64 * 1024;
const FIND_TIME: Duration = Duration::from_secs(30);
const START_TIME: Duration = Duration::from_secs(180);
const STOP_TIME: Duration = Duration::from_secs(15);
const FORWARD_TIME: Duration = Duration::from_secs(15);
const HEALTH_TIME: Duration = Duration::from_secs(30);

/// Where a program we need may be that a shell without a login does not look.
const PLACES: &str = "$HOME/.bun/bin:$HOME/.local/bin:$HOME/.npm-global/bin:/usr/local/bin:/opt/homebrew/bin";

/// The managed server on the remote, as this app wants it.
#[derive(Clone, Debug)]
pub struct Managed {
    pub id: String,
    pub port: u16,
    pub version: String,
}

/// What `find` found.
#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    Ready,
    /// Nothing runs there, or an older server of ours; the version we need is installed.
    Absent,
    /// Something listens on the port that is not provably ours.
    NotOurs,
}

/// `value` as JSON that stays one word between single quotes: ASCII, without a quote or a line's end.
fn quoted_json(value: &Value) -> String {
    let mut text = String::new();
    for unit in value.to_string().encode_utf16() {
        match u8::try_from(unit) {
            Ok(byte @ 0x20..=0x7e) if byte != b'\'' => text.push(char::from(byte)),
            _ => text.push_str(&format!("\\u{unit:04x}")),
        }
    }
    text
}

/// The shell's whole input. In braces, so that it runs only once all of it has arrived.
fn script(wish: &Value) -> String {
    format!(
        "{{\nPATH=\"$PATH:{PLACES}\"; export PATH\nsource='{SCRIPT}'\nwish='{}'\n\
         if command -v node >/dev/null 2>&1 && node -e 'process.exit(typeof fetch === \"function\" ? 0 : 1)' >/dev/null 2>&1; then run=node\n\
         elif command -v bun >/dev/null 2>&1; then run=bun\n\
         elif command -v node >/dev/null 2>&1; then printf '\\n%s\\n' '{MARK}{{\"state\":\"old_runtime\",\"installed\":\"'\"$(node --version)\"'\"}}'; exit 0\n\
         else printf '\\n%s\\n' '{MARK}{{\"state\":\"no_runtime\"}}'; exit 0; fi\n\
         printf '%s' \"$wish\" | \"$run\" -e \"$source\"\nexit 0\n}}\n",
        quoted_json(wish)
    )
}

fn unreadable() -> ShellError {
    ShellError::new("ssh_answer_invalid", "the remote's answer cannot be read")
}

/// The state in our line of `output`, and the version it names.
fn answer(output: &[u8]) -> Result<(String, Option<String>), ShellError> {
    let text = String::from_utf8_lossy(output);
    let line = text.lines().rev().find_map(|line| line.strip_prefix(MARK)).ok_or_else(unreadable)?;
    let value: Value = serde_json::from_str(line).map_err(|_| unreadable())?;
    let state = value.get("state").and_then(Value::as_str).ok_or_else(unreadable)?;
    let installed = value.get("installed").and_then(Value::as_str).map(|version| plain(version, 40));
    Ok((state.to_owned(), installed))
}

/// A forward the user saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forward {
    pub id: String,
    /// `-L`, `-R` or `-D`, and what goes with it.
    args: [String; 2],
}

/// Where a tunnel may listen on this computer.
pub fn bind_host(value: Option<&str>) -> Option<&'static str> {
    match value {
        None => Some("127.0.0.1"),
        Some(host) => ["127.0.0.1", "localhost", "0.0.0.0"].into_iter().find(|known| *known == host),
    }
}

pub fn port(value: &Value) -> Option<u16> {
    value.as_u64().and_then(|port| u16::try_from(port).ok()).filter(|port| *port > 0)
}

fn host(value: &str) -> Option<String> {
    if value.parse::<Ipv6Addr>().is_ok() {
        return Some(format!("[{value}]"));
    }
    let named = !value.is_empty() && value.len() <= 255 && !value.starts_with('-') && value.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    named.then(|| value.to_owned())
}

impl Forward {
    /// As the server sends it; `None` when it is not one.
    pub fn read(value: &Value) -> Option<Self> {
        let text = |name: &str| value.get(name).and_then(Value::as_str);
        let here = format!("{}:{}", bind_host(text("localHost"))?, port(&value["localPort"])?);
        let there = || Some(format!("{}:{}", host(text("remoteHost").unwrap_or("127.0.0.1"))?, port(&value["remotePort"])?));
        let args = match text("type")? {
            "local" => ["-L".into(), format!("{here}:{}", there()?)],
            "remote" => ["-R".into(), format!("{}:{here}", there()?)],
            "dynamic" => ["-D".into(), here],
            _ => return None,
        };
        Some(Self {
            id: plain(text("id")?, 100),
            args,
        })
    }

    /// The tunnel to the DevRyan server.
    pub fn main(bind: &str, local: u16, remote: u16) -> Self {
        Self {
            id: "main".into(),
            args: ["-L".into(), format!("{bind}:{local}:127.0.0.1:{remote}")],
        }
    }
}

/// A port that is free now on this computer.
pub fn free_port() -> Result<u16, ShellError> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|listener| listener.local_addr())
        .map(|address| address.port())
        .map_err(|error| ShellError::new("ssh_no_port", format!("no free port: {error}")))
}

/// Whether a DevRyan server answers on `port` here: its health, or that it wants a login.
fn healthy(port: u16) -> bool {
    let time = Duration::from_secs(3);
    let answer = || -> std::io::Result<Vec<u8>> {
        let mut stream = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), time)?;
        stream.set_read_timeout(Some(time))?;
        stream.write_all(format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").as_bytes())?;
        let mut head = vec![0u8; 12];
        stream.read_exact(&mut head)?;
        Ok(head)
    };
    answer().is_ok_and(|head| head.starts_with(b"HTTP/1.1 ") && [&b"200"[..], b"401"].contains(&&head[9..12]))
}

impl Connection {
    /// Runs `ssh` with `args` through this connection. What it wrote, and whether it went well.
    fn step(&self, args: &[&str], input: Vec<u8>, time: Duration, wanted: &dyn Fn() -> bool) -> Result<(Vec<u8>, bool), ShellError> {
        let failed = |error: std::io::Error| ShellError::new("ssh_failed", format!("ssh could not be started: {error}"));
        let mut command = self.through()?;
        command.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = {
            let _starting = sys::DESCRIPTORS.lock().unwrap_or_else(PoisonError::into_inner);
            command.spawn().map_err(failed)?
        };
        let (sender, output) = mpsc::channel();
        if let Some(mut stdin) = child.stdin.take() {
            thread::spawn(move || {
                let mut input = input;
                let _ = stdin.write_all(&input);
                input.fill(0);
            });
        }
        if let Some(stdout) = child.stdout.take() {
            thread::spawn(move || {
                let mut text = Vec::new();
                let _ = stdout.take(MOST_OUTPUT + 1).read_to_end(&mut text);
                let _ = sender.send(text);
            });
        }
        if let Some(stderr) = child.stderr.take() {
            let session = std::sync::Arc::clone(&self.session);
            thread::spawn(move || read_lines(stderr, |line| session.log.add(line)));
        }
        let deadline = Instant::now() + time;
        let outcome = loop {
            match output.recv_timeout(Duration::from_millis(50)) {
                Ok(text) if text.len() as u64 > MOST_OUTPUT => break Err(unreadable()),
                Ok(text) => break Ok(text),
                Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(Vec::new()),
                Err(mpsc::RecvTimeoutError::Timeout) if !wanted() => break Err(ShellError::new("ssh_cancelled", "connecting was cancelled")),
                Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() > deadline => {
                    break Err(ShellError::new("ssh_timeout", "the remote did not answer in time"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        };
        // Its output has ended, so it is about to end too; whatever does not is ended.
        let mut status = child.try_wait().ok().flatten();
        let deadline = Instant::now() + Duration::from_secs(2);
        while status.is_none() && outcome.is_ok() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
            status = child.try_wait().ok().flatten();
        }
        if status.is_none() {
            let _ = sys::kill_group(child.id() as i32, sys::SIGKILL);
            let _ = child.wait();
        }
        Ok((outcome?, status.is_some_and(|status| status.success())))
    }

    fn ask_remote(
        &self,
        managed: &Managed,
        action: &str,
        password: Option<&str>,
        time: Duration,
        wanted: &dyn Fn() -> bool,
    ) -> Result<(String, Option<String>), ShellError> {
        let wish = json!({ "action": action, "id": managed.id, "port": managed.port, "version": managed.version, "password": password });
        // `-T`: no terminal, so nothing of the input comes back.
        let (output, _) = self.step(&["-T", "--", "devryan", "sh -s"], script(&wish).into_bytes(), time, wanted)?;
        answer(&output)
    }

    /// The answers that are the same for every action.
    fn refusal(&self, managed: &Managed, state: &str, installed: Option<String>) -> ShellError {
        let needed = &managed.version;
        match state {
            "not_installed" => ShellError::new(
                "ssh_devryan_missing",
                match installed {
                    Some(version) => format!("the remote has DevRyan {version}; this app needs {needed}. Install that version there, then connect again"),
                    None => format!("DevRyan is not installed on the remote. Install DevRyan {needed} there, then connect again"),
                },
            ),
            "no_runtime" => ShellError::new(
                "ssh_devryan_missing",
                format!("the remote has neither Node.js nor Bun. Install one of them and DevRyan {needed} there, then connect again"),
            ),
            "old_runtime" => ShellError::new(
                "ssh_devryan_missing",
                format!(
                    "the remote's Node.js ({}) is too old. Install Node.js 22.13 or newer and DevRyan {needed} there, then connect again",
                    installed.unwrap_or_default()
                ),
            ),
            "platform" => ShellError::new("ssh_platform", "DevRyan runs on Linux and macOS remotes only"),
            "not_ours" => ShellError::new("ssh_not_ours", "another program uses the remote's port"),
            "failed" => ShellError::new("ssh_server_failed", "the DevRyan server on the remote could not be started"),
            _ => unreadable(),
        }
    }

    pub fn find(&self, managed: &Managed, wanted: &dyn Fn() -> bool) -> Result<Found, ShellError> {
        let (state, installed) = self.ask_remote(managed, "find", None, FIND_TIME, wanted)?;
        match state.as_str() {
            "ready" => Ok(Found::Ready),
            "absent" => Ok(Found::Absent),
            "not_ours" => Ok(Found::NotOurs),
            other => Err(self.refusal(managed, other, installed)),
        }
    }

    /// Starts the server; true when it was started, false when one of ours was there meanwhile.
    pub fn start(&self, managed: &Managed, password: &str, wanted: &dyn Fn() -> bool) -> Result<bool, ShellError> {
        let password = (!password.is_empty()).then_some(password);
        let (state, installed) = self.ask_remote(managed, "start", password, START_TIME, wanted)?;
        match state.as_str() {
            "started" => Ok(true),
            "ready" => Ok(false),
            other => Err(self.refusal(managed, other, installed)),
        }
    }

    /// Stops a server that proves to be ours; false when it did not.
    pub fn stop(&self, managed: &Managed) -> bool {
        self.ask_remote(managed, "stop", None, STOP_TIME, &|| true)
            .is_ok_and(|(state, _)| state == "stopped")
    }

    pub fn forward(&self, forward: &Forward, wanted: &dyn Fn() -> bool) -> Result<(), ShellError> {
        let [option, value] = &forward.args;
        match self.step(&["-O", "forward", option, value, "--", "devryan"], Vec::new(), FORWARD_TIME, wanted)? {
            (_, true) => Ok(()),
            (_, false) => Err(ShellError::new("ssh_forward_failed", format!("ssh could not open the tunnel {}", forward.id))),
        }
    }

    /// Waits until the server answers through the tunnel on `port`.
    pub fn wait_healthy(&mut self, port: u16, wanted: &dyn Fn() -> bool) -> Result<(), ShellError> {
        let deadline = Instant::now() + HEALTH_TIME;
        while !healthy(port) {
            if !wanted() {
                return Err(ShellError::new("ssh_cancelled", "connecting was cancelled"));
            }
            if let Some(reason) = self.ended() {
                return Err(reason);
            }
            if Instant::now() > deadline {
                return Err(ShellError::new("ssh_no_server", "no DevRyan server answers through the tunnel"));
            }
            thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }
}

/// The ports a managed server of `id` may have when none was saved: always the
/// same, so a server that kept running is found again.
pub fn usual_ports(id: &str) -> [u16; 3] {
    let hash = crate::crypto::hmac_sha256(b"devryan-ssh-port", id.as_bytes());
    [0, 2, 4].map(|at| 20_000 + u16::from_be_bytes([hash[at], hash[at + 1]]) % 30_000)
}

/// Says in the edge's log what happened to a remote; no name, address or text of the remote's.
pub fn log(event: &str, code: Option<&str>) {
    util::log_event(&json!({ "event": event, "code": code }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wish_stays_between_its_quotes() {
        assert!(!SCRIPT.contains('\''));
        let wish = json!({ "id": "it's\n$(x) `y` \\ é 😀", "password": "'; rm" });
        let text = quoted_json(&wish);
        assert!(text.is_ascii() && !text.contains(['\'', '\n']));
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), wish);
        assert!(MOST_OUTPUT > 0 && script(&wish).ends_with("exit 0\n}\n"));
    }

    #[test]
    fn only_our_line_is_an_answer() {
        assert_eq!(answer(b"Welcome\ndevryan-ssh:{\"state\":\"ready\"}\nbye\n").unwrap(), ("ready".into(), None));
        let odd = answer(b"devryan-ssh:{\"state\":\"not_installed\",\"installed\":\"1.0\\u001b[2J\\n\"}").unwrap();
        assert_eq!(odd.1.unwrap(), "1.0[2J");
        for wrong in [
            &b""[..],
            b"ready",
            b"devryan-ssh:",
            b"devryan-ssh:[]",
            b"devryan-ssh:{\"state\":7}",
            b"devryan-ssh:{\"state\":\"ready\"",
            b"\xff\xfe",
        ] {
            assert_eq!(answer(wrong).unwrap_err().code, "ssh_answer_invalid");
        }
    }

    #[test]
    fn a_forward_is_three_known_things_and_two_ports() {
        let read = |value: Value| Forward::read(&value).map(|forward| forward.args.join(" "));
        let local = json!({ "id": "a", "type": "local", "localPort": 1, "remoteHost": "db.lan", "remotePort": 2 });
        let with = |name: &str, value: Value| {
            let mut forward = local.clone();
            forward[name] = value;
            read(forward)
        };
        assert_eq!(read(local.clone()).unwrap(), "-L 127.0.0.1:1:db.lan:2");
        assert_eq!(with("type", json!("remote")).unwrap(), "-R db.lan:2:127.0.0.1:1");
        assert_eq!(with("type", json!("dynamic")).unwrap(), "-D 127.0.0.1:1");
        assert_eq!(with("remoteHost", json!("::1")).unwrap(), "-L 127.0.0.1:1:[::1]:2");
        for (name, value) in [
            ("remoteHost", json!("a:1 -oX")),
            ("remoteHost", json!("-x")),
            ("remoteHost", json!("")),
            ("localHost", json!("192.0.2.1")),
            ("localPort", json!(0)),
            ("remotePort", json!(70000)),
            ("localPort", json!("1")),
            ("type", json!("tun")),
        ] {
            assert_eq!(with(name, value.clone()), None, "{name} {value}");
        }
    }

    #[test]
    fn a_server_that_kept_running_is_looked_for_where_it_was() {
        assert_eq!(usual_ports("one"), usual_ports("one"));
        assert!(usual_ports("one").iter().all(|port| (20_000..50_000).contains(port)));
    }
}
