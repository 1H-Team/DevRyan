//! zustand 5.0.15's persist middleware (`esm/middleware.mjs` `persist`, with `createJSONStorage`), as the stores of
//! package C17 use it: `persist(config, { name, version?, storage: createJSONStorage(() => getSafeStorage()),
//! partialize })`, a synchronous storage, no `migrate`, no `merge`, no `onRehydrateStorage`.
//!
//! - While the module loads, `createJSONStorage` calls `getSafeStorage()` (a port taken at load) and the hydration
//!   calls that storage's `getItem(name)` (load calls). Nothing stored (`null`) leaves the state a fresh copy of the
//!   state the module made (`merge(undefined, configResult)`, `{ ...configResult }`), set silently while the store is
//!   made; `getInitialState()` stays the state the module made. A stored copy, a promise, a throw of the
//!   `getSafeStorage()` call (the store then has no storage and warns on every set) are refused: no recording holds one.
//!   A `getItem` that throws leaves the state as the module made it (the hydration's `catch`).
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
use crate::js::{Js, Value, json_stringify};
use crate::plant;

use super::provider_recovery_store::spread_with;
use super::store::{Core, record};

/// `createJSONStorage(() => getSafeStorage())` and the hydration, while the module loads: the storage port object.
pub fn hydrate(core: &mut Core, ctx: &mut Ctx<'_>, name: &'static str) -> Js {
    let storage = match ctx.port("getSafeStorage", &[]) {
        Ok(storage) => storage,
        Err(thrown) if ctx.halted() => return Err(thrown),
        Err(_) => {
            return Err(ctx.refuse(format!(
                "getSafeStorage() threw while the {name} store loaded: a store with no storage, which no recording holds"
            )));
        }
    };
    let read = |ctx: &mut Ctx<'_>| -> Js {
        let get_item = ctx.member(&storage, "getItem", "storage.getItem")?;
        ctx.call(&get_item, &[Value::str(name)], "storage.getItem")
    };
    match read(ctx) {
        Err(thrown) if ctx.halted() => Err(thrown),
        // The hydration's thenable catches: nothing rehydrated, the state the module made.
        Err(_) => Ok(storage),
        Ok(raw) if raw.is_nullish() => {
            if !plant::on("persist-hydrate-keeps-made-state") {
                let made = core.state();
                core.seed(spread_with(&made, &[]));
            }
            Ok(storage)
        }
        Ok(_) => Err(ctx.refuse(format!(
            "a persisted copy of the {name} store while its module loads, which no recorded case hydrates"
        ))),
    }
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
