//! `packages/ui/src/stores/useTodosPersistStore.ts` (family `todos-persist-store`, package C17): the last todo list
//! per session, a zustand store behind the persist middleware (`persist.rs`; name `devryan-session-todos`, version 1,
//! the sessions alone persisted) with two actions in its state. A write keeps the caller's array itself and stamps
//! the clock (`Date.now()`, a clock effect); an empty or missing list removes the session, and removing a session
//! that holds nothing hands back the state itself (no notification, but the middleware still writes). Above fifty
//! sessions the least recently touched are dropped, by a stable sort on the touch time, which can drop the session
//! just written.

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Proto, Value, get, get_value_key_opt, own_entries, sort_by, to_number, to_primitive_number, to_property_key, truthy};
use crate::plant;

use super::persist;
use super::store::{Callable, Core, StoreFamily, Unit, read, record};

pub struct TodosPersistStore {
    /// The storage port object the persist middleware took while the module loaded.
    storage: Value,
}

const NAME: &str = "devryan-session-todos";
const MAX_SESSIONS: usize = 50;

/// `{ ...map }` as a fresh plain object.
fn copy(map: &Value) -> Props {
    let mut props = Props::default();
    crate::js::spread_into(&mut props, map);
    props
}

/// `evictOldest(sessions)`: the same object when at most fifty; else a copy without the least recently touched.
fn evict_oldest(sessions: &Value) -> Js {
    let Value::Object(object) = sessions else {
        return Ok(sessions.clone());
    };
    let entries = own_entries(object);
    let limit = if plant::on("todos-limit-off-by-one") {
        MAX_SESSIONS - 1
    } else {
        MAX_SESSIONS
    };
    if entries.len() <= limit {
        return Ok(sessions.clone());
    }
    // `ids.map((id) => [id, sessions[id].touchedAt]).sort((a, b) => a[1] - b[1])`: sorted here as the indexes of the
    // pairs, the comparator reading each pair's touch time as the subtraction converts it (V8's TimSort, `sort_by`).
    let mut touched = Vec::with_capacity(entries.len());
    for (_, record) in &entries {
        if record.is_nullish() {
            return Err(crate::js::not_an_object(record, "sessions[id].touchedAt"));
        }
        touched.push(to_number(&to_primitive_number(&get(record, "touchedAt", "sessions[id].touchedAt")?)?));
    }
    let mut order: Vec<Value> = (0..entries.len()).map(|index| Value::Number(index as f64)).collect();
    let index_of = |value: &Value| match value {
        Value::Number(index) => *index as usize,
        _ => unreachable!("the order holds indexes"),
    };
    sort_by(&mut order, &mut |left, right| {
        let difference = touched[index_of(left)] - touched[index_of(right)];
        Ok(if plant::on("todos-evicts-newest") { -difference } else { difference })
    })?;
    let drop_count = entries.len() - limit;
    let mut next = copy(sessions);
    for index in order.iter().take(drop_count) {
        next.remove(&entries[index_of(index)].0);
    }
    Ok(Value::Object(Obj::new(Kind::Object(Proto::Object), next)))
}

impl TodosPersistStore {
    /// `setSessionTodos(sessionId, todos)`.
    fn set_session_todos(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: &Value, todos: &Value) -> Js<()> {
        if !truthy(session_id) {
            return Ok(());
        }
        let empty = !truthy(todos) || {
            let length = get(todos, "length", "todos.length")?;
            matches!(length, Value::Number(n) if n == 0.0)
        };
        let now = if empty { Value::Undefined } else { ctx.date_now()? };
        unit.core.update(ctx, |state| {
            let sessions = read(state, "sessions", "state.sessions")?;
            let key = to_property_key(session_id)?;
            let mut next = copy(&sessions);
            if empty {
                if !next.has(&key) && !plant::on("todos-absent-clear-notifies") {
                    return Ok(state.clone());
                }
                next.remove(&key);
                return Ok(record(&[("sessions", Value::Object(Obj::new(Kind::Object(Proto::Object), next)))]));
            }
            let kept = if plant::on("todos-list-copied") {
                Value::Object(Obj::array(todos.as_object().and_then(Obj::present_elements).unwrap_or_default()))
            } else {
                todos.clone()
            };
            next.set(key, record(&[("todos", kept), ("touchedAt", now.clone())]));
            let next = Value::Object(Obj::new(Kind::Object(Proto::Object), next));
            let next = if plant::on("todos-eviction-skipped") { next } else { evict_oldest(&next)? };
            Ok(record(&[("sessions", next)]))
        })?;
        Self::persist(unit, ctx)?;
        Ok(())
    }
}

impl StoreFamily for TodosPersistStore {
    const STORE: &'static str = "useTodosPersistStore";
    const EXPORTS: &'static [&'static str] = &[];
    const BINDINGS: &'static [&'static str] = &[];
    const LET_BINDINGS: &'static [&'static str] = &[];
    const LOADS_THROUGH_PORTS: bool = true;
    const PERSISTED: bool = true;

    fn load(core: &mut Core) -> Self {
        let members = vec![
            ("sessions", record(&[])),
            ("setSessionTodos", core.action("setSessionTodos", "setSessionTodos")),
            ("getSessionTodos", core.action("getSessionTodos", "getSessionTodos")),
        ];
        core.init(record(&members));
        TodosPersistStore { storage: Value::Undefined }
    }

    fn loaded(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        unit.family.storage = persist::hydrate(&mut unit.core, ctx, NAME, &persist::Hydration::plain(1.0))?;
        Ok(())
    }

    fn bindings(&self) -> Vec<Value> {
        Vec::new()
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    /// `partialize: (state) => ({ sessions: state.sessions })`, written with version 1.
    fn persist(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js {
        let state = unit.core.state();
        let sessions = read(&state, "sessions", "state.sessions")?;
        let storage = unit.family.storage.clone();
        persist::write(ctx, &storage, NAME, 1.0, record(&[("sessions", sessions)]))
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let session_id = super::arg(args, 0);
        match callable {
            Callable::Action("setSessionTodos") => Self::set_session_todos(unit, ctx, &session_id, &super::arg(args, 1))?,
            // `getSessionTodos(sessionId)`: `get().sessions[sessionId]?.todos`, undefined for an empty id.
            Callable::Action("getSessionTodos") => {
                if !truthy(&session_id) {
                    return Ok(Value::Undefined);
                }
                let sessions = read(&unit.core.state(), "sessions", "get().sessions")?;
                if sessions.is_nullish() {
                    return Err(crate::js::not_an_object(&sessions, "get().sessions[sessionId]"));
                }
                let record = get_value_key_opt(&sessions, &session_id)?;
                if record.is_nullish() {
                    return Ok(Value::Undefined);
                }
                return get(&record, "todos", "get().sessions[sessionId].todos");
            }
            _ => {}
        }
        Ok(Value::Undefined)
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<TodosPersistStore>::load())
}
