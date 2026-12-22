//! Provider recovery continuation claims (`scheduler.js:3172-3258`): a
//! claimant's lease on collecting a grouped orchestrator task's settled
//! result (`claimProviderRecoveryContinuation`), its release, and the
//! verification of a recovered collection. The claims are process state
//! (`providerRecoveryContinuationClaims`), dropped with the result's
//! disposition, compaction and shutdown. Every await is marked
//! `// await scheduler.js:N`.

use std::rc::Rc;

use devryan_js_layer::jobs::async_fn;
use devryan_js_layer::js::JsStr;
use devryan_scheduler_policy::contract;

use super::{Op, P, R, Sched, done, is_terminal, js_trim, tree};
use crate::value::V;

/// `{ taskId, rootSessionId, directory, claimantId }`, each trimmed.
struct Scope {
    task: JsStr,
    root: V,
    directory: V,
    claimant: V,
}

impl Sched {
    /// `validateProviderRecoveryContinuationClaimInput(input)` (scheduler.js:3172-3184).
    fn claim_scope(&self, input: &V) -> R<Scope> {
        let trimmed = |key: &str| match input.get_opt(key) {
            V::Str(text) => JsStr::from_units(js_trim(&text).to_vec()),
            _ => JsStr::from(""),
        };
        let (task, root, directory, claimant) = (trimmed("taskId"), trimmed("rootSessionId"), trimmed("directory"), trimmed("claimantId"));
        if task.is_empty() || root.is_empty() || directory.is_empty() || claimant.is_empty() {
            return Err(self.error(
                "invalid_recovery_continuation_claim",
                "taskId, rootSessionId, directory, and claimantId are required".into(),
            ));
        }
        Ok(Scope {
            task,
            root: V::Str(root),
            directory: V::Str(directory),
            claimant: V::Str(claimant),
        })
    }

    /// The member `claimProviderRecoveryContinuation(input)` (scheduler.js:3186-3225).
    pub(super) fn claim_provider_recovery_continuation(self: &Rc<Self>, input: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:3187
            let scope = s.claim_scope(&input)?;
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let task = inner.tasks.borrow().get(&scope.task);
                    let Some(task) = task else {
                        return Err(inner.error("task_not_found", format!("managed task {} was not found", scope.task)));
                    };
                    if !task.get("rootSessionId").same(&scope.root) || !task.get("directory").same(&scope.directory) {
                        return Err(inner.error("task_scope_mismatch", "managed task recovery continuation scope does not match".into()));
                    }
                    let envelope = inner.result_envelopes.borrow().get(&scope.task);
                    let ready = !inner.removal_held(&task)
                        && task.get("mode").is_str("orchestrator")
                        && !matches!(task.get("dispatchGroupId"), V::Null)
                        && is_terminal(&task)
                        && envelope.as_ref().is_some_and(|envelope| matches!(envelope.get("action"), V::Null))
                        && !super::pol(contract::requires_manual_model_recovery(
                            &tree(&task),
                            &tree(envelope.as_ref().expect("checked")),
                        ))?;
                    if !ready {
                        return done(V::object(vec![("claimed", V::Bool(false)), ("expiresAt", V::Null)]));
                    }
                    let claimed_at = inner.now()?;
                    let existing = inner.claims.borrow().get(&scope.task);
                    if let Some((_, expires)) = existing
                        && expires > claimed_at
                    {
                        return done(V::object(vec![("claimed", V::Bool(false)), ("expiresAt", V::Num(expires))]));
                    }
                    let expires = claimed_at + inner.continuation_lease_ms;
                    inner.claims.borrow_mut().set(scope.task.clone(), (scope.claimant.clone(), expires));
                    done(V::object(vec![("claimed", V::Bool(true)), ("expiresAt", V::Num(expires))]))
                }))
            });
            let value = s.run_exclusive(operation)?.await?; // await scheduler.js:3189
            done(value)
        })
    }

    /// The member `releaseProviderRecoveryContinuation(input)` (scheduler.js:3227-3238).
    pub(super) fn release_provider_recovery_continuation(self: &Rc<Self>, input: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:3228
            let scope = s.claim_scope(&input)?;
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let existing = inner.claims.borrow().get(&scope.task);
                    if !existing.is_some_and(|(claimant, _)| claimant.same(&scope.claimant)) {
                        return done(V::object(vec![("released", V::Bool(false))]));
                    }
                    inner.claims.borrow_mut().delete(&scope.task);
                    done(V::object(vec![("released", V::Bool(true))]))
                }))
            });
            let value = s.run_exclusive(operation)?.await?; // await scheduler.js:3230
            done(value)
        })
    }

    /// The member `verifyRecoveredCollection(input)` (scheduler.js:3240-3258).
    pub(super) fn verify_recovered_collection(self: &Rc<Self>, input: V) -> P {
        let s = self.clone();
        async_fn(async move {
            s.ensure_initialized().await?; // await scheduler.js:3241
            let scope = s.claim_scope(&input)?;
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let task = inner.tasks.borrow().get(&scope.task);
                    let envelope = inner.result_envelopes.borrow().get(&scope.task);
                    let source = task.as_ref().and_then(|task| {
                        let prior = task.get("priorTaskId");
                        if prior.truthy() {
                            inner.result_envelopes.borrow().get(&super::js_str(&prior))
                        } else {
                            None
                        }
                    });
                    let claim = inner.claims.borrow().get(&scope.task);
                    let (Some(task), Some(envelope), Some(source), Some((claimant, expires))) = (task, envelope, source, claim) else {
                        return done(V::Null);
                    };
                    let auto = source.get("autoResume");
                    let fits = !inner.removal_held(&task)
                        && task.get("rootSessionId").same(&scope.root)
                        && task.get("directory").same(&scope.directory)
                        && task.get("mode").is_str("orchestrator")
                        && task.get("dispatchGroupId").truthy()
                        && task.get("status").is_str("completed")
                        && envelope.get("status").is_str("completed")
                        && matches!(envelope.get("action"), V::Null)
                        && task.get("executionKind").is_str("retry_in_place")
                        && source.get("action").is_str("retry_in_place")
                        && source.get("followUpTaskId").same(&task.get("taskId"))
                        && (!auto.truthy() || auto.get("reason").is_str("manual_retry"))
                        && claimant.same(&scope.claimant)
                        && expires > inner.now()?;
                    if !fits {
                        return done(V::Null);
                    }
                    done(V::object(vec![
                        ("taskId", task.get("taskId")),
                        ("envelopeId", envelope.get("envelopeId")),
                        ("dispatchGroupId", task.get("dispatchGroupId")),
                        ("rootSessionId", task.get("rootSessionId")),
                        ("directory", task.get("directory")),
                        ("createdAt", task.get("createdAt")),
                        ("finishedAt", task.get("finishedAt")),
                        ("attempt", task.get("attempt")),
                    ]))
                }))
            });
            Ok(devryan_js_layer::jobs::Resolution::Promise(s.run_exclusive(operation)?))
        })
    }
}
