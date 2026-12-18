//! The one HTTP request the read-only commands make: `fetch(http://<host>:<port><path>)` with
//! `Accept: application/json` and a deadline, as `fetchSystemInfoFromPort` makes it through Node's
//! fetch (undici). Kept from fetch: the Fetch standard's "bad port" list is refused before any
//! connection, redirects are followed (at most 20), 1xx interim responses are skipped, and the
//! body is framed by chunked encoding, `Content-Length` or the end of the connection. Not kept: a
//! redirect to `https:` or to a relative reference that is not an absolute path ends the request
//! (fetch would follow it), and no `Accept-Encoding` is sent, so a server answers uncompressed.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Instant;

/// The Fetch standard's bad ports, as Node 26's fetch refuses them (checked against `node`).
pub(crate) const BAD_PORTS: [u16; 82] = [
    1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95, 101, 102, 103, 104, 109, 110, 111, 113, 115, 117, 119, 123, 135, 137,
    139, 143, 161, 179, 389, 427, 465, 512, 513, 514, 515, 526, 530, 531, 532, 540, 548, 554, 556, 563, 587, 601, 636, 989, 990, 993, 995, 1719, 1720, 1723,
    2049, 3659, 4045, 4190, 5060, 5061, 6000, 6566, 6665, 6666, 6667, 6668, 6669, 6679, 6697, 10080,
];

pub(crate) fn is_bad_port(port: u16) -> bool {
    BAD_PORTS.contains(&port)
}

const MAX_REDIRECTS: usize = 20;
const MAX_HEAD: usize = 256 * 1024;
const MAX_BODY: usize = 64 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
}

/// `GET http://<host>:<port><path>`; `None` wherever fetch would reject (refused, timed out, bad
/// port, malformed response, too many redirects). `host` is as in the URL, IPv6 in brackets.
pub(crate) fn get(host: &str, port: u16, path: &str, deadline: Instant) -> Option<Response> {
    let mut target = (host.to_string(), port, path.to_string());
    for _ in 0..=MAX_REDIRECTS {
        let (host, port, path) = &target;
        if is_bad_port(*port) {
            return None;
        }
        let response = request(host, *port, path, deadline)?;
        if matches!(response.status, 301 | 302 | 303 | 307 | 308)
            && let Some(location) = response.location
        {
            target = redirect_target(&location, host, *port)?;
            continue;
        }
        return Some(Response {
            status: response.status,
            body: response.body,
        });
    }
    None
}

struct Raw {
    status: u16,
    location: Option<String>,
    body: Vec<u8>,
}

fn redirect_target(location: &str, host: &str, port: u16) -> Option<(String, u16, String)> {
    let location = location.trim();
    if location.starts_with('/') && !location.starts_with("//") {
        return Some((host.to_string(), port, location.to_string()));
    }
    let rest = location.strip_prefix("http://").or_else(|| location.strip_prefix("//"))?;
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, "/"),
    };
    let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    let (host, port) = split_authority(authority)?;
    Some((host, port, path))
}

fn split_authority(authority: &str) -> Option<(String, u16)> {
    if authority.contains('@') || authority.is_empty() {
        return None;
    }
    if authority.starts_with('[') {
        let close = authority.find(']')?;
        let host = &authority[..=close];
        let port = match &authority[close + 1..] {
            "" => 80,
            rest => rest.strip_prefix(':')?.parse().ok()?,
        };
        return Some((host.to_string(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, "")) => Some((host.to_ascii_lowercase(), 80)),
        Some((host, port)) => Some((host.to_ascii_lowercase(), port.parse().ok()?)),
        None => Some((authority.to_ascii_lowercase(), 80)),
    }
}

fn remaining(deadline: Instant) -> Option<std::time::Duration> {
    deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())
}

fn request(host: &str, port: u16, path: &str, deadline: Instant) -> Option<Raw> {
    let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    let addresses = (bare, port).to_socket_addrs().ok()?;
    let mut stream = None;
    for address in addresses {
        if let Ok(connected) = TcpStream::connect_timeout(&address, remaining(deadline)?) {
            stream = Some(connected);
            break;
        }
    }
    let mut stream = stream?;
    let host_header = if port == 80 { host.to_string() } else { format!("{host}:{port}") };
    let head = format!(
        "GET {path} HTTP/1.1\r\nhost: {host_header}\r\nconnection: close\r\naccept: application/json\r\naccept-language: *\r\nsec-fetch-mode: cors\r\nuser-agent: node\r\n\r\n"
    );
    stream.set_write_timeout(Some(remaining(deadline)?)).ok()?;
    stream.write_all(head.as_bytes()).ok()?;
    let mut buffer: Vec<u8> = Vec::new();
    let mut eof = false;
    loop {
        match parse_response(&buffer, eof) {
            Parse::Complete(raw) => return Some(raw),
            Parse::Invalid => return None,
            Parse::Incomplete if eof => return None,
            Parse::Incomplete => {}
        }
        if buffer.len() > MAX_HEAD + MAX_BODY {
            return None;
        }
        stream.set_read_timeout(Some(remaining(deadline)?)).ok()?;
        let mut chunk = [0u8; 16 * 1024];
        match stream.read(&mut chunk) {
            Ok(0) => eof = true,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

enum Parse {
    Incomplete,
    Invalid,
    Complete(Raw),
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// One response from the start of `buffer`, interim (1xx) responses skipped.
fn parse_response(buffer: &[u8], eof: bool) -> Parse {
    let mut at = 0;
    loop {
        let Some(end) = find(&buffer[at..], b"\r\n\r\n") else {
            return if buffer.len() - at > MAX_HEAD { Parse::Invalid } else { Parse::Incomplete };
        };
        let Ok(head) = std::str::from_utf8(&buffer[at..at + end]) else {
            return Parse::Invalid;
        };
        let body_start = at + end + 4;
        let mut lines = head.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let mut parts = status_line.splitn(3, ' ');
        let version = parts.next().unwrap_or("");
        let Some(status) = parts.next().and_then(|s| (s.len() == 3).then_some(s)).and_then(|s| s.parse::<u16>().ok()) else {
            return Parse::Invalid;
        };
        if !version.starts_with("HTTP/1.") || !(100..=999).contains(&status) {
            return Parse::Invalid;
        }
        let mut length: Option<usize> = None;
        let mut chunked = false;
        let mut location = None;
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                return Parse::Invalid;
            };
            let value = value.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => match value.parse::<usize>() {
                    Ok(n) if length.is_none_or(|old| old == n) => length = Some(n),
                    _ => return Parse::Invalid,
                },
                "transfer-encoding" => chunked = value.rsplit(',').next().is_some_and(|last| last.trim().eq_ignore_ascii_case("chunked")),
                "location" => location = Some(value.to_string()),
                _ => {}
            }
        }
        if (100..200).contains(&status) && status != 101 {
            at = body_start;
            continue;
        }
        let rest = &buffer[body_start..];
        if status == 204 || status == 304 {
            return Parse::Complete(Raw {
                status,
                location,
                body: Vec::new(),
            });
        }
        if chunked {
            return match dechunk(rest) {
                Some(Some(body)) => Parse::Complete(Raw { status, location, body }),
                Some(None) => Parse::Incomplete,
                None => Parse::Invalid,
            };
        }
        if let Some(length) = length {
            if length > MAX_BODY {
                return Parse::Invalid;
            }
            return if rest.len() >= length {
                Parse::Complete(Raw {
                    status,
                    location,
                    body: rest[..length].to_vec(),
                })
            } else {
                Parse::Incomplete
            };
        }
        return if eof {
            Parse::Complete(Raw {
                status,
                location,
                body: rest.to_vec(),
            })
        } else {
            Parse::Incomplete
        };
    }
}

/// A chunked body: `Some(Some(body))` complete, `Some(None)` not yet, `None` malformed.
fn dechunk(mut rest: &[u8]) -> Option<Option<Vec<u8>>> {
    let mut body = Vec::new();
    loop {
        let Some(line_end) = find(rest, b"\r\n") else {
            return Some(None);
        };
        let line = std::str::from_utf8(&rest[..line_end]).ok()?;
        let size_text = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).ok()?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            // Trailers end with an empty line.
            loop {
                let Some(end) = find(rest, b"\r\n") else {
                    return Some(None);
                };
                if end == 0 {
                    return Some(Some(body));
                }
                rest = &rest[end + 2..];
            }
        }
        if body.len() + size > MAX_BODY {
            return None;
        }
        if rest.len() < size + 2 {
            return Some(None);
        }
        if &rest[size..size + 2] != b"\r\n" {
            return None;
        }
        body.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::time::Duration;

    fn complete(bytes: &[u8], eof: bool) -> Option<(u16, Vec<u8>)> {
        match parse_response(bytes, eof) {
            Parse::Complete(raw) => Some((raw.status, raw.body)),
            _ => None,
        }
    }

    #[test]
    fn frames_bodies_as_fetch_does() {
        assert_eq!(complete(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}", false), Some((200, b"{}".to_vec())));
        assert_eq!(
            complete(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n", false),
            Some((200, b"{}".to_vec()))
        );
        assert_eq!(
            complete(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 201 Created\r\n\r\nabc", true),
            Some((201, b"abc".to_vec()))
        );
        assert!(complete(b"HTTP/1.1 200 OK\r\n\r\nabc", false).is_none());
        assert!(matches!(
            parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n", false),
            Parse::Invalid
        ));
    }

    #[test]
    fn bad_ports_are_refused_without_a_connection() {
        assert!(is_bad_port(1) && is_bad_port(9) && is_bad_port(4190) && is_bad_port(10080));
        assert!(!is_bad_port(3000) && !is_bad_port(80));
        let deadline = Instant::now() + Duration::from_millis(200);
        assert_eq!(get("127.0.0.1", 9, "/", deadline), None);
    }

    #[test]
    fn follows_a_redirect_on_a_port_this_test_owns() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = std::thread::spawn(move || {
            for reply in [
                "HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\n\r\n".to_string(),
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 17\r\n\r\n{\"runtime\":\"web\"}".to_string(),
            ] {
                let (mut socket, _) = listener.accept().expect("accept");
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") && socket.read(&mut byte).is_ok_and(|n| n == 1) {
                    head.push(byte[0]);
                }
                socket.write_all(reply.as_bytes()).expect("write");
            }
        });
        let response = get("127.0.0.1", port, "/api/system/info", Instant::now() + Duration::from_secs(5));
        server.join().expect("server");
        assert_eq!(
            response,
            Some(Response {
                status: 200,
                body: b"{\"runtime\":\"web\"}".to_vec()
            })
        );
    }

    #[test]
    fn redirect_targets() {
        assert_eq!(redirect_target("/a", "h", 5), Some(("h".to_string(), 5, "/a".to_string())));
        assert_eq!(
            redirect_target("http://X.test:81/p?q", "h", 5),
            Some(("x.test".to_string(), 81, "/p?q".to_string()))
        );
        assert_eq!(redirect_target("http://[::1]/", "h", 5), Some(("[::1]".to_string(), 80, "/".to_string())));
        assert_eq!(redirect_target("https://x/", "h", 5), None);
    }
}
