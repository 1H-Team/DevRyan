//! The regex vectors (package C10): probes of the client engine's regular
//! expressions (`regex-vectors.ndjson`, written by
//! `scripts/client-conformance/regex-generators.mjs --vectors`: every product
//! pattern of the census on generated inputs, the classic nested-quantifier
//! patterns and random patterns of the subset), each with the answer V8
//! (Electron's Node) gave, replayed through `regex_probe::answer` with no
//! JavaScript engine. Every answer must be V8's, written the same way.

use devryan_client_engine_runner::json::{Json, parse, write};
use devryan_client_engine_runner::regex_probe::{PROBE_TEMPLATE, answer};

fn text_of(json: &Json) -> String {
    let mut out = Vec::new();
    write(json, &mut out);
    String::from_utf8(out).expect("UTF-8")
}

#[test]
fn every_probe_answers_as_v8() {
    let source = include_str!("regex-vectors.ndjson");
    let mut lines = source.lines().filter(|line| !line.is_empty());
    let header = parse(lines.next().expect("a header").as_bytes()).expect("the header is JSON");
    assert_eq!(header.text("format").as_deref(), Some("devryan-regex-vectors@1"));
    assert_eq!(
        header.text("template").as_deref(),
        Some(PROBE_TEMPLATE),
        "the vectors were made with the probe's template"
    );
    let mut count = 0;
    let mut failures = Vec::new();
    for line in lines {
        let row = parse(line.as_bytes()).expect("a vector line is JSON");
        let expected = text_of(row.get("answer").expect("an answer"));
        let got = text_of(&answer(&row));
        if got != expected {
            failures.push(format!(
                "/{}/{} on {}:\n  V8:   {expected}\n  Rust: {got}",
                row.as_string_of("source"),
                row.text("flags").unwrap_or_default(),
                text_of(row.get("input").expect("an input"))
            ));
        }
        count += 1;
    }
    assert_eq!(Some(count as f64), header.get("probes").and_then(Json::as_f64), "the header counts every probe");
    assert!(count > 2000, "{count} probes; the vectors hold more than 2,000");
    assert!(
        failures.is_empty(),
        "{} of {count} probes answer otherwise than V8:\n{}",
        failures.len(),
        failures.iter().take(20).cloned().collect::<Vec<_>>().join("\n")
    );
}

trait SourceText {
    fn as_string_of(&self, key: &str) -> String;
}

impl SourceText for Json {
    fn as_string_of(&self, key: &str) -> String {
        self.get(key)
            .and_then(Json::as_str)
            .map(|units| String::from_utf16_lossy(units))
            .unwrap_or_default()
    }
}
