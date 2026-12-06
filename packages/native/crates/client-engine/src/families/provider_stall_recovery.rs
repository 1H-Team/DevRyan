//! `packages/ui/src/sync/provider-stall-recovery.ts` (family `provider-stall-recovery`, package C14): stopping a
//! stalled provider stream and offering manual recovery once an authoritative resync still shows the same stall.
//! `stopStalledProviderAndOfferRecovery(record, dependencies)` is one async function (one task) over the five
//! injected dependencies; `hostOwnsPrimaryRecovery` (the primary-recovery-store family's export) is a module port.
//! Inlined: reconnect-recovery's stall fingerprint and its comparison, providerRecovery's
//! `buildProviderRecoveryInput` (whose `Date.now()` is a clock effect).

use crate::ctx::Ctx;
use crate::js::{Js, Obj, Value, error, get, get_key, get_opt, get_value_key_opt, number, s, strict_equals, string, to_number, truthy};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::long_running_tool_recovery::{call_dep, resync_options, session_status};
use super::reconnect_recovery::{inference, pending_tool_input, same_provider_stall};
use super::store::record;
use super::{Injected, arg};

pub const EXPORTS: &[&str] = &["stopStalledProviderAndOfferRecovery"];

pub const PORTS: &[&str] = &["hostOwnsPrimaryRecovery"];

const fn dep(key: &'static str) -> Injected {
    Injected {
        entry: "stopStalledProviderAndOfferRecovery",
        member: None,
        arg: 1,
        key: Some(key),
        name: key,
        only_function: false,
        collections: false,
    }
}

/// The five functions of `dependencies` are ports (the port map's injected items).
pub const INJECTED: &[Injected] = &[dep("resyncSession"), dep("getState"), dep("isCurrent"), dep("abort"), dep("offerRecovery")];

const PROVIDER_TOOL_INPUT_STALL_REASON: &str = "The provider stopped responding while preparing a tool call.";
const PROVIDER_INFERENCE_STALL_REASON: &str = "The provider stopped responding before producing a response.";

pub fn call(ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    match export {
        "stopStalledProviderAndOfferRecovery" => Some(stop(ctx, arg(args, 0), arg(args, 1)).map(Value::Object)),
        _ => None,
    }
}

/// providerRecovery's `clean(value)`: a string with something left after trimming, trimmed; else `null`.
fn clean(value: &Value) -> Value {
    match value {
        Value::String(text) if !string::trim(text).is_empty() => Value::String(string::trim(text).into()),
        _ => Value::Null,
    }
}

/// `value ?? fallback`.
fn or_else(value: Value, fallback: impl FnOnce() -> Js) -> Js {
    if value.is_nullish() { fallback() } else { Ok(value) }
}

/// providerRecovery's `buildProviderRecoveryInput({ sessionId, directory, reason, messages })` (no `now`).
fn build_provider_recovery_input(ctx: &mut Ctx<'_>, session_id: &Value, directory: &Value, reason: &str, messages: &Value) -> Js {
    let length = to_number(&get(messages, "length", "input.messages.length")?);
    let mut index = length - 1.0;
    while index >= 0.0 {
        let message = get_key(messages, &s(&number::to_string(index)), "input.messages[index]")?;
        if !get(&message, "role", "message.role")?.is_str("user") && !plant::on("psr-any-role-anchors") {
            index -= 1.0;
            continue;
        }
        let model = get(&message, "model", "message.model")?;
        let provider_id = clean(&get_opt(&model, "providerID"));
        let model_id = clean(&get_opt(&model, "modelID"));
        if !truthy(&provider_id) || (!truthy(&model_id) && !plant::on("psr-model-unchecked")) {
            return Ok(Value::Null);
        }
        let anchor = get(&message, "id", "message.id")?;
        let reason = or_else(clean(&Value::str(reason)), || Ok(Value::str("The model provider could not continue")))?;
        let variant = or_else(get_opt(&model, "variant"), || get(&message, "variant", "message.variant"))?;
        let variant = if plant::on("psr-message-variant-ignored") {
            get_opt(&model, "variant")
        } else {
            variant
        };
        let agent = clean(&get(&message, "agent", "message.agent")?);
        let created_at = ctx.date_now()?;
        return Ok(record(&[
            ("sessionId", session_id.clone()),
            ("directory", directory.clone()),
            ("anchorUserMessageId", anchor),
            ("reason", reason),
            ("providerId", provider_id),
            ("modelId", model_id),
            ("variant", clean(&variant)),
            ("agent", agent),
            ("createdAt", created_at),
        ]));
    }
    Ok(Value::Null)
}

/// `stopStalledProviderAndOfferRecovery(record, dependencies)`.
fn stop(ctx: &mut Ctx<'_>, record_value: Value, dependencies: Value) -> Js<Obj> {
    promise::async_call(ctx, move |ctx, task| {
        let session_id = get(&record_value, "sessionID", "record.sessionID")?;
        if truthy(&ctx.port("hostOwnsPrimaryRecovery", std::slice::from_ref(&session_id))?) && !plant::on("psr-host-ownership-ignored") {
            return Ok(Flow::Return(Value::str("stream-resumed")));
        }
        let options = resync_options(&record_value)?;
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
    if !truthy(&call_dep(ctx, &dependencies, "isCurrent", &[])?) {
        return resumed();
    }
    let state = call_dep(ctx, &dependencies, "getState", &[])?;
    if !truthy(&state) {
        return resumed();
    }
    let session_id = get(&record_value, "sessionID", "record.sessionID")?;
    // getProviderStallFingerprint({ state, sessionID }): the pending tool input's, else the inference's.
    let input = record(&[("state", state.clone()), ("sessionID", session_id.clone())]);
    let current = match pending_tool_input(&input)? {
        Some(found) => found,
        None => inference(&input)?.unwrap_or(Value::Null),
    };
    if !same_provider_stall(&record_value, &current)? && !plant::on("psr-fingerprint-unchecked") {
        return resumed();
    }
    let reason = if get(&record_value, "kind", "record.kind")?.is_str("tool-input") != plant::on("psr-reasons-swapped") {
        PROVIDER_TOOL_INPUT_STALL_REASON
    } else {
        PROVIDER_INFERENCE_STALL_REASON
    };
    let message_map = get(&state, "message", "state.message")?;
    if message_map.is_nullish() {
        return Err(crate::js::not_an_object(&message_map, "state.message[record.sessionID]"));
    }
    let messages = or_else(get_value_key_opt(&message_map, &session_id)?, || Ok(Value::Object(Obj::array(Vec::new()))))?;
    let directory = get(&record_value, "directory", "record.directory")?;
    let recovery = build_provider_recovery_input(ctx, &session_id, &directory, reason, &messages)?;
    if !truthy(&recovery) {
        return Err(error("Error", "DevRyan could not prepare a safe retry for the stalled response."));
    }
    let anchor = get(&recovery, "anchorUserMessageId", "recovery.anchorUserMessageId")?;
    if !strict_equals(&anchor, &get(&record_value, "anchorUserMessageID", "record.anchorUserMessageID")?) && !plant::on("psr-anchor-unchecked") {
        return resumed();
    }
    if !truthy(&call_dep(ctx, &dependencies, "isCurrent", &[])?) && !plant::on("psr-second-current-ignored") {
        return resumed();
    }
    let status = session_status(&state, &session_id)?;
    let answer = call_dep(ctx, &dependencies, "abort", &[session_id, status])?;
    promise::await_value(ctx, task, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let confirmed = outcome?;
        if !truthy(&confirmed) && !plant::on("psr-unconfirmed-accepted") {
            return Err(error("Error", "DevRyan could not confirm that the stalled response stopped."));
        }
        if !plant::on("psr-offer-skipped") {
            call_dep(ctx, &dependencies, "offerRecovery", &[recovery])?;
        }
        Ok(Flow::Return(Value::str("recovery-offered")))
    })
}
