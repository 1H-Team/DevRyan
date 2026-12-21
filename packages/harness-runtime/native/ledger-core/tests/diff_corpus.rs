//! The diff against the frozen reference corpus: every input pair and budget
//! of `mutation-diff-reference.jsonl.gz` (seeded random and large pairs,
//! budgets that run out inside the second recursive call, every small pair,
//! the 8 MiB limit texts and real file pairs from the repository's history),
//! with the edit script the JavaScript `mutationDiff` answered.
//!
//! This target is not part of a plain `cargo test` (`test = false` in
//! Cargo.toml): the crate has no dependencies, so Node unpacks the corpus.
//! `node scripts/build-ledger-core.mjs --verify` writes it with
//! `generate-mutation-diff-reference.mjs --replay <file>` and runs this with
//! `LEDGER_CORE_DIFF_CORPUS=<file>`. Without a corpus it fails.
//!
//! The file, little-endian: a u32 entry count, then per entry its name, the
//! two texts (each a u32 length and its bytes) and a u32 result count, and per
//! result an i64 budget, a u32 word count and the u32 words of the script.

use ledger_core::diff::mutation_diff;

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> &'a [u8] {
        assert!(length <= self.bytes.len(), "the corpus is cut short");
        let (taken, rest) = self.bytes.split_at(length);
        self.bytes = rest;
        taken
    }
    fn word(&mut self) -> u32 {
        u32::from_le_bytes(self.take(4).try_into().expect("four bytes"))
    }
    fn budget(&mut self) -> i64 {
        i64::from_le_bytes(self.take(8).try_into().expect("eight bytes"))
    }
    fn blob(&mut self) -> &'a [u8] {
        let length = self.word() as usize;
        self.take(length)
    }
}

/// A script short enough to print.
fn shown(pairs: &[u32]) -> String {
    let head = &pairs[..pairs.len().min(24)];
    format!("{head:?} ({} words)", pairs.len())
}

#[test]
fn the_port_reproduces_the_frozen_reference_corpus() {
    let file = std::env::var_os("LEDGER_CORE_DIFF_CORPUS").expect(
        "LEDGER_CORE_DIFF_CORPUS must name an unpacked corpus (node scripts/build-ledger-core.mjs --verify writes one and runs this)",
    );
    let bytes = std::fs::read(&file).unwrap_or_else(|error| panic!("{}: {error}", file.display()));
    let mut reader = Reader { bytes: &bytes };
    let entries = reader.word();
    let (mut compared, mut different) = (0usize, 0usize);
    let mut failures = Vec::new();
    for _ in 0..entries {
        let name = String::from_utf8_lossy(reader.blob());
        let (before, after) = (reader.blob(), reader.blob());
        for _ in 0..reader.word() {
            let budget = reader.budget();
            let expected: Vec<u32> = (0..reader.word()).map(|_| reader.word()).collect();
            let actual = mutation_diff(before, after, budget);
            compared += 1;
            if actual != expected {
                different += 1;
                if failures.len() < 20 {
                    failures.push(format!(
                        "{name}, budget {budget}: expected {}, got {}",
                        shown(&expected),
                        shown(&actual)
                    ));
                }
            }
        }
    }
    assert!(
        reader.bytes.is_empty(),
        "the corpus holds more than it counts"
    );
    assert!(entries >= 6_000, "only {entries} entries");
    assert!(
        failures.is_empty(),
        "{different} of {compared} answers differ from the reference:\n{}",
        failures.join("\n")
    );
    println!("{compared} answers of {entries} pairs equal the reference");
}
