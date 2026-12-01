//! One HTTP/1.1 request to a harness stub, as `fetch` makes it for the plans path: a fresh connection, the
//! caller's headers, the body with its length, and the answer read to its end (by its length, its chunks or the
//! close) within one deadline (`AbortSignal.timeout`, which covers the body too). Only `http://host:port` bases
//! (the harness hands out no other). The transport headers `fetch` adds (`user-agent`, `accept-language`,
//! `sec-fetch-mode`, `accept-encoding`) are not sent: the harness's rule `scripted` leaves them out of the
//! comparison, and nothing here decompresses.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// An answer: its status and its body bytes (up to `limit`; `over` when the body went past it, as the client's
/// bounded reader stops).
#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
    pub over: bool,
}

/// Why no answer came.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// The deadline passed (`AbortSignal.timeout`: a `TimeoutError`).
    Timeout,
    /// The connection failed or the answer was not HTTP (`fetch failed`: a `TypeError`).
    Transport,
}

fn host_port(base: &str) -> Option<(String, String)> {
    let rest = base.strip_prefix("http://")?;
    let authority = rest.split('/').next()?;
    if authority.is_empty() {
        return None;
    }
    Some((authority.to_owned(), rest[authority.len()..].trim_end_matches('/').to_owned()))
}

/// Sends `method target` to `base` with `headers` (name, value) and `body`, and reads the answer.
pub fn request(
    base: &str,
    method: &str,
    target: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout: Duration,
    limit: Option<usize>,
) -> Result<Reply, Failure> {
    let deadline = Instant::now() + timeout;
    let (authority, prefix) = host_port(base).ok_or(Failure::Transport)?;
    let address = authority.to_socket_addrs().map_err(|_| Failure::Transport)?.next().ok_or(Failure::Transport)?;
    let left = || deadline.saturating_duration_since(Instant::now());
    if left().is_zero() {
        return Err(Failure::Timeout);
    }
    let mut stream = TcpStream::connect_timeout(&address, left()).map_err(|error| {
        if error.kind() == std::io::ErrorKind::TimedOut {
            Failure::Timeout
        } else {
            Failure::Transport
        }
    })?;
    let _ = stream.set_nodelay(true);
    let mut head = format!("{method} {prefix}{target} HTTP/1.1\r\nhost: {authority}\r\nconnection: close\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        head.push_str(&format!("content-length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    let mut out = head.into_bytes();
    if let Some(body) = body {
        out.extend_from_slice(body);
    }
    let _ = stream.set_write_timeout(Some(left().max(Duration::from_millis(1))));
    stream.write_all(&out).map_err(|_| Failure::Transport)?;
    read_reply(&mut stream, deadline, limit)
}

fn read_more(stream: &mut TcpStream, buffer: &mut Vec<u8>, deadline: Instant) -> Result<bool, Failure> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(Failure::Timeout);
    }
    let _ = stream.set_read_timeout(Some(left));
    let mut chunk = [0u8; 64 * 1024];
    match stream.read(&mut chunk) {
        Ok(0) => Ok(false),
        Ok(count) => {
            buffer.extend_from_slice(&chunk[..count]);
            Ok(true)
        }
        Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Err(Failure::Timeout),
        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => Ok(true),
        Err(_) => Err(Failure::Transport),
    }
}

enum Framing {
    Length(usize),
    Chunked,
    Close,
}

fn read_reply(stream: &mut TcpStream, deadline: Instant, limit: Option<usize>) -> Result<Reply, Failure> {
    let mut buffer = Vec::new();
    loop {
        let mut headers = [httparse::EMPTY_HEADER; 128];
        let mut response = httparse::Response::new(&mut headers);
        match response.parse(&buffer) {
            Ok(httparse::Status::Complete(length)) => {
                let status = response.code.ok_or(Failure::Transport)?;
                let mut framing = Framing::Close;
                for header in response.headers.iter() {
                    let value = String::from_utf8_lossy(header.value).trim().to_ascii_lowercase();
                    if header.name.eq_ignore_ascii_case("transfer-encoding") && value.ends_with("chunked") {
                        framing = Framing::Chunked;
                    } else if header.name.eq_ignore_ascii_case("content-length") && !matches!(framing, Framing::Chunked) {
                        framing = Framing::Length(value.parse().map_err(|_| Failure::Transport)?);
                    }
                }
                if (100..200).contains(&status) {
                    buffer.drain(..length);
                    continue;
                }
                let rest = buffer.split_off(length);
                let no_body = status == 204 || status == 304;
                return read_body(stream, rest, if no_body { Framing::Length(0) } else { framing }, deadline, status, limit);
            }
            Ok(httparse::Status::Partial) => {
                if !read_more(stream, &mut buffer, deadline)? {
                    return Err(Failure::Transport);
                }
            }
            Err(_) => return Err(Failure::Transport),
        }
    }
}

fn read_body(stream: &mut TcpStream, mut raw: Vec<u8>, framing: Framing, deadline: Instant, status: u16, limit: Option<usize>) -> Result<Reply, Failure> {
    let over = |body: &[u8]| limit.is_some_and(|limit| body.len() > limit);
    match framing {
        Framing::Length(length) => {
            while raw.len() < length {
                if over(&raw) {
                    return Ok(Reply {
                        status,
                        body: Vec::new(),
                        over: true,
                    });
                }
                if !read_more(stream, &mut raw, deadline)? {
                    return Err(Failure::Transport);
                }
            }
            raw.truncate(length);
            let over = over(&raw);
            Ok(Reply {
                status,
                body: if over { Vec::new() } else { raw },
                over,
            })
        }
        Framing::Close => {
            while read_more(stream, &mut raw, deadline)? {
                if over(&raw) {
                    return Ok(Reply {
                        status,
                        body: Vec::new(),
                        over: true,
                    });
                }
            }
            let over = over(&raw);
            Ok(Reply {
                status,
                body: if over { Vec::new() } else { raw },
                over,
            })
        }
        Framing::Chunked => {
            let mut body = Vec::new();
            let mut at = 0;
            loop {
                let line_end = loop {
                    if let Some(end) = raw[at..].windows(2).position(|pair| pair == b"\r\n") {
                        break at + end;
                    }
                    if !read_more(stream, &mut raw, deadline)? {
                        return Err(Failure::Transport);
                    }
                };
                let size_text = String::from_utf8_lossy(&raw[at..line_end]);
                let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16).map_err(|_| Failure::Transport)?;
                at = line_end + 2;
                if size == 0 {
                    return Ok(Reply { status, body, over: false });
                }
                while raw.len() < at + size + 2 {
                    if !read_more(stream, &mut raw, deadline)? {
                        return Err(Failure::Transport);
                    }
                }
                body.extend_from_slice(&raw[at..at + size]);
                at += size + 2;
                if over(&body) {
                    return Ok(Reply {
                        status,
                        body: Vec::new(),
                        over: true,
                    });
                }
            }
        }
    }
}
