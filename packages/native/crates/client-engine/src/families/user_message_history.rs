//! `packages/ui/src/sync/user-message-history.ts` (family `user-message-history`, package C12): a session's user
//! message history, newest first. `createUserMessageHistorySelector` hands out a selector, engine code the test calls
//! with state; it keeps its cache (the message list, the revert marker, the user records and the history) in its
//! closure, kept here by the function's identity. `EMPTY_MESSAGES`, `EMPTY_PARTS` and `EMPTY_HISTORY` are one array
//! each per module (their identities are compared and handed back), kept by the unit. The React hook
//! `useUserMessageHistorySnapshot` is inlined by the port map (no step calls it). message-order and
//! revert-transactions inlined.

use std::collections::HashMap;

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Value, get, get_opt, iterate, s, strict_equals, truthy};
use crate::plant;

use super::message_order::{messages_before, present_items};
use super::revert_transactions::get_effective_session_revert_message_id;
use super::store::record;
use super::turn_state::{at, index, length};
use super::{Instance, arg};

pub const EXPORTS: &[&str] = &["buildUserMessageHistory", "createUserMessageHistorySelector"];

/// `firstText(parts)`.
fn first_text(parts: &Value) -> Js {
    for part in iterate(parts, "parts")? {
        if !get_opt(&part, "type").is_str("text") {
            continue;
        }
        let text = get(&part, "text", "part.text")?;
        if matches!(&text, Value::String(content) if !content.is_empty() || plant::on("user-message-history-empty-text-taken")) {
            return Ok(text);
        }
        if plant::on("user-message-history-first-part-only") {
            break;
        }
    }
    Ok(Value::str(""))
}

/// `buildUserMessageHistory(records)`.
fn build_user_message_history(records: &Value) -> Js<Vec<Value>> {
    let mut history = Vec::new();
    let mut at_index = length(records, "records.length")? - 1.0;
    while at_index >= 0.0 {
        let item = index(records, at_index, "records[index]")?;
        at_index -= 1.0;
        let info = get(&item, "info", "record.info")?;
        if !get(&info, "role", "record.info.role")?.is_str("user") && !plant::on("user-message-history-any-role") {
            continue;
        }
        let text = first_text(&get(&item, "parts", "record.parts")?)?;
        if matches!(&text, Value::String(content) if !content.is_empty()) {
            history.push(text);
        }
    }
    if plant::on("user-message-history-oldest-first") {
        history.reverse();
    }
    Ok(history)
}

/// What one selector closes over.
struct Selector {
    session_id: Value,
    source_messages: Value,
    revert_message_id: Value,
    records: Vec<(Value, Value)>,
    history: Value,
}

/// The family's unit: the module's empty arrays and the selectors it handed out, by the function's identity.
pub struct UserMessageHistory {
    empty_messages: Value,
    empty_parts: Value,
    empty_history: Value,
    selectors: HashMap<u64, Selector>,
}

impl UserMessageHistory {
    fn select(&mut self, function: &Obj, state: &Value) -> Option<Js> {
        let (empty_messages, empty_parts, empty_history) = (self.empty_messages.clone(), self.empty_parts.clone(), self.empty_history.clone());
        let selector = self.selectors.get_mut(&function.id())?;
        Some((|| {
            let parts_of = |message_id: &Value| -> Js {
                let parts = at(state, "part", message_id, "state.part[record.info.id]")?;
                Ok(if parts.is_nullish() { empty_parts.clone() } else { parts })
            };
            let messages = at(state, "message", &selector.session_id, "state.message[sessionID]")?;
            let messages = if messages.is_nullish() { empty_messages.clone() } else { messages };
            let revert = get_effective_session_revert_message_id(state, &selector.session_id, &Value::Undefined)?;
            let revert = if plant::on("user-message-history-revert-ignored") {
                Value::Undefined
            } else {
                revert
            };
            if strict_equals(&selector.source_messages, &messages)
                && strict_equals(&selector.revert_message_id, &revert)
                && !plant::on("user-message-history-cache-off")
            {
                let mut unchanged = true;
                for (info, parts) in &selector.records {
                    if !strict_equals(parts, &parts_of(&get(info, "id", "record.info.id")?)?) && !plant::on("user-message-history-parts-unchecked") {
                        unchanged = false;
                        break;
                    }
                }
                if unchanged {
                    return Ok(selector.history.clone());
                }
            }
            selector.source_messages = messages.clone();
            selector.revert_message_id = revert.clone();
            let visible = if truthy(&revert) { messages_before(&messages, &revert)? } else { messages };
            let mut records = Vec::new();
            for message in present_items(&visible, "messages.filter")? {
                if get(&message, "role", "message.role")?.is_str("user") {
                    records.push(message);
                }
            }
            selector.records = Vec::new();
            for info in records {
                let parts = parts_of(&get(&info, "id", "info.id")?)?;
                selector.records.push((info, parts));
            }
            let list = Value::Object(Obj::array(
                selector
                    .records
                    .iter()
                    .map(|(info, parts)| record(&[("info", info.clone()), ("parts", parts.clone())]))
                    .collect(),
            ));
            let next = build_user_message_history(&list)?;
            if next.is_empty() {
                selector.history = empty_history.clone();
            } else {
                let previous = match &selector.history {
                    Value::Object(object) => object.elements().transpose()?.unwrap_or_default(),
                    _ => Vec::new(),
                };
                let changed = next.len() != previous.len() || next.iter().zip(previous.iter()).any(|(text, earlier)| !strict_equals(text, earlier));
                if changed || plant::on("user-message-history-always-fresh") {
                    selector.history = Value::Object(Obj::array(next));
                }
            }
            Ok(selector.history.clone())
        })())
    }
}

impl Instance for UserMessageHistory {
    fn call(&mut self, _ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        Some(match export {
            "buildUserMessageHistory" => build_user_message_history(&arg(args, 0)).map(|history| Value::Object(Obj::array(history))),
            "createUserMessageHistorySelector" => {
                let made = Obj::new(Kind::Function { name: s(""), port: None }, Props::default());
                self.selectors.insert(
                    made.id(),
                    Selector {
                        session_id: arg(args, 0),
                        source_messages: Value::Undefined,
                        revert_message_id: Value::Undefined,
                        records: Vec::new(),
                        history: self.empty_history.clone(),
                    },
                );
                Ok(Value::Object(made))
            }
            _ => return None,
        })
    }

    fn invoke(&mut self, _ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js> {
        self.select(function, &arg(args, 0))
    }

    fn owns(&self, function: &Obj) -> bool {
        self.selectors.contains_key(&function.id())
    }
}

/// A fresh unit (the module loaded: its empty arrays).
pub fn instance() -> Box<dyn Instance> {
    let empty = || Value::Object(Obj::array(Vec::new()));
    Box::new(UserMessageHistory {
        empty_messages: empty(),
        empty_parts: empty(),
        empty_history: empty(),
        selectors: HashMap::new(),
    })
}
