//! The port of V8's `DoubleToRadixCString` (`src/js/number.rs` `to_string_radix`, package C17) against V8 itself:
//! `radix-vectors.tsv` holds, per row, a double's bits, a radix and what `x.toString(radix)` gave under V8
//! (`generate-radix-vectors.mjs`): the 53-bit draws `Math.random` makes at radix 36, doubles of every exponent from
//! their bits, powers of two and their neighbours, and special values, at radixes 2 to 36.

use devryan_client_engine::js::number::to_string_radix;

#[test]
fn to_string_radix_writes_v8_s_digits() {
    let text = include_str!("radix-vectors.tsv");
    let mut rows = 0;
    let mut failures = Vec::new();
    for line in text.lines().filter(|line| !line.starts_with('#') && !line.is_empty()) {
        let mut fields = line.split('\t');
        let bits = u64::from_str_radix(fields.next().expect("bits"), 16).expect("hex bits");
        let radix: u32 = fields.next().expect("radix").parse().expect("radix");
        let expected = fields.next().expect("digits");
        let got = to_string_radix(f64::from_bits(bits), radix);
        if got != expected && failures.len() < 10 {
            failures.push(format!("{bits:016x} radix {radix}: expected {expected}, got {got}"));
        }
        rows += 1;
    }
    assert!(rows > 1000, "the vectors file holds {rows} rows");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
