//! The JavaScript the storage core is written in, for the values it reads:
//! `String(value || '')`, `Number(value)`, `String.prototype.trim`, the
//! regular expressions of `revisions.js`, `Buffer#toString('base64url')`,
//! and `path.posix` `relative` and `resolve` on JavaScript strings.
//!
//! Paths are JavaScript strings, which may hold lone surrogates; the
//! ledger's `path` module works on Rust text. [`to_path_text`] carries a
//! string into Rust text reversibly ([`from_path_text`] brings it back):
//! U+E000 is the escape, written twice for itself and followed by
//! U+E100 + (unit - 0xD800) for a lone surrogate. `path.posix` only ever
//! inspects `/` and `.` and keeps every segment verbatim, so the escapes go
//! through `join`, `normalize`, `relative` and `resolve` unchanged.
#![forbid(unsafe_code)]

use crate::path;
use ledger_core::js::{JsStr, number_to_string};

/// A value a caller passes, as far as the storage core reads it: the
/// primitives (`revisions.js` only ever applies `String(value || '')`,
/// `Number(value)` and `typeof` to them). Objects are not modelled.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(JsStr),
}

impl Input {
    /// `String(value || '')`.
    pub fn to_string_or_empty(&self) -> JsStr {
        match self {
            Input::Undefined | Input::Null | Input::Bool(false) => JsStr::from(""),
            Input::Bool(true) => JsStr::from("true"),
            Input::Number(n) if *n == 0.0 || n.is_nan() => JsStr::from(""),
            Input::Number(n) => JsStr::from(number_to_string(*n)),
            Input::String(text) => text.clone(),
        }
    }

    /// `Number(value)`.
    pub fn to_number(&self) -> f64 {
        match self {
            Input::Undefined => f64::NAN,
            Input::Null => 0.0,
            Input::Bool(value) => f64::from(u8::from(*value)),
            Input::Number(n) => *n,
            Input::String(text) => string_to_number(text.units()),
        }
    }
}

/// ECMAScript's WhiteSpace and LineTerminator code points (`trim`, and the
/// blanks `StringToNumber` ignores).
pub fn is_js_whitespace(unit: u16) -> bool {
    matches!(
        unit,
        0x09..=0x0d
            | 0x20
            | 0xa0
            | 0x1680
            | 0x2000..=0x200a
            | 0x2028
            | 0x2029
            | 0x202f
            | 0x205f
            | 0x3000
            | 0xfeff
    )
}

/// `String.prototype.trim`.
pub fn trim(units: &[u16]) -> &[u16] {
    let start = units.iter().position(|unit| !is_js_whitespace(*unit)).unwrap_or(units.len());
    let end = units.iter().rposition(|unit| !is_js_whitespace(*unit)).map_or(start, |at| at + 1);
    &units[start..end]
}

/// ECMAScript `StringToNumber`: blanks trimmed, empty is 0, `0x`/`0o`/`0b`
/// integers, `Infinity` with a sign, a decimal literal with a sign; NaN
/// for anything else (numeric separators included).
pub fn string_to_number(units: &[u16]) -> f64 {
    let text = trim(units);
    if text.is_empty() {
        return 0.0;
    }
    if text.iter().any(|unit| *unit > 0x7f) {
        return f64::NAN;
    }
    let ascii: String = text.iter().map(|unit| char::from(*unit as u8)).collect();
    let bytes = ascii.as_bytes();
    if bytes.len() > 2 && bytes[0] == b'0' {
        let radix_bits = match bytes[1] {
            b'x' | b'X' => Some(4),
            b'o' | b'O' => Some(3),
            b'b' | b'B' => Some(1),
            _ => None,
        };
        if let Some(bits) = radix_bits {
            return power_of_two_radix(&bytes[2..], bits);
        }
    }
    let (sign, body) = match bytes[0] {
        b'+' => (1.0, &ascii[1..]),
        b'-' => (-1.0, &ascii[1..]),
        _ => (1.0, &ascii[..]),
    };
    if body == "Infinity" {
        return sign * f64::INFINITY;
    }
    if !is_unsigned_decimal(body.as_bytes()) {
        return f64::NAN;
    }
    // A literal the grammar accepts is one Rust's correctly rounded parser accepts.
    body.parse::<f64>().map_or(f64::NAN, |value| sign * value)
}

/// `StrUnsignedDecimalLiteral` without `Infinity`.
fn is_unsigned_decimal(bytes: &[u8]) -> bool {
    let mut at = 0;
    let digits = |at: &mut usize| {
        let start = *at;
        while *at < bytes.len() && bytes[*at].is_ascii_digit() {
            *at += 1;
        }
        *at - start
    };
    let whole = digits(&mut at);
    let mut fraction = 0;
    if at < bytes.len() && bytes[at] == b'.' {
        at += 1;
        fraction = digits(&mut at);
    }
    if whole == 0 && fraction == 0 {
        return false;
    }
    if at < bytes.len() && (bytes[at] == b'e' || bytes[at] == b'E') {
        at += 1;
        if at < bytes.len() && (bytes[at] == b'+' || bytes[at] == b'-') {
            at += 1;
        }
        if digits(&mut at) == 0 {
            return false;
        }
    }
    at == bytes.len()
}

/// The value of a `0x`, `0o` or `0b` literal's digits, rounded to the
/// nearest double with ties to even, as V8 rounds them.
fn power_of_two_radix(digits: &[u8], bits_per_digit: u32) -> f64 {
    let radix = 1u32 << bits_per_digit;
    let mut bits: Vec<bool> = Vec::with_capacity(digits.len() * bits_per_digit as usize);
    for digit in digits {
        let Some(value) = char::from(*digit).to_digit(radix) else {
            return f64::NAN;
        };
        for shift in (0..bits_per_digit).rev() {
            bits.push(value >> shift & 1 == 1);
        }
    }
    let Some(first) = bits.iter().position(|bit| *bit) else {
        return 0.0;
    };
    let bits = &bits[first..];
    if bits.len() <= 53 {
        return bits.iter().fold(0u64, |acc, bit| acc << 1 | u64::from(*bit)) as f64;
    }
    let mut mantissa = bits[..53].iter().fold(0u64, |acc, bit| acc << 1 | u64::from(*bit));
    let half = bits[53];
    let sticky = bits[54..].iter().any(|bit| *bit);
    if half && (sticky || mantissa & 1 == 1) {
        mantissa += 1;
    }
    let exponent = (bits.len() - 53) as i32;
    if exponent > 1023 {
        return f64::INFINITY;
    }
    mantissa as f64 * 2f64.powi(exponent)
}

/// `sanitizePlanPathSegment(value)` of a string already made with
/// `String(value || '')`: trimmed; runs of `\` and `/`, then of `.`, then of
/// anything but `[A-Za-z0-9_-]` become `-`; runs of `-` become one; leading
/// and trailing `-` go. Code units, so a surrogate pair is one run.
pub fn sanitize_plan_path_segment(units: &[u16]) -> String {
    let mut out = String::new();
    for unit in trim(units) {
        let keep = matches!(*unit, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x5f);
        if keep {
            out.push(char::from(*unit as u8));
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_owned()
}

/// `normalizePath(value)` of `revisions.js`.
pub fn normalize_path(value: &Input) -> JsStr {
    let text = value.to_string_or_empty();
    let trimmed = trim(text.units());
    let mut units: Vec<u16> = trimmed
        .iter()
        .map(|unit| if *unit == u16::from(b'\\') { u16::from(b'/') } else { *unit })
        .collect();
    while units.last() == Some(&u16::from(b'/')) {
        units.pop();
    }
    if units.is_empty() && trimmed.first() == Some(&u16::from(b'/')) {
        return JsStr::from("/");
    }
    JsStr::from_units(units)
}

/// `createProjectIdFromPath(projectPath)` of a string.
pub fn create_project_id_from_path(project_path: &JsStr) -> String {
    let mut units: Vec<u16> = project_path
        .units()
        .iter()
        .map(|unit| if *unit == u16::from(b'\\') { u16::from(b'/') } else { *unit })
        .collect();
    while units.last() == Some(&u16::from(b'/')) {
        units.pop();
    }
    let chosen = if units.is_empty() { project_path.units() } else { &units[..] };
    let normalized = JsStr::from_units(trim(chosen).to_vec());
    if normalized.is_empty() {
        return String::new();
    }
    format!("path_{}", base64url(&normalized.to_utf8()))
}

/// `Buffer#toString('base64url')`: no padding.
pub fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let value = chunk.iter().enumerate().fold(0u32, |acc, (at, byte)| acc | u32::from(*byte) << (16 - 8 * at));
        for at in 0..=chunk.len() {
            out.push(char::from(ALPHABET[(value >> (18 - 6 * at) & 63) as usize]));
        }
    }
    out
}

/// `resolvePlanProjectStorageId(projectID)`: unchanged up to 255 code units,
/// else `path_sha256_<hex>` of its UTF-8.
pub fn resolve_plan_project_storage_id(project_id: &str) -> String {
    if project_id.encode_utf16().count() <= 255 {
        return project_id.to_owned();
    }
    format!("path_sha256_{}", crate::sha256::hex(&crate::sha256::digest(project_id.as_bytes())))
}

const ESCAPE: char = '\u{e000}';
const SURROGATE_BASE: u32 = 0xe100;

/// A JavaScript string as reversible Rust text (see the module notes).
pub fn to_path_text(text: &JsStr) -> String {
    let mut out = String::with_capacity(text.len());
    for unit in char::decode_utf16(text.units().iter().copied()) {
        match unit {
            Ok(ESCAPE) => {
                out.push(ESCAPE);
                out.push(ESCAPE);
            }
            Ok(other) => out.push(other),
            Err(lone) => {
                out.push(ESCAPE);
                let code = SURROGATE_BASE + u32::from(lone.unpaired_surrogate()) - 0xd800;
                out.push(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
            }
        }
    }
    out
}

/// The inverse of [`to_path_text`].
pub fn from_path_text(text: &str) -> JsStr {
    let mut units = Vec::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(next) = chars.next() {
        if next == ESCAPE {
            match chars.next() {
                Some(ESCAPE) | None => units.push(ESCAPE as u16),
                Some(code) => units.push((u32::from(code) - SURROGATE_BASE + 0xd800) as u16),
            }
        } else {
            let mut buffer = [0u16; 2];
            units.extend_from_slice(next.encode_utf16(&mut buffer));
        }
    }
    JsStr::from_units(units)
}

/// `path.posix.isAbsolute`.
pub fn is_absolute(text: &str) -> bool {
    text.starts_with('/')
}

/// `process.cwd()`.
fn cwd() -> String {
    std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "/".to_owned())
}

/// `path.posix.resolve(value)` of one argument.
pub fn resolve(value: &str) -> String {
    if !is_absolute(value) {
        let base = cwd();
        return if value.is_empty() {
            resolve(&base)
        } else {
            resolve(&format!("{base}/{value}"))
        };
    }
    let normalized = path::normalize(value);
    if normalized.len() > 1 && normalized.ends_with('/') {
        normalized[..normalized.len() - 1].to_owned()
    } else {
        normalized
    }
}

/// `path.posix.relative(from, to)` (Node's `lib/path.js`, on bytes: every
/// index it slices at is a `/` or an end, see the ledger's `path` module).
pub fn relative(from: &str, to: &str) -> String {
    if from == to {
        return String::new();
    }
    let from = resolve(from);
    let to = resolve(to);
    if from == to {
        return String::new();
    }
    let (from, to) = (from.as_bytes(), to.as_bytes());
    let from_start = 1;
    let from_end = from.len();
    let from_len = from_end - from_start;
    let to_start = 1;
    let to_len = to.len() - to_start;
    let length = from_len.min(to_len);
    let mut last_common_sep: isize = -1;
    let mut i = 0;
    while i < length {
        let code = from[from_start + i];
        if code != to[to_start + i] {
            break;
        } else if code == b'/' {
            last_common_sep = i as isize;
        }
        i += 1;
    }
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    if i == length {
        if to_len > length {
            if to[to_start + i] == b'/' {
                return text(&to[to_start + i + 1..]);
            }
            if i == 0 {
                return text(&to[to_start + i..]);
            }
        } else if from_len > length {
            if from[from_start + i] == b'/' {
                last_common_sep = i as isize;
            } else if i == 0 {
                last_common_sep = 0;
            }
        }
    }
    let mut out = String::new();
    let mut at = (from_start as isize + last_common_sep + 1) as usize;
    while at <= from_end {
        if at == from_end || from[at] == b'/' {
            out.push_str(if out.is_empty() { ".." } else { "/.." });
        }
        at += 1;
    }
    let tail_start = (to_start as isize + last_common_sep) as usize;
    format!("{out}{}", text(&to[tail_start..]))
}
