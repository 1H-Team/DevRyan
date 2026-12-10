//! Node's `child_process` as the group starts git (`execFile('git', args, options, callback)` and `spawn('git', args,
//! { stdio: ['ignore', 'pipe', 'pipe'] })`): `git` looked up on PATH (the arm's PATH shim sees every child), the
//! working directory as given (a JavaScript string, encoded as UTF-8 with a lone surrogate as U+FFFD, as libuv
//! takes it), the environment unchanged, and stdin a pipe left open, a pipe ended at once, or `/dev/null`. The texts
//! of Node's errors:
//!
//! - an option that holds a NUL (`ERR_INVALID_ARG_VALUE`, thrown before any child starts: the working directory
//!   first, then each argument), with `util.inspect`'s quoting of the value, cut at 128 characters;
//! - a spawn that fails: `spawn git <CODE>` for EACCES, EAGAIN, EMFILE, ENFILE and ENOENT (reported on the next tick,
//!   with the path), `spawn <CODE>` for any other code (thrown at once), the code a string;
//! - a child that exits with a status: `Command failed: git <args joined by spaces>\n<stderr>`, the code the status
//!   (a signal: no code), `killed` when the timeout's SIGTERM stopped it.
//!
//! stdout and stderr are kept as bytes; the callers decode them as Node's `encoding: 'utf8'` does (U+FFFD for an
//! ill-formed sequence).

use std::ffi::OsString;
use std::io::Read;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use crate::plant::{self, Plant};

/// What a child's stdin is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stdin {
    /// `execFile`'s pipe, left open until the child exits (`promisify(execFile)`).
    OpenPipe,
    /// `execFile`'s pipe, ended at once (`child.stdin?.end()`).
    EndedPipe,
    /// `stdio[0]: 'ignore'`: `/dev/null`.
    Ignore,
}

/// A thrown or reported error of Node's: its message and its `code` (a string here; an exit status is
/// [`Ran::status`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeError {
    pub message: String,
    pub code: String,
}

/// A child that ran to its end.
#[derive(Debug, Default)]
pub struct Ran {
    /// The exit status (`None`: a signal ended it).
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// The timeout's SIGTERM ended it.
    pub killed: bool,
}

impl Ran {
    /// Whether `execFile` calls back with an error (a status other than 0, or a signal).
    pub fn failed(&self) -> bool {
        self.status != Some(0)
    }
}

/// A JavaScript string as the bytes libuv hands the system (UTF-8, a lone surrogate as U+FFFD).
pub fn os_string(text: &[u16]) -> OsString {
    OsString::from_vec(devryan_config_text::js::to_utf8(text))
}

/// `util.inspect(text)` of a string (Electron's Node, as Node 26): single quotes, else double quotes when the text holds a single
/// quote, else backticks when it holds both, else single quotes with `\'`; control characters, DEL, the C1 controls
/// and lone surrogates escaped; a text longer than 76 units and 16 split after each line break into quoted pieces
/// joined by ` +\n`.
pub fn inspect(text: &[u16]) -> String {
    let has = |unit: u8| text.contains(&u16::from(unit));
    let (quote, escape_single) = if !has(b'\'') {
        ('\'', true)
    } else if !has(b'"') {
        ('"', false)
    } else if !has(b'`') && !text.windows(2).any(|pair| pair == [u16::from(b'$'), u16::from(b'{')]) {
        ('`', false)
    } else {
        ('\'', true)
    };
    let quoted = |piece: &[u16]| {
        let mut out = String::new();
        out.push(quote);
        let mut at = 0;
        while at < piece.len() {
            let unit = piece[at];
            match unit {
                0x08 => out.push_str("\\b"),
                0x09 => out.push_str("\\t"),
                0x0a => out.push_str("\\n"),
                0x0c => out.push_str("\\f"),
                0x0d => out.push_str("\\r"),
                0x27 if escape_single => out.push_str("\\'"),
                0x5c => out.push_str("\\\\"),
                0x00..=0x1f | 0x7f..=0x9f => out.push_str(&format!("\\x{unit:02X}")),
                0xd800..=0xdbff if piece.get(at + 1).is_some_and(|next| (0xdc00..=0xdfff).contains(next)) => {
                    let pair = [unit, piece[at + 1]];
                    out.push_str(&String::from_utf16_lossy(&pair));
                    at += 1;
                }
                0xd800..=0xdfff => out.push_str(&format!("\\u{unit:x}")),
                _ => out.push(char::from_u32(u32::from(unit)).unwrap_or('\u{fffd}')),
            }
            at += 1;
        }
        out.push(quote);
        out
    };
    if text.len() > 16 && text.len() > 76 && text.contains(&0x0a) {
        let mut pieces: Vec<String> = Vec::new();
        let mut start = 0;
        for (at, unit) in text.iter().enumerate() {
            if *unit == 0x0a {
                pieces.push(quoted(&text[start..=at]));
                start = at + 1;
            }
        }
        if start < text.len() {
            pieces.push(quoted(&text[start..]));
        }
        return pieces.join(" +\n");
    }
    quoted(text)
}

/// `ERR_INVALID_ARG_VALUE`'s "Received" part: the inspected value, cut at 128 characters with `...`.
fn received(text: &[u16]) -> String {
    let inspected = inspect(text);
    let units: Vec<u16> = inspected.encode_utf16().collect();
    if units.len() > 128 {
        format!("{}...", String::from_utf16_lossy(&units[..128]))
    } else {
        inspected
    }
}

/// The checks `normalizeSpawnArguments` makes before a child is started: no NUL in the working directory, then in
/// each argument.
fn validate(cwd: &[u16], args: &[Vec<u16>]) -> Result<(), NodeError> {
    if cwd.contains(&0) {
        return Err(NodeError {
            message: format!(
                "The property 'options.cwd' must be a string, Uint8Array, or URL without null bytes. Received {}",
                received(cwd)
            ),
            code: "ERR_INVALID_ARG_VALUE".to_owned(),
        });
    }
    for (index, arg) in args.iter().enumerate() {
        if arg.contains(&0) {
            return Err(NodeError {
                message: format!("The argument 'args[{index}]' must be a string without null bytes. Received {}", received(arg)),
                code: "ERR_INVALID_ARG_VALUE".to_owned(),
            });
        }
    }
    Ok(())
}

/// A spawn that failed, in Node's words.
fn spawn_error(error: &std::io::Error) -> NodeError {
    let code = error.raw_os_error().and_then(devryan_route_common::uv::name_of).unwrap_or("UNKNOWN").to_owned();
    let reported = matches!(code.as_str(), "EACCES" | "EAGAIN" | "EMFILE" | "ENFILE" | "ENOENT");
    let message = if reported && !plant::on(Plant::SpawnErrorWithoutFile) {
        format!("spawn git {code}")
    } else {
        format!("spawn {code}")
    };
    NodeError { message, code }
}

/// A working directory that is a file, or under one: libuv's spawn fails with ENOTDIR, which Node throws at once as
/// `spawn ENOTDIR` (no file name). Rust's own spawn would look `git` up in every PATH folder and answer ENOENT.
fn cwd_error(cwd: &[u16]) -> Result<(), NodeError> {
    let not_a_folder = match std::fs::metadata(os_string(cwd)) {
        Ok(metadata) => !metadata.is_dir(),
        Err(error) => error.raw_os_error() == Some(libc::ENOTDIR),
    };
    if not_a_folder {
        return Err(spawn_error(&std::io::Error::from_raw_os_error(libc::ENOTDIR)));
    }
    Ok(())
}

/// `execFile`'s error message for a child that ended badly: `Command failed: git <args>\n<stderr>`.
pub fn command_failed(args: &[Vec<u16>], stderr: &str) -> String {
    let joined: Vec<String> = args.iter().map(|arg| String::from_utf16_lossy(arg)).collect();
    format!("Command failed: git {}\n{stderr}", joined.join(" "))
}

/// A started child: what `finish` waits for.
pub struct Started {
    child: std::process::Child,
    held: Option<std::process::ChildStdin>,
    done: mpsc::Sender<()>,
    watchdog: std::thread::JoinHandle<bool>,
    stderr: std::thread::JoinHandle<Vec<u8>>,
}

/// Starts `git args` in `cwd`: `Err` when Node would throw or report before the child ran.
pub fn start(cwd: &[u16], args: &[Vec<u16>], stdin: Stdin, timeout: Duration) -> Result<Started, NodeError> {
    validate(cwd, args)?;
    cwd_error(cwd)?;
    let mut command = Command::new("git");
    command.args(args.iter().map(|arg| os_string(arg))).current_dir(os_string(cwd));
    command.stdin(match stdin {
        Stdin::Ignore => Stdio::null(),
        Stdin::OpenPipe | Stdin::EndedPipe => Stdio::piped(),
    });
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| spawn_error(&error))?;
    // An ended pipe is closed now; an open one is held until the child has been reaped.
    let held = child.stdin.take().filter(|_| stdin == Stdin::OpenPipe);
    let pid = child.id();
    // The timeout: SIGTERM once it passes (execFile's killSignal), unless the child ended first.
    let (done, waiting) = mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        if let Err(mpsc::RecvTimeoutError::Timeout) = waiting.recv_timeout(timeout) {
            // SAFETY: signals the child this call started and has not yet reaped (its pid is still its own).
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
            return true;
        }
        false
    });
    let mut stderr_pipe = child.stderr.take();
    let stderr = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    });
    Ok(Started {
        child,
        held,
        done,
        watchdog,
        stderr,
    })
}

impl Started {
    /// Reads the child's output and waits for it.
    pub fn finish(mut self) -> Result<Ran, NodeError> {
        let mut stdout = Vec::new();
        if let Some(pipe) = self.child.stdout.as_mut() {
            let _ = pipe.read_to_end(&mut stdout);
        }
        let stderr = self.stderr.join().unwrap_or_default();
        let status = self.child.wait();
        drop(self.held);
        let _ = self.done.send(());
        let killed = self.watchdog.join().unwrap_or(false);
        let status = status.map_err(|error| spawn_error(&error))?;
        Ok(Ran {
            status: status.code().filter(|_| status.signal().is_none()),
            stdout,
            stderr,
            killed,
        })
    }
}

/// Starts `git args` in `cwd` and waits for it.
pub fn git(cwd: &[u16], args: &[Vec<u16>], stdin: Stdin, timeout: Duration) -> Result<Ran, NodeError> {
    start(cwd, args, stdin, timeout)?.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn inspected_as_node_does() {
        assert_eq!(inspect(&u("a\u{0}b")), "'a\\x00b'");
        assert_eq!(inspect(&u("/tmp/it's\n\u{0}\u{1b}\u{7f}\u{85}é")), "\"/tmp/it's\\n\\x00\\x1B\\x7F\\x85é\"");
        assert_eq!(inspect(&u("/tmp/it's\"\u{0}")), "`/tmp/it's\"\\x00`");
        assert_eq!(inspect(&u("/tmp/it's\"`\u{0}")), "'/tmp/it\\'s\"`\\x00'");
        let mut lone = u("/x");
        lone.push(0xd800);
        assert_eq!(inspect(&lone), "'/x\\ud800'");
        let long = format!("/tmp/{}\u{0}", "a".repeat(200));
        assert_eq!(received(&u(&long)), format!("'/tmp/{}...", "a".repeat(122)));
    }

    #[test]
    fn validated_before_any_child() {
        let error = validate(&u("a\u{0}b"), &[]).unwrap_err();
        assert_eq!(error.code, "ERR_INVALID_ARG_VALUE");
        assert!(error.message.ends_with("Received 'a\\x00b'"));
        let error = validate(&u("/tmp"), &[u("ok"), u("a\u{0}b")]).unwrap_err();
        assert_eq!(error.message, "The argument 'args[1]' must be a string without null bytes. Received 'a\\x00b'");
    }

    #[test]
    fn spawn_errors() {
        assert_eq!(spawn_error(&std::io::Error::from_raw_os_error(libc::ENOENT)).message, "spawn git ENOENT");
        assert_eq!(spawn_error(&std::io::Error::from_raw_os_error(libc::ENOTDIR)).message, "spawn ENOTDIR");
        assert_eq!(spawn_error(&std::io::Error::from_raw_os_error(libc::EACCES)).message, "spawn git EACCES");
    }

    #[test]
    fn cwd_that_is_a_file() {
        let file = std::env::temp_dir().join(format!("devryan-route-evidence-cwd-{}", std::process::id()));
        std::fs::write(&file, b"x").unwrap();
        let utf16 = |path: &std::path::Path| path.to_str().unwrap().encode_utf16().collect::<Vec<u16>>();
        let at_file = cwd_error(&utf16(&file)).err().map(|error| (error.message, error.code));
        let under_file = cwd_error(&utf16(&file.join("sub"))).err().map(|error| (error.message, error.code));
        let missing = cwd_error(&utf16(&file.with_extension("missing"))).is_ok();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(at_file, Some(("spawn ENOTDIR".to_owned(), "ENOTDIR".to_owned())));
        assert_eq!(under_file, Some(("spawn ENOTDIR".to_owned(), "ENOTDIR".to_owned())));
        assert!(missing, "a missing folder is left to the spawn (spawn git ENOENT)");
    }
}
