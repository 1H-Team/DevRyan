//! `packages/ui/src/sync/event-reducer.ts` (family `reducer`, package C3): the global event reducer and the
//! directory event reducer, which changes its draft in place.
//!
//! Inlined as the port map says: `Binary.search`, `sessionDiffStats`, `nativeCursorText`, `dropSessionCaches`
//! (`session-cache`), `stripSessionDiffSnapshots` (`sanitize`), `part-delta`, `session-user-activity`, the state
//! queries of `revert-transactions`, `toolStatus`, `sessionTitles`, `session-recency`, `display-session` and
//! `message-order` (the families of the same names here, and `session_record`). Ports, each call an effect of the
//! step's group in the order made: the abort guard (`clearAbortGuard`, `filterSessionStatusThroughAbortGuard`), the
//! committed revert resends (`isCommittedRevertResendInFlight`), the debug log (`syncDebug.reducer.*` and, through
//! part-delta, `syncDebug.partDelta.*`), and the callbacks the caller hands in (`onRefresh`, `onLoadLsp`,
//! `onSetSessionTodo`, `resolveSessionIDForMessage`: injected ports). `Date.now()` (the provisional message of a live
//! part) is a clock effect answered with the step's time.
//!
//! Module state: the WeakMap `sessionSummaryMemo` (normalized sessions by message list and session identity), kept
//! by the instance as long as the unit, keyed by object identity (an engine object's number is never reused).
//! What the TypeScript does that looks wrong is reproduced, not fixed (`trimSessions` evicts from the front of the
//! id-sorted list; `vcs.branch.updated` drops every other member of the record; `server.instance.disposed` calls
//! `onRefresh("")`).

use std::collections::HashMap;

use crate::ctx::Ctx;
use crate::js::{
    Elements, Js, Kind, Obj, Str, Value, add, error, get, get_opt, get_value_key_opt, has_property, iterate, json_stringify, less_than, math_max, member,
    not_an_object, number, own_entries, s, same_value_zero, set, spread, spread_into, strict_equals, to_number, to_primitive_number, to_property_key, truthy,
    type_of,
};
use crate::plant;

use super::message_order::{array_items, find_message_index, insert_message_chronologically, present_items};
use super::native_cursor_text::has_native_cursor_text_provenance;
use super::revert_transactions::{
    filter_messages_for_revert, get_effective_session_revert_message_id, get_session_revert_message_id, is_message_hidden_by_any_active_revert,
    is_message_hidden_by_revert,
};
use super::sanitize::strip_diff_summary;
use super::session_diff_stats::{get_session_summary_diff_totals, parse_session_diff_count, strip_untrusted_session_diff_summary};
use super::session_record::{
    are_session_records_equal, decode_session_event_info, has_own, is_strictly_older_session, merge_session_lifecycle,
    merge_session_preserving_meaningful_title, retain_session_lifecycle,
};
use super::tool_status::is_final_tool_status;
use super::{Injected, Instance, arg, part_delta};

pub const EXPORTS: &[&str] = &["applyDirectoryEvent", "applyGlobalProject", "reduceGlobalEvent"];

/// The module ports the reducer calls, by export name.
pub const PORTS: &[&str] = &[
    "clearAbortGuard",
    "filterSessionStatusThroughAbortGuard",
    "isCommittedRevertResendInFlight",
    "syncDebug",
];

/// The callbacks `applyDirectoryEvent` takes in its third argument, each an injected port.
pub const INJECTED: &[Injected] = &[
    Injected {
        entry: "applyDirectoryEvent",
        member: None,
        arg: 2,
        key: Some("onRefresh"),
        name: "onRefresh",
        only_function: false,
        collections: false,
    },
    Injected {
        entry: "applyDirectoryEvent",
        member: None,
        arg: 2,
        key: Some("onLoadLsp"),
        name: "onLoadLsp",
        only_function: false,
        collections: false,
    },
    Injected {
        entry: "applyDirectoryEvent",
        member: None,
        arg: 2,
        key: Some("onSetSessionTodo"),
        name: "onSetSessionTodo",
        only_function: false,
        collections: false,
    },
    Injected {
        entry: "applyDirectoryEvent",
        member: None,
        arg: 2,
        key: Some("resolveSessionIDForMessage"),
        name: "resolveSessionIDForMessage",
        only_function: false,
        collections: false,
    },
];

const SKIP_PARTS: [&str; 3] = ["patch", "step-start", "step-finish"];
const DELTA_OVERLAP_FIELDS: [&str; 2] = ["text", "output"];

/// The module's `sessionSummaryMemo`: (message list, session) identities to the normalized session.
type Memo = HashMap<(u64, u64), Value>;

/// One unit's reducer module.
pub struct Reducer {
    memo: Memo,
}

pub fn instance() -> Box<dyn Instance> {
    Box::new(Reducer { memo: HashMap::new() })
}

impl Instance for Reducer {
    fn call(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        let (first, second) = (arg(args, 0), arg(args, 1));
        Some(match export {
            "reduceGlobalEvent" => reduce_global_event(&first),
            "applyGlobalProject" => apply_global_project(&first, &second),
            "applyDirectoryEvent" => Run { ctx, memo: &mut self.memo }.apply_directory_event(&first, &second, &arg(args, 2)),
            _ => return None,
        })
    }
}

// ------------------------------------------------------------------ JavaScript at the boundary

fn text(value: &str) -> Value {
    Value::str(value)
}

fn index_key(index: f64) -> Value {
    Value::Number(index)
}

/// A fresh plain object with these members, in order.
fn record(members: Vec<(&str, Value)>) -> Value {
    Value::Object(Obj::object_from(members.into_iter().map(|(key, value)| (s(key), value)).collect()))
}

/// What this engine does not reproduce: a TypeError of its own (the harness compares its class, never passes it).
fn unreproduced(what: &str) -> Value {
    error("TypeError", &format!("client-engine: {what} is not reproduced"))
}

/// `base[key]`, the engine's TypeError on `null` and `undefined`.
fn at(base: &Value, key: &Value, expression: &str) -> Js {
    if base.is_nullish() {
        return Err(not_an_object(base, expression));
    }
    Ok(member(base, &to_property_key(key)?).unwrap_or(Value::Undefined))
}

/// Whether a member may be written or deleted the way this engine stores it (no object whose members the codec
/// does not carry as plain members, no array `length`, no `__proto__`).
fn writable(object: &Obj, key: &[u16]) -> Js<()> {
    let plain = matches!(object.borrow().kind, Kind::Object(_) | Kind::Array { .. } | Kind::Function { .. });
    let array_length = object.is_array() && key.iter().copied().eq("length".encode_utf16());
    if !plain || array_length || key.iter().copied().eq("__proto__".encode_utf16()) {
        return Err(unreproduced("writing this member"));
    }
    Ok(())
}

/// `base[key] = value` (strict mode: a primitive base throws).
fn put(base: &Value, key: &Value, value: Value, expression: &str) -> Js<()> {
    match base {
        Value::Object(object) => {
            let key = to_property_key(key)?;
            writable(object, &key)?;
            set(object, key, value);
            Ok(())
        }
        Value::Undefined | Value::Null => Err(not_an_object(base, expression)),
        _ => Err(error("TypeError", &format!("client-engine: a member written to a primitive ({expression})"))),
    }
}

/// `delete base[key]` (strict mode).
fn remove(base: &Value, key: &Value, expression: &str) -> Js<()> {
    match base {
        Value::Object(object) => {
            let key = to_property_key(key)?;
            writable(object, &key)?;
            crate::js::delete(object, &key);
            Ok(())
        }
        Value::Undefined | Value::Null => Err(not_an_object(base, expression)),
        Value::String(_) => Err(unreproduced("deleting a member of a string")),
        _ => Ok(()),
    }
}

/// `Object.hasOwn(base, key)`.
fn has_own_value(base: &Value, key: &Value, expression: &str) -> Js<bool> {
    match base {
        Value::Undefined | Value::Null => Err(error("TypeError", &format!("client-engine: Object.hasOwn of {} ({expression})", type_of(base)))),
        Value::Object(object) => Ok(has_own(object, &to_property_key(key)?)),
        Value::String(_) => Err(unreproduced("Object.hasOwn of a string")),
        _ => {
            to_property_key(key)?;
            Ok(false)
        }
    }
}

/// `Object.entries(value)` (the engine's TypeError on `null` and `undefined`).
fn object_entries(value: &Value, expression: &str) -> Js<Vec<(Str, Value)>> {
    match value {
        Value::Undefined | Value::Null => Err(error(
            "TypeError",
            &format!("client-engine: Object.entries of {} ({expression})", type_of(value)),
        )),
        Value::Object(object) => Ok(own_entries(object)),
        Value::String(_) => Err(unreproduced("Object.entries of a string")),
        _ => Ok(Vec::new()),
    }
}

/// `[...value]`.
fn spread_items(value: &Value, expression: &str) -> Js<Obj> {
    Ok(Obj::array(iterate(value, expression)?))
}

/// The array an in-place array method (`splice`, `push`, `shift`) is called on.
fn array_of<'v>(value: &'v Value, method: &str) -> Js<&'v Obj> {
    match value {
        Value::Object(object) if object.is_array() => Ok(object),
        _ => Err(unreproduced(&format!("{method} of a value that is no array"))),
    }
}

fn with_elements<T>(object: &Obj, change: impl FnOnce(&mut Elements) -> T) -> T {
    match &mut object.borrow_mut().kind {
        Kind::Array { elements, .. } => change(elements),
        _ => unreachable!("checked to be an array"),
    }
}

/// `array.splice(index, 0, item)` for an index the binary search gave (at most the length).
fn splice_insert(list: &Value, index: f64, item: Value) -> Js<()> {
    let object = array_of(list, "splice")?;
    if !(index >= 0.0 && index <= f64::from(object.array_len().unwrap_or(0))) || !with_elements(object, |elements| elements.insert_at(index as u32, item)) {
        return Err(unreproduced("splice at this index"));
    }
    Ok(())
}

/// `array.splice(index, 1)` for an index of a member.
fn splice_remove(list: &Value, index: f64) -> Js<()> {
    let object = array_of(list, "splice")?;
    if index >= 0.0 && index < f64::from(object.array_len().unwrap_or(0)) {
        with_elements(object, |elements| elements.remove_at(index as u32));
    }
    Ok(())
}

/// `array.findIndex(test)`: holes are visited as `undefined`.
fn find_index(list: &Value, method: &str, mut test: impl FnMut(&Value) -> Js<bool>) -> Js<f64> {
    for (index, item) in array_items(list, method)?.iter().enumerate() {
        if test(item)? {
            return Ok(index as f64);
        }
    }
    Ok(-1.0)
}

/// `array.find(test)`.
fn find(list: &Value, method: &str, mut test: impl FnMut(&Value) -> Js<bool>) -> Js {
    for item in array_items(list, method)? {
        if test(&item)? {
            return Ok(item);
        }
    }
    Ok(Value::Undefined)
}

/// IsLessThan(left, right): `None` when it is undefined (a NaN).
fn less(left: &Value, right: &Value) -> Js<Option<bool>> {
    let (left, right) = (to_primitive_number(left)?, to_primitive_number(right)?);
    if let (Value::String(_), Value::String(_)) = (&left, &right) {
        return less_than(&left, &right).map(Some);
    }
    let (a, b) = (to_number(&left), to_number(&right));
    Ok(if a.is_nan() || b.is_nan() { None } else { Some(a < b) })
}

/// `left <= right`.
fn at_most(left: &Value, right: &Value) -> Js<bool> {
    Ok(less(right, left)? == Some(false))
}

/// `left > right`.
fn greater(left: &Value, right: &Value) -> Js<bool> {
    Ok(less(right, left)? == Some(true))
}

/// `left >= right`.
fn at_least(left: &Value, right: &Value) -> Js<bool> {
    Ok(less(left, right)? == Some(false))
}

/// `ToNumber(value)` as arithmetic takes it (`value - 1`).
fn numeric(value: &Value) -> Js<f64> {
    Ok(to_number(&to_primitive_number(value)?))
}

/// `Binary.search(array, id, (item) => item.id)`.
fn binary_search(array: &Value, id: &Value) -> Js<(bool, f64)> {
    let length = get(array, "length", "array.length")?;
    let mut left = 0.0;
    let mut right = numeric(&length)? - 1.0;
    while left <= right {
        let mid = ((left + right) / 2.0).floor();
        let item = at(array, &index_key(mid), "array[mid]")?;
        let mid_id = get(&item, "id", "item.id")?;
        if strict_equals(&mid_id, id) {
            return Ok((true, mid));
        }
        let lower = if plant::on("reducer-search-reversed") {
            less_than(id, &mid_id)?
        } else {
            less_than(&mid_id, id)?
        };
        if lower {
            left = mid + 1.0;
        } else {
            right = mid - 1.0;
        }
    }
    Ok((false, left))
}

fn is_string(value: &Value) -> bool {
    matches!(value, Value::String(_))
}

// ------------------------------------------------------------------ global events

pub fn reduce_global_event(event: &Value) -> Js {
    let kind = get(event, "type", "event.type")?;
    if kind.is_str("global.disposed") || (kind.is_str("server.connected") && !plant::on("reducer-global-connected-ignored")) {
        return Ok(record(vec![("type", text("refresh"))]));
    }
    if kind.is_str("project.updated") {
        return Ok(record(vec![
            ("type", text("project")),
            ("project", get(event, "properties", "event.properties")?),
        ]));
    }
    Ok(Value::Null)
}

pub fn apply_global_project(state: &Value, project: &Value) -> Js {
    let projects = Value::Object(spread_items(&get(state, "projects", "state.projects")?, "state.projects")?);
    let (found, index) = binary_search(&projects, &get(project, "id", "project.id")?)?;
    if found {
        let current = at(&projects, &index_key(index), "projects[result.index]")?;
        let merged = if plant::on("reducer-project-replaced") {
            Obj::object()
        } else {
            spread(&current)
        };
        spread_into(&mut merged.borrow_mut().props, project);
        put(&projects, &index_key(index), Value::Object(merged), "projects")?;
    } else {
        splice_insert(&projects, index, project.clone())?;
    }
    let next = spread(state);
    next.borrow_mut().props.set(s("projects"), projects);
    Ok(Value::Object(next))
}

// ------------------------------------------------------------------ helpers without effects

/// `getPartEndTime` / `getPartStartTime`: `part.state?.time?.<key>`, else `part.time?.<key>`, when a number.
fn part_time(part: &Value, key: &str) -> Js<Option<f64>> {
    let state = get(part, "state", "part.state")?;
    if let Value::Number(time) = get_opt(&get_opt(&state, "time"), key) {
        return Ok(Some(time));
    }
    Ok(get_opt(&get(part, "time", "part.time")?, key).as_number())
}

fn tool_status(part: &Value) -> Js<Value> {
    if !get(part, "type", "part.type")?.is_str("tool") {
        return Ok(Value::Undefined);
    }
    let status = get_opt(&get(part, "state", "part.state")?, "status");
    Ok(if is_string(&status) { status } else { Value::Undefined })
}

fn should_preserve_existing_part(previous: &Value, next: &Value) -> Js<bool> {
    if !get(previous, "type", "previous.type")?.is_str("tool") || !get(next, "type", "next.type")?.is_str("tool") {
        return Ok(false);
    }
    let (previous_status, next_status) = (tool_status(previous)?, tool_status(next)?);
    if truthy(&previous_status)
        && is_final_tool_status(&previous_status)
        && (!truthy(&next_status) || !is_final_tool_status(&next_status))
        && !plant::on("reducer-final-tool-not-preserved")
    {
        return Ok(true);
    }
    Ok(part_time(previous, "end")?.is_some() && part_time(next, "end")?.is_none())
}

fn updated_delta_fields(previous: &Value, next: &Value) -> Js<Vec<Value>> {
    let mut fields = Vec::new();
    for field in DELTA_OVERLAP_FIELDS {
        let (previous_value, next_value) = (get(previous, field, "previous[field]")?, get(next, field, "next[field]")?);
        let (Value::String(old), Value::String(new)) = (&previous_value, &next_value) else {
            continue;
        };
        if old.is_empty() || new.is_empty() {
            continue;
        }
        if new == old || new.starts_with(old) || old.starts_with(new) {
            fields.push(text(field));
        }
    }
    Ok(fields)
}

fn statuses_equal(left: &Value, right: &Value) -> Js<bool> {
    if strict_equals(left, right) {
        return Ok(true);
    }
    if !truthy(left) {
        return Ok(false);
    }
    let left_type = get(left, "type", "left.type")?;
    let right_type = get(right, "type", "right.type")?;
    if !strict_equals(&left_type, &right_type) {
        return Ok(false);
    }
    if right_type.is_str("idle") || right_type.is_str("busy") {
        return Ok(true);
    }
    if right_type.is_str("retry") {
        let mut same = left_type.is_str("retry");
        for key in ["attempt", "message", "next"] {
            if key == "attempt" && plant::on("reducer-retry-attempt-ignored") {
                continue;
            }
            same = same && strict_equals(&get(left, key, "left[key]")?, &get(right, key, "right[key]")?);
        }
        return Ok(same);
    }
    Ok(false)
}

fn file_diffs_equivalent(left: &Value, right: &Value) -> Js<bool> {
    if strict_equals(left, right) {
        return Ok(true);
    }
    if !truthy(left) || !strict_equals(&get(left, "length", "left.length")?, &get(right, "length", "right.length")?) {
        return Ok(false);
    }
    if plant::on("reducer-diff-always-changed") {
        return Ok(false);
    }
    let mut index = 0.0;
    while less(&Value::Number(index), &get(left, "length", "left.length")?)? == Some(true) {
        let left_diff = at(left, &index_key(index), "left[index]")?;
        let right_diff = at(right, &index_key(index), "right[index]")?;
        if !strict_equals(&get(&left_diff, "file", "leftDiff.file")?, &get(&right_diff, "file", "rightDiff.file")?)
            || !strict_equals(&get(&left_diff, "status", "leftDiff.status")?, &get(&right_diff, "status", "rightDiff.status")?)
            || parse_session_diff_count(&get(&left_diff, "additions", "leftDiff.additions")?)
                != parse_session_diff_count(&get(&right_diff, "additions", "rightDiff.additions")?)
            || parse_session_diff_count(&get(&left_diff, "deletions", "leftDiff.deletions")?)
                != parse_session_diff_count(&get(&right_diff, "deletions", "rightDiff.deletions")?)
        {
            return Ok(false);
        }
        index += 1.0;
    }
    Ok(true)
}

fn message_diff_summaries_equivalent(left: &Value, right: &Value) -> Js<bool> {
    let (left_summary, right_summary) = (get(left, "summary", "left.summary")?, get(right, "summary", "right.summary")?);
    let (left_stats, right_stats) = (
        get_session_summary_diff_totals(&left_summary)?,
        get_session_summary_diff_totals(&right_summary)?,
    );
    Ok(truthy(&left_summary) == truthy(&right_summary) && left_stats.0 == right_stats.0 && left_stats.1 == right_stats.1)
}

/// `getMessageParentID(message)`: `"parentID" in message` first.
fn message_parent_id(message: &Value) -> Js {
    let Value::Object(object) = message else {
        return Err(error("TypeError", "client-engine: 'in' of a primitive (\"parentID\" in message)"));
    };
    if !has_property(object, &s("parentID")) {
        return Ok(Value::Undefined);
    }
    let parent = get(message, "parentID", "message.parentID")?;
    Ok(if is_string(&parent) { parent } else { Value::Undefined })
}

fn message_tokens_equivalent(left: &Value, right: &Value) -> Js<bool> {
    let (left_tokens, right_tokens) = (get(left, "tokens", "left.tokens")?, get(right, "tokens", "right.tokens")?);
    if strict_equals(&left_tokens, &right_tokens) {
        return Ok(true);
    }
    if plant::on("reducer-tokens-ignored") {
        return Ok(true);
    }
    // `try { JSON.stringify(left) === JSON.stringify(right) } catch { false }`: what JSON.stringify throws (a cycle)
    // is caught; this engine's refusal of a value it does not stringify is not.
    let refused = |thrown: &Value| {
        get_opt(thrown, "message")
            .as_str()
            .is_some_and(|text| String::from_utf16_lossy(text).contains("not reproduced"))
    };
    let stringify = |value: &Value| json_stringify(value);
    match (stringify(&left_tokens), stringify(&right_tokens)) {
        (Ok(a), Ok(b)) => Ok(a == b),
        (Err(thrown), _) | (_, Err(thrown)) if refused(&thrown) => Err(thrown),
        _ => Ok(false),
    }
}

fn advances_cached_user_turn(messages: &Value, candidate: &Value) -> Js<bool> {
    if !get(candidate, "role", "candidate.role")?.is_str("user") {
        return Ok(false);
    }
    for previous in array_items(messages, "messages")?.iter().rev() {
        if !get(previous, "role", "previous.role")?.is_str("user") {
            continue;
        }
        return Ok(super::message_order::compare_messages_chronologically(candidate, previous)? > 0.0);
    }
    Ok(false)
}

fn has_message(draft: &Value, session_id: &Value, message_id: &Value) -> Js<bool> {
    if !truthy(session_id) {
        return Ok(false);
    }
    let messages = at(&get(draft, "message", "draft.message")?, session_id, "draft.message[sessionID]")?;
    if !truthy(&messages) {
        return Ok(false);
    }
    Ok(find_message_index(&messages, message_id)? >= 0)
}

fn find_session_id_for_message(draft: &Value, message_id: &Value) -> Js {
    for (session_id, messages) in object_entries(&get(draft, "message", "draft.message")?, "Object.entries(draft.message)")? {
        if find_message_index(&messages, message_id)? >= 0 {
            return Ok(Value::String(session_id));
        }
    }
    Ok(Value::Undefined)
}

fn find_message(draft: &Value, session_id: &Value, message_id: &Value) -> Js {
    if truthy(session_id) {
        let messages = at(&get(draft, "message", "draft.message")?, session_id, "draft.message[sessionID]")?;
        if truthy(&messages) {
            let index = find_message_index(&messages, message_id)?;
            if index >= 0 {
                return at(&messages, &index_key(index as f64), "messages[index]");
            }
        }
    }
    for (_, messages) in object_entries(&get(draft, "message", "draft.message")?, "Object.values(draft.message)")? {
        let index = find_message_index(&messages, message_id)?;
        if index >= 0 {
            return at(&messages, &index_key(index as f64), "messages[index]");
        }
    }
    Ok(Value::Undefined)
}

fn should_normalize_assistant_part(message: &Value, status: &Value) -> Js<bool> {
    if !get_opt(message, "role").is_str("assistant") || plant::on("reducer-assistant-never-normalized") {
        return Ok(false);
    }
    let completed = get_opt(&get(message, "time", "message.time")?, "completed");
    let finished = matches!(completed, Value::Number(time) if time.is_finite() && time > 0.0);
    Ok(finished || !get_opt(status, "type").is_str("busy"))
}

fn should_create_provisional_message(draft: &Value, part: &Value, session_id: &Value) -> Js<bool> {
    let kind = get(part, "type", "part.type")?;
    if kind.is_str("reasoning") {
        return Ok(true);
    }
    if !kind.is_str("text") && !kind.is_str("tool") {
        return Ok(false);
    }
    let status = at(
        &get(draft, "session_status", "draft.session_status")?,
        session_id,
        "draft.session_status[sessionID]",
    )?;
    let status_type = get_opt(&status, "type");
    Ok(status_type.is_str("busy") || status_type.is_str("retry"))
}

fn materialization(changed: bool, session_id: Value, message_id: Value, part_id: Value) -> Value {
    let mut members = vec![("type", text("incomplete-session-snapshot"))];
    if !plant::on("reducer-materialization-session-dropped") {
        members.push(("sessionID", session_id));
    }
    members.push(("messageID", message_id));
    members.push(("partID", part_id));
    record(vec![("changed", Value::Bool(changed)), ("materialization", record(members))])
}

/// `toFiniteTimestamp(value)`.
fn to_finite_timestamp(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) if number.is_finite() => Some(*number),
        Value::String(text) if !crate::js::string::trim(text).is_empty() => Some(number::from_string(text)).filter(|parsed| parsed.is_finite()),
        _ => None,
    }
}

fn message_created_at(message: &Value) -> Js<Option<f64>> {
    Ok(to_finite_timestamp(&get_opt(&get(message, "time", "message.time")?, "created")))
}

fn is_root_session(session: &Value) -> bool {
    !truthy(&get_opt(session, "parentID"))
}

fn is_message_visible(state: &Value, message: &Value) -> Js<bool> {
    Ok(!is_message_hidden_by_revert(
        state,
        &get(message, "sessionID", "message.sessionID")?,
        &get(message, "id", "message.id")?,
    )?)
}

fn last_visible_user_message_at(session: &Value, messages: &Value, state: &Value) -> Js<Option<f64>> {
    if !is_root_session(session) || !truthy(messages) {
        return Ok(None);
    }
    let session_id = match get_opt(session, "id") {
        Value::Undefined | Value::Null => text(""),
        id => id,
    };
    let revert_message_id = get_effective_session_revert_message_id(state, &session_id, session)?;
    let visible = if truthy(&revert_message_id) {
        filter_messages_for_revert(messages, &revert_message_id)?
    } else {
        messages.clone()
    };
    let mut latest: Option<f64> = None;
    for message in iterate(&visible, "visibleMessages")? {
        let visible = is_message_visible(state, &message)?;
        if !get(&message, "role", "message.role")?.is_str("user") || !visible {
            continue;
        }
        let Some(created) = message_created_at(&message)? else { continue };
        latest = Some(match latest {
            None => created,
            Some(latest) if plant::on("reducer-activity-first-user-message") => latest,
            Some(latest) => math_max(latest, created),
        });
    }
    Ok(latest)
}

fn set_activity_value(activity: &Value, session_id: &Value, value: Option<f64>) -> Js {
    let current = at(activity, session_id, "activity[sessionID]")?;
    let Some(value) = value else {
        if matches!(current, Value::Undefined) {
            return Ok(activity.clone());
        }
        let next = spread(activity);
        crate::js::delete(&next, &to_property_key(session_id)?);
        return Ok(Value::Object(next));
    };
    if strict_equals(&current, &Value::Number(value)) {
        return Ok(activity.clone());
    }
    let next = spread(activity);
    next.borrow_mut().props.set(to_property_key(session_id)?, Value::Number(value));
    Ok(Value::Object(next))
}

fn find_session(draft: &Value, session_id: &Value) -> Js {
    find(&get(draft, "session", "draft.session")?, "draft.session.find", |item| {
        Ok(strict_equals(&get(item, "id", "item.id")?, session_id))
    })
}

/// `updateSessionUserActivityFromMessages(draft, sessionID)`.
pub(crate) fn update_activity_from_messages(draft: &Value, session_id: &Value) -> Js<bool> {
    let session = find_session(draft, session_id)?;
    let messages = at(&get(draft, "message", "draft.message")?, session_id, "draft.message[sessionID]")?;
    let latest = last_visible_user_message_at(&session, &messages, draft)?;
    let activity = get(draft, "session_user_activity", "draft.session_user_activity")?;
    let next = set_activity_value(&activity, session_id, latest)?;
    if strict_equals(&next, &activity) {
        return Ok(false);
    }
    put(draft, &text("session_user_activity"), next, "draft.session_user_activity")?;
    Ok(true)
}

/// `updateSessionUserActivityFromMessage(draft, message)`.
fn update_activity_from_message(draft: &Value, message: &Value) -> Js<bool> {
    if !get(message, "role", "message.role")?.is_str("user") {
        return Ok(false);
    }
    let session_id = get(message, "sessionID", "message.sessionID")?;
    let session = find_session(draft, &session_id)?;
    if !is_root_session(&session) || !is_message_visible(draft, message)? {
        return Ok(false);
    }
    let Some(created) = message_created_at(message)? else { return Ok(false) };
    let activity = get(draft, "session_user_activity", "draft.session_user_activity")?;
    let current = at(&activity, &session_id, "draft.session_user_activity[message.sessionID]")?;
    if !matches!(current, Value::Undefined) && at_least(&current, &Value::Number(created))? && !plant::on("reducer-activity-goes-back") {
        return Ok(false);
    }
    let next = spread(&activity);
    next.borrow_mut().props.set(to_property_key(&session_id)?, Value::Number(created));
    put(draft, &text("session_user_activity"), Value::Object(next), "draft.session_user_activity")?;
    Ok(true)
}

/// `dropSessionCaches(store, [sessionID])` for a truthy session id.
fn drop_session_caches(store: &Value, session_id: &Value) -> Js<()> {
    let stale = [session_id.clone()];
    let in_stale = |value: &Value| stale.iter().any(|item| same_value_zero(item, value));
    let mut stale_message_ids: Vec<Value> = Vec::new();
    let messages = match get_value_key_opt(&get(store, "message", "store.message")?, session_id)? {
        Value::Undefined | Value::Null => Value::Object(Obj::array(Vec::new())),
        list => list,
    };
    for message in iterate(&messages, "store.message?.[sessionID] ?? []")? {
        let id = get_opt(&message, "id");
        if truthy(&id) && !stale_message_ids.iter().any(|known| same_value_zero(known, &id)) {
            stale_message_ids.push(id);
        }
    }
    let parts = match get(store, "part", "store.part")? {
        Value::Undefined | Value::Null => Value::Object(Obj::object()),
        parts => parts,
    };
    let keys: Vec<Str> = object_entries(&parts, "Object.keys(store.part ?? {})")?
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    for key in keys {
        let key = Value::String(key);
        if stale_message_ids.iter().any(|id| same_value_zero(id, &key)) && !plant::on("reducer-stale-message-parts-kept") {
            remove(&get(store, "part", "store.part")?, &key, "store.part[key]")?;
            continue;
        }
        let list = at(&get(store, "part", "store.part")?, &key, "store.part[key]")?;
        if list.is_nullish() {
            continue;
        }
        let mut owned = false;
        for part in present_items(&list, "parts.some")? {
            let owner = match get_opt(&part, "sessionID") {
                Value::Undefined | Value::Null => text(""),
                owner => owner,
            };
            if in_stale(&owner) {
                owned = true;
                break;
            }
        }
        if !owned {
            continue;
        }
        remove(&get(store, "part", "store.part")?, &key, "store.part[key]")?;
    }
    for field in ["message", "todo", "session_diff", "session_status", "permission", "question"] {
        remove(&get(store, field, "store[field]")?, session_id, "store[field][sessionID]")?;
    }
    Ok(())
}

fn trim_protected(map: &Value, keep: impl Fn(&Value) -> Js<bool>) -> Js<Vec<Value>> {
    let map = if map.is_nullish() { Value::Object(Obj::object()) } else { map.clone() };
    let mut ids = Vec::new();
    for (key, value) in object_entries(&map, "Object.entries(...)")? {
        if keep(&value)? {
            ids.push(Value::String(key));
        }
    }
    Ok(ids)
}

/// `trimSessions(draft)`: removes from the front of the id-sorted list (the TypeScript's own choice, pinned) while it
/// is over the limit and the first session is not protected.
fn trim_sessions(draft: &Value) -> Js<()> {
    if at_most(
        &get(&get(draft, "session", "draft.session")?, "length", "draft.session.length")?,
        &get(draft, "limit", "draft.limit")?,
    )? {
        return Ok(());
    }
    let has_permission = trim_protected(&get(draft, "permission", "draft.permission")?, |perms| {
        Ok(truthy(perms) && greater(&get(perms, "length", "perms.length")?, &Value::Number(0.0))?)
    })?;
    let has_question = trim_protected(&get(draft, "question", "draft.question")?, |questions| {
        Ok(truthy(questions) && greater(&get(questions, "length", "questions.length")?, &Value::Number(0.0))?)
    })?;
    let is_active = trim_protected(&get(draft, "session_status", "draft.session_status")?, |status| {
        Ok(truthy(status) && !get(status, "type", "status.type")?.is_str("idle"))
    })?;
    let contains = |ids: &[Value], id: &Value| ids.iter().any(|item| same_value_zero(item, id));
    loop {
        let sessions = get(draft, "session", "draft.session")?;
        if !greater(&get(&sessions, "length", "draft.session.length")?, &get(draft, "limit", "draft.limit")?)? {
            return Ok(());
        }
        let front = !plant::on("reducer-trim-pops-newest");
        let last = numeric(&get(&sessions, "length", "draft.session.length")?)? - 1.0;
        let candidate = at(&sessions, &index_key(if front { 0.0 } else { last }), "draft.session[0]")?;
        let id = get(&candidate, "id", "candidate.id")?;
        if contains(&has_permission, &id) || contains(&has_question, &id) || (contains(&is_active, &id) && !plant::on("reducer-trim-ignores-active")) {
            return Ok(());
        }
        let list = array_of(&sessions, "shift")?;
        let length = list.array_len().unwrap_or(0);
        if length > 0 {
            with_elements(list, |elements| elements.remove_at(if front { 0 } else { length - 1 }));
        }
    }
}

fn remove_hidden_message(draft: &Value, session_id: &Value, message_id: &Value) -> Js<bool> {
    if !truthy(session_id) || !truthy(message_id) {
        return Ok(false);
    }
    let messages = at(&get(draft, "message", "draft.message")?, session_id, "draft.message[sessionID]")?;
    if !truthy(&messages) {
        return Ok(false);
    }
    let index = find_message_index(&messages, message_id)?;
    if index < 0 {
        return Ok(false);
    }
    let next = Value::Object(spread_items(&messages, "messages")?);
    splice_remove(&next, index as f64)?;
    put(&get(draft, "message", "draft.message")?, session_id, next, "draft.message[sessionID]")?;
    if !plant::on("reducer-hidden-activity-kept") {
        update_activity_from_messages(draft, session_id)?;
    }
    Ok(true)
}

// ------------------------------------------------------------------ the directory reducer (effects through ctx)

struct Run<'a, 'c> {
    ctx: &'a mut Ctx<'c>,
    memo: &'a mut Memo,
}

impl Run<'_, '_> {
    /// `syncDebug.reducer.<method>(...args)`: a read of `syncDebug.reducer`, then the call of its member.
    fn debug(&mut self, method: &str, args: &[Value]) -> Js<()> {
        let sync_debug = self.ctx.port_object("syncDebug")?;
        let expression = format!("syncDebug.reducer.{method}");
        let reducer = self.ctx.member(&sync_debug, "reducer", "syncDebug.reducer")?;
        let function = self.ctx.member(&reducer, method, &expression)?;
        self.ctx.call(&function, args, &expression)?;
        Ok(())
    }

    /// `callbacks?.<key>?.(...args)`.
    fn callback(&mut self, callbacks: &Value, key: &str, args: &[Value]) -> Js {
        if callbacks.is_nullish() {
            return Ok(Value::Undefined);
        }
        let function = get(callbacks, key, &format!("callbacks.{key}"))?;
        if function.is_nullish() {
            return Ok(Value::Undefined);
        }
        self.ctx.call(&function, args, &format!("callbacks.{key}"))
    }

    /// `memoizedNormalizeChatOwnedDiffSummary(session, messages)`.
    fn memoized_summary(&mut self, session: &Value, messages: &Value) -> Js {
        let Value::Object(list) = messages else {
            return Err(error("TypeError", "client-engine: a WeakMap key that is no object (sessionSummaryMemo.set)"));
        };
        let session_key = session.as_object().map(Obj::id);
        if let Some(session_key) = session_key
            && let Some(cached) = self.memo.get(&(list.id(), session_key))
            && !plant::on("reducer-summary-memo-off")
        {
            return Ok(cached.clone());
        }
        let result = strip_untrusted_session_diff_summary(session)?;
        let Some(session_key) = session_key else {
            return Err(error("TypeError", "client-engine: a WeakMap key that is no object (inner.set)"));
        };
        self.memo.insert((list.id(), session_key), result.clone());
        Ok(result)
    }

    fn apply_message_summary_to_session(&mut self, draft: &Value, session_id: &Value) -> Js<bool> {
        let messages = at(&get(draft, "message", "draft.message")?, session_id, "draft.message[sessionID]")?;
        if !truthy(&messages) {
            return Ok(false);
        }
        let (found, index) = binary_search(&get(draft, "session", "draft.session")?, session_id)?;
        if !found {
            return Ok(false);
        }
        let session = at(&get(draft, "session", "draft.session")?, &index_key(index), "draft.session[result.index]")?;
        let next = self.memoized_summary(&session, &messages)?;
        if strict_equals(&next, &session) {
            return Ok(false);
        }
        let copy = Value::Object(spread_items(&get(draft, "session", "draft.session")?, "draft.session")?);
        put(draft, &text("session"), copy.clone(), "draft.session")?;
        put(&copy, &index_key(index), next, "draft.session[result.index]")?;
        Ok(true)
    }

    fn normalize_incoming_session_summary(&mut self, draft: &Value, session: &Value) -> Js {
        let revert_message_id = get_session_revert_message_id(session);
        let in_flight = self
            .ctx
            .port("isCommittedRevertResendInFlight", &[get(session, "id", "session.id")?, revert_message_id])?;
        let session = if truthy(&in_flight) && !plant::on("reducer-resend-revert-kept") {
            let next = spread(session);
            next.borrow_mut().props.remove(&s("revert"));
            Value::Object(next)
        } else {
            session.clone()
        };
        let messages = at(
            &get(draft, "message", "draft.message")?,
            &get(&session, "id", "session.id")?,
            "draft.message[session.id]",
        )?;
        if truthy(&messages) {
            return self.memoized_summary(&session, &messages);
        }
        strip_untrusted_session_diff_summary(&session)
    }

    fn normalize_assistant_text_part(&mut self, part: &Value) -> Js {
        if has_native_cursor_text_provenance(part)? {
            return Ok(part.clone());
        }
        let kind = get(part, "type", "part.type")?;
        if !kind.is_str("text") && !kind.is_str("reasoning") {
            return Ok(part.clone());
        }
        let value = get(part, "text", "part.text")?;
        if !is_string(&value) {
            return Ok(part.clone());
        }
        let normalized = part_delta::normalize_assistant_part_text(self.ctx, &value, &kind)?;
        if strict_equals(&normalized, &value) {
            return Ok(part.clone());
        }
        let next = spread(part);
        next.borrow_mut().props.set(s("text"), normalized);
        Ok(Value::Object(next))
    }

    /// `normalizeAssistantTextParts(parts)`: `parts.map(...)` (holes kept), the list itself when nothing changed.
    fn normalize_assistant_text_parts(&mut self, parts: &Value) -> Js {
        let list = array_of(parts, "parts.map")?;
        let length = list.array_len().unwrap_or(0);
        let mut out = Elements::default();
        out.push_holes(u64::from(length));
        let mut changed = false;
        for (index, part) in list.present_elements_indexed() {
            let next = self.normalize_assistant_text_part(&part)?;
            changed |= !strict_equals(&next, &part);
            out.set(index, next);
        }
        Ok(if changed { Value::Object(Obj::array_of(out)) } else { parts.clone() })
    }

    fn normalize_assistant_message_parts_in_draft(&mut self, draft: &Value, message_id: &Value) -> Js<bool> {
        if plant::on("reducer-message-parts-not-normalized") {
            return Ok(false);
        }
        let parts = at(&get(draft, "part", "draft.part")?, message_id, "draft.part[messageID]")?;
        if !truthy(&parts) {
            return Ok(false);
        }
        let normalized = self.normalize_assistant_text_parts(&parts)?;
        if strict_equals(&normalized, &parts) {
            return Ok(false);
        }
        put(&get(draft, "part", "draft.part")?, message_id, normalized, "draft.part[messageID]")?;
        Ok(true)
    }

    fn insert_provisional_assistant_message(&mut self, draft: &Value, part: &Value) -> Js<bool> {
        let string_or_empty = |value: Value| if is_string(&value) { value } else { text("") };
        let message_id = string_or_empty(get(part, "messageID", "part.messageID")?);
        let session_id = string_or_empty(get(part, "sessionID", "part.sessionID")?);
        if !truthy(&message_id) || !truthy(&session_id) || has_message(draft, &session_id, &message_id)? {
            return Ok(false);
        }
        if !should_create_provisional_message(draft, part, &session_id)? || plant::on("reducer-provisional-not-inserted") {
            return Ok(false);
        }
        let start = if plant::on("reducer-provisional-clock-always") {
            None
        } else {
            part_time(part, "start")?
        };
        let created = match start {
            Some(start) => Value::Number(start),
            None => self.ctx.date_now()?,
        };
        let provisional = record(vec![
            ("id", message_id),
            ("sessionID", session_id.clone()),
            ("role", text("assistant")),
            ("time", record(vec![("created", created)])),
        ]);
        let message_map = get(draft, "message", "draft.message")?;
        let messages = at(&message_map, &session_id, "draft.message[sessionID]")?;
        if !truthy(&messages) {
            put(
                &message_map,
                &session_id,
                Value::Object(Obj::array(vec![provisional])),
                "draft.message[sessionID]",
            )?;
            return Ok(true);
        }
        let inserted = insert_message_chronologically(&messages, &provisional)?;
        put(
            &get(draft, "message", "draft.message")?,
            &session_id,
            Value::Object(inserted),
            "draft.message[sessionID]",
        )?;
        Ok(true)
    }

    fn apply_directory_event(&mut self, draft: &Value, event: &Value, callbacks: &Value) -> Js {
        let kind = get(event, "type", "event.type")?;
        let Value::String(name) = &kind else { return Ok(Value::Bool(false)) };
        let properties = || get(event, "properties", "event.properties");
        // A name that is no well-formed text matches no case (`default`).
        let result = match String::from_utf16(name).unwrap_or_default().as_str() {
            "server.instance.disposed" => {
                let directory = if plant::on("reducer-refresh-directory") {
                    get_opt(&properties()?, "directory")
                } else {
                    text("")
                };
                self.callback(callbacks, "onRefresh", &[directory])?;
                false
            }
            "session.created" => return self.session_upsert(draft, &properties()?, false),
            "session.updated" => return self.session_upsert(draft, &properties()?, true),
            "session.deleted" => self.session_deleted(draft, &properties()?, callbacks)?,
            "session.diff" => {
                let props = properties()?;
                let session_id = get(&props, "sessionID", "props.sessionID")?;
                let previous = at(
                    &get(draft, "session_diff", "draft.session_diff")?,
                    &session_id,
                    "draft.session_diff[props.sessionID]",
                )?;
                let diff = get(&props, "diff", "props.diff")?;
                let changed = !file_diffs_equivalent(&previous, &diff)?;
                if changed {
                    put(
                        &get(draft, "session_diff", "draft.session_diff")?,
                        &session_id,
                        diff,
                        "draft.session_diff[props.sessionID]",
                    )?;
                }
                changed
            }
            "todo.updated" => {
                let props = properties()?;
                let (session_id, todos) = (get(&props, "sessionID", "props.sessionID")?, get(&props, "todos", "props.todos")?);
                put(&get(draft, "todo", "draft.todo")?, &session_id, todos.clone(), "draft.todo[props.sessionID]")?;
                if !plant::on("reducer-todo-callback-skipped") {
                    self.callback(callbacks, "onSetSessionTodo", &[session_id, todos])?;
                }
                true
            }
            "session.status" => {
                let props = properties()?;
                let session_id = get(&props, "sessionID", "props.sessionID")?;
                let status = get(&props, "status", "props.status")?;
                let status = if plant::on("reducer-status-unfiltered") {
                    status
                } else {
                    self.ctx.port("filterSessionStatusThroughAbortGuard", &[session_id.clone(), status])?
                };
                let statuses = get(draft, "session_status", "draft.session_status")?;
                if statuses_equal(&at(&statuses, &session_id, "draft.session_status[props.sessionID]")?, &status)? {
                    false
                } else {
                    put(&statuses, &session_id, status, "draft.session_status[props.sessionID]")?;
                    true
                }
            }
            "session.idle" | "session.error" => {
                let props = properties()?;
                let session_id = get(&props, "sessionID", "props.sessionID")?;
                let skip_guard = plant::on("reducer-error-guard-kept") && name.iter().copied().eq("session.error".encode_utf16());
                if !skip_guard {
                    self.ctx.port("clearAbortGuard", std::slice::from_ref(&session_id))?;
                }
                let status = record(vec![("type", text("idle"))]);
                let statuses = get(draft, "session_status", "draft.session_status")?;
                if statuses_equal(&at(&statuses, &session_id, "draft.session_status[props.sessionID]")?, &status)? {
                    false
                } else {
                    put(&statuses, &session_id, status, "draft.session_status[props.sessionID]")?;
                    true
                }
            }
            "message.updated" => self.message_updated(draft, &get(&properties()?, "info", "event.properties.info")?)?,
            "message.removed" => self.message_removed(draft, &properties()?)?,
            "message.part.updated" => return self.part_updated(draft, &get(&properties()?, "part", "event.properties.part")?),
            "message.part.removed" => {
                let props = properties()?;
                let message_id = get(&props, "messageID", "props.messageID")?;
                let parts = at(&get(draft, "part", "draft.part")?, &message_id, "draft.part[props.messageID]")?;
                if !truthy(&parts) {
                    return Ok(Value::Bool(false));
                }
                let part_index = find_index(&parts, "parts.findIndex", |part| {
                    Ok(strict_equals(&get(part, "id", "part.id")?, &get(&props, "partID", "props.partID")?))
                })?;
                if part_index < 0.0 {
                    false
                } else {
                    let next = Value::Object(spread_items(&parts, "parts")?);
                    splice_remove(&next, part_index)?;
                    let part_map = get(draft, "part", "draft.part")?;
                    if get(&next, "length", "next.length")?.as_number() == Some(0.0) && !plant::on("reducer-empty-parts-kept") {
                        remove(&part_map, &message_id, "draft.part[props.messageID]")?;
                    } else {
                        put(&part_map, &message_id, next, "draft.part[props.messageID]")?;
                    }
                    true
                }
            }
            "message.part.delta" => return self.part_delta(draft, &properties()?, callbacks),
            "vcs.branch.updated" => {
                let branch = get(&properties()?, "branch", "props.branch")?;
                if strict_equals(&get_opt(&get(draft, "vcs", "draft.vcs")?, "branch"), &branch) {
                    false
                } else {
                    let next = if plant::on("reducer-vcs-keeps-record") {
                        spread(&get(draft, "vcs", "draft.vcs")?)
                    } else {
                        Obj::object()
                    };
                    next.borrow_mut().props.set(s("branch"), branch);
                    put(draft, &text("vcs"), Value::Object(next), "draft.vcs")?;
                    true
                }
            }
            "permission.asked" => self.asked(draft, "permission", &properties()?)?,
            "permission.replied" => self.replied(draft, "permission", &properties()?)?,
            "question.asked" => self.asked(draft, "question", &properties()?)?,
            "question.replied" => self.replied(draft, "question", &properties()?)?,
            "question.rejected" => !plant::on("reducer-question-rejected-ignored") && self.replied(draft, "question", &properties()?)?,
            "lsp.updated" => {
                if !plant::on("reducer-lsp-callback-skipped") {
                    self.callback(callbacks, "onLoadLsp", &[])?;
                }
                false
            }
            _ => false,
        };
        Ok(Value::Bool(result))
    }

    fn asked(&mut self, draft: &Value, field: &str, request: &Value) -> Js<bool> {
        let session_id = get(request, "sessionID", "request.sessionID")?;
        let current = match at(&get(draft, field, "draft[field]")?, &session_id, "draft[field][request.sessionID]")? {
            Value::Undefined | Value::Null => Value::Object(Obj::array(Vec::new())),
            list => list,
        };
        let next = Value::Object(spread_items(&current, "requests")?);
        let (found, index) = binary_search(&next, &get(request, "id", "request.id")?)?;
        if found {
            put(&next, &index_key(index), request.clone(), "next[result.index]")?;
        } else if plant::on("reducer-request-appended") {
            with_elements(array_of(&next, "push")?, |elements| elements.push(request.clone()));
        } else {
            splice_insert(&next, index, request.clone())?;
        }
        put(
            &get(draft, field, "draft[field]")?,
            &get(request, "sessionID", "request.sessionID")?,
            next,
            "draft[field][request.sessionID]",
        )?;
        Ok(true)
    }

    fn replied(&mut self, draft: &Value, field: &str, props: &Value) -> Js<bool> {
        let session_id = get(props, "sessionID", "props.sessionID")?;
        let current = at(&get(draft, field, "draft[field]")?, &session_id, "draft[field][props.sessionID]")?;
        if !truthy(&current) {
            return Ok(false);
        }
        let (found, index) = binary_search(&current, &get(props, "requestID", "props.requestID")?)?;
        if !found {
            return Ok(false);
        }
        let next = Value::Object(spread_items(&current, "requests")?);
        splice_remove(&next, index)?;
        put(&get(draft, field, "draft[field]")?, &session_id, next, "draft[field][props.sessionID]")?;
        Ok(true)
    }

    fn session_upsert(&mut self, draft: &Value, properties: &Value, updated: bool) -> Js {
        let decoded = decode_session_event_info(properties)?;
        if !truthy(&decoded) {
            return Ok(Value::Bool(false));
        }
        let incoming = strip_diff_summary(&decoded)?;
        let sessions = get(draft, "session", "draft.session")?;
        let (found, index) = binary_search(&sessions, &get(&incoming, "id", "incoming.id")?)?;
        let slot = index_key(index);
        if found {
            let current = at(&sessions, &slot, "sessions[result.index]")?;
            if is_strictly_older_session(&incoming, &current)? {
                let kept = retain_session_lifecycle(&merge_session_preserving_meaningful_title(&incoming, &current)?, &incoming)?;
                if are_session_records_equal(&current, &kept)? {
                    return Ok(Value::Bool(false));
                }
                put(&sessions, &slot, kept, "sessions[result.index]")?;
                return Ok(Value::Bool(true));
            }
        }
        let normalized = self.normalize_incoming_session_summary(draft, &incoming)?;
        let existing = if found {
            at(&sessions, &slot, "sessions[result.index]")?
        } else {
            Value::Undefined
        };
        let titled = merge_session_preserving_meaningful_title(&existing, &normalized)?;
        let existing = if found {
            at(&sessions, &slot, "sessions[result.index]")?
        } else {
            Value::Undefined
        };
        let info = merge_session_lifecycle(&existing, &titled)?;
        if updated && truthy(&get(&get(&info, "time", "info.time")?, "archived", "info.time.archived")?) && !plant::on("reducer-archived-kept") {
            let info_id = get(&info, "id", "info.id")?;
            let had_user_activity = has_own_value(&get(draft, "session_user_activity", "draft.session_user_activity")?, &info_id, "Object.hasOwn")?;
            let had_revert_transaction = has_own_value(&get(draft, "revert_transaction", "draft.revert_transaction")?, &info_id, "Object.hasOwn")?;
            if found {
                splice_remove(&sessions, index)?;
            }
            if had_user_activity {
                let next = spread(&get(draft, "session_user_activity", "draft.session_user_activity")?);
                crate::js::delete(&next, &to_property_key(&info_id)?);
                put(draft, &text("session_user_activity"), Value::Object(next), "draft.session_user_activity")?;
            }
            remove(
                &get(draft, "revert_transaction", "draft.revert_transaction")?,
                &info_id,
                "draft.revert_transaction[info.id]",
            )?;
            if found && !truthy(&get(&info, "parentID", "info.parentID")?) {
                self.lower_total(draft)?;
            }
            return Ok(Value::Bool(found || had_user_activity || had_revert_transaction));
        }
        if found {
            if are_session_records_equal(&at(&sessions, &slot, "sessions[result.index]")?, &info)? {
                if updated {
                    return update_activity_from_messages(draft, &get(&info, "id", "info.id")?).map(Value::Bool);
                }
                return Ok(Value::Bool(false));
            }
            put(&sessions, &slot, info.clone(), "sessions[result.index]")?;
        } else {
            splice_insert(&sessions, index, info.clone())?;
            trim_sessions(draft)?;
            if !updated && !truthy(&get(&info, "parentID", "info.parentID")?) && !plant::on("reducer-created-total-not-counted") {
                let total = get(draft, "sessionTotal", "draft.sessionTotal")?;
                put(draft, &text("sessionTotal"), add(&total, &Value::Number(1.0))?, "draft.sessionTotal")?;
            }
        }
        if updated {
            update_activity_from_messages(draft, &get(&info, "id", "info.id")?)?;
        }
        Ok(Value::Bool(true))
    }

    /// `draft.sessionTotal = Math.max(0, draft.sessionTotal - 1)`.
    fn lower_total(&mut self, draft: &Value) -> Js<()> {
        let lowered = numeric(&get(draft, "sessionTotal", "draft.sessionTotal")?)? - 1.0;
        let total = if plant::on("reducer-total-unclamped") {
            lowered
        } else {
            math_max(0.0, lowered)
        };
        put(draft, &text("sessionTotal"), Value::Number(total), "draft.sessionTotal")
    }

    fn session_deleted(&mut self, draft: &Value, properties: &Value, callbacks: &Value) -> Js<bool> {
        let info = get(properties, "info", "event.properties.info")?;
        let info_id = get(&info, "id", "info.id")?;
        let sessions = get(draft, "session", "draft.session")?;
        let (found, index) = binary_search(&sessions, &info_id)?;
        if found {
            splice_remove(&sessions, index)?;
        }
        let set_session_todo = if callbacks.is_nullish() {
            Value::Undefined
        } else {
            get(callbacks, "onSetSessionTodo", "callbacks.onSetSessionTodo")?
        };
        // cleanupSessionCaches(draft, info.id, callbacks?.onSetSessionTodo)
        if truthy(&info_id) {
            if !set_session_todo.is_nullish() && !plant::on("reducer-deleted-todo-callback-skipped") {
                self.ctx.call(&set_session_todo, &[info_id.clone(), Value::Undefined], "setSessionTodo")?;
            }
            drop_session_caches(draft, &info_id)?;
        }
        if has_own_value(&get(draft, "session_user_activity", "draft.session_user_activity")?, &info_id, "Object.hasOwn")? {
            let next = spread(&get(draft, "session_user_activity", "draft.session_user_activity")?);
            crate::js::delete(&next, &to_property_key(&info_id)?);
            put(draft, &text("session_user_activity"), Value::Object(next), "draft.session_user_activity")?;
        }
        remove(
            &get(draft, "revert_transaction", "draft.revert_transaction")?,
            &info_id,
            "draft.revert_transaction[info.id]",
        )?;
        if !truthy(&get(&info, "parentID", "info.parentID")?) {
            self.lower_total(draft)?;
        }
        Ok(true)
    }

    fn message_updated(&mut self, draft: &Value, info: &Value) -> Js<bool> {
        let session_id = get(info, "sessionID", "info.sessionID")?;
        let message_id = get(info, "id", "info.id")?;
        if is_message_hidden_by_revert(draft, &session_id, &message_id)? && !plant::on("reducer-hidden-message-kept") {
            return remove_hidden_message(draft, &session_id, &message_id);
        }
        let activity_changed = update_activity_from_message(draft, info)?;
        let messages = at(&get(draft, "message", "draft.message")?, &session_id, "draft.message[info.sessionID]")?;
        let assistant = get(info, "role", "info.role")?.is_str("assistant");
        if !truthy(&messages) {
            put(
                &get(draft, "message", "draft.message")?,
                &session_id,
                Value::Object(Obj::array(vec![info.clone()])),
                "draft.message[info.sessionID]",
            )?;
            if assistant {
                self.normalize_assistant_message_parts_in_draft(draft, &message_id)?;
            }
            self.apply_message_summary_to_session(draft, &session_id)?;
            return Ok(true);
        }
        let message_index = find_message_index(&messages, &message_id)?;
        if message_index < 0 && advances_cached_user_turn(&messages, info)? && !plant::on("reducer-new-turn-guard-kept") {
            self.ctx.port("clearAbortGuard", std::slice::from_ref(&session_id))?;
        }
        if message_index >= 0 {
            let existing = at(&messages, &index_key(message_index as f64), "messages[messageIndex]")?;
            let completed = |message: &Value| -> Js { Ok(get_opt(&get(message, "time", "message.time")?, "completed")) };
            let created = |message: &Value| -> Js { Ok(get_opt(&get(message, "time", "message.time")?, "created")) };
            let unchanged = strict_equals(&get(&existing, "role", "existing.role")?, &get(info, "role", "info.role")?)
                && strict_equals(&get(&existing, "finish", "existing.finish")?, &get(info, "finish", "info.finish")?)
                && strict_equals(&completed(&existing)?, &completed(info)?)
                && strict_equals(&message_parent_id(&existing)?, &message_parent_id(info)?)
                && strict_equals(&created(&existing)?, &created(info)?)
                && message_diff_summaries_equivalent(&existing, info)?
                && message_tokens_equivalent(&existing, info)?;
            if unchanged {
                if !plant::on("reducer-unchanged-debug-skipped") {
                    let args = [
                        session_id.clone(),
                        message_id.clone(),
                        get(info, "role", "info.role")?,
                        get(info, "finish", "info.finish")?,
                        completed(info)?,
                    ];
                    self.debug("messageUpdatedUnchanged", &args)?;
                }
                let parts_changed = if assistant {
                    self.normalize_assistant_message_parts_in_draft(draft, &message_id)?
                } else {
                    false
                };
                let summary_changed = self.apply_message_summary_to_session(draft, &session_id)?;
                return Ok(summary_changed || activity_changed || parts_changed);
            }
            let without_previous = Value::Object(spread_items(&messages, "messages")?);
            splice_remove(&without_previous, message_index as f64)?;
            let inserted = insert_message_chronologically(&without_previous, info)?;
            put(
                &get(draft, "message", "draft.message")?,
                &session_id,
                Value::Object(inserted),
                "draft.message[info.sessionID]",
            )?;
        } else {
            let inserted = insert_message_chronologically(&messages, info)?;
            put(
                &get(draft, "message", "draft.message")?,
                &session_id,
                Value::Object(inserted),
                "draft.message[info.sessionID]",
            )?;
        }
        if assistant {
            self.normalize_assistant_message_parts_in_draft(draft, &message_id)?;
        }
        self.apply_message_summary_to_session(draft, &session_id)?;
        Ok(true)
    }

    fn message_removed(&mut self, draft: &Value, props: &Value) -> Js<bool> {
        let session_id = get(props, "sessionID", "props.sessionID")?;
        let message_id = get(props, "messageID", "props.messageID")?;
        let messages = at(&get(draft, "message", "draft.message")?, &session_id, "draft.message[props.sessionID]")?;
        let mut removed_user_message = false;
        if truthy(&messages) {
            let next = Value::Object(spread_items(&messages, "messages")?);
            let message_index = find_message_index(&next, &message_id)?;
            if message_index >= 0 {
                removed_user_message = get_opt(&at(&next, &index_key(message_index as f64), "next[messageIndex]")?, "role").is_str("user");
                splice_remove(&next, message_index as f64)?;
                put(&get(draft, "message", "draft.message")?, &session_id, next, "draft.message[props.sessionID]")?;
            }
        }
        if !plant::on("reducer-removed-message-parts-kept") {
            remove(&get(draft, "part", "draft.part")?, &message_id, "draft.part[props.messageID]")?;
        }
        if removed_user_message {
            update_activity_from_messages(draft, &session_id)?;
        }
        self.apply_message_summary_to_session(draft, &session_id)?;
        Ok(true)
    }

    fn part_updated(&mut self, draft: &Value, part: &Value) -> Js {
        let kind = get(part, "type", "part.type")?;
        if SKIP_PARTS.iter().any(|skipped| kind.is_str(skipped)) {
            if !plant::on("reducer-skipped-part-unlogged") {
                let args = [get(part, "messageID", "part.messageID")?, get(part, "id", "part.id")?, kind];
                self.debug("partSkipped", &args)?;
            }
            return Ok(Value::Bool(false));
        }
        let message_id = get(part, "messageID", "part.messageID")?;
        let session_id = get(part, "sessionID", "part.sessionID")?;
        if is_message_hidden_by_revert(draft, &session_id, &message_id)?
            || (!truthy(&session_id) && is_message_hidden_by_any_active_revert(draft, &message_id)?)
        {
            return Ok(Value::Bool(false));
        }
        let messages = if truthy(&session_id) {
            at(&get(draft, "message", "draft.message")?, &session_id, "draft.message[sessionID]")?
        } else {
            Value::Undefined
        };
        let owning_index = if truthy(&messages) { find_message_index(&messages, &message_id)? } else { -1 };
        let missing_owning_message = owning_index < 0;
        let owning_message = if truthy(&messages) && owning_index >= 0 {
            at(&messages, &index_key(owning_index as f64), "messages[owningIndex]")?
        } else {
            find_message(draft, &session_id, &message_id)?
        };
        let status = if truthy(&session_id) {
            get_value_key_opt(&get(draft, "session_status", "draft.session_status")?, &session_id)?
        } else {
            Value::Undefined
        };
        let normalize = should_normalize_assistant_part(&owning_message, &status)?;
        if missing_owning_message && plant::on("reducer-provisional-before-normalize") {
            self.insert_provisional_assistant_message(draft, part)?;
        }
        let incoming = if normalize { self.normalize_assistant_text_part(part)? } else { part.clone() };
        if missing_owning_message && !plant::on("reducer-provisional-before-normalize") {
            self.insert_provisional_assistant_message(draft, &incoming)?;
        }
        let answer = |changed: bool| -> Js {
            Ok(if missing_owning_message {
                materialization(changed, session_id.clone(), message_id.clone(), get(part, "id", "part.id")?)
            } else {
                Value::Bool(true)
            })
        };
        let parts = at(&get(draft, "part", "draft.part")?, &message_id, "draft.part[messageID]")?;
        if !truthy(&parts) {
            let args = [message_id.clone(), get(part, "id", "part.id")?, get(part, "type", "part.type")?];
            self.debug("partUpdatedNoExistingParts", &args)?;
            put(
                &get(draft, "part", "draft.part")?,
                &message_id,
                Value::Object(Obj::array(vec![incoming])),
                "draft.part[messageID]",
            )?;
            return answer(true);
        }
        let next = Value::Object(spread_items(&parts, "parts")?);
        let part_id = get(part, "id", "part.id")?;
        let part_index = find_index(&next, "next.findIndex", |candidate| {
            Ok(strict_equals(&get(candidate, "id", "candidate.id")?, &part_id))
        })?;
        if part_index >= 0.0 {
            let previous = at(&next, &index_key(part_index), "next[partIndex]")?;
            if should_preserve_existing_part(&previous, &incoming)? {
                return Ok(Value::Bool(false));
            }
            let exact_cursor_text = has_native_cursor_text_provenance(&incoming)?;
            let dedupe_fields = if exact_cursor_text || plant::on("reducer-dedupe-fields-dropped") {
                Vec::new()
            } else {
                updated_delta_fields(&previous, &incoming)?
            };
            let mut copied: Option<Obj> = None;
            if !exact_cursor_text && part_time(&incoming, "end")?.is_none() && !plant::on("reducer-longer-local-dropped") {
                for field in DELTA_OVERLAP_FIELDS {
                    let (previous_value, incoming_value) = (get(&previous, field, "previous[field]")?, get(&incoming, field, "incomingPart[field]")?);
                    let (Value::String(old), Value::String(new)) = (&previous_value, &incoming_value) else {
                        continue;
                    };
                    if old.is_empty() || new.is_empty() {
                        continue;
                    }
                    if old.len() > new.len() && old.starts_with(new) {
                        let merged = copied.get_or_insert_with(|| spread(&incoming));
                        merged.borrow_mut().props.set(s(field), previous_value.clone());
                        let args = [
                            message_id.clone(),
                            part_id.clone(),
                            text(field),
                            Value::Number(old.len() as f64),
                            Value::Number(new.len() as f64),
                        ];
                        self.debug("partSnapshotKeptLongerLocal", &args)?;
                    }
                }
            }
            let merged = copied.map_or_else(|| incoming.clone(), Value::Object);
            let stored = if dedupe_fields.is_empty() {
                merged
            } else {
                let tagged = spread(&merged);
                tagged
                    .borrow_mut()
                    .props
                    .set(s("__dedupeNextDeltaFields"), Value::Object(Obj::array(dedupe_fields)));
                Value::Object(tagged)
            };
            put(&next, &index_key(part_index), stored, "next[partIndex]")?;
        } else {
            let length = array_of(&next, "next")?.array_len().unwrap_or(0);
            let has_optimistic = length > 0 && !truthy(&get(&at(&next, &index_key(0.0), "next[0]")?, "sessionID", "next[0].sessionID")?);
            let incoming_type = get(&incoming, "type", "incomingPart.type")?;
            let optimistic_index = if has_optimistic && (incoming_type.is_str("text") || incoming_type.is_str("file")) && !plant::on("reducer-optimistic-kept")
            {
                find_index(&next, "next.findIndex", |candidate| {
                    Ok(strict_equals(&get(candidate, "type", "p.type")?, &incoming_type) && !truthy(&get(candidate, "sessionID", "p.sessionID")?))
                })?
            } else {
                -1.0
            };
            if optimistic_index >= 0.0 {
                splice_remove(&next, optimistic_index)?;
            }
            with_elements(array_of(&next, "push")?, |elements| elements.push(incoming.clone()));
        }
        put(&get(draft, "part", "draft.part")?, &message_id, next, "draft.part[messageID]")?;
        answer(true)
    }

    fn part_delta(&mut self, draft: &Value, props: &Value, callbacks: &Value) -> Js {
        let message_id = get(props, "messageID", "props.messageID")?;
        let parts = at(&get(draft, "part", "draft.part")?, &message_id, "draft.part[props.messageID]")?;
        let resolved = if plant::on("reducer-delta-resolver-ignored") {
            Value::Undefined
        } else {
            self.callback(callbacks, "resolveSessionIDForMessage", std::slice::from_ref(&message_id))?
        };
        let session_id = if resolved.is_nullish() {
            find_session_id_for_message(draft, &message_id)?
        } else {
            resolved
        };
        if is_message_hidden_by_revert(draft, &session_id, &message_id)?
            || (!truthy(&session_id) && is_message_hidden_by_any_active_revert(draft, &message_id)?)
        {
            return Ok(Value::Bool(false));
        }
        let part_id = get(props, "partID", "props.partID")?;
        if !truthy(&parts) {
            self.debug("partDeltaNoParts", &[message_id.clone(), part_id.clone()])?;
            return Ok(materialization(false, session_id, message_id, part_id));
        }
        let part_index = find_index(&parts, "parts.findIndex", |part| Ok(strict_equals(&get(part, "id", "part.id")?, &part_id)))?;
        if part_index < 0.0 {
            self.debug("partDeltaNotFound", &[message_id.clone(), part_id.clone()])?;
            return Ok(materialization(false, session_id, message_id, part_id));
        }
        let existing = at(&parts, &index_key(part_index), "parts[partIndex]")?;
        let field = get(props, "field", "props.field")?;
        let existing_value = at(&existing, &field, "existing[props.field]")?;
        let dedupe_fields = match get(&existing, "__dedupeNextDeltaFields", "existing.__dedupeNextDeltaFields")? {
            Value::Undefined | Value::Null => Value::Object(Obj::array(Vec::new())),
            fields => fields,
        };
        let dedupe_list = array_of(&dedupe_fields, "__dedupeNextDeltaFields")?.clone();
        let should_dedupe = array_items(&dedupe_fields, "dedupeFields.includes")?
            .iter()
            .any(|item| same_value_zero(item, &field));
        let should_sanitize = field.is_str("text") && !plant::on("reducer-delta-sanitize-skipped") && {
            let message = find_message(draft, &session_id, &message_id)?;
            let status = if truthy(&session_id) {
                get_value_key_opt(&get(draft, "session_status", "draft.session_status")?, &session_id)?
            } else {
                Value::Undefined
            };
            should_normalize_assistant_part(&message, &status)?
        };
        let next = Value::Object(spread_items(&parts, "parts")?);
        let exact_cursor_text = field.is_str("text") && has_native_cursor_text_provenance(&existing)?;
        let delta = get(props, "delta", "props.delta")?;
        let or_empty = |value: &Value| if value.is_nullish() { text("") } else { value.clone() };
        let appended = if exact_cursor_text {
            add(&or_empty(&existing_value), &delta)?
        } else if should_dedupe {
            let context = record(vec![("messageID", message_id.clone()), ("partID", part_id.clone()), ("field", field.clone())]);
            part_delta::append_non_overlapping_delta(self.ctx, &existing_value, &delta, &context)?
        } else if DELTA_OVERLAP_FIELDS.iter().any(|overlap| field.is_str(overlap)) {
            part_delta::append_streaming_field_delta(self.ctx, &field, &existing_value, &delta)?
        } else {
            add(&or_empty(&existing_value), &delta)?
        };
        let next_value = if should_sanitize && !exact_cursor_text {
            let part_type = get(&existing, "type", "existing.type")?;
            let part_type = if is_string(&part_type) { part_type } else { Value::Undefined };
            part_delta::normalize_assistant_part_text(self.ctx, &appended, &part_type)?
        } else {
            appended
        };
        if strict_equals(&existing_value, &next_value) && dedupe_list.array_len() == Some(0) {
            return Ok(Value::Bool(false));
        }
        let remaining: Vec<Value> = dedupe_list
            .present_elements()
            .unwrap_or_default()
            .into_iter()
            .filter(|item| plant::on("reducer-dedupe-field-not-consumed") || !strict_equals(item, &field))
            .collect();
        let updated = spread(&existing);
        updated.borrow_mut().props.set(to_property_key(&field)?, next_value);
        updated
            .borrow_mut()
            .props
            .set(s("__dedupeNextDeltaFields"), Value::Object(Obj::array(remaining)));
        put(&next, &index_key(part_index), Value::Object(updated), "next[partIndex]")?;
        put(&get(draft, "part", "draft.part")?, &message_id, next, "draft.part[props.messageID]")?;
        Ok(Value::Bool(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_search_finds_and_places_ids_by_code_units() {
        let list = Value::Object(Obj::array(["a", "c", "e"].into_iter().map(|id| record(vec![("id", text(id))])).collect()));
        assert!(matches!(binary_search(&list, &text("c")).unwrap(), (true, index) if index == 1.0));
        assert!(matches!(binary_search(&list, &text("d")).unwrap(), (false, index) if index == 2.0));
        assert!(matches!(binary_search(&list, &text("z")).unwrap(), (false, index) if index == 3.0));
        let empty = Value::Object(Obj::array(Vec::new()));
        assert!(matches!(binary_search(&empty, &text("a")).unwrap(), (false, index) if index == 0.0));
    }

    #[test]
    fn splice_insert_moves_later_members_and_holes_up() {
        let mut elements = Elements::default();
        elements.push(text("a"));
        elements.push_holes(1);
        elements.push(text("c"));
        assert!(elements.insert_at(1, text("b")));
        assert_eq!(elements.len(), 4);
        assert!(elements.get(1).is_some_and(|value| value.is_str("b")));
        assert!(!elements.has(2));
        assert!(elements.get(3).is_some_and(|value| value.is_str("c")));
    }
}
