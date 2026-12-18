//! `packages/ui/src/sync/message-pagination-store.ts` (family `message-pagination-store`, package C16a): the shared
//! session message pagination and load coalescing. Its state is four module bindings (the port map's module state):
//! `paginationStore`, a zustand vanilla store (`createStore`) held in a module binding (the port map's
//! `moduleState.stores`: its value in the state is the store's state `{ byKey: Map }`, which the unit's `core` keeps;
//! no listener of the recorder's is on it), the Maps `inflight` and `activeTokens` keyed by
//! `` `${normalizeDirectory(directory)}\n${sessionID}` ``, and `nextToken`, a `let` binding. Every read of a
//! pagination is the store's state; an unknown key reads the module's one frozen default.
//!
//! `runSessionMessageLoad` is not reproduced: it hands its caller's task to a promise job, and no port declares that
//! task, so a call refuses (inconclusive, never a guessed promise); no judged case calls it (its tests are waived as
//! unrecordable).

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Proto, Str, Value, error, get, iterate, s, spread_into, strict_equals, string, to_string, truthy};
use crate::plant;

use super::arg;
use super::store::{Callable, Core, StoreFamily, Unit, map_delete, map_entries, map_get, map_of, map_set, new_map, new_set, record, set_add, set_has};

/// The module's function exports, in module order.
pub const EXPORTS: &[&str] = &[
    "getSessionMessagePagination",
    "setSessionMessagePagination",
    "runSessionMessageLoad",
    "isSessionMessageLoadCurrent",
    "clearSessionMessagePagination",
    "clearSessionMessagePaginationDirectory",
    "getSessionMessagePaginationStoreForTest",
    "resetSessionMessagePaginationStoreForTest",
];

/// The fields of a pagination, in the default's order (`paginationEqual` compares these).
const FIELDS: &[&str] = &["limit", "cursor", "complete", "loading", "initialized"];

/// The module: the in-flight loads, their tokens, the next token and the frozen default (the store is the unit's
/// `core`).
pub struct MessagePaginationStore {
    inflight: Value,
    active_tokens: Value,
    next_token: Value,
    /// `DEFAULT_SESSION_MESSAGE_PAGINATION`: one object, handed out by identity.
    default: Value,
}

/// A fresh plain object.
fn plain(props: Props) -> Value {
    Value::Object(Obj::new(Kind::Object(Proto::Object), props))
}

/// `normalizeDirectory(directory)`: `directory.trim().replace(/\\/g, "/")`, then `.replace(/\/+$/, "") || "/"`.
fn normalize_directory(directory: &Value) -> Js<Str> {
    let Value::String(text) = directory else {
        return Err(match directory {
            Value::Undefined | Value::Null => crate::js::not_an_object(directory, "directory"),
            _ => error("TypeError", "client-engine: directory.trim is not a function"),
        });
    };
    let slash = u16::from(b'/');
    let backslash = u16::from(b'\\');
    let mut units: Vec<u16> = string::trim(text).to_vec();
    if !plant::on("message-pagination-backslash-kept") {
        for unit in &mut units {
            if *unit == backslash {
                *unit = slash;
            }
        }
    }
    let mut end = units.len();
    if !plant::on("message-pagination-trailing-slash-kept") {
        while end > 0 && units[end - 1] == slash {
            end -= 1;
        }
    }
    units.truncate(end);
    if units.is_empty() {
        return Ok(s("/"));
    }
    Ok(units.into())
}

/// `keyFor(directory, sessionID)`: `` `${normalizeDirectory(directory)}\n${sessionID}` ``.
fn key_for(directory: &Value, session_id: &Value) -> Js {
    let directory = normalize_directory(directory)?;
    let session_id = to_string(session_id)?;
    let separator = if plant::on("message-pagination-key-unseparated") { s("") } else { s("\n") };
    Ok(Value::String([&directory[..], &separator[..], &session_id[..]].concat().into()))
}

/// `new Map(map)`.
fn map_copy(map: &Value, expression: &str) -> Js {
    let copy = new_map();
    for (key, value) in map_entries(map, expression)? {
        map_set(&copy, key, value, expression)?;
    }
    Ok(copy)
}

/// `map.clear()`.
fn map_clear(map: &Value, expression: &str) -> Js<()> {
    let map = map_of(map, "clear", expression)?;
    if let Kind::Map(entries) = &mut map.borrow_mut().kind {
        entries.clear();
    }
    Ok(())
}

/// `paginationStore.getState().byKey`.
fn by_key(core: &Core) -> Js {
    get(&core.state(), "byKey", "paginationStore.getState().byKey")
}

impl MessagePaginationStore {
    /// `byKey.get(key) ?? DEFAULT_SESSION_MESSAGE_PAGINATION`.
    fn current(&self, core: &Core, key: &Value) -> Js {
        let found = map_get(&by_key(core)?, key, "paginationStore.getState().byKey")?;
        Ok(if found.is_nullish() { self.default.clone() } else { found })
    }
}

/// `paginationEqual(left, right)`: the five fields compared with `===`.
fn pagination_equal(left: &Value, right: &Value) -> Js<bool> {
    let fields = if plant::on("message-pagination-equal-ignores-cursor") {
        &["limit", "complete", "loading", "initialized"][..]
    } else {
        FIELDS
    };
    for field in fields {
        if !strict_equals(&get(left, field, "left")?, &get(right, field, "right")?) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `setSessionMessagePagination(directory, sessionID, patch)`.
fn set_pagination(unit: &mut Unit<MessagePaginationStore>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js {
    let key = key_for(&arg(args, 0), &arg(args, 1))?;
    let current = unit.family.current(&unit.core, &key)?;
    let mut props = Props::default();
    spread_into(&mut props, &current);
    spread_into(&mut props, &arg(args, 2));
    let next = plain(props);
    if pagination_equal(&current, &next)? && !plant::on("message-pagination-no-op-written") {
        return Ok(current);
    }
    let written = next.clone();
    unit.core.update(ctx, |state| {
        let by_key = map_copy(&get(state, "byKey", "state.byKey")?, "state.byKey")?;
        map_set(&by_key, key.clone(), written, "byKey")?;
        Ok(record(&[("byKey", by_key)]))
    })?;
    Ok(next)
}

/// `clearSessionMessagePagination(directory, sessionIDs)`.
fn clear_pagination(unit: &mut Unit<MessagePaginationStore>, ctx: &mut Ctx<'_>, directory: &Value, session_ids: &Value) -> Js {
    let keys = new_set();
    let mut ordered: Vec<Value> = Vec::new();
    for session_id in iterate(session_ids, "sessionIDs")? {
        if !truthy(&session_id) && !plant::on("message-pagination-empty-id-cleared") {
            continue;
        }
        let key = key_for(directory, &session_id)?;
        if !set_has(&keys, &key, "keys")? {
            set_add(&keys, key.clone(), "keys")?;
            ordered.push(key);
        }
    }
    if ordered.is_empty() {
        return Ok(Value::Undefined);
    }
    for key in &ordered {
        map_delete(&unit.family.inflight, key, "inflight")?;
        if !plant::on("message-pagination-clear-keeps-token") {
            map_delete(&unit.family.active_tokens, key, "activeTokens")?;
        }
    }
    unit.core.update(ctx, |state| {
        let current = get(state, "byKey", "state.byKey")?;
        let mut copy: Option<Value> = None;
        for key in &ordered {
            if !super::store::map_has(&current, key, "state.byKey")? {
                continue;
            }
            if copy.is_none() {
                copy = Some(map_copy(&current, "state.byKey")?);
            }
            if let Some(by_key) = &copy {
                map_delete(by_key, key, "byKey")?;
            }
        }
        Ok(match copy {
            Some(by_key) => record(&[("byKey", by_key)]),
            None if plant::on("message-pagination-clear-always-fresh") => record(&[("byKey", current)]),
            None => state.clone(),
        })
    })?;
    Ok(Value::Undefined)
}

/// `clearSessionMessagePaginationDirectory(directory)`: the keys of the store and the two Maps, each once in
/// first-seen order (a Set of their spread), that start with `${normalizeDirectory(directory)}\n`, cleared by their
/// session ids (the rest of the key).
fn clear_directory(unit: &mut Unit<MessagePaginationStore>, ctx: &mut Ctx<'_>, directory: &Value) -> Js {
    let separator = if plant::on("message-pagination-prefix-unbounded") { s("") } else { s("\n") };
    let prefix: Str = [&normalize_directory(directory)?[..], &separator[..]].concat().into();
    let mut keys: Vec<Value> = Vec::new();
    let sources = [
        (by_key(&unit.core)?, "paginationStore.getState().byKey"),
        (unit.family.inflight.clone(), "inflight"),
        (unit.family.active_tokens.clone(), "activeTokens"),
    ];
    for (map, expression) in &sources {
        for (key, _) in map_entries(map, expression)? {
            if !keys.iter().any(|known| crate::js::same_value_zero(known, &key)) {
                keys.push(key);
            }
        }
    }
    let mut session_ids = Vec::new();
    for key in keys {
        let Value::String(text) = &key else {
            return Err(error("TypeError", "client-engine: key.startsWith is not a function"));
        };
        if text.starts_with(&prefix) {
            session_ids.push(Value::String(text[prefix.len()..].to_vec().into()));
        }
    }
    clear_pagination(unit, ctx, directory, &Value::Object(Obj::array(session_ids)))
}

/// `resetSessionMessagePaginationStoreForTest()`: `setState({ byKey: new Map() })` (merged), the two Maps cleared,
/// `nextToken = 1`.
fn reset(unit: &mut Unit<MessagePaginationStore>, ctx: &mut Ctx<'_>) -> Js {
    unit.core.set(ctx, record(&[("byKey", new_map())]), &Value::Undefined)?;
    map_clear(&unit.family.inflight, "inflight")?;
    map_clear(&unit.family.active_tokens, "activeTokens")?;
    if !plant::on("message-pagination-reset-keeps-token") {
        unit.family.next_token = Value::Number(1.0);
    }
    Ok(Value::Undefined)
}

impl StoreFamily for MessagePaginationStore {
    const STORE: &'static str = "";
    const HAS_STORE: bool = false;
    const EXPORTS: &'static [&'static str] = EXPORTS;
    const BINDINGS: &'static [&'static str] = &["paginationStore", "inflight", "activeTokens", "nextToken"];
    const LET_BINDINGS: &'static [&'static str] = &["paginationStore", "nextToken"];
    const STORE_BINDING: Option<&'static str> = Some("paginationStore");

    /// The module loads: `DEFAULT_SESSION_MESSAGE_PAGINATION` frozen, `createStore(() => ({ byKey: new Map() }))`,
    /// two empty Maps and `nextToken = 1`.
    fn load(core: &mut Core) -> Self {
        core.init(record(&[("byKey", new_map())]));
        let default = record(&[
            ("limit", Value::Number(200.0)),
            ("cursor", Value::Undefined),
            ("complete", Value::Bool(false)),
            ("loading", Value::Bool(false)),
            ("initialized", Value::Bool(false)),
        ]);
        MessagePaginationStore {
            inflight: new_map(),
            active_tokens: new_map(),
            next_token: Value::Number(1.0),
            default,
        }
    }

    fn bindings(&self) -> Vec<Value> {
        // The store binding's value is the store's state (`Unit::state` puts it in place).
        vec![Value::Undefined, self.inflight.clone(), self.active_tokens.clone(), self.next_token.clone()]
    }

    fn assign(&mut self, name: &str, value: Value) {
        if name == "nextToken" {
            self.next_token = value;
        }
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        match callable {
            Callable::Export("getSessionMessagePagination") => {
                let key = key_for(&arg(args, 0), &arg(args, 1))?;
                unit.family.current(&unit.core, &key)
            }
            Callable::Export("setSessionMessagePagination") => set_pagination(unit, ctx, args),
            Callable::Export("runSessionMessageLoad") => {
                Err(ctx.refuse("runSessionMessageLoad hands its caller's task to a promise job, and no port declares that task: not reproduced".into()))
            }
            Callable::Export("isSessionMessageLoadCurrent") => {
                let key = key_for(&arg(args, 0), &arg(args, 1))?;
                let token = map_get(&unit.family.active_tokens, &key, "activeTokens")?;
                Ok(Value::Bool(
                    strict_equals(&token, &arg(args, 2)) || plant::on("message-pagination-load-always-current"),
                ))
            }
            Callable::Export("clearSessionMessagePagination") => clear_pagination(unit, ctx, &arg(args, 0), &arg(args, 1)),
            Callable::Export("clearSessionMessagePaginationDirectory") => clear_directory(unit, ctx, &arg(args, 0)),
            Callable::Export("getSessionMessagePaginationStoreForTest") => Ok(unit.core.vanilla_api()),
            Callable::Export("resetSessionMessagePaginationStoreForTest") => reset(unit, ctx),
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<MessagePaginationStore>::load())
}
