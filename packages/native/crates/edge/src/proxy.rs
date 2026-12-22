//! The public listener. Each client connection gets its own upstream
//! connection to the server's private socket (`<dir>/c.sock`), opened when the
//! client connects and closed when it closes. The request direction runs
//! through `request::Requests` (facts header on every head, bodies copied
//! unchanged, the admission gate decided per request, gate.rs, then the front
//! layers of the server's entry, front.rs); the response
//! direction (respond.rs) delivers, in request order, each forwarded
//! request's response (framed only to find where it ends; its bytes are
//! written on unchanged, as soon as they arrive) and each answer the edge gave itself. A half-close is passed on
//! as a half-close, a reset as a reset, and a refused upstream connection as a
//! reset of the client's. Until `open` is called (the server is not ready, or
//! Electron has not said `go`) every connection is reset with no bytes, as a
//! client sees a port nothing listens on.
//!
//! A connection holds two descriptors, one per socket, shared by both
//! directions and the stop list (`Arc`; reads, writes and shutdowns all work on
//! `&TcpStream` and `&UnixStream`).

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::answer;
use crate::buffers;
use crate::facts::Connection;
use crate::front::{self, Front};
use crate::gate::{self, Admit, Gate};
use crate::request::{self, End, Expect, Failure, Info, Limits, Policy, Requests, Verdict};
use crate::respond::{self, Item, Queue};
use crate::sys;

/// The methods Node's HTTP parser accepts (`http.METHODS`, Node 26); a request
/// with any other method is answered `400` by Node before the chain runs.
const NODE_METHODS: [&[u8]; 35] = [
    b"ACL",
    b"BIND",
    b"CHECKOUT",
    b"CONNECT",
    b"COPY",
    b"DELETE",
    b"GET",
    b"HEAD",
    b"LINK",
    b"LOCK",
    b"M-SEARCH",
    b"MERGE",
    b"MKACTIVITY",
    b"MKCALENDAR",
    b"MKCOL",
    b"MOVE",
    b"NOTIFY",
    b"OPTIONS",
    b"PATCH",
    b"POST",
    b"PROPFIND",
    b"PROPPATCH",
    b"PURGE",
    b"PUT",
    b"QUERY",
    b"REBIND",
    b"REPORT",
    b"SEARCH",
    b"SOURCE",
    b"SUBSCRIBE",
    b"TRACE",
    b"UNBIND",
    b"UNLINK",
    b"UNLOCK",
    b"UNSUBSCRIBE",
];

/// The chain's first layers for one connection: the admission gate, the
/// front layers of the server's entry (front.rs: the robots answer, the
/// headers every forwarded response gets), then forwarding. Each decision
/// queues what the response direction delivers.
fn chain_policy<'a>(gate: Arc<Gate>, front: Front, queue: Arc<Queue>, client: Arc<TcpStream>, upstream: Arc<UnixStream>) -> Policy<'a> {
    Box::new(move |info: &Info| {
        // Only a request Node hands to Express meets the chain.
        let chain = NODE_METHODS.contains(&info.method.as_slice()) && info.expect != Expect::Other && info.host && info.version_heard();
        let admit = if chain {
            gate.admit(&info.method, &info.target)
        } else {
            Admit::Forward(None)
        };
        if info.refused {
            // Node refuses this framing with its own 400 before any listener
            // (request.rs, `Info::refused`). The gate still decides: while it
            // holds the request, or waits for idle and this is a write, the
            // edge refuses it with the same bytes (after the responses before
            // it), so it never reaches the server; otherwise a write is
            // counted until Node's refusal comes back (any other answer
            // leaves the gate uncertain).
            return match admit {
                Admit::Held | Admit::Waiting => {
                    let item = Item::Local {
                        bytes: request::BAD_REQUEST.to_vec(),
                        close: true,
                    };
                    queue.push_to(item, Some((&*client, &*upstream)));
                    Verdict::Answered { close: true }
                }
                Admit::Forward(ticket) => {
                    if let Some(Item::Forward { ticket, .. }) = queue.push(Item::Forward {
                        head_request: info.method == b"HEAD",
                        ticket,
                        decorate: None,
                        refused: true,
                    }) {
                        // The response direction has ended: the request is not
                        // forwarded, so it never reaches the server (review S2).
                        if let Some(ticket) = ticket {
                            ticket.finish();
                        }
                        return Verdict::Answered { close: true };
                    }
                    Verdict::Forward
                }
            };
        }
        let bytes = match admit {
            Admit::Forward(_) if chain && front == Front::Main && front::is_robots(info) => answer::robots(info),
            Admit::Forward(ticket) => {
                let decorate = if chain { front::decoration(front, info) } else { None };
                if let Some(Item::Forward { ticket, .. }) = queue.push(Item::Forward {
                    head_request: info.method == b"HEAD",
                    ticket,
                    decorate,
                    refused: false,
                }) {
                    // The response direction has ended: the request is not
                    // forwarded, so it never reaches the server (review S2).
                    if let Some(ticket) = ticket {
                        ticket.finish();
                    }
                    return Verdict::Answered { close: true };
                }
                return Verdict::Forward;
            }
            Admit::Held => answer::express_json(503, "Service Unavailable", gate::HELD_BODY, gate::HELD_ETAG, info),
            Admit::Waiting => answer::express_json(503, "Service Unavailable", gate::WAITING_BODY, gate::WAITING_ETAG, info),
        };
        let close = !info.keep_alive;
        let item = Item::Local { bytes, close };
        queue.push_to(item, Some((&*client, &*upstream)));
        Verdict::Answered { close }
    })
}

/// A socket both directions share.
pub trait Endpoint: Send + Sync {
    /// Waits for bytes, the peer's close or an error, holding no buffer.
    fn wait_readable(&self) -> io::Result<()>;
    fn read_some(&self, buffer: &mut [u8]) -> io::Result<usize>;
    fn write_all_bytes(&self, bytes: &[u8]) -> io::Result<()>;
    fn shut(&self, how: Shutdown);
    /// Closes so the peer sees a reset where the transport has one.
    fn reset(&self);
}

impl Endpoint for TcpStream {
    fn wait_readable(&self) -> io::Result<()> {
        sys::wait_readable(self.as_raw_fd(), None).map(|_| ())
    }
    fn read_some(&self, buffer: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buffer)
    }
    fn write_all_bytes(&self, bytes: &[u8]) -> io::Result<()> {
        (&*self).write_all(bytes)
    }
    fn shut(&self, how: Shutdown) {
        let _ = self.shutdown(how);
    }
    fn reset(&self) {
        sys::reset(self);
    }
}

impl Endpoint for UnixStream {
    fn wait_readable(&self) -> io::Result<()> {
        sys::wait_readable(self.as_raw_fd(), None).map(|_| ())
    }
    fn read_some(&self, buffer: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buffer)
    }
    fn write_all_bytes(&self, bytes: &[u8]) -> io::Result<()> {
        (&*self).write_all(bytes)
    }
    fn shut(&self, how: Shutdown) {
        let _ = self.shutdown(how);
    }
    fn reset(&self) {
        // A Unix socket has no reset; the server sees the connection end.
        let _ = self.shutdown(Shutdown::Both);
    }
}

/// The open connections, for `stop`: an id and both sockets.
type Open = Vec<(u64, Arc<TcpStream>, Arc<UnixStream>)>;

pub struct Proxy {
    pub upstream: PathBuf,
    key: Vec<u8>,
    listen: SocketAddr,
    limits: Limits,
    open: AtomicBool,
    stopping: AtomicBool,
    active: AtomicU64,
    connections: Mutex<Open>,
    next: AtomicU64,
    pub accepted: AtomicU64,
    gate: Arc<Gate>,
    /// The server entry's front layers (`Front` as a byte), set before `open`.
    front: std::sync::atomic::AtomicU8,
}

impl Proxy {
    /// `listen` is the bound public address, written into every facts header.
    pub fn new(upstream: PathBuf, key: Vec<u8>, listen: SocketAddr, limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            upstream,
            key,
            listen,
            limits,
            open: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            active: AtomicU64::new(0),
            connections: Mutex::new(Vec::new()),
            next: AtomicU64::new(1),
            accepted: AtomicU64::new(0),
            gate: Gate::new(),
            front: std::sync::atomic::AtomicU8::new(Front::None as u8),
        })
    }

    /// The admission gate every connection decides with (served on `e.sock`).
    pub fn gate(&self) -> Arc<Gate> {
        Arc::clone(&self.gate)
    }

    /// From now on connections are forwarded instead of reset, with no front layer.
    pub fn open(&self) {
        self.open.store(true, Ordering::SeqCst);
        self.gate.mark_open();
    }

    /// From now on connections are forwarded through the front layers of `front`.
    pub fn open_as(&self, front: Front) {
        self.front.store(front as u8, Ordering::SeqCst);
        self.open();
    }

    /// Accepts until `stop` is called. Each connection runs on its own threads.
    pub fn serve(self: &Arc<Self>, listener: TcpListener) {
        // Non-blocking accept with a short poll so `stop` is noticed promptly.
        if listener.set_nonblocking(true).is_err() {
            return;
        }
        let mut reported: Option<Instant> = None;
        while !self.stopping.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((client, _)) => {
                    if !self.open.load(Ordering::SeqCst) {
                        sys::reset(&client);
                        continue;
                    }
                    self.accepted.fetch_add(1, Ordering::SeqCst);
                    self.active.fetch_add(1, Ordering::SeqCst);
                    let proxy = Arc::clone(self);
                    let _ = client.set_nonblocking(false);
                    let spawned = thread::Builder::new().name("edge-conn".into()).spawn(move || {
                        proxy.handle(client);
                        proxy.active.fetch_sub(1, Ordering::SeqCst);
                    });
                    if spawned.is_err() {
                        self.active.fetch_sub(1, Ordering::SeqCst);
                        crate::util::log_event(&serde_json::json!({ "event": "connection-thread-failed" }));
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(2)),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => {
                    // Out of descriptors (EMFILE) or similar: the connection waits in
                    // the backlog. Say so, at most once a second.
                    if reported.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
                        crate::util::log_event(&serde_json::json!({ "event": "accept-failed", "error": error.to_string() }));
                        reported = Some(Instant::now());
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }

    /// Stops accepting and closes every open connection.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        if let Ok(connections) = self.connections.lock() {
            for (_, client, upstream) in connections.iter() {
                let _ = client.shutdown(Shutdown::Both);
                let _ = upstream.shutdown(Shutdown::Both);
            }
        }
    }

    /// Waits until every connection has ended, up to `timeout`; false if some are still open.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while self.active.load(Ordering::SeqCst) > 0 {
            if Instant::now() > deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
        true
    }

    fn handle(self: &Arc<Self>, client: TcpStream) {
        let upstream = match UnixStream::connect(&self.upstream) {
            Ok(upstream) => upstream,
            Err(_) => {
                // What a client sees when the server refuses it: a reset, no bytes.
                sys::reset(&client);
                return;
            }
        };
        // The edge's end sends request bodies to the server: the same buffers as the server's end.
        let _ = sys::set_socket_buffers(upstream.as_raw_fd(), sys::UPSTREAM_SOCKET_BUFFER);
        let (Ok(peer), Ok(local)) = (client.peer_addr(), client.local_addr()) else {
            sys::reset(&client);
            return;
        };
        let _ = client.set_nodelay(true);
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let connection = Connection {
            peer,
            local,
            listen: self.listen,
            id,
        };
        let (client, upstream) = (Arc::new(client), Arc::new(upstream));
        if let Ok(mut connections) = self.connections.lock() {
            connections.push((id, Arc::clone(&client), Arc::clone(&upstream)));
        }
        // `stop` sets the flag before it walks the list: a connection it missed sees the flag here.
        if self.stopping.load(Ordering::SeqCst) {
            let _ = client.shutdown(Shutdown::Both);
            let _ = upstream.shutdown(Shutdown::Both);
        }
        let queue = Arc::new(Queue::default());
        let (client_read, upstream_write, proxy, queue_in) = (Arc::clone(&client), Arc::clone(&upstream), Arc::clone(self), Arc::clone(&queue));
        let outbound = thread::Builder::new()
            .name("edge-c2u".into())
            .spawn(move || proxy.requests(&client_read, &upstream_write, &connection, &queue_in));
        if outbound.is_err() {
            queue.end_requests();
        }
        respond::responses(&*upstream, &*client, &queue);
        if let Ok(handle) = outbound {
            let _ = handle.join();
        }
        if let Ok(mut connections) = self.connections.lock() {
            connections.retain(|(other, _, _)| *other != id);
        }
    }

    fn requests(&self, client: &Arc<TcpStream>, upstream: &Arc<UnixStream>, connection: &Connection, queue: &Arc<Queue>) {
        let front = Front::from_u8(self.front.load(Ordering::SeqCst));
        let policy = chain_policy(Arc::clone(&self.gate), front, Arc::clone(queue), Arc::clone(client), Arc::clone(upstream));
        let (client, upstream) = (&**client, &**upstream);
        let mut writer = upstream;
        let outcome = Requests::new(client, &mut writer, &self.key, connection, self.limits)
            .with_upgrades(front != Front::Recovery)
            .with_policy(policy)
            .run();
        match outcome {
            Ok(End::Closed) => {
                queue.end_requests();
                upstream.shut(Shutdown::Write);
            }
            // The answer is queued with its close: the response direction
            // delivers it after the earlier responses and then ends both sides.
            Ok(End::Answered) => {}
            Ok(End::Splice) => {
                queue.push(Item::Raw);
                pump(client, upstream);
            }
            Ok(End::Refuse(bytes)) => {
                if queue.push(Item::Refuse(bytes)).is_some() {
                    // The responses have ended already: answer here.
                    let _ = client.write_all_bytes(bytes);
                    client.shut(Shutdown::Write);
                }
                // The server holds an unfinished head: drop its connection.
                upstream.shut(Shutdown::Both);
            }
            Err(Failure::Client(error)) if error.kind() == ErrorKind::ConnectionReset => {
                queue.end_requests();
                upstream.reset();
                client.shut(Shutdown::Both);
            }
            Err(Failure::Client(_) | Failure::Upstream(_)) => {
                queue.end_requests();
                upstream.shut(Shutdown::Both);
                client.shut(Shutdown::Both);
            }
        }
    }
}

/// Copies `from` to `to` until `from` ends.
pub fn pump(from: &(impl Endpoint + ?Sized), to: &(impl Endpoint + ?Sized)) {
    finish(copy(from, to), from, to);
}

/// Writes on whatever `from` delivers, unchanged and as it arrives, until it
/// ends (`Ok`) or a read or write fails. Waits holding no buffer and borrows
/// one (buffers::lease) for each read and its write.
pub fn copy(from: &(impl Endpoint + ?Sized), to: &(impl Endpoint + ?Sized)) -> io::Result<()> {
    loop {
        from.wait_readable()?;
        let mut buffer = buffers::lease();
        let count = loop {
            match from.read_some(&mut buffer) {
                Ok(count) => break count,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        };
        if count == 0 {
            return Ok(());
        }
        to.write_all_bytes(&buffer[..count])?;
    }
}

/// An orderly end becomes a half-close of `to`; a reset becomes a reset of `to`.
pub fn finish(outcome: io::Result<()>, from: &(impl Endpoint + ?Sized), to: &(impl Endpoint + ?Sized)) {
    match outcome {
        Ok(()) => to.shut(Shutdown::Write),
        Err(error) if error.kind() == ErrorKind::ConnectionReset => {
            // The last close of `to` then sends a reset (no FIN first); waking
            // the other direction's reader lets that close happen.
            to.reset();
            to.shut(Shutdown::Read);
            from.shut(Shutdown::Both);
        }
        Err(_) => {
            // The other side cannot take more: stop both directions.
            to.shut(Shutdown::Both);
            from.shut(Shutdown::Both);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(method: &str) -> Info {
        Info {
            method: method.as_bytes().to_vec(),
            target: b"/api/x".to_vec(),
            keep_alive: true,
            expect: Expect::None,
            host: true,
            if_none_match: None,
            if_modified_since: None,
            cache_control: None,
            version: (1, 1),
            refused: false,
        }
    }

    /// Review S1, the proxy side: an edge answer that closes the connection
    /// (here `/robots.txt` with `Connection: close`) ends the request direction
    /// as answered. The upstream is not half-closed then: Node would read that
    /// as the client's end and abort a write still in flight before the answer.
    #[test]
    fn an_answer_that_closes_does_not_half_close_the_upstream() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (client, _) = listener.accept().unwrap();
        let (upstream, server) = UnixStream::pair().unwrap();
        let connection = Connection {
            peer: client.peer_addr().unwrap(),
            local: client.local_addr().unwrap(),
            listen: client.local_addr().unwrap(),
            id: 1,
        };
        let proxy = Proxy::new(PathBuf::new(), b"key".to_vec(), connection.listen, Limits::default());
        proxy.open_as(Front::Main);
        peer.write_all(b"GET /robots.txt HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
        let queue = Arc::new(Queue::default());
        let (client, upstream) = (Arc::new(client), Arc::new(upstream));
        proxy.requests(&client, &upstream, &connection, &queue);
        // `requests` has returned: a half-close would already be readable as the end.
        server.set_nonblocking(true).unwrap();
        let mut buffer = [0u8; 16];
        match (&server).read(&mut buffer) {
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            other => panic!("the upstream saw {other:?}, not an open, silent connection"),
        }
    }

    /// Review S2: once the response direction has ended, a request is not
    /// forwarded (its count is finished: it never reaches the server).
    #[test]
    fn a_request_the_ended_response_direction_hands_back_is_not_forwarded() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Arc::new(TcpStream::connect(listener.local_addr().unwrap()).unwrap());
        let (upstream, _server) = UnixStream::pair().unwrap();
        let upstream = Arc::new(upstream);
        let queue = Arc::new(Queue::default());
        queue.close();
        for front in [Front::None, Front::Main, Front::Recovery] {
            let mut policy = chain_policy(Gate::new(), front, Arc::clone(&queue), Arc::clone(&client), Arc::clone(&upstream));
            for method in ["POST", "GET"] {
                assert_eq!(policy(&info(method)), Verdict::Answered { close: true }, "{method}");
                let refused = Info {
                    refused: true,
                    keep_alive: false,
                    ..info(method)
                };
                assert_eq!(policy(&refused), Verdict::Answered { close: true }, "{method}");
            }
        }
    }
}
