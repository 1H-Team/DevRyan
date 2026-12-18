//! The bulk mutations of `packages/ui/src/sync/session-actions.ts` (family `session-actions`, package C31): the
//! known session hierarchy (the directory stores' sessions, then the global store's), the optimistic removal and
//! un-archive of the directory stores' sessions and their rollback, the abort of working sessions before a removal,
//! the bounded-concurrency mutation runner (`runWithConcurrency`, its workers each a task), the archive request's
//! `retry` loop (`sync/retry.ts`, inlined), and the four exports over them: `deleteSessions`,
//! `deleteSessionInDirectory`, `archiveSessions` and `unarchiveSessions`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{Js, Obj, Props, Value, iterate, strict_equals, to_number, truthy};
use crate::plant;
use crate::promise::{self, Flow, Outcome};
use crate::signal;

use super::session_actions::{
    IdSet, S, array, at, binary, by_id, call_member, child, children, current_directory, directory_store, is_retryable_mutation_error,
    latest_assistant_message, mark_session_abort, math_min, mutation_failure, object, opt_member, or_else, or_falsy, port_state, post_abort_requested_mark,
    read_error_status, sdk, sdk_mutation_error, session_directory, sleep, spawn, splice, spread_into, state_of, ui_state,
};
use super::store::record;

/// The bulk mutations' worker count (`BULK_SESSION_MUTATION_CONCURRENCY`).
const CONCURRENCY: usize = 6;
/// `SESSION_ARCHIVE_MUTATION_ATTEMPTS`.
const ARCHIVE_ATTEMPTS: usize = 9;

/// A `Map<string, string | undefined>` of session ids (SameValueZero keys, insertion order).
pub(crate) type Dirs = Vec<(Value, Value)>;

fn dirs_get(dirs: &Dirs, key: &Value) -> Option<Value> {
    dirs.iter()
        .find(|(known, _)| crate::js::same_value_zero(known, key))
        .map(|(_, value)| value.clone())
}

fn dirs_set(dirs: &mut Dirs, key: Value, value: Value) {
    match dirs.iter_mut().find(|(known, _)| crate::js::same_value_zero(known, &key)) {
        Some(entry) => entry.1 = value,
        None => dirs.push((key, value)),
    }
}

/// `directoryById.get(id)` (`undefined` when missing).
fn dir_of(dirs: &Dirs, key: &Value) -> Value {
    dirs_get(dirs, key).unwrap_or(Value::Undefined)
}

/// `session.id`.
fn id_of(ctx: &mut Ctx<'_>, session: &Value) -> Js {
    ctx.member(session, "id", "session.id")
}

/// `array ?? []`'s members.
fn items_or_empty(value: &Value, expression: &str) -> Js<Vec<Value>> {
    if value.is_nullish() { Ok(Vec::new()) } else { iterate(value, expression) }
}

// ---------------------------------------------------------------- the known hierarchy

/// `collectKnownSessionHierarchy()`: the sessions (first by id) and each one's directory.
struct Hierarchy {
    sessions: Vec<Value>,
    directory_by_id: Dirs,
}

fn collect_hierarchy(ctx: &mut Ctx<'_>, state: &S) -> Js<Hierarchy> {
    let mut hierarchy = Hierarchy {
        sessions: Vec::new(),
        directory_by_id: Vec::new(),
    };
    let mut seen = IdSet::default();
    let mut add = |ctx: &mut Ctx<'_>, hierarchy: &mut Hierarchy, session: &Value, directory: &Value| -> Js<()> {
        let id = id_of(ctx, session)?;
        if !seen.has(&id) {
            seen.add(id.clone());
            hierarchy.sessions.push(session.clone());
        }
        let own = ctx.member(session, "directory", "snapshot.directory")?;
        let snapshot_directory = or_else(own, || {
            let project = ctx.member(session, "project", "snapshot.project")?;
            let worktree = opt_member(ctx, &project, "worktree", "snapshot.project?.worktree")?;
            or_else(worktree, || Ok(Value::Null))
        })?;
        let resolved = or_else(directory.clone(), || Ok(snapshot_directory))?;
        if truthy(&resolved) && dirs_get(&hierarchy.directory_by_id, &id).is_none() {
            hierarchy.directory_by_id.push((id, resolved));
        }
        Ok(())
    };
    let stores = state.child_stores();
    if truthy(&stores) {
        for (directory, store) in children(ctx, &stores)? {
            let current = state_of(ctx, &store)?;
            for session in iterate(&ctx.member(&current, "session", "store.getState().session")?, "store.getState().session")? {
                add(ctx, &mut hierarchy, &session, &directory)?;
            }
        }
    }
    let global = port_state(ctx, "useGlobalSessionsStore")?;
    for key in ["activeSessions", "archivedSessions"] {
        let sessions = ctx.member(&global, key, "globalState.sessions")?;
        for session in items_or_empty(&sessions, "globalState.sessions")? {
            add(ctx, &mut hierarchy, &session, &Value::Undefined)?;
        }
    }
    Ok(hierarchy)
}

/// `uniqueSessionIds(sessionIds)`.
fn unique_ids(ids: &Value) -> Js<Vec<Value>> {
    let mut unique = IdSet::default();
    for id in iterate(ids, "sessionIds")? {
        if truthy(&id) {
            unique.add(id);
        }
    }
    Ok(unique.0)
}

/// `getSessionIdsWithDescendants(sessionIds)`.
pub(crate) fn ids_with_descendants(ctx: &mut Ctx<'_>, state: &S, session_ids: &Value) -> Js<Vec<Value>> {
    let selected = unique_ids(session_ids)?;
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let hierarchy = collect_hierarchy(ctx, state)?;
    let mut children_by_parent: Vec<(Value, Vec<Value>)> = Vec::new();
    for session in &hierarchy.sessions {
        let parent = ctx.member(session, "parentID", "session.parentID")?;
        if !truthy(&parent) {
            continue;
        }
        let id = id_of(ctx, session)?;
        match children_by_parent.iter_mut().find(|(known, _)| crate::js::same_value_zero(known, &parent)) {
            Some((_, list)) => list.push(id),
            None => children_by_parent.push((parent, vec![id])),
        }
    }
    struct Walk<'a> {
        children: &'a [(Value, Vec<Value>)],
        expanded: Vec<Value>,
        seen: IdSet,
        visiting: IdSet,
    }
    fn visit(walk: &mut Walk<'_>, id: &Value) {
        if walk.seen.has(id) {
            return;
        }
        walk.expanded.push(id.clone());
        walk.seen.add(id.clone());
        if walk.visiting.has(id) {
            return;
        }
        walk.visiting.add(id.clone());
        let children: Vec<Value> = walk
            .children
            .iter()
            .find(|(known, _)| crate::js::same_value_zero(known, id))
            .map(|(_, list)| list.clone())
            .unwrap_or_default();
        if !plant::on("sa-descendants-unvisited") {
            for child in &children {
                visit(walk, child);
            }
        }
        walk.visiting.delete(id);
    }
    let mut walk = Walk {
        children: &children_by_parent,
        expanded: Vec::new(),
        seen: IdSet::default(),
        visiting: IdSet::default(),
    };
    for id in &selected {
        visit(&mut walk, id);
    }
    Ok(walk.expanded)
}

/// `expandSessionIdsWithDescendants(sessionIds)`.
fn expand(ctx: &mut Ctx<'_>, state: &S, session_ids: &Value) -> Js<(Vec<Value>, Dirs)> {
    let ids = ids_with_descendants(ctx, state, session_ids)?;
    if ids.is_empty() {
        return Ok((ids, Vec::new()));
    }
    let hierarchy = collect_hierarchy(ctx, state)?;
    Ok((ids, hierarchy.directory_by_id))
}

/// `getSessionDepths(sessionIds)`.
fn session_depths(ctx: &mut Ctx<'_>, state: &S, ids: &[Value]) -> Js<Vec<(Value, f64)>> {
    let wanted = IdSet::of(ids.iter().cloned());
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let hierarchy = collect_hierarchy(ctx, state)?;
    let mut parent_by_id: Dirs = Vec::new();
    for session in &hierarchy.sessions {
        let parent = ctx.member(session, "parentID", "session.parentID")?;
        if truthy(&parent) {
            let id = id_of(ctx, session)?;
            dirs_set(&mut parent_by_id, id, parent);
        }
    }
    fn resolve(parents: &Dirs, depths: &mut Vec<(Value, f64)>, id: &Value, visiting: &mut IdSet) -> f64 {
        if let Some((_, depth)) = depths.iter().find(|(known, _)| crate::js::same_value_zero(known, id)) {
            return *depth;
        }
        if visiting.has(id) {
            return 0.0;
        }
        visiting.add(id.clone());
        let depth = match dirs_get(parents, id) {
            Some(parent) if truthy(&parent) => resolve(parents, depths, &parent, visiting) + 1.0,
            _ => 0.0,
        };
        visiting.delete(id);
        depths.push((id.clone(), depth));
        depth
    }
    let mut depths = Vec::new();
    for id in &wanted.0 {
        resolve(&parent_by_id, &mut depths, id, &mut IdSet::default());
    }
    Ok(depths)
}

/// `depthById.get(id) ?? 0`.
fn depth_of(depths: &[(Value, f64)], id: &Value) -> f64 {
    depths
        .iter()
        .find(|(known, _)| crate::js::same_value_zero(known, id))
        .map_or(0.0, |(_, depth)| *depth)
}

/// The ids grouped by depth, deepest first (`Array.from(idsByDepth.keys()).sort((a, b) => b - a)`).
fn by_depth_deepest_first(ids: &[Value], depths: &[(Value, f64)]) -> Vec<Vec<Value>> {
    let mut groups: Vec<(f64, Vec<Value>)> = Vec::new();
    for id in ids {
        let depth = depth_of(depths, id);
        match groups.iter_mut().find(|(known, _)| *known == depth) {
            Some((_, list)) => list.push(id.clone()),
            None => groups.push((depth, vec![id.clone()])),
        }
    }
    if !plant::on("sa-abort-order-shallow-first") {
        groups.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    }
    groups.into_iter().map(|(_, list)| list).collect()
}

/// `getKnownSessionSnapshots(sessionIds)`.
fn known_snapshots(ctx: &mut Ctx<'_>, state: &S, ids: &[Value]) -> Js<Vec<Value>> {
    let wanted = IdSet::of(ids.iter().cloned());
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let hierarchy = collect_hierarchy(ctx, state)?;
    let mut snapshots = Vec::new();
    let mut seen = IdSet::default();
    for session in hierarchy.sessions {
        let id = id_of(ctx, &session)?;
        if !wanted.has(&id) || seen.has(&id) {
            continue;
        }
        seen.add(id);
        snapshots.push(session);
    }
    Ok(snapshots)
}

/// `filterSnapshotsById(snapshots, ids)`.
fn filter_snapshots(ctx: &mut Ctx<'_>, snapshots: &[Value], ids: &[Value]) -> Js<Vec<Value>> {
    let wanted = IdSet::of(ids.iter().cloned());
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let mut kept = Vec::new();
    for session in snapshots {
        if plant::on("sa-restore-all-snapshots") || wanted.has(&id_of(ctx, session)?) {
            kept.push(session.clone());
        }
    }
    Ok(kept)
}

/// `markSnapshotUnarchived(session)`.
fn mark_unarchived(ctx: &mut Ctx<'_>, session: &Value) -> Js {
    let mut time = Props::default();
    let session_time = ctx.member(session, "time", "session.time")?;
    spread_into(ctx, &mut time, &session_time, "session.time")?;
    time.remove(&crate::js::s("archived"));
    let mut props = Props::default();
    spread_into(ctx, &mut props, session, "session")?;
    props.set(crate::js::s("time"), object(time));
    Ok(object(props))
}

/// `getSessionCascadeDescendantIds(ids)`: the ids whose parent is in the same cascade.
fn cascade_descendants(ctx: &mut Ctx<'_>, state: &S, ids: &[Value]) -> Js<IdSet> {
    let wanted = IdSet::of(ids.iter().cloned());
    let mut descendants = IdSet::default();
    for session in known_snapshots(ctx, state, ids)? {
        let parent = ctx.member(&session, "parentID", "session.parentID")?;
        if truthy(&parent) && wanted.has(&parent) {
            descendants.add(id_of(ctx, &session)?);
        }
    }
    Ok(descendants)
}

/// `getSessionDirectoryForMutation(sessionId, knownDirectoryById)`.
fn directory_for_mutation(ctx: &mut Ctx<'_>, state: &S, id: &Value, known: Option<&Dirs>) -> Js {
    let known = known.and_then(|dirs| dirs_get(dirs, id)).unwrap_or(Value::Undefined);
    or_else(known, || session_directory(ctx, state, id))
}

// ---------------------------------------------------------------- optimistic removal

/// A directory store's sessions before an optimistic removal.
pub(crate) type Removal = Vec<(Value, Value)>;

/// `removeFromDirectory(directory, ids)` of `optimisticRemoveSessions`.
fn remove_from_directory(ctx: &mut Ctx<'_>, state: &S, removal: &mut Removal, pending: &mut IdSet, directory: &Value, ids: &IdSet) -> Js<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let stores = state.child_stores();
    if stores.is_nullish() {
        return Ok(());
    }
    let store = call_member(ctx, &stores, "ensureChild", std::slice::from_ref(directory), "_childStores.ensureChild")?;
    if !truthy(&store) {
        return Ok(());
    }
    let current_state = state_of(ctx, &store)?;
    let current = ctx.member(&current_state, "session", "store.getState().session")?;
    let sessions = iterate(&current, "current")?;
    let mut next = Vec::new();
    for session in &sessions {
        if !ids.has(&id_of(ctx, session)?) {
            next.push(session.clone());
        }
    }
    if next.len() == sessions.len() {
        return Ok(());
    }
    removal.push((directory.clone(), current));
    for session in &sessions {
        let id = id_of(ctx, session)?;
        if ids.has(&id) {
            pending.delete(&id);
        }
    }
    call_member(ctx, &store, "setState", &[record(&[("session", array(next))])], "store.setState")?;
    Ok(())
}

/// `optimisticRemoveSessions(sessionIds, knownDirectoryById)`.
pub(crate) fn optimistic_remove(ctx: &mut Ctx<'_>, state: &S, ids: &[Value], known: Option<&Dirs>) -> Js<Removal> {
    if !truthy(&state.child_stores()) || ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut pending = IdSet::of(ids.iter().cloned());
    let mut removal = Vec::new();
    let mut by_directory: Vec<(Value, IdSet)> = Vec::new();
    for id in ids {
        let directory = or_falsy(directory_for_mutation(ctx, state, id, known)?, || current_directory(ctx, state))?;
        if !truthy(&directory) {
            continue;
        }
        match by_directory.iter_mut().find(|(known, _)| crate::js::same_value_zero(known, &directory)) {
            Some((_, set)) => set.add(id.clone()),
            None => by_directory.push((directory, IdSet::of([id.clone()]))),
        }
    }
    for (directory, set) in &by_directory {
        match remove_from_directory(ctx, state, &mut removal, &mut pending, directory, set) {
            Err(thrown) if ctx.halted() => return Err(thrown),
            _ => {}
        }
    }
    if !pending.is_empty() {
        let stores = state.child_stores();
        for (directory, store) in children(ctx, &stores)? {
            let mut in_directory = IdSet::default();
            let current = state_of(ctx, &store)?;
            for session in iterate(&ctx.member(&current, "session", "store.getState().session")?, "current")? {
                let id = id_of(ctx, &session)?;
                if pending.has(&id) {
                    in_directory.add(id);
                }
            }
            if in_directory.is_empty() {
                continue;
            }
            remove_from_directory(ctx, state, &mut removal, &mut pending, &directory, &in_directory)?;
            if pending.is_empty() {
                break;
            }
        }
    }
    Ok(removal)
}

/// `restoreOptimisticallyRemovedSessions(snapshots, sessionIds)`.
fn restore_removed(ctx: &mut Ctx<'_>, state: &S, removal: &Removal, ids: &[Value]) -> Js<()> {
    if !truthy(&state.child_stores()) || removal.is_empty() {
        return Ok(());
    }
    let wanted = IdSet::of(ids.iter().cloned());
    if wanted.is_empty() {
        return Ok(());
    }
    for (directory, sessions) in removal {
        let mut restore = Vec::new();
        for session in iterate(sessions, "snapshot.session")? {
            if wanted.has(&id_of(ctx, &session)?) {
                restore.push(session);
            }
        }
        if restore.is_empty() {
            continue;
        }
        let attempt = (|| -> Js<()> {
            let stores = state.child_stores();
            let store = call_member(ctx, &stores, "ensureChild", std::slice::from_ref(directory), "_childStores.ensureChild")?;
            let current = state_of(ctx, &store)?;
            let next = Value::Object(Obj::array(iterate(
                &ctx.member(&current, "session", "store.getState().session")?,
                "store.getState().session",
            )?));
            let mut changed = false;
            for session in &restore {
                let id = id_of(ctx, session)?;
                let key = by_id(ctx, state)?;
                let result = binary(ctx, "search", &[next.clone(), id, key])?;
                if truthy(&ctx.member(&result, "found", "result.found")?) {
                    continue;
                }
                let key = by_id(ctx, state)?;
                binary(ctx, "insert", &[next.clone(), session.clone(), key])?;
                changed = true;
            }
            if changed {
                call_member(ctx, &store, "setState", &[record(&[("session", next)])], "store.setState")?;
            }
            Ok(())
        })();
        match attempt {
            Err(thrown) if ctx.halted() => return Err(thrown),
            _ => {}
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- optimistic un-archive

/// One un-archived session: its id, the original and the optimistic record.
type UnarchiveEntry = (Value, Value, Value);
/// A directory's un-archived sessions.
type Unarchived = Vec<(Value, Vec<UnarchiveEntry>)>;

/// `unarchiveInDirectory(directory, ids)` of `optimisticallyUnarchiveDirectorySessions`.
fn unarchive_in_directory(ctx: &mut Ctx<'_>, state: &S, snapshots: &mut Unarchived, pending: &mut IdSet, directory: &Value, ids: &IdSet) -> Js<()> {
    let store = child(ctx, state, directory)?;
    if !truthy(&store) || ids.is_empty() {
        return Ok(());
    }
    let current_state = state_of(ctx, &store)?;
    let current = iterate(&ctx.member(&current_state, "session", "store.getState().session")?, "current")?;
    let mut next: Option<Vec<Value>> = None;
    let mut entries = Vec::new();
    for (index, session) in current.iter().enumerate() {
        let id = id_of(ctx, session)?;
        if !ids.has(&id) {
            continue;
        }
        pending.delete(&id);
        let time = ctx.member(session, "time", "session.time")?;
        if !truthy(&opt_member(ctx, &time, "archived", "session.time?.archived")?) {
            continue;
        }
        let list = next.get_or_insert_with(|| current.clone());
        let optimistic = mark_unarchived(ctx, session)?;
        list[index] = optimistic.clone();
        entries.push((id, session.clone(), optimistic));
    }
    let Some(next) = next else { return Ok(()) };
    call_member(ctx, &store, "setState", &[record(&[("session", array(next))])], "store.setState")?;
    snapshots.push((directory.clone(), entries));
    Ok(())
}

/// `optimisticallyUnarchiveDirectorySessions(sessionIds, knownDirectoryById)`.
fn optimistic_unarchive(ctx: &mut Ctx<'_>, state: &S, ids: &[Value], known: &Dirs) -> Js<Unarchived> {
    if !truthy(&state.child_stores()) || ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut pending = IdSet::of(ids.iter().cloned());
    let mut by_directory: Vec<(Value, IdSet)> = Vec::new();
    for id in ids {
        let directory = dir_of(known, id);
        if !truthy(&directory) {
            continue;
        }
        match by_directory.iter_mut().find(|(known, _)| crate::js::same_value_zero(known, &directory)) {
            Some((_, set)) => set.add(id.clone()),
            None => by_directory.push((directory, IdSet::of([id.clone()]))),
        }
    }
    let mut snapshots = Vec::new();
    for (directory, set) in &by_directory {
        unarchive_in_directory(ctx, state, &mut snapshots, &mut pending, directory, set)?;
    }
    if !pending.is_empty() {
        let stores = state.child_stores();
        for (directory, store) in children(ctx, &stores)? {
            let mut in_directory = IdSet::default();
            let current = state_of(ctx, &store)?;
            for session in iterate(&ctx.member(&current, "session", "store.getState().session")?, "current")? {
                let id = id_of(ctx, &session)?;
                if pending.has(&id) {
                    in_directory.add(id);
                }
            }
            unarchive_in_directory(ctx, state, &mut snapshots, &mut pending, &directory, &in_directory)?;
            if pending.is_empty() {
                break;
            }
        }
    }
    Ok(snapshots)
}

/// `restoreOptimisticallyUnarchivedDirectorySessions(snapshots, sessionIds)`.
fn restore_unarchived(ctx: &mut Ctx<'_>, state: &S, snapshots: &Unarchived, ids: &[Value]) -> Js<()> {
    if !truthy(&state.child_stores()) || snapshots.is_empty() {
        return Ok(());
    }
    let wanted = IdSet::of(ids.iter().cloned());
    if wanted.is_empty() {
        return Ok(());
    }
    for (directory, entries) in snapshots {
        let store = child(ctx, state, directory)?;
        if !truthy(&store) {
            continue;
        }
        let current_state = state_of(ctx, &store)?;
        let current = iterate(&ctx.member(&current_state, "session", "store.getState().session")?, "current")?;
        let mut next: Option<Vec<Value>> = None;
        for (id, original, optimistic) in entries {
            if !wanted.has(id) {
                continue;
            }
            let mut found = None;
            for (index, session) in current.iter().enumerate() {
                if strict_equals(&id_of(ctx, session)?, id) {
                    found = Some(index);
                    break;
                }
            }
            let Some(index) = found else { continue };
            if !strict_equals(&current[index], optimistic) {
                continue;
            }
            next.get_or_insert_with(|| current.clone())[index] = original.clone();
        }
        if let Some(next) = next {
            call_member(ctx, &store, "setState", &[record(&[("session", array(next))])], "store.setState")?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- the mutation runners

/// A mutation of one session: its call (a promise).
type Mutate = Rc<dyn Fn(&mut Ctx<'_>, Value) -> Js>;

/// `runWithConcurrency(items, BULK_SESSION_MUTATION_CONCURRENCY, worker)`: a promise of the results.
fn run_with_concurrency(ctx: &mut Ctx<'_>, items: Vec<Value>, worker: Mutate) -> Js {
    spawn(ctx, move |ctx, task| {
        let items = Rc::new(items);
        let results = Rc::new(RefCell::new(vec![Value::Undefined; items.len()]));
        let next = Rc::new(Cell::new(0usize));
        let mut workers = Vec::new();
        for _ in 0..CONCURRENCY.min(items.len()) {
            let (items, results, next, worker) = (items.clone(), results.clone(), next.clone(), worker.clone());
            workers.push(spawn(ctx, move |ctx, own| worker_turn(ctx, own.clone(), items, results, next, worker))?);
        }
        let all = promise::all(ctx, &workers)?;
        promise::await_value(ctx, task, Value::Object(all), move |_: &mut Ctx<'_>, outcome: Outcome| {
            outcome?;
            Ok(Flow::Return(array(results.borrow().clone())))
        })
    })
}

/// One turn of a worker's `while (nextIndex < items.length)`.
fn worker_turn(ctx: &mut Ctx<'_>, task: Obj, items: Rc<Vec<Value>>, results: Rc<RefCell<Vec<Value>>>, next: Rc<Cell<usize>>, worker: Mutate) -> Js<Flow> {
    let index = next.get();
    if index >= items.len() {
        return Ok(Flow::Return(Value::Undefined));
    }
    next.set(index + 1);
    let started = worker(ctx, items[index].clone())?;
    let resumed = task.clone();
    promise::await_value(ctx, &task, started, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        results.borrow_mut()[index] = outcome?;
        worker_turn(ctx, resumed, items, results, next, worker)
    })
}

/// `mutateSessionsInParallel(sessionIds, mutate, logLabel)`: a promise of `{ successfulIds, failedIds, failures }`.
fn mutate_in_parallel(ctx: &mut Ctx<'_>, ids: Vec<Value>, mutate: Mutate) -> Js {
    spawn(ctx, move |ctx, task| {
        let worker: Mutate = Rc::new(move |ctx: &mut Ctx<'_>, id: Value| {
            let mutate = mutate.clone();
            spawn(ctx, move |ctx, task| {
                let failed = |ctx: &mut Ctx<'_>, id: &Value, thrown: Value| -> Js<Flow> {
                    if ctx.halted() {
                        return Err(thrown);
                    }
                    let failure = mutation_failure(ctx, id, &thrown)?;
                    Ok(Flow::Return(record(&[
                        ("sessionId", id.clone()),
                        ("ok", Value::Bool(false)),
                        ("failure", failure),
                    ])))
                };
                match mutate(ctx, id.clone()) {
                    Err(thrown) => failed(ctx, &id, thrown),
                    Ok(started) => promise::await_value(ctx, task, started, move |ctx: &mut Ctx<'_>, outcome: Outcome| match outcome {
                        Ok(_) => Ok(Flow::Return(record(&[("sessionId", id.clone()), ("ok", Value::Bool(true))]))),
                        Err(thrown) => failed(ctx, &id, thrown),
                    }),
                }
            })
        });
        let ran = run_with_concurrency(ctx, ids, worker)?;
        promise::await_value(ctx, task, ran, |_: &mut Ctx<'_>, outcome: Outcome| {
            let results = outcome?;
            let (mut successful, mut failed, mut failures) = (Vec::new(), Vec::new(), Vec::new());
            for result in iterate(&results, "results")? {
                let id = crate::js::get(&result, "sessionId", "result.sessionId")?;
                if truthy(&crate::js::get(&result, "ok", "result.ok")?) {
                    successful.push(id);
                } else {
                    failed.push(id);
                    failures.push(crate::js::get(&result, "failure", "result.failure")?);
                }
            }
            Ok(Flow::Return(record(&[
                ("successfulIds", array(successful)),
                ("failedIds", array(failed)),
                ("failures", array(failures)),
            ])))
        })
    })
}

/// `mutateSessionsInDepthOrder(sessionIds, depthById, mutate, logLabel)`.
fn mutate_in_depth_order(ctx: &mut Ctx<'_>, ids: Vec<Value>, depths: Vec<(Value, f64)>, mutate: Mutate) -> Js {
    spawn(ctx, move |ctx, task| {
        let groups = by_depth_deepest_first(&ids, &depths);
        let collected = Rc::new(RefCell::new((IdSet::default(), IdSet::default(), Vec::<(Value, Value)>::new())));
        depth_turn(ctx, task.clone(), Rc::new(ids), Rc::new(groups), 0, collected, mutate)
    })
}

type Collected = Rc<RefCell<(IdSet, IdSet, Vec<(Value, Value)>)>>;

fn depth_turn(ctx: &mut Ctx<'_>, task: Obj, ids: Rc<Vec<Value>>, groups: Rc<Vec<Vec<Value>>>, index: usize, collected: Collected, mutate: Mutate) -> Js<Flow> {
    if index >= groups.len() {
        let (successful, failed, failures) = &*collected.borrow();
        let mut by_id: Dirs = Vec::new();
        for (id, failure) in failures {
            dirs_set(&mut by_id, id.clone(), failure.clone());
        }
        let successful_ids: Vec<Value> = ids.iter().filter(|id| successful.has(id)).cloned().collect();
        let failed_ids: Vec<Value> = ids.iter().filter(|id| failed.has(id)).cloned().collect();
        let failures: Vec<Value> = ids.iter().filter_map(|id| dirs_get(&by_id, id)).filter(truthy).collect();
        return Ok(Flow::Return(record(&[
            ("successfulIds", array(successful_ids)),
            ("failedIds", array(failed_ids)),
            ("failures", array(failures)),
        ])));
    }
    let ran = mutate_in_parallel(ctx, groups[index].clone(), mutate.clone())?;
    let resumed = task.clone();
    promise::await_value(ctx, &task, ran, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let result = outcome?;
        {
            let mut held = collected.borrow_mut();
            for id in iterate(&crate::js::get(&result, "successfulIds", "result.successfulIds")?, "result.successfulIds")? {
                held.0.add(id);
            }
            for id in iterate(&crate::js::get(&result, "failedIds", "result.failedIds")?, "result.failedIds")? {
                held.1.add(id);
            }
            for failure in iterate(&crate::js::get(&result, "failures", "result.failures")?, "result.failures")? {
                let id = crate::js::get(&failure, "sessionId", "failure.sessionId")?;
                held.2.push((id, failure));
            }
        }
        depth_turn(ctx, resumed, ids, groups, index + 1, collected, mutate)
    })
}

/// `abortWorkingSessionsBeforeRemoval(sessionIds, knownDirectoryById)`.
fn abort_working(ctx: &mut Ctx<'_>, state: S, ids: Vec<Value>, known: Rc<Dirs>) -> Js {
    spawn(ctx, move |ctx, task| {
        if !truthy(&state.child_stores()) || ids.is_empty() {
            return Ok(Flow::Return(Value::Undefined));
        }
        let depths = session_depths(ctx, &state, &ids)?;
        let ordered: Vec<Value> = by_depth_deepest_first(&ids, &depths).into_iter().flatten().collect();
        abort_turn(ctx, task.clone(), state, Rc::new(ordered), 0, known)
    })
}

fn abort_turn(ctx: &mut Ctx<'_>, task: Obj, state: S, ids: Rc<Vec<Value>>, mut index: usize, known: Rc<Dirs>) -> Js<Flow> {
    while index < ids.len() {
        let id = ids[index].clone();
        index += 1;
        let directory = directory_for_mutation(ctx, &state, &id, Some(&known))?;
        if !truthy(&directory) {
            continue;
        }
        let store = match directory_store(ctx, &state, &directory) {
            Ok(store) => store,
            Err(thrown) if ctx.halted() => return Err(thrown),
            Err(_) => continue,
        };
        let current = state_of(ctx, &store)?;
        let statuses = ctx.member(&current, "session_status", "state.session_status")?;
        let status = at(ctx, &statuses, &id, "state.session_status[sessionId]")?;
        let permissions = ctx.member(&current, "permission", "state.permission")?;
        let permissions = or_else(at(ctx, &permissions, &id, "state.permission[sessionId]")?, || Ok(array(Vec::new())))?;
        let messages = ctx.member(&current, "message", "state.message")?;
        let messages = or_else(at(ctx, &messages, &id, "state.message[sessionId]")?, || Ok(array(Vec::new())))?;
        let input = record(&[("status", status.clone()), ("permissions", permissions), ("messages", messages)]);
        if !truthy(&ctx.port("isSessionWorkingFromState", &[input])?) {
            continue;
        }
        let caught = |ctx: &mut Ctx<'_>, id: &Value, thrown: Value| -> Js<()> {
            if ctx.halted() {
                return Err(thrown);
            }
            if !plant::on("sa-removal-guard-kept") {
                ctx.port("clearAbortGuard", std::slice::from_ref(id))?;
            }
            Ok(())
        };
        let started = (|| -> Js {
            post_abort_requested_mark(ctx, &state, &id, &directory)?;
            ctx.port("registerManualAbortGuard", &[id.clone(), directory.clone(), status])?;
            let namespace = ctx.member(&sdk(&state)?, "session", "sdk().session")?;
            let abort = ctx.member(&namespace, "abort", "sdk().session.abort")?;
            let request = record(&[("sessionID", id.clone()), ("directory", directory.clone())]);
            let mut options = Props::default();
            options.set(crate::js::s("signal"), Value::Object(signal::signal(false, Value::Undefined)));
            let headers = ctx.port("abortSourceHeaders", &[Value::str("session_removal")])?;
            spread_into(ctx, &mut options, &headers, "abortSourceHeaders(source)")?;
            ctx.call(&abort, &[request, object(options)], "sdk().session.abort")
        })();
        match started {
            Err(thrown) => caught(ctx, &id, thrown)?,
            Ok(aborted) => {
                let (resumed, state) = (task.clone(), state.clone());
                return promise::await_value(ctx, &task, aborted, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                    let marked = outcome.and_then(|_| {
                        let message = latest_assistant_message(ctx, &state, &id, &directory)?;
                        mark_session_abort(ctx, &state, &id, "manual", &message)
                    });
                    if let Err(thrown) = marked {
                        caught(ctx, &id, thrown)?;
                    }
                    abort_turn(ctx, resumed, state, ids, index, known)
                });
            }
        }
    }
    Ok(Flow::Return(Value::Undefined))
}

// ---------------------------------------------------------------- the archive request

/// `retry(fn, { attempts, delay, factor: 2, maxDelay, retryIf: isRetryableSessionMutationError })`.
fn retry(ctx: &mut Ctx<'_>, attempt: Rc<dyn Fn(&mut Ctx<'_>) -> Js>, attempts: usize, delay: f64, max_delay: f64) -> Js {
    spawn(ctx, move |ctx, task| retry_turn(ctx, task.clone(), 0, attempt, attempts, delay, max_delay))
}

fn retry_turn(ctx: &mut Ctx<'_>, task: Obj, round: usize, attempt: Rc<dyn Fn(&mut Ctx<'_>) -> Js>, attempts: usize, delay: f64, max_delay: f64) -> Js<Flow> {
    let failed = move |ctx: &mut Ctx<'_>, task: Obj, thrown: Value, attempt: Rc<dyn Fn(&mut Ctx<'_>) -> Js>| -> Js<Flow> {
        if ctx.halted() {
            return Err(thrown);
        }
        if round + 1 >= attempts || !is_retryable_mutation_error(ctx, &thrown)? {
            return Err(thrown);
        }
        let factor = if plant::on("sa-retry-delay-unscaled") { 1.0 } else { 2.0 };
        let wait = math_min(delay * f64::powi(factor, round as i32), max_delay);
        let slept = sleep(ctx, wait)?;
        let resumed = task.clone();
        promise::await_value(ctx, &task, slept, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            outcome?;
            retry_turn(ctx, resumed, round + 1, attempt, attempts, delay, max_delay)
        })
    };
    match attempt(ctx) {
        Err(thrown) => failed(ctx, task, thrown, attempt),
        Ok(started) => {
            let (resumed, again) = (task.clone(), attempt.clone());
            promise::await_value(ctx, &task, started, move |ctx: &mut Ctx<'_>, outcome: Outcome| match outcome {
                Ok(value) => Ok(Flow::Return(value)),
                Err(thrown) => failed(ctx, resumed, thrown, again),
            })
        }
    }
}

/// `updateSessionArchivedTime(sessionId, directory, archived, label)`.
fn update_archived_time(ctx: &mut Ctx<'_>, state: S, id: Value, directory: Value, archived: Value, label: &'static str) -> Js {
    spawn(ctx, move |ctx, task| {
        let request_state = state.clone();
        let attempt: Rc<dyn Fn(&mut Ctx<'_>) -> Js> = Rc::new(move |ctx: &mut Ctx<'_>| {
            let (state, id, directory, archived) = (request_state.clone(), id.clone(), directory.clone(), archived.clone());
            spawn(ctx, move |ctx, task| {
                let namespace = ctx.member(&sdk(&state)?, "session", "sdk().session")?;
                let update = ctx.member(&namespace, "update", "sdk().session.update")?;
                let request = record(&[("sessionID", id), ("directory", directory), ("time", record(&[("archived", archived)]))]);
                let answer = ctx.call(&update, &[request], "sdk().session.update")?;
                promise::await_value(ctx, task, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                    let result = outcome?;
                    let failure = opt_member(ctx, &result, "error", "result?.error")?;
                    if matches!(failure, Value::Undefined) || matches!(ctx.member(&result, "error", "result.error")?, Value::Null) {
                        return Ok(Flow::Return(Value::Undefined));
                    }
                    let failure = ctx.member(&result, "error", "result.error")?;
                    let response = ctx.member(&result, "response", "result.response")?;
                    let status = or_else(opt_member(ctx, &response, "status", "result.response?.status")?, || {
                        let failure = ctx.member(&result, "error", "result.error")?;
                        read_error_status(ctx, &failure)
                    })?;
                    Err(sdk_mutation_error(ctx, label, &failure, &status)?)
                })
            })
        });
        let timing = state.archive_timing();
        let delay = to_number(&ctx.member(&timing, "retryDelayMs", "sessionArchiveTiming.retryDelayMs")?);
        let max_delay = to_number(&ctx.member(&timing, "retryMaxDelayMs", "sessionArchiveTiming.retryMaxDelayMs")?);
        let attempts = if plant::on("sa-archive-attempts-eight") {
            ARCHIVE_ATTEMPTS - 1
        } else {
            ARCHIVE_ATTEMPTS
        };
        let retried = retry(ctx, attempt, attempts, delay, max_delay)?;
        promise::await_value(ctx, task, retried, |_: &mut Ctx<'_>, outcome: Outcome| {
            outcome.map(|_| Flow::Return(Value::Undefined))
        })
    })
}

// ---------------------------------------------------------------- the exports

/// The selection a removal may give back: `ui.currentSessionId`, its directory, whether it may be restored and the
/// navigation revision expected then.
struct Selection {
    previous: Value,
    previous_directory: Value,
    may_restore: bool,
    expected: Value,
}

/// From `const ui = getSessionUIStore().getState()` to `if (mayRestoreSelection) expectedNavigationRevision = ...`.
fn invalidate_selection(ctx: &mut Ctx<'_>, ids: &[Value], directory_by_id: &Dirs, expected: Value) -> Js<Selection> {
    let ui = ui_state(ctx)?;
    let previous = ctx.member(&ui, "currentSessionId", "ui.currentSessionId")?;
    let previous_directory = if truthy(&previous) {
        dir_of(directory_by_id, &previous)
    } else {
        Value::Undefined
    };
    let pending = ctx.member(&ui, "pendingSessionId", "ui.pendingSessionId")?;
    let may_restore = !truthy(&pending) && strict_equals(&expected, &ctx.port("getRetentionNavigationRevision", &[])?);
    for id in ids {
        call_member(
            ctx,
            &ui,
            "invalidateSessionSelection",
            std::slice::from_ref(id),
            "ui.invalidateSessionSelection",
        )?;
    }
    let expected = if may_restore {
        ctx.port("getRetentionNavigationRevision", &[])?
    } else {
        expected
    };
    Ok(Selection {
        previous,
        previous_directory,
        may_restore,
        expected,
    })
}

/// What a removal (`deleteSessions`, `archiveSessions`) gives back when its mutations fail: the membership mutation
/// it settles, the directory stores' sessions it removed, the known snapshots and the selection.
struct Rollback<'a> {
    membership: &'a Value,
    removal: &'a Removal,
    snapshots: &'a [Value],
    selection: &'a Selection,
}

/// The end of a removal: settle the membership, give the failed sessions back, restore the selection, refresh.
fn finish_removal(ctx: &mut Ctx<'_>, state: &S, rollback: Rollback<'_>, result: &Value, marked: Option<(&str, &Dirs)>) -> Js<(Value, Value, Value)> {
    let Rollback {
        membership,
        removal,
        snapshots,
        selection,
    } = rollback;
    let successful = crate::js::get(result, "successfulIds", "result.successfulIds")?;
    let failed = crate::js::get(result, "failedIds", "result.failedIds")?;
    let failures = crate::js::get(result, "failures", "result.failures")?;
    let settled = record(&[("successfulIds", successful.clone()), ("failedIds", failed.clone())]);
    ctx.port("settleGlobalSessionMembershipMutation", &[membership.clone(), settled])?;
    let successful_ids = iterate(&successful, "successfulIds")?;
    let failed_ids = iterate(&failed, "failedIds")?;
    if let Some((port, directory_by_id)) = marked {
        for id in &successful_ids {
            ctx.port(port, &[id.clone(), dir_of(directory_by_id, id)])?;
        }
    }
    if !plant::on("sa-failed-removal-unrestored") {
        restore_removed(ctx, state, removal, &failed_ids)?;
    }
    let global = port_state(ctx, "useGlobalSessionsStore")?;
    let restore = ctx.member(&global, "restoreSessions", "useGlobalSessionsStore.getState().restoreSessions")?;
    let restored = filter_snapshots(ctx, snapshots, &failed_ids)?;
    ctx.call(&restore, &[array(restored)], "useGlobalSessionsStore.getState().restoreSessions")?;
    if selection.may_restore
        && truthy(&selection.previous)
        && failed_ids.iter().any(|id| crate::js::same_value_zero(id, &selection.previous))
        && !plant::on("sa-selection-not-restored")
    {
        let ui = ui_state(ctx)?;
        let directory = or_else(selection.previous_directory.clone(), || Ok(Value::Null))?;
        let options = record(&[("expectedNavigationRevision", selection.expected.clone())]);
        call_member(
            ctx,
            &ui,
            "setCurrentSession",
            &[selection.previous.clone(), directory, options],
            "setCurrentSession",
        )?;
    }
    if !successful_ids.is_empty() {
        ctx.port("queueGlobalSessionsRefreshAfterMutation", &[])?;
    }
    Ok((successful, failed, failures))
}

/// `{ <done>: [], failedIds: ids, failures: ids.map(...) }` when the connection never came.
fn unconnected(ctx: &mut Ctx<'_>, done: &str, ids: &[Value], ids_value: &Value, thrown: Value) -> Js<Flow> {
    if ctx.halted() {
        return Err(thrown);
    }
    let mut failures = Vec::new();
    for id in ids {
        failures.push(mutation_failure(ctx, id, &thrown)?);
    }
    Ok(Flow::Return(record(&[
        (done, array(Vec::new())),
        ("failedIds", ids_value.clone()),
        ("failures", array(failures)),
    ])))
}

/// `if (!useConfigStore.getState().isConnected) { try { await waitForConnectionOrThrow(grace) } catch { return ... } }`
/// then `rest`.
fn when_connected(
    ctx: &mut Ctx<'_>,
    task: &Obj,
    grace: Value,
    done: &'static str,
    ids: Rc<Vec<Value>>,
    ids_value: Value,
    rest: impl FnOnce(&mut Ctx<'_>, Obj) -> Js<Flow> + 'static,
) -> Js<Flow> {
    let config = port_state(ctx, "useConfigStore")?;
    if truthy(&ctx.member(&config, "isConnected", "useConfigStore.getState().isConnected")?) || plant::on("sa-connection-wait-skipped") {
        return rest(ctx, task.clone());
    }
    let waited = super::session_actions::wait_for_connection(ctx, grace)?;
    let resumed = task.clone();
    promise::await_value(ctx, task, waited, move |ctx: &mut Ctx<'_>, outcome: Outcome| match outcome {
        Ok(_) => rest(ctx, resumed),
        Err(thrown) => unconnected(ctx, done, &ids, &ids_value, thrown),
    })
}

/// `deleteSessions(sessionIds)`.
pub(crate) fn delete_sessions(ctx: &mut Ctx<'_>, state: S, session_ids: Value) -> Js {
    spawn(ctx, move |ctx, task| {
        let expected = ctx.port("getRetentionNavigationRevision", &[])?;
        let (ids, known) = expand(ctx, &state, &session_ids)?;
        if ids.is_empty() {
            let empty = record(&[
                ("deletedIds", array(Vec::new())),
                ("failedIds", array(Vec::new())),
                ("failures", array(Vec::new())),
            ]);
            return Ok(Flow::Return(empty));
        }
        let ids_value = array(ids.clone());
        let ids = Rc::new(ids);
        let known = Rc::new(known);
        let (rest_ids, rest_value) = (ids.clone(), ids_value.clone());
        when_connected(ctx, task, Value::Undefined, "deletedIds", ids, ids_value, move |ctx, task| {
            let (ids, ids_value) = (rest_ids, rest_value);
            let mut directory_by_id: Dirs = Vec::new();
            for id in ids.iter() {
                let directory = directory_for_mutation(ctx, &state, id, Some(&known))?;
                directory_by_id.push((id.clone(), directory));
            }
            let directory_by_id = Rc::new(directory_by_id);
            let depths = session_depths(ctx, &state, &ids)?;
            let snapshots = known_snapshots(ctx, &state, &ids)?;
            let aborted = abort_working(ctx, state.clone(), ids.to_vec(), known.clone())?;
            let resumed = task.clone();
            promise::await_value(ctx, &task, aborted, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                outcome?;
                let mutation = record(&[("kind", Value::str("delete")), ("sessionIds", ids_value)]);
                let membership = ctx.port("beginGlobalSessionMembershipMutation", &[mutation])?;
                let removal = optimistic_remove(ctx, &state, &ids, Some(&known))?;
                let selection = invalidate_selection(ctx, &ids, &directory_by_id, expected)?;
                let (request_state, request_dirs) = (state.clone(), directory_by_id.clone());
                let mutate: Mutate = Rc::new(move |ctx: &mut Ctx<'_>, id: Value| {
                    let (state, dirs) = (request_state.clone(), request_dirs.clone());
                    spawn(ctx, move |ctx, task| {
                        let namespace = ctx.member(&sdk(&state)?, "session", "sdk().session")?;
                        let delete = ctx.member(&namespace, "delete", "sdk().session.delete")?;
                        let directory = dir_of(&dirs, &id);
                        let request = record(&[("sessionID", id), ("directory", directory)]);
                        let options = record(&[("throwOnError", Value::Bool(true))]);
                        let answer = ctx.call(&delete, &[request, options], "sdk().session.delete")?;
                        promise::await_value(ctx, task, answer, |_: &mut Ctx<'_>, outcome: Outcome| {
                            outcome.map(|_| Flow::Return(Value::Undefined))
                        })
                    })
                });
                let mutated = mutate_in_depth_order(ctx, ids.to_vec(), depths, mutate)?;
                promise::await_value(ctx, &resumed, mutated, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                    let result = outcome?;
                    let (successful, failed, failures) = finish_removal(
                        ctx,
                        &state,
                        Rollback {
                            membership: &membership,
                            removal: &removal,
                            snapshots: &snapshots,
                            selection: &selection,
                        },
                        &result,
                        None,
                    )?;
                    Ok(Flow::Return(record(&[
                        ("deletedIds", successful),
                        ("failedIds", failed),
                        ("failures", failures),
                    ])))
                })
            })
        })
    })
}

/// `deleteSessionInDirectory(sessionId, directory)`.
pub(crate) fn delete_session_in_directory(ctx: &mut Ctx<'_>, state: S, id: Value, directory: Value) -> Js {
    spawn(ctx, move |ctx, task| {
        if !truthy(&state.child_stores()) {
            return Ok(Flow::Return(Value::Bool(false)));
        }
        let known = Rc::new(vec![(id.clone(), directory.clone())]);
        let aborted = abort_working(ctx, state.clone(), vec![id.clone()], known)?;
        let resumed = task.clone();
        promise::await_value(ctx, task, aborted, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            outcome?;
            let snapshots = known_snapshots(ctx, &state, std::slice::from_ref(&id))?;
            let mutation = record(&[("kind", Value::str("delete")), ("sessionIds", array(vec![id.clone()]))]);
            let membership = ctx.port("beginGlobalSessionMembershipMutation", &[mutation])?;
            let stores = state.child_stores();
            let store = call_member(ctx, &stores, "ensureChild", std::slice::from_ref(&directory), "_childStores.ensureChild")?;
            let current = state_of(ctx, &store)?;
            let sessions = Obj::array(iterate(&ctx.member(&current, "session", "current.session")?, "current.session")?);
            let key = by_id(ctx, &state)?;
            let result = binary(ctx, "search", &[Value::Object(sessions.clone()), id.clone(), key])?;
            let mut snapshot = None;
            if truthy(&ctx.member(&result, "found", "result.found")?) {
                snapshot = Some(ctx.member(&current, "session", "current.session")?);
                let index = ctx.member(&result, "index", "result.index")?;
                splice(&sessions, &index, 1, None)?;
                call_member(ctx, &store, "setState", &[record(&[("session", Value::Object(sessions))])], "store.setState")?;
            }
            let ui = ui_state(ctx)?;
            call_member(
                ctx,
                &ui,
                "invalidateSessionSelection",
                std::slice::from_ref(&id),
                "ui.invalidateSessionSelection",
            )?;
            let held = Rc::new(DeleteInDirectory {
                state,
                id,
                directory,
                membership,
                snapshot,
                snapshots,
            });
            let started = (|| -> Js {
                let namespace = ctx.member(&sdk(&held.state)?, "session", "sdk().session")?;
                let delete = ctx.member(&namespace, "delete", "sdk().session.delete")?;
                let request = record(&[("sessionID", held.id.clone()), ("directory", held.directory.clone())]);
                let options = record(&[("throwOnError", Value::Bool(true))]);
                ctx.call(&delete, &[request, options], "sdk().session.delete")
            })();
            let answer = match started {
                Ok(answer) => answer,
                Err(thrown) => return held.failed(ctx, thrown),
            };
            promise::await_value(ctx, &resumed, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                let done = outcome.and_then(|_| {
                    let settled = record(&[("successfulIds", array(vec![held.id.clone()])), ("failedIds", array(Vec::new()))]);
                    ctx.port("settleGlobalSessionMembershipMutation", &[held.membership.clone(), settled])?;
                    ctx.port("queueGlobalSessionsRefreshAfterMutation", &[])?;
                    Ok(Flow::Return(Value::Bool(true)))
                });
                match done {
                    Ok(flow) => Ok(flow),
                    Err(thrown) => held.failed(ctx, thrown),
                }
            })
        })
    })
}

/// What `deleteSessionInDirectory` keeps across its request.
struct DeleteInDirectory {
    state: S,
    id: Value,
    directory: Value,
    membership: Value,
    snapshot: Option<Value>,
    snapshots: Vec<Value>,
}

impl DeleteInDirectory {
    /// The `catch (error)`.
    fn failed(&self, ctx: &mut Ctx<'_>, thrown: Value) -> Js<Flow> {
        if ctx.halted() {
            return Err(thrown);
        }
        let settled = record(&[("successfulIds", array(Vec::new())), ("failedIds", array(vec![self.id.clone()]))]);
        ctx.port("settleGlobalSessionMembershipMutation", &[self.membership.clone(), settled])?;
        if let Some(snapshot) = &self.snapshot {
            restore_removed(
                ctx,
                &self.state,
                &vec![(self.directory.clone(), snapshot.clone())],
                std::slice::from_ref(&self.id),
            )?;
        }
        let global = port_state(ctx, "useGlobalSessionsStore")?;
        call_member(
            ctx,
            &global,
            "restoreSessions",
            &[array(self.snapshots.clone())],
            "useGlobalSessionsStore.getState().restoreSessions",
        )?;
        Ok(Flow::Return(Value::Bool(false)))
    }
}

/// `archiveSessions(sessionIds)`.
pub(crate) fn archive_sessions(ctx: &mut Ctx<'_>, state: S, session_ids: Value) -> Js {
    spawn(ctx, move |ctx, task| {
        let expected = ctx.port("getRetentionNavigationRevision", &[])?;
        let (expanded, known) = expand(ctx, &state, &session_ids)?;
        let cascade = Rc::new(cascade_descendants(ctx, &state, &expanded)?);
        let mut already = IdSet::default();
        for session in known_snapshots(ctx, &state, &expanded)? {
            let id = id_of(ctx, &session)?;
            if !cascade.has(&id) || plant::on("sa-archived-descendants-rearchived") {
                continue;
            }
            let time = ctx.member(&session, "time", "session.time")?;
            if truthy(&opt_member(ctx, &time, "archived", "session.time?.archived")?) {
                already.add(id_of(ctx, &session)?);
            }
        }
        let ids: Vec<Value> = expanded.into_iter().filter(|id| !already.has(id)).collect();
        if ids.is_empty() {
            let empty = record(&[
                ("archivedIds", array(Vec::new())),
                ("failedIds", array(Vec::new())),
                ("failures", array(Vec::new())),
            ]);
            return Ok(Flow::Return(empty));
        }
        let ids_value = array(ids.clone());
        let ids = Rc::new(ids);
        let known = Rc::new(known);
        let timing = state.archive_timing();
        let grace = ctx.member(&timing, "connectionGraceMs", "sessionArchiveTiming.connectionGraceMs")?;
        let (rest_ids, rest_value) = (ids.clone(), ids_value.clone());
        when_connected(ctx, task, grace, "archivedIds", ids, ids_value, move |ctx, task| {
            let (ids, ids_value) = (rest_ids, rest_value);
            let archived_at = ctx.date_now()?;
            let mut directory_by_id: Dirs = Vec::new();
            for id in ids.iter() {
                let directory = directory_for_mutation(ctx, &state, id, Some(&known))?;
                directory_by_id.push((id.clone(), directory));
            }
            let directory_by_id = Rc::new(directory_by_id);
            let snapshots = known_snapshots(ctx, &state, &ids)?;
            let aborted = abort_working(ctx, state.clone(), ids.to_vec(), known.clone())?;
            let resumed = task.clone();
            promise::await_value(ctx, &task, aborted, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                outcome?;
                let mutation = record(&[
                    ("kind", Value::str("archive")),
                    ("sessionIds", ids_value),
                    ("snapshots", array(snapshots.clone())),
                    ("archivedAt", archived_at.clone()),
                ]);
                let membership = ctx.port("beginGlobalSessionMembershipMutation", &[mutation])?;
                let removal = optimistic_remove(ctx, &state, &ids, Some(&known))?;
                let selection = invalidate_selection(ctx, &ids, &directory_by_id, expected)?;
                let (request_state, request_dirs) = (state.clone(), directory_by_id.clone());
                let mutate: Mutate = Rc::new(move |ctx: &mut Ctx<'_>, id: Value| {
                    let (state, dirs, cascade, archived_at) = (request_state.clone(), request_dirs.clone(), cascade.clone(), archived_at.clone());
                    spawn(ctx, move |ctx, task| {
                        let caught = move |ctx: &mut Ctx<'_>, id: &Value, thrown: Value| -> Js<Flow> {
                            if ctx.halted() {
                                return Err(thrown);
                            }
                            if cascade.has(id) && !plant::on("sa-cascade-404-fails") && strict_equals(&read_error_status(ctx, &thrown)?, &Value::Number(404.0))
                            {
                                return Ok(Flow::Return(Value::Undefined));
                            }
                            Err(thrown)
                        };
                        let directory = dir_of(&dirs, &id);
                        match update_archived_time(ctx, state, id.clone(), directory, archived_at, "archive") {
                            Err(thrown) => caught(ctx, &id, thrown),
                            Ok(updated) => promise::await_value(ctx, task, updated, move |ctx: &mut Ctx<'_>, outcome: Outcome| match outcome {
                                Ok(_) => Ok(Flow::Return(Value::Undefined)),
                                Err(thrown) => caught(ctx, &id, thrown),
                            }),
                        }
                    })
                });
                let mutated = mutate_in_parallel(ctx, ids.to_vec(), mutate)?;
                promise::await_value(ctx, &resumed, mutated, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                    let result = outcome?;
                    let marked = Some(("markArchived", &*directory_by_id));
                    let (successful, failed, failures) = finish_removal(
                        ctx,
                        &state,
                        Rollback {
                            membership: &membership,
                            removal: &removal,
                            snapshots: &snapshots,
                            selection: &selection,
                        },
                        &result,
                        marked,
                    )?;
                    Ok(Flow::Return(record(&[
                        ("archivedIds", successful),
                        ("failedIds", failed),
                        ("failures", failures),
                    ])))
                })
            })
        })
    })
}

/// `unarchiveSessions(sessionIds)`.
pub(crate) fn unarchive_sessions(ctx: &mut Ctx<'_>, state: S, session_ids: Value) -> Js {
    spawn(ctx, move |ctx, task| {
        let (ids, known) = expand(ctx, &state, &session_ids)?;
        if ids.is_empty() {
            let empty = record(&[
                ("unarchivedIds", array(Vec::new())),
                ("failedIds", array(Vec::new())),
                ("failures", array(Vec::new())),
            ]);
            return Ok(Flow::Return(empty));
        }
        let mut directory_by_id: Dirs = Vec::new();
        for id in &ids {
            let directory = directory_for_mutation(ctx, &state, id, Some(&known))?;
            directory_by_id.push((id.clone(), directory));
        }
        let directory_by_id = Rc::new(directory_by_id);
        let snapshots = known_snapshots(ctx, &state, &ids)?;
        let mut optimistic_ids = IdSet::default();
        for session in &snapshots {
            let optimistic = mark_unarchived(ctx, session)?;
            optimistic_ids.add(id_of(ctx, &optimistic)?);
        }
        let mutation = record(&[
            ("kind", Value::str("unarchive")),
            ("sessionIds", array(ids.clone())),
            ("snapshots", array(snapshots.clone())),
        ]);
        let membership = ctx.port("beginGlobalSessionMembershipMutation", &[mutation])?;
        let optimistic = if plant::on("sa-unarchive-not-optimistic") {
            Vec::new()
        } else {
            optimistic_unarchive(ctx, &state, &ids, &directory_by_id)?
        };
        let (request_state, request_dirs) = (state.clone(), directory_by_id.clone());
        // `(sessionId) => updateSessionArchivedTime(...)`: no async arrow, the request's own promise.
        let mutate: Mutate = Rc::new(move |ctx: &mut Ctx<'_>, id: Value| {
            let directory = dir_of(&request_dirs, &id);
            update_archived_time(ctx, request_state.clone(), id, directory, Value::Number(0.0), "unarchive")
        });
        let mutated = mutate_in_parallel(ctx, ids, mutate)?;
        promise::await_value(ctx, task, mutated, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let result = outcome?;
            let successful = crate::js::get(&result, "successfulIds", "result.successfulIds")?;
            let failed = crate::js::get(&result, "failedIds", "result.failedIds")?;
            let failures = crate::js::get(&result, "failures", "result.failures")?;
            let settled = record(&[("successfulIds", successful.clone()), ("failedIds", failed.clone())]);
            ctx.port("settleGlobalSessionMembershipMutation", &[membership, settled])?;
            let successful_ids = iterate(&successful, "successfulIds")?;
            let failed_ids = iterate(&failed, "failedIds")?;
            for id in &successful_ids {
                ctx.port("markUnarchived", &[id.clone(), dir_of(&directory_by_id, id)])?;
            }
            if !failed_ids.is_empty() {
                restore_unarchived(ctx, &state, &optimistic, &failed_ids)?;
                let failed_optimistic: Vec<Value> = failed_ids.iter().filter(|id| optimistic_ids.has(id)).cloned().collect();
                let global = port_state(ctx, "useGlobalSessionsStore")?;
                call_member(
                    ctx,
                    &global,
                    "removeSessions",
                    &[array(failed_optimistic)],
                    "useGlobalSessionsStore.getState().removeSessions",
                )?;
                let global = port_state(ctx, "useGlobalSessionsStore")?;
                let restore = ctx.member(&global, "restoreSessions", "useGlobalSessionsStore.getState().restoreSessions")?;
                let restored = filter_snapshots(ctx, &snapshots, &failed_ids)?;
                ctx.call(&restore, &[array(restored)], "useGlobalSessionsStore.getState().restoreSessions")?;
            }
            if !successful_ids.is_empty() {
                ctx.port("queueGlobalSessionsRefreshAfterMutation", &[])?;
            }
            Ok(Flow::Return(record(&[
                ("unarchivedIds", successful),
                ("failedIds", failed),
                ("failures", failures),
            ])))
        })
    })
}
