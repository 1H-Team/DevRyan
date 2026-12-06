//! `packages/ui/src/sync/session-materializer.ts` (family `session-materializer`, package C16c): the module entry
//! points that dispatch to the provider-owned `SessionHistory`. The module keeps the registered history in a `let`
//! binding (`owner`, the port map's module state). The history is handed in as the injected port object `owner` (a
//! session-history handout: what the entry points do with it are port calls, `owner.markArchived` and the rest);
//! `clearSessionMaterializer` compares what it is handed with the registered one by identity, which the runner gives
//! by the recording's numbering of the object handed in (one port object per object the recording names).

use crate::ctx::Ctx;
use crate::js::{Js, Value, strict_equals, truthy};
use crate::plant;

use super::store::{Callable, Core, StoreFamily, Unit, record};
use super::{Injected, arg};

pub const EXPORTS: &[&str] = &[
    "setSessionMaterializer",
    "clearSessionMaterializer",
    "markArchived",
    "markUnarchived",
    "retireSessionHistory",
];

const fn owner(entry: &'static str) -> Injected {
    Injected {
        entry,
        member: None,
        arg: 0,
        key: None,
        name: "owner",
        only_function: false,
        collections: false,
    }
}

/// The history handed to `setSessionMaterializer` and `clearSessionMaterializer`: the port object `owner`.
pub const INJECTED: &[Injected] = &[owner("setSessionMaterializer"), owner("clearSessionMaterializer")];

/// The module's binding.
pub struct SessionMaterializer {
    owner: Value,
}

impl SessionMaterializer {
    /// `owner?.<method>({ directory, sessionID })` when `directory` is truthy.
    fn dispatch(&self, ctx: &mut Ctx<'_>, method: &str, session_id: &Value, directory: &Value) -> Js {
        if !truthy(directory) && !plant::on("session-materializer-no-directory-dispatched") {
            return Ok(Value::Undefined);
        }
        if matches!(self.owner, Value::Undefined | Value::Null) {
            return Ok(Value::Undefined);
        }
        let callee = ctx.member(&self.owner, method, method)?;
        let target = if plant::on("session-materializer-target-swapped") {
            record(&[("directory", session_id.clone()), ("sessionID", directory.clone())])
        } else {
            record(&[("directory", directory.clone()), ("sessionID", session_id.clone())])
        };
        ctx.call(&callee, &[target], method)?;
        Ok(Value::Undefined)
    }
}

impl StoreFamily for SessionMaterializer {
    const STORE: &'static str = "";
    const HAS_STORE: bool = false;
    const EXPORTS: &'static [&'static str] = EXPORTS;
    const BINDINGS: &'static [&'static str] = &["owner"];
    const LET_BINDINGS: &'static [&'static str] = &["owner"];

    fn load(_core: &mut Core) -> Self {
        SessionMaterializer { owner: Value::Null }
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.owner.clone()]
    }

    fn assign(&mut self, name: &str, value: Value) {
        if name == "owner" {
            self.owner = value;
        }
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let family = &mut unit.family;
        match callable {
            Callable::Export("setSessionMaterializer") => {
                if !plant::on("session-materializer-set-ignored") {
                    family.owner = arg(args, 0);
                }
                Ok(Value::Undefined)
            }
            Callable::Export("clearSessionMaterializer") => {
                let same = strict_equals(&family.owner, &arg(args, 0));
                if same != plant::on("session-materializer-clear-inverted") || plant::on("session-materializer-clear-any") {
                    family.owner = Value::Null;
                }
                Ok(Value::Undefined)
            }
            Callable::Export("markArchived") => {
                let method = if plant::on("session-materializer-archive-unarchives") {
                    "markUnarchived"
                } else {
                    "markArchived"
                };
                family.dispatch(ctx, method, &arg(args, 0), &arg(args, 1))
            }
            Callable::Export("markUnarchived") => {
                if plant::on("session-materializer-unarchive-dropped") {
                    return Ok(Value::Undefined);
                }
                family.dispatch(ctx, "markUnarchived", &arg(args, 0), &arg(args, 1))
            }
            Callable::Export("retireSessionHistory") => {
                if plant::on("session-materializer-retire-dropped") {
                    return Ok(Value::Undefined);
                }
                family.dispatch(ctx, "retireSession", &arg(args, 0), &arg(args, 1))
            }
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded: no owner).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<SessionMaterializer>::load())
}
