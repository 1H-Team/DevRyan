//! The public listener. Each client connection gets its own upstream
//! connection to the server's private socket (`<dir>/c.sock`), opened when the
//! client connects and closed when it closes. The request direction runs
//! through `request::Requests` (facts header on every head, bodies copied
//! unchanged); the response direction is a plain copy loop: whatever arrives
//! is written on, unchanged, as soon as it arrives. A half-close is passed on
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

use crate::buffers;
use crate::facts::Connection;
use crate::request::{End, Failure, Limits, Requests};
use crate::sys;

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

/// What the response direction must still deliver when the request direction refused.
#[derive(Default)]
struct Answer {
    pending: Option<&'static [u8]>,
    responses_done: bool,
}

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
        })
    }

    /// From now on connections are forwarded instead of reset.
    pub fn open(&self) {
        self.open.store(true, Ordering::SeqCst);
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
                        eprintln!("{}", serde_json::json!({ "event": "connection-thread-failed" }));
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(2)),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => {
                    // Out of descriptors (EMFILE) or similar: the connection waits in
                    // the backlog. Say so, at most once a second.
                    if reported.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
                        eprintln!("{}", serde_json::json!({ "event": "accept-failed", "error": error.to_string() }));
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
        let answer = Arc::new(Mutex::new(Answer::default()));
        let (client_read, upstream_write, proxy, answer_in) = (Arc::clone(&client), Arc::clone(&upstream), Arc::clone(self), Arc::clone(&answer));
        let outbound = thread::Builder::new()
            .name("edge-c2u".into())
            .spawn(move || proxy.requests(&client_read, &upstream_write, &connection, &answer_in));
        responses(&upstream, &client, &answer);
        if let Ok(handle) = outbound {
            let _ = handle.join();
        }
        if let Ok(mut connections) = self.connections.lock() {
            connections.retain(|(other, _, _)| *other != id);
        }
    }

    fn requests(&self, client: &TcpStream, upstream: &UnixStream, connection: &Connection, answer: &Mutex<Answer>) {
        let mut writer = upstream;
        let outcome = Requests::new(client, &mut writer, &self.key, connection, self.limits).run();
        match outcome {
            Ok(End::Closed) => upstream.shut(Shutdown::Write),
            Ok(End::Splice) => pump(client, upstream),
            Ok(End::Refuse(bytes)) => {
                if let Ok(mut answer) = answer.lock() {
                    if answer.responses_done {
                        let _ = client.write_all_bytes(bytes);
                        client.shut(Shutdown::Write);
                    } else {
                        answer.pending = Some(bytes);
                    }
                }
                // The server holds an unfinished head: drop its connection.
                upstream.shut(Shutdown::Both);
            }
            Err(Failure::Client(error)) if error.kind() == ErrorKind::ConnectionReset => {
                upstream.reset();
                client.shut(Shutdown::Both);
            }
            Err(Failure::Client(_) | Failure::Upstream(_)) => {
                upstream.shut(Shutdown::Both);
                client.shut(Shutdown::Both);
            }
        }
    }
}

/// The response direction: a copy loop that, at the upstream's end, first
/// delivers an answer the request direction left pending.
fn responses(from: &UnixStream, to: &TcpStream, answer: &Mutex<Answer>) {
    let outcome = copy(from, to);
    if let Ok(mut answer) = answer.lock() {
        answer.responses_done = true;
        if let Some(bytes) = answer.pending.take() {
            let _ = to.write_all_bytes(bytes);
            to.shut(Shutdown::Both);
            from.shut(Shutdown::Both);
            return;
        }
    }
    finish(outcome, from, to);
}

/// Copies `from` to `to` until `from` ends.
pub fn pump(from: &(impl Endpoint + ?Sized), to: &(impl Endpoint + ?Sized)) {
    finish(copy(from, to), from, to);
}

/// Writes on whatever `from` delivers, unchanged and as it arrives, until it
/// ends (`Ok`) or a read or write fails. Waits holding no buffer and borrows
/// one (buffers::lease) for each read and its write.
fn copy(from: &(impl Endpoint + ?Sized), to: &(impl Endpoint + ?Sized)) -> io::Result<()> {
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
fn finish(outcome: io::Result<()>, from: &(impl Endpoint + ?Sized), to: &(impl Endpoint + ?Sized)) {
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
