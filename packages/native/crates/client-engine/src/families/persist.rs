//! zustand 5.0.15's persist middleware (`esm/middleware.mjs` `persist`, with `createJSONStorage`), as the stores of
//! packages C17 and C23 use it: `persist(config, { name, version?, storage: createJSONStorage(() => getSafeStorage()),
//! partialize, merge?, onRehydrateStorage? })`, a synchronous storage, no `migrate`.
//!
//! - While the module loads, `createJSONStorage` calls `getSafeStorage()` (a port taken at load) and the hydration runs
//!   synchronously (`toThenable`): `onRehydrateStorage(state)` first (the stores' outer function only hands back the
//!   callback, `Rehydrate`), then the storage's `getItem(name)` (load calls) and `JSON.parse` of what it answered.
//!   Nothing stored (`null`, or parsed text that is falsy) merges `undefined`; a parsed copy whose `version` is a
//!   number other than the store's is not migrated (no `migrate`: zustand logs an error) and merges `undefined` too;
//!   any other merges its `state`. `merge(persisted, made)` (the store's own, `Hydration::merge`, or zustand's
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

/// What a store gives the middleware beyond its name: its `version`, and its `merge` and `onRehydrateStorage` if any.
pub struct Hydration {
    pub version: f64,
    pub merge: Option<Merge>,
    pub rehydrate: Option<Rehydrate>,
}

impl Hydration {
    /// zustand's defaults: `{ ...current, ...persisted }`, no callback.
    pub const fn plain(version: f64) -> Hydration {
        Hydration {
            version,
            merge: None,
            rehydrate: None,
        }
    }
}

/// `createJSONStorage(() => getSafeStorage())` and the hydration, while the module loads: the storage port object.
pub fn hydrate(core: &mut Core, ctx: &mut Ctx<'_>, name: &'static str, hydration: &Hydration) -> Js {
    let storage = match ctx.port("getSafeStorage", &[]) {
        Ok(storage) => storage,
        Err(thrown) if ctx.halted() => return Err(thrown),
        Err(_) => {
            return Err(ctx.refuse(format!(
                "getSafeStorage() threw while the {name} store loaded: a store with no storage, which no recording holds"
            )));
        }
    };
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
    let merged = parsed.and_then(|copy| {
        // `[migrated, migratedState]`: a copy of another version is not migrated (no `migrate`), so nothing is merged.
        let persisted = if !truthy(&copy) {
            Value::Undefined
        } else {
            let version = member(&copy, &s("version")).unwrap_or(Value::Undefined);
            let other_version = matches!(version, Value::Number(stored) if stored != hydration.version);
            if other_version && !plant::on("persist-stored-version-unchecked") {
                Value::Undefined
            } else {
                member(&copy, &s("state")).unwrap_or(Value::Undefined)
            }
        };
        match hydration.merge {
            Some(merge) => merge(ctx, &persisted, &made),
            None => Ok(default_merge(&persisted, &made)),
        }
    });
    match merged {
        Err(thrown) if ctx.halted() => Err(thrown),
        Err(error) => {
            if let Some(rehydrate) = hydration.rehydrate {
                rehydrate(ctx, &Value::Undefined, &error)?;
            }
            Ok(storage)
        }
        Ok(state) => {
            if !plant::on("persist-hydrate-keeps-made-state") {
                core.seed(state);
            }
            if let Some(rehydrate) = hydration.rehydrate {
                let state = core.state();
                rehydrate(ctx, &state, &Value::Undefined)?;
            }
            Ok(storage)
        }
    }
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
