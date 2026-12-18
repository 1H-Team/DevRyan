//! `packages/ui/src/sync/streaming.ts` (family `streaming`, package C13): which message streams in each session and
//! each message's lifecycle phase, a zustand store of two Maps, each copied on its first write of a call (never
//! changed in place once published). `updateStreamingState(state)` derives it from a directory's state (statuses,
//! messages, parts) at the step's clock; `settleStreamingSessions(sessionIDs, completedAt = Date.now())` completes the
//! named sessions' streams. Inlined: session-working's assistant predicates. bootstrap calls
//! `settleStreamingSessions` through its port; those calls are this family's inputs too.

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Proto, Value, get, get_key, iterate, own_entries, s, spread_into, strict_equals, truthy};
use crate::plant;

use super::projection::numeric;
use super::session_working::{is_live_assistant_message, is_terminal_assistant_message};
use super::store::{Callable, Core, StoreFamily, Unit, copy_map, map_delete, map_entries, map_get, map_set, new_map, read, record};

const STREAMING_HEARTBEAT_MS: f64 = 1000.0;
/// `MAX_COMPLETED_STREAM_STATES`.
const MAX_COMPLETED_STREAM_STATES: usize = 32;
/// `COMPLETED_STREAM_STATE_TTL_MS`.
const COMPLETED_STREAM_STATE_TTL_MS: f64 = 5.0 * 60_000.0;

/// The module (no binding besides the store).
pub struct Streaming;

/// `{ ...existing, ...members }`.
fn spread_with(existing: &Value, members: &[(&str, Value)]) -> Value {
    let mut props = Props::default();
    spread_into(&mut props, existing);
    for (key, value) in members {
        props.set(s(key), value.clone());
    }
    Value::Object(Obj::new(Kind::Object(Proto::Object), props))
}

/// `state.phase === phase` of a lifecycle record.
fn phase_is(state: &Value, phase: &str) -> Js<bool> {
    Ok(get(state, "phase", "state.phase")?.is_str(phase))
}

/// `pruneCompletedStreamStates(states, now)`: completed lifecycles past the TTL or beyond the newest 32 dropped from
/// `states` (changed in place).
fn prune_completed(states: &Value, now: f64) -> Js<()> {
    let mut completed = 0usize;
    for (_, state) in map_entries(states, "states")? {
        if phase_is(&state, "completed")? {
            completed += 1;
        }
    }
    if completed == 0 {
        return Ok(());
    }
    let mut ranked: Vec<(Value, f64)> = Vec::new();
    for (message_id, state) in map_entries(states, "states")? {
        if !phase_is(&state, "completed")? {
            continue;
        }
        let completed_at = match get(&state, "completedAt", "state.completedAt")? {
            value if value.is_nullish() => get(&state, "lastUpdateAt", "state.lastUpdateAt")?,
            value => value,
        };
        let completed_at = numeric(&completed_at)?;
        let ttl = if plant::on("streaming-ttl-ignored") {
            f64::INFINITY
        } else {
            COMPLETED_STREAM_STATE_TTL_MS
        };
        if now - completed_at > ttl {
            map_delete(states, &message_id, "states")?;
            completed -= 1;
            continue;
        }
        ranked.push((message_id, completed_at));
    }
    let limit = if plant::on("streaming-tail-off-by-one") {
        MAX_COMPLETED_STREAM_STATES - 1
    } else {
        MAX_COMPLETED_STREAM_STATES
    };
    if completed <= limit {
        return Ok(());
    }
    // ranked.sort((left, right) => left[1] - right[1]): a stable sort (a NaN difference keeps the order).
    let mut items: Vec<Value> = (0..ranked.len()).map(|at| Value::Number(at as f64)).collect();
    crate::js::sort_by(&mut items, &mut |left, right| {
        let (a, b) = (ranked[crate::js::to_number(left) as usize].1, ranked[crate::js::to_number(right) as usize].1);
        Ok(if plant::on("streaming-tail-newest-dropped") { b - a } else { a - b })
    })?;
    for item in items.iter().take(completed - limit) {
        map_delete(states, &ranked[crate::js::to_number(item) as usize].0, "states")?;
    }
    Ok(())
}

/// `selectStreamingAssistantMessage(messages, state)`: the newest assistant message of the current turn with parts
/// or a terminal state, else the newest empty assistant shell of that turn, else `null`.
fn select_streaming_assistant(messages: &Value, state: &Value) -> Js {
    let length = numeric(&get(messages, "length", "messages.length")?)?;
    let mut fallback = Value::Null;
    let mut at = length - 1.0;
    while at >= 0.0 {
        let message = get_key(messages, &s(&crate::js::number::to_string(at)), "messages[i]")?;
        let role = get(&message, "role", "message.role")?;
        if role.is_str("user") && !plant::on("streaming-user-turn-crossed") {
            break;
        }
        if !role.is_str("assistant") {
            at -= 1.0;
            continue;
        }
        let part_map = get(state, "part", "state.part")?;
        let id = get(&message, "id", "message.id")?;
        let parts = crate::js::get_value_key_opt(&part_map, &id)?;
        let count = match if parts.is_nullish() {
            Value::Undefined
        } else {
            get(&parts, "length", "state.part[message.id]?.length")?
        } {
            value if value.is_nullish() => 0.0,
            value => numeric(&value)?,
        };
        if count > 0.0 || is_terminal_assistant_message(&message) {
            return Ok(message);
        }
        if !truthy(&fallback) {
            fallback = message;
        }
        at -= 1.0;
    }
    Ok(fallback)
}

impl Streaming {
    /// `settleStreamingSessions(sessionIDs, completedAt = Date.now())`.
    fn settle(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js {
        let session_ids = args.first().cloned().unwrap_or(Value::Undefined);
        let completed_at = match args.get(1) {
            Some(value) if !matches!(value, Value::Undefined) => value.clone(),
            _ => ctx.date_now()?,
        };
        let current = unit.core.state();
        let current_ids = read(&current, "streamingMessageIds", "current.streamingMessageIds")?;
        let current_states = read(&current, "messageStreamStates", "current.messageStreamStates")?;
        let mut next_ids = current_ids.clone();
        let mut next_states = current_states.clone();
        for session_id in iterate(&session_ids, "sessionIDs")? {
            let message_id = map_get(&current_ids, &session_id, "current.streamingMessageIds")?;
            if !truthy(&message_id) {
                continue;
            }
            if strict_equals(&next_ids, &current_ids) {
                next_ids = copy_map(&current_ids, "current.streamingMessageIds")?;
            }
            map_set(&next_ids, session_id, Value::Null, "nextStreamingIds")?;
            let existing = map_get(&current_states, &message_id, "current.messageStreamStates")?;
            if !truthy(&existing) || (phase_is(&existing, "completed")? && !plant::on("streaming-settle-recompletes")) {
                continue;
            }
            if strict_equals(&next_states, &current_states) {
                next_states = copy_map(&current_states, "current.messageStreamStates")?;
            }
            let settled = spread_with(&existing, &[("phase", Value::str("completed")), ("completedAt", completed_at.clone())]);
            map_set(&next_states, message_id, settled, "nextStreamStates")?;
        }
        if strict_equals(&next_ids, &current_ids) && strict_equals(&next_states, &current_states) {
            return Ok(Value::Undefined);
        }
        if !strict_equals(&next_states, &current_states) {
            prune_completed(&next_states, numeric(&completed_at)?)?;
        }
        let next = record(&[("streamingMessageIds", next_ids), ("messageStreamStates", next_states)]);
        unit.core.set(ctx, next, &Value::Undefined)?;
        Ok(Value::Undefined)
    }

    /// `updateStreamingState(state)`.
    fn update(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js {
        let state = args.first().cloned().unwrap_or(Value::Undefined);
        let now = numeric(&ctx.date_now()?)?;
        let current = unit.core.state();
        let current_ids = read(&current, "streamingMessageIds", "currentStore.streamingMessageIds")?;
        let current_states = read(&current, "messageStreamStates", "currentStore.messageStreamStates")?;
        let next_ids = new_map();
        let mut next_states = current_states.clone();
        let mut changed = false;

        // const setStreamState = (messageID, value) => { copy on the first write; nextStreamStates.set(...) }
        let set_stream_state = |next_states: &mut Value, message_id: Value, value: Value| -> Js<()> {
            if strict_equals(next_states, &current_states) {
                *next_states = copy_map(&current_states, "currentStreamStates")?;
            }
            map_set(next_states, message_id, value, "nextStreamStates")
        };

        let mut busy: Vec<Value> = Vec::new();
        let add_busy = |busy: &mut Vec<Value>, id: Value| {
            if !busy.iter().any(|known| strict_equals(known, &id)) {
                busy.push(id);
            }
        };
        let statuses = get(&state, "session_status", "state.session_status")?;
        let status_source = if statuses.is_nullish() { record(&[]) } else { statuses.clone() };
        for (session_id, status) in entries(&status_source, "Object.entries(state.session_status ?? {})")? {
            let kind = get(&status, "type", "(status as SessionStatus).type")?;
            if kind.is_str("busy") || (kind.is_str("retry") && !plant::on("streaming-retry-not-busy")) {
                add_busy(&mut busy, Value::String(session_id));
            }
        }

        let message_map = get(&state, "message", "state.message")?;
        for (session_id, messages) in entries(&message_map, "Object.entries(state.message)")? {
            let id = Value::String(session_id.clone());
            if busy.iter().any(|known| strict_equals(known, &id)) {
                continue;
            }
            let own_status = if statuses.is_nullish() {
                Value::Undefined
            } else {
                crate::js::get_key_opt(&statuses, &session_id)
            };
            if truthy(&own_status) {
                continue;
            }
            let candidate = select_streaming_assistant(&messages, &state)?;
            let candidate_parts = if truthy(&candidate) {
                let part_map = get(&state, "part", "state.part")?;
                crate::js::get_value_key_opt(&part_map, &get(&candidate, "id", "streamingCandidate.id")?)?
            } else {
                Value::Undefined
            };
            let candidate = if candidate.is_nullish() { Value::Undefined } else { candidate };
            if !plant::on("streaming-recovery-off") && is_live_assistant_message(&candidate, &candidate_parts)? {
                add_busy(&mut busy, id);
            }
        }

        // const completeStreamingMessage = (sessionID, msgId) => { ... }
        let complete = |next_states: &mut Value, changed: &mut bool, session_id: Value, message_id: Value| -> Js<()> {
            map_set(&next_ids, session_id, Value::Null, "nextStreamingIds")?;
            let existing = map_get(next_states, &message_id, "nextStreamStates")?;
            if truthy(&existing) && phase_is(&existing, "streaming")? {
                let done = spread_with(&existing, &[("phase", Value::str("completed")), ("completedAt", Value::Number(now))]);
                set_stream_state(next_states, message_id, done)?;
            }
            *changed = true;
            Ok(())
        };

        for session_id in busy.clone() {
            let messages = crate::js::get_value_key_opt(&message_map, &session_id)?;
            if !truthy(&messages) || numeric(&get(&messages, "length", "messages.length")?)? == 0.0 {
                continue;
            }
            let streaming = select_streaming_assistant(&messages, &state)?;
            if !truthy(&streaming) {
                let previous = map_get(&current_ids, &session_id, "currentStreamingIds")?;
                if truthy(&previous) {
                    complete(&mut next_states, &mut changed, session_id, previous)?;
                }
                continue;
            }
            let streaming_id = get(&streaming, "id", "streamingMsg.id")?;
            let previous = map_get(&current_ids, &session_id, "currentStreamingIds")?;
            if !strict_equals(&previous, &streaming_id) {
                changed = true;
            }
            map_set(&next_ids, session_id, streaming_id.clone(), "nextStreamingIds")?;
            let existing = map_get(&next_states, &streaming_id, "nextStreamStates")?;
            if !truthy(&existing) || !phase_is(&existing, "streaming")? {
                let started = if existing.is_nullish() {
                    Value::Number(now)
                } else {
                    match get(&existing, "startedAt", "existing?.startedAt")? {
                        value if value.is_nullish() || plant::on("streaming-start-reset") => Value::Number(now),
                        value => value,
                    }
                };
                let fresh = record(&[("phase", Value::str("streaming")), ("startedAt", started), ("lastUpdateAt", Value::Number(now))]);
                set_stream_state(&mut next_states, streaming_id, fresh)?;
                changed = true;
            } else {
                let heartbeat = if plant::on("streaming-heartbeat-every-call") {
                    0.0
                } else {
                    STREAMING_HEARTBEAT_MS
                };
                if now - numeric(&get(&existing, "lastUpdateAt", "existing.lastUpdateAt")?)? >= heartbeat {
                    let beat = spread_with(&existing, &[("lastUpdateAt", Value::Number(now))]);
                    set_stream_state(&mut next_states, streaming_id, beat)?;
                    changed = true;
                }
            }
        }

        for (session_id, message_id) in map_entries(&current_ids, "currentStreamingIds")? {
            if !truthy(&message_id) {
                continue;
            }
            if busy.iter().any(|known| strict_equals(known, &session_id)) {
                continue;
            }
            complete(&mut next_states, &mut changed, session_id, message_id)?;
        }

        if changed && !plant::on("streaming-change-dropped") {
            if !strict_equals(&next_states, &current_states) {
                prune_completed(&next_states, now)?;
            }
            let next = record(&[("streamingMessageIds", next_ids), ("messageStreamStates", next_states)]);
            unit.core.set(ctx, next, &Value::Undefined)?;
        }
        Ok(Value::Undefined)
    }
}

/// `Object.entries(value)` (the engine's TypeError on `null` and `undefined`).
fn entries(value: &Value, expression: &str) -> Js<Vec<(crate::js::Str, Value)>> {
    match value {
        Value::Object(object) => Ok(own_entries(object)),
        Value::Undefined | Value::Null => Err(crate::js::error(
            "TypeError",
            &format!("client-engine: {expression} of {}", crate::js::type_of(value)),
        )),
        Value::String(text) => Ok(text
            .iter()
            .enumerate()
            .map(|(at, unit)| (s(&at.to_string()), Value::String(vec![*unit].into())))
            .collect()),
        _ => Ok(Vec::new()),
    }
}

impl StoreFamily for Streaming {
    const STORE: &'static str = "useStreamingStore";
    const EXPORTS: &'static [&'static str] = &["settleStreamingSessions", "updateStreamingState"];
    const BINDINGS: &'static [&'static str] = &[];
    const LET_BINDINGS: &'static [&'static str] = &[];

    fn load(core: &mut Core) -> Self {
        core.init(record(&[("streamingMessageIds", new_map()), ("messageStreamStates", new_map())]));
        Streaming
    }

    fn bindings(&self) -> Vec<Value> {
        Vec::new()
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        match callable {
            Callable::Export("settleStreamingSessions") => Streaming::settle(unit, ctx, args),
            Callable::Export("updateStreamingState") => Streaming::update(unit, ctx, args),
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<Streaming>::load())
}
