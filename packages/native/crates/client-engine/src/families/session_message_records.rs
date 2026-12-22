//! The two pure selectors of `packages/ui/src/sync/sync-context.tsx` (family `session-message-records`, package C27,
//! a partial family: the rest of the module is unmapped). `selectContextUsageParts` filters a published part array to
//! its context-usage parts (a step finish, a compaction, a `/compact` text part) once per array: the module's WeakMap
//! of filtered arrays hands the same filtered array back, kept here by the array's identity. `EMPTY_MESSAGES` and
//! `EMPTY_PARTS` are one array each per module (their identities are compared and handed back), kept by the unit.
//! `buildSessionMessageRecordsSnapshot` keeps a session's previous snapshot, and each previous record, while what
//! they hold is unchanged. revert-transactions and message-order inlined.

use std::collections::HashMap;

use crate::ctx::Ctx;
use crate::js::{Js, Obj, Value, error, get, get_opt, strict_equals, string, truthy};
use crate::plant;

use super::message_order::{array_items, messages_before, present_items};
use super::revert_transactions::get_effective_session_revert_message_id;
use super::store::{map_get, map_set, new_map, record};
use super::turn_state::{at, index};
use super::{Instance, arg};

pub const EXPORTS: &[&str] = &["buildSessionMessageRecordsSnapshot", "selectContextUsageParts"];

/// The family's unit: the module's empty arrays and its cache of filtered part arrays, by the array's identity.
pub struct SessionMessageRecords {
    empty_messages: Value,
    empty_parts: Value,
    filtered: HashMap<u64, (Obj, Value)>,
}

/// An array the module reads by `.length` and an index loop, or a callback method; any other value is refused.
fn array_of(value: &Value, method: &str) -> Js<Obj> {
    value
        .as_object()
        .filter(|object| object.is_array())
        .cloned()
        .ok_or_else(|| error("TypeError", &format!("client-engine: {method} of a value that is no array is not reproduced")))
}

/// `isContextUsagePart(part)`.
fn is_context_usage_part(part: &Value) -> Js<bool> {
    let kind = get(part, "type", "part.type")?;
    if kind.is_str("step-finish") || (kind.is_str("compaction") && !plant::on("smr-compaction-dropped")) {
        return Ok(true);
    }
    if !kind.is_str("text") {
        return Ok(false);
    }
    let text = get(part, "text", "part.text")?;
    let content = get(part, "content", "part.content")?;
    let value = match (&text, &content) {
        (Value::String(text), _) => text.to_vec(),
        (_, Value::String(content)) if !plant::on("smr-content-ignored") => content.to_vec(),
        _ => Vec::new(),
    };
    let compact: Vec<u16> = "/compact".encode_utf16().collect();
    Ok(if plant::on("smr-compact-untrimmed") {
        value == compact
    } else {
        string::trim(&value) == compact.as_slice()
    })
}

/// `every((item, index) => item === other[index])` over `list` (holes skipped).
fn every_same(list: &Obj, other: &Value) -> Js<bool> {
    for (at_index, item) in list.present_elements_indexed() {
        if !strict_equals(&item, &index(other, f64::from(at_index), "next[index]")?) {
            return Ok(false);
        }
    }
    Ok(true)
}

impl SessionMessageRecords {
    /// `filterContextUsageParts(parts)`.
    fn filter_context_usage_parts(&mut self, parts: &Value) -> Js {
        if let Some(object) = parts.as_object()
            && let Some((_, cached)) = self.filtered.get(&object.id())
            && !plant::on("smr-cache-off")
        {
            return Ok(cached.clone());
        }
        let mut filtered = Vec::new();
        for part in present_items(parts, "parts.filter")? {
            if is_context_usage_part(&part)? {
                filtered.push(part);
            }
        }
        let next = if filtered.is_empty() && !plant::on("smr-empty-fresh") {
            self.empty_parts.clone()
        } else {
            Value::Object(Obj::array(filtered))
        };
        // `contextUsagePartsCache.set(parts, next)`: `parts` is an array here (the filter above refused anything else).
        let object = array_of(parts, "contextUsagePartsCache.set")?;
        self.filtered.insert(object.id(), (object, next.clone()));
        Ok(next)
    }

    /// `selectContextUsageParts(parts, previous)`.
    fn select_context_usage_parts(&mut self, parts: &Value, previous: &Value) -> Js {
        let next = self.filter_context_usage_parts(parts)?;
        if strict_equals(previous, &next) {
            return Ok(previous.clone());
        }
        if truthy(previous)
            && strict_equals(&get(previous, "length", "previous.length")?, &get(&next, "length", "next.length")?)
            && every_same(&array_of(previous, "previous.every")?, &next)?
            && !plant::on("smr-previous-parts-ignored")
        {
            return Ok(previous.clone());
        }
        Ok(next)
    }

    /// `state.part[message.id] ?? EMPTY_PARTS`, then the parts a record holds (`resolveParts`).
    fn resolve_parts(&mut self, state: &Value, message: &Value, previous_record: &Value, options: &Value) -> Js {
        let source = at(state, "part", &get(message, "id", "message.id")?, "state.part[message.id]")?;
        let source = if source.is_nullish() { self.empty_parts.clone() } else { source };
        if truthy(&get_opt(options, "contextUsagePartsOnly")) && !plant::on("smr-context-only-ignored") {
            return self.select_context_usage_parts(&source, &get_opt(previous_record, "parts"));
        }
        if truthy(&get_opt(options, "suspendPartUpdates")) && truthy(previous_record) && !plant::on("smr-suspend-ignored") {
            return get(previous_record, "parts", "previousRecord.parts");
        }
        Ok(source)
    }

    /// `buildSessionMessageRecordsSnapshot(state, sessionID, previous, options)`.
    fn build(&mut self, state: &Value, session_id: &Value, previous: &Value, options: &Value) -> Js {
        // getVisibleMessagesForSession.
        let source = at(state, "message", session_id, "state.message[sessionID]")?;
        let source = if source.is_nullish() { self.empty_messages.clone() } else { source };
        let mut session = Value::Undefined;
        for candidate in array_items(&get(state, "session", "state.session")?, "state.session.find")? {
            if strict_equals(&get(&candidate, "id", "candidate.id")?, session_id) {
                session = candidate;
                break;
            }
        }
        let revert = get_effective_session_revert_message_id(state, session_id, &session)?;
        let revert = if plant::on("smr-revert-ignored") { Value::Undefined } else { revert };
        let visible = if truthy(previous)
            && strict_equals(&get(previous, "sourceMessages", "previous.sourceMessages")?, &source)
            && strict_equals(&get(previous, "revertMessageID", "previous.revertMessageID")?, &revert)
            && !plant::on("smr-visible-always-fresh")
        {
            get(previous, "visibleMessages", "previous.visibleMessages")?
        } else if truthy(&revert) {
            messages_before(&source, &revert)?
        } else {
            source.clone()
        };
        let visible_list = array_of(&visible, "visibleMessages.map")?;
        if super::message_order::has_holes(&visible) {
            return Err(error("TypeError", "client-engine: a message list with holes is not reproduced"));
        }
        let messages = visible_list.present_elements().unwrap_or_default();

        // The previous snapshot confirmed without allocating.
        if truthy(previous)
            && strict_equals(&get(previous, "visibleMessages", "previous.visibleMessages")?, &visible)
            && strict_equals(
                &get(&get(previous, "list", "previous.list")?, "length", "previous.list.length")?,
                &get(&visible, "length", "visibleMessages.length")?,
            )
            && !plant::on("smr-quick-check-off")
        {
            let list = get(previous, "list", "previous.list")?;
            let mut unchanged = true;
            for (at_index, message) in messages.iter().enumerate() {
                let item = index(&list, at_index as f64, "previous.list[index]")?;
                if !strict_equals(&get(&item, "info", "record.info")?, message) {
                    unchanged = false;
                    break;
                }
                let parts = self.resolve_parts(state, message, &item, options)?;
                if !strict_equals(&get(&item, "parts", "record.parts")?, &parts) && !plant::on("smr-quick-parts-unchecked") {
                    unchanged = false;
                    break;
                }
            }
            if unchanged {
                return Ok(previous.clone());
            }
        }

        let by_id = new_map();
        let mut next_list = Vec::with_capacity(messages.len());
        for message in &messages {
            let previous_record = if previous.is_nullish() {
                Value::Undefined
            } else {
                map_get(
                    &get(previous, "byId", "previous.byId")?,
                    &get(message, "id", "message.id")?,
                    "previous.byId.get",
                )?
            };
            let parts = self.resolve_parts(state, message, &previous_record, options)?;
            let kept = truthy(&previous_record)
                && strict_equals(&get(&previous_record, "info", "previousRecord.info")?, message)
                && strict_equals(&get(&previous_record, "parts", "previousRecord.parts")?, &parts)
                && !plant::on("smr-records-always-fresh");
            let next_record = if kept {
                previous_record
            } else {
                record(&[("info", message.clone()), ("parts", parts)])
            };
            map_set(&by_id, get(message, "id", "message.id")?, next_record.clone(), "nextById.set")?;
            next_list.push(next_record);
        }
        let next_list = Value::Object(Obj::array(next_list));

        let unchanged = truthy(previous)
            && strict_equals(&get(previous, "visibleMessages", "previous.visibleMessages")?, &visible)
            && strict_equals(
                &get(&get(previous, "list", "previous.list")?, "length", "previous.list.length")?,
                &get(&next_list, "length", "nextList.length")?,
            )
            && every_same(&array_of(&get(previous, "list", "previous.list")?, "previous.list.every")?, &next_list)?
            && !plant::on("smr-snapshot-always-fresh");
        if unchanged {
            return Ok(previous.clone());
        }
        let session_key = if plant::on("smr-session-id-dropped") {
            Value::Undefined
        } else {
            session_id.clone()
        };
        Ok(record(&[
            ("sessionID", session_key),
            ("sourceMessages", source),
            ("visibleMessages", visible),
            ("revertMessageID", revert),
            ("list", next_list),
            ("byId", by_id),
        ]))
    }
}

impl Instance for SessionMessageRecords {
    fn call(&mut self, _ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        Some(match export {
            "selectContextUsageParts" => self.select_context_usage_parts(&arg(args, 0), &arg(args, 1)),
            "buildSessionMessageRecordsSnapshot" => self.build(&arg(args, 0), &arg(args, 1), &arg(args, 2), &arg(args, 3)),
            _ => return None,
        })
    }
}

/// A fresh unit (the module loaded: its empty arrays and an empty cache).
pub fn instance() -> Box<dyn Instance> {
    let empty = || Value::Object(Obj::array(Vec::new()));
    Box::new(SessionMessageRecords {
        empty_messages: empty(),
        empty_parts: empty(),
        filtered: HashMap::new(),
    })
}
