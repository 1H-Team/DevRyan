//! `packages/ui/src/sync/session-worktree-store.ts` (family `session-worktree-store`, package C4): worktree
//! attachments by session, a zustand store holding one Map, replaced (never changed in place) by each write.

use crate::ctx::Ctx;
use crate::js::{Js, Value};
use crate::plant;

use super::store::{Callable, Core, StoreFamily, Unit, copy_map, map_delete, map_get, map_set, new_map, read, record};

/// The module (no binding besides the store).
pub struct SessionWorktreeStore;

impl StoreFamily for SessionWorktreeStore {
    const STORE: &'static str = "useSessionWorktreeStore";
    const EXPORTS: &'static [&'static str] = &[];
    const BINDINGS: &'static [&'static str] = &[];
    const LET_BINDINGS: &'static [&'static str] = &[];

    fn load(core: &mut Core) -> Self {
        let state = record(&[
            ("attachments", new_map()),
            ("setAttachment", core.action("setAttachment", "setAttachment")),
            ("getAttachment", core.action("getAttachment", "getAttachment")),
            ("clearAttachment", core.action("clearAttachment", "clearAttachment")),
        ]);
        core.init(state);
        SessionWorktreeStore
    }

    fn bindings(&self) -> Vec<Value> {
        Vec::new()
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let Callable::Action(path) = callable else { return Ok(Value::Undefined) };
        let session = args.first().cloned().unwrap_or(Value::Undefined);
        match *path {
            "setAttachment" => {
                let attachment = args.get(1).cloned().unwrap_or(Value::Undefined);
                if plant::on("session-worktree-set-in-place") {
                    // The Map changed in place and the same state set again: no notification, no new Map.
                    let state = unit.core.state();
                    let attachments = read(&state, "attachments", "s.attachments")?;
                    map_set(&attachments, session, attachment, "s.attachments")?;
                    return unit.core.set(ctx, state, &Value::Undefined).map(|()| Value::Undefined);
                }
                unit.core.update(ctx, |state| {
                    let current = read(state, "attachments", "s.attachments")?;
                    let next = if plant::on("session-worktree-set-drops-others") {
                        new_map()
                    } else {
                        copy_map(&current, "s.attachments")?
                    };
                    if plant::on("session-worktree-set-prepends") {
                        let rest = super::store::map_entries(&next, "next")?;
                        let fresh = new_map();
                        map_set(&fresh, session.clone(), attachment.clone(), "next")?;
                        for (key, value) in rest {
                            if !crate::js::same_value_zero(&key, &session) {
                                map_set(&fresh, key, value, "next")?;
                            }
                        }
                        return Ok(record(&[("attachments", fresh)]));
                    }
                    map_set(&next, session, attachment, "next")?;
                    Ok(record(&[("attachments", next)]))
                })?;
                Ok(Value::Undefined)
            }
            // `getAttachment: (sessionId) => get().attachments.get(sessionId)`
            "getAttachment" => {
                let attachments = read(&unit.core.state(), "attachments", "get().attachments")?;
                let key = if plant::on("session-worktree-get-first") {
                    super::store::map_entries(&attachments, "get().attachments")?
                        .first()
                        .map_or(Value::Undefined, |(key, _)| key.clone())
                } else {
                    session
                };
                let found = map_get(&attachments, &key, "get().attachments")?;
                Ok(if plant::on("session-worktree-get-null") && found.is_nullish() {
                    Value::Null
                } else {
                    found
                })
            }
            "clearAttachment" => {
                let replace = Value::Bool(plant::on("session-worktree-clear-replaces-state"));
                let next = {
                    let state = unit.core.state();
                    let current = read(&state, "attachments", "s.attachments")?;
                    if plant::on("session-worktree-clear-absent-unchanged") && !super::store::map_has(&current, &session, "s.attachments")? {
                        state
                    } else {
                        let next = copy_map(&current, "s.attachments")?;
                        if !plant::on("session-worktree-clear-kept") {
                            map_delete(&next, &session, "next")?;
                        }
                        record(&[("attachments", next)])
                    }
                };
                unit.core.set(ctx, next, &replace)?;
                Ok(Value::Undefined)
            }
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<SessionWorktreeStore>::load())
}
