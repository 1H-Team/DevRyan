//! `packages/ui/src/stores/useSessionChangeAttributionStore.ts` (family `session-change-attribution-store`, package
//! C18): the files each session changed, a zustand store of one Map keyed by `<directory>\0<session>` (the directory
//! trimmed, backslashes made slashes, trailing slashes dropped). `reconcileSessionChangeAttribution` projects the
//! session (`lib/sessionChangeAttribution`, inlined: `session_change_attribution.rs`, its tool status normalization
//! the tool-status family's port) and, through an updater, keeps the state itself when the entry is equal, else
//! writes a copied Map without the entry (an empty attribution) or with the new one. The two clears copy the Map only
//! when a key goes. The session message loader calls reconcile with its directory store's state, a port object of
//! its own (a crossing): the projection's reads of it are this family's effects.

use crate::ctx::Ctx;
use crate::js::{Js, Str, Value, error, get, to_string, truthy};
use crate::plant;

use super::session_change_attribution::{empty_attribution, equal, normalize_directory, project};
use super::store::{Callable, Core, StoreFamily, Unit, copy_map, map_delete, map_entries, map_get, map_has, map_set, new_map, read, record};

pub struct SessionChangeAttributionStore {
    /// `lib/sessionChangeAttribution`'s frozen empty attribution (the module the store loads).
    empty: Value,
}

/// `getSessionChangeAttributionKey(directory, sessionID)`: `${normalizeDirectory(directory)}\0${sessionID}`.
fn key_of(directory: &Value, session_id: &Value) -> Js<Str> {
    let directory = normalize_directory(directory, "value.trim")?;
    let session = to_string(session_id)?;
    let mut key = directory.to_vec();
    if !plant::on("scas-key-without-separator") {
        key.push(0);
    }
    key.extend_from_slice(&session);
    Ok(key.into())
}

/// The prefix of a directory's keys: `${normalizeDirectory(directory)}\0`.
fn prefix_of(directory: &Value) -> Js<Vec<u16>> {
    let mut prefix = normalize_directory(directory, "value.trim")?.to_vec();
    if !plant::on("scas-prefix-without-separator") {
        prefix.push(0);
    }
    Ok(prefix)
}

/// `key.startsWith(prefix)` for a key of the Map (a string; any other key is `startsWith` on no string).
fn starts_with(key: &Value, prefix: &[u16]) -> Js<bool> {
    match key {
        Value::String(text) => Ok(text.starts_with(prefix)),
        _ => Err(error("TypeError", "client-engine: key.startsWith on a key that is no string is not reproduced")),
    }
}

/// `current.entries`.
fn entries(state: &Value) -> Js {
    read(state, "entries", "current.entries")
}

impl SessionChangeAttributionStore {
    /// `reconcileSessionChangeAttribution(directory, sessionID, state)`.
    fn reconcile(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let directory = super::arg(args, 0);
        let session_id = super::arg(args, 1);
        let state = super::arg(args, 2);
        if !truthy(&directory) || !truthy(&session_id) {
            return Ok(());
        }
        let key = Value::String(key_of(&directory, &session_id)?);
        let empty = unit.family.empty.clone();
        let next = project(ctx, &state, &session_id, &directory, &empty)?;
        unit.core.update(ctx, |current| {
            let previous = map_get(&entries(current)?, &key, "current.entries")?;
            if equal(&previous, &next)? && !plant::on("scas-equal-rewrites") {
                return Ok(current.clone());
            }
            let copied = copy_map(&entries(current)?, "current.entries")?;
            let paths = get(&next, "paths", "next.paths")?;
            let empty_paths = crate::js::strict_equals(&get(&paths, "length", "next.paths.length")?, &Value::Number(0.0));
            if empty_paths && !truthy(&get(&next, "hasUnattributedMutations", "next.hasUnattributedMutations")?) && !plant::on("scas-empty-kept") {
                map_delete(&copied, &key, "entries")?;
            } else {
                map_set(&copied, key.clone(), next.clone(), "entries")?;
            }
            Ok(record(&[("entries", copied)]))
        })
    }

    /// `clearSessionChangeAttribution(directory, sessionID)`.
    fn clear_session(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let directory = super::arg(args, 0);
        let session_id = super::arg(args, 1);
        if !truthy(&directory) || !truthy(&session_id) || plant::on("scas-clear-skipped") {
            return Ok(());
        }
        let key = Value::String(key_of(&directory, &session_id)?);
        unit.core.update(ctx, |current| {
            if !map_has(&entries(current)?, &key, "current.entries")? && !plant::on("scas-clear-absent-rewrites") {
                return Ok(current.clone());
            }
            let copied = copy_map(&entries(current)?, "current.entries")?;
            map_delete(&copied, &key, "entries")?;
            Ok(record(&[("entries", copied)]))
        })
    }

    /// `clearDirectorySessionChangeAttributions(directory)`.
    fn clear_directory(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let directory = super::arg(args, 0);
        if !truthy(&directory) {
            return Ok(());
        }
        let prefix = prefix_of(&directory)?;
        unit.core.update(ctx, |current| {
            // `[...current.entries.keys()].some((key) => key.startsWith(prefix))`.
            let mut any = false;
            for (key, _) in map_entries(&entries(current)?, "current.entries")? {
                if starts_with(&key, &prefix)? {
                    any = true;
                    break;
                }
            }
            if !any {
                return Ok(current.clone());
            }
            let copied = copy_map(&entries(current)?, "current.entries")?;
            for (key, _) in map_entries(&copied, "entries")? {
                if starts_with(&key, &prefix)? {
                    map_delete(&copied, &key, "entries")?;
                    if plant::on("scas-directory-clears-one") {
                        break;
                    }
                }
            }
            Ok(record(&[("entries", copied)]))
        })
    }
}

impl StoreFamily for SessionChangeAttributionStore {
    const STORE: &'static str = "useSessionChangeAttributionStore";
    const EXPORTS: &'static [&'static str] = &[
        "getSessionChangeAttributionKey",
        "reconcileSessionChangeAttribution",
        "clearSessionChangeAttribution",
        "clearDirectorySessionChangeAttributions",
    ];
    const BINDINGS: &'static [&'static str] = &[];
    const LET_BINDINGS: &'static [&'static str] = &[];

    fn load(core: &mut Core) -> Self {
        core.init(record(&[("entries", new_map())]));
        SessionChangeAttributionStore { empty: empty_attribution() }
    }

    fn bindings(&self) -> Vec<Value> {
        Vec::new()
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        match callable {
            Callable::Export("getSessionChangeAttributionKey") => {
                return Ok(Value::String(key_of(&super::arg(args, 0), &super::arg(args, 1))?));
            }
            Callable::Export("reconcileSessionChangeAttribution") => Self::reconcile(unit, ctx, args)?,
            Callable::Export("clearSessionChangeAttribution") => Self::clear_session(unit, ctx, args)?,
            Callable::Export("clearDirectorySessionChangeAttributions") => Self::clear_directory(unit, ctx, args)?,
            _ => {}
        }
        Ok(Value::Undefined)
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<SessionChangeAttributionStore>::load())
}
