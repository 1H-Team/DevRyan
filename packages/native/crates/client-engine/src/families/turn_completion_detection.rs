//! `packages/ui/src/sync/turn-completion-detection.ts` (family `turn-completion-detection`, package C11): the
//! completion of an ordinary turn. revert-transactions, session-working, compaction-summary and todo-completion
//! inlined; the caller's plan-mode record (`isRecordedPlanModeUserMessage`) is an injected port.

use crate::ctx::Ctx;
use crate::js::{Js, Obj, Value, get, get_opt, s, strict_equals, truthy};
use crate::plant;

use super::Injected;
use super::session_working::is_final_assistant_summary_message;
use super::turn_state::{
    at, find_originating_user_message, has_entries, is_compaction_summary_info, is_empty_list, items, may_auto_continue_open_todos, user_after,
    visible_messages,
};

pub const EXPORTS: &[&str] = &["detectTurnCompletedCandidate"];

pub const INJECTED: &[Injected] = &[Injected {
    entry: "detectTurnCompletedCandidate",
    member: None,
    arg: 0,
    key: Some("isRecordedPlanModeUserMessage"),
    name: "isRecordedPlanModeUserMessage",
    only_function: false,
    collections: false,
}];

pub fn call(ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    match export {
        "detectTurnCompletedCandidate" => Some(detect(ctx, &super::arg(args, 0))),
        _ => None,
    }
}

fn detect(ctx: &mut Ctx<'_>, input: &Value) -> Js {
    let destructured = "{ sessionID, state, isRecordedPlanModeUserMessage, planEntry }";
    let session_id = get(input, "sessionID", destructured)?;
    let state = get(input, "state", destructured)?;
    let is_recorded = get(input, "isRecordedPlanModeUserMessage", destructured)?;
    let plan_entry = get(input, "planEntry", destructured)?;
    if has_entries(&at(&state, "question", &session_id, "state.question[sessionID]")?)? && !plant::on("turn-completion-detection-questions-ignored") {
        return Ok(Value::Null);
    }
    let raw_messages = at(&state, "message", &session_id, "state.message[sessionID]")?;
    if is_empty_list(&raw_messages)? {
        return Ok(Value::Null);
    }
    let messages = visible_messages(&state, &session_id, &raw_messages)?;
    let list = items(&messages, "messages[assistantIndex]")?;
    for assistant_index in (0..list.len()).rev() {
        let assistant = &list[assistant_index];
        if !get(assistant, "role", "assistantMessage.role")?.is_str("assistant") {
            continue;
        }
        if is_compaction_summary_info(assistant) && !plant::on("turn-completion-detection-compaction-completes") {
            return Ok(Value::Null);
        }
        let parts = at(&state, "part", &get(assistant, "id", "assistantMessage.id")?, "state.part[assistantMessage.id]")?;
        if !is_final_assistant_summary_message(assistant, &parts)? {
            continue;
        }
        if user_after(&messages, assistant_index)? && !plant::on("turn-completion-detection-later-user-ignored") {
            return Ok(Value::Null);
        }
        if strict_equals(&get_opt(&plan_entry, "sourceMessageId"), &get(assistant, "id", "assistantMessage.id")?)
            && !plant::on("turn-completion-detection-plan-source-completes")
        {
            return Ok(Value::Null);
        }
        let todos = at(&state, "todo", &session_id, "state.todo[sessionID]")?;
        if may_auto_continue_open_todos(assistant, &todos)? && !plant::on("turn-completion-detection-open-todos-ignored") {
            return Ok(Value::Null);
        }
        let Some(user) = find_originating_user_message(&list, assistant_index)? else {
            return Ok(Value::Null);
        };
        let user_id = get(&user, "id", "userMessage.id")?;
        let parent = get(assistant, "parentID", "assistantMessage.parentID")?;
        if truthy(&parent)
            && !strict_equals(&get(assistant, "parentID", "assistantMessage.parentID")?, &user_id)
            && !plant::on("turn-completion-detection-parent-unchecked")
        {
            return Ok(Value::Null);
        }
        let recorded = ctx.call(&is_recorded, std::slice::from_ref(&user_id), "isRecordedPlanModeUserMessage")?;
        if truthy(&recorded) && !plant::on("turn-completion-detection-plan-mode-completes") {
            return Ok(Value::Null);
        }
        if strict_equals(&get_opt(&plan_entry, "implementationMessageId"), &user_id) && !plant::on("turn-completion-detection-implementation-completes") {
            return Ok(Value::Null);
        }
        let completed = get(assistant, "id", "assistantMessage.id")?;
        return Ok(Value::Object(Obj::object_from(vec![
            (s("sessionID"), session_id),
            (
                s("originatingUserMessageId"),
                if plant::on("turn-completion-detection-ids-swapped") {
                    completed.clone()
                } else {
                    user_id.clone()
                },
            ),
            (
                s("completedMessageId"),
                if plant::on("turn-completion-detection-ids-swapped") {
                    user_id
                } else {
                    completed
                },
            ),
        ])));
    }
    Ok(Value::Null)
}
