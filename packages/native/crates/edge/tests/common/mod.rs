//! Shared test support: a scripted upstream server (on TCP for the direct run
//! and on a Unix socket for the run through the edge), an in-process edge,
//! the facts header check, and the HTTP request and WebSocket framing the
//! scripted peers speak (`http`, `ws`).
#![allow(dead_code)]
pub mod http;
pub mod ws;

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use devryan_edge::proxy::Proxy;
use devryan_edge::request::Limits;

/// The key every in-process edge of these tests signs with.
pub const KEY: &[u8] = &[0x5a; 32];

/// One accepted upstream connection, from either listener.
pub enum Conn {
    Tcp(TcpStream),
    Unix(UnixStream),
}

impl Conn {
    pub fn shutdown(&self, how: Shutdown) -> std::io::Result<()> {
        match self {
            Conn::Tcp(stream) => stream.shutdown(how),
            Conn::Unix(stream) => stream.shutdown(how),
        }
    }
}

impl Read for Conn {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Conn::Tcp(stream) => stream.read(buffer),
            Conn::Unix(stream) => stream.read(buffer),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        match self {
            Conn::Tcp(stream) => stream.write(bytes),
            Conn::Unix(stream) => stream.write(bytes),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub type Handler = Arc<dyn Fn(Conn) + Send + Sync>;

/// A scratch directory under the OS temp dir, removed by exact names on drop.
pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let name = format!("dre-t{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst));
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("c.sock"));
        let _ = std::fs::remove_dir(&self.0);
    }
}

/// A server that runs `handler` on each connection, on loopback TCP and on `<dir>/c.sock`.
pub struct Upstream {
    pub address: SocketAddr,
    pub socket: PathBuf,
    stop: Arc<AtomicBool>,
    _scratch: Scratch,
}

fn accept_loop<S: Send + 'static>(accept: impl Fn() -> std::io::Result<S> + Send + 'static, wrap: fn(S) -> Conn, handler: Handler, stop: Arc<AtomicBool>) {
    thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            match accept() {
                Ok(stream) => {
                    let handler = Arc::clone(&handler);
                    let conn = wrap(stream);
                    thread::spawn(move || handler(conn));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(2)),
                Err(_) => break,
            }
        }
    });
}

impl Upstream {
    pub fn start(handler: Handler) -> Self {
        let scratch = Scratch::new();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let socket = scratch.0.join("c.sock");
        let unix = UnixListener::bind(&socket).unwrap();
        unix.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        accept_loop(
            move || listener.accept().map(|(stream, _)| stream),
            |stream: TcpStream| {
                stream.set_nonblocking(false).unwrap();
                Conn::Tcp(stream)
            },
            Arc::clone(&handler),
            Arc::clone(&stop),
        );
        accept_loop(
            move || unix.accept().map(|(stream, _)| stream),
            |stream: UnixStream| {
                stream.set_nonblocking(false).unwrap();
                Conn::Unix(stream)
            },
            handler,
            Arc::clone(&stop),
        );
        Self {
            address,
            socket,
            stop,
            _scratch: scratch,
        }
    }
}

impl Drop for Upstream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// The edge, in process, open, in front of the Unix socket `upstream`.
pub struct Edge {
    pub address: SocketAddr,
    pub proxy: Arc<Proxy>,
}

impl Edge {
    pub fn start(upstream: &Path) -> Self {
        Self::start_on("127.0.0.1:0", upstream)
    }
    pub fn start_on(listen: &str, upstream: &Path) -> Self {
        let listener = TcpListener::bind(listen).unwrap();
        let address = listener.local_addr().unwrap();
        let proxy = Proxy::new(upstream.to_path_buf(), KEY.to_vec(), address, Limits::default());
        proxy.open();
        let serving = Arc::clone(&proxy);
        thread::spawn(move || serving.serve(listener));
        Self { address, proxy }
    }
}

impl Drop for Edge {
    fn drop(&mut self) {
        self.proxy.stop();
    }
}

/// Removes every facts header line from `bytes`, checking each one's MAC
/// against the request line before it; returns the rest and the facts JSON.
pub fn strip_facts(bytes: &[u8]) -> (Vec<u8>, Vec<serde_json::Value>) {
    const NAME: &[u8] = b"X-DevRyan-Edge-Facts: ";
    let mut out = Vec::with_capacity(bytes.len());
    let mut facts = Vec::new();
    let mut at = 0;
    let mut request_line: Option<(Vec<u8>, Vec<u8>)> = None;
    while at < bytes.len() {
        let end = bytes[at..].iter().position(|&b| b == b'\n').map_or(bytes.len(), |p| at + p + 1);
        let line = &bytes[at..end];
        if let Some(value) = line.strip_prefix(NAME) {
            let value = std::str::from_utf8(value).unwrap().trim_end();
            let parts: Vec<&str> = value.split('.').collect();
            assert_eq!(parts.len(), 3, "facts header shape");
            assert_eq!(parts[0], "1");
            let json = decode_base64url(parts[1]);
            let (method, target) = request_line.clone().expect("facts after a request line");
            let mut message = b"devryan-edge-facts\n".to_vec();
            message.extend(&json);
            message.push(b'\n');
            message.extend(&method);
            message.push(b' ');
            message.extend(&target);
            assert_eq!(
                devryan_edge::crypto::base64url(&devryan_edge::crypto::hmac_sha256(KEY, &message)),
                parts[2],
                "facts MAC"
            );
            facts.push(serde_json::from_slice(&json).unwrap());
        } else {
            // A request line may follow a body on the same line (pipelining):
            // the method is the uppercase tail of the first word.
            let words: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
            if words.len() == 3 && words[2].starts_with(b"HTTP/1.") {
                let first = words[0];
                let start = first.iter().rposition(|b| !b.is_ascii_uppercase()).map_or(0, |at| at + 1);
                if start < first.len() {
                    request_line = Some((first[start..].to_vec(), words[1].to_vec()));
                }
            }
            out.extend_from_slice(line);
        }
        at = end;
    }
    (out, facts)
}

fn decode_base64url(text: &str) -> Vec<u8> {
    let standard: String = text
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            other => other,
        })
        .collect();
    devryan_edge::crypto::base64_decode(&standard).unwrap()
}

/// A parsed request head: what the scripted upstreams look at.
#[derive(Clone, Debug, Default)]
pub struct RequestHead {
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
}

/// `Ok(None)` while the head is incomplete; `Ok(Some((length, head)))` once it is.
fn parse_request_head(buffer: &[u8]) -> Result<Option<(usize, RequestHead)>, String> {
    let mut headers = [httparse::EMPTY_HEADER; 256];
    let mut request = httparse::Request::new(&mut headers);
    match request.parse(buffer) {
        Ok(httparse::Status::Partial) => Ok(None),
        Ok(httparse::Status::Complete(length)) => Ok(Some((
            length,
            RequestHead {
                method: request.method.unwrap_or_default().to_string(),
                target: request.path.unwrap_or_default().to_string(),
                headers: request
                    .headers
                    .iter()
                    .map(|header| (header.name.to_string(), String::from_utf8_lossy(header.value).into_owned()))
                    .collect(),
            },
        ))),
        Err(error) => Err(format!("request head: {error}")),
    }
}

/// True when any `name` header lists `token` among its comma-separated values.
pub fn has_token(headers: &[(String, String)], name: &str, token: &str) -> bool {
    headers
        .iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case(name))
        .any(|(_, value)| value.split(',').any(|part| part.trim().eq_ignore_ascii_case(token)))
}

/// RFC 9112 section 6.3 for a request: chunked, a length, or no body.
fn request_body(head: &RequestHead) -> http::BodyKind {
    let chunked = head
        .headers
        .iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case("transfer-encoding"))
        .flat_map(|(_, value)| value.split(','))
        .map(str::trim)
        .next_back()
        .is_some_and(|coding| coding.eq_ignore_ascii_case("chunked"));
    if chunked {
        return http::BodyKind::Chunked;
    }
    match http::header(&head.headers, "content-length").and_then(|value| value.trim().parse().ok()) {
        Some(0) | None => http::BodyKind::None,
        Some(length) => http::BodyKind::Fixed(length),
    }
}

/// Reads one request head (and its fixed or chunked body) from `stream`,
/// keeping `pending` bytes for the next call. `None` at end of stream.
pub fn read_request(stream: &mut impl Read, pending: &mut Vec<u8>) -> Option<(RequestHead, Vec<u8>)> {
    let mut buffer = [0u8; 16 * 1024];
    loop {
        if let Ok(Some((length, head))) = parse_request_head(pending) {
            pending.drain(..length);
            let body = match request_body(&head) {
                http::BodyKind::Fixed(n) => {
                    while (pending.len() as u64) < n {
                        let count = stream.read(&mut buffer).ok()?;
                        if count == 0 {
                            return None;
                        }
                        pending.extend_from_slice(&buffer[..count]);
                    }
                    pending.drain(..n as usize).collect()
                }
                http::BodyKind::Chunked => {
                    let mut decoder = http::ChunkDecoder::default();
                    let mut out = Vec::new();
                    loop {
                        let used = decoder.feed(pending, &mut out).ok()?;
                        pending.drain(..used);
                        if decoder.done() {
                            break;
                        }
                        let count = stream.read(&mut buffer).ok()?;
                        if count == 0 {
                            return None;
                        }
                        pending.extend_from_slice(&buffer[..count]);
                    }
                    out
                }
                _ => Vec::new(),
            };
            return Some((head, body));
        }
        let count = stream.read(&mut buffer).ok()?;
        if count == 0 {
            return None;
        }
        pending.extend_from_slice(&buffer[..count]);
    }
}

/// Everything until end of stream (or a reset), read in `chunk`-sized pieces with `pause` between.
pub fn read_all(stream: &mut TcpStream, chunk: usize, pause: Duration) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buffer = vec![0u8; chunk];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return out,
            Ok(n) => {
                out.extend_from_slice(&buffer[..n]);
                if !pause.is_zero() {
                    thread::sleep(pause);
                }
            }
        }
    }
}

/// Reads one byte at a time until `out` ends with `marker` (or the stream
/// ends), so nothing after the marker is consumed and results do not depend on timing.
pub fn read_until(stream: &mut impl Read, out: &mut Vec<u8>, marker: &[u8]) {
    let mut buffer = [0u8; 1];
    while !out.ends_with(marker) {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(n) => out.extend_from_slice(&buffer[..n]),
        }
    }
}

/// Reads until at least `count` bytes are in `out`.
pub fn read_exact_into(stream: &mut impl Read, out: &mut Vec<u8>, count: usize) {
    let mut buffer = [0u8; 4096];
    while out.len() < count {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(n) => out.extend_from_slice(&buffer[..n]),
        }
    }
}

pub fn write_slowly(stream: &mut impl Write, bytes: &[u8], piece: usize, pause: Duration) {
    for part in bytes.chunks(piece) {
        stream.write_all(part).unwrap();
        thread::sleep(pause);
    }
}

pub fn close_write(stream: &TcpStream) {
    let _ = stream.shutdown(Shutdown::Write);
}

/// Bytes an upstream handler received, collected per connection for comparison.
#[derive(Clone, Default)]
pub struct Received(pub Arc<Mutex<Vec<Vec<u8>>>>);

impl Received {
    pub fn push(&self, bytes: Vec<u8>) {
        self.0.lock().unwrap().push(bytes);
    }
    pub fn take(&self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// A stream that keeps a copy of every byte read from it.
pub struct Logged {
    pub stream: Conn,
    pub log: Vec<u8>,
}

impl Logged {
    pub fn new(stream: Conn) -> Self {
        Self { stream, log: Vec::new() }
    }
}

impl Read for Logged {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.stream.read(buffer)?;
        self.log.extend_from_slice(&buffer[..count]);
        Ok(count)
    }
}

impl Write for Logged {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.stream.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

impl Received {
    /// Waits (up to 10 s) until `count` connections have pushed, then takes them.
    pub fn take_when(&self, count: usize) -> Vec<Vec<u8>> {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while self.0.lock().unwrap().len() < count && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        self.take()
    }
}
