//! `packages/ui/src/lib/messages/planRevisions.ts` (family `plan-revisions`, package C11; inlined by
//! `plan-proposed-detection`): logical plan revisions over ordered turns. actionablePlan (with its caches, one per
//! unit) and `lib/messages/synthetic.ts` inlined.

use crate::ctx::Ctx;
use crate::js::string::trim;
use crate::js::{Js, Kind, Obj, Props, Value, get, get_opt, iterate, s, strict_equals, truthy};
use crate::plant;

use super::actionable_plan::{Intent, PlanCards, has_plan_implementation_request_part, is_managed_plan_maintenance_message, resolve_plan_turn_intent};
use super::message_order::present_items;
use super::turn_state::includes;
use super::{Instance, arg};

pub const EXPORTS: &[&str] = &["isContinuationTurnUserMessage", "projectPlanRevisions"];

const TERMINAL_FINISHES: [&str; 6] = ["stop", "end_turn", "complete", "completed", "tool-calls", "tool_calls"];

/// planRevisions' own `getPartText(part)`: the string `text`, else the string `content`, else `""`.
fn part_text(part: &Value) -> Js<Vec<u16>> {
    if let Value::String(text) = get(part, "text", "part.text")? {
        return Ok(text.to_vec());
    }
    Ok(match get(part, "content", "part.content")? {
        Value::String(text) => text.to_vec(),
        _ => Vec::new(),
    })
}

/// `hasCompactionSignal(parts)`.
fn has_compaction_signal(parts: &Value) -> Js<bool> {
    for part in present_items(parts, "parts.some")? {
        if !truthy(&part) {
            continue;
        }
        let kind = get(&part, "type", "part.type")?;
        if kind.is_str("compaction") {
            return Ok(true);
        }
        if kind.is_str("text") && trim(&part_text(&part)?).iter().copied().eq("/compact".encode_utf16()) && !plant::on("plan-revisions-compact-command-ignored")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `isFullySyntheticMessage([...parts])` (`lib/messages/synthetic.ts`): the spread gives holes as `undefined`.
fn is_fully_synthetic_message(parts: &Value) -> Js<bool> {
    let items = iterate(parts, "[...parts]")?;
    if items.is_empty() {
        return Ok(false);
    }
    Ok(items.iter().all(|part| crate::js::is_object(part) && truthy(&get_opt(part, "synthetic"))))
}

/// `isContinuationTurnUserMessage(parts, isRecordedPlanMode)`.
pub(crate) fn is_continuation_turn_user_message(parts: &Value, is_recorded_plan_mode: &Value) -> Js<bool> {
    if is_managed_plan_maintenance_message(parts)? {
        return Ok(false);
    }
    if truthy(is_recorded_plan_mode) && !plant::on("plan-revisions-recorded-continuation") {
        return Ok(false);
    }
    if has_plan_implementation_request_part(parts)? {
        return Ok(false);
    }
    if has_compaction_signal(parts)? {
        return Ok(true);
    }
    is_fully_synthetic_message(parts)
}

/// `TurnGroup`.
struct Group {
    root: Value,
    members: Vec<Value>,
}

/// `groupTurnsIntoRevisions(turns, sourceIdentity)`.
fn group_turns_into_revisions(turns: &Value, source_identity: &Value) -> Js<Vec<Group>> {
    let mut groups: Vec<Group> = Vec::new();
    for turn in iterate(turns, "for (const turn of turns)")? {
        let verified = match groups.last() {
            None => false,
            Some(open) => {
                let user_parts = get(&turn, "userParts", "turn.userParts")?;
                !has_plan_implementation_request_part(&user_parts)?
                    && !is_managed_plan_maintenance_message(&user_parts)?
                    && matches!(get_opt(source_identity, "successful"), Value::Bool(true))
                    && matches!(get(source_identity, "settled", "sourceIdentity.settled")?, Value::Bool(true))
                    && strict_equals(
                        &get(&open.root, "userMessageId", "openGroup.root.userMessageId")?,
                        &get(source_identity, "rootUserMessageID", "sourceIdentity.rootUserMessageID")?,
                    )
                    && includes(
                        &get(source_identity, "memberUserMessageIDs", "sourceIdentity.memberUserMessageIDs")?,
                        &get(&turn, "userMessageId", "turn.userMessageId")?,
                        "sourceIdentity.memberUserMessageIDs.includes",
                    )?
                    && {
                        let mut every = true;
                        for assistant in present_items(&get(&turn, "assistants", "turn.assistants")?, "turn.assistants.every")? {
                            let member = includes(
                                &get(source_identity, "memberAssistantMessageIDs", "sourceIdentity.memberAssistantMessageIDs")?,
                                &get(&assistant, "id", "assistant.id")?,
                                "sourceIdentity.memberAssistantMessageIDs.includes",
                            )?;
                            if !member
                                || !strict_equals(
                                    &get(&assistant, "parentMessageId", "assistant.parentMessageId")?,
                                    &get(&turn, "userMessageId", "turn.userMessageId")?,
                                )
                            {
                                every = false;
                                break;
                            }
                        }
                        every
                    }
            }
        };
        if verified && !plant::on("plan-revisions-successor-not-folded") {
            groups.last_mut().expect("an open group").members.push(turn);
            continue;
        }
        groups.push(Group {
            root: turn.clone(),
            members: vec![turn],
        });
    }
    Ok(groups)
}

/// A projected `PlanRevision`: its members as the module builds them, read back by the detectors.
pub(crate) struct Revision {
    pub root_turn_id: Value,
    pub root_user_message_id: Value,
    pub member_turn_ids: Vec<Value>,
    pub intent: Intent,
    pub source_turn_id: Value,
    pub source_message_id: Value,
    pub source_parent_message_id: Value,
    pub source_completed_at: Value,
    pub plan_text: Value,
    pub is_settled: bool,
    pub has_terminal_error: bool,
    pub message_roles: Vec<(Value, Value)>,
    pub turn_ids_after_source: Vec<Value>,
}

impl Revision {
    pub(crate) fn value(&self) -> Value {
        let members = vec![
            (s("rootTurnId"), self.root_turn_id.clone()),
            (s("rootUserMessageId"), self.root_user_message_id.clone()),
            (s("memberTurnIds"), Value::Object(Obj::array(self.member_turn_ids.clone()))),
            (s("intent"), Value::str(self.intent.name())),
            (s("isPlanModeRevision"), Value::Bool(self.intent == Intent::Plan)),
            (s("sourceTurnId"), self.source_turn_id.clone()),
            (s("sourceMessageId"), self.source_message_id.clone()),
            (s("sourceParentMessageId"), self.source_parent_message_id.clone()),
            (s("sourceCompletedAt"), self.source_completed_at.clone()),
            (s("planText"), self.plan_text.clone()),
            (s("isSettled"), Value::Bool(self.is_settled)),
            (s("hasTerminalError"), Value::Bool(self.has_terminal_error)),
            (
                s("messageRoles"),
                Value::Object(Obj::new(Kind::Map(self.message_roles.clone()), Props::default())),
            ),
            (s("turnIdsAfterSource"), Value::Object(Obj::array(self.turn_ids_after_source.clone()))),
        ];
        Value::Object(Obj::object_from(members))
    }
}

/// `sourceIdentity?.memberAssistantMessageIDs.includes(id) && id !== sourceIdentity.currentSourceMessageID`.
fn verified_prefix(source_identity: &Value, id: &Value) -> Js<bool> {
    if source_identity.is_nullish() {
        return Ok(false);
    }
    let members = get(source_identity, "memberAssistantMessageIDs", "sourceIdentity.memberAssistantMessageIDs")?;
    Ok(includes(&members, id, "sourceIdentity?.memberAssistantMessageIDs.includes")?
        && !strict_equals(id, &get(source_identity, "currentSourceMessageID", "sourceIdentity.currentSourceMessageID")?))
}

/// `map.set(key, value)` on a Map kept as its entries.
fn map_set(entries: &mut Vec<(Value, Value)>, key: Value, value: Value) {
    match entries.iter_mut().find(|(known, _)| crate::js::same_value_zero(known, &key)) {
        Some(entry) => entry.1 = value,
        None => entries.push((key, value)),
    }
}

/// `projectGroup(group, sourceIdentity, canonicalContent)`.
fn project_group(cards: &mut PlanCards, group: &Group, source_identity: &Value, canonical_content: &Value) -> Js<Option<Revision>> {
    let root = &group.root;
    let intent = resolve_plan_turn_intent(
        &get(root, "userInfo", "root.userInfo")?,
        &get(root, "userParts", "root.userParts")?,
        &get(root, "isRecordedPlanMode", "root.isRecordedPlanMode")?,
    )?;
    if intent == Intent::Implement || (intent == Intent::Maintenance && !plant::on("plan-revisions-maintenance-revision")) {
        return Ok(None);
    }
    let is_plan_mode_revision = intent == Intent::Plan;
    let mut source_turn_id = Value::Null;
    let mut source: Option<Value> = None;
    let mut plan_text = Value::Null;
    let mut is_settled = true;
    let mut has_terminal_error = false;
    for member in &group.members {
        for assistant in iterate(&get(member, "assistants", "member.assistants")?, "for (const assistant of member.assistants)")? {
            let id = get(&assistant, "id", "assistant.id")?;
            let prefix = verified_prefix(source_identity, &id)?;
            if !prefix {
                let has_error = matches!(get(&assistant, "hasError", "assistant.hasError")?, Value::Bool(true));
                let finish = get(&assistant, "finish", "assistant.finish")?;
                let unfinished = !matches!(finish, Value::Undefined)
                    && !TERMINAL_FINISHES
                        .iter()
                        .any(|name| finish.is_str(name) && !(plant::on("plan-revisions-tool-calls-terminal") && name.starts_with("tool")));
                if has_error || unfinished {
                    has_terminal_error = true;
                }
            }
            let parts = get(&assistant, "parts", "assistant.parts")?;
            for part in present_items(&parts, "assistant.parts.some")? {
                if get(&part, "type", "part.type")?.is_str("tool") {
                    let status = get(&get(&part, "state", "part.state")?, "status", "part.state.status")?;
                    if !status.is_str("completed") && !status.is_str("error") {
                        is_settled = false;
                        break;
                    }
                }
            }
            if matches!(get(&assistant, "completedAt", "assistant.completedAt")?, Value::Null) && !plant::on("plan-revisions-incomplete-settled") {
                is_settled = false;
            }
            let options = Value::Object(Obj::object_from(vec![(s("isPlanModeSource"), Value::Bool(is_plan_mode_revision))]));
            let split = cards.resolve_message_plan_card(&parts, &options)?;
            if split.is_nullish() {
                continue;
            }
            let text = match get(&split, "planText", "split.planText")? {
                Value::String(text) => text,
                _ => s(""),
            };
            if !trim(&text).is_empty() && !(plant::on("plan-revisions-first-source") && source.is_some()) {
                source_turn_id = get(member, "turnId", "member.turnId")?;
                source = Some(assistant.clone());
                plan_text = get(&split, "planText", "split.planText")?;
            }
        }
    }
    if source.is_none() && !is_plan_mode_revision {
        return Ok(None);
    }
    let mut message_roles: Vec<(Value, Value)> = Vec::new();
    let mut turn_ids_after_source = Vec::new();
    if let Some(source) = &source {
        let source_id = get(source, "id", "source.id")?;
        let mut seen_source = false;
        let mut seen_source_turn = false;
        for member in &group.members {
            if seen_source_turn {
                turn_ids_after_source.push(get(member, "turnId", "member.turnId")?);
            }
            for assistant in iterate(&get(member, "assistants", "member.assistants")?, "for (const assistant of member.assistants)")? {
                let id = get(&assistant, "id", "assistant.id")?;
                if strict_equals(&id, &source_id) {
                    map_set(&mut message_roles, id, Value::str("source"));
                    seen_source = true;
                    continue;
                }
                let role = if seen_source && !plant::on("plan-revisions-roles-all-before") {
                    "after-source"
                } else {
                    "before-source"
                };
                map_set(&mut message_roles, id, Value::str(role));
            }
            if strict_equals(&get(member, "turnId", "member.turnId")?, &source_turn_id) {
                seen_source_turn = true;
            }
        }
    }
    let source_member = |key: &str| -> Js {
        let value = match &source {
            Some(source) => get(source, key, "source")?,
            None => Value::Undefined,
        };
        Ok(if value.is_nullish() { Value::Null } else { value })
    };
    let source_id = match &source {
        Some(source) => get(source, "id", "source?.id")?,
        None => Value::Undefined,
    };
    let canonical = !source_identity.is_nullish() && strict_equals(&get(source_identity, "sourceMessageID", "sourceIdentity.sourceMessageID")?, &source_id)
        || source_identity.is_nullish() && matches!(source_id, Value::Undefined);
    let plan_text = if canonical && truthy(canonical_content) && !plant::on("plan-revisions-canonical-ignored") {
        canonical_content.clone()
    } else {
        plan_text
    };
    let mut member_turn_ids = Vec::new();
    for member in &group.members {
        member_turn_ids.push(get(member, "turnId", "member.turnId")?);
    }
    Ok(Some(Revision {
        root_turn_id: get(root, "turnId", "root.turnId")?,
        root_user_message_id: get(root, "userMessageId", "root.userMessageId")?,
        member_turn_ids,
        intent,
        source_turn_id,
        source_message_id: source_member("id")?,
        source_parent_message_id: source_member("parentMessageId")?,
        source_completed_at: source_member("completedAt")?,
        plan_text,
        is_settled,
        has_terminal_error,
        message_roles,
        turn_ids_after_source,
    }))
}

/// `projectPlanRevisions(turns, sourceIdentity, canonicalContent)`.
pub(crate) fn project_plan_revisions(cards: &mut PlanCards, turns: &Value, source_identity: &Value, canonical_content: &Value) -> Js<Vec<Revision>> {
    let mut revisions = Vec::new();
    for group in group_turns_into_revisions(turns, source_identity)? {
        if let Some(revision) = project_group(cards, &group, source_identity, canonical_content)? {
            revisions.push(revision);
        }
    }
    Ok(revisions)
}

/// The family's unit: the module and actionablePlan's caches.
#[derive(Default)]
pub struct PlanRevisions {
    cards: PlanCards,
}

impl Instance for PlanRevisions {
    fn call(&mut self, _ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        Some(match export {
            "isContinuationTurnUserMessage" => is_continuation_turn_user_message(&arg(args, 0), &arg(args, 1)).map(Value::Bool),
            "projectPlanRevisions" => project_plan_revisions(&mut self.cards, &arg(args, 0), &arg(args, 1), &arg(args, 2))
                .map(|revisions| Value::Object(Obj::array(revisions.iter().map(Revision::value).collect()))),
            _ => return None,
        })
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn Instance> {
    Box::new(PlanRevisions::default())
}
