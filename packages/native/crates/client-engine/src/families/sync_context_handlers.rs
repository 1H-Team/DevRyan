//! Three stateless handlers of `packages/ui/src/sync/sync-context.tsx` (family `sync-context-handlers`, package C28), a
//! partial family (the rest of that module is unmapped):
//!
//! - `getManagedTaskRecoveryRootForIdleEvent(payload, hasActiveTasksForRoot)`: an idle event's session, when the
//!   injected port says the root has active tasks. `isIdleSessionStatusEvent` and the branch of
//!   `getSessionIdFromPayload` the two idle event types reach are inlined.
//! - `createForegroundRecoveryHandlers(triggerRecovery, getVisibilityState?)`: hands out `{ onVisibilityChange,
//!   onWindowFocus }`, two closures kept here by the function's identity. Both injected functions are ports; without a
//!   visibility reader the module's default reads the global `document`.
//! - `handleUserNotificationEvent(payload, options = {})`: a plan-ready notification marks the plan proposed in the
//!   session UI store (the module port `getSessionUIStoreIfInitialized`, whose answer is a port object), then the
//!   native delivery gates, then delivery through `options.notify` (an injected port) or the registered runtime APIs
//!   (the module port `getRegisteredRuntimeAPIs`). `options.isFocused` (an injected port) is called before the
//!   `requireHidden` gate is known to need it, as the TypeScript does.
//!
//! No site is engine-dependent: no job, timer, iteration order of engine-built collections or engine message is
//! reached (`void notify(...)` drops the answer without a job).

use std::collections::HashMap;

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Value, get, get_opt, s, string, truthy, type_of};
use crate::plant;

use super::store::record;
use super::{Injected, Instance, arg};

pub const EXPORTS: &[&str] = &[
    "getManagedTaskRecoveryRootForIdleEvent",
    "handleUserNotificationEvent",
    "createForegroundRecoveryHandlers",
];

/// The module ports (export names; the port map names the modules).
pub const PORTS: &[&str] = &["getSessionUIStoreIfInitialized", "getRegisteredRuntimeAPIs"];

const fn injected(entry: &'static str, arg: usize, key: Option<&'static str>, name: &'static str) -> Injected {
    Injected {
        entry,
        member: None,
        arg,
        key,
        name,
        only_function: false,
        collections: false,
    }
}

/// The port map's injected items.
pub const INJECTED: &[Injected] = &[
    injected("getManagedTaskRecoveryRootForIdleEvent", 1, None, "hasActiveTasksForRoot"),
    injected("handleUserNotificationEvent", 1, Some("isFocused"), "isFocused"),
    injected("handleUserNotificationEvent", 1, Some("notify"), "notify"),
    injected("createForegroundRecoveryHandlers", 0, None, "triggerRecovery"),
    injected("createForegroundRecoveryHandlers", 1, None, "getVisibilityState"),
];

/// Which of the two foreground closures a handed-out function is.
#[derive(Clone, Copy)]
enum Handler {
    VisibilityChange,
    WindowFocus,
}

/// What one pair of foreground closures closes over.
#[derive(Clone)]
struct Foreground {
    trigger: Value,
    /// The caller's reader; `None`: the default (`document.visibilityState`, or `undefined` without a document).
    visibility: Option<Value>,
}

/// The family's unit: the foreground closures its module handed out, by the function's identity.
#[derive(Default)]
pub struct SyncContextHandlers {
    handlers: HashMap<u64, (Handler, Foreground)>,
}

/// `typeof value === "string" && value.length > 0 ? value : null`.
fn non_empty_string(value: Value) -> Value {
    match value {
        Value::String(ref text) if !text.is_empty() => value,
        _ => Value::Null,
    }
}

/// `getManagedTaskRecoveryRootForIdleEvent(payload, hasActiveTasksForRoot)`.
fn recovery_root(ctx: &mut Ctx<'_>, payload: &Value, has_active: &Value) -> Js {
    let event_type = get(payload, "type", "payload.type")?;
    // isIdleSessionStatusEvent(payload): `props?.status?.type === "idle"` of a `session.status` event.
    let idle_status = event_type.is_str("session.status") && {
        let status = get_opt(&get(payload, "properties", "payload.properties")?, "status");
        plant::on("sch-any-status-idle") || get_opt(&status, "type").is_str("idle")
    };
    if !event_type.is_str("session.idle") && !idle_status {
        return Ok(Value::Null);
    }
    // getSessionIdFromPayload(payload): the branch of `session.status` and `session.idle` (properties an object, then
    // a non-empty string `sessionID`).
    let properties = get(payload, "properties", "event.properties")?;
    let session_id = if !truthy(&properties) || type_of(&properties) != "object" {
        Value::Null
    } else {
        non_empty_string(get(&properties, "sessionID", "props.sessionID")?)
    };
    if !truthy(&session_id) {
        return Ok(Value::Null);
    }
    let active = ctx.call(has_active, std::slice::from_ref(&session_id), "hasActiveTasksForRoot")?;
    if !truthy(&active) && !plant::on("sch-active-tasks-unchecked") {
        return Ok(Value::Null);
    }
    Ok(session_id)
}

/// The default visibility reader: `typeof document === "undefined" ? undefined : document.visibilityState`.
fn document_visibility(ctx: &mut Ctx<'_>) -> Js {
    if !ctx.global_defined("document")? {
        return Ok(Value::Undefined);
    }
    let document = ctx.global("document")?;
    ctx.member(&document, "visibilityState", "document.visibilityState")
}

impl Foreground {
    fn run(&self, ctx: &mut Ctx<'_>, handler: Handler) -> Js {
        let check = match handler {
            Handler::VisibilityChange => !plant::on("sch-visibility-unchecked"),
            Handler::WindowFocus => plant::on("sch-focus-checks-visibility"),
        };
        if check {
            let state = match &self.visibility {
                Some(reader) => ctx.call(reader, &[], "getVisibilityState")?,
                None => document_visibility(ctx)?,
            };
            if !state.is_str("visible") {
                return Ok(Value::Undefined);
            }
        }
        ctx.call(&self.trigger, &[], "triggerRecovery")?;
        Ok(Value::Undefined)
    }
}

/// The default focus test: `typeof document !== "undefined" && document.visibilityState === "visible" &&
/// document.hasFocus()`.
fn document_focused(ctx: &mut Ctx<'_>) -> Js {
    if !ctx.global_defined("document")? {
        return Ok(Value::Bool(false));
    }
    let document = ctx.global("document")?;
    if !ctx.member(&document, "visibilityState", "document.visibilityState")?.is_str("visible") {
        return Ok(Value::Bool(false));
    }
    let has_focus = ctx.member(&document, "hasFocus", "document.hasFocus")?;
    ctx.call(&has_focus, &[], "document.hasFocus")
}

/// `typeof value === "string" ? value : undefined`.
fn string_or_undefined(value: Value) -> Value {
    match value {
        Value::String(_) => value,
        _ => Value::Undefined,
    }
}

/// `typeof value === "string" ? value.trim() : ""`.
fn trimmed(value: &Value) -> Value {
    match value {
        Value::String(text) if plant::on("sch-plan-ids-untrimmed") => Value::String(text.clone()),
        Value::String(text) => Value::String(string::trim(text).into()),
        _ => Value::str(""),
    }
}

/// `handleUserNotificationEvent(payload, options = {})`.
fn notification(ctx: &mut Ctx<'_>, payload: &Value, options: Value) -> Js {
    let options = if matches!(options, Value::Undefined) { record(&[]) } else { options };
    if !truthy(payload) || type_of(payload) != "object" || !get(payload, "type", "payload.type")?.is_str("devryan:notification") {
        return Ok(Value::Undefined);
    }
    let properties = get(payload, "properties", "payload.properties")?;
    if !truthy(&properties) || type_of(&properties) != "object" {
        return Ok(Value::Undefined);
    }

    if get(&properties, "kind", "properties.kind")?.is_str("plan-ready") && !plant::on("sch-plan-ready-ignored") {
        let session_id = trimmed(&get(&properties, "sessionId", "properties.sessionId")?);
        let source_message_id = trimmed(&get(&properties, "sourceMessageId", "properties.sourceMessageId")?);
        if truthy(&session_id) && (truthy(&source_message_id) || plant::on("sch-plan-source-unchecked")) {
            // getSessionUIStoreIfInitialized()?.getState().markPlanProposed(sessionId, sourceMessageId)
            let store = ctx.port("getSessionUIStoreIfInitialized", &[])?;
            if !store.is_nullish() {
                let get_state = ctx.member(&store, "getState", "getState")?;
                let state = ctx.call(&get_state, &[], "getState")?;
                let mark = ctx.member(&state, "markPlanProposed", "markPlanProposed")?;
                ctx.call(&mark, &[session_id, source_message_id], "markPlanProposed")?;
            }
        }
    }

    // The native delivery gates.
    if strict_true(&get(&properties, "desktopStdoutActive", "properties.desktopStdoutActive")?) && !plant::on("sch-stdout-gate-off") {
        return Ok(Value::Undefined);
    }
    let require_hidden = strict_true(&get(&properties, "requireHidden", "properties.requireHidden")?);
    // `options.isFocused?.() ?? <document focus>`, read whether or not the notification requires a hidden window.
    let focused = if !require_hidden && plant::on("sch-focus-read-only-when-hidden") {
        Value::Bool(false)
    } else {
        let is_focused = get(&options, "isFocused", "options.isFocused")?;
        let answer = if is_focused.is_nullish() {
            Value::Undefined
        } else {
            ctx.call(&is_focused, &[], "options.isFocused")?
        };
        if answer.is_nullish() { document_focused(ctx)? } else { answer }
    };
    if require_hidden && truthy(&focused) && !plant::on("sch-hidden-gate-off") {
        return Ok(Value::Undefined);
    }

    let title = string_or_undefined(get(&properties, "title", "properties.title")?);
    let body = string_or_undefined(get(&properties, "body", "properties.body")?);
    let tag = string_or_undefined(get(&properties, "tag", "properties.tag")?);
    if !truthy(&title) && !truthy(&body) && !plant::on("sch-empty-delivered") {
        return Ok(Value::Undefined);
    }
    let delivered = record(&[("title", title), ("body", body), ("tag", tag)]);
    let notify = get(&options, "notify", "options.notify")?;
    if !notify.is_nullish() && !plant::on("sch-notify-option-ignored") {
        // `void notify({ title, body, tag })`: the answer is dropped.
        ctx.call(&notify, &[delivered], "notify")?;
        return Ok(Value::Undefined);
    }
    // getRegisteredRuntimeAPIs()?.notifications.notifyAgentCompletion(notification)
    let apis = ctx.port("getRegisteredRuntimeAPIs", &[])?;
    if apis.is_nullish() || plant::on("sch-default-delivery-off") {
        return Ok(Value::Undefined);
    }
    let notifications = ctx.member(&apis, "notifications", "getRegisteredRuntimeAPIs()?.notifications")?;
    let deliver = ctx.member(&notifications, "notifyAgentCompletion", "notifications.notifyAgentCompletion")?;
    ctx.call(&deliver, &[delivered], "notifyAgentCompletion")?;
    Ok(Value::Undefined)
}

/// `value === true`.
fn strict_true(value: &Value) -> bool {
    matches!(value, Value::Bool(true))
}

impl Instance for SyncContextHandlers {
    fn call(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        match export {
            "getManagedTaskRecoveryRootForIdleEvent" => Some(recovery_root(ctx, &arg(args, 0), &arg(args, 1))),
            "handleUserNotificationEvent" => Some(notification(ctx, &arg(args, 0), arg(args, 1))),
            "createForegroundRecoveryHandlers" => {
                // `getVisibilityState = () => ...`: the default for `undefined` only.
                let visibility = match arg(args, 1) {
                    Value::Undefined => None,
                    given => Some(given),
                };
                let foreground = Foreground {
                    trigger: arg(args, 0),
                    visibility,
                };
                let mut members = Vec::new();
                for (name, handler) in [("onVisibilityChange", Handler::VisibilityChange), ("onWindowFocus", Handler::WindowFocus)] {
                    let made = Obj::new(Kind::Function { name: s(name), port: None }, Props::default());
                    self.handlers.insert(made.id(), (handler, foreground.clone()));
                    members.push((name, Value::Object(made)));
                }
                Some(Ok(record(&members)))
            }
            _ => None,
        }
    }

    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &Obj, _args: &[Value]) -> Option<Js> {
        let (handler, foreground) = self.handlers.get(&function.id())?.clone();
        Some(foreground.run(ctx, handler))
    }

    fn owns(&self, function: &Obj) -> bool {
        self.handlers.contains_key(&function.id())
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn Instance> {
    Box::new(SyncContextHandlers::default())
}
