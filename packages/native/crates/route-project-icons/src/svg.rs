//! project-icon-routes.js's SVG theming: `normalizeProjectIconThemeVariant`, `normalizeProjectIconColor` and
//! `applyProjectIconSvgTheme(svgMarkup, themeVariant, iconColor)` on `data.toString('utf8')`.
//!
//! The file's bytes are read as UTF-8 with each ill-formed sequence one U+FFFD (the WHATWG decoder's maximal subparts,
//! as Node's `toString('utf8')` and Rust's `from_utf8_lossy` both do); the opening tag is the first `<svg` (ASCII
//! letters in any case: `i` without `u`) not followed by an ASCII word character (`\b`), its end the first `>` after
//! it; the style element goes right after that `>`; the text is sent as UTF-8. Every pattern is ASCII, so the search
//! runs on the UTF-8 bytes: a byte of a non-ASCII character is never one of them, nor a word character.

use devryan_js_layer::js::Value;
use devryan_route_pwa_static::jsx;

use crate::plant::{self, Plant};

/// `normalizeProjectIconThemeVariant(value)`: `light` or `dark`, trimmed and lower-cased.
pub fn theme_variant(value: &Value) -> Option<&'static str> {
    let Value::String(text) = value else { return None };
    let normalized = if plant::on(Plant::ThemeUnnormalized) {
        text.units().to_vec()
    } else {
        jsx::to_lower(devryan_config_text::js::trim(text.units()))
    };
    ["light", "dark"].into_iter().find(|name| name.encode_utf16().eq(normalized.iter().copied()))
}

/// `normalizeProjectIconColor(value)`: the trimmed text when it is `#` and 3, 4, 6 or 8 hex digits.
pub fn icon_color(value: &Value) -> Option<String> {
    let Value::String(text) = value else { return None };
    let trimmed = if plant::on(Plant::ColorUntrimmed) {
        text.units()
    } else {
        devryan_config_text::js::trim(text.units())
    };
    let lengths: &[usize] = if plant::on(Plant::ColorFiveDigits) { &[3, 4, 5, 6, 8] } else { &[3, 4, 6, 8] };
    let (&first, digits) = trimmed.split_first()?;
    let hex = digits.iter().all(|unit| u8::try_from(*unit).is_ok_and(|byte| byte.is_ascii_hexdigit()));
    (first == u16::from(b'#') && hex && lengths.contains(&digits.len())).then(|| String::from_utf16_lossy(trimmed))
}

/// `projectIconThemeColors[variant]`.
fn theme_color(variant: &str) -> &'static str {
    if variant == "light" { "#111111" } else { "#f5f5f5" }
}

/// Whether the byte is a word character of `\b` (ASCII letters, digits, `_`).
fn word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `svgMarkup.search(/<svg\b/i)` on the UTF-8 text.
fn svg_tag(text: &[u8]) -> Option<usize> {
    text.windows(4).enumerate().find_map(|(at, window)| {
        let name = &window[1..];
        let named = if plant::on(Plant::SvgTagCaseSensitive) {
            name == b"svg"
        } else {
            name.eq_ignore_ascii_case(b"svg")
        };
        let bounded = plant::on(Plant::SvgWordBoundaryDropped) || text.get(at + 4).is_none_or(|next| !word(*next));
        (window[0] == b'<' && named && bounded).then_some(at)
    })
}

/// `applyProjectIconSvgTheme(data.toString('utf8'), variant, color)` as the UTF-8 bytes `res.send` writes.
pub fn themed(data: &[u8], variant: Option<&str>, color: Option<&str>) -> Vec<u8> {
    let text: Vec<u8> = if plant::on(Plant::SvgLossyDropped) {
        data.to_vec()
    } else {
        String::from_utf8_lossy(data).into_owned().into_bytes()
    };
    let Some(color) = color.or_else(|| variant.map(theme_color)) else {
        return text;
    };
    let Some(tag) = svg_tag(&text) else { return text };
    let Some(end) = text[tag..].iter().position(|byte| *byte == b'>').map(|offset| tag + offset) else {
        return text;
    };
    let style = format!("<style data-devryan-theme-icon=\"1\">:root{{color:{color}!important;}}</style>");
    let at = if plant::on(Plant::StyleBeforeTag) { tag } else { end + 1 };
    let mut out = Vec::with_capacity(text.len() + style.len());
    out.extend_from_slice(&text[..at]);
    out.extend_from_slice(style.as_bytes());
    out.extend_from_slice(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use devryan_js_layer::js::JsStr;

    fn s(text: &str) -> Value {
        Value::String(JsStr::from(text))
    }

    #[test]
    fn variants_and_colors() {
        assert_eq!(theme_variant(&s(" DARK ")), Some("dark"));
        assert_eq!(theme_variant(&s("sepia")), None);
        assert_eq!(theme_variant(&Value::Undefined), None);
        assert_eq!(icon_color(&s(" #AbCd ")).as_deref(), Some("#AbCd"));
        assert_eq!(icon_color(&s("#12345678")).as_deref(), Some("#12345678"));
        assert_eq!(icon_color(&s("#12345")), None);
        assert_eq!(icon_color(&s("red")), None);
        assert_eq!(icon_color(&s("#")), None);
    }

    #[test]
    fn theming_as_the_javascript() {
        let style = |color: &str| format!("<style data-devryan-theme-icon=\"1\">:root{{color:{color}!important;}}</style>");
        assert_eq!(
            themed(b"<svg a=\"1\"><g/></svg>", Some("light"), None),
            format!("<svg a=\"1\">{}<g/></svg>", style("#111111")).into_bytes()
        );
        assert_eq!(
            themed(b"<svg><g/></svg>", Some("dark"), Some("#abc")),
            format!("<svg>{}<g/></svg>", style("#abc")).into_bytes()
        );
        // `<svgfoo` is no tag; `<SVG` is.
        assert_eq!(
            themed(b"<svgfoo/><SVG v><g/></SVG>", Some("dark"), None),
            format!("<svgfoo/><SVG v>{}<g/></SVG>", style("#f5f5f5")).into_bytes()
        );
        assert_eq!(themed(b"<html></html>", Some("dark"), None), b"<html></html>".to_vec());
        assert_eq!(themed(b"<?xml?><svg", Some("dark"), None), b"<?xml?><svg".to_vec());
        // Bytes that are not UTF-8 become U+FFFD, a BOM stays.
        let bytes = [&[0xef, 0xbb, 0xbf, 0xff, 0xc3][..], "<svg a=\"é\">".as_bytes(), &[0xe2, 0x82], b"</svg>"].concat();
        let expected = format!("\u{feff}\u{fffd}\u{fffd}<svg a=\"é\">{}\u{fffd}</svg>", style("#f5f5f5"));
        assert_eq!(themed(&bytes, Some("dark"), None), expected.into_bytes());
    }
}
