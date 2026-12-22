//! `packages/ui/src/stores/useSessionPlanFileStore.ts` (family `session-plan-file-store`, package C17): the plan
//! file save status per session, a zustand store of records keyed by the trimmed session id, with six actions in its
//! state. Every id and message id is trimmed first (`clean`, `String.prototype.trim`), and an empty one makes the
//! action do nothing. An action whose record would not change hands back the state itself, which zustand does not
//! notify; any other write copies the record map (`{ ...state.recordsBySession, [id]: record }`).

use crate::ctx::Ctx;
use crate::js::{Js, Value, get, strict_equals, truthy};
use crate::plant;

use super::part_delta::string_method;
use super::provider_recovery_store::{entry, spread_with, with_entry, without_entry};
use super::store::{Callable, Core, StoreFamily, Unit, read, record};

pub struct SessionPlanFileStore;

const MAP: &str = "recordsBySession";

const ACTIONS: &[&str] = &["beginSaving", "markSaved", "markWaiting", "markError", "claimAutoReveal", "clearSession"];

/// `clean(value)`: `value.trim()`.
fn clean(value: &Value, expression: &str) -> Js<Value> {
    let text = string_method(value, "trim", expression)?;
    if plant::on("spf-ids-untrimmed") {
        return Ok(Value::String(text));
    }
    Ok(Value::String(crate::js::string::trim(&text).to_vec().into()))
}

/// `current?.<key>`.
fn optional(current: &Value, key: &str) -> Js {
    if current.is_nullish() {
        Ok(Value::Undefined)
    } else {
        get(current, key, "current")
    }
}

/// The guard the three updates share: `current?.sourceMessageId !== messageId || validationAttempt !== undefined &&
/// current.validationAttempt !== validationAttempt`.
fn foreign(current: &Value, message_id: &Value, validation_attempt: &Value) -> Js<bool> {
    if !strict_equals(&optional(current, "sourceMessageId")?, message_id) {
        return Ok(true);
    }
    if matches!(validation_attempt, Value::Undefined) || plant::on("spf-attempt-unchecked") {
        return Ok(false);
    }
    Ok(!strict_equals(
        &get(current, "validationAttempt", "current.validationAttempt")?,
        validation_attempt,
    ))
}

/// `current.autoRevealed === true`.
fn revealed(current: &Value) -> Js<Value> {
    if plant::on("spf-reveal-reset") {
        return Ok(Value::Bool(false));
    }
    Ok(Value::Bool(strict_equals(
        &get(current, "autoRevealed", "current.autoRevealed")?,
        &Value::Bool(true),
    )))
}

/// `{ recordsBySession: { ...state.recordsBySession, [id]: next } }`.
fn written(state: &Value, id: &Value, next: Value) -> Js {
    let map = read(state, MAP, "state.recordsBySession")?;
    Ok(record(&[(MAP, with_entry(&map, id, next)?)]))
}

impl SessionPlanFileStore {
    /// `beginSaving(sessionId, sourceMessageId, validationAttempt)`.
    fn begin_saving(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let id = clean(&super::arg(args, 0), "sessionId.trim")?;
        let message_id = clean(&super::arg(args, 1), "sourceMessageId.trim")?;
        let validation_attempt = super::arg(args, 2);
        if !truthy(&id) || !truthy(&message_id) {
            return Ok(());
        }
        unit.core.update(ctx, |state| {
            let current = entry(state, MAP, &id)?;
            if strict_equals(&optional(&current, "sourceMessageId")?, &message_id)
                && strict_equals(&get(&current, "status", "current.status")?, &Value::str("saving"))
                && (plant::on("spf-begin-attempt-ignored")
                    || strict_equals(&get(&current, "validationAttempt", "current.validationAttempt")?, &validation_attempt))
            {
                return Ok(state.clone());
            }
            let next = record(&[
                ("sourceMessageId", message_id.clone()),
                ("path", Value::Null),
                ("revisionIdentity", Value::Null),
                ("validationAttempt", validation_attempt.clone()),
                ("status", Value::str("saving")),
                ("error", Value::Null),
                ("autoRevealed", Value::Bool(false)),
            ]);
            written(state, &id, next)
        })
    }

    /// `markSaved(sessionId, sourceMessageId, path, revisionIdentity, sourceIdentity, canonicalContent, version,
    /// validationAttempt)`.
    fn mark_saved(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let id = clean(&super::arg(args, 0), "sessionId.trim")?;
        let message_id = clean(&super::arg(args, 1), "sourceMessageId.trim")?;
        let saved_path = clean(&super::arg(args, 2), "path.trim")?;
        let revision_identity = super::arg(args, 3);
        let source_identity = super::arg(args, 4);
        let canonical_content = super::arg(args, 5);
        let version = super::arg(args, 6);
        let validation_attempt = super::arg(args, 7);
        if !truthy(&id) || !truthy(&message_id) || !truthy(&saved_path) {
            return Ok(());
        }
        if !plant::on("spf-saved-identity-unchecked") {
            let session = clean(
                &get(&revision_identity, "sessionId", "revisionIdentity.sessionId")?,
                "revisionIdentity.sessionId.trim",
            )?;
            if !strict_equals(&session, &id) {
                return Ok(());
            }
            let source = clean(
                &get(&revision_identity, "sourceMessageId", "revisionIdentity.sourceMessageId")?,
                "revisionIdentity.sourceMessageId.trim",
            )?;
            if !strict_equals(&source, &message_id) {
                return Ok(());
            }
        }
        unit.core.update(ctx, |state| {
            let current = entry(state, MAP, &id)?;
            if foreign(&current, &message_id, &validation_attempt)? {
                return Ok(state.clone());
            }
            let unchanged = strict_equals(&get(&current, "status", "current.status")?, &Value::str("saved"))
                && strict_equals(&get(&current, "path", "current.path")?, &saved_path)
                && strict_equals(&get(&current, "revisionIdentity", "current.revisionIdentity")?, &revision_identity)
                && strict_equals(&get(&current, "sourceIdentity", "current.sourceIdentity")?, &source_identity)
                && strict_equals(&get(&current, "canonicalContent", "current.canonicalContent")?, &canonical_content)
                && strict_equals(&get(&current, "version", "current.version")?, &version)
                && strict_equals(&get(&current, "error", "current.error")?, &Value::Null);
            if unchanged && !plant::on("spf-saved-unchanged-notifies") {
                return Ok(state.clone());
            }
            let attempt = if plant::on("spf-saved-attempt-replaced") {
                validation_attempt.clone()
            } else {
                get(&current, "validationAttempt", "current.validationAttempt")?
            };
            let next = record(&[
                ("sourceMessageId", message_id.clone()),
                ("path", saved_path.clone()),
                ("revisionIdentity", revision_identity.clone()),
                ("sourceIdentity", source_identity.clone()),
                ("canonicalContent", canonical_content.clone()),
                ("version", version.clone()),
                ("validationAttempt", attempt),
                ("status", Value::str("saved")),
                ("error", Value::Null),
                ("autoRevealed", revealed(&current)?),
            ]);
            written(state, &id, next)
        })
    }

    /// `markWaiting(sessionId, sourceMessageId, reason, validationAttempt)`.
    fn mark_waiting(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let id = clean(&super::arg(args, 0), "sessionId.trim")?;
        let message_id = clean(&super::arg(args, 1), "sourceMessageId.trim")?;
        let reason = super::arg(args, 2);
        let validation_attempt = super::arg(args, 3);
        if !truthy(&id) || !truthy(&message_id) {
            return Ok(());
        }
        unit.core.update(ctx, |state| {
            let current = entry(state, MAP, &id)?;
            if foreign(&current, &message_id, &validation_attempt)? {
                return Ok(state.clone());
            }
            if strict_equals(&get(&current, "status", "current.status")?, &Value::str("saving"))
                && strict_equals(&get(&current, "waitingFor", "current.waitingFor")?, &Value::str("settlement"))
                && (plant::on("spf-waiting-reason-ignored") || strict_equals(&get(&current, "waitingReason", "current.waitingReason")?, &reason))
            {
                return Ok(state.clone());
            }
            let next = spread_with(
                &current,
                &[
                    ("status", Value::str("saving")),
                    ("error", Value::Null),
                    ("waitingFor", Value::str("settlement")),
                    ("waitingReason", reason.clone()),
                ],
            );
            written(state, &id, next)
        })
    }

    /// `markError(sessionId, sourceMessageId, error, validationAttempt)`.
    fn mark_error(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let id = clean(&super::arg(args, 0), "sessionId.trim")?;
        let message_id = clean(&super::arg(args, 1), "sourceMessageId.trim")?;
        let error = super::arg(args, 2);
        let validation_attempt = super::arg(args, 3);
        if !truthy(&id) || !truthy(&message_id) {
            return Ok(());
        }
        unit.core.update(ctx, |state| {
            let current = entry(state, MAP, &id)?;
            if foreign(&current, &message_id, &validation_attempt)? {
                return Ok(state.clone());
            }
            let cleaned = clean(&error, "error.trim")?;
            let text = if truthy(&cleaned) && !plant::on("spf-error-text-dropped") {
                cleaned
            } else {
                Value::str("Failed to save plan file")
            };
            if strict_equals(&get(&current, "status", "current.status")?, &Value::str("error"))
                && strict_equals(&get(&current, "error", "current.error")?, &text)
            {
                return Ok(state.clone());
            }
            let next = record(&[
                ("sourceMessageId", message_id.clone()),
                ("path", Value::Null),
                ("revisionIdentity", Value::Null),
                ("status", Value::str("error")),
                ("validationAttempt", get(&current, "validationAttempt", "current.validationAttempt")?),
                ("error", text),
                ("autoRevealed", revealed(&current)?),
            ]);
            written(state, &id, next)
        })
    }

    /// `claimAutoReveal(sessionId, sourceMessageId)`: whether this call claimed the reveal.
    fn claim_auto_reveal(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<bool> {
        let id = clean(&super::arg(args, 0), "sessionId.trim")?;
        let message_id = clean(&super::arg(args, 1), "sourceMessageId.trim")?;
        if !truthy(&id) || !truthy(&message_id) {
            return Ok(false);
        }
        let mut claimed = false;
        unit.core.update(ctx, |state| {
            let current = entry(state, MAP, &id)?;
            if !truthy(&current)
                || !strict_equals(&get(&current, "sourceMessageId", "current.sourceMessageId")?, &message_id)
                || (!strict_equals(&get(&current, "status", "current.status")?, &Value::str("saved")) && !plant::on("spf-claim-unsaved"))
                || !truthy(&get(&current, "path", "current.path")?)
                || (strict_equals(&get(&current, "autoRevealed", "current.autoRevealed")?, &Value::Bool(true)) && !plant::on("spf-claim-twice"))
            {
                return Ok(state.clone());
            }
            claimed = true;
            written(state, &id, spread_with(&current, &[("autoRevealed", Value::Bool(true))]))
        })?;
        Ok(claimed)
    }

    /// `clearSession(sessionId)`.
    fn clear_session(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, args: &[Value]) -> Js<()> {
        let id = clean(&super::arg(args, 0), "sessionId.trim")?;
        if !truthy(&id) || plant::on("spf-clear-skipped") {
            return Ok(());
        }
        unit.core.update(ctx, |state| {
            if !truthy(&entry(state, MAP, &id)?) {
                return Ok(state.clone());
            }
            let map = read(state, MAP, "state.recordsBySession")?;
            Ok(record(&[(MAP, without_entry(&map, &id)?)]))
        })
    }
}

impl StoreFamily for SessionPlanFileStore {
    const STORE: &'static str = "useSessionPlanFileStore";
    const EXPORTS: &'static [&'static str] = &[];
    const BINDINGS: &'static [&'static str] = &[];
    const LET_BINDINGS: &'static [&'static str] = &[];

    fn load(core: &mut Core) -> Self {
        let mut members = vec![(MAP, record(&[]))];
        for name in ACTIONS {
            members.push((name, core.action(name, name)));
        }
        core.init(record(&members));
        SessionPlanFileStore
    }

    fn bindings(&self) -> Vec<Value> {
        Vec::new()
    }

    fn assign(&mut self, _name: &str, _value: Value) {}

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        match callable {
            Callable::Action("beginSaving") => Self::begin_saving(unit, ctx, args)?,
            Callable::Action("markSaved") => Self::mark_saved(unit, ctx, args)?,
            Callable::Action("markWaiting") => Self::mark_waiting(unit, ctx, args)?,
            Callable::Action("markError") => Self::mark_error(unit, ctx, args)?,
            Callable::Action("claimAutoReveal") => return Self::claim_auto_reveal(unit, ctx, args).map(Value::Bool),
            Callable::Action("clearSession") => Self::clear_session(unit, ctx, args)?,
            _ => {}
        }
        Ok(Value::Undefined)
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<SessionPlanFileStore>::load())
}
