//! `packages/ui/src/sync/session-ui-store.ts` (family `session-ui-store`, package C34): the session UI store, its
//! zustand store `useSessionUIStore` (the selection, the drafts, the plan and completion indicators, the pending send
//! aborts) and the module's two Maps of completion timers.
//!
//! The module loads through its ports (`loaded`): the storage it reads its drafts and plan state from, the stale
//! Cursor prewarm cleanup, the store handed `setSessionUIStoreRef`, the two selection readers handed
//! `setRetentionSelectionReader` (by their load labels) and its own store listener, which it subscribes before the
//! recorder subscribes its own (`Core::subscribe_module`): a change of the selection or of the draft's openness calls
//! `retentionNavigationChanged` before the `notify` effect.
//!
//! The unit is re-entrant (`REENTRANT`): the retention service, `optimisticSend` and the child stores call back into
//! the store while its own call runs, so the family's code borrows the unit only between port calls. Every function
//! the store hands a port (the selection callbacks, `completePromotion`, `optimisticSend`'s callbacks, a child store's
//! updater, a timer's callback) is made the unit's own (`hand`), so a callback input reaches it.
//!
//! This file holds the unit, its state, the pending send aborts, the stopping marks, the plan and completion
//! indicators and their timers, and the retirement of a deleted session; `session_ui_store_drafts.rs` the session
//! switches and the drafts; `session_ui_store_send.rs` the sends. Every helper the module imports is a port, except
//! `waitForCreationStep` (the map leaves it out: `session_creation::wait_for_creation_step`). An `AbortController` the
//! store makes is an object of that class whose signal the unit keeps (`controllers`). No site is engine-dependent (no
//! `.finally`); `console.warn` and `console.error` are no observable. The actions no recorded case reaches refuse.

use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Native, Obj, Props, Proto, Str, Value, get, iterate, json_stringify, s, strict_equals, string, truthy, type_of};
use crate::plant;
use crate::promise;
use crate::signal;

use super::arg;
use super::session_actions::{array, call_member, object, opt_member, port_state};
use super::session_ui_store_drafts as drafts;
use super::session_ui_store_send as send;
use super::store::{
    Callable, Core, Handle, Shared, StoreFamily, Unit, copy_map, copy_set, detached_state, map_delete, map_entries, map_get, map_has, map_set, new_map,
    new_set, record, set_add, set_delete, set_detached, set_has, with_unit,
};

/// The module's function exports, the store first.
pub const EXPORTS: &[&str] = &["useSessionUIStore", "buildPlanModeSyntheticInstruction", "restoreLiveConfigForSelectedDraft"];

/// The module port exports the store calls, as the port map lists them.
pub const PORTS: &[&str] = &[
    "formatMessage",
    "useI18nStore",
    "selectRetentionSession",
    "setRetentionSelectionReader",
    "retentionNavigationChanged",
    "invalidateRetentionSession",
    "getRetentionNavigationRevision",
    "RetentionRequestError",
    "toast",
    "beginCreationAttempt",
    "forgetCreationAttempt",
    "updateFailedCreationAttempt",
    "markCreationTiming",
    "SESSION_CREATION_DEADLINE_MS",
    "updateCreationAttempt",
    "useSessionCreationStore",
    "opencodeClient",
    "useConfigStore",
    "useGlobalSessionsStore",
    "useProjectsStore",
    "useDirectoryStore",
    "useSessionFoldersStore",
    "useMessageQueueStore",
    "useProviderRecoveryStore",
    "useSessionPlanFileStore",
    "getSafeStorage",
    "attachRelatedSubagentContextUsage",
    "getProviderContextUsageFromMessages",
    "getSubagentContextUsageForSession",
    "markPendingUserSendAnimation",
    "flattenAssistantTextParts",
    "EXECUTION_FORK_META_TEXT",
    "isSyntheticPart",
    "waitForWorktreeBootstrapForSend",
    "createPendingDraftWorktreeRequest",
    "hasPendingDraftWorktreeRequest",
    "rejectPendingDraftWorktreeRequest",
    "resolvePendingDraftWorktreeRequest",
    "waitForPendingDraftWorktreeRequest",
    "ensureManagedBranchTarget",
    "getAuthPrincipal",
    "normalizeManagedBranchName",
    "resolveProjectForSessionDirectory",
    "streamDebugMark",
    "isUserVisibleSessionRecord",
    "assertPdfAttachmentsSupported",
    "hasExplicitDraftModelIntent",
    "normalizeNewChatSendConfig",
    "normalizeSendConfigModelProvenance",
    "resolveDraftSendSelection",
    "resolveSessionSendConfig",
    "getSyncSessions",
    "getSyncMessages",
    "getSyncParts",
    "getSyncQuestions",
    "getSyncSessionStatus",
    "getDirectoryState",
    "getSyncSessionDirectoryAnyDirectory",
    "setSessionUIStoreRef",
    "assertSessionPlanSelectionReady",
    "getAllSyncSessions",
    "getSyncChildStores",
    "markSessionsViewed",
    "acknowledgeSessionCompletions",
    "setActiveSession",
    "isQuestionOrphaned",
    "createSession",
    "createSessionRecord",
    "deleteSession",
    "deleteSessions",
    "archiveSession",
    "archiveSessions",
    "unarchiveSession",
    "unarchiveSessions",
    "updateSessionTitle",
    "shareSession",
    "unshareSession",
    "abortCurrentOperation",
    "assertSessionRevertMutationAllowed",
    "rejectQuestion",
    "discardOrphanedQuestion",
    "optimisticSend",
    "refetchSessionMessages",
    "getSessionIdsWithDescendants",
    "consumeLastCreateSessionError",
    "getAttachmentMutationRevision",
    "useInputStore",
    "getDraftComposerTargetKey",
    "useSelectionStore",
    "useViewportStore",
    "findMessageIndex",
    "insertMessageChronologically",
    "useSessionWorktreeStore",
    "getAttachedSessionDirectory",
    "resolveLatestUserChoiceFromMessages",
    "resolveSubtaskAgentFromMessages",
    "nextPlanIndicatorEntry",
    "clearLegacyNewDraftInput",
    "createDraftId",
    "persistDrafts",
    "readPersistedDrafts",
    "removePersistedDraftInput",
];

/// The module state bindings the port map names.
pub const BINDINGS: &[&str] = &["pendingSessionCompletionTimers", "pendingPlanCompletionTimers"];

/// The store's actions, in the order the state's object literal makes them.
const ACTIONS: &[&str] = &[
    "claimPendingSendAbort",
    "promotePendingSendAbort",
    "abortPendingSend",
    "clearPendingSendAbort",
    "hasPendingSendAbort",
    "markSessionStopping",
    "clearSessionStopping",
    "getStarterAssistantMessage",
    "clearStarterAssistantPendingContext",
    "setCurrentSession",
    "invalidateSessionSelection",
    "openNewSessionDraft",
    "selectNewSessionDraft",
    "updateNewSessionDraftText",
    "updateNewSessionDraftAttachmentCount",
    "deleteNewSessionDraft",
    "closeNewSessionDraft",
    "promoteDraftToSession",
    "setNewSessionDraftTarget",
    "updateNewSessionDraftSendConfig",
    "setDraftPreserveDirectoryOverride",
    "acknowledgeSessionAbort",
    "clearAbortPrompt",
    "armAbortPrompt",
    "clearError",
    "markSessionAsDevRyanCreated",
    "isDevRyanCreatedSession",
    "getContextUsageForSession",
    "initializeNewDevRyanSession",
    "setWorktreeMetadata",
    "overrideNewSessionDraftTarget",
    "resolvePendingDraftWorktreeTarget",
    "setDraftBootstrapPendingDirectory",
    "setPendingDraftWorktreeRequest",
    "getWorktreeMetadata",
    "sendMessage",
    "sendMessageToSession",
    "createSession",
    "deleteSession",
    "deleteSessions",
    "archiveSession",
    "archiveSessions",
    "unarchiveSession",
    "unarchiveSessions",
    "updateSessionTitle",
    "shareSession",
    "unshareSession",
    "revertToMessage",
    "undoSession",
    "handleSlashUndo",
    "handleSlashRedo",
    "forkFromMessage",
    "createSessionFromAssistantMessage",
    "getSessionsByDirectory",
    "getDirectoryForSession",
    "getLastUserChoice",
    "getCurrentAgent",
    "debugSessionMessages",
    "pollForTokenUpdates",
    "setSessionDirectory",
    "recordUserMessagePlanMode",
    "isUserMessagePlanMode",
    "isPlanSourceImplemented",
    "markSessionPlanAvailable",
    "isSessionPlanAvailable",
    "markPlanProposed",
    "markPlanImplementing",
    "markPlanCompleted",
    "markPlanImplementationRequested",
    "markPlanImplementationHandedOff",
    "clearHandedOffPlanIndicator",
    "retirePlanProposal",
    "markSessionTurnCompleted",
    "clearSessionTurnCompletion",
    "retireDeletedSession",
    "clearViewedPlanCompletion",
    "clearReadCompletionIndicators",
    "rollbackPlanImplementation",
];

const READ_CURRENT: &str = "module:packages/ui/src/lib/sessionRetention.ts#setRetentionSelectionReader:0#load1";
const WRITE_PENDING: &str = "module:packages/ui/src/lib/sessionRetention.ts#setRetentionSelectionReader:1#load1";
const CURSOR_DRAFT_PREWARM_STORAGE_KEY: &str = "devryan.cursorDraftPrewarmSessions.v1";
pub(super) const DRAFT_TARGET_STORAGE_KEY: &str = "oc.chatInput.lastDraftTarget";
const PLAN_MESSAGE_STATE_STORAGE_KEY: &str = "devryan_plan_message_state";
const MAX_PERSISTED_PLAN_MESSAGE_IDS: usize = 2000;
const SESSION_COMPLETION_INDICATOR_SETTLE_MS: f64 = 250.0;

/// The module: its bindings and what it made while it loaded.
pub struct SessionUiStore {
    /// The store's actions, made once (`Core::action`), in `ACTIONS` order.
    actions: Vec<(&'static str, Value)>,
    /// `safeStorage` (`getSafeStorage()` while the module loads).
    storage: Value,
    /// `pendingSessionCompletionTimers`.
    session_timers: Value,
    /// `pendingPlanCompletionTimers`.
    plan_timers: Value,
    /// The `AbortController`s the store made, and each one's signal.
    controllers: Vec<(Obj, Obj)>,
    handle: H,
}

/// The unit's handle.
pub(super) type H = Handle<SessionUiStore>;

// ---------------------------------------------------------------- the unit's state and bindings

/// `get()`.
pub(super) fn ui(ctx: &mut Ctx<'_>, h: &H) -> Js {
    detached_state(ctx, h)
}

/// `set({ ...members })`.
pub(super) fn set(ctx: &mut Ctx<'_>, h: &H, members: &[(&str, Value)]) -> Js<()> {
    set_detached(ctx, h, record(members), &Value::Undefined)
}

/// `set((state) => ...)`: the module's updater, which may call ports (no borrow of the unit is held while it runs).
pub(super) fn update(ctx: &mut Ctx<'_>, h: &H, updater: impl FnOnce(&mut Ctx<'_>, &Value) -> Js) -> Js<()> {
    let state = detached_state(ctx, h)?;
    let next = updater(ctx, &state)?;
    set_detached(ctx, h, next, &Value::Undefined)
}

/// `state.<key>` of the store's state (plain data, or a value the test seeded).
pub(super) fn field(state: &Value, key: &str) -> Js {
    get(state, key, &format!("state.{key}"))
}

/// `get().<key>(...args)`: one of the store's own actions as ported, anything else (a function the test seeded) as the
/// context calls it.
pub(super) fn call_own(ctx: &mut Ctx<'_>, h: &H, key: &str, args: &[Value]) -> Js {
    let state = ui(ctx, h)?;
    let expression = format!("get().{key}");
    let callee = get(&state, key, &expression)?;
    if let Value::Object(function) = &callee {
        let callable = with_unit(ctx, h, |unit, _| Ok(unit.core.callable(function)))?;
        if let Some(callable @ Callable::Action(_)) = callable {
            return SessionUiStore::run_detached(h, ctx, &callable, args);
        }
    }
    ctx.call(&callee, args, &expression)
}

/// A function the module hands a port (`name`: its JavaScript name, `""` for an arrow), made the unit's own so a
/// callback input reaches it.
pub(super) fn hand(ctx: &mut Ctx<'_>, h: &H, name: &'static str, code: Native) -> Js {
    let closure = promise::closure(name, code);
    with_unit(ctx, h, |unit, _| {
        Ok(if name.is_empty() {
            unit.core.hand_out_anonymous("closure", vec![closure])
        } else {
            unit.core.hand_out(name, vec![closure])
        })
    })
}

/// `safeStorage`.
pub(super) fn storage(ctx: &mut Ctx<'_>, h: &H) -> Js {
    with_unit(ctx, h, |unit, _| Ok(unit.family.storage.clone()))
}

/// `safeStorage.<method>(...args)`.
pub(super) fn storage_call(ctx: &mut Ctx<'_>, h: &H, method: &str, args: &[Value]) -> Js {
    let storage = storage(ctx, h)?;
    call_member(ctx, &storage, method, args, &format!("safeStorage.{method}"))
}

/// `try { ... } catch { /* ignored */ }`: a thrown value ignored, a halt unwound.
pub(super) fn ignored(ctx: &mut Ctx<'_>, result: Js<()>) -> Js<()> {
    match result {
        Err(thrown) if ctx.halted() => Err(thrown),
        _ => Ok(()),
    }
}

/// `new AbortController()`: the controller, its signal kept by the unit.
pub(super) fn new_controller(ctx: &mut Ctx<'_>, h: &H) -> Js {
    let controller = Obj::new(Kind::Object(Proto::Class(Some(s("AbortController")))), Props::default());
    let made = signal::signal(false, Value::Undefined);
    with_unit(ctx, h, |unit, _| {
        unit.family.controllers.push((controller.clone(), made));
        Ok(())
    })?;
    Ok(Value::Object(controller))
}

/// `controller.signal` of a controller the store made.
pub(super) fn signal_of(ctx: &mut Ctx<'_>, h: &H, controller: &Value) -> Js<Obj> {
    let Value::Object(controller) = controller else {
        return Err(crate::js::not_an_object(controller, "controller.signal"));
    };
    let known = with_unit(ctx, h, |unit, _| {
        Ok(unit
            .family
            .controllers
            .iter()
            .find(|(made, _)| made.same(controller))
            .map(|(_, signal)| signal.clone()))
    })?;
    match known {
        Some(signal) => Ok(signal),
        None => Err(ctx.refuse("an AbortController the session UI store did not make".into())),
    }
}

/// `controller.abort()`.
pub(super) fn abort_controller(ctx: &mut Ctx<'_>, h: &H, controller: &Value) -> Js<()> {
    let made = signal_of(ctx, h, controller)?;
    signal::abort(ctx, &made, Value::Undefined)
}

// ---------------------------------------------------------------- small JavaScript pieces

/// A string value of these code units.
pub(super) fn text(units: Vec<u16>) -> Value {
    Value::String(Str::from(units))
}

/// `"a" + b + ...` of strings the module knows to be strings.
pub(super) fn concat(parts: &[&[u16]]) -> Value {
    Value::String(string::concat(parts))
}

/// `value === "<text>"`.
pub(super) fn is(value: &Value, text: &str) -> bool {
    value.is_str(text)
}

/// `normalizePath(value)`.
pub(super) fn normalize_path(value: &Value) -> Value {
    let Value::String(raw) = value else {
        return Value::Null;
    };
    let trimmed = string::trim(raw);
    if trimmed.is_empty() {
        return Value::Null;
    }
    let mut replaced: Vec<u16> = trimmed
        .iter()
        .map(|&unit| if unit == u16::from(b'\\') { u16::from(b'/') } else { unit })
        .collect();
    if replaced == [u16::from(b'/')] {
        return Value::str("/");
    }
    if replaced.len() > 1 && !plant::on("sui-path-trailing-slash-kept") {
        while replaced.last() == Some(&u16::from(b'/')) {
            replaced.pop();
        }
    }
    text(replaced)
}

/// `left ?? right`, both values.
pub(super) fn nullish_or(left: Value, right: Value) -> Value {
    if left.is_nullish() { right } else { left }
}

/// `typeof value === "string" && value.trim().length > 0 ? value.trim() : undefined`.
pub(super) fn clean_string(value: &Value) -> Value {
    match value {
        Value::String(raw) => {
            let trimmed = string::trim(raw);
            if trimmed.is_empty() { Value::Undefined } else { text(trimmed.to_vec()) }
        }
        _ => Value::Undefined,
    }
}

/// The values of a Set (`[...set]`).
pub(super) fn set_values(set: &Value, expression: &str) -> Js<Vec<Value>> {
    match set {
        Value::Object(object) => match &object.borrow().kind {
            Kind::Set(values) => Ok(values.clone()),
            _ => Err(crate::js::error("TypeError", &format!("client-engine: {expression} is no Set"))),
        },
        _ => Err(crate::js::not_an_object(set, expression)),
    }
}

/// `<store>.getState()` of a module port store.
pub(super) fn store_state(ctx: &mut Ctx<'_>, store: &str) -> Js {
    port_state(ctx, store)
}

/// `map.get(key)` of a Map the module holds or a port answered (a port object's `get`, a port call).
pub(super) fn map_lookup(ctx: &mut Ctx<'_>, map: &Value, key: &Value, expression: &str) -> Js {
    if let Value::Object(object) = map
        && matches!(object.borrow().kind, Kind::Port(_))
    {
        return call_member(ctx, map, "get", std::slice::from_ref(key), expression);
    }
    map_get(map, key, expression)
}

/// `array.find((item) => item.<key> === value)` of an array a port answered.
pub(super) fn find_by(ctx: &mut Ctx<'_>, items: &Value, key: &str, value: &Value, expression: &str) -> Js<Option<Value>> {
    for item in iterate(items, expression)? {
        if strict_equals(&ctx.member(&item, key, expression)?, value) {
            return Ok(Some(item));
        }
    }
    Ok(None)
}

// ---------------------------------------------------------------- session directories

/// `resolveDirectoryKey(session)`.
pub(super) fn directory_key(ctx: &mut Ctx<'_>, session: &Value) -> Js {
    let directory = ctx.member(session, "directory", "sessionRecord.directory")?;
    let own = normalize_path(&nullish_or(directory, Value::Null));
    if !own.is_nullish() {
        return Ok(own);
    }
    let project = ctx.member(session, "project", "sessionRecord.project")?;
    let worktree = opt_member(ctx, &project, "worktree", "sessionRecord.project?.worktree")?;
    Ok(normalize_path(&nullish_or(worktree, Value::Null)))
}

/// `getAttachmentForSession(sessionId)`.
pub(super) fn attachment_for(ctx: &mut Ctx<'_>, session: &Value) -> Js {
    if !truthy(session) {
        return Ok(Value::Undefined);
    }
    let worktrees = store_state(ctx, "useSessionWorktreeStore")?;
    call_member(
        ctx,
        &worktrees,
        "getAttachment",
        std::slice::from_ref(session),
        "useSessionWorktreeStore.getState().getAttachment",
    )
}

/// The session in `getAllSyncSessions()` with this id.
pub(super) fn sync_session(ctx: &mut Ctx<'_>, session: &Value) -> Js<Option<Value>> {
    let sessions = ctx.port("getAllSyncSessions", &[])?;
    find_by(ctx, &sessions, "id", session, "getAllSyncSessions().find")
}

/// `resolveSessionDirectory(sessionId, (sid) => get().worktreeMetadata.get(sid))`.
pub(super) fn resolve_session_directory(ctx: &mut Ctx<'_>, h: &H, session: &Value) -> Js {
    if !truthy(session) {
        return Ok(Value::Null);
    }
    let attachment = attachment_for(ctx, session)?;
    let attached = ctx.port("getAttachedSessionDirectory", &[attachment])?;
    if truthy(&attached) {
        return Ok(attached);
    }
    let state = ui(ctx, h)?;
    let meta = map_get(&field(&state, "worktreeMetadata")?, session, "get().worktreeMetadata")?;
    let path = opt_member(ctx, &meta, "path", "getWtMeta(sessionId)?.path")?;
    if let Value::String(raw) = &path
        && !string::trim(raw).is_empty()
    {
        return Ok(normalize_path(&path));
    }
    match sync_session(ctx, session)? {
        Some(target) => directory_key(ctx, &target),
        None => Ok(Value::Null),
    }
}

/// `getDirectoryForSession(sessionId)`.
fn directory_for_session(ctx: &mut Ctx<'_>, h: &H, session: &Value) -> Js {
    let attachment = attachment_for(ctx, session)?;
    let attached = ctx.port("getAttachedSessionDirectory", &[attachment])?;
    if truthy(&attached) {
        return Ok(attached);
    }
    let live = ctx.port("getSyncSessionDirectoryAnyDirectory", std::slice::from_ref(session))?;
    let live = normalize_path(&live);
    if truthy(&live) {
        return Ok(live);
    }
    if let Some(found) = sync_session(ctx, session)? {
        let directory = directory_key(ctx, &found)?;
        if truthy(&directory) {
            return Ok(directory);
        }
    }
    let state = ui(ctx, h)?;
    let hint = map_get(&field(&state, "sessionDirectoryHints")?, session, "get().sessionDirectoryHints")?;
    Ok(nullish_or(hint, Value::Null))
}

/// `getLastUserChoice(sessionId)`.
fn last_user_choice(ctx: &mut Ctx<'_>, h: &H, session: &Value) -> Js {
    let directory = call_own(ctx, h, "getDirectoryForSession", std::slice::from_ref(session))?;
    let directory = nullish_or(directory, Value::Undefined);
    let messages = ctx.port("getSyncMessages", &[session.clone(), directory.clone()])?;
    let reader_directory = directory.clone();
    let parts = hand(
        ctx,
        h,
        "",
        Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| ctx.port("getSyncParts", &[arg(args, 0), reader_directory.clone()])),
    )?;
    let choice = ctx.port("resolveLatestUserChoiceFromMessages", &[messages, parts])?;
    if !truthy(&choice) {
        return Ok(Value::Null);
    }
    let mut members: Vec<(&str, Value)> = Vec::new();
    for key in ["agent", "providerID", "modelID", "variant"] {
        members.push((key, ctx.member(&choice, key, "choice")?));
    }
    Ok(record(&members))
}

// ---------------------------------------------------------------- pending send aborts and stopping marks

/// `claimPendingSendAbort(key, controller = new AbortController())`.
pub(super) fn claim_pending_send_abort(ctx: &mut Ctx<'_>, h: &H, key: &Value, controller: Value) -> Js {
    let controller = if matches!(controller, Value::Undefined) {
        new_controller(ctx, h)?
    } else {
        controller
    };
    if !truthy(key) {
        return Ok(controller);
    }
    let state = ui(ctx, h)?;
    if map_has(&field(&state, "abortControllers")?, key, "get().abortControllers")? && !plant::on("sui-claim-abort-twice") {
        return Ok(Value::Null);
    }
    let made = controller.clone();
    update(ctx, h, |_, state| {
        let current = field(state, "abortControllers")?;
        if map_has(&current, key, "state.abortControllers")? {
            return Ok(state.clone());
        }
        let next = copy_map(&current, "state.abortControllers")?;
        map_set(&next, key.clone(), made, "abortControllers")?;
        Ok(record(&[("abortControllers", next)]))
    })?;
    let state = ui(ctx, h)?;
    let held = map_get(&field(&state, "abortControllers")?, key, "get().abortControllers")?;
    // The planted difference hands the second claimant a controller of its own.
    Ok(if strict_equals(&held, &controller) || plant::on("sui-claim-abort-twice") {
        controller
    } else {
        Value::Null
    })
}

/// `promotePendingSendAbort(fromKey, toKey)`.
pub(super) fn promote_pending_send_abort(ctx: &mut Ctx<'_>, h: &H, from: &Value, to: &Value) -> Js {
    let state = ui(ctx, h)?;
    let controllers = field(&state, "abortControllers")?;
    if !truthy(from) || !truthy(to) || strict_equals(from, to) {
        let key = if truthy(from) { from } else { to };
        return Ok(nullish_or(map_get(&controllers, key, "get().abortControllers")?, Value::Null));
    }
    let controller = map_get(&controllers, from, "get().abortControllers")?;
    if !truthy(&controller) {
        return Ok(Value::Null);
    }
    let moved = controller.clone();
    update(ctx, h, |_, state| {
        let next = copy_map(&field(state, "abortControllers")?, "state.abortControllers")?;
        if !plant::on("sui-promote-abort-keeps-draft-key") {
            map_delete(&next, from, "abortControllers")?;
        }
        map_set(&next, to.clone(), moved, "abortControllers")?;
        Ok(record(&[("abortControllers", next)]))
    })?;
    Ok(controller)
}

/// `abortPendingSend(key)`.
fn abort_pending_send(ctx: &mut Ctx<'_>, h: &H, key: &Value) -> Js {
    if !truthy(key) {
        return Ok(Value::Bool(false));
    }
    let state = ui(ctx, h)?;
    let controller = map_get(&field(&state, "abortControllers")?, key, "get().abortControllers")?;
    if !truthy(&controller) {
        return Ok(Value::Bool(false));
    }
    abort_controller(ctx, h, &controller)?;
    update(ctx, h, |_, state| {
        let next = copy_map(&field(state, "abortControllers")?, "state.abortControllers")?;
        map_delete(&next, key, "abortControllers")?;
        Ok(record(&[("abortControllers", next)]))
    })?;
    Ok(Value::Bool(true))
}

/// `clearPendingSendAbort(key, controller)`.
pub(super) fn clear_pending_send_abort(ctx: &mut Ctx<'_>, h: &H, key: &Value, controller: &Value) -> Js<()> {
    if !truthy(key) {
        return Ok(());
    }
    update(ctx, h, |_, state| {
        let current = map_get(&field(state, "abortControllers")?, key, "state.abortControllers")?;
        if !truthy(&current) || (truthy(controller) && !strict_equals(&current, controller)) {
            return Ok(state.clone());
        }
        let next = copy_map(&field(state, "abortControllers")?, "state.abortControllers")?;
        map_delete(&next, key, "abortControllers")?;
        Ok(record(&[("abortControllers", next)]))
    })
}

/// `markSessionStopping(sessionId)` and `clearSessionStopping(sessionId)`.
fn mark_stopping(ctx: &mut Ctx<'_>, h: &H, session: &Value, stopping: bool) -> Js<()> {
    if !truthy(session) {
        return Ok(());
    }
    update(ctx, h, |ctx, state| {
        let current = field(state, "stoppingSessions")?;
        if map_has(&current, session, "state.stoppingSessions")? == stopping {
            return Ok(state.clone());
        }
        let next = copy_map(&current, "state.stoppingSessions")?;
        if stopping {
            let now = ctx.date_now()?;
            map_set(&next, session.clone(), now, "stoppingSessions")?;
        } else if !plant::on("sui-stopping-not-cleared") {
            map_delete(&next, session, "stoppingSessions")?;
        }
        Ok(record(&[("stoppingSessions", next)]))
    })
}

// ---------------------------------------------------------------- plan message state

/// `persistPlanMessageState(...)`: the plan state written to the storage (removed when it is empty), any throw ignored.
pub(super) fn persist_plan_state(
    ctx: &mut Ctx<'_>,
    h: &H,
    plan_messages: &Value,
    implemented: &Value,
    handed_off: &Value,
    by_session: &Value,
    indicator: &Value,
) -> Js<()> {
    let result = (|| -> Js<()> {
        let mut proposed: Vec<Value> = Vec::new();
        for (session, entry) in map_entries(indicator, "sessionPlanIndicator")? {
            let state = ctx.member(&entry, "state", "entry.state")?;
            let source = ctx.member(&entry, "sourceMessageId", "entry.sourceMessageId")?;
            if !is(&state, "proposed") || !truthy(&source) {
                continue;
            }
            proposed.push(array(vec![session, source]));
        }
        let limit = |items: Vec<Value>| -> Vec<Value> {
            let over = items.len().saturating_sub(MAX_PERSISTED_PLAN_MESSAGE_IDS);
            items.into_iter().skip(over).collect()
        };
        let proposed = limit(proposed);
        let plan_values = set_values(plan_messages, "planModeUserMessages")?;
        let implemented_values = set_values(implemented, "implementedPlanRequests")?;
        let handed_off_values = set_values(handed_off, "externallyHandedOffPlanRequests")?;
        let by_session_entries = map_entries(by_session, "planModeUserMessagesBySession")?;
        if plan_values.is_empty() && implemented_values.is_empty() && handed_off_values.is_empty() && by_session_entries.is_empty() && proposed.is_empty() {
            storage_call(ctx, h, "removeItem", &[Value::str(PLAN_MESSAGE_STATE_STORAGE_KEY)])?;
            return Ok(());
        }
        let mut members: Vec<(&str, Value)> = vec![
            ("planModeUserMessages", array(limit(plan_values))),
            (
                "planModeUserMessagesBySession",
                array(limit(by_session_entries.into_iter().map(|(key, value)| array(vec![key, value])).collect())),
            ),
            ("implementedPlanRequests", array(limit(implemented_values))),
        ];
        if !handed_off_values.is_empty() {
            members.push(("externallyHandedOffPlanRequests", array(limit(handed_off_values))));
        }
        if !proposed.is_empty() && !plant::on("sui-proposed-plans-unpersisted") {
            members.push(("proposedPlanIndicatorsBySession", array(proposed)));
        }
        let serialized = json_stringify(&record(&members))?.map(Value::String).unwrap_or(Value::Undefined);
        storage_call(ctx, h, "setItem", &[Value::str(PLAN_MESSAGE_STATE_STORAGE_KEY), serialized])?;
        Ok(())
    })();
    ignored(ctx, result)
}

/// `persistPlanMessageState` with the state's own collections, any of them replaced.
fn persist_with(ctx: &mut Ctx<'_>, h: &H, state: &Value, replaced: &[(&str, &Value)]) -> Js<()> {
    let pick = |key: &str| -> Js {
        match replaced.iter().find(|(name, _)| *name == key) {
            Some((_, value)) => Ok((*value).clone()),
            None => field(state, key),
        }
    };
    let plan_messages = pick("planModeUserMessages")?;
    let implemented = pick("implementedPlanRequests")?;
    let handed_off = pick("externallyHandedOffPlanRequests")?;
    let by_session = pick("planModeUserMessagesBySession")?;
    let indicator = pick("sessionPlanIndicator")?;
    persist_plan_state(ctx, h, &plan_messages, &implemented, &handed_off, &by_session, &indicator)
}

/// `recordUserMessagePlanMode(sessionId, messageId, enabled)`.
pub(super) fn record_user_message_plan_mode(ctx: &mut Ctx<'_>, h: &H, session: &Value, message: &Value, enabled: &Value) -> Js<()> {
    update(ctx, h, |ctx, state| {
        let plan_messages = field(state, "planModeUserMessages")?;
        let by_session = field(state, "planModeUserMessagesBySession")?;
        let existing = set_has(&plan_messages, message, "state.planModeUserMessages")?;
        let current = map_get(&by_session, session, "state.planModeUserMessagesBySession")?;
        let enabled = truthy(enabled);
        if enabled == existing && (!enabled || strict_equals(&current, message)) {
            return Ok(state.clone());
        }
        let next = copy_set(&plan_messages, "state.planModeUserMessages")?;
        let next_by_session = copy_map(&by_session, "state.planModeUserMessagesBySession")?;
        if enabled {
            set_add(&next, message.clone(), "next")?;
        } else {
            set_delete(&next, message, "next")?;
        }
        if enabled {
            map_delete(&next_by_session, session, "nextBySession")?;
            map_set(&next_by_session, session.clone(), message.clone(), "nextBySession")?;
        } else if strict_equals(&current, message) && !plant::on("sui-rollback-keeps-session-plan-message") {
            map_delete(&next_by_session, session, "nextBySession")?;
        }
        persist_with(
            ctx,
            h,
            state,
            &[("planModeUserMessages", &next), ("planModeUserMessagesBySession", &next_by_session)],
        )?;
        Ok(record(&[("planModeUserMessages", next), ("planModeUserMessagesBySession", next_by_session)]))
    })
}

/// `isPlanSourceImplemented(sessionId, sourceMessageId)`.
fn is_plan_source_implemented(ctx: &mut Ctx<'_>, h: &H, session: &Value, source: &Value) -> Js {
    let session_units = crate::js::to_string(session)?;
    let source_units = crate::js::to_string(source)?;
    let prefix = string::concat(&[&session_units, &s(":"), &source_units, &s(":plan:")]);
    let legacy = string::concat(&[&session_units, &s(":"), &source_units, &s("-plan-")]);
    let state = ui(ctx, h)?;
    for key in ["implementedPlanRequests", "externallyHandedOffPlanRequests"] {
        if key == "externallyHandedOffPlanRequests" && plant::on("sui-handed-off-plans-not-implemented") {
            continue;
        }
        for request in set_values(&field(&state, key)?, key)? {
            let Value::String(request) = &request else {
                return Err(ctx.refuse("a plan request key that is no string".into()));
            };
            if request.starts_with(&prefix) || request.starts_with(&legacy) {
                return Ok(Value::Bool(true));
            }
        }
    }
    Ok(Value::Bool(false))
}

/// `nextPlanIndicatorEntry(current, state, sourceMessageId, implementationMessageId?)`.
fn next_plan_entry(ctx: &mut Ctx<'_>, args: &[Value]) -> Js {
    ctx.port("nextPlanIndicatorEntry", args)
}

/// `state.sessionPlanAvailable.get(sessionId) === true`.
fn plan_available(state: &Value, session: &Value) -> Js<bool> {
    Ok(strict_equals(
        &map_get(&field(state, "sessionPlanAvailable")?, session, "state.sessionPlanAvailable")?,
        &Value::Bool(true),
    ))
}

/// `markPlanProposed(sessionId, sourceMessageId)` and `markPlanImplementing(sessionId, sourceMessageId,
/// implementationMessageId)`.
fn mark_plan(ctx: &mut Ctx<'_>, h: &H, session: &Value, source: &Value, implementation: Option<&Value>) -> Js<()> {
    clear_completion_timers(ctx, h, session)?;
    update(ctx, h, |ctx, state| {
        let indicator = field(state, "sessionPlanIndicator")?;
        let current = map_get(&indicator, session, "state.sessionPlanIndicator")?;
        let next_entry = match implementation {
            None => next_plan_entry(ctx, &[current.clone(), Value::str("proposed"), source.clone()])?,
            Some(implementation) => next_plan_entry(ctx, &[current.clone(), Value::str("implementing"), source.clone(), implementation.clone()])?,
        };
        let next_by_session = match implementation {
            Some(_) => Some(copy_map(
                &field(state, "planModeUserMessagesBySession")?,
                "state.planModeUserMessagesBySession",
            )?),
            None => None,
        };
        let removed_pending = match &next_by_session {
            Some(next) => map_delete(next, session, "nextBySession")?,
            None => false,
        };
        let completion = field(state, "sessionCompletionIndicator")?;
        let has_completion = map_has(&completion, session, "state.sessionCompletionIndicator")?;
        if strict_equals(&next_entry, &current) && plan_available(state, session)? && !removed_pending && !has_completion {
            return Ok(state.clone());
        }
        let next_indicator = copy_map(&indicator, "state.sessionPlanIndicator")?;
        if truthy(&next_entry) {
            map_set(&next_indicator, session.clone(), next_entry, "nextIndicator")?;
        }
        let next_available = copy_map(&field(state, "sessionPlanAvailable")?, "state.sessionPlanAvailable")?;
        map_set(&next_available, session.clone(), Value::Bool(true), "nextAvailable")?;
        let next_completion = if has_completion {
            copy_map(&completion, "state.sessionCompletionIndicator")?
        } else {
            completion
        };
        if has_completion && !plant::on("sui-plan-keeps-completion") {
            map_delete(&next_completion, session, "nextCompletion")?;
        }
        let mut replaced: Vec<(&str, &Value)> = vec![("sessionPlanIndicator", &next_indicator)];
        if let Some(next) = &next_by_session {
            replaced.push(("planModeUserMessagesBySession", next));
        }
        persist_with(ctx, h, state, &replaced)?;
        let mut members: Vec<(&str, Value)> = vec![("sessionPlanIndicator", next_indicator.clone()), ("sessionPlanAvailable", next_available)];
        if let Some(next) = next_by_session {
            members.push(("planModeUserMessagesBySession", next));
        }
        if has_completion {
            members.push(("sessionCompletionIndicator", next_completion));
        }
        Ok(record(&members))
    })
}

/// `markPlanCompleted(sessionId, sourceMessageId)`.
fn mark_plan_completed(ctx: &mut Ctx<'_>, h: &H, session: &Value, source: &Value) -> Js<()> {
    clear_session_timer(ctx, h, session)?;
    update(ctx, h, |ctx, state| {
        let indicator = field(state, "sessionPlanIndicator")?;
        let current = map_get(&indicator, session, "state.sessionPlanIndicator")?;
        let next_entry = next_plan_entry(ctx, &[current.clone(), Value::str("completed"), source.clone()])?;
        let next_by_session = copy_map(&field(state, "planModeUserMessagesBySession")?, "state.planModeUserMessagesBySession")?;
        let removed_pending = map_delete(&next_by_session, session, "nextBySession")?;
        if strict_equals(&next_entry, &current) && plan_available(state, session)? && !removed_pending {
            return Ok(state.clone());
        }
        if truthy(&next_entry) && !strict_equals(&next_entry, &current) && !plant::on("sui-plan-completion-unscheduled") {
            schedule_plan_completion(ctx, h, session, &next_entry)?;
        }
        let next_available = copy_map(&field(state, "sessionPlanAvailable")?, "state.sessionPlanAvailable")?;
        map_set(&next_available, session.clone(), Value::Bool(true), "nextAvailable")?;
        let persisted = copy_map(&indicator, "state.sessionPlanIndicator")?;
        map_delete(&persisted, session, "persistedIndicator")?;
        persist_with(
            ctx,
            h,
            state,
            &[("planModeUserMessagesBySession", &next_by_session), ("sessionPlanIndicator", &persisted)],
        )?;
        Ok(record(&[
            ("sessionPlanAvailable", next_available),
            ("planModeUserMessagesBySession", next_by_session),
        ]))
    })
}

/// `markPlanImplementationRequested(planKey)` and `markPlanImplementationHandedOff(planKey)`.
fn mark_plan_request(ctx: &mut Ctx<'_>, h: &H, key: &'static str, plan: &Value) -> Js<()> {
    update(ctx, h, |ctx, state| {
        let requests = field(state, key)?;
        if set_has(&requests, plan, key)? {
            return Ok(state.clone());
        }
        let next = copy_set(&requests, key)?;
        set_add(&next, plan.clone(), "next")?;
        persist_with(ctx, h, state, &[(key, &next)])?;
        Ok(record(&[(key, next)]))
    })
}

/// `sessionId.trim()` of a string argument.
fn trimmed(ctx: &mut Ctx<'_>, value: &Value, expression: &str) -> Js {
    match value {
        Value::String(raw) => Ok(text(string::trim(raw).to_vec())),
        Value::Undefined | Value::Null => Err(crate::js::not_an_object(value, expression)),
        _ => Err(ctx.refuse(format!("{expression}.trim() of a {}", type_of(value)))),
    }
}

/// `pendingPlanMessageId > sourceId` (strings, as JavaScript compares them).
fn string_greater(left: &Value, right: &Value) -> Js<bool> {
    crate::js::less_than(right, left)
}

/// `clearHandedOffPlanIndicator(sessionId, sourceMessageId)`.
fn clear_handed_off_plan_indicator(ctx: &mut Ctx<'_>, h: &H, session: &Value, source: &Value) -> Js<()> {
    let id = trimmed(ctx, session, "sessionId")?;
    let source_id = trimmed(ctx, source, "sourceMessageId")?;
    if !truthy(&id) || !truthy(&source_id) {
        return Ok(());
    }
    update(ctx, h, |ctx, state| {
        let indicator = field(state, "sessionPlanIndicator")?;
        let current = map_get(&indicator, &id, "state.sessionPlanIndicator")?;
        let by_session = field(state, "planModeUserMessagesBySession")?;
        let pending = map_get(&by_session, &id, "state.planModeUserMessagesBySession")?;
        let matching = truthy(&current) && {
            let current_state = ctx.member(&current, "state", "current.state")?;
            (is(&current_state, "proposed") || is(&current_state, "implementing"))
                && strict_equals(&ctx.member(&current, "sourceMessageId", "current.sourceMessageId")?, &source_id)
        };
        let newer = !matches!(pending, Value::Undefined) && string_greater(&pending, &source_id)?;
        if !matching || (newer && !plant::on("sui-handoff-clears-newer-plan")) {
            return Ok(state.clone());
        }
        let next_indicator = copy_map(&indicator, "state.sessionPlanIndicator")?;
        map_delete(&next_indicator, &id, "sessionPlanIndicator")?;
        if !truthy(&pending) {
            persist_with(ctx, h, state, &[("sessionPlanIndicator", &next_indicator)])?;
            return Ok(record(&[("sessionPlanIndicator", next_indicator)]));
        }
        let next_by_session = copy_map(&by_session, "state.planModeUserMessagesBySession")?;
        map_delete(&next_by_session, &id, "planModeUserMessagesBySession")?;
        persist_with(
            ctx,
            h,
            state,
            &[("planModeUserMessagesBySession", &next_by_session), ("sessionPlanIndicator", &next_indicator)],
        )?;
        Ok(record(&[
            ("sessionPlanIndicator", next_indicator),
            ("planModeUserMessagesBySession", next_by_session),
        ]))
    })
}

/// `retirePlanProposal(sessionId, sourceMessageId)`.
fn retire_plan_proposal(ctx: &mut Ctx<'_>, h: &H, session: &Value, source: &Value) -> Js<()> {
    let id = trimmed(ctx, session, "sessionId")?;
    let source_id = trimmed(ctx, source, "sourceMessageId")?;
    if !truthy(&id) || !truthy(&source_id) {
        return Ok(());
    }
    update(ctx, h, |ctx, state| {
        let indicator = field(state, "sessionPlanIndicator")?;
        let current = map_get(&indicator, &id, "state.sessionPlanIndicator")?;
        let proposed = !current.is_nullish()
            && is(&ctx.member(&current, "state", "current.state")?, "proposed")
            && strict_equals(&ctx.member(&current, "sourceMessageId", "current.sourceMessageId")?, &source_id);
        if !proposed {
            return Ok(state.clone());
        }
        let next_indicator = copy_map(&indicator, "state.sessionPlanIndicator")?;
        map_delete(&next_indicator, &id, "sessionPlanIndicator")?;
        let by_session = field(state, "planModeUserMessagesBySession")?;
        let pending = map_get(&by_session, &id, "state.planModeUserMessagesBySession")?;
        let next_by_session = copy_map(&by_session, "state.planModeUserMessagesBySession")?;
        if !truthy(&pending) || !string_greater(&pending, &source_id)? {
            map_delete(&next_by_session, &id, "planModeUserMessagesBySession")?;
        }
        persist_with(
            ctx,
            h,
            state,
            &[("planModeUserMessagesBySession", &next_by_session), ("sessionPlanIndicator", &next_indicator)],
        )?;
        Ok(record(&[
            ("sessionPlanIndicator", next_indicator),
            ("planModeUserMessagesBySession", next_by_session),
        ]))
    })
}

/// `rollbackPlanImplementation(sessionId, sourceMessageId, implementationKey, implementationMessageId)`.
fn rollback_plan_implementation(ctx: &mut Ctx<'_>, h: &H, args: &[Value]) -> Js<()> {
    let (session, source, key, implementation) = (arg(args, 0), arg(args, 1), arg(args, 2), arg(args, 3));
    clear_plan_timer(ctx, h, &session)?;
    update(ctx, h, |ctx, state| {
        let indicator = field(state, "sessionPlanIndicator")?;
        let current = map_get(&indicator, &session, "state.sessionPlanIndicator")?;
        let next_requests = copy_set(&field(state, "implementedPlanRequests")?, "state.implementedPlanRequests")?;
        let removed = set_delete(&next_requests, &key, "nextRequests")?;
        let restore = if !truthy(&current) {
            true
        } else {
            let own_implementation = ctx.member(&current, "implementationMessageId", "current.implementationMessageId")?;
            is(&ctx.member(&current, "state", "current.state")?, "implementing")
                && (!truthy(&source) || strict_equals(&ctx.member(&current, "sourceMessageId", "current.sourceMessageId")?, &source))
                && (!truthy(&implementation) || !truthy(&own_implementation) || strict_equals(&own_implementation, &implementation))
        };
        if !removed && !restore {
            return Ok(state.clone());
        }
        let next_indicator = copy_map(&indicator, "state.sessionPlanIndicator")?;
        if restore {
            let entry = record(&[("state", Value::str("proposed")), ("sourceMessageId", source.clone())]);
            map_set(&next_indicator, session.clone(), entry, "nextIndicator")?;
        }
        let next_available = copy_map(&field(state, "sessionPlanAvailable")?, "state.sessionPlanAvailable")?;
        map_set(&next_available, session.clone(), Value::Bool(true), "nextAvailable")?;
        persist_with(
            ctx,
            h,
            state,
            &[("implementedPlanRequests", &next_requests), ("sessionPlanIndicator", &next_indicator)],
        )?;
        Ok(record(&[
            ("implementedPlanRequests", next_requests),
            ("sessionPlanIndicator", next_indicator),
            ("sessionPlanAvailable", next_available),
        ]))
    })
}

// ---------------------------------------------------------------- completion indicators and their timers

/// The module's two timer Maps.
fn timer_maps(ctx: &mut Ctx<'_>, h: &H) -> Js<(Value, Value)> {
    with_unit(ctx, h, |unit, _| Ok((unit.family.session_timers.clone(), unit.family.plan_timers.clone())))
}

/// `clearPendingSessionCompletionTimer(sessionId)` and `clearPendingPlanCompletionTimer(sessionId)`.
fn clear_timer_of(ctx: &mut Ctx<'_>, timers: &Value, session: &Value, expression: &str) -> Js<()> {
    let timer = map_get(timers, session, expression)?;
    if truthy(&timer) && !plant::on("sui-completion-timer-not-cleared") {
        ctx.clear_timer(&timer)?;
    }
    map_delete(timers, session, expression)?;
    Ok(())
}

pub(super) fn clear_session_timer(ctx: &mut Ctx<'_>, h: &H, session: &Value) -> Js<()> {
    let (timers, _) = timer_maps(ctx, h)?;
    clear_timer_of(ctx, &timers, session, "pendingSessionCompletionTimers")
}

fn clear_plan_timer(ctx: &mut Ctx<'_>, h: &H, session: &Value) -> Js<()> {
    let (_, timers) = timer_maps(ctx, h)?;
    clear_timer_of(ctx, &timers, session, "pendingPlanCompletionTimers")
}

/// `clearPendingCompletionTimers(sessionId)`.
pub(super) fn clear_completion_timers(ctx: &mut Ctx<'_>, h: &H, session: &Value) -> Js<()> {
    clear_session_timer(ctx, h, session)?;
    clear_plan_timer(ctx, h, session)
}

/// `isLiveSessionWorking(sessionId)`.
fn is_live_session_working(ctx: &mut Ctx<'_>, session: &Value) -> Js<bool> {
    let directory = ctx.port("getSyncSessionDirectoryAnyDirectory", std::slice::from_ref(session))?;
    let status = if truthy(&directory) {
        ctx.port("getSyncSessionStatus", &[session.clone(), directory])?
    } else {
        Value::Undefined
    };
    let kind = opt_member(ctx, &status, "type", "status?.type")?;
    Ok(is(&kind, "busy") || is(&kind, "retry"))
}

/// A completion timer's callback, made the unit's own, set for 250 ms and kept in its Map.
fn schedule(ctx: &mut Ctx<'_>, h: &H, plan: bool, session: &Value, code: Native) -> Js<()> {
    let callback = hand(ctx, h, "", code)?;
    let delay = if plant::on("sui-completion-settle-zero") {
        0.0
    } else {
        SESSION_COMPLETION_INDICATOR_SETTLE_MS
    };
    let timer = ctx.set_timer(&callback, &[], &Value::Number(delay), false)?;
    let (session_timers, plan_timers) = timer_maps(ctx, h)?;
    let timers = if plan { plan_timers } else { session_timers };
    map_set(&timers, session.clone(), timer, "pendingCompletionTimers")
}

/// `scheduleSessionCompletionIndicator(sessionId, entry)`.
fn schedule_session_completion(ctx: &mut Ctx<'_>, h: &H, session: &Value, entry: Value) -> Js<()> {
    clear_session_timer(ctx, h, session)?;
    let (handle, id) = (h.clone(), session.clone());
    let code: Native = Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
        let (h, session, entry) = (&handle, &id, entry.clone());
        let (timers, _) = timer_maps(ctx, h)?;
        map_delete(&timers, session, "pendingSessionCompletionTimers")?;
        if is_live_session_working(ctx, session)? && !plant::on("sui-completion-ignores-working") {
            return Ok(Value::Undefined);
        }
        update(ctx, h, |ctx, state| {
            let completion = field(state, "sessionCompletionIndicator")?;
            let current = map_get(&completion, session, "state.sessionCompletionIndicator")?;
            let message = opt_member(ctx, &current, "messageId", "current?.messageId")?;
            if strict_equals(&message, &ctx.member(&entry, "messageId", "entry.messageId")?)
                && strict_equals(
                    &ctx.member(&current, "completedAt", "current.completedAt")?,
                    &ctx.member(&entry, "completedAt", "entry.completedAt")?,
                )
            {
                return Ok(state.clone());
            }
            let next = copy_map(&completion, "state.sessionCompletionIndicator")?;
            map_set(&next, session.clone(), entry, "next")?;
            Ok(record(&[("sessionCompletionIndicator", next)]))
        })?;
        Ok(Value::Undefined)
    });
    schedule(ctx, h, false, session, code)
}

/// `schedulePlanCompletionIndicator(sessionId, entry)`.
fn schedule_plan_completion(ctx: &mut Ctx<'_>, h: &H, session: &Value, entry: &Value) -> Js<()> {
    clear_plan_timer(ctx, h, session)?;
    let (handle, id, entry) = (h.clone(), session.clone(), entry.clone());
    let code: Native = Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
        let (h, session) = (&handle, &id);
        let (_, timers) = timer_maps(ctx, h)?;
        map_delete(&timers, session, "pendingPlanCompletionTimers")?;
        if is_live_session_working(ctx, session)? {
            return Ok(Value::Undefined);
        }
        let entry = entry.clone();
        update(ctx, h, |ctx, state| {
            let indicator = field(state, "sessionPlanIndicator")?;
            let current = map_get(&indicator, session, "state.sessionPlanIndicator")?;
            let source = ctx.member(&entry, "sourceMessageId", "entry.sourceMessageId")?;
            let implementation = ctx.member(&entry, "implementationMessageId", "entry.implementationMessageId")?;
            let next_entry = next_plan_entry(ctx, &[current.clone(), Value::str("completed"), source, implementation])?;
            if strict_equals(&next_entry, &current) && plan_available(state, session)? {
                return Ok(state.clone());
            }
            let next_indicator = copy_map(&indicator, "state.sessionPlanIndicator")?;
            if truthy(&next_entry) {
                map_set(&next_indicator, session.clone(), next_entry, "nextIndicator")?;
            }
            let next_available = copy_map(&field(state, "sessionPlanAvailable")?, "state.sessionPlanAvailable")?;
            map_set(&next_available, session.clone(), Value::Bool(true), "nextAvailable")?;
            Ok(record(&[("sessionPlanIndicator", next_indicator), ("sessionPlanAvailable", next_available)]))
        })?;
        Ok(Value::Undefined)
    });
    schedule(ctx, h, true, session, code)
}

/// `markSessionTurnCompleted(sessionId, messageId, completedAt)`.
fn mark_session_turn_completed(ctx: &mut Ctx<'_>, h: &H, session: &Value, message: &Value, completed_at: &Value) -> Js<()> {
    let completed = match completed_at {
        Value::Number(at) if *at > 0.0 => completed_at.clone(),
        _ => ctx.date_now()?,
    };
    let state = ui(ctx, h)?;
    let current = map_get(&field(&state, "sessionCompletionIndicator")?, session, "get().sessionCompletionIndicator")?;
    if strict_equals(&opt_member(ctx, &current, "messageId", "current?.messageId")?, message)
        && strict_equals(&ctx.member(&current, "completedAt", "current.completedAt")?, &completed)
    {
        return Ok(());
    }
    schedule_session_completion(ctx, h, session, record(&[("messageId", message.clone()), ("completedAt", completed)]))
}

/// `clearSessionTurnCompletion(sessionId)`.
pub(super) fn clear_session_turn_completion(ctx: &mut Ctx<'_>, h: &H, session: &Value) -> Js<()> {
    clear_completion_timers(ctx, h, session)?;
    update(ctx, h, |ctx, state| {
        let completion = field(state, "sessionCompletionIndicator")?;
        let next_completion = if map_has(&completion, session, "state.sessionCompletionIndicator")? {
            let next = copy_map(&completion, "state.sessionCompletionIndicator")?;
            map_delete(&next, session, "nextCompletion")?;
            Some(next)
        } else {
            None
        };
        let indicator = field(state, "sessionPlanIndicator")?;
        let entry = map_get(&indicator, session, "state.sessionPlanIndicator")?;
        let next_indicator = if is(&opt_member(ctx, &entry, "state", "planEntry?.state")?, "completed") && !plant::on("sui-turn-clear-keeps-completed-plan") {
            let next = copy_map(&indicator, "state.sessionPlanIndicator")?;
            map_delete(&next, session, "nextPlanIndicator")?;
            Some(next)
        } else {
            None
        };
        if next_completion.is_none() && next_indicator.is_none() {
            return Ok(state.clone());
        }
        let mut members: Vec<(&str, Value)> = Vec::new();
        if let Some(next) = next_completion {
            members.push(("sessionCompletionIndicator", next));
        }
        if let Some(next) = next_indicator {
            members.push(("sessionPlanIndicator", next));
        }
        Ok(record(&members))
    })
}

/// `clearViewedPlanCompletion(sessionId)`.
fn clear_viewed_plan_completion(ctx: &mut Ctx<'_>, h: &H, session: &Value) -> Js<()> {
    clear_plan_timer(ctx, h, session)?;
    update(ctx, h, |ctx, state| {
        let indicator = field(state, "sessionPlanIndicator")?;
        let entry = map_get(&indicator, session, "state.sessionPlanIndicator")?;
        if !truthy(&entry) || is(&ctx.member(&entry, "state", "planEntry.state")?, "proposed") {
            return Ok(state.clone());
        }
        let next = copy_map(&indicator, "state.sessionPlanIndicator")?;
        map_delete(&next, session, "nextPlanIndicator")?;
        Ok(record(&[("sessionPlanIndicator", next)]))
    })
}

/// `clearReadCompletionIndicators(sessionIds)`.
pub(super) fn clear_read_completion_indicators(ctx: &mut Ctx<'_>, h: &H, sessions: &Value) -> Js<()> {
    update(ctx, h, |ctx, state| {
        let mut ids: Vec<Value> = Vec::new();
        for id in iterate(sessions, "sessionIds")? {
            if truthy(&id) && !ids.iter().any(|known| crate::js::same_value_zero(known, &id)) {
                ids.push(id);
            }
        }
        if ids.is_empty() {
            return Ok(state.clone());
        }
        let completion = field(state, "sessionCompletionIndicator")?;
        let indicator = field(state, "sessionPlanIndicator")?;
        let mut next_completion: Option<Value> = None;
        let mut next_indicator: Option<Value> = None;
        for session in &ids {
            clear_session_timer(ctx, h, session)?;
            clear_plan_timer(ctx, h, session)?;
            if map_has(&completion, session, "state.sessionCompletionIndicator")? {
                if next_completion.is_none() {
                    next_completion = Some(copy_map(&completion, "state.sessionCompletionIndicator")?);
                }
                if let Some(next) = &next_completion {
                    map_delete(next, session, "nextCompletion")?;
                }
            }
            let entry = map_get(&indicator, session, "state.sessionPlanIndicator")?;
            if is(&opt_member(ctx, &entry, "state", "planEntry?.state")?, "completed") && !plant::on("sui-read-keeps-completed-plan") {
                if next_indicator.is_none() {
                    next_indicator = Some(copy_map(&indicator, "state.sessionPlanIndicator")?);
                }
                if let Some(next) = &next_indicator {
                    map_delete(next, session, "nextPlanIndicator")?;
                }
            }
        }
        if next_completion.is_none() && next_indicator.is_none() {
            return Ok(state.clone());
        }
        let mut members: Vec<(&str, Value)> = Vec::new();
        if let Some(next) = next_completion {
            members.push(("sessionCompletionIndicator", next));
        }
        if let Some(next) = next_indicator {
            members.push(("sessionPlanIndicator", next));
        }
        Ok(record(&members))
    })
}

// ---------------------------------------------------------------- retirement

/// `deleteMapKey(source, key)`.
fn delete_map_key(source: &Value, key: &Value, expression: &str) -> Js {
    if !map_has(source, key, expression)? {
        return Ok(source.clone());
    }
    let next = copy_map(source, expression)?;
    map_delete(&next, key, expression)?;
    Ok(next)
}

/// `deleteSetValue(source, value)`.
fn delete_set_value(source: &Value, value: &Value, expression: &str) -> Js {
    if matches!(value, Value::Undefined) || !set_has(source, value, expression)? {
        return Ok(source.clone());
    }
    let next = copy_set(source, expression)?;
    set_delete(&next, value, expression)?;
    Ok(next)
}

/// `deleteSetMatches(source, (planKey) => planKey.startsWith(prefix))`.
fn delete_set_prefixed(source: &Value, prefix: &[u16], expression: &str) -> Js {
    let mut next: Option<Value> = None;
    for value in set_values(source, expression)? {
        let Value::String(key) = &value else {
            return Err(crate::js::error(
                "TypeError",
                "client-engine: planKey.startsWith of a plan key that is no string",
            ));
        };
        if !key.starts_with(prefix) {
            continue;
        }
        if next.is_none() {
            next = Some(copy_set(source, expression)?);
        }
        if let Some(next) = &next {
            set_delete(next, &value, expression)?;
        }
    }
    Ok(next.unwrap_or_else(|| source.clone()))
}

/// `removePersistedCursorDraftPrewarmSession(sessionID)`: the stored records read; only a stored record is rewritten.
fn remove_prewarm_session(ctx: &mut Ctx<'_>, h: &H, session: &Value) -> Js<()> {
    let id = clean_string(session);
    if !truthy(&id) {
        return Ok(());
    }
    if read_prewarm_sessions(ctx, h)? {
        return Err(ctx.refuse("stored Cursor draft prewarm sessions, which no recorded case keeps".into()));
    }
    Ok(())
}

/// `readPersistedCursorDraftPrewarmSessions()`: whether the storage holds any (no recorded case stores one).
fn read_prewarm_sessions(ctx: &mut Ctx<'_>, h: &H) -> Js<bool> {
    let raw = match storage_call(ctx, h, "getItem", &[Value::str(CURSOR_DRAFT_PREWARM_STORAGE_KEY)]) {
        Ok(raw) => raw,
        Err(thrown) if ctx.halted() => return Err(thrown),
        Err(_) => return Ok(false),
    };
    Ok(truthy(&raw))
}

/// `retireDeletedSession(sessionId)`.
fn retire_deleted_session(ctx: &mut Ctx<'_>, h: &H, session: &Value) -> Js<()> {
    let id = trimmed(ctx, session, "sessionId")?;
    if !truthy(&id) {
        return Ok(());
    }
    call_own(ctx, h, "invalidateSessionSelection", std::slice::from_ref(&id))?;
    clear_completion_timers(ctx, h, &id)?;
    let state = ui(ctx, h)?;
    let controller = map_get(&field(&state, "abortControllers")?, &id, "get().abortControllers")?;
    if !controller.is_nullish() && !plant::on("sui-retire-keeps-send-running") {
        abort_controller(ctx, h, &controller)?;
    }
    remove_prewarm_session(ctx, h, &id)?;
    let worktrees = store_state(ctx, "useSessionWorktreeStore")?;
    let attachments = ctx.member(&worktrees, "attachments", "worktreeStore.attachments")?;
    let attached = if let Value::Object(object) = &attachments
        && matches!(object.borrow().kind, Kind::Map(_))
    {
        map_has(&attachments, &id, "worktreeStore.attachments")?
    } else {
        truthy(&call_member(
            ctx,
            &attachments,
            "has",
            std::slice::from_ref(&id),
            "worktreeStore.attachments.has",
        )?)
    };
    if attached {
        call_member(ctx, &worktrees, "clearAttachment", std::slice::from_ref(&id), "worktreeStore.clearAttachment")?;
    }
    let plans = store_state(ctx, "useSessionPlanFileStore")?;
    call_member(
        ctx,
        &plans,
        "clearSession",
        std::slice::from_ref(&id),
        "useSessionPlanFileStore.getState().clearSession",
    )?;
    update(ctx, h, |ctx, state| {
        let mut prefix = crate::js::to_string(&id)?.to_vec();
        prefix.push(u16::from(b':'));
        let old = |key: &str| field(state, key);
        let worktree_metadata = delete_map_key(&old("worktreeMetadata")?, &id, "worktreeMetadata")?;
        let hints = delete_map_key(&old("sessionDirectoryHints")?, &id, "sessionDirectoryHints")?;
        let created = delete_set_value(&old("webUICreatedSessions")?, &id, "webUICreatedSessions")?;
        let abort_flags = delete_map_key(&old("sessionAbortFlags")?, &id, "sessionAbortFlags")?;
        let controllers = delete_map_key(&old("abortControllers")?, &id, "abortControllers")?;
        let available = delete_map_key(&old("sessionPlanAvailable")?, &id, "sessionPlanAvailable")?;
        let indicator = if plant::on("sui-retire-keeps-plan-indicator") {
            old("sessionPlanIndicator")?
        } else {
            delete_map_key(&old("sessionPlanIndicator")?, &id, "sessionPlanIndicator")?
        };
        let completion = delete_map_key(&old("sessionCompletionIndicator")?, &id, "sessionCompletionIndicator")?;
        let owned = map_get(&old("planModeUserMessagesBySession")?, &id, "state.planModeUserMessagesBySession")?;
        let plan_messages = delete_set_value(&old("planModeUserMessages")?, &owned, "planModeUserMessages")?;
        let by_session = delete_map_key(&old("planModeUserMessagesBySession")?, &id, "planModeUserMessagesBySession")?;
        let implemented = delete_set_prefixed(&old("implementedPlanRequests")?, &prefix, "implementedPlanRequests")?;
        let handed_off = delete_set_prefixed(&old("externallyHandedOffPlanRequests")?, &prefix, "externallyHandedOffPlanRequests")?;
        let starters = delete_map_key(&old("starterAssistantMessages")?, &id, "starterAssistantMessages")?;
        let clears_prompt = strict_equals(&old("abortPromptSessionId")?, &id);
        let differs = |key: &str, value: &Value| -> Js<bool> { Ok(!strict_equals(&old(key)?, value)) };
        let plan_changed = differs("planModeUserMessages", &plan_messages)?
            || differs("planModeUserMessagesBySession", &by_session)?
            || differs("implementedPlanRequests", &implemented)?
            || differs("externallyHandedOffPlanRequests", &handed_off)?
            || differs("sessionPlanIndicator", &indicator)?;
        if plan_changed {
            persist_plan_state(ctx, h, &plan_messages, &implemented, &handed_off, &by_session, &indicator)?;
        }
        let candidates: Vec<(&str, Value)> = vec![
            ("worktreeMetadata", worktree_metadata),
            ("sessionDirectoryHints", hints),
            ("webUICreatedSessions", created),
            ("sessionAbortFlags", abort_flags),
            ("abortControllers", controllers),
            ("sessionPlanAvailable", available),
            ("sessionPlanIndicator", indicator),
            ("sessionCompletionIndicator", completion),
            ("planModeUserMessages", plan_messages),
            ("planModeUserMessagesBySession", by_session),
            ("implementedPlanRequests", implemented),
            ("externallyHandedOffPlanRequests", handed_off),
            ("starterAssistantMessages", starters),
        ];
        let mut members: Vec<(&str, Value)> = Vec::new();
        for (key, value) in candidates {
            if differs(key, &value)? {
                members.push((key, value));
            }
        }
        if members.is_empty() && !clears_prompt {
            return Ok(state.clone());
        }
        if clears_prompt {
            members.push(("abortPromptSessionId", Value::Null));
            members.push(("abortPromptExpiresAt", Value::Null));
        }
        Ok(record(&members))
    })
}

// ---------------------------------------------------------------- the unit

/// `buildPlanModeSyntheticInstruction()`.
pub(super) fn plan_mode_instruction() -> Value {
    Value::str(
        "User has requested to enter plan mode.\n[devryan-plan-turn:v1] planMode=true; follow shared planning instructions and emit <!--plan--> before the final plan.",
    )
}

/// `useSessionUIStore.subscribe((state, previous) => { ... retentionNavigationChanged() })`.
fn retention_listener(ctx: &mut Ctx<'_>, state: &Value, previous: &Value) -> Js<()> {
    let changed = |key: &str| -> Js<bool> { Ok(!strict_equals(&get(state, key, "state")?, &get(previous, key, "previous")?)) };
    let open = |value: &Value| -> Js { get(&get(value, "newSessionDraft", "state.newSessionDraft")?, "open", "state.newSessionDraft.open") };
    if plant::on("sui-retention-listener-silent") {
        return Ok(());
    }
    if changed("currentSessionId")? || changed("currentDraftId")? || !strict_equals(&open(state)?, &open(previous)?) {
        ctx.port("retentionNavigationChanged", &[])?;
    }
    Ok(())
}

impl SessionUiStore {
    /// An action of the store, by its name.
    fn action(h: &H, ctx: &mut Ctx<'_>, name: &str, args: &[Value]) -> Js {
        let undefined = |result: Js<()>| result.map(|()| Value::Undefined);
        let (first, second, third) = (arg(args, 0), arg(args, 1), arg(args, 2));
        match name {
            "claimPendingSendAbort" => claim_pending_send_abort(ctx, h, &first, second),
            "promotePendingSendAbort" => promote_pending_send_abort(ctx, h, &first, &second),
            "abortPendingSend" => abort_pending_send(ctx, h, &first),
            "clearPendingSendAbort" => undefined(clear_pending_send_abort(ctx, h, &first, &second)),
            "hasPendingSendAbort" => {
                if !truthy(&first) {
                    return Ok(Value::Bool(false));
                }
                let state = ui(ctx, h)?;
                Ok(Value::Bool(map_has(&field(&state, "abortControllers")?, &first, "get().abortControllers")?))
            }
            "markSessionStopping" => undefined(mark_stopping(ctx, h, &first, true)),
            "clearSessionStopping" => undefined(mark_stopping(ctx, h, &first, false)),
            "getStarterAssistantMessage" => {
                let state = ui(ctx, h)?;
                map_get(&field(&state, "starterAssistantMessages")?, &first, "get().starterAssistantMessages")
            }
            "clearStarterAssistantPendingContext" => undefined(send::clear_starter_pending_context(ctx, h, &first)),
            "setCurrentSession" => undefined(drafts::set_current_session(ctx, h, &first, &second, &third)),
            "invalidateSessionSelection" => undefined(drafts::invalidate_session_selection(ctx, h, &first)),
            "openNewSessionDraft" => undefined(drafts::open_new_session_draft(ctx, h, &first)),
            "selectNewSessionDraft" => undefined(drafts::select_new_session_draft(ctx, h, &first)),
            "deleteNewSessionDraft" => undefined(drafts::delete_new_session_draft(ctx, h, &first)),
            "promoteDraftToSession" => undefined(drafts::promote_draft_to_session(ctx, h, &first)),
            "setNewSessionDraftTarget" => undefined(drafts::set_new_session_draft_target(ctx, h, &first)),
            "updateNewSessionDraftSendConfig" => undefined(drafts::update_new_session_draft_send_config(ctx, h, &first)),
            "setDraftPreserveDirectoryOverride" => undefined(drafts::set_draft_preserve_directory_override(ctx, h, &first)),
            "resolvePendingDraftWorktreeTarget" => undefined(drafts::resolve_pending_draft_worktree_target(ctx, h, &first, &second, &third)),
            "clearAbortPrompt" => undefined(set(ctx, h, &[("abortPromptSessionId", Value::Null), ("abortPromptExpiresAt", Value::Null)])),
            "clearError" => undefined(set(ctx, h, &[("error", Value::Null)])),
            "markSessionAsDevRyanCreated" => undefined(update(ctx, h, |_, state| {
                let next = copy_set(&field(state, "webUICreatedSessions")?, "s.webUICreatedSessions")?;
                set_add(&next, first.clone(), "next")?;
                Ok(record(&[("webUICreatedSessions", next)]))
            })),
            "isDevRyanCreatedSession" => {
                let state = ui(ctx, h)?;
                Ok(Value::Bool(set_has(
                    &field(&state, "webUICreatedSessions")?,
                    &first,
                    "get().webUICreatedSessions",
                )?))
            }
            "initializeNewDevRyanSession" | "pollForTokenUpdates" => Ok(Value::Undefined),
            "getWorktreeMetadata" => {
                let state = ui(ctx, h)?;
                map_get(&field(&state, "worktreeMetadata")?, &first, "get().worktreeMetadata")
            }
            "sendMessage" => send::send_message(ctx, h, args),
            "sendMessageToSession" => send::send_message_to_session(ctx, h, args),
            "createSessionFromAssistantMessage" => drafts::create_session_from_assistant_message(ctx, h, first),
            "getDirectoryForSession" => directory_for_session(ctx, h, &first),
            "getLastUserChoice" => last_user_choice(ctx, h, &first),
            "setSessionDirectory" => {
                let normalized = normalize_path(&second);
                undefined(update(ctx, h, |_, state| {
                    let next = copy_map(&field(state, "sessionDirectoryHints")?, "state.sessionDirectoryHints")?;
                    if truthy(&normalized) && !plant::on("sui-directory-hint-dropped") {
                        map_set(&next, first.clone(), normalized, "next")?;
                    } else {
                        map_delete(&next, &first, "next")?;
                    }
                    Ok(record(&[("sessionDirectoryHints", next)]))
                }))
            }
            "recordUserMessagePlanMode" => undefined(record_user_message_plan_mode(ctx, h, &first, &second, &third)),
            "isUserMessagePlanMode" => {
                let state = ui(ctx, h)?;
                let known = set_has(&field(&state, "planModeUserMessages")?, &first, "get().planModeUserMessages")?;
                Ok(Value::Bool(known != plant::on("sui-plan-message-inverted")))
            }
            "isPlanSourceImplemented" => is_plan_source_implemented(ctx, h, &first, &second),
            "markSessionPlanAvailable" => call_own(ctx, h, "markPlanProposed", std::slice::from_ref(&first)).map(|_| Value::Undefined),
            "isSessionPlanAvailable" => {
                let state = ui(ctx, h)?;
                let available = map_get(&field(&state, "sessionPlanAvailable")?, &first, "get().sessionPlanAvailable")?;
                if !available.is_nullish() {
                    return Ok(available);
                }
                let state = ui(ctx, h)?;
                Ok(Value::Bool(map_has(
                    &field(&state, "sessionPlanIndicator")?,
                    &first,
                    "get().sessionPlanIndicator",
                )?))
            }
            "markPlanProposed" => undefined(mark_plan(ctx, h, &first, &second, None)),
            "markPlanImplementing" => undefined(mark_plan(ctx, h, &first, &second, Some(&third))),
            "markPlanCompleted" => undefined(mark_plan_completed(ctx, h, &first, &second)),
            "markPlanImplementationRequested" => undefined(mark_plan_request(ctx, h, "implementedPlanRequests", &first)),
            "markPlanImplementationHandedOff" => undefined(mark_plan_request(ctx, h, "externallyHandedOffPlanRequests", &first)),
            "clearHandedOffPlanIndicator" => undefined(clear_handed_off_plan_indicator(ctx, h, &first, &second)),
            "retirePlanProposal" => undefined(retire_plan_proposal(ctx, h, &first, &second)),
            "markSessionTurnCompleted" => undefined(mark_session_turn_completed(ctx, h, &first, &second, &third)),
            "clearSessionTurnCompletion" => undefined(clear_session_turn_completion(ctx, h, &first)),
            "retireDeletedSession" => undefined(retire_deleted_session(ctx, h, &first)),
            "clearViewedPlanCompletion" => undefined(clear_viewed_plan_completion(ctx, h, &first)),
            "clearReadCompletionIndicators" => undefined(clear_read_completion_indicators(ctx, h, &first)),
            "rollbackPlanImplementation" => undefined(rollback_plan_implementation(ctx, h, args)),
            _ => Err(ctx.refuse(format!("{name}, which the Rust runner does not reproduce yet"))),
        }
    }
}

impl StoreFamily for SessionUiStore {
    const STORE: &'static str = "useSessionUIStore";
    const EXPORTS: &'static [&'static str] = &["buildPlanModeSyntheticInstruction", "restoreLiveConfigForSelectedDraft"];
    const BINDINGS: &'static [&'static str] = BINDINGS;
    const LET_BINDINGS: &'static [&'static str] = &[];
    const LOADS_THROUGH_PORTS: bool = true;

    /// The bindings and the actions; the state's data comes from the load's port calls (`loaded`).
    fn load(core: &mut Core) -> Self {
        let actions = ACTIONS.iter().map(|name| (*name, core.action(name, name))).collect();
        SessionUiStore {
            actions,
            storage: Value::Undefined,
            session_timers: new_map(),
            plan_timers: new_map(),
            controllers: Vec::new(),
            handle: Handle::new(),
        }
    }

    /// The module's body: the storage, the prewarm cleanup, the state, the store handed to the sync refs, the
    /// selection readers and the module's own listener.
    fn loaded(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        let storage = ctx.port("getSafeStorage", &[])?;
        unit.family.storage = storage.clone();
        // `cleanupStaleCursorDraftPrewarmSessions()`: `Date.now()` is no effect while the module loads.
        let raw = match call_member(ctx, &storage, "getItem", &[Value::str(CURSOR_DRAFT_PREWARM_STORAGE_KEY)], "safeStorage.getItem") {
            Ok(raw) => raw,
            Err(thrown) if ctx.halted() => return Err(thrown),
            Err(_) => Value::Null,
        };
        if truthy(&raw) {
            return Err(ctx.refuse("stored Cursor draft prewarm sessions while the module loads, which no recording has".into()));
        }
        let removed = call_member(
            ctx,
            &storage,
            "removeItem",
            &[Value::str(CURSOR_DRAFT_PREWARM_STORAGE_KEY)],
            "safeStorage.removeItem",
        );
        ignored(ctx, removed.map(|_| ()))?;
        let drafts = ctx.port("readPersistedDrafts", std::slice::from_ref(&storage))?;
        let plan_raw = match call_member(ctx, &storage, "getItem", &[Value::str(PLAN_MESSAGE_STATE_STORAGE_KEY)], "safeStorage.getItem") {
            Ok(raw) => raw,
            Err(thrown) if ctx.halted() => return Err(thrown),
            Err(_) => Value::Null,
        };
        if truthy(&plan_raw) {
            return Err(ctx.refuse("a stored plan message state while the module loads, which no recording has".into()));
        }
        let mut props = Props::default();
        props.set(s("currentSessionId"), Value::Null);
        props.set(s("pendingSessionId"), Value::Null);
        props.set(s("currentDraftId"), Value::Null);
        super::session_actions::spread_into(ctx, &mut props, &drafts, "readPersistedDrafts(safeStorage)")?;
        let members: Vec<(&str, Value)> = vec![
            ("newSessionDraft", drafts::default_draft()),
            ("abortPromptSessionId", Value::Null),
            ("abortPromptExpiresAt", Value::Null),
            ("error", Value::Null),
            ("worktreeMetadata", new_map()),
            ("sessionDirectoryHints", new_map()),
            ("availableWorktrees", array(Vec::new())),
            ("availableWorktreesByProject", new_map()),
            ("webUICreatedSessions", new_set()),
            ("sessionAbortFlags", new_map()),
            ("abortControllers", new_map()),
            ("stoppingSessions", new_map()),
            ("isLoading", Value::Bool(false)),
            ("lastLoadedDirectory", Value::Null),
            ("sessionPlanAvailable", new_map()),
            ("sessionCompletionIndicator", new_map()),
            ("starterAssistantMessages", new_map()),
            ("planModeUserMessages", new_set()),
            ("planModeUserMessagesBySession", new_map()),
            ("implementedPlanRequests", new_set()),
            ("externallyHandedOffPlanRequests", new_set()),
            ("sessionPlanIndicator", new_map()),
        ];
        for (key, value) in members {
            props.set(s(key), value);
        }
        for (name, action) in &unit.family.actions {
            props.set(s(name), action.clone());
        }
        unit.core.init(object(props));
        let hook = unit.core.export(Self::STORE).unwrap_or(Value::Undefined);
        ctx.port("setSessionUIStoreRef", &[hook])?;
        let read = unit.core.hand_to_port_at_load(READ_CURRENT, "readCurrentSession");
        let write = unit.core.hand_to_port_at_load(WRITE_PENDING, "writePendingSession");
        ctx.port("setRetentionSelectionReader", &[read, write])?;
        unit.core.subscribe_module(Rc::new(retention_listener));
        Ok(())
    }

    fn bind(&mut self, handle: Handle<Self>) {
        self.handle = handle;
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.session_timers.clone(), self.plan_timers.clone()]
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    /// The unit runs re-entrantly only (`run_detached`): a `Shared` unit never calls this.
    fn run(_unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, _callable: &Callable, _args: &[Value]) -> Js {
        Err(ctx.refuse("the session UI store's unit runs re-entrantly only".into()))
    }

    const REENTRANT: bool = true;

    fn run_detached(h: &H, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        match callable {
            Callable::Action(name) => Self::action(h, ctx, name, args),
            Callable::Export("buildPlanModeSyntheticInstruction") => Ok(plan_mode_instruction()),
            Callable::Export(name) => Err(ctx.refuse(format!("{name}, which the Rust runner does not reproduce yet"))),
            Callable::Handed("readCurrentSession", _) => {
                let state = ui(ctx, h)?;
                field(&state, "currentSessionId")
            }
            Callable::Handed("writePendingSession", _) => {
                let pending = arg(args, 0);
                let state = ui(ctx, h)?;
                if !strict_equals(&field(&state, "pendingSessionId")?, &pending) && !plant::on("sui-pending-session-unwritten") {
                    set(ctx, h, &[("pendingSessionId", pending)])?;
                }
                Ok(Value::Undefined)
            }
            Callable::Handed(_, captures) => ctx.call(&captures[0], args, "callback"),
            _ => Err(ctx.refuse("a function of the session UI store's module that is not ported".into())),
        }
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Shared::<SessionUiStore>::load())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_path_follows_the_module() {
        assert!(matches!(normalize_path(&Value::Undefined), Value::Null));
        assert!(matches!(normalize_path(&Value::str("  ")), Value::Null));
        assert!(normalize_path(&Value::str(" /repo/// ")).is_str("/repo"));
        assert!(normalize_path(&Value::str("\\\\repo\\a\\")).is_str("//repo/a"));
        assert!(normalize_path(&Value::str("/")).is_str("/"));
        assert!(normalize_path(&Value::str("//")).is_str(""));
    }
}
