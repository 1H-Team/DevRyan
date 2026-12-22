//! An app that owns a backend it does not host: `serve --spawn --shell`
//! against the real binary, driven by a small headless shell (not a product
//! binary) that listens on `s.sock` in its own directory, hands the edge the
//! key and the discovery token on a descriptor, and answers the edge's rows.
//! This target has its own main (harness = false) so the same executable can
//! also be the scripted server (`--child-server`).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::fd::FromRawFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use devryan_edge::{crypto, shell};
use serde_json::{Value, json};

const KEY: [u8; 32] = [0x5a; 32];
const TOKEN: &str = "discovery-token-for-test";
const PASSWORD: &str = "pw-for-test";
const WAIT: Duration = Duration::from_secs(20);

type Test = fn() -> Result<(), String>;

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn send(stream: &mut UnixStream, value: &Value) -> std::io::Result<()> {
    stream.write_all(format!("{value}\n").as_bytes())
}

fn receive(reader: &mut BufReader<UnixStream>) -> Option<Value> {
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => serde_json::from_str(&line).ok(),
    }
}

// ---- the scripted server -------------------------------------------------

/// Reads its secrets on descriptor 3, listens on `c.sock`, says ready on 4 and
/// answers every request with what it was handed.
fn child_server(args: &[String]) -> ! {
    let flag = |name: &str| args.iter().any(|arg| arg == name);
    // SAFETY: the edge hands the child descriptors 3 (secrets) and 4 (ready) for exactly this use.
    let (mut secrets, mut ready) = unsafe { (std::fs::File::from_raw_fd(3), std::fs::File::from_raw_fd(4)) };
    let mut line = String::new();
    secrets.read_to_string(&mut line).expect("secrets");
    let secrets: Value = serde_json::from_str(&line).expect("secrets JSON");
    let dir = std::env::var("DEVRYAN_EDGE_DIR").expect("DEVRYAN_EDGE_DIR");
    let listener = UnixListener::bind(format!("{dir}/c.sock")).expect("bind");
    if flag("--never-ready") {
        std::thread::sleep(Duration::from_secs(600));
    }
    writeln!(ready, r#"{{"event":"ready"}}"#).expect("ready");
    drop(ready);
    let report = json!({
        "pid": std::process::id(),
        "secrets": secrets,
        "shell": std::env::var("DEVRYAN_EDGE_SHELL").ok(),
        "environment": std::env::vars().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>(),
    })
    .to_string();
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let mut buffer = [0u8; 4096];
        let _ = stream.read(&mut buffer);
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{report}",
            report.len()
        );
    }
    std::process::exit(0);
}

// ---- the headless shell --------------------------------------------------

fn alive(pid: i64) -> bool {
    let state = Command::new("/bin/ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
    let state = String::from_utf8_lossy(&state.stdout).trim().to_owned();
    !state.is_empty() && !state.starts_with('Z')
}

fn wait_until(what: &str, within: Duration, mut done: impl FnMut() -> bool) -> Result<(), String> {
    let deadline = Instant::now() + within;
    while !done() {
        if Instant::now() > deadline {
            return Err(format!("{what} did not happen within {within:?}"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// The app's private directory (0700) with its listening `s.sock`.
struct Home {
    dir: PathBuf,
    listener: UnixListener,
}

impl Home {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("dre-app-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let listener = UnixListener::bind(dir.join(shell::SOCKET_NAME)).unwrap();
        Self { dir, listener }
    }
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        for name in ["s.sock", "c.sock", "e.sock", "k.sock"] {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
        let _ = std::fs::remove_dir(&self.dir);
    }
}

/// The shell's end of the channel once both proofs checked.
struct Peer {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

fn handshake(listener: &UnixListener) -> Result<Peer, String> {
    let deadline = Instant::now() + WAIT;
    listener.set_nonblocking(true).map_err(text)?;
    let mut writer = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            Err(error) => return Err(format!("no edge connected: {error}")),
        }
    };
    writer.set_nonblocking(false).map_err(text)?;
    let mut reader = BufReader::new(writer.try_clone().map_err(text)?);
    let mine = crypto::base64url(&[7u8; 32]);
    send(&mut writer, &json!({ "shell": 1, "nonce": mine })).map_err(text)?;
    let hello = receive(&mut reader).ok_or("no edge hello")?;
    let theirs = hello["nonce"].as_str().ok_or("no edge nonce")?.to_owned();
    if hello["proof"] != json!(shell::proof(&KEY, "edge", &mine, &theirs)) {
        return Err("the edge did not prove the key".into());
    }
    send(&mut writer, &json!({ "proof": shell::proof(&KEY, "shell", &theirs, &mine) })).map_err(text)?;
    Ok(Peer { reader, writer })
}

struct App {
    home: Home,
    edge: Child,
    stdout: BufReader<ChildStdout>,
    peer: Option<Peer>,
}

impl Drop for App {
    fn drop(&mut self) {
        // Never leave anything behind, even when an assertion failed: the watchdog ends the server's group.
        let _ = self.edge.kill();
        let _ = self.edge.wait();
    }
}

fn edge_command(dir: &Path, options: &[&str], backend: &[String]) -> Command {
    // The secrets pipe is the shell's stdin, moved onto the edge's descriptor 3 by /bin/sh.
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "exec \"$0\" \"$@\" 3<&0 </dev/null", env!("CARGO_BIN_EXE_devryan-edge")])
        .args(["serve", "--listen", "127.0.0.1:0", "--spawn", "--secrets-fd", "3", "--stop-grace-ms", "5000", "--upstream-dir"])
        .arg(dir)
        .args(options)
        .arg("--")
        .args(backend)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn scripted(args: &[&str]) -> Vec<String> {
    let me = std::env::current_exe().unwrap().to_string_lossy().into_owned();
    [me, "--child-server".into()].into_iter().chain(args.iter().map(|arg| (*arg).to_owned())).collect()
}

impl App {
    fn launch(backend: &[String]) -> Result<Self, String> {
        let home = Home::new();
        let mut edge = edge_command(&home.dir, &["--shell"], backend).spawn().map_err(text)?;
        let secrets = json!({ "key": crypto::base64(&KEY), "uiPassword": PASSWORD, "browserCdpDiscoveryToken": TOKEN });
        edge.stdin.take().unwrap().write_all(secrets.to_string().as_bytes()).map_err(text)?;
        let stdout = BufReader::new(edge.stdout.take().unwrap());
        let mut app = Self {
            home,
            edge,
            stdout,
            peer: None,
        };
        match handshake(&app.home.listener) {
            Ok(peer) => app.peer = Some(peer),
            Err(error) => return Err(format!("{error}: {}", app.stderr())),
        }
        Ok(app)
    }
    fn stderr(&mut self) -> String {
        let _ = self.edge.kill();
        let mut out = String::new();
        if let Some(mut stderr) = self.edge.stderr.take() {
            let _ = stderr.read_to_string(&mut out);
        }
        out
    }
    /// The edge's next line on stdout.
    fn event(&mut self) -> Result<Value, String> {
        let mut line = String::new();
        self.stdout.read_line(&mut line).map_err(text)?;
        serde_json::from_str(&line).map_err(|error| format!("{error}: {line:?}"))
    }
    fn ready(&mut self) -> Result<Value, String> {
        let ready = self.event()?;
        if ready["event"] != "ready" {
            return Err(format!("not ready: {ready}"));
        }
        Ok(ready)
    }
}

fn get(address: &str, path: &str) -> Result<String, String> {
    let mut stream = TcpStream::connect(address).map_err(text)?;
    write!(stream, "GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n").map_err(text)?;
    let mut out = String::new();
    stream.read_to_string(&mut out).map_err(text)?;
    out.split_once("\r\n\r\n").map(|(_, body)| body.to_owned()).ok_or_else(|| format!("no answer: {out:?}"))
}

fn signal(name: &str, pid: i64) {
    Command::new("/bin/kill").args([name, &pid.to_string()]).stderr(Stdio::null()).status().unwrap();
}

// ---- item 1: what the edge is handed, and hands on -----------------------

fn the_shells_key_and_token_reach_the_server_by_descriptor() -> Result<(), String> {
    let mut app = App::launch(&scripted(&[]))?;
    let ready = app.ready()?;
    let listen = ready["listen"].as_str().unwrap().to_owned();
    // Ready means the edge forwards: the very first request is answered.
    let report: Value = serde_json::from_str(&get(&listen, "/")?).map_err(text)?;
    let expected = json!({ "key": crypto::base64(&KEY), "uiPassword": PASSWORD, "browserCdpDiscoveryToken": TOKEN });
    if report["secrets"] != expected || report["shell"] != "1" {
        return Err(format!("the server was handed {} (shell {})", report["secrets"], report["shell"]));
    }
    if ready["upstream"] != json!(app.home.dir.join("c.sock").display().to_string()) {
        return Err(format!("the server does not listen in the shell's directory: {ready}"));
    }
    // No secret in the server's environment, nor in any process's arguments.
    let environment = report["environment"].to_string();
    let ps = Command::new("/bin/ps").args(["-ww", "-eo", "command="]).output().unwrap();
    let arguments = String::from_utf8_lossy(&ps.stdout).into_owned();
    for secret in [TOKEN, PASSWORD, &crypto::base64(&KEY)] {
        if environment.contains(secret) || arguments.contains(secret) {
            return Err("a secret reached the environment or the arguments".into());
        }
    }
    let pids = [ready["child_pid"].as_i64().unwrap(), ready["watchdog_pid"].as_i64().unwrap()];
    signal("-TERM", i64::from(app.edge.id()));
    let stopped = app.event()?;
    let status = app.edge.wait().map_err(text)?;
    if stopped["event"] != "stopped" || !status.success() {
        return Err(format!("expected a clean stop, got {stopped} and {status}"));
    }
    wait_until("the end of the server and the watchdog", WAIT, || !pids.iter().any(|pid| alive(*pid)))?;
    // The directory is the shell's: the edge removes only its own sockets.
    if app.home.names() != ["s.sock"] {
        return Err(format!("left in the shell's directory: {:?}", app.home.names()));
    }
    Ok(())
}

fn refused_combinations_start_nothing() -> Result<(), String> {
    let run = |options: &[&str], secrets: &str| -> Result<(Option<i32>, String), String> {
        let home = Home::new();
        let mut edge = edge_command(&home.dir, options, &scripted(&["--refused"])).spawn().map_err(text)?;
        let _ = edge.stdin.take().unwrap().write_all(secrets.as_bytes());
        let output = edge.wait_with_output().map_err(text)?;
        Ok((output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned()))
    };
    let key = json!({ "key": crypto::base64(&KEY) }).to_string();
    let token = json!({ "browserCdpDiscoveryToken": TOKEN }).to_string();
    for (options, secrets, reason) in [
        // --spawn alone makes its own directory and key, as before.
        (&[][..], key.as_str(), "--upstream-dir is for --hold and --shell"),
        (&["--shell"][..], token.as_str(), "needs {\"key\":\"<base64>\"} on --secrets-fd"),
        (&["--shell"][..], r#"{"key":"c2hvcnQ="}"#, "must be 32 bytes of base64"),
    ] {
        let (code, stderr) = run(options, secrets)?;
        if code != Some(2) || !stderr.contains(reason) || stderr.contains(TOKEN) {
            return Err(format!("{options:?}: expected {reason:?}, got {code:?} {stderr}"));
        }
    }
    let ps = Command::new("/bin/ps").args(["-ww", "-eo", "command="]).output().unwrap();
    let me = scripted(&["--refused"]).join(" ");
    if String::from_utf8_lossy(&ps.stdout).lines().any(|line| line.trim() == me) {
        return Err("a refused start left a server".into());
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--child-server") {
        child_server(&args);
    }
    let filter = args.iter().skip(1).find(|arg| !arg.starts_with('-'));
    let tests: &[(&str, Test)] = &[
        (
            "the_shells_key_and_token_reach_the_server_by_descriptor",
            the_shells_key_and_token_reach_the_server_by_descriptor,
        ),
        ("refused_combinations_start_nothing", refused_combinations_start_nothing),
    ];
    let (mut ran, mut failed) = (0, 0);
    for (name, test) in tests {
        if filter.is_some_and(|filter| !name.contains(filter.as_str())) {
            continue;
        }
        ran += 1;
        match test() {
            Ok(()) => println!("test {name} ... ok"),
            Err(error) => {
                failed += 1;
                println!("test {name} ... FAILED\n  {error}");
            }
        }
    }
    println!("\napp_shell: {} passed; {failed} failed", ran - failed);
    if failed > 0 {
        std::process::exit(1);
    }
}
