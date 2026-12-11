//! `packages/ui/src/sync/event-pipeline.ts` (family `event-pipeline`, package C8): the transport connection (the
//! injected SDK's SSE stream or the platform WebSocket), event coalescing, the batched flush, the heartbeat,
//! backpressure, replay gaps and reconnects. `part-delta` (`appendStreamingFieldDelta`) and `eventTypes` are inlined,
//! as is `InputSubscriptionUnavailableError` of the API client; everything else the module touches is a port.
//!
//! What the module does with the platform is an effect of the step open when it does it, as the TypeScript engine
//! makes it: every read of `WebSocket`, `window`, `document` and `navigator` (`Ctx::global`, a `read` of
//! `globalThis`), the SDK and its answers (port objects: member reads are `read` effects, calls `port` effects, the
//! stream's `Symbol.asyncIterator` a port call), `new WebSocket(url)` (a `new` effect), the socket's handlers written
//! (`set` effects whose functions a later callback input calls), timers, clock reads, and the module ports.
//!
//! The connection loop is the module's async IIFE (one task, `promise::async_call`): each `await` is one
//! `promise::await_value`, `for await` is the iterator protocol written out (`next()` called, its result awaited,
//! `done` and `value` read), `new Promise` is `promise::construct`, and the IIFE's `.finally(flushAll)` is
//! `promise::finally_by_engine` (an engine-dependent site, decisions OD3 and CD6: `flushAll` runs one job after the
//! loop's promise settles on both engines; only the derived promise, which nobody holds, settles later on V8). The module's Maps and
//! Sets are kept with JavaScript's iteration rule (an entry deleted is skipped, one added is visited), since a flush
//! that calls a port can re-enter the module (a test's `onEvent` calling `cleanup`).
//!
//! The ws URL is built with a WHATWG URL subset (http, https, ws and wss URLs with an ASCII host, a plain path and
//! query); any other URL halts the case (`unplaced`), never guessed.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{
    EventLeaf, Js, Kind, Obj, Props, Str, Value, add, error, has_property, is_object, json_parse, less_than, math_max, s, same_value_zero, spread,
    strict_equals, to_number, to_string, truthy, type_of,
};
use crate::plant;
use crate::promise::{self, Flow, Outcome};
use crate::signal;

use super::part_delta::append_streaming_field_delta;
use super::store::record;
use super::{Injected, Instance, arg};

pub const EXPORTS: &[&str] = &["coalescePartDeltaValue", "createEventPipeline", "isStreamingPartEvent"];

/// The module ports the port map gives the family, by export.
pub const PORTS: &[&str] = &[
    "opencodeClient",
    "retentionClientID",
    "retentionConnectionChanged",
    "sessionEvents",
    "usePrimaryRecoveryStore",
    "postRendererTurnTimingMark",
    "responsivenessPerfCount",
    "responsivenessPerfObserve",
    "syncDebug",
];

const fn input(key: &'static str) -> Injected {
    Injected {
        entry: "createEventPipeline",
        member: None,
        arg: 0,
        key: Some(key),
        name: key,
        only_function: false,
        collections: false,
    }
}

/// The SDK (a port object: its answers with behaviour are port objects a microtask later, `wrapAnswers`) and the
/// callbacks of `createEventPipeline`'s input are ports (the port map's injected items).
pub const INJECTED: &[Injected] = &[
    input("sdk"),
    input("onEvent"),
    input("onBatch"),
    input("onReconnect"),
    input("onSubscriptionReady"),
    input("onDisconnect"),
    input("onTransportSwitch"),
    input("onReplayGap"),
    input("onManagedOrchestrationEvent"),
    input("onUserNotificationEvent"),
    input("onIntegrationEvent"),
    input("onProviderCatalogEvent"),
    input("routeDirectory"),
];

const FLUSH_FRAME_MS: f64 = 33.0;
const STREAMING_FLUSH_FRAME_MS: f64 = 24.0;
const STREAMING_FLUSH_QUEUE_DEPTH: f64 = 8.0;
const BACKPRESSURE_FLUSH_FRAME_MS: f64 = 200.0;
const BACKPRESSURE_MODE_MS: f64 = 10_000.0;
const STREAM_YIELD_MS: f64 = 8.0;
const DEFAULT_RECONNECT_DELAY_MS: f64 = 250.0;
const DEFAULT_HEARTBEAT_TIMEOUT_MS: f64 = 30_000.0;
const WS_FALLBACK_WINDOW_MS: f64 = 60_000.0;
const DEFAULT_WS_READY_TIMEOUT_MS: f64 = 2_000.0;
const PERMANENT_HTTP_RETRY_DELAY_MS: f64 = 5_000.0;
const RECENT_DIRECTORY_FLUSH_LIMIT: usize = 64;
const RECONNECT_BACKOFF_MAX_MS: f64 = 5_000.0;
const DEVRYAN_EVENT_DIALECT: &str = "devryan";

// ------------------------------------------------------------------ small JavaScript helpers

fn text(value: &Value) -> Option<String> {
    value.as_str().map(|text| String::from_utf16_lossy(text))
}

fn is(value: &Value, wanted: &str) -> bool {
    value.is_str(wanted)
}

/// `typeof value === "object" && value !== null` (`typeof` of a function is "function").
fn object_like(value: &Value) -> bool {
    is_object(value)
}

/// `typeof value === "string"`.
fn is_string(value: &Value) -> bool {
    matches!(value, Value::String(_))
}

/// `value.length > 0` for a string.
fn non_empty(value: &Value) -> bool {
    matches!(value, Value::String(text) if !text.is_empty())
}

/// `fn?.(...args)`: nothing for `undefined` and `null`, else the call.
fn opt_call(ctx: &mut Ctx<'_>, function: &Value, args: &[Value], expression: &str) -> Js {
    if function.is_nullish() {
        return Ok(Value::Undefined);
    }
    ctx.call(function, args, expression)
}

/// `base.key(...args)`: the member read (an effect on a port object), then the call.
fn call_member(ctx: &mut Ctx<'_>, base: &Value, key: &str, args: &[Value], expression: &str) -> Js {
    let function = ctx.member(base, key, expression)?;
    ctx.call(&function, args, expression)
}

/// `key in value` on an object (no effect: a port object has no member of its own).
fn has(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(object) => has_property(object, &s(key)),
        _ => false,
    }
}

/// `typeof <global> !== "undefined" ? <global>.key(...args)` read again for the call, as the module writes it.
fn global_call(ctx: &mut Ctx<'_>, global: &str, key: &str, args: &[Value]) -> Js<()> {
    if ctx.global_defined(global)? {
        let base = ctx.global(global)?;
        call_member(ctx, &base, key, args, &format!("{global}.{key}"))?;
    }
    Ok(())
}

/// A clock read as a number.
fn date_now(ctx: &mut Ctx<'_>) -> Js<f64> {
    Ok(to_number(&ctx.date_now()?))
}

/// `nowMs()`: `performance.now()` (the module checks `typeof performance`, which is no read the recorder takes).
fn now_ms(ctx: &mut Ctx<'_>) -> Js<f64> {
    Ok(to_number(&ctx.performance_now()?))
}

/// A string member made of parts.
fn join(parts: &[&[u16]]) -> Value {
    Value::String(crate::js::string::concat(parts))
}

/// The template literal's `${value}`.
fn template(value: &Value) -> Js<Str> {
    to_string(value)
}

/// What a step's code threw: a halt goes on unwinding (`Err`), anything else is the module's to catch (`Ok`).
fn caught(ctx: &Ctx<'_>, thrown: Value) -> Js<Value> {
    if ctx.halted() { Err(Value::Undefined) } else { Ok(thrown) }
}

/// `new Error(message)` with own members set after it (`code`, `reason`).
fn new_error(message: &Value) -> Js {
    let message = if matches!(message, Value::Undefined) { s("") } else { to_string(message)? };
    Ok(Value::Object(Obj::new(
        Kind::Error {
            class: s("Error"),
            name: s("Error"),
            message,
            cause: None,
        },
        Props::default(),
    )))
}

/// `new InputSubscriptionUnavailableError(message?, aborted?)` (of `lib/opencode/client.ts`, inlined): its own
/// members in the order Bun's transform gives them (`knownBeforeTransport`, `code`, then `name` assigned).
fn input_subscription_unavailable(message: Option<&str>, aborted: bool) -> Value {
    let message = message.unwrap_or("Live event subscription is not ready. Please try again.");
    let name = if aborted { "AbortError" } else { "InputSubscriptionUnavailableError" };
    let mut props = Props::default();
    props.set(s("knownBeforeTransport"), Value::Bool(true));
    props.set(s("code"), Value::str("EVENT_SUBSCRIPTION_UNAVAILABLE"));
    props.set(s("name"), Value::str(name));
    Value::Object(Obj::new(
        Kind::Error {
            class: s("InputSubscriptionUnavailableError"),
            name: s(name),
            message: s(message),
            cause: None,
        },
        props,
    ))
}

/// `signal?.aborted` of a value the caller handed in: an AbortSignal's state, else its member.
fn signal_aborted(ctx: &mut Ctx<'_>, value: &Value) -> Js<bool> {
    if value.is_nullish() {
        return Ok(false);
    }
    if let Some(signal) = signal::as_signal(value) {
        return Ok(signal::aborted(&signal));
    }
    Ok(truthy(&ctx.member(value, "aborted", "signal.aborted")?))
}

/// `signal?.addEventListener('abort', listener, { once })` / `removeEventListener` on a value the caller handed in.
fn signal_listen(ctx: &mut Ctx<'_>, value: &Value, listener: &Value, add_it: bool) -> Js<()> {
    if value.is_nullish() {
        return Ok(());
    }
    match signal::as_signal(value) {
        Some(signal) if add_it => signal::add_listener(&signal, listener.clone(), true),
        Some(signal) => signal::remove_listener(&signal, listener),
        None => return Err(ctx.refuse("an abort listener on a caller's signal that is no AbortSignal, which no recorded case gives".into())),
    }
    Ok(())
}

// ------------------------------------------------------------------ JavaScript's Map and Set iteration

/// A Map (or, with `()` values, a Set) with JavaScript's entry list: a deleted entry is left empty, so an iteration
/// in progress goes on from its index, skips it, and visits entries added after it (ECMA-262 §24.1.5.1).
struct Ordered<V> {
    entries: Vec<Option<(Value, V)>>,
}

impl<V: Clone> Ordered<V> {
    fn new() -> Ordered<V> {
        Ordered { entries: Vec::new() }
    }

    fn find(&self, key: &Value) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.as_ref().is_some_and(|(known, _)| same_value_zero(known, key)))
    }

    fn get(&self, key: &Value) -> Option<V> {
        self.find(key).and_then(|at| self.entries[at].as_ref().map(|(_, value)| value.clone()))
    }

    fn set(&mut self, key: Value, value: V) {
        match self.find(&key) {
            Some(at) => {
                if let Some(entry) = self.entries[at].as_mut() {
                    entry.1 = value;
                }
            }
            None => self.entries.push(Some((key, value))),
        }
    }

    fn delete(&mut self, key: &Value) -> bool {
        match self.find(key) {
            Some(at) => {
                self.entries[at] = None;
                true
            }
            None => false,
        }
    }

    fn size(&self) -> usize {
        self.entries.iter().filter(|entry| entry.is_some()).count()
    }

    fn clear(&mut self) {
        for entry in &mut self.entries {
            *entry = None;
        }
    }

    /// The first live entry at or after `from` (an iteration's next step) and its index.
    fn next_from(&self, from: usize) -> Option<(usize, Value, V)> {
        (from..self.entries.len()).find_map(|at| self.entries[at].as_ref().map(|(key, value)| (at, key.clone(), value.clone())))
    }
}

// ------------------------------------------------------------------ the pipeline's state

/// A directory's queue (`DirectoryQueue`): compared by identity (`directories.get(directory) === d`).
struct Dir {
    queue: RefCell<Obj>,
    buffer: RefCell<Obj>,
    coalesced: RefCell<Ordered<Value>>,
    timer: RefCell<Value>,
    last: RefCell<Value>,
}

/// The pipeline's `let` bindings and collections.
struct State {
    disconnected: bool,
    had_subscription_ready: bool,
    subscription_ready: bool,
    subscription_waiters: Ordered<()>,
    last_event_id: Value,
    ws_fallback_until: Value,
    directories: Ordered<Rc<Dir>>,
    recent_directory_flushes: Ordered<Value>,
    stream_error_logged: bool,
    /// The current attempt's AbortController, kept as its signal.
    attempt: Option<Obj>,
    last_event_at: Value,
    heartbeat: Value,
    active_transport: &'static str,
    attempt_abort_reason: Value,
    consecutive_failures: f64,
    backpressure_until: Value,
    backoff_ms: Value,
}

/// One pipeline (`createEventPipeline`'s closure scope).
struct Pipe {
    sdk: Value,
    on_event: Value,
    on_batch: Value,
    on_reconnect: Value,
    on_subscription_ready: Value,
    on_disconnect: Value,
    on_transport_switch: Value,
    on_replay_gap: Value,
    on_managed_orchestration_event: Value,
    on_user_notification_event: Value,
    on_integration_event: Value,
    on_provider_catalog_event: Value,
    route_directory: Value,
    transport: Value,
    heartbeat_timeout_ms: Value,
    reconnect_delay_ms: Value,
    ws_ready_timeout_ms: Value,
    /// The pipeline's own AbortController, kept as its signal.
    abort: Obj,
    state: RefCell<State>,
    unregister_input_gate: RefCell<Value>,
}

type P = Rc<Pipe>;

impl Pipe {
    fn st(&self) -> std::cell::RefMut<'_, State> {
        self.state.borrow_mut()
    }
}

fn closure(name: &str, code: impl for<'c> Fn(&mut Ctx<'c>, &[Value]) -> Js + 'static) -> Value {
    promise::closure(name, Rc::new(code))
}

// ------------------------------------------------------------------ module-level helpers

/// `canonicalEventType` (of `lib/eventTypes.ts`): an `openchamber:*` type is its `devryan:*` alias.
fn canonical_event_type(raw: &Str) -> Str {
    let legacy = s("openchamber:");
    if raw.starts_with(&legacy) && !plant::on("ep-legacy-type-kept") {
        crate::js::string::concat(&[&s("devryan:"), &raw[legacy.len()..]])
    } else {
        raw.clone()
    }
}

/// `/^(.*)\.(\d+)$/.exec(type)`'s first group when it matches: everything before the last `.`, when what follows it is
/// one or more ASCII digits to the end and what precedes it holds no line terminator.
fn numbered_prefix(ty: &[u16]) -> Option<Str> {
    let dot = ty.iter().rposition(|unit| *unit == u16::from(b'.'))?;
    let digits = &ty[dot + 1..];
    if digits.is_empty() || !digits.iter().all(|unit| (u16::from(b'0')..=u16::from(b'9')).contains(unit)) {
        return None;
    }
    let prefix = &ty[..dot];
    if prefix.iter().any(|unit| matches!(*unit, 0x0A | 0x0D | 0x2028 | 0x2029)) {
        return None;
    }
    Some(prefix.into())
}

/// `{ ...payload, <key>: value }`.
fn spread_with(payload: &Value, members: &[(&str, Value)]) -> Value {
    let made = spread(payload);
    for (key, value) in members {
        crate::js::set(&made, s(key), value.clone());
    }
    Value::Object(made)
}

fn normalize_event_type(ctx: &mut Ctx<'_>, payload: &Value) -> Js {
    let raw = ctx.member(payload, "type", "payload.type")?;
    let Value::String(raw_text) = &raw else { return Ok(payload.clone()) };
    let ty = canonical_event_type(raw_text);
    match numbered_prefix(&ty).filter(|prefix| !prefix.is_empty()) {
        None => {
            if ty == *raw_text {
                Ok(payload.clone())
            } else {
                Ok(spread_with(payload, &[("type", Value::String(ty))]))
            }
        }
        Some(prefix) => Ok(spread_with(payload, &[("type", Value::String(prefix))])),
    }
}

fn normalize_synthetic_session_status(ctx: &mut Ctx<'_>, payload: &Value) -> Js {
    let ty = ctx.member(payload, "type", "payload.type")?;
    if !is(&ty, "devryan:session-status") {
        return Ok(payload.clone());
    }
    let raw_properties = ctx.member(payload, "properties", "payload.properties")?;
    let properties = if object_like(&raw_properties) {
        raw_properties
    } else {
        Value::Object(Obj::object())
    };
    let session_id = ctx.member(&properties, "sessionID", "properties.sessionID")?;
    let session_id = if non_empty(&session_id) {
        session_id
    } else {
        let other = ctx.member(&properties, "sessionId", "properties.sessionId")?;
        if is_string(&other) { other } else { Value::str("") }
    };
    if !truthy(&session_id) {
        return Ok(payload.clone());
    }
    let raw_status = ctx.member(&properties, "status", "properties.status")?;
    let status_type = if is_string(&raw_status) {
        raw_status.clone()
    } else if truthy(&raw_status) && object_like(&raw_status) {
        let ty = ctx.member(&raw_status, "type", "rawStatus.type")?;
        if is_string(&ty) { Value::String(to_string(&ty)?) } else { Value::str("") }
    } else {
        Value::str("")
    };
    if !is(&status_type, "idle") && !is(&status_type, "busy") && !is(&status_type, "retry") {
        return Ok(payload.clone());
    }
    let metadata_value = ctx.member(&properties, "metadata", "properties.metadata")?;
    let metadata = if truthy(&metadata_value) && object_like(&metadata_value) {
        metadata_value
    } else {
        Value::Object(Obj::object())
    };
    let status_record = if truthy(&raw_status) && object_like(&raw_status) {
        raw_status.clone()
    } else {
        Value::Object(Obj::object())
    };
    let status = Obj::object();
    crate::js::set(&status, s("type"), status_type.clone());
    if is(&status_type, "retry") {
        let pick = |ctx: &mut Ctx<'_>, key: &str, wanted: &str| -> Js {
            let own = ctx.member(&status_record, key, "statusRecord")?;
            if type_of(&own) == wanted {
                Ok(own)
            } else {
                ctx.member(&metadata, key, "metadata")
            }
        };
        let attempt = pick(ctx, "attempt", "number")?;
        let message = pick(ctx, "message", "string")?;
        let next = pick(ctx, "next", "number")?;
        if type_of(&attempt) == "number" && type_of(&message) == "string" && type_of(&next) == "number" {
            crate::js::set(&status, s("attempt"), attempt);
            crate::js::set(&status, s("message"), message);
            crate::js::set(&status, s("next"), next);
        }
    }
    let properties = spread_with(&properties, &[("sessionID", session_id), ("status", Value::Object(status))]);
    Ok(spread_with(payload, &[("type", Value::str("session.status")), ("properties", properties)]))
}

fn normalize_incoming_event(ctx: &mut Ctx<'_>, payload: &Value) -> Js {
    let typed = normalize_event_type(ctx, payload)?;
    if plant::on("ep-synthetic-status-kept") {
        return Ok(typed);
    }
    normalize_synthetic_session_status(ctx, &typed)
}

fn resolve_event_directory(ctx: &mut Ctx<'_>, event: &Value, payload: &Value) -> Js {
    if object_like(event) {
        let direct = ctx.member(event, "directory", "event.directory")?;
        if non_empty(&direct) {
            return Ok(direct);
        }
    }
    let properties = ctx.member(payload, "properties", "payload.properties")?;
    if object_like(&properties) {
        let directory = ctx.member(&properties, "directory", "properties.directory")?;
        if non_empty(&directory) {
            return Ok(directory);
        }
    }
    Ok(Value::str("global"))
}

fn resolve_event_payload(ctx: &mut Ctx<'_>, payload: &Value) -> Js<Option<Value>> {
    if !truthy(payload) || !object_like(payload) {
        return Ok(None);
    }
    if is_string(&ctx.member(payload, "type", "record.type")?) {
        return Ok(Some(payload.clone()));
    }
    let inner = ctx.member(payload, "payload", "record.payload")?;
    if truthy(&inner) && object_like(&inner) && is_string(&ctx.member(&inner, "type", "record.payload.type")?) {
        return Ok(Some(inner));
    }
    Ok(None)
}

/// `getRendererTimingTarget`: the session and assistant message an event names, or `None`.
fn renderer_timing_target(ctx: &mut Ctx<'_>, payload: &Value) -> Js<Option<(Value, Value)>> {
    let properties = ctx.member(payload, "properties", "payload.properties")?;
    if !truthy(&properties) || !object_like(&properties) {
        return Ok(None);
    }
    let ty = ctx.member(payload, "type", "payload.type")?;
    let string_or_undefined = |ctx: &mut Ctx<'_>, base: &Value, key: &str| -> Js {
        let value = ctx.member(base, key, key)?;
        Ok(if is_string(&value) { value } else { Value::Undefined })
    };
    if is(&ty, "message.updated") {
        let info = ctx.member(&properties, "info", "props.info")?;
        if !truthy(&info) || !object_like(&info) || !is(&ctx.member(&info, "role", "info.role")?, "assistant") {
            return Ok(None);
        }
        let session = string_or_undefined(ctx, &info, "sessionID")?;
        let message = string_or_undefined(ctx, &info, "id")?;
        return Ok(Some((session, message)));
    }
    if is(&ty, "message.part.updated") {
        let part = ctx.member(&properties, "part", "props.part")?;
        if !truthy(&part) || !object_like(&part) {
            return Ok(None);
        }
        let session = string_or_undefined(ctx, &part, "sessionID")?;
        let message = string_or_undefined(ctx, &part, "messageID")?;
        return Ok(Some((session, message)));
    }
    if is(&ty, "message.part.delta") {
        let session = string_or_undefined(ctx, &properties, "sessionID")?;
        let message = string_or_undefined(ctx, &properties, "messageID")?;
        return Ok(Some((session, message)));
    }
    Ok(None)
}

/// `getRendererRuntimeLabel()`.
fn renderer_runtime_label(ctx: &mut Ctx<'_>) -> Js<&'static str> {
    if !ctx.global_defined("window")? {
        return Ok("unknown");
    }
    let window = ctx.global("window")?;
    let runtime_apis = ctx.member(&window, "__DEVRYAN_RUNTIME_APIS__", "window.__DEVRYAN_RUNTIME_APIS__")?;
    let window = ctx.global("window")?;
    if truthy(&ctx.member(&window, "__DEVRYAN_DESKTOP_SERVER__", "window.__DEVRYAN_DESKTOP_SERVER__")?) {
        return Ok("desktop");
    }
    let window = ctx.global("window")?;
    if truthy(&ctx.member(&window, "__DEVRYAN_ELECTRON__", "window.__DEVRYAN_ELECTRON__")?) {
        return Ok("desktop");
    }
    let runtime = if runtime_apis.is_nullish() {
        Value::Undefined
    } else {
        ctx.member(&runtime_apis, "runtime", "runtimeApis.runtime")?
    };
    let desktop = if runtime.is_nullish() {
        Value::Undefined
    } else {
        ctx.member(&runtime, "isDesktop", "runtime.isDesktop")?
    };
    Ok(if strict_equals(&desktop, &Value::Bool(true)) { "desktop" } else { "web" })
}

/// `getVisibilityState()`.
fn visibility_state(ctx: &mut Ctx<'_>) -> Js {
    if !ctx.global_defined("document")? {
        return Ok(Value::Undefined);
    }
    let document = ctx.global("document")?;
    if !is_string(&ctx.member(&document, "visibilityState", "document.visibilityState")?) {
        return Ok(Value::Undefined);
    }
    let document = ctx.global("document")?;
    ctx.member(&document, "visibilityState", "document.visibilityState")
}

/// `isBrowserOffline()`.
fn is_browser_offline(ctx: &mut Ctx<'_>) -> Js<bool> {
    if !ctx.global_defined("navigator")? {
        return Ok(false);
    }
    let navigator = ctx.global("navigator")?;
    Ok(strict_equals(&ctx.member(&navigator, "onLine", "navigator.onLine")?, &Value::Bool(false)))
}

/// `isDocumentHidden()`.
fn is_document_hidden(ctx: &mut Ctx<'_>) -> Js<bool> {
    if !ctx.global_defined("document")? {
        return Ok(false);
    }
    let document = ctx.global("document")?;
    Ok(is(&ctx.member(&document, "visibilityState", "document.visibilityState")?, "hidden"))
}

/// `isAbortError(error)`.
fn is_abort_error(ctx: &mut Ctx<'_>, error: &Value) -> Js<bool> {
    if let Value::Object(object) = error {
        let dom = matches!(&object.borrow().kind, Kind::Error { class, .. } if class.iter().copied().eq("DOMException".encode_utf16()));
        if dom && is(&crate::js::get_opt(error, "name"), "AbortError") {
            return Ok(true);
        }
    }
    if !object_like(error) {
        return Ok(false);
    }
    Ok(is(&ctx.member(error, "name", "error.name")?, "AbortError"))
}

/// `getErrorHttpStatus(error)`.
fn error_http_status(ctx: &mut Ctx<'_>, error: &Value) -> Js {
    if !truthy(error) || !object_like(error) {
        return Ok(Value::Undefined);
    }
    let direct = ctx.member(error, "status", "error.status")?;
    if type_of(&direct) == "number" {
        return Ok(direct);
    }
    let response = ctx.member(error, "response", "error.response")?;
    let status = if response.is_nullish() {
        Value::Undefined
    } else {
        ctx.member(&response, "status", "error.response.status")?
    };
    Ok(if type_of(&status) == "number" { status } else { Value::Undefined })
}

/// `isPermanentClientErrorStatus(status)`.
fn is_permanent_client_error_status(status: &Value) -> bool {
    let Value::Number(status) = status else { return false };
    let status = *status;
    (400.0..500.0).contains(&status) && status != 408.0 && status != 425.0 && status != 429.0
}

/// `coalescePartDeltaValue(field, previousDelta, incomingDelta)`.
fn coalesce_part_delta_value(ctx: &mut Ctx<'_>, field: &Value, previous: &Value, incoming: &Value) -> Js {
    if (is(field, "text") || is(field, "output")) && !plant::on("ep-coalesce-raw-append") {
        return append_streaming_field_delta(ctx, field, previous, incoming);
    }
    add(previous, incoming)
}

/// `isStreamingPartEvent(payload)`.
fn is_streaming_part_event(ctx: &mut Ctx<'_>, payload: &Value) -> Js<bool> {
    let ty = ctx.member(payload, "type", "payload.type")?;
    if is(&ty, "message.part.delta") {
        return Ok(true);
    }
    if is(&ty, "message.part.updated") {
        let properties = ctx.member(payload, "properties", "payload.properties")?;
        let part = ctx.member(&properties, "part", "payload.properties.part")?;
        if part.is_nullish() {
            return Ok(false);
        }
        let part_type = ctx.member(&part, "type", "part.type")?;
        return Ok(is(&part_type, "text") || (is(&part_type, "reasoning") && !plant::on("ep-reasoning-not-streaming")));
    }
    Ok(false)
}

// ------------------------------------------------------------------ the URL subset

mod url {
    /// A parsed URL of the subset: a special scheme (http, https, ws, wss), an ASCII host, an optional port, a path
    /// without dot segments, an optional query; no credentials, no fragment.
    #[derive(Clone)]
    pub struct Url {
        pub scheme: String,
        pub host: String,
        pub port: Option<u16>,
        pub path: String,
        pub query: Option<String>,
    }

    fn default_port(scheme: &str) -> u16 {
        match scheme {
            "https" | "wss" => 443,
            _ => 80,
        }
    }

    fn path_char(c: char) -> bool {
        c.is_ascii_alphanumeric() || "-._~!$&'()*+,;=:@/%".contains(c)
    }

    fn query_char(c: char) -> bool {
        c.is_ascii_alphanumeric() || "-._~!$&()*+,;=:@/?%".contains(c)
    }

    fn valid_path(path: &str) -> bool {
        path.starts_with('/')
            && path.chars().all(path_char)
            && path.split('/').all(|segment| {
                let lower = segment.to_ascii_lowercase();
                segment != "." && segment != ".." && !lower.contains("%2e")
            })
    }

    fn valid_host(host: &str) -> bool {
        if host.is_empty() || host.starts_with('.') || host.contains("..") || !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
            return false;
        }
        let labels: Vec<&str> = host.trim_end_matches('.').split('.').collect();
        if labels.iter().any(|label| label.to_ascii_lowercase().starts_with("xn--")) {
            return false;
        }
        // A host whose last label is numeric is an IPv4 address: only its canonical dotted-quad form is kept as it is.
        let last = labels.last().copied().unwrap_or_default();
        if last.chars().all(|c| c.is_ascii_digit()) || last.to_ascii_lowercase().starts_with("0x") {
            return labels.len() == 4
                && !host.ends_with('.')
                && labels.iter().all(|label| {
                    !label.is_empty()
                        && label.chars().all(|c| c.is_ascii_digit())
                        && (label.len() == 1 || !label.starts_with('0'))
                        && label.parse::<u16>().is_ok_and(|n| n <= 255)
                });
        }
        true
    }

    fn split_query(rest: &str) -> Option<(&str, Option<String>)> {
        if rest.contains('#') {
            return None;
        }
        match rest.split_once('?') {
            Some((path, query)) => {
                if !query.chars().all(query_char) {
                    return None;
                }
                Some((path, Some(query.to_owned())))
            }
            None => Some((rest, None)),
        }
    }

    fn scheme_of(input: &str) -> Option<(&str, &str)> {
        let (scheme, rest) = input.split_once(':')?;
        let mut chars = scheme.chars();
        let first = chars.next()?;
        (first.is_ascii_alphabetic() && chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))).then_some((scheme, rest))
    }

    /// `new URL(input, base)` within the subset; `None` for anything outside it (the caller halts the case).
    pub fn parse(input: &str, base: Option<&Url>) -> Option<Url> {
        if input.is_empty() || input.chars().any(|c| c.is_control() || c == ' ' || c == '\\' || !c.is_ascii()) {
            return None;
        }
        if let Some((scheme, rest)) = scheme_of(input) {
            let scheme = scheme.to_ascii_lowercase();
            if !matches!(scheme.as_str(), "http" | "https" | "ws" | "wss") {
                return None;
            }
            let rest = rest.strip_prefix("//")?;
            let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            let (authority, rest) = rest.split_at(end);
            if authority.contains('@') {
                return None;
            }
            let (host, port) = match authority.rsplit_once(':') {
                Some((host, port)) => {
                    if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) || port.len() > 5 {
                        return None;
                    }
                    (host, Some(port.parse::<u32>().ok().filter(|port| *port <= 65535)? as u16))
                }
                None => (authority, None),
            };
            let host = host.to_ascii_lowercase();
            if !valid_host(&host) {
                return None;
            }
            let (path, query) = split_query(rest)?;
            let path = if path.is_empty() { "/".to_owned() } else { path.to_owned() };
            if !valid_path(&path) {
                return None;
            }
            let port = port.filter(|port| *port != default_port(&scheme));
            return Some(Url {
                scheme,
                host,
                port,
                path,
                query,
            });
        }
        let base = base?;
        if input.starts_with("//") {
            return None;
        }
        let (path, query) = split_query(input)?;
        let path = if path.starts_with('/') {
            path.to_owned()
        } else if path.is_empty() {
            return None;
        } else {
            let directory = &base.path[..=base.path.rfind('/')?];
            format!("{directory}{path}")
        };
        if !valid_path(&path) {
            return None;
        }
        Some(Url {
            scheme: base.scheme.clone(),
            host: base.host.clone(),
            port: base.port,
            path,
            query,
        })
    }

    impl Url {
        pub fn href(&self) -> String {
            let port = self.port.map(|port| format!(":{port}")).unwrap_or_default();
            let query = self.query.as_ref().map(|query| format!("?{query}")).unwrap_or_default();
            format!("{}://{}{port}{}{query}", self.scheme, self.host, self.path)
        }

        /// `url.protocol = "<scheme>:"` between special schemes: the port is dropped when it is the new default.
        pub fn set_scheme(&mut self, scheme: &str) {
            self.scheme = scheme.to_owned();
            if self.port == Some(default_port(scheme)) {
                self.port = None;
            }
        }

        /// `url.searchParams.set(name, value)`: the query's list (no percent sequence: the subset), the first pair of
        /// that name given the value and the others removed (or the pair appended), the list serialized back.
        pub fn search_set(&mut self, name: &str, value: &str) -> Option<()> {
            let query = self.query.clone().unwrap_or_default();
            if query.contains('%') {
                return None;
            }
            let mut pairs: Vec<(String, String)> = query
                .split('&')
                .filter(|pair| !pair.is_empty())
                .map(|pair| {
                    let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                    (name.replace('+', " "), value.replace('+', " "))
                })
                .collect();
            match pairs.iter().position(|(known, _)| known == name) {
                Some(at) => {
                    pairs[at].1 = value.to_owned();
                    let mut seen = false;
                    pairs.retain(|(known, _)| {
                        if known != name {
                            return true;
                        }
                        let keep = !seen;
                        seen = true;
                        keep
                    });
                }
                None => pairs.push((name.to_owned(), value.to_owned())),
            }
            let serialized = pairs
                .iter()
                .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
                .collect::<Vec<_>>()
                .join("&");
            self.query = if serialized.is_empty() { None } else { Some(serialized) };
            Some(())
        }
    }

    /// The application/x-www-form-urlencoded byte serializer.
    fn encode(text: &str) -> String {
        let mut out = String::new();
        for byte in text.as_bytes() {
            match *byte {
                b' ' => out.push('+'),
                b'*' | b'-' | b'.' | b'_' => out.push(char::from(*byte)),
                byte if byte.is_ascii_alphanumeric() => out.push(char::from(byte)),
                byte => out.push_str(&format!("%{byte:02X}")),
            }
        }
        out
    }
}

/// `new URL(input, base?)` in the subset, or the case halts.
fn parse_url(ctx: &mut Ctx<'_>, input: &str, base: Option<&str>) -> Js<url::Url> {
    let base = match base {
        Some(base) => match url::parse(base, None) {
            Some(parsed) => Some(parsed),
            None => return Err(ctx.refuse(format!("a URL base outside the Rust engine's subset ({base})"))),
        },
        None => None,
    };
    match url::parse(input, base.as_ref()) {
        Some(parsed) => Ok(parsed),
        None => Err(ctx.refuse(format!("a URL outside the Rust engine's subset ({input})"))),
    }
}

/// `ABSOLUTE_URL_PATTERN.test(text)`: `/^[a-zA-Z][a-zA-Z\d+\-.]*:\/\//`.
fn absolute_url(text: &str) -> bool {
    let mut chars = text.char_indices();
    let Some((_, first)) = chars.next() else { return false };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    for (at, c) in chars {
        if c == ':' {
            return text[at + 1..].starts_with("//");
        }
        if !(c.is_ascii_alphanumeric() || "+-.".contains(c)) {
            return false;
        }
    }
    false
}

/// `resolveAbsoluteUrl(candidate)`.
fn resolve_absolute_url(ctx: &mut Ctx<'_>, candidate: &Value) -> Js<String> {
    let normalized = match candidate {
        Value::String(text) if !crate::js::string::trim(text).is_empty() => String::from_utf16_lossy(crate::js::string::trim(text)),
        _ => "/api".to_owned(),
    };
    if absolute_url(&normalized) {
        return Ok(normalized);
    }
    if !ctx.global_defined("window")? {
        return Ok(normalized);
    }
    let window = ctx.global("window")?;
    let location = ctx.member(&window, "location", "window.location")?;
    let href = if location.is_nullish() {
        Value::Undefined
    } else {
        ctx.member(&location, "href", "window.location.href")?
    };
    let reference = if truthy(&href) {
        href
    } else {
        let window = ctx.global("window")?;
        let location = ctx.member(&window, "location", "window.location")?;
        if location.is_nullish() {
            Value::Undefined
        } else {
            ctx.member(&location, "origin", "window.location.origin")?
        }
    };
    if !truthy(&reference) {
        return Ok(normalized);
    }
    let reference = String::from_utf16_lossy(&to_string(&reference)?);
    Ok(parse_url(ctx, &normalized, Some(&reference))?.href())
}

/// `toWebSocketUrl(candidate)`.
fn to_web_socket_url(ctx: &mut Ctx<'_>, candidate: &str) -> Js<String> {
    let absolute = resolve_absolute_url(ctx, &Value::str(candidate))?;
    let mut parsed = parse_url(ctx, &absolute, None)?;
    let scheme = if plant::on("ep-ws-url-keeps-http") {
        parsed.scheme.clone()
    } else if parsed.scheme == "https" {
        "wss".to_owned()
    } else {
        "ws".to_owned()
    };
    parsed.set_scheme(&scheme);
    Ok(parsed.href())
}

/// `buildGlobalEventWsUrl(lastEventId, replayUnanchored)`.
fn build_global_event_ws_url(ctx: &mut Ctx<'_>, last_event_id: &Value, replay_unanchored: bool) -> Js<String> {
    let mut base_url = Value::str("/api");
    let tried = (|ctx: &mut Ctx<'_>, base_url: &mut Value| -> Js<()> {
        let client = ctx.port_object("opencodeClient")?;
        let get_base_url = ctx.member(&client, "getBaseUrl", "client.getBaseUrl")?;
        if type_of(&get_base_url) == "function" {
            let get_base_url = ctx.member(&client, "getBaseUrl", "client.getBaseUrl")?;
            *base_url = ctx.call(&get_base_url, &[], "client.getBaseUrl")?;
        }
        Ok(())
    })(ctx, &mut base_url);
    if let Err(thrown) = tried {
        caught(ctx, thrown)?;
        base_url = Value::str("/api");
    }
    let Value::String(base_text) = &base_url else {
        return Err(ctx.refuse("a base URL that is no string, which no recorded case gives".into()));
    };
    let base_text = String::from_utf16_lossy(base_text);
    let normalized_base = if base_text.ends_with('/') { base_text } else { format!("{base_text}/") };
    let resolved = resolve_absolute_url(ctx, &Value::str(&normalized_base))?;
    let mut http_url = parse_url(ctx, "global/event/ws", Some(&resolved))?;
    let client_id = String::from_utf16_lossy(&to_string(&ctx.port_data("retentionClientID")?)?);
    let set = |ctx: &mut Ctx<'_>, http_url: &mut url::Url, name: &str, value: &str| -> Js<()> {
        match http_url.search_set(name, value) {
            Some(()) => Ok(()),
            None => Err(ctx.refuse("a query outside the Rust engine's URL subset".into())),
        }
    };
    set(ctx, &mut http_url, "clientID", &client_id)?;
    set(ctx, &mut http_url, "events", DEVRYAN_EVENT_DIALECT)?;
    if non_empty(last_event_id) && !plant::on("ep-ws-last-event-id-dropped") {
        let id = text(last_event_id).unwrap_or_default();
        set(ctx, &mut http_url, "lastEventId", &id)?;
    } else if replay_unanchored {
        set(ctx, &mut http_url, "replayUnanchored", "1")?;
    }
    to_web_socket_url(ctx, &http_url.href())
}

// ------------------------------------------------------------------ the pipeline's functions

fn set_subscription_ready(ctx: &mut Ctx<'_>, p: &P, ready: bool) -> Js<()> {
    let changed = p.state.borrow().subscription_ready != ready;
    if changed {
        opt_call(ctx, &p.on_subscription_ready.clone(), &[Value::Bool(ready)], "onSubscriptionReady")?;
    }
    {
        let mut st = p.st();
        st.subscription_ready = ready;
        if ready {
            st.had_subscription_ready = true;
        }
    }
    let mut at = 0;
    loop {
        let next = p.state.borrow().subscription_waiters.next_from(at);
        let Some((index, wake, ())) = next else { break };
        at = index + 1;
        ctx.call(&wake, &[], "wake")?;
    }
    Ok(())
}

fn remember_directory_flush(p: &P, directory: &Value, timestamp: Value) {
    let mut st = p.st();
    st.recent_directory_flushes.delete(directory);
    st.recent_directory_flushes.set(directory.clone(), timestamp);
    while st.recent_directory_flushes.size() > RECENT_DIRECTORY_FLUSH_LIMIT {
        let Some((_, oldest, _)) = st.recent_directory_flushes.next_from(0) else {
            break;
        };
        if !is_string(&oldest) {
            break;
        }
        st.recent_directory_flushes.delete(&oldest);
    }
}

fn get_or_create_dir(p: &P, directory: &Value) -> Rc<Dir> {
    if let Some(known) = p.state.borrow().directories.get(directory) {
        return known;
    }
    let last = p.state.borrow().recent_directory_flushes.get(directory).unwrap_or(Value::Number(0.0));
    let last = if last.is_nullish() { Value::Number(0.0) } else { last };
    let made = Rc::new(Dir {
        queue: RefCell::new(Obj::array(Vec::new())),
        buffer: RefCell::new(Obj::array(Vec::new())),
        coalesced: RefCell::new(Ordered::new()),
        timer: RefCell::new(Value::Undefined),
        last: RefCell::new(last),
    });
    p.st().directories.set(directory.clone(), made.clone());
    made
}

fn part_updated_key(message: &Value, part: &Value) -> Js<Value> {
    Ok(join(&[&s("message.part.updated:"), &template(message)?, &s(":"), &template(part)?]))
}

/// `key(payload)`: the coalescing key, or `undefined`.
fn coalescing_key(ctx: &mut Ctx<'_>, payload: &Value) -> Js<Option<Value>> {
    let ty = ctx.member(payload, "type", "payload.type")?;
    if is(&ty, "session.status") {
        let props = ctx.member(payload, "properties", "payload.properties")?;
        let session = ctx.member(&props, "sessionID", "props.sessionID")?;
        return Ok(Some(join(&[&s("session.status:"), &template(&session)?])));
    }
    if is(&ty, "lsp.updated") {
        return Ok(Some(Value::str("lsp.updated")));
    }
    if is(&ty, "message.part.delta") {
        let props = ctx.member(payload, "properties", "payload.properties")?;
        let message = template(&ctx.member(&props, "messageID", "props.messageID")?)?;
        let part = template(&ctx.member(&props, "partID", "props.partID")?)?;
        let field = template(&ctx.member(&props, "field", "props.field")?)?;
        return Ok(Some(join(&[&s("message.part.delta:"), &message, &s(":"), &part, &s(":"), &field])));
    }
    if is(&ty, "message.part.updated") {
        let props = ctx.member(payload, "properties", "payload.properties")?;
        let part = ctx.member(&props, "part", "props.part")?;
        if !part.is_nullish() {
            let message = ctx.member(&part, "messageID", "part.messageID")?;
            if truthy(&message) {
                let id = ctx.member(&part, "id", "part.id")?;
                if truthy(&id) {
                    let message = ctx.member(&part, "messageID", "part.messageID")?;
                    let id = ctx.member(&part, "id", "part.id")?;
                    return Ok(Some(part_updated_key(&message, &id)?));
                }
            }
        }
    }
    Ok(None)
}

fn invalidate_part_updated_after_delta(ctx: &mut Ctx<'_>, dir: &Dir, payload: &Value) -> Js<()> {
    if !is(&ctx.member(payload, "type", "payload.type")?, "message.part.delta") {
        return Ok(());
    }
    let props = ctx.member(payload, "properties", "payload.properties")?;
    let message = ctx.member(&props, "messageID", "props.messageID")?;
    if !truthy(&message) {
        return Ok(());
    }
    let part = ctx.member(&props, "partID", "props.partID")?;
    if !truthy(&part) {
        return Ok(());
    }
    let message = ctx.member(&props, "messageID", "props.messageID")?;
    let part = ctx.member(&props, "partID", "props.partID")?;
    let key = part_updated_key(&message, &part)?;
    if !plant::on("ep-delta-keeps-part-slot") {
        dir.coalesced.borrow_mut().delete(&key);
    }
    Ok(())
}

fn invalidate_delta_after_part_updated(ctx: &mut Ctx<'_>, dir: &Dir, payload: &Value) -> Js<()> {
    if !is(&ctx.member(payload, "type", "payload.type")?, "message.part.updated") {
        return Ok(());
    }
    let properties = ctx.member(payload, "properties", "payload.properties")?;
    let part = ctx.member(&properties, "part", "payload.properties.part")?;
    if part.is_nullish() || !truthy(&ctx.member(&part, "messageID", "part.messageID")?) || !truthy(&ctx.member(&part, "id", "part.id")?) {
        return Ok(());
    }
    if plant::on("ep-part-keeps-delta-slot") {
        return Ok(());
    }
    let message = template(&ctx.member(&part, "messageID", "part.messageID")?)?;
    let id = template(&ctx.member(&part, "id", "part.id")?)?;
    let prefix = crate::js::string::concat(&[&s("message.part.delta:"), &message, &s(":"), &id, &s(":")]);
    let mut at = 0;
    loop {
        let next = dir.coalesced.borrow().next_from(at);
        let Some((index, key, _)) = next else { break };
        at = index + 1;
        if matches!(&key, Value::String(text) if text.starts_with(&prefix)) {
            dir.coalesced.borrow_mut().delete(&key);
        }
    }
    Ok(())
}

fn array_len(array: &Obj) -> f64 {
    f64::from(array.array_len().unwrap_or(0))
}

fn set_len_zero(array: &Obj) {
    array.set_elements(Vec::new());
}

fn flush_dir(ctx: &mut Ctx<'_>, p: &P, directory: &Value) -> Js<()> {
    let Some(dir) = p.state.borrow().directories.get(directory) else {
        return Ok(());
    };
    let timer = dir.timer.borrow().clone();
    if truthy(&timer) {
        ctx.clear_timer(&timer)?;
        *dir.timer.borrow_mut() = Value::Undefined;
    }
    if array_len(&dir.queue.borrow()) == 0.0 {
        p.st().directories.delete(directory);
        return Ok(());
    }
    let events = dir.queue.borrow().clone();
    let buffer = dir.buffer.borrow().clone();
    *dir.queue.borrow_mut() = buffer;
    *dir.buffer.borrow_mut() = events.clone();
    set_len_zero(&dir.queue.borrow());
    dir.coalesced.borrow_mut().clear();
    let now = ctx.date_now()?;
    *dir.last.borrow_mut() = now.clone();
    remember_directory_flush(p, directory, now);
    let count = Value::Number(array_len(&events));
    let sync_debug = ctx.port_object("syncDebug")?;
    let pipeline = ctx.member(&sync_debug, "pipeline", "syncDebug.pipeline")?;
    call_member(ctx, &pipeline, "flush", std::slice::from_ref(&count), "syncDebug.pipeline.flush")?;
    ctx.port("responsivenessPerfCount", &[Value::str("event_pipeline.flush_count")])?;
    ctx.port("responsivenessPerfObserve", &[Value::str("event_pipeline.flush_size"), count])?;
    let started_at = now_ms(ctx)?;
    if truthy(&p.on_batch) && !plant::on("ep-batch-ignored") {
        ctx.call(&p.on_batch.clone(), &[directory.clone(), Value::Object(events.clone())], "onBatch")?;
    } else {
        // `for (const payload of events)`: the array iterator reads the length and the element at each turn.
        let mut at = 0u32;
        while f64::from(at) < array_len(&events) {
            let payload = events.borrow_elements_get(at);
            at += 1;
            ctx.call(&p.on_event.clone(), &[directory.clone(), payload], "onEvent")?;
        }
    }
    let elapsed = now_ms(ctx)? - started_at;
    ctx.port("responsivenessPerfObserve", &[Value::str("event_pipeline.flush_ms"), Value::Number(elapsed)])?;
    set_len_zero(&dir.buffer.borrow());
    let empty = array_len(&dir.queue.borrow()) == 0.0;
    let idle = !truthy(&dir.timer.borrow());
    let same = p.state.borrow().directories.get(directory).is_some_and(|known| Rc::ptr_eq(&known, &dir));
    if empty && idle && same && !plant::on("ep-flushed-dir-kept") {
        p.st().directories.delete(directory);
    }
    Ok(())
}

trait ElementGet {
    fn borrow_elements_get(&self, at: u32) -> Value;
}

impl ElementGet for Obj {
    fn borrow_elements_get(&self, at: u32) -> Value {
        match &self.borrow().kind {
            Kind::Array { elements, .. } => elements.get(at).cloned().unwrap_or(Value::Undefined),
            _ => Value::Undefined,
        }
    }
}

fn flush_all(ctx: &mut Ctx<'_>, p: &P) -> Js<()> {
    let mut at = 0;
    loop {
        let next = p.state.borrow().directories.next_from(at);
        let Some((index, directory, _)) = next else { break };
        at = index + 1;
        flush_dir(ctx, p, &directory)?;
    }
    Ok(())
}

fn schedule_dir(ctx: &mut Ctx<'_>, p: &P, directory: &Value, streaming: bool) -> Js<()> {
    let dir = get_or_create_dir(p, directory);
    let timer = dir.timer.borrow().clone();
    if truthy(&timer) {
        if !streaming {
            return Ok(());
        }
        ctx.clear_timer(&timer)?;
        *dir.timer.borrow_mut() = Value::Undefined;
    }
    let elapsed = date_now(ctx)? - to_number(&dir.last.borrow());
    let now = date_now(ctx)?;
    let backpressure = less_than(&Value::Number(now), &p.state.borrow().backpressure_until.clone())?;
    let frame = if backpressure && !plant::on("ep-backpressure-ignored") {
        BACKPRESSURE_FLUSH_FRAME_MS
    } else if streaming {
        STREAMING_FLUSH_FRAME_MS
    } else {
        FLUSH_FRAME_MS
    };
    let (pipe, target) = (p.clone(), directory.clone());
    let callback = closure("", move |ctx, _| {
        flush_dir(ctx, &pipe, &target)?;
        Ok(Value::Undefined)
    });
    let delay = math_max(0.0, frame - elapsed);
    let handle = ctx.set_timer(&callback, &[], &Value::Number(delay), false)?;
    *dir.timer.borrow_mut() = handle;
    Ok(())
}

fn release_directory(ctx: &mut Ctx<'_>, p: &P, directory: &Value) -> Js<bool> {
    let released_recent = p.st().recent_directory_flushes.delete(directory);
    let Some(dir) = p.state.borrow().directories.get(directory) else {
        return Ok(released_recent);
    };
    let timer = dir.timer.borrow().clone();
    if truthy(&timer) {
        ctx.clear_timer(&timer)?;
        *dir.timer.borrow_mut() = Value::Undefined;
    }
    set_len_zero(&dir.queue.borrow());
    set_len_zero(&dir.buffer.borrow());
    dir.coalesced.borrow_mut().clear();
    if !plant::on("ep-release-keeps-queue") {
        p.st().directories.delete(directory);
    }
    Ok(true)
}

/// `wait(ms)`: `new Promise(resolve => setTimeout(resolve, ms))`.
fn wait(ctx: &mut Ctx<'_>, ms: f64) -> Js<Obj> {
    promise::construct(ctx, move |ctx, resolve, _| {
        ctx.set_timer(&resolve, &[], &Value::Number(ms), false)?;
        Ok(())
    })
}

fn wait_for_retry_delay(ctx: &mut Ctx<'_>, ms: Value, signal: Obj) -> Js<Obj> {
    promise::construct(ctx, move |ctx, resolve, _| {
        let ms_number = to_number(&ms);
        if ms_number <= 0.0 && !is_browser_offline(ctx)? && !is_document_hidden(ctx)? {
            ctx.call(&resolve, &[], "resolve")?;
            return Ok(());
        }
        let timer: Rc<RefCell<Value>> = Rc::new(RefCell::new(Value::Undefined));
        let settled = Rc::new(Cell::new(false));
        let handle_visibility: Rc<RefCell<Value>> = Rc::new(RefCell::new(Value::Undefined));
        let finish_slot: Rc<RefCell<Value>> = Rc::new(RefCell::new(Value::Undefined));
        let finish = {
            let (timer, settled, handle_visibility, finish_slot, signal, resolve) = (
                timer.clone(),
                settled.clone(),
                handle_visibility.clone(),
                finish_slot.clone(),
                signal.clone(),
                resolve.clone(),
            );
            closure("finish", move |ctx, _| {
                if settled.get() {
                    return Ok(Value::Undefined);
                }
                settled.set(true);
                let handle = timer.borrow().clone();
                if truthy(&handle) {
                    ctx.clear_timer(&handle)?;
                    *timer.borrow_mut() = Value::Undefined;
                }
                let this = finish_slot.borrow().clone();
                signal::remove_listener(&signal, &this);
                global_call(ctx, "window", "removeEventListener", &[Value::str("online"), this.clone()])?;
                let visibility = handle_visibility.borrow().clone();
                global_call(ctx, "document", "removeEventListener", &[Value::str("visibilitychange"), visibility])?;
                ctx.call(&resolve, &[], "resolve")?;
                Ok(Value::Undefined)
            })
        };
        *finish_slot.borrow_mut() = finish.clone();
        let visibility = {
            let finish = finish.clone();
            closure("handleVisibility", move |ctx, _| {
                if !is_document_hidden(ctx)? {
                    ctx.call(&finish, &[], "finish")?;
                }
                Ok(Value::Undefined)
            })
        };
        *handle_visibility.borrow_mut() = visibility.clone();
        if signal::aborted(&signal) {
            ctx.call(&finish, &[], "finish")?;
            return Ok(());
        }
        signal::add_listener(&signal, finish.clone(), true);
        global_call(ctx, "window", "addEventListener", &[Value::str("online"), finish.clone()])?;
        global_call(ctx, "document", "addEventListener", &[Value::str("visibilitychange"), visibility])?;
        if !is_browser_offline(ctx)? && !is_document_hidden(ctx)? && less_than(&Value::Number(0.0), &ms)? {
            let handle = ctx.set_timer(&finish, &[], &ms, false)?;
            *timer.borrow_mut() = handle;
        }
        Ok(())
    })
}

fn notify_disconnected(ctx: &mut Ctx<'_>, p: &P, reason: Value) -> Js<()> {
    set_subscription_ready(ctx, p, false)?;
    if p.state.borrow().disconnected && !plant::on("ep-disconnect-repeated") {
        return Ok(());
    }
    p.st().disconnected = true;
    ctx.port("responsivenessPerfCount", &[Value::str("event_pipeline.disconnect")])?;
    opt_call(ctx, &p.on_disconnect.clone(), &[reason], "onDisconnect")?;
    Ok(())
}

fn mark_connected(ctx: &mut Ctx<'_>, p: &P) -> Js<()> {
    if plant::on("ep-reconnect-before-retention") {
        // The planted difference: onReconnect is told before the retention signal (two port effects swapped).
        opt_call(ctx, &p.on_reconnect.clone(), &[], "onReconnect")?;
    }
    ctx.port("retentionConnectionChanged", &[])?;
    {
        let mut st = p.st();
        st.disconnected = false;
        st.consecutive_failures = 0.0;
        st.backoff_ms = p.reconnect_delay_ms.clone();
    }
    if !plant::on("ep-reconnect-unreported") && !plant::on("ep-reconnect-before-retention") {
        opt_call(ctx, &p.on_reconnect.clone(), &[], "onReconnect")?;
    }
    let window = ctx.global("window")?;
    if !window.is_nullish() {
        let dispatch = ctx.member(&window, "dispatchEvent", "globalThis.window.dispatchEvent")?;
        let event = Value::Object(Obj::new(
            Kind::Leaf(Rc::new(EventLeaf(s("devryan:primary-recovery-reconnect")))),
            Props::default(),
        ));
        ctx.call(&dispatch, &[event], "globalThis.window.dispatchEvent")?;
    }
    Ok(())
}

fn enqueue_event(ctx: &mut Ctx<'_>, p: &P, directory: Value, payload: Value) -> Js<()> {
    ctx.port("responsivenessPerfCount", &[Value::str("event_pipeline.enqueue_count")])?;
    let normalized = normalize_incoming_event(ctx, &payload)?;
    let normalized_type = ctx.member(&normalized, "type", "normalizedPayload.type")?;
    let route = |ctx: &mut Ctx<'_>, p: &P| -> Js {
        let routed = opt_call(ctx, &p.route_directory.clone(), &[directory.clone(), normalized.clone()], "routeDirectory")?;
        Ok(if truthy(&routed) { routed } else { directory.clone() })
    };
    if is(&normalized_type, "session.changes.updated") {
        let properties = match &normalized {
            Value::Object(object) if has_property(object, &s("properties")) => ctx.member(&normalized, "properties", "normalizedPayload.properties")?,
            Value::Object(_) => Value::Null,
            _ => return Err(error("TypeError", "client-engine: cannot use 'in' to search for 'properties' in a primitive")),
        };
        let session_id = if truthy(&properties) && object_like(&properties) && has(&properties, "sessionID") {
            let id = ctx.member(&properties, "sessionID", "properties.sessionID")?;
            if is_string(&id) {
                ctx.member(&properties, "sessionID", "properties.sessionID")?
            } else {
                Value::Undefined
            }
        } else {
            Value::Undefined
        };
        let session_events = ctx.port_object("sessionEvents")?;
        let request = ctx.member(&session_events, "requestGitRefresh", "sessionEvents.requestGitRefresh")?;
        let target = route(ctx, p)?;
        let argument = record(&[("directory", target), ("sessionChanges", Value::Bool(true)), ("sessionID", session_id)]);
        ctx.call(&request, &[argument], "sessionEvents.requestGitRefresh")?;
        return Ok(());
    }
    if is(&normalized_type, "devryan:primary-recovery") {
        let properties = ctx.member(&normalized, "properties", "data.properties")?;
        let session = if properties.is_nullish() {
            Value::Undefined
        } else {
            ctx.member(&properties, "sessionID", "data.properties.sessionID")?
        };
        if is_string(&session) {
            let store = ctx.port_function("usePrimaryRecoveryStore")?;
            let get_state = ctx.member(&store, "getState", "usePrimaryRecoveryStore.getState")?;
            let state = ctx.call(&get_state, &[], "usePrimaryRecoveryStore.getState")?;
            let accept = ctx.member(&state, "accept", "usePrimaryRecoveryStore.getState().accept")?;
            let properties = ctx.member(&normalized, "properties", "data.properties")?;
            let session = ctx.member(&properties, "sessionID", "data.properties.sessionID")?;
            let properties = ctx.member(&normalized, "properties", "data.properties")?;
            let recovery = if properties.is_nullish() {
                Value::Undefined
            } else {
                ctx.member(&properties, "recovery", "data.properties.recovery")?
            };
            ctx.call(&accept, &[session, recovery], "accept")?;
        }
        return Ok(());
    }
    if ["devryan:managed-task", "devryan:managed-task-removed", "devryan:managed-orchestration-warning"]
        .iter()
        .any(|ty| is(&normalized_type, ty))
    {
        opt_call(
            ctx,
            &p.on_managed_orchestration_event.clone(),
            std::slice::from_ref(&normalized),
            "onManagedOrchestrationEvent",
        )?;
        return Ok(());
    }
    if is(&normalized_type, "devryan:integration") {
        opt_call(
            ctx,
            &p.on_integration_event.clone(),
            &[directory.clone(), normalized.clone()],
            "onIntegrationEvent",
        )?;
        return Ok(());
    }
    if is(&normalized_type, "devryan:provider-catalog") {
        opt_call(
            ctx,
            &p.on_provider_catalog_event.clone(),
            &[directory.clone(), normalized.clone()],
            "onProviderCatalogEvent",
        )?;
        return Ok(());
    }
    if is(&normalized_type, "devryan:notification") {
        opt_call(
            ctx,
            &p.on_user_notification_event.clone(),
            std::slice::from_ref(&normalized),
            "onUserNotificationEvent",
        )?;
        return Ok(());
    }
    let routed = route(ctx, p)?;
    let target = renderer_timing_target(ctx, &normalized)?;
    if let Some((session_id, message_id)) = target
        && (truthy(&session_id) || truthy(&message_id))
        && !plant::on("ep-timing-mark-skipped")
    {
        let runtime = renderer_runtime_label(ctx)?;
        let transport = p.state.borrow().active_transport;
        let visibility = visibility_state(ctx)?;
        let metadata = record(&[
            ("runtime", Value::str(runtime)),
            ("transport", Value::str(transport)),
            ("visibilityState", visibility),
        ]);
        let mark = record(&[
            ("sessionId", session_id),
            ("assistantMessageId", message_id),
            ("mark", Value::str("renderer_event_received")),
            ("directory", routed.clone()),
            ("metadata", metadata),
        ]);
        ctx.port("postRendererTurnTimingMark", &[mark])?;
    }
    let dir = get_or_create_dir(p, &routed);
    invalidate_part_updated_after_delta(ctx, &dir, &normalized)?;
    invalidate_delta_after_part_updated(ctx, &dir, &normalized)?;
    let key = coalescing_key(ctx, &normalized)?;
    if let Some(key) = key.filter(|_| !plant::on("ep-coalescing-off")) {
        let slot = dir.coalesced.borrow().get(&key);
        if let Some(slot) = slot {
            let queue = dir.queue.borrow().clone();
            let index = to_number(&slot) as u32;
            let ty = ctx.member(&normalized, "type", "normalizedPayload.type")?;
            if is(&ty, "message.part.delta") {
                let previous = queue.borrow_elements_get(index);
                let incoming = ctx.member(&normalized, "properties", "normalizedPayload.properties")?;
                let merged = spread(&normalized);
                let properties = spread(&ctx.member(&normalized, "properties", "normalizedPayload.properties")?);
                let field = ctx.member(&incoming, "field", "inc.field")?;
                let field = if is_string(&field) { field } else { Value::str("") };
                let previous_properties = ctx.member(&previous, "properties", "prev.properties")?;
                let previous_delta = ctx.member(&previous_properties, "delta", "prev.properties.delta")?;
                let incoming_delta = ctx.member(&incoming, "delta", "inc.delta")?;
                let delta = coalesce_part_delta_value(ctx, &field, &previous_delta, &incoming_delta)?;
                crate::js::set(&properties, s("delta"), delta);
                crate::js::set(&merged, s("properties"), Value::Object(properties));
                crate::js::set(&queue, s(&index.to_string()), Value::Object(merged));
            } else {
                crate::js::set(&queue, s(&index.to_string()), normalized.clone());
            }
            let sync_debug = ctx.port_object("syncDebug")?;
            let pipeline = ctx.member(&sync_debug, "pipeline", "syncDebug.pipeline")?;
            let ty = ctx.member(&normalized, "type", "normalizedPayload.type")?;
            call_member(ctx, &pipeline, "coalesced", &[ty, key.clone()], "syncDebug.pipeline.coalesced")?;
            let depth = array_len(&dir.queue.borrow());
            ctx.port("responsivenessPerfObserve", &[Value::str("event_pipeline.queue_depth"), Value::Number(depth)])?;
            let streaming = is_streaming_part_event(ctx, &normalized)?;
            if streaming && array_len(&dir.queue.borrow()) >= STREAMING_FLUSH_QUEUE_DEPTH {
                return flush_dir(ctx, p, &routed);
            }
            return schedule_dir(ctx, p, &routed, streaming);
        }
        let length = array_len(&dir.queue.borrow());
        dir.coalesced.borrow_mut().set(key, Value::Number(length));
    }
    {
        let queue = dir.queue.borrow().clone();
        let mut items = match queue.elements() {
            Some(Ok(items)) => items,
            _ => return Err(ctx.refuse("a directory queue the engine cannot visit".into())),
        };
        items.push(normalized.clone());
        queue.set_elements(items);
    }
    let depth = array_len(&dir.queue.borrow());
    ctx.port("responsivenessPerfObserve", &[Value::str("event_pipeline.queue_depth"), Value::Number(depth)])?;
    let streaming = is_streaming_part_event(ctx, &normalized)?;
    let limit = if plant::on("ep-streaming-depth-nine") {
        9.0
    } else {
        STREAMING_FLUSH_QUEUE_DEPTH
    };
    if streaming && array_len(&dir.queue.borrow()) >= limit {
        return flush_dir(ctx, p, &routed);
    }
    schedule_dir(ctx, p, &routed, streaming)
}

fn reset_heartbeat(ctx: &mut Ctx<'_>, p: &P) -> Js<()> {
    let now = ctx.date_now()?;
    p.st().last_event_at = now;
    let heartbeat = p.state.borrow().heartbeat.clone();
    if truthy(&heartbeat) && !plant::on("ep-heartbeat-not-cleared") {
        ctx.clear_timer(&heartbeat)?;
    }
    let pipe = p.clone();
    let callback = closure("", move |ctx, _| {
        let transport = pipe.state.borrow().active_transport;
        pipe.st().attempt_abort_reason = Value::String(s(&format!("{transport}_heartbeat_timeout")));
        abort_attempt(ctx, &pipe)?;
        Ok(Value::Undefined)
    });
    let handle = ctx.set_timer(&callback, &[], &p.heartbeat_timeout_ms.clone(), false)?;
    p.st().heartbeat = handle;
    Ok(())
}

fn clear_heartbeat(ctx: &mut Ctx<'_>, p: &P) -> Js<()> {
    let heartbeat = p.state.borrow().heartbeat.clone();
    if !truthy(&heartbeat) {
        return Ok(());
    }
    ctx.clear_timer(&heartbeat)?;
    p.st().heartbeat = Value::Undefined;
    Ok(())
}

/// `attempt?.abort()`.
fn abort_attempt(ctx: &mut Ctx<'_>, p: &P) -> Js<()> {
    let attempt = p.state.borrow().attempt.clone();
    if let Some(attempt) = attempt {
        signal::abort(ctx, &attempt, Value::Undefined)?;
    }
    Ok(())
}

// ------------------------------------------------------------------ the SSE attempt

/// `runSseAttempt(signal)`: an async function (one task).
fn run_sse_attempt(ctx: &mut Ctx<'_>, p: &P, attempt_signal: &Obj) -> Js<Obj> {
    let (pipe, signal_obj) = (p.clone(), attempt_signal.clone());
    promise::async_call(ctx, move |ctx, task| {
        let connected = Rc::new(Cell::new(false));
        let global = ctx.member(&pipe.sdk.clone(), "global", "sdk.global")?;
        let event = ctx.member(&global, "event", "sdk.global.event")?;
        let (had_ready, last_event_id) = {
            let st = pipe.state.borrow();
            (st.had_subscription_ready, st.last_event_id.clone())
        };
        let client_id = ctx.port_data("retentionClientID")?;
        let mut members: Vec<(&str, Value)> = vec![
            ("X-DevRyan-Events", Value::str(DEVRYAN_EVENT_DIALECT)),
            ("X-DevRyan-Subscription-Ready", Value::str("1")),
            ("X-DevRyan-Replay-Gap", Value::str("1")),
            ("X-DevRyan-Client-ID", client_id),
        ];
        if had_ready && !truthy(&last_event_id) {
            members.push(("X-DevRyan-Replay-Unanchored", Value::str("1")));
        }
        if non_empty(&last_event_id) && !plant::on("ep-sse-last-event-id-dropped") {
            members.push(("Last-Event-ID", last_event_id));
        }
        let headers = record(&members);
        let on_sse_event = {
            let (pipe, signal_obj, connected) = (pipe.clone(), signal_obj.clone(), connected.clone());
            closure("onSseEvent", move |ctx, args| {
                on_sse_event(ctx, &pipe, &signal_obj, &connected, &arg(args, 0))?;
                Ok(Value::Undefined)
            })
        };
        let on_sse_error = {
            let (pipe, signal_obj) = (pipe.clone(), signal_obj.clone());
            closure("onSseError", move |ctx, args| {
                on_sse_error(ctx, &pipe, &signal_obj, &arg(args, 0))?;
                Ok(Value::Undefined)
            })
        };
        let options = record(&[
            ("signal", Value::Object(signal_obj.clone())),
            ("headers", headers),
            ("onSseEvent", on_sse_event),
            ("onSseError", on_sse_error),
        ]);
        let events = ctx.call(&event, &[options], "sdk.global.event")?;
        let (pipe, task_on) = (pipe.clone(), task.clone());
        promise::await_value(ctx, task, events, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let events = outcome?;
            stream_events(ctx, &pipe, &task_on, &connected, &events)
        })
    })
}

fn mark_sse_connected(ctx: &mut Ctx<'_>, p: &P, connected: &Cell<bool>) -> Js<()> {
    if connected.get() {
        return Ok(());
    }
    connected.set(true);
    mark_connected(ctx, p)
}

fn on_sse_event(ctx: &mut Ctx<'_>, p: &P, signal_obj: &Obj, connected: &Rc<Cell<bool>>, event: &Value) -> Js<()> {
    if signal::aborted(signal_obj) {
        return Ok(());
    }
    let name = ctx.member(event, "event", "event.event")?;
    if is(&name, "devryan.subscription-ready") {
        let data = ctx.member(event, "data", "event.data")?;
        let ready = truthy(&data)
            && object_like(&data)
            && has(&data, "type")
            && is(&ctx.member(&data, "type", "data.type")?, "ready")
            && has(&data, "scope")
            && is(&ctx.member(&data, "scope", "data.scope")?, "global");
        if ready {
            if connected.get() && !p.state.borrow().subscription_ready {
                mark_connected(ctx, p)?;
            } else {
                mark_sse_connected(ctx, p, connected)?;
            }
            set_subscription_ready(ctx, p, true)?;
            reset_heartbeat(ctx, p)?;
        }
        return Ok(());
    }
    mark_sse_connected(ctx, p, connected)?;
    reset_heartbeat(ctx, p)?;
    if is(&ctx.member(event, "event", "event.event")?, "devryan.replay-gap") && !plant::on("ep-replay-gap-ignored") {
        opt_call(ctx, &p.on_replay_gap.clone(), &[], "onReplayGap")?;
        return Ok(());
    }
    let id = ctx.member(event, "id", "event.id")?;
    if non_empty(&id) {
        let id = ctx.member(event, "id", "event.id")?;
        p.st().last_event_id = id;
    }
    Ok(())
}

fn on_sse_error(ctx: &mut Ctx<'_>, p: &P, signal_obj: &Obj, error: &Value) -> Js<()> {
    if signal::aborted(signal_obj) && !plant::on("ep-sse-error-after-abort") {
        return Ok(());
    }
    set_subscription_ready(ctx, p, false)?;
    if is_abort_error(ctx, error)? {
        return Ok(());
    }
    notify_disconnected(ctx, p, Value::str("sse_error"))?;
    if p.state.borrow().stream_error_logged {
        return Ok(());
    }
    p.st().stream_error_logged = true;
    // console.error("[event-pipeline] SSE stream error", error): no observable of the recording's.
    Ok(())
}

/// After `await sdk.global.event(...)`: `let yielded = Date.now()`, `resetHeartbeat()`, and `for await (const event of
/// events.stream)`: GetIterator (`Symbol.asyncIterator`, its call, `next` read once), then the loop.
fn stream_events(ctx: &mut Ctx<'_>, p: &P, task: &Obj, connected: &Rc<Cell<bool>>, events: &Value) -> Js<Flow> {
    let yielded = Rc::new(Cell::new(date_now(ctx)?));
    reset_heartbeat(ctx, p)?;
    let stream = ctx.member(events, "stream", "events.stream")?;
    let method = ctx.symbol_member(&stream, "asyncIterator", "events.stream[Symbol.asyncIterator]")?;
    if method.is_nullish() {
        let sync = ctx.symbol_member(&stream, "iterator", "events.stream[Symbol.iterator]")?;
        if sync.is_nullish() {
            return Err(error("TypeError", "client-engine: events.stream is not async iterable"));
        }
        return Err(ctx.refuse("a stream iterated through its sync iterator, which no recorded case gives".into()));
    }
    let iterator = ctx.call(&method, &[], "events.stream[Symbol.asyncIterator]")?;
    if !matches!(iterator, Value::Object(_)) {
        return Err(error("TypeError", "client-engine: the async iterator is not an object"));
    }
    let next = ctx.member(&iterator, "next", "iterator.next")?;
    iterate(ctx, p, task, connected, &yielded, &iterator, &next)
}

/// What the loop body did: go on to the next turn, or await a promise first (`await wait(0)`).
enum Turn {
    Next,
    Await(Obj),
}

/// One turn of the `for await` loop: `next()` called and its result awaited.
fn iterate(ctx: &mut Ctx<'_>, p: &P, task: &Obj, connected: &Rc<Cell<bool>>, yielded: &Rc<Cell<f64>>, iterator: &Value, next: &Value) -> Js<Flow> {
    let result = ctx.call(next, &[], "iterator.next")?;
    let (pipe, task_on, connected, yielded, iterator, next) = (p.clone(), task.clone(), connected.clone(), yielded.clone(), iterator.clone(), next.clone());
    promise::await_value(ctx, task, result, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        // A rejection of `next()` leaves the loop as it is (no iterator close).
        let result = outcome?;
        if !matches!(result, Value::Object(_)) {
            return Err(error("TypeError", "client-engine: the iterator result is not an object"));
        }
        let done = ctx.member(&result, "done", "result.done")?;
        if truthy(&done) {
            return Ok(Flow::Return(Value::Undefined));
        }
        let event = ctx.member(&result, "value", "result.value")?;
        match body(ctx, &pipe, &connected, &yielded, &event) {
            Ok(Turn::Next) => iterate(ctx, &pipe, &task_on, &connected, &yielded, &iterator, &next),
            Ok(Turn::Await(waited)) => {
                let (pipe, task_again, iterator_again) = (pipe.clone(), task_on.clone(), iterator.clone());
                promise::await_value(ctx, &task_on, Value::Object(waited), move |ctx: &mut Ctx<'_>, outcome: Outcome| match outcome {
                    Ok(_) => iterate(ctx, &pipe, &task_again, &connected, &yielded, &iterator_again, &next),
                    Err(thrown) => close_iterator(ctx, &iterator_again, thrown),
                })
            }
            Err(thrown) => {
                let thrown = caught(ctx, thrown)?;
                close_iterator(ctx, &iterator, thrown)
            }
        }
    })
}

/// AsyncIteratorClose on a throw completion: the iterator's `return` read; with none the error goes on; one there
/// would be called and awaited, which no recorded case reaches (the case halts).
fn close_iterator(ctx: &mut Ctx<'_>, iterator: &Value, thrown: Value) -> Js<Flow> {
    match ctx.member(iterator, "return", "iterator.return") {
        Ok(method) if method.is_nullish() => Err(thrown),
        Ok(_) => Err(ctx.refuse("a stream whose iterator has a return method, closed on a throw, which no recorded case gives".into())),
        Err(other) => {
            caught(ctx, other)?;
            Err(thrown)
        }
    }
}

/// The loop body for one event.
fn body(ctx: &mut Ctx<'_>, p: &P, connected: &Rc<Cell<bool>>, yielded: &Rc<Cell<f64>>, event: &Value) -> Js<Turn> {
    mark_sse_connected(ctx, p, connected)?;
    reset_heartbeat(ctx, p)?;
    p.st().stream_error_logged = false;
    if truthy(event)
        && object_like(event)
        && has(event, "type")
        && is(&ctx.member(event, "type", "event.type")?, "ready")
        && has(event, "scope")
        && is(&ctx.member(event, "scope", "event.scope")?, "global")
    {
        return Ok(Turn::Next);
    }
    let inner = ctx.member(event, "payload", "event.payload")?;
    let candidate = if inner.is_nullish() { event.clone() } else { inner };
    let Some(payload) = resolve_event_payload(ctx, &candidate)? else {
        return Ok(Turn::Next);
    };
    let directory = resolve_event_directory(ctx, event, &payload)?;
    enqueue_event(ctx, p, directory, payload)?;
    if date_now(ctx)? - yielded.get() < STREAM_YIELD_MS || plant::on("ep-stream-never-yields") {
        return Ok(Turn::Next);
    }
    yielded.set(date_now(ctx)?);
    Ok(Turn::Await(wait(ctx, 0.0)?))
}

// ------------------------------------------------------------------ the WebSocket attempt

/// What one WebSocket attempt's executor closes over.
struct Ws {
    pipe: P,
    signal: Obj,
    socket: RefCell<Value>,
    settled: Cell<bool>,
    opened: Cell<bool>,
    ready_at: Cell<f64>,
    last_ws_error_reason: RefCell<Value>,
    ready_timer: RefCell<Value>,
    resolve: Value,
    reject: Value,
    handle_abort: RefCell<Value>,
}

type W = Rc<Ws>;

/// `setFallbackCode(error, force)`.
fn set_fallback_code(ctx: &mut Ctx<'_>, ws: &W, error: &Value, force: bool) -> Js<()> {
    if (force || !ws.opened.get()) && is(&ws.pipe.transport, "auto") && !plant::on("ep-ws-fallback-off") {
        let now = date_now(ctx)?;
        ws.pipe.st().ws_fallback_until = Value::Number(now + WS_FALLBACK_WINDOW_MS);
        if let Value::Object(object) = error {
            crate::js::set(object, s("code"), Value::str("WS_FALLBACK"));
        }
    }
    Ok(())
}

/// `try { socket.close() } catch { }`.
fn close_socket(ctx: &mut Ctx<'_>, ws: &W) -> Js<()> {
    let socket = ws.socket.borrow().clone();
    if let Err(thrown) = call_member(ctx, &socket, "close", &[], "socket.close") {
        caught(ctx, thrown)?;
    }
    Ok(())
}

/// `cleanup()` of the attempt.
fn ws_cleanup(ctx: &mut Ctx<'_>, ws: &W) -> Js<()> {
    let timer = ws.ready_timer.borrow().clone();
    if truthy(&timer) {
        ctx.clear_timer(&timer)?;
        *ws.ready_timer.borrow_mut() = Value::Undefined;
    }
    if plant::on("ep-ws-handlers-kept") {
        return Ok(());
    }
    let socket = ws.socket.borrow().clone();
    for key in ["onopen", "onmessage", "onerror", "onclose"] {
        ctx.set_member(&socket, key, Value::Null, &format!("socket.{key}"))?;
    }
    Ok(())
}

fn settle_resolve(ctx: &mut Ctx<'_>, ws: &W) -> Js<()> {
    if ws.settled.get() {
        return Ok(());
    }
    ws.settled.set(true);
    let handle_abort = ws.handle_abort.borrow().clone();
    signal::remove_listener(&ws.signal, &handle_abort);
    ws_cleanup(ctx, ws)?;
    ctx.call(&ws.resolve.clone(), &[], "resolve")?;
    Ok(())
}

fn settle_reject(ctx: &mut Ctx<'_>, ws: &W, error: Value) -> Js<()> {
    if ws.settled.get() {
        return Ok(());
    }
    ws.settled.set(true);
    let handle_abort = ws.handle_abort.borrow().clone();
    signal::remove_listener(&ws.signal, &handle_abort);
    ws_cleanup(ctx, ws)?;
    ctx.call(&ws.reject.clone(), &[error], "reject")?;
    Ok(())
}

fn on_ws_message(ctx: &mut Ctx<'_>, ws: &W, message_event: &Value) -> Js<()> {
    let p = ws.pipe.clone();
    reset_heartbeat(ctx, &p)?;
    p.st().stream_error_logged = false;
    let parsed = (|| -> Js {
        let data = ctx.member(message_event, "data", "messageEvent.data")?;
        let text = to_string(&data)?;
        json_parse(&text)
    })();
    let frame = match parsed {
        Ok(frame) => frame,
        Err(thrown) => {
            caught(ctx, thrown)?;
            // console.warn("[event-pipeline] Failed to parse WS frame", error): no observable of the recording's.
            return Ok(());
        }
    };
    if !truthy(&frame) {
        return Ok(());
    }
    let ty = ctx.member(&frame, "type", "frame.type")?;
    if !is_string(&ty) {
        return Ok(());
    }
    if is(&ty, "ready") {
        set_subscription_ready(ctx, &p, true)?;
        ws.opened.set(true);
        ws.ready_at.set(date_now(ctx)?);
        let timer = ws.ready_timer.borrow().clone();
        if truthy(&timer) && !plant::on("ep-ready-timer-kept") {
            ctx.clear_timer(&timer)?;
            *ws.ready_timer.borrow_mut() = Value::Undefined;
        }
        p.st().stream_error_logged = false;
        mark_connected(ctx, &p)?;
        return Ok(());
    }
    if is(&ty, "error") {
        set_subscription_ready(ctx, &p, false)?;
        let message = ctx.member(&frame, "message", "frame.message")?;
        let text_or = |fallback: &str| if truthy(&message) { message.clone() } else { Value::str(fallback) };
        let made = new_error(&text_or("Message stream WebSocket error"))?;
        let reason = join(&[&s("ws_error_frame:"), &template(&text_or("unknown"))?]);
        if let Value::Object(object) = &made {
            crate::js::set(object, s("reason"), reason);
        }
        set_fallback_code(ctx, ws, &made, false)?;
        settle_reject(ctx, ws, made)?;
        close_socket(ctx, ws)?;
        return Ok(());
    }
    if is(&ty, "backpressure") {
        let now = date_now(ctx)?;
        p.st().backpressure_until = Value::Number(now + BACKPRESSURE_MODE_MS);
        return Ok(());
    }
    if is(&ty, "gap") {
        ctx.port("responsivenessPerfCount", &[Value::str("event_pipeline.replay_gap")])?;
        opt_call(ctx, &p.on_replay_gap.clone(), &[], "onReplayGap")?;
        return Ok(());
    }
    if !is(&ty, "event") {
        return Ok(());
    }
    let inner = ctx.member(&frame, "payload", "frame.payload")?;
    let Some(payload) = resolve_event_payload(ctx, &inner)? else { return Ok(()) };
    let event_id = ctx.member(&frame, "eventId", "frame.eventId")?;
    if non_empty(&event_id) {
        p.st().last_event_id = event_id;
    }
    let directory = ctx.member(&frame, "directory", "frame.directory")?;
    let holder = record(&[("directory", directory), ("payload", payload.clone())]);
    let directory = resolve_event_directory(ctx, &holder, &payload)?;
    enqueue_event(ctx, &p, directory, payload)
}

fn on_ws_close(ctx: &mut Ctx<'_>, ws: &W, event: &Value) -> Js<()> {
    let p = ws.pipe.clone();
    set_subscription_ready(ctx, &p, false)?;
    if signal::aborted(&ws.signal) {
        return settle_resolve(ctx, ws);
    }
    let reason = ws.last_ws_error_reason.borrow().clone();
    let message = if truthy(&reason) {
        join(&[&s("Global message stream WebSocket closed ("), &template(&reason)?, &s(")")])
    } else {
        Value::str("Global message stream WebSocket closed")
    };
    let made = new_error(&message)?;
    let suffix = if truthy(&reason) {
        crate::js::string::concat(&[&s(":"), &template(&reason)?])
    } else {
        s("")
    };
    let tagged = if ws.opened.get() {
        let code = if event.is_nullish() {
            Value::Undefined
        } else {
            ctx.member(event, "code", "event.code")?
        };
        let code = if code.is_nullish() { Value::str("?") } else { code };
        join(&[&s("ws_closed:code="), &template(&code)?, &suffix])
    } else {
        join(&[&s("ws_closed_before_ready"), &suffix])
    };
    if let Value::Object(object) = &made {
        crate::js::set(object, s("reason"), tagged);
    }
    let ready_at = ws.ready_at.get();
    let lived = if ready_at > 0.0 { date_now(ctx)? - ready_at } else { 0.0 };
    let unstable = ws.opened.get() && lived > 0.0 && lived < 2_000.0;
    set_fallback_code(ctx, ws, &made, unstable)?;
    settle_reject(ctx, ws, made)
}

/// `runWsAttempt(signal)`: an async function awaiting the attempt's `new Promise`.
fn run_ws_attempt(ctx: &mut Ctx<'_>, p: &P, attempt_signal: &Obj) -> Js<Obj> {
    let (pipe, signal_obj) = (p.clone(), attempt_signal.clone());
    promise::async_call(ctx, move |ctx, task| {
        let made = promise::construct(ctx, move |ctx, resolve, reject| ws_executor(ctx, &pipe, &signal_obj, resolve, reject))?;
        promise::await_value(ctx, task, Value::Object(made), |_: &mut Ctx<'_>, outcome: Outcome| {
            outcome?;
            Ok(Flow::Return(Value::Undefined))
        })
    })
}

fn ws_executor(ctx: &mut Ctx<'_>, p: &P, signal_obj: &Obj, resolve: Value, reject: Value) -> Js<()> {
    let constructor = ctx.global("WebSocket")?;
    let (last_event_id, had_ready) = {
        let st = p.state.borrow();
        (st.last_event_id.clone(), st.had_subscription_ready)
    };
    let url = build_global_event_ws_url(ctx, &last_event_id, had_ready && !truthy(&last_event_id))?;
    let socket = ctx.construct(&constructor, &[Value::str(&url)], "WebSocket")?;
    let ws: W = Rc::new(Ws {
        pipe: p.clone(),
        signal: signal_obj.clone(),
        socket: RefCell::new(socket.clone()),
        settled: Cell::new(false),
        opened: Cell::new(false),
        ready_at: Cell::new(0.0),
        last_ws_error_reason: RefCell::new(Value::Undefined),
        ready_timer: RefCell::new(Value::Undefined),
        resolve,
        reject,
        handle_abort: RefCell::new(Value::Undefined),
    });
    let ready_callback = {
        let ws = ws.clone();
        closure("", move |ctx, _| {
            *ws.ready_timer.borrow_mut() = Value::Undefined;
            let made = new_error(&Value::str("Message stream WebSocket ready timeout"))?;
            set_fallback_code(ctx, &ws, &made, false)?;
            settle_reject(ctx, &ws, made)?;
            close_socket(ctx, &ws)?;
            Ok(Value::Undefined)
        })
    };
    let handle = ctx.set_timer(&ready_callback, &[], &p.ws_ready_timeout_ms.clone(), false)?;
    *ws.ready_timer.borrow_mut() = handle;
    let handle_abort = {
        let ws = ws.clone();
        closure("handleAbort", move |ctx, _| {
            close_socket(ctx, &ws)?;
            settle_resolve(ctx, &ws)?;
            Ok(Value::Undefined)
        })
    };
    *ws.handle_abort.borrow_mut() = handle_abort.clone();
    signal::add_listener(signal_obj, handle_abort, true);
    ctx.set_member(&socket, "onopen", closure("", |_, _| Ok(Value::Undefined)), "socket.onopen")?;
    let on_message = {
        let ws = ws.clone();
        closure("", move |ctx, args| {
            on_ws_message(ctx, &ws, &arg(args, 0))?;
            Ok(Value::Undefined)
        })
    };
    ctx.set_member(&socket, "onmessage", on_message, "socket.onmessage")?;
    let on_error = {
        let ws = ws.clone();
        closure("", move |ctx, args| {
            let event = arg(args, 0);
            let candidate = ctx.member(&event, "message", "event.message")?;
            if non_empty(&candidate) {
                *ws.last_ws_error_reason.borrow_mut() = candidate;
            } else if !truthy(&ws.last_ws_error_reason.borrow()) {
                *ws.last_ws_error_reason.borrow_mut() = Value::str("ws_error");
            }
            Ok(Value::Undefined)
        })
    };
    ctx.set_member(&socket, "onerror", on_error, "socket.onerror")?;
    let on_close = {
        let ws = ws.clone();
        closure("", move |ctx, args| {
            on_ws_close(ctx, &ws, &arg(args, 0))?;
            Ok(Value::Undefined)
        })
    };
    ctx.set_member(&socket, "onclose", on_close, "socket.onclose")?;
    Ok(())
}

/// `resolveTransport()`.
fn resolve_transport(ctx: &mut Ctx<'_>, p: &P) -> Js<&'static str> {
    if type_of(&ctx.global("WebSocket")?) != "function" {
        return Ok("sse");
    }
    if is(&p.transport, "ws") {
        return Ok("ws");
    }
    if is(&p.transport, "sse") {
        return Ok("sse");
    }
    let until = p.state.borrow().ws_fallback_until.clone();
    let now = ctx.date_now()?;
    Ok(if less_than(&now, &until)? && !plant::on("ep-fallback-window-ignored") {
        "sse"
    } else {
        "ws"
    })
}

// ------------------------------------------------------------------ the connection loop

/// One turn of `while (!abort.signal.aborted) { ... }` of the module's async IIFE.
fn loop_top(ctx: &mut Ctx<'_>, p: &P, task: &Obj) -> Js<Flow> {
    if signal::aborted(&p.abort) {
        return Ok(Flow::Return(Value::Undefined));
    }
    set_subscription_ready(ctx, p, false)?;
    let attempt = signal::signal(false, Value::Undefined);
    p.st().attempt = Some(attempt.clone());
    let on_attempt_abort = {
        let pipe = p.clone();
        closure("", move |ctx, _| {
            set_subscription_ready(ctx, &pipe, false)?;
            Ok(Value::Undefined)
        })
    };
    signal::add_listener(&attempt, on_attempt_abort, true);
    let now = ctx.date_now()?;
    {
        let mut st = p.st();
        st.last_event_at = now;
        st.attempt_abort_reason = Value::Null;
    }
    let retry_delay = Rc::new(RefCell::new(p.state.borrow().backoff_ms.clone()));
    let current = resolve_transport(ctx, p)?;
    p.st().active_transport = current;
    let on_abort = {
        let pipe = p.clone();
        closure("onAbort", move |ctx, _| {
            pipe.st().attempt_abort_reason = Value::str("pipeline_stopped");
            abort_attempt(ctx, &pipe)?;
            Ok(Value::Undefined)
        })
    };
    signal::add_listener(&p.abort, on_abort.clone(), false);
    // try { await run<X>Attempt(attempt.signal) } catch (error) { ... } finally { ... }
    let attempt_signal = p.state.borrow().attempt.clone().unwrap_or(attempt);
    let running = if current == "ws" {
        run_ws_attempt(ctx, p, &attempt_signal)?
    } else {
        run_sse_attempt(ctx, p, &attempt_signal)?
    };
    let (pipe, task_on) = (p.clone(), task.clone());
    promise::await_value(ctx, task, Value::Object(running), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        after_attempt(ctx, &pipe, &task_on, current, &retry_delay, &on_abort, outcome)
    })
}

/// The `catch` block.
fn catch_attempt(ctx: &mut Ctx<'_>, p: &P, current: &'static str, retry_delay: &RefCell<Value>, error: Value) -> Js<()> {
    let code = if object_like(&error) {
        ctx.member(&error, "code", "error.code")?
    } else {
        Value::Undefined
    };
    if current == "ws" && is(&code, "WS_FALLBACK") {
        *retry_delay.borrow_mut() = Value::Number(0.0);
        ctx.port("responsivenessPerfCount", &[Value::str("event_pipeline.transport_switch")])?;
        opt_call(ctx, &p.on_transport_switch.clone(), &[], "onTransportSwitch")?;
        return Ok(());
    }
    if is_abort_error(ctx, &error)? {
        return Ok(());
    }
    let attempt_aborted = p.state.borrow().attempt.as_ref().is_some_and(signal::aborted);
    if current == "sse" && attempt_aborted && !plant::on("ep-aborted-sse-error-reported") {
        return Ok(());
    }
    p.st().consecutive_failures += 1.0;
    if !p.state.borrow().stream_error_logged {
        p.st().stream_error_logged = true;
        // console.error("[event-pipeline] stream failed", error): no observable of the recording's.
    }
    let tagged = if object_like(&error) {
        ctx.member(&error, "reason", "error.reason")?
    } else {
        Value::Undefined
    };
    let message = if object_like(&error) {
        ctx.member(&error, "message", "error.message")?
    } else {
        Value::Undefined
    };
    let reason = if non_empty(&tagged) {
        tagged
    } else if let Value::String(text) = &message
        && !text.is_empty()
    {
        let cut = &text[..text.len().min(80)];
        join(&[&s(current), &s("_error:"), cut])
    } else {
        Value::String(s(&format!("{current}_error:unknown")))
    };
    notify_disconnected(ctx, p, reason)?;
    let status = error_http_status(ctx, &error)?;
    let reconnect = to_number(&p.reconnect_delay_ms);
    let backoff = if is_permanent_client_error_status(&status) {
        math_max(PERMANENT_HTTP_RETRY_DELAY_MS, reconnect)
    } else {
        let current_backoff = to_number(&p.state.borrow().backoff_ms);
        if p.state.borrow().consecutive_failures <= 1.0 {
            math_max(current_backoff, reconnect)
        } else {
            let doubled = math_max(current_backoff, reconnect) * if plant::on("ep-backoff-flat") { 1.0 } else { 2.0 };
            if doubled.is_nan() { f64::NAN } else { doubled.min(RECONNECT_BACKOFF_MAX_MS) }
        }
    };
    p.st().backoff_ms = Value::Number(backoff);
    *retry_delay.borrow_mut() = Value::Number(backoff);
    Ok(())
}

fn after_attempt(
    ctx: &mut Ctx<'_>,
    p: &P,
    task: &Obj,
    current: &'static str,
    retry_delay: &Rc<RefCell<Value>>,
    on_abort: &Value,
    outcome: Outcome,
) -> Js<Flow> {
    let completion = match outcome {
        Ok(_) => Ok(()),
        Err(error) => {
            let error = caught(ctx, error)?;
            catch_attempt(ctx, p, current, retry_delay, error)
        }
    };
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    // finally
    set_subscription_ready(ctx, p, false)?;
    signal::remove_listener(&p.abort, on_abort);
    p.st().attempt = None;
    clear_heartbeat(ctx, p)?;
    completion?;
    if signal::aborted(&p.abort) {
        return Ok(Flow::Return(Value::Undefined));
    }
    let abort_reason = p.state.borrow().attempt_abort_reason.clone();
    if truthy(&abort_reason) && !is(&abort_reason, "pipeline_stopped") {
        if matches!(&abort_reason, Value::String(text) if text.ends_with(&s("_heartbeat_timeout"))) {
            ctx.port("responsivenessPerfCount", &[Value::str("event_pipeline.heartbeat_abort")])?;
        }
        notify_disconnected(ctx, p, abort_reason)?;
        if !plant::on("ep-abort-reconnect-delayed") {
            *retry_delay.borrow_mut() = Value::Number(0.0);
        }
        p.st().attempt_abort_reason = Value::Null;
    }
    let delay = retry_delay.borrow().clone();
    if less_than(&Value::Number(0.0), &delay)? || is_browser_offline(ctx)? || is_document_hidden(ctx)? {
        let waited = wait_for_retry_delay(ctx, delay, p.abort.clone())?;
        let (pipe, task_on) = (p.clone(), task.clone());
        return promise::await_value(ctx, task, Value::Object(waited), move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            outcome?;
            loop_top(ctx, &pipe, &task_on)
        });
    }
    loop_top(ctx, p, task)
}

// ------------------------------------------------------------------ createEventPipeline

/// The input gate the module registers with the API client (`(signal, timeoutMs = 10_000) => ...`).
fn input_gate(ctx: &mut Ctx<'_>, p: &P, args: &[Value]) -> Js {
    let caller_signal = arg(args, 0);
    let timeout = match arg(args, 1) {
        Value::Undefined => Value::Number(10_000.0),
        other => other,
    };
    let ready_attempt: Rc<RefCell<Option<Obj>>> = Rc::new(RefCell::new(None));
    let verify = {
        let (pipe, caller_signal, ready_attempt) = (p.clone(), caller_signal.clone(), ready_attempt.clone());
        closure("verify", move |ctx, _| {
            if signal_aborted(ctx, &caller_signal)? {
                return Err(input_subscription_unavailable(Some("Send cancelled before transport."), true));
            }
            let attempt = pipe.state.borrow().attempt.clone();
            let same = match (&attempt, &*ready_attempt.borrow()) {
                (Some(a), Some(b)) => a.same(b),
                (None, None) => true,
                _ => false,
            };
            if signal::aborted(&pipe.abort) || !pipe.state.borrow().subscription_ready || !same || attempt.as_ref().is_some_and(signal::aborted) {
                return Err(input_subscription_unavailable(None, false));
            }
            Ok(Value::Undefined)
        })
    };
    if p.state.borrow().subscription_ready {
        *ready_attempt.borrow_mut() = p.state.borrow().attempt.clone();
        ctx.call(&verify, &[], "verify")?;
        return Ok(Value::Object(promise::promise_resolve(ctx, verify)?));
    }
    if p.state.borrow().subscription_waiters.size() >= 64 {
        let rejected = promise::new_promise();
        promise::settle(ctx.jobs(), &rejected, Err(input_subscription_unavailable(None, false)));
        return Ok(Value::Object(rejected));
    }
    let pipe = p.clone();
    let made = promise::construct(ctx, move |ctx, resolve, reject| {
        let timer: Rc<RefCell<Value>> = Rc::new(RefCell::new(Value::Undefined));
        let wake_slot: Rc<RefCell<Value>> = Rc::new(RefCell::new(Value::Undefined));
        let finish = {
            let (pipe, timer, wake_slot, caller_signal, ready_attempt, verify) = (
                pipe.clone(),
                timer.clone(),
                wake_slot.clone(),
                caller_signal.clone(),
                ready_attempt.clone(),
                verify.clone(),
            );
            closure("finish", move |ctx, args| {
                let failure = arg(args, 0);
                let handle = timer.borrow().clone();
                if truthy(&handle) {
                    ctx.clear_timer(&handle)?;
                }
                let wake = wake_slot.borrow().clone();
                pipe.st().subscription_waiters.delete(&wake);
                signal_listen(ctx, &caller_signal, &wake, false)?;
                signal::remove_listener(&pipe.abort, &wake);
                if truthy(&failure) {
                    ctx.call(&reject, &[failure], "reject")?;
                } else {
                    *ready_attempt.borrow_mut() = pipe.state.borrow().attempt.clone();
                    ctx.call(&resolve, std::slice::from_ref(&verify), "resolve")?;
                }
                Ok(Value::Undefined)
            })
        };
        let wake = {
            let (pipe, caller_signal, finish) = (pipe.clone(), caller_signal.clone(), finish.clone());
            closure("wake", move |ctx, _| {
                if signal_aborted(ctx, &caller_signal)? || signal::aborted(&pipe.abort) {
                    ctx.call(
                        &finish,
                        &[input_subscription_unavailable(Some("Send cancelled before transport."), true)],
                        "finish",
                    )?;
                } else if pipe.state.borrow().subscription_ready {
                    ctx.call(&finish, &[], "finish")?;
                }
                Ok(Value::Undefined)
            })
        };
        *wake_slot.borrow_mut() = wake.clone();
        pipe.st().subscription_waiters.set(wake.clone(), ());
        signal_listen(ctx, &caller_signal, &wake, true)?;
        signal::add_listener(&pipe.abort, wake.clone(), true);
        let infinite = matches!(timeout, Value::Number(value) if value == f64::INFINITY);
        if !infinite {
            let delay = match timeout {
                Value::Number(value) if value.is_finite() => math_max(0.0, value).min(10_000.0),
                _ => 10_000.0,
            };
            let callback = {
                let finish = finish.clone();
                closure("", move |ctx, _| {
                    ctx.call(&finish, &[input_subscription_unavailable(None, false)], "finish")?;
                    Ok(Value::Undefined)
                })
            };
            let handle = ctx.set_timer(&callback, &[], &Value::Number(delay), false)?;
            *timer.borrow_mut() = handle;
        }
        ctx.call(&wake, &[], "wake")?;
        Ok(())
    })?;
    Ok(Value::Object(made))
}

/// `createEventPipeline(input)`.
fn create(ctx: &mut Ctx<'_>, made: &Rc<RefCell<Vec<Obj>>>, input: &Value) -> Js {
    let read = |ctx: &mut Ctx<'_>, key: &str| ctx.member(input, key, &format!("input.{key}"));
    let sdk = read(ctx, "sdk")?;
    let on_event = read(ctx, "onEvent")?;
    let on_batch = read(ctx, "onBatch")?;
    let on_reconnect = read(ctx, "onReconnect")?;
    let on_subscription_ready = read(ctx, "onSubscriptionReady")?;
    let on_disconnect = read(ctx, "onDisconnect")?;
    let on_transport_switch = read(ctx, "onTransportSwitch")?;
    let on_replay_gap = read(ctx, "onReplayGap")?;
    let on_managed_orchestration_event = read(ctx, "onManagedOrchestrationEvent")?;
    let on_user_notification_event = read(ctx, "onUserNotificationEvent")?;
    let on_integration_event = read(ctx, "onIntegrationEvent")?;
    let on_provider_catalog_event = read(ctx, "onProviderCatalogEvent")?;
    let route_directory = read(ctx, "routeDirectory")?;
    let or = |value: Value, fallback: Value| if matches!(value, Value::Undefined) { fallback } else { value };
    let transport = or(read(ctx, "transport")?, Value::str("auto"));
    let heartbeat_timeout_ms = or(read(ctx, "heartbeatTimeoutMs")?, Value::Number(DEFAULT_HEARTBEAT_TIMEOUT_MS));
    let reconnect_delay_ms = or(read(ctx, "reconnectDelayMs")?, Value::Number(DEFAULT_RECONNECT_DELAY_MS));
    let ws_ready_timeout_ms = or(read(ctx, "wsReadyTimeoutMs")?, Value::Number(DEFAULT_WS_READY_TIMEOUT_MS));
    let abort = signal::signal(false, Value::Undefined);
    let active_transport = if is(&transport, "ws") { "ws" } else { "sse" };
    let p: P = Rc::new(Pipe {
        sdk,
        on_event,
        on_batch,
        on_reconnect,
        on_subscription_ready,
        on_disconnect,
        on_transport_switch,
        on_replay_gap,
        on_managed_orchestration_event,
        on_user_notification_event,
        on_integration_event,
        on_provider_catalog_event,
        route_directory,
        transport,
        heartbeat_timeout_ms,
        reconnect_delay_ms: reconnect_delay_ms.clone(),
        ws_ready_timeout_ms,
        abort,
        state: RefCell::new(State {
            disconnected: false,
            had_subscription_ready: false,
            subscription_ready: false,
            subscription_waiters: Ordered::new(),
            last_event_id: Value::Undefined,
            ws_fallback_until: Value::Number(0.0),
            directories: Ordered::new(),
            recent_directory_flushes: Ordered::new(),
            stream_error_logged: false,
            attempt: None,
            last_event_at: Value::Undefined,
            heartbeat: Value::Undefined,
            active_transport,
            attempt_abort_reason: Value::Null,
            consecutive_failures: 0.0,
            backpressure_until: Value::Number(0.0),
            backoff_ms: reconnect_delay_ms,
        }),
        unregister_input_gate: RefCell::new(Value::Undefined),
    });
    let gate = {
        let pipe = p.clone();
        closure("", move |ctx, args| input_gate(ctx, &pipe, args))
    };
    let client = ctx.port_object("opencodeClient")?;
    let register = ctx.member(&client, "registerInputSubscriptionGate", "opencodeClient.registerInputSubscriptionGate")?;
    let unregister = ctx.call(&register, &[gate], "opencodeClient.registerInputSubscriptionGate")?;
    *p.unregister_input_gate.borrow_mut() = unregister;
    let now = ctx.date_now()?;
    p.st().last_event_at = now;
    // void (async () => { while (...) ... })().finally(flushAll)
    let running = {
        let pipe = p.clone();
        promise::async_call(ctx, move |ctx, task| loop_top(ctx, &pipe, task))?
    };
    let flush = {
        let pipe = p.clone();
        Rc::new(move |ctx: &mut Ctx<'_>| -> Js {
            if !plant::on("ep-final-flush-skipped") {
                flush_all(ctx, &pipe)?;
            }
            Ok(Value::Undefined)
        })
    };
    let _ = promise::finally_by_engine(ctx.jobs(), &running, flush, "event-pipeline.loop");
    let on_visibility = {
        let pipe = p.clone();
        closure("onVisibility", move |ctx, _| {
            if !ctx.global_defined("document")? {
                return Ok(Value::Undefined);
            }
            let document = ctx.global("document")?;
            if !is(&ctx.member(&document, "visibilityState", "document.visibilityState")?, "visible") {
                return Ok(Value::Undefined);
            }
            let now = date_now(ctx)?;
            let since = now - to_number(&pipe.state.borrow().last_event_at);
            if less_than(&Value::Number(since), &pipe.heartbeat_timeout_ms)? {
                return Ok(Value::Undefined);
            }
            let transport = pipe.state.borrow().active_transport;
            pipe.st().attempt_abort_reason = Value::String(s(&format!("{transport}_visibility_restore")));
            abort_attempt(ctx, &pipe)?;
            Ok(Value::Undefined)
        })
    };
    let on_page_show = {
        let pipe = p.clone();
        closure("onPageShow", move |ctx, args| {
            let event = arg(args, 0);
            if !truthy(&ctx.member(&event, "persisted", "event.persisted")?) {
                return Ok(Value::Undefined);
            }
            let transport = pipe.state.borrow().active_transport;
            pipe.st().attempt_abort_reason = Value::String(s(&format!("{transport}_pageshow_restore")));
            abort_attempt(ctx, &pipe)?;
            Ok(Value::Undefined)
        })
    };
    let on_system_resume = {
        let pipe = p.clone();
        closure("onSystemResume", move |ctx, _| {
            let transport = pipe.state.borrow().active_transport;
            let reason = if plant::on("ep-resume-reason-heartbeat") {
                "heartbeat_timeout"
            } else {
                "system_resume"
            };
            pipe.st().attempt_abort_reason = Value::String(s(&format!("{transport}_{reason}")));
            abort_attempt(ctx, &pipe)?;
            Ok(Value::Undefined)
        })
    };
    if ctx.global_defined("document")? {
        let document = ctx.global("document")?;
        call_member(
            ctx,
            &document,
            "addEventListener",
            &[Value::str("visibilitychange"), on_visibility.clone()],
            "document.addEventListener",
        )?;
        let window = ctx.global("window")?;
        call_member(
            ctx,
            &window,
            "addEventListener",
            &[Value::str("pageshow"), on_page_show.clone()],
            "window.addEventListener",
        )?;
    }
    global_call(
        ctx,
        "window",
        "addEventListener",
        &[Value::str("devryan:system-resume"), on_system_resume.clone()],
    )?;
    let cleanup = {
        let pipe = p.clone();
        let (on_visibility, on_page_show, on_system_resume) = (on_visibility, on_page_show, on_system_resume);
        closure("cleanup", move |ctx, _| {
            set_subscription_ready(ctx, &pipe, false)?;
            let unregister = pipe.unregister_input_gate.borrow().clone();
            ctx.call(&unregister, &[], "unregisterInputGate")?;
            if ctx.global_defined("document")? {
                let document = ctx.global("document")?;
                call_member(
                    ctx,
                    &document,
                    "removeEventListener",
                    &[Value::str("visibilitychange"), on_visibility.clone()],
                    "document.removeEventListener",
                )?;
                let window = ctx.global("window")?;
                call_member(
                    ctx,
                    &window,
                    "removeEventListener",
                    &[Value::str("pageshow"), on_page_show.clone()],
                    "window.removeEventListener",
                )?;
            }
            global_call(
                ctx,
                "window",
                "removeEventListener",
                &[Value::str("devryan:system-resume"), on_system_resume.clone()],
            )?;
            if !plant::on("ep-cleanup-not-aborted") {
                signal::abort(ctx, &pipe.abort, Value::Undefined)?;
            }
            flush_all(ctx, &pipe)?;
            pipe.st().recent_directory_flushes.clear();
            Ok(Value::Undefined)
        })
    };
    let enqueue = {
        let pipe = p.clone();
        closure("enqueueEvent", move |ctx, args| {
            enqueue_event(ctx, &pipe, arg(args, 0), arg(args, 1))?;
            Ok(Value::Undefined)
        })
    };
    let release = {
        let pipe = p.clone();
        closure("releaseDirectory", move |ctx, args| {
            Ok(Value::Bool(release_directory(ctx, &pipe, &arg(args, 0))?))
        })
    };
    let queue_count = {
        let pipe = p.clone();
        closure("getDirectoryQueueCount", move |_, _| {
            Ok(Value::Number(pipe.state.borrow().directories.size() as f64))
        })
    };
    let recent_count = {
        let pipe = p.clone();
        closure("getRecentDirectoryCount", move |_, _| {
            Ok(Value::Number(pipe.state.borrow().recent_directory_flushes.size() as f64))
        })
    };
    for function in [&cleanup, &enqueue, &release, &queue_count, &recent_count] {
        if let Value::Object(object) = function {
            made.borrow_mut().push(object.clone());
        }
    }
    Ok(record(&[
        ("cleanup", cleanup),
        ("enqueueEvent", enqueue),
        ("releaseDirectory", release),
        ("getDirectoryQueueCount", queue_count),
        ("getRecentDirectoryCount", recent_count),
    ]))
}

/// The unit: what `createEventPipeline` handed out (engine code later steps call by its handed-out name). Every other
/// function this engine made (a socket's handler, a timer's callback, a listener) is called back by identity too.
#[derive(Default)]
pub struct EventPipeline {
    made: Rc<RefCell<Vec<Obj>>>,
}

impl Instance for EventPipeline {
    fn call(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        Some(match export {
            "coalescePartDeltaValue" => coalesce_part_delta_value(ctx, &arg(args, 0), &arg(args, 1), &arg(args, 2)),
            "isStreamingPartEvent" => is_streaming_part_event(ctx, &arg(args, 0)).map(Value::Bool),
            "createEventPipeline" => create(ctx, &self.made, &arg(args, 0)),
            _ => return None,
        })
    }

    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js> {
        self.owns(function)
            .then(|| ctx.call(&Value::Object(function.clone()), args, "a function the pipeline made"))
    }

    /// A function this engine made (`Kind::Closure`): the pipeline's handed-out functions, its handlers, listeners and
    /// timer callbacks, and the promise resolving functions it handed a timer.
    fn owns(&self, function: &Obj) -> bool {
        matches!(function.borrow().kind, Kind::Closure { .. })
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn Instance> {
    Box::new(EventPipeline::default())
}
