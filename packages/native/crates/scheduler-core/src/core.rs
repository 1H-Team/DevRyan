//! The scheduler (`createManagedTaskScheduler`, `packages/orchestration-runtime/
//! scheduler.js`), ported function for function. Each Rust function names the
//! JavaScript it ports by line (`scheduler.js:N`); every `await` of the
//! JavaScript on a ported path is one await here, marked
//! `// await scheduler.js:N` (the marks are the audit: JavaScript line to
//! this file's line), and nothing else suspends. An await of the JavaScript
//! with no mark is on a path this file refuses.
//!
//! Ported: construction; `initialize`, on an empty or a saved ledger, with the
//! recovery of loaded active tasks (`recoverTask`, its reconcile branches, the
//! re-armed starting leases and reconciliation retries); `submit` with its
//! preparation, commit and launch; the pump without an admission hook; the
//! launch; completion (`finishTask`, `commitTerminalTaskLocked`); the waits
//! (`core/waits.rs`), the session removal (`core/removal.rs`) and the designer
//! step budget (`core/step_budget.rs`); `flush`, `inspectDispatchBarrier`,
//! `shutdown`; grouped submission; the admission retry; auto-resume up to the
//! host's attempt hook and past it (`core/resume.rs`); the native job proof
//! store (`core/proofs.rs`) with native segments and their completion;
//! `acknowledgeResult` (`core/acknowledge.rs`); `cancelTask` for a running
//! task (`core/cancel.rs`); `readNativeJobInputDispositions` with
//! `initialize({ loadOnly: true })`; the reads `getTask`, `getResultEnvelope`,
//! `listTasks`, `listResultEnvelopes`; the control methods
//! `setChildSessionId`, `markAccepted`, `readPriorFailureReason`,
//! `recordProgress`, `reserveNativeJobSegment` and `recordNativeJobSegment`. A branch of these that no recorded case enters is refused. Everything else is refused by name (`host::refuse`): the
//! case is reported not-ported there, with every event before it compared.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use devryan_js_layer::jobs::{self, Promise, Resolution, async_fn};
use devryan_js_layer::js::{self, JsStr, Value, number_to_string};
use devryan_scheduler_policy::{Failure, JsResult, contract, persistence, primitives, transitions};

mod acknowledge;
mod cancel;
mod claims;
mod handoff;
mod objectives;
mod operator_stop;
mod prerequisites;
mod prompt_context;
mod proofs;
mod removal;
mod restart;
mod resume;
mod run_cleanup;
mod step_budget;
mod waits;

use crate::host;
use crate::value::{HostRef, Props, V};
use crate::wire;

/// The members this core ports (the hello answer names them).
pub const PORTED: &[&str] = &[
    "createManagedTaskScheduler",
    "initialize",
    "submit",
    "control.setChildSessionId",
    "control.markAccepted",
    "finishTask",
    "recoverTask",
    "waitForTask",
    "flush",
    "inspectDispatchBarrier",
    "shutdown",
    "control.readPriorFailureReason",
    "control.recordProgress",
    "autoResume",
    "nativeJobProofStore",
    "control.reserveNativeJobSegment",
    "control.recordNativeJobSegment",
    "acknowledgeResult",
    "cancelTask",
    "readNativeJobInputDispositions",
    "getTask",
    "getResultEnvelope",
    "listTasks",
    "listResultEnvelopes",
    "waitForAnyTask",
    "waitForResultCommit",
    "waitForResultAction",
    "waitForDispatchBarrier",
    "waiveRequiredChecks",
    "correctRequiredCheck",
    "cancelSessionsForRemoval",
    "acceptPrimaryPrompt",
    "recordPrimaryStep",
    "claimPrimaryStepBudgetWarning",
    "control.readPrimaryStepBudget",
    "releaseModeLease",
];

type P = Promise<V, V>;
type R<T> = Result<T, V>;
type Op = Box<dyn FnOnce() -> R<P>>;
/// Work a commit registers to start once the exclusive section is released (`afterCommit`).
type Work = Rc<dyn Fn() -> P>;

const ACTIVE_STATUSES: [&str; 2] = ["starting", "running"];
const PERSISTENCE_STALL_MS: f64 = 300_000.0;
/// scheduler.js:80-81.
const IMPLEMENTATION_PROGRESS_GRACE_MS: f64 = 15.0 * 60_000.0;
const IMPLEMENTATION_RENEW_WINDOW_MS: f64 = 10.0 * 60_000.0;
/// `MANAGED_OPERATOR_STOP_UNCERTAIN_REASON` (contract.js:311).
const MANAGED_OPERATOR_STOP_UNCERTAIN_REASON: &str = "Stop request outcome could not be confirmed";

// ------------------------------------------------------------------ JavaScript helpers

fn refuse(what: &str) -> ! {
    host::refuse(what)
}

/// A policy result: its value, the error it throws (a JavaScript error value), or a refusal.
fn pol<T>(result: JsResult<T>) -> R<T> {
    match result {
        Ok(value) => Ok(value),
        Err(Failure::Throw(error)) if error.name == "ManagedOrchestrationError" => {
            let code = match &error.code {
                Some(Value::String(code)) => code.to_string_lossy(),
                _ => refuse("a ManagedOrchestrationError without a string code"),
            };
            Err(V::orchestration_error(&code, error.message.clone()))
        }
        Err(Failure::Throw(error)) => {
            let mut props = Props::new();
            if let Some(code) = &error.code {
                props.set("code", V::from_tree(code));
            }
            Err(V::error(&error.name, error.message.clone(), props))
        }
        Err(Failure::Unsupported(what)) => refuse(what),
    }
}

/// A value as policy data (a deep copy), or a refusal naming what it holds.
fn tree(value: &V) -> Value {
    match value.to_tree() {
        Ok(tree) => tree,
        Err(not) => refuse(not.0),
    }
}

/// `structuredClone(value)` of data, with the sharing inside it kept (`V::structured_clone_shared`), or a refusal
/// naming what it holds.
pub(crate) fn structured(value: &V) -> V {
    match value.structured_clone_shared() {
        Ok(copy) => copy,
        Err(not) => refuse(not.0),
    }
}

/// `await value`: a promise is followed, anything else is wrapped (one job either way).
async fn wait(value: V) -> R<V> {
    match value {
        V::Promise(promise) => promise.await,
        other => jobs::value::<V, V>(other).await,
    }
}

/// The JavaScript engine whose job order the core reproduces where engines differ (decision OD3). V8 is
/// the reference (the product runs the scheduler in Electron's Node); JavaScriptCore only when the host
/// says so, for a recording made on Bun. Set once per process from `hello`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Engine {
    V8,
    JavaScriptCore,
}

thread_local! {
    static ENGINE: Cell<Engine> = const { Cell::new(Engine::V8) };
}

pub fn set_engine(engine: Engine) {
    ENGINE.with(|held| held.set(engine));
}

fn engine() -> Engine {
    ENGINE.with(Cell::get)
}

/// The TypeError of calling `callee` (the source text of the call's callee) when it is no function, in the words of
/// the engine the recording was made on (V8's `<callee> is not a function`; JavaScriptCore adds where it was).
fn not_a_function(callee: &str) -> V {
    let message = match engine() {
        Engine::V8 => format!("{callee} is not a function"),
        Engine::JavaScriptCore => format!("{callee} is not a function. (In '{callee}()', '{callee}' is undefined)"),
    };
    V::error("TypeError", message, Props::new())
}

/// The engine-dependent sites: every place the two engines order jobs differently goes here, and only
/// here, by name (the list in packages/native/DOCUMENTATION.md is this one).
pub const ENGINE_DEPENDENT_SITES: &[&str] = &[
    "scheduler.js:2387 initialize's `.finally(() => { initializePromise = null; })`",
    "scheduler.js:915 completeNativeJobs' `.finally(() => nativeCompletionActive.delete(taskId))`",
];

/// `promise.finally(onFinally)` for an `onFinally` that returns no thenable (both engine-dependent
/// sites): under V8 the specification's three jobs (the job layer's `finally`: `PromiseResolve(result)
/// .then(thunk)` returned from the callback), under JavaScriptCore one (`finally_plain`).
fn finally_by_engine(promise: &P, on_finally: impl FnOnce() + 'static) -> P {
    match engine() {
        Engine::V8 => promise.finally(move || {
            on_finally();
            done(V::Undef)
        }),
        Engine::JavaScriptCore => finally_plain(promise, on_finally),
    }
}

/// `promise.finally(onFinally)` with an `onFinally` that returns no thenable, as Bun's JavaScriptCore
/// runs it: one job, as `then` (`value` passed on, a rejection re-thrown).
fn finally_plain(promise: &P, on_finally: impl FnOnce() + 'static) -> P {
    let shared = Rc::new(RefCell::new(Some(on_finally)));
    let again = shared.clone();
    promise.then(
        move |value| {
            if let Some(on_finally) = shared.borrow_mut().take() {
                on_finally();
            }
            done(value)
        },
        move |reason| {
            if let Some(on_finally) = again.borrow_mut().take() {
                on_finally();
            }
            Err(reason)
        },
    )
}

/// `textByteLength(JSON.stringify(value))`: the UTF-8 length of the JSON text.
fn json_bytes(value: &V) -> f64 {
    match js::stringify_utf8(&tree(value)) {
        Ok(Some(bytes)) => bytes.len() as f64,
        _ => refuse("a released proof that does not stringify"),
    }
}

fn done(value: V) -> R<Resolution<V, V>> {
    Ok(Resolution::Value(value))
}

fn js_str(value: &V) -> JsStr {
    match value {
        V::Str(text) => text.clone(),
        V::Undef => JsStr::from("undefined"),
        V::Null => JsStr::from("null"),
        V::Bool(value) => JsStr::from(if *value { "true" } else { "false" }),
        V::Num(value) => JsStr::from(number_to_string(*value)),
        _ => refuse("a template string of an object"),
    }
}

/// `${a}\u0000${b}` (scheduler.js:139 `idempotencyIndexKey`).
fn index_key(root: &V, key: &V) -> JsStr {
    let mut out = js_str(root);
    out.push_units(&[0]);
    out.push_units(js_str(key).units());
    out
}

fn num(value: &V, what: &str) -> f64 {
    match value {
        V::Num(value) => *value,
        _ => refuse(&format!("arithmetic on {what}, which is no number")),
    }
}

/// `Math.max(a, b)`.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_positive() || b.is_sign_positive() { 0.0 } else { -0.0 }
    } else if a > b {
        a
    } else {
        b
    }
}

/// `Math.min(a, b)`.
fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_negative() || b.is_sign_negative() { -0.0 } else { 0.0 }
    } else if a < b {
        a
    } else {
        b
    }
}

fn is_terminal(task: &V) -> bool {
    contract::is_terminal_managed_task_status(&tree(&task.get("status")))
}

fn is_active(task: &V) -> bool {
    matches!(task.get("status"), V::Str(status) if ACTIVE_STATUSES.iter().any(|name| status == *name))
}

/// `typeof value === 'object' && value !== null` for an option object.
fn has_length(value: &V) -> bool {
    // `value?.length` truthy, for the arrays the scheduler tests so.
    value.get_opt("length").truthy()
}

/// `.sort(compareManagedTaskQueueOrder)`.
fn sort_queue(tasks: &mut [V]) -> R<()> {
    let mut failed = None;
    tasks.sort_by(|left, right| match primitives::compare_managed_task_queue_order(&tree(left), &tree(right)) {
        Ok(order) => order.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal),
        Err(error) => {
            failed.get_or_insert(error);
            std::cmp::Ordering::Equal
        }
    });
    match failed {
        Some(error) => pol(Err(error)),
        None => Ok(()),
    }
}

/// `createLedgerDecodeError(code, detail)` (scheduler.js:144-157).
fn ledger_decode_error(code: &str, detail: &Value) -> devryan_scheduler_policy::JsError {
    let part = |name: &str| match detail.as_object().and_then(|object| object.get_str(name)) {
        Some(Value::String(text)) => text.to_string_lossy(),
        Some(Value::Undefined) | None => "undefined".to_owned(),
        Some(_) => refuse("a ledger decode error detail that is no string"),
    };
    let (scheduler_code, message) = match code {
        "invalid_ledger_version" | "invalid_ledger_collections" => ("invalid_ledger", "managed orchestration ledger is invalid".to_owned()),
        "invalid_result_envelopes" => ("invalid_ledger", "managed result envelopes are invalid".to_owned()),
        "duplicate_task" => ("duplicate_task", format!("duplicate task {} in ledger", part("taskId"))),
        "duplicate_idempotency_key" => (
            "duplicate_idempotency_key",
            format!("duplicate idempotency key for root {}", part("rootSessionId")),
        ),
        "duplicate_result_envelope" | "orphan_result_envelope" => {
            ("invalid_result_envelope", format!("result envelope {} has no unique task", part("envelopeId")))
        }
        _ => refuse("an unknown ledger decode error"),
    };
    devryan_scheduler_policy::JsError::new("ManagedOrchestrationError", message).with_code(scheduler_code)
}

/// `error instanceof Error ? error.message : String(error)`.
fn error_message(error: &V) -> JsStr {
    if let V::Obj(object) = error
        && let crate::value::Body::Error { message, .. } = &*object.0.body.borrow()
    {
        return message.clone();
    }
    js_str(error)
}

/// `String.prototype.trim`'s white space and line terminators.
fn js_trim(text: &JsStr) -> &[u16] {
    let space = |unit: &u16| matches!(*unit, 0x09..=0x0d | 0x20 | 0xa0 | 0x1680 | 0x2000..=0x200a | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff);
    let units = text.units();
    let start = units.iter().position(|unit| !space(unit)).unwrap_or(units.len());
    let end = units.iter().rposition(|unit| !space(unit)).map_or(start, |at| at + 1);
    &units[start..end]
}

/// What a policy reads of a thrown value: an error as an object with its `name` (own, or its class's) and
/// `message`, any other value as data.
fn error_view(error: &V) -> Value {
    if let V::Obj(object) = error
        && let crate::value::Body::Error { class, message, props } = &*object.0.body.borrow()
    {
        let mut view = Props::new();
        view.set("name", props.get("name").cloned().unwrap_or_else(|| V::str(class)));
        view.set("message", V::Str(message.clone()));
        for (key, value) in props.entries() {
            if key != "name" {
                view.set_js(key, value);
            }
        }
        return tree(&V::from_props(view));
    }
    tree(error)
}

/// An insertion-ordered map (JavaScript's `Map`): setting an existing key keeps its place.
pub struct OMap<T: Clone> {
    slots: Vec<Option<(JsStr, T)>>,
    index: HashMap<JsStr, usize>,
}

impl<T: Clone> Default for OMap<T> {
    fn default() -> Self {
        OMap {
            slots: Vec::new(),
            index: HashMap::new(),
        }
    }
}

impl<T: Clone> OMap<T> {
    pub fn get(&self, key: &JsStr) -> Option<T> {
        self.index.get(key).and_then(|&at| self.slots[at].as_ref().map(|(_, value)| value.clone()))
    }
    pub fn has(&self, key: &JsStr) -> bool {
        self.index.contains_key(key)
    }
    pub fn set(&mut self, key: JsStr, value: T) {
        if let Some(&at) = self.index.get(&key) {
            self.slots[at] = Some((key, value));
            return;
        }
        self.index.insert(key.clone(), self.slots.len());
        self.slots.push(Some((key, value)));
    }
    pub fn delete(&mut self, key: &JsStr) -> bool {
        match self.index.remove(key) {
            Some(at) => {
                self.slots[at] = None;
                true
            }
            None => false,
        }
    }
    pub fn insert(&mut self, key: JsStr, value: T) {
        self.set(key, value);
    }
    pub fn remove(&mut self, key: &JsStr) -> Option<T> {
        let value = self.get(key);
        self.delete(key);
        value
    }
    pub fn contains_key(&self, key: &JsStr) -> bool {
        self.has(key)
    }
    pub fn clear(&mut self) {
        self.slots.clear();
        self.index.clear();
    }
    pub fn keys(&self) -> Vec<JsStr> {
        self.slots.iter().flatten().map(|(key, _)| key.clone()).collect()
    }
    pub fn values(&self) -> Vec<T> {
        self.slots.iter().flatten().map(|(_, value)| value.clone()).collect()
    }
    pub fn len(&self) -> usize {
        self.index.len()
    }
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }
}

/// `cloneTask(task)` (scheduler.js:105): a spread of the task with its nested records copied.
pub fn clone_task(task: &V) -> V {
    match clone_task_checked(task) {
        Some(clone) => clone,
        None => refuse("cloneTask of a task whose canonicalRefs is no array (the JavaScript throws a TypeError)"),
    }
}

/// `cloneTask(task)`, or `None` where the JavaScript throws its TypeError (a record whose canonicalRefs is no array).
pub fn clone_task_checked(task: &V) -> Option<V> {
    if !task.truthy() {
        return Some(V::Null);
    }
    if !task.get("canonicalRefs").is_array() {
        return None;
    }
    let mut props = task.spread();
    if task.get("nativeJobSegments").truthy() {
        props.set("nativeJobSegments", task.get("nativeJobSegments").array_map_spread());
    }
    for key in [
        "primaryStepBudget",
        "approvedPlanRef",
        "requiredChecks",
        "taskPrerequisites",
        "requiredCheckReceipts",
        "requiredCheckCorrections",
    ] {
        let value = task.get(key);
        if value.truthy() {
            props.set(key, structured(&value));
        }
    }
    let spread_or_null = |value: V| if value.truthy() { V::from_props(value.spread()) } else { V::Null };
    props.set("transportRecovery", spread_or_null(task.get("transportRecovery")));
    props.set("waitingReason", spread_or_null(task.get("waitingReason")));
    props.set("canonicalRefs", task.get("canonicalRefs").array_map_spread());
    Some(V::from_props(props))
}

/// A task record with one member changed: `{ ...previous, key: value }`.
fn with(previous: &V, changes: Vec<(&str, V)>) -> V {
    let mut props = previous.spread();
    for (key, value) in changes {
        props.set(key, value);
    }
    V::from_props(props)
}

fn task_id(task: &V) -> JsStr {
    match task.get("taskId") {
        V::Str(text) => text,
        _ => refuse("a task without a string taskId"),
    }
}

// ------------------------------------------------------------------ the core

pub struct Core {
    schedulers: RefCell<HashMap<i64, Rc<Sched>>>,
}

impl Default for Core {
    fn default() -> Core {
        Core::new()
    }
}

impl Core {
    pub fn new() -> Core {
        Core {
            schedulers: RefCell::new(HashMap::new()),
        }
    }

    /// `createManagedTaskScheduler(options = {})` (scheduler.js:220).
    pub fn construct(&self, c: i64, args: Vec<V>) -> R<V> {
        let options = match args.into_iter().next() {
            Some(V::Host(options)) if &*options.kind == "options" => options,
            Some(V::Undef) | None => refuse("createManagedTaskScheduler without options (its defaults are not ported)"),
            Some(_) => refuse("createManagedTaskScheduler with options that are not the host's object"),
        };
        let sched = Sched::construct(c, options)?;
        self.schedulers.borrow_mut().insert(c, sched);
        Ok(V::Null)
    }

    pub fn call(&self, c: i64, member: &str, args: Vec<V>) -> R<V> {
        let Some(sched) = self.schedulers.borrow().get(&c).cloned() else {
            refuse("a member of a construction that threw")
        };
        let arg = |index: usize| args.get(index).cloned().unwrap_or(V::Undef);
        match member {
            "initialize" => sched.initialize_member(args.first().cloned().unwrap_or(V::Undef)),
            "submit" => sched.submit(args.first().cloned().unwrap_or(V::Undef), args.get(1).cloned().unwrap_or(V::Undef)),
            "flush" => Ok(V::Promise(sched.flush())),
            "cancelTask" => Ok(V::Promise(
                sched.cancel_task(args.first().cloned().unwrap_or(V::Undef), args.get(1).cloned().unwrap_or(V::Undef)),
            )),
            "readNativeJobInputDispositions" => Ok(V::Promise(sched.read_native_job_input_dispositions())),
            "getDiagnostics" => sched.get_diagnostics(),
            "declareObjectiveChecks" => Ok(V::Promise(sched.declare_objective_checks(arg(0), arg(1), arg(2), arg(3)))),
            "discardObjectiveChecks" => Ok(V::Promise(sched.discard_objective_checks(arg(0), arg(1)))),
            "getObjectiveRequiredChecks" => sched.get_objective_required_checks(arg(0)),
            "getRequiredCheckTasks" => Ok(sched.get_required_check_tasks(arg(0), arg(1))),
            "getRequiredCheckTask" => Ok(sched.get_required_check_task(arg(0), arg(1))),
            "recordRequiredChecks" => Ok(V::Promise(sched.record_required_checks(arg(0), arg(1), arg(2), arg(3)))),
            "recordRequiredCheck" => Ok(V::Promise(sched.record_required_checks(arg(0), arg(1), V::array(vec![arg(2)]), arg(3)))),
            "getSnapshot" => Ok(sched.get_snapshot()),
            "cancelSessionsForRemoval" => Ok(V::Promise(sched.cancel_sessions_for_removal(arg(0)))),
            "releaseModeLease" => Ok(V::Promise(sched.release_mode_lease(arg(0), arg(1)))),
            "acceptPrimaryPrompt" => Ok(V::Promise(sched.accept_primary_prompt(arg(0)))),
            "recordPrimaryStep" => Ok(V::Promise(sched.record_primary_step(arg(0)))),
            "claimPrimaryStepBudgetWarning" => Ok(V::Promise(sched.claim_primary_step_budget_warning(arg(0)))),
            "correctRequiredCheck" => Ok(V::Promise(sched.correct_required_check(arg(0), arg(1), arg(2)))),
            "waiveRequiredChecks" => Ok(V::Promise(sched.waive_required_checks(arg(0), arg(1), arg(2)))),
            "verifyNativeJobSegment" => Ok(V::Promise(sched.verify_native_job_segment(arg(0))?)),
            "cancelAutoResumeForSession" => Ok(V::Promise(sched.cancel_auto_resume_for_session(arg(0), arg(1)))),
            "setResultAutoResume" => Ok(V::Promise(sched.set_result_auto_resume(arg(0), arg(1)))),
            "childAttempt" => Ok(sched.child_attempt(arg(0), arg(1))),
            "getChildAssignment" => Ok(sched.get_child_assignment(arg(0), arg(1))),
            "withNativePromptContext" => Ok(V::Promise(
                sched.with_native_prompt_context(args.first().cloned().unwrap_or(V::Undef), args.get(1).cloned().unwrap_or(V::Undef)),
            )),
            "verifyTaskSettlement" => Ok(V::Promise(
                sched.verify_task_settlement(args.first().cloned().unwrap_or(V::Undef), args.get(1).cloned().unwrap_or(V::Undef))?,
            )),
            "verifyTaskDispatch" => Ok(V::Promise(
                sched.verify_task_dispatch(args.first().cloned().unwrap_or(V::Undef), args.get(1).cloned().unwrap_or(V::Undef))?,
            )),
            "claimProviderRecoveryContinuation" => Ok(V::Promise(
                sched.claim_provider_recovery_continuation(args.first().cloned().unwrap_or(V::Undef)),
            )),
            "releaseProviderRecoveryContinuation" => Ok(V::Promise(
                sched.release_provider_recovery_continuation(args.first().cloned().unwrap_or(V::Undef)),
            )),
            "verifyRecoveredCollection" => Ok(V::Promise(sched.verify_recovered_collection(args.first().cloned().unwrap_or(V::Undef)))),
            "listReadyProviderRecoveryContinuations" => sched.list_ready_provider_recovery_continuations(args.first().cloned().unwrap_or(V::Undef)),
            "acceptOperatorStop" => Ok(V::Promise(sched.accept_operator_stop(args.first().cloned().unwrap_or(V::Undef)))),
            "withdrawOperatorStop" => Ok(V::Promise(sched.withdraw_operator_stop(args.first().cloned().unwrap_or(V::Undef)))),
            "readOperatorStop" => sched.read_operator_stop(args.first().cloned().unwrap_or(V::Undef)),
            "inspectAgentHandoff" => Ok(V::Promise(sched.inspect_agent_handoff(args.first().cloned().unwrap_or(V::Undef)))),
            "confirmAgentHandoff" => Ok(V::Promise(sched.confirm_agent_handoff(args.first().cloned().unwrap_or(V::Undef)))),
            "recordOperatorStop" => Ok(V::Promise(sched.record_operator_stop(args.first().cloned().unwrap_or(V::Undef))?)),
            "getTask" => Ok(sched.get_task(&args.first().cloned().unwrap_or(V::Undef))),
            "getResultEnvelope" => Ok(sched.get_result_envelope(&args.first().cloned().unwrap_or(V::Undef))),
            "listTasks" => sched.list_tasks(args.first().cloned().unwrap_or(V::Undef)),
            "listResultEnvelopes" => sched.list_result_envelopes(args.first().cloned().unwrap_or(V::Undef)),
            "withRuntimeRestart" => Ok(V::Promise(sched.with_runtime_restart(args.first().cloned().unwrap_or(V::Undef)))),
            "recoverStoppedRuntime" => Ok(V::Promise(sched.recover_stopped_runtime(args.first().cloned().unwrap_or(V::Undef)))),
            "acknowledgeResult" => Ok(V::Promise(sched.acknowledge_result(
                args.first().cloned().unwrap_or(V::Undef),
                args.get(1).cloned().unwrap_or(V::Undef),
                false,
            ))),
            "inspectDispatchBarrier" => Ok(V::Promise(sched.inspect_dispatch_barrier(args.first().cloned().unwrap_or(V::Undef)))),
            "shutdown" => Ok(V::Promise(sched.shutdown())),
            "waitForTask" => sched.wait_for_task(args.first().cloned().unwrap_or(V::Undef), args.get(1).cloned().unwrap_or(V::Undef)),
            "waitForAnyTask" => sched.wait_for_any_task(arg(0)),
            "waitForResultCommit" => sched.wait_for_result_commit(arg(0)),
            "waitForResultAction" => sched.wait_for_result_action(arg(0), arg(1)),
            "waitForDispatchBarrier" => sched.wait_for_dispatch_barrier(arg(0), arg(1)),
            other => refuse(&format!("the member {other}")),
        }
    }

    pub fn invoke(&self, _c: i64, function: i64, args: Vec<V>) -> R<V> {
        match wire::function(function) {
            Some(V::Func(func)) => (func.0.body)(args),
            _ => wire::fatal("an input calls a function this process never handed out"),
        }
    }
}

/// The persistence writer's ownership record (scheduler.js:550).
/// `PERSISTENCE_PHASES` (scheduler.js:86-87).
const PERSISTENCE_PHASES: [&str; 14] = [
    "owner_verify",
    "previous_read",
    "backup",
    "directory_create",
    "temporary_cleanup",
    "temporary_open",
    "write",
    "file_sync",
    "file_close",
    "rename",
    "permissions",
    "directory_sync",
    "native_commit",
    "commit_confirm",
];

/// A task waiter (`{ resolve, reject }` with its wait-slice timer, scheduler.js:2873-2931).
struct Waiter {
    resolvers: devryan_js_layer::jobs::Resolvers<V, V>,
    timer: RefCell<Option<V>>,
    settled: Cell<bool>,
    /// Its abort listener on the host's signal (`onAbort`), removed when it settles.
    abort: RefCell<Option<(crate::value::HostSignal, u64)>>,
}

struct Owner {
    timer: RefCell<V>,
    attention: Cell<bool>,
    /// `startedAt` (scheduler.js:550), which `getDiagnostics` reads.
    started_at: f64,
    /// `phase`, `progressAt` and the phases `completed` (scheduler.js:550-552, 576-585).
    phase: RefCell<V>,
    progress_at: Cell<f64>,
    completed: RefCell<Vec<JsStr>>,
}

pub struct Sched {
    c: i64,
    abort_timeout_ms: f64,
    cancellation_promises: RefCell<OMap<P>>,
    cancellation_owners: RefCell<OMap<Rc<cancel::CancelOwner>>>,
    /// `dispatchPaused` (a count), `runtimeUnavailable`, `deferredDispatches` (core/restart.rs).
    /// `handoffLocks` (core/handoff.rs).
    handoff_locks: RefCell<OMap<Rc<handoff::HandoffLock>>>,
    /// `runCleanupTimers` (core/run_cleanup.rs).
    run_cleanup_timers: RefCell<OMap<V>>,
    /// `providerRecoveryContinuationClaims` (core/claims.rs) and its lease.
    claims: RefCell<OMap<(V, f64)>>,
    continuation_lease_ms: f64,
    /// `objectiveChecks` (core/objectives.rs).
    objective_checks: RefCell<OMap<V>>,
    dispatch_paused: Cell<i64>,
    runtime_unavailable: Cell<bool>,
    deferred_dispatches: RefCell<OMap<(V, &'static str)>>,
    /// `acknowledgementPromises`: each pending acknowledgement's promise.
    acknowledgements: RefCell<OMap<P>>,
    /// The action and identity of each pending acknowledgement (`acknowledgementPromises`' other two members).
    acknowledging: RefCell<OMap<V>>,
    proofs: proofs::Proofs,
    after_commit: RefCell<Vec<Work>>,
    native_completion_active: RefCell<OMap<P>>,
    native_completion_timers: RefCell<OMap<V>>,
    native_completion_failures: RefCell<OMap<bool>>,
    proof_store: bool,
    cursor_read_only: bool,
    resume_options: Option<resume::ResumeOptions>,
    resume: resume::Resume,
    options: HostRef,
    executor: V,
    persistence: V,
    now_fn: V,
    schedule_timeout: V,
    cancel_timeout: V,
    create_task_id: V,
    create_lease_token: V,
    create_wave_id: V,
    publish_event: Option<V>,
    logger: V,
    persistence_stall_ms: f64,
    max_terminal_records: V,
    max_history_age_ms: V,
    max_persisted_bytes: V,
    starting_lease_timeout_ms: f64,
    admit_launch: Option<V>,
    tasks: RefCell<OMap<V>>,
    result_envelopes: RefCell<OMap<V>>,
    idempotency_index: RefCell<HashMap<JsStr, JsStr>>,
    active_launches: RefCell<OMap<P>>,
    timeout_timers: RefCell<OMap<V>>,
    operator_stop_timers: RefCell<OMap<V>>,
    starting_lease_timers: RefCell<OMap<V>>,
    reconciliation_retry_timers: RefCell<OMap<V>>,
    reconciliation_retry_ms: f64,
    task_waiters: RefCell<OMap<Vec<Rc<Waiter>>>>,
    /// `publishedBarriers` (scheduler.js:428): the last barrier state reported per root.
    published_barriers: RefCell<OMap<&'static str>>,
    /// `sessionRemovalHolds` (core/removal.rs): by `${directory}\0${sessionID}`.
    removal_holds: RefCell<OMap<V>>,
    /// The result action, collection and commit waiters (core/waits.rs).
    waits: waits::Waits,
    initialized: Cell<bool>,
    activated: Cell<bool>,
    shut_down: Cell<bool>,
    initialize_promise: RefCell<Option<P>>,
    mutation_tail: RefCell<P>,
    committed_read_state: RefCell<V>,
    persistence_owner: RefCell<Option<Rc<Owner>>>,
    uncommitted_read: Cell<bool>,
    publication_tail: RefCell<P>,
    recovering: Cell<bool>,
    admission_retry_timer: RefCell<Option<V>>,
    admission_retry_due_at: Cell<Option<f64>>,
    shutdown_promise: RefCell<Option<P>>,
    admission_held_count: Cell<f64>,
    /// `compactedTaskCount`, `lastSerializedBytes` (getDiagnostics).
    compacted_task_count: Cell<f64>,
    last_serialized_bytes: Cell<f64>,
}

impl Sched {
    // -------------------------------------------------------------- host access

    /// `options[key]`: a read the host answers.
    fn opt(&self, key: &str) -> V {
        host::get_member(self.c, &self.options, key)
    }

    /// `holder[key]` of a host object or of one of this process's values.
    fn member(&self, holder: &V, key: &str) -> V {
        match holder {
            V::Host(reference) if &*reference.kind == "port-object" || &*reference.kind == "options" => host::get_member(self.c, reference, key),
            V::Host(_) => refuse("a member of a host function"),
            other => other.get(key),
        }
    }

    /// `Object.prototype.hasOwnProperty.call(holder, key)` of an object (the host's, or one that crossed).
    fn has_own(&self, holder: &V, key: &str) -> bool {
        match holder {
            V::Host(reference) if &*reference.kind == "port-object" || &*reference.kind == "options" => host::has_own_member(self.c, reference, key),
            V::Obj(_) => holder.entries().iter().any(|(name, _)| *name == key),
            _ => refuse("an own-member check of a value that is no object"),
        }
    }

    /// `removalHeld(task)` (scheduler.js:330-331): a session of the task (its root, child or resume session) is held
    /// by a session removal in its directory.
    fn removal_held(&self, task: &V) -> bool {
        if self.removal_holds.borrow().is_empty() {
            return false;
        }
        ["rootSessionId", "childSessionId", "resumeSessionId"].iter().any(|key| {
            let id = task.get(key);
            id.truthy() && self.removal_holds.borrow().has(&index_key(&task.get("directory"), &id))
        })
    }

    /// `assertNotRemoving(task)` (scheduler.js:332-334).
    fn assert_not_removing(&self, task: &V) -> R<()> {
        if task.truthy() && self.removal_held(task) {
            return Err(self.error("session_removal_pending", "Session removal has closed managed task admission".into()));
        }
        Ok(())
    }

    /// `holder[symbol]` for a symbol of the scheduler's own module, named by its description (protocol version 2's
    /// tag `y`): read through the host for its objects; a plain object that crossed holds its symbol-keyed data
    /// members itself (protocol version 4's `y` members).
    fn member_symbol(&self, holder: &V, description: &str) -> V {
        match holder {
            V::Host(reference) if &*reference.kind == "port-object" || &*reference.kind == "options" => host::get_member_symbol(self.c, reference, description),
            V::Obj(object) => match &*object.0.body.borrow() {
                crate::value::Body::Object(props) | crate::value::Body::Error { props, .. } => props.get_described(description).cloned().unwrap_or(V::Undef),
                crate::value::Body::Array(_) => V::Undef,
            },
            V::Str(_) | V::Num(_) | V::Bool(_) => V::Undef,
            _ => refuse("a symbol-keyed member of a value the host holds"),
        }
    }

    /// `f(...args)`.
    fn call_fn(&self, function: &V, args: Vec<V>) -> R<V> {
        match function {
            V::Host(reference) => host::call(self.c, reference, &args),
            V::Func(func) => (func.0.body)(args),
            _ => Err(V::error("TypeError", "function is not a function", Props::new())),
        }
    }

    /// `f?.()`: `undefined` for a nullish `f`.
    fn call_optional(&self, function: &V) -> R<V> {
        if function.is_nullish() {
            Ok(V::Undef)
        } else {
            self.call_fn(function, Vec::new())
        }
    }

    /// `now()`.
    fn now(&self) -> R<f64> {
        let value = self.call_fn(&self.now_fn, Vec::new())?;
        Ok(num(&value, "now()"))
    }

    /// `unrefTimer(scheduleTimeout(callback, delay))` (scheduler.js:367): the host's handle has no `unref`.
    fn set_timer(&self, callback: V, delay: f64) -> R<V> {
        let handle = self.call_fn(&self.schedule_timeout, vec![callback, V::Num(delay)])?;
        if handle.truthy() && self.member(&handle, "unref").is_function() {
            refuse("a timer handle with unref");
        }
        Ok(handle)
    }

    fn cancel(&self, handle: V) -> R<()> {
        self.call_fn(&self.cancel_timeout, vec![handle])?;
        Ok(())
    }

    /// `options.onMutationTiming ? performance.now() : 0` (scheduler.js:378, 381): the clock read at its site.
    fn mutation_clock(&self, site: &str) -> R<f64> {
        if !self.opt("onMutationTiming").truthy() {
            return Ok(0.0);
        }
        self.performance_now(site)
    }

    /// `performance.now()` at a named site: a hidden clock read.
    fn performance_now(&self, site: &str) -> R<f64> {
        match host::ask(self.c, "clock", vec![("source", Value::string("performance")), ("site", Value::string(site))]) {
            V::Num(at) => Ok(at),
            _ => refuse("a performance clock that is no number"),
        }
    }

    fn error(&self, code: &str, message: String) -> V {
        V::orchestration_error(code, message)
    }

    // -------------------------------------------------------------- construction

    /// scheduler.js:220-400: the options read in the JavaScript's order, then the empty state.
    fn construct(c: i64, options: HostRef) -> R<Rc<Sched>> {
        let read = |key: &str| host::get_member(c, &options, key);
        let range = |message: &str| Err(V::error("RangeError", message, Props::new()));
        let cursor_read_only = matches!(read("cursorReadOnly"), V::Bool(true));
        let executor = read("executor");
        // `if (!executor || typeof executor.start !== 'function')`
        let start_ok = executor.truthy()
            && match &executor {
                V::Host(reference) if &*reference.kind == "port-object" => host::get_member(c, reference, "start").is_function(),
                V::Host(_) => refuse("an executor that is a function"),
                other => other.get("start").is_function(),
            };
        if !start_ok {
            return Err(V::error("TypeError", "executor.start is required", Props::new()));
        }
        let persistence = read("persistence");
        if persistence.is_nullish() {
            refuse("the default persistence (createDefaultPersistence)");
        }
        let required = |value: V, what: &str| if value.is_nullish() { refuse(&format!("the default {what}")) } else { value };
        let now_fn = required(read("now"), "clock (Date.now)");
        let schedule_timeout = required(read("scheduleTimeout"), "setTimeout");
        let cancel_timeout = required(read("cancelTimeout"), "clearTimeout");
        let abort_timeout_ms = read("abortTimeoutMs");
        let abort_timeout_ms = if abort_timeout_ms.is_nullish() {
            5_000.0
        } else {
            num(&abort_timeout_ms, "abortTimeoutMs")
        };
        if !abort_timeout_ms.is_finite() || abort_timeout_ms < 1.0 {
            return range("abortTimeoutMs must be a positive finite number");
        }
        let create_task_id = required(read("createTaskId"), "createTaskId (createRandomId)");
        let create_lease_token = required(read("createLeaseToken"), "createLeaseToken (createRandomId)");
        let create_wave_id = required(read("createWaveId"), "createWaveId (createRandomId)");
        let publish_event = read("publishEvent");
        let publish_event = if publish_event.is_nullish() { None } else { Some(publish_event) };
        let logger = read("logger");
        if logger.is_nullish() {
            refuse("the default logger (console)");
        }
        let finite_at_least = |value: V, fallback: f64, name: &str| -> R<f64> {
            let number = if value.is_nullish() { fallback } else { num(&value, name) };
            if !number.is_finite() || number < 1.0 {
                return Err(V::error("RangeError", format!("{name} must be a positive finite number"), Props::new()));
            }
            Ok(number)
        };
        let persistence_stall_ms = finite_at_least(read("persistenceStallMs"), PERSISTENCE_STALL_MS, "persistenceStallMs")?;
        let or = |value: V, fallback: f64| if value.is_nullish() { V::Num(fallback) } else { value };
        let max_terminal_records = or(read("maxTerminalRecords"), persistence::DEFAULT_MANAGED_TERMINAL_MAX_RECORDS);
        let max_history_age_ms = or(read("maxHistoryAgeMs"), persistence::DEFAULT_MANAGED_TERMINAL_MAX_AGE_MS);
        let max_persisted_bytes = or(read("maxPersistedBytes"), persistence::DEFAULT_MANAGED_LEDGER_MAX_BYTES);
        let starting_lease_timeout_ms = finite_at_least(read("startingLeaseTimeoutMs"), 60_000.0, "startingLeaseTimeoutMs")?;
        let reconciliation_retry_ms = finite_at_least(read("reconciliationRetryMs"), 1_000.0, "reconciliationRetryMs")?;
        let continuation_lease_ms = finite_at_least(read("providerRecoveryContinuationLeaseMs"), 60_000.0, "providerRecoveryContinuationLeaseMs")?;
        // `options.autoResume && typeof options.autoResume === 'object' ? options.autoResume : null` (scheduler.js:258-274)
        let auto_resume = read("autoResume");
        let auto_resume = if auto_resume.truthy() && read("autoResume").type_of() == "object" {
            read("autoResume")
        } else {
            V::Null
        };
        let resume_member = |key: &str| match &auto_resume {
            V::Null => V::Undef,
            V::Host(reference) => host::get_member(c, reference, key),
            other => other.get(key),
        };
        let attempt = resume_member("attempt");
        let attempt = if attempt.is_function() { Some(attempt) } else { None };
        let or_default = |value: V, fallback: V| if value.is_nullish() { fallback } else { value };
        let startup_grace = or_default(resume_member("startupGraceMs"), V::Num(15_000.0));
        let probe_stagger = or_default(resume_member("probeStaggerMs"), V::Num(60_000.0));
        let default_enabled = or_default(resume_member("defaultEnabled"), V::Bool(true));
        let non_negative = |value: &V| matches!(value, V::Num(number) if number.is_finite() && *number >= 0.0);
        if !non_negative(&startup_grace) {
            return range("autoResume.startupGraceMs must be a non-negative finite number");
        }
        if !non_negative(&probe_stagger) {
            return range("autoResume.probeStaggerMs must be a non-negative finite number");
        }
        let resume_options = attempt.map(|attempt| resume::ResumeOptions {
            options: auto_resume.clone(),
            attempt,
            startup_grace_ms: num(&startup_grace, "startupGraceMs"),
            probe_stagger_ms: num(&probe_stagger, "probeStaggerMs"),
            default_enabled,
        });
        let admit_launch = read("admitLaunch");
        let admit_launch = if admit_launch.is_function() { Some(admit_launch) } else { None };
        // `['loadNativeJobProofShards', …].every(name => typeof persistence[name] === 'function')` (scheduler.js:290)
        let member = |name: &str| match &persistence {
            V::Host(reference) if &*reference.kind == "port-object" => host::get_member(c, reference, name),
            V::Host(_) => refuse("a persistence that is a function"),
            other => other.get(name),
        };
        let proof_store = ["loadNativeJobProofShards", "putNativeJobProofShard", "removeNativeJobProofShard"]
            .iter()
            .all(|name| member(name).is_function());
        // The proof store (scheduler.js:290): loaded at initialize, written when a compaction releases proofs.
        Ok(Rc::new(Sched {
            c,
            abort_timeout_ms,
            cancellation_promises: RefCell::new(OMap::default()),
            cancellation_owners: RefCell::new(OMap::default()),
            handoff_locks: RefCell::new(OMap::default()),
            run_cleanup_timers: RefCell::new(OMap::default()),
            claims: RefCell::new(OMap::default()),
            continuation_lease_ms,
            objective_checks: RefCell::new(OMap::default()),
            dispatch_paused: Cell::new(0),
            runtime_unavailable: Cell::new(false),
            deferred_dispatches: RefCell::new(OMap::default()),
            acknowledgements: RefCell::new(OMap::default()),
            acknowledging: RefCell::new(OMap::default()),
            proofs: proofs::Proofs::default(),
            after_commit: RefCell::new(Vec::new()),
            native_completion_active: RefCell::new(OMap::default()),
            native_completion_timers: RefCell::new(OMap::default()),
            native_completion_failures: RefCell::new(OMap::default()),
            proof_store,
            cursor_read_only,
            resume_options,
            resume: resume::Resume::default(),
            options,
            executor,
            persistence,
            now_fn,
            schedule_timeout,
            cancel_timeout,
            create_task_id,
            create_lease_token,
            create_wave_id,
            publish_event,
            logger,
            persistence_stall_ms,
            max_terminal_records,
            max_history_age_ms,
            max_persisted_bytes,
            starting_lease_timeout_ms,
            admit_launch,
            tasks: RefCell::new(OMap::default()),
            result_envelopes: RefCell::new(OMap::default()),
            idempotency_index: RefCell::new(HashMap::new()),
            active_launches: RefCell::new(OMap::default()),
            timeout_timers: RefCell::new(OMap::default()),
            operator_stop_timers: RefCell::new(OMap::default()),
            starting_lease_timers: RefCell::new(OMap::default()),
            reconciliation_retry_timers: RefCell::new(OMap::default()),
            reconciliation_retry_ms,
            task_waiters: RefCell::new(OMap::default()),
            published_barriers: RefCell::new(OMap::default()),
            removal_holds: RefCell::new(OMap::default()),
            waits: waits::Waits::default(),
            initialized: Cell::new(false),
            activated: Cell::new(false),
            shut_down: Cell::new(false),
            initialize_promise: RefCell::new(None),
            mutation_tail: RefCell::new(jobs::value(V::Undef)),
            committed_read_state: RefCell::new(V::object(vec![
                ("version", V::Num(1.0)),
                ("tasks", V::array(Vec::new())),
                ("resultEnvelopes", V::array(Vec::new())),
            ])),
            persistence_owner: RefCell::new(None),
            uncommitted_read: Cell::new(false),
            publication_tail: RefCell::new(jobs::value(V::Undef)),
            recovering: Cell::new(false),
            admission_retry_timer: RefCell::new(None),
            admission_retry_due_at: Cell::new(None),
            shutdown_promise: RefCell::new(None),
            admission_held_count: Cell::new(0.0),
            compacted_task_count: Cell::new(0.0),
            last_serialized_bytes: Cell::new(0.0),
        }))
    }

    // -------------------------------------------------------------- the exclusive section

    /// `runExclusive(operation)` (scheduler.js:377-404).
    fn run_exclusive(self: &Rc<Self>, operation: Op) -> R<P> {
        let queued_at = self.mutation_clock("runExclusive.queued")?; // queuedAt, scheduler.js:378
        let shared = Rc::new(RefCell::new(Some(operation)));
        let registered: Rc<RefCell<Vec<Work>>> = Rc::new(RefCell::new(Vec::new()));
        let make_run = |s: Rc<Sched>, shared: Rc<RefCell<Option<Op>>>, registered: Rc<RefCell<Vec<Work>>>| {
            move |_: V| -> R<Resolution<V, V>> {
                let operation = shared.borrow_mut().take().expect("run runs once");
                Ok(Resolution::Promise(s.clone().exclusive_run(operation, registered, queued_at)))
            }
        };
        let tail = self.mutation_tail.borrow().clone();
        // scheduler.js:393 `mutationTail.then(run, run)`
        let result = tail.then(
            make_run(self.clone(), shared.clone(), registered.clone()),
            make_run(self.clone(), shared, registered.clone()),
        );
        // scheduler.js:394
        *self.mutation_tail.borrow_mut() = result.catch(|_| done(V::Undef));
        // scheduler.js:395-402 `void result.then(release, release)`: each registered work as
        // `void Promise.resolve().then(work).catch(warn)`.
        let release = |s: Rc<Sched>, registered: Rc<RefCell<Vec<Work>>>| {
            move |_: V| -> R<Resolution<V, V>> {
                for work in registered.borrow().iter() {
                    let work = work.clone();
                    let started = jobs::value::<V, V>(V::Undef).then_ok(move |_| Ok(Resolution::Promise(work())));
                    let w = s.clone();
                    let _ = started.catch(move |error| {
                        w.warn(
                            "[ManagedOrchestration] After-commit work failed",
                            V::object(vec![("error", V::Str(error_message(&error)))]),
                        )?;
                        done(V::Undef)
                    });
                }
                done(V::Undef)
            }
        };
        let _ = result.then(release(self.clone(), registered.clone()), release(self.clone(), registered));
        Ok(result)
    }

    /// `run` of runExclusive (scheduler.js:380-391): the operation awaited, then the `finally`.
    fn exclusive_run(self: Rc<Self>, operation: Op, registered: Rc<RefCell<Vec<Work>>>, queued_at: f64) -> P {
        async_fn(async move {
            let started_at = self.mutation_clock("runExclusive.started")?; // startedAt, scheduler.js:381
            let outcome = match operation() {
                Ok(promise) => promise.await, // await scheduler.js:383
                Err(error) => Err(error),
            };
            // finally, scheduler.js:384-390
            self.uncommitted_read.set(false);
            *registered.borrow_mut() = std::mem::take(&mut *self.after_commit.borrow_mut());
            if self.opt("onMutationTiming").truthy() {
                // `void Promise.resolve(options.onMutationTiming(Object.freeze({ … }))).catch(() => {})`, a throw ignored.
                let held = self.performance_now("runExclusive.held")?;
                let report = V::object(vec![
                    ("waitMs", V::Num(started_at - queued_at)),
                    ("holdMs", V::Num(held - started_at)),
                    ("failed", V::Bool(outcome.is_err())),
                ]);
                let observer = self.opt("onMutationTiming");
                if let Ok(answer) = self.call_fn(&observer, vec![report]) {
                    let answer = match answer {
                        V::Promise(promise) => promise,
                        other => jobs::value(other),
                    };
                    let _ = answer.catch(|_| done(V::Undef));
                }
            }
            outcome.map(Resolution::Value)
        })
    }

    // -------------------------------------------------------------- persistence

    /// `snapshotLocked()` (scheduler.js:406).
    /// `.sort((left, right) => left.createdAt - right.createdAt || left.taskId.localeCompare(right.taskId))`.
    fn sort_snapshot_tasks(tasks: &mut [V]) {
        let mut failed = None;
        tasks.sort_by(|left, right| {
            let created = num(&left.get("createdAt"), "createdAt") - num(&right.get("createdAt"), "createdAt");
            let order = if created != 0.0 && !created.is_nan() {
                created
            } else {
                match primitives::locale_compare_ids(&task_id(left), &task_id(right)) {
                    Ok(order) => order,
                    Err(error) => {
                        failed.get_or_insert(error);
                        0.0
                    }
                }
            };
            order.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
        });
        if let Some(error) = failed {
            let _ = pol::<()>(Err(error));
        }
    }

    /// `.sort((left, right) => left.sequence - right.sequence).map((envelope) => structuredClone(envelope))`.
    fn sorted_envelope_clones(mut envelopes: Vec<V>) -> Vec<V> {
        envelopes.sort_by(|left, right| {
            let order = num(&left.get("sequence"), "sequence") - num(&right.get("sequence"), "sequence");
            order.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
        });
        envelopes.iter().map(|envelope| V::from_tree(&tree(envelope))).collect()
    }

    fn snapshot_locked(&self) -> V {
        let mut tasks = self.tasks.borrow().values();
        Self::sort_snapshot_tasks(&mut tasks);
        let envelopes = Self::sorted_envelope_clones(self.result_envelopes.borrow().values());
        // scheduler.js:408: the objective checks, structured-cloned, when there are any.
        let objectives: Vec<V> = self
            .objective_checks
            .borrow()
            .values()
            .iter()
            .map(|record| V::from_tree(&tree(record)))
            .collect();
        let mut fields = vec![("version", V::Num(1.0))];
        if !objectives.is_empty() {
            fields.push(("objectiveChecks", V::array(objectives)));
        }
        fields.push(("tasks", V::array(tasks.iter().map(clone_task).collect())));
        fields.push(("resultEnvelopes", V::array(envelopes)));
        V::object(fields)
    }

    /// `persistLocked()` (scheduler.js:516-635).
    fn persist_locked(self: &Rc<Self>) -> P {
        let s = self.clone();
        async_fn(async move {
            s.uncommitted_read.set(true);
            let snapshot = s.snapshot_locked();
            let at = s.now()?;
            let expire = s.opt("expireUnacknowledged");
            let expire = if expire.is_nullish() {
                let env = host::ask(
                    s.c,
                    "env",
                    vec![
                        ("site", Value::string("persistLocked")),
                        ("name", Value::string("DEVRYAN_ORCHESTRATION_UNACKNOWLEDGED_EXPIRY")),
                    ],
                );
                V::Bool(!env.is_str("0"))
            } else {
                expire
            };
            let options = V::object(vec![
                ("now", V::Num(at)),
                ("maxTerminalRecords", s.max_terminal_records.clone()),
                ("maxAgeMs", s.max_history_age_ms.clone()),
                ("maxBytes", s.max_persisted_bytes.clone()),
                ("expireUnacknowledged", expire),
                ("assumeOwnedInput", V::Bool(true)),
            ]);
            let compaction = V::from_tree(&pol(persistence::compact_managed_orchestration_state(&tree(&snapshot), &tree(&options)))?);
            // `assumeOwnedInput` (persistence.js:194): a record the compaction keeps is the snapshot's own object, so
            // what it shares (a loaded task's `operatorStop`) is shared in the save; the tree result is put back.
            // A tombstoned record is the compaction's new object (persistence.js builds it); every other is the input's.
            let state = compaction.get("state");
            let fresh: std::collections::HashSet<String> = compaction.get("tombstonedTaskIds").items().iter().map(|id| js_str(id).to_string()).collect();
            for list in ["tasks", "resultEnvelopes"] {
                let owned: HashMap<String, V> = snapshot
                    .get(list)
                    .items()
                    .into_iter()
                    .map(|record| (js_str(&record.get("taskId")).to_string(), record))
                    .collect();
                let kept: Vec<V> = state
                    .get(list)
                    .items()
                    .into_iter()
                    .map(|record| {
                        let id = js_str(&record.get("taskId")).to_string();
                        match owned.get(&id) {
                            Some(candidate) if !fresh.contains(&id) => candidate.clone(),
                            _ => record,
                        }
                    })
                    .collect();
                if !kept.is_empty() {
                    state.set(list, V::array(kept));
                }
            }
            // The objective checks the compaction keeps are the snapshot's own as well (persistence.js:215).
            let owned = snapshot.get("objectiveChecks").items();
            if !owned.is_empty() && state.get("objectiveChecks").items().len() == owned.len() {
                state.set("objectiveChecks", V::array(owned));
            }
            if compaction.get("overLimit").truthy() {
                return Err(s.error(
                    "ledger_capacity_exceeded",
                    format!(
                        "managed orchestration ledger cannot fit within {} bytes without removing protected work",
                        js_str(&s.max_persisted_bytes)
                    ),
                ));
            }
            // A fresh tombstone and its envelope share one `canonicalRefs` array (persistence.js:51-57: both spread
            // one `released` object); the policy's tree result is put back to that sharing.
            let tombstoned = compaction.get("tombstonedTaskIds").items();
            for id in &tombstoned {
                let state = compaction.get("state");
                let task = state.get("tasks").items().into_iter().find(|task| task.get("taskId").same(id));
                let envelope = state
                    .get("resultEnvelopes")
                    .items()
                    .into_iter()
                    .find(|envelope| envelope.get("taskId").same(id));
                if let (Some(task), Some(envelope)) = (task, envelope) {
                    envelope.set("canonicalRefs", task.get("canonicalRefs"));
                }
            }
            // scheduler.js:538: proofs are released to their shards only when the compaction names some.
            let moved = if s.proof_store && has_length(&compaction.get("proofTaskIds")) {
                s.release_native_job_proofs_locked(compaction.clone()).await?.items() // await scheduler.js:538
            } else {
                Vec::new()
            };
            let moved_ids: Vec<V> = moved.iter().map(|entry| entry.get("task").get("taskId")).collect();
            let is_moved = |id: &V| moved_ids.iter().any(|known| known.same(id));
            let state = if moved_ids.is_empty() {
                compaction.get("state")
            } else {
                let full = compaction.get("state");
                let tasks = full.get("tasks").items().into_iter().filter(|task| !is_moved(&task.get("taskId"))).collect();
                let envelopes = full
                    .get("resultEnvelopes")
                    .items()
                    .into_iter()
                    .filter(|envelope| !is_moved(&envelope.get("taskId")))
                    .collect();
                with(&full, vec![("tasks", V::array(tasks)), ("resultEnvelopes", V::array(envelopes))])
            };
            let started_at = s.now()?;
            let mut due_task: Option<V> = None;
            let committed = s.committed_read_state.borrow().get("tasks").items();
            for task in committed.iter().chain(state.get("tasks").items().iter()) {
                let timeout = task.get("timeoutAt");
                if !is_terminal(task) && matches!(timeout, V::Num(at) if at.is_finite()) {
                    let earlier = match &due_task {
                        None => true,
                        Some(due) => num(&timeout, "timeoutAt") < num(&due.get("timeoutAt"), "timeoutAt"),
                    };
                    if earlier {
                        due_task = Some(task.clone());
                    }
                }
            }
            // `ownerID: createRandomId('dvr_save_')` (scheduler.js:548, 133): the hidden draw at persistLocked.
            let drawn = host::ask(s.c, "draw", vec![("site", Value::string("persistLocked")), ("source", Value::string("hidden"))]);
            let V::Str(uuid) = drawn else { refuse("a hidden draw that is no string") };
            // identity (scheduler.js:548): the owner ID and the due (or first) task it writes for.
            let mut identity = vec![("ownerID", V::Str(JsStr::from(format!("dvr_save_{}", uuid.to_string().replace('-', "")))))];
            let named = due_task.clone().or_else(|| state.get("tasks").items().first().cloned());
            if let Some(task) = &named {
                identity.push(("taskId", task.get("taskId")));
                identity.push(("rootSessionId", task.get("rootSessionId")));
            }
            let task_count = state.get("tasks").items().len() as f64;
            let owner = Rc::new(Owner {
                timer: RefCell::new(V::Null),
                attention: Cell::new(false),
                started_at,
                phase: RefCell::new(V::str("queued")),
                progress_at: Cell::new(started_at),
                completed: RefCell::new(Vec::new()),
            });
            *s.persistence_owner.borrow_mut() = Some(owner.clone());
            let due = due_task.as_ref().map_or(f64::INFINITY, |task| num(&task.get("timeoutAt"), "timeoutAt"));
            // arm() and check() (scheduler.js:556-573): the stall check at the owner's progress bound or the due
            // task's deadline; past it, the owner needs attention (reported and warned, ownership kept).
            type Arm = Rc<dyn Fn() -> R<()>>;
            let arm_slot: Rc<RefCell<Option<Arm>>> = Rc::new(RefCell::new(None));
            let check = {
                let (s, owner, slot, identity) = (s.clone(), owner.clone(), arm_slot.clone(), identity.clone());
                Rc::new(move || -> R<()> {
                    let current = s.persistence_owner.borrow().clone();
                    if !current.is_some_and(|current| Rc::ptr_eq(&current, &owner)) || owner.attention.get() {
                        return Ok(());
                    }
                    let at = s.now()?;
                    let expired = due.is_finite() && at >= due;
                    if !expired && at - owner.progress_at.get() < s.persistence_stall_ms {
                        let arm = slot.borrow().clone().expect("arm is set");
                        return arm();
                    }
                    owner.attention.set(true);
                    let mut fields = vec![
                        ("state", V::str("needs_attention")),
                        ("code", V::str("managed_persistence_stalled")),
                        ("phase", owner.phase.borrow().clone()),
                        ("reason", V::str(if expired { "task_deadline" } else { "owner_progress_timeout" })),
                        ("at", V::Num(at)),
                        ("elapsedMs", V::Num(at - started_at)),
                        ("idleMs", V::Num(at - owner.progress_at.get())),
                        ("taskCount", V::Num(task_count)),
                    ];
                    fields.extend(identity.iter().cloned());
                    let record = V::object(fields);
                    s.report_persistence(record.clone());
                    let _ = s.warn("[ManagedOrchestration] Mandatory ledger write requires attention; ownership retained", record);
                    Ok(())
                })
            };
            let arm: Arm = {
                let (s, owner, check) = (s.clone(), owner.clone(), check.clone());
                Rc::new(move || -> R<()> {
                    s.cancel(owner.timer.borrow().clone())?;
                    let check = check.clone();
                    let callback = V::func("check", move |_| {
                        check()?;
                        Ok(V::Undef)
                    });
                    let bound = js_min(owner.progress_at.get() + s.persistence_stall_ms, due);
                    let delay = js_max(0.0, bound - s.now()?);
                    *owner.timer.borrow_mut() = s.set_timer(callback, delay)?;
                    Ok(())
                })
            };
            *arm_slot.borrow_mut() = Some(arm.clone());
            arm()?;
            // onProgress (scheduler.js:577-585): a phase the persistence reports started or completed.
            let progress = {
                let (s, owner, arm) = (s.clone(), owner.clone(), arm.clone());
                V::func("onProgress", move |args| {
                    let input = args.first().cloned().unwrap_or(V::Undef);
                    let current = s.persistence_owner.borrow().clone();
                    let phase = input.get_opt("phase");
                    let state = input.get_opt("state");
                    let known = matches!(&phase, V::Str(text) if PERSISTENCE_PHASES.contains(&text.to_string().as_str()));
                    if !current.is_some_and(|current| Rc::ptr_eq(&current, &owner)) || !known || !(state.is_str("started") || state.is_str("completed")) {
                        return Ok(V::Undef);
                    }
                    let name = js_str(&phase);
                    let seen = owner.completed.borrow().contains(&name);
                    if state.is_str("completed") && seen {
                        return Ok(V::Undef);
                    }
                    *owner.phase.borrow_mut() = phase;
                    if state.is_str("completed") {
                        owner.completed.borrow_mut().push(name);
                        owner.progress_at.set(s.now()?);
                        if !owner.attention.get() {
                            arm()?;
                        }
                    }
                    Ok(V::Undef)
                })
            };
            let on_progress = V::object(vec![("onProgress", progress)]);
            let save = s.member(&s.persistence, "save");
            let saved = match s.call_fn(&save, vec![state.clone(), on_progress]) {
                Ok(value) => wait(value).await, // await scheduler.js:577
                Err(error) => Err(error),
            };
            if saved.is_ok() {
                *s.committed_read_state.borrow_mut() = state.clone();
                s.uncommitted_read.set(false);
            }
            // finally, scheduler.js:597-602
            s.cancel(owner.timer.borrow().clone())?;
            let current = s.persistence_owner.borrow().clone();
            if current.is_some_and(|current| Rc::ptr_eq(&current, &owner)) {
                *s.persistence_owner.borrow_mut() = None;
            }
            if owner.attention.get() {
                // scheduler.js:600-601: the settled report of an owner that needed attention.
                let outcome = if saved.is_ok() { "committed" } else { "failed" };
                let at = s.now()?;
                let elapsed = s.now()? - started_at;
                let mut fields = vec![
                    ("state", V::str("settled")),
                    ("outcome", V::str(outcome)),
                    ("code", V::str("managed_persistence_stalled")),
                    ("phase", owner.phase.borrow().clone()),
                    ("at", V::Num(at)),
                    ("elapsedMs", V::Num(elapsed)),
                    ("taskCount", V::Num(task_count)),
                ];
                fields.extend(identity.iter().cloned());
                s.report_persistence(V::object(fields));
            }
            saved?;
            // scheduler.js:595-596 `lastSerializedBytes`: the compaction's bytes less the released proofs'.
            let released: f64 = moved
                .iter()
                .map(|entry| json_bytes(&entry.get("task")) + json_bytes(&entry.get("envelope")) + 2.0)
                .sum();
            s.last_serialized_bytes
                .set(js_max(0.0, num(&compaction.get("serializedBytes"), "serializedBytes") - released));
            // scheduler.js:603-616: a released proof leaves the ledger maps.
            s.settle_moved_proofs(&moved)?;
            // scheduler.js:619-625: a tombstone saved inline replaces its record and envelope in memory too.
            let tombstoned: Vec<V> = tombstoned.into_iter().filter(|id| !is_moved(id)).collect();
            if !tombstoned.is_empty() {
                for task in state.get("tasks").items() {
                    if tombstoned.iter().any(|id| id.same(&task.get("taskId"))) {
                        s.tasks.borrow_mut().set(task_id(&task), clone_task(&task));
                    }
                }
                for envelope in state.get("resultEnvelopes").items() {
                    if tombstoned.iter().any(|id| id.same(&envelope.get("taskId"))) {
                        s.result_envelopes.borrow_mut().set(task_id(&envelope), V::from_tree(&tree(&envelope)));
                    }
                }
            }
            // scheduler.js:626-641: compacted history leaves the maps.
            for removed in compaction.get("removedTaskIds").items() {
                let id = js_str(&removed);
                let task = s.tasks.borrow().get(&id);
                if let Some(task) = &task {
                    s.idempotency_index
                        .borrow_mut()
                        .remove(&index_key(&task.get("rootSessionId"), &task.get("idempotencyKey")));
                    s.queue_task_removal_publication(task)?;
                }
                s.tasks.borrow_mut().delete(&id);
                s.result_envelopes.borrow_mut().delete(&id);
                s.claims.borrow_mut().delete(&id);
                s.clear_task_timeout(&id)?;
                s.clear_reconciliation_retry(&id)?;
                s.clear_auto_resume_timer(&id)?;
                s.proofs.rehydrated.borrow_mut().delete(&id);
                s.compacted_task_count.set(s.compacted_task_count.get() + 1.0);
                s.mark_proof_shard_dirty(&id);
            }
            if !s.proofs.dirty.borrow().is_empty() {
                s.flush_proof_shards_locked().await?; // await scheduler.js:634
            }
            done(V::Undef)
        })
    }

    /// `commitNewTaskLocked(task)` (scheduler.js:637-648).
    fn commit_new_task_locked(self: &Rc<Self>, task: V) -> P {
        let s = self.clone();
        async_fn(async move {
            let id = task_id(&task);
            let key = index_key(&task.get("rootSessionId"), &task.get("idempotencyKey"));
            s.tasks.borrow_mut().set(id.clone(), task.clone());
            s.idempotency_index.borrow_mut().insert(key.clone(), id.clone());
            if let Err(error) = s.persist_locked().await {
                // await scheduler.js:641
                s.tasks.borrow_mut().delete(&id);
                s.idempotency_index.borrow_mut().remove(&key);
                return Err(error);
            }
            s.queue_task_publication(&task)?;
            done(V::Undef)
        })
    }

    /// `commitTaskUpdateLocked(previous, next, { publish })` (scheduler.js:650-660).
    fn commit_task_update_locked(self: &Rc<Self>, previous: V, next: V, publish: bool) -> P {
        let s = self.clone();
        async_fn(async move {
            let same = |key: &JsStr| {
                let key = key.to_string_lossy();
                previous.get(&key).same(&next.get(&key))
            };
            pol(transitions::assert_managed_task_transition(&tree(&previous), &tree(&next), &same))?;
            s.tasks.borrow_mut().set(task_id(&next), next.clone());
            if let Err(error) = s.persist_locked().await {
                // await scheduler.js:654
                s.tasks.borrow_mut().set(task_id(&previous), previous.clone());
                return Err(error);
            }
            if publish && s.tasks.borrow().has(&task_id(&next)) {
                s.queue_task_publication(&next)?;
            }
            done(V::Undef)
        })
    }

    // -------------------------------------------------------------- publication

    /// `queueTaskPublication(task)` (scheduler.js:429-445).
    fn queue_task_publication(self: &Rc<Self>, task: &V) -> R<()> {
        let envelope = self.result_envelopes.borrow().get(&task_id(task)).unwrap_or(V::Null);
        let event = V::from_tree(&pol(contract::to_managed_task_event(&tree(task), &tree(&envelope)))?);
        // projectTaskForEvent shares the task's canonicalRefs array (contract.js:410).
        event.get("properties").get("task").set("canonicalRefs", task.get("canonicalRefs"));
        // ... and structured-clones these (contract.js:375-376, :434), which keeps what they share shared.
        for key in ["requiredChecks", "taskPrerequisites"] {
            if !matches!(event.get("properties").get("task").get(key), V::Undef) {
                event.get("properties").get("task").set(key, structured(&task.get(key)));
            }
        }
        if !matches!(event.get("properties").get("resultEnvelope"), V::Undef) {
            event.get("properties").set("resultEnvelope", structured(&envelope));
        }
        if self.opt("onBarrierChange").is_function() {
            // scheduler.js:431-440: a change of the root's barrier state is reported (the last 512 roots kept);
            // a throw of the observer, or of the clock, is ignored.
            let root = task.get("rootSessionId");
            let (state, ids) = self.dispatch_barrier_locked(&root)?;
            let key = js_str(&root);
            let previous = self.published_barriers.borrow().get(&key);
            if previous != Some(state) {
                self.published_barriers.borrow_mut().set(key, state);
                if self.published_barriers.borrow().len() > 512 {
                    refuse("barrier states of more than 512 roots (the oldest dropped; no recorded case reaches it)");
                }
                if let Ok(at) = self.now() {
                    let report = V::object(vec![
                        ("rootSessionId", root),
                        ("state", V::str(state)),
                        ("at", V::Num(at)),
                        ("taskCount", V::Num(ids.len() as f64)),
                    ]);
                    let observer = self.opt("onBarrierChange");
                    let _ = self.call_fn(&observer, vec![report]);
                }
            }
        }
        let publish = |s: Rc<Sched>, event: V| move |_: V| -> R<Resolution<V, V>> { Ok(Resolution::Promise(s.publish_managed_event(event))) };
        let tail = self.publication_tail.borrow().clone();
        let next = tail.then(publish(self.clone(), event.clone()), publish(self.clone(), event));
        *self.publication_tail.borrow_mut() = next;
        Ok(())
    }

    /// `queueTaskRemovalPublication(task)` (scheduler.js:447-453).
    fn queue_task_removal_publication(self: &Rc<Self>, task: &V) -> R<()> {
        let event = V::from_tree(&pol(contract::to_managed_task_removal_event(&tree(task)))?);
        let publish = |s: Rc<Sched>, event: V| move |_: V| -> R<Resolution<V, V>> { Ok(Resolution::Promise(s.publish_managed_event(event))) };
        let tail = self.publication_tail.borrow().clone();
        let next = tail.then(publish(self.clone(), event.clone()), publish(self.clone(), event));
        *self.publication_tail.borrow_mut() = next;
        Ok(())
    }

    /// `publishManagedEvent(event)` (scheduler.js:417-427).
    fn publish_managed_event(self: Rc<Self>, event: V) -> P {
        async_fn(async move {
            let published = match &self.publish_event {
                Some(publish) => match self.call_fn(publish, vec![event.clone()]) {
                    Ok(value) => wait(value).await, // await scheduler.js:419
                    Err(error) => Err(error),
                },
                None => wait(V::Undef).await, // await scheduler.js:419 (the default publishEvent returns undefined)
            };
            if let Err(error) = published {
                // logger.warn?.('[ManagedOrchestration] Failed to publish task event', { taskId, error })
                let properties = event.get("properties");
                let task_id = properties.get("task").get_opt("taskId");
                let task_id = if task_id.is_nullish() { properties.get("taskId") } else { task_id };
                self.warn(
                    "[ManagedOrchestration] Failed to publish task event",
                    V::object(vec![("taskId", task_id), ("error", V::Str(error_message(&error)))]),
                )?;
            }
            done(V::Undef)
        })
    }

    // -------------------------------------------------------------- timers

    /// `clearTaskTimeout(taskId)` (scheduler.js:690).
    fn clear_task_timeout(&self, id: &JsStr) -> R<()> {
        let timer = self.timeout_timers.borrow_mut().remove(id);
        if let Some(timer) = timer {
            self.cancel(timer)?;
        }
        Ok(())
    }

    /// `clearStartingLease(taskId)` (scheduler.js:697).
    fn clear_starting_lease(&self, id: &JsStr) -> R<()> {
        let timer = self.starting_lease_timers.borrow_mut().remove(id);
        if let Some(timer) = timer {
            self.cancel(timer)?;
        }
        Ok(())
    }

    /// `handleStartingLease(taskId, leaseToken)` (scheduler.js:2111-2120).
    fn handle_starting_lease(self: &Rc<Self>, id: JsStr, lease: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.shut_down.get() {
                return done(V::Undef);
            }
            let task = s.tasks.borrow().get(&id);
            let Some(task) = task else { return done(V::Undef) };
            if !task.get("status").is_str("starting") || !task.get("leaseToken").same(&lease) {
                return done(V::Undef);
            }
            s.active_launches.borrow_mut().delete(&id);
            s.recover_task(clone_task(&task)).await?; // await scheduler.js:2119
            done(V::Undef)
        })
    }

    /// `scheduleReconciliationRetry(task)` (scheduler.js:1914-1937).
    fn schedule_reconciliation_retry(self: &Rc<Self>, task: &V) -> R<()> {
        let id = task_id(task);
        if self.shut_down.get() || !is_active(task) || self.reconciliation_retry_timers.borrow().contains_key(&id) {
            return Ok(());
        }
        let (s, fired, lease) = (self.clone(), id.clone(), task.get("leaseToken"));
        let callback = V::func("", move |_| {
            s.reconciliation_retry_timers.borrow_mut().remove(&fired);
            if s.shut_down.get() {
                return Ok(V::Undef);
            }
            let current = s.tasks.borrow().get(&fired);
            let Some(current) = current else { return Ok(V::Undef) };
            if !is_active(&current) || !current.get("leaseToken").same(&lease) {
                return Ok(V::Undef);
            }
            let retried = s.recover_task(clone_task(&current));
            let _ = retried.catch(|_| refuse("a failed reconciliation retry (logger.warn)"));
            Ok(V::Undef)
        });
        let timer = self.set_timer(callback, self.reconciliation_retry_ms)?;
        self.reconciliation_retry_timers.borrow_mut().insert(id, timer);
        Ok(())
    }

    /// `clearReconciliationRetry(taskId)` (scheduler.js:704).
    fn clear_reconciliation_retry(&self, id: &JsStr) -> R<()> {
        let timer = self.reconciliation_retry_timers.borrow_mut().remove(id);
        if let Some(timer) = timer {
            self.cancel(timer)?;
        }
        Ok(())
    }

    /// `nextResultSequenceLocked()` (scheduler.js:662).
    fn next_result_sequence_locked(&self) -> f64 {
        self.result_envelopes
            .borrow()
            .values()
            .iter()
            .fold(0.0, |sequence, envelope| js_max(sequence, num(&envelope.get("sequence"), "sequence")))
            + 1.0
    }

    // -------------------------------------------------------------- recovery

    /// `recoverTask(task)` (scheduler.js:1842-1912).
    fn recover_task(self: &Rc<Self>, task: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.removal_held(&task) {
                return done(V::Undef);
            }
            let id = task_id(&task);
            let lease = task.get("leaseToken");
            let reconcile = s.member(&s.executor, "reconcile");
            if !reconcile.is_function() {
                refuse("recovery without executor.reconcile (the caught TypeError)");
            }
            let reconciliation = match s.call_fn(&reconcile, vec![clone_task(&task)]) {
                Ok(value) => wait(value).await, // await scheduler.js:1846
                Err(error) => Err(error),
            };
            let reconciliation = match reconciliation {
                Ok(value) => value,
                Err(error) => {
                    let reason = pol(devryan_scheduler_policy::retry::format_managed_task_failure_reason(&error_view(&error)))?;
                    V::object(vec![("state", V::str("unavailable")), ("failureReason", V::Str(reason))])
                }
            };
            let state = reconciliation.get_opt("state");
            if state.is_str("terminal") {
                let result = reconciliation.get("result");
                let result = if result.is_nullish() {
                    V::object(vec![("status", V::str("interrupted"))])
                } else {
                    result
                };
                if task.get("status").is_str("starting") && result.get_opt("status").is_str("completed") {
                    s.mark_accepted(id.clone(), lease.clone()).await?; // await scheduler.js:1857
                }
                s.finish_task(id, lease, result, "interrupted").await?; // await scheduler.js:1859
                return done(V::Undef);
            }
            if state.is_str("relaunch") {
                let current = s.tasks.borrow().get(&id);
                if let Some(current) = current
                    && !is_terminal(&current)
                {
                    s.launch_task(&clone_task(&current))?;
                }
                return done(V::Undef);
            }
            if state.is_str("live") {
                if task.get("status").is_str("starting") {
                    s.mark_accepted(id.clone(), lease.clone()).await?; // await scheduler.js:1873
                }
                let current = s.tasks.borrow().get(&id);
                if let Some(current) = current
                    && !is_terminal(&current)
                {
                    s.observe_recovered_task(&clone_task(&current))?;
                }
                return done(V::Undef);
            }
            if state.is_str("transient") {
                let current = s.tasks.borrow().get(&id);
                if let Some(current) = current
                    && !is_terminal(&current)
                    && current.get("leaseToken").same(&lease)
                {
                    s.schedule_reconciliation_retry(&current)?;
                }
                return done(V::Undef);
            }
            let recovery = reconciliation.get_opt("recovery");
            let recovery = if recovery.is_nullish() { s.read_recovery(&task).await? } else { recovery }; // await scheduler.js:1894
            let preview = recovery.get_opt("recoverablePreview");
            let preview = if matches!(preview, V::Str(_)) { preview } else { V::str("") };
            let refs = recovery.get_opt("canonicalRefs");
            let refs = if refs.is_array() { refs.array_map_spread() } else { V::array(Vec::new()) };
            let partial = match recovery.get_opt("partial") {
                V::Bool(partial) => partial,
                _ => preview.truthy() || !refs.items().is_empty(),
            };
            let reason = reconciliation.get_opt("failureReason");
            let reason = if reason.truthy() {
                reason
            } else {
                V::str("Child session ownership could not be recovered after restart")
            };
            let result = V::object(vec![
                ("status", V::str("interrupted")),
                ("failureReason", reason),
                ("partial", V::Bool(partial)),
                ("recoverablePreview", preview),
                ("canonicalRefs", refs),
                ("resumable", V::Bool(recovery.get_opt("resumable").truthy())),
            ]);
            s.finish_task(id, lease, result, "interrupted").await?; // await scheduler.js:1901
            done(V::Undef)
        })
    }

    /// `readRecovery(task)` (scheduler.js:1825-1835): `await executor.readRecoverableResult(cloneTask(task)) ?? {}`.
    fn read_recovery(self: &Rc<Self>, task: &V) -> P {
        self.read_recovery_with(task, V::Undef)
    }

    /// `readRecovery(task, fallback)`: a failed read warns and answers `fallback ?? {}`.
    fn read_recovery_with(self: &Rc<Self>, task: &V, fallback: V) -> P {
        let s = self.clone();
        let task = task.clone();
        async_fn(async move {
            let read = s.member(&s.executor, "readRecoverableResult");
            if !read.is_function() {
                refuse("recovery without executor.readRecoverableResult (the logged failure)");
            }
            let value = match s.call_fn(&read, vec![clone_task(&task)]) {
                Ok(value) => wait(value).await, // await scheduler.js:1827
                Err(error) => Err(error),
            };
            match value {
                Ok(value) if value.is_nullish() => done(V::object(Vec::new())),
                Ok(value) => done(value),
                Err(error) => {
                    s.warn(
                        "[ManagedOrchestration] Failed to read recoverable task result",
                        V::object(vec![("taskId", task.get("taskId")), ("error", V::Str(error_message(&error)))]),
                    )?;
                    done(if fallback.is_nullish() { V::object(Vec::new()) } else { fallback })
                }
            }
        })
    }

    /// `observeRecoveredTask(task)` (scheduler.js:1799-1823).
    fn observe_recovered_task(self: &Rc<Self>, task: &V) -> R<()> {
        // scheduler.js:1800: while dispatch is paused, kept for the fence's end.
        if self.defer_dispatch(task, "observe") {
            return Ok(());
        }
        let id = task_id(task);
        if self.active_launches.borrow().has(&id) || self.removal_held(task) {
            return Ok(());
        }
        let lease = task.get("leaseToken");
        let control = self.create_task_control(id.clone(), lease.clone());
        let (s, task, observed) = (self.clone(), task.clone(), id.clone());
        // scheduler.js:1804 `(async () => { … })()`
        let observation = async_fn(async move {
            let attempt: R<()> = async {
                let observe = s.member(&s.executor, "observe");
                if !observe.is_function() {
                    return Err(V::error("Error", "executor.observe is required to recover a live child session", Props::new()));
                }
                let result = wait(s.call_fn(&observe, vec![clone_task(&task), control])?).await?; // await scheduler.js:1809
                s.finish_task(observed.clone(), lease.clone(), result, "interrupted").await?; // await scheduler.js:1810
                Ok(())
            }
            .await;
            if let Err(error) = attempt {
                let reason = pol(devryan_scheduler_policy::retry::format_managed_task_failure_reason(&error_view(&error)))?;
                let failed = V::object(vec![("status", V::str("interrupted")), ("failureReason", V::Str(reason))]);
                s.finish_task(observed.clone(), lease.clone(), failed, "interrupted").await?; // await scheduler.js:1812
            }
            done(V::Undef)
        });
        self.active_launches.borrow_mut().set(id.clone(), observation.clone());
        let remove = |s: Rc<Sched>, id: JsStr| {
            move |_: V| -> R<Resolution<V, V>> {
                s.active_launches.borrow_mut().delete(&id);
                done(V::Undef)
            }
        };
        // scheduler.js:1818 `void observation.then(…, …)`
        let _ = observation.then(remove(self.clone(), id.clone()), remove(self.clone(), id));
        Ok(())
    }

    /// `scheduleTaskDeadline(task)` (scheduler.js:2138).
    fn schedule_task_deadline(self: &Rc<Self>, task: &V) -> R<()> {
        let id = task_id(task);
        self.clear_task_timeout(&id)?;
        if self.shut_down.get() || matches!(task.get("timeoutAt"), V::Null) || is_terminal(task) {
            return Ok(());
        }
        let delay = js_max(0.0, num(&task.get("timeoutAt"), "timeoutAt") - self.now()?);
        // scheduler.js:2142-2150: the deadline fires `handleTaskTimeout`; a failure is a warning.
        let (s, fired, due) = (self.clone(), id.clone(), task.get("timeoutAt"));
        let callback = V::func("", move |_| {
            s.timeout_timers.borrow_mut().remove(&fired);
            let (w, key) = (s.clone(), fired.clone());
            let _ = s.handle_task_timeout(fired.clone(), due.clone()).catch(move |error| {
                w.warn(
                    "[ManagedOrchestration] Failed to settle task timeout",
                    V::object(vec![("taskId", V::Str(key.clone())), ("error", V::Str(error_message(&error)))]),
                )?;
                done(V::Undef)
            });
            Ok(V::Undef)
        });
        let timer = self.set_timer(callback, delay)?;
        self.timeout_timers.borrow_mut().insert(id, timer);
        Ok(())
    }

    /// `scheduleStartingLease(task)` (scheduler.js:2122).
    fn schedule_starting_lease(self: &Rc<Self>, task: &V) -> R<()> {
        let id = task_id(task);
        self.clear_starting_lease(&id)?;
        if !task.get("status").is_str("starting") || !task.get("leaseToken").truthy() || self.shut_down.get() {
            return Ok(());
        }
        let started = task.get("startedAt");
        let base = if started.is_nullish() { self.now()? } else { num(&started, "startedAt") };
        let due_at = base + self.starting_lease_timeout_ms;
        let delay = js_max(0.0, due_at - self.now()?);
        let (s, fired, lease) = (self.clone(), id.clone(), task.get("leaseToken"));
        // scheduler.js:2126-2133: the lease runs out, and reconciliation becomes the observer.
        let callback = V::func("", move |_| {
            s.starting_lease_timers.borrow_mut().remove(&fired);
            let handled = s.handle_starting_lease(fired.clone(), lease.clone());
            let _ = handled.catch(|_| refuse("a failed starting-lease reconciliation (logger.warn)"));
            Ok(V::Undef)
        });
        let timer = self.set_timer(callback, delay)?;
        self.starting_lease_timers.borrow_mut().insert(id, timer);
        Ok(())
    }

    /// `scheduleOperatorStopExpiry(task)` (scheduler.js:2158).
    fn schedule_operator_stop_expiry(self: &Rc<Self>, task: &V) -> R<()> {
        let id = task_id(task);
        let timer = self.operator_stop_timers.borrow_mut().remove(&id);
        if let Some(timer) = timer {
            self.cancel(timer)?;
        }
        if self.shut_down.get() || !contract::has_pending_operator_stop(&tree(task)) {
            return Ok(());
        }
        // scheduler.js:2161-2177: the stop is made uncertain, then the task interrupted, when it expires.
        let request = task.get("operatorStop").get("requestId");
        let (s, fired) = (self.clone(), id.clone());
        let callback = V::func("", move |_| {
            s.operator_stop_timers.borrow_mut().delete(&fired);
            s.expire_operator_stop(fired.clone(), request.clone())?;
            Ok(V::Undef)
        });
        let requested = num(&task.get("operatorStop").get("requestedAt"), "requestedAt");
        let delay = js_max(0.0, requested + self.abort_timeout_ms - self.now()?);
        let timer = self.set_timer(callback, delay)?;
        self.operator_stop_timers.borrow_mut().set(id, timer);
        Ok(())
    }

    /// The expiry of a pending stop (scheduler.js:2163-2175): `void runExclusive(…).then(async (current) => …)
    /// .catch(() => logger.warn?.(…))`. The stop is made uncertain, then the task interrupted.
    fn expire_operator_stop(self: &Rc<Self>, id: JsStr, request: V) -> R<()> {
        let (inner, key, wanted) = (self.clone(), id.clone(), request.clone());
        let operation: Op = Box::new(move || {
            Ok(async_fn(async move {
                let s = inner;
                let current = s.tasks.borrow().get(&key);
                let Some(current) = current else { return done(V::Null) };
                if !contract::has_pending_operator_stop(&tree(&current)) || !current.get("operatorStop").get("requestId").same(&wanted) {
                    return done(V::Null);
                }
                let stop = with(&current.get("operatorStop"), vec![("state", V::str("uncertain"))]);
                let next = with(&current, vec![("operatorStop", stop)]);
                s.commit_task_update_locked(current, next.clone(), true).await?; // await scheduler.js:2168
                done(clone_task(&next))
            }))
        });
        let exclusive = self.run_exclusive(operation)?;
        let s = self.clone();
        let settled = exclusive.then_ok(move |current: V| {
            Ok(Resolution::Promise(async_fn(async move {
                if current.is_nullish() || is_terminal(&current) {
                    return done(V::Undef);
                }
                let result = V::object(vec![
                    ("status", V::str("interrupted")),
                    ("failureReason", V::str(MANAGED_OPERATOR_STOP_UNCERTAIN_REASON)),
                    ("partial", current.get("partial")),
                    ("recoverablePreview", current.get("recoverablePreview")),
                    ("canonicalRefs", current.get("canonicalRefs")),
                    ("resumable", V::Bool(current.get("childSessionId").truthy())),
                ]);
                s.finish_task_for_stop(task_id(&current), current.get("leaseToken"), result, "interrupted", request)
                    .await?; // await scheduler.js:2171
                done(V::Undef)
            })))
        });
        let warned = self.clone();
        let _ = settled.catch(move |_| {
            // `() => logger.warn?.('…')`: one argument.
            let warn = warned.member(&warned.logger, "warn");
            let value = if warn.is_nullish() {
                V::Undef
            } else {
                warned.call_fn(&warn, vec![V::str("[ManagedOrchestration] Pending stop outcome could not be resolved")])?
            };
            Ok(Resolution::Value(value))
        });
        Ok(())
    }

    /// `clearAdmissionRetry()` (scheduler.js:1939).
    fn clear_admission_retry(&self) -> R<()> {
        let timer = self.admission_retry_timer.borrow_mut().take();
        if let Some(timer) = timer {
            self.admission_retry_due_at.set(None);
            self.cancel(timer)?;
        }
        Ok(())
    }

    /// `scheduleAdmissionRetry(delayMs)` (scheduler.js:1948-1966): one timer serves the whole queue.
    fn schedule_admission_retry(self: &Rc<Self>, delay: f64) -> R<()> {
        if self.shut_down.get() {
            return Ok(());
        }
        let due = self.now()? + delay;
        if self.admission_retry_timer.borrow().is_some()
            && let Some(at) = self.admission_retry_due_at.get()
            && at <= due
        {
            return Ok(());
        }
        self.clear_admission_retry()?;
        self.admission_retry_due_at.set(Some(due));
        let s = self.clone();
        // scheduler.js:1956-1964: the timer clears itself and pumps; a failed pump is a warning.
        let callback = V::func("", move |_| {
            *s.admission_retry_timer.borrow_mut() = None;
            s.admission_retry_due_at.set(None);
            if s.shut_down.get() {
                return Ok(V::Undef);
            }
            let _ = s
                .clone()
                .pump()
                .catch(|_| refuse("a failed admission retry pump (logger.warn; no recorded case reaches it)"));
            Ok(V::Undef)
        });
        let timer = self.set_timer(callback, delay)?;
        *self.admission_retry_timer.borrow_mut() = Some(timer);
        Ok(())
    }

    /// `report(record)` of persistLocked (scheduler.js:553-555): `options.onPersistenceObservation?.(record)`, its
    /// answer's rejection and its throw ignored.
    fn report_persistence(&self, record: V) {
        let observe = self.opt("onPersistenceObservation");
        if observe.is_nullish() {
            let _ = jobs::value::<V, V>(V::Undef).catch(|_| done(V::Undef));
            return;
        }
        if let Ok(answer) = self.call_fn(&observe, vec![record]) {
            let answer = match answer {
                V::Promise(promise) => promise,
                other => jobs::value(other),
            };
            let _ = answer.catch(|_| done(V::Undef));
        }
    }

    /// `logger.error?.(message, details)`.
    fn log_error(&self, message: &str, details: V) -> R<()> {
        let error = self.member(&self.logger, "error");
        if error.is_nullish() {
            return Ok(());
        }
        self.call_fn(&error, vec![V::str(message), details])?;
        Ok(())
    }

    /// `logger.warn?.(message, details)`.
    fn warn(&self, message: &str, details: V) -> R<()> {
        let warn = self.member(&self.logger, "warn");
        if warn.is_nullish() {
            return Ok(());
        }
        self.call_fn(&warn, vec![V::str(message), details])?;
        Ok(())
    }

    // -------------------------------------------------------------- initialize

    /// The member `initialize(options)`: `{ loadOnly = false } = {}`.
    fn initialize_member(self: &Rc<Self>, options: V) -> R<V> {
        let load_only = if options.is_nullish() {
            if matches!(options, V::Null) {
                refuse("initialize(null) (a TypeError at destructuring)");
            }
            false
        } else {
            let value = self.member(&options, "loadOnly");
            if value.is_nullish() { false } else { value.truthy() }
        };
        Ok(V::Promise(self.initialize_with(load_only)?))
    }

    /// `initialize()` (scheduler.js:2310-2391), with loadOnly false.
    fn initialize(self: &Rc<Self>) -> R<P> {
        self.initialize_with(false)
    }

    /// `initialize({ loadOnly })` (scheduler.js:2310-2391): refused (rejected) while dispatch is paused
    /// unless it only loads.
    fn initialize_with(self: &Rc<Self>, load_only: bool) -> R<P> {
        if !load_only && self.dispatch_closed() {
            refuse("the managed_runtime_restarting rejection of initialize (no recorded case reaches it)");
        }
        if self.shut_down.get() {
            return Ok(Promise::reject(
                self.error("scheduler_shut_down", "managed orchestration scheduler is shut down".into()),
            ));
        }
        if self.initialized.get() && (load_only || self.activated.get()) {
            return Ok(jobs::value(V::Undef));
        }
        if let Some(pending) = self.initialize_promise.borrow().clone() {
            // scheduler.js:2320 `initializePromise.then(() => !loadOnly && !activated ? initialize() : undefined)`
            let s = self.clone();
            return Ok(pending.then_ok(move |_| {
                if !load_only && !s.activated.get() {
                    return Ok(Resolution::Promise(s.initialize()?));
                }
                done(V::Undef)
            }));
        }
        let s = self.clone();
        let first = self.run_exclusive(Box::new(move || Ok(s.initialize_load())))?;
        let s = self.clone();
        // scheduler.js:2336 `.then(async () => { … })`
        let second = first.then_ok(move |_| Ok(Resolution::Promise(s.initialize_activate(load_only))));
        let s = self.clone();
        // scheduler.js:2387 `.finally(() => { initializePromise = null; })`
        let promise = finally_by_engine(&second, move || {
            *s.initialize_promise.borrow_mut() = None;
        });
        *self.initialize_promise.borrow_mut() = Some(promise.clone());
        Ok(promise)
    }

    /// The first exclusive operation of initialize (scheduler.js:2321-2336).
    fn initialize_load(self: &Rc<Self>) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.initialized.get() {
                return done(V::Undef);
            }
            let load = s.member(&s.persistence, "load");
            let loaded = wait(s.call_fn(&load, Vec::new())?).await?; // await scheduler.js:2323
            if !loaded.is_nullish() {
                // decodeLedgerSnapshot(loaded, { requireResultEnvelopes: false, createError: createLedgerDecodeError })
                let create_error = |code: &str, detail: &Value| ledger_decode_error(code, detail);
                let options = devryan_scheduler_policy::codec::DecodeOptions {
                    require_result_envelopes: false,
                    create_error: &create_error,
                };
                let ledger = V::from_tree(&pol(devryan_scheduler_policy::codec::decode_ledger_snapshot(&tree(&loaded), &options))?);
                // scheduler.js:2326: the saved objective checks, each structured-cloned (the tree copy is that clone).
                for record in ledger.get("objectiveChecks").items() {
                    s.objective_checks.borrow_mut().set(objectives::objective_key(&record)?, record);
                }
                // decodeLedgerSnapshot spreads each loaded task (codec.js:56-65, `{ ...value }`), so its nested objects
                // are the loaded ones; cloneTask then copies only its own fields. The policy's tree result is put
                // back to that sharing.
                let loaded_tasks = loaded.get("tasks").items();
                for (index, task) in ledger.get("tasks").items().iter().enumerate() {
                    let Some(source) = loaded_tasks.get(index) else { continue };
                    for (key, value) in task.entries() {
                        let key = key.to_string();
                        if matches!(value, V::Obj(_)) && matches!(source.get(&key), V::Obj(_)) {
                            task.set(&key, source.get(&key));
                        }
                    }
                }
                for task in ledger.get("tasks").items() {
                    let id = task_id(&task);
                    s.tasks.borrow_mut().set(id.clone(), clone_task(&task));
                    s.idempotency_index
                        .borrow_mut()
                        .insert(index_key(&task.get("rootSessionId"), &task.get("idempotencyKey")), id);
                }
                for envelope in ledger.get("resultEnvelopes").items() {
                    s.result_envelopes.borrow_mut().set(task_id(&envelope), V::from_tree(&tree(&envelope)));
                }
            }
            if s.proof_store {
                s.load_native_job_proofs_locked().await?; // await scheduler.js:2333
            }
            let tasks = s.tasks.borrow().values();
            let envelopes = s.result_envelopes.borrow().values();
            let mut read_state = vec![("version", V::Num(1.0))];
            let objectives = s.objective_checks.borrow().values();
            if !objectives.is_empty() {
                read_state.push(("objectiveChecks", V::array(objectives)));
            }
            read_state.extend([("tasks", V::array(tasks)), ("resultEnvelopes", V::array(envelopes))]);
            *s.committed_read_state.borrow_mut() = V::object(read_state);
            s.initialized.set(true);
            done(V::Undef)
        })
    }

    /// The activation after the load (scheduler.js:2336-2386).
    fn initialize_activate(self: &Rc<Self>, load_only: bool) -> P {
        let s = self.clone();
        async_fn(async move {
            let missing: Vec<V> = s
                .tasks
                .borrow()
                .values()
                .into_iter()
                .filter(|task| is_terminal(task) && !s.result_envelopes.borrow().has(&task_id(task)))
                .collect();
            let inner = s.clone();
            // scheduler.js:2339 `await runExclusive(async () => { …; await persistLocked(); })`
            let persisted = s.run_exclusive(Box::new(move || {
                let inner = inner.clone();
                Ok(async_fn(async move {
                    for task in &missing {
                        let sequence = inner.next_result_sequence_locked();
                        let finished = task.get("finishedAt");
                        let created = if finished.is_nullish() { task.get("createdAt") } else { finished };
                        let options = V::object(vec![("sequence", V::Num(sequence)), ("createdAt", created), ("resumable", V::Bool(false))]);
                        let envelope = V::from_tree(&pol(devryan_scheduler_policy::envelope::create_managed_task_result_envelope(
                            &tree(task),
                            &tree(&options),
                        ))?);
                        inner.result_envelopes.borrow_mut().set(task_id(task), envelope);
                    }
                    inner.persist_locked().await?; // await scheduler.js:2349
                    done(V::Undef)
                }))
            }))?;
            persisted.await?; // await scheduler.js:2339
            if load_only {
                return done(V::Undef);
            }
            for task in s.tasks.borrow().values() {
                s.schedule_operator_stop_expiry(&task)?;
            }
            s.recovering.set(true);
            let mut active: Vec<V> = s.tasks.borrow().values().into_iter().filter(is_active).collect();
            sort_queue(&mut active)?;
            let mut recovered: R<()> = Ok(());
            for task in active {
                if let Err(error) = s.recover_task(clone_task(&task)).await {
                    // await scheduler.js:2359
                    recovered = Err(error);
                    break;
                }
            }
            // finally, scheduler.js:2360-2362
            s.recovering.set(false);
            recovered?;
            // `if (autoResumeAttempt) { … }` (scheduler.js:2363-2372), its awaits inline as the JavaScript's are (O0h:
            // awaiting a helper's promise there, with or without the option, took one job the JavaScript does not).
            if s.resume_options.is_some() {
                for root in s.auto_resume_roots() {
                    s.resolve_auto_resume_owner_key(root).await?; // await scheduler.js:2368
                }
                let inner = s.clone();
                let operation: Op = Box::new(move || {
                    let inner = inner.clone();
                    Ok(async_fn(async move {
                        inner.rearm_auto_resume_locked().await?; // await scheduler.js:2370
                        done(V::Undef)
                    }))
                });
                s.run_exclusive(operation)?.await?; // await scheduler.js:2369
            }
            for task in s.tasks.borrow().values() {
                s.schedule_task_deadline(&task)?;
                s.schedule_starting_lease(&task)?;
                if is_terminal(&task)
                    && task
                        .get("nativeJobSegments")
                        .items()
                        .iter()
                        .any(|segment| segment.get("completion").is_str("pending"))
                {
                    let _ = s.complete_native_jobs(task_id(&task));
                }
            }
            // scheduler.js:2381-2383: released proofs with a pending completion.
            for task in s.native_job_proof_tasks() {
                if task
                    .get("nativeJobSegments")
                    .items()
                    .iter()
                    .any(|segment| segment.get("completion").is_str("pending"))
                {
                    let _ = s.complete_native_jobs(task_id(&task));
                }
            }
            // scheduler.js:2383: an unfinished run cleanup is re-armed at once.
            let envelopes = s.result_envelopes.borrow().values();
            for envelope in envelopes {
                let cleanup = envelope.get("runCleanup");
                if cleanup.truthy() && !cleanup.get("state").is_str("done") {
                    s.schedule_run_cleanup(task_id(&envelope), 0.0)?;
                }
            }
            s.activated.set(true);
            s.clone().pump().await?; // await scheduler.js:2386
            done(V::Undef)
        })
    }

    /// `ensureInitialized()` (scheduler.js:2393-2409), allowPaused false.
    /// `ensureInitialized({ allowPaused: true })` (scheduler.js:2393-2409): no dispatch check, and a load only
    /// while dispatch is paused.
    fn ensure_initialized_paused(self: &Rc<Self>) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.shut_down.get() {
                return Err(s.error("scheduler_shut_down", "managed orchestration scheduler is shut down".into()));
            }
            if !s.activated.get() {
                let load_only = s.dispatch_closed();
                s.initialize_with(load_only)?.await?; // await scheduler.js:2401
            }
            if s.shut_down.get() {
                return Err(s.error("scheduler_shut_down", "managed orchestration scheduler is shut down".into()));
            }
            done(V::Undef)
        })
    }

    /// The member `recordOperatorStop({ sessionId, directory, requestedAt, requestId = createRandomId('stop_') })`
    /// (scheduler.js:4147-4158).
    fn record_operator_stop(self: &Rc<Self>, input: V) -> R<P> {
        if !matches!(input, V::Obj(_)) {
            refuse("recordOperatorStop without a plain object (a TypeError at destructuring)");
        }
        let (session, directory, requested) = (input.get("sessionId"), input.get("directory"), input.get("requestedAt"));
        let request = match input.get("requestId") {
            V::Undef => {
                // createRandomId('stop_') (scheduler.js:133-137): the draw at its site, its hyphens removed.
                let drawn = host::ask(
                    self.c,
                    "draw",
                    vec![("site", Value::string("recordOperatorStop")), ("source", Value::string("hidden"))],
                );
                let V::Str(uuid) = drawn else { refuse("a hidden draw that is no string") };
                V::Str(JsStr::from(format!("stop_{}", uuid.to_string().replace('-', ""))))
            }
            other => other,
        };
        let s = self.clone();
        Ok(async_fn(async move {
            s.ensure_initialized_paused().await?; // await scheduler.js:4148
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let found = inner.tasks.borrow().values().into_iter().find(|entry| {
                        entry.get("childSessionId").same(&session) && (!directory.truthy() || entry.get("directory").same(&directory)) && is_active(entry)
                    });
                    let Some(task) = found else { return done(V::Null) };
                    let answer = |task: &V| {
                        V::object(vec![
                            ("sessionId", session.clone()),
                            ("requestedAt", requested.clone()),
                            ("requestId", request.clone()),
                            ("taskId", task.get("taskId")),
                            ("leaseToken", task.get("leaseToken")),
                        ])
                    };
                    // `task.operatorStop?.requestedAt > requestedAt` (scheduler.js:4152): a stop stamped earlier than the
                    // one it finds is answered without a write; a later one replaces it (its expiry re-armed below).
                    let earlier = task.get("operatorStop").get_opt("requestedAt");
                    let later = match (&earlier, &requested) {
                        (V::Undef, _) => false,
                        (V::Num(a), V::Num(b)) => a > b,
                        (V::Str(a), V::Str(b)) => a.units() > b.units(),
                        _ => refuse("a stop's requestedAt compared across types (the server stamps numbers)"),
                    };
                    if later {
                        return done(answer(&task));
                    }
                    let stop = V::object(vec![
                        ("requestedAt", requested.clone()),
                        ("requestId", request.clone()),
                        ("leaseToken", task.get("leaseToken")),
                        ("state", V::str("pending")),
                    ]);
                    inner
                        .commit_task_update_locked(task.clone(), with(&task, vec![("operatorStop", stop.clone())]), true)
                        .await?; // await scheduler.js:4155
                    inner.schedule_operator_stop_expiry(&with(&task, vec![("operatorStop", stop)]))?;
                    done(answer(&task))
                }))
            });
            Ok(Resolution::Promise(s.run_exclusive(operation)?))
        }))
    }

    fn ensure_initialized(self: &Rc<Self>) -> P {
        let s = self.clone();
        async_fn(async move {
            s.assert_dispatch_open()?;
            if s.shut_down.get() {
                return Err(s.error("scheduler_shut_down", "managed orchestration scheduler is shut down".into()));
            }
            if !s.activated.get() {
                s.initialize()?.await?; // await scheduler.js:2401
            }
            s.assert_dispatch_open()?;
            if s.shut_down.get() {
                return Err(s.error("scheduler_shut_down", "managed orchestration scheduler is shut down".into()));
            }
            done(V::Undef)
        })
    }

    // -------------------------------------------------------------- submit

    /// `submit(input, { signal, authorize } = {})` (scheduler.js:2548-2557).
    fn submit(self: &Rc<Self>, input: V, options: V) -> R<V> {
        let (signal, authorize) = if options.is_nullish() {
            if matches!(options, V::Null) {
                refuse("submit with null options (a TypeError at destructuring)");
            }
            (V::Undef, V::Undef)
        } else {
            (self.member(&options, "signal"), self.member(&options, "authorize"))
        };
        let s = self.clone();
        Ok(V::Promise(async_fn(async move {
            waits::throw_if_aborted(&signal)?; // scheduler.js:2549
            s.ensure_initialized().await?; // await scheduler.js:2550
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                let inner = inner.clone();
                Ok(async_fn(async move {
                    let next = inner.prepare_submission_locked(input, None, authorize, signal).await?; // await scheduler.js:2552
                    if !inner.tasks.borrow().has(&task_id(&next)) {
                        inner.commit_new_task_locked(next.clone()).await?; // await scheduler.js:2553
                    }
                    done(clone_task(&next))
                }))
            });
            let task = s.run_exclusive(operation)?.await?; // await scheduler.js:2551
            let launched = s.launch_committed_task(task).await?; // await scheduler.js:2556
            done(launched)
        })))
    }

    /// `prepareSubmissionLocked(input, { signal, authorize })` (scheduler.js:2416-2535); `signal` is a host's submission's
    /// (nullish for a follow-up), and `authorize` is the host's submission's own hook (`submit`'s second argument; the
    /// server passes one with every dispatch) and the acknowledgement's own hook for a follow-up
    /// (`actionOptions.authorize`), each called before and after the record is made. `automatic` is `input[AUTO_RESUME_SUBMISSION]` (`{ taskId, generation }`), which only the scheduler's own
    /// follow-ups carry; those follow-ups (`internal`) may also carry what a host submission is refused for.
    fn prepare_submission_locked(self: &Rc<Self>, input: V, internal: Option<V>, authorize: V, signal: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.assert_dispatch_open()?; // scheduler.js:2417
            waits::throw_if_aborted(&signal)?; // scheduler.js:2418
            if !matches!(input, V::Obj(_)) {
                refuse("a submission whose input is not a plain object");
            }
            let authorized = s.call_optional(&authorize)?;
            wait(authorized).await?; // await scheduler.js:2419 (`authorize?.()`)
            s.assert_dispatch_open()?; // scheduler.js:2420
            s.assert_not_removing(&input)?; // scheduler.js:2421
            let index = index_key(&input.get("rootSessionId"), &input.get("idempotencyKey"));
            let existing = s.idempotency_index.borrow().get(&index).cloned();
            if let Some(existing) = existing {
                let task = s.find_task(&existing).unwrap_or(V::Undef);
                return done(clone_task(&task));
            }
            // scheduler.js:2427-2434
            if let Some(automatic) = internal
                .as_ref()
                .map(|internal| internal.get("automatic"))
                .filter(|automatic| automatic.truthy())
            {
                let source = s.result_envelopes.borrow().get(&js_str(&automatic.get("taskId")));
                let fresh = source.is_some_and(|source| {
                    matches!(source.get("action"), V::Null)
                        && devryan_scheduler_policy::auto_resume::is_auto_resume_active(&tree(&source))
                        && source.get("autoResume").get("cancelGeneration").same(&automatic.get("generation"))
                        && source.get("autoResume").get("state").is_str("attempting")
                });
                if !fresh {
                    refuse("the auto_resume_stale error (no recorded case reaches it)");
                }
            }
            if !matches!(input.get("allowDuplicate"), V::Bool(true))
                && !input.get("deadlineClass").is_str("council")
                && !input.get("parentTaskId").truthy()
                && let Some(fingerprint) = dispatch_fingerprint(&input)
            {
                let at = s.now()?;
                for candidate in s.tasks.borrow().values() {
                    if !candidate.get("rootSessionId").same(&input.get("rootSessionId")) || !is_active(&candidate) {
                        continue;
                    }
                    if at - num(&candidate.get("createdAt"), "createdAt") > primitives::DUPLICATE_DISPATCH_WINDOW_MS {
                        continue;
                    }
                    if dispatch_fingerprint(&candidate).as_ref() != Some(&fingerprint) {
                        continue;
                    }
                    return done(clone_task(&candidate));
                }
            }
            // assertManagedReadOnlyAgentSupport(input) (scheduler.js:212-218, provider-capabilities.js:26-29)
            if input.get("readOnly").truthy() {
                // `String(agent ?? '').trim().toLowerCase()` compared with '' and 'designer': a trimmed name with a unit
                // outside ASCII is neither, since no lowercase mapping gives ASCII but U+212A's `k` and U+0130's `i`
                // with U+0307 (lowercase_classes), and 'designer' has no `k` and no U+0307.
                let agent = match input.get("agent") {
                    V::Str(text) => {
                        let trimmed = js_trim(&text);
                        if trimmed.iter().any(|unit| *unit > 0x7f) {
                            String::from("(not ascii)")
                        } else {
                            String::from_utf16_lossy(trimmed).to_ascii_lowercase()
                        }
                    }
                    _ => String::new(),
                };
                if agent.is_empty() || agent == "designer" {
                    return Err(s.error(
                        "MANAGED_READ_ONLY_AGENT_UNSUPPORTED",
                        "Designer is implementation-only and cannot be dispatched from Plan Mode. Orchestrator owns design planning and may use Explorer for read-only discovery.".into(),
                    ));
                }
            }
            // scheduler.js:2462-2470: a grouped submission is refused while its root's handoff holds the lock.
            if !input.get("dispatchGroupId").is_nullish() && s.handoff_locks.borrow().has(&js_str(&input.get("rootSessionId"))) {
                return Err(s.error(
                    "handoff_in_progress",
                    format!("root {} orchestrator-to-builder handoff is in progress", js_str(&input.get("rootSessionId"))),
                ));
            }
            let root = input.get("rootSessionId");
            let active_mode = s
                .tasks
                .borrow()
                .values()
                .into_iter()
                .find(|task| task.get("rootSessionId").same(&root) && !is_terminal(task))
                .map(|task| task.get("mode"));
            if let Some(mode) = active_mode
                && mode.truthy()
                && !mode.same(&input.get("mode"))
            {
                return Err(s.error("mode_lease_conflict", format!("root {} is leased to {} mode", js_str(&root), js_str(&mode))));
            }
            let parent_id = input.get("parentTaskId");
            if parent_id.truthy() {
                let parent = s.tasks.borrow().get(&js_str(&parent_id));
                let Some(parent) = parent else {
                    return Err(s.error("parent_not_found", format!("parent task {} was not found", js_str(&parent_id))));
                };
                if !parent.get("rootSessionId").same(&input.get("rootSessionId"))
                    || !parent.get("directory").same(&input.get("directory"))
                    || !parent.get("mode").same(&input.get("mode"))
                {
                    return Err(s.error(
                        "parent_scope_mismatch",
                        format!("parent task {} does not belong to the requested root graph", js_str(&parent_id)),
                    ));
                }
            }
            let id = s.call_fn(&s.create_task_id, Vec::new())?;
            let id_text = js_str(&id);
            if s.tasks.borrow().has(&id_text) {
                refuse("the task_id_collision error (no recorded case reaches it)");
            }
            // `...(typeof options.resolveExecutionBackend === 'function' ? { executionBackend: options.resolveExecutionBackend(input) } : {})`
            let resolve_backend = s.opt("resolveExecutionBackend");
            if resolve_backend.is_function() && internal.as_ref().is_some_and(|internal| internal.get("automatic").truthy()) {
                refuse("an automatic follow-up's execution backend (its input carries AUTO_RESUME_SUBMISSION, a symbol key)");
            }
            let backend = if resolve_backend.is_function() {
                let backend = s.call_fn(&resolve_backend, vec![input.clone()])?;
                if matches!(backend, V::Promise(_)) {
                    refuse("an execution backend resolved asynchronously");
                }
                Some(backend)
            } else {
                None
            };
            // `dispatchObjectiveId` and `approvedPlanRef` of a host's submission are copied as a follow-up's are
            // (`approvedPlanRef` cloned below, as `structuredClone` clones it). No product path sets the other two on
            // a host's submission (X3b-2's static walk).
            for key in ["priorTaskId", "transportRecovery"] {
                if internal.is_none() && !input.get(key).is_nullish() {
                    refuse(&format!("a submission with {key}"));
                }
            }
            let or = |key: &str, fallback: V| {
                let value = input.get(key);
                if value.is_nullish() { fallback } else { value }
            };
            let sequence = s
                .tasks
                .borrow()
                .values()
                .iter()
                .fold(0.0, |sequence, task| js_max(sequence, num(&task.get("sequence"), "sequence")))
                + 1.0;
            let mut record = Props::new();
            if let Some(backend) = backend {
                record.set("executionBackend", backend);
            }
            record.set("taskId", id);
            record.set("idempotencyKey", input.get("idempotencyKey"));
            record.set("rootSessionId", root);
            record.set("dispatchGroupId", or("dispatchGroupId", V::Null));
            if !matches!(input.get("dispatchObjectiveId"), V::Undef) {
                record.set("dispatchObjectiveId", input.get("dispatchObjectiveId"));
            }
            record.set("dispatchCallId", or("dispatchCallId", V::Null));
            record.set("dispatchWaveId", s.resolve_dispatch_wave_id_locked(&input)?);
            record.set("parentTaskId", or("parentTaskId", V::Null));
            record.set("childSessionId", or("childSessionId", V::Null));
            record.set("transportRecovery", or("transportRecovery", V::Null));
            record.set("directory", input.get("directory"));
            record.set("sequence", V::Num(sequence));
            record.set("mode", input.get("mode"));
            record.set("readOnly", or("readOnly", V::Bool(false)));
            record.set("providerId", input.get("providerId"));
            record.set("modelId", input.get("modelId"));
            record.set("agent", input.get("agent"));
            record.set("variant", or("variant", V::Null));
            record.set("label", input.get("label"));
            record.set("prompt", input.get("prompt"));
            // The follow-up's records arrive structured-cloned by acknowledgeResult; the tree copy is that clone.
            if input.get("approvedPlanRef").truthy() {
                record.set("approvedPlanRef", input.get("approvedPlanRef"));
            }
            for key in ["requiredChecks", "taskPrerequisites", "requiredCheckCorrections"] {
                if has_length(&input.get(key)) {
                    record.set(key, input.get(key));
                }
            }
            record.set("attempt", or("attempt", V::Num(1.0)));
            record.set("priorTaskId", or("priorTaskId", V::Null));
            record.set("executionKind", or("executionKind", V::str("start")));
            record.set("createdAt", V::Num(s.now()?));
            record.set("timeoutAt", or("timeoutAt", V::Null));
            record.set("recoveryLineageId", or("recoveryLineageId", V::Null));
            let next = V::from_tree(&pol(contract::create_managed_task_record(&tree(&V::from_props(record))))?);
            // scheduler.js:2520-2523 clone each of these with `structuredClone`, which keeps an object the value shares
            // (two checks with one `paths` array) shared; the tree above does not, so they are put back cloned so.
            for key in ["approvedPlanRef", "requiredChecks", "taskPrerequisites", "requiredCheckCorrections"] {
                if !matches!(next.get(key), V::Undef) {
                    next.set(key, structured(&input.get(key)));
                }
            }
            waits::throw_if_aborted(&signal)?; // scheduler.js:2531
            let authorized = s.call_optional(&authorize)?;
            wait(authorized).await?; // await scheduler.js:2532 (`authorize?.()`)
            s.assert_dispatch_open()?; // scheduler.js:2533
            done(next)
        })
    }

    /// `getDispatchBarrierStateLocked(rootSessionId)` (scheduler.js:1035-1075): its `state`.
    fn dispatch_barrier_state_locked(&self, root: &V) -> R<&'static str> {
        Ok(self.dispatch_barrier_locked(root)?.0)
    }

    /// `getDispatchBarrierStateLocked(rootSessionId)`: `{ state, taskIds }`.
    fn dispatch_barrier_locked(&self, root: &V) -> R<(&'static str, Vec<V>)> {
        let mut grouped: Vec<V> = self
            .tasks
            .borrow()
            .values()
            .into_iter()
            .filter(|task| task.get("rootSessionId").same(root) && !matches!(task.get("dispatchGroupId"), V::Null))
            .collect();
        sort_queue(&mut grouped)?;
        let mut locked: Vec<V> = Vec::new();
        for task in &grouped {
            let envelope = self.result_envelopes.borrow().get(&task_id(task));
            let open = match &envelope {
                None => true,
                Some(envelope) => matches!(envelope.get("action"), V::Null),
            };
            if !is_terminal(task) || open {
                let group = task.get("dispatchGroupId");
                if !locked.iter().any(|known| known.same(&group)) {
                    locked.push(group);
                }
            }
        }
        if locked.is_empty() {
            return Ok(("clear", Vec::new()));
        }
        let in_locked = |task: &V| locked.iter().any(|group| group.same(&task.get("dispatchGroupId")));
        let active: Vec<V> = grouped
            .iter()
            .filter(|task| in_locked(task) && !is_terminal(task))
            .map(|task| task.get("taskId"))
            .collect();
        if !active.is_empty() {
            return Ok(("active", active));
        }
        let awaiting: Vec<V> = grouped
            .iter()
            .filter(|task| {
                in_locked(task)
                    && match self.result_envelopes.borrow().get(&task_id(task)) {
                        None => true,
                        Some(envelope) => matches!(envelope.get("action"), V::Null),
                    }
            })
            .map(|task| task.get("taskId"))
            .collect();
        Ok(("awaiting_acknowledgement", awaiting))
    }

    /// `resolveDispatchWaveIdLocked(input)` (scheduler.js:1095-1104), a prior task's wave first.
    fn resolve_dispatch_wave_id_locked(&self, input: &V) -> R<V> {
        let wave = input.get("dispatchWaveId");
        if matches!(wave, V::Str(_)) {
            return Ok(wave);
        }
        let prior_id = input.get("priorTaskId");
        if prior_id.truthy()
            && let Some(prior) = self.tasks.borrow().get(&js_str(&prior_id))
        {
            return Ok(prior.get("dispatchWaveId"));
        }
        if input.get("dispatchGroupId").is_nullish() {
            return Ok(V::Null);
        }
        let root = input.get("rootSessionId");
        if self.dispatch_barrier_state_locked(&root)? == "clear" {
            return self.call_fn(&self.create_wave_id, Vec::new());
        }
        // latestDispatchWaveIdLocked (scheduler.js:1077-1084)
        let mut latest: Option<V> = None;
        for task in self.tasks.borrow().values() {
            if !task.get("rootSessionId").same(&root) || matches!(task.get("dispatchWaveId"), V::Null) {
                continue;
            }
            let newer = match &latest {
                None => true,
                Some(known) => num(&task.get("sequence"), "sequence") > num(&known.get("sequence"), "sequence"),
            };
            if newer {
                latest = Some(task);
            }
        }
        match latest.map(|task| task.get("dispatchWaveId")) {
            Some(wave) if !wave.is_nullish() => Ok(wave),
            _ => self.call_fn(&self.create_wave_id, Vec::new()),
        }
    }

    /// `getTask(taskId)` (scheduler.js:4373-4378).
    /// The member `readNativeJobInputDispositions()` (scheduler.js:4411-4429).
    fn read_native_job_input_dispositions(self: &Rc<Self>) -> P {
        let s = self.clone();
        async_fn(async move {
            s.initialize_with(true)?.await?; // await scheduler.js:4414
            let inner = s.clone();
            // `return runExclusive(() => { … })`: a synchronous operation, its promise returned unawaited.
            let operation: Op = Box::new(move || {
                let mut dispositions = Vec::new();
                let mut listed = inner.tasks.borrow().values();
                listed.extend(inner.native_job_proof_tasks());
                for task in listed {
                    let id = task_id(&task);
                    let envelope = inner.find_envelope(&id);
                    let Some(envelope) = envelope else { continue };
                    if !task.get("executionBackend").is_str("native-job")
                        || !is_terminal(&task)
                        || !task.get("childSessionId").truthy()
                        || !task.get("leaseToken").truthy()
                    {
                        continue;
                    }
                    for segment in task.get("nativeJobSegments").items() {
                        if !segment.get("completion").is_str("done") {
                            continue;
                        }
                        dispositions.push(V::object(vec![
                            ("taskId", task.get("taskId")),
                            ("leaseToken", task.get("leaseToken")),
                            ("rootSessionId", task.get("rootSessionId")),
                            ("directory", task.get("directory")),
                            ("sessionID", task.get("childSessionId")),
                            ("providerId", task.get("providerId")),
                            ("modelId", task.get("modelId")),
                            ("agent", task.get("agent")),
                            ("variant", task.get("variant")),
                            ("messageID", segment.get("messageID")),
                            ("jobID", segment.get("jobID")),
                            ("notificationID", segment.get("notificationID")),
                            ("envelopeID", envelope.get("envelopeId")),
                        ]));
                    }
                }
                Ok(jobs::value(V::array(dispositions)))
            });
            Ok(Resolution::Promise(s.run_exclusive(operation)?))
        })
    }

    /// The member `getDiagnostics()` (scheduler.js:4506-4532). The maps of members not ported (result waiters,
    /// provider recovery claims) are never filled here, so they count 0 as the JavaScript's would.
    fn get_diagnostics(&self) -> R<V> {
        let waiters: usize = self.task_waiters.borrow().values().iter().map(Vec::len).sum::<usize>() + self.waits.count();
        let auto_resume = self
            .result_envelopes
            .borrow()
            .values()
            .iter()
            .filter(|envelope| devryan_scheduler_policy::auto_resume::is_auto_resume_active(&tree(envelope)))
            .count();
        let count = |n: usize| V::Num(n as f64);
        Ok(V::object(vec![
            ("taskCount", count(self.tasks.borrow().len())),
            ("activeLaunchCount", count(self.active_launches.borrow().len())),
            ("pendingCancellationCount", count(self.cancellation_promises.borrow().len())),
            ("pendingAcknowledgementCount", count(self.acknowledgements.borrow().len())),
            ("activeHandoffCount", count(self.handoff_locks.borrow().len())),
            ("pendingWaiterCount", count(waiters)),
            ("pendingTimeoutCount", count(self.timeout_timers.borrow().len())),
            ("pendingLeaseCount", count(self.starting_lease_timers.borrow().len())),
            ("pendingReconciliationRetryCount", count(self.reconciliation_retry_timers.borrow().len())),
            ("activeProviderRecoveryContinuationClaimCount", count(self.claims.borrow().len())),
            ("pendingAutoResumeCount", count(auto_resume)),
            ("providerBreakerCount", count(self.resume.breakers.borrow().len())),
            ("admissionHeldCount", V::Num(self.admission_held_count.get())),
            ("admissionRetryPending", V::Bool(self.admission_retry_timer.borrow().is_some())),
            ("compactedTaskCount", V::Num(self.compacted_task_count.get())),
            ("serializedBytes", V::Num(self.last_serialized_bytes.get())),
            ("nativeJobProofCount", count(self.proofs.entries.borrow().len())),
            ("pendingNativeJobProofShardCount", count(self.proofs.dirty.borrow().len())),
            ("shutDown", V::Bool(self.shut_down.get())),
            ("persistence", self.persistence_diagnostics()?),
        ]))
    }

    /// `persistenceOwner ? { state, phase, elapsedMs, idleMs } : null` (scheduler.js:4528-4530): two clock reads.
    fn persistence_diagnostics(&self) -> R<V> {
        let Some(owner) = self.persistence_owner.borrow().clone() else {
            return Ok(V::Null);
        };
        let state = if owner.attention.get() { "needs_attention" } else { "writing" };
        let phase = owner.phase.borrow().clone();
        let elapsed = js_max(0.0, self.now()? - owner.started_at);
        let idle = js_max(0.0, self.now()? - owner.progress_at.get());
        Ok(V::object(vec![
            ("state", V::str(state)),
            ("phase", phase),
            ("elapsedMs", V::Num(elapsed)),
            ("idleMs", V::Num(idle)),
        ]))
    }

    /// The member `listReadyProviderRecoveryContinuations({ sessionId } = {})` (scheduler.js:3133-3170).
    fn list_ready_provider_recovery_continuations(&self, options: V) -> R<V> {
        if matches!(options, V::Null) {
            refuse("listReadyProviderRecoveryContinuations(null) (a TypeError at destructuring)");
        }
        let session = options.get("sessionId");
        let session = match &session {
            V::Str(text) => JsStr::from_units(js_trim(text).to_vec()),
            _ => JsStr::from(""),
        };
        let mut ready: Vec<V> = Vec::new();
        for task in self.tasks.borrow().values() {
            if self.removal_held(&task) || !task.get("mode").is_str("orchestrator") || matches!(task.get("dispatchGroupId"), V::Null) || !is_terminal(&task) {
                continue;
            }
            if !session.is_empty() && !task.get("rootSessionId").same(&V::Str(session.clone())) && !task.get("childSessionId").same(&V::Str(session.clone())) {
                continue;
            }
            let envelope = self.result_envelopes.borrow().get(&task_id(&task));
            let Some(envelope) = envelope else { continue };
            if !matches!(envelope.get("action"), V::Null) {
                continue;
            }
            if resume::collection_state(Some(&task), &envelope)? == "ready" {
                ready.push(task);
            }
        }
        sort_queue(&mut ready)?;
        let list = ready
            .iter()
            .map(|task| {
                let mut fields = vec![("sourceTaskId", task.get("priorTaskId")), ("dispatchGroupId", task.get("dispatchGroupId"))];
                if !task.get("dispatchObjectiveId").is_nullish() {
                    fields.push(("dispatchObjectiveId", task.get("dispatchObjectiveId")));
                }
                fields.extend([
                    ("taskId", task.get("taskId")),
                    ("rootSessionId", task.get("rootSessionId")),
                    ("childSessionId", task.get("childSessionId")),
                    ("directory", task.get("directory")),
                    ("kind", V::str("collect")),
                ]);
                V::object(fields)
            })
            .collect();
        Ok(V::array(list))
    }

    /// The tasks a read sees: the committed state's during an uncommitted write, the live map otherwise.
    fn read_tasks(&self) -> Vec<V> {
        if self.uncommitted_read.get() {
            self.committed_read_state.borrow().get("tasks").items()
        } else {
            self.tasks.borrow().values()
        }
    }

    /// The member `childAttempt(childSessionId, directory)` (scheduler.js:4332-4341).
    fn child_attempt(&self, child: V, directory: V) -> V {
        if !self.initialized.get() {
            return V::object(vec![("state", V::str("unknown"))]);
        }
        let mut owned = false;
        for task in self.read_tasks() {
            if !task.get("childSessionId").same(&child) || !task.get("directory").same(&directory) {
                continue;
            }
            if is_active(&task) && task.get("leaseToken").truthy() {
                return V::object(vec![("taskId", task.get("taskId")), ("leaseToken", task.get("leaseToken"))]);
            }
            owned = true;
        }
        if owned { V::object(vec![("state", V::str("none"))]) } else { V::Null }
    }

    /// The member `getChildAssignment(childSessionId, directory)` (scheduler.js:4343-4351).
    fn get_child_assignment(&self, child: V, directory: V) -> V {
        let mut latest: Option<V> = None;
        for task in self.read_tasks() {
            if !task.get("childSessionId").same(&child) || !task.get("directory").same(&directory) {
                continue;
            }
            if is_active(&task) {
                return clone_task(&task);
            }
            let newer = match &latest {
                None => true,
                Some(prior) => {
                    let (at, before) = (num(&task.get("createdAt"), "createdAt"), num(&prior.get("createdAt"), "createdAt"));
                    at > before || (at == before && num(&task.get("sequence"), "sequence") > num(&prior.get("sequence"), "sequence"))
                }
            };
            if newer {
                latest = Some(task);
            }
        }
        latest.map_or(V::Null, |task| clone_task(&task))
    }

    /// The member `verifyNativeJobSegment(input)` (scheduler.js:4390-4410): its promise, unawaited.
    fn verify_native_job_segment(self: &Rc<Self>, input: V) -> R<P> {
        let inner = self.clone();
        let operation: Op = Box::new(move || {
            let invalid = || Err(inner.error("native_managed_job_scope_invalid", "Native job segment ownership is unavailable".into()));
            if !matches!(input, V::Obj(_)) {
                refuse("verifyNativeJobSegment without a plain object");
            }
            let id = input.get("taskId");
            let key = if matches!(id, V::Str(_)) { Some(js_str(&id)) } else { None };
            let task = key.as_ref().and_then(|key| inner.find_task(key));
            let envelope = key.as_ref().and_then(|key| inner.find_envelope(key));
            let segment = task.as_ref().and_then(|task| {
                task.get("nativeJobSegments").items().into_iter().find(|row| {
                    row.get("jobID").same(&input.get("jobID"))
                        && row.get("notificationID").same(&input.get("notificationID"))
                        && row.get("messageID").same(&input.get("messageID"))
                })
            });
            let phase = input.get("phase");
            let terminal = phase.is_str("acknowledge");
            let cancelling = phase.is_str("cancelSegment") || phase.is_str("cancelTask");
            let (Some(task), Some(segment)) = (task, segment) else { return invalid() };
            let state = segment.get("state");
            let one_of = |value: &V, names: &[&str]| names.iter().any(|name| value.is_str(name));
            let bad = !inner.initialized.get()
                || inner.shut_down.get()
                || !task.get("executionBackend").is_str("native-job")
                || !task.get("leaseToken").same(&input.get("leaseToken"))
                || !input.get("leaseToken").truthy()
                || !task.get("directory").same(&input.get("directory"))
                || !task.get("rootSessionId").same(&input.get("rootSessionId"))
                || !task.get("childSessionId").same(&input.get("sessionID"))
                || ["providerId", "modelId", "agent", "variant"]
                    .iter()
                    .any(|field| !task.get(field).same(&input.get(field)))
                || !one_of(&phase, &["prepare", "activate", "cancelSegment", "cancelTask", "acknowledge"])
                || (terminal
                    && (!is_terminal(&task)
                        || envelope
                            .as_ref()
                            .is_none_or(|envelope| !envelope.get("envelopeId").same(&input.get("envelopeID")))
                        || !segment.get("completion").truthy()))
                || (!terminal
                    && (!(task.get("status").is_str("starting") || task.get("status").is_str("running"))
                        || inner.removal_held(&task)
                        || (!cancelling
                            && (inner.cancellation_owners.borrow().has(&task_id(&task)) || inner.cancellation_promises.borrow().has(&task_id(&task))))))
                || (phase.is_str("prepare") && !one_of(&state, &["reserved", "prepared"]))
                || (phase.is_str("activate") && !one_of(&state, &["prepared", "accepted", "uncertain"]));
            if bad {
                return invalid();
            }
            let mut fields = vec![("task", clone_task(&task)), ("segment", V::from_props(segment.spread()))];
            if let Some(envelope) = &envelope {
                fields.push(("envelopeID", envelope.get("envelopeId")));
            }
            Ok(jobs::value(V::object(fields)))
        });
        self.run_exclusive(operation)
    }

    /// The member `getSnapshot()` (scheduler.js:4500-4505).
    fn get_snapshot(&self) -> V {
        if !self.uncommitted_read.get() {
            return self.snapshot_locked();
        }
        // scheduler.js:4501-4504: the committed read state, sorted as snapshotLocked sorts, with no objective checks.
        let (mut tasks, envelopes) = {
            let state = self.committed_read_state.borrow();
            (state.get("tasks").items(), state.get("resultEnvelopes").items())
        };
        Self::sort_snapshot_tasks(&mut tasks);
        V::object(vec![
            ("version", V::Num(1.0)),
            ("tasks", V::array(tasks.iter().map(clone_task).collect())),
            ("resultEnvelopes", V::array(Self::sorted_envelope_clones(envelopes))),
        ])
    }

    fn get_task(&self, id: &V) -> V {
        let key = if matches!(id, V::Str(_)) { Some(js_str(id)) } else { None };
        let found = if self.uncommitted_read.get() {
            self.committed_read_state
                .borrow()
                .get("tasks")
                .items()
                .into_iter()
                .find(|task| task.get("taskId").same(id))
                .or_else(|| {
                    key.as_ref()
                        .filter(|key| self.proofs.rehydrated.borrow().has(key))
                        .and_then(|key| self.tasks.borrow().get(key))
                })
        } else {
            key.as_ref().and_then(|key| self.tasks.borrow().get(key))
        };
        let found = found.or_else(|| {
            key.as_ref()
                .and_then(|key| self.proofs.entries.borrow().get(key))
                .map(|entry| entry.get("task"))
        });
        clone_task(&found.unwrap_or(V::Undef))
    }

    /// `getResultEnvelope(taskId)` (scheduler.js:4533-4537).
    fn get_result_envelope(&self, id: &V) -> V {
        let key = if matches!(id, V::Str(_)) { Some(js_str(id)) } else { None };
        let found = if self.uncommitted_read.get() {
            self.committed_read_state
                .borrow()
                .get("resultEnvelopes")
                .items()
                .into_iter()
                .find(|envelope| envelope.get("taskId").same(id))
        } else {
            key.as_ref().and_then(|key| self.result_envelopes.borrow().get(key))
        };
        let found = found.or_else(|| {
            key.as_ref()
                .and_then(|key| self.proofs.entries.borrow().get(key))
                .map(|entry| entry.get("envelope"))
        });
        match found {
            Some(envelope) => V::from_tree(&tree(&envelope)),
            None => V::Null,
        }
    }

    /// `listTasks({ rootSessionId } = {})` (scheduler.js:4445-4450).
    fn list_tasks(&self, options: V) -> R<V> {
        if matches!(options, V::Null) {
            refuse("listTasks(null) (a TypeError at destructuring)");
        }
        let root = options.get_opt("rootSessionId");
        let mut list: Vec<V> = if self.uncommitted_read.get() {
            self.committed_read_state.borrow().get("tasks").items()
        } else {
            self.tasks.borrow().values()
        };
        list.retain(|task| !root.truthy() || task.get("rootSessionId").same(&root));
        sort_queue(&mut list)?;
        Ok(V::array(list.iter().map(clone_task).collect()))
    }

    /// `listResultEnvelopes({ rootSessionId } = {})` (scheduler.js:4538-4543).
    fn list_result_envelopes(&self, options: V) -> R<V> {
        if matches!(options, V::Null) {
            refuse("listResultEnvelopes(null) (a TypeError at destructuring)");
        }
        let root = options.get_opt("rootSessionId");
        let mut list: Vec<V> = if self.uncommitted_read.get() {
            self.committed_read_state.borrow().get("resultEnvelopes").items()
        } else {
            self.result_envelopes.borrow().values()
        };
        list.retain(|envelope| !root.truthy() || envelope.get("rootSessionId").same(&root));
        list.sort_by(|left, right| {
            let order = num(&left.get("sequence"), "sequence") - num(&right.get("sequence"), "sequence");
            order.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
        });
        Ok(V::array(list.iter().map(|envelope| V::from_tree(&tree(envelope))).collect()))
    }

    /// `launchCommittedTask(task)` (scheduler.js:2536-2547).
    /// `flush()` (scheduler.js:3981-3987).
    fn flush(self: &Rc<Self>) -> P {
        let s = self.clone();
        async_fn(async move {
            for _ in 0..3 {
                wait(V::Undef).await?; // await scheduler.js:3983 (`Promise.resolve()`)
                let operation: Op = Box::new(|| Ok(async_fn(async move { done(V::Undef) })));
                s.run_exclusive(operation)?.await?; // await scheduler.js:3984
                let tail = s.publication_tail.borrow().clone();
                tail.await?; // await scheduler.js:3985
            }
            done(V::Undef)
        })
    }

    /// `releaseModeLease(rootSessionId, mode)` (scheduler.js:2559-2575), with `getActiveModeForRootLocked`
    /// (scheduler.js:1002-1009).
    fn release_mode_lease(self: &Rc<Self>, root: V, mode: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:2560
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let active = inner
                        .tasks
                        .borrow()
                        .values()
                        .into_iter()
                        .find(|task| task.get("rootSessionId").same(&root) && !is_terminal(task))
                        .map_or(V::Null, |task| task.get("mode"));
                    if !active.truthy() {
                        return done(V::Bool(true));
                    }
                    if !active.same(&mode) {
                        return Err(inner.error("mode_lease_conflict", format!("root {} is leased to {} mode", js_str(&root), js_str(&active))));
                    }
                    Err(inner.error("mode_lease_active", "cannot release mode lease while managed tasks are active".into()))
                }))
            });
            let released = s.run_exclusive(operation)?.await?; // await scheduler.js:2561
            done(released)
        })
    }

    /// `inspectDispatchBarrier(rootSessionId)` (scheduler.js:3111-3117).
    fn inspect_dispatch_barrier(self: &Rc<Self>, root: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:3112
            let valid = matches!(&root, V::Str(text) if !js_trim(text).is_empty());
            if !valid {
                return Err(s.error("missing_root_session_id", "rootSessionId is required".into()));
            }
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let (state, ids) = inner.dispatch_barrier_locked(&root)?;
                    done(V::object(vec![("state", V::str(state)), ("taskIds", V::array(ids))]))
                }))
            });
            let barrier = s.run_exclusive(operation)?.await?; // await scheduler.js:3116
            done(barrier)
        })
    }

    /// `shutdown()` (scheduler.js:3357-3424). No collection or action waiter exists here (those paths are refused).
    fn shutdown(self: &Rc<Self>) -> P {
        if let Some(promise) = self.shutdown_promise.borrow().clone() {
            return promise;
        }
        let s = self.clone();
        let promise = async_fn(async move {
            if s.shut_down.get() {
                return done(V::Undef);
            }
            s.shut_down.set(true);
            let ids = s.timeout_timers.borrow().keys();
            for id in ids {
                s.clear_task_timeout(&id)?;
            }
            let ids = s.operator_stop_timers.borrow().keys();
            for id in ids {
                let timer = s.operator_stop_timers.borrow_mut().remove(&id);
                if let Some(timer) = timer {
                    s.cancel(timer)?;
                }
            }
            let ids = s.starting_lease_timers.borrow().keys();
            for id in ids {
                s.clear_starting_lease(&id)?;
            }
            let ids = s.reconciliation_retry_timers.borrow().keys();
            for id in ids {
                s.clear_reconciliation_retry(&id)?;
            }
            let ids = s.resume.timers.borrow().keys();
            for id in ids {
                s.clear_auto_resume_timer(&id)?;
            }
            let ids = s.run_cleanup_timers.borrow().keys();
            for id in ids {
                s.clear_run_cleanup(&id)?;
            }
            for timer in s.native_completion_timers.borrow().values() {
                s.cancel(timer)?;
            }
            s.native_completion_timers.borrow_mut().clear();
            s.native_completion_failures.borrow_mut().clear();
            s.clear_admission_retry()?;
            let error = s.error("scheduler_shut_down", "managed orchestration scheduler is shut down".into());
            s.reject_waiters_at_shutdown(&error)?;
            // scheduler.js:3389-3394
            s.active_launches.borrow_mut().clear();
            s.cancellation_promises.borrow_mut().clear();
            s.cancellation_owners.borrow_mut().clear();
            s.acknowledgements.borrow_mut().clear();
            s.acknowledging.borrow_mut().clear();
            s.handoff_locks.borrow_mut().clear();
            s.claims.borrow_mut().clear();
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    if inner.initialized.get() {
                        inner.persist_locked().await?; // await scheduler.js:3398
                    }
                    done(V::Undef)
                }))
            });
            // try, scheduler.js:3396-3401
            let persisted: R<()> = async {
                s.run_exclusive(operation)?.await?; // await scheduler.js:3397
                let tail = s.publication_tail.borrow().clone();
                tail.await?; // await scheduler.js:3400
                Ok(())
            }
            .await;
            let closed: R<()> = async {
                let close = s.member(&s.executor, "shutdown");
                if close.is_function() {
                    wait(s.call_fn(&close, Vec::new())?).await?; // await scheduler.js:3408
                }
                Ok(())
            }
            .await;
            match (persisted, closed) {
                (Err(_), Err(_)) => refuse("a shutdown whose save and executor both fail (AggregateError)"),
                (Err(error), _) | (_, Err(error)) => Err(error),
                _ => done(V::Undef),
            }
        });
        *self.shutdown_promise.borrow_mut() = Some(promise.clone());
        promise
    }

    /// `control.readPriorFailureReason()` (scheduler.js:1231-1235): synchronous.
    fn read_prior_failure_reason(&self, id: &JsStr) -> V {
        let current = self.tasks.borrow().get(id);
        let prior_id = current.map(|task| task.get("priorTaskId")).unwrap_or(V::Undef);
        let prior = if prior_id.truthy() {
            self.tasks.borrow().get(&js_str(&prior_id))
        } else {
            None
        };
        match prior.map(|task| task.get("failureReason")) {
            Some(reason @ V::Str(_)) => reason,
            _ => V::Null,
        }
    }

    /// `control.recordProgress(progress = {})` (scheduler.js:1310-1350).
    fn record_progress(self: &Rc<Self>, id: JsStr, lease: V, progress: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.shut_down.get() {
                return done(V::Bool(false));
            }
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let previous = inner.tasks.borrow().get(&id);
                    let Some(previous) = previous else { return done(V::Bool(false)) };
                    if is_terminal(&previous) || !previous.get("leaseToken").same(&lease) {
                        return done(V::Bool(false));
                    }
                    let mut next = previous.spread();
                    let mut changed = false;
                    for field in ["childPromptedAt", "firstAssistantPartAt"] {
                        let value = progress.get_opt(field);
                        let fresh = matches!(previous.get(field), V::Null) && matches!(value, V::Num(at) if at.is_finite() && at >= 0.0);
                        if !fresh {
                            continue;
                        }
                        next.set(field, value);
                        changed = true;
                    }
                    let progress_at = progress.get_opt("assistantProgressAt");
                    let at = inner.now()?;
                    let timeout = previous.get("timeoutAt");
                    let started = previous.get("startedAt");
                    let since = if started.is_nullish() { previous.get("createdAt") } else { started };
                    let renew = previous.get("status").is_str("running")
                        && !previous.get("readOnly").truthy()
                        && (previous.get("agent").is_str("fixer") || previous.get("agent").is_str("designer"))
                        && !inner.cancellation_promises.borrow().has(&id)
                        && matches!(timeout, V::Num(t) if t.is_finite() && t > at && t - at <= IMPLEMENTATION_RENEW_WINDOW_MS)
                        && matches!((&progress_at, &since), (V::Num(p), V::Num(s)) if p.is_finite() && *p >= *s && *p <= at && at - *p <= 60_000.0);
                    let mut timeout_changed = false;
                    if renew {
                        // scheduler.js:1339-1341
                        let (V::Num(timeout), V::Num(progress_at)) = (&timeout, &progress_at) else {
                            unreachable!("checked above")
                        };
                        let renewed = js_max(*timeout, progress_at + IMPLEMENTATION_PROGRESS_GRACE_MS);
                        next.set("timeoutAt", V::Num(renewed));
                        timeout_changed = renewed != *timeout;
                        changed = changed || timeout_changed;
                    }
                    if changed {
                        let next = V::from_props(next);
                        inner.commit_task_update_locked(previous, next.clone(), true).await?; // await scheduler.js:1344
                        if timeout_changed {
                            inner.schedule_task_deadline(&next)?;
                        }
                    }
                    done(V::Bool(true))
                }))
            });
            let result = s.run_exclusive(operation)?.await?; // await scheduler.js:1312
            done(result)
        })
    }

    fn launch_committed_task(self: &Rc<Self>, task: V) -> P {
        let s = self.clone();
        async_fn(async move {
            // try, scheduler.js:2537-2539
            let attempt: R<()> = async {
                let current = s.tasks.borrow().get(&task_id(&task));
                let Some(current) = current else {
                    refuse("a committed task gone before its launch, which no recorded case reaches yet")
                };
                s.schedule_task_deadline(&current)?;
                s.clone().pump().await?; // await scheduler.js:2539
                Ok(())
            }
            .await;
            if attempt.is_err() {
                // catch, scheduler.js:2540-2544: each step in its own `try {} catch {}`.
                let _ = s.warn(
                    "[ManagedOrchestration] Committed task launch admission failed",
                    V::object(vec![("taskId", task.get("taskId"))]),
                );
                let _ = s.schedule_admission_retry(5_000.0);
            }
            let committed = if s.uncommitted_read.get() {
                s.committed_read_state
                    .borrow()
                    .get("tasks")
                    .items()
                    .into_iter()
                    .find(|row| row.get("taskId").same(&task.get("taskId")))
            } else {
                s.tasks.borrow().get(&task_id(&task))
            };
            done(clone_task(&committed.unwrap_or(task)))
        })
    }

    // -------------------------------------------------------------- the pump and the launch

    /// `pump()` (scheduler.js:2031-2096).
    fn pump(self: Rc<Self>) -> P {
        async_fn(async move {
            if self.shut_down.get() || self.dispatch_closed() {
                return done(V::Undef);
            }
            let admitted: Rc<RefCell<Vec<V>>> = Rc::new(RefCell::new(Vec::new()));
            let inner = self.clone();
            let list = admitted.clone();
            let operation: Op = Box::new(move || Ok(inner.pump_locked(list)));
            let outcome = match self.run_exclusive(operation) {
                Ok(promise) => promise.await, // await scheduler.js:2034
                Err(error) => Err(error),
            };
            // finally, scheduler.js:2088-2095
            for task in admitted.borrow().iter() {
                let current = self.tasks.borrow().get(&task_id(task));
                if !self.shut_down.get()
                    && let Some(current) = current
                    && current.get("status").is_str("starting")
                    && current.get("leaseToken").same(&task.get("leaseToken"))
                    && !self.cancellation_owners.borrow().has(&task_id(task))
                {
                    self.launch_task(task)?;
                }
            }
            outcome?;
            done(V::Undef)
        })
    }

    /// The exclusive operation of pump (scheduler.js:2034-2087).
    fn pump_locked(self: &Rc<Self>, admitted: Rc<RefCell<Vec<V>>>) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.shut_down.get() || s.dispatch_closed() {
                return done(V::Undef);
            }
            let mut queued: Vec<V> = s
                .tasks
                .borrow()
                .values()
                .into_iter()
                .filter(|task| {
                    task.get("status").is_str("queued")
                        && !s.removal_held(task)
                        && !s.cancellation_owners.borrow().has(&task_id(task))
                        && !s.handoff_holds(task)
                })
                .collect();
            sort_queue(&mut queued)?;
            let mut active_count = 0.0;
            let mut queued_count = 0.0;
            for task in s.tasks.borrow().values() {
                if is_active(&task) {
                    active_count += 1.0;
                } else if task.get("status").is_str("queued") {
                    queued_count += 1.0;
                }
            }
            let mut held = 0.0;
            let total = queued.len();
            for (index, previous) in queued.into_iter().enumerate() {
                // scheduler.js:2055-2062: a task with prerequisites waits for the host's evidence.
                if has_length(&previous.get("taskPrerequisites")) {
                    let ready = match s.prerequisites_answer(&previous) {
                        Some(answer) => matches!(wait(answer).await, Ok(V::Bool(true))), // await scheduler.js:2057
                        None => false,
                    };
                    if !ready {
                        held += 1.0;
                        s.record_waiting_reason_locked(previous.clone(), "prerequisites", V::Null, active_count).await?; // await scheduler.js:2059
                        s.schedule_admission_retry(1000.0)?;
                        continue;
                    }
                }
                let decision = s.resolve_launch_admission(&previous, active_count, queued_count).await?; // await scheduler.js:2063
                if s.dispatch_closed() {
                    refuse("a dispatch pause that began during a launch admission (no recorded case reaches it)");
                }
                if s.removal_held(&previous) {
                    continue;
                }
                if !decision.get("admit").truthy() {
                    // FIFO: a held head blocks everything behind it (scheduler.js:2066-2072).
                    held = (total - index) as f64;
                    let reason = if decision.get("reason").is_str("capacity") {
                        "capacity"
                    } else {
                        "system_pressure"
                    };
                    s.record_waiting_reason_locked(previous.clone(), reason, decision.get("limit"), active_count)
                        .await?; // await scheduler.js:2069
                    s.schedule_admission_retry(num(&decision.get("retryInMs"), "retryInMs"))?;
                    break;
                }
                let lease = s.call_fn(&s.create_lease_token, Vec::new())?;
                let started = s.now()?;
                let next = with(
                    &previous,
                    vec![
                        ("status", V::str("starting")),
                        ("leaseToken", lease),
                        ("startedAt", V::Num(started)),
                        ("waitingReason", V::Null),
                    ],
                );
                s.commit_task_update_locked(previous.clone(), next.clone(), true).await?; // await scheduler.js:2080
                s.schedule_starting_lease(&next)?;
                admitted.borrow_mut().push(clone_task(&next));
                active_count += 1.0;
                queued_count -= 1.0;
            }
            let _ = (active_count, queued_count);
            s.admission_held_count.set(held);
            if held == 0.0 {
                s.clear_admission_retry()?;
            }
            done(V::Undef)
        })
    }

    /// `resolveLaunchAdmission(task, activeCount, queuedCount)` (scheduler.js:1974-2007): the host's hook, failing open
    /// (a throw, a malformed decision or an unknown reason admits), with `normalizeAdmissionRetryMs`.
    fn resolve_launch_admission(self: &Rc<Self>, task: &V, active: f64, queued: f64) -> P {
        let s = self.clone();
        let task = task.clone();
        async_fn(async move {
            let admit = || done(V::object(vec![("admit", V::Bool(true))]));
            let Some(hook) = s.admit_launch.clone() else { return admit() };
            let attempt: R<V> = async {
                let at = s.now()?;
                let input = V::object(vec![
                    ("task", clone_task(&task)),
                    ("activeCount", V::Num(active)),
                    ("queuedCount", V::Num(queued)),
                    ("now", V::Num(at)),
                ]);
                wait(s.call_fn(&hook, vec![input])?).await // await scheduler.js:1978
            }
            .await;
            let decision = match attempt {
                Ok(decision) => decision,
                Err(error) => {
                    s.warn(
                        "[ManagedOrchestration] Launch admission hook failed; admitting",
                        V::object(vec![("taskId", task.get("taskId")), ("error", V::Str(error_message(&error)))]),
                    )?;
                    return admit();
                }
            };
            if !decision.truthy() || decision.type_of() != "object" || !s.member(&decision, "admit").same(&V::Bool(false)) {
                return admit();
            }
            // Each `decision.reason` and `decision.limit` is its own read, as the JavaScript reads them.
            let known = |reason: &V| reason.is_str("capacity") || reason.is_str("system_pressure");
            if !known(&s.member(&decision, "reason")) {
                s.warn(
                    "[ManagedOrchestration] Launch admission hook returned an unknown reason; admitting",
                    V::object(vec![("taskId", task.get("taskId")), ("reason", s.member(&decision, "reason"))]),
                )?;
                return admit();
            }
            let safe = |value: &V| matches!(value, V::Num(n) if n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0);
            let limit = if s.member(&decision, "reason").is_str("capacity")
                && safe(&s.member(&decision, "limit"))
                && matches!(s.member(&decision, "limit"), V::Num(n) if n >= 1.0)
            {
                s.member(&decision, "limit")
            } else {
                V::Null
            };
            let reason = s.member(&decision, "reason");
            let retry = match s.member(&decision, "retryInMs") {
                V::Num(ms) if ms.is_finite() => js_min(60_000.0, js_max(1_000.0, ms.trunc())),
                _ => 5_000.0,
            };
            done(V::object(vec![
                ("admit", V::Bool(false)),
                ("reason", reason),
                ("limit", limit),
                ("retryInMs", V::Num(retry)),
            ]))
        })
    }

    // -------------------------------------------------------------- waiting

    // -------------------------------------------------------------- waiting: core/waits.rs

    // -------------------------------------------------------------- completion

    /// `finishTask(taskId, leaseToken, result, fallbackStatus)` (scheduler.js:1131-1187), with no settlement
    /// owner and no expected stop request.
    fn finish_task(self: &Rc<Self>, id: JsStr, lease: V, result: V, fallback: &'static str) -> P {
        self.finish_task_owned(id, lease, result, fallback, None)
    }

    /// finishTask with `expectedStopRequestId` (scheduler.js:1138-1139): the settlement of a pending stop's expiry.
    fn finish_task_for_stop(self: &Rc<Self>, id: JsStr, lease: V, result: V, fallback: &'static str, request: V) -> P {
        self.finish_task_with(id, lease, result, fallback, None, request)
    }

    /// finishTask with its settlement owner (a cancellation's).
    fn finish_task_owned(self: &Rc<Self>, id: JsStr, lease: V, result: V, fallback: &'static str, owner: Option<Rc<cancel::CancelOwner>>) -> P {
        self.finish_task_with(id, lease, result, fallback, owner, V::Null)
    }

    fn finish_task_with(
        self: &Rc<Self>,
        id: JsStr,
        lease: V,
        result: V,
        fallback: &'static str,
        owner: Option<Rc<cancel::CancelOwner>>,
        expected_stop: V,
    ) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.shut_down.get() {
                return done(V::Undef);
            }
            let changed = Rc::new(Cell::new(false));
            let inner = s.clone();
            let flag = changed.clone();
            let operation: Op = Box::new(move || Ok(inner.finish_task_locked(id, lease, result, fallback, flag, (owner, expected_stop))));
            s.run_exclusive(operation)?.await?; // await scheduler.js:1134
            if changed.get() && !s.recovering.get() {
                s.clone().pump().await?; // await scheduler.js:1186
            }
            done(V::Undef)
        })
    }

    /// The exclusive operation of finishTask (scheduler.js:1134-1185).
    fn finish_task_locked(
        self: &Rc<Self>,
        id: JsStr,
        lease: V,
        result: V,
        fallback: &'static str,
        changed: Rc<Cell<bool>>,
        // The settlement owner (a cancellation's) and `expectedStopRequestId` (a pending stop's expiry).
        (settlement, expected_stop): (Option<Rc<cancel::CancelOwner>>, V),
    ) -> P {
        let s = self.clone();
        async_fn(async move {
            let previous = s.tasks.borrow().get(&id);
            let Some(previous) = previous else { return done(V::Undef) };
            if is_terminal(&previous) || !previous.get("leaseToken").same(&lease) {
                return done(V::Undef);
            }
            // scheduler.js:1138-1139
            if !matches!(expected_stop, V::Null)
                && (!previous.get("operatorStop").get_opt("requestId").same(&expected_stop) || !previous.get("operatorStop").get("state").is_str("uncertain"))
            {
                return done(V::Undef);
            }
            if contract::has_pending_operator_stop(&tree(&previous)) {
                return done(V::Undef);
            }
            // scheduler.js:1141-1146: a cancellation owns the settlement of its lease.
            let owner = s.cancellation_owners.borrow().get(&id);
            let same_owner = match (&owner, &settlement) {
                (Some(owner), Some(settlement)) => Rc::ptr_eq(owner, settlement),
                (None, None) => true,
                _ => false,
            };
            if settlement.is_some() && !same_owner {
                return done(V::Undef);
            }
            if let Some(owner) = &owner
                && owner.lease.same(&lease)
                && !same_owner
            {
                let mut deferred = owner.deferred.borrow_mut();
                if deferred.is_none() {
                    *deferred = Some((result.clone(), fallback));
                }
                return done(V::Undef);
            }
            let field = |key: &str| {
                if matches!(result, V::Obj(_)) {
                    result.get(key)
                } else if result.is_nullish() {
                    V::Undef
                } else {
                    refuse("a settlement that is no object")
                }
            };
            let status = field("status");
            let terminal = matches!(&status, V::Str(text) if primitives::MANAGED_TASK_TERMINAL_STATUSES.iter().any(|name| text == *name));
            let mut status = if terminal { status } else { V::str(fallback) };
            let reason = field("failureReason");
            let mut failure = match &reason {
                V::Str(text) if !js_trim(text).is_empty() => V::Str(pol(contract::truncate_managed_text(
                    &tree(&reason),
                    &Value::Number(contract::MAX_MANAGED_TASK_FAILURE_BYTES as f64),
                ))?),
                _ => V::Null,
            };
            if previous.get("status").is_str("starting") && status.is_str("completed") {
                status = V::str("interrupted");
                failure = V::str("Executor completed before provider acceptance was recorded");
            }
            let finished = s.now()?;
            let mut changes = vec![("status", status), ("finishedAt", V::Num(finished)), ("failureReason", failure)];
            if field("terminationIntent").is_str("user_stopped") {
                changes.push(("terminationIntent", V::str("user_stopped")));
            }
            changes.push(("partial", V::Bool(field("partial").truthy())));
            let preview = field("recoverablePreview");
            let preview = if matches!(preview, V::Str(_)) {
                V::Str(pol(contract::truncate_managed_text(
                    &tree(&preview),
                    &Value::Number(contract::MAX_MANAGED_TASK_PREVIEW_BYTES as f64),
                ))?)
            } else {
                V::str("")
            };
            changes.push(("recoverablePreview", preview));
            let refs = field("canonicalRefs");
            changes.push(("canonicalRefs", if refs.is_array() { refs.array_map_spread() } else { V::array(Vec::new()) }));
            let next = with(&previous, changes);
            let reset = field("providerResetAt");
            let reset = if matches!(reset, V::Num(at) if at.is_finite()) { reset } else { V::Null };
            s.commit_terminal_task_locked(previous, next.clone(), field("resumable").truthy(), reset)
                .await?; // await scheduler.js:1171
            if let Some(settlement) = &settlement {
                settlement.committed.set(true);
            }
            changed.set(true);
            // try { await parkAutoResumeLocked(next) } catch (error) { logger.warn?.(…) } (scheduler.js:1177-1184)
            if let Err(error) = s.park_auto_resume(next, 0.0).await {
                // await scheduler.js:1178
                s.warn(
                    "[ManagedOrchestration] Failed to record auto-resume state",
                    V::object(vec![("taskId", V::Str(id.clone())), ("error", V::Str(error_message(&error)))]),
                )?;
            }
            done(V::Undef)
        })
    }

    /// `commitTerminalTaskLocked(previous, next, { resumable, providerResetAt })` (scheduler.js:840-875).
    fn commit_terminal_task_locked(self: &Rc<Self>, previous: V, next: V, resumable: bool, reset: V) -> P {
        let s = self.clone();
        async_fn(async move {
            // scheduler.js:841: every segment's completion becomes pending unless it is set.
            let next = if has_length(&next.get("nativeJobSegments")) {
                let segments = next
                    .get("nativeJobSegments")
                    .items()
                    .iter()
                    .map(|segment| {
                        let completion = segment.get("completion");
                        with(
                            segment,
                            vec![("completion", if completion.is_nullish() { V::str("pending") } else { completion })],
                        )
                    })
                    .collect();
                with(&next, vec![("nativeJobSegments", V::array(segments))])
            } else {
                next
            };
            let same = |key: &JsStr| {
                let key = key.to_string_lossy();
                previous.get(&key).same(&next.get(&key))
            };
            pol(transitions::assert_managed_task_transition(&tree(&previous), &tree(&next), &same))?;
            let id = task_id(&next);
            let existing = s.result_envelopes.borrow().get(&id);
            let envelope = match &existing {
                Some(envelope) => envelope.clone(),
                None => {
                    let sequence = s
                        .result_envelopes
                        .borrow()
                        .values()
                        .iter()
                        .fold(0.0, |sequence, envelope| js_max(sequence, num(&envelope.get("sequence"), "sequence")))
                        + 1.0;
                    let finished = next.get("finishedAt");
                    let created = if finished.is_nullish() { V::Num(s.now()?) } else { finished };
                    let options = V::object(vec![
                        ("sequence", V::Num(sequence)),
                        ("createdAt", created),
                        ("resumable", V::Bool(resumable)),
                        ("providerResetAt", reset),
                    ]);
                    V::from_tree(&pol(devryan_scheduler_policy::envelope::create_managed_task_result_envelope(
                        &tree(&next),
                        &tree(&options),
                    ))?)
                }
            };
            // scheduler.js:853-854: the settled attempt's runs stop with it, a durable intent on the envelope.
            let cleanup = s.run_cleanup_for(&next, &envelope);
            let envelope = if cleanup.truthy() {
                with(&envelope, vec![("runCleanup", cleanup.clone())])
            } else {
                envelope
            };
            s.tasks.borrow_mut().set(id.clone(), next.clone());
            s.result_envelopes.borrow_mut().set(id.clone(), envelope);
            if let Err(error) = s.persist_locked().await {
                // await scheduler.js:858
                s.tasks.borrow_mut().set(task_id(&previous), previous.clone());
                if existing.is_none() {
                    s.result_envelopes.borrow_mut().delete(&id);
                }
                return Err(error);
            }
            s.clear_task_timeout(&id)?;
            s.clear_starting_lease(&id)?;
            s.clear_reconciliation_retry(&id)?;
            if cleanup.truthy() {
                let (w, task) = (s.clone(), id.clone());
                s.after_commit.borrow_mut().push(Rc::new(move || w.run_attempt_cleanup(task.clone())));
            }
            if next
                .get("nativeJobSegments")
                .items()
                .iter()
                .any(|segment| segment.get("completion").is_str("pending"))
            {
                let (w, task) = (s.clone(), id.clone());
                s.after_commit.borrow_mut().push(Rc::new(move || w.complete_native_jobs(task.clone())));
            }
            if s.tasks.borrow().has(&id) {
                s.queue_task_publication(&next)?;
            }
            s.notify_task_waiters(&next)?;
            s.notify_result_collection_waiters(&next.get("rootSessionId"))?;
            done(V::Undef)
        })
    }

    /// `completeNativeJobs(taskId)` (scheduler.js:886-917), with no released proofs (their store paths are refused).
    fn complete_native_jobs(self: &Rc<Self>, id: JsStr) -> P {
        if let Some(active) = self.native_completion_active.borrow().get(&id) {
            return active;
        }
        if self.shut_down.get() || !self.opt("acknowledgeNativeJob").is_function() {
            return jobs::value(V::Undef);
        }
        let s = self.clone();
        let key = id.clone();
        // `Promise.resolve().then(async () => { try { … } catch { … } })`
        let work = jobs::value::<V, V>(V::Undef).then_ok(move |_| {
            Ok(Resolution::Promise(async_fn(async move {
                let attempt: R<()> = async {
                    let task = s.find_task(&key);
                    let envelope = s.find_envelope(&key);
                    let (Some(task), Some(envelope)) = (task, envelope) else { return Ok(()) };
                    if !is_terminal(&task) {
                        return Ok(());
                    }
                    for segment in task.get("nativeJobSegments").items() {
                        if !segment.get("completion").is_str("pending") {
                            continue;
                        }
                        let acknowledge = s.opt("acknowledgeNativeJob");
                        let input = V::object(vec![
                            ("task", clone_task(&task)),
                            ("segment", V::from_props(segment.spread())),
                            ("envelopeID", envelope.get("envelopeId")),
                        ]);
                        wait(s.call_fn(&acknowledge, vec![input])?).await?; // await scheduler.js:895
                        let (inner, wanted, lease) = (s.clone(), key.clone(), task.get("leaseToken"));
                        let notification = segment.get("notificationID");
                        let operation: Op = Box::new(move || {
                            Ok(async_fn(async move {
                                if inner.shut_down.get() {
                                    return done(V::Undef);
                                }
                                inner.rehydrate_native_job_proof_locked(&wanted);
                                let current = inner.tasks.borrow().get(&wanted);
                                let Some(current) = current else { return done(V::Undef) };
                                if !current.get("leaseToken").same(&lease) {
                                    return done(V::Undef);
                                }
                                let rows = current
                                    .get("nativeJobSegments")
                                    .items()
                                    .iter()
                                    .map(|row| {
                                        if row.get("notificationID").same(&notification) {
                                            with(row, vec![("completion", V::str("done"))])
                                        } else {
                                            row.clone()
                                        }
                                    })
                                    .collect();
                                let next = with(&current, vec![("nativeJobSegments", V::array(rows))]);
                                inner.commit_task_update_locked(current, next, false).await?; // await scheduler.js:902
                                done(V::Undef)
                            }))
                        });
                        s.run_exclusive(operation)?.await?; // await scheduler.js:896
                    }
                    Ok(())
                }
                .await;
                match attempt {
                    Ok(()) => {
                        s.native_completion_failures.borrow_mut().delete(&key);
                    }
                    Err(error) => {
                        // catch, scheduler.js:905-914: warn once per task, retry in 5 s.
                        if !s.native_completion_failures.borrow().has(&key) {
                            s.native_completion_failures.borrow_mut().set(key.clone(), true);
                            let code = error.get_opt("code");
                            let valid = matches!(&code, V::Str(text) if {
                                let units = text.units();
                                units.len() >= 2 && units.len() <= 101 && (0x61..=0x7a).contains(&units[0])
                                    && units[1..].iter().all(|unit| (0x61..=0x7a).contains(unit) || (0x30..=0x39).contains(unit) || *unit == 0x5f)
                            });
                            let code = if valid { code } else { V::str("native_managed_job_completion_pending") };
                            let _ = s.warn(
                                "[ManagedOrchestration] Native job completion remains pending",
                                V::object(vec![("taskId", V::Str(key.clone())), ("code", code)]),
                            );
                        }
                        if !s.shut_down.get() && !s.native_completion_timers.borrow().has(&key) {
                            let (w, task) = (s.clone(), key.clone());
                            let callback = V::func("", move |_| {
                                w.native_completion_timers.borrow_mut().delete(&task);
                                let _ = w.complete_native_jobs(task.clone());
                                Ok(V::Undef)
                            });
                            let timer = s.set_timer(callback, 5_000.0)?;
                            s.native_completion_timers.borrow_mut().set(key.clone(), timer);
                        }
                    }
                }
                done(V::Undef)
            })))
        });
        let (s, key) = (self.clone(), id.clone());
        // scheduler.js:915 `.finally(() => nativeCompletionActive.delete(taskId))`: a boolean, no thenable.
        let work = finally_by_engine(&work, move || {
            s.native_completion_active.borrow_mut().delete(&key);
        });
        self.native_completion_active.borrow_mut().set(id, work.clone());
        work
    }

    /// `launchTask(task)` (scheduler.js:1760-1797).
    fn launch_task(self: &Rc<Self>, task: &V) -> R<()> {
        // scheduler.js:1761: while dispatch is paused, kept for the fence's end.
        if self.defer_dispatch(task, "launch") {
            return Ok(());
        }
        let id = task_id(task);
        if self.active_launches.borrow().has(&id) || self.removal_held(task) {
            return Ok(());
        }
        let lease = task.get("leaseToken");
        let control = self.create_task_control(id.clone(), lease.clone());
        let s = self.clone();
        let task = task.clone();
        let launch_id = id.clone();
        // scheduler.js:1765 `(async () => { … })()`
        let launch = async_fn(async move {
            if has_length(&task.get("taskPrerequisites")) {
                // try, scheduler.js:1767: missing evidence fails the launch through its catch.
                if let Err(error) = s.assert_launch_prerequisites(task.clone()).await {
                    // await scheduler.js:1767
                    let reason = pol(devryan_scheduler_policy::retry::format_managed_task_failure_reason(&error_view(&error)))?;
                    let failed = V::object(vec![("status", V::str("failed")), ("failureReason", V::Str(reason))]);
                    s.finish_task(launch_id.clone(), lease.clone(), failed, "failed").await?; // await scheduler.js:1786
                    return done(V::Undef);
                }
            }
            let current = s.tasks.borrow().get(&launch_id);
            let Some(current) = current else { return done(V::Undef) };
            if !current.get("leaseToken").same(&lease) || is_terminal(&current) || s.removal_held(&current) || s.cancellation_owners.borrow().has(&launch_id) {
                return done(V::Undef);
            }
            // scheduler.js:1770-1782: resume, retryInPlace (retry or recover in place) or start.
            let kind = task.get("executionKind");
            let name = if kind.is_str("resume") {
                "resume"
            } else if kind.is_str("retry_in_place") || kind.is_str("recover_in_place") {
                "retryInPlace"
            } else {
                "start"
            };
            let method = s.member(&s.executor, name);
            // try, scheduler.js:1766-1784
            let attempt: R<()> = async {
                if !method.is_function() {
                    // scheduler.js:1775-1781: thrown inside the try, so its catch fails the launch.
                    return Err(V::error("Error", format!("executor.{name} is required"), Props::new()));
                }
                let result = wait(s.call_fn(&method, vec![clone_task(&task), control])?).await?; // await scheduler.js:1783
                s.finish_task(launch_id.clone(), lease.clone(), result, "failed").await?; // await scheduler.js:1784
                Ok(())
            }
            .await;
            // catch, scheduler.js:1785-1790
            if let Err(error) = attempt {
                let reason = pol(devryan_scheduler_policy::retry::format_managed_task_failure_reason(&error_view(&error)))?;
                let failed = V::object(vec![("status", V::str("failed")), ("failureReason", V::Str(reason))]);
                s.finish_task(launch_id.clone(), lease.clone(), failed, "failed").await?; // await scheduler.js:1786
            }
            done(V::Undef)
        });
        self.active_launches.borrow_mut().set(id.clone(), launch.clone());
        let remove = |s: Rc<Sched>, id: JsStr| {
            move |_: V| -> R<Resolution<V, V>> {
                s.active_launches.borrow_mut().delete(&id);
                done(V::Undef)
            }
        };
        // scheduler.js:1793 `void launch.then(…, …)`
        let _ = launch.then(remove(self.clone(), id.clone()), remove(self.clone(), id));
        Ok(())
    }

    // -------------------------------------------------------------- the control object

    /// `createTaskControl(taskId, leaseToken)` (scheduler.js:1200-1353): its nine methods, in order.
    fn create_task_control(self: &Rc<Self>, id: JsStr, lease: V) -> V {
        let mut props = Props::new();
        for name in ["reserveNativeJobSegment", "recordNativeJobSegment", "readPriorFailureReason"] {
            props.set(name, V::func(name, move |_| refuse(&format!("the control method {name}"))));
        }
        let (s, task, token) = (self.clone(), id.clone(), lease.clone());
        props.set(
            "reserveNativeJobSegment",
            V::func("reserveNativeJobSegment", move |args| {
                Ok(V::Promise(s.reserve_native_job_segment(
                    task.clone(),
                    token.clone(),
                    args.first().cloned().unwrap_or(V::Undef),
                )))
            }),
        );
        let (s, task, token) = (self.clone(), id.clone(), lease.clone());
        props.set(
            "recordNativeJobSegment",
            V::func("recordNativeJobSegment", move |args| {
                Ok(V::Promise(s.record_native_job_segment(
                    task.clone(),
                    token.clone(),
                    args.first().cloned().unwrap_or(V::Undef),
                    args.get(1).cloned().unwrap_or(V::Undef),
                )))
            }),
        );
        let (s, task, token) = (self.clone(), id.clone(), lease.clone());
        props.set(
            "recordTransportRecovery",
            V::func("recordTransportRecovery", move |args| {
                Ok(V::Promise(s.record_transport_recovery(
                    task.clone(),
                    token.clone(),
                    args.first().cloned().unwrap_or(V::Undef),
                    args.get(1).cloned().unwrap_or(V::Undef),
                )))
            }),
        );
        let (s, task) = (self.clone(), id.clone());
        // readPriorFailureReason keeps its place (scheduler.js:1231), after the two segment methods.
        props.set(
            "readPriorFailureReason",
            V::func("readPriorFailureReason", move |_| Ok(s.read_prior_failure_reason(&task))),
        );
        let (s, task, token) = (self.clone(), id.clone(), lease.clone());
        props.set(
            "setChildSessionId",
            V::func("setChildSessionId", move |args| {
                Ok(V::Promise(s.set_child_session_id(
                    task.clone(),
                    token.clone(),
                    args.first().cloned().unwrap_or(V::Undef),
                )))
            }),
        );
        let (s, task, token) = (self.clone(), id.clone(), lease.clone());
        props.set(
            "assertPrerequisites",
            V::func("assertPrerequisites", move |_| {
                Ok(V::Promise(s.assert_prerequisites_control(task.clone(), token.clone())))
            }),
        );
        let (s, task, token) = (self.clone(), id.clone(), lease.clone());
        props.set(
            "markAccepted",
            V::func("markAccepted", move |_| Ok(V::Promise(s.mark_accepted(task.clone(), token.clone())))),
        );
        let (s, task, token) = (self.clone(), id.clone(), lease.clone());
        props.set(
            "readPrimaryStepBudget",
            V::func("readPrimaryStepBudget", move |_| {
                Ok(V::Promise(s.read_primary_step_budget(task.clone(), token.clone())))
            }),
        );
        let (s, task, token) = (self.clone(), id, lease);
        props.set(
            "recordProgress",
            V::func("recordProgress", move |args| {
                Ok(V::Promise(s.record_progress(
                    task.clone(),
                    token.clone(),
                    args.first().cloned().unwrap_or(V::Undef),
                )))
            }),
        );
        V::from_props(props)
    }

    /// `control.reserveNativeJobSegment(segment)` (scheduler.js:1201-1214).
    fn reserve_native_job_segment(self: &Rc<Self>, id: JsStr, lease: V, segment: V) -> P {
        let s = self.clone();
        async_fn(async move {
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let previous = inner.tasks.borrow().get(&id);
                    let Some(previous) = previous else { return done(V::Bool(false)) };
                    if inner.shut_down.get()
                        || !previous.get("leaseToken").same(&lease)
                        || is_terminal(&previous)
                        || inner.cancellation_owners.borrow().has(&id)
                        || inner.removal_held(&previous)
                    {
                        return done(V::Bool(false));
                    }
                    let segments = previous.get("nativeJobSegments");
                    let message = segment.get("messageID");
                    if let Some(existing) = segments.items().into_iter().find(|row| row.get("messageID").same(&message)) {
                        let same = ["jobID", "notificationID"].iter().all(|key| existing.get(key).same(&segment.get(key)));
                        return done(V::Bool(same));
                    }
                    let mut list = segments.items();
                    list.push(V::object(vec![
                        ("jobID", segment.get("jobID")),
                        ("notificationID", segment.get("notificationID")),
                        ("messageID", message),
                        ("state", V::str("reserved")),
                    ]));
                    let next = with(&previous, vec![("nativeJobSegments", V::array(list))]);
                    pol(devryan_scheduler_policy::leaves::validate_managed_native_job_segments(
                        &tree(&next.get("nativeJobSegments")),
                        &tree(&next.get("executionBackend")),
                    ))?;
                    inner.commit_task_update_locked(previous, next, false).await?; // await scheduler.js:1212
                    done(V::Bool(true))
                }))
            });
            let result = s.run_exclusive(operation)?.await?; // await scheduler.js:1202
            done(result)
        })
    }

    /// `control.recordNativeJobSegment(messageID, state)` (scheduler.js:1215-1228).
    fn record_native_job_segment(self: &Rc<Self>, id: JsStr, lease: V, message: V, state: V) -> P {
        let s = self.clone();
        async_fn(async move {
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let previous = inner.tasks.borrow().get(&id);
                    let Some(previous) = previous else { return done(V::Bool(false)) };
                    if inner.shut_down.get() || !previous.get("leaseToken").same(&lease) || is_terminal(&previous) {
                        return done(V::Bool(false));
                    }
                    let segments = previous.get("nativeJobSegments").items();
                    let Some(current) = segments.iter().find(|row| row.get("messageID").same(&message)) else {
                        return Err(V::error("TypeError", "Native job segment was not reserved", Props::new()));
                    };
                    let from = current.get("state");
                    let allowed: &[&str] = match &from {
                        V::Str(text) if *text == "reserved" => &["prepared", "uncertain", "cancelled"],
                        V::Str(text) if *text == "prepared" => &["accepted", "uncertain", "cancelled"],
                        V::Str(text) if *text == "uncertain" => &["accepted", "cancelled"],
                        V::Str(text) if *text == "accepted" || *text == "cancelled" => &[],
                        _ => refuse("a native job segment in an unknown state (the JavaScript throws reading its allowed list)"),
                    };
                    if !from.same(&state) && !allowed.iter().any(|name| state.is_str(name)) {
                        return Err(V::error("TypeError", "Invalid native job segment transition", Props::new()));
                    }
                    if from.same(&state) {
                        return done(V::Bool(true));
                    }
                    let list = segments
                        .iter()
                        .map(|row| {
                            if row.get("messageID").same(&message) {
                                with(row, vec![("state", state.clone())])
                            } else {
                                row.clone()
                            }
                        })
                        .collect();
                    let next = with(&previous, vec![("nativeJobSegments", V::array(list))]);
                    pol(devryan_scheduler_policy::leaves::validate_managed_native_job_segments(
                        &tree(&next.get("nativeJobSegments")),
                        &tree(&next.get("executionBackend")),
                    ))?;
                    inner.commit_task_update_locked(previous, next, false).await?; // await scheduler.js:1226
                    done(V::Bool(true))
                }))
            });
            let result = s.run_exclusive(operation)?.await?; // await scheduler.js:1216
            done(result)
        })
    }

    /// `control.setChildSessionId(childSessionId)` (scheduler.js:1256-1273).
    /// The control method `recordTransportRecovery(recovery, expectedRevision = 0)` (scheduler.js:1236-1254).
    fn record_transport_recovery(self: &Rc<Self>, id: JsStr, lease: V, recovery: V, expected: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.shut_down.get() {
                return done(V::Bool(false));
            }
            let expected = match expected {
                V::Undef => 0.0,
                V::Num(n) => n,
                _ => refuse("recordTransportRecovery with an expected revision that is no number"),
            };
            let normalized = V::from_tree(&pol(devryan_scheduler_policy::leaves::validate_managed_transport_recovery(&tree(&recovery)))?);
            if normalized.is_nullish() || !normalized.get("revision").same(&V::Num(expected + 1.0)) {
                return Err(V::error("TypeError", "transport recovery requires the next revision".to_string(), Props::new()));
            }
            let (inner, key) = (s.clone(), id.clone());
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let previous = inner.tasks.borrow().get(&key);
                    let Some(previous) = previous else { return done(V::Bool(false)) };
                    let prior = previous.get("transportRecovery");
                    let revision = match prior.get_opt("revision") {
                        V::Undef | V::Null => V::Num(0.0),
                        other => other,
                    };
                    if is_terminal(&previous) || !previous.get("leaseToken").same(&lease) || !revision.same(&V::Num(expected)) {
                        return done(V::Bool(false));
                    }
                    if prior.truthy()
                        && (num(&normalized.get("sameModelAttempts"), "sameModelAttempts") < num(&prior.get("sameModelAttempts"), "sameModelAttempts")
                            || num(&normalized.get("backupAttempts"), "backupAttempts") < num(&prior.get("backupAttempts"), "backupAttempts"))
                    {
                        return Err(V::error(
                            "TypeError",
                            "transport recovery attempts cannot be restored".to_string(),
                            Props::new(),
                        ));
                    }
                    let next = with(&previous, vec![("transportRecovery", normalized)]);
                    inner.commit_task_update_locked(previous, next, true).await?; // await scheduler.js:1252
                    done(V::Bool(true))
                }))
            });
            let value = s.run_exclusive(operation)?.await?; // await scheduler.js:1242
            done(value)
        })
    }

    /// The member `verifyTaskDispatch(taskId, leaseToken)` (scheduler.js:4379-4389): its promise, unawaited.
    fn verify_task_dispatch(self: &Rc<Self>, id: V, lease: V) -> R<P> {
        self.verify_task_lease(id, lease, true, "Managed dispatch has no current task lease")
    }

    /// The member `verifyTaskSettlement(taskId, leaseToken)` (scheduler.js:4430-4442): as verifyTaskDispatch, except
    /// that a cancellation in progress still owns its attempt's settlement.
    fn verify_task_settlement(self: &Rc<Self>, id: V, lease: V) -> R<P> {
        self.verify_task_lease(id, lease, false, "Managed settlement has no current task lease")
    }

    fn verify_task_lease(self: &Rc<Self>, id: V, lease: V, fence_cancellation: bool, message: &'static str) -> R<P> {
        let inner = self.clone();
        let operation: Op = Box::new(move || {
            let key = if matches!(id, V::Str(_)) { Some(js_str(&id)) } else { None };
            let task = key.as_ref().and_then(|key| inner.tasks.borrow().get(key));
            let busy = fence_cancellation
                && key
                    .as_ref()
                    .is_some_and(|key| inner.cancellation_promises.borrow().has(key) || inner.cancellation_owners.borrow().has(key));
            let valid = task.as_ref().is_some_and(|task| {
                task.get("owner").is_str("devryan")
                    && lease.truthy()
                    && task.get("leaseToken").same(&lease)
                    && (task.get("status").is_str("starting") || task.get("status").is_str("running"))
            });
            let held = task.as_ref().is_some_and(|task| inner.removal_held(task));
            if !inner.initialized.get() || inner.shut_down.get() || held || busy || !valid {
                return Err(inner.error("native_managed_task_lease_invalid", message.into()));
            }
            Ok(jobs::value(clone_task(&task.expect("checked"))))
        });
        self.run_exclusive(operation)
    }

    fn set_child_session_id(self: &Rc<Self>, id: JsStr, lease: V, child: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.shut_down.get() {
                return done(V::Bool(false));
            }
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let previous = inner.tasks.borrow().get(&id);
                    let Some(previous) = previous else { return done(V::Bool(false)) };
                    if is_terminal(&previous) || !previous.get("leaseToken").same(&lease) {
                        return done(V::Bool(false));
                    }
                    let owned = previous.get("childSessionId");
                    if owned.truthy() && !owned.same(&child) {
                        return Err(inner.error("child_session_conflict", format!("task {} already owns child session {}", id, js_str(&owned))));
                    }
                    if owned.same(&child) {
                        return done(V::Bool(true));
                    }
                    let next = with(&previous, vec![("childSessionId", child)]);
                    inner.commit_task_update_locked(previous, next, true).await?; // await scheduler.js:1270
                    done(V::Bool(true))
                }))
            });
            let result = s.run_exclusive(operation)?.await?; // await scheduler.js:1258
            done(result)
        })
    }

    /// `control.markAccepted()` (scheduler.js:1284-1301).
    fn mark_accepted(self: &Rc<Self>, id: JsStr, lease: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.shut_down.get() {
                return done(V::Bool(false));
            }
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let previous = inner.tasks.borrow().get(&id);
                    let Some(previous) = previous else { return done(V::Bool(false)) };
                    if !previous.get("leaseToken").same(&lease) {
                        return done(V::Bool(false));
                    }
                    if previous.get("status").is_str("running") {
                        return done(V::Bool(true));
                    }
                    if is_terminal(&previous) {
                        return done(V::Bool(false));
                    }
                    if !previous.get("status").is_str("starting") {
                        return Err(inner.error(
                            "invalid_acceptance_state",
                            format!("task {} cannot record provider acceptance from {}", id, js_str(&previous.get("status"))),
                        ));
                    }
                    let next = with(&previous, vec![("status", V::str("running"))]);
                    inner.commit_task_update_locked(previous, next, true).await?; // await scheduler.js:1298
                    inner.clear_starting_lease(&id)?;
                    done(V::Bool(true))
                }))
            });
            let result = s.run_exclusive(operation)?.await?; // await scheduler.js:1286
            done(result)
        })
    }
}

/// What `prompt.toLowerCase()` (scheduler.js:183) leaves for the two replacements after it, one byte per UTF-16 unit
/// (two for U+0130), with nothing guessed. Everything outside `[a-z0-9]` becomes a space in the end
/// (`/[^a-z0-9]+/g`), so a unit needs only its class: an ASCII unit lowercased; the only two code points outside ASCII
/// whose lowercase holds ASCII `[a-z0-9]`, KELVIN SIGN U+212A (`k`) and U+0130 (`i` and U+0307, SpecialCasing), as
/// such (checked over every code point on Bun's JavaScriptCore and Electron's V8: X3b-2); the line terminators of `^`
/// under `m` (U+2028, U+2029) as `\n`; the rest of `\s` (U+00A0, U+1680, U+2000-U+200A, U+202F, U+205F, U+3000,
/// U+FEFF) as a space; any other unit (a lone or paired surrogate among them) as 0x01, which is neither `\s`, `:` nor
/// `[a-z0-9]`. No case mapping turns a unit into whitespace or a line terminator.
fn lowercase_classes(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.len());
    for unit in units {
        match *unit {
            0..=0x7f => out.push((*unit as u8).to_ascii_lowercase()),
            0x212a => out.push(b'k'),
            0x0130 => out.extend_from_slice(&[b'i', 0x01]),
            0x2028 | 0x2029 => out.push(b'\n'),
            0x00a0 | 0x1680 | 0x2000..=0x200a | 0x202f | 0x205f | 0x3000 | 0xfeff => out.push(b' '),
            _ => out.push(0x01),
        }
    }
    out
}

/// `dispatchFingerprint(input)` (scheduler.js:180-196).
fn dispatch_fingerprint(input: &V) -> Option<JsStr> {
    let prompt = match input.get("prompt") {
        V::Str(text) => text,
        _ => JsStr::from(""),
    };
    let lower = lowercase_classes(prompt.units());
    let stripped = strip_scaffolding(&lower);
    // `.replace(/[^a-z0-9]+/g, ' ')`
    let mut normalized: Vec<u8> = Vec::new();
    let mut run = false;
    for byte in stripped {
        if byte.is_ascii_lowercase() || byte.is_ascii_digit() {
            normalized.push(byte);
            run = false;
        } else if !run {
            normalized.push(b' ');
            run = true;
        }
    }
    // `.trim()`: only spaces remain outside [a-z0-9].
    let text = String::from_utf8(normalized).unwrap_or_default();
    let text = text.trim_matches(' ');
    if text.is_empty() {
        return None;
    }
    let part = |key: &str| {
        let value = input.get(key);
        if value.is_nullish() { JsStr::from("") } else { js_str(&value) }
    };
    let checks = input.get("requiredChecks");
    let checks = if checks.is_nullish() { V::array(Vec::new()) } else { checks };
    let checks = match devryan_scheduler_policy::jsv::stringify(&tree(&checks)) {
        Ok(Some(bytes)) => JsStr::from(String::from_utf8_lossy(&bytes).into_owned()),
        Ok(None) => JsStr::from(""),
        Err(_) => refuse("a fingerprint whose requiredChecks do not stringify"),
    };
    let mut out = JsStr::from("");
    for (index, item) in [
        part("rootSessionId"),
        part("dispatchObjectiveId"),
        part("directory"),
        part("agent"),
        JsStr::from(text),
        checks,
    ]
    .iter()
    .enumerate()
    {
        if index > 0 {
            out.push_units(&[0]);
        }
        out.push_units(item.units());
    }
    Some(out)
}

/// `.replace(/^\s*(?:find|scope|goal|task|context|deliverable|report|return)\s*:/gm, ' ')` on ASCII text.
fn strip_scaffolding(text: &[u8]) -> Vec<u8> {
    const WORDS: [&[u8]; 8] = [b"find", b"scope", b"goal", b"task", b"context", b"deliverable", b"report", b"return"];
    let space = |byte: u8| matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r');
    let line_start = |at: usize| at == 0 || matches!(text[at - 1], b'\n' | b'\r');
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if line_start(at) {
            let mut cursor = at;
            while cursor < text.len() && space(text[cursor]) {
                cursor += 1;
            }
            let mut matched = None;
            for word in WORDS {
                if text[cursor..].starts_with(word) {
                    let mut end = cursor + word.len();
                    while end < text.len() && space(text[end]) {
                        end += 1;
                    }
                    if end < text.len() && text[end] == b':' {
                        matched = Some(end + 1);
                    }
                    break;
                }
            }
            if let Some(end) = matched {
                out.push(b' ');
                at = end;
                continue;
            }
        }
        out.push(text[at]);
        at += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The normalisation of `dispatchFingerprint` (lowercase, scaffolding, non-alphanumerics, trim), against
    /// what Node gives for the same prompts.
    #[test]
    fn fingerprint_normalisation_is_the_javascript() {
        let normalise = |prompt: &str| {
            let lower: Vec<u8> = prompt.bytes().map(|byte| byte.to_ascii_lowercase()).collect();
            let mut out = String::new();
            let mut run = false;
            for byte in strip_scaffolding(&lower) {
                if byte.is_ascii_lowercase() || byte.is_ascii_digit() {
                    out.push(byte as char);
                    run = false;
                } else if !run {
                    out.push(' ');
                    run = true;
                }
            }
            out.trim_matches(' ').to_owned()
        };
        for (prompt, expected) in [
            ("Perform fan-1.", "perform fan 1"),
            ("Task: Do X\nREPORT : y\n\n  goal:z", "do x y z"),
            ("returnx: no\nreturn:", "returnx no"),
            ("  \n\nFind: a", "a"),
            ("scope\t:b:c", "b c"),
            ("", ""),
            ("...", ""),
            ("Deliverable:\r\ncontext   :   q", "q"),
        ] {
            assert_eq!(normalise(prompt), expected, "{prompt:?}");
        }
    }

    /// The engine-dependent `finally` (OD3), measured as the engines measure it: on one settled promise, a
    /// `then` and a `finally(() => {}).then(…)`, with a microtask counter spinning. The same program in
    /// JavaScript gives a lag of 3 on Node (the finally's three jobs, the specification's) and 1 on Bun.
    #[test]
    fn finally_takes_three_jobs_under_v8_and_one_under_javascriptcore() {
        let queues = jobs::Jobs::new(Rc::new(|| {}));
        jobs::install(queues.clone());
        let lag = |engine: Engine| -> i64 {
            set_engine(engine);
            let tick = Rc::new(Cell::new(0_i64));
            fn spin(tick: Rc<Cell<i64>>) {
                if tick.get() < 20 {
                    tick.set(tick.get() + 1);
                    jobs::queue_microtask(move || spin(tick));
                }
            }
            let settled: P = jobs::value(V::Undef);
            let (by_then, by_finally) = (Rc::new(Cell::new(-1_i64)), Rc::new(Cell::new(-1_i64)));
            let (t, at) = (tick.clone(), by_then.clone());
            let _ = settled.then_ok(move |_| {
                at.set(t.get());
                done(V::Undef)
            });
            let (t, at) = (tick.clone(), by_finally.clone());
            let _ = finally_by_engine(&settled, || {}).then_ok(move |_| {
                at.set(t.get());
                done(V::Undef)
            });
            spin(tick);
            jobs::checkpoint();
            set_engine(Engine::V8);
            by_finally.get() - by_then.get()
        };
        assert_eq!(lag(Engine::V8), 3);
        assert_eq!(lag(Engine::JavaScriptCore), 1);
    }

    #[test]
    fn math_max_and_min_keep_the_sign_of_zero_and_nan() {
        assert!(js_max(0.0, -0.0).is_sign_positive());
        assert!(js_max(-0.0, -0.0).is_sign_negative());
        assert!(js_min(0.0, -0.0).is_sign_negative());
        assert!(js_max(1.0, f64::NAN).is_nan());
        assert_eq!(js_min(3.0, f64::INFINITY), 3.0);
    }

    #[test]
    fn a_map_keeps_insertion_order_and_moves_a_key_set_again_after_a_delete() {
        let mut map: OMap<f64> = OMap::default();
        for (key, value) in [("a", 1.0), ("b", 2.0), ("c", 3.0)] {
            map.set(JsStr::from(key), value);
        }
        map.set(JsStr::from("a"), 4.0);
        assert_eq!(map.values(), vec![4.0, 2.0, 3.0]);
        assert!(map.delete(&JsStr::from("a")));
        map.set(JsStr::from("a"), 5.0);
        assert_eq!(map.values(), vec![2.0, 3.0, 5.0]);
        assert_eq!(map.len(), 3);
    }

    /// cloneTask copies canonicalRefs and the nested records; a spread shares them.
    #[test]
    fn clone_task_copies_what_the_javascript_copies() {
        let refs = V::array(vec![V::object(vec![("path", V::str("a"))])]);
        let reason = V::object(vec![("kind", V::str("capacity"))]);
        let task = V::object(vec![
            ("taskId", V::str("dvr_task_1")),
            ("canonicalRefs", refs.clone()),
            ("waitingReason", reason.clone()),
        ]);
        let cloned = clone_task(&task);
        assert!(!cloned.get("canonicalRefs").same(&refs));
        assert!(!cloned.get("canonicalRefs").items()[0].same(&refs.items()[0]));
        assert!(!cloned.get("waitingReason").same(&reason));
        assert!(matches!(cloned.get("transportRecovery"), V::Null));
        let spread = with(&task, vec![("status", V::str("starting"))]);
        assert!(spread.get("canonicalRefs").same(&refs));
        assert!(spread.get("waitingReason").same(&reason));
        let keys: Vec<String> = cloned.entries().iter().map(|(key, _)| key.to_string_lossy()).collect();
        assert_eq!(keys, ["taskId", "canonicalRefs", "waitingReason", "transportRecovery"]);
    }
}
