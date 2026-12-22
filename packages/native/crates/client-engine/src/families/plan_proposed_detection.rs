//! `packages/ui/src/sync/plan-proposed-detection.ts` (family `plan-proposed-detection`, package C11): the plan a
//! settled session proposes, selected from its last plan revision (or the plan prefix of a failed turn that a native
//! continuation finished). actionablePlan (its caches one per unit), planRevisions, synthetic and revert-transactions
//! inlined; the caller's plan-mode record (`isRecordedPlanModeUserMessage`) is an injected port, called once per user
//! message as the turn inputs are built.

use crate::ctx::Ctx;
use crate::js::string::{to_lower_case, trim};
use crate::js::{Js, JsMap, Obj, Value, get, get_opt, iterate, s, strict_equals, truthy};
use crate::plant;

use super::actionable_plan::{Intent, PlanCards, get_plan_block_id, get_plan_implementation_key, resolve_plan_turn_intent};
use super::message_order::present_items;
use super::plan_implementation_detection::parts_of;
use super::plan_revisions::project_plan_revisions;
use super::turn_state::{at, has_entries, has_key, index, is_empty_list, length, visible_messages};
use super::{Injected, Instance, arg};

pub const EXPORTS: &[&str] = &["detectPlanProposedCandidate"];

pub const INJECTED: &[Injected] = &[Injected {
    entry: "detectPlanProposedCandidate",
    member: None,
    arg: 0,
    key: Some("isRecordedPlanModeUserMessage"),
    name: "isRecordedPlanModeUserMessage",
    only_function: false,
    collections: false,
}];

fn eq(text: &[u16], literal: &str) -> bool {
    text.iter().copied().eq(literal.encode_utf16())
}

/// The module's own `isAssistantTurnComplete(message)` (no role check; any positive completion time).
fn is_assistant_turn_complete(message: &Value) -> Js<bool> {
    if matches!(get(message, "streaming", "candidate.streaming")?, Value::Bool(true)) {
        return Ok(false);
    }
    if let Value::String(status) = get(message, "status", "candidate.status")? {
        let status = to_lower_case(trim(&status));
        if eq(&status, "running") || eq(&status, "pending") || eq(&status, "streaming") {
            return Ok(false);
        }
        if eq(&status, "complete") || eq(&status, "completed") || eq(&status, "done") {
            return Ok(true);
        }
    }
    let completed = get_opt(&get(message, "time", "message.time")?, "completed");
    Ok(matches!(completed, Value::Number(number) if number > 0.0))
}

/// `getAssistantCompletedAt(message)`.
fn get_assistant_completed_at(message: &Value) -> Js {
    if !is_assistant_turn_complete(message)? && !plant::on("plan-proposed-detection-incomplete-completed") {
        return Ok(Value::Null);
    }
    let completed = get_opt(&get(message, "time", "message.time")?, "completed");
    Ok(match completed {
        Value::Number(number) if number > 0.0 => Value::Number(number),
        _ => Value::Number(1.0),
    })
}

/// `hasRunningToolPart(parts)`.
fn has_running_tool_part(parts: &Value) -> Js<bool> {
    for part in iterate(parts, "for (const part of parts)")? {
        if !get(&part, "type", "part.type")?.is_str("tool") {
            continue;
        }
        let status = get_opt(&get(&part, "state", "part.state")?, "status");
        if status.is_str("pending") || (status.is_str("running") && !plant::on("plan-proposed-detection-running-tool-ignored")) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `buildRevisionTurnInputs(messages, state, isRecordedPlanModeUserMessage)`: the turn inputs as the module's objects.
fn build_revision_turn_inputs(ctx: &mut Ctx<'_>, messages: &Value, state: &Value, is_recorded: &Value) -> Js<Vec<Value>> {
    let mut inputs: Vec<Value> = Vec::new();
    let mut by_user_message_id = JsMap::default();
    for message in iterate(messages, "for (const message of messages)")? {
        let role = get(&message, "role", "message.role")?;
        if role.is_str("user") {
            let id = get(&message, "id", "message.id")?;
            let user_parts = parts_of(state, &id)?;
            let recorded = ctx.call(is_recorded, std::slice::from_ref(&id), "isRecordedPlanModeUserMessage")?;
            let input = Value::Object(Obj::object_from(vec![
                (s("turnId"), id.clone()),
                (s("userMessageId"), id.clone()),
                (s("userInfo"), message.clone()),
                (s("userParts"), user_parts),
                (s("isRecordedPlanMode"), recorded),
                (s("assistants"), Value::Object(Obj::array(Vec::new()))),
            ]));
            inputs.push(input.clone());
            by_user_message_id.set(id, input);
            continue;
        }
        if !role.is_str("assistant") {
            continue;
        }
        let parent_id = get(&message, "parentID", "message.parentID")?;
        let by_parent = match &parent_id {
            Value::String(_) if !plant::on("plan-proposed-detection-parent-ignored") => by_user_message_id.get(&parent_id).cloned(),
            _ => None,
        };
        let Some(target) = by_parent.or_else(|| inputs.last().cloned()) else {
            continue;
        };
        let parent_message_id = match &parent_id {
            Value::String(text) if !trim(text).is_empty() => parent_id.clone(),
            _ => Value::Null,
        };
        let id = get(&message, "id", "message.id")?;
        let completed_at = get_assistant_completed_at(&message)?;
        let has_error = !get(&message, "error", "message.error")?.is_nullish();
        let finish = get(&message, "finish", "message.finish")?;
        let parts = parts_of(state, &id)?;
        let assistant = Value::Object(Obj::object_from(vec![
            (s("id"), id),
            (s("parentMessageId"), parent_message_id),
            (s("completedAt"), completed_at),
            (s("hasError"), Value::Bool(has_error)),
            (s("finish"), finish),
            (s("parts"), parts),
        ]));
        let assistants = get(&target, "assistants", "targetTurn.assistants")?;
        if let Some(list) = assistants.as_object()
            && let crate::js::Kind::Array { elements, .. } = &mut list.borrow_mut().kind
        {
            elements.push(assistant);
        }
    }
    Ok(inputs)
}

/// The members of a turn input the module reads.
fn user_parts(turn: &Value) -> Js {
    get(turn, "userParts", "turn.userParts")
}

fn assistants(turn: &Value) -> Js<Vec<Value>> {
    present_items(&get(turn, "assistants", "turn.assistants")?, "turn.assistants")
}

/// `part.type === 'text' && part.synthetic === true`.
fn is_synthetic_text(part: &Value) -> Js<bool> {
    Ok(get(part, "type", "part.type")?.is_str("text") && matches!(get(part, "synthetic", "part.synthetic")?, Value::Bool(true)))
}

fn all_synthetic_text(parts: &Value) -> Js<bool> {
    for part in present_items(parts, "turn.userParts.every")? {
        if !is_synthetic_text(&part)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn options(is_plan_mode_source: bool) -> Value {
    Value::Object(Obj::object_from(vec![(s("isPlanModeSource"), Value::Bool(is_plan_mode_source))]))
}

fn implementation_key(session_id: &Value, source_message_id: &Value) -> Js {
    let block_id = Value::String(get_plan_block_id(source_message_id, &Value::Number(0.0))?);
    Ok(Value::String(get_plan_implementation_key(session_id, &block_id)?))
}

fn candidate(session_id: &Value, source: Value, originating: Value, key: Value, markdown: Value) -> Value {
    Value::Object(Obj::object_from(vec![
        (s("sessionID"), session_id.clone()),
        (s("sourceMessageId"), source),
        (s("originatingUserMessageId"), originating),
        (s("implementationKey"), key),
        (s("markdown"), markdown),
    ]))
}

/// The failed-prefix branch: a settled native tail whose last human turn's plan lives in an errored assistant.
fn failed_prefix(cards: &mut PlanCards, session_id: &Value, turns: &[Value]) -> Js<Option<Value>> {
    let mut last_human_index: Option<usize> = None;
    for (index, turn) in turns.iter().enumerate() {
        let mut human = false;
        for part in present_items(&user_parts(turn)?, "turn.userParts.some")? {
            if !is_synthetic_text(&part)? {
                human = true;
                break;
            }
        }
        if human {
            last_human_index = Some(index);
        }
    }
    let Some(last_human_index) = last_human_index else { return Ok(None) };
    if last_human_index + 1 >= turns.len() || plant::on("plan-proposed-detection-prefix-branch-off") {
        return Ok(None);
    }
    let root = &turns[last_human_index];
    let following = &turns[last_human_index + 1..];
    let mut descendants: Vec<Value> = Vec::new();
    for turn in &turns[last_human_index..] {
        descendants.extend(assistants(turn)?);
    }
    let terminal = descendants.last().cloned();
    let root_intent = resolve_plan_turn_intent(
        &get(root, "userInfo", "root.userInfo")?,
        &user_parts(root)?,
        &get(root, "isRecordedPlanMode", "root.isRecordedPlanMode")?,
    )?;
    if root_intent == Intent::Implement || root_intent == Intent::Maintenance {
        return Ok(None);
    }
    for turn in following {
        let parts = user_parts(turn)?;
        let nonempty = crate::js::to_number(&get(&parts, "length", "turn.userParts.length")?) > 0.0;
        if !nonempty
            || !all_synthetic_text(&parts)?
            || resolve_plan_turn_intent(&get(turn, "userInfo", "turn.userInfo")?, &parts, &Value::Bool(false))? != Intent::None
        {
            return Ok(None);
        }
    }
    for assistant in &descendants {
        if matches!(get(assistant, "completedAt", "assistant.completedAt")?, Value::Null)
            || has_running_tool_part(&get(assistant, "parts", "assistant.parts")?)?
        {
            return Ok(None);
        }
    }
    for turn in following {
        for assistant in assistants(turn)? {
            let source = cards.source(&get(&assistant, "parts", "assistant.parts")?, &Value::Undefined)?;
            if source.is_str("sentinel") {
                return Ok(None);
            }
        }
    }
    let Some(terminal) = terminal else { return Ok(None) };
    if !truthy(&terminal) || truthy(&get(&terminal, "hasError", "terminal.hasError")?) {
        return Ok(None);
    }
    let finish = get(&terminal, "finish", "terminal.finish")?;
    let finish = if finish.is_nullish() { Value::str("") } else { finish };
    if !["stop", "end_turn", "complete", "completed"].iter().any(|name| finish.is_str(name)) {
        return Ok(None);
    }
    let plan_mode = options(root_intent == Intent::Plan);
    let mut prefix = None;
    for assistant in assistants(root)?.into_iter().rev() {
        if truthy(&get(&assistant, "hasError", "assistant.hasError")?)
            && !cards
                .resolve_message_plan_card(&get(&assistant, "parts", "assistant.parts")?, &plan_mode)?
                .is_nullish()
        {
            prefix = Some(assistant);
            break;
        }
    }
    let Some(prefix) = prefix else { return Ok(None) };
    let split = cards.resolve_message_plan_card(&get(&prefix, "parts", "prefix.parts")?, &plan_mode)?;
    let markdown = get_opt(&split, "planText");
    let nonempty = match &markdown {
        Value::String(text) => !trim(text).is_empty(),
        Value::Undefined | Value::Null => false,
        _ => true,
    };
    if !nonempty {
        return Ok(None);
    }
    let prefix_id = get(&prefix, "id", "prefix.id")?;
    let key = implementation_key(session_id, &prefix_id)?;
    Ok(Some(candidate(
        session_id,
        prefix_id,
        get(root, "userMessageId", "root.userMessageId")?,
        key,
        markdown,
    )))
}

/// `detectPlanProposedCandidate({ sessionID, state, isRecordedPlanModeUserMessage, implementedPlanRequests, externallyHandedOffPlanRequests })`.
fn detect(ctx: &mut Ctx<'_>, cards: &mut PlanCards, input: &Value) -> Js {
    let destructured = "{ sessionID, state, isRecordedPlanModeUserMessage, implementedPlanRequests, externallyHandedOffPlanRequests }";
    let session_id = get(input, "sessionID", destructured)?;
    let state = get(input, "state", destructured)?;
    let is_recorded = get(input, "isRecordedPlanModeUserMessage", destructured)?;
    let implemented = get(input, "implementedPlanRequests", destructured)?;
    let handed_off = get(input, "externallyHandedOffPlanRequests", destructured)?;
    let status = get_opt(&at(&state, "session_status", &session_id, "state.session_status[sessionID]")?, "type");
    if (status.is_str("busy") || status.is_str("retry")) && !plant::on("plan-proposed-detection-busy-ignored") {
        return Ok(Value::Null);
    }
    let questions = at(&state, "question", &session_id, "state.question[sessionID]")?;
    if truthy(&questions) && has_entries(&questions)? {
        return Ok(Value::Null);
    }
    let permissions = at(&state, "permission", &session_id, "state.permission[sessionID]")?;
    if truthy(&permissions) && has_entries(&permissions)? {
        return Ok(Value::Null);
    }
    let raw_messages = at(&state, "message", &session_id, "state.message[sessionID]")?;
    if is_empty_list(&raw_messages)? {
        return Ok(Value::Null);
    }
    let messages = visible_messages(&state, &session_id, &raw_messages)?;
    let last_message = index(&messages, length(&messages, "messages.length")? - 1.0, "messages[messages.length - 1]")?;
    if !truthy(&last_message) || !get(&last_message, "role", "lastMessage.role")?.is_str("assistant") {
        return Ok(Value::Null);
    }
    if !is_assistant_turn_complete(&last_message)? {
        return Ok(Value::Null);
    }
    let turns = build_revision_turn_inputs(ctx, &messages, &state, &is_recorded)?;
    if turns.is_empty() {
        return Ok(Value::Null);
    }
    if let Some(found) = failed_prefix(cards, &session_id, &turns)? {
        return Ok(found);
    }
    let turn_list = Value::Object(Obj::array(turns.clone()));
    let revisions = project_plan_revisions(cards, &turn_list, &Value::Undefined, &Value::Undefined)?;
    let Some(revision) = revisions.last() else { return Ok(Value::Null) };
    let mut root = None;
    for turn in &turns {
        if strict_equals(&get(turn, "userMessageId", "turn.userMessageId")?, &revision.root_user_message_id) {
            root = Some(turn.clone());
            break;
        }
    }
    if let Some(root) = &root {
        let parts = user_parts(root)?;
        if truthy(&get(&parts, "length", "revisionRoot.userParts.length")?)
            && !truthy(&get(root, "isRecordedPlanMode", "revisionRoot.isRecordedPlanMode")?)
            && all_synthetic_text(&parts)?
            && !plant::on("plan-proposed-detection-synthetic-root-proposes")
        {
            return Ok(Value::Null);
        }
    }
    let plan_text = &revision.plan_text;
    if !truthy(&revision.source_message_id) || !truthy(plan_text) || matches!(plan_text, Value::String(text) if trim(text).is_empty()) {
        return Ok(Value::Null);
    }
    if !strict_equals(&revision.source_message_id, &get(&last_message, "id", "lastMessage.id")?) && !plant::on("plan-proposed-detection-tail-unchecked") {
        return Ok(Value::Null);
    }
    let last_turn_id = get_opt(&turns[turns.len() - 1], "turnId");
    if !truthy(&last_turn_id) || !revision.member_turn_ids.iter().any(|id| crate::js::same_value_zero(id, &last_turn_id)) {
        return Ok(Value::Null);
    }
    if (!revision.is_settled || revision.has_terminal_error) && !plant::on("plan-proposed-detection-unsettled-proposes") {
        return Ok(Value::Null);
    }
    for member_turn_id in &revision.member_turn_ids {
        let mut member = None;
        for turn in &turns {
            if strict_equals(&get(turn, "turnId", "turn.turnId")?, member_turn_id) {
                member = Some(turn.clone());
                break;
            }
        }
        let Some(member) = member else { continue };
        for assistant in iterate(
            &get(&member, "assistants", "memberTurn.assistants")?,
            "for (const assistant of memberTurn.assistants)",
        )? {
            if has_running_tool_part(&get(&assistant, "parts", "assistant.parts")?)? {
                return Ok(Value::Null);
            }
        }
    }
    let key = implementation_key(&session_id, &revision.source_message_id)?;
    if has_key(&implemented, &key, "implementedPlanRequests.has")? && !plant::on("plan-proposed-detection-implemented-proposes") {
        return Ok(Value::Null);
    }
    if !handed_off.is_nullish()
        && has_key(&handed_off, &key, "externallyHandedOffPlanRequests.has")?
        && !plant::on("plan-proposed-detection-handed-off-proposes")
    {
        return Ok(Value::Null);
    }
    Ok(candidate(
        &session_id,
        revision.source_message_id.clone(),
        revision.root_user_message_id.clone(),
        key,
        plan_text.clone(),
    ))
}

/// The family's unit: the module and actionablePlan's caches.
#[derive(Default)]
pub struct PlanProposedDetection {
    cards: PlanCards,
}

impl Instance for PlanProposedDetection {
    fn call(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        match export {
            "detectPlanProposedCandidate" => Some(detect(ctx, &mut self.cards, &arg(args, 0))),
            _ => None,
        }
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn Instance> {
    Box::new(PlanProposedDetection::default())
}
