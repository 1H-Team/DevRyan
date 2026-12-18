//! `packages/ui/src/lib/messages/synthetic.ts` (family `synthetic`, package C14): whether a part is synthetic, whether
//! a message is wholly synthetic, and the display filter that drops synthetic parts beside real ones (keeping the
//! GitHub context and plan-mode instruction texts), which returns its input array itself when it drops nothing.
//! `transient-recovery` inlines `isSyntheticPart`.

use crate::js::{Js, Obj, Value, get, string, truthy};
use crate::plant;

use super::arg;
use super::message_order::present_items;

pub const EXPORTS: &[&str] = &["isSyntheticPart", "isFullySyntheticMessage", "filterSyntheticParts"];

const KEPT_PREFIXES: &[&str] = &[
    "GitHub issue context (JSON)",
    "GitHub pull request context (JSON)",
    "User has requested to enter plan mode",
    "The plan at ",
];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    Some(match export {
        "isSyntheticPart" => is_synthetic_part(&arg(args, 0)).map(Value::Bool),
        "isFullySyntheticMessage" => is_fully_synthetic(&arg(args, 0)).map(Value::Bool),
        "filterSyntheticParts" => filter_synthetic_parts(arg(args, 0)),
        _ => return None,
    })
}

/// `isSyntheticPart(part)`: `false` for a falsy part or one whose `typeof` is not `"object"`, else
/// `Boolean(part.synthetic)`.
pub(crate) fn is_synthetic_part(part: &Value) -> Js<bool> {
    let object = matches!(part, Value::Object(object) if !object.is_function());
    if (!truthy(part) && !plant::on("synthetic-falsy-read")) || (truthy(part) && !object) {
        return Ok(false);
    }
    Ok(truthy(&get(part, "synthetic", "part.synthetic")?))
}

/// `Array.isArray(parts) && parts.length > 0` (the guard both list exports share).
fn non_empty_array(parts: &Value) -> bool {
    matches!(parts, Value::Object(object) if object.is_array() && object.array_len().unwrap_or(0) > 0)
}

/// `isFullySyntheticMessage(parts)`: `parts.every(isSyntheticPart)` over a non-empty array (holes skipped).
fn is_fully_synthetic(parts: &Value) -> Js<bool> {
    if !non_empty_array(parts) {
        let empty_array = matches!(parts, Value::Object(object) if object.is_array());
        return Ok(empty_array && plant::on("synthetic-empty-fully"));
    }
    let any = plant::on("synthetic-every-as-some");
    for part in present_items(parts, "parts.every")? {
        if is_synthetic_part(&part)? == any {
            return Ok(any);
        }
    }
    Ok(!any)
}

/// `shouldKeepSyntheticPart(part)`: a synthetic text part whose text, its leading whitespace trimmed, starts with one
/// of the kept prefixes.
fn should_keep(part: &Value) -> Js<bool> {
    if !is_synthetic_part(part)? || !get(part, "type", "part.type")?.is_str("text") {
        return Ok(false);
    }
    let Value::String(text) = get(part, "text", "part.text")? else {
        return Ok(false);
    };
    let trimmed = if plant::on("synthetic-prefix-untrimmed") {
        &text[..]
    } else {
        string::trim_start(&text)
    };
    let prefixes = if plant::on("synthetic-plan-followup-dropped") {
        &KEPT_PREFIXES[..3]
    } else {
        KEPT_PREFIXES
    };
    Ok(prefixes.iter().any(|prefix| {
        let prefix: Vec<u16> = prefix.encode_utf16().collect();
        trimmed.starts_with(&prefix)
    }))
}

/// `filterSyntheticParts(parts)`.
fn filter_synthetic_parts(parts: Value) -> Js {
    if !non_empty_array(&parts) {
        return Ok(Value::Object(Obj::array(Vec::new())));
    }
    let items = present_items(&parts, "parts.some")?;
    let mut has_non_synthetic = false;
    for part in &items {
        if !is_synthetic_part(part)? {
            has_non_synthetic = true;
            break;
        }
    }
    if !has_non_synthetic || plant::on("synthetic-filter-skipped") {
        return Ok(parts);
    }
    let mut has_synthetic = false;
    for part in &items {
        if is_synthetic_part(part)? {
            has_synthetic = true;
            break;
        }
    }
    if !has_synthetic && !plant::on("synthetic-copy-always") {
        return Ok(parts);
    }
    let mut kept = Vec::new();
    for part in items {
        if !is_synthetic_part(&part)? || (!plant::on("synthetic-keep-none") && should_keep(&part)?) {
            kept.push(part);
        }
    }
    Ok(Value::Object(Obj::array(kept)))
}
