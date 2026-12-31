//! The shell channel's edge end (crates/edge/src/shell.rs) against a scripted
//! Electron end that speaks the protocol line by line: the handshake both
//! ways, every row of design 35 §1.5 from the edge's side, a stream with a
//! slow consumer, and the planted failures (a dropped reply, a dead peer in a
//! call and mid-stream, a deadline that must be applied).

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use devryan_edge::crypto;
use devryan_edge::shell::{self, Channel, Kind, Origin, Owners, ROWS, ShellError};
use serde_json::{Value, json};

const KEY: [u8; 32] = [0x42; 32];
const WAIT: Duration = Duration::from_secs(10);

/// A private directory for one test, removed by exact names.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("dre-shell-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn socket(&self) -> PathBuf {
        self.0.join(shell::SOCKET_NAME)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.socket());
        let _ = std::fs::remove_dir(&self.0);
    }
}

/// The scripted Electron end, after its side of the handshake.
struct Peer {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Peer {
    fn send(&mut self, value: Value) {
        let mut line = value.to_string().into_bytes();
        line.push(b'\n');
        self.writer.write_all(&line).unwrap();
    }
    fn recv(&mut self) -> Value {
        self.try_recv(WAIT).expect("a message from the edge")
    }
    fn try_recv(&mut self, timeout: Duration) -> Option<Value> {
        self.reader.get_ref().set_read_timeout(Some(timeout)).unwrap();
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(serde_json::from_str(&line).unwrap()),
        }
    }
    fn close(self) {
        let _ = self.writer.shutdown(std::net::Shutdown::Both);
    }
}

/// Electron's side of the handshake with `key`; the edge's proof is checked.
fn shell_handshake(stream: UnixStream, key: &[u8]) -> Result<Peer, String> {
    let mut peer = Peer {
        reader: BufReader::new(stream.try_clone().unwrap()),
        writer: stream,
    };
    let mine = crypto::base64url(&[7u8; 32]);
    peer.send(json!({ "shell": 1, "nonce": mine }));
    let hello = peer.try_recv(WAIT).ok_or("no edge hello")?;
    let theirs = hello["nonce"].as_str().ok_or("no edge nonce")?.to_owned();
    if hello["proof"] != json!(shell::proof(key, "edge", &mine, &theirs)) {
        return Err("edge proof invalid".into());
    }
    peer.send(json!({ "proof": shell::proof(key, "shell", &theirs, &mine) }));
    Ok(peer)
}

/// A connected pair: the edge's channel with `owners` and the scripted Electron end.
fn pair(owners: Owners) -> (Dir, Arc<Channel>, Peer) {
    let dir = Dir::new();
    let listener = UnixListener::bind(dir.socket()).unwrap();
    let accepting = thread::spawn(move || shell_handshake(listener.accept().unwrap().0, &KEY).unwrap());
    let channel = Channel::connect(&dir.socket(), &KEY, owners, shell::HANDSHAKE_TIMEOUT).unwrap();
    let peer = accepting.join().unwrap();
    (dir, channel, peer)
}

fn rows(kind: Kind, origin: Origin) -> Vec<&'static str> {
    ROWS.iter().filter(|row| row.kind == kind && row.from == origin).map(|row| row.name).collect()
}

/// Runs `call` on a thread and returns its answer once it arrives.
fn spawn_call(channel: &Arc<Channel>, name: &'static str, params: Value, deadline: Option<Duration>) -> mpsc::Receiver<Result<Value, ShellError>> {
    let (sender, receiver) = mpsc::channel();
    let channel = Arc::clone(channel);
    thread::spawn(move || {
        let _ = sender.send(channel.call(name, params, deadline));
    });
    receiver
}

#[test]
fn the_table_is_design_35s() {
    assert_eq!(rows(Kind::Call, Origin::Edge).len(), 9);
    assert_eq!(rows(Kind::Stream, Origin::Edge), ["browserLease.observe"]);
    assert_eq!(rows(Kind::Notify, Origin::Edge), ["desktop.notification", "openCode.startupStatus"]);
    assert_eq!(rows(Kind::Push, Origin::Edge), ["diagnostics"]);
    assert_eq!(rows(Kind::Call, Origin::Shell).len(), 14);
    assert_eq!(
        rows(Kind::Call, Origin::Server),
        ["ssh.check", "ssh.hosts", "ssh.open", "ssh.close", "ssh.status", "ssh.logs"]
    );
    assert_eq!(rows(Kind::Call, Origin::EdgeAlone), ["ssh.ask"]);
    assert_eq!(rows(Kind::Notify, Origin::EdgeAlone), ["sshRemotes.changed"]);
    assert_eq!(rows(Kind::Notify, Origin::Shell), ["browserLease.closed"]);
    assert_eq!(rows(Kind::Push, Origin::Shell), ["window.focused"]);
    assert_eq!(shell::PUSH_INTERVAL, Duration::from_secs(1));
}

#[test]
fn both_ends_prove_the_key() {
    // A shell with another key: the edge refuses its proof.
    let dir = Dir::new();
    let listener = UnixListener::bind(dir.socket()).unwrap();
    let wrong = thread::spawn(move || shell_handshake(listener.accept().unwrap().0, &[0u8; 32]));
    let refused = Channel::connect(&dir.socket(), &KEY, Owners::in_process(), shell::HANDSHAKE_TIMEOUT)
        .err()
        .unwrap();
    // The shell sees the edge's proof fail under its key and never sends its own.
    assert_eq!(wrong.join().unwrap().err().as_deref(), Some("edge proof invalid"));
    assert_eq!(refused.code, "shell_proof_invalid");

    // A shell that never answers the edge's proof: refused within the timeout.
    let dir = Dir::new();
    let listener = UnixListener::bind(dir.socket()).unwrap();
    let silent = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut peer = Peer {
            reader: BufReader::new(stream.try_clone().unwrap()),
            writer: stream,
        };
        peer.send(json!({ "shell": 1, "nonce": crypto::base64url(&[1u8; 32]) }));
        let _ = peer.try_recv(WAIT);
        thread::sleep(Duration::from_millis(600));
    });
    let started = Instant::now();
    let refused = Channel::connect(&dir.socket(), &KEY, Owners::in_process(), Duration::from_millis(300))
        .err()
        .unwrap();
    assert_eq!(refused.code, "shell_handshake");
    assert!(started.elapsed() < Duration::from_secs(5));
    silent.join().unwrap();

    // Nobody listening.
    let dir = Dir::new();
    assert_eq!(
        Channel::connect(&dir.socket(), &KEY, Owners::in_process(), shell::HANDSHAKE_TIMEOUT)
            .err()
            .unwrap()
            .code,
        "shell_connect"
    );
}

#[test]
fn every_edge_call_row_reaches_the_shell_and_returns_its_answer() {
    let (_dir, channel, mut peer) = pair(Owners::in_process());
    for name in rows(Kind::Call, Origin::Edge) {
        let answer = spawn_call(&channel, name, json!({ "row": name }), None);
        let call = peer.recv();
        assert_eq!(call["method"], json!(name));
        assert_eq!(call["params"], json!({ "row": name }));
        // No caller has a deadline today, so none is sent.
        assert!(call.get("deadlineMs").is_none(), "{name}: {call}");
        assert!(call.get("stream").is_none());
        peer.send(json!({ "id": call["id"], "result": { "answered": name } }));
        assert_eq!(answer.recv_timeout(WAIT).unwrap().unwrap(), json!({ "answered": name }));
    }
    // An error the shell answers is the call's error.
    let answer = spawn_call(&channel, "checkpoint", Value::Null, None);
    let call = peer.recv();
    peer.send(json!({ "id": call["id"], "error": { "code": "settings_hold_failed", "message": "no" } }));
    assert_eq!(answer.recv_timeout(WAIT).unwrap().unwrap_err(), ShellError::new("settings_hold_failed", "no"));
    // The edge calls only rows of the table, in their direction.
    assert_eq!(
        channel.call("runtimeBundle.inspect", Value::Null, None).unwrap_err().code,
        "shell_unknown_method"
    );
    assert_eq!(
        channel.call("browserLease.observe", Value::Null, None).unwrap_err().code,
        "shell_unknown_method"
    );
    assert_eq!(channel.call("nope", Value::Null, None).unwrap_err().code, "shell_unknown_method");
}

#[test]
fn edge_notifications_and_the_diagnostics_push_reach_the_shell() {
    let (_dir, channel, mut peer) = pair(Owners::in_process());
    for name in rows(Kind::Notify, Origin::Edge) {
        channel.notify(name, json!({ "text": name })).unwrap();
        assert_eq!(peer.recv(), json!({ "method": name, "params": { "text": name } }));
    }
    assert_eq!(channel.notify("browserLease.closed", Value::Null).unwrap_err().code, "shell_unknown_method");
    // The pusher pushes the source's value on every round until the channel ends.
    let rounds = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&rounds);
    let pusher = shell::spawn_pusher(&channel, "diagnostics", Duration::from_millis(30), move || {
        let round = counted.fetch_add(1, Ordering::SeqCst);
        Some(json!({ "sessionChangeRead": { "round": round }, "hostStall": {} }))
    });
    for round in 0..3 {
        assert_eq!(
            peer.recv(),
            json!({ "push": "diagnostics", "value": { "sessionChangeRead": { "round": round }, "hostStall": {} } })
        );
    }
    channel.close();
    pusher.join().unwrap();
}

#[test]
fn the_reader_of_window_focused_uses_the_last_pushed_value() {
    let owners = Owners::in_process().call("quitRisk.status", |_, _| Ok(json!({})));
    let (_dir, channel, mut peer) = pair(owners);
    assert_eq!(channel.last_pushed("window.focused"), None);
    for focused in [true, false, true, false] {
        peer.send(json!({ "push": "window.focused", "value": focused }));
    }
    // An answered call after the pushes means they were read (one connection, in order).
    peer.send(json!({ "id": 1, "method": "quitRisk.status", "params": null }));
    assert_eq!(peer.recv(), json!({ "id": 1, "result": {} }));
    assert_eq!(channel.last_pushed("window.focused"), Some(json!(false)));
    // A push the table does not name is not kept.
    peer.send(json!({ "push": "diagnostics", "value": 1 }));
    peer.send(json!({ "id": 2, "method": "quitRisk.status", "params": null }));
    peer.recv();
    assert_eq!(channel.last_pushed("diagnostics"), None);
}

#[test]
fn every_shell_call_row_is_refused_while_its_owner_is_in_process_and_answered_once_it_moves() {
    let (_dir, channel, mut peer) = pair(Owners::in_process());
    let names = rows(Kind::Call, Origin::Shell);
    for (at, name) in names.iter().enumerate() {
        peer.send(json!({ "id": at, "method": name, "params": {} }));
        let answer = peer.recv();
        assert_eq!(answer["id"], json!(at));
        assert_eq!(answer["error"]["code"], json!("shell_owner_in_process"), "{name}");
    }
    peer.send(json!({ "id": 99, "method": "checkpoint", "params": {} }));
    assert_eq!(peer.recv()["error"]["code"], json!("shell_unknown_method"));
    peer.send(json!({ "id": 100, "method": "quitRisk.status", "params": {}, "stream": true, "window": 8 }));
    assert_eq!(peer.recv()["error"]["code"], json!("shell_not_a_stream"));
    assert!(channel.is_open());
    drop(channel);

    let mut owners = Owners::in_process();
    for name in &names {
        let name = *name;
        owners = owners.call(name, move |params, _| Ok(json!({ "owner": "edge", "row": name, "params": params })));
    }
    let (_dir, _channel, mut peer) = pair(owners);
    for (at, name) in names.iter().enumerate() {
        peer.send(json!({ "id": at, "method": name, "params": { "n": at } }));
        assert_eq!(
            peer.recv(),
            json!({ "id": at, "result": { "owner": "edge", "row": name, "params": { "n": at } } })
        );
    }
}

#[test]
fn the_lease_closed_notification_reaches_its_owner_and_is_dropped_without_one() {
    let (seen, receiver) = mpsc::channel();
    let seen = Mutex::new(seen);
    let owners = Owners::in_process().notification("browserLease.closed", move |params| {
        let _ = seen.lock().unwrap().send(params);
    });
    let (_dir, _channel, mut peer) = pair(owners);
    peer.send(json!({ "method": "browserLease.closed", "params": { "leaseId": "l1", "detail": { "reason": "window_closed" } } }));
    assert_eq!(
        receiver.recv_timeout(WAIT).unwrap(),
        json!({ "leaseId": "l1", "detail": { "reason": "window_closed" } })
    );

    let (_dir, channel, mut peer) = pair(Owners::in_process());
    peer.send(json!({ "method": "browserLease.closed", "params": { "leaseId": "l1" } }));
    peer.send(json!({ "id": 1, "method": "quitRisk.status" }));
    assert_eq!(peer.recv()["error"]["code"], json!("shell_owner_in_process"));
    assert!(channel.is_open());
}

#[test]
fn a_stream_survives_a_slow_consumer_and_never_runs_past_its_credit() {
    const ITEMS: u64 = 60;
    let (_dir, channel, mut peer) = pair(Owners::in_process());
    let producer = thread::spawn(move || {
        let call = peer.recv();
        assert_eq!(call["method"], json!("browserLease.observe"));
        assert_eq!(call["stream"], json!(true));
        let mut credit = call["window"].as_u64().unwrap();
        assert_eq!(credit, shell::STREAM_WINDOW);
        let id = call["id"].clone();
        peer.send(json!({ "id": id, "result": { "contentType": "multipart/x-mixed-replace; boundary=b" } }));
        let mut most_outstanding = 0;
        let mut sent = 0;
        while sent < ITEMS {
            while credit == 0 {
                let message = peer.recv();
                assert_eq!(message["id"], id);
                credit += message["credit"].as_u64().expect("only credit while the stream runs");
            }
            peer.send(json!({ "id": id, "item": { "bytes": crypto::base64(&sent.to_be_bytes()) } }));
            sent += 1;
            credit -= 1;
            most_outstanding = most_outstanding.max(shell::STREAM_WINDOW - credit);
        }
        peer.send(json!({ "id": id, "end": true }));
        (peer, most_outstanding)
    });
    let mut stream = channel.stream("browserLease.observe", json!({ "leaseId": "l1" }), None).unwrap();
    assert_eq!(stream.opened, json!({ "contentType": "multipart/x-mixed-replace; boundary=b" }));
    let mut got = Vec::new();
    while let Some(item) = stream.next(Some(WAIT)) {
        // The consumer is slow: the producer must wait for credit, not drop the stream.
        if got.len() < 20 {
            thread::sleep(Duration::from_millis(15));
        }
        got.push(item.unwrap()["bytes"].as_str().unwrap().to_owned());
    }
    let expected: Vec<String> = (0..ITEMS).map(|n| crypto::base64(&n.to_be_bytes())).collect();
    assert_eq!(got, expected);
    let (_peer, most_outstanding) = producer.join().unwrap();
    assert!(most_outstanding <= shell::STREAM_WINDOW);
    assert!(channel.is_open());
}

#[test]
fn dropping_a_stream_cancels_it() {
    let (_dir, channel, mut peer) = pair(Owners::in_process());
    let opening = {
        let channel = Arc::clone(&channel);
        thread::spawn(move || channel.stream("browserLease.observe", Value::Null, None).map(|stream| stream.opened.clone()))
    };
    let call = peer.recv();
    peer.send(json!({ "id": call["id"], "result": {} }));
    // The stream handle dropped on the thread: a cancel follows.
    assert_eq!(opening.join().unwrap().unwrap(), json!({}));
    assert_eq!(peer.recv(), json!({ "id": call["id"], "cancel": true }));
}

#[test]
fn planted_a_dropped_reply_ends_at_the_callers_deadline_and_the_channel_stays_usable() {
    let (_dir, channel, mut peer) = pair(Owners::in_process());
    let started = Instant::now();
    let answer = spawn_call(&channel, "browserLease.touch", json!({ "leaseId": "l1" }), Some(Duration::from_millis(200)));
    let call = peer.recv();
    assert_eq!(call["deadlineMs"], json!(200));
    // The reply is dropped: the deadline ends the call and tells the shell.
    assert_eq!(answer.recv_timeout(WAIT).unwrap().unwrap_err().code, "shell_deadline");
    assert!(started.elapsed() >= Duration::from_millis(200));
    assert_eq!(peer.recv(), json!({ "id": call["id"], "cancel": true }));
    // A late answer is dropped; the next call is answered.
    peer.send(json!({ "id": call["id"], "result": "late" }));
    let next = spawn_call(&channel, "app.metrics", Value::Null, None);
    let call = peer.recv();
    peer.send(json!({ "id": call["id"], "result": [1] }));
    assert_eq!(next.recv_timeout(WAIT).unwrap().unwrap(), json!([1]));
}

#[test]
fn planted_a_dead_peer_ends_every_pending_call_with_an_error() {
    let (_dir, channel, mut peer) = pair(Owners::in_process());
    let waiting: Vec<_> = ["checkpoint", "restartHost", "browser.managedEnvironment"]
        .into_iter()
        .map(|name| spawn_call(&channel, name, Value::Null, None))
        .collect();
    for _ in 0..3 {
        peer.recv();
    }
    peer.close();
    for answer in waiting {
        assert_eq!(answer.recv_timeout(WAIT).expect("no hang").unwrap_err().code, "shell_peer_gone");
    }
    assert!(channel.wait_ended(WAIT));
    // Later calls fail at once with the reason the channel ended.
    assert_eq!(channel.call("checkpoint", Value::Null, None).unwrap_err().code, "shell_peer_gone");
    assert_eq!(channel.notify("desktop.notification", Value::Null).unwrap_err().code, "shell_peer_gone");
}

#[test]
fn planted_a_dead_peer_mid_stream_ends_the_stream_with_an_error() {
    let (_dir, channel, mut peer) = pair(Owners::in_process());
    let producer = thread::spawn(move || {
        let call = peer.recv();
        peer.send(json!({ "id": call["id"], "result": {} }));
        for n in 0..3 {
            peer.send(json!({ "id": call["id"], "item": n }));
        }
        peer.close();
    });
    let mut stream = channel.stream("browserLease.observe", Value::Null, None).unwrap();
    let mut items = Vec::new();
    let error = loop {
        match stream.next(Some(WAIT)).expect("an error, not a clean end") {
            Ok(item) => items.push(item),
            Err(error) => break error,
        }
    };
    producer.join().unwrap();
    assert_eq!(items, [json!(0), json!(1), json!(2)]);
    assert_eq!(error.code, "shell_peer_gone");
    assert!(stream.next(Some(WAIT)).is_none());
}

/// The edge's write fails (the peer closed) while its reader still has
/// messages the peer wrote before closing: they reach the stream and the
/// pending call, in order, and only then the error. Deterministic: the reader
/// is held behind the writer's lock by a write the peer stopped reading,
/// until the peer has written everything and closed.
#[test]
fn planted_a_failed_write_does_not_overtake_what_the_peer_already_sent() {
    let (_dir, channel, mut peer) = pair(Owners::in_process());
    let (blocked_sender, blocked) = mpsc::channel::<()>();
    let producer = thread::spawn(move || {
        let open = peer.recv();
        peer.send(json!({ "id": open["id"], "result": {} }));
        let call = peer.recv();
        assert_eq!(call["method"], json!("checkpoint"));
        peer.send(json!({ "id": open["id"], "item": 0 }));
        // Read until the large notification has started: its writer holds the
        // writer's lock and blocks, because the peer reads nothing more.
        blocked.recv_timeout(WAIT).unwrap();
        let mut seen = Vec::new();
        let mut chunk = [0u8; 256];
        while !String::from_utf8_lossy(&seen).contains("desktop.notification") {
            let read = std::io::Read::read(&mut peer.reader, &mut chunk).unwrap();
            assert!(read > 0 && seen.len() < 64 * 1024, "the notification never started");
            seen.extend_from_slice(&chunk[..read]);
        }
        // A call the edge refuses: its reader blocks on the writer's lock to answer it.
        peer.send(json!({ "id": 1, "method": "quitRisk.status", "params": null }));
        // Written before the peer closes; the reader has not reached them.
        for n in 1..3 {
            peer.send(json!({ "id": open["id"], "item": n }));
        }
        peer.send(json!({ "id": call["id"], "result": "answered" }));
        // Closing makes the blocked write fail.
        peer.close();
    });
    let mut stream = channel.stream("browserLease.observe", Value::Null, None).unwrap();
    let answer = spawn_call(&channel, "checkpoint", Value::Null, None);
    let mut items = vec![stream.next(Some(WAIT)).expect("item 0").unwrap()];
    let writing = {
        let channel = Arc::clone(&channel);
        thread::spawn(move || channel.notify("desktop.notification", json!({ "text": "x".repeat(4 * 1024 * 1024) })))
    };
    blocked_sender.send(()).unwrap();
    assert_eq!(writing.join().unwrap().unwrap_err().code, "shell_peer_gone");
    let error = loop {
        match stream.next(Some(WAIT)).expect("an error, not a clean end") {
            Ok(item) => items.push(item),
            Err(error) => break error,
        }
    };
    producer.join().unwrap();
    assert_eq!(items, [json!(0), json!(1), json!(2)]);
    assert_eq!(error.code, "shell_peer_gone");
    assert_eq!(answer.recv_timeout(WAIT).expect("no hang").unwrap(), json!("answered"));
    assert!(channel.wait_ended(WAIT));
    assert_eq!(channel.ended().unwrap().code, "shell_peer_gone");
    // Later calls fail at once with the reason the channel ended.
    assert_eq!(channel.call("checkpoint", Value::Null, None).unwrap_err().code, "shell_peer_gone");
}

#[test]
fn an_incoming_call_the_shell_cancels_is_not_answered() {
    let (started_sender, started) = mpsc::channel();
    let started_sender = Mutex::new(started_sender);
    let owners = Owners::in_process().call("openCode.restart", move |_, cancel| {
        let _ = started_sender.lock().unwrap().send(());
        let until = Instant::now() + WAIT;
        while !cancel.cancelled() && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        Ok(json!(cancel.cancelled()))
    });
    let (_dir, _channel, mut peer) = pair(owners);
    peer.send(json!({ "id": 5, "method": "openCode.restart", "params": null, "deadlineMs": 100 }));
    started.recv_timeout(WAIT).unwrap();
    peer.send(json!({ "id": 5, "cancel": true }));
    assert_eq!(peer.try_recv(Duration::from_millis(300)), None);
}

#[test]
fn closing_never_waits_on_a_write_a_peer_that_stopped_reading_blocks() {
    let (_dir, channel, peer) = pair(Owners::in_process());
    // The peer reads nothing: a large enough notification fills the socket's buffers and blocks its writer.
    let writing = {
        let channel = Arc::clone(&channel);
        thread::spawn(move || channel.notify("desktop.notification", json!({ "text": "x".repeat(4 * 1024 * 1024) })))
    };
    thread::sleep(Duration::from_millis(200));
    let (closed, done) = mpsc::channel();
    let closing = Arc::clone(&channel);
    thread::spawn(move || {
        closing.close();
        let _ = closed.send(());
    });
    done.recv_timeout(Duration::from_secs(2)).expect("close waited on the blocked write");
    assert!(writing.join().unwrap().is_err());
    assert_eq!(channel.ended().unwrap().code, "shell_closed");
    drop(peer);
}

#[test]
fn a_protocol_violation_ends_the_channel_and_its_pending_calls() {
    let (_dir, channel, mut peer) = pair(Owners::in_process());
    let answer = spawn_call(&channel, "checkpoint", Value::Null, None);
    peer.recv();
    peer.writer.write_all(b"not json\n").unwrap();
    assert_eq!(answer.recv_timeout(WAIT).unwrap().unwrap_err().code, "shell_protocol");
    assert_eq!(channel.ended().unwrap().code, "shell_protocol");
}
