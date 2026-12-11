//! The Rust copies of `classifySessionChangeTool` and
//! `sessionChangePatchFiles` (`change_tools.rs`) against what the change
//! runtime's reference commit answers (`change-tools-vectors.jsonl`, written
//! by `scripts/ledger-native/generate-change-tools-vectors.mjs`): every
//! vector, none skipped. Needs no JavaScript.
use ledger_native::change_tools::{classify_tool, session_change_patch_files};
use ledger_native::git::parse_json;
use ledger_native::store::stringify;
use ledger_native::value::W;

const VECTORS: &str = include_str!("change-tools-vectors.jsonl");

fn json(value: &W) -> String {
    stringify(value)
        .ok()
        .flatten()
        .map_or_else(|| String::from("undefined"), |text| text.to_string_lossy())
}

#[test]
fn the_port_reproduces_every_tools_vector() {
    let (mut classified, mut parsed) = (0, 0);
    let mut failures = Vec::new();
    for (number, line) in VECTORS.lines().enumerate().skip(1) {
        let units: Vec<u16> = line.encode_utf16().collect();
        let Ok(vector) = parse_json(&units) else {
            panic!("line {}: not JSON", number + 1);
        };
        let function = json(&vector.get("fn"));
        let expected = vector.get("output");
        let actual = match function.as_str() {
            "\"classify\"" => {
                classified += 1;
                W::string(classify_tool(&vector.get("input")))
            }
            "\"patchFiles\"" => {
                parsed += 1;
                W::Array(session_change_patch_files(
                    &vector.get("patch"),
                    &vector.get("fallback"),
                ))
            }
            other => panic!("line {}: unknown function {other}", number + 1),
        };
        if json(&actual) != json(&expected) {
            failures.push(format!(
                "line {}: {line}\n  got {}",
                number + 1,
                json(&actual)
            ));
        }
    }
    assert!(
        classified >= 500 && parsed >= 600,
        "only {classified} classifier and {parsed} parser vectors"
    );
    assert!(
        failures.is_empty(),
        "{} of {} vectors differ:\n{}",
        failures.len(),
        classified + parsed,
        failures.join("\n")
    );
}
