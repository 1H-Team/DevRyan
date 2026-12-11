//! `packages/ui/src/sync/display-session.ts` (family `display-session`, package C12): the decode boundary for session
//! records and their lifecycle facts. The reducer inlines this module (`session_record.rs`); that code is reused
//! here, and the exports that take a lifecycle object from the caller read its members as they are (no validation,
//! as the TypeScript does).

use crate::js::{Js, Obj, Value, get, iterate, s, spread, strict_equals};
use crate::plant;

use super::session_record::{
    Lifecycle, decode_display_session, decode_session_event_info, has_invalid_lifecycle_field, is_fork, is_lifecycle_timestamp, is_outcome,
    read_session_lifecycle,
};

pub const EXPORTS: &[&str] = &[
    "isSessionLifecycleTimestamp",
    "isSessionOutcome",
    "isSessionFork",
    "readSessionLifecycle",
    "sameSessionLifecycle",
    "withSessionLifecycle",
    "decodeDisplaySession",
    "decodeSessionEventInfo",
    "decodeDisplaySessionList",
];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let arg = |index| super::arg(args, index);
    Some(match export {
        "isSessionLifecycleTimestamp" => Ok(Value::Bool(
            is_lifecycle_timestamp(&arg(0)) || (plant::on("display-session-negative-timestamp") && matches!(arg(0), Value::Number(n) if n.is_finite())),
        )),
        "isSessionOutcome" => Ok(Value::Bool(
            is_outcome(&arg(0)) && !(plant::on("display-session-interrupted-invalid") && arg(0).is_str("interrupted")),
        )),
        "isSessionFork" => is_fork(&arg(0)).map(|fork| Value::Bool(fork != plant::on("display-session-fork-inverted"))),
        "readSessionLifecycle" => read_session_lifecycle(&arg(0)).map(|lifecycle| lifecycle_value(&lifecycle)),
        "sameSessionLifecycle" => same_lifecycle_values(&arg(0), &arg(1)).map(Value::Bool),
        "withSessionLifecycle" => with_lifecycle_value(&arg(0), &arg(1)),
        "decodeDisplaySession" => {
            if plant::on("display-session-decode-unchecked") {
                Ok(arg(0))
            } else {
                decode_display_session(&arg(0))
            }
        }
        "decodeSessionEventInfo" => {
            if plant::on("display-session-event-info-unwrapped") {
                decode_display_session(&arg(0))
            } else {
                decode_session_event_info(&arg(0))
            }
        }
        "decodeDisplaySessionList" => decode_display_session_list(&arg(0)),
        _ => return None,
    })
}

/// A lifecycle as `readSessionLifecycle` builds it: `busy`, `idle`, `viewed`, `outcome`, `fork`, each only when valid.
pub(crate) fn lifecycle_value(lifecycle: &Lifecycle) -> Value {
    let mut members = Vec::new();
    for (key, value) in [("busy", lifecycle.busy), ("idle", lifecycle.idle), ("viewed", lifecycle.viewed)] {
        if let Some(value) = value {
            members.push((s(key), Value::Number(value)));
        }
    }
    if let Some(outcome) = &lifecycle.outcome {
        members.push((s("outcome"), outcome.clone()));
    }
    if let Some(fork) = &lifecycle.fork
        && !plant::on("display-session-fork-unread")
    {
        members.push((s("fork"), fork.clone()));
    }
    Value::Object(Obj::object_from(members))
}

/// `sameFork(left, right)` over the caller's values.
fn same_fork_values(left: &Value, right: &Value) -> Js<bool> {
    if strict_equals(left, right) {
        return Ok(true);
    }
    if matches!(left, Value::Undefined) || matches!(right, Value::Undefined) {
        return Ok(false);
    }
    if !strict_equals(&get(left, "sessionID", "left.sessionID")?, &get(right, "sessionID", "right.sessionID")?) {
        return Ok(false);
    }
    let (left_boundary, right_boundary) = (get(left, "boundary", "left.boundary")?, get(right, "boundary", "right.boundary")?);
    if !strict_equals(
        &get(&left_boundary, "type", "left.boundary.type")?,
        &get(&right_boundary, "type", "right.boundary.type")?,
    ) {
        return Ok(false);
    }
    Ok(strict_equals(
        &get(&left_boundary, "messageID", "left.boundary.messageID")?,
        &get(&right_boundary, "messageID", "right.boundary.messageID")?,
    ) || plant::on("display-session-fork-message-unchecked"))
}

/// `sameSessionLifecycle(left, right)` over the caller's objects.
pub(crate) fn same_lifecycle_values(left: &Value, right: &Value) -> Js<bool> {
    let keys: &[&str] = if plant::on("display-session-viewed-ignored") {
        &["busy", "idle", "outcome"]
    } else {
        &["busy", "idle", "viewed", "outcome"]
    };
    for key in keys {
        if !strict_equals(&get(left, key, "left")?, &get(right, key, "right")?) {
            return Ok(false);
        }
    }
    same_fork_values(&get(left, "fork", "left.fork")?, &get(right, "fork", "right.fork")?)
}

/// `withSessionLifecycle(session, lifecycle)` with the caller's lifecycle object: `session` itself when nothing changes.
fn with_lifecycle_value(session: &Value, lifecycle: &Value) -> Js {
    if !has_invalid_lifecycle_field(session)? && same_lifecycle_values(&lifecycle_value(&read_session_lifecycle(session)?), lifecycle)? {
        return Ok(session.clone());
    }
    let time = spread(&get(session, "time", "session.time")?);
    for key in ["busy", "idle", "viewed"] {
        let value = get(lifecycle, key, "lifecycle")?;
        if matches!(value, Value::Undefined) {
            time.borrow_mut().props.remove(&s(key));
        } else {
            crate::js::set(&time, s(key), value);
        }
    }
    let next = spread(session);
    crate::js::set(&next, s("time"), Value::Object(time));
    for key in ["outcome", "fork"] {
        let value = get(lifecycle, key, "lifecycle")?;
        if matches!(value, Value::Undefined) && !plant::on("display-session-absent-kept") {
            next.borrow_mut().props.remove(&s(key));
        } else if !matches!(value, Value::Undefined) {
            crate::js::set(&next, s(key), value);
        }
    }
    Ok(Value::Object(next))
}

/// `decodeDisplaySessionList(values)`.
fn decode_display_session_list(values: &Value) -> Js {
    let is_array = matches!(values, Value::Object(object) if object.is_array());
    if !is_array {
        return Ok(Value::Object(Obj::array(Vec::new())));
    }
    let mut sessions = Vec::new();
    for value in iterate(values, "values")? {
        let session = if plant::on("display-session-list-undecoded") {
            value
        } else {
            decode_display_session(&value)?
        };
        if crate::js::truthy(&session) {
            sessions.push(session);
        }
    }
    Ok(Value::Object(Obj::array(sessions)))
}
