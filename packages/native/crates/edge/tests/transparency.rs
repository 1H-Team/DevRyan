//! Transparency: for each case a client talks to a scripted upstream
//! directly, then through the edge. The bytes the client receives must be
//! identical in both runs; the bytes the upstream receives must be identical
//! once the facts header lines are removed, and every facts header must carry
//! a valid MAC over its request line.

mod common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use common::ws;
use common::*;

/// Runs `client` directly and through the edge; asserts byte equality both
/// ways (facts lines removed upstream); returns what the client received.
fn transparent(connections: usize, handler: impl Fn(Logged) -> Vec<u8> + Send + Sync + 'static, client: impl Fn(SocketAddr) -> Vec<u8>) -> Vec<u8> {
    transparent_with_facts(connections, handler, client).0
}

/// As `transparent`, also returning the facts JSON the upstream received, in order.
fn transparent_with_facts(
    connections: usize,
    handler: impl Fn(Logged) -> Vec<u8> + Send + Sync + 'static,
    client: impl Fn(SocketAddr) -> Vec<u8>,
) -> (Vec<u8>, Vec<serde_json::Value>) {
    let received = Received::default();
    let sink = received.clone();
    let upstream = Upstream::start(Arc::new(move |stream: Conn| {
        let log = handler(Logged::new(stream));
        sink.push(log);
    }));
    let direct = client(upstream.address);
    let direct_upstream = received.take_when(connections);
    let edge = Edge::start(&upstream.socket);
    let through = client(edge.address);
    let mut facts = Vec::new();
    let through_upstream: Vec<Vec<u8>> = received
        .take_when(connections)
        .into_iter()
        .map(|bytes| {
            let (stripped, found) = strip_facts(&bytes);
            facts.extend(found);
            stripped
        })
        .collect();
    assert_eq!(direct, through, "client bytes differ through the edge");
    assert_eq!(direct_upstream, through_upstream, "upstream bytes differ through the edge");
    (direct, facts)
}

fn connect(address: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect(address).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    stream
}

/// Connects to an edge that may still be holding. A held edge resets every
/// connection, and under load that reset can arrive before `connect` (or the
/// option call after it) returns: that is the held answer, `None`. Any other
/// failure fails the test. Only for an edge that may be held.
fn connect_held(address: SocketAddr) -> Option<TcpStream> {
    let reset = |error: &std::io::Error| {
        matches!(error.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted)
            // macOS reports an option call on a socket already reset as EINVAL.
            || error.kind() == std::io::ErrorKind::InvalidInput
    };
    let stream = match TcpStream::connect(address) {
        Ok(stream) => stream,
        Err(error) if reset(&error) => return None,
        Err(error) => panic!("connect to a held edge: {error}"),
    };
    match stream.set_read_timeout(Some(Duration::from_secs(20))) {
        Ok(()) => Some(stream),
        Err(error) if reset(&error) => None,
        Err(error) => panic!("read timeout on a held edge's connection: {error}"),
    }
}

/// Sends one request to an edge that may be held: no bytes when it is held
/// (a reset, before or after `connect` returns), else the whole answer.
fn ask_held(address: SocketAddr, request: &[u8]) -> Vec<u8> {
    let Some(mut stream) = connect_held(address) else { return Vec::new() };
    let _ = stream.write_all(request);
    let _ = stream.shutdown(std::net::Shutdown::Write);
    read_all(&mut stream, 4096, Duration::ZERO)
}

/// Sends one request to an open edge; the whole answer.
fn ask(address: SocketAddr, request: &[u8]) -> Vec<u8> {
    let mut stream = connect(address);
    stream.write_all(request).unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    read_all(&mut stream, 4096, Duration::ZERO)
}

/// The edge's stdout, one JSON line at a time; it is read to its end.
struct Reports(std::sync::mpsc::Receiver<String>);
impl Reports {
    fn of(stdout: std::process::ChildStdout) -> Self {
        let (send, receive) = std::sync::mpsc::channel();
        thread::spawn(move || {
            for line in std::io::BufRead::lines(std::io::BufReader::new(stdout)).map_while(Result::ok) {
                let _ = send.send(line);
            }
        });
        Self(receive)
    }
    fn next(&self) -> serde_json::Value {
        let line = self.0.recv_timeout(Duration::from_secs(10)).expect("a line from the edge");
        serde_json::from_str(&line).unwrap()
    }
}

fn drain(mut stream: Logged) -> Vec<u8> {
    let mut rest = Vec::new();
    let _ = stream.read_to_end(&mut rest);
    stream.log
}

#[test]
fn fixed_length_bodies_with_keep_alive_and_connection_reuse() {
    let out = transparent(
        1,
        |mut s| {
            let mut pending = Vec::new();
            let mut n = 0;
            while let Some((head, body)) = read_request(&mut s, &mut pending) {
                n += 1;
                let reply = format!("{} {} got {} bytes #{n}", head.method, head.target, body.len());
                write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nX-Odd:  spaced value \r\nContent-Length: {}\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
            drain(s)
        },
        |address| {
            let mut stream = connect(address);
            stream
                .write_all(b"POST /a HTTP/1.1\r\nHost: x\r\nCookie: a=1\r\nContent-Length: 5\r\n\r\nhello")
                .unwrap();
            let mut out = Vec::new();
            read_until(&mut stream, &mut out, b"#1");
            // Pipelined: two requests in one write.
            stream
                .write_all(b"GET /b HTTP/1.1\r\nHost: x\r\n\r\nGET /c?q=1 HTTP/1.1\r\nhost: x\r\n\r\n")
                .unwrap();
            read_until(&mut stream, &mut out, b"#3");
            close_write(&stream);
            out.extend(read_all(&mut stream, 4096, Duration::ZERO));
            out
        },
    );
    assert!(String::from_utf8_lossy(&out).contains("GET /c?q=1 got 0 bytes #3"));
}

#[test]
fn chunked_bodies_both_ways_with_trailers() {
    transparent(
        1,
        |mut s| {
            let mut pending = Vec::new();
            let (_, body) = read_request(&mut s, &mut pending).unwrap();
            s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: X-Sum\r\n\r\n").unwrap();
            for piece in body.chunks(7) {
                write!(s, "{:x};ext=a\r\n", piece.len()).unwrap();
                s.write_all(piece).unwrap();
                s.write_all(b"\r\n").unwrap();
                thread::sleep(Duration::from_millis(2));
            }
            s.write_all(b"0\r\nX-Sum: 42\r\n\r\n").unwrap();
            drain(s)
        },
        |address| {
            let mut stream = connect(address);
            stream.write_all(b"PUT /up HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
            for piece in [&b"abc"[..], b"defghij", b"klmnopqrstuvwxyz"] {
                write!(stream, "{:X}\r\n", piece.len()).unwrap();
                stream.write_all(piece).unwrap();
                stream.write_all(b"\r\n").unwrap();
                thread::sleep(Duration::from_millis(3));
            }
            stream.write_all(b"0\r\n\r\n").unwrap();
            let mut out = Vec::new();
            read_until(&mut stream, &mut out, b"X-Sum: 42\r\n\r\n");
            close_write(&stream);
            out.extend(read_all(&mut stream, 4096, Duration::ZERO));
            out
        },
    );
}

#[test]
fn large_bodies_with_slow_readers_and_writers() {
    let size = 6 * 1024 * 1024;
    let out = transparent(
        1,
        move |mut s| {
            let mut pending = Vec::new();
            let (_, body) = read_request(&mut s, &mut pending).unwrap();
            assert_eq!(body.len(), size);
            let reply: Vec<u8> = (0..size).map(|i| (i * 7 % 251) as u8).collect();
            write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {size}\r\n\r\n").unwrap();
            write_slowly(&mut s.stream, &reply, 256 * 1024, Duration::from_millis(5));
            drain(s)
        },
        move |address| {
            let mut stream = connect(address);
            let body: Vec<u8> = (0..size).map(|i| (i % 253) as u8).collect();
            write!(stream, "POST /big HTTP/1.1\r\nHost: x\r\nContent-Length: {size}\r\n\r\n").unwrap();
            write_slowly(&mut stream, &body, 512 * 1024, Duration::from_millis(5));
            let mut out = Vec::new();
            // A slow reader: small reads with pauses for the first part.
            let mut buffer = [0u8; 8192];
            for _ in 0..40 {
                let n = stream.read(&mut buffer).unwrap();
                out.extend_from_slice(&buffer[..n]);
                thread::sleep(Duration::from_millis(5));
            }
            read_exact_into(&mut stream, &mut out, size + 40);
            close_write(&stream);
            out.extend(read_all(&mut stream, 65536, Duration::ZERO));
            out
        },
    );
    assert!(out.len() > size);
}

#[test]
fn head_204_304_and_interim_responses() {
    let out = transparent(
        1,
        |mut s| {
            let mut pending = Vec::new();
            while let Some((head, _)) = read_request(&mut s, &mut pending) {
                match head.target.as_str() {
                    "/head" => s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1234\r\nETag: \"x\"\r\n\r\n").unwrap(),
                    "/none" => s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap(),
                    "/cached" => s.write_all(b"HTTP/1.1 304 Not Modified\r\nContent-Length: 99\r\n\r\n").unwrap(),
                    _ => s.write_all(b"HTTP/1.1 103 Early Hints\r\nLink: </a.css>; rel=preload\r\n\r\nHTTP/1.1 102 Processing\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap(),
                }
            }
            drain(s)
        },
        |address| {
            let mut stream = connect(address);
            let mut out = Vec::new();
            stream.write_all(b"HEAD /head HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            read_until(&mut stream, &mut out, b"\"x\"\r\n\r\n");
            stream.write_all(b"GET /none HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            read_until(&mut stream, &mut out, b"No Content\r\n\r\n");
            stream.write_all(b"GET /cached HTTP/1.1\r\nHost: x\r\nIf-None-Match: \"x\"\r\n\r\n").unwrap();
            read_until(&mut stream, &mut out, b"99\r\n\r\n");
            stream.write_all(b"GET /hints HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            read_until(&mut stream, &mut out, b"ok");
            close_write(&stream);
            out.extend(read_all(&mut stream, 4096, Duration::ZERO));
            out
        },
    );
    assert!(String::from_utf8_lossy(&out).ends_with("ok"));
}

#[test]
fn expect_100_continue() {
    transparent(
        1,
        |mut s| {
            let mut pending = Vec::new();
            let mut buffer = [0u8; 4096];
            while http_head_incomplete(&pending) {
                let n = s.read(&mut buffer).unwrap();
                pending.extend_from_slice(&buffer[..n]);
            }
            s.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").unwrap();
            let (_, body) = read_request(&mut s, &mut pending).unwrap();
            write!(s, "HTTP/1.1 201 Created\r\nContent-Length: {}\r\n\r\n", body.len()).unwrap();
            s.write_all(&body).unwrap();
            drain(s)
        },
        |address| {
            let mut stream = connect(address);
            stream
                .write_all(b"POST /e HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\nContent-Length: 4\r\n\r\n")
                .unwrap();
            let mut out = Vec::new();
            read_until(&mut stream, &mut out, b"Continue\r\n\r\n");
            stream.write_all(b"body").unwrap();
            read_until(&mut stream, &mut out, b"body");
            close_write(&stream);
            out.extend(read_all(&mut stream, 4096, Duration::ZERO));
            out
        },
    );
}

fn http_head_incomplete(bytes: &[u8]) -> bool {
    !bytes.windows(4).any(|w| w == b"\r\n\r\n")
}

#[test]
fn websocket_upgrade_with_every_frame_kind() {
    let out = transparent(
        1,
        |mut s| {
            let mut pending = Vec::new();
            let (head, _) = read_request(&mut s, &mut pending).unwrap();
            assert!(has_token(&head.headers, "upgrade", "websocket"));
            s.write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n",
            )
            .unwrap();
            s.write_all(&ws::encode(true, ws::TEXT, b"{\"type\":\"ready\"}", None)).unwrap();
            let mut reader = ws::FrameReader::default();
            let mut buffer = [0u8; 4096];
            loop {
                let mut frames = reader.feed(&pending).unwrap();
                pending.clear();
                if frames.is_empty() {
                    let n = s.read(&mut buffer).unwrap();
                    if n == 0 {
                        break;
                    }
                    frames = reader.feed(&buffer[..n]).unwrap();
                }
                let mut closed = false;
                for frame in frames {
                    match frame.opcode {
                        ws::TEXT | ws::BINARY => s.write_all(&ws::encode(true, frame.opcode, &frame.payload, None)).unwrap(),
                        ws::PING => s.write_all(&ws::encode(true, ws::PONG, &frame.payload, None)).unwrap(),
                        ws::CLOSE => {
                            s.write_all(&ws::encode(true, ws::CLOSE, &frame.payload, None)).unwrap();
                            closed = true;
                        }
                        _ => {}
                    }
                }
                if closed {
                    s.write_all(&ws::encode(true, ws::PING, b"late", None)).ok();
                    break;
                }
            }
            let _ = s.stream.shutdown(std::net::Shutdown::Write);
            drain(s)
        },
        |address| {
            let mut stream = connect(address);
            stream.write_all(b"GET /ws?events=devryan HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").unwrap();
            let mut out = Vec::new();
            read_until(&mut stream, &mut out, b"{\"type\":\"ready\"}");
            let mask = Some([1, 2, 3, 4]);
            stream.write_all(&ws::encode(true, ws::TEXT, "héllo".as_bytes(), mask)).unwrap();
            stream.write_all(&ws::encode(true, ws::BINARY, &[0, 159, 255, 1], mask)).unwrap();
            stream.write_all(&ws::encode(true, ws::PING, b"p", mask)).unwrap();
            stream.write_all(&ws::encode(true, ws::PONG, b"unsolicited", mask)).unwrap();
            thread::sleep(Duration::from_millis(30));
            stream.write_all(&ws::encode(true, ws::CLOSE, &[0x03, 0xE8, b'b', b'y', b'e'], mask)).unwrap();
            out.extend(read_all(&mut stream, 4096, Duration::ZERO));
            out
        },
    );
    let frames = {
        let start = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let mut reader = ws::FrameReader::default();
        reader.feed(&out[start..]).unwrap()
    };
    let kinds: Vec<u8> = frames.iter().map(|f| f.opcode).collect();
    assert_eq!(kinds, [ws::TEXT, ws::TEXT, ws::BINARY, ws::PONG, ws::CLOSE, ws::PING]);
}

/// A long-lived event stream: the server keeps ids and replays after `Last-Event-ID`.
fn event_server(mut s: Logged) -> Vec<u8> {
    let mut pending = Vec::new();
    let Some((head, _)) = read_request(&mut s, &mut pending) else { return s.log };
    let from: u32 = common::http::header(&head.headers, "last-event-id")
        .and_then(|v| v.parse().ok())
        .map(|v: u32| v + 1)
        .unwrap_or(1);
    s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\n\r\n")
        .unwrap();
    let mut send = |text: String| -> bool { s.stream.write_all(format!("{:x}\r\n{text}\r\n", text.len()).as_bytes()).is_ok() };
    send(": heartbeat\n\n".to_string());
    for id in from..from + 400 {
        if !send(format!("id: {id}\nevent: tick\ndata: {{\"n\":{id}}}\n\n")) {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    drain(s)
}

#[test]
fn event_stream_with_disconnect_and_last_event_id_reconnect() {
    let out = transparent(2, event_server, |address| {
        let mut first = connect(address);
        first
            .write_all(b"GET /api/global/event HTTP/1.1\r\nHost: x\r\nAccept: text/event-stream\r\n\r\n")
            .unwrap();
        let mut out = Vec::new();
        read_until(&mut first, &mut out, b"data: {\"n\":5}\n\n\r\n");
        drop(first);
        let mut second = connect(address);
        second
            .write_all(b"GET /api/global/event HTTP/1.1\r\nHost: x\r\nAccept: text/event-stream\r\nLast-Event-ID: 5\r\n\r\n")
            .unwrap();
        let mut more = Vec::new();
        read_until(&mut second, &mut more, b"data: {\"n\":9}\n\n\r\n");
        out.extend(more);
        out
    });
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("id: 6\n"));
}

#[test]
fn upstream_closing_early() {
    let out = transparent(
        1,
        |mut s| {
            let mut pending = Vec::new();
            read_request(&mut s, &mut pending);
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial").unwrap();
            let log = s.log.clone();
            drop(s);
            log
        },
        |address| {
            let mut stream = connect(address);
            stream.write_all(b"GET /early HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            read_all(&mut stream, 4096, Duration::ZERO)
        },
    );
    assert!(out.ends_with(b"partial"));
}

/// A response the edge cannot frame (a chunked body whose first chunk size is
/// not hex) arrives with its head in the same read. The edge holds the head to
/// write it with the body (`8c0149bb1`), then falls back to a raw copy: the
/// held head must go out first, so the client gets the same bytes as directly.
#[test]
fn a_response_the_edge_cannot_frame_keeps_its_held_head() {
    let out = transparent(
        1,
        |mut s| {
            let mut pending = Vec::new();
            read_request(&mut s, &mut pending);
            s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\nnot a chunk").unwrap();
            let log = s.log.clone();
            drop(s);
            log
        },
        |address| {
            let mut stream = connect(address);
            stream.write_all(b"GET /unframed HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            read_all(&mut stream, 4096, Duration::ZERO)
        },
    );
    assert!(out.starts_with(b"HTTP/1.1 200 OK\r\n"), "{}", String::from_utf8_lossy(&out));
    assert!(out.ends_with(b"zz\r\nnot a chunk"));
}

#[test]
fn upstream_refusing_connections() {
    // A socket path nothing listens on.
    let scratch = Scratch::new();
    let edge = Edge::start(&scratch.0.join("c.sock"));
    let mut stream = TcpStream::connect(edge.address).unwrap();
    // The reset may already have arrived, which makes the option call fail.
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n");
    let mut buffer = [0u8; 64];
    let result = stream.read(&mut buffer);
    // No bytes reach the client, as with a direct refusal, and the close is a reset.
    match result {
        Ok(0) => {}
        Ok(n) => panic!("the edge sent {n} bytes for a refused upstream"),
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset),
    }
}

/// Heads the edge does not frame reach the upstream as they are (from the
/// first byte the edge could not read, with no facts after it), so the server
/// answers them as it does today. Framings Node refuses get facts on their own
/// head and are copied raw after it. The upstream reads to the client's
/// half-close, then answers.
#[test]
fn malformed_and_ambiguous_heads_pass_unchanged() {
    let cases: Vec<(Vec<u8>, usize)> = vec![
        // An obsolete folded header: raw from the start, no facts.
        (b"GET /a HTTP/1.1\r\nHost: x\r\nX-Folded: one\r\n  two\r\n\r\n".to_vec(), 0),
        // Content-Length and Transfer-Encoding together, then a second request hidden in the body.
        (
            b"POST /c HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\nGET /hidden HTTP/1.1\r\nHost: x\r\n\r\n".to_vec(),
            1,
        ),
        // Two Content-Length headers that disagree, and bare LF line ends.
        (b"POST /d HTTP/1.1\nHost: x\nContent-Length: 1\nContent-Length: 5\n\nhello".to_vec(), 0),
        (
            b"POST /d HTTP/1.1\r\nHost: x\r\nContent-Length: 1\r\nContent-Length: 5\r\n\r\nhello".to_vec(),
            1,
        ),
    ];
    for (bytes, expected_facts) in cases {
        let request = bytes.clone();
        let (_, facts) = transparent_with_facts(
            1,
            |mut s| {
                let mut seen = Vec::new();
                let _ = s.read_to_end(&mut seen);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
                s.log
            },
            move |address| {
                let mut stream = connect(address);
                stream.write_all(&request).unwrap();
                close_write(&stream);
                read_all(&mut stream, 4096, Duration::ZERO)
            },
        );
        assert_eq!(facts.len(), expected_facts, "{}", String::from_utf8_lossy(&bytes));
    }
}

/// A head over Node's header-size limit is answered by the edge with Node's
/// own 431 bytes (the server's limit is raised by the facts header's size, so
/// it could no longer answer it itself), and the upstream connection is dropped.
#[test]
fn oversized_heads_get_nodes_431_from_the_edge() {
    let upstream = Upstream::start(Arc::new(|mut stream: Conn| {
        let mut seen = Vec::new();
        let _ = stream.read_to_end(&mut seen);
    }));
    let edge = Edge::start(&upstream.socket);
    let mut huge = b"GET /b HTTP/1.1\r\nHost: x\r\nX-Big: ".to_vec();
    huge.extend(std::iter::repeat_n(b'a', 2 * 1024 * 1024));
    huge.extend(b"\r\n\r\n");
    let mut stream = connect(edge.address);
    let _ = stream.write_all(&huge);
    let out = read_all(&mut stream, 4096, Duration::ZERO);
    assert_eq!(out, devryan_edge::request::HEADERS_TOO_LARGE);
}

/// Each request on a connection gets its own facts: the peer, local and
/// listen addresses of that connection, one connection number, and a
/// sequence that counts its requests. Client headers named like the edge's
/// never reach the upstream.
#[test]
fn facts_name_the_connection_and_count_its_requests() {
    let received = Received::default();
    let sink = received.clone();
    let upstream = Upstream::start(Arc::new(move |stream: Conn| {
        let mut s = Logged::new(stream);
        let mut pending = Vec::new();
        while let Some((head, _)) = read_request(&mut s, &mut pending) {
            let reply = head.target;
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}", reply.len());
        }
        sink.push(s.log);
    }));
    let edge = Edge::start(&upstream.socket);
    let mut stream = connect(edge.address);
    let peer = stream.local_addr().unwrap();
    stream
        .write_all(
            b"GET /one HTTP/1.1\r\nHost: x\r\nX-DevRyan-Edge-Facts: 1.forged.forged\r\n\r\nGET /two HTTP/1.1\r\nhost: x\r\nx-devryan-edge-anything: y\r\n\r\n",
        )
        .unwrap();
    let mut out = Vec::new();
    read_until(&mut stream, &mut out, b"/two");
    close_write(&stream);
    let logs = received.take_when(1);
    let (rest, facts) = strip_facts(&logs[0]);
    assert!(
        !String::from_utf8_lossy(&rest).to_ascii_lowercase().contains("x-devryan-edge"),
        "a client edge header reached the upstream"
    );
    assert_eq!(facts.len(), 2);
    for (index, fact) in facts.iter().enumerate() {
        assert_eq!(fact["peer"]["address"], peer.ip().to_string());
        assert_eq!(fact["peer"]["port"], peer.port());
        assert_eq!(fact["peer"]["family"], "IPv4");
        assert_eq!(fact["local"]["port"], edge.address.port());
        assert_eq!(fact["listen"]["port"], edge.address.port());
        assert_eq!(fact["tls"], false);
        assert_eq!(fact["seq"], index as u64 + 1);
        assert_eq!(fact["conn"], facts[0]["conn"]);
    }
}

/// The edge may listen on every interface (Desktop Network Access, `serve
/// --host 0.0.0.0`): the facts carry the peer's real address, so the server
/// never takes a LAN peer for a local one.
#[test]
fn a_wildcard_listen_reports_the_peer_it_saw() {
    let received = Received::default();
    let sink = received.clone();
    let upstream = Upstream::start(Arc::new(move |stream: Conn| {
        let mut s = Logged::new(stream);
        let mut pending = Vec::new();
        if read_request(&mut s, &mut pending).is_some() {
            let _ = s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
        }
        sink.push(s.log);
    }));
    let edge = Edge::start_on("0.0.0.0:0", &upstream.socket);
    let mut stream = connect(SocketAddr::from(([127, 0, 0, 1], edge.address.port())));
    stream.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let mut out = Vec::new();
    read_until(&mut stream, &mut out, b"\r\n\r\n");
    let (_, facts) = strip_facts(&received.take_when(1)[0]);
    assert_eq!(facts[0]["listen"]["address"], "0.0.0.0");
    assert_eq!(facts[0]["peer"]["address"], "127.0.0.1");
}

/// A misspelt or unknown option, an unknown command, a missing mode, or a
/// mode's options mixed with the other's is refused before anything starts.
#[test]
fn unknown_options_and_mixed_modes_are_refused() {
    let exe = env!("CARGO_BIN_EXE_devryan-edge");
    for args in [
        vec!["serve", "--listen", "127.0.0.1:0", "--hold", "--upstream-dir", "/tmp", "--upstraem", "x"],
        vec!["serve", "--listen", "127.0.0.1:0", "--hold", "--verbose"],
        vec!["serve", "--listen", "127.0.0.1:0"],
        vec!["serve", "--listen", "127.0.0.1:0", "--hold", "--spawn", "--", "/bin/true"],
        vec!["serve", "--listen", "127.0.0.1:0", "--spawn", "--upstream-dir", "/tmp", "--", "/bin/true"],
        vec!["serve", "--listen", "localhost:0", "--spawn", "--", "/bin/true"],
        // A key is required to hold, and the removed options stay removed.
        vec!["serve", "--listen", "127.0.0.1:0", "--hold", "--upstream-dir", "/tmp"],
        vec![
            "serve",
            "--listen",
            "127.0.0.1:0",
            "--spawn",
            "--child-env-file",
            "/dev/null",
            "--",
            "/bin/true",
        ],
        vec!["serve", "--listen", "127.0.0.1:0", "--upstream", "127.0.0.1:9"],
        vec!["forward", "--listen", "127.0.0.1:0"],
    ] {
        let output = std::process::Command::new(exe).args(&args).stdin(std::process::Stdio::null()).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    }
}

/// `--hold`: the edge binds and prints its port at once, resets every
/// connection until `go`, forwards after it, and stops at the end of stdin.
#[test]
fn hold_resets_until_go_and_stops_with_its_parent() {
    let upstream = Upstream::start(Arc::new(|stream: Conn| {
        let mut s = Logged::new(stream);
        let mut pending = Vec::new();
        if read_request(&mut s, &mut pending).is_some() {
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        }
    }));
    let dir = upstream.socket.parent().unwrap().to_path_buf();
    let key = format!(r#"{{"key":"{}"}}"#, devryan_edge::crypto::base64(KEY));
    let mut edge = Running(
        std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "exec 9<&0; printf '%s' \"$1\" | { shift 2; exec \"$0\" \"$@\" 3<&0 <&9 9<&-; }",
                env!("CARGO_BIN_EXE_devryan-edge"),
                &key,
            ])
            .args([
                "x",
                "serve",
                "--listen",
                "127.0.0.1:0",
                "--hold",
                "--upstream-dir",
                dir.to_str().unwrap(),
                "--secrets-fd",
                "3",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let reports = Reports::of(edge.0.stdout.take().unwrap());
    let ready = reports.next();
    let address: SocketAddr = ready["listen"].as_str().unwrap().parse().unwrap();
    let request = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n";
    for _ in 0..3 {
        assert_eq!(ask_held(address, request), b"", "held: reset with no bytes");
    }
    let mut control = edge.0.stdin.take().unwrap();
    control.write_all(b"go nonsense\n").unwrap();
    assert_eq!(reports.next(), serde_json::json!({ "event": "open-refused", "reason": "unknown-profile" }));
    assert_eq!(ask_held(address, request), b"", "a refused profile opens nothing");
    control.write_all(b"go\n").unwrap();
    assert_eq!(reports.next(), serde_json::json!({ "event": "open" }));
    // Open means open: the first connection after the line is answered.
    let answer = ask(address, request);
    assert!(
        answer.starts_with(b"HTTP/1.1 200 OK\r\n") && answer.ends_with(b"ok"),
        "{}",
        String::from_utf8_lossy(&answer)
    );
    drop(control);
    let status = edge.0.wait().unwrap();
    assert!(status.success(), "{status}");
}

/// Stops a child even when an assertion fails.
struct Running(std::process::Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Three hundred connections held open at once through the real binary,
/// started with a soft limit of 256 open files (macOS's default): the edge
/// raises its limit and holds two descriptors per connection, so every one is
/// answered.
#[test]
fn hundreds_of_concurrent_connections_under_a_low_open_file_limit() {
    const CONNECTIONS: usize = 300;
    // This test holds both ends of every connection itself.
    let limit = devryan_edge::sys::raise_open_file_limit().unwrap();
    assert!(
        limit >= 4 * CONNECTIONS as u64 + 64,
        "this test needs more open files than the hard limit allows ({limit})"
    );
    let upstream = Upstream::start(Arc::new(|stream: Conn| {
        let mut s = Logged::new(stream);
        let mut pending = Vec::new();
        if let Some((head, _)) = read_request(&mut s, &mut pending) {
            let _ = s.write_all(head.target.as_bytes());
        }
        let mut rest = Vec::new();
        let _ = s.read_to_end(&mut rest);
    }));
    let dir = upstream.socket.parent().unwrap().to_path_buf();
    let key = format!(r#"{{"key":"{}"}}"#, devryan_edge::crypto::base64(KEY));
    let mut edge = Running(
        std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "ulimit -S -n 256 && exec 9<&0; printf '%s' \"$1\" | { shift 2; exec \"$0\" \"$@\" 3<&0 <&9 9<&-; }",
                env!("CARGO_BIN_EXE_devryan-edge"),
                &key,
            ])
            .args([
                "x",
                "serve",
                "--listen",
                "127.0.0.1:0",
                "--hold",
                "--upstream-dir",
                dir.to_str().unwrap(),
                "--secrets-fd",
                "3",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let reports = Reports::of(edge.0.stdout.take().unwrap());
    let ready = reports.next();
    let address: SocketAddr = ready["listen"].as_str().unwrap().parse().unwrap();
    let mut control = edge.0.stdin.take().unwrap();
    control.write_all(b"go\n").unwrap();
    assert_eq!(reports.next(), serde_json::json!({ "event": "open" }));
    assert_eq!(ask(address, b"GET /hgo HTTP/1.1\r\nHost: x\r\n\r\n"), b"/hgo", "the edge forwards after go");
    let mut clients: Vec<TcpStream> = (0..CONNECTIONS).map(|_| connect(address)).collect();
    for (index, client) in clients.iter_mut().enumerate() {
        client.write_all(format!("GET /h{index:03} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).unwrap();
    }
    let mut answered = 0;
    for (index, client) in clients.iter_mut().enumerate() {
        let mut buffer = [0u8; 5];
        if client.read_exact(&mut buffer).is_ok() && buffer == *format!("/h{index:03}").as_bytes() {
            answered += 1;
        }
    }
    drop(clients);
    drop(control);
    drop(edge);
    assert_eq!(answered, CONNECTIONS, "connections answered through the edge");
}
