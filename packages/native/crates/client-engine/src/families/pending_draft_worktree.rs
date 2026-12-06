//! `packages/ui/src/lib/worktrees/pendingDraftWorktree.ts` (family `pending-draft-worktree`, package C29): pending
//! draft worktree requests. The module keeps `requests` (a `const` Map of id → `{ promise, resolve, reject }`, the
//! port map's module state). An id is `` `worktree_${Date.now()}_${Math.random().toString(36).slice(2, 8)}` `` (a
//! clock effect and a draw; the radix digits are V8's, CD2: `js::number::to_string_radix`). Each deferred's promise
//! gets a `.catch(() => {})` at once, so a rejection with no waiter is handled; its reaction is a job like any other.
//!
//! No site is engine-dependent: the promise jobs are those of `new Promise`, `.catch` and the resolving functions,
//! which take the same number of jobs on both engines.

use crate::ctx::Ctx;
use crate::js::{Js, Value, error, get, s, string, to_string, truthy};
use crate::plant;
use crate::promise;

use super::arg;
use super::store::{Callable, Core, StoreFamily, Unit, map_delete, map_get_opt, map_has, map_set, new_map, record};

pub const EXPORTS: &[&str] = &[
    "createPendingDraftWorktreeRequest",
    "resolvePendingDraftWorktreeRequest",
    "rejectPendingDraftWorktreeRequest",
    "waitForPendingDraftWorktreeRequest",
    "hasPendingDraftWorktreeRequest",
];

/// The module's binding.
pub struct PendingDraftWorktree {
    requests: Value,
}

impl PendingDraftWorktree {
    /// `createId()`.
    fn create_id(ctx: &mut Ctx<'_>) -> Js {
        let now = ctx.date_now()?;
        let random = ctx.draw("Math.random")?;
        let Value::Number(random) = random else {
            return Err(error("TypeError", "client-engine: Math.random answered no number"));
        };
        let digits: Vec<u16> = crate::js::number::to_string_radix(random, 36).encode_utf16().collect();
        let (from, to) = if plant::on("pdw-random-digits-shifted") { (2, 9) } else { (2, 8) };
        let tail = &digits[from.min(digits.len())..to.min(digits.len())];
        let separator = if plant::on("pdw-id-dash") { "-" } else { "_" };
        Ok(Value::String(string::concat(&[
            &s("worktree"),
            &s(separator),
            &to_string(&now)?,
            &s("_"),
            tail,
        ])))
    }

    /// `createDeferred()`: the promise, its resolving functions, and the `.catch` that marks it handled.
    fn create_deferred(ctx: &mut Ctx<'_>) -> Js {
        let mut resolving = None;
        let promise = promise::construct(ctx, |_, resolve_fn, reject_fn| {
            resolving = Some((resolve_fn, reject_fn));
            Ok(())
        })?;
        let Some((resolve_fn, reject_fn)) = resolving else {
            return Err(error("TypeError", "client-engine: the Promise executor did not run"));
        };
        if !plant::on("pdw-rejection-unhandled") {
            let _handled = promise::catch(ctx.jobs(), &promise, Box::new(|_: &mut Ctx<'_>, _: Value| Ok(Value::Undefined)));
        }
        Ok(record(&[("promise", Value::Object(promise)), ("resolve", resolve_fn), ("reject", reject_fn)]))
    }

    /// `resolvePendingDraftWorktreeRequest` and `rejectPendingDraftWorktreeRequest`: the entry leaves the Map, then
    /// is settled with `value`.
    fn settle(&mut self, ctx: &mut Ctx<'_>, id: &Value, member: &str, value: Value) -> Js {
        let entry = map_get_opt(&self.requests, id, "requests")?;
        if !truthy(&entry) {
            return Ok(Value::Undefined);
        }
        if !plant::on("pdw-settled-kept") {
            map_delete(&self.requests, id, "requests")?;
        }
        let member = if plant::on("pdw-reject-resolves") && member == "reject" {
            "resolve"
        } else {
            member
        };
        let function = get(&entry, member, "entry")?;
        ctx.call(&function, &[value], &format!("entry.{member}"))?;
        Ok(Value::Undefined)
    }
}

impl StoreFamily for PendingDraftWorktree {
    const STORE: &'static str = "";
    const HAS_STORE: bool = false;
    const EXPORTS: &'static [&'static str] = EXPORTS;
    const BINDINGS: &'static [&'static str] = &["requests"];
    const LET_BINDINGS: &'static [&'static str] = &[];

    fn load(_core: &mut Core) -> Self {
        PendingDraftWorktree { requests: new_map() }
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.requests.clone()]
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let Callable::Export(name) = callable else { return Ok(Value::Undefined) };
        let module = &mut unit.family;
        match *name {
            "createPendingDraftWorktreeRequest" => {
                let id = Self::create_id(ctx)?;
                let deferred = Self::create_deferred(ctx)?;
                map_set(&module.requests, id.clone(), deferred, "requests")?;
                Ok(id)
            }
            "resolvePendingDraftWorktreeRequest" => module.settle(ctx, &arg(args, 0), "resolve", arg(args, 1)),
            "rejectPendingDraftWorktreeRequest" => module.settle(ctx, &arg(args, 0), "reject", arg(args, 1)),
            "waitForPendingDraftWorktreeRequest" => {
                let id = arg(args, 0);
                let entry = map_get_opt(&module.requests, &id, "requests")?;
                if !truthy(&entry) || plant::on("pdw-wait-always-missing") {
                    let refused = promise::new_promise();
                    promise::settle(ctx.jobs(), &refused, Err(error("Error", "Pending worktree request not found")));
                    return Ok(Value::Object(refused));
                }
                get(&entry, "promise", "entry.promise")
            }
            "hasPendingDraftWorktreeRequest" => {
                let id = arg(args, 0);
                if !truthy(&id) {
                    return Ok(Value::Bool(plant::on("pdw-empty-id-pending")));
                }
                Ok(Value::Bool(map_has(&module.requests, &id, "requests")?))
            }
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded: no request).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<PendingDraftWorktree>::load())
}
