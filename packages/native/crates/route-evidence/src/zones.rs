//! luxon 3.7.2 `IANAZone.isValidZone(zone)`: `new Intl.DateTimeFormat('en-US', { timeZone: zone }).format()` does
//! not throw on Electron's Node, the runtime the product's server runs in (V8 and its ICU). That takes:
//!
//! - an offset, `^[+\-−]([01]\d|2[0-3])(:?[0-5]\d)?$`;
//! - a name ICU knows, in any letter case: the list in src/zones.txt (lower-cased), written by
//!   tests/generate-schedule-vectors.mjs under Electron's Node and held to it by tests/schedule_vectors.rs (its ICU
//!   takes `Factory`, Node 26's does not).

use std::sync::OnceLock;

use crate::plant::{self, Plant};

static NAMES: &str = include_str!("zones.txt");

fn names() -> &'static [&'static str] {
    static LIST: OnceLock<Vec<&'static str>> = OnceLock::new();
    LIST.get_or_init(|| NAMES.lines().filter(|line| !line.is_empty()).collect())
}

fn digit(unit: u16) -> Option<u16> {
    (u16::from(b'0')..=u16::from(b'9')).contains(&unit).then(|| unit - u16::from(b'0'))
}

/// `^[+\-−]([01]\d|2[0-3])(:?[0-5]\d)?$`.
fn offset(zone: &[u16]) -> bool {
    let Some((sign, rest)) = zone.split_first() else {
        return false;
    };
    if !matches!(*sign, 0x2b | 0x2d | 0x2212) || rest.len() < 2 {
        return false;
    }
    let (Some(tens), Some(ones)) = (digit(rest[0]), digit(rest[1])) else {
        return false;
    };
    if tens * 10 + ones > 23 {
        return false;
    }
    let minutes = match &rest[2..] {
        [] => return true,
        [colon, rest @ ..] if *colon == u16::from(b':') => rest,
        _ if plant::on(Plant::ZoneOffsetColonRequired) => return false,
        rest => rest,
    };
    matches!(minutes, [tens, ones] if digit(*tens).is_some_and(|tens| tens <= 5) && digit(*ones).is_some())
}

/// `IANAZone.isValidZone(zone)` of a string.
pub fn valid(zone: &[u16]) -> bool {
    if zone.is_empty() {
        return false;
    }
    if offset(zone) {
        return true;
    }
    let Ok(text) = String::from_utf16(zone) else {
        return false;
    };
    if !text.is_ascii() {
        return false;
    }
    let lowered = if plant::on(Plant::ZoneCaseSensitive) {
        text
    } else {
        text.to_ascii_lowercase()
    };
    names().binary_search(&lowered.as_str()).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> bool {
        valid(&text.encode_utf16().collect::<Vec<u16>>())
    }

    #[test]
    fn names_and_offsets() {
        assert!(names().windows(2).all(|pair| pair[0] < pair[1]));
        assert!(v("UTC") && v("us/pacific") && v("+05:30") && v("\u{2212}05") && v("-0559"));
        assert!(!v("") && !v(" UTC") && !v("+24:00") && !v("+05:60") && !v("Mars/Phobos"));
    }
}
