//! What the group's Express layers write for a file: serve-static 2.2.1 over send 1.2.1 (express.static with the
//! group's `setHeaders`), Express 5.2.1's `res.sendFile` (the index fallback) over the same send, and finalhandler
//! 2.1.1's page for an error a layer passed on.
//!
//! - send's `pipe`: the path percent-decoded (a failure or a NUL: 400), made relative and normalized under the root
//!   (a `..` left: 403) or, without a root, resolved; a dot segment (`dotfiles: 'ignore'`): 404; a trailing slash
//!   asks `index.html` in that folder, otherwise the path itself is stat'ed (links followed; ENOENT, ENOTDIR and
//!   ENAMETOOLONG: 404, anything else 500), a folder is the `directory` event, a path ending in a separator 404.
//! - send's `send`: the `headers` event (the group's Cache-Control), Accept-Ranges, Cache-Control if none, Last-Modified
//!   (`mtime.toUTCString()`), the weak ETag of size and mtime, Content-Type (mime-types), then the preconditions
//!   (If-Match, If-Unmodified-Since: 412), freshness (fresh 2.0.0: 304 without the content headers), the byte ranges
//!   (range-parser 1.2.1, combined; If-Range; unsatisfiable: 416 with `Content-Range: bytes */size`; one range: 206;
//!   several: the whole file), Content-Length, and the body (none for HEAD).
//! - serve-static passes an error before the `file` event with a status under 500 on (`next()`, the next layer), any
//!   other to the final handler; its `directory` listener redirects (301 to the path with a slash, the query kept) or,
//!   with a trailing slash already, passes on. `res.sendFile` passes every error to the final handler and a folder on.
//! - The final handler's page keeps the headers already set, removes Content-Encoding, Content-Language and
//!   Content-Range, adds the error's own headers, CSP, nosniff, its Content-Type and Content-Length, and prints the
//!   error's stack: `<Name>: <message>` and its frames for an error send made, the bare uv message for a file system
//!   error (no frames). The frames are the candidate's own text (rule stack compares the page without them).

use devryan_route_common::http::{Headers, Response};

use crate::date;
use crate::jsx;
use crate::mime;
use crate::pathjs::{self, units};
use crate::plant::{self, Plant};

const SLASH: u16 = b'/' as u16;

/// Node's outgoing headers: a set name keeps its place, a removed one loses it.
#[derive(Clone, Debug, Default)]
pub struct NodeHeaders(Vec<(String, String)>);

impl NodeHeaders {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    pub fn set(&mut self, name: &str, value: impl Into<String>) {
        let value = value.into();
        match self.0.iter_mut().find(|(key, _)| key.eq_ignore_ascii_case(name)) {
            Some(entry) => *entry = (name.to_owned(), value),
            None => self.0.push((name.to_owned(), value)),
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.0.retain(|(key, _)| !key.eq_ignore_ascii_case(name));
    }

    pub fn into_vec(self) -> Vec<(String, String)> {
        self.0
    }
}

/// An error a layer raised: its status, the first line of its stack, whether frames follow, and its own headers.
#[derive(Clone, Debug)]
pub struct Raised {
    pub status: u16,
    pub line: String,
    pub frames: bool,
    pub headers: Vec<(String, String)>,
}

impl Raised {
    /// http-errors' `createError(status)` (send's `createHttpError` without a cause).
    fn http(status: u16) -> Raised {
        let (name, message) = match status {
            400 => ("BadRequestError", "Bad Request"),
            403 => ("ForbiddenError", "Forbidden"),
            404 => ("NotFoundError", "Not Found"),
            412 => ("PreconditionFailedError", "Precondition Failed"),
            416 => ("RangeNotSatisfiableError", "Range Not Satisfiable"),
            _ => ("InternalServerError", "Internal Server Error"),
        };
        Raised {
            status,
            line: format!("{name}: {message}"),
            frames: true,
            headers: Vec::new(),
        }
    }

    /// send's `onStatError(error)`: the file system error itself, its status set (its stack is its message line).
    fn stat(error: &std::io::Error, path: &[u16]) -> Raised {
        use std::io::ErrorKind;
        let status = match error.kind() {
            ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidFilename => 404,
            _ => 500,
        };
        let message = devryan_route_common::uv::fs_message(error, "stat", Some(&pathjs::lossy(path)));
        Raised {
            status,
            line: format!("Error: {message}"),
            frames: false,
            headers: Vec::new(),
        }
    }
}

/// escape-html 1.0.3.
pub fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// finalhandler's response for `error` over the headers the layers set.
pub fn final_page(method: &str, error: &Raised, headers: NodeHeaders) -> Response {
    let mut headers = headers;
    let mut message = error.line.clone();
    if error.frames && !plant::on(Plant::FinalPageWithoutStack) {
        message.push_str("\n    at createHttpError (send/index.js:1:1)\n    at SendStream.error (send/index.js:1:1)");
    }
    let body = escape_html(&message).replace('\n', "<br>").replace("  ", " &nbsp;");
    let body = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>Error</title>\n</head>\n<body>\n<pre>{body}</pre>\n</body>\n</html>\n"
    )
    .into_bytes();
    headers.remove("Content-Encoding");
    headers.remove("Content-Language");
    headers.remove("Content-Range");
    for (name, value) in &error.headers {
        headers.set(name, value.clone());
    }
    headers.set("Content-Security-Policy", "default-src 'none'");
    headers.set("X-Content-Type-Options", "nosniff");
    headers.set("Content-Type", "text/html; charset=utf-8");
    headers.set("Content-Length", body.len().to_string());
    respond(method, error.status, headers, body)
}

/// A response as Node writes it (no body for HEAD).
pub fn respond(method: &str, status: u16, headers: NodeHeaders, body: Vec<u8>) -> Response {
    let head_only = method == "HEAD" && !devryan_route_common::plant::on(devryan_route_common::plant::Plant::HeadWithBody);
    let mut headers = headers.into_vec();
    if devryan_route_common::plant::on(devryan_route_common::plant::Plant::ExtraHeader) {
        headers.insert(0, ("X-Powered-By".to_owned(), "Express".to_owned()));
    }
    if devryan_route_common::plant::on(devryan_route_common::plant::Plant::EtagDropped) {
        headers.retain(|(name, _)| !name.eq_ignore_ascii_case("ETag"));
    }
    if devryan_route_common::plant::on(devryan_route_common::plant::Plant::ContentTypeNoCharset) {
        for (name, value) in &mut headers {
            if name.eq_ignore_ascii_case("Content-Type") {
                *value = value.split(';').next().unwrap_or_default().to_owned();
            }
        }
    }
    if devryan_route_common::plant::on(devryan_route_common::plant::Plant::ContentLengthOffByOne) {
        for (name, value) in &mut headers {
            if name.eq_ignore_ascii_case("Content-Length") {
                *value = (value.parse::<usize>().unwrap_or(0) + 1).to_string();
            }
        }
    }
    Response {
        status,
        headers,
        body,
        head_only,
    }
}

// ------------------------------------------------------------------ request header readers

fn header(request: &Headers, name: &str) -> Option<Vec<u16>> {
    request.get(name).filter(|value| !value.is_empty()).map(<[u16]>::to_vec)
}

/// `parseHttpDate(date)`: `Date.parse`, or NaN.
fn http_date(value: Option<&[u16]>) -> f64 {
    value.filter(|text| !text.is_empty()).map_or(f64::NAN, date::parse)
}

/// send's `parseTokenList` (empty tokens skipped).
fn send_tokens(text: &[u16]) -> Vec<Vec<u16>> {
    let (mut start, mut end) = (0, 0);
    let mut list = Vec::new();
    for (index, unit) in text.iter().enumerate() {
        match *unit {
            0x20 => {
                if start == end {
                    start = index + 1;
                    end = index + 1;
                }
            }
            0x2c => {
                if start != end {
                    list.push(text[start..end].to_vec());
                }
                start = index + 1;
                end = index + 1;
            }
            _ => end = index + 1,
        }
    }
    if start != end {
        list.push(text[start..end].to_vec());
    }
    list
}

/// fresh 2.0.0's `parseTokenList` (empty tokens kept).
fn fresh_tokens(text: &[u16]) -> Vec<Vec<u16>> {
    let (mut start, mut end) = (0, 0);
    let mut list = Vec::new();
    for (index, unit) in text.iter().enumerate() {
        match *unit {
            0x20 => {
                if start == end {
                    start = index + 1;
                    end = index + 1;
                }
            }
            0x2c => {
                list.push(text[start..end].to_vec());
                start = index + 1;
                end = index + 1;
            }
            _ => end = index + 1,
        }
    }
    list.push(text[start..end].to_vec());
    list
}

/// Whether a token names the entity tag (as it is, weakened, or the tag weakened).
fn names_tag(token: &[u16], etag: &[u16]) -> bool {
    let weak = |text: &[u16]| {
        let mut out = units("W/");
        out.extend_from_slice(text);
        out
    };
    token == etag || weak(etag) == token || weak(token) == etag
}

/// `/(?:^|,)\s*?no-cache\s*?(?:,|$)/`.
fn says_no_cache(text: &[u16]) -> bool {
    let no_cache = units("no-cache");
    text.split(|unit| *unit == u16::from(b',')).any(|part| {
        let start = part.iter().position(|unit| !jsx::is_js_space(*unit)).unwrap_or(part.len());
        let end = part.iter().rposition(|unit| !jsx::is_js_space(*unit)).map_or(start, |at| at + 1);
        part[start..end.max(start)] == no_cache[..]
    })
}

/// fresh 2.0.0 `fresh(reqHeaders, { etag, 'last-modified' })`.
pub fn fresh(request: &Headers, etag: Option<&str>, last_modified: Option<&str>) -> bool {
    let modified_since = header(request, "if-modified-since");
    let none_match = header(request, "if-none-match");
    if modified_since.is_none() && none_match.is_none() {
        return false;
    }
    if header(request, "cache-control").is_some_and(|value| says_no_cache(&value)) {
        return false;
    }
    if let Some(none_match) = none_match {
        if none_match == units("*") {
            return true;
        }
        let Some(etag) = etag.filter(|etag| !etag.is_empty()) else { return false };
        let etag = units(etag);
        return fresh_tokens(&none_match).iter().any(|token| names_tag(token, &etag));
    }
    if let Some(modified_since) = modified_since {
        let stale = match last_modified.filter(|value| !value.is_empty()) {
            None => true,
            // `!(last <= since)`: a NaN on either side is stale.
            Some(last) => !matches!(
                date::parse(&units(last)).partial_cmp(&date::parse(&modified_since)),
                Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
            ),
        };
        if stale {
            return false;
        }
    }
    true
}

// ------------------------------------------------------------------ range-parser 1.2.1

/// `parseInt(text, 10)`.
fn parse_int(text: &[u16]) -> f64 {
    let start = text.iter().position(|unit| !jsx::is_js_space(*unit)).unwrap_or(text.len());
    let mut rest = &text[start..];
    let mut sign = 1.0;
    if let Some(first) = rest.first() {
        if *first == u16::from(b'-') {
            sign = -1.0;
            rest = &rest[1..];
        } else if *first == u16::from(b'+') {
            rest = &rest[1..];
        }
    }
    let digits: String = rest
        .iter()
        .take_while(|unit| (0x30..=0x39).contains(*unit))
        .map(|unit| char::from(*unit as u8))
        .collect();
    if digits.is_empty() {
        return f64::NAN;
    }
    sign * digits.parse::<f64>().unwrap_or(f64::NAN)
}

/// What `parseRange(size, header, { combine: true })` gives.
enum Ranges {
    Unsatisfiable,
    List(Vec<(f64, f64)>),
}

fn parse_ranges(size: f64, text: &[u16]) -> Ranges {
    let Some(equals) = text.iter().position(|unit| *unit == u16::from(b'=')) else {
        // -2 (malformed): send treats it as no range at all; the caller has checked `^ *bytes=` already.
        return Ranges::List(Vec::new());
    };
    let mut ranges: Vec<(f64, f64, usize)> = Vec::new();
    for (index, part) in text[equals + 1..].split(|unit| *unit == u16::from(b',')).enumerate() {
        let mut pieces = part.split(|unit| *unit == u16::from(b'-'));
        let first = pieces.next().unwrap_or(&[]);
        let second = pieces.next();
        let mut start = parse_int(first);
        let mut end = second.map_or(f64::NAN, parse_int);
        if start.is_nan() {
            start = size - end;
            end = size - 1.0;
        } else if end.is_nan() {
            end = size - 1.0;
        }
        if end > size - 1.0 {
            end = size - 1.0;
        }
        if start.is_nan() || end.is_nan() || start > end || start < 0.0 {
            continue;
        }
        ranges.push((start, end, index));
    }
    if ranges.is_empty() {
        return Ranges::Unsatisfiable;
    }
    // combineRanges: by start, overlapping or adjacent ranges merged, back in their first index's order.
    let mut ordered = ranges;
    ordered.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut combined: Vec<(f64, f64, usize)> = Vec::new();
    for range in ordered {
        match combined.last_mut() {
            Some(current) if range.0 <= current.1 + 1.0 => {
                if range.1 > current.1 {
                    current.1 = range.1;
                    current.2 = current.2.min(range.2);
                }
            }
            _ => combined.push(range),
        }
    }
    combined.sort_by_key(|range| range.2);
    Ranges::List(combined.into_iter().map(|(start, end, _)| (start, end)).collect())
}

/// `/^ *bytes=/`.
fn says_bytes(text: &[u16]) -> bool {
    let start = text.iter().position(|unit| *unit != 0x20).unwrap_or(text.len());
    text[start..].starts_with(&units("bytes="))
}

// ------------------------------------------------------------------ send

/// What one send stream did.
pub enum Sent {
    /// It answered.
    Answer(Response),
    /// An error before the `file` event, with the headers set so far.
    Before(Raised, NodeHeaders),
    /// An error after the `file` event.
    After(Raised, NodeHeaders),
    /// The `directory` event: the path is a folder (no trailing slash).
    Directory(NodeHeaders),
}

/// The `setHeaders` hook: the response's headers and the file's path.
pub type HeaderHook<'a> = &'a dyn Fn(&mut NodeHeaders, &[u16]);

/// One send stream: `send(req, path, { root })` piped to a response whose headers are `headers` so far, with a
/// `headers` listener `hook(headers, filePath)`.
pub struct Stream<'a> {
    pub method: &'a str,
    pub request: &'a Headers,
    pub path: &'a [u16],
    pub root: Option<&'a [u16]>,
    pub hook: Option<HeaderHook<'a>>,
}

/// `/(?:^|[\\/])\.\.(?:[\\/]|$)/`.
fn up_path(path: &[u16]) -> bool {
    let separator = |unit: u16| unit == SLASH || unit == u16::from(b'\\');
    (0..path.len().saturating_sub(1)).any(|at| {
        path[at] == u16::from(b'.')
            && path[at + 1] == u16::from(b'.')
            && (at == 0 || separator(path[at - 1]))
            && (at + 2 == path.len() || separator(path[at + 2]))
    })
}

fn contains_dot_file(parts: &[&[u16]]) -> bool {
    parts.iter().any(|part| part.len() > 1 && part[0] == u16::from(b'.'))
}

impl Stream<'_> {
    pub fn pipe(&self, headers: NodeHeaders) -> Sent {
        let decoded = if plant::on(Plant::StaticPathUndecoded) {
            Ok(self.path.to_vec())
        } else {
            devryan_config_text::js::decode_uri_component(self.path)
        };
        let Ok(mut path) = decoded else {
            return Sent::Before(Raised::http(400), headers);
        };
        if path.contains(&0) {
            return Sent::Before(Raised::http(400), headers);
        }
        let parts_owner: Vec<u16>;
        match self.root {
            Some(root) => {
                if !path.is_empty() {
                    let mut relative = units("./");
                    relative.extend_from_slice(&path);
                    path = pathjs::normalize(&relative);
                }
                if up_path(&path) {
                    return Sent::Before(Raised::http(403), headers);
                }
                parts_owner = path.clone();
                path = pathjs::normalize(&pathjs::join(&[root, &path]));
            }
            None => {
                if up_path(&path) {
                    return Sent::Before(Raised::http(403), headers);
                }
                parts_owner = pathjs::normalize(&path);
                path = pathjs::resolve(&[&path]);
            }
        }
        let parts: Vec<&[u16]> = parts_owner.split(|unit| *unit == SLASH).collect();
        if contains_dot_file(&parts) && !plant::on(Plant::DotfilesServed) {
            return Sent::Before(Raised::http(404), headers);
        }
        if self.path.last() == Some(&SLASH) {
            return self.send_index(&path, headers);
        }
        self.send_file(&path, headers)
    }

    fn send_file(&self, path: &[u16], headers: NodeHeaders) -> Sent {
        let metadata = pathjs::to_os(path).map(std::fs::metadata);
        let metadata = match metadata {
            Some(Ok(metadata)) => metadata,
            Some(Err(error)) => return Sent::Before(Raised::stat(&error, path), headers),
            None => return Sent::Before(Raised::http(400), headers),
        };
        if metadata.is_dir() {
            return Sent::Directory(headers);
        }
        if path.last() == Some(&SLASH) {
            return Sent::Before(Raised::http(404), headers);
        }
        self.send(path, &metadata, headers)
    }

    fn send_index(&self, path: &[u16], headers: NodeHeaders) -> Sent {
        let index = pathjs::join(&[path, &units("index.html")]);
        let metadata = pathjs::to_os(&index).map(std::fs::metadata);
        match metadata {
            Some(Ok(metadata)) if metadata.is_dir() => Sent::Before(Raised::http(404), headers),
            Some(Ok(metadata)) => self.send(&index, &metadata, headers),
            Some(Err(error)) => Sent::Before(Raised::stat(&error, &index), headers),
            None => Sent::Before(Raised::http(400), headers),
        }
    }

    /// send's `send(path, stat)`, after the `file` event.
    fn send(&self, path: &[u16], metadata: &std::fs::Metadata, headers: NodeHeaders) -> Sent {
        let mut headers = headers;
        let size = metadata.len() as f64;
        let mtime = modified_ms(metadata);
        if let Some(hook) = self.hook {
            hook(&mut headers, path);
        }
        if headers.get("Accept-Ranges").is_none() {
            headers.set("Accept-Ranges", "bytes");
        }
        if headers.get("Cache-Control").is_none() {
            headers.set("Cache-Control", "public, max-age=0");
        }
        if headers.get("Last-Modified").is_none() {
            headers.set("Last-Modified", date::to_utc_string(mtime));
        }
        if headers.get("ETag").is_none() {
            let tag = format!("\"{:x}-{:x}\"", size as u64, mtime as i64);
            headers.set("ETag", if plant::on(Plant::EtagStrong) { tag } else { format!("W/{tag}") });
        }
        if headers.get("Content-Type").is_none() {
            headers.set("Content-Type", mime::content_type(path));
        }
        let conditional = ["if-match", "if-unmodified-since", "if-none-match", "if-modified-since"]
            .iter()
            .any(|name| header(self.request, name).is_some());
        if conditional {
            if self.precondition_failure(&headers) {
                return Sent::After(Raised::http(412), headers);
            }
            if fresh(self.request, headers.get("ETag"), headers.get("Last-Modified")) {
                if !plant::on(Plant::NotModifiedKeepsType) {
                    for name in ["Content-Encoding", "Content-Language", "Content-Length", "Content-Range", "Content-Type"] {
                        headers.remove(name);
                    }
                }
                return Sent::Answer(respond(self.method, 304, headers, Vec::new()));
            }
        }
        let mut status = 200;
        let mut offset = 0.0;
        let mut length = size;
        if let Some(range) = header(self.request, "range").filter(|range| says_bytes(range) && !plant::on(Plant::RangesIgnored)) {
            let parsed = parse_ranges(size, &range);
            let parsed = if self.range_fresh(&headers) { Some(parsed) } else { None };
            match parsed {
                Some(Ranges::Unsatisfiable) if !plant::on(Plant::UnsatisfiableFull) => {
                    let content_range = format!("bytes */{}", size as u64);
                    headers.set("Content-Range", content_range.clone());
                    let mut error = Raised::http(416);
                    error.headers.push(("Content-Range".to_owned(), content_range));
                    return Sent::After(error, headers);
                }
                Some(Ranges::List(list)) if list.len() == 1 || (plant::on(Plant::MultipleRangesFirst) && !list.is_empty()) => {
                    let (start, end) = list[0];
                    status = 206;
                    headers.set("Content-Range", format!("bytes {}-{}/{}", start as u64, end as u64, size as u64));
                    offset = start;
                    length = end - start + 1.0;
                }
                _ => {}
            }
        }
        headers.set("Content-Length", (length as u64).to_string());
        if self.method == "HEAD" {
            return Sent::Answer(respond(self.method, status, headers, Vec::new()));
        }
        let Some(bytes) = pathjs::to_os(path).and_then(|os| std::fs::read(os).ok()) else {
            // A read failure after the head: send's onStatError on a stream error (the head is not sent yet).
            return Sent::After(Raised::http(500), headers);
        };
        let start = (offset as usize).min(bytes.len());
        let end = (start + length as usize).min(bytes.len());
        Sent::Answer(respond(self.method, status, headers, bytes[start..end].to_vec()))
    }

    fn precondition_failure(&self, headers: &NodeHeaders) -> bool {
        if let Some(wanted) = header(self.request, "if-match").filter(|_| !plant::on(Plant::IfMatchIgnored)) {
            let Some(etag) = headers.get("ETag").filter(|etag| !etag.is_empty()) else {
                return true;
            };
            let etag = units(etag);
            return wanted != units("*") && send_tokens(&wanted).iter().all(|token| !names_tag(token, &etag));
        }
        let unmodified_since = http_date(header(self.request, "if-unmodified-since").as_deref());
        if !unmodified_since.is_nan() {
            let last_modified = http_date(headers.get("Last-Modified").map(units).as_deref());
            return last_modified.is_nan() || last_modified > unmodified_since;
        }
        false
    }

    fn range_fresh(&self, headers: &NodeHeaders) -> bool {
        let Some(if_range) = header(self.request, "if-range").filter(|_| !plant::on(Plant::IfRangeIgnored)) else {
            return true;
        };
        if if_range.contains(&u16::from(b'"')) {
            let Some(etag) = headers.get("ETag").filter(|etag| !etag.is_empty()) else {
                return false;
            };
            return devryan_config_text::js::contains(&if_range, &units(etag));
        }
        http_date(headers.get("Last-Modified").map(units).as_deref()) <= http_date(Some(&if_range))
    }
}

/// `stat.mtime.getTime()`: the modification time in whole milliseconds (`new Date(mtimeMs)`).
fn modified_ms(metadata: &std::fs::Metadata) -> f64 {
    let Ok(modified) = metadata.modified() else { return f64::NAN };
    let ms = match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(after) => after.as_secs() as f64 * 1000.0 + f64::from(after.subsec_nanos()) / 1e6,
        Err(before) => -(before.duration().as_secs() as f64 * 1000.0 + f64::from(before.duration().subsec_nanos()) / 1e6),
    };
    ms.trunc()
}

// ------------------------------------------------------------------ serve-static and res.sendFile

/// What a layer did with the request.
pub enum Layer {
    /// It answered (or the final handler did).
    Answer(Response),
    /// It passed the request on (`next()`).
    Next,
}

/// encodeurl 2.0.0 `encodeUrl(url)`.
pub fn encode_url(url: &[u16]) -> String {
    let allowed = |unit: u16| {
        unit == 0x21
            || (0x23..=0x3b).contains(&unit)
            || unit == 0x3d
            || (0x3f..=0x5f).contains(&unit)
            || (0x61..=0x7a).contains(&unit)
            || unit == 0x7c
            || unit == 0x7e
    };
    let hex = |unit: u16| char::from_u32(u32::from(unit)).is_some_and(|c| c.is_ascii_hexdigit());
    let mut out = String::new();
    let mut at = 0;
    while at < url.len() {
        let unit = url[at];
        let good_percent = url.get(at + 1).copied().is_some_and(hex) && url.get(at + 2).copied().is_some_and(hex);
        if unit == u16::from(b'%') {
            if good_percent {
                out.push('%');
            } else {
                out.push_str("%25");
            }
            at += 1;
            continue;
        }
        if allowed(unit) {
            out.push(char::from(unit as u8));
            at += 1;
            continue;
        }
        // encodeURI of the character (an unpaired surrogate is U+FFFD first).
        let (character, width) = match char::decode_utf16(url[at..].iter().copied()).next() {
            Some(Ok(character)) => (character, character.len_utf16()),
            _ => ('\u{fffd}', 1),
        };
        let mut buffer = [0u8; 4];
        for byte in character.encode_utf8(&mut buffer).bytes() {
            out.push_str(&format!("%{byte:02X}"));
        }
        at += width;
    }
    out
}

/// serve-static's `directory` listener (`redirect: true`): 301 to the request's pathname with a slash (leading
/// slashes collapsed), its query kept.
fn redirect(method: &str, target: &str, headers: NodeHeaders) -> Response {
    let (pathname, search) = match target.find('?') {
        Some(at) => (&target[..at], &target[at..]),
        None => (target, ""),
    };
    let mut path = format!("{pathname}/");
    let slashes = path.len() - path.trim_start_matches('/').len();
    if slashes > 1 {
        path = format!("/{}", &path[slashes..]);
    }
    let search = if plant::on(Plant::RedirectQueryDropped) { "" } else { search };
    let location = encode_url(&units(&format!("{path}{search}")));
    let body = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>Redirecting</title>\n</head>\n<body>\n<pre>Redirecting to {}</pre>\n</body>\n</html>\n",
        escape_html(&location)
    )
    .into_bytes();
    let mut headers = headers;
    headers.set("Content-Type", "text/html; charset=UTF-8");
    headers.set("Content-Length", body.len().to_string());
    headers.set("Content-Security-Policy", "default-src 'none'");
    headers.set("X-Content-Type-Options", "nosniff");
    headers.set("Location", location);
    respond(method, 301, headers, body)
}

/// `allowOwnFramesOnly` (lib/security/request-security.js).
fn own_frames_only(headers: &mut NodeHeaders) {
    headers.set("Content-Security-Policy", "frame-ancestors 'self'");
    headers.set("X-Frame-Options", "SAMEORIGIN");
}

/// The group's `setHeaders(res, filePath)`.
fn page_headers(headers: &mut NodeHeaders, file_path: &[u16]) {
    let ends = |suffix: &str| file_path.ends_with(&units(suffix));
    if ends(".html") {
        own_frames_only(headers);
    }
    let value = if ends("/sw.js") && !plant::on(Plant::ServiceWorkerCached) {
        "no-store"
    } else if ends("/index.html") {
        "no-cache"
    } else if devryan_config_text::js::contains(file_path, &units("/assets/")) && !plant::on(Plant::AssetsNotImmutable) {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=0, must-revalidate"
    };
    headers.set("Cache-Control", value);
}

/// `express.static(distPath, { setHeaders })` on the request (`root` the resolved dist folder).
pub fn serve_static(method: &str, target: &str, request: &Headers, root: &[u16]) -> Layer {
    if method != "GET" && method != "HEAD" {
        return Layer::Next;
    }
    let pathname = devryan_route_common::http::pathname(target);
    let path = units(pathname);
    let hook: &dyn Fn(&mut NodeHeaders, &[u16]) = &page_headers;
    let stream = Stream {
        method,
        request,
        path: &path,
        root: Some(root),
        hook: Some(hook),
    };
    match stream.pipe(NodeHeaders::default()) {
        Sent::Answer(response) => Layer::Answer(response),
        Sent::Before(error, _) if error.status < 500 => Layer::Next,
        Sent::Before(error, headers) | Sent::After(error, headers) => Layer::Answer(final_page(method, &error, headers)),
        Sent::Directory(headers) => {
            if path.last() == Some(&SLASH) {
                // The listener's own error(404), before the `file` event: passed on.
                return Layer::Next;
            }
            Layer::Answer(redirect(method, target, headers))
        }
    }
}

/// The index fallback: `res.setHeader('Cache-Control', 'no-cache'); res.sendFile(path.join(distPath, 'index.html'))`.
pub fn send_index_file(method: &str, request: &Headers, dist: &[u16]) -> Layer {
    let mut headers = NodeHeaders::default();
    if !plant::on(Plant::FallbackCacheDropped) {
        headers.set("Cache-Control", "no-cache");
    }
    own_frames_only(&mut headers);
    let file = pathjs::join(&[dist, &units("index.html")]);
    let stream = Stream {
        method,
        request,
        path: &file,
        root: None,
        hook: None,
    };
    match stream.pipe(headers) {
        Sent::Answer(response) => Layer::Answer(response),
        // EISDIR: `next()`.
        Sent::Directory(_) => Layer::Next,
        Sent::Before(error, headers) | Sent::After(error, headers) => Layer::Answer(final_page(method, &error, headers)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(size: f64, text: &str) -> Option<Vec<(f64, f64)>> {
        match parse_ranges(size, &units(text)) {
            Ranges::Unsatisfiable => None,
            Ranges::List(list) => Some(list),
        }
    }

    #[test]
    fn as_the_packages() {
        assert_eq!(ranges(160.0, "bytes=0-3"), Some(vec![(0.0, 3.0)]));
        assert_eq!(ranges(160.0, "bytes=-5"), Some(vec![(155.0, 159.0)]));
        assert_eq!(ranges(160.0, "bytes=10-"), Some(vec![(10.0, 159.0)]));
        assert_eq!(ranges(160.0, "bytes=0-99999"), Some(vec![(0.0, 159.0)]));
        assert_eq!(ranges(160.0, "bytes=9999-"), None);
        assert_eq!(ranges(160.0, "bytes=x-y"), None);
        assert_eq!(ranges(160.0, "bytes=0-1,3-4"), Some(vec![(0.0, 1.0), (3.0, 4.0)]));
        assert_eq!(ranges(160.0, "bytes=0-5,2-8"), Some(vec![(0.0, 8.0)]));
        assert!(says_bytes(&units("  bytes=1-2")));
        assert!(!says_bytes(&units("items=0-1")));
        assert!(up_path(&units("../x")));
        assert!(up_path(&units("a/..")));
        assert!(!up_path(&units("a/..b")));
        assert_eq!(encode_url(&units("/docs/?x=1&y=%20 z%zz")), "/docs/?x=1&y=%20%20z%25zz");
        assert_eq!(send_tokens(&units(" a, ,b")), vec![units("a"), units("b")]);
        assert_eq!(fresh_tokens(&units("a,,b")), vec![units("a"), units(""), units("b")]);
        assert!(says_no_cache(&units("max-age=0, no-cache")));
        assert!(!says_no_cache(&units("no-cache-x")));
        assert_eq!(parse_int(&units(" 12x")), 12.0);
        assert!(parse_int(&units("x")).is_nan());
    }
}
