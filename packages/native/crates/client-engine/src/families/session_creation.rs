//! `packages/ui/src/sync/session-creation.ts` (family `session-creation`, package C6): the single session creation
//! attempt. A zustand store of attempts persisted to storage (the storage and the signed-in principal are ports), two
//! module bindings beside it (`runtimePrincipal`, `recentTimings`), and `runSessionCreation`, an async function: a
//! deadline timer whose callback aborts an `AbortController`, the caller's `dispatch` (an injected port answered with a
//! promise, which a `settle` input settles) raced against the signal by `waitForCreationStep` (`new Promise` reacting
//! to the request and listening for `abort`), a 250 ms restart sleep, and the errors it builds.
//!
//! `runSessionCreation` is one task (`promise::async_call`); each `await` is one `promise::await_value`, whose
//! continuation runs the code after it, with the `try`/`catch`/`finally` around it applied to that continuation's
//! completion (`guarded`), so every throw, return and resumption happens in the job JavaScript gives it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{
    Js, Kind, Obj, Props, Value, add, get, get_opt, has_property, json_parse, json_stringify, math_max, member, own_entries, s, spread, strict_equals,
    to_number, to_primitive_number, to_property_key, to_string, truthy, type_of,
};
use crate::plant;
use crate::promise::{self, Flow, Outcome};
use crate::signal;

use super::store::{Callable, Core, StoreFamily, Unit, record};
use super::{Injected, arg};

pub const SESSION_CREATION_DEADLINE_MS: f64 = 120_000.0;
pub const PRE_CREATION_RESTART: &str = "session_create_restart_rejected";
pub const UNKNOWN_CREATION_OUTCOME: &str = "session_create_outcome_unknown";
const STORAGE_KEY: &str = "devryan_session_creation_attempts";
const PHASES: [&str; 5] = ["preparing", "creating", "unknown", "failed", "created"];

/// The module's function exports besides the store, in module order.
pub const EXPORTS: &[&str] = &[
    "restoredAttempts",
    "beginCreationAttempt",
    "updateCreationAttempt",
    "updateFailedCreationAttempt",
    "forgetCreationAttempt",
    "isSafeCreationRestart",
    "isUnknownCreationError",
    "waitForCreationStep",
    "runSessionCreation",
    "markCreationTiming",
    "getCreationTimings",
];

/// The family's exports as the runner lists them: the store first.
pub const FAMILY_EXPORTS: &[&str] = &[
    "useSessionCreationStore",
    "restoredAttempts",
    "beginCreationAttempt",
    "updateCreationAttempt",
    "updateFailedCreationAttempt",
    "forgetCreationAttempt",
    "isSafeCreationRestart",
    "isUnknownCreationError",
    "waitForCreationStep",
    "runSessionCreation",
    "markCreationTiming",
    "getCreationTimings",
];

/// The storage and the signed-in principal (`stores/utils/safeStorage.ts`).
pub const PORTS: &[&str] = &["getSafeStorage", "getStoragePrincipal"];

/// The caller's create request (the argument itself) and its two callbacks (members of the options).
pub const INJECTED: &[Injected] = &[
    Injected {
        entry: "runSessionCreation",
        member: None,
        arg: 0,
        key: None,
        name: "dispatch",
        only_function: false,
        collections: false,
    },
    Injected {
        entry: "runSessionCreation",
        member: None,
        arg: 1,
        key: Some("onDispatch"),
        name: "onDispatch",
        only_function: false,
        collections: false,
    },
    Injected {
        entry: "runSessionCreation",
        member: None,
        arg: 1,
        key: Some("onLateSuccess"),
        name: "onLateSuccess",
        only_function: false,
        collections: false,
    },
];

/// The module: `let runtimePrincipal`, `const recentTimings = []`.
pub struct SessionCreation {
    principal: Value,
    timings: Obj,
}

/// `Object.assign(new Error(message), members)`, a `cause` among them the error's own (as the codec writes it).
fn built_error(message: &str, members: &[(&str, Value)], cause: Option<Value>) -> Value {
    let mut props = Props::default();
    for (key, value) in members {
        props.set(s(key), value.clone());
    }
    Value::Object(Obj::new(
        Kind::Error {
            class: s("Error"),
            name: s("Error"),
            message: s(message),
            cause,
        },
        props,
    ))
}

/// `base[key]` for a computed key (`ToPropertyKey(key)`), the engine's TypeError on `null` and `undefined`.
fn computed(base: &Value, key: &Value, expression: &str) -> Js {
    let key = to_property_key(key)?;
    member(base, &key).ok_or_else(|| crate::js::not_an_object(base, expression))
}

/// `isSafeCreationRestart(error)`.
pub fn is_safe_creation_restart(error: &Value) -> Js<bool> {
    let Value::Object(object) = error else { return Ok(false) };
    if type_of(error) != "object" || !has_property(object, &s("code")) {
        return Ok(false);
    }
    if !get(error, "code", "error.code")?.is_str(PRE_CREATION_RESTART) {
        return Ok(false);
    }
    if plant::on("session-creation-restart-ignores-retryable") {
        return Ok(true);
    }
    Ok(!has_property(object, &s("retryable")) || !strict_equals(&get(error, "retryable", "error.retryable")?, &Value::Bool(false)))
}

/// `isUnknownCreationError(error)`.
pub fn is_unknown_creation_error(error: &Value) -> Js<bool> {
    if truthy(error) && type_of(error) == "object" {
        let code = get(error, "code", "details.code")?;
        if code.is_str(UNKNOWN_CREATION_OUTCOME) {
            return Ok(true);
        }
        if is_safe_creation_restart(error)? || get(error, "code", "details.code")?.is_str("identity_unavailable") {
            return Ok(false);
        }
        let status = get(error, "status", "details.status")?;
        if let Value::Number(number) = status {
            let upper = if plant::on("session-creation-5xx-confirmed") { 600.0 } else { 500.0 };
            if number >= 400.0 && number < upper {
                return Ok(false);
            }
        }
        if strict_equals(&get(error, "retryable", "details.retryable")?, &Value::Bool(false)) && truthy(&get(error, "code", "details.code")?) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `restoredAttempts()`: the attempts stored under the principal's namespace, their phases mapped for a reload; any
/// throw (the storage's, `JSON.parse`'s) gives `{}`.
fn restored_attempts(ctx: &mut Ctx<'_>) -> Js {
    let result = (|| -> Js {
        let storage = ctx.port("getSafeStorage", &[])?;
        let get_item = ctx.member(&storage, "getItem", "getSafeStorage().getItem")?;
        let stored = ctx.call(&get_item, &[Value::str(STORAGE_KEY)], "getSafeStorage().getItem")?;
        let text = if truthy(&stored) { stored } else { Value::str("[]") };
        let value = json_parse(&to_string(&text)?)?;
        let Some(items) = value.as_object().filter(|object| object.is_array()).and_then(Obj::present_elements) else {
            return Ok(record(&[]));
        };
        let mut props = Props::default();
        for item in items {
            if !truthy(&item) || type_of(&item) != "object" {
                continue;
            }
            let (id, draft_id, started_at) = (
                get(&item, "id", "entry.id")?,
                get(&item, "draftId", "entry.draftId")?,
                get(&item, "startedAt", "entry.startedAt")?,
            );
            if type_of(&id) != "string" || type_of(&draft_id) != "string" || type_of(&started_at) != "number" {
                continue;
            }
            let phase = get(&item, "phase", "entry.phase")?;
            let key = if truthy(&phase) { phase.clone() } else { Value::str("") };
            if !PHASES.iter().any(|known| key.is_str(known)) {
                continue;
            }
            let mapped = if phase.is_str("preparing") {
                Value::str("failed")
            } else if phase.is_str("creating") && !plant::on("session-creation-creating-restored-as-is") {
                Value::str("unknown")
            } else {
                phase
            };
            let mut members = vec![("id", id), ("draftId", draft_id.clone()), ("startedAt", started_at), ("phase", mapped)];
            let hint = get(&item, "directoryHint", "entry.directoryHint")?;
            if type_of(&hint) == "string" {
                members.push(("directoryHint", get(&item, "directoryHint", "entry.directoryHint")?));
            }
            let session = get(&item, "sessionId", "entry.sessionId")?;
            if type_of(&session) == "string" {
                members.push(("sessionId", get(&item, "sessionId", "entry.sessionId")?));
            }
            props.set(to_property_key(&draft_id)?, record(&members));
        }
        Ok(Value::Object(Obj::new(Kind::Object(crate::js::Proto::Object), props)))
    })();
    match result {
        Err(_) if !ctx.halted() => Ok(record(&[])),
        other => other,
    }
}

impl SessionCreation {
    /// `ensureCreationPrincipal()`.
    fn ensure_principal(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        let principal = ctx.port("getStoragePrincipal", &[])?;
        if strict_equals(&principal, &unit.family.principal) || plant::on("session-creation-principal-change-ignored") {
            return Ok(());
        }
        unit.family.principal = principal;
        let attempts = restored_attempts(ctx)?;
        unit.core.set(ctx, record(&[("attempts", attempts)]), &Value::Undefined)
    }

    /// `persistAttempts()`: the durable markers of every attempt written as JSON under the storage key.
    fn persist(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        if plant::on("session-creation-persist-skipped") {
            return Ok(());
        }
        let attempts = get(&unit.core.state(), "attempts", "useSessionCreationStore.getState().attempts")?;
        let values: Vec<Value> = match &attempts {
            Value::Undefined | Value::Null => return Err(crate::js::not_an_object(&attempts, "Object.values(...)")),
            Value::Object(object) => own_entries(object).into_iter().map(|(_, value)| value).collect(),
            _ => Vec::new(),
        };
        let mut markers = Vec::with_capacity(values.len());
        for attempt in values {
            let read = |key: &str| get(&attempt, key, &format!("attempt.{key}"));
            markers.push(record(&[
                ("id", read("id")?),
                ("draftId", read("draftId")?),
                ("phase", read("phase")?),
                ("startedAt", read("startedAt")?),
                ("sessionId", read("sessionId")?),
                ("directoryHint", read("directoryHint")?),
            ]));
        }
        let storage = ctx.port("getSafeStorage", &[])?;
        let set_item = ctx.member(&storage, "setItem", "getSafeStorage().setItem")?;
        let text = json_stringify(&Value::Object(Obj::array(markers)))?.map_or(Value::Undefined, Value::String);
        ctx.call(&set_item, &[Value::str(STORAGE_KEY), text], "getSafeStorage().setItem")?;
        Ok(())
    }

    /// `markCreationTiming(attemptId, mark, sessionId)`: a timing mark kept (the last 300), and a performance mark of
    /// the platform (no observable of the recording's).
    fn mark_timing(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, attempt: Value, mark: Value, session: Value) -> Js<()> {
        let at = ctx.date_now()?;
        let mut members = vec![("attemptId", attempt), ("mark", mark.clone()), ("at", at)];
        if truthy(&session) {
            members.push(("sessionId", session));
        }
        let entry = record(&members);
        let mut items = unit.family.timings.present_elements().unwrap_or_default();
        items.push(entry);
        let limit = if plant::on("session-creation-timings-unbounded") { usize::MAX } else { 300 };
        if items.len() > limit {
            items.remove(0);
        }
        unit.family.timings.set_elements(items);
        // `devryan.session-create.${mark}`: the template's ToString is the only part that can throw.
        to_string(&mark)?;
        Ok(())
    }

    /// `beginCreationAttempt(snapshot)`.
    fn begin(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, snapshot: &Value) -> Js {
        Self::ensure_principal(unit, ctx)?;
        let attempts = get(&unit.core.state(), "attempts", "useSessionCreationStore.getState().attempts")?;
        let draft = get(snapshot, "draftId", "snapshot.draftId")?;
        let previous = computed(&attempts, &draft, "useSessionCreationStore.getState().attempts[snapshot.draftId]")?;
        if truthy(&previous) && !get(&previous, "phase", "previous.phase")?.is_str("failed") && !plant::on("session-creation-duplicate-allowed") {
            return Err(built_error(
                "A session may already exist. Confirm “Retry as new session” before creating another.",
                &[("code", Value::str(UNKNOWN_CREATION_OUTCOME)), ("retryable", Value::Bool(false))],
                None,
            ));
        }
        let id = ctx.draw("crypto.randomUUID")?;
        let draft_id = get(snapshot, "draftId", "snapshot.draftId")?;
        let started_at = ctx.date_now()?;
        let copy = match snapshot {
            Value::Undefined | Value::Null => record(&[]),
            other => Value::Object(spread(other)),
        };
        let files = get(snapshot, "attachments", "snapshot.attachments")?;
        let attachments = if truthy(&files) {
            let Some(list) = files.as_object().filter(|object| object.is_array()).and_then(Obj::elements) else {
                return Err(ctx.refuse("snapshot.attachments.map on something that is no array, which no recorded case takes".into()));
            };
            let copies: Vec<Value> = list?.iter().map(|file| Value::Object(spread(file))).collect();
            Value::Object(Obj::array(copies))
        } else {
            Value::Undefined
        };
        if let Value::Object(object) = &copy {
            crate::js::set(object, s("attachments"), attachments);
        }
        let attempt = record(&[
            ("id", id.clone()),
            ("draftId", draft_id),
            ("startedAt", started_at),
            ("phase", Value::str("preparing")),
            ("snapshot", copy),
        ]);
        let key = get(&attempt, "draftId", "attempt.draftId")?;
        let made = attempt.clone();
        unit.core.update(ctx, |state| {
            let mut props = Props::default();
            crate::js::spread_into(&mut props, &get(state, "attempts", "state.attempts")?);
            props.set(to_property_key(&key)?, made);
            Ok(record(&[("attempts", Value::Object(Obj::new(Kind::Object(crate::js::Proto::Object), props)))]))
        })?;
        Self::persist(unit, ctx)?;
        if !plant::on("session-creation-submit-unmarked") {
            Self::mark_timing(unit, ctx, id, Value::str("submit"), Value::Undefined)?;
        }
        Ok(attempt)
    }

    /// `updateCreationAttempt(attempt, patch)`: only the attempt still current for its draft is changed.
    fn update(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, attempt: &Value, patch: &Value) -> Js {
        Self::ensure_principal(unit, ctx)?;
        let attempts = get(&unit.core.state(), "attempts", "useSessionCreationStore.getState().attempts")?;
        let draft = get(attempt, "draftId", "attempt.draftId")?;
        let current = computed(&attempts, &draft, "useSessionCreationStore.getState().attempts[attempt.draftId]")?;
        let current_id = get_opt(&current, "id");
        if !strict_equals(&current_id, &get(attempt, "id", "attempt.id")?) && !plant::on("session-creation-late-update-applied") {
            return Ok(Value::Undefined);
        }
        let (attempt, patch) = (attempt.clone(), patch.clone());
        unit.core.update(ctx, move |state| {
            let mut props = Props::default();
            crate::js::spread_into(&mut props, &get(state, "attempts", "state.attempts")?);
            let key = to_property_key(&get(&attempt, "draftId", "attempt.draftId")?)?;
            let mut merged = Props::default();
            crate::js::spread_into(&mut merged, &current);
            crate::js::spread_into(&mut merged, &patch);
            props.set(key, Value::Object(Obj::new(Kind::Object(crate::js::Proto::Object), merged)));
            Ok(record(&[("attempts", Value::Object(Obj::new(Kind::Object(crate::js::Proto::Object), props)))]))
        })?;
        Self::persist(unit, ctx)?;
        Ok(Value::Undefined)
    }

    /// `updateFailedCreationAttempt(attempt, error)`.
    fn update_failed(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, attempt: &Value, error: &Value) -> Js {
        Self::ensure_principal(unit, ctx)?;
        let attempts = get(&unit.core.state(), "attempts", "useSessionCreationStore.getState().attempts")?;
        let draft = get(attempt, "draftId", "attempt.draftId")?;
        let current = computed(&attempts, &draft, "useSessionCreationStore.getState().attempts[attempt.draftId]")?;
        if !strict_equals(&get_opt(&current, "id"), &get(attempt, "id", "attempt.id")?) || get(&current, "phase", "current.phase")?.is_str("created") {
            return Ok(Value::Undefined);
        }
        let unknown = get(&current, "phase", "current.phase")?.is_str("creating") && is_unknown_creation_error(error)?;
        let phase = if unknown { "unknown" } else { "failed" };
        Self::update(unit, ctx, attempt, &record(&[("phase", Value::str(phase))]))
    }

    /// `forgetCreationAttempt(draftId, attemptId)`.
    fn forget(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, draft: &Value, attempt_id: &Value) -> Js {
        Self::ensure_principal(unit, ctx)?;
        let state = unit.core.state();
        let attempts = get(&state, "attempts", "state.attempts")?;
        let known = computed(&attempts, draft, "state.attempts[draftId]")?;
        if !strict_equals(&get_opt(&known, "id"), attempt_id) {
            return Ok(Value::Undefined);
        }
        let copy = match &attempts {
            Value::Undefined | Value::Null => Obj::object(),
            other => spread(other),
        };
        if !plant::on("session-creation-forget-kept") {
            crate::js::delete(&copy, &to_property_key(draft)?);
        }
        unit.core.set(ctx, record(&[("attempts", Value::Object(copy))]), &Value::Undefined)?;
        Self::persist(unit, ctx)?;
        Ok(Value::Undefined)
    }
}

// ---------------------------------------------------------------- runSessionCreation

/// What `runSessionCreation`'s body keeps across its awaits.
struct Run {
    task: Obj,
    dispatch: Value,
    options: Value,
    deadline: Obj,
    signal: Obj,
    timer: Value,
    dispatched: Cell<bool>,
    waiting_for_late_result: Cell<bool>,
}

/// `waitForCreationStep(promise, signal)`: a promise settled by the step's own outcome, or rejected with the signal's
/// reason when it aborts first; the `abort` listener removed either way.
pub fn wait_for_creation_step(ctx: &mut Ctx<'_>, step: &Value, signal: &Value) -> Js<Obj> {
    let Some(signal) = signal::as_signal(signal) else {
        return Err(ctx.refuse("waitForCreationStep with something that is no AbortSignal, which no recorded case passes".into()));
    };
    let step = step.clone();
    promise::construct(ctx, move |ctx, resolve_fn, reject_fn| {
        let listener: Rc<RefCell<Value>> = Rc::new(RefCell::new(Value::Undefined));
        let (target, slot, reject) = (signal.clone(), listener.clone(), reject_fn.clone());
        let aborted = promise::closure(
            "aborted",
            Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
                // `cleanup(); reject(signal.reason ?? new DOMException('Aborted', 'AbortError'))`
                signal::remove_listener(&target, &slot.borrow());
                let reason = signal::reason(&target);
                let reason = if reason.is_nullish() || plant::on("session-creation-abort-reason-default") {
                    signal::dom_exception("Aborted", "AbortError")
                } else {
                    reason
                };
                ctx.call(&reject, &[reason], "reject")
            }),
        );
        *listener.borrow_mut() = aborted.clone();
        if signal::aborted(&signal) {
            ctx.call(&aborted, &[], "aborted")?;
            return Ok(());
        }
        signal::add_listener(&signal, aborted.clone(), true);
        let Some(request) = promise::as_promise(&step) else {
            return match member(&step, &s("then")) {
                Some(Value::Object(then)) if then.is_function() => Err(ctx.refuse("a step whose then is code this engine does not have".into())),
                _ => Err(crate::js::error("TypeError", "client-engine: promise.then is not a function")),
            };
        };
        let (on_target, on_listener, off_target, off_listener) = (signal.clone(), aborted.clone(), signal.clone(), aborted);
        let _ = promise::then(
            ctx.jobs(),
            &request,
            Some(Box::new(move |ctx: &mut Ctx<'_>, value: Value| {
                signal::remove_listener(&on_target, &on_listener);
                ctx.call(&resolve_fn, &[value], "resolve")
            })),
            Some(Box::new(move |ctx: &mut Ctx<'_>, error: Value| {
                signal::remove_listener(&off_target, &off_listener);
                ctx.call(&reject_fn, &[error], "reject")
            })),
        );
        Ok(())
    })
}

/// The `try` block's completion with the outer `catch` and `finally` applied (a suspension passes through: the
/// continuation that resumes the task applies them to its own completion).
fn guarded(ctx: &mut Ctx<'_>, run: &Rc<Run>, completion: Js<Flow>) -> Js<Flow> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    let completion = match completion {
        Ok(Flow::Suspended) => return Ok(Flow::Suspended),
        Ok(flow) => Ok(flow),
        // What the catch throws, or what it threw reading the error: the finally runs either way.
        Err(error) => Err(outer_catch(run, error).unwrap_or_else(|thrown| thrown)),
    };
    // finally { if (!waitingForLateResult) clearTimeout(timer) }
    if !run.waiting_for_late_result.get() && !plant::on("session-creation-timer-kept") {
        ctx.clear_timer(&run.timer)?;
    }
    completion
}

/// The outer `catch (error)`: what it throws (`Ok`) instead of the error, or an error of its own reading (`Err`).
fn outer_catch(run: &Run, error: Value) -> Js<Value> {
    if run.dispatched.get() && is_unknown_creation_error(&error)? {
        return Ok(built_error(
            "Session creation outcome is unknown. A session may already exist; your draft is retained.",
            &[("code", Value::str(UNKNOWN_CREATION_OUTCOME)), ("retryable", Value::Bool(false))],
            Some(error),
        ));
    }
    if !run.dispatched.get() {
        return Ok(built_error(
            "Session creation stopped before dispatch; your draft is retained.",
            &[("code", Value::str("session_create_not_dispatched")), ("retryable", Value::Bool(false))],
            Some(error),
        ));
    }
    Ok(error)
}

/// One turn of the `for (;;)` inside the `try`: the dispatch, its late-result observer, and the await of the step.
fn attempt(ctx: &mut Ctx<'_>, run: &Rc<Run>) -> Js<Flow> {
    signal::throw_if_aborted(&run.signal)?;
    let on_dispatch = get(&run.options, "onDispatch", "options.onDispatch")?;
    if !on_dispatch.is_nullish() {
        ctx.call(&on_dispatch, &[], "options.onDispatch")?;
    }
    run.dispatched.set(true);
    let request = ctx.call(&run.dispatch, &[Value::Object(run.deadline.clone())], "dispatch")?;
    let abandoned = Rc::new(Cell::new(false));
    let Some(made) = promise::as_promise(&request) else {
        return match member(&request, &s("then")) {
            Some(Value::Object(then)) if then.is_function() => Err(ctx.refuse("a dispatch answer whose then is code this engine does not have".into())),
            _ => Err(crate::js::not_an_object(&Value::Undefined, "request.then(...)")),
        };
    };
    let (late, late_run, rejected, rejected_run) = (abandoned.clone(), run.clone(), abandoned.clone(), run.clone());
    let _ = promise::then(
        ctx.jobs(),
        &made,
        Some(Box::new(move |ctx: &mut Ctx<'_>, value: Value| {
            if late.get() {
                ctx.clear_timer(&late_run.timer)?;
                let on_late = get(&late_run.options, "onLateSuccess", "options.onLateSuccess")?;
                if !on_late.is_nullish() {
                    ctx.call(&on_late, &[value], "options.onLateSuccess")?;
                }
            }
            Ok(Value::Undefined)
        })),
        Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| {
            if rejected.get() {
                ctx.clear_timer(&rejected_run.timer)?;
            }
            Ok(Value::Undefined)
        })),
    );
    let waiting = wait_for_creation_step(ctx, &request, &Value::Object(run.signal.clone()))?;
    if plant::on("session-creation-return-without-await") {
        // The planted difference: `return waitForCreationStep(...)` (the await merged into the return): the catch
        // never sees its rejection and the finally runs at once.
        return Ok(Flow::Return(Value::Object(waiting)));
    }
    let (resumed, task) = (run.clone(), run.task.clone());
    // try { return await waitForCreationStep(request, signal) } catch (error) { ... }
    promise::await_value(ctx, &task, Value::Object(waiting), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let completion = match outcome {
            Ok(value) => Ok(Flow::Return(value)),
            Err(error) => restart(ctx, &resumed, &abandoned, error),
        };
        guarded(ctx, &resumed, completion)
    })
}

/// The inner `catch (error)`: an abandoned request waits for its late result; only a pre-creation restart rejection
/// dispatches again, after a 250 ms sleep raced against the signal.
fn restart(ctx: &mut Ctx<'_>, run: &Rc<Run>, abandoned: &Rc<Cell<bool>>, error: Value) -> Js<Flow> {
    abandoned.set(signal::aborted(&run.signal));
    run.waiting_for_late_result.set(abandoned.get());
    if !is_safe_creation_restart(&error)? {
        return Err(error);
    }
    run.dispatched.set(false);
    let delay = if plant::on("session-creation-restart-delay-late") { 251.0 } else { 250.0 };
    let sleep = promise::construct(ctx, move |ctx, resolve_fn, _| {
        ctx.set_timer(&resolve_fn, &[], &Value::Number(delay), false)?;
        Ok(())
    })?;
    let waiting = wait_for_creation_step(ctx, &Value::Object(sleep), &Value::Object(run.signal.clone()))?;
    let (resumed, task) = (run.clone(), run.task.clone());
    promise::await_value(ctx, &task, Value::Object(waiting), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let completion = match outcome {
            Ok(_) => attempt(ctx, &resumed),
            Err(error) => Err(error),
        };
        guarded(ctx, &resumed, completion)
    })
}

/// `runSessionCreation(dispatch, options = {})`: the async function's promise.
fn run_session_creation(ctx: &mut Ctx<'_>, args: &[Value]) -> Js {
    let (dispatch, given) = (arg(args, 0), arg(args, 1));
    let task = promise::async_call(ctx, move |ctx, task| {
        let options = if matches!(given, Value::Undefined) { record(&[]) } else { given };
        let deadline_at = get(&options, "deadlineAt", "options.deadlineAt")?;
        let deadline_at = if deadline_at.is_nullish() {
            add(&ctx.date_now()?, &Value::Number(SESSION_CREATION_DEADLINE_MS))?
        } else {
            deadline_at
        };
        let deadline = signal::signal(false, Value::Undefined);
        let now = ctx.date_now()?;
        let remaining = to_number(&to_primitive_number(&deadline_at)?) - to_number(&to_primitive_number(&now)?);
        let aborting = deadline.clone();
        let on_deadline = promise::closure(
            "",
            Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
                signal::abort(ctx, &aborting, signal::dom_exception("Session creation deadline exceeded", "TimeoutError"))?;
                Ok(Value::Undefined)
            }),
        );
        let delay = if plant::on("session-creation-deadline-unclamped") {
            remaining
        } else {
            math_max(0.0, remaining)
        };
        let timer = ctx.set_timer(&on_deadline, &[], &Value::Number(delay), false)?;
        let given_signal = get(&options, "signal", "options.signal")?;
        let signal = if truthy(&given_signal) && !plant::on("session-creation-caller-signal-ignored") {
            signal::any(&[given_signal, Value::Object(deadline.clone())])?
        } else {
            deadline.clone()
        };
        let run = Rc::new(Run {
            task: task.clone(),
            dispatch,
            options,
            deadline,
            signal,
            timer,
            dispatched: Cell::new(false),
            waiting_for_late_result: Cell::new(false),
        });
        let completion = if remaining <= 0.0 {
            Err(built_error("Session creation deadline exceeded before dispatch", &[], None))
        } else {
            attempt(ctx, &run)
        };
        guarded(ctx, &run, completion)
    })?;
    Ok(Value::Object(task))
}

impl StoreFamily for SessionCreation {
    const STORE: &'static str = "useSessionCreationStore";
    const EXPORTS: &'static [&'static str] = EXPORTS;
    const BINDINGS: &'static [&'static str] = &["runtimePrincipal", "recentTimings"];
    const LET_BINDINGS: &'static [&'static str] = &["runtimePrincipal"];

    /// The module loads: `create(() => ({ attempts: restoredAttempts() }))` and `getStoragePrincipal()` run while no
    /// case is open, answered by the storage module itself, which has no window in a unit (an in-memory storage with
    /// nothing stored, and the principal `anonymous`), as the TypeScript engine's unit loads it.
    fn load(core: &mut Core) -> Self {
        core.init(record(&[("attempts", record(&[]))]));
        SessionCreation {
            principal: Value::str("anonymous"),
            timings: Obj::array(Vec::new()),
        }
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.principal.clone(), Value::Object(self.timings.clone())]
    }

    fn assign(&mut self, name: &str, value: Value) {
        if name == "runtimePrincipal" {
            self.principal = value;
        }
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let Callable::Export(name) = callable else { return Ok(Value::Undefined) };
        match *name {
            "restoredAttempts" => restored_attempts(ctx),
            "beginCreationAttempt" => Self::begin(unit, ctx, &arg(args, 0)),
            "updateCreationAttempt" => Self::update(unit, ctx, &arg(args, 0), &arg(args, 1)),
            "updateFailedCreationAttempt" => Self::update_failed(unit, ctx, &arg(args, 0), &arg(args, 1)),
            "forgetCreationAttempt" => Self::forget(unit, ctx, &arg(args, 0), &arg(args, 1)),
            "isSafeCreationRestart" => Ok(Value::Bool(is_safe_creation_restart(&arg(args, 0))?)),
            "isUnknownCreationError" => Ok(Value::Bool(is_unknown_creation_error(&arg(args, 0))?)),
            "waitForCreationStep" => Ok(Value::Object(wait_for_creation_step(ctx, &arg(args, 0), &arg(args, 1))?)),
            "runSessionCreation" => run_session_creation(ctx, args),
            "markCreationTiming" => {
                Self::mark_timing(unit, ctx, arg(args, 0), arg(args, 1), arg(args, 2))?;
                Ok(Value::Undefined)
            }
            "getCreationTimings" => Ok(Value::Object(Obj::array(unit.family.timings.present_elements().unwrap_or_default()))),
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<SessionCreation>::load())
}
