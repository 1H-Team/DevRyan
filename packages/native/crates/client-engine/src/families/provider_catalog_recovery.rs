//! `packages/ui/src/sync/provider-catalog-recovery.ts` (family `provider-catalog-recovery`, package C13): an SDK
//! catalog notification for the visible configuration scope reloads that scope's providers once, coalescing
//! notifications while the reload is pending. `createProviderCatalogRecovery(deps)` hands out `{ handle, dispose }`;
//! the two functions of `deps` are injected ports. `handle` queues the reload as
//! `Promise.resolve().then(async () => ...).catch(() => {}).finally(() => pending.delete(scope))` on the engine's
//! promise model; the derived promise of `.finally` is kept only in the closure's `pending` Map, which nothing
//! observes but `has`, so V8's and JavaScriptCore's `.finally` job counts give the same observables (OD3); it is an
//! engine-dependent site all the same (`promise::ENGINE_DEPENDENT_SITES`, decision CD6).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{Js, Obj, Value, get, own_keys, s, strict_equals, string};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::store::record;
use super::{Injected, Instance, arg};

pub const EXPORTS: &[&str] = &["createProviderCatalogRecovery"];

const fn dep(key: &'static str) -> Injected {
    Injected {
        entry: "createProviderCatalogRecovery",
        member: None,
        arg: 0,
        key: Some(key),
        name: key,
        only_function: false,
        collections: false,
    }
}

/// The two functions of `deps` are ports (the port map's injected items, each at its key of the first argument).
pub const INJECTED: &[Injected] = &[dep("directory"), dep("loadProviders")];

/// The members a catalog notification's properties may have.
const ALLOWED: &[&str] = &["providerID", "directory", "source"];

/// What `handle` and `dispose` close over.
struct Recovery {
    deps: Value,
    /// `pending`: the scopes with a reload queued (the Map's values, the operations, are never read).
    pending: RefCell<Vec<Value>>,
    active: Cell<bool>,
}

impl Recovery {
    fn pending_has(&self, scope: &Value) -> bool {
        self.pending.borrow().iter().any(|known| strict_equals(known, scope))
    }

    fn pending_delete(&self, scope: &Value) {
        self.pending.borrow_mut().retain(|known| !strict_equals(known, scope));
    }
}

/// `typeof value === 'object' && value !== null && !Array.isArray(value)`.
fn is_record(value: &Value) -> bool {
    matches!(value, Value::Object(object) if !object.is_array() && !object.is_function())
}

/// `deps.<key>(...args)`: the member read now (a method call on `deps`), then the call.
fn call_dep(ctx: &mut Ctx<'_>, deps: &Value, key: &str, args: &[Value]) -> Js {
    let expression = format!("deps.{key}");
    let function = get(deps, key, &expression)?;
    ctx.call(&function, args, &expression)
}

/// Whether the notification's properties pass the shape check (the second `return false` of `handle`).
fn well_formed(p: &Value) -> Js<bool> {
    let Value::Object(object) = p else {
        return Ok(false);
    };
    if !plant::on("pcr-extra-keys-allowed") && own_keys(object).iter().any(|key| !ALLOWED.iter().any(|allowed| s(allowed) == *key)) {
        return Ok(false);
    }
    if !get(p, "providerID", "p.providerID")?.is_str("cursor-acp") || !get(p, "source", "p.source")?.is_str("sdk") {
        return Ok(false);
    }
    let directory = get(p, "directory", "p.directory")?;
    let Some(text) = directory.as_str() else {
        return Ok(false);
    };
    let limit = if plant::on("pcr-length-limit-off-by-one") { 4095 } else { 4096 };
    if text.len() > limit || string::trim(text) != &text[..] || text.contains(&0) {
        return Ok(false);
    }
    Ok(true)
}

/// `handle(directory, payload)`.
fn handle(ctx: &mut Ctx<'_>, recovery: &Rc<Recovery>, args: &[Value]) -> Js {
    let directory = arg(args, 0);
    let payload = arg(args, 1);
    if !recovery.active.get() || !is_record(&payload) || !get(&payload, "type", "payload.type")?.is_str("devryan:provider-catalog") {
        return Ok(Value::Bool(false));
    }
    let p = get(&payload, "properties", "payload.properties")?;
    if !is_record(&p) || !well_formed(&p)? {
        return Ok(Value::Bool(false));
    }
    let scope = get(&p, "directory", "p.directory")?;
    let global = scope.is_str("") && directory.is_str("global") && !plant::on("pcr-global-unrouted");
    if !strict_equals(&directory, &scope) && !global {
        return Ok(Value::Bool(false));
    }
    if !strict_equals(&call_dep(ctx, &recovery.deps, "directory", &[])?, &scope) {
        return Ok(Value::Bool(false));
    }
    if recovery.pending_has(&scope) && !plant::on("pcr-pending-ignored") {
        return Ok(Value::Bool(true));
    }
    // Promise.resolve().then(async () => { ... })
    let started = promise::promise_resolve(ctx, Value::Undefined)?;
    let (body_recovery, body_scope) = (recovery.clone(), scope.clone());
    let loaded = promise::then(
        ctx.jobs(),
        &started,
        Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| {
            let task = promise::async_call(ctx, move |ctx, task| reload(ctx, task, &body_recovery, &body_scope))?;
            Ok(Value::Object(task))
        })),
        None,
    );
    // .catch(() => {})
    let caught = promise::catch(ctx.jobs(), &loaded, Box::new(|_: &mut Ctx<'_>, _: Value| Ok(Value::Undefined)));
    // .finally(() => { pending.delete(scope) })
    let (final_recovery, final_scope) = (recovery.clone(), scope.clone());
    let _operation = promise::finally_by_engine(
        ctx.jobs(),
        &caught,
        Rc::new(move |_: &mut Ctx<'_>| {
            if !plant::on("pcr-pending-kept") {
                final_recovery.pending_delete(&final_scope);
            }
            Ok(Value::Undefined)
        }),
        "provider-catalog-recovery.operation",
    );
    if !recovery.pending_has(&scope) {
        recovery.pending.borrow_mut().push(scope);
    }
    Ok(Value::Bool(true))
}

/// The async arrow: `if (!active || deps.directory() !== scope) return; await deps.loadProviders({ directory: scope ||
/// null, force: true })`.
fn reload(ctx: &mut Ctx<'_>, task: &Obj, recovery: &Rc<Recovery>, scope: &Value) -> Js<Flow> {
    let inactive = !recovery.active.get() && !plant::on("pcr-inactive-reloads");
    if inactive || !strict_equals(&call_dep(ctx, &recovery.deps, "directory", &[])?, scope) {
        return Ok(Flow::Return(Value::Undefined));
    }
    let directory = if crate::js::truthy(scope) || plant::on("pcr-global-empty-string") {
        scope.clone()
    } else {
        Value::Null
    };
    let options = record(&[("directory", directory), ("force", Value::Bool(true))]);
    let answer = call_dep(ctx, &recovery.deps, "loadProviders", &[options])?;
    promise::await_value(ctx, task, answer, |_: &mut Ctx<'_>, outcome: Outcome| {
        outcome.map(|_| Flow::Return(Value::Undefined))
    })
}

/// The unit: the functions it handed out (engine code a later step calls by its handed-out name).
#[derive(Default)]
pub struct ProviderCatalogRecovery {
    made: Vec<Obj>,
}

impl ProviderCatalogRecovery {
    /// `createProviderCatalogRecovery(deps)`.
    fn create(&mut self, deps: Value) -> Js {
        let recovery = Rc::new(Recovery {
            deps,
            pending: RefCell::new(Vec::new()),
            active: Cell::new(true),
        });
        let on_handle = recovery.clone();
        let handle_fn = promise::closure("handle", Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| handle(ctx, &on_handle, args)));
        let dispose_fn = promise::closure(
            "dispose",
            Rc::new(move |_: &mut Ctx<'_>, _: &[Value]| {
                if !plant::on("pcr-dispose-stays-active") {
                    recovery.active.set(false);
                }
                recovery.pending.borrow_mut().clear();
                Ok(Value::Undefined)
            }),
        );
        for function in [&handle_fn, &dispose_fn] {
            if let Value::Object(object) = function {
                self.made.push(object.clone());
            }
        }
        Ok(record(&[("handle", handle_fn), ("dispose", dispose_fn)]))
    }
}

impl Instance for ProviderCatalogRecovery {
    fn call(&mut self, _ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        match export {
            "createProviderCatalogRecovery" => Some(self.create(arg(args, 0))),
            _ => None,
        }
    }

    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js> {
        self.owns(function).then(|| ctx.call(&Value::Object(function.clone()), args, "recovery"))
    }

    fn owns(&self, function: &Obj) -> bool {
        self.made.iter().any(|made| made.same(function))
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn Instance> {
    Box::new(ProviderCatalogRecovery::default())
}
