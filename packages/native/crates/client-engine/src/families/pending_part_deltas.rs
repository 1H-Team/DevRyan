//! `packages/ui/src/sync/pending-part-deltas.ts` (family `pending-part-deltas`, package C13): text deltas buffered
//! until their part materializes, and the part types announced on the raw stream. The buffers are the caller's Maps
//! (argument 0 of the seven entries that change them: drafts, their change sets recorded), keyed by
//! `directory \0 messageID \0 partID \0 field` and `directory \0 partID`, each pruned by age and size against the
//! step's clock. Inlined: part-delta's `appendStreamingFieldDelta`, `appendNonOverlappingDelta` and
//! `normalizeAssistantPartText` (its debug log is a port, as part-delta's).

use crate::ctx::Ctx;
use crate::js::{
    Js, Kind, Obj, Props, Proto, Str, Value, add, get, get_value_key_opt, iterate, join, own_entries, s, spread_into, strict_equals, truthy, type_of,
};
use crate::plant;

use super::message_order::{array_items, present_items};
use super::part_delta::{append_non_overlapping_delta, append_streaming_field_delta, normalize_assistant_part_text};
use super::projection::numeric;
use super::store::{map_delete, map_entries, map_get, map_set, map_size, record};

pub const EXPORTS: &[&str] = &[
    "recordPartTypeHintFromEvent",
    "getPartTypeHint",
    "clearPartTypeHintsForDirectory",
    "readPendingPartDeltaFromEvent",
    "addPendingPartDelta",
    "consumePendingPartDeltas",
    "hasPendingPartDeltasForMessages",
    "clearPendingPartDeltasForDirectory",
    "clearPendingPartDeltasForMessages",
    "buildProvisionalPartFromPendingDeltas",
    "applyPendingPartDeltasToParts",
    "applyPendingPartDeltasToState",
];

const PENDING_PART_DELTA_TTL_MS: f64 = 30_000.0;
const MAX_PENDING_PART_DELTAS: usize = 500;
const PART_TYPE_HINT_TTL_MS: f64 = 300_000.0;
const MAX_PART_TYPE_HINTS: usize = 500;
const KEY_SEPARATOR: u16 = 0;

pub fn call(ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let a = |index: usize| super::arg(args, index);
    Some(match export {
        "recordPartTypeHintFromEvent" => clock_default(ctx, args, 3).and_then(|now| record_part_type_hint(&a(0), &a(1), &a(2), &now)),
        "getPartTypeHint" => clock_default(ctx, args, 3).and_then(|now| get_part_type_hint(&a(0), &a(1), &a(2), &now)),
        "clearPartTypeHintsForDirectory" => clear_part_type_hints(&a(0), &a(1)),
        "readPendingPartDeltaFromEvent" => read_pending_part_delta(&a(0)),
        "addPendingPartDelta" => clock_default(ctx, args, 3).and_then(|now| add_pending(ctx, &a(0), &a(1), &a(2), &now)),
        "consumePendingPartDeltas" => clock_default(ctx, args, 4).and_then(|now| consume_pending(&a(0), &a(1), &a(2), &a(3), &now)),
        "hasPendingPartDeltasForMessages" => has_pending_for_messages(&a(0), &a(1), &a(2)).map(Value::Bool),
        "clearPendingPartDeltasForDirectory" => clear_pending_for_directory(&a(0), &a(1)),
        "clearPendingPartDeltasForMessages" => clear_pending_for_messages(&a(0), &a(1), &a(2)),
        "buildProvisionalPartFromPendingDeltas" => build_provisional(ctx, &a(0), &a(1), &a(2), &a(3), &a(4)),
        "applyPendingPartDeltasToParts" => apply_to_parts(ctx, &a(0), &a(1), &a(2), &a(3)),
        "applyPendingPartDeltasToState" => apply_to_state(ctx, &a(0), &a(1), &a(2), &a(3)),
        _ => return None,
    })
}

/// A parameter `now = Date.now()`: the argument, else a clock read (the default is evaluated at the call).
fn clock_default(ctx: &mut Ctx<'_>, args: &[Value], index: usize) -> Js {
    match args.get(index) {
        Some(value) if !matches!(value, Value::Undefined) => Ok(value.clone()),
        _ => ctx.date_now(),
    }
}

/// `!directory || directory === "global"`.
fn no_directory(directory: &Value) -> bool {
    !truthy(directory) || directory.is_str("global")
}

/// `[parts...].join(KEY_SEPARATOR)`.
fn key_of(parts: &[Value]) -> Js<Value> {
    let array = Obj::array(parts.to_vec());
    Ok(Value::String(join(&array, &vec![KEY_SEPARATOR].into())?))
}

/// `key.startsWith(prefix)` on a Map key (a key that is no string is refused: no recorded buffer holds one).
fn starts_with(key: &Value, prefix: &[u16]) -> Js<bool> {
    match key {
        Value::String(text) => Ok(text.starts_with(prefix)),
        other => Err(crate::js::error(
            "TypeError",
            &format!("client-engine: key.startsWith on a {} key is not reproduced", type_of(other)),
        )),
    }
}

/// `value.length` as a number.
fn length(value: &Value, expression: &str) -> Js<f64> {
    numeric(&get(value, "length", expression)?)
}

/// `appendPendingDelta(field, existing, incoming)`.
fn append_pending_delta(ctx: &mut Ctx<'_>, field: &Value, existing: &Value, incoming: &Value) -> Js {
    if field.is_str("text") || (field.is_str("output") && !plant::on("ppd-output-plain-append")) {
        return append_streaming_field_delta(ctx, field, existing, incoming);
    }
    if truthy(existing) { add(existing, incoming) } else { Ok(incoming.clone()) }
}

/// `prunePartTypeHints` / `prunePendingPartDeltas`: entries older than `ttl` dropped, then the oldest beyond `max`.
fn prune(store: &Value, now: &Value, ttl: f64, max: usize, expression: &str) -> Js<()> {
    let now = numeric(now)?;
    for (key, entry) in map_entries(store, expression)? {
        if now - numeric(&get(&entry, "updatedAt", "pending.updatedAt")?)? > ttl {
            map_delete(store, &key, expression)?;
        }
    }
    let size = map_size(store, expression)?;
    if size <= max {
        return Ok(());
    }
    let overflow = size - max;
    let entries = map_entries(store, expression)?;
    let mut ages = Vec::with_capacity(entries.len());
    for (_, entry) in &entries {
        ages.push(numeric(&get(entry, "updatedAt", "left[1].updatedAt")?)?);
    }
    let mut order: Vec<Value> = (0..entries.len()).map(|at| Value::Number(at as f64)).collect();
    crate::js::sort_by(&mut order, &mut |left, right| {
        Ok(ages[crate::js::to_number(left) as usize] - ages[crate::js::to_number(right) as usize])
    })?;
    for at in order.iter().take(overflow) {
        map_delete(store, &entries[crate::js::to_number(at) as usize].0, expression)?;
    }
    Ok(())
}

/// `recordPartTypeHintFromEvent(store, directory, event, now)`.
fn record_part_type_hint(store: &Value, directory: &Value, event: &Value, now: &Value) -> Js {
    if no_directory(directory) || !get(event, "type", "event.type")?.is_str("message.part.updated") {
        return Ok(Value::Undefined);
    }
    let properties = get(event, "properties", "event.properties")?;
    let part = get(&properties, "part", "event.properties.part")?;
    let id = if part.is_nullish() { Value::Undefined } else { get(&part, "id", "part?.id")? };
    let Some(id_text) = id.as_str().filter(|text| !text.is_empty()) else {
        return Ok(Value::Undefined);
    };
    let kind = get(&part, "type", "part.type")?;
    if !kind.as_str().is_some_and(|text| !text.is_empty()) {
        return Ok(Value::Undefined);
    }
    if !plant::on("ppd-hints-unpruned") {
        prune(store, now, PART_TYPE_HINT_TTL_MS, MAX_PART_TYPE_HINTS, "store")?;
    }
    let key = key_of(&[directory.clone(), Value::String(id_text.clone())])?;
    map_set(store, key, record(&[("type", kind), ("updatedAt", now.clone())]), "store")?;
    Ok(Value::Undefined)
}

/// `getPartTypeHint(store, directory, partID, now)`.
fn get_part_type_hint(store: &Value, directory: &Value, part_id: &Value, now: &Value) -> Js {
    let key = key_of(&[directory.clone(), part_id.clone()])?;
    let hint = map_get(store, &key, "store")?;
    if !truthy(&hint) {
        return Ok(Value::Undefined);
    }
    let ttl = if plant::on("ppd-hint-ttl-short") {
        PENDING_PART_DELTA_TTL_MS
    } else {
        PART_TYPE_HINT_TTL_MS
    };
    if numeric(now)? - numeric(&get(&hint, "updatedAt", "hint.updatedAt")?)? > ttl {
        let key = key_of(&[directory.clone(), part_id.clone()])?;
        map_delete(store, &key, "store")?;
        return Ok(Value::Undefined);
    }
    get(&hint, "type", "hint.type")
}

/// `clearPartTypeHintsForDirectory(store, directory)`.
fn clear_part_type_hints(store: &Value, directory: &Value) -> Js {
    if no_directory(directory) {
        return Ok(Value::Undefined);
    }
    let prefix = add(directory, &Value::String(vec![KEY_SEPARATOR].into()))?;
    let prefix = prefix.as_str().cloned().unwrap_or_default();
    for (key, _) in map_entries(store, "store")? {
        if starts_with(&key, &prefix)? {
            map_delete(store, &key, "store")?;
        }
    }
    Ok(Value::Undefined)
}

/// `readPendingPartDeltaFromEvent(event)`.
fn read_pending_part_delta(event: &Value) -> Js {
    if !get(event, "type", "event.type")?.is_str("message.part.delta") {
        return Ok(Value::Null);
    }
    let props = get(event, "properties", "event.properties")?;
    let mut members = Vec::new();
    for key in ["messageID", "partID", "field", "delta"] {
        let value = get(&props, key, &format!("props.{key}"))?;
        let empty_allowed = key == "delta" && plant::on("ppd-empty-delta-read");
        if !value.as_str().is_some_and(|text| !text.is_empty() || empty_allowed) {
            return Ok(Value::Null);
        }
        members.push((key, value));
    }
    Ok(record(&members))
}

/// `addPendingPartDelta(store, directory, pending, now)`.
fn add_pending(ctx: &mut Ctx<'_>, store: &Value, directory: &Value, pending: &Value, now: &Value) -> Js {
    if no_directory(directory) {
        return Ok(Value::Undefined);
    }
    prune(store, now, PENDING_PART_DELTA_TTL_MS, MAX_PENDING_PART_DELTAS, "store")?;
    let field = get(pending, "field", "pending.field")?;
    let key = key_of(&[
        directory.clone(),
        get(pending, "messageID", "pending.messageID")?,
        get(pending, "partID", "pending.partID")?,
        field.clone(),
    ])?;
    let existing = map_get(store, &key, "store")?;
    // { ...pending, delta: appendPendingDelta(pending.field, existing?.delta, pending.delta), updatedAt: now }
    let mut props = Props::default();
    spread_into(&mut props, pending);
    let existing_delta = if existing.is_nullish() || plant::on("ppd-replaces-buffer") {
        Value::Undefined
    } else {
        get(&existing, "delta", "existing?.delta")?
    };
    let incoming = get(pending, "delta", "pending.delta")?;
    let delta = append_pending_delta(ctx, &get(pending, "field", "pending.field")?, &existing_delta, &incoming)?;
    props.set(s("delta"), delta);
    props.set(s("updatedAt"), now.clone());
    map_set(store, key, Value::Object(Obj::new(Kind::Object(Proto::Object), props)), "store")?;
    prune(store, now, PENDING_PART_DELTA_TTL_MS, MAX_PENDING_PART_DELTAS, "store")?;
    Ok(Value::Undefined)
}

/// `consumePendingPartDeltas(store, directory, messageID, partID, now)`.
fn consume_pending(store: &Value, directory: &Value, message_id: &Value, part_id: &Value, now: &Value) -> Js {
    prune(store, now, PENDING_PART_DELTA_TTL_MS, MAX_PENDING_PART_DELTAS, "store")?;
    let prefix = key_of(&[directory.clone(), message_id.clone(), part_id.clone(), Value::str("")])?;
    let prefix = prefix.as_str().cloned().unwrap_or_default();
    let mut pending = Vec::new();
    for (key, value) in map_entries(store, "store")? {
        if !starts_with(&key, &prefix)? {
            continue;
        }
        pending.push(value);
        if !plant::on("ppd-consume-keeps") {
            map_delete(store, &key, "store")?;
        }
    }
    let mut ages = Vec::with_capacity(pending.len());
    for entry in &pending {
        ages.push(numeric(&get(entry, "updatedAt", "left.updatedAt")?)?);
    }
    let mut order: Vec<Value> = (0..pending.len()).map(|at| Value::Number(at as f64)).collect();
    crate::js::sort_by(&mut order, &mut |left, right| {
        let (a, b) = (ages[crate::js::to_number(left) as usize], ages[crate::js::to_number(right) as usize]);
        Ok(if plant::on("ppd-consume-newest-first") { b - a } else { a - b })
    })?;
    let sorted = order.iter().map(|at| pending[crate::js::to_number(at) as usize].clone()).collect();
    Ok(Value::Object(Obj::array(sorted)))
}

/// `messageIDs instanceof Set ? messageIDs : new Set(messageIDs)`, as a list of members.
fn id_set(message_ids: &Value) -> Js<Vec<Value>> {
    let mut ids: Vec<Value> = Vec::new();
    if message_ids.is_nullish() {
        return Ok(ids);
    }
    for id in iterate(message_ids, "messageIDs")? {
        if !ids.iter().any(|known| crate::js::same_value_zero(known, &id)) {
            ids.push(id);
        }
    }
    Ok(ids)
}

fn ids_have(ids: &[Value], id: &Value) -> bool {
    ids.iter().any(|known| crate::js::same_value_zero(known, id))
}

/// `hasPendingPartDeltasForMessages(store, directory, messageIDs)`.
fn has_pending_for_messages(store: &Value, directory: &Value, message_ids: &Value) -> Js<bool> {
    if no_directory(directory) || map_size(store, "store")? == 0 {
        return Ok(false);
    }
    let ids = id_set(message_ids)?;
    if ids.is_empty() {
        return Ok(false);
    }
    for (key, _) in map_entries(store, "store")? {
        let Value::String(text) = &key else {
            return Err(crate::js::error(
                "TypeError",
                "client-engine: key.split on a key that is no string is not reproduced",
            ));
        };
        let parts = crate::js::string::split_by(text, &[KEY_SEPARATOR]);
        let first = parts.first().cloned().map_or(Value::Undefined, Value::String);
        let second = parts.get(1).cloned().map_or(Value::Undefined, Value::String);
        let directory_matches = plant::on("ppd-has-any-directory") || strict_equals(&first, directory);
        if directory_matches && ids_have(&ids, &second) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `clearPendingPartDeltasForDirectory(store, directory)`.
fn clear_pending_for_directory(store: &Value, directory: &Value) -> Js {
    if no_directory(directory) {
        return Ok(Value::Number(0.0));
    }
    let prefix = add(directory, &Value::String(vec![KEY_SEPARATOR].into()))?;
    let prefix = prefix.as_str().cloned().unwrap_or_default();
    let mut cleared = 0.0;
    for (key, _) in map_entries(store, "store")? {
        if !starts_with(&key, &prefix)? {
            continue;
        }
        map_delete(store, &key, "store")?;
        cleared += 1.0;
    }
    Ok(Value::Number(cleared))
}

/// `clearPendingPartDeltasForMessages(store, directory, messageIDs)`.
fn clear_pending_for_messages(store: &Value, directory: &Value, message_ids: &Value) -> Js {
    if no_directory(directory) || map_size(store, "store")? == 0 {
        return Ok(Value::Number(0.0));
    }
    let ids = id_set(message_ids)?;
    if ids.is_empty() {
        return Ok(Value::Number(0.0));
    }
    let mut cleared = 0.0;
    for (key, pending) in map_entries(store, "store")? {
        if !ids_have(&ids, &get(&pending, "messageID", "pending.messageID")?) {
            continue;
        }
        let prefix = add(directory, &Value::String(vec![KEY_SEPARATOR].into()))?;
        if !plant::on("ppd-clear-any-directory") && !starts_with(&key, prefix.as_str().map_or(&[][..], |text| &text[..]))? {
            continue;
        }
        map_delete(store, &key, "store")?;
        cleared += 1.0;
    }
    Ok(Value::Number(cleared))
}

/// `buildProvisionalPartFromPendingDeltas(messageID, partID, sessionID, pendingDeltas, partTypeHint)`.
fn build_provisional(ctx: &mut Ctx<'_>, message_id: &Value, part_id: &Value, session_id: &Value, pending_deltas: &Value, hint: &Value) -> Js {
    if length(pending_deltas, "pendingDeltas.length")? == 0.0 {
        return Ok(Value::Null);
    }
    let part_type = if hint.is_nullish() { Value::str("text") } else { hint.clone() };
    if !part_type.is_str("text") && !part_type.is_str("reasoning") {
        return Ok(Value::Null);
    }
    let mut text = Value::Undefined;
    for pending in iterate(pending_deltas, "pendingDeltas")? {
        let field = get(&pending, "field", "pending.field")?;
        if !field.is_str("text") && !plant::on("ppd-provisional-any-field") {
            return Ok(Value::Null);
        }
        text = append_pending_delta(ctx, &field, &text, &get(&pending, "delta", "pending.delta")?)?;
    }
    let source = if text.is_nullish() { Value::str("") } else { text };
    let normalized = if plant::on("ppd-provisional-unnormalized") {
        source
    } else {
        normalize_assistant_part_text(ctx, &source, &part_type)?
    };
    if length(&normalized, "normalized.length")? == 0.0 {
        return Ok(Value::Null);
    }
    Ok(record(&[
        ("id", part_id.clone()),
        ("messageID", message_id.clone()),
        ("sessionID", session_id.clone()),
        ("type", part_type),
        ("text", normalized),
        ("__provisionalFromDelta", Value::Bool(true)),
    ]))
}

/// `{ parts, applied }`.
fn result(parts: Value, applied: bool) -> Value {
    record(&[("parts", parts), ("applied", Value::Bool(applied))])
}

/// `applyPendingPartDeltasToParts(parts, partID, pendingDeltas, options = {})`.
fn apply_to_parts(ctx: &mut Ctx<'_>, parts: &Value, part_id: &Value, pending_deltas: &Value, options: &Value) -> Js {
    if length(pending_deltas, "pendingDeltas.length")? == 0.0 {
        return Ok(result(parts.clone(), false));
    }
    let items = array_items(parts, "parts.findIndex")?;
    let mut index = None;
    for (at, part) in items.iter().enumerate() {
        if strict_equals(&get(part, "id", "part.id")?, part_id) {
            index = Some(at);
            break;
        }
    }
    let Some(index) = index else {
        return Ok(result(parts.clone(), false));
    };
    let previous = items[index].clone();
    let options = if matches!(options, Value::Undefined) { record(&[]) } else { options.clone() };
    let mut next: Option<Value> = None;
    for pending in iterate(pending_deltas, "pendingDeltas")? {
        let source = next.clone().unwrap_or_else(|| previous.clone());
        let field = get(&pending, "field", "pending.field")?;
        let field_key = crate::js::to_property_key(&field)?;
        let existing = get_value_key_opt(&source, &Value::String(field_key.clone()))?;
        let context = record(&[
            ("messageID", get(&pending, "messageID", "pending.messageID")?),
            ("partID", part_id.clone()),
            ("field", field.clone()),
        ]);
        let existing_text = if matches!(existing, Value::String(_)) {
            existing.clone()
        } else {
            Value::Undefined
        };
        let appended = append_non_overlapping_delta(ctx, &existing_text, &get(&pending, "delta", "pending.delta")?, &context)?;
        let sanitize = strict_equals(&get(&options, "sanitizeAssistantText", "options.sanitizeAssistantText")?, &Value::Bool(true));
        let value = if sanitize && field.is_str("text") && !plant::on("ppd-sanitize-ignored") {
            let kind = get(&previous, "type", "previousPart.type")?;
            let kind = if matches!(kind, Value::String(_)) { kind } else { Value::Undefined };
            normalize_assistant_part_text(ctx, &appended, &kind)?
        } else {
            appended
        };
        if strict_equals(&existing, &value) {
            continue;
        }
        let target = match &next {
            Some(made) => made.clone(),
            None => {
                let mut props = Props::default();
                spread_into(&mut props, &previous);
                let made = Value::Object(Obj::new(Kind::Object(Proto::Object), props));
                next = Some(made.clone());
                made
            }
        };
        if let Value::Object(object) = &target {
            crate::js::set(object, field_key, value);
        }
    }
    let Some(next) = next else {
        return Ok(result(parts.clone(), false));
    };
    let mut copied = items;
    copied[index] = next;
    Ok(result(Value::Object(Obj::array(copied)), true))
}

/// `isAssistantMessage(state, messageID)`.
fn is_assistant_message(state: &Value, message_id: &Value) -> Js<bool> {
    let messages = get(state, "message", "state.message")?;
    let Value::Object(object) = &messages else {
        return Err(crate::js::not_an_object(&messages, "Object.values(state.message)"));
    };
    for (_, list) in own_entries(object) {
        for message in present_items(&list, "messages.some")? {
            if strict_equals(&get(&message, "id", "message.id")?, message_id)
                && (get(&message, "role", "message.role")?.is_str("assistant") || plant::on("ppd-any-role-assistant"))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// `applyPendingPartDeltasToState(state, messageID, partID, pendingDeltas)`.
fn apply_to_state(ctx: &mut Ctx<'_>, state: &Value, message_id: &Value, part_id: &Value, pending_deltas: &Value) -> Js {
    let part_map = get(state, "part", "state.part")?;
    let parts = get_value_key_opt(&part_map, message_id)?;
    if !truthy(&parts) {
        return Ok(Value::Null);
    }
    let options = record(&[("sanitizeAssistantText", Value::Bool(is_assistant_message(state, message_id)?))]);
    let applied = apply_to_parts(ctx, &parts, part_id, pending_deltas, &options)?;
    if !truthy(&get(&applied, "applied", "result.applied")?) {
        return Ok(Value::Null);
    }
    let mut props = Props::default();
    spread_into(&mut props, &part_map);
    let key: Str = crate::js::to_property_key(message_id)?;
    props.set(key, get(&applied, "parts", "result.parts")?);
    Ok(record(&[("part", Value::Object(Obj::new(Kind::Object(Proto::Object), props)))]))
}
