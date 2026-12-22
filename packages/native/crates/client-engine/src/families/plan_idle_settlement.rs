//! `packages/ui/src/sync/plan-idle-settlement.ts` (family `plan-idle-settlement`, package C11): whether an idle session's
//! turn settled on its completed assistant message. revert-transactions and session-working inlined.

use crate::js::{Js, Value, get, get_opt, strict_equals, truthy};
use crate::plant;

use super::session_working::is_final_assistant_summary_message;
use super::turn_state::{at, has_entries, index, is_empty_list, length, visible_messages};

pub const EXPORTS: &[&str] = &["isSessionTurnSettledForCompletion"];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    match export {
        "isSessionTurnSettledForCompletion" => Some(is_session_turn_settled_for_completion(&super::arg(args, 0)).map(Value::Bool)),
        _ => None,
    }
}

fn is_session_turn_settled_for_completion(input: &Value) -> Js<bool> {
    let destructured = "{ sessionID, state, completedMessageId }";
    let session_id = get(input, "sessionID", destructured)?;
    let state = get(input, "state", destructured)?;
    let completed_message_id = get(input, "completedMessageId", destructured)?;
    let status = at(&state, "session_status", &session_id, "state.session_status[sessionID]")?;
    if !get_opt(&status, "type").is_str("idle") && !plant::on("plan-idle-settlement-status-ignored") {
        return Ok(false);
    }
    if has_entries(&at(&state, "permission", &session_id, "state.permission[sessionID]")?)? && !plant::on("plan-idle-settlement-permissions-ignored") {
        return Ok(false);
    }
    if has_entries(&at(&state, "question", &session_id, "state.question[sessionID]")?)? && !plant::on("plan-idle-settlement-questions-ignored") {
        return Ok(false);
    }
    let raw_messages = at(&state, "message", &session_id, "state.message[sessionID]")?;
    if is_empty_list(&raw_messages)? {
        return Ok(false);
    }
    let messages = if plant::on("plan-idle-settlement-revert-ignored") {
        raw_messages
    } else {
        visible_messages(&state, &session_id, &raw_messages)?
    };
    let last = if plant::on("plan-idle-settlement-first-message") {
        0.0
    } else {
        length(&messages, "messages.length")? - 1.0
    };
    let trailing = index(&messages, last, "messages[messages.length - 1]")?;
    if !truthy(&trailing)
        || (!strict_equals(&get(&trailing, "id", "trailingMessage.id")?, &completed_message_id) && !plant::on("plan-idle-settlement-trailing-id-unchecked"))
        || !get(&trailing, "role", "trailingMessage.role")?.is_str("assistant")
    {
        return Ok(false);
    }
    if truthy(&get(&trailing, "error", "trailingMessage.error")?) && !plant::on("plan-idle-settlement-error-settles") {
        return Ok(false);
    }
    let parts = at(&state, "part", &completed_message_id, "state.part[completedMessageId]")?;
    if !is_final_assistant_summary_message(&trailing, &parts)? && !plant::on("plan-idle-settlement-summary-unchecked") {
        return Ok(false);
    }
    Ok(true)
}
