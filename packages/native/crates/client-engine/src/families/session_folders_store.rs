//! `packages/ui/src/stores/useSessionFoldersStore.ts` (family `session-folders-store`, package C18): the session
//! folders per scope key and the collapsed folder ids, a zustand store behind the dev-gated devtools middleware (a
//! pass-through outside a development build, `persist.rs`). While the module loads it takes the safe storage
//! (`getSafeStorage()`, a port taken at load) and reads the two local copies from it (`getItem`, load calls); nothing
//! stored makes an empty map and an empty Set (a stored copy is refused: no recording holds one, and a throwing read
//! is the empty value, as the TypeScript's `catch`). Every write sets the state and then `persistState`: each local
//! copy is written by a 300 ms debounce timer whose handle lives in a module binding (`persistFoldersTimer`,
//! `persistCollapsedTimer`; the next write clears it, possibly in a later case) and whose value waits in another
//! (`pendingFoldersMap`, `pendingCollapsedIds`); the timer's callback calls the storage's `setItem` (a port call of
//! the timer's step) and clears the pending value, a throw swallowed. Then the disk copy reads `typeof window` (a
//! global read): with no window, the test environment's, it stops there (a window is refused, as is the module's
//! load-time `beforeunload` listener and disk hydration, which only a window reaches). A new folder's id is
//! `crypto.randomUUID()` (a draw), its time `Date.now()` (a clock read).

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Value, error, get, json_stringify, s, same_value_zero, strict_equals, to_property_key, truthy, type_of};
use crate::plant;

use super::part_delta::string_method;
use super::provider_recovery_store::{spread_with, with_entry};
use super::store::{Callable, Core, StoreFamily, Unit, copy_set, new_set, read, record, set_add, set_delete, set_has};

pub struct SessionFoldersStore {
    /// The safe storage the module took while it loaded (`const safeStorage = getSafeStorage()`).
    storage: Value,
    persist_folders_timer: Value,
    persist_collapsed_timer: Value,
    pending_folders_map: Value,
    pending_collapsed_ids: Value,
}

const FOLDERS_STORAGE_KEY: &str = "oc.sessions.folders";
const COLLAPSED_STORAGE_KEY: &str = "oc.sessions.folderCollapse";
const ARCHIVED_SCOPE_PREFIX: &str = "__archived__:";
const WRITE_DELAY_MS: f64 = 300.0;

const ACTIONS: &[&str] = &[
    "getFoldersForScope",
    "createFolder",
    "renameFolder",
    "deleteFolder",
    "addSessionToFolder",
    "addSessionsToFolder",
    "removeSessionsFromFolders",
    "removeSessionFromFolder",
    "toggleFolderCollapse",
    "cleanupSessions",
    "getSessionFolderId",
];

fn array(items: Vec<Value>) -> Value {
    Value::Object(Obj::array(items))
}

/// The elements of an array the store maps, filters or walks: what is no array is the engine's TypeError (`expression`
/// names the method), and an array with holes is refused (`map` would keep them; no recorded case has one).
fn elements(ctx: &mut Ctx<'_>, value: &Value, expression: &str) -> Js<Vec<Value>> {
    if value.is_nullish() {
        return Err(crate::js::not_an_object(value, expression));
    }
    let Value::Object(object) = value else {
        return Err(error(
            "TypeError",
            &format!("client-engine: {expression} on a {} is not reproduced", type_of(value)),
        ));
    };
    if !object.is_array() {
        return Err(error(
            "TypeError",
            &format!("client-engine: {expression} on a {} is not reproduced", type_of(value)),
        ));
    }
    let present = object.present_elements().unwrap_or_default();
    if object.array_len().is_some_and(|length| length as usize != present.len()) {
        return Err(ctx.refuse(format!("{expression} on an array with holes, which no recorded case has")));
    }
    Ok(present)
}

/// `array.length`.
fn length(value: &Value, expression: &str) -> Js {
    get(value, "length", expression)
}

/// `base[key]` for a computed key value.
fn index(base: &Value, key: &Value, expression: &str) -> Js {
    if base.is_nullish() {
        return Err(crate::js::not_an_object(base, expression));
    }
    Ok(crate::js::member(base, &to_property_key(key)?).unwrap_or(Value::Undefined))
}

/// `Array.from(set)`: a Set's values in order.
fn set_values(set: &Value, expression: &str) -> Js<Vec<Value>> {
    match set {
        Value::Object(object) => match &object.borrow().kind {
            Kind::Set(values) => Ok(values.clone()),
            _ => Err(error(
                "TypeError",
                &format!("client-engine: Array.from({expression}) of no Set is not reproduced"),
            )),
        },
        _ => Err(error(
            "TypeError",
            &format!("client-engine: Array.from({expression}) of no Set is not reproduced"),
        )),
    }
}

/// `syncCollapsedAfterFolderCleanup(prevFolders, nextFolders, collapsedFolderIds)`: a copy of the collapsed set
/// without the folders that went, `None` (null) when none of them was collapsed.
fn sync_collapsed(ctx: &mut Ctx<'_>, previous: &Value, next: &Value, collapsed: &Value) -> Js<Option<Value>> {
    let next_ids = new_set();
    for folder in elements(ctx, next, "nextFolders.map")? {
        set_add(&next_ids, get(&folder, "id", "folder.id")?, "nextFolderIds")?;
    }
    let mut next_collapsed: Option<Value> = None;
    for folder in elements(ctx, previous, "prevFolders")? {
        let id = get(&folder, "id", "folder.id")?;
        if !set_has(&next_ids, &id, "nextFolderIds")? && set_has(collapsed, &id, "collapsedFolderIds")? {
            if plant::on("sfs-sync-collapsed-skipped") {
                continue;
            }
            let target = match &next_collapsed {
                Some(target) => target.clone(),
                None => {
                    let made = copy_set(collapsed, "collapsedFolderIds")?;
                    next_collapsed = Some(made.clone());
                    made
                }
            };
            set_delete(&target, &id, "nextCollapsed")?;
        }
    }
    Ok(next_collapsed)
}

/// `{ ...folder, <key>: value }`.
fn folder_with(folder: &Value, key: &str, value: Value) -> Value {
    spread_with(folder, &[(key, value)])
}

impl SessionFoldersStore {
    fn folders_map(unit: &Unit<Self>) -> Js {
        read(&unit.core.state(), "foldersMap", "get().foldersMap")
    }

    fn collapsed(unit: &Unit<Self>) -> Js {
        read(&unit.core.state(), "collapsedFolderIds", "get().collapsedFolderIds")
    }

    /// `persistFolders(foldersMap)`: the pending value, the old timer cleared, a new one set.
    fn persist_folders(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, folders_map: &Value) -> Js<()> {
        unit.family.pending_folders_map = folders_map.clone();
        if !plant::on("sfs-folders-timer-not-cleared") {
            ctx.clear_timer(&unit.family.persist_folders_timer.clone())?;
        }
        let callback = unit.core.hand_out("persistFolders", vec![folders_map.clone()]);
        let delay = if plant::on("sfs-write-delay-250") { 250.0 } else { WRITE_DELAY_MS };
        unit.family.persist_folders_timer = ctx.set_timer(&callback, &[], &Value::Number(delay), false)?;
        Ok(())
    }

    /// `persistCollapsed(collapsedFolderIds)`.
    fn persist_collapsed(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, collapsed: &Value) -> Js<()> {
        unit.family.pending_collapsed_ids = collapsed.clone();
        ctx.clear_timer(&unit.family.persist_collapsed_timer.clone())?;
        let callback = unit.core.hand_out("persistCollapsed", vec![collapsed.clone()]);
        unit.family.persist_collapsed_timer = ctx.set_timer(&callback, &[], &Value::Number(WRITE_DELAY_MS), false)?;
        Ok(())
    }

    /// `persistState(foldersMap, collapsedFolderIds)`: both local copies, then the disk copy (`typeof window`).
    fn persist_state(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, folders_map: &Value, collapsed: &Value) -> Js<()> {
        Self::persist_folders(unit, ctx, folders_map)?;
        if !plant::on("sfs-collapsed-unpersisted") {
            Self::persist_collapsed(unit, ctx, collapsed)?;
        }
        if plant::on("sfs-window-unread") {
            return Ok(());
        }
        if ctx.global_defined("window")? {
            return Err(ctx.refuse("schedulePersistToDisk with a window, which no recorded case has".into()));
        }
        Ok(())
    }

    /// A timer's callback: `safeStorage.setItem(key, JSON.stringify(value))`, then the pending value cleared; a throw
    /// is swallowed (the pending value stays).
    fn write(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, key: &str, value: &Value, folders: bool) -> Js<()> {
        let storage = unit.family.storage.clone();
        let written = (|| -> Js {
            let set_item = ctx.member(&storage, "setItem", "safeStorage.setItem")?;
            let text = json_stringify(value)?.map_or(Value::Undefined, Value::String);
            ctx.call(&set_item, &[Value::str(key), text], "safeStorage.setItem")
        })();
        match written {
            Err(thrown) if ctx.halted() => Err(thrown),
            Err(_) => Ok(()),
            Ok(_) => {
                if folders {
                    if !plant::on("sfs-pending-folders-kept") {
                        unit.family.pending_folders_map = Value::Null;
                    }
                } else {
                    unit.family.pending_collapsed_ids = Value::Null;
                }
                Ok(())
            }
        }
    }

    /// `set(nextCollapsed ? { foldersMap, collapsedFolderIds } : { foldersMap })`, then `persistState(nextMap,
    /// nextCollapsed ?? get().collapsedFolderIds)`.
    fn commit(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, next_map: Value, next_collapsed: Option<Value>) -> Js<()> {
        let partial = match &next_collapsed {
            Some(collapsed) => record(&[("foldersMap", next_map.clone()), ("collapsedFolderIds", collapsed.clone())]),
            None => record(&[("foldersMap", next_map.clone())]),
        };
        unit.core.set(ctx, partial, &Value::Undefined)?;
        let collapsed = match next_collapsed {
            Some(collapsed) => collapsed,
            None => Self::collapsed(unit)?,
        };
        Self::persist_state(unit, ctx, &next_map, &collapsed)
    }

    /// `getFoldersForScope(scopeKey)`: a fresh `[]` for an empty key or a scope with none.
    fn get_folders_for_scope(unit: &mut Unit<Self>, scope_key: &Value) -> Js {
        if !truthy(scope_key) {
            return Ok(array(Vec::new()));
        }
        let folders = index(&Self::folders_map(unit)?, scope_key, "get().foldersMap")?;
        Ok(if folders.is_nullish() { array(Vec::new()) } else { folders })
    }

    /// `createFolder(scopeKey, name, parentId)`.
    fn create_folder(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js {
        let scope_key = super::arg(args, 0);
        let name = string_method(&super::arg(args, 1), "trim", "name.trim")?;
        let trimmed = crate::js::string::trim(&name);
        let trimmed = if trimmed.is_empty() { s("New folder") } else { trimmed.into() };
        let id = ctx.draw("crypto.randomUUID")?;
        let created_at = ctx.date_now()?;
        let parent_id = super::arg(args, 2);
        let folder = record(&[
            ("id", id),
            ("name", Value::String(trimmed)),
            ("sessionIds", array(Vec::new())),
            ("createdAt", created_at),
            (
                "parentId",
                if parent_id.is_nullish() && !plant::on("sfs-parent-undefined-kept") {
                    Value::Null
                } else {
                    parent_id
                },
            ),
        ]);
        let current = Self::folders_map(unit)?;
        let scope_folders = index(&current, &scope_key, "current")?;
        let mut items = if scope_folders.is_nullish() {
            Vec::new()
        } else {
            crate::js::iterate(&scope_folders, "scopeFolders")?
        };
        if plant::on("sfs-new-folder-first") {
            items.insert(0, folder.clone());
        } else {
            items.push(folder.clone());
        }
        let next_map = with_entry(&current, &scope_key, array(items))?;
        unit.core.set(ctx, record(&[("foldersMap", next_map.clone())]), &Value::Undefined)?;
        let collapsed = Self::collapsed(unit)?;
        Self::persist_state(unit, ctx, &next_map, &collapsed)?;
        Ok(folder)
    }

    /// `renameFolder(scopeKey, folderId, name)`.
    fn rename_folder(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let scope_key = super::arg(args, 0);
        let folder_id = super::arg(args, 1);
        let name = string_method(&super::arg(args, 2), "trim", "name.trim")?;
        let trimmed = Value::String(if plant::on("sfs-rename-untrimmed") {
            name.clone()
        } else {
            crate::js::string::trim(&name).into()
        });
        if !truthy(&trimmed) || !truthy(&scope_key) {
            return Ok(());
        }
        let current = Self::folders_map(unit)?;
        let scope_folders = index(&current, &scope_key, "current")?;
        if !truthy(&scope_folders) {
            return Ok(());
        }
        let mut next_folders = Vec::new();
        for folder in elements(ctx, &scope_folders, "scopeFolders.map")? {
            next_folders.push(if strict_equals(&get(&folder, "id", "folder.id")?, &folder_id) {
                folder_with(&folder, "name", trimmed.clone())
            } else {
                folder
            });
        }
        let next_map = with_entry(&current, &scope_key, array(next_folders))?;
        unit.core.set(ctx, record(&[("foldersMap", next_map.clone())]), &Value::Undefined)?;
        let collapsed = Self::collapsed(unit)?;
        Self::persist_state(unit, ctx, &next_map, &collapsed)
    }

    /// `deleteFolder(scopeKey, folderId)`: the folder and its sub-folders at every depth, and their collapsed marks.
    fn delete_folder(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let scope_key = super::arg(args, 0);
        let folder_id = super::arg(args, 1);
        if !truthy(&scope_key) {
            return Ok(());
        }
        let current = Self::folders_map(unit)?;
        let scope_folders = index(&current, &scope_key, "current")?;
        if !truthy(&scope_folders) {
            return Ok(());
        }
        let ids_to_delete = new_set();
        set_add(&ids_to_delete, folder_id, "idsToDelete")?;
        let mut changed = true;
        while changed {
            changed = false;
            for folder in crate::js::iterate(&scope_folders, "scopeFolders")? {
                let parent_id = get(&folder, "parentId", "f.parentId")?;
                if truthy(&parent_id)
                    && set_has(&ids_to_delete, &parent_id, "idsToDelete")?
                    && !set_has(&ids_to_delete, &get(&folder, "id", "f.id")?, "idsToDelete")?
                {
                    set_add(&ids_to_delete, get(&folder, "id", "f.id")?, "idsToDelete")?;
                    changed = !plant::on("sfs-delete-one-sweep");
                }
            }
        }
        let mut next_folders = Vec::new();
        for folder in elements(ctx, &scope_folders, "scopeFolders.filter")? {
            if !set_has(&ids_to_delete, &get(&folder, "id", "folder.id")?, "idsToDelete")? {
                next_folders.push(folder);
            }
        }
        let next_map = with_entry(&current, &scope_key, array(next_folders))?;
        unit.core.set(ctx, record(&[("foldersMap", next_map.clone())]), &Value::Undefined)?;
        let collapsed = Self::collapsed(unit)?;
        Self::persist_state(unit, ctx, &next_map, &collapsed)?;

        let collapsed = Self::collapsed(unit)?;
        let ids = set_values(&ids_to_delete, "idsToDelete")?;
        let mut has_stale = false;
        for id in &ids {
            if set_has(&collapsed, id, "collapsed")? {
                has_stale = true;
                break;
            }
        }
        if has_stale && !plant::on("sfs-delete-keeps-collapsed") {
            let next_collapsed = copy_set(&collapsed, "collapsed")?;
            for id in &ids {
                set_delete(&next_collapsed, id, "nextCollapsed")?;
            }
            unit.core
                .set(ctx, record(&[("collapsedFolderIds", next_collapsed.clone())]), &Value::Undefined)?;
            Self::persist_state(unit, ctx, &next_map, &next_collapsed)?;
        }
        Ok(())
    }

    /// The `map` the two adds share: each folder without the ids, the target with them appended (`added`).
    fn moved(ctx: &mut Ctx<'_>, scope_folders: &Value, folder_id: &Value, kept: &mut dyn FnMut(&Value) -> Js<bool>, added: &[Value]) -> Js<Vec<Value>> {
        let mut next_folders = Vec::new();
        for folder in elements(ctx, scope_folders, "scopeFolders.map")? {
            let session_ids = get(&folder, "sessionIds", "folder.sessionIds")?;
            let mut without = Vec::new();
            for id in elements(ctx, &session_ids, "folder.sessionIds.filter")? {
                if kept(&id)? {
                    without.push(id);
                }
            }
            if strict_equals(&get(&folder, "id", "folder.id")?, folder_id) {
                let mut ids = without;
                ids.extend(added.iter().cloned());
                next_folders.push(folder_with(&folder, "sessionIds", array(ids)));
                continue;
            }
            let before = length(&get(&folder, "sessionIds", "folder.sessionIds")?, "folder.sessionIds.length")?;
            if !strict_equals(&Value::Number(without.len() as f64), &before) && !plant::on("sfs-move-keeps-source") {
                next_folders.push(folder_with(&folder, "sessionIds", array(without)));
            } else {
                next_folders.push(folder);
            }
        }
        Ok(next_folders)
    }

    /// `addSessionToFolder(scopeKey, folderId, sessionId)`.
    fn add_session_to_folder(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let scope_key = super::arg(args, 0);
        let folder_id = super::arg(args, 1);
        let session_id = super::arg(args, 2);
        if !truthy(&scope_key) || !truthy(&folder_id) || !truthy(&session_id) {
            return Ok(());
        }
        let current = Self::folders_map(unit)?;
        let scope_folders = index(&current, &scope_key, "current")?;
        if !truthy(&scope_folders) {
            return Ok(());
        }
        let next_folders = Self::moved(
            ctx,
            &scope_folders,
            &folder_id,
            &mut |id| Ok(!strict_equals(id, &session_id)),
            std::slice::from_ref(&session_id),
        )?;
        let next_folders = array(next_folders);
        let next_map = with_entry(&current, &scope_key, next_folders.clone())?;
        let next_collapsed = sync_collapsed(ctx, &scope_folders, &next_folders, &Self::collapsed(unit)?)?;
        Self::commit(unit, ctx, next_map, next_collapsed)
    }

    /// `new Set(sessionIds.filter((id) => typeof id === 'string' && id.length > 0))`.
    fn id_set(ctx: &mut Ctx<'_>, session_ids: &Value) -> Js<Value> {
        let set = new_set();
        for id in elements(ctx, session_ids, "sessionIds.filter")? {
            if matches!(&id, Value::String(text) if !text.is_empty() || plant::on("sfs-empty-ids-kept")) {
                set_add(&set, id, "idSet")?;
            }
        }
        Ok(set)
    }

    /// `addSessionsToFolder(scopeKey, folderId, sessionIds)`.
    fn add_sessions_to_folder(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let scope_key = super::arg(args, 0);
        let folder_id = super::arg(args, 1);
        let session_ids = super::arg(args, 2);
        if !truthy(&scope_key) || !truthy(&folder_id) || strict_equals(&length(&session_ids, "sessionIds.length")?, &Value::Number(0.0)) {
            return Ok(());
        }
        let current = Self::folders_map(unit)?;
        let scope_folders = index(&current, &scope_key, "current")?;
        if !truthy(&scope_folders) {
            return Ok(());
        }
        let id_set = Self::id_set(ctx, &session_ids)?;
        let added = set_values(&id_set, "idSet")?;
        if added.is_empty() {
            return Ok(());
        }
        let next_folders = Self::moved(ctx, &scope_folders, &folder_id, &mut |id| Ok(!set_has(&id_set, id, "idSet")?), &added)?;
        let next_folders = array(next_folders);
        let next_map = with_entry(&current, &scope_key, next_folders.clone())?;
        let next_collapsed = sync_collapsed(ctx, &scope_folders, &next_folders, &Self::collapsed(unit)?)?;
        Self::commit(unit, ctx, next_map, next_collapsed)
    }

    /// The `map` the removals and the cleanup share: each folder with the kept ids, a copy only when one went.
    fn filtered(ctx: &mut Ctx<'_>, scope_folders: &Value, kept: &mut dyn FnMut(&Value) -> Js<bool>) -> Js<(Vec<Value>, bool)> {
        let mut changed = false;
        let mut next_folders = Vec::new();
        for folder in elements(ctx, scope_folders, "scopeFolders.map")? {
            let session_ids = get(&folder, "sessionIds", "folder.sessionIds")?;
            let mut filtered = Vec::new();
            for id in elements(ctx, &session_ids, "folder.sessionIds.filter")? {
                if kept(&id)? {
                    filtered.push(id);
                }
            }
            let before = length(&get(&folder, "sessionIds", "folder.sessionIds")?, "folder.sessionIds.length")?;
            if !strict_equals(&Value::Number(filtered.len() as f64), &before) {
                changed = true;
                next_folders.push(folder_with(&folder, "sessionIds", array(filtered)));
            } else {
                next_folders.push(folder);
            }
        }
        Ok((next_folders, changed))
    }

    /// `removeSessionsFromFolders(scopeKey, sessionIds)`.
    fn remove_sessions_from_folders(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let scope_key = super::arg(args, 0);
        let session_ids = super::arg(args, 1);
        if !truthy(&scope_key) || strict_equals(&length(&session_ids, "sessionIds.length")?, &Value::Number(0.0)) {
            return Ok(());
        }
        let current = Self::folders_map(unit)?;
        let scope_folders = index(&current, &scope_key, "current")?;
        if !truthy(&scope_folders) {
            return Ok(());
        }
        let id_set = Self::id_set(ctx, &session_ids)?;
        if set_values(&id_set, "idSet")?.is_empty() {
            return Ok(());
        }
        let (next_folders, changed) = Self::filtered(ctx, &scope_folders, &mut |id| Ok(!set_has(&id_set, id, "idSet")?))?;
        if !changed && !plant::on("sfs-unchanged-removal-writes") {
            return Ok(());
        }
        let next_folders = array(next_folders);
        let next_map = with_entry(&current, &scope_key, next_folders.clone())?;
        let next_collapsed = sync_collapsed(ctx, &scope_folders, &next_folders, &Self::collapsed(unit)?)?;
        Self::commit(unit, ctx, next_map, next_collapsed)
    }

    /// `removeSessionFromFolder(scopeKey, sessionId)`.
    fn remove_session_from_folder(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let scope_key = super::arg(args, 0);
        let session_id = super::arg(args, 1);
        if !truthy(&scope_key) || !truthy(&session_id) {
            return Ok(());
        }
        let current = Self::folders_map(unit)?;
        let scope_folders = index(&current, &scope_key, "current")?;
        if !truthy(&scope_folders) {
            return Ok(());
        }
        let (next_folders, changed) = Self::filtered(ctx, &scope_folders, &mut |id| Ok(!strict_equals(id, &session_id)))?;
        if !changed {
            return Ok(());
        }
        let next_folders = array(next_folders);
        let next_map = with_entry(&current, &scope_key, next_folders.clone())?;
        let next_collapsed = sync_collapsed(ctx, &scope_folders, &next_folders, &Self::collapsed(unit)?)?;
        Self::commit(unit, ctx, next_map, next_collapsed)
    }

    /// `toggleFolderCollapse(folderId)`: any id, a folder's or not.
    fn toggle_folder_collapse(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, folder_id: &Value) -> Js<()> {
        let collapsed = Self::collapsed(unit)?;
        let next = copy_set(&collapsed, "collapsed")?;
        if set_has(&next, folder_id, "next")? {
            set_delete(&next, folder_id, "next")?;
        } else if !plant::on("sfs-toggle-never-adds") {
            set_add(&next, folder_id.clone(), "next")?;
        }
        unit.core.set(ctx, record(&[("collapsedFolderIds", next.clone())]), &Value::Undefined)?;
        let folders_map = Self::folders_map(unit)?;
        Self::persist_state(unit, ctx, &folders_map, &next)
    }

    /// `cleanupSessions(scopeKey, existingSessionIds)`.
    fn cleanup_sessions(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let scope_key = super::arg(args, 0);
        let existing = super::arg(args, 1);
        if !truthy(&scope_key) {
            return Ok(());
        }
        let current = Self::folders_map(unit)?;
        let scope_folders = index(&current, &scope_key, "current")?;
        if !truthy(&scope_folders) || strict_equals(&length(&scope_folders, "scopeFolders.length")?, &Value::Number(0.0)) {
            return Ok(());
        }
        let (filtered_folders, mut changed) = Self::filtered(ctx, &scope_folders, &mut |id| set_has(&existing, id, "existingSessionIds"))?;
        // `pruneEmptyArchivedFolders(scopeKey, filteredFolders)`.
        let scope_text = string_method(&scope_key, "startsWith", "scopeKey.startsWith")?;
        let archived = scope_text.starts_with(&s(ARCHIVED_SCOPE_PREFIX)) && !plant::on("sfs-archived-not-pruned");
        let next_folders = if archived {
            let mut kept = Vec::new();
            for folder in &filtered_folders {
                let count = length(&get(folder, "sessionIds", "folder.sessionIds")?, "folder.sessionIds.length")?;
                if crate::js::less_than(&Value::Number(0.0), &count)? {
                    kept.push(folder.clone());
                }
            }
            kept
        } else {
            filtered_folders.clone()
        };
        if next_folders.len() != filtered_folders.len() {
            changed = true;
        }
        if !changed {
            return Ok(());
        }
        let next_folders = array(next_folders);
        let next_map = with_entry(&current, &scope_key, next_folders.clone())?;
        let next_collapsed = sync_collapsed(ctx, &scope_folders, &next_folders, &Self::collapsed(unit)?)?;
        Self::commit(unit, ctx, next_map, next_collapsed)
    }

    /// `getSessionFolderId(scopeKey, sessionId)`: the first folder that lists the session.
    fn get_session_folder_id(unit: &mut Unit<Self>, args: &[Value]) -> Js {
        let scope_key = super::arg(args, 0);
        let session_id = super::arg(args, 1);
        if !truthy(&scope_key) || !truthy(&session_id) {
            return Ok(Value::Null);
        }
        let scope_folders = index(&Self::folders_map(unit)?, &scope_key, "get().foldersMap")?;
        if !truthy(&scope_folders) {
            return Ok(Value::Null);
        }
        let mut found = Value::Null;
        for folder in crate::js::iterate(&scope_folders, "scopeFolders")? {
            let session_ids = get(&folder, "sessionIds", "folder.sessionIds")?;
            // `folder.sessionIds.includes(sessionId)` on an array (SameValueZero, holes as `undefined`).
            let Value::Object(ids) = &session_ids else {
                return Err(error("TypeError", "client-engine: folder.sessionIds.includes on no array is not reproduced"));
            };
            if !ids.is_array() {
                return Err(error("TypeError", "client-engine: folder.sessionIds.includes on no array is not reproduced"));
            }
            if crate::js::iterate(&session_ids, "folder.sessionIds")?
                .iter()
                .any(|id| same_value_zero(id, &session_id))
            {
                found = get(&folder, "id", "folder.id")?;
                if !plant::on("sfs-last-folder-wins") {
                    return Ok(found);
                }
            }
        }
        Ok(found)
    }
}

impl StoreFamily for SessionFoldersStore {
    const STORE: &'static str = "useSessionFoldersStore";
    const EXPORTS: &'static [&'static str] = &[];
    const BINDINGS: &'static [&'static str] = &["persistFoldersTimer", "persistCollapsedTimer", "pendingFoldersMap", "pendingCollapsedIds"];
    const LET_BINDINGS: &'static [&'static str] = &["persistFoldersTimer", "persistCollapsedTimer", "pendingFoldersMap", "pendingCollapsedIds"];
    const LOADS_THROUGH_PORTS: bool = true;

    /// The state as the creator makes it with nothing stored (`readPersistedFolders()` `{}`, `readPersistedCollapsed()`
    /// an empty Set); `loaded` makes the reads.
    fn load(core: &mut Core) -> Self {
        let mut members = vec![("foldersMap", record(&[])), ("collapsedFolderIds", new_set())];
        for name in ACTIONS {
            members.push((name, core.action(name, name)));
        }
        core.init(record(&members));
        SessionFoldersStore {
            storage: Value::Undefined,
            persist_folders_timer: Value::Undefined,
            persist_collapsed_timer: Value::Undefined,
            pending_folders_map: Value::Null,
            pending_collapsed_ids: Value::Null,
        }
    }

    /// `const safeStorage = getSafeStorage()`, then the creator's two reads (`safeStorage.getItem(key)` in a `try`).
    fn loaded(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        let storage = match ctx.port("getSafeStorage", &[]) {
            Ok(storage) => storage,
            Err(thrown) if ctx.halted() => return Err(thrown),
            Err(_) => return Err(ctx.refuse("getSafeStorage() threw while the session folders store loaded: the module fails to load".into())),
        };
        unit.family.storage = storage.clone();
        for key in [FOLDERS_STORAGE_KEY, COLLAPSED_STORAGE_KEY] {
            let read = (|| -> Js {
                let get_item = ctx.member(&storage, "getItem", "safeStorage.getItem")?;
                ctx.call(&get_item, &[Value::str(key)], "safeStorage.getItem")
            })();
            match read {
                Err(thrown) if ctx.halted() => return Err(thrown),
                // The read's `catch`: the empty value, as made.
                Err(_) => {}
                Ok(raw) if !truthy(&raw) => {}
                Ok(_) => {
                    return Err(ctx.refuse(format!(
                        "a stored copy at {key} while the session folders store loads, which no recording holds"
                    )));
                }
            }
        }
        Ok(())
    }

    fn bindings(&self) -> Vec<Value> {
        vec![
            self.persist_folders_timer.clone(),
            self.persist_collapsed_timer.clone(),
            self.pending_folders_map.clone(),
            self.pending_collapsed_ids.clone(),
        ]
    }

    fn assign(&mut self, name: &str, value: Value) {
        match name {
            "persistFoldersTimer" => self.persist_folders_timer = value,
            "persistCollapsedTimer" => self.persist_collapsed_timer = value,
            "pendingFoldersMap" => self.pending_folders_map = value,
            "pendingCollapsedIds" => self.pending_collapsed_ids = value,
            _ => {}
        }
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let undefined = |result: Js<()>| result.map(|()| Value::Undefined);
        match callable {
            Callable::Action("getFoldersForScope") => Self::get_folders_for_scope(unit, &super::arg(args, 0)),
            Callable::Action("createFolder") => Self::create_folder(unit, ctx, args),
            Callable::Action("renameFolder") => undefined(Self::rename_folder(unit, ctx, args)),
            Callable::Action("deleteFolder") => undefined(Self::delete_folder(unit, ctx, args)),
            Callable::Action("addSessionToFolder") => undefined(Self::add_session_to_folder(unit, ctx, args)),
            Callable::Action("addSessionsToFolder") => undefined(Self::add_sessions_to_folder(unit, ctx, args)),
            Callable::Action("removeSessionsFromFolders") => undefined(Self::remove_sessions_from_folders(unit, ctx, args)),
            Callable::Action("removeSessionFromFolder") => undefined(Self::remove_session_from_folder(unit, ctx, args)),
            Callable::Action("toggleFolderCollapse") => undefined(Self::toggle_folder_collapse(unit, ctx, &super::arg(args, 0))),
            Callable::Action("cleanupSessions") => undefined(Self::cleanup_sessions(unit, ctx, args)),
            Callable::Action("getSessionFolderId") => Self::get_session_folder_id(unit, args),
            Callable::Handed("persistFolders", captures) => {
                let value = captures[0].clone();
                undefined(Self::write(unit, ctx, FOLDERS_STORAGE_KEY, &value, true))
            }
            Callable::Handed("persistCollapsed", captures) => {
                // `JSON.stringify(Array.from(collapsedFolderIds))`.
                let values = set_values(&captures[0], "collapsedFolderIds")?;
                undefined(Self::write(unit, ctx, COLLAPSED_STORAGE_KEY, &array(values), false))
            }
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<SessionFoldersStore>::load())
}
