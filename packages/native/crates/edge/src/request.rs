//! The request direction of one connection (design 35 §2.3 point 6). The edge
//! reads request heads line by line, forwards each line as it completes, drops
//! client headers named `x-devryan-edge-*`, and adds the facts header as the
//! last line of every head. Bodies are copied as they are; the edge reads
//! their framing (a length or chunked) only to find where the next head
//! starts. Nothing is re-encoded.
//!
//! The edge holds each head until it is complete, so it can still change the
//! target: a request that is neither an upgrade nor CONNECT and whose target
//! starts with the legacy prefix `/api/openchamber` (exactly, or followed by
//! `/` or `?`) is forwarded as `/api/devryan` plus the rest, and signed as
//! that. This is the chain's first layer (formerly `legacy-api-path.js`, in
//! front of Express only, so an upgrade keeps its target).
//!
//! What the edge cannot frame without doubt (a malformed request line or
//! header line, folding, a framing that Node refuses or reads to the close) is
//! never guessed at: from there the connection is copied raw, and no later head
//! on it gets facts, so the server answers a malformed head exactly as it does
//! today and refuses anything after it (no facts, no handler). A head that
//! carries facts still meets the chain's policy before the copy goes raw
//! (`Body::Raw`): Node hands a coding that is not `chunked` to the server's
//! listeners (it reads that body to the close), and the framings Node refuses
//! (`Info::refused`) are decided too, so that no head with facts reaches the
//! server unseen by the admission gate. The edge itself
//! answers only the two cases the server can no longer see: a head over Node's
//! header-size limit (the server's limit is raised by the facts header's size)
//! and a head that stalls past Node's headers timeout.
#![forbid(unsafe_code)]

use std::io::{self, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use crate::buffers;
use crate::facts::{self, Connection};
use crate::sys;

/// Node's answers, byte for byte (`_http_server.js` `socketOnError` defaults).
pub const HEADERS_TOO_LARGE: &[u8] = b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n";
pub const REQUEST_TIMEOUT: &[u8] = b"HTTP/1.1 408 Request Timeout\r\nConnection: close\r\n\r\n";
pub const BAD_REQUEST: &[u8] = b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n";

/// Node's limits for a request head.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// `maxHeaderSize`: the target plus every header name and value (trimmed)
    /// must stay under this many bytes (Node's count, measured on Electron 44's bundled Node and a newer one).
    pub header_bytes: usize,
    /// Node's header count (the same measurement): with `maxHeadersCount` unset (the server's
    /// default) a head with more than 1,000 headers fails as
    /// `HPE_HEADER_OVERFLOW` and gets the same 431 as an oversized one
    /// (older Node lines dropped the extra headers instead).
    pub headers: usize,
    /// `headersTimeout`: a head must be complete this long after its first byte.
    pub head_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            header_bytes: 16 * 1024,
            headers: 1000,
            head_timeout: Duration::from_secs(60),
        }
    }
}

/// The client side the request direction reads from.
pub trait Source {
    fn read_some(&mut self, buffer: &mut [u8]) -> io::Result<usize>;
    /// `Some(d)`: a read waiting longer than `d` fails with `WouldBlock` or `TimedOut`.
    fn set_read_deadline(&mut self, timeout: Option<Duration>) -> io::Result<()>;
    /// Waits, holding no buffer, until a read would not block; `TimedOut`
    /// after `timeout`. A source that never blocks has nothing to wait for.
    fn wait_readable(&mut self, _timeout: Option<Duration>) -> io::Result<()> {
        Ok(())
    }
    /// True when a read would not block now (a source that never blocks always).
    fn readable_now(&mut self) -> bool {
        true
    }
}

impl Source for &TcpStream {
    fn read_some(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        Read::read(self, buffer)
    }
    fn set_read_deadline(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.set_read_timeout(timeout)
    }
    fn wait_readable(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        if sys::wait_readable(self.as_raw_fd(), timeout)? {
            Ok(())
        } else {
            Err(io::Error::from(ErrorKind::TimedOut))
        }
    }
    fn readable_now(&mut self) -> bool {
        sys::wait_readable(self.as_raw_fd(), Some(Duration::ZERO)).unwrap_or(true)
    }
}

/// How the request direction ended.
#[derive(Debug, PartialEq, Eq)]
pub enum End {
    /// The client closed between requests, or mid-message (what it sent is forwarded).
    Closed,
    /// The edge answered and the answer ends the connection: the response
    /// direction delivers it after every earlier response, then closes both
    /// sides. The client has not ended, and the upstream is not ended early.
    Answered,
    /// From here the connection is a byte splice: an upgrade or CONNECT was
    /// forwarded, or something the edge does not frame. Every byte read so far
    /// has been forwarded.
    Splice,
    /// The edge answers the client with these bytes and closes; the upstream
    /// connection must be dropped (it holds an unfinished head).
    Refuse(&'static [u8]),
}

/// Reading from the client or writing to the upstream failed.
#[derive(Debug)]
pub enum Failure {
    Client(io::Error),
    Upstream(io::Error),
}

/// Queued bytes past this are written to the upstream before more are framed.
const READ: usize = 64 * 1024;
/// Chunk extensions longer than this make Node answer 413; the edge stops framing.
const MAX_CHUNK_EXTENSION: usize = 16 * 1024;
const MAX_TRAILER_LINE: usize = 64 * 1024;

/// What the chain needs to know of a framed request head.
#[derive(Debug, Clone)]
pub struct Info {
    pub method: Vec<u8>,
    /// The target as forwarded (after the legacy rewrite).
    pub target: Vec<u8>,
    /// Node's `shouldKeepAlive` for this request.
    pub keep_alive: bool,
    /// What Node does with an `Expect` header before any listener runs.
    pub expect: Expect,
    /// False only for an HTTP/1.1 request with no `Host` header, which Node
    /// answers `400` itself (`requireHostHeader`) before any listener runs.
    pub host: bool,
    /// `If-None-Match`, `If-Modified-Since` and `Cache-Control` as Node gives
    /// them to Express (repeated values joined with `, `, but only the first
    /// `If-Modified-Since`): the robots answer's freshness (front.rs).
    pub if_none_match: Option<Vec<u8>>,
    pub if_modified_since: Option<Vec<u8>>,
    pub cache_control: Option<Vec<u8>>,
    /// The HTTP version (major, minor). Node hands only 0.9, 1.0, 1.1 and 2.0
    /// to its listeners and refuses the rest with `400` (Node 26.13 and
    /// Electron 44's Node 24.22, measured). (A request line with no version,
    /// which Node reads as 0.9, is never framed: it reaches the server raw,
    /// with no facts, and the server refuses it.)
    pub version: (u8, u8),
    /// Node refuses this framing with its own `400` before any listener runs
    /// (a length beside a coding, two lengths, a length Node cannot read, a
    /// coding list with `chunked` repeated or not last; measured as above).
    pub refused: bool,
}

impl Info {
    /// Node hands a request of this version to its listeners.
    pub fn version_heard(&self) -> bool {
        matches!(self.version, (0, 9) | (1, 0) | (1, 1) | (2, 0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    None,
    /// HTTP/1.1 with `100-continue`: Node writes `100 Continue`, then runs the chain.
    Continue,
    /// HTTP/1.1 with any other expectation: Node answers `417` itself; the chain never runs.
    Other,
}

/// The chain's decision for a framed request.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Forward,
    /// The edge answered it (the answer is queued by the policy): the head and
    /// body are not forwarded; `close` ends the connection after the body.
    Answered {
        close: bool,
    },
}

pub type Policy<'a> = Box<dyn FnMut(&Info) -> Verdict + Send + 'a>;

pub struct Requests<'a, S: Source, W: Write> {
    client: S,
    upstream: W,
    key: &'a [u8],
    connection: &'a Connection,
    limits: Limits,
    /// Client bytes read and not yet forwarded; released while the connection is idle.
    buffer: Vec<u8>,
    at: usize,
    out: Vec<u8>,
    seq: u64,
    deadline_set: bool,
    /// While a head is read: where it starts in `out`. Bytes from there are
    /// held (not flushed) until the head is complete.
    hold: Option<usize>,
    /// While true, body bytes are read and dropped (a request the edge answered).
    discard: bool,
    /// The server has `upgrade` listeners (the main entry): an upgrade is
    /// theirs, not the chain's, and the connection is spliced after its head.
    /// Without them (the recovery entry) Node hands it to Express like any request.
    upgrades: bool,
    policy: Policy<'a>,
}

enum Body {
    None,
    Fixed(u64),
    Chunked,
    /// Not framed by the edge: after the head (and the policy's decision) the
    /// connection is copied raw. Node reads such a body to the close, or refuses it.
    Raw,
}

enum Head {
    /// The client closed before the first byte of a head.
    Closed,
    Framed(Body, Info),
    Splice,
    Refuse(&'static [u8]),
}

fn is_tchar(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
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

fn has_token(value: &[u8], token: &[u8]) -> bool {
    value.split(|&byte| byte == b',').any(|part| trim(part).eq_ignore_ascii_case(token))
}

/// Node's `continueExpression`: `/(?:^|\W)100-continue(?:$|\W)/i`.
fn expects_continue(value: &[u8]) -> bool {
    let word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let needle = b"100-continue";
    value.windows(needle.len()).enumerate().any(|(at, window)| {
        window.eq_ignore_ascii_case(needle) && (at == 0 || !word(value[at - 1])) && value.get(at + needle.len()).is_none_or(|&byte| !word(byte))
    })
}

/// DevRyan's REST prefix and the legacy alias the edge maps onto it.
pub const API_PREFIX: &[u8] = b"/api/devryan";
pub const LEGACY_API_PREFIX: &[u8] = b"/api/openchamber";

/// The canonical form of a legacy target (`/api/openchamber`, exactly or
/// followed by `/` or `?`, becomes `/api/devryan` plus the rest); `None` for
/// any other target, which is forwarded unchanged.
pub fn canonical_target(target: &[u8]) -> Option<Vec<u8>> {
    let rest = target.strip_prefix(LEGACY_API_PREFIX)?;
    if !matches!(rest.first(), None | Some(b'/' | b'?')) {
        return None;
    }
    let mut canonical = Vec::with_capacity(API_PREFIX.len() + rest.len());
    canonical.extend_from_slice(API_PREFIX);
    canonical.extend_from_slice(rest);
    Some(canonical)
}

/// `METHOD SP+ TARGET SP+ HTTP/d.d`, as llhttp reads it; `None` when it is not one.
fn request_line(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let space = line.iter().position(|&byte| byte == b' ')?;
    let (method, rest) = line.split_at(space);
    if method.is_empty() || !method.iter().all(|&byte| byte.is_ascii_uppercase() || byte == b'-' || byte == b'_') {
        return None;
    }
    let rest = &rest[rest.iter().position(|&byte| byte != b' ')?..];
    let end = rest.iter().position(|&byte| byte == b' ')?;
    let (target, rest) = rest.split_at(end);
    if target.is_empty() || target.iter().any(|&byte| byte < 0x21 || byte == 0x7f) {
        return None;
    }
    let version = &rest[rest.iter().position(|&byte| byte != b' ')?..];
    match version {
        [b'H', b'T', b'T', b'P', b'/', major, b'.', minor] if major.is_ascii_digit() && minor.is_ascii_digit() => Some((method, target)),
        _ => None,
    }
}

impl<'a, S: Source, W: Write> Requests<'a, S, W> {
    pub fn new(client: S, upstream: W, key: &'a [u8], connection: &'a Connection, limits: Limits) -> Self {
        Self {
            client,
            upstream,
            key,
            connection,
            limits,
            buffer: Vec::new(),
            at: 0,
            out: Vec::new(),
            seq: 0,
            deadline_set: false,
            hold: None,
            discard: false,
            upgrades: true,
            policy: Box::new(|_| Verdict::Forward),
        }
    }

    /// Decides each framed request before it is forwarded.
    pub fn with_policy(mut self, policy: Policy<'a>) -> Self {
        self.policy = policy;
        self
    }

    /// Whether the server has `upgrade` listeners (by default it has).
    pub fn with_upgrades(mut self, upgrades: bool) -> Self {
        self.upgrades = upgrades;
        self
    }

    /// The upstream writer, for the caller's shutdown.
    pub fn upstream(&self) -> &W {
        &self.upstream
    }

    /// Bytes the client sent after the point `run` returned `Splice`: they
    /// must be forwarded before any further raw copy. (`run` forwards them
    /// itself; this is empty unless a write failed.)
    pub fn flush(&mut self) -> Result<(), Failure> {
        if self.discard {
            self.out.clear();
            return Ok(());
        }
        let ready = self.hold.unwrap_or(self.out.len());
        if ready > 0 {
            self.upstream.write_all(&self.out[..ready]).map_err(Failure::Upstream)?;
            self.out.drain(..ready);
            if self.hold.is_some() {
                self.hold = Some(0);
            }
        }
        Ok(())
    }

    /// Reads more client bytes; forwards everything queued first, so the
    /// upstream never waits for bytes the edge already has. `Ok(0)` at end of stream.
    fn fill(&mut self, head_started: Option<Instant>) -> Result<usize, Failure> {
        self.flush()?;
        if self.at > 0 {
            self.buffer.drain(..self.at);
            self.at = 0;
        }
        let mut wait = None;
        match head_started {
            Some(started) => {
                let left = self.limits.head_timeout.saturating_sub(started.elapsed());
                if left.is_zero() {
                    return Err(Failure::Client(io::Error::from(ErrorKind::TimedOut)));
                }
                self.client.set_read_deadline(Some(left)).map_err(Failure::Client)?;
                self.deadline_set = true;
                wait = Some(left);
            }
            None if self.deadline_set => {
                self.client.set_read_deadline(None).map_err(Failure::Client)?;
                self.deadline_set = false;
            }
            None => {}
        }
        // Nothing held and nothing to read: an idle connection keeps no buffer.
        if self.buffer.is_empty() && !self.client.readable_now() {
            self.buffer = Vec::new();
            self.out = Vec::new();
        }
        self.client.wait_readable(wait).map_err(Failure::Client)?;
        let mut scratch = buffers::lease();
        loop {
            match self.client.read_some(&mut scratch) {
                Ok(count) => {
                    self.buffer.extend_from_slice(&scratch[..count]);
                    return Ok(count);
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(Failure::Client(error)),
            }
        }
    }

    /// Queues every unread byte for the upstream: the rest is copied raw.
    fn rest_raw(&mut self) {
        self.out.extend_from_slice(&self.buffer[self.at..]);
        self.at = self.buffer.len();
    }

    /// Forwards requests until the client closes, the connection becomes a
    /// splice, or the edge must answer. Returns with everything read forwarded.
    pub fn run(&mut self) -> Result<End, Failure> {
        loop {
            let head = self.head();
            // Whatever the head became, nothing of it is held any longer.
            let mark = self.hold.take();
            let head = match head {
                Ok(head) => head,
                Err(Failure::Client(error)) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Ok(End::Refuse(REQUEST_TIMEOUT));
                }
                Err(failure) => return Err(failure),
            };
            match head {
                Head::Closed => {
                    self.flush()?;
                    return Ok(End::Closed);
                }
                Head::Splice => {
                    self.rest_raw();
                    self.flush()?;
                    return Ok(End::Splice);
                }
                Head::Refuse(bytes) => return Ok(End::Refuse(bytes)),
                Head::Framed(body, info) => {
                    let verdict = (self.policy)(&info);
                    if let Verdict::Answered { close } = verdict {
                        // Neither the head nor the body reaches the server.
                        self.out.truncate(mark.unwrap_or(0));
                        self.flush()?;
                        if matches!(body, Body::Raw) {
                            // A body the edge does not frame is not read: the answer ends the connection.
                            return Ok(End::Answered);
                        }
                        self.discard = true;
                        let ended = self.body(body);
                        self.flush()?;
                        self.discard = false;
                        if let Some(end) = ended? {
                            return Ok(end);
                        }
                        if close {
                            // The client has not ended: the answer is queued with its
                            // close, after the responses before it (review S1).
                            return Ok(End::Answered);
                        }
                        continue;
                    }
                    if let Some(end) = self.body(body)? {
                        self.flush()?;
                        return Ok(end);
                    }
                }
            }
        }
    }

    /// One complete line at `self.at` (its length up to and including LF),
    /// reading as needed. `Ok(None)` at end of stream (the partial line stays unread).
    fn line(&mut self, started: &mut Option<Instant>, cap: usize) -> Result<Option<usize>, Failure> {
        let mut searched = 0;
        loop {
            if let Some(found) = self.buffer[self.at + searched..].iter().position(|&byte| byte == b'\n') {
                return Ok(Some(searched + found + 1));
            }
            searched = self.buffer.len() - self.at;
            if searched > cap {
                return Ok(Some(usize::MAX));
            }
            if started.is_none() && searched > 0 {
                *started = Some(Instant::now());
            }
            if self.fill(*started)? == 0 {
                return Ok(None);
            }
            if started.is_none() {
                *started = Some(Instant::now());
            }
        }
    }

    fn head(&mut self) -> Result<Head, Failure> {
        let mut started: Option<Instant> = None;
        // A line longer than this would overflow the limit once complete.
        let cap = self.limits.header_bytes + 8 * 1024;
        // The request line, after any empty lines llhttp skips.
        let request_line_parts = loop {
            let Some(length) = self.line(&mut started, cap)? else {
                if self.at == self.buffer.len() && started.is_none() {
                    return Ok(Head::Closed);
                }
                return Ok(Head::Splice);
            };
            if length == usize::MAX {
                return Ok(Head::Refuse(HEADERS_TOO_LARGE));
            }
            let line = &self.buffer[self.at..self.at + length];
            if line == b"\r\n" {
                self.out.extend_from_slice(line);
                self.at += length;
                continue;
            }
            let Some(body) = line.strip_suffix(b"\r\n") else { return Ok(Head::Splice) };
            let Some((method, target)) = request_line(body) else {
                return Ok(Head::Splice);
            };
            let target_at = target.as_ptr() as usize - line.as_ptr() as usize;
            // `HTTP/d.d` ends the line (request_line checked it).
            let version = (body[body.len() - 3], body[body.len() - 1]);
            let parts = (method.to_vec(), target.to_vec(), target_at, version);
            self.hold = Some(self.out.len());
            self.out.extend_from_slice(line);
            self.at += length;
            break parts;
        };
        let (method, mut target, target_at, version) = request_line_parts;
        let mut size = target.len();
        let mut count = 0usize;
        let (mut lengths, mut length_value, mut codings, mut chunked_count, mut has_coding) = (0usize, Vec::new(), Vec::new(), 0usize, false);
        let (mut connection_upgrade, mut upgrade) = (false, false);
        let (mut connection_close, mut connection_keep_alive) = (false, false);
        let mut expect: Option<Vec<u8>> = None;
        let mut host = false;
        let mut if_none_match: Option<Vec<u8>> = None;
        let mut if_modified_since: Option<Vec<u8>> = None;
        let mut cache_control: Option<Vec<u8>> = None;
        let join = |into: &mut Option<Vec<u8>>, value: &[u8]| match into {
            None => *into = Some(value.to_vec()),
            Some(joined) => {
                joined.extend_from_slice(b", ");
                joined.extend_from_slice(value);
            }
        };
        loop {
            let Some(length) = self.line(&mut started, cap)? else {
                return Ok(Head::Splice);
            };
            if length == usize::MAX {
                return Ok(Head::Refuse(HEADERS_TOO_LARGE));
            }
            let line = &self.buffer[self.at..self.at + length];
            if line == b"\r\n" {
                break;
            }
            let Some(body) = line.strip_suffix(b"\r\n") else { return Ok(Head::Splice) };
            if matches!(body.first(), Some(b' ' | b'\t')) {
                return Ok(Head::Splice);
            }
            let Some(colon) = body.iter().position(|&byte| byte == b':') else {
                return Ok(Head::Splice);
            };
            let (name, value) = (&body[..colon], &body[colon + 1..]);
            if name.is_empty() || !name.iter().all(|&byte| is_tchar(byte)) {
                return Ok(Head::Splice);
            }
            if value.iter().any(|&byte| (byte < 0x20 && byte != b'\t') || byte == 0x7f) {
                return Ok(Head::Splice);
            }
            let value = trim(value);
            size += name.len() + value.len();
            if size >= self.limits.header_bytes {
                return Ok(Head::Refuse(HEADERS_TOO_LARGE));
            }
            count += 1;
            if count > self.limits.headers {
                return Ok(Head::Refuse(HEADERS_TOO_LARGE));
            }
            if name.eq_ignore_ascii_case(b"content-length") {
                lengths += 1;
                length_value = value.to_vec();
            } else if name.eq_ignore_ascii_case(b"transfer-encoding") {
                has_coding = true;
                for coding in value.split(|&byte| byte == b',') {
                    let coding = trim(coding);
                    if coding.eq_ignore_ascii_case(b"chunked") {
                        chunked_count += 1;
                    }
                    codings.push(coding.to_ascii_lowercase());
                }
            } else if name.eq_ignore_ascii_case(b"connection") {
                connection_upgrade |= has_token(value, b"upgrade");
                connection_close |= has_token(value, b"close");
                connection_keep_alive |= has_token(value, b"keep-alive");
            } else if name.eq_ignore_ascii_case(b"upgrade") {
                upgrade = true;
            } else if name.eq_ignore_ascii_case(b"expect") {
                // Node joins repeated values with ", ".
                let joined = expect.get_or_insert_with(Vec::new);
                if !joined.is_empty() {
                    joined.extend_from_slice(b", ");
                }
                joined.extend_from_slice(value);
            } else if name.eq_ignore_ascii_case(b"host") {
                host = true;
            } else if name.eq_ignore_ascii_case(b"if-none-match") {
                join(&mut if_none_match, value);
            } else if name.eq_ignore_ascii_case(b"cache-control") {
                join(&mut cache_control, value);
            } else if name.eq_ignore_ascii_case(b"if-modified-since") {
                if_modified_since.get_or_insert_with(|| value.to_vec());
            }
            let forwarded = !(name.len() >= facts::PREFIX.len() && name[..facts::PREFIX.len()].eq_ignore_ascii_case(facts::PREFIX));
            if forwarded {
                let line = &self.buffer[self.at..self.at + length];
                self.out.extend_from_slice(line);
            }
            self.at += length;
        }
        let splice = method == b"CONNECT" || (self.upgrades && connection_upgrade && upgrade);
        if !splice && let Some(canonical) = canonical_target(&target) {
            let at = self.hold.unwrap_or(0) + target_at;
            self.out.splice(at..at + target.len(), canonical.iter().copied());
            target = canonical;
        }
        // The empty line is still unread; the facts header goes before it.
        self.seq += 1;
        let line = facts::header_line(self.key, self.connection, self.seq, &method, &target);
        self.out.extend_from_slice(&line);
        self.out.extend_from_slice(b"\r\n");
        self.at += 2;
        if self.deadline_set {
            self.client.set_read_deadline(None).map_err(Failure::Client)?;
            self.deadline_set = false;
        }
        if splice {
            return Ok(Head::Splice);
        }
        let http11 = version.0 == b'1' && version.1 >= b'1';
        let info = Info {
            method,
            target,
            // Node: HTTP/1.1 and later keep the connection unless it says close; HTTP/1.0 only if it says keep-alive.
            keep_alive: if version.0 > b'1' || http11 {
                !connection_close
            } else {
                connection_keep_alive && !connection_close
            },
            expect: match expect {
                Some(_) if !(version.0 == b'1' && version.1 == b'1') => Expect::None,
                Some(value) if expects_continue(&value) => Expect::Continue,
                Some(_) => Expect::Other,
                None => Expect::None,
            },
            host: host || version != (b'1', b'1'),
            if_none_match,
            if_modified_since,
            cache_control,
            version: (version.0 - b'0', version.1 - b'0'),
            refused: false,
        };
        let refused = |info: Info| {
            Ok(Head::Framed(
                Body::Raw,
                Info {
                    refused: true,
                    keep_alive: false,
                    ..info
                },
            ))
        };
        if has_coding {
            // Node refuses a length beside a coding, an empty coding, and
            // `chunked` repeated or not last; a list without `chunked` reaches
            // the listeners and its body is read to the close.
            let last_chunked = codings.last().is_some_and(|coding| coding == b"chunked");
            if lengths == 0 && chunked_count == 1 && last_chunked {
                return Ok(Head::Framed(Body::Chunked, info));
            }
            if lengths == 0 && chunked_count == 0 && !codings.iter().any(Vec::is_empty) {
                // Read to the close: an answer to it cannot keep the connection.
                return Ok(Head::Framed(Body::Raw, Info { keep_alive: false, ..info }));
            }
            return refused(info);
        }
        match lengths {
            0 => Ok(Head::Framed(Body::None, info)),
            // Node reads any run of digits up to 2^64 - 1, leading zeros included.
            1 if !length_value.is_empty() && length_value.iter().all(u8::is_ascii_digit) => {
                match length_value
                    .iter()
                    .try_fold(0u64, |acc, digit| acc.checked_mul(10)?.checked_add(u64::from(digit - b'0')))
                {
                    Some(0) => Ok(Head::Framed(Body::None, info)),
                    Some(value) => Ok(Head::Framed(Body::Fixed(value), info)),
                    None => refused(info),
                }
            }
            _ => refused(info),
        }
    }

    /// Copies one body. `Ok(None)` when the message ended and the next head follows.
    fn body(&mut self, body: Body) -> Result<Option<End>, Failure> {
        match body {
            Body::None => Ok(None),
            Body::Fixed(mut left) => {
                while left > 0 {
                    if self.at == self.buffer.len() && self.fill(None)? == 0 {
                        return Ok(Some(End::Closed));
                    }
                    let take = (left.min((self.buffer.len() - self.at) as u64)) as usize;
                    self.out.extend_from_slice(&self.buffer[self.at..self.at + take]);
                    self.at += take;
                    left -= take as u64;
                    if self.out.len() >= READ {
                        self.flush()?;
                    }
                }
                Ok(None)
            }
            Body::Chunked => self.chunked(),
            Body::Raw => Ok(Some(self.splice()?)),
        }
    }

    fn chunked(&mut self) -> Result<Option<End>, Failure> {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum State {
            Size,
            Extension,
            SizeLf,
            Data(u64),
            DataCr,
            DataLf,
            TrailerLine,
            TrailerLf,
        }
        let (mut state, mut size, mut digits, mut extension, mut trailer, mut trailer_empty) = (State::Size, 0u64, 0usize, 0usize, 0usize, true);
        loop {
            if self.at == self.buffer.len() {
                if self.out.len() >= READ {
                    self.flush()?;
                }
                if self.fill(None)? == 0 {
                    return Ok(Some(End::Closed));
                }
            }
            let byte = self.buffer[self.at];
            let end_size = |size: u64, digits: usize| -> Option<State> {
                match (digits, size) {
                    (0, _) => None,
                    (_, 0) => Some(State::TrailerLine),
                    (_, size) => Some(State::Data(size)),
                }
            };
            let next = match state {
                State::Size => match byte {
                    b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F' => {
                        digits += 1;
                        if digits > 16 {
                            return Ok(Some(self.splice()?));
                        }
                        size = size * 16 + u64::from((byte as char).to_digit(16).unwrap_or(0));
                        Some(State::Size)
                    }
                    b';' => Some(State::Extension),
                    b'\r' => Some(State::SizeLf),
                    b'\n' => end_size(size, digits),
                    _ => None,
                },
                State::Extension => {
                    extension += 1;
                    match byte {
                        _ if extension > MAX_CHUNK_EXTENSION => None,
                        b'\r' => Some(State::SizeLf),
                        b'\n' => end_size(size, digits),
                        _ => Some(State::Extension),
                    }
                }
                State::SizeLf => (byte == b'\n').then(|| end_size(size, digits)).flatten(),
                State::Data(left) => {
                    let take = left.min((self.buffer.len() - self.at) as u64) as usize;
                    self.out.extend_from_slice(&self.buffer[self.at..self.at + take]);
                    self.at += take;
                    state = if left == take as u64 {
                        State::DataCr
                    } else {
                        State::Data(left - take as u64)
                    };
                    continue;
                }
                State::DataCr => (byte == b'\r').then_some(State::DataLf),
                State::DataLf => (byte == b'\n').then_some(State::Size),
                State::TrailerLine => match byte {
                    b'\r' => Some(State::TrailerLf),
                    b'\n' => None,
                    _ => {
                        trailer += 1;
                        trailer_empty = false;
                        (trailer <= MAX_TRAILER_LINE).then_some(State::TrailerLine)
                    }
                },
                State::TrailerLf => (byte == b'\n').then_some(State::TrailerLine),
            };
            let Some(next) = next else { return Ok(Some(self.splice()?)) };
            self.out.push(byte);
            self.at += 1;
            if matches!(state, State::Size | State::Extension | State::SizeLf) && next != state && !matches!(next, State::Extension | State::SizeLf) {
                size = 0;
                digits = 0;
                extension = 0;
            }
            if state == State::TrailerLf {
                if trailer_empty {
                    return Ok(None);
                }
                trailer = 0;
                trailer_empty = true;
            }
            state = next;
        }
    }

    fn splice(&mut self) -> Result<End, Failure> {
        // What the edge cannot frame reaches the server, even in a body it answered.
        self.discard = false;
        self.rest_raw();
        self.flush()?;
        Ok(End::Splice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// A client that delivers `pieces` one read at a time.
    struct Script(VecDeque<Vec<u8>>);

    impl Source for &mut Script {
        fn read_some(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let Some(mut piece) = self.0.pop_front() else { return Ok(0) };
            let take = piece.len().min(buffer.len());
            buffer[..take].copy_from_slice(&piece[..take]);
            if take < piece.len() {
                self.0.push_front(piece.split_off(take));
            }
            Ok(take)
        }
        fn set_read_deadline(&mut self, _: Option<Duration>) -> io::Result<()> {
            Ok(())
        }
    }

    const KEY: &[u8] = &[9; 32];

    fn connection() -> Connection {
        Connection {
            peer: "127.0.0.1:50000".parse().unwrap(),
            local: "127.0.0.1:3000".parse().unwrap(),
            listen: "127.0.0.1:3000".parse().unwrap(),
            id: 1,
        }
    }

    /// Runs `pieces` through, one byte per read and in one read; both must agree.
    fn run(pieces: &[&[u8]]) -> (Vec<u8>, End) {
        let connection = connection();
        let whole: Vec<u8> = pieces.concat();
        let mut results = Vec::new();
        for script in [vec![whole.clone()], whole.iter().map(|&byte| vec![byte]).collect::<Vec<_>>()] {
            let mut upstream = Vec::new();
            let mut client = Script(script.into());
            let end = {
                let mut requests = Requests::new(&mut client, &mut upstream, KEY, &connection, Limits::default());
                requests.run().unwrap()
            };
            match end {
                // The caller copies the rest raw.
                End::Splice => upstream.extend(client.0.drain(..).flatten()),
                // The caller drops the upstream connection: what it got does not matter.
                End::Refuse(_) => upstream.clear(),
                End::Closed | End::Answered => {}
            }
            results.push((upstream, end));
        }
        let second = results.pop().unwrap();
        let first = results.pop().unwrap();
        assert_eq!(first.0, second.0, "one read and one byte per read differ");
        assert_eq!(first.1, second.1);
        first
    }

    fn facts(seq: u64, method: &str, target: &str) -> String {
        String::from_utf8(facts::header_line(KEY, &connection(), seq, method.as_bytes(), target.as_bytes())).unwrap()
    }

    #[test]
    fn facts_go_last_in_each_head_and_bodies_pass_unchanged() {
        let input = b"\r\nPOST /a HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\nhelloGET /b?q=1 HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n3;e=1\r\nabc\r\n0\r\nT: 1\r\n\r\n";
        let (upstream, end) = run(&[input]);
        let expected = format!(
            "\r\nPOST /a HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n{}\r\nhelloGET /b?q=1 HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n{}\r\n3;e=1\r\nabc\r\n0\r\nT: 1\r\n\r\n",
            facts(1, "POST", "/a"),
            facts(2, "GET", "/b?q=1")
        );
        assert_eq!(String::from_utf8(upstream).unwrap(), expected);
        assert_eq!(end, End::Closed);
    }

    #[test]
    fn client_facts_headers_are_dropped_in_any_case() {
        let (upstream, _) =
            run(&[b"GET / HTTP/1.1\r\nX-DevRyan-Edge-Facts: 1.forged.x\r\nx-devryan-edge-other: y\r\nX-DEVRYAN-EDGE-FACTS: z\r\nHost: x\r\n\r\n"]);
        assert_eq!(
            String::from_utf8(upstream).unwrap(),
            format!("GET / HTTP/1.1\r\nHost: x\r\n{}\r\n", facts(1, "GET", "/"))
        );
    }

    #[test]
    fn upgrades_and_connect_become_a_splice_after_the_head() {
        let (upstream, end) = run(&[b"GET /ws HTTP/1.1\r\nConnection: keep-alive, Upgrade\r\nUpgrade: websocket\r\n\r\n\x81\x02hiGET /x HTTP/1.1\r\n\r\n"]);
        assert_eq!(end, End::Splice);
        let text = String::from_utf8_lossy(&upstream).into_owned();
        assert!(text.ends_with("\r\n\r\n\u{81}\u{2}hiGET /x HTTP/1.1\r\n\r\n") || upstream.ends_with(b"\r\n\r\n\x81\x02hiGET /x HTTP/1.1\r\n\r\n"));
        assert_eq!(upstream.windows(20).filter(|w| w.starts_with(b"X-DevRyan-Edge-Facts")).count(), 1);
        let (_, end) = run(&[b"CONNECT a:443 HTTP/1.1\r\nHost: a:443\r\n\r\n"]);
        assert_eq!(end, End::Splice);
        // An Upgrade header without the Connection token is an ordinary request (llhttp).
        let (_, end) = run(&[b"GET /ws HTTP/1.1\r\nUpgrade: websocket\r\n\r\n"]);
        assert_eq!(end, End::Closed);
    }

    #[test]
    fn what_node_refuses_or_reads_to_the_close_is_copied_raw_without_facts_after_it() {
        for input in [
            &b"GET /a HTTP/1.1\r\nHost: x\r\nX-Folded: one\r\n  two\r\n\r\nGET /b HTTP/1.1\r\n\r\n"[..],
            b"GET /a HTTP/1.1\nHost: x\n\n",
            b"get /a HTTP/1.1\r\n\r\n",
            b"GET /a HTTP/1.1\r\nHost : x\r\n\r\n",
            b"GET /a HTTP/1.1\r\nX: a\x01b\r\n\r\n",
            b"GET /a HTTP/1.1\r\nnocolon\r\n\r\n",
        ] {
            let (upstream, end) = run(&[input]);
            assert_eq!(end, End::Splice, "{}", String::from_utf8_lossy(input));
            assert!(
                !upstream.windows(20).any(|w| w == b"X-DevRyan-Edge-Facts"),
                "{}",
                String::from_utf8_lossy(input)
            );
            assert_eq!(upstream, input, "raw from the first byte");
        }
        // Framings Node refuses after the head: facts on that head, raw after it.
        for input in [
            &b"POST /c HTTP/1.1\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\nGET /hidden HTTP/1.1\r\n\r\n"[..],
            b"POST /d HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\naGET /hidden HTTP/1.1\r\n\r\n",
            b"POST /d HTTP/1.1\r\nContent-Length: +1\r\n\r\naGET /hidden HTTP/1.1\r\n\r\n",
            b"POST /d HTTP/1.1\r\nTransfer-Encoding: chunked, chunked\r\n\r\n0\r\n\r\nGET /hidden HTTP/1.1\r\n\r\n",
            b"POST /d HTTP/1.1\r\nTransfer-Encoding: gzip\r\n\r\nGET /hidden HTTP/1.1\r\n\r\n",
        ] {
            let (upstream, end) = run(&[input]);
            assert_eq!(end, End::Splice);
            assert_eq!(
                upstream.windows(20).filter(|w| w == b"X-DevRyan-Edge-Facts").count(),
                1,
                "{}",
                String::from_utf8_lossy(input)
            );
            assert!(upstream.ends_with(b"GET /hidden HTTP/1.1\r\n\r\n"));
        }
    }

    #[test]
    fn heads_over_nodes_limit_are_answered_431() {
        let head = |value: usize| format!("GET / HTTP/1.1\r\nHost: x\r\nX-A: {}\r\n\r\n", "a".repeat(value));
        // Node: the target, names and trimmed values together under 16384 bytes.
        // "/" + "Host" + "x" + "X-A" = 9 bytes.
        let (_, end) = run(&[head(16384 - 9 - 1).as_bytes()]);
        assert_eq!(end, End::Closed);
        let (_, end) = run(&[head(16384 - 9).as_bytes()]);
        assert_eq!(end, End::Refuse(HEADERS_TOO_LARGE));
        // A line that never ends is refused once it could no longer fit.
        let endless = format!("GET / HTTP/1.1\r\nX-A: {}", "a".repeat(40_000));
        let (_, end) = run(&[endless.as_bytes()]);
        assert_eq!(end, End::Refuse(HEADERS_TOO_LARGE));
    }

    #[test]
    fn more_headers_than_node_takes_are_answered_431() {
        let head = |count: usize| {
            let mut input = b"GET / HTTP/1.1\r\n".to_vec();
            for at in 0..count {
                input.extend(format!("h{at}: v\r\n").as_bytes());
            }
            input.extend(b"\r\n");
            input
        };
        let (upstream, end) = run(&[&head(1000)]);
        assert!(String::from_utf8(upstream).unwrap().contains("h999: v\r\nX-DevRyan-Edge-Facts"));
        assert_eq!(end, End::Closed);
        let (_, end) = run(&[&head(1001)]);
        assert_eq!(end, End::Refuse(HEADERS_TOO_LARGE));
    }

    #[test]
    fn legacy_targets_are_forwarded_and_signed_as_canonical() {
        // The cases of legacy-api-path.js's own test and its recorded port (packages/native/ported/web-server/legacy-api-path-rs).
        for (target, expected) in [
            ("/api/openchamber/tunnel/status?x=1", "/api/devryan/tunnel/status?x=1"),
            ("/api/openchamber?x=1", "/api/devryan?x=1"),
            ("/api/openchamber", "/api/devryan"),
            ("/api/openchamber//", "/api/devryan//"),
            ("/api/openchamberx/a", "/api/openchamberx/a"),
            ("/api/devryan/a", "/api/devryan/a"),
            ("/api/session", "/api/session"),
            ("/API/openchamber", "/API/openchamber"),
            ("http://x/api/openchamber/a", "http://x/api/openchamber/a"),
        ] {
            let input = format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\nPOST {target} HTTP/1.1\r\nContent-Length: 2\r\n\r\nhi");
            let (upstream, end) = run(&[input.as_bytes()]);
            assert_eq!(end, End::Closed);
            assert_eq!(
                String::from_utf8(upstream).unwrap(),
                format!(
                    "GET {expected} HTTP/1.1\r\nHost: x\r\n{}\r\nPOST {expected} HTTP/1.1\r\nContent-Length: 2\r\n{}\r\nhi",
                    facts(1, "GET", expected),
                    facts(2, "POST", expected)
                ),
                "{target}"
            );
        }
    }

    #[test]
    fn upgrades_and_connect_keep_a_legacy_target() {
        // Express never sees an upgrade, so the rewrite never applied to one.
        let input = b"GET /api/openchamber/ws HTTP/1.1\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";
        let (upstream, end) = run(&[input]);
        assert_eq!(end, End::Splice);
        assert!(upstream.starts_with(b"GET /api/openchamber/ws HTTP/1.1\r\n"));
        let line = facts(1, "GET", "/api/openchamber/ws");
        assert!(String::from_utf8(upstream).unwrap().contains(&line));
        // A request line split across reads is held, then rewritten whole.
        let (upstream, _) = run(&[b"GET /api/open", b"chamber/a HTTP/1.1\r\n", b"Host: x\r\n\r\n"]);
        assert!(upstream.starts_with(b"GET /api/devryan/a HTTP/1.1\r\nHost: x\r\n"));
    }

    #[test]
    fn a_client_closing_mid_head_forwards_what_it_sent() {
        let (upstream, end) = run(&[b"GET / HTTP/1.1\r\nHost: x\r\nX-Partial: ab"]);
        assert_eq!(upstream, b"GET / HTTP/1.1\r\nHost: x\r\nX-Partial: ab");
        assert_eq!(end, End::Splice);
        let (upstream, end) = run(&[b"POST / HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc"]);
        assert!(upstream.ends_with(b"\r\n\r\nabc"));
        assert_eq!(end, End::Closed);
    }
    /// What the chain's policy sees of one request: `None` when the head never
    /// reaches it (copied raw with no facts: the server refuses it for that).
    fn decided(input: &[u8], upgrades: bool) -> Option<(bool, bool)> {
        let connection = connection();
        let mut upstream = Vec::new();
        let mut client = Script(vec![input.to_vec()].into());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = std::sync::Arc::clone(&seen);
        let policy: Policy<'_> = Box::new(move |info: &Info| {
            record.lock().unwrap().push((info.refused, info.version_heard()));
            Verdict::Forward
        });
        let _ = Requests::new(&mut client, &mut upstream, KEY, &connection, Limits::default())
            .with_upgrades(upgrades)
            .with_policy(policy)
            .run();
        let seen = seen.lock().unwrap();
        assert!(seen.len() <= 1);
        seen.first().copied()
    }

    /// Review M1, pinned: which heads Node hands to its listeners, measured on
    /// Node 26.13 and on Electron 44's Node 24.22 (the same answer in both,
    /// with and without an `upgrade` listener; probe script in the X4c report),
    /// and what the edge does with each. Every head Node hands on meets the
    /// policy as a request Node accepts; every head that carries facts and
    /// that Node refuses meets it marked refused; the rest never meet it and
    /// reach the server raw, with no facts, so the server refuses them.
    #[test]
    fn every_head_node_hands_to_its_listeners_meets_the_policy() {
        const H: &str = "Host: x\r\n";
        // Node: request listener.
        let accepted = [
            format!("POST /x HTTP/1.1\r\n{H}Transfer-Encoding: gzip\r\n\r\nabc"),
            format!("POST /x HTTP/1.1\r\n{H}Transfer-Encoding: identity\r\n\r\nabc"),
            format!("POST /x HTTP/1.1\r\n{H}Transfer-Encoding: gzip, chunked\r\n\r\n0\r\n\r\n"),
            "POST /x HTTP/1.0\r\nTransfer-Encoding: gzip\r\n\r\nabc".to_owned(),
            format!("GET /x HTTP/1.1\r\n{H}Transfer-Encoding: gzip\r\n\r\n"),
            format!("DELETE /x HTTP/1.1\r\n{H}Transfer-Encoding: gzip\r\n\r\n"),
            format!("POST /x HTTP/1.1\r\n{H}Transfer-Encoding: chunked \r\n\r\n0\r\n\r\n"),
            format!("POST /x HTTP/1.1\r\n{H}Transfer-Encoding: chunked;q=1\r\n\r\n0\r\n\r\n"),
            format!("POST /x HTTP/1.1\r\n{H}Content-Length: 1000000000000000000\r\n\r\n"),
            format!("POST /x HTTP/1.1\r\n{H}Content-Length: 18446744073709551615\r\n\r\n"),
            format!("POST /x HTTP/1.1\r\n{H}Content-Length: 0000000000000000000003\r\n\r\nabc"),
            format!("GET /x HTTP/1.1\r\n{H}Foo: a\tb\r\n\r\n"),
            format!("GET /x HTTP/1.1\r\n{H}Foo: a\u{ff}b\r\n\r\n"),
            format!("GET  /x HTTP/1.1\r\n{H}\r\n"),
            format!("GET /x HTTP/2.0\r\n{H}\r\n"),
            format!("GET /x HTTP/0.9\r\n{H}\r\n"),
            format!("QUERY /x HTTP/1.1\r\n{H}Content-Length: 0\r\n\r\n"),
        ];
        for input in &accepted {
            // (`\u{ff}` is written as UTF-8: two bytes over 0x7f, as Node takes them.)
            assert_eq!(decided(input.as_bytes(), true), Some((false, true)), "{input:?}");
        }
        // Node: refused with its own 400, after a head the edge signs.
        let refused = [
            format!("POST /x HTTP/1.1\r\n{H}Transfer-Encoding: chunked, gzip\r\n\r\nabc"),
            format!("POST /x HTTP/1.1\r\n{H}Transfer-Encoding: chunked\r\nTransfer-Encoding: gzip\r\n\r\nabc"),
            format!("POST /x HTTP/1.1\r\n{H}Transfer-Encoding: chunked, chunked\r\n\r\n0\r\n\r\n"),
            format!("POST /x HTTP/1.1\r\n{H}Transfer-Encoding: x, chunked, y\r\n\r\nabc"),
            format!("POST /x HTTP/1.1\r\n{H}Transfer-Encoding: \r\n\r\n"),
            format!("POST /x HTTP/1.1\r\n{H}Transfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\n0\r\n\r\n"),
            format!("POST /x HTTP/1.1\r\n{H}Transfer-Encoding: gzip\r\nContent-Length: 3\r\n\r\nabc"),
            format!("POST /x HTTP/1.1\r\n{H}Content-Length: 3\r\nContent-Length: 3\r\n\r\nabc"),
            format!("POST /x HTTP/1.1\r\n{H}Content-Length: 3, 3\r\n\r\nabc"),
            format!("POST /x HTTP/1.1\r\n{H}Content-Length: abc\r\n\r\n"),
            format!("POST /x HTTP/1.1\r\n{H}Content-Length: -1\r\n\r\n"),
            format!("POST /x HTTP/1.1\r\n{H}Content-Length: \r\n\r\n"),
            format!("POST /x HTTP/1.1\r\n{H}Content-Length: +3\r\n\r\nabc"),
            format!("POST /x HTTP/1.1\r\n{H}Content-Length: 18446744073709551616\r\n\r\n"),
        ];
        for input in &refused {
            assert_eq!(decided(input.as_bytes(), true), Some((true, true)), "{input}");
        }
        // Node: refused with its own 400; a version Node does not hand on meets the policy as not heard.
        assert_eq!(decided(format!("GET /x HTTP/1.2\r\n{H}\r\n").as_bytes(), true), Some((false, false)));
        // Node: refused with its own 400; the edge copies them raw from their first byte, with no facts.
        let raw = [
            format!("GET /x HTTP/1.1\n{H}\r\n"),
            "GET /x HTTP/1.1\r\nHost: x\n\r\n".to_owned(),
            "GET /x HTTP/1.1\r\nHost: x\rFoo: y\r\n\r\n".to_owned(),
            format!("GET /x HTTP/1.1\r\n{H}Foo: a\r\n b\r\n\r\n"),
            format!("GET /x HTTP/1.1\r\n{H}Foo\r\n\r\n"),
            format!("GET /x HTTP/1.1\r\n{H}: y\r\n\r\n"),
            format!("GET /x HTTP/1.1\r\n{H}Fo o: y\r\n\r\n"),
            format!("GET /x HTTP/1.1\r\n{H}Foo : y\r\n\r\n"),
            format!("GET /x HTTP/1.1\r\n{H}Fo@o: y\r\n\r\n"),
            format!("GET /x HTTP/1.1\r\n{H}Foo: a\u{1}b\r\n\r\n"),
            format!("GET /x HTTP/1.1\r\n{H}Foo: a\u{7f}b\r\n\r\n"),
            format!("GET /x HTTP/1.1\r\n{H}Foo: a\u{0}b\r\n\r\n"),
            format!("get /x HTTP/1.1\r\n{H}\r\n"),
            format!("GET\t/x HTTP/1.1\r\n{H}\r\n"),
            format!("GET /x\u{1}y HTTP/1.1\r\n{H}\r\n"),
            format!("GET /x HTTP/1.1 \r\n{H}\r\n"),
            format!("GET /x \r\n{H}\r\n"),
            format!("POST /x HTTP/1.1\r\n{H}"),
            // Node reads these as HTTP/0.9 and hands them on; the edge cannot
            // sign them, so the server refuses them (no facts): never unseen.
            format!("GET /x\r\n{H}\r\n"),
            format!("DELETE /x\r\n{H}\r\n"),
        ];
        for input in &raw {
            let (upstream, end) = run(&[input.as_bytes()]);
            assert!(!upstream.windows(20).any(|w| w == b"X-DevRyan-Edge-Facts"), "{input:?}");
            assert_eq!(end, End::Splice, "{input:?}");
            assert_eq!(decided(input.as_bytes(), true), None, "{input:?}");
        }
        // Upgrades go to the server's upgrade listeners when it has them (the
        // main entry), never to Express; without them they are requests.
        let upgrade = format!("POST /x HTTP/1.1\r\n{H}Connection: Upgrade\r\nUpgrade: foo\r\nContent-Length: 0\r\n\r\n");
        assert_eq!(decided(upgrade.as_bytes(), true), None);
        assert_eq!(decided(upgrade.as_bytes(), false), Some((false, true)));
    }
    /// Review S1: an answer that closes the connection ends the request
    /// direction as answered, not as the client's end: the caller neither
    /// marks the client ended nor half-closes the upstream, so the responses
    /// before the answer are delivered and their writes settle.
    #[test]
    fn an_answer_that_closes_ends_as_answered_not_as_the_clients_end() {
        let connection = connection();
        for input in [
            &b"GET /a HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\nGET /b HTTP/1.1\r\nHost: x\r\n\r\n"[..],
            b"POST /a HTTP/1.0\r\nContent-Length: 3\r\n\r\nabc",
            b"POST /a HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: gzip\r\n\r\nabc",
        ] {
            let mut upstream = Vec::new();
            let mut client = Script(vec![input.to_vec()].into());
            let policy: Policy<'_> = Box::new(|info: &Info| Verdict::Answered { close: !info.keep_alive });
            let end = Requests::new(&mut client, &mut upstream, KEY, &connection, Limits::default())
                .with_policy(policy)
                .run()
                .unwrap();
            assert_eq!(end, End::Answered, "{}", String::from_utf8_lossy(input));
            assert!(upstream.is_empty(), "nothing reaches the server");
        }
    }
}
