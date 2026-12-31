//! The server's side of the shell channel when the server is the edge's child
//! (`serve --spawn --shell`): the edge listens on `<dir>/k.sock`, the server
//! connects (`packages/web/server/lib/edge/shell-link.js`), both prove the MAC
//! key, and the rows of `shell.rs` whose owner is the server pass through.
//!
//! The wire format is the shell channel's, with the edge in the shell's place
//! and the server in the edge's: the edge greets, and the proofs name their
//! roles `server` and `relay`, so neither fits the shell channel's handshake.
//!
//! Messages pass at the message level, in order, one reader per direction:
//!
//! - a call or stream the server starts gets an id of the edge's own on the
//!   shell channel (the edge may call there too); its answers, items and end
//!   carry the server's id again, its cancel and credit the edge's;
//! - a call the shell starts keeps its id: the shell's ids are its own;
//! - notifications and pushes pass as they are; the shell's last pushed values
//!   are sent to the server when it connects.
//!
//! What goes to the server waits in an outbox that the link's writer thread
//! empties, so a server that does not read holds up nobody: least of all the
//! shell channel's one reader, which must see the shell go. Of the pushed
//! values only each row's last one waits.
//!
//! Neither end ever waits on one that is gone: when the shell channel ends,
//! the server's calls end with its reason, and later ones are refused; when
//! the server goes, the shell's calls end with `shell_server_gone` and the
//! server's own are cancelled. Before the server has connected the shell's
//! calls are refused with `shell_server_not_connected`.
//!
//! A link can also be lost while the server lives: a line that is not the
//! protocol's, or an outbox past its limit. The server then connects again
//! (shell-link.js) and gets the notifications it missed and the pushed values;
//! only the calls that were open are lost. If it stays without a link,
//! `main.rs` ends it (`unlinked_for`): nobody could ask it anything any more.

use std::collections::{HashMap, VecDeque};
use std::io::{BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::crypto;
use crate::shell::{self, Channel, HANDSHAKE_LINE, HANDSHAKE_TIMEOUT, Kind, MAX_LINE, Origin, ShellError, proof};

/// The socket in the private directory the server connects to.
pub const SOCKET_NAME: &str = "k.sock";
/// The call whose granted answer means the server is about to exit on purpose.
const STOP_ROW: &str = "server.stop";
/// A link that lasted this long worked, also when nobody asked anything over it.
const STEADY: Duration = Duration::from_secs(60);

/// The most that may wait for a server that does not read; past it the link ends.
const OUTBOX_LIMIT: usize = 64 * 1024 * 1024;

struct Link {
    stream: UnixStream,
    closed: AtomicBool,
}

impl Link {
    /// Ends the link: its reader sees the end, and a write blocked by a server that does not read fails.
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// A line that waits to be written to the server.
struct Waiting {
    carries: Carries,
    line: Vec<u8>,
}

#[derive(PartialEq, Eq)]
enum Carries {
    /// The value of this push row.
    Push(String),
    Notification,
    /// A call, or an answer, item, end, cancel or credit of one: of no use past its link.
    Call,
}

impl Carries {
    fn of(message: &Value) -> Self {
        match message.get("push").and_then(Value::as_str) {
            Some(name) => Self::Push(name.to_owned()),
            None if message.get("id").is_none() => Self::Notification,
            None => Self::Call,
        }
    }
}

/// What waits to be written to the server, in order. The link's writer thread
/// takes from it, so nobody who sends ever waits on a server that does not read.
#[derive(Default)]
struct Outbox {
    lines: VecDeque<Waiting>,
    bytes: usize,
}

impl Outbox {
    fn add(&mut self, message: &Value) {
        let carries = Carries::of(message);
        if matches!(carries, Carries::Push(_)) {
            // The reader keeps the last value: one that still waits is of no use to it.
            self.retain(|waiting| waiting.carries != carries);
        }
        let line = format!("{message}\n").into_bytes();
        self.bytes += line.len();
        self.lines.push_back(Waiting { carries, line });
    }
    fn take(&mut self) -> Option<Waiting> {
        let waiting = self.lines.pop_front()?;
        self.bytes -= waiting.line.len();
        Some(waiting)
    }
    fn retain(&mut self, keep: impl Fn(&Waiting) -> bool) {
        self.lines.retain(keep);
        self.bytes = self.lines.iter().map(|waiting| waiting.line.len()).sum();
    }
}

/// A call or stream of the server's that is open on the shell channel.
#[derive(Clone, Copy)]
struct ServerCall {
    server_id: u64,
    /// A stream's `result` only opens it; a call's is its end.
    stream: bool,
}

/// A call of the shell's that the server is answering.
struct ShellCall {
    row: &'static str,
    /// False once the shell gave up on it.
    wanted: bool,
}

#[derive(Default)]
struct State {
    link: Option<Arc<Link>>,
    outbox: Outbox,
    /// When the present link was made.
    linked: Option<Instant>,
    /// The server's link was lost, and no later one has proved itself: the first loss and the last.
    lost: Option<(Instant, Instant)>,
    /// The server's calls and streams on the shell channel: by the edge's id.
    server_calls: HashMap<u64, ServerCall>,
    /// The shell's calls the server is answering, by the shell's id.
    shell_calls: HashMap<u64, ShellCall>,
    /// The server was asked to stop and its link ended before it said whether it did: when.
    stop_unanswered: Option<Instant>,
}

impl State {
    /// One message to the server. Never blocks. Without a link a notification
    /// waits for the next one; the rest is dropped (the pushed values are sent again).
    fn send(&mut self, message: &Value) {
        if self.link.is_none() && Carries::of(message) != Carries::Notification {
            return;
        }
        self.outbox.add(message);
        while self.outbox.bytes > OUTBOX_LIMIT {
            if let Some(link) = &self.link {
                link.close();
                return;
            }
            self.outbox.take();
        }
    }
}

/// Answers a call of the server's that is the edge's own to answer (`Origin::Server`).
pub type OwnHandler = dyn Fn(&str, &Value) -> Result<Value, ShellError> + Send + Sync;

/// What passes between the shell channel and the server.
#[derive(Default)]
pub struct Relay {
    state: Mutex<State>,
    own: OnceLock<Box<OwnHandler>>,
    /// The outbox has a line, or its link was closed.
    filled: Condvar,
    ended: Condvar,
    stopped: AtomicBool,
    /// The edge is ending the server itself: a `server.stop` now would be answered by a stop half done.
    stopping: AtomicBool,
}

fn failure(id: u64, error: &ShellError) -> Value {
    json!({ "id": id, "error": error.to_json() })
}

fn with_id(mut message: Value, id: u64) -> Value {
    message["id"] = json!(id);
    message
}

impl Relay {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// From now on `handler` answers the server's calls of the edge's own rows, each in a thread of its own.
    pub fn answer_own(&self, handler: Box<OwnHandler>) {
        let _ = self.own.set(handler);
    }

    /// A call of one of the edge's own rows; `link` is where it came from and where alone its answer goes.
    fn answer_server(self: &Arc<Self>, link: &Arc<Link>, id: u64, method: String, message: &Value) {
        let (relay, link) = (Arc::clone(self), Arc::clone(link));
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        thread::spawn(move || {
            let answer = match relay.own.get() {
                Some(own) => own(&method, &params),
                None => Err(ShellError::new("shell_no_handler", format!("the edge does not answer {method}"))),
            };
            let answer = match answer {
                Ok(result) => json!({ "id": id, "result": result }),
                Err(error) => failure(id, &error),
            };
            // A server that linked again counts its calls anew: this id may be another call's by now.
            let mut state = relay.lock();
            if state.link.as_ref().is_some_and(|now| Arc::ptr_eq(now, &link)) {
                state.send(&answer);
                relay.filled.notify_all();
            }
        });
    }

    /// Whether the server granted the shell's `server.stop`: it is exiting, and has told the shell.
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// The server was asked to stop and lost its link before it answered, this long
    /// ago: if it then exits with code 0 within the time a stop takes, it did stop.
    pub fn stop_unanswered_for(&self) -> Option<Duration> {
        self.lock().stop_unanswered.map(|since| since.elapsed())
    }

    /// From now on the shell's `server.stop` is refused with `shell_server_stopping`.
    pub fn refuse_stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
    }

    /// How long the server has been without a link that works, once it had one: up to now,
    /// or up to the last loss while a new link stands that has not proved itself.
    pub fn unlinked_for(&self) -> Option<Duration> {
        let state = self.lock();
        let (first, last) = state.lost?;
        Some(if state.link.is_some() { last - first } else { first.elapsed() })
    }

    /// Waits until everything a server that is gone had sent has been passed on, at most `limit`.
    pub fn wait_ended(&self, limit: Duration) {
        let state = self.lock();
        let _ = self.ended.wait_timeout_while(state, limit, |state| state.link.is_some());
    }

    // ---- from the shell channel (shell.rs calls these from its one reader) ----

    /// A valid call row from the shell with no owner in the edge: the server answers it, or the error says why not.
    pub(crate) fn call_from_shell(&self, id: u64, row: &'static str, message: &Value) -> Result<(), ShellError> {
        if row == STOP_ROW && self.stopping.load(Ordering::SeqCst) {
            return Err(ShellError::new("shell_server_stopping", "the edge is already stopping the server"));
        }
        let mut state = self.lock();
        if state.link.is_none() {
            return Err(if state.lost.is_some() {
                ShellError::new("shell_server_gone", "the server has no link to the edge now")
            } else {
                ShellError::new("shell_server_not_connected", "the server is still starting")
            });
        }
        // The link's end answers every call in `shell_calls`, one that was never written included.
        state.shell_calls.insert(id, ShellCall { row, wanted: true });
        state.send(message);
        self.filled.notify_all();
        Ok(())
    }

    /// A notification, push or cancel from the shell, or a refusal of the edge's own.
    pub(crate) fn pass_to_server(&self, message: &Value) {
        self.lock().send(message);
        self.filled.notify_all();
    }

    /// The shell cancels its call `id`; true when the server was answering it.
    /// A stop cannot be taken back: the server goes on with it, and its answer still counts.
    pub(crate) fn cancel_from_shell(&self, id: u64, message: &Value) -> bool {
        let mut state = self.lock();
        match state.shell_calls.get_mut(&id) {
            None => return false,
            Some(call) if call.row == STOP_ROW => call.wanted = false,
            Some(_) => {
                state.shell_calls.remove(&id);
                state.send(message);
                self.filled.notify_all();
            }
        }
        true
    }

    /// An answer, item or end for `id` on the shell channel; true when the call was the server's.
    pub(crate) fn answer_to_server(&self, id: u64, message: &Value) -> bool {
        let mut state = self.lock();
        let Some(call) = state.server_calls.get(&id).copied() else {
            return false;
        };
        let opens = call.stream && message.get("result").is_some();
        if !opens && message.get("item").is_none() {
            state.server_calls.remove(&id);
        }
        state.send(&with_id(message.clone(), call.server_id));
        self.filled.notify_all();
        true
    }

    /// The shell channel ended: the server's calls end with its reason.
    pub(crate) fn shell_ended(&self, reason: &ShellError) {
        let mut state = self.lock();
        for call in std::mem::take(&mut state.server_calls).into_values() {
            state.send(&failure(call.server_id, reason));
        }
        self.filled.notify_all();
    }

    // ---- from the server (its one reader) ----

    /// Writes what waits for the server until the link ends.
    fn write_server(&self, link: &Link) {
        loop {
            let waiting = {
                let mut state = self.lock();
                loop {
                    if link.closed.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Some(waiting) = state.outbox.take() {
                        break waiting;
                    }
                    state = self.filled.wait(state).unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            };
            if (&link.stream).write_all(&waiting.line).is_err() {
                // The link's reader sees the end and does the rest.
                let mut state = self.lock();
                state.outbox.bytes += waiting.line.len();
                state.outbox.lines.push_front(waiting);
                link.close();
                return;
            }
        }
    }

    /// Passes messages both ways until the link ends.
    fn serve(self: &Arc<Self>, mut reader: BufReader<UnixStream>, link: &Arc<Link>, channel: &Channel) {
        let (relay, writing) = (Arc::clone(self), Arc::clone(link));
        let writer = thread::spawn(move || relay.write_server(&writing));
        let broken = loop {
            match shell::read_line(&mut reader, MAX_LINE) {
                Ok(Some(message)) => {
                    if !self.pass_from_server(message, link, channel) {
                        break Some(ShellError::new("shell_protocol", "unreadable message from the server"));
                    }
                }
                Ok(None) => break None,
                Err(error) => break Some(error),
            }
        };
        link.close();
        // Under the lock, so the writer has either seen the end or is waiting to be told.
        drop(self.lock());
        self.filled.notify_all();
        let _ = writer.join();
        let (server_calls, shell_calls) = {
            let mut state = self.lock();
            state.link = None;
            // The next link's: nobody else tells the server what the app told it.
            state.outbox.retain(|waiting| waiting.carries == Carries::Notification);
            let now = Instant::now();
            let steady = state.linked.is_some_and(|since| now - since > STEADY);
            state.lost = Some((state.lost.filter(|_| !steady).map_or(now, |(first, _)| first), now));
            let shell_calls = std::mem::take(&mut state.shell_calls);
            if shell_calls.values().any(|call| call.row == STOP_ROW) {
                state.stop_unanswered = Some(now);
            }
            (std::mem::take(&mut state.server_calls), shell_calls)
        };
        if let Some(reason) = broken {
            crate::util::log_event(&json!({ "event": "server-link-lost", "code": reason.code, "reason": reason.message }));
        }
        for edge_id in server_calls.into_keys() {
            let _ = channel.send(&json!({ "id": edge_id, "cancel": true }));
        }
        let gone = ShellError::new("shell_server_gone", "the server's link ended before it answered");
        for (id, _) in shell_calls.into_iter().filter(|(_, call)| call.wanted) {
            let _ = channel.send(&failure(id, &gone));
        }
        self.ended.notify_all();
    }

    /// One message from the server; false when it is not the protocol's.
    fn pass_from_server(self: &Arc<Self>, message: Value, link: &Arc<Link>, channel: &Channel) -> bool {
        let id = match message.get("id").map(Value::as_u64) {
            Some(None) => return false,
            Some(id) => id,
            None => None,
        };
        let allowed = |name: &str, kind: Kind| shell::row(name).is_some_and(|row| row.from == Origin::Edge && row.kind == kind);
        match (id, message.get("method").and_then(Value::as_str)) {
            (Some(server_id), Some(method)) => {
                let kind = if message.get("stream") == Some(&Value::Bool(true)) {
                    Kind::Stream
                } else {
                    Kind::Call
                };
                if kind == Kind::Call && shell::row(method).is_some_and(|row| row.from == Origin::Server) {
                    self.answer_server(link, server_id, method.to_owned(), &message);
                    return true;
                }
                if !allowed(method, kind) {
                    let error = ShellError::new("shell_unknown_method", format!("{method} is not a server-to-shell {kind:?} row"));
                    self.pass_to_server(&failure(server_id, &error));
                    return true;
                }
                let edge_id = channel.take_id();
                let stream = kind == Kind::Stream;
                self.lock().server_calls.insert(edge_id, ServerCall { server_id, stream });
                // Whoever takes the call out of the map answers it: this, or the channel's end.
                if let Err(error) = channel.send_open(&with_id(message, edge_id))
                    && self.lock().server_calls.remove(&edge_id).is_some()
                {
                    self.pass_to_server(&failure(server_id, &error));
                }
            }
            (None, Some(method)) => {
                if allowed(method, Kind::Notify) {
                    let _ = channel.send(&message);
                }
            }
            (Some(id), None) if message.get("result").is_some() || message.get("error").is_some() => {
                // An answer to a call the shell cancelled is dropped.
                let call = self.lock().shell_calls.remove(&id);
                if let Some(call) = call {
                    let stop = call.row == STOP_ROW;
                    {
                        let mut state = self.lock();
                        state.lost = None;
                        // Before the shell hears it, so nobody who knows the answer still finds it missing here.
                        if stop {
                            state.stop_unanswered = None;
                        }
                    }
                    if call.wanted {
                        let _ = channel.send(&message);
                    }
                    // After it: a granted stop ends the edge, which must not close the channel on its answer.
                    if stop && message.get("result").is_some() {
                        self.stopped.store(true, Ordering::SeqCst);
                    }
                }
            }
            (Some(server_id), None) => {
                let cancel = message.get("cancel") == Some(&Value::Bool(true));
                if !cancel && message.get("credit").is_none() {
                    return false;
                }
                let edge_id = {
                    let mut state = self.lock();
                    let edge_id = state
                        .server_calls
                        .iter()
                        .find(|(_, call)| call.server_id == server_id)
                        .map(|(edge_id, _)| *edge_id);
                    if let (true, Some(edge_id)) = (cancel, edge_id) {
                        state.server_calls.remove(&edge_id);
                    }
                    edge_id
                };
                if let Some(edge_id) = edge_id {
                    let _ = channel.send(&with_id(message, edge_id));
                }
            }
            (None, None) => match message.get("push").and_then(Value::as_str) {
                Some(name) => {
                    if allowed(name, Kind::Push) {
                        let _ = channel.send(&message);
                    }
                }
                None => return false,
            },
        }
        true
    }
}

/// The edge's side of the handshake with the server on a connected `stream`.
fn handshake(mut stream: UnixStream, key: &[u8]) -> Result<(BufReader<UnixStream>, Link), ShellError> {
    let failed = |error: std::io::Error| ShellError::new("shell_handshake", error.to_string());
    stream.set_nonblocking(false).map_err(failed)?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).map_err(failed)?;
    let mut reader = BufReader::new(stream.try_clone().map_err(failed)?);
    let mine = shell::nonce()?;
    shell::write_value(&mut stream, &json!({ "shell": 1, "nonce": mine })).map_err(failed)?;
    let hello = shell::read_line(&mut reader, HANDSHAKE_LINE)?.unwrap_or(Value::Null);
    let theirs = hello.get("nonce").and_then(Value::as_str).unwrap_or_default();
    let given = hello.get("proof").and_then(Value::as_str).unwrap_or_default();
    let expected = proof(key, "server", &mine, theirs);
    if theirs.len() != 43 || !crypto::constant_time_eq(given.as_bytes(), expected.as_bytes()) {
        return Err(ShellError::new("shell_proof_invalid", "the server did not prove the key"));
    }
    shell::write_value(&mut stream, &json!({ "proof": proof(key, "relay", theirs, &mine) })).map_err(failed)?;
    stream.set_read_timeout(None).map_err(failed)?;
    Ok((
        reader,
        Link {
            stream,
            closed: AtomicBool::new(false),
        },
    ))
}

/// `k.sock`, bound in the private directory and removed when dropped.
pub struct Listener {
    path: PathBuf,
    stopping: Arc<AtomicBool>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Binds `<dir>/k.sock` and passes messages between `channel` and the peer that
/// proves `key`: one at a time, so another waits without a hello. A server
/// whose link was lost connects again.
pub fn listen(dir: &Path, key: Vec<u8>, relay: Arc<Relay>, channel: Arc<Channel>) -> Result<Listener, String> {
    let path = dir.join(SOCKET_NAME);
    let listener = UnixListener::bind(&path).map_err(|error| format!("bind {}: {error}", path.display()))?;
    listener.set_nonblocking(true).map_err(|error| error.to_string())?;
    let stopping = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&stopping);
    thread::Builder::new()
        .name("shell-relay".into())
        .spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let Ok((stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let Ok((reader, link)) = handshake(stream, &key) else { continue };
                let link = Arc::new(link);
                // Under the pushed values' lock, so a value pushed meanwhile is not overtaken by an older one.
                channel.with_pushed(|pushed| {
                    let mut state = relay.lock();
                    state.link = Some(Arc::clone(&link));
                    state.linked = Some(Instant::now());
                    for (name, value) in pushed {
                        state.send(&json!({ "push": name, "value": value }));
                    }
                });
                relay.serve(reader, &link, &channel);
            }
        })
        .map_err(|error| error.to_string())?;
    Ok(Listener { path, stopping })
}
