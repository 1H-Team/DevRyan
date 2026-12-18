//! `packages/ui/src/sync/directory-disposal.ts` (family `directory-disposal`, package C5): directory teardown
//! helpers. `createRestartSafeOwnershipCleanup` hands out closures (an activation, and per activation a release) and
//! hands the caller's scheduler a job (a `callback` input when the test runs it); `clearDirectoryMaterializations`
//! clears the retry timers it finds (a `timer.clear` effect, of the test's own handle in the recording).
//!
//! The closures are this unit's: each made function is kept by identity with what it closes over, so a later step
//! that calls it by its handed-out name, or a callback of the job the scheduler got, runs it as ported.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Str, Value, error, get, own_keys, s, strict_equals, to_string, truthy, type_of};
use crate::plant;

use super::store::{map_delete, map_entries, map_get, new_set, set_add, set_delete};
use super::{Injected, Instance, arg};

pub const EXPORTS: &[&str] = &[
    "createRestartSafeOwnershipCleanup",
    "releaseDirectoryRoutingIndex",
    "clearDirectoryMaterializations",
    "clearDirectoryPrefixedEntries",
];

/// The caller's cleanup and scheduler are ports (the port map's injected items: each the argument itself).
pub const INJECTED: &[Injected] = &[
    Injected {
        entry: "createRestartSafeOwnershipCleanup",
        member: None,
        arg: 0,
        key: None,
        name: "cleanup",
        only_function: false,
        collections: false,
    },
    Injected {
        entry: "createRestartSafeOwnershipCleanup",
        member: None,
        arg: 1,
        key: None,
        name: "schedule",
        only_function: false,
        collections: false,
    },
];

/// What a closure of `createRestartSafeOwnershipCleanup` closes over.
#[derive(Clone)]
struct Owner {
    cleanup: Value,
    /// The scheduler; `None`: the default one (`queueMicrotask(cleanup)`).
    schedule: Option<Value>,
    generation: Rc<Cell<f64>>,
}

#[derive(Clone)]
enum Closure {
    /// `() => { generation += 1; ... return release }`
    Activate(Owner),
    /// `() => { if (requested) return; requested = true; schedule(job) }`
    Release { owner: Owner, active: f64, requested: Rc<Cell<bool>> },
    /// `() => { if (generation === activeGeneration) cleanup() }`
    Job { owner: Owner, active: f64 },
}

/// A unit: the closures its module made, by identity.
#[derive(Default)]
pub struct DirectoryDisposal {
    closures: HashMap<u64, Closure>,
}

/// An arrow function the module made (its name is `""`: none is bound to a name).
fn closure_object() -> Obj {
    Obj::new(Kind::Function { name: s(""), port: None }, Props::default())
}

impl DirectoryDisposal {
    fn make(&mut self, closure: Closure) -> Value {
        let made = closure_object();
        self.closures.insert(made.id(), closure);
        Value::Object(made)
    }

    fn run(&mut self, ctx: &mut Ctx<'_>, closure: Closure) -> Js {
        match closure {
            Closure::Activate(owner) => {
                if !plant::on("directory-disposal-generation-kept") {
                    owner.generation.set(owner.generation.get() + 1.0);
                }
                let active = owner.generation.get();
                let requested = Rc::new(Cell::new(false));
                Ok(self.make(Closure::Release { owner, active, requested }))
            }
            Closure::Release { owner, active, requested } => {
                if requested.get() && !plant::on("directory-disposal-release-twice") {
                    return Ok(Value::Undefined);
                }
                requested.set(true);
                let job = self.make(Closure::Job { owner: owner.clone(), active });
                if plant::on("directory-disposal-cleanup-unscheduled") {
                    // The planted difference: the release cleans up at once instead of scheduling the job.
                    ctx.call(&owner.cleanup, &[], "cleanup")?;
                    return Ok(Value::Undefined);
                }
                match &owner.schedule {
                    Some(schedule) => {
                        ctx.call(schedule, &[job], "schedule")?;
                    }
                    // `queueMicrotask(cleanup)`: the job runs once the delivery's synchronous part returned.
                    None => {
                        let Value::Object(job) = job else { unreachable!("make makes an object") };
                        let closure = self.closures.get(&job.id()).cloned();
                        ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| match closure {
                            Some(Closure::Job { owner, active }) => {
                                if owner.generation.get() == active {
                                    ctx.call(&owner.cleanup, &[], "cleanup")?;
                                }
                                Ok(())
                            }
                            _ => Ok(()),
                        }));
                    }
                }
                Ok(Value::Undefined)
            }
            Closure::Job { owner, active } => {
                let current = owner.generation.get() == active;
                if current != plant::on("directory-disposal-stale-job-runs") {
                    ctx.call(&owner.cleanup, &[], "cleanup")?;
                }
                Ok(Value::Undefined)
            }
        }
    }
}

impl Instance for DirectoryDisposal {
    fn call(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        Some(match export {
            "createRestartSafeOwnershipCleanup" => {
                // `schedule = scheduleOwnershipCleanup`: the default applies to `undefined` only.
                let schedule = match arg(args, 1) {
                    Value::Undefined => None,
                    given => Some(given),
                };
                let owner = Owner {
                    cleanup: arg(args, 0),
                    schedule,
                    generation: Rc::new(Cell::new(0.0)),
                };
                Ok(self.make(Closure::Activate(owner)))
            }
            "releaseDirectoryRoutingIndex" => release_directory_routing_index(&arg(args, 0), &arg(args, 1), &arg(args, 2)),
            "clearDirectoryMaterializations" => clear_directory_materializations(ctx, &arg(args, 0), &arg(args, 1)),
            "clearDirectoryPrefixedEntries" => clear_directory_prefixed_entries(&arg(args, 0), &arg(args, 1), &arg(args, 2)),
            _ => return None,
        })
    }

    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &Obj, _args: &[Value]) -> Option<Js> {
        let closure = self.closures.get(&function.id())?.clone();
        Some(self.run(ctx, closure))
    }

    fn owns(&self, function: &Obj) -> bool {
        self.closures.contains_key(&function.id())
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn Instance> {
    Box::new(DirectoryDisposal::default())
}

/// `Object.keys(value)` (the engine's TypeError for `null` and `undefined`).
fn keys(value: &Value, expression: &str) -> Js<Vec<Str>> {
    match value {
        Value::Object(object) => Ok(own_keys(object)),
        Value::String(text) => Ok((0..text.len()).map(|index| s(&index.to_string())).collect()),
        Value::Undefined | Value::Null => Err(error("TypeError", &format!("client-engine: Object.keys of {} ({expression})", type_of(value)))),
        _ => Ok(Vec::new()),
    }
}

/// `for (const x of value)` over a Set (or an array): its members as they are now (the loops here change other
/// collections than the one they iterate).
fn members(value: &Value, expression: &str) -> Js<Vec<Value>> {
    crate::js::iterate(value, expression)
}

/// `snapshot.session.map((session) => session.id)`, spread: a hole stays a hole in the map's result, which the
/// spread gives as `undefined`; anything but an array is the engine's TypeError (`.map is not a function`).
fn session_ids(sessions: &Value) -> Js<Vec<Value>> {
    let Value::Object(array) = sessions else {
        return Err(error("TypeError", "client-engine: snapshot.session.map is not a function"));
    };
    let Some(length) = array.array_len() else {
        return Err(error("TypeError", "client-engine: snapshot.session.map is not a function"));
    };
    // The engine's bound on what it lays out (the RangeError of `elements`).
    array.elements().unwrap_or(Ok(Vec::new()))?;
    let mut out = vec![Value::Undefined; length as usize];
    for (index, session) in array.present_elements_indexed() {
        out[index as usize] = get(&session, "id", "session.id")?;
    }
    Ok(out)
}

/// `removeRoutingSession(routingIndex, sessionID)`.
fn remove_routing_session(index: &Value, session: &Value) -> Js<()> {
    let by_session = get(index, "sessionDirectoryById", "routingIndex.sessionDirectoryById")?;
    map_delete(&by_session, session, "routingIndex.sessionDirectoryById")?;
    let ids_by_session = get(index, "sessionMessageIdsById", "routingIndex.sessionMessageIdsById")?;
    let message_ids = map_get(&ids_by_session, session, "routingIndex.sessionMessageIdsById")?;
    if truthy(&message_ids) && !plant::on("directory-disposal-messages-kept") {
        let by_message = get(index, "messageSessionById", "routingIndex.messageSessionById")?;
        for message in members(&message_ids, "messageIDs")? {
            map_delete(&by_message, &message, "routingIndex.messageSessionById")?;
        }
    }
    map_delete(&ids_by_session, session, "routingIndex.sessionMessageIdsById")?;
    Ok(())
}

fn release_directory_routing_index(index: &Value, directory: &Value, snapshot: &Value) -> Js {
    let sessions = get(snapshot, "session", "snapshot.session")?;
    let mut ids = session_ids(&sessions)?;
    let messages = get(snapshot, "message", "snapshot.message")?;
    if !plant::on("directory-disposal-message-keys-ignored") {
        ids.extend(keys(&messages, "snapshot.message")?.into_iter().map(Value::String));
    }
    let released = new_set();
    for id in ids {
        set_add(&released, id, "sessionIDs")?;
    }
    let by_session = get(index, "sessionDirectoryById", "routingIndex.sessionDirectoryById")?;
    for (session, indexed) in map_entries(&by_session, "routingIndex.sessionDirectoryById")? {
        if strict_equals(&indexed, directory) {
            set_add(&released, session, "sessionIDs")?;
        }
    }
    for session in members(&released, "sessionIDs")? {
        remove_routing_session(index, &session)?;
    }
    let parts = get(snapshot, "part", "snapshot.part")?;
    let by_message = get(index, "messageSessionById", "routingIndex.messageSessionById")?;
    for message in keys(&parts, "snapshot.part")? {
        if plant::on("directory-disposal-part-keys-ignored") {
            break;
        }
        map_delete(&by_message, &Value::String(message), "routingIndex.messageSessionById")?;
    }
    Ok(released)
}

fn clear_directory_materializations(ctx: &mut Ctx<'_>, pending: &Value, directory: &Value) -> Js {
    let mut cleared = 0.0;
    // Only the entry being visited is deleted, so the live iteration and a snapshot of the entries agree.
    for (key, entry) in map_entries(pending, "pending")? {
        let owner = get(&entry, "directory", "entry.directory")?;
        if !strict_equals(&owner, directory) {
            continue;
        }
        let timer = get(&entry, "retryTimer", "entry.retryTimer")?;
        if truthy(&timer) && !plant::on("directory-disposal-timer-not-cleared") {
            ctx.clear_timer(&timer)?;
            if plant::on("directory-disposal-timer-cleared-twice") {
                ctx.clear_timer(&timer)?;
            }
        }
        map_delete(pending, &key, "pending")?;
        cleared += 1.0;
    }
    Ok(Value::Number(cleared))
}

fn clear_directory_prefixed_entries(collection: &Value, directory: &Value, separator: &Value) -> Js {
    let separator = match separator {
        Value::Undefined => s("\n"),
        given => to_string(given)?,
    };
    let prefix: Str = [&to_string(directory)?[..], &separator[..]].concat().into();
    let keys: Vec<Value> = match collection {
        Value::Object(object) => match &object.borrow().kind {
            Kind::Map(entries) => entries.iter().map(|(key, _)| key.clone()).collect(),
            Kind::Set(values) => values.clone(),
            _ => return Err(error("TypeError", "client-engine: collection.keys is not a function")),
        },
        _ => return Err(crate::js::not_an_object(collection, "collection.keys")),
    };
    let is_map = matches!(collection, Value::Object(object) if matches!(object.borrow().kind, Kind::Map(_)));
    let mut cleared = 0.0;
    for key in keys {
        let Value::String(text) = &key else {
            return Err(error("TypeError", "client-engine: key.startsWith is not a function"));
        };
        if !text.starts_with(&prefix) {
            continue;
        }
        if is_map {
            map_delete(collection, &key, "collection")?;
        } else {
            set_delete(collection, &key, "collection")?;
        }
        cleared += 1.0;
    }
    Ok(Value::Number(cleared))
}
