//! `JSON.parse(text)` without a reviver, as V8 runs it: the strict JSON
//! grammar over a JavaScript string (UTF-16 units; escapes may make lone
//! surrogates), every object key defined as an own property (`"__proto__"`
//! included, which JSON.parse never treats as the prototype), a repeated key
//! keeping its first place with the last value, and V8's property order
//! (array-index keys ascending, then insertion order). It runs with an
//! explicit stack, as V8's parser does, so nesting depth is bounded only by
//! memory.
//!
//! The error is only "it throws": the group never answers a parse error's text
//! (a body the parser refuses is answered by the edge; a data file that does
//! not parse is read as empty).

use devryan_config_text::value::{Graph, Val};

use crate::text::JsText;

/// `JSON.parse` threw (a SyntaxError).
#[derive(Debug, PartialEq, Eq)]
pub struct Thrown;

/// The length of the leading run of string units that need no decoding (not `"`, `\` or a control character),
/// tested sixteen units at a time (text::run_of; a local copy of that loop compiled to a unit-at-a-time scan, about
/// four times slower on long strings, BH13).
fn plain_run(units: &[u16]) -> usize {
    crate::text::run_of(units, |unit| unit >= 0x20 && unit != 0x22 && unit != 0x5c)
}

/// `text` in UTF-16 units.
const TEXT: [u16; 4] = [0x74, 0x65, 0x78, 0x74];

/// What the group's handlers read of a JSON request body: `JSON.parse(text)?.text` when it is a string.
/// `text_of_utf8(bytes)` gives the same answer as decoding `bytes` as UTF-8 (`buffer.toString('utf8')`, a
/// byte-order mark already removed by the caller) and running [`parse`], without building the value: the
/// JSON grammar is checked on the bytes (every structural character is ASCII, and a byte the decoding would
/// replace is never one), and only the top-level object's `text` members are decoded (the last one wins,
/// whatever its type, as JSON.parse keeps a repeated key's last value). `Ok(None)`: an array, or no string `text`.
pub fn text_of_utf8(bytes: &[u8]) -> Result<Option<Vec<u16>>, Thrown> {
    member_of_utf8(bytes, &TEXT, |parser| parser.string(true).map(Option::unwrap_or_default))
}

/// `JSON.parse(text)?.[key]` when it is a string, read from UTF-8 bytes as [`text_of_utf8`] reads `text`, the
/// string held as a [`JsText`]: UTF-8 when it is well-formed (decoded once, never as units), its units when an
/// escape leaves a lone surrogate in it (the string is then decoded again as units from its start, as
/// [`text_of_utf8`] decodes it).
pub fn string_member_utf8(bytes: &[u8], key: &[u16]) -> Result<Option<JsText>, Thrown> {
    member_of_utf8(bytes, key, |parser| parser.js_text())
}

/// The top-level object's last `key` member when it is a string, read by `read` (called at its opening quote).
fn member_of_utf8<V>(bytes: &[u8], key: &[u16], read: impl Fn(&mut Bytes<'_>) -> Result<V, Thrown>) -> Result<Option<V>, Thrown> {
    let mut parser = Bytes { bytes, at: 0 };
    // Container kinds, innermost last; `b'{'` frames expect a key after a comma.
    let mut stack: Vec<u8> = Vec::new();
    let mut text: Option<V> = None;
    let mut root_object = false;
    // Whether the value about to be read is the top-level object's `text` member, and whether one was read.
    let mut is_text = false;
    let mut seen_text = false;
    parser.space();
    loop {
        match parser.peek().ok_or(Thrown)? {
            b'{' => {
                parser.at += 1;
                if is_text {
                    text = None;
                }
                if stack.is_empty() {
                    root_object = true;
                }
                stack.push(b'{');
                parser.space();
                if parser.peek() == Some(b'}') {
                    parser.at += 1;
                    stack.pop();
                } else {
                    is_text = parser.key(stack.len() == 1, key)?;
                    continue;
                }
            }
            b'[' => {
                parser.at += 1;
                if is_text {
                    text = None;
                }
                stack.push(b'[');
                parser.space();
                if parser.peek() == Some(b']') {
                    parser.at += 1;
                    stack.pop();
                } else {
                    is_text = false;
                    continue;
                }
            }
            b'"' => {
                if is_text {
                    let value = read(&mut parser)?;
                    // The duplicate-key plant keeps a repeated key's first value.
                    if !(seen_text && crate::plant::on(crate::plant::Plant::DuplicateKeyFirstWins)) {
                        text = Some(value);
                    }
                } else {
                    parser.string(false)?;
                }
            }
            b't' => {
                parser.literal(b"true")?;
                if is_text {
                    text = None;
                }
            }
            b'f' => {
                parser.literal(b"false")?;
                if is_text {
                    text = None;
                }
            }
            b'n' => {
                parser.literal(b"null")?;
                if is_text {
                    text = None;
                }
            }
            _ => {
                parser.number()?;
                if is_text {
                    text = None;
                }
            }
        }
        // A value is complete: close every container it completes, or go on to the next member.
        loop {
            parser.space();
            let Some(&kind) = stack.last() else {
                return if parser.at == bytes.len() {
                    Ok(if root_object { text } else { None })
                } else {
                    Err(Thrown)
                };
            };
            match parser.peek() {
                Some(b',') => {
                    parser.at += 1;
                    parser.space();
                    seen_text |= is_text && stack.len() == 1;
                    is_text = if kind == b'{' { parser.key(stack.len() == 1, key)? } else { false };
                    break;
                }
                Some(b'}') if kind == b'{' => {
                    parser.at += 1;
                    stack.pop();
                }
                Some(b']') if kind == b'[' => {
                    parser.at += 1;
                    stack.pop();
                }
                _ => return Err(Thrown),
            }
        }
    }
}

struct Bytes<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Bytes<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn literal(&mut self, word: &[u8]) -> Result<(), Thrown> {
        if self.bytes.get(self.at..self.at + word.len()) == Some(word) {
            self.at += word.len();
            Ok(())
        } else {
            Err(Thrown)
        }
    }

    /// A member's key and its colon; true when it is the top-level object's `wanted`.
    fn key(&mut self, top: bool, wanted: &[u16]) -> Result<bool, Thrown> {
        if self.peek() != Some(b'"') {
            return Err(Thrown);
        }
        let key = self.string(top)?;
        self.space();
        if self.peek() != Some(b':') {
            return Err(Thrown);
        }
        self.at += 1;
        self.space();
        Ok(top && key.as_deref() == Some(wanted))
    }

    /// A string at `"`: checked, and decoded to units when `keep`.
    fn string(&mut self, keep: bool) -> Result<Option<Vec<u16>>, Thrown> {
        self.at += 1;
        let mut out: Vec<u16> = Vec::new();
        loop {
            let rest = &self.bytes[self.at..];
            let plain = crate::text::byte_run(rest, |byte| byte >= 0x20 && byte != b'"' && byte != b'\\');
            if keep {
                crate::text::push_utf8_units(&mut out, &rest[..plain]);
            }
            self.at += plain;
            match self.peek().ok_or(Thrown)? {
                b'"' => {
                    self.at += 1;
                    return Ok(keep.then_some(out));
                }
                b'\\' => {
                    self.at += 1;
                    let unit = match self.peek().ok_or(Thrown)? {
                        b'"' => 0x22,
                        b'\\' => 0x5c,
                        b'/' => 0x2f,
                        b'b' => 0x08,
                        b'f' => 0x0c,
                        b'n' => 0x0a,
                        b'r' => 0x0d,
                        b't' => 0x09,
                        b'u' => {
                            let digits = self.bytes.get(self.at + 1..self.at + 5).ok_or(Thrown)?;
                            let mut value = 0u16;
                            for digit in digits {
                                value = value * 16 + char::from(*digit).to_digit(16).ok_or(Thrown)? as u16;
                            }
                            self.at += 4;
                            value
                        }
                        _ => return Err(Thrown),
                    };
                    self.at += 1;
                    if keep {
                        out.push(unit);
                    }
                }
                _ => return Err(Thrown),
            }
        }
    }

    /// The four hex digits of a `\u` escape at `at`, as [`Bytes::string`] reads them.
    fn hex4(&self, at: usize) -> Option<u16> {
        let digits = self.bytes.get(at..at + 4)?;
        let mut value = 0u16;
        for digit in digits {
            value = value * 16 + char::from(*digit).to_digit(16)? as u16;
        }
        Some(value)
    }

    /// A string at `"`, checked and decoded as [`Bytes::string`] decodes it, held as UTF-8: runs of bytes are
    /// decoded as `buffer.toString('utf8')` decodes them (an invalid subpart as U+FFFD), escapes as characters,
    /// and a high surrogate's escape followed at once by a low surrogate's as their pair. An escape that leaves a
    /// lone surrogate (which UTF-8 cannot hold) has the string decoded again as units from its start.
    fn js_text(&mut self) -> Result<JsText, Thrown> {
        let start = self.at;
        self.at += 1;
        let mut out = String::new();
        loop {
            let rest = &self.bytes[self.at..];
            let plain = crate::text::byte_run(rest, |byte| byte >= 0x20 && byte != b'"' && byte != b'\\');
            out.push_str(&String::from_utf8_lossy(&rest[..plain]));
            self.at += plain;
            match self.peek().ok_or(Thrown)? {
                b'"' => {
                    self.at += 1;
                    return Ok(JsText::Utf8(out));
                }
                b'\\' => {
                    self.at += 1;
                    let unit = match self.peek().ok_or(Thrown)? {
                        b'"' => 0x22,
                        b'\\' => 0x5c,
                        b'/' => 0x2f,
                        b'b' => 0x08,
                        b'f' => 0x0c,
                        b'n' => 0x0a,
                        b'r' => 0x0d,
                        b't' => 0x09,
                        b'u' => {
                            let value = self.hex4(self.at + 1).ok_or(Thrown)?;
                            self.at += 4;
                            value
                        }
                        _ => return Err(Thrown),
                    };
                    self.at += 1;
                    let pair = (0xd800..=0xdbff).contains(&unit)
                        && self.bytes.get(self.at..self.at + 2) == Some(&b"\\u"[..])
                        && self.hex4(self.at + 2).is_some_and(|low| (0xdc00..=0xdfff).contains(&low));
                    let codepoint = if pair {
                        let low = self.hex4(self.at + 2).unwrap_or_default();
                        self.at += 6;
                        0x10000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(low) - 0xdc00)
                    } else {
                        u32::from(unit)
                    };
                    match char::from_u32(codepoint) {
                        Some(ch) => out.push(ch),
                        None => {
                            // A lone surrogate.
                            self.at = start;
                            return self.string(true).map(|units| JsText::Units(units.unwrap_or_default()));
                        }
                    }
                }
                _ => return Err(Thrown),
            }
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Result<(), Thrown> {
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        match self.peek() {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(Thrown),
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if self.digits() == 0 {
                return Err(Thrown);
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if self.digits() == 0 {
                return Err(Thrown);
            }
        }
        Ok(())
    }
}

enum Frame {
    Array(usize),
    Object(usize, Vec<u16>),
}

struct Parser<'a> {
    text: &'a [u16],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u16> {
        self.text.get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(0x20 | 0x09 | 0x0a | 0x0d)) {
            self.at += 1;
        }
    }

    fn expect(&mut self, unit: u8) -> Result<(), Thrown> {
        if self.peek() == Some(u16::from(unit)) {
            self.at += 1;
            Ok(())
        } else {
            Err(Thrown)
        }
    }

    fn literal(&mut self, word: &str) -> Result<(), Thrown> {
        for byte in word.bytes() {
            self.expect(byte)?;
        }
        Ok(())
    }

    fn string(&mut self) -> Result<Vec<u16>, Thrown> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        loop {
            // A run of units that stand for themselves.
            let rest = &self.text[self.at..];
            let plain = plain_run(rest);
            out.extend_from_slice(&rest[..plain]);
            self.at += plain;
            let unit = self.peek().ok_or(Thrown)?;
            self.at += 1;
            match unit {
                0x22 => return Ok(out),
                0x5c => {
                    let escape = self.peek().ok_or(Thrown)?;
                    self.at += 1;
                    out.push(match escape {
                        0x22 => 0x22,
                        0x5c => 0x5c,
                        0x2f => 0x2f,
                        0x62 => 0x08,
                        0x66 => 0x0c,
                        0x6e => 0x0a,
                        0x72 => 0x0d,
                        0x74 => 0x09,
                        0x75 => {
                            let mut value = 0u16;
                            for _ in 0..4 {
                                let digit = self
                                    .peek()
                                    .and_then(|unit| char::from_u32(u32::from(unit)))
                                    .and_then(|ch| ch.to_digit(16))
                                    .ok_or(Thrown)?;
                                self.at += 1;
                                value = value * 16 + digit as u16;
                            }
                            value
                        }
                        _ => return Err(Thrown),
                    });
                }
                0x00..=0x1f => return Err(Thrown),
                other => out.push(other),
            }
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while self.peek().is_some_and(|unit| (0x30..=0x39).contains(&unit)) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Result<f64, Thrown> {
        let start = self.at;
        if self.peek() == Some(0x2d) {
            self.at += 1;
        }
        match self.peek() {
            Some(0x30) => self.at += 1,
            Some(0x31..=0x39) => {
                self.digits();
            }
            _ => return Err(Thrown),
        }
        if self.peek() == Some(0x2e) {
            self.at += 1;
            if self.digits() == 0 {
                return Err(Thrown);
            }
        }
        if matches!(self.peek(), Some(0x45 | 0x65)) {
            self.at += 1;
            if matches!(self.peek(), Some(0x2b | 0x2d)) {
                self.at += 1;
            }
            if self.digits() == 0 {
                return Err(Thrown);
            }
        }
        let text: Vec<u8> = self.text[start..self.at].iter().map(|unit| *unit as u8).collect();
        devryan_config_text::js::decimal_to_f64(&text).ok_or(Thrown)
    }
}

/// `JSON.parse(text)`: the value and the graph its arrays and objects live in.
pub fn parse(text: &[u16]) -> Result<(Graph, Val), Thrown> {
    let mut graph = Graph::new();
    let mut parser = Parser { text, at: 0 };
    let mut stack: Vec<Frame> = Vec::new();
    parser.space();
    loop {
        // A value starts here.
        let mut value = match parser.peek().ok_or(Thrown)? {
            0x7b => {
                parser.at += 1;
                parser.space();
                let id = graph.object();
                if parser.peek() == Some(0x7d) {
                    parser.at += 1;
                    Val::Ref(id)
                } else {
                    let key = parser.string()?;
                    parser.space();
                    parser.expect(b':')?;
                    parser.space();
                    stack.push(Frame::Object(id, key));
                    continue;
                }
            }
            0x5b => {
                parser.at += 1;
                parser.space();
                let id = graph.array();
                if parser.peek() == Some(0x5d) {
                    parser.at += 1;
                    Val::Ref(id)
                } else {
                    stack.push(Frame::Array(id));
                    continue;
                }
            }
            0x22 => Val::String(parser.string()?),
            0x74 => {
                parser.literal("true")?;
                Val::Bool(true)
            }
            0x66 => {
                parser.literal("false")?;
                Val::Bool(false)
            }
            0x6e => {
                parser.literal("null")?;
                Val::Null
            }
            _ => Val::Number(parser.number()?),
        };
        // The value is complete: hand it to its container, closing every container it completes.
        loop {
            match stack.last_mut() {
                None => {
                    parser.space();
                    return if parser.at == text.len() { Ok((graph, value)) } else { Err(Thrown) };
                }
                Some(Frame::Array(id)) => {
                    let id = *id;
                    graph.push(id, value);
                    parser.space();
                    match parser.peek() {
                        Some(0x2c) => {
                            parser.at += 1;
                            parser.space();
                            break;
                        }
                        Some(0x5d) => {
                            parser.at += 1;
                            stack.pop();
                            value = Val::Ref(id);
                        }
                        _ => return Err(Thrown),
                    }
                }
                Some(Frame::Object(id, key)) => {
                    let id = *id;
                    let key = std::mem::take(key);
                    let repeated = crate::plant::on(crate::plant::Plant::DuplicateKeyFirstWins)
                        && matches!(graph.node(id), devryan_config_text::value::Node::Object(object) if object.get(&key).is_some());
                    if !repeated {
                        graph.define(id, key, value);
                    }
                    parser.space();
                    match parser.peek() {
                        Some(0x2c) => {
                            parser.at += 1;
                            parser.space();
                            let next = parser.string()?;
                            parser.space();
                            parser.expect(b':')?;
                            parser.space();
                            if let Some(Frame::Object(_, key)) = stack.last_mut() {
                                *key = next;
                            }
                            break;
                        }
                        Some(0x7d) => {
                            parser.at += 1;
                            stack.pop();
                            value = Val::Ref(id);
                        }
                        _ => return Err(Thrown),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use devryan_config_text::js::units;

    fn described(text: &str) -> Result<String, Thrown> {
        parse(&units(text)).map(|(graph, value)| graph.describe(&value))
    }

    #[test]
    fn values() {
        assert_eq!(
            described(" {\"b\":1,\"a\":[true,false,null,\"x\"],\"2\":{},\"1\":-0.5e2} ").unwrap(),
            "{\"1\":#-50,\"2\":{},\"b\":#1,\"a\":[t,f,n,\"x\"]}"
        );
        assert_eq!(described("{\"a\":\"1\",\"b\":2,\"a\":\"3\"}").unwrap(), "{\"a\":\"3\",\"b\":#2}");
        assert_eq!(described("{\"__proto__\":{\"x\":1}}").unwrap(), "{\"__proto__\":{\"x\":#1}}");
        assert_eq!(described("\"\\ud800\\u00e9\\/\"").unwrap(), "\"\\ud800é/\"");
        assert_eq!(described("9007199254740993").unwrap(), "#9007199254740992");
    }

    #[test]
    fn refusals() {
        for text in [
            "",
            " ",
            "{",
            "[1,]",
            "{\"a\":1,}",
            "01",
            "1.",
            ".5",
            "+1",
            "1e",
            "\"\t\"",
            "'a'",
            "tru",
            "nul",
            "[1] x",
            "{\"a\" 1}",
            "\u{feff}{}",
            "\"\\x\"",
        ] {
            assert_eq!(described(text), Err(Thrown), "{text:?}");
        }
    }

    /// `JSON.parse(buffer.toString('utf8'))?.[key]` when it is a string: the reference the byte readers are held to.
    fn member_by_parse(bytes: &[u8], key: &str) -> Result<Option<Vec<u16>>, Thrown> {
        let (graph, value) = parse(&devryan_config_text::js::from_utf8(bytes))?;
        let Val::Ref(id) = value else { return Ok(None) };
        Ok(match graph.node(id) {
            devryan_config_text::value::Node::Object(object) => match object.get(&units(key)) {
                Some(Val::String(text)) => Some(text.clone()),
                _ => None,
            },
            devryan_config_text::value::Node::Array(_) => None,
        })
    }

    fn check_member(bytes: &[u8]) {
        let expected = member_by_parse(bytes, "content");
        let read = string_member_utf8(bytes, &units("content"));
        match (&read, &expected) {
            (Ok(Some(JsText::Utf8(text))), Ok(Some(expected_units))) => {
                assert_eq!(&units(text), expected_units, "{:?}", String::from_utf8_lossy(bytes));
            }
            (Ok(Some(JsText::Units(read_units))), Ok(Some(expected_units))) => {
                assert_eq!(read_units, expected_units, "{:?}", String::from_utf8_lossy(bytes));
                assert!(
                    String::from_utf16(expected_units).is_err(),
                    "well-formed text held as units: {:?}",
                    String::from_utf8_lossy(bytes)
                );
            }
            (Ok(None), Ok(None)) | (Err(Thrown), Err(Thrown)) => {}
            _ => panic!("{:?}: {read:?} against {expected:?}", String::from_utf8_lossy(bytes)),
        }
        // The text reader is the same reader over another key.
        let renamed = String::from_utf8_lossy(bytes).replace("content", "text");
        assert_eq!(text_of_utf8(renamed.as_bytes()), member_by_parse(renamed.as_bytes(), "text"), "{renamed:?}");
    }

    #[test]
    fn string_member_as_parse_reads_it() {
        for body in [
            &br#"{"content":"a"}"#[..],
            br#"{"content":"a","content":"b"}"#,
            br#"{"content":"a","content":1}"#,
            br#"{"content":1,"content":"b"}"#,
            br#"{"\u0063ontent":"escaped key"}"#,
            br#"{"x":{"content":"inner"},"y":["content"]}"#,
            br#"[{"content":"in an array"}]"#,
            br#"{"content":"\ud83d\ude00 pair"}"#,
            br#"{"content":"\ud83d lone high"}"#,
            br#"{"content":"lone low \ude00"}"#,
            br#"{"content":"\ude00\ud83d reversed"}"#,
            br#"{"content":"\ud83d\u0041 high then letter"}"#,
            br#"{"content":"\ud83d\uZZZZ bad escape"}"#,
            br#"{"content":"\ud83d\"#,
            br#"{"content":"\ud83d"}"#,
            br#"{"content":"\ud83d\ud83d\ude00"}"#,
            br#"{"content":"\u00e9\u4e2d\/\b\f\n\r\t\"\\"}"#,
            "{\"content\":\"\u{feff}bom inside \u{2028}\"}".as_bytes(),
            b"{\"content\":\"bad \xff\xfe \xc3( \xe2\x82 \xf0\x9f\x98 \xed\xa0\x80 end\"}",
            b"{\"content\":\"raw\ttab\"}",
            br#"{"content":"unterminated}"#,
            br#"{"content":"a",}"#,
            br#"{"content":"a"} x"#,
            br#"{}"#,
            br#"[]"#,
        ] {
            check_member(body);
        }
    }

    #[test]
    fn string_member_on_random_bodies() {
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move |bound: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % bound
        };
        let pieces: [&[u8]; 16] = [
            b"plain ",
            b"\\u00e9",
            b"\\ud83d",
            b"\\ude00",
            b"\\ud83d\\ude00",
            b"\\n\\\\\\\"\\/",
            "é中😀".as_bytes(),
            b"\xff",
            b"\xe2\x82",
            b"\xed\xa0\x80",
            b"\\uD83D\\uDE00",
            b"\\u0000",
            b"\xef\xbb\xbf",
            b"x",
            b"\\u",
            b"\t",
        ];
        for _ in 0..20_000 {
            let mut body = b"{".to_vec();
            for member in 0..1 + next(4) {
                if member > 0 {
                    body.push(b',');
                }
                body.extend_from_slice([&b"\"content\""[..], b"\"other\"", b"\"\\u0063ontent\""][next(3) as usize]);
                body.push(b':');
                match next(5) {
                    0 => body.extend_from_slice(b"[\"content\",{\"content\":\"x\"}]"),
                    1 => body.extend_from_slice(b"null"),
                    _ => {
                        body.push(b'"');
                        for _ in 0..next(12) {
                            body.extend_from_slice(pieces[next(pieces.len() as u64) as usize]);
                        }
                        body.push(b'"');
                    }
                }
            }
            body.push(b'}');
            check_member(&body);
            let cut = next(body.len() as u64) as usize;
            check_member(&body[..cut]);
        }
    }

    #[test]
    fn deep_and_large_bodies() {
        let depth = 200_000;
        let deep = format!("{{\"a\":{}{}, \"content\":\"after\"}}", "[".repeat(depth), "]".repeat(depth));
        assert_eq!(
            string_member_utf8(deep.as_bytes(), &units("content")),
            Ok(Some(JsText::Utf8("after".to_owned())))
        );
        let large = format!("{{\"content\":\"{}\"}}", "é中x".repeat(200_000));
        check_member(large.as_bytes());
    }

    #[test]
    fn deep_nesting_without_recursion() {
        let depth = 200_000;
        let text = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        assert!(parse(&units(&text)).is_ok());
    }
}
