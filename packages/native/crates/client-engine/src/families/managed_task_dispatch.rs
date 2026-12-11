//! `packages/ui/src/components/chat/managedTaskDispatch.ts` (family `managed-task-dispatch`, package C29): the Agent
//! Dispatch projections of managed-task tool parts. Pure over the caller's wave readers, which are injected ports
//! (`options.getTaskWaveId`, `isWaveOpen`, `isWaveActive`, `getWaveAwaitingTaskIds`, `getDispatchCallWaveId` of
//! `resolveManagedTaskTurnProjection`); a reader the caller leaves out is the module's own default and no port call.
//!
//! Inlined: `describeExecutionFailure` (the `execution-failure` family's port), the managed-task tool part decoder
//! with its guards, and the tool-name classification's `isManagedTaskToolName`, whose aliases never name
//! `devryan_task`, so only the normalization is kept. The decoder caches a part's view by part identity and state
//! object in a module `WeakMap`; the view is never handed out (the projections copy its strings), so decoding again
//! answers the same, unless a caller mutates a state object in place between two calls, which no recorded case does.
//!
//! No site is engine-dependent: no job, timer or engine message is reached, and every collection the module builds
//! iterates in insertion order (`Map`, `Set`).

use crate::js::regex::Literal;
use crate::js::{Js, Obj, Str, Value, error, get, iterate, json_parse, s, same_value_zero, string, to_string, truthy, type_of};
use crate::plant;

use super::store::record;
use super::{Injected, arg};

pub const EXPORTS: &[&str] = &["resolveManagedTaskFallbacks", "resolveManagedTaskDispatch", "resolveManagedTaskTurnProjection"];

const fn injected(key: &'static str) -> Injected {
    Injected {
        entry: "resolveManagedTaskTurnProjection",
        member: None,
        arg: 1,
        key: Some(key),
        name: key,
        only_function: false,
        collections: false,
    }
}

/// The port map's injected items.
pub const INJECTED: &[Injected] = &[
    injected("getTaskWaveId"),
    injected("isWaveOpen"),
    injected("isWaveActive"),
    injected("getWaveAwaitingTaskIds"),
    injected("getDispatchCallWaveId"),
];

pub fn call(ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    Some(match export {
        "resolveManagedTaskFallbacks" => fallbacks(&arg(args, 0)).map(|rows| array(rows.into_iter().map(|row| row.value).collect())),
        "resolveManagedTaskDispatch" => dispatch(&arg(args, 0)).map(|presentation| presentation.value()),
        "resolveManagedTaskTurnProjection" => turn_projection(ctx, &arg(args, 0), &arg(args, 1)),
        _ => return None,
    })
}

fn array(items: Vec<Value>) -> Value {
    Value::Object(Obj::array(items))
}

fn is(text: &[u16], word: &str) -> bool {
    text.iter().copied().eq(word.encode_utf16())
}

fn listed(list: &[&str], text: &[u16]) -> bool {
    list.iter().any(|item| is(text, item))
}

const DISPATCH_ACTIONS: &[&str] = &["start", "retry"];
const CONTROL_ACTIONS: &[&str] = &["status", "wait", "cancel", "continue", "resume", "recover_in_place", "abandon"];
const WAVE_CLOSING_ACTIONS: &[&str] = &["continue", "abandon"];
const TASK_STATUSES: &[&str] = &["queued", "starting", "running", "completed", "failed", "aborted", "interrupted"];
const START_FAILURE_STATUSES: &[&str] = &["error", "failed", "aborted", "cancelled", "canceled", "timeout", "timedout"];
const TASK_PREFIX: &str = "dvr_task_";
const WAVE_PREFIX: &str = "dvr_wave_";

static PORT_SUFFIX: Literal = Literal::new(r":\d+$", "");
static CAMEL: Literal = Literal::new("([a-z0-9])([A-Z])", "g");
static SEPARATORS: Literal = Literal::new(r"[-\s]+", "g");
static TOOL_CALL_SUFFIX: Literal = Literal::new("_?tool_?call$", "");
static STATUS_SEPARATORS: Literal = Literal::new(r"[\s_-]+", "g");
static WHITESPACE: Literal = Literal::new(r"\s+", "g");
static PERMISSION_RULES: Literal = Literal::new(r"\s+Here are some of the relevant rules\b", "i");

/// `value !== null && typeof value === 'object' && !Array.isArray(value)`.
fn is_record(value: &Value) -> bool {
    matches!(value, Value::Object(object) if !object.is_function() && !object.is_array())
}

/// `readTrimmedString(value)`: a non-blank string trimmed, else `''`.
fn trimmed(value: &Value) -> Str {
    match value {
        Value::String(text) if !string::trim(text).is_empty() => string::trim(text).into(),
        _ => s(""),
    }
}

/// `isManagedTaskToolName(toolName)`: `normalizeToolName(toolName) === 'devryan_task'` (no alias names it).
fn is_managed_task_tool_name(value: &Value) -> bool {
    let Value::String(text) = value else { return false };
    let text = string::trim(text);
    if text.is_empty() {
        return false;
    }
    let mut normalized: Str = PORT_SUFFIX.replace(text, "");
    if normalized.contains(&u16::from(b'.')) && !plant::on("mtd-dotted-name-kept") {
        let parts: Vec<Str> = string::split_by(&normalized, &s(".")).into_iter().filter(|part| !part.is_empty()).collect();
        if let Some(last) = parts.last() {
            normalized = last.clone();
        }
    }
    let normalized = CAMEL.replace(&normalized, "$1_$2");
    let normalized = SEPARATORS.replace(&normalized, "_");
    let normalized = if plant::on("mtd-tool-name-case-kept") {
        normalized.to_vec()
    } else {
        string::to_lower_case(&normalized)
    };
    let normalized = TOOL_CALL_SUFFIX.replace(&normalized, "");
    is(&normalized, "devryan_task")
}

/// The decoded view of a managed-task tool part (`decodeManagedTaskToolPart`).
struct View {
    action: Str,
    status: Str,
    agent: Str,
    label: Str,
    input_task_id: Str,
    output: Option<Value>,
    output_task: Option<Value>,
    follow_up_task: Option<Value>,
    error: Value,
}

/// `parseOutput(output)`.
fn parse_output(output: &Value) -> Js<Option<Value>> {
    if is_record(output) {
        return Ok(Some(output.clone()));
    }
    let Value::String(text) = output else { return Ok(None) };
    if string::trim(text).is_empty() {
        return Ok(None);
    }
    Ok(match json_parse(text) {
        Ok(parsed) if is_record(&parsed) => Some(parsed),
        _ => None,
    })
}

/// `decodeManagedTaskToolPart(part)`: the view of `part.state` (the module's cache answers the same view).
fn decode(part: &Value) -> Js<View> {
    let state = get(part, "state", "part.state")?;
    let empty = record(&[]);
    let record = if is_record(&state) { state } else { empty.clone() };
    let input = get(&record, "input", "record.input")?;
    let input = if is_record(&input) { input } else { empty };
    let output = parse_output(&get(&record, "output", "record.output")?)?;
    let member_record = |base: &Option<Value>, key: &str| -> Js<Option<Value>> {
        let Some(base) = base else { return Ok(None) };
        let value = get(base, key, key)?;
        Ok(if is_record(&value) { Some(value) } else { None })
    };
    let follow_up = member_record(&output, "followUpTask")?;
    Ok(View {
        action: trimmed(&get(&input, "action", "input.action")?),
        status: trimmed(&get(&record, "status", "record.status")?),
        agent: trimmed(&get(&input, "agent", "input.agent")?),
        label: trimmed(&get(&input, "label", "input.label")?),
        input_task_id: trimmed(&get(&input, "task_id", "input.task_id")?),
        output_task: member_record(&output, "task")?,
        follow_up_task: member_record(&follow_up, "task")?,
        output,
        error: get(&record, "error", "record.error")?,
    })
}

/// `part.type === 'tool' && isManagedTaskToolName(part.tool)`.
fn is_managed_tool_part(part: &Value) -> Js<bool> {
    Ok(get(part, "type", "part.type")?.is_str("tool") && is_managed_task_tool_name(&get(part, "tool", "part.tool")?))
}

/// A fallback row (`ManagedTaskDispatchFallback`) with its task id.
struct Fallback {
    task_id: Str,
    dispatch_call_id: Value,
    value: Value,
}

/// `typeof value === 'string' ? value.trim() : ''`.
fn trim_or_empty(value: &Value) -> Str {
    match value {
        Value::String(text) => string::trim(text).into(),
        _ => s(""),
    }
}

/// `fallbackFromTask(partId, task)`.
fn fallback_from_task(part_id: &Value, task: &Option<Value>) -> Js<Option<Fallback>> {
    let Some(task) = task else { return Ok(None) };
    let read = |key: &str| get(task, key, "task");
    let task_id = trim_or_empty(&read("taskId")?);
    // `string` trimmed, `null` for null or undefined, anything else invalid (`None`).
    let nullable = |value: Value| match value {
        Value::String(text) => Some(Value::String(string::trim(&text).into())),
        Value::Null => Some(Value::Null),
        Value::Undefined if !plant::on("mtd-undefined-dispatch-call-invalid") => Some(Value::Null),
        _ => None,
    };
    let dispatch_call_id = nullable(read("dispatchCallId")?);
    let agent = trim_or_empty(&read("agent")?);
    let label = trim_or_empty(&read("label")?);
    let status = trim_or_empty(&read("status")?);
    let directory = trim_or_empty(&read("directory")?);
    let child_session_id = match read("childSessionId")? {
        Value::String(text) => Some(Value::String(string::trim(&text).into())),
        Value::Null => Some(Value::Null),
        _ => None,
    };
    let status_known = listed(TASK_STATUSES, &status) || plant::on("mtd-any-task-status");
    let (Some(dispatch_call_id), Some(child_session_id)) = (dispatch_call_id, child_session_id) else {
        return Ok(None);
    };
    if !task_id.starts_with(&s(TASK_PREFIX)) || agent.is_empty() || label.is_empty() || !status_known || directory.is_empty() {
        return Ok(None);
    }
    let or_null = |value: Value| if truthy(&value) { value } else { Value::Null };
    let dispatch_call_id = or_null(dispatch_call_id);
    let value = record(&[
        ("partId", part_id.clone()),
        ("taskId", Value::String(task_id.clone())),
        ("dispatchCallId", dispatch_call_id.clone()),
        ("agent", Value::String(agent)),
        ("label", Value::String(label)),
        ("status", Value::String(status)),
        ("childSessionId", or_null(child_session_id)),
        ("directory", Value::String(directory)),
    ]);
    Ok(Some(Fallback {
        task_id,
        dispatch_call_id,
        value,
    }))
}

/// `resolveManagedTaskFallbacks(parts)`: the latest valid row per task id, in first-seen order.
fn fallbacks(parts: &Value) -> Js<Vec<Fallback>> {
    let mut latest: Vec<Fallback> = Vec::new();
    for part in iterate(parts, "parts")? {
        if !is_managed_tool_part(&part)? {
            continue;
        }
        let view = decode(&part)?;
        if !view.output.as_ref().is_some_and(truthy) {
            continue;
        }
        let part_id = get(&part, "id", "part.id")?;
        let candidates = if plant::on("mtd-follow-up-ignored") {
            vec![view.output_task]
        } else {
            vec![view.output_task, view.follow_up_task]
        };
        for candidate in candidates {
            let Some(fallback) = fallback_from_task(&part_id, &candidate)? else {
                continue;
            };
            match latest.iter_mut().find(|row| row.task_id == fallback.task_id) {
                Some(row) if !plant::on("mtd-first-fallback-kept") => *row = fallback,
                Some(_) => {}
                None => latest.push(fallback),
            }
        }
    }
    Ok(latest)
}

/// `taskIdFromPart(part)`: the started task of a start (its output task) or a retry (its follow-up task).
fn task_id_from_part(part: &Value) -> Js<Option<Value>> {
    if !is_managed_task_tool_name(&get(part, "tool", "part.tool")?) {
        return Ok(None);
    }
    let view = decode(part)?;
    let start = is(&view.action, "start");
    if !start && !is(&view.action, "retry") {
        return Ok(None);
    }
    let holder = if start != plant::on("mtd-retry-reads-output") {
        view.output_task
    } else {
        view.follow_up_task
    };
    let candidate = match holder {
        Some(holder) => get(&holder, "taskId", "?.taskId")?,
        None => Value::Undefined,
    };
    Ok(match &candidate {
        Value::String(text) if text.starts_with(&s(TASK_PREFIX)) => Some(candidate),
        _ => None,
    })
}

/// `readErrorMessage(value)`.
fn read_error_message(value: &Value) -> Js<Str> {
    let raw = match value {
        Value::String(text) => text.clone(),
        _ if is_record(value) => match get(value, "message", "value.message")? {
            Value::String(text) => text,
            _ => s(""),
        },
        _ => s(""),
    };
    let collapsed = if plant::on("mtd-error-whitespace-kept") {
        raw
    } else {
        WHITESPACE.replace(&raw, " ")
    };
    let normalized: Str = string::trim(&collapsed).into();
    if normalized.is_empty() {
        return Ok(s(""));
    }
    let index = PERMISSION_RULES.regexp().search(&normalized);
    let without_rules: Str = if index >= 0 && !plant::on("mtd-permission-rules-kept") {
        normalized[..usize::try_from(index).unwrap_or(0)].into()
    } else {
        normalized
    };
    if !plant::on("mtd-execution-codes-ignored")
        && let Some(described) = super::execution_failure::describe_execution_failure(&Value::String(without_rules.clone()))?
    {
        return Ok(described);
    }
    let limit = if plant::on("mtd-error-limit-200") { 200 } else { 240 };
    Ok(without_rules[..without_rules.len().min(limit)].into())
}

/// `pendingDispatchFromPart(part)`.
fn pending_dispatch_from_part(part: &Value) -> Js<Option<Pending>> {
    if !is_managed_task_tool_name(&get(part, "tool", "part.tool")?) {
        return Ok(None);
    }
    let view = decode(part)?;
    if !is(&view.action, "start") {
        return Ok(None);
    }
    let call_id = trim_or_empty(&get(part, "callID", "part.callID")?);
    let agent = if view.agent.is_empty() { s("agent") } else { view.agent.clone() };
    let label = if view.label.is_empty() || plant::on("mtd-default-label") {
        string::concat(&[&s("Managed "), &agent, &s(" task")])
    } else {
        view.label.clone()
    };
    let part_id = get(part, "id", "part.id")?;
    let dispatch_call_id = if call_id.is_empty() { Value::Null } else { Value::String(call_id) };
    let preparing = is(&view.status, "pending") || is(&view.status, "running") && !plant::on("mtd-running-not-preparing");
    let mut members = vec![
        ("partId", part_id.clone()),
        ("dispatchCallId", dispatch_call_id.clone()),
        ("agent", Value::String(agent)),
        ("label", Value::String(label)),
    ];
    if preparing {
        members.push(("status", Value::str("preparing")));
    } else {
        let lowered = string::to_lower_case(&view.status);
        let status = if plant::on("mtd-status-separators-kept") {
            lowered.into()
        } else {
            STATUS_SEPARATORS.replace(&lowered, "")
        };
        if !listed(START_FAILURE_STATUSES, &status) {
            return Ok(None);
        }
        members.push(("status", Value::str("error")));
        members.push(("errorMessage", Value::String(read_error_message(&view.error)?)));
    }
    Ok(Some(Pending {
        part_id,
        dispatch_call_id,
        value: record(&members),
    }))
}

/// A pending dispatch row (`PendingManagedTaskDispatch`).
struct Pending {
    part_id: Value,
    dispatch_call_id: Value,
    value: Value,
}

/// `closingDispositionTaskIdFromPart(part)`.
fn closing_disposition_task_id(part: &Value) -> Js<Option<Str>> {
    if !is_managed_task_tool_name(&get(part, "tool", "part.tool")?) {
        return Ok(None);
    }
    let view = decode(part)?;
    if !listed(&["pending", "running", "completed"], &view.status) {
        return Ok(None);
    }
    let closing: &[&str] = if plant::on("mtd-resume-closes-wave") {
        &["continue", "abandon", "resume"]
    } else {
        WAVE_CLOSING_ACTIONS
    };
    if !listed(closing, &view.action) {
        return Ok(None);
    }
    Ok(if view.input_task_id.starts_with(&s(TASK_PREFIX)) {
        Some(view.input_task_id)
    } else {
        None
    })
}

/// What `resolveManagedTaskDispatch` answers.
struct Presentation {
    content_parts: Vec<Value>,
    task_ids: Vec<Value>,
    pending: Vec<Pending>,
}

impl Presentation {
    fn value(self) -> Value {
        record(&[
            ("contentParts", array(self.content_parts)),
            ("taskIds", array(self.task_ids)),
            ("pendingDispatches", array(self.pending.into_iter().map(|row| row.value).collect())),
        ])
    }
}

/// `resolveManagedTaskDispatch(parts)`.
fn dispatch(parts: &Value) -> Js<Presentation> {
    let mut projected = Vec::new();
    let mut task_ids: Vec<Value> = Vec::new();
    let mut pending = Vec::new();
    let (mut dispatch_action, mut control_action, mut unknown_action, mut non_managed_tool) = (false, false, false, false);
    for part in iterate(parts, "parts")? {
        if !is_managed_tool_part(&part)? {
            if get(&part, "type", "part.type")?.is_str("tool") {
                non_managed_tool = true;
            }
            projected.push(part);
            continue;
        }
        let action = decode(&part)?.action;
        if listed(DISPATCH_ACTIONS, &action) {
            dispatch_action = true;
        } else if listed(CONTROL_ACTIONS, &action) {
            control_action = true;
        } else {
            unknown_action = true;
        }
        if let Some(task_id) = task_id_from_part(&part)? {
            if !task_ids.iter().any(|seen| same_value_zero(seen, &task_id)) || plant::on("mtd-task-ids-repeated") {
                task_ids.push(task_id);
            }
            continue;
        }
        if let Some(row) = pending_dispatch_from_part(&part)? {
            pending.push(row);
        }
    }
    let suppress = control_action && !dispatch_action && !unknown_action && (!non_managed_tool || plant::on("mtd-reasoning-dropped-beside-tools"));
    let content_parts = if suppress {
        let mut kept = Vec::new();
        for part in projected {
            if !get(&part, "type", "part.type")?.is_str("reasoning") {
                kept.push(part);
            }
        }
        kept
    } else {
        projected
    };
    Ok(Presentation {
        content_parts,
        task_ids,
        pending,
    })
}

/// An insertion-ordered `Map` keyed by SameValueZero.
struct Ordered<V> {
    entries: Vec<(Value, V)>,
}

impl<V> Ordered<V> {
    fn new() -> Self {
        Ordered { entries: Vec::new() }
    }

    fn get(&self, key: &Value) -> Option<&V> {
        self.entries.iter().find(|(own, _)| same_value_zero(own, key)).map(|(_, value)| value)
    }

    fn get_mut(&mut self, key: &Value) -> Option<&mut V> {
        self.entries.iter_mut().find(|(own, _)| same_value_zero(own, key)).map(|(_, value)| value)
    }

    fn has(&self, key: &Value) -> bool {
        self.get(key).is_some()
    }

    /// `map.set(key, value)`: a known key keeps its place.
    fn set(&mut self, key: Value, value: V) {
        match self.get_mut(&key) {
            Some(own) => *own = value,
            None => self.entries.push((key, value)),
        }
    }
}

/// `appendTo(map, key, value)`.
fn append_to<T>(map: &mut Ordered<Vec<T>>, key: &Value, value: T) {
    match map.get_mut(key) {
        Some(list) => list.push(value),
        None => map.entries.push((key.clone(), vec![value])),
    }
}

/// `normalizeWaveId(value)`.
fn normalize_wave_id(value: Value) -> Value {
    match &value {
        Value::String(text) if text.starts_with(&s(WAVE_PREFIX)) || plant::on("mtd-any-wave-label") && !text.is_empty() => value,
        _ => Value::Null,
    }
}

/// One card under construction (`ManagedTaskTurnProjection`).
struct Projection {
    owner: Value,
    wave_id: Value,
    task_ids: Vec<Value>,
    pending: Vec<Value>,
    fallbacks: Vec<Value>,
}

/// `ensureProjection(groupKey, messageId, waveId)`: the group's projection, made on first use.
fn ensure<'a>(groups: &'a mut Vec<(Str, Projection)>, key: Str, owner: &Value, wave_id: &Value) -> &'a mut Projection {
    let index = match groups.iter().position(|(own, _)| *own == key) {
        Some(index) => index,
        None => {
            groups.push((
                key,
                Projection {
                    owner: owner.clone(),
                    wave_id: wave_id.clone(),
                    task_ids: Vec::new(),
                    pending: Vec::new(),
                    fallbacks: Vec::new(),
                },
            ));
            groups.len() - 1
        }
    };
    &mut groups[index].1
}

/// `options.<key> ?? <default>`: `None` for the module's default.
fn reader(options: &Value, key: &str) -> Js<Option<Value>> {
    let value = get(options, key, "options")?;
    Ok(if value.is_nullish() { None } else { Some(value) })
}

/// `resolveManagedTaskTurnProjection(messages, options = {})`.
fn turn_projection(ctx: &mut crate::ctx::Ctx<'_>, messages: &Value, options: &Value) -> Js {
    let options = if matches!(options, Value::Undefined) { record(&[]) } else { options.clone() };
    let get_task_wave_id = reader(&options, "getTaskWaveId")?;
    let get_dispatch_call_wave_id = reader(&options, "getDispatchCallWaveId")?;
    let is_wave_active = get(&options, "isWaveActive", "options")?;
    let get_wave_awaiting = get(&options, "getWaveAwaitingTaskIds", "options")?;
    let legacy_is_wave_open = reader(&options, "isWaveOpen")?;

    // Pass 1: where each start was issued.
    let mut message_order: Vec<Value> = Vec::new();
    let mut dispatch_message_by_task: Ordered<Value> = Ordered::new();
    let mut message_by_dispatch_call: Ordered<Value> = Ordered::new();
    let mut pending_by_message: Ordered<Vec<Pending>> = Ordered::new();
    let mut seen_pending_parts: Vec<Value> = Vec::new();
    let mut closing: Vec<Str> = Vec::new();
    let mut all_parts: Vec<Value> = Vec::new();
    for message in iterate(messages, "messages")? {
        let message_id = get(&message, "messageId", "message.messageId")?;
        if !message_order.iter().any(|seen| same_value_zero(seen, &message_id)) {
            message_order.push(message_id.clone());
        }
        let parts = get(&message, "parts", "message.parts")?;
        all_parts.extend(iterate(&parts, "message.parts")?);
        for part in iterate(&parts, "message.parts")? {
            if !get(&part, "type", "part.type")?.is_str("tool") {
                continue;
            }
            if let Some(task_id) = closing_disposition_task_id(&part)?
                && !closing.contains(&task_id)
            {
                closing.push(task_id);
            }
        }
        let presentation = dispatch(&parts)?;
        for task_id in presentation.task_ids {
            if !dispatch_message_by_task.has(&task_id) {
                dispatch_message_by_task.set(task_id, message_id.clone());
            }
        }
        for row in presentation.pending {
            if seen_pending_parts.iter().any(|seen| same_value_zero(seen, &row.part_id)) && !plant::on("mtd-pending-parts-repeated") {
                continue;
            }
            seen_pending_parts.push(row.part_id.clone());
            if truthy(&row.dispatch_call_id) && !message_by_dispatch_call.has(&row.dispatch_call_id) {
                message_by_dispatch_call.set(row.dispatch_call_id.clone(), message_id.clone());
            }
            append_to(&mut pending_by_message, &message_id, row);
        }
    }

    // Pass 2: authoritative output re-homes a task to the message of its provisional start and retires that row.
    let mut fallback_by_task: Ordered<Value> = Ordered::new();
    let mut authoritative_calls: Vec<Value> = Vec::new();
    for fallback in fallbacks(&array(all_parts))? {
        let provisional = if truthy(&fallback.dispatch_call_id) {
            message_by_dispatch_call.get(&fallback.dispatch_call_id).cloned()
        } else {
            None
        };
        let task_id = Value::String(fallback.task_id.clone());
        // `provisional ?? dispatchMessageIdByTaskId.get(taskId)`.
        let dispatch_message = match &provisional {
            Some(message) if !message.is_nullish() && !plant::on("mtd-provisional-home-ignored") => Some(message.clone()),
            _ => dispatch_message_by_task.get(&task_id).cloned(),
        };
        let Some(dispatch_message) = dispatch_message.filter(truthy) else { continue };
        if truthy(&fallback.dispatch_call_id) && provisional.as_ref().is_some_and(truthy) && !plant::on("mtd-provisional-rows-kept") {
            authoritative_calls.push(fallback.dispatch_call_id.clone());
        }
        dispatch_message_by_task.set(task_id.clone(), dispatch_message);
        fallback_by_task.set(task_id, fallback.value);
    }
    let mut tasks_by_message: Ordered<Vec<Value>> = Ordered::new();
    for (task_id, message_id) in &dispatch_message_by_task.entries {
        append_to(&mut tasks_by_message, message_id, task_id.clone());
    }

    // Pass 3: group by wave; a group's owner is the first message that dispatched into it.
    let mut groups: Vec<(Str, Projection)> = Vec::new();
    let awaiting_mode = truthy(&is_wave_active) && truthy(&get_wave_awaiting) && !plant::on("mtd-awaiting-ignored");
    let is_wave_open = |ctx: &mut crate::ctx::Ctx<'_>, wave_id: &Value| -> Js<bool> {
        if awaiting_mode {
            if truthy(&ctx.call(&is_wave_active, std::slice::from_ref(wave_id), "isWaveActive")?) {
                return Ok(true);
            }
            let awaiting = ctx.call(&get_wave_awaiting, std::slice::from_ref(wave_id), "getWaveAwaitingTaskIds")?;
            let Value::Object(list) = &awaiting else {
                return Err(error(
                    "TypeError",
                    &format!("client-engine: getWaveAwaitingTaskIds(...).some of a {} is not reproduced", type_of(&awaiting)),
                ));
            };
            if !list.is_array() {
                return Err(error(
                    "TypeError",
                    "client-engine: getWaveAwaitingTaskIds(...).some of a non-array is not reproduced",
                ));
            }
            for task_id in iterate(&awaiting, "getWaveAwaitingTaskIds(waveId)")? {
                let disposed = matches!(&task_id, Value::String(text) if closing.contains(text));
                if !disposed {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        match &legacy_is_wave_open {
            Some(open) => Ok(truthy(&ctx.call(open, std::slice::from_ref(wave_id), "isWaveOpen")?)),
            None => Ok(false),
        }
    };
    let turn = s("turn");
    let mut latest_wave: Value = Value::Null;
    for message_id in &message_order {
        for task_id in tasks_by_message.get(message_id).cloned().unwrap_or_default() {
            let wave_id = match &get_task_wave_id {
                Some(reader) => normalize_wave_id(ctx.call(reader, std::slice::from_ref(&task_id), "getTaskWaveId")?),
                None => Value::Null,
            };
            let key = match &wave_id {
                Value::String(text) => text.clone(),
                _ => turn.clone(),
            };
            let projection = ensure(&mut groups, key, message_id, &wave_id);
            projection.task_ids.push(task_id.clone());
            if let Some(fallback) = fallback_by_task.get(&task_id) {
                projection.fallbacks.push(fallback.clone());
            }
            if !wave_id.is_nullish() && !plant::on("mtd-latest-wave-from-pending-only") {
                latest_wave = wave_id;
            }
        }
        let rows: Vec<(Value, Value)> = pending_by_message
            .get(message_id)
            .map(|rows| rows.iter().map(|row| (row.dispatch_call_id.clone(), row.value.clone())).collect())
            .unwrap_or_default();
        for (dispatch_call_id, row) in rows {
            if truthy(&dispatch_call_id) && authoritative_calls.iter().any(|call| same_value_zero(call, &dispatch_call_id)) {
                continue;
            }
            let stored = match (&get_dispatch_call_wave_id, truthy(&dispatch_call_id)) {
                (Some(reader), true) => normalize_wave_id(ctx.call(reader, std::slice::from_ref(&dispatch_call_id), "getDispatchCallWaveId")?),
                _ => Value::Null,
            };
            let predicted = if !stored.is_nullish() {
                stored.clone()
            } else if !latest_wave.is_nullish() && (is_wave_open(ctx, &latest_wave)? != plant::on("mtd-wave-open-inverted")) {
                latest_wave.clone()
            } else {
                Value::Null
            };
            let key = match &predicted {
                Value::String(text) => text.clone(),
                _ if latest_wave.is_nullish() => turn.clone(),
                _ => string::concat(&[&s("message:"), &to_string(message_id)?]),
            };
            ensure(&mut groups, key, message_id, &predicted).pending.push(row);
            if !stored.is_nullish() {
                latest_wave = stored;
            }
        }
    }

    // Pass 4: one card per owner message, merged in group order.
    let mut by_owner: Ordered<Projection> = Ordered::new();
    for (_, projection) in groups {
        match by_owner.get_mut(&projection.owner) {
            None => by_owner.entries.push((projection.owner.clone(), projection)),
            Some(existing) if plant::on("mtd-owner-merge-skipped") => {
                let _ = existing;
            }
            Some(existing) => {
                if existing.wave_id.is_nullish() {
                    existing.wave_id = projection.wave_id;
                }
                existing.task_ids.extend(projection.task_ids);
                existing.pending.extend(projection.pending);
                existing.fallbacks.extend(projection.fallbacks);
            }
        }
    }
    let cards = by_owner
        .entries
        .into_iter()
        .map(|(_, projection)| projection)
        .filter(|projection| !projection.task_ids.is_empty() || !projection.pending.is_empty())
        .map(|projection| {
            record(&[
                ("ownerMessageId", projection.owner),
                ("waveId", projection.wave_id),
                ("taskIds", array(projection.task_ids)),
                ("pendingDispatches", array(projection.pending)),
                ("fallbackTasks", array(projection.fallbacks)),
            ])
        })
        .collect();
    Ok(array(cards))
}
