//! The chain's front layers after the admission gate (package X4c, slice 3;
//! formerly `registerIndexingPolicy`, `dynamicNoStoreMiddleware` and Express's
//! `x-powered-by` default in the main entry, and the recovery entry's
//! `Cache-Control` layer). Which layers run depends on the entry the server
//! started (`Front`), which the server names when it says it is ready.
//!
//! The main entry's chain set, before any route ran, `X-Powered-By: Express`
//! (Express, at the start of `app.handle`), `X-Robots-Tag: noindex, nofollow`
//! and, for a target that is `/health`, starts with `/health?` or starts with
//! `/api/`, `Cache-Control: no-store, max-age=0`, `Pragma: no-cache` and
//! `Expires: 0`; and it answered `GET` and `HEAD /robots.txt` itself. The
//! recovery entry set only `Cache-Control: no-store`.
//!
//! A forwarded response's head gets those headers at its front, in that
//! order, as Node wrote them: Node keeps a header's first position when a
//! route sets it again, so a header of the same name the server wrote takes
//! the slot instead (every line of that name, in its order, as written). Not
//! touched: interim (`1xx`) heads, a request that never met the chain
//! (proxy.rs), and Node's own error answer (`HTTP/1.1 NNN …` with only
//! `Connection: close`), which no layer saw.
#![forbid(unsafe_code)]

use crate::request::Info;

/// Which entry's front layers the edge runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Front {
    /// No front layer: the library's default, for the in-process tests that
    /// check the edge's transparency. The command line never runs it.
    None = 0,
    /// `application.js`.
    Main = 1,
    /// `runtime-bundle-recovery.js`.
    Recovery = 2,
}

impl Front {
    /// The profile a server names (`go <name>`, the ready line's `profile`);
    /// a server that names none is the main entry.
    pub fn named(name: Option<&str>) -> Option<Self> {
        match name {
            None | Some("main") => Some(Self::Main),
            Some("recovery") => Some(Self::Recovery),
            Some(_) => None,
        }
    }

    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Main,
            2 => Self::Recovery,
            _ => Self::None,
        }
    }
}

/// What a forwarded response's head gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decorate {
    Main { no_store: bool },
    Recovery,
}

const MAIN: [(&[u8], &[u8]); 2] = [(b"X-Powered-By", b"Express"), (b"X-Robots-Tag", b"noindex, nofollow")];
const NO_STORE: [(&[u8], &[u8]); 3] = [(b"Cache-Control", b"no-store, max-age=0"), (b"Pragma", b"no-cache"), (b"Expires", b"0")];
const RECOVERY: [(&[u8], &[u8]); 1] = [(b"Cache-Control", b"no-store")];

/// `shouldDisableHttpCache(req.originalUrl)`: the target as Express saw it (after the legacy rewrite).
pub fn no_store(target: &[u8]) -> bool {
    target == b"/health" || target.starts_with(b"/health?") || target.starts_with(b"/api/")
}

/// The decoration of a request that meets the chain under `front`.
pub fn decoration(front: Front, info: &Info) -> Option<Decorate> {
    match front {
        Front::None => None,
        Front::Main => Some(Decorate::Main {
            no_store: no_store(&info.target),
        }),
        Front::Recovery => Some(Decorate::Recovery),
    }
}

/// Node's own error answer, written raw by `_http_server.js` (`socketOnError`,
/// `requireHostHeader`, before any listener or for a request it aborts): a
/// status line and `Connection: close` alone, no `Date`. A response any
/// listener writes carries `Date`.
pub fn is_node_error_head(head: &[u8]) -> bool {
    let Some(body) = head.strip_suffix(b"\r\n\r\n") else { return false };
    let mut lines = body.split(|&byte| byte == b'\n').map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    lines.next().is_some() && lines.next() == Some(b"Connection: close".as_slice()) && lines.next().is_none()
}

/// `head` (status line through the empty line, CRLF lines as Node writes
/// them) with the front headers in their slots; `None` when it stays as it is.
pub fn decorate(head: &[u8], decorate: Decorate) -> Option<Vec<u8>> {
    let body = head.strip_suffix(b"\r\n\r\n")?;
    let mut lines = body.split(|&byte| byte == b'\n').map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    let status = lines.next()?;
    let headers: Vec<&[u8]> = lines.collect();
    if is_node_error_head(head) {
        return None;
    }
    let slots: &[(&[u8], &[u8])] = match decorate {
        Decorate::Main { no_store: false } => &MAIN,
        Decorate::Main { no_store: true } => &[MAIN[0], MAIN[1], NO_STORE[0], NO_STORE[1], NO_STORE[2]],
        Decorate::Recovery => &RECOVERY,
    };
    let name_of = |line: &[u8]| -> Option<usize> {
        let colon = line.iter().position(|&byte| byte == b':')?;
        slots.iter().position(|(name, _)| name.eq_ignore_ascii_case(&line[..colon]))
    };
    let mut out = Vec::with_capacity(head.len() + 128);
    out.extend_from_slice(status);
    out.extend_from_slice(b"\r\n");
    for (index, (name, value)) in slots.iter().enumerate() {
        let mut written = false;
        for line in headers.iter().filter(|line| name_of(line) == Some(index)) {
            out.extend_from_slice(line);
            out.extend_from_slice(b"\r\n");
            written = true;
        }
        if !written {
            out.extend_from_slice(name);
            out.extend_from_slice(b": ");
            out.extend_from_slice(value);
            out.extend_from_slice(b"\r\n");
        }
    }
    for line in headers.iter().filter(|line| name_of(line).is_none()) {
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    Some(out)
}

/// The robots policy `GET /robots.txt` answers.
pub const ROBOTS_BODY: &[u8] = b"User-agent: *\nDisallow: /";
/// Express's weak ETag of `ROBOTS_BODY` (`etag(body, { weak: true })`).
pub const ROBOTS_ETAG: &str = "W/\"19-2NTlN/votVlrfMtAaltZ799LfR0\"";

/// The main entry's `app.get('/robots.txt')` matches this request: `GET` or
/// `HEAD` (Express's GET route answers HEAD), and `req.path` matching
/// `^\/robots\.txt(?:\/)?$` without regard to ASCII case (path-to-regexp 8,
/// not case sensitive, one optional trailing slash).
pub fn is_robots(info: &Info) -> bool {
    if !matches!(info.method.as_slice(), b"GET" | b"HEAD") {
        return false;
    }
    let path = crate::gate::request_path(&info.target);
    let path = path.strip_suffix(b"/").filter(|rest| rest.len() == 11).unwrap_or(&path);
    path.eq_ignore_ascii_case(b"/robots.txt")
}

/// JavaScript's `\s` for a byte of a header value Node decoded as latin1.
fn js_space(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ' | 0xa0)
}

/// `fresh@2` for the robots answer (Express's `req.fresh`: a GET or HEAD
/// with a 200, no `Last-Modified`), on Node's request header values.
pub fn robots_fresh(info: &Info) -> bool {
    let if_none_match = info.if_none_match.as_deref().filter(|value| !value.is_empty());
    let modified_since = info.if_modified_since.as_deref().filter(|value| !value.is_empty());
    if if_none_match.is_none() && modified_since.is_none() {
        return false;
    }
    // `/(?:^|,)\s*?no-cache\s*?(?:,|$)/`: case sensitive.
    if let Some(cache_control) = info.cache_control.as_deref() {
        let no_cache = cache_control.split(|&byte| byte == b',').any(|part| {
            let start = part.iter().position(|&byte| !js_space(byte)).unwrap_or(part.len());
            let end = part.iter().rposition(|&byte| !js_space(byte)).map_or(start, |at| at + 1);
            &part[start..end.max(start)] == b"no-cache"
        });
        if no_cache {
            return false;
        }
    }
    let Some(if_none_match) = if_none_match else {
        // `If-Modified-Since` alone: stale, the answer has no `Last-Modified`.
        return false;
    };
    if if_none_match == b"*" {
        return true;
    }
    let etag = ROBOTS_ETAG.as_bytes();
    parse_token_list(if_none_match).into_iter().any(|token| {
        token == etag || (token.len() == etag.len() + 2 && token.starts_with(b"W/") && &token[2..] == etag) || (etag.starts_with(b"W/") && &etag[2..] == token)
    })
}

/// `fresh`'s `parseTokenList`: commas split; spaces before a token and after
/// it are dropped; any other byte belongs to the token.
fn parse_token_list(value: &[u8]) -> Vec<&[u8]> {
    let (mut start, mut end, mut list) = (0, 0, Vec::new());
    for (at, &byte) in value.iter().enumerate() {
        match byte {
            b' ' => {
                if start == end {
                    start = at + 1;
                    end = at + 1;
                }
            }
            b',' => {
                list.push(&value[start..end]);
                start = at + 1;
                end = at + 1;
            }
            _ => end = at + 1,
        }
    }
    list.push(&value[start..end]);
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::Expect;

    fn info(method: &str, target: &str) -> Info {
        Info {
            method: method.into(),
            target: target.into(),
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

    fn text(bytes: Option<Vec<u8>>) -> Option<String> {
        bytes.map(|bytes| String::from_utf8(bytes).unwrap())
    }

    #[test]
    fn no_store_paths_are_http_cache_policys() {
        // The cases of cache-policy.test.js.
        for target in [
            "/api/session/ses_123/message?limit=500",
            "/api/git/file-diff?directory=/tmp/repo",
            "/api/preview/proxy/id/src/App.tsx",
            "/health",
            "/health?x=1",
        ] {
            assert!(no_store(target.as_bytes()), "{target}");
        }
        for target in ["/assets/index-abc123.js", "/favicon.ico", "/", "/api", "/healthz", "/API/x", "http://x/api/a"] {
            assert!(!no_store(target.as_bytes()), "{target}");
        }
    }

    #[test]
    fn heads_get_the_front_headers_in_their_slots() {
        let main = Decorate::Main { no_store: true };
        let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 7\r\nDate: D\r\nConnection: close\r\n\r\n";
        assert_eq!(
            text(decorate(head.as_bytes(), main)).unwrap(),
            "HTTP/1.1 200 OK\r\nX-Powered-By: Express\r\nX-Robots-Tag: noindex, nofollow\r\nCache-Control: no-store, max-age=0\r\nPragma: no-cache\r\nExpires: 0\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 7\r\nDate: D\r\nConnection: close\r\n\r\n"
        );
        // A route's own value takes the slot, with its own spelling, every line of it.
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\ncache-control: no-cache\r\nSet-Cookie: a=1\r\nSet-Cookie: b=2\r\nexpires: 1\r\nexpires: 2\r\n\r\n";
        assert_eq!(
            text(decorate(head.as_bytes(), main)).unwrap(),
            "HTTP/1.1 200 OK\r\nX-Powered-By: Express\r\nX-Robots-Tag: noindex, nofollow\r\ncache-control: no-cache\r\nPragma: no-cache\r\nexpires: 1\r\nexpires: 2\r\nContent-Type: text/event-stream\r\nSet-Cookie: a=1\r\nSet-Cookie: b=2\r\n\r\n"
        );
        assert_eq!(
            text(decorate(b"HTTP/1.1 404 Not Found\r\nDate: D\r\n\r\n", Decorate::Main { no_store: false })).unwrap(),
            "HTTP/1.1 404 Not Found\r\nX-Powered-By: Express\r\nX-Robots-Tag: noindex, nofollow\r\nDate: D\r\n\r\n"
        );
        assert_eq!(
            text(decorate(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 2\r\n\r\n", Decorate::Recovery)).unwrap(),
            "HTTP/1.1 503 Service Unavailable\r\nCache-Control: no-store\r\nContent-Length: 2\r\n\r\n"
        );
        // Node's own error answer is no layer's.
        assert_eq!(decorate(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n", main), None);
    }

    #[test]
    fn robots_matches_express_routing() {
        for target in [
            "/robots.txt",
            "/ROBOTS.TXT",
            "/robots.txt/",
            "/Robots.Txt/?q=1",
            "/robots.txt?x",
            "http://h/robots.txt",
        ] {
            assert!(is_robots(&info("GET", target)), "{target}");
            assert!(is_robots(&info("HEAD", target)), "{target}");
        }
        for target in ["/robots.txt//", "/robots%2Etxt", "/robots.txtx", "//robots.txt", "/x/robots.txt", "/robotsxtxt"] {
            assert!(!is_robots(&info("GET", target)), "{target}");
        }
        for method in ["POST", "OPTIONS", "PUT", "get"] {
            assert!(!is_robots(&info(method, "/robots.txt")), "{method}");
        }
    }

    #[test]
    fn robots_freshness_is_fresh_2() {
        let with = |inm: Option<&str>, ims: Option<&str>, cc: Option<&str>| {
            let mut info = info("GET", "/robots.txt");
            info.if_none_match = inm.map(Into::into);
            info.if_modified_since = ims.map(Into::into);
            info.cache_control = cc.map(Into::into);
            robots_fresh(&info)
        };
        let weak = ROBOTS_ETAG;
        let strong = &ROBOTS_ETAG[2..];
        // Recorded against Express 5.2.1 (fresh 2.0.0).
        assert!(with(Some(weak), None, None));
        assert!(with(Some(&format!("{strong}, x")), None, Some("max-age=0")));
        assert!(with(Some("*"), None, None));
        assert!(with(Some("*"), Some("Thu, 01 Jan 1970 00:00:00 GMT"), None));
        assert!(!with(Some("*"), None, Some("no-cache")));
        assert!(!with(None, Some("Thu, 01 Jan 2099 00:00:00 GMT"), None));
        assert!(!with(None, None, None));
        assert!(!with(Some(""), Some(""), None));
        assert!(with(Some(&format!("x,  {weak} ,y")), None, Some("No-Cache")));
        // Node decodes header values as latin1: byte 0xA0 is a JavaScript space.
        let mut nbsp = info("GET", "/robots.txt");
        nbsp.if_none_match = Some(weak.into());
        nbsp.cache_control = Some(b"max-age=0,\xa0no-cache".to_vec());
        assert!(!robots_fresh(&nbsp));
        assert!(!with(Some(weak), None, Some("max-age=0,  no-cache ")));
        assert!(!with(Some(&format!("\t{weak}")), None, None));
        assert!(!with(Some("W/\"other\""), None, None));
    }
}
