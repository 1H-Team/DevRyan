//! The session UI store's session switches and drafts (`session_ui_store.rs` holds the unit): `setCurrentSession`
//! and its side effects, the new session drafts (open, select, retarget, delete, promote), the managed branch target
//! a draft prepares, the live config a selected draft restores, and `createSessionFromAssistantMessage`.

use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Native, Props, Value, get, iterate, json_parse, json_stringify, number, own_entries, s, strict_equals, string, truthy};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::session_actions::{array, at, call_member, is_error, new_error, object, opt_member, or_else, spread_into};
use super::session_ui_store::{
    DRAFT_TARGET_STORAGE_KEY, H, call_own, clean_string, field, find_by, hand, ignored, map_lookup, normalize_path, nullish_or, resolve_session_directory, set,
    storage, storage_call, store_state, text, ui, update,
};
use super::store::{copy_map, map_set, record};

// ---------------------------------------------------------------- small pieces

/// `{ ...DEFAULT_DRAFT }`.
pub(super) fn default_draft() -> Value {
    record(&[
        ("open", Value::Bool(false)),
        ("directoryOverride", Value::Null),
        ("pendingWorktreeRequestId", Value::Null),
        ("bootstrapPendingDirectory", Value::Null),
        ("preserveDirectoryOverride", Value::Bool(false)),
        ("targetBranchName", Value::Null),
        ("targetPreparationError", Value::Null),
        ("parentID", Value::Null),
    ])
}

/// `Object.prototype.hasOwnProperty.call(value, key)` of a data object.
pub(super) fn has_own(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(object) => object.borrow().props.has(&s(key)),
        _ => false,
    }
}

/// `{ ...base, <members> }`.
pub(super) fn with_members(ctx: &mut Ctx<'_>, base: &Value, members: &[(&str, Value)]) -> Js {
    let mut props = Props::default();
    spread_into(ctx, &mut props, base, "spread")?;
    for (key, value) in members {
        props.set(s(key), value.clone());
    }
    Ok(object(props))
}

/// `{ ...drafts, [id]: draft }`.
fn with_draft(ctx: &mut Ctx<'_>, drafts: &Value, id: &Value, draft: Value) -> Js {
    let mut props = Props::default();
    spread_into(ctx, &mut props, drafts, "s.draftsById")?;
    props.set(crate::js::to_property_key(id)?, draft);
    Ok(object(props))
}

/// `value ?? null`.
fn or_null(value: Value) -> Value {
    nullish_or(value, Value::Null)
}

/// `drafts[id]` of the state's drafts.
pub(super) fn draft_of(ctx: &mut Ctx<'_>, drafts: &Value, id: &Value) -> Js {
    at(ctx, drafts, id, "draftsById[id]")
}

/// `useConfigStore.getState()`.
fn config(ctx: &mut Ctx<'_>) -> Js {
    store_state(ctx, "useConfigStore")
}

/// `opencodeClient.<method>(...args)`.
pub(super) fn client_call(ctx: &mut Ctx<'_>, method: &str, args: &[Value]) -> Js {
    let client = ctx.port_object("opencodeClient")?;
    call_member(ctx, &client, method, args, &format!("opencodeClient.{method}"))
}

/// `persistDrafts(safeStorage, draftsById, draftOrder)`.
pub(super) fn persist_drafts(ctx: &mut Ctx<'_>, h: &H, drafts: &Value, order: &Value) -> Js<()> {
    let storage = storage(ctx, h)?;
    ctx.port("persistDrafts", &[storage, drafts.clone(), order.clone()])?;
    Ok(())
}

/// `removePersistedDraftInput(safeStorage, id)` and the draft's attached files dropped.
fn forget_draft_input(ctx: &mut Ctx<'_>, h: &H, id: &Value, files: bool) -> Js<()> {
    let storage = storage(ctx, h)?;
    ctx.port("removePersistedDraftInput", &[storage, id.clone()])?;
    if files {
        remove_attached_files(ctx, id)?;
    }
    Ok(())
}

/// `useInputStore.getState().removeAttachedFilesTarget(getDraftComposerTargetKey(id))`.
fn remove_attached_files(ctx: &mut Ctx<'_>, id: &Value) -> Js<()> {
    let input = store_state(ctx, "useInputStore")?;
    let remove = ctx.member(&input, "removeAttachedFilesTarget", "useInputStore.getState().removeAttachedFilesTarget")?;
    let key = ctx.port("getDraftComposerTargetKey", std::slice::from_ref(id))?;
    ctx.call(&remove, &[key], "removeAttachedFilesTarget")?;
    Ok(())
}

/// `persistDraftTarget({ projectId, directory })`, any throw ignored.
pub(super) fn persist_draft_target(ctx: &mut Ctx<'_>, h: &H, project: Value, directory: Value) -> Js<()> {
    let target = record(&[("projectId", project), ("directory", directory)]);
    let serialized = json_stringify(&target)?.map(Value::String).unwrap_or(Value::Undefined);
    let written = storage_call(ctx, h, "setItem", &[Value::str(DRAFT_TARGET_STORAGE_KEY), serialized]);
    ignored(ctx, written.map(|_| ()))
}

/// `readPersistedDraftTarget()`.
fn read_persisted_draft_target(ctx: &mut Ctx<'_>, h: &H) -> Js {
    let attempt = (|| -> Js {
        let raw = storage_call(ctx, h, "getItem", &[Value::str(DRAFT_TARGET_STORAGE_KEY)])?;
        if !truthy(&raw) {
            return Ok(Value::Null);
        }
        let Value::String(raw) = &raw else {
            return Err(ctx.refuse("a stored draft target that is no string".into()));
        };
        let parsed = json_parse(raw)?;
        let project = opt_member(ctx, &parsed, "projectId", "parsed?.projectId")?;
        let directory = opt_member(ctx, &parsed, "directory", "parsed?.directory")?;
        let project = if matches!(project, Value::String(_)) { project } else { Value::Null };
        let directory = if matches!(directory, Value::String(_)) { directory } else { Value::Null };
        Ok(record(&[("projectId", project), ("directory", normalize_path(&directory))]))
    })();
    match attempt {
        Err(thrown) if ctx.halted() => Err(thrown),
        Err(_) => Ok(Value::Null),
        Ok(target) => Ok(target),
    }
}

/// `activateConfigForDirectory(directory)`: `await useConfigStore.getState().activateDirectory(normalizePath(directory))`.
pub(super) fn activate_config_for_directory(ctx: &mut Ctx<'_>, directory: &Value) -> Js {
    let directory = directory.clone();
    let made = promise::async_call(ctx, move |ctx, task| {
        let state = config(ctx)?;
        let activation = call_member(
            ctx,
            &state,
            "activateDirectory",
            &[normalize_path(&directory)],
            "useConfigStore.getState().activateDirectory",
        )?;
        promise::await_value(ctx, task, activation, |_, outcome: Outcome| outcome.map(|_| Flow::Return(Value::Undefined)))
    })?;
    Ok(Value::Object(made))
}

/// `promise.then(onFulfilled)` with the module's own reaction.
pub(super) fn then(ctx: &mut Ctx<'_>, promise_value: &Value, on_fulfilled: impl FnOnce(&mut Ctx<'_>, Value) -> Js + 'static) -> Js {
    let Some(made) = promise::as_promise(promise_value) else {
        return Err(ctx.refuse("a then of something that is no promise".into()));
    };
    Ok(Value::Object(promise::then(ctx.jobs(), &made, Some(Box::new(on_fulfilled)), None)))
}

/// `promise.catch(onRejected)` with the module's own reaction.
pub(super) fn catch(ctx: &mut Ctx<'_>, promise_value: &Value, on_rejected: impl FnOnce(&mut Ctx<'_>, Value) -> Js + 'static) -> Js {
    let Some(made) = promise::as_promise(promise_value) else {
        return Err(ctx.refuse("a catch of something that is no promise".into()));
    };
    Ok(Value::Object(promise::catch(ctx.jobs(), &made, Box::new(on_rejected))))
}

// ---------------------------------------------------------------- send configs and draft states

/// `normalizeDraftSendConfig(sendConfig)`.
pub(super) fn normalize_draft_send_config(ctx: &mut Ctx<'_>, config: &Value) -> Js {
    if !truthy(config) {
        return Ok(Value::Undefined);
    }
    let provider = clean_string(&ctx.member(config, "providerID", "sendConfig.providerID")?);
    let model = clean_string(&ctx.member(config, "modelID", "sendConfig.modelID")?);
    let agent = clean_string(&ctx.member(config, "agent", "sendConfig.agent")?);
    let raw_variant = ctx.member(config, "variant", "sendConfig.variant")?;
    let variant = if matches!(raw_variant, Value::Null) {
        Value::Null
    } else {
        clean_string(&raw_variant)
    };
    let provenance = ctx.member(config, "modelProvenance", "sendConfig.modelProvenance")?;
    let provenance = ctx.port("normalizeSendConfigModelProvenance", &[provenance])?;
    let mut props = Props::default();
    if truthy(&provider) {
        props.set(s("providerID"), provider);
    }
    if truthy(&model) {
        props.set(s("modelID"), model);
    }
    if truthy(&agent) {
        props.set(s("agent"), agent);
    }
    if !matches!(variant, Value::Undefined) {
        props.set(s("variant"), variant);
    }
    let plan = ctx.member(config, "planMode", "sendConfig.planMode")?;
    if matches!(plan, Value::Bool(_)) && !plant::on("sui-draft-config-drops-plan-mode") {
        props.set(s("planMode"), plan);
    }
    if truthy(&provenance) {
        props.set(s("modelProvenance"), provenance);
    }
    Ok(if props.is_empty() { Value::Undefined } else { object(props) })
}

/// `mergeDraftSendConfig(current, patch)`.
fn merge_draft_send_config(ctx: &mut Ctx<'_>, current: &Value, patch: &Value) -> Js {
    let base = normalize_draft_send_config(ctx, current)?;
    let mut props = Props::default();
    spread_into(ctx, &mut props, &base, "normalizeDraftSendConfig(current)")?;
    for key in ["providerID", "modelID", "agent", "variant"] {
        if !has_own(patch, key) {
            continue;
        }
        let raw = ctx.member(patch, key, "patch")?;
        let value = if key == "variant" && matches!(raw, Value::Null) {
            Value::Null
        } else {
            clean_string(&raw)
        };
        if matches!(value, Value::Null) && key == "variant" {
            props.set(s("variant"), Value::Null);
        } else if truthy(&value) {
            props.set(s(key), value);
        } else {
            props.remove(&s(key));
        }
    }
    if has_own(patch, "planMode") {
        let plan = ctx.member(patch, "planMode", "patch.planMode")?;
        if matches!(plan, Value::Bool(_)) {
            props.set(s("planMode"), plan);
        } else {
            props.remove(&s("planMode"));
        }
    }
    if has_own(patch, "modelProvenance") {
        let raw = ctx.member(patch, "modelProvenance", "patch.modelProvenance")?;
        let provenance = ctx.port("normalizeSendConfigModelProvenance", &[raw])?;
        if truthy(&provenance) {
            props.set(s("modelProvenance"), provenance);
        } else {
            props.remove(&s("modelProvenance"));
        }
    }
    Ok(if props.is_empty() { Value::Undefined } else { object(props) })
}

/// `toNewSessionDraftState(draft)`.
pub(super) fn to_new_session_draft_state(ctx: &mut Ctx<'_>, draft: &Value) -> Js {
    if !truthy(draft) {
        return Ok(default_draft());
    }
    let read = |ctx: &mut Ctx<'_>, key: &str| ctx.member(draft, key, "draft");
    let mut members: Vec<(&str, Value)> = vec![("open", Value::Bool(true)), ("id", read(ctx, "id")?)];
    for key in [
        "selectedProjectId",
        "directoryOverride",
        "pendingWorktreeRequestId",
        "bootstrapPendingDirectory",
    ] {
        members.push((key, or_null(read(ctx, key)?)));
    }
    members.push((
        "preserveDirectoryOverride",
        Value::Bool(strict_equals(&read(ctx, "preserveDirectoryOverride")?, &Value::Bool(true))),
    ));
    for key in ["targetBranchName", "targetPreparationError", "parentID"] {
        members.push((key, or_null(read(ctx, key)?)));
    }
    for key in ["title", "initialPrompt", "syntheticParts", "planMode"] {
        members.push((key, read(ctx, key)?));
    }
    let config = read(ctx, "sendConfig")?;
    members.push(("sendConfig", normalize_draft_send_config(ctx, &config)?));
    members.push(("targetFolderId", read(ctx, "targetFolderId")?));
    Ok(record(&members))
}

/// `resolveManagedDraftAssignment(projectId, preferredBranch)`.
fn resolve_managed_draft_assignment(ctx: &mut Ctx<'_>, project: &Value, preferred: &Value) -> Js {
    let principal = ctx.port("getAuthPrincipal", &[])?;
    if !ctx.member(&principal, "scope", "principal.scope")?.is_str("managed") || ctx.member(&principal, "role", "principal.role")?.is_str("admin") {
        return Ok(Value::Null);
    }
    let all = ctx.member(&principal, "assignments", "principal.assignments")?;
    let mut assignments: Vec<Value> = Vec::new();
    for entry in iterate(&all, "principal.assignments.filter")? {
        if strict_equals(&ctx.member(&entry, "projectId", "entry.projectId")?, project) {
            assignments.push(entry);
        }
    }
    let preferred = if truthy(preferred) { preferred.clone() } else { Value::str("") };
    let preferred_name = ctx.port("normalizeManagedBranchName", &[preferred])?;
    if truthy(&preferred_name) {
        for entry in &assignments {
            let branch = ctx.member(entry, "branchName", "entry.branchName")?;
            if strict_equals(&ctx.port("normalizeManagedBranchName", &[branch])?, &preferred_name) {
                return Ok(entry.clone());
            }
        }
    }
    for entry in &assignments {
        if truthy(&ctx.member(entry, "isDefault", "entry.isDefault")?) {
            return Ok(entry.clone());
        }
    }
    Ok(assignments.first().cloned().unwrap_or(Value::Null))
}

/// `prepareManagedDraftTarget({ projectId, branchName, requestId })`.
fn prepare_managed_draft_target(ctx: &mut Ctx<'_>, h: &H, project: &Value, branch: &Value, request: &Value) -> Js<()> {
    let input = record(&[
        ("projectId", project.clone()),
        ("branchName", branch.clone()),
        ("idempotencyKey", request.clone()),
    ]);
    let ensured = ctx.port("ensureManagedBranchTarget", &[input])?;
    let (fulfilled_h, project_ok, request_ok) = (h.clone(), project.clone(), request.clone());
    let derived = then(ctx, &ensured, move |ctx, result| {
        let directory = ctx.member(&result, "directory", "result.directory")?;
        ctx.port("resolvePendingDraftWorktreeRequest", &[request_ok.clone(), directory])?;
        let directory = ctx.member(&result, "directory", "result.directory")?;
        let pending = ctx.member(&result, "status", "result.status")?.is_str("pending");
        let bootstrap = if pending {
            ctx.member(&result, "directory", "result.directory")?
        } else {
            Value::Null
        };
        let branch = ctx.member(&result, "branchName", "result.branchName")?;
        let options = record(&[
            ("projectId", project_ok),
            ("bootstrapPendingDirectory", bootstrap),
            ("preserveDirectoryOverride", Value::Bool(true)),
            ("targetBranchName", branch),
            ("targetPreparationError", Value::Null),
        ]);
        call_own(ctx, &fulfilled_h, "resolvePendingDraftWorktreeTarget", &[request_ok, directory, options])?;
        Ok(Value::Undefined)
    })?;
    let (rejected_h, project, branch, request) = (h.clone(), project.clone(), branch.clone(), request.clone());
    catch(ctx, &derived, move |ctx, error| {
        let message = if is_error(&error) {
            ctx.member(&error, "message", "error.message")?
        } else {
            Value::str("Failed to prepare assigned branch")
        };
        let Value::String(units) = &message else {
            return Err(ctx.refuse("an error message that is no string".into()));
        };
        ctx.port("rejectPendingDraftWorktreeRequest", &[request.clone(), new_error(units.clone())])?;
        let options = record(&[
            ("projectId", project),
            ("bootstrapPendingDirectory", Value::Null),
            ("preserveDirectoryOverride", Value::Bool(true)),
            ("targetBranchName", branch),
            ("targetPreparationError", message),
        ]);
        call_own(ctx, &rejected_h, "resolvePendingDraftWorktreeTarget", &[request, Value::Null, options])?;
        Ok(Value::Undefined)
    })?;
    Ok(())
}

/// `restoreLiveConfigForSelectedDraft(draftId, get)`.
pub(super) fn restore_live_config(ctx: &mut Ctx<'_>, h: &H, draft_id: &Value) -> Js<()> {
    let state = ui(ctx, h)?;
    if !strict_equals(&field(&state, "currentDraftId")?, draft_id) {
        return Ok(());
    }
    let draft = draft_of(ctx, &field(&state, "draftsById")?, draft_id)?;
    if !truthy(&draft) {
        return Ok(());
    }
    let own = ctx.member(&draft, "sendConfig", "draft.sendConfig")?;
    let fallback = if own.is_nullish() {
        let current = field(&state, "currentDraftId")?;
        if strict_equals(&current, draft_id) {
            get(&field(&state, "newSessionDraft")?, "sendConfig", "state.newSessionDraft.sendConfig")?
        } else {
            Value::Undefined
        }
    } else {
        own
    };
    let draft_config = normalize_draft_send_config(ctx, &fallback)?;
    let selection = store_state(ctx, "useSelectionStore")?;
    let configuration = config(ctx)?;
    let agent_selection = call_member(
        ctx,
        &selection,
        "getDraftAgentSelection",
        std::slice::from_ref(draft_id),
        "selectionState.getDraftAgentSelection",
    )?;
    let model_selection = call_member(
        ctx,
        &selection,
        "getDraftModelSelection",
        std::slice::from_ref(draft_id),
        "selectionState.getDraftModelSelection",
    )?;
    let agent_for_model = if agent_selection.is_nullish() {
        clean_string(&opt_member(ctx, &draft_config, "agent", "draftSendConfig?.agent")?)
    } else {
        agent_selection.clone()
    };
    let agent_model = if truthy(&agent_for_model) {
        call_member(
            ctx,
            &selection,
            "getDraftAgentModelForSelection",
            &[draft_id.clone(), agent_for_model.clone()],
            "selectionState.getDraftAgentModelForSelection",
        )?
    } else {
        Value::Null
    };
    let pick = |ctx: &mut Ctx<'_>, first: &str, last: &str| -> Js {
        let from_agent = opt_member(ctx, &agent_model, first, "draftAgentModelSelection?.id")?;
        or_else(from_agent, || {
            let from_model = opt_member(ctx, &model_selection, first, "draftModelSelection?.id")?;
            or_else(from_model, || opt_member(ctx, &draft_config, last, "draftSendConfig?.id"))
        })
    };
    let variant_provider = pick(ctx, "providerId", "providerID")?;
    let variant_model = pick(ctx, "modelId", "modelID")?;
    let agent_variant = if truthy(&agent_for_model) && truthy(&variant_provider) && truthy(&variant_model) {
        call_member(
            ctx,
            &selection,
            "getDraftAgentModelVariantForSelection",
            &[draft_id.clone(), agent_for_model.clone(), variant_provider, variant_model],
            "selectionState.getDraftAgentModelVariantForSelection",
        )?
    } else {
        Value::Undefined
    };
    let read = |ctx: &mut Ctx<'_>, key: &str| ctx.member(&configuration, key, "configState");
    let current_agent = read(ctx, "currentAgentName")?;
    let default_agent = read(ctx, "settingsDefaultAgent")?;
    let agents = or_else(read(ctx, "agents")?, || Ok(array(Vec::new())))?;
    let providers = or_else(read(ctx, "providers")?, || Ok(array(Vec::new())))?;
    let provider = read(ctx, "currentProviderId")?;
    let model = read(ctx, "currentModelId")?;
    let variant = read(ctx, "currentVariant")?;
    let provider_again = read(ctx, "currentProviderId")?;
    let model_again = read(ctx, "currentModelId")?;
    let variant_again = read(ctx, "currentVariant")?;
    let selections = read(ctx, "agentModelSelections")?;
    let request = record(&[
        ("requestedAgent", Value::Undefined),
        ("currentAgent", current_agent),
        ("settingsDefaultAgent", default_agent),
        ("agents", agents),
        ("providers", providers),
        ("inputProviderID", provider),
        ("inputModelID", model),
        ("inputVariant", variant),
        ("currentProviderID", provider_again),
        ("currentModelID", model_again),
        ("currentVariant", variant_again),
        ("draftAgentSelection", agent_selection),
        ("draftModelSelection", model_selection),
        ("draftAgentModelSelection", agent_model),
        ("draftAgentModelVariant", agent_variant),
        ("draftSendConfig", draft_config.clone()),
        ("agentModelSelections", selections),
    ]);
    let resolved = ctx.port("resolveDraftSendSelection", &[request])?;
    let agent = ctx.member(&resolved, "agent", "draftSelection.agent")?;
    if !truthy(&agent) && !truthy(&ctx.member(&resolved, "providerID", "draftSelection.providerID")?) {
        let live = config(ctx)?;
        let apply = ctx.member(&live, "applyDefaultsToCurrent", "useConfigStore.getState().applyDefaultsToCurrent")?;
        let preserve = ctx.port("hasExplicitDraftModelIntent", std::slice::from_ref(&draft_config))?;
        ctx.call(&apply, &[record(&[("preserveCurrentModel", preserve)])], "applyDefaultsToCurrent")?;
        return Ok(());
    }
    let principal = ctx.port("getAuthPrincipal", &[])?;
    let managed = ctx.member(&principal, "scope", "restorePrincipal.scope")?.is_str("managed")
        && !ctx.member(&principal, "role", "restorePrincipal.role")?.is_str("admin");
    let authoritative = !managed || truthy(&ctx.port("hasExplicitDraftModelIntent", std::slice::from_ref(&draft_config))?);
    let agent = ctx.member(&resolved, "agent", "draftSelection.agent")?;
    if truthy(&agent) {
        let set_agent = ctx.member(&configuration, "setAgent", "configState.setAgent")?;
        let provider = ctx.member(&resolved, "providerID", "draftSelection.providerID")?;
        let has_model = truthy(&provider) && truthy(&ctx.member(&resolved, "modelID", "draftSelection.modelID")?);
        let options = record(&[
            ("preserveCurrentModel", Value::Bool(authoritative && has_model)),
            ("recordSessionSelection", Value::Bool(false)),
        ]);
        ctx.call(&set_agent, &[agent.clone(), options], "configState.setAgent")?;
        call_member(
            ctx,
            &selection,
            "saveDraftAgentSelection",
            &[draft_id.clone(), agent.clone()],
            "selectionState.saveDraftAgentSelection",
        )?;
    }
    let provider = ctx.member(&resolved, "providerID", "draftSelection.providerID")?;
    let model = if truthy(&provider) {
        ctx.member(&resolved, "modelID", "draftSelection.modelID")?
    } else {
        Value::Undefined
    };
    if truthy(&provider) && truthy(&model) && authoritative {
        let set_model = ctx.member(&configuration, "setProviderModel", "configState.setProviderModel")?;
        let provider = ctx.member(&resolved, "providerID", "draftSelection.providerID")?;
        let model = ctx.member(&resolved, "modelID", "draftSelection.modelID")?;
        let variant = ctx.member(&resolved, "variant", "draftSelection.variant")?;
        ctx.call(&set_model, &[provider.clone(), model.clone(), variant.clone()], "configState.setProviderModel")?;
        call_member(
            ctx,
            &selection,
            "saveDraftModelSelection",
            &[draft_id.clone(), provider.clone(), model.clone()],
            "selectionState.saveDraftModelSelection",
        )?;
        let agent = ctx.member(&resolved, "agent", "draftSelection.agent")?;
        if truthy(&agent) {
            call_member(
                ctx,
                &selection,
                "saveDraftAgentModelForSelection",
                &[draft_id.clone(), agent.clone(), provider.clone(), model.clone()],
                "selectionState.saveDraftAgentModelForSelection",
            )?;
            let variant = ctx.member(&resolved, "variant", "draftSelection.variant")?;
            call_member(
                ctx,
                &selection,
                "saveDraftAgentModelVariantForSelection",
                &[draft_id.clone(), agent, provider, model, variant],
                "selectionState.saveDraftAgentModelVariantForSelection",
            )?;
        }
    }
    Ok(())
}

/// `applyDefaultsForCurrentDraft(draftId, get)`.
fn apply_defaults_for_current_draft(ctx: &mut Ctx<'_>, h: &H, draft_id: &Value) -> Js<()> {
    let state = ui(ctx, h)?;
    if truthy(&field(&state, "currentSessionId")?) || !strict_equals(&field(&state, "currentDraftId")?, draft_id) {
        return Ok(());
    }
    let draft = draft_of(ctx, &field(&state, "draftsById")?, draft_id)?;
    let own = opt_member(ctx, &draft, "sendConfig", "state.draftsById[draftId]?.sendConfig")?;
    let config_value = if own.is_nullish() {
        let fresh = field(&state, "newSessionDraft")?;
        if strict_equals(&get(&fresh, "id", "state.newSessionDraft.id")?, draft_id) {
            get(&fresh, "sendConfig", "state.newSessionDraft.sendConfig")?
        } else {
            Value::Undefined
        }
    } else {
        own
    };
    let live = config(ctx)?;
    let apply = ctx.member(&live, "applyDefaultsToCurrent", "useConfigStore.getState().applyDefaultsToCurrent")?;
    let preserve = ctx.port("hasExplicitDraftModelIntent", &[config_value])?;
    ctx.call(&apply, &[record(&[("preserveCurrentModel", preserve)])], "applyDefaultsToCurrent")?;
    Ok(())
}

// ---------------------------------------------------------------- session switches

/// `setCurrentSession(id, directoryHint, options)`.
pub(super) fn set_current_session(ctx: &mut Ctx<'_>, h: &H, id: &Value, hint: &Value, options: &Value) -> Js<()> {
    let (select_h, select_id, select_hint) = (h.clone(), id.clone(), hint.clone());
    let on_select = hand(
        ctx,
        h,
        "",
        Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
            let (h, id) = (&select_h, &select_id);
            let state = ui(ctx, h)?;
            let previous = field(&state, "currentSessionId")?;
            let draft = if truthy(id) { Value::Null } else { field(&state, "currentDraftId")? };
            let fresh = if truthy(id) && !plant::on("sui-select-keeps-draft") {
                default_draft()
            } else {
                field(&state, "newSessionDraft")?
            };
            set(
                ctx,
                h,
                &[("currentSessionId", id.clone()), ("currentDraftId", draft), ("newSessionDraft", fresh)],
            )?;
            apply_current_session_side_effects(ctx, h, id, &select_hint, &previous)?;
            Ok(Value::Undefined)
        }),
    )?;
    let (error_h, error_id, error_hint, error_options) = (h.clone(), id.clone(), hint.clone(), options.clone());
    let on_error = hand(
        ctx,
        h,
        "",
        Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
            let error = super::arg(args, 0);
            let i18n = store_state(ctx, "useI18nStore")?;
            let dictionary = ctx.member(&i18n, "dictionary", "useI18nStore.getState().dictionary")?;
            let mut key = "sessions.navigation.failed";
            for (code, chosen) in [
                ("retention_timeout", "sessions.navigation.timeout"),
                ("retention_authentication", "sessions.navigation.authentication"),
                ("session_retention_in_progress", "sessions.navigation.cleanup"),
            ] {
                if is_retention_error(ctx, &error)? && ctx.member(&error, "code", "error.code")?.is_str(code) {
                    key = chosen;
                    break;
                }
            }
            let toast = ctx.port_object("toast")?;
            let toast_error = ctx.member(&toast, "error", "toast.error")?;
            let message = ctx.port("formatMessage", &[dictionary.clone(), Value::str(key)])?;
            let final_attempt = is_retention_error(ctx, &error)? && !truthy(&ctx.member(&error, "retryable", "error.retryable")?);
            let action = if final_attempt {
                Value::Undefined
            } else {
                let label = ctx.port("formatMessage", &[dictionary, Value::str("sessions.navigation.retry")])?;
                let (retry_h, retry_id, retry_hint, retry_options) = (error_h.clone(), error_id.clone(), error_hint.clone(), error_options.clone());
                let on_click = hand(
                    ctx,
                    &error_h,
                    "",
                    Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
                        let applied = opt_member(ctx, &retry_options, "onApplied", "options?.onApplied")?;
                        call_own(
                            ctx,
                            &retry_h,
                            "setCurrentSession",
                            &[retry_id.clone(), retry_hint.clone(), record(&[("onApplied", applied)])],
                        )
                    }),
                )?;
                record(&[("label", label), ("onClick", on_click)])
            };
            ctx.call(&toast_error, &[message, record(&[("action", action)])], "toast.error")?;
            Ok(Value::Undefined)
        }),
    )?;
    ctx.port("selectRetentionSession", &[id.clone(), on_select, on_error, options.clone()])?;
    Ok(())
}

/// `error instanceof RetentionRequestError`: the port class's `Symbol.hasInstance`, a port call.
fn is_retention_error(ctx: &mut Ctx<'_>, error: &Value) -> Js<bool> {
    let class = ctx.port_function("RetentionRequestError")?;
    let has_instance = ctx.member(&class, "Symbol(Symbol.hasInstance)", "RetentionRequestError[Symbol.hasInstance]")?;
    if !matches!(&has_instance, Value::Object(object) if object.is_function()) {
        return Err(ctx.refuse("instanceof RetentionRequestError where the recording made no Symbol.hasInstance call".into()));
    }
    Ok(truthy(&ctx.call(
        &has_instance,
        std::slice::from_ref(error),
        "RetentionRequestError[Symbol.hasInstance]",
    )?))
}

/// `invalidateSessionSelection(id)`.
pub(super) fn invalidate_session_selection(ctx: &mut Ctx<'_>, h: &H, id: &Value) -> Js<()> {
    let handle = h.clone();
    let on_invalidate = hand(
        ctx,
        h,
        "",
        Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
            let state = ui(ctx, &handle)?;
            let previous = field(&state, "currentSessionId")?;
            set(ctx, &handle, &[("currentSessionId", Value::Null)])?;
            apply_current_session_side_effects(ctx, &handle, &Value::Null, &Value::Undefined, &previous)?;
            Ok(Value::Undefined)
        }),
    )?;
    ctx.port("invalidateRetentionSession", &[id.clone(), on_invalidate])?;
    Ok(())
}

/// `applyCurrentSessionSideEffects(id, directoryHint, previousSessionId, get)`.
fn apply_current_session_side_effects(ctx: &mut Ctx<'_>, h: &H, id: &Value, hint: &Value, previous: &Value) -> Js<()> {
    let directory_state = store_state(ctx, "useDirectoryStore")?;
    let session_directory = resolve_session_directory(ctx, h, id)?;
    let from_client = client_call(ctx, "getDirectory", &[])?;
    let fallback = or_else(from_client, || {
        let current = ctx.member(&directory_state, "currentDirectory", "directoryState.currentDirectory")?;
        Ok(or_null(current))
    })?;
    let hinted = if truthy(hint) { normalize_path(hint) } else { Value::Null };
    let resolved = nullish_or(nullish_or(hinted, session_directory), fallback);
    let switched = (|| -> Js<()> {
        if truthy(&resolved) && !strict_equals(&ctx.member(&directory_state, "currentDirectory", "directoryState.currentDirectory")?, &resolved) {
            let options = record(&[("showOverlay", Value::Bool(false))]);
            call_member(
                ctx,
                &directory_state,
                "setDirectory",
                &[resolved.clone(), options],
                "directoryState.setDirectory",
            )?;
        }
        client_call(ctx, "setDirectory", &[nullish_or(resolved.clone(), Value::Undefined)])?;
        Ok(())
    })();
    ignored(ctx, switched)?;
    if truthy(previous) && !strict_equals(previous, id) {
        let previous_id = previous.clone();
        let callback = hand(
            ctx,
            h,
            "",
            Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
                let viewport = store_state(ctx, "useViewportStore")?;
                let memory = ctx.member(&viewport, "sessionMemoryState", "useViewportStore.getState().sessionMemoryState")?;
                let state = map_lookup(ctx, &memory, &previous_id, "sessionMemoryState.get")?;
                if !truthy(&opt_member(ctx, &state, "isStreaming", "memState?.isStreaming")?) {
                    let messages = ctx.port("getSyncMessages", std::slice::from_ref(&previous_id))?;
                    let length = ctx.member(&messages, "length", "prevMessages.length")?;
                    if crate::js::to_number(&length) > 0.0 {
                        let viewport = store_state(ctx, "useViewportStore")?;
                        let last = Value::Number(crate::js::to_number(&length) - 1.0);
                        call_member(ctx, &viewport, "updateViewportAnchor", &[previous_id.clone(), last], "updateViewportAnchor")?;
                    }
                }
                Ok(Value::Undefined)
            }),
        )?;
        ctx.set_timer(&callback, &[], &Value::Number(0.0), false)?;
    }
    if truthy(id) {
        let viewed = ctx.port("getSessionIdsWithDescendants", &[array(vec![id.clone()])])?;
        ctx.port("markSessionsViewed", std::slice::from_ref(&viewed))?;
        ctx.port("acknowledgeSessionCompletions", std::slice::from_ref(&viewed))?;
        if !plant::on("sui-switch-keeps-completion") {
            call_own(ctx, h, "clearReadCompletionIndicators", std::slice::from_ref(&viewed))?;
        }
        ctx.port("setActiveSession", &[nullish_or(resolved, Value::str("")), id.clone()])?;
    } else {
        ctx.port("setActiveSession", &[Value::str(""), Value::str("")])?;
    }
    Ok(())
}

// ---------------------------------------------------------------- drafts

/// `isPersistableDraft(existing)`.
fn is_persistable_draft(ctx: &mut Ctx<'_>, draft: &Value) -> Js<bool> {
    let text_value = ctx.member(draft, "text", "existing.text")?;
    let Value::String(raw) = &text_value else {
        return Err(ctx.refuse("existing.text.trim() of a draft text that is no string".into()));
    };
    if !string::trim(raw).is_empty() {
        return Ok(true);
    }
    let count = nullish_or(ctx.member(draft, "attachmentCount", "existing.attachmentCount")?, Value::Number(0.0));
    if crate::js::less_than(&Value::Number(0.0), &count)? {
        return Ok(true);
    }
    let config_value = ctx.member(draft, "sendConfig", "existing.sendConfig")?;
    Ok(truthy(&normalize_draft_send_config(ctx, &config_value)?))
}

/// `projects.find((p) => p.id === id) ?? null`.
fn project_by_id(ctx: &mut Ctx<'_>, projects: &Value, id: &Value) -> Js {
    Ok(find_by(ctx, projects, "id", id, "projects.find")?.unwrap_or(Value::Null))
}

/// `openNewSessionDraft(options)`.
pub(super) fn open_new_session_draft(ctx: &mut Ctx<'_>, h: &H, options: &Value) -> Js<()> {
    ctx.port("retentionNavigationChanged", &[])?;
    let projects_state = store_state(ctx, "useProjectsStore")?;
    let projects = ctx.member(&projects_state, "projects", "projectsState.projects")?;
    let state = ui(ctx, h)?;
    let worktrees_by_project = field(&state, "availableWorktreesByProject")?;
    let active = call_member(ctx, &projects_state, "getActiveProject", &[], "projectsState.getActiveProject")?;
    let directory_state = store_state(ctx, "useDirectoryStore")?;
    let current_directory = normalize_path(&or_null(ctx.member(
        &directory_state,
        "currentDirectory",
        "useDirectoryStore.getState().currentDirectory",
    )?));
    let persisted = read_persisted_draft_target(ctx, h)?;
    let option = |ctx: &mut Ctx<'_>, key: &str| opt_member(ctx, options, key, "options?.key");
    let override_given = option(ctx, "directoryOverride")?;
    let explicit_directory = if matches!(override_given, Value::Undefined) {
        Value::Null
    } else {
        normalize_path(&override_given)
    };
    let selected_id = option(ctx, "selectedProjectId")?;
    let explicit_project = if truthy(&selected_id) {
        let id = ctx.member(options, "selectedProjectId", "options.selectedProjectId")?;
        project_by_id(ctx, &projects, &id)?
    } else {
        Value::Null
    };
    let resolve = |ctx: &mut Ctx<'_>, directory: Value| {
        ctx.port(
            "resolveProjectForSessionDirectory",
            &[projects.clone(), worktrees_by_project.clone(), directory],
        )
    };
    let inferred = resolve(ctx, explicit_directory.clone())?;
    let fallback = if truthy(&active) {
        active
    } else {
        let active_id = ctx.member(&projects_state, "activeProjectId", "projectsState.activeProjectId")?;
        if truthy(&active_id) {
            let active_id = ctx.member(&projects_state, "activeProjectId", "projectsState.activeProjectId")?;
            project_by_id(ctx, &projects, &active_id)?
        } else {
            or_null(get(&projects, "0", "projects[0]")?)
        }
    };
    let persisted_project_id = opt_member(ctx, &persisted, "projectId", "persistedTarget?.projectId")?;
    let by_id = if truthy(&persisted_project_id) {
        project_by_id(ctx, &projects, &persisted_project_id)?
    } else {
        Value::Null
    };
    let persisted_directory = or_null(opt_member(ctx, &persisted, "directory", "persistedTarget?.directory")?);
    let by_directory = resolve(ctx, persisted_directory.clone())?;
    let current_project = resolve(ctx, current_directory.clone())?;
    let selected = if truthy(&explicit_project) || !matches!(explicit_directory, Value::Null) {
        nullish_or(nullish_or(explicit_project.clone(), inferred), fallback.clone())
    } else if truthy(&current_directory) {
        nullish_or(current_project, fallback.clone())
    } else {
        nullish_or(nullish_or(by_directory, by_id), fallback.clone())
    };
    let principal = ctx.port("getAuthPrincipal", &[])?;
    let assignment = if truthy(&selected) {
        let selected_id = ctx.member(&selected, "id", "selectedProject.id")?;
        let branch = option(ctx, "targetBranchName")?;
        resolve_managed_draft_assignment(ctx, &selected_id, &branch)?
    } else {
        Value::Null
    };
    let project_root = normalize_path(&or_null(opt_member(ctx, &selected, "path", "selectedProject?.path")?));
    let prepare = ctx.member(&principal, "scope", "principal.scope")?.is_str("managed")
        && !ctx.member(&principal, "role", "principal.role")?.is_str("admin")
        && truthy(&opt_member(ctx, &assignment, "branchName", "defaultAssignment?.branchName")?)
        && (matches!(option(ctx, "directoryOverride")?, Value::Undefined) || strict_equals(&explicit_directory, &project_root));
    let request_id = if prepare {
        let given = option(ctx, "pendingWorktreeRequestId")?;
        or_else(given, || ctx.port("createPendingDraftWorktreeRequest", &[]))?
    } else {
        Value::Null
    };
    let directory = if prepare {
        Value::Null
    } else if !matches!(explicit_directory, Value::Null) {
        explicit_directory.clone()
    } else if truthy(&explicit_project) {
        normalize_path(&or_null(ctx.member(&explicit_project, "path", "explicitProject.path")?))
    } else if truthy(&current_directory) {
        current_directory.clone()
    } else if truthy(&persisted_directory) {
        persisted_directory.clone()
    } else {
        normalize_path(&or_null(opt_member(ctx, &selected, "path", "selectedProject?.path")?))
    };
    let selected_project_id = or_null(opt_member(ctx, &selected, "id", "selectedProject?.id")?);
    persist_draft_target(ctx, h, selected_project_id.clone(), directory.clone())?;
    let now = ctx.date_now()?;
    let id = ctx.port("createDraftId", &[])?;
    let initial_prompt = option(ctx, "initialPrompt")?;
    let target_branch = if prepare {
        or_null(opt_member(ctx, &assignment, "branchName", "defaultAssignment?.branchName")?)
    } else {
        or_null(option(ctx, "targetBranchName")?)
    };
    let pending_request = nullish_or(nullish_or(request_id.clone(), option(ctx, "pendingWorktreeRequestId")?), Value::Null);
    let send_config = option(ctx, "sendConfig")?;
    let members: Vec<(&str, Value)> = vec![
        ("id", id.clone()),
        ("text", nullish_or(initial_prompt.clone(), Value::str(""))),
        ("attachmentCount", Value::Number(0.0)),
        ("createdAt", now.clone()),
        ("updatedAt", now),
        ("selectedProjectId", selected_project_id),
        ("directoryOverride", directory.clone()),
        ("pendingWorktreeRequestId", pending_request),
        ("bootstrapPendingDirectory", normalize_path(&or_null(option(ctx, "bootstrapPendingDirectory")?))),
        (
            "preserveDirectoryOverride",
            Value::Bool(strict_equals(&option(ctx, "preserveDirectoryOverride")?, &Value::Bool(true))),
        ),
        ("targetBranchName", target_branch),
        ("targetPreparationError", or_null(option(ctx, "targetPreparationError")?)),
        ("parentID", or_null(option(ctx, "parentID")?)),
        ("title", option(ctx, "title")?),
        ("initialPrompt", initial_prompt.clone()),
        ("syntheticParts", option(ctx, "syntheticParts")?),
        ("planMode", option(ctx, "planMode")?),
        ("sendConfig", normalize_draft_send_config(ctx, &send_config)?),
        ("targetFolderId", option(ctx, "targetFolderId")?),
    ];
    let draft = record(&members);
    let made = draft.clone();
    update(ctx, h, |ctx, state| {
        let drafts = field(state, "draftsById")?;
        let current = field(state, "currentDraftId")?;
        let entries = match &drafts {
            Value::Object(object) => own_entries(object),
            _ => Vec::new(),
        };
        let mut retained = Props::default();
        // The TypeScript asks `isPersistableDraft` twice per draft (the forEach, then the filter): both kept.
        for (key, existing) in &entries {
            let id = Value::String(key.clone());
            if !strict_equals(&id, &current) && !is_persistable_draft(ctx, existing)? && !plant::on("sui-open-keeps-empty-drafts") {
                forget_draft_input(ctx, h, &id, true)?;
            }
        }
        for (key, existing) in &entries {
            let keep = strict_equals(&Value::String(key.clone()), &current) || is_persistable_draft(ctx, existing)?;
            if keep {
                retained.set(key.clone(), existing.clone());
            }
        }
        let retained_value = object(retained.clone());
        let mut next = retained;
        let made_id = get(&made, "id", "draft.id")?;
        next.set(crate::js::to_property_key(&made_id)?, made.clone());
        let next_drafts = object(next);
        let mut order = vec![made_id.clone()];
        for existing in iterate(&field(state, "draftOrder")?, "s.draftOrder")? {
            if !strict_equals(&existing, &made_id) && truthy(&at(ctx, &retained_value, &existing, "retainedDrafts[id]")?) {
                order.push(existing);
            }
        }
        let order = array(order);
        persist_drafts(ctx, h, &next_drafts, &order)?;
        Ok(record(&[
            ("draftsById", next_drafts),
            ("draftOrder", order),
            ("currentDraftId", made_id),
            ("newSessionDraft", to_new_session_draft_state(ctx, &made)?),
            ("currentSessionId", Value::Null),
            ("error", Value::Null),
        ]))
    })?;
    ctx.port("setActiveSession", &[Value::str(""), Value::str("")])?;
    if truthy(&initial_prompt) {
        let input = store_state(ctx, "useInputStore")?;
        let prompt = ctx.member(options, "initialPrompt", "options.initialPrompt")?;
        call_member(ctx, &input, "setPendingInputText", &[prompt], "useInputStore.getState().setPendingInputText")?;
    }
    if prepare && truthy(&request_id) && truthy(&selected) && truthy(&assignment) {
        let project = ctx.member(&selected, "id", "selectedProject.id")?;
        let branch = ctx.member(&assignment, "branchName", "defaultAssignment.branchName")?;
        prepare_managed_draft_target(ctx, h, &project, &branch, &request_id)?;
    }
    let activation = activate_config_for_directory(ctx, &directory)?;
    apply_defaults_for_current_draft(ctx, h, &id)?;
    let (later_h, later_id) = (h.clone(), id);
    then(ctx, &activation, move |ctx, _| {
        apply_defaults_for_current_draft(ctx, &later_h, &later_id)?;
        Ok(Value::Undefined)
    })?;
    Ok(())
}

/// `selectNewSessionDraft(draftId)`.
pub(super) fn select_new_session_draft(ctx: &mut Ctx<'_>, h: &H, draft_id: &Value) -> Js<()> {
    ctx.port("retentionNavigationChanged", &[])?;
    let state = ui(ctx, h)?;
    let existing = draft_of(ctx, &field(&state, "draftsById")?, draft_id)?;
    if !truthy(&existing) {
        return Ok(());
    }
    let selected_id = ctx.member(&existing, "selectedProjectId", "existingDraft.selectedProjectId")?;
    let project = if truthy(&selected_id) {
        let projects_state = store_state(ctx, "useProjectsStore")?;
        let projects = ctx.member(&projects_state, "projects", "useProjectsStore.getState().projects")?;
        let selected_id = ctx.member(&existing, "selectedProjectId", "existingDraft.selectedProjectId")?;
        project_by_id(ctx, &projects, &selected_id)?
    } else {
        Value::Null
    };
    let project_root = normalize_path(&or_null(opt_member(ctx, &project, "path", "project?.path")?));
    let bootstrap = ctx.member(&existing, "bootstrapPendingDirectory", "existingDraft.bootstrapPendingDirectory")?;
    let draft_directory = normalize_path(&or_null(or_else(bootstrap, || {
        ctx.member(&existing, "directoryOverride", "existingDraft.directoryOverride")
    })?));
    let assignment = if truthy(&project) && (!truthy(&draft_directory) || strict_equals(&draft_directory, &project_root)) {
        let project_id = ctx.member(&project, "id", "project.id")?;
        let branch = ctx.member(&existing, "targetBranchName", "existingDraft.targetBranchName")?;
        resolve_managed_draft_assignment(ctx, &project_id, &branch)?
    } else {
        Value::Null
    };
    let prepare = truthy(&project) && truthy(&opt_member(ctx, &assignment, "branchName", "assignment?.branchName")?);
    let mut request = or_null(ctx.member(&existing, "pendingWorktreeRequestId", "existingDraft.pendingWorktreeRequestId")?);
    let mut launch = false;
    if prepare && !truthy(&ctx.port("hasPendingDraftWorktreeRequest", std::slice::from_ref(&request))?) {
        request = ctx.port("createPendingDraftWorktreeRequest", &[])?;
        launch = true;
    }
    let draft = if prepare && truthy(&project) && truthy(&assignment) {
        let branch = ctx.member(&assignment, "branchName", "assignment.branchName")?;
        let now = ctx.date_now()?;
        with_members(
            ctx,
            &existing,
            &[
                ("directoryOverride", Value::Null),
                ("pendingWorktreeRequestId", request.clone()),
                ("bootstrapPendingDirectory", Value::Null),
                ("preserveDirectoryOverride", Value::Bool(true)),
                ("targetBranchName", branch),
                ("targetPreparationError", Value::Null),
                ("updatedAt", now),
            ],
        )?
    } else {
        existing.clone()
    };
    let project_id = or_null(ctx.member(&draft, "selectedProjectId", "draft.selectedProjectId")?);
    let directory = normalize_path(&or_null(ctx.member(&draft, "directoryOverride", "draft.directoryOverride")?));
    persist_draft_target(ctx, h, project_id, directory)?;
    let (chosen, original) = (draft.clone(), existing.clone());
    update(ctx, h, |ctx, state| {
        let drafts = field(state, "draftsById")?;
        let next_drafts = if strict_equals(&chosen, &original) {
            drafts.clone()
        } else {
            with_draft(ctx, &drafts, draft_id, chosen.clone())?
        };
        if !strict_equals(&next_drafts, &drafts) {
            persist_drafts(ctx, h, &next_drafts, &field(state, "draftOrder")?)?;
        }
        Ok(record(&[
            ("draftsById", next_drafts),
            ("currentSessionId", Value::Null),
            ("currentDraftId", draft_id.clone()),
            ("newSessionDraft", to_new_session_draft_state(ctx, &chosen)?),
            ("error", Value::Null),
        ]))
    })?;
    ctx.port("setActiveSession", &[Value::str(""), Value::str("")])?;
    if launch && truthy(&project) && truthy(&assignment) && truthy(&request) && !plant::on("sui-managed-preparation-skipped") {
        let project_id = ctx.member(&project, "id", "project.id")?;
        let branch = ctx.member(&assignment, "branchName", "assignment.branchName")?;
        prepare_managed_draft_target(ctx, h, &project_id, &branch, &request)?;
    }
    if truthy(&ctx.member(&draft, "pendingWorktreeRequestId", "draft.pendingWorktreeRequestId")?) {
        return Ok(());
    }
    let directory = or_null(ctx.member(&draft, "directoryOverride", "draft.directoryOverride")?);
    let activation = activate_config_for_directory(ctx, &directory)?;
    let (later_h, later_id) = (h.clone(), draft_id.clone());
    then(ctx, &activation, move |ctx, _| {
        let state = ui(ctx, &later_h)?;
        if !strict_equals(&field(&state, "currentDraftId")?, &later_id) {
            return Ok(Value::Undefined);
        }
        restore_live_config(ctx, &later_h, &later_id)?;
        Ok(Value::Undefined)
    })?;
    Ok(())
}

/// `deleteNewSessionDraft(draftId)`.
pub(super) fn delete_new_session_draft(ctx: &mut Ctx<'_>, h: &H, draft_id: &Value) -> Js<()> {
    let key = super::session_ui_store::concat(&[&s("draft:"), &crate::js::to_string(draft_id)?]);
    call_own(ctx, h, "abortPendingSend", &[key])?;
    let creation = store_state(ctx, "useSessionCreationStore")?;
    let attempts = ctx.member(&creation, "attempts", "useSessionCreationStore.getState().attempts")?;
    let attempt = at(ctx, &attempts, draft_id, "attempts[draftId]")?;
    if truthy(&attempt) {
        let id = ctx.member(&attempt, "id", "attempt.id")?;
        ctx.port("forgetCreationAttempt", &[draft_id.clone(), id])?;
    }
    let selection = store_state(ctx, "useSelectionStore")?;
    call_member(
        ctx,
        &selection,
        "clearDraftSelection",
        std::slice::from_ref(draft_id),
        "useSelectionStore.getState().clearDraftSelection",
    )?;
    remove_attached_files(ctx, draft_id)?;
    update(ctx, h, |ctx, state| {
        let drafts = field(state, "draftsById")?;
        if !truthy(&draft_of(ctx, &drafts, draft_id)?) {
            return Ok(state.clone());
        }
        let mut props = Props::default();
        spread_into(ctx, &mut props, &drafts, "s.draftsById")?;
        if !plant::on("sui-deleted-draft-kept") {
            props.remove(&crate::js::to_property_key(draft_id)?);
        }
        let next_drafts = object(props);
        forget_draft_input(ctx, h, draft_id, false)?;
        let mut order = Vec::new();
        for id in iterate(&field(state, "draftOrder")?, "s.draftOrder")? {
            if !strict_equals(&id, draft_id) {
                order.push(id);
            }
        }
        let current = field(state, "currentDraftId")?;
        let next_id = if strict_equals(&current, draft_id) {
            order.first().cloned().unwrap_or(Value::Null)
        } else {
            current
        };
        let next_draft = if truthy(&next_id) {
            draft_of(ctx, &next_drafts, &next_id)?
        } else {
            Value::Null
        };
        let order = array(order);
        persist_drafts(ctx, h, &next_drafts, &order)?;
        let session = if truthy(&next_id) { Value::Null } else { field(state, "currentSessionId")? };
        let fresh = if truthy(&next_id) {
            to_new_session_draft_state(ctx, &next_draft)?
        } else {
            default_draft()
        };
        Ok(record(&[
            ("draftsById", next_drafts),
            ("draftOrder", order),
            ("currentDraftId", next_id),
            ("currentSessionId", session),
            ("newSessionDraft", fresh),
        ]))
    })
}

/// `getDraftPromotionText(value)`.
fn promotion_text(value: &Value) -> Value {
    match value {
        Value::String(raw) => text(string::trim(raw).to_vec()),
        _ => Value::str(""),
    }
}

/// `getDraftPromotionDirectory(draft, fallback)`.
fn promotion_directory(ctx: &mut Ctx<'_>, draft: &Value, fallback: &Value) -> Js {
    let bootstrap = opt_member(ctx, draft, "bootstrapPendingDirectory", "draft?.bootstrapPendingDirectory")?;
    let directory = or_else(bootstrap, || opt_member(ctx, draft, "directoryOverride", "draft?.directoryOverride"))?;
    Ok(normalize_path(&or_null(nullish_or(directory, fallback.clone()))))
}

/// `promoteDraftToSession({ draftId, sessionId, directoryHint, ... })`.
pub(super) fn promote_draft_to_session(ctx: &mut Ctx<'_>, h: &H, options: &Value) -> Js<()> {
    let read = |ctx: &mut Ctx<'_>, key: &str| ctx.member(options, key, "options");
    let draft_id = read(ctx, "draftId")?;
    let session = read(ctx, "sessionId")?;
    let hint = read(ctx, "directoryHint")?;
    let submitted = read(ctx, "submittedText")?;
    let text_at_submit = read(ctx, "draftTextAtSubmit")?;
    let revision = read(ctx, "draftAttachmentRevision")?;
    let candidates = read(ctx, "duplicateDraftCandidates")?;
    let expected = read(ctx, "expectedNavigationRevision")?;
    let state = ui(ctx, h)?;
    let previous = field(&state, "currentSessionId")?;
    let original = if truthy(&draft_id) {
        draft_of(ctx, &field(&state, "draftsById")?, &draft_id)?
    } else {
        Value::Null
    };
    let unedited = (!truthy(&original)
        || strict_equals(
            &ctx.member(&original, "text", "originalDraft.text")?,
            &nullish_or(text_at_submit, submitted.clone()),
        ))
        && (!truthy(&draft_id) || matches!(revision, Value::Undefined) || {
            let key = ctx.port("getDraftComposerTargetKey", std::slice::from_ref(&draft_id))?;
            strict_equals(&ctx.port("getAttachmentMutationRevision", &[key])?, &revision)
        });
    let selected_original = (matches!(expected, Value::Undefined) || strict_equals(&expected, &ctx.port("getRetentionNavigationRevision", &[])?))
        && (!truthy(&draft_id) || {
            let state = ui(ctx, h)?;
            strict_equals(&field(&state, "currentDraftId")?, &draft_id) || strict_equals(&previous, &session)
        })
        && unedited;
    let (complete_h, complete_draft) = (h.clone(), draft_id.clone());
    let complete: Native = Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
        let (h, draft_id) = (&complete_h, &complete_draft);
        let (submitted, hint, candidates) = (submitted.clone(), hint.clone(), candidates.clone());
        update(ctx, h, |ctx, state| {
            let drafts = field(state, "draftsById")?;
            let mut next_drafts = drafts.clone();
            let mut order = field(state, "draftOrder")?;
            let mut removed: Vec<Value> = Vec::new();
            let promoted = if truthy(draft_id) { draft_of(ctx, &drafts, draft_id)? } else { Value::Null };
            let promoted_text = promotion_text(&nullish_or(
                nullish_or(opt_member(ctx, &promoted, "text", "promotedDraft?.text")?, submitted),
                Value::Null,
            ));
            let promoted_directory = promotion_directory(ctx, &promoted, &or_null(hint))?;
            if truthy(draft_id) && unedited {
                removed.push(draft_id.clone());
            }
            let text_length = match &promoted_text {
                Value::String(units) => units.len(),
                _ => 0,
            };
            if selected_original && text_length > 0 && !plant::on("sui-duplicate-drafts-kept") {
                let entries = match &drafts {
                    Value::Object(object) => own_entries(object),
                    _ => Vec::new(),
                };
                for (key, draft) in entries {
                    let id = Value::String(key);
                    if strict_equals(&id, draft_id) {
                        continue;
                    }
                    let creation = store_state(ctx, "useSessionCreationStore")?;
                    let attempts = ctx.member(&creation, "attempts", "useSessionCreationStore.getState().attempts")?;
                    if truthy(&at(ctx, &attempts, &id, "attempts[id]")?) {
                        continue;
                    }
                    if truthy(&candidates) && !strict_equals(&at(ctx, &candidates, &id, "duplicateDraftCandidates[id]")?, &draft) {
                        continue;
                    }
                    if !strict_equals(&promotion_text(&ctx.member(&draft, "text", "draft.text")?), &promoted_text) {
                        continue;
                    }
                    if !strict_equals(&promotion_directory(ctx, &draft, &Value::Undefined)?, &promoted_directory) {
                        continue;
                    }
                    if !removed.iter().any(|known| strict_equals(known, &id)) {
                        removed.push(id);
                    }
                }
            }
            if !removed.is_empty() {
                let mut props = Props::default();
                spread_into(ctx, &mut props, &drafts, "s.draftsById")?;
                for id in &removed {
                    props.remove(&crate::js::to_property_key(id)?);
                    forget_draft_input(ctx, h, id, true)?;
                }
                next_drafts = object(props);
                let mut kept = Vec::new();
                for id in iterate(&order, "s.draftOrder")? {
                    if !removed.iter().any(|known| crate::js::same_value_zero(known, &id)) {
                        kept.push(id);
                    }
                }
                order = array(kept);
            }
            if selected_original {
                let storage = storage(ctx, h)?;
                ctx.port("clearLegacyNewDraftInput", &[storage])?;
            }
            persist_drafts(ctx, h, &next_drafts, &order)?;
            let mut members: Vec<(&str, Value)> = vec![("draftsById", next_drafts), ("draftOrder", order)];
            if selected_original {
                members.push(("error", Value::Null));
            }
            Ok(record(&members))
        })?;
        Ok(Value::Undefined)
    });
    if selected_original {
        let complete_promotion = hand(ctx, h, "completePromotion", complete)?;
        let navigation = record(&[("expectedNavigationRevision", expected), ("onApplied", complete_promotion)]);
        let hint = read(ctx, "directoryHint")?;
        call_own(ctx, h, "setCurrentSession", &[session, hint, navigation])?;
    } else {
        let state = ui(ctx, h)?;
        if !strict_equals(&field(&state, "currentDraftId")?, &draft_id) {
            complete(ctx, &[])?;
        }
    }
    Ok(())
}

/// The current draft, updated with these members and `updatedAt` (and written with the drafts), and the state with
/// it: `{ draftsById, newSessionDraft: { ...s.newSessionDraft, <fresh> } }`.
fn update_current_draft(ctx: &mut Ctx<'_>, h: &H, state: &Value, members: &[(&str, Value)], fresh: &[(&str, Value)]) -> Js {
    let current_id = field(state, "currentDraftId")?;
    let drafts = field(state, "draftsById")?;
    let current = if truthy(&current_id) {
        draft_of(ctx, &drafts, &current_id)?
    } else {
        Value::Null
    };
    let next_drafts = if truthy(&current) {
        let mut all: Vec<(&str, Value)> = members.to_vec();
        all.push(("updatedAt", ctx.date_now()?));
        let updated = with_members(ctx, &current, &all)?;
        let id = get(&updated, "id", "updatedDraft.id")?;
        let next = with_draft(ctx, &drafts, &id, updated)?;
        persist_drafts(ctx, h, &next, &field(state, "draftOrder")?)?;
        next
    } else {
        drafts
    };
    let draft = with_members(ctx, &field(state, "newSessionDraft")?, fresh)?;
    Ok(record(&[("draftsById", next_drafts), ("newSessionDraft", draft)]))
}

/// `setNewSessionDraftTarget(target)`.
pub(super) fn set_new_session_draft_target(ctx: &mut Ctx<'_>, h: &H, target: &Value) -> Js<()> {
    let mut next_directory = Value::Null;
    update(ctx, h, |ctx, state| {
        let fresh = field(state, "newSessionDraft")?;
        let given_directory = ctx.member(target, "directoryOverride", "target.directoryOverride")?;
        next_directory = normalize_path(&nullish_or(
            given_directory.clone(),
            get(&fresh, "directoryOverride", "s.newSessionDraft.directoryOverride")?,
        ));
        let current_id = field(state, "currentDraftId")?;
        let drafts = field(state, "draftsById")?;
        let current = if truthy(&current_id) {
            draft_of(ctx, &drafts, &current_id)?
        } else {
            Value::Null
        };
        let project = |ctx: &mut Ctx<'_>, base: &Value| -> Js {
            let given = ctx.member(target, "projectId", "target.projectId")?;
            or_else(given, || {
                let selected = ctx.member(target, "selectedProjectId", "target.selectedProjectId")?;
                or_else(selected, || get(base, "selectedProjectId", "selectedProjectId"))
            })
        };
        let updated = if truthy(&current) {
            let selected = project(ctx, &current)?;
            let directory = nullish_or(
                ctx.member(target, "directoryOverride", "target.directoryOverride")?,
                get(&current, "directoryOverride", "currentDraft.directoryOverride")?,
            );
            let now = ctx.date_now()?;
            with_members(
                ctx,
                &current,
                &[("selectedProjectId", selected), ("directoryOverride", directory), ("updatedAt", now)],
            )?
        } else {
            Value::Null
        };
        let next_drafts = if truthy(&updated) {
            let id = get(&updated, "id", "updatedDraft.id")?;
            with_draft(ctx, &drafts, &id, updated.clone())?
        } else {
            drafts
        };
        if truthy(&updated) {
            persist_drafts(ctx, h, &next_drafts, &field(state, "draftOrder")?)?;
        }
        let id = nullish_or(opt_member(ctx, &updated, "id", "updatedDraft?.id")?, get(&fresh, "id", "s.newSessionDraft.id")?);
        let selected = project(ctx, &fresh)?;
        let directory = nullish_or(
            ctx.member(target, "directoryOverride", "target.directoryOverride")?,
            get(&fresh, "directoryOverride", "s.newSessionDraft.directoryOverride")?,
        );
        let draft = with_members(ctx, &fresh, &[("id", id), ("selectedProjectId", selected), ("directoryOverride", directory)])?;
        Ok(record(&[("draftsById", next_drafts), ("newSessionDraft", draft)]))
    })?;
    activate_config_for_directory(ctx, &next_directory)?;
    Ok(())
}

/// `updateNewSessionDraftSendConfig(patch)`.
pub(super) fn update_new_session_draft_send_config(ctx: &mut Ctx<'_>, h: &H, patch: &Value) -> Js<()> {
    update(ctx, h, |ctx, state| {
        let fresh = field(state, "newSessionDraft")?;
        if !truthy(&opt_member(ctx, &fresh, "open", "s.newSessionDraft?.open")?) {
            return Ok(state.clone());
        }
        let current_id = field(state, "currentDraftId")?;
        let drafts = field(state, "draftsById")?;
        let current = if truthy(&current_id) {
            draft_of(ctx, &drafts, &current_id)?
        } else {
            Value::Null
        };
        let base = or_else(opt_member(ctx, &current, "sendConfig", "currentDraft?.sendConfig")?, || {
            get(&fresh, "sendConfig", "s.newSessionDraft.sendConfig")
        })?;
        let next_config = merge_draft_send_config(ctx, &base, patch)?;
        let updated = if truthy(&current) {
            let now = ctx.date_now()?;
            with_members(ctx, &current, &[("sendConfig", next_config.clone()), ("updatedAt", now)])?
        } else {
            Value::Null
        };
        let next_drafts = if truthy(&updated) {
            let id = get(&updated, "id", "updatedDraft.id")?;
            with_draft(ctx, &drafts, &id, updated.clone())?
        } else {
            drafts
        };
        if truthy(&updated) {
            persist_drafts(ctx, h, &next_drafts, &field(state, "draftOrder")?)?;
        }
        let draft = with_members(ctx, &fresh, &[("sendConfig", next_config)])?;
        Ok(record(&[("draftsById", next_drafts), ("newSessionDraft", draft)]))
    })
}

/// `setDraftPreserveDirectoryOverride(value)`.
pub(super) fn set_draft_preserve_directory_override(ctx: &mut Ctx<'_>, h: &H, value: &Value) -> Js<()> {
    update(ctx, h, |ctx, state| {
        let fresh = field(state, "newSessionDraft")?;
        if !truthy(&opt_member(ctx, &fresh, "open", "s.newSessionDraft?.open")?) {
            return Ok(state.clone());
        }
        update_current_draft(
            ctx,
            h,
            state,
            &[("preserveDirectoryOverride", value.clone())],
            &[("preserveDirectoryOverride", value.clone())],
        )
    })
}

/// `resolvePendingDraftWorktreeTarget(requestId, directory, options)`.
pub(super) fn resolve_pending_draft_worktree_target(ctx: &mut Ctx<'_>, h: &H, request: &Value, directory: &Value, options: &Value) -> Js<()> {
    let mut resolved: Option<(Value, Value)> = None;
    update(ctx, h, |ctx, state| {
        let drafts = field(state, "draftsById")?;
        let entries = match &drafts {
            Value::Object(object) => own_entries(object),
            _ => Vec::new(),
        };
        let mut found: Option<(Value, Value)> = None;
        for (key, draft) in entries {
            if strict_equals(&ctx.member(&draft, "pendingWorktreeRequestId", "draft.pendingWorktreeRequestId")?, request) {
                found = Some((Value::String(key), draft));
                break;
            }
        }
        let Some((draft_id, current)) = found else {
            return Ok(state.clone());
        };
        let has = |key: &str| has_own(options, key);
        let option = |ctx: &mut Ctx<'_>, key: &str| opt_member(ctx, options, key, "options?.key");
        let bootstrap = if has("bootstrapPendingDirectory") {
            normalize_path(&option(ctx, "bootstrapPendingDirectory")?)
        } else {
            normalize_path(&or_null(ctx.member(
                &current,
                "bootstrapPendingDirectory",
                "currentDraft.bootstrapPendingDirectory",
            )?))
        };
        let project = if has("projectId") {
            or_null(option(ctx, "projectId")?)
        } else {
            or_null(ctx.member(&current, "selectedProjectId", "currentDraft.selectedProjectId")?)
        };
        let preserve = if has("preserveDirectoryOverride") {
            Value::Bool(strict_equals(&option(ctx, "preserveDirectoryOverride")?, &Value::Bool(true)))
        } else {
            Value::Bool(true)
        };
        let branch = if has("targetBranchName") {
            or_null(option(ctx, "targetBranchName")?)
        } else {
            or_null(ctx.member(&current, "targetBranchName", "currentDraft.targetBranchName")?)
        };
        let failure = if has("targetPreparationError") {
            or_null(option(ctx, "targetPreparationError")?)
        } else {
            Value::Null
        };
        let now = ctx.date_now()?;
        let updated = with_members(
            ctx,
            &current,
            &[
                ("selectedProjectId", project),
                ("directoryOverride", normalize_path(directory)),
                ("pendingWorktreeRequestId", Value::Null),
                ("bootstrapPendingDirectory", bootstrap),
                ("preserveDirectoryOverride", preserve),
                ("targetBranchName", branch),
                ("targetPreparationError", failure),
                ("updatedAt", now),
            ],
        )?;
        let next_drafts = with_draft(ctx, &drafts, &draft_id, updated.clone())?;
        persist_drafts(ctx, h, &next_drafts, &field(state, "draftOrder")?)?;
        let fresh = field(state, "newSessionDraft")?;
        let current_draft =
            strict_equals(&field(state, "currentDraftId")?, &draft_id) && truthy(&opt_member(ctx, &fresh, "open", "s.newSessionDraft?.open")?) && {
                let expected = option(ctx, "expectedNavigationRevision")?;
                matches!(expected, Value::Undefined) || {
                    let expected = ctx.member(options, "expectedNavigationRevision", "options.expectedNavigationRevision")?;
                    strict_equals(&expected, &ctx.port("getRetentionNavigationRevision", &[])?)
                }
            };
        if current_draft {
            let project = or_null(get(&updated, "selectedProjectId", "updatedDraft.selectedProjectId")?);
            resolved = Some((draft_id.clone(), project));
        }
        let draft = if current_draft { to_new_session_draft_state(ctx, &updated)? } else { fresh };
        Ok(record(&[("draftsById", next_drafts), ("newSessionDraft", draft)]))
    })?;
    let Some((draft_id, project)) = resolved else {
        return Ok(());
    };
    persist_draft_target(ctx, h, project, normalize_path(directory))?;
    if !truthy(directory) {
        return Ok(());
    }
    let activation = activate_config_for_directory(ctx, directory)?;
    let later_h = h.clone();
    let restored = then(ctx, &activation, move |ctx, _| {
        restore_live_config(ctx, &later_h, &draft_id)?;
        Ok(Value::Undefined)
    })?;
    catch(ctx, &restored, |_, _| Ok(Value::Undefined))?;
    Ok(())
}

// ---------------------------------------------------------------- a session from an assistant message

/// `createLocalStarterId(prefix)`.
fn local_starter_id(ctx: &mut Ctx<'_>, prefix: &str) -> Js {
    let now = crate::js::to_number(&ctx.date_now()?);
    let random = crate::js::to_number(&ctx.draw("Math.random")?);
    let digits: Vec<u16> = number::to_string_radix(random, 36).encode_utf16().collect();
    let end = digits.len().min(9);
    let tail: &[u16] = if digits.len() > 2 { &digits[2..end] } else { &[] };
    let head = format!("local_starter_{prefix}_{}_", number::to_string_radix(now, 36));
    Ok(super::session_ui_store::concat(&[&s(&head), tail]))
}

/// `createSessionFromAssistantMessage(sourceMessageId)`.
pub(super) fn create_session_from_assistant_message(ctx: &mut Ctx<'_>, h: &H, source: Value) -> Js {
    let h = h.clone();
    let made = promise::async_call(ctx, move |ctx, task| {
        if !truthy(&source) {
            return Ok(Flow::Return(Value::Undefined));
        }
        let expected = ctx.port("getRetentionNavigationRevision", &[])?;
        let directory_state = ctx.port("getDirectoryState", &[])?;
        if !truthy(&directory_state) {
            return Ok(Flow::Return(Value::Undefined));
        }
        let messages = or_else(ctx.member(&directory_state, "message", "state.message")?, || Ok(object(Props::default())))?;
        let mut found: Option<(Value, Value)> = None;
        let entries = match &messages {
            Value::Object(object) if !matches!(object.borrow().kind, Kind::Port(_)) => own_entries(object),
            _ => return Err(ctx.refuse("Object.entries of a port object's messages".into())),
        };
        for (session, list) in entries {
            if let Some(message) = find_by(ctx, &list, "id", &source, "msgs.find")? {
                found = Some((Value::String(session), message));
                break;
            }
        }
        let Some((source_session, source_message)) = found else {
            return Ok(Flow::Return(Value::Undefined));
        };
        if !ctx.member(&source_message, "role", "sourceMessage.role")?.is_str("assistant") {
            return Ok(Flow::Return(Value::Undefined));
        }
        let parts = ctx.port("getSyncParts", std::slice::from_ref(&source))?;
        let plan_text = ctx.port("flattenAssistantTextParts", &[parts])?;
        let Value::String(units) = &plan_text else {
            return Err(ctx.refuse("assistantPlanText.trim() of a text that is no string".into()));
        };
        if string::trim(units).is_empty() {
            return Ok(Flow::Return(Value::Undefined));
        }
        let directory = resolve_session_directory(ctx, &h, &source_session)?;
        let created = ctx.port("createSessionRecord", &[Value::Undefined, or_null(directory.clone()), Value::Null])?;
        promise::await_value(ctx, task, created, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let session = outcome?;
            if !truthy(&session) {
                return Ok(Flow::Return(Value::Undefined));
            }
            let created_at = ctx.date_now()?;
            let session_id = ctx.member(&session, "id", "session.id")?;
            let message_id = local_starter_id(ctx, "msg")?;
            let part_id = local_starter_id(ctx, "prt")?;
            let starter = record(&[
                ("sessionId", session_id.clone()),
                ("sourceMessageId", source.clone()),
                ("messageId", message_id.clone()),
                ("partId", part_id.clone()),
                ("text", plan_text.clone()),
                ("createdAt", created_at.clone()),
                ("pendingContext", Value::Bool(true)),
            ]);
            let keyed = session_id.clone();
            update(ctx, &h, |_, state| {
                let next = copy_map(&field(state, "starterAssistantMessages")?, "state.starterAssistantMessages")?;
                map_set(&next, keyed, starter, "starterAssistantMessages")?;
                Ok(record(&[("starterAssistantMessages", next)]))
            })?;
            let target = or_else(directory.clone(), || {
                let own = ctx.member(&session, "directory", "session.directory")?;
                Ok(or_null(own))
            })?;
            inject_starter_message(ctx, &h, &session_id, &target, &source_message, &message_id, &part_id, &plan_text, &created_at)?;
            let navigation = record(&[("expectedNavigationRevision", expected.clone())]);
            call_own(ctx, &h, "setCurrentSession", &[session_id, directory.clone(), navigation])?;
            Ok(Flow::Return(Value::Undefined))
        })
    })?;
    Ok(Value::Object(made))
}

/// `injectStarterAssistantMessage({ ... })`.
#[allow(clippy::too_many_arguments)]
fn inject_starter_message(
    ctx: &mut Ctx<'_>,
    h: &H,
    session: &Value,
    directory: &Value,
    source_message: &Value,
    message_id: &Value,
    part_id: &Value,
    plan_text: &Value,
    created_at: &Value,
) -> Js<()> {
    let directory = if directory.is_nullish() {
        or_null(client_call(ctx, "getDirectory", &[])?)
    } else {
        directory.clone()
    };
    let directory = normalize_path(&directory);
    if !truthy(&directory) {
        return Ok(());
    }
    let time = record(&[("created", created_at.clone()), ("completed", created_at.clone())]);
    let message = with_members(
        ctx,
        source_message,
        &[
            ("id", message_id.clone()),
            ("sessionID", session.clone()),
            ("parentID", Value::str("")),
            ("role", Value::str("assistant")),
            ("time", time),
        ],
    )?;
    let part = record(&[
        ("id", part_id.clone()),
        ("sessionID", session.clone()),
        ("messageID", message_id.clone()),
        ("type", Value::str("text")),
        ("text", plan_text.clone()),
    ]);
    let stores = ctx.port("getSyncChildStores", &[])?;
    let store = call_member(
        ctx,
        &stores,
        "ensureChild",
        &[directory, record(&[("bootstrap", Value::Bool(false))])],
        "stores.ensureChild",
    )?;
    let (session, message_id, part_id) = (session.clone(), message_id.clone(), part_id.clone());
    let updater = hand(
        ctx,
        h,
        "",
        Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
            let state = super::arg(args, 0);
            let all = ctx.member(&state, "message", "state.message")?;
            let existing = or_else(at(ctx, &all, &session, "state.message[sessionId]")?, || Ok(array(Vec::new())))?;
            let has_message = find_by(ctx, &existing, "id", &message_id, "existingMessages.some")?.is_some();
            let next_messages = if has_message {
                existing.clone()
            } else {
                ctx.port("insertMessageChronologically", &[existing.clone(), message.clone()])?
            };
            let parts = ctx.member(&state, "part", "state.part")?;
            let existing_parts = at(ctx, &parts, &message_id, "state.part[messageId]")?;
            if strict_equals(&next_messages, &existing) && truthy(&existing_parts) {
                let length = ctx.member(&existing_parts, "length", "existingParts.length")?;
                let first = at(ctx, &existing_parts, &Value::Number(0.0), "existingParts[0]")?;
                if strict_equals(&length, &Value::Number(1.0)) && strict_equals(&opt_member(ctx, &first, "id", "existingParts[0]?.id")?, &part_id) {
                    return Ok(state);
                }
            }
            let message_value = if strict_equals(&next_messages, &existing) {
                ctx.member(&state, "message", "state.message")?
            } else {
                let all = ctx.member(&state, "message", "state.message")?;
                with_draft(ctx, &all, &session, next_messages)?
            };
            let part_value = if truthy(&existing_parts) {
                ctx.member(&state, "part", "state.part")?
            } else {
                let parts = ctx.member(&state, "part", "state.part")?;
                with_draft(ctx, &parts, &message_id, array(vec![part.clone()]))?
            };
            Ok(record(&[("message", message_value), ("part", part_value)]))
        }),
    )?;
    call_member(ctx, &store, "setState", &[updater], "store.setState")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_draft_is_closed_and_fresh_each_time() {
        let first = default_draft();
        let second = default_draft();
        assert!(!strict_equals(&first, &second));
        assert!(matches!(get(&first, "open", "draft.open"), Ok(Value::Bool(false))));
    }

    #[test]
    fn promotion_text_trims_strings_only() {
        assert!(promotion_text(&Value::str("  hi ")).is_str("hi"));
        assert!(promotion_text(&Value::Null).is_str(""));
    }
}
