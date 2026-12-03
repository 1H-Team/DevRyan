//! `packages/ui/src/sync/subtaskParentMaterialization.ts` (family `subtask-parent-materialization`, package C12): the
//! terminal child event whose parent session re-materializes, and that parent by the in-memory child link.

use crate::js::{Js, Value, get, get_opt, strict_equals, truthy};
use crate::plant;

use super::projection::find;

pub const EXPORTS: &[&str] = &["getTerminalSessionIdForParentMaterialization", "resolveParentSessionIdForTerminalChild"];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let arg = |index| super::arg(args, index);
    Some(match export {
        "getTerminalSessionIdForParentMaterialization" => terminal_session_id(&arg(0)),
        "resolveParentSessionIdForTerminalChild" => parent_of_terminal_child(&arg(0), &arg(1)),
        _ => return None,
    })
}

/// `value || null`.
fn or_null(value: Value) -> Value {
    if truthy(&value) { value } else { Value::Null }
}

/// `getTerminalSessionIdForParentMaterialization(event)`.
fn terminal_session_id(event: &Value) -> Js {
    let kind = get(event, "type", "event.type")?;
    if kind.is_str("session.idle") || (kind.is_str("session.error") && !plant::on("subtask-parent-materialization-error-ignored")) {
        let properties = get(event, "properties", "event.properties")?;
        return Ok(or_null(get_opt(&properties, "sessionID")));
    }
    if !kind.is_str("session.status") || plant::on("subtask-parent-materialization-status-ignored") {
        return Ok(Value::Null);
    }
    let properties = get(event, "properties", "event.properties")?;
    let status_type = get_opt(&get_opt(&properties, "status"), "type");
    if !status_type.is_str("idle") && !plant::on("subtask-parent-materialization-busy-terminal") {
        return Ok(Value::Null);
    }
    if plant::on("subtask-parent-materialization-status-id-dropped") {
        return Ok(Value::Null);
    }
    Ok(or_null(get(&properties, "sessionID", "properties.sessionID")?))
}

/// `resolveParentSessionIdForTerminalChild(state, childSessionID)`.
fn parent_of_terminal_child(state: &Value, child_session_id: &Value) -> Js {
    let sessions = get(state, "session", "state.session")?;
    let child = find(&sessions, "state.session.find", &mut |session| {
        Ok(strict_equals(&get(session, "id", "session.id")?, child_session_id) != plant::on("subtask-parent-materialization-match-inverted"))
    })?;
    if !truthy(&child) {
        return Ok(if plant::on("subtask-parent-materialization-missing-child-self") {
            child_session_id.clone()
        } else {
            Value::Null
        });
    }
    let parent = get(
        &child,
        if plant::on("subtask-parent-materialization-parent-key") {
            "parentId"
        } else {
            "parentID"
        },
        "childSession.parentID",
    )?;
    Ok(if parent.is_nullish() && !plant::on("subtask-parent-materialization-undefined-kept") {
        Value::Null
    } else {
        parent
    })
}
