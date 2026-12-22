//! `packages/ui/src/stores/permissionStore.ts` (family `permission-store`, package C23): per-session permission
//! auto-accept with a device default, a zustand store behind the persist middleware (`persist.rs`; name
//! `permission-store`, version 0, `partialize` to `autoAccept` and `defaultAutoAccept`) with the store's own `merge`
//! and `onRehydrateStorage`, beside one module binding: `autoAcceptMirrorTailBySession`, a Map of the last server
//! mirror request per session (each waits for the one before it; its `finally` drops the tail it set). Inlined:
//! `stores/utils/permissionAutoAccept.ts` and `lib/sessionLineage.ts` (pure).
//!
//! - While the module loads: the hydration from the stored copy (the store's `merge`: legacy directory keys mapped to
//!   their session unless the session has a key of its own, wildcard keys dropped, every value coerced), the
//!   rehydration callback (which mirrors each enabled session to the server: a `fetch` while the module loads, which
//!   no recording holds, is refused), then `sessionEvents.onRootSessionCreated(listener)` (a load call; a later
//!   callback input names the listener by the recorder's label, `Core::hand_to_port_at_load`).
//! - The mirror is `fetch('/api/notifications/auto-accept', { method: 'POST', ... })` (the global `fetch`, read on each
//!   call: a `read` of the global and a port call), awaited in a `try` that swallows what it throws or rejects with. Its
//!   chain's `.finally` callback runs in the same job on both engines; its derived promise nobody holds, so it takes
//!   V8's steps (`promise::finally`, decision CD6: no engine-dependent site).
//! - `setSessionAutoAccept` is one async task: the set, a mirror per session in scope (the session and its known
//!   descendants, breadth first), then while enabling the directories (the client's, the session UI store's per session
//!   in scope), the pending permissions of the sync child stores (a `try` that yields none on any throw) and of the API
//!   (`.catch(() => [])`, awaited), merged by id, each answered `"once"` (`.catch(() => undefined)`), all awaited
//!   (`Promise.all`). Nothing after the await reads the store, so the unit is no `Shared` one.

use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Proto, Str, Value, error, get, iterate, json_stringify, own_entries, s, same_value_zero, spread_into, string, truthy};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::arg;
use super::persist;
use super::store::{Callable, Core, StoreFamily, Unit, map_delete, map_get, map_set, new_map, read, record};

/// The module ports (export names; the port map names the modules).
pub const PORTS: &[&str] = &[
    "getSafeStorage",
    "getAllSyncSessions",
    "getSyncChildStores",
    "opencodeClient",
    "respondToPermission",
    "useSessionUIStore",
    "sessionEvents",
];

const NAME: &str = "permission-store";
const MIRROR_URL: &str = "/api/notifications/auto-accept";

/// The recorder's label of the listener the module hands `sessionEvents.onRootSessionCreated` while it loads.
const ROOT_SESSION_LISTENER: &str = "module:packages/ui/src/lib/sessionEvents.ts#sessionEvents.onRootSessionCreated:0#load1";

/// The module: the mirror tails, and the storage the persist middleware took when it loaded.
pub struct PermissionStore {
    /// `autoAcceptMirrorTailBySession`.
    tails: Value,
    storage: Value,
}

fn plain(props: Props) -> Value {
    Value::Object(Obj::new(Kind::Object(Proto::Object), props))
}

/// `Object.prototype.hasOwnProperty.call(object, key)` on a plain object (`null` and `undefined` throw).
fn has_own(object: &Value, key: &[u16], expression: &str) -> Js<bool> {
    match object {
        Value::Undefined | Value::Null => Err(error("TypeError", &format!("Cannot convert undefined or null to object ({expression})"))),
        Value::Object(found) if matches!(found.borrow().kind, Kind::Object(_)) => Ok(found.borrow().props.has(key)),
        Value::Object(found) if found.is_array() => Ok(own_entries(found).iter().any(|(own, _)| own[..] == *key)),
        _ => Err(error(
            "TypeError",
            &format!("client-engine: hasOwnProperty of {expression}, no plain object, is not reproduced"),
        )),
    }
}

/// `Object.entries(value)` of what the module reads it of (`value || {}` and `?? {}` give an object): a plain object's
/// own enumerable members; anything else is refused (no recording holds one).
fn entries(ctx: &mut Ctx<'_>, value: &Value, expression: &str) -> Js<Vec<(Str, Value)>> {
    match value {
        Value::Object(object) if matches!(object.borrow().kind, Kind::Object(_)) || object.is_array() => Ok(own_entries(object)),
        _ => Err(ctx.refuse(format!("Object.entries of {expression}, which is no plain object"))),
    }
}

fn ends_with(text: &[u16], suffix: &str) -> bool {
    let suffix: Vec<u16> = suffix.encode_utf16().collect();
    text.len() >= suffix.len() && text[text.len() - suffix.len()..] == suffix[..]
}

fn contains_slash(text: &[u16]) -> bool {
    text.contains(&u16::from(b'/'))
}

/// `coerceAutoAcceptValue(value)`.
fn coerce(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::String(text) => {
            let trimmed = string::trim(text);
            let normalized = if plant::on("ps-coerce-case-sensitive") {
                trimmed.to_vec()
            } else {
                string::to_lower_case(trimmed)
            };
            normalized[..] == *s("true")
        }
        Value::Number(number) => *number == 1.0 && !plant::on("ps-coerce-number-ignored"),
        _ => false,
    }
}

/// `extractSessionIdFromLegacyKey(key)`: what follows the key's last slash, the key itself when it ends with one.
fn legacy_session_id(key: &[u16]) -> Option<Str> {
    let trimmed = string::trim(key);
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.iter().rposition(|unit| *unit == u16::from(b'/')) {
        Some(last) if last != trimmed.len() - 1 => Some(trimmed[last + 1..].to_vec().into()),
        _ => Some(trimmed.to_vec().into()),
    }
}

/// The store's `merge(persistedState, currentState)`.
fn merge(ctx: &mut Ctx<'_>, persisted: &Value, current: &Value) -> Js {
    let mut merged = Props::default();
    spread_into(&mut merged, current);
    if !plant::on("ps-merge-ignores-stored-copy") {
        spread_into(&mut merged, persisted);
    }
    let merged = plain(merged);
    let auto_accept = get(&merged, "autoAccept", "merged.autoAccept")?;
    let persisted_entries = if truthy(&auto_accept) {
        entries(ctx, &auto_accept, "merged.autoAccept")?
    } else {
        Vec::new()
    };
    let mut next = Props::default();
    for (key, value) in &persisted_entries {
        if contains_slash(key) || ends_with(key, "/*") {
            continue;
        }
        next.set(key.clone(), Value::Bool(coerce(value)));
    }
    for (key, value) in &persisted_entries {
        if ends_with(key, "/*") {
            continue;
        }
        if !contains_slash(key) {
            continue;
        }
        let Some(session_id) = legacy_session_id(key) else { continue };
        if next.has(&session_id) {
            continue;
        }
        let session_id = if plant::on("ps-merge-legacy-key-unmapped") { key.clone() } else { session_id };
        // `existing === true ? true : normalized`: `existing` is always undefined here (the session has no key yet).
        next.set(session_id, Value::Bool(coerce(value)));
    }
    let default = get(&merged, "defaultAutoAccept", "merged.defaultAutoAccept")?;
    let default = if plant::on("ps-merge-default-uncoerced") {
        default
    } else {
        Value::Bool(coerce(&default))
    };
    let mut out = Props::default();
    spread_into(&mut out, &merged);
    out.set(s("autoAccept"), plain(next));
    out.set(s("defaultAutoAccept"), default);
    Ok(plain(out))
}

/// The rehydration callback (`onRehydrateStorage: () => (state) => ...`): each enabled session mirrored to the server,
/// which while the module loads is a `fetch` no recording holds: refused.
fn rehydrated(ctx: &mut Ctx<'_>, state: &Value, _error: &Value) -> Js<()> {
    if !truthy(state) {
        return Ok(());
    }
    let auto_accept = get(state, "autoAccept", "state.autoAccept")?;
    if !truthy(&auto_accept) {
        return Ok(());
    }
    for (_, enabled) in entries(ctx, &auto_accept, "state.autoAccept")? {
        if matches!(enabled, Value::Bool(true)) {
            return Err(ctx.refuse("an enabled session in the stored copy, mirrored to the server while the module loads (a fetch no recording holds)".into()));
        }
    }
    Ok(())
}

/// `postAutoAcceptMirror(sessionId, enabled)`: the request awaited inside a `try` whose `catch` swallows everything.
fn post(ctx: &mut Ctx<'_>, session_id: &Value, enabled: &Value) -> Js<Obj> {
    let (session_id, enabled) = (session_id.clone(), enabled.clone());
    promise::async_call(ctx, move |ctx, task| {
        let sent = (|| -> Js {
            let fetch = ctx.global("fetch")?;
            let body = json_stringify(&record(&[("sessionId", session_id), ("enabled", enabled)]))?.map_or(Value::Undefined, Value::String);
            let headers = record(&[("Content-Type", Value::str("application/json"))]);
            let init = record(&[("method", Value::str("POST")), ("headers", headers), ("body", body)]);
            ctx.call(&fetch, &[Value::str(MIRROR_URL), init], "fetch")
        })();
        match sent {
            Err(thrown) if ctx.halted() => Err(thrown),
            Err(_) => Ok(Flow::Return(Value::Undefined)),
            Ok(response) => promise::await_value(ctx, task, response, |_: &mut Ctx<'_>, _: Outcome| Ok(Flow::Return(Value::Undefined))),
        }
    })
}

/// `mirrorSessionAutoAccept(sessionId, enabled)`: chained after the session's tail, the tail set, and dropped by the
/// chain's `finally` when it is still this request.
fn mirror(ctx: &mut Ctx<'_>, tails: &Value, session_id: &Value, enabled: &Value) -> Js<Obj> {
    let previous = map_get(tails, session_id, "autoAcceptMirrorTailBySession")?;
    let next = if truthy(&previous) && !plant::on("ps-mirror-unchained") {
        let Some(previous) = promise::as_promise(&previous) else {
            return Err(ctx.refuse("a mirror tail that is no promise".into()));
        };
        let (session_id, enabled) = (session_id.clone(), enabled.clone());
        promise::then(
            ctx.jobs(),
            &previous,
            Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| {
                Ok(Value::Object(post(ctx, &session_id, &enabled)?))
            })),
            None,
        )
    } else {
        post(ctx, session_id, enabled)?
    };
    map_set(tails, session_id.clone(), Value::Object(next.clone()), "autoAcceptMirrorTailBySession")?;
    let (map, key, own) = (tails.clone(), session_id.clone(), next.clone());
    promise::finally(
        ctx.jobs(),
        &next,
        Rc::new(move |_: &mut Ctx<'_>| {
            let current = map_get(&map, &key, "autoAcceptMirrorTailBySession")?;
            let same = matches!(&current, Value::Object(found) if found.same(&own));
            if (same || plant::on("ps-mirror-tail-always-dropped")) && !plant::on("ps-mirror-tail-kept") {
                map_delete(&map, &key, "autoAcceptMirrorTailBySession")?;
            }
            Ok(Value::Undefined)
        }),
    );
    Ok(next)
}

/// `normalizeSessionID(value)` (sessionLineage) and `normalizeDirectoryCandidate(value)`: a string trimmed, `null` when
/// it is none or empty.
fn normalized(value: &Value) -> Option<Str> {
    match value {
        Value::String(text) => {
            let trimmed = string::trim(text);
            (!trimmed.is_empty()).then(|| trimmed.to_vec().into())
        }
        _ => None,
    }
}

/// `resolveSessionLineage(sessionID, sessions)`: the session and each known ancestor, stopping at a cycle.
fn lineage(session_id: &Value, sessions: &Value) -> Js<Vec<Str>> {
    let Some(start) = normalized(session_id) else {
        return Ok(Vec::new());
    };
    let mut parents: Vec<(Str, Option<Str>)> = Vec::new();
    for session in iterate(sessions, "sessions")? {
        let id = if session.is_nullish() {
            Value::Undefined
        } else {
            get(&session, "id", "session?.id")?
        };
        let Some(id) = normalized(&id) else { continue };
        let parent = normalized(&get(&session, "parentID", "session.parentID")?);
        match parents.iter_mut().find(|(known, _)| *known == id) {
            Some(entry) => entry.1 = parent,
            None => parents.push((id, parent)),
        }
    }
    let mut out: Vec<Str> = Vec::new();
    let mut current = Some(start);
    while let Some(id) = current {
        if out.contains(&id) {
            break;
        }
        current = if plant::on("ps-lineage-self-only") {
            None
        } else {
            parents.iter().find(|(known, _)| *known == id).and_then(|(_, parent)| parent.clone())
        };
        out.push(id);
    }
    Ok(out)
}

/// `autoRespondsPermission({ autoAccept, sessions, sessionID })`: the nearest setting in the lineage.
fn auto_responds(auto_accept: &Value, sessions: &Value, session_id: &Value) -> Js<bool> {
    let mut ids = lineage(session_id, sessions)?;
    if plant::on("ps-lineage-root-first") {
        ids.reverse();
    }
    for id in ids {
        if !has_own(auto_accept, &id, "autoAccept")? {
            continue;
        }
        return Ok(matches!(get(auto_accept, &String::from_utf16_lossy(&id), "autoAccept[id]")?, Value::Bool(true)));
    }
    Ok(false)
}

fn push_unique(list: &mut Vec<Value>, value: Value) {
    if !list.iter().any(|known| same_value_zero(known, &value)) {
        list.push(value);
    }
}

/// `resolveSessionScope(sessionID, sessions)`: the session and its known descendants, breadth first (just the session
/// when the sessions do not hold it).
fn scope_of(session_id: &Value, sessions: &Value) -> Js<Vec<Value>> {
    let mut known: Vec<Value> = Vec::new();
    let mut children: Vec<(Value, Vec<Value>)> = Vec::new();
    for session in iterate(sessions, "sessions")? {
        let id = get(&session, "id", "session.id")?;
        push_unique(&mut known, id.clone());
        let parent = get(&session, "parentID", "session.parentID")?;
        if truthy(&parent) && !plant::on("ps-scope-children-ignored") {
            match children.iter_mut().find(|(key, _)| same_value_zero(key, &parent)) {
                Some((_, list)) => list.push(id),
                None => children.push((parent, vec![id])),
            }
        }
    }
    if !known.iter().any(|id| same_value_zero(id, session_id)) {
        return Ok(vec![session_id.clone()]);
    }
    let mut result: Vec<Value> = Vec::new();
    let mut queue = std::collections::VecDeque::from([session_id.clone()]);
    while let Some(current) = queue.pop_front() {
        if !truthy(&current) || result.iter().any(|seen| same_value_zero(seen, &current)) {
            continue;
        }
        result.push(current.clone());
        let Some((_, next)) = children.iter().find(|(key, _)| same_value_zero(key, &current)) else {
            continue;
        };
        for child in next {
            if !result.iter().any(|seen| same_value_zero(seen, child)) {
                queue.push_back(child.clone());
            }
        }
    }
    Ok(result)
}

/// `collectPendingFromSyncStores(sessionScope)` inside its `try` (any throw: none).
fn pending_from_stores(ctx: &mut Ctx<'_>, scope: &[Value]) -> Js<Vec<(Value, Value)>> {
    let attempt = |ctx: &mut Ctx<'_>| -> Js<Vec<(Value, Value)>> {
        let stores = ctx.port("getSyncChildStores", &[])?;
        let children = ctx.member(&stores, "children", "stores.children")?;
        let Value::Object(map) = &children else {
            return Err(error("TypeError", "client-engine: stores.children.values is not a function"));
        };
        let values: Vec<Value> = match &map.borrow().kind {
            Kind::Map(found) => found.iter().map(|(_, value)| value.clone()).collect(),
            _ => return Err(ctx.refuse("stores.children that is no Map".into())),
        };
        let mut pending = Vec::new();
        for store in values {
            let get_state = ctx.member(&store, "getState", "store.getState")?;
            let state = ctx.call(&get_state, &[], "store.getState")?;
            let permission = ctx.member(&state, "permission", "store.getState().permission")?;
            let permission = if permission.is_nullish() { record(&[]) } else { permission };
            for (session_id, list) in entries(ctx, &permission, "permissionMap")? {
                let session_id = Value::String(session_id);
                if !scope.iter().any(|id| same_value_zero(id, &session_id)) && !plant::on("ps-store-pending-unscoped") {
                    continue;
                }
                let list = if list.is_nullish() { Value::Object(Obj::array(Vec::new())) } else { list };
                for permission in iterate(&list, "entries")? {
                    let id = if permission.is_nullish() {
                        Value::Undefined
                    } else {
                        get(&permission, "id", "permission?.id")?
                    };
                    if !truthy(&id) {
                        continue;
                    }
                    let own = get(&permission, "sessionID", "permission.sessionID")?;
                    pending.push((id, if truthy(&own) { own } else { session_id.clone() }));
                }
            }
        }
        Ok(pending)
    };
    match attempt(ctx) {
        Err(thrown) if ctx.halted() => Err(thrown),
        Err(_) => Ok(Vec::new()),
        Ok(pending) => Ok(pending),
    }
}

/// `useSessionUIStore.getState().getDirectoryForSession(id)`.
fn directory_for(ctx: &mut Ctx<'_>, session_id: &Value) -> Js {
    let store = ctx.port_object("useSessionUIStore")?;
    let get_state = ctx.member(&store, "getState", "useSessionUIStore.getState")?;
    let state = ctx.call(&get_state, &[], "useSessionUIStore.getState")?;
    let lookup = ctx.member(&state, "getDirectoryForSession", "useSessionUIStore.getState().getDirectoryForSession")?;
    ctx.call(&lookup, std::slice::from_ref(session_id), "useSessionUIStore.getState().getDirectoryForSession")
}

/// `promise.catch(onRejected)` on what a port call answered (a native promise; anything else is refused).
fn caught(ctx: &mut Ctx<'_>, answer: &Value, expression: &str, fallback: fn() -> Value) -> Js<Obj> {
    let Some(answer) = promise::as_promise(answer) else {
        return Err(ctx.refuse(format!("{expression} answered no promise, whose catch member this engine does not have")));
    };
    Ok(promise::catch(ctx.jobs(), &answer, Box::new(move |_: &mut Ctx<'_>, _: Value| Ok(fallback()))))
}

/// After the API's pending permissions: merged with the stores' by id, each answered once, all awaited.
fn respond_all(ctx: &mut Ctx<'_>, task: &Obj, scope: &[Value], from_stores: Vec<(Value, Value)>, from_api: Value) -> Js<Flow> {
    let mut merged: Vec<(Value, Value)> = Vec::new();
    let mut put = |id: Value, session_id: Value| match merged.iter_mut().find(|(known, _)| same_value_zero(known, &id)) {
        Some(entry) => entry.1 = session_id,
        None => merged.push((id, session_id)),
    };
    for (id, session_id) in from_stores {
        put(id, session_id);
    }
    for permission in iterate(&from_api, "pendingFromApi")? {
        let (id, session_id) = if permission.is_nullish() {
            (Value::Undefined, Value::Undefined)
        } else {
            (
                ctx.member(&permission, "id", "permission?.id")?,
                ctx.member(&permission, "sessionID", "permission?.sessionID")?,
            )
        };
        if !truthy(&id) || !truthy(&session_id) {
            continue;
        }
        if !scope.iter().any(|known| same_value_zero(known, &session_id)) && !plant::on("ps-api-pending-unscoped") {
            continue;
        }
        put(id, session_id);
    }
    let mut replies = Vec::with_capacity(merged.len());
    for (id, session_id) in merged {
        let answer = ctx.port("respondToPermission", &[session_id, id, Value::str("once")])?;
        replies.push(Value::Object(caught(ctx, &answer, "respondToPermission", || Value::Undefined)?));
    }
    let all = promise::all(ctx, &replies)?;
    promise::await_value(ctx, task, Value::Object(all), |_: &mut Ctx<'_>, outcome: Outcome| match outcome {
        Ok(_) => Ok(Flow::Return(Value::Undefined)),
        Err(reason) => Err(reason),
    })
}

impl PermissionStore {
    fn persist_write(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js {
        let state = unit.core.state();
        let auto_accept = read(&state, "autoAccept", "state.autoAccept")?;
        let default = read(&state, "defaultAutoAccept", "state.defaultAutoAccept")?;
        let storage = unit.family.storage.clone();
        persist::write(ctx, &storage, NAME, 0.0, record(&[("autoAccept", auto_accept), ("defaultAutoAccept", default)]))
    }

    /// `set(updater)` and the persist middleware's write after it.
    fn set(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, updater: impl FnOnce(&Value) -> Js) -> Js<()> {
        unit.core.update(ctx, updater)?;
        Self::persist_write(unit, ctx)?;
        Ok(())
    }

    /// `setSessionAutoAccept(sessionId, enabled)`.
    fn set_session(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: Value, enabled: Value) -> Js<Obj> {
        let tails = unit.family.tails.clone();
        promise::async_call(ctx, move |ctx, task| {
            if !truthy(&session_id) {
                return Ok(Flow::Return(Value::Undefined));
            }
            let sessions = ctx.port("getAllSyncSessions", &[])?;
            let key = crate::js::to_property_key(&session_id)?;
            let flag = enabled.clone();
            Self::set(unit, ctx, move |state| {
                let mut auto_accept = Props::default();
                spread_into(&mut auto_accept, &get(state, "autoAccept", "state.autoAccept")?);
                auto_accept.set(key, flag);
                Ok(record(&[("autoAccept", plain(auto_accept))]))
            })?;
            let scope = scope_of(&session_id, &sessions)?;
            for id in &scope {
                mirror(ctx, &tails, id, &enabled)?;
            }
            if !truthy(&enabled) && !plant::on("ps-disable-answers-pending") {
                return Ok(Flow::Return(Value::Undefined));
            }
            let session_directory = directory_for(ctx, &session_id)?;
            let mut directories: Vec<Value> = Vec::new();
            let client = ctx.port_object("opencodeClient")?;
            let get_directory = ctx.member(&client, "getDirectory", "opencodeClient.getDirectory")?;
            let current = ctx.call(&get_directory, &[], "opencodeClient.getDirectory")?;
            if let Some(current) = normalized(&current) {
                push_unique(&mut directories, Value::String(current));
            }
            if let Some(mapped) = normalized(&session_directory) {
                push_unique(&mut directories, Value::String(mapped));
            }
            for id in &scope {
                if plant::on("ps-scope-directories-skipped") {
                    break;
                }
                if let Some(mapped) = normalized(&directory_for(ctx, id)?) {
                    push_unique(&mut directories, Value::String(mapped));
                }
            }
            let from_stores = pending_from_stores(ctx, &scope)?;
            let list = ctx.member(&client, "listPendingPermissions", "opencodeClient.listPendingPermissions")?;
            let options = record(&[("directories", Value::Object(Obj::array(directories)))]);
            let answer = ctx.call(&list, &[options], "opencodeClient.listPendingPermissions")?;
            let from_api = caught(ctx, &answer, "opencodeClient.listPendingPermissions", || Value::Object(Obj::array(Vec::new())))?;
            let resumed = task.clone();
            promise::await_value(ctx, task, Value::Object(from_api), move |ctx: &mut Ctx<'_>, outcome: Outcome| match outcome {
                Ok(from_api) => respond_all(ctx, &resumed, &scope, from_stores, from_api),
                Err(reason) => Err(reason),
            })
        })
    }

    /// `clearSessionAutoAccept(sessionId)`.
    fn clear_session(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: Value) -> Js {
        if !truthy(&session_id) {
            return Ok(Value::Object(promise::promise_resolve(ctx, Value::Undefined)?));
        }
        let key = crate::js::to_property_key(&session_id)?;
        let mut removed = false;
        Self::set(unit, ctx, |state| {
            let auto_accept = get(state, "autoAccept", "state.autoAccept")?;
            if !has_own(&auto_accept, &key, "state.autoAccept")? {
                return Ok(state.clone());
            }
            let mut next = Props::default();
            spread_into(&mut next, &auto_accept);
            if !plant::on("ps-clear-keeps-key") {
                next.remove(&key);
            }
            removed = true;
            Ok(record(&[("autoAccept", plain(next))]))
        })?;
        if removed && !plant::on("ps-clear-unmirrored") {
            let tails = unit.family.tails.clone();
            return Ok(Value::Object(mirror(ctx, &tails, &session_id, &Value::Bool(false))?));
        }
        Ok(Value::Object(promise::promise_resolve(ctx, Value::Undefined)?))
    }

    /// `applyDefaultAutoAccept(sessionId)`.
    fn apply_default(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: Value) -> Js {
        let default = read(&unit.core.state(), "defaultAutoAccept", "get().defaultAutoAccept")?;
        if !truthy(&session_id) || (!truthy(&default) && !plant::on("ps-default-always-applied")) {
            return Ok(Value::Object(promise::promise_resolve(ctx, Value::Undefined)?));
        }
        unit.call_state(ctx, "setSessionAutoAccept", &[session_id, Value::Bool(true)], "get().setSessionAutoAccept")
    }
}

impl StoreFamily for PermissionStore {
    const STORE: &'static str = "usePermissionStore";
    const EXPORTS: &'static [&'static str] = &[];
    const BINDINGS: &'static [&'static str] = &["autoAcceptMirrorTailBySession"];
    const LET_BINDINGS: &'static [&'static str] = &[];
    const LOADS_THROUGH_PORTS: bool = true;
    const PERSISTED: bool = true;

    fn load(core: &mut Core) -> Self {
        let members = vec![
            ("autoAccept", record(&[])),
            ("defaultAutoAccept", Value::Bool(false)),
            ("setDefaultAutoAccept", core.action("setDefaultAutoAccept", "setDefaultAutoAccept")),
            ("applyDefaultAutoAccept", core.action("applyDefaultAutoAccept", "applyDefaultAutoAccept")),
            ("isSessionAutoAccepting", core.action("isSessionAutoAccepting", "isSessionAutoAccepting")),
            ("clearSessionAutoAccept", core.action("clearSessionAutoAccept", "clearSessionAutoAccept")),
            ("setSessionAutoAccept", core.action("setSessionAutoAccept", "setSessionAutoAccept")),
        ];
        core.init(record(&members));
        PermissionStore {
            tails: new_map(),
            storage: Value::Undefined,
        }
    }

    fn loaded(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        let hydration = persist::Hydration {
            version: 0.0,
            merge: Some(merge),
            rehydrate: Some(rehydrated),
            migrate: None,
        };
        unit.family.storage = persist::hydrate(&mut unit.core, ctx, NAME, &hydration)?;
        let events = ctx.port_object("sessionEvents")?;
        let subscribe = ctx.member(&events, "onRootSessionCreated", "sessionEvents.onRootSessionCreated")?;
        let listener = unit.core.hand_to_port_at_load(ROOT_SESSION_LISTENER, "onRootSessionCreated");
        ctx.call(&subscribe, &[listener], "sessionEvents.onRootSessionCreated")?;
        Ok(())
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.tails.clone()]
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    /// `partialize: (state) => ({ autoAccept, defaultAutoAccept })`, written with version 0.
    fn persist(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js {
        Self::persist_write(unit, ctx)
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let first = arg(args, 0);
        match callable {
            Callable::Action("setDefaultAutoAccept") => {
                let enabled = first;
                Self::set(unit, ctx, |state| {
                    let current = get(state, "defaultAutoAccept", "state.defaultAutoAccept")?;
                    if crate::js::strict_equals(&current, &enabled) && !plant::on("ps-default-same-set") {
                        return Ok(state.clone());
                    }
                    Ok(record(&[("defaultAutoAccept", enabled)]))
                })?;
                Ok(Value::Undefined)
            }
            Callable::Action("applyDefaultAutoAccept") => Self::apply_default(unit, ctx, first),
            Callable::Action("isSessionAutoAccepting") => {
                if !truthy(&first) {
                    return Ok(Value::Bool(false));
                }
                let sessions = ctx.port("getAllSyncSessions", &[])?;
                let auto_accept = read(&unit.core.state(), "autoAccept", "get().autoAccept")?;
                Ok(Value::Bool(auto_responds(&auto_accept, &sessions, &first)?))
            }
            Callable::Action("clearSessionAutoAccept") => Self::clear_session(unit, ctx, first),
            Callable::Action("setSessionAutoAccept") => Ok(Value::Object(Self::set_session(unit, ctx, first, arg(args, 1))?)),
            // The root-session listener: `void getState().applyDefaultAutoAccept(sessionId).catch(() => undefined)`.
            Callable::Handed("onRootSessionCreated", _) => {
                if plant::on("ps-root-listener-silent") {
                    return Ok(Value::Undefined);
                }
                let applied = unit.call_state(ctx, "applyDefaultAutoAccept", &[first], "usePermissionStore.getState().applyDefaultAutoAccept")?;
                caught(ctx, &applied, "applyDefaultAutoAccept", || Value::Undefined)?;
                Ok(Value::Undefined)
            }
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<PermissionStore>::load())
}
