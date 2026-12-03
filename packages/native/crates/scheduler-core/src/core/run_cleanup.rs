//! The settled attempt's run cleanup (`scheduler.js:918-967`): a durable
//! intent on the result envelope (`runCleanup`), carried out by the host's
//! `stopAttemptRuns` once the terminal commit is released, retried with a
//! back-off after a failure, re-armed at initialize, and reported to
//! `onRunCleanup`. Every await is marked `// await scheduler.js:N`.

use std::rc::Rc;

use devryan_js_layer::jobs::async_fn;

use super::{Op, P, R, Sched, done, wait, with};
use crate::value::V;

/// `RUN_CLEANUP_RETRY_MS` (scheduler.js:924).
const RUN_CLEANUP_RETRY_MS: [f64; 4] = [5_000.0, 30_000.0, 120_000.0, 600_000.0];

impl Sched {
    /// `runCleanupFor(task, envelope)` (scheduler.js:920-922): the intent, or null.
    pub(super) fn run_cleanup_for(&self, task: &V, envelope: &V) -> V {
        let leased = matches!(task.get("leaseToken"), V::Str(ref token) if !token.is_empty());
        let child = matches!(task.get("childSessionId"), V::Str(ref text) if !text.is_empty());
        if self.opt("stopAttemptRuns").is_function() && !envelope.get("runCleanup").truthy() && child && leased {
            V::object(vec![
                ("state", V::str("pending")),
                ("taskId", task.get("taskId")),
                ("leaseToken", task.get("leaseToken")),
                ("childSessionId", task.get("childSessionId")),
                ("attempts", V::Num(0.0)),
            ])
        } else {
            V::Null
        }
    }

    /// `clearRunCleanup(taskId)` (scheduler.js:926-930).
    pub(super) fn clear_run_cleanup(&self, id: &super::JsStr) -> R<()> {
        let timer = self.run_cleanup_timers.borrow_mut().remove(id);
        if let Some(timer) = timer {
            self.cancel(timer)?;
        }
        Ok(())
    }

    /// `scheduleRunCleanup(taskId, delayMs)` (scheduler.js:931-938).
    pub(super) fn schedule_run_cleanup(self: &Rc<Self>, id: super::JsStr, delay: f64) -> R<()> {
        self.clear_run_cleanup(&id)?;
        if self.shut_down.get() {
            return Ok(());
        }
        let (s, key) = (self.clone(), id.clone());
        let callback = V::func("", move |_| {
            s.run_cleanup_timers.borrow_mut().delete(&key);
            let _ = s.run_attempt_cleanup(key.clone());
            Ok(V::Undef)
        });
        let timer = self.set_timer(callback, delay)?;
        self.run_cleanup_timers.borrow_mut().set(id, timer);
        Ok(())
    }

    /// `runAttemptCleanup(taskId)` (scheduler.js:939-967).
    pub(super) fn run_attempt_cleanup(self: &Rc<Self>, id: super::JsStr) -> P {
        let s = self.clone();
        async_fn(async move {
            let envelope = s.result_envelopes.borrow().get(&id);
            let intent = envelope.as_ref().map(|envelope| envelope.get("runCleanup")).unwrap_or(V::Undef);
            if s.shut_down.get() || !intent.truthy() || intent.get("state").is_str("done") || !s.opt("stopAttemptRuns").is_function() {
                return done(V::Undef);
            }
            let envelope = envelope.expect("an envelope with an intent");
            let stop = s.opt("stopAttemptRuns");
            let request = V::object(vec![
                ("childSessionId", intent.get("childSessionId")),
                ("directory", envelope.get("directory")),
                ("taskId", intent.get("taskId")),
                ("leaseToken", intent.get("leaseToken")),
                ("settledAt", envelope.get("createdAt")),
                ("reason", V::str("task_settled")),
            ]);
            let answered = match s.call_fn(&stop, vec![request]) {
                Ok(value) => wait(value).await, // await scheduler.js:944
                Err(error) => Err(error),
            };
            let outcome = match answered {
                Ok(result) => {
                    let stopped = result.get_opt("stopped");
                    let stopped = match stopped {
                        V::Num(n) if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 && n >= 0.0 => n,
                        _ => 0.0,
                    };
                    V::object(vec![("state", V::str("done")), ("stopped", V::Num(stopped))])
                }
                Err(error) => {
                    let code = error.get_opt("code");
                    let code = if matches!(&code, V::Str(text) if !text.is_empty()) {
                        code
                    } else {
                        V::str("task_run_cleanup_failed")
                    };
                    let attempts = match intent.get("attempts") {
                        V::Num(n) => n,
                        V::Undef | V::Null => 0.0,
                        _ => super::refuse("a run cleanup whose attempts is no number"),
                    };
                    V::object(vec![("state", V::str("failed")), ("code", code), ("attempts", V::Num(attempts + 1.0))])
                }
            };
            let (inner, key) = (s.clone(), id.clone());
            let operation: Op = Box::new(move || {
                Ok(async_fn(async move {
                    let current = inner.result_envelopes.borrow().get(&key);
                    let Some(current) = current else { return done(V::Null) };
                    let cleanup = current.get("runCleanup");
                    if inner.shut_down.get() || !cleanup.truthy() || cleanup.get("state").is_str("done") {
                        return done(V::Null);
                    }
                    // `const { code: _code, ...rest } = current.runCleanup; { ...rest, ...outcome }`
                    let mut rest = cleanup.spread();
                    rest.remove("code");
                    let merged = V::from_props(rest);
                    for (field, value) in outcome.entries() {
                        merged.set(&field.to_string(), value);
                    }
                    let next = with(&current, vec![("runCleanup", merged)]);
                    inner.commit_envelope_update_locked(current, next.clone()).await?; // await scheduler.js:956
                    done(next)
                }))
            });
            let committed = s.run_exclusive(operation)?.await?; // await scheduler.js:952
            if committed.is_nullish() {
                return done(V::Undef);
            }
            let cleanup = committed.get("runCleanup");
            // scheduler.js:960-963: `options.onRunCleanup?.({ … })`, an observer whose throw is ignored.
            let observer = s.opt("onRunCleanup");
            if !observer.is_nullish() {
                let report = V::object(vec![
                    ("taskId", V::Str(id.clone())),
                    ("rootSessionId", committed.get("rootSessionId")),
                    ("childSessionId", cleanup.get("childSessionId")),
                    ("directory", committed.get("directory")),
                ]);
                for (field, value) in cleanup.entries() {
                    report.set(&field.to_string(), value);
                }
                let _ = s.call_fn(&observer, vec![report]);
            }
            if cleanup.get("state").is_str("failed") {
                let attempts = super::num(&cleanup.get("attempts"), "attempts");
                let index = (attempts.min(RUN_CLEANUP_RETRY_MS.len() as f64) - 1.0) as usize;
                let delay = RUN_CLEANUP_RETRY_MS
                    .get(index)
                    .copied()
                    .unwrap_or_else(|| super::refuse("a run cleanup retry of no attempt"));
                s.schedule_run_cleanup(id.clone(), delay)?;
            }
            done(V::Undef)
        })
    }
}
