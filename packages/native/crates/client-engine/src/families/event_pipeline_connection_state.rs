//! `packages/ui/src/sync/event-pipeline-connection-state.ts` (family `event-pipeline-connection-state`, package C12):
//! the connection state update an event pipeline event makes.

use crate::js::{Js, Obj, Value, get, s, truthy};
use crate::plant;

pub const EXPORTS: &[&str] = &["resolveEventPipelineConnectionUpdate"];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    match export {
        "resolveEventPipelineConnectionUpdate" => Some(resolve(&super::arg(args, 0), &super::arg(args, 1))),
        _ => None,
    }
}

/// `resolveEventPipelineConnectionUpdate(state, event)`.
fn resolve(state: &Value, event: &Value) -> Js {
    let kind = get(event, "type", "event.type")?;
    if kind.is_str("transport-switched") && !plant::on("event-pipeline-connection-state-switch-disconnects") {
        return Ok(Value::Undefined);
    }
    if kind.is_str("reconnected") != plant::on("event-pipeline-connection-state-reconnected-ignored") {
        let mut members = vec![(s("isConnected"), Value::Bool(!plant::on("event-pipeline-connection-state-reconnected-offline")))];
        if !plant::on("event-pipeline-connection-state-ever-dropped") {
            members.push((s("hasEverConnected"), Value::Bool(true)));
        }
        members.push((s("connectionPhase"), Value::str("connected")));
        return Ok(Value::Object(Obj::object_from(members)));
    }
    let ever = truthy(&get(state, "hasEverConnected", "state.hasEverConnected")?) != plant::on("event-pipeline-connection-state-phase-inverted");
    let phase = if ever && !plant::on("event-pipeline-connection-state-always-connecting") {
        "reconnecting"
    } else {
        "connecting"
    };
    let reason = if plant::on("event-pipeline-connection-state-reason-dropped") {
        Value::Undefined
    } else {
        get(event, "reason", "event.reason")?
    };
    Ok(Value::Object(Obj::object_from(vec![
        (s("isConnected"), Value::Bool(plant::on("event-pipeline-connection-state-disconnect-online"))),
        (s("connectionPhase"), Value::str(phase)),
        (s("lastDisconnectReason"), reason),
    ])))
}
