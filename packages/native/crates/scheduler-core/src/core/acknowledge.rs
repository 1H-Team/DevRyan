//! `acknowledgeResult(taskId, actionOptions)` (`scheduler.js:3426-3717`): a
//! parent's disposition of a settled result (collect, continue, abandon) and
//! the follow-ups it starts (retry, resume, retry in place), including the
//! automatic one the host's auto-resume `attempt` hook asks for. Every await
//! is marked `// await scheduler.js:N`.

use std::rc::Rc;

use devryan_js_layer::jobs::async_fn;
use devryan_js_layer::js::JsStr;
use devryan_scheduler_policy::{auto_resume, contract, persistence, retry};

use super::{Op, P, R, Sched, clone_task, done, js_max, js_str, js_trim, num, pol, refuse, structured, task_id, tree, with};
use crate::value::V;

const ACTIONS: [&str; 7] = ["collect", "continue", "resume", "retry", "recover_in_place", "retry_in_place", "abandon"];
const FOLLOW_UPS: [&str; 4] = ["resume", "retry", "recover_in_place", "retry_in_place"];
/// The descriptions of the scheduler's two disposition symbols (scheduler.js:4, 79).
const USER_STOPPED_RECOVERY: &str = "user-stopped-recovery";
const HANDOFF_ABANDON: &str = "agent-handoff-manual-recovery-abandon";

/// `Number.isSafeInteger(value)`.
fn is_safe_integer(value: &V) -> bool {
    matches!(value, V::Num(n) if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0)
}

fn is_one(value: &V, names: &[&str]) -> bool {
    names.iter().any(|name| value.is_str(name))
}

/// `typeof value === 'string' && !value.trim()` is false, i.e. a non-blank string (`value?.trim()` truthy).
fn non_blank(value: &V) -> bool {
    matches!(value, V::Str(text) if !js_trim(text).is_empty())
}

impl Sched {
    /// The member `acknowledgeResult(taskId, actionOptions = {})`. The options are a plain object that crossed (with
    /// its symbol-keyed members, such as `[USER_STOPPED_RECOVERY]: true`), or the host's object (one holding a function, such as an `authorize` hook, or a symbol key), every member of which
    /// is a read the host answers, in the JavaScript's order (`read`).
    /// `handoff`: the options carry `[AGENT_HANDOFF_MANUAL_RECOVERY_ABANDON]: true` (confirmAgentHandoff's own call, a
    /// symbol no host's options carry).
    pub(super) fn acknowledge_result(self: &Rc<Self>, id: V, options: V, handoff: bool) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:3427
            let options = if matches!(options, V::Undef) { V::object(Vec::new()) } else { options };
            if !matches!(options, V::Obj(_) | V::Host(_)) {
                refuse("acknowledgeResult with options that are neither an object nor the host's object");
            }
            let key = js_str(&id);
            // assertNotRemoving(findTask(taskId)) (scheduler.js:3428)
            if let Some(task) = s.find_task(&key) {
                s.assert_not_removing(&task)?;
            }
            let read = |name: &str| s.member(&options, name);
            let action = read("action");
            let identity = read("acknowledgementIdentity");
            let valid_identity = match &identity {
                V::Undef => true,
                V::Str(text) => text.len() == 64 && text.units().iter().all(|unit| (0x30..=0x39).contains(unit) || (0x61..=0x66).contains(unit)),
                _ => false,
            };
            if !valid_identity {
                return Err(s.error("invalid_result_action", "result acknowledgement identity is invalid".into()));
            }
            if !is_one(&action, &ACTIONS) {
                return Err(s.error("invalid_result_action", "result action is invalid".into()));
            }
            // `typeof actionOptions.idempotencyKey !== 'string' || !actionOptions.idempotencyKey.trim()`: two reads.
            if !matches!(read("idempotencyKey"), V::Str(_)) || !non_blank(&read("idempotencyKey")) {
                return Err(s.error("missing_idempotency_key", "result action idempotencyKey is required".into()));
            }
            // `Number.isSafeInteger(actionOptions.autoResumeGeneration) ? actionOptions.autoResumeGeneration : null`
            let generation = if is_safe_integer(&read("autoResumeGeneration")) {
                read("autoResumeGeneration")
            } else {
                V::Null
            };
            let pending = s.acknowledging.borrow().get(&key);
            if let Some(pending) = pending {
                let identities = !matches!(identity, V::Undef) || !matches!(pending.get("acknowledgementIdentity"), V::Undef);
                if !pending.get("action").same(&action) || (identities && !pending.get("acknowledgementIdentity").same(&identity)) {
                    return Err(s.error(
                        "result_already_acknowledging",
                        format!("result is already being acknowledged with {}", js_str(&pending.get("action"))),
                    ));
                }
                let joined = s.acknowledgements.borrow().get(&key).expect("a pending acknowledgement holds its promise");
                let outcome = joined.await?; // await scheduler.js:3452
                return done(outcome);
            }
            let promise = s.acknowledge(key.clone(), action.clone(), identity.clone(), generation, options.clone(), handoff);
            // `acknowledgementPromises.set(taskId, { action, acknowledgementIdentity, promise })`
            s.acknowledgements.borrow_mut().insert(key.clone(), promise.clone());
            s.acknowledging.borrow_mut().insert(
                key.clone(),
                V::object(vec![("action", action.clone()), ("acknowledgementIdentity", identity.clone())]),
            );
            let outcome = promise.await; // await scheduler.js:3713
            // finally, scheduler.js:3714-3716
            s.acknowledgements.borrow_mut().remove(&key);
            s.acknowledging.borrow_mut().remove(&key);
            done(outcome?)
        })
    }

    /// The acknowledgement itself (scheduler.js:3455-3706).
    fn acknowledge(self: &Rc<Self>, key: JsStr, action: V, identity: V, generation: V, options: V, handoff: bool) -> P {
        let s = self.clone();
        async_fn(async move {
            // A released proof answers its disposition read-only; only a pending one moves back for the commit.
            let proof = s.proofs.entries.borrow().get(&key);
            if let Some(proof) = &proof {
                if is_one(&action, &FOLLOW_UPS) {
                    return Err(s.error("result_not_found", format!("managed task result {key} was released by retention")));
                }
                let envelope = proof.get("envelope");
                if !matches!(envelope.get("action"), V::Null) {
                    // scheduler.js:3462-3468: the disposition answered read-only.
                    let identities = !matches!(identity, V::Undef) || !matches!(envelope.get("acknowledgementIdentity"), V::Undef);
                    if !envelope.get("action").same(&action) || (identities && !envelope.get("acknowledgementIdentity").same(&identity)) {
                        return Err(s.error(
                            "result_already_acknowledged",
                            format!("result is already acknowledged with {}", js_str(&envelope.get("action"))),
                        ));
                    }
                    let follow = envelope.get("followUpTaskId");
                    let released_follow_up = if follow.truthy() {
                        clone_task(&s.find_task(&js_str(&follow)).unwrap_or(V::Undef))
                    } else {
                        V::Null
                    };
                    return done(V::object(vec![
                        ("envelope", V::from_tree(&tree(&envelope))),
                        ("followUpTask", released_follow_up),
                    ]));
                }
            }
            if proof.is_some() {
                // `runExclusive(() => rehydrateNativeJobProofLocked(taskId))`: the operation returns a value, which
                // run's await takes in one job.
                let (inner, wanted) = (s.clone(), key.clone());
                let operation: Op = Box::new(move || {
                    inner.rehydrate_native_job_proof_locked(&wanted);
                    Ok(devryan_js_layer::jobs::value(V::Undef))
                });
                s.run_exclusive(operation)?.await?; // await scheduler.js:3470
            }
            let envelope = s.result_envelopes.borrow().get(&key);
            let source = s.tasks.borrow().get(&key);
            if source.as_ref().is_some_and(|task| contract::has_pending_operator_stop(&tree(task))) {
                return Err(s.error("operator_stop_pending", "The stop request outcome is not confirmed".into()));
            }
            let (Some(envelope), Some(source)) = (envelope, source) else {
                return Err(s.error("result_not_found", format!("managed task result {key} was not found")));
            };
            if source.get("approvedPlanRef").truthy() && source.get("status").is_str("completed") && is_one(&action, &["retry", "resume", "retry_in_place"]) {
                return Err(s.error(
                    "approved_plan_assignment_completed",
                    "This approved-plan assignment is complete and immutable. Continue remaining work under a distinct scoped assignment.".into(),
                ));
            }
            if action.is_str("continue") && super::has_length(&source.get("requiredChecks")) {
                // `await options.inspectRequiredChecks?.(cloneTask(sourceTask))`
                let inspect = s.opt("inspectRequiredChecks");
                let answered = if inspect.is_nullish() {
                    V::Undef
                } else {
                    s.call_fn(&inspect, vec![clone_task(&source)])?
                };
                let verification = super::wait(answered).await?; // await scheduler.js:3484
                if !verification.get_opt("ready").truthy() {
                    let remaining = verification.get_opt("remaining");
                    let list = if remaining.is_nullish() { source.get("requiredChecks") } else { remaining };
                    let names: Vec<String> = list
                        .items()
                        .iter()
                        .map(|check| {
                            let name = check.get("name");
                            if name.is_nullish() { String::new() } else { js_str(&name).to_string_lossy() }
                        })
                        .collect();
                    return Err(s.error(
                        "required_verification_pending",
                        format!("Required verification remains incomplete: {}", names.join(", ")),
                    ));
                }
            }
            if !matches!(generation, V::Null)
                && (!auto_resume::is_auto_resume_active(&tree(&envelope)) || !envelope.get("autoResume").get("cancelGeneration").same(&generation))
            {
                return Err(s.error("auto_resume_stale", "automatic resume attempt no longer matches the parked result".into()));
            }
            if !matches!(envelope.get("action"), V::Null) {
                let identities = !matches!(identity, V::Undef) || !matches!(envelope.get("acknowledgementIdentity"), V::Undef);
                if !envelope.get("action").same(&action) || (identities && !envelope.get("acknowledgementIdentity").same(&identity)) {
                    return Err(s.error(
                        "result_already_acknowledged",
                        format!("result is already acknowledged with {}", js_str(&envelope.get("action"))),
                    ));
                }
                s.claims.borrow_mut().delete(&key); // scheduler.js:3504
                let follow = envelope.get("followUpTaskId");
                let follow_up = if follow.truthy() {
                    clone_task(&s.tasks.borrow().get(&js_str(&follow)).unwrap_or(V::Undef))
                } else {
                    V::Null
                };
                return done(V::object(vec![("envelope", V::from_tree(&tree(&envelope))), ("followUpTask", follow_up)]));
            }
            if pol(persistence::is_managed_native_job_tombstone(&tree(&source)))? && is_one(&action, &FOLLOW_UPS) {
                return Err(s.error("result_not_found", format!("managed task result {key} was released by retention")));
            }
            let (task_tree, envelope_tree) = (tree(&source), tree(&envelope));
            // `actionOptions[symbol]`: AGENT_HANDOFF_MANUAL_RECOVERY_ABANDON is confirmAgentHandoff's own (`handoff`);
            // a host's options are read through the host (a plain object that crossed has no symbol key).
            let symbol = |description: &str| {
                if description == HANDOFF_ABANDON && handoff {
                    V::Bool(true)
                } else {
                    s.member_symbol(&options, description)
                }
            };
            let stopped = pol(contract::is_stopped_recovery_available(&task_tree, &envelope_tree))?;
            if stopped && !(matches!(symbol(USER_STOPPED_RECOVERY), V::Bool(true)) && is_one(&action, &["retry_in_place", "continue", "abandon"])) {
                return Err(s.error(
                    "user_stopped_recovery_required",
                    "Only an explicit user-selected model may resume a stopped task".into(),
                ));
            }
            if pol(contract::requires_manual_model_recovery(&task_tree, &envelope_tree))?
                && !action.is_str("retry_in_place")
                && !(action.is_str("abandon")
                    && (matches!(symbol(HANDOFF_ABANDON), V::Bool(true))
                        || pol(contract::is_stopped_recovery_available(&task_tree, &envelope_tree))? && matches!(symbol(USER_STOPPED_RECOVERY), V::Bool(true))))
            {
                return Err(s.error(
                    "manual_model_recovery_required",
                    "managed task recovery requires a user-selected model and thinking level".into(),
                ));
            }
            let reason = tree(&source.get("failureReason"));
            if retry::is_managed_task_capability_failure(&reason) && !is_one(&action, &["collect", "continue", "abandon"]) {
                return Err(s.error(
                    "runtime_capability_repair_required",
                    "Repair or update the runtime capability before starting a new task; model retries cannot repair admission".into(),
                ));
            }
            let prompt_rejected = retry::is_provider_prompt_rejected(&reason);
            if prompt_rejected && is_one(&action, &["resume", "recover_in_place", "retry_in_place"]) {
                return Err(s.error(
                    "provider_prompt_rejection_requires_fresh_retry",
                    "provider prompt rejection recovery requires a fresh child task with a reframed prompt".into(),
                ));
            }
            if prompt_rejected && action.is_str("retry") {
                // `typeof actionOptions.prompt === 'string' ? actionOptions.prompt.trim() : ''`: two reads for a string.
                let retried = match s.member(&options, "prompt") {
                    V::Str(_) => match s.member(&options, "prompt") {
                        V::Str(text) => JsStr::from_units(js_trim(&text).to_vec()),
                        _ => refuse("a retry prompt that changed between two reads"),
                    },
                    _ => JsStr::from(""),
                };
                let source_prompt = match source.get("prompt") {
                    V::Str(text) => JsStr::from_units(js_trim(&text).to_vec()),
                    _ => refuse("a source task without a string prompt"),
                };
                if retried.is_empty() || retried == source_prompt {
                    return Err(s.error(
                        "provider_prompt_rejection_requires_reframed_prompt",
                        "provider prompt rejection retry requires a non-empty prompt that differs from the rejected prompt".into(),
                    ));
                }
            }
            if action.is_str("retry_in_place") {
                // `!sourceTask.childSessionId || !actionOptions.providerId?.trim() || !actionOptions.modelId?.trim()
                //  || !Object.prototype.hasOwnProperty.call(actionOptions, 'variant')`, each read only when the one before passed.
                // `value?.trim()` of a value with no `trim` method throws the TypeError of the call.
                let trimmed = |name: &str| match s.member(&options, name) {
                    V::Str(text) => Ok(!js_trim(&text).is_empty()),
                    V::Undef | V::Null => Ok(false),
                    V::Num(_) | V::Bool(_) => Err(super::not_a_function(&format!("actionOptions.{name}?.trim"))),
                    _ => refuse("a recovery model member that is no string, number or boolean (its `trim` would be read)"),
                };
                let missing = !source.get("childSessionId").truthy() || !trimmed("providerId")? || !trimmed("modelId")? || !s.has_own(&options, "variant");
                if missing {
                    return Err(s.error(
                        "missing_recovery_model",
                        "manual in-place recovery requires an explicit provider, model, and thinking selection".into(),
                    ));
                }
            }
            if is_one(&action, &["retry", "resume"])
                && source.get("mode").is_str("orchestrator")
                && !matches!(source.get("dispatchGroupId"), V::Null)
                && num(&source.get("attempt"), "attempt") >= 2.0
            {
                return Err(s.error(
                    "managed_retry_limit_reached",
                    "grouped Orchestrator tasks allow only one agent retry or resume".into(),
                ));
            }
            if is_one(&action, &["resume", "retry_in_place"]) && !envelope.get("resumable").truthy() {
                return Err(s.error("result_not_resumable", "result cannot be resumed".into()));
            }
            if action.is_str("recover_in_place") {
                return Err(s.error(
                    "manual_model_recovery_required",
                    "automatic in-place recovery is disabled; choose a model and retry in place".into(),
                ));
            }
            let follow_up: Rc<std::cell::RefCell<Option<V>>> = Rc::new(std::cell::RefCell::new(None));
            let (inner, slot, wanted, chosen, envelope_then) = (s.clone(), follow_up.clone(), key.clone(), action.clone(), envelope.clone());
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let s = inner;
                    let previous = s.result_envelopes.borrow().get(&wanted);
                    let Some(previous) = previous else {
                        return Err(s.error("result_not_found", format!("managed task result {wanted} was not found")));
                    };
                    let identities = !matches!(identity, V::Undef) || !matches!(previous.get("acknowledgementIdentity"), V::Undef);
                    if !matches!(previous.get("action"), V::Null)
                        && (!previous.get("action").same(&chosen) || (identities && !previous.get("acknowledgementIdentity").same(&identity)))
                    {
                        return Err(s.error(
                            "result_already_acknowledged",
                            format!("result is already acknowledged with {}", js_str(&previous.get("action"))),
                        ));
                    }
                    if previous.get("action").same(&chosen) {
                        let follow = previous.get("followUpTaskId");
                        *slot.borrow_mut() = if follow.truthy() { s.tasks.borrow().get(&js_str(&follow)) } else { None };
                        return done(V::Undef);
                    }
                    if is_one(&chosen, &["retry", "resume", "retry_in_place"]) {
                        let input = s.follow_up_input(&source, &envelope_then, &options, &chosen, &generation)?;
                        let internal = V::object(vec![(
                            "automatic",
                            if matches!(generation, V::Null) {
                                V::Null
                            } else {
                                V::object(vec![("taskId", V::Str(wanted.clone())), ("generation", generation.clone())])
                            },
                        )]);
                        // `{ authorize: actionOptions.authorize }`, read after the input
                        let authorize = s.member(&options, "authorize");
                        let task = s.prepare_submission_locked(input, Some(internal), authorize, V::Undef).await?; // await scheduler.js:3617
                        *slot.borrow_mut() = Some(task);
                    }
                    let mut auto = previous.get("autoResume");
                    if auto.truthy() {
                        let revision = num(&auto.get("revision"), "revision") + 1.0;
                        auto = if !matches!(generation, V::Null) && auto.get("cancelGeneration").same(&generation) {
                            let last = slot
                                .borrow()
                                .as_ref()
                                .map(|task| task.get("taskId"))
                                .unwrap_or_else(|| auto.get("lastAttemptTaskId"));
                            with(
                                &auto,
                                vec![("lastAttemptTaskId", last), ("nextAttemptAt", V::Null), ("revision", V::Num(revision))],
                            )
                        } else {
                            let cancel = num(&auto.get("cancelGeneration"), "cancelGeneration") + 1.0;
                            with(
                                &auto,
                                vec![
                                    ("state", V::str("acknowledged")),
                                    ("reason", V::str("manual_retry")),
                                    ("cancelGeneration", V::Num(cancel)),
                                    ("nextAttemptAt", V::Null),
                                    ("revision", V::Num(revision)),
                                ],
                            )
                        };
                    }
                    let mut changes = vec![("acknowledgedAt", V::Num(s.now()?)), ("action", chosen.clone())];
                    if !matches!(identity, V::Undef) {
                        changes.push(("acknowledgementIdentity", identity.clone()));
                    }
                    changes.push(("followUpTaskId", slot.borrow().as_ref().map(|task| task.get("taskId")).unwrap_or(V::Null)));
                    changes.push(("autoResume", auto.clone()));
                    let next = with(&previous, changes);
                    let authorize = s.member(&options, "authorize");
                    let authorized = s.call_optional(&authorize)?;
                    super::wait(authorized).await?; // await scheduler.js:3691 (`actionOptions.authorize?.()`)
                    let created = slot.borrow().clone();
                    s.commit_envelope_update_with(previous, next, created).await?; // await scheduler.js:3693
                    if auto.truthy() {
                        s.clear_auto_resume_timer(&wanted)?;
                        if matches!(generation, V::Null) && auto.get("target").truthy() {
                            // clearProviderProbeLocked(autoResume.target.providerId, ownerKeyFor(sourceTask.rootSessionId), taskId)
                            let owner = s.owner_key_for(&source.get("rootSessionId"));
                            s.clear_provider_probe_locked(&auto.get("target").get("providerId"), &owner, &V::Str(wanted.clone()))?;
                        }
                    }
                    s.claims.borrow_mut().delete(&wanted); // scheduler.js:3700
                    done(V::Undef)
                }))
            });
            s.run_exclusive(operation)?.await?; // await scheduler.js:3604
            let follow_up = follow_up.borrow().clone();
            if let Some(task) = &follow_up {
                s.launch_committed_task(task.clone()).await?; // await scheduler.js:3703
            }
            let envelope = s.find_envelope(&key).unwrap_or(V::Undef);
            let follow_up = match follow_up {
                Some(task) => clone_task(&s.tasks.borrow().get(&task_id(&task)).unwrap_or(V::Undef)),
                None => V::Null,
            };
            done(V::object(vec![("envelope", V::from_tree(&tree(&envelope))), ("followUpTask", follow_up)]))
        })
    }

    /// The follow-up's submission input (scheduler.js:3616-3653), in the JavaScript's key order.
    fn follow_up_input(&self, source: &V, envelope: &V, options: &V, action: &V, generation: &V) -> R<V> {
        let mut props = crate::value::Props::new();
        if !matches!(generation, V::Null) && envelope.get("autoResume").get_opt("trigger").is_str("provider_transport") {
            let recovery = source.get("transportRecovery");
            let revision = num(&recovery.get("revision"), "revision") + 1.0;
            props.set(
                "transportRecovery",
                with(
                    &recovery,
                    vec![
                        ("revision", V::Num(revision)),
                        ("phase", V::str("backup_pending")),
                        ("backupAttempts", V::Num(1.0)),
                    ],
                ),
            );
        }
        let read = |key: &str| self.member(options, key);
        let or_source = |key: &str| {
            let value = read(key);
            if value.is_nullish() { source.get(key) } else { value }
        };
        props.set("idempotencyKey", read("idempotencyKey"));
        props.set("rootSessionId", source.get("rootSessionId"));
        props.set("dispatchGroupId", source.get("dispatchGroupId"));
        if !matches!(source.get("dispatchObjectiveId"), V::Undef) {
            props.set("dispatchObjectiveId", source.get("dispatchObjectiveId"));
        }
        props.set("dispatchCallId", source.get("dispatchCallId"));
        props.set("dispatchWaveId", source.get("dispatchWaveId"));
        props.set("parentTaskId", source.get("parentTaskId"));
        props.set(
            "childSessionId",
            if is_one(action, &["resume", "retry_in_place"]) {
                source.get("childSessionId")
            } else {
                V::Null
            },
        );
        props.set("directory", source.get("directory"));
        props.set("mode", source.get("mode"));
        props.set("readOnly", source.get("readOnly"));
        props.set("providerId", or_source("providerId"));
        props.set("modelId", or_source("modelId"));
        props.set("agent", or_source("agent"));
        props.set(
            "variant",
            if matches!(read("variant"), V::Undef) {
                source.get("variant")
            } else {
                read("variant")
            },
        );
        props.set("label", or_source("label"));
        props.set("prompt", or_source("prompt"));
        for key in ["approvedPlanRef", "requiredChecks", "taskPrerequisites", "requiredCheckCorrections"] {
            if source.get(key).truthy() {
                props.set(key, structured(&source.get(key))); // structuredClone (scheduler.js:3648-3651)
            }
        }
        props.set("attempt", V::Num(num(&source.get("attempt"), "attempt") + 1.0));
        props.set("priorTaskId", source.get("taskId"));
        props.set("executionKind", action.clone());
        props.set("timeoutAt", self.resolve_follow_up_timeout_at(source, &read("timeoutAt"))?);
        let lineage = source.get("recoveryLineageId");
        let lineage = if lineage.is_nullish() {
            V::Str(pol(auto_resume::create_lineage_id(&tree(&source.get("taskId"))))?)
        } else {
            lineage
        };
        props.set("recoveryLineageId", lineage);
        Ok(V::from_props(props))
    }

    /// `resolveFollowUpTimeoutAt(sourceTask, requestedTimeoutAt, now)` (scheduler.js:96-103).
    fn resolve_follow_up_timeout_at(&self, source: &V, requested: &V) -> R<V> {
        let requested = match requested {
            V::Num(at) if at.is_finite() => Some(*at),
            _ => None,
        };
        let window = match (source.get("timeoutAt"), source.get("createdAt")) {
            (V::Num(timeout), V::Num(created)) if timeout.is_finite() && created.is_finite() => Some(js_max(0.0, timeout - created)),
            _ => None,
        };
        let Some(window) = window else { return Ok(requested.map_or(V::Null, V::Num)) };
        Ok(V::Num(js_max(requested.unwrap_or(0.0), self.now()? + window)))
    }
}
