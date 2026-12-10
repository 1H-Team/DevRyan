//! The stdio protocol of the ledger worker (`session-mutation-worker.js`;
//! research file 28, section 2), message for message, at protocol 2: the
//! same process also serves the session change service (`changes`; design
//! file 36, section 2).
//!
//! Host to ledger: `init` first (`protocol`, when present, must be 2), then
//! `call {id, method, input, context}`, `abort {id, reason}`,
//! `callback-result {id, failed, value|error}`, `callback-progress {id,
//! waiting}`, `pull {stream}`, `stream-return {stream}` and
//! `input-chunk {stream, value|done|error}`. Ledger to host: `ready
//! {methods, protocol, build}` first, then `result`, `report`, `progress`,
//! `observe`, `callback`, `chunk`, `input-pull {call, stream}` and
//! `input-return {stream}`, in the worker's shapes and key order.
//!
//! Protocol 2 (plan package X2d-2) adds the change service beside the
//! mutation runtime: `ready.methods` lists the runtime's methods, then
//! `changes.open` and each `changes.<method>` (`methods::CHANGE_METHODS`); a
//! change call is routed to `changes::ChangeService`, its observers are host
//! callbacks named `changes.<name>`, and an async iterable in its input
//! (`{"__devryanStream":n}`) is an input stream pulled from the host with
//! `input-pull`, answered by `input-chunk` (an item is decoded as a call
//! input of the same call); `input-return` tells the host the service
//! stopped reading it. A mutation call's input decodes as before.
//!
//! Each message is handled in arrival order. A call starts at once as its
//! own task (no queue, no cap, no delay) and runs in place up to its first
//! suspension, as the worker's handler does. Everything a call emits is
//! written in emission order, before its `result`. A message of an unknown
//! type is ignored (one line on stderr per type).
//!
//! `callback-progress` (package X2b-fix) is a message the worker never
//! had: progress a host callback reports (`executionProgress()` or an I/O
//! slot wait in its context, `withForwardedProgress` of
//! execution-admission.js) moves the meter of the ledger context that
//! called back, as it moves the holder's meter when the ledger runs inline,
//! and every remote call that follows that meter forwards it at once. A
//! host that never sends it gets the worker's behaviour. The test-hooks
//! build alone also writes `fs-fault` and reads
//! `fs-fault-result` (the fault seams of `seams.rs`, asked only when the
//! host's test-only `fsFaults` option names calls). Messages are written to
//! an unbounded queue drained by the writer thread, so no call waits on a
//! write.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ledger_core::js::JsStr;

use crate::changes::{ChangeService, is_change_method};
use crate::codec::encode_line;
use crate::ctx::{
    Ctx, Meter, Outcome, Remote, Step, execution_progress_meter, forward_remote_progress,
    run_in_remote_execution_context,
};
use crate::js::{self, Promise, Resolution, Resolvers, async_fn};
use crate::runtime::{Factory, Observers, Runtime, Scope};
use crate::signal::Controller;
use crate::stall::{OnStall, StallClock, on_host_stall};
use crate::value::IterStep;
use crate::value::{Func, Key, Obj, Stream, W, code_error, to_number, truthy};
use crate::wire::{
    decode_wire_error, decode_wire_input, decode_wire_value, encode_wire_error, encode_wire_value,
    spread_arguments,
};
use crate::{PROTOCOL, Report, WPromise};

/// Writes one encoded line.
pub type Writer = Rc<dyn Fn(Vec<u8>)>;

/// Why the process must stop before `ready`.
#[derive(Debug)]
pub enum InitFailure {
    /// The first message is not `init`, or names another protocol.
    Protocol(String),
    /// The runtime refused its options.
    Runtime(String),
}

const OBSERVERS: [&str; 5] = [
    "onChange",
    "onMaterialize",
    "onDiagnostic",
    "onLockTiming",
    "onWorkerStall",
];

#[derive(Default)]
struct State {
    next_callback: f64,
    next_stream: f64,
    fresh: u64,
    callbacks: HashMap<Key, Resolvers<W, W>>,
    /// The meter each pending callback reports its progress to, and
    /// whether it is waiting on an I/O slot now.
    callback_meters: HashMap<Key, (Meter, bool)>,
    streams: HashMap<Key, Rc<dyn Stream>>,
    /// The pending `input-pull` of each input stream, and its call.
    input_pulls: HashMap<Key, (Resolvers<IterStep, W>, W)>,
    calls: HashMap<Key, Controller>,
    ignored: HashSet<String>,
}

/// The worker: its runtime, observers and the state of the seam.
pub struct Process {
    out: Writer,
    observers: HashSet<&'static str>,
    state: RefCell<State>,
    runtime: RefCell<Option<Rc<dyn Runtime>>>,
    changes: RefCell<Option<Rc<ChangeService>>>,
    methods: RefCell<HashSet<JsStr>>,
}

impl Process {
    fn post(&self, message: W) -> Result<(), W> {
        let line = encode_line(&message)?;
        (self.out)(line);
        Ok(())
    }

    /// `callHost(target, args)`: `new Promise(…)` whose executor registers
    /// the callback and posts it; an encoding failure there rejects it.
    fn call_host(self: &Rc<Self>, target: Obj, args: Vec<W>) -> WPromise {
        let meter = CALLBACK_METER.with(|meter| meter.borrow().clone());
        Promise::executor(|resolvers| {
            let id = {
                let mut state = self.state.borrow_mut();
                state.next_callback += 1.0;
                let id = state.next_callback;
                let key = Key::of(&W::Number(id)).expect("a number key");
                if let Some(meter) = meter {
                    state.callback_meters.insert(key.clone(), (meter, false));
                }
                state.callbacks.insert(key, resolvers);
                id
            };
            let args = encode_wire_value(&W::Array(args), None, None)?;
            self.post(W::object(vec![
                ("type", W::string("callback")),
                ("id", W::Number(id)),
                ("target", W::Object(target)),
                ("args", args),
            ]))
        })
    }

    /// `observe(observer, payload)` with the cause of the work in progress.
    fn observation(&self, observer: &str, payload: W, cause: W) -> Result<(), W> {
        self.post(W::object(vec![
            ("type", W::string("observe")),
            ("observer", W::string(observer)),
            ("payload", payload),
            ("cause", cause),
        ]))
    }

    /// A host function of call `call` (the `toFunction` of the worker).
    fn host_function(self: &Rc<Self>, call: W, fn_id: W) -> W {
        let process = Rc::downgrade(self);
        W::Function(Rc::new(Func {
            source: "(...args) => callHost({ call: id, fn }, args)",
            call: Box::new(move |args, cause| {
                let Some(process) = process.upgrade() else {
                    return Err(code_error("mutation_runtime_unavailable"));
                };
                let mut target = Obj::with(vec![("call", call.clone()), ("fn", fn_id.clone())]);
                if call.is_undefined() {
                    target.put("cause", cause.clone());
                }
                Ok(Resolution::Promise(process.call_host(target, args)))
            }),
        }))
    }

    /// Handles one message from the host.
    pub fn handle(self: &Rc<Self>, message: W) {
        let kind = match message.get("type") {
            W::String(kind) => kind.to_string_lossy(),
            _ => String::new(),
        };
        match kind.as_str() {
            "call" => self.on_call(&message),
            "abort" => {
                let controller = Key::of(&message.get("id"))
                    .and_then(|key| self.state.borrow().calls.get(&key).cloned());
                if let Some(controller) = controller {
                    let reason = message.get("reason");
                    let reason = if reason.has_unsupported() {
                        code_error("mutation_wire_type")
                    } else {
                        decode_wire_error(&reason)
                    };
                    controller.abort(reason);
                }
            }
            "callback-result" => {
                let key = Key::of(&message.get("id"));
                // A slot wait the callback still reported ends with it.
                let metered = key
                    .as_ref()
                    .and_then(|key| self.state.borrow_mut().callback_meters.remove(key));
                if let Some((meter, true)) = metered {
                    let mut state = meter.0.borrow_mut();
                    state.waiters -= 1.0;
                    state.progress = crate::host::now();
                }
                let pending = key.and_then(|key| self.state.borrow_mut().callbacks.remove(&key));
                if let Some(pending) = pending {
                    if truthy(&message.get("failed")) {
                        pending.reject(decode_wire_error(&message.get("error")));
                    } else {
                        let value = message.get("value");
                        if value.has_unsupported() {
                            pending.reject(code_error("mutation_wire_type"));
                        } else {
                            pending.fulfill(decode_wire_value(&value, None));
                        }
                    }
                }
            }
            "callback-progress" => {
                let key = Key::of(&message.get("id"));
                let mut state = self.state.borrow_mut();
                let Some((meter, waiting)) =
                    key.and_then(|key| state.callback_meters.get_mut(&key))
                else {
                    return;
                };
                let now_waiting = matches!(message.get("waiting"), W::Bool(true));
                {
                    let mut meter = meter.0.borrow_mut();
                    meter.progress = crate::host::now();
                    if now_waiting != *waiting {
                        meter.waiters += if now_waiting { 1.0 } else { -1.0 };
                    }
                }
                *waiting = now_waiting;
                drop(state);
                forward_remote_progress();
            }
            "pull" => self.on_pull(message.get("stream")),
            "input-chunk" => self.on_input_chunk(&message),
            "stream-return" => {
                let stream = message.get("stream");
                let iterator =
                    Key::of(&stream).and_then(|key| self.state.borrow_mut().streams.remove(&key));
                // `await iterator?.return?.().catch(() => {})` in the async handler.
                if let Some(iterator) = iterator {
                    let _ = async_fn::<(), W>(async move {
                        let returned = iterator.finish().then::<W>(
                            |_| Ok(Resolution::Value(W::Undefined)),
                            |_| Ok(Resolution::Value(W::Undefined)),
                        );
                        returned.await?;
                        Ok(Resolution::Value(()))
                    });
                }
            }
            // Test-hooks only: the host's answer to a fault request (seams::fs_fault).
            _ if crate::seams::fs_fault_result(&kind, &message) => {}
            _ => {
                if self.state.borrow_mut().ignored.insert(kind.clone()) {
                    eprintln!("devryan-ledger: ignored a message of type {kind:?}");
                }
            }
        }
    }

    fn on_call(self: &Rc<Self>, message: &W) {
        let id = message.get("id");
        let method = message.get("method");
        if message.has_unsupported() {
            let _ = self.post(W::object(vec![
                ("type", W::string("result")),
                (
                    "id",
                    if id.has_unsupported() {
                        W::Undefined
                    } else {
                        id
                    },
                ),
                ("failed", W::Bool(true)),
                (
                    "error",
                    encode_wire_error(&code_error("mutation_wire_type"), 0),
                ),
                ("steps", W::Array(vec![])),
            ]));
            return;
        }
        let known = matches!(&method, W::String(name) if self.methods.borrow().contains(name));
        if !known {
            let _ = self.post(W::object(vec![
                ("type", W::string("result")),
                ("id", id),
                ("failed", W::Bool(true)),
                (
                    "error",
                    encode_wire_error(&code_error("mutation_method_unknown"), 0),
                ),
                ("steps", W::Array(vec![])),
            ]));
            return;
        }
        let W::String(method) = method else {
            unreachable!("a known method is a string")
        };
        let controller = Controller::new();
        let key = {
            let mut state = self.state.borrow_mut();
            let key = Key::insert_key(&id, &mut state.fresh);
            state.calls.insert(key.clone(), controller.clone());
            key
        };
        let process = self.clone();
        let (input, context) = (message.get("input"), message.get("context"));
        // Test hooks only: the dual run's frozen clock (`clock`, design file 36 section 3).
        let clock = match message.get("clock") {
            W::Number(clock) if cfg!(feature = "test-hooks") => Some(clock),
            _ => None,
        };
        // The rest of the async message handler.
        let _ = async_fn::<(), W>(async move {
            let weak = Rc::downgrade(&process);
            let call_id = id.clone();
            let to_function = move |fn_id: &W| match weak.upgrade() {
                Some(process) => process.host_function(call_id.clone(), fn_id.clone()),
                None => W::Undefined,
            };
            let change = is_change_method(&method);
            let input = if change {
                // A change call's async iterables are input streams the host is asked for.
                let weak = Rc::downgrade(&process);
                let call_id = id.clone();
                let to_stream = move |stream: &W| InputStream::make(&weak, &call_id, stream);
                decode_wire_input(&input, Some(&to_function), Some(&to_stream))
            } else {
                decode_wire_value(&input, Some(&to_function))
            };
            let runtime = process
                .runtime
                .borrow()
                .clone()
                .expect("a runtime after init");
            let changes = process
                .changes
                .borrow()
                .clone()
                .expect("a change service after init");
            let scope = Scope { cause: id.clone() };
            // `() => activeCall.run(id, () => runtime[method](...input))`.
            let call = id.clone();
            let action: crate::ctx::Action = Box::new(move |ctx| {
                let run = move || {
                    ACTIVE_CALL.run(call, || {
                        let args = spread_arguments(&input)?;
                        if change {
                            changes.call(&method, args, ctx, scope)
                        } else {
                            runtime.call(&method, args, ctx, scope)
                        }
                    })
                };
                match clock {
                    Some(clock) => CALL_CLOCK.run(clock, run),
                    None => run(),
                }
            });
            let report: Report = {
                let (process, id) = (process.clone(), id.clone());
                Rc::new(move |record| {
                    let _ = process.post(W::object(vec![
                        ("type", W::string("report")),
                        ("id", id.clone()),
                        ("record", record),
                    ]));
                })
            };
            let progress: Rc<dyn Fn(bool)> = {
                let (process, id) = (process.clone(), id.clone());
                Rc::new(move |waiting| {
                    let _ = process.post(W::object(vec![
                        ("type", W::string("progress")),
                        ("id", id.clone()),
                        ("waiting", W::Bool(waiting)),
                    ]));
                })
            };
            let remote = Remote {
                signal: Some(controller.signal()),
                on_report: Some(report),
                on_progress: Some(progress),
                progress_ms: 250.0,
            };
            let Outcome {
                mut failed,
                value,
                steps,
            } = run_in_remote_execution_context(&context, action, remote).await?;
            let mut failure = value.clone();
            let mut encoded = W::Undefined;
            if !failed {
                match process.encode_result(&value) {
                    Ok(result) => encoded = result,
                    Err(cause) => {
                        failed = true;
                        failure = cause;
                    }
                }
            }
            let mut result = Obj::with(vec![
                ("type", W::string("result")),
                ("id", id),
                ("failed", W::Bool(failed)),
                ("value", encoded),
                ("steps", steps_value(&steps)),
            ]);
            if failed {
                result.put("error", encode_wire_error(&failure, 0));
            }
            let _ = process.post(W::Object(result));
            process.state.borrow_mut().calls.remove(&key);
            Ok(Resolution::Value(()))
        });
    }

    /// `input-chunk {stream, value | done | error}`: the host's answer to an
    /// input stream's pull; a value is a call input of the stream's call
    /// (its functions and streams that call's).
    fn on_input_chunk(self: &Rc<Self>, message: &W) {
        let stream = message.get("stream");
        let pending =
            Key::of(&stream).and_then(|key| self.state.borrow_mut().input_pulls.remove(&key));
        let Some((resolvers, call)) = pending else {
            return;
        };
        let error = message.get("error");
        if !error.is_undefined() {
            resolvers.reject(decode_wire_error(&error));
            return;
        }
        if truthy(&message.get("done")) {
            resolvers.fulfill(IterStep {
                value: W::Undefined,
                done: true,
            });
            return;
        }
        let value = message.get("value");
        if value.has_unsupported() {
            resolvers.reject(code_error("mutation_wire_type"));
            return;
        }
        let weak = Rc::downgrade(self);
        let (functions, streams) = (weak.clone(), weak);
        let (function_call, stream_call) = (call.clone(), call);
        let to_function = move |fn_id: &W| match functions.upgrade() {
            Some(process) => process.host_function(function_call.clone(), fn_id.clone()),
            None => W::Undefined,
        };
        let to_stream = move |id: &W| InputStream::make(&streams, &stream_call, id);
        resolvers.fulfill(IterStep {
            value: decode_wire_input(&value, Some(&to_function), Some(&to_stream)),
            done: false,
        });
    }

    /// `encodeResult(value)`: streams registered as they are met.
    fn encode_result(self: &Rc<Self>, value: &W) -> Result<W, W> {
        let mut on_stream = |stream: &Rc<dyn Stream>| {
            let mut state = self.state.borrow_mut();
            state.next_stream += 1.0;
            let id = state.next_stream;
            state.streams.insert(
                Key::of(&W::Number(id)).expect("a number key"),
                stream.clone(),
            );
            W::Number(id)
        };
        encode_wire_value(value, None, Some(&mut on_stream))
    }

    fn on_pull(self: &Rc<Self>, stream: W) {
        let key = Key::of(&stream);
        let iterator = key
            .as_ref()
            .and_then(|key| self.state.borrow().streams.get(key).cloned());
        let Some(iterator) = iterator else {
            let _ = self.post(W::object(vec![
                ("type", W::string("chunk")),
                ("stream", stream),
                ("done", W::Bool(true)),
            ]));
            return;
        };
        let process = self.clone();
        // The rest of the async message handler: `await iterator.next()`.
        let _ = async_fn::<(), W>(async move {
            let forget = || {
                if let Some(key) = &key {
                    process.state.borrow_mut().streams.remove(key);
                }
            };
            let posted = match iterator.clone().next().await {
                Ok(step) => {
                    if step.done {
                        forget();
                    }
                    let value = if step.done { W::Undefined } else { step.value };
                    process.post(W::object(vec![
                        ("type", W::string("chunk")),
                        ("stream", stream.clone()),
                        ("done", W::Bool(step.done)),
                        ("value", value),
                    ]))
                }
                Err(cause) => Err(cause),
            };
            if let Err(cause) = posted {
                forget();
                let _ = process.post(W::object(vec![
                    ("type", W::string("chunk")),
                    ("stream", stream),
                    ("done", W::Bool(true)),
                    ("error", encode_wire_error(&cause, 0)),
                ]));
            }
            Ok(Resolution::Value(()))
        });
    }
}

thread_local! {
    /// The meter of the ledger context about to call the host (set by
    /// [`with_callback_meter`] around the synchronous start of a callback).
    static CALLBACK_METER: RefCell<Option<Meter>> = const { RefCell::new(None) };
}

/// Runs `action`, whose host callbacks (posted synchronously inside it)
/// report their progress to the meter of `ctx`: the context the callback
/// runs in when the ledger runs inline.
pub fn with_callback_meter<T>(ctx: &Ctx, action: impl FnOnce() -> T) -> T {
    let previous = CALLBACK_METER.with(|meter| meter.replace(execution_progress_meter(ctx)));
    let result = action();
    CALLBACK_METER.with(|meter| *meter.borrow_mut() = previous);
    result
}

/// The worker's `activeCall` store: the id of the call whose work runs.
static ACTIVE_CALL: js::Store<W> = js::Store::new();

/// The clock a test-hooks call message carries (`clock`): `Date.now()` of
/// that call and every continuation it causes, as the dual run's
/// JavaScript service freezes it (`changes-service.mjs`). Never set in the
/// product build.
static CALL_CLOCK: js::Store<f64> = js::Store::new();

/// The frozen clock of the call in progress (test hooks only).
pub fn call_clock() -> Option<f64> {
    CALL_CLOCK.get()
}

/// The cause of the work in progress (`activeCall.getStore()`).
pub fn frame_cause() -> W {
    ACTIVE_CALL.get().unwrap_or(W::Undefined)
}

fn steps_value(steps: &[(JsStr, Step)]) -> W {
    W::Array(
        steps
            .iter()
            .map(|(phase, step)| {
                W::Array(vec![
                    W::String(phase.clone()),
                    W::object(vec![
                        ("count", W::Number(step.count)),
                        ("elapsedMs", W::Number(step.elapsed_ms)),
                    ]),
                ])
            })
            .collect(),
    )
}

/// An input stream of a change call (protocol 2): each `next()` asks the
/// host `input-pull {call, stream}` and takes its `input-chunk`; `return()`
/// before the end tells it `input-return {stream}`.
struct InputStream {
    process: std::rc::Weak<Process>,
    call: W,
    stream: W,
    done: std::cell::Cell<bool>,
}

impl InputStream {
    fn make(process: &std::rc::Weak<Process>, call: &W, stream: &W) -> W {
        W::Stream(Rc::new(InputStream {
            process: process.clone(),
            call: call.clone(),
            stream: stream.clone(),
            done: std::cell::Cell::new(false),
        }))
    }

    fn ended() -> Promise<IterStep, W> {
        Promise::resolve(Resolution::Value(IterStep {
            value: W::Undefined,
            done: true,
        }))
    }
}

impl Stream for InputStream {
    fn next(self: Rc<Self>) -> Promise<IterStep, W> {
        if self.done.get() {
            return InputStream::ended();
        }
        let Some(process) = self.process.upgrade() else {
            return Promise::reject(code_error("mutation_runtime_unavailable"));
        };
        let Some(key) = Key::of(&self.stream) else {
            return Promise::reject(code_error("mutation_wire_type"));
        };
        let pulled = Promise::executor(|resolvers| {
            process
                .state
                .borrow_mut()
                .input_pulls
                .insert(key, (resolvers, self.call.clone()));
            process.post(W::object(vec![
                ("type", W::string("input-pull")),
                ("call", self.call.clone()),
                ("stream", self.stream.clone()),
            ]))
        });
        let (finished, failed) = (self.clone(), self);
        pulled.then(
            move |step: IterStep| {
                if step.done {
                    finished.done.set(true);
                }
                Ok(Resolution::Value(step))
            },
            move |reason| {
                failed.done.set(true);
                Err(reason)
            },
        )
    }

    fn finish(self: Rc<Self>) -> Promise<IterStep, W> {
        if !self.done.replace(true)
            && let Some(process) = self.process.upgrade()
        {
            if let Some(key) = Key::of(&self.stream) {
                process.state.borrow_mut().input_pulls.remove(&key);
            }
            let _ = process.post(W::object(vec![
                ("type", W::string("input-return")),
                ("stream", self.stream.clone()),
            ]));
        }
        InputStream::ended()
    }
}

/// The observers a runtime sees: those the host has.
struct HostObservers(std::rc::Weak<Process>);

impl Observers for HostObservers {
    fn has(&self, observer: &str) -> bool {
        self.0
            .upgrade()
            .is_some_and(|process| process.observers.contains(observer))
    }

    fn callback(&self, observer: &str, payload: W, scope: &Scope) -> WPromise {
        match self.0.upgrade() {
            Some(process) => process.call_host(
                Obj::with(vec![
                    ("observer", W::string(observer)),
                    ("cause", scope.cause.clone()),
                ]),
                vec![payload],
            ),
            None => Promise::reject(code_error("mutation_runtime_unavailable")),
        }
    }

    fn observe(&self, observer: &str, payload: W, scope: &Scope) -> Result<(), W> {
        match self.0.upgrade() {
            Some(process) => process.observation(observer, payload, scope.cause.clone()),
            None => Ok(()),
        }
    }
}

/// The build identity `ready` carries: `ledger+<source digest>`, the
/// whole seam ported (L3h), and `ledger+hooks+<source digest>` for a
/// test-hooks build, which the product host refuses unless a test named the
/// binary (`session-mutation-native.js`). The host also requires the
/// identity its provenance file records.
pub fn build_identity() -> String {
    format!(
        "ledger+{}{}",
        if crate::TEST_HOOKS { "hooks+" } else { "" },
        option_env!("DEVRYAN_LEDGER_SOURCE_DIGEST").unwrap_or("development")
    )
}

/// Starts the worker from the `init` message: builds the runtime, starts
/// the stall observer and writes `ready`.
pub fn start(init: &W, factory: Factory, out: Writer) -> Result<Rc<Process>, InitFailure> {
    if !matches!(init.get("type"), W::String(kind) if kind == "init") {
        return Err(InitFailure::Protocol(
            "the first message must be init".into(),
        ));
    }
    match init.get("protocol") {
        W::Undefined => {}
        W::Number(protocol) if protocol == PROTOCOL => {}
        other => {
            return Err(InitFailure::Protocol(format!(
                "protocol {} is not {PROTOCOL}",
                crate::value::to_js_string(&other)
            )));
        }
    }
    let worker_data = match init.get("workerData") {
        W::Undefined | W::Null => W::Object(Obj::new()),
        other => other,
    };
    let observers_value = worker_data.get("observers");
    let observers: HashSet<&'static str> = OBSERVERS
        .into_iter()
        .filter(|name| truthy(&observers_value.get(name)))
        .collect();
    crate::seams::fault_writer(&out);
    let process = Rc::new(Process {
        out,
        observers,
        state: RefCell::new(State::default()),
        runtime: RefCell::new(None),
        changes: RefCell::new(None),
        methods: RefCell::new(HashSet::new()),
    });
    *process.changes.borrow_mut() = Some(ChangeService::new(Rc::new(HostObservers(
        Rc::downgrade(&process),
    ))));
    let runtime = factory(
        &worker_data,
        Rc::new(HostObservers(Rc::downgrade(&process))),
    )
    .map_err(InitFailure::Runtime)?;
    if process.observers.contains("onWorkerStall") {
        start_stall_observer(&process, &worker_data.get("stallClock"))?;
    }
    // `process.on('unhandledRejection', …)`: reported, not fatal, with the
    // cause of the work that rejected.
    let weak = Rc::downgrade(&process);
    js::on_unhandled_rejection(Rc::new(move |reason| {
        let Some(process) = weak.upgrade() else {
            return;
        };
        if !process.observers.contains("onDiagnostic") {
            return;
        }
        let code = match reason.downcast_ref::<W>().map(|reason| reason.get("code")) {
            Some(code @ W::String(_)) => code,
            _ => W::string("unhandled_rejection"),
        };
        let record = W::object(vec![
            ("phase", W::string("ledger_worker")),
            ("state", W::string("failed")),
            ("code", code),
        ]);
        let _ = process.observation("onDiagnostic", record, frame_cause());
    }));
    // The mutation runtime's methods, then the change service's (protocol 2).
    let mut methods = runtime.methods();
    methods.extend(
        crate::methods::CHANGE_METHODS
            .iter()
            .map(|name| JsStr::from(*name)),
    );
    *process.methods.borrow_mut() = methods.iter().cloned().collect();
    *process.runtime.borrow_mut() = Some(runtime);
    let ready = W::object(vec![
        ("type", W::string("ready")),
        (
            "methods",
            W::Array(methods.into_iter().map(W::String).collect()),
        ),
        ("protocol", W::Number(PROTOCOL)),
        ("build", W::string(&build_identity())),
    ]);
    process
        .post(ready)
        .map_err(|_| InitFailure::Runtime("ready could not be encoded".into()))?;
    Ok(process)
}

/// `onWorkerStall`: a dedicated clock when `stallClock` tunes one, else the
/// process's shared clock.
fn start_stall_observer(process: &Rc<Process>, tuning: &W) -> Result<(), InitFailure> {
    let weak = Rc::downgrade(process);
    let report: OnStall = Rc::new(move |stall| {
        if let Some(process) = weak.upgrade() {
            let payload = W::object(vec![
                ("ms", W::Number(stall.ms)),
                ("from", W::Number(stall.from)),
                ("to", W::Number(stall.to)),
            ]);
            let _ = process.observation("onWorkerStall", payload, W::Undefined);
        }
    });
    if !truthy(tuning) {
        let _ = on_host_stall(report);
        return Ok(());
    }
    // `{ ...stallClock, onStall }`: an injected clock or timer cannot come
    // over JSON, and calling one that is not a function throws.
    let entries = crate::value::own_entries(tuning);
    let read = |key: &str| {
        entries
            .iter()
            .find(|(existing, _)| *existing == key)
            .map(|(_, value)| value.clone())
            .unwrap_or(W::Undefined)
    };
    for injected in ["now", "setIntervalImpl"] {
        if !read(injected).is_undefined() {
            return Err(InitFailure::Runtime(format!(
                "stallClock.{injected} is not a function"
            )));
        }
    }
    let number = |key: &str, default: f64| match read(key) {
        W::Undefined => default,
        other => to_number(&other),
    };
    StallClock::on_host(
        number("tickMs", crate::stall::TICK_MS),
        number("stallMs", crate::stall::STALL_MS),
        Some(report),
    )
    .start();
    Ok(())
}
