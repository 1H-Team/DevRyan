//! `packages/ui/src/sync/plan-indicator.ts` (family `plan-indicator`, package C11): the plan indicator's lifecycle
//! order (`proposed` < `implementing` < `completed`) over lexically ordered source message ids.

use crate::js::{Js, Obj, Value, get, get_opt, get_value_key_opt, less_than, s, strict_equals, truthy};
use crate::plant;

pub const EXPORTS: &[&str] = &["getPlanIndicatorTone", "resolveEffectivePlanIndicatorState", "nextPlanIndicatorEntry"];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let arg = |index| super::arg(args, index);
    Some(match export {
        "getPlanIndicatorTone" => Ok(Value::str(if arg(0).is_str("completed") != plant::on("plan-indicator-tone-swapped") {
            "success"
        } else {
            "warning"
        })),
        "resolveEffectivePlanIndicatorState" => resolve_effective_plan_indicator_state(&arg(0), &arg(1)),
        "nextPlanIndicatorEntry" => next_plan_indicator_entry(&arg(0), &arg(1), &arg(2), &arg(3)),
        _ => return None,
    })
}

/// `compareSourceMessageIds(left, right)`.
fn compare_source_message_ids(left: &Value, right: &Value) -> Js<f64> {
    if !truthy(left) || !truthy(right) || strict_equals(left, right) {
        return Ok(0.0);
    }
    if plant::on("plan-indicator-order-reversed") {
        return Ok(if less_than(left, right)? { 1.0 } else { -1.0 });
    }
    Ok(if less_than(left, right)? { -1.0 } else { 1.0 })
}

/// `resolveEffectivePlanIndicatorState(entry, latestPlanModeUserMessageId)`.
fn resolve_effective_plan_indicator_state(entry: &Value, latest: &Value) -> Js {
    if !truthy(entry) {
        return Ok(Value::Null);
    }
    let state = get(entry, "state", "entry.state")?;
    if !state.is_str("proposed") {
        return Ok(state);
    }
    let source = get(entry, "sourceMessageId", "entry.sourceMessageId")?;
    if !truthy(&source) || !truthy(latest) {
        return Ok(state);
    }
    let later = compare_source_message_ids(latest, &source)? > 0.0;
    Ok(if later && !plant::on("plan-indicator-later-turn-kept") {
        Value::Null
    } else {
        state
    })
}

/// `PLAN_INDICATOR_RANK[state]`.
fn rank(state: &Value) -> Js {
    let ranks = Value::Object(Obj::object_from(vec![
        (s("proposed"), Value::Number(0.0)),
        (s("implementing"), Value::Number(1.0)),
        (s("completed"), Value::Number(2.0)),
    ]));
    get_value_key_opt(&ranks, state)
}

/// `createPlanIndicatorEntry(state, sourceMessageId, implementationMessageId)`.
fn create_plan_indicator_entry(state: &Value, source: &Value, implementation: &Value) -> Value {
    let mut members = vec![(s("state"), state.clone()), (s("sourceMessageId"), source.clone())];
    if truthy(implementation) && !plant::on("plan-indicator-implementation-dropped") {
        members.push((s("implementationMessageId"), implementation.clone()));
    }
    Value::Object(Obj::object_from(members))
}

/// `nextPlanIndicatorEntry(current, nextState, sourceMessageId, implementationMessageId)`.
fn next_plan_indicator_entry(current: &Value, next_state: &Value, source: &Value, implementation: &Value) -> Js {
    if !truthy(current) {
        return Ok(create_plan_indicator_entry(next_state, source, implementation));
    }
    let source_order = compare_source_message_ids(source, &get(current, "sourceMessageId", "current.sourceMessageId")?)?;
    if source_order < 0.0 {
        return Ok(current.clone());
    }
    if source_order > 0.0 && !plant::on("plan-indicator-new-source-kept") {
        return Ok(create_plan_indicator_entry(next_state, source, implementation));
    }
    let current_rank = rank(&get(current, "state", "current.state")?)?;
    let next_rank = rank(next_state)?;
    if less_than(&next_rank, &current_rank)? && !plant::on("plan-indicator-rank-ignored") {
        return Ok(current.clone());
    }
    let next_implementation = if implementation.is_nullish() {
        get(current, "implementationMessageId", "current.implementationMessageId")?
    } else {
        implementation.clone()
    };
    if strict_equals(&get_opt(current, "state"), next_state)
        && strict_equals(&get_opt(current, "sourceMessageId"), source)
        && strict_equals(&get_opt(current, "implementationMessageId"), &next_implementation)
        && !plant::on("plan-indicator-unchanged-copied")
    {
        return Ok(current.clone());
    }
    let source = if source.is_nullish() && !plant::on("plan-indicator-source-not-inherited") {
        get(current, "sourceMessageId", "current.sourceMessageId")?
    } else {
        source.clone()
    };
    Ok(create_plan_indicator_entry(next_state, &source, &next_implementation))
}
