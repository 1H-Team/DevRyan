//! packages/shared-runtime/lib/assistant-image-sources.js: the canonical form of an image source an assistant
//! message names, whether it is a supported image, and the image references of a markdown text. Every text is a
//! JavaScript string (UTF-16 code units, lone surrogates included), indexed as the JavaScript indexes it; URLs are
//! read through `crate::url` (`new URL(source, 'https://devryan.invalid')`, with that module's named limit for
//! non-ASCII domains).

use std::collections::HashMap;

use devryan_config_text::js;

use crate::url::Url;

const BACKSLASH: u16 = b'\\' as u16;
const SLASH: u16 = b'/' as u16;
const NEWLINE: u16 = b'\n' as u16;
const SPACE: u16 = b' ' as u16;
const TAB: u16 = b'\t' as u16;
const BACKTICK: u16 = b'`' as u16;
const TILDE: u16 = b'~' as u16;
const OPEN_BRACKET: u16 = b'[' as u16;
const CLOSE_BRACKET: u16 = b']' as u16;
const OPEN_PAREN: u16 = b'(' as u16;
const CLOSE_PAREN: u16 = b')' as u16;
const LESS: u16 = b'<' as u16;
const GREATER: u16 = b'>' as u16;
const BANG: u16 = b'!' as u16;
const COLON: u16 = b':' as u16;

/// `SUPPORTED_IMAGE_EXTENSIONS` (line 1).
const SUPPORTED_IMAGE_EXTENSIONS: [&str; 5] = [".png", ".jpg", ".jpeg", ".gif", ".webp"];

fn is_ascii_letter(unit: u16) -> bool {
    u8::try_from(unit).is_ok_and(|byte| byte.is_ascii_alphabetic())
}

fn eq_ignore_ascii_case(units: &[u16], text: &str) -> bool {
    units.len() == text.len()
        && units
            .iter()
            .zip(text.bytes())
            .all(|(&unit, byte)| u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&byte)))
}

/// `isEscaped` (line 4): an odd number of backslashes right before `index`.
fn is_escaped(value: &[u16], index: usize) -> bool {
    value[..index].iter().rev().take_while(|&&unit| unit == BACKSLASH).count() % 2 == 1
}

/// `decodeUrlComponent` (line 12): `decodeURIComponent`, or the value itself where that throws.
fn decode_url_component(value: &[u16]) -> Vec<u16> {
    js::decode_uri_component(value).unwrap_or_else(|_| value.to_vec())
}

/// `.replace(/\\/g, '/')`.
fn backslashes_to_slashes(mut value: Vec<u16>) -> Vec<u16> {
    for unit in &mut value {
        if *unit == BACKSLASH {
            *unit = SLASH;
        }
    }
    value
}

/// `value.replace(re, '$1')` for `re` = `/\\([...])/g`: a backslash before one of `escapable` gives that unit.
fn unescape(value: &[u16], escapable: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(value.len());
    let mut at = 0;
    while at < value.len() {
        if value[at] == BACKSLASH
            && let Some(&next) = value.get(at + 1)
            && u8::try_from(next).is_ok_and(|byte| escapable.contains(&byte))
        {
            out.push(next);
            at += 2;
            continue;
        }
        out.push(value[at]);
        at += 1;
    }
    out
}

/// `unescapeMarkdownDestination` (line 20).
fn unescape_markdown_destination(value: &[u16]) -> Vec<u16> {
    unescape(value, b"\\()[]<> ")
}

/// `SUPPORTED_DATA_IMAGE.test(source)` (line 2): `/^data:image\/(?:png|jpeg|gif|webp)(?:;|,)/i`. Without the `u` flag
/// a case-insensitive match never pairs a non-ASCII unit with an ASCII letter, so the test is ASCII-only.
fn is_supported_data_image(source: &[u16]) -> bool {
    const PREFIX: &str = "data:image/";
    if source.len() < PREFIX.len() || !eq_ignore_ascii_case(&source[..PREFIX.len()], PREFIX) {
        return false;
    }
    let rest = &source[PREFIX.len()..];
    ["png", "jpeg", "gif", "webp"]
        .iter()
        .any(|kind| rest.len() > kind.len() && eq_ignore_ascii_case(&rest[..kind.len()], kind) && matches!(rest[kind.len()], 0x3b | 0x2c))
}

/// `/^[A-Za-z][A-Za-z\d+.-]*:/.test(source)`.
fn starts_with_scheme(source: &[u16]) -> bool {
    if !source.first().is_some_and(|&unit| is_ascii_letter(unit)) {
        return false;
    }
    let run = source[1..]
        .iter()
        .take_while(|&&unit| u8::try_from(unit).is_ok_and(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-')))
        .count();
    source.get(1 + run) == Some(&COLON)
}

/// `/^[A-Za-z]:[\\/]/.test(source)` (and, from index 1, the same test after a `/`).
fn starts_with_drive(source: &[u16]) -> bool {
    source.len() >= 3 && is_ascii_letter(source[0]) && source[1] == COLON && matches!(source[2], BACKSLASH | SLASH)
}

/// `canonicalizeAssistantImageSource(value)` (line 22) for a string `value`; `None` for `null`.
pub fn canonicalize(value: &[u16]) -> Option<Vec<u16>> {
    let mut source = unescape_markdown_destination(js::trim(value));
    if source.first() == Some(&LESS) && source.last() == Some(&GREATER) && source.len() >= 2 {
        source = js::trim(&source[1..source.len() - 1]).to_vec();
    }
    if source.is_empty() {
        return None;
    }

    if let Some(url) = Url::parse(&source) {
        if url.scheme() == "file" {
            let pathname = backslashes_to_slashes(decode_url_component(&js::units(&url.pathname())));
            // `/^\/[A-Za-z]:\//` (no backslash is left).
            return Some(if pathname.first() == Some(&SLASH) && starts_with_drive(&pathname[1..]) {
                pathname[1..].to_vec()
            } else {
                pathname
            });
        }
        if url.is_base_origin() && url.pathname() == "/api/fs/raw" {
            return match url.search_param("path") {
                Some(raw) if !raw.is_empty() => Some(backslashes_to_slashes(decode_url_component(&js::units(&raw)))),
                _ => None,
            };
        }
        if matches!(url.scheme(), "http" | "https") && !url.is_base_origin() {
            return Some(js::units(&url.href_without_fragment()));
        }
    }

    if is_supported_data_image(&source) {
        return Some(source);
    }
    if starts_with_scheme(&source) && !starts_with_drive(&source) {
        return None;
    }
    Some(backslashes_to_slashes(decode_url_component(&source)))
}

/// `text.toLowerCase()`: full Unicode lowercasing (final sigma included) of each well-formed run; a lone surrogate
/// is kept and, being neither cased nor case-ignorable, ends a final-sigma context as it does in V8. Rust's Unicode
/// tables can differ from V8's ICU for code points newer than one of them.
fn to_lower_case(text: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(text.len());
    let mut run = String::new();
    for decoded in char::decode_utf16(text.iter().copied()) {
        match decoded {
            Ok(c) => run.push(c),
            Err(error) => {
                out.extend(run.to_lowercase().encode_utf16());
                run.clear();
                out.push(error.unpaired_surrogate());
            }
        }
    }
    out.extend(run.to_lowercase().encode_utf16());
    out
}

/// `extensionForSource(source)` (line 58).
fn extension_for_source(source: &[u16]) -> Vec<u16> {
    if is_supported_data_image(source) {
        return js::units(".data");
    }
    let pathname = match Url::parse(source) {
        Some(url) if url.is_base_origin() && url.pathname() == "/api/fs/raw" => js::units(&url.search_param("path").unwrap_or_default()),
        Some(url) => js::units(&url.pathname()),
        None => {
            let end = source
                .iter()
                .position(|&unit| unit == u16::from(b'?') || unit == u16::from(b'#'))
                .unwrap_or(source.len());
            source[..end].to_vec()
        }
    };
    // `.match(/(\.[a-z0-9]+)$/)`: the dot right before the trailing run of ASCII lowercase letters and digits.
    let lower = to_lower_case(&pathname);
    let run = lower
        .iter()
        .rev()
        .take_while(|&&unit| u8::try_from(unit).is_ok_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit()))
        .count();
    let dot = lower.len() - run;
    if run > 0 && dot > 0 && lower[dot - 1] == u16::from(b'.') {
        lower[dot - 1..].to_vec()
    } else {
        Vec::new()
    }
}

/// `isSupportedAssistantImageSource(value)` (line 76) for a string `value`.
pub fn is_supported(value: &[u16]) -> bool {
    let Some(source) = canonicalize(value).filter(|source| !source.is_empty()) else {
        return false;
    };
    if is_supported_data_image(&source) {
        return true;
    }
    let extension = extension_for_source(&source);
    SUPPORTED_IMAGE_EXTENSIONS.iter().any(|supported| extension == js::units(supported))
}

/// `text.split(/(?<=\n)/)` as `(start, end)` ranges, each ending after its `\n` but the last.
fn lines(text: &[u16]) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for (index, &unit) in text.iter().enumerate() {
        if unit == NEWLINE && index + 1 < text.len() {
            ranges.push((start, index + 1));
            start = index + 1;
        }
    }
    ranges.push((start, text.len()));
    ranges
}

/// The length of `/^[ \t]{0,3}/` (the patterns here continue with a unit that is neither a space nor a tab, so
/// backtracking to a shorter indent never finds another match).
fn indent(line: &[u16]) -> usize {
    line.iter().take(3).take_while(|&&unit| unit == SPACE || unit == TAB).count()
}

/// `maskCode(markdown)` (line 83): code fences and inline code runs turned into spaces, newlines kept.
fn mask_code(markdown: &[u16]) -> Vec<u16> {
    let mut masked = markdown.to_vec();
    let mut fence: Option<(u16, usize)> = None;
    for (offset, line_end) in lines(markdown) {
        let line = &markdown[offset..line_end];
        let body = if line.last() == Some(&NEWLINE) { &line[..line.len() - 1] } else { line };
        let spaces = indent(body);
        let marker = match body.get(spaces) {
            Some(&unit) if unit == BACKTICK || unit == TILDE => {
                let run = body[spaces..].iter().take_while(|&&next| next == unit).count();
                (run >= 3).then_some((unit, run))
            }
            _ => None,
        };
        let closes_fence = matches!((fence, marker), (Some((character, length)), Some((unit, run))) if unit == character && run >= length);
        if fence.is_some() || marker.is_some() {
            masked[offset..offset + body.len()].fill(SPACE);
            if closes_fence {
                fence = None;
            } else if fence.is_none() {
                fence = marker;
            }
            continue;
        }

        let mut cursor = 0;
        while cursor < body.len() {
            if body[cursor] != BACKTICK || is_escaped(body, cursor) {
                cursor += 1;
                continue;
            }
            let run_end = cursor + body[cursor..].iter().take_while(|&&unit| unit == BACKTICK).count();
            let delimiter = &body[cursor..run_end];
            let masked_end = js::index_of(body, delimiter, run_end).map_or(body.len(), |close| close + delimiter.len());
            masked[offset + cursor..offset + masked_end].fill(SPACE);
            cursor = masked_end;
        }
    }
    masked
}

/// `findClosingBracket(masked, start)` (line 121).
fn find_closing_bracket(masked: &[u16], start: usize) -> Option<usize> {
    for index in start..masked.len() {
        if masked[index] == CLOSE_BRACKET && !is_escaped(masked, index) {
            return Some(index);
        }
        if masked[index] == NEWLINE {
            return None;
        }
    }
    None
}

fn is_space_tab_newline(unit: u16) -> bool {
    unit == SPACE || unit == TAB || unit == NEWLINE
}

/// `parseInlineDestination(markdown, masked, openIndex)` (line 129): the destination and the index after `)`.
fn parse_inline_destination(markdown: &[u16], masked: &[u16], open_index: usize) -> Option<(Vec<u16>, usize)> {
    let mut cursor = open_index + 1;
    while masked.get(cursor).is_some_and(|&unit| is_space_tab_newline(unit)) {
        cursor += 1;
    }
    let source;
    if masked.get(cursor) == Some(&LESS) {
        let close_angle = js::index_of(masked, &[GREATER], cursor + 1)?;
        source = markdown[cursor + 1..close_angle].to_vec();
        cursor = close_angle + 1;
    } else {
        let source_start = cursor;
        let mut nested = 0usize;
        while cursor < masked.len() {
            let character = masked[cursor];
            if character == NEWLINE || ((character == SPACE || character == TAB) && nested == 0) {
                break;
            }
            if character == OPEN_PAREN && !is_escaped(masked, cursor) {
                nested += 1;
            }
            if character == CLOSE_PAREN && !is_escaped(masked, cursor) {
                if nested == 0 {
                    break;
                }
                nested -= 1;
            }
            cursor += 1;
        }
        source = markdown[source_start..cursor].to_vec();
    }

    let mut quote: Option<u16> = None;
    let mut nested = 0usize;
    while cursor < masked.len() {
        let character = masked[cursor];
        if character == NEWLINE {
            return None;
        }
        if (character == u16::from(b'"') || character == u16::from(b'\'')) && !is_escaped(masked, cursor) {
            quote = match quote {
                Some(open) if open == character => None,
                Some(open) => Some(open),
                None => Some(character),
            };
        } else if quote.is_none() {
            if character == OPEN_PAREN && !is_escaped(masked, cursor) {
                nested += 1;
            }
            if character == CLOSE_PAREN && !is_escaped(masked, cursor) {
                if nested == 0 {
                    return Some((source, cursor + 1));
                }
                nested -= 1;
            }
        }
        cursor += 1;
    }
    None
}

/// `normalizeReferenceLabel(value)` (line 172): trimmed, whitespace runs as one space, lowercased.
fn normalize_reference_label(value: &[u16]) -> Vec<u16> {
    let mut collapsed = Vec::with_capacity(value.len());
    let mut in_space = false;
    for &unit in js::trim(value) {
        if js::is_space(unit) {
            if !in_space {
                collapsed.push(SPACE);
            }
            in_space = true;
        } else {
            collapsed.push(unit);
            in_space = false;
        }
    }
    to_lower_case(&collapsed)
}

/// `/^[ \t]{0,3}\[([^\]\n]+)\]:[ \t]*/` on a line: the label's range and the match's length.
fn match_definition(line: &[u16]) -> Option<((usize, usize), usize)> {
    let open = indent(line);
    if line.get(open) != Some(&OPEN_BRACKET) {
        return None;
    }
    let label_end = open + 1 + line[open + 1..].iter().take_while(|&&unit| unit != CLOSE_BRACKET && unit != NEWLINE).count();
    if label_end == open + 1 || line.get(label_end) != Some(&CLOSE_BRACKET) || line.get(label_end + 1) != Some(&COLON) {
        return None;
    }
    let end = label_end + 2 + line[label_end + 2..].iter().take_while(|&&unit| unit == SPACE || unit == TAB).count();
    Some(((open + 1, label_end), end))
}

/// `collectDefinitions(markdown, masked)` (line 174): normalized label to canonical source; a later definition
/// replaces an earlier one (`Map.prototype.set`).
fn collect_definitions(markdown: &[u16], masked: &[u16]) -> HashMap<Vec<u16>, Vec<u16>> {
    let mut definitions = HashMap::new();
    for (offset, line_end) in lines(masked) {
        let line = &masked[offset..line_end];
        let Some(((label_start, label_end), matched)) = match_definition(line) else {
            continue;
        };
        let destination_start = offset + matched;
        let source: Vec<u16> = if masked.get(destination_start) == Some(&LESS) {
            match js::index_of(masked, &[GREATER], destination_start + 1) {
                Some(close) if close < line_end => markdown[destination_start + 1..close].to_vec(),
                _ => Vec::new(),
            }
        } else {
            let mut end = destination_start;
            let mut nested = 0usize;
            while end < line_end {
                let character = masked[end];
                if is_space_tab_newline(character) && nested == 0 {
                    break;
                }
                if character == OPEN_PAREN && !is_escaped(masked, end) {
                    nested += 1;
                }
                if character == CLOSE_PAREN && !is_escaped(masked, end) && nested > 0 {
                    nested -= 1;
                }
                end += 1;
            }
            markdown[destination_start..end].to_vec()
        };
        if let Some(canonical) = canonicalize(&source).filter(|canonical| !canonical.is_empty() && is_supported(canonical)) {
            definitions.insert(normalize_reference_label(&line[label_start..label_end]), canonical);
        }
    }
    definitions
}

/// The `source` of each item `extractAssistantImageReferences(markdown)` (line 205) returns, in order.
pub fn references(markdown: &[u16]) -> Vec<Vec<u16>> {
    let mut references = Vec::new();
    if markdown.is_empty() || !markdown.contains(&OPEN_BRACKET) {
        return references;
    }
    let masked = mask_code(markdown);
    let definitions = collect_definitions(markdown, &masked);
    let lookup = |label: &[u16]| definitions.get(&normalize_reference_label(label)).cloned();

    let mut index = 0;
    while index < masked.len() {
        let image = masked[index] == BANG && masked.get(index + 1) == Some(&OPEN_BRACKET) && !is_escaped(&masked, index);
        let link = masked[index] == OPEN_BRACKET && (index == 0 || masked[index - 1] != BANG) && !is_escaped(&masked, index);
        if !image && !link {
            index += 1;
            continue;
        }
        let bracket_start = if image { index + 1 } else { index };
        let Some(bracket_end) = find_closing_bracket(&masked, bracket_start + 1) else {
            index += 1;
            continue;
        };
        let caption = js::trim(&unescape(&markdown[bracket_start + 1..bracket_end], b"\\[]")).to_vec();
        let mut end = bracket_end + 1;
        let source: Option<Vec<u16>>;

        if masked.get(end) == Some(&OPEN_PAREN) {
            let Some((destination, parsed_end)) = parse_inline_destination(markdown, &masked, end) else {
                index += 1;
                continue;
            };
            source = canonicalize(&destination);
            end = parsed_end;
        } else if image && masked.get(end) == Some(&OPEN_BRACKET) {
            let Some(reference_end) = find_closing_bracket(&masked, end + 1) else {
                index += 1;
                continue;
            };
            let label = &markdown[end + 1..reference_end];
            source = lookup(if label.is_empty() { &caption } else { label });
            end = reference_end + 1;
        } else if image {
            source = lookup(&caption);
        } else {
            source = None;
        }

        match source {
            Some(source) if !source.is_empty() && is_supported(&source) => {
                references.push(source);
                index = index.max(end - 1);
            }
            _ => {}
        }
        index += 1;
    }
    references
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(text: &str) -> Vec<u16> {
        js::units(text)
    }

    fn canon(text: &str) -> Option<String> {
        canonicalize(&u(text)).map(|units| String::from_utf16_lossy(&units))
    }

    fn canon_units(units: &[u16]) -> Option<String> {
        canonicalize(units).map(|units| String::from_utf16_lossy(&units))
    }

    fn refs(text: &str) -> Vec<String> {
        references(&u(text)).iter().map(|units| String::from_utf16_lossy(units)).collect()
    }

    fn hex_units(field: &str) -> Vec<u16> {
        (0..field.len() / 4)
            .map(|at| u16::from_str_radix(&field[at * 4..at * 4 + 4], 16).unwrap_or(0))
            .collect()
    }

    fn optional(field: &str) -> Option<Vec<u16>> {
        (field != "-").then(|| hex_units(field))
    }

    // Expected values from Node 26 running assistant-image-sources.js (BH15-probes/make-cases.mjs has the method);
    // Electron's Node gives every one of its 22,731 cases the same.
    #[test]
    fn canonical_sources_match_node() {
        let cases: &[(&str, Option<&str>)] = &[
            ("a.png", Some("a.png")),
            ("C:\\Users\\me\\a.png", Some("C:/Users/me/a.png")),
            ("file:///C:/Users/me/a.png", Some("C:/Users/me/a.png")),
            ("file:///c|/x.png", Some("c:/x.png")),
            ("file://localhost/tmp/a.png", Some("/tmp/a.png")),
            ("file://host/share/a.png", Some("/share/a.png")),
            ("file:///tmp/a%20b.png", Some("/tmp/a b.png")),
            ("file:///tmp/%ff.png", Some("/tmp/%ff.png")),
            ("/api/fs/raw?path=/tmp/a+b.png", Some("/tmp/a b.png")),
            ("/api/fs/raw?path=/tmp/a%2Bb.png", Some("/tmp/a+b.png")),
            ("/api/fs/raw?path=/tmp/100%.png", Some("/tmp/100%.png")),
            ("/api/fs/raw?path=%252Ftmp", Some("/tmp")),
            ("/api/fs/raw?path=C:%5Cx%5Ca.png", Some("C:/x/a.png")),
            ("/api/fs/raw?path=", None),
            ("/api/fs/x/../raw?path=a.png", Some("a.png")),
            ("/api/fs/%2e/raw?path=a.png", Some("a.png")),
            ("https://devryan.invalid:443/api/fs/raw?path=a.png", Some("a.png")),
            (
                "https://devryan.invalid:444/api/fs/raw?path=a.png",
                Some("https://devryan.invalid:444/api/fs/raw?path=a.png"),
            ),
            ("//host/x.png", Some("https://host/x.png")),
            ("\\\\host\\x.png", Some("/host/x.png")),
            ("http:foo.png", Some("http://foo.png/")),
            ("https:foo.png", None),
            ("HTTP://EXAMPLE.COM:80/A.PNG#x", Some("http://example.com/A.PNG")),
            ("http://0x7f.1/a.png", Some("http://127.0.0.1/a.png")),
            ("http://1.2.3.4.5/a.png", None),
            ("http://[::1]:8080/a.png", Some("http://[::1]:8080/a.png")),
            ("http://[1:0:0:1:0:0:0:0]/a.png", Some("http://[1:0:0:1::]/a.png")),
            ("http://[::ffff:192.168.0.1]/a.png", Some("http://[::ffff:c0a8:1]/a.png")),
            ("http://u:p@h/a.png", Some("http://u:p@h/a.png")),
            ("http://us er:p@ss@h/a.png", Some("http://us%20er:p%40ss@h/a.png")),
            ("http://h:65536/a.png", None),
            ("http://h\t/a\n.p\rng", Some("http://h/a.png")),
            ("\u{0000}\u{001f} http://h/a.png \u{0001}", Some("http://h/a.png")),
            ("data:image/png;base64,AAAA", Some("data:image/png;base64,AAAA")),
            ("DATA:IMAGE/PNG;base64,AAAA", Some("DATA:IMAGE/PNG;base64,AAAA")),
            ("data:image/svg+xml,<svg/>", None),
            ("<a b.png>", Some("a b.png")),
            ("<>", None),
            ("a\\(1\\).png", Some("a(1).png")),
            ("mailto:a.png", None),
            ("C:x.png", None),
            ("%zz.png", Some("%zz.png")),
            ("%C3%A9.png", Some("é.png")),
            ("foo%3Abar.png", Some("foo:bar.png")),
            ("http://é.com/a.png", Some("http://xn--9ca.com/a.png")),
            ("http://%e9.com/a.png", None),
            ("http://ex%41mple.com/a.png", Some("http://example.com/a.png")),
            ("http://h/a^`{}|.png", Some("http://h/a%5E%60%7B%7D|.png")),
            ("http://h/a.png?'x\"<>", Some("http://h/a.png?%27x%22%3C%3E")),
            ("blob:https://devryan.invalid/api/fs/raw?path=a.png", None),
            ("   ", None),
        ];
        for (input, expected) in cases {
            assert_eq!(canon(input).as_deref(), *expected, "canonicalize({input:?})");
        }
    }

    #[test]
    fn supported_sources_match_node() {
        let cases: &[(&str, bool)] = &[
            ("a.png", true),
            ("a.PNG#frag", true),
            ("a.txt", false),
            ("http://h/a.png?x", true),
            ("/api/fs/raw?path=a.gif", true),
            ("/api/fs/raw?path=a.gif&x=.txt", true),
            ("file:///C:/x.webp", true),
            ("data:image/webp;", true),
            ("data:image/gif", false),
            ("x.İ", false),
            ("http://h/a.pKng", false),
            ("C:/a.png?x#y", true),
            ("foo:bar.png", false),
            ("foo%3Abar.png", true),
            ("http://h/.png", true),
            ("http://h/a.png.", false),
            ("<a.jpeg>", true),
            ("mailto:a.png", false),
        ];
        for (input, expected) in cases {
            assert_eq!(is_supported(&u(input)), *expected, "is_supported({input:?})");
        }
    }

    #[test]
    fn markdown_references_match_node() {
        let cases: &[(&str, &[&str])] = &[
            ("![a](a.png)", &["a.png"]),
            ("![a](a.png \"title\")", &["a.png"]),
            ("![a](a.png 'ti)tle')", &["a.png"]),
            ("![a](<a b.png>)", &["a b.png"]),
            ("![a](a(1).png)", &["a(1).png"]),
            ("[link](http://h/a.png)", &["http://h/a.png"]),
            ("\\![a](a.png)", &[]),
            ("!\\[a](a.png)", &[]),
            ("![a][r]\n\n[r]: a.png", &["a.png"]),
            ("![a][]\n\n[A]: a.png", &["a.png"]),
            ("![x][ R  Lab ]\n[r lab]: <a b.png>", &["a b.png"]),
            ("![ΣΣ][]\n[σς]: s.png", &["s.png"]),
            ("![ΣΣ][]\n[σσ]: s.png", &[]),
            ("![x][İ]\n[i̇]: i.png", &["i.png"]),
            ("![a][r]\n[r]: a.png\n[r]: b.png", &["b.png"]),
            ("![a][r]\n    [r]: a.png", &[]),
            ("```\n![a](a.png)\n```\n![b](b.png)", &["b.png"]),
            ("~~~\n![a](a.png)", &[]),
            ("````\n```\n![a](a.png)\n````\n![b](b.png)", &["b.png"]),
            ("`![a](a.png)` ![b](b.gif)", &["b.gif"]),
            ("``x`![a](a.png)``", &[]),
            ("![a](http://h/a.png#frag) ![b](http://h/a.png)", &["http://h/a.png", "http://h/a.png"]),
            ("[![inner](a.png)](b.png)", &["a.png"]),
            ("![a](a.png \"unterminated)", &[]),
            ("![a](a.png\n)", &[]),
        ];
        for (input, expected) in cases {
            assert_eq!(refs(input), *expected, "references({input:?})");
        }
    }

    #[test]
    fn lone_surrogates_match_node() {
        // '\ud800.png' and '%ED%A0%80.png' stay as they are; a lone surrogate in a URL reads as U+FFFD.
        let lone = [0xd800, u16::from(b'.'), u16::from(b'p'), u16::from(b'n'), u16::from(b'g')];
        assert_eq!(canonicalize(&lone), Some(lone.to_vec()));
        assert!(is_supported(&lone));
        assert_eq!(canon("%ED%A0%80.png").as_deref(), Some("%ED%A0%80.png"));
        let mut remote = u("http://h/");
        remote.extend_from_slice(&lone);
        assert_eq!(canon_units(&remote).as_deref(), Some("http://h/%EF%BF%BD.png"));
        let mut host = u("http://");
        host.push(0xd800);
        host.extend(u("/a.png"));
        assert_eq!(canonicalize(&host), None);
        let mut markdown = u("![x][");
        markdown.push(0xd800);
        markdown.extend(u("]\n["));
        markdown.push(0xd800);
        markdown.extend(u("]: a.png"));
        assert_eq!(references(&markdown), vec![u("a.png")]);
    }

    #[test]
    fn differential_against_node() {
        let Ok(path) = std::env::var("DEVRYAN_IMAGE_SOURCES_CASES") else {
            eprintln!("note: DEVRYAN_IMAGE_SOURCES_CASES is not set; the differential cases did not run");
            return;
        };
        let text = std::fs::read_to_string(&path).expect("the case file");
        let (mut total, mut limited, mut failures) = (0usize, 0usize, Vec::new());
        for line in text.lines().filter(|line| !line.is_empty()) {
            let fields: Vec<&str> = line.split('\t').collect();
            let input = hex_units(fields[1]);
            total += 1;
            let before = crate::url::idna_limit_hits();
            let ok = match fields[0] {
                "C" => canonicalize(&input) == optional(fields[2]),
                "S" => is_supported(&input) == (fields[2] == "1"),
                "R" => references(&input) == fields[2..].iter().map(|field| hex_units(field)).collect::<Vec<_>>(),
                "U" => {
                    let got = Url::parse(&input);
                    match (fields[2], got) {
                        ("-", None) => true,
                        ("-", Some(_)) | (_, None) => false,
                        (_, Some(url)) => {
                            u(&url.href()) == hex_units(fields[2])
                                && u(&url.pathname()) == hex_units(fields[3])
                                && url.search_param("path").map(|value| u(&value)) == optional(fields[4])
                        }
                    }
                }
                other => panic!("unknown case kind {other}"),
            };
            if !ok {
                if crate::url::idna_limit_hits() != before {
                    if limited < 5 {
                        eprintln!("under the limit: {:?}", String::from_utf16_lossy(&input));
                    }
                    limited += 1;
                } else {
                    failures.push(line.to_string());
                }
            }
        }
        eprintln!(
            "differential: {total} cases, {limited} divergent under the non-ASCII domain limit, {} failures",
            failures.len()
        );
        assert!(
            failures.is_empty(),
            "{} divergences, first: {:?}",
            failures.len(),
            &failures[..failures.len().min(10)]
        );
    }
}
