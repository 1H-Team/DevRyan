//! `packages/ui/src/sync/session-recency.ts` (family `session-recency`, package C12): session recency, the monotonic
//! lifecycle merges and structural record equality. The reducer inlines this module (`session_record.rs`); that code
//! is reused here. display-session inlined.

use crate::js::{Js, Kind, Obj, Value, get, get_opt, strict_equals, truthy};
use crate::plant;

use super::message_order::map_by_id;
use super::session_record::{
    Lifecycle, are_session_records_equal, merge_session_lifecycle, read_session_lifecycle, resolve_session_lifecycle, retain_session_lifecycle,
    same_session_lifecycle, session_recency,
};
use super::turn_state::{index, length};

pub const EXPORTS: &[&str] = &[
    "getSessionRecency",
    "compareSessionRecency",
    "isStrictlyOlderSession",
    "resolveSessionLifecycle",
    "mergeSessionLifecycle",
    "retainSessionLifecycle",
    "hasNewerSessionLifecycle",
    "mergeSessionListLifecycle",
    "areSessionRecordsEqual",
];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let arg = |index| super::arg(args, index);
    Some(match export {
        "getSessionRecency" => recency(&arg(0)).map(|time| time.map_or(Value::Null, Value::Number)),
        "compareSessionRecency" => compare(&arg(0), &arg(1)).map(Value::Number),
        "isStrictlyOlderSession" => compare(&arg(0), &arg(1)).map(|order| Value::Bool(order < 0.0)),
        "resolveSessionLifecycle" => resolve_session_lifecycle(&arg(0), &arg(1)).map(|lifecycle| resolved_value(&lifecycle)),
        "mergeSessionLifecycle" => {
            if plant::on("session-recency-merge-keeps-current") && truthy(&arg(0)) {
                Ok(arg(0))
            } else {
                merge_session_lifecycle(&arg(0), &arg(1))
            }
        }
        "retainSessionLifecycle" => {
            if plant::on("session-recency-retain-unmerged") {
                Ok(arg(0))
            } else {
                retain_session_lifecycle(&arg(0), &arg(1))
            }
        }
        "hasNewerSessionLifecycle" => (|| {
            let current = read_session_lifecycle(&arg(0))?;
            let merged = resolve_session_lifecycle(&arg(0), &arg(1))?;
            Ok(Value::Bool(
                !same_session_lifecycle(&current, &merged)? != plant::on("session-recency-newer-inverted"),
            ))
        })(),
        "mergeSessionListLifecycle" => merge_session_list_lifecycle(&arg(0), &arg(1)),
        "areSessionRecordsEqual" => {
            are_session_records_equal(&arg(0), &arg(1)).map(|equal| Value::Bool(equal && !plant::on("session-recency-records-never-equal")))
        }
        _ => return None,
    })
}

/// `getSessionRecency(session)`.
fn recency(session: &Value) -> Js<Option<f64>> {
    if plant::on("session-recency-created-first") {
        let time = get(session, "time", "session.time")?;
        let created = get_opt(&time, "created");
        if let Value::Number(created) = created
            && created.is_finite()
        {
            return Ok(Some(created));
        }
    }
    session_recency(session)
}

/// `compareSessionRecency(incoming, current)`.
fn compare(incoming: &Value, current: &Value) -> Js<f64> {
    let (incoming_time, current_time) = (recency(incoming)?, recency(current)?);
    Ok(match (incoming_time, current_time) {
        (Some(a), Some(b)) if a != b => {
            if (a < b) != plant::on("session-recency-order-reversed") {
                -1.0
            } else {
                1.0
            }
        }
        _ => 0.0,
    })
}

/// A lifecycle as `resolveSessionLifecycle` builds it: `busy`, `idle`, `outcome`, `viewed`, `fork`.
fn resolved_value(lifecycle: &Lifecycle) -> Value {
    let mut members = Vec::new();
    if let Some(busy) = lifecycle.busy {
        members.push((crate::js::s("busy"), Value::Number(busy)));
    }
    if let Some(idle) = lifecycle.idle {
        members.push((crate::js::s("idle"), Value::Number(idle)));
    }
    if let Some(outcome) = &lifecycle.outcome {
        members.push((crate::js::s("outcome"), outcome.clone()));
    }
    if let Some(viewed) = lifecycle.viewed
        && !plant::on("session-recency-viewed-dropped")
    {
        members.push((crate::js::s("viewed"), Value::Number(viewed)));
    }
    if let Some(fork) = &lifecycle.fork {
        members.push((crate::js::s("fork"), fork.clone()));
    }
    Value::Object(Obj::object_from(members))
}

/// `mergeSessionListLifecycle(current, next)`: `next` itself when no record changes.
fn merge_session_list_lifecycle(current: &Value, next: &Value) -> Js {
    if strict_equals(&get(current, "length", "current.length")?, &Value::Number(0.0))
        || strict_equals(&get(next, "length", "next.length")?, &Value::Number(0.0))
    {
        return Ok(next.clone());
    }
    let by_id = map_by_id(current, "current.map", "session.id")?;
    let mut merged: Option<Obj> = None;
    let mut at = 0.0;
    while at < length(next, "next.length")? {
        let session = index(next, at, "next[index]")?;
        let stored = by_id.get(&get(&session, "id", "session.id")?).cloned().unwrap_or(Value::Undefined);
        if !truthy(&stored) || plant::on("session-recency-list-unmerged") {
            at += 1.0;
            continue;
        }
        let merged_session = merge_session_lifecycle(&stored, &session)?;
        if strict_equals(&merged_session, &session) {
            at += 1.0;
            continue;
        }
        let target = match &merged {
            Some(list) => list.clone(),
            None => {
                let copy = if plant::on("session-recency-list-in-place") {
                    next.as_object().cloned().unwrap_or_else(|| Obj::array(Vec::new()))
                } else {
                    slice(next)?
                };
                merged = Some(copy.clone());
                copy
            }
        };
        crate::js::set(&target, crate::js::s(&crate::js::number::to_string(at)), merged_session);
        at += 1.0;
    }
    Ok(merged.map_or_else(|| next.clone(), Value::Object))
}

/// `list.slice()` of an array (holes kept).
fn slice(list: &Value) -> Js<Obj> {
    let Some(object) = list.as_object().filter(|object| object.is_array()) else {
        return Err(crate::js::error(
            "TypeError",
            "client-engine: next.slice of a value that is no array is not reproduced",
        ));
    };
    let elements = match &object.borrow().kind {
        Kind::Array { elements, .. } => elements.slice(0, elements.len()),
        _ => unreachable!("checked the array"),
    };
    Ok(Obj::array_of(elements))
}
