//! `JSON.parse`'s refusal messages against this Node's V8: json-error-vectors.json (written by
//! generate-json-error-vectors.mjs) holds texts and the message each throws (null when it parses).

use devryan_js_layer::js::Value;
use devryan_route_pwa_static::json_error::parse_error_units;

const VECTORS: &str = include_str!("json-error-vectors.json");

#[test]
fn every_message_is_v8s() {
    let file = devryan_js_layer::js::parse(&VECTORS.encode_utf16().collect::<Vec<u16>>()).expect("the vector file is JSON");
    let Value::Object(ref file) = file else {
        panic!("the vector file is an object")
    };
    let Some(Value::Array(vectors)) = file.get_str("vectors") else {
        panic!("vectors")
    };
    assert!(vectors.len() > 2000, "{} vectors", vectors.len());
    let mut failures = Vec::new();
    for vector in vectors {
        let Value::Array(pair) = vector else { panic!("a vector is a pair") };
        let Value::String(text) = &pair[0] else { panic!("a text") };
        let expected = match &pair[1] {
            Value::Null => None,
            Value::String(message) => Some(message.units().to_vec()),
            _ => panic!("a message or null"),
        };
        let found = parse_error_units(text.units());
        if found != expected {
            failures.push(format!(
                "{:?}: expected {:?}, found {:?}",
                String::from_utf16_lossy(text.units()),
                expected.map(|units| String::from_utf16_lossy(&units)),
                found.map(|units| String::from_utf16_lossy(&units))
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} differ:\n{}",
        failures.len(),
        vectors.len(),
        failures.iter().take(20).cloned().collect::<Vec<_>>().join("\n")
    );
}
