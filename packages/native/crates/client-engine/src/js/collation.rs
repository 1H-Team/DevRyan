//! `String.prototype.localeCompare(that)` with no locale or options (package C12, decision 2 of research file 34
//! §5): V8's default collator, ICU's root collation (CLDR), for printable ASCII only. Each character has a primary
//! weight (its place in `PRIMARY_ORDER`, a letter's two cases sharing one); two strings compare by their primary
//! weights first, then by case (a lowercase letter before its uppercase one) at the first position that differs.
//! Anything else (a control character, which the root collation ignores, or any unit beyond ASCII) is not placed:
//! `None`, which the caller refuses (an inconclusive case, never a guessed order). The order and the rule are
//! held to V8 by `tests/collation_vectors.rs` (`tests/collation-vectors.tsv`, `tests/generate-collation-vectors.mjs`).
//!
//! `new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' }).compare(left, right)` (package C25, the projects
//! store's name order; decision CD4): the same primary order with the case ignored (base strength compares primary
//! weights only), and each maximal run of ASCII digits one element weighing as its number (ICU's numeric collation:
//! leading zeros ignored, a longer number after a shorter one, then digit by digit), placed where the digits are (after
//! every punctuation mark and symbol, before every letter). A digit run longer than 254 units is refused as well (ICU
//! splits such a run into numbers of 254 digits, which nothing here needs). Held to Electron's V8 by
//! `tests/collation-numeric-vectors.tsv`.

/// Printable ASCII in the root collation's primary order (V8 with ICU 78.2 and 79.1, `generate-collation-vectors.mjs`).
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

/// One element of a string under the numeric collator: a unit's primary weight, or a digit run as its number (the
/// significant digits, `[0]` for zero).
#[derive(PartialEq, Eq)]
enum Element {
    Unit(usize),
    Number(Vec<u16>),
}

/// The longest digit run ICU weighs as one number.
const LONGEST_NUMBER: usize = 254;

/// `text`'s elements, `None` beyond printable ASCII or for a digit run longer than `LONGEST_NUMBER`.
fn numeric_elements(text: &[u16]) -> Option<Vec<Element>> {
    let digit = |unit: u16| (0x30..=0x39).contains(&unit);
    let mut elements = Vec::new();
    let mut at = 0;
    while at < text.len() {
        if digit(text[at]) && !crate::plant::on("rv-numeric-digits-as-units") {
            let start = at;
            while at < text.len() && digit(text[at]) {
                at += 1;
            }
            if at - start > LONGEST_NUMBER {
                return None;
            }
            let run = &text[start..at];
            let significant = run.iter().position(|unit| *unit != 0x30).map_or(&run[run.len() - 1..], |first| &run[first..]);
            elements.push(Element::Number(if crate::plant::on("rv-numeric-zeros-kept") {
                run.to_vec()
            } else {
                significant.to_vec()
            }));
        } else {
            elements.push(Element::Unit(weight(text[at])?.0));
            at += 1;
        }
    }
    Some(elements)
}

/// Where numbers sit among the primary weights: after the last unit before `0`, before the first after `9`.
fn number_slot() -> usize {
    PRIMARY_ORDER.find('0').unwrap_or(0)
}

fn compare_elements(left: &Element, right: &Element) -> std::cmp::Ordering {
    let slot = number_slot();
    match (left, right) {
        (Element::Unit(a), Element::Unit(b)) => a.cmp(b),
        (Element::Number(a), Element::Number(b)) => a.len().cmp(&b.len()).then_with(|| a.cmp(b)),
        // A digit unit never stands alone: every unit at or after the slot is a letter.
        (Element::Unit(a), Element::Number(_)) => {
            if *a < slot {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }
        }
        (Element::Number(_), Element::Unit(b)) => {
            if *b < slot {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Less
            }
        }
    }
}

/// `new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' }).compare(left, right)`: -1, 0 or 1; `None` when
/// either string holds a unit outside printable ASCII or a digit run longer than 254 units.
pub fn numeric_base_compare(left: &[u16], right: &[u16]) -> Option<f64> {
    let left = numeric_elements(left)?;
    let right = numeric_elements(right)?;
    let order = left
        .iter()
        .zip(right.iter())
        .map(|(a, b)| compare_elements(a, b))
        .find(|order| order.is_ne())
        .unwrap_or_else(|| left.len().cmp(&right.len()));
    Some(match order {
        std::cmp::Ordering::Less => -1.0,
        std::cmp::Ordering::Equal => 0.0,
        std::cmp::Ordering::Greater => 1.0,
    })
}
