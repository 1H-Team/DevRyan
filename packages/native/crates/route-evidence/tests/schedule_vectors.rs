//! The schedule normalization's ports against Electron's Node (the server's runtime) and the packages the server uses
//! (`generate-schedule-vectors.mjs` writes `schedule-vectors.json` and src/zones.txt):
//!
//! - `zones`: luxon 3.7.2 `IANAZone.isValidZone(zone)` (src/zones.rs);
//! - `dates`: luxon's `DateTime.fromISO(date, { zone: 'UTC' })` round trip (src/tasks.rs `date_value`);
//! - `crons`: cron-parser 4.9.0 `parseExpression(expression, { tz, currentDate: new Date() }).next()` does not throw
//!   (src/cron.rs). Whether it throws does not depend on the date for any of these expressions.

use devryan_js_layer::js::Value;
use devryan_route_evidence::{cron, tasks, zones};
use devryan_route_plans::jsv;

fn vectors() -> Value {
    jsv::parse(include_bytes!("schedule-vectors.json")).expect("the vectors are JSON")
}

fn rows<'a>(vectors: &'a Value, name: &str) -> &'a [Value] {
    match jsv::get(vectors, name) {
        Value::Array(rows) => rows,
        _ => panic!("no {name}"),
    }
}

fn text(value: &Value) -> String {
    match value {
        Value::String(text) => String::from_utf16(text.units()).expect("well formed"),
        _ => panic!("not a string"),
    }
}

fn row(value: &Value) -> &[Value] {
    match value {
        Value::Array(row) => row,
        _ => panic!("not a row"),
    }
}

#[test]
fn zones_as_luxon_takes_them() {
    let vectors = vectors();
    let mut wrong = Vec::new();
    for entry in rows(&vectors, "zones") {
        let entry = row(entry);
        let zone = text(&entry[0]);
        if zones::valid(&zone.encode_utf16().collect::<Vec<u16>>()) != matches!(entry[1], Value::Bool(true)) {
            wrong.push(zone);
        }
    }
    assert!(wrong.is_empty(), "zones that differ: {wrong:?}");
}

#[test]
fn dates_as_luxon_round_trips_them() {
    let vectors = vectors();
    for entry in rows(&vectors, "dates") {
        let entry = row(entry);
        let date = text(&entry[0]);
        assert_eq!(tasks::date_value(&entry[0]).is_some(), matches!(entry[1], Value::Bool(true)), "{date}");
    }
}

#[test]
fn crons_as_cron_parser_takes_them() {
    let vectors = vectors();
    let mut wrong = Vec::new();
    for entry in rows(&vectors, "crons") {
        let entry = row(entry);
        let (expression, zone) = (text(&entry[0]), text(&entry[1]));
        if cron::valid(&expression, &zone) != matches!(entry[2], Value::Bool(true)) {
            wrong.push((expression, zone));
        }
    }
    assert!(wrong.is_empty(), "expressions that differ: {wrong:?}");
}
