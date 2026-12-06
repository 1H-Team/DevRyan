//! `packages/ui/src/sync/session-selectors.ts` (family `session-selectors`, package C12): stable session selectors
//! and the session-branch subscription. `EMPTY_SESSION_CHILDREN` is one array per module (its identity is what the
//! selectors hand back), kept by the unit. `subscribeToSessionBranch` calls the caller's `store.subscribe` (an
//! injected port) with a listener this engine makes (`Kind::Closure`), which calls the caller's `notify` (an injected
//! port) when the session branch changed.

use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{Js, Obj, Value, get, get_key, get_opt, iterate, strict_equals, truthy};
use crate::plant;

use super::projection::find;
use super::{Injected, Instance, arg};

pub const EXPORTS: &[&str] = &[
    "selectSessionById",
    "selectSessionDirectoryById",
    "selectSessionChildren",
    "subscribeToSessionBranch",
];

pub const INJECTED: &[Injected] = &[
    Injected {
        entry: "subscribeToSessionBranch",
        member: None,
        arg: 0,
        key: Some("subscribe"),
        name: "subscribe",
        only_function: false,
        collections: false,
    },
    Injected {
        entry: "subscribeToSessionBranch",
        member: None,
        arg: 1,
        key: None,
        name: "notify",
        only_function: false,
        collections: false,
    },
];

/// The family's unit: the module's `EMPTY_SESSION_CHILDREN` and the listeners it made.
pub struct SessionSelectors {
    empty: Obj,
    made: Vec<Obj>,
}

/// `selectSessionById(sessions, sessionID)`.
fn select_session_by_id(sessions: &Value, session_id: &Value) -> Js {
    if !truthy(session_id) && !plant::on("session-selectors-empty-id-searched") {
        return Ok(Value::Undefined);
    }
    find(sessions, "sessions.find", &mut |session| {
        Ok(strict_equals(&get(session, "id", "session.id")?, session_id) != plant::on("session-selectors-match-inverted"))
    })
}

/// `selectSessionDirectoryById(sessions, sessionID)`.
fn select_session_directory_by_id(sessions: &Value, session_id: &Value) -> Js {
    let session = select_session_by_id(sessions, session_id)?;
    let directory = get_opt(
        &session,
        if plant::on("session-selectors-directory-key") {
            "worktree"
        } else {
            "directory"
        },
    );
    Ok(if directory.is_nullish() { Value::Undefined } else { directory })
}

impl SessionSelectors {
    /// `selectSessionChildren(sessions, parentID, previous = EMPTY_SESSION_CHILDREN)`.
    fn select_session_children(&self, sessions: &Value, parent_id: &Value, previous: &Value) -> Js {
        let empty = Value::Object(self.empty.clone());
        let previous = if matches!(previous, Value::Undefined) {
            empty.clone()
        } else {
            previous.clone()
        };
        if !truthy(parent_id) {
            return Ok(empty);
        }
        let mut next = Vec::new();
        for session in iterate(sessions, "sessions")? {
            if strict_equals(&get(&session, "parentID", "session.parentID")?, parent_id) != plant::on("session-selectors-children-inverted") {
                next.push(session);
            }
        }
        if next.is_empty() && !plant::on("session-selectors-empty-fresh") {
            return Ok(empty);
        }
        let previous_length = get(&previous, "length", "previous.length")?;
        if strict_equals(&previous_length, &Value::Number(next.len() as f64)) && !plant::on("session-selectors-previous-dropped") {
            let mut same = true;
            for (index, session) in next.iter().enumerate() {
                let earlier = get_key(&previous, &crate::js::s(&index.to_string()), "previous[index]")?;
                if !strict_equals(session, &earlier) && !plant::on("session-selectors-identity-unchecked") {
                    same = false;
                    break;
                }
            }
            if same {
                return Ok(previous);
            }
        }
        Ok(Value::Object(Obj::array(next)))
    }

    /// `subscribeToSessionBranch(store, notify)`: `store.subscribe(listener)`'s answer.
    fn subscribe(&mut self, ctx: &mut Ctx<'_>, store: &Value, notify: Value) -> Js {
        let subscribe = get(store, "subscribe", "store.subscribe")?;
        let listener = crate::promise::closure(
            "",
            Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
                let (state, previous) = (arg(args, 0), arg(args, 1));
                let key = if plant::on("session-selectors-branch-key") { "message" } else { "session" };
                let changed = !strict_equals(&get(&state, key, "state.session")?, &get(&previous, key, "previous.session")?);
                if changed != plant::on("session-selectors-notify-inverted") {
                    ctx.call(&notify, &[], "notify")?;
                }
                Ok(Value::Undefined)
            }),
        );
        if let Value::Object(function) = &listener {
            self.made.push(function.clone());
        }
        ctx.call(&subscribe, &[listener], "store.subscribe")
    }
}

impl Instance for SessionSelectors {
    fn call(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        Some(match export {
            "selectSessionById" => select_session_by_id(&arg(args, 0), &arg(args, 1)),
            "selectSessionDirectoryById" => select_session_directory_by_id(&arg(args, 0), &arg(args, 1)),
            "selectSessionChildren" => self.select_session_children(&arg(args, 0), &arg(args, 1), &arg(args, 2)),
            "subscribeToSessionBranch" => self.subscribe(ctx, &arg(args, 0), arg(args, 1)),
            _ => return None,
        })
    }

    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js> {
        self.owns(function).then(|| ctx.call(&Value::Object(function.clone()), args, "listener"))
    }

    fn owns(&self, function: &Obj) -> bool {
        self.made.iter().any(|made| made.same(function))
    }
}

/// A fresh unit (the module loaded: its `EMPTY_SESSION_CHILDREN`).
pub fn instance() -> Box<dyn Instance> {
    Box::new(SessionSelectors {
        empty: Obj::array(Vec::new()),
        made: Vec::new(),
    })
}
