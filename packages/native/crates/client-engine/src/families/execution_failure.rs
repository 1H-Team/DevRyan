//! `packages/ui/src/lib/executionFailure.ts` (family `execution-failure`, package C12): known execution failure codes
//! as actionable text, and the recovery fence. session-failure inlines this module. Its `new RegExp(`\\b${code}\\b`)`
//! per code are the census's constructor sites, written here as literals in the table's order.

use crate::js::regex::Literal;
use crate::js::{Js, Str, Value, error, s, string, to_string, type_of};
use crate::plant;

pub const EXPORTS: &[&str] = &["describeExecutionRecoveryFailure", "describeExecutionFailure"];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let value = super::arg(args, 0);
    Some(match export {
        "describeExecutionRecoveryFailure" => describe_execution_recovery_failure(&value),
        "describeExecutionFailure" => describe_execution_failure(&value).map(|found| match found {
            Some(text) => Value::String(text),
            None if plant::on("execution-failure-none-empty") => Value::str(""),
            None => Value::Undefined,
        }),
        _ => return None,
    })
}

static RECOVERY: Literal = Literal::new(r"\b(?:native_slim_retry_primary_fenced|execution_recovery_unavailable)\b", "");

/// `explanations`, in its literal order, each code's `\b<code>\b` pattern.
static EXPLANATIONS: [(&str, &str, Literal); 17] = [
    (
        "local_execution_timeout",
        "The workspace was not ready before the startup deadline. Retry the subtask.",
        Literal::new(r"\blocal_execution_timeout\b", ""),
    ),
    (
        "execution_preparation_stalled",
        "Workspace preparation stopped making progress. Retry the subtask.",
        Literal::new(r"\bexecution_preparation_stalled\b", ""),
    ),
    (
        "workspace_changing",
        "Workspace files kept changing during preparation. Pause the writer and retry the subtask.",
        Literal::new(r"\bworkspace_changing\b", ""),
    ),
    (
        "execution_artifacts_unavailable",
        "The verified execution runtime is missing or incompatible. Repair or update DevRyan, then restart the server.",
        Literal::new(r"\bexecution_artifacts_unavailable\b", ""),
    ),
    (
        "execution_owner_termination_unconfirmed",
        "The previous execution host has not confirmed shutdown. Wait for recovery before retrying.",
        Literal::new(r"\bexecution_owner_termination_unconfirmed\b", ""),
    ),
    (
        "execution_owner_lost",
        "The execution host restarted while preparing this work. Retry the subtask.",
        Literal::new(r"\bexecution_owner_lost\b", ""),
    ),
    (
        "execution_owner_unavailable",
        "The execution host is unavailable. Reconnect and retry.",
        Literal::new(r"\bexecution_owner_unavailable\b", ""),
    ),
    (
        "payload_too_large",
        "This request exceeds the execution input limit. Reduce attached context or start a new task.",
        Literal::new(r"\bpayload_too_large\b", ""),
    ),
    (
        "skill_source_mismatch",
        "The selected skill changed during preparation. Retry to load its current version.",
        Literal::new(r"\bskill_source_mismatch\b", ""),
    ),
    (
        "native_skill_unreviewed",
        "The skill name or ID was not recognized. Retry using an exact available skill name.",
        Literal::new(r"\bnative_skill_unreviewed\b", ""),
    ),
    (
        "storage_unavailable",
        "There is not enough available storage to prepare or save this work. Free space and retry.",
        Literal::new(r"\bstorage_unavailable\b", ""),
    ),
    (
        "mutation_runtime_missing",
        "The paired execution runtime is missing. Repair or update the installation before retrying.",
        Literal::new(r"\bmutation_runtime_missing\b", ""),
    ),
    (
        "mutation_runtime_unsupported",
        "This runtime cannot provide the required execution protection. Use a supported runtime.",
        Literal::new(r"\bmutation_runtime_unsupported\b", ""),
    ),
    (
        "mutation_runtime_unavailable",
        "DevRyan could not prepare this work's file changes. Retry, and restart DevRyan if it keeps failing.",
        Literal::new(r"\bmutation_runtime_unavailable\b", ""),
    ),
    (
        "session_retention_in_progress",
        "Session cleanup is in progress. Retry after it finishes.",
        Literal::new(r"\bsession_retention_in_progress\b", ""),
    ),
    (
        "mutation_history_captured",
        "This conversation's changes are owned by the DevRyan companion, which is unavailable. Restore it to Revert or Redo.",
        Literal::new(r"\bmutation_history_captured\b", ""),
    ),
    (
        "mutation_recovery_pending",
        "An interrupted Revert in this project is waiting for the DevRyan companion to finish recovery. Restore it before reverting.",
        Literal::new(r"\bmutation_recovery_pending\b", ""),
    ),
];

/// `describeExecutionRecoveryFailure(value)`: `pattern.test(value)` makes the value a string first.
pub(crate) fn describe_execution_recovery_failure(value: &Value) -> Js {
    let text = to_string(value)?;
    if !RECOVERY.test(&text) && !plant::on("execution-failure-recovery-always") {
        return Ok(Value::Undefined);
    }
    let code = if plant::on("execution-failure-recovery-code") {
        "execution_failed"
    } else {
        "execution_recovery_unavailable"
    };
    Ok(super::store::record(&[
        ("code", Value::str(code)),
        (
            "message",
            Value::str("Automatic recovery could not verify this task's execution. Review the task and its recovery options before continuing."),
        ),
    ]))
}

/// `describeExecutionFailure(value)`.
pub(crate) fn describe_execution_failure(value: &Value) -> Js<Option<Str>> {
    let text = to_string(value)?;
    let table: Vec<&(&str, &str, Literal)> = if plant::on("execution-failure-table-reversed") {
        EXPLANATIONS.iter().rev().collect()
    } else {
        EXPLANATIONS
            .iter()
            .take(if plant::on("execution-failure-first-only") { 1 } else { EXPLANATIONS.len() })
            .collect()
    };
    for (code, message, pattern) in table {
        let matched = if plant::on("execution-failure-substring-match") {
            string::index_of(&text, &s(code)).is_some()
        } else {
            pattern.test(&text)
        };
        if !matched {
            continue;
        }
        // `value.includes(...)`: a method of strings only.
        let Value::String(own) = value else {
            return Err(error(
                "TypeError",
                &format!("client-engine: value.includes of a {} is not reproduced", type_of(value)),
            ));
        };
        if string::index_of(own, &s("cleanup unconfirmed")).is_some() && !plant::on("execution-failure-cleanup-ignored") {
            return Ok(Some(s(&format!(
                "Execution could not start and cleanup is still unconfirmed. Wait for recovery before retrying. ({code})"
            ))));
        }
        if plant::on("execution-failure-code-dropped") {
            return Ok(Some(s(message)));
        }
        return Ok(Some(s(&format!("{message} ({code})"))));
    }
    Ok(None)
}
