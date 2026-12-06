//! `packages/ui/src/sync/session-actions.ts` (family `session-actions`, package C31): the imperative actions the UI
//! calls on a session, over the SDK, the child store manager and the current directory the provider hands in through
//! `setActionRefs` (injected ports: `sdk` a port object whose requests answer promises, `childStores` a port object
//! whose `children` Map answers each directory store as a port, `getDirectory` a port function).
//!
//! The module keeps five bindings the port map names (`sessionArchiveTiming`, the revert transaction counter, the
//! in-flight unexpected-abort reconciliations and failed-revert owners, two `const` Maps no ported export writes, and
//! `lastCreateSessionError`) and the refs `setActionRefs` and `setOptimisticRefs` keep, which are no state. They live
//! in one shared cell (`State`) the async continuations hold, so a job after the step reads what the module holds then.
//!
//! Every helper the module imports is a port (the stores' `getState`, `Binary.search` and `Binary.insert`, the
//! session recency and title merges, the abort guard), except `retry` and `isTransientError` of `sync/retry.ts`, which
//! the map inlines. The closures the module hands a port (a store's `setState` updater, `Binary`'s key function,
//! `setCurrentSession`'s `onApplied`) are engine code a nested `callback` input calls. The abort executor the module
//! hands `setAbortGuardExecutor` while it loads is handed out by its load label.
//!
//! Each `async` function is one task (`promise::async_call`), each `await` one `promise::await_value`, and an async
//! arrow the module awaits (`retry`'s `fn`, a bulk mutation's worker) is a task of its own, so every job lands where
//! JavaScript puts it. No site is engine-dependent (no `.finally`). `console.error` and `console.warn` are no observable.
//!
//! The abort exports and `beginQueuedSendInterrupt` are ported since package C32: a failed stop toasts through
//! `void import("@/components/ui").then(...)`, the port `import:@/components/ui` whose answer (one microtask later, a
//! wrapped answer) is the module namespace, a port object whose `toast` read answers the toast port.
//!
//! The exports the map inlines (the revert transaction, `optimisticSend`, `reconcileUnexpectedAbort`) and the ones no
//! recorded case calls are not ported: a call of one is refused.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{
    Js, Kind, Obj, Props, Str, Value, add, error, get, has_property, iterate, less_than, s, same_value_zero, strict_equals, string, to_number,
    to_primitive_number, to_property_key, to_string, truthy, type_of,
};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::message_order::present_items;
use super::projection::trim_text;
use super::session_actions_bulk as bulk;
use super::store::{Callable, Core, Handle, Shared, StoreFamily, Unit, copy_map, map_get, map_set, new_map, record};
use super::{Injected, arg};

/// The module's function exports this port runs (the exports the map inlines and the ones no recorded case calls are
/// refused when called).
pub const EXPORTS: &[&str] = &[
    "setSessionArchiveTimingForTests",
    "setActionRefs",
    "clearActionRefs",
    "setOptimisticRefs",
    "waitForConnectionOrThrow",
    "assertSessionRevertMutationAllowed",
    "getSessionIdsWithDescendants",
    "consumeLastCreateSessionError",
    "createSessionCreateError",
    "isTransientSessionCreateError",
    "createSession",
    "createSessionRecord",
    "deleteSessions",
    "deleteSessionInDirectory",
    "archiveSessions",
    "unarchiveSessions",
    "updateSessionTitle",
    "shareSession",
    "unshareSession",
    "abortCurrentOperationConfirmed",
    "abortCurrentOperation",
    "interruptCurrentOperationForQueuedSend",
    "interruptCurrentOperationForSteeredSend",
    "beginQueuedSendInterrupt",
    "respondToPermission",
    "dismissPermission",
    "discardOrphanedQuestion",
    "respondToQuestion",
    "rejectQuestion",
    "revertForkFallbackLabel",
    "forkFromMessage",
];

/// The module ports, as the port map lists them.
pub const PORTS: &[&str] = &[
    "assertRuntimeFeatureAvailable",
    "resolveRuntimeCapability",
    "getRetentionNavigationRevision",
    "Binary",
    "getSessionComposerRevision",
    "useInputStore",
    "getSessionComposerTargetKey",
    "InputSubscriptionUnavailableError",
    "opencodeClient",
    "beginGlobalSessionMembershipMutation",
    "queueGlobalSessionsRefreshAfterMutation",
    "settleGlobalSessionMembershipMutation",
    "useGlobalSessionsStore",
    "useConfigStore",
    "getSessionUIStore",
    "getSyncLiveQuestionCountAnyDirectory",
    "registerSessionDirectory",
    "useSelectionStore",
    "registerGitGenerationSession",
    "isSyntheticPart",
    "materializeSessionSnapshots",
    "stripMessageDiffSnapshots",
    "postTurnTimingMark",
    "streamDebugMark",
    "markArchived",
    "markUnarchived",
    "beginCommittedRevertResend",
    "endCommittedRevertResend",
    "hasMessageRecordInfo",
    "unwrapMessageRecordsResult",
    "isSessionWorkingFromState",
    "isSafeCreationRestart",
    "runSessionCreation",
    "isQuestionOrphanedError",
    "abortSourceHeaders",
    "getSdkErrorMessage",
    "useManagedOrchestrationStore",
    "createClientMessageId",
    "useProviderRecoveryStore",
    "clearAbortGuard",
    "registerManualAbortGuard",
    "setAbortGuardExecutor",
    "areSessionRecordsEqual",
    "isStrictlyOlderSession",
    "mergeSessionLifecycle",
    "retainSessionLifecycle",
    "decodeDisplaySession",
    "mergeSessionPreservingMeaningfulTitle",
    "formatMessage",
    "useI18nStore",
    "sessionEvents",
    "refreshSessionTreeChanges",
    "toast",
    // Package C32: the dynamic import a failed stop toasts through (`void import("@/components/ui").then(...)`).
    "import:@/components/ui",
];

const fn injected(entry: &'static str, arg: usize, name: &'static str, collections: bool) -> Injected {
    Injected {
        entry,
        member: None,
        arg,
        key: None,
        name,
        only_function: false,
        collections,
    }
}

/// The provider's refs (`setActionRefs`), the owner `clearActionRefs` compares, the optimistic writers.
pub const INJECTED: &[Injected] = &[
    injected("setActionRefs", 0, "sdk", false),
    injected("setActionRefs", 1, "childStores", true),
    injected("setActionRefs", 2, "getDirectory", false),
    injected("clearActionRefs", 0, "childStores", true),
    injected("setOptimisticRefs", 0, "optimisticAdd", false),
    injected("setOptimisticRefs", 1, "optimisticRemove", false),
];

/// The module state bindings, in the port map's order.
pub const BINDINGS: &[&str] = &[
    "sessionArchiveTiming",
    "revertTransactionVersion",
    "unexpectedAbortReconcileInFlight",
    "failedRevertReconcileOwners",
    "lastCreateSessionError",
];

/// The label the recorder gives the executor the module hands `setAbortGuardExecutor` while it loads.
const ABORT_EXECUTOR: &str = "module:packages/ui/src/sync/abort-retry-guard.ts#setAbortGuardExecutor:0#load1";

const CONNECTION_GRACE_MS: f64 = 2000.0;
const QUEUED_SEND_INTERRUPT_IDLE_WAIT_MS: f64 = 300.0;
const QUEUED_SEND_INTERRUPT_IDLE_POLL_MS: f64 = 25.0;
const STEERED_ABORT_TIMEOUT_MS: f64 = 4000.0;
/// `ABORT_CONFIRM_TIMEOUT_MS`.
const ABORT_CONFIRM_TIMEOUT_MS: f64 = 8000.0;

/// What the module holds, shared with its continuations.
pub(crate) struct State {
    /// `_sdk` (`null` until `setActionRefs`).
    sdk: RefCell<Value>,
    /// `_childStores`.
    child_stores: RefCell<Value>,
    /// `_getDirectory`; `undefined` stands for the module's own `() => ""`.
    get_directory: RefCell<Value>,
    optimistic_add: RefCell<Value>,
    optimistic_remove: RefCell<Value>,
    /// `sessionArchiveTiming`, and `DEFAULT_SESSION_ARCHIVE_TIMING` it starts as.
    archive_timing: RefCell<Value>,
    default_timing: Value,
    revert_version: RefCell<Value>,
    in_flight: Value,
    failed_owners: Value,
    last_create_error: RefCell<Value>,
    /// The unit's handle (`StoreFamily::bind`), through which the closures the module hands a port are made the unit's
    /// own functions, so a test's call of one reaches the unit.
    handle: RefCell<Handle<SessionActions>>,
}

pub(crate) type S = Rc<State>;

impl State {
    fn load() -> State {
        let default_timing = record(&[
            ("connectionGraceMs", Value::Number(15_000.0)),
            ("retryDelayMs", Value::Number(500.0)),
            ("retryMaxDelayMs", Value::Number(4_000.0)),
        ]);
        State {
            sdk: RefCell::new(Value::Null),
            child_stores: RefCell::new(Value::Null),
            get_directory: RefCell::new(Value::Undefined),
            optimistic_add: RefCell::new(Value::Null),
            optimistic_remove: RefCell::new(Value::Null),
            archive_timing: RefCell::new(default_timing.clone()),
            default_timing,
            revert_version: RefCell::new(Value::Number(0.0)),
            in_flight: new_map(),
            failed_owners: new_map(),
            last_create_error: RefCell::new(Value::Null),
            handle: RefCell::new(std::rc::Weak::new()),
        }
    }

    /// `_childStores` as it is now.
    pub(crate) fn child_stores(&self) -> Value {
        self.child_stores.borrow().clone()
    }

    /// `sessionArchiveTiming` as it is now.
    pub(crate) fn archive_timing(&self) -> Value {
        self.archive_timing.borrow().clone()
    }
}

// ---------------------------------------------------------------- small JavaScript pieces

/// `base.key(...args)`: the member read (an effect on a port object), then the call.
pub(crate) fn call_member(ctx: &mut Ctx<'_>, base: &Value, key: &str, args: &[Value], expression: &str) -> Js {
    let function = ctx.member(base, key, expression)?;
    ctx.call(&function, args, expression)
}

/// `base?.key`.
pub(crate) fn opt_member(ctx: &mut Ctx<'_>, base: &Value, key: &str, expression: &str) -> Js {
    if base.is_nullish() {
        return Ok(Value::Undefined);
    }
    ctx.member(base, key, expression)
}

/// `base[key]` for a computed key (the engine's TypeError on `null` and `undefined`).
pub(crate) fn at(ctx: &mut Ctx<'_>, base: &Value, key: &Value, expression: &str) -> Js {
    let key = to_property_key(key)?;
    ctx.member(base, &String::from_utf16_lossy(&key), expression)
}

/// `left ?? right()`.
pub(crate) fn or_else(left: Value, right: impl FnOnce() -> Js) -> Js {
    if left.is_nullish() { right() } else { Ok(left) }
}

/// `left || right()`.
pub(crate) fn or_falsy(left: Value, right: impl FnOnce() -> Js) -> Js {
    if truthy(&left) { Ok(left) } else { right() }
}

/// A fresh array of these members.
pub(crate) fn array(items: Vec<Value>) -> Value {
    Value::Object(Obj::array(items))
}

/// `array.splice(start, deleteCount, ...item)` on an array the module made (its removed members are not used).
pub(crate) fn splice(array: &Obj, start: &Value, delete_count: usize, item: Option<Value>) -> Js<()> {
    let mut items = array.present_elements().unwrap_or_default();
    let length = items.len() as f64;
    let start = to_number(&to_primitive_number(start)?);
    let relative = if start.is_nan() { 0.0 } else { start.trunc() };
    let at = if relative < 0.0 { (length + relative).max(0.0) } else { relative.min(length) } as usize;
    let end = (at + delete_count).min(items.len());
    items.drain(at..end);
    if let Some(item) = item {
        items.insert(at, item);
    }
    array.set_elements(items);
    Ok(())
}

/// `Math.min(a, b)`.
pub(crate) fn math_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a < b || (a == b && a.is_sign_negative()) {
        a
    } else {
        b
    }
}

/// `Math.max(a, b)`.
pub(crate) fn math_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a > b || (a == b && b.is_sign_negative()) {
        a
    } else {
        b
    }
}

/// `left - right`.
pub(crate) fn minus(left: &Value, right: &Value) -> Js<f64> {
    Ok(to_number(&to_primitive_number(left)?) - to_number(&to_primitive_number(right)?))
}

/// `value instanceof Error`.
pub(crate) fn is_error(value: &Value) -> bool {
    matches!(value, Value::Object(object) if matches!(object.borrow().kind, Kind::Error { .. }))
}

/// `new Error(message)`.
pub(crate) fn new_error(message: Str) -> Value {
    Value::Object(Obj::new(
        Kind::Error {
            class: s("Error"),
            name: s("Error"),
            message,
            cause: None,
        },
        Props::default(),
    ))
}

/// A list of ids with `Set` semantics (SameValueZero), in insertion order.
#[derive(Default, Clone)]
pub(crate) struct IdSet(pub Vec<Value>);

impl IdSet {
    pub(crate) fn of(values: impl IntoIterator<Item = Value>) -> IdSet {
        let mut set = IdSet::default();
        for value in values {
            set.add(value);
        }
        set
    }

    pub(crate) fn has(&self, value: &Value) -> bool {
        self.0.iter().any(|known| same_value_zero(known, value))
    }

    pub(crate) fn add(&mut self, value: Value) {
        if !self.has(&value) {
            self.0.push(value);
        }
    }

    pub(crate) fn delete(&mut self, value: &Value) {
        self.0.retain(|known| !same_value_zero(known, value));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// `Object.prototype.hasOwnProperty.call(value, key)`.
fn has_own(value: &Value, key: &Value, expression: &str) -> Js<bool> {
    let key = to_property_key(key)?;
    match value {
        Value::Undefined | Value::Null => Err(crate::js::not_an_object(value, expression)),
        Value::Object(object) => {
            let data = object.borrow();
            if let Kind::Array { elements, .. } = &data.kind
                && let Some(index) = crate::js::array_index(&key)
            {
                return Ok(elements.has(index));
            }
            if matches!(data.kind, Kind::Port(_)) {
                return Err(error("TypeError", "client-engine: hasOwnProperty of a port object is not reproduced"));
            }
            Ok(data.props.has(&key))
        }
        _ => Ok(false),
    }
}

/// `Object.values(value)` of a data object (a port object's would take reads this engine does not place).
fn object_values(ctx: &mut Ctx<'_>, value: &Value, expression: &str) -> Js<Vec<Value>> {
    match value {
        Value::Undefined | Value::Null => Err(crate::js::not_an_object(value, expression)),
        Value::Object(object) if matches!(object.borrow().kind, Kind::Port(_)) => {
            Err(ctx.refuse(format!("Object.values of the port object {expression}, which no recorded case takes")))
        }
        Value::Object(object) => Ok(crate::js::own_entries(object).into_iter().map(|(_, value)| value).collect()),
        _ => Ok(Vec::new()),
    }
}

/// `{ ...source }` members appended to `props`: a port object's keys (a `keys` effect) and reads, else its own members.
pub(crate) fn spread_into(ctx: &mut Ctx<'_>, props: &mut Props, source: &Value, expression: &str) -> Js<()> {
    if let Value::Object(object) = source
        && matches!(object.borrow().kind, Kind::Port(_))
    {
        for key in ctx.keys(source, expression)? {
            let value = ctx.member(source, &String::from_utf16_lossy(&key), expression)?;
            props.set(key, value);
        }
        return Ok(());
    }
    crate::js::spread_into(props, source);
    Ok(())
}

/// An object of these props.
pub(crate) fn object(props: Props) -> Value {
    Value::Object(Obj::new(Kind::Object(crate::js::Proto::Object), props))
}

/// `String(value)` lower-cased.
fn lower_string(ctx: &mut Ctx<'_>, value: &Value) -> Js<Vec<u16>> {
    if matches!(value, Value::Object(object) if matches!(object.borrow().kind, Kind::Port(_))) {
        return Err(ctx.refuse("String() of a port object".into()));
    }
    Ok(string::to_lower_case(&to_string(value)?))
}

// ---------------------------------------------------------------- the module's refs and stores

/// `sdk()`: the SDK the provider handed in, or the module's error.
pub(crate) fn sdk(state: &S) -> Js {
    let sdk = state.sdk.borrow().clone();
    if !truthy(&sdk) {
        return Err(new_error(s("SDK not initialized — is SyncProvider mounted?")));
    }
    Ok(sdk)
}

/// `_getDirectory()`.
pub(crate) fn current_directory(ctx: &mut Ctx<'_>, state: &S) -> Js {
    let function = state.get_directory.borrow().clone();
    if matches!(function, Value::Undefined) {
        return Ok(Value::str(""));
    }
    ctx.call(&function, &[], "_getDirectory")
}

/// `dir()`: the current directory, `undefined` for an empty one.
pub(crate) fn dir(ctx: &mut Ctx<'_>, state: &S) -> Js {
    let directory = current_directory(ctx, state)?;
    Ok(if truthy(&directory) { directory } else { Value::Undefined })
}

/// `directoryStore(directory)`: the child store of that directory (or the current one), made if missing.
pub(crate) fn directory_store(ctx: &mut Ctx<'_>, state: &S, directory: &Value) -> Js {
    let stores = state.child_stores();
    if !truthy(&stores) {
        return Err(new_error(s("Child stores not initialized")));
    }
    let directory = or_falsy(directory.clone(), || current_directory(ctx, state))?;
    if !truthy(&directory) {
        return Err(new_error(s("No current directory")));
    }
    call_member(ctx, &stores, "ensureChild", &[directory], "_childStores.ensureChild")
}

/// `store.getState()`.
pub(crate) fn state_of(ctx: &mut Ctx<'_>, store: &Value) -> Js {
    call_member(ctx, store, "getState", &[], "store.getState")
}

/// `_childStores.children` (a Map of directory stores).
pub(crate) fn children(ctx: &mut Ctx<'_>, stores: &Value) -> Js<Vec<(Value, Value)>> {
    let children = ctx.member(stores, "children", "_childStores.children")?;
    super::store::map_entries(&children, "_childStores.children")
}

/// `_childStores?.children.get(directory)`.
pub(crate) fn child(ctx: &mut Ctx<'_>, state: &S, directory: &Value) -> Js {
    let stores = state.child_stores();
    if stores.is_nullish() {
        return Ok(Value::Undefined);
    }
    let children = ctx.member(&stores, "children", "_childStores.children")?;
    map_get(&children, directory, "_childStores.children")
}

/// `getSessionUIStore().getState()`.
pub(crate) fn ui_state(ctx: &mut Ctx<'_>) -> Js {
    let store = ctx.port("getSessionUIStore", &[])?;
    state_of(ctx, &store)
}

/// `<store>.getState()` of a module port store (`useGlobalSessionsStore`, `useConfigStore`, ...).
pub(crate) fn port_state(ctx: &mut Ctx<'_>, store: &str) -> Js {
    let hook = ctx.port_function(store)?;
    call_member(ctx, &hook, "getState", &[], store)
}

/// `Binary.<method>(...args)`.
pub(crate) fn binary(ctx: &mut Ctx<'_>, method: &str, args: &[Value]) -> Js {
    let binary = ctx.port_object("Binary")?;
    call_member(ctx, &binary, method, args, "Binary")
}

/// A function the module hands a port (`name`: its JavaScript name, `""` for an arrow), made the unit's own: a test's
/// call of it (a nested `callback` input) is delivered to the unit, which runs `code`.
pub(crate) fn hand(ctx: &mut Ctx<'_>, state: &S, name: &'static str, code: crate::js::Native) -> Js {
    let closure = promise::closure(name, code);
    let Some(unit) = state.handle.borrow().upgrade() else {
        return Err(ctx.refuse("session actions' unit is gone".into()));
    };
    let Ok(mut unit) = unit.try_borrow_mut() else {
        return Err(ctx.refuse("session actions' unit is running another call".into()));
    };
    Ok(if name.is_empty() {
        unit.core.hand_out_anonymous("closure", vec![closure])
    } else {
        unit.core.hand_out(name, vec![closure])
    })
}

/// The key function the module hands `Binary` (`(candidate) => candidate.id`).
pub(crate) fn by_id(ctx: &mut Ctx<'_>, state: &S) -> Js {
    hand(
        ctx,
        state,
        "",
        Rc::new(|ctx: &mut Ctx<'_>, args: &[Value]| ctx.member(&arg(args, 0), "id", "candidate.id")),
    )
}

/// `opencodeClient.getScopedSdkClient(directory)`.
pub(crate) fn scoped_client(ctx: &mut Ctx<'_>, directory: &Value) -> Js {
    let client = ctx.port_object("opencodeClient")?;
    call_member(
        ctx,
        &client,
        "getScopedSdkClient",
        std::slice::from_ref(directory),
        "opencodeClient.getScopedSdkClient",
    )
}

/// `getSessionDirectory(sessionId)`: the session UI store's directory for it, else the current one.
pub(crate) fn session_directory(ctx: &mut Ctx<'_>, state: &S, session: &Value) -> Js {
    let ui = ui_state(ctx)?;
    let directory = call_member(ctx, &ui, "getDirectoryForSession", std::slice::from_ref(session), "getDirectoryForSession")?;
    or_falsy(directory, || dir(ctx, state))
}

/// `connectionLostError()`.
fn connection_lost_error(ctx: &mut Ctx<'_>) -> Js {
    let config = port_state(ctx, "useConfigStore")?;
    let ever = ctx.member(&config, "hasEverConnected", "useConfigStore.getState().hasEverConnected")?;
    let reason = ctx.member(&config, "lastDisconnectReason", "useConfigStore.getState().lastDisconnectReason")?;
    let suffix: Str = if truthy(&reason) && !plant::on("sa-disconnect-reason-dropped") {
        string::concat(&[&s(" ("), &to_string(&reason)?, &s(")")])
    } else if truthy(&ever) {
        s("")
    } else {
        s(" (never connected)")
    };
    Ok(new_error(string::concat(&[
        &s("Connection lost"),
        &suffix,
        &s(". Please wait for reconnection."),
    ])))
}

/// `new Promise((resolve) => setTimeout(resolve, ms))`.
pub(crate) fn sleep(ctx: &mut Ctx<'_>, ms: f64) -> Js {
    let made = promise::construct(ctx, move |ctx, resolve_fn, _| {
        ctx.set_timer(&resolve_fn, &[], &Value::Number(ms), false)?;
        Ok(())
    })?;
    Ok(Value::Object(made))
}

/// An async function's call: its promise.
pub(crate) fn spawn(ctx: &mut Ctx<'_>, body: impl FnOnce(&mut Ctx<'_>, &Obj) -> Js<Flow>) -> Js {
    Ok(Value::Object(promise::async_call(ctx, body)?))
}

// ---------------------------------------------------------------- waitForConnectionOrThrow

/// `waitForConnectionOrThrow(graceMs)`.
pub(crate) fn wait_for_connection(ctx: &mut Ctx<'_>, grace: Value) -> Js {
    spawn(ctx, move |ctx, task| {
        let grace = if matches!(grace, Value::Undefined) {
            Value::Number(CONNECTION_GRACE_MS)
        } else {
            grace
        };
        let deadline = add(&ctx.date_now()?, &grace)?;
        connection_turn(ctx, task.clone(), deadline)
    })
}

/// One turn of `while (Date.now() < deadline)`.
fn connection_turn(ctx: &mut Ctx<'_>, task: Obj, deadline: Value) -> Js<Flow> {
    if !less_than(&ctx.date_now()?, &deadline)? {
        return Err(connection_lost_error(ctx)?);
    }
    let config = port_state(ctx, "useConfigStore")?;
    if truthy(&ctx.member(&config, "isConnected", "useConfigStore.getState().isConnected")?) {
        return Ok(Flow::Return(Value::Undefined));
    }
    let remaining = minus(&deadline, &ctx.date_now()?)?;
    if remaining <= 0.0 {
        return Err(connection_lost_error(ctx)?);
    }
    let config = port_state(ctx, "useConfigStore")?;
    let probe = ctx.member(&config, "probeConnection", "useConfigStore.getState().probeConnection")?;
    let options = record(&[("timeoutMs", Value::Number(math_min(500.0, remaining)))]);
    let probed = ctx.call(&probe, &[options], "useConfigStore.getState().probeConnection")?;
    let resumed = task.clone();
    promise::await_value(ctx, &task, probed, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        if truthy(&outcome?) && !plant::on("sa-connection-probe-ignored") {
            return Ok(Flow::Return(Value::Undefined));
        }
        let sleep_ms = math_min(100.0, minus(&deadline, &ctx.date_now()?)?);
        if sleep_ms > 0.0 {
            let slept = sleep(ctx, sleep_ms)?;
            let again = resumed.clone();
            return promise::await_value(ctx, &resumed, slept, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                outcome?;
                connection_turn(ctx, again, deadline)
            });
        }
        connection_turn(ctx, resumed, deadline)
    })
}

// ---------------------------------------------------------------- session status and markers

/// `getSessionStatusForAction(sessionId, directoryOverride)`: what any throw gives is `undefined`.
pub(crate) fn session_status(ctx: &mut Ctx<'_>, state: &S, session: &Value, directory: &Value) -> Js {
    let read = (|| -> Js {
        let store = directory_store(ctx, state, directory)?;
        let current = state_of(ctx, &store)?;
        let statuses = ctx.member(&current, "session_status", "getState().session_status")?;
        at(ctx, &statuses, session, "getState().session_status[sessionId]")
    })();
    match read {
        Err(_) if !ctx.halted() => Ok(Value::Undefined),
        other => other,
    }
}

/// `assertSessionRevertMutationAllowed(sessionId, directoryOverride, mutation)`.
fn assert_revert_mutation_allowed(ctx: &mut Ctx<'_>, state: &S, args: &[Value]) -> Js {
    let store = directory_store(ctx, state, &arg(args, 1))?;
    let current = state_of(ctx, &store)?;
    let transactions = ctx.member(&current, "revert_transaction", "store.getState().revert_transaction")?;
    let transaction = at(ctx, &transactions, &arg(args, 0), "revert_transaction[sessionId]")?;
    let status = opt_member(ctx, &transaction, "status", "revert_transaction[sessionId]?.status")?;
    if !status.is_str("pending") || plant::on("sa-pending-revert-allowed") {
        return Ok(Value::Undefined);
    }
    let mutation = to_string(&arg(args, 2))?;
    Err(new_error(string::concat(&[&s("Cannot "), &mutation, &s(" while this chat is being reverted")])))
}

/// `waitForSessionIdleAfterQueuedInterrupt(sessionId, directoryOverride)`.
fn wait_for_idle_after_interrupt(ctx: &mut Ctx<'_>, state: S, session: Value, directory: Value) -> Js {
    spawn(ctx, move |ctx, task| {
        let deadline = add(&ctx.date_now()?, &Value::Number(QUEUED_SEND_INTERRUPT_IDLE_WAIT_MS))?;
        idle_turn(ctx, task.clone(), state, session, directory, deadline)
    })
}

/// One turn of the idle wait's `while (Date.now() < deadline)`.
fn idle_turn(ctx: &mut Ctx<'_>, task: Obj, state: S, session: Value, directory: Value, deadline: Value) -> Js<Flow> {
    if !less_than(&ctx.date_now()?, &deadline)? {
        return Ok(Flow::Return(Value::Undefined));
    }
    let status = session_status(ctx, &state, &session, &directory)?;
    if !truthy(&status) || ctx.member(&status, "type", "status.type")?.is_str("idle") {
        return Ok(Flow::Return(Value::Undefined));
    }
    let sleep_ms = math_min(QUEUED_SEND_INTERRUPT_IDLE_POLL_MS, math_max(0.0, minus(&deadline, &ctx.date_now()?)?));
    if sleep_ms <= 0.0 {
        return Ok(Flow::Return(Value::Undefined));
    }
    let slept = sleep(ctx, sleep_ms)?;
    let resumed = task.clone();
    promise::await_value(ctx, &task, slept, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        outcome?;
        idle_turn(ctx, resumed, state, session, directory, deadline)
    })
}

/// `getLatestAssistantMessageId(sessionId, directoryOverride)`: what any throw gives is `undefined`.
pub(crate) fn latest_assistant_message(ctx: &mut Ctx<'_>, state: &S, session: &Value, directory: &Value) -> Js {
    let read = (|| -> Js {
        let store = directory_store(ctx, state, directory)?;
        let current = state_of(ctx, &store)?;
        let messages = ctx.member(&current, "message", "getState().message")?;
        let messages = or_else(at(ctx, &messages, session, "getState().message[sessionId]")?, || Ok(array(Vec::new())))?;
        let length = to_number(&ctx.member(&messages, "length", "messages.length")?);
        let mut index = length - 1.0;
        while index >= 0.0 {
            let message = at(ctx, &messages, &Value::Number(index), "messages[index]")?;
            let role = opt_member(ctx, &message, "role", "message?.role")?;
            if role.is_str("assistant") {
                let id = ctx.member(&message, "id", "message.id")?;
                if type_of(&id) == "string" && truthy(&ctx.member(&message, "id", "message.id")?) {
                    return ctx.member(&message, "id", "message.id");
                }
            }
            index -= 1.0;
        }
        Ok(Value::Undefined)
    })();
    match read {
        Err(_) if !ctx.halted() => Ok(Value::Undefined),
        other => other,
    }
}

/// `markSessionAbort(sessionId, reason, messageId)`: the session UI store's abort flag, through an updater.
pub(crate) fn mark_session_abort(ctx: &mut Ctx<'_>, state: &S, session: &Value, reason: &str, message: &Value) -> Js<()> {
    let store = ctx.port("getSessionUIStore", &[])?;
    let (session, reason, message) = (session.clone(), Value::str(reason), message.clone());
    let updater = hand(
        ctx,
        state,
        "",
        Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
            let current = arg(args, 0);
            let flags = copy_map(
                &ctx.member(&current, "sessionAbortFlags", "state.sessionAbortFlags")?,
                "state.sessionAbortFlags",
            )?;
            let mut members = vec![("reason", reason.clone()), ("timestamp", ctx.date_now()?), ("acknowledged", Value::Bool(false))];
            if truthy(&message) && !plant::on("sa-abort-message-dropped") {
                members.push(("id", message.clone()));
            }
            map_set(&flags, session.clone(), record(&members), "flags")?;
            Ok(record(&[("sessionAbortFlags", flags)]))
        }),
    )?;
    call_member(ctx, &store, "setState", &[updater], "getSessionUIStore().setState")?;
    Ok(())
}

/// `postAbortRequestedMark(sessionId, directory)`.
pub(crate) fn post_abort_requested_mark(ctx: &mut Ctx<'_>, state: &S, session: &Value, directory: &Value) -> Js<()> {
    let assistant = latest_assistant_message(ctx, state, session, directory)?;
    let mark = record(&[
        ("sessionId", session.clone()),
        ("assistantMessageId", assistant),
        ("mark", Value::str("cursor_abort_requested")),
        ("directory", directory.clone()),
        ("metadata", record(&[("source", Value::str("user_abort"))])),
    ]);
    ctx.port("postTurnTimingMark", &[mark])?;
    Ok(())
}

/// `forceSessionIdleAfterManualAbort(sessionId, directoryOverride, startedFromRetry)`.
fn force_idle_after_abort(ctx: &mut Ctx<'_>, state: &S, session: &Value, directory: &Value, from_retry: bool) -> Js<()> {
    let store = match directory_store(ctx, state, directory) {
        Ok(store) => store,
        Err(thrown) if ctx.halted() => return Err(thrown),
        Err(_) => return Ok(()),
    };
    let session = session.clone();
    let updater = hand(
        ctx,
        state,
        "",
        Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
            let current = arg(args, 0);
            let statuses = ctx.member(&current, "session_status", "current.session_status")?;
            let status = at(ctx, &statuses, &session, "current.session_status[sessionId]")?;
            let kind = opt_member(ctx, &status, "type", "status?.type")?;
            let busy = from_retry && opt_member(ctx, &status, "type", "status?.type")?.is_str("busy");
            if !kind.is_str("retry") && !busy && !plant::on("sa-idle-forced-always") {
                return Ok(current);
            }
            let mut props = Props::default();
            let statuses = ctx.member(&current, "session_status", "current.session_status")?;
            spread_into(ctx, &mut props, &statuses, "current.session_status")?;
            props.set(to_property_key(&session)?, record(&[("type", Value::str("idle"))]));
            Ok(record(&[("session_status", object(props))]))
        }),
    )?;
    call_member(ctx, &store, "setState", &[updater], "store.setState")?;
    Ok(())
}

// ---------------------------------------------------------------- restorable input

/// `getRestorableText(parts)`.
fn restorable_text(ctx: &mut Ctx<'_>, parts: &Value) -> Js<Str> {
    let mut texts: Vec<Str> = Vec::new();
    let mut kept = Vec::new();
    for part in present_items(parts, "parts.filter")? {
        if ctx.member(&part, "type", "part.type")?.is_str("text") && !truthy(&ctx.port("isSyntheticPart", std::slice::from_ref(&part))?) {
            kept.push(part);
        }
    }
    for part in kept {
        let text = or_falsy(ctx.member(&part, "text", "part.text")?, || {
            or_falsy(ctx.member(&part, "content", "part.content")?, || Ok(Value::str("")))
        })?;
        texts.push(to_string(&text)?);
    }
    let mut joined: Vec<u16> = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        if index > 0 {
            joined.push(u16::from(b'\n'));
        }
        joined.extend_from_slice(text);
    }
    Ok(string::trim(&joined).into())
}

/// `typeof value === "string" ? value.trim() : ""`.
fn trimmed_string(value: &Value, expression: &str) -> Js<Str> {
    if type_of(value) == "string" {
        trim_text(value, expression)
    } else {
        Ok(s(""))
    }
}

/// `getRestorableFileAttachments(parts)`.
fn restorable_attachments(ctx: &mut Ctx<'_>, parts: &Value) -> Js<Vec<Value>> {
    let mut attachments = Vec::new();
    for part in iterate(parts, "parts")? {
        if !ctx.member(&part, "type", "part.type")?.is_str("file") || truthy(&ctx.port("isSyntheticPart", std::slice::from_ref(&part))?) {
            continue;
        }
        let url = trimmed_string(&ctx.member(&part, "url", "record.url")?, "record.url")?;
        let filename = trimmed_string(&ctx.member(&part, "filename", "record.filename")?, "record.filename")?;
        if url.is_empty() || filename.is_empty() {
            continue;
        }
        let mime = ctx.member(&part, "mime", "record.mime")?;
        let mime_type = if type_of(&mime) == "string" && !trim_text(&mime, "record.mime")?.is_empty() {
            Value::String(trim_text(&ctx.member(&part, "mime", "record.mime")?, "record.mime")?)
        } else {
            Value::str("application/octet-stream")
        };
        attachments.push(record(&[
            ("url", Value::String(url)),
            ("mimeType", mime_type),
            ("filename", Value::String(filename)),
        ]));
    }
    Ok(attachments)
}

/// `restoreUserMessageInput(sessionId, parts, messageText)`.
fn restore_user_message_input(ctx: &mut Ctx<'_>, session: &Value, parts: &Value, text: &Str) -> Js<()> {
    let attachments = restorable_attachments(ctx, parts)?;
    if text.is_empty() && attachments.is_empty() {
        return Ok(());
    }
    let input = port_state(ctx, "useInputStore")?;
    let replace = ctx.member(&input, "replaceRestoredAttachmentsForTarget", "input.replaceRestoredAttachmentsForTarget")?;
    let key = ctx.port("getSessionComposerTargetKey", std::slice::from_ref(session))?;
    ctx.call(&replace, &[key, array(attachments)], "input.replaceRestoredAttachmentsForTarget")?;
    if !text.is_empty() && !plant::on("sa-fork-text-unrestored") {
        call_member(
            ctx,
            &input,
            "setPendingInputText",
            &[Value::String(text.clone()), Value::str("replace")],
            "input.setPendingInputText",
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------- errors

/// `readErrorStatus(error)`.
pub(crate) fn read_error_status(ctx: &mut Ctx<'_>, error: &Value) -> Js {
    if !truthy(error) || type_of(error) != "object" {
        return Ok(Value::Undefined);
    }
    let status = ctx.member(error, "status", "candidate.status")?;
    let status = or_else(status, || {
        let response = ctx.member(error, "response", "candidate.response")?;
        opt_member(ctx, &response, "status", "candidate.response?.status")
    })?;
    let status = or_else(status, || {
        let cause = ctx.member(error, "cause", "candidate.cause")?;
        opt_member(ctx, &cause, "status", "candidate.cause?.status")
    })?;
    let status = or_else(status, || {
        let cause = ctx.member(error, "cause", "candidate.cause")?;
        let response = opt_member(ctx, &cause, "response", "candidate.cause?.response")?;
        opt_member(ctx, &response, "status", "candidate.cause?.response?.status")
    })?;
    Ok(if type_of(&status) == "number" { status } else { Value::Undefined })
}

/// `stringifyErrorMessage(error)`.
fn stringify_error_message(ctx: &mut Ctx<'_>, error: &Value) -> Js {
    if is_error(error) && !plant::on("sa-error-message-through-sdk") {
        let message = ctx.member(error, "message", "error.message")?;
        if truthy(&message) {
            return ctx.member(error, "message", "error.message");
        }
    }
    ctx.port("getSdkErrorMessage", std::slice::from_ref(error))
}

/// `createSessionMutationFailure(sessionId, error)`.
pub(crate) fn mutation_failure(ctx: &mut Ctx<'_>, session: &Value, error: &Value) -> Js {
    let status = read_error_status(ctx, error)?;
    let details = if truthy(error) && type_of(error) == "object" {
        error.clone()
    } else {
        Value::Undefined
    };
    let mut members = vec![("sessionId", session.clone()), ("message", stringify_error_message(ctx, error)?)];
    if !matches!(status, Value::Undefined) {
        members.push(("status", status));
    }
    if let Value::Object(object) = &details
        && has_property(object, &s("code"))
        && type_of(&ctx.member(&details, "code", "details.code")?) == "string"
        && !plant::on("sa-failure-code-dropped")
    {
        members.push(("code", ctx.member(&details, "code", "details.code")?));
    }
    if let Value::Object(object) = &details
        && has_property(object, &s("retryable"))
        && type_of(&ctx.member(&details, "retryable", "details.retryable")?) == "boolean"
    {
        members.push(("retryable", ctx.member(&details, "retryable", "details.retryable")?));
    }
    Ok(record(&members))
}

/// `createSdkMutationError(label, error, status)`.
pub(crate) fn sdk_mutation_error(ctx: &mut Ctx<'_>, label: &str, error: &Value, status: &Value) -> Js {
    let message = to_string(&stringify_error_message(ctx, error)?)?;
    let text = if truthy(status) && !plant::on("sa-error-status-unprinted") {
        string::concat(&[&s(label), &s(" failed ("), &to_string(status)?, &s("): "), &message])
    } else {
        string::concat(&[&s(label), &s(" failed: "), &message])
    };
    let formatted = new_error(text);
    let Value::Object(made) = &formatted else {
        unreachable!("new_error makes an object")
    };
    if !matches!(status, Value::Undefined) {
        crate::js::set(made, s("status"), status.clone());
    }
    if truthy(error) && type_of(error) == "object" {
        let code = ctx.member(error, "code", "details.code")?;
        if type_of(&code) == "string" {
            crate::js::set(made, s("code"), code);
        }
        let retryable = ctx.member(error, "retryable", "details.retryable")?;
        if type_of(&retryable) == "boolean" {
            crate::js::set(made, s("retryable"), retryable);
        }
        let restarting = ctx.member(error, "restarting", "details.restarting")?;
        if type_of(&restarting) == "boolean" {
            crate::js::set(made, s("restarting"), restarting);
        }
    }
    Ok(formatted)
}

/// The transient messages of `sync/retry.ts`.
const TRANSIENT_MESSAGES: [&str; 11] = [
    "load failed",
    "network connection was lost",
    "network request failed",
    "failed to fetch",
    "econnreset",
    "econnrefused",
    "etimedout",
    "socket hang up",
    "opencode api unavailable",
    "503",
    "502",
];

/// `isTransientError(error)` (`sync/retry.ts`, inlined).
fn is_transient_error(ctx: &mut Ctx<'_>, error: &Value) -> Js<bool> {
    if !truthy(error) {
        return Ok(false);
    }
    let text = if is_error(error) {
        ctx.member(error, "message", "error.message")?
    } else {
        error.clone()
    };
    let message = lower_string(ctx, &text)?;
    if TRANSIENT_MESSAGES.iter().any(|needle| string::index_of(&message, &s(needle)).is_some()) {
        return Ok(true);
    }
    let status = opt_member(ctx, error, "status", "error?.status")?;
    if let Value::Number(status) = status
        && (500.0..600.0).contains(&status)
        && !plant::on("sa-transient-5xx-ignored")
    {
        return Ok(true);
    }
    Ok(false)
}

/// `isRetryableSessionMutationError(error)`.
pub(crate) fn is_retryable_mutation_error(ctx: &mut Ctx<'_>, error: &Value) -> Js<bool> {
    if truthy(error) && type_of(error) == "object" && strict_equals(&ctx.member(error, "retryable", "error.retryable")?, &Value::Bool(false)) {
        return Ok(false);
    }
    if is_transient_error(ctx, error)? {
        return Ok(true);
    }
    if !truthy(error) || type_of(error) != "object" {
        return Ok(false);
    }
    if strict_equals(&ctx.member(error, "restarting", "details.restarting")?, &Value::Bool(true))
        || strict_equals(&ctx.member(error, "retryable", "details.retryable")?, &Value::Bool(true))
    {
        return Ok(true);
    }
    for code in [408.0, 409.0, 423.0, 429.0] {
        if code == 409.0 && plant::on("sa-retention-gate-not-retried") {
            continue;
        }
        if strict_equals(&ctx.member(error, "status", "details.status")?, &Value::Number(code)) {
            return Ok(true);
        }
    }
    Ok(false)
}

// ---------------------------------------------------------------- session CRUD

/// `createSessionViaSdk(payload, signal, attemptId, deadlineAt)`.
fn create_via_sdk(ctx: &mut Ctx<'_>, state: S, payload: Value, signal: Value, attempt: Value, deadline: Value) -> Js {
    spawn(ctx, move |ctx, task| {
        let session = ctx.member(&sdk(&state)?, "session", "sdk().session")?;
        let create = ctx.member(&session, "create", "sdk().session.create")?;
        let mut props = Props::default();
        props.set(s("signal"), signal);
        if truthy(&attempt) {
            let deadline = or_else(deadline, || add(&ctx.date_now()?, &Value::Number(120_000.0)))?;
            let budget = math_max(1.0, minus(&deadline, &ctx.date_now()?)?);
            let headers = record(&[
                ("X-DevRyan-Creation-Attempt", attempt),
                ("X-DevRyan-Creation-Budget-Ms", Value::String(to_string(&Value::Number(budget))?)),
            ]);
            props.set(s("headers"), headers);
        }
        let answer = ctx.call(&create, &[payload, object(props)], "sdk().session.create")?;
        promise::await_value(ctx, task, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let result = outcome?;
            let failure = ctx.member(&result, "error", "result.error")?;
            if truthy(&failure) {
                let failure = ctx.member(&result, "error", "result.error")?;
                let response = ctx.member(&result, "response", "result.response")?;
                let status = or_else(opt_member(ctx, &response, "status", "result.response?.status")?, || {
                    read_error_status(ctx, &failure)
                })?;
                return Err(sdk_mutation_error(ctx, "session.create", &failure, &status)?);
            }
            let data = ctx.member(&result, "data", "result.data")?;
            let invalid = !truthy(&data) || {
                let id = ctx.member(&data, "id", "result.data.id")?;
                let data = ctx.member(&result, "data", "result.data")?;
                type_of(&id) != "string" || !truthy(&ctx.member(&data, "id", "result.data.id")?)
            };
            if invalid {
                let response = ctx.member(&result, "response", "result.response")?;
                let status = opt_member(ctx, &response, "status", "result.response?.status")?;
                return Err(sdk_mutation_error(ctx, "session.create", &Value::str("returned no data"), &status)?);
            }
            Ok(Flow::Return(ctx.member(&result, "data", "result.data")?))
        })
    })
}

/// `createSessionRecord(title, directoryOverride, parentID, options)`.
fn create_session_record(ctx: &mut Ctx<'_>, state: S, args: Vec<Value>) -> Js {
    spawn(ctx, move |ctx, task| {
        let (title, directory, parent, options) = (arg(&args, 0), arg(&args, 1), arg(&args, 2), arg(&args, 3));
        *state.last_create_error.borrow_mut() = Value::Null;
        let started = (|| -> Js {
            let (made_state, made_directory, made_parent, made_options) = (state.clone(), directory.clone(), parent.clone(), options.clone());
            let dispatch = hand(
                ctx,
                &state,
                "",
                Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
                    let directory = or_else(made_directory.clone(), || dir(ctx, &made_state))?;
                    let parent = or_else(made_parent.clone(), || Ok(Value::Undefined))?;
                    let payload = record(&[("directory", directory), ("title", title.clone()), ("parentID", parent)]);
                    let attempt = opt_member(ctx, &made_options, "attemptId", "options?.attemptId")?;
                    let deadline = opt_member(ctx, &made_options, "deadlineAt", "options?.deadlineAt")?;
                    create_via_sdk(ctx, made_state.clone(), payload, arg(args, 0), attempt, deadline)
                }),
            )?;
            let creation = record(&[
                ("signal", opt_member(ctx, &options, "signal", "options?.signal")?),
                ("deadlineAt", opt_member(ctx, &options, "deadlineAt", "options?.deadlineAt")?),
                ("onLateSuccess", opt_member(ctx, &options, "onLateSuccess", "options?.onLateSuccess")?),
            ]);
            ctx.port("runSessionCreation", &[dispatch, creation])
        })();
        let created = match started {
            Ok(created) => created,
            Err(thrown) => return create_failed(ctx, &state, &options, thrown),
        };
        let resumed = state.clone();
        promise::await_value(ctx, task, created, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let state = resumed;
            let done = outcome.and_then(|session| created_session(ctx, &state, &session, &directory, &parent, &options).map(|()| session));
            match done {
                Ok(session) => Ok(Flow::Return(session)),
                Err(thrown) => create_failed(ctx, &state, &options, thrown),
            }
        })
    })
}

/// `createSessionRecord`'s `catch (error)`.
fn create_failed(ctx: &mut Ctx<'_>, state: &S, options: &Value, thrown: Value) -> Js<Flow> {
    if ctx.halted() {
        return Err(thrown);
    }
    if truthy(&opt_member(ctx, options, "throwOnError", "options?.throwOnError")?) {
        return Err(thrown);
    }
    if !plant::on("sa-create-error-unkept") {
        *state.last_create_error.borrow_mut() = thrown;
    }
    Ok(Flow::Return(Value::Null))
}

/// What `createSessionRecord` does with the created session.
fn created_session(ctx: &mut Ctx<'_>, state: &S, session: &Value, directory: &Value, parent: &Value, options: &Value) -> Js<()> {
    let session_directory = or_else(directory.clone(), || {
        let own = ctx.member(session, "directory", "session.directory")?;
        or_else(own, || Ok(Value::Null))
    })?;
    let git = opt_member(ctx, options, "isGitGenerationSession", "options?.isGitGenerationSession")?;
    let hidden = strict_equals(&git, &Value::Bool(true))
        || strict_equals(
            &opt_member(ctx, options, "isDraftPrewarmSession", "options?.isDraftPrewarmSession")?,
            &Value::Bool(true),
        );
    if truthy(&opt_member(ctx, options, "isGitGenerationSession", "options?.isGitGenerationSession")?) {
        let id = ctx.member(session, "id", "session.id")?;
        ctx.port("registerGitGenerationSession", &[id])?;
        let removal = or_else(session_directory.clone(), || or_else(directory.clone(), || dir(ctx, state)))?;
        let id = ctx.member(session, "id", "session.id")?;
        let known = if truthy(&removal) { Some(vec![(id.clone(), removal)]) } else { None };
        bulk::optimistic_remove(ctx, state, &[id], known.as_ref())?;
    }
    if truthy(&session_directory) {
        let id = ctx.member(session, "id", "session.id")?;
        ctx.port("registerSessionDirectory", &[id, session_directory.clone()])?;
        let ui = ui_state(ctx)?;
        let set_directory = ctx.member(&ui, "setSessionDirectory", "setSessionDirectory")?;
        let id = ctx.member(session, "id", "session.id")?;
        ctx.call(&set_directory, &[id, session_directory.clone()], "setSessionDirectory")?;
    }
    let ui = ui_state(ctx)?;
    let mark = ctx.member(&ui, "markSessionAsDevRyanCreated", "markSessionAsDevRyanCreated")?;
    let id = ctx.member(session, "id", "session.id")?;
    ctx.call(&mark, &[id], "markSessionAsDevRyanCreated")?;
    if !hidden {
        let global = port_state(ctx, "useGlobalSessionsStore")?;
        call_member(ctx, &global, "upsertSession", std::slice::from_ref(session), "upsertSession")?;
    }
    if !truthy(parent) && !truthy(&opt_member(ctx, options, "isGitGenerationSession", "options?.isGitGenerationSession")?) {
        let events = ctx.port_object("sessionEvents")?;
        let notify = ctx.member(&events, "notifyRootSessionCreated", "sessionEvents.notifyRootSessionCreated")?;
        let id = ctx.member(session, "id", "session.id")?;
        ctx.call(&notify, &[id], "sessionEvents.notifyRootSessionCreated")?;
    }
    Ok(())
}

/// `createSession(title, directoryOverride, parentID, navigation)`.
fn create_session(ctx: &mut Ctx<'_>, state: S, args: Vec<Value>) -> Js {
    spawn(ctx, move |ctx, task| {
        let (directory, navigation) = (arg(&args, 1), arg(&args, 3));
        let given = opt_member(ctx, &navigation, "expectedNavigationRevision", "navigation?.expectedNavigationRevision")?;
        let expected = or_else(given, || ctx.port("getRetentionNavigationRevision", &[]))?;
        let created = create_session_record(ctx, state, vec![arg(&args, 0), directory.clone(), arg(&args, 2)])?;
        promise::await_value(ctx, task, created, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let session = outcome?;
            if !truthy(&session) {
                return Ok(Flow::Return(Value::Null));
            }
            let session_directory = or_else(directory, || {
                let own = ctx.member(&session, "directory", "session.directory")?;
                or_else(own, || Ok(Value::Null))
            })?;
            let ui = ui_state(ctx)?;
            let select = ctx.member(&ui, "setCurrentSession", "setCurrentSession")?;
            let id = ctx.member(&session, "id", "session.id")?;
            let mut props = Props::default();
            spread_into(ctx, &mut props, &navigation, "navigation")?;
            props.set(s("expectedNavigationRevision"), expected);
            ctx.call(&select, &[id, session_directory, object(props)], "setCurrentSession")?;
            Ok(Flow::Return(session))
        })
    })
}

/// `mirrorSessionIntoDirectoryStore(session, directory)`.
fn mirror_into_directory_store(ctx: &mut Ctx<'_>, state: &S, session: &Value, directory: &Value) -> Js<()> {
    if !truthy(directory) || !truthy(&state.child_stores()) {
        return Ok(());
    }
    let store = child(ctx, state, directory)?;
    if !truthy(&store) {
        return Ok(());
    }
    let session = session.clone();
    let updated = state.clone();
    let updater = hand(
        ctx,
        state,
        "",
        Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| mirror_updater(ctx, &updated, &session, &arg(args, 0))),
    )?;
    call_member(ctx, &store, "setState", &[updater], "store.setState")?;
    Ok(())
}

/// The updater `mirrorSessionIntoDirectoryStore` hands the store's `setState`.
fn mirror_updater(ctx: &mut Ctx<'_>, state: &S, session: &Value, current: &Value) -> Js {
    let sessions = ctx.member(current, "session", "state.session")?;
    let id = ctx.member(session, "id", "session.id")?;
    let key = by_id(ctx, state)?;
    let result = binary(ctx, "search", &[sessions, id, key])?;
    if truthy(&ctx.member(&result, "found", "result.found")?) {
        let index = ctx.member(&result, "index", "result.index")?;
        let sessions = ctx.member(current, "session", "state.session")?;
        let existing = at(ctx, &sessions, &index, "state.session[result.index]")?;
        let older = truthy(&ctx.port("isStrictlyOlderSession", &[session.clone(), existing.clone()])?) && !plant::on("sa-older-title-replaces");
        let merged = if older {
            let kept = ctx.port("mergeSessionPreservingMeaningfulTitle", &[session.clone(), existing.clone()])?;
            ctx.port("retainSessionLifecycle", &[kept, session.clone()])?
        } else {
            let mut props = Props::default();
            spread_into(ctx, &mut props, &existing, "current")?;
            spread_into(ctx, &mut props, session, "session")?;
            let mut time = Props::default();
            let current_time = ctx.member(&existing, "time", "current.time")?;
            spread_into(ctx, &mut time, &current_time, "current.time")?;
            let session_time = ctx.member(session, "time", "session.time")?;
            spread_into(ctx, &mut time, &session_time, "session.time")?;
            props.set(s("time"), object(time));
            let kept = ctx.port("mergeSessionPreservingMeaningfulTitle", &[existing.clone(), object(props)])?;
            ctx.port("mergeSessionLifecycle", &[existing.clone(), kept])?
        };
        if truthy(&ctx.port("areSessionRecordsEqual", &[existing, merged.clone()])?) {
            return Ok(current.clone());
        }
        let next = Obj::array(iterate(&ctx.member(current, "session", "state.session")?, "state.session")?);
        crate::js::set(&next, to_property_key(&index)?, merged);
        return Ok(record(&[("session", Value::Object(next))]));
    }
    let next = Obj::array(iterate(&ctx.member(current, "session", "state.session")?, "state.session")?);
    splice(&next, &ctx.member(&result, "index", "result.index")?, 0, Some(session.clone()))?;
    let mut members = vec![("session", Value::Object(next))];
    if !truthy(&ctx.member(session, "parentID", "session.parentID")?) {
        let total = ctx.member(current, "sessionTotal", "state.sessionTotal")?;
        members.push(("sessionTotal", add(&total, &Value::Number(1.0))?));
    }
    Ok(record(&members))
}

/// `updateSessionTitle(sessionId, title)`.
fn update_session_title(ctx: &mut Ctx<'_>, state: S, args: Vec<Value>) -> Js {
    spawn(ctx, move |ctx, task| {
        let session = arg(&args, 0);
        let directory = session_directory(ctx, &state, &session)?;
        let namespace = ctx.member(&sdk(&state)?, "session", "sdk().session")?;
        let update = ctx.member(&namespace, "update", "sdk().session.update")?;
        let request = record(&[("sessionID", session), ("directory", directory.clone()), ("title", arg(&args, 1))]);
        let answer = ctx.call(&update, &[request], "sdk().session.update")?;
        promise::await_value(ctx, task, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let result = outcome?;
            let data = ctx.member(&result, "data", "result.data")?;
            let updated = ctx.port("decodeDisplaySession", &[data])?;
            if truthy(&updated) {
                if !plant::on("sa-title-unmirrored") {
                    mirror_into_directory_store(ctx, &state, &updated, &directory)?;
                }
                let global = port_state(ctx, "useGlobalSessionsStore")?;
                call_member(ctx, &global, "upsertSession", &[updated], "upsertSession")?;
            }
            Ok(Flow::Return(Value::Undefined))
        })
    })
}

/// `shareSession(sessionId)` and `unshareSession(sessionId)` (`method`: the SDK's).
fn share_session(ctx: &mut Ctx<'_>, state: S, session: Value, method: &'static str) -> Js {
    spawn(ctx, move |ctx, task| {
        let capability = ctx.port("resolveRuntimeCapability", &[Value::str("share")])?;
        let resumed = task.clone();
        promise::await_value(ctx, task, capability, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            if !truthy(&outcome?) {
                return Ok(Flow::Return(Value::Null));
            }
            let directory = session_directory(ctx, &state, &session)?;
            let namespace = ctx.member(&sdk(&state)?, "session", "sdk().session")?;
            let request = ctx.member(&namespace, method, "sdk().session.share")?;
            let answer = ctx.call(&request, &[record(&[("sessionID", session), ("directory", directory)])], "sdk().session.share")?;
            promise::await_value(ctx, &resumed, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                let result = outcome?;
                if truthy(&ctx.member(&result, "data", "result.data")?) {
                    let global = port_state(ctx, "useGlobalSessionsStore")?;
                    let upsert = ctx.member(&global, "upsertSession", "upsertSession")?;
                    let data = ctx.member(&result, "data", "result.data")?;
                    ctx.call(&upsert, &[data], "upsertSession")?;
                }
                let data = ctx.member(&result, "data", "result.data")?;
                Ok(Flow::Return(or_else(data, || Ok(Value::Null))?))
            })
        })
    })
}

// ---------------------------------------------------------------- abort

/// `useManagedOrchestrationStore.getState()`'s tasks of a root that are active.
fn task_active(ctx: &mut Ctx<'_>, task: &Value) -> Js<bool> {
    if !truthy(task) {
        return Ok(false);
    }
    let status = ctx.member(task, "status", "task.status")?;
    Ok(status.is_str("queued") || status.is_str("starting") || status.is_str("running"))
}

/// `cancelActiveManagedSubtasks(rootSessionId)`.
fn cancel_active_subtasks(ctx: &mut Ctx<'_>, root: Value) -> Js {
    spawn(ctx, move |ctx, task| {
        let current = port_state(ctx, "useManagedOrchestrationStore")?;
        let by_root = ctx.member(&current, "taskIdsByRootId", "state.taskIdsByRootId")?;
        let ids = or_else(at(ctx, &by_root, &root, "state.taskIdsByRootId[rootSessionId]")?, || Ok(array(Vec::new())))?;
        let mut tasks = Vec::new();
        for id in present_items(&ids, "taskIds.map")? {
            let by_id = ctx.member(&current, "tasksById", "state.tasksById")?;
            tasks.push(at(ctx, &by_id, &id, "state.tasksById[taskId]")?);
        }
        let mut active = Vec::new();
        for item in tasks {
            if task_active(ctx, &item)? {
                active.push(item);
            }
        }
        let mut active_ids = IdSet::default();
        for item in &active {
            active_ids.add(ctx.member(item, "taskId", "task.taskId")?);
        }
        let mut roots = Vec::new();
        for item in &active {
            let parent = ctx.member(item, "parentTaskId", "task.parentTaskId")?;
            if !truthy(&parent)
                || !active_ids.has(&ctx.member(item, "parentTaskId", "task.parentTaskId")?)
                || plant::on("sa-subtask-cascade-children-cancelled")
            {
                roots.push(item.clone());
            }
        }
        let mut cancellations = Vec::new();
        for item in &roots {
            let cancel = ctx.member(&current, "cancelTask", "state.cancelTask")?;
            let id = ctx.member(item, "taskId", "task.taskId")?;
            let options = record(&[("cascade", Value::Bool(true)), ("reason", Value::str("Parent session stopped"))]);
            cancellations.push(ctx.call(&cancel, &[id, options], "state.cancelTask")?);
        }
        let settled = promise::all_settled(ctx, &cancellations)?;
        promise::await_value(ctx, task, Value::Object(settled), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let results = outcome?;
            let mut succeeded = true;
            for (index, result) in present_items(&results, "results.every")?.into_iter().enumerate() {
                if get(&result, "status", "result.status")?.is_str("rejected") {
                    succeeded = false;
                    break;
                }
                let latest = port_state(ctx, "useManagedOrchestrationStore")?;
                let errors = ctx.member(&latest, "actionErrorByTaskId", "actionErrorByTaskId")?;
                let id = ctx.member(&roots[index], "taskId", "cascadeRoots[index].taskId")?;
                if truthy(&at(ctx, &errors, &id, "actionErrorByTaskId[taskId]")?) && !plant::on("sa-subtask-action-error-ignored") {
                    succeeded = false;
                    break;
                }
            }
            let latest = port_state(ctx, "useManagedOrchestrationStore")?;
            if !succeeded {
                return Ok(Flow::Return(Value::Bool(false)));
            }
            let by_root = ctx.member(&latest, "taskIdsByRootId", "latest.taskIdsByRootId")?;
            let ids = or_else(at(ctx, &by_root, &root, "latest.taskIdsByRootId[rootSessionId]")?, || Ok(array(Vec::new())))?;
            for id in present_items(&ids, "taskIds.some")? {
                let by_id = ctx.member(&latest, "tasksById", "latest.tasksById")?;
                let item = at(ctx, &by_id, &id, "latest.tasksById[taskId]")?;
                if task_active(ctx, &item)? {
                    return Ok(Flow::Return(Value::Bool(false)));
                }
            }
            Ok(Flow::Return(Value::Bool(true)))
        })
    })
}

/// What `interruptCurrentOperationForSteeredSend` keeps across its awaits.
struct Interrupt {
    state: S,
    session: Value,
    directory: Value,
    parent_was_active: bool,
    parent_confirmed: Cell<bool>,
    watchdog: RefCell<Value>,
    timer: Rc<RefCell<Value>>,
    subtasks: Value,
}

/// The `catch (error)` and `finally` of the steered interrupt applied to a completion of its `try`.
fn interrupt_guarded(ctx: &mut Ctx<'_>, run: &Rc<Interrupt>, completion: Js<Flow>) -> Js<Flow> {
    if ctx.halted() {
        return completion;
    }
    let completion = match completion {
        Ok(Flow::Suspended) => return Ok(Flow::Suspended),
        Ok(flow) => Ok(flow),
        Err(thrown) => {
            if !run.parent_confirmed.get() && !plant::on("sa-guard-kept-on-failed-interrupt") {
                ctx.port("clearAbortGuard", std::slice::from_ref(&run.session))?;
            }
            Err(thrown)
        }
    };
    let timer = run.timer.borrow().clone();
    if !matches!(timer, Value::Undefined) {
        ctx.clear_timer(&timer)?;
    }
    completion
}

/// `interruptCurrentOperationForSteeredSend(sessionId, timeoutMs)`.
fn interrupt_steered(ctx: &mut Ctx<'_>, state: S, session: Value, timeout: Value) -> Js {
    spawn(ctx, move |ctx, task| {
        let timeout = if matches!(timeout, Value::Undefined) {
            Value::Number(STEERED_ABORT_TIMEOUT_MS)
        } else {
            timeout
        };
        if !truthy(&session) {
            return Ok(Flow::Return(Value::Undefined));
        }
        let directory = session_directory(ctx, &state, &session)?;
        let status = session_status(ctx, &state, &session, &directory)?;
        let subtasks = cancel_active_subtasks(ctx, session.clone())?;
        let parent_was_active = !opt_member(ctx, &status, "type", "status?.type")?.is_str("idle");
        if parent_was_active {
            post_abort_requested_mark(ctx, &state, &session, &directory)?;
            ctx.port("registerManualAbortGuard", &[session.clone(), directory.clone(), status])?;
        }
        let run = Rc::new(Interrupt {
            state,
            session,
            directory,
            parent_was_active,
            parent_confirmed: Cell::new(!parent_was_active),
            watchdog: RefCell::new(Value::Undefined),
            timer: Rc::new(RefCell::new(Value::Undefined)),
            subtasks,
        });
        let completion = interrupt_body(ctx, task, &run, timeout);
        interrupt_guarded(ctx, &run, completion)
    })
}

/// The steered interrupt's `try` block, up to its first await.
fn interrupt_body(ctx: &mut Ctx<'_>, task: &Obj, run: &Rc<Interrupt>, timeout: Value) -> Js<Flow> {
    let holder = run.timer.clone();
    let watchdog = promise::construct(ctx, move |ctx, _, reject_fn| {
        let callback = promise::closure(
            "",
            Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| ctx.call(&reject_fn, &[new_error(s("Session abort timed out"))], "reject")),
        );
        let handle = ctx.set_timer(&callback, &[], &timeout, false)?;
        *holder.borrow_mut() = handle;
        Ok(())
    })?;
    *run.watchdog.borrow_mut() = Value::Object(watchdog.clone());
    if !run.parent_was_active {
        return interrupt_subtasks(ctx, task, run);
    }
    let namespace = ctx.member(&sdk(&run.state)?, "session", "sdk().session")?;
    let abort = ctx.member(&namespace, "abort", "sdk().session.abort")?;
    let request = record(&[("sessionID", run.session.clone()), ("directory", run.directory.clone())]);
    let mut options = Props::default();
    options.set(s("throwOnError"), Value::Bool(true));
    let headers = ctx.port("abortSourceHeaders", &[Value::str("steered_send")])?;
    spread_into(ctx, &mut options, &headers, "abortSourceHeaders(\"steered_send\")")?;
    let aborted = ctx.call(&abort, &[request, object(options)], "sdk().session.abort")?;
    let raced = promise::race(ctx, &[aborted, Value::Object(watchdog)])?;
    let (resumed, again) = (run.clone(), task.clone());
    promise::await_value(ctx, task, Value::Object(raced), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let completion = (|| -> Js<Flow> {
            let result = outcome?;
            if !truthy(&ctx.member(&result, "data", "result.data")?) && !plant::on("sa-unconfirmed-abort-accepted") {
                return Err(new_error(s("OpenCode did not confirm the session abort")));
            }
            resumed.parent_confirmed.set(true);
            let message = latest_assistant_message(ctx, &resumed.state, &resumed.session, &resumed.directory)?;
            let reason = if plant::on("sa-steered-marked-manual") { "manual" } else { "steered" };
            mark_session_abort(ctx, &resumed.state, &resumed.session, reason, &message)?;
            force_idle_after_abort(ctx, &resumed.state, &resumed.session, &resumed.directory, false)?;
            interrupt_subtasks(ctx, &again, &resumed)
        })();
        interrupt_guarded(ctx, &resumed, completion)
    })
}

/// `if (!await Promise.race([subtaskCancellation, watchdog])) throw ...`, then the idle wait.
fn interrupt_subtasks(ctx: &mut Ctx<'_>, task: &Obj, run: &Rc<Interrupt>) -> Js<Flow> {
    let watchdog = run.watchdog.borrow().clone();
    let raced = promise::race(ctx, &[run.subtasks.clone(), watchdog])?;
    let (resumed, again) = (run.clone(), task.clone());
    promise::await_value(ctx, task, Value::Object(raced), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let completion = (|| -> Js<Flow> {
            if !truthy(&outcome?) {
                return Err(new_error(s("Managed subtask cancellation was not confirmed")));
            }
            if !resumed.parent_was_active || plant::on("sa-idle-wait-skipped") {
                return Ok(Flow::Return(Value::Undefined));
            }
            let waiting = wait_for_idle_after_interrupt(ctx, resumed.state.clone(), resumed.session.clone(), resumed.directory.clone())?;
            let watchdog = resumed.watchdog.borrow().clone();
            let raced = promise::race(ctx, &[waiting, watchdog])?;
            let last = resumed.clone();
            promise::await_value(ctx, &again, Value::Object(raced), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                let completion = outcome.map(|_| Flow::Return(Value::Undefined));
                interrupt_guarded(ctx, &last, completion)
            })
        })();
        interrupt_guarded(ctx, &resumed, completion)
    })
}

/// `interruptCurrentOperationForQueuedSend(sessionId)`.
fn interrupt_queued(ctx: &mut Ctx<'_>, state: S, session: Value) -> Js {
    spawn(ctx, move |ctx, task| {
        let interrupted = interrupt_steered(ctx, state, session, Value::Undefined)?;
        promise::await_value(ctx, task, interrupted, |_: &mut Ctx<'_>, outcome: Outcome| {
            outcome.map(|_| Flow::Return(Value::Undefined))
        })
    })
}

/// What `abortCurrentOperationConfirmed` keeps across its awaits.
struct Abort {
    state: S,
    session: Value,
    directory: Value,
    status: Value,
    parent_confirmed: Cell<bool>,
    timer: Rc<RefCell<Value>>,
    subtasks: Value,
}

/// `abortCurrentOperationConfirmed(sessionId, statusHint, timeoutMs, source)`.
fn abort_confirmed(ctx: &mut Ctx<'_>, state: S, session: Value, hint: Value, timeout: Value, source: Value) -> Js {
    spawn(ctx, move |ctx, task| {
        let timeout = if matches!(timeout, Value::Undefined) {
            Value::Number(ABORT_CONFIRM_TIMEOUT_MS)
        } else {
            timeout
        };
        if !truthy(&session) {
            return Ok(Flow::Return(Value::Bool(false)));
        }
        let directory = session_directory(ctx, &state, &session)?;
        let status = or_else(hint, || session_status(ctx, &state, &session, &directory))?;
        let ui = ui_state(ctx)?;
        let pending = ctx.member(&ui, "abortPendingSend", "getSessionUIStore().getState().abortPendingSend")?;
        if !pending.is_nullish() && !plant::on("sa-abort-pending-send-kept") {
            ctx.call(&pending, std::slice::from_ref(&session), "getSessionUIStore().getState().abortPendingSend")?;
        }
        let subtasks = cancel_active_subtasks(ctx, session.clone())?;
        let run = Rc::new(Abort {
            state,
            session,
            directory,
            status,
            parent_confirmed: Cell::new(false),
            timer: Rc::new(RefCell::new(Value::Undefined)),
            subtasks,
        });
        let completion = abort_body(ctx, task, &run, timeout, source);
        abort_guarded(ctx, &run, completion)
    })
}

/// The `catch (error)` (a toast through the dynamic import, `false`) and `finally` of the abort applied to a completion
/// of its `try`.
fn abort_guarded(ctx: &mut Ctx<'_>, run: &Rc<Abort>, completion: Js<Flow>) -> Js<Flow> {
    if ctx.halted() {
        return completion;
    }
    let completion = match completion {
        Ok(Flow::Suspended) => return Ok(Flow::Suspended),
        Ok(flow) => Ok(flow),
        Err(_) => (|| -> Js<Flow> {
            let confirmed = run.parent_confirmed.get();
            if !confirmed {
                ctx.port("clearAbortGuard", std::slice::from_ref(&run.session))?;
            }
            let ui = ui_state(ctx)?;
            let stopping = ctx.member(&ui, "clearSessionStopping", "getSessionUIStore().getState().clearSessionStopping")?;
            if !stopping.is_nullish() && !plant::on("sa-abort-stopping-kept") {
                ctx.call(
                    &stopping,
                    std::slice::from_ref(&run.session),
                    "getSessionUIStore().getState().clearSessionStopping",
                )?;
            }
            // void import("@/components/ui").then(({ toast }) => { toast.error(...) })
            let imported = ctx.port("import:@/components/ui", &[])?;
            let Some(imported) = promise::as_promise(&imported) else {
                return Err(ctx.refuse("import(\"@/components/ui\") answered no promise".into()));
            };
            let message = if confirmed != plant::on("sa-abort-toast-swapped") {
                "The parent session stopped, but some subtasks could not be confirmed stopped. Try Stop again."
            } else {
                "Couldn't stop the session \u{2014} it may still be running. Try again."
            };
            let _ = promise::then(
                ctx.jobs(),
                &imported,
                Some(Box::new(move |ctx: &mut Ctx<'_>, namespace: Value| {
                    let toast = ctx.member(&namespace, "toast", "({ toast })")?;
                    call_member(ctx, &toast, "error", &[Value::str(message)], "toast.error")?;
                    Ok(Value::Undefined)
                })),
                None,
            );
            Ok(Flow::Return(Value::Bool(false)))
        })(),
    };
    let timer = run.timer.borrow().clone();
    if !matches!(timer, Value::Undefined) {
        ctx.clear_timer(&timer)?;
    }
    completion
}

/// The abort's `try` block, up to its first await.
fn abort_body(ctx: &mut Ctx<'_>, task: &Obj, run: &Rc<Abort>, timeout: Value, source: Value) -> Js<Flow> {
    post_abort_requested_mark(ctx, &run.state, &run.session, &run.directory)?;
    ctx.port("registerManualAbortGuard", &[run.session.clone(), run.directory.clone(), run.status.clone()])?;
    let holder = run.timer.clone();
    let watchdog = promise::construct(ctx, move |ctx, _, reject_fn| {
        let callback = promise::closure(
            "",
            Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| ctx.call(&reject_fn, &[new_error(s("Session abort timed out"))], "reject")),
        );
        let handle = ctx.set_timer(&callback, &[], &timeout, false)?;
        *holder.borrow_mut() = handle;
        Ok(())
    })?;
    let namespace = ctx.member(&sdk(&run.state)?, "session", "sdk().session")?;
    let abort = ctx.member(&namespace, "abort", "sdk().session.abort")?;
    let request = record(&[("sessionID", run.session.clone()), ("directory", run.directory.clone())]);
    let mut options = Props::default();
    options.set(s("throwOnError"), Value::Bool(true));
    let headers = ctx.port("abortSourceHeaders", &[source])?;
    spread_into(ctx, &mut options, &headers, "abortSourceHeaders(source)")?;
    let aborted = ctx.call(&abort, &[request, object(options)], "sdk().session.abort")?;
    let watchdog = Value::Object(watchdog);
    let raced = promise::race(ctx, &[aborted, watchdog.clone()])?;
    let (resumed, again) = (run.clone(), task.clone());
    promise::await_value(ctx, task, Value::Object(raced), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let completion = (|| -> Js<Flow> {
            let result = outcome?;
            if !truthy(&ctx.member(&result, "data", "result.data")?) {
                return Err(new_error(s("OpenCode did not confirm the session abort")));
            }
            resumed.parent_confirmed.set(true);
            let message = latest_assistant_message(ctx, &resumed.state, &resumed.session, &resumed.directory)?;
            mark_session_abort(ctx, &resumed.state, &resumed.session, "manual", &message)?;
            if !plant::on("sa-abort-turn-completion-kept") {
                let ui = ui_state(ctx)?;
                call_member(
                    ctx,
                    &ui,
                    "clearSessionTurnCompletion",
                    std::slice::from_ref(&resumed.session),
                    "clearSessionTurnCompletion",
                )?;
            }
            let from_retry = opt_member(ctx, &resumed.status, "type", "status?.type")?.is_str("retry") && !plant::on("sa-abort-retry-not-idled");
            force_idle_after_abort(ctx, &resumed.state, &resumed.session, &resumed.directory, from_retry)?;
            let raced = promise::race(ctx, &[resumed.subtasks.clone(), watchdog])?;
            let last = resumed.clone();
            promise::await_value(ctx, &again, Value::Object(raced), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                let completion = (|| -> Js<Flow> {
                    if !truthy(&outcome?) {
                        return Err(new_error(s("Managed subtask cancellation was not confirmed")));
                    }
                    Ok(Flow::Return(Value::Bool(true)))
                })();
                abort_guarded(ctx, &last, completion)
            })
        })();
        abort_guarded(ctx, &resumed, completion)
    })
}

/// `abortCurrentOperation(sessionId, source)`.
fn abort_current(ctx: &mut Ctx<'_>, state: S, session: Value, source: Value) -> Js {
    spawn(ctx, move |ctx, task| {
        let confirmed = abort_confirmed(ctx, state, session, Value::Undefined, Value::Undefined, source)?;
        promise::await_value(ctx, task, confirmed, |_: &mut Ctx<'_>, outcome: Outcome| {
            outcome.map(|_| Flow::Return(Value::Undefined))
        })
    })
}

/// `beginQueuedSendInterrupt(sessionId, timeoutMs)`: the gate (`Promise.all([...]).then(() => undefined)`, its early
/// rejection handled) and the arrow that hands it out.
fn begin_queued_interrupt(ctx: &mut Ctx<'_>, state: S, session: Value, timeout: Value) -> Js {
    let timeout = if matches!(timeout, Value::Undefined) {
        Value::Number(STEERED_ABORT_TIMEOUT_MS)
    } else {
        timeout
    };
    let connection = wait_for_connection(ctx, Value::Undefined)?;
    let interrupt = interrupt_steered(ctx, state.clone(), session, timeout)?;
    let all = promise::all(ctx, &[connection, interrupt])?;
    let gate = promise::then(
        ctx.jobs(),
        &all,
        Some(Box::new(|_: &mut Ctx<'_>, settled: Value| {
            Ok(if plant::on("sa-queued-gate-keeps-results") {
                settled
            } else {
                Value::Undefined
            })
        })),
        None,
    );
    let _ = promise::catch(ctx.jobs(), &gate, Box::new(|_: &mut Ctx<'_>, _: Value| Ok(Value::Undefined)));
    let gate = Value::Object(gate);
    hand(ctx, &state, "", Rc::new(move |_: &mut Ctx<'_>, _: &[Value]| Ok(gate.clone())))
}

/// The executor the module hands the abort guard while it loads.
fn abort_executor(ctx: &mut Ctx<'_>, state: S, args: Vec<Value>) -> Js {
    spawn(ctx, move |ctx, task| {
        let sdk = state.sdk.borrow().clone();
        if !truthy(&sdk) {
            return Ok(Flow::Return(Value::Undefined));
        }
        let session = arg(&args, 0);
        let directory = or_falsy(arg(&args, 1), || session_directory(ctx, &state, &session))?;
        let live = ctx.port("getSyncLiveQuestionCountAnyDirectory", std::slice::from_ref(&session))?;
        if less_than(&Value::Number(0.0), &live)? {
            return Ok(Flow::Return(Value::Undefined));
        }
        post_abort_requested_mark(ctx, &state, &session, &directory)?;
        let sdk = state.sdk.borrow().clone();
        let namespace = ctx.member(&sdk, "session", "_sdk.session")?;
        let abort = ctx.member(&namespace, "abort", "_sdk.session.abort")?;
        let request = record(&[("sessionID", session), ("directory", directory)]);
        let headers = ctx.port("abortSourceHeaders", &[Value::str("abort_guard")])?;
        let aborted = ctx.call(&abort, &[request, headers], "_sdk.session.abort")?;
        promise::await_value(ctx, task, aborted, |_: &mut Ctx<'_>, outcome: Outcome| {
            outcome.map(|_| Flow::Return(Value::Undefined))
        })
    })
}

// ---------------------------------------------------------------- permissions and questions

/// `resolveDirectoryForBlockingRequest(type, sessionId, requestId)`.
fn blocking_request_directory(ctx: &mut Ctx<'_>, state: &S, permission: bool, session: &Value, request: &Value) -> Js {
    let stores = state.child_stores();
    if !truthy(&stores) || !truthy(request) {
        return Ok(Value::Null);
    }
    for (directory, store) in children(ctx, &stores)? {
        let current = state_of(ctx, &store)?;
        let requests = if permission {
            ctx.member(&current, "permission", "state.permission")?
        } else {
            ctx.member(&current, "question", "state.question")?
        };
        for list in object_values(ctx, &requests, "requestMap")? {
            if list.is_nullish() {
                continue;
            }
            for item in present_items(&list, "requests.some")? {
                if strict_equals(&ctx.member(&item, "id", "request.id")?, request) {
                    return Ok(directory);
                }
            }
        }
    }
    let ui = ui_state(ctx)?;
    let directory = call_member(ctx, &ui, "getDirectoryForSession", std::slice::from_ref(session), "getDirectoryForSession")?;
    if truthy(&directory) {
        return Ok(directory);
    }
    for (directory, store) in children(ctx, &stores)? {
        let current = state_of(ctx, &store)?;
        let mut known = false;
        for item in present_items(&ctx.member(&current, "session", "state.session")?, "state.session.some")? {
            if strict_equals(&ctx.member(&item, "id", "session.id")?, session) {
                known = true;
                break;
            }
        }
        if !known {
            known = has_own(&ctx.member(&current, "message", "state.message")?, session, "state.message")?;
        }
        for key in ["session_status", "permission", "question"] {
            if known {
                break;
            }
            let held = or_else(ctx.member(&current, key, "state")?, || Ok(record(&[])))?;
            known = has_own(&held, session, key)?;
        }
        if known {
            return Ok(directory);
        }
    }
    Ok(Value::Null)
}

/// `getSessionReplyClient(sessionId)`.
fn session_reply_client(ctx: &mut Ctx<'_>, state: &S, session: &Value) -> Js {
    let directory = if truthy(session) {
        let ui = ui_state(ctx)?;
        call_member(ctx, &ui, "getDirectoryForSession", std::slice::from_ref(session), "getDirectoryForSession")?
    } else {
        Value::Null
    };
    if truthy(&directory) {
        return scoped_client(ctx, &directory);
    }
    sdk(state)
}

/// `getRequestReplyClient(type, sessionId, requestId)`.
fn request_reply_client(ctx: &mut Ctx<'_>, state: &S, permission: bool, session: &Value, request: &Value) -> Js {
    let directory = blocking_request_directory(ctx, state, permission, session, request)?;
    if truthy(&directory) {
        return scoped_client(ctx, &directory);
    }
    session_reply_client(ctx, state, session)
}

/// `getQuestionReplyTarget(sessionId, requestId)`: the client and the directory.
fn question_reply_target(ctx: &mut Ctx<'_>, state: &S, session: &Value, request: &Value) -> Js<(Value, Value)> {
    let directory = blocking_request_directory(ctx, state, false, session, request)?;
    let directory = or_falsy(directory, || session_directory(ctx, state, session))?;
    let directory = or_falsy(directory, || dir(ctx, state))?;
    let client = if truthy(&directory) { scoped_client(ctx, &directory)? } else { sdk(state)? };
    Ok((client, directory))
}

/// `{ requestID, ...rest, ...(directory ? { directory } : {}) }`.
fn with_directory(mut members: Vec<(&str, Value)>, directory: &Value) -> Value {
    if truthy(directory) && !plant::on("sa-reply-directory-dropped") {
        members.push(("directory", directory.clone()));
    }
    record(&members)
}

/// `respondToPermission(sessionId, requestId, response)` and `dismissPermission(sessionId, requestId)` (`reply`
/// `"reject"`, its own failure text).
fn reply_to_permission(ctx: &mut Ctx<'_>, state: S, session: Value, request: Value, reply: Value, failure: &'static str) -> Js {
    spawn(ctx, move |ctx, task| {
        let connected = wait_for_connection(ctx, Value::Undefined)?;
        let resumed = task.clone();
        promise::await_value(ctx, task, connected, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            outcome?;
            let directory = blocking_request_directory(ctx, &state, true, &session, &request)?;
            let directory = or_falsy(directory, || session_directory(ctx, &state, &session))?;
            let directory = or_falsy(directory, || dir(ctx, &state))?;
            let client = request_reply_client(ctx, &state, true, &session, &request)?;
            let namespace = ctx.member(&client, "permission", "client.permission")?;
            let send = ctx.member(&namespace, "reply", "client.permission.reply")?;
            let body = with_directory(vec![("requestID", request), ("reply", reply)], &directory);
            let answer = ctx.call(&send, &[body], "client.permission.reply")?;
            promise::await_value(ctx, &resumed, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                let result = outcome?;
                if !truthy(&ctx.member(&result, "data", "result.data")?) {
                    return Err(new_error(s(failure)));
                }
                Ok(Flow::Return(Value::Undefined))
            })
        })
    })
}

/// `clearConfirmedQuestion(directory, sessionId, requestId)`.
fn clear_confirmed_question(ctx: &mut Ctx<'_>, state: &S, directory: &Value, session: &Value, request: &Value) -> Js<()> {
    let store = if truthy(directory) { child(ctx, state, directory)? } else { Value::Undefined };
    if !truthy(&store) || plant::on("sa-question-card-kept") {
        return Ok(());
    }
    let (session, request) = (session.clone(), request.clone());
    let updater = hand(
        ctx,
        state,
        "",
        Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
            let current = arg(args, 0);
            let question_map = ctx.member(&current, "question", "state.question")?;
            let questions = at(ctx, &question_map, &session, "state.question[sessionId]")?;
            let mut held = false;
            if !questions.is_nullish() {
                for item in present_items(&questions, "questions.some")? {
                    if strict_equals(&ctx.member(&item, "id", "question.id")?, &request) {
                        held = true;
                        break;
                    }
                }
            }
            if !held {
                return Ok(current);
            }
            let mut kept = Vec::new();
            for item in present_items(&questions, "questions.filter")? {
                if !strict_equals(&ctx.member(&item, "id", "question.id")?, &request) {
                    kept.push(item);
                }
            }
            let mut props = Props::default();
            let question_map = ctx.member(&current, "question", "state.question")?;
            spread_into(ctx, &mut props, &question_map, "state.question")?;
            props.set(to_property_key(&session)?, array(kept));
            Ok(record(&[("question", object(props))]))
        }),
    )?;
    call_member(ctx, &store, "setState", &[updater], "store.setState")?;
    Ok(())
}

/// `new QuestionOrphanedError(sessionId, requestId)`: its fields defined first, then `name` written in the constructor.
fn question_orphaned_error(session: &Value, request: &Value) -> Value {
    let mut props = Props::default();
    props.set(s("sessionId"), session.clone());
    props.set(s("requestId"), request.clone());
    props.set(s("name"), Value::str("QuestionOrphanedError"));
    Value::Object(Obj::new(
        Kind::Error {
            class: s("QuestionOrphanedError"),
            name: s("QuestionOrphanedError"),
            message: s("This question's turn already stopped"),
            cause: None,
        },
        props,
    ))
}

/// `discardOrphanedQuestion(sessionId, requestId)`.
fn discard_orphaned_question(ctx: &mut Ctx<'_>, state: S, session: Value, request: Value) -> Js {
    spawn(ctx, move |ctx, task| {
        let (client, directory) = question_reply_target(ctx, &state, &session, &request)?;
        let started = (|| -> Js {
            let namespace = ctx.member(&client, "question", "client.question")?;
            let reject = ctx.member(&namespace, "reject", "client.question.reject")?;
            let body = with_directory(vec![("requestID", request.clone())], &directory);
            ctx.call(&reject, &[body], "client.question.reject")
        })();
        let finish = move |ctx: &mut Ctx<'_>, outcome: Outcome| -> Js<Flow> {
            if let Err(thrown) = outcome
                && ctx.halted()
            {
                return Err(thrown);
            }
            clear_confirmed_question(ctx, &state, &directory, &session, &request)?;
            Ok(Flow::Return(Value::Undefined))
        };
        match started {
            Err(thrown) => finish(ctx, Err(thrown)),
            Ok(answer) => promise::await_value(ctx, task, answer, finish),
        }
    })
}

/// `respondToQuestion(sessionId, requestId, answers)` (`answers` given) and `rejectQuestion(sessionId, requestId)`.
fn answer_question(ctx: &mut Ctx<'_>, state: S, session: Value, request: Value, answers: Option<Value>) -> Js {
    spawn(ctx, move |ctx, task| {
        let (client, directory) = question_reply_target(ctx, &state, &session, &request)?;
        let started_at = ctx.performance_now()?;
        let reply = answers.is_some();
        let started = (|| -> Js {
            let namespace = ctx.member(&client, "question", "client.question")?;
            let method = if reply { "reply" } else { "reject" };
            let send = ctx.member(&namespace, method, "client.question.reply")?;
            let mut members = vec![("requestID", request.clone())];
            if let Some(answers) = &answers {
                members.push(("answers", answers.clone()));
            }
            let body = with_directory(members, &directory);
            ctx.call(&send, &[body], "client.question.reply")
        })();
        // finally { const elapsed = Math.round(performance.now() - startedAt); ... console.warn }
        let finish = move |ctx: &mut Ctx<'_>, completion: Js<Flow>| -> Js<Flow> {
            if ctx.halted() {
                return completion;
            }
            let now = ctx.performance_now()?;
            minus(&now, &started_at)?;
            completion
        };
        let answer = match started {
            Ok(answer) => answer,
            Err(thrown) => return finish(ctx, Err(thrown)),
        };
        promise::await_value(ctx, task, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let completion = (|| -> Js<Flow> {
                let result = outcome?;
                if reply {
                    let failure = ctx.member(&result, "error", "result.error")?;
                    if truthy(&ctx.port("isQuestionOrphanedError", &[failure])?) {
                        return Err(question_orphaned_error(&session, &request));
                    }
                }
                if !truthy(&ctx.member(&result, "data", "result.data")?) {
                    let text = if reply { "Question reply failed" } else { "Question rejection failed" };
                    return Err(new_error(s(text)));
                }
                clear_confirmed_question(ctx, &state, &directory, &session, &request)?;
                Ok(Flow::Return(Value::Undefined))
            })();
            finish(ctx, completion)
        })
    })
}

// ---------------------------------------------------------------- revert labels and fork

/// `translate(key, params)`.
fn translate(ctx: &mut Ctx<'_>, key: &str) -> Js {
    let i18n = port_state(ctx, "useI18nStore")?;
    let dictionary = ctx.member(&i18n, "dictionary", "useI18nStore.getState().dictionary")?;
    ctx.port("formatMessage", &[dictionary, Value::str(key), Value::Undefined])
}

/// `isRevertErrorCode(error, code)`.
fn is_revert_error_code(ctx: &mut Ctx<'_>, error: &Value, code: &str) -> Js<bool> {
    Ok(truthy(error) && type_of(error) == "object" && ctx.member(error, "code", "error.code")?.is_str(code))
}

/// `revertForkFallbackLabel(error)`.
fn revert_fork_fallback_label(ctx: &mut Ctx<'_>, error: &Value) -> Js {
    let fallback = is_revert_error_code(ctx, error, "mutation_cancellation_failed")?
        || (!plant::on("sa-unconfirmed-termination-unlabelled") && is_revert_error_code(ctx, error, "mutation_termination_unconfirmed")?);
    if fallback {
        translate(ctx, "chat.sessionChanges.action.forkAndEdit")
    } else {
        Ok(Value::Null)
    }
}

/// `forkFromMessage(sessionId, messageId)`.
fn fork_from_message(ctx: &mut Ctx<'_>, state: S, session: Value, message: Value) -> Js {
    spawn(ctx, move |ctx, task| {
        let expected = ctx.port("getRetentionNavigationRevision", &[])?;
        let directory = session_directory(ctx, &state, &session)?;
        let store = directory_store(ctx, &state, &directory)?;
        let current = state_of(ctx, &store)?;
        let part_map = ctx.member(&current, "part", "state.part")?;
        let parts = or_else(at(ctx, &part_map, &message, "state.part[messageId]")?, || Ok(array(Vec::new())))?;
        let message_map = ctx.member(&current, "message", "state.message")?;
        let messages = or_else(at(ctx, &message_map, &session, "state.message[sessionId]")?, || Ok(array(Vec::new())))?;
        let mut source = Value::Undefined;
        for item in iterate(&messages, "messages.find")? {
            if strict_equals(&ctx.member(&item, "id", "message.id")?, &message) {
                source = item;
                break;
            }
        }
        let restore = !opt_member(ctx, &source, "role", "sourceMessage?.role")?.is_str("assistant") || plant::on("sa-fork-restores-assistant");
        let text = if restore { restorable_text(ctx, &parts)? } else { s("") };
        let namespace = ctx.member(&sdk(&state)?, "session", "sdk().session")?;
        let fork = ctx.member(&namespace, "fork", "sdk().session.fork")?;
        let request = record(&[("sessionID", session), ("directory", directory.clone()), ("messageID", message)]);
        let answer = ctx.call(&fork, &[request], "sdk().session.fork")?;
        promise::await_value(ctx, task, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let result = outcome?;
            let data = ctx.member(&result, "data", "result.data")?;
            let forked = ctx.port("decodeDisplaySession", &[data])?;
            if !truthy(&forked) {
                return Ok(Flow::Return(Value::Undefined));
            }
            let current = state_of(ctx, &store)?;
            let sessions = Obj::array(iterate(&ctx.member(&current, "session", "current.session")?, "current.session")?);
            let list = Value::Object(sessions.clone());
            let id = ctx.member(&forked, "id", "forkedSession.id")?;
            let key = by_id(ctx, &state)?;
            let found = binary(ctx, "search", &[list.clone(), id, key])?;
            if !truthy(&ctx.member(&found, "found", "searchResult.found")?) {
                let index = ctx.member(&found, "index", "searchResult.index")?;
                splice(&sessions, &index, 0, Some(forked.clone()))?;
                call_member(ctx, &store, "setState", &[record(&[("session", list)])], "store.setState")?;
            }
            let ui = ui_state(ctx)?;
            let select = ctx.member(&ui, "setCurrentSession", "setCurrentSession")?;
            let id = ctx.member(&forked, "id", "forkedSession.id")?;
            let restored = forked.clone();
            let on_applied = hand(
                ctx,
                &state,
                "onApplied",
                Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
                    if restore {
                        let id = ctx.member(&restored, "id", "forkedSession.id")?;
                        restore_user_message_input(ctx, &id, &parts, &text)?;
                    }
                    Ok(Value::Undefined)
                }),
            )?;
            let options = record(&[("expectedNavigationRevision", expected), ("onApplied", on_applied)]);
            ctx.call(&select, &[id, directory, options], "setCurrentSession")?;
            Ok(Flow::Return(Value::Undefined))
        })
    })
}

// ---------------------------------------------------------------- the unit

/// The module: its shared state.
pub struct SessionActions {
    state: S,
}

impl SessionActions {
    /// An export's call.
    fn export(state: &S, ctx: &mut Ctx<'_>, name: &str, args: &[Value]) -> Js {
        let state = state.clone();
        let first = arg(args, 0);
        match name {
            "setSessionArchiveTimingForTests" => {
                let timing = if truthy(&first) && !plant::on("sa-timing-overrides-ignored") {
                    let mut props = Props::default();
                    crate::js::spread_into(&mut props, &state.default_timing);
                    spread_into(ctx, &mut props, &first, "overrides")?;
                    object(props)
                } else {
                    state.default_timing.clone()
                };
                *state.archive_timing.borrow_mut() = timing;
                Ok(Value::Undefined)
            }
            "setActionRefs" => {
                *state.sdk.borrow_mut() = first;
                *state.child_stores.borrow_mut() = arg(args, 1);
                *state.get_directory.borrow_mut() = arg(args, 2);
                Ok(Value::Undefined)
            }
            "clearActionRefs" => {
                if !strict_equals(&state.child_stores(), &first) {
                    return Ok(Value::Bool(false));
                }
                *state.sdk.borrow_mut() = Value::Null;
                *state.child_stores.borrow_mut() = Value::Null;
                *state.get_directory.borrow_mut() = Value::Undefined;
                *state.optimistic_add.borrow_mut() = Value::Null;
                *state.optimistic_remove.borrow_mut() = Value::Null;
                if let Value::Object(owners) = &state.failed_owners
                    && let Kind::Map(entries) = &mut owners.borrow_mut().kind
                {
                    entries.clear();
                }
                Ok(Value::Bool(true))
            }
            "setOptimisticRefs" => {
                *state.optimistic_add.borrow_mut() = first;
                *state.optimistic_remove.borrow_mut() = arg(args, 1);
                Ok(Value::Undefined)
            }
            "waitForConnectionOrThrow" => wait_for_connection(ctx, first),
            "assertSessionRevertMutationAllowed" => assert_revert_mutation_allowed(ctx, &state, args),
            "getSessionIdsWithDescendants" => Ok(array(bulk::ids_with_descendants(ctx, &state, &first)?)),
            "consumeLastCreateSessionError" => {
                let taken = state.last_create_error.borrow().clone();
                if !plant::on("sa-create-error-not-consumed") {
                    *state.last_create_error.borrow_mut() = Value::Null;
                }
                Ok(taken)
            }
            "createSessionCreateError" => sdk_mutation_error(ctx, "session.create", &first, &arg(args, 1)),
            "isTransientSessionCreateError" => ctx.port("isSafeCreationRestart", &[first]),
            "createSession" => create_session(ctx, state, args.to_vec()),
            "createSessionRecord" => create_session_record(ctx, state, args.to_vec()),
            "deleteSessions" => bulk::delete_sessions(ctx, state, first),
            "deleteSessionInDirectory" => bulk::delete_session_in_directory(ctx, state, first, arg(args, 1)),
            "archiveSessions" => bulk::archive_sessions(ctx, state, first),
            "unarchiveSessions" => bulk::unarchive_sessions(ctx, state, first),
            "updateSessionTitle" => update_session_title(ctx, state, args.to_vec()),
            "shareSession" => share_session(ctx, state, first, "share"),
            "unshareSession" => share_session(ctx, state, first, "unshare"),
            "abortCurrentOperationConfirmed" => abort_confirmed(ctx, state, first, arg(args, 1), arg(args, 2), arg(args, 3)),
            "abortCurrentOperation" => abort_current(ctx, state, first, arg(args, 1)),
            "interruptCurrentOperationForQueuedSend" => interrupt_queued(ctx, state, first),
            "interruptCurrentOperationForSteeredSend" => interrupt_steered(ctx, state, first, arg(args, 1)),
            "beginQueuedSendInterrupt" => begin_queued_interrupt(ctx, state, first, arg(args, 1)),
            "respondToPermission" => reply_to_permission(ctx, state, first, arg(args, 1), arg(args, 2), "Permission reply failed"),
            "dismissPermission" => reply_to_permission(ctx, state, first, arg(args, 1), Value::str("reject"), "Permission dismissal failed"),
            "discardOrphanedQuestion" => discard_orphaned_question(ctx, state, first, arg(args, 1)),
            "respondToQuestion" => answer_question(ctx, state, first, arg(args, 1), Some(arg(args, 2))),
            "rejectQuestion" => answer_question(ctx, state, first, arg(args, 1), None),
            "revertForkFallbackLabel" => revert_fork_fallback_label(ctx, &first),
            "forkFromMessage" => fork_from_message(ctx, state, first, arg(args, 1)),
            _ => Err(ctx.refuse(format!("{name} of session actions, which no recorded case calls, is not ported"))),
        }
    }
}

impl StoreFamily for SessionActions {
    const STORE: &'static str = "";
    const HAS_STORE: bool = false;
    const EXPORTS: &'static [&'static str] = EXPORTS;
    const BINDINGS: &'static [&'static str] = BINDINGS;
    const LET_BINDINGS: &'static [&'static str] = &["sessionArchiveTiming", "revertTransactionVersion", "lastCreateSessionError"];
    const LOADS_THROUGH_PORTS: bool = true;

    fn load(_core: &mut Core) -> Self {
        SessionActions { state: Rc::new(State::load()) }
    }

    /// `setAbortGuardExecutor(async (sessionId, directory) => { ... })` while the module loads.
    fn loaded(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        let executor = unit.core.hand_to_port_at_load(ABORT_EXECUTOR, "abortExecutor");
        ctx.port("setAbortGuardExecutor", &[executor])?;
        Ok(())
    }

    fn bindings(&self) -> Vec<Value> {
        let state = &self.state;
        vec![
            state.archive_timing(),
            state.revert_version.borrow().clone(),
            state.in_flight.clone(),
            state.failed_owners.clone(),
            state.last_create_error.borrow().clone(),
        ]
    }

    fn assign(&mut self, name: &str, value: Value) {
        let state = &self.state;
        match name {
            "sessionArchiveTiming" => *state.archive_timing.borrow_mut() = value,
            "revertTransactionVersion" => *state.revert_version.borrow_mut() = value,
            "lastCreateSessionError" => *state.last_create_error.borrow_mut() = value,
            _ => {}
        }
    }

    /// The unit runs re-entrantly only (`run_detached`): a `Shared` unit never calls this.
    fn run(_unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, _callable: &Callable, _args: &[Value]) -> Js {
        Err(ctx.refuse("session actions' unit runs re-entrantly only".into()))
    }

    /// The module's code holds no borrow of the unit (its state is the shared cell), so a test's input nested in one
    /// of its port calls (a `setState` updater, `Binary`'s key function, `onApplied`) reaches the same unit.
    const REENTRANT: bool = true;

    fn run_detached(handle: &Handle<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let Some(unit) = handle.upgrade() else {
            return Err(ctx.refuse("session actions' unit is gone".into()));
        };
        let state = unit.borrow().family.state.clone();
        match callable {
            Callable::Export(name) => Self::export(&state, ctx, name, args),
            Callable::Handed("abortExecutor", _) => abort_executor(ctx, state, args.to_vec()),
            Callable::Handed("closure" | "onApplied", captures) => ctx.call(&captures[0], args, "callback"),
            _ => Err(ctx.refuse("a function of session actions' module that is not ported".into())),
        }
    }

    fn bind(&mut self, handle: Handle<Self>) {
        *self.state.handle.borrow_mut() = handle;
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Shared::<SessionActions>::load())
}
