//! `packages/ui/src/stores/useProviderRecoveryStore.ts` (family `provider-recovery-store`, package C14): the manual
//! provider recovery offered per session with its local model selection, a zustand store whose six actions sit in its
//! state. Every write copies the session map (`{ ...state.recoveriesBySessionId, ... }`); a no-op returns the state
//! itself, which zustand does not notify. `providerRecoverySelector(sessionId)` hands out a selector no judged case
//! calls: it refuses.

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Proto, Value, get, s, spread_into, strict_equals, to_property_key, truthy};
use crate::plant;

use super::store::{Callable, Core, StoreFamily, Unit, read, record};

pub struct ProviderRecoveryStore;

/// `{ ...base, ...members }` (members set in order over the spread).
pub(crate) fn spread_with(base: &Value, members: &[(&str, Value)]) -> Value {
    let mut props = Props::default();
    spread_into(&mut props, base);
    for (key, value) in members {
        props.set(s(key), value.clone());
    }
    Value::Object(Obj::new(Kind::Object(Proto::Object), props))
}

/// `{ ...map, [key]: value }`.
pub(crate) fn with_entry(map: &Value, key: &Value, value: Value) -> Js {
    let mut props = Props::default();
    spread_into(&mut props, map);
    props.set(to_property_key(key)?, value);
    Ok(Value::Object(Obj::new(Kind::Object(Proto::Object), props)))
}

/// `const copy = { ...map }; delete copy[key]; return copy`.
pub(crate) fn without_entry(map: &Value, key: &Value) -> Js {
    let mut props = Props::default();
    spread_into(&mut props, map);
    props.remove(&to_property_key(key)?);
    Ok(Value::Object(Obj::new(Kind::Object(Proto::Object), props)))
}

/// `state.<map>[key]` (the map's computed member; the engine's TypeError on a nullish map).
pub(crate) fn entry(state: &Value, map: &str, key: &Value) -> Js {
    let entries = read(state, map, &format!("state.{map}"))?;
    if entries.is_nullish() {
        return Err(crate::js::not_an_object(&entries, &format!("state.{map}[sessionId]")));
    }
    crate::js::get_value_key_opt(&entries, key)
}

const MAP: &str = "recoveriesBySessionId";

fn empty() -> Value {
    record(&[])
}

impl ProviderRecoveryStore {
    /// `offerRecovery(recovery)`.
    fn offer(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, recovery: Value) -> Js<()> {
        unit.core.update(ctx, |state| {
            let session_id = get(&recovery, "sessionId", "recovery.sessionId")?;
            let previous = entry(state, MAP, &session_id)?;
            let anchor = get(&recovery, "anchorUserMessageId", "recovery.anchorUserMessageId")?;
            let previous_anchor = if previous.is_nullish() {
                Value::Undefined
            } else {
                get(&previous, "anchorUserMessageId", "previous.anchorUserMessageId")?
            };
            let selection = if strict_equals(&previous_anchor, &anchor) && !plant::on("prs-selection-reset") {
                get(&previous, "selection", "previous.selection")?
            } else {
                let mut members = vec![
                    ("providerId", get(&recovery, "providerId", "recovery.providerId")?),
                    ("modelId", get(&recovery, "modelId", "recovery.modelId")?),
                    ("variant", get(&recovery, "variant", "recovery.variant")?),
                ];
                if plant::on("prs-selection-variant-dropped") {
                    members.pop();
                }
                record(&members)
            };
            let previous_or = |key: &str, fallback: Value| -> Js {
                let value = if previous.is_nullish() {
                    Value::Undefined
                } else {
                    get(&previous, key, "previous")?
                };
                Ok(if value.is_nullish() || plant::on("prs-action-state-reset") {
                    fallback
                } else {
                    value
                })
            };
            let pending = previous_or("pending", Value::Bool(plant::on("prs-offer-pending")))?;
            let action_error = previous_or("actionError", Value::Null)?;
            let next = if plant::on("prs-offer-unspread") {
                recovery.clone()
            } else {
                spread_with(&recovery, &[("selection", selection), ("pending", pending), ("actionError", action_error)])
            };
            let map = read(state, MAP, "state.recoveriesBySessionId")?;
            if plant::on("prs-offer-in-place") {
                // The planted difference: the map written in place and the same state returned (no notification).
                if let Value::Object(object) = &map {
                    crate::js::set(object, to_property_key(&session_id)?, next);
                }
                return Ok(state.clone());
            }
            let key = session_id.clone();
            let key = if plant::on("prs-offer-keyed-by-anchor") { anchor } else { key };
            Ok(record(&[(MAP, with_entry(&map, &key, next)?)]))
        })
    }

    /// `setSelection(sessionId, selection)`.
    fn set_selection(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: Value, selection: Value) -> Js<()> {
        unit.core.update(ctx, |state| {
            let previous = entry(state, MAP, &session_id)?;
            if !truthy(&previous) {
                return Ok(state.clone());
            }
            let current = get(&previous, "selection", "previous.selection")?;
            let mut same = true;
            for key in ["providerId", "modelId", "variant"] {
                if !strict_equals(&get(&current, key, "previous.selection")?, &get(&selection, key, "selection")?) {
                    same = false;
                    break;
                }
            }
            if same {
                return Ok(state.clone());
            }
            let next = spread_with(&previous, &[("selection", selection.clone()), ("actionError", Value::Null)]);
            let map = read(state, MAP, "state.recoveriesBySessionId")?;
            Ok(record(&[(MAP, with_entry(&map, &session_id, next)?)]))
        })
    }

    /// `setActionState(sessionId, pending, actionError)`.
    fn set_action_state(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: Value, pending: Value, action_error: Value) -> Js<()> {
        unit.core.update(ctx, |state| {
            let previous = entry(state, MAP, &session_id)?;
            if !truthy(&previous) {
                return Ok(state.clone());
            }
            if strict_equals(&get(&previous, "pending", "previous.pending")?, &pending)
                && strict_equals(&get(&previous, "actionError", "previous.actionError")?, &action_error)
            {
                return Ok(state.clone());
            }
            let next = spread_with(&previous, &[("pending", pending.clone()), ("actionError", action_error.clone())]);
            let map = read(state, MAP, "state.recoveriesBySessionId")?;
            Ok(record(&[(MAP, with_entry(&map, &session_id, next)?)]))
        })
    }

    /// `reconcileLatestUserMessage(sessionId, latestUserMessageId)`.
    fn reconcile(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: Value, latest: Value) -> Js<()> {
        if !truthy(&latest) {
            return Ok(());
        }
        unit.core.update(ctx, |state| {
            let previous = entry(state, MAP, &session_id)?;
            if !truthy(&previous)
                || truthy(&get(&previous, "pending", "previous.pending")?)
                || strict_equals(&get(&previous, "anchorUserMessageId", "previous.anchorUserMessageId")?, &latest)
            {
                return Ok(state.clone());
            }
            let map = read(state, MAP, "state.recoveriesBySessionId")?;
            Ok(record(&[(MAP, without_entry(&map, &session_id)?)]))
        })
    }

    /// `clearRecovery(sessionId, expected)`.
    fn clear(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, session_id: Value, expected: Value) -> Js<()> {
        unit.core.update(ctx, |state| {
            let previous = entry(state, MAP, &session_id)?;
            if !truthy(&previous) {
                return Ok(state.clone());
            }
            if truthy(&expected) {
                let differs = !strict_equals(
                    &get(&previous, "anchorUserMessageId", "previous.anchorUserMessageId")?,
                    &get(&expected, "anchorUserMessageId", "expected.anchorUserMessageId")?,
                ) || !strict_equals(
                    &get(&previous, "createdAt", "previous.createdAt")?,
                    &get(&expected, "createdAt", "expected.createdAt")?,
                );
                if differs {
                    return Ok(state.clone());
                }
            }
            let map = read(state, MAP, "state.recoveriesBySessionId")?;
            Ok(record(&[(MAP, without_entry(&map, &session_id)?)]))
        })
    }
}

impl StoreFamily for ProviderRecoveryStore {
    const STORE: &'static str = "useProviderRecoveryStore";
    const EXPORTS: &'static [&'static str] = &["providerRecoverySelector"];
    const BINDINGS: &'static [&'static str] = &[];
    const LET_BINDINGS: &'static [&'static str] = &[];

    fn load(core: &mut Core) -> Self {
        let mut members = vec![(MAP, empty())];
        for name in [
            "offerRecovery",
            "setSelection",
            "setActionState",
            "reconcileLatestUserMessage",
            "clearRecovery",
            "reset",
        ] {
            members.push((name, core.action(name, name)));
        }
        core.init(record(&members));
        ProviderRecoveryStore
    }

    fn bindings(&self) -> Vec<Value> {
        Vec::new()
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let arg = |index| super::arg(args, index);
        match callable {
            Callable::Action("offerRecovery") => Self::offer(unit, ctx, arg(0))?,
            Callable::Action("setSelection") => Self::set_selection(unit, ctx, arg(0), arg(1))?,
            Callable::Action("setActionState") => Self::set_action_state(unit, ctx, arg(0), arg(1), arg(2))?,
            Callable::Action("reconcileLatestUserMessage") => Self::reconcile(unit, ctx, arg(0), arg(1))?,
            Callable::Action("clearRecovery") => Self::clear(unit, ctx, arg(0), arg(1))?,
            // `reset() { set({ recoveriesBySessionId: emptyRecoveries() }) }`
            Callable::Action("reset") => {
                if !plant::on("prs-reset-skipped") {
                    let map = if plant::on("prs-reset-reuses-map") {
                        read(&unit.core.state(), MAP, "state.recoveriesBySessionId")?
                    } else {
                        empty()
                    };
                    unit.core.set(ctx, record(&[(MAP, map)]), &Value::Undefined)?;
                }
            }
            Callable::Export("providerRecoverySelector") => {
                return Err(ctx.refuse("providerRecoverySelector hands out a selector no judged case calls".into()));
            }
            _ => {}
        }
        Ok(Value::Undefined)
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<ProviderRecoveryStore>::load())
}
