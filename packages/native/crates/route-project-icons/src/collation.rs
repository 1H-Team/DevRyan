//! `String.prototype.localeCompare(that)` with no locale or options, for printable ASCII: copied from
//! devryan-client-engine's src/js/collation.rs (`locale_compare`, package C12; held to V8 there by
//! tests/collation_vectors.rs), which this crate does not depend on (a client crate, not a route crate). V8's default
//! collator is ICU's root collation: each printable ASCII character has a primary weight (its place in
//! `PRIMARY_ORDER`, a letter's two cases sharing one); two strings compare by their primary weights first, then by
//! case (a lowercase letter before its uppercase one) at the first position that differs. Anything beyond printable
//! ASCII is not placed (`None`): the search falls back to code-unit order for such names, which no scenario holds.

use crate::plant::{self, Plant};

/// Printable ASCII in the root collation's primary order (V8 with ICU 78.2 and 79.1).
const PRIMARY_ORDER: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789abcdefghijklmnopqrstuvwxyz";

/// A printable ASCII unit's primary weight and whether it is an uppercase letter; `None` beyond printable ASCII.
fn weight(unit: u16) -> Option<(usize, bool)> {
    if !(0x20..=0x7e).contains(&unit) {
        return None;
    }
    let upper = (0x41..=0x5a).contains(&unit);
    let folded = if upper { unit + 32 } else { unit };
    let primary = PRIMARY_ORDER.encode_utf16().position(|known| known == folded)?;
    Some((primary, upper))
}

/// `left.localeCompare(right)` in the root collation; `None` when either holds a unit outside printable ASCII.
pub fn locale_compare(left: &[u16], right: &[u16]) -> Option<std::cmp::Ordering> {
    if plant::on(Plant::TieByCodeUnits) {
        return Some(left.cmp(right));
    }
    let left: Vec<(usize, bool)> = left.iter().map(|unit| weight(*unit)).collect::<Option<_>>()?;
    let right: Vec<(usize, bool)> = right.iter().map(|unit| weight(*unit)).collect::<Option<_>>()?;
    let primary = left.iter().map(|(weight, _)| weight).cmp(right.iter().map(|(weight, _)| weight));
    Some(if primary.is_ne() {
        primary
    } else {
        left.iter().map(|(_, upper)| upper).cmp(right.iter().map(|(_, upper)| upper))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering::{Greater, Less};

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn root_collation() {
        // The tie scenario's four folders: '_' < '~' < 'a' < 'B' (code units would put 'B' first).
        let mut names = ["B/favicon.png", "a/favicon.png", "_/favicon.png", "~/favicon.png"].map(units).to_vec();
        names.sort_by(|a, b| locale_compare(a, b).unwrap());
        assert_eq!(names, ["_/favicon.png", "~/favicon.png", "a/favicon.png", "B/favicon.png"].map(units).to_vec());
        assert_eq!(locale_compare(&units("a"), &units("A")), Some(Less));
        assert_eq!(locale_compare(&units("ab"), &units("a")), Some(Greater));
        assert_eq!(locale_compare(&units("é"), &units("e")), None);
    }
}
