//! The root collation table (`src/js/collation.rs`) against V8: `collation-vectors.tsv` holds pairs of printable
//! ASCII strings and what `left.localeCompare(right)` gave (`generate-collation-vectors.mjs`): every pair of single
//! characters, then seeded strings that share prefixes or differ in case. Units beyond printable ASCII are refused.
//! `collation-numeric-vectors.tsv` holds the same for the projects store's numeric, case-blind collator (package C25):
//! pairs of single characters, then seeded strings of characters and digit runs.

use devryan_client_engine::js::collation::{locale_compare, numeric_base_compare};

fn unescape(text: &str) -> Vec<u16> {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(character) = chars.next() {
        if character == '\\' {
            match chars.next() {
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(character);
        }
    }
    out.encode_utf16().collect()
}

#[test]
fn printable_ascii_compares_as_v8_does() {
    let text = include_str!("collation-vectors.tsv");
    let mut checked = 0;
    // The first line is the generator's header; a vector may itself start with `#`.
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 3, "{line:?}");
        let (left, right) = (unescape(fields[0]), unescape(fields[1]));
        let expected: f64 = fields[2].parse().expect("an order");
        assert_eq!(locale_compare(&left, &right), Some(expected), "{line:?}");
        checked += 1;
    }
    assert_eq!(checked, 95 * 95 + 4000, "{checked} vectors");
}

#[test]
fn units_beyond_printable_ascii_are_refused() {
    let a: Vec<u16> = "a".encode_utf16().collect();
    for unit in [0x00, 0x01, 0x09, 0x0a, 0x7f, 0xe9, 0x2028, 0xd800] {
        assert_eq!(locale_compare(&[unit], &a), None, "{unit:#x}");
        assert_eq!(locale_compare(&a, &[0x61, unit]), None, "{unit:#x}");
    }
}

#[test]
fn the_numeric_base_collator_compares_as_v8_does() {
    let text = include_str!("collation-numeric-vectors.tsv");
    let mut checked = 0;
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 3, "{line:?}");
        let (left, right) = (unescape(fields[0]), unescape(fields[1]));
        let expected: f64 = fields[2].parse().expect("an order");
        assert_eq!(numeric_base_compare(&left, &right), Some(expected), "{line:?}");
        checked += 1;
    }
    assert_eq!(checked, 95 * 95 + 6000, "{checked} vectors");
}

#[test]
fn the_numeric_base_collator_refuses_beyond_printable_ascii_and_long_numbers() {
    let a: Vec<u16> = "a".encode_utf16().collect();
    for unit in [0x00, 0x09, 0x0a, 0x7f, 0xe9, 0x660, 0xff10, 0xd800] {
        assert_eq!(numeric_base_compare(&[unit], &a), None, "{unit:#x}");
        assert_eq!(numeric_base_compare(&a, &[0x31, unit]), None, "{unit:#x}");
    }
    let longest: Vec<u16> = "9".repeat(254).encode_utf16().collect();
    let longer: Vec<u16> = "1".repeat(255).encode_utf16().collect();
    assert_eq!(numeric_base_compare(&longest, &a), Some(-1.0));
    assert_eq!(numeric_base_compare(&longer, &a), None);
    assert_eq!(numeric_base_compare(&a, &longer), None);
}
