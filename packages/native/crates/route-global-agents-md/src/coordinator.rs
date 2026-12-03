//! What a save reaches of the server's configuration apply coordinator (@devryan/shared-runtime
//! lib/config-apply-coordinator.js, as application.js creates it): `createConfigChangeMarker(...)` called with
//! `('global behavior (AGENTS.md) updated', {}, changed)`, i.e. `classifyConfigChange` (scope `behavior`, reason
//! `CONFIG_BEHAVIOR_CHANGED`), `markChanged`, `getStatus` and `mutationResponse`. The coordinator's apply,
//! acknowledge and idle watcher belong to other routes and never run here, so of its state only the revision, the
//! pending changes' scopes and reason codes (one kind here) and `changedAt` can change: `inFlight`, `lastError`
//! and `waitingRevision` stay at their initial values, `appliedRevision` at 0, and the active-session count is
//! the cold session runtime's 0. The state is the process's (a restart starts it again).

use std::sync::Mutex;

use crate::plant::{self, Plant};

/// The coordinator's state that a mark changes.
#[derive(Debug, Default)]
struct State {
    revision: u64,
    /// Pending changes (each one `behavior` / `CONFIG_BEHAVIOR_CHANGED`): only whether there is one is visible.
    pending: usize,
    changed_at_ms: Option<u64>,
}

/// The coordinator and its marker.
#[derive(Debug, Default)]
pub struct Coordinator {
    state: Mutex<State>,
}

/// `getRuntimeMode()`: `isExternalOpenCode || ENV_SKIP_OPENCODE_START ? 'external' : 'managed'` (isExternalOpenCode
/// false: it is set only when the server finds an external OpenCode at startup).
pub fn external() -> bool {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| value == "true");
    set("OPENCODE_SKIP_START") || set("DEVRYAN_SKIP_OPENCODE_START")
}

/// `getCurrentCanForceConfigRestart()`: a principal of scope `local-admin` (or role admin, which no judged principal
/// is); no principal: the multi-user runtime is not enabled, so true.
pub fn can_force_restart(scope: Option<&str>) -> bool {
    if plant::on(Plant::CanForceFalse) {
        return false;
    }
    match scope {
        Some(scope) => scope == "local-admin",
        None => true,
    }
}

impl Coordinator {
    pub fn new() -> Self {
        let state = State {
            revision: u64::from(plant::on(Plant::RevisionStartsAt1)),
            ..State::default()
        };
        Coordinator { state: Mutex::new(state) }
    }

    /// `markConfigChange(reason, {}, changed)` as JSON text (the marker's answer, spread over the runtime's result
    /// by the caller): `runtimeApplied`, `runtimeMessage`, then `mutationResponse(getStatus(...))`.
    pub fn mark(&self, changed: bool, can_force: bool, now_ms: u64) -> Fields {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if changed || plant::on(Plant::RevisionOnUnchanged) {
            state.revision += 1;
            if !plant::on(Plant::ChangedAtMissing) {
                state.changed_at_ms = Some(now_ms);
            }
            state.pending += 1;
        } else if plant::on(Plant::ChangedAtOnUnchanged) && state.changed_at_ms.is_some() {
            state.changed_at_ms = Some(now_ms);
        }
        let external = external();
        let pending = state.pending > 0;
        let state_name = if pending && external {
            "external_restart_required"
        } else if pending {
            "pending"
        } else {
            "clean"
        };
        let scopes = if pending {
            if plant::on(Plant::ScopeAgents) { "[\"agents\"]" } else { "[\"behavior\"]" }
        } else {
            "[]"
        };
        let reasons = if pending {
            if plant::on(Plant::ScopeAgents) {
                "[\"CONFIG_AGENTS_CHANGED\"]"
            } else {
                "[\"CONFIG_BEHAVIOR_CHANGED\"]"
            }
        } else {
            "[]"
        };
        let mode = if external { "external" } else { "managed" };
        let mut status = format!(
            "{{\"revision\":{},\"appliedRevision\":0,\"state\":\"{state_name}\",\"pending\":{pending},\"scopes\":{scopes},\"reasonCodes\":{reasons}",
            state.revision
        );
        if let Some(at) = state.changed_at_ms {
            status.push_str(&format!(",\"changedAt\":\"{}\"", iso_string(at)));
        }
        status.push_str(&format!(
            ",\"activeSessionCount\":0,\"runtimeMode\":\"{mode}\",\"canApplyWhenIdle\":{},\"canForceRestart\":{}}}",
            !external,
            !external && can_force
        ));
        let message = if external {
            "Configuration saved. Restart the external OpenCode runtime, then acknowledge the restart in DevRyan."
        } else {
            "Configuration saved. Apply the pending changes when it is safe to restart OpenCode."
        };
        Fields {
            runtime_message: message,
            rest: format!(
                ",\"requiresApply\":{pending},\"applyRevision\":{},\"applyScopes\":{scopes},\"applyStatus\":{status},\"requiresReload\":false",
                state.revision
            ),
        }
    }
}

/// The marker's answer: `runtimeApplied` (always false, in the runtime's place), the message, and the rest as JSON
/// members (each preceded by a comma).
pub struct Fields {
    pub runtime_message: &'static str,
    pub rest: String,
}

/// `new Date(ms).toISOString()` for a time after 1970 and before 10000.
pub fn iso_string(ms: u64) -> String {
    let days = (ms / 86_400_000) as i64;
    let in_day = ms % 86_400_000;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        in_day / 3_600_000,
        in_day / 60_000 % 60,
        in_day / 1_000 % 60,
        in_day % 1_000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_strings_like_v8() {
        assert_eq!(iso_string(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_string(951_782_400_000), "2000-02-29T00:00:00.000Z");
        assert_eq!(iso_string(1_764_633_599_999), "2025-12-01T23:59:59.999Z");
        assert_eq!(iso_string(4_102_444_800_001), "2100-01-01T00:00:00.001Z");
    }
}
