//! The orchestrator-to-builder handoff (`scheduler.js:1011-1035`, `1106-1120`,
//! `2730-2818`, `3899-3984`): `confirmAgentHandoff` with its per-root lock
//! (held while it cancels the root's grouped work and abandons its open
//! results; the pump skips grouped queued work and a grouped submission is
//! refused while it holds), and `cancelTaskForAgentHandoff`. Every await is
//! marked `// await scheduler.js:N`.

use std::cell::RefCell;
use std::rc::Rc;

use devryan_js_layer::jobs::async_fn;
use devryan_js_layer::js::JsStr;

use super::cancel::{CancelOwner, new_signal};
use super::{Op, P, Sched, clone_task, done, is_terminal, js_str, refuse, sort_queue, task_id};
use crate::value::{Props, V};

/// A handoff lock (`{ idempotencyKey, promise }`).
pub struct HandoffLock {
    pub idempotency_key: V,
    pub promise: RefCell<Option<P>>,
}

impl Sched {
    /// `validateAgentHandoffScope(input, { requireIdempotencyKey })` (scheduler.js:1011-1035).
    fn validate_agent_handoff_scope(&self, input: &V, require_key: bool) -> Result<(), V> {
        let blank = |value: &V| !matches!(value, V::Str(text) if !super::js_trim(text).is_empty());
        if !matches!(input, V::Obj(_)) {
            return Err(self.error("invalid_handoff_scope", "handoff scope is required".into()));
        }
        if blank(&input.get("rootSessionId")) {
            return Err(self.error("missing_root_session_id", "rootSessionId is required".into()));
        }
        if !input.get("fromMode").is_str("orchestrator") || !input.get("toMode").is_str("builder") {
            return Err(self.error("invalid_handoff_scope", "only orchestrator-to-builder handoff is supported".into()));
        }
        if require_key && blank(&input.get("idempotencyKey")) {
            return Err(self.error("missing_idempotency_key", "handoff idempotencyKey is required".into()));
        }
        Ok(())
    }

    /// `collectAgentHandoffTaskIdsLocked(rootSessionId)` (scheduler.js:1106-1120).
    fn collect_agent_handoff_task_ids_locked(&self, root: &V) -> Result<Vec<V>, V> {
        let mut found: Vec<V> = self
            .tasks
            .borrow()
            .values()
            .into_iter()
            .filter(|task| {
                if !task.get("rootSessionId").same(root) || !task.get("mode").is_str("orchestrator") || matches!(task.get("dispatchGroupId"), V::Null) {
                    return false;
                }
                let envelope = self.result_envelopes.borrow().get(&task_id(task));
                !is_terminal(task) || envelope.is_none_or(|envelope| matches!(envelope.get("action"), V::Null))
            })
            .collect();
        sort_queue(&mut found)?;
        Ok(found.iter().map(|task| task.get("taskId")).collect())
    }

    /// The member `inspectAgentHandoff(input)` (scheduler.js:3261-3272).
    pub(super) fn inspect_agent_handoff(self: &Rc<Self>, input: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:3262
            s.validate_agent_handoff_scope(&input, false)?;
            let (inner, root) = (s.clone(), input.get("rootSessionId"));
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let ids = inner.collect_agent_handoff_task_ids_locked(&root)?;
                    let state = if ids.is_empty() { "clear" } else { "confirmation_required" };
                    done(V::object(vec![
                        ("state", V::str(state)),
                        ("taskIds", V::array(ids)),
                        ("failures", V::array(Vec::new())),
                    ]))
                }))
            });
            let value = s.run_exclusive(operation)?.await?; // await scheduler.js:3264
            done(value)
        })
    }

    /// The member `confirmAgentHandoff(input)` (scheduler.js:3899-3984).
    pub(super) fn confirm_agent_handoff(self: &Rc<Self>, input: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:3900
            s.validate_agent_handoff_scope(&input, true)?;
            let root = js_str(&input.get("rootSessionId"));
            let existing = s.handoff_locks.borrow().get(&root);
            if let Some(existing) = existing {
                if !existing.idempotency_key.same(&input.get("idempotencyKey")) {
                    return Err(s.error("handoff_conflict", format!("another handoff is already in progress for root {root}")));
                }
                let pending = existing.promise.borrow().clone();
                let Some(pending) = pending else {
                    refuse("a handoff lock without its promise")
                };
                let value = pending.await?; // await scheduler.js:3910
                return done(value);
            }
            let lock = Rc::new(HandoffLock {
                idempotency_key: input.get("idempotencyKey"),
                promise: RefCell::new(None),
            });
            s.handoff_locks.borrow_mut().set(root.clone(), lock.clone());
            let promise = s.handoff_work(input.clone());
            *lock.promise.borrow_mut() = Some(promise.clone());
            let outcome = promise.await; // await scheduler.js:3967
            // finally, scheduler.js:3968-3977
            let held = s.handoff_locks.borrow().get(&root);
            if held.is_some_and(|held| Rc::ptr_eq(&held, &lock)) {
                s.handoff_locks.borrow_mut().delete(&root);
                let me = s.clone();
                // scheduler.js:3972-3976 `void pump().catch((error) => logger.error?.(…))`
                let _ = s.clone().pump().catch(move |error| {
                    me.log_error(
                        "[ManagedOrchestration] Failed to resume queued work after agent handoff",
                        V::object(vec![("error", V::Str(super::error_message(&error)))]),
                    )?;
                    done(V::Undef)
                });
            }
            done(outcome?)
        })
    }

    /// The handoff's own work (scheduler.js:3919-3964).
    fn handoff_work(self: &Rc<Self>, input: V) -> P {
        let s = self.clone();
        async_fn(async move {
            let root = input.get("rootSessionId");
            let (inner, scope) = (s.clone(), root.clone());
            let operation: Op = Box::new(move || Ok(async_fn(async move { done(V::array(inner.collect_agent_handoff_task_ids_locked(&scope)?)) })));
            let ids = s.run_exclusive(operation)?.await?.items(); // await scheduler.js:3920
            let mut failures: Vec<V> = Vec::new();
            for id in &ids {
                let key = js_str(id);
                let attempt: Result<(), V> = async {
                    let current = s.tasks.borrow().get(&key);
                    if let Some(current) = current
                        && (!is_terminal(&current) || (current.get("status").is_str("interrupted") && s.active_launches.borrow().has(&key)))
                    {
                        s.cancel_task_for_agent_handoff(key.clone()).await?; // await scheduler.js:3931
                    }
                    let envelope = s.result_envelopes.borrow().get(&key);
                    if envelope.is_some_and(|envelope| matches!(envelope.get("action"), V::Null)) {
                        let key_text = format!("handoff:{}:{}", js_str(&input.get("idempotencyKey")), key);
                        let options = V::object(vec![("action", V::str("abandon")), ("idempotencyKey", V::Str(JsStr::from(key_text)))]);
                        s.acknowledge_result(id.clone(), options, true).await?; // await scheduler.js:3936
                    }
                    Ok(())
                }
                .await;
                if attempt.is_err() {
                    failures.push(V::object(vec![
                        ("taskId", id.clone()),
                        ("code", V::str("cleanup_failed")),
                        ("message", V::str("Managed task cleanup failed")),
                    ]));
                }
            }
            let (inner, scope) = (s.clone(), root.clone());
            let operation: Op = Box::new(move || Ok(async_fn(async move { done(V::array(inner.collect_agent_handoff_task_ids_locked(&scope)?)) })));
            let verification = s.run_exclusive(operation)?.await?.items(); // await scheduler.js:3952
            let mut affected: Vec<V> = Vec::new();
            for id in ids.iter().chain(verification.iter()) {
                if !affected.iter().any(|known| known.same(id)) {
                    affected.push(id.clone());
                }
            }
            let mut tasks: Vec<V> = affected.iter().filter_map(|id| s.tasks.borrow().get(&js_str(id))).collect();
            sort_queue(&mut tasks)?;
            let clear = failures.is_empty() && verification.is_empty();
            done(V::object(vec![
                ("state", V::str(if clear { "clear" } else { "blocked" })),
                ("taskIds", V::array(tasks.iter().map(|task| task.get("taskId")).collect())),
                ("failures", V::array(failures)),
            ]))
        })
    }

    /// `cancelTaskForAgentHandoff(taskId)` (scheduler.js:2730-2818).
    fn cancel_task_for_agent_handoff(self: &Rc<Self>, id: JsStr) -> P {
        let s = self.clone();
        async_fn(async move {
            let existing = s.cancellation_promises.borrow().get(&id);
            if let Some(existing) = existing {
                // scheduler.js:2731-2741: the handoff joins the running cancellation.
                let cancelled = existing.await?; // await scheduler.js:2733
                if cancelled.get("status").is_str("interrupted") {
                    return Err(s.error("handoff_abort_unconfirmed", format!("managed task {id} abort could not be confirmed")));
                }
                return done(cancelled);
            }
            let owner_slot: Rc<RefCell<Option<Rc<CancelOwner>>>> = Rc::new(RefCell::new(None));
            let cancellation = s.handoff_cancellation(id.clone(), owner_slot.clone());
            s.cancellation_promises.borrow_mut().set(id.clone(), cancellation.clone());
            let outcome = cancellation.clone().await; // await scheduler.js:2810
            // finally, scheduler.js:2811-2814
            let held = owner_slot.borrow().clone();
            let released = s.release_cancellation_owner(id.clone(), held).await; // await scheduler.js:2812
            if s.cancellation_promises.borrow().get(&id).is_some_and(|current| current.same(&cancellation)) {
                s.cancellation_promises.borrow_mut().delete(&id);
            }
            released?;
            done(outcome?)
        })
    }

    /// The cancellation of a handoff (scheduler.js:2743-2808).
    fn handoff_cancellation(self: &Rc<Self>, id: JsStr, owner_slot: Rc<RefCell<Option<Rc<CancelOwner>>>>) -> P {
        let s = self.clone();
        async_fn(async move {
            let (inner, key, slot) = (s.clone(), id.clone(), owner_slot.clone());
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let current = inner.tasks.borrow().get(&key);
                    let Some(current) = current else { return done(V::Undef) };
                    if !is_terminal(&current) || (current.get("status").is_str("interrupted") && inner.active_launches.borrow().has(&key)) {
                        let owner = Rc::new(CancelOwner {
                            lease: current.get("leaseToken"),
                            deferred: RefCell::new(None),
                            committed: std::cell::Cell::new(false),
                        });
                        inner.cancellation_owners.borrow_mut().set(key.clone(), owner.clone());
                        *slot.borrow_mut() = Some(owner);
                    }
                    done(current)
                }))
            });
            let task = s.run_exclusive(operation)?.await?; // await scheduler.js:2744
            if task.is_nullish() {
                return Err(s.error("task_not_found", format!("managed task {id} was not found")));
            }
            let interrupted_live = task.get("status").is_str("interrupted") && s.active_launches.borrow().has(&id);
            if is_terminal(&task) && !interrupted_live {
                return done(clone_task(&task));
            }
            let owner = owner_slot.borrow().clone().expect("an owner for a live task");
            if task.get("status").is_str("queued") {
                // scheduler.js:2762-2775: a queued task settles aborted under the lock.
                let (inner, key, lease) = (s.clone(), id.clone(), owner.lease.clone());
                let operation: Op = Box::new(move || {
                    Ok(async_fn(async move {
                        let previous = inner.tasks.borrow().get(&key);
                        let Some(previous) = previous else { return done(V::Undef) };
                        if !previous.get("status").is_str("queued") || !previous.get("leaseToken").same(&lease) {
                            return done(V::Undef);
                        }
                        let next = super::with(
                            &previous,
                            vec![
                                ("status", V::str("aborted")),
                                ("finishedAt", V::Num(inner.now()?)),
                                ("failureReason", V::str("Stopped during orchestrator-to-builder handoff")),
                                ("waitingReason", V::Null),
                            ],
                        );
                        inner.commit_terminal_task_locked(previous, next, false, V::Null).await?; // await scheduler.js:2773
                        done(V::Undef)
                    }))
                });
                s.run_exclusive(operation)?.await?; // await scheduler.js:2763
                let current = s.tasks.borrow().get(&id).unwrap_or(V::Undef);
                return done(clone_task(&current));
            }
            let fallback = s.last_recovery(&task)?;
            let signal = new_signal();
            let abort = s.member(&s.executor, "abort");
            let pending = s.call_fn(&abort, vec![clone_task(&task), V::object(vec![("signal", signal.clone())])])?;
            let (timer_signal, timeout_ms, me) = (signal.clone(), s.abort_timeout_ms, s.clone());
            let on_timeout = move || {
                me.abort_signal(
                    &timer_signal,
                    V::error("Error", format!("Managed task abort exceeded {}ms", js_str(&V::Num(timeout_ms))), Props::new()),
                )
            };
            let outcome = s.race_abort_with_timeout(pending, Rc::new(on_timeout)).await?; // await scheduler.js:2780
            let confirmed =
                !outcome.get("timedOut").truthy() && !outcome.get("error").truthy() && !matches!(outcome.get("value").get_opt("aborted"), V::Bool(false));
            if !confirmed {
                return Err(s.error("handoff_abort_unconfirmed", format!("managed task {id} abort could not be confirmed")));
            }
            let recovery = s.read_recovery_with(&task, fallback).await?; // await scheduler.js:2789
            let preview = recovery.get("recoverablePreview");
            let preview = if matches!(preview, V::Str(_)) { preview } else { V::str("") };
            let refs = recovery.get("canonicalRefs");
            let refs = if refs.is_array() { refs.array_map_spread() } else { V::array(Vec::new()) };
            if !is_terminal(&task) {
                let reason = outcome.get("value").get_opt("failureReason");
                let reason = if reason.truthy() {
                    reason
                } else {
                    V::str("Stopped during orchestrator-to-builder handoff")
                };
                let partial = match recovery.get("partial") {
                    V::Bool(partial) => partial,
                    _ => preview.truthy() || !refs.items().is_empty(),
                };
                let result = V::object(vec![
                    ("status", V::str("aborted")),
                    ("failureReason", reason),
                    ("partial", V::Bool(partial)),
                    ("recoverablePreview", preview),
                    ("canonicalRefs", refs),
                    ("resumable", V::Bool(recovery.get("resumable").truthy())),
                ]);
                s.finish_task_owned(id.clone(), task.get("leaseToken"), result, "failed", Some(owner)).await?; // await scheduler.js:2797
            }
            let current = s.tasks.borrow().get(&id);
            let Some(current) = current else {
                refuse("a handoff's cancelled task that left the ledger")
            };
            done(clone_task(&current))
        })
    }

    /// Whether a grouped queued task is held by its root's handoff lock (scheduler.js:2041-2044).
    pub(super) fn handoff_holds(&self, task: &V) -> bool {
        !matches!(task.get("dispatchGroupId"), V::Null) && self.handoff_locks.borrow().has(&js_str(&task.get("rootSessionId")))
    }
}
