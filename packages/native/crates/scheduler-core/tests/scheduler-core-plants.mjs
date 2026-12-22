// The planted bugs of the Rust scheduler core (run by
// scheduler-core-planted-bugs.mjs in this folder): data only, so the native
// contract test checks every planting site without loading the harness.
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const CRATE = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

/** The scenarios the plants are judged on; the unchanged build reproduces each whole. */
export const PLANT_SCENARIOS = Object.freeze(['F1-fanout-1', 'F1-fanout-8', 'F1-fanout-8-same-prompt', 'F2-fanout-64-roots', 'F3-running-then-16', 'duplicate-after-start', 'F5-slow-save', 'F4-failures-and-submits', 'F7-restart-recovery', 'restart-mixed crash at save 9 durable', 'F6-failing-admission-save', 'wait-then-shutdown', 'shutdown-with-timers', 'restart-starting-lease-retry', 'F10-auto-resume', 'F11-handoff', 'cancel-running', 'cancel-abort-timeout', 'acknowledge-retry', 'F8-runtime-restart', 'F8-deferred-launches', 'operator-stop', 'handoff-clear', 'operator-stop-read', 'provider-recovery-continuation', 'native-prompt-context', 'F9-prerequisites', 'run-cleanup-backoff', 'persistence-stall-deadline', 'retry-transport-recovery', 'provider-recovery-expiry', 'auto-resume-opt-out', 'auto-resume-child-cancel', 'required-checks', 'persistence-observation', 'wait-timeout-and-abort', 'waits-and-reads', 'waits-time-out', 'dispatch-barrier-states', 'required-checks-waived', 'designer-step-budget', 'removal', 'activation-auto-resume']);

/** The scheduler test files the plants also run on (recorded once; their cases reproduce or stay partial unchanged). */
export const PLANT_TESTS = Object.freeze(['./scheduler.actions.test.js', './scheduler.wait.test.js', './scheduler.lease.test.js', './scheduler.recovery.test.js', './scheduler.auto-resume.test.js', './native-job-segments.test.js', './native-job-tombstones.test.js', './scheduler.objective-retention.test.js', './scheduler.removal.test.js', './scheduler.timeout.test.js', './scheduler.admission.test.js', './scheduler.cancellation.test.js', './scheduler.wait-any.test.js', './designer-step-budget.test.js']);

/** One bug each: [id, file under src, exact text, replacement, `<scenario>:<check or rule>` that must catch it]. */
export const PLANTED_BUGS = Object.freeze([
  ['lease-delay-plus-one', 'core.rs', 'let delay = js_max(0.0, due_at - self.now()?);', 'let delay = js_max(0.0, due_at - self.now()? + 1.0);', 'F1-fanout-1:value'],
  ['stall-delay-minus-one', 'core.rs', 'const PERSISTENCE_STALL_MS: f64 = 300_000.0;', 'const PERSISTENCE_STALL_MS: f64 = 299_999.0;', 'F1-fanout-1:value'],
  ['save-skipped-on-submit', 'core.rs', '            if let Err(error) = s.persist_locked().await {\n                // await scheduler.js:641', '            if let Err(error) = jobs::value::<V, V>(V::Undef).await {\n                // await scheduler.js:641', 'F1-fanout-1:order'],
  ['save-added-on-update', 'core.rs', '            if let Err(error) = s.persist_locked().await {\n                // await scheduler.js:654', '            s.persist_locked().await?;\n            if let Err(error) = s.persist_locked().await {\n                // await scheduler.js:654', 'F1-fanout-1:order'],
  ['lease-and-start-swapped', 'core.rs', '                let lease = s.call_fn(&s.create_lease_token, Vec::new())?;\n                let started = s.now()?;', '                let started = s.now()?;\n                let lease = s.call_fn(&s.create_lease_token, Vec::new())?;', 'F1-fanout-1:order'],
  ['launch-inside-the-lock', 'core.rs', '                s.schedule_starting_lease(&next)?;\n                admitted.borrow_mut().push(clone_task(&next));', '                s.schedule_starting_lease(&next)?;\n                s.launch_task(&clone_task(&next))?;\n                admitted.borrow_mut().push(clone_task(&next));', 'F1-fanout-8:order'],
  ['launch-one-job-late', 'core.rs', '            // finally, scheduler.js:2088-2095\n', '            // finally, scheduler.js:2088-2095\n            wait(V::Undef).await?;\n', 'F5-slow-save:order'],
  ['await-split-in-update', 'core.rs', '            s.tasks.borrow_mut().set(task_id(&next), next.clone());\n', '            s.tasks.borrow_mut().set(task_id(&next), next.clone());\n            wait(V::Undef).await?;\n', 'F3-running-then-16:order'],
  ['await-merged-in-pump', 'core.rs', '                Ok(promise) => promise.await, // await scheduler.js:2034', '                Ok(promise) => { let _ = promise; Ok(V::Undef) }', 'F1-fanout-1:order'],
  ['admission-retry-added', 'core.rs', '            if held == 0.0 {\n                s.clear_admission_retry()?;\n            }', '            s.set_timer(V::func("", |_| refuse("retry")), 5_000.0)?;\n            if held == 0.0 {\n                s.clear_admission_retry()?;\n            }', 'F1-fanout-1:order'],
  ['lease-drawn-twice', 'core.rs', '                let lease = s.call_fn(&s.create_lease_token, Vec::new())?;', '                let _ = s.call_fn(&s.create_lease_token, Vec::new())?;\n                let lease = s.call_fn(&s.create_lease_token, Vec::new())?;', 'F1-fanout-1:order'],
  ['created-at-clock-skipped', 'core.rs', '            record.set("createdAt", V::Num(s.now()?));', '            record.set("createdAt", V::Num(1_700_000_000_000.0));', 'F1-fanout-1:order'],
  ['publication-dropped-on-update', 'core.rs', '            if publish && s.tasks.borrow().has(&task_id(&next)) {', '            if !publish && s.tasks.borrow().has(&task_id(&next)) {', 'F1-fanout-1:order'],
  ['event-refs-not-shared', 'core.rs', '        event.get("properties").get("task").set("canonicalRefs", task.get("canonicalRefs"));\n', '', 'F1-fanout-1:case-bytes'],
  ['queue-order-reversed', 'core.rs', '        Ok(order) => order.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal),', '        Ok(order) => 0.0f64.partial_cmp(&order).unwrap_or(std::cmp::Ordering::Equal),', 'F1-fanout-8:value'],
  ['duplicate-guard-off', 'core.rs', '                    return done(clone_task(&candidate));\n                }\n            }\n            // assertManagedReadOnlyAgentSupport', '                    let _ = candidate;\n                }\n            }\n            // assertManagedReadOnlyAgentSupport', 'duplicate-after-start:order'],
  ['lease-kept-on-acceptance', 'core.rs', '                    inner.clear_starting_lease(&id)?;\n', '', 'F3-running-then-16:order'],
  ['env-read-twice', 'core.rs', '                V::Bool(!env.is_str("0"))', '                let _ = host::ask(s.c, "env", vec![("site", Value::string("persistLocked")), ("name", Value::string("DEVRYAN_ORCHESTRATION_UNACKNOWLEDGED_EXPIRY"))]);\n                V::Bool(!env.is_str("0"))', 'F1-fanout-1:order'],
  ['snapshot-order-reversed', 'core.rs', '            order.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)\n        });\n        if let Some(error) = failed {\n            let _ = pol', '            0.0f64.partial_cmp(&order).unwrap_or(std::cmp::Ordering::Equal)\n        });\n        if let Some(error) = failed {\n            let _ = pol', 'F1-fanout-8:value'],
  ['submit-settles-uncloned', 'core.rs', '            done(clone_task(&committed.unwrap_or(task)))', '            done(committed.unwrap_or(task))', 'F1-fanout-1:case-bytes'],
  ['terminal-publication-dropped', 'core.rs', '            if s.tasks.borrow().has(&id) {\n                s.queue_task_publication(&next)?;', '            if !s.tasks.borrow().has(&id) {\n                s.queue_task_publication(&next)?;', 'F4-failures-and-submits:order'],
  ['finish-pumps-while-recovering', 'core.rs', '            if changed.get() && !s.recovering.get() {', '            if changed.get() {', 'F7-restart-recovery:order'],
  ['recovery-in-reverse', 'core.rs', '            sort_queue(&mut active)?;\n', '            sort_queue(&mut active)?;\n            active.reverse();\n', 'F7-restart-recovery:value'],
  ['relaunch-skipped', 'core.rs', '                    s.launch_task(&clone_task(&current))?;\n', '                    let _ = current;\n', 'F7-restart-recovery:order'],
  ['envelope-sequence-plus-two', 'core.rs', '.fold(0.0, |sequence, envelope| js_max(sequence, num(&envelope.get("sequence"), "sequence")))\n                        + 1.0;', '.fold(0.0, |sequence, envelope| js_max(sequence, num(&envelope.get("sequence"), "sequence")))\n                        + 2.0;', 'F4-failures-and-submits:value'],
  ['reconciliation-retry-delay-plus-one', 'core.rs', 'let timer = self.set_timer(callback, self.reconciliation_retry_ms)?;', 'let timer = self.set_timer(callback, self.reconciliation_retry_ms + 1.0)?;', 'restart-mixed crash at save 9 durable:value'],
  ['admission-retry-delay-plus-one', 'core.rs', 'let _ = s.schedule_admission_retry(5_000.0);', 'let _ = s.schedule_admission_retry(5_001.0);', 'F6-failing-admission-save:value'],
  ['admission-retry-skipped', 'core.rs', '                let _ = s.schedule_admission_retry(5_000.0);\n', '', 'F6-failing-admission-save:order'],
  ['shutdown-keeps-admission-retry', 'core.rs', '            s.clear_admission_retry()?;\n            let error = s.error("scheduler_shut_down"', '            let error = s.error("scheduler_shut_down"', 'shutdown-with-timers:order'],
  ['park-planning-delay-plus-one', 'resume.rs', 'planning_delay)?;', 'planning_delay + 1.0)?;', 'F10-auto-resume:value'],
  ['wave-drawn-while-active', 'core.rs', 'if self.dispatch_barrier_state_locked(&root)? == "clear" {', 'if self.dispatch_barrier_state_locked(&root)? != "clear" {', 'F11-handoff:order'],
  ['progress-not-committed', 'core.rs', '                    if changed {\n                        let next = V::from_props(next);', '                    if false && changed {\n                        let next = V::from_props(next);', 'restart-starting-lease-retry:order'],
  ['continuation-before-settlement', 'lib.rs', 'let _ = promise.then(move |_| queue(), move |_| again());', 'let _ = (promise, again);\n            let _: Result<Resolution<V, V>, V> = queue();', 'scheduler.auto-resume.test.js:order'],
  ['nested-input-dropped', 'host.rs', '                    handler(&tree)\n', '                    let _ = handler;\n                    obj(vec![("r", obj(vec![("return", obj(vec![("$", Value::string("u"))]))])), ("pending", Value::Bool(false))])\n', 'scheduler.actions.test.js:order'],
  ['cancel-abort-timeout-late', 'cancel.rs', 'let timer = s.set_timer(callback, s.abort_timeout_ms)?;', 'let timer = s.set_timer(callback, s.abort_timeout_ms + 1.0)?;', 'cancel-abort-timeout:value'],
  ['cancel-statuses-swapped', 'cancel.rs', 'if confirmed { options.terminal_status.clone() } else { V::str("interrupted") }', 'if confirmed { V::str("interrupted") } else { options.terminal_status.clone() }', 'cancel-running:value'],
  ['cancel-signal-not-aborted', 'cancel.rs', '        if signal.0.id.get() != 0 {\n            crate::host::abort(self.c, signal.0.id.get(), &reason);\n        }\n', '', 'cancel-abort-timeout:order'],
  ['ack-clock-skipped', 'acknowledge.rs', 'let mut changes = vec![("acknowledgedAt", V::Num(s.now()?)), ("action", chosen.clone())];', 'let mut changes = vec![("acknowledgedAt", V::Num(1_700_000_000_000.0)), ("action", chosen.clone())];', 'acknowledge-retry:order'],
  ['dispositions-of-pending-segments', 'core.rs', '                        if !segment.get("completion").is_str("done") {', '                        if segment.get("completion").is_str("done") {', 'native-job-segments.test.js:value'],
  ['load-only-activates', 'core.rs', '            if load_only {\n                return done(V::Undef);', '            if load_only && s.tasks.borrow().is_empty() {\n                return done(V::Undef);', 'native-job-segments.test.js:order'],
  ['engine-settings-swapped', 'lib.rs', '"javascriptcore" => core::set_engine(core::Engine::JavaScriptCore),', '"javascriptcore" => core::set_engine(core::Engine::V8),', 'native-job-tombstones.test.js:order'],
  ['moved-proof-not-published', 'proofs.rs', '            if !rehydrated && let Some(previous) = previous {', '            if rehydrated && let Some(previous) = previous {', 'native-job-tombstones.test.js:order'],
  ['native-completion-retry-late', 'core.rs', '                            let timer = s.set_timer(callback, 5_000.0)?;', '                            let timer = s.set_timer(callback, 5_001.0)?;', 'native-job-segments.test.js:value'],
  ['stopped-runtime-resumable-flipped', 'restart.rs', 'let resumable = previous.get("childSessionId").truthy();', 'let resumable = !previous.get("childSessionId").truthy();', 'scheduler.recovery.test.js:value'],
  ['stopped-proof-asked-once', 'restart.rs', '                            wait(inner.call_fn(&proof, Vec::new())?).await?; // await scheduler.js:3291\n', '', 'scheduler.recovery.test.js:order'],
  ['loaded-task-objects-copied', 'core.rs', '                            task.set(&key, source.get(&key));', '                            let _ = source;', 'scheduler.recovery.test.js:case-bytes'],
  ['owned-snapshot-copied', 'core.rs', '                            Some(candidate) if !fresh.contains(&id) => candidate.clone(),', '                            Some(candidate) if !fresh.contains(&id) && false => candidate.clone(),', 'scheduler.recovery.test.js:case-bytes'],
  ['paused-launch-not-deferred', 'core.rs', '        if self.defer_dispatch(task, "launch") {', '        if false && self.defer_dispatch(task, "launch") {', 'F8-deferred-launches:order'],
  ['restart-accepts-unsettled', 'restart.rs', 'if !reconciliation.get_opt("state").is_str("terminal") {', 'if false && !reconciliation.get_opt("state").is_str("terminal") {', 'F8-deferred-launches:order'],
  ['restart-deferred-launch-dropped', 'restart.rs', '                self.launch_task(&current)?;', '                let _ = &current;', 'F8-deferred-launches:order'],
  ['compacted-count-doubled', 'core.rs', 's.compacted_task_count.set(s.compacted_task_count.get() + 1.0);', 's.compacted_task_count.set(s.compacted_task_count.get() + 2.0);', 'scheduler.recovery.test.js:value'],
  ['serialized-bytes-off-by-one', 'core.rs', '"serializedBytes") - released));', '"serializedBytes") - released + 1.0));', 'scheduler.recovery.test.js:value'],
  ['stop-expiry-late', 'core.rs', 'let delay = js_max(0.0, requested + self.abort_timeout_ms - self.now()?);', 'let delay = js_max(0.0, requested + self.abort_timeout_ms - self.now()? + 1.0);', 'operator-stop:value'],
  ['stop-request-id-unformatted', 'core.rs', 'V::Str(JsStr::from(format!("stop_{}", uuid.to_string().replace(\'-\', ""))))', 'V::Str(JsStr::from(format!("stop_{}", uuid.to_string())))', 'operator-stop:value'],
  ['inspect-states-swapped', 'handoff.rs', 'let state = if ids.is_empty() { "clear" } else { "confirmation_required" };', 'let state = if ids.is_empty() { "confirmation_required" } else { "clear" };', 'handoff-clear:value'],
  ['accepted-stop-without-intent', 'operator_stop.rs', 'changes.push(("terminationIntent", V::str("user_stopped")));', 'let _ = &changes;', 'operator-stop:value'],
  ['read-stop-not-durable', 'operator_stop.rs', '("durable", V::Bool(true)),', '("durable", V::Bool(false)),', 'operator-stop-read:value'],
  ['claim-lease-off', 'claims.rs', 'let expires = claimed_at + inner.continuation_lease_ms;', 'let expires = claimed_at + inner.continuation_lease_ms + 1.0;', 'provider-recovery-continuation:value'],
  ['prompt-observation-clock-skipped', 'prompt_context.rs', '("observedAt", V::Num(s.now()?))', '("observedAt", V::Num(0.0))', 'native-prompt-context:order'],
  ['prerequisites-retry-late', 'core.rs', '                        s.schedule_admission_retry(1000.0)?;\n                        continue;', '                        s.schedule_admission_retry(1001.0)?;\n                        continue;', 'F9-prerequisites:value'],
  ['run-cleanup-retry-late', 'run_cleanup.rs', 'const RUN_CLEANUP_RETRY_MS: [f64; 4] = [5_000.0,', 'const RUN_CLEANUP_RETRY_MS: [f64; 4] = [5_001.0,', 'run-cleanup-backoff:value'],
  ['stall-reasons-swapped', 'core.rs', 'V::str(if expired { "task_deadline" } else { "owner_progress_timeout" })', 'V::str(if expired { "owner_progress_timeout" } else { "task_deadline" })', 'persistence-stall-deadline:value'],
  ['transport-revision-skipped', 'core.rs', '!normalized.get("revision").same(&V::Num(expected + 1.0))', '!normalized.get("revision").same(&V::Num(expected + 2.0))', 'retry-transport-recovery:order'],
  ['handoff-lock-admits-grouped-work', 'core.rs', 'if !input.get("dispatchGroupId").is_nullish() && s.handoff_locks.borrow().has(&js_str(&input.get("rootSessionId"))) {', 'if false && !input.get("dispatchGroupId").is_nullish() && s.handoff_locks.borrow().has(&js_str(&input.get("rootSessionId"))) {', 'F11-handoff:order'],
  ['declared-without-receipts', 'objectives.rs', '            props.set("requiredCheckReceipts", V::array(Vec::new()));\n', '', 'scheduler.objective-retention.test.js:value'],
  ['discard-count-off', 'objectives.rs', 'done(V::object(vec![("removed", V::Num(removed.len() as f64))]))', 'done(V::object(vec![("removed", V::Num(removed.len() as f64 + 1.0))]))', 'native-job-tombstones.test.js:value'],
  ['child-assignment-earliest', 'core.rs', 'at > before || (at == before && num(&task.get("sequence"), "sequence") > num(&prior.get("sequence"), "sequence"))', 'at < before || (at == before && num(&task.get("sequence"), "sequence") > num(&prior.get("sequence"), "sequence"))', 'provider-recovery-expiry:value'],
  ['opt-out-reason-wrong', 'resume.rs', 'inner.disable_auto_resume_locked(task, previous, "user")', 'inner.disable_auto_resume_locked(task, previous, "cancelled")', 'auto-resume-opt-out:value'],
  ['disable-generation-off', 'resume.rs', 'let generation = num(&base.get("cancelGeneration"), "cancelGeneration") + if present { 1.0 } else { 0.0 };', 'let generation = num(&base.get("cancelGeneration"), "cancelGeneration") + if present { 2.0 } else { 0.0 };', 'auto-resume-child-cancel:value'],
  ['receipt-acceptance-inverted', 'objectives.rs', '            done(V::Bool(accepted))\n', '            done(V::Bool(!accepted))\n', 'required-checks:value'],
  ['segment-phase-inverted', 'core.rs', 'let terminal = phase.is_str("acknowledge");', 'let terminal = !phase.is_str("acknowledge");', 'native-job-tombstones.test.js:order'],
  ['host-abort-listeners-skipped', 'value.rs', '            listener();\n', '            let _ = listener;\n', 'wait-timeout-and-abort:missing'],
  ['host-signal-state-dropped', 'wire.rs', 'let aborted = matches!(get(tree, "aborted"), Value::Bool(true));', 'let aborted = false;', 'waits-and-reads:missing'],
  ['wait-slice-late', 'waits.rs', 'match s.set_timer(callback, ms) {', 'match s.set_timer(callback, ms + 1.0) {', 'wait-timeout-and-abort:value'],
  ['abort-reason-default', 'waits.rs', '    if reason.is_nullish() {\n        V::error("Error", message, Props::new())', '    if true {\n        V::error("Error", message, Props::new())', 'wait-timeout-and-abort:value'],
  ['any-wait-until-ignored', 'waits.rs', 'let settled_only = until.is_str("settled");', 'let settled_only = false;', 'waits-time-out:order'],
  ['watch-timer-late', 'waits.rs', 'let handle = self.set_timer(callback, ms)?;', 'let handle = self.set_timer(callback, ms + 1.0)?;', 'waits-time-out:value'],
  ['cursor-sequence-off', 'waits.rs', '        .filter(|value| !value.is_nullish())\n        .unwrap_or(V::Num(0.0));\n    let id = envelope', '        .filter(|value| !value.is_nullish())\n        .unwrap_or(V::Num(1.0));\n    let id = envelope', 'waits-time-out:value'],
  ['collection-waiters-not-notified', 'core.rs', '            s.notify_result_collection_waiters(&next.get("rootSessionId"))?;\n', '', 'waits-and-reads:order'],
  ['action-waiters-not-notified', 'resume.rs', '            s.notify_result_action_waiters(&next);\n', '', 'waits-and-reads:order'],
  ['awaiting-ack-ids-dropped', 'core.rs', 'Ok(("awaiting_acknowledgement", awaiting))', 'Ok(("awaiting_acknowledgement", { let _ = awaiting; Vec::new() }))', 'dispatch-barrier-states:value'],
  ['waiver-without-effect', 'objectives.rs', 'let next = super::with(&task, vec![("requiredCheckReceipts", V::array(next_receipts))]);', 'let next = super::with(&task, vec![("requiredCheckReceipts", { let _ = next_receipts; task.get("requiredCheckReceipts") })]);', 'required-checks-waived:value'],
  ['correction-recheck-skipped', 'objectives.rs', '                    wait(inner.call_fn(&recheck, Vec::new())?).await?; // await scheduler.js:4295\n', '                    let _ = &recheck;\n', 'required-checks-waived:order'],
  ['required-checks-inspection-skipped', 'acknowledge.rs', '                let answered = if inspect.is_nullish() {\n                    V::Undef\n                } else {\n                    s.call_fn(&inspect, vec![clone_task(&source)])?\n                };', '                let answered = { let _ = &inspect; V::object(vec![("ready", V::Bool(true))]) };', 'required-checks:order'],
  ['step-warning-threshold-late', 'step_budget.rs', 'const WARNING: usize = 180;', 'const WARNING: usize = 181;', 'designer-step-budget:order'],
  ['budget-read-used-off', 'step_budget.rs', '                ("usedSteps", used),\n                ("userMessageID", user),', '                ("usedSteps", V::Num(used.as_num().unwrap_or(0.0) + 1.0)),\n                ("userMessageID", user),', 'designer-step-budget:value'],
  ['step-history-ignored', 'step_budget.rs', '                        .chain(steps.iter().map(|step| step.get("messageId")))\n', '', 'designer-step-budget:value'],
  ['accepted-prompt-again-null', 'step_budget.rs', '                        return done(V::Bool(true));\n', '                        return done(V::Null);\n', 'designer-step-budget:value'],
  ['removal-hold-ignored', 'core.rs', '        if self.removal_holds.borrow().is_empty() {', '        if true {', 'removal:order'],
  ['removal-abandon-clock-skipped', 'removal.rs', 'let at = inner.now()?;', 'let at = 0.0;', 'scheduler.removal.test.js:order'],
  ['removal-native-settled-dropped', 'cancel.rs', '                    fields.push(("nativeSettled", V::Bool(true)));\n', '', 'removal:value'],
  ['queued-cancel-clock-skipped', 'cancel.rs', 'let finished = inner.now()?;', 'let finished = 0.0;', 'scheduler.removal.test.js:order'],
  ['admission-hold-unrecorded', 'core.rs', '                    s.record_waiting_reason_locked(previous.clone(), reason, decision.get("limit"), active_count)\n                        .await?; // await scheduler.js:2069\n', '                    let _ = reason;\n', 'scheduler.removal.test.js:order'],
  ['barrier-change-unreported', 'core.rs', 'let _ = self.call_fn(&observer, vec![report]);', 'let _ = (&observer, report);', 'persistence-observation:order'],
  ['mode-lease-conflict-root', 'core.rs', 'format!("root {} is leased to {} mode", js_str(&root), js_str(&active))', 'format!("root {} is leased to {} mode", js_str(&active), js_str(&root))', 'persistence-observation:value'],
  ['shard-write-warning-dropped', 'proofs.rs', 'Err(error) => s.proof_store_warning("Native job proofs stay in the ledger", &error, V::Str(shard)),', 'Err(_) => {}', 'native-job-tombstones.test.js:order'],
  ['invalid-shard-warning-dropped', 'proofs.rs', 's.proof_store_warning("Refused an invalid native job proof shard", &error, named);', 'let _ = (&error, named);', 'native-job-tombstones.test.js:order'],
  // O0h fix round (review S1): the auto-resume step of initialize's activation taking one job more than the JavaScript's inline block.
  ['activation-auto-resume-extra-job', 'core.rs', '                s.run_exclusive(operation)?.await?; // await scheduler.js:2369\n            }', '                s.run_exclusive(operation)?.await?; // await scheduler.js:2369\n                wait(V::Undef).await?;\n            }', 'activation-auto-resume:order'],
  // OR2 round 8: the paths the longer prefixes of O0h reach.
  ['follow-up-key-unread', 'acknowledge.rs', 'props.set("idempotencyKey", read("idempotencyKey"));', 'props.set("idempotencyKey", options.get("idempotencyKey"));', 'scheduler.actions.test.js:order'],
  ['ack-final-authorize-skipped', 'acknowledge.rs', '                    let authorized = s.call_optional(&authorize)?;\n', '                    let authorized = { let _ = &authorize; V::Undef };\n', 'scheduler.actions.test.js:order'],
  ['follow-up-authorize-skipped', 'core.rs', '            let authorized = s.call_optional(&authorize)?;\n            wait(authorized).await?; // await scheduler.js:2419', '            let authorized = { let _ = &authorize; V::Undef };\n            wait(authorized).await?; // await scheduler.js:2419', 'scheduler.actions.test.js:order'],
  ['manual-recovery-message', 'acknowledge.rs', '"managed task recovery requires a user-selected model and thinking level"', '"managed task recovery requires a user-selected model"', 'scheduler.actions.test.js:value'],
  ['capability-repair-message', 'acknowledge.rs', '"Repair or update the runtime capability before starting a new task; model retries cannot repair admission"', '"Repair the runtime capability"', 'scheduler.actions.test.js:value'],
  ['fresh-retry-message', 'acknowledge.rs', '"provider prompt rejection recovery requires a fresh child task with a reframed prompt"', '"provider prompt rejection recovery requires a fresh child task"', 'scheduler.actions.test.js:value'],
  ['not-resumable-code', 'acknowledge.rs', 'return Err(s.error("result_not_resumable", "result cannot be resumed".into()));', 'return Err(s.error("result_not_found", "result cannot be resumed".into()));', 'scheduler.actions.test.js:value'],
  ['stop-pending-message', 'acknowledge.rs', 'return Err(s.error("operator_stop_pending", "The stop request outcome is not confirmed".into()));', 'return Err(s.error("operator_stop_pending", "The stop request is not confirmed".into()));', 'scheduler.actions.test.js:value'],
  ['acknowledged-answer-without-follow-up', 'acknowledge.rs', '                let follow_up = if follow.truthy() {', '                let follow_up = if follow.truthy() && false {', 'scheduler.actions.test.js:value'],
  ['pending-acknowledgement-not-joined', 'acknowledge.rs', 'if !pending.get("action").same(&action) || (identities', 'if pending.get("action").same(&action) || (identities', 'scheduler.auto-resume.test.js:order'],
  ['stop-expiry-finish-skipped', 'core.rs', '                s.finish_task_for_stop(task_id(&current), current.get("leaseToken"), result, "interrupted", request)\n                    .await?; // await scheduler.js:2171\n', '                let _ = (result, request);\n', 'scheduler.actions.test.js:missing'],
  ['stop-expiry-stays-pending', 'core.rs', 'let stop = with(&current.get("operatorStop"), vec![("state", V::str("uncertain"))]);', 'let stop = with(&current.get("operatorStop"), vec![("state", V::str("pending"))]);', 'scheduler.actions.test.js:value'],
  ['renewal-grace-off', 'core.rs', 'let renewed = js_max(*timeout, progress_at + IMPLEMENTATION_PROGRESS_GRACE_MS);', 'let renewed = js_max(*timeout, progress_at + IMPLEMENTATION_PROGRESS_GRACE_MS + 1.0);', 'scheduler.timeout.test.js:value'],
  ['renewal-deadline-kept', 'core.rs', '                        if timeout_changed {\n                            inner.schedule_task_deadline(&next)?;', '                        if false && timeout_changed {\n                            inner.schedule_task_deadline(&next)?;', 'scheduler.timeout.test.js:order'],
  ['admission-failure-detail-lost', 'core.rs', '"[ManagedOrchestration] Launch admission hook failed; admitting",\n                        V::object(vec![("taskId", task.get("taskId")), ("error", V::Str(error_message(&error)))]),', '"[ManagedOrchestration] Launch admission hook failed; admitting",\n                        V::object(vec![("taskId", task.get("taskId")), ("error", V::str(""))]),', 'scheduler.admission.test.js:value'],
  ['unknown-reason-unwarned', 'core.rs', '"[ManagedOrchestration] Launch admission hook returned an unknown reason; admitting"', '"[ManagedOrchestration] Launch admission hook returned an unknown reason"', 'scheduler.admission.test.js:value'],
  ['cascade-shallowest-first', 'cancel.rs', '            right\n                .1\n                .partial_cmp(&left.1)', '            left\n                .1\n                .partial_cmp(&right.1)', 'scheduler.cancellation.test.js:value'],
  ['outside-child-excused', 'removal.rs', '                    if outside {\n                        return Err(s.invalid_scope', '                    if false && outside {\n                        return Err(s.invalid_scope', 'scheduler.removal.test.js:order'],
  ['watch-abort-resolves', 'waits.rs', 'if w.settle_watch(&held, Err(reason_or(&abort_signal, abort_message))).is_err() {', 'if w.settle_watch(&held, Ok(V::Null)).is_err() {', 'scheduler.wait-any.test.js:order'],
  ['shutdown-leaves-task-waiters', 'waits.rs', '                self.settle_waiter(&waiter, Err(error.clone()))?;\n', '                let _ = &waiter;\n', 'scheduler.wait.test.js:order'],
  ['retired-prompt-through-off', 'step_budget.rs', 'retired = V::Num(js_max(through, num(&removed.get("createdAt"), "createdAt")));', 'retired = V::Num(js_max(through, num(&removed.get("createdAt"), "createdAt") - 1.0));', 'designer-step-budget.test.js:value'],
  ['maintenance-parent-dropped', 'step_budget.rs', '                        list.push(V::object(vec![("parentID", parent.clone()), ("userMessageID", user.clone())]));\n', '', 'designer-step-budget.test.js:value'],
]);

/**
 * Plants in the process transport (`host.rs` `ProcessBackend`), which the WebAssembly module does not run: under
 * `--wasm` each is replaced by its counterpart in the module's boundary (`MODULE_PLANTED_BUGS`, by the same id).
 */
export const PROCESS_TRANSPORT_PLANTS = Object.freeze(new Set(['nested-input-dropped']));
/** The module's counterparts, planted in crates/scheduler-core-wasm/src (`file` relative to it), with the same expectation. */
export const MODULE_PLANTED_BUGS = Object.freeze([
  // An input delivered while the core waits inside a host call (a re-entrant `sc_deliver`) answered without running.
  ['nested-input-dropped', 'lib.rs', '    let answer = stringify(&wire::decorate(server.dispatch(&message)));\n',
    '    thread_local! { static PLANT_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }\n    let depth = PLANT_DEPTH.with(|d| { let v = d.get(); d.set(v + 1); v });\n    let tree = if depth > 0 { obj(vec![("r", obj(vec![("return", obj(vec![("$", Value::string("u"))]))])), ("pending", Value::Bool(false))]) } else { server.dispatch(&message) };\n    PLANT_DEPTH.with(|d| d.set(depth));\n    let answer = stringify(&wire::decorate(tree));\n',
    'scheduler.actions.test.js:order'],
]);
const MODULE_CRATE = path.join(CRATE, '..', 'scheduler-core-wasm');

/** Each planting site must exist exactly once (a Rust-free check the native contract test runs). */
const CORE_FILES = new Set(['waits.rs', 'step_budget.rs', 'removal.rs', 'objectives.rs', 'resume.rs', 'proofs.rs', 'acknowledge.rs', 'cancel.rs', 'restart.rs', 'handoff.rs', 'operator_stop.rs', 'claims.rs', 'prompt_context.rs', 'run_cleanup.rs', 'prerequisites.rs']);
export const plantFile = (file) => (CORE_FILES.has(file) ? path.join('core', file) : file);

export function plantingProblems(read = (file) => readFileSync(path.join(CRATE, 'src', plantFile(file)), 'utf8')) {
  const problems = [];
  for (const [id, file, find] of PLANTED_BUGS) {
    const count = read(file).split(find).length - 1;
    if (count !== 1) problems.push(`${id}: ${file} holds the planting site ${count} times`);
  }
  for (const [id, file, find] of MODULE_PLANTED_BUGS) {
    if (!PROCESS_TRANSPORT_PLANTS.has(id)) problems.push(`${id}: a module plant with no process-transport plant of that id`);
    const count = readFileSync(path.join(MODULE_CRATE, 'src', file), 'utf8').split(find).length - 1;
    if (count !== 1) problems.push(`${id}: scheduler-core-wasm/src/${file} holds the planting site ${count} times`);
  }
  return problems;
}
