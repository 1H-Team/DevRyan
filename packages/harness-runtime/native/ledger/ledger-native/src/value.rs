//! The values that cross the ledger's seam, as the worker holds them after
//! the line codec has decoded a message: JSON values, `undefined`, bytes
//! (`Buffer`), and the three things only the wire markers carry (a host
//! function, a result stream, an `Error`). `Unsupported` stands for a tagged
//! `Map`, `Set`, `Date` or `BigInt`, which the native ledger refuses
//! (`mutation_wire_type`) where the JavaScript would accept them.
//!
//! The JavaScript conversions the worker applies to such values (`ToNumber`,
//! `ToString`, truthiness, property reads, `SameValueZero` map keys) are here
//! too, so every caller converts the same way.
#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::rc::Rc;

use ledger_core::js::{JsStr, array_index, number_to_string};

use crate::Ret;
use crate::js::Promise;

/// `JsStr::from(text)`, its units collected into a buffer of the right size
/// (a UTF-8 string has at least as many bytes as UTF-16 units) rather than
/// grown as they come.
pub fn js_str(text: &str) -> JsStr {
    let mut units = Vec::with_capacity(text.len());
    units.extend(text.encode_utf16());
    JsStr::from_units(units)
}

/// Whether `units` are `text`'s UTF-16 (`JsStr == str`): an ASCII `text`,
/// whose UTF-16 is its bytes widened, is compared by length first.
pub fn units_are(units: &[u16], text: &str) -> bool {
    // UTF-16 never has more units than UTF-8 has bytes, and as many only
    // for ASCII.
    match units.len().cmp(&text.len()) {
        std::cmp::Ordering::Greater => false,
        std::cmp::Ordering::Equal => {
            text.is_ascii()
                && units
                    .iter()
                    .zip(text.bytes())
                    .all(|(unit, byte)| *unit == u16::from(byte))
        }
        std::cmp::Ordering::Less => {
            !text.is_ascii() && units.iter().copied().eq(text.encode_utf16())
        }
    }
}

/// A JavaScript value at the seam.
#[derive(Clone, Default)]
pub enum W {
    #[default]
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(JsStr),
    Bytes(Rc<Vec<u8>>),
    Array(Vec<W>),
    Object(Obj),
    Function(Rc<Func>),
    Stream(Rc<dyn Stream>),
    Error(Rc<JsError>),
    Unsupported(&'static str),
}

/// How a function value is called: its arguments and the cause of the work.
pub type FuncCall = dyn Fn(Vec<W>, &W) -> Ret;

/// A function value: a host function of a call's input (calling it sends
/// `callback`) or a function the ledger made itself.
pub struct Func {
    /// `String(fn)`: the function's source text, as `ToString` reads it.
    pub source: &'static str,
    /// Calls it with the cause of the work in progress: what it returns (a
    /// value or a promise) or throws.
    pub call: Box<FuncCall>,
}

/// One step of an async iterator: `{done, value}` (the layer's
/// iterator result).
pub type IterStep = crate::agen::Step<W>;

/// An async iterable in a result (a receipt stream), pulled by the host.
pub trait Stream {
    /// `iterator.next()`.
    fn next(self: Rc<Self>) -> Promise<IterStep, W>;
    /// `iterator.return()`.
    fn finish(self: Rc<Self>) -> Promise<IterStep, W>;
}

/// An input stream as `for await` (and `pipeline`'s pump) iterates it: its
/// `next()` and `return()`; it has no `throw()`.
struct StreamIterator(Rc<dyn Stream>);

impl crate::agen::AsyncIterator<W, W> for StreamIterator {
    fn next(&self, _value: W) -> crate::agen::Call<W, W> {
        Ok(self.0.clone().next())
    }

    fn return_(&self, _value: W) -> Option<crate::agen::Call<W, W>> {
        Some(Ok(self.0.clone().finish()))
    }

    fn throw_(&self, _reason: W) -> Option<crate::agen::Call<W, W>> {
        None
    }
}

/// `stream[Symbol.asyncIterator]()`: the stream itself, as an async iterator.
pub fn stream_iterator(stream: Rc<dyn Stream>) -> Rc<dyn crate::agen::AsyncIterator<W, W>> {
    Rc::new(StreamIterator(stream))
}

/// An async generator in a result: the host's pulls are its `next()` and
/// `return()`.
impl Stream for crate::agen::AsyncGen<W, W> {
    fn next(self: Rc<Self>) -> Promise<IterStep, W> {
        crate::agen::AsyncGen::next(&self, W::Undefined)
    }

    fn finish(self: Rc<Self>) -> Promise<IterStep, W> {
        self.return_(crate::js::Resolution::Value(W::Undefined))
    }
}

/// Electron's V8 frame rule for `yield v` (`agen::YieldFrame`): a
/// primitive (`bigint` included) or a plain object without an own `then`
/// loses the frame; a `Buffer`, an array, a function, a stream, an `Error`,
/// a `Date`, a `Map` or a `Set` keeps it. A plain object V8 would hold in
/// dictionary mode keeps it too, which a `W` cannot tell (documented).
impl crate::agen::YieldFrame for W {
    fn loses_frame_when_yielded(&self) -> bool {
        match self {
            W::Undefined | W::Null | W::Bool(_) | W::Number(_) | W::String(_) => true,
            W::Object(object) => object.get("then").is_none(),
            W::Unsupported(kind) => *kind == "bigint",
            W::Bytes(_) | W::Array(_) | W::Function(_) | W::Stream(_) | W::Error(_) => false,
        }
    }
}

/// The fields of an `Error` the seam carries, in the order the worker reads
/// them (`session-mutation-wire.js` `ERROR_FIELDS`).
pub const ERROR_FIELDS: [&str; 6] = [
    "code",
    "status",
    "committed",
    "rollbackFailed",
    "retryable",
    "reason",
];

/// An `Error` (or `AggregateError` when `errors` is set). `fields` are the
/// assigned own properties, in assignment order; `stack` is kept as decoded
/// but never encoded (the host keeps its own).
#[derive(Clone)]
pub struct JsError {
    pub name: JsStr,
    pub message: JsStr,
    pub stack: Option<JsStr>,
    pub fields: Vec<(&'static str, W)>,
    pub errors: Option<Vec<W>>,
    pub cause: Option<W>,
}

impl JsError {
    /// `new Error(message)` (or another constructor's name).
    pub fn new(name: &str, message: &str) -> JsError {
        JsError {
            name: JsStr::from(name),
            message: JsStr::from(message),
            stack: None,
            fields: Vec::new(),
            errors: None,
            cause: None,
        }
    }

    pub fn field(&self, name: &str) -> Option<&W> {
        self.fields
            .iter()
            .find(|(field, _)| *field == name)
            .map(|(_, value)| value)
    }

    /// `error[field] = value`: keeps the first position of a field set twice.
    pub fn set_field(&mut self, name: &'static str, value: W) {
        match self.fields.iter_mut().find(|(field, _)| *field == name) {
            Some(slot) => slot.1 = value,
            None => self.fields.push((name, value)),
        }
    }
}

/// `Object.assign(new Error(code), { code })`, the worker's own failures.
pub fn code_error(code: &str) -> W {
    let mut error = JsError::new("Error", code);
    error.set_field("code", W::string(code));
    W::Error(Rc::new(error))
}

/// `Object.assign(new Error(message), { code, status })`.
pub fn status_error(code: &str, status: f64) -> JsError {
    let mut error = JsError::new("Error", code);
    error.set_field("code", W::string(code));
    error.set_field("status", W::Number(status));
    error
}

/// A plain object's own properties in V8's order: canonical array indices
/// ascending first, then the other keys in insertion order.
///
/// The properties are shared between clones and copied on the first write
/// to a shared one (`Rc::make_mut`), so a clone is a value copy as before,
/// without copying the properties until one side changes them.
#[derive(Clone, Default)]
pub struct Obj(Rc<Vec<(JsStr, W)>>);

impl Obj {
    pub fn new() -> Obj {
        Obj(Rc::new(Vec::new()))
    }

    /// `object[key] = value` for a data property.
    pub fn set(&mut self, key: JsStr, value: W) {
        let entries = Rc::make_mut(&mut self.0);
        if let Some(index) = array_index(key.units()) {
            let mut at = 0;
            while at < entries.len() {
                match array_index(entries[at].0.units()) {
                    Some(existing) if existing == index => {
                        entries[at].1 = value;
                        return;
                    }
                    Some(existing) if existing < index => at += 1,
                    _ => break,
                }
            }
            entries.insert(at, (key, value));
            return;
        }
        match entries.iter_mut().find(|(existing, _)| *existing == key) {
            Some(slot) => slot.1 = value,
            None => entries.push((key, value)),
        }
    }

    pub fn put(&mut self, key: &str, value: W) {
        self.set(js_str(key), value);
    }

    /// A literal object, keys in this order.
    pub fn with(entries: Vec<(&str, W)>) -> Obj {
        // Distinct keys of which none can be an array index (every index is
        // all digits) are kept by `set` in insertion order: as they are.
        let plain = entries.iter().enumerate().all(|(at, (key, _))| {
            let digits = !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit());
            !digits && entries[..at].iter().all(|(earlier, _)| earlier != key)
        });
        if plain {
            return Obj(Rc::new(
                entries
                    .into_iter()
                    .map(|(key, value)| (js_str(key), value))
                    .collect(),
            ));
        }
        let mut object = Obj::new();
        for (key, value) in entries {
            object.put(key, value);
        }
        object
    }

    pub fn get(&self, key: &str) -> Option<&W> {
        // The key's UTF-16 is compared in place, not built first.
        self.0
            .iter()
            .find(|(existing, _)| units_are(existing.units(), key))
            .map(|(_, value)| value)
    }

    pub fn get_js(&self, key: &JsStr) -> Option<&W> {
        self.0
            .iter()
            .find(|(existing, _)| existing == key)
            .map(|(_, value)| value)
    }

    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn iter(&self) -> impl Iterator<Item = &(JsStr, W)> {
        self.0.iter()
    }

    /// The properties in order.
    pub fn entries(&self) -> &[(JsStr, W)] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether both share their properties (a clone not yet written to).
    pub fn shares(&self, other: &Obj) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// Whether `a` and `b` are the same JSON value: the same primitives (a
/// number by its bits), strings and bytes, arrays item for item, objects
/// key for key in order (at once when they share their properties). A
/// function, stream, error or unsupported value is never the same as
/// anything, so equal values always convert alike.
pub fn same_json(a: &W, b: &W) -> bool {
    match (a, b) {
        (W::Undefined, W::Undefined) | (W::Null, W::Null) => true,
        (W::Bool(a), W::Bool(b)) => a == b,
        (W::Number(a), W::Number(b)) => a.to_bits() == b.to_bits(),
        (W::String(a), W::String(b)) => a.units() == b.units(),
        (W::Bytes(a), W::Bytes(b)) => a == b,
        (W::Array(a), W::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_json(a, b))
        }
        (W::Object(a), W::Object(b)) => {
            a.shares(b)
                || (a.len() == b.len()
                    && a.iter().zip(b.iter()).all(|((key_a, a), (key_b, b))| {
                        key_a.units() == key_b.units() && same_json(a, b)
                    }))
        }
        _ => false,
    }
}

impl std::fmt::Debug for W {
    /// The value as the line codec writes it.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match crate::codec::encode_line(self) {
            Ok(line) => formatter.write_str(String::from_utf8_lossy(&line).trim_end()),
            Err(_) => formatter.write_str("<unencodable>"),
        }
    }
}

/// `undefined`, where a borrowed read finds nothing.
pub const UNDEFINED: &W = &W::Undefined;

impl W {
    pub fn string(text: &str) -> W {
        W::String(js_str(text))
    }

    pub fn object(entries: Vec<(&str, W)>) -> W {
        W::Object(Obj::with(entries))
    }

    /// [`W::object`] of a literal with distinct keys none of which can be
    /// an array index (debug builds check it): its properties in this
    /// order, as `set` would keep them, without a list made first.
    pub fn literal<const N: usize>(entries: [(&str, W); N]) -> W {
        debug_assert!(entries.iter().enumerate().all(|(at, (key, _))| {
            array_index(js_str(key).units()).is_none()
                && entries[..at].iter().all(|(earlier, _)| earlier != key)
        }));
        W::Object(Obj(Rc::new(
            entries
                .into_iter()
                .map(|(key, value)| (js_str(key), value))
                .collect(),
        )))
    }

    pub fn as_object(&self) -> Option<&Obj> {
        match self {
            W::Object(object) => Some(object),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&JsStr> {
        match self {
            W::String(text) => Some(text),
            _ => None,
        }
    }

    pub fn is_undefined(&self) -> bool {
        matches!(self, W::Undefined)
    }

    /// `value?.[key]` for the property reads the worker makes: own data of a
    /// plain object, the fields of an `Error`; `undefined` elsewhere (no
    /// such read reaches `Object.prototype`).
    pub fn get(&self, key: &str) -> W {
        match self {
            W::Object(object) => object.get(key).cloned().unwrap_or(W::Undefined),
            W::Error(error) => match key {
                "name" => W::String(error.name.clone()),
                "message" => W::String(error.message.clone()),
                "stack" => error.stack.clone().map(W::String).unwrap_or(W::Undefined),
                "errors" => error.errors.clone().map(W::Array).unwrap_or(W::Undefined),
                "cause" => error.cause.clone().unwrap_or(W::Undefined),
                _ => error.field(key).cloned().unwrap_or(W::Undefined),
            },
            _ => W::Undefined,
        }
    }

    /// [`W::get`] borrowed where a plain object holds the property (a read
    /// that only compares or converts needs no copy); anything else as
    /// `get` makes it.
    pub fn get_ref(&self, key: &str) -> Cow<'_, W> {
        match self {
            W::Object(object) => Cow::Borrowed(object.get(key).unwrap_or(UNDEFINED)),
            other => Cow::Owned(other.get(key)),
        }
    }

    /// Whether any part of the value is a refused tagged type.
    pub fn has_unsupported(&self) -> bool {
        let mut stack = vec![self];
        while let Some(item) = stack.pop() {
            match item {
                W::Unsupported(_) => return true,
                W::Array(items) => stack.extend(items.iter()),
                W::Object(object) => stack.extend(object.iter().map(|(_, value)| value)),
                _ => {}
            }
        }
        false
    }
}

/// JavaScript truthiness.
pub fn truthy(value: &W) -> bool {
    match value {
        W::Undefined | W::Null => false,
        W::Bool(value) => *value,
        W::Number(value) => !(value.is_nan() || *value == 0.0),
        W::String(text) => !text.is_empty(),
        _ => true,
    }
}

/// `String(value)`.
pub fn to_js_string(value: &W) -> JsStr {
    let mut out = JsStr::new();
    write_js_string(value, &mut out, 0);
    out
}

fn write_js_string(value: &W, out: &mut JsStr, depth: usize) {
    match value {
        W::Undefined => out.push_str("undefined"),
        W::Null => out.push_str("null"),
        W::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        W::Number(value) => out.push_str(&number_to_string(*value)),
        W::String(text) => out.push_units(text.units()),
        W::Bytes(bytes) => out.push_units(JsStr::from_utf8_lossy(bytes).units()),
        W::Array(items) => {
            // join(','): null and undefined elements are empty. A cycle is
            // impossible in a decoded value; the depth bound keeps it total.
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(",");
                }
                if depth < 1024 && !matches!(item, W::Undefined | W::Null) {
                    write_js_string(item, out, depth + 1);
                }
            }
        }
        W::Object(_) => out.push_str("[object Object]"),
        W::Function(func) => out.push_str(func.source),
        W::Stream(_) => out.push_str("[object AsyncGenerator]"),
        W::Error(error) => {
            // Error.prototype.toString.
            if error.name.is_empty() {
                out.push_units(error.message.units());
            } else if error.message.is_empty() {
                out.push_units(error.name.units());
            } else {
                out.push_units(error.name.units());
                out.push_str(": ");
                out.push_units(error.message.units());
            }
        }
        W::Unsupported(kind) => out.push_str(kind),
    }
}

/// `Number(value)`.
pub fn to_number(value: &W) -> f64 {
    match value {
        W::Undefined => f64::NAN,
        W::Null => 0.0,
        W::Bool(value) => f64::from(u8::from(*value)),
        W::Number(value) => *value,
        W::String(text) => string_to_number(text.units()),
        W::Unsupported(_) => f64::NAN,
        other => string_to_number(to_js_string(other).units()),
    }
}

fn is_js_whitespace(unit: u16) -> bool {
    matches!(
        unit,
        0x09 | 0x0a | 0x0b | 0x0c | 0x0d | 0x20 | 0xa0 | 0x1680 | 0x2000
            ..=0x200a | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff
    )
}

/// ECMAScript `StringToNumber`.
pub fn string_to_number(units: &[u16]) -> f64 {
    let start = units.iter().position(|unit| !is_js_whitespace(*unit));
    let Some(start) = start else { return 0.0 };
    let end = units
        .iter()
        .rposition(|unit| !is_js_whitespace(*unit))
        .map_or(start, |end| end + 1);
    // Digits alone (a size, a count): the integer they write, exact below
    // 2^53 as the parse below gives it, without decoding the text first.
    let trimmed = &units[start..end];
    if trimmed.len() <= 15
        && trimmed
            .iter()
            .all(|unit| (u16::from(b'0')..=u16::from(b'9')).contains(unit))
    {
        let whole = trimmed.iter().fold(0u64, |value, unit| {
            value * 10 + u64::from(*unit - u16::from(b'0'))
        });
        return whole as f64;
    }
    let Ok(text) = String::from_utf16(trimmed) else {
        return f64::NAN;
    };
    let bytes = text.as_bytes();
    let radix = match bytes {
        [b'0', b'x' | b'X', ..] => Some(16),
        [b'0', b'o' | b'O', ..] => Some(8),
        [b'0', b'b' | b'B', ..] => Some(2),
        _ => None,
    };
    if let Some(radix) = radix {
        let digits = &text[2..];
        if digits.is_empty() {
            return f64::NAN;
        }
        let mut value = 0.0f64;
        for character in digits.chars() {
            let Some(digit) = character.to_digit(radix) else {
                return f64::NAN;
            };
            value = value * f64::from(radix) + f64::from(digit);
        }
        return value;
    }
    let (sign, body) = match bytes.first() {
        Some(b'+') => (1.0, &text[1..]),
        Some(b'-') => (-1.0, &text[1..]),
        _ => (1.0, &text[..]),
    };
    if body == "Infinity" {
        return sign * f64::INFINITY;
    }
    if !decimal_literal(body.as_bytes()) {
        return f64::NAN;
    }
    // Validated StrUnsignedDecimalLiteral: Rust's parser rounds correctly.
    body.parse::<f64>().map_or(f64::NAN, |value| sign * value)
}

/// `StrUnsignedDecimalLiteral` without `Infinity`.
fn decimal_literal(bytes: &[u8]) -> bool {
    let mut at = 0;
    let digits = |at: &mut usize| {
        let from = *at;
        while *at < bytes.len() && bytes[*at].is_ascii_digit() {
            *at += 1;
        }
        *at - from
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

/// `Math.max(a, b)`: NaN wins, `+0` over `-0`.
pub fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() { b } else { a }
    } else {
        a.max(b)
    }
}

/// `Math.min(a, b)`: NaN wins, `-0` over `+0`.
pub fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() { a } else { b }
    } else {
        a.min(b)
    }
}

/// `Number.isSafeInteger(value)`.
pub fn is_safe_integer(value: &W) -> bool {
    matches!(value, W::Number(n) if n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0)
}

/// A `Map` key by `SameValueZero`: primitives by value; anything else is
/// an object, equal only to itself, which no later message can name.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Key {
    Undefined,
    Null,
    Bool(bool),
    Number(u64),
    NaN,
    String(JsStr),
    Object(u64),
}

impl Key {
    /// The key of `value`, or `None` for an object (no lookup can match it).
    pub fn of(value: &W) -> Option<Key> {
        Some(match value {
            W::Undefined => Key::Undefined,
            W::Null => Key::Null,
            W::Bool(value) => Key::Bool(*value),
            W::Number(value) if value.is_nan() => Key::NaN,
            // -0 and +0 are one key.
            W::Number(value) => Key::Number((*value + 0.0).to_bits()),
            W::String(text) => Key::String(text.clone()),
            _ => return None,
        })
    }

    /// The key a `Map.set(value, ...)` uses: an object gets a fresh identity.
    pub fn insert_key(value: &W, fresh: &mut u64) -> Key {
        Key::of(value).unwrap_or_else(|| {
            *fresh += 1;
            Key::Object(*fresh)
        })
    }
}

/// `Object.entries(value)` for the values JSON and the codec produce.
pub fn own_entries(value: &W) -> Vec<(JsStr, W)> {
    match value {
        W::Object(object) => object.iter().cloned().collect(),
        W::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (JsStr::from(index.to_string()), item.clone()))
            .collect(),
        W::String(text) => text
            .units()
            .iter()
            .enumerate()
            .map(|(index, unit)| {
                (
                    JsStr::from(index.to_string()),
                    W::String(JsStr::from_units(vec![*unit])),
                )
            })
            .collect(),
        W::Bytes(bytes) => bytes
            .iter()
            .enumerate()
            .map(|(index, byte)| (JsStr::from(index.to_string()), W::Number(f64::from(*byte))))
            .collect(),
        W::Error(error) => error
            .fields
            .iter()
            .map(|(field, value)| (JsStr::from(*field), value.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_conversion_follows_string_to_number() {
        let cases: [(&str, f64); 14] = [
            ("", 0.0),
            ("  12  ", 12.0),
            ("0x10", 16.0),
            ("0b11", 3.0),
            ("0o17", 15.0),
            ("-Infinity", f64::NEG_INFINITY),
            ("1e3", 1000.0),
            (".5", 0.5),
            ("5.", 5.0),
            ("\u{feff}7\u{3000}", 7.0),
            ("1_000", f64::NAN),
            ("inf", f64::NAN),
            ("-0x10", f64::NAN),
            ("e5", f64::NAN),
        ];
        for (text, expected) in cases {
            let got = to_number(&W::string(text));
            assert!(
                got == expected || (got.is_nan() && expected.is_nan()),
                "{text:?} -> {got}"
            );
        }
        assert!(to_number(&W::string("-0")).is_sign_negative());
        assert_eq!(to_number(&W::Array(vec![W::Number(5.0)])), 5.0);
        assert_eq!(to_number(&W::Array(vec![])), 0.0);
        assert!(to_number(&W::Array(vec![W::Number(1.0), W::Number(2.0)])).is_nan());
    }

    #[test]
    fn a_clone_is_a_copy_that_each_side_changes_alone() {
        let mut original = Obj::with(vec![("a", W::Number(1.0)), ("1", W::Null)]);
        let mut copy = original.clone();
        copy.put("a", W::Number(2.0));
        copy.put("0", W::Bool(true));
        original.put("b", W::Null);
        let keys = |object: &Obj| {
            object
                .iter()
                .map(|(key, _)| key.to_string_lossy())
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(&original), ["1", "a", "b"]);
        assert_eq!(keys(&copy), ["0", "1", "a"]);
        assert!(matches!(original.get("a"), Some(W::Number(n)) if *n == 1.0));
        assert!(matches!(copy.get("a"), Some(W::Number(n)) if *n == 2.0));
    }

    #[test]
    fn strings_are_made_as_from_makes_them() {
        for text in ["", "key", "é😀\u{2028}", "a\u{0}b"] {
            assert_eq!(js_str(text), JsStr::from(text));
        }
    }

    #[test]
    fn objects_keep_v8_order() {
        let mut object = Obj::new();
        for key in ["b", "2", "a", "0", "10", "01", "b"] {
            object.put(key, W::Null);
        }
        let keys: Vec<String> = object
            .iter()
            .map(|(key, _)| key.to_string_lossy())
            .collect();
        assert_eq!(keys, ["0", "2", "10", "b", "a", "01"]);
    }

    /// `Obj::with`'s direct path and `W::literal` keep what setting the
    /// keys one by one keeps: index keys first and ascending, a repeated
    /// key in its first place with its last value.
    #[test]
    fn literals_keep_the_order_setting_gives() {
        let one_by_one = |entries: &[(&str, f64)]| {
            let mut object = Obj::new();
            for (key, value) in entries {
                object.put(key, W::Number(*value));
            }
            W::Object(object)
        };
        let cases: [&[(&str, f64)]; 7] = [
            &[("key", 1.0), ("oid", 2.0), ("size", 3.0)],
            &[("b", 1.0), ("1", 2.0), ("a", 3.0), ("0", 4.0)],
            &[("b", 1.0), ("a", 2.0), ("b", 3.0)],
            &[("", 1.0), ("01", 2.0), ("x", 3.0), ("4294967295", 4.0)],
            &[("4294967294", 1.0), ("7", 2.0)],
            &[("é", 1.0), ("😀", 2.0), ("é", 3.0)],
            &[],
        ];
        // The properties as the object holds them (`JSON.stringify` writes
        // them in this order; the codec's `Debug` would sort index keys).
        let held = |value: &W| match value {
            W::Object(object) => object
                .iter()
                .map(|(key, value)| (key.to_string_lossy(), to_number(value)))
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        for entries in cases {
            let with = W::Object(Obj::with(
                entries
                    .iter()
                    .map(|(key, value)| (*key, W::Number(*value)))
                    .collect(),
            ));
            assert_eq!(held(&with), held(&one_by_one(entries)), "{entries:?}");
        }
        let literal = W::literal([
            ("key", W::Number(1.0)),
            ("oid", W::Number(2.0)),
            ("size", W::Number(3.0)),
        ]);
        assert_eq!(held(&literal), held(&one_by_one(cases[0])));
    }

    /// A key read compares as `JsStr == str` does, ASCII or not, a lone
    /// surrogate included.
    #[test]
    fn key_reads_compare_as_utf16_equality() {
        let texts = [
            "", "a", "key", "keys", "kez", "Key", "é", "e", "😀", "a😀", "\u{0}", "path", "pat",
        ];
        let mut units: Vec<JsStr> = texts.iter().map(|text| js_str(text)).collect();
        units.push(JsStr::from_units(vec![0xd800]));
        units.push(JsStr::from_units(vec![0x61, 0xd83d]));
        for unit in &units {
            for text in texts {
                assert_eq!(
                    units_are(unit.units(), text),
                    *unit == *text,
                    "{unit:?} {text:?}"
                );
            }
        }
        let object = Obj::with(vec![("pat", W::Null), ("path", W::Bool(true))]);
        assert!(matches!(object.get("path"), Some(W::Bool(true))));
        assert!(matches!(
            W::Object(object).get_ref("path").as_ref(),
            W::Bool(true)
        ));
    }

    /// Digits alone convert as the general path converts them.
    #[test]
    fn digit_strings_convert_as_the_general_path() {
        let mut cases: Vec<String> = vec![
            "0".into(),
            "00".into(),
            "007".into(),
            "9".repeat(15),
            "9".repeat(16),
            "123456789012345".into(),
            "1234567890123456789".into(),
            " 42 ".into(),
            "\u{feff}12\u{3000}".into(),
        ];
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for length in 1..=17 {
            for _ in 0..40 {
                cases.push(
                    (0..length)
                        .map(|_| {
                            seed ^= seed << 13;
                            seed ^= seed >> 7;
                            seed ^= seed << 17;
                            char::from(b'0' + (seed % 10) as u8)
                        })
                        .collect(),
                );
            }
        }
        for text in cases {
            let digits = text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
            let expected: f64 = digits.parse().expect("digits");
            let got = string_to_number(js_str(&text).units());
            assert_eq!(got.to_bits(), expected.to_bits(), "{text:?}");
        }
    }

    /// `same_json` is structural equality, and never equal across kinds
    /// it cannot compare.
    #[test]
    fn same_json_is_structural() {
        let a = W::object(vec![("k", W::Array(vec![W::string("x"), W::Number(-0.0)]))]);
        let b = W::object(vec![("k", W::Array(vec![W::string("x"), W::Number(-0.0)]))]);
        assert!(same_json(&a, &b));
        assert!(same_json(&a, &a.clone()));
        let zero = W::object(vec![("k", W::Array(vec![W::string("x"), W::Number(0.0)]))]);
        assert!(!same_json(&a, &zero));
        let reordered = W::object(vec![("j", W::Null), ("k", W::Null)]);
        let ordered = W::object(vec![("k", W::Null), ("j", W::Null)]);
        assert!(!same_json(&reordered, &ordered));
        assert!(!same_json(
            &W::Error(Rc::new(JsError::new("Error", "e"))),
            &W::Error(Rc::new(JsError::new("Error", "e")))
        ));
        assert!(!same_json(&W::Null, &W::Undefined));
    }

    #[test]
    fn map_keys_are_same_value_zero() {
        assert_eq!(Key::of(&W::Number(0.0)), Key::of(&W::Number(-0.0)));
        assert_eq!(Key::of(&W::Number(f64::NAN)), Some(Key::NaN));
        assert_ne!(Key::of(&W::Number(1.0)), Key::of(&W::string("1")));
        assert_eq!(Key::of(&W::Array(vec![])), None);
    }
}
