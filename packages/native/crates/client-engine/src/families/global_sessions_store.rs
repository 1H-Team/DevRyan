//! `packages/ui/src/stores/useGlobalSessionsStore.ts` (family `global-sessions-store`, package C24): every session of
//! every project, active and archived, with the active ones by directory. A zustand store (`activeSessions`,
//! `archivedSessions`, `sessionsByDirectory`, `hasLoaded`, `status` and eight actions) beside seven module bindings:
//! `inflightLoad` (the load every caller shares), `postMutationRefreshRequested` and `postMutationRefreshPromise` (the
//! refresh queued after mutations), and two overlays a snapshot is reconciled with, each a Map with its version counter:
//! `membershipMutationShadow` (archive, delete and unarchive in flight) and `lifecycleShadow` (remote lifecycle events
//! not yet confirmed, at most 1,000, the oldest dropped first). Inlined: `stores/globalSessions.ts` (the history pages),
//! `sync/retry.ts`, and the pure session-recency, display-session and sessionTitles (`session_record.rs`).
//!
//! - A load (`loadSessions`) is an async function: a load in flight is handed back (its promise adopted: two jobs);
//!   else the status set to `loading`, then the async arrow the module holds in `inflightLoad` (assigned once the
//!   arrow's call returned: a synchronous throw of `getSdkClient` would run its `finally` first and leave the settled
//!   promise there). The arrow takes the API client's SDK client (`opencodeClient.getSdkClient()`, a port; its answer a
//!   port object) and pages through `experimental.session.list`, each page through `retry` (five attempts, 500 ms
//!   doubling up to 4 s, transient errors only); the result's members are read as the TypeScript reads them (each read
//!   of a port object a `read` effect; `result.response` twice when it fails, `data` three times when it holds a list).
//!   The next cursor comes from the result's own `headers` (a `get` function, or a record), else the last decoded
//!   session's `time.updated`. The sessions split into active and archived, are reconciled with the overlays and set
//!   (`applySnapshot`); a failure keeps the state's lists (the active ones merged with the fallback) and sets `error`.
//! - `queueGlobalSessionsRefreshAfterMutation` runs a loop of loads while a request is pending; its `.finally` is an
//!   engine-dependent site (`promise::ENGINE_DEPENDENT_SITES`, `global-sessions-store.queueRefresh`): the derived
//!   promise is what every caller gets, so its settlement's job count is observable.
//!
//! The family's code borrows the unit only between port calls and store notifications (`StoreFamily::REENTRANT`): its
//! promise jobs reach the unit after the step returned, and a test's listener may call back into the store.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::number;
use crate::js::{
    Js, Kind, Obj, Props, Proto, Str, Value, error, get, iterate, s, same_value_zero, spread, spread_into, strict_equals, string, to_number, to_string, truthy,
    type_of,
};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::arg;
use super::session_record::{
    decode_display_session, is_strictly_older_session, merge_session_lifecycle, merge_session_preserving_meaningful_title, read_session_lifecycle,
    resolve_session_lifecycle, retain_session_lifecycle, same_session_lifecycle,
};
use super::store::{
    Callable, Core, Handle, Shared, StoreFamily, Unit, copy_map, detached_state, map_delete, map_entries, map_get, map_set, map_size, new_map, record,
    update_detached, with_unit,
};

/// The module's function exports besides the store, in module order.
pub const EXPORTS: &[&str] = &[
    "resolveGlobalSessionDirectory",
    "applyGlobalSessionLifecycleEvent",
    "captureGlobalSessionLifecycleRevision",
    "isGlobalSessionDeletionPending",
    "resetGlobalSessionLifecycleOverlayForTest",
    "beginGlobalSessionMembershipMutation",
    "settleGlobalSessionMembershipMutation",
    "queueGlobalSessionsRefreshAfterMutation",
    "ensureGlobalSessionsLoaded",
    "refreshGlobalSessions",
];

/// The module ports (export names; the port map names the modules).
pub const PORTS: &[&str] = &["opencodeClient"];

/// The module state bindings (the port map's order).
pub const BINDINGS: &[&str] = &[
    "inflightLoad",
    "postMutationRefreshRequested",
    "postMutationRefreshPromise",
    "nextMembershipMutationVersion",
    "membershipMutationShadow",
    "nextLifecycleVersion",
    "lifecycleShadow",
];

const PAGE_SIZE: f64 = 200.0;
const LIFECYCLE_SHADOW_LIMIT: usize = 1_000;
const RETRY_ATTEMPTS: u32 = 5;
const RETRY_DELAY_MS: f64 = 500.0;
const RETRY_FACTOR: f64 = 2.0;
const RETRY_MAX_DELAY_MS: f64 = 4_000.0;
const NEXT_CURSOR_HEADER: &str = "x-next-cursor";

type H = Handle<GlobalSessionsStore>;

/// The module.
pub struct GlobalSessionsStore {
    inflight_load: Value,
    refresh_requested: Value,
    refresh_promise: Value,
    next_membership_version: Value,
    membership_shadow: Value,
    next_lifecycle_version: Value,
    lifecycle_shadow: Value,
    handle: H,
}

fn plain(props: Props) -> Value {
    Value::Object(Obj::new(Kind::Object(Proto::Object), props))
}

fn array(items: Vec<Value>) -> Value {
    Value::Object(Obj::array(items))
}

fn same(left: &Value, right: &Value) -> bool {
    strict_equals(left, right)
}

/// The module bindings, read or written with the unit borrowed for that moment only.
fn module<T>(ctx: &mut Ctx<'_>, h: &H, run: impl FnOnce(&mut GlobalSessionsStore) -> Js<T>) -> Js<T> {
    with_unit(ctx, h, |unit, _| run(&mut unit.family))
}

// ---------------------------------------------------------------- paths, signatures and lists

/// `normalizePath(value)`: a string trimmed (`null` when empty), backslashes as slashes, trailing slashes dropped
/// unless it is `/` itself (`///` gives the empty string).
fn normalize_path(value: &Value) -> Option<Str> {
    let Value::String(text) = value else { return None };
    let trimmed = string::trim(text);
    if trimmed.is_empty() {
        return None;
    }
    let slash = u16::from(b'/');
    let replaced: Vec<u16> = if plant::on("gs-path-backslash-kept") {
        trimmed.to_vec()
    } else {
        trimmed.iter().map(|unit| if *unit == u16::from(b'\\') { slash } else { *unit }).collect()
    };
    if replaced[..] == [slash] {
        return Some(replaced.into());
    }
    if replaced.len() > 1 && !plant::on("gs-path-trailing-slash-kept") {
        let end = replaced.iter().rposition(|unit| *unit != slash).map_or(0, |last| last + 1);
        return Some(replaced[..end].to_vec().into());
    }
    Some(replaced.into())
}

/// `resolveGlobalSessionDirectory(session)`: the directory, else the project's worktree.
fn resolve_directory(session: &Value) -> Js<Option<Str>> {
    let directory = get(session, "directory", "record.directory")?;
    let directory = if directory.is_nullish() { Value::Null } else { directory };
    if let Some(found) = normalize_path(&directory) {
        return Ok(Some(found));
    }
    if plant::on("gs-worktree-ignored") {
        return Ok(None);
    }
    let project = get(session, "project", "record.project")?;
    let worktree = if project.is_nullish() {
        Value::Undefined
    } else {
        get(&project, "worktree", "record.project?.worktree")?
    };
    Ok(normalize_path(&if worktree.is_nullish() { Value::Null } else { worktree }))
}

fn directory_value(found: Option<Str>) -> Value {
    found.map_or(Value::Null, Value::String)
}

/// `value ?? fallback`, as a string for the signature's `join(':')`.
fn part(value: &Value, fallback: &str) -> Js<Vec<u16>> {
    if value.is_nullish() {
        return Ok(fallback.encode_utf16().collect());
    }
    Ok(to_string(value)?.to_vec())
}

/// `session.time?.<key> ?? 0`.
fn time_part(time: &Value, key: &str) -> Js<Vec<u16>> {
    let value = if time.is_nullish() {
        Value::Undefined
    } else {
        get(time, key, "session.time")?
    };
    part(&value, "0")
}

/// `getSessionSignature(session)`: what decides whether two records of a session differ.
fn signature(session: &Value) -> Js<Vec<u16>> {
    let lifecycle = read_session_lifecycle(session)?;
    let time = get(session, "time", "session.time")?;
    let id = get(session, "id", "session.id")?;
    let mut parts: Vec<Vec<u16>> = vec![
        if id.is_nullish() { Vec::new() } else { to_string(&id)?.to_vec() },
        part(&get(session, "title", "session.title")?, "")?,
        time_part(&time, "created")?,
        time_part(&time, "updated")?,
    ];
    if !plant::on("gs-signature-archive-ignored") {
        parts.push(time_part(&time, "archived")?);
    }
    parts.push(s(if truthy(&get(session, "share", "session.share")?) { "1" } else { "0" }).to_vec());
    parts.push(resolve_directory(session)?.map_or_else(Vec::new, |found| found.to_vec()));
    let number = |value: Option<f64>| value.map_or_else(Vec::new, |found| number::to_string(found).encode_utf16().collect());
    parts.push(number(lifecycle.busy));
    parts.push(number(lifecycle.idle));
    if !plant::on("gs-signature-viewed-ignored") {
        parts.push(number(lifecycle.viewed));
    }
    parts.push(match &lifecycle.outcome {
        Some(outcome) => to_string(outcome)?.to_vec(),
        None => Vec::new(),
    });
    parts.push(match &lifecycle.fork {
        Some(fork) => {
            let boundary = get(fork, "boundary", "lifecycle.fork.boundary")?;
            let mut text = to_string(&get(fork, "sessionID", "lifecycle.fork.sessionID")?)?.to_vec();
            text.push(u16::from(b'/'));
            text.extend_from_slice(&to_string(&get(&boundary, "type", "lifecycle.fork.boundary.type")?)?);
            text.push(u16::from(b'/'));
            text.extend_from_slice(&to_string(&get(&boundary, "messageID", "lifecycle.fork.boundary.messageID")?)?);
            text
        }
        None => Vec::new(),
    });
    Ok(parts.join(&u16::from(b':')))
}

fn same_signature(left: &Value, right: &Value) -> Js<bool> {
    Ok(signature(left)? == signature(right)?)
}

/// The elements of an array the module walks (`for...of`, `map`, `filter`, `find`).
fn items(list: &Value, expression: &str) -> Js<Vec<Value>> {
    iterate(list, expression)
}

fn id_of(session: &Value) -> Js {
    get(session, "id", "session.id")
}

/// `sameSessionList(prev, next)`.
fn same_list(prev: &Value, next: &Value) -> Js<bool> {
    if same(prev, next) {
        return Ok(true);
    }
    let (prev, next) = (items(prev, "prev")?, items(next, "next")?);
    if prev.len() != next.len() {
        return Ok(false);
    }
    for (left, right) in prev.iter().zip(&next) {
        if !same_signature(left, right)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// A Set of ids, as the module builds and reads one (`has` by SameValueZero).
#[derive(Default)]
struct Ids(Vec<Value>);

impl Ids {
    fn add(&mut self, id: Value) {
        if !self.has(&id) {
            self.0.push(id);
        }
    }

    fn has(&self, id: &Value) -> bool {
        self.0.iter().any(|known| same_value_zero(known, id))
    }

    fn of(values: Vec<Value>) -> Ids {
        let mut ids = Ids::default();
        for value in values {
            ids.add(value);
        }
        ids
    }
}

/// `ids instanceof Set ? ids : new Set(ids)`.
fn id_set(ids: &Value) -> Js<Ids> {
    Ok(Ids::of(iterate(ids, "new Set(ids)")?))
}

/// `new Map(list.map((session) => [session.id, session]))`: a later session with an id wins its value.
struct ById(Vec<(Value, Value)>);

impl ById {
    fn of(list: &[Value]) -> Js<ById> {
        let mut by_id = ById(Vec::new());
        for session in list {
            by_id.set(id_of(session)?, session.clone());
        }
        Ok(by_id)
    }

    fn set(&mut self, key: Value, value: Value) {
        match self.0.iter_mut().find(|(known, _)| same_value_zero(known, &key)) {
            Some(entry) => entry.1 = value,
            None => self.0.push((key, value)),
        }
    }

    fn get(&self, key: &Value) -> Value {
        self.0
            .iter()
            .find(|(known, _)| same_value_zero(known, key))
            .map_or(Value::Undefined, |(_, value)| value.clone())
    }

    fn has(&self, key: &Value) -> bool {
        self.0.iter().any(|(known, _)| same_value_zero(known, key))
    }
}

/// `buildSessionsByDirectory(sessions)`.
fn build_by_directory(sessions: &Value) -> Js {
    let mut directories: Vec<(Value, Vec<Value>)> = Vec::new();
    for session in items(sessions, "sessions")? {
        let Some(directory) = resolve_directory(&session)? else { continue };
        if directory.is_empty() && !plant::on("gs-empty-directory-grouped") {
            // `if (!directory) continue`: the empty string is falsy.
            continue;
        }
        let directory = Value::String(directory);
        match directories.iter_mut().find(|(known, _)| same_value_zero(known, &directory)) {
            Some((_, list)) => list.push(session),
            None => directories.push((directory, vec![session])),
        }
    }
    Ok(Value::Object(Obj::new(
        Kind::Map(directories.into_iter().map(|(key, list)| (key, array(list))).collect()),
        Props::default(),
    )))
}

/// `sessions.findIndex((candidate) => candidate.id === session.id)`.
fn find_index(list: &[Value], id: &Value) -> Js<Option<usize>> {
    for (at, candidate) in list.iter().enumerate() {
        if same(&id_of(candidate)?, id) {
            return Ok(Some(at));
        }
    }
    Ok(None)
}

/// `list.find((candidate) => candidate.id === id)`.
fn find(list: &Value, id: &Value, expression: &str) -> Js {
    let list = items(list, expression)?;
    Ok(find_index(&list, id)?.map_or(Value::Undefined, |at| list[at].clone()))
}

/// `upsertSessionIntoList(sessions, session)`.
fn upsert_into_list(sessions: &Value, session: &Value) -> Js {
    let list = items(sessions, "sessions")?;
    let Some(at) = find_index(&list, &id_of(session)?)? else {
        if plant::on("gs-upsert-appended") {
            let mut next = list;
            next.push(session.clone());
            return Ok(array(next));
        }
        let mut next = vec![session.clone()];
        next.extend(list);
        return Ok(array(next));
    };
    let current = list[at].clone();
    let replacement = if is_strictly_older_session(session, &current)? && !plant::on("gs-upsert-older-wins") {
        retain_session_lifecycle(&merge_session_preserving_meaningful_title(session, &current)?, session)?
    } else {
        merge_session_lifecycle(&current, &merge_session_preserving_meaningful_title(&current, session)?)?
    };
    if same_signature(&current, &replacement)? {
        return Ok(sessions.clone());
    }
    let mut next = list;
    next[at] = replacement;
    Ok(array(next))
}

/// `removeSessionsFromList(sessions, ids)`: the list itself when it holds none of them.
fn remove_from_list(sessions: &Value, ids: &Ids) -> Js {
    let list = items(sessions, "sessions")?;
    let mut removed = false;
    let mut kept = Vec::with_capacity(list.len());
    for session in list {
        if ids.has(&id_of(&session)?) {
            removed = true;
            continue;
        }
        kept.push(session);
    }
    Ok(if removed { array(kept) } else { sessions.clone() })
}

/// `{ ...session, time: { ...session.time, archived: archivedAt } }`.
fn mark_archived(session: &Value, archived_at: &Value) -> Js {
    let time = spread(&get(session, "time", "session.time")?);
    if !plant::on("gs-archive-time-unset") {
        time.borrow_mut().props.set(s("archived"), archived_at.clone());
    }
    let next = spread(session);
    next.borrow_mut().props.set(s("time"), Value::Object(time));
    Ok(Value::Object(next))
}

/// `{ ...session, time }` with `time` a copy without `archived`.
fn mark_unarchived(session: &Value) -> Js {
    let time = spread(&get(session, "time", "session.time")?);
    if !plant::on("gs-unarchive-time-kept") {
        time.borrow_mut().props.remove(&s("archived"));
    }
    let next = spread(session);
    next.borrow_mut().props.set(s("time"), Value::Object(time));
    Ok(Value::Object(next))
}

/// `prependDesiredSessions(sessions, desiredSessions)`.
fn prepend_desired(sessions: &Value, desired: Vec<Value>) -> Js {
    if desired.is_empty() {
        return Ok(sessions.clone());
    }
    let mut ids = Ids::default();
    for session in &desired {
        ids.add(id_of(session)?);
    }
    let mut next = desired;
    for session in items(sessions, "sessions")? {
        if !ids.has(&id_of(&session)?) {
            next.push(session);
        }
    }
    Ok(array(next))
}

/// `{ activeSessions, archivedSessions }`.
fn load_result(active: Value, archived: Value) -> Value {
    record(&[("activeSessions", active), ("archivedSessions", archived)])
}

/// `GlobalSessionsSnapshotCompleteness`: the module's own (`COMPLETE_GLOBAL_SNAPSHOT`, the failed load's) or the
/// caller's object, whose members are read only where the module reads them.
enum Completeness {
    Known(bool),
    Given(Value),
}

impl Completeness {
    const COMPLETE: Completeness = Completeness::Known(true);

    /// `completeness.activeComplete && completeness.archivedComplete`.
    fn whole(&self) -> Js<bool> {
        if plant::on("gs-completeness-ignored") {
            return Ok(true);
        }
        match self {
            Completeness::Known(whole) => Ok(*whole),
            Completeness::Given(value) => Ok(truthy(&get(value, "activeComplete", "completeness.activeComplete")?)
                && truthy(&get(value, "archivedComplete", "completeness.archivedComplete")?)),
        }
    }
}

// ---------------------------------------------------------------- the overlays

/// `isMembershipMutationConfirmed(sessionID, intent, activeById, archivedById, completeness)`.
fn membership_confirmed(id: &Value, intent: &Value, active: &ById, archived: &ById, completeness: &Completeness) -> Js<bool> {
    let succeeded = get(intent, "phase", "intent.phase")?.is_str("succeeded") || plant::on("gs-membership-pending-confirmed");
    if !succeeded || !completeness.whole()? {
        return Ok(false);
    }
    let (is_active, is_archived) = (active.has(id), archived.has(id));
    let kind = get(intent, "kind", "intent.kind")?;
    if kind.is_str("archive") {
        return Ok(!is_active && is_archived);
    }
    if kind.is_str("unarchive") {
        return Ok(is_active && !is_archived);
    }
    Ok(!is_active && !is_archived)
}

/// `reconcileMembershipMutationShadow(activeSessions, archivedSessions, completeness)`.
fn reconcile_membership(shadow: &Value, active: Value, archived: Value, completeness: &Completeness) -> Js<(Value, Value)> {
    if map_size(shadow, "membershipMutationShadow")? == 0 {
        return Ok((active, archived));
    }
    let active_by_id = ById::of(&items(&active, "activeSessions")?)?;
    let archived_by_id = ById::of(&items(&archived, "archivedSessions")?)?;
    let mut protected = Ids::default();
    let (mut desired_active, mut desired_archived) = (Vec::new(), Vec::new());
    for (id, intent) in map_entries(shadow, "membershipMutationShadow")? {
        if membership_confirmed(&id, &intent, &active_by_id, &archived_by_id, completeness)? {
            map_delete(shadow, &id, "membershipMutationShadow")?;
            continue;
        }
        protected.add(id.clone());
        let kind = get(&intent, "kind", "intent.kind")?;
        let found = if kind.is_str("archive") {
            archived_by_id.get(&id)
        } else if kind.is_str("unarchive") {
            active_by_id.get(&id)
        } else {
            continue;
        };
        let desired = if !found.is_nullish() && !plant::on("gs-membership-snapshot-ignored") {
            found
        } else {
            get(&intent, "desiredSession", "intent.desiredSession")?
        };
        if truthy(&desired) {
            if kind.is_str("archive") {
                desired_archived.push(desired);
            } else {
                desired_active.push(desired);
            }
        }
    }
    if protected.0.is_empty() {
        return Ok((active, archived));
    }
    Ok((
        prepend_desired(&remove_from_list(&active, &protected)?, desired_active)?,
        prepend_desired(&remove_from_list(&archived, &protected)?, desired_archived)?,
    ))
}

/// `intent.version <= requestLifecycleRevision` for the numbers the module counts with.
fn at_or_before(version: &Value, revision: &Value) -> Js<bool> {
    match (version, revision) {
        (Value::Number(version), Value::Number(revision)) => Ok(if plant::on("gs-revision-strict") {
            version < revision
        } else {
            version <= revision
        }),
        _ => Err(error(
            "TypeError",
            "client-engine: a lifecycle version or revision that is no number is not reproduced",
        )),
    }
}

/// `hasNewerSessionLifecycle(current, incoming)`.
fn has_newer_lifecycle(current: &Value, incoming: &Value) -> Js<bool> {
    Ok(!same_session_lifecycle(
        &read_session_lifecycle(current)?,
        &resolve_session_lifecycle(current, incoming)?,
    )?)
}

/// `isLifecycleUpsertConfirmed(intent, activeById, archivedById, completeness)`.
fn upsert_confirmed(intent_session: &Value, active: &ById, archived: &ById, completeness: &Completeness) -> Js<bool> {
    if !completeness.whole()? {
        return Ok(false);
    }
    let time = get(intent_session, "time", "intent.session.time")?;
    let expects_archived = !time.is_nullish() && truthy(&get(&time, "archived", "intent.session.time?.archived")?);
    let id = id_of(intent_session)?;
    let snapshot = if expects_archived { archived.get(&id) } else { active.get(&id) };
    if !truthy(&snapshot) {
        return Ok(false);
    }
    Ok(same_signature(&snapshot, intent_session)?
        || (is_strictly_older_session(intent_session, &snapshot)?
            && (!has_newer_lifecycle(&snapshot, intent_session)? || plant::on("gs-confirm-ignores-lifecycle"))))
}

/// `reconcileLifecycleShadow(activeSessions, archivedSessions, completeness, requestLifecycleRevision)`.
fn reconcile_lifecycle(shadow: &Value, active: Value, archived: Value, completeness: &Completeness, revision: &Value) -> Js<(Value, Value)> {
    if map_size(shadow, "lifecycleShadow")? == 0 {
        return Ok((active, archived));
    }
    let active_by_id = ById::of(&items(&active, "activeSessions")?)?;
    let archived_by_id = ById::of(&items(&archived, "archivedSessions")?)?;
    let mut protected = Ids::default();
    let (mut desired_active, mut desired_archived) = (Vec::new(), Vec::new());
    for (id, intent) in map_entries(shadow, "lifecycleShadow")? {
        if at_or_before(&get(&intent, "version", "intent.version")?, revision)? && completeness.whole()? {
            map_delete(shadow, &id, "lifecycleShadow")?;
            continue;
        }
        let is_delete = get(&intent, "kind", "intent.kind")?.is_str("delete");
        let confirmed = if is_delete {
            completeness.whole()? && !active_by_id.has(&id) && !archived_by_id.has(&id)
        } else {
            upsert_confirmed(&get(&intent, "session", "intent.session")?, &active_by_id, &archived_by_id, completeness)?
        };
        if confirmed {
            map_delete(shadow, &id, "lifecycleShadow")?;
            continue;
        }
        protected.add(id.clone());
        if is_delete {
            continue;
        }
        let intent_session = get(&intent, "session", "intent.session")?;
        let found = active_by_id.get(&id);
        let snapshot = if found.is_nullish() { archived_by_id.get(&id) } else { found };
        let desired = if !truthy(&snapshot) {
            intent_session
        } else if is_strictly_older_session(&intent_session, &snapshot)? && !plant::on("gs-lifecycle-intent-wins") {
            merge_session_lifecycle(&intent_session, &snapshot)?
        } else {
            retain_session_lifecycle(&intent_session, &snapshot)?
        };
        let time = get(&desired, "time", "desiredSession.time")?;
        if !time.is_nullish() && truthy(&get(&time, "archived", "desiredSession.time?.archived")?) {
            desired_archived.push(desired);
        } else {
            desired_active.push(desired);
        }
    }
    if protected.0.is_empty() {
        return Ok((active, archived));
    }
    Ok((
        prepend_desired(&remove_from_list(&active, &protected)?, desired_active)?,
        prepend_desired(&remove_from_list(&archived, &protected)?, desired_archived)?,
    ))
}

/// `reconcileSnapshotShadows(...)`: the membership overlay, then the lifecycle one.
fn reconcile(ctx: &mut Ctx<'_>, h: &H, active: Value, archived: Value, completeness: &Completeness, revision: &Value) -> Js<(Value, Value)> {
    let (membership, lifecycle) = module(ctx, h, |module| Ok((module.membership_shadow.clone(), module.lifecycle_shadow.clone())))?;
    let (active, archived) = if plant::on("gs-membership-unreconciled") {
        (active, archived)
    } else {
        reconcile_membership(&membership, active, archived, completeness)?
    };
    if plant::on("gs-lifecycle-unreconciled") {
        return Ok((active, archived));
    }
    reconcile_lifecycle(&lifecycle, active, archived, completeness, revision)
}

/// `recordLifecycleIntent(sessionID, intent)`: the intent moved to the end with the next version; the oldest dropped
/// while there are more than 1,000 (stopping at a first key that is no string).
fn record_lifecycle_intent(ctx: &mut Ctx<'_>, h: &H, id: &Value, session: Option<Value>) -> Js<()> {
    module(ctx, h, |module| {
        let shadow = module.lifecycle_shadow.clone();
        if !plant::on("gs-intent-order-kept") {
            map_delete(&shadow, id, "lifecycleShadow")?;
        }
        let version = Value::Number(to_number(&module.next_lifecycle_version) + 1.0);
        module.next_lifecycle_version = version.clone();
        let intent = match session {
            Some(session) => record(&[("kind", Value::str("upsert")), ("version", version), ("session", session)]),
            None => record(&[("kind", Value::str("delete")), ("version", version)]),
        };
        map_set(&shadow, id.clone(), intent, "lifecycleShadow")?;
        while map_size(&shadow, "lifecycleShadow")? > LIFECYCLE_SHADOW_LIMIT {
            let Some((oldest, _)) = map_entries(&shadow, "lifecycleShadow")?.into_iter().next() else {
                break;
            };
            if !matches!(oldest, Value::String(_)) {
                break;
            }
            map_delete(&shadow, &oldest, "lifecycleShadow")?;
        }
        Ok(())
    })
}

/// `removeSessionsFromDirectoryMap(directories, removedSessions)`: the Map itself when nothing changes.
fn remove_from_directories(directories: &Value, removed: &[Value]) -> Js {
    if removed.is_empty() {
        return Ok(directories.clone());
    }
    let mut by_directory: Vec<(Value, Ids)> = Vec::new();
    for session in removed {
        let Some(directory) = resolve_directory(session)? else { continue };
        if directory.is_empty() {
            continue;
        }
        let directory = Value::String(directory);
        let id = id_of(session)?;
        match by_directory.iter_mut().find(|(known, _)| same_value_zero(known, &directory)) {
            Some((_, ids)) => ids.add(id),
            None => by_directory.push((directory, Ids::of(vec![id]))),
        }
    }
    if by_directory.is_empty() {
        return Ok(directories.clone());
    }
    let mut changed = false;
    let next = copy_map(directories, "new Map(directories)")?;
    for (directory, ids) in by_directory {
        let current = map_get(directories, &directory, "directories")?;
        if !truthy(&current) {
            continue;
        }
        let current = items(&current, "currentSessions")?;
        let mut kept = Vec::with_capacity(current.len());
        for session in &current {
            if !ids.has(&id_of(session)?) {
                kept.push(session.clone());
            }
        }
        if kept.len() == current.len() {
            continue;
        }
        changed = true;
        if kept.is_empty() && !plant::on("gs-empty-directory-kept") {
            map_delete(&next, &directory, "next")?;
        } else {
            map_set(&next, directory, array(kept), "next")?;
        }
    }
    Ok(if changed { next } else { directories.clone() })
}

/// `mergeSessionLists(existing, incoming)`.
fn merge_lists(existing: &Value, incoming: &Value) -> Js {
    if !truthy(incoming) {
        return Ok(existing.clone());
    }
    let incoming_list = items(incoming, "incoming")?;
    if incoming_list.is_empty() {
        return Ok(existing.clone());
    }
    let existing_list = items(existing, "existing")?;
    if existing_list.is_empty() {
        return Ok(incoming.clone());
    }
    let mut by_id = ById::of(&existing_list)?;
    for session in &incoming_list {
        let id = id_of(session)?;
        let current = by_id.get(&id);
        let merged = if plant::on("gs-fallback-replaces") {
            session.clone()
        } else {
            merge_session_lifecycle(&current, &merge_session_preserving_meaningful_title(&current, session)?)?
        };
        by_id.set(id, merged);
    }
    let mut ordered = Vec::new();
    let mut seen = Ids::default();
    for session in &existing_list {
        let id = id_of(session)?;
        let next = by_id.get(&id);
        if !truthy(&next) {
            continue;
        }
        ordered.push(next);
        seen.add(id);
    }
    for session in &incoming_list {
        let id = id_of(session)?;
        if seen.has(&id) {
            continue;
        }
        let next = by_id.get(&id);
        if truthy(&next) {
            ordered.push(next);
            seen.add(id);
        }
    }
    Ok(array(ordered))
}

/// The module's `applySnapshot(state, activeSessions, archivedSessions, status)`: the state itself when nothing changes.
fn apply_snapshot(state: &Value, active: &Value, archived: &Value, status: &Value) -> Js {
    let state_active = get(state, "activeSessions", "state.activeSessions")?;
    let state_archived = get(state, "archivedSessions", "state.archivedSessions")?;
    let mut current = items(&state_active, "state.activeSessions")?;
    current.extend(items(&state_archived, "state.archivedSessions")?);
    let current_by_id = ById::of(&current)?;
    let preserve = |list: &Value, expression: &str| -> Js {
        let mut out = Vec::new();
        for session in items(list, expression)? {
            let current = if plant::on("gs-snapshot-title-unpreserved") {
                Value::Undefined
            } else {
                current_by_id.get(&id_of(&session)?)
            };
            out.push(merge_session_lifecycle(
                &current,
                &merge_session_preserving_meaningful_title(&current, &session)?,
            )?);
        }
        Ok(array(out))
    };
    let preserved_active = preserve(active, "activeSessions")?;
    let preserved_archived = preserve(archived, "archivedSessions")?;
    let next_active = if same_list(&state_active, &preserved_active)? {
        state_active.clone()
    } else {
        preserved_active
    };
    let next_archived = if same_list(&state_archived, &preserved_archived)? {
        state_archived.clone()
    } else {
        preserved_archived
    };
    let state_directories = get(state, "sessionsByDirectory", "state.sessionsByDirectory")?;
    let next_directories = if same(&next_active, &state_active) && !plant::on("gs-snapshot-directories-rebuilt") {
        state_directories.clone()
    } else {
        build_by_directory(&next_active)?
    };
    if same(&next_active, &state_active)
        && same(&next_archived, &state_archived)
        && same(&next_directories, &state_directories)
        && truthy(&get(state, "hasLoaded", "state.hasLoaded")?)
        && (same(&get(state, "status", "state.status")?, status) || plant::on("gs-snapshot-status-unchecked"))
    {
        return Ok(state.clone());
    }
    Ok(record(&[
        ("activeSessions", next_active),
        ("archivedSessions", next_archived),
        ("sessionsByDirectory", next_directories),
        ("hasLoaded", Value::Bool(true)),
        ("status", status.clone()),
    ]))
}

// ---------------------------------------------------------------- the history pages (globalSessions.ts, retry.ts)

/// `readResponseHeader(response, header)`: the result's own `headers`, through `get` or as a record.
fn read_header(ctx: &mut Ctx<'_>, response: &Value, header: &str) -> Js {
    if !truthy(response) || type_of(response) != "object" {
        return Ok(Value::Null);
    }
    let headers = ctx.member(response, "headers", "container.headers")?;
    if !truthy(&headers) || type_of(&headers) != "object" {
        return Ok(Value::Null);
    }
    let get_member = ctx.member(&headers, "get", "maybeGet.get")?;
    if type_of(&get_member) == "function" {
        let get_member = ctx.member(&headers, "get", "maybeGet.get")?;
        return ctx.call(&get_member, &[Value::str(header)], "maybeGet.get");
    }
    let direct = ctx.member(&headers, header, "maybeRecord[header]")?;
    let direct = if direct.is_nullish() {
        let lower = String::from_utf16_lossy(&string::to_lower_case(&s(header)));
        ctx.member(&headers, &lower, "maybeRecord[header.toLowerCase()]")?
    } else {
        direct
    };
    Ok(if matches!(direct, Value::String(_)) { direct } else { Value::Null })
}

/// `toNumber(value)`: a finite number from a truthy value, else `null` (`None`).
fn header_number(ctx: &mut Ctx<'_>, value: &Value) -> Js<Option<f64>> {
    if !truthy(value) {
        return Ok(None);
    }
    if matches!(value, Value::Object(_)) {
        return Err(ctx.refuse("Number() of a header answer that is an object".into()));
    }
    let parsed = to_number(value);
    Ok(parsed.is_finite().then_some(parsed))
}

/// What one history load's pages share.
struct Pages {
    sdk: Value,
    task: Obj,
    all: RefCell<Vec<Value>>,
    seen: RefCell<Ids>,
    cursor: Cell<Option<f64>>,
}

/// `listGlobalSessionPages(sdk, { archived: true, pageSize: PAGE_SIZE })`: the async function's promise.
fn list_pages(ctx: &mut Ctx<'_>, sdk: Value) -> Js<Obj> {
    promise::async_call(ctx, move |ctx, task| {
        let pages = Rc::new(Pages {
            sdk,
            task: task.clone(),
            all: RefCell::new(Vec::new()),
            seen: RefCell::new(Ids::default()),
            cursor: Cell::new(None),
        });
        next_page(ctx, &pages)
    })
}

/// One turn of the `while (true)` loop: the page's request through `retry`, awaited.
fn next_page(ctx: &mut Ctx<'_>, pages: &Rc<Pages>) -> Js<Flow> {
    let request = retry(ctx, pages.sdk.clone(), pages.cursor.get())?;
    let (resumed, task) = (pages.clone(), pages.task.clone());
    promise::await_value(ctx, &task, Value::Object(request), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        page_answered(ctx, &resumed, outcome?)
    })
}

/// The loop's body after its `await`: the page decoded and appended, and the next cursor or the end.
fn page_answered(ctx: &mut Ctx<'_>, pages: &Rc<Pages>, response: Value) -> Js<Flow> {
    let data = ctx.member(&response, "data", "response.data")?;
    let raw = if matches!(&data, Value::Object(object) if object.is_array()) {
        ctx.member(&response, "data", "response.data")?
    } else if matches!(&data, Value::Object(object) if matches!(object.borrow().kind, Kind::Port(_))) {
        return Err(ctx.refuse("a session history page whose data is a port object".into()));
    } else {
        array(Vec::new())
    };
    let raw = items(&raw, "rawPayload")?;
    let finished = |pages: &Rc<Pages>| Ok(Flow::Return(array(pages.all.borrow().clone())));
    if raw.is_empty() {
        return finished(pages);
    }
    let mut payload = Vec::new();
    for value in &raw {
        let session = if plant::on("gs-pages-undecoded") {
            value.clone()
        } else {
            decode_display_session(value)?
        };
        if truthy(&session) {
            payload.push(session);
        }
    }
    let mut appended = 0usize;
    for session in &payload {
        let id = id_of(session)?;
        if pages.seen.borrow().has(&id) && !plant::on("gs-pages-duplicates-kept") {
            continue;
        }
        pages.seen.borrow_mut().add(id);
        pages.all.borrow_mut().push(session.clone());
        appended += 1;
    }
    let page_size = if plant::on("gs-pages-size-off-by-one") { PAGE_SIZE + 1.0 } else { PAGE_SIZE };
    if (raw.len() as f64) < page_size {
        return finished(pages);
    }
    let header = if plant::on("gs-pages-header-ignored") {
        Value::Null
    } else {
        read_header(ctx, &response, NEXT_CURSOR_HEADER)?
    };
    let header_cursor = header_number(ctx, &header)?;
    let last_updated = match payload.last() {
        Some(last) => get(
            &get(last, "time", "payload[payload.length - 1]?.time")?,
            "updated",
            "payload[payload.length - 1]?.time.updated",
        )?,
        None => Value::Undefined,
    };
    let next_cursor = header_cursor.or(match last_updated {
        Value::Number(updated) if updated.is_finite() => Some(updated),
        _ => None,
    });
    let Some(next_cursor) = next_cursor else {
        return finished(pages);
    };
    if let Some(cursor) = pages.cursor.get()
        && next_cursor >= cursor
        && !plant::on("gs-pages-cursor-unguarded")
    {
        return finished(pages);
    }
    if appended == 0 && !plant::on("gs-pages-spin-unguarded") {
        return finished(pages);
    }
    pages.cursor.set(Some(next_cursor));
    next_page(ctx, pages)
}

/// What one `retry` and its attempts share.
struct Retry {
    sdk: Value,
    cursor: Option<f64>,
    task: Obj,
    last_error: RefCell<Value>,
}

/// `retry(async () => { ... }, { attempts: 5, delay: 500, maxDelay: 4000 })`: the async function's promise.
fn retry(ctx: &mut Ctx<'_>, sdk: Value, cursor: Option<f64>) -> Js<Obj> {
    promise::async_call(ctx, move |ctx, task| {
        let state = Rc::new(Retry {
            sdk,
            cursor,
            task: task.clone(),
            last_error: RefCell::new(Value::Undefined),
        });
        attempt(ctx, &state, 0)
    })
}

/// One turn of `for (let attempt = 0; attempt < attempts; attempt++) { try { return await fn() } catch ... }`.
fn attempt(ctx: &mut Ctx<'_>, state: &Rc<Retry>, at: u32) -> Js<Flow> {
    if at >= RETRY_ATTEMPTS {
        return Err(state.last_error.borrow().clone());
    }
    let request = match request_page(ctx, &state.sdk, state.cursor) {
        Ok(request) => request,
        Err(thrown) => return caught(ctx, state, at, thrown),
    };
    let (resumed, task) = (state.clone(), state.task.clone());
    promise::await_value(ctx, &task, Value::Object(request), move |ctx: &mut Ctx<'_>, outcome: Outcome| match outcome {
        Ok(value) => Ok(Flow::Return(value)),
        Err(thrown) => caught(ctx, &resumed, at, thrown),
    })
}

/// `retry`'s `catch (error)`: the last attempt or an error `isTransientError` refuses is thrown; else the backoff sleep
/// (`await new Promise((resolve) => setTimeout(resolve, wait))`) and the next attempt.
fn caught(ctx: &mut Ctx<'_>, state: &Rc<Retry>, at: u32, thrown: Value) -> Js<Flow> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    *state.last_error.borrow_mut() = thrown.clone();
    let transient = super::directory_bootstrap_request::is_transient_error(&thrown)?;
    if at == RETRY_ATTEMPTS - 1 || !transient || plant::on("gs-retry-never") {
        return Err(thrown);
    }
    let max = if plant::on("gs-retry-delay-uncapped") {
        f64::INFINITY
    } else {
        RETRY_MAX_DELAY_MS
    };
    let wait = (RETRY_DELAY_MS * RETRY_FACTOR.powi(at as i32)).min(max);
    let sleep = promise::construct(ctx, move |ctx, resolve_fn, _| {
        ctx.set_timer(&resolve_fn, &[], &Value::Number(wait), false)?;
        Ok(())
    })?;
    let (resumed, task) = (state.clone(), state.task.clone());
    promise::await_value(ctx, &task, Value::Object(sleep), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        outcome?;
        attempt(ctx, &resumed, at + 1)
    })
}

/// The attempt's async arrow: the page requested, its result checked after the `await`.
fn request_page(ctx: &mut Ctx<'_>, sdk: &Value, cursor: Option<f64>) -> Js<Obj> {
    let (sdk, cursor) = (sdk.clone(), cursor);
    promise::async_call(ctx, move |ctx, task| {
        let experimental = ctx.member(&sdk, "experimental", "apiClient.experimental")?;
        let session = ctx.member(&experimental, "session", "apiClient.experimental.session")?;
        let list = ctx.member(&session, "list", "apiClient.experimental.session.list")?;
        let mut query = vec![("archived", Value::Bool(true)), ("limit", Value::Number(PAGE_SIZE))];
        if let Some(cursor) = cursor
            && !plant::on("gs-pages-cursor-unsent")
        {
            query.push(("cursor", Value::Number(cursor)));
        }
        let answer = ctx.call(&list, &[record(&query)], "apiClient.experimental.session.list")?;
        promise::await_value(ctx, task, answer, |ctx: &mut Ctx<'_>, outcome: Outcome| checked(ctx, outcome?))
    })
}

/// The arrow after its `await`: an error or a failed response thrown with its status, a result without a list thrown.
fn checked(ctx: &mut Ctx<'_>, result: Value) -> Js<Flow> {
    let failed = if !matches!(ctx.member(&result, "error", "result.error")?, Value::Undefined) {
        true
    } else {
        let response = ctx.member(&result, "response", "result.response")?;
        let ok = if response.is_nullish() {
            Value::Undefined
        } else {
            ctx.member(&response, "ok", "result.response?.ok")?
        };
        matches!(ok, Value::Bool(false)) && !plant::on("gs-response-ok-unchecked")
    };
    if failed {
        let response = ctx.member(&result, "response", "result.response")?;
        let status = if response.is_nullish() {
            Value::Undefined
        } else {
            ctx.member(&response, "status", "result.response?.status")?
        };
        let status = if status.is_nullish() {
            Value::Number(if plant::on("gs-status-default-500") { 500.0 } else { 502.0 })
        } else {
            status
        };
        let message = format!("Failed to load session history ({})", String::from_utf16_lossy(&to_string(&status)?));
        let thrown = error("Error", &message);
        if let Value::Object(object) = &thrown {
            crate::js::set(object, s("status"), status);
        }
        return Err(thrown);
    }
    let data = ctx.member(&result, "data", "result.data")?;
    if !matches!(&data, Value::Object(object) if object.is_array()) && !plant::on("gs-list-unchecked") {
        return Err(error("Error", "Session history response was not a session list"));
    }
    Ok(Flow::Return(result))
}

// ---------------------------------------------------------------- the store's state and its calls

/// `getState()[key](...args)`: an action the module made runs as ported, any other function as the context calls one.
fn call_state_member(ctx: &mut Ctx<'_>, h: &H, holder: &Value, key: &str, args: &[Value], expression: &str) -> Js {
    let callee = get(holder, key, expression)?;
    if let Value::Object(function) = &callee {
        let callable = with_unit(ctx, h, |unit, _| Ok(unit.core.callable(function)))?;
        if let Some(callable @ (Callable::Action(_) | Callable::Export(_))) = callable {
            return GlobalSessionsStore::run_detached(h, ctx, &callable, args);
        }
    }
    ctx.call(&callee, args, expression)
}

fn state_of(ctx: &mut Ctx<'_>, h: &H) -> Js {
    detached_state(ctx, h)
}

/// The arrow `loadSessions` holds in `inflightLoad`: its promise.
fn start_load(ctx: &mut Ctx<'_>, h: &H, fallback: Value) -> Js<Obj> {
    let h = h.clone();
    promise::async_call(ctx, move |ctx, task| {
        let current = state_of(ctx, &h)?;
        let revision = module(ctx, &h, |module| Ok(module.next_lifecycle_version.clone()))?;
        let requested = (|| -> Js {
            let client = ctx.port_object("opencodeClient")?;
            let get_sdk = ctx.member(&client, "getSdkClient", "opencodeClient.getSdkClient")?;
            let sdk = ctx.call(&get_sdk, &[], "opencodeClient.getSdkClient")?;
            Ok(Value::Object(list_pages(ctx, sdk)?))
        })();
        let scope = Rc::new(LoadScope {
            h: h.clone(),
            current,
            revision,
            fallback,
        });
        let pages = match requested {
            Ok(pages) => pages,
            Err(thrown) => {
                let completion = load_failed(ctx, &scope, thrown);
                return load_finally(ctx, &scope, completion);
            }
        };
        let resumed = scope.clone();
        promise::await_value(ctx, task, pages, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let completion = match outcome {
                Ok(sessions) => match load_succeeded(ctx, &resumed, &sessions) {
                    Err(thrown) => load_failed(ctx, &resumed, thrown),
                    done => done,
                },
                Err(thrown) => load_failed(ctx, &resumed, thrown),
            };
            load_finally(ctx, &resumed, completion)
        })
    })
}

/// What a load's `try`, `catch` and `finally` read: the state when it began, the lifecycle revision then, the fallback.
struct LoadScope {
    h: H,
    current: Value,
    revision: Value,
    fallback: Value,
}

/// The `try` block after its `await`: the sessions split, reconciled and set.
fn load_succeeded(ctx: &mut Ctx<'_>, scope: &LoadScope, sessions: &Value) -> Js<Flow> {
    let (mut active, mut archived) = (Vec::new(), Vec::new());
    for session in items(sessions, "sessions")? {
        let time = get(&session, "time", "session.time")?;
        let is_archived = !time.is_nullish() && truthy(&get(&time, "archived", "session.time?.archived")?);
        if is_archived && !plant::on("gs-load-archived-as-active") {
            archived.push(session);
        } else {
            active.push(session);
        }
    }
    let (active, archived) = reconcile(ctx, &scope.h, array(active), array(archived), &Completeness::COMPLETE, &scope.revision)?;
    let (next_active, next_archived) = (active.clone(), archived.clone());
    update_detached(ctx, &scope.h, move |state| {
        apply_snapshot(state, &next_active, &next_archived, &Value::str("ready"))
    })?;
    Ok(Flow::Return(load_result(active, archived)))
}

/// The `catch (error)` block: the state's lists kept (the active ones merged with the fallback), reconciled as an
/// incomplete snapshot, set with the status `error`.
fn load_failed(ctx: &mut Ctx<'_>, scope: &LoadScope, thrown: Value) -> Js<Flow> {
    if ctx.halted() {
        return Err(thrown);
    }
    let current_active = get(&scope.current, "activeSessions", "current.activeSessions")?;
    let active = if plant::on("gs-fallback-ignored") {
        current_active
    } else {
        merge_lists(&current_active, &scope.fallback)?
    };
    let archived = get(&scope.current, "archivedSessions", "current.archivedSessions")?;
    let incomplete = Completeness::Known(plant::on("gs-failed-load-complete"));
    let (active, archived) = reconcile(ctx, &scope.h, active, archived, &incomplete, &scope.revision)?;
    let (next_active, next_archived) = (active.clone(), archived.clone());
    let status = if plant::on("gs-failed-load-ready") { "ready" } else { "error" };
    update_detached(ctx, &scope.h, move |state| {
        apply_snapshot(state, &next_active, &next_archived, &Value::str(status))
    })?;
    Ok(Flow::Return(load_result(active, archived)))
}

/// The `finally` block: `inflightLoad = null`.
fn load_finally(ctx: &mut Ctx<'_>, scope: &LoadScope, completion: Js<Flow>) -> Js<Flow> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    if let Ok(Flow::Suspended) = completion {
        return completion;
    }
    if !plant::on("gs-inflight-kept") {
        module(ctx, &scope.h, |module| {
            module.inflight_load = Value::Null;
            Ok(())
        })?;
    }
    completion
}

/// `loadSessions(fallbackActive)`: the async function's promise.
fn load_sessions(ctx: &mut Ctx<'_>, h: &H, fallback: Value) -> Js {
    let h = h.clone();
    let task = promise::async_call(ctx, move |ctx, _| {
        let inflight = module(ctx, &h, |module| Ok(module.inflight_load.clone()))?;
        if truthy(&inflight) && !plant::on("gs-load-unshared") {
            return Ok(Flow::Return(inflight));
        }
        update_detached(ctx, &h, |state| {
            if get(state, "status", "state.status")?.is_str("loading") {
                return Ok(state.clone());
            }
            Ok(record(&[("status", Value::str("loading"))]))
        })?;
        let started = Value::Object(start_load(ctx, &h, fallback)?);
        module(ctx, &h, |module| {
            module.inflight_load = started.clone();
            Ok(())
        })?;
        Ok(Flow::Return(started))
    })?;
    Ok(Value::Object(task))
}

/// `applySnapshot(activeSessions, archivedSessions, status = 'ready', completeness, requestLifecycleRevision)`.
fn apply_snapshot_action(ctx: &mut Ctx<'_>, h: &H, args: &[Value]) -> Js {
    let status = match arg(args, 2) {
        Value::Undefined => Value::str("ready"),
        given => given,
    };
    let completeness = match arg(args, 3) {
        Value::Undefined => Completeness::COMPLETE,
        given => Completeness::Given(given),
    };
    let revision = match arg(args, 4) {
        Value::Undefined => module(ctx, h, |module| Ok(module.next_lifecycle_version.clone()))?,
        given => given,
    };
    let (active, archived) = reconcile(ctx, h, arg(args, 0), arg(args, 1), &completeness, &revision)?;
    update_detached(ctx, h, move |state| apply_snapshot(state, &active, &archived, &status))?;
    Ok(Value::Undefined)
}

/// `upsertSession(session)`.
fn upsert_session(ctx: &mut Ctx<'_>, h: &H, session: Value) -> Js {
    let id = id_of(&session)?;
    let intent = module(ctx, h, |module| map_get(&module.lifecycle_shadow, &id, "lifecycleShadow"))?;
    if !intent.is_nullish() && get(&intent, "kind", "lifecycleIntent?.kind")?.is_str("upsert") && !plant::on("gs-upsert-intent-unfolded") {
        let intent_session = get(&intent, "session", "lifecycleIntent.session")?;
        let folded = if is_strictly_older_session(&session, &intent_session)? {
            retain_session_lifecycle(&intent_session, &session)?
        } else {
            merge_session_lifecycle(&intent_session, &session)?
        };
        if !same_signature(&folded, &intent_session)? {
            record_lifecycle_intent(ctx, h, &id, Some(folded))?;
        }
    }
    update_detached(ctx, h, move |state| {
        let found = find(&get(state, "activeSessions", "state.activeSessions")?, &id, "state.activeSessions")?;
        let current = if found.is_nullish() {
            find(&get(state, "archivedSessions", "state.archivedSessions")?, &id, "state.archivedSessions")?
        } else {
            found
        };
        let effective = if truthy(&current) && is_strictly_older_session(&session, &current)? {
            retain_session_lifecycle(&merge_session_preserving_meaningful_title(&session, &current)?, &session)?
        } else {
            merge_session_lifecycle(&current, &session)?
        };
        if truthy(&current) && same_signature(&current, &effective)? && !plant::on("gs-upsert-equal-notifies") {
            return Ok(state.clone());
        }
        let time = get(&effective, "time", "effectiveSession.time")?;
        let is_archived = !time.is_nullish() && truthy(&get(&time, "archived", "effectiveSession.time?.archived")?);
        let state_active = get(state, "activeSessions", "state.activeSessions")?;
        let state_archived = get(state, "archivedSessions", "state.archivedSessions")?;
        let effective_ids = Ids::of(vec![id_of(&effective)?]);
        let removed_active = if is_archived {
            find(&state_active, &id_of(&effective)?, "state.activeSessions")?
        } else {
            Value::Undefined
        };
        let next_active = if is_archived {
            remove_from_list(&state_active, &effective_ids)?
        } else {
            upsert_into_list(&state_active, &effective)?
        };
        let next_archived = if is_archived {
            upsert_into_list(&state_archived, &effective)?
        } else {
            remove_from_list(&state_archived, &effective_ids)?
        };
        if same(&next_active, &state_active) && same(&next_archived, &state_archived) {
            return Ok(state.clone());
        }
        let state_directories = get(state, "sessionsByDirectory", "state.sessionsByDirectory")?;
        let directories = if is_archived {
            let removed = if truthy(&removed_active) { vec![removed_active] } else { Vec::new() };
            remove_from_directories(&state_directories, &removed)?
        } else if same(&next_active, &state_active) {
            state_directories
        } else {
            build_by_directory(&next_active)?
        };
        Ok(record(&[
            ("activeSessions", next_active),
            ("archivedSessions", next_archived),
            ("sessionsByDirectory", directories),
        ]))
    })?;
    Ok(Value::Undefined)
}

/// The state's lists and directory Map after a change of the active list: the Map rebuilt unless the list is the same.
fn lists(state: &Value, next_active: Value, next_archived: Value) -> Js {
    let state_active = get(state, "activeSessions", "state.activeSessions")?;
    let directories = if same(&next_active, &state_active) {
        get(state, "sessionsByDirectory", "state.sessionsByDirectory")?
    } else {
        build_by_directory(&next_active)?
    };
    Ok(record(&[
        ("activeSessions", next_active),
        ("archivedSessions", next_archived),
        ("sessionsByDirectory", directories),
    ]))
}

/// `restoreSessions(sessions)`.
fn restore_sessions(ctx: &mut Ctx<'_>, h: &H, sessions: Value) -> Js {
    let given = items(&sessions, "sessions")?;
    if given.is_empty() {
        return Ok(Value::Undefined);
    }
    update_detached(ctx, h, move |state| {
        let state_active = get(state, "activeSessions", "state.activeSessions")?;
        let state_archived = get(state, "archivedSessions", "state.archivedSessions")?;
        let (mut active, mut archived) = (state_active.clone(), state_archived.clone());
        for session in &given {
            let ids = Ids::of(vec![id_of(session)?]);
            let time = get(session, "time", "session.time")?;
            let is_archived = !time.is_nullish() && truthy(&get(&time, "archived", "session.time?.archived")?);
            if is_archived && !plant::on("gs-restore-archived-as-active") {
                active = remove_from_list(&active, &ids)?;
                archived = upsert_into_list(&archived, session)?;
            } else {
                archived = remove_from_list(&archived, &ids)?;
                active = upsert_into_list(&active, session)?;
            }
        }
        if same(&active, &state_active) && same(&archived, &state_archived) {
            return Ok(state.clone());
        }
        lists(state, active, archived)
    })?;
    Ok(Value::Undefined)
}

/// `archivedAt = Date.now()`: the default read when the function is entered, whatever its body does next.
fn archived_at(ctx: &mut Ctx<'_>, given: Value) -> Js {
    match given {
        Value::Undefined => ctx.date_now(),
        given => Ok(given),
    }
}

/// `archiveSessionSnapshots(sessions, archivedAt = Date.now())`.
fn archive_snapshots(ctx: &mut Ctx<'_>, h: &H, sessions: Value, archived_at: Value) -> Js {
    let given = items(&sessions, "sessions")?;
    if given.is_empty() {
        return Ok(Value::Undefined);
    }
    let mut ids = Ids::default();
    for session in &given {
        ids.add(id_of(session)?);
    }
    let mut snapshots = Vec::with_capacity(given.len());
    for session in &given {
        snapshots.push(mark_archived(session, &archived_at)?);
    }
    update_detached(ctx, h, move |state| {
        let next_active = remove_from_list(&get(state, "activeSessions", "state.activeSessions")?, &ids)?;
        let mut next_archived = snapshots;
        for session in items(&get(state, "archivedSessions", "state.archivedSessions")?, "state.archivedSessions")? {
            if !ids.has(&id_of(&session)?) || plant::on("gs-archive-snapshots-duplicated") {
                next_archived.push(session);
            }
        }
        lists(state, next_active, array(next_archived))
    })?;
    Ok(Value::Undefined)
}

/// `removeSessions(ids)`.
fn remove_sessions(ctx: &mut Ctx<'_>, h: &H, ids: Value) -> Js {
    let ids = id_set(&ids)?;
    if ids.0.is_empty() {
        return Ok(Value::Undefined);
    }
    update_detached(ctx, h, move |state| {
        let state_active = get(state, "activeSessions", "state.activeSessions")?;
        let state_archived = get(state, "archivedSessions", "state.archivedSessions")?;
        let mut removed_active = Vec::new();
        for session in items(&state_active, "state.activeSessions")? {
            if ids.has(&id_of(&session)?) {
                removed_active.push(session);
            }
        }
        let next_active = remove_from_list(&state_active, &ids)?;
        let next_archived = remove_from_list(&state_archived, &ids)?;
        if items(&next_active, "nextActiveSessions")?.len() == items(&state_active, "state.activeSessions")?.len()
            && items(&next_archived, "nextArchivedSessions")?.len() == items(&state_archived, "state.archivedSessions")?.len()
        {
            return Ok(state.clone());
        }
        let directories = if plant::on("gs-remove-directories-kept") {
            get(state, "sessionsByDirectory", "state.sessionsByDirectory")?
        } else {
            remove_from_directories(&get(state, "sessionsByDirectory", "state.sessionsByDirectory")?, &removed_active)?
        };
        Ok(record(&[
            ("activeSessions", next_active),
            ("archivedSessions", next_archived),
            ("sessionsByDirectory", directories),
        ]))
    })?;
    Ok(Value::Undefined)
}

/// `archiveSessions(ids, archivedAt = Date.now())`.
fn archive_sessions(ctx: &mut Ctx<'_>, h: &H, ids: Value, archived_at: Value) -> Js {
    let ids = id_set(&ids)?;
    if ids.0.is_empty() {
        return Ok(Value::Undefined);
    }
    update_detached(ctx, h, move |state| {
        let (mut moved, mut removed_active, mut next_active) = (Vec::new(), Vec::new(), Vec::new());
        for session in items(&get(state, "activeSessions", "state.activeSessions")?, "state.activeSessions")? {
            if !ids.has(&id_of(&session)?) {
                next_active.push(session);
                continue;
            }
            moved.push(mark_archived(&session, &archived_at)?);
            removed_active.push(session);
        }
        if moved.is_empty() {
            return Ok(state.clone());
        }
        let mut next_archived = moved;
        for session in items(&get(state, "archivedSessions", "state.archivedSessions")?, "state.archivedSessions")? {
            if !ids.has(&id_of(&session)?) {
                next_archived.push(session);
            }
        }
        let directories = remove_from_directories(&get(state, "sessionsByDirectory", "state.sessionsByDirectory")?, &removed_active)?;
        Ok(record(&[
            ("activeSessions", array(next_active)),
            ("archivedSessions", array(next_archived)),
            ("sessionsByDirectory", directories),
        ]))
    })?;
    Ok(Value::Undefined)
}

/// `unarchiveSessions(ids)`.
fn unarchive_sessions(ctx: &mut Ctx<'_>, h: &H, ids: Value) -> Js {
    let ids = id_set(&ids)?;
    if ids.0.is_empty() {
        return Ok(Value::Undefined);
    }
    update_detached(ctx, h, move |state| {
        let (mut moved, mut next_archived) = (Vec::new(), Vec::new());
        for session in items(&get(state, "archivedSessions", "state.archivedSessions")?, "state.archivedSessions")? {
            if !ids.has(&id_of(&session)?) {
                next_archived.push(session);
                continue;
            }
            moved.push(mark_unarchived(&session)?);
        }
        if moved.is_empty() {
            return Ok(state.clone());
        }
        let mut next_active = moved;
        for session in items(&get(state, "activeSessions", "state.activeSessions")?, "state.activeSessions")? {
            if !ids.has(&id_of(&session)?) {
                next_active.push(session);
            }
        }
        let next_active = array(next_active);
        let directories = build_by_directory(&next_active)?;
        Ok(record(&[
            ("activeSessions", next_active),
            ("archivedSessions", array(next_archived)),
            ("sessionsByDirectory", directories),
        ]))
    })?;
    Ok(Value::Undefined)
}

// ---------------------------------------------------------------- the plain exports

/// `applyGlobalSessionLifecycleEvent(event)`.
fn apply_lifecycle_event(ctx: &mut Ctx<'_>, h: &H, event: &Value) -> Js {
    if get(event, "type", "event.type")?.is_str("delete") {
        let given = get(event, "sessionID", "event.sessionID")?;
        let Value::String(text) = given else {
            return Err(error("TypeError", "client-engine: event.sessionID.trim is not a function"));
        };
        let trimmed = if plant::on("gs-event-id-untrimmed") {
            text.to_vec()
        } else {
            string::trim(&text).to_vec()
        };
        if trimmed.is_empty() {
            return Ok(Value::Bool(false));
        }
        let id = Value::String(trimmed.into());
        if !plant::on("gs-event-delete-unrecorded") {
            record_lifecycle_intent(ctx, h, &id, None)?;
        }
        let state = state_of(ctx, h)?;
        call_state_member(
            ctx,
            h,
            &state,
            "removeSessions",
            &[array(vec![id])],
            "useGlobalSessionsStore.getState().removeSessions",
        )?;
        return Ok(Value::Bool(true));
    }
    let session = get(event, "session", "event.session")?;
    let id = if session.is_nullish() {
        Value::Undefined
    } else {
        get(&session, "id", "session?.id")?
    };
    if !truthy(&id) {
        return Ok(Value::Bool(false));
    }
    let state = state_of(ctx, h)?;
    let found = find(&get(&state, "activeSessions", "state.activeSessions")?, &id, "state.activeSessions")?;
    let current = if found.is_nullish() {
        find(&get(&state, "archivedSessions", "state.archivedSessions")?, &id, "state.archivedSessions")?
    } else {
        found
    };
    let intent = module(ctx, h, |module| map_get(&module.lifecycle_shadow, &id, "lifecycleShadow"))?;
    let newest = if !intent.is_nullish() && get(&intent, "kind", "currentIntent?.kind")?.is_str("upsert") && !plant::on("gs-event-intent-ignored") {
        get(&intent, "session", "currentIntent.session")?
    } else {
        current
    };
    if truthy(&newest) && is_strictly_older_session(&session, &newest)? && !plant::on("gs-event-older-accepted") {
        if !has_newer_lifecycle(&newest, &session)? {
            return Ok(Value::Bool(false));
        }
        let advanced = retain_session_lifecycle(&newest, &session)?;
        record_lifecycle_intent(ctx, h, &id, Some(advanced.clone()))?;
        call_state_member(ctx, h, &state, "upsertSession", &[advanced], "state.upsertSession")?;
        return Ok(Value::Bool(true));
    }
    record_lifecycle_intent(ctx, h, &id, Some(session.clone()))?;
    call_state_member(ctx, h, &state, "upsertSession", &[session], "state.upsertSession")?;
    Ok(Value::Bool(true))
}

/// `isGlobalSessionDeletionPending(sessionID)`.
fn deletion_pending(ctx: &mut Ctx<'_>, h: &H, id: &Value) -> Js {
    let (lifecycle, membership) = module(ctx, h, |module| {
        Ok((
            map_get(&module.lifecycle_shadow, id, "lifecycleShadow")?,
            map_get(&module.membership_shadow, id, "membershipMutationShadow")?,
        ))
    })?;
    let is_delete = |intent: &Value| -> Js<bool> { Ok(!intent.is_nullish() && get(intent, "kind", "intent?.kind")?.is_str("delete")) };
    if is_delete(&lifecycle)? {
        return Ok(Value::Bool(true));
    }
    Ok(Value::Bool(is_delete(&membership)? && !plant::on("gs-membership-delete-unpending")))
}

/// `beginGlobalSessionMembershipMutation(input)`.
fn begin_mutation(ctx: &mut Ctx<'_>, h: &H, input: &Value) -> Js {
    let kind = get(input, "kind", "input.kind")?;
    let mut unique = Ids::default();
    for id in items(&get(input, "sessionIds", "input.sessionIds")?, "input.sessionIds")? {
        if truthy(&id) || plant::on("gs-begin-empty-ids-kept") {
            unique.add(id);
        }
    }
    let snapshots = if kind.is_str("delete") {
        ById(Vec::new())
    } else {
        ById::of(&items(&get(input, "snapshots", "input.snapshots")?, "input.snapshots")?)?
    };
    let mut entries = Vec::new();
    let mut desired_sessions = Vec::new();
    for id in &unique.0 {
        module(ctx, h, |module| map_delete(&module.lifecycle_shadow, id, "lifecycleShadow").map(|_| ()))?;
        let snapshot = snapshots.get(id);
        let desired = if kind.is_str("archive") {
            if truthy(&snapshot) {
                mark_archived(&snapshot, &get(input, "archivedAt", "input.archivedAt")?)?
            } else {
                Value::Undefined
            }
        } else if kind.is_str("unarchive") {
            if truthy(&snapshot) { mark_unarchived(&snapshot)? } else { Value::Undefined }
        } else {
            Value::Undefined
        };
        let version = module(ctx, h, |module| {
            let version = Value::Number(to_number(&module.next_membership_version) + 1.0);
            module.next_membership_version = version.clone();
            let intent = record(&[
                ("kind", kind.clone()),
                ("version", version.clone()),
                ("phase", Value::str("pending")),
                ("desiredSession", desired.clone()),
            ]);
            map_set(&module.membership_shadow, id.clone(), intent, "membershipMutationShadow")?;
            Ok(version)
        })?;
        entries.push(record(&[("sessionID", id.clone()), ("version", version)]));
        if truthy(&desired) {
            desired_sessions.push(desired);
        }
    }
    let kind_for_set = kind.clone();
    update_detached(ctx, h, move |state| {
        let state_active = get(state, "activeSessions", "state.activeSessions")?;
        let state_archived = get(state, "archivedSessions", "state.archivedSessions")?;
        let remaining_active = remove_from_list(&state_active, &unique)?;
        let remaining_archived = remove_from_list(&state_archived, &unique)?;
        let next_active = if kind_for_set.is_str("unarchive") {
            prepend_desired(&remaining_active, desired_sessions.clone())?
        } else {
            remaining_active
        };
        let next_archived = if kind_for_set.is_str("archive") && !plant::on("gs-begin-archive-hidden") {
            prepend_desired(&remaining_archived, desired_sessions)?
        } else {
            remaining_archived
        };
        if same(&next_active, &state_active) && same(&next_archived, &state_archived) {
            return Ok(state.clone());
        }
        lists(state, next_active, next_archived)
    })?;
    Ok(record(&[("entries", array(entries))]))
}

/// `settleGlobalSessionMembershipMutation(handle, result)`.
fn settle_mutation(ctx: &mut Ctx<'_>, h: &H, handle: &Value, result: &Value) -> Js {
    let successful = Ids::of(items(&get(result, "successfulIds", "result.successfulIds")?, "result.successfulIds")?);
    let failed = Ids::of(items(&get(result, "failedIds", "result.failedIds")?, "result.failedIds")?);
    for entry in items(&get(handle, "entries", "handle.entries")?, "handle.entries")? {
        let id = get(&entry, "sessionID", "entry.sessionID")?;
        let shadow = module(ctx, h, |module| Ok(module.membership_shadow.clone()))?;
        let current = map_get(&shadow, &id, "membershipMutationShadow")?;
        if !truthy(&current) {
            continue;
        }
        if !strict_equals(&get(&current, "version", "current.version")?, &get(&entry, "version", "entry.version")?) && !plant::on("gs-settle-version-unchecked")
        {
            continue;
        }
        if failed.has(&id) {
            if !plant::on("gs-settle-failed-kept") {
                map_delete(&shadow, &id, "membershipMutationShadow")?;
            }
            continue;
        }
        if successful.has(&id) {
            let mut props = Props::default();
            spread_into(&mut props, &current);
            props.set(
                s("phase"),
                Value::str(if plant::on("gs-settle-success-pending") { "pending" } else { "succeeded" }),
            );
            map_set(&shadow, id, plain(props), "membershipMutationShadow")?;
        }
    }
    Ok(Value::Undefined)
}

/// `queueGlobalSessionsRefreshAfterMutation()`: the refresh loop's promise with its `finally`, shared while it runs.
fn queue_refresh(ctx: &mut Ctx<'_>, h: &H) -> Js {
    let running = module(ctx, h, |module| {
        module.refresh_requested = Value::Bool(true);
        Ok(module.refresh_promise.clone())
    })?;
    if truthy(&running) && !plant::on("gs-refresh-unshared") {
        return Ok(running);
    }
    let looping = {
        let h = h.clone();
        promise::async_call(ctx, move |ctx, task| refresh_turn(ctx, &h, task))?
    };
    let again = h.clone();
    let derived = promise::finally_by_engine(
        ctx.jobs(),
        &looping,
        Rc::new(move |ctx: &mut Ctx<'_>| {
            let requested = module(ctx, &again, |module| {
                module.refresh_promise = Value::Null;
                Ok(module.refresh_requested.clone())
            })?;
            if truthy(&requested) && !plant::on("gs-refresh-late-request-dropped") {
                queue_refresh(ctx, &again)?;
            }
            Ok(Value::Undefined)
        }),
        "global-sessions-store.queueRefresh",
    );
    let derived = Value::Object(derived);
    module(ctx, h, |module| {
        module.refresh_promise = derived.clone();
        Ok(())
    })?;
    Ok(derived)
}

/// One turn of `while (postMutationRefreshRequested) { ... }`.
fn refresh_turn(ctx: &mut Ctx<'_>, h: &H, task: &Obj) -> Js<Flow> {
    let requested = module(ctx, h, |module| Ok(module.refresh_requested.clone()))?;
    if !truthy(&requested) {
        return Ok(Flow::Return(Value::Undefined));
    }
    let existing = module(ctx, h, |module| {
        if !plant::on("gs-refresh-request-kept") {
            module.refresh_requested = Value::Bool(false);
        }
        Ok(module.inflight_load.clone())
    })?;
    if truthy(&existing) && !plant::on("gs-refresh-skips-inflight") {
        let (h, resumed) = (h.clone(), task.clone());
        return promise::await_value(ctx, task, existing, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            outcome?;
            refresh_load(ctx, &h, &resumed)
        });
    }
    refresh_load(ctx, h, task)
}

/// `await useGlobalSessionsStore.getState().loadSessions()`, then the next turn.
fn refresh_load(ctx: &mut Ctx<'_>, h: &H, task: &Obj) -> Js<Flow> {
    let state = state_of(ctx, h)?;
    let load = call_state_member(ctx, h, &state, "loadSessions", &[], "useGlobalSessionsStore.getState().loadSessions")?;
    let (h, resumed) = (h.clone(), task.clone());
    promise::await_value(ctx, task, load, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        outcome?;
        refresh_turn(ctx, &h, &resumed)
    })
}

/// `ensureGlobalSessionsLoaded(fallbackActive)`: the async function's promise.
fn ensure_loaded(ctx: &mut Ctx<'_>, h: &H, fallback: Value) -> Js {
    let h = h.clone();
    let task = promise::async_call(ctx, move |ctx, _| {
        let state = state_of(ctx, &h)?;
        let loaded = truthy(&get(&state, "hasLoaded", "state.hasLoaded")?);
        let failed = get(&state, "status", "state.status")?.is_str("error") && !plant::on("gs-ensure-error-kept");
        if loaded && !failed {
            return Ok(Flow::Return(load_result(
                get(&state, "activeSessions", "state.activeSessions")?,
                get(&state, "archivedSessions", "state.archivedSessions")?,
            )));
        }
        Ok(Flow::Return(call_state_member(
            ctx,
            &h,
            &state,
            "loadSessions",
            &[fallback],
            "state.loadSessions",
        )?))
    })?;
    Ok(Value::Object(task))
}

/// `refreshGlobalSessions(fallbackActive)`: the async function's promise.
fn refresh_sessions(ctx: &mut Ctx<'_>, h: &H, fallback: Value) -> Js {
    let h = h.clone();
    let task = promise::async_call(ctx, move |ctx, _| {
        let state = state_of(ctx, &h)?;
        Ok(Flow::Return(call_state_member(
            ctx,
            &h,
            &state,
            "loadSessions",
            &[fallback],
            "useGlobalSessionsStore.getState().loadSessions",
        )?))
    })?;
    Ok(Value::Object(task))
}

impl StoreFamily for GlobalSessionsStore {
    const STORE: &'static str = "useGlobalSessionsStore";
    const EXPORTS: &'static [&'static str] = EXPORTS;
    const BINDINGS: &'static [&'static str] = BINDINGS;
    const LET_BINDINGS: &'static [&'static str] = &[
        "inflightLoad",
        "postMutationRefreshRequested",
        "postMutationRefreshPromise",
        "nextMembershipMutationVersion",
        "nextLifecycleVersion",
    ];

    fn load(core: &mut Core) -> Self {
        let members = vec![
            ("activeSessions", array(Vec::new())),
            ("archivedSessions", array(Vec::new())),
            ("sessionsByDirectory", new_map()),
            ("hasLoaded", Value::Bool(false)),
            ("status", Value::str("idle")),
            ("applySnapshot", core.action("applySnapshot", "applySnapshot")),
            ("loadSessions", core.action("loadSessions", "loadSessions")),
            ("upsertSession", core.action("upsertSession", "upsertSession")),
            ("restoreSessions", core.action("restoreSessions", "restoreSessions")),
            ("archiveSessionSnapshots", core.action("archiveSessionSnapshots", "archiveSessionSnapshots")),
            ("removeSessions", core.action("removeSessions", "removeSessions")),
            ("archiveSessions", core.action("archiveSessions", "archiveSessions")),
            ("unarchiveSessions", core.action("unarchiveSessions", "unarchiveSessions")),
        ];
        core.init(record(&members));
        GlobalSessionsStore {
            inflight_load: Value::Null,
            refresh_requested: Value::Bool(false),
            refresh_promise: Value::Null,
            next_membership_version: Value::Number(0.0),
            membership_shadow: new_map(),
            next_lifecycle_version: Value::Number(0.0),
            lifecycle_shadow: new_map(),
            handle: Handle::new(),
        }
    }

    fn bind(&mut self, handle: Handle<Self>) {
        self.handle = handle;
    }

    fn bindings(&self) -> Vec<Value> {
        vec![
            self.inflight_load.clone(),
            self.refresh_requested.clone(),
            self.refresh_promise.clone(),
            self.next_membership_version.clone(),
            self.membership_shadow.clone(),
            self.next_lifecycle_version.clone(),
            self.lifecycle_shadow.clone(),
        ]
    }

    fn assign(&mut self, name: &str, value: Value) {
        match name {
            "inflightLoad" => self.inflight_load = value,
            "postMutationRefreshRequested" => self.refresh_requested = value,
            "postMutationRefreshPromise" => self.refresh_promise = value,
            "nextMembershipMutationVersion" => self.next_membership_version = value,
            "nextLifecycleVersion" => self.next_lifecycle_version = value,
            _ => {}
        }
    }

    /// The unit runs re-entrantly only (`run_detached`): a `Shared` unit never calls this.
    fn run(_unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, _callable: &Callable, _args: &[Value]) -> Js {
        Err(ctx.refuse("the global sessions store's unit runs re-entrantly only".into()))
    }

    const REENTRANT: bool = true;

    fn run_detached(h: &H, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let first = arg(args, 0);
        match callable {
            Callable::Action("applySnapshot") => apply_snapshot_action(ctx, h, args),
            Callable::Action("loadSessions") => load_sessions(ctx, h, first),
            Callable::Action("upsertSession") => upsert_session(ctx, h, first),
            Callable::Action("restoreSessions") => restore_sessions(ctx, h, first),
            Callable::Action("archiveSessionSnapshots") => {
                let at = archived_at(ctx, arg(args, 1))?;
                archive_snapshots(ctx, h, first, at)
            }
            Callable::Action("removeSessions") => remove_sessions(ctx, h, first),
            Callable::Action("archiveSessions") => {
                let at = archived_at(ctx, arg(args, 1))?;
                archive_sessions(ctx, h, first, at)
            }
            Callable::Action("unarchiveSessions") => unarchive_sessions(ctx, h, first),
            Callable::Export("resolveGlobalSessionDirectory") => Ok(directory_value(resolve_directory(&first)?)),
            Callable::Export("applyGlobalSessionLifecycleEvent") => apply_lifecycle_event(ctx, h, &first),
            Callable::Export("captureGlobalSessionLifecycleRevision") => module(ctx, h, |module| Ok(module.next_lifecycle_version.clone())),
            Callable::Export("isGlobalSessionDeletionPending") => deletion_pending(ctx, h, &first),
            Callable::Export("resetGlobalSessionLifecycleOverlayForTest") => module(ctx, h, |module| {
                if !plant::on("gs-reset-overlay-kept") {
                    for (key, _) in map_entries(&module.lifecycle_shadow, "lifecycleShadow")? {
                        map_delete(&module.lifecycle_shadow, &key, "lifecycleShadow")?;
                    }
                }
                module.next_lifecycle_version = Value::Number(0.0);
                Ok(Value::Undefined)
            }),
            Callable::Export("beginGlobalSessionMembershipMutation") => begin_mutation(ctx, h, &first),
            Callable::Export("settleGlobalSessionMembershipMutation") => settle_mutation(ctx, h, &first, &arg(args, 1)),
            Callable::Export("queueGlobalSessionsRefreshAfterMutation") => queue_refresh(ctx, h),
            Callable::Export("ensureGlobalSessionsLoaded") => ensure_loaded(ctx, h, first),
            Callable::Export("refreshGlobalSessions") => refresh_sessions(ctx, h, first),
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded), shared with its promise jobs.
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Shared::<GlobalSessionsStore>::load())
}
