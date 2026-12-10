//! The store shell around the engine's directory event reducer: the state lives here, in the module, and the
//! JavaScript side holds only a mirror that a patch brings up to date (`patch`).
//!
//! What it reproduces of the React UI's event path, each named after the TypeScript it follows:
//! - `create_event_draft`: `createEventDraft` of `sync/event-batch.ts` (the slices an event type writes copied, every
//!   other slice kept by identity), without the part-change hints, which the JavaScript mirror records itself;
//! - `apply`: `handleEvent` of `sync/sync-context.tsx` as far as the reducer goes (draft, `applyDirectoryEvent` with
//!   the routing index's `resolveSessionIDForMessage`, the state replaced when the reducer reports a change);
//! - the streaming batch of `applyStreamingEventBatch` and `StreamingEventBatch` (`canBatchStreamingDelta`, one owned
//!   part map per batch, only `part` committed);
//! - `Queue`: the coalescing directory queue of `sync/event-pipeline.ts` (`enqueueEvent`, its two invalidations,
//!   `coalescePartDeltaValue` through the engine's `part-delta`), for the frame-batched binding.
//!
//! The reducer's module ports are answered here, as an engine that held those modules would answer them with no
//! abort guard armed, no committed revert resend and the debug log off: `clearAbortGuard` does nothing,
//! `filterSessionStatusThroughAbortGuard` returns the status, `isCommittedRevertResendInFlight` is `false`, every
//! `syncDebug` method does nothing. Any other port, draw, timer or store notification is refused: the call fails and
//! says what was asked, nothing is guessed.

use std::collections::HashMap;

use devryan_client_engine::ctx::{Ctx, Halted, Host, Jobs};
use devryan_client_engine::families::{Instance, part_delta, reducer};
use devryan_client_engine::js::{Js, Kind, Obj, Proto, Str, Value, add, get_opt, json_parse, s, strict_equals, truthy};

/// The event types whose draft copies a slice (`createEventDraft`'s switch).
fn draft_slices(kind: &[u16]) -> &'static [&'static str] {
    match String::from_utf16_lossy(kind).as_str() {
        "session.created" | "session.updated" => &["session", "revert_transaction", "permission", "todo", "part"],
        "session.diff" => &["session_diff", "session"],
        "session.status" | "session.idle" | "session.error" => &["session_status"],
        "todo.updated" => &["todo"],
        // Completing an assistant message normalizes its stored parts into `part`, so `message.updated` copies it.
        "message.updated" if devryan_client_engine::plant::on("shell-message-updated-part-in-place") => &["message"],
        "message.updated" | "message.removed" | "message.part.updated" => &["message", "part"],
        "message.part.removed" | "message.part.delta" => &["part"],
        "permission.asked" | "permission.replied" => &["permission"],
        "question.asked" | "question.replied" | "question.rejected" => &["question"],
        "lsp.updated" => &["lsp"],
        _ => &[],
    }
}

/// A shallow copy: `{ ...value }` of a plain object (its members in order, kept by identity), `[...value]` of an array.
fn shallow_copy(value: &Value) -> Value {
    let Value::Object(object) = value else { return value.clone() };
    let data = object.borrow();
    match &data.kind {
        Kind::Object(Proto::Object) => Value::Object(Obj::new(Kind::Object(Proto::Object), data.props.clone())),
        Kind::Array { elements, .. } => Value::Object(Obj::array_of(elements.clone())),
        _ => value.clone(),
    }
}

fn member(object: &Value, key: &str) -> Value {
    get_opt(object, key)
}

fn put(object: &Value, key: &str, value: Value) {
    if let Value::Object(object) = object {
        devryan_client_engine::js::set(object, s(key), value);
    }
}

fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Object(left), Value::Object(right)) => left.same(right),
        _ => strict_equals(left, right),
    }
}

/// `createEventDraft(current, payload, ownedParts)`: a new state object whose slices the event writes are copies.
pub fn create_event_draft(current: &Value, event: &Value, owned_parts: Option<&Value>) -> Value {
    let draft = shallow_copy(current);
    let kind = match member(event, "type") {
        Value::String(kind) => kind,
        _ => return draft,
    };
    for slice in draft_slices(&kind) {
        let copy = if *slice == "part" {
            let parts = member(current, "part");
            match owned_parts {
                Some(owned) if same(owned, &parts) => owned.clone(),
                _ => shallow_copy(&parts),
            }
        } else {
            shallow_copy(&member(current, slice))
        };
        put(&draft, slice, copy);
    }
    draft
}

/// What answers the reducer's ports (module doc).
struct ShellHost<'a> {
    routing: &'a HashMap<Vec<u16>, Value>,
    refused: Option<String>,
}

impl ShellHost<'_> {
    fn halt(&mut self, detail: String) -> Halted {
        self.refused.get_or_insert(detail);
        Halted
    }
}

fn port_function(name: Str) -> Value {
    let short = name
        .rsplit(|unit| *unit == u16::from(b'.'))
        .next()
        .map(Str::from)
        .unwrap_or_else(|| name.clone());
    Value::Object(Obj::new(Kind::Function { name: short, port: Some(name) }, Default::default()))
}

fn starts_with(text: &[u16], prefix: &str) -> bool {
    let prefix: Vec<u16> = prefix.encode_utf16().collect();
    text.starts_with(&prefix)
}

impl Host for ShellHost<'_> {
    fn port(&mut self, port: &str, args: &[Value], _jobs: &mut Jobs) -> Result<Js, Halted> {
        match port {
            "clearAbortGuard" => Ok(Ok(Value::Undefined)),
            "filterSessionStatusThroughAbortGuard" => Ok(Ok(args.get(1).cloned().unwrap_or(Value::Undefined))),
            "isCommittedRevertResendInFlight" => Ok(Ok(Value::Bool(false))),
            _ => Err(self.halt(format!("the reducer called the port {port}, which the shell does not answer"))),
        }
    }

    fn draw(&mut self, source: &str) -> Result<Value, Halted> {
        Err(self.halt(format!("the reducer drew from {source}")))
    }

    fn port_object(&mut self, export: &str) -> Result<Value, Halted> {
        if export == "syncDebug" {
            return Ok(Value::Object(Obj::new(Kind::Port(s(export)), Default::default())));
        }
        Err(self.halt(format!("the reducer took the port object {export}")))
    }

    fn port_member(&mut self, port: &Str, key: &Str) -> Result<Value, Halted> {
        let mut name: Vec<u16> = port.to_vec();
        name.push(u16::from(b'.'));
        name.extend_from_slice(key);
        // `syncDebug.<category>` is an object of methods; its members are the methods.
        if **port == *s("syncDebug") {
            return Ok(Value::Object(Obj::new(Kind::Port(name.into()), Default::default())));
        }
        if starts_with(port, "syncDebug.") {
            return Ok(port_function(name.into()));
        }
        Err(self.halt(format!("the reducer read {} of a port", String::from_utf16_lossy(&name))))
    }

    fn call_port(&mut self, port: &Str, args: &[Value], _jobs: &mut Jobs) -> Result<Js, Halted> {
        if starts_with(port, "syncDebug.") || **port == *s("onSetSessionTodo") {
            return Ok(Ok(Value::Undefined));
        }
        if **port == *s("resolveSessionIDForMessage") {
            let found = match args.first() {
                Some(Value::String(id)) => self.routing.get(&id[..]).cloned(),
                _ => None,
            };
            return Ok(Ok(found.unwrap_or(Value::Undefined)));
        }
        Err(self.halt(format!(
            "the reducer called {}, which the shell does not answer",
            String::from_utf16_lossy(port)
        )))
    }

    fn refuse(&mut self, detail: String) -> Halted {
        self.halt(detail)
    }

    fn injected(&mut self, _function: &Obj) -> Option<Str> {
        None
    }

    fn clock(&mut self, _source: &str, now: Option<f64>) -> Result<Value, Halted> {
        Ok(Value::Number(now.unwrap_or(f64::NAN)))
    }

    fn notify(&mut self, _state: &Value, _previous: &Value) -> Result<(), Halted> {
        Err(self.halt("the reducer notified a store".to_owned()))
    }

    fn set_timer(&mut self, _callback: &Value, _args: &[Value], _delay: &Value, _repeat: bool) -> Result<Value, Halted> {
        Err(self.halt("the reducer set a timer".to_owned()))
    }

    fn clear_timer(&mut self, _handle: &Value) -> Result<(), Halted> {
        Err(self.halt("the reducer cleared a timer".to_owned()))
    }
}

/// Why an event could not be applied.
#[derive(Debug)]
pub enum Failure {
    /// The reducer threw (the TypeScript would have thrown out of `handleEvent`; the state is unchanged).
    Threw(String),
    /// The shell does not reproduce what was asked (a port it does not answer), or the input is not an event.
    Refused(String),
}

impl Failure {
    pub fn text(&self) -> String {
        match self {
            Failure::Threw(text) => format!("threw: {text}"),
            Failure::Refused(text) => format!("refused: {text}"),
        }
    }
}

/// A streaming batch in progress (`StreamingEventBatch`).
struct Batch {
    initial: Value,
    staged: Value,
    owned_parts: Option<Value>,
}

/// The engine's state and the reducer that changes it.
pub struct Shell {
    reducer: Box<dyn Instance>,
    callbacks: Value,
    routing: HashMap<Vec<u16>, Value>,
    /// The state as the UI would read it (`store.getState()`): what the last commit left.
    pub committed: Value,
    batch: Option<Batch>,
    pub queue: Queue,
}

fn string_of(value: &Value) -> Option<&Str> {
    match value {
        Value::String(text) => Some(text),
        _ => None,
    }
}

fn thrown_text(thrown: &Value) -> String {
    match thrown {
        Value::Object(object) => match &object.borrow().kind {
            Kind::Error { class, message, .. } => format!("{}: {}", String::from_utf16_lossy(class), String::from_utf16_lossy(message)),
            _ => "an object".to_owned(),
        },
        other => format!("{other:?}"),
    }
}

impl Shell {
    pub fn new(state: Value) -> Shell {
        let callbacks = Obj::object();
        for name in ["onSetSessionTodo", "resolveSessionIDForMessage"] {
            devryan_client_engine::js::set(&callbacks, s(name), port_function(s(name)));
        }
        Shell {
            reducer: reducer::instance(),
            callbacks: Value::Object(callbacks),
            routing: HashMap::new(),
            committed: state,
            batch: None,
            queue: Queue::default(),
        }
    }

    /// The session a delta belongs to (`routingIndex.messageSessionById`).
    fn delta_session(&self, event: &Value) -> Option<Value> {
        if !member(event, "type").is_str("message.part.delta") {
            return None;
        }
        let message_id = member(&member(event, "properties"), "messageID");
        string_of(&message_id).and_then(|id| self.routing.get(&id[..]).cloned())
    }

    /// `canBatchStreamingDelta(state, event, sessionID)`.
    fn can_batch(state: &Value, event: &Value, session: Option<&Value>) -> bool {
        let Some(session) = session.filter(|session| truthy(session)) else {
            return false;
        };
        if !member(event, "type").is_str("message.part.delta") {
            return false;
        }
        let Some(session_key) = string_of(session) else { return false };
        let key = String::from_utf16_lossy(session_key);
        if !member(&member(&member(state, "session_status"), &key), "type").is_str("busy") {
            return false;
        }
        let properties = member(event, "properties");
        if !member(&properties, "field").is_str("text") {
            return false;
        }
        if member(&member(&member(state, "revert_transaction"), &key), "status").is_str("pending") {
            return false;
        }
        let (message_id, part_id) = (member(&properties, "messageID"), member(&properties, "partID"));
        let Some(message_key) = string_of(&message_id) else { return false };
        let parts = member(&member(state, "part"), &String::from_utf16_lossy(message_key));
        let Some(items) = parts.as_object().and_then(Obj::present_elements) else {
            return false;
        };
        let Some(part) = items.into_iter().find(|entry| strict_equals(&member(entry, "id"), &part_id)) else {
            return false;
        };
        strict_equals(&member(&part, "sessionID"), session) && (member(&part, "type").is_str("text") || member(&part, "type").is_str("reasoning"))
    }

    /// `applyDirectoryEvent(draft, payload, callbacks)`: whether it changed the draft.
    fn reduce(&mut self, draft: &Value, event: &Value, now: f64) -> Result<bool, Failure> {
        let mut host = ShellHost {
            routing: &self.routing,
            refused: None,
        };
        let mut jobs = Jobs::default();
        let result = {
            let mut ctx = Ctx::new(Some(now), &mut host, &mut jobs);
            self.reducer
                .call(&mut ctx, "applyDirectoryEvent", &[draft.clone(), event.clone(), self.callbacks.clone()])
        };
        if let Some(refused) = host.refused {
            return Err(Failure::Refused(refused));
        }
        match result {
            None => Err(Failure::Refused("the reducer has no applyDirectoryEvent".to_owned())),
            Some(Err(thrown)) => Err(Failure::Threw(thrown_text(&thrown))),
            Some(Ok(Value::Bool(changed))) => Ok(changed),
            Some(Ok(result)) => Ok(truthy(&member(&result, "changed"))),
        }
    }

    /// The routing index learns a message's session (`message.updated`), as the TypeScript driver's map does.
    fn route(&mut self, event: &Value) {
        if !member(event, "type").is_str("message.updated") {
            return;
        }
        let info = member(&member(event, "properties"), "info");
        if let (Value::String(id), session @ Value::String(_)) = (member(&info, "id"), member(&info, "sessionID")) {
            self.routing.insert(id.to_vec(), session);
        }
    }

    /// Ends the streaming batch: `source.setState({ part: next.part })` when anything was staged.
    pub fn commit_batch(&mut self) {
        let Some(batch) = self.batch.take() else { return };
        if same(&batch.staged, &batch.initial) {
            return;
        }
        let next = shallow_copy(&self.committed);
        put(&next, "part", member(&batch.staged, "part"));
        self.committed = next;
    }

    /// One event of a flush, as `applyStreamingEventBatch` hands it to `handleEvent`.
    pub fn apply(&mut self, event: &Value, now: f64) -> Result<(), Failure> {
        if !event.as_object().is_some_and(Obj::is_plain) {
            return Err(Failure::Refused("an event is a plain object".to_owned()));
        }
        let session = self.delta_session(event);
        let state = self.batch.as_ref().map_or(&self.committed, |batch| &batch.staged).clone();
        let outcome = if Shell::can_batch(&state, event, session.as_ref()) {
            if self.batch.is_none() {
                self.batch = Some(Batch {
                    initial: self.committed.clone(),
                    staged: self.committed.clone(),
                    owned_parts: None,
                });
            }
            let (current, owned) = {
                let batch = self.batch.as_ref().map(|batch| (batch.staged.clone(), batch.owned_parts.clone()));
                batch.unwrap_or((Value::Undefined, None))
            };
            let draft = create_event_draft(&current, event, owned.as_ref());
            if let Some(batch) = self.batch.as_mut() {
                batch.owned_parts = Some(member(&draft, "part"));
            }
            let changed = self.reduce(&draft, event, now);
            if let (Ok(true), Some(batch)) = (&changed, self.batch.as_mut()) {
                batch.staged = draft;
            }
            changed
        } else {
            self.commit_batch();
            let draft = create_event_draft(&self.committed, event, None);
            let changed = self.reduce(&draft, event, now);
            if let Ok(true) = changed {
                self.committed = draft;
            }
            changed
        };
        self.route(event);
        outcome.map(|_| ())
    }
}

/// UTF-8 text (what the JavaScript side writes) as UTF-16 code units.
pub fn utf16_of(bytes: &[u8]) -> Result<Vec<u16>, Failure> {
    std::str::from_utf8(bytes)
        .map(|text| text.encode_utf16().collect())
        .map_err(|_| Failure::Refused("the input is not UTF-8".to_owned()))
}

/// `JSON.parse` of UTF-8 text, by the engine's own parser.
pub fn parse(bytes: &[u8]) -> Result<Value, Failure> {
    let units = utf16_of(bytes)?;
    json_parse(&units).map_err(|thrown| Failure::Refused(format!("not JSON: {}", thrown_text(&thrown))))
}

/// `coalescePartDeltaValue(field, previousDelta, incomingDelta)` of `event-pipeline.ts`.
pub fn coalesce(field: &Value, previous: &Value, incoming: &Value) -> Result<Value, Failure> {
    if field.is_str("text") || field.is_str("output") {
        let routing = HashMap::new();
        let mut host = ShellHost {
            routing: &routing,
            refused: None,
        };
        let mut jobs = Jobs::default();
        let result = {
            let mut ctx = Ctx::new(None, &mut host, &mut jobs);
            part_delta::call(&mut ctx, "appendStreamingFieldDelta", &[field.clone(), previous.clone(), incoming.clone()])
        };
        if let Some(refused) = host.refused {
            return Err(Failure::Refused(refused));
        }
        return match result {
            Some(Ok(value)) => Ok(value),
            Some(Err(thrown)) => Err(Failure::Threw(thrown_text(&thrown))),
            None => Err(Failure::Refused("part-delta has no appendStreamingFieldDelta".to_owned())),
        };
    }
    add(previous, incoming).map_err(|thrown| Failure::Threw(thrown_text(&thrown)))
}

/// The directory queue of `event-pipeline.ts` for one directory: events in order, a delta or a part snapshot
/// coalesced into the slot its key already holds.
#[derive(Default)]
pub struct Queue {
    events: Vec<Value>,
    coalesced: HashMap<Vec<u16>, usize>,
}

/// `STREAMING_FLUSH_QUEUE_DEPTH`.
pub const STREAMING_FLUSH_QUEUE_DEPTH: usize = 8;

fn key_of(parts: &[&Value], prefix: &str) -> Option<Vec<u16>> {
    let mut key: Vec<u16> = prefix.encode_utf16().collect();
    for (at, part) in parts.iter().enumerate() {
        if at > 0 {
            key.push(u16::from(b':'));
        }
        match part {
            Value::String(text) => key.extend_from_slice(text),
            // A template literal of `undefined` or another primitive: its text.
            other => key.extend(devryan_client_engine::js::to_string(other).ok()?.iter().copied()),
        }
    }
    Some(key)
}

/// `isStreamingPartEvent(payload)`.
pub fn is_streaming(event: &Value) -> bool {
    let kind = member(event, "type");
    if kind.is_str("message.part.delta") {
        return true;
    }
    if kind.is_str("message.part.updated") {
        let part_type = member(&member(&member(event, "properties"), "part"), "type");
        return part_type.is_str("text") || part_type.is_str("reasoning");
    }
    false
}

impl Queue {
    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// The pipeline's `key(payload)`.
    fn key(event: &Value) -> Option<Vec<u16>> {
        let kind = member(event, "type");
        let properties = member(event, "properties");
        if kind.is_str("session.status") {
            return key_of(&[&member(&properties, "sessionID")], "session.status:");
        }
        if kind.is_str("lsp.updated") {
            return Some(s("lsp.updated").to_vec());
        }
        if kind.is_str("message.part.delta") {
            let parts = [member(&properties, "messageID"), member(&properties, "partID"), member(&properties, "field")];
            return key_of(&[&parts[0], &parts[1], &parts[2]], "message.part.delta:");
        }
        if kind.is_str("message.part.updated") {
            let part = member(&properties, "part");
            let (message_id, id) = (member(&part, "messageID"), member(&part, "id"));
            if truthy(&message_id) && truthy(&id) {
                return key_of(&[&message_id, &id], "message.part.updated:");
            }
        }
        None
    }

    /// `enqueueEvent`'s queue half: the invalidations, the coalescing and the push. Returns whether the event is a
    /// streaming one and whether the queue must flush now (`STREAMING_FLUSH_QUEUE_DEPTH`).
    pub fn enqueue(&mut self, event: Value) -> Result<(bool, bool), Failure> {
        let kind = member(&event, "type");
        let properties = member(&event, "properties");
        if kind.is_str("message.part.delta") {
            let (message_id, part_id) = (member(&properties, "messageID"), member(&properties, "partID"));
            if truthy(&message_id)
                && truthy(&part_id)
                && let Some(key) = key_of(&[&message_id, &part_id], "message.part.updated:")
            {
                self.coalesced.remove(&key);
            }
        }
        if kind.is_str("message.part.updated") {
            let part = member(&properties, "part");
            let (message_id, id) = (member(&part, "messageID"), member(&part, "id"));
            if truthy(&message_id)
                && truthy(&id)
                && let Some(mut prefix) = key_of(&[&message_id, &id], "message.part.delta:")
            {
                prefix.push(u16::from(b':'));
                self.coalesced.retain(|key, _| !key.starts_with(&prefix));
            }
        }
        let streaming = is_streaming(&event);
        if let Some(key) = Queue::key(&event) {
            if let Some(&at) = self.coalesced.get(&key) {
                if kind.is_str("message.part.delta") {
                    let previous = member(&member(&self.events[at], "properties"), "delta");
                    let field = match member(&properties, "field") {
                        field @ Value::String(_) => field,
                        _ => Value::String(Str::default()),
                    };
                    let delta = coalesce(&field, &previous, &member(&properties, "delta"))?;
                    let merged_properties = shallow_copy(&properties);
                    put(&merged_properties, "delta", delta);
                    let merged = shallow_copy(&event);
                    put(&merged, "properties", merged_properties);
                    self.events[at] = merged;
                } else {
                    self.events[at] = event;
                }
                return Ok((streaming, streaming && self.events.len() >= STREAMING_FLUSH_QUEUE_DEPTH));
            }
            self.coalesced.insert(key, self.events.len());
        }
        self.events.push(event);
        Ok((streaming, streaming && self.events.len() >= STREAMING_FLUSH_QUEUE_DEPTH))
    }

    /// The flush: every queued event, in order; the queue empty again.
    pub fn take(&mut self) -> Vec<Value> {
        self.coalesced.clear();
        std::mem::take(&mut self.events)
    }
}
