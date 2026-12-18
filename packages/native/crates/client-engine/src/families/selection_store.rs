//! `packages/ui/src/sync/selection-store.ts` (family `selection-store`, package C4): per-session and per-draft model,
//! agent, variant and plan-mode selections, a zustand store whose writes replace the Map they change (a new Map per
//! write, never one changed in place), and four module Maps beside it that the module changes in place (in-memory
//! variants, restored choices, inferred plan modes, selection intents).
//!
//! An action that calls another through the state (`get().setSessionPlanMode(...)`) calls what the state holds then:
//! the module's own action as ported, or a function the test put there (a port call or a refusal).

use crate::ctx::Ctx;
use crate::js::string::{to_lower_case, trim};
use crate::js::{Js, Str, Value, error, get_opt, not_an_object, spread, strict_equals, to_string, truthy, type_of};
use crate::plant;

use super::store::{
    Callable, Core, StoreFamily, Unit, copy_map, copy_set, map_delete, map_entries, map_get, map_get_opt, map_has, map_set, map_size, new_map, new_set, read,
    record, set_add, set_delete, set_has,
};

/// The module's Maps beside the store.
pub struct SelectionStore {
    agent_model_variant_selections: Value,
    restored_session_user_choices: Value,
    restored_session_plan_modes: Value,
    session_model_selection_intents: Value,
}

/// The actions, in the order the state literal makes them.
const ACTIONS: &[&str] = &[
    "hasRestoredSessionUserChoice",
    "markSessionUserChoiceRestored",
    "markSessionModelSelectionIntent",
    "getSessionModelSelectionIntent",
    "consumeSessionModelSelectionIntent",
    "saveSessionModelSelection",
    "getSessionModelSelection",
    "saveSessionAgentSelection",
    "getSessionAgentSelection",
    "markBuilderHandoffCleared",
    "hasBuilderHandoffClearance",
    "setSessionPlanMode",
    "restoreSessionPlanMode",
    "getSessionPlanMode",
    "hasExplicitSessionPlanMode",
    "setDefaultPlanModeSelection",
    "setDraftPlanMode",
    "getDraftPlanMode",
    "clearDraftPlanMode",
    "setPlanModeSelection",
    "getPlanModeSelection",
    "saveAgentModelForSession",
    "getAgentModelForSession",
    "saveAgentModelVariantForSession",
    "getAgentModelVariantForSession",
    "saveDraftModelSelection",
    "getDraftModelSelection",
    "saveDraftAgentSelection",
    "getDraftAgentSelection",
    "saveDraftAgentModelForSelection",
    "getDraftAgentModelForSelection",
    "saveDraftAgentModelVariantForSelection",
    "getDraftAgentModelVariantForSelection",
    "clearDraftSelection",
    "clearSessionSelection",
    "promoteDraftSelectionToSession",
    "clearAgentModelSelections",
];

fn arg(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Undefined)
}

/// `value.<method>()` on what must be a string (`trim`, `toLowerCase`): the engine's TypeError otherwise.
fn string_of(value: &Value, method: &str, expression: &str) -> Js<Str> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Undefined | Value::Null => Err(not_an_object(value, expression)),
        other => Err(error(
            "TypeError",
            &format!("client-engine: {expression}.{method} is not a function (a {})", type_of(other)),
        )),
    }
}

/// `value.trim()`.
fn trimmed(value: &Value, expression: &str) -> Js<Value> {
    let text = string_of(value, "trim", expression)?;
    Ok(Value::String(trim(&text).to_vec().into()))
}

/// `` `${providerId}/${modelId}` ``.
fn model_key(provider: &Value, model: &Value) -> Js<Value> {
    let mut out: Vec<u16> = to_string(provider)?.to_vec();
    if !plant::on("selection-variant-key-unslashed") {
        out.push(u16::from(b'/'));
    }
    out.extend_from_slice(&to_string(model)?);
    Ok(Value::String(out.into()))
}

/// `value ?? fallback`.
fn or(value: Value, fallback: Value) -> Value {
    if value.is_nullish() { fallback } else { value }
}

/// `value?.key`.
fn opt(value: &Value, key: &str) -> Value {
    get_opt(value, key)
}

/// `{ providerId, modelId }`.
fn selection(provider: &Value, model: &Value) -> Value {
    record(&[("providerId", provider.clone()), ("modelId", model.clone())])
}

impl StoreFamily for SelectionStore {
    const STORE: &'static str = "useSelectionStore";
    const EXPORTS: &'static [&'static str] = &[];
    const BINDINGS: &'static [&'static str] = &[
        "agentModelVariantSelections",
        "restoredSessionUserChoices",
        "restoredSessionPlanModes",
        "sessionModelSelectionIntents",
    ];
    const LET_BINDINGS: &'static [&'static str] = &[];

    fn load(core: &mut Core) -> Self {
        let mut members: Vec<(&str, Value)> = vec![
            ("sessionModelSelections", new_map()),
            ("sessionAgentSelections", new_map()),
            ("builderHandoffClearedSessionIds", new_set()),
            ("sessionPlanModeSelections", new_map()),
            ("defaultPlanModeSelection", Value::Bool(false)),
            ("draftPlanModeSelections", new_map()),
            ("sessionAgentModelSelections", new_map()),
            ("draftModelSelections", new_map()),
            ("draftAgentSelections", new_map()),
            ("draftAgentModelSelections", new_map()),
            ("draftAgentModelVariantSelections", new_map()),
            ("lastUsedProvider", Value::Null),
        ];
        for name in ACTIONS {
            members.push((name, core.action(name, name)));
        }
        core.init(record(&members));
        SelectionStore {
            agent_model_variant_selections: new_map(),
            restored_session_user_choices: new_map(),
            restored_session_plan_modes: new_map(),
            session_model_selection_intents: new_map(),
        }
    }

    fn bindings(&self) -> Vec<Value> {
        vec![
            self.agent_model_variant_selections.clone(),
            self.restored_session_user_choices.clone(),
            self.restored_session_plan_modes.clone(),
            self.session_model_selection_intents.clone(),
        ]
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let Callable::Action(path) = callable else { return Ok(Value::Undefined) };
        action(unit, ctx, path, args)
    }
}

/// `get().<key>`.
fn state_member(unit: &Unit<SelectionStore>, key: &str) -> Js {
    read(&unit.core.state(), key, &format!("get().{key}"))
}

fn action(unit: &mut Unit<SelectionStore>, ctx: &mut Ctx<'_>, path: &str, args: &[Value]) -> Js {
    let (a, b, c, d, e) = (arg(args, 0), arg(args, 1), arg(args, 2), arg(args, 3), arg(args, 4));
    let undefined = Ok(Value::Undefined);
    let variants = unit.family.agent_model_variant_selections.clone();
    let choices = unit.family.restored_session_user_choices.clone();
    let restored = unit.family.restored_session_plan_modes.clone();
    let intents = unit.family.session_model_selection_intents.clone();
    match path {
        "hasRestoredSessionUserChoice" => {
            let known = map_get(&choices, &a, "restoredSessionUserChoices")?;
            Ok(Value::Bool(strict_equals(&known, &b)))
        }
        "markSessionUserChoiceRestored" => {
            if !plant::on("selection-restored-choice-not-written") {
                map_set(&choices, a, b, "restoredSessionUserChoices")?;
            }
            undefined
        }
        "markSessionModelSelectionIntent" => {
            // `{ ...choice }`: a copy, so a later intent is told apart by identity.
            let copy = if plant::on("selection-intent-not-copied") {
                b
            } else {
                Value::Object(spread(&b))
            };
            map_set(&intents, a, copy, "sessionModelSelectionIntents")?;
            undefined
        }
        "getSessionModelSelectionIntent" => map_get(&intents, &a, "sessionModelSelectionIntents"),
        "consumeSessionModelSelectionIntent" => {
            let (expected, sent) = (b, c);
            if !truthy(&expected) || !strict_equals(&map_get(&intents, &a, "sessionModelSelectionIntents")?, &expected) {
                return undefined;
            }
            let field = |value: &Value, key: &str, expression: &str| read(value, key, expression);
            if !strict_equals(
                &field(&expected, "providerID", "expected.providerID")?,
                &field(&sent, "providerID", "sent.providerID")?,
            ) || !strict_equals(&field(&expected, "modelID", "expected.modelID")?, &field(&sent, "modelID", "sent.modelID")?)
                || !strict_equals(&field(&expected, "agent", "expected.agent")?, &field(&sent, "agent", "sent.agent")?)
                || !strict_equals(
                    &or(field(&expected, "variant", "expected.variant")?, Value::Null),
                    &or(field(&sent, "variant", "sent.variant")?, Value::Null),
                )
            {
                return undefined;
            }
            map_delete(&intents, &a, "sessionModelSelectionIntents")?;
            undefined
        }
        "saveSessionModelSelection" => {
            unit.core.update(ctx, |state| {
                let map = copy_map(&read(state, "sessionModelSelections", "s.sessionModelSelections")?, "s.sessionModelSelections")?;
                map_set(&map, a, selection(&b, &c), "map")?;
                let provider = if plant::on("selection-last-provider-kept") {
                    read(state, "lastUsedProvider", "s.lastUsedProvider")?
                } else {
                    record(&[("providerID", b.clone()), ("modelID", c.clone())])
                };
                Ok(record(&[("sessionModelSelections", map), ("lastUsedProvider", provider)]))
            })?;
            undefined
        }
        "getSessionModelSelection" => Ok(or(
            map_get(&state_member(unit, "sessionModelSelections")?, &a, "get().sessionModelSelections")?,
            Value::Null,
        )),
        "saveSessionAgentSelection" => {
            unit.core.update(ctx, |state| {
                let normalized = Value::String(to_lower_case(trim(&string_of(&b, "trim", "agentName")?)).into());
                let cleared = read(state, "builderHandoffClearedSessionIds", "s.builderHandoffClearedSessionIds")?;
                let clears = !normalized.is_str("builder") && set_has(&cleared, &a, "s.builderHandoffClearedSessionIds")?;
                let agents = read(state, "sessionAgentSelections", "s.sessionAgentSelections")?;
                if strict_equals(&map_get(&agents, &a, "s.sessionAgentSelections")?, &b) && !clears {
                    return Ok(state.clone());
                }
                let map = copy_map(&agents, "s.sessionAgentSelections")?;
                map_set(&map, a.clone(), b.clone(), "map")?;
                if !clears || plant::on("selection-builder-clearance-kept") {
                    return Ok(record(&[("sessionAgentSelections", map)]));
                }
                let next = copy_set(&cleared, "s.builderHandoffClearedSessionIds")?;
                set_delete(&next, &a, "builderHandoffClearedSessionIds")?;
                Ok(record(&[("sessionAgentSelections", map), ("builderHandoffClearedSessionIds", next)]))
            })?;
            undefined
        }
        "getSessionAgentSelection" => Ok(or(
            map_get(&state_member(unit, "sessionAgentSelections")?, &a, "get().sessionAgentSelections")?,
            Value::Null,
        )),
        "markBuilderHandoffCleared" => {
            unit.core.update(ctx, |state| {
                let normalized = trimmed(&a, "sessionId")?;
                let cleared = read(state, "builderHandoffClearedSessionIds", "s.builderHandoffClearedSessionIds")?;
                if !truthy(&normalized) || set_has(&cleared, &normalized, "s.builderHandoffClearedSessionIds")? {
                    return Ok(state.clone());
                }
                let next = copy_set(&cleared, "s.builderHandoffClearedSessionIds")?;
                set_add(&next, normalized, "builderHandoffClearedSessionIds")?;
                Ok(record(&[("builderHandoffClearedSessionIds", next)]))
            })?;
            undefined
        }
        "hasBuilderHandoffClearance" => {
            let key = if plant::on("selection-clearance-untrimmed") {
                a
            } else {
                trimmed(&a, "sessionId")?
            };
            Ok(Value::Bool(set_has(
                &state_member(unit, "builderHandoffClearedSessionIds")?,
                &key,
                "get().builderHandoffClearedSessionIds",
            )?))
        }
        "setSessionPlanMode" => {
            if !plant::on("selection-explicit-plan-keeps-restored") {
                map_delete(&restored, &a, "restoredSessionPlanModes")?;
            }
            unit.core.update(ctx, |state| {
                let modes = read(state, "sessionPlanModeSelections", "s.sessionPlanModeSelections")?;
                if strict_equals(&map_get(&modes, &a, "s.sessionPlanModeSelections")?, &b) {
                    return Ok(state.clone());
                }
                let map = copy_map(&modes, "s.sessionPlanModeSelections")?;
                map_set(&map, a, b, "map")?;
                Ok(record(&[("sessionPlanModeSelections", map)]))
            })?;
            undefined
        }
        "restoreSessionPlanMode" => {
            unit.core.update(ctx, |state| {
                let modes = read(state, "sessionPlanModeSelections", "s.sessionPlanModeSelections")?;
                // An explicit toggle, including off, wins over historical restoration.
                let current = map_get(&modes, &a, "s.sessionPlanModeSelections")?;
                if !matches!(current, Value::Undefined)
                    && !strict_equals(&map_get(&restored, &a, "restoredSessionPlanModes")?, &current)
                    && !plant::on("selection-restore-overrides-explicit")
                {
                    return Ok(state.clone());
                }
                map_set(&restored, a.clone(), b.clone(), "restoredSessionPlanModes")?;
                if strict_equals(&current, &b) {
                    return Ok(state.clone());
                }
                let map = copy_map(&modes, "s.sessionPlanModeSelections")?;
                map_set(&map, a, b, "sessionPlanModeSelections")?;
                Ok(record(&[("sessionPlanModeSelections", map)]))
            })?;
            undefined
        }
        "getSessionPlanMode" => Ok(or(
            map_get(&state_member(unit, "sessionPlanModeSelections")?, &a, "get().sessionPlanModeSelections")?,
            Value::Bool(false),
        )),
        "hasExplicitSessionPlanMode" => {
            let value = map_get(&state_member(unit, "sessionPlanModeSelections")?, &a, "get().sessionPlanModeSelections")?;
            Ok(Value::Bool(
                !matches!(value, Value::Undefined) && !strict_equals(&map_get(&restored, &a, "restoredSessionPlanModes")?, &value),
            ))
        }
        "setDefaultPlanModeSelection" => {
            unit.core.update(ctx, |state| {
                if strict_equals(&read(state, "defaultPlanModeSelection", "s.defaultPlanModeSelection")?, &a) && !plant::on("selection-default-always-copied") {
                    Ok(state.clone())
                } else {
                    Ok(record(&[("defaultPlanModeSelection", a)]))
                }
            })?;
            undefined
        }
        "setDraftPlanMode" => {
            if plant::on("selection-draft-plan-in-place") {
                let modes = read(&unit.core.state(), "draftPlanModeSelections", "s.draftPlanModeSelections")?;
                map_set(&modes, a, b, "map")?;
                return undefined;
            }
            unit.core.update(ctx, |state| {
                let modes = read(state, "draftPlanModeSelections", "s.draftPlanModeSelections")?;
                if strict_equals(&map_get(&modes, &a, "s.draftPlanModeSelections")?, &b) {
                    return Ok(state.clone());
                }
                let map = copy_map(&modes, "s.draftPlanModeSelections")?;
                map_set(&map, a, b, "map")?;
                Ok(record(&[("draftPlanModeSelections", map)]))
            })?;
            undefined
        }
        "getDraftPlanMode" => {
            let value = map_get(&state_member(unit, "draftPlanModeSelections")?, &a, "get().draftPlanModeSelections")?;
            if value.is_nullish() {
                state_member(unit, "defaultPlanModeSelection")
            } else {
                Ok(value)
            }
        }
        "clearDraftPlanMode" => {
            unit.core.update(ctx, |state| {
                let modes = read(state, "draftPlanModeSelections", "s.draftPlanModeSelections")?;
                if !map_has(&modes, &a, "s.draftPlanModeSelections")? {
                    return Ok(state.clone());
                }
                let map = copy_map(&modes, "s.draftPlanModeSelections")?;
                map_delete(&map, &a, "map")?;
                Ok(record(&[("draftPlanModeSelections", map)]))
            })?;
            undefined
        }
        "setPlanModeSelection" => {
            if truthy(&a) && !plant::on("selection-plan-mode-session-ignored") {
                unit.call_state(ctx, "setSessionPlanMode", &[a, b], "get().setSessionPlanMode")?;
                return undefined;
            }
            if truthy(&c) {
                unit.call_state(ctx, "setDraftPlanMode", &[c, b], "get().setDraftPlanMode")?;
                return undefined;
            }
            unit.call_state(ctx, "setDefaultPlanModeSelection", &[b], "get().setDefaultPlanModeSelection")?;
            undefined
        }
        "getPlanModeSelection" => {
            if truthy(&a) {
                return unit.call_state(ctx, "getSessionPlanMode", &[a], "get().getSessionPlanMode");
            }
            if truthy(&b) && !plant::on("selection-plan-mode-draft-ignored") {
                return unit.call_state(ctx, "getDraftPlanMode", &[b], "get().getDraftPlanMode");
            }
            state_member(unit, "defaultPlanModeSelection")
        }
        "saveAgentModelForSession" => save_agent_model(&mut unit.core, ctx, "sessionAgentModelSelections", [a, b, c, d]),
        "getAgentModelForSession" => {
            let inner = map_get(&state_member(unit, "sessionAgentModelSelections")?, &a, "get().sessionAgentModelSelections")?;
            Ok(or(map_get_opt(&inner, &b, "get().sessionAgentModelSelections.get(sessionId)")?, Value::Null))
        }
        "saveAgentModelVariantForSession" => {
            let key = model_key(&c, &d)?;
            let variants = &variants;
            let mut agent_map = map_get(variants, &a, "agentModelVariantSelections")?;
            if !truthy(&agent_map) && !matches!(e, Value::Undefined) {
                agent_map = new_map();
                map_set(variants, a.clone(), agent_map.clone(), "agentModelVariantSelections")?;
            }
            if !truthy(&agent_map) {
                return undefined;
            }
            let mut model_map = map_get(&agent_map, &b, "agentMap")?;
            if !truthy(&model_map) && !matches!(e, Value::Undefined) {
                model_map = new_map();
                map_set(&agent_map, b.clone(), model_map.clone(), "agentMap")?;
            }
            if !truthy(&model_map) {
                return undefined;
            }
            if matches!(e, Value::Undefined) {
                map_delete(&model_map, &key, "modelMap")?;
                if map_size(&model_map, "modelMap")? == 0 {
                    map_delete(&agent_map, &b, "agentMap")?;
                }
                if map_size(&agent_map, "agentMap")? == 0 {
                    map_delete(variants, &a, "agentModelVariantSelections")?;
                }
                return undefined;
            }
            map_set(&model_map, key, e, "modelMap")?;
            undefined
        }
        "getAgentModelVariantForSession" => {
            let key = model_key(&c, &d)?;
            let agent_map = map_get(&variants, &a, "agentModelVariantSelections")?;
            let model_map = map_get_opt(&agent_map, &b, "agentModelVariantSelections.get(sessionId)")?;
            map_get_opt(&model_map, &key, "agentModelVariantSelections.get(sessionId)?.get(agentName)")
        }
        "saveDraftModelSelection" => {
            unit.core.update(ctx, |state| {
                let selections = read(state, "draftModelSelections", "s.draftModelSelections")?;
                let existing = map_get(&selections, &a, "s.draftModelSelections")?;
                if strict_equals(&opt(&existing, "providerId"), &b) && strict_equals(&opt(&existing, "modelId"), &c) {
                    return Ok(state.clone());
                }
                let map = copy_map(&selections, "s.draftModelSelections")?;
                map_set(&map, a, selection(&b, &c), "map")?;
                Ok(record(&[("draftModelSelections", map)]))
            })?;
            undefined
        }
        "getDraftModelSelection" => Ok(or(
            map_get(&state_member(unit, "draftModelSelections")?, &a, "get().draftModelSelections")?,
            Value::Null,
        )),
        "saveDraftAgentSelection" => {
            unit.core.update(ctx, |state| {
                let agents = read(state, "draftAgentSelections", "s.draftAgentSelections")?;
                if strict_equals(&map_get(&agents, &a, "s.draftAgentSelections")?, &b) {
                    return Ok(state.clone());
                }
                let map = copy_map(&agents, "s.draftAgentSelections")?;
                map_set(&map, a, b, "map")?;
                Ok(record(&[("draftAgentSelections", map)]))
            })?;
            undefined
        }
        "getDraftAgentSelection" => Ok(or(
            map_get(&state_member(unit, "draftAgentSelections")?, &a, "get().draftAgentSelections")?,
            Value::Null,
        )),
        "saveDraftAgentModelForSelection" => save_agent_model(&mut unit.core, ctx, "draftAgentModelSelections", [a, b, c, d]),
        "getDraftAgentModelForSelection" => {
            let inner = map_get(&state_member(unit, "draftAgentModelSelections")?, &a, "get().draftAgentModelSelections")?;
            Ok(or(map_get_opt(&inner, &b, "get().draftAgentModelSelections.get(draftId)")?, Value::Null))
        }
        "saveDraftAgentModelVariantForSelection" => {
            unit.core.update(ctx, |state| {
                let key = model_key(&c, &d)?;
                let variants = read(state, "draftAgentModelVariantSelections", "s.draftAgentModelVariantSelections")?;
                let existing_draft_map = map_get(&variants, &a, "s.draftAgentModelVariantSelections")?;
                let existing_agent_map = map_get_opt(&existing_draft_map, &b, "existingDraftMap")?;
                let existing = map_get_opt(&existing_agent_map, &key, "existingAgentMap")?;
                if strict_equals(&existing, &e) {
                    return Ok(state.clone());
                }
                let outer = copy_map(&variants, "s.draftAgentModelVariantSelections")?;
                let draft_map = copy_map(&or(map_get(&outer, &a, "outer")?, new_map()), "outer.get(draftId)")?;
                let agent_map = copy_map(&or(map_get(&draft_map, &b, "draftMap")?, new_map()), "draftMap.get(agentName)")?;
                if matches!(e, Value::Undefined) {
                    map_delete(&agent_map, &key, "agentMap")?;
                } else {
                    map_set(&agent_map, key, e, "agentMap")?;
                }
                if map_size(&agent_map, "agentMap")? > 0 {
                    map_set(&draft_map, b, agent_map, "draftMap")?;
                } else {
                    map_delete(&draft_map, &b, "draftMap")?;
                }
                if map_size(&draft_map, "draftMap")? > 0 || plant::on("selection-empty-draft-variants-kept") {
                    map_set(&outer, a, draft_map, "outer")?;
                } else {
                    map_delete(&outer, &a, "outer")?;
                }
                Ok(record(&[("draftAgentModelVariantSelections", outer)]))
            })?;
            undefined
        }
        "getDraftAgentModelVariantForSelection" => {
            let key = model_key(&c, &d)?;
            let draft_map = map_get(
                &state_member(unit, "draftAgentModelVariantSelections")?,
                &a,
                "get().draftAgentModelVariantSelections",
            )?;
            let agent_map = map_get_opt(&draft_map, &b, "get().draftAgentModelVariantSelections.get(draftId)")?;
            map_get_opt(&agent_map, &key, "get().draftAgentModelVariantSelections.get(draftId)?.get(agentName)")
        }
        "clearDraftSelection" => {
            const DRAFT: [&str; 5] = [
                "draftModelSelections",
                "draftAgentSelections",
                "draftAgentModelSelections",
                "draftAgentModelVariantSelections",
                "draftPlanModeSelections",
            ];
            unit.core.update(ctx, |state| {
                let mut has_draft = false;
                for key in DRAFT {
                    if map_has(&read(state, key, key)?, &a, key)? {
                        has_draft = true;
                        break;
                    }
                }
                if !has_draft {
                    return Ok(state.clone());
                }
                let mut copies = Vec::new();
                for key in DRAFT {
                    copies.push((key, copy_map(&read(state, key, key)?, key)?));
                }
                for (at, (key, map)) in copies.iter().enumerate() {
                    if at == 4 && plant::on("selection-clear-draft-keeps-plan") {
                        continue;
                    }
                    map_delete(map, &a, key)?;
                }
                Ok(record(&copies))
            })?;
            undefined
        }
        "clearSessionSelection" => {
            let normalized = trimmed(&a, "sessionId")?;
            if !truthy(&normalized) {
                return undefined;
            }
            map_delete(&variants, &normalized, "agentModelVariantSelections")?;
            map_delete(&choices, &normalized, "restoredSessionUserChoices")?;
            map_delete(&restored, &normalized, "restoredSessionPlanModes")?;
            if !plant::on("selection-clear-session-keeps-intent") {
                map_delete(&intents, &normalized, "sessionModelSelectionIntents")?;
            }
            unit.core.update(ctx, |state| {
                let model = read(state, "sessionModelSelections", "s.sessionModelSelections")?;
                let agent = read(state, "sessionAgentSelections", "s.sessionAgentSelections")?;
                let cleared = read(state, "builderHandoffClearedSessionIds", "s.builderHandoffClearedSessionIds")?;
                let plan = read(state, "sessionPlanModeSelections", "s.sessionPlanModeSelections")?;
                let agent_models = read(state, "sessionAgentModelSelections", "s.sessionAgentModelSelections")?;
                let has_model = map_has(&model, &normalized, "s.sessionModelSelections")?;
                let has_agent = map_has(&agent, &normalized, "s.sessionAgentSelections")?;
                let has_clearance = set_has(&cleared, &normalized, "s.builderHandoffClearedSessionIds")?;
                let has_plan = map_has(&plan, &normalized, "s.sessionPlanModeSelections")?;
                let has_agent_models = map_has(&agent_models, &normalized, "s.sessionAgentModelSelections")?;
                if !has_model && !has_agent && !has_clearance && !has_plan && !has_agent_models {
                    return Ok(state.clone());
                }
                let model = if has_model { copy_map(&model, "s.sessionModelSelections")? } else { model };
                let agent = if has_agent { copy_map(&agent, "s.sessionAgentSelections")? } else { agent };
                let plan = if has_plan { copy_map(&plan, "s.sessionPlanModeSelections")? } else { plan };
                let cleared = if has_clearance {
                    copy_set(&cleared, "s.builderHandoffClearedSessionIds")?
                } else {
                    cleared
                };
                let agent_models = if has_agent_models {
                    copy_map(&agent_models, "s.sessionAgentModelSelections")?
                } else {
                    agent_models
                };
                map_delete(&model, &normalized, "sessionModelSelections")?;
                map_delete(&agent, &normalized, "sessionAgentSelections")?;
                set_delete(&cleared, &normalized, "builderHandoffClearedSessionIds")?;
                map_delete(&plan, &normalized, "sessionPlanModeSelections")?;
                map_delete(&agent_models, &normalized, "sessionAgentModelSelections")?;
                Ok(record(&[
                    ("sessionModelSelections", model),
                    ("sessionAgentSelections", agent),
                    ("builderHandoffClearedSessionIds", cleared),
                    ("sessionPlanModeSelections", plan),
                    ("sessionAgentModelSelections", agent_models),
                ]))
            })?;
            undefined
        }
        "promoteDraftSelectionToSession" => {
            let (draft, session) = (a, b);
            unit.core.update(ctx, |state| {
                let field = |key: &str| read(state, key, &format!("s.{key}"));
                let draft_agent = map_get(&field("draftAgentSelections")?, &draft, "s.draftAgentSelections")?;
                let draft_model = map_get(&field("draftModelSelections")?, &draft, "s.draftModelSelections")?;
                let draft_agent_models = map_get(&field("draftAgentModelSelections")?, &draft, "s.draftAgentModelSelections")?;
                let draft_agent_variants = map_get(&field("draftAgentModelVariantSelections")?, &draft, "s.draftAgentModelVariantSelections")?;
                let draft_plan_mode = map_get(&field("draftPlanModeSelections")?, &draft, "s.draftPlanModeSelections")?;
                if !truthy(&draft_agent)
                    && !truthy(&draft_model)
                    && !truthy(&draft_agent_models)
                    && !truthy(&draft_agent_variants)
                    && matches!(draft_plan_mode, Value::Undefined)
                {
                    return Ok(state.clone());
                }
                const COPIED: [&str; 9] = [
                    "sessionAgentSelections",
                    "sessionModelSelections",
                    "sessionAgentModelSelections",
                    "sessionPlanModeSelections",
                    "draftModelSelections",
                    "draftAgentSelections",
                    "draftAgentModelSelections",
                    "draftAgentModelVariantSelections",
                    "draftPlanModeSelections",
                ];
                let mut copies: Vec<(&str, Value)> = Vec::new();
                for key in COPIED {
                    copies.push((key, copy_map(&field(key)?, &format!("s.{key}"))?));
                }
                let copy = |key: &str| {
                    copies
                        .iter()
                        .find(|(name, _)| *name == key)
                        .map(|(_, map)| map.clone())
                        .unwrap_or(Value::Undefined)
                };
                if truthy(&draft_agent) {
                    map_set(&copy("sessionAgentSelections"), session.clone(), draft_agent.clone(), "sessionAgentSelections")?;
                }
                if truthy(&draft_model) {
                    map_set(&copy("sessionModelSelections"), session.clone(), draft_model.clone(), "sessionModelSelections")?;
                }
                if truthy(&draft_agent_models) {
                    let copied = copy_map(&draft_agent_models, "draftAgentModels")?;
                    map_set(&copy("sessionAgentModelSelections"), session.clone(), copied, "sessionAgentModelSelections")?;
                }
                // Preserve explicit off too, so hydration cannot undo a draft choice.
                if !matches!(draft_plan_mode, Value::Undefined) && !plant::on("selection-promote-plan-dropped") {
                    map_delete(&restored, &session, "restoredSessionPlanModes")?;
                    map_set(
                        &copy("sessionPlanModeSelections"),
                        session.clone(),
                        draft_plan_mode.clone(),
                        "sessionPlanModeSelections",
                    )?;
                }
                if truthy(&draft_agent_variants) {
                    let mut session_variant_map = map_get(&variants, &session, "agentModelVariantSelections")?;
                    if !truthy(&session_variant_map) {
                        session_variant_map = new_map();
                        map_set(&variants, session.clone(), session_variant_map.clone(), "agentModelVariantSelections")?;
                    }
                    for (agent_name, model_map) in map_entries(&draft_agent_variants, "draftAgentVariants")? {
                        map_set(&session_variant_map, agent_name, copy_map(&model_map, "modelMap")?, "sessionVariantMap")?;
                    }
                }
                for key in &COPIED[4..] {
                    map_delete(&copy(key), &draft, key)?;
                }
                let last_used = if truthy(&draft_model) {
                    record(&[
                        ("providerID", read(&draft_model, "providerId", "draftModel.providerId")?),
                        ("modelID", read(&draft_model, "modelId", "draftModel.modelId")?),
                    ])
                } else {
                    field("lastUsedProvider")?
                };
                copies.push(("lastUsedProvider", last_used));
                Ok(record(&copies))
            })?;
            undefined
        }
        "clearAgentModelSelections" => {
            let normalized = trimmed(&a, "agentName")?;
            if !truthy(&normalized) {
                return undefined;
            }
            let variants = &variants;
            for (session, agent_map) in map_entries(variants, "agentModelVariantSelections")? {
                map_delete(&agent_map, &normalized, "agentMap")?;
                if map_size(&agent_map, "agentMap")? == 0 {
                    map_delete(variants, &session, "agentModelVariantSelections")?;
                }
            }
            unit.core.update(ctx, |state| {
                let mut changed = false;
                let outer = new_map();
                let selections = read(state, "sessionAgentModelSelections", "s.sessionAgentModelSelections")?;
                for (session, agent_map) in map_entries(&selections, "s.sessionAgentModelSelections")? {
                    if !map_has(&agent_map, &normalized, "agentMap")? {
                        map_set(&outer, session, agent_map, "outer")?;
                        continue;
                    }
                    changed = true;
                    let next = copy_map(&agent_map, "agentMap")?;
                    map_delete(&next, &normalized, "nextAgentMap")?;
                    if map_size(&next, "nextAgentMap")? > 0 {
                        map_set(&outer, session, next, "outer")?;
                    }
                }
                if !changed {
                    return Ok(state.clone());
                }
                Ok(record(&[("sessionAgentModelSelections", outer)]))
            })?;
            undefined
        }
        _ => undefined,
    }
}

/// `saveAgentModelForSession` and `saveDraftAgentModelForSelection`: one inner Map per session (or draft) and agent.
fn save_agent_model(core: &mut Core, ctx: &mut Ctx<'_>, key: &'static str, [owner, agent, provider, model]: [Value; 4]) -> Js {
    let expression = format!("s.{key}");
    core.update(ctx, |state| {
        let selections = read(state, key, &expression)?;
        let inner = map_get(&selections, &owner, &expression)?;
        let existing = map_get_opt(&inner, &agent, &expression)?;
        if strict_equals(&opt(&existing, "providerId"), &provider)
            && strict_equals(&opt(&existing, "modelId"), &model)
            && !plant::on("selection-agent-model-always-copied")
        {
            return Ok(state.clone());
        }
        let outer = copy_map(&selections, &expression)?;
        let inner = copy_map(&or(map_get(&outer, &owner, "outer")?, new_map()), "outer.get(id)")?;
        map_set(&inner, agent, selection(&provider, &model), "inner")?;
        map_set(&outer, owner, inner, "outer")?;
        Ok(record(&[(key, outer)]))
    })?;
    Ok(Value::Undefined)
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<SelectionStore>::load())
}
