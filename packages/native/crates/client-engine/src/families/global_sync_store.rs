//! `packages/ui/src/sync/global-sync-store.ts` (family `global-sync-store`, package C4): the global sync state and its
//! bootstrap epoch, a zustand store whose actions sit in its `actions` group. `INITIAL_GLOBAL_STATE` (`sync/types.ts`)
//! is inlined: one object for the module's life, spread into the store at load and by `reset`.

use crate::ctx::Ctx;
use crate::js::{Js, Value, add, s};
use crate::plant;

use super::store::{Callable, Core, StoreFamily, Unit, read, record};

/// The module: `INITIAL_GLOBAL_STATE`, the one object the store spreads.
pub struct GlobalSyncStore {
    initial: Value,
}

fn initial_global_state() -> Value {
    record(&[
        ("ready", Value::Bool(false)),
        (
            "path",
            record(&[
                ("state", Value::str("")),
                ("config", Value::str("")),
                ("worktree", Value::str("")),
                ("directory", Value::str("")),
                ("home", Value::str("")),
            ]),
        ),
        ("projects", Value::Object(crate::js::Obj::array(Vec::new()))),
        (
            "providers",
            record(&[
                ("all", Value::Object(crate::js::Obj::array(Vec::new()))),
                ("connected", Value::Object(crate::js::Obj::array(Vec::new()))),
                ("default", record(&[])),
            ]),
        ),
        ("providerAuth", record(&[])),
        ("config", record(&[])),
        ("reload", Value::Undefined),
        ("sessionTodo", record(&[])),
    ])
}

/// `{ ...INITIAL_GLOBAL_STATE, ...rest }`.
fn spread_initial(initial: &Value, rest: &[(&str, Value)]) -> Value {
    let mut props = crate::js::Props::default();
    crate::js::spread_into(&mut props, initial);
    for (key, value) in rest {
        props.set(s(key), value.clone());
    }
    Value::Object(crate::js::Obj::new(crate::js::Kind::Object(crate::js::Proto::Object), props))
}

impl StoreFamily for GlobalSyncStore {
    const STORE: &'static str = "useGlobalSyncStore";
    const EXPORTS: &'static [&'static str] = &[];
    const BINDINGS: &'static [&'static str] = &[];
    const LET_BINDINGS: &'static [&'static str] = &[];

    fn load(core: &mut Core) -> Self {
        let initial = initial_global_state();
        let actions = record(&[
            ("set", core.action("actions.set", "set")),
            ("reset", core.action("actions.reset", "reset")),
            ("retryBootstrap", core.action("actions.retryBootstrap", "retryBootstrap")),
        ]);
        let state = spread_initial(
            &initial,
            &[
                ("bootstrapEpoch", Value::Number(0.0)),
                ("eventStreamReady", Value::Bool(false)),
                ("actions", actions),
            ],
        );
        core.init(state);
        GlobalSyncStore { initial }
    }

    fn bindings(&self) -> Vec<Value> {
        Vec::new()
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let Callable::Action(path) = callable else { return Ok(Value::Undefined) };
        match *path {
            // `set: (patch) => set(patch)`
            "actions.set" => {
                let patch = args.first().cloned().unwrap_or(Value::Undefined);
                let patch = if plant::on("global-sync-set-ignores-patch") { record(&[]) } else { patch };
                let replace = Value::Bool(plant::on("global-sync-set-replaces"));
                unit.core.set(ctx, patch.clone(), &replace)?;
                if plant::on("global-sync-set-twice") {
                    unit.core.set(ctx, patch, &Value::Undefined)?;
                }
            }
            // `reset: () => set({ ...INITIAL_GLOBAL_STATE, eventStreamReady: false })`
            "actions.reset" => {
                let next = spread_initial(&unit.family.initial, &[("eventStreamReady", Value::Bool(false))]);
                unit.core.set(ctx, next, &Value::Undefined)?;
            }
            // `retryBootstrap: () => set((state) => ({ error: undefined, ready: false, bootstrapEpoch: state.bootstrapEpoch + 1 }))`
            "actions.retryBootstrap" => {
                if plant::on("global-sync-retry-in-place") {
                    // The state changed in place and set again: the same object, so no notification.
                    let state = unit.core.state();
                    let epoch = read(&state, "bootstrapEpoch", "state.bootstrapEpoch")?;
                    if let Value::Object(object) = &state {
                        crate::js::set(object, s("bootstrapEpoch"), add(&epoch, &Value::Number(1.0))?);
                    }
                    unit.core.set(ctx, state, &Value::Undefined)?;
                    return Ok(Value::Undefined);
                }
                let initial = unit.core.initial();
                unit.core.update(ctx, |state| {
                    let from = if plant::on("global-sync-epoch-from-initial") { &initial } else { state };
                    let epoch = read(from, "bootstrapEpoch", "state.bootstrapEpoch")?;
                    let step = if plant::on("global-sync-epoch-plus-two") { 2.0 } else { 1.0 };
                    let ready = Value::Bool(plant::on("global-sync-retry-ready"));
                    let mut members = vec![
                        ("error", Value::Undefined),
                        ("ready", ready),
                        ("bootstrapEpoch", add(&epoch, &Value::Number(step))?),
                    ];
                    if plant::on("global-sync-retry-ready-dropped") {
                        members.remove(1);
                    }
                    Ok(record(&members))
                })?;
            }
            _ => {}
        }
        Ok(Value::Undefined)
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<GlobalSyncStore>::load())
}
