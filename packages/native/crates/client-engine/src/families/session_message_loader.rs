//! `packages/ui/src/sync/session-message-loader.ts` (family `session-message-loader`, package C16c): session message
//! paging. The test constructs a `SessionMessageLoader` (a `new` input) and calls its methods; the instance's fields are
//! its own members (`childStores`, the `entries`, `prefetched` and `toolOutputLoads` Maps, `activeKey`,
//! `selectionRevision`, `activePrefetchDirectory`, `disposed`), and each entry is the plain object the class makes
//! (`snapshot`, `listeners`, `inflight`, `queuedRefresh`, `optimistic`, `planSelectionOwner`), so the snapshot shows them
//! as the recorder does. The methods live on the prototype (`Instance::method`).
//!
//! Ports: the child store manager handed to the constructor (a port object: `ensureChild`, `getChild` and `children`,
//! and the directory stores it answers, port functions whose `getState` answers a port object), the API client's scoped
//! SDK (`opencodeClient.getScopedSdkClient`, whose `session.messages` and `session.message` answers are port objects
//! down to their response headers), the feature flag and selection stores (their `getState` a port call answered by a
//! port object), the session UI store ref, the prefetch cache, the pagination mirror, the failure notifications, the
//! change attribution and the load instrumentation. Every read of a directory store's state is a `read` effect, so the
//! inlined helpers over that state (`getSessionMaterializationStatus`, `materializeSessionSnapshots`, the plan selection
//! selector) read each member through the context first, in the order the TypeScript reads it, and run the inlined code
//! (`materialization`, `revert-transactions`, `session-plan-selection`) on what was read; a spread of the state
//! (`{ ...current }`) lists its keys (the `keys` effect) and reads each data key. Inlined besides: `retry`,
//! `sanitize`, `optimistic`, `message-order`, `message-fetch` and `sdk-result`, `session-user-activity`,
//! `session-cache`, `tool-output`, `DEFAULT_MESSAGE_LIMIT`.
//!
//! The module's load reads the fast-load flag once (`EMPTY_SESSION_MESSAGE_LOAD_STATE`), a load call
//! (`Instance::loads_through_ports`). Three `.finally` calls are engine-dependent sites (decision CD6,
//! `promise::ENGINE_DEPENDENT_SITES`): `startLoad`'s (the derived promise is the entry's `inflight`, which callers
//! await), `ensurePlanSelection`'s (the owner's promise) and `loadToolOutput`'s (the shared expand read).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{
    Js, Kind, Obj, Props, Proto, Value, get, get_opt, get_value_key_opt, iterate, json_stringify, math_max, s, spread, strict_equals, to_number,
    to_property_key, to_string, truthy,
};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::store::{map_delete, map_entries, map_get_opt, map_set, map_size, new_map, new_set, record, set_add, set_delete, set_has};
use super::{Injected, Instance, arg};

pub const EXPORTS: &[&str] = &["SessionMessageLoader"];

/// The module ports (export names; the port map names the modules).
pub const PORTS: &[&str] = &[
    "opencodeClient",
    "useFeatureFlagsStore",
    "streamPerfObserve",
    "reconcileSessionChangeAttribution",
    "clearSessionPrefetch",
    "getSessionPrefetch",
    "setSessionPrefetch",
    "clearSessionMessagePagination",
    "setSessionMessagePagination",
    "startSessionLoadPerformanceEvent",
    "reconcileSessionFailureNotifications",
    "useSelectionStore",
    "getSessionUIStoreIfInitialized",
];

/// The child store manager handed to the constructor.
pub const INJECTED: &[Injected] = &[Injected {
    entry: "SessionMessageLoader",
    member: None,
    arg: 0,
    key: None,
    name: "childStores",
    only_function: false,
    collections: false,
}];

/// The prototype's methods (its private ones too: they are on the prototype at run time).
const METHODS: &[&str] = &[
    "activate",
    "setActivePrefetchDirectory",
    "ensure",
    "prefetch",
    "loadOlder",
    "trimToTail",
    "refreshTail",
    "getSnapshot",
    "assertPlanSelectionReady",
    "subscribe",
    "hasOptimistic",
    "optimisticAdd",
    "optimisticRemove",
    "loadToolOutput",
    "invalidateSession",
    "invalidateDirectory",
    "dispose",
    "normalizeTarget",
    "keyFor",
    "targetFromKey",
    "getEntry",
    "patchEntry",
    "bumpGeneration",
    "mirrorPagination",
    "startLoad",
    "restorePlanSelection",
    "ensurePlanSelection",
    "loadInitial",
    "loadBelowTailAnchor",
    "fetchPageBelowAnchor",
    "fetchPage",
    "commitPage",
    "findOmittedToolOutputOwner",
    "persistCoverage",
    "retainPrefetched",
];

/// `SKIP_PARTS`.
const SKIP_PARTS: [&str; 3] = ["patch", "step-start", "step-finish"];
const FAST_INITIAL_PAGE_SIZE: f64 = 50.0;
const FAST_EXPANSION_LIMITS: [f64; 2] = [100.0, 150.0];
const TAIL_REFRESH_LIMIT: f64 = 30.0;
const FRESHNESS_TTL_MS: f64 = 15_000.0;
const PLAN_SELECTION_MAX_PAGES: f64 = 10.0;
const PLAN_SELECTION_MAX_RECORDS: f64 = 1_000.0;
const TAIL_ANCHOR_MAX_PAGES: u32 = 10;
const PLAN_SELECTION_MAX_BYTES: f64 = 8.0 * 1024.0 * 1024.0;
const PLAN_SELECTION_PENDING_MESSAGE: &str = "The session's Plan choice is still loading. Wait or choose Plan explicitly before sending.";
const PLAN_SELECTION_ERROR_MESSAGE: &str = "The session's Plan choice could not be restored. Retry or choose Plan explicitly before sending.";
/// `DEFAULT_MESSAGE_LIMIT` of `stores/types/sessionTypes.ts`.
const DEFAULT_MESSAGE_LIMIT: f64 = 200.0;
/// `retry`'s defaults (`sync/retry.ts`).
const ATTEMPTS: u32 = 3;
const DELAY_MS: f64 = 500.0;
const FACTOR: f64 = 2.0;
const MAX_DELAY_MS: f64 = 10_000.0;

/// `this.isCurrent`-style closures: whether a load (or a plan-selection read) still owns its entry.
type Current = Rc<dyn Fn(&mut Ctx<'_>) -> Js<bool>>;

fn text(value: &str) -> Value {
    Value::String(s(value))
}

fn concat(parts: &[&[u16]]) -> Value {
    Value::String(parts.concat().into())
}

/// `this.<field>` of the instance, or a member of an entry (own members; no effect).
fn field(this: &Value, key: &str) -> Value {
    get_opt(this, key)
}

fn set_field(this: &Value, key: &str, value: Value) {
    if let Value::Object(object) = this {
        crate::js::set(object, s(key), value);
    }
}

fn disposed(this: &Value) -> bool {
    truthy(&field(this, "disposed"))
}

/// `entry.snapshot.<key>`.
fn snap(entry: &Value, key: &str) -> Value {
    get_opt(&field(entry, "snapshot"), key)
}

/// `new Error(message)`, the product's own error.
fn product_error(message: &str) -> Value {
    Value::Object(Obj::new(
        Kind::Error {
            class: s("Error"),
            name: s("Error"),
            message: s(message),
            cause: None,
        },
        Props::default(),
    ))
}

fn is_error(value: &Value) -> bool {
    matches!(value, Value::Object(object) if matches!(object.borrow().kind, Kind::Error { .. }))
}

fn is_port(value: &Value) -> bool {
    matches!(value, Value::Object(object) if matches!(object.borrow().kind, Kind::Port(_)))
}

/// A fresh promise fulfilled with `undefined` (`Promise.resolve()`).
fn resolved(ctx: &mut Ctx<'_>) -> Js {
    Ok(Value::Object(promise::promise_resolve(ctx, Value::Undefined)?))
}

/// `base.key` through the context: a read effect on a port object, the member otherwise.
fn read(ctx: &mut Ctx<'_>, base: &Value, key: &str) -> Js {
    ctx.member(base, key, key)
}

/// `base.key(...args)` through the context.
fn call_member(ctx: &mut Ctx<'_>, base: &Value, key: &str, args: &[Value]) -> Js {
    let callee = ctx.member(base, key, key)?;
    ctx.call(&callee, args, key)
}

/// `base[key]` for a key that is a value: the engine's TypeError on `null` and `undefined`.
fn index(base: &Value, key: &Value, expression: &str) -> Js {
    if base.is_nullish() {
        return Err(crate::js::not_an_object(base, expression));
    }
    get_value_key_opt(base, key)
}

/// `value ?? []`.
fn or_empty(value: Value) -> Value {
    if value.is_nullish() { Value::Object(Obj::array(Vec::new())) } else { value }
}

fn length_of(value: &Value) -> Js<f64> {
    Ok(to_number(&get(value, "length", "length")?))
}

/// `isUserMessage(message)`: `(typeof clientRole === "string" ? clientRole : role) === "user"`.
fn is_user_message(message: &Value) -> Js<bool> {
    let client_role = get(message, "clientRole", "candidate.clientRole")?;
    let role = if matches!(client_role, Value::String(_)) && !plant::on("sml-client-role-ignored") {
        client_role
    } else {
        get(message, "role", "candidate.role")?
    };
    Ok(role.is_str("user"))
}

/// `new TextEncoder().encode(JSON.stringify(value)).byteLength`.
fn utf8_length(value: &Value) -> Js<f64> {
    let Some(json) = json_stringify(value)? else {
        return Err(crate::js::error(
            "TypeError",
            "client-engine: TextEncoder.encode of undefined is not reproduced",
        ));
    };
    Ok(String::from_utf16_lossy(&json).len() as f64)
}

// ------------------------------------------------------------------ the module's ports

/// `useFeatureFlagsStore.getState().sessionFastLoadEnabled` (the store's `getState` a port call, its answer a port
/// object whose member read is an effect).
fn fast_load_enabled(ctx: &mut Ctx<'_>) -> Js<bool> {
    let hook = ctx.port_function("useFeatureFlagsStore")?;
    let state = call_member(ctx, &hook, "getState", &[])?;
    Ok(truthy(&read(ctx, &state, "sessionFastLoadEnabled")?))
}

/// `getInitialPageSize()`.
fn initial_page_size(ctx: &mut Ctx<'_>) -> Js<f64> {
    if !fast_load_enabled(ctx)? {
        return Ok(DEFAULT_MESSAGE_LIMIT);
    }
    Ok(if plant::on("sml-fast-page-size") {
        FAST_INITIAL_PAGE_SIZE + 1.0
    } else {
        FAST_INITIAL_PAGE_SIZE
    })
}

/// `createDefaultState()`.
fn default_state(ctx: &mut Ctx<'_>) -> Js {
    let limit = initial_page_size(ctx)?;
    Ok(record(&[
        ("status", text("idle")),
        ("loadingKind", Value::Null),
        ("error", Value::Null),
        ("resolved", Value::Bool(false)),
        ("limit", Value::Number(limit)),
        ("cursor", Value::Undefined),
        ("complete", Value::Bool(false)),
        ("tailAnchorMessageID", Value::Undefined),
        ("generation", Value::Number(0.0)),
        ("updatedAt", Value::Undefined),
        ("planSelectionStatus", text("unresolved")),
        ("planSelectionError", Value::Null),
    ]))
}

/// `useSelectionStore.getState()`.
fn selections(ctx: &mut Ctx<'_>) -> Js {
    let hook = ctx.port_function("useSelectionStore")?;
    call_member(ctx, &hook, "getState", &[])
}

/// `this.childStores.ensureChild(directory, { bootstrap: false })`.
fn ensure_child(ctx: &mut Ctx<'_>, this: &Value, directory: &Value) -> Js {
    let options = record(&[("bootstrap", Value::Bool(false))]);
    call_member(ctx, &field(this, "childStores"), "ensureChild", &[directory.clone(), options])
}

/// `this.childStores.getChild(directory)`.
fn get_child(ctx: &mut Ctx<'_>, this: &Value, directory: &Value) -> Js {
    call_member(ctx, &field(this, "childStores"), "getChild", std::slice::from_ref(directory))
}

/// `store.getState()`.
fn state_of(ctx: &mut Ctx<'_>, store: &Value) -> Js {
    call_member(ctx, store, "getState", &[])
}

/// `{ ...state }`: the state's keys (the `keys` effect on a port object), then each key read in order (a data key a
/// `read` effect; a function key the port function, no effect).
fn spread_state(ctx: &mut Ctx<'_>, state: &Value) -> Js<Obj> {
    let keys = ctx.keys(state, "state")?;
    let copy = Obj::object();
    for key in keys {
        let name = String::from_utf16_lossy(&key);
        let value = ctx.member(state, &name, "state[key]")?;
        crate::js::set(&copy, key, value);
    }
    Ok(copy)
}

/// `getEffectiveSessionRevertMessageID(state, sessionID)` on a store's state, read through the context: the
/// transactions, then the sessions only when no active transaction answers. The values read, for the inlined code.
fn revert_reads(ctx: &mut Ctx<'_>, state: &Value, session: &Value, view: &mut Vec<(&'static str, Value)>) -> Js<()> {
    let transactions = read(ctx, state, "revert_transaction")?;
    view.push(("revert_transaction", transactions.clone()));
    let transaction = get_value_key_opt(&transactions, session)?;
    let active = truthy(&transaction) && !get(&transaction, "status", "transaction.status")?.is_str("failed");
    if !active {
        view.push(("session", read(ctx, state, "session")?));
    }
    Ok(())
}

/// `getSessionMaterializationStatus(state, sessionID)` on a store's state: its reads in the TypeScript's order (the
/// messages, the revert marker's, the own-key check, then the parts of each visible assistant message), then the
/// inlined code on what was read.
fn materialization_status(ctx: &mut Ctx<'_>, state: &Value, session: &Value) -> Js {
    let mut view: Vec<(&'static str, Value)> = Vec::new();
    let messages = read(ctx, state, "message")?;
    revert_reads(ctx, state, session, &mut view)?;
    let holder = read(ctx, state, "message")?;
    let _ = messages;
    view.push(("message", holder.clone()));
    let plain = record(&view);
    let raw = or_empty(index(&holder, session, "state.message[sessionID]")?);
    let revert = super::revert_transactions::get_effective_session_revert_message_id(&plain, session, &Value::Undefined)?;
    let visible = super::revert_transactions::filter_messages_for_revert(&raw, &revert)?;
    let own = holder
        .as_object()
        .is_some_and(|object| object.borrow().props.has(&to_property_key(session).unwrap_or_else(|_| s(""))));
    let mut part = Value::Object(Obj::object());
    if own {
        for message in iterate(&visible, "messages")? {
            if get(&message, "role", "message.role")?.is_str("assistant") {
                part = read(ctx, state, "part")?;
            }
        }
    }
    if let Value::Object(object) = &plain {
        crate::js::set(object, s("part"), part);
    }
    super::materialization::get_session_materialization_status(&plain, session)
}

/// `materializeSessionSnapshots(state, sessionID, records, { skipPartTypes: SKIP_PARTS, mode })` on a store's state:
/// its reads in the TypeScript's order (the revert marker's, the messages, the sessions as the session diff summary
/// needs them, the parts, then the result's own reads), the inlined code on what was read.
fn materialize(ctx: &mut Ctx<'_>, state: &Value, session: &Value, records: &Value, mode: &str) -> Js {
    let mut view: Vec<(&'static str, Value)> = Vec::new();
    revert_reads(ctx, state, session, &mut view)?;
    view.push(("message", read(ctx, state, "message")?));
    // `let nextSessions = state.session`, `if (state.session)`, `state.session.findIndex(...)`, `state.session[index]`.
    let _ = read(ctx, state, "session")?;
    let sessions = read(ctx, state, "session")?;
    let mut found = false;
    if truthy(&sessions) {
        let listed = read(ctx, state, "session")?;
        for candidate in iterate(&listed, "state.session.findIndex")? {
            if strict_equals(&get(&candidate, "id", "session.id")?, session) {
                found = true;
                break;
            }
        }
        if found {
            let _ = read(ctx, state, "session")?;
        }
    }
    view.retain(|(key, _)| *key != "session");
    view.push(("session", sessions));
    let skip = new_set();
    for kind in SKIP_PARTS {
        set_add(&skip, text(kind), "SKIP_PARTS")?;
    }
    let options = record(&[("skipPartTypes", skip), ("mode", text(mode))]);
    // The session diff summary depends on the messages and the sessions only: the result with no parts yet says
    // whether the sessions are copied (`[...state.session]`, a read before the parts').
    let mut early = view.clone();
    early.push(("part", Value::Object(Obj::object())));
    let first = super::materialization::materialize_session_snapshots(&record(&early), session, records, &options)?;
    let sessions_changed = truthy(&get(&first, "sessionsChanged", "sessionsChanged")?);
    if sessions_changed {
        let _ = read(ctx, state, "session")?;
    }
    view.push(("part", read(ctx, state, "part")?));
    let result = super::materialization::materialize_session_snapshots(&record(&view), session, records, &options)?;
    if !truthy(&get(&result, "sessionsChanged", "sessionsChanged")?) {
        let _ = read(ctx, state, "session")?;
    }
    let _ = read(ctx, state, "message")?;
    if !truthy(&get(&result, "partsChanged", "partsChanged")?) {
        let _ = read(ctx, state, "part")?;
    }
    Ok(result)
}

/// `isRecordedPlanMode` of `restorePlanSelection`: `getSessionUIStoreIfInitialized()?.getState()
/// .isUserMessagePlanMode(messageID) ?? false`.
fn recorded_plan_mode(ctx: &mut Ctx<'_>, message_id: &Value) -> Js {
    let store = ctx.port("getSessionUIStoreIfInitialized", &[])?;
    if store.is_nullish() {
        return Ok(Value::Bool(false));
    }
    let state = state_of(ctx, &store)?;
    let answer = call_member(ctx, &state, "isUserMessagePlanMode", std::slice::from_ref(message_id))?;
    Ok(if answer.is_nullish() { Value::Bool(false) } else { answer })
}

/// A fresh `createSessionPlanSelectionSelector(sessionID, isRecordedPlanMode)` called once on a store's state (each read
/// of the state an effect): `{ messageID, enabled }` or `null`.
fn plan_selection(ctx: &mut Ctx<'_>, state: &Value, session: &Value) -> Js {
    let records = read(ctx, state, "message")?;
    let messages = index(&records, session, "state.message[sessionID]")?;
    // The fresh memo: no messages seen, no recorded flag, no parts observed, no selection.
    if matches!(messages, Value::Undefined) {
        return Ok(Value::Null);
    }
    let length = get_opt(&messages, "length");
    let length = if length.is_nullish() { 0.0 } else { to_number(&length) };
    let mut at = length - 1.0;
    while at >= 0.0 {
        let message = index(&messages, &Value::Number(at), "messages[index]")?;
        at -= 1.0;
        if !get(&message, "role", "message.role")?.is_str("user") {
            continue;
        }
        let id = get(&message, "id", "message.id")?;
        let parts = index(&read(ctx, state, "part")?, &id, "state.part[message.id]")?;
        if !truthy(&parts) {
            break;
        }
        if super::actionable_plan::is_plan_selection_maintenance_message(&parts)? && !plant::on("sml-maintenance-selects") {
            continue;
        }
        let recorded = recorded_plan_mode(ctx, &id)?;
        let enabled = super::actionable_plan::is_plan_mode_user_message(&message, &parts, &recorded)?;
        return Ok(record(&[("messageID", id), ("enabled", Value::Bool(enabled))]));
    }
    Ok(Value::Null)
}

/// What the retry and its continuations share.
struct Retry {
    make: Rc<dyn Fn(&mut Ctx<'_>) -> Js>,
    task: Obj,
    last_error: RefCell<Value>,
}

/// `retry(fn)` (`sync/retry.ts`) with its defaults; `make` is `fn()`.
fn retry(ctx: &mut Ctx<'_>, make: Rc<dyn Fn(&mut Ctx<'_>) -> Js>) -> Js<Obj> {
    promise::async_call(ctx, move |ctx, task| {
        let state = Rc::new(Retry {
            make,
            task: task.clone(),
            last_error: RefCell::new(Value::Undefined),
        });
        attempt(ctx, &state, 0)
    })
}

/// One turn of `for (let attempt = 0; attempt < attempts; attempt++) { try { return await fn() } catch ... }`.
fn attempt(ctx: &mut Ctx<'_>, state: &Rc<Retry>, at: u32) -> Js<Flow> {
    if at >= ATTEMPTS {
        return Err(state.last_error.borrow().clone());
    }
    let value = match (state.make)(ctx) {
        Ok(value) => value,
        Err(error) => return caught(ctx, state, at, error),
    };
    let (resumed, task) = (state.clone(), state.task.clone());
    promise::await_value(ctx, &task, value, move |ctx: &mut Ctx<'_>, outcome: Outcome| match outcome {
        Ok(value) => Ok(Flow::Return(value)),
        Err(error) => caught(ctx, &resumed, at, error),
    })
}

/// `retry`'s `catch (error)`: the last attempt or an error `isTransientError` refuses is thrown; else a backoff sleep
/// and the next attempt.
fn caught(ctx: &mut Ctx<'_>, state: &Rc<Retry>, at: u32, error: Value) -> Js<Flow> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    *state.last_error.borrow_mut() = error.clone();
    let transient = super::directory_bootstrap_request::is_transient_error(&error)?;
    if at == ATTEMPTS - 1 || !transient || plant::on("sml-retry-never") {
        return Err(error);
    }
    let wait = (DELAY_MS * FACTOR.powi(at as i32)).min(MAX_DELAY_MS);
    let sleep = promise::construct(ctx, move |ctx, resolve_fn, _| {
        ctx.set_timer(&resolve_fn, &[], &Value::Number(wait), false)?;
        Ok(())
    })?;
    let (resumed, task) = (state.clone(), state.task.clone());
    promise::await_value(ctx, &task, Value::Object(sleep), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        outcome?;
        attempt(ctx, &resumed, at + 1)
    })
}

/// `unwrapSdkResult(result, name)` on an SDK answer (a port object: each member read an effect): `error`, then on an
/// error `error` again and `response?.status`, else `data` (twice when present), and the inlined code on what was read.
fn unwrap_answer(ctx: &mut Ctx<'_>, result: &Value, name: &str) -> Js {
    let error = read(ctx, result, "error")?;
    if truthy(&error) {
        let raw = read(ctx, result, "error")?;
        if is_port(&raw) {
            return Err(ctx.refuse(format!("{name}'s error is a port object, whose message this port does not read")));
        }
        let response = read(ctx, result, "response")?;
        let status = if response.is_nullish() {
            Value::Undefined
        } else {
            read(ctx, &response, "status")?
        };
        let plain = record(&[("error", raw), ("response", record(&[("status", status)]))]);
        return super::message_fetch::unwrap_sdk_result_named(&plain, &text(name));
    }
    let data = read(ctx, result, "data")?;
    if matches!(data, Value::Undefined) {
        return super::message_fetch::unwrap_sdk_result_named(&record(&[("data", Value::Undefined)]), &text(name));
    }
    let data = read(ctx, result, "data")?;
    if is_port(&data) {
        return Err(ctx.refuse(format!("{name}'s data is a port object, which this port does not walk")));
    }
    Ok(data)
}

// ------------------------------------------------------------------ the class

/// `normalizeDirectory(directory)`: trimmed, backslashes made slashes, trailing slashes dropped; `/` when empty.
fn normalize_directory(directory: &Value) -> Js {
    let Value::String(raw) = directory else {
        return Err(crate::js::error("TypeError", "client-engine: directory.trim is not a function"));
    };
    let trimmed = crate::js::string::trim(raw);
    let mut out: Vec<u16> = trimmed
        .iter()
        .map(|unit| if *unit == u16::from(b'\\') { u16::from(b'/') } else { *unit })
        .collect();
    while out.last() == Some(&u16::from(b'/')) && !plant::on("sml-trailing-slash-kept") {
        out.pop();
    }
    if out.is_empty() {
        return Ok(text("/"));
    }
    Ok(Value::String(out.into()))
}

/// `normalizeTarget(target)`: `{ directory, sessionID }`, or `None` (`null`).
fn normalize_target(target: &Value) -> Js<Option<Value>> {
    let directory = normalize_directory(&get(target, "directory", "target.directory")?)?;
    let session = get(target, "sessionID", "target.sessionID")?;
    if !truthy(&directory) || !truthy(&session) {
        return Ok(None);
    }
    Ok(Some(record(&[("directory", directory), ("sessionID", session)])))
}

fn directory_of(target: &Value) -> Value {
    get_opt(target, "directory")
}

fn session_of(target: &Value) -> Value {
    get_opt(target, "sessionID")
}

/// `keyFor(target)`: `${target.directory}\n${target.sessionID}`.
fn key_for(target: &Value) -> Js {
    let directory = to_string(&directory_of(target))?;
    let session = to_string(&session_of(target))?;
    Ok(concat(&[&directory, &s("\n"), &session]))
}

/// `${directory}\n`.
fn prefix_of(directory: &Value) -> Js<Vec<u16>> {
    Ok([&to_string(directory)?[..], &s("\n")[..]].concat())
}

/// `targetFromKey(key)`.
fn target_from_key(key: &Value) -> Js {
    let text = to_string(key)?;
    let separator = text.iter().rposition(|unit| *unit == u16::from(b'\n'));
    let (directory, session) = match separator {
        Some(at) => (text[..at].to_vec(), text[at + 1..].to_vec()),
        // `lastIndexOf` -1: `slice(0, -1)` and `slice(0)`.
        None => (text[..text.len().saturating_sub(1)].to_vec(), text.to_vec()),
    };
    Ok(record(&[
        ("directory", Value::String(directory.into())),
        ("sessionID", Value::String(session.into())),
    ]))
}

/// `new SessionMessageLoader(childStores)`: the fields in the order the class makes them.
fn construct(args: &[Value]) -> Value {
    let loader = Obj::new(Kind::Object(Proto::Class(Some(s("SessionMessageLoader")))), Props::default());
    let this = Value::Object(loader);
    for (key, value) in [
        ("childStores", arg(args, 0)),
        ("entries", new_map()),
        ("prefetched", new_map()),
        ("toolOutputLoads", new_map()),
        ("activeKey", Value::Null),
        ("selectionRevision", Value::Number(0.0)),
        ("activePrefetchDirectory", Value::Null),
        ("disposed", Value::Bool(false)),
    ] {
        set_field(&this, key, value);
    }
    this
}

/// `getEntry(target)`: the entry, made with the prefetched coverage when there is none.
fn get_entry(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js {
    let key = key_for(target)?;
    let entries = field(this, "entries");
    let existing = map_get_opt(&entries, &key, "this.entries")?;
    if truthy(&existing) {
        return Ok(existing);
    }
    let prefetched = ctx.port("getSessionPrefetch", &[directory_of(target), session_of(target)])?;
    let snapshot = default_state(ctx)?;
    if truthy(&prefetched) {
        for (to, from) in [("limit", "limit"), ("cursor", "cursor"), ("complete", "complete"), ("updatedAt", "at")] {
            let value = read(ctx, &prefetched, from)?;
            set_field(&snapshot, to, value);
        }
    }
    let entry = record(&[
        ("snapshot", snapshot.clone()),
        ("listeners", new_set()),
        ("inflight", Value::Null),
        ("queuedRefresh", Value::Null),
        ("optimistic", new_map()),
        ("planSelectionOwner", Value::Null),
    ]);
    map_set(&entries, key, entry.clone(), "this.entries")?;
    mirror_pagination(ctx, target, &snapshot)?;
    Ok(entry)
}

/// `patchEntry(target, entry, patch)`: a new snapshot, mirrored, the listeners told.
fn patch_entry(ctx: &mut Ctx<'_>, target: &Value, entry: &Value, patch: &[(&str, Value)]) -> Js<()> {
    let snapshot = spread(&field(entry, "snapshot"));
    for (key, value) in patch {
        crate::js::set(&snapshot, s(key), value.clone());
    }
    let snapshot = Value::Object(snapshot);
    set_field(entry, "snapshot", snapshot.clone());
    mirror_pagination(ctx, target, &snapshot)?;
    notify(ctx, entry)
}

/// `for (const listener of entry.listeners) listener()`.
fn notify(ctx: &mut Ctx<'_>, entry: &Value) -> Js<()> {
    for listener in iterate(&field(entry, "listeners"), "entry.listeners")? {
        ctx.call(&listener, &[], "listener")?;
    }
    Ok(())
}

/// `bumpGeneration(target, entry)`.
fn bump_generation(ctx: &mut Ctx<'_>, target: &Value, entry: &Value) -> Js<()> {
    let generation = to_number(&snap(entry, "generation")) + if plant::on("sml-generation-not-bumped") { 0.0 } else { 1.0 };
    patch_entry(ctx, target, entry, &[("generation", Value::Number(generation))])
}

/// `mirrorPagination(target, state)`.
fn mirror_pagination(ctx: &mut Ctx<'_>, target: &Value, state: &Value) -> Js<()> {
    let mirrored = record(&[
        ("limit", get_opt(state, "limit")),
        ("cursor", get_opt(state, "cursor")),
        ("complete", get_opt(state, "complete")),
        ("loading", Value::Bool(get_opt(state, "status").is_str("loading"))),
        ("initialized", get_opt(state, "resolved")),
    ]);
    ctx.port("setSessionMessagePagination", &[directory_of(target), session_of(target), mirrored])?;
    Ok(())
}

/// `persistCoverage(target, state)`.
fn persist_coverage(ctx: &mut Ctx<'_>, target: &Value, entry: &Value) -> Js<()> {
    if plant::on("sml-coverage-not-persisted") {
        return Ok(());
    }
    let state = field(entry, "snapshot");
    let coverage = record(&[
        ("directory", directory_of(target)),
        ("sessionID", session_of(target)),
        ("limit", get_opt(&state, "limit")),
        ("cursor", get_opt(&state, "cursor")),
        ("complete", get_opt(&state, "complete")),
        ("at", get_opt(&state, "updatedAt")),
    ]);
    ctx.port("setSessionPrefetch", &[coverage])?;
    Ok(())
}

/// The body a load runs (`run(isCurrent)`): its promise.
type Run = Box<dyn FnOnce(&mut Ctx<'_>, Current) -> Js<Obj>>;

/// `startLoad(target, entry, store, kind, run)`: the load's promise, held in `entry.inflight`.
fn start_load(ctx: &mut Ctx<'_>, this: &Value, target: &Value, entry: &Value, store: &Value, kind: &str, run: Run) -> Js {
    let generation = snap(entry, "generation");
    let operation = if kind == "prefetch" {
        "prefetch".to_owned()
    } else {
        format!("messages.{kind}")
    };
    let event = record(&[("operation", text(&operation)), ("caller", text(kind))]);
    let finish = ctx.port("startSessionLoadPerformanceEvent", &[event])?;
    let is_current: Current = {
        let (this, entry, store, directory) = (this.clone(), entry.clone(), store.clone(), directory_of(target));
        Rc::new(move |ctx: &mut Ctx<'_>| {
            if disposed(&this) || !strict_equals(&snap(&entry, "generation"), &generation) {
                return Ok(false);
            }
            if plant::on("sml-current-ignores-store") {
                return Ok(true);
            }
            Ok(strict_equals(&get_child(ctx, &this, &directory)?, &store))
        })
    };
    patch_entry(
        ctx,
        target,
        entry,
        &[("status", text("loading")), ("loadingKind", text(kind)), ("error", Value::Null)],
    )?;
    let started = promise::promise_resolve(ctx, Value::Undefined)?;
    let ran = {
        let is_current = is_current.clone();
        promise::then(
            ctx.jobs(),
            &started,
            Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| Ok(Value::Object(run(ctx, is_current)?)))),
            None,
        )
    };
    let finished = {
        let (is_current, finish) = (is_current.clone(), finish.clone());
        promise::then(
            ctx.jobs(),
            &ran,
            Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| {
                let how = if is_current(ctx)? { "complete" } else { "stale" };
                ctx.call(&finish, &[text(how)], "finish")
            })),
            None,
        )
    };
    let failed = {
        let (target, entry) = (target.clone(), entry.clone());
        promise::catch(
            ctx.jobs(),
            &finished,
            Box::new(move |ctx: &mut Ctx<'_>, error: Value| {
                if !is_current(ctx)? {
                    ctx.call(&finish, &[text("stale")], "finish")?;
                    return Ok(Value::Undefined);
                }
                ctx.call(&finish, &[text("error")], "finish")?;
                let error = if is_error(&error) {
                    error
                } else {
                    let message = to_string(&error)?;
                    product_error(&String::from_utf16_lossy(&message))
                };
                let status = if plant::on("sml-error-status-ready") { "ready" } else { "error" };
                patch_entry(
                    ctx,
                    &target,
                    &entry,
                    &[("status", text(status)), ("loadingKind", Value::Null), ("error", error)],
                )?;
                Ok(Value::Undefined)
            }),
        )
    };
    let held = Rc::new(RefCell::new(Value::Undefined));
    let cleanup = {
        let (entry, held) = (entry.clone(), held.clone());
        Rc::new(move |_: &mut Ctx<'_>| {
            if strict_equals(&field(&entry, "inflight"), &held.borrow()) && !plant::on("sml-inflight-kept") {
                set_field(&entry, "inflight", Value::Null);
            }
            Ok(Value::Undefined)
        })
    };
    let promise = promise::finally_by_engine(ctx.jobs(), &failed, cleanup, "session-message-loader.startLoad");
    *held.borrow_mut() = Value::Object(promise.clone());
    set_field(entry, "inflight", Value::Object(promise.clone()));
    Ok(Value::Object(promise))
}

/// `ensure(target, options?)`.
fn ensure(ctx: &mut Ctx<'_>, this: &Value, target: &Value, options: &Value) -> Js {
    let Some(normalized) = normalize_target(target)? else {
        return resolved(ctx);
    };
    if disposed(this) {
        return resolved(ctx);
    }
    let option = |key: &str| -> Js { if options.is_nullish() { Ok(Value::Undefined) } else { get(options, key, key) } };
    let entry = get_entry(ctx, this, &normalized)?;
    let reason = option("reason")?;
    let selected = reason.is_str("selected");
    if selected {
        let key = key_for(&normalized)?;
        if !strict_equals(&field(this, "activeKey"), &key) {
            let revision = to_number(&field(this, "selectionRevision")) + 1.0;
            set_field(this, "selectionRevision", Value::Number(revision));
        }
        set_field(this, "activeKey", key.clone());
        map_delete(&field(this, "prefetched"), &key, "this.prefetched")?;
    }
    let directory = directory_of(&normalized);
    let store = ensure_child(ctx, this, &directory)?;
    let state = state_of(ctx, &store)?;
    let materialization = materialization_status(ctx, &state, &session_of(&normalized))?;
    let force = truthy(&option("force")?);
    let finish_selected = |ctx: &mut Ctx<'_>, loading: Value| -> Js {
        if selected {
            ensure_plan_selection(ctx, this, &normalized, &entry, &store, loading)
        } else {
            Ok(loading)
        }
    };
    if !force && truthy(&get_opt(&materialization, "renderable")) && truthy(&snap(&entry, "resolved")) {
        let updated = snap(&entry, "updatedAt");
        let stale = matches!(updated, Value::Undefined) || {
            let now = to_number(&ctx.date_now()?);
            now - to_number(&updated) >= FRESHNESS_TTL_MS
        };
        if selected && stale && !truthy(&field(&entry, "inflight")) {
            refresh_tail(ctx, this, &normalized)?;
        }
        let inflight = field(&entry, "inflight");
        let loading = if inflight.is_nullish() { resolved(ctx)? } else { inflight };
        return finish_selected(ctx, loading);
    }
    let inflight = field(&entry, "inflight");
    if truthy(&inflight) {
        if !reason.is_str("reactive") && snap(&entry, "loadingKind").is_str("prefetch") && !plant::on("sml-prefetch-not-promoted") {
            patch_entry(ctx, &normalized, &entry, &[("loadingKind", text("initial"))])?;
        }
        return finish_selected(ctx, inflight);
    }
    if force {
        bump_generation(ctx, &normalized, &entry)?;
    }
    let run = initial_run(&normalized, &entry, &store);
    let started = start_load(ctx, this, &normalized, &entry, &store, "initial", run)?;
    finish_selected(ctx, started)
}

/// `async (isCurrent) => { await this.loadInitial(target, entry, store, isCurrent) }`.
fn initial_run(target: &Value, entry: &Value, store: &Value) -> Run {
    let (target, entry, store) = (target.clone(), entry.clone(), store.clone());
    Box::new(move |ctx: &mut Ctx<'_>, is_current: Current| {
        promise::async_call(ctx, move |ctx, task| {
            let loaded = load_initial(ctx, &target, &entry, &store, is_current)?;
            promise::await_value(ctx, task, Value::Object(loaded), |_, outcome| {
                outcome?;
                Ok(Flow::Return(Value::Undefined))
            })
        })
    })
}

/// `prefetch(target)`.
fn prefetch(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js {
    let Some(normalized) = normalize_target(target)? else {
        return resolved(ctx);
    };
    if disposed(this) || !strict_equals(&directory_of(&normalized), &field(this, "activePrefetchDirectory")) || !fast_load_enabled(ctx)? {
        return resolved(ctx);
    }
    let entry = get_entry(ctx, this, &normalized)?;
    let store = ensure_child(ctx, this, &directory_of(&normalized))?;
    let state = state_of(ctx, &store)?;
    if truthy(&get_opt(&materialization_status(ctx, &state, &session_of(&normalized))?, "renderable")) {
        return resolved(ctx);
    }
    let inflight = field(&entry, "inflight");
    if truthy(&inflight) {
        return Ok(inflight);
    }
    let run = initial_run(&normalized, &entry, &store);
    let started = start_load(ctx, this, &normalized, &entry, &store, "prefetch", run)?;
    let Some(started) = promise::as_promise(&started) else {
        return Err(ctx.refuse("startLoad gave no promise".into()));
    };
    let (this, normalized) = (this.clone(), normalized.clone());
    let retained = promise::then(
        ctx.jobs(),
        &started,
        Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| {
            retain_prefetched(ctx, &this, &normalized)?;
            Ok(Value::Undefined)
        })),
        None,
    );
    Ok(Value::Object(retained))
}

/// `promise.then(() => this.<method>(target))` for a method that answers a promise.
fn then_again(ctx: &mut Ctx<'_>, pending: &Value, again: impl FnOnce(&mut Ctx<'_>) -> Js + 'static) -> Js {
    let Some(pending) = promise::as_promise(pending) else {
        return Err(ctx.refuse("a pending load that is no promise".into()));
    };
    let next = promise::then(ctx.jobs(), &pending, Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| again(ctx))), None);
    Ok(Value::Object(next))
}

/// `loadOlder(target)`.
fn load_older(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js {
    let Some(normalized) = normalize_target(target)? else {
        return resolved(ctx);
    };
    if disposed(this) {
        return resolved(ctx);
    }
    let entry = get_entry(ctx, this, &normalized)?;
    let owner = field(&entry, "planSelectionOwner");
    if truthy(&owner) {
        let (this, again) = (this.clone(), normalized.clone());
        return then_again(ctx, &get_opt(&owner, "promise"), move |ctx| load_older(ctx, &this, &again));
    }
    let inflight = field(&entry, "inflight");
    if truthy(&inflight) {
        let (this, again) = (this.clone(), normalized.clone());
        return then_again(ctx, &inflight, move |ctx| load_older(ctx, &this, &again));
    }
    if truthy(&snap(&entry, "complete")) {
        return resolved(ctx);
    }
    let anchor = snap(&entry, "tailAnchorMessageID");
    let cursor = snap(&entry, "cursor");
    if !truthy(&cursor) && truthy(&anchor) {
        return load_below_tail_anchor(ctx, this, &normalized, &entry, &anchor);
    }
    if !truthy(&cursor) {
        return resolved(ctx);
    }
    let store = ensure_child(ctx, this, &directory_of(&normalized))?;
    let cursor = snap(&entry, "cursor");
    let run: Run = {
        let (target, entry, store) = (normalized.clone(), entry.clone(), store.clone());
        Box::new(move |ctx: &mut Ctx<'_>, is_current: Current| {
            promise::async_call(ctx, move |ctx, task| {
                let page = fetch_page(ctx, &target, DEFAULT_MESSAGE_LIMIT, &cursor, "older")?;
                promise::await_value(ctx, task, Value::Object(page), move |ctx, outcome| {
                    let page = outcome?;
                    if !is_current(ctx)? {
                        return Ok(Flow::Return(Value::Undefined));
                    }
                    let Some(committed) = commit_page(ctx, &target, &entry, &store, &page, "prepend", &is_current)? else {
                        return Ok(Flow::Return(Value::Undefined));
                    };
                    let limit = math_max(to_number(&snap(&entry, "limit")), length_of(&committed)?);
                    let updated = ctx.date_now()?;
                    patch_entry(
                        ctx,
                        &target,
                        &entry,
                        &[
                            ("status", text("ready")),
                            ("loadingKind", Value::Null),
                            ("error", Value::Null),
                            ("resolved", Value::Bool(true)),
                            ("limit", Value::Number(limit)),
                            ("cursor", get_opt(&page, "cursor")),
                            ("complete", get_opt(&page, "complete")),
                            ("updatedAt", updated),
                        ],
                    )?;
                    persist_coverage(ctx, &target, &entry)?;
                    Ok(Flow::Return(Value::Undefined))
                })
            })
        })
    };
    start_load(ctx, this, &normalized, &entry, &store, "older", run)
}

/// `trimToTail(target, anchorMessageID)`.
fn trim_to_tail(ctx: &mut Ctx<'_>, this: &Value, target: &Value, anchor: &Value) -> Js {
    let normalized = normalize_target(target)?;
    let Some(normalized) = normalized.filter(|_| !disposed(this) && truthy(anchor)) else {
        return Ok(Value::Bool(false));
    };
    let entry = map_get_opt(&field(this, "entries"), &key_for(&normalized)?, "this.entries")?;
    if !truthy(&entry)
        || !truthy(&snap(&entry, "resolved"))
        || !snap(&entry, "status").is_str("ready")
        || truthy(&field(&entry, "inflight"))
        || truthy(&field(&entry, "queuedRefresh"))
        || truthy(&field(&entry, "planSelectionOwner"))
        || map_size(&field(&entry, "optimistic"), "entry.optimistic")? > 0
    {
        return Ok(Value::Bool(false));
    }
    patch_entry(
        ctx,
        &normalized,
        &entry,
        &[
            ("cursor", Value::Undefined),
            ("complete", Value::Bool(false)),
            ("tailAnchorMessageID", anchor.clone()),
        ],
    )?;
    persist_coverage(ctx, &normalized, &entry)?;
    Ok(Value::Bool(true))
}

/// `refreshTail(target)`.
fn refresh_tail(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js {
    let Some(normalized) = normalize_target(target)? else {
        return resolved(ctx);
    };
    if disposed(this) {
        return resolved(ctx);
    }
    let entry = get_entry(ctx, this, &normalized)?;
    let owner = field(&entry, "planSelectionOwner");
    let inflight = field(&entry, "inflight");
    if truthy(&inflight) || truthy(&owner) {
        let queued_now = field(&entry, "queuedRefresh");
        if truthy(&queued_now) {
            return Ok(queued_now);
        }
        let owned = if owner.is_nullish() { Value::Undefined } else { get_opt(&owner, "promise") };
        let current = if owned.is_nullish() { inflight } else { owned };
        let Some(current) = promise::as_promise(&current) else {
            return Err(ctx.refuse("a pending load that is no promise".into()));
        };
        let held = Rc::new(RefCell::new(Value::Undefined));
        let queued = {
            let (this, entry, normalized, held) = (this.clone(), entry.clone(), normalized.clone(), held.clone());
            promise::then(
                ctx.jobs(),
                &current,
                Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| {
                    if !strict_equals(&field(&entry, "queuedRefresh"), &held.borrow()) {
                        return Ok(Value::Undefined);
                    }
                    set_field(&entry, "queuedRefresh", Value::Null);
                    refresh_tail(ctx, &this, &normalized)
                })),
                None,
            )
        };
        *held.borrow_mut() = Value::Object(queued.clone());
        set_field(&entry, "queuedRefresh", Value::Object(queued.clone()));
        return Ok(Value::Object(queued));
    }
    let store = ensure_child(ctx, this, &directory_of(&normalized))?;
    let previous = if truthy(&snap(&entry, "resolved")) && !plant::on("sml-refresh-coverage-dropped") {
        Some((snap(&entry, "cursor"), snap(&entry, "complete"), snap(&entry, "limit")))
    } else {
        None
    };
    bump_generation(ctx, &normalized, &entry)?;
    let run: Run = {
        let (target, entry, store) = (normalized.clone(), entry.clone(), store.clone());
        Box::new(move |ctx: &mut Ctx<'_>, is_current: Current| {
            promise::async_call(ctx, move |ctx, task| {
                let page = fetch_page(ctx, &target, TAIL_REFRESH_LIMIT, &Value::Undefined, "refresh")?;
                promise::await_value(ctx, task, Value::Object(page), move |ctx, outcome| {
                    let page = outcome?;
                    if !is_current(ctx)? {
                        return Ok(Flow::Return(Value::Undefined));
                    }
                    let Some(committed) = commit_page(ctx, &target, &entry, &store, &page, "merge", &is_current)? else {
                        return Ok(Flow::Return(Value::Undefined));
                    };
                    // `previousCoverage?.x ?? page.x`.
                    let or = |kept: Option<Value>, fallback: Value| match kept {
                        Some(value) if !value.is_nullish() => value,
                        _ => fallback,
                    };
                    let limit = match &previous {
                        Some((_, _, limit)) if !limit.is_nullish() => limit.clone(),
                        _ => Value::Number(math_max(to_number(&snap(&entry, "limit")), length_of(&committed)?)),
                    };
                    let cursor = or(previous.as_ref().map(|kept| kept.0.clone()), get_opt(&page, "cursor"));
                    let complete = or(previous.as_ref().map(|kept| kept.1.clone()), get_opt(&page, "complete"));
                    let updated = ctx.date_now()?;
                    patch_entry(
                        ctx,
                        &target,
                        &entry,
                        &[
                            ("status", text("ready")),
                            ("loadingKind", Value::Null),
                            ("error", Value::Null),
                            ("resolved", Value::Bool(true)),
                            ("limit", limit),
                            ("cursor", cursor),
                            ("complete", complete),
                            ("updatedAt", updated),
                        ],
                    )?;
                    persist_coverage(ctx, &target, &entry)?;
                    Ok(Flow::Return(Value::Undefined))
                })
            })
        })
    };
    start_load(ctx, this, &normalized, &entry, &store, "refresh", run)
}

/// `getSnapshot(target)`.
fn get_snapshot(ctx: &mut Ctx<'_>, this: &Value, target: &Value, empty: &Value) -> Js {
    match normalize_target(target)? {
        Some(normalized) => Ok(field(&get_entry(ctx, this, &normalized)?, "snapshot")),
        None => Ok(empty.clone()),
    }
}

/// `assertPlanSelectionReady(target)`.
fn assert_plan_selection_ready(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js<()> {
    let Some(normalized) = normalize_target(target)? else {
        return Err(product_error(PLAN_SELECTION_PENDING_MESSAGE));
    };
    let selection = selections(ctx)?;
    if truthy(&call_member(ctx, &selection, "hasExplicitSessionPlanMode", &[session_of(&normalized)])?) {
        return Ok(());
    }
    let entry = get_entry(ctx, this, &normalized)?;
    if !snap(&entry, "planSelectionStatus").is_str("ready") {
        let error = snap(&entry, "planSelectionError");
        return Err(if error.is_nullish() {
            product_error(PLAN_SELECTION_PENDING_MESSAGE)
        } else {
            error
        });
    }
    let store = get_child(ctx, this, &directory_of(&normalized))?;
    if !truthy(&store) || !restore_plan_selection(ctx, &normalized, &entry, &store)? {
        return Err(product_error(PLAN_SELECTION_PENDING_MESSAGE));
    }
    Ok(())
}

/// `subscribe(target, listener)`: the unsubscribe function.
fn subscribe(this: &Value, ctx: &mut Ctx<'_>, target: &Value, listener: &Value) -> Js {
    let Some(normalized) = normalize_target(target)? else {
        return Ok(promise::closure("", Rc::new(|_: &mut Ctx<'_>, _: &[Value]| Ok(Value::Undefined))));
    };
    let entry = get_entry(ctx, this, &normalized)?;
    let listeners = field(&entry, "listeners");
    set_add(&listeners, listener.clone(), "entry.listeners")?;
    let listener = listener.clone();
    Ok(promise::closure(
        "",
        Rc::new(move |_: &mut Ctx<'_>, _: &[Value]| Ok(Value::Bool(set_delete(&listeners, &listener, "entry.listeners")?))),
    ))
}

/// `hasOptimistic(target)`.
fn has_optimistic(this: &Value, target: &Value) -> Js {
    let Some(normalized) = normalize_target(target)? else {
        return Ok(Value::Bool(false));
    };
    let entry = map_get_opt(&field(this, "entries"), &key_for(&normalized)?, "this.entries")?;
    if entry.is_nullish() {
        return Ok(Value::Bool(false));
    }
    Ok(Value::Bool(map_size(&field(&entry, "optimistic"), "entry.optimistic")? > 0))
}

/// `parts.filter((part) => Boolean(part?.id))`.
fn present_parts(parts: &Value) -> Js {
    let mut kept = Vec::new();
    for part in super::message_order::present_items(parts, "input.parts.filter")? {
        if truthy(&get_opt(&part, "id")) {
            kept.push(part);
        }
    }
    Ok(Value::Object(Obj::array(kept)))
}

/// `{ ...current, message, part, session_user_activity: current.session_user_activity }` and
/// `updateSessionUserActivityFromMessages(draft, sessionID)`: the draft and whether the activity changed.
fn activity_draft(ctx: &mut Ctx<'_>, current: &Value, message: &Value, part: &Value, session: &Value) -> Js<(Value, bool)> {
    let draft = spread_state(ctx, current)?;
    crate::js::set(&draft, s("message"), message.clone());
    crate::js::set(&draft, s("part"), part.clone());
    let activity = read(ctx, current, "session_user_activity")?;
    crate::js::set(&draft, s("session_user_activity"), activity);
    let draft = Value::Object(draft);
    let changed = super::reducer::update_activity_from_messages(&draft, session)?;
    Ok((draft, changed && !plant::on("sml-activity-dropped")))
}

/// `store.setState({ message, part, ...(activityChanged ? { session_user_activity } : {}) })`.
fn set_messages(ctx: &mut Ctx<'_>, store: &Value, message: Value, part: Value, draft: &Value, changed: bool) -> Js<()> {
    let mut patch = vec![("message", message), ("part", part)];
    if changed {
        patch.push(("session_user_activity", get_opt(draft, "session_user_activity")));
    }
    call_member(ctx, store, "setState", &[record(&patch)])?;
    Ok(())
}

/// `optimisticAdd(input)`.
fn optimistic_add(ctx: &mut Ctx<'_>, this: &Value, input: &Value) -> Js<()> {
    let Some(target) = normalize_target(input)? else {
        return Ok(());
    };
    let entry = get_entry(ctx, this, &target)?;
    let message = get(input, "message", "input.message")?;
    let id = get(&message, "id", "input.message.id")?;
    let item = record(&[("message", message.clone()), ("parts", present_parts(&get(input, "parts", "input.parts")?)?)]);
    map_set(&field(&entry, "optimistic"), id.clone(), item, "entry.optimistic")?;
    let session = session_of(&target);
    let store = ensure_child(ctx, this, &directory_of(&target))?;
    let current = state_of(ctx, &store)?;
    let held = or_empty(index(&read(ctx, &current, "message")?, &session, "current.message[target.sessionID]")?);
    let mut messages = iterate(&held, "[...messages]")?;
    let mut present = false;
    for candidate in &messages {
        if strict_equals(&get(candidate, "id", "message.id")?, &id) {
            present = true;
            break;
        }
    }
    if !present {
        let list = Value::Object(Obj::array(messages.clone()));
        let inserted = super::message_order::insert_message_chronologically(&list, &message)?;
        messages = inserted.elements().transpose()?.unwrap_or_default();
    }
    let records = spread(&read(ctx, &current, "message")?);
    crate::js::set(&records, to_property_key(&session)?, Value::Object(Obj::array(messages)));
    let parts = spread(&read(ctx, &current, "part")?);
    crate::js::set(&parts, to_property_key(&id)?, present_parts(&get(input, "parts", "input.parts")?)?);
    let (records, parts) = (Value::Object(records), Value::Object(parts));
    let (draft, changed) = activity_draft(ctx, &current, &records, &parts, &session)?;
    set_messages(ctx, &store, records, parts, &draft, changed)
}

/// `optimisticRemove(input)`.
fn optimistic_remove(ctx: &mut Ctx<'_>, this: &Value, input: &Value) -> Js<()> {
    let Some(target) = normalize_target(input)? else {
        return Ok(());
    };
    let message_id = get(input, "messageID", "input.messageID")?;
    let entry = get_entry(ctx, this, &target)?;
    if !plant::on("sml-optimistic-kept") {
        map_delete(&field(&entry, "optimistic"), &message_id, "entry.optimistic")?;
    }
    let session = session_of(&target);
    let store = ensure_child(ctx, this, &directory_of(&target))?;
    let current = state_of(ctx, &store)?;
    let held = or_empty(index(&read(ctx, &current, "message")?, &session, "current.message[target.sessionID]")?);
    let mut messages = Vec::new();
    for candidate in super::message_order::present_items(&held, "messages.filter")? {
        if !strict_equals(&get(&candidate, "id", "message.id")?, &message_id) {
            messages.push(candidate);
        }
    }
    let parts = spread(&read(ctx, &current, "part")?);
    crate::js::delete(&parts, &to_property_key(&message_id)?);
    let records = spread(&read(ctx, &current, "message")?);
    crate::js::set(&records, to_property_key(&session)?, Value::Object(Obj::array(messages)));
    let (records, parts) = (Value::Object(records), Value::Object(parts));
    let (draft, changed) = activity_draft(ctx, &current, &records, &parts, &session)?;
    set_messages(ctx, &store, records, parts, &draft, changed)
}

/// `findOmittedToolOutputOwner(messageID)`: the first directory whose store holds an omitted tool output for it.
fn find_omitted_tool_output_owner(ctx: &mut Ctx<'_>, this: &Value, message_id: &Value) -> Js<Option<(Value, Value)>> {
    let children = read(ctx, &field(this, "childStores"), "children")?;
    let Value::Object(map) = &children else {
        return Err(ctx.refuse("the child store manager's children, which are no Map".into()));
    };
    if !matches!(map.borrow().kind, Kind::Map(_)) {
        return Err(ctx.refuse("the child store manager's children, which are no Map".into()));
    }
    for (directory, store) in map_entries(&children, "this.childStores.children")? {
        let state = state_of(ctx, &store)?;
        let parts = index(&read(ctx, &state, "part")?, message_id, "store.getState().part[messageID]")?;
        if parts.is_nullish() {
            continue;
        }
        for part in iterate(&parts, "parts.some")? {
            if super::tool_output::is_tool_output_omitted(&part) {
                return Ok(Some((directory, store)));
            }
        }
    }
    Ok(None)
}

/// `loadToolOutput(input)`: the shared expand read of one message, held in `toolOutputLoads`.
fn load_tool_output(ctx: &mut Ctx<'_>, this: &Value, input: &Value) -> Js {
    let message_id = get(input, "messageID", "input.messageID")?;
    let owner = find_omitted_tool_output_owner(ctx, this, &message_id)?;
    let Some((directory, store)) = owner.filter(|_| !disposed(this)) else {
        return resolved(ctx);
    };
    let key = concat(&[&to_string(&directory)?, &s("\n"), &to_string(&message_id)?]);
    let loads = field(this, "toolOutputLoads");
    let pending = map_get_opt(&loads, &key, "this.toolOutputLoads")?;
    if truthy(&pending) && !plant::on("sml-tool-output-not-shared") {
        return Ok(pending);
    }
    let session = get(input, "sessionID", "input.sessionID")?;
    let load = {
        let this = this.clone();
        promise::async_call(ctx, move |ctx, task| {
            let client = ctx.port_object("opencodeClient")?;
            let sdk = call_member(ctx, &client, "getScopedSdkClient", std::slice::from_ref(&directory))?;
            let make: Rc<dyn Fn(&mut Ctx<'_>) -> Js> = {
                let (sdk, session, message_id) = (sdk.clone(), session.clone(), message_id.clone());
                Rc::new(move |ctx: &mut Ctx<'_>| {
                    let (sdk, session, message_id) = (sdk.clone(), session.clone(), message_id.clone());
                    let read_one = promise::async_call(ctx, move |ctx, task| {
                        let api = read(ctx, &sdk, "session")?;
                        let request = record(&[("sessionID", session), ("messageID", message_id)]);
                        let answer = call_member(ctx, &api, "message", &[request])?;
                        promise::await_value(ctx, task, answer, |ctx, outcome| {
                            let result = outcome?;
                            unwrap_answer(ctx, &result, "session.message").map(Flow::Return)
                        })
                    })?;
                    Ok(Value::Object(read_one))
                })
            };
            let retried = retry(ctx, make)?;
            promise::await_value(ctx, task, Value::Object(retried), move |ctx, outcome| {
                let loaded = outcome?;
                if disposed(&this) {
                    return Ok(Flow::Return(Value::Undefined));
                }
                let current = state_of(ctx, &store)?;
                let parts = index(&read(ctx, &current, "part")?, &message_id, "current.part[input.messageID]")?;
                if !truthy(&parts) {
                    return Ok(Flow::Return(Value::Undefined));
                }
                let full = or_empty(get(&loaded, "parts", "record.parts")?);
                let merged = super::tool_output::merge_loaded_tool_output(&parts, &full)?;
                if !strict_equals(&merged, &parts) {
                    let next = spread(&read(ctx, &current, "part")?);
                    crate::js::set(&next, to_property_key(&message_id)?, merged);
                    call_member(ctx, &store, "setState", &[record(&[("part", Value::Object(next))])])?;
                }
                Ok(Flow::Return(Value::Undefined))
            })
        })?
    };
    let cleanup = {
        let (loads, key) = (loads.clone(), key.clone());
        Rc::new(move |_: &mut Ctx<'_>| {
            map_delete(&loads, &key, "this.toolOutputLoads")?;
            Ok(Value::Undefined)
        })
    };
    let load = promise::finally_by_engine(ctx.jobs(), &load, cleanup, "session-message-loader.loadToolOutput");
    map_set(&loads, key, Value::Object(load.clone()), "this.toolOutputLoads")?;
    Ok(Value::Object(load))
}

/// `invalidateSession(target)`.
fn invalidate_session(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js<()> {
    let Some(normalized) = normalize_target(target)? else {
        return Ok(());
    };
    let key = key_for(&normalized)?;
    map_delete(&field(this, "prefetched"), &key, "this.prefetched")?;
    let entries = field(this, "entries");
    let entry = map_get_opt(&entries, &key, "this.entries")?;
    if truthy(&entry) {
        bump_generation(ctx, &normalized, &entry)?;
        drop_entry(&entry)?;
        if !plant::on("sml-invalidated-entry-kept") {
            map_delete(&entries, &key, "this.entries")?;
        }
        notify(ctx, &entry)?;
    }
    let sessions = Value::Object(Obj::array(vec![session_of(&normalized)]));
    ctx.port("clearSessionPrefetch", &[directory_of(&normalized), sessions])?;
    let sessions = Value::Object(Obj::array(vec![session_of(&normalized)]));
    ctx.port("clearSessionMessagePagination", &[directory_of(&normalized), sessions])?;
    Ok(())
}

/// `entry.inflight = null; entry.queuedRefresh = null; entry.optimistic.clear()`.
fn drop_entry(entry: &Value) -> Js<()> {
    set_field(entry, "inflight", Value::Null);
    set_field(entry, "queuedRefresh", Value::Null);
    let optimistic = field(entry, "optimistic");
    for (key, _) in map_entries(&optimistic, "entry.optimistic")? {
        map_delete(&optimistic, &key, "entry.optimistic")?;
    }
    Ok(())
}

/// `invalidateDirectory(directory)`.
fn invalidate_directory(ctx: &mut Ctx<'_>, this: &Value, directory: &Value) -> Js<()> {
    let prefix = prefix_of(&normalize_directory(directory)?)?;
    let starts = |key: &Value| matches!(key, Value::String(text) if text.starts_with(&prefix));
    let prefetched = field(this, "prefetched");
    for (key, _) in map_entries(&prefetched, "this.prefetched")? {
        if starts(&key) {
            map_delete(&prefetched, &key, "this.prefetched")?;
        }
    }
    let active = field(this, "activeKey");
    if !active.is_nullish() && starts(&active) {
        set_field(this, "activeKey", Value::Null);
    }
    let entries = field(this, "entries");
    for (key, entry) in map_entries(&entries, "this.entries")? {
        if !starts(&key) {
            continue;
        }
        drop_entry(&entry)?;
        map_delete(&entries, &key, "this.entries")?;
        notify(ctx, &entry)?;
    }
    Ok(())
}

/// `dispose()`.
fn dispose(ctx: &mut Ctx<'_>, this: &Value) -> Js<()> {
    set_field(this, "disposed", Value::Bool(true));
    let entries = field(this, "entries");
    for (_, entry) in map_entries(&entries, "this.entries")? {
        drop_entry(&entry)?;
        notify(ctx, &entry)?;
    }
    for name in ["entries", "prefetched"] {
        let map = field(this, name);
        for (key, _) in map_entries(&map, name)? {
            map_delete(&map, &key, name)?;
        }
    }
    set_field(this, "activeKey", Value::Null);
    set_field(this, "activePrefetchDirectory", Value::Null);
    Ok(())
}

/// `setActivePrefetchDirectory(directory)`.
fn set_active_prefetch_directory(ctx: &mut Ctx<'_>, this: &Value, directory: &Value) -> Js<()> {
    let normalized = normalize_directory(directory)?;
    if strict_equals(&normalized, &field(this, "activePrefetchDirectory")) {
        return Ok(());
    }
    set_field(this, "activePrefetchDirectory", normalized.clone());
    let prefix = prefix_of(&normalized)?;
    for (key, entry) in map_entries(&field(this, "entries"), "this.entries")? {
        let inside = matches!(&key, Value::String(text) if text.starts_with(&prefix));
        if !snap(&entry, "loadingKind").is_str("prefetch") || inside {
            continue;
        }
        let target = target_from_key(&key)?;
        bump_generation(ctx, &target, &entry)?;
        set_field(&entry, "inflight", Value::Null);
        let target = target_from_key(&key)?;
        patch_entry(
            ctx,
            &target,
            &entry,
            &[("status", text("idle")), ("loadingKind", Value::Null), ("error", Value::Null)],
        )?;
    }
    Ok(())
}

/// `restorePlanSelection(target, entry, store)`.
fn restore_plan_selection(ctx: &mut Ctx<'_>, target: &Value, entry: &Value, store: &Value) -> Js<bool> {
    let session = session_of(target);
    let selection = selections(ctx)?;
    if truthy(&call_member(ctx, &selection, "hasExplicitSessionPlanMode", std::slice::from_ref(&session))?) {
        return Ok(true);
    }
    let state = state_of(ctx, store)?;
    let choice = plan_selection(ctx, &state, &session)?;
    if truthy(&choice) {
        let enabled = get(&choice, "enabled", "choice.enabled")?;
        call_member(ctx, &selection, "restoreSessionPlanMode", &[session, enabled])?;
        return Ok(true);
    }
    if truthy(&snap(entry, "complete")) {
        let messages = index(&read(ctx, &state, "message")?, &session, "state.message[target.sessionID]")?;
        let empty = !messages.is_nullish() && strict_equals(&get(&messages, "length", "length")?, &Value::Number(0.0));
        if empty && !plant::on("sml-empty-history-unresolved") {
            call_member(ctx, &selection, "restoreSessionPlanMode", &[session, Value::Bool(false)])?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// What a plan-selection read and its continuations share.
struct Selection {
    target: Value,
    entry: Value,
    store: Value,
    owns: Current,
    task: Obj,
    seen: Value,
    visited: Value,
    pages: Cell<f64>,
    records: Cell<f64>,
    bytes: Cell<f64>,
    refreshed_missing_parts: Cell<bool>,
}

/// `ensurePlanSelection(target, entry, store, initialLoad)`: the owner's promise.
fn ensure_plan_selection(ctx: &mut Ctx<'_>, this: &Value, target: &Value, entry: &Value, store: &Value, initial_load: Value) -> Js {
    let revision = field(this, "selectionRevision");
    let generation = snap(entry, "generation");
    let current_owner = field(entry, "planSelectionOwner");
    if !current_owner.is_nullish()
        && strict_equals(&get_opt(&current_owner, "revision"), &revision)
        && strict_equals(&get_opt(&current_owner, "generation"), &generation)
        && !plant::on("sml-plan-owner-not-shared")
    {
        return Ok(get_opt(&current_owner, "promise"));
    }
    let key = key_for(target)?;
    let placeholder = resolved(ctx)?;
    let owner = record(&[("revision", revision.clone()), ("generation", generation.clone()), ("promise", placeholder)]);
    let owns: Current = {
        let (this, entry, owner, store, directory) = (this.clone(), entry.clone(), owner.clone(), store.clone(), directory_of(target));
        Rc::new(move |ctx: &mut Ctx<'_>| {
            if disposed(&this)
                || !strict_equals(&field(&this, "activeKey"), &key)
                || !strict_equals(&field(&this, "selectionRevision"), &revision)
                || !strict_equals(&map_get_opt(&field(&this, "entries"), &key, "this.entries")?, &entry)
                || !strict_equals(&field(&entry, "planSelectionOwner"), &owner)
                || !strict_equals(&snap(&entry, "generation"), &generation)
            {
                return Ok(false);
            }
            Ok(strict_equals(&get_child(ctx, &this, &directory)?, &store))
        })
    };
    patch_entry(
        ctx,
        target,
        entry,
        &[("planSelectionStatus", text("loading")), ("planSelectionError", Value::Null)],
    )?;
    let started = promise::promise_resolve(ctx, Value::Undefined)?;
    let read_all = {
        let (target, entry, store, owns) = (target.clone(), entry.clone(), store.clone(), owns.clone());
        promise::then(
            ctx.jobs(),
            &started,
            Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| {
                let task = promise::async_call(ctx, move |ctx, task| {
                    let state = Rc::new(Selection {
                        target,
                        entry,
                        store,
                        owns,
                        task: task.clone(),
                        seen: new_set(),
                        visited: new_set(),
                        pages: Cell::new(0.0),
                        records: Cell::new(0.0),
                        bytes: Cell::new(0.0),
                        refreshed_missing_parts: Cell::new(false),
                    });
                    let awaited = state.clone();
                    promise::await_value(ctx, task, initial_load, move |ctx, outcome| {
                        outcome?;
                        selection_loaded(ctx, &awaited)
                    })
                })?;
                Ok(Value::Object(task))
            })),
            None,
        )
    };
    let failed = {
        let (target, entry, owns) = (target.clone(), entry.clone(), owns.clone());
        promise::catch(
            ctx.jobs(),
            &read_all,
            Box::new(move |ctx: &mut Ctx<'_>, _: Value| {
                if owns(ctx)? {
                    patch_entry(
                        ctx,
                        &target,
                        &entry,
                        &[
                            ("planSelectionStatus", text("error")),
                            ("planSelectionError", product_error(PLAN_SELECTION_ERROR_MESSAGE)),
                        ],
                    )?;
                }
                Ok(Value::Undefined)
            }),
        )
    };
    let cleanup = {
        let (entry, owner) = (entry.clone(), owner.clone());
        Rc::new(move |_: &mut Ctx<'_>| {
            if strict_equals(&field(&entry, "planSelectionOwner"), &owner) {
                set_field(&entry, "planSelectionOwner", Value::Null);
            }
            Ok(Value::Undefined)
        })
    };
    let promise = promise::finally_by_engine(ctx.jobs(), &failed, cleanup, "session-message-loader.ensurePlanSelection");
    set_field(&owner, "promise", Value::Object(promise.clone()));
    set_field(entry, "planSelectionOwner", owner);
    Ok(Value::Object(promise))
}

/// `ensurePlanSelection`'s body after `await initialLoad`, up to its loop.
fn selection_loaded(ctx: &mut Ctx<'_>, state: &Rc<Selection>) -> Js<Flow> {
    if !(state.owns)(ctx)? {
        return Ok(Flow::Return(Value::Undefined));
    }
    if snap(&state.entry, "status").is_str("error") {
        let error = snap(&state.entry, "error");
        return Err(if error.is_nullish() {
            product_error(PLAN_SELECTION_ERROR_MESSAGE)
        } else {
            error
        });
    }
    if restore_plan_selection(ctx, &state.target, &state.entry, &state.store)? {
        patch_entry(
            ctx,
            &state.target,
            &state.entry,
            &[("planSelectionStatus", text("ready")), ("planSelectionError", Value::Null)],
        )?;
        return Ok(Flow::Return(Value::Undefined));
    }
    let session = session_of(&state.target);
    let initial = state_of(ctx, &state.store)?;
    let messages = iterate(
        &or_empty(index(&read(ctx, &initial, "message")?, &session, "initialState.message[sessionID]")?),
        "initialMessages",
    )?;
    for message in &messages {
        set_add(&state.seen, get(message, "id", "message.id")?, "seenMessages")?;
    }
    state.records.set(messages.len() as f64);
    let mut listed = Vec::new();
    for info in &messages {
        let id = get(info, "id", "info.id")?;
        let parts = index(&read(ctx, &initial, "part")?, &id, "initialState.part[info.id]")?;
        listed.push(record(&[("info", info.clone()), ("parts", parts)]));
    }
    state.bytes.set(utf8_length(&Value::Object(Obj::array(listed)))?);
    selection_turn(ctx, state)
}

/// One turn of `while (isCurrent() && !this.restorePlanSelection(target, entry, store)) { ... }`, then what follows it.
fn selection_turn(ctx: &mut Ctx<'_>, state: &Rc<Selection>) -> Js<Flow> {
    let failed = || Err(product_error(PLAN_SELECTION_ERROR_MESSAGE));
    if !(state.owns)(ctx)? || restore_plan_selection(ctx, &state.target, &state.entry, &state.store)? {
        if !(state.owns)(ctx)? {
            return Ok(Flow::Return(Value::Undefined));
        }
        patch_entry(
            ctx,
            &state.target,
            &state.entry,
            &[("planSelectionStatus", text("ready")), ("planSelectionError", Value::Null)],
        )?;
        return Ok(Flow::Return(Value::Undefined));
    }
    let session = session_of(&state.target);
    let current = state_of(ctx, &state.store)?;
    let messages = iterate(
        &or_empty(index(&read(ctx, &current, "message")?, &session, "state.message[sessionID]")?),
        "[...messages]",
    )?;
    let mut newest_user = None;
    for message in messages.iter().rev() {
        if is_user_message(message)? {
            newest_user = Some(message.clone());
            break;
        }
    }
    let needs_parts = match &newest_user {
        Some(user) => {
            let id = get(user, "id", "newestUser.id")?;
            !truthy(&index(&read(ctx, &current, "part")?, &id, "state.part[newestUser.id]")?)
        }
        None => false,
    };
    let (pages, records, bytes) = (state.pages.get(), state.records.get(), state.bytes.get());
    let max_pages = if plant::on("sml-plan-pages-unbounded") {
        f64::INFINITY
    } else {
        PLAN_SELECTION_MAX_PAGES
    };
    if pages >= max_pages || records >= PLAN_SELECTION_MAX_RECORDS || bytes >= PLAN_SELECTION_MAX_BYTES {
        return failed();
    }
    if needs_parts && state.refreshed_missing_parts.get() {
        return failed();
    }
    if !needs_parts && (truthy(&snap(&state.entry, "complete")) || !truthy(&snap(&state.entry, "cursor"))) {
        return failed();
    }
    let before = if needs_parts { Value::Undefined } else { snap(&state.entry, "cursor") };
    if truthy(&before) && set_has(&state.visited, &before, "visitedCursors")? {
        return failed();
    }
    if truthy(&before) {
        set_add(&state.visited, before.clone(), "visitedCursors")?;
    }
    if needs_parts {
        state.refreshed_missing_parts.set(true);
    }
    let limit = DEFAULT_MESSAGE_LIMIT.min(PLAN_SELECTION_MAX_RECORDS - records);
    let page = fetch_page(ctx, &state.target, limit, &before, "older")?;
    let resumed = state.clone();
    promise::await_value(ctx, &state.task.clone(), Value::Object(page), move |ctx, outcome| {
        let page = outcome?;
        selection_page(ctx, &resumed, &page, &before)
    })
}

/// The loop's body after `await this.fetchPage(...)`.
fn selection_page(ctx: &mut Ctx<'_>, state: &Rc<Selection>, page: &Value, before: &Value) -> Js<Flow> {
    let failed = || Err(product_error(PLAN_SELECTION_ERROR_MESSAGE));
    if !(state.owns)(ctx)? {
        return Ok(Flow::Return(Value::Undefined));
    }
    let session = iterate(&get(page, "session", "page.session")?, "page.session")?;
    let parts = get(page, "partsByMessageID", "page.partsByMessageID")?;
    state.pages.set(state.pages.get() + 1.0);
    state.records.set(state.records.get() + session.len() as f64);
    let mut listed = Vec::new();
    for info in &session {
        let found = map_get_opt(&parts, &get(info, "id", "info.id")?, "page.partsByMessageID")?;
        listed.push(record(&[("info", info.clone()), ("parts", found)]));
    }
    state.bytes.set(state.bytes.get() + utf8_length(&Value::Object(Obj::array(listed)))?);
    let complete = truthy(&get_opt(page, "complete"));
    let same_cursor = truthy(before) && !complete && strict_equals(&get_opt(page, "cursor"), before);
    let mut all_seen = !session.is_empty();
    for message in &session {
        if !set_has(&state.seen, &get(message, "id", "message.id")?, "seenMessages")? {
            all_seen = false;
            break;
        }
    }
    if state.records.get() > PLAN_SELECTION_MAX_RECORDS
        || state.bytes.get() > PLAN_SELECTION_MAX_BYTES
        || same_cursor
        || (truthy(before) && all_seen && !plant::on("sml-plan-repeat-accepted"))
    {
        return failed();
    }
    let mode = if truthy(before) { "prepend" } else { "merge" };
    let Some(committed) = commit_page(ctx, &state.target, &state.entry, &state.store, page, mode, &state.owns)? else {
        return Ok(Flow::Return(Value::Undefined));
    };
    if !(state.owns)(ctx)? {
        return Ok(Flow::Return(Value::Undefined));
    }
    for message in &session {
        set_add(&state.seen, get(message, "id", "message.id")?, "seenMessages")?;
    }
    let (cursor, complete) = if truthy(before) {
        (get_opt(page, "cursor"), get_opt(page, "complete"))
    } else {
        (snap(&state.entry, "cursor"), snap(&state.entry, "complete"))
    };
    let limit = math_max(to_number(&snap(&state.entry, "limit")), length_of(&committed)?);
    patch_entry(
        ctx,
        &state.target,
        &state.entry,
        &[("cursor", cursor), ("complete", complete), ("limit", Value::Number(limit))],
    )?;
    persist_coverage(ctx, &state.target, &state.entry)?;
    selection_turn(ctx, state)
}

/// What `loadInitial` and its continuations share.
struct Initial {
    target: Value,
    entry: Value,
    store: Value,
    is_current: Current,
    task: Obj,
    first_limit: f64,
}

/// `loadInitial(target, entry, store, isCurrent)`.
fn load_initial(ctx: &mut Ctx<'_>, target: &Value, entry: &Value, store: &Value, is_current: Current) -> Js<Obj> {
    let (target, entry, store) = (target.clone(), entry.clone(), store.clone());
    promise::async_call(ctx, move |ctx, task| {
        let first_limit = initial_page_size(ctx)?;
        let state = Rc::new(Initial {
            target,
            entry,
            store,
            is_current,
            task: task.clone(),
            first_limit,
        });
        let page = fetch_page(ctx, &state.target, first_limit, &Value::Undefined, "initial")?;
        promise::await_value(ctx, task, Value::Object(page), move |ctx, outcome| {
            let page = outcome?;
            if !(state.is_current)(ctx)? {
                return Ok(Flow::Return(Value::Undefined));
            }
            let expand = fast_load_enabled(ctx)? && !truthy(&get_opt(&page, "complete")) && !any_user(&page)?;
            if expand && !plant::on("sml-no-expansion") {
                return expansion(ctx, &state, page, 0);
            }
            initial_commit(ctx, &state, &page)
        })
    })
}

/// `page.session.some(isUserMessage)`.
fn any_user(page: &Value) -> Js<bool> {
    for message in iterate(&get(page, "session", "page.session")?, "page.session")? {
        if is_user_message(&message)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `for (const limit of getExpansionLimits()) { ... }` from the limit at `at`.
fn expansion(ctx: &mut Ctx<'_>, state: &Rc<Initial>, page: Value, at: usize) -> Js<Flow> {
    let mut at = at;
    while let Some(limit) = FAST_EXPANSION_LIMITS.get(at).copied() {
        at += 1;
        if limit <= state.first_limit || !(state.is_current)(ctx)? {
            continue;
        }
        let next = fetch_page(ctx, &state.target, limit, &Value::Undefined, "initial")?;
        let resumed = state.clone();
        return promise::await_value(ctx, &state.task.clone(), Value::Object(next), move |ctx, outcome| {
            let page = outcome?;
            if !(resumed.is_current)(ctx)? || truthy(&get_opt(&page, "complete")) || any_user(&page)? {
                return initial_commit(ctx, &resumed, &page);
            }
            expansion(ctx, &resumed, page, at)
        });
    }
    initial_commit(ctx, state, &page)
}

/// `loadInitial`'s commit of its page.
fn initial_commit(ctx: &mut Ctx<'_>, state: &Rc<Initial>, page: &Value) -> Js<Flow> {
    let Some(_) = commit_page(ctx, &state.target, &state.entry, &state.store, page, "merge", &state.is_current)? else {
        return Ok(Flow::Return(Value::Undefined));
    };
    if !(state.is_current)(ctx)? {
        return Ok(Flow::Return(Value::Undefined));
    }
    let count = iterate(&get(page, "session", "page.session")?, "page.session")?.len() as f64;
    let limit = math_max(count, initial_page_size(ctx)?);
    let updated = ctx.date_now()?;
    patch_entry(
        ctx,
        &state.target,
        &state.entry,
        &[
            ("status", text("ready")),
            ("loadingKind", Value::Null),
            ("error", Value::Null),
            ("resolved", Value::Bool(true)),
            ("limit", Value::Number(limit)),
            ("cursor", get_opt(page, "cursor")),
            ("complete", get_opt(page, "complete")),
            ("tailAnchorMessageID", Value::Undefined),
            ("updatedAt", updated),
        ],
    )?;
    persist_coverage(ctx, &state.target, &state.entry)?;
    Ok(Flow::Return(Value::Undefined))
}

/// `loadBelowTailAnchor(target, entry, anchorMessageID)`.
fn load_below_tail_anchor(ctx: &mut Ctx<'_>, this: &Value, target: &Value, entry: &Value, anchor: &Value) -> Js {
    let store = ensure_child(ctx, this, &directory_of(target))?;
    let run: Run = {
        let (target, entry, store, anchor) = (target.clone(), entry.clone(), store.clone(), anchor.clone());
        Box::new(move |ctx: &mut Ctx<'_>, is_current: Current| {
            promise::async_call(ctx, move |ctx, task| {
                let below = fetch_page_below_anchor(ctx, &target, &anchor, is_current.clone())?;
                promise::await_value(ctx, task, Value::Object(below), move |ctx, outcome| {
                    let page = outcome?;
                    if !truthy(&page) || !is_current(ctx)? {
                        return Ok(Flow::Return(Value::Undefined));
                    }
                    let Some(committed) = commit_page(ctx, &target, &entry, &store, &page, "prepend", &is_current)? else {
                        return Ok(Flow::Return(Value::Undefined));
                    };
                    let limit = math_max(to_number(&snap(&entry, "limit")), length_of(&committed)?);
                    let updated = ctx.date_now()?;
                    patch_entry(
                        ctx,
                        &target,
                        &entry,
                        &[
                            ("status", text("ready")),
                            ("loadingKind", Value::Null),
                            ("error", Value::Null),
                            ("resolved", Value::Bool(true)),
                            ("limit", Value::Number(limit)),
                            ("cursor", get_opt(&page, "cursor")),
                            ("complete", get_opt(&page, "complete")),
                            ("tailAnchorMessageID", Value::Undefined),
                            ("updatedAt", updated),
                        ],
                    )?;
                    persist_coverage(ctx, &target, &entry)?;
                    Ok(Flow::Return(Value::Undefined))
                })
            })
        })
    };
    start_load(ctx, this, target, entry, &store, "older", run)
}

/// `fetchPageBelowAnchor(target, anchorMessageID, isCurrent)`: newest-first pages until one reaches below the anchor.
fn fetch_page_below_anchor(ctx: &mut Ctx<'_>, target: &Value, anchor: &Value, is_current: Current) -> Js<Obj> {
    let (target, anchor) = (target.clone(), anchor.clone());
    promise::async_call(ctx, move |ctx, task| {
        below_anchor_turn(ctx, task, target, anchor, is_current, 1, Value::Undefined, false)
    })
}

#[allow(clippy::too_many_arguments)]
fn below_anchor_turn(
    ctx: &mut Ctx<'_>,
    task: &Obj,
    target: Value,
    anchor: Value,
    is_current: Current,
    pages: u32,
    before: Value,
    anchor_was_oldest: bool,
) -> Js<Flow> {
    let page = fetch_page(ctx, &target, DEFAULT_MESSAGE_LIMIT, &before, "older")?;
    let resumed = task.clone();
    promise::await_value(ctx, task, Value::Object(page), move |ctx, outcome| {
        let page = outcome?;
        if !is_current(ctx)? {
            return Ok(Flow::Return(Value::Null));
        }
        if anchor_was_oldest {
            return Ok(Flow::Return(page));
        }
        let mut anchor_index: i64 = -1;
        for (at, message) in iterate(&get(&page, "session", "page.session")?, "page.session.findIndex")?.iter().enumerate() {
            if strict_equals(&get(message, "id", "message.id")?, &anchor) {
                anchor_index = at as i64;
                break;
            }
        }
        if anchor_index > 0 || truthy(&get_opt(&page, "complete")) || pages >= TAIL_ANCHOR_MAX_PAGES {
            return Ok(Flow::Return(page));
        }
        let oldest = anchor_index == 0 && !plant::on("sml-anchor-oldest-ignored");
        let before = get_opt(&page, "cursor");
        below_anchor_turn(ctx, &resumed, target, anchor, is_current, pages + 1, before, oldest)
    })
}

/// `fetchPage(target, limit, before, caller)`: the page as `{ session, partsByMessageID, cursor, complete }`.
fn fetch_page(ctx: &mut Ctx<'_>, target: &Value, limit: f64, before: &Value, caller: &str) -> Js<Obj> {
    let (target, before, caller) = (target.clone(), before.clone(), caller.to_owned());
    promise::async_call(ctx, move |ctx, task| {
        let request_limit = super::message_fetch::normalize_message_fetch_limit(&Value::Number(limit), &Value::Undefined);
        let event = record(&[
            ("operation", text("messages.page")),
            ("caller", text(&caller)),
            ("requestLimit", request_limit.clone()),
            ("cursorPresent", Value::Bool(!matches!(before, Value::Undefined))),
        ]);
        let finish = ctx.port("startSessionLoadPerformanceEvent", &[event])?;
        let attempts = Rc::new(Cell::new(0.0_f64));
        let record_count = Rc::new(Cell::new(0.0_f64));
        let failed = {
            let (finish, attempts, record_count) = (finish.clone(), attempts.clone(), record_count.clone());
            move |ctx: &mut Ctx<'_>, error: Value| -> Js<Flow> {
                if ctx.halted() {
                    return Err(Value::Undefined);
                }
                let counts = record(&[
                    ("retryCount", Value::Number((attempts.get() - 1.0).max(0.0))),
                    ("recordCount", Value::Number(record_count.get())),
                ]);
                ctx.call(&finish, &[text("error"), counts], "finish")?;
                Err(error)
            }
        };
        let started = (|| -> Js {
            let client = ctx.port_object("opencodeClient")?;
            let sdk = call_member(ctx, &client, "getScopedSdkClient", &[directory_of(&target)])?;
            let query = record(&[
                ("sessionID", session_of(&target)),
                ("limit", request_limit.clone()),
                ("before", before.clone()),
                ("$query_toolOutput", text("omit")),
            ]);
            let make: Rc<dyn Fn(&mut Ctx<'_>) -> Js> = {
                let attempts = attempts.clone();
                Rc::new(move |ctx: &mut Ctx<'_>| {
                    let (sdk, query, attempts) = (sdk.clone(), query.clone(), attempts.clone());
                    let asked = promise::async_call(ctx, move |ctx, _| {
                        attempts.set(attempts.get() + 1.0);
                        let api = read(ctx, &sdk, "session")?;
                        Ok(Flow::Return(call_member(ctx, &api, "messages", &[query])?))
                    })?;
                    Ok(Value::Object(asked))
                })
            };
            Ok(Value::Object(retry(ctx, make)?))
        })();
        let retried = match started {
            Ok(retried) => retried,
            Err(error) => return failed(ctx, error),
        };
        promise::await_value(ctx, task, retried, move |ctx, outcome| {
            let result = match outcome {
                Ok(result) => result,
                Err(error) => return failed(ctx, error),
            };
            let paged = (|| -> Js {
                let data = unwrap_answer(ctx, &result, "session.messages")?;
                let normalized = super::message_fetch::normalize_fetched_message_records(ctx, &data)?;
                let mut records = Vec::new();
                for item in super::message_order::present_items(&normalized, "records.filter")? {
                    if super::message_fetch::has_message_record_info(&item) {
                        records.push(item);
                    }
                }
                for item in &records {
                    if is_user_message(&get(item, "info", "record.info")?)? && !get_opt(item, "parts").as_object().is_some_and(Obj::is_array) {
                        return Err(product_error("Session user message parts are unavailable"));
                    }
                }
                record_count.set(records.len() as f64);
                let mut session = Vec::new();
                for item in &records {
                    session.push(super::sanitize::strip_diff_summary(&get(item, "info", "record.info")?)?);
                }
                let ordered = super::message_order::sort_messages_chronologically(&Value::Object(Obj::array(session)))?;
                let parts = new_map();
                for item in &records {
                    let id = get(&get(item, "info", "record.info")?, "id", "record.info.id")?;
                    let listed = or_empty(get(item, "parts", "record.parts")?);
                    map_set(&parts, id, present_parts(&listed)?, "partsByMessageID")?;
                }
                let response = read(ctx, &result, "response")?;
                let mut cursor = Value::Undefined;
                if !response.is_nullish() {
                    let headers = read(ctx, &response, "headers")?;
                    if !headers.is_nullish() {
                        let get_header = read(ctx, &headers, "get")?;
                        if !get_header.is_nullish() {
                            cursor = ctx.call(&get_header, &[text("x-next-cursor")], "response.headers.get")?;
                        }
                    }
                }
                if cursor.is_nullish() {
                    cursor = Value::Undefined;
                }
                let native = match &cursor {
                    Value::String(text) => text.starts_with(&s("v2:")),
                    Value::Undefined => false,
                    _ => return Err(ctx.refuse("an x-next-cursor header that is no string".into())),
                };
                if native && strict_equals(&cursor, &before) && !plant::on("sml-repeated-cursor-accepted") {
                    return Err(product_error("Session message history cursor did not advance"));
                }
                let short = (records.len() as f64) < to_number(&request_limit);
                let complete = !truthy(&cursor) || (!native && short && !plant::on("sml-short-page-incomplete"));
                let counts = record(&[
                    ("retryCount", Value::Number((attempts.get() - 1.0).max(0.0))),
                    ("recordCount", Value::Number(record_count.get())),
                ]);
                ctx.call(&finish, &[text("complete"), counts], "finish")?;
                Ok(record(&[
                    ("session", Value::Object(ordered)),
                    ("partsByMessageID", parts),
                    ("cursor", if complete { Value::Undefined } else { cursor }),
                    ("complete", Value::Bool(complete)),
                ]))
            })();
            match paged {
                Ok(page) => Ok(Flow::Return(page)),
                Err(error) => failed(ctx, error),
            }
        })
    })
}

/// `commitPage(target, entry, store, page, mode, isCurrent)`: the materialized messages, or `None` (`null`) when the
/// load no longer owns its entry.
fn commit_page(ctx: &mut Ctx<'_>, target: &Value, entry: &Value, store: &Value, page: &Value, mode: &str, is_current: &Current) -> Js<Option<Value>> {
    if !is_current(ctx)? {
        return Ok(None);
    }
    let started_at = to_number(&ctx.performance_now()?);
    let parts = get(page, "partsByMessageID", "page.partsByMessageID")?;
    let mut listed = Vec::new();
    for (id, part) in map_entries(&parts, "page.partsByMessageID")? {
        listed.push(record(&[("id", id), ("part", part)]));
    }
    let input = record(&[
        ("session", get(page, "session", "page.session")?),
        ("part", Value::Object(Obj::array(listed))),
        ("cursor", get_opt(page, "cursor")),
        ("complete", get_opt(page, "complete")),
    ]);
    let optimistic = field(entry, "optimistic");
    let items: Vec<Value> = map_entries(&optimistic, "entry.optimistic")?.into_iter().map(|(_, item)| item).collect();
    let merged = super::optimistic::merge_optimistic_page(&input, &Value::Object(Obj::array(items)))?;
    if !plant::on("sml-confirmed-kept") {
        for id in iterate(&get(&merged, "confirmed", "merged.confirmed")?, "merged.confirmed")? {
            map_delete(&optimistic, &id, "entry.optimistic")?;
        }
    }
    let merged_parts = new_map();
    for candidate in iterate(&get(&merged, "part", "merged.part")?, "merged.part")? {
        map_set(
            &merged_parts,
            get(&candidate, "id", "candidate.id")?,
            get(&candidate, "part", "candidate.part")?,
            "mergedParts",
        )?;
    }
    let current = state_of(ctx, store)?;
    let mut records = Vec::new();
    for info in iterate(&get(&merged, "session", "merged.session")?, "merged.session")? {
        let found = map_get_opt(&merged_parts, &get(&info, "id", "info.id")?, "mergedParts")?;
        records.push(record(&[("info", info), ("parts", or_empty(found))]));
    }
    let session = session_of(target);
    let materialized = materialize(ctx, &current, &session, &Value::Object(Obj::array(records)), mode)?;
    if !is_current(ctx)? {
        return Ok(None);
    }
    let message = get(&materialized, "message", "materialized.message")?;
    let part = get(&materialized, "part", "materialized.part")?;
    let (draft, activity_changed) = activity_draft(ctx, &current, &message, &part, &session)?;
    let flag = |key: &str| truthy(&get_opt(&materialized, key));
    let (sessions_changed, messages_changed, parts_changed) = (flag("sessionsChanged"), flag("messagesChanged"), flag("partsChanged"));
    if (messages_changed || parts_changed || sessions_changed || activity_changed) && !plant::on("sml-commit-not-written") {
        let mut patch = Vec::new();
        let sessions = get_opt(&materialized, "session");
        if sessions_changed && truthy(&sessions) {
            patch.push(("session", sessions));
        }
        if messages_changed {
            patch.push(("message", message));
        }
        if parts_changed {
            patch.push(("part", part));
        }
        if activity_changed {
            patch.push(("session_user_activity", get_opt(&draft, "session_user_activity")));
        }
        call_member(ctx, store, "setState", &[record(&patch)])?;
    }
    let page_parts = get(page, "partsByMessageID", "page.partsByMessageID")?;
    let mut failures = Vec::new();
    for info in iterate(&get(page, "session", "page.session")?, "page.session")? {
        let found = map_get_opt(&page_parts, &get(&info, "id", "info.id")?, "page.partsByMessageID")?;
        failures.push(record(&[("info", info), ("parts", found)]));
    }
    ctx.port("reconcileSessionFailureNotifications", &[session.clone(), Value::Object(Obj::array(failures))])?;
    let after = state_of(ctx, store)?;
    ctx.port("reconcileSessionChangeAttribution", &[directory_of(target), session, after])?;
    let ended_at = to_number(&ctx.performance_now()?);
    let duration = math_max(0.0, ended_at - started_at);
    ctx.port(
        "streamPerfObserve",
        &[text("session.load.messages.materialize.duration_ms"), Value::Number(duration)],
    )?;
    let count = length_of(&get(&merged, "session", "merged.session")?)?;
    ctx.port(
        "streamPerfObserve",
        &[text("session.load.messages.materialize.record_count"), Value::Number(count)],
    )?;
    Ok(Some(get(&materialized, "messages", "materialized.messages")?))
}

/// `retainPrefetched(target)`: the two newest prefetched sessions kept; an older one's caches dropped.
fn retain_prefetched(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js<()> {
    let key = key_for(target)?;
    if strict_equals(&key, &field(this, "activeKey")) {
        return Ok(());
    }
    let entry = get_entry(ctx, this, target)?;
    if !snap(&entry, "status").is_str("ready") {
        return Ok(());
    }
    let prefetched = field(this, "prefetched");
    map_delete(&prefetched, &key, "this.prefetched")?;
    map_set(&prefetched, key, target.clone(), "this.prefetched")?;
    let limit = if plant::on("sml-prefetch-limit-three") { 3 } else { 2 };
    while map_size(&prefetched, "this.prefetched")? > limit {
        let Some((oldest_key, oldest)) = map_entries(&prefetched, "this.prefetched")?.into_iter().next() else {
            break;
        };
        map_delete(&prefetched, &oldest_key, "this.prefetched")?;
        if strict_equals(&oldest_key, &field(this, "activeKey")) {
            continue;
        }
        let store = get_child(ctx, this, &directory_of(&oldest))?;
        if truthy(&store) {
            let current = state_of(ctx, &store)?;
            let mut draft = Vec::new();
            for name in [
                "message",
                "part",
                "session_status",
                "session_diff",
                "todo",
                "permission",
                "question",
                "revert_transaction",
            ] {
                draft.push((name, Value::Object(spread(&read(ctx, &current, name)?))));
            }
            let draft = record(&draft);
            super::child_store::drop_session_caches(&draft, &[session_of(&oldest)])?;
            call_member(ctx, &store, "setState", &[draft])?;
        }
        invalidate_session(ctx, this, &oldest)?;
    }
    Ok(())
}

// ------------------------------------------------------------------ the unit

/// A unit: the loaders it made, the functions it handed out for their methods, and the module's frozen empty state.
pub struct SessionMessageLoader {
    loaders: HashSet<u64>,
    methods: HashMap<(u64, &'static str), Obj>,
    functions: HashMap<u64, (Obj, &'static str)>,
    empty: Value,
}

/// A fresh unit (its load reads the fast-load flag: `Instance::load`).
pub fn instance() -> Box<dyn Instance> {
    Box::new(SessionMessageLoader {
        loaders: HashSet::new(),
        methods: HashMap::new(),
        functions: HashMap::new(),
        empty: Value::Undefined,
    })
}

impl SessionMessageLoader {
    fn run(&mut self, ctx: &mut Ctx<'_>, holder: &Obj, name: &str, args: &[Value]) -> Js {
        let this = Value::Object(holder.clone());
        let a = |index: usize| arg(args, index);
        let done = |result: Js<()>| result.map(|()| Value::Undefined);
        match name {
            "activate" => {
                set_field(&this, "disposed", Value::Bool(false));
                Ok(Value::Undefined)
            }
            "setActivePrefetchDirectory" => done(set_active_prefetch_directory(ctx, &this, &a(0))),
            "ensure" => ensure(ctx, &this, &a(0), &a(1)),
            "prefetch" => prefetch(ctx, &this, &a(0)),
            "loadOlder" => load_older(ctx, &this, &a(0)),
            "trimToTail" => trim_to_tail(ctx, &this, &a(0), &a(1)),
            "refreshTail" => refresh_tail(ctx, &this, &a(0)),
            "getSnapshot" => get_snapshot(ctx, &this, &a(0), &self.empty),
            "assertPlanSelectionReady" => done(assert_plan_selection_ready(ctx, &this, &a(0))),
            "subscribe" => subscribe(&this, ctx, &a(0), &a(1)),
            "hasOptimistic" => has_optimistic(&this, &a(0)),
            "optimisticAdd" => done(optimistic_add(ctx, &this, &a(0))),
            "optimisticRemove" => done(optimistic_remove(ctx, &this, &a(0))),
            "loadToolOutput" => load_tool_output(ctx, &this, &a(0)),
            "invalidateSession" => done(invalidate_session(ctx, &this, &a(0))),
            "invalidateDirectory" => done(invalidate_directory(ctx, &this, &a(0))),
            "dispose" => done(dispose(ctx, &this)),
            "normalizeTarget" => Ok(normalize_target(&a(0))?.unwrap_or(Value::Null)),
            "keyFor" => key_for(&a(0)),
            "targetFromKey" => target_from_key(&a(0)),
            "getEntry" => get_entry(ctx, &this, &a(0)),
            "mirrorPagination" => done(mirror_pagination(ctx, &a(0), &a(1))),
            "retainPrefetched" => done(retain_prefetched(ctx, &this, &a(0))),
            _ => Err(ctx.refuse(format!("SessionMessageLoader's {name} called from outside, which no recorded case does"))),
        }
    }
}

impl Instance for SessionMessageLoader {
    fn call(&mut self, _ctx: &mut Ctx<'_>, export: &str, _args: &[Value]) -> Option<Js> {
        (export == "SessionMessageLoader").then(|| {
            Err(crate::js::error(
                "TypeError",
                "client-engine: Class constructor SessionMessageLoader cannot be invoked without 'new'",
            ))
        })
    }

    fn construct(&mut self, _ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        (export == "SessionMessageLoader").then(|| {
            let made = construct(args);
            if let Value::Object(object) = &made {
                self.loaders.insert(object.id());
            }
            Ok(made)
        })
    }

    fn method(&mut self, holder: &Obj, key: &str) -> Option<Value> {
        if !self.loaders.contains(&holder.id()) {
            return None;
        }
        let name = *METHODS.iter().find(|name| **name == key)?;
        if let Some(made) = self.methods.get(&(holder.id(), name)) {
            return Some(Value::Object(made.clone()));
        }
        let made = Obj::new(Kind::Function { name: s(name), port: None }, Props::default());
        self.methods.insert((holder.id(), name), made.clone());
        self.functions.insert(made.id(), (holder.clone(), name));
        Some(Value::Object(made))
    }

    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js> {
        let (holder, name) = self.functions.get(&function.id())?.clone();
        Some(self.run(ctx, &holder, name, args))
    }

    fn owns(&self, function: &Obj) -> bool {
        self.functions.contains_key(&function.id())
    }

    fn loads_through_ports(&self) -> bool {
        true
    }

    /// `EMPTY_SESSION_MESSAGE_LOAD_STATE = Object.freeze(createDefaultState())`: the fast-load flag read once.
    fn load(&mut self, ctx: &mut Ctx<'_>) -> Js<()> {
        self.empty = default_state(ctx)?;
        Ok(())
    }
}
