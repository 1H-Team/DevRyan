//! Supervision, against the real binary. This test target has its own main
//! (harness = false) so the same executable can also act as the supervised
//! child: `--child-server` reads its secrets on descriptor 3, serves HTTP on
//! `$DEVRYAN_EDGE_DIR/c.sock`, starts a grandchild (`/bin/sleep`) in its
//! process group, and writes its ready line on descriptor 4.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixListener;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

fn child_server(args: &[String]) -> ! {
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let die_after: Option<u64> = value("--die-after-ms").and_then(|v| v.parse().ok());
    let ready = !args.iter().any(|a| a == "--never-ready");
    // SAFETY: the edge hands the child descriptors 3 (secrets) and 4 (ready) for exactly this use.
    let (mut secrets, mut ready_pipe) = unsafe { (std::fs::File::from_raw_fd(3), std::fs::File::from_raw_fd(4)) };
    let mut text = String::new();
    secrets.read_to_string(&mut text).expect("secrets");
    let secrets: Value = serde_json::from_str(&text).expect("secrets JSON");
    let key_length = secrets["key"].as_str().map_or(0, str::len);
    let password = secrets["uiPassword"].clone();
    let inherited = std::env::var("EDGE_TEST_INHERITED").unwrap_or_default();
    let password_in_env = std::env::var("DEVRYAN_UI_PASSWORD").is_ok();
    let dir = std::env::var("DEVRYAN_EDGE_DIR").expect("DEVRYAN_EDGE_DIR");
    let port = std::env::var("DEVRYAN_EDGE_PUBLIC_PORT").unwrap_or_default();
    let grandchild = Command::new("/bin/sleep").arg("600").spawn().expect("sleep");
    let listener = UnixListener::bind(format!("{dir}/c.sock")).expect("bind");
    if let Some(ms) = die_after {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            std::process::exit(7);
        });
    }
    if ready {
        writeln!(ready_pipe, r#"{{"event":"ready"}}"#).expect("ready");
    }
    drop(ready_pipe);
    let grandchild_pid = grandchild.id();
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let mut buffer = [0u8; 4096];
        let count = stream.read(&mut buffer).unwrap_or(0);
        let facts = String::from_utf8_lossy(&buffer[..count]).contains("X-DevRyan-Edge-Facts: 1.");
        let body = format!(
            r#"{{"ok":true,"grandchild":{grandchild_pid},"pid":{},"keyLength":{key_length},"uiPassword":{password},"inherited":"{inherited}","passwordInEnv":{password_in_env},"port":"{port}","facts":{facts}}}"#,
            std::process::id()
        );
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }
    std::process::exit(0);
}

fn alive(pid: i64) -> bool {
    Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn wait_gone(pids: &[i64], within: Duration) -> Vec<i64> {
    let deadline = Instant::now() + within;
    loop {
        let left: Vec<i64> = pids.iter().copied().filter(|pid| alive(*pid)).collect();
        if left.is_empty() || Instant::now() > deadline {
            return left;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct Started {
    edge: Child,
    stdout: BufReader<ChildStdout>,
    ready: Value,
}

impl Drop for Started {
    fn drop(&mut self) {
        // Never leave anything behind, even when an assertion failed.
        let _ = self.edge.kill();
        let _ = self.edge.wait();
    }
}

fn start(extra_child_args: &[&str], edge_args: &[&str]) -> Result<Started, String> {
    let me = std::env::current_exe().unwrap();
    // The secrets pipe is the test's stdin, moved onto the edge's descriptor 3 by the shell.
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "exec \"$0\" \"$@\" 3<&0 </dev/null", env!("CARGO_BIN_EXE_devryan-edge")])
        .args(["serve", "--listen", "127.0.0.1:0", "--spawn", "--secrets-fd", "3", "--stop-grace-ms", "5000"])
        .args(edge_args);
    command.arg("--").arg(&me).arg("--child-server").args(extra_child_args);
    command.env("EDGE_TEST_INHERITED", "yes").env_remove("DEVRYAN_UI_PASSWORD");
    let mut edge = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    {
        let mut secrets = edge.stdin.take().unwrap();
        secrets.write_all(br#"{"uiPassword":"pw-for-test"}"#).map_err(|e| e.to_string())?;
    }
    let mut stdout = BufReader::new(edge.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).map_err(|e| e.to_string())?;
    let ready: Value = serde_json::from_str(&line).map_err(|e| format!("{e}: {line:?}"))?;
    Ok(Started { edge, stdout, ready })
}

fn health(address: &str) -> Value {
    let mut stream = TcpStream::connect(address).unwrap();
    write!(stream, "GET /api/health HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    stream.read_to_string(&mut out).unwrap();
    serde_json::from_str(out.split("\r\n\r\n").nth(1).unwrap()).unwrap()
}

fn pids(started: &Started, health: &Value) -> Vec<i64> {
    vec![
        started.ready["child_pid"].as_i64().unwrap(),
        health["grandchild"].as_i64().unwrap(),
        started.ready["watchdog_pid"].as_i64().unwrap(),
    ]
}

fn starts_ready_and_stops_cleanly() -> Result<(), String> {
    let mut started = start(&[], &[])?;
    if started.ready["event"] != "ready" {
        return Err(format!("not ready: {}", started.ready));
    }
    let report = health(started.ready["listen"].as_str().unwrap());
    // The child inherits the edge's environment, gets the key and the
    // password on its descriptor 3 and the password in no environment, and
    // every request it receives carries facts.
    let listen = started.ready["listen"].as_str().unwrap();
    let expected_port = listen.rsplit(':').next().unwrap();
    if report["keyLength"] != 44
        || report["uiPassword"] != "pw-for-test"
        || report["inherited"] != "yes"
        || report["passwordInEnv"] != false
        || report["port"] != expected_port
        || report["facts"] != true
    {
        return Err(format!("unexpected child view: {report}"));
    }
    let all = pids(&started, &report);
    if all.iter().any(|pid| !alive(*pid)) {
        return Err(format!("expected child, grandchild and watchdog alive: {all:?}"));
    }
    let edge = started.edge.id().to_string();
    Command::new("/bin/kill").args(["-TERM", &edge]).status().unwrap();
    let mut line = String::new();
    started.stdout.read_line(&mut line).map_err(|e| e.to_string())?;
    let stopped: Value = serde_json::from_str(&line).map_err(|e| format!("{e}: {line:?}"))?;
    if stopped["event"] != "stopped" {
        return Err(format!("expected stopped, got {stopped}"));
    }
    let status = started.edge.wait().unwrap();
    if !status.success() {
        return Err(format!("edge exited with {status}"));
    }
    let left = wait_gone(&all, Duration::from_secs(5));
    if !left.is_empty() {
        return Err(format!("still alive after a clean stop: {left:?}"));
    }
    Ok(())
}

fn kill_9_of_the_edge_leaves_no_child() -> Result<(), String> {
    let mut started = start(&[], &[])?;
    let report = health(started.ready["listen"].as_str().unwrap());
    let all = pids(&started, &report);
    Command::new("/bin/kill").args(["-KILL", &started.edge.id().to_string()]).status().unwrap();
    let _ = started.edge.wait();
    let left = wait_gone(&all, Duration::from_secs(15));
    if !left.is_empty() {
        return Err(format!("still alive after kill -9 of the edge: {left:?}"));
    }
    Ok(())
}

fn a_child_that_dies_is_reported() -> Result<(), String> {
    let mut started = start(&["--die-after-ms", "1500"], &[])?;
    let report = health(started.ready["listen"].as_str().unwrap());
    let all = pids(&started, &report);
    let mut line = String::new();
    started.stdout.read_line(&mut line).map_err(|e| e.to_string())?;
    let event: Value = serde_json::from_str(&line).map_err(|e| format!("{e}: {line:?}"))?;
    if event["event"] != "child-exited" || event["status"] != "exit code 7" {
        return Err(format!("expected child-exited with exit code 7, got {event}"));
    }
    let status = started.edge.wait().unwrap();
    if status.code() != Some(3) {
        return Err(format!("edge exited with {status}, expected 3"));
    }
    // The dead child's grandchild and the watchdog go too.
    let left = wait_gone(&all, Duration::from_secs(10));
    if !left.is_empty() {
        return Err(format!("left after the child died: {left:?}"));
    }
    Ok(())
}

fn a_child_that_never_gets_ready_is_stopped() -> Result<(), String> {
    let me = std::env::current_exe().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_devryan-edge"))
        .args([
            "serve",
            "--listen",
            "127.0.0.1:0",
            "--spawn",
            "--ready-timeout-ms",
            "1500",
            "--stop-grace-ms",
            "2000",
            "--",
        ])
        .arg(&me)
        .args(["--child-server", "--never-ready"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.code() != Some(2) || !stderr.contains("not ready within 1500 ms") {
        return Err(format!("unexpected: {:?} {stderr}", output.status));
    }
    // No process running this test binary as a child server may remain.
    let ps = Command::new("/bin/ps").args(["-eo", "pid=,command="]).output().unwrap();
    let me = me.to_string_lossy().to_string();
    let left: Vec<String> = String::from_utf8_lossy(&ps.stdout)
        .lines()
        .filter(|l| l.contains(&me) && l.contains("--never-ready"))
        .map(String::from)
        .collect();
    if !left.is_empty() {
        return Err(format!("child left: {left:?}"));
    }
    Ok(())
}

type Test = fn() -> Result<(), String>;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--child-server") {
        child_server(&args);
    }
    // libtest flags such as --test-threads or --nocapture are accepted and ignored.
    let filter = args.iter().skip(1).find(|a| !a.starts_with('-'));
    let tests: [(&str, Test); 4] = [
        ("starts_ready_and_stops_cleanly", starts_ready_and_stops_cleanly),
        ("kill_9_of_the_edge_leaves_no_child", kill_9_of_the_edge_leaves_no_child),
        ("a_child_that_dies_is_reported", a_child_that_dies_is_reported),
        ("a_child_that_never_gets_ready_is_stopped", a_child_that_never_gets_ready_is_stopped),
    ];
    let mut failed = 0;
    let mut ran = 0;
    for (name, test) in tests {
        if filter.is_some_and(|f| !name.contains(f.as_str())) {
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
    println!("\nsupervision: {} passed; {failed} failed", ran - failed);
    if failed > 0 {
        std::process::exit(1);
    }
}
