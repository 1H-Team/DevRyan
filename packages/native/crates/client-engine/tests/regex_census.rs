//! The regular-expression census (package C10, decision CD3): every regex
//! literal and constant `new RegExp` of the client engine's TypeScript modules
//! (`regex-census.json`, written by `scripts/client-conformance/regex-census.mjs`)
//! compiles under the engine's subset. A product pattern outside the subset,
//! or one whose source the census could not fold to constants, fails here and
//! is named by file and source.

use devryan_client_engine::js::regex::Regex;
use devryan_client_engine::js::{Value, get_opt, iterate, json_parse};

fn text(value: &Value) -> Option<String> {
    value.as_str().map(|units| String::from_utf16_lossy(units))
}

#[test]
fn every_product_pattern_is_inside_the_subset() {
    let source: Vec<u16> = include_str!("regex-census.json").encode_utf16().collect();
    let census = json_parse(&source).unwrap_or_else(|_| panic!("regex-census.json is JSON"));
    assert_eq!(text(&get_opt(&census, "format")).as_deref(), Some("devryan-regex-census@1"));
    let sites = iterate(&get_opt(&census, "sites"), "sites").unwrap_or_else(|_| panic!("sites is a list"));
    let mut failures = Vec::new();
    let mut occurrences = 0.0;
    for site in &sites {
        let file = text(&get_opt(site, "file")).unwrap_or_default();
        occurrences += get_opt(site, "count").as_number().unwrap_or(0.0);
        if let Some(reason) = text(&get_opt(site, "unresolved")) {
            failures.push(format!("{file}: a new RegExp whose source is not a constant ({reason})"));
            continue;
        }
        let (Some(pattern), Some(flags)) = (get_opt(site, "source").as_str().cloned(), text(&get_opt(site, "flags"))) else {
            failures.push(format!("{file}: a site without source and flags"));
            continue;
        };
        if let Err(refused) = Regex::new(&pattern, &flags) {
            failures.push(format!("{file}: /{}/{flags}: {refused}", String::from_utf16_lossy(&pattern)));
        }
    }
    assert!(
        sites.len() > 150,
        "the census lists {} sites; it should hold the client engine's (about 200)",
        sites.len()
    );
    assert_eq!(
        get_opt(&census, "occurrences").as_number(),
        Some(occurrences),
        "occurrences is the sum of the counts"
    );
    assert!(
        failures.is_empty(),
        "{} product patterns are outside the regex engine's subset:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
