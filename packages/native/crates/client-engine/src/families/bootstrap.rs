//! `packages/ui/src/sync/bootstrap.ts` (family `bootstrap`, package C9): the global bootstrap, the per-directory
//! bootstrap and the question snapshot. Inlined, as the port map says: `retry` of `sync/retry.ts` (its backoff timers
//! are this family's; `isTransientError` is `directory_bootstrap_request`'s), `parseStartupHealth` of
//! `lib/startup/health.ts` (the part the bootstrap reads: `startup.state` and `startup.code`; `parseArtifactDiagnostic`
//! makes no observable, throws nothing and feeds only `startup.diagnostic`, which nothing here reads, so it is left
//! out) and `requestSignature`. Ports: the injected SDK (a port object whose answers with behaviour are port objects a
//! microtask later), the caller's `set`, `getState` (plain answers) and `loadSessions`, the global `fetch` of
//! `/health` (wrapped answers: the response is a port object, `ok` a read, `json()` a port call), and the module
//! ports `directoryBootstrapRequest` (each directory request is handed to it with a work function this engine made),
//! `filterSessionStatusSnapshotThroughAbortGuard` and `settleStreamingSessions`.
//!
//! Each `await` is one `promise::await_value`, `.then` on a port's promise `promise::then`, `Promise.allSettled`
//! `promise::all_settled`, `Promise.resolve` `promise::promise_resolve`, `new Promise` `promise::construct`; every
//! async function (the three exports, `retry`, the permission snapshot) is one task (`promise::async_call`). Member
//! reads go through `Ctx::member` in the source's order, so a read the TypeScript makes twice on a port object (an
//! answer's `error`, `data`) is two read effects; on plain data they make none.
//!
//! `AbortSignal.timeout(4000)` is a signal that never aborts here: the platform's timeout timer is no `setTimeout`
//! (the recorder sees no effect of it), and a case runs in far less than its 4 s; only the signal itself, in the
//! fetch's arguments, is observable.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Str, Value, error, get, is_object, less_than, own_keys, s, strict_equals, to_string, truthy};
use crate::plant;
use crate::promise::{self, Flow, Handler, Outcome};
use crate::signal;

use super::directory_bootstrap_request::is_transient_error;
use super::store::record;
use super::{Injected, arg};

pub const EXPORTS: &[&str] = &["bootstrapDirectory", "bootstrapGlobal", "syncQuestionSnapshot"];

/// The module ports the port map gives the family, by export.
pub const PORTS: &[&str] = &[
    "directoryBootstrapRequest",
    "filterSessionStatusSnapshotThroughAbortGuard",
    "settleStreamingSessions",
];

const fn injected(entry: &'static str, arg: usize, key: Option<&'static str>, name: &'static str) -> Injected {
    Injected {
        entry,
        member: None,
        arg,
        key,
        name,
        only_function: false,
        collections: false,
    }
}

/// The SDK, the caller's `set`, `getState` and `loadSessions` (the port map's injected items).
pub const INJECTED: &[Injected] = &[
    injected("bootstrapGlobal", 0, None, "sdk"),
    injected("bootstrapGlobal", 1, None, "set"),
    injected("bootstrapDirectory", 0, Some("sdk"), "sdk"),
    injected("bootstrapDirectory", 0, Some("getState"), "getState"),
    injected("bootstrapDirectory", 0, Some("set"), "set"),
    injected("bootstrapDirectory", 0, Some("loadSessions"), "loadSessions"),
    injected("syncQuestionSnapshot", 0, Some("sdk"), "sdk"),
    injected("syncQuestionSnapshot", 0, Some("getState"), "getState"),
    injected("syncQuestionSnapshot", 0, Some("set"), "set"),
];

const QUESTION_PARTIAL_HEADER: &str = "x-devryan-question-partial";
/// `retry`'s defaults (`attempts = 3, delay = 500, factor = 2, maxDelay = 10000, retryIf = isTransientError`).
const ATTEMPTS: u32 = 3;
const DELAY_MS: f64 = 500.0;
const FACTOR: f64 = 2.0;
const MAX_DELAY_MS: f64 = 10_000.0;

// ------------------------------------------------------------------ small JavaScript helpers

/// Whether the value is a port object (its members are reads of the recording, never data of this engine).
fn is_port(value: &Value) -> bool {
    matches!(value, Value::Object(object) if matches!(object.borrow().kind, Kind::Port(_)))
}

/// `value instanceof Error`.
fn is_error(value: &Value) -> bool {
    matches!(value, Value::Object(object) if matches!(object.borrow().kind, Kind::Error { .. }))
}

/// `base.key(...args)`: the member read (an effect on a port object), then the call.
fn call_member(ctx: &mut Ctx<'_>, base: &Value, key: &str, args: &[Value], expression: &str) -> Js {
    let function = ctx.member(base, key, expression)?;
    ctx.call(&function, args, expression)
}

/// `base?.key`: `undefined` for a nullish base, else the member read.
fn opt_member(ctx: &mut Ctx<'_>, base: &Value, key: &str, expression: &str) -> Js {
    if base.is_nullish() {
        return Ok(Value::Undefined);
    }
    ctx.member(base, key, expression)
}

/// `String(value)`: a port object's conversion would run code of the recording's, which this engine does not have.
fn string_of(ctx: &mut Ctx<'_>, value: &Value) -> Js<Str> {
    if is_port(value) {
        return Err(ctx.refuse("String() of a port object".into()));
    }
    to_string(value)
}

/// `error instanceof Error ? error.message : String(error)`.
fn error_message(ctx: &mut Ctx<'_>, error: &Value) -> Js {
    if is_error(error) {
        return get(error, "message", "error.message");
    }
    Ok(Value::String(string_of(ctx, error)?))
}

/// `new Error(message)`, with an own `status` when one is given (`err.status = status`).
fn new_error(message: Str, status: Option<Value>) -> Value {
    let mut props = Props::default();
    if let Some(status) = status {
        props.set(s("status"), status);
    }
    Value::Object(Obj::new(
        Kind::Error {
            class: s("Error"),
            name: s("Error"),
            message,
            cause: None,
        },
        props,
    ))
}

fn concat(parts: &[&[u16]]) -> Str {
    parts.concat().into()
}

/// `` `${status ? ` (${status})` : ""}` ``.
fn status_part(status: &Value) -> Js<Str> {
    if truthy(status) {
        return Ok(concat(&[&s(" ("), &to_string(status)?, &s(")")]));
    }
    Ok(s(""))
}

/// `promise.then(onFulfilled, onRejected)` on what a call returned: a native promise's derived promise; a port object
/// would make `then` a read of the recording's (refused); anything else has no `then` (the engine's TypeError).
fn then_of(ctx: &mut Ctx<'_>, value: &Value, on_fulfilled: Handler, on_rejected: Option<Handler>, expression: &str) -> Js {
    if let Some(promise) = promise::as_promise(value) {
        if promise.borrow().props.has(&s("then")) {
            return Err(ctx.refuse(format!("{expression}.then is a member the module replaced")));
        }
        return Ok(Value::Object(promise::then(ctx.jobs(), &promise, Some(on_fulfilled), on_rejected)));
    }
    if is_port(value) {
        return Err(ctx.refuse(format!("{expression}.then of a port object")));
    }
    Err(error("TypeError", &format!("client-engine: {expression}.then is not a function")))
}

/// `cmp(a, b)`: `a < b ? -1 : a > b ? 1 : 0`.
fn cmp(a: &Value, b: &Value) -> Js<f64> {
    if less_than(a, b)? {
        return Ok(-1.0);
    }
    if less_than(b, a)? {
        return Ok(1.0);
    }
    Ok(0.0)
}

/// The elements `filter`, `map`, `reduce` and `find` visit (an array's present elements, in index order); a port
/// object's methods are the recording's (refused); anything else has no such method (the engine's TypeError).
fn elements(ctx: &mut Ctx<'_>, value: &Value, expression: &str) -> Js<Vec<Value>> {
    if let Value::Object(object) = value {
        if let Some(present) = object.present_elements() {
            return Ok(present);
        }
        if is_port(value) {
            return Err(ctx.refuse(format!("{expression} is a port object, whose array methods this engine does not have")));
        }
    }
    Err(error("TypeError", &format!("client-engine: {expression} has no array method")))
}

/// `Object.keys(value)` (`Object.entries` takes the same keys): an object's own enumerable keys; a string's indices;
/// nothing for another primitive; `null` and `undefined` are the engine's TypeError.
fn object_keys(ctx: &mut Ctx<'_>, value: &Value, expression: &str) -> Js<Vec<Str>> {
    match value {
        Value::Undefined | Value::Null => Err(error(
            "TypeError",
            &format!("client-engine: Object.keys of {expression}, which is null or undefined"),
        )),
        Value::Object(object) => {
            if is_port(value) {
                return Err(ctx.refuse(format!("Object.keys of a port object ({expression})")));
            }
            Ok(own_keys(object))
        }
        Value::String(text) => Ok((0..text.len()).map(|index| s(&index.to_string())).collect()),
        _ => Ok(Vec::new()),
    }
}

/// `value[key]` for a computed key on data (`undefined` past what the value holds; the engine's TypeError on null).
fn index(value: &Value, key: &[u16], expression: &str) -> Js {
    crate::js::get_key(value, key, expression)
}

/// `Object.hasOwn(object, key)`.
fn has_own(object: &Value, key: &Value) -> Js<bool> {
    let key = crate::js::to_property_key(key)?;
    let Value::Object(object) = object else {
        return Err(error("TypeError", "client-engine: Object.hasOwn of no object"));
    };
    let data = object.borrow();
    if let Kind::Array { elements, .. } = &data.kind {
        if key.iter().copied().eq("length".encode_utf16()) {
            return Ok(true);
        }
        if let Some(at) = crate::js::array_index(&key) {
            return Ok(elements.has(at));
        }
    }
    Ok(data.props.has(&key))
}

/// The JavaScript `signal` an entry was given: `None` for `undefined` (every `signal?.` short-circuits); a signal
/// object; anything else is no AbortSignal this engine has (refused).
fn given_signal(ctx: &mut Ctx<'_>, value: &Value) -> Js<Option<Obj>> {
    if matches!(value, Value::Undefined) {
        return Ok(None);
    }
    match signal::as_signal(value) {
        Some(signal) => Ok(Some(signal)),
        None => Err(ctx.refuse("a bootstrap signal that is no AbortSignal".into())),
    }
}

/// `signal?.aborted` for a signal value read off the input (`undefined`, or an AbortSignal).
fn signal_aborted(ctx: &mut Ctx<'_>, value: &Value) -> Js<bool> {
    if value.is_nullish() {
        return Ok(false);
    }
    match signal::as_signal(value) {
        Some(signal) => Ok(signal::aborted(&signal)),
        None => Err(ctx.refuse("a bootstrap signal that is no AbortSignal".into())),
    }
}

// ------------------------------------------------------------------ unwrap, groupBySession, projectID, requestSignature

/// `unwrap(result, name)`: the SDK's `{ data, error, response }` made an Error (with its status) or its data.
fn unwrap(ctx: &mut Ctx<'_>, result: &Value, name: &str) -> Js {
    let first = ctx.member(result, "error", "result.error")?;
    if truthy(&first) {
        let raw = ctx.member(result, "error", "result.error")?;
        let response = ctx.member(result, "response", "result.response")?;
        let status = opt_member(ctx, &response, "status", "result.response?.status")?;
        // `typeof rawError === "object" && rawError !== null && "message" in rawError`
        let message = if is_object(&raw) {
            if is_port(&raw) {
                return Err(ctx.refuse("`\"message\" in` a port object".into()));
            }
            let Value::Object(object) = &raw else { unreachable!("an object") };
            if crate::js::has_property(object, &s("message")) {
                let read = get(&raw, "message", "rawError.message")?;
                string_of(ctx, &read)?
            } else {
                string_of(ctx, &raw)?
            }
        } else {
            string_of(ctx, &raw)?
        };
        let status_text = if plant::on("bs-unwrap-status-dropped") {
            s("")
        } else {
            status_part(&status)?
        };
        let text = concat(&[&s(name), &s(" failed"), &status_text, &s(": "), &message]);
        let status = if matches!(status, Value::Undefined) { None } else { Some(status) };
        return Err(new_error(text, status));
    }
    let data = ctx.member(result, "data", "result.data")?;
    if matches!(data, Value::Undefined) {
        // No error + no data: ambiguous, treated as transient (status 503).
        return Err(new_error(concat(&[&s(name), &s(" returned no data")]), Some(Value::Number(503.0))));
    }
    ctx.member(result, "data", "result.data")
}

/// `groupBySession(input)`: `input.reduce((acc, item) => ..., {})`, items without an id or session dropped.
fn group_by_session(ctx: &mut Ctx<'_>, items: &[Value]) -> Js<Obj> {
    let acc = Obj::object();
    for item in items {
        // `!item?.id || !item.sessionID`
        if !truthy(&crate::js::get_opt(item, "id")) || !truthy(&get(item, "sessionID", "item.sessionID")?) {
            continue;
        }
        let key = crate::js::to_property_key(&get(item, "sessionID", "item.sessionID")?)?;
        let list = index(&Value::Object(acc.clone()), &key, "acc[item.sessionID]")?;
        if truthy(&list) {
            // `list.push(item)`
            match &list {
                Value::Object(array) if array.is_array() => {
                    let mut items = array.elements().unwrap_or(Ok(Vec::new()))?;
                    items.push(item.clone());
                    array.set_elements(items);
                }
                _ => return Err(ctx.refuse("groupBySession's list is no array".into())),
            }
        } else {
            crate::js::set(&acc, key, Value::Object(Obj::array(vec![item.clone()])));
        }
    }
    Ok(acc)
}

/// `projectID(directory, projects)`: the first project whose worktree is the directory or whose sandboxes include it.
fn project_id(ctx: &mut Ctx<'_>, directory: &Value, projects: &Value) -> Js {
    for project in elements(ctx, projects, "projects")? {
        if strict_equals(&get(&project, "worktree", "project.worktree")?, directory) {
            return Ok(crate::js::get_opt(&project, "id"));
        }
        // `project.sandboxes?.includes(directory)`
        let sandboxes = get(&project, "sandboxes", "project.sandboxes")?;
        if sandboxes.is_nullish() {
            continue;
        }
        let Value::Object(array) = &sandboxes else {
            return Err(error("TypeError", "client-engine: project.sandboxes.includes is not a function"));
        };
        if !array.is_array() {
            return Err(ctx.refuse("project.sandboxes is no array".into()));
        }
        let all = array.elements().unwrap_or(Ok(Vec::new()))?;
        if all.iter().any(|item| crate::js::same_value_zero(item, directory)) {
            return Ok(crate::js::get_opt(&project, "id"));
        }
    }
    Ok(Value::Undefined)
}

/// `requestSignature(items)`: the ids sorted and joined with `|` (`""` for none).
fn request_signature(ctx: &mut Ctx<'_>, items: &Value) -> Js<Str> {
    if !truthy(items) || strict_equals(&get(items, "length", "items.length")?, &Value::Number(0.0)) {
        return Ok(s(""));
    }
    let mut ids = Vec::new();
    for item in elements(ctx, items, "items")? {
        ids.push(get(&item, "id", "item.id")?);
    }
    crate::js::sort_by(&mut ids, &mut |a: &Value, b: &Value| cmp(a, b))?;
    crate::js::join(&Obj::array(ids), &s("|"))
}

/// `list.filter(keep).sort((a, b) => cmp(a.id, b.id))` (`list` an array of plain records).
fn sorted_by_id(items: Vec<Value>) -> Js<Vec<Value>> {
    let mut items = items;
    if plant::on("bs-records-unsorted") {
        return Ok(items);
    }
    crate::js::sort_by(&mut items, &mut |a: &Value, b: &Value| cmp(&get(a, "id", "a.id")?, &get(b, "id", "b.id")?))?;
    Ok(items)
}

/// `!!item?.id`.
fn has_id(item: &Value) -> bool {
    truthy(&crate::js::get_opt(item, "id"))
}

// ------------------------------------------------------------------ retry

/// One attempt of `retry`'s `fn`: what it returns (awaited by `retry`) or throws.
type Attempt = Rc<dyn Fn(&mut Ctx<'_>) -> Js>;

/// `retry(fn)` with its defaults: the async function's promise.
fn retry(ctx: &mut Ctx<'_>, attempt: Attempt) -> Js<Obj> {
    promise::async_call(ctx, move |ctx, task| retry_turn(ctx, task.clone(), attempt, 0))
}

/// One turn of `for (let attempt = 0; attempt < attempts; attempt++) { try { return await fn() } catch ... }`.
fn retry_turn(ctx: &mut Ctx<'_>, task: Obj, attempt: Attempt, at: u32) -> Js<Flow> {
    let value = match attempt(ctx) {
        Ok(value) => value,
        Err(thrown) => return retry_caught(ctx, task, attempt, at, thrown),
    };
    let resumed = task.clone();
    promise::await_value(ctx, &task, value, move |ctx: &mut Ctx<'_>, outcome: Outcome| match outcome {
        Ok(value) => Ok(Flow::Return(value)),
        Err(thrown) => retry_caught(ctx, resumed, attempt, at, thrown),
    })
}

/// `retry`'s `catch (error)`: the last attempt, or an error `isTransientError` refuses, is thrown; else
/// `await new Promise(resolve => setTimeout(resolve, wait))` and the next attempt.
fn retry_caught(ctx: &mut Ctx<'_>, task: Obj, attempt: Attempt, at: u32, thrown: Value) -> Js<Flow> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    let attempts = if plant::on("bs-retry-twice") { ATTEMPTS - 1 } else { ATTEMPTS };
    if at == attempts - 1 || !is_transient_error(&thrown)? {
        return Err(thrown);
    }
    let factor = if plant::on("bs-backoff-flat") { 1.0 } else { FACTOR };
    let wait = (DELAY_MS * factor.powi(at as i32)).min(MAX_DELAY_MS);
    let sleep = promise::construct(ctx, move |ctx, resolve_fn, _| {
        ctx.set_timer(&resolve_fn, &[], &Value::Number(wait), false)?;
        Ok(())
    })?;
    let resumed = task.clone();
    promise::await_value(ctx, &task, Value::Object(sleep), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        outcome?;
        retry_turn(ctx, resumed, attempt, at + 1)
    })
}

/// The reasons of the rejected results of an `allSettled` (`results.filter(r => r.status === "rejected").map(r =>
/// r.reason)`), and the results themselves.
fn settled_results(value: &Value) -> Js<(Vec<Value>, Vec<Value>)> {
    let Value::Object(array) = value else {
        return Err(error("TypeError", "client-engine: allSettled gave no array"));
    };
    let results = array.elements().unwrap_or(Ok(Vec::new()))?;
    let mut reasons = Vec::new();
    for result in &results {
        if get(result, "status", "r.status")?.is_str("rejected") {
            reasons.push(get(result, "reason", "r.reason")?);
        }
    }
    Ok((results, reasons))
}

// ------------------------------------------------------------------ syncQuestionSnapshot

/// `syncQuestionSnapshot(input)`: the async function's promise.
fn sync_question_snapshot(ctx: &mut Ctx<'_>, input: Value) -> Js<Obj> {
    promise::async_call(ctx, move |ctx, task| {
        let directory = get(&input, "directory", "input.directory")?;
        let sdk = get(&input, "sdk", "input.sdk")?;
        let get_state = get(&input, "getState", "input.getState")?;
        let set = get(&input, "set", "input.set")?;
        let before = ctx.call(&get_state, &[], "getState")?;
        let question = ctx.member(&sdk, "question", "sdk.question")?;
        let query = if truthy(&directory) {
            record(&[("directory", directory.clone())])
        } else {
            Value::Undefined
        };
        let listed = call_member(ctx, &question, "list", &[query], "sdk.question.list")?;
        promise::await_value(ctx, task, listed, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let x = outcome?;
            question_snapshot(ctx, &x, &before, &get_state, &set)?;
            Ok(Flow::Return(Value::Undefined))
        })
    })
}

/// The rest of `syncQuestionSnapshot` after its fetch.
fn question_snapshot(ctx: &mut Ctx<'_>, x: &Value, before: &Value, get_state: &Value, set: &Value) -> Js<()> {
    if truthy(&ctx.member(x, "error", "x.error")?) {
        let response = ctx.member(x, "response", "x.response")?;
        let status = opt_member(ctx, &response, "status", "x.response?.status")?;
        let raw = ctx.member(x, "error", "x.error")?;
        let raw = string_of(ctx, &raw)?;
        let text = concat(&[&s("question.list failed"), &status_part(&status)?, &s(": "), &raw]);
        let status = if matches!(status, Value::Undefined) { None } else { Some(status) };
        return Err(new_error(text, status));
    }
    // `x.response?.headers?.get(QUESTION_PARTIAL_HEADER)`
    let response = ctx.member(x, "response", "x.response")?;
    let headers = opt_member(ctx, &response, "headers", "x.response?.headers")?;
    let partial_source = if headers.is_nullish() {
        Value::Undefined
    } else {
        call_member(ctx, &headers, "get", &[Value::str(QUESTION_PARTIAL_HEADER)], "x.response.headers.get")?
    };
    let partial = truthy(&partial_source) && !plant::on("bs-question-partial-ignored");
    let data = ctx.member(x, "data", "x.data")?;
    let data = if data.is_nullish() { Value::Object(Obj::array(Vec::new())) } else { data };
    let kept: Vec<Value> = elements(ctx, &data, "x.data")?
        .into_iter()
        .filter(|q| has_id(q) && truthy(&get(q, "sessionID", "q.sessionID").unwrap_or(Value::Undefined)))
        .collect();
    let grouped = group_by_session(ctx, &kept)?;
    let current = ctx.call(get_state, &[], "getState")?;
    let current_question = get(&current, "question", "current.question")?;
    let before_question = get(before, "question", "before.question")?;
    let merged = crate::js::spread(&current_question);
    for (session_id, questions) in crate::js::own_entries(&grouped) {
        // A reply or a new question received after this fetch started wins over the snapshot.
        if !plant::on("bs-question-answered-restored")
            && !strict_equals(
                &index(&current_question, &session_id, "current.question[sessionID]")?,
                &index(&before_question, &session_id, "before.question[sessionID]")?,
            )
        {
            continue;
        }
        if partial {
            // `new Map((current.question[sessionID] ?? []).map(q => [q.id, q]))`, each question set, values sorted.
            let held = index(&current_question, &session_id, "current.question[sessionID]")?;
            let held = if held.is_nullish() { Value::Object(Obj::array(Vec::new())) } else { held };
            let mut by_id: Vec<(Value, Value)> = Vec::new();
            let mut put = |key: Value, value: Value| match by_id.iter_mut().find(|(known, _)| crate::js::same_value_zero(known, &key)) {
                Some(entry) => entry.1 = value,
                None => by_id.push((key, value)),
            };
            for question in elements(ctx, &held, "current.question[sessionID]")? {
                put(get(&question, "id", "question.id")?, question.clone());
            }
            for question in elements(ctx, &questions, "questions")? {
                put(get(&question, "id", "question.id")?, question.clone());
            }
            let sorted = sorted_by_id(by_id.into_iter().map(|(_, value)| value).collect())?;
            crate::js::set(&merged, session_id, Value::Object(Obj::array(sorted)));
            continue;
        }
        let kept: Vec<Value> = elements(ctx, &questions, "questions")?.into_iter().filter(has_id).collect();
        crate::js::set(&merged, session_id, Value::Object(Obj::array(sorted_by_id(kept)?)));
    }
    if !partial && !plant::on("bs-question-absent-kept") {
        for session_id in object_keys(ctx, &before_question, "before.question")? {
            if truthy(&index(&Value::Object(grouped.clone()), &session_id, "grouped[sessionID]")?) {
                continue;
            }
            if !strict_equals(
                &index(&current_question, &session_id, "current.question[sessionID]")?,
                &index(&before_question, &session_id, "before.question[sessionID]")?,
            ) {
                continue;
            }
            crate::js::delete(&merged, &session_id);
        }
    }
    ctx.call(set, &[record(&[("question", Value::Object(merged))])], "set")?;
    if partial {
        let text = concat(&[
            &s("question.list returned a partial snapshot ("),
            &to_string(&partial_source)?,
            &s(" unavailable)"),
        ]);
        return Err(new_error(text, Some(Value::Number(503.0))));
    }
    Ok(())
}

// ------------------------------------------------------------------ bootstrapGlobal

/// What `bootstrapGlobal`'s task and its continuations share.
struct Global {
    sdk: Value,
    set: Value,
    signal: Option<Obj>,
    /// `{ signal }` as each SDK call is given it.
    signal_value: Value,
    /// The first error's message, replaced by an authoritative health failure.
    message: RefCell<Value>,
    authoritative: Cell<bool>,
    errors: RefCell<Vec<Value>>,
}

impl Global {
    fn aborted(&self) -> bool {
        self.signal.as_ref().is_some_and(signal::aborted)
    }

    /// `signal?.throwIfAborted()`.
    fn throw_if_aborted(&self) -> Js<()> {
        match &self.signal {
            Some(signal) => signal::throw_if_aborted(signal),
            None => Ok(()),
        }
    }

    /// `publish(patch)`: `set(patch)` unless the signal aborted.
    fn publish(&self, ctx: &mut Ctx<'_>, patch: Value) -> Js<()> {
        if !self.aborted() {
            ctx.call(&self.set, &[patch], "set")?;
        }
        Ok(())
    }
}

/// `retry(() => sdk.<group>.<method>(...args).then(x => handle(x)))`.
fn global_request(
    ctx: &mut Ctx<'_>,
    global: &Rc<Global>,
    path: &'static [&'static str],
    with_undefined_first: bool,
    handle: fn(&mut Ctx<'_>, &Global, &Value) -> Js<()>,
) -> Js<Obj> {
    let global = global.clone();
    retry(
        ctx,
        Rc::new(move |ctx: &mut Ctx<'_>| {
            let mut base = global.sdk.clone();
            let mut expression = String::from("sdk");
            for key in &path[..path.len() - 1] {
                expression.push('.');
                expression.push_str(key);
                base = ctx.member(&base, key, &expression)?;
            }
            let method = path[path.len() - 1];
            let options = record(&[("signal", global.signal_value.clone())]);
            let args = if with_undefined_first {
                vec![Value::Undefined, options]
            } else {
                vec![options]
            };
            let answer = call_member(ctx, &base, method, &args, &format!("{expression}.{method}"))?;
            let handled = global.clone();
            then_of(
                ctx,
                &answer,
                Box::new(move |ctx: &mut Ctx<'_>, x: Value| {
                    handle(ctx, &handled, &x)?;
                    Ok(Value::Undefined)
                }),
                None,
                &expression,
            )
        }),
    )
}

fn publish_path(ctx: &mut Ctx<'_>, global: &Global, x: &Value) -> Js<()> {
    let data = unwrap(ctx, x, "path.get")?;
    global.publish(ctx, record(&[("path", data)]))
}

fn publish_config(ctx: &mut Ctx<'_>, global: &Global, x: &Value) -> Js<()> {
    let data = unwrap(ctx, x, "global.config.get")?;
    global.publish(ctx, record(&[("config", data)]))
}

fn publish_providers(ctx: &mut Ctx<'_>, global: &Global, x: &Value) -> Js<()> {
    let data = unwrap(ctx, x, "provider.list")?;
    global.publish(ctx, record(&[("providers", data)]))
}

/// `project.list`'s handler: projects with an id and a worktree that is no test worktree, sorted by id.
fn publish_projects(ctx: &mut Ctx<'_>, global: &Global, x: &Value) -> Js<()> {
    let data = unwrap(ctx, x, "project.list")?;
    let with_id: Vec<Value> = elements(ctx, &data, "data")?.into_iter().filter(has_id).collect();
    let mut kept = Vec::new();
    for project in with_id {
        let worktree = get(&project, "worktree", "p.worktree")?;
        if !truthy(&worktree) {
            continue;
        }
        let Value::String(text) = &worktree else {
            return Err(ctx.refuse("p.worktree.includes of a worktree that is no string".into()));
        };
        let needle = s("opencode-test");
        if !plant::on("bs-test-projects-kept") && text.windows(needle.len()).any(|window| window == &needle[..]) {
            continue;
        }
        kept.push(project);
    }
    let projects = sorted_by_id(kept)?;
    global.publish(ctx, record(&[("projects", Value::Object(Obj::array(projects)))]))
}

/// `bootstrapGlobal(sdk, set, signal)`: the async function's promise.
fn bootstrap_global(ctx: &mut Ctx<'_>, args: &[Value]) -> Js {
    let (sdk, set, given) = (arg(args, 0), arg(args, 1), arg(args, 2));
    let task = promise::async_call(ctx, move |ctx, task| {
        let signal = given_signal(ctx, &given)?;
        if let Some(signal) = &signal {
            signal::throw_if_aborted(signal)?;
        }
        let global = Rc::new(Global {
            sdk,
            set,
            signal_value: given,
            signal,
            message: RefCell::new(Value::Undefined),
            authoritative: Cell::new(false),
            errors: RefCell::new(Vec::new()),
        });
        let items = [
            global_request(ctx, &global, &["path", "get"], true, publish_path)?,
            global_request(ctx, &global, &["global", "config", "get"], false, publish_config)?,
            global_request(ctx, &global, &["project", "list"], true, publish_projects)?,
            global_request(ctx, &global, &["provider", "list"], true, publish_providers)?,
        ];
        let items: Vec<Value> = items.into_iter().map(Value::Object).collect();
        let results = promise::all_settled(ctx, &items)?;
        let resumed = global.clone();
        let task = task.clone();
        let again = task.clone();
        promise::await_value(ctx, &task, Value::Object(results), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let results = outcome?;
            global_settled(ctx, &again, &resumed, &results)
        })
    })?;
    Ok(Value::Object(task))
}

/// After the four requests settled: readiness, or the health check of a failure.
fn global_settled(ctx: &mut Ctx<'_>, task: &Obj, global: &Rc<Global>, results: &Value) -> Js<Flow> {
    global.throw_if_aborted()?;
    let (_, errors) = settled_results(results)?;
    let partial_ready = plant::on("bs-partial-failure-ready") && errors.len() < 4;
    if errors.is_empty() || partial_ready {
        global.publish(ctx, record(&[("ready", Value::Bool(true)), ("error", Value::Undefined)]))?;
        return Ok(Flow::Return(record(&[("ready", Value::Bool(true)), ("retryable", Value::Bool(false))])));
    }
    let message = error_message(ctx, &errors[0])?;
    *global.message.borrow_mut() = message;
    *global.errors.borrow_mut() = errors;
    if plant::on("bs-health-skipped") {
        return global_decide(ctx, global);
    }
    // try { fetch("/health", ...) ... } catch { }
    let fetched = (|| -> Js {
        let fetch = ctx.global("fetch")?;
        let timeout = Value::Object(signal::signal(false, Value::Undefined));
        let request_signal = match &global.signal {
            Some(signal) => Value::Object(signal::any(&[Value::Object(signal.clone()), timeout])?),
            None if plant::on("bs-health-timeout-dropped") => Value::Undefined,
            None => timeout,
        };
        ctx.call(&fetch, &[Value::str("/health"), record(&[("signal", request_signal)])], "fetch")
    })();
    let response = match fetched {
        Ok(response) => response,
        Err(thrown) => return health_caught(ctx, global, thrown),
    };
    let (resumed, held) = (global.clone(), task.clone());
    promise::await_value(ctx, task, response, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let response = match outcome {
            Ok(response) => response,
            Err(thrown) => return health_caught(ctx, &resumed, thrown),
        };
        let ok = match ctx.member(&response, "ok", "healthRes.ok") {
            Ok(ok) => ok,
            Err(thrown) => return health_caught(ctx, &resumed, thrown),
        };
        if !truthy(&ok) {
            return global_decide(ctx, &resumed);
        }
        let json = match call_member(ctx, &response, "json", &[], "healthRes.json") {
            Ok(json) => json,
            Err(thrown) => return health_caught(ctx, &resumed, thrown),
        };
        let after = resumed.clone();
        promise::await_value(ctx, &held, json, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let checked = outcome.and_then(|health| read_health(ctx, &after, &health));
            match checked {
                Ok(()) => global_decide(ctx, &after),
                Err(thrown) => health_caught(ctx, &after, thrown),
            }
        })
    })
}

/// The health response's body: an authoritative failure replaces the message.
fn read_health(ctx: &mut Ctx<'_>, global: &Global, health: &Value) -> Js<()> {
    if plant::on("bs-health-ignored") {
        return Ok(());
    }
    if is_port(health) {
        return Err(ctx.refuse("a /health body that is a port object".into()));
    }
    let startup = parse_startup(health)?;
    if let Some((state, code)) = &startup
        && state.is_str("failed")
    {
        *global.message.borrow_mut() = if truthy(code) { code.clone() } else { Value::str("OpenCode could not start") };
        global.authoritative.set(true);
        return Ok(());
    }
    if startup.is_none() {
        let last = get(health, "lastOpenCodeError", "health.lastOpenCodeError")?;
        if truthy(&last) && !plant::on("bs-health-last-error-ignored") {
            *global.message.borrow_mut() = last;
            global.authoritative.set(true);
            return Ok(());
        }
        if strict_equals(&get(health, "openCodeRunning", "health.openCodeRunning")?, &Value::Bool(false)) {
            *global.message.borrow_mut() = Value::str("OpenCode process is not running");
            global.authoritative.set(true);
        }
    }
    Ok(())
}

/// `parseStartupHealth(value)?.startup`: `(state, code)` of a well-formed `openCodeStartup`.
fn parse_startup(value: &Value) -> Js<Option<(Value, Value)>> {
    if !truthy(value) || !is_object(value) {
        return Ok(None);
    }
    let raw = get(value, "openCodeStartup", "data.openCodeStartup")?;
    if !truthy(&raw) || !is_object(&raw) {
        return Ok(None);
    }
    let state = get(&raw, "state", "item.state")?;
    let known = ["idle", "starting", "ready", "failed"].iter().any(|name| state.is_str(name));
    let attempt = get(&raw, "attempt", "item.attempt")?;
    let safe = matches!(attempt, Value::Number(n) if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 && n >= 0.0);
    let code = get(&raw, "code", "item.code")?;
    if !known || !safe || !(matches!(code, Value::Null | Value::String(_))) {
        return Ok(None);
    }
    // `typeof item.code === 'string' && /^[A-Za-z][A-Za-z0-9_]{0,127}$/.test(item.code) ? item.code : null`
    let code = match &code {
        Value::String(text)
            if !text.is_empty()
                && text.len() <= 128
                && (text[0] as u8 as u16 == text[0] && (text[0] as u8).is_ascii_alphabetic())
                && text[1..]
                    .iter()
                    .all(|unit| *unit < 128 && ((*unit as u8).is_ascii_alphanumeric() || *unit == u16::from(b'_'))) =>
        {
            code.clone()
        }
        _ => Value::Null,
    };
    Ok(Some((state, code)))
}

/// The health check's `catch { }`: what it threw is dropped (a halt still stops the case).
fn health_caught(ctx: &mut Ctx<'_>, global: &Rc<Global>, _thrown: Value) -> Js<Flow> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    global_decide(ctx, global)
}

/// After the health check: retryable when every error is transient and health named no terminal failure.
fn global_decide(ctx: &mut Ctx<'_>, global: &Rc<Global>) -> Js<Flow> {
    global.throw_if_aborted()?;
    let message = global.message.borrow().clone();
    let mut transient = !global.authoritative.get();
    if transient {
        let errors = global.errors.borrow().clone();
        for error in &errors {
            if plant::on("bs-transient-ignored") || !is_transient_error(error)? {
                transient = false;
                break;
            }
        }
    }
    if transient {
        global.publish(ctx, record(&[("ready", Value::Bool(false)), ("error", Value::Undefined)]))?;
        return Ok(Flow::Return(record(&[
            ("ready", Value::Bool(false)),
            ("retryable", Value::Bool(true)),
            ("error", message),
        ])));
    }
    let failure = record(&[("type", Value::str("init")), ("message", message.clone())]);
    global.publish(ctx, record(&[("ready", Value::Bool(true)), ("error", failure)]))?;
    Ok(Flow::Return(record(&[
        ("ready", Value::Bool(false)),
        ("retryable", Value::Bool(false)),
        ("error", message),
    ])))
}

// ------------------------------------------------------------------ bootstrapDirectory

/// What `bootstrapDirectory`'s task and its continuations share.
struct Directory {
    input: Value,
    directory: Value,
    sdk: Value,
    get_state: Value,
    global: Value,
    /// `getState().session_status` before the requests.
    status_before: RefCell<Value>,
    /// The `set` closure the module made (`patch => { if (!input.signal?.aborted) input.set(patch) }`).
    set_fn: RefCell<Value>,
}

impl Directory {
    /// `input.signal?.aborted`.
    fn aborted(&self, ctx: &mut Ctx<'_>) -> Js<bool> {
        let given = get(&self.input, "signal", "input.signal")?;
        signal_aborted(ctx, &given)
    }

    /// The module's `set`: `input.set(patch)` unless the signal aborted.
    fn set(&self, ctx: &mut Ctx<'_>, patch: Value) -> Js<()> {
        if !self.aborted(ctx)? {
            let set = get(&self.input, "set", "input.set")?;
            ctx.call(&set, &[patch], "input.set")?;
        }
        Ok(())
    }

    fn get_state(&self, ctx: &mut Ctx<'_>) -> Js {
        ctx.call(&self.get_state, &[], "getState")
    }

    /// `request(name, work)`: `directoryBootstrapRequest(name, work, { signal: input.signal })`.
    fn request(&self, ctx: &mut Ctx<'_>, name: &str, work: Value) -> Js {
        let given = get(&self.input, "signal", "input.signal")?;
        ctx.port("directoryBootstrapRequest", &[Value::str(name), work, record(&[("signal", given)])])
    }
}

/// `signal => sdk.<group>.<method>({ directory }, { signal }).then(x => unwrap(x, name))`: a work function this engine
/// made, handed to the directory request port.
fn sdk_work(state: &Rc<Directory>, group: &'static str, method: &'static str, name: &'static str) -> Value {
    let state = state.clone();
    promise::closure(
        "",
        Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
            let signal = arg(args, 0);
            let base = ctx.member(&state.sdk, group, &format!("sdk.{group}"))?;
            let query = record(&[("directory", state.directory.clone())]);
            let answer = call_member(ctx, &base, method, &[query, record(&[("signal", signal)])], &format!("sdk.{group}.{method}"))?;
            then_of(
                ctx,
                &answer,
                Box::new(move |ctx: &mut Ctx<'_>, x: Value| unwrap(ctx, &x, name)),
                None,
                &format!("sdk.{group}.{method}"),
            )
        }),
    )
}

/// `.then(handler)` of a directory request's promise, the handler given the state.
fn then_set(ctx: &mut Ctx<'_>, state: &Rc<Directory>, value: &Value, handler: fn(&mut Ctx<'_>, &Rc<Directory>, Value) -> Js<()>) -> Js {
    let state = state.clone();
    then_of(
        ctx,
        value,
        Box::new(move |ctx: &mut Ctx<'_>, data: Value| {
            handler(ctx, &state, data)?;
            Ok(Value::Undefined)
        }),
        None,
        "request(...)",
    )
}

/// `bootstrapDirectory(input)`: the async function's promise.
fn bootstrap_directory(ctx: &mut Ctx<'_>, args: &[Value]) -> Js {
    let input = arg(args, 0);
    let task = promise::async_call(ctx, move |ctx, task| {
        let directory = get(&input, "directory", "input.directory")?;
        let sdk = get(&input, "sdk", "input.sdk")?;
        let get_state = get(&input, "getState", "input.getState")?;
        let global = get(&input, "global", "input.global")?;
        let state = Rc::new(Directory {
            input: input.clone(),
            directory: directory.clone(),
            sdk,
            get_state,
            global: global.clone(),
            status_before: RefCell::new(Value::Undefined),
            set_fn: RefCell::new(Value::Undefined),
        });
        let made = state.clone();
        *state.set_fn.borrow_mut() = promise::closure(
            "set",
            Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
                made.set(ctx, arg(args, 0))?;
                Ok(Value::Undefined)
            }),
        );
        if state.aborted(ctx)? {
            return Ok(Flow::Return(Value::Undefined));
        }
        state.set(ctx, record(&[("bootstrapError", Value::Undefined)]))?;
        let current = state.get_state(ctx)?;
        let loading = !get(&current, "status", "state.status")?.is_str("complete");

        // Seed from the global state while the directory's own data is fetched.
        let projects = get(&global, "projects", "g.projects")?;
        let seeded = project_id(ctx, &directory, &projects)?;
        if truthy(&seeded) {
            state.set(ctx, record(&[("project", seeded.clone())]))?;
        }
        let providers = get(&global, "providers", "g.providers")?;
        let own_all = get(&get(&current, "provider", "state.provider")?, "all", "state.provider.all")?;
        if strict_equals(&get(&own_all, "length", "state.provider.all.length")?, &Value::Number(0.0))
            && less_than(
                &Value::Number(0.0),
                &get(&get(&providers, "all", "g.providers.all")?, "length", "g.providers.all.length")?,
            )?
        {
            state.set(ctx, record(&[("provider", providers.clone())]))?;
        }
        let own_config = get(&current, "config", "state.config")?;
        let own_config = if own_config.is_nullish() { record(&[]) } else { own_config };
        let config = get(&global, "config", "g.config")?;
        let config_keys = if config.is_nullish() {
            Vec::new()
        } else {
            object_keys(ctx, &config, "g.config")?
        };
        if object_keys(ctx, &own_config, "state.config")?.is_empty() && !config_keys.is_empty() {
            state.set(ctx, record(&[("config", config.clone())]))?;
        }
        if loading {
            state.set(ctx, record(&[("status", Value::str("partial"))]))?;
        }

        // Phase 1: the critical path.
        state.set(
            ctx,
            record(&[("sessionListStatus", Value::str("loading")), ("sessionListError", Value::Undefined)]),
        )?;
        let before = state.get_state(ctx)?;
        *state.status_before.borrow_mut() = get(&before, "session_status", "getState().session_status")?;
        let load = state.clone();
        let sessions_work = promise::closure(
            "",
            Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
                // `signal => Promise.resolve(input.loadSessions(directory, signal))`
                let load_sessions = get(&load.input, "loadSessions", "input.loadSessions")?;
                let loaded = ctx.call(&load_sessions, &[load.directory.clone(), arg(args, 0)], "input.loadSessions")?;
                Ok(Value::Object(promise::promise_resolve(ctx, loaded)?))
            }),
        );
        let sessions_request = state.request(ctx, "sessions", sessions_work)?;
        let failed = state.clone();
        let sessions = then_of(
            ctx,
            &sessions_request,
            Box::new(|_: &mut Ctx<'_>, _: Value| Ok(record(&[("ok", Value::Bool(true))]))),
            Some(Box::new(move |ctx: &mut Ctx<'_>, thrown: Value| {
                let message = error_message(ctx, &thrown)?;
                if !plant::on("bs-session-error-unpublished") {
                    failed.set(
                        ctx,
                        record(&[
                            ("sessionListStatus", Value::str("error")),
                            ("sessionListError", message.clone()),
                            ("bootstrapError", message),
                        ]),
                    )?;
                }
                Ok(record(&[("ok", Value::Bool(false))]))
            })),
            "request(\"sessions\")",
        )?;
        let project = if truthy(&seeded) {
            Value::Object(promise::promise_resolve(ctx, Value::Undefined)?)
        } else {
            let request = state.request(ctx, "project", sdk_work(&state, "project", "current", "project.current"))?;
            then_set(ctx, &state, &request, |ctx, state, data| {
                let id = get(&data, "id", "data.id")?;
                state.set(ctx, record(&[("project", id)]))
            })?
        };
        let request = state.request(ctx, "providers", sdk_work(&state, "provider", "list", "provider.list"))?;
        let providers = then_set(ctx, &state, &request, |ctx, state, provider| state.set(ctx, record(&[("provider", provider)])))?;
        let request = state.request(ctx, "config", sdk_work(&state, "config", "get", "config.get"))?;
        let config = then_set(ctx, &state, &request, |ctx, state, config| state.set(ctx, record(&[("config", config)])))?;
        let request = state.request(ctx, "path", sdk_work(&state, "path", "get", "path.get"))?;
        let path = then_set(ctx, &state, &request, |ctx, state, data| {
            state.set(ctx, record(&[("path", data.clone())]))?;
            let own = get(&data, "directory", "data.directory")?;
            let directory = if own.is_nullish() { state.directory.clone() } else { own };
            let projects = get(&state.global, "projects", "g.projects")?;
            let next = project_id(ctx, &directory, &projects)?;
            if truthy(&next) {
                state.set(ctx, record(&[("project", next)]))?;
            }
            Ok(())
        })?;
        let request = state.request(ctx, "status", sdk_work(&state, "session", "status", "session.status"))?;
        let status = then_set(ctx, &state, &request, merge_statuses)?;
        let phase1 = promise::all_settled(ctx, &[project, providers, config, path, status])?;
        let resumed = state.clone();
        let task = task.clone();
        let again = task.clone();
        promise::await_value(ctx, &task, Value::Object(phase1), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let results = outcome?;
            directory_phase1(ctx, &again, &resumed, &results, sessions)
        })
    })?;
    Ok(Value::Object(task))
}

/// The status request's handler: the snapshot through the abort guard, live changes received meanwhile winning.
fn merge_statuses(ctx: &mut Ctx<'_>, state: &Rc<Directory>, statuses: Value) -> Js<()> {
    if state.aborted(ctx)? {
        return Ok(());
    }
    let current = get(&state.get_state(ctx)?, "session_status", "getState().session_status")?;
    let filtered = if plant::on("bs-abort-guard-skipped") {
        statuses
    } else {
        ctx.port("filterSessionStatusSnapshotThroughAbortGuard", &[statuses])?
    };
    let merged = crate::js::spread(&filtered);
    let before = state.status_before.borrow().clone();
    // `new Set([...Object.keys(statusBefore), ...Object.keys(current)])`
    let mut ids: Vec<Str> = Vec::new();
    for id in object_keys(ctx, &before, "statusBefore")?
        .into_iter()
        .chain(object_keys(ctx, &current, "current")?)
    {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    if !plant::on("bs-live-status-overwritten") {
        for id in ids {
            let now = index(&current, &id, "current[id]")?;
            if strict_equals(&now, &index(&before, &id, "statusBefore[id]")?) {
                continue;
            }
            if truthy(&now) {
                crate::js::set(&merged, id, now);
            } else {
                crate::js::delete(&merged, &id);
            }
        }
    }
    state.set(ctx, record(&[("session_status", Value::Object(merged))]))
}

/// After phase 1: a critical failure is published; else the deferred snapshots start and the session list is joined.
fn directory_phase1(ctx: &mut Ctx<'_>, task: &Obj, state: &Rc<Directory>, results: &Value, sessions: Value) -> Js<Flow> {
    if state.aborted(ctx)? {
        return Ok(Flow::Return(Value::Undefined));
    }
    let (all, errors) = settled_results(results)?;
    let rejected = |at: usize| -> Js<bool> { Ok(get(&all[at], "status", "result.status")?.is_str("rejected")) };
    let critical = !plant::on("bs-critical-failure-ignored") && (rejected(3)? || rejected(4)?);
    if errors.len() == all.len() || critical {
        let first = errors.first().cloned().unwrap_or(Value::Undefined);
        let message = error_message(ctx, &first)?;
        state.set(ctx, record(&[("bootstrapError", message)]))?;
        return Ok(Flow::Return(Value::Undefined));
    }
    if !plant::on("bs-deferred-after-sessions") {
        deferred_snapshots(ctx, state)?;
    }
    // try { const sessionResult = await sessions ... } catch (err) { ... }
    let resumed = state.clone();
    promise::await_value(ctx, task, sessions, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let completion = outcome.and_then(|result| sessions_joined(ctx, &resumed, &result));
        match completion {
            Ok(()) => Ok(Flow::Return(Value::Undefined)),
            Err(thrown) => {
                if ctx.halted() {
                    return Err(Value::Undefined);
                }
                let message = error_message(ctx, &thrown)?;
                resumed.set(ctx, record(&[("sessionListStatus", Value::str("error")), ("sessionListError", message)]))?;
                Ok(Flow::Return(Value::Undefined))
            }
        }
    })
}

/// `void Promise.allSettled([retry(questions), retry(permissions)]).then(results => ...)`.
fn deferred_snapshots(ctx: &mut Ctx<'_>, state: &Rc<Directory>) -> Js<()> {
    let asked = state.clone();
    let questions = retry(
        ctx,
        Rc::new(move |ctx: &mut Ctx<'_>| {
            let input = record(&[
                ("directory", asked.directory.clone()),
                ("sdk", asked.sdk.clone()),
                ("getState", asked.get_state.clone()),
                ("set", asked.set_fn.borrow().clone()),
            ]);
            Ok(Value::Object(sync_question_snapshot(ctx, input)?))
        }),
    )?;
    let listed = state.clone();
    let permissions = retry(ctx, Rc::new(move |ctx: &mut Ctx<'_>| Ok(Value::Object(permission_snapshot(ctx, &listed)?))))?;
    let settled = promise::all_settled(ctx, &[Value::Object(questions), Value::Object(permissions)])?;
    // `.then(results => { ... console.error ... })`: reads only its own results.
    let _ = promise::then(
        ctx.jobs(),
        &settled,
        Some(Box::new(|_: &mut Ctx<'_>, results: Value| {
            settled_results(&results)?;
            Ok(Value::Undefined)
        })),
        None,
    );
    Ok(())
}

/// The permission snapshot (`retry`'s async function): the async function's promise.
fn permission_snapshot(ctx: &mut Ctx<'_>, state: &Rc<Directory>) -> Js<Obj> {
    let state = state.clone();
    promise::async_call(ctx, move |ctx, task| {
        let before = state.get_state(ctx)?;
        let permission = get(&before, "permission", "before.permission")?;
        let permission = if permission.is_nullish() { record(&[]) } else { permission };
        let mut before_signatures: Vec<(Str, Str)> = Vec::new();
        for session_id in object_keys(ctx, &permission, "before.permission")? {
            let permissions = index(&permission, &session_id, "before.permission[sessionID]")?;
            let signature = request_signature(ctx, &permissions)?;
            match before_signatures.iter_mut().find(|(known, _)| *known == session_id) {
                Some(entry) => entry.1 = signature,
                None => before_signatures.push((session_id, signature)),
            }
        }
        let group = ctx.member(&state.sdk, "permission", "sdk.permission")?;
        let query = if truthy(&state.directory) {
            record(&[("directory", state.directory.clone())])
        } else {
            Value::Undefined
        };
        let listed = call_member(ctx, &group, "list", &[query], "sdk.permission.list")?;
        let resumed = state.clone();
        promise::await_value(ctx, task, listed, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let x = outcome?;
            permissions_listed(ctx, &resumed, &x, &before_signatures)?;
            Ok(Flow::Return(Value::Undefined))
        })
    })
}

/// The rest of the permission snapshot after its fetch.
fn permissions_listed(ctx: &mut Ctx<'_>, state: &Rc<Directory>, x: &Value, before_signatures: &[(Str, Str)]) -> Js<()> {
    if truthy(&ctx.member(x, "error", "x.error")?) {
        let response = ctx.member(x, "response", "x.response")?;
        let status = opt_member(ctx, &response, "status", "x.response?.status")?;
        let raw = ctx.member(x, "error", "x.error")?;
        let raw = string_of(ctx, &raw)?;
        let text = concat(&[&s("permission.list failed"), &status_part(&status)?, &s(": "), &raw]);
        let status = if matches!(status, Value::Undefined) { None } else { Some(status) };
        return Err(new_error(text, status));
    }
    let data = ctx.member(x, "data", "x.data")?;
    let data = if data.is_nullish() { Value::Object(Obj::array(Vec::new())) } else { data };
    let mut kept = Vec::new();
    for perm in elements(ctx, &data, "x.data")? {
        if has_id(&perm) && truthy(&crate::js::get_opt(&perm, "sessionID")) {
            kept.push(perm);
        }
    }
    let grouped = group_by_session(ctx, &kept)?;
    let current = state.get_state(ctx)?;
    let current_permission = get(&current, "permission", "current.permission")?;
    let merged = crate::js::spread(&current_permission);
    for (session_id, perms) in crate::js::own_entries(&grouped) {
        let kept: Vec<Value> = elements(ctx, &perms, "perms")?.into_iter().filter(has_id).collect();
        crate::js::set(&merged, session_id, Value::Object(Obj::array(sorted_by_id(kept)?)));
    }
    for (session_id, before_signature) in before_signatures {
        if truthy(&index(&Value::Object(grouped.clone()), session_id, "grouped[sessionID]")?) {
            continue;
        }
        let now = index(&current_permission, session_id, "current.permission[sessionID]")?;
        let current_signature = request_signature(ctx, &now)?;
        if current_signature != *before_signature && !plant::on("bs-permission-signature-ignored") {
            continue;
        }
        crate::js::delete(&merged, session_id);
    }
    state.set(ctx, record(&[("permission", Value::Object(merged))]))
}

/// The session list joined: idle statuses materialized, the directory complete, the optional enrichment started.
fn sessions_joined(ctx: &mut Ctx<'_>, state: &Rc<Directory>, result: &Value) -> Js<()> {
    if state.aborted(ctx)? || !truthy(&get(result, "ok", "sessionResult.ok")?) {
        return Ok(());
    }
    if plant::on("bs-deferred-after-sessions") {
        deferred_snapshots(ctx, state)?;
    }
    let loaded = state.get_state(ctx)?;
    let loaded_statuses = get(&loaded, "session_status", "loadedState.session_status")?;
    let mut reconciled = loaded_statuses.clone();
    let mut materialized = Vec::new();
    let sessions = get(&loaded, "session", "loadedState.session")?;
    for session in crate::js::iterate(&sessions, "loadedState.session")? {
        let id = crate::js::get_value_key_opt(&session, &Value::str("id"))?;
        if !truthy(&id) || has_own(&reconciled, &id)? {
            continue;
        }
        if plant::on("bs-idle-not-materialized") {
            continue;
        }
        if strict_equals(&reconciled, &loaded_statuses) {
            reconciled = Value::Object(crate::js::spread(&loaded_statuses));
        }
        let Value::Object(target) = &reconciled else {
            unreachable!("a spread object")
        };
        crate::js::set(target, crate::js::to_property_key(&id)?, record(&[("type", Value::str("idle"))]));
        materialized.push(id);
    }
    if !plant::on("bs-streaming-not-settled") {
        ctx.port("settleStreamingSessions", &[Value::Object(Obj::array(materialized))])?;
    }
    let mut patch = vec![
        ("status", Value::str("complete")),
        ("sessionListStatus", Value::str("ready")),
        ("sessionListError", Value::Undefined),
    ];
    if !strict_equals(&reconciled, &loaded_statuses) {
        patch.push(("session_status", reconciled));
    }
    if plant::on("bs-enrichment-before-complete") {
        enrichment(ctx, state)?;
        return state.set(ctx, record(&patch));
    }
    state.set(ctx, record(&patch))?;
    enrichment(ctx, state)
}

/// `void Promise.allSettled([retry(agents), retry(lsp), retry(vcs)])`.
fn enrichment(ctx: &mut Ctx<'_>, state: &Rc<Directory>) -> Js<()> {
    let mut items = Vec::new();
    for (group, method, key, name) in [
        ("app", "agents", "agent", "app.agents"),
        ("lsp", "status", "lsp", "lsp.status"),
        ("vcs", "get", "vcs", "vcs.get"),
    ] {
        let asked = state.clone();
        let item = retry(
            ctx,
            Rc::new(move |ctx: &mut Ctx<'_>| {
                let base = ctx.member(&asked.sdk, group, &format!("sdk.{group}"))?;
                let given = get(&asked.input, "signal", "input.signal")?;
                let query = record(&[("directory", asked.directory.clone())]);
                let answer = call_member(ctx, &base, method, &[query, record(&[("signal", given)])], &format!("sdk.{group}.{method}"))?;
                let handled = asked.clone();
                then_of(
                    ctx,
                    &answer,
                    Box::new(move |ctx: &mut Ctx<'_>, x: Value| {
                        let value = if group == "vcs" {
                            // `if (x.error) throw new Error(`vcs.get failed: ${String(x.error)}`)`; `x.data ?? getState().vcs`
                            if truthy(&ctx.member(&x, "error", "x.error")?) {
                                let raw = ctx.member(&x, "error", "x.error")?;
                                let raw = string_of(ctx, &raw)?;
                                return Err(new_error(concat(&[&s("vcs.get failed: "), &raw]), None));
                            }
                            let data = ctx.member(&x, "data", "x.data")?;
                            if data.is_nullish() {
                                get(&handled.get_state(ctx)?, "vcs", "getState().vcs")?
                            } else {
                                data
                            }
                        } else {
                            unwrap(ctx, &x, name)?
                        };
                        handled.set(ctx, record(&[(key, value)]))?;
                        Ok(Value::Undefined)
                    }),
                    None,
                    &format!("sdk.{group}.{method}"),
                )
            }),
        )?;
        items.push(Value::Object(item));
    }
    promise::all_settled(ctx, &items)?;
    Ok(())
}

/// The module's exports, called by name.
pub fn call(ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    match export {
        "bootstrapGlobal" => Some(bootstrap_global(ctx, args)),
        "bootstrapDirectory" => Some(bootstrap_directory(ctx, args)),
        "syncQuestionSnapshot" => Some(sync_question_snapshot(ctx, arg(args, 0)).map(Value::Object)),
        _ => None,
    }
}
