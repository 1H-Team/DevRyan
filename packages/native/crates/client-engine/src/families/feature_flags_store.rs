//! `packages/ui/src/stores/useFeatureFlagsStore.ts` (family `feature-flags-store`, package C15): a zustand store of
//! four flags and their four setters, in the module's literal order. Each setter is `set({ <flag>: enabled })`: a fresh
//! partial merged into a fresh state, so every call notifies, even when the flag already holds the value. The session
//! message loader reads `sessionFastLoadEnabled` (research file 34 §1.5); the loader's tests set it, which is why the
//! store is a family rather than a port the tests would call themselves.

use crate::ctx::Ctx;
use crate::js::{Js, Value};
use crate::plant;

use super::store::{Callable, Core, StoreFamily, Unit, record};

pub struct FeatureFlagsStore;

/// `(enabled) => set({ <flag>: enabled })`: the setter's path and the flag it writes.
const SETTERS: &[(&str, &str)] = &[
    ("setPlanModeEnabled", "planModeEnabled"),
    ("setLongTurnActivityWindowingEnabled", "longTurnActivityWindowingEnabled"),
    ("setMessageListVirtualizationEnabled", "messageListVirtualizationEnabled"),
    ("setSessionFastLoadEnabled", "sessionFastLoadEnabled"),
];

impl FeatureFlagsStore {
    /// The flag a setter writes (the planted differences write another one).
    fn flag_of(setter: &str) -> &'static str {
        let flag = SETTERS.iter().find(|(path, _)| *path == setter).map_or("", |(_, flag)| *flag);
        match flag {
            "planModeEnabled" if plant::on("ffs-plan-mode-writes-fast-load") => "sessionFastLoadEnabled",
            "messageListVirtualizationEnabled" if plant::on("ffs-virtualization-writes-windowing") => "longTurnActivityWindowingEnabled",
            "longTurnActivityWindowingEnabled" if plant::on("ffs-windowing-writes-fast-load") => "sessionFastLoadEnabled",
            "sessionFastLoadEnabled" if plant::on("ffs-fast-load-writes-plan-mode") => "planModeEnabled",
            _ => flag,
        }
    }
}

impl StoreFamily for FeatureFlagsStore {
    const STORE: &'static str = "useFeatureFlagsStore";
    const EXPORTS: &'static [&'static str] = &[];
    const BINDINGS: &'static [&'static str] = &[];
    const LET_BINDINGS: &'static [&'static str] = &[];

    fn load(core: &mut Core) -> Self {
        // The module's object literal, in its order: flags and setters interleaved.
        // A case's state is seeded from the recording, so the defaults are read only when the module loads.
        let members = vec![
            ("planModeEnabled", Value::Bool(false)),
            ("setPlanModeEnabled", core.action("setPlanModeEnabled", "setPlanModeEnabled")),
            ("messageListVirtualizationEnabled", Value::Bool(true)),
            ("longTurnActivityWindowingEnabled", Value::Bool(false)),
            (
                "setLongTurnActivityWindowingEnabled",
                core.action("setLongTurnActivityWindowingEnabled", "setLongTurnActivityWindowingEnabled"),
            ),
            (
                "setMessageListVirtualizationEnabled",
                core.action("setMessageListVirtualizationEnabled", "setMessageListVirtualizationEnabled"),
            ),
            ("sessionFastLoadEnabled", Value::Bool(true)),
            (
                "setSessionFastLoadEnabled",
                core.action("setSessionFastLoadEnabled", "setSessionFastLoadEnabled"),
            ),
        ];
        core.init(record(&members));
        FeatureFlagsStore
    }

    fn bindings(&self) -> Vec<Value> {
        Vec::new()
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        if let Callable::Action(path) = callable
            && SETTERS.iter().any(|(setter, _)| setter == path)
        {
            if plant::on("ffs-setter-ignored") {
                return Ok(Value::Undefined);
            }
            let enabled = super::arg(args, 0);
            let enabled = if plant::on("ffs-setter-negated") {
                Value::Bool(!crate::js::truthy(&enabled))
            } else if plant::on("ffs-setter-stringified") {
                Value::String(crate::js::to_string(&enabled)?)
            } else {
                enabled
            };
            let mut members = vec![(Self::flag_of(path), enabled.clone())];
            if plant::on("ffs-setter-extra-member") {
                members.push(("planModeEnabled", enabled));
            }
            // `set(partial)`: zustand merges the partial into a fresh state and notifies.
            unit.core.set(ctx, record(&members), &Value::Undefined)?;
        }
        Ok(Value::Undefined)
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<FeatureFlagsStore>::load())
}
