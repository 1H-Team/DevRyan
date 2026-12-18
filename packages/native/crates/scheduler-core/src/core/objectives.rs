//! Objective checks (`scheduler.js:279-280`, `3988-4081`, `4202-4209`): the
//! required checks an objective declares once, kept in the ledger beside the
//! tasks (`objectiveChecks`), discarded with a verified session removal (which
//! also disposes the root's finished native-input tasks), and read back. Every
//! await is marked `// await scheduler.js:N`.

use std::rc::Rc;

use devryan_js_layer::jobs::{Resolution, async_fn};
use devryan_js_layer::js::{self, JsStr};
use devryan_scheduler_policy::{auto_resume, checks, leaves};

use super::{Op, P, R, Sched, clone_task, done, index_key, is_active, is_terminal, num, pol, refuse, task_id, tree, wait};
use crate::value::{Props, V};

/// `objectiveKey(scope)` (scheduler.js:280): `JSON.stringify([rootSessionId, directory, objectiveId])`.
pub(super) fn objective_key(scope: &V) -> R<JsStr> {
    let key = V::array(vec![scope.get("rootSessionId"), scope.get("directory"), scope.get("objectiveId")]);
    match js::stringify_utf8(&tree(&key)) {
        Ok(Some(bytes)) => Ok(JsStr::from(String::from_utf8_lossy(&bytes).into_owned())),
        _ => refuse("an objective key that does not stringify"),
    }
}

fn type_error(message: &str) -> V {
    V::error("TypeError", message.to_string(), Props::new())
}

fn json(value: &V) -> Option<Vec<u8>> {
    js::stringify_utf8(&tree(value)).ok().flatten()
}

impl Sched {
    /// `commitObjectiveChecksLocked(key, previous, next)` (scheduler.js:3988-3995).
    fn commit_objective_checks_locked(self: &Rc<Self>, key: JsStr, previous: Option<V>, next: V) -> P {
        let s = self.clone();
        async_fn(async move {
            next.set("updatedAt", V::Num(s.now()?));
            s.objective_checks.borrow_mut().set(key.clone(), next);
            if let Err(error) = s.persist_locked().await {
                // await scheduler.js:3991
                match previous {
                    Some(previous) => s.objective_checks.borrow_mut().set(key, previous),
                    None => {
                        s.objective_checks.borrow_mut().delete(&key);
                    }
                }
                return Err(error);
            }
            done(V::Undef)
        })
    }

    /// The member `declareObjectiveChecks(scope, checks, corrections, authorize)` (scheduler.js:3997-4028).
    pub(super) fn declare_objective_checks(self: &Rc<Self>, scope: V, required: V, corrections: V, authorize: V) -> P {
        let s = self.clone();
        async_fn(async move {
            pol(checks::validate_required_checks(&tree(&required)))?;
            pol(checks::validate_check_correction_history(&tree(&corrections)))?;
            let named = |value: V| matches!(&value, V::Str(text) if !text.is_empty() && text.len() <= 4096);
            if required.items().is_empty()
                || !authorize.is_function()
                || !named(scope.get("rootSessionId"))
                || !named(scope.get("directory"))
                || !named(scope.get("objectiveId"))
            {
                return Err(type_error("Objective check scope and authority required"));
            }
            s.ensure_initialized().await?; // await scheduler.js:4000
            let inner = s.clone();
            let operation: Op = Box::new(move || Ok(inner.declare_locked(scope, required, corrections, authorize)));
            Ok(Resolution::Promise(s.run_exclusive(operation)?))
        })
    }

    /// The exclusive operation of declareObjectiveChecks (scheduler.js:4001-4027).
    fn declare_locked(self: &Rc<Self>, scope: V, required: V, corrections: V, authorize: V) -> P {
        let s = self.clone();
        async_fn(async move {
            wait(s.call_fn(&authorize, Vec::new())?).await?; // await scheduler.js:4002
            let key = objective_key(&scope)?;
            let previous = s.objective_checks.borrow().get(&key);
            if let Some(previous) = previous {
                if json(&previous.get("requiredChecks")) != json(&required) {
                    return Err(s.error("objective_checks_immutable", "Objective requirements are already declared".into()));
                }
                return done(V::from_tree(&tree(&previous)));
            }
            let expired = s.expired_objectives_locked(&scope)?;
            let mut props = scope.spread();
            props.set("requiredChecks", V::from_tree(&tree(&required)));
            props.set("requiredCheckReceipts", V::array(Vec::new()));
            props.set("requiredCheckCorrections", V::from_tree(&tree(&corrections)));
            props.set("updatedAt", V::Num(s.now()?));
            let next = V::from_props(props);
            for (old, _) in &expired {
                s.objective_checks.borrow_mut().delete(old);
            }
            if let Err(error) = s.commit_objective_checks_locked(key, None, next.clone()).await {
                // await scheduler.js:4024
                for (old, record) in expired {
                    s.objective_checks.borrow_mut().set(old, record);
                }
                return Err(error);
            }
            done(V::from_tree(&tree(&next)))
        })
    }

    /// The older objectives of the root a new declaration retires (scheduler.js:4010-4021), with the clock read
    /// where the JavaScript reads it.
    fn expired_objectives_locked(&self, scope: &V) -> R<Vec<(JsStr, V)>> {
        let max = match &self.max_history_age_ms {
            V::Num(max) if max.is_finite() => *max,
            _ => return Ok(Vec::new()),
        };
        let records: Vec<(JsStr, V)> = {
            let held = self.objective_checks.borrow();
            held.keys().into_iter().zip(held.values()).collect()
        };
        let mut expired = Vec::new();
        for (key, record) in records {
            if !record.get("rootSessionId").same(&scope.get("rootSessionId"))
                || !record.get("directory").same(&scope.get("directory"))
                || record.get("objectiveId").same(&scope.get("objectiveId"))
            {
                continue;
            }
            let updated = match record.get("updatedAt") {
                V::Num(at) if at.is_finite() => at,
                _ => continue,
            };
            if self.now()? - updated <= max {
                continue;
            }
            let related: Vec<V> = self
                .tasks
                .borrow()
                .values()
                .into_iter()
                .filter(|task| {
                    if !task.get("rootSessionId").same(&scope.get("rootSessionId")) || !task.get("directory").same(&scope.get("directory")) {
                        return false;
                    }
                    let objective = task.get("dispatchObjectiveId");
                    let named = if objective.is_nullish() {
                        task.get("dispatchGroupId")
                    } else {
                        objective.clone()
                    };
                    named.same(&record.get("objectiveId")) || (objective.is_nullish() && super::has_length(&task.get("requiredChecks")))
                })
                .collect();
            let mut all = true;
            for task in related {
                let envelope = self.result_envelopes.borrow().get(&task_id(&task));
                let settled = is_terminal(&task)
                    && envelope
                        .as_ref()
                        .is_some_and(|envelope| !envelope.get("action").is_nullish() && !auto_resume::is_auto_resume_active(&tree(envelope)));
                if !settled {
                    all = false;
                    break;
                }
                let envelope = envelope.expect("checked");
                let number = |value: V| match value {
                    V::Undef | V::Null => 0.0,
                    other => num(&other, "time"),
                };
                let latest = number(task.get("createdAt"))
                    .max(number(task.get("finishedAt")))
                    .max(number(envelope.get("acknowledgedAt")));
                if self.now()? - latest <= max {
                    all = false;
                    break;
                }
            }
            if all {
                expired.push((key, record));
            }
        }
        Ok(expired)
    }

    /// The member `discardObjectiveChecks({ directory, sessions }, authorize)` (scheduler.js:4029-4081).
    pub(super) fn discard_objective_checks(self: &Rc<Self>, input: V, authorize: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if !matches!(input, V::Obj(_)) {
                refuse("discardObjectiveChecks without a plain object (a TypeError at destructuring)");
            }
            let (directory, sessions) = (input.get("directory"), input.get("sessions"));
            let session_id = |value: &V| match value {
                V::Str(text) => {
                    let units = text.units();
                    units.len() > 3
                        && units[..3] == [0x73, 0x65, 0x73]
                        && units[3..]
                            .iter()
                            .all(|&unit| matches!(unit, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x5f | 0x2d))
                }
                _ => false,
            };
            let list = sessions.items();
            if !matches!(&directory, V::Str(text) if !text.is_empty())
                || !sessions.is_array()
                || list.is_empty()
                || list.len() > 4096
                || !list.iter().all(session_id)
                || !authorize.is_function()
            {
                return Err(type_error("Verified session removal authority required"));
            }
            s.ensure_initialized().await?; // await scheduler.js:4032
            let inner = s.clone();
            let operation: Op = Box::new(move || Ok(inner.discard_locked(directory, list, authorize)));
            Ok(Resolution::Promise(s.run_exclusive(operation)?))
        })
    }

    /// The exclusive operation of discardObjectiveChecks (scheduler.js:4034-4080).
    fn discard_locked(self: &Rc<Self>, directory: V, sessions: Vec<V>, authorize: V) -> P {
        let s = self.clone();
        async_fn(async move {
            wait(s.call_fn(&authorize, Vec::new())?).await?; // await scheduler.js:4035
            let listed = |value: &V| sessions.iter().any(|id| id.same(value));
            let removed: Vec<(JsStr, V)> = {
                let held = s.objective_checks.borrow();
                held.keys()
                    .into_iter()
                    .zip(held.values())
                    .filter(|(_, record)| record.get("directory").same(&directory) && listed(&record.get("rootSessionId")))
                    .collect()
            };
            let mut removed_tasks = Vec::new();
            for task in s.tasks.borrow().values() {
                if task.get("directory").same(&directory)
                    && pol(leaves::requires_managed_native_input_disposition(&tree(&task)))?
                    && (listed(&task.get("rootSessionId")) || listed(&task.get("childSessionId")))
                    && task
                        .get("nativeJobSegments")
                        .items()
                        .iter()
                        .all(|segment| segment.get("completion").is_str("done"))
                {
                    removed_tasks.push(task);
                }
            }
            let mut removed_proofs = Vec::new();
            for entry in s.proofs.entries.borrow().values() {
                let task = entry.get("task");
                if task.get("directory").same(&directory)
                    && pol(leaves::requires_managed_native_input_disposition(&tree(&task)))?
                    && (listed(&task.get("rootSessionId")) || listed(&task.get("childSessionId")))
                    && task
                        .get("nativeJobSegments")
                        .items()
                        .iter()
                        .all(|segment| segment.get("completion").is_str("done"))
                {
                    removed_proofs.push(entry);
                }
            }
            if removed.is_empty() && removed_tasks.is_empty() && removed_proofs.is_empty() {
                return done(V::object(vec![("removed", V::Num(0.0))]));
            }
            let previous: Vec<Option<V>> = removed_tasks.iter().map(|task| s.result_envelopes.borrow().get(&task_id(task))).collect();
            for (key, _) in &removed {
                s.objective_checks.borrow_mut().delete(key);
            }
            for task in &removed_tasks {
                let id = task_id(task);
                s.tasks.borrow_mut().delete(&id);
                s.result_envelopes.borrow_mut().delete(&id);
                s.idempotency_index
                    .borrow_mut()
                    .remove(&index_key(&task.get("rootSessionId"), &task.get("idempotencyKey")));
            }
            for entry in &removed_proofs {
                let task = entry.get("task");
                let id = task_id(&task);
                s.delete_native_job_proof(&id);
                s.proofs.disposing.borrow_mut().set(id, entry.clone());
                s.idempotency_index
                    .borrow_mut()
                    .remove(&index_key(&task.get("rootSessionId"), &task.get("idempotencyKey")));
            }
            if let Err(error) = s.persist_locked().await {
                // await scheduler.js:4058
                for entry in &removed_proofs {
                    s.proofs.disposing.borrow_mut().delete(&task_id(&entry.get("task")));
                }
                for (key, record) in removed {
                    s.objective_checks.borrow_mut().set(key, record);
                }
                for (task, envelope) in removed_tasks.iter().zip(previous) {
                    let id = task_id(task);
                    s.tasks.borrow_mut().set(id.clone(), task.clone());
                    if let Some(envelope) = envelope {
                        s.result_envelopes.borrow_mut().set(id.clone(), envelope);
                    }
                    s.idempotency_index
                        .borrow_mut()
                        .insert(index_key(&task.get("rootSessionId"), &task.get("idempotencyKey")), id);
                }
                for entry in &removed_proofs {
                    s.set_native_job_proof(entry.clone());
                    let task = entry.get("task");
                    s.idempotency_index
                        .borrow_mut()
                        .insert(index_key(&task.get("rootSessionId"), &task.get("idempotencyKey")), task_id(&task));
                }
                return Err(error);
            }
            for task in removed_tasks.iter().cloned().chain(removed_proofs.iter().map(|entry| entry.get("task"))) {
                let id = task_id(&task);
                s.proofs.rehydrated.borrow_mut().delete(&id);
                s.proofs.disposing.borrow_mut().delete(&id);
                s.mark_proof_shard_dirty(&id);
            }
            s.flush_proof_shards_locked().await?; // await scheduler.js:4077
            for task in &removed_tasks {
                s.queue_task_removal_publication(task)?;
            }
            done(V::object(vec![("removed", V::Num(removed.len() as f64))]))
        })
    }

    /// The member `getObjectiveRequiredChecks(scope)` (scheduler.js:4202-4205).
    pub(super) fn get_objective_required_checks(&self, scope: V) -> R<V> {
        let key = objective_key(&scope)?;
        let records = if self.uncommitted_read.get() {
            self.committed_read_state.borrow().get("objectiveChecks").items()
        } else {
            self.objective_checks.borrow().values()
        };
        for record in records {
            if objective_key(&record)? == key {
                return Ok(V::from_tree(&tree(&record)));
            }
        }
        Ok(V::Null)
    }

    /// The member `getRequiredCheckTasks(sessionId, directory)` (scheduler.js:4206-4209).
    pub(super) fn get_required_check_tasks(&self, session: V, directory: V) -> V {
        let found: Vec<V> = self
            .tasks
            .borrow()
            .values()
            .into_iter()
            .filter(|task| {
                task.get("directory").same(&directory)
                    && super::has_length(&task.get("requiredChecks"))
                    && ((task.get("childSessionId").same(&session) && is_active(task)) || task.get("rootSessionId").same(&session))
            })
            .map(|task| clone_task(&task))
            .collect();
        V::array(found)
    }

    /// `recordRequiredChecks(taskId, leaseToken, receipts, phase)` (scheduler.js:4083-4140): `taskId` names a task or
    /// is an objective's scope.
    pub(super) fn record_required_checks(self: &Rc<Self>, id: V, lease: V, receipts: V, phase: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if !(phase.is_str("start") || phase.is_str("bind") || phase.is_str("complete")) {
                return Err(type_error("Required check phase must be start, bind or complete"));
            }
            if !receipts.is_array() || receipts.items().is_empty() {
                return Err(type_error("Required check receipts are required"));
            }
            s.ensure_initialized().await?; // await scheduler.js:4086
            let inner = s.clone();
            let operation: Op = Box::new(move || Ok(inner.record_required_checks_locked(id, lease, receipts, phase)));
            let value = s.run_exclusive(operation)?.await?; // await scheduler.js:4087
            done(value)
        })
    }

    fn record_required_checks_locked(self: &Rc<Self>, id: V, lease: V, receipts: V, phase: V) -> P {
        let s = self.clone();
        async_fn(async move {
            let root_scope = matches!(id, V::Obj(_));
            let key = if root_scope { Some(objective_key(&id)?) } else { None };
            let previous = match &key {
                Some(key) => s.objective_checks.borrow().get(key),
                None if matches!(id, V::Str(_)) => s.tasks.borrow().get(&super::js_str(&id)),
                None => None,
            };
            let Some(previous) = previous else { return done(V::Bool(false)) };
            if !root_scope && !previous.get("leaseToken").same(&lease) {
                return done(V::Bool(false));
            }
            let list = receipts.items();
            pol(checks::validate_required_check_receipts(
                &tree(&receipts),
                &tree(&previous.get("requiredChecks")),
            ))?;
            if list.iter().any(|receipt| receipt.get("status").is_str("waived")) {
                return Err(type_error("Only authenticated users may waive checks"));
            }
            let first = &list[0];
            if list
                .iter()
                .any(|receipt| !receipt.get("callId").same(&first.get("callId")) || !receipt.get("messageId").same(&first.get("messageId")))
            {
                return Err(type_error("Required check receipts must belong to one invocation"));
            }
            // `new Map(receipts.map(receipt => [receipt.name, receipt]))`: the last receipt of a name wins.
            let held = previous.get("requiredCheckReceipts");
            let held = if held.is_nullish() { Vec::new() } else { held.items() };
            let current = |name: &V| held.iter().rev().find(|receipt| receipt.get("name").same(name)).cloned();
            let clone = |value: &V| V::from_tree(&tree(value));
            let mut accepted = true;
            let mut updates: Vec<V> = list.iter().map(clone).collect();
            let unverified = |receipt: &V| {
                receipt.get("status").is_str("not-observed") && matches!(receipt.get("exitCode"), V::Null) && matches!(receipt.get("contentHash"), V::Null)
            };
            if phase.is_str("start") {
                if !list.iter().all(unverified) {
                    return Err(type_error("A required check must start with an unverified receipt"));
                }
                updates = list
                    .iter()
                    .map(|receipt| match current(&receipt.get("name")) {
                        Some(prior) if prior.get("callId").same(&receipt.get("callId")) => prior,
                        _ => clone(receipt),
                    })
                    .collect();
                accepted = updates
                    .iter()
                    .zip(&list)
                    .all(|(update, receipt)| current(&receipt.get("name")).is_none_or(|prior| !prior.same(update)));
                if updates
                    .iter()
                    .all(|update| current(&update.get("name")).is_some_and(|prior| prior.same(update)))
                {
                    return done(V::Bool(false));
                }
            } else {
                let mismatch = list.iter().any(|receipt| match current(&receipt.get("name")) {
                    None => true,
                    Some(prior) => !prior.get("callId").same(&receipt.get("callId")) || prior.get("identityConflict").same(&V::Bool(true)),
                });
                if mismatch {
                    return done(V::Bool(false));
                }
                let prior = |receipt: &V| current(&receipt.get("name")).expect("checked");
                if phase.is_str("bind") {
                    let named = |value: V| matches!(&value, V::Str(text) if !text.is_empty());
                    if list.iter().any(|receipt| !unverified(receipt) || !named(receipt.get("messageId"))) {
                        return Err(type_error("A check identity must bind to an unverified receipt"));
                    }
                    if list.iter().any(|receipt| !unverified(&prior(receipt))) {
                        return done(V::Bool(false));
                    }
                    if list.iter().all(|receipt| prior(receipt).get("messageId").same(&receipt.get("messageId"))) {
                        return done(V::Bool(true));
                    }
                    if list.iter().any(|receipt| {
                        let held = prior(receipt).get("messageId");
                        !matches!(held, V::Null) && !held.same(&receipt.get("messageId"))
                    }) {
                        updates = list
                            .iter()
                            .map(|receipt| {
                                super::with(
                                    &V::from_props(receipt.spread()),
                                    vec![("messageId", V::Null), ("identityConflict", V::Bool(true))],
                                )
                            })
                            .collect();
                        accepted = false;
                    }
                } else if list.iter().any(|receipt| {
                    let held = prior(receipt).get("messageId");
                    matches!(held, V::Null) || !held.same(&receipt.get("messageId"))
                }) {
                    return done(V::Bool(false));
                }
            }
            let names: Vec<V> = list.iter().map(|receipt| receipt.get("name")).collect();
            let mut next_receipts: Vec<V> = held
                .iter()
                .filter(|receipt| !names.iter().any(|name| name.same(&receipt.get("name"))))
                .cloned()
                .collect();
            next_receipts.extend(updates.iter().cloned());
            let next_receipts = V::array(next_receipts);
            pol(checks::validate_required_check_receipts(
                &tree(&next_receipts),
                &tree(&previous.get("requiredChecks")),
            ))?;
            let next = super::with(&previous, vec![("requiredCheckReceipts", next_receipts)]);
            match key {
                Some(key) => s.commit_objective_checks_locked(key, Some(previous.clone()), next).await?, // await scheduler.js:4131
                None => s.commit_task_update_locked(previous.clone(), next, true).await?,                // await scheduler.js:4132
            };
            for receipt in &updates {
                // `try { options.onRequiredCheckReceipt?.({ task: cloneTask(previous), … }) } catch {}`: an objective's
                // record has no canonicalRefs, so its cloneTask throws a TypeError there and the observer is not called.
                let observer = s.opt("onRequiredCheckReceipt");
                if !observer.is_nullish()
                    && let Some(task) = super::clone_task_checked(&previous)
                {
                    let report = V::object(vec![("task", task), ("receipt", clone(receipt))]);
                    let _ = s.call_fn(&observer, vec![report]);
                }
            }
            done(V::Bool(accepted))
        })
    }

    /// The member `getRequiredCheckTask(childSessionId, directory)` (scheduler.js:4319-4327).
    pub(super) fn get_required_check_task(&self, child: V, directory: V) -> V {
        for task in self.tasks.borrow().values() {
            if !task.get("childSessionId").same(&child)
                || !task.get("directory").same(&directory)
                || !is_active(&task)
                || !super::has_length(&task.get("requiredChecks"))
            {
                continue;
            }
            return V::object(vec![
                ("taskId", task.get("taskId")),
                ("leaseToken", task.get("leaseToken")),
                ("directory", task.get("directory")),
                ("requiredChecks", V::from_tree(&tree(&task.get("requiredChecks")))),
            ]);
        }
        V::Null
    }

    /// The member `correctRequiredCheck(taskId, correction, authority)` (scheduler.js:4282-4300): the host runner's
    /// correction, its authority marked by the module symbol `required-check-correction`.
    pub(super) fn correct_required_check(self: &Rc<Self>, id: V, correction: V, authority: V) -> P {
        let s = self.clone();
        async_fn(async move {
            let marked = !authority.is_nullish() && s.member_symbol(&authority, "required-check-correction").same(&V::Bool(true));
            if !marked || !s.member(&authority, "recheck").is_function() {
                return Err(type_error("Host runner correction authority required"));
            }
            s.ensure_initialized().await?; // await scheduler.js:4284
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let (key, task) = inner.check_owner(&id)?;
                    let differs = |task_key: &str, authority_key: &str| !task.get(task_key).same(&inner.member(&authority, authority_key));
                    let mismatch = differs("rootSessionId", "rootSessionId")
                        || differs("directory", "directory")
                        || if key.is_some() {
                            differs("objectiveId", "objectiveId")
                        } else {
                            let objective = task.get("dispatchObjectiveId");
                            let objective = if objective.is_nullish() { task.get("dispatchGroupId") } else { objective };
                            !objective.same(&inner.member(&authority, "objectiveId"))
                                && !(task.get("dispatchObjectiveId").is_nullish()
                                    && !task.get("dispatchGroupId").is_nullish()
                                    && task.get("dispatchGroupId").same(&inner.member(&authority, "legacyDispatchGroupId")))
                        };
                    if mismatch {
                        return Err(inner.error("task_scope_mismatch", "Check belongs to another objective".into()));
                    }
                    let recheck = inner.member(&authority, "recheck");
                    wait(inner.call_fn(&recheck, Vec::new())?).await?; // await scheduler.js:4295
                    let corrected = V::from_tree(&pol(checks::apply_check_correction(
                        &tree(&task.get("requiredChecks")),
                        &tree(&task.get("requiredCheckReceipts")),
                        &tree(&task.get("requiredCheckCorrections")),
                        &tree(&correction),
                    ))?);
                    let next = super::with(
                        &task,
                        vec![
                            ("requiredChecks", corrected.get("checks")),
                            ("requiredCheckReceipts", corrected.get("receipts")),
                            ("requiredCheckCorrections", corrected.get("history")),
                        ],
                    );
                    inner.commit_check_owner(key.clone(), task, next.clone()).await?; // await scheduler.js:4298
                    done(if key.is_some() { V::from_tree(&tree(&next)) } else { clone_task(&next) })
                }))
            });
            Ok(Resolution::Promise(s.run_exclusive(operation)?))
        })
    }

    /// The member `waiveRequiredChecks(taskId, receipts, authority)` (scheduler.js:4302-4317): the user's waiver,
    /// its authority marked by the module symbol `user-check-waiver`.
    pub(super) fn waive_required_checks(self: &Rc<Self>, id: V, receipts: V, authority: V) -> P {
        let s = self.clone();
        async_fn(async move {
            let marked = !authority.is_nullish() && s.member_symbol(&authority, "user-check-waiver").same(&V::Bool(true));
            if !marked {
                return Err(type_error("Authenticated user waiver authority required"));
            }
            s.ensure_initialized().await?; // await scheduler.js:4304
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let (key, task) = inner.check_owner(&id)?;
                    pol(checks::validate_required_check_receipts(&tree(&receipts), &tree(&task.get("requiredChecks"))))?;
                    let list = receipts.items();
                    if list.is_empty() || list.iter().any(|receipt| !receipt.get("status").is_str("waived")) {
                        return Err(type_error("User waiver receipts required"));
                    }
                    let recheck = inner.member(&authority, "recheck");
                    wait(inner.call_fn(&recheck, Vec::new())?).await?; // await scheduler.js:4312
                    let names: Vec<V> = list.iter().map(|receipt| receipt.get("name")).collect();
                    let mut next_receipts: Vec<V> = task
                        .get("requiredCheckReceipts")
                        .items()
                        .into_iter()
                        .filter(|receipt| !names.iter().any(|name| name.same(&receipt.get("name"))))
                        .collect();
                    next_receipts.extend(V::from_tree(&tree(&receipts)).items());
                    let next = super::with(&task, vec![("requiredCheckReceipts", V::array(next_receipts))]);
                    inner.commit_check_owner(key.clone(), task, next.clone()).await?; // await scheduler.js:4315
                    done(if key.is_some() { V::from_tree(&tree(&next)) } else { clone_task(&next) })
                }))
            });
            Ok(Resolution::Promise(s.run_exclusive(operation)?))
        })
    }

    /// `rootScope`, `key` and `task` of the two check members: an objective's checks by its scope, or a task by its ID.
    fn check_owner(&self, id: &V) -> R<(Option<JsStr>, V)> {
        let key = if matches!(id, V::Obj(_)) { Some(objective_key(id)?) } else { None };
        let task = match &key {
            Some(key) => self.objective_checks.borrow().get(key),
            None if matches!(id, V::Str(_)) => self.tasks.borrow().get(&super::js_str(id)),
            None => None,
        };
        match task {
            Some(task) => Ok((key, task)),
            None => Err(self.error("task_not_found", "Managed task not found".into())),
        }
    }

    /// `if (rootScope) await commitObjectiveChecksLocked(key, task, next); else await commitTaskUpdateLocked(task, next)`.
    fn commit_check_owner(self: &Rc<Self>, key: Option<JsStr>, task: V, next: V) -> P {
        match key {
            Some(key) => self.commit_objective_checks_locked(key, Some(task), next),
            None => self.commit_task_update_locked(task, next, true),
        }
    }
}
