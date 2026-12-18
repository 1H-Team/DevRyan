//! The runtime replacement fences (`scheduler.js:3277-3355`): `withRuntimeRestart`
//! and `recoverStoppedRuntime`, and the dispatch pause they hold
//! (`dispatchPaused`, `runtimeUnavailable`, `deferredDispatches`), which the
//! launch, the observation of a recovered task, the pump, the auto-resume
//! timers, `initialize`, `ensureInitialized` and the submission preparation
//! read. A paused launch or observation is deferred, never delayed: it runs at
//! the fence's end exactly as the scheduler's own does. Every await is marked
//! `// await scheduler.js:N`.

use std::rc::Rc;

use devryan_js_layer::jobs::async_fn;
use devryan_scheduler_policy::contract;

use super::{Op, P, R, Sched, clone_task, done, is_active, is_terminal, refuse, task_id, tree, wait, with};
use crate::value::V;

impl Sched {
    /// `dispatchPaused || runtimeUnavailable`.
    pub(super) fn dispatch_closed(&self) -> bool {
        self.dispatch_paused.get() != 0 || self.runtime_unavailable.get()
    }

    /// `assertDispatchOpen()` (scheduler.js:2411-2414).
    pub(super) fn assert_dispatch_open(&self) -> R<()> {
        if self.dispatch_closed() {
            return Err(self.error("managed_runtime_restarting", "Managed task dispatch is paused for runtime replacement".into()));
        }
        Ok(())
    }

    /// A launch or an observation while dispatch is paused (scheduler.js:1761, 1800): kept for the fence's end.
    pub(super) fn defer_dispatch(&self, task: &V, kind: &'static str) -> bool {
        if !self.dispatch_closed() {
            return false;
        }
        self.deferred_dispatches.borrow_mut().set(task_id(task), (clone_task(task), kind));
        true
    }

    /// The member `withRuntimeRestart(action)` (scheduler.js:3302-3355).
    pub(super) fn with_runtime_restart(self: &Rc<Self>, action: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.dispatch_paused.set(s.dispatch_paused.get() + 1);
            let mut replaced = false;
            let mut replacement_started = false;
            let body: R<V> = async {
                s.initialize_with(true)?.await?; // await scheduler.js:3306
                let empty: Op = Box::new(|| Ok(async_fn(async move { done(V::Undef) })));
                s.run_exclusive(empty)?.await?; // await scheduler.js:3307
                let live: Vec<V> = s.tasks.borrow().values().into_iter().filter(is_active).collect();
                for task in live {
                    let reconcile = s.member(&s.executor, "reconcile");
                    let reconciliation = wait(s.call_fn(&reconcile, vec![clone_task(&task)])?).await?; // await scheduler.js:3311
                    if !reconciliation.get_opt("state").is_str("terminal") {
                        return Err(s.error("bundle_task_unsettled", "Managed tasks must settle before restarting".into()));
                    }
                    let (inner, key, lease, answer) = (s.clone(), task_id(&task), task.get("leaseToken"), reconciliation.clone());
                    let operation: Op = Box::new(move || {
                        Ok(async_fn(async move {
                            let previous = inner.tasks.borrow().get(&key);
                            let Some(previous) = previous else { return done(V::Undef) };
                            if is_terminal(&previous) {
                                return done(V::Undef);
                            }
                            if !previous.get("leaseToken").same(&lease)
                                || contract::has_pending_operator_stop(&tree(&previous))
                                || inner.cancellation_owners.borrow().has(&key)
                            {
                                refuse("the bundle_task_unsettled error of a restart (no recorded case reaches it)");
                            }
                            let result = answer.get("result");
                            let stopped =
                                previous.get("operatorStop").get_opt("state").is_str("accepted") || previous.get("terminationIntent").is_str("user_stopped");
                            let status = if stopped {
                                V::str("aborted")
                            } else if is_terminal(&result) {
                                result.get("status")
                            } else {
                                V::str("interrupted")
                            };
                            let status = if previous.get("status").is_str("starting") && status.is_str("completed") {
                                V::str("interrupted")
                            } else {
                                status
                            };
                            let or = |value: V, fallback: V| if value.is_nullish() { fallback } else { value };
                            let partial = match result.get_opt("partial") {
                                V::Bool(partial) => V::Bool(partial),
                                _ => previous.get("partial"),
                            };
                            let mut changes = vec![
                                ("status", status),
                                ("finishedAt", V::Num(inner.now()?)),
                                (
                                    "failureReason",
                                    if stopped {
                                        V::str("Stopped by the user")
                                    } else {
                                        or(result.get_opt("failureReason"), V::Null)
                                    },
                                ),
                                ("partial", partial),
                                (
                                    "recoverablePreview",
                                    or(result.get_opt("recoverablePreview"), previous.get("recoverablePreview")),
                                ),
                                ("canonicalRefs", or(result.get_opt("canonicalRefs"), previous.get("canonicalRefs"))),
                            ];
                            if stopped || result.get_opt("terminationIntent").is_str("user_stopped") {
                                changes.push(("terminationIntent", V::str("user_stopped")));
                            }
                            let next = with(&previous, changes);
                            let resumable = result.get_opt("resumable").truthy();
                            inner.commit_terminal_task_locked(previous, next, resumable, V::Null).await?; // await scheduler.js:3329
                            done(V::Undef)
                        }))
                    });
                    s.run_exclusive(operation)?.await?; // await scheduler.js:3314
                }
                let tail = s.publication_tail.borrow().clone();
                tail.await?; // await scheduler.js:3332
                replacement_started = true;
                let result = wait(s.call_fn(&action, Vec::new())?).await?; // await scheduler.js:3334
                s.runtime_unavailable.set(false);
                replaced = true;
                Ok(result)
            }
            .await;
            if body.is_err() && replacement_started {
                s.runtime_unavailable.set(true);
            }
            // finally, scheduler.js:3341-3353
            s.dispatch_paused.set(s.dispatch_paused.get() - 1);
            if (!replacement_started || replaced) && !s.dispatch_closed() {
                s.release_deferred_dispatches()?;
                if s.activated.get() {
                    s.clone().pump().await?; // await scheduler.js:3351
                } else if replaced {
                    s.initialize()?.await?; // await scheduler.js:3352
                }
            }
            done(body?)
        })
    }

    /// The deferred launches and observations at a fence's end (scheduler.js:3344-3350).
    fn release_deferred_dispatches(self: &Rc<Self>) -> R<()> {
        let deferred = self.deferred_dispatches.borrow().values();
        for (task, kind) in deferred {
            let current = self.tasks.borrow().get(&task_id(&task));
            if let Some(current) = current
                && current.get("leaseToken").same(&task.get("leaseToken"))
                && is_active(&current)
            {
                if kind == "observe" {
                    refuse("a deferred observation released at a fence's end (no recorded case reaches it)");
                }
                self.launch_task(&current)?;
            }
        }
        self.deferred_dispatches.borrow_mut().clear();
        Ok(())
    }

    /// The member `recoverStoppedRuntime(assertStopped)` (scheduler.js:3277-3300).
    pub(super) fn recover_stopped_runtime(self: &Rc<Self>, assert_stopped: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if !assert_stopped.is_function() {
                return Err(s.error("managed_runtime_stop_proof_required", "Stopped runtime authority is required".into()));
            }
            s.dispatch_paused.set(s.dispatch_paused.get() + 1);
            let body: R<()> = async {
                wait(s.call_fn(&assert_stopped, Vec::new())?).await?; // await scheduler.js:3283
                s.initialize_with(true)?.await?; // await scheduler.js:3284
                let (inner, proof) = (s.clone(), assert_stopped.clone());
                let operation: Op = Box::new(move || {
                    Ok(async_fn(async move {
                        wait(inner.call_fn(&proof, Vec::new())?).await?; // await scheduler.js:3286
                        let tasks: Vec<V> = inner.tasks.borrow().values();
                        for previous in tasks {
                            if !is_active(&previous) {
                                continue;
                            }
                            if inner.cancellation_owners.borrow().has(&task_id(&previous)) {
                                refuse("the bundle_task_unsettled error of a stopped runtime (no recorded case reaches it)");
                            }
                            wait(inner.call_fn(&proof, Vec::new())?).await?; // await scheduler.js:3291
                            let stopped =
                                previous.get("operatorStop").get_opt("state").is_str("accepted") || previous.get("terminationIntent").is_str("user_stopped");
                            let mut changes = vec![
                                ("status", V::str(if stopped { "aborted" } else { "interrupted" })),
                                ("finishedAt", V::Num(inner.now()?)),
                                (
                                    "failureReason",
                                    V::str(if stopped {
                                        "Stopped by the user"
                                    } else {
                                        "Runtime stopped before the managed task settled"
                                    }),
                                ),
                            ];
                            if stopped {
                                changes.push(("terminationIntent", V::str("user_stopped")));
                            }
                            let next = with(&previous, changes);
                            let resumable = previous.get("childSessionId").truthy();
                            inner.commit_terminal_task_locked(previous, next, resumable, V::Null).await?; // await scheduler.js:3296
                        }
                        done(V::Undef)
                    }))
                });
                s.run_exclusive(operation)?.await?; // await scheduler.js:3285
                let tail = s.publication_tail.borrow().clone();
                tail.await?; // await scheduler.js:3298
                Ok(())
            }
            .await;
            // finally, scheduler.js:3299
            s.dispatch_paused.set(s.dispatch_paused.get() - 1);
            body?;
            done(V::Undef)
        })
    }
}
