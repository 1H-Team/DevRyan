//! `packages/ui/src/lib/worktrees/managedBranchTarget.ts` (family `managed-branch-target`, package C29): the managed
//! branch target request, an async function over the global `fetch` (its response a port object, as the port map's
//! `globals.fetch.wrapAnswers` makes it): one POST, `response.json()` with a `.catch` that answers `{}`, then the
//! checks and the error text.
//!
//! No site is engine-dependent: two awaits and one `.catch`, which take the same number of jobs on both engines.

use crate::ctx::Ctx;
use crate::js::{Js, Value, error, json_stringify, s, string, to_string, truthy};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::arg;
use super::projects_store::encode_uri_component;
use super::store::record;

pub const EXPORTS: &[&str] = &["ensureManagedBranchTarget"];

pub fn call(ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    match export {
        "ensureManagedBranchTarget" => Some(ensure(ctx, &arg(args, 0))),
        _ => None,
    }
}

/// `response.json().catch(() => ({}))`.
fn json_or_empty(ctx: &mut Ctx<'_>, response: &Value) -> Js {
    let json = ctx.member(response, "json", "response.json")?;
    let answer = ctx.call(&json, &[], "response.json")?;
    let Some(pending) = promise::as_promise(&answer) else {
        return Err(error("TypeError", "client-engine: response.json(...).catch is not a function"));
    };
    Ok(Value::Object(promise::catch(
        ctx.jobs(),
        &pending,
        Box::new(|_: &mut Ctx<'_>, _: Value| Ok(if plant::on("mbt-json-failure-null") { Value::Null } else { record(&[]) })),
    )))
}

/// The request: `fetch(url, init)` with the project id encoded.
fn request(ctx: &mut Ctx<'_>, input: &Value) -> Js {
    let fetch = ctx.global("fetch")?;
    let project_id = ctx.member(input, "projectId", "input.projectId")?;
    let mut url = s("/api/projects/").to_vec();
    url.extend_from_slice(&encode_uri_component(&project_id)?);
    url.extend("/branch-target".encode_utf16());
    let headers = record(&[
        ("Accept", Value::str("application/json")),
        ("Content-Type", Value::str("application/json")),
        ("X-DevRyan-CSRF", Value::str("1")),
    ]);
    let branch_name = ctx.member(input, "branchName", "input.branchName")?;
    let idempotency_key = ctx.member(input, "idempotencyKey", "input.idempotencyKey")?;
    let body = if plant::on("mbt-key-dropped") {
        record(&[("branchName", branch_name)])
    } else {
        record(&[("branchName", branch_name), ("idempotencyKey", idempotency_key)])
    };
    let body = json_stringify(&body)?.map_or(Value::Undefined, Value::String);
    let method = if plant::on("mbt-method-put") { "PUT" } else { "POST" };
    let init = record(&[("method", Value::str(method)), ("headers", headers), ("body", body)]);
    ctx.call(&fetch, &[Value::String(url.into()), init], "fetch")
}

/// The checks after the answer: the payload when the target is ready or pending with a directory, else the error.
fn checked(ctx: &mut Ctx<'_>, response: &Value, payload: &Value) -> Js {
    let ok = truthy(&ctx.member(response, "ok", "response.ok")?);
    let mut refused = !ok && !plant::on("mbt-failed-response-accepted");
    if !refused {
        let status = ctx.member(payload, "status", "payload.status")?;
        let accepted = status.is_str("success") || status.is_str("pending") && !plant::on("mbt-pending-refused");
        refused = !accepted || !truthy(&ctx.member(payload, "directory", "payload.directory")?) && !plant::on("mbt-directory-unchecked");
    }
    if !refused {
        return Ok(payload.clone());
    }
    let (first, second) = if plant::on("mbt-error-before-message") {
        ("error", "message")
    } else {
        ("message", "error")
    };
    let mut message = ctx.member(payload, first, "payload.message")?;
    if !truthy(&message) {
        message = ctx.member(payload, second, "payload.error")?;
    }
    if !truthy(&message) {
        let status = ctx.member(response, "status", "response.status")?;
        message = Value::String(string::concat(&[&s("Failed to prepare branch target ("), &to_string(&status)?, &s(")")]));
    }
    Err(error("Error", &String::from_utf16_lossy(&to_string(&message)?)))
}

/// `ensureManagedBranchTarget(input)`.
fn ensure(ctx: &mut Ctx<'_>, input: &Value) -> Js {
    let input = input.clone();
    let task = promise::async_call(ctx, move |ctx, task| {
        let response = match request(ctx, &input) {
            Ok(response) => response,
            Err(thrown) => return Err(thrown),
        };
        let resumed = task.clone();
        promise::await_value(ctx, task, response, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let response = match outcome {
                Ok(response) => response,
                Err(thrown) => return Err(thrown),
            };
            let json = match json_or_empty(ctx, &response) {
                Ok(json) => json,
                Err(thrown) => return Err(thrown),
            };
            promise::await_value(ctx, &resumed, json, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                let payload = match outcome {
                    Ok(payload) => payload,
                    Err(thrown) => return Err(thrown),
                };
                match checked(ctx, &response, &payload) {
                    Ok(payload) => Ok(Flow::Return(payload)),
                    Err(thrown) => Err(thrown),
                }
            })
        })
    })?;
    Ok(Value::Object(task))
}
