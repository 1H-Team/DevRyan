//! `packages/ui/src/sync/session-assistant-activity.ts` (family `session-assistant-activity`, package C12): the last
//! visible assistant response time of a session. revert-transactions and message-order inlined.

use crate::js::{Js, Value, get, get_opt, iterate, math_max};
use crate::plant;

use super::revert_transactions::{filter_messages_for_revert, get_session_revert_message_id};

pub const EXPORTS: &[&str] = &["getAssistantResponseAt", "getLastVisibleAssistantResponseAt"];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let arg = |index| super::arg(args, index);
    Some(match export {
        "getAssistantResponseAt" => get_assistant_response_at(&arg(0)).map(number_or_undefined),
        "getLastVisibleAssistantResponseAt" => last_visible(&arg(0), &arg(1)).map(number_or_undefined),
        _ => return None,
    })
}

fn number_or_undefined(value: Option<f64>) -> Value {
    value.map_or(Value::Undefined, Value::Number)
}

/// `toFiniteTimestamp(value)`.
fn to_finite_timestamp(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) if number.is_finite() => Some(*number),
        Value::String(text) if !crate::js::string::trim(text).is_empty() || plant::on("session-assistant-activity-blank-zero") => {
            let parsed = crate::js::number::from_string(text);
            (parsed.is_finite() && !plant::on("session-assistant-activity-strings-ignored")).then_some(parsed)
        }
        _ => None,
    }
}

/// `getAssistantResponseAt(message)`.
pub(crate) fn get_assistant_response_at(message: &Value) -> Js<Option<f64>> {
    let time = get(message, "time", "message.time")?;
    let order: [&str; 3] = if plant::on("session-assistant-activity-updated-first") {
        ["updated", "completed", "created"]
    } else {
        ["completed", "updated", "created"]
    };
    for key in order {
        if plant::on("session-assistant-activity-created-ignored") && key == "created" {
            continue;
        }
        if let Some(at) = to_finite_timestamp(&get_opt(&time, key)) {
            return Ok(Some(at));
        }
    }
    Ok(None)
}

/// `getLastVisibleAssistantResponseAt(session, messages)`.
fn last_visible(session: &Value, messages: &Value) -> Js<Option<f64>> {
    if !crate::js::truthy(messages) {
        return Ok(plant::on("session-assistant-activity-missing-zero").then_some(0.0));
    }
    let revert_message_id = get_session_revert_message_id(session);
    let visible = if crate::js::truthy(&revert_message_id) && !plant::on("session-assistant-activity-revert-ignored") {
        filter_messages_for_revert(messages, &revert_message_id)?
    } else {
        messages.clone()
    };
    let mut latest: Option<f64> = None;
    for message in iterate(&visible, "visibleMessages")? {
        if !get(&message, "role", "message.role")?.is_str("assistant") && !plant::on("session-assistant-activity-any-role") {
            continue;
        }
        let Some(at) = get_assistant_response_at(&message)? else { continue };
        latest = Some(match latest {
            None => at,
            Some(previous) if plant::on("session-assistant-activity-first-wins") => previous,
            Some(previous) => math_max(previous, at),
        });
    }
    Ok(latest)
}
