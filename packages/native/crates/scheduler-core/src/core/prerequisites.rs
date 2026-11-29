//! Task prerequisites (`scheduler.js:1274-1283`, `1753-1757`, `2009-2029`,
//! `2055-2062`): the host's `verifyTaskPrerequisites` evidence, asked before a
//! queued task with prerequisites is admitted (a task without evidence is held
//! with the waiting reason `prerequisites` and the admission retried a second
//! later), again before its launch, and by the control method
//! `assertPrerequisites`. Every await is marked `// await scheduler.js:N`.

use std::rc::Rc;

use devryan_js_layer::jobs::async_fn;

use super::{Op, P, Sched, clone_task, done, has_length, is_terminal, wait, with};
use crate::value::V;

impl Sched {
    /// What `await options.verifyTaskPrerequisites?.(cloneTask(task)) === true` awaits (scheduler.js:1756, 2057):
    /// the hook's answer (undefined without a hook), or None when it threw synchronously (caught, false, no
    /// await). The caller awaits it inline, so the awaits are the JavaScript's.
    pub(super) fn prerequisites_answer(&self, task: &V) -> Option<V> {
        let verify = self.opt("verifyTaskPrerequisites");
        if verify.is_nullish() {
            return Some(V::Undef);
        }
        self.call_fn(&verify, vec![clone_task(task)]).ok()
    }

    /// `assertLaunchPrerequisites(task)` (scheduler.js:1753-1757).
    pub(super) fn assert_launch_prerequisites(self: &Rc<Self>, task: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if !has_length(&task.get("taskPrerequisites")) {
                return done(V::Undef);
            }
            let ready = match s.prerequisites_answer(&task) {
                Some(answer) => matches!(wait(answer).await, Ok(V::Bool(true))), // await scheduler.js:1756
                None => false,
            };
            if !ready {
                return Err(s.error(
                    "task_prerequisites_unverified",
                    "Producer interface evidence is missing or stale; refresh it and start a new assignment with its current hash".into(),
                ));
            }
            done(V::Undef)
        })
    }

    /// `recordWaitingReasonLocked(previous, decision, activeCount)` (scheduler.js:2009-2029).
    pub(super) fn record_waiting_reason_locked(self: &Rc<Self>, previous: V, reason: &'static str, limit: V, active: f64) -> P {
        let s = self.clone();
        async_fn(async move {
            let existing = previous.get("waitingReason");
            if existing.truthy()
                && existing.get("kind").is_str(reason)
                && existing.get("limit").same(&limit)
                && existing.get("activeCount").same(&V::Num(active))
            {
                return done(V::Undef);
            }
            let since = if existing.truthy() && existing.get("kind").is_str(reason) {
                existing.get("since")
            } else {
                V::Num(s.now()?)
            };
            let waiting = V::object(vec![
                ("kind", V::str(reason)),
                ("activeCount", V::Num(active)),
                ("limit", limit),
                ("since", since),
            ]);
            let next = with(&previous, vec![("waitingReason", waiting)]);
            s.commit_task_update_locked(previous, next, true).await?; // await scheduler.js:2028
            done(V::Undef)
        })
    }

    /// The control method `assertPrerequisites()` (scheduler.js:1274-1283).
    pub(super) fn assert_prerequisites_control(self: &Rc<Self>, id: super::JsStr, lease: V) -> P {
        let s = self.clone();
        async_fn(async move {
            let (inner, key, token) = (s.clone(), id.clone(), lease.clone());
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let task = inner.tasks.borrow().get(&key);
                    let Some(task) = task.filter(|task| task.get("leaseToken").same(&token) && !is_terminal(task)) else {
                        return Err(inner.error("task_lease_stale", "Managed task lease changed".into()));
                    };
                    done(if task.get("status").is_str("starting") { clone_task(&task) } else { V::Null })
                }))
            });
            let current = s.run_exclusive(operation)?.await?; // await scheduler.js:1275
            if current.truthy() {
                s.assert_launch_prerequisites(current).await?; // await scheduler.js:1280
            }
            let latest = s.tasks.borrow().get(&id);
            let open = latest.is_some_and(|task| task.get("leaseToken").same(&lease) && !is_terminal(&task) && !s.removal_held(&task))
                && !s.cancellation_owners.borrow().has(&id);
            if !open {
                return Err(s.error("task_lease_stale", "Managed task lease changed".into()));
            }
            done(V::Undef)
        })
    }
}
