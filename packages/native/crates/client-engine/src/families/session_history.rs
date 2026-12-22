//! `packages/ui/src/sync/session-history.ts` (family `session-history`, package C16b): the provider-owned session
//! history. The test constructs a `SessionHistory` (a `new` input) and calls its methods; the instance's fields are
//! its own members (`options`, the `seen` LRU, the in-flight metadata promises, the trim and archived-offload timers,
//! the materialization states, `disposed`), JavaScript Maps and Sets the snapshot shows as the recorder does, and its
//! methods live on the prototype (`Instance::method`).
//!
//! Ports: the three options handed to the constructor (`childStores`, the child store manager, and `loader`, the
//! session message loader, are port objects; `getSdk` is the test's function, an injected port whose answers, and the
//! child store manager's, are port objects a microtask later) and the load instrumentation of
//! `session-load-performance.ts`. The session UI store, read only after the background trim's dynamic import, is no
//! port: that import is refused (no recorded case reaches it). Every read of a directory store's state is a `read` effect, so the
//! module's helpers over that state (`getProtectedSessionCacheIds`, the cache drop, the revert query) read each member
//! through the context first, in the order the TypeScript reads it, and run the inlined code of `session-cache`,
//! `revert-transactions` and `child-store` on what was read. Inlined besides: `Binary.search`, `retry` and
//! `isTransientError` (`sync/retry.ts`, shared with `directory-bootstrap-request`), `unwrapSdkResult` (shared with
//! `message-fetch`), the diff-summary normalisation, the title and lifecycle merges, `decodeDisplaySession`,
//! `getBackgroundTrimLimit` (a constant) and `SESSION_CACHE_LIMIT`.
//!
//! The metadata promise is `retry(...).then(...).catch(...).finally(...)`, held in `metadataInflight` and awaited by
//! `ensureRenderable` through `Promise.all`: its `.finally` is an engine-dependent site (`promise::ENGINE_DEPENDENT_SITES`,
//! decision CD6), so it takes the recording's engine's job count.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{
    Js, Kind, Obj, Props, Proto, Value, get, get_opt, get_value_key_opt, iterate, less_than, s, spread, strict_equals, to_number, to_property_key, to_string,
    truthy,
};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::store::{map_delete, map_entries, map_get_opt, map_has, map_set, map_size, new_map, new_set, record, set_delete};
use super::{Injected, Instance, arg};

pub const EXPORTS: &[&str] = &["resolveViewedTrimStart", "SessionHistory"];

/// The load instrumentation, module ports. The session UI store is no port: the module reaches it only by the background
/// trim's dynamic import, which this port refuses.
pub const PORTS: &[&str] = &["startSessionLoadPerformanceEvent", "markSessionNavigationLoaderStarted"];

const fn option(key: &'static str) -> Injected {
    Injected {
        entry: "SessionHistory",
        member: None,
        arg: 0,
        key: Some(key),
        name: key,
        only_function: false,
        collections: false,
    }
}

/// The constructor's options: the child store manager, the loader and `getSdk`.
pub const INJECTED: &[Injected] = &[option("childStores"), option("loader"), option("getSdk")];

/// The prototype's methods (its private ones too: they are on the prototype at run time).
const METHODS: &[&str] = &[
    "activate",
    "ensureRenderable",
    "loadMore",
    "hasMore",
    "trimViewedSession",
    "isLoading",
    "hasPaginationMetadata",
    "prefetch",
    "optimisticAdd",
    "optimisticRemove",
    "offloadHistory",
    "retireSession",
    "getMaterializationState",
    "ensureFirstPage",
    "markArchived",
    "markUnarchived",
    "offloadArchivedSessionNow",
    "cancelArchivedOffload",
    "releaseDirectory",
    "dispose",
    "getRetainedCountsForTest",
    "setMaterializationState",
    "scheduleArchivedOffload",
    "startMetadata",
    "touch",
    "seenFor",
    "evict",
    "scheduleBackgroundTrim",
    "runBackgroundTrim",
];

const BACKGROUND_TRIM_DEBOUNCE_MS: f64 = 5_000.0;
const VIEWED_TRIM_KEEP_PROMPTS: f64 = 10.0;
const VIEWED_TRIM_MAX_RECORDS: f64 = 300.0;
const MAX_SEEN_DIRS: usize = 30;
const ARCHIVED_OFFLOAD_TTL_MS: f64 = 20.0 * 60.0 * 1000.0;
/// `SESSION_CACHE_LIMIT` of `sync/types.ts`.
const SESSION_CACHE_LIMIT: f64 = 40.0;
/// `retry`'s defaults (`sync/retry.ts`).
const ATTEMPTS: u32 = 3;
const DELAY_MS: f64 = 500.0;
const FACTOR: f64 = 2.0;
const MAX_DELAY_MS: f64 = 10_000.0;

fn text(value: &str) -> Value {
    Value::String(s(value))
}

fn concat(parts: &[&[u16]]) -> Value {
    Value::String(parts.concat().into())
}

/// `this.<field>` of the instance (its own member; no effect).
fn field(this: &Value, key: &str) -> Value {
    get_opt(this, key)
}

fn set_field(this: &Value, key: &str, value: Value) {
    if let Value::Object(object) = this {
        crate::js::set(object, s(key), value);
    }
}

/// `this.options.<key>`: the module's copy of the options holds a port object (or the test's injected function) there.
fn option_of(this: &Value, key: &str) -> Value {
    get_opt(&field(this, "options"), key)
}

fn disposed(this: &Value) -> bool {
    truthy(&field(this, "disposed"))
}

/// `new Error(message)`, the product's own error (compared by its message).
fn product_error(message: Value) -> Value {
    let message = match message {
        Value::String(text) => text,
        _ => s(""),
    };
    Value::Object(Obj::new(
        Kind::Error {
            class: s("Error"),
            name: s("Error"),
            message,
            cause: None,
        },
        Props::default(),
    ))
}

/// `keyFor(target)`: `${target.directory}\n${target.sessionID}`.
fn key_for(target: &Value) -> Js {
    let directory = to_string(&get(target, "directory", "target.directory")?)?;
    let session = to_string(&get(target, "sessionID", "target.sessionID")?)?;
    Ok(concat(&[&directory, &s("\n"), &session]))
}

/// `{ directory, sessionID }`.
fn target_of(directory: &Value, session: &Value) -> Value {
    record(&[("directory", directory.clone()), ("sessionID", session.clone())])
}

/// `nowState(level, archived, error?)`: `{ level, archived, updatedAt: Date.now(), ...(error ? { error } : {}) }`.
fn now_state(ctx: &mut Ctx<'_>, level: Value, archived: Value, error: Option<Value>) -> Js {
    let updated = ctx.date_now()?;
    let mut members = vec![("level", level), ("archived", archived), ("updatedAt", updated)];
    if let Some(error) = error
        && truthy(&error)
        && !plant::on("sh-state-error-dropped")
    {
        members.push(("error", error));
    }
    Ok(record(&members))
}

/// `base.key` through the context: a read effect on a port object, the member otherwise.
fn member(ctx: &mut Ctx<'_>, base: &Value, key: &str) -> Js {
    ctx.member(base, key, key)
}

/// `base.key(...args)` through the context.
fn call_member(ctx: &mut Ctx<'_>, base: &Value, key: &str, args: &[Value]) -> Js {
    let callee = ctx.member(base, key, key)?;
    ctx.call(&callee, args, key)
}

/// `this.options.childStores.ensureChild(directory, { bootstrap: false })`.
fn ensure_child(ctx: &mut Ctx<'_>, this: &Value, directory: &Value) -> Js {
    let options = record(&[("bootstrap", Value::Bool(false))]);
    call_member(ctx, &option_of(this, "childStores"), "ensureChild", &[directory.clone(), options])
}

/// `this.options.childStores.getChild(directory)`.
fn get_child(ctx: &mut Ctx<'_>, this: &Value, directory: &Value) -> Js {
    call_member(ctx, &option_of(this, "childStores"), "getChild", std::slice::from_ref(directory))
}

/// `this.options.loader.<method>(...args)`.
fn loader(ctx: &mut Ctx<'_>, this: &Value, method: &str, args: &[Value]) -> Js {
    call_member(ctx, &option_of(this, "loader"), method, args)
}

/// `store.getState()`.
fn state_of(ctx: &mut Ctx<'_>, store: &Value) -> Js {
    call_member(ctx, store, "getState", &[])
}

/// `getProtectedSessionCacheIds(state)` on a store's state: its four records read in the TypeScript's order (each a
/// read effect on the state's port object), then the inlined code (child-store's) on what was read.
fn protected_ids(ctx: &mut Ctx<'_>, state: &Value) -> Js {
    let mut view = Vec::new();
    for key in ["session_status", "permission", "question", "message"] {
        view.push((key, member(ctx, state, key)?));
    }
    if plant::on("sh-nothing-protected") {
        return Ok(new_set());
    }
    super::child_store::protected_session_ids(&record(&view))
}

/// `Binary.search(array, id, (session) => session.id)`.
fn binary_search(array: &Value, id: &Value) -> Js<(bool, f64)> {
    let mut left = 0.0;
    let mut right = to_number(&get(array, "length", "array.length")?) - 1.0;
    while left <= right {
        let mid = ((left + right) / 2.0).floor();
        let item = get_value_key_opt(array, &Value::Number(mid))?;
        let mid_id = get(&item, "id", "session.id")?;
        if strict_equals(&mid_id, id) {
            return Ok((true, mid));
        } else if less_than(&mid_id, id)? != plant::on("sh-search-reversed") {
            left = mid + 1.0;
        } else {
            right = mid - 1.0;
        }
    }
    Ok((false, left))
}

/// `resolveViewedTrimStart(messages)`.
fn resolve_viewed_trim_start(messages: &Value) -> Js {
    let length = to_number(&get(messages, "length", "messages.length")?);
    let mut keep_from = -1.0;
    let mut prompts = 0.0;
    let mut index = length - 1.0;
    while index >= 0.0 {
        let message = get_value_key_opt(messages, &Value::Number(index))?;
        // isUserMessage: `(typeof candidate.clientRole === "string" ? candidate.clientRole : message.role) === "user"`.
        let client_role = get(&message, "clientRole", "candidate.clientRole")?;
        let role = if matches!(client_role, Value::String(_)) && !plant::on("sh-client-role-ignored") {
            client_role
        } else {
            get(&message, "role", "message.role")?
        };
        if !role.is_str("user") {
            index -= 1.0;
            continue;
        }
        prompts += 1.0;
        let keep = if plant::on("sh-viewed-keep-one-more") {
            VIEWED_TRIM_KEEP_PROMPTS + 1.0
        } else {
            VIEWED_TRIM_KEEP_PROMPTS
        };
        let fits = prompts <= keep && length - index <= VIEWED_TRIM_MAX_RECORDS;
        if !fits {
            return Ok(Value::Number(if keep_from >= 0.0 { keep_from } else { index }));
        }
        keep_from = index;
        index -= 1.0;
    }
    Ok(Value::Number(0.0))
}

/// `base[key]` for a key that is a value: the engine's TypeError on `null` and `undefined`.
fn index(base: &Value, key: &Value, expression: &str) -> Js {
    if base.is_nullish() {
        return Err(crate::js::not_an_object(base, expression));
    }
    get_value_key_opt(base, key)
}

/// A plain value's `[...value]`.
fn list(value: &Value, expression: &str) -> Js<Vec<Value>> {
    iterate(value, expression)
}

// ------------------------------------------------------------------ the class

/// `new SessionHistory(options)`: the fields in the order the class makes them.
fn construct(args: &[Value]) -> Value {
    let history = Obj::new(Kind::Object(Proto::Class(Some(s("SessionHistory")))), Props::default());
    let this = Value::Object(history);
    for (key, value) in [
        ("options", arg(args, 0)),
        ("seen", new_map()),
        ("metadataInflight", new_map()),
        ("trimTimers", new_map()),
        ("materialization", new_map()),
        ("archivedOffloadTimers", new_map()),
        ("disposed", Value::Bool(false)),
    ] {
        set_field(&this, key, value);
    }
    this
}

/// `ensureRenderable(target, options = {})`: the async method's promise.
fn ensure_renderable(ctx: &mut Ctx<'_>, this: &Value, target: &Value, given: &Value) -> Js {
    let (this, target, given) = (this.clone(), target.clone(), given.clone());
    let task = promise::async_call(ctx, move |ctx, task| {
        let directory = get(&target, "directory", "target.directory")?;
        let session = get(&target, "sessionID", "target.sessionID")?;
        if !truthy(&directory) || !truthy(&session) || disposed(&this) {
            return Ok(Flow::Return(Value::Bool(false)));
        }
        let options = if matches!(given, Value::Undefined) { record(&[]) } else { given };
        let force = strict_equals(&get(&options, "force", "options.force")?, &Value::Bool(true));
        let reason = match get(&options, "reason", "options.reason")? {
            given if !given.is_nullish() => given,
            _ if force => text("force"),
            _ => text("reactive"),
        };
        if reason.is_str("selected") {
            ctx.port("markSessionNavigationLoaderStarted", &[session.clone(), directory.clone()])?;
        }
        let store = ensure_child(ctx, &this, &directory)?;
        touch(ctx, &this, &target, &store)?;
        schedule_background_trim(ctx, &this, &directory)?;
        let state = state_of(ctx, &store)?;
        let sessions = member(ctx, &state, "session")?;
        let (has_session, _) = binary_search(&sessions, &session)?;
        let key = key_for(&target)?;
        let mut metadata = map_get_opt(&field(&this, "metadataInflight"), &key, "this.metadataInflight")?;
        if (!has_session || force) && !truthy(&metadata) {
            metadata = Value::Object(start_metadata(ctx, &this, &target, &store, &reason)?);
        }
        let first = if metadata.is_nullish() {
            Value::Object(promise::promise_resolve(ctx, Value::Undefined)?)
        } else {
            metadata
        };
        let ensure_options = record(&[("force", Value::Bool(force)), ("reason", reason)]);
        let ensured = loader(ctx, &this, "ensure", &[target.clone(), ensure_options])?;
        let items = if plant::on("sh-metadata-not-awaited") {
            vec![ensured]
        } else {
            vec![first, ensured]
        };
        let all = promise::all(ctx, &items)?;
        let (this, target) = (this.clone(), target.clone());
        promise::await_value(ctx, task, Value::Object(all), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            outcome?;
            let snapshot = loader(ctx, &this, "getSnapshot", std::slice::from_ref(&target))?;
            let status = get(&snapshot, "status", "snapshot.status")?;
            Ok(Flow::Return(Value::Bool(!strict_equals(&status, &text("error")))))
        })
    })?;
    Ok(Value::Object(task))
}

/// `loadMore(target)`.
fn load_more(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js {
    let (this, target) = (this.clone(), target.clone());
    let task = promise::async_call(ctx, move |ctx, task| {
        let directory = get(&target, "directory", "target.directory")?;
        if !truthy(&directory) || !truthy(&get(&target, "sessionID", "target.sessionID")?) || disposed(&this) {
            return Ok(Flow::Return(Value::Undefined));
        }
        let store = ensure_child(ctx, &this, &directory)?;
        touch(ctx, &this, &target, &store)?;
        schedule_background_trim(ctx, &this, &get(&target, "directory", "target.directory")?)?;
        let snapshot = loader(ctx, &this, "getSnapshot", std::slice::from_ref(&target))?;
        if !truthy(&get(&snapshot, "resolved", "snapshot.resolved")?) {
            let options = record(&[("force", Value::Bool(true)), ("reason", text("force"))]);
            let ensured = ensure_renderable(ctx, &this, &target, &options)?;
            return promise::await_value(ctx, task, ensured, |_, outcome| {
                outcome?;
                Ok(Flow::Return(Value::Undefined))
            });
        }
        let older = loader(ctx, &this, "loadOlder", std::slice::from_ref(&target))?;
        promise::await_value(ctx, task, older, |_, outcome| {
            outcome?;
            Ok(Flow::Return(Value::Undefined))
        })
    })?;
    Ok(Value::Object(task))
}

/// `trimViewedSession(target)`.
fn trim_viewed_session(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js {
    let directory = get(target, "directory", "target.directory")?;
    if !truthy(&directory) || !truthy(&get(target, "sessionID", "target.sessionID")?) || disposed(this) {
        return Ok(Value::Bool(false));
    }
    let store = get_child(ctx, this, &directory)?;
    if !truthy(&store) {
        return Ok(Value::Bool(false));
    }
    let state = state_of(ctx, &store)?;
    let session = get(target, "sessionID", "target.sessionID")?;
    let protected = protected_ids(ctx, &state)?;
    if super::store::set_has(&protected, &session, "protectedIds")? {
        return Ok(Value::Bool(false));
    }
    // `state.revert_transaction[sessionID] || getEffectiveSessionRevertMessageID(state, sessionID)`
    let transactions = member(ctx, &state, "revert_transaction")?;
    if truthy(&index(&transactions, &session, "state.revert_transaction[sessionID]")?) {
        return Ok(Value::Bool(false));
    }
    if truthy(&effective_revert_message_id(ctx, &state, &session)?) {
        return Ok(Value::Bool(false));
    }
    if truthy(&loader(ctx, this, "hasOptimistic", std::slice::from_ref(target))?) {
        return Ok(Value::Bool(false));
    }
    let snapshot = loader(ctx, this, "getSnapshot", std::slice::from_ref(target))?;
    if get(&snapshot, "status", "snapshot.status")?.is_str("loading") {
        return Ok(Value::Bool(false));
    }
    let records = member(ctx, &state, "message")?;
    let messages = index(&records, &session, "state.message[sessionID]")?;
    let keep_from = if truthy(&messages) {
        to_number(&resolve_viewed_trim_start(&messages)?)
    } else {
        0.0
    };
    if !truthy(&messages) || keep_from <= 0.0 {
        return Ok(Value::Bool(false));
    }
    let anchor = get_value_key_opt(&messages, &Value::Number(keep_from))?;
    let anchor_id = get(&anchor, "id", "messages[keepFrom].id")?;
    if !truthy(&loader(ctx, this, "trimToTail", &[target.clone(), anchor_id])?) {
        return Ok(Value::Bool(false));
    }
    let part = Value::Object(spread(&member(ctx, &state, "part")?));
    let all = list(&messages, "messages")?;
    let cut = keep_from as usize;
    for message in all.iter().take(cut) {
        let id = to_property_key(&get(message, "id", "message.id")?)?;
        if let Value::Object(object) = &part {
            crate::js::delete(object, &id);
        }
    }
    let kept_from = if plant::on("sh-viewed-trim-off-by-one") { cut + 1 } else { cut };
    let kept = Value::Object(Obj::array(all.into_iter().skip(kept_from).collect()));
    let message = spread(&member(ctx, &state, "message")?);
    crate::js::set(&message, to_property_key(&session)?, kept);
    let patch = record(&[("message", Value::Object(message)), ("part", part)]);
    call_member(ctx, &store, "setState", &[patch])?;
    Ok(Value::Bool(true))
}

/// `getEffectiveSessionRevertMessageID(state, sessionID)` on a store's state (revert-transactions' code; each read of
/// the state a read effect).
fn effective_revert_message_id(ctx: &mut Ctx<'_>, state: &Value, session: &Value) -> Js {
    let transactions = member(ctx, state, "revert_transaction")?;
    let transaction = if transactions.is_nullish() {
        Value::Undefined
    } else {
        get_value_key_opt(&transactions, session)?
    };
    if truthy(&transaction) && !strict_equals(&get(&transaction, "status", "transaction.status")?, &text("failed")) {
        return get(&transaction, "messageID", "transaction.messageID");
    }
    let sessions = member(ctx, state, "session")?;
    let found = if sessions.is_nullish() {
        Value::Undefined
    } else {
        let mut found = Value::Undefined;
        for candidate in list(&sessions, "state.session")? {
            if strict_equals(&get(&candidate, "id", "candidate.id")?, session) {
                found = candidate;
                break;
            }
        }
        found
    };
    Ok(super::revert_transactions::get_session_revert_message_id(&found))
}

/// `prefetch(target)`.
fn prefetch(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js {
    let (this, target) = (this.clone(), target.clone());
    let task = promise::async_call(ctx, move |ctx, task| {
        let directory = get(&target, "directory", "target.directory")?;
        if !truthy(&directory) || !truthy(&get(&target, "sessionID", "target.sessionID")?) || disposed(&this) {
            return Ok(Flow::Return(Value::Undefined));
        }
        let fetched = loader(ctx, &this, "prefetch", std::slice::from_ref(&target))?;
        let (this, target) = (this.clone(), target.clone());
        promise::await_value(ctx, task, fetched, move |ctx, outcome| {
            outcome?;
            let directory = get(&target, "directory", "target.directory")?;
            let store = get_child(ctx, &this, &directory)?;
            if truthy(&store) {
                let snapshot = loader(ctx, &this, "getSnapshot", std::slice::from_ref(&target))?;
                if get(&snapshot, "status", "snapshot.status")?.is_str("ready") {
                    touch(ctx, &this, &target, &store)?;
                    schedule_background_trim(ctx, &this, &get(&target, "directory", "target.directory")?)?;
                }
            }
            Ok(Flow::Return(Value::Undefined))
        })
    })?;
    Ok(Value::Object(task))
}

/// `retireSession(target)`.
fn retire_session(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js<()> {
    let directory = get(target, "directory", "target.directory")?;
    let session = get(target, "sessionID", "target.sessionID")?;
    if !truthy(&directory) || !truthy(&session) {
        return Ok(());
    }
    let key = key_for(target)?;
    map_delete(&field(this, "metadataInflight"), &key, "this.metadataInflight")?;
    let seen = map_get_opt(&field(this, "seen"), &directory, "this.seen")?;
    if !seen.is_nullish() {
        set_delete(&seen, &session, "seen")?;
    }
    map_delete(&field(this, "materialization"), &key, "this.materialization")?;
    cancel_archived_offload(ctx, this, target)
}

/// `getMaterializationState(target)`: the state, or a fresh `unmaterialized` one (a clock read).
fn materialization_state(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js {
    let key = key_for(target)?;
    let known = map_get_opt(&field(this, "materialization"), &key, "this.materialization")?;
    if !known.is_nullish() {
        return Ok(known);
    }
    now_state(ctx, text("unmaterialized"), Value::Bool(false), None)
}

fn set_materialization_state(this: &Value, target: &Value, state: Value) -> Js<()> {
    let key = key_for(target)?;
    map_set(&field(this, "materialization"), key, state, "this.materialization")
}

/// `ensureFirstPage(target, options?)`.
fn ensure_first_page(ctx: &mut Ctx<'_>, this: &Value, target: &Value, given: &Value) -> Js {
    let (this, target, given) = (this.clone(), target.clone(), given.clone());
    let task = promise::async_call(ctx, move |ctx, task| {
        let directory = get(&target, "directory", "target.directory")?;
        if !truthy(&directory) || !truthy(&get(&target, "sessionID", "target.sessionID")?) || disposed(&this) {
            return Ok(Flow::Return(Value::Undefined));
        }
        let store = ensure_child(ctx, &this, &directory)?;
        let archived = get(&materialization_state(ctx, &this, &target)?, "archived", "state.archived")?;
        let hydrating = now_state(ctx, text("hydrating"), archived, None)?;
        set_materialization_state(&this, &target, hydrating)?;
        let force = if given.is_nullish() {
            Value::Undefined
        } else {
            get(&given, "force", "options.force")?
        };
        let options = record(&[("force", Value::Bool(truthy(&force)))]);
        let rendered = ensure_renderable(ctx, &this, &target, &options);
        let rendered = match rendered {
            Ok(rendered) => rendered,
            Err(error) => return first_page_failed(ctx, &this, &target, &store, &directory, error),
        };
        let (this, target) = (this.clone(), target.clone());
        promise::await_value(ctx, task, rendered, move |ctx, outcome| match outcome {
            Err(error) => first_page_failed(ctx, &this, &target, &store, &directory, error),
            Ok(ok) => {
                if !is_current(ctx, &this, &store, &directory)? {
                    return Ok(Flow::Return(Value::Undefined));
                }
                let archived = get(&materialization_state(ctx, &this, &target)?, "archived", "state.archived")?;
                if !truthy(&ok) {
                    let session = to_string(&get(&target, "sessionID", "target.sessionID")?)?;
                    let message = concat(&[&s("Failed to materialize session "), &session]);
                    let failed = now_state(ctx, text("error"), archived, Some(message.clone()))?;
                    set_materialization_state(&this, &target, failed)?;
                    return Err(product_error(message));
                }
                let level = if plant::on("sh-first-page-level") { "summaryOnly" } else { "firstPageLoaded" };
                let loaded = now_state(ctx, text(level), archived, None)?;
                set_materialization_state(&this, &target, loaded)?;
                Ok(Flow::Return(Value::Undefined))
            }
        })
    })?;
    Ok(Value::Object(task))
}

/// `isCurrent()`: `!this.disposed && this.options.childStores.getChild(target.directory) === store`.
fn is_current(ctx: &mut Ctx<'_>, this: &Value, store: &Value, directory: &Value) -> Js<bool> {
    if disposed(this) {
        return Ok(false);
    }
    Ok(strict_equals(&get_child(ctx, this, directory)?, store))
}

/// `ensureFirstPage`'s `catch (error)`: an error state while current, then the error thrown again.
fn first_page_failed(ctx: &mut Ctx<'_>, this: &Value, target: &Value, store: &Value, directory: &Value, error: Value) -> Js<Flow> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    if is_current(ctx, this, store, directory)? {
        let archived = get(&materialization_state(ctx, this, target)?, "archived", "state.archived")?;
        let is_error = matches!(&error, Value::Object(object) if matches!(object.borrow().kind, Kind::Error { .. }));
        let message = if is_error {
            get(&error, "message", "error.message")?
        } else {
            text("Session materialization failed")
        };
        let failed = now_state(ctx, text("error"), archived, Some(message))?;
        set_materialization_state(this, target, failed)?;
    }
    Err(error)
}

/// `markArchived(target)`.
fn mark_archived(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js<()> {
    if !truthy(&get(target, "sessionID", "target.sessionID")?) {
        return Ok(());
    }
    if !truthy(&get_child(ctx, this, &get(target, "directory", "target.directory")?)?) {
        return Ok(());
    }
    let current = materialization_state(ctx, this, target)?;
    let (level, error) = (get(&current, "level", "current.level")?, get(&current, "error", "current.error")?);
    let state = now_state(ctx, level, Value::Bool(true), Some(error))?;
    set_materialization_state(this, target, state)?;
    if plant::on("sh-archived-offload-unscheduled") {
        return Ok(());
    }
    schedule_archived_offload(ctx, this, target)
}

/// `markUnarchived(target)`.
fn mark_unarchived(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js<()> {
    if !truthy(&get(target, "sessionID", "target.sessionID")?) {
        return Ok(());
    }
    cancel_archived_offload(ctx, this, target)?;
    if !truthy(&get_child(ctx, this, &get(target, "directory", "target.directory")?)?) {
        return Ok(());
    }
    let current = materialization_state(ctx, this, target)?;
    let level = get(&current, "level", "current.level")?;
    let level = if level.is_str("summaryOnly") { text("unmaterialized") } else { level };
    let error = get(&current, "error", "current.error")?;
    let state = now_state(ctx, level, Value::Bool(false), Some(error))?;
    set_materialization_state(this, target, state)?;
    // `void this.ensureFirstPage(target).catch(() => undefined)`
    let Value::Object(started) = ensure_first_page(ctx, this, target, &Value::Undefined)? else {
        return Ok(());
    };
    let _ = promise::catch(ctx.jobs(), &started, Box::new(|_: &mut Ctx<'_>, _: Value| Ok(Value::Undefined)));
    Ok(())
}

/// `offloadArchivedSessionNow(target)`.
fn offload_archived_now(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js<()> {
    cancel_archived_offload(ctx, this, target)?;
    offload_history(ctx, this, target)?;
    if truthy(&get_child(ctx, this, &get(target, "directory", "target.directory")?)?) {
        let state = now_state(ctx, text("summaryOnly"), Value::Bool(true), None)?;
        set_materialization_state(this, target, state)?;
    }
    Ok(())
}

/// `offloadHistory(target)`: `this.evict(target.directory, [target.sessionID])`.
fn offload_history(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js<()> {
    let directory = get(target, "directory", "target.directory")?;
    let session = get(target, "sessionID", "target.sessionID")?;
    evict(ctx, this, &directory, &[session])
}

/// `cancelArchivedOffload(target)`.
fn cancel_archived_offload(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js<()> {
    let key = key_for(target)?;
    let timers = field(this, "archivedOffloadTimers");
    let timer = map_get_opt(&timers, &key, "this.archivedOffloadTimers")?;
    if !truthy(&timer) {
        return Ok(());
    }
    ctx.clear_timer(&timer)?;
    map_delete(&timers, &key, "this.archivedOffloadTimers")?;
    Ok(())
}

/// `deletePrefixed(map, prefix, onDelete?)`: every key that starts with `prefix`, in the Map's order.
fn delete_prefixed(ctx: &mut Ctx<'_>, map: &Value, prefix: &[u16], clear: bool) -> Js<()> {
    for (key, value) in map_entries(map, "map")? {
        let Value::String(name) = &key else {
            return Err(crate::js::error("TypeError", "client-engine: key.startsWith is not a function"));
        };
        if !name.starts_with(prefix) {
            continue;
        }
        if clear {
            ctx.clear_timer(&value)?;
        }
        map_delete(map, &key, "map")?;
    }
    Ok(())
}

/// `releaseDirectory(directory)`.
fn release_directory(ctx: &mut Ctx<'_>, this: &Value, directory: &Value) -> Js<()> {
    if !truthy(directory) {
        return Ok(());
    }
    let prefix: Vec<u16> = [&to_string(directory)?[..], &s("\n")[..]].concat();
    delete_prefixed(ctx, &field(this, "metadataInflight"), &prefix, false)?;
    delete_prefixed(ctx, &field(this, "materialization"), &prefix, false)?;
    delete_prefixed(ctx, &field(this, "archivedOffloadTimers"), &prefix, !plant::on("sh-release-timers-kept"))?;
    map_delete(&field(this, "seen"), directory, "this.seen")?;
    let trims = field(this, "trimTimers");
    let trim = map_get_opt(&trims, directory, "this.trimTimers")?;
    if truthy(&trim) {
        ctx.clear_timer(&trim)?;
    }
    map_delete(&trims, directory, "this.trimTimers")?;
    Ok(())
}

/// `dispose()`.
fn dispose(ctx: &mut Ctx<'_>, this: &Value) -> Js<()> {
    set_field(this, "disposed", Value::Bool(true));
    for name in ["trimTimers", "archivedOffloadTimers"] {
        for (_, timer) in map_entries(&field(this, name), name)? {
            ctx.clear_timer(&timer)?;
        }
    }
    for name in ["trimTimers", "archivedOffloadTimers", "metadataInflight", "materialization", "seen"] {
        clear_map(&field(this, name))?;
    }
    Ok(())
}

fn clear_map(map: &Value) -> Js<()> {
    for (key, _) in map_entries(map, "map")? {
        map_delete(map, &key, "map")?;
    }
    Ok(())
}

/// `getRetainedCountsForTest(directory)`.
fn retained_counts(this: &Value, directory: &Value) -> Js {
    let prefix: Vec<u16> = [&to_string(directory)?[..], &s("\n")[..]].concat();
    let count = |name: &str| -> Js<f64> {
        let mut count = 0.0;
        for (key, _) in map_entries(&field(this, name), name)? {
            if matches!(&key, Value::String(text) if text.starts_with(&prefix)) {
                count += 1.0;
            }
        }
        Ok(count)
    };
    let seen = map_get_opt(&field(this, "seen"), directory, "this.seen")?;
    let seen = if seen.is_nullish() { 0.0 } else { map_size_of_set(&seen)? };
    let trims = if map_has(&field(this, "trimTimers"), directory, "this.trimTimers")? {
        1.0
    } else {
        0.0
    };
    Ok(record(&[
        ("seen", Value::Number(seen)),
        ("metadata", Value::Number(count("metadataInflight")?)),
        ("states", Value::Number(count("materialization")?)),
        ("timers", Value::Number(count("archivedOffloadTimers")? + trims)),
    ]))
}

/// A Set's `size`.
fn map_size_of_set(set: &Value) -> Js<f64> {
    Ok(list(set, "set")?.len() as f64)
}

/// `scheduleArchivedOffload(target)`.
fn schedule_archived_offload(ctx: &mut Ctx<'_>, this: &Value, target: &Value) -> Js<()> {
    let directory = get(target, "directory", "target.directory")?;
    let store = get_child(ctx, this, &directory)?;
    if !truthy(&store) {
        return Ok(());
    }
    cancel_archived_offload(ctx, this, target)?;
    let key = key_for(target)?;
    let handle = Rc::new(RefCell::new(Value::Undefined));
    let callback = {
        let (this, target, key, handle) = (this.clone(), target.clone(), key.clone(), handle.clone());
        promise::closure(
            "",
            Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
                let timers = field(&this, "archivedOffloadTimers");
                let timer = handle.borrow().clone();
                if !strict_equals(&map_get_opt(&timers, &key, "this.archivedOffloadTimers")?, &timer) {
                    return Ok(Value::Undefined);
                }
                map_delete(&timers, &key, "this.archivedOffloadTimers")?;
                if disposed(&this) || !strict_equals(&get_child(ctx, &this, &directory)?, &store) {
                    return Ok(Value::Undefined);
                }
                offload_history(ctx, &this, &target)?;
                let state = now_state(ctx, text("summaryOnly"), Value::Bool(true), None)?;
                set_materialization_state(&this, &target, state)?;
                Ok(Value::Undefined)
            }),
        )
    };
    let ttl = if plant::on("sh-archived-ttl-short") {
        ARCHIVED_OFFLOAD_TTL_MS / 2.0
    } else {
        ARCHIVED_OFFLOAD_TTL_MS
    };
    let timer = ctx.set_timer(&callback, &[], &Value::Number(ttl), false)?;
    *handle.borrow_mut() = timer.clone();
    // `(timer as { unref?: () => void }).unref?.()`: no observable.
    map_set(&field(this, "archivedOffloadTimers"), key, timer, "this.archivedOffloadTimers")
}

/// `startMetadata(target, store, reason)`: the metadata promise, held in `metadataInflight`.
fn start_metadata(ctx: &mut Ctx<'_>, this: &Value, target: &Value, store: &Value, reason: &Value) -> Js<Obj> {
    let key = key_for(target)?;
    let event = record(&[("operation", text("session.metadata")), ("caller", reason.clone())]);
    let finish = ctx.port("startSessionLoadPerformanceEvent", &[event])?;
    let directory = get(target, "directory", "target.directory")?;
    let get_sdk = option_of(this, "getSdk");
    let sdk = ctx.call(&get_sdk, std::slice::from_ref(&directory), "this.options.getSdk")?;
    let session = get(target, "sessionID", "target.sessionID")?;
    let retried = retry(ctx, &sdk, &session)?;
    let held = Rc::new(RefCell::new(Value::Undefined));
    let handled = {
        let (this, target, store, key, finish, held, directory) = (
            this.clone(),
            target.clone(),
            store.clone(),
            key.clone(),
            finish.clone(),
            held.clone(),
            directory.clone(),
        );
        promise::then(
            ctx.jobs(),
            &retried,
            Some(Box::new(move |ctx: &mut Ctx<'_>, response: Value| {
                metadata_arrived(ctx, &this, &target, &store, &key, &finish, &held, &directory, response)
            })),
            None,
        )
    };
    let caught = {
        let finish = finish.clone();
        promise::catch(
            ctx.jobs(),
            &handled,
            Box::new(move |ctx: &mut Ctx<'_>, _error: Value| {
                ctx.call(&finish, &[text("error")], "finishMetadata")?;
                // console.error("[sync] failed to fetch session", ...): no observable of the recording's.
                Ok(Value::Undefined)
            }),
        )
    };
    let cleanup = {
        let (this, key, held) = (this.clone(), key.clone(), held.clone());
        Rc::new(move |_: &mut Ctx<'_>| {
            let inflight = field(&this, "metadataInflight");
            if strict_equals(&map_get_opt(&inflight, &key, "this.metadataInflight")?, &held.borrow()) && !plant::on("sh-metadata-kept") {
                map_delete(&inflight, &key, "this.metadataInflight")?;
            }
            Ok(Value::Undefined)
        })
    };
    let promise = promise::finally_by_engine(ctx.jobs(), &caught, cleanup, "session-history.startMetadata");
    *held.borrow_mut() = Value::Object(promise.clone());
    map_set(&field(this, "metadataInflight"), key, Value::Object(promise.clone()), "this.metadataInflight")?;
    Ok(promise)
}

/// The metadata answer's handler (`.then((response) => { ... })`).
#[allow(clippy::too_many_arguments)]
fn metadata_arrived(
    ctx: &mut Ctx<'_>,
    this: &Value,
    target: &Value,
    store: &Value,
    key: &Value,
    finish: &Value,
    held: &Rc<RefCell<Value>>,
    directory: &Value,
    response: Value,
) -> Js {
    let result = super::display_session::call(ctx, "decodeDisplaySession", &[response]).unwrap_or(Ok(Value::Undefined))?;
    let stale = disposed(this)
        || !strict_equals(&map_get_opt(&field(this, "metadataInflight"), key, "this.metadataInflight")?, &held.borrow())
        || !strict_equals(&get_child(ctx, this, directory)?, store)
        || !truthy(&result);
    if stale && !plant::on("sh-stale-metadata-published") {
        ctx.call(finish, &[text("stale")], "finishMetadata")?;
        return Ok(Value::Undefined);
    }
    let state = state_of(ctx, store)?;
    let mut sessions = list(&member(ctx, &state, "session")?, "state.session")?;
    let session = get(target, "sessionID", "target.sessionID")?;
    let (found, position) = binary_search(&Value::Object(Obj::array(sessions.clone())), &session)?;
    let records = member(ctx, &state, "message")?;
    let cached = index(&records, &session, "state.message[target.sessionID]")?;
    // normalizeChatOwnedDiffSummary(result, cachedMessages) is stripUntrustedSessionDiffSummary(result) (sessionDiffStats).
    let _ = truthy(&cached);
    let normalized = super::session_diff_stats::strip_untrusted_session_diff_summary(&result)?;
    let at = position as usize;
    if found {
        let current = sessions[at].clone();
        let titled =
            super::session_titles::call(ctx, "mergeSessionPreservingMeaningfulTitle", &[current.clone(), normalized]).unwrap_or(Ok(Value::Undefined))?;
        let merged = super::session_recency::call(ctx, "mergeSessionLifecycle", &[current, titled]).unwrap_or(Ok(Value::Undefined))?;
        sessions[at] = merged;
    } else if plant::on("sh-metadata-appended") {
        sessions.push(normalized);
    } else {
        sessions.insert(at.min(sessions.len()), normalized);
    }
    let patch = record(&[("session", Value::Object(Obj::array(sessions)))]);
    call_member(ctx, store, "setState", &[patch])?;
    ctx.call(finish, &[text("complete")], "finishMetadata")?;
    Ok(Value::Undefined)
}

/// What `retry`'s task and its continuations share.
struct Retry {
    sdk: Value,
    session: Value,
    task: Obj,
    last_error: RefCell<Value>,
}

/// `retry(() => sdk.session.get({ sessionID }).then((response) => unwrapSdkResult(response, "session.get")))`.
fn retry(ctx: &mut Ctx<'_>, sdk: &Value, session: &Value) -> Js<Obj> {
    let (sdk, session) = (sdk.clone(), session.clone());
    promise::async_call(ctx, move |ctx, task| {
        let state = Rc::new(Retry {
            sdk,
            session,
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
    let called = (|| -> Js {
        let api = member(ctx, &state.sdk, "session")?;
        let request = record(&[("sessionID", state.session.clone())]);
        let answer = call_member(ctx, &api, "get", &[request])?;
        let Some(answer) = promise::as_promise(&answer) else {
            return Err(ctx.refuse("sdk.session.get answered with no promise".into()));
        };
        let unwrapped = promise::then(
            ctx.jobs(),
            &answer,
            Some(Box::new(|_: &mut Ctx<'_>, response: Value| {
                super::message_fetch::unwrap_sdk_result_named(&response, &text("session.get"))
            })),
            None,
        );
        Ok(Value::Object(unwrapped))
    })();
    let value = match called {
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
/// (`await new Promise((resolve) => setTimeout(resolve, wait))`) and the next attempt.
fn caught(ctx: &mut Ctx<'_>, state: &Rc<Retry>, at: u32, error: Value) -> Js<Flow> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    *state.last_error.borrow_mut() = error.clone();
    let transient = super::directory_bootstrap_request::is_transient_error(&error)?;
    if at == ATTEMPTS - 1 || !transient || plant::on("sh-retry-never") {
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

/// `touch(target, store)`: the history budget's touch, then the LRU eviction within the directory.
fn touch(ctx: &mut Ctx<'_>, this: &Value, target: &Value, store: &Value) -> Js<()> {
    let directory = get(target, "directory", "target.directory")?;
    let session = get(target, "sessionID", "target.sessionID")?;
    let budget = member(ctx, &option_of(this, "childStores"), "historyBudget")?;
    call_member(ctx, &budget, "touch", &[directory.clone(), session.clone()])?;
    let seen = seen_for(ctx, this, &directory)?;
    let state = state_of(ctx, store)?;
    let preserve = protected_ids(ctx, &state)?;
    let limit = if plant::on("sh-cache-limit-small") { 1.0 } else { SESSION_CACHE_LIMIT };
    let input = record(&[("seen", seen), ("keep", session), ("limit", Value::Number(limit)), ("preserve", preserve)]);
    let stale = super::session_cache::pick_session_cache_evictions(&input)?;
    evict(ctx, this, &directory, &list(&stale, "stale")?)
}

/// `seenFor(directory)`: the directory's Set, moved last in the LRU; past `MAX_SEEN_DIRS` the oldest directory's caches
/// are evicted.
fn seen_for(ctx: &mut Ctx<'_>, this: &Value, directory: &Value) -> Js {
    let seen = field(this, "seen");
    let existing = map_get_opt(&seen, directory, "this.seen")?;
    if truthy(&existing) {
        map_delete(&seen, directory, "this.seen")?;
        map_set(&seen, directory.clone(), existing.clone(), "this.seen")?;
        return Ok(existing);
    }
    let created = new_set();
    map_set(&seen, directory.clone(), created.clone(), "this.seen")?;
    while map_size(&seen, "this.seen")? > MAX_SEEN_DIRS {
        let Some((first, sessions)) = map_entries(&seen, "this.seen")?.into_iter().next() else {
            break;
        };
        if !truthy(&first) {
            break;
        }
        let stale = if sessions.is_nullish() { Vec::new() } else { list(&sessions, "seen")? };
        map_delete(&seen, &first, "this.seen")?;
        evict(ctx, this, &first, &stale)?;
    }
    Ok(created)
}

/// `evict(directory, sessionIDs)`: the transcript caches dropped from an existing store only, pending loads fenced.
fn evict(ctx: &mut Ctx<'_>, this: &Value, directory: &Value, sessions: &[Value]) -> Js<()> {
    if !truthy(directory) || sessions.is_empty() {
        return Ok(());
    }
    for session in sessions {
        let key = key_for(&target_of(directory, session))?;
        map_delete(&field(this, "metadataInflight"), &key, "this.metadataInflight")?;
    }
    let store = get_child(ctx, this, directory)?;
    if truthy(&store) {
        let current = state_of(ctx, &store)?;
        let mut draft = Vec::new();
        for key in [
            "message",
            "part",
            "session_status",
            "session_diff",
            "todo",
            "permission",
            "question",
            "revert_transaction",
        ] {
            draft.push((key, Value::Object(spread(&member(ctx, &current, key)?))));
        }
        let draft = record(&draft);
        if !plant::on("sh-evict-drops-nothing") {
            super::child_store::drop_session_caches(&draft, sessions)?;
        }
        let transactions = get(&draft, "revert_transaction", "draft.revert_transaction")?;
        for session in sessions {
            if let Value::Object(object) = &transactions {
                crate::js::delete(object, &to_property_key(session)?);
            }
        }
        call_member(ctx, &store, "setState", &[draft])?;
    }
    if plant::on("sh-evict-loader-kept") {
        return Ok(());
    }
    for session in sessions {
        loader(ctx, this, "invalidateSession", &[target_of(directory, session)])?;
    }
    Ok(())
}

/// `scheduleBackgroundTrim(directory)`: the debounced trim timer, re-armed.
fn schedule_background_trim(ctx: &mut Ctx<'_>, this: &Value, directory: &Value) -> Js<()> {
    let trims = field(this, "trimTimers");
    let existing = map_get_opt(&trims, directory, "this.trimTimers")?;
    if truthy(&existing) && !plant::on("sh-trim-timer-not-cleared") {
        ctx.clear_timer(&existing)?;
    }
    let callback = {
        let (this, directory) = (this.clone(), directory.clone());
        promise::closure(
            "",
            Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
                map_delete(&field(&this, "trimTimers"), &directory, "this.trimTimers")?;
                if disposed(&this) {
                    return Ok(Value::Undefined);
                }
                // `void this.runBackgroundTrim(directory).catch(() => {})`
                let trimmed = run_background_trim(ctx, &this, &directory)?;
                let _ = promise::catch(ctx.jobs(), &trimmed, Box::new(|_: &mut Ctx<'_>, _: Value| Ok(Value::Undefined)));
                Ok(Value::Undefined)
            }),
        )
    };
    let timer = ctx.set_timer(&callback, &[], &Value::Number(BACKGROUND_TRIM_DEBOUNCE_MS), false)?;
    map_set(&trims, directory.clone(), timer, "this.trimTimers")
}

/// `runBackgroundTrim(directory)`: returns at once when the directory has no store; the rest begins with
/// `await import("./session-ui-store")`, a dynamic import this engine does not reproduce (refused; no recorded case
/// reaches it).
fn run_background_trim(ctx: &mut Ctx<'_>, this: &Value, directory: &Value) -> Js<Obj> {
    let (this, directory) = (this.clone(), directory.clone());
    promise::async_call(ctx, move |ctx, _task| {
        let store = get_child(ctx, &this, &directory)?;
        if !truthy(&store) {
            return Ok(Flow::Return(Value::Undefined));
        }
        Err(ctx.refuse("runBackgroundTrim's dynamic import of ./session-ui-store".into()))
    })
}

// ------------------------------------------------------------------ the unit

/// A unit: the histories it made and the functions it handed out for their methods.
pub struct SessionHistory {
    histories: HashSet<u64>,
    methods: HashMap<(u64, &'static str), Obj>,
    functions: HashMap<u64, (Obj, &'static str)>,
}

/// A fresh unit.
pub fn instance() -> Box<dyn Instance> {
    Box::new(SessionHistory {
        histories: HashSet::new(),
        methods: HashMap::new(),
        functions: HashMap::new(),
    })
}

impl SessionHistory {
    fn run(&mut self, ctx: &mut Ctx<'_>, holder: &Obj, name: &str, args: &[Value]) -> Js {
        let this = Value::Object(holder.clone());
        let a = |index: usize| arg(args, index);
        let done = |result: Js<()>| result.map(|()| Value::Undefined);
        match name {
            "activate" => {
                set_field(&this, "disposed", Value::Bool(false));
                Ok(Value::Undefined)
            }
            "ensureRenderable" => ensure_renderable(ctx, &this, &a(0), &a(1)),
            "loadMore" => load_more(ctx, &this, &a(0)),
            "hasMore" => {
                let snapshot = loader(ctx, &this, "getSnapshot", &[a(0)])?;
                if truthy(&get(&snapshot, "complete", "state.complete")?) {
                    return Ok(Value::Bool(false));
                }
                let cursor = get(&snapshot, "cursor", "state.cursor")?;
                let more = truthy(&cursor) || truthy(&get(&snapshot, "tailAnchorMessageID", "state.tailAnchorMessageID")?);
                Ok(Value::Bool(more))
            }
            "trimViewedSession" => trim_viewed_session(ctx, &this, &a(0)),
            "isLoading" => {
                let snapshot = loader(ctx, &this, "getSnapshot", &[a(0)])?;
                Ok(Value::Bool(get(&snapshot, "status", "state.status")?.is_str("loading")))
            }
            "hasPaginationMetadata" => {
                let snapshot = loader(ctx, &this, "getSnapshot", &[a(0)])?;
                get(&snapshot, "resolved", "state.resolved")
            }
            "prefetch" => prefetch(ctx, &this, &a(0)),
            "optimisticAdd" => done(loader(ctx, &this, "optimisticAdd", &[a(0)]).map(|_| ())),
            "optimisticRemove" => done(loader(ctx, &this, "optimisticRemove", &[a(0)]).map(|_| ())),
            "offloadHistory" => done(offload_history(ctx, &this, &a(0))),
            "retireSession" => done(retire_session(ctx, &this, &a(0))),
            "getMaterializationState" => materialization_state(ctx, &this, &a(0)),
            "ensureFirstPage" => ensure_first_page(ctx, &this, &a(0), &a(1)),
            "markArchived" => done(mark_archived(ctx, &this, &a(0))),
            "markUnarchived" => done(mark_unarchived(ctx, &this, &a(0))),
            "offloadArchivedSessionNow" => done(offload_archived_now(ctx, &this, &a(0))),
            "cancelArchivedOffload" => done(cancel_archived_offload(ctx, &this, &a(0))),
            "releaseDirectory" => done(release_directory(ctx, &this, &a(0))),
            "dispose" => done(dispose(ctx, &this)),
            "getRetainedCountsForTest" => retained_counts(&this, &a(0)),
            "setMaterializationState" => done(set_materialization_state(&this, &a(0), a(1))),
            "scheduleArchivedOffload" => done(schedule_archived_offload(ctx, &this, &a(0))),
            "startMetadata" => start_metadata(ctx, &this, &a(0), &a(1), &a(2)).map(Value::Object),
            "touch" => done(touch(ctx, &this, &a(0), &a(1))),
            "seenFor" => seen_for(ctx, &this, &a(0)),
            "evict" => {
                let sessions = list(&a(1), "sessionIDs")?;
                done(evict(ctx, &this, &a(0), &sessions))
            }
            "scheduleBackgroundTrim" => done(schedule_background_trim(ctx, &this, &a(0))),
            "runBackgroundTrim" => run_background_trim(ctx, &this, &a(0)).map(Value::Object),
            _ => Err(ctx.refuse(format!("SessionHistory has no method {name}"))),
        }
    }
}

impl Instance for SessionHistory {
    fn call(&mut self, _ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        Some(match export {
            "resolveViewedTrimStart" => resolve_viewed_trim_start(&arg(args, 0)),
            "SessionHistory" => Err(crate::js::error(
                "TypeError",
                "client-engine: Class constructor SessionHistory cannot be invoked without 'new'",
            )),
            _ => return None,
        })
    }

    fn construct(&mut self, _ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        (export == "SessionHistory").then(|| {
            let made = construct(args);
            if let Value::Object(object) = &made {
                self.histories.insert(object.id());
            }
            Ok(made)
        })
    }

    fn method(&mut self, holder: &Obj, key: &str) -> Option<Value> {
        if !self.histories.contains(&holder.id()) {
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
}
