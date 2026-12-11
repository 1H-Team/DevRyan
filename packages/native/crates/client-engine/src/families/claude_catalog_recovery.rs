//! `packages/ui/src/sync/claude-catalog-recovery.ts` (family `claude-catalog-recovery`, package C7): a connected
//! Claude whose catalog lists no models re-reads its configuration scope on a schedule of sleeps until they are
//! listed. `createClaudeCatalogRecovery(deps)` hands out `{ check }`; the four functions of `deps` are injected ports
//! (the port map's items at their keys), the delays are the test's (or the module's schedule). `check` is an async
//! function (one task, `promise::async_call`): its `await`s are `promise::await_value`, its `.catch(...)` on a port's
//! promise answer `promise::catch`, its `try`/`finally` applied to each continuation's completion. A reload the test
//! makes call back into `check` (an input nested in the `reload` port call) re-enters it and returns at once.
//!
//! `check` is a function this engine makes (`Kind::Closure`): it closes over `deps`, the sleep, the delays and the
//! `active` set as the method does, so a nested input runs it by its handed-out name without the unit.

use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{Js, Obj, Value, get, get_key, member, s, to_number, truthy};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::store::{new_set, record, set_add, set_delete, set_has};
use super::{Injected, Instance, arg};

pub const EXPORTS: &[&str] = &["createClaudeCatalogRecovery"];

/// `CLAUDE_CATALOG_RECOVERY_DELAYS_MS`.
pub const DELAYS_MS: &[f64] = &[1000.0, 2000.0, 3000.0, 4000.0, 5000.0, 8000.0, 10000.0];

const fn dep(key: &'static str) -> Injected {
    Injected {
        entry: "createClaudeCatalogRecovery",
        member: None,
        arg: 0,
        key: Some(key),
        name: key,
        only_function: false,
        collections: false,
    }
}

/// The four functions of `deps` are ports (the port map's injected items, each at its key of the first argument).
pub const INJECTED: &[Injected] = &[dep("hasClaudeModels"), dep("isConnected"), dep("reload"), dep("sleep")];

/// What `check` closes over.
struct Recovery {
    deps: Value,
    sleep: Value,
    delays: Value,
    active: Value,
}

/// `deps.<key>(...args)`: the member read now (a method call on `deps`), then the call.
fn call_dep(ctx: &mut Ctx<'_>, deps: &Value, key: &str, args: &[Value]) -> Js {
    let expression = format!("deps.{key}");
    let function = get(deps, key, &expression)?;
    ctx.call(&function, args, &expression)
}

/// `value.catch(onRejected)`: a promise's own method; on anything else the member read and its call (the engine's
/// TypeError when it is no function, a refusal when it is code this engine does not have).
fn dot_catch(ctx: &mut Ctx<'_>, value: &Value, fallback: Value, expression: &str) -> Js {
    match promise::as_promise(value) {
        Some(made) => {
            let caught = promise::catch(ctx.jobs(), &made, Box::new(move |_: &mut Ctx<'_>, _: Value| Ok(fallback)));
            Ok(Value::Object(caught))
        }
        None => {
            let catch = member(value, &s("catch")).ok_or_else(|| crate::js::not_an_object(value, expression))?;
            if matches!(&catch, Value::Object(function) if function.is_function()) {
                return Err(ctx.refuse(format!("{expression} on an answer that is no promise, which no recorded case gives")));
            }
            ctx.call(&catch, &[], expression)
        }
    }
}

/// `deps.hasClaudeModels(directory)` as a condition.
fn listed(ctx: &mut Ctx<'_>, recovery: &Recovery, directory: &Value) -> Js<bool> {
    Ok(truthy(&call_dep(ctx, &recovery.deps, "hasClaudeModels", std::slice::from_ref(directory))?))
}

/// The `finally { active.delete(scope) }` applied to the `try` block's completion (a suspension passes through).
fn finally(ctx: &mut Ctx<'_>, recovery: &Recovery, scope: &Value, completion: Js<Flow>) -> Js<Flow> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    if matches!(completion, Ok(Flow::Suspended)) {
        return completion;
    }
    if !plant::on("ccr-active-kept") {
        set_delete(&recovery.active, scope, "active")?;
    }
    completion
}

/// One turn of `for (const delay of delays) { await sleep(delay); ...; await deps.reload(...).catch(() => {}); ... }`
/// (the array iterator: `length` and the element read live at each turn).
fn turn(ctx: &mut Ctx<'_>, task: &Obj, recovery: &Rc<Recovery>, directory: &Value, scope: &Value, at: usize) -> Js<Flow> {
    let delays = &recovery.delays;
    if !matches!(delays, Value::Object(object) if object.is_array()) {
        return Err(ctx.refuse("delays that are no array, which no recorded case gives".into()));
    }
    let length = to_number(&get(delays, "length", "delays.length")?);
    if (at as f64) >= length {
        return Ok(Flow::Return(Value::Undefined));
    }
    let delay = get_key(delays, &s(&at.to_string()), "delays[i]")?;
    let slept = ctx.call(&recovery.sleep, &[delay], "sleep")?;
    let (resumed, task_on, directory_on, scope_on) = (recovery.clone(), task.clone(), directory.clone(), scope.clone());
    promise::await_value(ctx, task, slept, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let completion = after_sleep(ctx, &task_on, &resumed, &directory_on, &scope_on, at, outcome);
        finally(ctx, &resumed, &scope_on, completion)
    })
}

/// After `await sleep(delay)`: the re-check, the reload and its await.
fn after_sleep(ctx: &mut Ctx<'_>, task: &Obj, recovery: &Rc<Recovery>, directory: &Value, scope: &Value, at: usize, outcome: Outcome) -> Js<Flow> {
    outcome?;
    // A newer load may have listed the models while this one waited.
    if !plant::on("ccr-first-recheck-skipped") && listed(ctx, recovery, directory)? {
        return Ok(Flow::Return(Value::Undefined));
    }
    let force = !plant::on("ccr-reload-not-forced");
    let options = record(&[("directory", directory.clone()), ("force", Value::Bool(force))]);
    let reloaded = call_dep(ctx, &recovery.deps, "reload", &[options])?;
    let awaited = if plant::on("ccr-reload-catch-dropped") {
        // The planted difference: `await deps.reload(...)` without its `.catch` (one job less, a failure thrown).
        reloaded
    } else {
        dot_catch(ctx, &reloaded, Value::Undefined, "deps.reload(...).catch")?
    };
    let (resumed, task_on, directory_on, scope_on) = (recovery.clone(), task.clone(), directory.clone(), scope.clone());
    promise::await_value(ctx, task, awaited, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let completion = outcome.and_then(|_| {
            if !plant::on("ccr-second-recheck-skipped") && listed(ctx, &resumed, &directory_on)? {
                return Ok(Flow::Return(Value::Undefined));
            }
            turn(ctx, &task_on, &resumed, &directory_on, &scope_on, at + 1)
        });
        finally(ctx, &resumed, &scope_on, completion)
    })
}

/// `async check(directory)`: the method's promise.
fn check(ctx: &mut Ctx<'_>, recovery: &Rc<Recovery>, args: &[Value]) -> Js {
    let directory = arg(args, 0);
    let recovery = recovery.clone();
    let task = promise::async_call(ctx, move |ctx, task| {
        let scope = if directory.is_nullish() { Value::str("") } else { directory.clone() };
        let busy = !plant::on("ccr-active-ignored") && set_has(&recovery.active, &scope, "active")?;
        if busy || listed(ctx, &recovery, &directory)? {
            return Ok(Flow::Return(Value::Undefined));
        }
        set_add(&recovery.active, scope.clone(), "active")?;
        // try { if (!await deps.isConnected(directory).catch(() => false)) return; for (...) ... }
        let completion = (|| {
            let fallback = Value::Bool(plant::on("ccr-connected-error-true"));
            let connected = call_dep(ctx, &recovery.deps, "isConnected", std::slice::from_ref(&directory))?;
            let caught = dot_catch(ctx, &connected, fallback, "deps.isConnected(...).catch")?;
            let (resumed, task_on, directory_on, scope_on) = (recovery.clone(), task.clone(), directory.clone(), scope.clone());
            promise::await_value(ctx, task, caught, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                let completion = outcome.and_then(|connected| {
                    if !truthy(&connected) {
                        return Ok(Flow::Return(Value::Undefined));
                    }
                    turn(ctx, &task_on, &resumed, &directory_on, &scope_on, 0)
                });
                finally(ctx, &resumed, &scope_on, completion)
            })
        })();
        finally(ctx, &recovery, &scope, completion)
    })?;
    Ok(Value::Object(task))
}

/// The default sleep: `(ms: number) => new Promise(resolve => setTimeout(resolve, ms))`.
fn default_sleep() -> Value {
    promise::closure(
        "",
        Rc::new(|ctx: &mut Ctx<'_>, args: &[Value]| {
            let ms = arg(args, 0);
            let slept = promise::construct(ctx, move |ctx, resolve_fn, _| {
                ctx.set_timer(&resolve_fn, &[], &ms, false)?;
                Ok(())
            })?;
            Ok(Value::Object(slept))
        }),
    )
}

/// The unit: the `check` functions it handed out (engine code a later step calls by its handed-out name).
#[derive(Default)]
pub struct ClaudeCatalogRecovery {
    made: Vec<Obj>,
}

impl ClaudeCatalogRecovery {
    /// `createClaudeCatalogRecovery(deps)`.
    fn create(&mut self, deps: Value) -> Js {
        let sleep = get(&deps, "sleep", "deps.sleep")?;
        let sleep = if sleep.is_nullish() { default_sleep() } else { sleep };
        let delays = get(&deps, "delays", "deps.delays")?;
        let delays = if delays.is_nullish() || plant::on("ccr-delays-default") {
            Value::Object(Obj::array(DELAYS_MS.iter().map(|ms| Value::Number(*ms)).collect()))
        } else {
            delays
        };
        let recovery = Rc::new(Recovery {
            deps,
            sleep,
            delays,
            active: new_set(),
        });
        let method = promise::closure("check", Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| check(ctx, &recovery, args)));
        if let Value::Object(function) = &method {
            self.made.push(function.clone());
        }
        Ok(record(&[("check", method)]))
    }
}

impl Instance for ClaudeCatalogRecovery {
    fn call(&mut self, _ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        match export {
            "createClaudeCatalogRecovery" => Some(self.create(arg(args, 0))),
            _ => None,
        }
    }

    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js> {
        self.owns(function).then(|| ctx.call(&Value::Object(function.clone()), args, "check"))
    }

    fn owns(&self, function: &Obj) -> bool {
        self.made.iter().any(|made| made.same(function))
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn Instance> {
    Box::new(ClaudeCatalogRecovery::default())
}
