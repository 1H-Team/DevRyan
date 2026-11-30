//! Session removal (`scheduler.js:3805-3897`, `cancelSessionsForRemoval`):
//! the host's removal fence holds the scope's sessions (`sessionRemovalHolds`,
//! read by `removalHeld` wherever the JavaScript reads it: submission, the
//! pump, launch, recovery, auto-resume, the controls and the reads), and its
//! settlement cancels the scope's tasks with native settlement, abandons their
//! open results and completes their native jobs. Every await is marked
//! `// await scheduler.js:N`.

use std::rc::Rc;

use devryan_js_layer::jobs::{Promise, Resolution, async_fn};
use devryan_js_layer::js::JsStr;
use devryan_scheduler_policy::auto_resume;

use super::cancel::CancelOptions;
use super::{Op, P, Sched, clone_task, done, index_key, is_terminal, refuse, task_id, wait, with};
use crate::value::V;

/// `/^ses[A-Za-z0-9_-]+$/`.
fn session_id(value: &V) -> bool {
    let V::Str(text) = value else { return false };
    let units = text.units();
    units.len() > 3
        && units[..3] == [0x73, 0x65, 0x73]
        && units[3..]
            .iter()
            .all(|&unit| unit < 0x80 && ((unit as u8).is_ascii_alphanumeric() || unit == 0x5f || unit == 0x2d))
}

/// `typeof value === 'string' && value && !value.includes('\0')`.
fn exact(value: &V) -> bool {
    matches!(value, V::Str(text) if !text.is_empty() && !text.units().contains(&0))
}

impl Sched {
    /// `invalidScope(message)`: a `native_removal_scope_invalid` error with `statusCode` 409.
    fn invalid_scope(&self, message: &str) -> V {
        let error = self.error("native_removal_scope_invalid", message.into());
        error.set("statusCode", V::Num(409.0));
        error
    }

    /// The member `cancelSessionsForRemoval({ directory, sessions, intentID, phase, settled, absentSessions = [],
    /// verifyRemovedSession })` (scheduler.js:3807-3897).
    pub(super) fn cancel_sessions_for_removal(self: &Rc<Self>, input: V) -> P {
        if input.is_nullish() {
            refuse("cancelSessionsForRemoval without an object (a TypeError at destructuring)");
        }
        let read = |key: &str| self.member(&input, key);
        let (directory, sessions, intent, phase, settled, absent, verify) = (
            read("directory"),
            read("sessions"),
            read("intentID"),
            read("phase"),
            read("settled"),
            read("absentSessions"),
            read("verifyRemovedSession"),
        );
        let absent = if matches!(absent, V::Undef) { V::array(Vec::new()) } else { absent };
        let s = self.clone();
        async_fn(async move {
            let list = sessions.items();
            let unique = list.iter().enumerate().all(|(at, id)| !list[..at].iter().any(|other| other.same(id)));
            if !exact(&directory)
                || !exact(&intent)
                || !sessions.is_array()
                || list.is_empty()
                || list.len() > 4096
                || !unique
                || !list.iter().all(session_id)
                || !(phase.is_str("fence") || phase.is_str("settle"))
            {
                return Err(s.invalid_scope("Exact native removal scope is required"));
            }
            let keys: Vec<JsStr> = list.iter().map(|id| index_key(&directory, id)).collect();
            let held = |key: &JsStr| s.removal_holds.borrow().get(key);
            let foreign = keys.iter().any(|key| held(key).is_some_and(|holder| !holder.same(&intent)));
            let unfenced = phase.is_str("settle") && keys.iter().any(|key| !held(key).is_some_and(|holder| holder.same(&intent)));
            if foreign || unfenced {
                return Err(s.invalid_scope("Native removal fence does not match"));
            }
            if phase.is_str("settle") {
                // Live sessions actually terminated, or absent ones verified by the removal owner.
                let live = if matches!(settled, V::Null) {
                    Some(Vec::new())
                } else if s.member(&settled, "terminated").same(&V::Bool(true)) && s.member(&settled, "sessions").is_array() {
                    Some(s.member(&settled, "sessions").items())
                } else {
                    None
                };
                let valid = live.as_ref().is_some_and(|live| {
                    let gone = absent.items();
                    let both: Vec<V> = live.iter().chain(gone.iter()).cloned().collect();
                    absent.is_array()
                        && both.len() == list.len()
                        && both.iter().enumerate().all(|(at, id)| !both[..at].iter().any(|other| other.same(id)))
                        && both.iter().all(|id| list.iter().any(|known| known.same(id)))
                });
                if !valid {
                    return Err(s.error(
                        "native_removal_settlement_required",
                        "Native removal requires actual session termination or verified absence".into(),
                    ));
                }
            }
            for key in &keys {
                s.removal_holds.borrow_mut().set(key.clone(), intent.clone());
            }
            s.ensure_initialized().await?; // await scheduler.js:3832
            let in_scope = {
                let (directory, list) = (directory.clone(), list.clone());
                move |task: &V| {
                    task.get("directory").same(&directory)
                        && (list.iter().any(|id| id.same(&task.get("rootSessionId"))) || list.iter().any(|id| id.same(&task.get("childSessionId"))))
                }
            };
            let selected = {
                let (s, in_scope) = (s.clone(), in_scope.clone());
                move || -> Vec<V> { s.tasks.borrow().values().into_iter().filter(|task| in_scope(task)).collect() }
            };
            let (inner, chosen) = (s.clone(), selected.clone());
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    for task in chosen() {
                        let id = task_id(&task);
                        let envelope = inner.result_envelopes.borrow().get(&id);
                        if let Some(envelope) = envelope
                            && auto_resume::is_auto_resume_active(&super::tree(&envelope))
                        {
                            inner.disable_auto_resume_locked(task.clone(), envelope, "session_deleted").await?; // await scheduler.js:3839
                        }
                        inner.claims.borrow_mut().delete(&id);
                    }
                    done(V::Undef)
                }))
            });
            s.run_exclusive(operation)?.await?; // await scheduler.js:3836
            // Earlier acknowledgements keep their own outcome; none can enter after the fence above.
            let pending: Vec<Resolution<V, V>> = selected()
                .iter()
                .map(|task| match s.acknowledgements.borrow().get(&task_id(task)) {
                    Some(promise) => Resolution::Promise(promise),
                    None => Resolution::Value(V::Undef),
                })
                .collect();
            Promise::all_settled(pending).await?; // await scheduler.js:3845
            if phase.is_str("fence") {
                return done(V::object(vec![("fenced", V::Bool(true)), ("sessions", V::array(list.clone()))]));
            }
            let ids: Vec<JsStr> = selected().iter().map(task_id).collect();
            let proof_ids: Vec<JsStr> = s
                .proofs
                .entries
                .borrow()
                .values()
                .iter()
                .map(|entry| entry.get("task"))
                .filter(|task| in_scope(task))
                .map(|task| task_id(&task))
                .collect();
            if !proof_ids.is_empty() {
                refuse("a session removal settling released native job proofs (no recorded case reaches it)");
            }
            for id in &ids {
                let task = s.tasks.borrow().get(id).expect("a selected task");
                let child = task.get("childSessionId");
                if child.truthy() && !list.iter().any(|known| known.same(&child)) {
                    // scheduler.js:3863-3867: only the child's durable completed removal excuses it.
                    let held = !is_terminal(&task)
                        || s.active_launches.borrow().has(id)
                        || s.cancellation_promises.borrow().has(id)
                        || s.acknowledgements.borrow().has(id)
                        || !verify.is_function();
                    let outside = held || {
                        let verified = s.call_fn(&verify, vec![child.clone()])?;
                        !wait(verified).await?.same(&V::Bool(true)) // await scheduler.js:3865
                    };
                    if outside {
                        return Err(s.invalid_scope("Managed child is outside the settled removal subtree"));
                    }
                }
                let options = CancelOptions {
                    reason: V::str("Session deleted"),
                    termination_intent: V::Null,
                    terminal_status: V::str("aborted"),
                    resumable_on_unconfirmed_abort: false,
                    expected_timeout_at: V::Undef,
                    native_settled: true,
                };
                s.cancel_single_task(id.clone(), options).await?; // await scheduler.js:3869
                if s.active_launches.borrow().has(id) {
                    let current = s.tasks.borrow().get(id).unwrap_or(V::Undef);
                    let abort = s.member(&s.executor, "abort");
                    let argument = V::object(vec![("nativeSettled", V::Bool(true))]);
                    let result = wait(s.call_fn(&abort, vec![clone_task(&current), argument])?).await?; // await scheduler.js:3871
                    if !result.get_opt("aborted").same(&V::Bool(true)) {
                        return Err(s.error("native_removal_settlement_required", "Managed observation did not stop".into()));
                    }
                }
            }
            let launches: Vec<Resolution<V, V>> = ids
                .iter()
                .map(|id| match s.active_launches.borrow().get(id) {
                    Some(promise) => Resolution::Promise(promise),
                    None => Resolution::Value(V::Undef),
                })
                .collect();
            let all = Promise::all_into(launches, V::array);
            let observations = s.race_abort_with_timeout(V::Promise(all), Rc::new(|| {})).await?; // await scheduler.js:3875
            if observations.get("timedOut").truthy() || observations.get("error").truthy() {
                return Err(s.error("native_removal_settlement_required", "Managed observations are still pending".into()));
            }
            let (inner, chosen) = (s.clone(), selected.clone());
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    for task in chosen() {
                        let id = task_id(&task);
                        if !is_terminal(&task)
                            || inner.cancellation_promises.borrow().has(&id)
                            || inner.acknowledgements.borrow().has(&id)
                            || inner.active_launches.borrow().has(&id)
                        {
                            return Err(inner.error("native_removal_settlement_required", "Managed task is still pending".into()));
                        }
                        let envelope = inner.result_envelopes.borrow().get(&id);
                        if let Some(envelope) = envelope
                            && matches!(envelope.get("action"), V::Null)
                        {
                            let at = inner.now()?;
                            let next = with(
                                &envelope,
                                vec![("action", V::str("abandon")), ("acknowledgedAt", V::Num(at)), ("followUpTaskId", V::Null)],
                            );
                            inner.commit_envelope_update_locked(envelope, next).await?; // await scheduler.js:3884
                        }
                        inner.claims.borrow_mut().delete(&id);
                    }
                    done(V::Undef)
                }))
            });
            s.run_exclusive(operation)?.await?; // await scheduler.js:3877
            for id in ids.iter().chain(proof_ids.iter()) {
                s.complete_native_jobs(id.clone()).await?; // await scheduler.js:3890
                let pending = s.find_task(id).is_some_and(|task| {
                    task.get("nativeJobSegments")
                        .items()
                        .iter()
                        .any(|segment| !segment.get("completion").is_str("done"))
                });
                if pending {
                    return Err(s.error("native_removal_settlement_required", "Native managed job completion is still pending".into()));
                }
            }
            s.flush().await?; // await scheduler.js:3895
            done(V::object(vec![
                ("settled", V::Bool(true)),
                ("sessions", V::array(list)),
                ("taskIDs", V::array(ids.into_iter().map(V::Str).collect())),
            ]))
        })
    }
}
