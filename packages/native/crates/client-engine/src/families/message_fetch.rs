//! `packages/ui/src/sync/message-fetch.ts` (family `message-fetch`, package
//! C2): message page limits, pagination and the normalization of fetched
//! message records. Inlined as the port map has it: `part-delta` (its
//! normalizers, whose debug log is the module port `syncDebug`), `sdk-result`
//! (`unwrapSdkResult`) with `lib/opencode/sdk-error` (`getSdkErrorMessage`),
//! `nativeCursorText` and `DEFAULT_MESSAGE_LIMIT` (200).
//!
//! Kept as the TypeScript has it: a fetch limit between 0 and 1 becomes 0
//! (`Math.floor`), a part whose `NaN` is not itself marks its record changed
//! (`!==`), `Array.prototype.map` keeps holes and makes a plain array.

use crate::ctx::Ctx;
use crate::js::string::trim;
use crate::js::{
    Elements, Js, Kind, Obj, Props, Str, Value, error, get, get_opt, json_stringify, less_than, math_max, s, set, spread, strict_equals, to_string, truthy,
    type_of,
};
use crate::plant;

use super::native_cursor_text::has_native_cursor_text_provenance;
use super::part_delta;

pub const EXPORTS: &[&str] = &[
    "hasMessageRecordInfo",
    "normalizeMessageFetchLimit",
    "normalizeSessionMessagePageLimit",
    "resolveRetainedMessageLimit",
    "resolveMessagePagePagination",
    "normalizeFetchedMessageRecords",
    "unwrapMessageRecordsResult",
];

pub fn call(ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let first = super::arg(args, 0);
    Some(match export {
        "hasMessageRecordInfo" => Ok(Value::Bool(has_message_record_info(&first))),
        "normalizeMessageFetchLimit" => Ok(normalize_message_fetch_limit(&first, &super::arg(args, 1))),
        "normalizeSessionMessagePageLimit" => Ok(Value::Number(normalize_session_message_page_limit(&first))),
        "resolveRetainedMessageLimit" => resolve_retained_message_limit(&first).map(Value::Number),
        "resolveMessagePagePagination" => resolve_message_page_pagination(&first),
        "normalizeFetchedMessageRecords" => normalize_fetched_message_records(ctx, &first),
        "unwrapMessageRecordsResult" => unwrap_message_records_result(ctx, &first),
        _ => return None,
    })
}

/// `DEFAULT_MESSAGE_LIMIT` of `stores/types/sessionTypes.ts`.
const DEFAULT_MESSAGE_LIMIT: f64 = 200.0;
const UNKNOWN_ERROR_MESSAGE: &str = "Unknown error";

/// `typeof record?.info?.id === "string" && record.info.id.length > 0`.
pub(crate) fn has_message_record_info(record: &Value) -> bool {
    let id = get_opt(&get_opt(record, "info"), "id");
    id.as_str().is_some_and(|text| !text.is_empty() || plant::on("message-fetch-empty-id-counts"))
}

/// `normalizeMessageFetchLimit(limit, fallback = DEFAULT_MESSAGE_LIMIT)`: a finite positive number floored, else the
/// fallback (a limit between 0 and 1 is 0).
pub(crate) fn normalize_message_fetch_limit(limit: &Value, fallback: &Value) -> Value {
    let fallback = if matches!(fallback, Value::Undefined) {
        Value::Number(DEFAULT_MESSAGE_LIMIT)
    } else {
        fallback.clone()
    };
    match limit {
        Value::Number(limit) if limit.is_finite() && (*limit > 0.0 || (plant::on("message-fetch-limit-zero-kept") && *limit == 0.0)) => {
            Value::Number(if plant::on("message-fetch-limit-ceil") { limit.ceil() } else { limit.floor() })
        }
        _ => fallback,
    }
}

/// `normalizeMessageFetchLimit(limit)` with the default fallback, as a number.
fn fetch_limit(limit: &Value) -> f64 {
    normalize_message_fetch_limit(limit, &Value::Undefined)
        .as_number()
        .unwrap_or(DEFAULT_MESSAGE_LIMIT)
}

/// `Math.max(DEFAULT_MESSAGE_LIMIT, normalizeMessageFetchLimit(limit))`.
fn normalize_session_message_page_limit(limit: &Value) -> f64 {
    let limit = fetch_limit(limit);
    if plant::on("message-fetch-page-limit-min") {
        return DEFAULT_MESSAGE_LIMIT.min(limit);
    }
    math_max(DEFAULT_MESSAGE_LIMIT, limit)
}

/// `Math.max(normalizeSessionMessagePageLimit(input.requestedLimit), finite materializedCount floored, else 0)`.
fn resolve_retained_message_limit(input: &Value) -> Js<f64> {
    let page = normalize_session_message_page_limit(&get(input, "requestedLimit", "input.requestedLimit")?);
    let count = get(input, "materializedCount", "input.materializedCount")?;
    let count = match count {
        Value::Number(count) if count.is_finite() && !plant::on("message-fetch-retained-count-ignored") => count.floor(),
        _ => 0.0,
    };
    Ok(math_max(page, count))
}

/// `resolveMessagePagePagination(input)`: a cursor is usable only after a full page.
fn resolve_message_page_pagination(input: &Value) -> Js {
    let requested = Value::Number(fetch_limit(&get(input, "requestedLimit", "input.requestedLimit")?));
    let given = get(input, "cursor", "input.cursor")?;
    // `input.cursor || undefined`
    let cursor = if truthy(&given) { given } else { Value::Undefined };
    let complete = if !truthy(&cursor) {
        true
    } else {
        let returned = get(input, "returnedCount", "input.returnedCount")?;
        if plant::on("message-fetch-full-page-complete") {
            !less_than(&requested, &returned)?
        } else {
            less_than(&returned, &requested)?
        }
    };
    let kept = if complete && !plant::on("message-fetch-cursor-kept") {
        Value::Undefined
    } else {
        cursor
    };
    Ok(Value::Object(Obj::object_from(vec![
        (s("cursor"), kept),
        (s("complete"), Value::Bool(complete)),
    ])))
}

// ------------------------------------------------------------------ fetched records

/// `array.map(callback)` over an array's present members (a hole stays a hole; the result is a plain array).
fn map_present(array: &Obj, mut callback: impl FnMut(Value) -> Js) -> Js<Obj> {
    let elements = match &array.borrow().kind {
        Kind::Array { elements, .. } => elements.clone(),
        _ => Elements::default(),
    };
    let mut mapped = Elements::default();
    mapped.push_holes(u64::from(elements.len()));
    for (index, item) in elements.present() {
        mapped.set(index, callback(item.clone())?);
    }
    Ok(Obj::array_of(mapped))
}

/// `value.map` read on a value that is no array: the engine's TypeError (nothing callable there), or, for a
/// function member, a TypeError of this engine's own (not reproduced: always a difference).
fn not_mappable(value: &Value, expression: &str) -> Value {
    match get(value, "map", expression) {
        Err(thrown) => thrown,
        Ok(member) if type_of(&member) == "function" => error("TypeError", &format!("client-engine: {expression} on a {} is not reproduced", type_of(value))),
        Ok(_) => error("TypeError", &format!("client-engine: {expression} is not a function")),
    }
}

/// `normalizeFetchedPart(part, role)`.
fn normalize_fetched_part(ctx: &mut Ctx<'_>, part: &Value, role: &Value) -> Js {
    if has_native_cursor_text_provenance(part)? && !plant::on("message-fetch-provenance-ignored") {
        return Ok(part.clone());
    }
    if !get(part, "type", "part.type")?.is_str("text") && !get(part, "type", "part.type")?.is_str("reasoning") {
        return Ok(part.clone());
    }
    let text = get(part, "text", "part.text")?;
    if !matches!(text, Value::String(_)) {
        return Ok(part.clone());
    }
    let normalized = if role.is_str("assistant") || plant::on("message-fetch-user-as-assistant") {
        part_delta::normalize_assistant_part_text(ctx, &text, &get(part, "type", "part.type")?)?
    } else {
        part_delta::collapse_exact_adjacent_text_repeats_value(ctx, &text)?
    };
    if strict_equals(&normalized, &text) {
        return Ok(part.clone());
    }
    let copy = spread(part);
    set(&copy, s("text"), normalized);
    Ok(Value::Object(copy))
}

/// One record of `normalizeFetchedMessageRecords`: its parts normalized, the record copied only when one changed.
fn normalize_record(ctx: &mut Ctx<'_>, record: &Value) -> Js {
    let parts = get(record, "parts", "record.parts")?;
    let list = match &parts {
        Value::Object(object) if object.is_array() => object.clone(),
        _ => return Ok(record.clone()),
    };
    if strict_equals(&get(&parts, "length", "parts.length")?, &Value::Number(0.0)) {
        return Ok(record.clone());
    }
    let mut changed = false;
    let normalized = map_present(&list, |part| {
        // `record.info?.role`, read for each part.
        let role = get_opt(&get(record, "info", "record.info")?, "role");
        let next = normalize_fetched_part(ctx, &part, &role)?;
        changed = changed || !strict_equals(&next, &part);
        Ok(next)
    })?;
    if !changed && !plant::on("message-fetch-unchanged-copied") {
        return Ok(record.clone());
    }
    let copy = spread(record);
    set(&copy, s("parts"), Value::Object(normalized));
    Ok(Value::Object(copy))
}

/// `normalizeFetchedMessageRecords(records)`: `records.map(...)`.
pub(crate) fn normalize_fetched_message_records(ctx: &mut Ctx<'_>, records: &Value) -> Js {
    match records {
        Value::Object(object) if object.is_array() => Ok(Value::Object(map_present(object, |record| normalize_record(ctx, &record))?)),
        other => Err(not_mappable(other, "records.map")),
    }
}

// ------------------------------------------------------------------ sdk-result and sdk-error

/// Whether a thrown value is this engine's refusal (a TypeError whose text says what it does not reproduce).
fn refused(thrown: &Value) -> bool {
    let message = get_opt(thrown, "message");
    message.as_str().is_some_and(|text| String::from_utf16_lossy(text).contains("not reproduced"))
}

/// `readSdkErrorMessage(error, seen)` (`lib/opencode/sdk-error.ts`).
fn read_sdk_error_message(error: &Value, seen: &mut Vec<Obj>) -> Js<Str> {
    if let Value::Object(object) = error
        && matches!(object.borrow().kind, Kind::Error { .. })
    {
        let message = get(error, "message", "error.message")?;
        let text = part_delta::string_method(&message, "trim", "error.message.trim")?;
        if !trim(&text).is_empty() {
            return Ok(text);
        }
    }
    let Value::Object(object) = error else {
        return to_string(error);
    };
    if !truthy(error) || type_of(error) != "object" {
        return to_string(error);
    }
    if seen.iter().any(|known| known.same(object)) {
        return Ok(s(UNKNOWN_ERROR_MESSAGE));
    }
    seen.push(object.clone());
    let message = get(error, "message", "error.message")?;
    if let Value::String(text) = &message
        && !trim(text).is_empty()
    {
        return Ok(text.clone());
    }
    let error_value = get(error, "error", "error.error")?;
    if let Value::String(text) = &error_value
        && !trim(text).is_empty()
        && !plant::on("message-fetch-error-text-ignored")
    {
        return Ok(text.clone());
    }
    if truthy(&error_value) && type_of(&error_value) == "object" {
        let nested = read_sdk_error_message(&error_value, seen)?;
        if nested[..] != s(UNKNOWN_ERROR_MESSAGE)[..] {
            return Ok(nested);
        }
    }
    // `try { return JSON.stringify(error) || UNKNOWN } catch { return UNKNOWN }`: what JSON.stringify throws (a
    // cycle) is caught; this engine's refusal of a value it does not stringify is not.
    match json_stringify(error) {
        Ok(Some(text)) if !text.is_empty() => Ok(text),
        Ok(_) => Ok(s(UNKNOWN_ERROR_MESSAGE)),
        Err(thrown) if refused(&thrown) => Err(thrown),
        Err(_) => Ok(s(UNKNOWN_ERROR_MESSAGE)),
    }
}

/// A product-built `new Error(message)` with an own `status`.
fn status_error(message: Str, status: Option<Value>) -> Value {
    let mut props = Props::default();
    if let Some(status) = status {
        props.set(s("status"), status);
    }
    Value::Object(Obj::new(
        Kind::Error {
            class: s("Error"),
            name: s("Error"),
            message,
            cause: None,
        },
        props,
    ))
}

/// `unwrapSdkResult(result, name)` (`sync/sdk-result.ts`) for a name the module writes.
fn unwrap_sdk_result(result: &Value, name: &str) -> Js {
    unwrap_sdk_result_named(result, &Value::str(name))
}

/// `unwrapSdkResult(result, name)` for any name (reconnect-recovery re-exports it): the name as its template literal
/// makes it a string, when the message is written.
pub(crate) fn unwrap_sdk_result_named(result: &Value, name: &Value) -> Js {
    if truthy(&get(result, "error", "result.error")?) {
        let raw_error = get(result, "error", "result.error")?;
        let status = get_opt(&get(result, "response", "result.response")?, "status");
        let message = read_sdk_error_message(&raw_error, &mut Vec::new())?;
        let mut text: Vec<u16> = to_string(name)?.to_vec();
        text.extend(" failed".encode_utf16());
        let given = !matches!(status, Value::Undefined);
        if given {
            text.extend(" (".encode_utf16());
            text.extend(to_string(&status)?.iter());
            text.push(u16::from(b')'));
        }
        text.extend(": ".encode_utf16());
        text.extend(message.iter());
        let status = (given && !plant::on("message-fetch-status-unset")).then_some(status);
        return Err(status_error(text.into(), status));
    }
    if matches!(get(result, "data", "result.data")?, Value::Undefined) {
        let status = if plant::on("message-fetch-no-data-500") { 500.0 } else { 503.0 };
        let mut text: Vec<u16> = to_string(name)?.to_vec();
        text.extend(" returned no data".encode_utf16());
        return Err(status_error(text.into(), Some(Value::Number(status))));
    }
    get(result, "data", "result.data")
}

/// `unwrapMessageRecordsResult(result)`.
fn unwrap_message_records_result(ctx: &mut Ctx<'_>, result: &Value) -> Js {
    let data = unwrap_sdk_result(result, "session.messages")?;
    normalize_fetched_message_records(ctx, &data)
}
