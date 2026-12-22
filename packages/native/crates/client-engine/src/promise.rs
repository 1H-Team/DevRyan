//! JavaScript's promises and async functions, as the families and the
//! harness use them (package C6), on the delivery's one microtask queue
//! (`ctx::Jobs`), by the specification's steps (ECMA-262 §27.2, §27.7) as
//! V8 takes them:
//!
//! - a promise is pending with its reactions in registration order, or
//!   settled; settling queues one job per reaction, in order; a reaction
//!   registered on a settled promise queues its job at once
//!   (`PerformPromiseThen`);
//! - resolving with a native promise takes two jobs more than resolving with
//!   a value (`NewPromiseResolveThenableJob`, which registers a reaction on
//!   the thenable, then that reaction); resolving with any other object that
//!   has a callable `then` is refused (no family resolves with one: the job
//!   would run code this engine does not have);
//! - `then` makes a derived promise resolved with what the handler returned
//!   (or rejected with what it threw), in the reaction's job;
//! - an async function is one task: its body runs at the call up to its first
//!   `await`; `await v` always suspends: `v` (a native promise as it is,
//!   anything else a promise fulfilled with it) gets one reaction, and the
//!   task resumes in that reaction's job (one job after `v` settles); the
//!   function's promise is resolved with what the body returns (a promise
//!   returned costs the two thenable jobs) or rejected with what it throws;
//! - a rejection with no handler is tracked (`Jobs::rejected`) until a
//!   reaction handles it, as the host's rejection tracker does.
//!
//! `promise.finally` (package C8, `finally`) takes V8's steps. The engines differ there (decisions OD3, CD6): with an
//! `onFinally` that returns no thenable, JavaScriptCore (Bun, the recordings' engine) settles the derived promise in
//! one job, as `then`; V8 (the desktop renderer, the reference) in three; the callback itself runs one job after the
//! promise settles on both. So a family's `.finally` goes through `finally_by_engine`, which takes the delivery's
//! engine setting (`Jobs::engine`, V8 unless the runner was told the recording's engine), and every such call names its
//! site in `ENGINE_DEPENDENT_SITES`, the whole list of places the setting is read (a test checks the sources against
//! it; packages/native/DOCUMENTATION.md has the same list).
//!
//! `Promise.race` (package C7, `race`), `Promise.allSettled` (package C9, `all_settled`) and `Promise.all` (package
//! C16b, `all`) take the same jobs on both engines: one `then` reaction per item, the combined promise settled in the
//! reaction job that decides it (measured on Bun and Node: an `all` of a settled promise and a value settles
//! one job after a `then` on that promise on both).
//!
//! `queueMicrotask` (the context store's deferred usage update, package C27) is one job in FIFO order with promise
//! reactions on both engines, so the context store has no engine-dependent site (`tests/job_order.rs` pins it).
//!
//! The order this model gives is checked against the native ledger's job
//! layer (`devryan_js_layer::jobs`, proven against Node) on the same programs
//! by `tests/job_order.rs`.

use std::cell::Cell;
use std::rc::Rc;

use crate::ctx::{Ctx, Jobs};
use crate::js::{Js, Kind, Native, Obj, Props, Value, error, member, s};
use crate::plant;

/// How a promise settled: fulfilled with a value (`Ok`) or rejected with a reason (`Err`).
pub type Outcome = Result<Value, Value>;
/// A reaction: run in its own job with the outcome of the promise it was registered on.
pub type Reaction = Box<dyn FnOnce(&mut Ctx<'_>, Outcome) -> Js<()>>;
/// A `then` handler: the value (or reason) in, what the derived promise is resolved with out.
pub type Handler = Box<dyn FnOnce(&mut Ctx<'_>, Value) -> Js>;

/// A promise's state.
pub enum State {
    Pending(Vec<Reaction>),
    Settled(Outcome),
}

/// What a promise object holds.
pub struct PromiseData {
    pub state: State,
    /// Whether a reaction was ever registered (the host's rejection tracker's "handled").
    pub handled: bool,
}

/// A fresh pending promise.
pub fn new_promise() -> Obj {
    Obj::new(
        Kind::Promise(PromiseData {
            state: State::Pending(Vec::new()),
            handled: false,
        }),
        Props::default(),
    )
}

/// The promise `value` is, if it is one.
pub fn as_promise(value: &Value) -> Option<Obj> {
    match value {
        Value::Object(object) if matches!(object.borrow().kind, Kind::Promise(_)) => Some(object.clone()),
        _ => None,
    }
}

/// Whether the promise is still pending.
pub fn is_pending(promise: &Obj) -> bool {
    matches!(&promise.borrow().kind, Kind::Promise(PromiseData { state: State::Pending(_), .. }))
}

/// A rejected promise's reason while no reaction handles it (what the rejection tracker reports).
pub fn unhandled_reason(promise: &Obj) -> Option<Value> {
    match &promise.borrow().kind {
        Kind::Promise(PromiseData {
            state: State::Settled(Err(reason)),
            handled: false,
        }) => Some(reason.clone()),
        _ => None,
    }
}

/// FulfillPromise / RejectPromise: the outcome is the promise's, and each reaction's job is queued in order. A
/// promise already settled stays as it is (only resolving functions guard against a second settle; the callers here
/// settle each promise once).
pub fn settle(jobs: &mut Jobs, promise: &Obj, outcome: Outcome) {
    let (reactions, unhandled) = {
        let mut data = promise.borrow_mut();
        let Kind::Promise(state) = &mut data.kind else { return };
        let State::Pending(reactions) = &mut state.state else { return };
        let reactions = std::mem::take(reactions);
        let unhandled = outcome.is_err() && !state.handled;
        state.state = State::Settled(outcome.clone());
        (reactions, unhandled)
    };
    if unhandled {
        jobs.rejected.push(promise.clone());
    }
    let mut reactions = reactions;
    if plant::on("promise-reactions-reversed") {
        reactions.reverse();
    }
    for reaction in reactions {
        let outcome = outcome.clone();
        jobs.queue(Box::new(move |ctx: &mut Ctx<'_>| reaction(ctx, outcome)));
    }
}

/// PerformPromiseThen with no derived promise (an await's reaction, the harness's own): registered in order, or its
/// job queued at once when the promise has settled; the promise is handled from now on.
pub fn react(jobs: &mut Jobs, promise: &Obj, reaction: Reaction) {
    let settled = {
        let mut data = promise.borrow_mut();
        let Kind::Promise(state) = &mut data.kind else { return };
        state.handled = true;
        match &mut state.state {
            State::Pending(reactions) => {
                reactions.push(reaction);
                return;
            }
            State::Settled(outcome) => outcome.clone(),
        }
    };
    jobs.queue(Box::new(move |ctx: &mut Ctx<'_>| reaction(ctx, settled)));
}

/// Why a resolution is not reproduced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unthenable;

/// Promise Resolve Functions, step 7 on (no "already resolved" flag: see `resolving_functions`): the promise itself
/// rejects with a TypeError; a native promise is followed by the thenable job and its reaction; any other object with
/// a callable `then` is refused; anything else fulfils.
pub fn resolve(jobs: &mut Jobs, promise: &Obj, value: Value) -> Result<(), Unthenable> {
    if let Value::Object(object) = &value {
        if object.same(promise) {
            settle(jobs, promise, Err(error("TypeError", "client-engine: a promise resolved with itself")));
            return Ok(());
        }
        if let Some(thenable) = as_promise(&value) {
            // A promise whose own `then` member the module replaced would run that code: not reproduced.
            if thenable.borrow().props.has(&s("then")) {
                return Err(Unthenable);
            }
            let target = promise.clone();
            let follow: crate::ctx::Job = Box::new(move |ctx: &mut Ctx<'_>| {
                react(
                    ctx.jobs(),
                    &thenable,
                    Box::new(move |ctx: &mut Ctx<'_>, outcome: Outcome| match outcome {
                        Ok(value) => resolve_or_refuse(ctx, &target, value),
                        Err(reason) => {
                            settle(ctx.jobs(), &target, Err(reason));
                            Ok(())
                        }
                    }),
                );
                Ok(())
            });
            if plant::on("promise-thenable-one-job") {
                // The planted difference: the thenable job is skipped (one job early).
                return follow_now(jobs, promise, &value);
            }
            jobs.queue(follow);
            return Ok(());
        }
        if matches!(member(&value, &s("then")), Some(Value::Object(then)) if then.is_function()) {
            return Err(Unthenable);
        }
    }
    settle(jobs, promise, Ok(value));
    Ok(())
}

/// The planted difference's resolution: the reaction registered at once, no thenable job.
fn follow_now(jobs: &mut Jobs, promise: &Obj, thenable: &Value) -> Result<(), Unthenable> {
    let Some(thenable) = as_promise(thenable) else { return Ok(()) };
    let target = promise.clone();
    react(
        jobs,
        &thenable,
        Box::new(move |ctx: &mut Ctx<'_>, outcome: Outcome| match outcome {
            Ok(value) => resolve_or_refuse(ctx, &target, value),
            Err(reason) => {
                settle(ctx.jobs(), &target, Err(reason));
                Ok(())
            }
        }),
    );
    Ok(())
}

/// `resolve` from inside a job or a call: a refused resolution stops the case (`unplaced`).
pub fn resolve_or_refuse(ctx: &mut Ctx<'_>, promise: &Obj, value: Value) -> Js<()> {
    match resolve(ctx.jobs(), promise, value) {
        Ok(()) => Ok(()),
        Err(Unthenable) => Err(ctx.refuse("a promise resolved with an object whose then is code this engine does not have".into())),
    }
}

/// `promise.then(onFulfilled, onRejected)` on a native promise: the derived promise.
pub fn then(jobs: &mut Jobs, promise: &Obj, on_fulfilled: Option<Handler>, on_rejected: Option<Handler>) -> Obj {
    let derived = new_promise();
    let target = derived.clone();
    react(
        jobs,
        promise,
        Box::new(move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let result = match outcome {
                Ok(value) => match on_fulfilled {
                    Some(handler) => handler(ctx, value),
                    None => Ok(value),
                },
                Err(reason) => match on_rejected {
                    Some(handler) => handler(ctx, reason),
                    None => Err(reason),
                },
            };
            if ctx.halted() {
                return Err(Value::Undefined);
            }
            match result {
                Ok(value) => resolve_or_refuse(ctx, &target, value),
                Err(reason) => {
                    settle(ctx.jobs(), &target, Err(reason));
                    Ok(())
                }
            }
        }),
    );
    derived
}

/// `promise.catch(onRejected)` (`then(undefined, onRejected)`).
pub fn catch(jobs: &mut Jobs, promise: &Obj, on_rejected: Handler) -> Obj {
    then(jobs, promise, None, Some(on_rejected))
}

/// `PromiseResolve(%Promise%, value)`: a native promise whose constructor is `%Promise%` is itself; anything else a
/// promise resolved with it (a thenable that is no native promise is refused there).
pub fn promise_resolve(ctx: &mut Ctx<'_>, value: Value) -> Js<Obj> {
    match as_promise(&value) {
        Some(promise) if !promise.borrow().props.has(&s("constructor")) => Ok(promise),
        Some(_) => Err(ctx.refuse("Promise.resolve of a promise whose constructor the module replaced".into())),
        None => {
            let made = new_promise();
            resolve_or_refuse(ctx, &made, value)?;
            Ok(made)
        }
    }
}

/// What `promise.finally` runs (`onFinally`, called with no argument): what it returns, or what it throws.
pub type OnFinally = Rc<dyn Fn(&mut Ctx<'_>) -> Js>;

/// `promise.finally(onFinally)` with a callable `onFinally` (ECMA-262 §27.2.5.3, package C8): `then(thenFinally,
/// catchFinally)`, where each calls `onFinally()` in the reaction's job (one job after the promise settles), takes
/// `PromiseResolve(%Promise%, result)` and returns `p.then(() => value)` (or `p.then(() => { throw reason })`), so the
/// derived promise follows a promise (the thenable jobs). This is V8's count (the reference, decision CD2):
/// JavaScriptCore settles the derived promise of a plain `.finally` sooner (OD3); `onFinally` itself runs in the same
/// job on both, so a family whose derived promise nobody observes gives the same order on both engines.
pub fn finally(jobs: &mut Jobs, promise: &Obj, on_finally: OnFinally) -> Obj {
    let again = on_finally.clone();
    if plant::on("promise-finally-one-job-late") {
        // The planted difference: `onFinally` runs one job after the reaction's (a `.finally` split in two).
        let late = on_finally.clone();
        return then(
            jobs,
            promise,
            Some(Box::new(move |ctx: &mut Ctx<'_>, value: Value| {
                ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| late(ctx).map(|_| ())));
                Ok(value)
            })),
            None,
        );
    }
    then(
        jobs,
        promise,
        Some(Box::new(move |ctx: &mut Ctx<'_>, value: Value| {
            let result = on_finally(ctx)?;
            if plant::on("promise-finally-value-direct") {
                // The planted difference: the derived promise is resolved with the value, not through `p.then`.
                return Ok(value);
            }
            let settled = promise_resolve(ctx, result)?;
            let derived = then(ctx.jobs(), &settled, Some(Box::new(move |_: &mut Ctx<'_>, _: Value| Ok(value))), None);
            Ok(Value::Object(derived))
        })),
        Some(Box::new(move |ctx: &mut Ctx<'_>, reason: Value| {
            let result = again(ctx)?;
            let settled = promise_resolve(ctx, result)?;
            let derived = then(ctx.jobs(), &settled, Some(Box::new(move |_: &mut Ctx<'_>, _: Value| Err(reason))), None);
            Ok(Value::Object(derived))
        })),
    )
}

/// The JavaScript engine whose job order the model takes at an engine-dependent site (decision CD6, as OD3 for the
/// scheduler core): V8 is the reference (the desktop renderer runs it); JavaScriptCore only when the runner was told
/// the recording was made on it (the harness passes the container header's `engine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Engine {
    #[default]
    V8,
    JavaScriptCore,
}

impl Engine {
    /// The protocol's name of an engine (`open`'s `engine`): `v8` or `javascriptcore`; `None` for any other.
    pub fn named(name: &str) -> Option<Engine> {
        match name {
            "v8" => Some(Engine::V8),
            "javascriptcore" => Some(Engine::JavaScriptCore),
            _ => None,
        }
    }
}

/// The engine-dependent sites (decision CD6): every place the engines take a different number of jobs, by an id the
/// call names (`finally_by_engine`) and the TypeScript it ports. Only these and one message read the engine setting
/// (the default abort reason's text, `signal::abort`, package C26); any further difference in job order found goes on
/// this list the same way. packages/native/DOCUMENTATION.md lists the same sites.
pub const ENGINE_DEPENDENT_SITES: &[(&str, &str)] = &[
    (
        "session-history.startMetadata",
        "sync/session-history.ts:389 startMetadata's `.finally(() => { if (this.metadataInflight.get(key) === promise) this.metadataInflight.delete(key) })`, whose derived promise is the metadata promise `ensureRenderable` awaits through `Promise.all`",
    ),
    (
        "event-pipeline.loop",
        "sync/event-pipeline.ts:1167 the connection loop's `(async () => { ... })().finally(flushAll)`, whose derived promise nobody holds",
    ),
    (
        "session-message-loader.startLoad",
        "sync/session-message-loader.ts:554 startLoad's `.finally(() => { if (entry.inflight === promise) entry.inflight = null })`, whose derived promise is the entry's `inflight`, which `ensure`, `prefetch`, `loadOlder` and `refreshTail` hand on or chain",
    ),
    (
        "session-message-loader.ensurePlanSelection",
        "sync/session-message-loader.ts:665 ensurePlanSelection's `.finally(() => { if (entry.planSelectionOwner === owner) entry.planSelectionOwner = null })`, whose derived promise is the owner's promise a selected `ensure` answers",
    ),
    (
        "session-message-loader.loadToolOutput",
        "sync/session-message-loader.ts:403 loadToolOutput's `(async () => { ... })().finally(() => { this.toolOutputLoads.delete(key) })`, whose derived promise `loadToolOutput` answers and shares in `toolOutputLoads`",
    ),
    (
        "provider-catalog-recovery.operation",
        "sync/provider-catalog-recovery.ts:25 `.catch(() => {}).finally(() => { pending.delete(scope) })`, whose derived promise only the closure's `pending` Map holds",
    ),
    (
        "input-store.enqueueAttachmentPersistence",
        "sync/input-store.ts:113 enqueueAttachmentPersistence's `.finally(() => { if (attachmentPersistenceQueues.get(targetKey) === next) { attachmentPersistenceQueues.delete(targetKey); trimAttachmentCache() } })`, whose derived promise is the target's queue entry, which the next persistence of that target chains on and `waitForComposerAttachmentPersistenceForTests` awaits through `Promise.all`",
    ),
    (
        "global-sessions-store.queueRefresh",
        "stores/useGlobalSessionsStore.ts:1088 queueGlobalSessionsRefreshAfterMutation's `runRefreshLoop().finally(() => { postMutationRefreshPromise = null; ... })`, whose derived promise every caller gets",
    ),
];

/// `promise.finally(onFinally)` at the engine-dependent site `site` (one of `ENGINE_DEPENDENT_SITES`): V8's steps
/// (`finally`) under the V8 setting, JavaScriptCore's (`finally_plain`) under that one.
pub fn finally_by_engine(jobs: &mut Jobs, promise: &Obj, on_finally: OnFinally, site: &'static str) -> Obj {
    debug_assert!(ENGINE_DEPENDENT_SITES.iter().any(|(id, _)| *id == site), "{site} is no engine-dependent site");
    let engine = if plant::on("promise-engine-settings-swapped") {
        // The planted difference: each setting takes the other engine's steps.
        match jobs.engine {
            Engine::V8 => Engine::JavaScriptCore,
            Engine::JavaScriptCore => Engine::V8,
        }
    } else {
        jobs.engine
    };
    match engine {
        Engine::V8 => finally(jobs, promise, on_finally),
        Engine::JavaScriptCore => finally_plain(jobs, promise, on_finally),
    }
}

/// `promise.finally(onFinally)` as JavaScriptCore (Bun 1.4.4) runs it when `onFinally` returns no thenable: one
/// reaction, as `then` (the value passed on, the reason thrown again, what `onFinally` throws thrown instead), so the
/// derived promise settles in the job `onFinally` runs in. Measured there: a `.finally(() => undefined).then(...)`
/// runs one job after a `then` on the same settled promise (V8: three). An `onFinally` that returns a thenable takes
/// two jobs there, neither the specification's steps nor one reaction: that is refused, never guessed.
pub fn finally_plain(jobs: &mut Jobs, promise: &Obj, on_finally: OnFinally) -> Obj {
    let again = on_finally.clone();
    let plain = |ctx: &mut Ctx<'_>, result: &Value| -> Js<()> {
        let thenable = as_promise(result).is_some() || matches!(member(result, &s("then")), Some(Value::Object(then)) if then.is_function());
        if thenable {
            return Err(ctx.refuse("a .finally callback that returned a thenable under the JavaScriptCore setting (its job count is not modelled)".into()));
        }
        Ok(())
    };
    then(
        jobs,
        promise,
        Some(Box::new(move |ctx: &mut Ctx<'_>, value: Value| {
            let result = on_finally(ctx)?;
            plain(ctx, &result)?;
            Ok(value)
        })),
        Some(Box::new(move |ctx: &mut Ctx<'_>, reason: Value| {
            let result = again(ctx)?;
            plain(ctx, &result)?;
            Err(reason)
        })),
    )
}

/// A function the engine made (an arrow function's name is `""`).
pub fn closure(name: &str, code: Native) -> Value {
    Value::Object(Obj::new(Kind::Closure { name: s(name), code }, Props::default()))
}

/// CreateResolvingFunctions: `resolve` and `reject` sharing one "already resolved" flag.
pub fn resolving_functions(promise: &Obj) -> (Value, Value) {
    let already = Rc::new(Cell::new(false));
    let (target, done) = (promise.clone(), already.clone());
    let resolve_fn = closure(
        "",
        Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
            if done.get() {
                return Ok(Value::Undefined);
            }
            done.set(true);
            resolve_or_refuse(ctx, &target, args.first().cloned().unwrap_or(Value::Undefined))?;
            Ok(Value::Undefined)
        }),
    );
    let target = promise.clone();
    let reject_fn = closure(
        "",
        Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
            if already.get() {
                return Ok(Value::Undefined);
            }
            already.set(true);
            settle(ctx.jobs(), &target, Err(args.first().cloned().unwrap_or(Value::Undefined)));
            Ok(Value::Undefined)
        }),
    );
    (resolve_fn, reject_fn)
}

/// `new Promise(executor)`: the executor runs at once with the resolving functions; what it throws rejects the
/// promise unless it was resolved already.
pub fn construct(ctx: &mut Ctx<'_>, executor: impl FnOnce(&mut Ctx<'_>, Value, Value) -> Js<()>) -> Js<Obj> {
    let promise = new_promise();
    let (resolve_fn, reject_fn) = resolving_functions(&promise);
    if let Err(thrown) = executor(ctx, resolve_fn, reject_fn.clone()) {
        if ctx.halted() {
            return Err(thrown);
        }
        ctx.call(&reject_fn, &[thrown], "reject")?;
    }
    Ok(promise)
}

/// Where an async function's body stands after running up to an `await` or its end.
pub enum Flow {
    /// It returned this value.
    Return(Value),
    /// It suspended on an `await`; the task goes on in that await's reaction.
    Suspended,
}

/// An async function's call: its promise, and its body run at once (one task).
pub fn async_call(ctx: &mut Ctx<'_>, body: impl FnOnce(&mut Ctx<'_>, &Obj) -> Js<Flow>) -> Js<Obj> {
    let promise = new_promise();
    let result = body(ctx, &promise);
    finish(ctx, &promise, result)?;
    Ok(promise)
}

/// The task's body ran to a return, a throw or an await: the function's promise resolved or rejected accordingly.
fn finish(ctx: &mut Ctx<'_>, promise: &Obj, result: Js<Flow>) -> Js<()> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    match result {
        Ok(Flow::Suspended) => Ok(()),
        Ok(Flow::Return(value)) => resolve_or_refuse(ctx, promise, value),
        Err(reason) => {
            settle(ctx.jobs(), promise, Err(reason));
            Ok(())
        }
    }
}

/// `await value` inside the task whose promise is `task`: always suspends; the task goes on with `rest` in the job of
/// the reaction (`Ok` the value, `Err` what to throw at the await).
pub fn await_value(ctx: &mut Ctx<'_>, task: &Obj, value: Value, rest: impl FnOnce(&mut Ctx<'_>, Outcome) -> Js<Flow> + 'static) -> Js<Flow> {
    // PromiseResolve(%Promise%, value): a native promise is awaited as it is; anything else becomes a promise resolved
    // with it (a thenable that is no native promise is refused there).
    let awaited = match as_promise(&value) {
        Some(promise) if !promise.borrow().props.has(&s("constructor")) => promise,
        Some(_) => return Err(ctx.refuse("an await of a promise whose constructor the module replaced".into())),
        None => {
            let made = new_promise();
            resolve_or_refuse(ctx, &made, value)?;
            made
        }
    };
    let task = task.clone();
    let resume: Reaction = Box::new(move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let result = rest(ctx, outcome);
        finish(ctx, &task, result)
    });
    if plant::on("promise-await-extra-job") {
        // The planted difference: an await split in two (one job late).
        let jobs = ctx.jobs();
        react(
            jobs,
            &awaited,
            Box::new(move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| resume(ctx, outcome)));
                Ok(())
            }),
        );
        return Ok(Flow::Suspended);
    }
    if plant::on("promise-await-merged") {
        // The planted difference: an await of a settled promise does not suspend (the task goes on in this job).
        let settled = match &awaited.borrow().kind {
            Kind::Promise(PromiseData {
                state: State::Settled(outcome),
                ..
            }) => Some(outcome.clone()),
            _ => None,
        };
        if let Some(outcome) = settled {
            resume(ctx, outcome)?;
            return Ok(Flow::Suspended);
        }
    }
    react(ctx.jobs(), &awaited, resume);
    Ok(Flow::Suspended)
}

/// `Promise.race(items)` (ECMA-262 §27.2.4.5, `PerformPromiseRace`) for a list the module builds: a fresh promise and
/// its resolving functions; for each item in order `Promise.resolve(item)` (a native promise as it is, anything else
/// a promise resolved with it) and `.then(resolve, reject)` on that, whose derived promise nobody holds. The first
/// item to settle settles the race (the resolving functions share one "already resolved" flag); each `then` is one
/// reaction, so the race settles one job after its winner, and resolving it with a promise costs the thenable jobs.
pub fn race(ctx: &mut Ctx<'_>, items: &[Value]) -> Js<Obj> {
    let raced = new_promise();
    let (resolve_fn, reject_fn) = resolving_functions(&raced);
    for item in items {
        // PromiseResolve(%Promise%, item): a native promise whose constructor is %Promise% is itself.
        let next = match as_promise(item) {
            Some(promise) if !promise.borrow().props.has(&s("constructor")) && !promise.borrow().props.has(&s("then")) => promise,
            Some(_) => return Err(ctx.refuse("Promise.race of a promise whose then or constructor the module replaced".into())),
            None => {
                let made = new_promise();
                resolve_or_refuse(ctx, &made, item.clone())?;
                made
            }
        };
        let (on_value, on_reason) = (resolve_fn.clone(), reject_fn.clone());
        let fulfilled: Handler = if plant::on("promise-race-one-job-late") {
            // The planted difference: the race is resolved one job after its winner's reaction.
            Box::new(move |ctx: &mut Ctx<'_>, value: Value| {
                ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| ctx.call(&on_value, &[value], "resolve").map(|_| ())));
                Ok(Value::Undefined)
            })
        } else {
            Box::new(move |ctx: &mut Ctx<'_>, value: Value| ctx.call(&on_value, &[value], "resolve"))
        };
        let rejected: Handler = Box::new(move |ctx: &mut Ctx<'_>, reason: Value| ctx.call(&on_reason, &[reason], "reject"));
        let (fulfilled, rejected) = if plant::on("promise-race-handlers-swapped") {
            (rejected, fulfilled)
        } else {
            (fulfilled, rejected)
        };
        let _ = then(ctx.jobs(), &next, Some(fulfilled), Some(rejected));
    }
    Ok(raced)
}

/// `Promise.allSettled(items)` (ECMA-262 §27.2.4.2, `PerformPromiseAllSettled`, package C9) for a list the module
/// builds: a fresh promise; `remainingElementsCount` starts at 1; for each item in order a slot in the values list,
/// `Promise.resolve(item)` (a native promise as it is, anything else a promise resolved with it), the count raised by
/// one, and `.then(onFulfilled, onRejected)` on that, whose derived promise nobody holds. Each element function
/// (guarded by its own "already called" flag) stores `{ status: "fulfilled", value }` or `{ status: "rejected", reason }`
/// at its index and lowers the count; the one that brings it to 0 resolves the promise with the values array (an
/// array, so no thenable job). After the loop the count is lowered once more (an empty list resolves at once). The
/// promise therefore fulfils in the reaction job of the last item to settle, and is never rejected.
pub fn all_settled(ctx: &mut Ctx<'_>, items: &[Value]) -> Js<Obj> {
    let result = new_promise();
    let values: Rc<std::cell::RefCell<Vec<Value>>> = Rc::default();
    let remaining = Rc::new(Cell::new(1usize));
    let finish = {
        let (values, result) = (values.clone(), result.clone());
        Rc::new(move |ctx: &mut Ctx<'_>| {
            let array = Value::Object(Obj::array(values.borrow().clone()));
            if plant::on("promise-all-settled-one-job-late") {
                // The planted difference: the values are handed over one job after the last element settled.
                let result = result.clone();
                ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
                    settle(ctx.jobs(), &result, Ok(array));
                    Ok(())
                }));
                return;
            }
            settle(ctx.jobs(), &result, Ok(array));
        })
    };
    for (index, item) in items.iter().enumerate() {
        values.borrow_mut().push(Value::Undefined);
        // PromiseResolve(%Promise%, item): a native promise whose constructor is %Promise% is itself.
        let next = match as_promise(item) {
            Some(promise) if !promise.borrow().props.has(&s("constructor")) && !promise.borrow().props.has(&s("then")) => promise,
            Some(_) => return Err(ctx.refuse("Promise.allSettled of a promise whose then or constructor the module replaced".into())),
            None => {
                let made = new_promise();
                resolve_or_refuse(ctx, &made, item.clone())?;
                made
            }
        };
        remaining.set(remaining.get() + 1);
        let called = Rc::new(Cell::new(false));
        let element = {
            let (values, remaining, finish, called) = (values.clone(), remaining.clone(), finish.clone(), called.clone());
            Rc::new(move |ctx: &mut Ctx<'_>, status: &str, key: &str, value: Value| {
                if called.replace(true) {
                    return;
                }
                let (status, key) = if plant::on("promise-all-settled-status-swapped") {
                    (
                        if status == "fulfilled" { "rejected" } else { "fulfilled" },
                        if key == "value" { "reason" } else { "value" },
                    )
                } else {
                    (status, key)
                };
                let entry = Value::Object(Obj::object_from(vec![(s("status"), Value::str(status)), (s(key), value)]));
                if plant::on("promise-all-settled-settle-order") {
                    // The planted difference: the values are listed in the order the items settled, not by index.
                    let mut values = values.borrow_mut();
                    let at = values.iter().position(|slot| matches!(slot, Value::Undefined)).unwrap_or(index);
                    values[at] = entry;
                } else {
                    values.borrow_mut()[index] = entry;
                }
                remaining.set(remaining.get() - 1);
                if remaining.get() == 0 || plant::on("promise-all-settled-first-settles") {
                    // (The planted difference `promise-all-settled-first-settles`: the first item to settle settles it.)
                    finish(ctx);
                }
            })
        };
        let on_rejected = element.clone();
        let fulfilled: Handler = Box::new(move |ctx: &mut Ctx<'_>, value: Value| {
            element(ctx, "fulfilled", "value", value);
            Ok(Value::Undefined)
        });
        let rejected: Handler = Box::new(move |ctx: &mut Ctx<'_>, reason: Value| {
            on_rejected(ctx, "rejected", "reason", reason);
            Ok(Value::Undefined)
        });
        let _ = then(ctx.jobs(), &next, Some(fulfilled), Some(rejected));
    }
    remaining.set(remaining.get() - 1);
    if remaining.get() == 0 {
        finish(ctx);
    }
    Ok(result)
}

/// `Promise.all(items)` (ECMA-262 §27.2.4.1, `PerformPromiseAll`, package C16b) for a list the module builds: a fresh
/// promise and its resolving functions (one "already resolved" flag); `remainingElementsCount` starts at 1; for each
/// item in order a slot in the values list, `Promise.resolve(item)` (a native promise as it is, anything else a promise
/// resolved with it), the count raised by one, and `.then(resolveElement, reject)` on that, whose derived promise
/// nobody holds. Each resolve element function (guarded by its own "already called" flag) stores its value at its index
/// and lowers the count; the one that brings it to 0 resolves the promise with the values array (an array, so no
/// thenable job). A rejection rejects the promise at once through the shared reject function (a later one is ignored).
/// After the loop the count is lowered once more (an empty list resolves at once). So the promise fulfils in the
/// reaction job of the last item to fulfil, or rejects in that of the first to reject.
pub fn all(ctx: &mut Ctx<'_>, items: &[Value]) -> Js<Obj> {
    let result = new_promise();
    let (resolve_fn, reject_fn) = resolving_functions(&result);
    let values: Rc<std::cell::RefCell<Vec<Value>>> = Rc::default();
    let remaining = Rc::new(Cell::new(1usize));
    let finish = {
        let (values, resolve_fn) = (values.clone(), resolve_fn.clone());
        Rc::new(move |ctx: &mut Ctx<'_>| -> Js<()> {
            let array = Value::Object(Obj::array(values.borrow().clone()));
            if plant::on("promise-all-one-job-late") {
                // The planted difference: the values are handed over one job after the last element fulfilled.
                let resolve_fn = resolve_fn.clone();
                ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| ctx.call(&resolve_fn, &[array], "resolve").map(|_| ())));
                return Ok(());
            }
            ctx.call(&resolve_fn, &[array], "resolve").map(|_| ())
        })
    };
    for (index, item) in items.iter().enumerate() {
        values.borrow_mut().push(Value::Undefined);
        // PromiseResolve(%Promise%, item): a native promise whose constructor is %Promise% is itself.
        let next = match as_promise(item) {
            Some(promise) if !promise.borrow().props.has(&s("constructor")) && !promise.borrow().props.has(&s("then")) => promise,
            Some(_) => return Err(ctx.refuse("Promise.all of a promise whose then or constructor the module replaced".into())),
            None => {
                let made = new_promise();
                resolve_or_refuse(ctx, &made, item.clone())?;
                made
            }
        };
        remaining.set(remaining.get() + 1);
        let called = Rc::new(Cell::new(false));
        let fulfilled: Handler = {
            let (values, remaining, finish) = (values.clone(), remaining.clone(), finish.clone());
            Box::new(move |ctx: &mut Ctx<'_>, value: Value| {
                if called.replace(true) {
                    return Ok(Value::Undefined);
                }
                let at = if plant::on("promise-all-settle-order") {
                    // The planted difference: the values are listed in the order the items fulfilled, not by index.
                    values.borrow().iter().position(|slot| matches!(slot, Value::Undefined)).unwrap_or(index)
                } else {
                    index
                };
                values.borrow_mut()[at] = value;
                remaining.set(remaining.get() - 1);
                if remaining.get() == 0 {
                    finish(ctx)?;
                }
                Ok(Value::Undefined)
            })
        };
        let on_reason = reject_fn.clone();
        let rejected: Handler = if plant::on("promise-all-rejection-ignored") {
            // The planted difference: a rejected item leaves the promise pending.
            Box::new(|_: &mut Ctx<'_>, _: Value| Ok(Value::Undefined))
        } else {
            Box::new(move |ctx: &mut Ctx<'_>, reason: Value| ctx.call(&on_reason, &[reason], "reject"))
        };
        let _ = then(ctx.jobs(), &next, Some(fulfilled), Some(rejected));
    }
    remaining.set(remaining.get() - 1);
    if remaining.get() == 0 {
        finish(ctx)?;
    }
    Ok(result)
}
