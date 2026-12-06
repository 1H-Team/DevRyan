//! `packages/ui/src/sync/long-running-tool-recovery.ts` (family `long-running-tool-recovery`, package C14): stopping a
//! long-running tool once an authoritative resync still shows the same call running. `stopLongRunningTool(record,
//! dependencies)` is one async function (one task, `promise::async_call`) over the four injected dependencies; each
//! `await` is one `promise::await_value`. Inlined: reconnect-recovery's long-running tool fingerprint and its
//! comparison.

use crate::ctx::Ctx;
use crate::js::{Js, Obj, Value, error, get, get_value_key_opt, truthy};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::reconnect_recovery::{long_running_tool, same_long_running};
use super::store::record;
use super::{Injected, arg};

pub const EXPORTS: &[&str] = &["stopLongRunningTool"];

const fn dep(key: &'static str) -> Injected {
    Injected {
        entry: "stopLongRunningTool",
        member: None,
        arg: 1,
        key: Some(key),
        name: key,
        only_function: false,
        collections: false,
    }
}

/// The four functions of `dependencies` are ports (the port map's injected items, each at its key of the second
/// argument).
pub const INJECTED: &[Injected] = &[dep("resyncSession"), dep("getState"), dep("isCurrent"), dep("abort")];

/// `dependencies.<key>(...args)`: the member read, then the call (a method call on `dependencies`).
pub(crate) fn call_dep(ctx: &mut Ctx<'_>, dependencies: &Value, key: &str, args: &[Value]) -> Js {
    let expression = format!("dependencies.{key}");
    let function = get(dependencies, key, &expression)?;
    ctx.call(&function, args, &expression)
}

/// `{ directory: record.directory, reason: "manual" }`, the resync's options.
pub(crate) fn resync_options(record_value: &Value) -> Js {
    Ok(record(&[
        ("directory", get(record_value, "directory", "record.directory")?),
        ("reason", Value::str("manual")),
    ]))
}

/// `state.session_status[sessionID]` (the engine's TypeError on a nullish `session_status`).
pub(crate) fn session_status(state: &Value, session_id: &Value) -> Js {
    let statuses = get(state, "session_status", "state.session_status")?;
    if statuses.is_nullish() {
        return Err(crate::js::not_an_object(&statuses, "state.session_status[record.sessionID]"));
    }
    get_value_key_opt(&statuses, session_id)
}

pub fn call(ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    match export {
        "stopLongRunningTool" => Some(stop(ctx, arg(args, 0), arg(args, 1)).map(Value::Object)),
        _ => None,
    }
}

/// `stopLongRunningTool(record, dependencies)`.
fn stop(ctx: &mut Ctx<'_>, record_value: Value, dependencies: Value) -> Js<Obj> {
    promise::async_call(ctx, move |ctx, task| {
        let session_id = get(&record_value, "sessionID", "record.sessionID")?;
        let options = if plant::on("lrtr-resync-reason-dropped") {
            record(&[("directory", get(&record_value, "directory", "record.directory")?)])
        } else {
            resync_options(&record_value)?
        };
        let answer = call_dep(ctx, &dependencies, "resyncSession", &[session_id, options])?;
        let task_after = task.clone();
        promise::await_value(ctx, task, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            outcome?;
            after_resync(ctx, &task_after, record_value, dependencies)
        })
    })
}

/// From `if (!dependencies.isCurrent())` after the resync to the abort's await.
fn after_resync(ctx: &mut Ctx<'_>, task: &Obj, record_value: Value, dependencies: Value) -> Js<Flow> {
    let resumed = || Ok(Flow::Return(Value::str("stream-resumed")));
    if plant::on("lrtr-state-read-first") {
        call_dep(ctx, &dependencies, "getState", &[])?;
    }
    if !truthy(&call_dep(ctx, &dependencies, "isCurrent", &[])?) && !plant::on("lrtr-current-unchecked") {
        return resumed();
    }
    let state = call_dep(ctx, &dependencies, "getState", &[])?;
    if !truthy(&state) {
        return resumed();
    }
    let session_id = get(&record_value, "sessionID", "record.sessionID")?;
    let input = record(&[("state", state.clone()), ("sessionID", session_id.clone())]);
    let current = long_running_tool(&input)?.unwrap_or(Value::Null);
    if !same_long_running(&record_value, &current)? && !plant::on("lrtr-fingerprint-unchecked") {
        return resumed();
    }
    if !plant::on("lrtr-second-current-skipped") && !truthy(&call_dep(ctx, &dependencies, "isCurrent", &[])?) {
        return resumed();
    }
    let status = session_status(&state, &session_id)?;
    let status = if plant::on("lrtr-status-dropped") { Value::Undefined } else { status };
    let answer = call_dep(ctx, &dependencies, "abort", &[session_id, status])?;
    promise::await_value(ctx, task, answer, |_: &mut Ctx<'_>, outcome: Outcome| {
        let confirmed = outcome?;
        if !truthy(&confirmed) && !plant::on("lrtr-unconfirmed-accepted") {
            let message = if plant::on("lrtr-message-changed") {
                "DevRyan could not confirm that the tool stopped."
            } else {
                "DevRyan could not confirm that the long-running tool stopped."
            };
            return Err(error("Error", message));
        }
        Ok(Flow::Return(Value::str(if plant::on("lrtr-outcome-renamed") {
            "stream-resumed"
        } else {
            "stopped"
        })))
    })
}
