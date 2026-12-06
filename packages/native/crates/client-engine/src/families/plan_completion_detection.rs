//! `packages/ui/src/sync/plan-completion-detection.ts` (family `plan-completion-detection`, package C11): the
//! completion of an implemented plan, from the plan indicator's entry or from the persisted implemented requests.
//! actionablePlan (its caches one per unit), revert-transactions, session-working and todo-completion inlined; the
//! caller's plan-mode record is an injected port (called optionally).

use crate::ctx::Ctx;
use crate::js::{Js, Obj, Value, get, get_opt, s, strict_equals, truthy};
use crate::plant;

use super::actionable_plan::{PlanCards, get_plan_block_id, get_plan_implementation_key, is_plan_mode_user_message};
use super::plan_implementation_detection::{has_presented_plan_card, parts_of};
use super::session_working::is_final_assistant_summary_message;
use super::turn_state::{at, find_originating_user_message, has_key, is_empty_list, items, may_auto_continue_open_todos, size, user_after, visible_messages};
use super::{Injected, Instance, arg};

pub const EXPORTS: &[&str] = &["detectPlanCompletedCandidate"];

pub const INJECTED: &[Injected] = &[Injected {
    entry: "detectPlanCompletedCandidate",
    member: None,
    arg: 0,
    key: Some("isRecordedPlanModeUserMessage"),
    name: "isRecordedPlanModeUserMessage",
    only_function: false,
    collections: false,
}];

/// `findCompletedAssistantAfter(state, messages, startIndex)`.
fn find_completed_assistant_after(state: &Value, messages: &Value, list: &[Value], start_index: usize) -> Js<Option<Value>> {
    for index in ((start_index + 1)..list.len()).rev() {
        let message = &list[index];
        if !get(message, "role", "message.role")?.is_str("assistant") {
            continue;
        }
        let parts = at(state, "part", &get(message, "id", "message.id")?, "state.part[message.id]")?;
        if !is_final_assistant_summary_message(message, &parts)? && !plant::on("plan-completion-detection-summary-unchecked") {
            continue;
        }
        if user_after(messages, index)? && !plant::on("plan-completion-detection-later-user-ignored") {
            return Ok(None);
        }
        return Ok(Some(message.clone()));
    }
    Ok(None)
}

/// `messages.findIndex((message) => message.id === id && message.role === "user")` (holes visited as `undefined`).
fn find_user_index(list: &[Value], id: &Value) -> Js<Option<usize>> {
    for (index, message) in list.iter().enumerate() {
        if strict_equals(&get(message, "id", "message.id")?, id) && get(message, "role", "message.role")?.is_str("user") {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

/// `findImplementationUserIndex(messages, assistantIndex, planEntry, sourceMessageId)`.
fn find_implementation_user_index(list: &[Value], assistant_index: usize, plan_entry: &Value, source_message_id: &Value) -> Js<Option<usize>> {
    if strict_equals(&get_opt(plan_entry, "sourceMessageId"), source_message_id) {
        let implementation_message_id = get(plan_entry, "implementationMessageId", "planEntry.implementationMessageId")?;
        if truthy(&implementation_message_id)
            && let Some(known) = find_user_index(list, &implementation_message_id)?
            && known > assistant_index
        {
            return Ok(Some(known));
        }
    }
    for (index, message) in list.iter().enumerate().skip(assistant_index + 1) {
        if get(message, "role", "messages[index].role")?.is_str("user") {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

struct Input {
    session_id: Value,
    state: Value,
    plan_entry: Value,
    is_recorded: Value,
    implemented: Value,
}

fn candidate(session_id: &Value, source: Value, implementation: Value, completed: Value) -> Value {
    Value::Object(Obj::object_from(vec![
        (s("sessionID"), session_id.clone()),
        (s("sourceMessageId"), source),
        (s("implementationMessageId"), implementation),
        (s("completedMessageId"), completed),
    ]))
}

/// `detectPersistedPlanCompletedCandidate(...)`.
fn detect_persisted(ctx: &mut Ctx<'_>, cards: &mut PlanCards, input: &Input, messages: &Value, list: &[Value]) -> Js {
    let state = &input.state;
    for assistant_index in (0..list.len()).rev() {
        let assistant = &list[assistant_index];
        if !get(assistant, "role", "assistantMessage.role")?.is_str("assistant") {
            continue;
        }
        let assistant_id = get(assistant, "id", "assistantMessage.id")?;
        if !is_final_assistant_summary_message(assistant, &at(state, "part", &assistant_id, "state.part[assistantMessage.id]")?)? {
            continue;
        }
        if !has_presented_plan_card(cards, &parts_of(state, &assistant_id)?)? && !plant::on("plan-completion-detection-card-unchecked") {
            continue;
        }
        let Some(user) = find_originating_user_message(list, assistant_index)? else {
            continue;
        };
        let user_id = get(&user, "id", "userMessage.id")?;
        // `isRecordedPlanModeUserMessage?.(userMessage.id) ?? false`.
        let recorded = if input.is_recorded.is_nullish() {
            Value::Bool(false)
        } else {
            let answer = ctx.call(&input.is_recorded, std::slice::from_ref(&user_id), "isRecordedPlanModeUserMessage")?;
            if answer.is_nullish() { Value::Bool(false) } else { answer }
        };
        if !is_plan_mode_user_message(&user, &parts_of(state, &user_id)?, &recorded)? && !plant::on("plan-completion-detection-plan-mode-unchecked") {
            continue;
        }
        let block_id = Value::String(get_plan_block_id(&assistant_id, &Value::Number(0.0))?);
        let key = Value::String(get_plan_implementation_key(&input.session_id, &block_id)?);
        if !has_key(&input.implemented, &key, "implementedPlanRequests.has")? && !plant::on("plan-completion-detection-implemented-unchecked") {
            continue;
        }
        let Some(implementation_index) = find_implementation_user_index(list, assistant_index, &input.plan_entry, &assistant_id)? else {
            return Ok(Value::Null);
        };
        let Some(completed) = find_completed_assistant_after(state, messages, list, implementation_index)? else {
            return Ok(Value::Null);
        };
        let todos = at(state, "todo", &input.session_id, "state.todo[sessionID]")?;
        if may_auto_continue_open_todos(&completed, &todos)? {
            return Ok(Value::Null);
        }
        return Ok(candidate(
            &input.session_id,
            assistant_id,
            get(&list[implementation_index], "id", "messages[implementationIndex].id")?,
            get(&completed, "id", "completedMessage.id")?,
        ));
    }
    Ok(Value::Null)
}

/// `detectPlanCompletedCandidate({ sessionID, state, planEntry, isRecordedPlanModeUserMessage, implementedPlanRequests })`.
fn detect(ctx: &mut Ctx<'_>, cards: &mut PlanCards, input: &Value) -> Js {
    let destructured = "{ sessionID, state, planEntry, isRecordedPlanModeUserMessage, implementedPlanRequests }";
    let input = Input {
        session_id: get(input, "sessionID", destructured)?,
        state: get(input, "state", destructured)?,
        plan_entry: get(input, "planEntry", destructured)?,
        is_recorded: get(input, "isRecordedPlanModeUserMessage", destructured)?,
        implemented: get(input, "implementedPlanRequests", destructured)?,
    };
    let state = &input.state;
    let raw_messages = at(state, "message", &input.session_id, "state.message[sessionID]")?;
    if is_empty_list(&raw_messages)? {
        return Ok(Value::Null);
    }
    let messages = visible_messages(state, &input.session_id, &raw_messages)?;
    let list = items(&messages, "messages.findIndex")?;
    let plan_entry = &input.plan_entry;
    if get_opt(plan_entry, "state").is_str("implementing")
        && truthy(&get(plan_entry, "sourceMessageId", "planEntry.sourceMessageId")?)
        && truthy(&get(plan_entry, "implementationMessageId", "planEntry.implementationMessageId")?)
    {
        let implementation_message_id = get(plan_entry, "implementationMessageId", "planEntry.implementationMessageId")?;
        let Some(implementation_index) = find_user_index(&list, &implementation_message_id)? else {
            return Ok(Value::Null);
        };
        let start = if plant::on("plan-completion-detection-search-from-start") {
            0
        } else {
            implementation_index
        };
        let Some(completed) = find_completed_assistant_after(state, &messages, &list, start)? else {
            return Ok(Value::Null);
        };
        let todos = at(state, "todo", &input.session_id, "state.todo[sessionID]")?;
        if may_auto_continue_open_todos(&completed, &todos)? && !plant::on("plan-completion-detection-open-todos-ignored") {
            return Ok(Value::Null);
        }
        return Ok(candidate(
            &input.session_id,
            get(plan_entry, "sourceMessageId", "planEntry.sourceMessageId")?,
            implementation_message_id,
            get(&completed, "id", "completedMessage.id")?,
        ));
    }
    if !truthy(&input.implemented) || strict_equals(&size(&input.implemented, "implementedPlanRequests.size")?, &Value::Number(0.0)) {
        return Ok(Value::Null);
    }
    if plant::on("plan-completion-detection-persisted-ignored") {
        return Ok(Value::Null);
    }
    detect_persisted(ctx, cards, &input, &messages, &list)
}

/// The family's unit: the module and actionablePlan's caches.
#[derive(Default)]
pub struct PlanCompletionDetection {
    cards: PlanCards,
}

impl Instance for PlanCompletionDetection {
    fn call(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        match export {
            "detectPlanCompletedCandidate" => Some(detect(ctx, &mut self.cards, &arg(args, 0))),
            _ => None,
        }
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn Instance> {
    Box::new(PlanCompletionDetection::default())
}
