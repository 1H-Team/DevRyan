//! The shell channel (design 35 §1.5, package X4-shell): the edge's end of
//! the private socket `<dir>/s.sock` on which Electron main listens. The edge
//! connects and both ends prove the MAC key; then JSON lines flow both ways.
//!
//! Handshake (each line one JSON object, at most `HANDSHAKE_LINE` bytes):
//!
//! ```text
//! shell -> edge  {"shell":1,"nonce":"<base64url, 32 bytes>"}
//! edge  -> shell {"shell":1,"nonce":"<base64url, 32 bytes>","proof":"<proof(key, \"edge\", shellNonce, edgeNonce)>"}
//! shell -> edge  {"proof":"<proof(key, \"shell\", edgeNonce, shellNonce)>"}
//! ```
//!
//! `proof(key, role, theirs, mine)` is `base64url(HMAC-SHA256(key,
//! "devryan-shell-" + role + "\n" + theirs + "\n" + mine))`. A wrong proof
//! closes the connection with nothing more written. After the handshake
//! (each line at most `MAX_LINE` bytes):
//!
//! - a call: `{"id":N,"method":M,"params":P}` with `"deadlineMs":D` when the
//!   caller has a deadline (none today means none sent), and `"stream":true,
//!   "window":W` for a stream;
//! - its answer: `{"id":N,"result":R}` or `{"id":N,"error":{"code","message"}}`;
//!   a stream's answer opens it, then `{"id":N,"item":X}` while the caller has
//!   granted credit, then `{"id":N,"end":true}` or an error;
//! - from the caller: `{"id":N,"cancel":true}` (a deadline passed or the
//!   consumer stopped) and `{"id":N,"credit":K}` (K more items);
//! - a notification: `{"method":M,"params":P}` (no id, no answer);
//! - a pushed value: `{"push":NAME,"value":V}`; the reader keeps the last one.
//!
//! Ids are each side's own: an answer, item or end names the receiver's call,
//! a cancel or credit names the sender's. Anything else from the peer ends the
//! channel (`shell_protocol`). When the channel ends, for any reason, every
//! pending call and stream ends with an error at once: no call waits on a
//! peer that is gone. A failed write does not end it by itself: it shuts the
//! write side only and, from then on, every write is refused with its reason
//! without touching the socket (no write starts after a failed one), but what
//! the peer sent is still read and delivered in order, and the channel ends
//! when the reader reaches the end of it (a call with a deadline still ends at
//! its deadline).
//!
//! The owner rule: until a row's owner moves into the edge (X4d), the server
//! keeps calling Electron's callbacks in-process and Electron keeps calling
//! the server's handle in-process. The edge calls Electron only for rows it
//! owns, and answers a call from Electron only with a handler registered in
//! `Owners`; any other row is answered `shell_owner_in_process`, so a call
//! routed too early fails at once instead of hanging. That is `--hold`. Under
//! `--spawn --shell` the server is the edge's child and owns those rows from
//! there: `Owners::relayed` passes them to it and its calls to the shell
//! (relay.rs), and a handler in the edge still wins.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::relay::Relay;
use crate::{crypto, sys};

/// The channel's socket in the private directory.
pub const SOCKET_NAME: &str = "s.sock";
/// The most one message may carry after the handshake.
pub const MAX_LINE: usize = 8 * 1024 * 1024;
/// The most one handshake line may carry.
pub const HANDSHAKE_LINE: usize = 1024;
/// How long either end waits for the other's handshake line.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Items a stream's consumer grants at once; it grants one more per item it takes.
pub const STREAM_WINDOW: u64 = 8;
/// How often a pushed value is pushed by `spawn_pusher` (the diagnostics row).
pub const PUSH_INTERVAL: Duration = Duration::from_secs(1);

/// Which end of the channel starts a row's message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// The server, through the edge, until the row's owner is in the edge.
    Edge,
    /// The edge itself and never the server.
    EdgeAlone,
    Shell,
    /// The server, answered by the edge itself: neither goes to the shell nor may come from it.
    Server,
}

/// What a row's message is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Awaited; answered with a result or an error.
    Call,
    /// Opened like a call, then items under credit until it ends.
    Stream,
    /// No answer.
    Notify,
    /// The reader keeps the last value.
    Push,
}

/// One message of design §1.5's table.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub name: &'static str,
    pub kind: Kind,
    pub from: Origin,
    /// What the row replaces today (for the documentation and the tests).
    pub today: &'static str,
}

const fn entry(name: &'static str, kind: Kind, from: Origin, today: &'static str) -> Row {
    Row { name, kind, from, today }
}

/// Every row of design 35 §1.5 that travels on the channel. `getPort` is the
/// edge's ready line and `getBrowserCdpDiscoveryToken` is handed once on the
/// key pipe (`browserCdpDiscoveryToken`); neither is a message. No caller has
/// a deadline today, so none of these sends one yet.
pub const ROWS: &[Row] = &[
    entry("checkpoint", Kind::Call, Origin::Edge, "onRuntimeBundleCheckpoint"),
    entry("restartHost", Kind::Call, Origin::Edge, "onRestartHost"),
    entry("desktop.notification", Kind::Notify, Origin::Edge, "onDesktopNotification"),
    entry("openCode.startupStatus", Kind::Notify, Origin::Edge, "onOpenCodeStartupStatus"),
    entry("window.focused", Kind::Push, Origin::Shell, "getIsWindowFocused"),
    entry("browserCdp.bridgeStatus", Kind::Call, Origin::Edge, "getBrowserCdpBridgeStatus"),
    entry("browserLease.snapshot", Kind::Call, Origin::Edge, "getBrowserLeaseObservationSnapshot"),
    entry("browserLease.create", Kind::Call, Origin::Edge, "createBrowserLease"),
    entry("browserLease.touch", Kind::Call, Origin::Edge, "touchBrowserLease"),
    entry("browserLease.release", Kind::Call, Origin::Edge, "releaseBrowserLease"),
    entry("browserLease.closed", Kind::Notify, Origin::Shell, "createBrowserLease's onClosed callback"),
    entry("browser.managedEnvironment", Kind::Call, Origin::Edge, "getManagedBrowserEnvironment"),
    entry("app.metrics", Kind::Call, Origin::Edge, "getAppMetrics"),
    entry("browserLease.observe", Kind::Stream, Origin::Edge, "openBrowserLeaseObservationStream"),
    entry("runtimeBundle.inspect", Kind::Call, Origin::Shell, "handle.runtimeBundle.inspect"),
    entry("runtimeBundle.resume", Kind::Call, Origin::Shell, "handle.runtimeBundle.resume"),
    entry("issueLocalOwnerSession", Kind::Call, Origin::Shell, "handle.issueLocalOwnerSession"),
    entry("quitRisk.status", Kind::Call, Origin::Shell, "handle.getQuitRiskStatus"),
    entry("openCode.restart", Kind::Call, Origin::Shell, "handle.restartOpenCode"),
    entry(
        "openCode.resumeDeferredStartup",
        Kind::Call,
        Origin::Shell,
        "handle.resumeDeferredOpenCodeStartup",
    ),
    entry("openCode.isReady", Kind::Call, Origin::Shell, "handle.isReady"),
    entry("server.stop", Kind::Call, Origin::Shell, "handle.stop"),
    entry(
        "diagnostics",
        Kind::Push,
        Origin::Edge,
        "handle.getSessionChangeReadDiagnostics, handle.getHostStallDiagnostics",
    ),
    // SSH remotes (ssh/mod.rs): the app asks the server, the server the edge, and the edge the app for an answer.
    entry("sshRemotes.list", Kind::Call, Origin::Shell, "Electron's own SSH manager"),
    entry("sshRemotes.save", Kind::Call, Origin::Shell, "Electron's own SSH manager"),
    entry("sshRemotes.import", Kind::Call, Origin::Shell, "Electron's own SSH manager"),
    entry("sshRemotes.connect", Kind::Call, Origin::Shell, "Electron's own SSH manager"),
    entry("sshRemotes.disconnect", Kind::Call, Origin::Shell, "Electron's own SSH manager"),
    entry("sshRemotes.logs", Kind::Call, Origin::Shell, "Electron's own SSH manager"),
    entry("ssh.check", Kind::Call, Origin::Server, "none"),
    entry("ssh.hosts", Kind::Call, Origin::Server, "none"),
    entry("ssh.open", Kind::Call, Origin::Server, "none"),
    entry("ssh.close", Kind::Call, Origin::Server, "none"),
    entry("ssh.status", Kind::Call, Origin::Server, "none"),
    entry("ssh.logs", Kind::Call, Origin::Server, "none"),
    entry("ssh.ask", Kind::Call, Origin::EdgeAlone, "Electron's askpass dialogs"),
    entry("sshRemotes.changed", Kind::Notify, Origin::EdgeAlone, "Electron's SSH status event"),
];

/// The row named `name`.
pub fn row(name: &str) -> Option<&'static Row> {
    ROWS.iter().find(|row| row.name == name)
}

/// An error a call or stream ends with: a code and a message, never a secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellError {
    pub code: String,
    pub message: String,
}

impl ShellError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
    pub(crate) fn to_json(&self) -> Value {
        json!({ "code": self.code, "message": self.message })
    }
    fn from_json(value: &Value) -> Self {
        let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let code = text("code");
        Self {
            code: if code.is_empty() { "shell_remote_error".into() } else { code },
            message: text("message"),
        }
    }
}

impl std::fmt::Display for ShellError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ShellError {}

/// Set when the caller cancels an incoming call or the channel ends.
#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    fn set(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

pub type CallHandler = Arc<dyn Fn(Value, Cancel) -> Result<Value, ShellError> + Send + Sync>;
pub type NotifyHandler = Arc<dyn Fn(Value) + Send + Sync>;

/// The rows whose owner is in the edge: a handler per call or notification
/// from Electron. Empty in the product until X4d moves an owner.
#[derive(Clone, Default)]
pub struct Owners {
    calls: HashMap<&'static str, CallHandler>,
    notifications: HashMap<&'static str, NotifyHandler>,
    /// The supervised server, which owns every row without a handler here.
    relay: Option<Arc<Relay>>,
}

impl Owners {
    /// Every row still owned in-process (the product today).
    pub fn in_process() -> Self {
        Self::default()
    }
    /// Every row without a handler in the edge is owned by the edge's own child, behind `relay`.
    pub fn relayed(mut self, relay: Arc<Relay>) -> Self {
        self.relay = Some(relay);
        self
    }
    /// The edge answers the call row `name` from Electron with `handler`.
    pub fn call(mut self, name: &str, handler: impl Fn(Value, Cancel) -> Result<Value, ShellError> + Send + Sync + 'static) -> Self {
        let row = row(name)
            .filter(|row| row.from == Origin::Shell && row.kind == Kind::Call)
            .expect("a call row from the shell");
        self.calls.insert(row.name, Arc::new(handler));
        self
    }
    /// The edge takes the notification row `name` from Electron with `handler`.
    pub fn notification(mut self, name: &str, handler: impl Fn(Value) + Send + Sync + 'static) -> Self {
        let row = row(name)
            .filter(|row| row.from == Origin::Shell && row.kind == Kind::Notify)
            .expect("a notification row from the shell");
        self.notifications.insert(row.name, Arc::new(handler));
        self
    }
}

/// What a pending outgoing call or stream receives.
enum Delivery {
    Result(Value),
    Error(ShellError),
    Item(Value),
    End,
}

struct State {
    open: bool,
    ended: Option<ShellError>,
    /// Set by the first failed write: every later write is refused with it,
    /// while the reader goes on to the end of what the peer sent.
    write_failed: Option<ShellError>,
    pending: HashMap<u64, Sender<Delivery>>,
    incoming: HashMap<u64, Incoming>,
}

/// An incoming call or stream the edge is answering.
struct Incoming {
    cancel: Cancel,
}

/// One authenticated channel to Electron.
pub struct Channel {
    writer: Mutex<UnixStream>,
    /// Shuts the socket down without the writer's lock, so ending the channel
    /// never waits on a write blocked by a peer that stopped reading.
    shutdown: UnixStream,
    state: Mutex<State>,
    ended: Condvar,
    next_id: AtomicU64,
    pushed: Mutex<HashMap<String, Value>>,
    owners: Owners,
}

/// The handshake proof `role` sends.
pub fn proof(key: &[u8], role: &str, theirs: &str, mine: &str) -> String {
    crypto::base64url(&crypto::hmac_sha256(key, format!("devryan-shell-{role}\n{theirs}\n{mine}").as_bytes()))
}

pub(crate) fn read_line(reader: &mut impl BufRead, limit: usize) -> Result<Option<Value>, ShellError> {
    let mut line = Vec::new();
    let read = reader
        .by_ref()
        .take(limit as u64 + 1)
        .read_until(b'\n', &mut line)
        .map_err(|error| ShellError::new("shell_peer_gone", format!("the shell channel could not be read: {error}")))?;
    if read == 0 {
        return Ok(None);
    }
    if line.last() != Some(&b'\n') {
        return Err(if line.len() > limit {
            ShellError::new("shell_protocol", format!("a message passed {limit} bytes"))
        } else {
            ShellError::new("shell_peer_gone", "the shell channel ended inside a message")
        });
    }
    match serde_json::from_slice::<Value>(&line) {
        Ok(value @ Value::Object(_)) => Ok(Some(value)),
        _ => Err(ShellError::new("shell_protocol", "a message is not one JSON object")),
    }
}

pub(crate) fn nonce() -> Result<String, ShellError> {
    sys::random_bytes(32)
        .map(|bytes| crypto::base64url(&bytes))
        .map_err(|error| ShellError::new("shell_handshake", format!("no random nonce: {error}")))
}

pub(crate) fn write_value(stream: &mut UnixStream, value: &Value) -> std::io::Result<()> {
    let mut line = value.to_string().into_bytes();
    line.push(b'\n');
    stream.write_all(&line)
}

impl Channel {
    /// Connects to Electron's `s.sock` at `path`, proves `key` and checks
    /// Electron's proof within `timeout`, then starts reading. Refused with
    /// `shell_connect`, `shell_handshake` or `shell_proof_invalid`.
    pub fn connect(path: &Path, key: &[u8], owners: Owners, timeout: Duration) -> Result<Arc<Self>, ShellError> {
        let stream = UnixStream::connect(path).map_err(|error| ShellError::new("shell_connect", format!("{}: {error}", path.display())))?;
        Self::handshake(stream, key, owners, timeout)
    }

    /// The edge's side of the handshake on an already connected `stream`.
    pub fn handshake(mut stream: UnixStream, key: &[u8], owners: Owners, timeout: Duration) -> Result<Arc<Self>, ShellError> {
        let failed = |error: std::io::Error| ShellError::new("shell_handshake", error.to_string());
        stream.set_read_timeout(Some(timeout)).map_err(failed)?;
        let mut reader = BufReader::new(stream.try_clone().map_err(failed)?);
        let hello = read_line(&mut reader, HANDSHAKE_LINE)
            .map_err(|error| ShellError::new("shell_handshake", error.message))?
            .ok_or_else(|| ShellError::new("shell_handshake", "the shell closed before its hello"))?;
        let theirs = match (hello.get("shell"), hello.get("nonce").and_then(Value::as_str)) {
            (Some(Value::Number(version)), Some(nonce)) if version.as_u64() == Some(1) && nonce.len() == 43 => nonce.to_owned(),
            _ => return Err(ShellError::new("shell_handshake", "the shell's hello is not version 1 with a 32-byte nonce")),
        };
        let mine = nonce()?;
        write_value(&mut stream, &json!({ "shell": 1, "nonce": mine, "proof": proof(key, "edge", &theirs, &mine) })).map_err(failed)?;
        let answer = read_line(&mut reader, HANDSHAKE_LINE)
            .map_err(|error| ShellError::new("shell_handshake", error.message))?
            .ok_or_else(|| ShellError::new("shell_proof_invalid", "the shell closed instead of proving the key"))?;
        let expected = proof(key, "shell", &mine, &theirs);
        let given = answer.get("proof").and_then(Value::as_str).unwrap_or_default();
        if !crypto::constant_time_eq(given.as_bytes(), expected.as_bytes()) {
            return Err(ShellError::new("shell_proof_invalid", "the shell did not prove the key"));
        }
        stream.set_read_timeout(None).map_err(failed)?;
        let shutdown = stream.try_clone().map_err(failed)?;
        let channel = Arc::new(Self {
            writer: Mutex::new(stream),
            shutdown,
            state: Mutex::new(State {
                open: true,
                ended: None,
                write_failed: None,
                pending: HashMap::new(),
                incoming: HashMap::new(),
            }),
            ended: Condvar::new(),
            next_id: AtomicU64::new(1),
            pushed: Mutex::new(HashMap::new()),
            owners,
        });
        let reading = Arc::clone(&channel);
        thread::Builder::new()
            .name("shell-channel".into())
            .spawn(move || reading.read_loop(reader))
            .map_err(|error| ShellError::new("shell_handshake", error.to_string()))?;
        Ok(channel)
    }

    /// Whether the channel is still open.
    pub fn is_open(&self) -> bool {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).open
    }

    /// Why the channel ended, once it has.
    pub fn ended(&self) -> Option<ShellError> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).ended.clone()
    }

    /// Waits until the channel ends or `timeout` passes; true when it ended.
    pub fn wait_ended(&self, timeout: Duration) -> bool {
        let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (state, _) = self
            .ended
            .wait_timeout_while(state, timeout, |state| state.open)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !state.open
    }

    /// The last value Electron pushed for the push row `name` (`window.focused`).
    pub fn last_pushed(&self, name: &str) -> Option<Value> {
        self.pushed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(name).cloned()
    }

    /// Runs `with` on the shell's last pushed values; none is stored or passed on meanwhile.
    pub(crate) fn with_pushed(&self, with: impl FnOnce(&HashMap<String, Value>)) {
        with(&self.pushed.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    }

    /// An id for a call on this channel.
    pub(crate) fn take_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::SeqCst)
    }

    /// `send`, refused with the channel's reason once it has ended.
    pub(crate) fn send_open(&self, value: &Value) -> Result<(), ShellError> {
        match self.ended() {
            Some(reason) => Err(reason),
            None => self.send(value),
        }
    }

    /// Ends the channel: every pending call and stream ends with `shell_closed`.
    pub fn close(&self) {
        self.end(ShellError::new("shell_closed", "the shell channel was closed"));
    }

    fn end(&self, reason: ShellError) {
        let pending = {
            let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !state.open {
                return;
            }
            state.open = false;
            state.ended = Some(reason.clone());
            for incoming in state.incoming.values() {
                incoming.cancel.set();
            }
            state.incoming.clear();
            std::mem::take(&mut state.pending)
        };
        for sender in pending.into_values() {
            let _ = sender.send(Delivery::Error(reason.clone()));
        }
        let _ = self.shutdown.shutdown(std::net::Shutdown::Both);
        self.ended.notify_all();
        if let Some(relay) = &self.owners.relay {
            relay.shell_ended(&reason);
        }
    }

    /// Writes one message. A failed write refuses every later one but does
    /// not end the channel: the pending calls and streams end only when the
    /// reader has delivered everything the peer sent before it went away, so
    /// the error never overtakes an answer or item already on its way.
    ///
    /// The failure is recorded and the write side shut down before the
    /// writer's lock is released, so no write starts after a failed one (none
    /// can append to a half-written line): every writer that takes the lock
    /// afterwards, including one already waiting on it, is refused with the
    /// first failure's reason without touching the socket.
    pub(crate) fn send(&self, value: &Value) -> Result<(), ShellError> {
        let mut writer = self.writer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // Lock order: the writer's, then the state's (nothing takes them the other way round).
        let failed = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).write_failed.clone();
        if let Some(failed) = failed {
            return Err(failed);
        }
        write_value(&mut writer, value).map_err(|error| {
            let reason = ShellError::new("shell_peer_gone", format!("the shell channel could not be written: {error}"));
            let reason = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .write_failed
                .get_or_insert(reason)
                .clone();
            // Write only, never Both or Read: on macOS SHUT_RD drops the unread
            // receive buffer while the peer is connected, losing what it sent.
            // The FIN tells the peer no more is coming, so it closes and the reader reaches its end.
            let _ = writer.shutdown(std::net::Shutdown::Write);
            reason
        })
    }

    fn check_outgoing(name: &str, kind: Kind) -> Result<(), ShellError> {
        match row(name) {
            Some(row) if matches!(row.from, Origin::Edge | Origin::EdgeAlone) && row.kind == kind => Ok(()),
            _ => Err(ShellError::new(
                "shell_unknown_method",
                format!("{name} is not an edge-to-shell {kind:?} row (design 35 §1.5)"),
            )),
        }
    }

    fn register(&self) -> Result<(u64, Receiver<Delivery>), ShellError> {
        let id = self.take_id();
        let (sender, receiver) = mpsc::channel();
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.open {
            return Err(state
                .ended
                .clone()
                .unwrap_or_else(|| ShellError::new("shell_closed", "the shell channel is closed")));
        }
        state.pending.insert(id, sender);
        Ok((id, receiver))
    }

    fn forget(&self, id: u64) {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pending.remove(&id);
    }

    /// Waits for the first answer to `id` until `deadline`; on the deadline it
    /// forgets the call and tells the shell to cancel it.
    fn first_answer(&self, id: u64, receiver: &Receiver<Delivery>, deadline: Option<Instant>) -> Result<Delivery, ShellError> {
        self.first_answer_while(id, receiver, deadline, None)
    }

    /// `first_answer`, given up in the same way once `wanted` says no.
    fn first_answer_while(
        &self,
        id: u64,
        receiver: &Receiver<Delivery>,
        deadline: Option<Instant>,
        wanted: Option<&dyn Fn() -> bool>,
    ) -> Result<Delivery, ShellError> {
        if let Some(wanted) = wanted {
            while deadline.is_none_or(|at| Instant::now() < at) {
                match receiver.recv_timeout(Duration::from_millis(50)) {
                    Ok(delivery) => return Ok(delivery),
                    Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) if wanted() => {}
                    Err(RecvTimeoutError::Timeout) => {
                        self.forget(id);
                        let _ = self.send(&json!({ "id": id, "cancel": true }));
                        return Err(ShellError::new("shell_cancelled", "the answer is not needed any more"));
                    }
                }
            }
        }
        let delivery = match deadline {
            None => receiver.recv().map_err(|_| ()),
            Some(at) => match receiver.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(delivery) => Ok(delivery),
                Err(RecvTimeoutError::Timeout) => {
                    self.forget(id);
                    let _ = self.send(&json!({ "id": id, "cancel": true }));
                    return Err(ShellError::new("shell_deadline", "the shell did not answer before the caller's deadline"));
                }
                Err(RecvTimeoutError::Disconnected) => Err(()),
            },
        };
        delivery.map_err(|()| self.ended().unwrap_or_else(|| ShellError::new("shell_closed", "the shell channel is closed")))
    }

    fn call_message(id: u64, name: &str, params: Value, deadline: Option<Duration>) -> Value {
        let mut message = Map::new();
        message.insert("id".into(), json!(id));
        message.insert("method".into(), json!(name));
        message.insert("params".into(), params);
        if let Some(deadline) = deadline {
            message.insert("deadlineMs".into(), json!(u64::try_from(deadline.as_millis()).unwrap_or(u64::MAX)));
        }
        Value::Object(message)
    }

    /// Calls the call row `name` on Electron and waits for its answer, at
    /// most `deadline` when the caller has one today (none means none added).
    pub fn call(&self, name: &str, params: Value, deadline: Option<Duration>) -> Result<Value, ShellError> {
        self.call_while(name, params, deadline, None)
    }

    /// `call`, cancelled once `wanted` says that nobody needs the answer.
    pub fn call_while(&self, name: &str, params: Value, deadline: Option<Duration>, wanted: Option<&dyn Fn() -> bool>) -> Result<Value, ShellError> {
        Self::check_outgoing(name, Kind::Call)?;
        let at = deadline.map(|deadline| Instant::now() + deadline);
        let (id, receiver) = self.register()?;
        if let Err(error) = self.send(&Self::call_message(id, name, params, deadline)) {
            self.forget(id);
            return Err(error);
        }
        let answer = self.first_answer_while(id, &receiver, at, wanted);
        self.forget(id);
        match answer? {
            Delivery::Result(value) => Ok(value),
            Delivery::Error(error) => Err(error),
            Delivery::Item(_) | Delivery::End => Err(ShellError::new("shell_protocol", "a call was answered as a stream")),
        }
    }

    /// Sends the notification row `name` to Electron (no answer).
    pub fn notify(&self, name: &str, params: Value) -> Result<(), ShellError> {
        Self::check_outgoing(name, Kind::Notify)?;
        self.send(&json!({ "method": name, "params": params }))
    }

    /// Pushes the edge's value for the push row `name` (`diagnostics`).
    pub fn push(&self, name: &str, value: Value) -> Result<(), ShellError> {
        Self::check_outgoing(name, Kind::Push)?;
        self.send(&json!({ "push": name, "value": value }))
    }

    /// Opens the stream row `name` on Electron. Its opening answer must come
    /// within `deadline` when there is one; the items come as the stream is read.
    pub fn stream(self: &Arc<Self>, name: &str, params: Value, deadline: Option<Duration>) -> Result<Stream, ShellError> {
        Self::check_outgoing(name, Kind::Stream)?;
        let at = deadline.map(|deadline| Instant::now() + deadline);
        let (id, receiver) = self.register()?;
        let mut message = Self::call_message(id, name, params, deadline);
        if let Value::Object(fields) = &mut message {
            fields.insert("stream".into(), json!(true));
            fields.insert("window".into(), json!(STREAM_WINDOW));
        }
        if let Err(error) = self.send(&message) {
            self.forget(id);
            return Err(error);
        }
        match self.first_answer(id, &receiver, at) {
            Ok(Delivery::Result(opened)) => Ok(Stream {
                channel: Arc::clone(self),
                id,
                receiver,
                opened,
                done: false,
            }),
            Ok(Delivery::Error(error)) => {
                self.forget(id);
                Err(error)
            }
            Ok(_) => {
                self.forget(id);
                Err(ShellError::new("shell_protocol", "a stream sent items before it opened"))
            }
            Err(error) => {
                self.forget(id);
                Err(error)
            }
        }
    }

    fn read_loop(self: Arc<Self>, mut reader: BufReader<UnixStream>) {
        let reason = loop {
            match read_line(&mut reader, MAX_LINE) {
                Ok(Some(message)) => {
                    if let Err(error) = self.dispatch(message) {
                        break error;
                    }
                }
                Ok(None) => break ShellError::new("shell_peer_gone", "the shell closed the channel"),
                Err(error) => break error,
            }
        };
        self.end(reason);
    }

    fn deliver(&self, id: u64, delivery: Delivery, finished: bool) {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let sender = if finished {
            state.pending.remove(&id)
        } else {
            state.pending.get(&id).cloned()
        };
        drop(state);
        // An answer to a call already forgotten (its deadline passed) is dropped.
        if let Some(sender) = sender {
            let _ = sender.send(delivery);
        }
    }

    fn dispatch(self: &Arc<Self>, message: Value) -> Result<(), ShellError> {
        let invalid = |what: &str| ShellError::new("shell_protocol", format!("unreadable message from the shell: {what}"));
        let id = message.get("id").map(|id| id.as_u64().ok_or_else(|| invalid("id"))).transpose()?;
        let method = message
            .get("method")
            .map(|method| method.as_str().ok_or_else(|| invalid("method")))
            .transpose()?;
        match (id, method) {
            (Some(id), Some(method)) => {
                self.answer_call(id, method, &message);
                Ok(())
            }
            (None, Some(method)) => {
                if let Some(row) = row(method).filter(|row| row.from == Origin::Shell && row.kind == Kind::Notify) {
                    if let Some(handler) = self.owners.notifications.get(row.name) {
                        let handler = Arc::clone(handler);
                        let params = message.get("params").cloned().unwrap_or(Value::Null);
                        thread::spawn(move || handler(params));
                    } else if let Some(relay) = &self.owners.relay {
                        relay.pass_to_server(&message);
                    }
                }
                // A notification whose owner is still in-process has no reader in the edge.
                Ok(())
            }
            (Some(id), None) => {
                if let Some(relay) = &self.owners.relay
                    && ["result", "error", "item", "end"].iter().any(|kind| message.get(kind).is_some())
                    && relay.answer_to_server(id, &message)
                {
                    return Ok(());
                }
                if let Some(result) = message.get("result") {
                    self.deliver(id, Delivery::Result(result.clone()), false);
                } else if let Some(error) = message.get("error") {
                    self.deliver(id, Delivery::Error(ShellError::from_json(error)), true);
                } else if let Some(item) = message.get("item") {
                    self.deliver(id, Delivery::Item(item.clone()), false);
                } else if message.get("end") == Some(&Value::Bool(true)) {
                    self.deliver(id, Delivery::End, true);
                } else if message.get("cancel") == Some(&Value::Bool(true)) {
                    if let Some(incoming) = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).incoming.remove(&id) {
                        incoming.cancel.set();
                    } else if let Some(relay) = &self.owners.relay {
                        relay.cancel_from_shell(id, &message);
                    }
                } else if message.get("credit").is_some() {
                    // The edge serves no stream to the shell: a credit has nothing to open.
                } else {
                    return Err(invalid("kind"));
                }
                Ok(())
            }
            (None, None) => {
                let name = message.get("push").and_then(Value::as_str).ok_or_else(|| invalid("kind"))?;
                if row(name).is_some_and(|row| row.from == Origin::Shell && row.kind == Kind::Push) {
                    let value = message.get("value").cloned().unwrap_or(Value::Null);
                    let mut pushed = self.pushed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    pushed.insert(name.to_owned(), value);
                    if let Some(relay) = &self.owners.relay {
                        relay.pass_to_server(&message);
                    }
                }
                Ok(())
            }
        }
    }

    fn answer_call(self: &Arc<Self>, id: u64, method: &str, message: &Value) {
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let stream = message.get("stream") == Some(&Value::Bool(true));
        let refusal = match row(method) {
            Some(row) if row.from == Origin::Shell && row.kind == Kind::Call && !stream => None,
            Some(row) if row.from == Origin::Shell && row.kind == Kind::Call => {
                Some(ShellError::new("shell_not_a_stream", format!("{} is a call, not a stream", row.name)))
            }
            _ => Some(ShellError::new(
                "shell_unknown_method",
                format!("{method} is not a shell-to-edge call row (design 35 §1.5)"),
            )),
        };
        let handler = self.owners.calls.get(method).cloned();
        let (refusal, handler) = match (refusal, handler) {
            (Some(refusal), _) => (Some(refusal), None),
            (None, None) if self.owners.relay.is_some() => {
                let passed = match (&self.owners.relay, row(method)) {
                    (Some(relay), Some(row)) => relay.call_from_shell(id, row.name, message),
                    _ => return,
                };
                (passed.err(), None)
            }
            (None, None) => (
                Some(ShellError::new(
                    "shell_owner_in_process",
                    format!("{method} is still answered in-process by the server's handle; it moves to the edge with its owner (X4d)"),
                )),
                None,
            ),
            (None, Some(handler)) => (None, Some(handler)),
        };
        if let Some(refusal) = refusal {
            let _ = self.send(&json!({ "id": id, "error": refusal.to_json() }));
            return;
        }
        let Some(handler) = handler else { return };
        let cancel = Cancel::default();
        {
            let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !state.open {
                return;
            }
            state.incoming.insert(id, Incoming { cancel: cancel.clone() });
        }
        let channel = Arc::clone(self);
        thread::spawn(move || {
            let outcome = handler(params, cancel.clone());
            let still_wanted = channel
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .incoming
                .remove(&id)
                .is_some();
            if !still_wanted || cancel.cancelled() {
                return;
            }
            let answer = match outcome {
                Ok(result) => json!({ "id": id, "result": result }),
                Err(error) => json!({ "id": id, "error": error.to_json() }),
            };
            let _ = channel.send(&answer);
        });
    }
}

/// A stream the edge reads from Electron (`browserLease.observe`). Reading an
/// item grants one more; dropping the stream before its end cancels it.
pub struct Stream {
    channel: Arc<Channel>,
    id: u64,
    receiver: Receiver<Delivery>,
    /// The stream's opening answer (`{"contentType":…}` for the observation stream).
    pub opened: Value,
    done: bool,
}

impl Stream {
    /// The next item, `None` at the end, or the error that ended the stream.
    /// Waits at most `timeout` when given (`shell_stream_idle` then, the stream stays open).
    pub fn next(&mut self, timeout: Option<Duration>) -> Option<Result<Value, ShellError>> {
        if self.done {
            return None;
        }
        let delivery = match timeout {
            None => self.receiver.recv().ok(),
            Some(timeout) => match self.receiver.recv_timeout(timeout) {
                Ok(delivery) => Some(delivery),
                Err(RecvTimeoutError::Timeout) => return Some(Err(ShellError::new("shell_stream_idle", "no item arrived in time"))),
                Err(RecvTimeoutError::Disconnected) => None,
            },
        };
        match delivery {
            Some(Delivery::Item(item)) => {
                let _ = self.channel.send(&json!({ "id": self.id, "credit": 1 }));
                Some(Ok(item))
            }
            Some(Delivery::End) => {
                self.done = true;
                None
            }
            Some(Delivery::Error(error)) => {
                self.done = true;
                Some(Err(error))
            }
            Some(Delivery::Result(_)) => {
                self.done = true;
                self.channel.forget(self.id);
                Some(Err(ShellError::new("shell_protocol", "a stream was opened twice")))
            }
            None => {
                self.done = true;
                Some(Err(self
                    .channel
                    .ended()
                    .unwrap_or_else(|| ShellError::new("shell_closed", "the shell channel is closed"))))
            }
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if !self.done {
            self.channel.forget(self.id);
            let _ = self.channel.send(&json!({ "id": self.id, "cancel": true }));
        }
    }
}

/// Pushes `source()` for the push row `name` every `every` until the channel
/// ends; a `None` from the source pushes nothing that round.
pub fn spawn_pusher(
    channel: &Arc<Channel>,
    name: &'static str,
    every: Duration,
    source: impl Fn() -> Option<Value> + Send + 'static,
) -> thread::JoinHandle<()> {
    let channel = Arc::clone(channel);
    thread::spawn(move || {
        while channel.is_open() {
            if let Some(value) = source()
                && channel.push(name, value).is_err()
            {
                break;
            }
            if channel.wait_ended(every) {
                break;
            }
        }
    })
}

/// The shell rows' names, for the tests' completeness checks.
pub fn row_names() -> HashSet<&'static str> {
    ROWS.iter().map(|row| row.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same vector is pinned in packages/web/server/lib/edge/shell-channel.test.js.
    #[test]
    fn the_proofs_match_the_shared_vector() {
        let key = [0x11u8; 32];
        let shell_nonce = crypto::base64url(&[0x22u8; 32]);
        let edge_nonce = crypto::base64url(&[0x33u8; 32]);
        assert_eq!(proof(&key, "edge", &shell_nonce, &edge_nonce), "DzBAxT4zgImWVTj3PS6Kfg9-T6vpikZcKFsvjiaLsN4");
        assert_eq!(proof(&key, "shell", &edge_nonce, &shell_nonce), "O9YCIV8rmPMj49HW-KfcAPdzzivpHS7BNqtB_a6yf0Q");
    }

    #[test]
    fn the_table_has_every_row_once() {
        assert_eq!(row_names().len(), ROWS.len());
        assert_eq!(ROWS.len(), 37);
    }

    const KEY: [u8; 32] = [0x42; 32];
    const WAIT: Duration = Duration::from_secs(10);

    /// A channel on a socket pair and the scripted shell end (its reader, its writer).
    fn connected() -> (Arc<Channel>, BufReader<UnixStream>, UnixStream) {
        let (edge, mut shell) = UnixStream::pair().unwrap();
        let mut reader = BufReader::new(shell.try_clone().unwrap());
        let mine = crypto::base64url(&[7u8; 32]);
        write_value(&mut shell, &json!({ "shell": 1, "nonce": mine })).unwrap();
        let handshake = thread::spawn(move || Channel::handshake(edge, &KEY, Owners::in_process(), WAIT).unwrap());
        let hello = read_line(&mut reader, HANDSHAKE_LINE).unwrap().unwrap();
        let theirs = hello["nonce"].as_str().unwrap().to_owned();
        write_value(&mut shell, &json!({ "proof": proof(&KEY, "shell", &theirs, &mine) })).unwrap();
        (handshake.join().unwrap(), reader, shell)
    }

    /// Makes one write fail while the shell is still connected: the shell
    /// reads nothing, so a large message times out (a transient local error).
    fn fail_a_write(channel: &Channel) -> ShellError {
        channel.writer.lock().unwrap().set_write_timeout(Some(Duration::from_millis(200))).unwrap();
        let error = channel
            .notify("desktop.notification", json!({ "text": "x".repeat(4 * 1024 * 1024) }))
            .unwrap_err();
        assert_eq!(error.code, "shell_peer_gone");
        error
    }

    /// The failed write shuts down only the write side: what the still
    /// connected shell sends afterwards is read and delivered (Both or Read
    /// would drop it), and the shell sees the end of the stream (no shutdown
    /// would leave it waiting).
    #[test]
    fn a_failed_write_shuts_down_only_the_write_side() {
        let (channel, mut reader, mut shell) = connected();
        let answer = {
            let channel = Arc::clone(&channel);
            thread::spawn(move || channel.call("checkpoint", Value::Null, None))
        };
        let call = read_line(&mut reader, MAX_LINE).unwrap().unwrap();
        assert_eq!(call["method"], json!("checkpoint"));
        fail_a_write(&channel);
        write_value(&mut shell, &json!({ "id": call["id"], "result": "answered" })).unwrap();
        assert_eq!(answer.join().unwrap().unwrap(), json!("answered"));
        assert!(channel.is_open(), "the reader goes on after a failed write");
        reader.get_ref().set_read_timeout(Some(WAIT)).unwrap();
        let mut rest = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut rest).expect("the shell sees the edge's end of writing");
        drop((reader, shell));
        assert!(channel.wait_ended(WAIT));
        assert_eq!(channel.ended().unwrap().code, "shell_peer_gone");
    }

    /// After a failed write every later write is refused at once with the
    /// first failure's reason, without touching the socket: the writer is
    /// swapped for a fresh socket here, and nothing reaches it.
    #[test]
    fn a_write_after_a_failed_one_is_refused_without_touching_the_socket() {
        let (channel, _reader, _shell) = connected();
        let first = fail_a_write(&channel);
        let (fresh, witness) = UnixStream::pair().unwrap();
        *channel.writer.lock().unwrap() = fresh;
        let refused = channel.notify("desktop.notification", Value::Null).unwrap_err();
        assert_eq!((refused.code.as_str(), refused.message.as_str()), (first.code.as_str(), first.message.as_str()));
        let started = Instant::now();
        let refused = channel.call("checkpoint", Value::Null, Some(WAIT)).unwrap_err();
        assert_eq!(refused.code, "shell_peer_gone");
        assert!(started.elapsed() < WAIT / 2, "refused at once, not at the deadline");
        witness.set_nonblocking(true).unwrap();
        let mut byte = [0u8; 1];
        let read = std::io::Read::read(&mut &witness, &mut byte);
        assert_eq!(
            read.unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "nothing was written after the failure"
        );
        channel.close();
    }
}
