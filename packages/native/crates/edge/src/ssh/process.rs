//! One `ssh` process: the login of one remote, which stays in the foreground
//! and owns the connection. It leads its own process group, with the edge's
//! watchdog on it, so nothing of it outlives the edge. Everything else that is
//! done on the remote goes through its control socket.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::askpass::{Desk, SOCKET_ENV, Session};
use super::command::Target;
use crate::shell::ShellError;
use crate::supervise::Supervised;
use crate::{sys, util};

/// `ssh` binds its control socket under a temporary name first: the path, a dot and 16 characters.
const CONTROL_SUFFIX: usize = 17;
/// How long an `ssh` that was told to end may take.
const GRACE: Duration = Duration::from_secs(3);
/// An `ssh` that went into the background would outlive its connection and the edge.
const NO_FORK: &str = "ForkAfterAuthentication=no";
const TICK: Duration = Duration::from_millis(25);
/// The most of one line of `ssh`'s that is looked at.
const LINE: usize = 1024;

/// What the edge starts `ssh` with, besides the remote's own words.
pub struct Setting {
    /// The edge's private directory.
    pub dir: PathBuf,
    /// The binary `ssh` asks through: the edge's own.
    pub messenger: PathBuf,
    /// What `ssh` gets besides the edge's own environment, such as `PATH` as the user's login shell has it.
    pub environment: Vec<(String, String)>,
    /// How long connecting may take, not counting the time the user takes to answer.
    pub timeout: Duration,
}

/// What `ssh` said about a login that failed.
#[derive(Clone, Copy, Default)]
struct Said {
    key_changed: bool,
    key_refused: bool,
    denied: bool,
}

pub struct Connection {
    pub session: Arc<Session>,
    ssh: Supervised,
    desk: Arc<Desk>,
    program: PathBuf,
    environment: Vec<(String, String)>,
    said: Arc<Mutex<Said>>,
    /// Ends when everything `ssh` wrote has been read.
    read: Receiver<()>,
}

/// The first `ssh` in the full paths of `PATH`.
fn find_ssh(environment: &[(String, String)]) -> Result<PathBuf, ShellError> {
    let given = environment.iter().find(|(name, _)| name == "PATH").map(|(_, value)| value.into());
    let path = given.or_else(|| std::env::var_os("PATH")).unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("ssh"))
        .find(|file| file.is_file())
        .ok_or_else(|| ShellError::new("ssh_missing", "there is no ssh program on this computer"))
}

/// An option of `ssh` whose value is a path: `ssh` splits at spaces and expands `%`.
fn path_option(name: &str, path: &Path) -> Result<String, ShellError> {
    match path.to_str() {
        Some(text) if !text.contains(['"', '\\', '$', '\n']) => Ok(format!("{name}=\"{}\"", text.replace('%', "%%"))),
        _ => Err(ShellError::new("ssh_directory", "the private directory's name cannot be given to ssh")),
    }
}

/// Reads `from` to its end, in lines, keeping no more than `LINE` bytes of any.
pub(super) fn read_lines(mut from: impl Read, mut take: impl FnMut(&str)) {
    let (mut buffer, mut line) = ([0u8; 4096], Vec::new());
    while let Ok(count @ 1..) = from.read(&mut buffer) {
        for byte in &buffer[..count] {
            if *byte == b'\n' {
                take(&String::from_utf8_lossy(&line));
                line.clear();
            } else if line.len() < LINE {
                line.push(*byte);
            }
        }
    }
    take(&String::from_utf8_lossy(&line));
}

/// Whether this `ssh` knows `ForkAfterAuthentication` (OpenSSH 8.7). It reads no config and connects to nothing.
/// `IgnoreUnknown` would do without asking, but in place of the user's own.
fn knows_fork(command: &mut Command) -> Result<bool, ShellError> {
    let failed = |error: std::io::Error| ShellError::new("ssh_not_started", format!("ssh could not be started: {error}"));
    command
        .args(["-F", "none", "-G", "-o", NO_FORK, "--", "devryan"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = {
        let _starting = sys::DESCRIPTORS.lock().unwrap_or_else(PoisonError::into_inner);
        command.spawn().map_err(failed)?
    };
    let (sender, said) = mpsc::channel();
    if let Some(output) = child.stderr.take() {
        thread::spawn(move || {
            let mut text = Vec::new();
            let _ = output.take(64 * 1024).read_to_end(&mut text);
            let _ = sender.send(text);
        });
    }
    let said = said.recv_timeout(GRACE).unwrap_or_default();
    let _ = child.kill();
    let _ = child.wait();
    // In any other doubt it is given: an `ssh` that then fails is better than one nobody ends.
    Ok(!String::from_utf8_lossy(&said).to_ascii_lowercase().contains("bad configuration option"))
}

impl Connection {
    /// Logs in to `target`. Returns once `ssh` is logged in; `wanted` turning false ends it.
    pub fn open(setting: &Setting, desk: &Arc<Desk>, session: Arc<Session>, target: &Target, wanted: &dyn Fn() -> bool) -> Result<Self, ShellError> {
        let program = find_ssh(&setting.environment)?;
        if session.control.as_os_str().len() + CONTROL_SUFFIX > util::MAX_SOCKET_PATH {
            return Err(ShellError::new("ssh_directory", "the private directory's name is too long for ssh"));
        }
        let control = path_option("ControlPath", &session.control)?;
        let users = || {
            let mut command = Command::new(&program);
            for (name, _) in std::env::vars_os() {
                // The edge's own settings are nothing to a program of the user's.
                if ["DEVRYAN_", "OPENCHAMBER_", "SSH_ASKPASS"]
                    .iter()
                    .any(|own| name.to_string_lossy().starts_with(own))
                {
                    command.env_remove(name);
                }
            }
            command.envs(setting.environment.iter().map(|(name, value)| (name, value)));
            command
        };
        let mut command = users();
        command
            .env("SSH_ASKPASS", &setting.messenger)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env(SOCKET_ENV, setting.dir.join(super::askpass::SOCKET_NAME));
        // The first value of an option counts, so neither the saved command nor a config file changes these.
        for option in [
            "StrictHostKeyChecking=ask",
            "PermitLocalCommand=no",
            "RemoteCommand=none",
            "ForwardAgent=no",
            "ForwardX11=no",
            "Tunnel=no",
            "ControlMaster=yes",
            "ControlPersist=no",
            // Its questions, and the lines by which a failure is told from another.
            "BatchMode=no",
            "LogLevel=INFO",
            &control,
        ] {
            command.args(["-o", option]);
        }
        if knows_fork(&mut users())? {
            command.args(["-o", NO_FORK]);
        }
        command
            .args(&target.args)
            // These the saved command may set.
            .args(["-o", &format!("ConnectTimeout={}", setting.timeout.as_secs().max(1))])
            .args(["-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3"])
            .args(["-N", "-T", "--", &target.destination])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut output = None;
        let started = desk.start(&session, || {
            let mut child = {
                let _starting = sys::DESCRIPTORS.lock().unwrap_or_else(PoisonError::into_inner);
                command.spawn()?
            };
            output = child.stderr.take();
            let ssh = Supervised::adopt(child, &control, GRACE)?;
            Ok::<_, std::io::Error>((ssh.pid, ssh))
        });
        let ssh = started.map_err(|error| ShellError::new("ssh_not_started", format!("ssh could not be started: {error}")))?;
        let said = Arc::new(Mutex::new(Said::default()));
        let (reading, read) = mpsc::channel();
        if let Some(output) = output {
            let (session, said) = (Arc::clone(&session), Arc::clone(&said));
            thread::spawn(move || {
                let _reading = reading;
                read_lines(output, |line| {
                    let mut said = said.lock().unwrap_or_else(PoisonError::into_inner);
                    said.key_changed |= line.contains("REMOTE HOST IDENTIFICATION HAS CHANGED");
                    said.key_refused |= line.contains("Host key verification failed");
                    said.denied |= line.contains("Permission denied");
                    session.log.add(line);
                });
            });
        }
        let mut connection = Self {
            session,
            ssh,
            desk: Arc::clone(desk),
            program,
            environment: setting.environment.clone(),
            said,
            read,
        };
        connection.wait_login(setting.timeout, wanted)?;
        Ok(connection)
    }

    fn wait_login(&mut self, timeout: Duration, wanted: &dyn Fn() -> bool) -> Result<(), ShellError> {
        let (mut left, mut last) = (timeout, Instant::now());
        loop {
            if !wanted() {
                return Err(ShellError::new("ssh_cancelled", "connecting was cancelled"));
            }
            if let Some(reason) = self.session.failed() {
                return Err(reason);
            }
            if let Some(reason) = self.ended() {
                return Err(reason);
            }
            if self.session.logged_in() {
                return Ok(());
            }
            let now = Instant::now();
            if !self.session.asking() {
                left = left.saturating_sub(now - last);
            }
            last = now;
            if left.is_zero() {
                return Err(ShellError::new("ssh_timeout", "the remote did not let us in in time"));
            }
            thread::sleep(TICK);
        }
    }

    /// Why the connection is over, once it is.
    pub fn ended(&mut self) -> Option<ShellError> {
        if self.ssh.watchdog_exit().is_some() {
            // Without it an `ssh` would outlive an edge that is killed.
            return Some(ShellError::new("ssh_unwatched", "the process that watches over ssh is gone"));
        }
        self.ssh.try_exit()?;
        // What it wrote last; a program it started may hold the pipe open.
        let _ = self.read.recv_timeout(Duration::from_millis(500));
        let said = *self.said.lock().unwrap_or_else(PoisonError::into_inner);
        let (code, message) = if self.session.logged_in() {
            ("ssh_closed", "the connection to the remote ended")
        } else if said.key_changed {
            ("ssh_host_key_changed", "the remote's host key is not the one that is known; ssh refuses it")
        } else if said.key_refused {
            ("ssh_host_key_refused", "the remote's host key was not accepted")
        } else if said.denied {
            ("ssh_denied", "the remote refused the login")
        } else {
            ("ssh_failed", "ssh could not connect; its log says why")
        };
        Some(ShellError::new(code, message))
    }

    pub fn pid(&self) -> i32 {
        self.ssh.pid
    }

    /// The `ssh` program with what makes it use this connection and never one of its own.
    pub(super) fn through(&self) -> Result<Command, ShellError> {
        let mut command = Command::new(&self.program);
        command
            .envs(self.environment.iter().map(|(name, value)| (name, value)))
            // No config file, and a proxy that fails: when the connection is gone, so is the step.
            .args([
                "-F",
                "none",
                "-o",
                "ProxyCommand=/usr/bin/false",
                "-o",
                "ControlMaster=no",
                "-o",
                "BatchMode=yes",
            ])
            .args(["-o", &path_option("ControlPath", &self.session.control)?])
            .env_remove("SSH_ASKPASS")
            .env_remove("SSH_AUTH_SOCK")
            .env_remove("DISPLAY");
        Ok(command)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.desk.forget(self.ssh.pid);
        self.ssh.stop(GRACE);
        let _ = std::fs::remove_file(&self.session.control);
    }
}
