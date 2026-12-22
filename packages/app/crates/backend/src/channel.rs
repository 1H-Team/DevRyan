//! The app's end of the shell channel (packages/native/crates/edge/src/shell.rs
//! describes the wire): the app listens, the edge connects, both prove the
//! run's key, then JSON lines go both ways.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use devryan_app_lifecycle::Failure;
use devryan_edge::{crypto, shell, sys};
use serde_json::{Value, json};

/// The channel ended before the answer came: whoever waits hears it, and the run's end says why.
pub const CLOSED: &str = "shell_closed";
const TIMED_OUT: &str = "shell_deadline";
const PROTOCOL: &str = "shell_protocol";

/// What the server asks of its app and tells it.
pub trait Desk: Send {
    /// The answer to a call; `None` when the app has nothing for it (`shell_no_handler`, which the server expects).
    fn call(&mut self, method: &str, params: &Value) -> Option<Result<Value, Failure>>;
    /// A notification or a pushed value.
    fn told(&mut self, name: &str, value: &Value);
}

type Waiting = HashMap<u64, Sender<Result<Value, Failure>>>;

pub struct Channel {
    writer: Mutex<UnixStream>,
    /// Shuts the socket without the writer's lock: a write may be blocked on a peer that stopped reading.
    socket: UnixStream,
    /// The app's open calls; `None` once the channel has ended.
    waiting: Mutex<Option<Waiting>>,
    next: AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read_line(reader: &mut impl BufRead, limit: usize) -> Result<Option<Value>, Failure> {
    let mut line = Vec::new();
    let read = reader
        .by_ref()
        .take(limit as u64 + 1)
        .read_until(b'\n', &mut line)
        .map_err(|error| Failure::new(CLOSED, error.to_string()))?;
    if read == 0 {
        return Ok(None);
    }
    match serde_json::from_slice(&line) {
        Ok(value @ Value::Object(_)) if line.ends_with(b"\n") => Ok(Some(value)),
        _ => Err(Failure::new(PROTOCOL, "a message is not one JSON object on one line")),
    }
}

/// Waits for the edge on `listener` until `within` has passed or `gone` says it will not come.
fn accept(listener: &UnixListener, within: Duration, gone: impl Fn() -> bool) -> io::Result<UnixStream> {
    let deadline = Instant::now() + within;
    listener.set_nonblocking(true)?;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false)?;
                return Ok(stream);
            }
            Err(error) if error.kind() != io::ErrorKind::WouldBlock => return Err(error),
            Err(_) if gone() || Instant::now() > deadline => return Err(io::ErrorKind::TimedOut.into()),
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

impl Channel {
    /// The edge's connection, both ends proved under `key`, and the reader [`Channel::read`] takes.
    pub fn open(listener: &UnixListener, key: &[u8], gone: impl Fn() -> bool) -> Result<(Arc<Self>, BufReader<UnixStream>), Failure> {
        let failed = |error: io::Error| Failure::new("shell_connect", format!("the edge did not connect: {error}"));
        let stream = accept(listener, shell::HANDSHAKE_TIMEOUT * 2, gone).map_err(failed)?;
        Self::handshake(stream, key)
    }

    fn handshake(mut stream: UnixStream, key: &[u8]) -> Result<(Arc<Self>, BufReader<UnixStream>), Failure> {
        let failed = |error: io::Error| Failure::new("shell_handshake", error.to_string());
        let refused = || Failure::new("shell_proof_invalid", "the edge did not prove the key");
        stream.set_read_timeout(Some(shell::HANDSHAKE_TIMEOUT)).map_err(failed)?;
        let mut reader = BufReader::new(stream.try_clone().map_err(failed)?);
        let mine = crypto::base64url(&sys::random_bytes(32).map_err(failed)?);
        writeln!(stream, "{}", json!({ "shell": 1, "nonce": mine })).map_err(failed)?;
        let hello = read_line(&mut reader, shell::HANDSHAKE_LINE)?.ok_or_else(refused)?;
        let (Some(theirs), Some(proof)) = (hello["nonce"].as_str(), hello["proof"].as_str()) else {
            return Err(refused());
        };
        let expected = shell::proof(key, "edge", &mine, theirs);
        if !crypto::constant_time_eq(proof.as_bytes(), expected.as_bytes()) {
            return Err(refused());
        }
        writeln!(stream, "{}", json!({ "proof": shell::proof(key, "shell", theirs, &mine) })).map_err(failed)?;
        stream.set_read_timeout(None).map_err(failed)?;
        let channel = Self::over(stream).map_err(failed)?;
        Ok((Arc::new(channel), reader))
    }

    pub(crate) fn over(stream: UnixStream) -> io::Result<Self> {
        Ok(Self {
            socket: stream.try_clone()?,
            writer: Mutex::new(stream),
            waiting: Mutex::new(Some(HashMap::new())),
            next: AtomicU64::new(1),
        })
    }

    /// Reads until the channel ends; every open call then fails with [`CLOSED`].
    pub fn read(&self, mut reader: BufReader<UnixStream>, desk: &mut dyn Desk) {
        while let Ok(Some(message)) = read_line(&mut reader, shell::MAX_LINE) {
            let id = &message["id"];
            if let Some(method) = message["method"].as_str() {
                if id.is_null() {
                    desk.told(method, &message["params"]);
                    continue;
                }
                // No row of the app's is a stream yet: one is refused like any other call it has nothing for.
                let answer = desk.call(method, &message["params"]);
                let answer = answer.unwrap_or_else(|| Err(Failure::new("shell_no_handler", format!("the app does not answer {method}"))));
                self.send(&match answer {
                    Ok(result) => json!({ "id": id, "result": result }),
                    Err(error) => json!({ "id": id, "error": { "code": error.code, "message": error.message } }),
                });
            } else if let Some(name) = message["push"].as_str() {
                desk.told(name, &message["value"]);
            } else if let Some(waiting) = id.as_u64().and_then(|id| lock(&self.waiting).as_mut()?.remove(&id)) {
                let error = &message["error"];
                let _ = waiting.send(if error.is_null() {
                    Ok(message["result"].clone())
                } else {
                    let text = |key: &str| error[key].as_str().unwrap_or_default().to_owned();
                    Err(Failure::new(text("code"), text("message")))
                });
            }
            // Anything else is about a call that is over: its caller stopped waiting.
        }
        self.close();
    }

    fn send(&self, message: &Value) {
        let line = format!("{message}\n");
        if lock(&self.writer).write_all(line.as_bytes()).is_err() {
            // The reader hears it too, and ends the channel.
            let _ = self.socket.shutdown(Shutdown::Both);
        }
    }

    /// Asks the server; waits as long as it takes, or `within`. The channel's end ends it at once.
    pub fn call(&self, method: &str, params: Value, within: Option<Duration>) -> Result<Value, Failure> {
        let closed = || Failure::new(CLOSED, format!("{method}: the local service is not connected"));
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tell, answer) = mpsc::channel();
        lock(&self.waiting).as_mut().ok_or_else(closed)?.insert(id, tell);
        self.send(&json!({ "id": id, "method": method, "params": params }));
        let Some(within) = within else {
            return answer.recv().unwrap_or_else(|_| Err(closed()));
        };
        match answer.recv_timeout(within) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Disconnected) => Err(closed()),
            Err(RecvTimeoutError::Timeout) => {
                if let Some(waiting) = lock(&self.waiting).as_mut() {
                    waiting.remove(&id);
                }
                self.send(&json!({ "id": id, "cancel": true }));
                Err(Failure::new(TIMED_OUT, format!("{method} was not answered within {} s", within.as_secs())))
            }
        }
    }

    /// Tells the server a value it keeps the last of (`window.focused`).
    pub fn push(&self, name: &str, value: Value) {
        self.send(&json!({ "push": name, "value": value }));
    }

    pub fn close(&self) {
        let _ = self.socket.shutdown(Shutdown::Both);
        lock(&self.waiting).take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7; 32];

    struct Told(Vec<(String, Value)>);
    impl Desk for Told {
        fn call(&mut self, method: &str, params: &Value) -> Option<Result<Value, Failure>> {
            (method == "restartHost").then(|| Ok(params.clone()))
        }
        fn told(&mut self, name: &str, value: &Value) {
            self.0.push((name.into(), value.clone()));
        }
    }

    /// The edge's end, its proof under `key`.
    fn edge(stream: UnixStream, key: &[u8]) -> (BufReader<UnixStream>, UnixStream) {
        let (mut reader, mut writer) = (BufReader::new(stream.try_clone().unwrap()), stream);
        let hello = read_line(&mut reader, 1024).unwrap().unwrap();
        let proof = shell::proof(key, "edge", hello["nonce"].as_str().unwrap(), "mine");
        writeln!(writer, "{}", json!({ "shell": 1, "nonce": "mine", "proof": proof })).unwrap();
        (reader, writer)
    }

    #[test]
    fn an_edge_without_the_key_is_refused_and_hears_no_proof() {
        let (app, other) = UnixStream::pair().unwrap();
        let edge = std::thread::spawn(move || {
            let (mut reader, _writer) = edge(other, &[8; 32]);
            read_line(&mut reader, 1024)
        });
        let refused = Channel::handshake(app, &KEY).err().unwrap();
        assert_eq!(refused.code, "shell_proof_invalid");
        assert_eq!(edge.join().unwrap(), Ok(None));
    }

    #[test]
    fn calls_answers_and_pushes_cross_and_the_end_fails_what_is_open() {
        let (app, other) = UnixStream::pair().unwrap();
        let edge = std::thread::spawn(move || {
            let (mut reader, mut writer) = edge(other, &KEY);
            let mut next = || read_line(&mut reader, 1024).unwrap().unwrap();
            assert!(next()["proof"].is_string());
            writeln!(writer, r#"{{"push":"diagnostics","value":3}}"#).unwrap();
            writeln!(writer, r#"{{"id":1,"method":"restartHost","params":"now"}}"#).unwrap();
            assert_eq!(next(), json!({ "id": 1, "result": "now" }));
            writeln!(writer, r#"{{"id":2,"method":"browserLease.create","params":null}}"#).unwrap();
            assert_eq!(next()["error"]["code"], "shell_no_handler");
            let call = next();
            writeln!(writer, "{}", json!({ "id": call["id"], "error": { "code": "refused", "message": "no" } })).unwrap();
            let late = next();
            assert_eq!(next(), json!({ "id": late["id"], "cancel": true }));
            // The late answer is about nothing by now; the next call is still answered.
            writeln!(writer, "{}", json!({ "id": late["id"], "result": 1 })).unwrap();
            let call = next();
            writeln!(writer, "{}", json!({ "id": call["id"], "result": true })).unwrap();
            next();
        });
        let (channel, reader) = Channel::handshake(app, &KEY).unwrap();
        let reading = channel.clone();
        let desk = std::thread::spawn(move || {
            let mut desk = Told(vec![]);
            reading.read(reader, &mut desk);
            desk.0
        });
        // The edge's own calls first: they and the app's share no order.
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(channel.call("server.stop", Value::Null, None), Err(Failure::new("refused", "no")));
        let late = channel.call("openCode.isReady", Value::Null, Some(Duration::from_millis(50)));
        assert_eq!(late.unwrap_err().code, TIMED_OUT);
        assert_eq!(channel.call("openCode.isReady", Value::Null, None), Ok(json!(true)));
        assert_eq!(channel.call("quitRisk.status", Value::Null, None).unwrap_err().code, CLOSED);
        edge.join().unwrap();
        assert_eq!(desk.join().unwrap(), [("diagnostics".to_owned(), json!(3))]);
        assert_eq!(channel.call("quitRisk.status", Value::Null, None).unwrap_err().code, CLOSED);
    }
}
