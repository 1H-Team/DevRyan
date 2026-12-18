//! project-icon-routes.js `parseProjectIconDataUrl(value)` and `normalizeProjectIconMime(value)`.
//!
//! The value, trimmed (JavaScript's `trim`), must match `/^data:([^;,]+);base64,([A-Za-z0-9+/=\s]+)$/i` (ASCII letters
//! only fold under `i` without `u`; `\s` is JavaScript's white space and line terminators); its type must normalize to
//! PNG, JPEG or SVG; the payload, its `\s` removed, is decoded by Node's lenient `Buffer.from(x, 'base64')` (decoding
//! stops at the first `=`; a lone last character gives nothing), and the bytes must be 1 to 5 MB.

use devryan_js_layer::js::{JsStr, Value};
use devryan_route_pwa_static::jsx;

use crate::plant::{self, Plant};

/// `projectIconMaxBytes`.
pub const MAX_BYTES: usize = 5 * 1024 * 1024;
const MIME_TO_EXTENSION: &[(&str, &str)] = &[
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/svg+xml", "svg"),
    ("image/webp", "webp"),
    ("image/x-icon", "ico"),
];

/// `projectIconMimeToExtension[mime]`.
pub fn extension_of(mime: &str) -> Option<&'static str> {
    MIME_TO_EXTENSION.iter().find(|(name, _)| *name == mime).map(|(_, extension)| *extension)
}

/// `projectIconExtensionToMime[extension]` (an extension already lower-cased).
pub fn mime_of_extension(extension: &[u16]) -> Option<&'static str> {
    MIME_TO_EXTENSION
        .iter()
        .find(|(_, known)| known.encode_utf16().eq(extension.iter().copied()))
        .map(|(mime, _)| *mime)
}

/// `normalizeProjectIconMime(value)`: a supported type, trimmed and lower-cased (`image/jpg` read as `image/jpeg`).
pub fn normalize_mime(value: &Value) -> Option<&'static str> {
    let Value::String(text) = value else { return None };
    let lower = jsx::to_lower(devryan_config_text::js::trim(text.units()));
    if lower.iter().copied().eq("image/jpg".encode_utf16()) && !plant::on(Plant::JpgAliasDropped) {
        return Some("image/jpeg");
    }
    MIME_TO_EXTENSION
        .iter()
        .find(|(mime, _)| mime.encode_utf16().eq(lower.iter().copied()))
        .map(|(mime, _)| *mime)
}

/// What the parse gives: the type and the bytes, or the 400 answer's message.
#[derive(Debug, PartialEq, Eq)]
pub enum Parsed {
    Icon { mime: &'static str, bytes: Vec<u8> },
    Refused(&'static str),
}

/// `/^data:/i` then `[^;,]+` then `;base64,` (`i`): the type text and the payload, or `None`.
fn split(text: &[u16]) -> Option<(&[u16], &[u16])> {
    let starts = |at: usize, literal: &str| -> bool {
        let wanted: Vec<u16> = literal.encode_utf16().collect();
        text.get(at..at + wanted.len()).is_some_and(|got| {
            got.iter().zip(&wanted).all(|(a, b)| {
                if plant::on(Plant::DataUrlCaseSensitive) {
                    a == b
                } else {
                    u8::try_from(*a).is_ok_and(|a| a.eq_ignore_ascii_case(&(*b as u8)))
                }
            })
        })
    };
    if !starts(0, "data:") {
        return None;
    }
    let stop = 5 + text[5..].iter().position(|unit| *unit == u16::from(b';') || *unit == u16::from(b','))?;
    if stop == 5 || !starts(stop, ";base64,") {
        return None;
    }
    let payload = &text[stop + 8..];
    let allowed = |unit: u16| u8::try_from(unit).is_ok_and(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/' || byte == b'=') || space(unit);
    if payload.is_empty() || !payload.iter().all(|unit| allowed(*unit)) {
        return None;
    }
    Some((&text[5..stop], payload))
}

/// JavaScript's `\s` (ASCII white space only under the planted change).
fn space(unit: u16) -> bool {
    if plant::on(Plant::UnicodeBlanksRefused) {
        matches!(unit, 0x09..=0x0d | 0x20)
    } else {
        jsx::is_js_space(unit)
    }
}

/// `parseProjectIconDataUrl(value)`.
pub fn parse(value: &Value) -> Parsed {
    let Value::String(text) = value else {
        return Parsed::Refused("dataUrl is required");
    };
    let trimmed: &[u16] = if plant::on(Plant::DataUrlUntrimmed) {
        text.units()
    } else {
        devryan_config_text::js::trim(text.units())
    };
    let Some((mime, payload)) = split(trimmed) else {
        return Parsed::Refused("Invalid dataUrl format");
    };
    let mime = normalize_mime(&Value::String(JsStr::from_units(mime.to_vec())));
    let allowed = if plant::on(Plant::WebpAccepted) {
        &["image/png", "image/jpeg", "image/svg+xml", "image/webp"][..]
    } else {
        &["image/png", "image/jpeg", "image/svg+xml"][..]
    };
    let Some(mime) = mime.filter(|mime| allowed.contains(mime)) else {
        return Parsed::Refused("Icon must be PNG, JPEG, or SVG");
    };
    // `match[2].replace(/\s+/g, '')`: what is left is ASCII of the alphabet and `=`.
    let base64: Vec<u8> = payload.iter().filter(|unit| !space(**unit)).map(|unit| *unit as u8).collect();
    let bytes = if plant::on(Plant::Base64PastPadding) {
        let kept: Vec<u8> = base64.iter().copied().filter(|byte| *byte != b'=').collect();
        devryan_route_common::answer::base64_decode(&kept)
    } else {
        devryan_route_common::answer::base64_decode(&base64)
    };
    if bytes.is_empty() && !plant::on(Plant::EmptyAccepted) {
        return Parsed::Refused("Icon content is empty");
    }
    let over = if plant::on(Plant::SizeLimitOffByOne) {
        bytes.len() >= MAX_BYTES
    } else {
        bytes.len() > MAX_BYTES
    };
    if over {
        return Parsed::Refused("Icon exceeds size limit (5 MB)");
    }
    Parsed::Icon { mime, bytes }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(text: &str) -> Parsed {
        parse(&Value::String(JsStr::from(text)))
    }

    fn icon(mime: &'static str, bytes: &[u8]) -> Parsed {
        Parsed::Icon { mime, bytes: bytes.to_vec() }
    }

    #[test]
    fn as_node_parses() {
        assert_eq!(parse(&Value::Number(7.0)), Parsed::Refused("dataUrl is required"));
        assert_eq!(parse(&Value::Undefined), Parsed::Refused("dataUrl is required"));
        assert_eq!(p("https://example.com/icon.png"), Parsed::Refused("Invalid dataUrl format"));
        assert_eq!(p("data:image/png,iVBORw0K"), Parsed::Refused("Invalid dataUrl format"));
        assert_eq!(p("data:image/png;base64,iVBO_Rw0K"), Parsed::Refused("Invalid dataUrl format"));
        assert_eq!(p("data:image/png;charset=x;base64,QUJD"), Parsed::Refused("Invalid dataUrl format"));
        assert_eq!(p("data:;base64,QUJD"), Parsed::Refused("Invalid dataUrl format"));
        assert_eq!(p("data:image/gif;base64,QUJD"), Parsed::Refused("Icon must be PNG, JPEG, or SVG"));
        assert_eq!(p("data:image/webp;base64,QUJD"), Parsed::Refused("Icon must be PNG, JPEG, or SVG"));
        assert_eq!(p("data:image/png;base64,===="), Parsed::Refused("Icon content is empty"));
        // Trimmed, a payload of only blanks is no payload: the pattern needs one character.
        assert_eq!(p("data:image/png;base64, \n "), Parsed::Refused("Invalid dataUrl format"));
        assert_eq!(p("data:image/png;base64,= \n ="), Parsed::Refused("Icon content is empty"));
        assert_eq!(p("data:image/png;base64,Q"), Parsed::Refused("Icon content is empty"));
        // Node: Buffer.from('QUJD=REVG', 'base64') is [65, 66, 67]; 'QUJDRA' is [65, 66, 67, 68].
        assert_eq!(p("data:image/png;base64,QUJD=REVG"), icon("image/png", b"ABC"));
        assert_eq!(p("data:image/png;base64,QUJDRA"), icon("image/png", b"ABCD"));
        assert_eq!(p("DATA:Image/JPG;BASE64,QUJD"), icon("image/jpeg", b"ABC"));
        assert_eq!(p("data: image/jpeg ;base64,QUJD"), icon("image/jpeg", b"ABC"));
        assert_eq!(p("  data:image/svg+xml;base64,QU JD\n"), icon("image/svg+xml", b"ABC"));
        // `\s` and `trim` take U+FEFF and U+3000.
        assert_eq!(p("\u{feff}data:image/png;base64,QU\u{feff}\u{3000}JD "), icon("image/png", b"ABC"));
        let big = devryan_route_common::answer::base64(&vec![0x2a; MAX_BYTES]);
        assert_eq!(p(&format!("data:image/png;base64,{big}")), icon("image/png", &vec![0x2a; MAX_BYTES]));
        let over = devryan_route_common::answer::base64(&vec![0x2a; MAX_BYTES + 1]);
        assert_eq!(p(&format!("data:image/png;base64,{over}")), Parsed::Refused("Icon exceeds size limit (5 MB)"));
    }

    #[test]
    fn mimes() {
        let m = |text: &str| normalize_mime(&Value::String(JsStr::from(text)));
        assert_eq!(m(" IMAGE/JPG "), Some("image/jpeg"));
        assert_eq!(m("image/x-icon"), Some("image/x-icon"));
        assert_eq!(m("image/gif"), None);
        assert_eq!(normalize_mime(&Value::Number(1.0)), None);
        assert_eq!(mime_of_extension(&"ico".encode_utf16().collect::<Vec<_>>()), Some("image/x-icon"));
        assert_eq!(mime_of_extension(&"jpeg".encode_utf16().collect::<Vec<_>>()), None);
    }
}
