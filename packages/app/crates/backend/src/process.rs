//! One edge process: its private directory, its start with the run's secrets on
//! descriptor 3, its event lines, and its log.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

use devryan_edge::{crypto, shell, sys, util};
use serde_json::json;

use crate::{Config, environment};

const SECRETS_FD: i32 = 3;
/// The last lines of the edge's log, kept to say why a start ended with no reason of its own.
const LOG_LINES: usize = 50;

/// The run's directory (0700), which only this user can enter, with the app's listening socket.
pub struct Home {
    pub dir: PathBuf,
    pub listener: UnixListener,
}

impl Home {
    pub fn create() -> io::Result<Self> {
        let dir = util::private_dir_path(&std::env::temp_dir(), &format!("dra-{}", util::hex(&sys::random_bytes(8)?)));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        match UnixListener::bind(dir.join(shell::SOCKET_NAME)) {
            Ok(listener) => Ok(Self { dir, listener }),
            Err(error) => {
                let _ = std::fs::remove_dir(&dir);
                Err(error)
            }
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        // By exact name. The edge removes its own; one that was killed leaves them.
        for name in [shell::SOCKET_NAME, "c.sock", "k.sock", devryan_edge::gate::SOCKET] {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
        let _ = std::fs::remove_dir(&self.dir);
    }
}

#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<VecDeque<String>>>);

impl Log {
    fn add(&self, line: String) {
        let mut lines = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if lines.len() == LOG_LINES {
            lines.pop_front();
        }
        lines.push_back(line);
    }
    /// The edge's own refusal, the last thing it writes.
    pub fn refusal(&self) -> Option<String> {
        let lines = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        lines.iter().rev().find_map(|line| line.strip_prefix("devryan-edge: ").map(str::to_owned))
    }
}

/// Starts the edge for `home` with `key` and hands back its event lines.
pub fn start(config: &Config, home: &Home, key: &[u8], log: &Log) -> io::Result<(Child, BufReader<ChildStdout>)> {
    let (secrets, write) = sys::pipe()?;
    let secrets = sys::dup_high(&secrets)?;
    let from = secrets.as_raw_fd();
    let mut command = Command::new(&config.edge);
    command
        .args(["serve", "--listen", "127.0.0.1:0", "--spawn", "--shell", "--secrets-fd"])
        .arg(SECRETS_FD.to_string())
        .arg("--upstream-dir")
        .arg(&home.dir);
    let added = config.environment.iter().map(|(name, value)| (name.into(), value.into()));
    // The added ones come last: they win.
    let environment = environment::split(std::env::vars_os().chain(added));
    command.env_clear().envs(&environment.plain);
    if let Some(directory) = &config.directory {
        command.arg("--child-cwd").arg(directory);
    }
    command.arg("--").arg(&config.program).args(&config.arguments);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // Its own group: a Ctrl-C in the terminal the app was started from is the app's to handle.
    command.process_group(0);
    // SAFETY: the closure runs in the forked child before exec and calls only dup2, which is
    // async-signal-safe. `from` is open (owned until spawn returns) and numbered 10 or higher, so it
    // is not the target, and dup2 onto another number clears close-on-exec on the target.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(from, SECRETS_FD) < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut edge = command.spawn()?;
    drop(secrets);
    // An edge that ended before it read them closes the pipe: its exit says why.
    let mut write = std::fs::File::from(write);
    let _ = write.write_all(json!({ "key": crypto::base64(key), "environment": environment.secret }).to_string().as_bytes());
    drop(write);
    let (Some(stdout), Some(stderr)) = (edge.stdout.take(), edge.stderr.take()) else {
        return Err(io::Error::other("the edge has no output"));
    };
    let log = log.clone();
    std::thread::spawn(move || relay(stderr, &log));
    Ok((edge, BufReader::new(stdout)))
}

/// The edge's log and the server's go on to the app's own, and the last lines are kept.
fn relay(from: impl Read, log: &Log) {
    let mut reader = BufReader::new(from);
    let mut line = Vec::new();
    while let Ok(1..) = reader.read_until(b'\n', &mut line) {
        let _ = io::stderr().write_all(&line);
        log.add(String::from_utf8_lossy(&line).trim_end().to_owned());
        line.clear();
    }
}
