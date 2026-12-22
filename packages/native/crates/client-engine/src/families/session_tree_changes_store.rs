//! `packages/ui/src/stores/useSessionTreeChangesStore.ts` (family `session-tree-changes-store`, package C21): the files
//! a session tree changed, per runtime, principal, directory and root session. A zustand store of one Map, `entries`
//! (keyed by `JSON.stringify([baseUrl, principalId, normalizedDirectory, rootSessionID])`, a written key moved to the
//! end, bounded to 128 entries and 8 MiB of UTF-8 JSON), beside twelve module bindings: the debounce (`let`), ten Maps
//! and a Set of per-key bookkeeping (timers, request numbers, `AbortController`s, the reads in flight, the dirty
//! reads, subscribers, activity, members and two retry levels) and the principal id the module last saw (`let`). The
//! fetcher (`let`, a test seam whose default is `opencodeClient.getSessionTreeChanges`) is no module state: a test's
//! fetcher is an injected port.
//!
//! Every key computation is two port calls (`opencodeClient.getBaseUrl()`, `getAuthPrincipal().id`). The module's load
//! reads the principal and subscribes two listeners (`subscribeAuthPrincipal`, `sessionEvents.onGitRefreshHint`):
//! functions it hands a port while it loads, which a later callback input names by the recorder's label
//! (`Core::hand_to_port_at_load`), so the load runs through the ports (`LOADS_THROUGH_PORTS`).
//!
//! `refreshSessionTreeChanges` makes a promise whose resolving functions an async IIFE's `.then` calls; the IIFE loops
//! over `await fetchSessionTreeChanges(...)` (an async function awaiting the fetcher, a port whose promise a `settle`
//! input settles) while the read is dirty. Both run on after the call returned, so the unit is shared with their jobs
//! (`store::Shared`). An `AbortController` is a plain object of that class here, its signal kept beside it
//! (`controllers`): only the signal handed to the fetcher and its `aborted` read are observable. `instanceof
//! ScopedRevertError` is the port class's `Symbol.hasInstance` call (a port effect).

use crate::ctx::Ctx;
use crate::js::{
    Js, Kind, Obj, Props, Proto, Value, error, get, json_parse, json_stringify, s, spread_into, strict_equals, string, to_number, to_string, truthy,
};
use crate::plant;
use crate::promise::{self, Flow, Outcome};
use crate::signal;

use super::arg;
use super::store::{
    Callable, Core, Handle, Shared, StoreFamily, Unit, copy_map, detached_state, map_delete, map_entries, map_get, map_has, map_set, map_size, new_map,
    new_set, read, record, set_add, set_delete, set_detached, set_has, update_detached, with_unit,
};

/// The module's function exports besides the store, in module order (`SESSION_TREE_CHANGES_DEBOUNCE_MS` is data).
pub const EXPORTS: &[&str] = &[
    "getSessionTreeChangesKey",
    "setSessionTreeChangesFetcher",
    "setSessionTreeChangesDebounceForTests",
    "refreshSessionTreeChanges",
    "requestSessionTreeChangesRefresh",
    "observeSessionTreeActivity",
    "observeSessionTreeMembers",
    "subscribeSessionTreeChanges",
    "clearSessionTreeChanges",
    "clearDirectorySessionTreeChanges",
    "resetSessionTreeChanges",
    "resetSessionTreeChangesForTests",
];

/// The module ports (export names; the port map names the modules).
pub const PORTS: &[&str] = &[
    "opencodeClient",
    "ScopedRevertError",
    "getAuthPrincipal",
    "subscribeAuthPrincipal",
    "sessionEvents",
    "isTransientError",
];

/// The module state bindings, in the port map's order.
pub const BINDINGS: &[&str] = &[
    "debounceMs",
    "debounceTimers",
    "requestSequence",
    "inFlightControllers",
    "inFlightReads",
    "dirtyReads",
    "subscriberCounts",
    "workingByKey",
    "sessionIdsByKey",
    "pendingRetries",
    "transientRetries",
    "authIdentity",
];

/// `SESSION_TREE_CHANGES_DEBOUNCE_MS`.
const DEBOUNCE_MS: f64 = 500.0;
/// `MAX_TRANSIENT_RETRIES`.
const MAX_TRANSIENT_RETRIES: f64 = 5.0;
/// The entry bound: 128 entries.
const MAX_ENTRIES: usize = 128;
/// The entry bound: 8 MiB of UTF-8 JSON.
const MAX_BYTES: f64 = 8.0 * 1024.0 * 1024.0;

/// The recorder's labels of the two listeners the module hands its ports while it loads.
const AUTH_LISTENER: &str = "module:packages/ui/src/lib/authSession.ts#subscribeAuthPrincipal:0#load1";
const GIT_HINT_LISTENER: &str = "module:packages/ui/src/lib/sessionEvents.ts#sessionEvents.onGitRefreshHint:0#load1";

/// The module.
pub struct SessionTreeChangesStore {
    /// `fetcher`: `None` is `defaultFetcher`.
    fetcher: Option<Value>,
    debounce_ms: Value,
    debounce_timers: Value,
    request_sequence: Value,
    in_flight_controllers: Value,
    in_flight_reads: Value,
    dirty_reads: Value,
    subscriber_counts: Value,
    working_by_key: Value,
    session_ids_by_key: Value,
    pending_retries: Value,
    transient_retries: Value,
    auth_identity: Value,
    /// `EMPTY_FILES`, one array.
    empty_files: Value,
    /// Each `AbortController` the module made, with its signal.
    controllers: Vec<(Obj, Obj)>,
    handle: Handle<SessionTreeChangesStore>,
}

// ---------------------------------------------------------------- keys

/// `normalizeDirectory(value)`: `value.trim().replace(/\\/g, '/').replace(/\/+$/, '') || '/'`.
fn normalize(value: &Value, expression: &str) -> Js<Value> {
    let text = match value {
        Value::String(text) => text,
        Value::Undefined | Value::Null => return Err(crate::js::not_an_object(value, expression)),
        _ => return Err(error("TypeError", &format!("client-engine: {expression}.trim is not a function"))),
    };
    let slash = u16::from(b'/');
    let mut out = string::trim(text).to_vec();
    if !plant::on("stc-key-backslash-kept") {
        for unit in &mut out {
            if *unit == u16::from(b'\\') {
                *unit = slash;
            }
        }
    }
    while out.last() == Some(&slash) {
        out.pop();
    }
    if out.is_empty() && !plant::on("stc-key-root-empty") {
        out.push(slash);
    }
    Ok(Value::String(out.into()))
}

/// `getSessionTreeChangesKey(directory, rootSessionID)`.
fn key_of(ctx: &mut Ctx<'_>, directory: &Value, root: &Value) -> Js {
    let client = ctx.port_object("opencodeClient")?;
    let get_base_url = ctx.member(&client, "getBaseUrl", "opencodeClient.getBaseUrl")?;
    let base_url = ctx.call(&get_base_url, &[], "opencodeClient.getBaseUrl")?;
    let principal = ctx.port("getAuthPrincipal", &[])?;
    let id = ctx.member(&principal, "id", "getAuthPrincipal().id")?;
    let directory = normalize(directory, "value")?;
    let tuple = Obj::array(vec![base_url, id, directory, root.clone()]);
    Ok(json_stringify(&Value::Object(tuple))?.map_or(Value::Undefined, Value::String))
}

/// `splitKey(key)`: the directory and root session of a key (`JSON.parse(key)`'s third and fourth items).
fn split_key(ctx: &mut Ctx<'_>, key: &Value) -> Js<(Value, Value)> {
    let Value::String(text) = key else {
        return Err(ctx.refuse("a session tree changes key that is no string, which JSON.parse would convert".into()));
    };
    let parsed = json_parse(text)?;
    let Value::Object(array) = &parsed else {
        return Err(ctx.refuse("a session tree changes key that is no JSON array".into()));
    };
    if !array.is_array() {
        return Err(ctx.refuse("a session tree changes key that is no JSON array".into()));
    }
    Ok((get(&parsed, "2", "key[2]")?, get(&parsed, "3", "key[3]")?))
}

// ---------------------------------------------------------------- small helpers

/// The UTF-8 length of a string (`new TextEncoder().encode(text).byteLength`: a lone surrogate is U+FFFD, three bytes).
fn utf8_length(text: &[u16]) -> f64 {
    char::decode_utf16(text.iter().copied())
        .map(|item| item.map_or(3, char::len_utf8))
        .sum::<usize>() as f64
}

/// `entryBytes(entry)`.
fn entry_bytes(entry: &Value) -> Js<f64> {
    match json_stringify(entry)? {
        Some(text) => Ok(utf8_length(&text)),
        // `new TextEncoder().encode(undefined)` encodes `""`.
        None => Ok(0.0),
    }
}

/// `map.get(key) ?? fallback`.
fn get_or(map: &Value, key: &Value, fallback: Value, expression: &str) -> Js {
    let value = map_get(map, key, expression)?;
    Ok(if value.is_nullish() { fallback } else { value })
}

/// `map.clear()` and `set.clear()`.
fn clear(collection: &Value) {
    if let Value::Object(object) = collection {
        match &mut object.borrow_mut().kind {
            Kind::Map(entries) => entries.clear(),
            Kind::Set(values) => values.clear(),
            _ => {}
        }
    }
}

/// `Math.min(10_000, debounceMs * 2 ** attempt)`.
fn backoff(debounce_ms: &Value, attempt: &Value) -> Value {
    if plant::on("stc-backoff-flat") {
        return Value::Number(to_number(debounce_ms));
    }
    let delay = to_number(debounce_ms) * 2f64.powf(to_number(attempt));
    Value::Number(if delay.is_nan() { f64::NAN } else { delay.min(10_000.0) })
}

/// `x?.loading` of an entry.
fn loading_of(entry: &Value) -> Js {
    if entry.is_nullish() {
        Ok(Value::Undefined)
    } else {
        get(entry, "loading", "entry?.loading")
    }
}

// ---------------------------------------------------------------- the unit, borrowed between port calls

/// The unit's handle: the family's code borrows the unit only between port calls (`StoreFamily::REENTRANT`), so a
/// test that calls back into the module from inside a port call (a fetcher that requests a refresh) reaches it.
type H = Handle<SessionTreeChangesStore>;

/// The module's `const` bindings (its Maps and its Set, the module's own objects, which a seed brings in place and
/// never replaces) and `EMPTY_FILES`, read under a borrow of the unit and used with none held.
struct Binds {
    debounce_timers: Value,
    request_sequence: Value,
    in_flight_controllers: Value,
    in_flight_reads: Value,
    dirty_reads: Value,
    subscriber_counts: Value,
    working_by_key: Value,
    session_ids_by_key: Value,
    pending_retries: Value,
    transient_retries: Value,
    empty_files: Value,
}

fn binds(ctx: &mut Ctx<'_>, h: &H) -> Js<Binds> {
    with_unit(ctx, h, |unit, _| {
        let family = &unit.family;
        Ok(Binds {
            debounce_timers: family.debounce_timers.clone(),
            request_sequence: family.request_sequence.clone(),
            in_flight_controllers: family.in_flight_controllers.clone(),
            in_flight_reads: family.in_flight_reads.clone(),
            dirty_reads: family.dirty_reads.clone(),
            subscriber_counts: family.subscriber_counts.clone(),
            working_by_key: family.working_by_key.clone(),
            session_ids_by_key: family.session_ids_by_key.clone(),
            pending_retries: family.pending_retries.clone(),
            transient_retries: family.transient_retries.clone(),
            empty_files: family.empty_files.clone(),
        })
    })
}

/// The `let debounceMs` binding now.
fn debounce_ms(ctx: &mut Ctx<'_>, h: &H) -> Js {
    with_unit(ctx, h, |unit, _| Ok(unit.family.debounce_ms.clone()))
}

/// An arrow function the module hands out (`Core::hand_out_anonymous`).
fn hand_out(ctx: &mut Ctx<'_>, h: &H, name: &'static str, captures: Vec<Value>) -> Js {
    with_unit(ctx, h, |unit, _| Ok(unit.core.hand_out_anonymous(name, captures)))
}

/// `useSessionTreeChangesStore.getState().entries`.
fn entries(ctx: &mut Ctx<'_>, h: &H) -> Js {
    read(&detached_state(ctx, h)?, "entries", "getState().entries")
}

/// `controller.abort()` on a controller the module made (one a seed brought holds no signal this case reads); its
/// signal's listeners run with no borrow of the unit held.
fn abort(ctx: &mut Ctx<'_>, h: &H, controller: &Value) -> Js<()> {
    let Value::Object(controller) = controller else {
        return Err(crate::js::not_an_object(controller, "inFlightControllers.get(key)?.abort"));
    };
    let signal = with_unit(ctx, h, |unit, _| {
        Ok(unit
            .family
            .controllers
            .iter()
            .find(|(made, _)| made.same(controller))
            .map(|(_, signal)| signal.clone()))
    })?;
    match signal {
        Some(signal) => signal::abort(ctx, &signal, Value::Undefined),
        None => Ok(()),
    }
}

// ---------------------------------------------------------------- the store

/// `patchEntry(key, patch)`.
fn patch_entry(h: &H, ctx: &mut Ctx<'_>, key: &Value, patch: &Value) -> Js<()> {
    let empty_files = binds(ctx, h)?.empty_files;
    update_detached(ctx, h, |state| {
        let current = read(state, "entries", "current.entries")?;
        let previous = map_get(&current, key, "current.entries")?;
        let fallback = |name: &str, value: Value| -> Js {
            if previous.is_nullish() {
                return Ok(value);
            }
            let known = get(&previous, name, "previous?.x")?;
            Ok(if known.is_nullish() { value } else { known })
        };
        let mut props = Props::default();
        props.set(s("files"), fallback("files", empty_files.clone())?);
        props.set(s("sessionCount"), fallback("sessionCount", Value::Number(0.0))?);
        props.set(s("hasUnattributedMutations"), fallback("hasUnattributedMutations", Value::Bool(false))?);
        props.set(s("firstUserMessageID"), fallback("firstUserMessageID", Value::Null)?);
        props.set(s("fetchedAt"), fallback("fetchedAt", Value::Number(0.0))?);
        props.set(s("loading"), fallback("loading", Value::Bool(false))?);
        props.set(s("error"), fallback("error", Value::Null)?);
        spread_into(&mut props, &previous);
        spread_into(&mut props, patch);
        let next = Value::Object(Obj::new(Kind::Object(Proto::Object), props));
        let entries = copy_map(&current, "current.entries")?;
        if !plant::on("stc-written-key-kept-in-place") {
            map_delete(&entries, key, "entries")?;
        }
        map_set(&entries, key.clone(), next, "entries")?;
        let mut bytes = 0.0;
        for (_, entry) in map_entries(&entries, "entries")? {
            bytes += entry_bytes(&entry)?;
        }
        let bound = if plant::on("stc-bound-off-by-one") { MAX_ENTRIES + 1 } else { MAX_ENTRIES };
        for (candidate, entry) in map_entries(&entries, "entries")? {
            if map_size(&entries, "entries")? <= bound && bytes <= MAX_BYTES {
                break;
            }
            if strict_equals(&candidate, key) && !plant::on("stc-bound-drops-written-key") {
                continue;
            }
            bytes -= entry_bytes(&entry)?;
            map_delete(&entries, &candidate, "entries")?;
        }
        Ok(record(&[("entries", entries)]))
    })
}

/// `useSessionTreeChangesStore.getState().entries.get(key)`.
fn entry_of(ctx: &mut Ctx<'_>, h: &H, key: &Value) -> Js {
    map_get(&entries(ctx, h)?, key, "getState().entries")
}

/// `if (useSessionTreeChangesStore.getState().entries.get(key)?.loading) patchEntry(key, { loading: false })`.
fn settle_loading(h: &H, ctx: &mut Ctx<'_>, key: &Value) -> Js<()> {
    if truthy(&loading_of(&entry_of(ctx, h, key)?)?) {
        patch_entry(h, ctx, key, &record(&[("loading", Value::Bool(false))]))?;
    }
    Ok(())
}

/// `areFilesEqual(left, right)`.
fn files_equal(left: &Value, right: &Value) -> Js<bool> {
    if plant::on("stc-files-always-replaced") {
        return Ok(false);
    }
    if strict_equals(left, right) {
        return Ok(true);
    }
    let length = |value: &Value, expression: &str| get(value, "length", expression);
    let (left_length, right_length) = (length(left, "left.length")?, length(right, "right.length")?);
    if !strict_equals(&left_length, &right_length) {
        return Ok(false);
    }
    let count = to_number(&left_length);
    let mut index = 0.0;
    while index < count {
        let at = crate::js::to_string(&Value::Number(index))?;
        let a = crate::js::get_key(left, &at, "left[index]")?;
        let b = crate::js::get_key(right, &at, "right[index]")?;
        for field in ["path", "oldPath", "status", "additions", "deletions", "reviewMode", "segmentCount"] {
            if !strict_equals(&get(&a, field, "a.field")?, &get(&b, field, "b.field")?) {
                return Ok(false);
            }
        }
        let (a_sessions, b_sessions) = (get(&a, "sessions", "a.sessions")?, get(&b, "sessions", "b.sessions")?);
        if !strict_equals(&length(&a_sessions, "a.sessions.length")?, &length(&b_sessions, "b.sessions.length")?) {
            return Ok(false);
        }
        // `a.sessions.some((id, sessionIndex) => id !== b.sessions[sessionIndex])`
        let Value::Object(listed) = &a_sessions else {
            return Err(error("TypeError", "client-engine: a.sessions.some is not a function"));
        };
        if !listed.is_array() {
            return Err(error("TypeError", "client-engine: a.sessions.some is not a function"));
        }
        for (position, id) in listed.present_elements_indexed() {
            let other = crate::js::get_key(
                &b_sessions,
                &crate::js::to_string(&Value::Number(f64::from(position)))?,
                "b.sessions[sessionIndex]",
            )?;
            if !strict_equals(&id, &other) {
                return Ok(false);
            }
        }
        index += 1.0;
    }
    Ok(true)
}

// ---------------------------------------------------------------- reads

/// One read's scope: what the IIFE and its `.then` close over.
#[derive(Clone)]
struct Read {
    handle: Handle<SessionTreeChangesStore>,
    directory: Value,
    root: Value,
    key: Value,
    read: Obj,
}

/// `refreshSessionTreeChanges(directory, rootSessionID)`.
fn refresh(h: &H, ctx: &mut Ctx<'_>, directory: &Value, root: &Value) -> Js {
    let b = binds(ctx, h)?;
    if !truthy(directory) || !truthy(root) {
        return Ok(Value::Object(promise::promise_resolve(ctx, Value::Undefined)?));
    }
    let key = key_of(ctx, directory, root)?;
    let active = map_get(&b.in_flight_reads, &key, "inFlightReads")?;
    if truthy(&active) && !plant::on("stc-reads-never-joined") {
        set_add(&b.dirty_reads, key, "dirtyReads")?;
        return Ok(active);
    }
    let read = promise::new_promise();
    map_set(&b.in_flight_reads, key.clone(), Value::Object(read.clone()), "inFlightReads")?;
    let scope = Read {
        handle: h.clone(),
        directory: directory.clone(),
        root: root.clone(),
        key,
        read: read.clone(),
    };
    let body_scope = scope.clone();
    let task = promise::async_call(ctx, |ctx, task| iteration(h, ctx, task, body_scope))?;
    let (fulfilled, rejected) = (scope.clone(), scope);
    promise::then(
        ctx.jobs(),
        &task,
        Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| {
            release(ctx, &fulfilled)?;
            promise::resolve_or_refuse(ctx, &fulfilled.read, Value::Undefined)?;
            Ok(Value::Undefined)
        })),
        Some(Box::new(move |ctx: &mut Ctx<'_>, reason: Value| {
            release(ctx, &rejected)?;
            promise::settle(ctx.jobs(), &rejected.read, Err(reason));
            Ok(Value::Undefined)
        })),
    );
    Ok(Value::Object(read))
}

/// `release()`: the read and its dirty mark dropped while it is still the key's.
fn release(ctx: &mut Ctx<'_>, scope: &Read) -> Js<()> {
    with_unit(ctx, &scope.handle, |unit, _| {
        let reads = unit.family.in_flight_reads.clone();
        if strict_equals(&map_get(&reads, &scope.key, "inFlightReads")?, &Value::Object(scope.read.clone())) {
            map_delete(&reads, &scope.key, "inFlightReads")?;
            set_delete(&unit.family.dirty_reads, &scope.key, "dirtyReads")?;
        }
        Ok(())
    })
}

/// One turn of the IIFE's `do ... while`, up to its `await`.
fn iteration(h: &H, ctx: &mut Ctx<'_>, task: &Obj, scope: Read) -> Js<Flow> {
    let b = binds(ctx, h)?;
    set_delete(&b.dirty_reads, &scope.key, "dirtyReads")?;
    let fetched = fetch(h, ctx, &scope.directory, &scope.root)?;
    let resumed = task.clone();
    promise::await_value(ctx, task, fetched, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let handle = scope.handle.clone();
        after_iteration(&handle, ctx, &resumed, scope, outcome)
    })
}

/// The IIFE after `await fetchSessionTreeChanges(...)`: the loop's checks and its condition.
fn after_iteration(h: &H, ctx: &mut Ctx<'_>, task: &Obj, scope: Read, outcome: Outcome) -> Js<Flow> {
    outcome?;
    let b = binds(ctx, h)?;
    if !strict_equals(&key_of(ctx, &scope.directory, &scope.root)?, &scope.key) {
        return Ok(Flow::Return(Value::Undefined));
    }
    let entry = entry_of(ctx, h, &scope.key)?;
    // `debounceTimers.has(key) || (entry?.loading === false && entry.error !== null)`
    let timed = map_has(&b.debounce_timers, &scope.key, "debounceTimers")?;
    let failed = strict_equals(&loading_of(&entry)?, &Value::Bool(false)) && !strict_equals(&get(&entry, "error", "entry.error")?, &Value::Null);
    if (timed || failed) && !plant::on("stc-recovery-bypassed") {
        return Ok(Flow::Return(Value::Undefined));
    }
    let current = strict_equals(&map_get(&b.in_flight_reads, &scope.key, "inFlightReads")?, &Value::Object(scope.read.clone()));
    if current && set_has(&b.dirty_reads, &scope.key, "dirtyReads")? && !plant::on("stc-dirty-read-dropped") {
        return iteration(h, ctx, task, scope);
    }
    Ok(Flow::Return(Value::Undefined))
}

/// One fetch's scope: what its continuation closes over.
struct Fetch {
    handle: Handle<SessionTreeChangesStore>,
    directory: Value,
    root: Value,
    key: Value,
    controller: Value,
    signal: Obj,
    sequence: Value,
}

/// `fetchSessionTreeChanges(directory, rootSessionID)`: the async function's promise.
fn fetch(h: &H, ctx: &mut Ctx<'_>, directory: &Value, root: &Value) -> Js {
    let task = promise::async_call(ctx, |ctx, task| fetch_body(h, ctx, task, directory, root))?;
    Ok(Value::Object(task))
}

/// The async function's body up to its `await` (or its end, when the fetcher threw at the call).
fn fetch_body(h: &H, ctx: &mut Ctx<'_>, task: &Obj, directory: &Value, root: &Value) -> Js<Flow> {
    let b = binds(ctx, h)?;
    if !truthy(directory) || !truthy(root) {
        return Ok(Flow::Return(Value::Undefined));
    }
    let key = key_of(ctx, directory, root)?;
    let timers = b.debounce_timers.clone();
    let pending_timer = map_get(&timers, &key, "debounceTimers")?;
    if !matches!(pending_timer, Value::Undefined) {
        ctx.clear_timer(&pending_timer)?;
        map_delete(&timers, &key, "debounceTimers")?;
    }

    let controller = Obj::new(Kind::Object(Proto::Class(Some(s("AbortController")))), Props::default());
    let made_signal = signal::signal(false, Value::Undefined);
    with_unit(ctx, h, |unit, _| {
        unit.family.controllers.push((controller.clone(), made_signal.clone()));
        Ok(())
    })?;
    let controller = Value::Object(controller);
    map_set(&b.in_flight_controllers, key.clone(), controller.clone(), "inFlightControllers")?;

    let known = get_or(&b.request_sequence, &key, Value::Number(0.0), "requestSequence")?;
    let sequence = crate::js::add(&known, &Value::Number(1.0))?;
    map_set(&b.request_sequence, key.clone(), sequence.clone(), "requestSequence")?;

    patch_entry(h, ctx, &key, &record(&[("loading", Value::Bool(true))]))?;

    let scope = Fetch {
        handle: h.clone(),
        directory: directory.clone(),
        root: root.clone(),
        key,
        controller,
        signal: made_signal.clone(),
        sequence,
    };
    let signal = Value::Object(made_signal);
    let fetcher = with_unit(ctx, h, |unit, _| Ok(unit.family.fetcher.clone()))?;
    let called = match &fetcher {
        Some(fetcher) => ctx.call(fetcher, &[root.clone(), directory.clone(), signal], "fetcher"),
        None => {
            // `opencodeClient.getSessionTreeChanges(rootSessionID, directory, { signal, summaryOnly: true })`
            let client = ctx.port_object("opencodeClient")?;
            let method = ctx.member(&client, "getSessionTreeChanges", "opencodeClient.getSessionTreeChanges")?;
            let options = record(&[("signal", signal), ("summaryOnly", Value::Bool(true))]);
            ctx.call(&method, &[root.clone(), directory.clone(), options], "opencodeClient.getSessionTreeChanges")
        }
    };
    let answer = match called {
        Ok(answer) => answer,
        Err(_) if ctx.halted() => return Err(Value::Undefined),
        // A fetcher that throws at the call: the `catch` in this same job.
        Err(thrown) => return caught(h, ctx, scope, thrown),
    };
    promise::await_value(ctx, task, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let handle = scope.handle.clone();
        match outcome.and_then(|result| checked(&scope, result)) {
            Ok(result) => after_try(&handle, ctx, scope, Ok(result)),
            Err(_) if ctx.halted() => Err(Value::Undefined),
            Err(thrown) => caught(&handle, ctx, scope, thrown),
        }
    })
}

/// The `try` block after its `await`: the answer's size, directory and identity checked (what throws is caught).
fn checked(scope: &Fetch, result: Value) -> Js {
    // `entryBytes({ ...result, fetchedAt: 0, loading: false, error: null }) > 8 MiB`
    let mut props = Props::default();
    spread_into(&mut props, &result);
    props.set(s("fetchedAt"), Value::Number(0.0));
    props.set(s("loading"), Value::Bool(false));
    props.set(s("error"), Value::Null);
    if entry_bytes(&Value::Object(Obj::new(Kind::Object(Proto::Object), props)))? > MAX_BYTES {
        return Err(error("Error", "Session change summary exceeds the cache limit"));
    }
    let answered_directory = get(&result, "directory", "result.directory")?;
    if truthy(&answered_directory)
        && !strict_equals(&normalize(&answered_directory, "value")?, &normalize(&scope.directory, "value")?)
        && !plant::on("stc-directory-unchecked")
    {
        return Err(error("Error", "Session change response directory mismatch"));
    }
    if !strict_equals(&get(&result, "rootSessionID", "result.rootSessionID")?, &scope.root) && !plant::on("stc-identity-unchecked") {
        return Err(error("Error", "Session change response identity mismatch"));
    }
    Ok(result)
}

/// The `catch (error)` block, then the rest of the body with no result.
fn caught(h: &H, ctx: &mut Ctx<'_>, scope: Fetch, thrown: Value) -> Js<Flow> {
    if signal::aborted(&scope.signal) {
        return Ok(Flow::Return(Value::Undefined));
    }
    // `error instanceof Error ? error.message : String(error)`
    let is_error = matches!(&thrown, Value::Object(object) if matches!(object.borrow().kind, Kind::Error { .. }));
    let failure = if is_error && !plant::on("stc-error-stored-as-string") {
        get(&thrown, "message", "error.message")?
    } else {
        if matches!(&thrown, Value::Object(object) if matches!(object.borrow().kind, Kind::Port(_))) {
            return Err(ctx.refuse("String() of a port object".into()));
        }
        Value::String(to_string(&thrown)?)
    };
    after_try(h, ctx, scope, Err((failure, thrown)))
}

/// The body after the `try`: `Ok` the checked answer, `Err` the failure message and its cause.
fn after_try(h: &H, ctx: &mut Ctx<'_>, scope: Fetch, result: Result<Value, (Value, Value)>) -> Js<Flow> {
    let b = binds(ctx, h)?;
    let key = scope.key.clone();
    // A newer request for the same key owns the entry now.
    let latest = map_get(&b.request_sequence, &key, "requestSequence")?;
    if signal::aborted(&scope.signal) || (!strict_equals(&latest, &scope.sequence) && !plant::on("stc-stale-answer-written")) {
        return Ok(Flow::Return(Value::Undefined));
    }
    if strict_equals(&map_get(&b.in_flight_controllers, &key, "inFlightControllers")?, &scope.controller) {
        map_delete(&b.in_flight_controllers, &key, "inFlightControllers")?;
        map_delete(&b.request_sequence, &key, "requestSequence")?;
    }
    if !strict_equals(&key_of(ctx, &scope.directory, &scope.root)?, &key) {
        settle_loading(h, ctx, &key)?;
        return Ok(Flow::Return(Value::Undefined));
    }

    let result = match result {
        Ok(result) => result,
        Err((failure, cause)) => {
            let attempt = get_or(&b.transient_retries, &key, Value::Number(0.0), "transientRetries")?;
            if retries_transient(h, ctx, &key, &attempt, &cause)? {
                map_set(
                    &b.transient_retries,
                    key.clone(),
                    crate::js::add(&attempt, &Value::Number(1.0))?,
                    "transientRetries",
                )?;
                // Keep retained rows and revision non-authoritative while recovery waits.
                let delay = backoff(&debounce_ms(ctx, h)?, &attempt);
                request(h, ctx, &scope.directory, &scope.root, false, Some(delay))?;
                return Ok(Flow::Return(Value::Undefined));
            }
            map_delete(&b.transient_retries, &key, "transientRetries")?;
            map_delete(&b.pending_retries, &key, "pendingRetries")?;
            let timers = b.debounce_timers.clone();
            let queued = map_get(&timers, &key, "debounceTimers")?;
            if !matches!(queued, Value::Undefined) {
                ctx.clear_timer(&queued)?;
                map_delete(&timers, &key, "debounceTimers")?;
            }
            patch_entry(h, ctx, &key, &record(&[("loading", Value::Bool(false)), ("error", failure)]))?;
            return Ok(Flow::Return(Value::Undefined));
        }
    };

    map_delete(&b.transient_retries, &key, "transientRetries")?;
    let previous = entry_of(ctx, h, &key)?;
    let field = |name: &str| get(&result, name, "result.field");
    let mut members: Vec<(&str, Value)> = Vec::new();
    for name in [
        "projectionState",
        "generatedAt",
        "restoreEligibility",
        "current",
        "coverageBySession",
        "revision",
        "fileCount",
        "nextCursor",
        "previousCursor",
        "pageIndex",
        "worktreeDirectory",
        "coverage",
        "reconciliationState",
        "reasons",
        "totalsMode",
        "restoreAvailable",
        "restoreReasons",
        "restoreProof",
        "undone",
    ] {
        members.push((name, field(name)?));
    }
    // `previous && areFilesEqual(previous.files, result.files) ? previous.files : result.files`
    let files = field("files")?;
    let files = if truthy(&previous) {
        let kept = get(&previous, "files", "previous.files")?;
        if files_equal(&kept, &files)? {
            get(&previous, "files", "previous.files")?
        } else {
            files
        }
    } else {
        files
    };
    members.push(("files", files));
    members.push(("sessionCount", field("sessionCount")?));
    members.push(("hasUnattributedMutations", field("hasUnattributedMutations")?));
    members.push(("firstUserMessageID", field("firstUserMessageID")?));
    members.push(("fetchedAt", ctx.date_now()?));
    members.push(("loading", Value::Bool(false)));
    members.push(("error", Value::Null));
    patch_entry(h, ctx, &key, &record(&members))?;

    let pending = still_pending(&result)?;
    let subscribed = to_number(&get_or(&b.subscriber_counts, &key, Value::Number(0.0), "subscriberCounts")?) > 0.0;
    if pending && subscribed && !plant::on("stc-pending-not-retried") {
        let attempt = get_or(&b.pending_retries, &key, Value::Number(0.0), "pendingRetries")?;
        let next = crate::js::add(&attempt, &Value::Number(1.0))?;
        let next = Value::Number(js_min(to_number(&next), 5.0));
        map_set(&b.pending_retries, key.clone(), next, "pendingRetries")?;
        let delay = backoff(&debounce_ms(ctx, h)?, &attempt);
        request(h, ctx, &scope.directory, &scope.root, false, Some(delay))?;
    } else {
        map_delete(&b.pending_retries, &key, "pendingRetries")?;
    }
    Ok(Flow::Return(Value::Undefined))
}

/// `Math.min(a, b)` for two numbers (NaN wins).
fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) }
}

/// `failureCause instanceof ScopedRevertError && failureCause.status === 503 && isTransientError(failureCause) &&
/// (subscriberCounts.get(key) ?? 0) > 0 && attempt < MAX_TRANSIENT_RETRIES`.
fn retries_transient(h: &H, ctx: &mut Ctx<'_>, key: &Value, attempt: &Value, cause: &Value) -> Js<bool> {
    let b = binds(ctx, h)?;
    if plant::on("stc-transient-not-retried") {
        return Ok(false);
    }
    // `instanceof` of a port class: its `Symbol.hasInstance`, a port call.
    let class = ctx.port_function("ScopedRevertError")?;
    let has_instance = ctx.member(&class, "Symbol(Symbol.hasInstance)", "ScopedRevertError[Symbol.hasInstance]")?;
    if !matches!(&has_instance, Value::Object(object) if object.is_function()) {
        return Err(ctx.refuse("instanceof ScopedRevertError where the recording made no Symbol.hasInstance call".into()));
    }
    if !truthy(&ctx.call(&has_instance, std::slice::from_ref(cause), "ScopedRevertError[Symbol.hasInstance]")?) {
        return Ok(false);
    }
    if !strict_equals(&get(cause, "status", "failureCause.status")?, &Value::Number(503.0)) {
        return Ok(false);
    }
    if !truthy(&ctx.port("isTransientError", std::slice::from_ref(cause))?) {
        return Ok(false);
    }
    let subscribers = get_or(&b.subscriber_counts, key, Value::Number(0.0), "subscriberCounts")?;
    if !crate::js::less_than(&Value::Number(0.0), &subscribers)? {
        return Ok(false);
    }
    crate::js::less_than(attempt, &Value::Number(MAX_TRANSIENT_RETRIES))
}

/// `result.projectionState === 'missing' || ... || result.reasons?.some((reason) => [...].includes(reason))`.
fn still_pending(result: &Value) -> Js<bool> {
    let state = get(result, "projectionState", "result.projectionState")?;
    if state.is_str("missing") || state.is_str("refreshing") {
        return Ok(true);
    }
    if get(result, "reconciliationState", "result.reconciliationState")?.is_str("pending") {
        return Ok(true);
    }
    let reasons = get(result, "reasons", "result.reasons")?;
    if reasons.is_nullish() {
        return Ok(false);
    }
    let Value::Object(listed) = &reasons else {
        return Err(error("TypeError", "client-engine: result.reasons?.some is not a function"));
    };
    if !listed.is_array() {
        return Err(error("TypeError", "client-engine: result.reasons?.some is not a function"));
    }
    Ok(listed
        .present_elements()
        .unwrap_or_default()
        .iter()
        .any(|reason| reason.is_str("history_pending") || reason.is_str("capture_pending") || reason.is_str("receipts_pending")))
}

// ---------------------------------------------------------------- requests and subscriptions

/// `requestSessionTreeChangesRefresh(directory, rootSessionID, { immediate, delayMs })` (`delay`: `None` is
/// `undefined`).
fn request(h: &H, ctx: &mut Ctx<'_>, directory: &Value, root: &Value, immediate: bool, delay: Option<Value>) -> Js<()> {
    let b = binds(ctx, h)?;
    if !truthy(directory) || !truthy(root) {
        return Ok(());
    }
    if immediate && !plant::on("stc-immediate-debounced") {
        refresh(h, ctx, directory, root)?;
        return Ok(());
    }
    let key = key_of(ctx, directory, root)?;
    let timers = b.debounce_timers.clone();
    // Ambient hints coalesce behind the recovery owner.
    if delay.is_none() && map_has(&b.transient_retries, &key, "transientRetries")? && map_has(&timers, &key, "debounceTimers")? {
        return Ok(());
    }
    if delay.is_none() && map_has(&b.in_flight_reads, &key, "inFlightReads")? {
        set_add(&b.dirty_reads, key, "dirtyReads")?;
        return Ok(());
    }
    if delay.is_none() {
        map_delete(&b.pending_retries, &key, "pendingRetries")?;
    }
    let existing = map_get(&timers, &key, "debounceTimers")?;
    if !matches!(existing, Value::Undefined) {
        ctx.clear_timer(&existing)?;
    }
    let callback = hand_out(ctx, h, "debounced", vec![directory.clone(), root.clone(), key.clone()])?;
    let delay = match delay {
        Some(delay) if !delay.is_nullish() => delay,
        _ => debounce_ms(ctx, h)?,
    };
    let handle = ctx.set_timer(&callback, &[], &delay, false)?;
    map_set(&timers, key, handle, "debounceTimers")
}

/// The debounce timer's callback.
fn debounced(h: &H, ctx: &mut Ctx<'_>, directory: &Value, root: &Value, key: &Value) -> Js<()> {
    let b = binds(ctx, h)?;
    map_delete(&b.debounce_timers, key, "debounceTimers")?;
    // A delayed retry cannot carry an old runtime/account scope to a new host.
    if !strict_equals(&key_of(ctx, directory, root)?, key) {
        map_delete(&b.transient_retries, key, "transientRetries")?;
        return settle_loading(h, ctx, key);
    }
    refresh(h, ctx, directory, root)?;
    Ok(())
}

/// `requestSessionTreeChangesRefresh(directory, rootSessionID, options = {})` as the export reads its options.
fn request_export(h: &H, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
    let options = arg(args, 2);
    let options = if matches!(options, Value::Undefined) { record(&[]) } else { options };
    let (directory, root) = (arg(args, 0), arg(args, 1));
    if !truthy(&directory) || !truthy(&root) {
        return Ok(());
    }
    let immediate = truthy(&get(&options, "immediate", "options.immediate")?);
    let delay = if immediate {
        None
    } else {
        match get(&options, "delayMs", "options.delayMs")? {
            Value::Undefined => None,
            given => Some(given),
        }
    };
    request(h, ctx, &directory, &root, immediate, delay)
}

/// `observeSessionTreeActivity(directory, rootSessionID, isWorking)`.
fn observe_activity(h: &H, ctx: &mut Ctx<'_>, directory: &Value, root: &Value, working: &Value) -> Js<()> {
    let b = binds(ctx, h)?;
    if !truthy(directory) || !truthy(root) {
        return Ok(());
    }
    let key = key_of(ctx, directory, root)?;
    let previous = map_get(&b.working_by_key, &key, "workingByKey")?;
    map_set(&b.working_by_key, key, working.clone(), "workingByKey")?;
    let edge = if plant::on("stc-activity-any-idle") {
        !truthy(working)
    } else {
        strict_equals(&previous, &Value::Bool(true)) && !truthy(working)
    };
    if edge {
        request(h, ctx, directory, root, false, None)?;
    }
    Ok(())
}

/// `observeSessionTreeMembers(directory, rootSessionID, sessionIDs)`: no empty-argument guard.
fn observe_members(h: &H, ctx: &mut Ctx<'_>, directory: &Value, root: &Value, ids: &Value) -> Js<()> {
    let b = binds(ctx, h)?;
    let key = key_of(ctx, directory, root)?;
    let members = new_set();
    set_add(&members, root.clone(), "new Set")?;
    for id in crate::js::iterate(ids, "...sessionIDs")? {
        set_add(&members, id, "new Set")?;
    }
    map_set(&b.session_ids_by_key, key, members, "sessionIdsByKey")
}

/// `subscribeSessionTreeChanges(directory, rootSessionID)`: the release function.
fn subscribe(h: &H, ctx: &mut Ctx<'_>, directory: &Value, root: &Value) -> Js {
    let b = binds(ctx, h)?;
    if !truthy(directory) || !truthy(root) {
        return hand_out(ctx, h, "noop", Vec::new());
    }
    let key = key_of(ctx, directory, root)?;
    let known = get_or(&b.subscriber_counts, &key, Value::Number(0.0), "subscriberCounts")?;
    let count = crate::js::add(&known, &Value::Number(1.0))?;
    map_set(&b.subscriber_counts, key.clone(), count.clone(), "subscriberCounts")?;
    let first = strict_equals(&count, &Value::Number(1.0));
    let missing = !map_has(&entries(ctx, h)?, &key, "getState().entries")?;
    if first || missing {
        refresh(h, ctx, directory, root)?;
    }
    // `let released = false`, one cell per subscription.
    let released = record(&[("released", Value::Bool(false))]);
    hand_out(ctx, h, "release", vec![key, released])
}

/// The function `subscribeSessionTreeChanges` hands back.
fn unsubscribe(h: &H, ctx: &mut Ctx<'_>, key: &Value, released: &Value) -> Js<()> {
    let b = binds(ctx, h)?;
    if truthy(&get(released, "released", "released")?) && !plant::on("stc-release-runs-twice") {
        return Ok(());
    }
    if let Value::Object(cell) = released {
        crate::js::set(cell, s("released"), Value::Bool(true));
    }
    let known = get_or(&b.subscriber_counts, key, Value::Number(1.0), "subscriberCounts")?;
    let remaining = crate::js::add(&known, &Value::Number(-1.0))?;
    if to_number(&remaining) <= 0.0 {
        let family = &b;
        map_delete(&family.subscriber_counts, key, "subscriberCounts")?;
        map_delete(&family.working_by_key, key, "workingByKey")?;
        map_delete(&family.session_ids_by_key, key, "sessionIdsByKey")?;
        map_delete(&family.pending_retries, key, "pendingRetries")?;
        map_delete(&family.transient_retries, key, "transientRetries")?;
        let controller = map_get(&family.in_flight_controllers, key, "inFlightControllers")?;
        if !controller.is_nullish() {
            abort(ctx, h, &controller)?;
        }
        let family = &b;
        map_delete(&family.in_flight_controllers, key, "inFlightControllers")?;
        map_delete(&family.in_flight_reads, key, "inFlightReads")?;
        set_delete(&family.dirty_reads, key, "dirtyReads")?;
        map_delete(&family.request_sequence, key, "requestSequence")?;
        settle_loading(h, ctx, key)?;
        let timers = b.debounce_timers.clone();
        let timer = map_get(&timers, key, "debounceTimers")?;
        if !matches!(timer, Value::Undefined) {
            ctx.clear_timer(&timer)?;
            map_delete(&timers, key, "debounceTimers")?;
        }
    } else {
        map_set(&b.subscriber_counts, key.clone(), remaining, "subscriberCounts")?;
    }
    Ok(())
}

/// `clearSessionTreeChanges(directory, rootSessionID)`.
fn clear_one(h: &H, ctx: &mut Ctx<'_>, directory: &Value, root: &Value) -> Js<()> {
    let b = binds(ctx, h)?;
    if !truthy(directory) || !truthy(root) {
        return Ok(());
    }
    let key = key_of(ctx, directory, root)?;
    let timers = b.debounce_timers.clone();
    let timer = map_get(&timers, &key, "debounceTimers")?;
    if !matches!(timer, Value::Undefined) {
        ctx.clear_timer(&timer)?;
        map_delete(&timers, &key, "debounceTimers")?;
    }
    let controller = map_get(&b.in_flight_controllers, &key, "inFlightControllers")?;
    if !controller.is_nullish() {
        abort(ctx, h, &controller)?;
    }
    let family = &b;
    map_delete(&family.in_flight_controllers, &key, "inFlightControllers")?;
    map_delete(&family.in_flight_reads, &key, "inFlightReads")?;
    set_delete(&family.dirty_reads, &key, "dirtyReads")?;
    map_delete(&family.request_sequence, &key, "requestSequence")?;
    map_delete(&family.working_by_key, &key, "workingByKey")?;
    map_delete(&family.session_ids_by_key, &key, "sessionIdsByKey")?;
    map_delete(&family.pending_retries, &key, "pendingRetries")?;
    map_delete(&family.transient_retries, &key, "transientRetries")?;
    update_detached(ctx, h, |state| {
        let current = read(state, "entries", "current.entries")?;
        if !map_has(&current, &key, "current.entries")? {
            return Ok(state.clone());
        }
        let entries = copy_map(&current, "current.entries")?;
        map_delete(&entries, &key, "entries")?;
        Ok(record(&[("entries", entries)]))
    })
}

/// `clearDirectorySessionTreeChanges(directory)`: every entry key and timer key of the directory, a key in both
/// cleared twice.
fn clear_directory(h: &H, ctx: &mut Ctx<'_>, directory: &Value) -> Js<()> {
    let b = binds(ctx, h)?;
    if !truthy(directory) {
        return Ok(());
    }
    let normalized = normalize(directory, "value")?;
    let mut keys: Vec<Value> = map_entries(&entries(ctx, h)?, "entries")?.into_iter().map(|(key, _)| key).collect();
    if !plant::on("stc-clear-directory-timers-skipped") {
        keys.extend(map_entries(&b.debounce_timers, "debounceTimers")?.into_iter().map(|(key, _)| key));
    }
    for key in keys {
        if !strict_equals(&split_key(ctx, &key)?.0, &normalized) {
            continue;
        }
        let (_, root) = split_key(ctx, &key)?;
        clear_one(h, ctx, directory, &root)?;
    }
    Ok(())
}

/// `resetSessionTreeChanges()`.
fn reset(h: &H, ctx: &mut Ctx<'_>) -> Js<()> {
    let b = binds(ctx, h)?;
    clear(&b.pending_retries);
    clear(&b.transient_retries);
    if !plant::on("stc-reset-timers-kept") {
        for (_, timer) in map_entries(&b.debounce_timers, "debounceTimers")? {
            ctx.clear_timer(&timer)?;
        }
        clear(&b.debounce_timers);
    }
    for (_, controller) in map_entries(&b.in_flight_controllers, "inFlightControllers")? {
        if controller.is_nullish() {
            return Err(crate::js::not_an_object(&controller, "controller.abort"));
        }
        abort(ctx, h, &controller)?;
    }
    let family = &b;
    for collection in [
        &family.in_flight_controllers,
        &family.in_flight_reads,
        &family.dirty_reads,
        &family.request_sequence,
        &family.subscriber_counts,
        &family.working_by_key,
        &family.session_ids_by_key,
    ] {
        clear(collection);
    }
    let next = record(&[("entries", new_map())]);
    set_detached(ctx, h, next, &Value::Undefined)
}

// ---------------------------------------------------------------- the load-time listeners

/// `subscribeAuthPrincipal(() => { ... })`: a principal change resets everything.
fn on_auth_principal(h: &H, ctx: &mut Ctx<'_>) -> Js<()> {
    let principal = ctx.port("getAuthPrincipal", &[])?;
    let next = ctx.member(&principal, "id", "getAuthPrincipal().id")?;
    let known = with_unit(ctx, h, |unit, _| Ok(unit.family.auth_identity.clone()))?;
    if strict_equals(&next, &known) || plant::on("stc-auth-change-ignored") {
        return Ok(());
    }
    with_unit(ctx, h, |unit, _| {
        unit.family.auth_identity = next;
        Ok(())
    })?;
    reset(h, ctx)
}

/// `sessionEvents.onGitRefreshHint(({ directory, sessionChanges, sessionID }) => { ... })`.
fn on_git_refresh_hint(h: &H, ctx: &mut Ctx<'_>, hint: &Value) -> Js<()> {
    let b = binds(ctx, h)?;
    let directory = get(hint, "directory", "{ directory }")?;
    let session_changes = get(hint, "sessionChanges", "{ sessionChanges }")?;
    let session_id = get(hint, "sessionID", "{ sessionID }")?;
    let normalized = normalize(&directory, "value")?;
    for (key, _) in map_entries(&b.subscriber_counts, "subscriberCounts")? {
        if !strict_equals(&split_key(ctx, &key)?.0, &normalized) {
            continue;
        }
        let (_, root) = split_key(ctx, &key)?;
        if truthy(&session_changes) && truthy(&session_id) && !strict_equals(&session_id, &root) && !plant::on("stc-hint-members-ignored") {
            let members = map_get(&b.session_ids_by_key, &key, "sessionIdsByKey")?;
            let member = !members.is_nullish() && set_has(&members, &session_id, "sessionIdsByKey.get(key)")?;
            if !member {
                continue;
            }
        }
        request(h, ctx, &directory, &root, false, None)?;
    }
    Ok(())
}

impl StoreFamily for SessionTreeChangesStore {
    const STORE: &'static str = "useSessionTreeChangesStore";
    const EXPORTS: &'static [&'static str] = EXPORTS;
    const BINDINGS: &'static [&'static str] = BINDINGS;
    const LET_BINDINGS: &'static [&'static str] = &["debounceMs", "authIdentity"];
    const LOADS_THROUGH_PORTS: bool = true;

    /// `create(() => ({ entries: new Map() }))` and the bindings; the principal is read in `loaded`.
    fn load(core: &mut Core) -> Self {
        core.init(record(&[("entries", new_map())]));
        SessionTreeChangesStore {
            fetcher: None,
            debounce_ms: Value::Number(DEBOUNCE_MS),
            debounce_timers: new_map(),
            request_sequence: new_map(),
            in_flight_controllers: new_map(),
            in_flight_reads: new_map(),
            dirty_reads: new_set(),
            subscriber_counts: new_map(),
            working_by_key: new_map(),
            session_ids_by_key: new_map(),
            pending_retries: new_map(),
            transient_retries: new_map(),
            auth_identity: Value::Undefined,
            empty_files: Value::Object(Obj::array(Vec::new())),
            controllers: Vec::new(),
            handle: Handle::new(),
        }
    }

    /// `let authIdentity = getAuthPrincipal().id`, then the two listeners subscribed.
    fn loaded(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        let principal = ctx.port("getAuthPrincipal", &[])?;
        unit.family.auth_identity = ctx.member(&principal, "id", "getAuthPrincipal().id")?;
        let listener = unit.core.hand_to_port_at_load(AUTH_LISTENER, "onAuthPrincipal");
        ctx.port("subscribeAuthPrincipal", &[listener])?;
        if plant::on("stc-git-hints-unsubscribed") {
            return Ok(());
        }
        let events = ctx.port_object("sessionEvents")?;
        let subscribe = ctx.member(&events, "onGitRefreshHint", "sessionEvents.onGitRefreshHint")?;
        let listener = unit.core.hand_to_port_at_load(GIT_HINT_LISTENER, "onGitRefreshHint");
        ctx.call(&subscribe, &[listener], "sessionEvents.onGitRefreshHint")?;
        Ok(())
    }

    fn bind(&mut self, handle: Handle<Self>) {
        self.handle = handle;
    }

    fn bindings(&self) -> Vec<Value> {
        vec![
            self.debounce_ms.clone(),
            self.debounce_timers.clone(),
            self.request_sequence.clone(),
            self.in_flight_controllers.clone(),
            self.in_flight_reads.clone(),
            self.dirty_reads.clone(),
            self.subscriber_counts.clone(),
            self.working_by_key.clone(),
            self.session_ids_by_key.clone(),
            self.pending_retries.clone(),
            self.transient_retries.clone(),
            self.auth_identity.clone(),
        ]
    }

    fn assign(&mut self, name: &str, value: Value) {
        match name {
            "debounceMs" => self.debounce_ms = value,
            "authIdentity" => self.auth_identity = value,
            _ => {}
        }
    }

    /// The unit runs re-entrantly only (`run_detached`): a `Shared` unit never calls this.
    fn run(_unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, _callable: &Callable, _args: &[Value]) -> Js {
        Err(ctx.refuse("the session tree changes store's unit runs re-entrantly only".into()))
    }

    const REENTRANT: bool = true;

    fn run_detached(h: &H, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let undefined = |result: Js<()>| result.map(|()| Value::Undefined);
        let (first, second) = (arg(args, 0), arg(args, 1));
        match callable {
            Callable::Export("getSessionTreeChangesKey") => key_of(ctx, &first, &second),
            Callable::Export("setSessionTreeChangesFetcher") => with_unit(ctx, h, |unit, _| {
                unit.family.fetcher = if first.is_nullish() { None } else { Some(first) };
                Ok(Value::Undefined)
            }),
            Callable::Export("setSessionTreeChangesDebounceForTests") => with_unit(ctx, h, |unit, _| {
                unit.family.debounce_ms = if first.is_nullish() { Value::Number(DEBOUNCE_MS) } else { first };
                Ok(Value::Undefined)
            }),
            Callable::Export("refreshSessionTreeChanges") => refresh(h, ctx, &first, &second),
            Callable::Export("requestSessionTreeChangesRefresh") => undefined(request_export(h, ctx, args)),
            Callable::Export("observeSessionTreeActivity") => undefined(observe_activity(h, ctx, &first, &second, &arg(args, 2))),
            Callable::Export("observeSessionTreeMembers") => undefined(observe_members(h, ctx, &first, &second, &arg(args, 2))),
            Callable::Export("subscribeSessionTreeChanges") => subscribe(h, ctx, &first, &second),
            Callable::Export("clearSessionTreeChanges") => undefined(clear_one(h, ctx, &first, &second)),
            Callable::Export("clearDirectorySessionTreeChanges") => undefined(clear_directory(h, ctx, &first)),
            Callable::Export("resetSessionTreeChanges" | "resetSessionTreeChangesForTests") => undefined(reset(h, ctx)),
            Callable::Handed("debounced", captures) => undefined(debounced(h, ctx, &captures[0], &captures[1], &captures[2])),
            Callable::Handed("release", captures) => undefined(unsubscribe(h, ctx, &captures[0], &captures[1])),
            Callable::Handed("onAuthPrincipal", _) => undefined(on_auth_principal(h, ctx)),
            Callable::Handed("onGitRefreshHint", _) => undefined(on_git_refresh_hint(h, ctx, &first)),
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded), shared with its promise jobs.
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Shared::<SessionTreeChangesStore>::load())
}
