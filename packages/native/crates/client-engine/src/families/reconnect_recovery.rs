//! `packages/ui/src/sync/reconnect-recovery.ts` (family `reconnect-recovery`, package C12): reconnect candidates,
//! session status baselines, authoritative status merges, the stale-session decision and the provider stall and
//! long-running tool fingerprints. The abort guard's status filter is a module port
//! (`filterSessionStatusThroughAbortGuard`: the guard's state is the abort-guard family's); `Date.now()` is a clock
//! effect, read only when the caller gives no `now`. Inlined: materialization (`getSessionMaterializationStatus`),
//! compaction-summary, and sdk-result (`unwrapSdkResult`, re-exported; message-fetch's code).

use crate::ctx::Ctx;
use crate::js::regex::Literal;
use crate::js::{
    Js, Kind, Obj, Proto, Value, get, get_opt, get_value_key_opt, has_property, iterate, math_max, own_entries, s, strict_equals, string, to_property_key,
    truthy, type_of,
};
use crate::plant;

use super::arg;
use super::materialization::get_session_materialization_status;
use super::message_fetch::unwrap_sdk_result_named;
use super::projection::{find, greater_or_equal, last, numeric, some};
use super::session_record::has_own;
use super::store::{map_get, map_has, map_set, new_map, new_set, record, set_add};
use super::turn_state::{at, has_entries, is_compaction_summary_info};

pub const EXPORTS: &[&str] = &[
    "unwrapSdkResult",
    "getActiveSessionRecoveryCooldownMs",
    "getActiveSessionRecoveryActivityAt",
    "getPendingToolInputStallFingerprint",
    "getProviderInferenceStallFingerprint",
    "getProviderStallFingerprint",
    "getLongRunningToolFingerprint",
    "haveSameLongRunningToolFingerprint",
    "shouldConfirmLongRunningTool",
    "haveSameProviderStallFingerprint",
    "haveSamePendingToolInputStallFingerprint",
    "getReconnectCandidateSessionIds",
    "captureSessionStatusBaseline",
    "filterUnchangedSessionStatusCandidates",
    "toAuthoritativeSessionStatus",
    "mergeAuthoritativeSessionStatuses",
    "mergeRecoveredSessionStatuses",
    "shouldRecoverStaleActiveSession",
];

pub const PORTS: &[&str] = &["filterSessionStatusThroughAbortGuard"];

const ACTIVE_SESSION_STATUS_STALE_MS: f64 = 20_000.0;
const ACTIVE_SESSION_RECOVERY_COOLDOWN_MS: f64 = 15_000.0;
const ACTIVE_SESSION_RECOVERY_MAX_COOLDOWN_MS: f64 = 60_000.0;
const LONG_RUNNING_TOOL_SEMANTIC_SILENCE_MS: f64 = 600_000.0;

static STATUS_SEPARATORS: Literal = Literal::new(r"[\s_-]+", "g");

pub fn call(ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let arg = |index| arg(args, index);
    let fingerprint = |found: Option<Value>| found.unwrap_or(Value::Null);
    Some(match export {
        "unwrapSdkResult" => unwrap_sdk_result_named(&arg(0), &arg(1)),
        "getActiveSessionRecoveryCooldownMs" => Ok(Value::Number(cooldown_ms(&arg(0)))),
        "getActiveSessionRecoveryActivityAt" => (|| {
            let input = arg(0);
            let status = get(&input, "status", "input.status")?;
            let now = get(&input, "now", "input.now")?;
            activity_at(&status, &now, &input)
        })(),
        "getPendingToolInputStallFingerprint" => pending_tool_input(&arg(0)).map(fingerprint),
        "getProviderInferenceStallFingerprint" => inference(&arg(0)).map(fingerprint),
        "getProviderStallFingerprint" => (|| {
            let input = arg(0);
            Ok(match pending_tool_input(&input)? {
                Some(found) => found,
                None => fingerprint(inference(&input)?),
            })
        })(),
        "getLongRunningToolFingerprint" => long_running_tool(&arg(0)).map(fingerprint),
        "haveSameLongRunningToolFingerprint" => same_long_running(&arg(0), &arg(1)).map(Value::Bool),
        "shouldConfirmLongRunningTool" => should_confirm_long_running_tool(&arg(0)).map(Value::Bool),
        "haveSameProviderStallFingerprint" | "haveSamePendingToolInputStallFingerprint" => same_provider_stall(&arg(0), &arg(1)).map(Value::Bool),
        "getReconnectCandidateSessionIds" => reconnect_candidates(&arg(0), &arg(1)),
        "captureSessionStatusBaseline" => capture_baseline(&arg(0), &arg(1)),
        "filterUnchangedSessionStatusCandidates" => filter_unchanged(&arg(0)),
        "toAuthoritativeSessionStatus" => to_authoritative(&arg(0)).map(|status| status.unwrap_or(Value::Undefined)),
        "mergeAuthoritativeSessionStatuses" | "mergeRecoveredSessionStatuses" => merge_authoritative(ctx, &arg(0)),
        "shouldRecoverStaleActiveSession" => should_recover(ctx, &arg(0)).map(Value::Bool),
        _ => return None,
    })
}

/// `getActiveSessionRecoveryCooldownMs(failureCount = 0)`.
fn cooldown_ms(failure_count: &Value) -> f64 {
    let count = match failure_count {
        Value::Undefined => 0.0,
        Value::Number(count) if count.is_finite() => math_max(0.0, count.floor()),
        _ => 0.0,
    };
    let base = if plant::on("reconnect-recovery-cooldown-linear") {
        ACTIVE_SESSION_RECOVERY_COOLDOWN_MS * (count + 1.0)
    } else {
        ACTIVE_SESSION_RECOVERY_COOLDOWN_MS * 2f64.powf(count)
    };
    if plant::on("reconnect-recovery-cooldown-uncapped") {
        base
    } else {
        base.min(ACTIVE_SESSION_RECOVERY_MAX_COOLDOWN_MS)
    }
}

/// `getActiveSessionRecoveryActivityAt({ status, now, lastStatusEventAt, lastOutputEventAt })`, the two event times
/// read from `input`.
fn activity_at(status: &Value, now: &Value, input: &Value) -> Js {
    let last_status = get(input, "lastStatusEventAt", "input.lastStatusEventAt")?;
    let last_output = get(input, "lastOutputEventAt", "input.lastOutputEventAt")?;
    if get_opt(status, "type").is_str("retry") && !plant::on("reconnect-recovery-retry-as-busy") {
        let times: Vec<f64> = [&last_status, &last_output].iter().filter_map(|value| value.as_number()).collect();
        if times.is_empty() {
            return Ok(now.clone());
        }
        return Ok(Value::Number(times.into_iter().fold(f64::NEG_INFINITY, math_max)));
    }
    for value in [last_output, last_status] {
        if !value.is_nullish() {
            return Ok(value);
        }
    }
    Ok(now.clone())
}

/// `nonEmptyString(value)`: the trimmed text, or `None`.
fn non_empty_string(value: &Value) -> Option<Value> {
    match value {
        Value::String(text) => {
            let trimmed = string::trim(text);
            (!trimmed.is_empty()).then(|| Value::String(trimmed.into()))
        }
        _ => None,
    }
}

/// `isEmptyPlainObject(value)`.
fn is_empty_plain_object(value: &Value) -> bool {
    match value {
        Value::Object(object) if type_of(value) == "object" && !object.is_array() => crate::js::own_keys(object).is_empty(),
        _ => false,
    }
}

/// `getIncompleteRootAssistantSnapshot(input)`: the trailing incomplete root assistant, its anchor and its parts.
fn snapshot(input: &Value) -> Js<Option<(Value, Value, Value)>> {
    let state = get(input, "state", "input.state")?;
    let session_id = get(input, "sessionID", "input.sessionID")?;
    if !get_opt(
        &at(&state, "session_status", &session_id, "input.state.session_status[input.sessionID]")?,
        "type",
    )
    .is_str("busy")
        && !plant::on("reconnect-recovery-idle-snapshot")
    {
        return Ok(None);
    }
    let sessions = get(&state, "session", "input.state.session")?;
    let session = find(&sessions, "input.state.session.find", &mut |candidate| {
        Ok(strict_equals(&get(candidate, "id", "candidate.id")?, &session_id))
    })?;
    if !truthy(&session) || (truthy(&get(&session, "parentID", "session.parentID")?) && !plant::on("reconnect-recovery-child-snapshot")) {
        return Ok(None);
    }
    if has_entries(&at(&state, "permission", &session_id, "input.state.permission[input.sessionID]")?)? {
        return Ok(None);
    }
    if has_entries(&at(&state, "question", &session_id, "input.state.question[input.sessionID]")?)? && !plant::on("reconnect-recovery-questions-ignored") {
        return Ok(None);
    }
    let messages = at(&state, "message", &session_id, "input.state.message[input.sessionID]")?;
    let messages = if messages.is_nullish() {
        Value::Object(Obj::array(Vec::new()))
    } else {
        messages
    };
    let assistant = last(&messages, "messages.at")?;
    if !truthy(&assistant) || !get(&assistant, "role", "assistant.role")?.is_str("assistant") || truthy(&get(&assistant, "error", "assistant.error")?) {
        return Ok(None);
    }
    if matches!(get_opt(&get(&assistant, "time", "assistant.time")?, "completed"), Value::Number(_)) && !plant::on("reconnect-recovery-completed-counts") {
        return Ok(None);
    }
    if matches!(get(&assistant, "finish", "assistant.finish")?, Value::String(text) if !text.is_empty()) {
        return Ok(None);
    }
    let Some(anchor) = non_empty_string(&get(&assistant, "parentID", "assistant.parentID")?) else {
        return Ok(None);
    };
    let parts = at(&state, "part", &get(&assistant, "id", "assistant.id")?, "input.state.part[assistant.id]")?;
    let parts = if parts.is_nullish() { Value::Object(Obj::array(Vec::new())) } else { parts };
    Ok(Some((assistant, anchor, parts)))
}

/// The three ids of a trailing tool part (`id`, `callID`, `tool`), each a non-empty trimmed string.
fn tool_ids(part: &Value) -> Js<Option<(Value, Value, Value)>> {
    let part_id = non_empty_string(&get(part, "id", "trailingPart.id")?);
    let call_id = non_empty_string(&get(part, "callID", "trailingPart.callID")?);
    let tool = non_empty_string(&get(part, "tool", "trailingPart.tool")?);
    Ok(match (part_id, call_id, tool) {
        (Some(part_id), Some(call_id), Some(tool)) => Some((part_id, call_id, tool)),
        _ => None,
    })
}

fn lower(value: &Value) -> Vec<u16> {
    value.as_str().map_or_else(Vec::new, |text| string::to_lower_case(text))
}

/// `getPendingToolInputStallFingerprint(input)`.
pub(crate) fn pending_tool_input(input: &Value) -> Js<Option<Value>> {
    let Some((assistant, anchor, parts)) = snapshot(input)? else {
        return Ok(None);
    };
    let trailing = last(&parts, "snapshot.parts.at")?;
    if !truthy(&trailing) || !get(&trailing, "type", "trailingPart.type")?.is_str("tool") {
        return Ok(None);
    }
    if !get_opt(&get(&trailing, "state", "trailingPart.state")?, "status").is_str("pending") {
        return Ok(None);
    }
    let state = get(&trailing, "state", "trailingPart.state")?;
    if !is_empty_plain_object(&get(&state, "input", "trailingPart.state.input")?) && !plant::on("reconnect-recovery-input-unchecked") {
        return Ok(None);
    }
    if !get(&state, "raw", "trailingPart.state.raw")?.is_str("") && !plant::on("reconnect-recovery-raw-unchecked") {
        return Ok(None);
    }
    let Some((part_id, call_id, tool)) = tool_ids(&trailing)? else {
        return Ok(None);
    };
    if lower(&tool).iter().copied().eq("devryan_task".encode_utf16()) && !plant::on("reconnect-recovery-task-tool-stalls") {
        return Ok(None);
    }
    Ok(Some(record(&[
        ("kind", Value::str("tool-input")),
        ("sessionID", get(input, "sessionID", "input.sessionID")?),
        ("assistantMessageID", get(&assistant, "id", "snapshot.assistant.id")?),
        ("anchorUserMessageID", anchor),
        ("partID", part_id),
        ("callID", call_id),
        ("tool", tool),
    ])))
}

/// `getProviderInferenceStallFingerprint(input)`.
pub(crate) fn inference(input: &Value) -> Js<Option<Value>> {
    let Some((assistant, anchor, parts)) = snapshot(input)? else {
        return Ok(None);
    };
    if !strict_equals(&get(&parts, "length", "snapshot.parts.length")?, &Value::Number(2.0)) {
        return Ok(None);
    }
    if is_compaction_summary_info(&assistant) && !plant::on("reconnect-recovery-compaction-stalls") {
        return Ok(None);
    }
    let items = iterate(&parts, "[stepStartPart, trailingPart]")?;
    let (step_start, trailing) = (
        items.first().cloned().unwrap_or(Value::Undefined),
        items.get(1).cloned().unwrap_or(Value::Undefined),
    );
    if !get(&step_start, "type", "stepStartPart.type")?.is_str("step-start") && !plant::on("reconnect-recovery-step-start-unchecked") {
        return Ok(None);
    }
    let part_type = get(&trailing, "type", "trailingPart.type")?;
    if !part_type.is_str("reasoning") && !part_type.is_str("text") {
        return Ok(None);
    }
    match get(&trailing, "text", "trailingPart.text")? {
        Value::String(text) if string::trim(&text).is_empty() || plant::on("reconnect-recovery-text-counts-as-silence") => {}
        _ => return Ok(None),
    }
    let (Some(step_start_id), Some(part_id)) = (
        non_empty_string(&get(&step_start, "id", "stepStartPart.id")?),
        non_empty_string(&get(&trailing, "id", "trailingPart.id")?),
    ) else {
        return Ok(None);
    };
    Ok(Some(record(&[
        ("kind", Value::str("inference")),
        ("sessionID", get(input, "sessionID", "input.sessionID")?),
        ("assistantMessageID", get(&assistant, "id", "snapshot.assistant.id")?),
        ("anchorUserMessageID", anchor),
        ("stepStartPartID", step_start_id),
        ("partID", part_id),
        ("partType", get(&trailing, "type", "trailingPart.type")?),
    ])))
}

/// `normalizeToolStatus(status)`.
fn normalize_tool_status(status: &Value) -> Vec<u16> {
    match status {
        Value::String(text) => {
            let lowered = string::to_lower_case(string::trim(text));
            if plant::on("reconnect-recovery-status-separators-kept") {
                lowered
            } else {
                STATUS_SEPARATORS.replace(&lowered, "").to_vec()
            }
        }
        _ => Vec::new(),
    }
}

/// `getLongRunningToolFingerprint(input)`.
pub(crate) fn long_running_tool(input: &Value) -> Js<Option<Value>> {
    let Some((assistant, anchor, parts)) = snapshot(input)? else {
        return Ok(None);
    };
    let trailing = last(&parts, "snapshot.parts.at")?;
    if !truthy(&trailing) || !get(&trailing, "type", "trailingPart.type")?.is_str("tool") {
        return Ok(None);
    }
    let status = normalize_tool_status(&get_opt(&get(&trailing, "state", "trailingPart.state")?, "status"));
    let running = ["running", "started", "inprogress", "processing", "executing"];
    let running = if plant::on("reconnect-recovery-running-only") {
        &running[..1]
    } else {
        &running[..]
    };
    if !running.iter().any(|known| status.iter().copied().eq(known.encode_utf16())) {
        return Ok(None);
    }
    let Some((part_id, call_id, tool)) = tool_ids(&trailing)? else {
        return Ok(None);
    };
    let name: Vec<u16> = lower(&Value::String(string::trim(tool.as_str().expect("a trimmed string")).into()))
        .into_iter()
        .map(|unit| {
            if unit == u16::from(b'-') && !plant::on("reconnect-recovery-tool-hyphen-kept") {
                u16::from(b'_')
            } else {
                unit
            }
        })
        .collect();
    let recoverable =
        ["bash", "shell"].iter().any(|known| name.iter().copied().eq(known.encode_utf16())) || plant::on("reconnect-recovery-any-tool-recoverable");
    if !recoverable {
        return Ok(None);
    }
    Ok(Some(record(&[
        ("kind", Value::str("long-running-tool")),
        ("sessionID", get(input, "sessionID", "input.sessionID")?),
        ("assistantMessageID", get(&assistant, "id", "snapshot.assistant.id")?),
        ("anchorUserMessageID", anchor),
        ("partID", part_id),
        ("callID", call_id),
        ("tool", tool),
    ])))
}

/// The members compared one by one (`left.key === right.key` for each, in order).
fn same_members(left: &Value, right: &Value, keys: &[&str]) -> Js<bool> {
    for key in keys {
        if !strict_equals(&get(left, key, "left")?, &get(right, key, "right")?) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `haveSameLongRunningToolFingerprint(left, right)`.
pub(crate) fn same_long_running(left: &Value, right: &Value) -> Js<bool> {
    if strict_equals(left, right) {
        return Ok(true);
    }
    if !truthy(left) || !truthy(right) {
        return Ok(false);
    }
    let keys: &[&str] = if plant::on("reconnect-recovery-long-running-call-unchecked") {
        &["sessionID", "assistantMessageID", "anchorUserMessageID", "partID", "tool"]
    } else {
        &["sessionID", "assistantMessageID", "anchorUserMessageID", "partID", "callID", "tool"]
    };
    same_members(left, right, keys)
}

/// `shouldConfirmLongRunningTool(input)`.
fn should_confirm_long_running_tool(input: &Value) -> Js<bool> {
    let threshold = get(input, "thresholdMs", "input.thresholdMs")?;
    let threshold = if threshold.is_nullish() {
        Value::Number(LONG_RUNNING_TOOL_SEMANTIC_SILENCE_MS)
    } else {
        threshold
    };
    if truthy(&get(input, "managedChildActive", "input.managedChildActive")?) && !plant::on("reconnect-recovery-managed-child-ignored") {
        return Ok(false);
    }
    if !greater_or_equal(&get(input, "silentForMs", "input.silentForMs")?, &threshold)? {
        return Ok(false);
    }
    if !truthy(&get(input, "after", "input.after")?) {
        return Ok(false);
    }
    same_long_running(&get(input, "before", "input.before")?, &get(input, "after", "input.after")?)
}

/// `haveSameProviderStallFingerprint(left, right)`.
pub(crate) fn same_provider_stall(left: &Value, right: &Value) -> Js<bool> {
    if strict_equals(left, right) {
        return Ok(true);
    }
    if !truthy(left) || !truthy(right) || !strict_equals(&get(left, "kind", "left.kind")?, &get(right, "kind", "right.kind")?) {
        return Ok(false);
    }
    if !same_members(left, right, &["sessionID", "assistantMessageID", "anchorUserMessageID", "partID"])? {
        return Ok(false);
    }
    let (left_kind, right_kind) = (get(left, "kind", "left.kind")?, get(right, "kind", "right.kind")?);
    if left_kind.is_str("tool-input") && right_kind.is_str("tool-input") {
        return same_members(
            left,
            right,
            if plant::on("reconnect-recovery-stall-tool-unchecked") {
                &["callID"]
            } else {
                &["callID", "tool"]
            },
        );
    }
    if left_kind.is_str("inference") && right_kind.is_str("inference") {
        return same_members(left, right, &["stepStartPartID", "partType"]);
    }
    Ok(false)
}

/// `Object.entries(value ?? {})`.
fn entries_or_empty(value: &Value, expression: &str) -> Js<Vec<(crate::js::Str, Value)>> {
    match value {
        Value::Undefined | Value::Null => Ok(Vec::new()),
        Value::Object(object) => Ok(own_entries(object)),
        Value::String(_) => Err(crate::js::error(
            "TypeError",
            &format!("client-engine: Object.entries of a string ({expression}) is not reproduced"),
        )),
        _ => Ok(Vec::new()),
    }
}

/// `Object.hasOwn(value ?? {}, key)`.
fn has_own_or_empty(value: &Value, key: &Value) -> Js<bool> {
    match value {
        Value::Undefined | Value::Null => Ok(false),
        Value::Object(object) => Ok(has_own(object, &to_property_key(key)?)),
        Value::String(_) => Err(crate::js::error("TypeError", "client-engine: Object.hasOwn of a string is not reproduced")),
        _ => Ok(false),
    }
}

/// `getReconnectCandidateSessionIds(state, options)`.
fn reconnect_candidates(state: &Value, options: &Value) -> Js {
    let ids = new_set();
    for (session_id, status) in entries_or_empty(&get(state, "session_status", "state.session_status")?, "state.session_status")? {
        if truthy(&status) && !get(&status, "type", "status.type")?.is_str("idle") {
            set_add(&ids, Value::String(session_id), "ids")?;
        }
    }
    let message_table = get(state, "message", "state.message")?;
    for (session_id, messages) in entries_or_empty(&message_table, "state.message")? {
        let length = numeric(&get(&messages, "length", "messages.length")?)?;
        let last_message = get_value_key_opt(&messages, &Value::Number(length - 1.0))?;
        let incomplete = truthy(&last_message)
            && get(&last_message, "role", "lastMessage.role")?.is_str("assistant")
            && !matches!(get_opt(&get(&last_message, "time", "lastMessage.time")?, "completed"), Value::Number(_));
        if incomplete {
            set_add(&ids, Value::String(session_id), "ids")?;
        } else if !plant::on("reconnect-recovery-materialization-ignored") {
            let message = if message_table.is_nullish() { record(&[]) } else { message_table.clone() };
            let part = get(state, "part", "state.part")?;
            let part = if part.is_nullish() { record(&[]) } else { part };
            let status = get_session_materialization_status(&record(&[("message", message), ("part", part)]), &Value::String(session_id.clone()))?;
            if !truthy(&get(&status, "renderable", "status.renderable")?) {
                set_add(&ids, Value::String(session_id), "ids")?;
            }
        }
    }
    let parent_ids = new_set();
    let sessions = get(state, "session", "state.session")?;
    for session in iterate(&sessions, "state.session")? {
        let parent_id = get(&session, "parentID", "session.parentID")?;
        if truthy(&parent_id) && !plant::on("reconnect-recovery-parents-ignored") {
            set_add(&parent_ids, parent_id, "parentIds")?;
        }
    }
    for parent_id in iterate(&parent_ids, "parentIds")? {
        set_add(&ids, parent_id, "ids")?;
    }
    let viewed = get_opt(options, "viewedSession");
    let viewed_id = get_opt(&viewed, "sessionId");
    if truthy(&viewed_id)
        && (strict_equals(&get(&viewed, "directory", "viewedSession.directory")?, &get_opt(options, "directory"))
            || plant::on("reconnect-recovery-viewed-any-directory"))
    {
        let session_id = get(&viewed, "sessionId", "viewedSession.sessionId")?;
        let exists = some(&sessions, "state.session.some", &mut |session| {
            Ok(strict_equals(&get(session, "id", "session.id")?, &session_id))
        })? || has_own_or_empty(&get(state, "session_status", "state.session_status")?, &session_id)?
            || has_own_or_empty(&get(state, "message", "state.message")?, &session_id)?
            || plant::on("reconnect-recovery-viewed-unchecked");
        if exists {
            set_add(&ids, session_id, "ids")?;
        }
    }
    Ok(Value::Object(Obj::array(iterate(&ids, "ids")?)))
}

/// `cloneSessionStatus(status)`.
fn clone_status(status: &Value) -> Value {
    if !truthy(status) {
        Value::Undefined
    } else if plant::on("reconnect-recovery-baseline-shared") {
        status.clone()
    } else {
        Value::Object(crate::js::spread(status))
    }
}

/// `captureSessionStatusBaseline(current, candidateSessionIds)`.
fn capture_baseline(current: &Value, candidates: &Value) -> Js {
    let baseline = new_map();
    for session_id in iterate(candidates, "candidateSessionIds")? {
        let status = crate::js::get_key(current, &to_property_key(&session_id)?, "current[sessionId]")?;
        map_set(&baseline, session_id, clone_status(&status), "baseline")?;
    }
    Ok(baseline)
}

/// `haveEquivalentSessionStatus(left, right)`.
fn equivalent_status(left: &Value, right: &Value) -> Js<bool> {
    if strict_equals(left, right) {
        return Ok(true);
    }
    if !truthy(left) || !truthy(right) || !strict_equals(&get(left, "type", "left.type")?, &get(right, "type", "right.type")?) {
        return Ok(false);
    }
    if !get(left, "type", "left.type")?.is_str("retry")
        || !get(right, "type", "right.type")?.is_str("retry")
        || plant::on("reconnect-recovery-retry-details-ignored")
    {
        return Ok(true);
    }
    same_members(left, right, &["attempt", "message", "next"])
}

/// `filterUnchangedSessionStatusCandidates(input)`.
fn filter_unchanged(input: &Value) -> Js {
    let eligible = new_set();
    for session_id in iterate(&get(input, "candidateSessionIds", "input.candidateSessionIds")?, "input.candidateSessionIds")? {
        let baseline = get(input, "baseline", "input.baseline")?;
        if !map_has(&baseline, &session_id, "input.baseline")? && !plant::on("reconnect-recovery-baseline-unchecked") {
            continue;
        }
        let current = crate::js::get_key(
            &get(input, "current", "input.current")?,
            &to_property_key(&session_id)?,
            "input.current[sessionId]",
        )?;
        if !equivalent_status(&current, &map_get(&get(input, "baseline", "input.baseline")?, &session_id, "input.baseline")?)? {
            continue;
        }
        set_add(&eligible, session_id, "eligible")?;
    }
    Ok(Value::Object(Obj::array(iterate(&eligible, "eligible")?)))
}

fn is_plain_object_value(value: &Value) -> bool {
    matches!(value, Value::Object(object) if type_of(value) == "object" && !object.is_array())
}

/// `"key" in status`.
fn has(status: &Value, key: &str) -> bool {
    matches!(status, Value::Object(object) if has_property(object, &s(key)))
}

/// `toAuthoritativeSessionStatus(status)`.
fn to_authoritative(status: &Value) -> Js<Option<Value>> {
    if !truthy(status) || !is_plain_object_value(status) || !has(status, "type") {
        return Ok(None);
    }
    let kind = get(status, "type", "status.type")?;
    if kind.is_str("idle") || kind.is_str("busy") {
        return Ok(Some(record(&[("type", kind)])));
    }
    if !kind.is_str("retry") || !has(status, "attempt") || !has(status, "message") || !has(status, "next") {
        return Ok(None);
    }
    let attempt = get(status, "attempt", "status.attempt")?;
    let message = get(status, "message", "status.message")?;
    let next = get(status, "next", "status.next")?;
    let safe_attempt = matches!(attempt, Value::Number(n) if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 && (n >= 0.0 || plant::on("reconnect-recovery-negative-attempt")));
    let valid_next = matches!(next, Value::Number(n) if n.is_finite() && n >= 0.0);
    if safe_attempt && matches!(message, Value::String(_)) && valid_next {
        return Ok(Some(record(&[
            ("type", Value::str("retry")),
            ("attempt", attempt),
            ("message", message),
            ("next", next),
        ])));
    }
    Ok(None)
}

/// `Object.getPrototypeOf(snapshot)` is `Object.prototype` or `null`.
fn has_plain_prototype(value: &Value) -> bool {
    match value {
        Value::Object(object) => matches!(object.borrow().kind, Kind::Object(Proto::Object | Proto::Null)),
        _ => false,
    }
}

/// `mergeAuthoritativeSessionStatuses(input)` (and `mergeRecoveredSessionStatuses`, which only forwards it).
fn merge_authoritative(ctx: &mut Ctx<'_>, input: &Value) -> Js {
    let snapshot = get(input, "authoritative", "input.authoritative")?;
    if !truthy(&snapshot) || !is_plain_object_value(&snapshot) || (!has_plain_prototype(&snapshot) && !plant::on("reconnect-recovery-prototype-unchecked")) {
        return get(input, "current", "input.current");
    }
    let statuses = new_map();
    for (session_id, raw) in entries_or_empty(&snapshot, "snapshot")? {
        match to_authoritative(&raw)? {
            Some(status) => map_set(&statuses, Value::String(session_id), status, "statuses")?,
            None if plant::on("reconnect-recovery-malformed-entry-skipped") => {}
            None => return get(input, "current", "input.current"),
        }
    }
    let mut next: Option<Obj> = None;
    for session_id in iterate(&get(input, "candidateSessionIds", "input.candidateSessionIds")?, "input.candidateSessionIds")? {
        let raw = map_get(&statuses, &session_id, "statuses")?;
        let raw = if raw.is_nullish() { record(&[("type", Value::str("idle"))]) } else { raw };
        let status = if plant::on("reconnect-recovery-abort-guard-bypassed") {
            raw
        } else {
            ctx.port("filterSessionStatusThroughAbortGuard", &[session_id.clone(), raw])?
        };
        let current = get(input, "current", "input.current")?;
        let current_status = crate::js::get_key(&current, &to_property_key(&session_id)?, "input.current[sessionId]")?;
        let same_type = strict_equals(&current_status, &status) || strict_equals(&get_opt(&current_status, "type"), &get(&status, "type", "status.type")?);
        if same_type
            && (!get(&status, "type", "status.type")?.is_str("retry")
                || (strict_equals(&get_opt(&current_status, "attempt"), &get(&status, "attempt", "status.attempt")?)
                    && strict_equals(&get_opt(&current_status, "message"), &get(&status, "message", "status.message")?)
                    && strict_equals(&get_opt(&current_status, "next"), &get(&status, "next", "status.next")?))
                || plant::on("reconnect-recovery-retry-change-ignored"))
        {
            continue;
        }
        let target = match &next {
            Some(object) => object.clone(),
            None => {
                let copy = crate::js::spread(&current);
                next = Some(copy.clone());
                copy
            }
        };
        crate::js::set(&target, to_property_key(&session_id)?, status);
    }
    match next {
        Some(object) => Ok(Value::Object(object)),
        None => get(input, "current", "input.current"),
    }
}

/// `shouldRecoverStaleActiveSession(input)`.
fn should_recover(ctx: &mut Ctx<'_>, input: &Value) -> Js<bool> {
    let status = get(input, "status", "input.status")?;
    let status_type = get_opt(&status, "type");
    if !status_type.is_str("busy") && !status_type.is_str("retry") {
        return Ok(false);
    }
    let now = get(input, "now", "input.now")?;
    let now = if now.is_nullish() { ctx.date_now()? } else { now };
    let stale = get(input, "staleMs", "input.staleMs")?;
    let stale = if stale.is_nullish() || plant::on("reconnect-recovery-stale-default") {
        Value::Number(ACTIVE_SESSION_STATUS_STALE_MS)
    } else {
        stale
    };
    let cooldown = get(input, "cooldownMs", "input.cooldownMs")?;
    let cooldown = if cooldown.is_nullish() {
        Value::Number(ACTIVE_SESSION_RECOVERY_COOLDOWN_MS)
    } else {
        cooldown
    };
    let observed = activity_at(&get(input, "status", "input.status")?, &now, input)?;
    let silent = Value::Number(numeric(&now)? - numeric(&observed)?);
    if crate::js::less_than(&silent, &stale)? && !plant::on("reconnect-recovery-fresh-recovers") {
        return Ok(false);
    }
    let last_recovery = get(input, "lastRecoveryAt", "input.lastRecoveryAt")?;
    if let Value::Number(last_recovery) = last_recovery
        && crate::js::less_than(&Value::Number(numeric(&now)? - last_recovery), &cooldown)?
        && !plant::on("reconnect-recovery-cooldown-ignored")
    {
        return Ok(false);
    }
    Ok(true)
}
