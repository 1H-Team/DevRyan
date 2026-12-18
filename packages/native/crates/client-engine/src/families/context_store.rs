//! `packages/ui/src/stores/contextStore.ts` (family `context-store`, package C27): the per-session model, agent,
//! agent model and variant selections, the context usage and the edit modes, a zustand store of Maps behind the
//! persist middleware (`persist.rs`; name `context-store`, version 2, the Maps partialized to entry arrays, the store's
//! own `migrate` and `merge`) and the dev-gated devtools middleware (a pass-through outside a development build),
//! beside one module binding: `deferredContextWorkBySession`, a Map of the deferred work per session (each
//! `{ cancelled, timers }`), which clearing a session cancels. Inlined: `migratePersistedContextUsage` (an export),
//! `contextUsageUtils`' `getContextUsageFromMessages` and `isSameSessionContextUsage` and `tokenUtils`'
//! `extractTokenBreakdownFromMessage` (the `context-usage` family's Rust), `modelContextCapacity`'s unavailable
//! capacity, and `permissionUtils`' `getAgentDefaultEditPermission` (with no window, `"ask"`).
//!
//! - While the module loads: `createJSONStorage(() => getSafeStorage())` (a load call), then three reads of `window`
//!   (the devtools middleware's extension, the persist middleware's default storage, the state's `hasHydrated:
//!   typeof window === "undefined"`), each a load read; a window there is refused (no recording holds one). Then the
//!   hydration: a stored copy of another version goes through the store's `migrate` (the usage rows through
//!   `migratePersistedContextUsage`, a row it answers null for dropped), then the store's `merge` (entry arrays into
//!   Maps, `{ ...current, ...persisted, ... }`, `hasHydrated: true`), and a migrated copy is written back.
//! - `getContextUsage` answers the usage at once and stores it from a `queueMicrotask` job (one job on both engines,
//!   so no engine-dependent site, decision CD6; `tests/job_order.rs` pins the job's place among promise reactions),
//!   unless the session was cleared first. `pollForTokenUpdates` polls after 2 s, then every second, up to its
//!   attempts, through timers the session's deferred work holds.
//! - Every `set` writes the partialized copy (the middleware), even when nothing changed.

use crate::ctx::Ctx;
use crate::js::{
    Js, Kind, Obj, Props, Proto, Value, error, get, is_finite_number, iterate, less_than, math_max, member, not_an_object, s, same_value_zero, spread_into,
    strict_equals, to_number, to_primitive_number, to_string, truthy, type_of,
};
use crate::plant;

use super::persist;
use super::store::{
    Callable, Core, Handle, Shared, StoreFamily, Unit, map_delete, map_entries, map_get, map_has, map_set, map_size, new_map, new_set, read, record, set_add,
    set_delete, with_unit,
};
use super::{arg, context_usage, model_context_capacity};

/// The module ports (export names; the port map names the modules).
pub const PORTS: &[&str] = &["getSafeStorage"];
/// The module state the port map names.
pub const BINDINGS: &[&str] = &["deferredContextWorkBySession"];

const NAME: &str = "context-store";
const VERSION: f64 = 2.0;
const GLOBAL_EDIT_MODE_SESSION_ID: &str = "__global__";
const EDIT_PERMISSION_SEQUENCE: [&str; 3] = ["ask", "allow", "full"];

/// The state's members that hold Maps, in the order the module makes them.
const MAPS: [&str; 7] = [
    "sessionModelSelections",
    "sessionAgentSelections",
    "sessionAgentModelSelections",
    "sessionAgentModelVariantSelections",
    "currentAgentContext",
    "sessionContextUsage",
    "sessionAgentEditModes",
];

const ACTIONS: [&str; 17] = [
    "clearSessionContext",
    "saveSessionModelSelection",
    "getSessionModelSelection",
    "saveSessionAgentSelection",
    "getSessionAgentSelection",
    "saveAgentModelForSession",
    "getAgentModelForSession",
    "saveAgentModelVariantForSession",
    "getAgentModelVariantForSession",
    "getContextUsage",
    "updateSessionContextUsage",
    "initializeSessionContextUsage",
    "pollForTokenUpdates",
    "getCurrentAgent",
    "getSessionAgentEditMode",
    "setSessionAgentEditMode",
    "toggleSessionAgentEditMode",
];

type H = Handle<ContextStore>;

/// The module: the deferred work per session, and the storage the persist middleware took when it loaded.
pub struct ContextStore {
    /// `deferredContextWorkBySession`.
    deferred: Value,
    storage: Value,
    handle: H,
}

fn plain(props: Props) -> Value {
    Value::Object(Obj::new(Kind::Object(Proto::Object), props))
}

fn array(items: Vec<Value>) -> Value {
    Value::Object(Obj::array(items))
}

/// `[a, b] = value` (array destructuring through the iterator): the first two items, `undefined` past the end.
fn pair(value: &Value, expression: &str) -> Js<(Value, Value)> {
    if value.is_nullish() {
        return Err(error("TypeError", &format!("client-engine: {expression} is not iterable")));
    }
    if matches!(value, Value::String(_)) {
        return Err(error(
            "TypeError",
            &format!("client-engine: destructuring a string in {expression} is not reproduced"),
        ));
    }
    let mut items = iterate(value, expression)?.into_iter();
    Ok((items.next().unwrap_or(Value::Undefined), items.next().unwrap_or(Value::Undefined)))
}

/// `new Map(source)`: `undefined` and `null` give an empty Map; an iterable gives its entries, each an object whose
/// `0` and `1` are the key and the value (anything else the engine's TypeError).
fn map_from(source: &Value, expression: &str) -> Js {
    let map = new_map();
    if source.is_nullish() {
        return Ok(map);
    }
    if matches!(source, Value::String(_)) {
        // A string iterates its characters, none an entry object.
        let empty = matches!(source, Value::String(text) if text.is_empty());
        return if empty {
            Ok(map)
        } else {
            Err(error("TypeError", &format!("client-engine: new Map({expression}): an entry is no object")))
        };
    }
    for item in iterate(source, expression)? {
        if !matches!(item, Value::Object(_)) {
            return Err(error("TypeError", &format!("client-engine: new Map({expression}): an entry is no object")));
        }
        let key = member(&item, &s("0")).unwrap_or(Value::Undefined);
        let value = member(&item, &s("1")).unwrap_or(Value::Undefined);
        map_set(&map, key, value, expression)?;
    }
    Ok(map)
}

/// `list.forEach(callback)` / `list.map(callback)` of an array, its present members; any other value has no such
/// method here (a JSON value never has one): the engine's TypeError.
fn present_members(list: &Value, method: &str, expression: &str) -> Js<Vec<Value>> {
    match list.as_object() {
        Some(object) if object.is_array() => Ok(object.present_elements().unwrap_or_default()),
        _ if list.is_nullish() => Err(not_an_object(list, expression)),
        _ => Err(error("TypeError", &format!("client-engine: {expression}.{method} is not a function"))),
    }
}

/// `Math.max(0, value)` (the value converted to a number).
fn max0(value: &Value) -> Js<f64> {
    Ok(math_max(0.0, to_number(&to_primitive_number(value)?)))
}

/// `migratePersistedContextUsage(value)`.
pub fn migrate_usage(value: &Value) -> Js {
    if !truthy(value) || type_of(value) != "object" {
        return Ok(Value::Null);
    }
    let legacy = value;
    let breakdown = get(legacy, "tokenBreakdown", "legacy.tokenBreakdown")?;
    let detailed_active = if truthy(&breakdown) {
        let input = max0(&get(&breakdown, "input", "breakdown.input")?)?;
        let cache_read = max0(&get(&breakdown, "cacheRead", "breakdown.cacheRead")?)?;
        let cache_write = if plant::on("cs-migrate-cache-write-dropped") {
            0.0
        } else {
            max0(&get(&breakdown, "cacheWrite", "breakdown.cacheWrite")?)?
        };
        input + cache_read + cache_write
    } else {
        0.0
    };
    let total_tokens = get(legacy, "totalTokens", "legacy.totalTokens")?;
    let legacy_total = if is_finite_number(&total_tokens) {
        math_max(0.0, to_number(&total_tokens))
    } else {
        0.0
    };
    let active_given = get(legacy, "activeInputTokens", "legacy.activeInputTokens")?;
    let active = if is_finite_number(&active_given) {
        math_max(0.0, to_number(&active_given))
    } else if detailed_active > 0.0 && !plant::on("cs-migrate-total-first") {
        detailed_active
    } else {
        legacy_total
    };
    let capacity_limit = get(legacy, "capacityLimit", "legacy.capacityLimit")?;
    let percentage = match capacity_limit {
        Value::Number(limit) if limit > 0.0 => Value::Number(if plant::on("cs-migrate-percentage-ratio") {
            active / limit
        } else {
            active / limit * 100.0
        }),
        _ => {
            let given = get(legacy, "percentage", "legacy.percentage")?;
            if given.is_nullish() { Value::Null } else { given }
        }
    };
    let related_given = get(legacy, "relatedSubagentSessions", "legacy.relatedSubagentSessions")?;
    let related = if related_given.is_nullish() {
        None
    } else {
        let Some(object) = related_given.as_object().filter(|object| object.is_array()) else {
            return Err(error("TypeError", "client-engine: legacyRelatedSessions.map is not a function"));
        };
        let present = object.present_elements_indexed();
        if present.len() != object.array_len().unwrap_or(0) as usize {
            return Err(error("TypeError", "client-engine: a related session list with holes is not reproduced"));
        }
        let mut sessions = Vec::with_capacity(present.len());
        for (_, session) in present {
            let mut normalized = Props::default();
            spread_into(&mut normalized, &session);
            if !plant::on("cs-migrate-session-total-kept") {
                normalized.remove(&s("totalTokens"));
            }
            if session.is_nullish() {
                return Err(not_an_object(&session, "session.activeInputTokens"));
            }
            let given = get(&session, "activeInputTokens", "session.activeInputTokens")?;
            let total = get(&session, "totalTokens", "session.totalTokens")?;
            let tokens = if matches!(given, Value::Number(_)) {
                given
            } else if matches!(total, Value::Number(_)) {
                total
            } else {
                Value::Number(0.0)
            };
            normalized.set(s("activeInputTokens"), tokens);
            sessions.push(plain(normalized));
        }
        Some(sessions)
    };
    let mut props = Props::default();
    spread_into(&mut props, legacy);
    props.remove(&s("totalTokens"));
    props.remove(&s("relatedSubagentTotalTokens"));
    props.set(s("activeInputTokens"), Value::Number(active));
    props.set(s("percentage"), percentage);
    let last_output = get(legacy, "lastOutputTokens", "legacy.lastOutputTokens")?;
    let last_output = if matches!(last_output, Value::Number(_)) {
        last_output
    } else {
        let output = if breakdown.is_nullish() {
            Value::Undefined
        } else {
            get(&breakdown, "output", "breakdown.output")?
        };
        if output.is_nullish() { Value::Number(0.0) } else { output }
    };
    props.set(s("lastOutputTokens"), last_output);
    let source = get(legacy, "source", "legacy.source")?;
    props.set(s("source"), Value::str(if source.is_str("meridian") { "meridian" } else { "message-fallback" }));
    let updated_at = get(legacy, "updatedAt", "legacy.updatedAt")?;
    props.set(
        s("updatedAt"),
        if matches!(updated_at, Value::Number(_)) {
            updated_at
        } else {
            Value::Number(0.0)
        },
    );
    let token_breakdown = if truthy(&breakdown) {
        let mut copy = Props::default();
        spread_into(&mut copy, &breakdown);
        copy.set(s("total"), Value::Number(active));
        plain(copy)
    } else {
        record(&[
            ("input", Value::Number(active)),
            ("output", Value::Number(0.0)),
            ("reasoning", Value::Number(0.0)),
            ("cacheRead", Value::Number(0.0)),
            ("cacheWrite", Value::Number(0.0)),
            ("total", Value::Number(active)),
        ])
    };
    props.set(s("tokenBreakdown"), token_breakdown);
    if let Some(sessions) = &related {
        props.set(s("relatedSubagentSessions"), array(sessions.clone()));
    }
    let given_related = get(legacy, "relatedSubagentActiveInputTokens", "legacy.relatedSubagentActiveInputTokens")?;
    let legacy_related = get(legacy, "relatedSubagentTotalTokens", "legacy.relatedSubagentTotalTokens")?;
    let related_tokens = if matches!(given_related, Value::Number(_)) {
        given_related
    } else if matches!(legacy_related, Value::Number(_)) {
        legacy_related
    } else {
        match &related {
            None => Value::Undefined,
            Some(sessions) => {
                let mut sum = 0.0;
                for session in sessions {
                    sum += to_number(&get(session, "activeInputTokens", "session.activeInputTokens")?);
                }
                Value::Number(sum)
            }
        }
    };
    props.set(s("relatedSubagentActiveInputTokens"), related_tokens);
    Ok(plain(props))
}

/// `rows.map(([sessionId, usage]) => [sessionId, migratePersistedContextUsage(usage)]).filter((entry) => entry[1] !==
/// null)`.
fn migrate_rows(rows: &Value, expression: &str) -> Js {
    let mut kept = Vec::new();
    for row in present_members(rows, "map", expression)? {
        let (session_id, usage) = pair(&row, "[sessionId, usage]")?;
        let migrated = migrate_usage(&usage)?;
        if matches!(migrated, Value::Null) && !plant::on("cs-null-usage-kept") {
            continue;
        }
        kept.push(array(vec![session_id, migrated]));
    }
    Ok(array(kept))
}

/// The store's `migrate(persistedState)`: the usage rows migrated, every other member as stored.
fn migrate(_ctx: &mut Ctx<'_>, persisted: &Value, _version: &Value) -> Js {
    let rows = if persisted.is_nullish() {
        Value::Undefined
    } else {
        member(persisted, &s("sessionContextUsage")).unwrap_or(Value::Undefined)
    };
    if !truthy(&rows) {
        return Ok(persisted.clone());
    }
    let mut props = Props::default();
    spread_into(&mut props, persisted);
    props.set(s("sessionContextUsage"), migrate_rows(&rows, "persistedState.sessionContextUsage")?);
    Ok(plain(props))
}

/// `persistedState?.<key>`.
fn stored(persisted: &Value, key: &str) -> Value {
    if persisted.is_nullish() {
        Value::Undefined
    } else {
        member(persisted, &s(key)).unwrap_or(Value::Undefined)
    }
}

/// `rows.forEach(([sessionId, agentArray]) => map.set(sessionId, new Map(agentArray)))` into a new Map.
fn nested_maps(persisted: &Value, key: &str) -> Js {
    let map = new_map();
    let rows = stored(persisted, key);
    if truthy(&rows) {
        for row in present_members(&rows, "forEach", key)? {
            let (session_id, agents) = pair(&row, "[sessionId, agentArray]")?;
            map_set(&map, session_id, map_from(&agents, "agentArray")?, key)?;
        }
    }
    Ok(map)
}

/// The store's `merge(persistedState, currentState)`.
fn merge(_ctx: &mut Ctx<'_>, persisted: &Value, current: &Value) -> Js {
    let agent_models = nested_maps(persisted, "sessionAgentModelSelections")?;
    let variants = new_map();
    let variant_rows = stored(persisted, "sessionAgentModelVariantSelections");
    if truthy(&variant_rows) {
        for row in present_members(&variant_rows, "forEach", "sessionAgentModelVariantSelections")? {
            let (session_id, agents) = pair(&row, "[sessionId, agentArray]")?;
            let agent_map = new_map();
            for agent in present_members(&agents, "forEach", "agentArray")? {
                let (agent_name, models) = pair(&agent, "[agentName, modelArray]")?;
                map_set(&agent_map, agent_name, map_from(&models, "modelArray")?, "agentMap")?;
            }
            map_set(&variants, session_id, agent_map, "agentModelVariantSelections")?;
        }
    }
    let edit_modes = nested_maps(persisted, "sessionAgentEditModes")?;
    let or_empty = |value: Value| if truthy(&value) { value } else { array(Vec::new()) };
    let model_selections = map_from(&or_empty(stored(persisted, "sessionModelSelections")), "sessionModelSelections")?;
    let agent_selections = map_from(&or_empty(stored(persisted, "sessionAgentSelections")), "sessionAgentSelections")?;
    let agent_context = map_from(&or_empty(stored(persisted, "currentAgentContext")), "currentAgentContext")?;
    let usage_rows = or_empty(stored(persisted, "sessionContextUsage"));
    let usage = map_from(&migrate_rows(&usage_rows, "persistedState.sessionContextUsage")?, "sessionContextUsage")?;
    let mut props = Props::default();
    spread_into(&mut props, current);
    if !plant::on("cs-merge-persisted-unspread") {
        spread_into(&mut props, persisted);
    }
    props.set(s("sessionModelSelections"), model_selections);
    props.set(s("sessionAgentSelections"), agent_selections);
    props.set(s("sessionAgentModelSelections"), agent_models);
    props.set(s("sessionAgentModelVariantSelections"), variants);
    props.set(s("currentAgentContext"), agent_context);
    props.set(s("sessionContextUsage"), usage);
    props.set(s("sessionAgentEditModes"), edit_modes);
    props.set(s("hasHydrated"), Value::Bool(!plant::on("cs-hydrated-unset")));
    Ok(plain(props))
}

/// `Array.from(map.entries())`, each entry's value through `value`.
fn entries_of(map: &Value, expression: &str, value: impl Fn(&Value) -> Js) -> Js {
    let mut out = Vec::new();
    for (key, item) in map_entries(map, expression)? {
        out.push(array(vec![key, value(&item)?]));
    }
    Ok(array(out))
}

/// The store's `partialize(state)`: each Map as entry arrays, nested Maps too.
fn partialize(state: &Value) -> Js {
    let plain_value = |value: &Value| Ok(value.clone());
    let nested = |value: &Value| entries_of(value, "agentMap", |inner| Ok(inner.clone()));
    let twice = |value: &Value| entries_of(value, "agentMap", |models| entries_of(models, "modelMap", |inner| Ok(inner.clone())));
    let field = |key: &str| read(state, key, "state");
    let mut members = vec![
        (
            "sessionModelSelections",
            entries_of(&field("sessionModelSelections")?, "state.sessionModelSelections", plain_value)?,
        ),
        (
            "sessionAgentSelections",
            entries_of(&field("sessionAgentSelections")?, "state.sessionAgentSelections", plain_value)?,
        ),
        (
            "sessionAgentModelSelections",
            entries_of(&field("sessionAgentModelSelections")?, "state.sessionAgentModelSelections", nested)?,
        ),
        (
            "sessionAgentModelVariantSelections",
            entries_of(&field("sessionAgentModelVariantSelections")?, "state.sessionAgentModelVariantSelections", twice)?,
        ),
        (
            "currentAgentContext",
            entries_of(&field("currentAgentContext")?, "state.currentAgentContext", plain_value)?,
        ),
        (
            "sessionContextUsage",
            entries_of(&field("sessionContextUsage")?, "state.sessionContextUsage", plain_value)?,
        ),
        (
            "sessionAgentEditModes",
            entries_of(&field("sessionAgentEditModes")?, "state.sessionAgentEditModes", nested)?,
        ),
    ];
    if plant::on("cs-partialize-usage-dropped") {
        members.retain(|(key, _)| *key != "sessionContextUsage");
    }
    Ok(record(&members))
}

/// `map.get(key) || null`.
fn get_or_null(map: &Value, key: &Value, expression: &str) -> Js {
    let found = map_get(map, key, expression)?;
    let missing = if plant::on("cs-missing-read-undefined") {
        Value::Undefined
    } else {
        Value::Null
    };
    Ok(if truthy(&found) { found } else { missing })
}

/// `withoutSession(source, sessionId)`: the same Map when it has no such key, else a copy without it.
fn without_session(source: &Value, session_id: &Value, expression: &str) -> Js {
    if !map_has(source, session_id, expression)? {
        return Ok(source.clone());
    }
    let next = map_from(source, expression)?;
    map_delete(&next, session_id, expression)?;
    Ok(next)
}

/// `getAgentDefaultEditPermission(agentName)`: with no agent name `"ask"` and no read; else `typeof window` is read,
/// and with no window the agent has no definition: `"ask"`. A window (the config store's agents) is refused.
fn default_edit_permission(ctx: &mut Ctx<'_>, agent_name: &Value) -> Js {
    if !truthy(agent_name) {
        return Ok(Value::str("ask"));
    }
    if ctx.global_defined("window")? {
        return Err(ctx.refuse("an agent's default edit permission read from a window's config store, which no recording answers yet".into()));
    }
    Ok(Value::str("ask"))
}

/// A defaulted parameter: the argument, else (missing or undefined) the default's value.
fn defaulted(ctx: &mut Ctx<'_>, args: &[Value], index: usize, agent_name: &Value) -> Js {
    let given = arg(args, index);
    if matches!(given, Value::Undefined) {
        default_edit_permission(ctx, agent_name)
    } else {
        Ok(given)
    }
}

/// `EDIT_PERMISSION_SEQUENCE.indexOf(mode)`.
fn sequence_index(mode: &Value) -> Option<usize> {
    EDIT_PERMISSION_SEQUENCE.iter().position(|known| mode.is_str(known))
}

/// `messages.get(sessionId) || []`.
fn session_messages(messages: &Value, session_id: &Value) -> Js {
    let found = map_get(messages, session_id, "messages")?;
    Ok(if truthy(&found) { found } else { array(Vec::new()) })
}

fn usage_from_messages(ctx: &mut Ctx<'_>, messages: &Value, capacity: &Value) -> Js {
    context_usage::call(ctx, "getContextUsageFromMessages", &[messages.clone(), capacity.clone()]).expect("an export of context-usage")
}

/// `isSameSessionContextUsage(a, b)`.
fn same_usage(a: &Value, b: &Value) -> Js<bool> {
    if plant::on("cs-usage-never-same") {
        return Ok(false);
    }
    context_usage::same_session_usage(a, b)
}

// ---------------------------------------------------------------- the deferred work

fn deferred_of(unit: &Unit<ContextStore>) -> Value {
    unit.family.deferred.clone()
}

/// `registerDeferredContextWork(sessionId)`: a fresh `{ cancelled: false, timers: new Set() }` in the session's set.
fn register(unit: &Unit<ContextStore>, session_id: &Value) -> Js {
    let deferred = deferred_of(unit);
    let work = record(&[("cancelled", Value::Bool(false)), ("timers", new_set())]);
    let existing = map_get(&deferred, session_id, "deferredContextWorkBySession")?;
    let session_work = if existing.is_nullish() { new_set() } else { existing };
    set_add(&session_work, work.clone(), "sessionWork")?;
    map_set(&deferred, session_id.clone(), session_work, "deferredContextWorkBySession")?;
    Ok(work)
}

/// `releaseDeferredContextWork(sessionId, work)`.
fn release(deferred: &Value, session_id: &Value, work: &Value) -> Js<()> {
    if plant::on("cs-work-never-released") {
        return Ok(());
    }
    let session_work = map_get(deferred, session_id, "deferredContextWorkBySession")?;
    if !truthy(&session_work) {
        return Ok(());
    }
    set_delete(&session_work, work, "sessionWork")?;
    if set_size(&session_work)? == 0 {
        map_delete(deferred, session_id, "deferredContextWorkBySession")?;
    }
    Ok(())
}

fn set_values(set: &Value, expression: &str) -> Js<Vec<Value>> {
    if let Some(object) = set.as_object()
        && let Kind::Set(values) = &object.borrow().kind
    {
        return Ok(values.clone());
    }
    Err(error("TypeError", &format!("client-engine: {expression} is no Set")))
}

fn set_size(set: &Value) -> Js<usize> {
    Ok(set_values(set, "sessionWork")?.len())
}

fn set_clear(set: &Value) {
    if let Some(object) = set.as_object()
        && let Kind::Set(values) = &mut object.borrow_mut().kind
    {
        values.clear();
    }
}

fn cancelled(work: &Value) -> Js<bool> {
    Ok(truthy(&get(work, "cancelled", "work.cancelled")?))
}

/// `cancelDeferredContextWork(sessionId)`: every work of the session cancelled and its timers cleared.
fn cancel(ctx: &mut Ctx<'_>, deferred: &Value, session_id: &Value) -> Js<()> {
    let session_work = map_get(deferred, session_id, "deferredContextWorkBySession")?;
    if !truthy(&session_work) {
        return Ok(());
    }
    for work in set_values(&session_work, "sessionWork")? {
        if let Some(object) = work.as_object() {
            crate::js::set(object, s("cancelled"), Value::Bool(true));
        }
        let timers = get(&work, "timers", "work.timers")?;
        if !plant::on("cs-cancel-timers-kept") {
            for timer in set_values(&timers, "work.timers")? {
                ctx.clear_timer(&timer)?;
            }
        }
        set_clear(&timers);
    }
    map_delete(deferred, session_id, "deferredContextWorkBySession")?;
    Ok(())
}

/// `scheduleDeferredContextTimer(work, poll, delay)`: nothing for cancelled work; else a timer whose callback drops
/// itself from the work's timers and polls unless the work was cancelled.
fn schedule_poll(unit: &mut Unit<ContextStore>, ctx: &mut Ctx<'_>, work: &Value, poll: &Value, delay: f64) -> Js<()> {
    if cancelled(work)? {
        return Ok(());
    }
    let holder = record(&[("timer", Value::Undefined)]);
    let callback = unit.core.hand_out_anonymous("deferredTimer", vec![work.clone(), holder.clone(), poll.clone()]);
    let timer = ctx.set_timer(&callback, &[], &Value::Number(delay), false)?;
    if let Some(object) = holder.as_object() {
        crate::js::set(object, s("timer"), timer.clone());
    }
    let timers = get(work, "timers", "work.timers")?;
    set_add(&timers, timer, "work.timers")
}

// ---------------------------------------------------------------- the actions

impl ContextStore {
    /// `set(updater)` and the middleware's write.
    fn set(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, updater: impl FnOnce(&Value) -> Js) -> Js<()> {
        unit.core.update(ctx, updater)?;
        Self::persist(unit, ctx)?;
        Ok(())
    }

    fn clear_session_context(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value) -> Js<()> {
        if !truthy(session_id) || (session_id.is_str(GLOBAL_EDIT_MODE_SESSION_ID) && !plant::on("cs-global-session-clearable")) {
            return Ok(());
        }
        if !plant::on("cs-clear-keeps-deferred-work") {
            let deferred = deferred_of(unit);
            cancel(ctx, &deferred, session_id)?;
        }
        Self::set(unit, ctx, |state| {
            let mut next = Vec::new();
            let mut changed = false;
            for key in MAPS {
                let source = read(state, key, "state")?;
                let without = if key == "sessionAgentEditModes" && plant::on("cs-clear-keeps-edit-modes") {
                    source.clone()
                } else {
                    without_session(&source, session_id, key)?
                };
                changed |= !same_object(&without, &source);
                next.push((key, without));
            }
            if !changed {
                return Ok(state.clone());
            }
            Ok(record(&next))
        })
    }

    /// `set((state) => ({ <key>: copy with <map>.set(sessionId, value) }))`.
    fn save_into(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, keys: &[&'static str], session_id: &Value, value: &Value) -> Js<()> {
        Self::set(unit, ctx, |state| {
            let mut members = Vec::new();
            for key in keys {
                let next = map_from(&read(state, key, "state")?, key)?;
                map_set(&next, session_id.clone(), value.clone(), key)?;
                members.push((*key, next));
            }
            Ok(record(&members))
        })
    }

    fn save_agent_model(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value, agent_name: &Value, model: Value) -> Js<()> {
        Self::set(unit, ctx, |state| {
            let selections = map_from(&read(state, "sessionAgentModelSelections", "state")?, "state.sessionAgentModelSelections")?;
            let existing = map_get(&selections, session_id, "newSelections")?;
            let agent_map = if !truthy(&existing) {
                new_map()
            } else if plant::on("cs-agent-map-shared") {
                existing
            } else {
                map_from(&existing, "agentMap")?
            };
            map_set(&agent_map, agent_name.clone(), model, "agentMap")?;
            map_set(&selections, session_id.clone(), agent_map, "newSelections")?;
            Ok(record(&[("sessionAgentModelSelections", selections)]))
        })
    }

    fn save_variant(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let (session_id, agent_name, variant) = (arg(args, 0), arg(args, 1), arg(args, 4));
        let (provider_id, model_id) = (arg(args, 2), arg(args, 3));
        Self::set(unit, ctx, |state| {
            let selections = map_from(
                &read(state, "sessionAgentModelVariantSelections", "state")?,
                "state.sessionAgentModelVariantSelections",
            )?;
            let existing = map_get(&selections, &session_id, "newSelections")?;
            let agent_map = if truthy(&existing) { map_from(&existing, "agentMap")? } else { new_map() };
            let existing_models = map_get(&agent_map, &agent_name, "agentMap")?;
            let model_map = if truthy(&existing_models) {
                map_from(&existing_models, "modelMap")?
            } else {
                new_map()
            };
            let model_key = model_key(&provider_id, &model_id)?;
            if matches!(variant, Value::Undefined) && !plant::on("cs-variant-undefined-stored") {
                map_delete(&model_map, &model_key, "modelMap")?;
                if map_size(&model_map, "modelMap")? == 0 {
                    map_delete(&agent_map, &agent_name, "agentMap")?;
                    if map_size(&agent_map, "agentMap")? == 0 && !plant::on("cs-variant-empty-session-kept") {
                        map_delete(&selections, &session_id, "newSelections")?;
                    } else {
                        map_set(&selections, session_id.clone(), agent_map, "newSelections")?;
                    }
                } else {
                    map_set(&agent_map, agent_name.clone(), model_map, "agentMap")?;
                    map_set(&selections, session_id.clone(), agent_map, "newSelections")?;
                }
            } else {
                map_set(&model_map, model_key.clone(), variant.clone(), "modelMap")?;
                map_set(&agent_map, agent_name.clone(), model_map, "agentMap")?;
                map_set(&selections, session_id.clone(), agent_map, "newSelections")?;
            }
            Ok(record(&[("sessionAgentModelVariantSelections", selections)]))
        })
    }

    fn get_variant(unit: &Unit<Self>, args: &[Value]) -> Js {
        let state = unit.core.state();
        let selections = read(&state, "sessionAgentModelVariantSelections", "get()")?;
        let agent_map = map_get(&selections, &arg(args, 0), "sessionAgentModelVariantSelections")?;
        if !truthy(&agent_map) {
            return Ok(Value::Undefined);
        }
        let model_map = map_get(&agent_map, &arg(args, 1), "agentMap")?;
        if !truthy(&model_map) {
            return Ok(Value::Undefined);
        }
        let key = model_key(&arg(args, 2), &arg(args, 3))?;
        map_get(&model_map, &key, "modelMap")
    }

    /// `getContextUsage(sessionId, capacity, messages)`.
    fn get_context_usage(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js {
        let (session_id, capacity, messages) = (arg(args, 0), arg(args, 1), arg(args, 2));
        if !truthy(&session_id) {
            return Ok(Value::Null);
        }
        let session_messages = session_messages(&messages, &session_id)?;
        let next = usage_from_messages(ctx, &session_messages, &capacity)?;
        if !truthy(&next) {
            return get_or_null(&read(&unit.core.state(), "sessionContextUsage", "get()")?, &session_id, "sessionContextUsage");
        }
        let cached = map_get(&read(&unit.core.state(), "sessionContextUsage", "get()")?, &session_id, "sessionContextUsage")?;
        if same_usage(&cached, &next)? {
            return Ok(if cached.is_nullish() { next } else { cached });
        }
        // `scheduleUsageUpdate(nextUsage)`: the work registered, the update queued (`queueMicrotask(runUpdate)`).
        let work = register(unit, &session_id)?;
        let handle = unit.family.handle.clone();
        let usage = next.clone();
        if plant::on("cs-usage-update-synchronous") {
            run_update(unit, ctx, &session_id, &work, &usage)?;
            return Ok(next);
        }
        ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
            with_unit(ctx, &handle, |unit, ctx| run_update(unit, ctx, &session_id, &work, &usage))
        }));
        Ok(next)
    }

    /// `updateSessionContextUsage(sessionId, capacity, messages)`.
    fn update_usage(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value, capacity: &Value, messages: &Value) -> Js<()> {
        let session_messages = session_messages(messages, session_id)?;
        let usage = usage_from_messages(ctx, &session_messages, capacity)?;
        if !truthy(&usage) {
            return Ok(());
        }
        unit.core.update(ctx, |state| {
            let usages = read(state, "sessionContextUsage", "state")?;
            let existing = map_get(&usages, session_id, "state.sessionContextUsage")?;
            if same_usage(&existing, &usage)? {
                return Ok(state.clone());
            }
            let next = map_from(&usages, "state.sessionContextUsage")?;
            map_set(&next, session_id.clone(), usage.clone(), "newContextUsage")?;
            Ok(record(&[("sessionContextUsage", next)]))
        })?;
        Self::persist(unit, ctx)?;
        Ok(())
    }

    /// `initializeSessionContextUsage(sessionId, capacity, messages)`.
    fn initialize_usage(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let session_id = arg(args, 0);
        let usages = read(&unit.core.state(), "sessionContextUsage", "state")?;
        let existing = map_get(&usages, &session_id, "state.sessionContextUsage")?;
        let empty = !truthy(&existing) || {
            let tokens = get(&existing, "activeInputTokens", "existingUsage.activeInputTokens")?;
            strict_equals(&tokens, &Value::Number(0.0)) && !plant::on("cs-initialize-only-missing")
        };
        if empty {
            unit.call_state(
                ctx,
                "updateSessionContextUsage",
                &[session_id, arg(args, 1), arg(args, 2)],
                "get().updateSessionContextUsage",
            )?;
        }
        Ok(())
    }

    /// `pollForTokenUpdates(sessionId, messageId, messages, maxAttempts = 10)`.
    fn poll_for_tokens(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let max_attempts = match arg(args, 3) {
            Value::Undefined => Value::Number(10.0),
            given => given,
        };
        let session_id = arg(args, 0);
        let work = register(unit, &session_id)?;
        let poll = record(&[
            ("sessionId", session_id),
            ("messageId", arg(args, 1)),
            ("messages", arg(args, 2)),
            ("maxAttempts", max_attempts),
            ("attempts", Value::Number(0.0)),
            ("work", work.clone()),
        ]);
        let first = if plant::on("cs-poll-first-delay-short") { 1000.0 } else { 2000.0 };
        schedule_poll(unit, ctx, &work, &poll, first)
    }

    /// The poll (`poll()`): one attempt.
    fn poll(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, poll: &Value) -> Js<()> {
        let field = |key: &str| get(poll, key, "poll");
        let attempts = to_number(&field("attempts")?) + 1.0;
        if let Some(object) = poll.as_object() {
            crate::js::set(object, s("attempts"), Value::Number(attempts));
        }
        let (session_id, message_id, messages, work) = (field("sessionId")?, field("messageId")?, field("messages")?, field("work")?);
        let deferred = deferred_of(unit);
        let session_messages = session_messages(&messages, &session_id)?;
        let Some(list) = session_messages.as_object().filter(|object| object.is_array()) else {
            return Err(error(
                "TypeError",
                "client-engine: sessionMessages.find of a value that is no array is not reproduced",
            ));
        };
        let mut found = Value::Undefined;
        for message in list.elements().unwrap_or(Ok(Vec::new()))? {
            if message.is_nullish() {
                return Err(not_an_object(&message, "m.info"));
            }
            let info = get(&message, "info", "m.info")?;
            if info.is_nullish() {
                return Err(not_an_object(&info, "m.info.id"));
            }
            if strict_equals(&get(&info, "id", "m.info.id")?, &message_id) {
                found = message;
                break;
            }
        }
        if truthy(&found) && get(&get(&found, "info", "message.info")?, "role", "message.info.role")?.is_str("assistant") {
            let total = context_usage::message_total_tokens(&found)?;
            if total > 0.0 {
                let unavailable = model_context_capacity::unavailable();
                unit.call_state(
                    ctx,
                    "updateSessionContextUsage",
                    &[session_id.clone(), unavailable, messages],
                    "get().updateSessionContextUsage",
                )?;
                release(&deferred, &session_id, &work)?;
                return Ok(());
            }
        }
        let limit = if plant::on("cs-poll-one-attempt-more") {
            Value::Number(to_number(&field("maxAttempts")?) + 1.0)
        } else {
            field("maxAttempts")?
        };
        if less_than(&Value::Number(attempts), &limit)? {
            schedule_poll(unit, ctx, &work, poll, 1000.0)
        } else {
            release(&deferred, &session_id, &work)
        }
    }

    /// `getSessionAgentEditMode(sessionId, agentName, defaultMode = getAgentDefaultEditPermission(agentName))`.
    fn get_edit_mode(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js {
        let (session_id, agent_name) = (arg(args, 0), arg(args, 1));
        let default_mode = defaulted(ctx, args, 2, &agent_name)?;
        if !truthy(&session_id) || !truthy(&agent_name) {
            return Ok(default_mode);
        }
        let modes = read(&unit.core.state(), "sessionAgentEditModes", "get()")?;
        let session_map = map_get(&modes, &session_id, "sessionAgentEditModes")?;
        let found = if session_map.is_nullish() {
            Value::Undefined
        } else {
            map_get(&session_map, &agent_name, "sessionMap")?
        };
        if !matches!(found, Value::Undefined) {
            return Ok(found);
        }
        if !session_id.is_str(GLOBAL_EDIT_MODE_SESSION_ID) && !plant::on("cs-global-mode-ignored") {
            let global_map = map_get(&modes, &Value::str(GLOBAL_EDIT_MODE_SESSION_ID), "sessionAgentEditModes")?;
            let found = if global_map.is_nullish() {
                Value::Undefined
            } else {
                map_get(&global_map, &agent_name, "globalMap")?
            };
            if !matches!(found, Value::Undefined) {
                return Ok(found);
            }
        }
        Ok(default_mode)
    }

    /// `setSessionAgentEditMode(sessionId, agentName, mode, defaultMode = getAgentDefaultEditPermission(agentName))`.
    fn set_edit_mode(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let (session_id, agent_name, mode) = (arg(args, 0), arg(args, 1), arg(args, 2));
        let default_mode = defaulted(ctx, args, 3, &agent_name)?;
        if !truthy(&session_id) || !truthy(&agent_name) {
            return Ok(());
        }
        let normalized = if default_mode.is_nullish() { Value::str("ask") } else { default_mode };
        if normalized.is_str("deny") || mode.is_str("deny") {
            return Ok(());
        }
        if sequence_index(&mode).is_none() && !plant::on("cs-unknown-mode-kept") {
            return Ok(());
        }
        Self::set(unit, ctx, |state| {
            let next = map_from(&read(state, "sessionAgentEditModes", "state")?, "state.sessionAgentEditModes")?;
            let existing = map_get(&next, &session_id, "nextMap")?;
            let agent_map = map_from(&if existing.is_nullish() { new_map() } else { existing }, "agentMap")?;
            if strict_equals(&mode, &normalized) && !plant::on("cs-default-mode-stored") {
                map_delete(&agent_map, &agent_name, "agentMap")?;
                if map_size(&agent_map, "agentMap")? == 0 {
                    map_delete(&next, &session_id, "nextMap")?;
                } else {
                    map_set(&next, session_id.clone(), agent_map, "nextMap")?;
                }
            } else {
                map_set(&agent_map, agent_name.clone(), mode.clone(), "agentMap")?;
                map_set(&next, session_id.clone(), agent_map, "nextMap")?;
            }
            Ok(record(&[("sessionAgentEditModes", next)]))
        })
    }

    /// `toggleSessionAgentEditMode(sessionId, agentName, defaultMode = getAgentDefaultEditPermission(agentName))`.
    fn toggle_edit_mode(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let (session_id, agent_name) = (arg(args, 0), arg(args, 1));
        let default_mode = defaulted(ctx, args, 2, &agent_name)?;
        if !truthy(&session_id) || !truthy(&agent_name) {
            return Ok(());
        }
        let normalized = if default_mode.is_nullish() { Value::str("ask") } else { default_mode };
        if normalized.is_str("deny") {
            return Ok(());
        }
        let current = unit.call_state(
            ctx,
            "getSessionAgentEditMode",
            &[session_id.clone(), agent_name.clone(), normalized.clone()],
            "get().getSessionAgentEditMode",
        )?;
        let base = sequence_index(&current).or_else(|| sequence_index(&normalized)).unwrap_or(0);
        let step = if plant::on("cs-toggle-steps-back") {
            EDIT_PERMISSION_SEQUENCE.len() - 1
        } else {
            1
        };
        let next = EDIT_PERMISSION_SEQUENCE[(base + step) % EDIT_PERMISSION_SEQUENCE.len()];
        unit.call_state(
            ctx,
            "setSessionAgentEditMode",
            &[session_id, agent_name, Value::str(next), normalized],
            "get().setSessionAgentEditMode",
        )?;
        Ok(())
    }
}

/// `${providerId}/${modelId}`.
fn model_key(provider_id: &Value, model_id: &Value) -> Js {
    let mut key: Vec<u16> = to_string(provider_id)?.to_vec();
    key.push(u16::from(b'/'));
    key.extend_from_slice(&to_string(model_id)?);
    Ok(Value::String(key.into()))
}

fn same_object(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => a.id() == b.id(),
        _ => same_value_zero(a, b),
    }
}

/// The queued update (`runUpdate`): the usage stored unless the work was cancelled, the work released after.
fn run_update(unit: &mut Unit<ContextStore>, ctx: &mut Ctx<'_>, session_id: &Value, work: &Value, usage: &Value) -> Js<()> {
    let deferred = deferred_of(unit);
    let result = (|| -> Js<()> {
        if cancelled(work)? && !plant::on("cs-cancelled-update-runs") {
            return Ok(());
        }
        unit.core.update(ctx, |state| {
            let usages = read(state, "sessionContextUsage", "state")?;
            let existing = map_get(&usages, session_id, "state.sessionContextUsage")?;
            if same_usage(&existing, usage)? {
                return Ok(state.clone());
            }
            let next = map_from(&usages, "state.sessionContextUsage")?;
            map_set(&next, session_id.clone(), usage.clone(), "newContextUsage")?;
            Ok(record(&[("sessionContextUsage", next)]))
        })?;
        ContextStore::persist(unit, ctx)?;
        Ok(())
    })();
    // `finally { releaseDeferredContextWork(sessionId, work) }`.
    if ctx.halted() {
        return result;
    }
    release(&deferred, session_id, work)?;
    result
}

impl StoreFamily for ContextStore {
    const STORE: &'static str = "useContextStore";
    const EXPORTS: &'static [&'static str] = &["migratePersistedContextUsage"];
    const BINDINGS: &'static [&'static str] = BINDINGS;
    const LET_BINDINGS: &'static [&'static str] = &[];
    const LOADS_THROUGH_PORTS: bool = true;
    const PERSISTED: bool = true;

    /// The state the module makes (`hasHydrated` set once the window was read, `loaded`).
    fn load(core: &mut Core) -> Self {
        let mut members: Vec<(&str, Value)> = MAPS.iter().map(|key| (*key, new_map())).collect();
        members.push(("hasHydrated", Value::Bool(true)));
        for action in ACTIONS {
            members.push((action, core.action(action, action)));
        }
        core.init(record(&members));
        ContextStore {
            deferred: new_map(),
            storage: Value::Undefined,
            handle: Handle::new(),
        }
    }

    fn loaded(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        let storage = persist::storage(ctx, NAME)?;
        // The devtools middleware's extension, the persist middleware's default storage (`window.localStorage`, made
        // and dropped), then the state's `typeof window`.
        for what in ["the devtools middleware", "the persist middleware's default storage", "the hydration flag"] {
            if ctx.global_defined("window")? {
                return Err(ctx.refuse(format!("a window when {what} reads it while the context store loads, which no recording holds")));
            }
        }
        let state = unit.core.state();
        if let Some(object) = state.as_object() {
            crate::js::set(object, s("hasHydrated"), Value::Bool(true));
        }
        unit.core.init(state);
        let hydration = persist::Hydration {
            version: VERSION,
            merge: Some(merge),
            rehydrate: None,
            migrate: Some((migrate, partialize)),
        };
        persist::hydrate_from(&mut unit.core, ctx, &storage, NAME, &hydration)?;
        unit.family.storage = storage;
        Ok(())
    }

    fn bind(&mut self, handle: Handle<Self>) {
        self.handle = handle;
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.deferred.clone()]
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    fn persist(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js {
        let partial = partialize(&unit.core.state())?;
        let storage = unit.family.storage.clone();
        persist::write(ctx, &storage, NAME, VERSION, partial)
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let (first, second) = (arg(args, 0), arg(args, 1));
        let undefined = |result: Js<()>| result.map(|()| Value::Undefined);
        let state = unit.core.state();
        match callable {
            Callable::Export("migratePersistedContextUsage") => migrate_usage(&first),
            Callable::Action("clearSessionContext") => undefined(Self::clear_session_context(unit, ctx, &first)),
            Callable::Action("saveSessionModelSelection") => {
                let selection = record(&[("providerId", second), ("modelId", arg(args, 2))]);
                undefined(Self::save_into(unit, ctx, &["sessionModelSelections"], &first, &selection))
            }
            Callable::Action("getSessionModelSelection") => get_or_null(&read(&state, "sessionModelSelections", "get()")?, &first, "sessionModelSelections"),
            Callable::Action("saveSessionAgentSelection") => {
                let keys: &[&'static str] = if plant::on("cs-agent-context-unset") {
                    &["sessionAgentSelections"]
                } else {
                    &["sessionAgentSelections", "currentAgentContext"]
                };
                undefined(Self::save_into(unit, ctx, keys, &first, &second))
            }
            Callable::Action("getSessionAgentSelection") => get_or_null(&read(&state, "sessionAgentSelections", "get()")?, &first, "sessionAgentSelections"),
            Callable::Action("saveAgentModelForSession") => {
                let model = record(&[("providerId", arg(args, 2)), ("modelId", arg(args, 3))]);
                undefined(Self::save_agent_model(unit, ctx, &first, &second, model))
            }
            Callable::Action("getAgentModelForSession") => {
                let agent_map = map_get(&read(&state, "sessionAgentModelSelections", "get()")?, &first, "sessionAgentModelSelections")?;
                if !truthy(&agent_map) {
                    return Ok(Value::Null);
                }
                get_or_null(&agent_map, &second, "agentMap")
            }
            Callable::Action("saveAgentModelVariantForSession") => undefined(Self::save_variant(unit, ctx, args)),
            Callable::Action("getAgentModelVariantForSession") => Self::get_variant(unit, args),
            Callable::Action("getContextUsage") => Self::get_context_usage(unit, ctx, args),
            Callable::Action("updateSessionContextUsage") => undefined(Self::update_usage(unit, ctx, &first, &second, &arg(args, 2))),
            Callable::Action("initializeSessionContextUsage") => undefined(Self::initialize_usage(unit, ctx, args)),
            Callable::Action("pollForTokenUpdates") => undefined(Self::poll_for_tokens(unit, ctx, args)),
            Callable::Action("getCurrentAgent") => map_get(&read(&state, "currentAgentContext", "get()")?, &first, "currentAgentContext"),
            Callable::Action("getSessionAgentEditMode") => Self::get_edit_mode(unit, ctx, args),
            Callable::Action("setSessionAgentEditMode") => undefined(Self::set_edit_mode(unit, ctx, args)),
            Callable::Action("toggleSessionAgentEditMode") => undefined(Self::toggle_edit_mode(unit, ctx, args)),
            // The timer's callback: drop itself from the work's timers, then poll unless the work was cancelled.
            Callable::Handed("deferredTimer", captures) => {
                let (work, holder, poll) = (&captures[0], &captures[1], &captures[2]);
                let timers = get(work, "timers", "work.timers")?;
                set_delete(&timers, &get(holder, "timer", "timer")?, "work.timers")?;
                if !cancelled(work)? {
                    undefined(Self::poll(unit, ctx, poll))
                } else {
                    Ok(Value::Undefined)
                }
            }
            _ => Err(ctx.refuse("a function of the context store's module that is not ported".into())),
        }
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Shared::<ContextStore>::load())
}
