//! An app that owns a backend it does not host: `serve --spawn --shell`
//! against the real binary, driven by a small headless shell (not a product
//! binary) that listens on `s.sock` in its own directory, hands the edge the
//! key and the discovery token on a descriptor, and answers the edge's rows.
//! This target has its own main (harness = false) so the same executable can
//! also be the scripted server (`--child-server`).

#[path = "common/link.rs"]
mod link;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::fd::FromRawFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use devryan_edge::{crypto, relay, shell};
use link::{Peer, WAIT, server_handshake, shell_handshake};
use serde_json::{Value, json};

const KEY: [u8; 32] = [0x5a; 32];
const TOKEN: &str = "discovery-token-for-test";
const PASSWORD: &str = "pw-for-test";
/// One of the server's launch secrets (`environment`), and a setting that is none.
const LAUNCH_SECRET: &str = "launch-secret-for-test";
const PLAIN: &str = "plain-setting-for-test";

type Test = fn() -> Result<(), String>;

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

// ---- the scripted server -------------------------------------------------

/// Reads its secrets on descriptor 3, connects to the relay, listens on
/// `c.sock`, says ready on 4 and answers every request with what it was handed.
/// It grants the shell's `server.stop` and exits by itself, with code 0. On
/// `openCode.restart` it loses its link and connects again, or not with `--no-relink`.
/// With `--bad-line` a line that is no message breaks the link. `--flood` fills stderr.
/// `--slow-stop` takes a while to stop; `--mute-stop` stops, but its answer is lost.
/// `--lost-refusal` refuses to stop, but its answer is lost; later it exits with 0 all the same.
/// On SIGTERM it dies as any program does; `--release-on-term` calls the shell
/// first, as the real server releases its browser leases.
fn child_server(args: &[String]) -> ! {
    let flag = |name: &str| args.iter().any(|arg| arg == name);
    // SAFETY: the edge hands the child descriptors 3 (secrets) and 4 (ready) for exactly this use.
    let (mut secrets, mut ready) = unsafe { (std::fs::File::from_raw_fd(3), std::fs::File::from_raw_fd(4)) };
    let mut line = String::new();
    secrets.read_to_string(&mut line).expect("secrets");
    let secrets: Value = serde_json::from_str(&line).expect("secrets JSON");
    let dir = std::env::var("DEVRYAN_EDGE_DIR").expect("DEVRYAN_EDGE_DIR");
    let key = crypto::base64_decode(secrets["key"].as_str().expect("key")).expect("base64");
    let link = UnixStream::connect(Path::new(&dir).join(relay::SOCKET_NAME)).expect("k.sock");
    let mut link = server_handshake(link, &key).expect("the relay");
    if flag("--release-on-term") {
        devryan_edge::sys::install_stop_handler();
        let mut writer = Peer::new(link.writer.try_clone().expect("clone"));
        std::thread::spawn(move || {
            while !devryan_edge::sys::stop_requested() {
                std::thread::sleep(Duration::from_millis(5));
            }
            writer.send(json!({ "id": 1, "method": "browserLease.release", "params": { "leaseId": "l" } }));
        });
    }
    if flag("--flood") {
        // Nobody reads the edge's stderr: this fills its pipe, then blocks.
        std::thread::spawn(|| while std::io::stderr().write_all(&[b'.'; 4096]).is_ok() {});
    }
    let bad_line = flag("--bad-line");
    let (no_relink, relay_dir) = (flag("--no-relink"), dir.clone());
    let lost_refusal = flag("--lost-refusal");
    let (slow_stop, mute_stop) = (flag("--slow-stop"), flag("--mute-stop"));
    std::thread::spawn(move || {
        loop {
            let Some(message) = link.try_recv(Duration::from_secs(600)) else { return };
            if message["method"] == "server.stop" && lost_refusal {
                link.close();
                let stream = UnixStream::connect(Path::new(&relay_dir).join(relay::SOCKET_NAME)).expect("k.sock again");
                let _link = server_handshake(stream, &key).expect("the relay again");
                std::thread::sleep(Duration::from_millis(1_500));
                std::process::exit(0);
            }
            if message["method"] == "server.stop" {
                if slow_stop {
                    std::thread::sleep(Duration::from_millis(1_500));
                }
                if mute_stop {
                    link.close();
                } else {
                    link.send(json!({ "id": message["id"], "result": null }));
                }
                std::process::exit(0);
            }
            if message["method"] == "openCode.isReady" {
                link.send(json!({ "id": message["id"], "result": true }));
            }
            if message["method"] == "openCode.restart" {
                if bad_line {
                    link.writer.write_all(b"no message\n").expect("a line");
                    assert_eq!(link.try_recv(WAIT), None);
                }
                link.close();
                if no_relink {
                    return;
                }
                let stream = UnixStream::connect(Path::new(&relay_dir).join(relay::SOCKET_NAME)).expect("k.sock again");
                link = server_handshake(stream, &key).expect("the relay again");
                continue;
            }
            // The SSH remotes: this server passes the app's wish on to the edge, and the answer back.
            if message["method"] == "sshRemotes.connect" {
                let id = message["id"].as_u64().expect("an id") + 1000;
                link.send(json!({ "id": id, "method": message["params"]["row"], "params": message["params"]["params"] }));
            }
            if let Some(id) = message["id"].as_u64().filter(|id| *id > 1000 && message["method"].is_null()) {
                let mut answer = message.clone();
                answer["id"] = json!(id - 1000);
                link.send(answer);
            }
            // The shell answered the release: the scripted shutdown is over.
            if message["id"] == 1 && message["method"].is_null() {
                std::process::exit(if message["result"] == true { 0 } else { 9 });
            }
        }
    });
    let listener = UnixListener::bind(format!("{dir}/c.sock")).expect("bind");
    if flag("--never-ready") {
        std::thread::sleep(Duration::from_secs(600));
    }
    writeln!(ready, r#"{{"event":"phase","phase":"application_import"}}"#).expect("a phase");
    if flag("--start-fails") {
        writeln!(
            ready,
            r#"{{"event":"failed","code":"bundle_rebind_failed","message":"The bundle does not verify"}}"#
        )
        .expect("why");
        std::process::exit(1);
    }
    if flag("--strange-lines") {
        for line in [r#"{"event":"failed","code":"x","message":"\ud83d"}"#, "7", "no message", r#"{"event":"other"}"#] {
            writeln!(ready, "{line}").expect("a line");
        }
        writeln!(ready, r#"{{"event":"phase","phase":"after"}}"#).expect("a phase");
    }
    if flag("--half-line") {
        write!(ready, r#"{{"event":"failed","code":"x","mess"#).expect("half a line");
        std::process::exit(1);
    }
    while flag("--phase-flood") {
        writeln!(ready, r#"{{"event":"phase","phase":"again"}}"#).expect("a phase");
        std::thread::sleep(Duration::from_millis(5));
    }
    if flag("--start-dies") {
        std::process::exit(7);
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
        for name in ["s.sock", "c.sock", "e.sock", "k.sock", "a.sock"] {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
        let _ = std::fs::remove_dir(&self.dir);
    }
}

fn handshake(listener: &UnixListener) -> Result<Peer, String> {
    let deadline = Instant::now() + WAIT;
    listener.set_nonblocking(true).map_err(text)?;
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            Err(error) => return Err(format!("no edge connected: {error}")),
        }
    };
    stream.set_nonblocking(false).map_err(text)?;
    shell_handshake(stream, &KEY)
}

struct App {
    home: Home,
    edge: Child,
    stdout: BufReader<ChildStdout>,
    peer: Option<Peer>,
    /// The phases `ready` went past.
    phases: Vec<String>,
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
        .args([
            "serve",
            "--listen",
            "127.0.0.1:0",
            "--spawn",
            "--secrets-fd",
            "3",
            "--stop-grace-ms",
            "5000",
            "--upstream-dir",
        ])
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
    [me, "--child-server".into()]
        .into_iter()
        .chain(args.iter().map(|arg| (*arg).to_owned()))
        .collect()
}

impl App {
    fn launch(backend: &[String]) -> Result<Self, String> {
        Self::launch_with(&["--shell"], None, backend)
    }
    /// As `launch`, with `user` as the server's HOME.
    fn launch_in(user: Option<&Path>, backend: &[String]) -> Result<Self, String> {
        Self::launch_with(&["--shell"], user, backend)
    }
    fn launch_with(options: &[&str], user: Option<&Path>, backend: &[String]) -> Result<Self, String> {
        let home = Home::new();
        let mut command = edge_command(&home.dir, options, backend);
        if let Some(user) = user {
            for (name, _) in std::env::vars_os() {
                if ["DEVRYAN_", "OPENCHAMBER_", "OPENCODE_", "XDG_"]
                    .iter()
                    .any(|own| name.to_string_lossy().starts_with(own))
                {
                    command.env_remove(name);
                }
            }
            command
                .env("HOME", user)
                .env("SHELL", "/bin/sh")
                .stderr(std::fs::File::create(user.join("stderr.txt")).map_err(text)?);
        }
        // Left over from the app's own launcher: the server must not wait for it.
        command.env("DEVRYAN_LAUNCH_SECRETS", "ipc").env("ACME_SETTING", PLAIN);
        let mut edge = command.spawn().map_err(text)?;
        let environment = json!({ "ACME_TOKEN": LAUNCH_SECRET });
        let mut secrets = json!({ "key": crypto::base64(&KEY), "browserCdpDiscoveryToken": TOKEN, "environment": environment });
        // The app sets no UI password for its own window's server.
        if user.is_none() {
            secrets["uiPassword"] = json!(PASSWORD);
        }
        edge.stdin.take().unwrap().write_all(secrets.to_string().as_bytes()).map_err(text)?;
        let stdout = BufReader::new(edge.stdout.take().unwrap());
        let mut app = Self {
            home,
            edge,
            stdout,
            peer: None,
            phases: Vec::new(),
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
    /// The edge's exit, waited for no longer than `WAIT`.
    fn end(&mut self) -> Result<std::process::ExitStatus, String> {
        wait_until("the edge's end", WAIT, || self.edge.try_wait().is_ok_and(|status| status.is_some()))?;
        self.edge.wait().map_err(text)
    }
    fn ready(&mut self) -> Result<Value, String> {
        let ready = loop {
            let event = self.event()?;
            if event["event"] != "server-phase" {
                break event;
            }
            self.phases.push(event["phase"].as_str().unwrap_or_default().to_owned());
        };
        if ready["event"] != "ready" {
            return Err(format!("not ready: {ready}"));
        }
        Ok(ready)
    }
}

fn get(address: &str, path: &str) -> Result<String, String> {
    get_with(address, path, "")
}

fn get_with(address: &str, path: &str, headers: &str) -> Result<String, String> {
    let mut stream = TcpStream::connect(address).map_err(text)?;
    write!(stream, "GET {path} HTTP/1.1\r\nHost: {address}\r\n{headers}Connection: close\r\n\r\n").map_err(text)?;
    let mut out = String::new();
    stream.read_to_string(&mut out).map_err(text)?;
    out.split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .ok_or_else(|| format!("no answer: {out:?}"))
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
    let environment = json!({ "ACME_TOKEN": LAUNCH_SECRET });
    let expected = json!({ "key": crypto::base64(&KEY), "uiPassword": PASSWORD, "browserCdpDiscoveryToken": TOKEN, "environment": environment });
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
    for secret in [TOKEN, PASSWORD, LAUNCH_SECRET, &crypto::base64(&KEY)] {
        if environment.contains(secret) || arguments.contains(secret) {
            return Err("a secret reached the environment or the arguments".into());
        }
    }
    let pids = [ready["child_pid"].as_i64().unwrap(), ready["watchdog_pid"].as_i64().unwrap()];
    shown(i64::from(app.edge.id()), true)?;
    shown(pids[0], true)?;
    // The watchdog starts with nothing at all.
    shown(pids[1], false)?;
    signal("-TERM", i64::from(app.edge.id()));
    let stopped = app.event()?;
    let status = app.edge.wait().map_err(text)?;
    if stopped["event"] != "stopped" || !status.success() {
        return Err(format!("expected a clean stop, got {stopped} and {status}"));
    }
    // The directory is the shell's: the edge removes only its own sockets.
    gone(&app, &pids)
}

/// Another process's look at the environment `pid` was started with: no secret, and whether the plain setting is there.
fn shown(pid: i64, plain: bool) -> Result<(), String> {
    let seen = if cfg!(target_os = "linux") {
        String::from_utf8_lossy(&std::fs::read(format!("/proc/{pid}/environ")).map_err(text)?).into_owned()
    } else {
        let ps = Command::new("/bin/ps").args(["-E", "-ww", "-o", "command=", "-p", &pid.to_string()]).output();
        String::from_utf8_lossy(&ps.map_err(text)?.stdout).into_owned()
    };
    if seen.contains(PLAIN) != plain || [TOKEN, PASSWORD, LAUNCH_SECRET].iter().any(|secret| seen.contains(secret)) {
        return Err(format!("process {pid} shows a secret, or not what was looked for"));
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
    let numbers = json!({ "key": crypto::base64(&KEY), "environment": { "ACME_TOKEN": 7 } }).to_string();
    for (options, secrets, reason) in [
        // --spawn alone makes its own directory and key, as before.
        (&[][..], key.as_str(), "--upstream-dir is for --hold and --shell"),
        (&["--relink-timeout-ms", "1"][..], key.as_str(), "--relink-timeout-ms is for --spawn --shell"),
        (&["--shell"][..], token.as_str(), "needs {\"key\":\"<base64>\"} on --secrets-fd"),
        (&["--shell"][..], r#"{"key":"c2hvcnQ="}"#, "must be 32 bytes of base64"),
        (&["--shell"][..], numbers.as_str(), "environment on --secrets-fd must be an object of strings"),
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

/// The app hears which phase the start is in and, when it fails, the server's own code and message.
fn a_start_reports_its_phase_and_why_it_failed() -> Result<(), String> {
    for (mode, code, message) in [
        ("--start-fails", "bundle_rebind_failed", "The bundle does not verify"),
        ("--start-dies", "server_not_ready", "the child exited before it was ready (exit code 7)"),
        ("--half-line", "server_not_ready", "the child exited before it was ready (exit code 1)"),
    ] {
        let mut app = App::launch(&scripted(&[mode]))?;
        let (phase, failed) = (app.event()?, app.event()?);
        let status = app.edge.wait().map_err(text)?;
        if phase != json!({ "event": "server-phase", "phase": "application_import" })
            || failed != json!({ "event": "start-failed", "code": code, "message": message })
            || status.code() != Some(2)
        {
            return Err(format!("{mode}: got {phase}, {failed} and {status}"));
        }
        gone(&app, &[])?;
    }
    Ok(())
}

/// Only the ready line says ready: not one that cannot be parsed, nor another event.
fn a_line_that_is_not_the_ready_line_is_passed_over() -> Result<(), String> {
    let mut app = App::launch(&scripted(&["--strange-lines"]))?;
    app.ready()?;
    if app.phases != ["application_import", "after"] {
        return Err(format!("ready came before the ready line: {:?}", app.phases));
    }
    Ok(())
}

/// A server that reports phases without end is still given up in time, and still stopped.
fn a_flood_of_phases_holds_up_no_limit_and_no_stop() -> Result<(), String> {
    for (options, reason) in [
        (&["--shell", "--ready-timeout-ms", "500"][..], "the child was not ready within 500 ms"),
        (&["--shell"][..], "stopped by a signal before the child was ready"),
    ] {
        let mut app = App::launch_with(options, None, &scripted(&["--phase-flood"]))?;
        app.event()?;
        if options.len() == 1 {
            signal("-TERM", i64::from(app.edge.id()));
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let end = loop {
            let event = app.event()?;
            if event["event"] != "server-phase" {
                break event;
            }
            if Instant::now() > deadline {
                return Err(format!("still waiting, not ended by {reason:?}"));
            }
        };
        if end != json!({ "event": "start-failed", "code": "server_not_ready", "message": reason }) || app.end()?.code() != Some(2) {
            return Err(format!("expected {reason:?}, got {end}"));
        }
        gone(&app, &[])?;
    }
    Ok(())
}

// ---- item 2: a stop the app asks for ------------------------------------

fn gone(app: &App, pids: &[i64]) -> Result<(), String> {
    wait_until("the end of the server and the watchdog", WAIT, || !pids.iter().any(|pid| alive(*pid)))?;
    if app.home.names() != ["s.sock"] {
        return Err(format!("left in the shell's directory: {:?}", app.home.names()));
    }
    Ok(())
}

fn pids(ready: &Value) -> [i64; 2] {
    [ready["child_pid"].as_i64().unwrap(), ready["watchdog_pid"].as_i64().unwrap()]
}

fn a_stop_the_server_grants_ends_the_edge_cleanly() -> Result<(), String> {
    let mut app = App::launch(&scripted(&[]))?;
    let ready = app.ready()?;
    let peer = app.peer.as_mut().unwrap();
    peer.send(json!({ "id": 1, "method": "server.stop", "params": null }));
    let answer = peer.recv();
    if answer != json!({ "id": 1, "result": null }) {
        return Err(format!("unexpected answer: {answer}"));
    }
    // No `child-exited`: the next line is `stopped`, and the code is 0.
    let stopped = app.event()?;
    let status = app.edge.wait().map_err(text)?;
    if stopped["event"] != "stopped" || stopped["child"] != "exit code 0" || !status.success() {
        return Err(format!("expected a clean stop, got {stopped} and {status}"));
    }
    gone(&app, &pids(&ready))
}

/// A stop that was asked for and carried out is a clean end, whether or not the app heard so.
fn a_stop_whose_answer_the_app_does_not_get_is_still_clean() -> Result<(), String> {
    for (mode, cancels) in [("--slow-stop", true), ("--mute-stop", false)] {
        let mut app = App::launch(&scripted(&[mode]))?;
        let ready = app.ready()?;
        let peer = app.peer.as_mut().unwrap();
        peer.send(json!({ "id": 1, "method": "server.stop" }));
        if cancels {
            std::thread::sleep(Duration::from_millis(300));
            peer.send(json!({ "id": 1, "cancel": true }));
        }
        let stopped = app.event()?;
        let status = app.edge.wait().map_err(text)?;
        if stopped["event"] != "stopped" || stopped["child"] != "exit code 0" || !status.success() {
            return Err(format!("{mode}: expected a clean stop, got {stopped} and {status}"));
        }
        gone(&app, &pids(&ready))?;
    }
    Ok(())
}

/// The server went on for longer than a stop may take: its exit is not that stop.
fn an_exit_long_after_an_unanswered_stop_is_no_clean_end() -> Result<(), String> {
    let options = ["--shell", "--relink-timeout-ms", "500"];
    let mut app = App::launch_with(&options, None, &scripted(&["--lost-refusal"]))?;
    let ready = app.ready()?;
    app.peer.as_mut().unwrap().send(json!({ "id": 1, "method": "server.stop" }));
    let (exited, stopped) = (app.event()?, app.event()?);
    let status = app.edge.wait().map_err(text)?;
    if exited["event"] != "child-exited" || stopped["event"] != "stopped" || status.code() != Some(3) {
        return Err(format!("expected child-exited, stopped and 3, got {exited}, {stopped} and {status}"));
    }
    gone(&app, &pids(&ready))
}

fn a_server_the_edge_stops_can_still_call_the_app() -> Result<(), String> {
    let mut app = App::launch(&scripted(&["--release-on-term"]))?;
    let ready = app.ready()?;
    signal("-TERM", i64::from(app.edge.id()));
    let peer = app.peer.as_mut().unwrap();
    let call = peer.recv();
    if call["method"] != "browserLease.release" {
        return Err(format!("unexpected call: {call}"));
    }
    peer.send(json!({ "id": call["id"], "result": true }));
    let stopped = app.event()?;
    if stopped["child"] != "exit code 0" {
        return Err(format!("the server's shutdown did not finish: {stopped}"));
    }
    app.edge.wait().map_err(text)?;
    gone(&app, &pids(&ready))
}

// ---- item 3: an end that dies --------------------------------------------

fn an_app_that_dies_takes_the_edge_and_the_server_with_it() -> Result<(), String> {
    let mut app = App::launch(&scripted(&[]))?;
    let ready = app.ready()?;
    app.peer.take().unwrap().close();
    let (closed, stopped) = (app.event()?, app.event()?);
    let status = app.edge.wait().map_err(text)?;
    if closed["event"] != "shell-closed" || stopped["event"] != "stopped" || !status.success() {
        return Err(format!("expected shell-closed and stopped, got {closed}, {stopped} and {status}"));
    }
    gone(&app, &pids(&ready))
}

/// An app removes `s.sock` once its edge is connected; then nothing keeps the directory of one that died.
fn an_app_that_dies_leaves_no_directory() -> Result<(), String> {
    let mut app = App::launch(&scripted(&[]))?;
    app.ready()?;
    std::fs::remove_file(app.home.dir.join(shell::SOCKET_NAME)).map_err(text)?;
    app.peer.take().unwrap().close();
    app.end()?;
    if app.home.dir.exists() {
        return Err(format!("the directory stayed with {:?}", app.home.names()));
    }
    Ok(())
}

/// SIGSTOP stands in for a server whose event loop is blocked.
fn an_app_that_dies_beside_a_server_that_hangs_takes_it_along() -> Result<(), String> {
    let mut app = App::launch(&scripted(&[]))?;
    let ready = app.ready()?;
    signal("-STOP", pids(&ready)[0]);
    let mut peer = app.peer.take().unwrap();
    for at in 0..20_000 {
        peer.writer
            .write_all(format!("{}\n", json!({ "push": "window.focused", "value": at % 2 == 0 })).as_bytes())
            .map_err(|error| format!("the edge does not read the app: {error}"))?;
    }
    peer.close();
    let (closed, stopped) = (app.event()?, app.event()?);
    let status = app.edge.wait().map_err(text)?;
    if closed["event"] != "shell-closed" || stopped["event"] != "stopped" || !status.success() {
        return Err(format!("expected shell-closed and stopped, got {closed}, {stopped} and {status}"));
    }
    gone(&app, &pids(&ready))
}

fn an_app_that_dies_during_the_start_leaves_nothing() -> Result<(), String> {
    let mut app = App::launch(&scripted(&["--never-ready"]))?;
    let me = scripted(&["--never-ready"]).join(" ");
    let running = || {
        let ps = Command::new("/bin/ps").args(["-ww", "-eo", "command="]).output().unwrap();
        String::from_utf8_lossy(&ps.stdout).lines().any(|line| line.trim() == me)
    };
    wait_until("the server's start", WAIT, running)?;
    app.peer.take().unwrap().close();
    wait_until("the edge's end", WAIT, || app.edge.try_wait().unwrap().is_some())?;
    let status = app.edge.wait().map_err(text)?;
    let stderr = app.stderr();
    if status.code() != Some(2) || !stderr.contains("the shell went away") {
        return Err(format!("expected a refusal, got {status} {stderr}"));
    }
    wait_until("the server's end", WAIT, || !running())
}

/// The watchdog and the edge write to the app's pipe; nobody reads it any more.
fn an_app_that_dies_with_its_edge_leaves_no_server() -> Result<(), String> {
    an_edge_dies_unread(&[], true)
}

/// The app lives, holds the pipe and does not read it: it is full when the watchdog writes.
fn an_edge_that_dies_behind_a_full_log_leaves_no_server() -> Result<(), String> {
    // With a path in its arguments that `ps` spells in escapes unless it is asked for UTF-8.
    an_edge_dies_unread(&["--flood", "/Users/josé"], false)
}

fn an_edge_dies_unread(mode: &[&str], closed: bool) -> Result<(), String> {
    let mut app = App::launch(&scripted(mode))?;
    let ready = app.ready()?;
    std::thread::sleep(FLOODED);
    if closed {
        drop(app.edge.stderr.take());
    }
    signal("-KILL", i64::from(app.edge.id()));
    app.edge.wait().map_err(text)?;
    let left = wait_until("the end of the server and the watchdog", WAIT, || !pids(&ready).iter().any(|pid| alive(*pid)));
    if left.is_err() {
        signal("-KILL", pids(&ready)[0]);
    }
    left
}

fn an_app_whose_edge_dies_hears_it_and_starts_again() -> Result<(), String> {
    let mut app = App::launch(&scripted(&[]))?;
    let ready = app.ready()?;
    signal("-KILL", i64::from(app.edge.id()));
    // The channel's end and the edge's exit both tell the app.
    if let Some(message) = app.peer.as_mut().unwrap().try_recv(WAIT) {
        return Err(format!("expected the channel's end, got {message}"));
    }
    app.edge.wait().map_err(text)?;
    // The next start needs nothing from the first: its own directory, at once.
    let mut again = App::launch(&scripted(&[]))?;
    let second = again.ready()?;
    get(second["listen"].as_str().unwrap(), "/")?;
    wait_until("the end of the first server and its watchdog", WAIT, || {
        !pids(&ready).iter().any(|pid| alive(*pid))
    })?;
    get(second["listen"].as_str().unwrap(), "/")?;
    again.peer.as_mut().unwrap().send(json!({ "id": 1, "method": "server.stop" }));
    again.edge.wait().map_err(text)?;
    gone(&again, &pids(&second))
}

/// The server and the edge both live; only what ties them is gone.
fn a_lost_link_is_repaired_and_costs_the_server_nothing() -> Result<(), String> {
    a_link_is_repaired(&[])
}

fn a_broken_link_is_repaired_though_nobody_reads_the_log() -> Result<(), String> {
    a_link_is_repaired(&["--bad-line", "--flood"])
}

/// Long enough for `--flood` to fill the pipes.
const FLOODED: Duration = Duration::from_secs(1);

fn a_link_is_repaired(mode: &[&str]) -> Result<(), String> {
    let mut app = App::launch(&scripted(mode))?;
    let ready = app.ready()?;
    std::thread::sleep(FLOODED);
    let peer = app.peer.as_mut().unwrap();
    peer.send(json!({ "id": 1, "method": "openCode.restart" }));
    let answer = peer.recv();
    if answer["error"]["code"] != "shell_server_gone" {
        return Err(format!("unexpected answer: {answer}"));
    }
    let mut id = 1;
    wait_until("the server's new link", WAIT, || {
        id += 1;
        peer.send(json!({ "id": id, "method": "openCode.isReady" }));
        peer.recv()["result"] == true
    })?;
    peer.send(json!({ "id": id + 1, "method": "server.stop" }));
    peer.recv();
    let stopped = app.event()?;
    let status = app.edge.wait().map_err(text)?;
    if stopped["event"] != "stopped" || !status.success() {
        return Err(format!("expected a clean stop, got {stopped} and {status}"));
    }
    gone(&app, &pids(&ready))
}

fn a_link_that_stays_lost_ends_the_server_and_the_edge() -> Result<(), String> {
    let options = ["--shell", "--relink-timeout-ms", "500"];
    let mut app = App::launch_with(&options, None, &scripted(&["--no-relink"]))?;
    let ready = app.ready()?;
    app.peer.as_mut().unwrap().send(json!({ "id": 1, "method": "openCode.restart" }));
    let (unlinked, stopped) = (app.event()?, app.event()?);
    let status = app.edge.wait().map_err(text)?;
    if unlinked["event"] != "server-unlinked" || stopped["event"] != "stopped" || status.code() != Some(3) {
        return Err(format!("expected server-unlinked, stopped and 3, got {unlinked}, {stopped} and {status}"));
    }
    gone(&app, &pids(&ready))
}

// ---- item 5: the real server, without Electron ----------------------------

/// A user's home for the real server, removed at the end.
struct UserHome(PathBuf);

impl UserHome {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("devryan-app-shell-{}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        // Only the login shell knows where this user keeps DevRyan's data. It writes down what it was
        // started with, and names a secret that the app sends too.
        std::fs::write(
            dir.join(".profile"),
            "echo hello\n/usr/bin/env > \"$HOME/shell-started-with\"\nexport DEVRYAN_DATA_DIR=\"$HOME/shell-data\" CANARY=canary-value ACME_TOKEN=from-the-shell\n",
        )
        .unwrap();
        Self(dir.canonicalize().unwrap())
    }
    /// Whether a process started with this home as its argument still runs.
    fn in_use(&self) -> bool {
        let ps = Command::new("/bin/ps").args(["-ww", "-eo", "command="]).output().unwrap();
        String::from_utf8_lossy(&ps.stdout).contains(self.0.to_str().unwrap())
    }
    fn stderr(&self) -> String {
        std::fs::read_to_string(self.0.join("stderr.txt")).unwrap_or_default()
    }
}

impl Drop for UserHome {
    fn drop(&mut self) {
        // After a failure the watchdog may still be ending a server that writes here.
        let _ = wait_until("the servers' end", WAIT, || !self.in_use());
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The app's side of a running server: a thread answers the server's calls and
/// keeps their names; the answers to the app's own calls come out of `answers`.
struct Desk {
    writer: Peer,
    answers: mpsc::Receiver<Value>,
    seen: Arc<Mutex<Vec<String>>>,
    next: u64,
}

impl Desk {
    fn new(mut peer: Peer) -> Self {
        let (tell, answers) = mpsc::channel();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let writer = Peer::new(peer.writer.try_clone().unwrap());
        let names = seen.clone();
        // It ends, and drops `tell`, with the channel.
        std::thread::spawn(move || {
            while let Some(message) = peer.try_recv(Duration::from_secs(600)) {
                if let Some(name) = message["method"].as_str().or(message["push"].as_str()) {
                    names.lock().unwrap().push(name.to_owned());
                    if !message["id"].is_null() {
                        let result = if name == "app.metrics" { json!([{ "pid": 4242 }]) } else { Value::Null };
                        peer.send(json!({ "id": message["id"], "result": result }));
                    }
                } else if tell.send(message).is_err() {
                    return;
                }
            }
        });
        Self {
            writer,
            answers,
            seen,
            next: 0,
        }
    }
    fn call(&mut self, method: &str) -> Result<Value, String> {
        self.next += 1;
        self.writer.send(json!({ "id": self.next, "method": method, "params": null }));
        let answer = self.answers.recv_timeout(WAIT).map_err(|error| format!("{method}: {error}"))?;
        match answer.get("result") {
            Some(result) if answer["id"] == self.next => Ok(result.clone()),
            _ => Err(format!("{method} was answered {answer}")),
        }
    }
    fn saw(&self, name: &str) -> bool {
        self.seen.lock().unwrap().iter().any(|seen| seen == name)
    }
}

fn real_server(user: &UserHome) -> Vec<String> {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../web/server/lib/edge/app-shell-application.fixture.mjs");
    let fixture = fixture.canonicalize().unwrap();
    ["node", fixture.to_str().unwrap(), user.0.to_str().unwrap(), "--slow-close"]
        .map(String::from)
        .to_vec()
}

fn the_real_server_starts_answers_restarts_and_quits_without_electron() -> Result<(), String> {
    let user = UserHome::new();
    let run = || -> Result<(), String> {
        let mut app = App::launch_in(Some(&user.0), &real_server(&user))?;
        let mut desk = Desk::new(app.peer.take().unwrap());
        let first = app.ready()?;
        // The launch secret was there before anything read a setting, and only inside the server.
        let received = std::fs::read_to_string(user.0.join("received")).map_err(text)?;
        if received != "ACME_TOKEN" {
            return Err(format!("the server started with {received:?}"));
        }
        shown(pids(&first)[0], true)?;
        if !["bundle_preparation", "application_import"]
            .iter()
            .all(|phase| app.phases.iter().any(|seen| seen == phase))
        {
            return Err(format!("the app heard of the start only {:?}", app.phases));
        }
        serves(&first, &mut desk)?;
        if !user.0.join("shell-data/edge-server.v1.json").is_file() || user.0.join(".config/devryan").exists() {
            return Err("the server did not start on the login shell's data root".into());
        }
        let shell = std::fs::read_to_string(user.0.join("shell-started-with")).map_err(text)?;
        if !shell.contains(PLAIN) || shell.contains(LAUNCH_SECRET) {
            return Err("the login shell was not started with the app's plain settings only".into());
        }

        // The edge dies: the app hears it and starts again at once, on the same data root.
        signal("-KILL", i64::from(app.edge.id()));
        app.edge.wait().map_err(text)?;
        wait_until("the channel's end", WAIT, || {
            matches!(desk.answers.try_recv(), Err(mpsc::TryRecvError::Disconnected))
        })?;
        let mut again = App::launch_in(Some(&user.0), &real_server(&user))?;
        let mut desk = Desk::new(again.peer.take().unwrap());
        let second = again.ready()?;
        // The first server closed its owners before the second took them.
        if alive(pids(&first)[0]) {
            return Err("the second server is ready while the first still runs".into());
        }
        if again.phases.first().is_none_or(|phase| phase != "previous_server") {
            return Err(format!("the app did not hear of the wait: {:?}", again.phases));
        }
        serves(&second, &mut desk)?;

        desk.call("server.stop")?;
        let stopped = again.event()?;
        let status = again.edge.wait().map_err(text)?;
        if stopped["event"] != "stopped" || stopped["child"] != "exit code 0" || !status.success() {
            return Err(format!("expected a clean quit, got {stopped} and {status}"));
        }
        gone(&again, &pids(&second))?;
        if user.in_use() {
            return Err("a process of the server is still running".into());
        }
        if user.stderr().contains("canary-value") {
            return Err("a login-shell value was logged".into());
        }
        Ok(())
    };
    run().map_err(|error| format!("{error}\n{}", user.stderr()))
}

/// Another DevRyan (an Electron app, here a plain process with its lock) has the data root:
/// the server starts nothing on it and the app hears why.
fn a_data_root_another_devryan_has_is_refused_with_its_code() -> Result<(), String> {
    let user = UserHome::new();
    let module = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../web/server/lib/edge/data-root-owner.js");
    let module = module.canonicalize().map_err(text)?;
    let script = format!(
        "const {{ createRuntimeServiceCoordinator }} = await import({:?});
         await (await createRuntimeServiceCoordinator({{ dataDirectory: {:?} }})).acquire();
         console.log('owned'); setTimeout(() => {{}}, 600000);",
        module.to_str().unwrap(),
        user.0.join("shell-data").to_str().unwrap()
    );
    let mut owner = Command::new("node")
        .args(["--input-type=module", "-e", &script])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(text)?;
    let run = |owner: &mut Child| -> Result<(), String> {
        let mut line = String::new();
        BufReader::new(owner.stdout.take().unwrap()).read_line(&mut line).map_err(text)?;
        if line != "owned\n" {
            return Err("the other DevRyan did not take the data root".into());
        }
        let mut app = App::launch_in(Some(&user.0), &real_server(&user))?;
        let failed = app.event()?;
        // First: without the refusal the server runs on.
        if failed["event"] != "start-failed" || failed["code"] != "runtime_service_owner_exists" {
            return Err(format!("expected runtime_service_owner_exists, got {failed}\n{}", user.stderr()));
        }
        let status = app.end()?;
        if status.code() != Some(2) {
            return Err(format!("expected exit code 2, got {status}"));
        }
        gone(&app, &[])
    };
    let result = run(&mut owner);
    let _ = owner.kill();
    let _ = owner.wait();
    result
}

/// Both directions, through the real application.
fn serves(ready: &Value, desk: &mut Desk) -> Result<(), String> {
    let listen = ready["listen"].as_str().unwrap();
    let health = get(listen, "/health")?;
    if !health.contains("\"status\"") {
        return Err(format!("unexpected /health: {health}"));
    }
    let risk = desk.call("quitRisk.status")?;
    if risk["tunnel"]["active"] != false {
        return Err(format!("unexpected quit risk: {risk}"));
    }
    // The app, the server's settings and the edge: nothing is saved and nothing is open.
    if desk.call("sshRemotes.list")? != json!({ "remotes": [], "statuses": [], "passwordsSaved": false }) {
        return Err("unexpected SSH remotes".into());
    }
    if desk.call("openCode.isReady")? != false {
        return Err("the deferred OpenCode start ran".into());
    }
    // The window's session, then a route that asks the app for its processes.
    let cookie = desk.call("issueLocalOwnerSession")?;
    let cookie = format!("{}={}", cookie["name"].as_str().unwrap_or(""), cookie["value"].as_str().unwrap_or(""));
    let memory = get_with(listen, "/api/debug/memory", &format!("Cookie: {cookie}\r\n"))?;
    if !memory.contains("4242") || !desk.saw("app.metrics") {
        return Err(format!("the app was not asked for its processes: {memory}"));
    }
    // The same call, with the same session, made by a page of another website or another port.
    for site in ["cross-site", "same-site"] {
        let refused = get_with(listen, "/api/debug/memory", &format!("Cookie: {cookie}\r\nSec-Fetch-Site: {site}\r\n"))?;
        if !refused.contains("cross_site_request") {
            return Err(format!("a {site} call was answered: {refused}"));
        }
    }
    if !desk.saw("openCode.startupStatus") {
        return Err("the app heard no start status".into());
    }
    wait_until("the diagnostics", WAIT, || desk.saw("diagnostics"))
}

// ---- SSH remotes (the rest is tests/ssh.rs) ------------------------------

fn a_question_of_sshs_reaches_the_app_and_only_ssh_gets_the_answer() -> Result<(), String> {
    const ANSWER: &str = "made-up-answer";
    let home = UserHome::new();
    let bin = home.0.join("bin");
    let mut app = App::launch(&scripted(&[]))?;
    let ready = app.ready()?;
    std::fs::create_dir(&bin).map_err(text)?;
    let script = format!(
        "#!/bin/sh\ncase \" $* \" in *\" -G \"*) exit 0;; esac\n[ \"$(\"$SSH_ASKPASS\" \"me@box's password: \")\" = {ANSWER} ] && echo it-was-right >&2\nexit 255\n"
    );
    std::fs::write(bin.join("ssh"), script).map_err(text)?;
    std::fs::set_permissions(bin.join("ssh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(text)?;
    let mut peer = app.peer.take().unwrap();
    // What the app gets besides that its remote's status is another now.
    let told = std::cell::Cell::new(0);
    let next = |peer: &mut Peer| {
        loop {
            let message = peer.recv();
            if message["method"] != "sshRemotes.changed" {
                return message;
            }
            told.set(told.get() + usize::from(message == json!({ "method": "sshRemotes.changed", "params": { "id": "one" } })));
        }
    };
    let call = |peer: &mut Peer, id: u64, row: &str, params: Value| {
        peer.send(json!({ "id": id, "method": "sshRemotes.connect", "params": { "row": row, "params": params } }));
        next(peer)
    };
    let wish = json!({ "id": "one", "name": "Box", "command": "me@box", "mode": "external", "remotePort": 1, "environment": { "PATH": bin } });
    let question = call(&mut peer, 1, "ssh.open", wish);
    // The server cannot ask the app such a question itself.
    let forged = call(&mut peer, 2, "ssh.ask", json!({ "kind": "password" }));
    let expected = json!({ "id": "one", "name": "Box", "kind": "password", "text": "me@box's password:", "again": false });
    if question["method"] != "ssh.ask" || question["params"] != expected || forged["error"]["code"] != "shell_unknown_method" {
        return Err(format!("unexpected question {question}, or answer {forged}"));
    }
    peer.send(json!({ "id": question["id"], "result": { "answer": ANSWER } }));
    let failed = next(&mut peer);
    let logs = call(&mut peer, 3, "ssh.logs", json!({ "id": "one" }));
    if failed["id"] != 1 || failed["error"]["code"] != "ssh_failed" || !logs["result"].to_string().contains("it-was-right") {
        return Err(format!("unexpected end {failed}, or log {logs}"));
    }
    if told.get() < 2 {
        return Err(format!("the app was told {} times of the remote's status", told.get()));
    }
    // The edge's rows are not the app's.
    peer.send(json!({ "id": 4, "method": "ssh.open", "params": {} }));
    let refused = peer.recv();
    if refused["error"]["code"] != "shell_unknown_method" {
        return Err(format!("the app called the edge's row: {refused}"));
    }
    let pids = [ready["child_pid"].as_i64().unwrap(), ready["watchdog_pid"].as_i64().unwrap()];
    signal("-TERM", i64::from(app.edge.id()));
    app.edge.wait().map_err(text)?;
    if logs.to_string().contains(ANSWER) || app.stderr().contains(ANSWER) {
        return Err("the answer was logged".into());
    }
    gone(&app, &pids)
}

fn an_app_that_reads_nothing_more_does_not_hold_up_the_end() -> Result<(), String> {
    let home = UserHome::new();
    let bin = home.0.join("bin");
    let mut app = App::launch(&scripted(&[]))?;
    let ready = app.ready()?;
    std::fs::create_dir(&bin).map_err(text)?;
    // It is logged in, with a control socket, as soon as the file `go` is there.
    let script = format!(
        "#!/bin/sh\ncase \" $* \" in *\" -G \"*) exit 0;; esac\nwhile [ ! -e '{}/go' ]; do /bin/sleep 0.05; done\n\
         for arg; do case $arg in ControlPath=*) eval \": > ${{arg#ControlPath=}}\";; esac; done\nexec /bin/sleep 60\n",
        bin.display()
    );
    std::fs::write(bin.join("ssh"), script).map_err(text)?;
    std::fs::set_permissions(bin.join("ssh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(text)?;
    let peer = app.peer.as_mut().unwrap();
    let call = |peer: &mut Peer, id: u64, row: &str, params: Value| {
        peer.send(json!({ "id": id, "method": "sshRemotes.connect", "params": { "row": row, "params": params } }));
    };
    let wish = json!({ "id": "one", "name": "Box", "command": "me@box", "mode": "external", "remotePort": 1, "environment": { "PATH": bin } });
    call(peer, 1, "ssh.open", wish);
    for _ in 0..2 {
        let told = peer.recv();
        if told["method"] != "sshRemotes.changed" {
            return Err(format!("unexpected {told}"));
        }
    }
    // More answers than the channel's buffers hold, and from here on nobody reads them.
    for id in 2..42 {
        call(peer, id, "ssh.check", json!({ "command": format!("{}me@box", "-C ".repeat(1_000)) }));
    }
    std::thread::sleep(Duration::from_millis(500));
    // The remote's status is another now, and the app cannot be told.
    std::fs::write(bin.join("go"), "").map_err(text)?;
    std::thread::sleep(Duration::from_millis(500));
    signal("-TERM", i64::from(app.edge.id()));
    wait_until("the edge's end", WAIT, || app.edge.try_wait().unwrap().is_some())?;
    gone(&app, &pids(&ready))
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
        ("a_start_reports_its_phase_and_why_it_failed", a_start_reports_its_phase_and_why_it_failed),
        (
            "a_line_that_is_not_the_ready_line_is_passed_over",
            a_line_that_is_not_the_ready_line_is_passed_over,
        ),
        (
            "a_flood_of_phases_holds_up_no_limit_and_no_stop",
            a_flood_of_phases_holds_up_no_limit_and_no_stop,
        ),
        ("an_app_that_dies_leaves_no_directory", an_app_that_dies_leaves_no_directory),
        (
            "a_data_root_another_devryan_has_is_refused_with_its_code",
            a_data_root_another_devryan_has_is_refused_with_its_code,
        ),
        ("a_stop_the_server_grants_ends_the_edge_cleanly", a_stop_the_server_grants_ends_the_edge_cleanly),
        (
            "a_stop_whose_answer_the_app_does_not_get_is_still_clean",
            a_stop_whose_answer_the_app_does_not_get_is_still_clean,
        ),
        (
            "an_exit_long_after_an_unanswered_stop_is_no_clean_end",
            an_exit_long_after_an_unanswered_stop_is_no_clean_end,
        ),
        ("a_server_the_edge_stops_can_still_call_the_app", a_server_the_edge_stops_can_still_call_the_app),
        (
            "an_app_that_dies_takes_the_edge_and_the_server_with_it",
            an_app_that_dies_takes_the_edge_and_the_server_with_it,
        ),
        (
            "an_app_that_dies_beside_a_server_that_hangs_takes_it_along",
            an_app_that_dies_beside_a_server_that_hangs_takes_it_along,
        ),
        (
            "an_app_that_dies_during_the_start_leaves_nothing",
            an_app_that_dies_during_the_start_leaves_nothing,
        ),
        (
            "an_edge_that_dies_behind_a_full_log_leaves_no_server",
            an_edge_that_dies_behind_a_full_log_leaves_no_server,
        ),
        (
            "a_broken_link_is_repaired_though_nobody_reads_the_log",
            a_broken_link_is_repaired_though_nobody_reads_the_log,
        ),
        (
            "an_app_that_dies_with_its_edge_leaves_no_server",
            an_app_that_dies_with_its_edge_leaves_no_server,
        ),
        (
            "an_app_whose_edge_dies_hears_it_and_starts_again",
            an_app_whose_edge_dies_hears_it_and_starts_again,
        ),
        (
            "a_lost_link_is_repaired_and_costs_the_server_nothing",
            a_lost_link_is_repaired_and_costs_the_server_nothing,
        ),
        (
            "a_link_that_stays_lost_ends_the_server_and_the_edge",
            a_link_that_stays_lost_ends_the_server_and_the_edge,
        ),
        (
            "a_question_of_sshs_reaches_the_app_and_only_ssh_gets_the_answer",
            a_question_of_sshs_reaches_the_app_and_only_ssh_gets_the_answer,
        ),
        (
            "an_app_that_reads_nothing_more_does_not_hold_up_the_end",
            an_app_that_reads_nothing_more_does_not_hold_up_the_end,
        ),
        (
            "the_real_server_starts_answers_restarts_and_quits_without_electron",
            the_real_server_starts_answers_restarts_and_quits_without_electron,
        ),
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
