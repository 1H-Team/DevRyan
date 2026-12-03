//! Test-only (`test-hooks`): the Rust side of the read-only methods' job
//! order test (`scripts/ledger-native/ledger-jobs-differential.mjs`), the
//! twin of `scripts/ledger-native/ledger-js-arm.mjs`. One request per line,
//! one answer line each, on a loop with the real clock:
//!
//! - `{steps, abort?, directory}`: steps against one ledger runtime made for
//!   the storage `directory` (one per storage, kept across requests, as the
//!   JavaScript arm keeps its `createSessionMutationRuntime`), each awaited
//!   in turn inside one execution context with a signal (aborted before the
//!   call when `abort` is `'before'`). Steps: `{s: 'call', method, input}`
//!   (the runtime's method, as the worker calls it), `{s: 'ticks', n}` (a
//!   chain of `n` jobs) and `{s: 'settleOrder', steps}` (the order the steps
//!   given, all started at once, settle in: where no I/O intervenes, that
//!   order counts the methods' jobs).
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::ctx::{Ctx, Remote, run_in_remote_execution_context};
use crate::host::{self, EventLoop, RealClock};
use crate::js::{Promise, Resolution, async_fn};
use crate::ledger::{Ledger, LedgerRuntime};
use crate::runtime::{Observers, Runtime, Scope};
use crate::signal::Controller;
use crate::store_program::show;
use crate::value::{JsError, W, to_js_string, to_number};
use crate::{Ret, WPromise};

/// No host observers: the JavaScript arm's runtime is made without any.
struct NoObservers;

impl Observers for NoObservers {
    fn has(&self, _observer: &str) -> bool {
        false
    }

    fn callback(&self, _observer: &str, _payload: W, _scope: &Scope) -> WPromise {
        Promise::resolve(Resolution::Value(W::Undefined))
    }

    fn observe(&self, _observer: &str, _payload: W, _scope: &Scope) -> Result<(), W> {
        Ok(())
    }
}

thread_local! {
    static RUNTIMES: RefCell<HashMap<String, Rc<LedgerRuntime>>> = RefCell::new(HashMap::new());
}

fn text(value: &W) -> String {
    to_js_string(value).to_string_lossy()
}

fn list(value: &W) -> Vec<W> {
    match value {
        W::Array(items) => items.clone(),
        _ => Vec::new(),
    }
}

fn error_with(code: &str, message: &str) -> W {
    let mut error = JsError::new("Error", message);
    error.set_field("code", W::string(code));
    W::Error(Rc::new(error))
}

fn outcome(result: Result<W, W>) -> W {
    match result {
        Ok(value) => W::object(vec![("ok", show(&value))]),
        Err(error) => W::object(vec![("error", show(&error))]),
    }
}

fn runtime_for(directory: &str) -> Rc<LedgerRuntime> {
    RUNTIMES.with(|runtimes| {
        runtimes
            .borrow_mut()
            .entry(directory.to_owned())
            .or_insert_with(|| {
                let data = W::object(vec![("directory", W::string(directory))]);
                Rc::new(LedgerRuntime(Ledger::new(&data, Rc::new(NoObservers))))
            })
            .clone()
    })
}

/// One step: its value (a promise for an async call) or what it throws at once.
fn step(ctx: &Ctx, runtime: &Rc<LedgerRuntime>, spec: &W) -> Ret {
    match text(&spec.get("s")).as_str() {
        "call" => {
            let method = crate::value::to_js_string(&spec.get("method"));
            let scope = Scope {
                cause: W::Undefined,
            };
            runtime.call(&method, vec![spec.get("input")], ctx.clone(), scope)
        }
        "ticks" => {
            let mut chain: WPromise = Promise::resolve(Resolution::Value(W::Undefined));
            for _ in 0..to_number(&spec.get("n")) as usize {
                chain = chain.then_ok(|_| Ok(Resolution::Value(W::Undefined)));
            }
            Ok(Resolution::Promise(chain))
        }
        "settleOrder" => {
            let order: Rc<RefCell<Vec<W>>> = Rc::default();
            let started: Vec<Resolution<W, W>> = list(&spec.get("steps"))
                .iter()
                .enumerate()
                .map(|(index, inner)| {
                    let promise = match step(ctx, runtime, inner) {
                        Ok(resolution) => Promise::resolve(resolution),
                        Err(error) => Promise::reject(error),
                    };
                    let (done, failed) = (order.clone(), order.clone());
                    Resolution::Promise(promise.then(
                        move |_| {
                            done.borrow_mut().push(W::Number(index as f64));
                            Ok(Resolution::Value(W::Undefined))
                        },
                        move |_| {
                            failed.borrow_mut().push(W::Number(index as f64));
                            Ok(Resolution::Value(W::Undefined))
                        },
                    ))
                })
                .collect();
            Ok(Resolution::Promise(Promise::all(started).then_ok(
                move |_| Ok(Resolution::Value(W::Array(order.borrow().clone()))),
            )))
        }
        other => Err(error_with("unknown_step", other)),
    }
}

/// One request, in a remote execution context whose signal it may abort.
fn request_of(request: W) -> WPromise {
    let controller = Controller::new();
    if text(&request.get("abort")) == "before" {
        controller.abort(error_with("call_aborted", "aborted before the call"));
    }
    let runtime = runtime_for(&text(&request.get("directory")));
    let captured = W::object(vec![("cancellable", W::Bool(true))]);
    let action: crate::ctx::Action = Box::new(move |ctx| -> Ret {
        let steps = list(&request.get("steps"));
        Ok(Resolution::Promise(async_fn(async move {
            let mut outcomes = Vec::new();
            for item in steps {
                let result = match step(&ctx, &runtime, &item) {
                    Ok(resolution) => Promise::resolve(resolution).await,
                    Err(error) => Err(error),
                };
                outcomes.push(outcome(result));
            }
            Ok(Resolution::Value(W::Array(outcomes)))
        })))
    });
    let settled = run_in_remote_execution_context(
        &captured,
        action,
        Remote {
            signal: Some(controller.signal()),
            on_report: None,
            on_progress: None,
            progress_ms: 250.0,
        },
    );
    settled.then_ok(|outcome| {
        Ok(Resolution::Value(if outcome.failed {
            W::object(vec![("error", show(&outcome.value))])
        } else {
            W::object(vec![("ok", show(&outcome.value))])
        }))
    })
}

/// `ledger-native-probe ledger`: one request per line, one answer line each.
pub fn serve(
    lines: impl Iterator<Item = Vec<u8>>,
    mut out: impl FnMut(&W),
    decode: impl Fn(&[u8]) -> Option<W>,
) {
    let event_loop = EventLoop::new(
        Box::new(RealClock::new()),
        Box::new(|name: &str| std::env::var(name).ok()),
        Box::new(|| {}),
    );
    host::install(event_loop.clone());
    for line in lines {
        let Some(request) = decode(&line) else {
            out(&W::object(vec![("corrupt", W::Bool(true))]));
            continue;
        };
        let answer: Rc<RefCell<Option<W>>> = Rc::default();
        {
            let answer = answer.clone();
            let _ = request_of(request).then(
                move |value| {
                    *answer.borrow_mut() = Some(value);
                    Ok(Resolution::Value(()))
                },
                |_| Ok(Resolution::Value(())),
            );
        }
        event_loop.checkpoint();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            event_loop.checkpoint();
            if answer.borrow().is_some() && event_loop.blocking_pending() == 0 {
                break;
            }
            if std::time::Instant::now() > deadline {
                *answer.borrow_mut() = Some(W::object(vec![(
                    "timeout",
                    W::string(&format!(
                        "the request did not settle within 60 s ({} sources and pool jobs open)",
                        event_loop.blocking_pending()
                    )),
                )]));
                break;
            }
            event_loop.timers_phase();
            event_loop.check_phase();
            let wait = event_loop.poll_timeout().map_or(20, |ms| ms.min(20));
            event_loop.poll_phase(Some(wait), &mut |_| {});
        }
        let shown = answer.borrow_mut().take().unwrap_or(W::Null);
        out(&shown);
    }
}
