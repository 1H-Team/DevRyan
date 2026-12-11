//! The operator stop's other members (`scheduler.js:4159-4200`):
//! `acceptOperatorStop`, `withdrawOperatorStop` and `readOperatorStop`
//! (`recordOperatorStop` and the expiry timer are in core.rs). Every await is
//! marked `// await scheduler.js:N`.

use std::rc::Rc;

use devryan_js_layer::jobs::async_fn;

use super::{Op, P, R, Sched, done, is_terminal, js_str, num, refuse, with};
use crate::value::V;

impl Sched {
    /// `clearOperatorStopExpiry(taskId)` (scheduler.js:2154-2157).
    pub(super) fn clear_operator_stop_expiry(&self, id: &super::JsStr) -> R<()> {
        let timer = self.operator_stop_timers.borrow_mut().remove(id);
        if let Some(timer) = timer {
            self.cancel(timer)?;
        }
        Ok(())
    }

    /// Whether a task's stop is the one named (`leaseToken`, `requestedAt`, `requestId`).
    fn stop_matches(task: &V, input: &V) -> bool {
        let stop = task.get("operatorStop");
        task.get("leaseToken").same(&input.get("leaseToken"))
            && stop.get_opt("requestedAt").same(&input.get("requestedAt"))
            && stop.get_opt("requestId").same(&input.get("requestId"))
    }

    /// The member `acceptOperatorStop({ taskId, leaseToken, requestedAt, requestId })` (scheduler.js:4159-4176).
    pub(super) fn accept_operator_stop(self: &Rc<Self>, input: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if !matches!(input, V::Obj(_)) {
                refuse("acceptOperatorStop without a plain object (a TypeError at destructuring)");
            }
            s.ensure_initialized_paused().await?; // await scheduler.js:4160
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let id = js_str(&input.get("taskId"));
                    let task = inner.tasks.borrow().get(&id);
                    let Some(task) = task.filter(|task| Self::stop_matches(task, &input)) else {
                        return done(V::Bool(false));
                    };
                    let stop = task.get("operatorStop");
                    if stop.get("state").is_str("accepted") {
                        return done(V::Bool(true));
                    }
                    let mut changes = Vec::new();
                    if !is_terminal(&task) {
                        changes.push(("terminationIntent", V::str("user_stopped")));
                    }
                    changes.push(("operatorStop", with(&stop, vec![("state", V::str("accepted"))])));
                    let next = with(&task, changes);
                    inner.commit_task_update_locked(task, next.clone(), true).await?; // await scheduler.js:4167
                    inner.clear_operator_stop_expiry(&id)?;
                    if is_terminal(&next) {
                        let envelope = inner.result_envelopes.borrow().get(&id);
                        if let Some(envelope) = envelope.filter(|envelope| devryan_scheduler_policy::auto_resume::is_auto_resume_active(&super::tree(envelope)))
                        {
                            inner.disable_auto_resume_locked(next.clone(), envelope, "cancelled").await?; // await scheduler.js:4172
                        }
                    } else {
                        inner.schedule_task_deadline(&next)?;
                        inner.schedule_reconciliation_retry(&next)?;
                    }
                    done(V::Bool(true))
                }))
            });
            let value = s.run_exclusive(operation)?;
            Ok(devryan_js_layer::jobs::Resolution::Promise(value))
        })
    }

    /// The member `withdrawOperatorStop({ taskId, leaseToken, requestedAt, requestId })` (scheduler.js:4177-4190).
    pub(super) fn withdraw_operator_stop(self: &Rc<Self>, input: V) -> P {
        let s = self.clone();
        async_fn(async move {
            if !matches!(input, V::Obj(_)) {
                refuse("withdrawOperatorStop without a plain object (a TypeError at destructuring)");
            }
            s.ensure_initialized_paused().await?; // await scheduler.js:4178
            let inner = s.clone();
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let id = js_str(&input.get("taskId"));
                    let task = inner.tasks.borrow().get(&id);
                    let Some(task) = task.filter(|task| Self::stop_matches(task, &input) && !task.get("operatorStop").get("state").is_str("accepted")) else {
                        return done(V::Bool(false));
                    };
                    let mut props = task.spread();
                    props.remove("operatorStop");
                    let next = V::from_props(props);
                    inner.commit_task_update_locked(task, next.clone(), true).await?; // await scheduler.js:4184
                    inner.clear_operator_stop_expiry(&id)?;
                    if is_terminal(&next) {
                        inner.park_auto_resume(next, 0.0).await?; // await scheduler.js:4186
                    } else {
                        inner.schedule_task_deadline(&next)?;
                        inner.schedule_reconciliation_retry(&next)?;
                    }
                    done(V::Bool(true))
                }))
            });
            let value = s.run_exclusive(operation)?;
            Ok(devryan_js_layer::jobs::Resolution::Promise(value))
        })
    }

    /// The member `readOperatorStop({ sessionId, directory, taskId, leaseToken, after = 0 })` (scheduler.js:4191-4199).
    pub(super) fn read_operator_stop(&self, input: V) -> R<V> {
        if !matches!(input, V::Obj(_)) {
            refuse("readOperatorStop without a plain object (a TypeError at destructuring)");
        }
        let after = match input.get("after") {
            V::Undef => 0.0,
            V::Num(at) => at,
            _ => refuse("readOperatorStop with an `after` that is no number"),
        };
        let (session, directory, id, lease) = (input.get("sessionId"), input.get("directory"), input.get("taskId"), input.get("leaseToken"));
        for task in self.tasks.borrow().values() {
            let stop = task.get("operatorStop");
            let requested = stop.get_opt("requestedAt");
            if task.get("childSessionId").same(&session)
                && (!directory.truthy() || task.get("directory").same(&directory))
                && (!id.truthy() || task.get("taskId").same(&id))
                && (matches!(lease, V::Undef) || task.get("leaseToken").same(&lease))
                && matches!(requested, V::Num(at) if at >= after)
            {
                let state = stop.get("state");
                let state = if state.is_nullish() { V::str("pending") } else { state };
                return Ok(V::object(vec![
                    ("sessionId", session.clone()),
                    ("requestedAt", V::Num(num(&requested, "requestedAt"))),
                    ("state", state),
                    ("durable", V::Bool(true)),
                ]));
            }
        }
        Ok(V::Null)
    }
}
