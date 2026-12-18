//! JavaScript strings (UTF-16 units) to and from UTF-8, and `JSON.stringify`
//! of a string written straight as UTF-8: the same results as
//! `devryan_config_text::js::{from_utf8, to_utf8, push_json_string}` (unit
//! tests below compare them, on fixed samples and on random texts), with runs
//! of plain ASCII handled sixteen units at a time and every other character
//! encoded in place, because the group's texts reach 200 000 units and the
//! data file holds many of them (BH13 measured the iterator forms at about
//! twice V8's time on non-ASCII text).
//!
//! [`JsText`] is a JavaScript string held as UTF-8 while it is well-formed (no
//! lone surrogate), so a group that only measures, compares, stores and echoes
//! a text need not make units of it; [`push_json_str`] is `JSON.stringify` of
//! such a text.

const RUN: usize = 16;

/// The length of the leading run of units for which `plain` holds, tested `RUN` units at a time.
#[inline]
pub(crate) fn run_of(units: &[u16], plain: impl Fn(u16) -> bool + Copy) -> usize {
    let mut length = 0;
    for chunk in units.as_chunks::<RUN>().0 {
        if !chunk.iter().fold(true, |all, unit| all & plain(*unit)) {
            break;
        }
        length += RUN;
    }
    length + units[length..].iter().position(|unit| !plain(*unit)).unwrap_or(units.len() - length)
}

/// The same for bytes.
#[inline]
pub fn byte_run(bytes: &[u8], plain: impl Fn(u8) -> bool + Copy) -> usize {
    let mut length = 0;
    for chunk in bytes.as_chunks::<RUN>().0 {
        if !chunk.iter().fold(true, |all, byte| all & plain(*byte)) {
            break;
        }
        length += RUN;
    }
    length + bytes[length..].iter().position(|byte| !plain(*byte)).unwrap_or(bytes.len() - length)
}

/// `buffer.toString('utf8')`: each maximal invalid subpart becomes U+FFFD; a byte-order mark is kept.
pub fn utf8_units(bytes: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(bytes.len());
    push_utf8_units(&mut out, bytes);
    out
}

/// Appends `buffer.toString('utf8')` of `bytes`, in one pass: runs of ASCII widened, every well-formed character
/// decoded in place, and from the first ill-formed sequence of a non-ASCII stretch on, that stretch decoded by
/// `String::from_utf8_lossy` (which replaces each maximal invalid subpart as Node does). The characters before it
/// are complete, and no subpart includes an ASCII byte, so this gives the units of the lossy decoding of the whole
/// (as the JSON readers' decoding of a stretch between structural characters does).
pub fn push_utf8_units(out: &mut Vec<u16>, bytes: &[u8]) {
    out.reserve(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let ascii = byte_run(&bytes[at..], |byte| byte < 0x80);
        out.extend(bytes[at..at + ascii].iter().map(|byte| u16::from(*byte)));
        at += ascii;
        while let Some(&lead) = bytes.get(at)
            && lead >= 0x80
        {
            match well_formed_char(bytes, at) {
                Some((codepoint, width)) => {
                    if codepoint < 0x10000 {
                        out.push(codepoint as u16);
                    } else {
                        let value = codepoint - 0x10000;
                        out.push((0xd800 | (value >> 10)) as u16);
                        out.push((0xdc00 | (value & 0x3ff)) as u16);
                    }
                    at += width;
                }
                None => {
                    let stretch = byte_run(&bytes[at..], |byte| byte >= 0x80);
                    out.extend(String::from_utf8_lossy(&bytes[at..at + stretch]).encode_utf16());
                    at += stretch;
                }
            }
        }
    }
}

/// The well-formed character of two to four bytes starting at `at` (Unicode's table 3-7: no overlong form, no
/// surrogate, nothing past U+10FFFF), and its width; None when the bytes there are not one.
#[inline]
fn well_formed_char(bytes: &[u8], at: usize) -> Option<(u32, usize)> {
    let lead = u32::from(bytes[at]);
    let next = |offset: usize, low: u8, high: u8| {
        bytes
            .get(at + offset)
            .copied()
            .filter(|byte| (low..=high).contains(byte))
            .map(|byte| u32::from(byte & 0x3f))
    };
    match lead {
        0xc2..=0xdf => Some((((lead & 0x1f) << 6) | next(1, 0x80, 0xbf)?, 2)),
        0xe0..=0xef => {
            let (low, high) = match lead {
                0xe0 => (0xa0, 0xbf),
                0xed => (0x80, 0x9f),
                _ => (0x80, 0xbf),
            };
            Some((((lead & 0x0f) << 12) | (next(1, low, high)? << 6) | next(2, 0x80, 0xbf)?, 3))
        }
        0xf0..=0xf4 => {
            let (low, high) = match lead {
                0xf0 => (0x90, 0xbf),
                0xf4 => (0x80, 0x8f),
                _ => (0x80, 0xbf),
            };
            Some((
                ((lead & 0x07) << 18) | (next(1, low, high)? << 12) | (next(2, 0x80, 0xbf)? << 6) | next(3, 0x80, 0xbf)?,
                4,
            ))
        }
        _ => None,
    }
}

/// Appends the UTF-16 units of `text` (`str::encode_utf16`).
pub fn push_str_units(out: &mut Vec<u16>, text: &str) {
    push_utf8_units(out, text.as_bytes());
}

fn push_char(out: &mut Vec<u8>, codepoint: u32) {
    let ch = char::from_u32(codepoint).unwrap_or('\u{fffd}');
    let mut buffer = [0u8; 4];
    out.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
}

/// Decodes one character at `at` (a pair, a lone surrogate as U+FFFD, or a unit): the code point and the units used.
#[inline]
fn char_at(units: &[u16], at: usize) -> (u32, usize, bool) {
    let unit = units[at];
    match unit {
        0xd800..=0xdbff => match units.get(at + 1) {
            Some(low) if (0xdc00..=0xdfff).contains(low) => (0x10000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(*low) - 0xdc00), 2, false),
            _ => (0xfffd, 1, true),
        },
        0xdc00..=0xdfff => (0xfffd, 1, true),
        _ => (u32::from(unit), 1, false),
    }
}

/// Appends the UTF-8 of the non-ASCII, non-surrogate unit `unit` (two or three bytes).
#[inline]
fn push_bmp_utf8(out: &mut Vec<u8>, unit: u16) {
    if unit < 0x800 {
        out.extend_from_slice(&[0xc0 | (unit >> 6) as u8, 0x80 | (unit & 0x3f) as u8]);
    } else {
        out.extend_from_slice(&[0xe0 | (unit >> 12) as u8, 0x80 | ((unit >> 6) & 0x3f) as u8, 0x80 | (unit & 0x3f) as u8]);
    }
}

/// Appends `Buffer.from(text, 'utf8')` (lone surrogates as U+FFFD).
pub fn push_units_utf8(out: &mut Vec<u8>, units: &[u16]) {
    out.reserve(units.len());
    let mut at = 0;
    while at < units.len() {
        let ascii = run_of(&units[at..], |unit| unit < 0x80);
        out.extend(units[at..at + ascii].iter().map(|unit| *unit as u8));
        at += ascii;
        while let Some(&unit) = units.get(at)
            && unit >= 0x80
        {
            if (0xd800..=0xdfff).contains(&unit) {
                let (codepoint, used, _) = char_at(units, at);
                push_char(out, codepoint);
                at += used;
            } else {
                push_bmp_utf8(out, unit);
                at += 1;
            }
        }
    }
}

/// `Buffer.from(text, 'utf8')`.
pub fn units_utf8(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.len());
    push_units_utf8(&mut out, units);
    out
}

/// Appends JSON.stringify's escape of an ASCII unit it escapes (`"`, `\` or a control character).
#[inline]
fn push_escape(out: &mut Vec<u8>, unit: u16) {
    let escape: &[u8] = match unit {
        0x22 => b"\\\"",
        0x5c => b"\\\\",
        0x08 => b"\\b",
        0x0c => b"\\f",
        0x0a => b"\\n",
        0x0d => b"\\r",
        0x09 => b"\\t",
        _ => {
            push_unit_escape(out, unit);
            return;
        }
    };
    out.extend_from_slice(escape);
}

/// Appends `\uxxxx` for a unit (a control character or a lone surrogate).
#[inline]
fn push_unit_escape(out: &mut Vec<u8>, unit: u16) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.extend_from_slice(b"\\u");
    for shift in [12, 8, 4, 0] {
        out.push(HEX[usize::from((unit >> shift) & 0xf)]);
    }
}

/// Appends the UTF-8 of `JSON.stringify(text)` (well-formed: lone surrogates as `\udxxx`).
pub fn push_json_utf8(out: &mut Vec<u8>, units: &[u16]) {
    out.reserve(units.len() + 2);
    out.push(b'"');
    let mut at = 0;
    while at < units.len() {
        let plain = run_of(&units[at..], |unit| (0x20..0x80).contains(&unit) && unit != 0x22 && unit != 0x5c);
        out.extend(units[at..at + plain].iter().map(|unit| *unit as u8));
        at += plain;
        while let Some(&unit) = units.get(at)
            && unit >= 0x80
        {
            if (0xd800..=0xdfff).contains(&unit) {
                let (codepoint, used, lone) = char_at(units, at);
                if lone {
                    push_unit_escape(out, unit);
                } else {
                    push_char(out, codepoint);
                }
                at += used;
            } else {
                push_bmp_utf8(out, unit);
                at += 1;
            }
        }
        if let Some(&unit) = units.get(at)
            && (unit < 0x20 || unit == 0x22 || unit == 0x5c)
        {
            push_escape(out, unit);
            at += 1;
        }
    }
    out.push(b'"');
}

/// Appends the UTF-8 of `JSON.stringify(text)` for well-formed text: `"`, `\` and control characters escaped,
/// every other character as it is (there is no lone surrogate to escape).
pub fn push_json_str(out: &mut Vec<u8>, text: &str) {
    let bytes = text.as_bytes();
    out.reserve(bytes.len() + 2);
    out.push(b'"');
    let mut at = 0;
    while at < bytes.len() {
        let plain = byte_run(&bytes[at..], |byte| byte >= 0x20 && byte != b'"' && byte != b'\\');
        out.extend_from_slice(&bytes[at..at + plain]);
        at += plain;
        if let Some(&byte) = bytes.get(at) {
            push_escape(out, u16::from(byte));
            at += 1;
        }
    }
    out.push(b'"');
}

/// A JavaScript string: its UTF-8 while it is well-formed, its units when it holds a lone surrogate (which UTF-8
/// cannot hold). The two forms never stand for the same string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsText {
    Utf8(String),
    Units(Vec<u16>),
}

impl JsText {
    /// The string of these units, as UTF-8 when they are well-formed.
    pub fn from_units(units: Vec<u16>) -> JsText {
        match String::from_utf16(&units) {
            Ok(text) => JsText::Utf8(text),
            Err(_) => JsText::Units(units),
        }
    }

    /// The string's units.
    pub fn into_units(self) -> Vec<u16> {
        match self {
            JsText::Utf8(text) => {
                let mut out = Vec::new();
                push_str_units(&mut out, &text);
                out
            }
            JsText::Units(units) => units,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use devryan_config_text::js;

    fn samples() -> Vec<Vec<u16>> {
        let mut samples: Vec<Vec<u16>> = [
            "",
            "plain",
            "quote \" back \\ slash / tab\t nl\n cr\r bs\u{8} ff\u{c} nul\u{0} us\u{1f} del\u{7f}",
            "é ü 中文 😀",
            &"x".repeat(100),
            &format!("{}é{}", "a".repeat(40), "b".repeat(33)),
        ]
        .iter()
        .map(|text| js::units(text))
        .collect();
        samples.push(vec![0xd800]);
        samples.push(vec![0x61, 0xdc00, 0x62]);
        samples.push(vec![0xd800, 0xd800, 0xdc00]);
        samples.push([js::units(&"y".repeat(31)), vec![0xd83d], js::units(&"z".repeat(17))].concat());
        samples
    }

    #[test]
    fn same_as_the_reference_helpers() {
        for units in samples() {
            assert_eq!(units_utf8(&units), js::to_utf8(&units), "{units:?}");
            let mut json = Vec::new();
            push_json_utf8(&mut json, &units);
            assert_eq!(json, js::to_utf8(&js::json_string(&units)), "{units:?}");
        }
        for bytes in [
            b"".as_slice(),
            b"plain ascii text that runs past sixteen bytes",
            "é ü 中文 😀".as_bytes(),
            b"\xef\xbb\xbf{}",
            b"bad \xff\xfe \xc3( \xe2\x82 \xf0\x9f\x98 end",
            b"\xc0\x80\xed\xa0\x80\xf4\x90\x80\x80 overlong, surrogate, too large",
        ] {
            assert_eq!(utf8_units(bytes), js::from_utf8(bytes), "{bytes:?}");
        }
    }

    /// A small deterministic generator (xorshift), so the random texts are the same on every run.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, bound: u64) -> u64 {
            self.next() % bound
        }
    }

    /// Random units drawn from every class the writers treat apart: plain ASCII, escaped ASCII, two- and
    /// three-byte characters, pairs, lone high and low surrogates, U+FFFD and the byte-order mark.
    fn random_units(random: &mut Random) -> Vec<u16> {
        let length = random.below(80) as usize;
        let mut units = Vec::new();
        while units.len() < length {
            match random.below(10) {
                0..=2 => units.push(0x20 + random.below(0x60) as u16),
                3 => units.push([0x22, 0x5c, 0x00, 0x08, 0x09, 0x0a, 0x0c, 0x0d, 0x1f, 0x7f][random.below(10) as usize]),
                4 => units.push(0x80 + random.below(0x780) as u16),
                5 => units.push(0x800 + random.below(0xd000) as u16),
                6 => units.push(0xe000 + random.below(0x2000) as u16),
                7 => units.extend([0xd800 + random.below(0x400) as u16, 0xdc00 + random.below(0x400) as u16]),
                8 => units.push(0xd800 + random.below(0x800) as u16),
                _ => units.push([0xfffd, 0xfeff, 0x2028, 0xffff][random.below(4) as usize]),
            }
        }
        units
    }

    /// Random bytes: valid UTF-8 of every length, and the invalid forms (stray continuation bytes, truncated
    /// sequences, overlong forms, encoded surrogates, code points past U+10FFFF, bytes never used).
    fn random_bytes(random: &mut Random) -> Vec<u8> {
        let length = random.below(60) as usize;
        let mut bytes = Vec::new();
        while bytes.len() < length {
            match random.below(9) {
                0..=2 => bytes.push(random.below(0x80) as u8),
                3 => bytes.extend("é".as_bytes()),
                4 => bytes.extend("中".as_bytes()),
                5 => bytes.extend("😀".as_bytes()),
                6 => bytes.push(0x80 + random.below(0x80) as u8),
                7 => bytes.extend(&[0xe2, 0x82, 0xf0, 0x9f, 0x98][..1 + random.below(5) as usize]),
                _ => bytes.extend([[0xc0, 0x80], [0xed, 0xa0], [0xf4, 0x90], [0xff, 0xfe], [0xef, 0xbb]][random.below(5) as usize]),
            }
        }
        bytes
    }

    #[test]
    fn same_as_the_reference_helpers_on_random_texts() {
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        for _ in 0..20_000 {
            let units = random_units(&mut random);
            assert_eq!(units_utf8(&units), js::to_utf8(&units), "{units:?}");
            let mut json = Vec::new();
            push_json_utf8(&mut json, &units);
            assert_eq!(json, js::to_utf8(&js::json_string(&units)), "{units:?}");
            let text = JsText::from_units(units.clone());
            match &text {
                JsText::Utf8(well_formed) => {
                    assert_eq!(String::from_utf16(&units).ok().as_ref(), Some(well_formed));
                    let mut json = Vec::new();
                    push_json_str(&mut json, well_formed);
                    assert_eq!(json, js::to_utf8(&js::json_string(&units)), "{units:?}");
                }
                JsText::Units(_) => assert!(String::from_utf16(&units).is_err()),
            }
            assert_eq!(text.into_units(), units);
            let bytes = random_bytes(&mut random);
            assert_eq!(utf8_units(&bytes), js::from_utf8(&bytes), "{bytes:?}");
            let mut appended = vec![0x41];
            push_str_units(&mut appended, &String::from_utf8_lossy(&bytes));
            assert_eq!(appended[1..], js::from_utf8(&bytes)[..], "{bytes:?}");
        }
    }

    #[test]
    fn long_texts_across_the_ascii_runs() {
        let text = format!("{}é中😀\u{0}\"{}", "a".repeat(1000), "b".repeat(17)).repeat(50);
        let units = js::units(&text);
        assert_eq!(units_utf8(&units), text.as_bytes());
        assert_eq!(utf8_units(text.as_bytes()), units);
        let (mut by_units, mut by_text) = (Vec::new(), Vec::new());
        push_json_utf8(&mut by_units, &units);
        push_json_str(&mut by_text, &text);
        assert_eq!(by_units, js::to_utf8(&js::json_string(&units)));
        assert_eq!(by_text, by_units);
    }
}
