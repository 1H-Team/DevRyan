//! The response direction of one connection (package X4c). The request
//! direction queues, in order, what each request it read becomes: a request
//! forwarded to the server (whose response is framed here: its head, then a
//! length, chunked or close-delimited body, interim responses passed on before
//! the final one), an answer the edge gives itself (the admission gate's
//! `503`), a raw splice (an upgrade, CONNECT, or a head the edge does not
//! frame), the edge's refusal (`431`, `408`), or the end of the requests. The
//! responses are written to the client in that order, each as soon as its
//! bytes arrive, unchanged but for the front headers a final head gets
//! (front.rs). A counted write (gate.rs) finishes when the last
//! byte of its response was written to the client; if the connection ends
//! first, its ticket is dropped unfinished, which is the `close` of a cut write.
//!
//! What the edge cannot frame (a status line or head it does not read, a head
//! over `MAX_HEAD` bytes, a malformed chunk) is never guessed at: from there
//! the rest is copied raw, as before this package.
#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::net::Shutdown;
use std::sync::Mutex;

use crate::buffers;
use crate::front::{self, Decorate};
use crate::gate::Ticket;
use crate::proxy::Endpoint;

/// A response head longer than this is copied raw.
pub const MAX_HEAD: usize = 256 * 1024;

/// What one request became, in the order the requests were read.
#[derive(Debug)]
pub enum Item {
    /// Forwarded: frame one response (no body for a HEAD request); its final
    /// head gets the front headers of `decorate` (front.rs).
    Forward {
        head_request: bool,
        ticket: Option<Ticket>,
        decorate: Option<Decorate>,
        /// Node refuses this request's framing before any listener
        /// (`request::Info::refused`): its ticket finishes only on Node's own
        /// refusal; any other answer means a listener ran, and it is cut.
        refused: bool,
    },
    /// The edge's own answer; `close` ends the connection after it.
    Local { bytes: Vec<u8>, close: bool },
    /// From here the upstream is copied raw (an upgrade, CONNECT, an unframed head).
    Raw,
    /// The edge refuses the connection with these bytes (the upstream was dropped).
    Refuse(&'static [u8]),
    /// The client sent no more requests (or failed): copy what remains, then end.
    End,
}

#[derive(Default)]
struct Queued {
    items: VecDeque<Item>,
    /// The response direction has ended: nothing more is delivered.
    closed: bool,
    /// The response direction has nothing to deliver and waits on the
    /// upstream: an answer that needs no upstream bytes is written by the
    /// request direction itself, under the lock, so the order holds.
    idle: bool,
}

/// The queue between the two directions.
#[derive(Default)]
pub struct Queue {
    queued: Mutex<Queued>,
    /// The client ended its side. Node (`httpAllowHalfOpen` false) aborts
    /// every request still unanswered on that connection, so a write whose
    /// response is not yet written whole is cut, not finished.
    client_ended: std::sync::atomic::AtomicBool,
}

impl Queue {
    fn lock(&self) -> std::sync::MutexGuard<'_, Queued> {
        self.queued.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Queues `item`. Hands it back once the response direction has ended
    /// (a forwarded request then never reached the server). An edge answer
    /// (`Local`) while the response direction is idle is written here, to
    /// `client`, in order; a `close` answer then ends the connection.
    pub fn push(&self, item: Item) -> Option<Item> {
        self.push_to(item, None::<(&std::net::TcpStream, &std::os::unix::net::UnixStream)>)
    }

    /// `push`, delivering an idle-time answer to `ends` (client, upstream).
    pub fn push_to<C: Endpoint + ?Sized, U: Endpoint + ?Sized>(&self, item: Item, ends: Option<(&C, &U)>) -> Option<Item> {
        let mut queued = self.lock();
        if queued.closed {
            return Some(item);
        }
        if let (Item::Local { bytes, close }, true, Some((client, upstream))) = (&item, queued.idle && queued.items.is_empty(), ends) {
            if client.write_all_bytes(bytes).is_err() || *close {
                // Half-close, as the queued path does: a body still arriving
                // is left unread rather than answered with a reset (review m2).
                client.shut(Shutdown::Write);
                upstream.shut(Shutdown::Both);
            }
            return None;
        }
        queued.items.push_back(item);
        None
    }

    /// The client sent its last byte (or failed): queues `End`.
    pub fn end_requests(&self) {
        self.client_ended.store(true, std::sync::atomic::Ordering::SeqCst);
        self.push(Item::End);
    }

    /// A forwarded write whose response was written whole: finished, unless the client had ended first.
    fn settle(&self, ticket: Option<Ticket>) {
        if let Some(ticket) = ticket
            && !self.client_ended.load(std::sync::atomic::Ordering::SeqCst)
        {
            ticket.finish();
        }
    }

    /// The next item, or `None` (and idle) when there is none.
    fn next(&self) -> Option<Item> {
        let mut queued = self.lock();
        let item = queued.items.pop_front();
        queued.idle = item.is_none();
        item
    }

    /// Ends the response direction; a refusal already queued is returned.
    pub(crate) fn close(&self) -> Option<&'static [u8]> {
        let mut queued = self.lock();
        queued.closed = true;
        let items = std::mem::take(&mut queued.items);
        drop(queued);
        // Dropping the rest drops their tickets: those writes were cut.
        items
            .into_iter()
            .find_map(|item| if let Item::Refuse(bytes) = item { Some(bytes) } else { None })
    }
}

/// How one response ended.
enum Framed {
    /// Written whole; the upstream may carry the next one.
    Complete,
    /// Written whole, and it ended with the upstream's close.
    CompleteAtClose,
    /// The upstream ended before the response did.
    Ended,
    /// Not framed: the caller copies the rest raw.
    Raw,
    /// Node's own error answer (`front::is_node_error_head`) came instead of
    /// a response, written on; the caller copies the rest raw. Node refused
    /// the request before any listener, or aborted the one in flight.
    NodeError,
}

struct Reader<'a, F: Endpoint + ?Sized, T: Endpoint + ?Sized> {
    from: &'a F,
    to: &'a T,
    /// Upstream bytes read and not yet written: the start of what comes next.
    carry: Vec<u8>,
    /// A response head not yet written: it goes out with the body bytes
    /// already read, in one write (`pass`), as a raw copy would send them.
    pending: Vec<u8>,
}

/// The most body bytes a held head is written together with.
const COALESCE: usize = 64 * 1024;

impl<F: Endpoint + ?Sized, T: Endpoint + ?Sized> Reader<'_, F, T> {
    /// Reads more upstream bytes into `carry`; `Ok(0)` at its end.
    fn fill(&mut self) -> io::Result<usize> {
        self.from.wait_readable()?;
        let mut buffer = buffers::lease();
        loop {
            match self.from.read_some(&mut buffer) {
                Ok(count) => {
                    self.carry.extend_from_slice(&buffer[..count]);
                    return Ok(count);
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// Writes a held head and the first `count` carried bytes on (one write
    /// when the head is held and they are few).
    fn pass(&mut self, count: usize) -> io::Result<()> {
        if !self.pending.is_empty() {
            if count <= COALESCE {
                self.pending.extend_from_slice(&self.carry[..count]);
                let written = self.to.write_all_bytes(&self.pending);
                self.pending.clear();
                written?;
                self.carry.drain(..count);
                return Ok(());
            }
            let written = self.to.write_all_bytes(&self.pending);
            self.pending.clear();
            written?;
        }
        if count > 0 {
            self.to.write_all_bytes(&self.carry[..count])?;
            self.carry.drain(..count);
        }
        Ok(())
    }

    /// Writes every carried byte on, then copies the upstream to its end.
    fn raw(&mut self) -> io::Result<()> {
        self.pass(self.carry.len())?;
        self.carry = Vec::new();
        crate::proxy::copy(self.from, self.to)
    }

    fn response(&mut self, head_request: bool, decorate: Option<Decorate>) -> io::Result<Framed> {
        loop {
            // The head: through its empty line.
            let end = loop {
                if let Some(at) = self.carry.windows(4).position(|window| window == b"\r\n\r\n") {
                    break at + 4;
                }
                // Bytes that cannot start a response head are not waited on.
                let seen = self.carry.len().min(5);
                if self.carry[..seen] != b"HTTP/"[..seen] {
                    return Ok(Framed::Raw);
                }
                if self.carry.len() > MAX_HEAD {
                    return Ok(Framed::Raw);
                }
                if self.fill()? == 0 {
                    return Ok(if self.carry.is_empty() { Framed::Ended } else { Framed::Raw });
                }
            };
            let Some(head) = parse_head(&self.carry[..end]) else { return Ok(Framed::Raw) };
            if head.status == 101 {
                self.pass(end)?;
                return Ok(Framed::Raw);
            }
            if (100..200).contains(&head.status) {
                self.pass(end)?;
                continue;
            }
            if front::is_node_error_head(&self.carry[..end]) {
                self.pass(end)?;
                return Ok(Framed::NodeError);
            }
            // The head is held: the first `pass` below writes it with the body
            // bytes already read, before the edge waits on the upstream again.
            match decorate.and_then(|decorate| front::decorate(&self.carry[..end], decorate)) {
                Some(decorated) => self.pending = decorated,
                None => self.pending.extend_from_slice(&self.carry[..end]),
            }
            self.carry.drain(..end);
            let body = if head_request || head.status == 204 || head.status == 304 {
                Body::None
            } else {
                head.body
            };
            return match body {
                Body::None => {
                    self.pass(0)?;
                    Ok(Framed::Complete)
                }
                Body::Fixed(length) => self.fixed(length),
                Body::Chunked => self.chunked(),
                Body::Close => {
                    self.pass(self.carry.len())?;
                    self.carry = Vec::new();
                    crate::proxy::copy(self.from, self.to)?;
                    Ok(Framed::CompleteAtClose)
                }
            };
        }
    }

    fn fixed(&mut self, mut left: u64) -> io::Result<Framed> {
        loop {
            let take = left.min(self.carry.len() as u64) as usize;
            self.pass(take)?;
            left -= take as u64;
            if left == 0 {
                return Ok(Framed::Complete);
            }
            if self.fill()? == 0 {
                return Ok(Framed::Ended);
            }
        }
    }

    fn chunked(&mut self) -> io::Result<Framed> {
        let mut scan = Chunks::default();
        loop {
            match scan.feed(&self.carry) {
                Scanned::Done(used) => {
                    self.pass(used)?;
                    return Ok(Framed::Complete);
                }
                Scanned::More(used) => self.pass(used)?,
                Scanned::Malformed => return Ok(Framed::Raw),
            }
            if self.fill()? == 0 {
                return Ok(Framed::Ended);
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Body {
    None,
    Fixed(u64),
    Chunked,
    Close,
}

#[derive(Debug)]
struct ResponseHead {
    status: u16,
    body: Body,
}

/// The status and body framing of a response head (CRLF lines, as Node writes them).
fn parse_head(head: &[u8]) -> Option<ResponseHead> {
    // Every line, the status line included, ends with CRLF; the empty line ends the head.
    let mut lines = head.strip_suffix(b"\r\n")?.split(|&byte| byte == b'\n').filter(|line| !line.is_empty());
    let status_line = lines.next()?.strip_suffix(b"\r")?;
    let rest = status_line.strip_prefix(b"HTTP/1.")?;
    let (minor, rest) = rest.split_first()?;
    let code = rest.strip_prefix(b" ")?.get(..3)?;
    if !minor.is_ascii_digit() || !code.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let status = code.iter().fold(0u16, |acc, digit| acc * 10 + u16::from(digit - b'0'));
    let (mut length, mut chunked, mut coded) = (None, false, false);
    for line in lines {
        let line = line.strip_suffix(b"\r")?;
        let colon = line.iter().position(|&byte| byte == b':')?;
        let (name, value) = (&line[..colon], trim(&line[colon + 1..]));
        if name.eq_ignore_ascii_case(b"content-length") {
            if length.is_some() || value.is_empty() || value.len() > 18 || !value.iter().all(u8::is_ascii_digit) {
                return None;
            }
            length = Some(value.iter().fold(0u64, |acc, digit| acc * 10 + u64::from(digit - b'0')));
        } else if name.eq_ignore_ascii_case(b"transfer-encoding") {
            coded = true;
            chunked = value
                .rsplit(|&byte| byte == b',')
                .next()
                .is_some_and(|last| trim(last).eq_ignore_ascii_case(b"chunked"));
        }
    }
    let body = match (coded, chunked, length) {
        (true, true, _) => Body::Chunked,
        (true, false, _) => Body::Close,
        (false, _, Some(0)) => Body::None,
        (false, _, Some(length)) => Body::Fixed(length),
        (false, _, None) => Body::Close,
    };
    Some(ResponseHead { status, body })
}

fn trim(mut value: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] = value {
        value = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = value {
        value = rest;
    }
    value
}

/// A chunked body's framing, fed the carried bytes from the body's start
/// position on each call (it remembers how far it got).
#[derive(Default)]
struct Chunks {
    state: ChunkState,
}

#[derive(Default, Clone, Copy)]
enum ChunkState {
    #[default]
    Size,
    SizeDigits(u64),
    Extension(u64),
    SizeLf(u64),
    Data(u64),
    DataCr,
    DataLf,
    /// A trailer line; `true` while it is still empty.
    Trailer(bool),
    TrailerLf(bool),
}

enum Scanned {
    /// The body ended after this many bytes.
    Done(usize),
    /// This many bytes belong to the body; more are needed.
    More(usize),
    Malformed,
}

impl Chunks {
    fn feed(&mut self, bytes: &[u8]) -> Scanned {
        use ChunkState::*;
        let mut at = 0;
        while at < bytes.len() {
            let byte = bytes[at];
            self.state = match self.state {
                Size | SizeDigits(_) => {
                    let size = if let SizeDigits(size) = self.state { size } else { 0 };
                    match (byte as char).to_digit(16) {
                        Some(digit) if size >> 59 == 0 => SizeDigits(size * 16 + u64::from(digit)),
                        Some(_) => return Scanned::Malformed,
                        None if matches!(self.state, Size) => return Scanned::Malformed,
                        None => match byte {
                            b';' | b' ' | b'\t' => Extension(size),
                            b'\r' => SizeLf(size),
                            _ => return Scanned::Malformed,
                        },
                    }
                }
                Extension(size) => match byte {
                    b'\r' => SizeLf(size),
                    b'\n' => return Scanned::Malformed,
                    _ => Extension(size),
                },
                SizeLf(size) => match byte {
                    b'\n' if size == 0 => Trailer(true),
                    b'\n' => Data(size),
                    _ => return Scanned::Malformed,
                },
                Data(left) => {
                    let take = left.min((bytes.len() - at) as u64);
                    at += take as usize;
                    self.state = if take == left { DataCr } else { Data(left - take) };
                    continue;
                }
                DataCr if byte == b'\r' => DataLf,
                DataLf if byte == b'\n' => Size,
                DataCr | DataLf => return Scanned::Malformed,
                Trailer(empty) => match byte {
                    b'\r' => TrailerLf(empty),
                    b'\n' => return Scanned::Malformed,
                    _ => Trailer(false),
                },
                TrailerLf(empty) => match byte {
                    b'\n' if empty => return Scanned::Done(at + 1),
                    b'\n' => Trailer(true),
                    _ => return Scanned::Malformed,
                },
            };
            at += 1;
        }
        Scanned::More(at)
    }
}

/// The response direction: delivers each queued item's response in order.
pub fn responses<F: Endpoint + ?Sized, T: Endpoint + ?Sized>(from: &F, to: &T, queue: &Queue) {
    let mut reader = Reader {
        from,
        to,
        carry: Vec::new(),
        pending: Vec::new(),
    };
    let outcome: io::Result<()> = loop {
        let item = match queue.next() {
            Some(item) => item,
            None => {
                // Nothing expected: wait on the upstream, holding no buffer. A
                // forwarded request is queued before its head is written, so its
                // response always finds its item here.
                if let Err(error) = from.wait_readable() {
                    break Err(error);
                }
                match queue.next() {
                    Some(item) => item,
                    // The server's close (an idle keep-alive timeout), or bytes nobody asked for: copied raw.
                    None => break reader.raw(),
                }
            }
        };
        match item {
            Item::Forward {
                head_request,
                ticket,
                decorate,
                refused,
            } => match reader.response(head_request, decorate) {
                // A request Node should have refused got another answer: a
                // listener ran it, so its write is cut (the ticket drops).
                Ok(Framed::Complete | Framed::CompleteAtClose) if refused => {
                    drop(ticket);
                    break reader.raw();
                }
                Ok(Framed::NodeError) => {
                    if refused && let Some(ticket) = ticket {
                        // Refused before any listener: it never ran.
                        ticket.finish();
                    }
                    // Otherwise Node aborted a request it had handed on: cut.
                    break reader.raw();
                }
                Ok(Framed::Complete) => {
                    queue.settle(ticket);
                    if reader.carry.is_empty() {
                        // Between responses a connection holds no buffer.
                        reader.carry = Vec::new();
                        reader.pending = Vec::new();
                    }
                }
                Ok(Framed::CompleteAtClose) => {
                    queue.settle(ticket);
                    break Ok(());
                }
                Ok(Framed::Ended) => break Ok(()),
                Ok(Framed::Raw) => break reader.raw(),
                Err(error) => break Err(error),
            },
            Item::Local { bytes, close } => {
                if let Err(error) = to.write_all_bytes(&bytes) {
                    break Err(error);
                }
                if close {
                    from.shut(Shutdown::Both);
                    break Ok(());
                }
            }
            Item::Raw | Item::End => break reader.raw(),
            Item::Refuse(bytes) => {
                let _ = to.write_all_bytes(bytes);
                to.shut(Shutdown::Both);
                from.shut(Shutdown::Both);
                queue.close();
                return;
            }
        }
    };
    if let Some(bytes) = queue.close() {
        let _ = to.write_all_bytes(bytes);
        to.shut(Shutdown::Both);
        from.shut(Shutdown::Both);
        return;
    }
    crate::proxy::finish(outcome, from, to);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heads_give_node_framing() {
        let framing = |head: &str| parse_head(head.as_bytes()).map(|head| (head.status, head.body));
        assert_eq!(framing("HTTP/1.1 200 OK\r\nContent-Length: 12\r\n\r\n"), Some((200, Body::Fixed(12))));
        assert_eq!(framing("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n"), Some((200, Body::None)));
        assert_eq!(framing("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"), Some((200, Body::Chunked)));
        assert_eq!(
            framing("HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n"),
            Some((200, Body::Chunked))
        );
        assert_eq!(framing("HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n"), Some((200, Body::Close)));
        assert_eq!(framing("HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n"), Some((400, Body::Close)));
        assert_eq!(framing("HTTP/1.1 100 Continue\r\n\r\n"), Some((100, Body::Close)));
        assert_eq!(framing("HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n"), None);
        assert_eq!(framing("HTTP/2 200\r\n\r\n"), None);
    }

    #[test]
    fn chunked_bodies_end_after_their_trailers() {
        let body = b"5;x=1\r\nhello\r\n10\r\n0123456789abcdef\r\n0\r\nT: 1\r\n\r\nNEXT";
        let end = body.len() - 4;
        // Whole, and fed one byte more each time (the carried bytes grow from the body's start).
        let Scanned::Done(used) = Chunks::default().feed(body) else { panic!() };
        assert_eq!(used, end);
        let mut scan = Chunks::default();
        let mut consumed = 0;
        for upto in 1..=body.len() {
            match scan.feed(&body[consumed..upto]) {
                Scanned::Done(used) => {
                    assert_eq!(consumed + used, end);
                    return;
                }
                Scanned::More(used) => consumed += used,
                Scanned::Malformed => panic!("malformed at {upto}"),
            }
        }
        panic!("never ended");
    }

    #[test]
    fn malformed_chunks_are_not_guessed_at() {
        for body in [&b"x\r\n"[..], b"5\nhello\r\n", b"1\r\nab\r\n", b"0\r\nT\n"] {
            assert!(matches!(Chunks::default().feed(body), Scanned::Malformed), "{}", String::from_utf8_lossy(body));
        }
    }
    /// Upstream reads in the given pieces; `waits` counts how often the reader waited for more.
    struct Pieces(Mutex<(VecDeque<Vec<u8>>, usize)>);
    impl Endpoint for Pieces {
        fn wait_readable(&self) -> io::Result<()> {
            self.0.lock().unwrap().1 += 1;
            Ok(())
        }
        fn read_some(&self, buffer: &mut [u8]) -> io::Result<usize> {
            let piece = self.0.lock().unwrap().0.pop_front().unwrap_or_default();
            buffer[..piece.len()].copy_from_slice(&piece);
            Ok(piece.len())
        }
        fn write_all_bytes(&self, _: &[u8]) -> io::Result<()> {
            Ok(())
        }
        fn shut(&self, _: Shutdown) {}
        fn reset(&self) {}
    }
    /// Records each write; `waits_before` is the upstream's wait count at each write.
    struct Writes<'a>(Mutex<Vec<(Vec<u8>, usize)>>, &'a Pieces);
    impl Endpoint for Writes<'_> {
        fn wait_readable(&self) -> io::Result<()> {
            Ok(())
        }
        fn read_some(&self, _: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
        fn write_all_bytes(&self, bytes: &[u8]) -> io::Result<()> {
            let waits = self.1.0.lock().unwrap().1;
            self.0.lock().unwrap().push((bytes.to_vec(), waits));
            Ok(())
        }
        fn shut(&self, _: Shutdown) {}
        fn reset(&self) {}
    }

    /// Records how it was shut.
    struct Shuts(Mutex<Vec<Shutdown>>);
    impl Endpoint for Shuts {
        fn wait_readable(&self) -> io::Result<()> {
            Ok(())
        }
        fn read_some(&self, _: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
        fn write_all_bytes(&self, _: &[u8]) -> io::Result<()> {
            Ok(())
        }
        fn shut(&self, how: Shutdown) {
            self.0.lock().unwrap().push(how);
        }
        fn reset(&self) {}
    }

    /// Review m2: a close answer written while the response direction is idle
    /// half-closes the client, as the queued path does, so a request body still
    /// arriving is left unread instead of turning the answer into a reset.
    #[test]
    fn an_idle_time_close_answer_half_closes_the_client() {
        let queue = Queue::default();
        assert!(queue.next().is_none(), "the response direction is idle");
        let (client, upstream) = (Shuts(Mutex::new(Vec::new())), Shuts(Mutex::new(Vec::new())));
        let item = Item::Local {
            bytes: b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n".to_vec(),
            close: true,
        };
        assert!(queue.push_to(item, Some((&client, &upstream))).is_none());
        assert_eq!(*client.0.lock().unwrap(), vec![Shutdown::Write]);
        assert_eq!(*upstream.0.lock().unwrap(), vec![Shutdown::Both]);
    }

    #[test]
    fn a_head_goes_out_with_the_body_already_read_and_never_waits_for_more() {
        let head = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n";
        let decorated = front::decorate(head, Decorate::Main { no_store: false }).unwrap();
        for (decorate, expected_head) in [(None, head.to_vec()), (Some(Decorate::Main { no_store: false }), decorated)] {
            // Head and body in one read: one write, the same bytes.
            let from = Pieces(Mutex::new(([[&head[..], b"hello"].concat()].into(), 0)));
            let to = Writes(Mutex::new(Vec::new()), &from);
            let mut reader = Reader {
                from: &from,
                to: &to,
                carry: Vec::new(),
                pending: Vec::new(),
            };
            assert!(matches!(reader.response(false, decorate).unwrap(), Framed::Complete));
            let writes = to.0.lock().unwrap().clone();
            assert_eq!(
                writes.iter().map(|(bytes, _)| bytes.clone()).collect::<Vec<_>>(),
                vec![[&expected_head[..], b"hello"].concat()]
            );
            // The body comes later: the head is written before the reader waits for it.
            let from = Pieces(Mutex::new(([head.to_vec(), b"hel".to_vec(), b"lo".to_vec()].into(), 0)));
            let to = Writes(Mutex::new(Vec::new()), &from);
            let mut reader = Reader {
                from: &from,
                to: &to,
                carry: Vec::new(),
                pending: Vec::new(),
            };
            assert!(matches!(reader.response(false, decorate).unwrap(), Framed::Complete));
            let writes = to.0.lock().unwrap().clone();
            assert_eq!(writes, vec![(expected_head.clone(), 1), (b"hel".to_vec(), 2), (b"lo".to_vec(), 3)]);
            // A HEAD response (no body) is written at once too.
            let from = Pieces(Mutex::new(([[&head[..], b"HTTP/1.1"].concat()].into(), 0)));
            let to = Writes(Mutex::new(Vec::new()), &from);
            let mut reader = Reader {
                from: &from,
                to: &to,
                carry: Vec::new(),
                pending: Vec::new(),
            };
            assert!(matches!(reader.response(true, decorate).unwrap(), Framed::Complete));
            assert_eq!(to.0.lock().unwrap().clone(), vec![(expected_head.clone(), 1)]);
            assert_eq!(reader.carry, b"HTTP/1.1");
        }
    }
}
