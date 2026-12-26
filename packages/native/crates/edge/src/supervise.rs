//! Supervision of the JavaScript server as the edge's child (`devryan serve`,
//! design 35 §1.3): its own process group, the edge's own environment plus the
//! edge's private-socket settings, the MAC key and UI password on a pipe
//! (descriptor 3), a ready line on another (descriptor 4), a clean stop, and a
//! watchdog process that ends the child's group if the edge dies for any
//! reason, `kill -9` included. The watchdog holds the read end of a pipe whose
//! write end only the edge holds; the kernel closes it when the edge dies.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::sys;

/// The descriptor the child reads its secrets from (one JSON line, then end of file).
pub const CHILD_SECRETS_FD: RawFd = 3;
/// The descriptor the child writes its ready line to.
pub const CHILD_READY_FD: RawFd = 4;

pub struct ChildSpec {
    pub program: String,
    pub args: Vec<String>,
    /// Added to the edge's own environment, which the child inherits whole.
    /// No credential is ever placed here: those go on `secrets`.
    pub env: Vec<(String, String)>,
    /// Written on the child's descriptor 3, then closed; never stored.
    pub secrets: Vec<u8>,
    pub cwd: Option<PathBuf>,
    /// Where the child's stdout and stderr go; through the edge to its stderr when `None`.
    pub log: Option<PathBuf>,
}

pub struct Supervised {
    child: Child,
    pub pid: i32,
    watchdog: Option<(Child, ChildStdin)>,
    ready: mpsc::Receiver<String>,
}

pub fn describe(status: ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exit code {code}"),
        (None, Some(signal)) => format!("signal {signal}"),
        _ => "unknown".into(),
    }
}

/// A line of the child's ready descriptor that means something, with its event's name.
fn event(line: &str) -> Option<(String, Value)> {
    let value: Value = serde_json::from_str(line).ok()?;
    let name = value["event"].as_str().filter(|name| ["ready", "phase", "failed"].contains(name))?;
    Some((name.to_owned(), value))
}

/// A pipe whose two ends are close-on-exec and numbered 10 or higher, so
/// that moving them onto descriptors 3 and 4 in the child never collides.
fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let (read, write) = sys::pipe()?;
    Ok((sys::dup_high(&read)?, sys::dup_high(&write)?))
}

/// Copies a child's output to the edge's stderr until it ends.
fn relay(mut from: impl Read + Send + 'static) {
    thread::spawn(move || {
        let mut buffer = [0u8; 8192];
        let mut stderr = io::stderr();
        while let Ok(count) = from.read(&mut buffer) {
            if count == 0 || stderr.write_all(&buffer[..count]).is_err() {
                break;
            }
        }
    });
}

impl Supervised {
    pub fn spawn(spec: &ChildSpec, watchdog_grace: Duration) -> io::Result<Self> {
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .envs(spec.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::null())
            .process_group(0);
        if let Some(cwd) = &spec.cwd {
            command.current_dir(cwd);
        }
        match &spec.log {
            Some(path) => {
                let file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
                command.stdout(file.try_clone()?).stderr(file);
            }
            None => {
                // Never the terminal itself: a child in its own process group
                // writing to a terminal with `tostop` set would be stopped.
                command.stdout(Stdio::piped()).stderr(Stdio::piped());
            }
        }
        let (secrets_read, secrets_write) = pipe()?;
        let (ready_read, ready_write) = pipe()?;
        let (secrets_fd, ready_fd) = (secrets_read.as_raw_fd(), ready_write.as_raw_fd());
        // SAFETY: the closure runs in the forked child before exec and calls
        // only dup2, which is async-signal-safe. Both source descriptors are
        // open (owned above and alive until spawn returns) and numbered 10 or
        // higher, so neither target overwrites the other source, and dup2 onto
        // a different number clears close-on-exec on the target.
        unsafe {
            command.pre_exec(move || {
                if libc::dup2(secrets_fd, CHILD_SECRETS_FD) < 0 || libc::dup2(ready_fd, CHILD_READY_FD) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = {
            let _starting = sys::DESCRIPTORS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            command.spawn()?
        };
        drop(secrets_read);
        drop(ready_write);
        if let Some(stdout) = child.stdout.take() {
            relay(stdout);
        }
        if let Some(stderr) = child.stderr.take() {
            relay(stderr);
        }
        // In a thread: they may be more than a pipe holds, and a child that does not read
        // must not keep its watchdog from being started. A child that exits before reading
        // closes the pipe: that is the child's failure, which `wait_ready` reports.
        let (mut pipe, secrets) = (File::from(secrets_write), spec.secrets.clone());
        thread::spawn(move || {
            let _ = pipe.write_all(&secrets);
        });
        let (sender, ready) = mpsc::channel();
        let reader = File::from(ready_read);
        thread::spawn(move || {
            for line in BufReader::new(reader).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let expect = format!("{} {}", spec.program.rsplit('/').next().unwrap_or(&spec.program), spec.args.join(" "));
        Self::watched(child, expect.trim_end(), watchdog_grace, ready)
    }

    /// Supervises `child`, already started as the leader of its own process group and known by
    /// `expect` in its command line, as `spawn` does; it has no ready line.
    pub fn adopt(child: Child, expect: &str, watchdog_grace: Duration) -> io::Result<Self> {
        Self::watched(child, expect, watchdog_grace, mpsc::channel().1)
    }

    fn watched(mut child: Child, expect: &str, watchdog_grace: Duration, ready: mpsc::Receiver<String>) -> io::Result<Self> {
        let pid = child.id() as i32;
        // The watchdog checks the group leader's command line before signalling,
        // so a reused process group id is never touched.
        let watchdog = match spawn_watchdog(pid, expect, watchdog_grace) {
            Ok(watchdog) => Some(watchdog),
            Err(error) => {
                let _ = sys::kill_group(pid, sys::SIGKILL);
                let _ = child.wait();
                return Err(error);
            }
        };
        Ok(Self { child, pid, watchdog, ready })
    }

    /// Waits for the child's ready line on its descriptor 4, until the child
    /// exits, a stop signal arrives, `abandoned` gives a reason or `timeout`
    /// (if any) passes. Returns the line. The lines before it say how the
    /// start goes (`phase`) or why it ended (`failed`); each goes to `report`.
    /// Any other line, one that cannot be parsed included, is passed over.
    pub fn wait_ready(&mut self, timeout: Option<Duration>, abandoned: impl Fn() -> Option<String>, mut report: impl FnMut(&Value)) -> Result<String, String> {
        let started = Instant::now();
        loop {
            match self.ready.recv_timeout(Duration::from_millis(50)) {
                // The checks below follow every line: lines without end hold up none of them.
                Ok(line) => match event(&line) {
                    Some((name, _)) if name == "ready" => return Ok(line),
                    Some((_, value)) => report(&value),
                    None => {}
                },
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // The channel closed with no line: report how the child ended.
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while Instant::now() < deadline {
                        if let Some(status) = self.try_exit() {
                            return Err(format!("the child exited before it was ready ({})", describe(status)));
                        }
                        thread::sleep(Duration::from_millis(20));
                    }
                    return Err("the child closed its ready channel without a ready line".into());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if let Some(status) = self.try_exit() {
                // What it wrote last may still be on its way; a process it left may write on.
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline
                    && let Ok(line) = self.ready.recv_timeout(Duration::from_millis(200))
                {
                    if let Some((name, value)) = event(&line)
                        && name != "ready"
                    {
                        report(&value);
                    }
                }
                return Err(format!("the child exited before it was ready ({})", describe(status)));
            }
            if let Some(limit) = timeout
                && started.elapsed() > limit
            {
                return Err(format!("the child was not ready within {} ms", limit.as_millis()));
            }
            if sys::stop_requested() {
                return Err("stopped by a signal before the child was ready".into());
            }
            if let Some(reason) = abandoned() {
                return Err(reason);
            }
        }
    }

    pub fn watchdog_pid(&self) -> Option<i32> {
        self.watchdog.as_ref().map(|(child, _)| child.id() as i32)
    }

    /// `Some(status)` once the watchdog has exited (it should live as long as the child).
    pub fn watchdog_exit(&mut self) -> Option<ExitStatus> {
        self.watchdog.as_mut().and_then(|(watchdog, _)| watchdog.try_wait().ok().flatten())
    }

    /// `Some(status)` once the child has exited.
    pub fn try_exit(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    /// Waits for a child that is exiting by itself, at most `limit`.
    pub fn wait_exit(&mut self, limit: Duration) {
        let deadline = Instant::now() + limit;
        while self.try_exit().is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// SIGTERM to the child's group, SIGKILL after `grace`, then releases the
    /// watchdog. Returns how the child ended.
    pub fn stop(&mut self, grace: Duration) -> String {
        let outcome = match self.try_exit() {
            Some(status) => describe(status),
            None => {
                let _ = sys::kill_group(self.pid, sys::SIGTERM);
                let deadline = Instant::now() + grace;
                loop {
                    if let Some(status) = self.try_exit() {
                        break describe(status);
                    }
                    if Instant::now() > deadline {
                        let _ = sys::kill_group(self.pid, sys::SIGKILL);
                        break self.child.wait().map(describe).unwrap_or_else(|_| "unknown".into()) + " after SIGKILL";
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            }
        };
        // Whatever else is left in the group goes with its leader.
        let deadline = Instant::now() + grace;
        while sys::group_alive(self.pid) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        if sys::group_alive(self.pid) {
            let _ = sys::kill_group(self.pid, sys::SIGKILL);
        }
        self.release_watchdog();
        outcome
    }

    /// Tells the watchdog the child is handled, so it exits without signalling.
    pub fn release_watchdog(&mut self) {
        if let Some((mut watchdog, mut pipe)) = self.watchdog.take() {
            let _ = pipe.write_all(b"R");
            drop(pipe);
            let _ = watchdog.wait();
        }
    }
}

fn spawn_watchdog(pgid: i32, expect: &str, grace: Duration) -> io::Result<(Child, ChildStdin)> {
    let exe = std::env::current_exe()?;
    let _starting = sys::DESCRIPTORS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // With none of the edge's environment: it lives as long as the server and reads none of it.
    let mut watchdog = Command::new(exe)
        .env_clear()
        .args([
            "watchdog",
            "--pgid",
            &pgid.to_string(),
            "--grace-ms",
            &grace.as_millis().to_string(),
            "--expect",
            expect,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::from(io::stderr()))
        .process_group(0)
        .spawn()?;
    let pipe = watchdog.stdin.take().ok_or_else(|| io::Error::other("watchdog stdin missing"))?;
    Ok((watchdog, pipe))
}

/// The leader's command line, as `ps` prints it.
fn command_line(pid: i32) -> Option<String> {
    // -ww: the whole command line, however long. In UTF-8, or `ps` spells a path's é in escapes.
    let locale = if cfg!(target_os = "macos") { "en_US.UTF-8" } else { "C.UTF-8" };
    let mut ps = Command::new("/bin/ps");
    ps.env_clear().env("LC_ALL", locale);
    let output = ps.args(["-ww", "-o", "command=", "-p", &pid.to_string()]).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The watchdog's body: block on stdin; on a release byte exit quietly; on end
/// of file (the edge is gone) end the group whose leader is still the child.
pub fn watchdog_main(pgid: i32, expect: &str, grace: Duration) -> i32 {
    let mut stdin = io::stdin();
    let mut byte = [0u8; 1];
    let released = loop {
        match stdin.read(&mut byte) {
            Ok(0) => break false,
            Ok(_) if byte[0] == b'R' => break true,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break false,
        }
    };
    if released || !sys::group_alive(pgid) {
        return 0;
    }
    let leader_matches = command_line(pgid).is_some_and(|line| line.contains(expect));
    if !leader_matches && sys::pid_alive(pgid) {
        // The group id now belongs to something else: touch nothing.
        let logged = crate::util::log_event(&serde_json::json!({ "event": "watchdog-skipped", "reason": "group leader is not the child" }));
        let _ = logged.recv_timeout(Duration::from_secs(1));
        return 0;
    }
    // The signal first: nothing about the log may delay it.
    let _ = sys::kill_group(pgid, sys::SIGTERM);
    let logged = crate::util::log_event(&serde_json::json!({ "event": "watchdog-stopping-child", "pgid": pgid }));
    let deadline = Instant::now() + grace;
    while sys::group_alive(pgid) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    if sys::group_alive(pgid) {
        let _ = sys::kill_group(pgid, sys::SIGKILL);
    }
    let _ = logged.recv_timeout(Duration::from_secs(1));
    0
}
