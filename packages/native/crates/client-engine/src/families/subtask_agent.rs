//! `packages/ui/src/sync/subtask-agent.ts` (family `subtask-agent`, package C12): the agent of a subtask session and
//! the latest user choice (agent, model, variant) of a session. The caller's parts reader of
//! `resolveLatestUserChoiceFromMessages` is the injected port `getParts`. `createLatestUserChoiceSelector` hands out
//! a selector, engine code the test calls with state; it keeps its memo (the message list, the user parts it
//! inspected, its last choice) in its closure, kept here by the function's identity.

use std::collections::HashMap;

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Str, Value, get, get_opt, iterate, s, strict_equals, truthy};
use crate::plant;

use super::projection::{is_non_blank, some, trim_text};
use super::turn_state::{at, index, length};
use super::{Injected, Instance, arg};

pub const EXPORTS: &[&str] = &[
    "resolveUserMessageVariant",
    "resolveSubtaskAgentFromMessages",
    "resolveLatestUserChoiceFromMessages",
    "createLatestUserChoiceSelector",
];

pub const INJECTED: &[Injected] = &[Injected {
    entry: "resolveLatestUserChoiceFromMessages",
    member: None,
    arg: 1,
    key: None,
    name: "getParts",
    only_function: false,
    collections: false,
}];

/// `resolveUserMessageVariant(message)`.
fn resolve_user_message_variant(message: &Value) -> Js {
    let model = get(message, "model", "message.model")?;
    let variant = if !matches!(get_opt(&model, "variant"), Value::Undefined) && !plant::on("subtask-agent-variant-model-ignored") {
        get(&model, "variant", "message.model.variant")?
    } else {
        get(message, "variant", "message.variant")?
    };
    if matches!(variant, Value::Null) || variant.is_str("") {
        return Ok(if plant::on("subtask-agent-cleared-variant-undefined") {
            Value::Undefined
        } else {
            Value::Null
        });
    }
    Ok(if is_non_blank(&variant) { variant } else { Value::Undefined })
}

/// `typeof value === "string" ? value.trim() : ""`.
fn trimmed_or_empty(value: &Value, expression: &str) -> Js<Str> {
    match value {
        Value::String(_) => trim_text(value, expression),
        _ => Ok(s("")),
    }
}

/// `resolveSubtaskAgentFromMessages(messages)`.
fn resolve_subtask_agent_from_messages(messages: &Value) -> Js {
    for message in iterate(messages, "messages")? {
        if !get(&message, "role", "message.role")?.is_str("user") && !plant::on("subtask-agent-any-role") {
            continue;
        }
        let agent = trimmed_or_empty(&get(&message, "agent", "message.agent")?, "message.agent")?;
        if !agent.is_empty() {
            return Ok(if plant::on("subtask-agent-untrimmed") {
                get(&message, "agent", "message.agent")?
            } else {
                Value::String(agent)
            });
        }
        if plant::on("subtask-agent-mode-ignored") {
            continue;
        }
        let mode = trimmed_or_empty(&get(&message, "mode", "message.mode")?, "message.mode")?;
        if !mode.is_empty() {
            return Ok(Value::String(mode));
        }
    }
    Ok(Value::Undefined)
}

/// A non-blank string member, else `undefined`.
fn non_blank(base: &Value, key: &str, expression: &str) -> Js {
    let value = get(base, key, expression)?;
    Ok(if is_non_blank(&value) { value } else { Value::Undefined })
}

/// Whether a user message's parts make it a compaction request or its automatic continuation.
fn is_compaction_turn(parts: &Value) -> Js<bool> {
    if !truthy(parts) {
        return Ok(true);
    }
    some(parts, "parts.some", &mut |part| {
        let kind = get(part, "type", "part.type")?;
        if kind.is_str("compaction") && !plant::on("subtask-agent-compaction-counts") {
            return Ok(true);
        }
        Ok(kind.is_str("text")
            && matches!(get(part, "synthetic", "part.synthetic")?, Value::Bool(true))
            && matches!(get_opt(&get(part, "metadata", "part.metadata")?, "compaction_continue"), Value::Bool(true))
            && !plant::on("subtask-agent-continuation-counts"))
    })
}

/// `resolveLatestUserChoiceFromMessages(messages, getParts)`; `get_parts` is the reader when one is given.
fn resolve_latest_user_choice(messages: &Value, get_parts: Option<&mut dyn FnMut(&Value) -> Js>) -> Js {
    let mut get_parts = get_parts;
    let mut at_index = length(messages, "messages.length")? - 1.0;
    while at_index >= 0.0 {
        let message = index(messages, at_index, "messages[index]")?;
        at_index -= if plant::on("subtask-agent-every-other") { 2.0 } else { 1.0 };
        if !get_opt(&message, "role").is_str("user") {
            continue;
        }
        let id = get(&message, "id", "message.id")?;
        if let (Value::String(_), Some(reader)) = (&id, get_parts.as_mut()) {
            let parts = reader(&id)?;
            if is_compaction_turn(&parts)? {
                continue;
            }
        }
        let model = get(&message, "model", "message.model")?;
        let model = if model.is_nullish() || plant::on("subtask-agent-model-record-ignored") {
            message.clone()
        } else {
            model
        };
        let provider_id = non_blank(&model, "providerID", "model.providerID")?;
        let model_id = non_blank(&model, "modelID", "model.modelID")?;
        let direct_agent = non_blank(&message, "agent", "message.agent")?;
        let legacy_agent = non_blank(&message, "mode", "message.mode")?;
        let id = if matches!(id, Value::String(_)) { id } else { Value::str("") };
        let agent = if direct_agent.is_nullish() || plant::on("subtask-agent-mode-first") {
            legacy_agent
        } else {
            direct_agent
        };
        return Ok(Value::Object(Obj::object_from(vec![
            (s("id"), id),
            (s("agent"), agent),
            (s("providerID"), provider_id),
            (s("modelID"), model_id),
            (s("variant"), resolve_user_message_variant(&message)?),
        ])));
    }
    Ok(Value::Null)
}

/// What one selector closes over.
struct Selector {
    session_id: Value,
    previous_messages: Value,
    observed: Vec<(Value, Value)>,
    previous_choice: Value,
}

impl Selector {
    /// The selector: `(state) => LatestSessionUserChoice | null`.
    fn select(&mut self, state: &Value) -> Js {
        let messages = at(state, "message", &self.session_id, "state.message[sessionID]")?;
        if strict_equals(&messages, &self.previous_messages) && !plant::on("subtask-agent-memo-off") {
            let mut unchanged = true;
            for (message_id, parts) in &self.observed {
                if !strict_equals(&at(state, "part", message_id, "state.part[messageID]")?, parts) && !plant::on("subtask-agent-parts-unchecked") {
                    unchanged = false;
                    break;
                }
            }
            if unchanged {
                return Ok(self.previous_choice.clone());
            }
        }
        let mut next_observed = Vec::new();
        let choice = if truthy(&messages) {
            let mut reader = |message_id: &Value| -> Js {
                let parts = at(state, "part", message_id, "state.part[messageID]")?;
                next_observed.push((message_id.clone(), parts.clone()));
                Ok(parts)
            };
            resolve_latest_user_choice(&messages, Some(&mut reader))?
        } else {
            Value::Null
        };
        self.previous_messages = messages;
        self.observed = next_observed;
        let same = ["id", "agent", "providerID", "modelID", "variant"]
            .iter()
            .all(|key| strict_equals(&get_opt(&choice, key), &get_opt(&self.previous_choice, key)));
        if same && !plant::on("subtask-agent-choice-copied") {
            return Ok(self.previous_choice.clone());
        }
        self.previous_choice = choice.clone();
        Ok(choice)
    }
}

/// The family's unit: the selectors its module handed out, by the function's identity.
#[derive(Default)]
pub struct SubtaskAgent {
    selectors: HashMap<u64, Selector>,
}

impl Instance for SubtaskAgent {
    fn call(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        Some(match export {
            "resolveUserMessageVariant" => resolve_user_message_variant(&arg(args, 0)),
            "resolveSubtaskAgentFromMessages" => resolve_subtask_agent_from_messages(&arg(args, 0)),
            "resolveLatestUserChoiceFromMessages" => {
                let get_parts = arg(args, 1);
                if truthy(&get_parts) {
                    let mut reader = |message_id: &Value| ctx.call(&get_parts, std::slice::from_ref(message_id), "getParts");
                    resolve_latest_user_choice(&arg(args, 0), Some(&mut reader))
                } else {
                    resolve_latest_user_choice(&arg(args, 0), None)
                }
            }
            "createLatestUserChoiceSelector" => {
                let made = Obj::new(Kind::Function { name: s(""), port: None }, Props::default());
                self.selectors.insert(
                    made.id(),
                    Selector {
                        session_id: arg(args, 0),
                        previous_messages: Value::Undefined,
                        observed: Vec::new(),
                        previous_choice: Value::Null,
                    },
                );
                Ok(Value::Object(made))
            }
            _ => return None,
        })
    }

    fn invoke(&mut self, _ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js> {
        let selector = self.selectors.get_mut(&function.id())?;
        Some(selector.select(&arg(args, 0)))
    }

    fn owns(&self, function: &Obj) -> bool {
        self.selectors.contains_key(&function.id())
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn Instance> {
    Box::new(SubtaskAgent::default())
}
