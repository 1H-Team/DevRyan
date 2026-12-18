//! The JavaScript value operations the settings runtime applies beyond devryan-route-plans's `jsv`: object spread
//! (`{ ...value }` of an object, an array or a string), `typeof value === 'object'`, `JSON.stringify(value, null, 2)`,
//! `trim`, `toLowerCase`, `Math.round` and `Number.isFinite`.

use devryan_js_layer::js::{JsObject, JsStr, Key, Value, number_to_string, write_json_string};

/// `value && typeof value === 'object'` (an object or an array).
pub fn is_object(value: &Value) -> bool {
    matches!(value, Value::Object(_) | Value::Array(_))
}

/// `{ ...target, ...value }`: `value`'s own enumerable properties assigned onto `target` in order.
pub fn spread_into(target: &mut JsObject, value: &Value) {
    match value {
        Value::Object(object) => {
            for (key, member) in object.iter() {
                target.insert(key, member.clone());
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                target.insert(JsStr::from(index.to_string()), item.clone());
            }
        }
        Value::String(text) => {
            for (index, unit) in text.units().iter().enumerate() {
                target.insert(JsStr::from(index.to_string()), Value::String(JsStr::from_units(vec![*unit])));
            }
        }
        _ => {}
    }
}

/// `{ ...value }`.
pub fn spread(value: &Value) -> JsObject {
    let mut out = JsObject::new();
    spread_into(&mut out, value);
    out
}

/// `Object.prototype.hasOwnProperty.call(value, key)` for an object read from JSON (or built here).
pub fn has_own(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(object) => object.get_str(key).is_some(),
        Value::Array(items) => key.parse::<usize>().is_ok_and(|index| index < items.len() && index.to_string() == key),
        _ => false,
    }
}

/// `String.prototype.trim`.
pub fn trim(text: &JsStr) -> JsStr {
    JsStr::from_units(devryan_config_text::js::trim(text.units()).to_vec())
}

/// `typeof value === 'string' ? value.trim() : ''`.
pub fn trimmed(value: &Value) -> JsStr {
    match value {
        Value::String(text) => trim(text),
        _ => JsStr::new(),
    }
}

/// JavaScript's `\s`: white space and line terminators.
pub fn is_js_space(unit: u16) -> bool {
    devryan_config_text::js::is_space(unit) || devryan_config_text::js::is_line_terminator(unit)
}

/// `String.prototype.toLowerCase` (full Unicode lowercasing; a lone surrogate stays).
pub fn to_lower(units: &[u16]) -> Vec<u16> {
    let mut out: Vec<u16> = Vec::with_capacity(units.len());
    let mut run: Vec<u16> = Vec::new();
    let flush = |run: &mut Vec<u16>, out: &mut Vec<u16>| {
        if !run.is_empty() {
            let text = String::from_utf16(run).unwrap_or_default();
            out.extend(text.to_lowercase().encode_utf16());
            run.clear();
        }
    };
    for character in char::decode_utf16(units.iter().copied()) {
        match character {
            Ok(character) => {
                let mut buffer = [0u16; 2];
                run.extend_from_slice(character.encode_utf16(&mut buffer));
            }
            Err(error) => {
                flush(&mut run, &mut out);
                out.push(error.unpaired_surrogate());
            }
        }
    }
    flush(&mut run, &mut out);
    out
}

/// `Number.isFinite(value)`.
pub fn finite(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) if n.is_finite() => Some(*n),
        _ => None,
    }
}

/// `Math.round(x)`.
pub fn round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let floor = x.floor();
    let rounded = if x - floor >= 0.5 { floor + 1.0 } else { floor };
    // -0 for an x in [-0.5, -0).
    if rounded == 0.0 && x < 0.0 { -0.0 } else { rounded }
}

fn indent(out: &mut Vec<u8>, depth: usize) {
    out.push(b'\n');
    out.extend(std::iter::repeat_n(b' ', depth * 2));
}

fn write_pretty(out: &mut Vec<u8>, value: &Value, depth: usize) {
    match value {
        Value::Undefined | Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(n) if !n.is_finite() => out.extend_from_slice(b"null"),
        Value::Number(n) => out.extend_from_slice(number_to_string(*n).as_bytes()),
        Value::String(text) => write_json_string(out, text.units()),
        Value::Array(items) => {
            if items.is_empty() {
                out.extend_from_slice(b"[]");
                return;
            }
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                indent(out, depth + 1);
                write_pretty(out, item, depth + 1);
            }
            indent(out, depth);
            out.push(b']');
        }
        Value::Object(object) => {
            let mut wrote = false;
            for (key, member) in object.entries() {
                if matches!(member, Value::Undefined) {
                    continue;
                }
                out.push(if wrote { b',' } else { b'{' });
                wrote = true;
                indent(out, depth + 1);
                match key {
                    Key::Index(index) => {
                        out.push(b'"');
                        out.extend_from_slice(index.to_string().as_bytes());
                        out.push(b'"');
                    }
                    Key::Named(name) => write_json_string(out, name.units()),
                }
                out.extend_from_slice(b": ");
                write_pretty(out, member, depth + 1);
            }
            if wrote {
                indent(out, depth);
                out.push(b'}');
            } else {
                out.extend_from_slice(b"{}");
            }
        }
    }
}

/// `JSON.stringify(value, null, 2)` as UTF-8 (`undefined` at the top writes `"undefined"`'s absence: an empty text).
pub fn stringify_pretty(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    if !matches!(value, Value::Undefined) {
        write_pretty(&mut out, value, 0);
    }
    out
}

/// `JSON.stringify(value)` (compact) as UTF-8.
pub fn stringify(value: &Value) -> Vec<u8> {
    devryan_route_plans::jsv::json(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use devryan_route_plans::jsv::{object, s};

    #[test]
    fn as_javascript() {
        let value = object(vec![
            ("a", Value::Number(1.0)),
            ("u", Value::Undefined),
            ("list", Value::Array(vec![s("x"), Value::Undefined])),
            ("empty", object(Vec::new())),
            ("none", Value::Array(Vec::new())),
            ("2", Value::Bool(true)),
        ]);
        assert_eq!(
            String::from_utf8(stringify_pretty(&value)).unwrap(),
            "{\n  \"2\": true,\n  \"a\": 1,\n  \"list\": [\n    \"x\",\n    null\n  ],\n  \"empty\": {},\n  \"none\": []\n}"
        );
        let spread_array = spread(&Value::Array(vec![s("a"), s("b")]));
        assert_eq!(spread_array.keys().len(), 2);
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(-2.5), -2.0);
        assert_eq!(round(0.49999999999999994), 0.0);
        assert_eq!(
            String::from_utf16(&to_lower(&"ÉCRIT LIB".encode_utf16().collect::<Vec<u16>>())).unwrap(),
            "écrit lib"
        );
    }
}
