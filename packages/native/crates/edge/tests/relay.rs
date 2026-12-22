//! The relay between the shell channel and a supervised server
//! (crates/edge/src/relay.rs), with both ends scripted: every row crosses in
//! its direction, ids never mix, and an end that goes leaves nobody waiting.

#[path = "common/link.rs"]
mod link;

use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use devryan_edge::relay::{self, Relay};
use devryan_edge::shell::{self, Channel, Kind, Origin, Owners, ROWS};
use link::{Peer, WAIT, server_handshake, shell_handshake};
use serde_json::{Value, json};

const KEY: [u8; 32] = [0x42; 32];
const QUIET: Duration = Duration::from_millis(150);

struct Rig {
    dir: PathBuf,
    relay: Arc<Relay>,
    channel: Arc<Channel>,
    _listener: relay::Listener,
    shell: Peer,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.channel.close();
        for name in [shell::SOCKET_NAME, relay::SOCKET_NAME] {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
        let _ = std::fs::remove_dir(&self.dir);
    }
}

fn rig(owners: Owners) -> Rig {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("dre-relay-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&dir).unwrap();
    let listener = UnixListener::bind(dir.join(shell::SOCKET_NAME)).unwrap();
    let accepting = thread::spawn(move || shell_handshake(listener.accept().unwrap().0, &KEY).unwrap());
    let relay = Relay::new();
    let owners = owners.relayed(Arc::clone(&relay));
    let channel = Channel::connect(&dir.join(shell::SOCKET_NAME), &KEY, owners, shell::HANDSHAKE_TIMEOUT).unwrap();
    let shell = accepting.join().unwrap();
    let listening = relay::listen(&dir, KEY.to_vec(), Arc::clone(&relay), Arc::clone(&channel)).unwrap();
    Rig {
        dir,
        relay,
        channel,
        _listener: listening,
        shell,
    }
}

impl Rig {
    fn server(&self) -> Peer {
        server_handshake(UnixStream::connect(self.dir.join(relay::SOCKET_NAME)).unwrap(), &KEY).unwrap()
    }
}

fn rows(kind: Kind, from: Origin) -> Vec<&'static str> {
    ROWS.iter().filter(|row| row.kind == kind && row.from == from).map(|row| row.name).collect()
}

#[test]
fn the_server_must_prove_the_key_and_is_the_only_one() {
    let rig = rig(Owners::default());
    let path = rig.dir.join(relay::SOCKET_NAME);
    let refused = server_handshake(UnixStream::connect(&path).unwrap(), &[0; 32]).err().unwrap();
    assert_eq!(refused, "the relay refused the server's proof");
    // The shell channel's own role does not fit here.
    let mut stream = Peer::new(UnixStream::connect(&path).unwrap());
    let theirs = stream.recv()["nonce"].as_str().unwrap().to_owned();
    let mine = devryan_edge::crypto::base64url(&[8; 32]);
    stream.send(json!({ "shell": 1, "nonce": mine, "proof": shell::proof(&KEY, "edge", &theirs, &mine) }));
    assert_eq!(stream.try_recv(WAIT), None);
    let _server = rig.server();
    // The relay serves one server at a time: another gets no hello.
    assert!(UnixStream::connect(&path).map_or(true, |stream| Peer::new(stream).try_recv(QUIET).is_none()));
}

#[test]
fn a_server_whose_link_was_lost_connects_again() {
    let mut rig = rig(Owners::default());
    let mut server = rig.server();
    rig.shell.send(json!({ "push": "window.focused", "value": true }));
    server.recv();
    assert_eq!(rig.relay.unlinked_for(), None);
    // Half a surrogate pair is no text to the edge: such a line ends the link.
    server
        .writer
        .write_all(b"{\"method\":\"desktop.notification\",\"params\":\"\\ud83d\"}\n")
        .unwrap();
    assert_eq!(server.try_recv(WAIT), None);
    rig.shell.send(json!({ "id": 1, "method": "quitRisk.status" }));
    assert_eq!(rig.shell.recv()["error"]["code"], "shell_server_gone");
    assert!(rig.relay.unlinked_for().is_some());
    // What the app tells the server meanwhile is not lost.
    rig.shell.send(json!({ "method": "browserLease.closed", "params": { "leaseId": "l" } }));
    rig.shell.send(json!({ "id": 2, "method": "quitRisk.status" }));
    rig.shell.recv();
    let mut server = rig.server();
    assert_eq!(server.recv(), json!({ "method": "browserLease.closed", "params": { "leaseId": "l" } }));
    assert_eq!(server.recv(), json!({ "push": "window.focused", "value": true }));
    rig.shell.send(json!({ "id": 3, "method": "quitRisk.status" }));
    assert_eq!(server.recv()["id"], 3);
    server.send(json!({ "id": 3, "result": "again" }));
    assert_eq!(rig.shell.recv(), json!({ "id": 3, "result": "again" }));
    assert_eq!(rig.relay.unlinked_for(), None);
}

#[test]
fn a_link_that_keeps_breaking_counts_as_one_loss_until_it_carries_an_answer() {
    let mut rig = rig(Owners::default());
    let lose = |rig: &mut Rig, server: Peer, id: u64| {
        server.close();
        // Once the relay has seen the end, a call is refused.
        rig.shell.send(json!({ "id": id, "method": "quitRisk.status" }));
        assert_eq!(rig.shell.recv()["error"]["code"], "shell_server_gone");
        rig.relay.unlinked_for().unwrap()
    };
    let server = rig.server();
    assert!(lose(&mut rig, server, 1) < QUIET);
    let server = rig.server();
    std::thread::sleep(QUIET);
    assert!(lose(&mut rig, server, 2) >= QUIET);
    let mut server = rig.server();
    // Also while the next link stands: it has proved nothing yet.
    assert!(rig.relay.unlinked_for().unwrap() >= QUIET);
    rig.shell.send(json!({ "id": 3, "method": "quitRisk.status" }));
    server.recv();
    server.send(json!({ "id": 3, "result": null }));
    rig.shell.recv();
    assert_eq!(rig.relay.unlinked_for(), None);
    assert!(lose(&mut rig, server, 4) < QUIET);
}

#[test]
fn every_row_crosses_in_its_direction() {
    let mut rig = rig(Owners::default());
    let mut server = rig.server();
    // The two ends number their calls alike; neither sees the other's ids.
    for (at, name) in rows(Kind::Call, Origin::Edge).into_iter().enumerate() {
        let id = 1 + at as u64;
        server.send(json!({ "id": id, "method": name, "params": { "row": name }, "deadlineMs": 900 }));
        let call = rig.shell.recv();
        assert_eq!(
            (&call["method"], &call["params"]["row"], &call["deadlineMs"]),
            (&json!(name), &json!(name), &json!(900))
        );
        rig.shell.send(json!({ "id": call["id"], "result": { "answered": name } }));
        assert_eq!(server.recv(), json!({ "id": id, "result": { "answered": name } }));
    }
    for (at, name) in rows(Kind::Call, Origin::Shell).into_iter().enumerate() {
        let id = 1 + at as u64;
        rig.shell.send(json!({ "id": id, "method": name, "params": null }));
        assert_eq!(server.recv(), json!({ "id": id, "method": name, "params": null }));
        server.send(json!({ "id": id, "error": { "code": "refused_here", "message": name } }));
        assert_eq!(rig.shell.recv(), json!({ "id": id, "error": { "code": "refused_here", "message": name } }));
    }
    for name in rows(Kind::Notify, Origin::Edge) {
        server.send(json!({ "method": name, "params": "text" }));
        assert_eq!(rig.shell.recv(), json!({ "method": name, "params": "text" }));
    }
    server.send(json!({ "push": "diagnostics", "value": 7 }));
    assert_eq!(rig.shell.recv(), json!({ "push": "diagnostics", "value": 7 }));
    rig.shell.send(json!({ "method": "browserLease.closed", "params": { "leaseId": "l" } }));
    assert_eq!(server.recv(), json!({ "method": "browserLease.closed", "params": { "leaseId": "l" } }));
    rig.shell.send(json!({ "push": "window.focused", "value": true }));
    assert_eq!(server.recv(), json!({ "push": "window.focused", "value": true }));
    // A row in the wrong direction does not cross.
    server.send(json!({ "id": 90, "method": "server.stop" }));
    assert_eq!(server.recv()["error"]["code"], "shell_unknown_method");
    rig.shell.send(json!({ "id": 91, "method": "checkpoint" }));
    assert_eq!(rig.shell.recv()["error"]["code"], "shell_unknown_method");
    assert!(!rig.relay.stopped());
}

#[test]
fn a_refused_stop_is_no_stop_and_a_granted_one_is() {
    let mut rig = rig(Owners::default());
    let mut server = rig.server();
    for (id, answer) in [
        (1, json!({ "id": 1, "error": { "code": "bundle_execution_unsettled", "message": "" } })),
        (2, json!({ "id": 2, "result": null })),
    ] {
        rig.shell.send(json!({ "id": id, "method": "server.stop" }));
        assert_eq!(server.recv()["id"], id);
        server.send(answer.clone());
        assert_eq!(rig.shell.recv(), answer);
        server.send(json!({ "push": "diagnostics", "value": null }));
        rig.shell.recv();
        assert_eq!(rig.relay.stopped(), id == 2);
    }
    // Once the edge stops the server itself, a stop is refused and everything else still crosses.
    rig.relay.refuse_stop();
    rig.shell.send(json!({ "id": 3, "method": "server.stop" }));
    assert_eq!(rig.shell.recv()["error"]["code"], "shell_server_stopping");
    server.send(json!({ "id": 1, "method": "browserLease.release" }));
    assert_eq!(rig.shell.recv()["method"], "browserLease.release");
}

#[test]
fn a_stop_the_app_gave_up_on_still_counts_when_it_is_granted() {
    let mut rig = rig(Owners::default());
    let mut server = rig.server();
    rig.shell.send(json!({ "id": 1, "method": "server.stop" }));
    server.recv();
    rig.shell.send(json!({ "id": 1, "cancel": true }));
    // The server hears no cancel: it is stopping, and says how that ended.
    assert_eq!(server.try_recv(QUIET), None);
    server.send(json!({ "id": 1, "result": null }));
    server.send(json!({ "push": "diagnostics", "value": null }));
    // The app gets no answer to a call it gave up on.
    assert_eq!(rig.shell.recv()["push"], "diagnostics");
    assert!(rig.relay.stopped());
}

#[test]
fn a_stop_whose_answer_was_lost_with_the_link_is_known() {
    let mut rig = rig(Owners::default());
    let mut server = rig.server();
    rig.shell.send(json!({ "id": 1, "method": "server.stop" }));
    server.recv();
    assert!(rig.relay.stop_unanswered_for().is_none());
    server.close();
    assert_eq!(rig.shell.recv()["error"]["code"], "shell_server_gone");
    assert!(rig.relay.stop_unanswered_for().is_some() && !rig.relay.stopped());
    // Until a later one is refused.
    let mut server = rig.server();
    rig.shell.send(json!({ "id": 2, "method": "server.stop" }));
    server.recv();
    server.send(json!({ "id": 2, "error": { "code": "bundle_execution_unsettled", "message": "" } }));
    rig.shell.recv();
    assert!(rig.relay.stop_unanswered_for().is_none());
}

#[test]
fn a_stream_keeps_its_credit_and_its_cancel() {
    let mut rig = rig(Owners::default());
    let mut server = rig.server();
    server.send(json!({ "id": 5, "method": "browserLease.observe", "params": {}, "stream": true, "window": 1 }));
    let open = rig.shell.recv();
    assert_eq!((&open["stream"], &open["window"]), (&json!(true), &json!(1)));
    let id = open["id"].clone();
    rig.shell.send(json!({ "id": id, "result": { "contentType": "x" } }));
    rig.shell.send(json!({ "id": id, "item": { "bytes": "AA==" } }));
    assert_eq!(server.recv(), json!({ "id": 5, "result": { "contentType": "x" } }));
    assert_eq!(server.recv(), json!({ "id": 5, "item": { "bytes": "AA==" } }));
    server.send(json!({ "id": 5, "credit": 1 }));
    assert_eq!(rig.shell.recv(), json!({ "id": id, "credit": 1 }));
    server.send(json!({ "id": 5, "cancel": true }));
    assert_eq!(rig.shell.recv(), json!({ "id": id, "cancel": true }));
    // What was already on its way after the cancel is dropped.
    rig.shell.send(json!({ "id": id, "item": { "bytes": "AA==" } }));
    assert_eq!(server.try_recv(QUIET), None);
    // A call the shell gives up on reaches the server as a cancel, and its late answer goes nowhere.
    rig.shell.send(json!({ "id": 3, "method": "quitRisk.status" }));
    server.recv();
    rig.shell.send(json!({ "id": 3, "cancel": true }));
    assert_eq!(server.recv(), json!({ "id": 3, "cancel": true }));
    server.send(json!({ "id": 3, "result": 1 }));
    assert_eq!(rig.shell.try_recv(QUIET), None);
}

#[test]
fn before_the_server_connects_the_shell_is_told_so_and_its_last_focus_waits() {
    let mut rig = rig(Owners::default());
    rig.shell.send(json!({ "id": 1, "method": "quitRisk.status" }));
    assert_eq!(rig.shell.recv()["error"]["code"], "shell_server_not_connected");
    rig.shell.send(json!({ "push": "window.focused", "value": false }));
    rig.shell.send(json!({ "push": "window.focused", "value": true }));
    rig.shell.send(json!({ "id": 2, "method": "quitRisk.status" }));
    rig.shell.recv();
    assert_eq!(rig.server().recv(), json!({ "push": "window.focused", "value": true }));
}

#[test]
fn an_end_that_goes_leaves_the_other_waiting_for_nothing() {
    // The server goes: the shell's call ends, and the server's own is cancelled.
    let mut first = rig(Owners::default());
    let mut server = first.server();
    first.shell.send(json!({ "id": 1, "method": "openCode.restart" }));
    server.recv();
    server.send(json!({ "id": 1, "method": "checkpoint" }));
    let id = first.shell.recv()["id"].clone();
    server.close();
    let ended = [first.shell.recv(), first.shell.recv()];
    assert!(ended.contains(&json!({ "id": id, "cancel": true })), "{ended:?}");
    assert!(ended.iter().any(|message| message["error"]["code"] == "shell_server_gone"), "{ended:?}");
    first.shell.send(json!({ "id": 2, "method": "openCode.restart" }));
    assert_eq!(first.shell.recv()["error"]["code"], "shell_server_gone");

    // The shell goes: the server's call ends, and a later one is refused.
    let second = rig(Owners::default());
    let mut server = second.server();
    server.send(json!({ "id": 1, "method": "browserLease.release" }));
    second.shell.writer.shutdown(std::net::Shutdown::Both).unwrap();
    let answer: Value = server.recv();
    assert_eq!((&answer["id"], &answer["error"]["code"]), (&json!(1), &json!("shell_peer_gone")));
    assert!(second.channel.wait_ended(WAIT));
    server.send(json!({ "id": 2, "method": "browserLease.release" }));
    let answer = server.recv();
    assert_eq!((&answer["id"], &answer["error"]["code"]), (&json!(2), &json!("shell_peer_gone")));
}

#[test]
fn an_owner_in_the_edge_still_wins_and_its_calls_do_not_mix_with_the_servers() {
    let mut rig = rig(Owners::default().call("quitRisk.status", |_, _| Ok(json!("edge"))));
    let mut server = rig.server();
    rig.shell.send(json!({ "id": 1, "method": "quitRisk.status" }));
    assert_eq!(rig.shell.recv(), json!({ "id": 1, "result": "edge" }));
    let own = {
        let channel = Arc::clone(&rig.channel);
        thread::spawn(move || channel.call("app.metrics", Value::Null, Some(WAIT)))
    };
    let from_edge = rig.shell.recv();
    server.send(json!({ "id": from_edge["id"], "method": "checkpoint" }));
    let from_server = rig.shell.recv();
    assert_ne!(from_edge["id"], from_server["id"]);
    rig.shell.send(json!({ "id": from_server["id"], "result": "to the server" }));
    rig.shell.send(json!({ "id": from_edge["id"], "result": "to the edge" }));
    assert_eq!(server.recv(), json!({ "id": from_edge["id"], "result": "to the server" }));
    assert_eq!(own.join().unwrap().unwrap(), json!("to the edge"));
}

#[test]
fn a_server_that_does_not_read_holds_up_neither_the_shell_nor_its_end() {
    let mut rig = rig(Owners::default());
    let mut server = rig.server();
    // Far more than a socket buffer holds; only each row's last value is worth keeping.
    for at in 0..20_000 {
        rig.shell.send(json!({ "push": "window.focused", "value": at }));
    }
    rig.shell.send(json!({ "id": 1, "method": "quitRisk.status" }));
    // The edge still reads the shell: a call it refuses itself is answered.
    rig.shell.send(json!({ "id": 2, "method": "checkpoint" }));
    assert_eq!(rig.shell.recv()["error"]["code"], "shell_unknown_method");
    let mut last = Value::Null;
    let mut read = 0;
    let call = loop {
        let message = server.recv();
        if message["method"] == "quitRisk.status" {
            break message;
        }
        last = message["value"].clone();
        read += 1;
    };
    assert_eq!((call["id"].clone(), last), (json!(1), json!(19_999)));
    assert!(read < 10_000, "{read} values were kept for a server that did not read");
    for at in 0..20_000 {
        rig.shell.send(json!({ "id": 10 + at, "method": "quitRisk.status" }));
    }
    rig.shell.writer.shutdown(std::net::Shutdown::Both).unwrap();
    assert!(rig.channel.wait_ended(WAIT), "the shell's end was not seen");
}

#[test]
fn the_edges_own_rows_end_at_the_edge() {
    let mut rig = rig(Owners::default());
    let mut server = rig.server();
    server.send(json!({ "id": 1, "method": "ssh.status", "params": null }));
    assert_eq!(server.recv()["error"]["code"], "shell_no_handler");
    let (hold, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    rig.relay.answer_own(Box::new(move |name, params| {
        if params == "slow" {
            let _ = held.lock().unwrap().recv_timeout(WAIT);
        }
        match params.as_str() {
            Some("fail") => Err(shell::ShellError::new("ssh_failed", "no")),
            _ => Ok(json!([name, params])),
        }
    }));
    // A slow one holds up nobody, and its answer is not taken for another's after a new link.
    server.send(json!({ "id": 2, "method": "ssh.open", "params": "slow" }));
    server.send(json!({ "id": 3, "method": "ssh.status", "params": "a" }));
    assert_eq!(server.recv(), json!({ "id": 3, "result": ["ssh.status", "a"] }));
    server.send(json!({ "id": 4, "method": "ssh.check", "params": "fail" }));
    assert_eq!(server.recv(), json!({ "id": 4, "error": { "code": "ssh_failed", "message": "no" } }));
    server.close();
    let mut server = rig.server();
    hold.send(()).unwrap();
    assert_eq!(server.try_recv(QUIET), None);
    // Not the server's: the edge's own question, and a stream of a call.
    for message in [
        json!({ "id": 5, "method": "ssh.ask", "params": null }),
        json!({ "id": 5, "method": "ssh.open", "stream": true, "window": 8 }),
    ] {
        server.send(message);
        assert_eq!(server.recv()["error"]["code"], "shell_unknown_method");
    }
    // Nothing of it reached the shell, and the shell cannot call them.
    assert_eq!(rig.shell.try_recv(QUIET), None);
    rig.shell.send(json!({ "id": 1, "method": "ssh.open", "params": null }));
    assert_eq!(rig.shell.recv()["error"]["code"], "shell_unknown_method");
}
