//! The JavaScript value operations the plans path applies to what it reads and builds: property reads that
//! give `undefined` for anything that is not there (`value?.key`), `typeof` tests, truthiness, `Number(value)`,
//! strict equality of primitives, and object literals. Values are the ledger's JavaScript values
//! (`devryan_js_layer::js`: V8's property order, lone surrogates, `JSON.stringify` exactly).

pub use devryan_js_layer::js::{JsObject, JsStr, Value};

static UNDEFINED: Value = Value::Undefined;

/// `undefined`, borrowed for as long as needed.
pub fn undefined() -> &'static Value {
    &UNDEFINED
}

/// Objects up to this many properties are looked up by a scan that compares the key in place; larger ones through
/// the object's own map (which needs the key as a JavaScript string, one allocation).
const SCANNED: usize = 32;

/// `value?.[key]`: `undefined` unless `value` is an object (or an array, for an index) with that property.
pub fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    match value {
        // A key that does not start with a digit is never an array index, so it is among the named properties.
        Value::Object(object) if object.len() <= SCANNED && !key.starts_with(|c: char| c.is_ascii_digit()) => object
            .entries()
            .find_map(|(name, value)| match name {
                devryan_js_layer::js::Key::Named(name) if name.units().iter().copied().eq(key.encode_utf16()) => Some(value),
                _ => None,
            })
            .unwrap_or(&UNDEFINED),
        Value::Object(object) => object.get_str(key).unwrap_or(&UNDEFINED),
        Value::Array(items) => match key {
            "length" => &UNDEFINED,
            _ => key.parse::<usize>().ok().and_then(|index| items.get(index)).unwrap_or(&UNDEFINED),
        },
        _ => &UNDEFINED,
    }
}

/// `value?.a?.b?...` along a path of keys.
pub fn at<'a>(value: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter().fold(value, |value, key| get(value, key))
}

/// `value !== null && typeof value === 'object' && !Array.isArray(value)`.
pub fn is_record(value: &Value) -> bool {
    matches!(value, Value::Object(_))
}

/// `typeof value === 'string'`.
pub fn as_str(value: &Value) -> Option<&JsStr> {
    match value {
        Value::String(text) => Some(text),
        _ => None,
    }
}

/// `typeof value === 'string' && value.length > 0`.
pub fn is_nonempty_str(value: &Value) -> bool {
    as_str(value).is_some_and(|text| !text.is_empty())
}

/// `value === 'text'`.
pub fn is(value: &Value, text: &str) -> bool {
    as_str(value).is_some_and(|value| same(value, text))
}

/// Whether a JavaScript string is exactly this Rust text.
pub fn same(value: &JsStr, text: &str) -> bool {
    value.units().iter().copied().eq(text.encode_utf16())
}

/// `typeof value === 'number'` and its value.
pub fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => Some(*n),
        _ => None,
    }
}

/// `typeof value === 'number' && Number.isFinite(value)`.
pub fn is_finite_number(value: &Value) -> bool {
    number(value).is_some_and(f64::is_finite)
}

/// `Number.isSafeInteger(value)`.
pub fn is_safe_integer(value: &Value) -> bool {
    number(value).is_some_and(|n| n.is_finite() && n.trunc() == n && n.abs() <= 9_007_199_254_740_991.0)
}

/// `Number.isInteger(value)`.
pub fn is_integer(value: &Value) -> bool {
    number(value).is_some_and(|n| n.is_finite() && n.trunc() == n)
}

/// `Boolean(value)`.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Undefined | Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(n) => *n != 0.0 && !n.is_nan(),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `value === undefined || value === null` (`value == null`).
pub fn is_nullish(value: &Value) -> bool {
    matches!(value, Value::Undefined | Value::Null)
}

/// `Number(value)`: `ToNumber`, with objects and arrays through their `ToString` (no `valueOf` of their own).
pub fn to_number(value: &Value) -> f64 {
    match value {
        Value::Undefined => f64::NAN,
        Value::Null => 0.0,
        Value::Bool(value) => f64::from(u8::from(*value)),
        Value::Number(n) => *n,
        Value::String(text) => devryan_plans_store::text::string_to_number(text.units()),
        Value::Array(_) | Value::Object(_) => devryan_plans_store::text::string_to_number(value.to_js_string().units()),
    }
}

/// `left === right` for the values the path compares (primitives; two objects or arrays are never the same one).
pub fn strict_eq(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
        _ => false,
    }
}

/// A string value from Rust text.
pub fn s(text: &str) -> Value {
    Value::string(text)
}

/// An object literal, in the order given (`undefined` members are kept: `JSON.stringify` leaves them out).
pub fn object(members: Vec<(&str, Value)>) -> Value {
    let mut object = JsObject::new();
    for (key, value) in members {
        object.set(key, value);
    }
    Value::Object(object)
}

/// `JSON.stringify(value)` as UTF-8 (`undefined` and a value deeper than the ledger's bound write nothing).
pub fn json(value: &Value) -> Vec<u8> {
    devryan_js_layer::js::stringify_utf8(value).ok().flatten().unwrap_or_default()
}

/// `Buffer.byteLength(JSON.stringify(value))`.
pub fn json_length(value: &Value) -> usize {
    json(value).len()
}

/// A JavaScript string as Rust text (lone surrogates as U+FFFD).
pub fn text(value: &JsStr) -> String {
    value.to_string_lossy()
}

/// `JSON.parse(text)` of a UTF-8 text decoded as Node decodes it (`buffer.toString('utf8')`).
pub fn parse(bytes: &[u8]) -> Option<Value> {
    devryan_js_layer::js::parse(JsStr::from_utf8_lossy(bytes).units()).ok()
}

/// `String.prototype.trim` emptiness: whether the text is only JavaScript white space.
pub fn is_blank(text: &JsStr) -> bool {
    devryan_plans_store::text::trim(text.units()).is_empty()
}

/// `encodeURIComponent(value)` of a JavaScript string (a lone surrogate throws a URIError: `None`).
pub fn encode_uri_component(value: &JsStr) -> Option<String> {
    let mut out = String::new();
    for character in char::decode_utf16(value.units().iter().copied()) {
        let character = character.ok()?;
        if character.is_ascii_alphanumeric() || "-_.!~*'()".contains(character) {
            out.push(character);
        } else {
            let mut buffer = [0u8; 4];
            for byte in character.encode_utf8(&mut buffer).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_as_the_map_does_at_every_size() {
        for size in [0, 1, SCANNED - 1, SCANNED, SCANNED + 1, 80] {
            let mut object = JsObject::new();
            for at in 0..size {
                object.set(&format!("k{at}"), Value::Number(at as f64));
            }
            object.set("7", s("index"));
            object.set("é😀", s("wide"));
            let value = Value::Object(object.clone());
            for key in ["k0", "k1", "k31", "k32", "k79", "k80", "7", "07", "é😀", "é", "", "missing"] {
                let expected = object.get_str(key).unwrap_or(&UNDEFINED);
                assert!(
                    strict_eq(get(&value, key), expected) && std::mem::discriminant(get(&value, key)) == std::mem::discriminant(expected),
                    "{size} {key}"
                );
            }
        }
    }

    #[test]
    fn reads_and_coercions() {
        let value = parse(br#"{"a":{"b":[1,"x"]},"n":0,"s":""}"#).expect("json");
        assert!(matches!(at(&value, &["a", "b", "1"]), Value::String(_)));
        assert!(matches!(at(&value, &["a", "c", "d"]), Value::Undefined));
        assert!(!truthy(get(&value, "n")) && !truthy(get(&value, "s")) && truthy(get(&value, "a")));
        assert_eq!(to_number(&s(" 0x10 ")), 16.0);
        assert!(to_number(&Value::Undefined).is_nan());
        assert_eq!(to_number(&Value::Array(vec![Value::Number(5.0)])), 5.0);
        assert_eq!(encode_uri_component(&JsStr::from("/a b/é")).as_deref(), Some("%2Fa%20b%2F%C3%A9"));
        assert_eq!(encode_uri_component(&JsStr::from_units(vec![0xd800])), None);
    }
}
