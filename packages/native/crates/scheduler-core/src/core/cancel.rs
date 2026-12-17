//! Cancellation (`scheduler.js:1189-1198`, `2577-2728`, `2820-2852`):
//! `cancelTask` and `cancelSingleTask`, the cancellation owner that holds a
//! task's settlement while its abort runs, the abort raced against
//! `abortTimeoutMs`, and the owner's release. Every await is marked
//! `// await scheduler.js:N`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use devryan_js_layer::jobs::{self, Promise, Resolution, async_fn};
use devryan_js_layer::js::JsStr;
use devryan_scheduler_policy::contract;

use super::{Op, P, R, Sched, clone_task, done, error_message, is_terminal, js_str, refuse, tree};
use crate::value::{Props, Signal, SignalData, V};

/// A cancellation owner (`{ leaseToken, deferred, committed }`).
pub struct CancelOwner {
    pub lease: V,
    pub deferred: RefCell<Option<(V, &'static str)>>,
    pub committed: Cell<bool>,
}

/// The options of `cancelSingleTask`, defaulted as its destructuring does.
#[derive(Clone)]
pub(super) struct CancelOptions {
    pub(super) reason: V,
    pub(super) termination_intent: V,
    pub(super) terminal_status: V,
    pub(super) resumable_on_unconfirmed_abort: bool,
    pub(super) expected_timeout_at: V,
    /// `nativeSettled`: a session removal's settlement, whose native side already stopped (core/removal.rs).
    pub(super) native_settled: bool,
}

pub(super) fn new_signal() -> V {
    V::Signal(Signal(Rc::new(SignalData {
        id: Cell::new(0),
        aborted: Cell::new(false),
    })))
}

impl Sched {
    /// `controller.abort(reason)`.
    pub(super) fn abort_signal(&self, signal: &V, reason: V) {
        let V::Signal(signal) = signal else { return };
        if signal.0.aborted.replace(true) {
            return;
        }
        if signal.0.id.get() != 0 {
            crate::host::abort(self.c, signal.0.id.get(), &reason);
        }
    }

    /// The member `cancelTask(taskId, cancelOptions = {})` (scheduler.js:2838-2852).
    pub(super) fn cancel_task(self: &Rc<Self>, id: V, options: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:2839
            let options = if matches!(options, V::Undef) { V::object(Vec::new()) } else { options };
            if !matches!(options, V::Obj(_)) {
                refuse("cancelTask with options that are not a plain object");
            }
            let cascade = options.get("cascade").truthy();
            let key = js_str(&id);
            if cascade && !s.tasks.borrow().has(&key) {
                return Err(s.error("task_not_found", format!("managed task {key} was not found")));
            }
            let or = |key: &str, fallback: V| {
                let value = options.get(key);
                if matches!(value, V::Undef) { fallback } else { value }
            };
            let parsed = CancelOptions {
                reason: or("reason", V::str("Cancelled by parent orchestrator")),
                termination_intent: or("terminationIntent", V::Null),
                terminal_status: or("terminalStatus", V::str("aborted")),
                resumable_on_unconfirmed_abort: or("resumableOnUnconfirmedAbort", V::Bool(false)).truthy(),
                expected_timeout_at: options.get("expectedTimeoutAt"),
                native_settled: options.get("nativeSettled").truthy(),
            };
            if !cascade {
                let task = s.cancel_single_task(key, parsed).await?; // await scheduler.js:2841
                return done(task);
            }
            // scheduler.js:2846-2851: each descendant, deepest first, then the task itself.
            let mut cancelled = Vec::new();
            for descendant in s.collect_descendants(&key) {
                let task = s.cancel_single_task(descendant, parsed.clone()).await?; // await scheduler.js:2848
                cancelled.push(task);
            }
            done(V::array(cancelled))
        })
    }

    /// `collectDescendants(taskId)` (scheduler.js:2820-2836): the task and every task under it by `parentTaskId`, deepest
    /// first, ties by `localeCompare` of the IDs. For IDs of `[0-9a-z_-]` the collation (CLDR root, every one of these
    /// non-ignorable with its own primary weight) orders `_` before `-`, both before the digits, the digits before the
    /// letters, and a prefix first; an ID with any other character is refused.
    fn collect_descendants(&self, id: &JsStr) -> Vec<JsStr> {
        let mut depths: Vec<(JsStr, f64)> = vec![(id.clone(), 0.0)];
        let depth_of = |depths: &[(JsStr, f64)], key: &JsStr| depths.iter().find(|(held, _)| held == key).map(|(_, depth)| *depth);
        let mut changed = true;
        while changed {
            changed = false;
            for task in self.tasks.borrow().values() {
                let parent = task.get("parentTaskId");
                let key = js_str(&task.get("taskId"));
                if !parent.truthy() || depth_of(&depths, &key).is_some() {
                    continue;
                }
                let Some(parent_depth) = depth_of(&depths, &js_str(&parent)) else { continue };
                depths.push((key, parent_depth + 1.0));
                changed = true;
            }
        }
        let rank = |unit: u16| match unit {
            0x5f => Some(0u16),
            0x2d => Some(1),
            0x30..=0x39 => Some(unit - 0x30 + 2),
            0x61..=0x7a => Some(unit - 0x61 + 12),
            _ => None,
        };
        let collation = |key: &JsStr| key.units().iter().map(|unit| rank(*unit)).collect::<Option<Vec<u16>>>();
        if depths.len() == 1 {
            return depths.into_iter().map(|(key, _)| key).collect();
        }
        let mut keyed = Vec::new();
        for (key, depth) in depths {
            let Some(order) = collation(&key) else {
                refuse("collectDescendants over an ID outside [0-9a-z_-] (localeCompare's collation)");
            };
            keyed.push((key, depth, order));
        }
        keyed.sort_by(|left, right| {
            right
                .1
                .partial_cmp(&left.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| left.2.cmp(&right.2))
        });
        let depths: Vec<(JsStr, f64)> = keyed.into_iter().map(|(key, depth, _)| (key, depth)).collect();
        depths.into_iter().map(|(key, _)| key).collect()
    }

    /// `cancelSingleTask(taskId, options)` (scheduler.js:2598-2728).
    pub(super) fn cancel_single_task(self: &Rc<Self>, id: JsStr, options: CancelOptions) -> P {
        let s = self.clone();
        async_fn(async move {
            // scheduler.js:2606-2607: a second cancel while the first still runs takes its outcome.
            let existing = s.cancellation_promises.borrow().get(&id);
            if let Some(existing) = existing {
                let outcome = existing.await?; // await scheduler.js:2607
                return done(outcome);
            }
            let owner: Rc<RefCell<Option<Rc<CancelOwner>>>> = Rc::new(RefCell::new(None));
            let cancellation = s.cancellation(id.clone(), options, owner.clone());
            s.cancellation_promises.borrow_mut().set(id.clone(), cancellation.clone());
            let outcome = cancellation.clone().await; // await scheduler.js:2721
            // finally, scheduler.js:2722-2725
            let held = owner.borrow().clone();
            let released = s.release_cancellation_owner(id.clone(), held).await; // await scheduler.js:2723
            if s.cancellation_promises.borrow().get(&id).is_some_and(|current| current.same(&cancellation)) {
                s.cancellation_promises.borrow_mut().delete(&id);
            }
            released?;
            done(outcome?)
        })
    }

    /// The cancellation itself (scheduler.js:2610-2717).
    fn cancellation(self: &Rc<Self>, id: JsStr, options: CancelOptions, owner_slot: Rc<RefCell<Option<Rc<CancelOwner>>>>) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:2611
            let (inner, key, opts, slot) = (s.clone(), id.clone(), options.clone(), owner_slot.clone());
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let current = inner.tasks.borrow().get(&key);
                    let Some(current) = current else { return done(V::Undef) };
                    let timed = matches!(opts.expected_timeout_at, V::Undef) || current.get("timeoutAt").same(&opts.expected_timeout_at);
                    if !is_terminal(&current) && timed {
                        if contract::has_pending_operator_stop(&tree(&current)) && !opts.termination_intent.is_str("user_stopped") && !opts.native_settled {
                            return Err(inner.error("operator_stop_pending", "The stop request outcome is not confirmed".to_string()));
                        }
                        let owner = Rc::new(CancelOwner {
                            lease: current.get("leaseToken"),
                            deferred: RefCell::new(None),
                            committed: Cell::new(false),
                        });
                        inner.cancellation_owners.borrow_mut().set(key.clone(), owner.clone());
                        *slot.borrow_mut() = Some(owner);
                        if opts.termination_intent.is_str("user_stopped") {
                            // scheduler.js:2623-2625: `{ ...current, terminationIntent, operatorStop: { requestedAt:
                            // now(), requestId: createRandomId('stop_'), leaseToken, state: 'accepted' } }`, in that
                            // order: the clock, then the draw at its site, its hyphens removed (scheduler.js:133-137).
                            let requested = V::Num(inner.now()?);
                            let drawn = crate::host::ask(
                                inner.c,
                                "draw",
                                vec![
                                    ("site", devryan_js_layer::js::Value::string("cancelSingleTask")),
                                    ("source", devryan_js_layer::js::Value::string("hidden")),
                                ],
                            );
                            let V::Str(uuid) = drawn else { refuse("a hidden draw that is no string") };
                            let stop = V::object(vec![
                                ("requestedAt", requested),
                                ("requestId", V::Str(JsStr::from(format!("stop_{}", uuid.to_string().replace('-', ""))))),
                                ("leaseToken", current.get("leaseToken")),
                                ("state", V::str("accepted")),
                            ]);
                            let next = super::with(&current, vec![("terminationIntent", opts.termination_intent.clone()), ("operatorStop", stop)]);
                            inner.commit_task_update_locked(current, next.clone(), true).await?; // await scheduler.js:2625
                            return done(next);
                        }
                    }
                    done(current)
                }))
            });
            let task = s.run_exclusive(operation)?.await?; // await scheduler.js:2614
            if task.is_nullish() {
                return Err(s.error("task_not_found", format!("managed task {id} was not found")));
            }
            if !matches!(options.expected_timeout_at, V::Undef) && !task.get("timeoutAt").same(&options.expected_timeout_at) {
                return done(clone_task(&task));
            }
            if is_terminal(&task) {
                // A parked result's automatic resume is switched off instead (scheduler.js:2635-2643).
                let (inner, key) = (s.clone(), id.clone());
                let operation: Op = Box::new(move || {
                    Ok(async_fn(async move {
                        let current = inner.tasks.borrow().get(&key);
                        let envelope = inner.result_envelopes.borrow().get(&key);
                        if let (Some(current), Some(envelope)) = (current, envelope)
                            && devryan_scheduler_policy::auto_resume::is_auto_resume_active(&tree(&envelope))
                        {
                            inner.disable_auto_resume_locked(current, envelope, "cancelled").await?; // await scheduler.js:2642
                        }
                        done(V::Undef)
                    }))
                });
                s.run_exclusive(operation)?.await?; // await scheduler.js:2636
                let current = s.tasks.borrow().get(&id);
                return done(clone_task(&current.unwrap_or(task)));
            }
            let owner = owner_slot.borrow().clone().expect("an owner for a live task");
            if task.get("status").is_str("queued") {
                // A queued task settles aborted in place (scheduler.js:2646-2661).
                let (inner, key, lease, reason, intent) = (
                    s.clone(),
                    id.clone(),
                    owner.lease.clone(),
                    options.reason.clone(),
                    options.termination_intent.clone(),
                );
                let operation: Op = Box::new(move || {
                    Ok(async_fn(async move {
                        let previous = inner.tasks.borrow().get(&key);
                        let Some(previous) = previous else { return done(V::Undef) };
                        if !previous.get("status").is_str("queued") || !previous.get("leaseToken").same(&lease) {
                            return done(V::Undef);
                        }
                        let finished = inner.now()?;
                        let mut changes = vec![("status", V::str("aborted")), ("finishedAt", V::Num(finished)), ("failureReason", reason)];
                        if intent.is_str("user_stopped") {
                            changes.push(("terminationIntent", intent));
                        }
                        changes.push(("waitingReason", V::Null));
                        let next = super::with(&previous, changes);
                        inner.commit_terminal_task_locked(previous, next, false, V::Null).await?; // await scheduler.js:2658
                        done(V::Undef)
                    }))
                });
                s.run_exclusive(operation)?.await?; // await scheduler.js:2647
                let current = s.tasks.borrow().get(&id).unwrap_or(V::Null);
                return done(clone_task(&current));
            }
            // A live task: its executor aborts, raced against abortTimeoutMs (scheduler.js:2662-2683).
            let fallback = s.last_recovery(&task)?;
            let signal = new_signal();
            let mut abort_result = V::Null;
            let mut abort_failure: Option<JsStr> = None;
            let raced: R<V> = async {
                let abort = s.member(&s.executor, "abort");
                let mut fields = vec![("signal", signal.clone())];
                if options.native_settled {
                    fields.push(("nativeSettled", V::Bool(true)));
                }
                let argument = V::object(fields);
                let pending = s.call_fn(&abort, vec![clone_task(&task), argument])?;
                let (timer_signal, timeout_ms, me) = (signal.clone(), s.abort_timeout_ms, s.clone());
                let on_timeout = move || {
                    me.abort_signal(
                        &timer_signal,
                        V::error("Error", format!("Managed task abort exceeded {}ms", js_str(&V::Num(timeout_ms))), Props::new()),
                    )
                };
                s.race_abort_with_timeout(pending, Rc::new(on_timeout)).await // await scheduler.js:2667
            }
            .await;
            match raced {
                Ok(outcome) => {
                    if outcome.get("timedOut").truthy() {
                        abort_failure = Some(JsStr::from(format!(
                            "Provider abort did not settle within {}ms",
                            js_str(&V::Num(s.abort_timeout_ms))
                        )));
                    } else if outcome.get("error").truthy() {
                        // `outcome.error instanceof Error ? outcome.error.message : String(outcome.error)` (scheduler.js:2675)
                        abort_failure = Some(error_message(&outcome.get("error")));
                    } else {
                        abort_result = outcome.get("value");
                    }
                }
                Err(error) => abort_failure = Some(error_message(&error)),
            }
            let recovery = s.read_recovery_with(&task, fallback).await?; // await scheduler.js:2685
            let preview = recovery.get("recoverablePreview");
            let preview = if matches!(preview, V::Str(_)) { preview } else { V::str("") };
            let refs = recovery.get("canonicalRefs");
            let refs = if refs.is_array() { refs.array_map_spread() } else { V::array(Vec::new()) };
            let confirmed = abort_failure.as_ref().is_none_or(|text| text.is_empty()) && !matches!(abort_result.get_opt("aborted"), V::Bool(false));
            if !confirmed {
                // `abortFailure || abortResult?.failureReason || 'Provider did not confirm abort'` (scheduler.js:2696)
                let reported = abort_result.get_opt("failureReason");
                let cleanup = match &abort_failure {
                    Some(text) if !text.is_empty() => V::Str(text.clone()),
                    _ if reported.truthy() => reported,
                    _ => V::str("Provider did not confirm abort"),
                };
                s.warn(
                    "[ManagedOrchestration] Provider abort cleanup was not confirmed",
                    V::object(vec![
                        ("taskId", V::Str(id.clone())),
                        ("primaryReason", options.reason.clone()),
                        ("cleanupFailure", cleanup),
                    ]),
                )?;
            }
            let partial = match recovery.get("partial") {
                V::Bool(partial) => partial,
                _ => preview.truthy() || !refs.items().is_empty(),
            };
            let resumable = recovery.get("resumable").truthy() || (options.resumable_on_unconfirmed_abort && !confirmed && task.get("childSessionId").truthy());
            // A user stop is refused above, so `terminationIntent` is never spread here.
            let result = vec![
                ("status", if confirmed { options.terminal_status.clone() } else { V::str("interrupted") }),
                ("failureReason", options.reason.clone()),
                ("partial", V::Bool(partial)),
                ("recoverablePreview", preview),
                ("canonicalRefs", refs),
                ("resumable", V::Bool(resumable)),
            ];
            s.finish_task_owned(id.clone(), task.get("leaseToken"), V::object(result), "failed", Some(owner))
                .await?; // await scheduler.js:2697
            let current = s.tasks.borrow().get(&id);
            let Some(current) = current else {
                refuse("a cancelled running task that left the ledger")
            };
            done(clone_task(&current))
        })
    }

    /// `handleTaskTimeout(taskId, timeoutAt)` (scheduler.js:2098-2109): a deadline cancels its task, unless it
    /// moved, settled or waits on a stop.
    pub(super) fn handle_task_timeout(self: &Rc<Self>, id: JsStr, timeout_at: V) -> P {
        let s = self.clone();
        async_fn(async move {
            let (inner, key) = (s.clone(), id.clone());
            // `runExclusive(() => tasks.get(taskId))`: a synchronous operation.
            let operation: Op = Box::new(move || Ok(jobs::value(inner.tasks.borrow().get(&key).unwrap_or(V::Undef))));
            let task = s.run_exclusive(operation)?.await?; // await scheduler.js:2099
            if s.shut_down.get()
                || task.is_nullish()
                || is_terminal(&task)
                || !task.get("timeoutAt").same(&timeout_at)
                || contract::has_pending_operator_stop(&tree(&task))
            {
                return done(V::Undef);
            }
            let queued = task.get("status").is_str("queued");
            let reason = format!("{}{}", devryan_scheduler_policy::retry::MANAGED_TASK_TIMEOUT_REASON_PREFIX, js_str(&timeout_at));
            let options = CancelOptions {
                reason: V::Str(JsStr::from(reason)),
                termination_intent: V::Null,
                terminal_status: V::str(if queued { "aborted" } else { "failed" }),
                resumable_on_unconfirmed_abort: !queued,
                expected_timeout_at: timeout_at,
                native_settled: false,
            };
            s.cancel_single_task(id, options).await?; // await scheduler.js:2103
            done(V::Undef)
        })
    }

    /// `raceAbortWithTimeout(abortPromise, onTimeout)` (scheduler.js:2577-2596).
    pub(super) fn race_abort_with_timeout(self: &Rc<Self>, pending: V, on_timeout: Rc<dyn Fn()>) -> P {
        let s = self.clone();
        async_fn(async move {
            let (timeout, resolve_timeout) = Promise::<V, V>::with_resolvers();
            let fired = resolve_timeout.clone();
            let callback = V::func("", move |_| {
                fired.fulfill(V::object(vec![("timedOut", V::Bool(true))]));
                on_timeout();
                Ok(V::Undef)
            });
            let timer = s.set_timer(callback, s.abort_timeout_ms)?;
            // `Promise.resolve(abortPromise).then((value) => ({ value }), (error) => ({ error }))`
            let source = match pending {
                V::Promise(promise) => promise,
                other => jobs::value(other),
            };
            let settled = source.then(
                |value| Ok(Resolution::Value(V::object(vec![("value", value)]))),
                |error| Ok(Resolution::Value(V::object(vec![("error", error)]))),
            );
            let winner = Promise::race(vec![Resolution::Promise(settled), Resolution::Promise(timeout)]);
            let outcome = winner.await; // await scheduler.js:2586
            // finally, scheduler.js:2593-2595
            s.cancel(timer)?;
            done(outcome?)
        })
    }

    /// `lastRecovery(task)` (scheduler.js:1837-1840).
    pub(super) fn last_recovery(&self, task: &V) -> R<V> {
        let read = self.member(&self.executor, "getLastRecoverableResult");
        if read.is_nullish() {
            return Ok(V::object(Vec::new()));
        }
        match self.call_fn(&read, vec![clone_task(task)]) {
            Ok(value) if value.is_nullish() => Ok(V::object(Vec::new())),
            Ok(V::Promise(_)) => refuse("a last recoverable result answered asynchronously (structuredClone of a promise throws)"),
            Ok(value) => match value.to_tree() {
                Ok(data) => Ok(V::from_tree(&data)),
                Err(_) => Ok(V::object(Vec::new())),
            },
            Err(_) => Ok(V::object(Vec::new())),
        }
    }

    /// `releaseCancellationOwner(taskId, owner)` (scheduler.js:1189-1198).
    pub(super) fn release_cancellation_owner(self: &Rc<Self>, id: JsStr, owner: Option<Rc<CancelOwner>>) -> P {
        let s = self.clone();
        async_fn(async move {
            let Some(owner) = owner else { return done(V::Undef) };
            let deferred: Rc<RefCell<Option<(V, &'static str)>>> = Rc::new(RefCell::new(None));
            let (inner, key, held, out) = (s.clone(), id.clone(), owner.clone(), deferred.clone());
            // `runExclusive(() => { … })`: the operation returns a value, which run's await takes in one job.
            let operation: Op = Box::new(move || {
                let current = inner.cancellation_owners.borrow().get(&key);
                if current.is_some_and(|current| Rc::ptr_eq(&current, &held)) {
                    inner.cancellation_owners.borrow_mut().delete(&key);
                    if !held.committed.get() {
                        *out.borrow_mut() = held.deferred.borrow().clone();
                    }
                }
                Ok(jobs::value(V::Undef))
            });
            s.run_exclusive(operation)?.await?; // await scheduler.js:1191
            let deferred = deferred.borrow().clone();
            if let Some((result, fallback)) = deferred {
                s.finish_task(id, owner.lease.clone(), result, fallback).await?; // await scheduler.js:1196
                return done(V::Undef);
            }
            if !s.shut_down.get() && !s.recovering.get() && s.tasks.borrow().get(&id).is_some_and(|task| task.get("status").is_str("queued")) {
                refuse("a pump after the release of a queued task's cancellation (no recorded case reaches it)");
            }
            done(V::Undef)
        })
    }
}
