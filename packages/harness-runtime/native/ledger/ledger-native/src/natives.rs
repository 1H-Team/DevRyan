//! The native admission, removal, continuation and shell families and the
//! direct receipts of `lib/session-mutations.js` (plan package L3h, second
//! part):
//!
//! - admission: `removalHold` (`:1426-1432`), `registerNativeSession`
//!   (`:1600-1609`), `holdNativeAdmission` (`:1614-1628`),
//!   `releaseNativeAdmission` (`:1629-1639`), `recoverNativeTransientHolds`
//!   (`:1642-1658`), `assertAdmission` (`:1867-1880`);
//! - removal: `beginNativeRemoval` (`:1433-1466`),
//!   `recoverNativeRemovalOwnership` (`:1475-1515`), `commitNativeRemoval`
//!   and `prepareNativeRemovalMembers` (`:1516-1545`, `:3307`),
//!   `acknowledgeNativeRemoval` (`:1546-1565`), `stageNativeRemovalMember`
//!   (`:1566-1577`), `completeNativeRemoval` (`:1578-1582`),
//!   `abandonQuietNativeRemoval` (`:1583-1592`);
//! - continuations and shell jobs: `deferNativeContinuation`
//!   (`:1659-1666`), `bindNativeShellJob` (`:1698-1714`),
//!   `bindNativeShellNotification` (`:1724-1734`),
//!   `acknowledgeNativeShellCompletion` (`:1735-1742`),
//!   `acknowledgeNativeContinuation` (`:1743-1762`);
//! - direct receipts: `admitDirect` (`:1942-1960`), `finishDirect`
//!   (`:1961-2010`) with `stageDirectFinish` (`:2021-2050`).
//!
//! `nativeAdmission` is `ledger.rs`'s, `assertNativeAdmission`, `register`
//! and `stageEffect` are `leases.rs`'.
//!
//! `finishDirect` batches the finishes queued while one batch waits for the
//! owner lock: each member keeps its call's execution context and async
//! context frame (`AsyncLocalStorage.snapshot()`: here the call's `ctx` and
//! `js::snapshot()`, replayed with `js::run_in_frame`), and every member's
//! meter follows the meter of the call that opened the batch.
//!
//! A record's array method called on a value that is not an array throws
//! V8's `TypeError` (`x.some is not a function`, or the read of a nullish
//! value); only a corrupt record reaches it. `structuredClone(input)` of a
//! finish whose input holds something the line codec cannot give as plain
//! data (a function, a stream, an error) is refused with
//! `ledger_native_clone_unmodelled`, thrown where the clone throws.
//!
//! One JavaScript async function is one `async_fn`, one `await` one
//! `.await`. The audit table is in the L3h report (part 2).
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use ledger_core::js::JsStr;

use super::super::{
    Label, LockedOptions, Repo, body, includes, js, key, native_admission, object, one_of, pair,
    prop, same_value_zero, seq, seq_str, spread_into, starts_with, stringify, text, valid_id,
};
use super::leases::{
    SCOPE_FIELDS, assert_native_admission, call_input, hex64, or_null, register, scope_of,
    set_field, stage_effect,
};
use super::{Ledger, date_now, next};
use crate::agen;
use crate::ctx::{
    Ctx, Meter, check_execution_admission, execution_progress_meter, execution_signal, type_error,
};
use crate::git::{self, GitOptions, change_error, json_parse};
use crate::js::{Frame, Promise, Resolution, Resolvers, async_fn};
use crate::node::odb;
use crate::signal::Signal;
use crate::value::{Obj, W, is_safe_integer, own_entries, to_js_string, to_number, truthy};
use crate::{Ret, WPromise};

/// `MAX` members of one direct-finish batch (`batch.items.length < 64`).
const DIRECT_BATCH: usize = 64;

// --- JavaScript semantics the families lean on ------------------------------------

/// `changeError(code)` (status 409).
fn refused(code: &str) -> W {
    change_error(code, 409.0)
}

/// `changeError(code, 400)`.
fn invalid(code: &str) -> W {
    change_error(code, 400.0)
}

/// The elements of `value` for one of its array methods (`what.method(…)`):
/// V8's `TypeError` for a nullish value or one without the method.
fn array_method<'a>(value: &'a W, method: &str, what: &str) -> Result<&'a [W], W> {
    match value {
        W::Array(items) => Ok(items),
        W::Undefined | W::Null => Err(prop(value, method)
            .err()
            .unwrap_or_else(|| type_error(method))),
        _ => Err(type_error(&format!("{what}.{method} is not a function"))),
    }
}

/// `value.length`.
fn length_of(value: &W) -> Result<W, W> {
    match value {
        W::Array(items) => Ok(W::Number(items.len() as f64)),
        W::String(text) => Ok(W::Number(text.units().len() as f64)),
        W::Bytes(bytes) => Ok(W::Number(bytes.len() as f64)),
        other => prop(other, "length"),
    }
}

/// `Array.isArray(value)`.
fn is_array(value: &W) -> bool {
    matches!(value, W::Array(_))
}

/// `value + 1` (a string concatenates; anything else is a number).
fn plus_one(value: &W) -> W {
    match value {
        W::String(text) => {
            let mut out = text.clone();
            out.push_str("1");
            W::String(out)
        }
        W::Array(_) | W::Object(_) | W::Error(_) | W::Function(_) => {
            let mut out = if matches!(value, W::Array(_)) {
                to_js_string(value)
            } else {
                JsStr::from("[object Object]")
            };
            out.push_str("1");
            W::String(out)
        }
        other => W::Number(to_number(other) + 1.0),
    }
}

/// `{ ...a, name: value, … }`: a copy of `a` with each pair set in order
/// (a property `a` has keeps its place).
fn spread_with(base: &W, pairs: Vec<(&str, W)>) -> W {
    let mut out = Obj::new();
    spread_into(&mut out, base);
    for (name, value) in pairs {
        out.set(JsStr::from(name), value);
    }
    W::Object(out)
}

/// `value ?? fallback`.
fn nullish(value: W, fallback: W) -> W {
    match value {
        W::Undefined | W::Null => fallback,
        value => value,
    }
}

/// `value?.name`.
fn optional(value: &W, name: &str) -> W {
    match value {
        W::Undefined | W::Null => W::Undefined,
        value => value.get(name),
    }
}

/// `{ revision: 0, holds: [] }`.
fn empty_admission() -> W {
    object(vec![
        ("revision", W::Number(0.0)),
        ("holds", W::Array(Vec::new())),
    ])
}

/// A `Set` in insertion order, by SameValueZero (an object is never equal
/// to a value read again: each read is a new object).
#[derive(Default)]
struct Seen(Vec<W>);

impl Seen {
    fn has(&self, value: &W) -> bool {
        self.0.iter().any(|known| same_value_zero(known, value))
    }

    fn add(&mut self, value: W) {
        if !self.has(&value) {
            self.0.push(value);
        }
    }
}

/// `/^[a-f0-9]{min,max}$/.test(value)` of a string, with `extra` allowed too.
fn hex_run(value: &W, min: usize, max: usize, extra: &[u8]) -> bool {
    let text = to_js_string(value);
    let units = text.units();
    (min..=max).contains(&units.len())
        && units.iter().all(|unit| {
            u8::try_from(*unit).is_ok_and(|byte| {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) || extra.contains(&byte)
            })
        })
}

/// `/^[A-Za-z0-9_-]{1,128}$/.test(value)` of a string.
fn owner_pattern(value: &JsStr) -> bool {
    let units = value.units();
    (1..=128).contains(&units.len())
        && units.iter().all(|unit| {
            u8::try_from(*unit)
                .is_ok_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        })
}

/// `String.prototype.trim`: JavaScript's white space and line terminators.
fn js_trim(text: &JsStr) -> JsStr {
    let space = |unit: &u16| {
        matches!(
            *unit,
            0x09 | 0x0a | 0x0b | 0x0c | 0x0d | 0x20 | 0xa0 | 0x1680 | 0x2000
                ..=0x200a | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff
        )
    };
    let units = text.units();
    let start = units
        .iter()
        .position(|unit| !space(unit))
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|unit| !space(unit))
        .map_or(start, |at| at + 1);
    JsStr::from_units(units[start..end].to_vec())
}

/// `output.toString()` of a Git command's stdout.
fn output_string(output: &W) -> JsStr {
    match output {
        W::Bytes(bytes) => JsStr::from_utf8_lossy(bytes),
        other => to_js_string(other),
    }
}

/// `Object.keys(hold).every((name) => name === 'id' || name === 'ownerID')`.
fn only_id_and_owner(hold: &W) -> bool {
    own_entries(hold)
        .iter()
        .all(|(name, _)| *name == "id" || *name == "ownerID")
}

/// `structuredClone(value)` of the plain data a call's input holds.
fn structured_clone(value: &W) -> Result<W, W> {
    Ok(match value {
        W::Array(items) => W::Array(
            items
                .iter()
                .map(structured_clone)
                .collect::<Result<_, _>>()?,
        ),
        W::Object(entries) => {
            let mut out = Obj::new();
            for (name, entry) in entries.iter() {
                out.set(name.clone(), structured_clone(entry)?);
            }
            W::Object(out)
        }
        W::Bytes(bytes) => W::Bytes(Rc::new(bytes.as_ref().clone())),
        W::Function(_) | W::Stream(_) | W::Error(_) | W::Unsupported(_) => {
            return Err(change_error("ledger_native_clone_unmodelled", 503.0));
        }
        other => other.clone(),
    })
}

/// `Object.assign(target, source)` of the own properties of `source`.
fn assign_all(target: &mut W, source: &W) {
    if let W::Object(object) = target {
        for (name, value) in own_entries(source) {
            object.set(name, value);
        }
    }
}

/// `removalHold(session, intent)`: the intent's admission hold added to the
/// session once (drawing its identifier).
fn removal_hold(session: &mut W, intent: &W) -> Result<(), W> {
    let state = nullish(prop(session, "nativeAdmission")?, empty_admission());
    let intent_id = prop(intent, "id")?;
    let mut owner = JsStr::from("native-removal:");
    owner.push_units(to_js_string(&intent_id).units());
    let owner = W::String(owner);
    let holds = prop(&state, "holds")?;
    let mut held = false;
    for hold in array_method(&holds, "some", "state.holds")? {
        if seq(&prop(hold, "ownerID")?, &owner) {
            held = true;
            break;
        }
    }
    if !held {
        let revision = plus_one(&prop(&state, "revision")?);
        let mut next = array_method(&holds, "concat", "state.holds")?.to_vec();
        next.push(object(vec![
            ("id", text(&crate::seams::draw_uuid("hold"))),
            ("ownerID", owner),
            ("removalID", intent_id),
        ]));
        set_field(
            session,
            "nativeAdmission",
            spread_with(
                &state,
                vec![("revision", revision), ("holds", W::Array(next))],
            ),
        );
    }
    Ok(())
}

/// `${sessionID}\0${jobID}`'s pointer key.
fn shell_pointer(session_id: &W, job_id: &W) -> Result<W, W> {
    key("native-shell-jobs", &pair(session_id, job_id))
}

/// `pointer && await repo.db.get(key('leases', pointer.token))`.
// port: inline await (one JavaScript `await`, skipped when the pointer is falsy)
async fn lease_of(ctx: &Ctx, repo: &Repo, pointer: W) -> Result<W, W> {
    if !truthy(&pointer) {
        return Ok(pointer);
    }
    repo.get(ctx, key("leases", &prop(&pointer, "token")?)?)
        .await
}

/// `['published', 'cancelled'].includes(lease.state)`.
fn settled_lease(lease: &W) -> Result<bool, W> {
    Ok(one_of(&prop(lease, "state")?, &["published", "cancelled"]))
}

// --- direct finishes ------------------------------------------------------------

/// One queued finish: `{ input, run, meter, resolve, reject }`, with the
/// call's execution context (the store `run` replays).
struct DirectItem {
    input: W,
    ctx: Ctx,
    frame: Frame,
    meter: Option<Meter>,
    resolvers: Resolvers<W, W>,
}

/// An open batch: `{ signal, items, holder }`.
struct DirectBatch {
    signal: Option<Signal>,
    items: RefCell<Vec<Rc<DirectItem>>>,
    holder: Option<Meter>,
}

/// `directFinishQueues`: per requested directory (SameValueZero), the open
/// batches in the order they opened.
#[derive(Default)]
pub(super) struct Natives {
    queues: RefCell<Vec<(W, Vec<Rc<DirectBatch>>)>>,
}

impl Natives {
    fn open(&self, directory: &W) -> Vec<Rc<DirectBatch>> {
        self.queues
            .borrow()
            .iter()
            .find(|(known, _)| same_value_zero(known, directory))
            .map(|(_, open)| open.clone())
            .unwrap_or_default()
    }

    fn set(&self, directory: &W, open: Vec<Rc<DirectBatch>>) {
        let mut queues = self.queues.borrow_mut();
        match queues
            .iter_mut()
            .find(|(known, _)| same_value_zero(known, directory))
        {
            Some(entry) => entry.1 = open,
            None => queues.push((directory.clone(), open)),
        }
    }

    fn delete(&self, directory: &W) {
        self.queues
            .borrow_mut()
            .retain(|(known, _)| !same_value_zero(known, directory));
    }

    /// `close()`: the batch leaves its directory's open list.
    fn close(&self, directory: &W, batch: &Rc<DirectBatch>) {
        let rest: Vec<_> = self
            .open(directory)
            .into_iter()
            .filter(|candidate| !Rc::ptr_eq(candidate, batch))
            .collect();
        if rest.is_empty() {
            self.delete(directory);
        } else {
            self.set(directory, rest);
        }
    }
}

fn same_signal(a: &Option<Signal>, b: &Option<Signal>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.same(b),
        (None, None) => true,
        _ => false,
    }
}

fn same_meter(a: &Option<Meter>, b: &Option<Meter>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.same(b),
        (None, None) => true,
        _ => false,
    }
}

/// `stageDirectFinish(repo, input)`: an async function.
fn stage_direct_finish(ctx: &Ctx, repo: &Repo, input: &W) -> WPromise {
    let (ctx, repo, input) = (ctx.clone(), repo.clone(), input.clone());
    async_fn(async move {
        let scope_key = pair(&input.get("sessionID"), &input.get("callID"));
        let existing = repo.get(&ctx, key("calls", &scope_key)?).await?;
        if truthy(&existing) {
            let lease = repo
                .get(&ctx, key("leases", &prop(&existing, "token")?)?)
                .await?;
            // A retried finish after a lost response returns the same receipt.
            let mut same = truthy(&optional(&lease, "direct"))
                && seq(&prop(&lease, "token")?, &input.get("token"))
                && seq(
                    &prop(&lease, "executionFingerprint")?,
                    &input.get("executionFingerprint"),
                );
            if same {
                let scope = prop(&lease, "scope")?;
                for name in SCOPE_FIELDS {
                    if !seq(&prop(&scope, name)?, &input.get(name)) {
                        same = false;
                        break;
                    }
                }
            }
            if same {
                return Ok(Resolution::Value(prop(&lease, "result")?));
            }
            return Err(refused("capture_identity_mismatch"));
        }
        if truthy(&repo.get(&ctx, key("cancelled-calls", &scope_key)?).await?) {
            return Err(refused("execution_cancelled"));
        }
        let (session, prompt) = register(&ctx, &repo, &input, false, false).await?;
        if truthy(&session.get("pending")) {
            return Err(refused("session_reverting"));
        }
        if !seq(&session.get("generation"), &input.get("generation")) {
            return Err(refused("execution_reverted"));
        }
        let base_sequence = repo.meta.borrow().get("sequence");
        let scope = scope_of(&input);
        let operation_id = text(&crate::seams::draw_uuid("operation"));
        let sequence = W::Number(next(&repo));
        let operation = object(vec![
            ("id", operation_id.clone()),
            ("sequence", sequence.clone()),
            ("scope", scope.clone()),
            ("parentCallID", or_null(input.get("parentCallID"))),
            ("promptSequence", prop(&prompt, "sequence")?),
            ("origins", prompt.get("origins")),
            ("active", W::Bool(true)),
            ("origin", text("execution")),
            ("files", W::Array(Vec::new())),
            ("baseSequence", base_sequence.clone()),
        ]);
        repo.db
            .set(&key("operations", &operation_id)?, &operation)?;
        let token = input.get("token");
        let mut lease = vec![
            ("token", token.clone()),
            ("scope", scope.clone()),
            ("directory", text(&repo.logical_directory)),
            ("projectDirectory", text(&repo.directory)),
            ("generation", session.get("generation")),
            ("baseSequence", base_sequence),
            ("vcs", W::Bool(repo.vcs)),
            ("origins", prompt.get("origins")),
            ("promptSequence", prompt.get("sequence")),
            ("state", text("published")),
            ("parentCallID", or_null(input.get("parentCallID"))),
            ("executionFingerprint", input.get("executionFingerprint")),
            ("reservedAt", W::Number(date_now())),
            ("preparation", text("none")),
            ("executionKind", text("control")),
            ("direct", W::Bool(true)),
            ("cleaned", W::Bool(true)),
            ("cleanupPending", W::Bool(false)),
        ];
        if truthy(&input.get("ownerID")) {
            lease.push(("ownerID", input.get("ownerID")));
        }
        let result = object(vec![
            ("operationID", operation_id),
            ("sequence", sequence),
            ("files", W::Array(Vec::new())),
        ]);
        lease.push(("result", result.clone()));
        repo.db.set(&key("leases", &token)?, &object(lease))?;
        repo.db.set(
            &key("calls", &scope_key)?,
            &object(vec![("token", token.clone())]),
        )?;
        stage_effect(&ctx, &repo, &scope, &token, &input.get("effect")).await?;
        Ok(Resolution::Value(result))
    })
}

impl Ledger {
    /// `finishDirect(input)`: not async; a promise its batch settles.
    pub(crate) fn finish_direct(self: &Rc<Self>, input: &W, ctx: Ctx, label: Label) -> Ret {
        for name in SCOPE_FIELDS {
            if !valid_id(&prop(input, name)?) {
                return Ok(Resolution::Promise(Promise::reject(invalid(
                    "invalid_capture_identity",
                ))));
            }
        }
        if !hex_run(&nullish(input.get("token"), text("")), 36, 36, b"-")
            || !is_safe_integer(&input.get("generation"))
            || !hex_run(
                &nullish(input.get("executionFingerprint"), text("")),
                64,
                64,
                b"",
            )
        {
            return Ok(Resolution::Promise(Promise::reject(invalid(
                "invalid_capture_identity",
            ))));
        }
        let captured = structured_clone(input)?;
        let frame = crate::js::snapshot();
        let meter = execution_progress_meter(&ctx);
        let signal = execution_signal(&ctx);
        let ledger = self.clone();
        let promise = Promise::executor(move |resolvers| {
            let natives = &ledger.core.natives;
            let directory = captured.get("directory");
            let mut open = natives.open(&directory);
            let found = open
                .iter()
                .find(|batch| {
                    same_signal(&batch.signal, &signal) && batch.items.borrow().len() < DIRECT_BATCH
                })
                .cloned();
            let queued = match found {
                Some(queued) => queued,
                None => {
                    // Every member follows the meter of the call that queues the batch.
                    let queued = Rc::new(DirectBatch {
                        signal: signal.clone(),
                        items: RefCell::new(Vec::new()),
                        holder: meter.clone(),
                    });
                    open.push(queued.clone());
                    natives.set(&directory, open);
                    let (ledger, batch, ctx, label) =
                        (ledger.clone(), queued.clone(), ctx.clone(), label.clone());
                    let _ = crate::host::set_immediate(move || {
                        let _ = ledger.run_direct_batch(batch, directory, ctx, label);
                    });
                    queued
                }
            };
            if let (Some(own), Some(holder)) = (&meter, &queued.holder)
                && !own.same(holder)
            {
                own.0.borrow_mut().following = Some(holder.clone());
            }
            queued.items.borrow_mut().push(Rc::new(DirectItem {
                input: captured,
                ctx,
                frame,
                meter,
                resolvers,
            }));
            Ok(())
        });
        Ok(Resolution::Promise(promise))
    }

    /// The immediate's async arrow: the batch's locked commit, then each
    /// member settled in order.
    fn run_direct_batch(
        self: &Rc<Self>,
        batch: Rc<DirectBatch>,
        directory: W,
        ctx: Ctx,
        label: Label,
    ) -> WPromise {
        let ledger = self.clone();
        async_fn(async move {
            let results: Rc<RefCell<Vec<Result<W, W>>>> = Rc::new(RefCell::new(Vec::new()));
            let locked = {
                let (inner, batch, directory, results) = (
                    ledger.clone(),
                    batch.clone(),
                    directory.clone(),
                    results.clone(),
                );
                ledger.locked(
                    &ctx,
                    &label,
                    &directory.clone(),
                    body(move |_, repo| {
                        let (inner, batch, directory, results) = (
                            inner.clone(),
                            batch.clone(),
                            directory.clone(),
                            results.clone(),
                        );
                        let repo = repo.expect("a ledger");
                        Ok(Resolution::Promise(async_fn(async move {
                            inner.core.natives.close(&directory, &batch);
                            results.borrow_mut().clear();
                            let mut index = 0;
                            loop {
                                let item = match batch.items.borrow().get(index) {
                                    Some(item) => item.clone(),
                                    None => break,
                                };
                                index += 1;
                                let previous_meta = repo.meta.borrow().clone();
                                let staged = {
                                    let (repo, item) = (repo.clone(), item.clone());
                                    crate::js::run_in_frame(item.frame.clone(), || {
                                        let (db, inner_repo, inner_item) =
                                            (repo.db.clone(), repo.clone(), item.clone());
                                        db.stage(Box::new(move || {
                                            Ok(Resolution::Promise(async_fn(async move {
                                                check_execution_admission(&inner_item.ctx)?;
                                                let value = stage_direct_finish(
                                                    &inner_item.ctx,
                                                    &inner_repo,
                                                    &inner_item.input,
                                                )
                                                .await?;
                                                check_execution_admission(&inner_item.ctx)?;
                                                Ok(Resolution::Value(value))
                                            })))
                                        }))
                                    })
                                };
                                match staged.await {
                                    Ok(value) => results.borrow_mut().push(Ok(value)),
                                    Err(error) => {
                                        assign_all(&mut repo.meta.borrow_mut(), &previous_meta);
                                        results.borrow_mut().push(Err(error));
                                    }
                                }
                            }
                            Ok(Resolution::Value(W::Undefined))
                        })))
                    }),
                    LockedOptions {
                        operation: Some(js("finishDirect")),
                        ..LockedOptions::default()
                    },
                )
            };
            match locked.await {
                // The shared durable commit finishes before any call is acknowledged.
                Ok(_) => {
                    let outcomes = results.borrow().clone();
                    let items = batch.items.borrow().clone();
                    for (index, outcome) in outcomes.into_iter().enumerate() {
                        let item = &items[index];
                        match outcome {
                            Err(error) => item.resolvers.reject(error),
                            Ok(value) => item.resolvers.fulfill(value),
                        }
                    }
                }
                Err(error) => {
                    ledger.core.natives.close(&directory, &batch);
                    let items = batch.items.borrow().clone();
                    for item in items {
                        item.resolvers.reject(error.clone());
                    }
                }
            }
            // finally
            let items = batch.items.borrow().clone();
            for item in items {
                if let Some(meter) = &item.meter {
                    let following = meter.0.borrow().following.clone();
                    if same_meter(&following, &batch.holder) {
                        meter.0.borrow_mut().following = None;
                    }
                }
            }
            Ok(Resolution::Value(W::Undefined))
        })
    }

    /// `admitDirect(input)`: `snapshotOrLocked(input.directory, …)`.
    pub(crate) fn admit_direct(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = prop(input, "directory")?;
        let input = input.clone();
        Ok(self.snapshot_or_locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ctx, input) = (ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    for name in SCOPE_FIELDS {
                        if !valid_id(&input.get(name)) {
                            return Err(invalid("invalid_capture_identity"));
                        }
                    }
                    let boundary = repo
                        .get(
                            &ctx,
                            key(
                                "prompts",
                                &pair(&input.get("sessionID"), &input.get("userMessageID")),
                            )?,
                        )
                        .await?;
                    if truthy(&optional(&boundary, "provisional")) {
                        return Err(refused("prompt_boundary_uncommitted"));
                    }
                    if truthy(&optional(&boundary, "reverted")) {
                        return Err(refused("execution_reverted"));
                    }
                    assert_native_admission(&ctx, &repo, &input.get("sessionID")).await?;
                    let mut session = repo
                        .get(&ctx, key("sessions", &input.get("sessionID"))?)
                        .await?;
                    let directory = optional(&session, "directory");
                    if truthy(&directory) && !seq_str(&directory, &repo.logical_directory) {
                        return Err(refused("session_directory_mismatch"));
                    }
                    let generation = nullish(optional(&session, "generation"), W::Number(0.0));
                    let mut seen = Seen::default();
                    while truthy(&session) {
                        let id = prop(&session, "id")?;
                        if seen.has(&id) {
                            return Err(refused("invalid_session_lineage"));
                        }
                        seen.add(id);
                        if truthy(&session.get("pending")) {
                            return Err(refused("session_reverting"));
                        }
                        let parent = session.get("parentID");
                        session = if truthy(&parent) {
                            repo.get(&ctx, key("sessions", &parent)?).await?
                        } else {
                            W::Null
                        };
                    }
                    let scope_key = pair(&input.get("sessionID"), &input.get("callID"));
                    if truthy(&repo.get(&ctx, key("cancelled-calls", &scope_key)?).await?) {
                        return Err(refused("execution_cancelled"));
                    }
                    if truthy(&repo.get(&ctx, key("calls", &scope_key)?).await?) {
                        return Err(refused("execution_already_started"));
                    }
                    Ok(Resolution::Value(object(vec![("generation", generation)])))
                })))
            }),
            LockedOptions::default(),
        ))
    }

    /// `assertAdmission(input)`: `snapshotOrLocked(input.directory, …)`.
    pub(crate) fn assert_admission(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = prop(input, "directory")?;
        let input = input.clone();
        Ok(self.snapshot_or_locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ctx, input) = (ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    if !valid_id(&input.get("sessionID")) {
                        return Err(invalid("invalid_capture_identity"));
                    }
                    assert_native_admission(&ctx, &repo, &input.get("sessionID")).await?;
                    let mut session = repo
                        .get(&ctx, key("sessions", &input.get("sessionID"))?)
                        .await?;
                    let directory = optional(&session, "directory");
                    if truthy(&directory) && !seq_str(&directory, &repo.logical_directory) {
                        return Err(refused("session_directory_mismatch"));
                    }
                    let mut seen = Seen::default();
                    while truthy(&session) {
                        let id = prop(&session, "id")?;
                        if seen.has(&id) {
                            return Err(refused("invalid_session_lineage"));
                        }
                        seen.add(id);
                        if truthy(&session.get("pending")) {
                            return Err(refused("session_reverting"));
                        }
                        let parent = session.get("parentID");
                        session = if truthy(&parent) {
                            repo.get(&ctx, key("sessions", &parent)?).await?
                        } else {
                            W::Null
                        };
                    }
                    Ok(Resolution::Value(object(vec![("admitted", W::Bool(true))])))
                })))
            }),
            LockedOptions::default(),
        ))
    }

    /// `registerNativeSession(input)`: `snapshotOrLocked(input.directory, …)`.
    pub(crate) fn register_native_session(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = prop(input, "directory")?;
        let input = input.clone();
        Ok(self.snapshot_or_locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ctx, input) = (ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    let session_id = input.get("sessionID");
                    let parent_id = input.get("parentID");
                    if !valid_id(&session_id)
                        || (!matches!(parent_id, W::Undefined | W::Null) && !valid_id(&parent_id))
                    {
                        return Err(invalid("invalid_capture_identity"));
                    }
                    let session_key = key("sessions", &session_id)?;
                    let previous = repo.get(&ctx, session_key.clone()).await?;
                    if truthy(&previous)
                        && !seq(&prop(&previous, "parentID")?, &or_null(parent_id.clone()))
                    {
                        return Err(refused("invalid_session_lineage"));
                    }
                    let directory = optional(&previous, "directory");
                    if truthy(&directory) && !seq_str(&directory, &repo.logical_directory) {
                        return Err(refused("session_directory_mismatch"));
                    }
                    if truthy(&parent_id)
                        && !truthy(&repo.get(&ctx, key("sessions", &parent_id)?).await?)
                    {
                        return Err(refused("mutation_parent_unavailable"));
                    }
                    if !truthy(&previous) && truthy(&parent_id) {
                        assert_native_admission(&ctx, &repo, &parent_id).await?;
                    }
                    if !truthy(&previous) {
                        repo.db.set(
                            &session_key,
                            &object(vec![
                                ("id", session_id.clone()),
                                ("parentID", or_null(parent_id)),
                                ("generation", W::Number(0.0)),
                                ("pending", W::Null),
                                ("directory", text(&repo.logical_directory)),
                            ]),
                        )?;
                    }
                    Ok(Resolution::Promise(native_admission(
                        &ctx,
                        &repo,
                        &session_id,
                    )))
                })))
            }),
            LockedOptions::default(),
        ))
    }

    /// `holdNativeAdmission(input)`: `locked(input.directory, …)`.
    pub(crate) fn hold_native_admission(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                if !valid_id(&input.get("sessionID")) || !valid_id(&input.get("ownerID")) {
                    return Err(invalid("invalid_capture_identity"));
                }
                let session_key = key("sessions", &input.get("sessionID"))?;
                let mut session = repo.get(&ctx, session_key.clone()).await?;
                if !truthy(&session) {
                    return Err(refused("mutation_history_unavailable"));
                }
                let state = nullish(prop(&session, "nativeAdmission")?, empty_admission());
                let holds = prop(&state, "holds")?;
                let mut found: Option<usize> = None;
                for (index, hold) in array_method(&holds, "find", "state.holds")?
                    .iter()
                    .enumerate()
                {
                    if seq(&prop(hold, "ownerID")?, &input.get("ownerID")) {
                        found = Some(index);
                        break;
                    }
                }
                let previous = found
                    .map(|index| array_method(&holds, "find", "").map(|items| items[index].clone()))
                    .transpose()?;
                let retention = input.get("retentionInstanceID");
                if truthy(&retention)
                    && (!valid_id(&retention)
                        || previous.as_ref().is_some_and(|previous| {
                            !seq(&previous.get("retentionInstanceID"), &retention)
                        }))
                {
                    return Err(refused("native_hold_owner_mismatch"));
                }
                let pending = session.get("pending");
                if let Some(previous) = &previous
                    && (!truthy(&pending) || seq(&previous.get("transactionID"), &pending))
                {
                    return Ok(Resolution::Value(spread_with(
                        previous,
                        vec![("revision", prop(&state, "revision")?)],
                    )));
                }
                let hold = match &previous {
                    Some(previous) => {
                        spread_with(previous, vec![("transactionID", pending.clone())])
                    }
                    None => {
                        let mut hold = vec![
                            ("id", text(&crate::seams::draw_uuid("hold"))),
                            ("ownerID", input.get("ownerID")),
                        ];
                        if truthy(&retention) {
                            hold.push(("retentionInstanceID", retention.clone()));
                        }
                        if truthy(&pending) {
                            hold.push(("transactionID", pending.clone()));
                        }
                        object(hold)
                    }
                };
                let revision = plus_one(&prop(&state, "revision")?);
                let next_holds = match found {
                    Some(at) => {
                        let mut items = array_method(&holds, "map", "state.holds")?.to_vec();
                        items[at] = hold.clone();
                        items
                    }
                    None => {
                        let mut items = array_method(&holds, "concat", "state.holds")?.to_vec();
                        items.push(hold.clone());
                        items
                    }
                };
                set_field(
                    &mut session,
                    "nativeAdmission",
                    spread_with(
                        &state,
                        vec![
                            ("revision", revision.clone()),
                            ("holds", W::Array(next_holds)),
                        ],
                    ),
                );
                repo.db.set(&session_key, &session)?;
                Ok(Resolution::Value(spread_with(
                    &hold,
                    vec![("revision", revision)],
                )))
            })
        })
    }

    /// `releaseNativeAdmission(input)`: `locked(input.directory, …)`.
    pub(crate) fn release_native_admission(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                if !valid_id(&input.get("sessionID"))
                    || !valid_id(&input.get("ownerID"))
                    || !valid_id(&input.get("holdID"))
                    || !is_safe_integer(&input.get("expectedRevision"))
                {
                    return Err(invalid("invalid_capture_identity"));
                }
                let session_key = key("sessions", &input.get("sessionID"))?;
                let mut session = repo.get(&ctx, session_key.clone()).await?;
                let state = optional(&session, "nativeAdmission");
                if !truthy(&state)
                    || !seq(&prop(&state, "revision")?, &input.get("expectedRevision"))
                {
                    return Err(refused("native_hold_revision_conflict"));
                }
                let holds = prop(&state, "holds")?;
                let mut found = None;
                for (index, entry) in array_method(&holds, "find", "state.holds")?
                    .iter()
                    .enumerate()
                {
                    if seq(&prop(entry, "id")?, &input.get("holdID"))
                        && seq(&prop(entry, "ownerID")?, &input.get("ownerID"))
                    {
                        found = Some(index);
                        break;
                    }
                }
                let Some(at) = found else {
                    return Err(refused("native_hold_owner_mismatch"));
                };
                let mut kept = array_method(&holds, "filter", "state.holds")?.to_vec();
                kept.remove(at);
                let revision = plus_one(&prop(&state, "revision")?);
                set_field(
                    &mut session,
                    "nativeAdmission",
                    spread_with(
                        &state,
                        vec![("revision", revision), ("holds", W::Array(kept))],
                    ),
                );
                repo.db.set(&session_key, &session)?;
                // Revert pending state is deliberately preserved by this generic release.
                Ok(Resolution::Promise(native_admission(
                    &ctx,
                    &repo,
                    &input.get("sessionID"),
                )))
            })
        })
    }

    /// `recoverNativeTransientHolds(input)`: `locked(input.directory, …)`.
    pub(crate) fn recover_native_transient_holds(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                let owner = input.get("ownerID");
                if !matches!(&owner, W::String(owner) if owner_pattern(owner)) {
                    return Err(invalid("invalid_capture_identity"));
                }
                let mut updates: Vec<W> = Vec::new();
                let entries = agen::for_await(repo.db.entries(&ctx, &text("sessions")));
                while let Some(entry) = entries.next().await? {
                    let session = entry.get("value");
                    let step = (|| -> Result<Option<W>, W> {
                        if truthy(&prop(&session, "pending")?)
                            || !truthy(&session.get("nativeAdmission"))
                        {
                            return Ok(None);
                        }
                        let state = session.get("nativeAdmission");
                        let all = prop(&state, "holds")?;
                        let mut holds = Vec::new();
                        for hold in array_method(&all, "filter", "state.holds")? {
                            let transient = seq(&prop(hold, "ownerID")?, &owner)
                                && valid_id(&hold.get("id"))
                                && only_id_and_owner(hold);
                            if !transient {
                                holds.push(hold.clone());
                            }
                        }
                        if !seq(&W::Number(holds.len() as f64), &length_of(&all)?) {
                            if updates.len() >= 512 {
                                return Err(refused("native_hold_recovery_unbounded"));
                            }
                            let revision = plus_one(&prop(&state, "revision")?);
                            return Ok(Some(spread_with(
                                &session,
                                vec![(
                                    "nativeAdmission",
                                    spread_with(
                                        &state,
                                        vec![("revision", revision), ("holds", W::Array(holds))],
                                    ),
                                )],
                            )));
                        }
                        Ok(None)
                    })();
                    match step {
                        Ok(Some(update)) => updates.push(update),
                        Ok(None) => {}
                        Err(reason) => return Err(entries.close_throw(reason).await),
                    }
                }
                // Collect before writing: an unbounded or corrupt inventory cannot partly
                // release fences. Revert, retention, removal and foreign holds stay intact.
                for session in &updates {
                    repo.db
                        .set(&key("sessions", &prop(session, "id")?)?, session)?;
                }
                Ok(Resolution::Value(W::Number(updates.len() as f64)))
            })
        })
    }

    /// `deferNativeContinuation(input)`: `locked(input.directory, …)`.
    pub(crate) fn defer_native_continuation(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                if !valid_id(&input.get("sessionID")) || !valid_id(&input.get("operation")) {
                    return Err(invalid("invalid_capture_identity"));
                }
                let session_key = key("sessions", &input.get("sessionID"))?;
                let mut session = repo.get(&ctx, session_key.clone()).await?;
                if !truthy(&session) {
                    return Err(refused("mutation_history_unavailable"));
                }
                let state = nullish(prop(&session, "nativeAdmission")?, empty_admission());
                let mut continuations = Seen::default();
                for operation in super::super::spread_array(&nullish(
                    prop(&state, "continuations")?,
                    W::Array(Vec::new()),
                ))? {
                    continuations.add(operation);
                }
                continuations.add(input.get("operation"));
                set_field(
                    &mut session,
                    "nativeAdmission",
                    spread_with(&state, vec![("continuations", W::Array(continuations.0))]),
                );
                repo.db.set(&session_key, &session)?;
                Ok(Resolution::Value(W::Undefined))
            })
        })
    }

    /// `acknowledgeNativeContinuation(input)`: `locked(input.directory, …)`.
    pub(crate) fn acknowledge_native_continuation(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                let session_key = key("sessions", &input.get("sessionID"))?;
                let mut session = repo.get(&ctx, session_key.clone()).await?;
                if !truthy(&optional(&session, "nativeAdmission")) {
                    return Err(refused("mutation_history_unavailable"));
                }
                let admission =
                    assert_native_admission(&ctx, &repo, &input.get("sessionID")).await?;
                let operation = input.get("operation");
                let expected = input.get("expectedRevision");
                if seq_str(&operation, "execution.wake")
                    && (!is_safe_integer(&expected) || !seq(&admission.get("revision"), &expected))
                {
                    return Err(refused("native_hold_revision_conflict"));
                }
                if starts_with(&operation, "shell.complete:", "input.operation")? {
                    if !is_safe_integer(&expected) || !seq(&admission.get("revision"), &expected) {
                        return Err(refused("native_hold_revision_conflict"));
                    }
                    let job_id = match &operation {
                        W::String(text) => {
                            W::String(JsStr::from_units(text.units()[15..].to_vec()))
                        }
                        _ => W::Undefined,
                    };
                    let pointer = repo
                        .get(&ctx, shell_pointer(&input.get("sessionID"), &job_id)?)
                        .await?;
                    let mut lease = lease_of(&ctx, &repo, pointer).await?;
                    let unavailable = !truthy(&lease)
                        || !seq(
                            &prop(&prop(&lease, "scope")?, "sessionID")?,
                            &input.get("sessionID"),
                        )
                        || !truthy(&optional(&lease.get("nativeShellJob"), "deliveredID"))
                        || !seq(&lease.get("generation"), &session.get("generation"))
                        || !settled_lease(&lease)?;
                    if unavailable {
                        return Err(refused("native_shell_job_unavailable"));
                    }
                    let job = lease.get("nativeShellJob");
                    if !valid_id(&input.get("assistantMessageID"))
                        || !seq(&job.get("deliveredID"), &input.get("userMessageID"))
                    {
                        return Err(refused("native_continuation_started_proof_required"));
                    }
                    set_field(
                        &mut lease,
                        "nativeShellJob",
                        spread_with(
                            &job,
                            vec![
                                ("continuedID", input.get("userMessageID")),
                                ("continuedAssistantID", input.get("assistantMessageID")),
                            ],
                        ),
                    );
                    repo.db.set(&key("leases", &lease.get("token"))?, &lease)?;
                }
                let state = session.get("nativeAdmission");
                let continuations = nullish(prop(&state, "continuations")?, W::Array(Vec::new()));
                let kept: Vec<W> = array_method(
                    &continuations,
                    "filter",
                    "(session.nativeAdmission.continuations ?? [])",
                )?
                .iter()
                .filter(|entry| !seq(entry, &operation))
                .cloned()
                .collect();
                set_field(
                    &mut session,
                    "nativeAdmission",
                    spread_with(&state, vec![("continuations", W::Array(kept))]),
                );
                repo.db.set(&session_key, &session)?;
                Ok(Resolution::Value(W::Undefined))
            })
        })
    }

    /// `bindNativeShellJob(input)`: `locked(input.directory, …)`.
    pub(crate) fn bind_native_shell_job(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                let ids = ["token", "jobID", "sessionID", "messageID", "callID"];
                let command = input.get("command");
                let command_ok = match &command {
                    W::String(text) => {
                        !text.units().is_empty() && text.units().len() <= 1024 * 1024
                    }
                    _ => false,
                };
                if !ids.iter().all(|name| valid_id(&input.get(name))) || !command_ok {
                    return Err(invalid("invalid_capture_identity"));
                }
                let lease_key = key("leases", &input.get("token"))?;
                let mut lease = repo.get(&ctx, lease_key.clone()).await?;
                let mismatch = !truthy(&lease)
                    || !seq_str(&lease.get("executionKind"), "process")
                    || !one_of(&lease.get("state"), &["ready", "published"])
                    || {
                        let scope = prop(&lease, "scope")?;
                        !seq(&prop(&scope, "sessionID")?, &input.get("sessionID"))
                            || !seq(&scope.get("messageID"), &input.get("messageID"))
                            || !seq(&scope.get("callID"), &input.get("callID"))
                    };
                if mismatch {
                    return Err(refused("capture_identity_mismatch"));
                }
                assert_native_admission(&ctx, &repo, &input.get("sessionID")).await?;
                let session = repo
                    .get(&ctx, key("sessions", &input.get("sessionID"))?)
                    .await?;
                if !seq(&prop(&session, "generation")?, &lease.get("generation")) {
                    return Err(refused("execution_reverted"));
                }
                let binding = object(vec![
                    ("jobID", input.get("jobID")),
                    ("command", command.clone()),
                ]);
                let pointer_key = shell_pointer(&input.get("sessionID"), &input.get("jobID"))?;
                let previous = repo.get(&ctx, pointer_key.clone()).await?;
                let job = lease.get("nativeShellJob");
                if (truthy(&previous) && !seq(&previous.get("token"), &input.get("token")))
                    || (truthy(&job)
                        && (!seq(&job.get("jobID"), &input.get("jobID"))
                            || !seq(&job.get("command"), &command)))
                {
                    return Err(refused("native_shell_job_conflict"));
                }
                if matches!(job, W::Undefined | W::Null) {
                    set_field(&mut lease, "nativeShellJob", binding);
                }
                repo.db.set(&lease_key, &lease)?;
                repo.db
                    .set(&pointer_key, &object(vec![("token", lease.get("token"))]))?;
                Ok(Resolution::Value(lease))
            })
        })
    }

    /// `bindNativeShellNotification(input)`: `locked(input.directory, …)`.
    pub(crate) fn bind_native_shell_notification(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                if !["sessionID", "jobID", "notificationID"]
                    .iter()
                    .all(|name| valid_id(&input.get(name)))
                {
                    return Err(invalid("invalid_capture_identity"));
                }
                let pointer = repo
                    .get(
                        &ctx,
                        shell_pointer(&input.get("sessionID"), &input.get("jobID"))?,
                    )
                    .await?;
                let mut lease = lease_of(&ctx, &repo, pointer).await?;
                if !truthy(&lease)
                    || !seq(
                        &prop(&prop(&lease, "scope")?, "sessionID")?,
                        &input.get("sessionID"),
                    )
                    || !seq(
                        &optional(&lease.get("nativeShellJob"), "jobID"),
                        &input.get("jobID"),
                    )
                {
                    return Err(refused("native_shell_job_unavailable"));
                }
                let job = lease.get("nativeShellJob");
                let notification = input.get("notificationID");
                let previous = job.get("notificationID");
                if truthy(&previous) && !seq(&previous, &notification) {
                    return Err(refused("native_shell_job_conflict"));
                }
                let (hash, delivery) = (input.get("itemHash"), input.get("itemDelivery"));
                let conflict = (!delivery.is_undefined() && hash.is_undefined())
                    || (!hash.is_undefined()
                        && (!matches!(hash, W::String(_))
                            || !hex64(&hash)
                            || !includes(
                                &W::Array(vec![text("queue"), text("steer")]),
                                &delivery,
                                "",
                            )?
                            || (truthy(&job.get("itemHash"))
                                && (!seq(&job.get("itemHash"), &hash)
                                    || !seq(&job.get("itemDelivery"), &delivery)))));
                if conflict {
                    return Err(refused("native_shell_job_conflict"));
                }
                let mut pairs = vec![("notificationID", notification)];
                if truthy(&hash) {
                    pairs.push(("itemHash", hash));
                    pairs.push(("itemDelivery", delivery));
                }
                set_field(&mut lease, "nativeShellJob", spread_with(&job, pairs));
                repo.db.set(&key("leases", &lease.get("token"))?, &lease)?;
                Ok(Resolution::Value(W::Undefined))
            })
        })
    }

    /// `acknowledgeNativeShellCompletion(input)`: `locked(input.directory, …)`.
    pub(crate) fn acknowledge_native_shell_completion(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                let pointer = repo
                    .get(
                        &ctx,
                        shell_pointer(&input.get("sessionID"), &input.get("jobID"))?,
                    )
                    .await?;
                let mut lease = lease_of(&ctx, &repo, pointer).await?;
                if !truthy(&lease)
                    || !seq(
                        &prop(&prop(&lease, "scope")?, "sessionID")?,
                        &input.get("sessionID"),
                    )
                    || !seq(
                        &optional(&lease.get("nativeShellJob"), "notificationID"),
                        &input.get("notificationID"),
                    )
                    || !settled_lease(&lease)?
                {
                    return Err(refused("native_shell_job_unavailable"));
                }
                let job = lease.get("nativeShellJob");
                set_field(
                    &mut lease,
                    "nativeShellJob",
                    spread_with(&job, vec![("deliveredID", input.get("notificationID"))]),
                );
                repo.db.set(&key("leases", &lease.get("token"))?, &lease)?;
                Ok(Resolution::Value(W::Undefined))
            })
        })
    }

    /// `beginNativeRemoval(input)`: `locked(input.directory, …)`.
    pub(crate) fn begin_native_removal(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                let root_id = input.get("rootSessionID");
                if !valid_id(&root_id) || !valid_id(&input.get("ownerID")) {
                    return Err(invalid("invalid_capture_identity"));
                }
                let mut session = repo.get(&ctx, key("sessions", &root_id)?).await?;
                if !truthy(&session) || truthy(&session.get("pending")) {
                    return Err(refused("mutation_history_unavailable"));
                }
                let entries = agen::for_await(repo.db.entries(&ctx, &text("native-removals")));
                while let Some(entry) = entries.next().await? {
                    let value = entry.get("value");
                    // The loop's body: `Some(intent)` is its `return value`.
                    let step: Result<Option<W>, W> = async {
                        if seq(&prop(&value, "rootSessionID")?, &root_id)
                            && !seq_str(&value.get("state"), "completed")
                        {
                            if !seq(&value.get("ownerID"), &input.get("ownerID")) {
                                return Err(refused("native_removal_owner_mismatch"));
                            }
                            return Ok(Some(value.clone()));
                        }
                        if seq_str(&value.get("state"), "completed") {
                            return Ok(None);
                        }
                        // Finish a descendant's decision before an ancestor can add a hold that
                        // would prevent that descendant's authorized retry.
                        let mut seen = Seen::default();
                        let mut id = value.get("rootSessionID");
                        while truthy(&id) {
                            if seq(&id, &root_id) {
                                return Err(refused("native_removal_in_progress"));
                            }
                            if seen.has(&id) {
                                return Err(refused("invalid_session_lineage"));
                            }
                            seen.add(id.clone());
                            id =
                                optional(&repo.get(&ctx, key("sessions", &id)?).await?, "parentID");
                        }
                        Ok(None)
                    }
                    .await;
                    match step {
                        Ok(None) => {}
                        Ok(Some(intent)) => {
                            entries.close().await?;
                            return Ok(Resolution::Value(intent));
                        }
                        Err(reason) => return Err(entries.close_throw(reason).await),
                    }
                }
                let quiet_hold = input.get("quietHold");
                if truthy(&quiet_hold) {
                    let state = session.get("nativeAdmission");
                    let changed = truthy(&session.get("pending")) || !truthy(&state) || {
                        let holds = prop(&state, "holds")?;
                        !seq(&prop(&state, "revision")?, &quiet_hold.get("revision"))
                            || !seq(&length_of(&holds)?, &W::Number(1.0))
                            || {
                                let first = match &holds {
                                    W::Array(items) => items[0].clone(),
                                    W::String(text) => {
                                        W::String(JsStr::from_units(vec![text.units()[0]]))
                                    }
                                    other => other.get("0"),
                                };
                                !seq(&prop(&first, "id")?, &quiet_hold.get("id"))
                                    || !seq(&first.get("ownerID"), &input.get("ownerID"))
                                    || !seq(
                                        &first.get("retentionInstanceID"),
                                        &quiet_hold.get("retentionInstanceID"),
                                    )
                            }
                    };
                    if changed {
                        return Err(refused("native_retention_hold_changed"));
                    }
                    let revision = plus_one(&state.get("revision"));
                    set_field(
                        &mut session,
                        "nativeAdmission",
                        spread_with(
                            &state,
                            vec![("revision", revision), ("holds", W::Array(Vec::new()))],
                        ),
                    );
                } else {
                    assert_native_admission(&ctx, &repo, &root_id).await?;
                }
                let mut intent = vec![
                    ("id", text(&crate::seams::draw_uuid("removal"))),
                    ("directory", input.get("directory")),
                    ("rootSessionID", root_id.clone()),
                    ("ownerID", input.get("ownerID")),
                    ("state", text("preparing")),
                ];
                if truthy(&quiet_hold) {
                    intent.push(("quiet", W::Bool(true)));
                }
                intent.push((
                    "members",
                    W::Array(vec![object(vec![
                        ("id", session.get("id")),
                        ("parentID", or_null(session.get("parentID"))),
                        ("directory", input.get("directory")),
                        ("generation", session.get("generation")),
                    ])]),
                ));
                intent.push(("removed", W::Array(Vec::new())));
                intent.push(("dispositions", W::Array(Vec::new())));
                let intent = object(intent);
                removal_hold(&mut session, &intent)?;
                repo.db
                    .set(&key("sessions", &session.get("id"))?, &session)?;
                repo.db
                    .set(&key("native-removals", &intent.get("id"))?, &intent)?;
                Ok(Resolution::Value(intent))
            })
        })
    }

    /// `recoverNativeRemovalOwnership(input)`: `locked(input.directory, …)`.
    pub(crate) fn recover_native_removal_ownership(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                let source_owner = input.get("sourceOwnerID");
                if !valid_id(&input.get("ownerID"))
                    || !valid_id(&input.get("checkpointID"))
                    || !hex_run(&nullish(input.get("sourceOID"), text("")), 40, 64, b"")
                    || (!source_owner.is_undefined() && !valid_id(&source_owner))
                {
                    return Err(refused("native_removal_inheritance_invalid"));
                }
                let reference = format!(
                    "refs/devryan/migration/{}/state",
                    to_js_string(&input.get("checkpointID")).to_string_lossy()
                );
                let git_dir = odb::join(&[&repo.root, "git"]);
                let output = git::git(
                    &ctx,
                    &repo.root,
                    &[
                        String::from("--git-dir"),
                        git_dir.clone(),
                        String::from("rev-parse"),
                        String::from("--verify"),
                        reference.clone(),
                    ],
                    &GitOptions::default(),
                )
                .await?;
                let oid = js_trim(&output_string(&output));
                if !seq(&W::String(oid), &input.get("sourceOID")) {
                    return Err(refused("native_removal_inheritance_invalid"));
                }
                let mut inherited: Vec<(W, W)> = Vec::new();
                // `released`: a `Map` by member ID, in insertion order.
                let mut released: Vec<(W, W)> = Vec::new();
                let entries = agen::for_await(repo.db.entries(&ctx, &text("native-removals")));
                while let Some(entry) = entries.next().await? {
                    let (intent_key, intent) = (entry.get("key"), entry.get("value"));
                    let step: Result<(), W> = async {
                        if seq_str(&prop(&intent, "state")?, "completed")
                            || seq(&intent.get("ownerID"), &input.get("ownerID"))
                        {
                            return Ok(());
                        }
                        let shown = format!(
                            "{reference}:{}",
                            to_js_string(&intent_key).to_string_lossy()
                        );
                        let parsed: Result<W, W> = async {
                            let output = git::git(
                                &ctx,
                                &repo.root,
                                &[
                                    String::from("--git-dir"),
                                    git_dir.clone(),
                                    String::from("show"),
                                    shown,
                                ],
                                &GitOptions::default(),
                            )
                            .await?;
                            json_parse(&output_string(&output))
                        }
                        .await;
                        let Ok(mut source) = parsed else {
                            return Err(refused("native_removal_inheritance_invalid"));
                        };
                        // Relocation changes only directory fields; every terminal decision stays exact.
                        if !truthy(&source) || !is_array(&source.get("members")) {
                            return Err(refused("native_removal_inheritance_invalid"));
                        }
                        set_field(&mut source, "directory", input.get("directory"));
                        let relocated: Vec<W> = match source.get("members") {
                            W::Array(members) => members
                                .iter()
                                .map(|member| {
                                    spread_with(member, vec![("directory", input.get("directory"))])
                                })
                                .collect(),
                            _ => Vec::new(),
                        };
                        set_field(&mut source, "members", W::Array(relocated));
                        let members = prop(&intent, "members")?;
                        let intent_id = intent.get("id");
                        let rooted = if stringify(&source)? != stringify(&intent)?
                            || !truthy(&length_of(&members)?)
                        {
                            false
                        } else {
                            let mut any = false;
                            for member in array_method(&members, "some", "intent.members")? {
                                if seq(&prop(member, "id")?, &intent.get("rootSessionID")) {
                                    any = true;
                                    break;
                                }
                            }
                            any
                        };
                        if !rooted {
                            return Err(refused("native_removal_inheritance_invalid"));
                        }
                        // A settled previous controller may have left its own plain admission
                        // hold beside the removal hold; its restart would have released it, so
                        // adoption releases it too. Any other hold still refuses inheritance.
                        let mut settled = Seen::default();
                        for owner in [intent.get("ownerID"), input.get("sourceOwnerID")] {
                            if truthy(&owner) {
                                settled.add(owner);
                            }
                        }
                        let mut removal_owner = JsStr::from("native-removal:");
                        removal_owner.push_units(to_js_string(&intent_id).units());
                        let removal_owner = W::String(removal_owner);
                        let is_removal_hold = |hold: &W| -> Result<bool, W> {
                            Ok(seq(&prop(hold, "removalID")?, &intent_id)
                                && seq(&hold.get("ownerID"), &removal_owner))
                        };
                        let is_settled_hold = |hold: &W| -> Result<bool, W> {
                            Ok(settled.has(&prop(hold, "ownerID")?)
                                && valid_id(&hold.get("id"))
                                && only_id_and_owner(hold))
                        };
                        for member in super::super::for_of(&members)? {
                            let member_id = prop(&member, "id")?;
                            let known = released
                                .iter()
                                .find(|(id, _)| same_value_zero(id, &member_id))
                                .map(|(_, session)| session.clone());
                            let session = match known
                                .filter(|session| !matches!(session, W::Undefined | W::Null))
                            {
                                Some(session) => session,
                                None => repo.get(&ctx, key("sessions", &member_id)?).await?,
                            };
                            let holds = optional(&optional(&session, "nativeAdmission"), "holds");
                            let mut refuse = !truthy(&session)
                                || truthy(&session.get("pending"))
                                || !seq(&session.get("generation"), &member.get("generation"))
                                || !seq(&or_null(session.get("parentID")), &member.get("parentID"));
                            if !refuse {
                                refuse = match &holds {
                                    W::Undefined | W::Null => true,
                                    holds => {
                                        let mut some = false;
                                        for hold in array_method(holds, "some", "holds")? {
                                            if is_removal_hold(hold)? {
                                                some = true;
                                                break;
                                            }
                                        }
                                        !some
                                    }
                                };
                            }
                            if !refuse {
                                for hold in array_method(&holds, "some", "holds")? {
                                    if !is_removal_hold(hold)? && !is_settled_hold(hold)? {
                                        refuse = true;
                                        break;
                                    }
                                }
                            }
                            if refuse {
                                return Err(refused("native_removal_inheritance_invalid"));
                            }
                            let all = array_method(&holds, "filter", "holds")?;
                            let mut kept = Vec::new();
                            for hold in all {
                                if !is_settled_hold(hold)? {
                                    kept.push(hold.clone());
                                }
                            }
                            if kept.len() != all.len() {
                                let state = session.get("nativeAdmission");
                                let revision = plus_one(&state.get("revision"));
                                let update = spread_with(
                                    &session,
                                    vec![(
                                        "nativeAdmission",
                                        spread_with(
                                            &state,
                                            vec![("revision", revision), ("holds", W::Array(kept))],
                                        ),
                                    )],
                                );
                                match released
                                    .iter_mut()
                                    .find(|(id, _)| same_value_zero(id, &member_id))
                                {
                                    Some(entry) => entry.1 = update,
                                    None => released.push((member_id, update)),
                                }
                            }
                        }
                        inherited.push((intent_key.clone(), intent.clone()));
                        Ok(())
                    }
                    .await;
                    if let Err(reason) = step {
                        return Err(entries.close_throw(reason).await);
                    }
                }
                for (session_id, session) in &released {
                    repo.db.set(&key("sessions", session_id)?, session)?;
                }
                for (intent_key, intent) in &inherited {
                    repo.db.set(
                        intent_key,
                        &spread_with(intent, vec![("ownerID", input.get("ownerID"))]),
                    )?;
                }
                Ok(Resolution::Value(W::Number(inherited.len() as f64)))
            })
        })
    }

    /// `commitNativeRemoval(input)`: `locked(input.directory, …)`;
    /// `prepareNativeRemovalMembers` passes `{ ...input, prepareOnly: true }`.
    pub(crate) fn commit_native_removal(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                let intent_key = key("native-removals", &input.get("intentID"))?;
                let mut intent = repo.get(&ctx, intent_key).await?;
                if !truthy(&intent)
                    || !seq(&intent.get("ownerID"), &input.get("ownerID"))
                    || !seq_str(&intent.get("state"), "preparing")
                {
                    return Err(refused("native_removal_state_conflict"));
                }
                let listed = input.get("members");
                let invalid_tree = || refused("native_removal_tree_invalid");
                let W::Array(listed) = listed else {
                    return Err(invalid_tree());
                };
                if listed.is_empty() || listed.len() > 10_000 {
                    return Err(invalid_tree());
                }
                // `new Map(input.members.map((member) => [member.id, member]))`.
                let mut by_id: Vec<(W, W)> = Vec::new();
                for member in &listed {
                    let id = prop(member, "id")?;
                    match by_id
                        .iter_mut()
                        .find(|(known, _)| same_value_zero(known, &id))
                    {
                        Some(entry) => entry.1 = member.clone(),
                        None => by_id.push((id, member.clone())),
                    }
                }
                let find = |id: &W| {
                    by_id
                        .iter()
                        .find(|(known, _)| same_value_zero(known, id))
                        .map(|(_, member)| member.clone())
                };
                let root_id = intent.get("rootSessionID");
                if by_id.len() != listed.len() || find(&root_id).is_none() {
                    return Err(invalid_tree());
                }
                let root = repo.get(&ctx, key("sessions", &root_id)?).await?;
                // `intent.members.find(…)?.generation`, read only for a root that exists.
                let captured_root = || -> Result<W, W> {
                    for member in array_method(&intent.get("members"), "find", "intent.members")? {
                        if seq(&prop(member, "id")?, &root_id) {
                            return Ok(optional(member, "generation"));
                        }
                    }
                    Ok(W::Undefined)
                };
                if !truthy(&root)
                    || !seq(&root.get("generation"), &captured_root()?)
                    || truthy(&root.get("pending"))
                {
                    return Err(refused("native_removal_generation_changed"));
                }
                let mut members = Vec::new();
                let mut records = Vec::new();
                for member in &listed {
                    if !valid_id(&member.get("id"))
                        || !seq(&member.get("directory"), &input.get("directory"))
                    {
                        return Err(invalid_tree());
                    }
                    let mut seen = Seen::default();
                    let mut current = member.clone();
                    while !seq(&prop(&current, "id")?, &root_id) {
                        let parent = current.get("parentID");
                        if seen.has(&current.get("id")) || find(&parent).is_none() {
                            return Err(invalid_tree());
                        }
                        seen.add(current.get("id"));
                        current = find(&parent).unwrap_or(W::Undefined);
                    }
                    let mut session = repo.get(&ctx, key("sessions", &member.get("id"))?).await?;
                    let mut captured = W::Undefined;
                    for item in array_method(&intent.get("members"), "find", "intent.members")? {
                        if seq(&prop(item, "id")?, &member.get("id")) {
                            captured = item.clone();
                            break;
                        }
                    }
                    if truthy(&session)
                        && (truthy(&session.get("pending"))
                            || !seq(
                                &or_null(session.get("parentID")),
                                &or_null(member.get("parentID")),
                            )
                            || (truthy(&captured)
                                && !seq(&captured.get("generation"), &session.get("generation"))))
                    {
                        return Err(refused("native_removal_tree_changed"));
                    }
                    if matches!(session, W::Undefined | W::Null) {
                        session = object(vec![
                            ("id", member.get("id")),
                            ("parentID", or_null(member.get("parentID"))),
                            ("generation", W::Number(0.0)),
                            ("pending", W::Null),
                            ("directory", input.get("directory")),
                        ]);
                    }
                    members.push(object(vec![
                        ("id", member.get("id")),
                        ("parentID", or_null(member.get("parentID"))),
                        ("directory", input.get("directory")),
                        ("generation", session.get("generation")),
                    ]));
                    records.push(session);
                }
                // Authorization is checked after all asynchronous ledger reads, inside the
                // existing owner lock, immediately before sealing the terminal decision.
                let prepare_only = matches!(input.get("prepareOnly"), W::Bool(true));
                if !prepare_only {
                    match input.get("beforeCommit") {
                        W::Undefined | W::Null => super::super::await_undefined().await?,
                        func => {
                            super::super::await_call(call_input(&func, "input.beforeCommit"))
                                .await?;
                        }
                    }
                }
                for session in &mut records {
                    removal_hold(session, &intent)?;
                    repo.db
                        .set(&key("sessions", &session.get("id"))?, session)?;
                }
                set_field(&mut intent, "members", W::Array(members));
                set_field(
                    &mut intent,
                    "state",
                    text(if prepare_only {
                        "preparing"
                    } else {
                        "committed"
                    }),
                );
                repo.db
                    .set(&key("native-removals", &intent.get("id"))?, &intent)?;
                Ok(Resolution::Value(intent))
            })
        })
    }

    /// `acknowledgeNativeRemoval(input)`: `locked(input.directory, …)`.
    pub(crate) fn acknowledge_native_removal(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                let mut intent = repo
                    .get(&ctx, key("native-removals", &input.get("intentID"))?)
                    .await?;
                committed_member(&intent, &input)?;
                let disposition = disposition_of(&intent, &input)?;
                if !truthy(&disposition) {
                    return Err(refused("native_removal_disposition_missing"));
                }
                if stringify(&disposition.get("inboxIDs"))? != stringify(&input.get("inboxIDs"))?
                    || stringify(&disposition.get("pendingIDs"))?
                        != stringify(&input.get("pendingIDs"))?
                {
                    return Err(refused("native_removal_disposition_changed"));
                }
                let removed = prop(&intent, "removed")?;
                if !includes(&removed, &input.get("sessionID"), "intent.removed")? {
                    let mut list = array_method(&removed, "push", "intent.removed")?.to_vec();
                    list.push(input.get("sessionID"));
                    set_field(&mut intent, "removed", W::Array(list));
                    let mut session = repo
                        .get(&ctx, key("sessions", &input.get("sessionID"))?)
                        .await?;
                    let admission = prop(&session, "nativeAdmission")?;
                    set_field(
                        &mut session,
                        "nativeAdmission",
                        spread_with(&admission, vec![("continuations", W::Array(Vec::new()))]),
                    );
                    set_field(&mut session, "nativeRemoved", intent.get("id"));
                    repo.db
                        .set(&key("sessions", &input.get("sessionID"))?, &session)?;
                    repo.db
                        .set(&key("native-removals", &intent.get("id"))?, &intent)?;
                }
                Ok(Resolution::Value(intent))
            })
        })
    }

    /// `stageNativeRemovalMember(input)`: `locked(input.directory, …)`.
    pub(crate) fn stage_native_removal_member(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                let mut intent = repo
                    .get(&ctx, key("native-removals", &input.get("intentID"))?)
                    .await?;
                committed_member(&intent, &input)?;
                let previous = disposition_of(&intent, &input)?;
                let next = object(vec![
                    ("sessionID", input.get("sessionID")),
                    ("inboxIDs", input.get("inboxIDs")),
                    ("pendingIDs", input.get("pendingIDs")),
                ]);
                if truthy(&previous) && stringify(&previous)? != stringify(&next)? {
                    return Err(refused("native_removal_disposition_changed"));
                }
                if !truthy(&previous) {
                    let dispositions = intent.get("dispositions");
                    let mut list =
                        array_method(&dispositions, "push", "intent.dispositions")?.to_vec();
                    list.push(next);
                    set_field(&mut intent, "dispositions", W::Array(list));
                    repo.db
                        .set(&key("native-removals", &intent.get("id"))?, &intent)?;
                }
                Ok(Resolution::Value(intent))
            })
        })
    }

    /// `completeNativeRemoval(input)`: `locked(input.directory, …)`.
    pub(crate) fn complete_native_removal(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                let mut intent = repo
                    .get(&ctx, key("native-removals", &input.get("intentID"))?)
                    .await?;
                if !truthy(&intent)
                    || !seq(&intent.get("ownerID"), &input.get("ownerID"))
                    || !seq(
                        &length_of(&intent.get("removed"))?,
                        &length_of(&intent.get("members"))?,
                    )
                {
                    return Err(refused("native_removal_incomplete"));
                }
                set_field(&mut intent, "state", text("completed"));
                repo.db
                    .set(&key("native-removals", &intent.get("id"))?, &intent)?;
                Ok(Resolution::Value(intent))
            })
        })
    }

    /// `abandonQuietNativeRemoval(input)`: `locked(input.directory, …)`.
    pub(crate) fn abandon_quiet_native_removal(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        self.locked_body(input, ctx, label, |ctx, repo, input| {
            async_fn(async move {
                let intent = repo
                    .get(&ctx, key("native-removals", &input.get("intentID"))?)
                    .await?;
                if !truthy(&intent)
                    || !seq(&intent.get("ownerID"), &input.get("ownerID"))
                    || !truthy(&intent.get("quiet"))
                    || !seq_str(&intent.get("state"), "preparing")
                    || truthy(&length_of(&intent.get("dispositions"))?)
                    || truthy(&length_of(&intent.get("removed"))?)
                {
                    return Err(refused("native_removal_state_conflict"));
                }
                let mut owner = JsStr::from("native-removal:");
                owner.push_units(to_js_string(&intent.get("id")).units());
                let owner = W::String(owner);
                for member in super::super::for_of(&intent.get("members"))? {
                    let file = key("sessions", &prop(&member, "id")?)?;
                    let mut session = repo.get(&ctx, file.clone()).await?;
                    let state = optional(&session, "nativeAdmission");
                    if !truthy(&state) {
                        continue;
                    }
                    let revision = plus_one(&prop(&state, "revision")?);
                    let holds = prop(&state, "holds")?;
                    let mut kept = Vec::new();
                    for hold in array_method(&holds, "filter", "state.holds")? {
                        if !seq(&prop(hold, "ownerID")?, &owner) {
                            kept.push(hold.clone());
                        }
                    }
                    set_field(
                        &mut session,
                        "nativeAdmission",
                        spread_with(
                            &state,
                            vec![("revision", revision), ("holds", W::Array(kept))],
                        ),
                    );
                    repo.db.set(&file, &session)?;
                }
                repo.db
                    .remove(&key("native-removals", &intent.get("id"))?)?;
                Ok(Resolution::Value(W::Undefined))
            })
        })
    }

    /// `locked(input.directory, async (repo) => …)` with `input.directory`
    /// read where the call is made (a `null` input throws there).
    fn locked_body(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
        run: fn(Ctx, Repo, W) -> WPromise,
    ) -> Result<WPromise, W> {
        let directory = prop(input, "directory")?;
        let input = input.clone();
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                Ok(Resolution::Promise(run(
                    ctx.clone(),
                    repo.expect("a ledger"),
                    input.clone(),
                )))
            }),
            LockedOptions::default(),
        ))
    }
}

/// The removal-member check of `acknowledgeNativeRemoval` and
/// `stageNativeRemovalMember`: the intent committed, owned by the caller and
/// holding the member; the ID lists arrays of valid IDs.
fn committed_member(intent: &W, input: &W) -> Result<(), W> {
    let conflict = !truthy(intent)
        || !seq_str(&intent.get("state"), "committed")
        || !seq(&intent.get("ownerID"), &input.get("ownerID"))
        || {
            let members = intent.get("members");
            let mut some = false;
            for member in array_method(&members, "some", "intent.members")? {
                if seq(&prop(member, "id")?, &input.get("sessionID")) {
                    some = true;
                    break;
                }
            }
            !some
        };
    if conflict {
        return Err(refused("native_removal_state_conflict"));
    }
    let (inbox, pending) = (input.get("inboxIDs"), input.get("pendingIDs"));
    let W::Array(inbox) = inbox else {
        return Err(refused("invalid_capture_identity"));
    };
    let W::Array(pending) = pending else {
        return Err(refused("invalid_capture_identity"));
    };
    if inbox.iter().chain(pending.iter()).any(|id| !valid_id(id)) {
        return Err(refused("invalid_capture_identity"));
    }
    Ok(())
}

/// `intent.dispositions.find((item) => item.sessionID === input.sessionID)`.
fn disposition_of(intent: &W, input: &W) -> Result<W, W> {
    let dispositions = intent.get("dispositions");
    for item in array_method(&dispositions, "find", "intent.dispositions")? {
        if seq(&prop(item, "sessionID")?, &input.get("sessionID")) {
            return Ok(item.clone());
        }
    }
    Ok(W::Undefined)
}
