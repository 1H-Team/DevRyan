//! The admission gate through the edge (package X4c): an in-process edge in
//! front of a scripted upstream, and the lifecycle's calls on `e.sock` as
//! `packages/web/server/lib/edge/admission.js` makes them. What the gate
//! answers itself never reaches the upstream; what it forwards is copied
//! unchanged, in request order with the edge's own answers.
mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use serde_json::{Value, json};

/// An upstream that answers each request with its method and target; a
/// request to `/slow` (or `/slow-refused`) waits for a token on `release`
/// first; `/after-end` is answered once the edge has ended the request
/// direction; a target ending in `-refused` gets Node's own 400 and the close;
/// a HEAD request, `/s304`, `/s204`, `/chunked` and `/interim` get those
/// framings (a HEAD and a 304 with a `Content-Length` and no body), `/cut` a
/// body cut short by the close; `Connection: close` closes after the answer.
fn upstream(seen: Arc<Mutex<Vec<String>>>, release: Arc<Mutex<Receiver<()>>>) -> Upstream {
    Upstream::start(Arc::new(move |stream: Conn| {
        let mut s = Logged::new(stream);
        let mut pending = Vec::new();
        while let Some((head, _)) = read_request(&mut s, &mut pending) {
            seen.lock().unwrap().push(format!("{} {}", head.method, head.target));
            if head.target == "/slow" || head.target == "/slow-refused" {
                let _ = release.lock().unwrap().recv_timeout(Duration::from_secs(20));
            }
            if head.target == "/after-end" {
                // Answers only once the edge has ended the request direction:
                // the edge marks the client's end before it half-closes here.
                let mut rest = [0u8; 64];
                while matches!(s.read(&mut rest), Ok(count) if count > 0) {}
            }
            let scripted: Option<&[u8]> = match (head.method.as_str(), head.target.as_str()) {
                ("HEAD", _) => Some(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n"),
                (_, "/s304") => Some(b"HTTP/1.1 304 Not Modified\r\nContent-Length: 5\r\n\r\n"),
                (_, "/s204") => Some(b"HTTP/1.1 204 No Content\r\n\r\n"),
                (_, "/chunked") => Some(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\nT: 1\r\n\r\n"),
                (_, "/interim") => Some(b"HTTP/1.1 102 Processing\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"),
                (_, "/cut") => {
                    // A response cut short: the server dies mid-body.
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc");
                    return;
                }
                _ => None,
            };
            if let Some(response) = scripted {
                if s.write_all(response).is_err() {
                    return;
                }
                continue;
            }
            if head.target.ends_with("-refused") {
                // What Node writes for a framing it refuses: its own 400, then the close.
                let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
                return;
            }
            let body = format!("{} {}", head.method, head.target);
            let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            // As Node: a request that says close gets its answer, then the close.
            if s.write_all(response.as_bytes()).is_err() || has_token(&head.headers, "connection", "close") {
                return;
            }
        }
    }))
}

struct Setup {
    seen: Arc<Mutex<Vec<String>>>,
    release: Sender<()>,
    edge: Edge,
    _gate: devryan_edge::gate::Listener,
    upstream: Upstream,
}

fn setup() -> Setup {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (release, waiting) = channel();
    let upstream = upstream(Arc::clone(&seen), Arc::new(Mutex::new(waiting)));
    let edge = Edge::start(&upstream.socket);
    let gate = devryan_edge::gate::listen(upstream.socket.parent().unwrap(), edge.proxy.gate(), KEY.to_vec()).unwrap();
    Setup {
        seen,
        release,
        edge,
        _gate: gate,
        upstream,
    }
}

/// The lifecycle's side of `e.sock`.
struct Lifecycle {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    nonce: String,
    id: u64,
}

impl Lifecycle {
    fn connect(setup: &Setup) -> Self {
        let stream = UnixStream::connect(setup.upstream.socket.parent().unwrap().join("e.sock")).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let nonce = serde_json::from_str::<Value>(&line).unwrap()["nonce"].as_str().unwrap().to_owned();
        Self { reader, writer, nonce, id: 0 }
    }

    fn send(&mut self, op: &str, idle: Option<bool>, mac: Option<String>) -> Value {
        self.id += 1;
        let mac = mac.unwrap_or_else(|| devryan_edge::gate::request_mac(KEY, &self.nonce, self.id, op, idle));
        let mut request = json!({ "id": self.id, "op": op, "mac": mac });
        if let Some(idle) = idle {
            request["idle"] = json!(idle);
        }
        writeln!(self.writer, "{request}").unwrap();
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn call(&mut self, op: &str) -> Value {
        self.send(op, None, None)
    }
}

fn exchange(address: SocketAddr, request: &[u8]) -> String {
    let mut client = TcpStream::connect(address).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    client.write_all(request).unwrap();
    let mut out = Vec::new();
    let _ = client.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

/// `exchange`, half-closing after the request: a body the edge copies raw ends with the client's side.
fn exchange_then_end(address: SocketAddr, request: &[u8]) -> String {
    let mut client = TcpStream::connect(address).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    client.write_all(request).unwrap();
    client.shutdown(std::net::Shutdown::Write).unwrap();
    let mut out = Vec::new();
    let _ = client.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

fn without_date(text: &str) -> String {
    text.split("\r\n").filter(|line| !line.starts_with("Date: ")).collect::<Vec<_>>().join("\r\n")
}

const HELD: &str = "HTTP/1.1 503 Service Unavailable\r\nX-Powered-By: Express\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 40\r\nETag: W/\"28-rEgyCl1aJ15+Ik5OOQLuDP8sBng\"";

#[test]
fn a_held_gate_answers_503_except_health_and_lifecycle_in_request_order() {
    let setup = setup();
    let mut lifecycle = Lifecycle::connect(&setup);
    assert_eq!(lifecycle.call("close"), json!({ "id": 1, "ok": true, "value": null }));
    let address = setup.edge.address;
    // A write with a body, then health, the lifecycle and a read, pipelined on one connection.
    let out = exchange(
        address,
        b"POST /api/x HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\nhelloGET /health?q HTTP/1.1\r\nHost: x\r\n\r\nGET /api/runtime/bundle HTTP/1.1\r\nHost: x\r\n\r\nHEAD /api/session HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    );
    let expected = format!(
        "{HELD}\r\nConnection: keep-alive\r\nKeep-Alive: timeout=5\r\n\r\n{{\"code\":\"bundle_runtime_admission_held\"}}HTTP/1.1 200 OK\r\nContent-Length: 13\r\n\r\nGET /health?qHTTP/1.1 200 OK\r\nContent-Length: 23\r\n\r\nGET /api/runtime/bundle{HELD}\r\nConnection: close\r\n\r\n"
    );
    assert_eq!(without_date(&out), without_date(&expected));
    assert_eq!(
        *setup.seen.lock().unwrap(),
        ["GET /health?q", "GET /api/runtime/bundle"],
        "answered requests never reach the server"
    );
    // The legacy alias is canonical before the gate decides.
    let out = exchange(address, b"GET /api/openchamber/x HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    assert!(out.starts_with("HTTP/1.1 503 "), "{out}");
    // 100-continue: Node's interim answer first, then the 503; the body is read and dropped.
    let out = exchange(
        address,
        b"PUT /api/y HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi",
    );
    assert!(out.starts_with("HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 503 "), "{out}");
    assert_eq!(lifecycle.call("assertClosed")["ok"], true);
}

#[test]
fn writes_in_flight_and_cut_writes_keep_the_gate_unsettled() {
    let setup = setup();
    let mut lifecycle = Lifecycle::connect(&setup);
    let mut client = TcpStream::connect(setup.edge.address).unwrap();
    client.write_all(b"POST /slow HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n").unwrap();
    // Wait until the upstream has the request.
    while setup.seen.lock().unwrap().is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(lifecycle.call("state")["value"]["activeWrites"], 1);
    assert_eq!(lifecycle.call("beginIdleCheck")["value"], false, "no idle check while a write runs");
    assert_eq!(
        lifecycle.call("close"),
        json!({ "id": 3, "ok": false, "code": "bundle_host_requests_unsettled" })
    );
    setup.release.send(()).unwrap();
    let mut buffer = [0u8; 64];
    let count = client.read(&mut buffer).unwrap();
    assert!(String::from_utf8_lossy(&buffer[..count]).starts_with("HTTP/1.1 200 OK"));
    // The response was written whole: the write finished.
    let state = settled_state(&mut lifecycle);
    assert_eq!(state["uncertainWrite"], false, "{state}");
    assert_eq!(lifecycle.call("assertClosed")["ok"], true);
    drop(client);

    // A write whose client leaves before its response: uncertain until the server is composed again.
    let setup = setup_again();
    let mut lifecycle = Lifecycle::connect(&setup);
    let mut client = TcpStream::connect(setup.edge.address).unwrap();
    client.write_all(b"DELETE /after-end HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    while setup.seen.lock().unwrap().is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }
    // The upstream answers only after the edge has read the client's end (the
    // two directions are separate threads, and a response written whole before
    // that is finished, as Node finishes one written before it reads the FIN).
    drop(client);
    let state = settled_state(&mut lifecycle);
    assert_eq!(state["uncertainWrite"], true, "{state}");
    assert_eq!(lifecycle.call("close")["code"], "bundle_host_requests_unsettled");
}

fn setup_again() -> Setup {
    setup()
}

#[test]
fn an_idle_reservation_holds_writes_and_releases() {
    let setup = setup();
    let mut lifecycle = Lifecycle::connect(&setup);
    let address = setup.edge.address;
    assert_eq!(lifecycle.call("beginIdleCheck")["value"], true);
    let out = exchange(address, b"PATCH /api/z HTTP/1.0\r\nContent-Length: 1\r\n\r\nz");
    assert_eq!(
        without_date(&out),
        "HTTP/1.1 503 Service Unavailable\r\nX-Powered-By: Express\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 42\r\nETag: W/\"2a-h33qrMqH4MvIE3rVppr9krSeTDA\"\r\nConnection: close\r\n\r\n{\"code\":\"bundle_runtime_waiting_for_idle\"}"
    );
    // Reads pass during the check.
    assert!(exchange(address, b"GET /r HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").ends_with("GET /r"));
    assert_eq!(lifecycle.send("endIdleCheck", Some(true), None)["value"], true);
    assert!(exchange(address, b"GET /r HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").starts_with("HTTP/1.1 503 "));
    lifecycle.call("releaseIdle");
    assert!(exchange(address, b"GET /r HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").ends_with("GET /r"));
    // A connection that goes mid-check ends its check.
    let mut other = Lifecycle::connect(&setup);
    assert_eq!(other.call("beginIdleCheck")["value"], true);
    drop(other);
    let mut began = false;
    for _ in 0..200 {
        if lifecycle.call("state")["value"]["checkingIdle"] == false {
            began = lifecycle.call("beginIdleCheck")["value"] == true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(began);
}

#[test]
fn calls_without_the_key_or_out_of_order_are_refused() {
    let setup = setup();
    let mut lifecycle = Lifecycle::connect(&setup);
    let answer = lifecycle.send("close", None, Some("00".repeat(32)));
    assert_eq!(answer, json!({ "id": 1, "ok": false, "code": "edge_gate_refused" }));
    let mut line = String::new();
    assert_eq!(lifecycle.reader.read_line(&mut line).unwrap_or(0), 0, "the connection is closed");
    // Nothing changed: requests are forwarded.
    assert!(exchange(setup.edge.address, b"GET /r HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").ends_with("GET /r"));
    // A replayed id is refused too.
    let mut lifecycle = Lifecycle::connect(&setup);
    assert_eq!(lifecycle.call("state")["ok"], true);
    lifecycle.id -= 1;
    assert_eq!(lifecycle.call("state")["code"], "edge_gate_refused");
}

/// The gate's state once `activeWrites` is back to 0 (or after two seconds).
fn settled_state(lifecycle: &mut Lifecycle) -> Value {
    let mut state = Value::Null;
    for _ in 0..200 {
        state = lifecycle.call("state")["value"].clone();
        if state["activeWrites"] == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    state
}

/// Review M1: Node 26.13 and Electron 44's Node 24.22 hand a request whose
/// coding list has no `chunked` to the server's listeners (and read its body
/// to the close). It meets the gate: held, it gets the held 503 and the close.
#[test]
fn a_coded_body_write_meets_the_held_gate() {
    let setup = setup();
    let mut lifecycle = Lifecycle::connect(&setup);
    assert_eq!(lifecycle.call("close")["ok"], true);
    for request in [
        &b"DELETE /api/x HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: gzip\r\n\r\n"[..],
        b"GET /api/x HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked;q=1\r\n\r\nGET /api/y HTTP/1.1\r\nHost: x\r\n\r\n",
    ] {
        let out = exchange(setup.edge.address, request);
        assert_eq!(
            without_date(&out),
            without_date(&format!("{HELD}\r\nConnection: close\r\n\r\n{{\"code\":\"bundle_runtime_admission_held\"}}")),
            "{}",
            String::from_utf8_lossy(request)
        );
    }
    assert!(setup.seen.lock().unwrap().is_empty(), "nothing reached the server");
    assert_eq!(lifecycle.call("assertClosed")["ok"], true);
}

/// Review M1: such a write is counted while it runs, so the gate cannot close
/// over it; its response written whole finishes it.
#[test]
fn a_coded_body_write_is_counted() {
    let setup = setup();
    let mut lifecycle = Lifecycle::connect(&setup);
    let mut client = TcpStream::connect(setup.edge.address).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    client.write_all(b"POST /slow HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: gzip\r\n\r\n").unwrap();
    while setup.seen.lock().unwrap().is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(lifecycle.call("state")["value"]["activeWrites"], 1);
    assert_eq!(lifecycle.call("close")["code"], "bundle_host_requests_unsettled");
    setup.release.send(()).unwrap();
    let mut buffer = [0u8; 64];
    let count = client.read(&mut buffer).unwrap();
    assert!(String::from_utf8_lossy(&buffer[..count]).starts_with("HTTP/1.1 200 OK"));
    let state = settled_state(&mut lifecycle);
    assert_eq!(state["uncertainWrite"], false, "{state}");
    assert_eq!(lifecycle.call("assertClosed")["ok"], true);
}

/// A framing Node refuses (two lengths, a length beside a coding, `chunked`
/// not last): held, the edge refuses it with Node's own bytes and nothing
/// reaches the server; open, a write is counted until Node's refusal comes
/// back, and any other answer (a listener ran it) leaves the gate uncertain.
#[test]
fn framings_node_refuses_are_decided_by_the_gate_too() {
    let setup = setup();
    let mut lifecycle = Lifecycle::connect(&setup);
    assert_eq!(lifecycle.call("close")["ok"], true);
    for request in [
        &b"POST /api/x HTTP/1.1\r\nHost: x\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\na"[..],
        b"POST /api/x HTTP/1.1\r\nHost: x\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        b"GET /api/x HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked, gzip\r\n\r\n",
    ] {
        assert_eq!(exchange(setup.edge.address, request), "HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
    }
    assert!(setup.seen.lock().unwrap().is_empty(), "nothing reached the server");
    assert_eq!(lifecycle.call("assertClosed")["ok"], true);

    // Open: counted until Node refuses it.
    let setup = setup_again();
    let mut lifecycle = Lifecycle::connect(&setup);
    let mut client = TcpStream::connect(setup.edge.address).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    client
        .write_all(b"PUT /slow-refused HTTP/1.1\r\nHost: x\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab")
        .unwrap();
    while setup.seen.lock().unwrap().is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(lifecycle.call("state")["value"]["activeWrites"], 1);
    setup.release.send(()).unwrap();
    let mut out = Vec::new();
    let _ = client.read_to_end(&mut out);
    assert_eq!(out, b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
    let state = settled_state(&mut lifecycle);
    assert_eq!(state["uncertainWrite"], false, "Node refused it: it never ran ({state})");

    // A listener answered a framing Node should have refused: uncertain.
    let out = exchange_then_end(
        setup.edge.address,
        b"PUT /api/x HTTP/1.1\r\nHost: x\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
    );
    assert!(out.starts_with("HTTP/1.1 200 OK"), "{out}");
    let state = settled_state(&mut lifecycle);
    assert_eq!(state["uncertainWrite"], true, "{state}");
}

/// Review S3: counted writes settle only on a response written whole, read with
/// Node's framing: a 304 and a HEAD answer carry no body whatever their length
/// says, a 204 none, a chunked body ends after its trailers, an interim head is
/// not the answer. Misread, a later head is copied raw (no front headers) and
/// the writes after it are cut. A body cut short by the close is a cut write.
#[test]
fn counted_writes_settle_only_on_whole_responses_in_every_framing() {
    const MAIN: &str = "X-Powered-By: Express\r\nX-Robots-Tag: noindex, nofollow\r\n";
    let setup = setup();
    setup.edge.proxy.open_as(devryan_edge::front::Front::Main);
    let mut lifecycle = Lifecycle::connect(&setup);
    let out = exchange(
        setup.edge.address,
        b"POST /s304 HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n\
          HEAD /head HTTP/1.1\r\nHost: x\r\n\r\n\
          PUT /s204 HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n\
          PATCH /chunked HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n\
          DELETE /interim HTTP/1.1\r\nHost: x\r\n\r\n\
          POST /next HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(
        out,
        format!(
            "HTTP/1.1 304 Not Modified\r\n{MAIN}Content-Length: 5\r\n\r\n\
             HTTP/1.1 200 OK\r\n{MAIN}Content-Length: 5\r\n\r\n\
             HTTP/1.1 204 No Content\r\n{MAIN}\r\n\
             HTTP/1.1 200 OK\r\n{MAIN}Transfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\nT: 1\r\n\r\n\
             HTTP/1.1 102 Processing\r\n\r\nHTTP/1.1 200 OK\r\n{MAIN}Content-Length: 2\r\n\r\nok\
             HTTP/1.1 200 OK\r\n{MAIN}Content-Length: 10\r\n\r\nPOST /next"
        )
    );
    let state = settled_state(&mut lifecycle);
    assert_eq!(state["uncertainWrite"], false, "every write was answered whole ({state})");
    assert_eq!(lifecycle.call("close")["ok"], true);

    let setup = setup_again();
    setup.edge.proxy.open_as(devryan_edge::front::Front::Main);
    let mut lifecycle = Lifecycle::connect(&setup);
    let out = exchange(setup.edge.address, b"POST /cut HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n");
    assert_eq!(out, format!("HTTP/1.1 200 OK\r\n{MAIN}Content-Length: 10\r\n\r\nabc"));
    let state = settled_state(&mut lifecycle);
    assert_eq!(state["uncertainWrite"], true, "a response cut short is a cut write ({state})");
}

/// Review S1: an edge answer that closes the connection (here the held 503 to
/// a `Connection: close` request) is delivered after the response of a write
/// in flight before it, and the write settles: the client has not ended, and
/// the upstream is not half-closed under it. (Whether the edge reads the second
/// request before the release is up to scheduling, so this checks delivery;
/// `request.rs` `an_answer_that_closes_ends_as_answered_not_as_the_clients_end`
/// fails without the fix.)
#[test]
fn a_held_close_answer_after_a_write_in_flight_keeps_the_write() {
    let setup = setup();
    let mut lifecycle = Lifecycle::connect(&setup);
    let mut client = TcpStream::connect(setup.edge.address).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    client.write_all(b"POST /slow HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n").unwrap();
    while setup.seen.lock().unwrap().is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }
    // The gate holds (close answers unsettled while the write runs, and holds).
    assert_eq!(lifecycle.call("close")["code"], "bundle_host_requests_unsettled");
    client.write_all(b"GET /api/x HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
    assert_eq!(lifecycle.call("state")["value"]["activeWrites"], 1);
    setup.release.send(()).unwrap();
    let mut out = Vec::new();
    let _ = client.read_to_end(&mut out);
    let out = String::from_utf8_lossy(&out);
    assert!(out.starts_with("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nPOST /slow"), "{out}");
    assert!(
        without_date(&out).ends_with("Connection: close\r\n\r\n{\"code\":\"bundle_runtime_admission_held\"}"),
        "{out}"
    );
    let state = settled_state(&mut lifecycle);
    assert_eq!(state["uncertainWrite"], false, "the write's response was delivered whole ({state})");
    assert_eq!(*setup.seen.lock().unwrap(), ["POST /slow"]);
}
