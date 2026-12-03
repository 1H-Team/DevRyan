//! What the plan and turn detectors of package C11 share: `sync/todo-completion.ts` and `sync/compaction-summary.ts`
//! (no families of their own: no test calls them, so each detector inlines them), reads of the directory state by
//! session, and the revert-filtered message list every detector starts from. No planted difference lives here: each
//! family's plants sit in its own module.

use crate::js::{Js, Value, get, get_key, get_opt, has_property, is_object, less_than, strict_equals, string, to_property_key, truthy};

use super::message_order::array_items;
use super::revert_transactions::{filter_messages_for_revert, get_effective_session_revert_message_id};

/// `state.<table>[key]`: the engine's TypeError when the state or the table is `null` or `undefined`.
pub(crate) fn at(state: &Value, table: &str, key: &Value, expression: &str) -> Js {
    let table = get(state, table, expression)?;
    get_key(&table, &to_property_key(key)?, expression)
}

/// `value[index]` for an index the module computed.
pub(crate) fn index(value: &Value, index: f64, expression: &str) -> Js {
    get_key(value, &crate::js::number::to_string(index).encode_utf16().collect::<Vec<u16>>(), expression)
}

/// `value.length` as a number (`ToNumber` of whatever the member holds).
pub(crate) fn length(value: &Value, expression: &str) -> Js<f64> {
    Ok(crate::js::to_number(&get(value, "length", expression)?))
}

/// `(value?.length ?? 0) > 0`.
pub(crate) fn has_entries(value: &Value) -> Js<bool> {
    let length = get_opt(value, "length");
    let length = if length.is_nullish() { Value::Number(0.0) } else { length };
    less_than(&Value::Number(0.0), &length)
}

/// `!value || value.length === 0`.
pub(crate) fn is_empty_list(value: &Value) -> Js<bool> {
    Ok(!truthy(value) || strict_equals(&get(value, "length", "rawMessages.length")?, &Value::Number(0.0)))
}

/// `filterMessagesForRevert(rawMessages, getEffectiveSessionRevertMessageID(state, sessionID))`.
pub(crate) fn visible_messages(state: &Value, session_id: &Value, raw_messages: &Value) -> Js {
    let revert_message_id = get_effective_session_revert_message_id(state, session_id, &Value::Undefined)?;
    filter_messages_for_revert(raw_messages, &revert_message_id)
}

/// A list's members as an index loop reads them (holes as `undefined`).
pub(crate) fn items(list: &Value, method: &str) -> Js<Vec<Value>> {
    array_items(list, method)
}

/// `isCompactionSummaryInfo(info)` (`sync/compaction-summary.ts`).
pub(crate) fn is_compaction_summary_info(info: &Value) -> bool {
    let Value::Object(object) = info else { return false };
    if !is_object(info) {
        return false;
    }
    let has = |key: &str| has_property(object, &key.encode_utf16().collect::<Vec<u16>>());
    (has("summary") && matches!(get_opt(info, "summary"), Value::Bool(true)))
        || (has("mode") && get_opt(info, "mode").is_str("compaction"))
        || (has("agent") && get_opt(info, "agent").is_str("compaction"))
}

/// `value.trim().toLowerCase()` of a string, `""` for anything else.
fn trimmed_lower(value: &Value) -> Vec<u16> {
    match value {
        Value::String(text) => string::to_lower_case(string::trim(text)),
        _ => Vec::new(),
    }
}

fn is(text: &[u16], literal: &str) -> bool {
    text.iter().copied().eq(literal.encode_utf16())
}

/// `hasIncompleteTodos(todos)` (`sync/todo-completion.ts`).
pub(crate) fn has_incomplete_todos(todos: &Value) -> Js<bool> {
    let Some(object) = todos.as_object().filter(|object| object.is_array()) else {
        return Ok(false);
    };
    for todo in object.present_elements().unwrap_or_default() {
        if !is_object(&todo) {
            continue;
        }
        // `value.trim().toLowerCase().replaceAll(" ", "_")`.
        let status: Vec<u16> = trimmed_lower(&get(&todo, "status", "todo.status")?)
            .into_iter()
            .map(|unit| if unit == u16::from(b' ') { u16::from(b'_') } else { unit })
            .collect();
        if is(&status, "pending") || is(&status, "in_progress") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `normalizeAgentName(message)`.
fn normalize_agent_name(message: &Value) -> Vec<u16> {
    if !is_object(message) {
        return Vec::new();
    }
    let direct = trimmed_lower(&get_opt(message, "agent"));
    if !direct.is_empty() {
        return direct;
    }
    trimmed_lower(&get_opt(message, "mode"))
}

/// `mayAutoContinueOpenTodos(message, todos)`: open todos, and the Builder agent (which the runtime re-prompts).
pub(crate) fn may_auto_continue_open_todos(message: &Value, todos: &Value) -> Js<bool> {
    if !has_incomplete_todos(todos)? {
        return Ok(false);
    }
    let name = normalize_agent_name(message);
    Ok(is(&name, "build") || is(&name, "builder"))
}

/// `messages.slice(index + 1).some((item) => item.role === "user")` (the slice keeps holes, `some` skips them).
pub(crate) fn user_after(messages: &Value, index: usize) -> Js<bool> {
    let Some(object) = messages.as_object() else { return Ok(false) };
    for (at, item) in object.present_elements_indexed() {
        if (at as usize) > index && get(&item, "role", "item.role")?.is_str("user") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `findOriginatingUserMessage(messages, assistantIndex)`: the nearest user message before it.
pub(crate) fn find_originating_user_message(messages: &[Value], assistant_index: usize) -> Js<Option<Value>> {
    for message in messages[..assistant_index].iter().rev() {
        if get(message, "role", "message.role")?.is_str("user") {
            return Ok(Some(message.clone()));
        }
    }
    Ok(None)
}

/// `set.has(key)` on what the caller handed in: a Set or a Map; anything else is the engine's TypeError.
pub(crate) fn has_key(set: &Value, key: &Value, expression: &str) -> Js<bool> {
    if let Value::Object(object) = set {
        match &object.borrow().kind {
            crate::js::Kind::Set(values) => return Ok(values.iter().any(|value| crate::js::same_value_zero(value, key))),
            crate::js::Kind::Map(entries) => return Ok(entries.iter().any(|(value, _)| crate::js::same_value_zero(value, key))),
            _ => {}
        }
    }
    if set.is_nullish() {
        return Err(crate::js::not_an_object(set, expression));
    }
    Err(crate::js::error(
        "TypeError",
        &format!("client-engine: {expression} of a value that is no Set is not reproduced"),
    ))
}

/// `set.size` of a Set or a Map (`undefined` for any other object, the engine's TypeError on `null` and `undefined`).
pub(crate) fn size(set: &Value, expression: &str) -> Js {
    if let Value::Object(object) = set {
        match &object.borrow().kind {
            crate::js::Kind::Set(values) => return Ok(Value::Number(values.len() as f64)),
            crate::js::Kind::Map(entries) => return Ok(Value::Number(entries.len() as f64)),
            _ => {}
        }
    }
    get(set, "size", expression)
}

/// `values.includes(value)` on an array (SameValueZero, holes as `undefined`); anything else is not reproduced.
pub(crate) fn includes(values: &Value, value: &Value, expression: &str) -> Js<bool> {
    if values.is_nullish() {
        return Err(crate::js::not_an_object(values, expression));
    }
    let items = array_items(values, expression)?;
    Ok(items.iter().any(|item| crate::js::same_value_zero(item, value)))
}
