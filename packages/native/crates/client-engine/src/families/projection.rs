//! What the projection families of package C12 share (research file 34 §1.2): `Array.prototype.find` and `some` as
//! the TypeScript calls them on recorded arrays, `String.prototype.trim` on a member that should be a string, and
//! `typeof` checks. No planted difference lives here: each family's plants sit in its own module.

use crate::js::{Js, Str, Value, error, type_of};

use super::message_order::{array_items, present_items};

/// `list.find(predicate)`: every index visited (a hole as `undefined`), the first member the predicate holds for.
pub(crate) fn find(list: &Value, method: &str, predicate: &mut dyn FnMut(&Value) -> Js<bool>) -> Js {
    for item in array_items(list, method)? {
        if predicate(&item)? {
            return Ok(item);
        }
    }
    Ok(Value::Undefined)
}

/// `list.some(predicate)`: present members only (holes skipped).
pub(crate) fn some(list: &Value, method: &str, predicate: &mut dyn FnMut(&Value) -> Js<bool>) -> Js<bool> {
    for item in present_items(list, method)? {
        if predicate(&item)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `value.trim()` where the TypeScript holds a string: any other value is a call the engine does not reproduce (a
/// TypeError of the engine's own, never a pass).
pub(crate) fn trim_text(value: &Value, expression: &str) -> Js<Str> {
    match value {
        Value::String(text) => Ok(crate::js::string::trim(text).into()),
        Value::Undefined | Value::Null => Err(crate::js::not_an_object(value, expression)),
        other => Err(error(
            "TypeError",
            &format!("client-engine: {expression}.trim of a {} is not reproduced", type_of(other)),
        )),
    }
}

/// `typeof value === "string" && value.trim().length > 0`.
pub(crate) fn is_non_blank(value: &Value) -> bool {
    matches!(value, Value::String(text) if !crate::js::string::trim(text).is_empty())
}

/// `ToNumber(ToPrimitive(value, number))`: what `-` and the relational operators make of an operand.
pub(crate) fn numeric(value: &Value) -> Js<f64> {
    Ok(crate::js::to_number(&crate::js::to_primitive_number(value)?))
}

/// `left >= right` (IsLessThan(left, right) false and not undefined: a NaN is false).
pub(crate) fn greater_or_equal(left: &Value, right: &Value) -> Js<bool> {
    let (left, right) = (crate::js::to_primitive_number(left)?, crate::js::to_primitive_number(right)?);
    if let (Value::String(a), Value::String(b)) = (&left, &right) {
        return Ok(a >= b);
    }
    let (a, b) = (crate::js::to_number(&left), crate::js::to_number(&right));
    Ok(!a.is_nan() && !b.is_nan() && a >= b)
}

/// `array.at(-1)` of an array (a hole or an empty array gives `undefined`).
pub(crate) fn last(list: &Value, method: &str) -> Js {
    let items = array_items(list, method)?;
    Ok(items.last().cloned().unwrap_or(Value::Undefined))
}
