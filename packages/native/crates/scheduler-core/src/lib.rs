//! The orchestration scheduler's core in Rust (plan package OR2), judged only
//! by the scheduler conformance harness (`scripts/scheduler-conformance/`)
//! through its process candidate. Nothing in the product calls, starts or
//! ships it.
//!
//! The core is the JavaScript scheduler (`packages/orchestration-runtime/
//! scheduler.js`) ported function for function on the ledger's job layer
//! (`devryan_js_layer::jobs`): one JavaScript async function is one
//! `async_fn`, one `await` one await, one `.then` one `then`, so every input
//! is taken and every effect made at the place the recording pins, in exact
//! total order (decision OD2). It performs no I/O and reads no clock and no
//! randomness of its own: the clock, the timers, the identifier draws and the
//! ports are the host's (`host`), reached over the protocol (`wire`). Values
//! keep JavaScript's object identity (`value`). What it does not port it
//! refuses (`host::refuse`), and the harness reports the case `not-ported`.
#![forbid(unsafe_code)]

pub mod core;
pub mod host;
pub mod value;
pub mod wire;

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::rc::Rc;

use devryan_js_layer::jobs::{self, Jobs, Promise, Resolution};
use devryan_js_layer::js::Value;

use crate::value::V;
use crate::wire::{decode, encode, get, number, obj, text};

thread_local! {
    /// The promises of delivered calls that have not settled, by construction and call (`continue-after`).
    static CALLS: RefCell<HashMap<(i64, i64), Promise<V, V>>> = RefCell::new(HashMap::new());
}

/// One candidate: the core, its job queues and whether it refuses everything. The candidate process holds one
/// for its life; the WebAssembly module one per instance.
pub struct Server {
    core: Rc<core::Core>,
    queues: Rc<Jobs>,
    refuse_all: bool,
}

impl Server {
    /// Installs this thread's job queues (the async functions' stack budget is taken from here) and the core.
    pub fn start(refuse_all: bool) -> Rc<Server> {
        let queues = Jobs::new(Rc::new(|| {}));
        jobs::install(queues.clone());
        jobs::register_errors::<V>(|name, message| V::error(name, message, value::Props::new()));
        jobs::on_unhandled_rejection(Rc::new(|_| host::unhandled()));
        Rc::new(Server {
            core: Rc::new(core::Core::new()),
            queues,
            refuse_all,
        })
    }

    /// One request of the host, answered.
    pub fn dispatch(&self, message: &Value) -> Value {
        dispatch(&self.core, &self.queues, message, self.refuse_all)
    }
}

/// Serves the protocol until the host closes the input.
pub fn serve(input: Box<dyn BufRead>, output: Box<dyn Write>, refuse_all: bool) {
    wire::install(input, output);
    wire::set_backend(Rc::new(host::ProcessBackend));
    let server = Server::start(refuse_all);
    // An input the host delivers while this process waits for one of its answers (placed `during` a port call, or
    // in a settlement's continuation) is handled there, by the same dispatch.
    let nested = server.clone();
    host::set_nested(Box::new(move |message| nested.dispatch(message)));
    while let Some(message) = wire::read() {
        let answer = server.dispatch(&message);
        wire::write(&answer);
    }
}

/// One request of the host, answered: in the async context it carries (version 7, `ctx`).
fn dispatch(core: &core::Core, queues: &Jobs, message: &Value, refuse_all: bool) -> Value {
    wire::in_context(message, || dispatch_in(core, queues, message, refuse_all))
}

fn dispatch_in(core: &core::Core, queues: &Jobs, message: &Value, refuse_all: bool) -> Value {
    match text(message, "t").as_str() {
        "hello" => {
            if text(message, "protocol") != wire::PROTOCOL || number(message, "version") != wire::PROTOCOL_VERSION {
                wire::fatal("the host speaks another protocol or version");
            }
            // The engine whose job order the recording has (OD3): V8 unless the host names JavaScriptCore.
            match get(message, "engine") {
                Value::Undefined => core::set_engine(core::Engine::V8),
                _ => match text(message, "engine").as_str() {
                    "v8" => core::set_engine(core::Engine::V8),
                    "javascriptcore" => core::set_engine(core::Engine::JavaScriptCore),
                    _ => wire::fatal("the host names an engine this candidate does not know"),
                },
            }
            // Version 6: changed objects at every crossing, and the host values this side dropped; version 7: the
            // async context of each delivery.
            wire::set_options(
                matches!(get(message, "eager"), Value::Bool(true)),
                matches!(get(message, "release"), Value::Bool(true)),
                matches!(get(message, "context"), Value::Bool(true)),
            );
            // Version 7, option B: the host runs this side's jobs one by one among its own.
            wire::set_interleave(matches!(get(message, "interleave"), Value::Bool(true)));
            let members = if refuse_all {
                Vec::new()
            } else {
                core::PORTED.iter().map(|name| Value::string(name)).collect()
            };
            let hello = obj(vec![
                ("protocol", Value::string(wire::PROTOCOL)),
                ("version", Value::Number(wire::PROTOCOL_VERSION)),
                ("members", Value::Array(members)),
            ]);
            obj(vec![("r", hello)])
        }
        "release" => {
            // Version 6: functions and signals of this side the host no longer holds.
            let ids: Vec<i64> = get(message, "ids")
                .as_array()
                .unwrap_or(&[])
                .iter()
                .filter_map(|id| match id {
                    Value::Number(id) if id.is_finite() && id.fract() == 0.0 => Some(*id as i64),
                    _ => None,
                })
                .collect();
            wire::release(&ids);
            obj(vec![("r", Value::Null)])
        }
        "construct" | "call" | "invoke" => {
            if refuse_all {
                host::refuse("anything: this candidate refuses every case (--refuse-all)");
            }
            let c = number(message, "c") as i64;
            let call = number(message, "call");
            let args: Vec<V> = get(message, "args").as_array().unwrap_or(&[]).iter().map(decode).collect();
            let result = match text(message, "t").as_str() {
                "construct" => core.construct(c, args),
                "call" => core.call(c, &text(message, "member"), args),
                _ => core.invoke(c, number(message, "fn") as i64, args),
            };
            let call = if call.is_finite() { call as i64 } else { 0 };
            // The construction returns the scheduler, which the host names `scheduler#c`.
            let result = if text(message, "t") == "construct" {
                result.map(|_| V::Undef)
            } else {
                result
            };
            let outcome = outcome(c, call, result);
            return_with_pending(queues, outcome)
        }
        "answer" => {
            let c = number(message, "c") as i64;
            host::settle_port(
                c,
                number(message, "port") as i64,
                text(message, "outcome") == "reject",
                decode(get(message, "value")),
            );
            return_with_pending(queues, Value::Null)
        }
        "continue-after" => {
            // Host.returnedPromise: a reaction right after this process's own observer, which queues a job
            // that calls the host back to deliver the input placed in the continuation; for a `chain` mark
            // (protocol version 3) that job first waits `hops` more jobs, each queued by the one before.
            let c = number(message, "c") as i64;
            let call = number(message, "call") as i64;
            let hops = hops_of(message);
            let Some(promise) = CALLS.with(|calls| calls.borrow().get(&(c, call)).cloned()) else {
                wire::fatal("a continuation of a call with no promise");
            };
            let queue = move || {
                jobs::queue_microtask(move || after_hops(hops, move || host::continue_call(c, call)));
                Ok(Resolution::Value(V::Undef))
            };
            let again = queue;
            let _ = promise.then(move |_| queue(), move |_| again());
            return_with_pending(queues, Value::Null)
        }
        "continue-now" => {
            // Host.fromReturn and Host.queueHops (protocol version 3; version 5 also inside a port call and inside a
            // `continue` call back): a job queued now (behind the jobs queued so far) that waits `hops` more jobs,
            // then calls the host back by its token.
            let c = number(message, "c") as i64;
            let token = number(message, "token");
            let hops = hops_of(message);
            jobs::queue_microtask(move || after_hops(hops, move || host::continue_token(c, token)));
            return_with_pending(queues, Value::Null)
        }
        "abort" => {
            // The host aborted one of its signals that crossed: its listeners here run now.
            let Some(signal) = wire::host_signal(number(message, "signal") as i64) else {
                wire::fatal("an abort of a host signal that never crossed");
            };
            signal.abort(decode(get(message, "reason")));
            return_with_pending(queues, Value::Null)
        }
        "run" => {
            jobs::checkpoint();
            obj(vec![("r", Value::Null)])
        }
        "step" => {
            // Option B (version 7, `interleave`): the oldest job alone, in the host job queued when it was queued.
            obj(vec![("r", Value::Bool(jobs::run_next()))])
        }
        "sync" => obj(vec![("r", wire::sync_list())]),
        _ => wire::fatal("an unknown request"),
    }
}

/// The host's continuation job: `hops` more jobs, each queued by the one before, then the call back.
fn after_hops(hops: u32, back: impl FnOnce() + 'static) {
    if hops == 0 {
        back();
    } else {
        jobs::queue_microtask(move || after_hops(hops - 1, back));
    }
}

/// The `hops` of a continuation request (absent: 0).
fn hops_of(message: &Value) -> u32 {
    match get(message, "hops") {
        Value::Undefined => 0,
        _ => {
            let hops = number(message, "hops");
            if !(hops.is_finite() && (0.0..=1024.0).contains(&hops) && hops.fract() == 0.0) {
                wire::fatal("a continuation with hops that are no count");
            }
            hops as u32
        }
    }
}

/// The answer to a delivery, with whether jobs are queued (the host then runs them in a microtask of its own).
fn return_with_pending(queues: &Jobs, result: Value) -> Value {
    obj(vec![("r", result), ("pending", Value::Bool(!queues.idle()))])
}

/// The answer to a delivered call: its value, what it threw, or its promise (observed here, as the
/// JavaScript candidate observes it, right after the call returns). With `release` the promise names its id (`p`,
/// the same each time the same promise crosses), so the host hands its caller one promise for it (X3b-2d).
fn outcome(c: i64, call: i64, result: Result<V, V>) -> Value {
    if call == 0 && result.is_ok() {
        return obj(vec![("return", obj(vec![("$", Value::string("s"))]))]);
    }
    match result {
        Ok(V::Promise(promise)) if wire::interleaved() => {
            // Option B: the host's promise settles in the instant this one does (a watch, no observer job), so the
            // caller's reactions are queued where V8 queues them for the JavaScript scheduler's promise. Settled
            // already, it crosses settled. A promise that crossed before under its id is watched already: the host
            // holds the one promise it made for it, settled when this one settled.
            let crossed = wire::cross_promise(&promise);
            let (id, now, known) = match crossed {
                Some((id, outcome, known)) => (Some(id), outcome, known),
                None => (None, Rc::new(RefCell::new(None)), false),
            };
            if !known {
                let early = now.clone();
                let returned = Rc::new(std::cell::Cell::new(false));
                let after = returned.clone();
                promise.watch(move |outcome| {
                    *early.borrow_mut() = Some(outcome.clone());
                    if !after.get() {
                        return;
                    }
                    match outcome {
                        Ok(value) => host::settled(c, call, false, &value),
                        Err(reason) => host::settled(c, call, true, &reason),
                    }
                });
                returned.set(true);
            }
            let mut fields = vec![("promise", Value::Bool(true))];
            if let Some(id) = id {
                fields.push(("p", Value::Number(id as f64)));
            }
            let settled = now.borrow().clone();
            match settled {
                None => {}
                Some(Ok(value)) => {
                    fields.push(("settled", Value::string("resolve")));
                    fields.push(("value", encode(&value)));
                }
                Some(Err(reason)) => {
                    fields.push(("settled", Value::string("reject")));
                    fields.push(("value", encode(&reason)));
                }
            }
            obj(fields)
        }
        Ok(V::Promise(promise)) => {
            let id = wire::cross_promise(&promise).map(|(id, _, _)| id);
            CALLS.with(|calls| calls.borrow_mut().insert((c, call), promise.clone()));
            let _ = promise.then(
                move |value| {
                    CALLS.with(|calls| calls.borrow_mut().remove(&(c, call)));
                    host::settled(c, call, false, &value);
                    Ok(Resolution::Value(V::Undef))
                },
                move |reason| {
                    CALLS.with(|calls| calls.borrow_mut().remove(&(c, call)));
                    host::settled(c, call, true, &reason);
                    Ok(Resolution::Value(V::Undef))
                },
            );
            match id {
                Some(id) => obj(vec![("promise", Value::Bool(true)), ("p", Value::Number(id as f64))]),
                None => obj(vec![("promise", Value::Bool(true))]),
            }
        }
        Ok(value) => obj(vec![("return", encode(&value))]),
        Err(reason) => obj(vec![("throw", encode(&reason))]),
    }
}
