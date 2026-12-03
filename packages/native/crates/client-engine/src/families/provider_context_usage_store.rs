//! `packages/ui/src/stores/useProviderContextUsageStore.ts` (family `provider-context-usage-store`, package C20): the
//! provider's own context usage per session and directory. A zustand store of two Maps, `entries` (keyed by
//! `JSON.stringify([normalizedDirectory, sessionID.trim()])`, bounded to 100, a written key moved to the end) and
//! `compactionRevisions`, with no actions, beside one module binding: `inFlight`, a Map of the request in flight per
//! `JSON.stringify([key, requestKey, Boolean(refreshSession)])` (`const`).
//!
//! `refreshProviderContextUsage` is an async function (one task, `promise::async_call`, with no `await`): it reads the
//! runtime APIs' `contextUsage` member first (a port, `getRegisteredRuntimeAPIs`, whose answer is a port object), then
//! hands back the request in flight for the same in-flight key (the async function's own promise follows it), skips
//! a settled entry of the same request key, marks the entry `loading`, and either marks it `unavailable` (no API) or
//! calls `getSessionUsage` (a port effect whose promise a `settle` input settles) and chains `.then`, `.catch` and
//! `.finally` on it: the answer written while the entry still carries the request key, the `finally` dropping the
//! in-flight key. That chain's jobs run after the call returned, so the unit is shared with them (`store::Shared`).
//! The `.finally`'s derived promise is the async function's answer (it follows it through the thenable jobs), so the
//! plain V8 steps (`promise::finally`) are taken: the only thing that settles after it is the call's own promise, the
//! last of the step on both engines.

use crate::ctx::Ctx;
use crate::js::{Js, Obj, Value, error, get, json_parse, json_stringify, s, strict_equals, string, truthy};
use crate::plant;
use crate::promise::{self, Flow};

use super::arg;
use super::store::{
    Callable, Core, Handle, Shared, StoreFamily, Unit, copy_map, map_delete, map_entries, map_get, map_set, map_size, new_map, read, record, with_unit,
};

/// The module's function exports besides the store, in module order.
pub const EXPORTS: &[&str] = &[
    "getProviderContextUsageStoreKey",
    "refreshProviderContextUsage",
    "invalidateProviderContextUsageForCompaction",
    "clearAllProviderContextUsageForSession",
];

/// The module port (export name; the port map names the module).
pub const PORTS: &[&str] = &["getRegisteredRuntimeAPIs"];

/// `MAX_CONTEXT_ENTRIES`.
const BOUND: usize = 100;

/// The module: the requests in flight and the handle its jobs reach the unit by.
pub struct ProviderContextUsageStore {
    in_flight: Value,
    handle: Handle<ProviderContextUsageStore>,
}

/// `value.trim()` on a string; the engine's TypeError on anything else (`null` and `undefined` as a member read).
fn trim(value: &Value, expression: &str) -> Js<Vec<u16>> {
    match value {
        Value::String(text) => Ok(string::trim(text).to_vec()),
        Value::Undefined | Value::Null => Err(crate::js::not_an_object(value, expression)),
        _ => Err(error("TypeError", &format!("client-engine: {expression}.trim is not a function"))),
    }
}

/// `getProviderContextUsageStoreKey(sessionID, directory)`.
fn key_of(session_id: &Value, directory: &Value) -> Js {
    let slash = u16::from(b'/');
    // `directory?.trim().replace(/\\/g, '/') ?? ''`
    let mut raw = if directory.is_nullish() { Vec::new() } else { trim(directory, "directory")? };
    if !plant::on("pcu-key-backslash-kept") {
        for unit in &mut raw {
            if *unit == u16::from(b'\\') {
                *unit = slash;
            }
        }
    }
    // `rawDirectory === '/' ? '/' : rawDirectory.replace(/\/+$/, '')`
    let root = raw.len() == 1 && raw[0] == slash && !plant::on("pcu-key-root-stripped");
    if !root && !plant::on("pcu-key-trailing-slash-kept") {
        while raw.last() == Some(&slash) {
            raw.pop();
        }
    }
    let session = if plant::on("pcu-key-session-untrimmed") {
        match session_id {
            Value::String(text) => text.to_vec(),
            other => trim(other, "sessionID")?,
        }
    } else {
        trim(session_id, "sessionID")?
    };
    let pair = Obj::array(vec![Value::String(raw.into()), Value::String(session.into())]);
    let text = json_stringify(&Value::Object(pair))?;
    Ok(text.map_or(Value::Undefined, Value::String))
}

/// `updateEntry(key, entry)`: a copy of the entries, the key deleted, the entry set (at the end), the oldest keys
/// dropped while more than 100 are left (a falsy first key stops it).
fn update_entry(core: &mut Core, ctx: &mut Ctx<'_>, key: &Value, entry: Option<Value>) -> Js<()> {
    core.update(ctx, |state| {
        let entries = copy_map(&read(state, "entries", "state.entries")?, "state.entries")?;
        if !plant::on("pcu-written-key-kept-in-place") {
            map_delete(&entries, key, "entries")?;
        }
        if let Some(entry) = entry {
            map_set(&entries, key.clone(), entry, "entries")?;
        }
        let bound = if plant::on("pcu-bound-off-by-one") { BOUND + 1 } else { BOUND };
        while map_size(&entries, "entries")? > bound {
            let listed = map_entries(&entries, "entries")?;
            let oldest = if plant::on("pcu-bound-drops-newest") {
                listed.last().map(|(key, _)| key.clone())
            } else {
                listed.first().map(|(key, _)| key.clone())
            };
            let Some(oldest) = oldest.filter(truthy) else { break };
            map_delete(&entries, &oldest, "entries")?;
        }
        Ok(record(&[("entries", entries)]))
    })
}

/// `{ requestKey, status, snapshot }`.
fn entry(request_key: &Value, status: &str, snapshot: Value) -> Value {
    record(&[("requestKey", request_key.clone()), ("status", Value::str(status)), ("snapshot", snapshot)])
}

/// `useProviderContextUsageStore.getState().entries.get(key)?.requestKey`.
fn latest_request_key(core: &Core, key: &Value) -> Js {
    let latest = map_get(&read(&core.state(), "entries", "getState().entries")?, key, "getState().entries")?;
    if latest.is_nullish() {
        return Ok(Value::Undefined);
    }
    get(&latest, "requestKey", "latest?.requestKey")
}

/// One request's scope: what the chained callbacks close over.
#[derive(Clone)]
struct Request {
    handle: Handle<ProviderContextUsageStore>,
    key: Value,
    request_key: Value,
}

/// The `.then` callback: the snapshot written while the entry still carries the request key.
fn answered(ctx: &mut Ctx<'_>, scope: &Request, snapshot: Value) -> Js {
    with_unit(ctx, &scope.handle, |unit, ctx| {
        let latest = latest_request_key(&unit.core, &scope.key)?;
        if !strict_equals(&latest, &scope.request_key) && !plant::on("pcu-stale-answer-written") {
            return Ok(Value::Undefined);
        }
        let status = get(&snapshot, "status", "snapshot.status")?;
        let available = strict_equals(&get(&snapshot, "status", "snapshot.status")?, &Value::str("available"));
        let kept = if available || plant::on("pcu-unavailable-snapshot-kept") {
            snapshot.clone()
        } else {
            Value::Null
        };
        let written = record(&[("requestKey", scope.request_key.clone()), ("status", status), ("snapshot", kept)]);
        update_entry(&mut unit.core, ctx, &scope.key, Some(written))?;
        Ok(Value::Undefined)
    })
}

/// The `.catch` callback: the entry `unavailable` while it still carries the request key.
fn failed(ctx: &mut Ctx<'_>, scope: &Request) -> Js {
    with_unit(ctx, &scope.handle, |unit, ctx| {
        let latest = latest_request_key(&unit.core, &scope.key)?;
        if !strict_equals(&latest, &scope.request_key) || plant::on("pcu-failure-ignored") {
            return Ok(Value::Undefined);
        }
        update_entry(&mut unit.core, ctx, &scope.key, Some(entry(&scope.request_key, "unavailable", Value::Null)))?;
        Ok(Value::Undefined)
    })
}

/// The async function's body (it never awaits): what it returns, or what it throws.
fn refresh_body(unit: &mut Unit<ProviderContextUsageStore>, ctx: &mut Ctx<'_>, options: &Value) -> Js<Flow> {
    // `getRegisteredRuntimeAPIs()?.contextUsage`
    let registry = ctx.port_function("getRegisteredRuntimeAPIs")?;
    let apis = ctx.call(&registry, &[], "getRegisteredRuntimeAPIs")?;
    let api = if apis.is_nullish() {
        Value::Undefined
    } else {
        ctx.member(&apis, "contextUsage", "getRegisteredRuntimeAPIs()?.contextUsage")?
    };
    let session_id = get(options, "sessionID", "options.sessionID")?;
    let trimmed = trim(&session_id, "options.sessionID")?;
    if trimmed.is_empty() && !plant::on("pcu-blank-session-requested") {
        return Ok(Flow::Return(Value::Undefined));
    }

    let directory = get(options, "directory", "options.directory")?;
    let key = key_of(&session_id, &directory)?;
    let request_key = get(options, "requestKey", "options.requestKey")?;
    let refresh_session = truthy(&get(options, "refreshSession", "options.refreshSession")?);
    let in_flight_key = {
        let triple = Obj::array(vec![key.clone(), request_key.clone(), Value::Bool(refresh_session)]);
        json_stringify(&Value::Object(triple))?.map_or(Value::Undefined, Value::String)
    };
    let in_flight = unit.family.in_flight.clone();
    let existing = map_get(&in_flight, &in_flight_key, "inFlight")?;
    if truthy(&existing) && !plant::on("pcu-never-coalesced") {
        return Ok(Flow::Return(existing));
    }

    // `current?.requestKey === options.requestKey && current.status !== 'loading'`
    let current = map_get(&read(&unit.core.state(), "entries", "getState().entries")?, &key, "getState().entries")?;
    if !current.is_nullish() && !plant::on("pcu-settled-requested-again") {
        let same = strict_equals(&get(&current, "requestKey", "current?.requestKey")?, &request_key);
        if same && (!strict_equals(&get(&current, "status", "current.status")?, &Value::str("loading")) || plant::on("pcu-loading-skipped")) {
            return Ok(Flow::Return(Value::Undefined));
        }
    }
    update_entry(&mut unit.core, ctx, &key, Some(entry(&request_key, "loading", Value::Null)))?;
    if !truthy(&api) {
        if !plant::on("pcu-no-api-left-loading") {
            update_entry(&mut unit.core, ctx, &key, Some(entry(&request_key, "unavailable", Value::Null)))?;
        }
        return Ok(Flow::Return(Value::Undefined));
    }

    // `{ ...(options.directory ? { directory } : {}), ...(options.refreshSession ? { refreshSession: true } : {}) }`
    let mut members = Vec::new();
    if truthy(&directory) || (plant::on("pcu-directory-always-sent") && !directory.is_nullish()) {
        members.push(("directory", directory.clone()));
    }
    if refresh_session && !plant::on("pcu-session-refresh-dropped") {
        members.push(("refreshSession", Value::Bool(true)));
    }
    let call = ctx.member(&api, "getSessionUsage", "contextUsageAPI.getSessionUsage")?;
    let answer = ctx.call(&call, &[session_id, record(&members)], "contextUsageAPI.getSessionUsage")?;
    let Some(answer) = promise::as_promise(&answer) else {
        return Err(ctx.refuse("contextUsageAPI.getSessionUsage answered no promise, whose .then this engine does not call".into()));
    };
    let scope = Request {
        handle: unit.family.handle.clone(),
        key,
        request_key,
    };
    let on_answer = scope.clone();
    let then = promise::then(
        ctx.jobs(),
        &answer,
        Some(Box::new(move |ctx: &mut Ctx<'_>, snapshot: Value| answered(ctx, &on_answer, snapshot))),
        None,
    );
    let on_failure = scope;
    let caught = promise::catch(ctx.jobs(), &then, Box::new(move |ctx: &mut Ctx<'_>, _: Value| failed(ctx, &on_failure)));
    let (held, held_key) = (in_flight.clone(), in_flight_key.clone());
    let request = promise::finally(
        ctx.jobs(),
        &caught,
        std::rc::Rc::new(move |_: &mut Ctx<'_>| {
            if !plant::on("pcu-in-flight-kept") {
                map_delete(&held, &held_key, "inFlight")?;
            }
            Ok(Value::Undefined)
        }),
    );
    map_set(&in_flight, in_flight_key, Value::Object(request.clone()), "inFlight")?;
    Ok(Flow::Return(Value::Object(request)))
}

/// `refreshProviderContextUsage(options)`: the async function's promise.
fn refresh(unit: &mut Unit<ProviderContextUsageStore>, ctx: &mut Ctx<'_>, options: &Value) -> Js {
    let task = promise::async_call(ctx, |ctx, _| refresh_body(unit, ctx, options))?;
    Ok(Value::Object(task))
}

/// `invalidateProviderContextUsageForCompaction(sessionID, directory)`.
fn invalidate(unit: &mut Unit<ProviderContextUsageStore>, ctx: &mut Ctx<'_>, session_id: &Value, directory: &Value) -> Js {
    let key = key_of(session_id, directory)?;
    let mut revision = Value::Number(0.0);
    unit.core.update(ctx, |state| {
        let revisions = read(state, "compactionRevisions", "state.compactionRevisions")?;
        let known = map_get(&revisions, &key, "state.compactionRevisions")?;
        let base = if known.is_nullish() || plant::on("pcu-revision-from-zero") {
            Value::Number(0.0)
        } else {
            known
        };
        revision = crate::js::add(&base, &Value::Number(1.0))?;
        let compaction_revisions = copy_map(&revisions, "state.compactionRevisions")?;
        map_set(&compaction_revisions, key.clone(), revision.clone(), "compactionRevisions")?;
        let entries = copy_map(&read(state, "entries", "state.entries")?, "state.entries")?;
        if !plant::on("pcu-compaction-entry-kept") {
            map_delete(&entries, &key, "entries")?;
        }
        Ok(record(&[("compactionRevisions", compaction_revisions), ("entries", entries)]))
    })?;
    let mut request_key = s("compaction:").to_vec();
    request_key.extend_from_slice(&crate::js::to_string(&revision)?);
    let refresh_session = !plant::on("pcu-compaction-session-not-refreshed");
    let options = record(&[
        ("sessionID", session_id.clone()),
        ("directory", directory.clone()),
        ("requestKey", Value::String(request_key.into())),
        ("refreshSession", Value::Bool(refresh_session)),
    ]);
    refresh(unit, ctx, &options)?;
    Ok(revision)
}

/// `matchesSession(key)`: `JSON.parse(key)` an array whose second item is the session id (`===`, untrimmed); a key
/// that is no JSON matches nothing.
fn matches_session(ctx: &mut Ctx<'_>, key: &Value, session_id: &Value) -> Js<bool> {
    let Value::String(text) = key else {
        return Err(ctx.refuse("a provider context usage key that is no string, which JSON.parse would convert".into()));
    };
    let parsed = match json_parse(text) {
        Ok(parsed) => parsed,
        Err(_) => return Ok(false),
    };
    let Value::Object(array) = &parsed else { return Ok(false) };
    if !array.is_array() {
        return Ok(false);
    }
    let second = get(&parsed, "1", "parsed[1]")?;
    if plant::on("pcu-clear-trims")
        && let (Value::String(second), Value::String(id)) = (&second, session_id)
    {
        return Ok(string::trim(second) == string::trim(id));
    }
    Ok(strict_equals(&second, session_id))
}

/// `clearAllProviderContextUsageForSession(sessionID)`.
fn clear(unit: &mut Unit<ProviderContextUsageStore>, ctx: &mut Ctx<'_>, session_id: &Value) -> Js {
    let state = unit.core.state();
    let kept = |ctx: &mut Ctx<'_>, map: &Value, expression: &str| -> Js<Value> {
        let out = new_map();
        for (key, value) in map_entries(map, expression)? {
            if !matches_session(ctx, &key, session_id)? {
                map_set(&out, key, value, expression)?;
            }
        }
        Ok(out)
    };
    let before_entries = read(&state, "entries", "state.entries")?;
    let before_revisions = read(&state, "compactionRevisions", "state.compactionRevisions")?;
    let entries = kept(ctx, &before_entries, "state.entries")?;
    let compaction_revisions = if plant::on("pcu-clear-revisions-kept") {
        copy_map(&before_revisions, "state.compactionRevisions")?
    } else {
        kept(ctx, &before_revisions, "state.compactionRevisions")?
    };
    let unchanged = map_size(&entries, "entries")? == map_size(&before_entries, "state.entries")?
        && map_size(&compaction_revisions, "compactionRevisions")? == map_size(&before_revisions, "state.compactionRevisions")?;
    unit.core.update(ctx, |state| {
        if unchanged && !plant::on("pcu-clear-new-state") {
            return Ok(state.clone());
        }
        Ok(record(&[("entries", entries), ("compactionRevisions", compaction_revisions)]))
    })?;
    Ok(Value::Undefined)
}

impl StoreFamily for ProviderContextUsageStore {
    const STORE: &'static str = "useProviderContextUsageStore";
    const EXPORTS: &'static [&'static str] = EXPORTS;
    const BINDINGS: &'static [&'static str] = &["inFlight"];
    const LET_BINDINGS: &'static [&'static str] = &[];

    /// The module loads: `create(() => ({ entries: new Map(), compactionRevisions: new Map() }))` and an empty Map.
    fn load(core: &mut Core) -> Self {
        core.init(record(&[("entries", new_map()), ("compactionRevisions", new_map())]));
        ProviderContextUsageStore {
            in_flight: new_map(),
            handle: Handle::new(),
        }
    }

    fn bind(&mut self, handle: Handle<Self>) {
        self.handle = handle;
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.in_flight.clone()]
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        match callable {
            Callable::Export("getProviderContextUsageStoreKey") => key_of(&arg(args, 0), &arg(args, 1)),
            Callable::Export("refreshProviderContextUsage") => refresh(unit, ctx, &arg(args, 0)),
            Callable::Export("invalidateProviderContextUsageForCompaction") => invalidate(unit, ctx, &arg(args, 0), &arg(args, 1)),
            Callable::Export("clearAllProviderContextUsageForSession") => clear(unit, ctx, &arg(args, 0)),
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded), shared with its promise jobs.
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Shared::<ProviderContextUsageStore>::load())
}
