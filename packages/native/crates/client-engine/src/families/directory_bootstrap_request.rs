//! `packages/ui/src/sync/directory-bootstrap-request.ts` (family `directory-bootstrap-request`, package C7): one
//! bounded directory bootstrap request, with `retry` and `isTransientError` of `sync/retry.ts` inlined (the port
//! map's note). The module has no state: each call is an async function (one task, `promise::async_call`) that makes
//! an `AbortController`, reads `performance.now()` (a clock effect), sets the deadline timer (its callback, a
//! closure of this engine, aborts the controller with the module's own error), and races `retry` of the injected
//! `request` port (an async function of its own: `return await` the port's answer, a backoff timer between attempts)
//! against a promise the abort rejects; its `finally` clears the deadline timer, removes the abort listener and reads
//! the clock again for the platform's performance measure (no observable of the recording's beyond that read).
//!
//! Each JavaScript `await` is one `promise::await_value`, `Promise.race` is `promise::race`, `new Promise` is
//! `promise::construct`: the job order is the model's, checked against the ledger's job layer by `tests/job_order.rs`
//! on the race's shape.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Value, get, get_opt, s, to_string, truthy};
use crate::plant;
use crate::promise::{self, Flow, Outcome};
use crate::signal;

use super::store::record;
use super::{Injected, arg};

pub const EXPORTS: &[&str] = &["directoryBootstrapRequest"];

/// The transport call the request bounds is a port (the port map's injected item: the argument itself).
pub const INJECTED: &[Injected] = &[Injected {
    entry: "directoryBootstrapRequest",
    member: None,
    arg: 1,
    key: None,
    name: "request",
    only_function: false,
    collections: false,
}];

/// `retry.ts`'s `TRANSIENT_MESSAGES`.
const TRANSIENT_MESSAGES: &[&str] = &[
    "load failed",
    "network connection was lost",
    "network request failed",
    "failed to fetch",
    "econnreset",
    "econnrefused",
    "etimedout",
    "socket hang up",
    "opencode api unavailable",
    "503",
    "502",
];

/// `retry`'s defaults (`attempts = 3, delay = 500, factor = 2, maxDelay = 10000`); `retryIf` is always given here.
const ATTEMPTS: u32 = 3;
const DELAY_MS: f64 = 500.0;
const FACTOR: f64 = 2.0;
const MAX_DELAY_MS: f64 = 10_000.0;
const TIMEOUT_MS: f64 = 30_000.0;

/// Whether `needle` occurs in `text` (`String.prototype.includes`).
fn includes(text: &[u16], needle: &[u16]) -> bool {
    needle.is_empty() || text.windows(needle.len()).any(|window| window == needle)
}

/// `isTransientError(error)` of `sync/retry.ts`.
pub fn is_transient_error(error: &Value) -> Js<bool> {
    if !truthy(error) {
        return Ok(false);
    }
    // `String(error instanceof Error ? error.message : error).toLowerCase()`
    let is_error = matches!(error, Value::Object(object) if matches!(object.borrow().kind, Kind::Error { .. }));
    let text = if is_error { get(error, "message", "error.message")? } else { error.clone() };
    let message = crate::js::string::to_lower_case(&to_string(&text)?);
    if !plant::on("dbr-transient-messages-ignored") && TRANSIENT_MESSAGES.iter().any(|known| includes(&message, &s(known))) {
        return Ok(true);
    }
    // `(error as { status?: number })?.status`: a number in [500, 600).
    let status = get_opt(error, "status");
    if let Value::Number(status) = status
        && (500.0..600.0).contains(&status)
        && !plant::on("dbr-transient-status-ignored")
    {
        return Ok(true);
    }
    Ok(false)
}

/// What one request's task and its continuations share.
struct Run {
    name: Value,
    request: Value,
    signal: Obj,
    timer: Value,
    /// `onAbort`, once the `aborted` promise's executor made it.
    on_abort: RefCell<Option<Value>>,
}

/// `retry`'s state: its task and the error of the last attempt (`lastError`).
struct Retry {
    run: Rc<Run>,
    task: Obj,
    last_error: RefCell<Value>,
}

/// `retry(() => { signal.throwIfAborted(); return request(signal) }, { retryIf })`: the async function's promise.
fn retry(ctx: &mut Ctx<'_>, run: &Rc<Run>) -> Js<Obj> {
    let run = run.clone();
    promise::async_call(ctx, move |ctx, task| {
        let state = Rc::new(Retry {
            run,
            task: task.clone(),
            last_error: RefCell::new(Value::Undefined),
        });
        attempt(ctx, &state, 0)
    })
}

/// One turn of `for (let attempt = 0; attempt < attempts; attempt++) { try { return await fn() } catch ... }`.
fn attempt(ctx: &mut Ctx<'_>, state: &Rc<Retry>, at: u32) -> Js<Flow> {
    let attempts = if plant::on("dbr-retry-once") { ATTEMPTS - 1 } else { ATTEMPTS };
    if at >= attempts {
        // `throw lastError` (only reached when `attempts` is spent without a throw, which the catch makes impossible).
        return Err(state.last_error.borrow().clone());
    }
    // `fn()`: `signal.throwIfAborted(); return request(signal)`.
    let called = signal::throw_if_aborted(&state.run.signal).and_then(|()| {
        let request = state.run.request.clone();
        let args = if plant::on("dbr-request-signal-dropped") {
            Vec::new()
        } else {
            vec![Value::Object(state.run.signal.clone())]
        };
        ctx.call(&request, &args, "request")
    });
    let value = match called {
        Ok(value) => value,
        Err(error) => return caught(ctx, state, at, error),
    };
    if plant::on("dbr-retry-return-without-await") {
        // The planted difference: `return fn()` (the await dropped): a rejection passes the catch by.
        return Ok(Flow::Return(value));
    }
    let resumed = state.clone();
    let task = state.task.clone();
    promise::await_value(ctx, &task, value, move |ctx: &mut Ctx<'_>, outcome: Outcome| match outcome {
        Ok(value) => Ok(Flow::Return(value)),
        Err(error) => caught(ctx, &resumed, at, error),
    })
}

/// The `catch (error)`: the last attempt or an error `retryIf` refuses is thrown; else a backoff sleep
/// (`await new Promise(resolve => setTimeout(resolve, wait))`) and the next attempt.
fn caught(ctx: &mut Ctx<'_>, state: &Rc<Retry>, at: u32, error: Value) -> Js<Flow> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    *state.last_error.borrow_mut() = error.clone();
    let attempts = if plant::on("dbr-retry-once") { ATTEMPTS - 1 } else { ATTEMPTS };
    // `retryIf: error => !signal.aborted && isTransientError(error)`
    if at == attempts - 1 || signal::aborted(&state.run.signal) || !is_transient_error(&error)? {
        return Err(error);
    }
    let factor = if plant::on("dbr-backoff-flat") { 1.0 } else { FACTOR };
    let wait = (DELAY_MS * factor.powi(at as i32)).min(MAX_DELAY_MS);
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

/// The `finally` applied to the `try` block's completion (a suspension passes through: the continuation that
/// resumes the task applies it to its own completion). What the `finally` throws replaces the completion.
fn finally(ctx: &mut Ctx<'_>, run: &Rc<Run>, completion: Js<Flow>) -> Js<Flow> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    if matches!(completion, Ok(Flow::Suspended)) {
        return completion;
    }
    if !plant::on("dbr-finally-timer-kept") {
        ctx.clear_timer(&run.timer)?;
    }
    if let Some(listener) = run.on_abort.borrow().as_ref() {
        signal::remove_listener(&run.signal, listener);
    }
    // `devryan-directory-${name}`: the template's ToString is the part that can throw; `performance.clearMeasures`
    // and `performance.measure` make no observable, `performance.now()` a clock read.
    to_string(&run.name)?;
    ctx.performance_now()?;
    completion
}

/// The `try` block up to its await: the abort promise, the retried request and the race.
fn race_request(ctx: &mut Ctx<'_>, task: &Obj, run: &Rc<Run>) -> Js<Flow> {
    signal::throw_if_aborted(&run.signal)?;
    // `new Promise<never>((_, reject) => { onAbort = () => reject(signal.reason); signal.addEventListener(...) })`
    let made = run.clone();
    let aborted = promise::construct(ctx, move |_, _, reject_fn| {
        let target = made.signal.clone();
        let on_abort = promise::closure(
            "onAbort",
            Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
                let reason = if plant::on("dbr-abort-reason-dropped") {
                    Value::Undefined
                } else {
                    signal::reason(&target)
                };
                ctx.call(&reject_fn, &[reason], "reject")
            }),
        );
        *made.on_abort.borrow_mut() = Some(on_abort.clone());
        signal::add_listener(&made.signal, on_abort, true);
        Ok(())
    })?;
    let work = retry(ctx, run)?;
    let awaited = promise::race(ctx, &[Value::Object(work), Value::Object(aborted)])?;
    let resumed = run.clone();
    promise::await_value(ctx, task, Value::Object(awaited), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let completion = match outcome {
            // `outcome = "completed"`: only the platform's measure reads it.
            Ok(result) => Ok(Flow::Return(result)),
            Err(error) => Err(error),
        };
        finally(ctx, &resumed, completion)
    })
}

/// `directoryBootstrapRequest(name, request, options = {})`: the async function's promise.
fn directory_bootstrap_request(ctx: &mut Ctx<'_>, args: &[Value]) -> Js {
    let (name, request, given) = (arg(args, 0), arg(args, 1), arg(args, 2));
    let task = promise::async_call(ctx, move |ctx, task| {
        let options = if matches!(given, Value::Undefined) { record(&[]) } else { given };
        let controller = signal::signal(false, Value::Undefined);
        let given_signal = get(&options, "signal", "options.signal")?;
        let signal = if truthy(&given_signal) {
            signal::any(&[given_signal, Value::Object(controller.clone())])?
        } else {
            controller.clone()
        };
        ctx.performance_now()?;
        let (aborting, label) = (controller, name.clone());
        let on_deadline = promise::closure(
            "",
            Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
                let tail = if plant::on("dbr-timeout-message") {
                    " timed out."
                } else {
                    " timed out. Retry to reconnect."
                };
                let message: Vec<u16> = [&s("Preparing directory: ")[..], &to_string(&label)?[..], &s(tail)[..]].concat();
                let made = Value::Object(Obj::new(
                    Kind::Error {
                        class: s("Error"),
                        name: s("Error"),
                        message: message.into(),
                        cause: None,
                    },
                    crate::js::Props::default(),
                ));
                signal::abort(ctx, &aborting, made)?;
                Ok(Value::Undefined)
            }),
        );
        let timeout = get(&options, "timeoutMs", "options.timeoutMs")?;
        let delay = if !timeout.is_nullish() {
            timeout
        } else if plant::on("dbr-timeout-default-short") {
            Value::Number(3_000.0)
        } else {
            Value::Number(TIMEOUT_MS)
        };
        let timer = ctx.set_timer(&on_deadline, &[], &delay, false)?;
        let run = Rc::new(Run {
            name,
            request,
            signal,
            timer,
            on_abort: RefCell::new(None),
        });
        let completion = race_request(ctx, task, &run);
        finally(ctx, &run, completion)
    })?;
    Ok(Value::Object(task))
}

/// The module's exports, called by name.
pub fn call(ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    match export {
        "directoryBootstrapRequest" => Some(directory_bootstrap_request(ctx, args)),
        _ => None,
    }
}
