//! The part of the WHATWG URL Standard's basic URL parser that `new URL(source, 'https://devryan.invalid')` runs in
//! packages/shared-runtime/lib/assistant-image-sources.js (`canonicalizeAssistantImageSource`, line 23, and
//! `extensionForSource`, line 58), as Node 24's URL parser (Ada 4) behaves, and the readings those functions take:
//! `protocol`, the origin compared with `https://devryan.invalid`, `pathname`, `searchParams.get(name)` and `href`
//! (with and without the fragment, which is what `url.hash = ''` leaves for an http or https URL).
//!
//! Covered: the input's leading and trailing C0-control-or-space stripping and the removal of every ASCII tab or
//! newline; the scheme state; special schemes (ftp, file, http, https, ws, wss) and non-special ones (opaque paths,
//! opaque hosts); relative resolution against the fixed https base (`.`/`..`/`%2e` dot segments, `\` as `/` in a
//! special URL, `//host`, `https:foo` taken as relative, `http:foo` read as an authority); the file states (file host,
//! `localhost` as the empty host, the Windows drive letter quirks); userinfo; ports (a default port dropped, a port
//! over 65535 a failure); the host parser (percent-decoding, forbidden host and domain code points, IPv4 with hex and
//! octal parts and the "ends in a number" rule, IPv6 with compressed serialization, ASCII lowercasing); the C0
//! control, fragment, query, special-query, path and userinfo percent-encode sets; a lone surrogate read as U+FFFD
//! (the USVString conversion). Node keeps a space of an opaque path as a space (also before `?` or `#`), and Ada
//! lowercases an all-ASCII domain without checking its `xn--` labels; both are what is built here.
//!
//! **Named limit: non-ASCII domains (UTS #46).** A special URL's host that holds a non-ASCII code point after
//! percent-decoding goes through UTS #46 `ToASCII` in Node (ICU data: mapping, NFC, validity, bidi and joiner rules).
//! That is not built here. Rust does this instead: a U+FFFD in the domain (from invalid UTF-8 or a lone surrogate)
//! fails, as it does in Node (U+FFFD is disallowed); otherwise a few UTS #46 mappings are applied (U+3002 and U+FF61
//! to `.`, the fullwidth ASCII forms U+FF01..U+FF5E to ASCII, the no-break and ideographic spaces to U+0020), each
//! code point is lowercased on its own (`char::to_lowercase`, no final-sigma rule,
//! as UTS #46 maps), every label with a non-ASCII code point becomes `xn--` and its Punycode, and the forbidden
//! domain code point and empty checks run. That matches Node for lowercase letters a decomposition does not touch
//! (`é`, `Σ`, `ü`), and can differ where UTS #46 maps otherwise (`ß`, other compatibility characters, NFC), ignores
//! (soft hyphen, joiners) or rejects (symbols, unassigned code points, bad bidi) a code point, and where such a
//! domain also has an `xn--` label (Node decodes and checks it; Rust keeps it). On this path that only
//! moves a map key: the host of a remote http(s) source only reaches `href`, and the href of a remote source is only
//! compared with another href built the same way (the reference definitions' and the markdown scan's sources),
//! never echoed or fetched; the origin test against `https://devryan.invalid` is ASCII on both sides.

/// A parsed URL, its components already serialized as the standard keeps them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    scheme: String,
    username: String,
    password: String,
    /// The serialized host (`[...]` for IPv6, dotted decimal for IPv4, the empty host as `""`); `None` for none.
    host: Option<String>,
    port: Option<u16>,
    path: Path,
    query: Option<String>,
    fragment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Path {
    Opaque(String),
    List(Vec<String>),
}

/// The base every source is resolved against.
pub const BASE: &str = "https://devryan.invalid";

#[cfg(test)]
thread_local! {
    static IDNA_LIMIT_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times this thread took the non-ASCII domain limit (tests only: the differential test sets such cases
/// apart).
#[cfg(test)]
pub(crate) fn idna_limit_hits() -> usize {
    IDNA_LIMIT_HITS.with(std::cell::Cell::get)
}

fn note_idna_limit() {
    #[cfg(test)]
    IDNA_LIMIT_HITS.with(|hits| hits.set(hits.get() + 1));
}

fn base() -> Url {
    Url {
        scheme: "https".into(),
        username: String::new(),
        password: String::new(),
        host: Some("devryan.invalid".into()),
        port: None,
        path: Path::List(vec![String::new()]),
        query: None,
        fragment: None,
    }
}

fn is_special_scheme(scheme: &str) -> bool {
    matches!(scheme, "ftp" | "file" | "http" | "https" | "ws" | "wss")
}

fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "ftp" => Some(21),
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        _ => None,
    }
}

// The percent-encode sets (URL Standard, "Percent-encoded bytes"); every non-ASCII code point is in all of them.
fn in_c0_control_set(c: char) -> bool {
    !(' '..='~').contains(&c)
}
fn in_fragment_set(c: char) -> bool {
    in_c0_control_set(c) || matches!(c, ' ' | '"' | '<' | '>' | '`')
}
fn in_query_set(c: char) -> bool {
    in_c0_control_set(c) || matches!(c, ' ' | '"' | '#' | '<' | '>')
}
fn in_special_query_set(c: char) -> bool {
    in_query_set(c) || c == '\''
}
fn in_path_set(c: char) -> bool {
    in_query_set(c) || matches!(c, '?' | '^' | '`' | '{' | '}')
}
fn in_userinfo_set(c: char) -> bool {
    in_path_set(c) || matches!(c, '/' | ':' | ';' | '=' | '@' | '[' | '\\' | ']' | '|')
}

/// UTF-8 percent-encodes `c` into `out` when `in_set` holds for it.
fn push_encoded(out: &mut String, c: char, in_set: fn(char) -> bool) {
    if !in_set(c) {
        out.push(c);
        return;
    }
    let mut bytes = [0u8; 4];
    for byte in c.encode_utf8(&mut bytes).bytes() {
        out.push('%');
        out.push(char::from(b"0123456789ABCDEF"[usize::from(byte >> 4)]));
        out.push(char::from(b"0123456789ABCDEF"[usize::from(byte & 15)]));
    }
}

/// Percent-decodes bytes (a `%` not followed by two hex digits stays as it is).
fn percent_decode(input: &[u8]) -> Vec<u8> {
    let hex = |byte: u8| char::from(byte).to_digit(16);
    let mut out = Vec::with_capacity(input.len());
    let mut at = 0;
    while at < input.len() {
        if input[at] == b'%'
            && at + 2 < input.len()
            && let (Some(high), Some(low)) = (hex(input[at + 1]), hex(input[at + 2]))
        {
            out.push((high * 16 + low) as u8);
            at += 3;
            continue;
        }
        out.push(input[at]);
        at += 1;
    }
    out
}

fn is_windows_drive_letter(text: &str) -> bool {
    let mut chars = text.chars();
    matches!((chars.next(), chars.next(), chars.next()), (Some(letter), Some(':' | '|'), None) if letter.is_ascii_alphabetic())
}

fn is_normalized_windows_drive_letter(text: &str) -> bool {
    is_windows_drive_letter(text) && text.ends_with(':')
}

fn is_single_dot(text: &str) -> bool {
    text == "." || text.eq_ignore_ascii_case("%2e")
}

fn is_double_dot(text: &str) -> bool {
    matches!(text.to_ascii_lowercase().as_str(), ".." | ".%2e" | "%2e." | "%2e%2e")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    SchemeStart,
    Scheme,
    NoScheme,
    SpecialRelativeOrAuthority,
    PathOrAuthority,
    Relative,
    RelativeSlash,
    SpecialAuthoritySlashes,
    SpecialAuthorityIgnoreSlashes,
    Authority,
    Host,
    Port,
    File,
    FileSlash,
    FileHost,
    PathStart,
    Path,
    OpaquePath,
    Query,
    Fragment,
}

impl Url {
    /// `new URL(input, 'https://devryan.invalid')`; `None` where it throws. `input` is a JavaScript string.
    pub fn parse(input: &[u16]) -> Option<Url> {
        let decoded: Vec<char> = char::decode_utf16(input.iter().copied()).map(|unit| unit.unwrap_or('\u{fffd}')).collect();
        let start = decoded.iter().position(|&c| c > ' ').unwrap_or(decoded.len());
        let end = decoded.iter().rposition(|&c| c > ' ').map_or(start, |at| at + 1);
        let input: Vec<char> = decoded[start..end].iter().copied().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
        parse_chars(&input, &base())
    }

    fn is_special(&self) -> bool {
        is_special_scheme(&self.scheme)
    }

    /// `url.protocol` without its `:`.
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// `url.protocol`.
    pub fn protocol(&self) -> String {
        format!("{}:", self.scheme)
    }

    /// `url.origin === 'https://devryan.invalid'`. Only a tuple origin can equal it, and only an https URL whose host
    /// is that domain and whose port is the default one has that tuple (a `blob:` URL can carry it too, but only
    /// with an opaque path, which never reads as `/api/fs/raw`, the one place this test matters).
    pub fn is_base_origin(&self) -> bool {
        self.scheme == "https" && self.host.as_deref() == Some("devryan.invalid") && self.port.is_none()
    }

    /// `url.pathname`.
    pub fn pathname(&self) -> String {
        match &self.path {
            Path::Opaque(path) => path.clone(),
            Path::List(segments) => segments.iter().fold(String::new(), |mut out, segment| {
                out.push('/');
                out.push_str(segment);
                out
            }),
        }
    }

    /// `url.searchParams.get(name)`: the query read as application/x-www-form-urlencoded (`+` as a space, then
    /// percent-decoded bytes read as UTF-8 with U+FFFD for invalid sequences).
    pub fn search_param(&self, name: &str) -> Option<String> {
        let query = self.query.as_deref()?;
        let decode = |text: &str| {
            let spaced: Vec<u8> = text.bytes().map(|byte| if byte == b'+' { b' ' } else { byte }).collect();
            String::from_utf8_lossy(&percent_decode(&spaced)).into_owned()
        };
        query.split('&').filter(|sequence| !sequence.is_empty()).find_map(|sequence| {
            let (key, value) = sequence.split_once('=').unwrap_or((sequence, ""));
            (decode(key) == name).then(|| decode(value))
        })
    }

    /// `url.href`.
    pub fn href(&self) -> String {
        let mut out = self.href_without_fragment();
        if let Some(fragment) = &self.fragment {
            out.push('#');
            out.push_str(fragment);
        }
        out
    }

    /// `url.href` after `url.hash = ''` (for a URL with a hierarchical path; an opaque path's trailing spaces would
    /// also be stripped by the setter, which never runs on such a URL here).
    pub fn href_without_fragment(&self) -> String {
        let mut out = self.protocol();
        if let Some(host) = &self.host {
            out.push_str("//");
            if !self.username.is_empty() || !self.password.is_empty() {
                out.push_str(&self.username);
                if !self.password.is_empty() {
                    out.push(':');
                    out.push_str(&self.password);
                }
                out.push('@');
            }
            out.push_str(host);
            if let Some(port) = self.port {
                out.push(':');
                out.push_str(&port.to_string());
            }
        } else if let Path::List(segments) = &self.path
            && segments.len() > 1
            && segments[0].is_empty()
        {
            out.push_str("/.");
        }
        out.push_str(&self.pathname());
        if let Some(query) = &self.query {
            out.push('?');
            out.push_str(query);
        }
        out
    }

    fn shorten_path(&mut self) {
        let file = self.scheme == "file";
        if let Path::List(segments) = &mut self.path {
            if file && segments.len() == 1 && is_normalized_windows_drive_letter(&segments[0]) {
                return;
            }
            segments.pop();
        }
    }

    fn push_segment(&mut self, segment: String) {
        if let Path::List(segments) = &mut self.path {
            segments.push(segment);
        }
    }

    fn path_is_empty(&self) -> bool {
        matches!(&self.path, Path::List(segments) if segments.is_empty())
    }
}

/// The basic URL parser (no state override) over the preprocessed input.
fn parse_chars(input: &[char], base: &Url) -> Option<Url> {
    let mut url = Url {
        scheme: String::new(),
        username: String::new(),
        password: String::new(),
        host: None,
        port: None,
        path: Path::List(Vec::new()),
        query: None,
        fragment: None,
    };
    let mut state = State::SchemeStart;
    let mut buffer = String::new();
    let (mut at_sign_seen, mut inside_brackets, mut password_token_seen) = (false, false, false);
    let len = input.len() as isize;
    let mut pointer: isize = 0;
    let at = |index: isize| -> Option<char> { usize::try_from(index).ok().and_then(|index| input.get(index).copied()) };
    loop {
        let c = at(pointer);
        let next = at(pointer + 1);
        match state {
            State::SchemeStart => match c {
                Some(letter) if letter.is_ascii_alphabetic() => {
                    buffer.push(letter.to_ascii_lowercase());
                    state = State::Scheme;
                }
                _ => {
                    state = State::NoScheme;
                    pointer -= 1;
                }
            },
            State::Scheme => match c {
                Some(code) if code.is_ascii_alphanumeric() || matches!(code, '+' | '-' | '.') => buffer.push(code.to_ascii_lowercase()),
                Some(':') => {
                    url.scheme = std::mem::take(&mut buffer);
                    if url.scheme == "file" {
                        state = State::File;
                    } else if url.is_special() && base.scheme == url.scheme {
                        state = State::SpecialRelativeOrAuthority;
                    } else if url.is_special() {
                        state = State::SpecialAuthoritySlashes;
                    } else if next == Some('/') {
                        state = State::PathOrAuthority;
                        pointer += 1;
                    } else {
                        url.path = Path::Opaque(String::new());
                        state = State::OpaquePath;
                    }
                }
                _ => {
                    buffer.clear();
                    state = State::NoScheme;
                    pointer = -1;
                }
            },
            // The base is never an opaque path nor a file URL.
            State::NoScheme => {
                state = State::Relative;
                pointer -= 1;
            }
            State::SpecialRelativeOrAuthority => {
                if c == Some('/') && next == Some('/') {
                    state = State::SpecialAuthorityIgnoreSlashes;
                    pointer += 1;
                } else {
                    state = State::Relative;
                    pointer -= 1;
                }
            }
            State::PathOrAuthority => {
                if c == Some('/') {
                    state = State::Authority;
                } else {
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::Relative => {
                url.scheme.clone_from(&base.scheme);
                if c == Some('/') || (url.is_special() && c == Some('\\')) {
                    state = State::RelativeSlash;
                } else {
                    url.username.clone_from(&base.username);
                    url.password.clone_from(&base.password);
                    url.host.clone_from(&base.host);
                    url.port = base.port;
                    url.path = base.path.clone();
                    url.query.clone_from(&base.query);
                    match c {
                        Some('?') => {
                            url.query = Some(String::new());
                            state = State::Query;
                        }
                        Some('#') => {
                            url.fragment = Some(String::new());
                            state = State::Fragment;
                        }
                        Some(_) => {
                            url.query = None;
                            url.shorten_path();
                            state = State::Path;
                            pointer -= 1;
                        }
                        None => {}
                    }
                }
            }
            State::RelativeSlash => {
                if url.is_special() && matches!(c, Some('/' | '\\')) {
                    state = State::SpecialAuthorityIgnoreSlashes;
                } else if c == Some('/') {
                    state = State::Authority;
                } else {
                    url.username.clone_from(&base.username);
                    url.password.clone_from(&base.password);
                    url.host.clone_from(&base.host);
                    url.port = base.port;
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::SpecialAuthoritySlashes => {
                state = State::SpecialAuthorityIgnoreSlashes;
                if c == Some('/') && next == Some('/') {
                    pointer += 1;
                } else {
                    pointer -= 1;
                }
            }
            State::SpecialAuthorityIgnoreSlashes => {
                if !matches!(c, Some('/' | '\\')) {
                    state = State::Authority;
                    pointer -= 1;
                }
            }
            State::Authority => {
                if c == Some('@') {
                    if at_sign_seen {
                        buffer.insert_str(0, "%40");
                    }
                    at_sign_seen = true;
                    for code in buffer.chars() {
                        if code == ':' && !password_token_seen {
                            password_token_seen = true;
                            continue;
                        }
                        let target = if password_token_seen { &mut url.password } else { &mut url.username };
                        push_encoded(target, code, in_userinfo_set);
                    }
                    buffer.clear();
                } else if matches!(c, None | Some('/' | '?' | '#')) || (url.is_special() && c == Some('\\')) {
                    if at_sign_seen && buffer.is_empty() {
                        return None;
                    }
                    pointer -= buffer.chars().count() as isize + 1;
                    buffer.clear();
                    state = State::Host;
                } else if let Some(code) = c {
                    buffer.push(code);
                }
            }
            State::Host => {
                if c == Some(':') && !inside_brackets {
                    if buffer.is_empty() {
                        return None;
                    }
                    url.host = Some(parse_host(&buffer, !url.is_special())?);
                    buffer.clear();
                    state = State::Port;
                } else if matches!(c, None | Some('/' | '?' | '#')) || (url.is_special() && c == Some('\\')) {
                    pointer -= 1;
                    if url.is_special() && buffer.is_empty() {
                        return None;
                    }
                    url.host = Some(parse_host(&buffer, !url.is_special())?);
                    buffer.clear();
                    state = State::PathStart;
                } else if let Some(code) = c {
                    if code == '[' {
                        inside_brackets = true;
                    }
                    if code == ']' {
                        inside_brackets = false;
                    }
                    buffer.push(code);
                }
            }
            State::Port => match c {
                Some(digit) if digit.is_ascii_digit() => buffer.push(digit),
                _ if matches!(c, None | Some('/' | '?' | '#')) || (url.is_special() && c == Some('\\')) => {
                    if !buffer.is_empty() {
                        let port = buffer.bytes().try_fold(0u32, |port, digit| {
                            let port = port * 10 + u32::from(digit - b'0');
                            (port <= 65535).then_some(port)
                        })?;
                        let port = u16::try_from(port).ok()?;
                        url.port = if default_port(&url.scheme) == Some(port) { None } else { Some(port) };
                        buffer.clear();
                    }
                    state = State::PathStart;
                    pointer -= 1;
                }
                _ => return None,
            },
            // The base is never a file URL.
            State::File => {
                url.scheme = "file".into();
                url.host = Some(String::new());
                if matches!(c, Some('/' | '\\')) {
                    state = State::FileSlash;
                } else {
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::FileSlash => {
                if matches!(c, Some('/' | '\\')) {
                    state = State::FileHost;
                } else {
                    state = State::Path;
                    pointer -= 1;
                }
            }
            State::FileHost => {
                if matches!(c, None | Some('/' | '\\' | '?' | '#')) {
                    pointer -= 1;
                    if is_windows_drive_letter(&buffer) {
                        // The Windows drive letter quirk: the buffer is not reset and becomes the first segment.
                        state = State::Path;
                    } else if buffer.is_empty() {
                        url.host = Some(String::new());
                        state = State::PathStart;
                    } else {
                        let host = parse_host(&buffer, false)?;
                        url.host = Some(if host == "localhost" { String::new() } else { host });
                        buffer.clear();
                        state = State::PathStart;
                    }
                } else if let Some(code) = c {
                    buffer.push(code);
                }
            }
            State::PathStart => {
                if url.is_special() {
                    state = State::Path;
                    if !matches!(c, Some('/' | '\\')) {
                        pointer -= 1;
                    }
                } else if c == Some('?') {
                    url.query = Some(String::new());
                    state = State::Query;
                } else if c == Some('#') {
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                } else if c.is_some() {
                    state = State::Path;
                    if c != Some('/') {
                        pointer -= 1;
                    }
                }
            }
            State::Path => {
                let slash = c == Some('/') || (url.is_special() && c == Some('\\'));
                if slash || matches!(c, None | Some('?' | '#')) {
                    if is_double_dot(&buffer) {
                        url.shorten_path();
                        if !slash {
                            url.push_segment(String::new());
                        }
                    } else if is_single_dot(&buffer) {
                        if !slash {
                            url.push_segment(String::new());
                        }
                    } else {
                        if url.scheme == "file" && url.path_is_empty() && is_windows_drive_letter(&buffer) {
                            buffer.pop();
                            buffer.push(':');
                        }
                        url.push_segment(std::mem::take(&mut buffer));
                    }
                    buffer.clear();
                    if c == Some('?') {
                        url.query = Some(String::new());
                        state = State::Query;
                    } else if c == Some('#') {
                        url.fragment = Some(String::new());
                        state = State::Fragment;
                    }
                } else if let Some(code) = c {
                    push_encoded(&mut buffer, code, in_path_set);
                }
            }
            State::OpaquePath => match c {
                Some('?') => {
                    url.query = Some(String::new());
                    state = State::Query;
                }
                Some('#') => {
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                }
                Some(code) => {
                    if let Path::Opaque(path) = &mut url.path {
                        push_encoded(path, code, in_c0_control_set);
                    }
                }
                None => {}
            },
            State::Query => match c {
                Some('#') => {
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                }
                Some(code) => {
                    let set = if url.is_special() { in_special_query_set } else { in_query_set };
                    if let Some(query) = &mut url.query {
                        push_encoded(query, code, set);
                    }
                }
                None => {}
            },
            State::Fragment => {
                if let (Some(code), Some(fragment)) = (c, &mut url.fragment) {
                    push_encoded(fragment, code, in_fragment_set);
                }
            }
        }
        if pointer >= len {
            break;
        }
        pointer += 1;
    }
    Some(url)
}

fn is_forbidden_host_code_point(c: char) -> bool {
    matches!(
        c,
        '\0' | '\t' | '\n' | '\r' | ' ' | '#' | '/' | ':' | '<' | '>' | '?' | '@' | '[' | '\\' | ']' | '^' | '|'
    )
}

fn is_forbidden_domain_code_point(c: char) -> bool {
    is_forbidden_host_code_point(c) || c < ' ' || c == '%' || c == '\u{7f}'
}

/// The host parser; the serialized host, `None` for failure.
fn parse_host(input: &str, is_opaque: bool) -> Option<String> {
    if let Some(rest) = input.strip_prefix('[') {
        let inner = rest.strip_suffix(']')?;
        let chars: Vec<char> = inner.chars().collect();
        return Some(format!("[{}]", serialize_ipv6(&parse_ipv6(&chars)?)));
    }
    if is_opaque {
        if input.chars().any(is_forbidden_host_code_point) {
            return None;
        }
        let mut out = String::with_capacity(input.len());
        for c in input.chars() {
            push_encoded(&mut out, c, in_c0_control_set);
        }
        return Some(out);
    }
    let domain = String::from_utf8_lossy(&percent_decode(input.as_bytes())).into_owned();
    let ascii = domain_to_ascii(&domain)?;
    if ends_in_number(&ascii) {
        return parse_ipv4(&ascii).map(|address| {
            let octets = address.to_be_bytes();
            format!("{}.{}.{}.{}", octets[0], octets[1], octets[2], octets[3])
        });
    }
    Some(ascii)
}

/// Domain to ASCII (beStrict false). An all-ASCII domain is lowercased, as Ada does (it does not look at `xn--`
/// labels); a non-ASCII one takes the module's named limit.
fn domain_to_ascii(domain: &str) -> Option<String> {
    let result = if domain.is_ascii() {
        domain.to_ascii_lowercase()
    } else {
        note_idna_limit();
        if domain.contains('\u{fffd}') {
            return None;
        }
        let mapped: String = domain.chars().map(map_compatibility).flat_map(char::to_lowercase).collect();
        let labels: Vec<String> = mapped
            .split('.')
            .map(|label| {
                if label.is_ascii() {
                    Some(label.to_string())
                } else {
                    punycode_encode(label).map(|code| format!("xn--{code}"))
                }
            })
            .collect::<Option<_>>()?;
        labels.join(".")
    };
    if result.is_empty() || result.chars().any(is_forbidden_domain_code_point) {
        return None;
    }
    Some(result)
}

/// The few UTS #46 mappings the limit keeps: the full stops mapped to `.`, the spaces mapped to U+0020 (which then
/// fails as a forbidden domain code point) and the fullwidth ASCII forms.
fn map_compatibility(c: char) -> char {
    match c {
        '\u{3002}' | '\u{ff61}' => '.',
        '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' => ' ',
        '\u{ff01}'..='\u{ff5e}' => char::from_u32(u32::from(c) - 0xfee0).unwrap_or(c),
        _ => c,
    }
}

/// RFC 3492 Punycode encoding of one label (`None` on overflow).
fn punycode_encode(label: &str) -> Option<String> {
    const BASE: u32 = 36;
    const T_MIN: u32 = 1;
    const T_MAX: u32 = 26;
    let digit = |value: u32| char::from(if value < 26 { b'a' + value as u8 } else { b'0' + (value - 26) as u8 });
    let adapt = |delta: u32, points: u32, first: bool| {
        let mut delta = if first { delta / 700 } else { delta / 2 };
        delta += delta / points;
        let mut k = 0;
        while delta > ((BASE - T_MIN) * T_MAX) / 2 {
            delta /= BASE - T_MIN;
            k += BASE;
        }
        k + (BASE - T_MIN + 1) * delta / (delta + 38)
    };
    let input: Vec<u32> = label.chars().map(u32::from).collect();
    let mut output: String = label.chars().filter(char::is_ascii).collect();
    let basic = output.len() as u32;
    let mut handled = basic;
    if basic > 0 {
        output.push('-');
    }
    let (mut n, mut delta, mut bias) = (128u32, 0u32, 72u32);
    while (handled as usize) < input.len() {
        let m = input.iter().copied().filter(|&code| code >= n).min()?;
        delta = delta.checked_add((m - n).checked_mul(handled + 1)?)?;
        n = m;
        for &code in &input {
            if code < n {
                delta = delta.checked_add(1)?;
            }
            if code == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = if k <= bias {
                        T_MIN
                    } else if k >= bias + T_MAX {
                        T_MAX
                    } else {
                        k - bias
                    };
                    if q < t {
                        break;
                    }
                    output.push(digit(t + (q - t) % (BASE - t)));
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                output.push(digit(q));
                bias = adapt(delta, handled + 1, handled == basic);
                delta = 0;
                handled += 1;
            }
        }
        delta = delta.checked_add(1)?;
        n += 1;
    }
    Some(output)
}

/// The IPv4 number parser: the value (saturated far above 2^32) or `None` for failure.
fn parse_ipv4_number(part: &str) -> Option<u64> {
    if part.is_empty() {
        return None;
    }
    let (digits, radix) = if part.len() >= 2 && (part.starts_with("0x") || part.starts_with("0X")) {
        (&part[2..], 16)
    } else if part.len() >= 2 && part.starts_with('0') {
        (&part[1..], 8)
    } else {
        (part, 10)
    };
    digits.chars().try_fold(0u64, |value, c| {
        c.to_digit(radix)
            .map(|digit| value.saturating_mul(u64::from(radix)).saturating_add(u64::from(digit)))
    })
}

fn ends_in_number(domain: &str) -> bool {
    let mut parts: Vec<&str> = domain.split('.').collect();
    if parts.last() == Some(&"") {
        if parts.len() == 1 {
            return false;
        }
        parts.pop();
    }
    let last = parts.last().copied().unwrap_or("");
    (!last.is_empty() && last.bytes().all(|byte| byte.is_ascii_digit())) || parse_ipv4_number(last).is_some()
}

fn parse_ipv4(domain: &str) -> Option<u32> {
    let mut parts: Vec<&str> = domain.split('.').collect();
    if parts.last() == Some(&"") && parts.len() > 1 {
        parts.pop();
    }
    if parts.len() > 4 {
        return None;
    }
    let numbers: Vec<u64> = parts.iter().map(|part| parse_ipv4_number(part)).collect::<Option<_>>()?;
    let (last, leading) = numbers.split_last()?;
    if leading.iter().any(|&number| number > 255) || *last >= 256u64.pow(5 - numbers.len() as u32) {
        return None;
    }
    let address = leading
        .iter()
        .enumerate()
        .fold(*last, |address, (index, &number)| address + number * 256u64.pow(3 - index as u32));
    u32::try_from(address).ok()
}

fn parse_ipv6(input: &[char]) -> Option<[u16; 8]> {
    let mut address = [0u16; 8];
    let mut piece_index = 0usize;
    let mut compress: Option<usize> = None;
    let mut pointer = 0usize;
    let at = |index: usize| input.get(index).copied();
    if at(pointer) == Some(':') {
        if at(pointer + 1) != Some(':') {
            return None;
        }
        pointer += 2;
        piece_index += 1;
        compress = Some(piece_index);
    }
    while at(pointer).is_some() {
        if piece_index == 8 {
            return None;
        }
        if at(pointer) == Some(':') {
            if compress.is_some() {
                return None;
            }
            pointer += 1;
            piece_index += 1;
            compress = Some(piece_index);
            continue;
        }
        let (mut value, mut length) = (0u32, 0usize);
        while length < 4 {
            let Some(digit) = at(pointer).and_then(|c| c.to_digit(16)) else { break };
            value = value * 16 + digit;
            pointer += 1;
            length += 1;
        }
        if at(pointer) == Some('.') {
            if length == 0 {
                return None;
            }
            pointer -= length;
            if piece_index > 6 {
                return None;
            }
            let mut numbers_seen = 0;
            while at(pointer).is_some() {
                let mut piece: Option<u32> = None;
                if numbers_seen > 0 {
                    if at(pointer) == Some('.') && numbers_seen < 4 {
                        pointer += 1;
                    } else {
                        return None;
                    }
                }
                at(pointer).filter(char::is_ascii_digit)?;
                while let Some(number) = at(pointer).and_then(|c| c.to_digit(10)) {
                    piece = match piece {
                        None => Some(number),
                        Some(0) => return None,
                        Some(piece) => Some(piece * 10 + number),
                    };
                    if piece > Some(255) {
                        return None;
                    }
                    pointer += 1;
                }
                address[piece_index] = address[piece_index].wrapping_mul(0x100).wrapping_add(piece.unwrap_or(0) as u16);
                numbers_seen += 1;
                if numbers_seen == 2 || numbers_seen == 4 {
                    piece_index += 1;
                }
            }
            if numbers_seen != 4 {
                return None;
            }
            break;
        } else if at(pointer) == Some(':') {
            pointer += 1;
            at(pointer)?;
        } else if at(pointer).is_some() {
            return None;
        }
        address[piece_index] = value as u16;
        piece_index += 1;
    }
    if let Some(compress) = compress {
        let mut swaps = piece_index - compress;
        piece_index = 7;
        while piece_index != 0 && swaps > 0 {
            address.swap(piece_index, compress + swaps - 1);
            piece_index -= 1;
            swaps -= 1;
        }
    } else if piece_index != 8 {
        return None;
    }
    Some(address)
}

fn serialize_ipv6(address: &[u16; 8]) -> String {
    // The first longest run of two or more zero pieces is compressed.
    let mut compress: Option<usize> = None;
    let mut best = 1;
    let mut index = 0;
    while index < 8 {
        if address[index] == 0 {
            let start = index;
            while index < 8 && address[index] == 0 {
                index += 1;
            }
            if index - start > best {
                best = index - start;
                compress = Some(start);
            }
        } else {
            index += 1;
        }
    }
    let mut out = String::new();
    let mut ignore_zero = false;
    for (index, &piece) in address.iter().enumerate() {
        if ignore_zero && piece == 0 {
            continue;
        }
        ignore_zero = false;
        if compress == Some(index) {
            out.push_str(if index == 0 { "::" } else { ":" });
            ignore_zero = true;
            continue;
        }
        out.push_str(&format!("{piece:x}"));
        if index != 7 {
            out.push(':');
        }
    }
    out
}
