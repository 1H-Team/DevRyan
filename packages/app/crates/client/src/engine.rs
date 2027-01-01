//! The client engine as this crate drives it. Its values are `Rc` and stay on
//! the thread that made them; nothing outside this module sees one, except as
//! an opaque [`Value`] handed back.
//!
//! The global sessions store holds every session of every project; the
//! directory reducer holds what a session is doing. The reducer's state is one
//! for all directories: what is read from it goes by the session's id, which
//! is unique, so an event whose directory is written another way than the
//! session's still arrives. A slice that shows a conversation needs states by
//! directory, with messages in them; this one keeps none but the user's.

use devryan_client_engine::ctx::{Ctx, Halted, Host, Jobs};
use devryan_client_engine::families::{self, Instance};
use devryan_client_engine::js::{self, Js, Kind, Obj, Str, get_opt, json_parse, s, truthy};

pub use devryan_client_engine::js::Value;

/// The engine did not take what it was given. Never says what that was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused;

/// The lists as the store holds them.
pub struct Lists {
    pub active: Vec<Value>,
    pub archived: Vec<Value>,
}

pub struct Engine {
    store: Box<dyn Instance>,
    reducer: Box<dyn Instance>,
    display: Box<dyn Instance>,
    titles: Box<dyn Instance>,
    state: Value,
    callbacks: Value,
}

/// What the reducer writes for each event it is given here (`createEventDraft` of `sync/event-batch.ts`).
fn written(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "session.status" | "session.idle" | "session.error" => &["session_status"],
        "permission.asked" | "permission.replied" => &["permission"],
        "question.asked" | "question.replied" | "question.rejected" => &["question"],
        "message.updated" | "message.removed" => &["message", "part"],
        _ => return None,
    })
}

fn string(text: &str) -> Value {
    Value::str(text)
}

/// JSON text by the engine's own parser.
pub fn parse(bytes: &[u8]) -> Result<Value, Refused> {
    let text = std::str::from_utf8(bytes).map_err(|_| Refused)?;
    json_parse(&text.encode_utf16().collect::<Vec<_>>()).map_err(|_| Refused)
}

/// A string member, or nothing.
pub fn text(value: &Value, key: &str) -> Option<String> {
    match get_opt(value, key) {
        Value::String(text) => Some(String::from_utf16_lossy(&text)),
        _ => None,
    }
}

pub fn member(value: &Value, key: &str) -> Value {
    get_opt(value, key)
}

/// The elements of an array; nothing for anything else.
pub fn elements(value: &Value) -> Option<Vec<Value>> {
    value.as_object().filter(|object| object.is_array()).and_then(Obj::present_elements)
}

pub fn array(items: Vec<Value>) -> Value {
    Value::Object(Obj::array(items))
}

/// `Number(value)` of a finite number or a string that is one (`toFiniteNumber` of the sidebar's `utils.tsx`).
pub fn number(value: &Value) -> Option<f64> {
    let number = match value {
        Value::Number(number) => *number,
        Value::String(text) if !js::string::trim(text).is_empty() => js::to_number(value),
        _ => return None,
    };
    number.is_finite().then_some(number)
}

/// The engine's name of an object, stable while it lives.
pub fn identity(value: &Value) -> Option<u64> {
    value.as_object().map(Obj::id)
}

impl Engine {
    /// `None` when the engine lacks a family this needs, which is a build's mistake.
    pub fn new() -> Option<Self> {
        let open = |name| families::family(name).map(families::Family::open);
        let state = Obj::object();
        for list in ["session", "agent", "command", "lsp"] {
            js::set(&state, s(list), Value::Object(Obj::array(vec![])));
        }
        for map in [
            "session_status",
            "session_diff",
            "todo",
            "permission",
            "question",
            "session_user_activity",
            "revert_transaction",
            "message",
            "part",
        ] {
            js::set(&state, s(map), Value::Object(Obj::object()));
        }
        js::set(&state, s("limit"), Value::Number(5.0));
        let resolve = Kind::Function {
            name: s("resolveSessionIDForMessage"),
            port: Some(s("resolveSessionIDForMessage")),
        };
        let callbacks = Obj::object();
        js::set(
            &callbacks,
            s("resolveSessionIDForMessage"),
            Value::Object(Obj::new(resolve, Default::default())),
        );
        Some(Self {
            store: open("global-sessions-store")?,
            reducer: open("reducer")?,
            display: open("display-session")?,
            titles: open("session-titles")?,
            state: Value::Object(state),
            callbacks: Value::Object(callbacks),
        })
    }

    /// The revision a list is asked for at: events after it win over that list.
    pub fn revision(&mut self) -> Result<Value, Refused> {
        self.export("captureGlobalSessionLifecycleRevision", &[])
    }

    /// The lists became what the server answered to a request made at `revision`.
    pub fn replace(&mut self, records: Vec<Value>, revision: &Value, now: f64) -> Result<(), Refused> {
        let (mut active, mut archived) = (vec![], vec![]);
        for record in records {
            // A record that is no session is left out, as today's `decodeDisplaySessionList` leaves it out.
            let Ok(session) = call(&mut *self.display, "decodeDisplaySession", &[record], now) else {
                continue;
            };
            if !truthy(&session) {
                continue;
            }
            let list = if truthy(&member(&member(&session, "time"), "archived")) {
                &mut archived
            } else {
                &mut active
            };
            list.push(session);
        }
        let whole = Obj::object_from(vec![(s("activeComplete"), Value::Bool(true)), (s("archivedComplete"), Value::Bool(true))]);
        let lists = [Value::Object(Obj::array(active)), Value::Object(Obj::array(archived))];
        let [active, archived] = lists;
        self.action(
            "applySnapshot",
            &[active, archived, string("ready"), Value::Object(whole), revision.clone()],
            now,
        )
    }

    /// `session.created` and `session.updated`: whether the event held a session.
    pub fn upsert(&mut self, properties: &Value, now: f64) -> Result<(), Refused> {
        let session = call(&mut *self.display, "decodeSessionEventInfo", std::slice::from_ref(properties), now)?;
        if !truthy(&session) {
            return Err(Refused);
        }
        let event = Obj::object_from(vec![(s("type"), string("upsert")), (s("session"), session)]);
        self.export("applyGlobalSessionLifecycleEvent", &[Value::Object(event)]).map(|_| ())
    }

    pub fn delete(&mut self, session: &str) -> Result<(), Refused> {
        let event = Obj::object_from(vec![(s("type"), string("delete")), (s("sessionID"), string(session))]);
        self.export("applyGlobalSessionLifecycleEvent", &[Value::Object(event)])?;
        for slice in ["session_status", "permission", "question", "session_user_activity", "message"] {
            self.edit(slice, |map| js::delete(map, &s(session)));
        }
        Ok(())
    }

    pub fn lists(&mut self) -> Lists {
        let state = self.store_state();
        let list = |key| elements(&member(&state, key)).unwrap_or_default();
        Lists {
            active: list("activeSessions"),
            archived: list("archivedSessions"),
        }
    }

    /// Hands an event to the directory reducer. `Ok(false)`: it changed nothing, or is of no use here.
    pub fn reduce(&mut self, kind: &str, event: &Value, now: f64) -> Result<bool, Refused> {
        let Some(slices) = written(kind) else { return Ok(false) };
        let draft = js::spread(&self.state);
        for slice in slices {
            js::set(&draft, s(slice), Value::Object(js::spread(&member(&self.state, slice))));
        }
        let draft = Value::Object(draft);
        let changed = call(
            &mut *self.reducer,
            "applyDirectoryEvent",
            &[draft.clone(), event.clone(), self.callbacks.clone()],
            now,
        )?;
        let changed = matches!(changed, Value::Bool(true)) || truthy(&member(&changed, "changed"));
        if changed {
            self.state = draft;
        }
        Ok(changed)
    }

    /// What the reducer holds of a session in one of its maps.
    pub fn held(&self, slice: &str, session: &str) -> Value {
        member(&member(&self.state, slice), session)
    }

    /// The sessions a map has an entry for.
    pub fn holds(&self, slice: &str) -> Vec<String> {
        member(&self.state, slice)
            .as_object()
            .map_or_else(Vec::new, |map| js::own_keys(map).iter().map(|key| String::from_utf16_lossy(key)).collect())
    }

    /// Puts what the server answered in the place of what the reducer held; `None` takes the entry away.
    pub fn put(&mut self, slice: &str, session: &str, value: Option<Value>) {
        self.edit(slice, |map| match value {
            Some(value) => js::set(map, s(session), value),
            None => js::delete(map, &s(session)),
        });
    }

    /// The title a session is shown with (`resolveDisplaySessionTitle`), for a list that knows no message.
    pub fn title(&mut self, session: &Value) -> Result<String, Refused> {
        let input = Obj::object_from(vec![(s("title"), member(session, "title")), (s("fallback"), string("Untitled Session"))]);
        match call(&mut *self.titles, "resolveDisplaySessionTitle", &[Value::Object(input)], 0.0)? {
            Value::String(title) => Ok(String::from_utf16_lossy(&title)),
            _ => Err(Refused),
        }
    }

    fn edit(&mut self, slice: &str, change: impl FnOnce(&Obj)) {
        let map = js::spread(&member(&self.state, slice));
        change(&map);
        let state = js::spread(&self.state);
        js::set(&state, s(slice), Value::Object(map));
        self.state = Value::Object(state);
    }

    fn store_state(&mut self) -> Value {
        self.store.store().map_or(Value::Undefined, |store| member(&store.state(), "store"))
    }

    fn export(&mut self, name: &str, arguments: &[Value]) -> Result<Value, Refused> {
        let function = self.store.store().and_then(|store| store.export(name));
        self.invoke(function.as_ref().and_then(Value::as_object).cloned(), arguments, 0.0)
    }

    fn action(&mut self, name: &str, arguments: &[Value], now: f64) -> Result<(), Refused> {
        let function = member(&self.store_state(), name).as_object().cloned();
        self.invoke(function, arguments, now).map(|_| ())
    }

    fn invoke(&mut self, function: Option<Obj>, arguments: &[Value], now: f64) -> Result<Value, Refused> {
        let (Some(function), Some(store)) = (function, self.store.store()) else {
            return Err(Refused);
        };
        with(now, |ctx| store.invoke(ctx, &function, arguments))
    }
}

fn call(family: &mut dyn Instance, export: &str, arguments: &[Value], now: f64) -> Result<Value, Refused> {
    with(now, |ctx| family.call(ctx, export, arguments))
}

fn with(now: f64, run: impl FnOnce(&mut Ctx<'_>) -> Option<Js>) -> Result<Value, Refused> {
    let mut answers = Answers { halted: false };
    let mut jobs = Jobs::default();
    let result = run(&mut Ctx::new(Some(now), &mut answers, &mut jobs));
    match result {
        Some(Ok(value)) if !answers.halted => Ok(value),
        _ => Err(Refused),
    }
}

/// What answers the families' ports: the reducer's with no stop, no revert and no debug log armed. Anything
/// else is refused and the call fails; nothing is guessed.
struct Answers {
    halted: bool,
}

impl Answers {
    fn halt(&mut self) -> Halted {
        self.halted = true;
        Halted
    }
}

fn starts_with(text: &Str, prefix: &str) -> bool {
    text.starts_with(&prefix.encode_utf16().collect::<Vec<_>>())
}

impl Host for Answers {
    fn port(&mut self, port: &str, args: &[Value], _jobs: &mut Jobs) -> Result<Js, Halted> {
        match port {
            "clearAbortGuard" => Ok(Ok(Value::Undefined)),
            "filterSessionStatusThroughAbortGuard" => Ok(Ok(args.get(1).cloned().unwrap_or(Value::Undefined))),
            "isCommittedRevertResendInFlight" => Ok(Ok(Value::Bool(false))),
            _ => Err(self.halt()),
        }
    }

    fn draw(&mut self, _source: &str) -> Result<Value, Halted> {
        Err(self.halt())
    }

    fn port_object(&mut self, export: &str) -> Result<Value, Halted> {
        if export == "syncDebug" {
            return Ok(Value::Object(Obj::new(Kind::Port(s(export)), Default::default())));
        }
        Err(self.halt())
    }

    fn port_member(&mut self, port: &Str, key: &Str) -> Result<Value, Halted> {
        let name: Str = [&port[..], &[u16::from(b'.')], &key[..]].concat().into();
        // `syncDebug.<category>` is an object of methods; its members are the methods.
        if **port == *s("syncDebug") {
            return Ok(Value::Object(Obj::new(Kind::Port(name), Default::default())));
        }
        if starts_with(port, "syncDebug.") {
            let method = Kind::Function {
                name: key.clone(),
                port: Some(name),
            };
            return Ok(Value::Object(Obj::new(method, Default::default())));
        }
        Err(self.halt())
    }

    fn call_port(&mut self, port: &Str, _args: &[Value], _jobs: &mut Jobs) -> Result<Js, Halted> {
        // No event with a message's id alone comes here, so none has to be found.
        if starts_with(port, "syncDebug.") || **port == *s("resolveSessionIDForMessage") {
            return Ok(Ok(Value::Undefined));
        }
        Err(self.halt())
    }

    fn refuse(&mut self, _detail: String) -> Halted {
        self.halt()
    }

    fn injected(&mut self, _function: &Obj) -> Option<Str> {
        None
    }

    fn clock(&mut self, _source: &str, now: Option<f64>) -> Result<Value, Halted> {
        Ok(Value::Number(now.unwrap_or(f64::NAN)))
    }

    /// The store tells of a change: whoever changed it looks at the lists afterwards.
    fn notify(&mut self, _state: &Value, _previous: &Value) -> Result<(), Halted> {
        Ok(())
    }

    fn set_timer(&mut self, _callback: &Value, _args: &[Value], _delay: &Value, _repeat: bool) -> Result<Value, Halted> {
        Err(self.halt())
    }

    fn clear_timer(&mut self, _handle: &Value) -> Result<(), Halted> {
        Err(self.halt())
    }
}
