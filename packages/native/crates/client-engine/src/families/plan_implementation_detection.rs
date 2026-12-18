//! `packages/ui/src/sync/plan-implementation-detection.ts` (family `plan-implementation-detection`, package C11): the
//! latest Implement Plan request of a session whose source plan card is still there. actionablePlan (its caches one
//! per unit) and revert-transactions inlined.

use crate::ctx::Ctx;
use crate::js::string::trim;
use crate::js::{Js, JsMap, Obj, Value, error, get, iterate, s, strict_equals};
use crate::plant;

use super::actionable_plan::{PlanCards, get_plan_block_id, get_plan_implementation_key, parse_plan_implementation_request_part};
use super::turn_state::{at, is_empty_list, visible_messages};
use super::{Instance, arg};

pub const EXPORTS: &[&str] = &["detectPlanImplementationRequestCandidate"];

/// `state.part[id] ?? []`.
pub(crate) fn parts_of(state: &Value, id: &Value) -> Js {
    let parts = at(state, "part", id, "state.part[message.id]")?;
    Ok(if parts.is_nullish() { Value::Object(Obj::array(Vec::new())) } else { parts })
}

/// `Boolean(split && split.planText.trim().length > 0)` of `resolveMessagePlanCard(parts, { isPlanModeSource: true })`.
pub(crate) fn has_presented_plan_card(cards: &mut PlanCards, parts: &Value) -> Js<bool> {
    let options = Value::Object(Obj::object_from(vec![(s("isPlanModeSource"), Value::Bool(true))]));
    let split = cards.resolve_message_plan_card(parts, &options)?;
    if split.is_nullish() {
        return Ok(false);
    }
    match get(&split, "planText", "split.planText")? {
        Value::String(text) => Ok(!trim(&text).is_empty()),
        _ => Err(error("TypeError", "client-engine: split.planText.trim is not a function")),
    }
}

/// `hasMatchingPlanCard(state, message, planIndex)`.
fn has_matching_plan_card(cards: &mut PlanCards, state: &Value, message: &Value, plan_index: &Value) -> Js<bool> {
    if !get(message, "role", "message.role")?.is_str("assistant")
        || (!strict_equals(plan_index, &Value::Number(0.0)) && !plant::on("plan-implementation-detection-any-plan-index"))
    {
        return Ok(false);
    }
    if plant::on("plan-implementation-detection-card-unchecked") {
        return Ok(true);
    }
    has_presented_plan_card(cards, &parts_of(state, &get(message, "id", "message.id")?)?)
}

/// `detectPlanImplementationRequestCandidate({ sessionID, state })`.
fn detect(cards: &mut PlanCards, input: &Value) -> Js {
    let destructured = "{ sessionID, state }";
    let session_id = get(input, "sessionID", destructured)?;
    let state = get(input, "state", destructured)?;
    let raw_messages = at(&state, "message", &session_id, "state.message[sessionID]")?;
    if is_empty_list(&raw_messages)? {
        return Ok(Value::Null);
    }
    let messages = if plant::on("plan-implementation-detection-revert-ignored") {
        raw_messages
    } else {
        visible_messages(&state, &session_id, &raw_messages)?
    };
    // `new Map(messages.map((message, index) => [message.id, index]))`: a hole in the mapped list is no entry.
    let Some(list) = messages.as_object().filter(|object| object.is_array()) else {
        return Err(error("TypeError", "client-engine: messages.map of a value that is no array is not reproduced"));
    };
    let present = list.present_elements_indexed();
    let length = list.array_len().unwrap_or(0) as usize;
    let mut message_index_by_id = JsMap::default();
    let mut pairs = Vec::with_capacity(present.len());
    for (index, message) in &present {
        pairs.push((get(message, "id", "message.id")?, *index));
    }
    if pairs.len() < length {
        return Err(error("TypeError", "client-engine: a hole in the entries of new Map"));
    }
    for (id, index) in pairs {
        message_index_by_id.set(id, Value::Number(f64::from(index)));
    }
    let items = list.elements().unwrap_or(Ok(Vec::new()))?;
    for implementation_index in (0..items.len()).rev() {
        let implementation_message = &items[implementation_index];
        if !get(implementation_message, "role", "implementationMessage.role")?.is_str("user") {
            continue;
        }
        let parts = parts_of(&state, &get(implementation_message, "id", "implementationMessage.id")?)?;
        for part in iterate(&parts, "for (const part of state.part[implementationMessage.id] ?? [])")? {
            let request = parse_plan_implementation_request_part(&part)?;
            if request.is_nullish() {
                continue;
            }
            let source_session_id = get(&request, "sourceSessionId", "request.sourceSessionId")?;
            if !strict_equals(&source_session_id, &session_id) && !plant::on("plan-implementation-detection-any-session") {
                continue;
            }
            let source_message_id = get(&request, "sourceMessageId", "request.sourceMessageId")?;
            let Some(Value::Number(source_index)) = message_index_by_id.get(&source_message_id).cloned() else {
                continue;
            };
            if source_index >= implementation_index as f64 && !plant::on("plan-implementation-detection-later-source") {
                continue;
            }
            let source_message = &items[source_index as usize];
            let plan_index = get(&request, "planIndex", "request.planIndex")?;
            if !has_matching_plan_card(cards, &state, source_message, &plan_index)? {
                continue;
            }
            let block_id = Value::String(get_plan_block_id(&source_message_id, &plan_index)?);
            let key = if plant::on("plan-implementation-detection-key-without-session") {
                crate::js::to_string(&block_id)?
            } else {
                get_plan_implementation_key(&source_session_id, &block_id)?
            };
            let implementation_message_id = if plant::on("plan-implementation-detection-implementation-is-source") {
                source_message_id.clone()
            } else {
                get(implementation_message, "id", "implementationMessage.id")?
            };
            return Ok(Value::Object(Obj::object_from(vec![
                (s("sourceSessionId"), source_session_id),
                (s("sourceMessageId"), source_message_id),
                (s("implementationMessageId"), implementation_message_id),
                (s("implementationKey"), Value::String(key)),
            ])));
        }
        if plant::on("plan-implementation-detection-latest-user-only") {
            break;
        }
    }
    Ok(Value::Null)
}

/// The family's unit: the module and actionablePlan's caches.
#[derive(Default)]
pub struct PlanImplementationDetection {
    cards: PlanCards,
}

impl Instance for PlanImplementationDetection {
    fn call(&mut self, _ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        match export {
            "detectPlanImplementationRequestCandidate" => Some(detect(&mut self.cards, &arg(args, 0))),
            _ => None,
        }
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn Instance> {
    Box::new(PlanImplementationDetection::default())
}
