//! The front layers through the edge (package X4c, slice 3): an in-process
//! edge opened as the main or the recovery entry, in front of a scripted
//! upstream. The robots answer never reaches the upstream; a forwarded
//! response's final head gets the entry's headers in their slots; interim
//! heads, Node's own error answers and requests that never meet the chain
//! pass unchanged.
mod common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use devryan_edge::front::Front;

/// Answers by target: `/api/own` sets its own cache headers, `/raw-error`
/// writes Node's error answer and closes, `/continue` an interim head first;
/// anything else a plain answer naming the request.
fn upstream(seen: Arc<Mutex<Vec<String>>>) -> Upstream {
    Upstream::start(Arc::new(move |stream: Conn| {
        let mut s = Logged::new(stream);
        let mut pending = Vec::new();
        while let Some((head, _)) = read_request(&mut s, &mut pending) {
            seen.lock().unwrap().push(format!("{} {}", head.method, head.target));
            let response = match head.target.as_str() {
                "/api/own" => {
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\ncache-control: no-cache\r\nExpires: 1\r\nContent-Length: 2\r\n\r\nok".to_owned()
                }
                "/raw-error" => {
                    let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
                    return;
                }
                "/continue" => "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\nX-A: 1\r\n\r\n".to_owned(),
                target => {
                    let body = format!("{} {target}", head.method);
                    let length = if head.method == "HEAD" { 0 } else { body.len() };
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{}",
                        if head.method == "HEAD" { "" } else { &body }
                    )
                }
            };
            if s.write_all(response.as_bytes()).is_err() || has_token(&head.headers, "connection", "close") {
                return;
            }
        }
    }))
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

fn edge_as(front: Front) -> (Edge, Upstream, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let upstream = upstream(Arc::clone(&seen));
    let edge = Edge::start(&upstream.socket);
    edge.proxy.open_as(front);
    (edge, upstream, seen)
}

const MAIN: &str = "X-Powered-By: Express\r\nX-Robots-Tag: noindex, nofollow\r\n";
const NO_STORE: &str = "Cache-Control: no-store, max-age=0\r\nPragma: no-cache\r\nExpires: 0\r\n";
const ROBOTS: &str = "HTTP/1.1 200 OK\r\nX-Powered-By: Express\r\nX-Robots-Tag: noindex, nofollow\r\nCache-Control: no-store\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 25\r\nETag: W/\"19-2NTlN/votVlrfMtAaltZ799LfR0\"\r\n";

#[test]
fn the_main_entry_answers_robots_and_decorates_forwarded_heads_in_order() {
    let (edge, _upstream, seen) = edge_as(Front::Main);
    let out = exchange(
        edge.address,
        b"GET /api/x HTTP/1.1\r\nHost: x\r\n\r\nGET /robots.txt HTTP/1.1\r\nHost: x\r\n\r\nGET /api/own HTTP/1.1\r\nHost: x\r\n\r\nHEAD /ROBOTS.TXT/?q HTTP/1.1\r\nHost: x\r\n\r\nGET /page HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    );
    let expected = format!(
        "HTTP/1.1 200 OK\r\n{MAIN}{NO_STORE}Content-Length: 10\r\n\r\nGET /api/x\
         {ROBOTS}Connection: keep-alive\r\nKeep-Alive: timeout=5\r\n\r\nUser-agent: *\nDisallow: /\
         HTTP/1.1 200 OK\r\n{MAIN}cache-control: no-cache\r\nPragma: no-cache\r\nExpires: 1\r\nContent-Type: text/event-stream\r\nContent-Length: 2\r\n\r\nok\
         {ROBOTS}Connection: keep-alive\r\nKeep-Alive: timeout=5\r\n\r\n\
         HTTP/1.1 200 OK\r\n{MAIN}Content-Length: 9\r\n\r\nGET /page"
    );
    assert_eq!(without_date(&out), without_date(&expected));
    assert_eq!(
        *seen.lock().unwrap(),
        ["GET /api/x", "GET /api/own", "GET /page"],
        "robots never reaches the server"
    );
    // A fresh request gets the 304; the legacy alias is no-store after its rewrite.
    let out = exchange(
        edge.address,
        b"GET /robots.txt HTTP/1.1\r\nHost: x\r\nIf-None-Match: *\r\nConnection: close\r\n\r\n",
    );
    assert!(out.starts_with("HTTP/1.1 304 Not Modified\r\nX-Powered-By: Express\r\n"), "{out}");
    assert!(!out.contains("Content-Length"), "{out}");
    let out = exchange(edge.address, b"GET /api/openchamber/a HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    assert_eq!(
        without_date(&out),
        format!("HTTP/1.1 200 OK\r\n{MAIN}{NO_STORE}Content-Length: 18\r\n\r\nGET /api/devryan/a")
    );
}

#[test]
fn interim_heads_node_errors_and_requests_outside_the_chain_pass_unchanged() {
    let (edge, _upstream, seen) = edge_as(Front::Main);
    let out = exchange(edge.address, b"GET /continue HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    assert_eq!(out, format!("HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\n{MAIN}X-A: 1\r\n\r\n"));
    let out = exchange(edge.address, b"GET /raw-error HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(out, "HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
    // HTTP/1.1 with no Host, a method Node does not know, another expectation: Node answers before the chain.
    for request in [
        &b"GET /robots.txt HTTP/1.1\r\nConnection: close\r\n\r\n"[..],
        b"BREW /api/x HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        b"GET /api/x HTTP/1.1\r\nHost: x\r\nExpect: tea\r\nConnection: close\r\n\r\n",
    ] {
        let out = exchange(edge.address, request);
        assert!(out.starts_with("HTTP/1.1 200 OK\r\nContent-Length: "), "{out}");
    }
    // HTTP/1.0 needs no Host: it meets the chain.
    let out = exchange(edge.address, b"GET /robots.txt HTTP/1.0\r\n\r\n");
    assert!(out.starts_with(ROBOTS), "{out}");
    assert!(out.contains("Connection: close\r\n\r\nUser-agent"), "{out}");
    assert_eq!(
        seen.lock().unwrap().iter().filter(|seen| seen.contains("robots")).count(),
        1,
        "only the hostless HTTP/1.1 robots request was forwarded"
    );
}

#[test]
fn the_recovery_entry_sets_only_its_cache_control_and_answers_no_robots() {
    let (edge, _upstream, seen) = edge_as(Front::Recovery);
    let out = exchange(
        edge.address,
        b"GET /robots.txt HTTP/1.1\r\nHost: x\r\n\r\nGET /api/own HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(
        out,
        "HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nContent-Length: 15\r\n\r\nGET /robots.txt\
         HTTP/1.1 200 OK\r\ncache-control: no-cache\r\nContent-Type: text/event-stream\r\nExpires: 1\r\nContent-Length: 2\r\n\r\nok"
    );
    assert_eq!(*seen.lock().unwrap(), ["GET /robots.txt", "GET /api/own"]);
}

/// Review M1: a request Node hands to the listeners with a body it reads to
/// the close (a coding list without `chunked`) meets the chain: its response
/// gets the front headers, and the robots answer applies.
#[test]
fn a_coded_body_request_gets_the_front_layers() {
    let (edge, _upstream, seen) = edge_as(Front::Main);
    let out = exchange_then_end(edge.address, b"GET /api/x HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: gzip\r\n\r\n");
    assert_eq!(
        without_date(&out),
        format!("HTTP/1.1 200 OK\r\n{MAIN}{NO_STORE}Content-Length: 10\r\n\r\nGET /api/x")
    );
    let out = exchange_then_end(edge.address, b"GET /robots.txt HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: gzip\r\n\r\n");
    assert!(out.starts_with(ROBOTS), "{out}");
    assert!(out.contains("Connection: close\r\n\r\nUser-agent"), "{out}");
    assert_eq!(*seen.lock().unwrap(), ["GET /api/x"]);
}

/// Review m3: the recovery entry has no `upgrade` listener, so Node hands an
/// upgrade-shaped request to Express: it gets the entry's Cache-Control.
#[test]
fn the_recovery_entry_frames_upgrade_shaped_requests() {
    let (edge, _upstream, seen) = edge_as(Front::Recovery);
    let out = exchange(
        edge.address,
        b"GET /api/x HTTP/1.1\r\nHost: x\r\nConnection: Upgrade, close\r\nUpgrade: websocket\r\n\r\n",
    );
    assert_eq!(out, "HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nContent-Length: 10\r\n\r\nGET /api/x");
    assert_eq!(*seen.lock().unwrap(), ["GET /api/x"]);
}
