//! `packages/ui/src/stores/useManagedOrchestrationStore.ts` (family `managed-orchestration-store`, package C26): the
//! managed tasks of every root session, their result envelopes and the indexes the chat reads. The module exports a
//! factory of zustand stores (`createManagedOrchestrationStore`), the store it makes with it at load
//! (`useManagedOrchestrationStore`, with the orchestration API `managedOrchestrationApi`), and the selectors object
//! `managedOrchestrationSelectors` (a namespace of entries: each function member makes the selector a component runs
//! on the state, a closure the unit hands out). One module binding, `dispatchWaveIndexCache` (`let`), keeps the
//! dispatch wave index the selector last built, by the identity of the state's two maps.
//!
//! Every store closes over its own `api` and idempotency key maker and its own bookkeeping: the snapshot loads in
//! flight per scope (each with the tasks removed while it loads), the action in flight per task, the recovery intents
//! (`AbortController`s, kept here as their signals: only the signal handed to the API is observable), the
//! idempotency keys per task and action, and the generation `reset` bumps. None of it is module state: the harness
//! does not seed it, and a unit keeps it as long as the module lives. The module's own store is the unit's `Core`
//! (its notifications are effects); a store the factory makes is kept here by hand (its state, its listeners, its API
//! and actions, functions the unit hands out), and no listener of the recorder's is subscribed to it.
//!
//! The ports: the orchestration API (a module port object, or the port object a test hands the factory as `api`;
//! each call's promise settles in an input), the orchestration runtime's lenient codec (`decodeTaskEventRecord`,
//! `decodeResultEnvelopePayload`, `decodeSnapshotPayload`) and its payload comparison
//! (`findManagedResultPayloadMismatch`), and the caller's idempotency key maker; the default one draws
//! `crypto.randomUUID()`. Inlined: the runtime's status table (`isTerminalManagedTaskStatus`,
//! `canTransitionManagedTaskStatus`), `truncateManagedText` (UTF-8 bytes; a string with a lone surrogate that needs
//! truncating is refused), `selectRequiredCheckTasks`, `canonicalEventType` and `isRecord`. Task ids sort with
//! `localeCompare` in the root collation (`js::collation`, decision CD4): an id beyond printable ASCII is refused.
//!
//! The async actions are `Promise.resolve().then(async () => { try ... catch ... finally ... })`, each one task with
//! one `await` (`promise::async_call`, `promise::await_value`). A test's mock of the API calls the store back from
//! inside its call (`onWaiting`, a selector, `cancelTask`, `reset`), so the family's code borrows the unit only
//! between port calls and store notifications (`StoreFamily::REENTRANT`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::collation::locale_compare;
use crate::js::{
    Js, Kind, Obj, Props, Proto, Str, Value, error, iterate, json_stringify, less_than, math_max, member, not_an_object, own_entries, own_keys, s, sort_by,
    spread, spread_into, strict_equals, string, to_number, to_property_key, to_string, truthy,
};
use crate::plant;
use crate::promise::{self, Flow, Outcome};
use crate::signal;

use super::arg;
use super::session_record::is_record;
use super::store::{Callable, Core, Handle, Shared, StoreFamily, Unit, detached_state, new_map, new_set, record, set_detached, with_unit};
use super::{Injected, Instance};

/// The module's function exports besides the store.
pub const EXPORTS: &[&str] = &["createManagedOrchestrationStore"];

/// The module ports (export names; the port map names the modules).
pub const PORTS: &[&str] = &[
    "managedOrchestrationApi",
    "decodeTaskEventRecord",
    "decodeResultEnvelopePayload",
    "decodeSnapshotPayload",
    "findManagedResultPayloadMismatch",
];

/// The module state bindings (the port map's order).
pub const BINDINGS: &[&str] = &["dispatchWaveIndexCache"];

const fn injected(key: Option<&'static str>, member: Option<&'static str>, name: &'static str, only_function: bool) -> Injected {
    Injected {
        entry: "createManagedOrchestrationStore",
        member,
        arg: 0,
        key,
        name,
        only_function,
        collections: false,
    }
}

/// The factory's injected ports: the caller's API and key maker, and the functions a test hands a store it made.
pub const INJECTED: &[Injected] = &[
    injected(Some("api"), None, "api", false),
    injected(Some("createIdempotencyKey"), None, "createIdempotencyKey", false),
    injected(None, Some("subscribe"), "subscriber", true),
    injected(None, Some("setState"), "updater", true),
];

/// `MAX_MANAGED_TASK_FAILURE_BYTES`.
const MAX_FAILURE_BYTES: usize = 16 * 1024;

/// The actions in a store's state, in the module's order.
const ACTIONS: &[&str] = &[
    "ingestEvent",
    "loadSnapshot",
    "cancelTask",
    "cancelRecoveryIntent",
    "acknowledgeTask",
    "setAutoResume",
    "reset",
];

/// zustand's API members, in `createStore`'s order.
const STORE_API: &[&str] = &["setState", "getState", "getInitialState", "subscribe"];

/// The selector factories of `managedOrchestrationSelectors` besides `dispatchWaveIndex` (the selector itself), in
/// the object's order: the member, the name the closure it returns runs as, and how many arguments it closes over.
const SELECTORS: &[(&str, &str, usize)] = &[
    ("hasIncompleteVerificationForObjective", "sel:hasIncompleteVerificationForObjective", 2),
    ("taskIdsForRoot", "sel:taskIdsForRoot", 1),
    ("taskIdForDispatchCall", "sel:taskIdForDispatchCall", 2),
    ("hasUndispositionedTasksForRoot", "sel:hasUndispositionedTasksForRoot", 1),
    ("hasActiveTasksForRoot", "sel:hasActiveTasksForRoot", 1),
    ("hasConfirmedSnapshotForRoot", "sel:hasConfirmedSnapshotForRoot", 1),
    ("isLoadingSnapshotForRoot", "sel:isLoadingSnapshotForRoot", 1),
    ("delegationPhaseForRoot", "sel:delegationPhaseForRoot", 1),
    ("hasManualRecoveryForRoot", "sel:hasManualRecoveryForRoot", 1),
    ("task", "sel:task", 1),
    ("taskIdForRecovery", "sel:taskIdForRecovery", 2),
    ("resultEnvelope", "sel:resultEnvelope", 1),
    ("autoResume", "sel:autoResume", 1),
    ("waitingReasonForTask", "sel:waitingReasonForTask", 1),
    ("latestTaskForChildSession", "sel:latestTaskForChildSession", 1),
    ("latestTaskAgentForChildSession", "sel:latestTaskAgentForChildSession", 1),
    ("manualRecoveryTaskIdForChildSession", "sel:manualRecoveryTaskIdForChildSession", 1),
    ("manualRecoveryFailureKindForChildSession", "sel:manualRecoveryFailureKindForChildSession", 1),
    ("pendingAction", "sel:pendingAction", 1),
    ("actionError", "sel:actionError", 1),
    ("queuePosition", "sel:queuePosition", 1),
];

/// `IMMUTABLE_PROJECTED_TASK_FIELDS`.
const IMMUTABLE_FIELDS: &[&str] = &[
    "owner",
    "taskId",
    "rootSessionId",
    "dispatchCallId",
    "dispatchGrouped",
    "dispatchWaveId",
    "parentTaskId",
    "directory",
    "sequence",
    "mode",
    "providerId",
    "modelId",
    "agent",
    "variant",
    "label",
    "attempt",
    "priorTaskId",
    "executionKind",
    "createdAt",
    "recoveryLineageId",
];

/// The members `sameRecord` compares by their JSON.
const JSON_FIELDS: &[&str] = &["canonicalRefs", "autoResume", "waitingReason", "transportRecovery"];

const WAITING_ERROR: &str = "Managed task changed while waiting for live events. Review its current result.";
const DEFAULT_ACTION_ERROR: &str = "Managed orchestration action failed";

type H = Handle<ManagedOrchestrationStore>;

/// A Map the store's closure keeps (`new Map()`): entries in insertion order, keys compared by SameValueZero.
struct Entries<T>(Vec<(Value, T)>);

impl<T> Default for Entries<T> {
    fn default() -> Self {
        Entries(Vec::new())
    }
}

impl<T> Entries<T> {
    fn get(&self, key: &Value) -> Option<&T> {
        self.0.iter().find(|(known, _)| crate::js::same_value_zero(known, key)).map(|(_, value)| value)
    }

    fn get_mut(&mut self, key: &Value) -> Option<&mut T> {
        self.0
            .iter_mut()
            .find(|(known, _)| crate::js::same_value_zero(known, key))
            .map(|(_, value)| value)
    }

    fn set(&mut self, key: Value, value: T) {
        match self.get_mut(&key) {
            Some(known) => *known = value,
            None => self.0.push((key, value)),
        }
    }

    fn delete(&mut self, key: &Value) {
        self.0.retain(|(known, _)| !crate::js::same_value_zero(known, key));
    }

    fn has(&self, key: &Value) -> bool {
        self.get(key).is_some()
    }
}

/// A task removed while a snapshot loads (`removedTasks`' value).
#[derive(Clone)]
struct Removed {
    root: Value,
    directory: Value,
    sequence: f64,
}

/// `removedDuringLoad`, shared by the load's closure and its `snapshotLoads` entry.
type RemovedTasks = Rc<RefCell<Entries<Removed>>>;

/// A `snapshotLoads` entry.
struct Load {
    promise: Value,
    token: u64,
    removed: RemovedTasks,
}

/// An `actionPromises` entry.
#[derive(Clone)]
struct Action {
    promise: Value,
    token: u64,
    removed: bool,
}

/// What one store's actions close over.
#[derive(Default)]
struct Closure {
    /// `options.api`; `None`: the module's `managedOrchestrationApi`.
    api: Option<Value>,
    /// `options.createIdempotencyKey`; `None`: the module's default (a `crypto.randomUUID()` draw).
    create_key: Option<Value>,
    loads: Entries<Load>,
    actions: Entries<Action>,
    /// The recovery intents' signals (each `AbortController` is only its signal here).
    intents: Entries<Obj>,
    keys: Entries<Entries<Value>>,
    generation: u64,
}

/// A store the factory made: zustand's state and listeners, and the hook it handed out.
struct Made {
    state: Value,
    initial: Value,
    listeners: Vec<Value>,
}

/// The module: its binding, its constants, every store's closure (the module's own first) and the stores the
/// factory made.
pub struct ManagedOrchestrationStore {
    cache: Value,
    handle: H,
    lenient: Value,
    empty_task_ids: Value,
    empty_index: Value,
    closures: Vec<Closure>,
    made: Vec<Made>,
    tokens: u64,
}

// ---------------------------------------------------------------- values

fn number(value: f64) -> Value {
    Value::Number(value)
}

fn text(value: &str) -> Value {
    Value::str(value)
}

/// `base.key` (the engine's TypeError on `null` and `undefined`).
fn rd(base: &Value, key: &str) -> Js {
    crate::js::get(base, key, key)
}

/// `base?.key`.
fn opt(base: &Value, key: &str) -> Js {
    if base.is_nullish() { Ok(Value::Undefined) } else { rd(base, key) }
}

/// `base[key]` for a key that is a value.
fn at(base: &Value, key: &Value) -> Js {
    let property = to_property_key(key)?;
    member(base, &property).ok_or_else(|| not_an_object(base, "base[key]"))
}

/// `value ?? fallback`.
fn or(value: Value, fallback: Value) -> Value {
    if value.is_nullish() { fallback } else { value }
}

/// `Object.is(left, right)`.
fn object_is(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => (a.is_nan() && b.is_nan()) || (a == b && a.is_sign_negative() == b.is_sign_negative()),
        _ => strict_equals(left, right),
    }
}

/// `{ ...base, key: value, ... }`.
fn with(base: &Value, members: Vec<(&str, Value)>) -> Value {
    let mut props = Props::default();
    spread_into(&mut props, base);
    for (key, value) in members {
        props.set(s(key), value);
    }
    Value::Object(Obj::new(Kind::Object(Proto::Object), props))
}

/// `{ ...base }` as an object to write.
fn copy(base: &Value) -> Obj {
    spread(base)
}

fn write(object: &Obj, key: &Value, value: Value) -> Js<()> {
    crate::js::set(object, to_property_key(key)?, value);
    Ok(())
}

fn remove(object: &Obj, key: &Value) -> Js<()> {
    crate::js::delete(object, &to_property_key(key)?);
    Ok(())
}

/// `Object.values(value)`.
fn values_of(value: &Value) -> Js<Vec<Value>> {
    match value {
        Value::Object(object) => Ok(own_entries(object).into_iter().map(|(_, item)| item).collect()),
        Value::Undefined | Value::Null => Err(not_an_object(value, "Object.values")),
        Value::String(units) => Ok(units.iter().map(|unit| Value::String(vec![*unit].into())).collect()),
        _ => Ok(Vec::new()),
    }
}

/// `Object.prototype.hasOwnProperty.call(object, key)`.
fn has_own(object: &Value, key: &Value) -> Js<bool> {
    match object {
        Value::Object(object) => {
            let key = to_property_key(key)?;
            Ok(own_keys(object).iter().any(|known| **known == *key))
        }
        Value::Undefined | Value::Null => Err(not_an_object(object, "Object.prototype.hasOwnProperty.call")),
        _ => Ok(false),
    }
}

/// The elements of an array the module iterates (`.map`, `.some`, `for...of`); anything else is refused, as is an array
/// with holes (its callbacks would skip them).
fn list(ctx: &mut Ctx<'_>, value: &Value, expression: &str) -> Js<Vec<Value>> {
    if let Value::Object(object) = value
        && object.is_array()
    {
        let present = object.present_elements().map_or(0, |items| items.len());
        if Some(present as u32) != object.array_len() {
            return Err(ctx.refuse(format!("{expression} of an array with holes")));
        }
        return iterate(value, expression);
    }
    Err(ctx.refuse(format!("{expression} of a value that is no array")))
}

/// `Number.isSafeInteger(value)`.
fn is_safe_integer(value: &Value) -> bool {
    matches!(value, Value::Number(number) if number.is_finite() && number.trunc() == *number && number.abs() <= 9_007_199_254_740_991.0)
}

/// `error instanceof Error ? error.message : 'Managed orchestration action failed'`.
fn error_message(ctx: &mut Ctx<'_>, thrown: &Value) -> Js {
    if plant::on("mo-error-message-generic") {
        return Ok(text(DEFAULT_ACTION_ERROR));
    }
    match thrown {
        Value::Object(object) if matches!(object.borrow().kind, Kind::Error { .. }) => rd(thrown, "message"),
        Value::Object(object) if matches!(object.borrow().kind, Kind::Port(_)) => Err(ctx.refuse("instanceof Error of a port object".into())),
        _ => Ok(text(DEFAULT_ACTION_ERROR)),
    }
}

/// `left.localeCompare(right)` (the root collation, printable ASCII only).
fn locale(left: &Value, right: &Value, refused: &mut bool) -> Js<f64> {
    let Value::String(left) = left else {
        *refused = true;
        return Err(Value::Undefined);
    };
    let right = to_string(right)?;
    match locale_compare(left, &right) {
        Some(order) => Ok(if plant::on("mo-collation-reversed") { -order } else { order }),
        None => {
            *refused = true;
            Err(Value::Undefined)
        }
    }
}

fn refuse_collation(ctx: &mut Ctx<'_>) -> Value {
    ctx.refuse("localeCompare of task ids that are no strings or beyond printable ASCII, which the root collation table does not place".into())
}

/// `left.sequence - right.sequence || left.createdAt - right.createdAt || left.taskId.localeCompare(right.taskId)`.
fn task_order(left: &Value, right: &Value, refused: &mut bool) -> Js<f64> {
    let sequence = to_number(&rd(left, "sequence")?) - to_number(&rd(right, "sequence")?);
    if sequence != 0.0 && !sequence.is_nan() && !plant::on("mo-root-order-ignores-sequence") {
        return Ok(sequence);
    }
    let created = to_number(&rd(left, "createdAt")?) - to_number(&rd(right, "createdAt")?);
    if created != 0.0 && !created.is_nan() {
        return Ok(created);
    }
    locale(&rd(left, "taskId")?, &rd(right, "taskId")?, refused)
}

/// Sorts tasks by `task_order`.
fn sort_tasks(ctx: &mut Ctx<'_>, tasks: &mut Vec<Value>) -> Js<()> {
    let mut refused = false;
    let sorted = sort_by(tasks, &mut |left: &Value, right: &Value| task_order(left, right, &mut refused));
    if refused {
        return Err(refuse_collation(ctx));
    }
    sorted
}

// ---------------------------------------------------------------- the orchestration runtime, inlined

const TERMINAL: &[&str] = &["completed", "failed", "aborted", "interrupted"];

/// `isTerminalManagedTaskStatus(status)`.
fn is_terminal(status: &Value) -> bool {
    TERMINAL.iter().any(|known| status.is_str(known))
}

/// `canTransitionManagedTaskStatus(from, to)`: `from === to || Boolean(ALLOWED_TRANSITIONS[from]?.has(to))`.
fn can_transition(ctx: &mut Ctx<'_>, from: &Value, to: &Value) -> Js<bool> {
    if strict_equals(from, to) {
        return Ok(true);
    }
    let allowed: &[&str] = match from {
        Value::String(_) if from.is_str("queued") => &["starting", "aborted"],
        Value::String(_) if from.is_str("starting") => &["running", "failed", "aborted", "interrupted"],
        Value::String(_) if from.is_str("running") => &["completed", "failed", "aborted", "interrupted"],
        Value::Object(_) => return Err(ctx.refuse("a task status that is an object".into())),
        other => {
            // A key of `Object.prototype` reads a function there, whose `.has` is no function: the engine's TypeError.
            let key = to_property_key(other)?;
            if !matches!(member(&Value::Object(Obj::object()), &key), Some(Value::Undefined)) {
                return Err(ctx.refuse("a task status that names a member of Object.prototype".into()));
            }
            &[]
        }
    };
    Ok(allowed.iter().any(|known| to.is_str(known)))
}

fn status_stage(status: &Value) -> f64 {
    if status.is_str("queued") {
        0.0
    } else if status.is_str("starting") {
        1.0
    } else if status.is_str("running") {
        2.0
    } else {
        3.0
    }
}

/// The UTF-8 length of UTF-16 text (`TextEncoder`: a lone surrogate is U+FFFD, three bytes), and whether it holds one.
fn utf8_length(units: &[u16]) -> (usize, bool) {
    let (mut bytes, mut lone, mut index) = (0, false, 0);
    while index < units.len() {
        let unit = units[index];
        if (0xD800..0xDC00).contains(&unit) && index + 1 < units.len() && (0xDC00..0xE000).contains(&units[index + 1]) {
            bytes += 4;
            index += 2;
            continue;
        }
        if (0xD800..0xE000).contains(&unit) {
            lone = true;
            bytes += 3;
        } else {
            bytes += if unit < 0x80 {
                1
            } else if unit < 0x800 {
                2
            } else {
                3
            };
        }
        index += 1;
    }
    (bytes, lone)
}

/// `truncateManagedText(value, maxBytes)` for a string: the value when its UTF-8 fits, else its longest prefix of
/// whole code points that fits (what decoding the first bytes and dropping code points until the prefix is the value's
/// gives); a string with a lone surrogate that needs cutting is refused.
fn truncate(ctx: &mut Ctx<'_>, units: &[u16], max: usize) -> Js<Str> {
    let (bytes, lone) = utf8_length(units);
    if bytes <= max || plant::on("mo-warning-unbounded") {
        return Ok(units.into());
    }
    if lone {
        return Err(ctx.refuse("truncateManagedText of a string with a lone surrogate".into()));
    }
    let limit = if plant::on("mo-warning-bound-in-units") { usize::MAX } else { max };
    let (mut used, mut index) = (0, 0);
    while index < units.len() {
        let pair = (0xD800..0xDC00).contains(&units[index]);
        let width = if pair { 2 } else { 1 };
        let (size, _) = utf8_length(&units[index..index + width]);
        if used + size > limit || (limit == usize::MAX && index + width > max) {
            break;
        }
        used += size;
        index += width;
    }
    Ok(units[..index].into())
}

/// `canonicalEventType(type)`: the `openchamber:` alias read as `devryan:`.
fn canonical_event_type(units: &Str) -> Str {
    let legacy: Vec<u16> = "openchamber:".encode_utf16().collect();
    if units.starts_with(&legacy) && !plant::on("mo-legacy-prefix-kept") {
        let mut out: Vec<u16> = "devryan:".encode_utf16().collect();
        out.extend_from_slice(&units[legacy.len()..]);
        return out.into();
    }
    units.clone()
}

/// `task.dispatchObjectiveId ?? task.dispatchGroupId ?? task.verification?.objectiveId`.
fn objective_of(task: &Value) -> Js {
    let first = rd(task, "dispatchObjectiveId")?;
    if !first.is_nullish() {
        return Ok(first);
    }
    let second = rd(task, "dispatchGroupId")?;
    if !second.is_nullish() {
        return Ok(second);
    }
    opt(&rd(task, "verification")?, "objectiveId")
}

/// `selectRequiredCheckTasks(tasks, objectiveId)`.
fn select_required_check_tasks(tasks: &[Value], objective: &Value) -> Js<Vec<Value>> {
    let mut kept = Vec::new();
    for task in tasks {
        if !strict_equals(&objective_of(task)?, objective) || !truthy(&opt(&rd(task, "requiredChecks")?, "length")?) {
            continue;
        }
        let checks = json_stringify(&rd(task, "requiredChecks")?)?;
        let mut superseded = false;
        for next in tasks {
            if plant::on("mo-verification-retry-ignored") {
                break;
            }
            if strict_equals(&rd(next, "priorTaskId")?, &rd(task, "taskId")?)
                && strict_equals(&rd(next, "rootSessionId")?, &rd(task, "rootSessionId")?)
                && strict_equals(&rd(next, "directory")?, &rd(task, "directory")?)
                && strict_equals(&objective_of(next)?, objective)
                && json_stringify(&rd(next, "requiredChecks")?)? == checks
            {
                superseded = true;
                break;
            }
        }
        if !superseded {
            kept.push(task.clone());
        }
    }
    Ok(kept)
}

// ---------------------------------------------------------------- the merge rules

/// `sameRecord(left, right)`.
fn same_record(left: &Value, right: &Value) -> Js<bool> {
    let (Value::Object(left_object), Value::Object(right_object)) = (left, right) else {
        return Err(error("TypeError", "client-engine: sameRecord of a value that is no object is not reproduced"));
    };
    let keys = own_keys(left_object);
    if keys.len() != own_keys(right_object).len() {
        return Ok(false);
    }
    for key in keys {
        let left_value = member(left, &key).unwrap_or(Value::Undefined);
        let right_value = member(right, &key).unwrap_or(Value::Undefined);
        if JSON_FIELDS.iter().any(|name| name.encode_utf16().eq(key.iter().copied())) {
            if json_stringify(&left_value)? != json_stringify(&right_value)? {
                return Ok(false);
            }
        } else if !object_is(&left_value, &right_value) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `metadataRegressed(current, incoming)`.
fn metadata_regressed(current: &Value, incoming: &Value) -> Js<bool> {
    for key in ["childSessionId", "startedAt", "finishedAt"] {
        let known = rd(current, key)?;
        if !matches!(known, Value::Null) && !strict_equals(&rd(incoming, key)?, &known) {
            if key == "finishedAt" && plant::on("mo-metadata-regression-merged") {
                continue;
            }
            return Ok(true);
        }
    }
    Ok(false)
}

/// `immutableTaskMetadataChanged(current, incoming)`.
fn immutable_changed(current: &Value, incoming: &Value) -> Js<bool> {
    if plant::on("mo-immutable-change-merged") {
        return Ok(false);
    }
    for key in IMMUTABLE_FIELDS {
        if !object_is(&rd(current, key)?, &rd(incoming, key)?) {
            return Ok(true);
        }
    }
    Ok(matches!(rd(current, "timeoutAt")?, Value::Null) != matches!(rd(incoming, "timeoutAt")?, Value::Null))
}

/// `left > right`.
fn greater(left: &Value, right: &Value) -> Js<bool> {
    less_than(right, left)
}

/// `mergeTask(current, incoming)`.
fn merge_task(ctx: &mut Ctx<'_>, current: &Value, incoming: &Value) -> Js {
    if !truthy(current) {
        return Ok(incoming.clone());
    }
    if immutable_changed(current, incoming)? {
        return Ok(current.clone());
    }
    let current_verification = rd(current, "verification")?;
    let incoming_verification = rd(incoming, "verification")?;
    if is_terminal(&rd(current, "status")?) && !plant::on("mo-terminal-overwritten") {
        // Execution is immutable after settlement; verification may be rerun or waived.
        if truthy(&incoming_verification) {
            let observed = rd(&incoming_verification, "observedAt")?;
            let known = or(opt(&current_verification, "observedAt")?, number(-1.0));
            let newer = if plant::on("mo-verification-older-wins") {
                !greater(&observed, &known)?
            } else {
                greater(&observed, &known)?
            };
            if newer {
                return Ok(with(current, vec![("verification", incoming_verification)]));
            }
        }
        return Ok(current.clone());
    }
    if metadata_regressed(current, incoming)? {
        return Ok(current.clone());
    }
    let revision = |task: &Value| -> Js { Ok(or(opt(&rd(task, "transportRecovery")?, "revision")?, number(0.0))) };
    if less_than(&revision(incoming)?, &revision(current)?)? && !plant::on("mo-transport-revision-ignored") {
        return Ok(current.clone());
    }
    let (from, to) = (rd(current, "status")?, rd(incoming, "status")?);
    if !can_transition(ctx, &from, &to)? {
        let skipped_forward = status_stage(&to) > status_stage(&from);
        if !skipped_forward && !plant::on("mo-backward-accepted") {
            return Ok(current.clone());
        }
        if skipped_forward && plant::on("mo-skip-forward-refused") {
            return Ok(current.clone());
        }
    }
    let incoming_prompted = rd(incoming, "childPromptedAt")?;
    let incoming_first = rd(incoming, "firstAssistantPartAt")?;
    let incoming_timeout = rd(incoming, "timeoutAt")?;
    let child_prompted_at = if plant::on("mo-progress-stamp-cleared") {
        incoming_prompted.clone()
    } else {
        or(rd(current, "childPromptedAt")?, incoming_prompted.clone())
    };
    let first_assistant_part_at = or(rd(current, "firstAssistantPartAt")?, incoming_first.clone());
    let current_timeout = rd(current, "timeoutAt")?;
    let timeout_at = if !matches!(current_timeout, Value::Null) && !matches!(incoming_timeout, Value::Null) && !plant::on("mo-timeout-not-renewed") {
        number(math_max(to_number(&current_timeout), to_number(&incoming_timeout)))
    } else {
        incoming_timeout.clone()
    };
    let current_observed = or(opt(&current_verification, "observedAt")?, number(-1.0));
    let incoming_observed = or(opt(&incoming_verification, "observedAt")?, number(-1.0));
    let verification = if greater(&current_observed, &incoming_observed)? {
        current_verification
    } else {
        incoming_verification.clone()
    };
    let changed = !strict_equals(&child_prompted_at, &incoming_prompted)
        || !strict_equals(&first_assistant_part_at, &incoming_first)
        || !strict_equals(&timeout_at, &incoming_timeout)
        || !strict_equals(&verification, &incoming_verification);
    let next = if changed {
        let mut members = vec![
            ("childPromptedAt", child_prompted_at),
            ("firstAssistantPartAt", first_assistant_part_at),
            ("timeoutAt", timeout_at),
        ];
        if truthy(&verification) {
            members.push(("verification", verification));
        }
        with(incoming, members)
    } else {
        incoming.clone()
    };
    if same_record(current, &next)? && !plant::on("mo-same-task-replaced") {
        return Ok(current.clone());
    }
    Ok(next)
}

/// `mergeEnvelope(current, incoming)`.
fn merge_envelope(current: &Value, incoming: &Value) -> Js {
    if !truthy(current) {
        return Ok(incoming.clone());
    }
    let older = less_than(&rd(incoming, "sequence")?, &rd(current, "sequence")?)? && !plant::on("mo-envelope-older-wins");
    if !strict_equals(&rd(current, "envelopeId")?, &rd(incoming, "envelopeId")?) || older {
        return Ok(current.clone());
    }
    if same_record(current, incoming)? {
        return Ok(current.clone());
    }
    if !matches!(rd(current, "action")?, Value::Null) && !plant::on("mo-envelope-acknowledged-replaced") {
        return Ok(current.clone());
    }
    if matches!(rd(incoming, "action")?, Value::Null) {
        let current_revision = or(opt(&rd(current, "autoResume")?, "revision")?, number(0.0));
        let incoming_revision = or(opt(&rd(incoming, "autoResume")?, "revision")?, number(0.0));
        if greater(&incoming_revision, &current_revision)? || plant::on("mo-auto-resume-revision-ignored") {
            return Ok(incoming.clone());
        }
        if strict_equals(&incoming_revision, &current_revision)
            && !object_is(&rd(incoming, "providerResetAt")?, &rd(current, "providerResetAt")?)
            && !plant::on("mo-provider-reset-ignored")
        {
            return Ok(incoming.clone());
        }
        return Ok(current.clone());
    }
    if matches!(rd(incoming, "acknowledgedAt")?, Value::Null) && !plant::on("mo-envelope-unacknowledged-accepted") {
        return Ok(current.clone());
    }
    Ok(incoming.clone())
}

/// `sameIds(left, right)`.
fn same_ids(ctx: &mut Ctx<'_>, left: &Value, right: &[Value]) -> Js<bool> {
    if plant::on("mo-root-ids-identity-lost") {
        return Ok(false);
    }
    match left {
        Value::Object(object) if object.is_array() => {
            let items = list(ctx, left, "left.every")?;
            Ok(items.len() == right.len() && items.iter().zip(right).all(|(a, b)| strict_equals(a, b)))
        }
        other if !truthy(other) => Ok(false),
        _ => Err(ctx.refuse("task ids of a root that are no array".into())),
    }
}

/// An insertion-ordered Set of values (SameValueZero).
fn add(set: &mut Vec<Value>, value: Value) {
    if !set.iter().any(|known| crate::js::same_value_zero(known, &value)) {
        set.push(value);
    }
}

fn contains(set: &[Value], value: &Value) -> bool {
    set.iter().any(|known| crate::js::same_value_zero(known, value))
}

/// `withRootIds(current, tasksById, roots)`.
fn with_root_ids(ctx: &mut Ctx<'_>, current: &Value, tasks_by_id: &Value, roots: &[Value]) -> Js {
    let mut grouped: Vec<(Value, Vec<Value>)> = roots.iter().map(|root| (root.clone(), Vec::new())).collect();
    for task in values_of(tasks_by_id)? {
        let root = rd(&task, "rootSessionId")?;
        if let Some((_, tasks)) = grouped.iter_mut().find(|(known, _)| crate::js::same_value_zero(known, &root)) {
            tasks.push(task);
        }
    }
    let mut next: Option<Obj> = None;
    for (root, mut tasks) in grouped {
        sort_tasks(ctx, &mut tasks)?;
        let ids = tasks.iter().map(|task| rd(task, "taskId")).collect::<Js<Vec<Value>>>()?;
        let previous = at(current, &root)?;
        if same_ids(ctx, &previous, &ids)? {
            continue;
        }
        let target = next.get_or_insert_with(|| copy(current));
        if !ids.is_empty() || plant::on("mo-root-empty-kept") {
            write(target, &root, Value::Object(Obj::array(ids)))?;
        } else {
            remove(target, &root)?;
        }
    }
    Ok(next.map_or_else(|| current.clone(), Value::Object))
}

/// `isManualRecoveryTask(task, envelope)`.
fn is_manual_recovery(task: &Value, envelope: &Value) -> Js<bool> {
    if !truthy(&rd(task, "childSessionId")?) || !truthy(&opt(envelope, "resumable")?) || !matches!(rd(envelope, "action")?, Value::Null) {
        return Ok(false);
    }
    let flag = |key: &str| -> Js<bool> { Ok(matches!(rd(task, key)?, Value::Bool(true))) };
    Ok(flag("manualRecoveryRequired")?
        || (!plant::on("mo-manual-recovery-ignores-stopped") && flag("stoppedRecoveryAvailable")?)
        || flag("userStoppedRecoveryAvailable")?)
}

/// `childIndexMembershipChanged(current, next, currentEnvelope, nextEnvelope)`.
fn child_membership_changed(current: &Value, next: &Value, current_envelope: &Value, next_envelope: &Value) -> Js<bool> {
    if !truthy(current) || !strict_equals(&rd(current, "childSessionId")?, &rd(next, "childSessionId")?) {
        return Ok(true);
    }
    Ok(is_manual_recovery(current, current_envelope)? != is_manual_recovery(next, next_envelope)?)
}

/// `isLaterChildTask(task, previous)`.
fn is_later_child(ctx: &mut Ctx<'_>, task: &Value, previous: Option<&Value>) -> Js<bool> {
    let Some(previous) = previous.filter(|previous| truthy(previous)) else {
        return Ok(true);
    };
    let (sequence, known) = (rd(task, "sequence")?, rd(previous, "sequence")?);
    let later = if plant::on("mo-child-latest-earliest") {
        less_than(&sequence, &known)?
    } else {
        greater(&sequence, &known)?
    };
    if later {
        return Ok(true);
    }
    if !strict_equals(&sequence, &known) {
        return Ok(false);
    }
    let mut refused = false;
    match locale(&rd(task, "taskId")?, &rd(previous, "taskId")?, &mut refused) {
        Ok(order) => Ok(order > 0.0),
        Err(_) if refused => Err(refuse_collation(ctx)),
        Err(thrown) => Err(thrown),
    }
}

/// `reconcileChildIndex(current, selected, childSessionIds)`.
fn reconcile_child_index(current: &Value, selected: &Entries<Value>, children: &[Value]) -> Js {
    let mut next: Option<Obj> = None;
    for child in children {
        let task_id = match selected.get(child) {
            Some(task) => rd(task, "taskId")?,
            None => Value::Undefined,
        };
        if strict_equals(&at(current, child)?, &task_id) {
            continue;
        }
        let target = next.get_or_insert_with(|| copy(current));
        if truthy(&task_id) {
            write(target, child, task_id)?;
        } else {
            remove(target, child)?;
        }
    }
    Ok(next.map_or_else(|| current.clone(), Value::Object))
}

/// `withChildTaskIndexes(current, tasksById, resultEnvelopesByTaskId, childSessionIds)`: the two indexes.
fn with_child_indexes(ctx: &mut Ctx<'_>, state: &Value, tasks_by_id: &Value, envelopes: &Value, children: &[Value]) -> Js<(Value, Value)> {
    let current_latest = rd(state, "latestTaskIdByChildSessionId")?;
    let current_manual = rd(state, "manualRecoveryTaskIdByChildSessionId")?;
    if children.is_empty() {
        return Ok((current_latest, current_manual));
    }
    let mut latest: Entries<Value> = Entries::default();
    let mut recovery: Entries<Value> = Entries::default();
    for task in values_of(tasks_by_id)? {
        let child = rd(&task, "childSessionId")?;
        if !truthy(&child) || !contains(children, &child) {
            continue;
        }
        if is_later_child(ctx, &task, latest.get(&child))? {
            latest.set(child.clone(), task.clone());
        }
        let envelope = at(envelopes, &rd(&task, "taskId")?)?;
        if is_manual_recovery(&task, &envelope)? && is_later_child(ctx, &task, recovery.get(&child))? {
            recovery.set(child, task.clone());
        }
    }
    Ok((
        reconcile_child_index(&current_latest, &latest, children)?,
        reconcile_child_index(&current_manual, &recovery, children)?,
    ))
}

// ---------------------------------------------------------------- the unit and its stores

fn which_of(value: &Value) -> usize {
    match value {
        Value::Number(number) => *number as usize,
        _ => 0,
    }
}

fn closure<T>(ctx: &mut Ctx<'_>, h: &H, which: usize, run: impl FnOnce(&mut Closure) -> T) -> Js<T> {
    with_unit(ctx, h, |unit, _| Ok(run(&mut unit.family.closures[which])))
}

fn next_token(ctx: &mut Ctx<'_>, h: &H) -> Js<u64> {
    with_unit(ctx, h, |unit, _| {
        unit.family.tokens += 1;
        Ok(unit.family.tokens)
    })
}

/// `get()` of a store (0: the module's).
fn get_state(ctx: &mut Ctx<'_>, h: &H, which: usize) -> Js {
    if which == 0 {
        return detached_state(ctx, h);
    }
    with_unit(ctx, h, |unit, _| Ok(unit.family.made[which - 1].state.clone()))
}

/// `Object.assign({}, state, nextState)`.
fn assign(state: &Value, next: &Value) -> Js {
    for source in [state, next] {
        if let Value::Object(object) = source
            && object.borrow().props.has(&s("__proto__"))
        {
            return Err(error("TypeError", "client-engine: Object.assign of a __proto__ member is not reproduced"));
        }
    }
    let mut props = Props::default();
    spread_into(&mut props, state);
    spread_into(&mut props, next);
    Ok(Value::Object(Obj::new(Kind::Object(Proto::Object), props)))
}

/// zustand's `setState(nextState, replace)` on a store (the listeners called with no borrow of the unit held).
fn set_state(ctx: &mut Ctx<'_>, h: &H, which: usize, next: Value, replace: &Value) -> Js<()> {
    if which == 0 {
        return set_detached(ctx, h, next, replace);
    }
    let committed = with_unit(ctx, h, |unit, _| {
        let made = &mut unit.family.made[which - 1];
        if object_is(&next, &made.state) {
            return Ok(None);
        }
        let previous = made.state.clone();
        let whole = if replace.is_nullish() {
            !matches!(&next, Value::Object(object) if !object.is_function())
        } else {
            truthy(replace)
        };
        made.state = if whole { next } else { assign(&previous, &next)? };
        Ok(Some((previous, made.listeners.clone())))
    })?;
    let Some((previous, listeners)) = committed else {
        return Ok(());
    };
    for listener in listeners {
        let state = get_state(ctx, h, which)?;
        ctx.call(&listener, &[state, previous.clone()], "listener")?;
    }
    Ok(())
}

/// `set((state) => ...)` with the module's own updater (which may make port calls).
fn update(ctx: &mut Ctx<'_>, h: &H, which: usize, updater: impl FnOnce(&mut Ctx<'_>, &Value) -> Js) -> Js<()> {
    let state = get_state(ctx, h, which)?;
    let next = updater(ctx, &state)?;
    set_state(ctx, h, which, next, &Value::Undefined)
}

/// The members `initialState()` gives, fresh.
fn initial_members() -> Vec<(&'static str, Value)> {
    vec![
        ("tasksById", record(&[])),
        ("taskIdsByRootId", record(&[])),
        ("resultEnvelopesByTaskId", record(&[])),
        ("latestTaskIdByChildSessionId", record(&[])),
        ("manualRecoveryTaskIdByChildSessionId", record(&[])),
        ("available", Value::Null),
        ("bridgeReady", Value::Bool(false)),
        ("recoveryWarning", Value::Null),
        ("isLoadingSnapshot", Value::Bool(false)),
        ("snapshotStateByScope", record(&[])),
        ("snapshotError", Value::Null),
        ("pendingActionByTaskId", record(&[])),
        ("actionErrorByTaskId", record(&[])),
        ("waitingForEventsByTaskId", record(&[])),
    ]
}

fn initial_state() -> Value {
    let members: Vec<(&str, Value)> = initial_members();
    record(&members)
}

/// `createManagedOrchestrationStore(options = {})`.
fn create(ctx: &mut Ctx<'_>, h: &H, args: &[Value]) -> Js {
    let options = match arg(args, 0) {
        Value::Undefined => record(&[]),
        given => given,
    };
    let api = ctx.member(&options, "api", "options.api")?;
    let create_key = ctx.member(&options, "createIdempotencyKey", "options.createIdempotencyKey")?;
    with_unit(ctx, h, |unit, _| {
        let which = unit.family.made.len() + 1;
        let tag = number(which as f64);
        let hook = unit.core.hand_out("useBoundStore", vec![tag.clone()]);
        if let Value::Object(object) = &hook {
            for name in STORE_API {
                let made = unit.core.hand_out(name, vec![tag.clone()]);
                crate::js::set(object, s(name), made);
            }
        }
        let mut members = initial_members();
        for name in ACTIONS {
            members.push((name, unit.core.hand_out(name, vec![tag.clone()])));
        }
        let state = record(&members);
        unit.family.closures.push(Closure {
            api: (!api.is_nullish()).then_some(api),
            create_key: (!create_key.is_nullish()).then_some(create_key),
            ..Closure::default()
        });
        unit.family.made.push(Made {
            state: state.clone(),
            initial: state,
            listeners: Vec::new(),
        });
        Ok(hook)
    })
}

/// A call of a made store's API.
fn made_api(ctx: &mut Ctx<'_>, h: &H, which: usize, name: &str, args: &[Value]) -> Js {
    match name {
        "getState" => get_state(ctx, h, which),
        "getInitialState" => with_unit(ctx, h, |unit, _| Ok(unit.family.made[which - 1].initial.clone())),
        "subscribe" => {
            let listener = arg(args, 0);
            with_unit(ctx, h, |unit, _| {
                let made = &mut unit.family.made[which - 1];
                if !made.listeners.iter().any(|known| crate::js::same_value_zero(known, &listener)) {
                    made.listeners.push(listener.clone());
                }
                Ok(unit.core.hand_out_anonymous("unsubscribe", vec![number(which as f64), listener]))
            })
        }
        _ => {
            let partial = arg(args, 0);
            let next = if matches!(&partial, Value::Object(object) if object.is_function()) {
                let state = get_state(ctx, h, which)?;
                ctx.call(&partial, &[state], "partial")?
            } else {
                partial
            };
            set_state(ctx, h, which, next, &arg(args, 1))?;
            Ok(Value::Undefined)
        }
    }
}

/// Calls a function: one the module made runs as ported, any other as the context calls it.
fn call_function(ctx: &mut Ctx<'_>, h: &H, callee: &Value, args: &[Value], expression: &str) -> Js {
    if let Value::Object(function) = callee {
        let callable = with_unit(ctx, h, |unit, _| Ok(unit.core.callable(function)))?;
        if let Some(callable) = callable {
            return dispatch(h, ctx, &callable, args);
        }
    }
    ctx.call(callee, args, expression)
}

/// `get().<key>(...args)`.
fn call_state(ctx: &mut Ctx<'_>, h: &H, which: usize, key: &str, args: &[Value]) -> Js {
    let state = get_state(ctx, h, which)?;
    let callee = rd(&state, key)?;
    call_function(ctx, h, &callee, args, &format!("get().{key}"))
}

// ---------------------------------------------------------------- ports

/// A codec port's call with the module's `LENIENT` options.
fn decode(ctx: &mut Ctx<'_>, h: &H, port: &str, value: Value) -> Js {
    let lenient = with_unit(ctx, h, |unit, _| Ok(unit.family.lenient.clone()))?;
    let function = ctx.port_function(port)?;
    ctx.call(&function, &[value, lenient], port)
}

/// `envelopeMatchesTask(task, envelope)`: `findManagedResultPayloadMismatch({ ...task }, { ...envelope }) === null`.
fn envelope_matches(ctx: &mut Ctx<'_>, task: &Value, envelope: &Value) -> Js<bool> {
    let function = ctx.port_function("findManagedResultPayloadMismatch")?;
    let found = ctx.call(
        &function,
        &[Value::Object(spread(task)), Value::Object(spread(envelope))],
        "findManagedResultPayloadMismatch",
    )?;
    Ok(matches!(found, Value::Null))
}

/// The store's `api`.
fn api_of(ctx: &mut Ctx<'_>, h: &H, which: usize) -> Js {
    match closure(ctx, h, which, |closure| closure.api.clone())? {
        Some(api) => Ok(api),
        None => ctx.port_object("managedOrchestrationApi"),
    }
}

/// `api.<key>(...args)`: the member read, then its call (a member that is no function is refused: the engine's
/// TypeError text would reach the state).
fn call_api(ctx: &mut Ctx<'_>, h: &H, which: usize, key: &str, args: &[Value]) -> Js {
    let api = api_of(ctx, h, which)?;
    let expression = format!("api.{key}");
    let function = ctx.member(&api, key, &expression)?;
    if !matches!(&function, Value::Object(object) if object.is_function()) {
        return Err(ctx.refuse(format!("{expression} that is no function")));
    }
    ctx.call(&function, args, &expression)
}

/// `createIdempotencyKey()`.
fn idempotency_key(ctx: &mut Ctx<'_>, h: &H, which: usize) -> Js {
    match closure(ctx, h, which, |closure| closure.create_key.clone())? {
        Some(maker) => call_function(ctx, h, &maker, &[], "createIdempotencyKey"),
        None => {
            let random = ctx.draw("crypto.randomUUID")?;
            let mut out: Vec<u16> = "devryan-ui-".encode_utf16().collect();
            out.extend_from_slice(&to_string(&random)?);
            Ok(Value::String(out.into()))
        }
    }
}

/// `parseProjection(projection)`: the task and its envelope (`Null` for none), or the TypeError it throws.
fn parse_projection(ctx: &mut Ctx<'_>, h: &H, projection: &Value) -> Js<(Value, Value)> {
    let record = if is_record(projection) { projection.clone() } else { Value::Null };
    let task = decode(ctx, h, "decodeTaskEventRecord", opt(&record, "task")?)?;
    if !truthy(&task) {
        return Err(error("TypeError", "Managed orchestration response did not include a valid task"));
    }
    let given = opt(&record, "resultEnvelope")?;
    let envelope = if matches!(given, Value::Undefined) {
        Value::Null
    } else {
        decode(ctx, h, "decodeResultEnvelopePayload", given.clone())?
    };
    if !matches!(given, Value::Undefined) && (!truthy(&envelope) || !envelope_matches(ctx, &task, &envelope)?) {
        return Err(error("TypeError", "Managed orchestration response included an invalid result envelope"));
    }
    Ok((task, envelope))
}

// ---------------------------------------------------------------- the store's writes

/// `upsertMany(projections)`.
fn upsert_many(ctx: &mut Ctx<'_>, h: &H, which: usize, projections: Vec<(Value, Value)>) -> Js<()> {
    update(ctx, h, which, move |ctx, state| {
        let tasks_before = rd(state, "tasksById")?;
        let envelopes_before = rd(state, "resultEnvelopesByTaskId")?;
        let mut tasks: Option<Obj> = None;
        let mut envelopes: Option<Obj> = None;
        let mut roots: Vec<Value> = Vec::new();
        let mut children: Vec<Value> = Vec::new();
        for (task, envelope) in projections {
            let id = rd(&task, "taskId")?;
            let tasks_now = tasks.clone().map_or_else(|| tasks_before.clone(), Value::Object);
            let current = at(&tasks_now, &id)?;
            let next = merge_task(ctx, &current, &task)?;
            if !strict_equals(&next, &current) {
                let target = tasks.get_or_insert_with(|| copy(&tasks_before));
                write(target, &id, next.clone())?;
                if !truthy(&current) {
                    add(&mut roots, rd(&next, "rootSessionId")?);
                }
            }
            let envelopes_now = envelopes.clone().map_or_else(|| envelopes_before.clone(), Value::Object);
            let current_envelope = at(&envelopes_now, &id)?;
            let next_envelope = if truthy(&envelope) && (plant::on("mo-upsert-match-skipped") || envelope_matches(ctx, &task, &envelope)?) {
                merge_envelope(&current_envelope, &envelope)?
            } else {
                current_envelope.clone()
            };
            if truthy(&next_envelope) && !strict_equals(&next_envelope, &current_envelope) {
                let target = envelopes.get_or_insert_with(|| copy(&envelopes_before));
                write(target, &id, next_envelope.clone())?;
            }
            if child_membership_changed(&current, &next, &current_envelope, &next_envelope)? {
                let known = opt(&current, "childSessionId")?;
                if truthy(&known) {
                    add(&mut children, known);
                }
                let child = rd(&next, "childSessionId")?;
                if truthy(&child) {
                    add(&mut children, child);
                }
            }
        }
        if tasks.is_none() && envelopes.is_none() {
            return Ok(state.clone());
        }
        let tasks = tasks.map_or(tasks_before, Value::Object);
        let envelopes = envelopes.map_or(envelopes_before, Value::Object);
        let root_ids = if roots.is_empty() {
            rd(state, "taskIdsByRootId")?
        } else {
            with_root_ids(ctx, &rd(state, "taskIdsByRootId")?, &tasks, &roots)?
        };
        let (latest, manual) = with_child_indexes(ctx, state, &tasks, &envelopes, &children)?;
        Ok(with(
            state,
            vec![
                ("tasksById", tasks),
                ("taskIdsByRootId", root_ids),
                ("resultEnvelopesByTaskId", envelopes),
                ("latestTaskIdByChildSessionId", latest),
                ("manualRecoveryTaskIdByChildSessionId", manual),
            ],
        ))
    })
}

/// `setActionState`'s `error` argument (every call of the module passes one).
enum ErrorArg {
    Given(Value),
}

/// `setActionState(taskId, pending, error)`.
fn set_action_state(ctx: &mut Ctx<'_>, h: &H, which: usize, task_id: &Value, pending: Value, error: ErrorArg) -> Js<()> {
    let task_id = task_id.clone();
    update(ctx, h, which, move |_, state| {
        let pending_by_id = copy(&rd(state, "pendingActionByTaskId")?);
        let errors = copy(&rd(state, "actionErrorByTaskId")?);
        if truthy(&pending) {
            write(&pending_by_id, &task_id, pending)?;
        } else {
            remove(&pending_by_id, &task_id)?;
        }
        match error {
            ErrorArg::Given(Value::String(message)) if !message.is_empty() => write(&errors, &task_id, Value::String(message))?,
            ErrorArg::Given(Value::Null) if !plant::on("mo-action-error-kept") => remove(&errors, &task_id)?,
            _ => {}
        }
        Ok(with(
            state,
            vec![
                ("pendingActionByTaskId", Value::Object(pending_by_id)),
                ("actionErrorByTaskId", Value::Object(errors)),
            ],
        ))
    })
}

/// `setWaitingForEvents(taskId, waiting)`.
fn set_waiting(ctx: &mut Ctx<'_>, h: &H, which: usize, task_id: &Value, waiting: bool) -> Js<()> {
    if !waiting && plant::on("mo-waiting-not-cleared") {
        return Ok(());
    }
    let task_id = task_id.clone();
    update(ctx, h, which, move |_, state| {
        let current = rd(state, "waitingForEventsByTaskId")?;
        if truthy(&at(&current, &task_id)?) == waiting {
            return Ok(state.clone());
        }
        let next = copy(&current);
        if waiting {
            write(&next, &task_id, Value::Bool(true))?;
        } else {
            remove(&next, &task_id)?;
        }
        Ok(record(&[("waitingForEventsByTaskId", Value::Object(next))]))
    })
}

/// `markTaskRemoved(taskId)`.
fn mark_task_removed(ctx: &mut Ctx<'_>, h: &H, which: usize, task_id: &Value) -> Js<()> {
    let intent = closure(ctx, h, which, |closure| closure.intents.get(task_id).cloned())?;
    if let Some(signal) = intent {
        signal::abort(ctx, &signal, Value::Undefined)?;
    }
    closure(ctx, h, which, |closure| {
        closure.intents.delete(task_id);
        closure.keys.delete(task_id);
        if let Some(action) = closure.actions.get_mut(task_id)
            && !plant::on("mo-removed-action-kept")
        {
            action.removed = true;
        }
    })
}

/// `removeCompactedTask(properties)`.
fn remove_compacted(ctx: &mut Ctx<'_>, h: &H, which: usize, properties: &Value) -> Js<()> {
    let string_of = |key: &str| -> Js<Str> {
        Ok(match rd(properties, key)? {
            Value::String(units) => units,
            _ => s(""),
        })
    };
    let (task_id, root, directory) = (string_of("taskId")?, string_of("rootSessionId")?, string_of("directory")?);
    let sequence = rd(properties, "sequence")?;
    let prefix: Vec<u16> = "dvr_task_".encode_utf16().collect();
    let valid = rd(properties, "owner")?.is_str("devryan")
        && (task_id.starts_with(&prefix) || plant::on("mo-removed-any-prefix"))
        && !root.is_empty()
        && !directory.is_empty()
        && is_safe_integer(&sequence)
        && to_number(&sequence) >= 1.0;
    if !valid {
        return Ok(());
    }
    let (task_id, root, directory) = (Value::String(task_id), Value::String(root), Value::String(directory));
    let removed = Removed {
        root: root.clone(),
        directory: directory.clone(),
        sequence: to_number(&sequence),
    };
    closure(ctx, h, which, |closure| {
        for (_, load) in &closure.loads.0 {
            load.removed.borrow_mut().set(task_id.clone(), removed.clone());
        }
    })?;
    let done = Rc::new(Cell::new(false));
    let marked = done.clone();
    let id = task_id.clone();
    update(ctx, h, which, move |ctx, state| {
        let task = at(&rd(state, "tasksById")?, &id)?;
        let unchanged = !truthy(&task)
            || !strict_equals(&rd(&task, "rootSessionId")?, &root)
            || !strict_equals(&rd(&task, "directory")?, &directory)
            || (!strict_equals(&rd(&task, "sequence")?, &sequence) && !plant::on("mo-removed-sequence-unchecked"));
        if unchanged {
            return Ok(state.clone());
        }
        let tasks = copy(&rd(state, "tasksById")?);
        let envelopes = copy(&rd(state, "resultEnvelopesByTaskId")?);
        let pending = copy(&rd(state, "pendingActionByTaskId")?);
        let waiting = copy(&rd(state, "waitingForEventsByTaskId")?);
        remove(&waiting, &id)?;
        let errors = copy(&rd(state, "actionErrorByTaskId")?);
        for target in [&tasks, &envelopes, &pending, &errors] {
            remove(target, &id)?;
        }
        marked.set(true);
        let child = rd(&task, "childSessionId")?;
        let children = if truthy(&child) { vec![child] } else { Vec::new() };
        let (tasks, envelopes) = (Value::Object(tasks), Value::Object(envelopes));
        let root_ids = with_root_ids(ctx, &rd(state, "taskIdsByRootId")?, &tasks, std::slice::from_ref(&root))?;
        let (latest, manual) = with_child_indexes(ctx, state, &tasks, &envelopes, &children)?;
        Ok(with(
            state,
            vec![
                ("tasksById", tasks),
                ("taskIdsByRootId", root_ids),
                ("resultEnvelopesByTaskId", envelopes),
                ("latestTaskIdByChildSessionId", latest),
                ("manualRecoveryTaskIdByChildSessionId", manual),
                ("pendingActionByTaskId", Value::Object(pending)),
                ("waitingForEventsByTaskId", Value::Object(waiting)),
                ("actionErrorByTaskId", Value::Object(errors)),
            ],
        ))
    })?;
    if done.get() {
        mark_task_removed(ctx, h, which, &task_id)?;
    }
    Ok(())
}

// ---------------------------------------------------------------- actions

/// `ingestEvent(event)`.
fn ingest_event(ctx: &mut Ctx<'_>, h: &H, which: usize, event: &Value) -> Js<()> {
    if !is_record(event) {
        return Ok(());
    }
    let Value::String(given) = rd(event, "type")? else {
        return Ok(());
    };
    let kind = canonical_event_type(&given);
    let is = |name: &str| name.encode_utf16().eq(kind.iter().copied());
    let properties = rd(event, "properties")?;
    let properties = if is_record(&properties) { properties } else { Value::Null };
    if is("devryan:managed-orchestration-warning") {
        let message = match opt(&properties, "message")? {
            Value::String(units) if plant::on("mo-warning-untrimmed") => units,
            Value::String(units) => string::trim(&units).into(),
            _ => s(""),
        };
        let bounded = Value::String(truncate(ctx, &message, MAX_FAILURE_BYTES)?);
        if truthy(&bounded) {
            update(ctx, h, which, move |_, state| {
                if strict_equals(&rd(state, "recoveryWarning")?, &bounded) && !plant::on("mo-warning-repeat-replaced") {
                    return Ok(state.clone());
                }
                Ok(with(state, vec![("recoveryWarning", bounded)]))
            })?;
        }
        return Ok(());
    }
    if is("devryan:managed-task-removed") {
        if truthy(&properties) {
            remove_compacted(ctx, h, which, &properties)?;
        }
        return Ok(());
    }
    if !is("devryan:managed-task") {
        return Ok(());
    }
    if !opt(&properties, "owner")?.is_str("devryan") && !plant::on("mo-owner-unchecked") {
        return Ok(());
    }
    let task = decode(ctx, h, "decodeTaskEventRecord", rd(&properties, "task")?)?;
    if !truthy(&task) || (!strict_equals(&rd(&properties, "directory")?, &rd(&task, "directory")?) && !plant::on("mo-directory-unchecked")) {
        return Ok(());
    }
    let given = rd(&properties, "resultEnvelope")?;
    let envelope = if matches!(given, Value::Undefined) {
        Value::Null
    } else {
        decode(ctx, h, "decodeResultEnvelopePayload", given.clone())?
    };
    if !matches!(given, Value::Undefined) && (!truthy(&envelope) || !envelope_matches(ctx, &task, &envelope)?) {
        return Ok(());
    }
    upsert_many(ctx, h, which, vec![(task, envelope)])
}

/// `Promise.resolve().then(async () => { ... })`: the promise `then` gives, whose job runs `body` as one task.
fn launch(ctx: &mut Ctx<'_>, body: impl FnOnce(&mut Ctx<'_>, &Obj) -> Js<Flow> + 'static) -> Js {
    let started = promise::promise_resolve(ctx, Value::Undefined)?;
    let derived = promise::then(
        ctx.jobs(),
        &started,
        Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| {
            let task = promise::async_call(ctx, body)?;
            Ok(Value::Object(task))
        })),
        None,
    );
    Ok(Value::Object(derived))
}

/// `Promise.resolve()`.
fn resolved(ctx: &mut Ctx<'_>) -> Js {
    Ok(Value::Object(promise::promise_resolve(ctx, Value::Undefined)?))
}

/// One snapshot load's scope: what its task closes over.
#[derive(Clone)]
struct LoadScope {
    h: H,
    which: usize,
    root: Value,
    trimmed: Option<Str>,
    scope: Value,
    token: u64,
    removed: RemovedTasks,
    generation: u64,
    baseline: Vec<(Str, Value)>,
}

/// `loadSnapshot({ rootSessionId } = {})`.
fn load_snapshot(ctx: &mut Ctx<'_>, h: &H, which: usize, args: &[Value]) -> Js {
    let options = arg(args, 0);
    let root = match &options {
        Value::Undefined => Value::Undefined,
        Value::Null => return Err(ctx.refuse("loadSnapshot(null), whose destructuring TypeError text is the engine's".into())),
        given => ctx.member(given, "rootSessionId", "rootSessionId")?,
    };
    let trimmed: Option<Str> = match &root {
        Value::Undefined | Value::Null => None,
        Value::String(units) => Some(string::trim(units).into()),
        _ => return Err(ctx.refuse("rootSessionId.trim of a value that is no string".into())),
    };
    let scope = match (&trimmed, &root) {
        (Some(units), Value::String(raw)) if !units.is_empty() => Value::String(if plant::on("mo-scope-untrimmed") { raw.clone() } else { units.clone() }),
        _ => text("*"),
    };
    let existing = closure(ctx, h, which, |closure| closure.loads.get(&scope).map(|load| load.promise.clone()))?;
    if let Some(promise) = existing
        && !plant::on("mo-snapshot-unshared")
    {
        return Ok(promise);
    }
    let token = next_token(ctx, h)?;
    let removed: RemovedTasks = Rc::default();
    let generation = closure(ctx, h, which, |closure| closure.generation)?;
    let state = get_state(ctx, h, which)?;
    let baseline = match rd(&state, "tasksById")? {
        Value::Object(object) => own_entries(&object),
        other => return Err(not_an_object(&other, "Object.entries")),
    };
    let key = scope.clone();
    update(ctx, h, which, move |_, state| {
        let scopes = rd(state, "snapshotStateByScope")?;
        let scopes = if at(&scopes, &key)?.is_str("confirmed") {
            scopes
        } else {
            let next = copy(&scopes);
            write(&next, &key, text("loading"))?;
            Value::Object(next)
        };
        Ok(with(
            state,
            vec![
                ("isLoadingSnapshot", Value::Bool(true)),
                ("snapshotError", Value::Null),
                ("snapshotStateByScope", scopes),
            ],
        ))
    })?;
    let load = LoadScope {
        h: h.clone(),
        which,
        root,
        trimmed,
        scope: scope.clone(),
        token,
        removed: removed.clone(),
        generation,
        baseline,
    };
    let promise = launch(ctx, move |ctx, task| {
        let completion = snapshot_request(ctx, task, load.clone());
        snapshot_complete(ctx, &load, completion)
    })?;
    closure(ctx, h, which, |closure| {
        closure.loads.set(
            scope,
            Load {
                promise: promise.clone(),
                token,
                removed,
            },
        );
    })?;
    Ok(promise)
}

/// The load's `try` up to its `await`.
fn snapshot_request(ctx: &mut Ctx<'_>, task: &Obj, load: LoadScope) -> Js<Flow> {
    let query = match &load.trimmed {
        Some(units) if !units.is_empty() => record(&[("rootSessionId", Value::String(units.clone()))]),
        _ => record(&[]),
    };
    let answer = call_api(ctx, &load.h, load.which, "getSnapshot", &[query])?;
    let resumed = task.clone();
    promise::await_value(ctx, task, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let completion = match outcome {
            Ok(value) => snapshot_apply(ctx, &load, value),
            Err(reason) => Err(reason),
        };
        let _ = &resumed;
        snapshot_complete(ctx, &load, completion)
    })
}

/// `wasRemovedDuringLoad(task)`.
fn removed_during_load(load: &LoadScope, task: &Value) -> Js<bool> {
    if plant::on("mo-snapshot-removed-during-load-kept") {
        return Ok(false);
    }
    let found = load.removed.borrow().get(&rd(task, "taskId")?).cloned();
    let Some(removed) = found else { return Ok(false) };
    Ok(strict_equals(&removed.root, &rd(task, "rootSessionId")?)
        && strict_equals(&removed.directory, &rd(task, "directory")?)
        && strict_equals(&number(removed.sequence), &rd(task, "sequence")?))
}

/// The load's `try` after its `await`.
fn snapshot_apply(ctx: &mut Ctx<'_>, load: &LoadScope, value: Value) -> Js<Flow> {
    let (h, which) = (&load.h, load.which);
    let snapshot = decode(ctx, h, "decodeSnapshotPayload", value)?;
    let generation = closure(ctx, h, which, |closure| closure.generation)?;
    if generation != load.generation && !plant::on("mo-snapshot-stale-applied") {
        return Ok(Flow::Return(Value::Undefined));
    }
    let tasks = list(ctx, &rd(&snapshot, "tasks")?, "snapshot.tasks")?;
    let mut incoming: Vec<Value> = Vec::new();
    for task in &tasks {
        if !removed_during_load(load, task)? {
            add(&mut incoming, rd(task, "taskId")?);
        }
    }
    let mut valid: Entries<Value> = Entries::default();
    for envelope in list(ctx, &rd(&snapshot, "resultEnvelopes")?, "snapshot.resultEnvelopes")? {
        valid.set(rd(&envelope, "taskId")?, envelope);
    }
    let removed_ids: Rc<RefCell<Vec<Value>>> = Rc::default();
    let removed_out = removed_ids.clone();
    let scope = load.clone();
    update(ctx, h, which, move |ctx, state| {
        let tasks_before = rd(state, "tasksById")?;
        let envelopes_before = rd(state, "resultEnvelopesByTaskId")?;
        let mut tasks_by_id: Option<Obj> = None;
        let mut envelopes: Option<Obj> = None;
        let mut roots: Vec<Value> = Vec::new();
        let mut children: Vec<Value> = Vec::new();
        for task in &tasks {
            if removed_during_load(&scope, task)? {
                continue;
            }
            let id = rd(task, "taskId")?;
            let tasks_now = tasks_by_id.clone().map_or_else(|| tasks_before.clone(), Value::Object);
            let current = at(&tasks_now, &id)?;
            if truthy(&current) && immutable_changed(&current, task)? {
                return Err(error("TypeError", "Managed orchestration returned an invalid snapshot"));
            }
            let next = merge_task(ctx, &current, task)?;
            if !strict_equals(&next, &current) {
                let target = tasks_by_id.get_or_insert_with(|| copy(&tasks_before));
                write(target, &id, next.clone())?;
                if !truthy(&current) {
                    add(&mut roots, rd(&next, "rootSessionId")?);
                }
            }
            let envelope = valid.get(&id).cloned();
            let envelopes_now = envelopes.clone().map_or_else(|| envelopes_before.clone(), Value::Object);
            let current_envelope = at(&envelopes_now, &id)?;
            let next_envelope = match &envelope {
                Some(envelope) if truthy(envelope) => merge_envelope(&current_envelope, envelope)?,
                _ => current_envelope.clone(),
            };
            if truthy(&next_envelope) && !strict_equals(&next_envelope, &current_envelope) {
                let target = envelopes.get_or_insert_with(|| copy(&envelopes_before));
                write(target, &id, next_envelope.clone())?;
            }
            if child_membership_changed(&current, &next, &current_envelope, &next_envelope)? {
                let known = opt(&current, "childSessionId")?;
                if truthy(&known) {
                    add(&mut children, known);
                }
                let child = rd(&next, "childSessionId")?;
                if truthy(&child) {
                    add(&mut children, child);
                }
            }
        }
        for (key, baseline_task) in &scope.baseline {
            let task_id = Value::String(key.clone());
            if contains(&incoming, &task_id) {
                continue;
            }
            if truthy(&scope.root) && !strict_equals(&rd(baseline_task, "rootSessionId")?, &scope.root) && !plant::on("mo-snapshot-removal-unscoped") {
                continue;
            }
            let tasks_now = tasks_by_id.clone().map_or_else(|| tasks_before.clone(), Value::Object);
            if !strict_equals(&at(&tasks_now, &task_id)?, baseline_task) {
                continue;
            }
            let target = tasks_by_id.get_or_insert_with(|| copy(&tasks_before));
            remove(target, &task_id)?;
            add(&mut roots, rd(baseline_task, "rootSessionId")?);
            let child = rd(baseline_task, "childSessionId")?;
            if truthy(&child) {
                add(&mut children, child);
            }
            add(&mut removed_out.borrow_mut(), task_id.clone());
            let envelopes_now = envelopes.clone().map_or_else(|| envelopes_before.clone(), Value::Object);
            if truthy(&at(&envelopes_now, &task_id)?) {
                let target = envelopes.get_or_insert_with(|| copy(&envelopes_before));
                remove(target, &task_id)?;
            }
        }
        let waiting_before = rd(state, "waitingForEventsByTaskId")?;
        let pending_before = rd(state, "pendingActionByTaskId")?;
        let errors_before = rd(state, "actionErrorByTaskId")?;
        let (mut pending, mut errors, mut waiting): (Option<Obj>, Option<Obj>, Option<Obj>) = (None, None, None);
        for task_id in removed_out.borrow().iter() {
            if truthy(&at(&waiting_before, task_id)?) {
                remove(waiting.get_or_insert_with(|| copy(&waiting_before)), task_id)?;
            }
            if has_own(&pending_before, task_id)? {
                remove(pending.get_or_insert_with(|| copy(&pending_before)), task_id)?;
            }
            if has_own(&errors_before, task_id)? {
                remove(errors.get_or_insert_with(|| copy(&errors_before)), task_id)?;
            }
        }
        let tasks_value = tasks_by_id.map_or(tasks_before, Value::Object);
        let envelopes_value = envelopes.map_or(envelopes_before, Value::Object);
        let root_ids = if roots.is_empty() {
            rd(state, "taskIdsByRootId")?
        } else {
            with_root_ids(ctx, &rd(state, "taskIdsByRootId")?, &tasks_value, &roots)?
        };
        let (latest, manual) = with_child_indexes(ctx, state, &tasks_value, &envelopes_value, &children)?;
        let scopes = rd(state, "snapshotStateByScope")?;
        let scopes = if at(&scopes, &scope.scope)?.is_str("confirmed") {
            scopes
        } else {
            let available = rd(&snapshot, "available")?;
            let ready = or(rd(&snapshot, "dispatchReady")?, rd(&snapshot, "bridgeReady")?);
            let warning = rd(&snapshot, "recoveryWarning")?;
            let confirmed = truthy(&available) && truthy(&ready) && (!truthy(&warning) || plant::on("mo-snapshot-confirmed-ignores-warning"));
            let next = copy(&scopes);
            write(&next, &scope.scope, text(if confirmed { "confirmed" } else { "unavailable" }))?;
            Value::Object(next)
        };
        Ok(with(
            state,
            vec![
                ("tasksById", tasks_value),
                ("taskIdsByRootId", root_ids),
                ("resultEnvelopesByTaskId", envelopes_value),
                ("latestTaskIdByChildSessionId", latest),
                ("manualRecoveryTaskIdByChildSessionId", manual),
                ("pendingActionByTaskId", pending.map_or(pending_before, Value::Object)),
                ("actionErrorByTaskId", errors.map_or(errors_before, Value::Object)),
                ("waitingForEventsByTaskId", waiting.map_or(waiting_before, Value::Object)),
                ("snapshotStateByScope", scopes),
                ("available", Value::Bool(matches!(rd(&snapshot, "available")?, Value::Bool(true)))),
                ("bridgeReady", Value::Bool(matches!(rd(&snapshot, "bridgeReady")?, Value::Bool(true)))),
                ("recoveryWarning", rd(&snapshot, "recoveryWarning")?),
                ("snapshotError", Value::Null),
            ],
        ))
    })?;
    let removed: Vec<Value> = removed_ids.borrow().clone();
    for task_id in removed {
        mark_task_removed(ctx, h, which, &task_id)?;
    }
    Ok(Flow::Return(Value::Undefined))
}

/// The load's `catch` and `finally`, once its body returned or threw (a suspension passes through).
fn snapshot_complete(ctx: &mut Ctx<'_>, load: &LoadScope, completion: Js<Flow>) -> Js<Flow> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    if let Ok(Flow::Suspended) = completion {
        return completion;
    }
    let (h, which) = (&load.h, load.which);
    let completion = match completion {
        Err(thrown) => (|| {
            let generation = closure(ctx, h, which, |closure| closure.generation)?;
            if generation == load.generation {
                let message = error_message(ctx, &thrown)?;
                let key = load.scope.clone();
                update(ctx, h, which, move |_, state| {
                    let scopes = rd(state, "snapshotStateByScope")?;
                    let scopes = if at(&scopes, &key)?.is_str("confirmed") {
                        scopes
                    } else {
                        let next = copy(&scopes);
                        write(&next, &key, text("unavailable"))?;
                        Value::Object(next)
                    };
                    Ok(with(state, vec![("snapshotError", message), ("snapshotStateByScope", scopes)]))
                })?;
            }
            Ok(Flow::Return(Value::Undefined))
        })(),
        done => done,
    };
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    let (generation, left) = closure(ctx, h, which, |closure| {
        if closure.loads.get(&load.scope).is_some_and(|known| known.token == load.token) {
            closure.loads.delete(&load.scope);
        }
        (closure.generation, closure.loads.0.len())
    })?;
    if generation == load.generation && left == 0 && !plant::on("mo-snapshot-loading-kept") {
        update(ctx, h, which, |_, state| Ok(with(state, vec![("isLoadingSnapshot", Value::Bool(false))])))?;
    }
    completion
}

/// One task action's scope.
#[derive(Clone)]
struct ActionScope {
    h: H,
    which: usize,
    task_id: Value,
    task: Value,
    generation: u64,
    token: u64,
}

impl ActionScope {
    /// `generation !== actionGeneration || actionState?.token !== actionToken || actionState.removed`.
    fn superseded(&self, ctx: &mut Ctx<'_>) -> Js<bool> {
        let (generation, action) = closure(ctx, &self.h, self.which, |closure| {
            (closure.generation, closure.actions.get(&self.task_id).cloned())
        })?;
        Ok(generation != self.generation || action.is_none_or(|action| action.token != self.token || action.removed))
    }

    /// The `catch (error)` of a task action: the error written while the action is still the task's.
    fn caught(&self, ctx: &mut Ctx<'_>, thrown: &Value) -> Js<Flow> {
        if !self.superseded(ctx)? {
            let message = error_message(ctx, thrown)?;
            set_action_state(ctx, &self.h, self.which, &self.task_id, Value::Null, ErrorArg::Given(message))?;
        }
        Ok(Flow::Return(Value::Undefined))
    }

    /// `if (actionPromises.get(taskId)?.token === actionToken) actionPromises.delete(taskId)`.
    fn release(&self, ctx: &mut Ctx<'_>) -> Js<()> {
        closure(ctx, &self.h, self.which, |closure| {
            if closure.actions.get(&self.task_id).is_some_and(|action| action.token == self.token) {
                closure.actions.delete(&self.task_id);
            }
        })
    }
}

/// What kind of task action a task runs.
#[derive(Clone)]
enum Request {
    Cancel {
        options: Value,
    },
    Acknowledge {
        action: Value,
        selection: Value,
        envelope: Value,
        key: Value,
        signal: Obj,
    },
    AutoResume {
        enabled: Value,
        envelope: Value,
    },
}

/// Starts a task action's task and records it in `actionPromises`.
fn start_action(ctx: &mut Ctx<'_>, scope: ActionScope, request: Request) -> Js {
    let (h, which, task_id, token) = (scope.h.clone(), scope.which, scope.task_id.clone(), scope.token);
    let promise = launch(ctx, move |ctx, task| {
        let completion = action_request(ctx, task, scope.clone(), request.clone());
        action_complete(ctx, &scope, &request, completion)
    })?;
    if !plant::on("mo-action-unrecorded") {
        closure(ctx, &h, which, |closure| {
            closure.actions.set(
                task_id,
                Action {
                    promise: promise.clone(),
                    token,
                    removed: false,
                },
            );
        })?;
    }
    Ok(promise)
}

/// A task action's `try` up to its `await`.
fn action_request(ctx: &mut Ctx<'_>, task: &Obj, scope: ActionScope, request: Request) -> Js<Flow> {
    let (h, which) = (&scope.h, scope.which);
    let root = rd(&scope.task, "rootSessionId")?;
    let directory = rd(&scope.task, "directory")?;
    let answer = match &request {
        Request::Cancel { options } => {
            if matches!(options, Value::Null) {
                return Err(ctx.refuse("cancelTask with null options, whose TypeError text is the engine's".into()));
            }
            let cascade = ctx.member(options, "cascade", "actionOptions.cascade")?;
            let mut members = vec![
                ("rootSessionId", root),
                ("directory", directory),
                (
                    "cascade",
                    Value::Bool(matches!(cascade, Value::Bool(true)) || plant::on("mo-cancel-cascade-always")),
                ),
            ];
            match ctx.member(options, "reason", "actionOptions.reason")? {
                Value::Undefined | Value::Null => {}
                Value::String(units) => {
                    let trimmed: Str = string::trim(&units).into();
                    if !trimmed.is_empty() {
                        members.push(("reason", Value::String(if plant::on("mo-cancel-reason-untrimmed") { units } else { trimmed })));
                    }
                }
                _ => return Err(ctx.refuse("actionOptions.reason.trim of a value that is no string".into())),
            }
            call_api(ctx, h, which, "cancelTask", &[scope.task_id.clone(), record(&members)])?
        }
        Request::Acknowledge {
            action,
            selection,
            envelope,
            key,
            signal,
        } => {
            let mut members = vec![
                ("rootSessionId", root),
                ("directory", directory),
                ("action", action.clone()),
                ("idempotencyKey", key.clone()),
            ];
            if truthy(selection) {
                members.push(("providerId", rd(selection, "providerId")?));
                members.push(("modelId", rd(selection, "modelId")?));
                members.push(("variant", or(rd(selection, "variant")?, Value::Null)));
            }
            let tag = number(which as f64);
            let (on_waiting, before_send) = with_unit(ctx, h, |unit, _| {
                let on_waiting = unit.core.hand_out("onWaiting", vec![tag.clone(), scope.task_id.clone()]);
                let before_send = unit.core.hand_out(
                    "beforeSend",
                    vec![
                        tag.clone(),
                        scope.task_id.clone(),
                        Value::Object(signal.clone()),
                        number(scope.generation as f64),
                        envelope.clone(),
                        scope.task.clone(),
                    ],
                );
                Ok((on_waiting, before_send))
            })?;
            let hooks = record(&[
                ("signal", Value::Object(signal.clone())),
                ("onWaiting", on_waiting),
                ("beforeSend", before_send),
            ]);
            call_api(ctx, h, which, "acknowledgeTask", &[scope.task_id.clone(), record(&members), hooks])?
        }
        Request::AutoResume { enabled, .. } => call_api(
            ctx,
            h,
            which,
            "setAutoResume",
            &[
                scope.task_id.clone(),
                record(&[("rootSessionId", root), ("directory", directory), ("enabled", enabled.clone())]),
            ],
        )?,
    };
    promise::await_value(ctx, task, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let completion = match outcome {
            Ok(value) => action_apply(ctx, &scope, &request, value),
            Err(reason) => Err(reason),
        };
        action_complete(ctx, &scope, &request, completion)
    })
}

/// A task action's `try` after its `await`.
fn action_apply(ctx: &mut Ctx<'_>, scope: &ActionScope, request: &Request, response: Value) -> Js<Flow> {
    if scope.superseded(ctx)? && !plant::on("mo-action-stale-applied") {
        return Ok(Flow::Return(Value::Undefined));
    }
    let (h, which, task) = (&scope.h, scope.which, &scope.task);
    match request {
        Request::Cancel { .. } => {
            let invalid = || error("TypeError", "Managed orchestration response did not include a valid task");
            if !is_record(&response) {
                return Err(invalid());
            }
            let projections = if has_own(&response, &text("tasks"))? {
                rd(&response, "tasks")?
            } else {
                Value::Object(Obj::array(vec![response.clone()]))
            };
            if !matches!(&projections, Value::Object(object) if object.is_array()) || !truthy(&rd(&projections, "length")?) {
                return Err(invalid());
            }
            let mut parsed = Vec::new();
            for projection in list(ctx, &projections, "responseProjections.map")? {
                parsed.push(parse_projection(ctx, h, &projection)?);
            }
            let mut ids = Vec::new();
            for (task, _) in &parsed {
                add(&mut ids, rd(task, "taskId")?);
            }
            let mut foreign = false;
            for (parsed_task, _) in &parsed {
                if !strict_equals(&rd(parsed_task, "rootSessionId")?, &rd(task, "rootSessionId")?) {
                    foreign = true;
                    break;
                }
            }
            if ids.len() != parsed.len() || !contains(&ids, &scope.task_id) || (foreign && !plant::on("mo-cancel-scope-unchecked")) {
                return Err(error("TypeError", "Managed orchestration response included an invalid task scope"));
            }
            upsert_many(ctx, h, which, parsed)?;
            set_action_state(ctx, h, which, &scope.task_id, Value::Null, ErrorArg::Given(Value::Null))?;
        }
        Request::Acknowledge { action, envelope, .. } => {
            let acknowledgement = if is_record(&response) { response } else { record(&[]) };
            let next = decode(ctx, h, "decodeResultEnvelopePayload", rd(&acknowledgement, "resultEnvelope")?)?;
            let mismatch = !truthy(&next)
                || !envelope_matches(ctx, task, &next)?
                || !strict_equals(&rd(&next, "envelopeId")?, &rd(envelope, "envelopeId")?)
                || less_than(&rd(&next, "sequence")?, &rd(envelope, "sequence")?)?
                || (!strict_equals(&rd(&next, "action")?, action) && !plant::on("mo-ack-action-unchecked"))
                || matches!(rd(&next, "acknowledgedAt")?, Value::Null);
            if mismatch {
                return Err(error("TypeError", "Managed orchestration response did not match the requested result action"));
            }
            let follow_up = rd(&acknowledgement, "followUpTask")?;
            let follow_up = if matches!(follow_up, Value::Null) {
                None
            } else {
                Some(parse_projection(ctx, h, &follow_up)?)
            };
            let follow_up_id = match &follow_up {
                Some((follow_task, _)) => or(rd(follow_task, "taskId")?, Value::Null),
                None => Value::Null,
            };
            let invalid = || error("TypeError", "Managed orchestration response included an invalid follow-up task");
            if !strict_equals(&follow_up_id, &rd(&next, "followUpTaskId")?) && !plant::on("mo-ack-follow-up-unchecked") {
                return Err(invalid());
            }
            if let Some((follow_task, _)) = &follow_up
                && (!strict_equals(&rd(follow_task, "rootSessionId")?, &rd(task, "rootSessionId")?)
                    || !strict_equals(&rd(follow_task, "priorTaskId")?, &rd(task, "taskId")?))
            {
                return Err(invalid());
            }
            let mut projections = vec![(task.clone(), next)];
            projections.extend(follow_up);
            upsert_many(ctx, h, which, projections)?;
            if !plant::on("mo-action-key-kept") {
                closure(ctx, h, which, |closure| closure.keys.delete(&scope.task_id))?;
            }
            set_action_state(ctx, h, which, &scope.task_id, Value::Null, ErrorArg::Given(Value::Null))?;
        }
        Request::AutoResume { envelope, .. } => {
            let given = if is_record(&response) {
                rd(&response, "resultEnvelope")?
            } else {
                Value::Undefined
            };
            let next = decode(ctx, h, "decodeResultEnvelopePayload", given)?;
            let mismatch = !truthy(&next)
                || !envelope_matches(ctx, task, &next)?
                || !strict_equals(&rd(&next, "envelopeId")?, &rd(envelope, "envelopeId")?)
                || (!strict_equals(&rd(&next, "sequence")?, &rd(envelope, "sequence")?) && !plant::on("mo-auto-resume-sequence-unchecked"))
                || !truthy(&rd(&next, "autoResume")?);
            if mismatch {
                return Err(error("TypeError", "Managed orchestration response did not match the auto-resume request"));
            }
            upsert_many(ctx, h, which, vec![(task.clone(), next)])?;
            set_action_state(ctx, h, which, &scope.task_id, Value::Null, ErrorArg::Given(Value::Null))?;
        }
    }
    Ok(Flow::Return(Value::Undefined))
}

/// A task action's `catch` and `finally`.
fn action_complete(ctx: &mut Ctx<'_>, scope: &ActionScope, request: &Request, completion: Js<Flow>) -> Js<Flow> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    if let Ok(Flow::Suspended) = completion {
        return completion;
    }
    let completion = match completion {
        Err(thrown) => scope.caught(ctx, &thrown),
        done => done,
    };
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    if let Request::Acknowledge { signal, .. } = request {
        // if (recoveryIntents.get(taskId) === intent || (!recoveryIntents.has(taskId) && actionPromises.get(taskId)?.token === actionToken))
        let release = closure(ctx, &scope.h, scope.which, |closure| match closure.intents.get(&scope.task_id) {
            Some(known) => known.same(signal),
            None => closure.actions.get(&scope.task_id).is_some_and(|action| action.token == scope.token),
        })?;
        if release {
            closure(ctx, &scope.h, scope.which, |closure| closure.intents.delete(&scope.task_id))?;
            set_waiting(ctx, &scope.h, scope.which, &scope.task_id, false)?;
        }
    }
    scope.release(ctx)?;
    completion
}

/// `cancelTask(taskId, actionOptions = {})`.
fn cancel_task(ctx: &mut Ctx<'_>, h: &H, which: usize, args: &[Value]) -> Js {
    let task_id = arg(args, 0);
    let options = match arg(args, 1) {
        Value::Undefined => record(&[]),
        given => given,
    };
    if closure(ctx, h, which, |closure| closure.intents.has(&task_id))? && !plant::on("mo-cancel-intent-sent") {
        call_state(ctx, h, which, "cancelRecoveryIntent", std::slice::from_ref(&task_id))?;
        return resolved(ctx);
    }
    if let Some(action) = closure(ctx, h, which, |closure| closure.actions.get(&task_id).cloned())? {
        return Ok(action.promise);
    }
    let task = at(&rd(&get_state(ctx, h, which)?, "tasksById")?, &task_id)?;
    if !truthy(&task) {
        set_action_state(ctx, h, which, &task_id, Value::Null, ErrorArg::Given(text("Managed task was not found")))?;
        return resolved(ctx);
    }
    let generation = closure(ctx, h, which, |closure| closure.generation)?;
    let token = next_token(ctx, h)?;
    set_action_state(ctx, h, which, &task_id, text("cancel"), ErrorArg::Given(Value::Null))?;
    let scope = ActionScope {
        h: h.clone(),
        which,
        task_id,
        task,
        generation,
        token,
    };
    start_action(ctx, scope, Request::Cancel { options })
}

/// `cancelRecoveryIntent(taskId)`.
fn cancel_recovery_intent(ctx: &mut Ctx<'_>, h: &H, which: usize, task_id: &Value) -> Js<()> {
    let Some(signal) = closure(ctx, h, which, |closure| closure.intents.get(task_id).cloned())? else {
        return Ok(());
    };
    if !plant::on("mo-intent-not-aborted") {
        signal::abort(ctx, &signal, Value::Undefined)?;
    }
    closure(ctx, h, which, |closure| {
        closure.intents.delete(task_id);
        closure.actions.delete(task_id);
    })?;
    set_action_state(ctx, h, which, task_id, Value::Null, ErrorArg::Given(Value::Null))?;
    set_waiting(ctx, h, which, task_id, false)
}

/// The task and its envelope an envelope action needs, or `None` after writing the not-found error.
fn task_and_envelope(ctx: &mut Ctx<'_>, h: &H, which: usize, task_id: &Value) -> Js<Option<(Value, Value)>> {
    let task = at(&rd(&get_state(ctx, h, which)?, "tasksById")?, task_id)?;
    let envelope = at(&rd(&get_state(ctx, h, which)?, "resultEnvelopesByTaskId")?, task_id)?;
    if !truthy(&task) || !truthy(&envelope) {
        set_action_state(ctx, h, which, task_id, Value::Null, ErrorArg::Given(text("Managed task result was not found")))?;
        return Ok(None);
    }
    Ok(Some((task, envelope)))
}

/// `acknowledgeTask(taskId, action, selection)`.
fn acknowledge_task(ctx: &mut Ctx<'_>, h: &H, which: usize, args: &[Value]) -> Js {
    let (task_id, action, selection) = (arg(args, 0), arg(args, 1), arg(args, 2));
    if let Some(existing) = closure(ctx, h, which, |closure| closure.actions.get(&task_id).cloned())?
        && !plant::on("mo-action-unshared")
    {
        return Ok(existing.promise);
    }
    let Some((task, envelope)) = task_and_envelope(ctx, h, which, &task_id)? else {
        return resolved(ctx);
    };
    let generation = closure(ctx, h, which, |closure| closure.generation)?;
    let token = next_token(ctx, h)?;
    let known = closure(ctx, h, which, |closure| closure.keys.get(&task_id).and_then(|keys| keys.get(&action).cloned()))?;
    let key = match known.filter(|key| !key.is_nullish() && !plant::on("mo-action-key-fresh")) {
        Some(key) => key,
        None => idempotency_key(ctx, h, which)?,
    };
    let signal = signal::signal(false, Value::Undefined);
    closure(ctx, h, which, |closure| {
        let mut keys = closure.keys.get_mut(&task_id).map(std::mem::take).unwrap_or_default();
        keys.set(action.clone(), key.clone());
        closure.keys.set(task_id.clone(), keys);
        closure.intents.set(task_id.clone(), signal.clone());
    })?;
    set_action_state(ctx, h, which, &task_id, action.clone(), ErrorArg::Given(Value::Null))?;
    let scope = ActionScope {
        h: h.clone(),
        which,
        task_id,
        task,
        generation,
        token,
    };
    start_action(
        ctx,
        scope,
        Request::Acknowledge {
            action,
            selection,
            envelope,
            key,
            signal,
        },
    )
}

/// `setAutoResume(taskId, enabled)`.
fn set_auto_resume(ctx: &mut Ctx<'_>, h: &H, which: usize, args: &[Value]) -> Js {
    let (task_id, enabled) = (arg(args, 0), arg(args, 1));
    if let Some(existing) = closure(ctx, h, which, |closure| closure.actions.get(&task_id).cloned())? {
        return Ok(existing.promise);
    }
    let Some((task, envelope)) = task_and_envelope(ctx, h, which, &task_id)? else {
        return resolved(ctx);
    };
    let generation = closure(ctx, h, which, |closure| closure.generation)?;
    let token = next_token(ctx, h)?;
    set_action_state(ctx, h, which, &task_id, text("auto_resume"), ErrorArg::Given(Value::Null))?;
    let scope = ActionScope {
        h: h.clone(),
        which,
        task_id,
        task,
        generation,
        token,
    };
    start_action(ctx, scope, Request::AutoResume { enabled, envelope })
}

/// The `beforeSend` callback handed to `acknowledgeTask`.
fn before_send(ctx: &mut Ctx<'_>, h: &H, captures: &[Value]) -> Js {
    let which = which_of(&arg(captures, 0));
    let (task_id, signal, generation, envelope, task) = (arg(captures, 1), arg(captures, 2), arg(captures, 3), arg(captures, 4), arg(captures, 5));
    let current = at(&rd(&get_state(ctx, h, which)?, "resultEnvelopesByTaskId")?, &task_id)?;
    let current_task = at(&rd(&get_state(ctx, h, which)?, "tasksById")?, &task_id)?;
    let aborted = signal::as_signal(&signal).is_some_and(|signal| signal::aborted(&signal));
    let live = closure(ctx, h, which, |closure| closure.generation)?;
    let changed = aborted
        || !strict_equals(&number(live as f64), &generation)
        || !strict_equals(&opt(&current, "envelopeId")?, &rd(&envelope, "envelopeId")?)
        || !strict_equals(&rd(&current, "sequence")?, &rd(&envelope, "sequence")?)
        || !matches!(rd(&current, "action")?, Value::Null)
        || !strict_equals(
            &opt(&rd(&current, "autoResume")?, "revision")?,
            &opt(&rd(&envelope, "autoResume")?, "revision")?,
        )
        || !strict_equals(&opt(&current_task, "attempt")?, &rd(&task, "attempt")?)
        || !strict_equals(&rd(&current_task, "sequence")?, &rd(&task, "sequence")?)
        || !strict_equals(&rd(&current_task, "rootSessionId")?, &rd(&task, "rootSessionId")?)
        || !strict_equals(&rd(&current_task, "directory")?, &rd(&task, "directory")?);
    if changed && !plant::on("mo-before-send-unchecked") {
        return Err(error("Error", WAITING_ERROR));
    }
    closure(ctx, h, which, |closure| closure.intents.delete(&task_id))?;
    set_waiting(ctx, h, which, &task_id, false)?;
    Ok(Value::Undefined)
}

/// `reset()`.
fn reset(ctx: &mut Ctx<'_>, h: &H, which: usize) -> Js<()> {
    let signals: Vec<Obj> = closure(ctx, h, which, |closure| closure.intents.0.iter().map(|(_, signal)| signal.clone()).collect())?;
    for signal in signals {
        signal::abort(ctx, &signal, Value::Undefined)?;
    }
    closure(ctx, h, which, |closure| {
        closure.intents = Entries::default();
        if !plant::on("mo-reset-generation-kept") {
            closure.generation += 1;
        }
        closure.loads = Entries::default();
        closure.actions = Entries::default();
        closure.keys = Entries::default();
    })?;
    set_state(ctx, h, which, initial_state(), &Value::Undefined)
}

/// A store action, by name, on store `which`.
fn action(ctx: &mut Ctx<'_>, h: &H, which: usize, name: &str, args: &[Value]) -> Js {
    match name {
        "ingestEvent" => ingest_event(ctx, h, which, &arg(args, 0)).map(|()| Value::Undefined),
        "loadSnapshot" => load_snapshot(ctx, h, which, args),
        "cancelTask" => cancel_task(ctx, h, which, args),
        "cancelRecoveryIntent" => cancel_recovery_intent(ctx, h, which, &arg(args, 0)).map(|()| Value::Undefined),
        "acknowledgeTask" => acknowledge_task(ctx, h, which, args),
        "setAutoResume" => set_auto_resume(ctx, h, which, args),
        _ => reset(ctx, h, which).map(|()| Value::Undefined),
    }
}

// ---------------------------------------------------------------- selectors

/// `state.taskIdsByRootId[rootSessionId] ?? EMPTY_TASK_IDS`.
fn root_ids(ctx: &mut Ctx<'_>, h: &H, state: &Value, root: &Value) -> Js {
    let found = at(&rd(state, "taskIdsByRootId")?, root)?;
    if !found.is_nullish() {
        return Ok(found);
    }
    with_unit(ctx, h, |unit, _| Ok(unit.family.empty_task_ids.clone()))
}

/// `state.tasksById[taskId]`.
fn task_of(state: &Value, task_id: &Value) -> Js {
    at(&rd(state, "tasksById")?, task_id)
}

fn envelope_of(state: &Value, task_id: &Value) -> Js {
    at(&rd(state, "resultEnvelopesByTaskId")?, task_id)
}

/// A selector the namespace made, run on `state`.
fn selector(ctx: &mut Ctx<'_>, h: &H, name: &str, captures: &[Value], state: &Value) -> Js {
    let (first, second) = (arg(captures, 0), arg(captures, 1));
    match name {
        "hasIncompleteVerificationForObjective" => {
            let ids = root_ids(ctx, h, state, &first)?;
            let mut tasks = Vec::new();
            for id in list(ctx, &ids, "taskIds.map")? {
                let task = task_of(state, &id)?;
                let objective = opt(&opt(&task, "verification")?, "objectiveId")?;
                if strict_equals(&objective, &second) {
                    let group = or(opt(&rd(&task, "verification")?, "objectiveId")?, Value::Null);
                    tasks.push(with(&task, vec![("dispatchGroupId", group)]));
                }
            }
            for task in select_required_check_tasks(&tasks, &second)? {
                if matches!(opt(&rd(&task, "verification")?, "ready")?, Value::Bool(false)) {
                    return Ok(Value::Bool(true));
                }
            }
            Ok(Value::Bool(false))
        }
        "taskIdsForRoot" => root_ids(ctx, h, state, &first),
        "taskIdForDispatchCall" => {
            if !truthy(&first) || !truthy(&second) {
                return Ok(Value::Undefined);
            }
            let ids = root_ids(ctx, h, state, &first)?;
            for id in list(ctx, &ids, "taskIds.find")? {
                if strict_equals(&opt(&task_of(state, &id)?, "dispatchCallId")?, &second) {
                    return Ok(id);
                }
            }
            Ok(Value::Undefined)
        }
        "hasUndispositionedTasksForRoot" => {
            let ids = root_ids(ctx, h, state, &first)?;
            for id in list(ctx, &ids, "taskIds.some")? {
                let task = task_of(state, &id)?;
                if !truthy(&task) {
                    continue;
                }
                if !is_terminal(&rd(&task, "status")?) {
                    return Ok(Value::Bool(true));
                }
                let envelope = envelope_of(state, &id)?;
                if !truthy(&envelope) || matches!(rd(&envelope, "action")?, Value::Null) || plant::on("mo-undispositioned-ignores-envelope") {
                    return Ok(Value::Bool(true));
                }
            }
            Ok(Value::Bool(false))
        }
        "hasActiveTasksForRoot" => {
            let ids = root_ids(ctx, h, state, &first)?;
            for id in list(ctx, &ids, "taskIds.some")? {
                let task = task_of(state, &id)?;
                if truthy(&task) && !is_terminal(&rd(&task, "status")?) {
                    return Ok(Value::Bool(true));
                }
            }
            Ok(Value::Bool(false))
        }
        "hasConfirmedSnapshotForRoot" | "isLoadingSnapshotForRoot" => {
            let wanted = if name == "hasConfirmedSnapshotForRoot" { "confirmed" } else { "loading" };
            let scopes = rd(state, "snapshotStateByScope")?;
            let any = rd(&scopes, "*")?.is_str(wanted) && !(wanted == "confirmed" && plant::on("mo-confirmed-star-ignored"));
            Ok(Value::Bool(any || at(&scopes, &first)?.is_str(wanted)))
        }
        "delegationPhaseForRoot" => {
            let ids = root_ids(ctx, h, state, &first)?;
            let mut starting = false;
            for id in list(ctx, &ids, "for...of taskIds")? {
                let task = task_of(state, &id)?;
                if !truthy(&task) {
                    continue;
                }
                let status = rd(&task, "status")?;
                if status.is_str("running") && !plant::on("mo-delegation-running-ignored") {
                    return Ok(text("waiting"));
                }
                if status.is_str("queued") || status.is_str("starting") {
                    starting = true;
                }
            }
            Ok(if starting { text("starting") } else { Value::Null })
        }
        "hasManualRecoveryForRoot" => {
            let ids = root_ids(ctx, h, state, &first)?;
            for id in list(ctx, &ids, "taskIds.some")? {
                let task = task_of(state, &id)?;
                if truthy(&task) && is_manual_recovery(&task, &envelope_of(state, &id)?)? {
                    return Ok(Value::Bool(true));
                }
            }
            Ok(Value::Bool(false))
        }
        "task" => task_of(state, &first),
        "taskIdForRecovery" => task_id_for_recovery(state, &first, &second),
        "resultEnvelope" => envelope_of(state, &first),
        "autoResume" => Ok(or(opt(&envelope_of(state, &first)?, "autoResume")?, Value::Null)),
        "waitingReasonForTask" => Ok(or(opt(&task_of(state, &first)?, "waitingReason")?, Value::Null)),
        "latestTaskForChildSession" | "latestTaskAgentForChildSession" => {
            let task_id = at(&rd(state, "latestTaskIdByChildSessionId")?, &first)?;
            if !truthy(&task_id) {
                return Ok(Value::Undefined);
            }
            let task = task_of(state, &task_id)?;
            if name == "latestTaskForChildSession" { Ok(task) } else { opt(&task, "agent") }
        }
        "manualRecoveryTaskIdForChildSession" => at(&rd(state, "manualRecoveryTaskIdByChildSessionId")?, &first),
        "manualRecoveryFailureKindForChildSession" => {
            let task_id = at(&rd(state, "manualRecoveryTaskIdByChildSessionId")?, &first)?;
            if !truthy(&task_id) {
                return Ok(Value::Null);
            }
            Ok(or(opt(&task_of(state, &task_id)?, "failureKind")?, Value::Null))
        }
        "pendingAction" => at(&rd(state, "pendingActionByTaskId")?, &first),
        "actionError" => at(&rd(state, "actionErrorByTaskId")?, &first),
        _ => queue_position(ctx, state, &first),
    }
}

/// `taskIdForRecovery(taskId, fallback)(state)`.
fn task_id_for_recovery(state: &Value, task_id: &Value, fallback: &Value) -> Js {
    let original = task_of(state, task_id)?;
    let identity = or(original.clone(), fallback.clone());
    if !truthy(&identity) {
        return Ok(Value::Undefined);
    }
    let child = rd(&identity, "childSessionId")?;
    let latest_id = if truthy(&child) {
        at(&rd(state, "latestTaskIdByChildSessionId")?, &child)?
    } else {
        Value::Undefined
    };
    let latest = if truthy(&latest_id) { task_of(state, &latest_id)? } else { Value::Undefined };
    if truthy(&latest)
        && strict_equals(&rd(&latest, "rootSessionId")?, &rd(&identity, "rootSessionId")?)
        && strict_equals(&rd(&latest, "directory")?, &rd(&identity, "directory")?)
    {
        if strict_equals(&rd(&latest, "taskId")?, task_id) {
            return rd(&latest, "taskId");
        }
        let kind = rd(&latest, "executionKind")?;
        let in_place = kind.is_str("resume") || kind.is_str("recover_in_place") || kind.is_str("retry_in_place") || plant::on("mo-recovery-kind-ignored");
        if in_place
            && truthy(&rd(&identity, "dispatchCallId")?)
            && strict_equals(&rd(&latest, "dispatchCallId")?, &rd(&identity, "dispatchCallId")?)
            && (!truthy(&original) || greater(&rd(&latest, "sequence")?, &rd(&original, "sequence")?)?)
        {
            return rd(&latest, "taskId");
        }
    }
    opt(&original, "taskId")
}

/// `queuePosition(taskId)(state)`.
fn queue_position(ctx: &mut Ctx<'_>, state: &Value, task_id: &Value) -> Js {
    let task = task_of(state, task_id)?;
    if !truthy(&task) || !rd(&task, "status")?.is_str("queued") {
        return Ok(Value::Null);
    }
    let mut queued = Vec::new();
    for candidate in values_of(&rd(state, "tasksById")?)? {
        if rd(&candidate, "status")?.is_str("queued") {
            queued.push(candidate);
        }
    }
    sort_tasks(ctx, &mut queued)?;
    for (index, candidate) in queued.iter().enumerate() {
        if strict_equals(&rd(candidate, "taskId")?, task_id) {
            let base = if plant::on("mo-queue-position-zero-based") { 0.0 } else { 1.0 };
            return Ok(number(index as f64 + base));
        }
    }
    Ok(Value::Null)
}

// ---------------------------------------------------------------- the dispatch wave index

/// The Map or Set an index member is.
fn collection(ctx: &mut Ctx<'_>, value: &Value) -> Js<Vec<(Value, Value)>> {
    if let Value::Object(object) = value {
        match &object.borrow().kind {
            Kind::Map(entries) => return Ok(entries.clone()),
            Kind::Set(values) => return Ok(values.iter().map(|item| (item.clone(), item.clone())).collect()),
            _ => {}
        }
    }
    Err(ctx.refuse("a dispatch wave index member that is no Map or Set".into()))
}

fn lookup(entries: &[(Value, Value)], key: &Value) -> Option<Value> {
    entries
        .iter()
        .find(|(known, _)| crate::js::same_value_zero(known, key))
        .map(|(_, value)| value.clone())
}

/// `isSameDispatchWaveIndex(current, next)`.
fn same_index(ctx: &mut Ctx<'_>, current: &Value, next: &Value) -> Js<bool> {
    if strict_equals(current, next) {
        return Ok(true);
    }
    if plant::on("mo-wave-index-unshared") {
        return Ok(false);
    }
    for key in ["waveIdByTaskId", "waveIdByDispatchCallId", "openWaveIds", "activeWaveIds"] {
        let mine = collection(ctx, &rd(current, key)?)?;
        let theirs = collection(ctx, &rd(next, key)?)?;
        if mine.len() != theirs.len() {
            return Ok(false);
        }
        for (item, value) in &theirs {
            match lookup(&mine, item) {
                Some(known) if strict_equals(&known, value) => {}
                _ => return Ok(false),
            }
        }
    }
    let mine = collection(ctx, &rd(current, "awaitingAcknowledgementTaskIdsByWaveId")?)?;
    let theirs = collection(ctx, &rd(next, "awaitingAcknowledgementTaskIdsByWaveId")?)?;
    if mine.len() != theirs.len() {
        return Ok(false);
    }
    for (wave, ids) in &theirs {
        let Some(known) = lookup(&mine, wave).filter(truthy) else {
            return Ok(false);
        };
        let (known, ids) = (list(ctx, &known, "currentTaskIds")?, list(ctx, ids, "taskIds")?);
        if known.len() != ids.len() || known.iter().zip(&ids).any(|(a, b)| !strict_equals(a, b)) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn map_of(entries: Vec<(Value, Value)>) -> Value {
    Value::Object(Obj::new(Kind::Map(entries), Props::default()))
}

fn set_of(values: Vec<Value>) -> Value {
    Value::Object(Obj::new(Kind::Set(values), Props::default()))
}

/// `buildDispatchWaveIndex(state)`.
fn build_index(ctx: &mut Ctx<'_>, h: &H, state: &Value) -> Js {
    let mut by_task: Entries<Value> = Entries::default();
    let mut by_call: Entries<Value> = Entries::default();
    let (mut open, mut active): (Vec<Value>, Vec<Value>) = (Vec::new(), Vec::new());
    let mut awaiting: Entries<Vec<Value>> = Entries::default();
    for task in values_of(&rd(state, "tasksById")?)? {
        let wave = or(rd(&task, "dispatchWaveId")?, Value::Null);
        if !truthy(&wave) {
            continue;
        }
        let task_id = rd(&task, "taskId")?;
        by_task.set(task_id.clone(), wave.clone());
        let call = rd(&task, "dispatchCallId")?;
        if truthy(&call) {
            by_call.set(call, wave.clone());
        }
        if !is_terminal(&rd(&task, "status")?) {
            add(&mut open, wave.clone());
            add(&mut active, wave);
            continue;
        }
        let envelope = envelope_of(state, &task_id)?;
        if truthy(&envelope) && !matches!(rd(&envelope, "action")?, Value::Null) && !plant::on("mo-wave-acknowledged-open") {
            continue;
        }
        add(&mut open, wave.clone());
        match awaiting.get_mut(&wave) {
            Some(ids) => ids.push(task_id),
            None => awaiting.set(wave, vec![task_id]),
        }
    }
    if by_task.0.is_empty() {
        return with_unit(ctx, h, |unit, _| Ok(unit.family.empty_index.clone()));
    }
    let mut lists = Vec::new();
    for (wave, mut ids) in awaiting.0 {
        // `taskIds.sort()`: by UTF-16 code units (every id a string here).
        if ids.iter().any(|id| !matches!(id, Value::String(_))) {
            return Err(ctx.refuse("a default sort of task ids that are no strings".into()));
        }
        if !plant::on("mo-wave-awaiting-unsorted") {
            ids.sort_by(|a, b| match (a, b) {
                (Value::String(a), Value::String(b)) => a.cmp(b),
                _ => std::cmp::Ordering::Equal,
            });
        }
        lists.push((wave, Value::Object(Obj::array(ids))));
    }
    Ok(record(&[
        ("waveIdByTaskId", map_of(by_task.0)),
        ("waveIdByDispatchCallId", map_of(by_call.0)),
        ("openWaveIds", set_of(open)),
        ("activeWaveIds", set_of(active)),
        ("awaitingAcknowledgementTaskIdsByWaveId", map_of(lists)),
    ]))
}

/// `selectDispatchWaveIndex(state)`.
fn select_index(ctx: &mut Ctx<'_>, h: &H, state: &Value) -> Js {
    let cache = with_unit(ctx, h, |unit, _| Ok(unit.family.cache.clone()))?;
    let tasks = rd(state, "tasksById")?;
    let envelopes = rd(state, "resultEnvelopesByTaskId")?;
    if truthy(&cache)
        && strict_equals(&rd(&cache, "tasksById")?, &tasks)
        && strict_equals(&rd(&cache, "resultEnvelopesByTaskId")?, &envelopes)
        && !plant::on("mo-wave-cache-ignored")
    {
        return rd(&cache, "index");
    }
    let built = build_index(ctx, h, state)?;
    let index = if truthy(&cache) && same_index(ctx, &rd(&cache, "index")?, &built)? {
        rd(&cache, "index")?
    } else {
        built
    };
    let next = record(&[("tasksById", tasks), ("resultEnvelopesByTaskId", envelopes), ("index", index.clone())]);
    with_unit(ctx, h, |unit, _| {
        unit.family.cache = next;
        Ok(())
    })?;
    Ok(index)
}

// ---------------------------------------------------------------- dispatch

/// A function the module made, called.
fn dispatch(h: &H, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
    match callable {
        Callable::Action(name) => action(ctx, h, 0, name, args),
        Callable::Export(_) => create(ctx, h, args),
        Callable::Handed(name, captures) => handed(ctx, h, name, captures, args),
        _ => Err(ctx.refuse("a call of the module's own function this port does not run".into())),
    }
}

fn handed(ctx: &mut Ctx<'_>, h: &H, name: &str, captures: &[Value], args: &[Value]) -> Js {
    let which = which_of(&arg(captures, 0));
    if let Some(selector_name) = name.strip_prefix("sel:") {
        return selector(ctx, h, selector_name, captures, &arg(args, 0));
    }
    if let Some((_, made, arity)) = SELECTORS.iter().find(|(member, _, _)| *member == name) {
        let captured: Vec<Value> = (0..*arity).map(|index| arg(args, index)).collect();
        return with_unit(ctx, h, |unit, _| Ok(unit.core.hand_out_anonymous(made, captured)));
    }
    match name {
        "selectDispatchWaveIndex" => select_index(ctx, h, &arg(args, 0)),
        "useBoundStore" => Err(ctx.refuse("a call of a made store's React hook, which the Rust runner does not render".into())),
        "setState" | "getState" | "getInitialState" | "subscribe" => made_api(ctx, h, which, name, args),
        "unsubscribe" => {
            let listener = arg(captures, 1);
            with_unit(ctx, h, |unit, _| {
                let listeners = &mut unit.family.made[which - 1].listeners;
                let found = listeners.iter().position(|known| crate::js::same_value_zero(known, &listener));
                if let Some(at) = found {
                    listeners.remove(at);
                }
                Ok(Value::Bool(found.is_some()))
            })
        }
        "onWaiting" => set_waiting(ctx, h, which, &arg(captures, 1), true).map(|()| Value::Undefined),
        "beforeSend" => before_send(ctx, h, captures),
        _ => action(ctx, h, which, name, args),
    }
}

impl StoreFamily for ManagedOrchestrationStore {
    const STORE: &'static str = "useManagedOrchestrationStore";
    const EXPORTS: &'static [&'static str] = EXPORTS;
    const BINDINGS: &'static [&'static str] = BINDINGS;
    const LET_BINDINGS: &'static [&'static str] = BINDINGS;
    const REENTRANT: bool = true;

    /// The module loads: the store `createManagedOrchestrationStore()` makes (the module's API), the empty constants,
    /// `dispatchWaveIndexCache = null` and the selectors object.
    fn load(core: &mut Core) -> Self {
        let mut members = initial_members();
        for name in ACTIONS {
            members.push((name, core.action(name, name)));
        }
        core.init(record(&members));
        let empty_task_ids = Value::Object(Obj::array(Vec::new()));
        let mut namespace = vec![(s("emptyTaskIds"), empty_task_ids.clone())];
        for (index, (member, _, _)) in SELECTORS.iter().enumerate() {
            namespace.push((s(member), core.hand_out(member, Vec::new())));
            if index == 0 {
                namespace.push((s("dispatchWaveIndex"), core.hand_out("selectDispatchWaveIndex", Vec::new())));
            }
        }
        core.export_object("managedOrchestrationSelectors", Obj::object_from(namespace));
        let empty_index = record(&[
            ("waveIdByTaskId", new_map()),
            ("waveIdByDispatchCallId", new_map()),
            ("openWaveIds", new_set()),
            ("activeWaveIds", new_set()),
            ("awaitingAcknowledgementTaskIdsByWaveId", new_map()),
        ]);
        ManagedOrchestrationStore {
            cache: Value::Null,
            handle: Handle::new(),
            lenient: record(&[("mode", text("lenient"))]),
            empty_task_ids,
            empty_index,
            closures: vec![Closure::default()],
            made: Vec::new(),
            tokens: 0,
        }
    }

    fn bind(&mut self, handle: Handle<Self>) {
        self.handle = handle;
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.cache.clone()]
    }

    fn assign(&mut self, name: &str, value: Value) {
        if name == "dispatchWaveIndexCache" {
            self.cache = value;
        }
    }

    fn run(_unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, _callable: &Callable, _args: &[Value]) -> Js {
        Err(ctx.refuse("a call of the managed orchestration store outside its shared unit".into()))
    }

    fn run_detached(handle: &Handle<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        dispatch(handle, ctx, callable, args)
    }
}

/// A fresh unit (the module loaded), shared with its promise jobs and the calls back from inside its port calls.
pub fn instance() -> Box<dyn Instance> {
    Box::new(Shared::<ManagedOrchestrationStore>::load())
}
