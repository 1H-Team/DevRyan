//! `packages/ui/src/sync/input-store.ts` (family `input-store`, package C4): pending input text, synthetic parts,
//! restored inputs and attached files, a zustand store, and eleven module bindings beside it (the composer revisions,
//! the attachment cache and its generations, the persistence queues, the active target, the runtime principal).
//! `composer-target` is inlined (`isPersistableComposerTargetKey`).
//!
//! Ports: the storage principal (`getStoragePrincipal`, each call an effect answered from the recording) and the
//! attachment storage (`readComposerAttachmentsAtKey`, `writeComposerAttachmentsAtKey`,
//! `removeComposerAttachmentsAtKey`). What needs a promise is not reproduced yet and refuses (`unplaced`, never a
//! pass): the attachment persistence queue (a promise chain over the storage ports), the async actions
//! (`addAttachedFile`, `activateAttachedFilesTarget`, `waitForComposerAttachmentPersistenceForTests`) and what makes a
//! `File` with a clock and random id (`addRestoredAttachment`, `replaceRestoredAttachmentsForTarget` with a
//! persistable target). Every other path runs as ported: setting and consuming the pending input and synthetic parts,
//! restored inputs, the composer revisions, and the attachment actions while no persistable target is active.
//!
//! When the module loads it reads the storage principal (the TypeScript engine answers that read with the real
//! module, which outside a window gives `"anonymous"`); a replay seeds the recorded state before any case, so no
//! judged case sees the load's value.

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Value, add, strict_equals, to_number, to_string, truthy};
use crate::plant;

use super::store::{Callable, Core, StoreFamily, Unit, copy_map, map_delete, map_entries, map_get, map_has, map_set, map_size, new_map, read, record};

/// The module bindings beside the store.
pub struct InputStore {
    attachment_read_generation: Value,
    session_composer_revisions: Value,
    active_composer_session_id: Value,
    attachment_cache: Value,
    attachment_invalidation_generations: Value,
    attachment_mutation_revisions: Value,
    attachment_persistence_queues: Value,
    active_attachment_target_key: Value,
    attachment_target_activation: Value,
    attachment_persistence_warning_reported: Value,
    attachment_runtime_principal: Value,
}

const ATTACHMENT_CACHE_MAX_TARGETS: f64 = 40.0;
const ATTACHMENT_CACHE_MAX_BYTES: f64 = 100.0 * 1024.0 * 1024.0;

/// The actions, in the order the state literal makes them.
const ACTIONS: &[&str] = &[
    "setPendingInputText",
    "consumePendingInputText",
    "setPendingSyntheticParts",
    "consumePendingSyntheticParts",
    "addAttachedFile",
    "addRestoredAttachment",
    "removeAttachedFile",
    "setAttachedFiles",
    "clearAttachedFiles",
    "activateAttachedFilesTarget",
    "replaceAttachedFilesForTarget",
    "replaceRestoredAttachmentsForTarget",
    "mergeAttachedFilesForTarget",
    "removeAttachedFilesTarget",
    "clearAttachmentPersistenceError",
    "queueRestoredInput",
    "consumeRestoredInput",
];

fn arg(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Undefined)
}

fn plus_one(value: &Value) -> Js {
    add(value, &Value::Number(1.0))
}

/// composer-target.ts `isPersistableComposerTargetKey`:
/// `Boolean(targetKey && targetKey !== "none" && /^(?:session|draft):.+/.test(targetKey))`.
fn is_persistable(target: &Value) -> Js<bool> {
    if !truthy(target) || target.is_str("none") {
        return Ok(false);
    }
    let text = to_string(target)?;
    let rest = if text.starts_with(&"session:".encode_utf16().collect::<Vec<u16>>()) {
        &text[8..]
    } else if text.starts_with(&"draft:".encode_utf16().collect::<Vec<u16>>()) {
        &text[6..]
    } else {
        return Ok(false);
    };
    // `.` matches any unit but a line terminator.
    Ok(rest.first().is_some_and(|unit| !matches!(unit, 0x0a | 0x0d | 0x2028 | 0x2029)))
}

impl StoreFamily for InputStore {
    const STORE: &'static str = "useInputStore";
    const EXPORTS: &'static [&'static str] = &[
        "getAttachmentMutationRevision",
        "getSessionComposerRevision",
        "markSessionComposerEdited",
        "setActiveComposerSession",
        "waitForComposerAttachmentPersistenceForTests",
        "resetComposerAttachmentRuntimeForTests",
    ];
    const BINDINGS: &'static [&'static str] = &[
        "attachmentReadGeneration",
        "sessionComposerRevisions",
        "activeComposerSessionId",
        "attachmentCache",
        "attachmentInvalidationGenerations",
        "attachmentMutationRevisions",
        "attachmentPersistenceQueues",
        "activeAttachmentTargetKey",
        "attachmentTargetActivation",
        "attachmentPersistenceWarningReported",
        "attachmentRuntimePrincipal",
    ];
    const LET_BINDINGS: &'static [&'static str] = &[
        "attachmentReadGeneration",
        "activeComposerSessionId",
        "activeAttachmentTargetKey",
        "attachmentTargetActivation",
        "attachmentPersistenceWarningReported",
        "attachmentRuntimePrincipal",
    ];

    fn load(core: &mut Core) -> Self {
        let mut members: Vec<(&str, Value)> = vec![
            ("pendingInputText", Value::Null),
            ("pendingInputMode", Value::str("replace")),
            ("pendingInputPayload", Value::Null),
            ("pendingSyntheticParts", Value::Null),
            ("attachedFiles", Value::Object(Obj::array(Vec::new()))),
            ("activeAttachmentTargetKey", Value::Null),
            ("activeAttachmentsHydrated", Value::Bool(true)),
            ("attachmentPersistenceError", Value::Null),
            ("pendingRestoredInputs", new_map()),
        ];
        for name in ACTIONS {
            members.push((name, core.action(name, name)));
        }
        core.init(record(&members));
        InputStore {
            attachment_read_generation: Value::Number(0.0),
            session_composer_revisions: new_map(),
            active_composer_session_id: Value::Null,
            attachment_cache: new_map(),
            attachment_invalidation_generations: new_map(),
            attachment_mutation_revisions: new_map(),
            attachment_persistence_queues: new_map(),
            active_attachment_target_key: Value::Null,
            attachment_target_activation: Value::Number(0.0),
            attachment_persistence_warning_reported: Value::Bool(false),
            attachment_runtime_principal: Value::str("anonymous"),
        }
    }

    fn bindings(&self) -> Vec<Value> {
        vec![
            self.attachment_read_generation.clone(),
            self.session_composer_revisions.clone(),
            self.active_composer_session_id.clone(),
            self.attachment_cache.clone(),
            self.attachment_invalidation_generations.clone(),
            self.attachment_mutation_revisions.clone(),
            self.attachment_persistence_queues.clone(),
            self.active_attachment_target_key.clone(),
            self.attachment_target_activation.clone(),
            self.attachment_persistence_warning_reported.clone(),
            self.attachment_runtime_principal.clone(),
        ]
    }

    fn assign(&mut self, name: &str, value: Value) {
        match name {
            "attachmentReadGeneration" => self.attachment_read_generation = value,
            "activeComposerSessionId" => self.active_composer_session_id = value,
            "activeAttachmentTargetKey" => self.active_attachment_target_key = value,
            "attachmentTargetActivation" => self.attachment_target_activation = value,
            "attachmentPersistenceWarningReported" => self.attachment_persistence_warning_reported = value,
            "attachmentRuntimePrincipal" => self.attachment_runtime_principal = value,
            _ => {}
        }
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        match callable {
            Callable::Action(path) => action(unit, ctx, path, args),
            Callable::Export(name) => export(unit, ctx, name, args),
            _ => Ok(Value::Undefined),
        }
    }
}

/// What needs a promise: refused (the case halts `unplaced`).
fn not_yet(ctx: &mut Ctx<'_>, what: &str) -> Js {
    Err(ctx.refuse(format!("{what}, which the Rust runner does not settle yet (a promise)")))
}

/// `getStoragePrincipal()`: a port call.
fn storage_principal(ctx: &mut Ctx<'_>) -> Js {
    ctx.port("getStoragePrincipal", &[])
}

/// `useInputStore.setState({...})` with a partial of these members.
fn set(unit: &mut Unit<InputStore>, ctx: &mut Ctx<'_>, members: &[(&str, Value)]) -> Js<()> {
    unit.core.set(ctx, record(members), &Value::Undefined)
}

/// `ensureAttachmentRuntimePrincipal()`.
fn ensure_principal(unit: &mut Unit<InputStore>, ctx: &mut Ctx<'_>) -> Js {
    let principal = storage_principal(ctx)?;
    if strict_equals(&principal, &unit.family.attachment_runtime_principal) || plant::on("input-principal-change-ignored") {
        return Ok(principal);
    }
    let module = &mut unit.family;
    module.attachment_runtime_principal = principal.clone();
    module.active_attachment_target_key = Value::Null;
    module.attachment_target_activation = plus_one(&module.attachment_target_activation)?;
    module.attachment_read_generation = plus_one(&module.attachment_read_generation)?;
    clear_map(&module.attachment_cache);
    clear_map(&module.attachment_invalidation_generations);
    clear_map(&module.attachment_mutation_revisions);
    module.attachment_persistence_warning_reported = Value::Bool(false);
    set(
        unit,
        ctx,
        &[
            ("activeAttachmentTargetKey", Value::Null),
            ("activeAttachmentsHydrated", Value::Bool(true)),
            ("attachmentPersistenceError", Value::Null),
            ("attachedFiles", Value::Object(Obj::array(Vec::new()))),
        ],
    )?;
    Ok(principal)
}

/// `map.clear()` on one of the module's own Maps.
fn clear_map(map: &Value) {
    if let Value::Object(object) = map
        && let Kind::Map(entries) = &mut object.borrow_mut().kind
    {
        entries.clear();
    }
}

/// `getSessionComposerRevision(sessionId)`.
fn composer_revision(module: &InputStore, session: &Value) -> Js {
    let revision = map_get(&module.session_composer_revisions, session, "sessionComposerRevisions")?;
    Ok(if revision.is_nullish() { Value::Number(0.0) } else { revision })
}

/// `markSessionComposerEdited(sessionId)`.
fn mark_composer_edited(module: &InputStore, session: &Value) -> Js {
    let revision = plus_one(&composer_revision(module, session)?)?;
    map_set(
        &module.session_composer_revisions,
        session.clone(),
        revision.clone(),
        "sessionComposerRevisions",
    )?;
    Ok(revision)
}

/// `claimActiveComposerEdit()`.
fn claim_active_edit(module: &InputStore) -> Js<()> {
    if truthy(&module.active_composer_session_id) && !plant::on("input-active-edit-unclaimed") {
        mark_composer_edited(module, &module.active_composer_session_id.clone())?;
    }
    Ok(())
}

/// `trimAttachmentCache()`.
fn trim_cache(module: &InputStore) -> Js<()> {
    let cache = &module.attachment_cache;
    let mut total = Value::Number(0.0);
    for (_, entry) in map_entries(cache, "attachmentCache")? {
        total = add(&total, &read(&entry, "bytes", "entry.bytes")?)?;
    }
    let within = |total: &Value| -> Js<bool> {
        Ok(map_size(cache, "attachmentCache")? as f64 <= ATTACHMENT_CACHE_MAX_TARGETS && to_number(total) <= ATTACHMENT_CACHE_MAX_BYTES)
    };
    if within(&total)? {
        return Ok(());
    }
    for (key, entry) in map_entries(cache, "attachmentCache")? {
        if within(&total)? {
            break;
        }
        if strict_equals(&key, &module.active_attachment_target_key) || map_has(&module.attachment_persistence_queues, &key, "attachmentPersistenceQueues")? {
            continue;
        }
        map_delete(cache, &key, "attachmentCache")?;
        total = Value::Number(to_number(&total) - to_number(&read(&entry, "bytes", "entry.bytes")?));
    }
    Ok(())
}

fn action(unit: &mut Unit<InputStore>, ctx: &mut Ctx<'_>, path: &str, args: &[Value]) -> Js {
    let (a, b, c) = (arg(args, 0), arg(args, 1), arg(args, 2));
    let undefined = Ok(Value::Undefined);
    match path {
        "setPendingInputText" => {
            let mode = if matches!(b, Value::Undefined) { Value::str("replace") } else { b };
            let payload = if matches!(a, Value::Null) {
                Value::Null
            } else {
                let mut props = crate::js::Props::default();
                props.set(crate::js::s("text"), a.clone());
                props.set(crate::js::s("mode"), mode.clone());
                crate::js::spread_into(&mut props, &c);
                Value::Object(Obj::new(Kind::Object(crate::js::Proto::Object), props))
            };
            set(
                unit,
                ctx,
                &[("pendingInputText", a), ("pendingInputMode", mode), ("pendingInputPayload", payload)],
            )?;
            undefined
        }
        "consumePendingInputText" => {
            let state = unit.core.state();
            let text = read(&state, "pendingInputText", "get().pendingInputText")?;
            let mode = read(&state, "pendingInputMode", "get().pendingInputMode")?;
            let payload = read(&state, "pendingInputPayload", "get().pendingInputPayload")?;
            if matches!(text, Value::Null) {
                return Ok(Value::Null);
            }
            set(
                unit,
                ctx,
                &[
                    ("pendingInputText", Value::Null),
                    ("pendingInputMode", Value::str("replace")),
                    ("pendingInputPayload", Value::Null),
                ],
            )?;
            Ok(if payload.is_nullish() {
                record(&[("text", text), ("mode", mode)])
            } else {
                payload
            })
        }
        "setPendingSyntheticParts" => {
            set(unit, ctx, &[("pendingSyntheticParts", a)])?;
            undefined
        }
        "consumePendingSyntheticParts" => {
            let parts = read(&unit.core.state(), "pendingSyntheticParts", "get().pendingSyntheticParts")?;
            if !matches!(parts, Value::Null) {
                set(unit, ctx, &[("pendingSyntheticParts", Value::Null)])?;
            }
            Ok(parts)
        }
        "addAttachedFile" => not_yet(ctx, "addAttachedFile (an async action reading a File)"),
        "addRestoredAttachment" => not_yet(ctx, "addRestoredAttachment (a File made with a clock and random id, persisted)"),
        "removeAttachedFile" => {
            ensure_principal(unit, ctx)?;
            claim_active_edit(&unit.family)?;
            let current = read(&unit.core.state(), "attachedFiles", "get().attachedFiles")?;
            let mut kept = Vec::new();
            for file in crate::js::iterate(&current, "get().attachedFiles.filter")? {
                if !strict_equals(&read(&file, "id", "file.id")?, &a) {
                    kept.push(file);
                }
            }
            let files = Value::Object(Obj::array(kept));
            // With an active target the files are persisted (a promise chain): not reproduced yet.
            if truthy(&unit.family.active_attachment_target_key) {
                return not_yet(ctx, "removeAttachedFile with an active target (attachment persistence)");
            }
            set(unit, ctx, &[("attachedFiles", files), ("activeAttachmentsHydrated", Value::Bool(true))])?;
            trim_cache(&unit.family)?;
            undefined
        }
        "setAttachedFiles" | "clearAttachedFiles" => {
            ensure_principal(unit, ctx)?;
            claim_active_edit(&unit.family)?;
            let files = if path == "setAttachedFiles" {
                a
            } else {
                Value::Object(Obj::array(Vec::new()))
            };
            if truthy(&unit.family.active_attachment_target_key) {
                return not_yet(ctx, &format!("{path} with an active target (attachment persistence)"));
            }
            if !plant::on("input-read-generation-kept") {
                unit.family.attachment_read_generation = plus_one(&unit.family.attachment_read_generation)?;
            }
            set(unit, ctx, &[("attachedFiles", files), ("activeAttachmentsHydrated", Value::Bool(true))])?;
            trim_cache(&unit.family)?;
            undefined
        }
        "activateAttachedFilesTarget" => not_yet(ctx, "activateAttachedFilesTarget (an async action)"),
        "replaceAttachedFilesForTarget" | "mergeAttachedFilesForTarget" | "removeAttachedFilesTarget" => {
            ensure_principal(unit, ctx)?;
            if !is_persistable(&a)? {
                return undefined;
            }
            not_yet(ctx, &format!("{path} for a persistable target (attachment persistence)"))
        }
        "replaceRestoredAttachmentsForTarget" => {
            if !is_persistable(&a)? {
                return undefined;
            }
            not_yet(
                ctx,
                "replaceRestoredAttachmentsForTarget for a persistable target (Files made with a clock and random ids)",
            )
        }
        "clearAttachmentPersistenceError" => {
            set(unit, ctx, &[("attachmentPersistenceError", Value::Null)])?;
            undefined
        }
        "queueRestoredInput" => {
            unit.core.update(ctx, |state| {
                let inputs = copy_map(
                    &read(state, "pendingRestoredInputs", "state.pendingRestoredInputs")?,
                    "state.pendingRestoredInputs",
                )?;
                let key = if plant::on("input-restored-keyed-by-text") {
                    read(&a, "text", "input.text")?
                } else {
                    read(&a, "sessionId", "input.sessionId")?
                };
                map_set(&inputs, key, a.clone(), "pendingRestoredInputs")?;
                Ok(record(&[("pendingRestoredInputs", inputs)]))
            })?;
            undefined
        }
        "consumeRestoredInput" => {
            let inputs = read(&unit.core.state(), "pendingRestoredInputs", "get().pendingRestoredInputs")?;
            let pending = map_get(&inputs, &a, "get().pendingRestoredInputs")?;
            if !truthy(&pending) {
                return Ok(Value::Null);
            }
            if !plant::on("input-restored-not-consumed") {
                unit.core.update(ctx, |state| {
                    let inputs = read(state, "pendingRestoredInputs", "state.pendingRestoredInputs")?;
                    if !map_has(&inputs, &a, "state.pendingRestoredInputs")? {
                        return Ok(state.clone());
                    }
                    let next = copy_map(&inputs, "state.pendingRestoredInputs")?;
                    map_delete(&next, &a, "pendingRestoredInputs")?;
                    Ok(record(&[("pendingRestoredInputs", next)]))
                })?;
            }
            let expected = read(&pending, "expectedComposerRevision", "pending.expectedComposerRevision")?;
            Ok(if strict_equals(&expected, &b) || plant::on("input-restored-revision-unchecked") {
                pending
            } else {
                Value::Null
            })
        }
        _ => undefined,
    }
}

fn export(unit: &mut Unit<InputStore>, ctx: &mut Ctx<'_>, name: &str, args: &[Value]) -> Js {
    let a = arg(args, 0);
    let module = &mut unit.family;
    match name {
        "getAttachmentMutationRevision" => {
            let revision = map_get(&module.attachment_mutation_revisions, &a, "attachmentMutationRevisions")?;
            Ok(if revision.is_nullish() { Value::Number(0.0) } else { revision })
        }
        "getSessionComposerRevision" => composer_revision(module, &a),
        "markSessionComposerEdited" => {
            if plant::on("input-composer-edit-not-counted") {
                return composer_revision(module, &a);
            }
            mark_composer_edited(module, &a)
        }
        "setActiveComposerSession" => {
            module.active_composer_session_id = a;
            Ok(Value::Undefined)
        }
        "waitForComposerAttachmentPersistenceForTests" => not_yet(ctx, "waitForComposerAttachmentPersistenceForTests (an async export)"),
        "resetComposerAttachmentRuntimeForTests" => {
            module.active_attachment_target_key = Value::Null;
            module.active_composer_session_id = Value::Null;
            module.attachment_target_activation = plus_one(&module.attachment_target_activation)?;
            module.attachment_read_generation = plus_one(&module.attachment_read_generation)?;
            clear_map(&module.attachment_cache);
            clear_map(&module.attachment_invalidation_generations);
            clear_map(&module.attachment_mutation_revisions);
            module.attachment_persistence_warning_reported = Value::Bool(false);
            module.attachment_runtime_principal = storage_principal(ctx)?;
            let hydrated = Value::Bool(!plant::on("input-reset-not-hydrated"));
            set(
                unit,
                ctx,
                &[
                    ("activeAttachmentTargetKey", Value::Null),
                    ("activeAttachmentsHydrated", hydrated),
                    ("attachmentPersistenceError", Value::Null),
                    ("attachedFiles", Value::Object(Obj::array(Vec::new()))),
                ],
            )?;
            Ok(Value::Undefined)
        }
        _ => Ok(Value::Undefined),
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<InputStore>::load())
}
