//! `packages/ui/src/stores/messageQueueStore.ts` (family `message-queue-store`, package C17): the queued messages per
//! session and the queue mode, a zustand store behind the persist middleware (`persist.rs`; name
//! `message-queue-store`, version 0), with two module Maps beside it:
//!
//! - `dispatches` (session id → Set of `{ current }` claims): `trackQueuedDispatch` adds one and hands out
//!   `{ isCurrent, release }`; clearing a session (or every session) marks its claims not current and forgets them.
//! - `durableClaims` (session id → Map of message id → `{ message, index }`): a claimed row leaves the visible queue but
//!   stays in the persisted copy at its index (`persistedQueue`). A claim's `index` is changed in place when an
//!   earlier row leaves (`shiftClaimsAfterRemoval`), so the claim object the caller holds sees it too.
//!
//! Every action's `set` writes the persisted copy (`partialize`: the visible queues with the claims put back, and
//! the mode), even when the set changed nothing; `restoreClaimedQueue` with no message and the early returns before a
//! `set` write nothing. `addToQueue` draws its id from the clock and `Math.random().toString(36)` (V8's digits, CD2:
//! `js::number::to_string_radix`). `setQueueMode` hands the mode to the desktop settings (`updateDesktopSettings`, a
//! port whose promise it drops).

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Str, Value, error, get, get_value_key_opt, strict_equals, to_number, to_property_key, to_string, truthy, type_of};
use crate::plant;

use super::persist;
use super::store::{
    Callable, Core, StoreFamily, Unit, map_delete, map_entries, map_get, map_get_opt, map_set, map_size, new_map, new_set, read, record, set_add, set_delete,
};

pub struct MessageQueueStore {
    dispatches: Value,
    durable_claims: Value,
    /// The storage port object the persist middleware took while the module loaded.
    storage: Value,
}

const NAME: &str = "message-queue-store";

const ACTIONS: &[&str] = &[
    "updateClaimedMessage",
    "acknowledgeClaimedMessage",
    "addToQueue",
    "removeFromQueue",
    "claimMessageForSession",
    "restoreClaimedMessage",
    "claimQueueForSession",
    "restoreClaimedQueue",
    "popToInput",
    "clearQueue",
    "clearAllQueues",
    "setQueueMode",
    "getQueueForSession",
];

/// The rows of an array the TypeScript treats as one (`some`, `filter`, `findIndex`, a spread): its present members.
/// Any other value is a call the engine does not reproduce (a TypeError of this engine's own text).
fn rows(value: &Value, expression: &str) -> Js<Vec<Value>> {
    match value {
        Value::Object(object) if object.is_array() => Ok(object.present_elements().unwrap_or_default()),
        Value::Undefined | Value::Null => Err(crate::js::not_an_object(value, expression)),
        other => Err(error(
            "TypeError",
            &format!("client-engine: {expression} on a {} is not reproduced", type_of(other)),
        )),
    }
}

fn array(items: Vec<Value>) -> Value {
    Value::Object(Obj::array(items))
}

/// `row.id`.
fn id_of(row: &Value) -> Js {
    get(row, "id", "message.id")
}

/// `queues[sessionId] ?? []`.
fn queue_of(queues: &Value, session_id: &Value) -> Js {
    if queues.is_nullish() {
        return Err(crate::js::not_an_object(queues, "state.queuedMessages[sessionId]"));
    }
    let queue = get_value_key_opt(queues, session_id)?;
    Ok(if queue.is_nullish() { array(Vec::new()) } else { queue })
}

/// `list.findIndex((row) => row.id === id)`.
fn find_index(list: &Value, id: &Value) -> Js<f64> {
    for (index, row) in rows(list, "queue.findIndex")?.iter().enumerate() {
        if strict_equals(&id_of(row)?, id) {
            return Ok(index as f64);
        }
    }
    Ok(-1.0)
}

/// `list.some((row) => row.id === id)`.
fn some_id(list: &Value, id: &Value) -> Js<bool> {
    Ok(find_index(list, id)? >= 0.0)
}

/// `{ ...queues, [sessionId]: queue }`.
fn with_queue(queues: &Value, session_id: &Value, queue: Value) -> Js {
    super::provider_recovery_store::with_entry(queues, session_id, queue)
}

/// `const { [sessionId]: _removed, ...rest } = queues; return rest`.
fn without_queue(queues: &Value, session_id: &Value) -> Js {
    if plant::on("mq-empty-queue-kept") {
        return with_queue(queues, session_id, array(Vec::new()));
    }
    super::provider_recovery_store::without_entry(queues, session_id)
}

/// `array.splice(start, 0, item)` on a fresh copy: `start` as `ToIntegerOrInfinity`, negative from the end, clamped.
fn insert_at(list: Vec<Value>, start: f64, item: Value) -> Vec<Value> {
    let length = list.len() as f64;
    let relative = if start.is_nan() { 0.0 } else { start.trunc() };
    let at = if relative < 0.0 { (length + relative).max(0.0) } else { relative.min(length) } as usize;
    let mut list = list;
    list.insert(at, item);
    list
}

/// `Math.min(a, b)` and `Math.max(a, b)` of numbers (NaN wins; -0 below +0).
fn math_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() { a } else { b }
    } else {
        a.min(b)
    }
}

fn math_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() { b } else { a }
    } else {
        a.max(b)
    }
}

/// The values of a Map, as `map.values()` gives them now.
fn map_values(map: &Value, expression: &str) -> Js<Vec<Value>> {
    Ok(map_entries(map, expression)?.into_iter().map(|(_, value)| value).collect())
}

/// The members of a Set.
fn set_values(set: &Value) -> Vec<Value> {
    match set {
        Value::Object(object) => match &object.borrow().kind {
            Kind::Set(values) => values.clone(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

impl MessageQueueStore {
    /// `retainClaim(sessionId, claim)`.
    fn retain_claim(&self, session_id: &Value, claim: &Value) -> Js<()> {
        let mut claims = map_get(&self.durable_claims, session_id, "durableClaims")?;
        if claims.is_nullish() {
            claims = new_map();
        }
        let message = get(claim, "message", "claim.message")?;
        map_set(&claims, id_of(&message)?, claim.clone(), "claims")?;
        map_set(&self.durable_claims, session_id.clone(), claims, "durableClaims")
    }

    /// `shiftClaimsAfterRemoval(sessionId, index)`: later claims' `index` lowered by one, in place.
    fn shift_claims_after_removal(&self, session_id: &Value, index: f64) -> Js<()> {
        if index < 0.0 || plant::on("mq-shift-skipped") {
            return Ok(());
        }
        let claims = map_get(&self.durable_claims, session_id, "durableClaims")?;
        if claims.is_nullish() {
            return Ok(());
        }
        for claim in map_values(&claims, "claims")? {
            let at = to_number(&get(&claim, "index", "claim.index")?);
            if at > index
                && let Value::Object(object) = &claim
            {
                crate::js::set(object, crate::js::s("index"), Value::Number(at - 1.0));
            }
        }
        Ok(())
    }

    /// `releaseClaim(sessionId, messageId, accepted)`.
    fn release_claim(&self, session_id: &Value, message_id: &Value, accepted: bool) -> Js<()> {
        let claims = map_get(&self.durable_claims, session_id, "durableClaims")?;
        let removed = map_get_opt(&claims, message_id, "claims")?;
        if !claims.is_nullish() {
            map_delete(&claims, message_id, "claims")?;
        }
        if accepted && truthy(&removed) && !plant::on("mq-ack-unshifted") {
            let index = to_number(&get(&removed, "index", "removed.index")?);
            self.shift_claims_after_removal(session_id, index)?;
        }
        if !claims.is_nullish() && map_size(&claims, "claims")? == 0 {
            map_delete(&self.durable_claims, session_id, "durableClaims")?;
        }
        Ok(())
    }

    /// `persistedQueue(queues)`: the visible queues with each session's claims put back at their index.
    fn persisted_queue(&self, queues: &Value) -> Js {
        let result = crate::js::spread(queues);
        if plant::on("mq-persisted-claims-dropped") {
            return Ok(Value::Object(result));
        }
        for (session_id, claims) in map_entries(&self.durable_claims, "durableClaims")? {
            let key = to_property_key(&session_id)?;
            let current = get_value_key_opt(&Value::Object(result.clone()), &session_id)?;
            let mut queue = if current.is_nullish() {
                Vec::new()
            } else {
                rows(&current, "result[sessionId]")?
            };
            let mut ordered = map_values(&claims, "claims")?;
            let index = |claim: &Value| -> Js<f64> { Ok(to_number(&get(claim, "index", "claim.index")?)) };
            let mut failure = None;
            crate::js::sort_by(&mut ordered, &mut |left, right| match (index(left), index(right)) {
                (Ok(a), Ok(b)) => Ok(a - b),
                (Err(thrown), _) | (_, Err(thrown)) => {
                    failure.get_or_insert(thrown);
                    Ok(0.0)
                }
            })?;
            if let Some(thrown) = failure {
                return Err(thrown);
            }
            for claim in ordered {
                let message = get(&claim, "message", "claim.message")?;
                let id = id_of(&message)?;
                let mut present = false;
                for row in &queue {
                    if strict_equals(&id_of(row)?, &id) {
                        present = true;
                        break;
                    }
                }
                if !present {
                    let at = math_min(index(&claim)?, queue.len() as f64);
                    queue = insert_at(queue, at, message);
                }
            }
            crate::js::set(&result, key, array(queue));
        }
        Ok(Value::Object(result))
    }

    /// `(persistedQueue(queues)[sessionId] ?? []).findIndex((row) => row.id === id)`.
    fn persisted_index(&self, queues: &Value, session_id: &Value, id: &Value) -> Js<f64> {
        if plant::on("mq-claim-index-visible") {
            return find_index(&queue_of(queues, session_id)?, id);
        }
        let persisted = self.persisted_queue(queues)?;
        find_index(&queue_of(&persisted, session_id)?, id)
    }

    /// `invalidateQueuedDispatches(sessionId)`.
    fn invalidate_dispatches(&self, session_id: &Value) -> Js<()> {
        let claims = map_get(&self.dispatches, session_id, "dispatches")?;
        if !claims.is_nullish() && !plant::on("mq-clear-keeps-dispatches") {
            for claim in set_values(&claims) {
                if let Value::Object(object) = &claim {
                    crate::js::set(object, crate::js::s("current"), Value::Bool(false));
                }
            }
        }
        map_delete(&self.dispatches, session_id, "dispatches")?;
        Ok(())
    }

    /// `trackQueuedDispatch(sessionId)`: a claim added to the session's Set, and `{ isCurrent, release }`.
    fn track(unit: &mut Unit<Self>, session_id: Value) -> Js {
        let claim = record(&[("current", Value::Bool(true))]);
        let mut claims = map_get(&unit.family.dispatches, &session_id, "dispatches")?;
        if claims.is_nullish() {
            claims = new_set();
        }
        set_add(&claims, claim.clone(), "claims")?;
        map_set(&unit.family.dispatches, session_id.clone(), claims.clone(), "dispatches")?;
        let is_current = unit.core.hand_out("isCurrent", vec![claim.clone()]);
        let release = unit.core.hand_out("release", vec![session_id, claims, claim]);
        Ok(record(&[("isCurrent", is_current), ("release", release)]))
    }

    /// `release()`: the claim leaves its Set, and the session's entry goes with the Set's last claim.
    fn release(&self, session_id: &Value, claims: &Value, claim: &Value) -> Js<()> {
        set_delete(claims, claim, "claims")?;
        let current = map_get(&self.dispatches, session_id, "dispatches")?;
        if strict_equals(&current, claims) && set_values(claims).is_empty() && !plant::on("mq-release-keeps-entry") {
            map_delete(&self.dispatches, session_id, "dispatches")?;
        }
        Ok(())
    }

    /// The `id` of `addToQueue`: `` `queued-${Date.now()}-${Math.random().toString(36).substring(2, 9)}` ``.
    fn draw_id(ctx: &mut Ctx<'_>) -> Js {
        let now = ctx.date_now()?;
        let random = ctx.draw("Math.random")?;
        let Value::Number(random) = random else {
            return Err(error("TypeError", "client-engine: Math.random answered no number"));
        };
        let digits: Vec<u16> = crate::js::number::to_string_radix(random, 36).encode_utf16().collect();
        let (from, to) = if plant::on("mq-random-digits-shifted") { (1, 8) } else { (2, 9) };
        let tail = &digits[from.min(digits.len())..to.min(digits.len())];
        let mut id: Vec<u16> = "queued-".encode_utf16().collect();
        id.extend_from_slice(&to_string(&now)?);
        id.push(u16::from(b'-'));
        id.extend_from_slice(tail);
        Ok(Value::String(Str::from(id)))
    }

    /// The middleware's write after a set (every action's `set`).
    fn write(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        <Self as StoreFamily>::persist(unit, ctx)?;
        Ok(())
    }

    fn update_claimed_message(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value, message: &Value) -> Js<()> {
        // `durableClaims.get(sessionId)?.get(message.id)`: the id is read only when the session has claims.
        let claims = map_get(&unit.family.durable_claims, session_id, "durableClaims")?;
        let claim = if claims.is_nullish() {
            Value::Undefined
        } else {
            map_get(&claims, &id_of(message)?, "claims")?
        };
        if !truthy(&claim) && !plant::on("mq-update-claim-unchecked") {
            return Ok(());
        }
        if truthy(&claim) {
            let next = super::provider_recovery_store::spread_with(&claim, &[("message", message.clone())]);
            unit.family.retain_claim(session_id, &next)?;
        }
        unit.core.update(ctx, |state| {
            Ok(record(&[("queuedMessages", read(state, "queuedMessages", "state.queuedMessages")?)]))
        })?;
        Self::write(unit, ctx)
    }

    fn acknowledge(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value, message_id: &Value) -> Js<()> {
        unit.family.release_claim(session_id, message_id, true)?;
        unit.core.update(ctx, |state| {
            Ok(record(&[("queuedMessages", read(state, "queuedMessages", "state.queuedMessages")?)]))
        })?;
        Self::write(unit, ctx)
    }

    fn add_to_queue(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value, message: &Value) -> Js<()> {
        let id = Self::draw_id(ctx)?;
        let directory = get(message, "directory", "message.directory")?;
        let content = get(message, "content", "message.content")?;
        let attachments = get(message, "attachments", "message.attachments")?;
        let created_at = ctx.date_now()?;
        let send_config = get(message, "sendConfig", "message.sendConfig")?;
        let mut members = vec![
            ("id", id),
            ("directory", directory),
            ("content", content),
            ("attachments", attachments),
            ("createdAt", created_at),
            ("sendConfig", send_config),
        ];
        if plant::on("mq-add-keeps-message-id") {
            members.push(("messageId", get(message, "messageId", "message.messageId")?));
        }
        let queued = record(&members);
        unit.core.update(ctx, |state| {
            let queues = read(state, "queuedMessages", "state.queuedMessages")?;
            let mut queue = rows(&queue_of(&queues, session_id)?, "currentQueue")?;
            queue.push(queued.clone());
            Ok(record(&[("queuedMessages", with_queue(&queues, session_id, array(queue))?)]))
        })?;
        Self::write(unit, ctx)
    }

    fn remove_from_queue(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value, message_id: &Value) -> Js<()> {
        let family = &unit.family;
        unit.core.update(ctx, |state| {
            let queues = read(state, "queuedMessages", "state.queuedMessages")?;
            let current = queue_of(&queues, session_id)?;
            if some_id(&current, message_id)? {
                let index = family.persisted_index(&queues, session_id, message_id)?;
                family.shift_claims_after_removal(session_id, index)?;
            }
            let mut kept = Vec::new();
            for row in rows(&current, "currentQueue.filter")? {
                if !strict_equals(&id_of(&row)?, message_id) {
                    kept.push(row);
                }
            }
            if kept.is_empty() {
                return Ok(record(&[("queuedMessages", without_queue(&queues, session_id)?)]));
            }
            Ok(record(&[("queuedMessages", with_queue(&queues, session_id, array(kept))?)]))
        })?;
        Self::write(unit, ctx)
    }

    fn claim_message(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value, message_id: &Value) -> Js {
        let family = &unit.family;
        let mut claim = Value::Null;
        unit.core.update(ctx, |state| {
            let queues = read(state, "queuedMessages", "state.queuedMessages")?;
            let current = rows(&queue_of(&queues, session_id)?, "currentQueue")?;
            let mut found = None;
            for (index, row) in current.iter().enumerate() {
                if strict_equals(&id_of(row)?, message_id) {
                    found = Some(index);
                    break;
                }
            }
            let Some(index) = found else {
                return Ok(state.clone());
            };
            let message = current[index].clone();
            let at = family.persisted_index(&queues, session_id, &id_of(&message)?)?;
            claim = record(&[("message", message), ("index", Value::Number(at))]);
            family.retain_claim(session_id, &claim)?;
            let kept: Vec<Value> = current.iter().enumerate().filter(|(at, _)| *at != index).map(|(_, row)| row.clone()).collect();
            if kept.is_empty() {
                return Ok(record(&[("queuedMessages", without_queue(&queues, session_id)?)]));
            }
            Ok(record(&[("queuedMessages", with_queue(&queues, session_id, array(kept))?)]))
        })?;
        Self::write(unit, ctx)?;
        Ok(claim)
    }

    fn restore_claimed_message(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value, claim: &Value) -> Js<()> {
        let message = get(claim, "message", "claim.message")?;
        let id = id_of(&message)?;
        let claims = map_get(&unit.family.durable_claims, session_id, "durableClaims")?;
        let held = map_get_opt(&claims, &id, "claims")?;
        let held_index = if held.is_nullish() {
            Value::Undefined
        } else {
            get(&held, "index", "claim.index")?
        };
        let position = if held_index.is_nullish() {
            get(claim, "index", "claim.index")?
        } else {
            held_index
        };
        unit.family.release_claim(session_id, &id, false)?;
        let family = &unit.family;
        unit.core.update(ctx, |state| {
            let queues = read(state, "queuedMessages", "state.queuedMessages")?;
            let current = queue_of(&queues, session_id)?;
            if some_id(&current, &id)? {
                return Ok(state.clone());
            }
            let current = rows(&current, "currentQueue")?;
            let position = to_number(&position);
            let mut hidden_before = 0.0;
            if !plant::on("mq-restore-hidden-uncounted") {
                let claims = map_get(&family.durable_claims, session_id, "durableClaims")?;
                if !claims.is_nullish() {
                    for row in map_values(&claims, "claims")? {
                        if to_number(&get(&row, "index", "row.index")?) < position {
                            hidden_before += 1.0;
                        }
                    }
                }
            }
            let at = math_min(math_max(position - hidden_before, 0.0), current.len() as f64);
            let restored = insert_at(current, at, message.clone());
            Ok(record(&[("queuedMessages", with_queue(&queues, session_id, array(restored))?)]))
        })?;
        Self::write(unit, ctx)
    }

    fn claim_queue(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value) -> Js {
        let family = &unit.family;
        let mut claimed = array(Vec::new());
        unit.core.update(ctx, |state| {
            let queues = read(state, "queuedMessages", "state.queuedMessages")?;
            let current = queue_of(&queues, session_id)?;
            let current_rows = rows(&current, "currentQueue")?;
            if current_rows.is_empty() {
                return Ok(state.clone());
            }
            claimed = current.clone();
            let persisted = family.persisted_queue(&queues)?;
            let full = queue_of(&persisted, session_id)?;
            for message in current_rows {
                let index = find_index(&full, &id_of(&message)?)?;
                family.retain_claim(session_id, &record(&[("message", message), ("index", Value::Number(index))]))?;
            }
            Ok(record(&[("queuedMessages", without_queue(&queues, session_id)?)]))
        })?;
        Self::write(unit, ctx)?;
        Ok(claimed)
    }

    fn restore_claimed_queue(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value, messages: &Value) -> Js<()> {
        let restored = rows(messages, "messages.forEach")?;
        for message in &restored {
            unit.family.release_claim(session_id, &id_of(message)?, false)?;
        }
        if restored.is_empty() {
            return Ok(());
        }
        unit.core.update(ctx, |state| {
            let queues = read(state, "queuedMessages", "state.queuedMessages")?;
            let current = rows(&queue_of(&queues, session_id)?, "currentQueue")?;
            let mut ids = Vec::with_capacity(current.len());
            for row in &current {
                ids.push(id_of(row)?);
            }
            let mut back = Vec::new();
            for message in &restored {
                let id = id_of(message)?;
                if !ids.iter().any(|known| crate::js::same_value_zero(known, &id)) {
                    back.push(message.clone());
                }
            }
            if back.is_empty() {
                return Ok(state.clone());
            }
            let queue = if plant::on("mq-restore-queue-appended") {
                current.into_iter().chain(back).collect()
            } else {
                back.into_iter().chain(current).collect()
            };
            Ok(record(&[("queuedMessages", with_queue(&queues, session_id, array(queue))?)]))
        })?;
        Self::write(unit, ctx)
    }

    fn pop_to_input(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value, message_id: &Value) -> Js {
        let state = unit.core.state();
        let queues = read(&state, "queuedMessages", "state.queuedMessages")?;
        let mut message = Value::Undefined;
        for row in rows(&queue_of(&queues, session_id)?, "currentQueue.find")? {
            if strict_equals(&id_of(&row)?, message_id) {
                message = row;
                break;
            }
        }
        if !truthy(&message) {
            return Ok(Value::Null);
        }
        if plant::on("mq-pop-not-removed") {
            return Ok(message);
        }
        let family = &unit.family;
        unit.core.update(ctx, |previous| {
            let queues = read(previous, "queuedMessages", "prevState.queuedMessages")?;
            let queue = queue_of(&queues, session_id)?;
            let index = family.persisted_index(&queues, session_id, message_id)?;
            family.shift_claims_after_removal(session_id, index)?;
            let mut kept = Vec::new();
            for row in rows(&queue, "queue.filter")? {
                if !strict_equals(&id_of(&row)?, message_id) {
                    kept.push(row);
                }
            }
            if kept.is_empty() {
                return Ok(record(&[("queuedMessages", without_queue(&queues, session_id)?)]));
            }
            Ok(record(&[("queuedMessages", with_queue(&queues, session_id, array(kept))?)]))
        })?;
        Self::write(unit, ctx)?;
        Ok(message)
    }

    fn clear_queue(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value) -> Js<()> {
        unit.family.invalidate_dispatches(session_id)?;
        map_delete(&unit.family.durable_claims, session_id, "durableClaims")?;
        unit.core.update(ctx, |state| {
            let queues = read(state, "queuedMessages", "state.queuedMessages")?;
            Ok(record(&[("queuedMessages", without_queue(&queues, session_id)?)]))
        })?;
        Self::write(unit, ctx)
    }

    fn clear_all(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        // `for (const sessionId of dispatches.keys()) invalidateQueuedDispatches(sessionId)`: each deletes only the
        // entry just visited, so the keys as they are now are the ones visited.
        for (session_id, _) in map_entries(&unit.family.dispatches, "dispatches")? {
            unit.family.invalidate_dispatches(&session_id)?;
        }
        if !plant::on("mq-clear-all-keeps-claims")
            && let Value::Object(object) = &unit.family.durable_claims
            && let Kind::Map(entries) = &mut object.borrow_mut().kind
        {
            entries.clear();
        }
        unit.core.set(ctx, record(&[("queuedMessages", record(&[]))]), &Value::Undefined)?;
        Self::write(unit, ctx)
    }
}

impl StoreFamily for MessageQueueStore {
    const STORE: &'static str = "useMessageQueueStore";
    const EXPORTS: &'static [&'static str] = &["trackQueuedDispatch"];
    const BINDINGS: &'static [&'static str] = &["dispatches", "durableClaims"];
    const LET_BINDINGS: &'static [&'static str] = &[];
    const LOADS_THROUGH_PORTS: bool = true;
    const PERSISTED: bool = true;

    fn load(core: &mut Core) -> Self {
        let mut members = vec![("queuedMessages", record(&[])), ("queueModeEnabled", Value::Bool(true))];
        for name in ACTIONS {
            members.push((name, core.action(name, name)));
        }
        core.init(record(&members));
        MessageQueueStore {
            dispatches: new_map(),
            durable_claims: new_map(),
            storage: Value::Undefined,
        }
    }

    fn loaded(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        unit.family.storage = persist::hydrate(&mut unit.core, ctx, NAME, &persist::Hydration::plain(0.0))?;
        Ok(())
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.dispatches.clone(), self.durable_claims.clone()]
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    /// `partialize: (state) => ({ queuedMessages: persistedQueue(state.queuedMessages), queueModeEnabled })`, written
    /// with the default version 0.
    fn persist(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js {
        let state = unit.core.state();
        let queues = read(&state, "queuedMessages", "state.queuedMessages")?;
        let persisted = unit.family.persisted_queue(&queues)?;
        let mode = read(&state, "queueModeEnabled", "state.queueModeEnabled")?;
        let storage = unit.family.storage.clone();
        persist::write(ctx, &storage, NAME, 0.0, record(&[("queuedMessages", persisted), ("queueModeEnabled", mode)]))
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let first = super::arg(args, 0);
        let second = super::arg(args, 1);
        match callable {
            Callable::Export("trackQueuedDispatch") => return Self::track(unit, first),
            Callable::Handed("isCurrent", captures) => {
                return get(&captures[0], "current", "claim.current");
            }
            Callable::Handed("release", captures) => unit.family.release(&captures[0], &captures[1], &captures[2])?,
            Callable::Action("updateClaimedMessage") => Self::update_claimed_message(unit, ctx, &first, &second)?,
            Callable::Action("acknowledgeClaimedMessage") => Self::acknowledge(unit, ctx, &first, &second)?,
            Callable::Action("addToQueue") => Self::add_to_queue(unit, ctx, &first, &second)?,
            Callable::Action("removeFromQueue") => Self::remove_from_queue(unit, ctx, &first, &second)?,
            Callable::Action("claimMessageForSession") => return Self::claim_message(unit, ctx, &first, &second),
            Callable::Action("restoreClaimedMessage") => Self::restore_claimed_message(unit, ctx, &first, &second)?,
            Callable::Action("claimQueueForSession") => return Self::claim_queue(unit, ctx, &first),
            Callable::Action("restoreClaimedQueue") => Self::restore_claimed_queue(unit, ctx, &first, &second)?,
            Callable::Action("popToInput") => return Self::pop_to_input(unit, ctx, &first, &second),
            Callable::Action("clearQueue") => Self::clear_queue(unit, ctx, &first)?,
            Callable::Action("clearAllQueues") => Self::clear_all(unit, ctx)?,
            Callable::Action("setQueueMode") => {
                let mode = if plant::on("mq-mode-negated") {
                    Value::Bool(!truthy(&first))
                } else {
                    first.clone()
                };
                unit.core.set(ctx, record(&[("queueModeEnabled", mode)]), &Value::Undefined)?;
                Self::write(unit, ctx)?;
                // `void updateDesktopSettings({ queueModeEnabled: enabled })`: the promise is dropped.
                ctx.port("updateDesktopSettings", &[record(&[("queueModeEnabled", first)])])?;
            }
            Callable::Action("getQueueForSession") => {
                let queues = read(&unit.core.state(), "queuedMessages", "get().queuedMessages")?;
                if plant::on("mq-get-unknown-undefined") {
                    return get_value_key_opt(&queues, &first);
                }
                return queue_of(&queues, &first);
            }
            _ => {}
        }
        Ok(Value::Undefined)
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<MessageQueueStore>::load())
}
