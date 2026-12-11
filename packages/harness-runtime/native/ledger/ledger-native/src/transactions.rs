//! The revert, redo and file-restore transactions of
//! `lib/session-mutations.js` (plan package L3h, first part):
//!
//! - the seam methods `prepareRevert` (`:2740-2804`), `settleRevert`
//!   (`:2805-2875`, the only caller of `materialize` with a `fence`, and of
//!   `fileRestoreProof` with the inputs its reconciliation found),
//!   `prepareRedo` (`:2876-2911`), `prepareFileRestore` (`:3004-3054`),
//!   `transaction` (`:3164`) and `updateTransaction` (`:3165-3183`).
//!
//! `pendingTransactions` and `capturedSessionState` are the read-only
//! methods of L3e (`ledger.rs`); `reconcile`, `materialize`,
//! `fileRestoreSelection` and `fileRestoreProof` are in `restore.rs`.
//!
//! A transaction record `settleRevert`'s `accept` mutates, and the
//! conflicts its `fence` adds to, are shared cells: the JavaScript reads
//! the same objects after `materialize` (`return tx.result`).
//!
//! `Array.prototype.sort` with `(a, b) => a.sequence - b.sequence` is a
//! stable sort by the sequence; a sequence that is not a number (the
//! comparator answering `NaN`, whose order depends on V8's TimSort) is
//! refused with `ledger_native_sort_unmodelled` rather than ordered
//! differently.
//!
//! One JavaScript async function is one `async_fn`, one `await` one
//! `.await`. The audit table is in the L3h report.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use ledger_core::js::JsStr;

use super::super::{
    Label, LockedOptions, Repo, await_call, body, for_of, includes, js, key, object, one_of, pair,
    prop, same_value_zero, seq, seq_str, spread_array, stringify, text, valid_id,
};
use super::restore::{Fence, set_add};
use super::{Ledger, under_input};
use crate::agen;
use crate::ctx::{Ctx, type_error};
use crate::git::change_error;
use crate::js::{Resolution, async_fn};
use crate::node::odb;
use crate::store::Values;
use crate::value::{JsError, Obj, W, js_min, to_js_string, to_number, truthy};
use crate::{Ret, WPromise};

// --- JavaScript semantics the transactions lean on ------------------------------

/// `changeError(code)` (status 409).
fn refused(code: &str) -> W {
    change_error(code, 409.0)
}

/// IsLessThan(a, b): `None` where the comparison is undefined (a `NaN`).
fn less_than(a: &W, b: &W) -> Option<bool> {
    if let (W::String(x), W::String(y)) = (a, b) {
        return Some(x.units() < y.units());
    }
    let (x, y) = (to_number(a), to_number(b));
    if x.is_nan() || y.is_nan() {
        None
    } else {
        Some(x < y)
    }
}

/// `a < b`.
fn lt(a: &W, b: &W) -> bool {
    less_than(a, b) == Some(true)
}

/// `a > b`.
fn gt(a: &W, b: &W) -> bool {
    less_than(b, a) == Some(true)
}

/// `a >= b`.
fn ge(a: &W, b: &W) -> bool {
    less_than(a, b) == Some(false)
}

/// `value ?? fallback`.
fn nullish(value: W, fallback: W) -> W {
    match value {
        W::Undefined | W::Null => fallback,
        value => value,
    }
}

/// `value?.name` (a primitive has no such own property here).
fn optional(value: &W, name: &str) -> W {
    match value {
        W::Undefined | W::Null => W::Undefined,
        value => value.get(name),
    }
}

/// `record.origins?.[sessionID] ?? record[field]`.
fn origin_or(record: &W, session_id: &W, field: &str) -> Result<W, W> {
    let origin = match prop(record, "origins")? {
        W::Object(origins) => origins
            .get_js(&to_js_string(session_id))
            .cloned()
            .unwrap_or(W::Undefined),
        _ => W::Undefined,
    };
    Ok(nullish(origin, record.get(field)))
}

/// `set.has(value)` of a `Set` held in insertion order.
fn has(set: &[W], value: &W) -> bool {
    set.iter().any(|known| same_value_zero(known, value))
}

/// `map.has(key)` of a `Map` held in insertion order.
fn map_has(map: &[(W, W)], key: &W) -> bool {
    map.iter().any(|(known, _)| same_value_zero(known, key))
}

/// `map.set(key, value)`: a known key keeps its place.
fn map_put(map: &mut Vec<(W, W)>, key: W, value: W) {
    match map
        .iter_mut()
        .find(|(known, _)| same_value_zero(known, &key))
    {
        Some(slot) => slot.1 = value,
        None => map.push((key, value)),
    }
}

/// `[...map.values()]`.
fn map_values(map: &[(W, W)]) -> W {
    W::Array(map.iter().map(|(_, value)| value.clone()).collect())
}

/// `object.name = value` (a known property keeps its place).
fn set_field(value: &mut W, name: &str, to: W) {
    if let W::Object(object) = value {
        object.set(JsStr::from(name), to);
    }
}

/// `session.generation++; session.pending = id;`.
fn fence_session(session: &mut W, id: &str) {
    let generation = to_number(&session.get("generation"));
    set_field(session, "generation", W::Number(generation + 1.0));
    set_field(session, "pending", text(id));
}

/// `session.nativeAdmission?.holds?.some(hold => hold.removalID)`.
fn removal_held(session: &W) -> Result<bool, W> {
    let holds = optional(&session.get("nativeAdmission"), "holds");
    match holds {
        W::Undefined | W::Null => Ok(false),
        W::Array(items) => {
            for hold in &items {
                if truthy(&prop(hold, "removalID")?) {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        _ => Err(type_error(
            "session.nativeAdmission?.holds?.some is not a function",
        )),
    }
}

/// `list.length` of a value read from a record (`undefined` where it has none).
fn length_of(value: &W) -> W {
    match value {
        W::Undefined | W::Null => W::Undefined,
        W::Array(items) => W::Number(items.len() as f64),
        W::String(text) => W::Number(text.units().len() as f64),
        other => other.get("length"),
    }
}

/// `list.at(-1)` (`what` names the list in V8's message).
fn last_of(list: &W, what: &str) -> Result<W, W> {
    match list {
        W::Array(items) => Ok(items.last().cloned().unwrap_or(W::Undefined)),
        W::String(text) => Ok(match text.units().last() {
            Some(unit) => W::String(JsStr::from_units(vec![*unit])),
            None => W::Undefined,
        }),
        W::Undefined | W::Null => Err(prop(list, "at").err().unwrap_or(W::Undefined)),
        _ => Err(type_error(&format!("{what}.at is not a function"))),
    }
}

/// `items.sort((a, b) => a.sequence - b.sequence)`: stable, by sequence.
fn sort_by_sequence(items: &mut Vec<W>) -> Result<(), W> {
    // One element: the comparator is never called.
    if items.len() < 2 {
        return Ok(());
    }
    let mut keyed = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        let sequence = to_number(&prop(&item, "sequence")?);
        keyed.push((sequence, item));
    }
    if keyed.iter().any(|(sequence, _)| sequence.is_nan()) {
        let mut error = JsError::new("Error", "ledger_native_sort_unmodelled");
        error.set_field("code", text("ledger_native_sort_unmodelled"));
        return Err(W::Error(Rc::new(error)));
    }
    // `a - b` of two equal infinities is `NaN`, which the sort reads as equal.
    keyed.sort_by(|(a, _), (b, _)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    items.extend(keyed.into_iter().map(|(_, item)| item));
    Ok(())
}

/// `` `transactions/${id}/operations` ``.
fn operations_prefix(id: &W) -> W {
    let mut prefix = js("transactions/");
    prefix.push_units(to_js_string(id).units());
    prefix.push_str("/operations");
    W::String(prefix)
}

/// `for await (const { value } of repo.db.entries(prefix)) list.push(value)`.
// port: inline await (the for await loop of the caller, not a JavaScript function)
async fn all_values(ctx: &Ctx, repo: &Repo, prefix: &str) -> Result<Vec<W>, W> {
    let mut values = Vec::new();
    let entries = agen::for_await(repo.db.entries(ctx, &text(prefix)));
    while let Some(entry) = entries.next().await? {
        values.push(entry.get("value"));
    }
    Ok(values)
}

/// `/^[a-f0-9]{64}$/.test(value)` of a string.
fn hex64(value: &W) -> bool {
    matches!(value, W::String(text) if text.units().len() == 64
        && text.units().iter().all(|unit| matches!(*unit, 0x30..=0x39 | 0x61..=0x66)))
}

/// The input checks `prepareFileRestore` and `fileRestoreSelection` share.
fn invalid_selection(input: &W) -> Result<bool, W> {
    let calls = input.get("calls");
    if !valid_id(&input.get("sessionID"))
        || !valid_id(&input.get("revision"))
        || !matches!(&calls, W::Array(items) if !items.is_empty())
    {
        return Ok(true);
    }
    for call in for_of(&calls)? {
        if !valid_id(&prop(&call, "sessionID")?)
            || !valid_id(&prop(&call, "callID")?)
            || !valid_id(&prop(&call, "messageID")?)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `input.calls.map((call) => [call.sessionID, call.messageID, call.callID]).sort()`.
fn sorted_calls(calls: &W) -> Result<W, W> {
    let mut shown: Vec<(JsStr, W)> = Vec::new();
    for call in for_of(calls)? {
        let triple = vec![
            prop(&call, "sessionID")?,
            prop(&call, "messageID")?,
            prop(&call, "callID")?,
        ];
        let mut joined = JsStr::new();
        for (index, part) in triple.iter().enumerate() {
            if index > 0 {
                joined.push_str(",");
            }
            if !matches!(part, W::Undefined | W::Null) {
                joined.push_units(to_js_string(part).units());
            }
        }
        shown.push((joined, W::Array(triple)));
    }
    shown.sort_by(|(a, _), (b, _)| a.units().cmp(b.units()));
    Ok(W::Array(shown.into_iter().map(|(_, call)| call).collect()))
}

/// `digest(Buffer.from(JSON.stringify(value)))`.
fn digest_of(value: &W) -> Result<W, W> {
    let serialized = stringify(value)?.unwrap_or_default();
    Ok(text(&odb::sha256_hex(&serialized.to_utf8())))
}

/// `transitions[phase]?.includes(next)` of `updateTransaction`'s literal.
fn transition_allowed(phase: &W, next: &W) -> Result<bool, W> {
    let allowed: &[&str] = match to_js_string(phase).to_string_lossy().as_str() {
        "prepared" => &["stopped", "restoring"],
        "stopped" => &["conversation", "restoring"],
        "conversation" => &["files", "restoring"],
        "restoring" => &["restoring"],
        "files" => &[],
        // `Object.prototype`'s properties: present, and not arrays.
        "constructor"
        | "__proto__"
        | "__defineGetter__"
        | "__defineSetter__"
        | "__lookupGetter__"
        | "__lookupSetter__"
        | "hasOwnProperty"
        | "isPrototypeOf"
        | "propertyIsEnumerable"
        | "toString"
        | "valueOf"
        | "toLocaleString" => {
            return Err(type_error(
                "transitions[tx.phase]?.includes is not a function",
            ));
        }
        _ => return Ok(false),
    };
    Ok(one_of(next, allowed))
}

/// `tx.targets.some((target) => input.boundaries.filter((item) => item.id === target.id).length !== 1)`.
fn boundaries_mismatch(targets: &W, boundaries: &W) -> Result<bool, W> {
    let W::Array(targets) = targets else {
        return Err(type_error("tx.targets.some is not a function"));
    };
    let items = match boundaries {
        W::Array(items) => items.as_slice(),
        _ => &[],
    };
    for target in targets {
        let mut count = 0usize;
        for item in items {
            if seq(&prop(item, "id")?, &prop(target, "id")?) {
                count += 1;
            }
        }
        if count != 1 {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Ledger {
    /// `prepareRevert(input)`: `locked(input.directory, …)`.
    pub(crate) fn prepare_revert(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = prop(input, "directory")?;
        let input = input.clone();
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ctx, input) = (ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    let session_id = input.get("sessionID");
                    let scope = input.get("scope");
                    let prompt = repo
                        .get(
                            &ctx,
                            key("prompts", &pair(&session_id, &input.get("messageID")))?,
                        )
                        .await?;
                    if !truthy(&prompt) || truthy(&prompt.get("provisional")) {
                        return Err(refused("mutation_history_unavailable"));
                    }
                    let sequence = prompt.get("sequence");
                    let pending = optional(
                        &repo.get(&ctx, key("sessions", &session_id)?).await?,
                        "pending",
                    );
                    if truthy(&pending) {
                        let previous = repo.get(&ctx, key("transactions", &pending)?).await?;
                        if truthy(&previous)
                            && !truthy(&previous.get("redo"))
                            && seq(&previous.get("boundarySequence"), &sequence)
                            && seq(
                                &previous.get("scope"),
                                &nullish(scope.clone(), text("tree")),
                            )
                        {
                            return Ok(Resolution::Value(previous));
                        }
                        return Err(refused("session_reverting"));
                    }
                    if truthy(&prompt.get("reverted")) {
                        let receipt = repo.get(&ctx, key("last-reverts", &session_id)?).await?;
                        let ids = optional(&receipt, "ids");
                        let length = length_of(&ids);
                        let previous = if truthy(&length) {
                            let last = last_of(&ids, "receipt.ids")?;
                            repo.get(&ctx, key("transactions", &last)?).await?
                        } else {
                            length
                        };
                        // A delayed retry of a later boundary must not reveal messages while
                        // leaving their operations disabled by an earlier completed Revert.
                        if !seq_str(&optional(&previous, "state"), "committed")
                            || truthy(&previous.get("redo"))
                            || gt(&previous.get("boundarySequence"), &sequence)
                        {
                            return Err(refused("mutation_history_unavailable"));
                        }
                        if lt(&previous.get("boundarySequence"), &sequence)
                            || seq_str(&nullish(previous.get("scope"), text("tree")), "tree")
                            || seq_str(&scope, "session")
                        {
                            return Ok(Resolution::Value(previous));
                        }
                        // The same boundary may deliberately expand from session-only to tree.
                        // Keep the root boundary and select the still-active descendant work.
                    }
                    let mut members: Vec<W> = vec![session_id.clone()];
                    let mut sessions = all_values(&ctx, &repo, "sessions").await?;
                    let mut root = W::Undefined;
                    // port: for-of over an awaited value
                    for session in &sessions {
                        if seq(&prop(session, "id")?, &session_id) {
                            root = session.clone();
                            break;
                        }
                    }
                    if truthy(&optional(&root, "nativeRemoved")) {
                        return Err(refused("native_session_removed"));
                    }
                    if !seq_str(&scope, "session") {
                        let mut grew = true;
                        while grew {
                            grew = false;
                            // port: for-of over an awaited value
                            for session in &sessions {
                                if !truthy(&prop(session, "nativeRemoved")?)
                                    && has(&members, &session.get("parentID"))
                                    && !has(&members, &session.get("id"))
                                {
                                    members.push(session.get("id"));
                                    grew = true;
                                }
                            }
                        }
                    }
                    let mut selected: Vec<W> = Vec::new();
                    let mut targets: Vec<(W, W)> = vec![(
                        session_id.clone(),
                        object(vec![
                            ("id", session_id.clone()),
                            ("targetMessageID", input.get("messageID")),
                        ]),
                    )];
                    let mut prompts = Vec::new();
                    {
                        let entries = agen::for_await(repo.db.entries(&ctx, &text("prompts")));
                        while let Some(entry) = entries.next().await? {
                            let value = entry.get("value");
                            let keep = match prop(&value, "provisional") {
                                Ok(provisional) => {
                                    !truthy(&provisional) && has(&members, &value.get("sessionID"))
                                }
                                Err(reason) => return Err(entries.close_throw(reason).await),
                            };
                            if keep {
                                prompts.push(value);
                            }
                        }
                    }
                    sort_by_sequence(&mut prompts)?;
                    for candidate in &prompts {
                        if ge(&origin_or(candidate, &session_id, "sequence")?, &sequence)
                            && !map_has(&targets, &candidate.get("sessionID"))
                        {
                            map_put(
                                &mut targets,
                                candidate.get("sessionID"),
                                object(vec![
                                    ("id", candidate.get("sessionID")),
                                    ("targetMessageID", candidate.get("messageID")),
                                ]),
                            );
                        }
                    }
                    let mut operations = all_values(&ctx, &repo, "operations").await?;
                    sort_by_sequence(&mut operations)?;
                    // port: for-of over an awaited value
                    for op in &operations {
                        let op_scope = op.get("scope");
                        if !truthy(&prop(op, "active")?)
                            || !has(&members, &optional(&op_scope, "sessionID"))
                            || lt(&origin_or(op, &session_id, "sequence")?, &sequence)
                            || (seq(&prop(&op_scope, "sessionID")?, &session_id)
                                && lt(
                                    &nullish(op.get("promptSequence"), op.get("sequence")),
                                    &sequence,
                                ))
                        {
                            continue;
                        }
                        selected.push(op.get("id"));
                        let owner = prop(&op_scope, "sessionID")?;
                        if !map_has(&targets, &owner) {
                            map_put(
                                &mut targets,
                                owner.clone(),
                                object(vec![
                                    ("id", owner),
                                    ("targetMessageID", op_scope.get("messageID")),
                                    ("callID", op_scope.get("callID")),
                                ]),
                            );
                        }
                    }
                    let id = crate::seams::draw_uuid("transaction");
                    repo.db.remove(&key("last-redos", &session_id)?)?;
                    // port: for-of over an awaited value
                    for session in &mut sessions {
                        if !has(&members, &prop(session, "id")?) {
                            continue;
                        }
                        if truthy(&session.get("pending")) {
                            return Err(refused("session_reverting"));
                        }
                        if removal_held(session)? {
                            return Err(refused("native_removal_in_progress"));
                        }
                        fence_session(session, &id);
                        repo.db
                            .set(&key("sessions", &session.get("id"))?, session)?;
                    }
                    let tx = object(vec![
                        ("id", text(&id)),
                        ("rootSessionID", session_id.clone()),
                        ("boundarySequence", sequence),
                        ("state", text("prepared")),
                        ("phase", text("prepared")),
                        ("scope", nullish(scope, text("tree"))),
                        ("targets", map_values(&targets)),
                        ("members", W::Array(members)),
                        ("redo", W::Bool(false)),
                    ]);
                    repo.db
                        .set_list(
                            &ctx,
                            &operations_prefix(&text(&id)),
                            Values::Array(selected),
                            false,
                            0.0,
                            None,
                        )
                        .await?;
                    repo.db.set(&key("transactions", &text(&id))?, &tx)?;
                    Ok(Resolution::Value(tx))
                })))
            }),
            LockedOptions::default(),
        ))
    }

    /// `settleRevert(input)`: `locked(input.directory, …)`.
    pub(crate) fn settle_revert(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = prop(input, "directory")?;
        let (ledger, input) = (self.clone(), input.clone());
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ledger, ctx, input) = (ledger.clone(), ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    let read = repo
                        .get(&ctx, key("transactions", &input.get("transactionID"))?)
                        .await?;
                    if !truthy(&read) {
                        return Err(refused("revert_unavailable"));
                    }
                    let commit = input.get("commit");
                    let cancel_unstarted = truthy(&input.get("cancelUnstarted"));
                    // Cold startup may abandon only a fence that never changed conversation or files.
                    if cancel_unstarted
                        && (!matches!(commit, W::Bool(false))
                            || !seq_str(&read.get("state"), "prepared")
                            || !seq_str(&read.get("phase"), "prepared")
                            || !read.get("boundaries").is_undefined()
                            || !read.get("kind").is_undefined())
                    {
                        return Err(refused("mutation_recovery_required"));
                    }
                    if cancel_unstarted {
                        let members = read.get("members");
                        let entries = agen::for_await(repo.db.entries(&ctx, &text("leases")));
                        while let Some(entry) = entries.next().await? {
                            let lease = entry.get("value");
                            let step: Result<bool, W> = (|| {
                                // `tx.members.includes` is read before its argument.
                                prop(&members, "includes")?;
                                let scope = prop(&lease, "scope")?;
                                Ok(includes(
                                    &members,
                                    &optional(&scope, "sessionID"),
                                    "tx.members",
                                )? && (!one_of(
                                    &prop(&lease, "state")?,
                                    &["published", "cancelled"],
                                ) || truthy(&lease.get("cleanupPending"))))
                            })();
                            match step {
                                Ok(false) => {}
                                Ok(true) => {
                                    return Err(entries
                                        .close_throw(refused("mutation_termination_unconfirmed"))
                                        .await);
                                }
                                Err(reason) => return Err(entries.close_throw(reason).await),
                            }
                        }
                    }
                    if seq_str(&read.get("state"), "committed") {
                        return Ok(Resolution::Value(read.get("result")));
                    }
                    if !seq_str(&read.get("state"), "prepared") {
                        return Err(refused("revert_unavailable"));
                    }
                    let tx = Rc::new(RefCell::new(read));
                    let field = |name: &str| tx.borrow().get(name);
                    let mut documents: Vec<(W, W)> = Vec::new();
                    let conflicts: Rc<RefCell<Vec<W>>> = Rc::new(RefCell::new(Vec::new()));
                    let fenced: Rc<RefCell<HashSet<String>>> =
                        Rc::new(RefCell::new(HashSet::new()));
                    let mut inputs: Rc<HashSet<String>> = Rc::new(HashSet::new());
                    let files_kind = seq_str(&field("kind"), "files");
                    if truthy(&commit) {
                        inputs = ledger.reconcile(&ctx, &repo, None).await?;
                        if files_kind && truthy(&field("proof")) {
                            let staged = crate::js::Promise::all(
                                ["operations", "files", "runs", "revisions"]
                                    .iter()
                                    .map(|prefix| {
                                        Resolution::Promise(repo.db.staged(&ctx, &text(prefix)))
                                    })
                                    .collect(),
                            )
                            .await?;
                            if staged.iter().any(|rows| truthy(&length_of(rows))) {
                                return Err(refused("restore_proof_stale"));
                            }
                            let proof_input = object(vec![
                                ("sessionID", field("rootSessionID")),
                                ("revision", field("proofRevision")),
                                ("redo", field("redo")),
                                ("calls", field("proofCalls")),
                            ]);
                            let selection = ledger
                                .file_restore_selection(&ctx, Some(repo.clone()), &proof_input)
                                .await?;
                            let proof = ledger
                                .file_restore_proof(
                                    &ctx,
                                    &repo,
                                    &proof_input,
                                    selection.operations.clone(),
                                    inputs.clone(),
                                )
                                .await?;
                            let stored = field("proof");
                            if !seq(&proof.get("version"), &stored.get("version"))
                                || !seq(&proof.get("digest"), &stored.get("digest"))
                            {
                                return Err(refused("restore_proof_stale"));
                            }
                        }
                        let redo = truthy(&field("redo"));
                        let listed =
                            agen::for_await(repo.db.list(&ctx, &operations_prefix(&field("id"))));
                        while let Some(id) = listed.next().await? {
                            let step: Result<(), W> = async {
                                let mut op = repo.get(&ctx, key("operations", &id)?).await?;
                                if !truthy(&op) {
                                    return Err(refused("invalid_change_record"));
                                }
                                let op_conflicts = op.get("conflicts");
                                if truthy(&op_conflicts) {
                                    let rows = agen::for_await(repo.db.list(&ctx, &op_conflicts));
                                    while let Some(row) = rows.next().await? {
                                        match prop(&row, "path") {
                                            Ok(path) => conflicts
                                                .borrow_mut()
                                                .push(object(vec![("path", path)])),
                                            Err(reason) => {
                                                return Err(rows.close_throw(reason).await);
                                            }
                                        }
                                    }
                                }
                                if files_kind {
                                    set_field(&mut op, "fileUndone", W::Bool(!redo));
                                } else {
                                    set_field(&mut op, "active", field("redo"));
                                }
                                repo.db.set(&key("operations", &id)?, &op)?;
                                for file in for_of(&op.get("files"))? {
                                    let doc = repo.get(&ctx, key("files", &file)?).await?;
                                    map_put(&mut documents, file, doc);
                                }
                                Ok(())
                            }
                            .await;
                            if let Err(reason) = step {
                                return Err(listed.close_throw(reason).await);
                            }
                        }
                        if !files_kind {
                            let (members, root, boundary) = (
                                field("members"),
                                field("rootSessionID"),
                                field("boundarySequence"),
                            );
                            let entries = agen::for_await(repo.db.entries(&ctx, &text("prompts")));
                            while let Some(entry) = entries.next().await? {
                                let step: Result<(), W> = (|| {
                                    let (prompt_key, mut prompt) =
                                        (entry.get("key"), entry.get("value"));
                                    if !truthy(&prop(&prompt, "provisional")?)
                                        && includes(
                                            &members,
                                            &prompt.get("sessionID"),
                                            "tx.members",
                                        )?
                                        && ge(&origin_or(&prompt, &root, "sequence")?, &boundary)
                                    {
                                        set_field(&mut prompt, "reverted", W::Bool(!redo));
                                        repo.db.set(&prompt_key, &prompt)?;
                                    }
                                    Ok(())
                                })();
                                if let Err(reason) = step {
                                    return Err(entries.close_throw(reason).await);
                                }
                            }
                        }
                    }
                    let accept: Rc<dyn Fn(W) -> Ret> = {
                        let (tx, conflicts, repo, ctx, commit) = (
                            tx.clone(),
                            conflicts.clone(),
                            repo.clone(),
                            ctx.clone(),
                            commit.clone(),
                        );
                        Rc::new(move |files: W| {
                            let (tx, conflicts, repo, ctx, commit) = (
                                tx.clone(),
                                conflicts.clone(),
                                repo.clone(),
                                ctx.clone(),
                                commit.clone(),
                            );
                            Ok(Resolution::Promise(async_fn(async move {
                                let committed = truthy(&commit);
                                let state = text(if committed { "committed" } else { "cancelled" });
                                let redo = truthy(&tx.borrow().get("redo"));
                                {
                                    let mut record = tx.borrow_mut();
                                    set_field(&mut record, "state", state.clone());
                                    set_field(&mut record, "phase", state);
                                    let mut result = vec![
                                        ("files", files),
                                        ("sessions", record.get("targets")),
                                        (
                                            "redoAvailable",
                                            if committed {
                                                W::Bool(!redo)
                                            } else {
                                                commit.clone()
                                            },
                                        ),
                                    ];
                                    let conflicts = conflicts.borrow();
                                    if !conflicts.is_empty() {
                                        result.push(("outcome", text("partial")));
                                        result.push(("conflicts", W::Array(conflicts.clone())));
                                    }
                                    set_field(&mut record, "result", object(result));
                                }
                                let (id, members, kind, root) = {
                                    let record = tx.borrow();
                                    repo.db
                                        .set(&key("transactions", &record.get("id"))?, &record)?;
                                    (
                                        record.get("id"),
                                        record.get("members"),
                                        record.get("kind"),
                                        record.get("rootSessionID"),
                                    )
                                };
                                for member in for_of(&members)? {
                                    let mut session =
                                        repo.get(&ctx, key("sessions", &member)?).await?;
                                    if seq(&optional(&session, "pending"), &id) {
                                        set_field(&mut session, "pending", W::Null);
                                        repo.db.set(&key("sessions", &member)?, &session)?;
                                    }
                                }
                                if committed && seq_str(&kind, "files") {
                                    return Ok(Resolution::Value(W::Undefined));
                                }
                                if committed && !redo {
                                    let previous =
                                        repo.get(&ctx, key("last-reverts", &root)?).await?;
                                    let mut ids = spread_array(&nullish(
                                        optional(&previous, "ids"),
                                        W::Array(Vec::new()),
                                    ))?;
                                    ids.push(id);
                                    repo.db.set(
                                        &key("last-reverts", &root)?,
                                        &object(vec![("ids", W::Array(ids))]),
                                    )?;
                                } else if committed {
                                    repo.db.remove(&key("last-reverts", &root)?)?;
                                    repo.db.set(
                                        &key("last-redos", &root)?,
                                        &object(vec![("id", id)]),
                                    )?;
                                }
                                Ok(Resolution::Value(W::Undefined))
                            })))
                        })
                    };
                    if truthy(&commit) {
                        let fence: Fence = {
                            let (conflicts, fenced, inputs) =
                                (conflicts.clone(), fenced.clone(), inputs.clone());
                            Rc::new(move |file: &W| {
                                let path = to_js_string(file).to_string_lossy();
                                if !under_input(&path, &inputs) {
                                    return false;
                                }
                                if fenced.borrow_mut().insert(path) {
                                    conflicts.borrow_mut().push(object(vec![
                                        ("path", file.clone()),
                                        ("code", text("ignored_input")),
                                    ]));
                                }
                                true
                            })
                        };
                        let values: Vec<W> = documents.iter().map(|(_, doc)| doc.clone()).collect();
                        ledger
                            .materialize(&ctx, &repo, values, Some(accept), Some(fence))
                            .await?;
                    } else {
                        await_call(accept(W::Array(Vec::new()))).await?;
                    }
                    let result = tx.borrow().get("result");
                    Ok(Resolution::Value(result))
                })))
            }),
            LockedOptions::default(),
        ))
    }

    /// `prepareRedo(input)`: `locked(input.directory, …)`.
    pub(crate) fn prepare_redo(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = prop(input, "directory")?;
        let input = input.clone();
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ctx, input) = (ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    let session_id = input.get("sessionID");
                    let session = repo.get(&ctx, key("sessions", &session_id)?).await?;
                    if truthy(&optional(&session, "nativeRemoved")) {
                        return Err(refused("native_session_removed"));
                    }
                    let pending = optional(
                        &repo.get(&ctx, key("sessions", &session_id)?).await?,
                        "pending",
                    );
                    if truthy(&pending) {
                        let previous = repo.get(&ctx, key("transactions", &pending)?).await?;
                        if truthy(&optional(&previous, "redo"))
                            && seq(&previous.get("rootSessionID"), &session_id)
                        {
                            return Ok(Resolution::Value(previous));
                        }
                        return Err(refused("session_reverting"));
                    }
                    let last = repo.get(&ctx, key("last-reverts", &session_id)?).await?;
                    if !truthy(&length_of(&optional(&last, "ids"))) {
                        let receipt = repo.get(&ctx, key("last-redos", &session_id)?).await?;
                        let completed = if truthy(&receipt) {
                            repo.get(&ctx, key("transactions", &receipt.get("id"))?)
                                .await?
                        } else {
                            receipt
                        };
                        if seq_str(&optional(&completed, "state"), "committed")
                            && truthy(&completed.get("redo"))
                        {
                            return Ok(Resolution::Value(completed));
                        }
                        return Err(refused("redo_unavailable"));
                    }
                    let mut operations: Vec<W> = Vec::new();
                    let mut members: Vec<W> = Vec::new();
                    let mut targets: Vec<(W, W)> = Vec::new();
                    let mut boundary = f64::INFINITY;
                    for previous_id in for_of(&last.get("ids"))? {
                        let previous = repo.get(&ctx, key("transactions", &previous_id)?).await?;
                        if !truthy(&previous)
                            || !seq_str(&previous.get("state"), "committed")
                            || truthy(&previous.get("redo"))
                        {
                            return Err(refused("redo_unavailable"));
                        }
                        let listed =
                            agen::for_await(repo.db.list(&ctx, &operations_prefix(&previous_id)));
                        while let Some(op) = listed.next().await? {
                            set_add(&mut operations, op);
                        }
                        for member in for_of(&previous.get("members"))? {
                            set_add(&mut members, member);
                        }
                        for target in for_of(&previous.get("targets"))? {
                            map_put(&mut targets, prop(&target, "id")?, target);
                        }
                        boundary = js_min(boundary, to_number(&previous.get("boundarySequence")));
                    }
                    let id = crate::seams::draw_uuid("transaction");
                    let tx = object(vec![
                        ("id", text(&id)),
                        ("rootSessionID", session_id.clone()),
                        ("members", W::Array(members.clone())),
                        ("targets", map_values(&targets)),
                        ("boundarySequence", W::Number(boundary)),
                        ("redo", W::Bool(true)),
                        ("state", text("prepared")),
                        ("phase", text("prepared")),
                    ]);
                    for member in &members {
                        let mut session = repo.get(&ctx, key("sessions", member)?).await?;
                        if truthy(&prop(&session, "pending")?) {
                            return Err(refused("session_reverting"));
                        }
                        if truthy(&session.get("nativeRemoved")) || removal_held(&session)? {
                            return Err(refused("native_removal_in_progress"));
                        }
                        fence_session(&mut session, &id);
                        repo.db.set(&key("sessions", member)?, &session)?;
                    }
                    repo.db
                        .set_list(
                            &ctx,
                            &operations_prefix(&text(&id)),
                            Values::Array(operations),
                            false,
                            0.0,
                            None,
                        )
                        .await?;
                    repo.db.set(&key("transactions", &text(&id))?, &tx)?;
                    Ok(Resolution::Value(tx))
                })))
            }),
            LockedOptions::default(),
        ))
    }

    /// `prepareFileRestore(input)`: `locked(input.directory, …)`.
    pub(crate) fn prepare_file_restore(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = prop(input, "directory")?;
        let (ledger, input) = (self.clone(), input.clone());
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ledger, ctx, input) = (ledger.clone(), ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    if invalid_selection(&input)? {
                        return Err(refused("mutation_history_unavailable"));
                    }
                    let (session_id, revision) = (input.get("sessionID"), input.get("revision"));
                    let redo = matches!(input.get("redo"), W::Bool(true));
                    let identity = stringify(&W::Array(vec![
                        session_id.clone(),
                        revision.clone(),
                        W::Bool(redo),
                    ]))?
                    .map_or(W::Undefined, W::String);
                    let receipt = repo.get(&ctx, key("file-restores", &identity)?).await?;
                    let fingerprint = digest_of(&sorted_calls(&input.get("calls"))?)?;
                    let mut previous = W::Undefined;
                    if truthy(&receipt) {
                        if !seq(&receipt.get("fingerprint"), &fingerprint) {
                            return Err(refused("capture_identity_mismatch"));
                        }
                        previous = repo
                            .get(&ctx, key("transactions", &receipt.get("id"))?)
                            .await?;
                        if !truthy(&previous) {
                            return Err(refused("mutation_recovery_failed"));
                        }
                    }
                    let selection = ledger
                        .file_restore_selection(&ctx, Some(repo.clone()), &input)
                        .await?;
                    let given = input.get("proof");
                    let shaped = seq(&optional(&given, "version"), &W::Number(1.0))
                        && hex64(&given.get("digest"))
                        && crate::value::own_entries(&given)
                            .iter()
                            .all(|(name, _)| *name == js("version") || *name == js("digest"));
                    if !shaped {
                        return Err(refused("restore_proof_stale"));
                    }
                    // Cached idempotence never substitutes for current exact call identities.
                    if truthy(&previous) && !seq_str(&previous.get("state"), "cancelled") {
                        let stored = previous.get("proof");
                        if truthy(&stored)
                            && (!seq(&given.get("version"), &stored.get("version"))
                                || !seq(&given.get("digest"), &stored.get("digest")))
                        {
                            return Err(refused("restore_proof_stale"));
                        }
                        return Ok(Resolution::Value(previous));
                    }
                    let proof = ledger
                        .file_restore_proof(
                            &ctx,
                            &repo,
                            &input,
                            selection.operations.clone(),
                            Rc::new(HashSet::new()),
                        )
                        .await?;
                    if !seq(&given.get("version"), &proof.get("version"))
                        || !seq(&given.get("digest"), &proof.get("digest"))
                    {
                        return Err(refused("restore_proof_stale"));
                    }
                    let id = crate::seams::draw_uuid("transaction");
                    // A hidden descendant may still publish through an older parent call.
                    // Fence the entire selected review tree before waiting for termination.
                    let mut members = selection.members.clone();
                    let descendants = all_values(&ctx, &repo, "sessions").await?;
                    let mut grew = true;
                    while grew {
                        grew = false;
                        // port: for-of over an awaited value
                        for session in &descendants {
                            if has(&members, &prop(session, "parentID")?)
                                && !has(&members, &session.get("id"))
                            {
                                members.push(session.get("id"));
                                grew = true;
                            }
                        }
                    }
                    for member in &members {
                        let mut session = repo.get(&ctx, key("sessions", member)?).await?;
                        if !truthy(&session) || truthy(&session.get("pending")) {
                            return Err(refused("session_reverting"));
                        }
                        if truthy(&session.get("nativeRemoved")) || removal_held(&session)? {
                            return Err(refused("native_removal_in_progress"));
                        }
                        fence_session(&mut session, &id);
                        repo.db.set(&key("sessions", member)?, &session)?;
                    }
                    let mut tx = Obj::with(vec![
                        ("id", text(&id)),
                        ("kind", text("files")),
                        ("rootSessionID", session_id.clone()),
                        ("members", W::Array(members)),
                        ("targets", W::Array(Vec::new())),
                        ("boundarySequence", W::Number(0.0)),
                        ("redo", W::Bool(redo)),
                        ("state", text("prepared")),
                        ("phase", text("prepared")),
                    ]);
                    if truthy(&given) {
                        tx.put("proof", given);
                        tx.put("proofRevision", revision);
                        tx.put("proofCalls", input.get("calls"));
                    }
                    let tx = W::Object(tx);
                    repo.db
                        .set_list(
                            &ctx,
                            &operations_prefix(&text(&id)),
                            Values::Array((*selection.operations).clone()),
                            false,
                            0.0,
                            None,
                        )
                        .await?;
                    repo.db.set(&key("transactions", &text(&id))?, &tx)?;
                    repo.db.set(
                        &key("file-restores", &identity)?,
                        &object(vec![("id", text(&id)), ("fingerprint", fingerprint)]),
                    )?;
                    Ok(Resolution::Value(tx))
                })))
            }),
            LockedOptions::default(),
        ))
    }

    /// `transaction(input)`: `locked(input.directory, (repo) => repo.db.get(…))`
    /// (a body that is not async: the promise of the read is its value).
    pub(crate) fn transaction(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = prop(input, "directory")?;
        let input = input.clone();
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(repo.get(
                    ctx,
                    key("transactions", &input.get("transactionID"))?,
                )))
            }),
            LockedOptions::default(),
        ))
    }

    /// `updateTransaction(input)`: `locked(input.directory, …)`.
    pub(crate) fn update_transaction(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = prop(input, "directory")?;
        let input = input.clone();
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ctx, input) = (ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    let mut tx = repo
                        .get(&ctx, key("transactions", &input.get("transactionID"))?)
                        .await?;
                    if !truthy(&tx) || !seq_str(&tx.get("state"), "prepared") {
                        return Err(refused("revert_unavailable"));
                    }
                    if !seq(&input.get("expectedPhase"), &tx.get("phase")) {
                        return Err(refused("revert_phase_mismatch"));
                    }
                    let phase = input.get("phase");
                    if !transition_allowed(&tx.get("phase"), &phase)? {
                        return Err(refused("revert_phase_mismatch"));
                    }
                    let boundaries = input.get("boundaries");
                    if truthy(&boundaries) {
                        let invalid = truthy(&tx.get("boundaries"))
                            || !matches!(boundaries, W::Array(_))
                            || !seq(&length_of(&boundaries), &{
                                let targets = tx.get("targets");
                                prop(&targets, "length")?;
                                length_of(&targets)
                            })
                            || boundaries_mismatch(&tx.get("targets"), &boundaries)?;
                        if invalid {
                            return Err(refused("invalid_revert_boundaries"));
                        }
                        set_field(&mut tx, "boundaries", boundaries);
                    }
                    if seq_str(&phase, "conversation") && !truthy(&tx.get("boundaries")) {
                        return Err(refused("invalid_revert_boundaries"));
                    }
                    set_field(&mut tx, "phase", phase);
                    repo.db.set(&key("transactions", &tx.get("id"))?, &tx)?;
                    Ok(Resolution::Value(tx))
                })))
            }),
            LockedOptions::default(),
        ))
    }
}
