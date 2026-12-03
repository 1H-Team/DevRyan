//! `packages/ui/src/stores/useObjectiveVerificationStore.ts` (family `objective-verification-store`, package C19): the
//! objective verification proof per root session and directory. A zustand store of `entries` (a plain object keyed by
//! `JSON.stringify([sessionId, directory])`, bounded to 256 keys by `keepBounded`) and its `refresh` action, beside two
//! module bindings: `pending`, a Map of the read in flight per key (`{ id, promise }`), and `sequence`, the request
//! counter (`let`).
//!
//! `refresh` hands back the pending read's promise unless the call is forced or scoped; otherwise it numbers a new
//! request, marks the entry `loading` (keeping its proof) and starts `Promise.resolve().then(async () => ...)`: the
//! orchestration API's optional `getObjectiveVerification` member (a port object, `managedOrchestrationApi`; its call a
//! port effect whose promise a `settle` input settles), the answer's checks, the required-check decoder (a port of the
//! orchestration runtime package, `decodeRequiredCheckVerification`), and the entry `confirmed` or `error`, each only
//! while the request is still the key's latest; the `finally` drops the key's pending read when it is this one. The
//! async function is one task (`promise::async_call`) with one `await` (`promise::await_value`); its `try`, `catch`
//! and `finally` are applied to the task's completion in the job JavaScript runs them in (`complete`). That task runs
//! in a promise job after `refresh` returned, so the unit is shared with it (`store::Shared`).
//!
//! `AbortSignal.timeout(10_000)` is a signal that never aborts here (as in `bootstrap`): the platform's timer is no
//! `setTimeout`, and only the signal in the request's arguments is observable.

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Proto, Value, error, get, json_stringify, own_keys, s, spread_into, strict_equals, to_number, truthy};
use crate::plant;
use crate::promise::{self, Flow, Outcome};
use crate::signal;

use super::arg;
use super::session_record::is_record;
use super::store::{Callable, Core, Handle, Shared, StoreFamily, Unit, map_delete, map_get, map_set, new_map, record, with_unit};

/// The module's function exports besides the store, in module order.
pub const EXPORTS: &[&str] = &["objectiveVerificationKey"];

/// The module ports (export names; the port map names the modules).
pub const PORTS: &[&str] = &["managedOrchestrationApi", "decodeRequiredCheckVerification"];

/// The most keys `keepBounded` keeps.
const BOUND: usize = 256;

/// The module: the pending reads, the request counter, and the handle its jobs reach the unit by.
pub struct ObjectiveVerificationStore {
    pending: Value,
    sequence: Value,
    handle: Handle<ObjectiveVerificationStore>,
}

/// `keyOf(sessionId, directory)`: `JSON.stringify([sessionId, directory])`.
fn key_of(session_id: &Value, directory: &Value) -> Js {
    let pair = if plant::on("ovs-key-directory-first") {
        vec![directory.clone(), session_id.clone()]
    } else {
        vec![session_id.clone(), directory.clone()]
    };
    let text = json_stringify(&Value::Object(Obj::array(pair)))?;
    Ok(text.map_or(Value::Undefined, Value::String))
}

/// `keepBounded(entries, key, entry)`: `{ ...entries, [key]: entry }`, then while it has more than 256 keys the first
/// key that is not `key` deleted.
fn keep_bounded(entries: &Value, key: &Value, entry: Value) -> Js {
    let mut props = Props::default();
    spread_into(&mut props, entries);
    let Value::String(key) = key else {
        return Err(error("TypeError", "client-engine: an entries key that is no string is not reproduced"));
    };
    props.set(key.clone(), entry);
    let next = Obj::new(Kind::Object(Proto::Object), props);
    let bound = if plant::on("ovs-bound-off-by-one") { BOUND + 1 } else { BOUND };
    while own_keys(&next).len() > bound {
        let keys = own_keys(&next);
        let oldest = if plant::on("ovs-bound-drops-newest") {
            keys.iter().rev().find(|item| *item != key).cloned()
        } else {
            keys.iter().find(|item| *item != key).cloned()
        };
        let Some(oldest) = oldest else { break };
        crate::js::delete(&next, &oldest);
    }
    Ok(Value::Object(next))
}

/// `state.entries[key]?.proof ?? null`.
fn kept_proof(state: &Value, key: &Value) -> Js {
    if plant::on("ovs-proof-dropped") {
        return Ok(Value::Null);
    }
    let entries = get(state, "entries", "state.entries")?;
    let entry = crate::js::get_key(&entries, &crate::js::to_property_key(key)?, "state.entries[key]")?;
    if entry.is_nullish() {
        return Ok(Value::Null);
    }
    let proof = get(&entry, "proof", "state.entries[key]?.proof")?;
    Ok(if proof.is_nullish() { Value::Null } else { proof })
}

/// `set(state => ({ entries: keepBounded(state.entries, key, { status, proof }) }))`, the proof the given one or (with
/// `None`) the entry's own.
fn write_entry(core: &mut Core, ctx: &mut Ctx<'_>, key: &Value, status: &str, proof: Option<Value>) -> Js<()> {
    core.update(ctx, |state| {
        let proof = match proof {
            Some(proof) => proof,
            None => kept_proof(state, key)?,
        };
        let entry = record(&[("status", Value::str(status)), ("proof", proof)]);
        let entries = keep_bounded(&get(state, "entries", "state.entries")?, key, entry)?;
        Ok(record(&[("entries", entries)]))
    })
}

/// `pending.get(key)?.id`.
fn pending_id(pending: &Value, key: &Value) -> Js {
    let found = map_get(pending, key, "pending")?;
    if found.is_nullish() {
        return Ok(Value::Undefined);
    }
    get(&found, "id", "pending.get(key)?.id")
}

/// Whether the key's pending read is still request `id` (`pending.get(key)?.id === id`).
fn is_current(unit: &Unit<ObjectiveVerificationStore>, key: &Value, id: &Value) -> Js<bool> {
    if plant::on("ovs-latest-unchecked") {
        return Ok(true);
    }
    Ok(strict_equals(&pending_id(&unit.family.pending, key)?, id))
}

/// One request's scope: what the task closes over.
#[derive(Clone)]
struct Request {
    handle: Handle<ObjectiveVerificationStore>,
    session_id: Value,
    directory: Value,
    options: Value,
    key: Value,
    id: Value,
}

/// The `try` block up to its `await`: the API member checked, its call made, its answer awaited.
fn request(ctx: &mut Ctx<'_>, task: &Obj, scope: Request) -> Js<Flow> {
    let api = ctx.port_object("managedOrchestrationApi")?;
    let member = ctx.member(&api, "getObjectiveVerification", "managedOrchestrationApi.getObjectiveVerification")?;
    if !truthy(&member) && !plant::on("ovs-unavailable-unchecked") {
        return Err(error("Error", "objective_verification_unavailable"));
    }
    let mut props = Props::default();
    props.set(s("rootSessionId"), scope.session_id.clone());
    props.set(s("directory"), scope.directory.clone());
    let expected = get(&scope.options, "expectedObjectiveId", "options.expectedObjectiveId")?;
    if truthy(&expected) {
        props.set(s("expectedObjectiveId"), expected);
    }
    let origin = get(&scope.options, "originatingMessageId", "options.originatingMessageId")?;
    if truthy(&origin) && !plant::on("ovs-origin-not-sent") {
        props.set(s("originatingMessageId"), origin);
    }
    props.set(s("signal"), Value::Object(signal::signal(false, Value::Undefined)));
    let call = ctx.member(&api, "getObjectiveVerification", "managedOrchestrationApi.getObjectiveVerification")?;
    let answer = ctx.call(
        &call,
        &[Value::Object(Obj::new(Kind::Object(Proto::Object), props))],
        "managedOrchestrationApi.getObjectiveVerification",
    )?;
    let resumed = task.clone();
    promise::await_value(ctx, task, answer, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
        let completion = match outcome {
            Ok(value) => checked(ctx, &scope, value),
            Err(reason) => Err(reason),
        };
        complete(ctx, &resumed, &scope, completion)
    })
}

/// The `try` block after its `await`: the answer checked, decoded and written while the request is the latest.
fn checked(ctx: &mut Ctx<'_>, scope: &Request, value: Value) -> Js<Flow> {
    let invalid = || error("Error", "objective_verification_invalid");
    let objective = if is_record(&value) {
        get(&value, "objectiveId", "value.objectiveId")?
    } else {
        Value::Undefined
    };
    if !is_record(&value) || !matches!(objective, Value::String(_)) || (!truthy(&objective) && !plant::on("ovs-empty-objective-accepted")) {
        return Err(invalid());
    }
    let expected = get(&scope.options, "expectedObjectiveId", "options.expectedObjectiveId")?;
    if truthy(&expected) && !strict_equals(&objective, &expected) && !plant::on("ovs-expected-unchecked") {
        return Err(invalid());
    }
    let origin = get(&scope.options, "originatingMessageId", "options.originatingMessageId")?;
    if truthy(&origin) && !strict_equals(&get(&value, "originatingMessageId", "value.originatingMessageId")?, &origin) {
        return Err(invalid());
    }
    let given = get(&value, "verification", "value.verification")?;
    let verification = if matches!(given, Value::Null) || plant::on("ovs-decoder-skipped") {
        given.clone()
    } else {
        let decode = ctx.port_function("decodeRequiredCheckVerification")?;
        ctx.call(&decode, std::slice::from_ref(&given), "decodeRequiredCheckVerification")?
    };
    if !matches!(given, Value::Null) {
        let same = truthy(&verification)
            && (strict_equals(&get(&verification, "objectiveId", "verification.objectiveId")?, &objective)
                || plant::on("ovs-verification-objective-unchecked"));
        if !same {
            return Err(invalid());
        }
    }
    let proof = record(&[("objectiveId", objective), ("verification", verification)]);
    let (key, id) = (scope.key.clone(), scope.id.clone());
    with_unit(ctx, &scope.handle, move |unit, ctx| {
        if !is_current(unit, &key, &id)? {
            return Ok(Flow::Return(Value::Null));
        }
        let status = if plant::on("ovs-confirmed-as-loading") { "loading" } else { "confirmed" };
        write_entry(&mut unit.core, ctx, &key, status, Some(proof.clone()))?;
        Ok(Flow::Return(proof))
    })
}

/// The `catch` and the `finally` around the task's body, once it returned or threw (a suspension passes through).
fn complete(ctx: &mut Ctx<'_>, _task: &Obj, scope: &Request, completion: Js<Flow>) -> Js<Flow> {
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    if let Ok(Flow::Suspended) = completion {
        return completion;
    }
    let (key, id) = (scope.key.clone(), scope.id.clone());
    // catch { if (pending.get(key)?.id === id) set(error); return null; }
    let completion = match completion {
        Err(_) => with_unit(ctx, &scope.handle, |unit, ctx| {
            if is_current(unit, &key, &id)? && !plant::on("ovs-error-unwritten") {
                write_entry(&mut unit.core, ctx, &key, "error", None)?;
            }
            Ok(Flow::Return(Value::Null))
        }),
        done => done,
    };
    if ctx.halted() {
        return Err(Value::Undefined);
    }
    // finally { if (pending.get(key)?.id === id) pending.delete(key); }
    with_unit(ctx, &scope.handle, |unit, _| {
        if is_current(unit, &key, &id)? && !plant::on("ovs-pending-kept") {
            map_delete(&unit.family.pending, &key, "pending")?;
        }
        Ok(())
    })?;
    completion
}

/// `refresh(sessionId, directory, options = {})`.
fn refresh(unit: &mut Unit<ObjectiveVerificationStore>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js {
    let (session_id, directory) = (arg(args, 0), arg(args, 1));
    let options = match arg(args, 2) {
        Value::Undefined => record(&[]),
        given => given,
    };
    let key = key_of(&session_id, &directory)?;
    let existing = map_get(&unit.family.pending, &key, "pending")?;
    // existing && !options.force && !options.expectedObjectiveId && !options.originatingMessageId
    let plain = truthy(&existing)
        && !plant::on("ovs-never-coalesced")
        && !truthy(&get(&options, "force", "options.force")?)
        && !truthy(&get(&options, "expectedObjectiveId", "options.expectedObjectiveId")?)
        && (plant::on("ovs-origin-coalesced") || !truthy(&get(&options, "originatingMessageId", "options.originatingMessageId")?));
    if plain {
        return get(&existing, "promise", "existing.promise");
    }
    let id = Value::Number(to_number(&unit.family.sequence) + 1.0);
    unit.family.sequence = id.clone();
    write_entry(&mut unit.core, ctx, &key, "loading", None)?;
    let scope = Request {
        handle: unit.family.handle.clone(),
        session_id,
        directory,
        options,
        key: key.clone(),
        id: id.clone(),
    };
    let started = promise::promise_resolve(ctx, Value::Undefined)?;
    let derived = promise::then(
        ctx.jobs(),
        &started,
        Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| {
            let task = promise::async_call(ctx, move |ctx, task| {
                let completion = request(ctx, task, scope.clone());
                complete(ctx, task, &scope, completion)
            })?;
            Ok(Value::Object(task))
        })),
        None,
    );
    let promise = Value::Object(derived);
    let entry = record(&[("id", id), ("promise", promise.clone())]);
    map_set(&unit.family.pending, key, entry, "pending")?;
    Ok(promise)
}

impl StoreFamily for ObjectiveVerificationStore {
    const STORE: &'static str = "useObjectiveVerificationStore";
    const EXPORTS: &'static [&'static str] = EXPORTS;
    const BINDINGS: &'static [&'static str] = &["pending", "sequence"];
    const LET_BINDINGS: &'static [&'static str] = &["sequence"];

    /// The module loads: `create((set) => ({ entries: {}, refresh }))`, an empty Map and `sequence = 0`.
    fn load(core: &mut Core) -> Self {
        let refresh = core.action("refresh", "refresh");
        core.init(record(&[("entries", record(&[])), ("refresh", refresh)]));
        ObjectiveVerificationStore {
            pending: new_map(),
            sequence: Value::Number(0.0),
            handle: Handle::new(),
        }
    }

    fn bind(&mut self, handle: Handle<Self>) {
        self.handle = handle;
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.pending.clone(), self.sequence.clone()]
    }

    fn assign(&mut self, name: &str, value: Value) {
        if name == "sequence" {
            self.sequence = value;
        }
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        match callable {
            Callable::Action("refresh") => refresh(unit, ctx, args),
            Callable::Export("objectiveVerificationKey") => key_of(&arg(args, 0), &arg(args, 1)),
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded), shared with its promise jobs.
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Shared::<ObjectiveVerificationStore>::load())
}
