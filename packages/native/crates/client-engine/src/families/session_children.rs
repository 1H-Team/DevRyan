//! `packages/ui/src/sync/session-children.ts` (family `session-children`, package C12): the child-session fetch key
//! and status, and the merge of fetched child sessions. The merge's sort compares session ids with `localeCompare` in
//! the root collation (`js::collation`), printable ASCII only: any other id halts the case (inconclusive, never a
//! guessed order). session-recency and display-session inlined (`session_record.rs`). The fetch cache
//! (`ensureSessionChildrenFetch`, `clearSessionChildrenForDirectory`) is inlined by the port map: its tests hand the
//! module's promises back inside the cache, which no replayer rebuilds, so it is not ported here.

use crate::ctx::Ctx;
use crate::js::collation::locale_compare;
use crate::js::{Js, Obj, Str, Value, error, get, get_opt, iterate, s, sort_by, strict_equals, string, to_string, truthy};
use crate::plant;

use super::arg;
use super::session_record::merge_session_lifecycle;
use super::store::{map_entries, map_get, map_set, record};

pub const EXPORTS: &[&str] = &["getSessionChildrenFetchKey", "getEffectiveSessionChildrenFetchStatus", "mergeChildSessions"];

pub fn call(ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let arg = |index| arg(args, index);
    Some(match export {
        "getSessionChildrenFetchKey" => fetch_key(&arg(0), &arg(1)).map(Value::String),
        "getEffectiveSessionChildrenFetchStatus" => effective_status(&arg(0)),
        "mergeChildSessions" => merge_child_sessions(ctx, &arg(0), &arg(1), &arg(2)),
        _ => return None,
    })
}

/// `` `${directory}::${parentSessionId}` ``.
fn fetch_key(directory: &Value, parent: &Value) -> Js<Str> {
    let separator = if plant::on("session-children-key-separator") { ":" } else { "::" };
    Ok(string::concat(&[&to_string(directory)?, &s(separator), &to_string(parent)?]))
}

/// `getEffectiveSessionChildrenFetchStatus({ enabled, parentID, directory, refreshKey, status })`.
fn effective_status(input: &Value) -> Js {
    let field = |key: &str| get(input, key, "{ enabled, parentID, directory, refreshKey, status }");
    let (enabled, parent_id, directory, refresh_key, status) = (
        field("enabled")?,
        field("parentID")?,
        field("directory")?,
        field("refreshKey")?,
        field("status")?,
    );
    let flags = |loading: bool, fetched: bool| record(&[("isLoading", Value::Bool(loading)), ("hasFetched", Value::Bool(fetched))]);
    if !truthy(&enabled) || !truthy(&parent_id) || !truthy(&directory) {
        return Ok(flags(false, false));
    }
    let stale = !strict_equals(&get(&status, "parentID", "status.parentID")?, &parent_id)
        || !strict_equals(&get(&status, "directory", "status.directory")?, &directory)
        || (!strict_equals(&get(&status, "refreshKey", "status.refreshKey")?, &refresh_key) && !plant::on("session-children-refresh-key-unchecked"));
    if stale {
        return Ok(flags(!plant::on("session-children-stale-status-idle"), false));
    }
    Ok(record(&[
        ("isLoading", get(&status, "isLoading", "status.isLoading")?),
        ("hasFetched", get(&status, "hasFetched", "status.hasFetched")?),
    ]))
}

/// `getSessionDirectory(session)`: `directory ?? project?.worktree ?? null`.
fn session_directory(session: &Value) -> Value {
    let directory = get_opt(session, "directory");
    if !directory.is_nullish() {
        return directory;
    }
    let worktree = get_opt(&get_opt(session, "project"), "worktree");
    if worktree.is_nullish() || plant::on("session-children-project-worktree-ignored") {
        Value::Null
    } else {
        worktree
    }
}

/// `withInheritedChildDirectory(child, sessionsById, options)`.
fn with_inherited_directory(child: &Value, by_id: &Value, options: &Value) -> Js {
    if truthy(&session_directory(child)) {
        return Ok(child.clone());
    }
    let parent_id = get(child, "parentID", "child.parentID")?;
    let option_directory = || {
        let directory = get_opt(options, "directory");
        if directory.is_nullish() { Value::Null } else { directory }
    };
    let inherited = if truthy(&parent_id) && !plant::on("session-children-parent-directory-ignored") {
        let from_parent = session_directory(&map_get(by_id, &parent_id, "sessionsById")?);
        if from_parent.is_nullish() { option_directory() } else { from_parent }
    } else {
        option_directory()
    };
    if !truthy(&inherited) {
        return Ok(child.clone());
    }
    let copy = crate::js::spread(child);
    crate::js::set(&copy, s("directory"), inherited);
    Ok(Value::Object(copy))
}

/// `mergeChildSessions(sessions, childSessions, options)`: `sessions` itself when nothing changes.
fn merge_child_sessions(ctx: &mut Ctx<'_>, sessions: &Value, children: &Value, options: &Value) -> Js {
    let mut valid = Vec::new();
    for child in super::message_order::present_items(children, "childSessions.filter")? {
        if matches!(get_opt(&child, "id"), Value::String(id) if !id.is_empty())
            || (plant::on("session-children-empty-id-kept") && !get_opt(&child, "id").is_nullish())
        {
            valid.push(child);
        }
    }
    if valid.is_empty() {
        return Ok(sessions.clone());
    }
    let by_id = super::store::new_map();
    for session in iterate(sessions, "sessions")? {
        let id = get_opt(&session, "id");
        if !truthy(&id) {
            continue;
        }
        map_set(&by_id, id, session, "byId")?;
    }
    let mut changed = false;
    for child in valid {
        let id = get(&child, "id", "child.id")?;
        let normalized = merge_session_lifecycle(&map_get(&by_id, &id, "byId")?, &with_inherited_directory(&child, &by_id, options)?)?;
        let normalized_id = get(&normalized, "id", "normalizedChild.id")?;
        if !strict_equals(&map_get(&by_id, &normalized_id, "byId")?, &normalized) {
            changed = true;
        }
        map_set(&by_id, normalized_id, normalized, "byId")?;
    }
    if !changed && !plant::on("session-children-unchanged-copied") {
        return Ok(sessions.clone());
    }
    let mut merged: Vec<Value> = map_entries(&by_id, "byId")?.into_iter().map(|(_, session)| session).collect();
    let mut unplaced = false;
    let sorted = sort_by(&mut merged, &mut |a: &Value, b: &Value| {
        let Value::String(left) = get(a, "id", "a.id")? else {
            return Err(error(
                "TypeError",
                "client-engine: a.id.localeCompare of an id that is no string is not reproduced",
            ));
        };
        let right = to_string(&get(b, "id", "b.id")?)?;
        if plant::on("session-children-code-unit-order") {
            return Ok(match left.cmp(&right) {
                std::cmp::Ordering::Less => -1.0,
                std::cmp::Ordering::Equal => 0.0,
                std::cmp::Ordering::Greater => 1.0,
            });
        }
        match locale_compare(&left, &right) {
            Some(order) => Ok(order),
            None => {
                unplaced = true;
                Err(Value::Undefined)
            }
        }
    });
    if unplaced {
        return Err(ctx.refuse("localeCompare of session ids beyond printable ASCII, which the root collation table does not place".into()));
    }
    sorted?;
    Ok(Value::Object(Obj::array(merged)))
}
