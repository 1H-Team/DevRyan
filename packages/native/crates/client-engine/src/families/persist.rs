//! zustand 5.0.15's persist middleware (`esm/middleware.mjs` `persist`, with `createJSONStorage`), as the stores of
//! packages C17, C23 and C27 use it: `persist(config, { name, version?, storage: createJSONStorage(() =>
//! getSafeStorage()), partialize, merge?, onRehydrateStorage?, migrate? })`, a synchronous storage and a synchronous
//! `migrate`.
//!
//! - While the module loads, `createJSONStorage` calls `getSafeStorage()` (a port taken at load) and the hydration runs
//!   synchronously (`toThenable`): `onRehydrateStorage(state)` first (the stores' outer function only hands back the
//!   callback, `Rehydrate`), then the storage's `getItem(name)` (load calls) and `JSON.parse` of what it answered.
//!   Nothing stored (`null`, or parsed text that is falsy) merges `undefined`; a parsed copy whose `version` is a
//!   number other than the store's is migrated by the store's `migrate(state, version)` when it has one (package C27:
//!   what it answers is merged, and after the merged state is set the middleware writes it back, `setItem()`, a load
//!   call on the storage), else not migrated (zustand logs an error) and merges `undefined`; any other merges its
//!   `state`. A `migrate` that throws, like a merge that throws, leaves the state as the module made it. `merge(persisted, made)` (the store's own, `Hydration::merge`, or zustand's
//!   `{ ...made, ...persisted }`) is set as the whole state, silently while the store is made (package C23: a stored
//!   copy through the permission store's merge), and the callback is called with it (`callback(state, undefined)`).
//!   `getInitialState()` stays the state the module made. A `getItem` that throws, text that is no JSON and a merge
//!   that throws leave the state as the module made it and call the callback with the error
//!   (`callback(undefined, error)`). A promise answered, an answer that is neither text nor nullish, and a throw of the
//!   `getSafeStorage()` call (the store then has no storage and warns on every set) are refused: no recording holds one.
//! - Every `set` of the module's actions, and the API's `setState` (the test's), sets the state and then writes it:
//!   `storage.setItem(name, JSON.stringify({ state: partialize({ ...get() }), version }))`, a port call on the storage
//!   object (an effect of the step) whose answer `setState` answers; the write comes even when the set changed nothing.
//! - A seed is the harness's own `setState` (engine-ts.mjs): its write is no effect of the case, and the Rust runner's
//!   seed sets the state without one (`Core::seed`).
//!
//! The dev-gated devtools middleware the stores also use (`stores/utils/devtoolsGate.ts`) is a pass-through outside a
//! development build (`enabled: import.meta.env.DEV`, unset under the test runner, and no Redux extension): nothing of
//! it is reproduced.

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Proto, Value, json_parse, json_stringify, member, s, spread_into, truthy};
use crate::plant;
use crate::promise::as_promise;

use super::store::{Core, record};

/// The store's own `merge(persistedState, currentState)`: the hydrated state.
pub type Merge = fn(&mut Ctx<'_>, &Value, &Value) -> Js;
/// The callback `onRehydrateStorage` handed back, called after the hydration with `(state, error)`: `(state,
/// undefined)` when it set the merged state, `(undefined, error)` when it failed.
pub type Rehydrate = fn(&mut Ctx<'_>, &Value, &Value) -> Js<()>;

/// The store's own `migrate(persistedState, version)` (synchronous): the state to merge.
pub type Migrate = fn(&mut Ctx<'_>, &Value, &Value) -> Js;
/// The store's `partialize(state)`: what a write stores of the state.
pub type Partialize = fn(&Value) -> Js;

/// What a store gives the middleware beyond its name: its `version`, and its `merge`, `onRehydrateStorage` and
/// `migrate` if any (a store with a `migrate` gives its `partialize` too, for the write after a migration).
pub struct Hydration {
    pub version: f64,
    pub merge: Option<Merge>,
    pub rehydrate: Option<Rehydrate>,
    pub migrate: Option<(Migrate, Partialize)>,
}

impl Hydration {
    /// zustand's defaults: `{ ...current, ...persisted }`, no callback, no migration.
    pub const fn plain(version: f64) -> Hydration {
        Hydration {
            version,
            merge: None,
            rehydrate: None,
            migrate: None,
        }
    }
}

/// `createJSONStorage(() => getSafeStorage())` and the hydration, while the module loads: the storage port object.
pub fn hydrate(core: &mut Core, ctx: &mut Ctx<'_>, name: &'static str, hydration: &Hydration) -> Js {
    let storage = storage(ctx, name)?;
    hydrate_from(core, ctx, &storage, name, hydration)?;
    Ok(storage)
}

/// `createJSONStorage(() => getSafeStorage())`, which the middleware's options make before the store is (package
/// C27: what the module reads in between, its own load reads, comes before the hydration): the storage port object.
pub fn storage(ctx: &mut Ctx<'_>, name: &'static str) -> Js {
    match ctx.port("getSafeStorage", &[]) {
        Ok(storage) => Ok(storage),
        Err(thrown) if ctx.halted() => Err(thrown),
        Err(_) => Err(ctx.refuse(format!(
            "getSafeStorage() threw while the {name} store loaded: a store with no storage, which no recording holds"
        ))),
    }
}

/// The hydration from `storage` (`storage()`), while the module loads, of the state the module made.
pub fn hydrate_from(core: &mut Core, ctx: &mut Ctx<'_>, storage: &Value, name: &'static str, hydration: &Hydration) -> Js<()> {
    let storage = storage.clone();
    let made = core.state();
    let read = |ctx: &mut Ctx<'_>| -> Js {
        let get_item = ctx.member(&storage, "getItem", "storage.getItem")?;
        ctx.call(&get_item, &[Value::str(name)], "storage.getItem")
    };
    // `toThenable(storage.getItem)(name)`: what it answered parsed (`str === null ? null : JSON.parse(str)`), or what
    // the read or the parse threw (the hydration's `catch`).
    let parsed = match read(ctx) {
        Err(thrown) if ctx.halted() => return Err(thrown),
        Err(thrown) => Err(thrown),
        Ok(raw) if raw.is_nullish() => Ok(Value::Null),
        Ok(Value::String(text)) => json_parse(&text),
        Ok(raw) if as_promise(&raw).is_some() => {
            return Err(ctx.refuse(format!(
                "a promise answered by the {name} store's storage read while its module loads, which no recording holds"
            )));
        }
        Ok(_) => {
            return Err(ctx.refuse(format!(
                "a stored copy of the {name} store that is no text while its module loads, which no recording holds"
            )));
        }
    };
    let mut migrated = false;
    let merged = parsed.and_then(|copy| {
        // `[migrated, migratedState]`: a copy of another version is migrated by the store's `migrate`, or, with none,
        // not migrated, so nothing is merged.
        let persisted = if !truthy(&copy) {
            Value::Undefined
        } else {
            let version = member(&copy, &s("version")).unwrap_or(Value::Undefined);
            let other_version = matches!(version, Value::Number(stored) if stored != hydration.version);
            let state = member(&copy, &s("state")).unwrap_or(Value::Undefined);
            if other_version && !plant::on("persist-stored-version-unchecked") {
                match hydration.migrate {
                    Some((migrate, _)) if !plant::on("persist-migrate-skipped") => {
                        let answer = migrate(ctx, &state, &version)?;
                        migrated = true;
                        answer
                    }
                    _ => Value::Undefined,
                }
            } else {
                state
            }
        };
        match hydration.merge {
            Some(merge) => merge(ctx, &persisted, &made),
            None => Ok(default_merge(&persisted, &made)),
        }
    });
    let state = match merged {
        Err(thrown) if ctx.halted() => return Err(thrown),
        Err(error) => {
            if let Some(rehydrate) = hydration.rehydrate {
                rehydrate(ctx, &Value::Undefined, &error)?;
            }
            return Ok(());
        }
        Ok(state) => state,
    };
    if !plant::on("persist-hydrate-keeps-made-state") {
        core.seed(state);
    }
    // `if (migrated) return setItem()`: the migrated state written back; what the write throws goes to the callback.
    if migrated && let Some((_, partialize)) = hydration.migrate {
        let written = partialize(&core.state()).and_then(|partial| write(ctx, &storage, name, hydration.version, partial));
        match written {
            Err(thrown) if ctx.halted() => return Err(thrown),
            Err(error) => {
                if let Some(rehydrate) = hydration.rehydrate {
                    rehydrate(ctx, &Value::Undefined, &error)?;
                }
                return Ok(());
            }
            Ok(_) => {}
        }
    }
    if let Some(rehydrate) = hydration.rehydrate {
        let state = core.state();
        rehydrate(ctx, &state, &Value::Undefined)?;
    }
    Ok(())
}

/// zustand's default `merge`: `{ ...currentState, ...persistedState }`.
fn default_merge(persisted: &Value, current: &Value) -> Value {
    let mut props = Props::default();
    spread_into(&mut props, current);
    spread_into(&mut props, persisted);
    Value::Object(Obj::new(Kind::Object(Proto::Object), props))
}

/// The middleware's `setItem()` after a set: `storage.setItem(name, JSON.stringify({ state, version }))`, `state` the
/// store's `partialize` of the state; what the storage's `setItem` answered.
pub fn write(ctx: &mut Ctx<'_>, storage: &Value, name: &str, version: f64, state: Value) -> Js {
    if plant::on("persist-write-skipped") {
        return Ok(Value::Undefined);
    }
    let set_item = ctx.member(storage, "setItem", "storage.setItem")?;
    let mut members = vec![("state", state)];
    if !plant::on("persist-version-dropped") {
        members.push(("version", Value::Number(version)));
    }
    let text = json_stringify(&record(&members))?.map_or(Value::Undefined, Value::String);
    ctx.call(&set_item, &[Value::str(name), text], "storage.setItem")
}
