//! The questions `ssh` asks while it logs in: a password, a passphrase, an
//! unknown host key. `ssh` starts the edge's own binary as `SSH_ASKPASS`; that
//! process only carries the question over `a.sock` to the edge, which asks the
//! app (`ssh.ask`), and prints the answer to `ssh`'s pipe. An answer is in no
//! argument, environment, file or log, and none is kept.
//!
//! The edge listens to nobody but a process that an `ssh` it started has started
//! in turn (the line of parents, and the process group), and looks again before
//! it answers. That `ssh` has not logged in yet: whatever comes after the login
//! is the remote's doing. An `ssh` of an automatic reconnect asks nobody. One question is asked at a time, with the name of
//! the remote it is for.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use super::plain::plain;
use crate::answer::iso_date;
use crate::shell::ShellError;
use crate::sys;

/// The socket in the private directory the messenger connects to.
pub const SOCKET_NAME: &str = "a.sock";
/// Names that socket to the messenger; its presence is what makes the edge's binary one.
pub const SOCKET_ENV: &str = "DEVRYAN_EDGE_ASKPASS";
/// How long the user has for one answer.
pub const ANSWER_TIME: Duration = Duration::from_secs(120);

/// The questions one login may ask; a remote decides how many it asks.
const MOST_QUESTIONS: usize = 12;
const MOST_TEXT: usize = 500;
const MOST_MESSAGE: u64 = 32 * 1024;
/// `ssh` reads no longer answer.
const MOST_ANSWER: usize = 1023;
const LOG_LINES: usize = 1200;
const LOG_TEXT: usize = 500;

/// Asks the app: the question, and whether an answer is still of use. `None` when there is none.
pub type Ask = dyn Fn(Value, &dyn Fn() -> bool) -> Option<Value> + Send + Sync;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a remote's log keeps: the last lines, each as plain text after its time.
#[derive(Default)]
pub struct Log(Mutex<VecDeque<String>>);

impl Log {
    pub fn add(&self, line: &str) {
        let line = plain(line, LOG_TEXT);
        let mut lines = lock(&self.0);
        if !line.is_empty() {
            lines.push_back(format!("{} {line}", iso_date(SystemTime::now())));
        }
        while lines.len() > LOG_LINES {
            lines.pop_front();
        }
    }
    pub fn last(&self, most: usize) -> Vec<String> {
        let lines = lock(&self.0);
        lines.iter().skip(lines.len().saturating_sub(most)).cloned().collect()
    }
    pub fn clear(&self) {
        lock(&self.0).clear();
    }
}

/// One login of one remote: from the start of its `ssh` to its end.
pub struct Session {
    pub id: String,
    pub name: String,
    pub log: Arc<Log>,
    /// Made by `ssh` once it is logged in, and not before.
    pub control: PathBuf,
    /// Whether the user may be asked: they want this connection now, and it does not come back by itself.
    pub may_ask: Arc<AtomicBool>,
    logged_in: AtomicBool,
    closed: AtomicBool,
    asking: AtomicUsize,
    asked: AtomicUsize,
    failed: Mutex<Option<ShellError>>,
}

impl Session {
    pub fn new(id: &str, name: &str, log: Arc<Log>, control: PathBuf, may_ask: Arc<AtomicBool>) -> Arc<Self> {
        Arc::new(Self {
            id: id.to_owned(),
            name: plain(name, 100),
            log,
            control,
            may_ask,
            logged_in: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            asking: AtomicUsize::new(0),
            asked: AtomicUsize::new(0),
            failed: Mutex::new(None),
        })
    }
    /// True from the login on, also once `ssh` has ended and taken its socket along.
    pub fn logged_in(&self) -> bool {
        if self.control.exists() {
            self.logged_in.store(true, Ordering::SeqCst);
        }
        self.logged_in.load(Ordering::SeqCst)
    }
    /// Nobody waits for this login any more.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
    /// The user is being asked: the time is theirs, not the remote's.
    pub fn asking(&self) -> bool {
        self.asking.load(Ordering::SeqCst) > 0
    }
    /// Why the login cannot succeed any more, once a question had no answer.
    pub fn failed(&self) -> Option<ShellError> {
        lock(&self.failed).clone()
    }
    fn fail(&self, code: &str, message: &str) {
        lock(&self.failed).get_or_insert_with(|| ShellError::new(code, message));
    }
    /// The code of a connection that only the user can bring back.
    pub const SIGN_IN_AGAIN: &str = "ssh_sign_in_again";
    pub fn sign_in_again() -> ShellError {
        ShellError::new(
            Self::SIGN_IN_AGAIN,
            "the connection was lost and needs you to sign in again: connect to the remote",
        )
    }
    fn wanted(&self) -> bool {
        !self.closed.load(Ordering::SeqCst) && lock(&self.failed).is_none()
    }
}

/// What a question is, by the words `ssh` itself uses. What the remote makes
/// it ask starts with `(user@host)`; anything not known counts as the remote's.
fn kind_of(prompt: &str) -> &'static str {
    let text = prompt.trim();
    if text.starts_with("The authenticity of host '") && text.contains("(yes/no") {
        "host_key"
    } else if text.starts_with("Enter passphrase for ") {
        "passphrase"
    } else if text.starts_with("Enter PIN for ") {
        "pin"
    } else if text
        .strip_suffix("'s password:")
        .is_some_and(|who| !who.starts_with('(') && !who.contains(char::is_whitespace))
    {
        "password"
    } else {
        "remote"
    }
}

/// Where the questions of every login arrive, and the one place they are asked from.
pub struct Desk {
    ask: Box<Ask>,
    /// By the process id of the `ssh`, which leads its own process group.
    sessions: Mutex<HashMap<i32, Arc<Session>>>,
    one: Mutex<()>,
}

impl Desk {
    pub fn new(ask: Box<Ask>) -> Arc<Self> {
        Arc::new(Self {
            ask,
            sessions: Mutex::default(),
            one: Mutex::new(()),
        })
    }

    /// Starts an `ssh` with `start`, which returns its process id, and answers it as `session`.
    pub fn start<T, E>(&self, session: &Arc<Session>, start: impl FnOnce() -> Result<(i32, T), E>) -> Result<T, E> {
        // Held over the start: a question that comes at once finds its session.
        let mut sessions = lock(&self.sessions);
        let (pid, started) = start()?;
        sessions.insert(pid, Arc::clone(session));
        Ok(started)
    }

    pub fn forget(&self, pid: i32) {
        if let Some(session) = lock(&self.sessions).remove(&pid) {
            session.close();
        }
    }

    /// Asks the app one question when it is this one's turn.
    fn put(&self, session: &Session, question: Value, wanted: &dyn Fn() -> bool) -> Option<Value> {
        session.asking.fetch_add(1, Ordering::SeqCst);
        let answer = {
            let _one = lock(&self.one);
            wanted().then(|| (self.ask)(question, wanted)).flatten()
        };
        session.asking.fetch_sub(1, Ordering::SeqCst);
        answer
    }

    /// The edge's own question, for the password of a server it is about to start on the remote.
    /// Empty when the user wants none.
    pub fn ask_server_password(&self, session: &Session, wanted: &dyn Fn() -> bool) -> Result<String, ShellError> {
        if !session.may_ask.load(Ordering::SeqCst) {
            return Err(Session::sign_in_again());
        }
        let question = json!({ "id": session.id, "name": session.name, "kind": "server_password", "text": "", "again": false });
        let answer = self.put(session, question, wanted).as_mut().and_then(take_answer);
        answer.ok_or_else(|| ShellError::new("ssh_cancelled", "the question was not answered"))
    }

    /// The answer for `ssh`, or `None`: the login then has failed, or was over.
    fn answer(&self, session: &Session, prompt: &str) -> Option<String> {
        if session.logged_in() || !session.wanted() {
            session.log.add("A question after the login was refused");
            return None;
        }
        let kind = kind_of(prompt);
        if !session.may_ask.load(Ordering::SeqCst) {
            session.log.add(&format!("ssh asks for an answer ({kind}); an automatic reconnect asks nobody"));
            lock(&session.failed).get_or_insert_with(Session::sign_in_again);
            return None;
        }
        if session.asked.fetch_add(1, Ordering::SeqCst) >= MOST_QUESTIONS {
            session.fail("ssh_too_many_questions", "the remote kept asking questions");
            return None;
        }
        let mut question = json!({
            "id": session.id, "name": session.name, "kind": kind, "text": plain(prompt, MOST_TEXT),
            "again": session.asked.load(Ordering::SeqCst) > 1,
        });
        if kind == "host_key" {
            let fingerprint = prompt
                .split_whitespace()
                .map(|word| word.trim_end_matches('.'))
                .find(|word| word.starts_with("SHA256:"));
            question["fingerprint"] = json!(fingerprint.map(|text| plain(text, 100)));
        }
        session.log.add(&format!("ssh asks for an answer ({kind})"));
        let mut answer = self.put(session, question, &|| session.wanted() && !session.logged_in());
        if kind == "host_key" {
            if answer.is_some_and(|answer| answer["accept"] == json!(true)) {
                return Some("yes".into());
            }
            session.fail("ssh_host_key_refused", "the host key was not accepted");
            return None;
        }
        let answer = answer.as_mut().and_then(take_answer);
        if answer.is_none() {
            session.fail("ssh_cancelled", "the question was not answered");
        }
        answer
    }

    /// The session of the `ssh` that started the process `pid`, and the line of parents that says so.
    fn asker(&self, pid: i32) -> Option<(Arc<Session>, Vec<sys::Process>)> {
        let group = sys::process_group(pid).ok()?;
        let session = Arc::clone(lock(&self.sessions).get(&group)?);
        // Anybody may join a group; the leader of this one is the `ssh` itself.
        Some((session, sys::descent(pid, group)?))
    }

    fn serve(&self, mut stream: UnixStream) {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let Ok(pid) = sys::peer_pid(stream.as_raw_fd()) else { return };
        let Some((session, line_of_parents)) = self.asker(pid) else { return };
        let mut line = String::new();
        if BufReader::new((&stream).take(MOST_MESSAGE)).read_line(&mut line).is_err() {
            return;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else { return };
        let prompt = message["prompt"].as_str().unwrap_or_default();
        match message["hint"].as_str() {
            None => {
                if let Some(answer) = self.answer(&session, prompt) {
                    // The first byte says there is one: an empty answer is an answer too.
                    let mut answer = answer.into_bytes();
                    // The same processes as before the user typed: a number may be another's by now.
                    if self.asker(pid).is_some_and(|(_, now)| now == line_of_parents) {
                        let _ = stream.write_all(b"=").and_then(|()| stream.write_all(&answer));
                    } else {
                        session.log.add("An answer was thrown away: nobody of ssh's waits for it any more");
                    }
                    answer.fill(0);
                }
            }
            // Only told, such as to touch a security key.
            Some("none") => session.log.add(prompt),
            // A yes or no that no login asks for.
            Some(_) => session.log.add("ssh asked for a permission, which was refused"),
        }
    }
}

/// The text the app sent, taken out of its message; nothing when `ssh` could not read it as one line.
fn take_answer(message: &mut Value) -> Option<String> {
    match message.get_mut("answer").map(Value::take) {
        Some(Value::String(text)) if text.len() <= MOST_ANSWER && !text.contains(['\n', '\r', '\0']) => Some(text),
        _ => None,
    }
}

/// `a.sock`, bound in the private directory; removed when dropped.
pub struct Listener {
    pub path: PathBuf,
    stopping: Arc<AtomicBool>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn listen(dir: &Path, desk: Arc<Desk>) -> std::io::Result<Listener> {
    let path = dir.join(SOCKET_NAME);
    let listener = UnixListener::bind(&path)?;
    listener.set_nonblocking(true)?;
    let stopping = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&stopping);
    thread::Builder::new().name("ssh-questions".into()).spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            if let Ok(true) = sys::wait_readable(listener.as_raw_fd(), Some(Duration::from_millis(250)))
                && let Ok((stream, _)) = listener.accept()
            {
                let desk = Arc::clone(&desk);
                thread::spawn(move || desk.serve(stream));
            }
        }
    })?;
    Ok(Listener { path, stopping })
}

/// The messenger `ssh` starts: the question to the edge, its answer to stdout. The exit code.
pub fn messenger(socket: &Path, prompt: &str) -> u8 {
    let hint = std::env::var("SSH_ASKPASS_PROMPT").ok();
    let carried = UnixStream::connect(socket).and_then(|mut stream| {
        writeln!(stream, "{}", json!({ "prompt": prompt, "hint": hint }))?;
        // Large enough from the start: a vector that grows leaves copies behind.
        let mut answer = Vec::with_capacity(4 * MOST_ANSWER);
        stream.read_to_end(&mut answer)?;
        Ok(answer)
    });
    match carried {
        Ok(mut answer) if answer.first() == Some(&b'=') => {
            answer.push(b'\n');
            // Past std's own stdout, which would keep a copy in its buffer.
            let written = std::io::stdout()
                .as_fd()
                .try_clone_to_owned()
                .and_then(|out| std::fs::File::from(out).write_all(&answer[1..]));
            answer.fill(0);
            u8::from(written.is_err())
        }
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::kind_of;

    #[test]
    fn a_question_is_the_remotes_unless_ssh_words_it() {
        assert_eq!(kind_of("me@box's password: "), "password");
        assert_eq!(kind_of("Enter passphrase for key '/k': "), "passphrase");
        assert_eq!(kind_of("Enter PIN for ED25519-SK key /k: "), "pin");
        assert_eq!(
            kind_of("The authenticity of host 'box' can't be established.\nAre you sure (yes/no/[fingerprint])? "),
            "host_key"
        );
        assert_eq!(kind_of("(me@box) Enter passphrase for key '/k': "), "remote");
        assert_eq!(kind_of("(me@box) me@box's password: "), "remote");
        assert_eq!(kind_of("Your bank's password: "), "remote");
        assert_eq!(kind_of("Code: "), "remote");
    }
}
