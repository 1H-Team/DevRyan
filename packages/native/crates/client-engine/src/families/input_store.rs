//! `packages/ui/src/sync/input-store.ts` (family `input-store`, package C4): pending input text, synthetic parts,
//! restored inputs and attached files, a zustand store, and eleven module bindings beside it (the composer revisions,
//! the attachment cache and its generations, the persistence queues, the active target, the runtime principal).
//! `composer-target` is inlined (`isPersistableComposerTargetKey`), and so is composer-attachment-storage's
//! `getPersistedComposerAttachmentKey` (its `getStoragePrincipal` call is this family's port).
//!
//! Ports: the storage principal (`getStoragePrincipal`, each call an effect answered from the recording) and the
//! attachment storage (`readComposerAttachmentsAtKey`, `writeComposerAttachmentsAtKey`,
//! `removeComposerAttachmentsAtKey`). The attachment persistence queue (package C34) runs as ported: per target,
//! `(queue ?? Promise.resolve()).catch(() => {}).then(operation).catch(onError).finally(cleanup)`, its `.finally` an
//! engine-dependent site (`input-store.enqueueAttachmentPersistence`, decision CD6: the derived promise is the queue
//! entry `waitForComposerAttachmentPersistenceForTests` awaits through `Promise.all`), so the unit is shared with its
//! promise jobs. `activateAttachedFilesTarget` (an async action awaiting the stored attachments) and
//! `waitForComposerAttachmentPersistenceForTests` run as ported too. What makes a `File` with a clock and random id, or
//! reads one through a `FileReader`, is not reproduced and refuses (`unplaced`, never a pass): `addAttachedFile`,
//! `addRestoredAttachment` and `replaceRestoredAttachmentsForTarget` with a persistable target.
//!
//! When the module loads it reads the storage principal (the TypeScript engine answers that read with the real
//! module, which outside a window gives `"anonymous"`); a replay seeds the recorded state before any case, so no
//! judged case sees the load's value.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Value, add, is_finite_number, math_max, strict_equals, to_number, to_string, truthy};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::projects_store::encode_uri_component;
use super::store::{
    Callable, Core, Handle, Shared, StoreFamily, Unit, copy_map, map_delete, map_entries, map_get, map_has, map_set, map_size, new_map, new_set, read, record,
    set_add, set_has, with_unit,
};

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
    /// The shared unit, for the persistence queue's promise jobs.
    handle: Handle<InputStore>,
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
            handle: Handle::new(),
        }
    }

    fn bind(&mut self, handle: Handle<Self>) {
        self.handle = handle;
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

/// What is not reproduced (a `File` made with a clock and random id, or read through a `FileReader`): refused (the case
/// halts `unplaced`).
fn not_yet(ctx: &mut Ctx<'_>, what: &str) -> Js {
    Err(ctx.refuse(format!("{what}, which the Rust runner does not reproduce")))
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

/// `attachmentBytes(files)`: `files.reduce((total, file) => total + Math.max(0, Number.isFinite(file.size) ? file.size : 0), 0)`.
fn attachment_bytes(files: &Value) -> Js {
    let mut total = Value::Number(0.0);
    for file in crate::js::iterate(files, "files.reduce")? {
        let size = read(&file, "size", "file.size")?;
        let size = if is_finite_number(&size) { to_number(&size) } else { 0.0 };
        total = add(&total, &Value::Number(math_max(0.0, size)))?;
    }
    Ok(total)
}

/// `touchAttachmentCache(targetKey, files)`.
fn touch_cache(module: &InputStore, key: &Value, files: &Value) -> Js<()> {
    map_delete(&module.attachment_cache, key, "attachmentCache")?;
    if plant::on("input-cache-untouched") {
        return Ok(());
    }
    let copy = Value::Object(Obj::array(crate::js::iterate(files, "[...files]")?));
    let entry = record(&[("files", copy), ("bytes", attachment_bytes(files)?)]);
    map_set(&module.attachment_cache, key.clone(), entry, "attachmentCache")
}

/// `invalidatePendingAttachmentReads(targetKey)`.
fn invalidate_reads(module: &InputStore, key: &Value) -> Js<()> {
    if plant::on("input-reads-not-invalidated") {
        return Ok(());
    }
    let generation = map_get(&module.attachment_invalidation_generations, key, "attachmentInvalidationGenerations")?;
    let generation = if generation.is_nullish() { Value::Number(0.0) } else { generation };
    map_set(
        &module.attachment_invalidation_generations,
        key.clone(),
        plus_one(&generation)?,
        "attachmentInvalidationGenerations",
    )
}

/// `getAttachmentMutationRevision(targetKey)`.
fn mutation_revision(module: &InputStore, key: &Value) -> Js {
    let revision = map_get(&module.attachment_mutation_revisions, key, "attachmentMutationRevisions")?;
    Ok(if revision.is_nullish() { Value::Number(0.0) } else { revision })
}

/// `markAttachmentMutation(targetKey)`.
fn mark_mutation(module: &InputStore, key: &Value) -> Js<()> {
    if plant::on("input-mutation-unmarked") {
        return Ok(());
    }
    let revision = plus_one(&mutation_revision(module, key)?)?;
    map_set(&module.attachment_mutation_revisions, key.clone(), revision, "attachmentMutationRevisions")
}

/// composer-attachment-storage's `getPersistedComposerAttachmentKey(targetKey)`:
/// `${encodeURIComponent(getStoragePrincipal())}:${targetKey}` (inlined; its principal read is this family's port).
fn persisted_key(ctx: &mut Ctx<'_>, key: &Value) -> Js {
    let principal = storage_principal(ctx)?;
    let mut text = encode_uri_component(&principal)?.to_vec();
    text.push(u16::from(b':'));
    text.extend_from_slice(&to_string(key)?);
    Ok(Value::String(text.into()))
}

/// `error instanceof Error ? error.message : fallback`.
fn error_message(ctx: &mut Ctx<'_>, error: &Value, fallback: &str) -> Js {
    match error {
        Value::Object(object) if matches!(object.borrow().kind, Kind::Error { .. }) => read(error, "message", "error.message"),
        Value::Object(object) if matches!(object.borrow().kind, Kind::Port(_)) => Err(ctx.refuse("instanceof Error of a port object".into())),
        _ => Ok(Value::str(fallback)),
    }
}

/// `reportAttachmentPersistenceError(message, (next) => set({ attachmentPersistenceError: next }))`.
fn report_error(unit: &mut Unit<InputStore>, ctx: &mut Ctx<'_>, message: Value) -> Js<()> {
    if truthy(&unit.family.attachment_persistence_warning_reported) && !plant::on("input-error-reported-again") {
        return Ok(());
    }
    unit.family.attachment_persistence_warning_reported = Value::Bool(true);
    set(unit, ctx, &[("attachmentPersistenceError", message)])
}

/// What a queued persistence does: `writeComposerAttachmentsAtKey(storageKey, files)` or
/// `removeComposerAttachmentsAtKey(storageKey)`.
enum Operation {
    Write(Value, Value),
    Remove(Value),
}

/// `enqueueAttachmentPersistence(targetKey, operation, onError)`, `onError` being the actions' own
/// `(message) => reportAttachmentPersistenceError(message, (next) => set({ attachmentPersistenceError: next }))`.
fn enqueue(unit: &mut Unit<InputStore>, ctx: &mut Ctx<'_>, key: &Value, operation: Operation) -> Js<()> {
    let queues = unit.family.attachment_persistence_queues.clone();
    let queued = map_get(&queues, key, "attachmentPersistenceQueues")?;
    let previous = if queued.is_nullish() || plant::on("input-queue-not-chained") {
        promise::promise_resolve(ctx, Value::Undefined)?
    } else {
        match promise::as_promise(&queued) {
            Some(previous) => previous,
            None => return Err(ctx.refuse("a persistence queue entry that is no promise".into())),
        }
    };
    let caught = promise::catch(ctx.jobs(), &previous, Box::new(|_: &mut Ctx<'_>, _: Value| Ok(Value::Undefined)));
    let ran = promise::then(
        ctx.jobs(),
        &caught,
        Some(Box::new(move |ctx: &mut Ctx<'_>, _: Value| match operation {
            Operation::Write(storage_key, files) => ctx.port("writeComposerAttachmentsAtKey", &[storage_key, files]),
            Operation::Remove(storage_key) => ctx.port("removeComposerAttachmentsAtKey", &[storage_key]),
        })),
        None,
    );
    let handle = unit.family.handle.clone();
    let failed = promise::catch(
        ctx.jobs(),
        &ran,
        Box::new(move |ctx: &mut Ctx<'_>, error: Value| {
            let message = error_message(ctx, &error, "Failed to persist composer attachments")?;
            with_unit(ctx, &handle, |unit, ctx| report_error(unit, ctx, message))?;
            Ok(Value::Undefined)
        }),
    );
    let next: Rc<RefCell<Option<Obj>>> = Rc::default();
    let (handle, target, own) = (unit.family.handle.clone(), key.clone(), next.clone());
    let derived = promise::finally_by_engine(
        ctx.jobs(),
        &failed,
        Rc::new(move |ctx: &mut Ctx<'_>| {
            let own = own.borrow().clone().map_or(Value::Undefined, Value::Object);
            with_unit(ctx, &handle, |unit, _| {
                let queues = &unit.family.attachment_persistence_queues;
                if strict_equals(&map_get(queues, &target, "attachmentPersistenceQueues")?, &own) && !plant::on("input-queue-kept") {
                    map_delete(queues, &target, "attachmentPersistenceQueues")?;
                    trim_cache(&unit.family)?;
                }
                Ok(())
            })?;
            Ok(Value::Undefined)
        }),
        "input-store.enqueueAttachmentPersistence",
    );
    *next.borrow_mut() = Some(derived.clone());
    map_set(&queues, key.clone(), Value::Object(derived), "attachmentPersistenceQueues")
}

/// `persistTargetAttachments(targetKey, files, onError)`.
fn persist_target(unit: &mut Unit<InputStore>, ctx: &mut Ctx<'_>, key: &Value, files: &Value) -> Js<()> {
    let storage_key = persisted_key(ctx, key)?;
    enqueue(unit, ctx, key, Operation::Write(storage_key, files.clone()))
}

/// `removeTargetAttachments(targetKey, onError)`.
fn remove_target(unit: &mut Unit<InputStore>, ctx: &mut Ctx<'_>, key: &Value) -> Js<()> {
    let storage_key = persisted_key(ctx, key)?;
    enqueue(unit, ctx, key, Operation::Remove(storage_key))
}

/// The persisting branch shared by `removeAttachedFile`, `setAttachedFiles` and `clearAttachedFiles` with an active
/// target: invalidate, mark, touch the cache and persist (`clear` removes instead).
fn persist_active(unit: &mut Unit<InputStore>, ctx: &mut Ctx<'_>, key: &Value, files: &Value, remove: bool) -> Js<()> {
    invalidate_reads(&unit.family, key)?;
    mark_mutation(&unit.family, key)?;
    touch_cache(&unit.family, key, files)?;
    if remove {
        remove_target(unit, ctx, key)
    } else {
        persist_target(unit, ctx, key, files)
    }
}

/// `activateAttachedFilesTarget(targetKey)`: an async action.
fn activate_target(unit: &mut Unit<InputStore>, ctx: &mut Ctx<'_>, target: &Value) -> Js {
    let task = promise::async_call(ctx, |ctx, task| {
        let principal = ensure_principal(unit, ctx)?;
        let normalized = if is_persistable(target)? { target.clone() } else { Value::Null };
        unit.family.active_attachment_target_key = normalized.clone();
        unit.family.attachment_target_activation = plus_one(&unit.family.attachment_target_activation)?;
        let activation = unit.family.attachment_target_activation.clone();
        if !truthy(&normalized) {
            unit.family.attachment_read_generation = plus_one(&unit.family.attachment_read_generation)?;
            set(
                unit,
                ctx,
                &[
                    ("activeAttachmentTargetKey", Value::Null),
                    ("activeAttachmentsHydrated", Value::Bool(true)),
                    ("attachedFiles", Value::Object(Obj::array(Vec::new()))),
                ],
            )?;
            return Ok(Flow::Return(Value::Undefined));
        }
        let cached = map_get(&unit.family.attachment_cache, &normalized, "attachmentCache")?;
        if truthy(&cached) && !plant::on("input-cache-ignored") {
            let files = read(&cached, "files", "cached.files")?;
            touch_cache(&unit.family, &normalized, &files)?;
            set(
                unit,
                ctx,
                &[
                    ("activeAttachmentTargetKey", normalized.clone()),
                    ("activeAttachmentsHydrated", Value::Bool(true)),
                    ("attachedFiles", files),
                ],
            )?;
            trim_cache(&unit.family)?;
            return Ok(Flow::Return(Value::Undefined));
        }
        let revision = mutation_revision(&unit.family, &normalized)?;
        set(
            unit,
            ctx,
            &[
                ("activeAttachmentTargetKey", normalized.clone()),
                ("activeAttachmentsHydrated", Value::Bool(false)),
                ("attachedFiles", Value::Object(Obj::array(Vec::new()))),
            ],
        )?;
        let handle = unit.family.handle.clone();
        // try { const files = await readComposerAttachmentsAtKey(getPersistedComposerAttachmentKey(key)) ... }
        let read_files = persisted_key(ctx, &normalized).and_then(|storage_key| ctx.port("readComposerAttachmentsAtKey", &[storage_key]));
        let read_files = match read_files {
            Ok(answer) => answer,
            Err(thrown) if ctx.halted() => return Err(thrown),
            Err(thrown) => return restore_failed(ctx, &handle, thrown, &activation, &normalized).map(|_| Flow::Return(Value::Undefined)),
        };
        promise::await_value(ctx, task, read_files, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let files = match outcome {
                Ok(files) => files,
                Err(thrown) => return restore_failed(ctx, &handle, thrown, &activation, &normalized).map(|_| Flow::Return(Value::Undefined)),
            };
            let current = match storage_principal(ctx) {
                Ok(current) => current,
                Err(thrown) if ctx.halted() => return Err(thrown),
                Err(thrown) => return restore_failed(ctx, &handle, thrown, &activation, &normalized).map(|_| Flow::Return(Value::Undefined)),
            };
            if !strict_equals(&principal, &current) {
                return Ok(Flow::Return(Value::Undefined));
            }
            with_unit(ctx, &handle, |unit, ctx| {
                if !strict_equals(&revision, &mutation_revision(&unit.family, &normalized)?) && !plant::on("input-restore-revision-unchecked") {
                    return Ok(());
                }
                touch_cache(&unit.family, &normalized, &files)?;
                if strict_equals(&activation, &unit.family.attachment_target_activation)
                    && strict_equals(&unit.family.active_attachment_target_key, &normalized)
                {
                    set(unit, ctx, &[("attachedFiles", files.clone()), ("activeAttachmentsHydrated", Value::Bool(true))])?;
                }
                trim_cache(&unit.family)
            })?;
            Ok(Flow::Return(Value::Undefined))
        })
    })?;
    Ok(Value::Object(task))
}

/// `activateAttachedFilesTarget`'s `catch (error)`: reported when the activation is still the current one.
fn restore_failed(ctx: &mut Ctx<'_>, handle: &Handle<InputStore>, thrown: Value, activation: &Value, target: &Value) -> Js<()> {
    let message = error_message(ctx, &thrown, "Failed to restore composer attachments")?;
    with_unit(ctx, handle, |unit, ctx| {
        if strict_equals(activation, &unit.family.attachment_target_activation) && strict_equals(&unit.family.active_attachment_target_key, target) {
            report_error(unit, ctx, message)?;
        }
        Ok(())
    })
}

/// `waitForComposerAttachmentPersistenceForTests()`: `await Promise.all([...attachmentPersistenceQueues.values()])`.
fn wait_for_persistence(unit: &mut Unit<InputStore>, ctx: &mut Ctx<'_>) -> Js {
    let queued: Vec<Value> = map_entries(&unit.family.attachment_persistence_queues, "attachmentPersistenceQueues")?
        .into_iter()
        .map(|(_, value)| value)
        .collect();
    let task = promise::async_call(ctx, move |ctx, task| {
        let all = promise::all(ctx, &queued)?;
        promise::await_value(ctx, task, Value::Object(all), |_: &mut Ctx<'_>, outcome: Outcome| {
            outcome.map(|_| Flow::Return(Value::Undefined))
        })
    })?;
    Ok(Value::Object(task))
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
            let target = unit.family.active_attachment_target_key.clone();
            if truthy(&target) {
                persist_active(unit, ctx, &target, &files, false)?;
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
            let target = unit.family.active_attachment_target_key.clone();
            if truthy(&target) {
                persist_active(unit, ctx, &target, &files, path == "clearAttachedFiles")?;
            } else if !plant::on("input-read-generation-kept") {
                unit.family.attachment_read_generation = plus_one(&unit.family.attachment_read_generation)?;
            }
            // clearAttachedFiles sets a fresh `[]` (not the one it cached).
            let files = if path == "setAttachedFiles" {
                files
            } else {
                Value::Object(Obj::array(Vec::new()))
            };
            set(unit, ctx, &[("attachedFiles", files), ("activeAttachmentsHydrated", Value::Bool(true))])?;
            trim_cache(&unit.family)?;
            undefined
        }
        "activateAttachedFilesTarget" => activate_target(unit, ctx, &a),
        "replaceAttachedFilesForTarget" => {
            ensure_principal(unit, ctx)?;
            if !is_persistable(&a)? {
                return undefined;
            }
            invalidate_reads(&unit.family, &a)?;
            mark_mutation(&unit.family, &a)?;
            touch_cache(&unit.family, &a, &b)?;
            persist_target(unit, ctx, &a, &b)?;
            if strict_equals(&a, &unit.family.active_attachment_target_key) {
                set(unit, ctx, &[("attachedFiles", b), ("activeAttachmentsHydrated", Value::Bool(true))])?;
            }
            trim_cache(&unit.family)?;
            undefined
        }
        "mergeAttachedFilesForTarget" => {
            ensure_principal(unit, ctx)?;
            if !is_persistable(&a)? {
                return undefined;
            }
            let current = if strict_equals(&a, &unit.family.active_attachment_target_key) {
                read(&unit.core.state(), "attachedFiles", "get().attachedFiles")?
            } else {
                let cached = map_get(&unit.family.attachment_cache, &a, "attachmentCache")?;
                let files = if cached.is_nullish() {
                    Value::Undefined
                } else {
                    read(&cached, "files", "attachmentCache.get(targetKey)?.files")?
                };
                if files.is_nullish() { Value::Object(Obj::array(Vec::new())) } else { files }
            };
            let mut merged = Vec::new();
            let seen = new_set();
            let mut all = crate::js::iterate(&b, "[...files]")?;
            all.extend(crate::js::iterate(&current, "[...currentFiles]")?);
            for file in all {
                let id = read(&file, "id", "file.id")?;
                if set_has(&seen, &id, "seen")? {
                    continue;
                }
                set_add(&seen, id, "seen")?;
                merged.push(file);
            }
            let merged = Value::Object(Obj::array(merged));
            invalidate_reads(&unit.family, &a)?;
            mark_mutation(&unit.family, &a)?;
            touch_cache(&unit.family, &a, &merged)?;
            persist_target(unit, ctx, &a, &merged)?;
            if strict_equals(&a, &unit.family.active_attachment_target_key) {
                set(unit, ctx, &[("attachedFiles", merged), ("activeAttachmentsHydrated", Value::Bool(true))])?;
            }
            trim_cache(&unit.family)?;
            undefined
        }
        "removeAttachedFilesTarget" => {
            ensure_principal(unit, ctx)?;
            if !is_persistable(&a)? {
                return undefined;
            }
            invalidate_reads(&unit.family, &a)?;
            mark_mutation(&unit.family, &a)?;
            if !plant::on("input-removed-target-cached") {
                map_delete(&unit.family.attachment_cache, &a, "attachmentCache")?;
            }
            remove_target(unit, ctx, &a)?;
            if strict_equals(&a, &unit.family.active_attachment_target_key) {
                unit.family.active_attachment_target_key = Value::Null;
                unit.family.attachment_target_activation = plus_one(&unit.family.attachment_target_activation)?;
                set(
                    unit,
                    ctx,
                    &[
                        ("activeAttachmentTargetKey", Value::Null),
                        ("attachedFiles", Value::Object(Obj::array(Vec::new()))),
                        ("activeAttachmentsHydrated", Value::Bool(true)),
                    ],
                )?;
            }
            undefined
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
    if name == "waitForComposerAttachmentPersistenceForTests" {
        return wait_for_persistence(unit, ctx);
    }
    let module = &mut unit.family;
    match name {
        "getAttachmentMutationRevision" => mutation_revision(module, &a),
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

/// A fresh unit (the module loaded), shared with its persistence queue's promise jobs.
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Shared::<InputStore>::load())
}
