//! `String.prototype.localeCompare(that)` with no locale or options (package C12, decision 2 of research file 34
//! §5): V8's default collator, ICU's root collation (CLDR), for printable ASCII only. Each character has a primary
//! weight (its place in `PRIMARY_ORDER`, a letter's two cases sharing one); two strings compare by their primary
//! weights first, then by case (a lowercase letter before its uppercase one) at the first position that differs.
//! Anything else (a control character, which the root collation ignores, or any unit beyond ASCII) is not placed:
//! `None`, which the caller refuses (an inconclusive case, never a guessed order). The order and the rule are
//! held to V8 by `tests/collation_vectors.rs` (`tests/collation-vectors.tsv`, `tests/generate-collation-vectors.mjs`).

/// Printable ASCII in the root collation's primary order (Node 24's V8 with ICU 79.1, `generate-collation-vectors.mjs`).
const PRIMARY_ORDER: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789abcdefghijklmnopqrstuvwxyz";

/// A printable ASCII unit's primary weight and whether it is an uppercase letter; `None` beyond printable ASCII.
fn weight(unit: u16) -> Option<(usize, bool)> {
    if !(0x20..=0x7e).contains(&unit) {
        return None;
    }
    let upper = (0x41..=0x5a).contains(&unit);
    let folded = if upper { unit + 32 } else { unit };
    let primary = PRIMARY_ORDER.encode_utf16().position(|known| known == folded)?;
    Some((
        if crate::plant::on("rv-collate-code-units") {
            usize::from(unit)
        } else {
            primary
        },
        upper,
    ))
}

/// `left.localeCompare(right)` in the root collation: -1, 0 or 1; `None` when either string holds a unit outside
/// printable ASCII.
pub fn locale_compare(left: &[u16], right: &[u16]) -> Option<f64> {
    let left: Vec<(usize, bool)> = left.iter().map(|unit| weight(*unit)).collect::<Option<_>>()?;
    let right: Vec<(usize, bool)> = right.iter().map(|unit| weight(*unit)).collect::<Option<_>>()?;
    let primary = left.iter().map(|(weight, _)| weight).cmp(right.iter().map(|(weight, _)| weight));
    let order = if primary.is_ne() {
        primary
    } else {
        left.iter().map(|(_, upper)| upper).cmp(right.iter().map(|(_, upper)| upper))
    };
    Some(match order {
        std::cmp::Ordering::Less => -1.0,
        std::cmp::Ordering::Equal => 0.0,
        std::cmp::Ordering::Greater => 1.0,
    })
}
