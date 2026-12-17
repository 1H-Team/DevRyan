//! Auto-resume (`scheduler.js:711-840`, `1355-1758`, `2185-2283`): parking a
//! result that a provider limit or an exhausted transport recovery ended, the
//! planning and attempt timers, the provider breakers, the host hooks
//! (`resolveOwnerKey`, `resolveBackupExecution`, `resolveProviderReset`,
//! `attempt`) and the re-arm after a restart. Every await of these functions is
//! marked `// await scheduler.js:N`. The follow-up itself is the host's: its
//! `attempt` hook acknowledges the result (`acknowledgeResult`, refused by the
//! core), so a case reaches that refusal inside the attempt.

use std::cell::RefCell;
use std::rc::Rc;

use devryan_js_layer::jobs::async_fn;
use devryan_js_layer::js::{JsStr, Value};
use devryan_scheduler_policy::{auto_resume, contract, envelope};

use super::{OMap, Op, P, R, Sched, done, error_message, is_terminal, js_max, js_min, js_str, num, pol, refuse, task_id, tree, wait, with};
use crate::value::V;

/// A provider breaker (scheduler.js:278): until, its source, the probing attempt.
pub struct Breaker {
    pub until: Option<f64>,
    pub source: V,
    pub probing: Option<(V, f64)>,
}

/// What auto-resume holds per construction.
#[derive(Default)]
pub struct Resume {
    pub timers: RefCell<OMap<V>>,
    pub breakers: RefCell<OMap<Rc<RefCell<Breaker>>>>,
    pub owner_keys: RefCell<OMap<V>>,
}

/// The options of auto-resume, read at construction (scheduler.js:258-274).
pub struct ResumeOptions {
    pub options: V,
    pub attempt: V,
    pub startup_grace_ms: f64,
    pub probe_stagger_ms: f64,
    pub default_enabled: V,
}

const CATALOG_RETRY_WINDOW_MS: f64 = 90_000.0;

fn breaker_key(provider: &V, owner: &V) -> JsStr {
    let mut key = js_str(provider);
    key.push_units(&[0]);
    key.push_units(js_str(owner).units());
    key
}

/// `managedResultCollectionState(task, envelope)` (managed-wait.js:8-14).
pub fn collection_state(task: Option<&V>, envelope: &V) -> R<&'static str> {
    let Some(task) = task else { return Ok("pending") };
    if !is_terminal(task) || envelope.is_nullish() {
        return Ok("pending");
    }
    if !matches!(envelope.get("action"), V::Null) {
        return Ok("dispositioned");
    }
    let envelope_tree = tree(envelope);
    if auto_resume::is_auto_resume_active(&envelope_tree) {
        return Ok("scheduled");
    }
    let task_tree = tree(task);
    if pol(contract::requires_manual_model_recovery(&task_tree, &envelope_tree))? || pol(contract::is_stopped_recovery_available(&task_tree, &envelope_tree))? {
        return Ok("attention");
    }
    Ok("ready")
}

/// `skipUnverifiedBackup(state, at)` (scheduler.js:88).
fn skip_unverified_backup(state: &V, at: f64) -> bool {
    let error = state.get("lastError");
    !state.get("trigger").is_str("provider_transport")
        && error.get_opt("code").is_str("backup_availability_unknown")
        && (matches!(error.get("at"), V::Num(when) if at >= when + CATALOG_RETRY_WINDOW_MS)
            || matches!(state.get("resetAt"), V::Num(reset) if reset.is_finite() && at >= reset))
}

impl Sched {
    fn resume_options(&self) -> &ResumeOptions {
        self.resume_options.as_ref().expect("auto-resume is configured")
    }

    // -------------------------------------------------------------- timers

    /// `clearAutoResumeTimer(taskId)` (scheduler.js:711).
    pub(super) fn clear_auto_resume_timer(&self, id: &JsStr) -> R<()> {
        let timer = self.resume.timers.borrow_mut().remove(id);
        if let Some(timer) = timer {
            self.cancel(timer)?;
        }
        Ok(())
    }

    /// `armAutoResumeTimer(taskId, delayMs, step)` (scheduler.js:718-733).
    fn arm_auto_resume_timer(self: &Rc<Self>, id: JsStr, delay: f64, step: Rc<dyn Fn() -> P>) -> R<()> {
        self.clear_auto_resume_timer(&id)?;
        if self.shut_down.get() {
            return Ok(());
        }
        let (s, fired) = (self.clone(), id.clone());
        let callback = V::func("", move |_| {
            s.resume.timers.borrow_mut().remove(&fired);
            if s.shut_down.get() {
                return Ok(V::Undef);
            }
            // scheduler.js:724: while dispatch is paused the step is armed again a second later (refused: no case).
            if s.dispatch_closed() {
                refuse("an auto-resume step armed again while dispatch is paused (no recorded case reaches it)");
            }
            let _ = step().catch(|_| refuse("a failed auto-resume step (logger.warn), which no recorded case reaches yet"));
            Ok(V::Undef)
        });
        let timer = self.set_timer(callback, js_max(0.0, delay))?;
        self.resume.timers.borrow_mut().insert(id, timer);
        Ok(())
    }

    /// `scheduleAutoResumePlanning(taskId, generation, delayMs)` (scheduler.js:735).
    fn schedule_auto_resume_planning(self: &Rc<Self>, id: JsStr, generation: V, delay: f64) -> R<()> {
        let (s, task) = (self.clone(), id.clone());
        self.arm_auto_resume_timer(id, delay, Rc::new(move || s.plan_auto_resume(task.clone(), generation.clone())))
    }

    /// `scheduleAutoResumeAttempt(taskId, generation, at)` (scheduler.js:739).
    fn schedule_auto_resume_attempt(self: &Rc<Self>, id: JsStr, generation: V, at: f64) -> R<()> {
        let delay = at - self.now()?;
        let (s, task) = (self.clone(), id.clone());
        self.arm_auto_resume_timer(id, delay, Rc::new(move || s.run_auto_resume_attempt(task.clone(), generation.clone())))
    }

    // -------------------------------------------------------------- owner keys and hooks

    /// `ownerKeyFor(rootSessionId)` (scheduler.js:745).
    pub(super) fn owner_key_for(&self, root: &V) -> V {
        self.resume.owner_keys.borrow().get(&js_str(root)).unwrap_or_else(|| V::str(""))
    }

    /// `resolveAutoResumeOwnerKey(rootSessionId)` (scheduler.js:747-764).
    pub(super) fn resolve_auto_resume_owner_key(self: &Rc<Self>, root: V) -> P {
        let s = self.clone();
        async_fn(async move {
            let key = js_str(&root);
            if let Some(known) = s.resume.owner_keys.borrow().get(&key) {
                return done(known);
            }
            let hook = s.member(&s.resume_options().options, "resolveOwnerKey");
            let resolved = if hook.is_function() {
                let input = V::object(vec![("rootSessionId", root.clone())]);
                match s.call_fn(&hook, vec![input]) {
                    Ok(value) => wait(value).await, // await scheduler.js:752
                    Err(error) => Err(error),
                }
            } else {
                refuse("auto-resume without resolveOwnerKey, which no recorded case reaches yet")
            };
            let owner = match resolved {
                Ok(value) => {
                    if matches!(value, V::Str(_)) {
                        value
                    } else {
                        V::str("")
                    }
                }
                Err(error) => {
                    // scheduler.js:755-760: warned, '' answered and not kept.
                    s.warn(
                        "[ManagedOrchestration] Failed to resolve auto-resume owner key",
                        V::object(vec![("rootSessionId", root.clone()), ("error", V::Str(error_message(&error)))]),
                    )?;
                    return done(V::str(""));
                }
            };
            s.resume.owner_keys.borrow_mut().insert(key, owner.clone());
            done(owner)
        })
    }

    /// `resolveAutoResumeHook(name, input)` (scheduler.js:766-778).
    fn resolve_auto_resume_hook(self: &Rc<Self>, name: &'static str, input: V) -> P {
        let s = self.clone();
        async_fn(async move {
            let hook = s.member(&s.resume_options().options, name);
            if !hook.is_function() {
                return done(V::Null);
            }
            let answer = match s.call_fn(&hook, vec![input]) {
                Ok(value) => wait(value).await, // await scheduler.js:770
                Err(error) => Err(error),
            };
            match answer {
                Ok(value) => done(if value.is_nullish() { V::Null } else { value }),
                Err(error) => {
                    // scheduler.js:771-776
                    s.warn(
                        &format!("[ManagedOrchestration] Auto-resume {name} failed"),
                        V::object(vec![("error", V::Str(error_message(&error)))]),
                    )?;
                    done(V::Null)
                }
            }
        })
    }

    // -------------------------------------------------------------- breakers (scheduler.js:780-838)

    fn breaker(&self, provider: &V, owner: &V) -> Option<Rc<RefCell<Breaker>>> {
        self.resume.breakers.borrow().get(&breaker_key(provider, owner))
    }

    fn prune_provider_breaker_locked(&self, provider: &V, owner: &V) -> R<()> {
        let key = breaker_key(provider, owner);
        let Some(breaker) = self.resume.breakers.borrow().get(&key) else {
            return Ok(());
        };
        let (probing, until) = {
            let breaker = breaker.borrow();
            (breaker.probing.is_some(), breaker.until)
        };
        if !probing {
            let expired = match until {
                None => true,
                Some(until) => until <= self.now()?,
            };
            if expired {
                self.resume.breakers.borrow_mut().delete(&key);
            }
        }
        Ok(())
    }

    pub(super) fn clear_provider_probe_locked(&self, provider: &V, owner: &V, task: &V) -> R<()> {
        if let Some(breaker) = self.breaker(provider, owner) {
            let mut breaker = breaker.borrow_mut();
            if breaker.probing.as_ref().is_some_and(|(probing, _)| probing.same(task)) {
                breaker.probing = None;
            }
        }
        self.prune_provider_breaker_locked(provider, owner)
    }

    /// `breakerUntilLocked(providerId, ownerKey)`.
    fn breaker_until_locked(&self, provider: &V, owner: &V) -> R<V> {
        let Some(breaker) = self.breaker(provider, owner) else { return Ok(V::Null) };
        let (until, source) = {
            let breaker = breaker.borrow();
            (breaker.until, breaker.source.clone())
        };
        let Some(until) = until else { return Ok(V::Null) };
        if until <= self.now()? {
            return Ok(V::Null);
        }
        Ok(V::object(vec![("until", V::Num(until)), ("source", source)]))
    }

    fn mark_provider_limited_locked(&self, provider: &V, owner: &V, until: &V, source: V) -> R<()> {
        let key = breaker_key(provider, owner);
        let next = match until {
            V::Num(at) if at.is_finite() && *at > self.now()? => Some(*at),
            _ => None,
        };
        let existing = self.resume.breakers.borrow().get(&key);
        match existing {
            None => {
                if let Some(next) = next {
                    self.resume.breakers.borrow_mut().insert(
                        key,
                        Rc::new(RefCell::new(Breaker {
                            until: Some(next),
                            source,
                            probing: None,
                        })),
                    );
                }
            }
            Some(breaker) => {
                let mut breaker = breaker.borrow_mut();
                if let Some(next) = next
                    && (breaker.until.is_none() || breaker.until.is_some_and(|until| next > until))
                {
                    breaker.until = Some(next);
                    breaker.source = source;
                }
            }
        }
        Ok(())
    }

    fn set_provider_probe_locked(&self, provider: &V, owner: &V, task: V, since: f64) {
        let key = breaker_key(provider, owner);
        let existing = self.resume.breakers.borrow().get(&key);
        match existing {
            Some(breaker) => breaker.borrow_mut().probing = Some((task, since)),
            None => {
                self.resume.breakers.borrow_mut().insert(
                    key,
                    Rc::new(RefCell::new(Breaker {
                        until: None,
                        source: V::Null,
                        probing: Some((task, since)),
                    })),
                );
            }
        }
    }

    // -------------------------------------------------------------- lineage

    /// `resolveAutoResumeOriginLocked(task)` (scheduler.js:1355-1366).
    fn resolve_auto_resume_origin_locked(&self, task: &V) -> V {
        let mut current = task.clone();
        let mut seen = vec![task.get("taskId")];
        loop {
            let prior_id = current.get("priorTaskId");
            if !prior_id.truthy() || seen.iter().any(|id| id.same(&prior_id)) {
                break;
            }
            let key = js_str(&prior_id);
            let prior = self.tasks.borrow().get(&key);
            let prior_state = self
                .result_envelopes
                .borrow()
                .get(&key)
                .map(|envelope| envelope.get("autoResume"))
                .unwrap_or(V::Null);
            let Some(prior) = prior else { break };
            if !prior_state.truthy() || !prior_state.get("lastAttemptTaskId").same(&current.get("taskId")) {
                break;
            }
            seen.push(prior.get("taskId"));
            current = prior;
        }
        V::object(vec![
            ("providerId", current.get("providerId")),
            ("modelId", current.get("modelId")),
            ("variant", current.get("variant")),
        ])
    }

    /// `resolveAutoResumeCycleLocked(task, origin)` (scheduler.js:1370-1390): `{ recoveryCycleTaskId, backupAttemptTaskId }`.
    fn resolve_auto_resume_cycle_locked(&self, task: &V, origin: &V) -> (V, V) {
        let mut current = Some(task.clone());
        let mut backup = V::Null;
        let mut seen: Vec<V> = Vec::new();
        while let Some(at) = current.clone() {
            if seen.iter().any(|id| id.same(&at.get("taskId"))) {
                break;
            }
            seen.push(at.get("taskId"));
            if at.get("providerId").same(&origin.get("providerId")) && at.get("modelId").same(&origin.get("modelId")) {
                return (at.get("taskId"), backup);
            }
            if backup.is_nullish() {
                backup = at.get("taskId");
            }
            let id = task_id(&at);
            let saved = self
                .result_envelopes
                .borrow()
                .get(&id)
                .map(|envelope| envelope.get("autoResume"))
                .unwrap_or(V::Undef);
            let cycle = saved.get_opt("recoveryCycleTaskId");
            if cycle.truthy() {
                return (cycle, backup);
            }
            let prior_id = at.get("priorTaskId");
            let prior = if prior_id.truthy() {
                self.tasks.borrow().get(&js_str(&prior_id))
            } else {
                None
            };
            let Some(prior) = prior else { break };
            let prior_state = self
                .result_envelopes
                .borrow()
                .get(&task_id(&prior))
                .map(|envelope| envelope.get("autoResume"))
                .unwrap_or(V::Undef);
            if !prior_state.get_opt("lastAttemptTaskId").same(&at.get("taskId")) {
                break;
            }
            current = Some(prior);
        }
        (task.get("taskId"), backup)
    }

    /// `autoResumeAttemptKey(taskId, state)` (scheduler.js:1392).
    fn auto_resume_attempt_key(id: &V, state: &V) -> JsStr {
        JsStr::from(format!(
            "auto-resume:{}:{}:{}",
            js_str(id),
            js_str(&state.get("cancelGeneration")),
            js_str(&state.get("attemptCount"))
        ))
    }

    // -------------------------------------------------------------- envelopes

    /// `commitEnvelopeUpdateLocked(previous, next)` (scheduler.js:969-1000), with no follow-up task.
    pub(super) fn commit_envelope_update_locked(self: &Rc<Self>, previous: V, next: V) -> P {
        self.commit_envelope_update_with(previous, next, None)
    }

    /// `commitEnvelopeUpdateLocked(previous, next, followUpTask)` (scheduler.js:969-1000).
    pub(super) fn commit_envelope_update_with(self: &Rc<Self>, previous: V, next: V, follow_up: Option<V>) -> P {
        let s = self.clone();
        async_fn(async move {
            let id = task_id(&next);
            let task = s.tasks.borrow().get(&id);
            let changed = !previous.get("action").same(&next.get("action"))
                || !previous.get("followUpTaskId").same(&next.get("followUpTaskId"))
                || collection_state(task.as_ref(), &previous)? != collection_state(task.as_ref(), &next)?;
            let sequence = if changed {
                V::Num(s.next_result_sequence_locked())
            } else {
                previous.get("sequence")
            };
            let next = with(&next, vec![("sequence", sequence)]);
            pol(envelope::validate_managed_task_result_envelope(&tree(&next)))?;
            if !previous.get("taskId").same(&next.get("taskId")) || !previous.get("envelopeId").same(&next.get("envelopeId")) {
                return Err(s.error("result_identity_changed", "result envelope identity is immutable".into()));
            }
            let created = follow_up.filter(|task| !s.tasks.borrow().has(&task_id(task)));
            if let Some(created) = &created {
                s.tasks.borrow_mut().set(task_id(created), created.clone());
                s.idempotency_index.borrow_mut().insert(
                    super::index_key(&created.get("rootSessionId"), &created.get("idempotencyKey")),
                    task_id(created),
                );
            }
            s.result_envelopes.borrow_mut().set(id.clone(), next.clone());
            if let Err(error) = s.persist_locked().await {
                // await scheduler.js:987
                s.result_envelopes.borrow_mut().set(task_id(&previous), previous.clone());
                if let Some(created) = &created {
                    s.tasks.borrow_mut().delete(&task_id(created));
                    s.idempotency_index
                        .borrow_mut()
                        .remove(&super::index_key(&created.get("rootSessionId"), &created.get("idempotencyKey")));
                }
                return Err(error);
            }
            if let Some(created) = &created {
                s.queue_task_publication(created)?;
            }
            if let Some(task) = &task {
                s.queue_task_publication(task)?;
            }
            s.notify_result_action_waiters(&next);
            if let Some(task) = &task {
                s.notify_result_collection_waiters(&task.get("rootSessionId"))?;
            }
            done(V::Undef)
        })
    }

    /// `commitAutoResumeStateLocked(envelope, patch)` (scheduler.js:1396-1401).
    fn commit_auto_resume_state_locked(self: &Rc<Self>, envelope: V, patch: Vec<(&'static str, V)>) -> P {
        let s = self.clone();
        async_fn(async move {
            let state = envelope.get("autoResume");
            let revision = num(&state.get("revision"), "revision") + 1.0;
            let mut changes = patch;
            changes.push(("revision", V::Num(revision)));
            let next = with(&state, changes);
            let updated = with(&envelope, vec![("autoResume", next.clone())]);
            s.commit_envelope_update_locked(envelope, updated).await?; // await scheduler.js:1399
            done(next)
        })
    }

    /// `commitAutoResumeExhaustedLocked(envelope, reason)` (scheduler.js:1403-1411).
    fn commit_auto_resume_exhausted_locked(self: &Rc<Self>, envelope: V, reason: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.clear_auto_resume_timer(&task_id(&envelope))?;
            let patch = vec![
                ("state", V::str("exhausted")),
                ("reason", reason),
                ("nextAttemptAt", V::Null),
                ("target", V::Null),
            ];
            let next = s.commit_auto_resume_state_locked(envelope, patch).await?; // await scheduler.js:1405
            done(next)
        })
    }

    fn clear_provider_breaker_locked(&self, provider: &V, owner: &V) {
        self.resume.breakers.borrow_mut().delete(&breaker_key(provider, owner));
    }

    // -------------------------------------------------------------- park, plan, attempt

    /// `parkAutoResumeLocked(task, { planningDelayMs })` (scheduler.js:1440-1523).
    pub(super) fn park_auto_resume(self: &Rc<Self>, task: V, planning_delay: f64) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.resume_options.is_none() || s.removal_held(&task) {
                return done(V::Undef);
            }
            let id = task_id(&task);
            let envelope = s.result_envelopes.borrow().get(&id);
            let Some(envelope) = envelope else { return done(V::Undef) };
            if !matches!(envelope.get("autoResume"), V::Null) {
                return done(V::Undef);
            }
            let prior_id = task.get("priorTaskId");
            let prior_envelope = if prior_id.truthy() {
                s.result_envelopes.borrow().get(&js_str(&prior_id))
            } else {
                None
            };
            let prior_state = prior_envelope
                .as_ref()
                .map(|prior| prior.get("autoResume"))
                .filter(|state| !state.is_nullish())
                .unwrap_or(V::Null);
            let continues = prior_state.truthy()
                && (prior_state.get("state").is_str("attempting") || prior_state.get("state").is_str("superseded"))
                && (prior_state.get("lastAttemptTaskId").same(&task.get("taskId"))
                    || (matches!(prior_state.get("lastAttemptTaskId"), V::Null)
                        && matches!(task.get("idempotencyKey"), V::Str(ref key) if *key == Self::auto_resume_attempt_key(&prior_envelope.as_ref().expect("a prior envelope").get("taskId"), &prior_state))));
            let eligible = pol(auto_resume::is_auto_resume_eligible(&tree(&task), &tree(&envelope)))?;
            let owner = s.owner_key_for(&task.get("rootSessionId"));
            if continues {
                // The settlement of a follow-up an attempt started (scheduler.js:1460-1495).
                let prior_envelope = prior_envelope.clone().expect("a prior envelope");
                if prior_state.get("trigger").is_str("provider_transport") {
                    // A transport incident carries no evidence about provider quota health.
                } else if task.get("status").is_str("completed") || !matches!(task.get("firstAssistantPartAt"), V::Null) {
                    s.clear_provider_breaker_locked(&task.get("providerId"), &owner);
                } else if devryan_scheduler_policy::retry::is_definite_provider_usage_limit(&tree(&task.get("failureReason"))) {
                    s.mark_provider_limited_locked(&task.get("providerId"), &owner, &envelope.get("providerResetAt"), V::str("opencode_status"))?;
                    s.clear_provider_probe_locked(&task.get("providerId"), &owner, &task.get("taskId"))?;
                } else {
                    s.clear_provider_probe_locked(&task.get("providerId"), &owner, &task.get("taskId"))?;
                }
                s.clear_auto_resume_timer(&task_id(&prior_envelope))?;
                let mut changes: Vec<(&str, V)> = Vec::new();
                if matches!(prior_envelope.get("action"), V::Null) {
                    changes.push(("acknowledgedAt", V::Num(s.now()?)));
                    changes.push(("action", V::str("retry_in_place")));
                    changes.push(("followUpTaskId", task.get("taskId")));
                }
                let state = if task.get("status").is_str("completed") {
                    "succeeded"
                } else if eligible {
                    "superseded"
                } else {
                    "ended"
                };
                let revision = num(&prior_state.get("revision"), "revision") + 1.0;
                changes.push((
                    "autoResume",
                    with(
                        &prior_state,
                        vec![
                            ("state", V::str(state)),
                            ("lastAttemptTaskId", task.get("taskId")),
                            ("nextAttemptAt", V::Null),
                            ("revision", V::Num(revision)),
                        ],
                    ),
                ));
                let updated = with(&prior_envelope, changes);
                s.commit_envelope_update_locked(prior_envelope.clone(), updated).await?; // await scheduler.js:1481
                s.claims.borrow_mut().delete(&task_id(&prior_envelope)); // scheduler.js:1492
            }
            if !eligible {
                return done(V::Undef);
            }
            let at = s.now()?;
            let transport = task.get("transportRecovery").get_opt("phase").is_str("exhausted");
            let origin = s.resolve_auto_resume_origin_locked(&task);
            let primary = task.get("providerId").same(&origin.get("providerId")) && task.get("modelId").same(&origin.get("modelId"));
            let origin_reset = if primary {
                envelope.get("providerResetAt")
            } else if continues {
                // A backup's rejection keeps what the lineage knew about the origin (scheduler.js:1502-1504).
                prior_state.get("resetAt")
            } else {
                V::Null
            };
            let enabled = if prior_state.truthy() {
                prior_state.get("enabled")
            } else {
                s.resume_options().default_enabled.clone()
            };
            let prior = if continues && (!transport || prior_state.get("trigger").is_str("provider_transport")) {
                with(&prior_state, vec![("state", V::str("attempting")), ("lastAttemptTaskId", task.get("taskId"))])
            } else {
                V::Null
            };
            let initial = V::from_tree(&pol(auto_resume::initial_auto_resume_state(
                &Value::Number(at),
                &tree(&enabled),
                &tree(&origin_reset),
                &tree(&prior),
                &tree(&task.get("taskId")),
            ))?);
            let base = if primary && !transport {
                V::from_tree(&pol(auto_resume::record_provider_rejection(
                    &tree(&initial),
                    &Value::Number(at),
                    &tree(&origin_reset),
                ))?)
            } else {
                initial
            };
            let mut props = base.spread();
            if transport {
                props.set("trigger", V::str("provider_transport"));
            }
            let (cycle, backup) = s.resolve_auto_resume_cycle_locked(&task, &origin);
            props.set("recoveryCycleTaskId", cycle);
            props.set("backupAttemptTaskId", backup);
            let state = V::from_props(props);
            let parked = with(&state, vec![("state", V::str("planning")), ("revision", V::Num(1.0))]);
            let updated = with(&envelope, vec![("autoResume", parked)]);
            s.commit_envelope_update_locked(envelope, updated).await?; // await scheduler.js:1518
            if state.get("enabled").truthy() {
                s.schedule_auto_resume_planning(id, state.get("cancelGeneration"), planning_delay)?;
            }
            done(V::Undef)
        })
    }

    /// `planAutoResume(taskId, generation)` (scheduler.js:1525-1606).
    fn plan_auto_resume(self: &Rc<Self>, id: JsStr, generation: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.shut_down.get() || s.resume_options.is_none() {
                return done(V::Undef);
            }
            let task = s.tasks.borrow().get(&id);
            let envelope = s.result_envelopes.borrow().get(&id);
            let (Some(task), Some(envelope)) = (task, envelope) else {
                return done(V::Undef);
            };
            if !auto_resume::is_auto_resume_active(&tree(&envelope)) || !envelope.get("autoResume").get("cancelGeneration").same(&generation) {
                return done(V::Undef);
            }
            let origin = s.resolve_auto_resume_origin_locked(&task);
            let owner = s.resolve_auto_resume_owner_key(task.get("rootSessionId")).await?; // await scheduler.js:1539
            let backup_input = V::object(vec![
                ("taskId", task.get("taskId")),
                ("autoResumeGeneration", generation.clone()),
                ("rootSessionId", task.get("rootSessionId")),
                ("directory", task.get("directory")),
                ("agent", task.get("agent")),
                ("providerId", origin.get("providerId")),
                ("modelId", origin.get("modelId")),
            ]);
            let backup = s.resolve_auto_resume_hook("resolveBackupExecution", backup_input).await?; // await scheduler.js:1540
            let provider_reset = if envelope.get("autoResume").get("trigger").is_str("provider_transport") {
                V::Null
            } else {
                let input = V::object(vec![
                    ("providerId", origin.get("providerId")),
                    ("ownerKey", owner.clone()),
                    ("directory", task.get("directory")),
                    ("rootSessionId", task.get("rootSessionId")),
                ]);
                s.resolve_auto_resume_hook("resolveProviderReset", input).await? // await scheduler.js:1549
            };
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let s = inner;
                    if s.shut_down.get() {
                        return done(V::Undef);
                    }
                    let current = s.tasks.borrow().get(&id);
                    let previous = s.result_envelopes.borrow().get(&id);
                    let (Some(current), Some(previous)) = (current, previous) else {
                        return done(V::Undef);
                    };
                    if !matches!(previous.get("action"), V::Null) || !auto_resume::is_auto_resume_active(&tree(&previous)) {
                        return done(V::Undef);
                    }
                    let (cycle, backup_attempt) = s.resolve_auto_resume_cycle_locked(&current, &origin);
                    let state = with(
                        &previous.get("autoResume"),
                        vec![("recoveryCycleTaskId", cycle), ("backupAttemptTaskId", backup_attempt)],
                    );
                    if !state.get("cancelGeneration").same(&generation) || !(state.get("state").is_str("planning") || state.get("state").is_str("scheduled")) {
                        return done(V::Undef);
                    }
                    let at = s.now()?;
                    if !state.get("trigger").is_str("provider_transport") {
                        let source = state.get("resetSource");
                        let source = if source.is_nullish() { V::str("opencode_status") } else { source };
                        s.mark_provider_limited_locked(&origin.get("providerId"), &owner, &state.get("resetAt"), source)?;
                    }
                    if provider_reset.truthy()
                        && !matches!(provider_reset.get("limited"), V::Bool(false))
                        && matches!(provider_reset.get("resetAt"), V::Num(at) if at.is_finite())
                    {
                        s.mark_provider_limited_locked(&origin.get("providerId"), &owner, &provider_reset.get("resetAt"), V::str("meridian_quota"))?;
                    }
                    let backup = if skip_unverified_backup(&state, at) { V::Null } else { backup };
                    let failure: RefCell<Option<V>> = RefCell::new(None);
                    let breaker_until = |provider: &Value| -> Value {
                        match s.breaker_until_locked(&V::from_tree(provider), &owner).map(|value| tree(&value)) {
                            Ok(value) => value,
                            Err(error) => {
                                failure.borrow_mut().get_or_insert(error);
                                Value::Null
                            }
                        }
                    };
                    let (now_tree, task_tree, state_tree, backup_tree, reset_tree, origin_tree) = (
                        Value::Number(at),
                        tree(&current),
                        tree(&state),
                        tree(&backup),
                        tree(&provider_reset),
                        tree(&origin),
                    );
                    let read_only = Value::Bool(s.cursor_read_only);
                    let plan = auto_resume::plan_auto_resume_attempt(&auto_resume::PlanInput {
                        now: &now_tree,
                        task: &task_tree,
                        state: &state_tree,
                        backup: &backup_tree,
                        breaker_until: Some(&breaker_until),
                        provider_reset: &reset_tree,
                        origin: &origin_tree,
                        cursor_read_only: &read_only,
                    });
                    if let Some(error) = failure.borrow_mut().take() {
                        return Err(error);
                    }
                    let plan = V::from_tree(&pol(plan)?);
                    if !plan.get("state").is_str("scheduled") {
                        s.commit_auto_resume_exhausted_locked(previous, plan.get("reason")).await?; // await scheduler.js:1591
                        return done(V::Undef);
                    }
                    let or_null = |value: V| if value.is_nullish() { V::Null } else { value };
                    let patch = vec![
                        ("recoveryCycleTaskId", state.get("recoveryCycleTaskId")),
                        ("backupAttemptTaskId", state.get("backupAttemptTaskId")),
                        ("state", V::str("scheduled")),
                        ("nextAttemptAt", plan.get("nextAttemptAt")),
                        ("target", plan.get("target")),
                        ("resetAt", or_null(plan.get("resetAt"))),
                        ("resetSource", or_null(plan.get("resetSource"))),
                        ("reason", V::Null),
                    ];
                    s.commit_auto_resume_state_locked(previous, patch).await?; // await scheduler.js:1594
                    s.schedule_auto_resume_attempt(id.clone(), generation.clone(), num(&plan.get("nextAttemptAt"), "nextAttemptAt"))?;
                    done(V::Undef)
                }))
            });
            s.run_exclusive(operation)?.await?; // await scheduler.js:1555
            done(V::Undef)
        })
    }

    /// `runAutoResumeAttempt(taskId, generation)` (scheduler.js:1608-1751).
    fn run_auto_resume_attempt(self: &Rc<Self>, id: JsStr, generation: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.shut_down.get() || s.resume_options.is_none() {
                return done(V::Undef);
            }
            let params: Rc<RefCell<Option<V>>> = Rc::new(RefCell::new(None));
            let owner: Rc<RefCell<V>> = Rc::new(RefCell::new(V::str("")));
            let target: Rc<RefCell<V>> = Rc::new(RefCell::new(V::Null));
            let (inner, out, owned, aimed, key) = (s.clone(), params.clone(), owner.clone(), target.clone(), id.clone());
            let generation_inner = generation.clone();
            let first: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let s = inner;
                    if s.shut_down.get() {
                        return done(V::Undef);
                    }
                    let task = s.tasks.borrow().get(&key);
                    let previous = s.result_envelopes.borrow().get(&key);
                    let (Some(task), Some(previous)) = (task, previous) else {
                        return done(V::Undef);
                    };
                    if s.removal_held(&task) || !matches!(previous.get("action"), V::Null) || !auto_resume::is_auto_resume_active(&tree(&previous)) {
                        return done(V::Undef);
                    }
                    let state = previous.get("autoResume");
                    if !state.get("cancelGeneration").same(&generation_inner) || !state.get("state").is_str("scheduled") || !state.get("target").truthy() {
                        return done(V::Undef);
                    }
                    let at = s.now()?;
                    *owned.borrow_mut() = s.owner_key_for(&task.get("rootSessionId"));
                    let owner = owned.borrow().clone();
                    let provider = state.get("target").get("providerId");
                    *aimed.borrow_mut() = provider.clone();
                    let breaker = s.breaker(&provider, &owner);
                    let (until, probing) = match &breaker {
                        Some(breaker) => {
                            let breaker = breaker.borrow();
                            (breaker.until, breaker.probing.clone())
                        }
                        None => (None, None),
                    };
                    if let Some(until) = until
                        && until > at
                    {
                        if state.get("target").get("kind").is_str("backup") {
                            refuse("a backup attempt behind an open breaker, which no recorded case reaches yet");
                        }
                        // rearmAt(breaker.until)
                        s.commit_auto_resume_state_locked(previous, vec![("nextAttemptAt", V::Num(until))]).await?; // await scheduler.js:1634 (rearmAt: 1624)
                        s.schedule_auto_resume_attempt(key.clone(), generation_inner.clone(), until)?;
                        return done(V::Undef);
                    }
                    if let Some((probe, since)) = probing
                        && !probe.same(&task.get("taskId"))
                        && at - since < s.resume_options().probe_stagger_ms
                    {
                        let next = since + s.resume_options().probe_stagger_ms;
                        s.commit_auto_resume_state_locked(previous, vec![("nextAttemptAt", V::Num(next))]).await?; // await scheduler.js:1642 (rearmAt: 1624)
                        s.schedule_auto_resume_attempt(key.clone(), generation_inner.clone(), next)?;
                        return done(V::Undef);
                    }
                    let cap = if state.get("trigger").is_str("provider_transport") {
                        1.0
                    } else {
                        auto_resume::AUTO_RESUME_MAX_ATTEMPTS
                    };
                    let attempts = num(&state.get("attemptCount"), "attemptCount");
                    if attempts >= cap {
                        s.commit_auto_resume_exhausted_locked(previous, V::str("attempt_cap")).await?; // await scheduler.js:1646
                        return done(V::Undef);
                    }
                    if at >= num(&state.get("expiresAt"), "expiresAt") {
                        s.commit_auto_resume_exhausted_locked(previous, V::str("time_cap")).await?; // await scheduler.js:1650
                        return done(V::Undef);
                    }
                    let patch = vec![
                        ("state", V::str("attempting")),
                        ("attemptCount", V::Num(attempts + 1.0)),
                        ("lastAttemptAt", V::Num(at)),
                        ("nextAttemptAt", V::Null),
                    ];
                    s.commit_auto_resume_state_locked(previous, patch).await?; // await scheduler.js:1653
                    if !state.get("trigger").is_str("provider_transport") {
                        s.set_provider_probe_locked(&provider, &owner, task.get("taskId"), at);
                    }
                    let current = s.result_envelopes.borrow().get(&key).unwrap_or(V::Null);
                    *out.borrow_mut() = Some(V::from_tree(&pol(auto_resume::build_auto_resume_acknowledge_params(
                        &tree(&task),
                        &tree(&current),
                    ))?));
                    done(V::Undef)
                }))
            });
            s.run_exclusive(first)?.await?; // await scheduler.js:1613
            let Some(params) = params.borrow_mut().take() else { return done(V::Undef) };
            let attempt = s.resume_options().attempt.clone();
            let outcome = match s.call_fn(&attempt, vec![params]) {
                Ok(value) => wait(value).await, // await scheduler.js:1666
                Err(error) => Err(error),
            };
            let outcome = match outcome {
                Ok(value) => value,
                Err(error) => V::object(vec![
                    ("outcome", V::str("rejected")),
                    ("code", V::str("attempt_failed")),
                    ("message", V::Str(error_message(&error))),
                ]),
            };
            let inner = s.clone();
            let second: Op = Box::new(move || Ok(inner.settle_auto_resume_attempt(id, generation, outcome, owner.borrow().clone(), target.borrow().clone())));
            s.run_exclusive(second)?.await?; // await scheduler.js:1675
            done(V::Undef)
        })
    }

    /// The second exclusive section of runAutoResumeAttempt (scheduler.js:1676-1750).
    fn settle_auto_resume_attempt(self: &Rc<Self>, id: JsStr, generation: V, outcome: V, owner: V, target: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.shut_down.get() {
                return done(V::Undef);
            }
            let previous = s.result_envelopes.borrow().get(&id);
            let Some(previous) = previous else { return done(V::Undef) };
            let state = previous.get("autoResume");
            if !state.truthy() || !state.get("cancelGeneration").same(&generation) {
                return done(V::Undef);
            }
            let kind = outcome.get_opt("outcome");
            if kind.is_str("started") && !matches!(previous.get("action"), V::Null) {
                return done(V::Undef);
            }
            if !state.get("state").is_str("attempting") {
                return done(V::Undef);
            }
            let at = s.now()?;
            s.clear_provider_probe_locked(&target, &owner, &V::Str(id.clone()))?;
            let transport = state.get("trigger").is_str("provider_transport");
            if transport && kind.is_str("rejected") && outcome.get("code").is_str("backup_unavailable") {
                s.commit_auto_resume_exhausted_locked(previous, V::str("backup_unavailable")).await?; // await scheduler.js:1686
                return done(V::Undef);
            }
            let attempts = num(&state.get("attemptCount"), "attemptCount");
            if kind.is_str("deferred") {
                let retry = match outcome.get("retryAfterMs") {
                    V::Num(ms) if ms.is_finite() => js_max(0.0, ms),
                    _ => auto_resume::AUTO_RESUME_HOST_RETRY_MS,
                };
                let catalog_unknown =
                    !transport && state.get("target").get_opt("kind").is_str("backup") && outcome.get("reason").is_str("backup_availability_unknown");
                let last_error = if catalog_unknown {
                    let since = if state.get("lastError").get_opt("code").is_str("backup_availability_unknown") {
                        state.get("lastError").get("at")
                    } else {
                        V::Num(at)
                    };
                    V::object(vec![
                        ("code", V::str("backup_availability_unknown")),
                        ("message", V::str("Backup model availability could not be verified")),
                        ("at", since),
                    ])
                } else {
                    state.get("lastError")
                };
                let replan = catalog_unknown && skip_unverified_backup(&with(&state, vec![("lastError", last_error.clone())]), at);
                let next = if catalog_unknown {
                    let reset = match state.get("resetAt") {
                        V::Num(reset) if reset.is_finite() => reset,
                        _ => f64::INFINITY,
                    };
                    js_min(js_min(at + retry, num(&last_error.get("at"), "lastError.at") + CATALOG_RETRY_WINDOW_MS), reset)
                } else {
                    at + retry
                };
                let patch = vec![
                    ("state", V::str(if replan { "planning" } else { "scheduled" })),
                    ("attemptCount", V::Num(js_max(0.0, attempts - 1.0))),
                    ("lastError", last_error),
                    ("nextAttemptAt", if replan { V::Null } else { V::Num(next) }),
                ];
                s.commit_auto_resume_state_locked(previous, patch).await?; // await scheduler.js:1704
                if replan {
                    s.schedule_auto_resume_planning(id, generation, 0.0)?;
                } else {
                    s.schedule_auto_resume_attempt(id, generation, next)?;
                }
                return done(V::Undef);
            }
            let code = if kind.is_str("started") {
                V::str("attempt_unacknowledged")
            } else if matches!(outcome.get_opt("code"), V::Str(ref code) if !code.is_empty()) {
                outcome.get("code")
            } else {
                V::str("attempt_rejected")
            };
            let message = if matches!(outcome.get_opt("message"), V::Str(_)) {
                outcome.get("message")
            } else {
                V::str("Auto-resume attempt was rejected by the host")
            };
            let last_error = V::object(vec![("code", code), ("message", message), ("at", V::Num(at))]);
            let failures = num(&state.get("hostFailures"), "hostFailures") + 1.0;
            if failures >= auto_resume::AUTO_RESUME_MAX_HOST_FAILURES {
                s.clear_auto_resume_timer(&id)?;
                let patch = vec![
                    ("state", V::str("exhausted")),
                    ("reason", V::str("host_failures")),
                    ("attemptCount", V::Num(js_max(0.0, attempts - 1.0))),
                    ("hostFailures", V::Num(failures)),
                    ("lastError", last_error),
                    ("nextAttemptAt", V::Null),
                ];
                s.commit_auto_resume_state_locked(previous, patch).await?; // await scheduler.js:1727
                return done(V::Undef);
            }
            let next = at + auto_resume::AUTO_RESUME_HOST_RETRY_MS;
            let replan_backup = kind.is_str("rejected")
                && (outcome.get("code").is_str("backup_changed") || outcome.get("code").is_str("backup_unavailable"))
                && state.get("target").get_opt("kind").is_str("backup");
            let patch = vec![
                ("state", V::str(if replan_backup { "planning" } else { "scheduled" })),
                ("attemptCount", V::Num(js_max(0.0, attempts - 1.0))),
                ("hostFailures", V::Num(failures)),
                ("lastError", last_error),
                ("nextAttemptAt", if replan_backup { V::Null } else { V::Num(next) }),
            ];
            s.commit_auto_resume_state_locked(previous, patch).await?; // await scheduler.js:1741
            if replan_backup {
                s.schedule_auto_resume_planning(id, generation, 0.0)?;
            } else {
                s.schedule_auto_resume_attempt(id, generation, next)?;
            }
            done(V::Undef)
        })
    }

    // -------------------------------------------------------------- restart

    /// The roots of initialize's auto-resume step (scheduler.js:2364-2367): those of the active envelopes, once each,
    /// in envelope order. The step's awaits are inline in `initialize_activate`, as the JavaScript's are (O0h fix
    /// round: a helper's own promise awaited there cost one job the JavaScript does not take).
    pub(super) fn auto_resume_roots(&self) -> Vec<V> {
        let mut roots: Vec<V> = Vec::new();
        for envelope in self.result_envelopes.borrow().values() {
            if auto_resume::is_auto_resume_active(&tree(&envelope)) {
                let root = envelope.get("rootSessionId");
                if !roots.iter().any(|known| known.same(&root)) {
                    roots.push(root);
                }
            }
        }
        roots
    }

    /// `rearmAutoResumeLocked()` (scheduler.js:2185-2283).
    pub(super) fn rearm_auto_resume_locked(self: &Rc<Self>) -> P {
        let s = self.clone();
        async_fn(async move {
            if s.shut_down.get() || s.resume_options.is_none() {
                return done(V::Undef);
            }
            let at = s.now()?;
            let grace = s.resume_options().startup_grace_ms;
            let mut ordered = s.result_envelopes.borrow().values();
            ordered.sort_by(|left, right| {
                let order = num(&left.get("sequence"), "sequence") - num(&right.get("sequence"), "sequence");
                order.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
            });
            for envelope in &ordered {
                let task = s.tasks.borrow().get(&task_id(envelope));
                let Some(task) = task else { continue };
                if s.removal_held(&task) || !auto_resume::is_auto_resume_active(&tree(envelope)) {
                    continue;
                }
                let state = envelope.get("autoResume");
                let owner = s.owner_key_for(&task.get("rootSessionId"));
                let origin = s.resolve_auto_resume_origin_locked(&task);
                if matches!(state.get("resetAt"), V::Num(reset) if reset > at) {
                    let source = state.get("resetSource");
                    let source = if source.is_nullish() { V::str("opencode_status") } else { source };
                    s.mark_provider_limited_locked(&origin.get("providerId"), &owner, &state.get("resetAt"), source)?;
                }
                let generation = state.get("cancelGeneration");
                if state.get("state").is_str("attempting") {
                    let follow_up = if !matches!(envelope.get("action"), V::Null) {
                        refuse("re-arming an attempt whose result was acknowledged, which no recorded case reaches yet")
                    } else {
                        let key = super::index_key(&task.get("rootSessionId"), &V::Str(Self::auto_resume_attempt_key(&task.get("taskId"), &state)));
                        let found = s.idempotency_index.borrow().get(&key).cloned();
                        let follow_up = found.and_then(|id| s.tasks.borrow().get(&id));
                        match &follow_up {
                            Some(follow_up) => {
                                let revision = num(&state.get("revision"), "revision") + 1.0;
                                let next_state = with(
                                    &state,
                                    vec![
                                        ("lastAttemptTaskId", follow_up.get("taskId")),
                                        ("nextAttemptAt", V::Null),
                                        ("revision", V::Num(revision)),
                                    ],
                                );
                                let updated = with(
                                    envelope,
                                    vec![
                                        ("acknowledgedAt", V::Num(at)),
                                        ("action", V::str("retry_in_place")),
                                        ("followUpTaskId", follow_up.get("taskId")),
                                        ("autoResume", next_state),
                                    ],
                                );
                                s.commit_envelope_update_locked(envelope.clone(), updated).await?; // await scheduler.js:2214
                            }
                            None => {
                                let attempts = num(&state.get("attemptCount"), "attemptCount");
                                let patch = vec![
                                    ("state", V::str("planning")),
                                    ("attemptCount", V::Num(js_max(0.0, attempts - 1.0))),
                                    ("nextAttemptAt", V::Null),
                                ];
                                s.commit_auto_resume_state_locked(envelope.clone(), patch).await?; // await scheduler.js:2227
                                s.schedule_auto_resume_planning(task_id(&task), generation, grace)?;
                                continue;
                            }
                        }
                        follow_up
                    };
                    if let Some(follow_up) = follow_up {
                        if is_terminal(&follow_up) {
                            s.park_auto_resume(follow_up, grace).await?; // await scheduler.js:2238
                        } else {
                            refuse("re-arming a live follow-up's probe, which no recorded case reaches yet");
                        }
                    }
                    continue;
                }
                let next = state.get("nextAttemptAt");
                if state.get("state").is_str("planning")
                    || !state.get("recoveryCycleTaskId").truthy()
                    || matches!(next, V::Null)
                    || num(&next, "nextAttemptAt") <= at + grace
                {
                    s.schedule_auto_resume_planning(task_id(&task), generation, grace)?;
                    continue;
                }
                s.schedule_auto_resume_attempt(task_id(&task), generation, num(&next, "nextAttemptAt"))?;
            }
            for envelope in &ordered {
                let id = task_id(envelope);
                let current = s.result_envelopes.borrow().get(&id);
                let Some(current) = current else { continue };
                if !matches!(current.get("autoResume"), V::Null) || !matches!(current.get("action"), V::Null) {
                    continue;
                }
                let task = s.tasks.borrow().get(&id);
                let Some(task) = task else { continue };
                if task.get("transportRecovery").get_opt("phase").is_str("exhausted") && is_terminal(&task) {
                    s.park_auto_resume(task, grace).await?; // await scheduler.js:2265
                    continue;
                }
                let prior_id = task.get("priorTaskId");
                if !prior_id.truthy() || !is_terminal(&task) {
                    continue;
                }
                let prior_state = s
                    .result_envelopes
                    .borrow()
                    .get(&js_str(&prior_id))
                    .map(|envelope| envelope.get("autoResume"))
                    .unwrap_or(V::Null);
                if !prior_state.truthy()
                    || !prior_state.get("lastAttemptTaskId").same(&task.get("taskId"))
                    || !(prior_state.get("state").is_str("attempting") || prior_state.get("state").is_str("superseded"))
                {
                    continue;
                }
                s.park_auto_resume(task, grace).await?; // await scheduler.js:2277
            }
            done(V::Undef)
        })
    }
}

impl Sched {
    /// `disableAutoResumeLocked(task, envelope, reason)` (scheduler.js:1413-1435): the parked result's automatic
    /// resume switched off (its probe released, its timer cleared), committed; resolves the new state.
    pub(super) fn disable_auto_resume_locked(self: &Rc<Self>, task: V, envelope: V, reason: &'static str) -> P {
        let s = self.clone();
        async_fn(async move {
            let state = envelope.get("autoResume");
            let target = state.get_opt("target");
            if target.truthy() {
                s.clear_provider_probe_locked(&target.get("providerId"), &s.owner_key_for(&task.get("rootSessionId")), &task.get("taskId"))?;
            }
            s.clear_auto_resume_timer(&task_id(&task))?;
            let present = !state.is_nullish();
            let base = if present {
                state.clone()
            } else {
                V::from_tree(&pol(auto_resume::initial_auto_resume_state(
                    &Value::Number(s.now()?),
                    &Value::Bool(false),
                    &tree(&envelope.get("providerResetAt")),
                    &Value::Undefined,
                    &Value::Undefined,
                ))?)
            };
            let generation = num(&base.get("cancelGeneration"), "cancelGeneration") + if present { 1.0 } else { 0.0 };
            let revision = if present { num(&state.get("revision"), "revision") + 1.0 } else { 1.0 };
            let next = with(
                &base,
                vec![
                    ("enabled", V::Bool(false)),
                    ("state", V::str("cancelled")),
                    ("reason", V::str(reason)),
                    ("cancelGeneration", V::Num(generation)),
                    ("nextAttemptAt", V::Null),
                    ("revision", V::Num(revision)),
                ],
            );
            let updated = with(&envelope, vec![("autoResume", next.clone())]);
            s.commit_envelope_update_locked(envelope, updated).await?; // await scheduler.js:1433
            done(next)
        })
    }

    /// The member `cancelAutoResumeForSession(sessionId, reason)` (scheduler.js:3781-3801).
    pub(super) fn cancel_auto_resume_for_session(self: &Rc<Self>, session: V, reason: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:3782
            if !matches!(&session, V::Str(text) if !super::js_trim(text).is_empty()) {
                return Err(s.error("missing_session_id", "sessionId is required".into()));
            }
            let reason: &'static str = if reason.is_str("session_deleted") {
                "session_deleted"
            } else if reason.is_str("cancelled") {
                "cancelled"
            } else {
                return Err(s.error("invalid_auto_resume_reason", "reason must be session_deleted or cancelled".into()));
            };
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let mut tasks = inner.tasks.borrow().values();
                    super::sort_queue(&mut tasks)?;
                    let mut cancelled = Vec::new();
                    for task in tasks {
                        if !task.get("rootSessionId").same(&session) && !task.get("childSessionId").same(&session) {
                            continue;
                        }
                        let envelope = inner.result_envelopes.borrow().get(&task_id(&task));
                        let Some(envelope) = envelope.filter(|envelope| auto_resume::is_auto_resume_active(&tree(envelope))) else {
                            continue;
                        };
                        let id = task.get("taskId");
                        inner.disable_auto_resume_locked(task, envelope, reason).await?; // await scheduler.js:3797
                        cancelled.push(id);
                    }
                    done(V::object(vec![("cancelledTaskIds", V::array(cancelled))]))
                }))
            });
            let value = s.run_exclusive(operation)?.await?; // await scheduler.js:3792
            done(value)
        })
    }

    /// The member `setResultAutoResume(taskId, { enabled } = {})` (scheduler.js:3719-3779).
    pub(super) fn set_result_auto_resume(self: &Rc<Self>, id: V, options: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:3720
            let enabled = match options.get("enabled") {
                V::Bool(enabled) => enabled,
                _ => return Err(s.error("invalid_auto_resume_request", "enabled must be a boolean".into())),
            };
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let key = js_str(&id);
                    let task = inner.tasks.borrow().get(&key);
                    // `if (enabled) assertNotRemoving(task)` (scheduler.js:3726)
                    if enabled && let Some(task) = &task {
                        inner.assert_not_removing(task)?;
                    }
                    let previous = inner.result_envelopes.borrow().get(&key);
                    let (Some(task), Some(previous)) = (task, previous) else {
                        return Err(inner.error("result_not_found", format!("managed task result {key} was not found")));
                    };
                    if !matches!(previous.get("action"), V::Null) {
                        return Err(inner.error(
                            "result_already_acknowledged",
                            format!("result is already acknowledged with {}", js_str(&previous.get("action"))),
                        ));
                    }
                    let attempt = inner.resume_options.as_ref().is_some_and(|options| options.attempt.is_function());
                    if !attempt || !pol(auto_resume::is_auto_resume_eligible(&tree(&task), &tree(&previous)))? {
                        return Err(inner.error(
                            "auto_resume_not_applicable",
                            "automatic resume only applies to a parked provider usage limit".into(),
                        ));
                    }
                    let state = previous.get("autoResume");
                    let active = auto_resume::is_auto_resume_active(&tree(&previous));
                    let unchanged = if enabled {
                        active
                    } else {
                        !state.is_nullish() && !active && state.get("enabled").same(&V::Bool(false))
                    };
                    if unchanged {
                        return done(V::object(vec![("envelope", V::from_tree(&tree(&previous)))]));
                    }
                    if !enabled {
                        inner.disable_auto_resume_locked(task, previous, "user").await?; // await scheduler.js:3748
                        let current = inner.result_envelopes.borrow().get(&key).unwrap_or(V::Undef);
                        return done(V::object(vec![("envelope", V::from_tree(&tree(&current)))]));
                    }
                    // scheduler.js:3752-3777: re-enabled, planned again from now (the caps kept).
                    let at = inner.now()?;
                    let reset = previous.get("providerResetAt");
                    let initial = V::from_tree(&pol(auto_resume::initial_auto_resume_state(
                        &Value::Number(at),
                        &Value::Bool(true),
                        &tree(&reset),
                        &Value::Undefined,
                        &Value::Undefined,
                    ))?);
                    let present = !state.is_nullish();
                    let base = if present {
                        state.clone()
                    } else if task.get("transportRecovery").get_opt("phase").is_str("exhausted") {
                        with(&initial, vec![("trigger", V::str("provider_transport"))])
                    } else {
                        V::from_tree(&pol(auto_resume::record_provider_rejection(
                            &tree(&initial),
                            &Value::Number(at),
                            &tree(&reset),
                        ))?)
                    };
                    let generation = if present {
                        V::Num(num(&state.get("cancelGeneration"), "cancelGeneration") + 1.0)
                    } else {
                        base.get("cancelGeneration")
                    };
                    inner.clear_auto_resume_timer(&key)?;
                    let target = state.get_opt("target");
                    if target.truthy() {
                        inner.clear_provider_probe_locked(&target.get("providerId"), &inner.owner_key_for(&task.get("rootSessionId")), &id)?;
                    }
                    let exhausted = matches!(base.get("expiresAt"), V::Num(expires) if expires <= at);
                    let next = with(
                        &base,
                        vec![
                            ("enabled", V::Bool(true)),
                            ("cancelGeneration", generation.clone()),
                            ("nextAttemptAt", V::Null),
                            ("target", V::Null),
                            ("state", V::str(if exhausted { "exhausted" } else { "planning" })),
                            ("reason", if exhausted { V::str("time_cap") } else { V::Null }),
                            ("revision", V::Num(if present { num(&state.get("revision"), "revision") + 1.0 } else { 1.0 })),
                        ],
                    );
                    let planning = next.get("state").is_str("planning");
                    let updated = with(&previous, vec![("autoResume", next)]);
                    inner.commit_envelope_update_locked(previous, updated).await?; // await scheduler.js:3775
                    if planning {
                        inner.schedule_auto_resume_planning(key.clone(), generation, 0.0)?;
                    }
                    let current = inner.result_envelopes.borrow().get(&key).unwrap_or(V::Undef);
                    done(V::object(vec![("envelope", V::from_tree(&tree(&current)))]))
                }))
            });
            let value = s.run_exclusive(operation)?.await?; // await scheduler.js:3724
            done(value)
        })
    }
}
