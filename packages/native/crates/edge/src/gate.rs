//! The runtime-bundle admission gate (design 35 §3.1; formerly
//! `createRuntimeBundleAdmissionGate` in `runtime-bundle-lifecycle.js`, the
//! second layer of the main entry's chain). The edge decides it for every
//! request that would reach Express, in the order the chain did (after the
//! legacy path rewrite):
//!
//! - while held, a request whose path is neither a lifecycle path
//!   (`/api/runtime/bundle` or below) nor `/health` or `/api/health` is
//!   answered `503 {"code":"bundle_runtime_admission_held"}`;
//! - a write (any method but GET, HEAD and OPTIONS) outside the lifecycle is
//!   answered `503 {"code":"bundle_runtime_waiting_for_idle"}` while an idle
//!   check runs, and is otherwise counted from its head until its response has
//!   been written to the client (`finish`); a write whose connection ends first
//!   (`close`) leaves the gate uncertain until the server is composed again.
//!
//! The lifecycle stays in the server and drives the gate over `<dir>/e.sock`
//! (`packages/web/server/lib/edge/admission.js`): `close`, `assertClosed`,
//! `releaseIdle`, and `reserveIdle` as `beginIdleCheck` and
//! `endIdleCheck(idle)`, with the same states and answers as the closure
//! they replace. The edge lives exactly as long as the server it fronts (the
//! server stops when its edge exits, `lib/edge/held.js`; under `--spawn` the
//! watchdog stops the server), so the state never outlives an edge restart.
//!
//! `awaitOpen` belongs to the start, not to the gate: it is answered once the
//! edge forwards connections, so a server under `--spawn` that wrote its ready
//! line announces nothing before a client would be served.
//!
//! The protocol: the edge greets each connection with `{"nonce":"<hex>"}`.
//! Each request is one JSON line `{"id":N,"op":OP,"idle":BOOL?,"mac":HEX}`
//! with ids increasing on the connection and
//! `mac = HMAC-SHA256(key, "devryan-edge-gate\n" + nonce + "\n" + id + "\n" + op + "\n" + idle)`
//! (`idle` is `1`, `0` or empty). Each answer is one line
//! `{"id":N,"ok":true,"value":V}` or `{"id":N,"ok":false,"code":C}`. A
//! request that fails the MAC or the order is answered `edge_gate_refused`
//! and the connection closed.
#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::{crypto, sys, util};

/// The socket's file name in the private directory.
pub const SOCKET: &str = "e.sock";
const DOMAIN: &str = "devryan-edge-gate\n";
/// A request line longer than this ends the connection.
const MAX_LINE: usize = 4096;
pub const UNSETTLED: &str = "bundle_host_requests_unsettled";
pub const REFUSED: &str = "edge_gate_refused";
/// `awaitOpen`'s refusal, and how long it waits (the held start's code and limit, lib/edge/held.js).
pub const OPEN_TIMEOUT: &str = "edge_open_timeout";
const OPEN_WAIT: Duration = Duration::from_secs(10);

/// Express's answers, as `res.status(503).json(...)` writes them (Express
/// 5.2.1 under the server's Node): the body and its weak ETag (the length in
/// hex and the first 27 characters of the body's SHA-1 in base64).
pub const HELD_BODY: &[u8] = br#"{"code":"bundle_runtime_admission_held"}"#;
pub const WAITING_BODY: &[u8] = br#"{"code":"bundle_runtime_waiting_for_idle"}"#;
pub const HELD_ETAG: &str = "W/\"28-rEgyCl1aJ15+Ik5OOQLuDP8sBng\"";
pub const WAITING_ETAG: &str = "W/\"2a-h33qrMqH4MvIE3rVppr9krSeTDA\"";

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
struct State {
    held: bool,
    idle_reservation: bool,
    checking_idle: bool,
    active_writes: u64,
    uncertain_write: bool,
}

/// The gate's decision for one request that reaches the chain.
#[derive(Debug)]
pub enum Admit {
    /// Forward it; a write carries its ticket until its response finished.
    Forward(Option<Ticket>),
    /// Answer `503 bundle_runtime_admission_held`.
    Held,
    /// Answer `503 bundle_runtime_waiting_for_idle`.
    Waiting,
}

#[derive(Default, Debug)]
pub struct Gate {
    state: Mutex<State>,
    /// Whether the edge forwards connections (`Proxy::open`), and who waits for it.
    opened: Mutex<bool>,
    opening: Condvar,
}

/// One counted write. `finish` when its response was written whole; dropped
/// unfinished, it is the `close` of a cut write.
#[derive(Debug)]
pub struct Ticket {
    gate: Arc<Gate>,
    done: bool,
}

impl Ticket {
    pub fn finish(mut self) {
        self.done = true;
        let mut state = self.gate.lock();
        state.active_writes = state.active_writes.saturating_sub(1);
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if !self.done {
            let mut state = self.gate.lock();
            state.active_writes = state.active_writes.saturating_sub(1);
            state.uncertain_write = true;
        }
    }
}

/// The path Express's `req.path` gives for a raw request target (parseurl:
/// the part before `?`; a target holding `#` before its query goes through
/// `url.parse`, which ends the path at `#` and turns `\` into `/`; an
/// absolute-form target's path starts at the first `/` after its authority).
pub fn request_path(target: &[u8]) -> Vec<u8> {
    let mut rest = target;
    if !rest.starts_with(b"/")
        && let Some(scheme) = rest.windows(3).position(|window| window == b"://")
    {
        let after = &rest[scheme + 3..];
        rest = match after.iter().position(|&byte| matches!(byte, b'/' | b'?' | b'#')) {
            Some(at) if after[at] == b'/' => &after[at..],
            _ => b"/",
        };
    }
    let query = rest.iter().position(|&byte| byte == b'?').unwrap_or(rest.len());
    match rest[..query].iter().position(|&byte| byte == b'#') {
        Some(hash) => rest[..hash].iter().map(|&byte| if byte == b'\\' { b'/' } else { byte }).collect(),
        None => rest[..query].to_vec(),
    }
}

fn is_lifecycle(path: &[u8]) -> bool {
    path.strip_prefix(b"/api/runtime/bundle".as_slice())
        .is_some_and(|rest| rest.is_empty() || rest[0] == b'/')
}

impl Gate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The edge forwards connections from now on.
    pub fn mark_open(&self) {
        *self.opened.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.opening.notify_all();
    }

    fn await_open(&self, limit: Duration) -> Result<Value, &'static str> {
        let opened = self.opened.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (opened, _) = self
            .opening
            .wait_timeout_while(opened, limit, |opened| !*opened)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *opened { Ok(Value::Null) } else { Err(OPEN_TIMEOUT) }
    }

    /// The middleware's decision for a request with this method and target.
    pub fn admit(self: &Arc<Self>, method: &[u8], target: &[u8]) -> Admit {
        let path = request_path(target);
        let lifecycle = is_lifecycle(&path);
        let mut state = self.lock();
        if state.held && !lifecycle && path != b"/health" && path != b"/api/health" {
            return Admit::Held;
        }
        if !lifecycle && !matches!(method, b"GET" | b"HEAD" | b"OPTIONS") {
            if state.checking_idle {
                return Admit::Waiting;
            }
            state.active_writes += 1;
            return Admit::Forward(Some(Ticket {
                gate: Arc::clone(self),
                done: false,
            }));
        }
        Admit::Forward(None)
    }

    fn close(&self) -> Result<Value, &'static str> {
        let mut state = self.lock();
        state.idle_reservation = false;
        state.held = true;
        if state.active_writes > 0 || state.uncertain_write {
            Err(UNSETTLED)
        } else {
            Ok(Value::Null)
        }
    }

    fn assert_closed(&self) -> Result<Value, &'static str> {
        let state = self.lock();
        if !state.held || state.active_writes > 0 || state.uncertain_write {
            Err(UNSETTLED)
        } else {
            Ok(Value::Null)
        }
    }

    fn release_idle(&self) -> Value {
        let mut state = self.lock();
        if state.idle_reservation {
            state.held = false;
            state.idle_reservation = false;
        }
        Value::Null
    }

    /// `reserveIdle`'s first half: false when it would return false before
    /// calling `isIdle`; otherwise the check begins.
    fn begin_idle_check(&self) -> bool {
        let mut state = self.lock();
        if state.held || state.checking_idle || state.active_writes > 0 || state.uncertain_write {
            return false;
        }
        state.checking_idle = true;
        true
    }

    /// `reserveIdle`'s second half (its `finally` included).
    fn end_idle_check(&self, idle: bool) -> bool {
        let mut state = self.lock();
        state.checking_idle = false;
        if !idle || state.active_writes > 0 || state.uncertain_write {
            return false;
        }
        state.held = true;
        state.idle_reservation = true;
        true
    }

    fn snapshot(&self) -> Value {
        let state = *self.lock();
        json!({
            "held": state.held,
            "idleReservation": state.idle_reservation,
            "checkingIdle": state.checking_idle,
            "activeWrites": state.active_writes,
            "uncertainWrite": state.uncertain_write,
        })
    }
}

/// The MAC a request line must carry.
pub fn request_mac(key: &[u8], nonce: &str, id: u64, op: &str, idle: Option<bool>) -> String {
    let idle = match idle {
        Some(true) => "1",
        Some(false) => "0",
        None => "",
    };
    util::hex(&crypto::hmac_sha256(key, format!("{DOMAIN}{nonce}\n{id}\n{op}\n{idle}").as_bytes()))
}

/// `e.sock`, bound in the private directory and removed when dropped.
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

/// Binds `<dir>/e.sock` and serves the lifecycle's calls on it until dropped.
pub fn listen(dir: &Path, gate: Arc<Gate>, key: Vec<u8>) -> Result<Listener, String> {
    let path = dir.join(SOCKET);
    let listener = UnixListener::bind(&path).map_err(|error| format!("bind {}: {error}", path.display()))?;
    listener.set_nonblocking(true).map_err(|error| error.to_string())?;
    let stopping = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&stopping);
    let key = Arc::new(key);
    thread::Builder::new()
        .name("edge-gate".into())
        .spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let (gate, key) = (Arc::clone(&gate), Arc::clone(&key));
                        let _ = stream.set_nonblocking(false);
                        let _ = thread::Builder::new().name("edge-gate-conn".into()).spawn(move || serve(stream, &gate, &key));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
                    Err(_) => thread::sleep(Duration::from_millis(10)),
                }
            }
        })
        .map_err(|error| error.to_string())?;
    Ok(Listener { path, stopping })
}

fn serve(stream: UnixStream, gate: &Gate, key: &[u8]) {
    let nonce = match sys::random_bytes(16) {
        Ok(bytes) => util::hex(&bytes),
        Err(_) => return,
    };
    let Ok(mut writer) = stream.try_clone() else { return };
    if writeln!(writer, "{}", json!({ "nonce": nonce })).is_err() {
        return;
    }
    // An idle check this connection began and has not ended: ended if the connection goes.
    let mut checking = false;
    let mut last_id = 0u64;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        match (&mut reader).take(MAX_LINE as u64 + 1).read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) if !line.ends_with('\n') || line.len() > MAX_LINE => break,
            Ok(_) => {}
        }
        let request: Value = serde_json::from_str(line.trim_end()).unwrap_or(Value::Null);
        let id = request.get("id").and_then(Value::as_u64).unwrap_or(0);
        let op = request.get("op").and_then(Value::as_str).unwrap_or("");
        let idle = request.get("idle").and_then(Value::as_bool);
        let mac = request.get("mac").and_then(Value::as_str).unwrap_or("");
        let expected = request_mac(key, &nonce, id, op, idle);
        if id <= last_id || !crypto::constant_time_eq(mac.as_bytes(), expected.as_bytes()) {
            let _ = writeln!(writer, "{}", json!({ "id": id, "ok": false, "code": REFUSED }));
            break;
        }
        last_id = id;
        let answer = match (op, idle) {
            ("close", None) => gate.close(),
            ("assertClosed", None) => gate.assert_closed(),
            ("releaseIdle", None) => Ok(gate.release_idle()),
            ("beginIdleCheck", None) => {
                let began = gate.begin_idle_check();
                checking |= began;
                Ok(Value::Bool(began))
            }
            ("endIdleCheck", Some(idle)) if checking => {
                checking = false;
                Ok(Value::Bool(gate.end_idle_check(idle)))
            }
            ("state", None) => Ok(gate.snapshot()),
            ("awaitOpen", None) => gate.await_open(OPEN_WAIT),
            _ => Err(REFUSED),
        };
        let refused = answer.as_ref().err() == Some(&REFUSED);
        let reply = match answer {
            Ok(value) => json!({ "id": id, "ok": true, "value": value }),
            Err(code) => json!({ "id": id, "ok": false, "code": code }),
        };
        if writeln!(writer, "{reply}").is_err() || refused {
            break;
        }
    }
    if checking {
        gate.end_idle_check(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_express_req_path() {
        for (target, path) in [
            ("/api/runtime/bundle?x=1", "/api/runtime/bundle"),
            ("/health", "/health"),
            ("/health#x", "/health"),
            ("/a\\b#c?d", "/a/b"),
            ("/a\\b?c#d", "/a\\b"),
            ("http://h:1/api/health?x", "/api/health"),
            ("http://h", "/"),
            ("*", "*"),
        ] {
            assert_eq!(String::from_utf8(request_path(target.as_bytes())).unwrap(), path, "{target}");
        }
    }

    #[test]
    fn the_gate_answers_as_the_closure_did() {
        let gate = Gate::new();
        assert!(matches!(gate.admit(b"GET", b"/api/x"), Admit::Forward(None)));
        let Admit::Forward(Some(write)) = gate.admit(b"POST", b"/api/x") else {
            panic!()
        };
        assert!(matches!(gate.admit(b"POST", b"/api/runtime/bundle/upgrade"), Admit::Forward(None)));
        // A write in flight: close holds and reports unsettled; the request finishing settles it.
        assert_eq!(gate.close(), Err(UNSETTLED));
        assert!(matches!(gate.admit(b"GET", b"/api/x"), Admit::Held));
        assert!(matches!(gate.admit(b"GET", b"/health?x"), Admit::Forward(None)));
        assert!(matches!(gate.admit(b"GET", b"/api/health"), Admit::Forward(None)));
        assert!(matches!(gate.admit(b"GET", b"/api/runtime/bundle"), Admit::Forward(None)));
        let Admit::Forward(Some(health_write)) = gate.admit(b"POST", b"/api/health") else {
            panic!()
        };
        health_write.finish();
        write.finish();
        assert_eq!(gate.assert_closed(), Ok(Value::Null));
        // A cut write leaves the gate uncertain.
        let gate = Gate::new();
        drop(gate.admit(b"DELETE", b"/x"));
        assert_eq!(gate.snapshot()["uncertainWrite"], true);
        assert!(!gate.begin_idle_check());
        assert_eq!(gate.close(), Err(UNSETTLED));
    }

    #[test]
    fn await_open_answers_once_the_edge_is_open() {
        let gate = Gate::new();
        assert_eq!(gate.await_open(Duration::from_millis(20)), Err(OPEN_TIMEOUT));
        let waiting = {
            let gate = Arc::clone(&gate);
            thread::spawn(move || gate.await_open(Duration::from_secs(20)))
        };
        gate.mark_open();
        assert_eq!(waiting.join().unwrap(), Ok(Value::Null));
        assert_eq!(gate.await_open(Duration::ZERO), Ok(Value::Null));
    }

    #[test]
    fn an_idle_reservation_holds_until_released() {
        let gate = Gate::new();
        assert!(gate.begin_idle_check());
        assert!(matches!(gate.admit(b"PUT", b"/api/x"), Admit::Waiting));
        assert!(!gate.begin_idle_check(), "one check at a time");
        assert!(gate.end_idle_check(true));
        assert!(matches!(gate.admit(b"GET", b"/"), Admit::Held));
        gate.release_idle();
        assert!(matches!(gate.admit(b"GET", b"/"), Admit::Forward(None)));
        // A write that began during the check makes it fail.
        assert!(gate.begin_idle_check());
        gate.lock().checking_idle = false;
        let Admit::Forward(Some(write)) = gate.admit(b"POST", b"/x") else { panic!() };
        gate.lock().checking_idle = true;
        assert!(!gate.end_idle_check(true));
        write.finish();
        // close() drops a reservation: release then does nothing.
        assert!(gate.begin_idle_check() && gate.end_idle_check(true));
        assert_eq!(gate.close(), Ok(Value::Null));
        gate.release_idle();
        assert!(matches!(gate.admit(b"GET", b"/"), Admit::Held));
    }
}
