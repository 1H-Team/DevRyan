//! Leases, views and publication of `lib/session-mutations.js` as far as
//! plan package L3g goes:
//!
//! - prompts and sessions: `register` (`:1763-1843`), the seam methods
//!   `registerPrompt` and `reservePromptBoundary` (`:1844-1861`),
//!   `assertNativeAdmission` (`:1420-1425`), `registerChild` (`:3148-3163`);
//! - the lease: the seam methods `reserve` (`:1881-1936`), `begin`
//!   (`:2488-2492`), `prepare` (`:2259-2269`, with `cleanupLease` on its
//!   failure path) and `prepareView` (`:2270-2457`, with
//!   `ensureArtifactRoot` `:2248-2258`, `projectGitLocation` `:174-186`,
//!   `pointViewHead` `:190-205`, `syncModuleOverlay` `:224-238`),
//!   `claimLease` (`:3129-3147`), `aliasCalls` (`:3093-3101`), `cancelLease`
//!   (`:3229-3238`), `cancelUnstartedCall` (`:3239-3266`);
//! - publication: `finishOwned` and `finish` (`:2493-2701`) with
//!   `stageEffect` (`:2011-2020`, `session-tool-effects.js`), `materialize`
//!   (`restore.rs`), and `cleanupLease` (`:2702-2739`) with
//!   `readSessionExecutionReceipt` and `removeExecutionSocketDirectory`
//!   (`session-execution.js:135-160`, `:178-232`);
//! - the prepared baselines (`:270-307`, off unless
//!   `DEVRYAN_PREPARED_BASELINE_REUSE=1`).
//!
//! The view standbys these reach (`takeStandby`, `parkView`,
//! `adoptStandbyView`, `rememberView`) are in `views.rs`.
//!
//! A lease object the JavaScript mutates in place (`prepareView` sets its
//! state, base sequence, inputs and snapshot ref, and the caller sees them)
//! is one shared cell here. The Windows branches are not ported.
//!
//! One JavaScript async function is one `async_fn`, one `await` one
//! `.await`; the 64-file chunks, every `yieldToEventLoop` and every step
//! name are the JavaScript's. The audit table is in the L3g report.
#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use ledger_core::js::JsStr;
use ledger_core::paths::safe_change_path;
use ledger_core::text as core_text;

use super::super::{
    Label, LockedOptions, Repo, await_call, await_undefined, body, equal, for_of, js, key,
    native_admission, object, permissions, prop, relative, same_value_zero, seq, seq_str,
    spread_into, stringify, text, valid_id, verify_ancestors,
};
use super::views::{self, ViewRecord};
use super::{
    Lease as ObservedLease, Ledger, Mapper, ObserveOptions, Paths, RecordInput, Walk, date_now,
    env_is, map_bounded, next, nullish_or, path_key, under_input,
};
use crate::agen;
use crate::ctx::{
    Ctx, check_execution_admission, execution_cleanup, execution_diagnostic, execution_phase,
    execution_step, timed_execution_step, timed_execution_step_of, type_error,
};
use crate::git::{self, GitOptions, change_error, json_parse};
use crate::js::{Promise, Resolution, async_fn};
use crate::node::fs::{
    self as nfs, Data, Flags, MkdirOptions, RmOptions, Stats, WriteOptions, constants,
};
use crate::node::{code_of, odb};
use crate::objects::{Io, bytes_for, create_view_materializer, mutation_stat_stamp};
use crate::store::{ChangeStore, Collect, StoreOptions, Values, open_change_store};
use crate::value::{Obj, W, to_js_string, to_number, truthy};
use crate::{Ret, WPromise};

/// `ARTIFACT_ROOT` (`session-execution.js`).
const ARTIFACT_ROOT: &str = ".artifacts";
/// `MODULE_CACHE_ENTRIES`.
const MODULE_CACHE_ENTRIES: [&str; 3] = [".vite", ".vite-temp", ".cache"];
/// `scopeFields`.
pub(super) const SCOPE_FIELDS: [&str; 4] = ["sessionID", "messageID", "userMessageID", "callID"];
/// `LEASE_STOPPERS`.
const LEASE_STOPPERS: [&str; 2] = ["operator", "task_settled"];
/// `PREPARED_BASELINE_BUDGET`.
const PREPARED_BASELINE_ROWS: f64 = 100_000.0;
const PREPARED_BASELINE_BYTES: f64 = 32.0 * 1024.0 * 1024.0;
/// `session-tool-effects.js`' `descriptors`: tool, kind, id.
const DESCRIPTORS: [(&str, &str, &str); 12] = [
    ("read", "native", "opencode.tool.read"),
    ("glob", "native", "opencode.tool.glob"),
    ("grep", "native", "opencode.tool.grep"),
    ("skill", "native", "opencode.tool.skill"),
    ("question", "native", "opencode.tool.question"),
    ("webfetch", "plugin", "devryan.slim"),
    ("devryan_document", "plugin", "devryan.document-reader"),
    ("devryan_plan_read", "plugin", "devryan.managed-task"),
    ("devryan_task", "plugin", "devryan.managed-task"),
    ("council_session", "plugin", "devryan.council"),
    ("todoread", "plugin", "devryan.harness-context"),
    ("todowrite", "plugin", "devryan.harness-context"),
];

// --- small helpers ------------------------------------------------------------

/// A lease the JavaScript mutates in place and hands back.
type Shared = Rc<RefCell<W>>;

/// `lease.name` of a shared lease.
fn field(lease: &Shared, name: &str) -> W {
    lease.borrow().get(name)
}

/// `lease.name = value` (a known property keeps its place).
fn assign(lease: &Shared, name: &str, value: W) {
    if let W::Object(object) = &mut *lease.borrow_mut() {
        object.set(JsStr::from(name), value);
    }
}

/// `object.name = value` of a value held here.
pub(super) fn set_field(value: &mut W, name: &str, to: W) {
    if let W::Object(object) = value {
        object.set(JsStr::from(name), to);
    }
}

/// `/^[a-f0-9]{64}$/.test(value)` (the value as a string).
pub(super) fn hex64(value: &W) -> bool {
    let text = to_js_string(value).to_string_lossy();
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `a < b` of two stored values (strings by code units, else as numbers).
fn less(a: &W, b: &W) -> bool {
    match (a, b) {
        (W::String(a), W::String(b)) => a.units() < b.units(),
        _ => to_number(a) < to_number(b),
    }
}

/// `x ?? null`.
pub(super) fn or_null(value: W) -> W {
    nullish_or(value, W::Null)
}

/// `validAttempt(value)`.
fn valid_attempt(value: &W) -> bool {
    match value {
        W::Undefined => true,
        W::Object(object) => {
            (object.len() == 2
                && valid_id(&value.get("taskId"))
                && valid_id(&value.get("leaseToken")))
                || (object.len() == 1
                    && super::super::one_of(&value.get("state"), &["none", "unknown"]))
        }
        _ => false,
    }
}

/// `Object.fromEntries(scopeFields.map((field) => [field, source[field]]))`.
pub(super) fn scope_of(source: &W) -> W {
    object(
        SCOPE_FIELDS
            .iter()
            .map(|name| (*name, source.get(name)))
            .collect(),
    )
}

/// `{ ...value }`.
pub(super) fn copy(value: &W) -> W {
    let mut out = Obj::new();
    spread_into(&mut out, value);
    W::Object(out)
}

/// The `ignoreCode(...codes)` of a rejection: absent codes rethrown.
fn ignore(cause: W, codes: &[&str]) -> Ret {
    if codes.contains(&code_of(&cause).as_str()) {
        return Ok(Resolution::Value(W::Undefined));
    }
    Err(cause)
}

/// A stored lease as the shared cell `prepareView` mutates.
fn shared(lease: &W) -> Shared {
    Rc::new(RefCell::new(lease.clone()))
}

/// `lease.scope.sessionID` (a `TypeError` without a scope).
fn session_of(lease: &W) -> Result<W, W> {
    prop(&prop(lease, "scope")?, "sessionID")
}

/// A function of a call's input called with no arguments (`fn()`), or the
/// `TypeError` V8 throws for a value that is not one.
pub(super) fn call_input(func: &W, shown: &str) -> Ret {
    match func {
        W::Function(func) => (func.call)(Vec::new(), &crate::proto::frame_cause()),
        _ => Err(type_error(&format!("{shown} is not a function"))),
    }
}

/// `{ assertCurrent: input.guard?.assertCurrent }` as `locked` takes it.
fn guard_of(input: &W) -> Option<crate::store::Guard> {
    let guard = match input.get("guard") {
        W::Undefined | W::Null => return None,
        guard => guard.get("assertCurrent"),
    };
    match guard {
        W::Undefined | W::Null => None,
        func => Some(Rc::new(move || call_input(&func, "assertCurrent"))),
    }
}

/// `await input.guard?.assertCurrent()`.
// port: inline await (one JavaScript `await` of an optional call)
async fn await_guard_call(input: &W) -> Result<(), W> {
    match input.get("guard") {
        W::Undefined | W::Null => await_undefined().await,
        guard => await_call(call_input(
            &guard.get("assertCurrent"),
            "input.guard?.assertCurrent",
        ))
        .await
        .map(|_| ()),
    }
}

// --- the prepared baselines ---------------------------------------------------

/// One kept baseline: `{ owner, root, tree, pages, rows, bytes }`.
#[derive(Clone)]
struct Kept {
    owner: u64,
    root: String,
    tree: Option<JsStr>,
    pages: Vec<JsStr>,
    rows: f64,
    bytes: f64,
}

thread_local! {
    /// `preparedBaselines` (module state: one per process), least recent first.
    static PREPARED: RefCell<Vec<(JsStr, Kept)>> = const { RefCell::new(Vec::new()) };
    /// `preparedBaselineTotals`.
    static TOTALS: Cell<(f64, f64)> = const { Cell::new((0.0, 0.0)) };
    /// The next runtime's `preparedBaselineOwner` (a `Symbol` per runtime).
    static OWNERS: Cell<u64> = const { Cell::new(0) };
}

/// `preparedBaselineReuse()`.
fn prepared_baseline_reuse() -> bool {
    env_is("DEVRYAN_PREPARED_BASELINE_REUSE", "1")
}

/// `preparedBaselines.size`.
fn prepared_size() -> usize {
    PREPARED.with(|kept| kept.borrow().len())
}

/// `forgetPreparedBaseline(token)`.
fn forget_prepared_baseline(token: &W) {
    let token = to_js_string(token);
    let removed = PREPARED.with(|kept| {
        let mut kept = kept.borrow_mut();
        let at = kept.iter().position(|(known, _)| *known == token)?;
        Some(kept.remove(at).1)
    });
    if let Some(entry) = removed {
        TOTALS.with(|totals| {
            let (rows, bytes) = totals.get();
            totals.set((rows - entry.rows, bytes - entry.bytes));
        });
    }
}

/// `keepPreparedBaseline(token, entry, budget)`.
fn keep_prepared_baseline(token: &W, entry: Kept, budget: (f64, f64)) {
    forget_prepared_baseline(token);
    if entry.rows > budget.0 || entry.bytes > budget.1 {
        return;
    }
    let (rows, bytes) = (entry.rows, entry.bytes);
    PREPARED.with(|kept| kept.borrow_mut().push((to_js_string(token), entry)));
    TOTALS.with(|totals| {
        let (r, b) = totals.get();
        totals.set((r + rows, b + bytes));
    });
    // Least recently used first; the new entry fits alone, so it stays.
    loop {
        let (r, b) = TOTALS.with(Cell::get);
        if r <= budget.0 && b <= budget.1 {
            break;
        }
        let first = PREPARED.with(|kept| kept.borrow().first().map(|(known, _)| known.clone()));
        let Some(first) = first else { break };
        forget_prepared_baseline(&W::String(first));
    }
}

/// `takePreparedBaseline(token, owner, root, tree)`: the rows, parsed from
/// the stored pages, when owner, root and view tree all match.
fn take_prepared_baseline(
    token: &W,
    owner: u64,
    root: &str,
    tree: Option<&JsStr>,
) -> Result<Option<Vec<W>>, W> {
    let wanted = to_js_string(token);
    let entry = PREPARED.with(|kept| {
        kept.borrow()
            .iter()
            .find(|(known, _)| *known == wanted)
            .map(|(_, entry)| entry.clone())
    });
    forget_prepared_baseline(token);
    let Some(entry) = entry else { return Ok(None) };
    if entry.owner != owner || entry.root != root || tree.is_none() || entry.tree.as_ref() != tree {
        return Ok(None);
    }
    let mut rows = Vec::new();
    for page in &entry.pages {
        match json_parse(page)? {
            W::Array(items) => rows.extend(items),
            other => rows.push(other),
        }
    }
    Ok(Some(rows))
}

// --- the module state ---------------------------------------------------------

/// The runtime's lease state: `preparations`, `settlements`, the prepared
/// baselines' owner and budget.
pub(super) struct Leases {
    preparations: RefCell<Vec<(W, WPromise)>>,
    settlements: RefCell<Vec<(W, WPromise)>>,
    owner: u64,
    budget: (f64, f64),
}

impl Leases {
    /// The ledger worker passes no `preparedBaselines` option: the
    /// process-wide default budget.
    pub(super) fn new() -> Leases {
        let owner = OWNERS.with(|owners| {
            let owner = owners.get() + 1;
            owners.set(owner);
            owner
        });
        Leases {
            preparations: RefCell::new(Vec::new()),
            settlements: RefCell::new(Vec::new()),
            owner,
            budget: (PREPARED_BASELINE_ROWS, PREPARED_BASELINE_BYTES),
        }
    }
}

/// `map.get(token)` of a token map (SameValueZero).
fn map_get(map: &RefCell<Vec<(W, WPromise)>>, token: &W) -> Option<WPromise> {
    map.borrow()
        .iter()
        .find(|(known, _)| same_value_zero(known, token))
        .map(|(_, work)| work.clone())
}

/// `map.delete(token)`.
fn map_delete(map: &RefCell<Vec<(W, WPromise)>>, token: &W) {
    map.borrow_mut()
        .retain(|(known, _)| !same_value_zero(known, token));
}

/// `map.set(token, work)`.
fn map_set(map: &RefCell<Vec<(W, WPromise)>>, token: &W, work: WPromise) {
    let mut map = map.borrow_mut();
    match map
        .iter_mut()
        .find(|(known, _)| same_value_zero(known, token))
    {
        Some(slot) => slot.1 = work,
        None => map.push((token.clone(), work)),
    }
}

impl Ledger {
    /// `[...preparations.values(), ...settlements.values()]` of `drain`.
    pub(crate) fn lease_work(&self) -> Vec<WPromise> {
        let leases = &self.core.leases;
        let mut work: Vec<WPromise> = leases
            .preparations
            .borrow()
            .iter()
            .map(|(_, work)| work.clone())
            .collect();
        work.extend(
            leases
                .settlements
                .borrow()
                .iter()
                .map(|(_, work)| work.clone()),
        );
        work
    }

    /// `drain`'s shutdown: this runtime's prepared baselines go with it.
    pub(crate) fn forget_own_baselines(&self) {
        let owner = self.core.leases.owner;
        let tokens: Vec<JsStr> = PREPARED.with(|kept| {
            kept.borrow()
                .iter()
                .filter(|(_, entry)| entry.owner == owner)
                .map(|(token, _)| token.clone())
                .collect()
        });
        for token in tokens {
            forget_prepared_baseline(&W::String(token));
        }
    }
}

// --- prompts and sessions -----------------------------------------------------

/// `assertNativeAdmission(repo, sessionID)`: an async function.
pub(super) fn assert_native_admission(ctx: &Ctx, repo: &Repo, session_id: &W) -> WPromise {
    let (ctx, repo, session_id) = (ctx.clone(), repo.clone(), session_id.clone());
    async_fn(async move {
        let state = native_admission(&ctx, &repo, &session_id).await?;
        if truthy(&state.get("reverting")) {
            return Err(change_error("session_reverting", 409.0));
        }
        if truthy(&state.get("held")) {
            return Err(change_error("native_session_held", 409.0));
        }
        Ok(Resolution::Value(state))
    })
}

/// `register(repo, input, { provisional, proof })`: an async function
/// resolving `{ session, prompt }`.
pub(super) fn register(
    ctx: &Ctx,
    repo: &Repo,
    input: &W,
    provisional: bool,
    proof: bool,
) -> Promise<(W, W), W> {
    let (ctx, repo, input) = (ctx.clone(), repo.clone(), input.clone());
    async_fn(async move {
        if !valid_id(&input.get("sessionID")) || !valid_id(&input.get("userMessageID")) {
            return Err(change_error("invalid_capture_identity", 400.0));
        }
        let session_key = key("sessions", &input.get("sessionID"))?;
        let mut session = repo.get(&ctx, session_key.clone()).await?;
        if !truthy(&session) {
            session = object(vec![
                ("id", input.get("sessionID")),
                ("parentID", or_null(input.get("parentID"))),
                ("generation", W::Number(0.0)),
                ("pending", W::Null),
            ]);
        }
        let directory = session.get("directory");
        if truthy(&directory) && !seq_str(&directory, &repo.logical_directory) {
            return Err(change_error("session_directory_mismatch", 409.0));
        }
        set_field(&mut session, "directory", text(&repo.logical_directory));
        let parent_id = input.get("parentID");
        if truthy(&parent_id)
            && truthy(&session.get("parentID"))
            && !seq(&parent_id, &session.get("parentID"))
        {
            return Err(change_error("capture_identity_mismatch", 409.0));
        }
        if matches!(session.get("parentID"), W::Undefined | W::Null) {
            set_field(&mut session, "parentID", or_null(parent_id.clone()));
        }
        assert_native_admission(&ctx, &repo, &input.get("sessionID")).await?;
        if truthy(&session.get("parentID")) {
            assert_native_admission(&ctx, &repo, &session.get("parentID")).await?;
        }
        let mut visited: Vec<W> = vec![session.get("id")];
        let mut origins = Obj::new();
        let mut child = session.clone();
        let mut parent_id = session.get("parentID");
        while truthy(&parent_id) {
            if visited
                .iter()
                .any(|known| same_value_zero(known, &parent_id))
            {
                return Err(change_error("invalid_session_lineage", 409.0));
            }
            visited.push(parent_id.clone());
            let parent = repo.get(&ctx, key("sessions", &parent_id)?).await?;
            if !truthy(&parent) {
                return Err(change_error("mutation_parent_unavailable", 409.0));
            }
            if truthy(&parent.get("pending")) {
                return Err(change_error("session_reverting", 409.0));
            }
            let parent_generation = nullish_or(
                input.get("parentGeneration"),
                session.get("parentGeneration"),
            );
            if seq(&parent_id, &session.get("parentID"))
                && (!parent_generation.is_undefined() || to_number(&parent.get("generation")) > 0.0)
                && !seq(&parent_generation, &parent.get("generation"))
            {
                return Err(change_error("execution_reverted", 409.0));
            }
            if truthy(&child.get("parentCallID")) {
                let call = repo
                    .get(
                        &ctx,
                        key(
                            "calls",
                            &super::super::pair(&parent_id, &child.get("parentCallID")),
                        )?,
                    )
                    .await?;
                let lease = if truthy(&call) {
                    repo.get(&ctx, key("leases", &call.get("token"))?).await?
                } else {
                    call
                };
                if !truthy(&lease) {
                    return Err(change_error("mutation_history_unavailable", 409.0));
                }
                origins.set(to_js_string(&parent_id), lease.get("promptSequence"));
            }
            child = parent;
            parent_id = child.get("parentID");
        }
        let prompt_key = key(
            "prompts",
            &super::super::pair(&input.get("sessionID"), &input.get("userMessageID")),
        )?;
        let mut prompt = repo.get(&ctx, prompt_key.clone()).await?;
        if proof && !truthy(&prompt) {
            return Err(change_error("mutation_history_unavailable", 409.0));
        }
        if truthy(&prompt.get("reverted")) {
            return Err(change_error("execution_reverted", 409.0));
        }
        let same_boundary = |prompt: &W| {
            seq(&prompt.get("fingerprint"), &input.get("fingerprint"))
                && seq(&prompt.get("candidateHash"), &input.get("candidateHash"))
        };
        let is_provisional = truthy(&prompt.get("provisional"));
        if truthy(&prompt) && !is_provisional && (provisional || proof) {
            if !same_boundary(&prompt) {
                return Err(change_error("capture_identity_mismatch", 409.0));
            }
            return Ok(Resolution::Value((session, prompt)));
        }
        if is_provisional {
            if !seq(&or_null(input.get("parentID")), &prompt.get("parentID")) {
                return Err(change_error("capture_identity_mismatch", 409.0));
            }
            if provisional {
                if !same_boundary(&prompt) {
                    return Err(change_error("capture_identity_mismatch", 409.0));
                }
                return Ok(Resolution::Value((session, prompt)));
            }
            if !proof || !same_boundary(&prompt) {
                return Err(change_error("prompt_boundary_uncommitted", 409.0));
            }
        }
        if !truthy(&prompt) || (is_provisional && proof) {
            if truthy(&session.get("pending")) {
                return Err(change_error("session_reverting", 409.0));
            }
            // Native providers discard reverted suffixes on the next prompt. Do not
            // offer a file redo whose corresponding conversation can no longer return.
            if !provisional {
                for root_session_id in &visited {
                    let redo_key = key("last-redos", root_session_id)?;
                    let redo = repo.get(&ctx, redo_key.clone()).await?;
                    let redo_id = redo.get("id");
                    let redo_tx = if truthy(&redo_id) {
                        repo.get(&ctx, key("transactions", &redo_id)?).await?
                    } else {
                        redo_id
                    };
                    if !is_provisional
                        || !truthy(&redo_tx)
                        || less(&redo_tx.get("boundarySequence"), &prompt.get("sequence"))
                    {
                        repo.db.remove(&redo_key)?;
                    }
                    let last_key = key("last-reverts", root_session_id)?;
                    let last = repo.get(&ctx, last_key.clone()).await?;
                    let mut retained: Vec<W> = Vec::new();
                    let ids = nullish_or(last.get("ids"), W::Array(Vec::new()));
                    let ids = for_of(&ids)?;
                    let count = ids.len();
                    for transaction_id in ids {
                        let tx = repo
                            .get(&ctx, key("transactions", &transaction_id)?)
                            .await?;
                        let targets_session = match &tx {
                            W::Undefined | W::Null => false,
                            tx => {
                                let targets = tx.get("targets");
                                let W::Array(items) = &targets else {
                                    return Err(type_error(&format!(
                                        "Cannot read properties of {} (reading 'some')",
                                        if targets.is_undefined() {
                                            "undefined"
                                        } else {
                                            "null"
                                        }
                                    )));
                                };
                                items
                                    .iter()
                                    .any(|target| seq(&target.get("id"), &session.get("id")))
                            }
                        };
                        if targets_session
                            && (!is_provisional
                                || less(&tx.get("boundarySequence"), &prompt.get("sequence")))
                        {
                            if !is_provisional {
                                repo.db.remove(&last_key)?;
                                break;
                            }
                        } else {
                            retained.push(transaction_id);
                        }
                    }
                    if is_provisional && truthy(&last) && retained.len() != count {
                        if retained.is_empty() {
                            repo.db.remove(&last_key)?;
                        } else {
                            let mut updated = copy(&last);
                            set_field(&mut updated, "ids", W::Array(retained));
                            repo.db.set(&last_key, &updated)?;
                        }
                    }
                }
            }
            prompt = if provisional {
                object(vec![
                    ("sessionID", input.get("sessionID")),
                    ("messageID", input.get("userMessageID")),
                    ("sequence", W::Number(next(&repo))),
                    ("origins", W::Object(origins)),
                    ("provisional", W::Bool(true)),
                    ("parentID", or_null(session.get("parentID"))),
                    ("fingerprint", input.get("fingerprint")),
                    ("candidateHash", input.get("candidateHash")),
                ])
            } else if is_provisional {
                object(vec![
                    ("sessionID", prompt.get("sessionID")),
                    ("messageID", prompt.get("messageID")),
                    ("sequence", prompt.get("sequence")),
                    ("origins", prompt.get("origins")),
                    ("fingerprint", prompt.get("fingerprint")),
                    ("candidateHash", prompt.get("candidateHash")),
                ])
            } else {
                object(vec![
                    ("sessionID", input.get("sessionID")),
                    ("messageID", input.get("userMessageID")),
                    ("sequence", W::Number(next(&repo))),
                    ("origins", W::Object(origins)),
                ])
            };
            repo.db.set(&prompt_key, &prompt)?;
        }
        repo.db.set(&session_key, &session)?;
        Ok(Resolution::Value((session, prompt)))
    })
}

/// `stageEffect(repo, scope, token, descriptor)`: an async function.
pub(super) fn stage_effect(
    ctx: &Ctx,
    repo: &Repo,
    scope: &W,
    token: &W,
    descriptor: &W,
) -> WPromise {
    let (ctx, repo, scope, token, descriptor) = (
        ctx.clone(),
        repo.clone(),
        scope.clone(),
        token.clone(),
        descriptor.clone(),
    );
    async_fn(async move {
        if !truthy(&descriptor) {
            return Ok(Resolution::Value(W::Undefined));
        }
        let Some(effect) = reviewed_tool_effect(&descriptor)? else {
            return Err(change_error("untrusted_tool_effect", 409.0));
        };
        let call_key = key(
            "calls",
            &super::super::pair(&prop(&scope, "sessionID")?, &scope.get("callID")),
        )?;
        let pointer = repo.get(&ctx, call_key.clone()).await?;
        if !truthy(&pointer) || !seq(&pointer.get("token"), &token) {
            return Err(change_error("capture_identity_mismatch", 409.0));
        }
        let effect_scope = scope_of(&scope);
        if truthy(&pointer.get("effect"))
            && stringify(&pointer.get("effect"))? != stringify(&effect)?
        {
            return Err(change_error("capture_identity_mismatch", 409.0));
        }
        let mut updated = copy(&pointer);
        set_field(&mut updated, "effect", effect);
        set_field(&mut updated, "effectScope", effect_scope);
        repo.db.set(&call_key, &updated)?;
        Ok(Resolution::Value(W::Undefined))
    })
}

/// `reviewedToolEffect({ tool, origin, reviewedOrigin })`
/// (`session-tool-effects.js:20-29`).
fn reviewed_tool_effect(descriptor: &W) -> Result<Option<W>, W> {
    let tool = descriptor.get("tool");
    let origin = descriptor.get("origin");
    let reviewed = descriptor.get("reviewedOrigin");
    let Some((_, kind, id)) = DESCRIPTORS.iter().find(|(name, _, _)| seq_str(&tool, name)) else {
        return Ok(None);
    };
    let capabilities = |value: &W| matches!(value.get("capabilities"), W::Array(_));
    if !truthy(&origin)
        || !truthy(&reviewed)
        || !seq_str(&origin.get("kind"), kind)
        || !seq_str(&origin.get("id"), id)
        || !seq_str(&reviewed.get("kind"), kind)
        || !seq_str(&reviewed.get("id"), id)
        || !matches!(origin.get("manifestDigest"), W::String(_))
        || !hex64(&origin.get("manifestDigest"))
        || !seq(
            &origin.get("manifestDigest"),
            &reviewed.get("manifestDigest"),
        )
        || !capabilities(&origin)
        || !capabilities(&reviewed)
        || stringify(&origin.get("capabilities"))? != stringify(&reviewed.get("capabilities"))?
    {
        return Ok(None);
    }
    Ok(Some(object(vec![
        ("version", W::Number(1.0)),
        ("tool", tool),
        ("kind", origin.get("kind")),
        ("id", origin.get("id")),
        ("manifestDigest", origin.get("manifestDigest")),
        ("effect", text("read-only")),
    ])))
}

// --- the view's Git metadata and inputs ---------------------------------------

/// `OBJECT_ID.test(value)`: 40 or 64 lowercase hex digits.
fn object_id(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// A Git command's output as `output.toString()` reads it.
fn output_text(output: &W) -> String {
    match output {
        W::Bytes(bytes) => JsStr::from_utf8_lossy(bytes).to_string_lossy(),
        other => to_js_string(other).to_string_lossy(),
    }
}

/// `args` as the Git runner takes them.
fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

/// `projectGitLocation(directory)`: an async function resolving
/// `(common, metadata, head)`.
fn project_git_location(
    ctx: &Ctx,
    directory: &str,
) -> Promise<(String, String, Option<String>), W> {
    let (ctx, directory) = (ctx.clone(), directory.to_owned());
    async_fn(async move {
        let lines = git::git(
            &ctx,
            &directory,
            &args(&[
                "rev-parse",
                "--path-format=absolute",
                "--git-common-dir",
                "--absolute-git-dir",
                "HEAD",
                "--",
            ]),
            &GitOptions::default(),
        )
        .then(
            |value| {
                Ok(Resolution::Value(Some(
                    output_text(&value)
                        .split('\n')
                        .map(str::to_owned)
                        .collect::<Vec<_>>(),
                )))
            },
            |_| Ok(Resolution::Value(None)),
        )
        .await?;
        let field = |lines: &Option<Vec<String>>, at: usize| {
            lines.as_ref().and_then(|lines| lines.get(at).cloned())
        };
        let (mut common, mut metadata, mut head) =
            (field(&lines, 0), field(&lines, 1), field(&lines, 2));
        if lines.is_none() || !object_id(head.as_deref().unwrap_or("")) {
            let output = git::git(
                &ctx,
                &directory,
                &args(&[
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-common-dir",
                    "--absolute-git-dir",
                ]),
                &GitOptions::default(),
            )
            .await?;
            let parts: Vec<String> = output_text(&output)
                .split('\n')
                .map(str::to_owned)
                .collect();
            common = parts.first().cloned();
            metadata = parts.get(1).cloned();
            head = None;
        }
        let bad = |value: &Option<String>| match value {
            None => true,
            Some(value) => value.is_empty() || value.contains('\r') || value.contains('\n'),
        };
        if bad(&common) || bad(&metadata) {
            return Err(change_error("invalid_execution_path", 409.0));
        }
        Ok(Resolution::Value((
            common.unwrap_or_default(),
            metadata.unwrap_or_default(),
            head,
        )))
    })
}

/// `/^ref: (refs\/heads\/[A-Za-z0-9._/-]+)\n?$/.exec(text)?.[1]`.
fn symbolic_head(text: &str) -> Option<String> {
    let rest = text.strip_prefix("ref: refs/heads/")?;
    let rest = rest.strip_suffix('\n').unwrap_or(rest);
    if rest.is_empty()
        || !rest
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._/-".contains(&byte))
    {
        return None;
    }
    Some(format!("refs/heads/{rest}"))
}

/// `pointViewHead(view, head)`: an async function.
fn point_view_head(ctx: &Ctx, view: &str, head: &str) -> Promise<(), W> {
    let (ctx, view, head) = (ctx.clone(), view.to_owned(), head.to_owned());
    async_fn(async move {
        let metadata = odb::join(&[&view, ".git"]);
        let read = nfs::read_file_utf8(&odb::join(&[&metadata, "HEAD"]))
            .then(
                |text| Ok(Resolution::Value(text.to_string_lossy())),
                |_| Ok(Resolution::Value(String::new())),
            )
            .await?;
        let symbolic = symbolic_head(&read);
        let update = || {
            git::git(
                &ctx,
                &view,
                &args(&["update-ref", "HEAD", &head]),
                &GitOptions::default(),
            )
        };
        let Some(reference) = symbolic.filter(|reference| {
            !reference.split('/').any(|part| {
                part.is_empty() || part == "." || part == ".." || part.ends_with(".lock")
            })
        }) else {
            update().await?;
            return Ok(Resolution::Value(()));
        };
        let target = odb::join(&[&metadata, &reference]);
        nfs::mkdir(
            &odb::dirname(&target),
            MkdirOptions {
                recursive: true,
                mode: 0o777,
            },
        )
        .await?;
        let written = nfs::write_file(
            &target,
            &Data::Text(JsStr::from(format!("{head}\n").as_str())),
            WriteOptions {
                mode: 0o666,
                flag: Flags::Str("wx"),
            },
        );
        let (ctx, view, head) = (ctx.clone(), view.clone(), head.clone());
        written
            .then(
                |()| Ok(Resolution::Value(W::Undefined)),
                move |cause| {
                    if code_of(&cause) != "EEXIST" {
                        return Err(cause);
                    }
                    Ok(Resolution::Promise(async_fn(async move {
                        git::git(
                            &ctx,
                            &view,
                            &args(&["update-ref", "HEAD", &head]),
                            &GitOptions::default(),
                        )
                        .await?;
                        Ok(Resolution::Value(W::Undefined))
                    })))
                },
            )
            .await?;
        Ok(Resolution::Value(()))
    })
}

/// `syncModuleOverlay({ source, overlay, caches })`: an async function.
fn sync_module_overlay(source: &str, overlay: &str, caches: &str) -> Promise<(), W> {
    let (source, overlay, caches) = (source.to_owned(), overlay.to_owned(), caches.to_owned());
    async_fn(async move {
        let listed = Promise::all(vec![
            Resolution::Promise(nfs::readdir(&source)),
            Resolution::Promise(nfs::readdir(&overlay).then(
                |names| Ok(Resolution::Value(names)),
                |cause| {
                    if code_of(&cause) == "ENOENT" {
                        return Ok(Resolution::Value(Vec::new()));
                    }
                    Err(cause)
                },
            )),
        ])
        .await?;
        let (wanted, present) = (listed[0].clone(), listed[1].clone());
        nfs::mkdir(
            &overlay,
            MkdirOptions {
                recursive: true,
                mode: 0o700,
            },
        )
        .await?;
        let want: Vec<String> = {
            let mut seen = HashSet::new();
            wanted
                .into_iter()
                .filter(|name| !MODULE_CACHE_ENTRIES.contains(&name.as_str()))
                .filter(|name| seen.insert(name.clone()))
                .collect()
        };
        let have: HashSet<String> = present.iter().cloned().collect();
        let linked: Mapper<String, W> = {
            let (source, overlay) = (source.clone(), overlay.clone());
            Rc::new(move |name: String, _| {
                Ok(nfs::symlink(
                    &odb::join(&[&source, &name]),
                    &odb::join(&[&overlay, &name]),
                    None,
                )
                .then(
                    |()| Ok(Resolution::Value(W::Undefined)),
                    |cause| ignore(cause, &["EEXIST"]),
                ))
            })
        };
        map_bounded(
            want.iter()
                .filter(|name| !have.contains(*name))
                .cloned()
                .collect(),
            linked,
        )
        .await?;
        let unlinked: Mapper<String, W> = {
            let overlay = overlay.clone();
            Rc::new(move |name: String, _| {
                Ok(nfs::unlink(&odb::join(&[&overlay, &name])).then(
                    |()| Ok(Resolution::Value(W::Undefined)),
                    |cause| ignore(cause, &["ENOENT"]),
                ))
            })
        };
        let wanted: HashSet<&String> = want.iter().collect();
        map_bounded(
            present
                .iter()
                .filter(|name| {
                    !wanted.contains(name) && !MODULE_CACHE_ENTRIES.contains(&name.as_str())
                })
                .cloned()
                .collect(),
            unlinked,
        )
        .await?;
        for name in MODULE_CACHE_ENTRIES {
            nfs::mkdir(
                &odb::join(&[&caches, name]),
                MkdirOptions {
                    recursive: true,
                    mode: 0o700,
                },
            )
            .await?;
            if !have.contains(name) {
                nfs::symlink(
                    &odb::join(&[&caches, name]),
                    &odb::join(&[&overlay, name]),
                    None,
                )
                .then(
                    |()| Ok(Resolution::Value(W::Undefined)),
                    |cause| ignore(cause, &["EEXIST"]),
                )
                .await?;
            }
        }
        Ok(Resolution::Value(()))
    })
}

/// `moduleOverlay(file)`.
fn module_overlay(file: &str) -> bool {
    !env_is("DEVRYAN_MODULE_CACHE_OVERLAY", "0")
        && !cfg!(windows)
        && file.rsplit('/').next() == Some("node_modules")
}

// --- the termination receipt and the socket directory -------------------------

/// `error(code)` of `session-execution.js`.
fn execution_error(code: &str) -> W {
    change_error(code, 409.0)
}

/// `readSessionExecutionReceipt(lease)` (`session-execution.js:135-160`,
/// the Unix path): an async function.
fn read_session_execution_receipt(lease: &W) -> WPromise {
    let lease = lease.clone();
    async_fn(async move {
        let view = super::super::path_arg(&lease.get("viewDirectory"))?;
        let file = odb::join(&[&odb::dirname(&view), "termination.json"]);
        let handle = nfs::open(
            &file,
            Flags::Bits(constants::O_RDONLY | constants::O_NOFOLLOW | constants::O_NONBLOCK),
            None,
        )
        .await?;
        let body: Result<Vec<u8>, W> = async {
            let stat = handle.stat(false).await?;
            let uid = crate::node::getuid();
            if !stat.is_file()
                || stat.nlink() != 1.0
                || stat.uid() != uid
                || (stat.mode() as u32) & 0o077 != 0
                || stat.size() > 1024.0
            {
                return Err(execution_error("mutation_termination_unconfirmed"));
            }
            let read = handle.read(1025, Some(0)).await?;
            let after = handle.stat(false).await?;
            let named = nfs::lstat(&file, false).await?;
            if read.bytes_read as f64 != stat.size()
                || !named.is_file()
                || stat.dev() != named.dev()
                || stat.ino() != named.ino()
                || stat.size() != after.size()
                || stat.mtime_ms() != after.mtime_ms()
                || stat.ctime_ms() != after.ctime_ms()
                || after.nlink() != 1.0
            {
                return Err(execution_error("mutation_termination_unconfirmed"));
            }
            Ok(read.bytes[..read.bytes_read].to_vec())
        }
        .await;
        // finally
        handle.close().await?;
        let bytes = body?;
        if bytes.len() > 1024 {
            return Err(execution_error("mutation_termination_unconfirmed"));
        }
        let Ok(value) = json_parse(&JsStr::from_utf8_lossy(&bytes)) else {
            return Err(execution_error("mutation_termination_unconfirmed"));
        };
        let mut names: Vec<String> = match &value {
            W::Object(object) => object
                .iter()
                .map(|(name, _)| name.to_string_lossy())
                .collect(),
            _ => vec![String::from("-")],
        };
        names.sort();
        let exit = value.get("exitCode");
        let integer = matches!(exit, W::Number(n) if n.fract() == 0.0 && n.is_finite());
        if !truthy(&value)
            || names.join(",") != "cancelled,confined,exitCode,terminated"
            || !matches!(value.get("terminated"), W::Bool(true))
            || !matches!(value.get("confined"), W::Bool(_))
            || !integer
            || to_number(&exit) < 0.0
            || to_number(&exit) > f64::from(u32::MAX)
            || !matches!(value.get("cancelled"), W::Bool(_))
        {
            return Err(execution_error("mutation_termination_unconfirmed"));
        }
        Ok(Resolution::Value(value))
    })
}

/// `executionSocketDirectory(lease)`: macOS only.
fn execution_socket_directory(lease: &W) -> Result<Option<String>, W> {
    if !cfg!(target_os = "macos") {
        return Ok(None);
    }
    let identity = match lease.get("token") {
        W::Undefined | W::Null => {
            let view = super::super::path_arg(&lease.get("viewDirectory"))?;
            to_js_string(&text(&odb::resolve("/", &odb::dirname(&view)))).to_utf8()
        }
        token => to_js_string(&token).to_utf8(),
    };
    let root = odb::join(&["/private/tmp", &format!("dr-{}", crate::node::getuid())]);
    Ok(Some(odb::join(&[&root, &odb::sha256_hex(&identity)[..8]])))
}

/// `validateOwnedSocketPath(lease, directory, exists)`: an async arrow.
fn validate_owned_socket_path(lease: &W, directory: &W, exists: bool) -> WPromise {
    let (lease, directory) = (lease.clone(), directory.clone());
    async_fn(async move {
        let view = match lease.get("viewDirectory") {
            W::String(view) => view.to_string_lossy(),
            _ => String::new(),
        };
        let wanted = match &directory {
            W::String(directory) => directory.to_string_lossy(),
            _ => String::new(),
        };
        if !view.starts_with('/') || !wanted.starts_with('/') || wanted.contains('\0') {
            return Err(execution_error("invalid_execution_path"));
        }
        let root = nfs::realpath(&odb::dirname(&view)).await?;
        if wanted != odb::resolve("/", &wanted) || !wanted.starts_with(&format!("{root}/")) {
            return Err(execution_error("invalid_execution_path"));
        }
        if !exists {
            if nfs::realpath(&odb::dirname(&wanted)).await? != odb::dirname(&wanted) {
                return Err(execution_error("invalid_execution_path"));
            }
            return Ok(Resolution::Value(W::Undefined));
        }
        let stat = nfs::lstat(&wanted, false)
            .then(
                |stat| Ok(Resolution::Value(Some(stat))),
                |cause| {
                    if code_of(&cause) == "ENOENT" {
                        return Ok(Resolution::Value(None));
                    }
                    Err(cause)
                },
            )
            .await?;
        let Some(stat) = stat else {
            return Ok(Resolution::Value(W::Undefined));
        };
        if !stat.is_directory()
            || stat.uid() != crate::node::getuid()
            || (stat.mode() as u32) & 0o777 != 0o700
            || nfs::realpath(&wanted).await? != wanted
        {
            return Err(execution_error("invalid_execution_path"));
        }
        Ok(Resolution::Value(W::Undefined))
    })
}

/// `removeExecutionSocketDirectory(lease)` (`session-execution.js:220-232`,
/// no socket directory given): an async function.
fn remove_execution_socket_directory(lease: &W) -> WPromise {
    let lease = lease.clone();
    async_fn(async move {
        let view = match lease.get("viewDirectory") {
            W::String(view) => view.to_string_lossy(),
            _ => String::new(),
        };
        if view.starts_with('/') {
            let policy = odb::join(&[&odb::dirname(&view), "no-execution-socket.json"]);
            let stat = nfs::lstat(&policy, false)
                .then(
                    |stat| Ok(Resolution::Value(Some(stat))),
                    |cause| {
                        if code_of(&cause) == "ENOENT" {
                            return Ok(Resolution::Value(None));
                        }
                        Err(cause)
                    },
                )
                .await?;
            if let Some(stat) = stat {
                if !stat.is_file() || stat.size() > 4096.0 {
                    return Err(execution_error("invalid_execution_socket_policy"));
                }
                let value = json_parse(&nfs::read_file_utf8(&policy).await?)?;
                if !matches!(value.get("version"), W::Number(version) if version == 1.0) {
                    return Err(execution_error("invalid_execution_socket_policy"));
                }
                let names: Vec<String> = match &value {
                    W::Object(object) => object
                        .iter()
                        .map(|(name, _)| name.to_string_lossy())
                        .collect(),
                    _ => Vec::new(),
                };
                if matches!(value.get("disabled"), W::Bool(true))
                    && names
                        .iter()
                        .all(|name| name == "version" || name == "disabled")
                {
                    return Ok(Resolution::Value(W::Undefined));
                }
                if !matches!(value.get("directory"), W::String(_))
                    || names
                        .iter()
                        .any(|name| name != "version" && name != "directory")
                {
                    return Err(execution_error("invalid_execution_socket_policy"));
                }
                validate_owned_socket_path(&lease, &value.get("directory"), true).await?;
                nfs::rm(
                    &to_js_string(&value.get("directory")).to_string_lossy(),
                    RmOptions {
                        recursive: true,
                        force: true,
                    },
                )
                .await?;
                return Ok(Resolution::Value(W::Undefined));
            }
        }
        if let Some(directory) = execution_socket_directory(&lease)? {
            nfs::rm(
                &directory,
                RmOptions {
                    recursive: true,
                    force: true,
                },
            )
            .await?;
        }
        Ok(Resolution::Value(W::Undefined))
    })
}

// --- the seam methods: prompts, sessions, leases --------------------------------

/// `locked(input.directory, …)`'s directory: `input.directory` (a
/// `TypeError` for an input that is `null` or `undefined`).
fn directory_of(input: &W) -> Result<W, W> {
    prop(input, "directory")
}

impl Ledger {
    /// `registerPrompt(input)`: `snapshotOrLocked(input.directory, …)`.
    pub(crate) fn register_prompt(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = directory_of(input)?;
        let input = input.clone();
        Ok(self.snapshot_or_locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ctx, input) = (ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    let proof = matches!(input.get("proof"), W::Bool(true));
                    let (_, prompt) = register(&ctx, &repo, &input, false, proof).await?;
                    Ok(Resolution::Value(object(vec![(
                        "sequence",
                        prompt.get("sequence"),
                    )])))
                })))
            }),
            LockedOptions::default(),
        ))
    }

    /// `reservePromptBoundary(input)`: `locked(input.directory, …)`.
    pub(crate) fn reserve_prompt_boundary(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = directory_of(input)?;
        let input = input.clone();
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ctx, input) = (ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    // `input.fingerprint ?? ''`.
                    if !hex64(&nullish_or(input.get("fingerprint"), text("")))
                        || !hex64(&nullish_or(input.get("candidateHash"), text("")))
                    {
                        return Err(change_error("invalid_capture_identity", 409.0));
                    }
                    let session = repo
                        .get(&ctx, key("sessions", &input.get("sessionID"))?)
                        .await?;
                    if !truthy(&session)
                        || !seq(
                            &or_null(session.get("parentID")),
                            &or_null(input.get("parentID")),
                        )
                    {
                        return Err(change_error("invalid_session_lineage", 409.0));
                    }
                    let existing = repo
                        .get(
                            &ctx,
                            key(
                                "prompts",
                                &super::super::pair(
                                    &input.get("sessionID"),
                                    &input.get("userMessageID"),
                                ),
                            )?,
                        )
                        .await?;
                    if !truthy(&existing) {
                        let mut pending = 0;
                        let entries = agen::for_await(repo.db.entries(&ctx, &text("prompts")));
                        while let Some(entry) = entries.next().await? {
                            let value = entry.get("value");
                            if truthy(&value.get("provisional"))
                                && seq(&value.get("sessionID"), &input.get("sessionID"))
                            {
                                pending += 1;
                                if pending >= 128 {
                                    return Err(entries
                                        .close_throw(change_error(
                                            "prompt_boundary_capacity",
                                            409.0,
                                        ))
                                        .await);
                                }
                            }
                        }
                    }
                    let (_, prompt) = register(&ctx, &repo, &input, true, false).await?;
                    Ok(Resolution::Value(object(vec![(
                        "sequence",
                        prompt.get("sequence"),
                    )])))
                })))
            }),
            LockedOptions::default(),
        ))
    }

    /// `reserve(input)`: an async function resolving the lease.
    pub(crate) fn reserve(self: &Rc<Self>, input: &W, ctx: Ctx, label: Label) -> WPromise {
        let (ledger, input) = (self.clone(), input.clone());
        async_fn(async move {
            for name in SCOPE_FIELDS {
                if !valid_id(&prop(&input, name)?) {
                    return Err(change_error("invalid_capture_identity", 400.0));
                }
            }
            let fingerprint = input.get("executionFingerprint");
            if !fingerprint.is_undefined() && !hex64(&fingerprint) {
                return Err(change_error("invalid_capture_identity", 400.0));
            }
            let policy = input.get("publicationPolicy");
            let policy_path = input.get("publicationPath");
            if !policy.is_undefined()
                && (!super::super::one_of(&policy, &["context-images", "interview-document"])
                    || seq_str(&input.get("kind"), "control"))
            {
                return Err(change_error("invalid_publication_policy", 400.0));
            }
            if seq_str(&policy, "interview-document") && !interview_path(&policy_path) {
                return Err(change_error("invalid_publication_policy", 400.0));
            }
            if !seq_str(&policy, "interview-document") && !policy_path.is_undefined() {
                return Err(change_error("invalid_publication_policy", 400.0));
            }
            // A read-only process lease (Plan-mode shell) gets no private copy.
            let preparation = input.get("preparation");
            if !preparation.is_undefined()
                && (!seq_str(&preparation, "read-only")
                    || !seq_str(&input.get("kind"), "process")
                    || !policy.is_undefined())
            {
                return Err(change_error("invalid_capture_identity", 400.0));
            }
            if !valid_attempt(&input.get("attempt")) {
                return Err(change_error("invalid_capture_identity", 400.0));
            }
            let directory = input.get("directory");
            Ok(Resolution::Promise(ledger.locked(
                &ctx,
                &label,
                &directory,
                body(move |ctx, repo| {
                    let (ctx, input) = (ctx.clone(), input.clone());
                    let repo = repo.expect("a ledger");
                    Ok(Resolution::Promise(async_fn(async move {
                        let (session, prompt) = register(&ctx, &repo, &input, false, false).await?;
                        if truthy(&session.get("pending")) {
                            return Err(change_error("session_reverting", 409.0));
                        }
                        let scope_key =
                            super::super::pair(&input.get("sessionID"), &input.get("callID"));
                        if truthy(&repo.get(&ctx, key("cancelled-calls", &scope_key)?).await?) {
                            return Err(change_error("execution_cancelled", 409.0));
                        }
                        let existing = repo.get(&ctx, key("calls", &scope_key)?).await?;
                        if truthy(&existing) {
                            let old = repo
                                .get(&ctx, key("leases", &existing.get("token"))?)
                                .await?;
                            let mismatch = !truthy(&old) || {
                                let scope = prop(&old, "scope")?;
                                SCOPE_FIELDS
                                    .iter()
                                    .any(|name| !seq(&scope.get(name), &input.get(name)))
                                    || !seq(
                                        &old.get("parentCallID"),
                                        &or_null(input.get("parentCallID")),
                                    )
                                    || !seq(
                                        &old.get("executionFingerprint"),
                                        &input.get("executionFingerprint"),
                                    )
                                    || !seq(
                                        &old.get("publicationPolicy"),
                                        &input.get("publicationPolicy"),
                                    )
                                    || !seq(
                                        &old.get("publicationPath"),
                                        &input.get("publicationPath"),
                                    )
                                    || seq_str(&old.get("preparation"), "none")
                                        != seq_str(&input.get("kind"), "control")
                                    || seq_str(&old.get("preparation"), "read-only")
                                        != seq_str(&input.get("preparation"), "read-only")
                            };
                            if mismatch {
                                return Err(change_error("capture_identity_mismatch", 409.0));
                            }
                            if super::super::one_of(
                                &old.get("state"),
                                &["preparing", "published", "ready"],
                            ) {
                                return Ok(Resolution::Value(old));
                            }
                            return Err(change_error("execution_cancelled", 409.0));
                        }
                        let control = seq_str(&input.get("kind"), "control");
                        let token = crate::seams::draw_uuid("lease");
                        let view = odb::join(&[&repo.root, "views", &token, "worktree"]);
                        let working = odb::join(&[
                            &view,
                            &relative(&repo.directory, &repo.logical_directory),
                        ]);
                        let mut result = vec![
                            ("token", text(&token)),
                            ("scope", scope_of(&input)),
                            ("directory", text(&repo.logical_directory)),
                            ("projectDirectory", text(&repo.directory)),
                            (
                                "auxiliaryDirectory",
                                text(&odb::join(&[&repo.root, "context-cache"])),
                            ),
                            ("workingDirectory", text(&working)),
                            ("generation", session.get("generation")),
                            ("baseSequence", repo.meta.borrow().get("sequence")),
                            ("vcs", W::Bool(repo.vcs)),
                            ("origins", prompt.get("origins")),
                            ("promptSequence", prompt.get("sequence")),
                            ("viewDirectory", text(&view)),
                            ("state", text("preparing")),
                            ("parentCallID", or_null(input.get("parentCallID"))),
                            ("executionFingerprint", input.get("executionFingerprint")),
                            ("reservedAt", W::Number(date_now())),
                        ];
                        if truthy(&input.get("publicationPolicy")) {
                            result.push(("publicationPolicy", input.get("publicationPolicy")));
                        }
                        if truthy(&input.get("publicationPath")) {
                            result.push(("publicationPath", input.get("publicationPath")));
                        }
                        if truthy(&input.get("ownerID")) {
                            result.push(("ownerID", input.get("ownerID")));
                        }
                        if truthy(&input.get("attempt")) {
                            result.push(("attempt", copy(&input.get("attempt"))));
                        }
                        if control {
                            result.push(("preparation", text("none")));
                        } else if seq_str(&input.get("preparation"), "read-only") {
                            result.push(("preparation", text("read-only")));
                        }
                        let result = object(result);
                        repo.db.set(&key("leases", &text(&token))?, &result)?;
                        repo.db.set(
                            &key("calls", &scope_key)?,
                            &object(vec![("token", text(&token))]),
                        )?;
                        Ok(Resolution::Value(result))
                    })))
                }),
                LockedOptions::default(),
            )))
        })
    }

    /// `begin(input)`: an async function; a reservation, then its preparation.
    pub(crate) fn begin(self: &Rc<Self>, input: &W, ctx: Ctx, label: Label) -> WPromise {
        let ledger = self.clone();
        let reserved = self.reserve(input, ctx.clone(), label.clone());
        async_fn(async move {
            let lease = reserved.await?;
            let preparing = seq_str(&prop(&lease, "state")?, "preparing");
            if preparing && map_get(&ledger.core.leases.preparations, &lease.get("token")).is_some()
            {
                return Err(change_error("execution_already_started", 409.0));
            }
            ledger.prepare(shared(&lease), ctx, label)
        })
    }

    /// `prepare(lease)`: not an async function; the preparation in flight is
    /// shared by token.
    pub(crate) fn prepare(self: &Rc<Self>, lease: Shared, ctx: Ctx, label: Label) -> Ret {
        let state = prop(&lease.borrow(), "state")?;
        if seq_str(&state, "ready") || seq_str(&state, "published") {
            return Ok(Resolution::Promise(crate::js::value(
                lease.borrow().clone(),
            )));
        }
        let token = field(&lease, "token");
        if let Some(work) = map_get(&self.core.leases.preparations, &token) {
            return Ok(Resolution::Promise(work));
        }
        let (ledger, failed, settled) = (self.clone(), lease.clone(), lease.clone());
        let (cleanup_ctx, cleanup_label) = (ctx.clone(), label.clone());
        let work = self
            .prepare_view(lease.clone(), ctx, label)
            .catch(move |cause| {
                let (ledger, lease, ctx, label) = (
                    ledger.clone(),
                    failed.clone(),
                    cleanup_ctx.clone(),
                    cleanup_label.clone(),
                );
                Ok(Resolution::Promise(async_fn(async move {
                    map_delete(&ledger.core.leases.preparations, &field(&lease, "token"));
                    let request = object(vec![
                        ("directory", field(&lease, "directory")),
                        ("token", field(&lease, "token")),
                    ]);
                    let cleaning = {
                        let ledger = ledger.clone();
                        execution_cleanup(
                            &ctx,
                            Box::new(move |inner| {
                                Ok(Resolution::Promise(
                                    ledger.cleanup_lease(&request, inner, label),
                                ))
                            }),
                            5_000.0,
                            60_000.0,
                        )
                    };
                    cleaning
                        .catch(|_| Ok(Resolution::Value(W::Undefined)))
                        .await?;
                    Err(cause)
                })))
            });
        let ledger = self.clone();
        let work = work.finally(move || {
            map_delete(&ledger.core.leases.preparations, &field(&settled, "token"));
            Ok(Resolution::Value(W::Undefined))
        });
        map_set(&self.core.leases.preparations, &token, work.clone());
        Ok(Resolution::Promise(work))
    }

    /// `ensureArtifactRoot(lease)`: an async function.
    fn ensure_artifact_root(ctx: &Ctx, lease: &Shared) -> Promise<(), W> {
        let (ctx, lease) = (ctx.clone(), lease.borrow().clone());
        async_fn(async move {
            if !cfg!(target_os = "macos")
                || env_is("DEVRYAN_ARTIFACT_DIR", "0")
                || !lease.get("preparation").is_undefined()
                || !truthy(&lease.get("vcs"))
            {
                return Ok(Resolution::Value(()));
            }
            let project = super::super::path_arg(&lease.get("projectDirectory"))?;
            let root = odb::join(&[&project, ARTIFACT_ROOT]);
            let present = nfs::lstat(&root, false)
                .then(
                    |_| Ok(Resolution::Value(true)),
                    |cause| {
                        if code_of(&cause) == "ENOENT" {
                            return Ok(Resolution::Value(false));
                        }
                        Err(cause)
                    },
                )
                .await?;
            if present {
                return Ok(Resolution::Value(()));
            }
            // A convenience: if Git cannot say, the call simply has no artifact folder.
            let ignored = git::git(
                &ctx,
                &project,
                &args(&["check-ignore", "--", &format!("{ARTIFACT_ROOT}/")]),
                &GitOptions {
                    accept_exit_codes: vec![1.0],
                    ..GitOptions::default()
                },
            )
            .then(
                |output| Ok(Resolution::Value(output_text(&output).trim().to_owned())),
                |_| Ok(Resolution::Value(String::new())),
            )
            .await?;
            if ignored.is_empty() {
                return Ok(Resolution::Value(()));
            }
            nfs::mkdir(
                &root,
                MkdirOptions {
                    recursive: false,
                    mode: 0o755,
                },
            )
            .then(
                |_| Ok(Resolution::Value(())),
                |cause| {
                    if code_of(&cause) != "EEXIST" {
                        return Err(cause);
                    }
                    Ok(Resolution::Value(()))
                },
            )
            .await?;
            Ok(Resolution::Value(()))
        })
    }

    /// `claimLease(input)`: `locked(input.directory, …)`.
    pub(crate) fn claim_lease(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = directory_of(input)?;
        let input = input.clone();
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ctx, input) = (ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    let mut lease = repo.get(&ctx, key("leases", &input.get("token"))?).await?;
                    let kind = input.get("kind");
                    if matches!(input.get("reattach"), W::Bool(true)) {
                        if !seq_str(&kind, "control")
                            || !seq_str(&lease.get("state"), "published")
                            || !seq_str(&lease.get("executionKind"), "control")
                            || !seq_str(&lease.get("preparation"), "none")
                        {
                            return Err(change_error("execution_already_started", 409.0));
                        }
                        let scope = prop(&lease, "scope")?;
                        let cancelled = key(
                            "cancelled-calls",
                            &super::super::pair(&scope.get("sessionID"), &scope.get("callID")),
                        )?;
                        if truthy(&repo.get(&ctx, cancelled).await?) {
                            return Err(change_error("execution_cancelled", 409.0));
                        }
                        let session = repo
                            .get(&ctx, key("sessions", &scope.get("sessionID"))?)
                            .await?;
                        if truthy(&session.get("pending"))
                            || !seq(&session.get("generation"), &lease.get("generation"))
                        {
                            return Err(change_error("execution_reverted", 409.0));
                        }
                        assert_native_admission(&ctx, &repo, &scope.get("sessionID")).await?;
                        return Ok(Resolution::Value(lease));
                    }
                    if !super::super::one_of(&kind, &["control", "process"])
                        || !seq_str(&lease.get("state"), "ready")
                        || truthy(&lease.get("executionKind"))
                    {
                        return Err(change_error("execution_already_started", 409.0));
                    }
                    if seq_str(&lease.get("preparation"), "none") && !seq_str(&kind, "control") {
                        return Err(change_error("capture_identity_mismatch", 409.0));
                    }
                    if seq_str(&lease.get("preparation"), "read-only") && !seq_str(&kind, "process")
                    {
                        return Err(change_error("capture_identity_mismatch", 409.0));
                    }
                    let session_id = session_of(&lease)?;
                    let session = repo.get(&ctx, key("sessions", &session_id)?).await?;
                    assert_native_admission(&ctx, &repo, &session_id).await?;
                    if truthy(&session.get("pending"))
                        || !seq(&session.get("generation"), &lease.get("generation"))
                    {
                        return Err(change_error("execution_reverted", 409.0));
                    }
                    set_field(&mut lease, "executionKind", kind);
                    repo.db.set(&key("leases", &input.get("token"))?, &lease)?;
                    Ok(Resolution::Value(lease))
                })))
            }),
            LockedOptions::default(),
        ))
    }

    /// `registerChild(input)`: `locked(input.directory, …)`.
    pub(crate) fn register_child(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = directory_of(input)?;
        let input = input.clone();
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ctx, input) = (ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    let (session_id, parent_id, parent_call) = (
                        input.get("sessionID"),
                        input.get("parentID"),
                        input.get("parentCallID"),
                    );
                    if !valid_id(&session_id) || !valid_id(&parent_id) || !valid_id(&parent_call) {
                        return Err(change_error("invalid_capture_identity", 409.0));
                    }
                    let parent = repo.get(&ctx, key("sessions", &parent_id)?).await?;
                    assert_native_admission(&ctx, &repo, &parent_id).await?;
                    let call = repo
                        .get(
                            &ctx,
                            key("calls", &super::super::pair(&parent_id, &parent_call))?,
                        )
                        .await?;
                    let lease = if truthy(&call) {
                        repo.get(&ctx, key("leases", &call.get("token"))?).await?
                    } else {
                        call
                    };
                    if !truthy(&parent)
                        || truthy(&parent.get("pending"))
                        || !truthy(&lease)
                        || !seq(&lease.get("generation"), &parent.get("generation"))
                        || !super::super::one_of(&lease.get("state"), &["ready", "published"])
                    {
                        return Err(change_error("execution_reverted", 409.0));
                    }
                    let session = repo.get(&ctx, key("sessions", &session_id)?).await?;
                    if truthy(&session) && !seq(&session.get("parentID"), &parent_id) {
                        return Err(change_error("invalid_session_lineage", 409.0));
                    }
                    if truthy(&session.get("pending")) {
                        return Err(change_error("session_reverting", 409.0));
                    }
                    let mut record = Obj::new();
                    record.put("id", session_id.clone());
                    record.put("generation", W::Number(0.0));
                    record.put("pending", W::Null);
                    spread_into(&mut record, &session);
                    record.put("parentID", parent_id.clone());
                    record.put("parentGeneration", parent.get("generation"));
                    record.put("parentCallID", parent_call.clone());
                    repo.db
                        .set(&key("sessions", &session_id)?, &W::Object(record))?;
                    Ok(Resolution::Value(object(vec![(
                        "parentGeneration",
                        parent.get("generation"),
                    )])))
                })))
            }),
            LockedOptions::default(),
        ))
    }

    /// `aliasCalls(input)`: `locked(input.directory, …)`.
    pub(crate) fn alias_calls(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = directory_of(input)?;
        let input = input.clone();
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ctx, input) = (ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    let lease = repo.get(&ctx, key("leases", &input.get("token"))?).await?;
                    let calls = input.get("calls");
                    let valid = matches!(&calls, W::Array(items) if items.iter().all(valid_id));
                    if !truthy(&lease) || !valid {
                        return Err(change_error("capture_identity_mismatch", 409.0));
                    }
                    let session_id = session_of(&lease)?;
                    for call_id in for_of(&calls)? {
                        let call_key = key("calls", &super::super::pair(&session_id, &call_id))?;
                        let existing = repo.get(&ctx, call_key.clone()).await?;
                        if truthy(&existing) && !seq(&existing.get("token"), &lease.get("token")) {
                            return Err(change_error("capture_identity_mismatch", 409.0));
                        }
                        repo.db
                            .set(&call_key, &object(vec![("token", lease.get("token"))]))?;
                    }
                    Ok(Resolution::Value(W::Undefined))
                })))
            }),
            LockedOptions::default(),
        ))
    }

    /// `cancelLease(input)`: `locked(input.directory, …)`.
    pub(crate) fn cancel_lease(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = directory_of(input)?;
        let input = input.clone();
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ctx, input) = (ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    let mut lease = repo.get(&ctx, key("leases", &input.get("token"))?).await?;
                    if !truthy(&lease) {
                        return Err(change_error("execution_unavailable", 409.0));
                    }
                    if seq_str(&lease.get("state"), "published") {
                        return Err(change_error("execution_already_published", 409.0));
                    }
                    let stopped = input.get("stoppedBy");
                    if !stopped.is_undefined() && !super::super::one_of(&stopped, &LEASE_STOPPERS) {
                        return Err(change_error("invalid_capture_identity", 400.0));
                    }
                    set_field(&mut lease, "state", text("cancelled"));
                    let cleaned = truthy(&lease.get("cleaned"));
                    set_field(&mut lease, "cleanupPending", W::Bool(!cleaned));
                    if !stopped.is_undefined() {
                        set_field(&mut lease, "stoppedBy", stopped);
                    }
                    repo.db.set(&key("leases", &lease.get("token"))?, &lease)?;
                    if prepared_size() > 0 {
                        forget_prepared_baseline(&lease.get("token"));
                    }
                    Ok(Resolution::Value(W::Undefined))
                })))
            }),
            LockedOptions::default(),
        ))
    }

    /// `cancelUnstartedCall(input)`: `locked(input.directory, …, { assertCurrent: input.guard?.assertCurrent })`.
    pub(crate) fn cancel_unstarted_call(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = directory_of(input)?;
        let guard = guard_of(input);
        let input = input.clone();
        Ok(self.locked(
            &ctx,
            &label,
            &directory,
            body(move |ctx, repo| {
                let (ctx, input) = (ctx.clone(), input.clone());
                let repo = repo.expect("a ledger");
                Ok(Resolution::Promise(async_fn(async move {
                    await_guard_call(&input).await?;
                    let guard = input.get("guard");
                    if truthy(&guard) {
                        let admission =
                            native_admission(&ctx, &repo, &input.get("sessionID")).await?;
                        await_guard_call(&input).await?;
                        if truthy(&admission.get("held"))
                            || !seq(&admission.get("revision"), &guard.get("admissionRevision"))
                        {
                            return Err(change_error("native_permit_revoked", 409.0));
                        }
                    }
                    if !valid_id(&input.get("sessionID"))
                        || !valid_id(&input.get("callID"))
                        || !valid_id(&input.get("messageID"))
                    {
                        return Err(change_error("invalid_capture_identity", 409.0));
                    }
                    let scope_key =
                        super::super::pair(&input.get("sessionID"), &input.get("callID"));
                    let call = repo.get(&ctx, key("calls", &scope_key)?).await?;
                    await_guard_call(&input).await?;
                    // Constructor-proved negative admission must never rewrite an execution lease.
                    if matches!(input.get("requireAbsent"), W::Bool(true)) {
                        if truthy(&call) {
                            return Err(change_error("execution_already_started", 409.0));
                        }
                        let previous = repo.get(&ctx, key("cancelled-calls", &scope_key)?).await?;
                        await_guard_call(&input).await?;
                        if truthy(&previous)
                            && !seq(&previous.get("messageID"), &input.get("messageID"))
                        {
                            return Err(change_error("capture_identity_mismatch", 409.0));
                        }
                    }
                    if truthy(&call) {
                        let mut lease = repo.get(&ctx, key("leases", &call.get("token"))?).await?;
                        let token = input.get("token");
                        if !truthy(&lease)
                            || !seq(
                                &prop(&lease, "scope")?.get("messageID"),
                                &input.get("messageID"),
                            )
                            || (truthy(&token) && !seq(&lease.get("token"), &token))
                        {
                            return Err(change_error("capture_identity_mismatch", 409.0));
                        }
                        if seq_str(&lease.get("state"), "published") {
                            return Err(change_error("execution_already_published", 409.0));
                        }
                        if truthy(&lease.get("rebootRecovery")) {
                            return Err(change_error("execution_already_started", 409.0));
                        }
                        set_field(&mut lease, "cancelledBeforeStart", W::Bool(true));
                        set_field(&mut lease, "state", text("cancelled"));
                        let cleaned = truthy(&lease.get("cleaned"));
                        set_field(&mut lease, "cleanupPending", W::Bool(!cleaned));
                        repo.db.set(&key("leases", &lease.get("token"))?, &lease)?;
                        if prepared_size() > 0 {
                            forget_prepared_baseline(&lease.get("token"));
                        }
                    }
                    repo.db.set(
                        &key("cancelled-calls", &scope_key)?,
                        &object(vec![
                            ("sessionID", input.get("sessionID")),
                            ("messageID", input.get("messageID")),
                        ]),
                    )?;
                    Ok(Resolution::Value(W::Undefined))
                })))
            }),
            LockedOptions {
                assert_current: guard,
                ..LockedOptions::default()
            },
        ))
    }
}

/// The interview document's path check of `reserve` and `finishOwned`.
fn interview_path(value: &W) -> bool {
    let W::String(path) = value else { return false };
    if !safe_change_path(path.units()) {
        return false;
    }
    let path = path.to_string_lossy();
    path.ends_with(".md") && !path.split('/').any(|part| part.to_lowercase() == ".git")
}

// --- prepareView ---------------------------------------------------------------

/// The path of an `await fs.x(path, …)`: a string, else Node's refusal,
/// settled one await later as the rejected promise of `fs.promises` is.
// port: inline await (the one await of the refused fs.promises call)
async fn fs_path(value: &W) -> Result<String, W> {
    match value {
        W::String(path) => Ok(path.to_string_lossy()),
        other => {
            let refusal = super::super::invalid_arg_type(format!(
                "The \"path\" argument must be of type string or an instance of Buffer or URL. {}",
                super::super::received(other)
            ));
            Promise::<(), W>::reject(refusal).await?;
            Ok(String::new())
        }
    }
}

/// A store-backed repository the JavaScript builds by hand
/// (`{ root, directory, db }`): no meta, never a snapshot read.
fn plain_repo(root: &str, directory: &str, db: ChangeStore, vcs: bool) -> Repo {
    Repo {
        directory: directory.to_owned(),
        logical_directory: directory.to_owned(),
        root: root.to_owned(),
        db,
        meta: Rc::new(RefCell::new(W::Undefined)),
        snapshot: false,
        vcs,
    }
}

/// `lease.scope.sessionID` checks of a locked preparation step:
/// `session?.generation !== lease.generation || session.pending`.
fn reverted(session: &W, lease: &Shared) -> Result<bool, W> {
    if !seq(&session.get("generation"), &field(lease, "generation")) {
        return Ok(true);
    }
    Ok(truthy(&prop(session, "pending")?))
}

impl Ledger {
    /// `prepareView(lease)`: an async function resolving the ready lease.
    fn prepare_view(self: &Rc<Self>, lease: Shared, ctx: Ctx, label: Label) -> WPromise {
        let ledger = self.clone();
        async_fn(async move {
            let attempt: Result<W, W> = async {
                let view = fs_path(&field(&lease, "viewDirectory")).await?;
                // Defined only when this preparation created the view.
                let created_view = nfs::mkdir(
                    &view,
                    MkdirOptions {
                        recursive: true,
                        mode: 0o700,
                    },
                )
                .await?;
                // Control and read-only process leases skip reconciliation and the view copy.
                let preparation = field(&lease, "preparation");
                if seq_str(&preparation, "none") || seq_str(&preparation, "read-only") {
                    let working = fs_path(&field(&lease, "workingDirectory")).await?;
                    nfs::mkdir(
                        &working,
                        MkdirOptions {
                            recursive: true,
                            mode: 0o700,
                        },
                    )
                    .await?;
                    let lease_in = lease.clone();
                    let ready = ledger
                        .locked(
                            &ctx,
                            &label,
                            &field(&lease, "directory"),
                            body(move |ctx, repo| {
                                let (ctx, lease) = (ctx.clone(), lease_in.clone());
                                let repo = repo.expect("a ledger");
                                Ok(Resolution::Promise(async_fn(async move {
                                    let token = field(&lease, "token");
                                    let current = repo.get(&ctx, key("leases", &token)?).await?;
                                    if !seq_str(&current.get("state"), "preparing") {
                                        return Err(change_error("execution_cancelled", 409.0));
                                    }
                                    let session_id = session_of(&lease.borrow())?;
                                    let session =
                                        repo.get(&ctx, key("sessions", &session_id)?).await?;
                                    if reverted(&session, &lease)? {
                                        return Err(change_error("execution_reverted", 409.0));
                                    }
                                    assign(&lease, "state", text("ready"));
                                    repo.db.set(&key("leases", &token)?, &lease.borrow())?;
                                    Ok(Resolution::Value(lease.borrow().clone()))
                                })))
                            }),
                            LockedOptions::default(),
                        )
                        .await?;
                    return Ok(ready);
                }
                Ledger::ensure_artifact_root(&ctx, &lease).await?;
                let observed = {
                    let (ledger, phase_ctx, label) = (ledger.clone(), ctx.clone(), label.clone());
                    let snapshot = lease.borrow().clone();
                    let observed_lease = ObservedLease {
                        directory: snapshot.get("directory"),
                        project_directory: path_key(&snapshot.get("projectDirectory")),
                        vcs: !matches!(snapshot.get("vcs"), W::Bool(false)),
                        reserved_at: to_number(&snapshot.get("reservedAt")),
                    };
                    execution_phase(&ctx, js("reconciliation"), move || {
                        Ok(Resolution::Promise(ledger.observe(
                            &phase_ctx,
                            &label,
                            observed_lease,
                            ObserveOptions {
                                warm: false,
                                refresh: false,
                                max_files: f64::INFINITY,
                                max_bytes: f64::INFINITY,
                            },
                        )))
                    })
                }
                .await?;
                let inputs = observed.get("inputs");
                let lease_in = lease.clone();
                ledger
                    .locked(
                        &ctx,
                        &label,
                        &field(&lease, "directory"),
                        body(move |ctx, repo| {
                            let (ctx, lease, inputs) =
                                (ctx.clone(), lease_in.clone(), inputs.clone());
                            let repo = repo.expect("a ledger");
                            Ok(Resolution::Promise(async_fn(async move {
                                let token = field(&lease, "token");
                                let current = repo.get(&ctx, key("leases", &token)?).await?;
                                let session_id = session_of(&lease.borrow())?;
                                let session = repo.get(&ctx, key("sessions", &session_id)?).await?;
                                if !seq_str(&current.get("state"), "preparing") {
                                    return Err(change_error("execution_cancelled", 409.0));
                                }
                                if reverted(&session, &lease)? {
                                    return Err(change_error("execution_reverted", 409.0));
                                }
                                let meta = repo.meta.borrow().clone();
                                assign(&lease, "baseSequence", meta.get("sequence"));
                                assign(
                                    &lease,
                                    "fileEpoch",
                                    nullish_or(meta.get("fileEpoch"), W::Number(0.0)),
                                );
                                // Classified from the project, never from the agent-editable view.
                                assign(&lease, "inputs", inputs);
                                assign(
                                    &lease,
                                    "snapshotRef",
                                    W::String(ChangeStore::lease_ref(&token)?),
                                );
                                if !env_is("DEVRYAN_LAZY_BASE_RUNS", "0") {
                                    assign(&lease, "lazyBaseRuns", W::Bool(true));
                                }
                                repo.db.set(&key("leases", &token)?, &lease.borrow())?;
                                // pin commits the identity before installing the ref.
                                repo.db.pin(&ctx, &token).await?;
                                Ok(Resolution::Value(W::Undefined))
                            })))
                        }),
                        LockedOptions::default(),
                    )
                    .await?;
                // Materialization uses immutable objects captured under the publication lock.
                let snapshot = lease.borrow().clone();
                let token = snapshot.get("token");
                let project = path_key(&snapshot.get("projectDirectory"));
                let session_id = session_of(&snapshot)?;
                let root = ledger.root_for(&project);
                let db = open_change_store(
                    &ctx,
                    &root,
                    &odb::join(&[&root, "git"]),
                    StoreOptions {
                        ref_: Some(snapshot.get("snapshotRef")),
                        ..StoreOptions::default()
                    },
                )
                .await?;
                let repo = plain_repo(&root, &project, db.clone(), truthy(&snapshot.get("vcs")));
                let lazy = truthy(&snapshot.get("lazyBaseRuns"));
                // Operation state only filters eagerly copied base runs.
                let disabled = if lazy {
                    None
                } else {
                    Some(ledger.inactive(&ctx, &repo).await?)
                };
                let input_set: HashSet<String> = for_of(&snapshot.get("inputs"))?
                    .iter()
                    .map(path_key)
                    .collect();
                let fast_view = if created_view.is_some()
                    && !env_is("DEVRYAN_VIEW_FAST_MATERIALIZE", "0")
                    && !env_is("DEVRYAN_VIEW_CLONE", "0")
                {
                    let io: Io = {
                        let (ctx, root) = (ctx.clone(), text(&root));
                        Rc::new(move |action| {
                            crate::iopool::with_execution_io(&ctx, &root, move || {
                                Ok(Resolution::Promise(action()))
                            })
                        })
                    };
                    Some(create_view_materializer(&repo.objects(), &view, Some(io)))
                } else {
                    None
                };
                let paths = ledger.snapshot_paths(&ctx, &repo).await?;
                let live: Vec<(String, W)> = paths
                    .entries()
                    .into_iter()
                    .filter(|(file, doc)| {
                        !truthy(&doc.get("published").get("deleted"))
                            && !under_input(file, &input_set)
                    })
                    .collect();
                // A background prewarm of this session's view becomes its standby.
                if fast_view.is_some() && views::view_reuse() {
                    match ledger.prewarm_of(&root, &session_id) {
                        Some(work) => {
                            work.catch(|_| Ok(Resolution::Value(W::Undefined))).await?;
                        }
                        None => await_undefined().await?,
                    }
                }
                let standby = if fast_view.is_some() && views::view_reuse() {
                    ledger.take_standby(&root, &session_id)
                } else {
                    None
                };
                let adopted: Rc<RefCell<Option<Rc<HashSet<String>>>>> = Rc::new(RefCell::new(None));
                let copied = Rc::new(Cell::new(0usize));
                if let Some(standby) = standby {
                    let (phase_ctx, ledger, view, root, adopted, live) = (
                        ctx.clone(),
                        ledger.clone(),
                        view.clone(),
                        root.clone(),
                        adopted.clone(),
                        live.clone(),
                    );
                    execution_phase(&ctx, js("view_reuse"), move || {
                        Ok(Resolution::Promise(async_fn(async move {
                            let expected: Vec<(String, W)> = live
                                .iter()
                                .map(|(file, doc)| (file.clone(), doc.get("published")))
                                .collect();
                            let outcome: Result<(), W> = match Ledger::adopt_standby_view(
                                &phase_ctx, &standby, &view, &expected,
                            )
                            .await
                            {
                                Ok(kept) => {
                                    *adopted.borrow_mut() = Some(kept);
                                    Ok(())
                                }
                                Err(cause) => {
                                    let handled: Result<(), W> = async {
                                        check_execution_admission(&phase_ctx)?;
                                        // Not a failure of the call: set the partial view aside and copy everything.
                                        execution_diagnostic(
                                            &phase_ctx,
                                            object(vec![
                                                ("phase", text("view_reuse")),
                                                ("state", text("failed")),
                                                (
                                                    "code",
                                                    nullish_or(
                                                        cause.get("code"),
                                                        text("view_reuse_failed"),
                                                    ),
                                                ),
                                            ]),
                                        );
                                        let discarded = odb::join(&[
                                            &root,
                                            "view-standby",
                                            &crate::seams::draw_uuid("standby"),
                                        ]);
                                        nfs::rename(&view, &discarded).await?;
                                        ledger.retire_directory(&discarded);
                                        nfs::mkdir(
                                            &view,
                                            MkdirOptions {
                                                recursive: false,
                                                mode: 0o700,
                                            },
                                        )
                                        .await?;
                                        Ok(())
                                    }
                                    .await;
                                    handled
                                }
                            };
                            // finally
                            ledger.retire_directory(&standby.directory);
                            outcome?;
                            Ok(Resolution::Value(W::Undefined))
                        })))
                    })
                    .await?;
                }
                let adopted = adopted.borrow().clone();
                let fast_view = fast_view.map(Rc::new);
                let base = {
                    let (ledger, ctx, live, repo, view, copied, token, disabled) = (
                        ledger.clone(),
                        ctx.clone(),
                        live.clone(),
                        repo.clone(),
                        view.clone(),
                        copied.clone(),
                        token.clone(),
                        disabled.clone(),
                    );
                    let (adopted, fast_view, db) = (adopted.clone(), fast_view.clone(), db.clone());
                    agen::async_gen(move |co: agen::Co<W, W>| async move {
                        let mut start = 0;
                        while start < live.len() {
                            let chunk: Vec<(String, W)> =
                                live[start..(start + 64).min(live.len())].to_vec();
                            // Copies overlap; ledger rows stay sequential and ordered.
                            let mapper: Mapper<(String, W), W> = {
                                let (ctx, repo, view, copied, adopted, fast_view) = (
                                    ctx.clone(),
                                    repo.clone(),
                                    view.clone(),
                                    copied.clone(),
                                    adopted.clone(),
                                    fast_view.clone(),
                                );
                                Rc::new(move |(file, doc): (String, W), _| {
                                    let (ctx, repo, view, copied, adopted, fast_view) = (
                                        ctx.clone(),
                                        repo.clone(),
                                        view.clone(),
                                        copied.clone(),
                                        adopted.clone(),
                                        fast_view.clone(),
                                    );
                                    Ok(async_fn(async move {
                                        check_execution_admission(&ctx)?;
                                        let published = doc.get("published");
                                        let target = odb::join(&[&view, &file]);
                                        let mut stat: Option<Stats> = if adopted
                                            .as_ref()
                                            .is_some_and(|kept| kept.contains(&file))
                                        {
                                            Some(nfs::lstat(&target, true).await?)
                                        } else {
                                            None
                                        };
                                        if let Some(found) = &stat {
                                            let kind = if seq_str(&published.get("mode"), "120000")
                                            {
                                                found.is_symbolic_link()
                                            } else {
                                                found.is_file()
                                            };
                                            if !kind {
                                                stat = None;
                                            }
                                        }
                                        if stat.is_none() {
                                            copied.set(copied.get() + 1);
                                            stat = match &fast_view {
                                                Some(materialize) => {
                                                    let mode = match permissions(&published) {
                                                        Some(W::Number(mode)) => mode as u32,
                                                        _ => 0o666,
                                                    };
                                                    materialize
                                                        .materialize(
                                                            &ctx,
                                                            &text(&file),
                                                            &published,
                                                            mode,
                                                        )
                                                        .await?
                                                }
                                                None => None,
                                            };
                                        }
                                        let stat = match stat {
                                            Some(stat) => stat,
                                            None => {
                                                Ledger::write_into(
                                                    &ctx, &repo, &file, &published, &view, false,
                                                )
                                                .await?;
                                                nfs::lstat(&target, true).await?
                                            }
                                        };
                                        // The full stamp lets publication reuse this entry for an untouched file.
                                        let big = stat.big();
                                        Ok(Resolution::Value(object(vec![
                                            ("identity", text(&format!("{}:{}", big.dev, big.ino))),
                                            ("stamp", text(&mutation_stat_stamp(&stat))),
                                        ])))
                                    }))
                                })
                            };
                            let identities = map_bounded(chunk.clone(), mapper).await?;
                            for (index, (file, doc)) in chunk.iter().enumerate() {
                                let id = doc.get("id");
                                if lazy {
                                    // derived from the pinned snapshot at publication
                                } else if disabled.as_ref().is_some_and(|set| set.is_empty())
                                    && truthy(&doc.get("runsUnfiltered"))
                                {
                                    let tree = db.tree().map_or(W::Undefined, W::String);
                                    db.import_prefix(
                                        &ctx,
                                        &tree,
                                        &super::under("runs", &id),
                                        Some(&text(&format!(
                                            "bases/{}/{}",
                                            path_key(&token),
                                            path_key(&id)
                                        ))),
                                    )
                                    .await?;
                                } else {
                                    let disabled = disabled.clone().unwrap_or_default();
                                    let runs = ledger.runs_for(&ctx, &repo, &id).await?;
                                    let visible = visible_runs(&runs, &disabled);
                                    ledger
                                        .save_runs_in(
                                            &ctx,
                                            &repo,
                                            &id,
                                            visible,
                                            &format!("bases/{}", path_key(&token)),
                                            false,
                                        )
                                        .await?;
                                }
                                let mut row = Obj::new();
                                row.put("path", text(file));
                                row.put("documentID", id);
                                row.put("entry", doc.get("published"));
                                spread_into(&mut row, &identities[index]);
                                co.yield_(Resolution::Value(W::Object(row))).await?;
                            }
                            start += 64;
                        }
                        Ok(())
                    })
                };
                // Prepared-baseline reuse: the staged page strings, until they would
                // exceed the whole budget (the lease is then never kept).
                let collected: Option<Pages> = if prepared_baseline_reuse() {
                    Some(Rc::new(RefCell::new(Some((Vec::new(), 0.0, 0.0)))))
                } else {
                    None
                };
                let collect: Option<Collect> = collected.clone().map(|collected| {
                    let budget = ledger.core.leases.budget;
                    let collect: Collect = Rc::new(move |data: &JsStr, rows: usize| {
                        let mut slot = collected.borrow_mut();
                        let Some((pages, total_rows, total_bytes)) = slot.as_mut() else {
                            return;
                        };
                        *total_rows += rows as f64;
                        *total_bytes += crate::store::byte_length(data) as f64;
                        if *total_rows > budget.0 || *total_bytes > budget.1 {
                            *slot = None;
                        } else {
                            pages.push(data.clone());
                        }
                    });
                    collect
                });
                let files_prefix = text(&format!("bases/{}/files", path_key(&token)));
                let base_bytes = {
                    let (phase_ctx, db, files_prefix) =
                        (ctx.clone(), db.clone(), files_prefix.clone());
                    execution_phase(&ctx, js("view_files"), move || {
                        Ok(Resolution::Promise(db.set_list(
                            &phase_ctx,
                            &files_prefix,
                            Values::Gen(base),
                            false,
                            0.0,
                            collect,
                        )))
                    })
                }
                .await?;
                // Units, not time: how many view files were copied and how many adopted.
                execution_step(
                    &ctx,
                    &js("view_copied"),
                    0.0,
                    Some(&W::Number(copied.get() as f64)),
                );
                execution_step(
                    &ctx,
                    &js("view_reused"),
                    0.0,
                    Some(&W::Number((live.len() - copied.get()) as f64)),
                );
                {
                    let (phase_ctx, db) = (ctx.clone(), db.clone());
                    execution_phase(&ctx, js("view_commit"), move || {
                        Ok(Resolution::Promise(db.commit(&phase_ctx, None)))
                    })
                }
                .await?;
                let view_tree = db.tree();
                ledger.note_ledger_commit(&ctx, &label, &root);
                {
                    let (phase_ctx, view, project, vcs) = (
                        ctx.clone(),
                        view.clone(),
                        project.clone(),
                        truthy(&snapshot.get("vcs")),
                    );
                    execution_phase(&ctx, js("view_git"), move || {
                        Ok(Resolution::Promise(async_fn(async move {
                            let ctx = phase_ctx;
                            git::git(
                                &ctx,
                                &view,
                                &args(&["init", "--quiet"]),
                                &GitOptions::default(),
                            )
                            .await?;
                            if vcs {
                                // Git commands can inspect the real revision and staged state.
                                let (common, metadata, head) =
                                    project_git_location(&ctx, &project).await?;
                                let info = odb::join(&[&view, ".git", "objects", "info"]);
                                nfs::mkdir(
                                    &info,
                                    MkdirOptions {
                                        recursive: true,
                                        mode: 0o777,
                                    },
                                )
                                .await?;
                                let alternates = format!("{}\n", odb::join(&[&common, "objects"]));
                                nfs::write_file(
                                    &odb::join(&[&info, "alternates"]),
                                    &Data::Text(JsStr::from(alternates.as_str())),
                                    WriteOptions::WRITE,
                                )
                                .await?;
                                if let Some(head) = head {
                                    point_view_head(&ctx, &view, &head).await?;
                                }
                                if let Err(cause) = nfs::copy_file(
                                    &odb::join(&[&metadata, "index"]),
                                    &odb::join(&[&view, ".git", "index"]),
                                    0,
                                )
                                .await
                                    && code_of(&cause) != "ENOENT"
                                {
                                    return Err(cause);
                                }
                            }
                            Ok(Resolution::Value(W::Undefined))
                        })))
                    })
                }
                .await?;
                {
                    let (phase_ctx, ledger, view, project, snapshot) = (
                        ctx.clone(),
                        ledger.clone(),
                        view.clone(),
                        project.clone(),
                        snapshot.clone(),
                    );
                    execution_phase(&ctx, js("view_inputs"), move || {
                        Ok(Resolution::Promise(async_fn(async move {
                            let ctx = phase_ctx;
                            // The execution launcher enforces access to this input.
                            for input in for_of(&snapshot.get("inputs"))? {
                                check_execution_admission(&ctx)?;
                                let file = super::super::path_arg(&input)?;
                                verify_ancestors(&view, &file).await?;
                                let target = odb::join(&[&view, &file]);
                                let source = odb::join(&[&project, &file]);
                                nfs::mkdir(
                                    &odb::dirname(&target),
                                    MkdirOptions {
                                        recursive: true,
                                        mode: 0o777,
                                    },
                                )
                                .await?;
                                let mut linked = source.clone();
                                let auxiliary = snapshot.get("auxiliaryDirectory");
                                if module_overlay(&file) && truthy(&auxiliary) {
                                    let id = odb::sha256_hex(source.as_bytes())[..16].to_owned();
                                    let overlay = odb::join(&[
                                        &ledger.root_for(&project),
                                        "module-overlays",
                                        &id,
                                    ]);
                                    let caches =
                                        odb::join(&[&path_key(&auxiliary), "module-caches", &id]);
                                    match sync_module_overlay(&source, &overlay, &caches).await {
                                        Ok(()) => linked = overlay,
                                        Err(cause) => {
                                            if !["ENOENT", "ENOTDIR"]
                                                .contains(&code_of(&cause).as_str())
                                            {
                                                return Err(cause);
                                            }
                                        }
                                    }
                                }
                                nfs::symlink(&linked, &target, Some("dir")).await?;
                            }
                            Ok(Resolution::Value(W::Undefined))
                        })))
                    })
                }
                .await?;
                let working = fs_path(&snapshot.get("workingDirectory")).await?;
                nfs::mkdir(
                    &working,
                    MkdirOptions {
                        recursive: true,
                        mode: 0o777,
                    },
                )
                .await?;
                // Before the lease is ready, so no command can have touched the view yet.
                if views::view_reuse() && fast_view.is_some() {
                    let session = session_id.clone();
                    let directories = {
                        let view = view.clone();
                        timed_execution_step_of(&ctx, &js("view_record"), move || {
                            Ok(Resolution::Promise(views::directory_stamps(&view)))
                        })
                    }
                    .await?;
                    ledger.remember_view(
                        &token,
                        Rc::new(ViewRecord {
                            root: root.clone(),
                            session_id: session,
                            directories,
                            files: RefCell::new(None),
                        }),
                    );
                }
                let lease_in = lease.clone();
                let snapshot_db = db.clone();
                let ready = ledger
                    .locked(
                        &ctx,
                        &label,
                        &field(&lease, "directory"),
                        body(move |ctx, current| {
                            let (ctx, lease, snapshot_db) =
                                (ctx.clone(), lease_in.clone(), snapshot_db.clone());
                            let current = current.expect("a ledger");
                            Ok(Resolution::Promise(async_fn(async move {
                                let token = field(&lease, "token");
                                let stored = current.get(&ctx, key("leases", &token)?).await?;
                                if seq_str(&stored.get("state"), "cancelled") {
                                    return Err(change_error("execution_cancelled", 409.0));
                                }
                                let session_id = session_of(&lease.borrow())?;
                                let session =
                                    current.get(&ctx, key("sessions", &session_id)?).await?;
                                if !seq(
                                    &prop(&session, "generation")?,
                                    &field(&lease, "generation"),
                                ) || truthy(&session.get("pending"))
                                {
                                    return Err(change_error("execution_reverted", 409.0));
                                }
                                if !truthy(&field(&lease, "lazyBaseRuns")) {
                                    let tree = snapshot_db.tree().map_or(W::Undefined, W::String);
                                    current
                                        .db
                                        .import_prefix(
                                            &ctx,
                                            &tree,
                                            &text(&format!("bases/{}", path_key(&token))),
                                            None,
                                        )
                                        .await?;
                                }
                                assign(&lease, "state", text("ready"));
                                current.db.set(&key("leases", &token)?, &lease.borrow())?;
                                Ok(Resolution::Value(lease.borrow().clone()))
                            })))
                        }),
                        LockedOptions::default(),
                    )
                    .await?;
                // Only once the ready lease is durable; accounted with setList's byte total.
                if let Some(collected) = collected
                    && let Some((pages, rows, _)) = collected.borrow().clone()
                {
                    keep_prepared_baseline(
                        &token,
                        Kept {
                            owner: ledger.core.leases.owner,
                            root: root.clone(),
                            tree: view_tree,
                            pages,
                            rows,
                            bytes: to_number(&base_bytes),
                        },
                        ledger.core.leases.budget,
                    );
                }
                Ok(ready)
            }
            .await;
            match attempt {
                Ok(ready) => Ok(Resolution::Value(ready)),
                Err(error) => {
                    // This method has not admitted a writer. A failed/cancelled copy must not
                    // leave an immortal preparing lease that later recovery cannot attest.
                    let (ledger, lease, label) = (ledger.clone(), lease.clone(), label.clone());
                    let cleanup = execution_cleanup(
                        &ctx,
                        Box::new(move |inner| {
                            let token = field(&lease, "token");
                            Ok(Resolution::Promise(ledger.locked(
                                &inner,
                                &label,
                                &field(&lease, "directory"),
                                body(move |ctx, repo| {
                                    let (ctx, token) = (ctx.clone(), token.clone());
                                    let repo = repo.expect("a ledger");
                                    Ok(Resolution::Promise(async_fn(async move {
                                        let mut current =
                                            repo.get(&ctx, key("leases", &token)?).await?;
                                        if seq_str(&current.get("state"), "preparing") {
                                            set_field(&mut current, "state", text("cancelled"));
                                            set_field(
                                                &mut current,
                                                "cleanupPending",
                                                W::Bool(true),
                                            );
                                            repo.db.set(&key("leases", &token)?, &current)?;
                                        }
                                        Ok(Resolution::Value(W::Undefined))
                                    })))
                                }),
                                LockedOptions::default(),
                            )))
                        }),
                        5_000.0,
                        60_000.0,
                    );
                    cleanup
                        .catch(|_| Ok(Resolution::Value(W::Undefined)))
                        .await?;
                    Err(error)
                }
            }
        })
    }
}

// --- publication ---------------------------------------------------------------

/// `visibleMutationRuns(runs, inactive)` as runs of their own. The filter
/// keeps the runs' order, so when it keeps every run they are the runs
/// themselves, shared (every reader only reads them) rather than copied.
fn visible_runs(
    runs: &Rc<Vec<core_text::Run>>,
    inactive: &HashSet<JsStr>,
) -> Rc<Vec<core_text::Run>> {
    let visible = core_text::visible_mutation_runs(runs, inactive);
    if visible.len() == runs.len() {
        return runs.clone();
    }
    Rc::new(visible.into_iter().cloned().collect())
}

/// `permissions(a) === permissions(b)`.
fn same_permissions(a: &W, b: &W) -> bool {
    match (permissions(a), permissions(b)) {
        (None, None) => true,
        (Some(a), Some(b)) => seq(&a, &b),
        _ => false,
    }
}

/// `(value?.hash ?? null)`.
fn hash_or_null(value: &W) -> W {
    or_null(value.get("hash"))
}

/// `map.get(file)` of an ordered map, `undefined` when absent.
fn get_or_undefined(map: &Paths, file: &str) -> W {
    map.get(file).cloned().unwrap_or(W::Undefined)
}

/// The files publication found untouched: path, `entry`, `stamp`.
type Untouched = Rc<RefCell<Vec<(String, W, String)>>>;

/// The staged page strings of a prepared baseline and their rows and bytes
/// (`collected`; `None` once over the budget).
type Pages = Rc<RefCell<Option<(Vec<JsStr>, f64, f64)>>>;

/// What a publication collected before its transaction.
struct Collected {
    base: Paths,
    identities: Paths,
    files: Paths,
    ignored_inputs: Vec<W>,
    untouched: Option<Untouched>,
    snapshot: Option<Repo>,
}

impl Ledger {
    /// `finish(input)`: not an async function; the publication in flight is
    /// shared by token.
    pub(crate) fn finish(self: &Rc<Self>, input: &W, ctx: Ctx, label: Label) -> Ret {
        let token = prop(input, "token")?;
        if let Some(work) = map_get(&self.core.leases.settlements, &token) {
            return Ok(Resolution::Promise(work));
        }
        // A settled publication never reads its prepared baseline again.
        let (ledger, settled) = (self.clone(), token.clone());
        let work = self.finish_owned(input, ctx, label).finally(move || {
            map_delete(&ledger.core.leases.settlements, &settled);
            if prepared_size() > 0 {
                forget_prepared_baseline(&settled);
            }
            Ok(Resolution::Value(W::Undefined))
        });
        map_set(&self.core.leases.settlements, &token, work.clone());
        Ok(Resolution::Promise(work))
    }

    /// `baseRuns(repo, documentID)` of `finishOwned`: an async arrow; exactly
    /// the runs the view was materialized from.
    fn base_runs(
        self: &Rc<Self>,
        ctx: &Ctx,
        repo: &Repo,
        captured: &W,
        snapshot: &Option<Repo>,
        snapshot_inactive: &Rc<RefCell<Option<Rc<HashSet<JsStr>>>>>,
        document_id: &W,
    ) -> Promise<Rc<Vec<core_text::Run>>, W> {
        let (ledger, ctx, repo, captured, snapshot, cache, document_id) = (
            self.clone(),
            ctx.clone(),
            repo.clone(),
            captured.clone(),
            snapshot.clone(),
            snapshot_inactive.clone(),
            document_id.clone(),
        );
        async_fn(async move {
            let token = path_key(&captured.get("token"));
            if !truthy(&captured.get("lazyBaseRuns")) {
                return Ok(Resolution::Promise(ledger.runs_for_in(
                    &ctx,
                    &repo,
                    &document_id,
                    &format!("bases/{token}"),
                )));
            }
            let Some(snapshot) = snapshot else {
                return Err(type_error("Cannot read properties of null (reading 'db')"));
            };
            let known = cache.borrow().clone();
            let disabled = match known {
                Some(disabled) => disabled,
                None => {
                    let disabled = ledger.inactive(&ctx, &snapshot).await?;
                    *cache.borrow_mut() = Some(disabled.clone());
                    disabled
                }
            };
            let runs = ledger.runs_for(&ctx, &snapshot, &document_id).await?;
            Ok(Resolution::Value(visible_runs(&runs, &disabled)))
        })
    }

    /// The view's files before the publication transaction (the host has
    /// verified native termination): the base rows, the walk, the ignored
    /// inputs and each file's entry. A part of `finishOwned`'s own body, no
    /// function of the JavaScript's: its awaits are `finishOwned`'s.
    // port: inline await (a stretch of finishOwned's body, awaited where it stands)
    async fn collect_view(
        self: &Rc<Self>,
        ctx: &Ctx,
        captured: &W,
        token: &W,
    ) -> Result<Collected, W> {
        let (ledger, ctx, captured, token) =
            (self.clone(), ctx.clone(), captured.clone(), token.clone());
        {
            let mut collected = Collected {
                base: Paths::default(),
                identities: Paths::default(),
                files: Paths::default(),
                ignored_inputs: Vec::new(),
                untouched: None,
                snapshot: None,
            };
            let preparation = captured.get("preparation");
            if !seq_str(&preparation, "none") && !seq_str(&preparation, "read-only") {
                let project = path_key(&captured.get("projectDirectory"));
                let root = ledger.root_for(&project);
                let reference = captured.get("snapshotRef");
                let db = open_change_store(
                    &ctx,
                    &root,
                    &odb::join(&[&root, "git"]),
                    StoreOptions {
                        ref_: truthy(&reference).then_some(reference),
                        ..StoreOptions::default()
                    },
                )
                .await?;
                let repo = plain_repo(&root, &project, db.clone(), truthy(&captured.get("vcs")));
                collected.snapshot = Some(repo.clone());
                let view = super::super::path_arg(&captured.get("viewDirectory"))?;
                let shared_rows: Rc<RefCell<(Paths, Paths)>> =
                    Rc::new(RefCell::new((Paths::default(), Paths::default())));
                {
                    let (phase_ctx, ledger, db, root, token, rows) = (
                        ctx.clone(),
                        ledger.clone(),
                        db.clone(),
                        root.clone(),
                        token.clone(),
                        shared_rows.clone(),
                    );
                    timed_execution_step(&ctx, &js("finish_baseline"), move || {
                        Ok(Resolution::Promise(async_fn(async move {
                            let ctx = phase_ctx;
                            let add = |rows: &Rc<RefCell<(Paths, Paths)>>, file: &W| {
                                let mut rows = rows.borrow_mut();
                                rows.0.set(&path_key(&file.get_ref("path")), file.clone());
                                let identity = file.get_ref("identity");
                                if truthy(&identity) {
                                    rows.1.set(&path_key(&identity), file.clone());
                                }
                            };
                            // The rows this runtime staged for the same committed view tree, else durable.
                            let prepared = if prepared_baseline_reuse() {
                                take_prepared_baseline(
                                    &token,
                                    ledger.core.leases.owner,
                                    &root,
                                    db.tree().as_ref(),
                                )?
                            } else {
                                None
                            };
                            if prepared_baseline_reuse() {
                                let count = prepared.as_ref().map_or(0, Vec::len);
                                execution_step(
                                    &ctx,
                                    &js("finish_baseline_prepared"),
                                    0.0,
                                    Some(&W::Number(count as f64)),
                                );
                            }
                            if let Some(prepared) = prepared {
                                for file in &prepared {
                                    add(&rows, file);
                                }
                            } else {
                                let listed = agen::for_await(db.list(
                                    &ctx,
                                    &text(&format!("bases/{}/files", path_key(&token))),
                                ));
                                while let Some(file) = listed.next().await? {
                                    add(&rows, &file);
                                }
                            }
                            Ok(Resolution::Value(W::Undefined))
                        })))
                    })
                }
                .await?;
                // The step that filled them is over; nothing reads them again.
                let (base, identities) = std::mem::take(&mut *shared_rows.borrow_mut());
                collected.base = base;
                collected.identities = identities;
                // Dependency inputs persisted at preparation are never outputs.
                let excluded: Option<Vec<String>> = match captured.get("inputs") {
                    W::Array(items) => {
                        let mut seen = HashSet::new();
                        Some(
                            items
                                .iter()
                                .map(path_key)
                                .filter(|file| seen.insert(file.clone()))
                                .collect(),
                        )
                    }
                    _ => None,
                };
                let view_files: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
                {
                    let walk = Rc::new(Walk {
                        classifier: RefCell::new(None),
                        strict: false,
                        excluded: excluded
                            .as_ref()
                            .map(|files| Rc::new(files.iter().cloned().collect())),
                        inputs: RefCell::new(HashSet::new()),
                        max_files: f64::INFINITY,
                        max_entries: f64::INFINITY,
                        assert_current: None,
                    });
                    let (phase_ctx, ledger, view, view_files) = (
                        ctx.clone(),
                        ledger.clone(),
                        view.clone(),
                        view_files.clone(),
                    );
                    timed_execution_step(&ctx, &js("finish_walk"), move || {
                        Ok(Resolution::Promise(async_fn(async move {
                            let files = agen::for_await(ledger.walk_files(&phase_ctx, &view, walk));
                            while let Some(file) = files.next().await? {
                                if let W::String(name) = &file
                                    && safe_change_path(name.units())
                                {
                                    view_files.borrow_mut().push(name.to_string_lossy());
                                }
                            }
                            Ok(Resolution::Value(W::Undefined))
                        })))
                    })
                }
                .await?;
                for file in excluded.iter().flatten() {
                    let stat = nfs::lstat(&odb::join(&[&view, file]), false)
                        .then(
                            |stat| Ok(Resolution::Value(Some(stat))),
                            |cause| {
                                if ["ENOENT", "ENOTDIR"].contains(&code_of(&cause).as_str()) {
                                    return Ok(Resolution::Value(None));
                                }
                                Err(cause)
                            },
                        )
                        .await?;
                    if stat.is_some_and(|stat| !stat.is_symbolic_link()) {
                        collected.ignored_inputs.push(text(file));
                    }
                }
                // An untouched view file keeps its materialization stamp.
                let reuse = !env_is("DEVRYAN_VIEW_STAT_REUSE", "0");
                // Files still exactly as materialized, for the session's next view.
                let untouched = ledger
                    .view_record(&token)
                    .map(|_| Rc::new(RefCell::new(Vec::new())));
                collected.untouched = untouched.clone();
                let (reused, inspected) = (Rc::new(Cell::new(0usize)), Rc::new(Cell::new(0usize)));
                let view_files = view_files.borrow().clone();
                let entries = {
                    let base = Rc::new(collected.base.clone());
                    let mapper: Mapper<String, W> = {
                        let (ctx, repo, view, reused, inspected) = (
                            ctx.clone(),
                            repo.clone(),
                            view.clone(),
                            reused.clone(),
                            inspected.clone(),
                        );
                        let untouched = untouched.clone();
                        Rc::new(move |file: String, _| {
                            let (ctx, repo, view, reused, inspected, untouched, base) = (
                                ctx.clone(),
                                repo.clone(),
                                view.clone(),
                                reused.clone(),
                                inspected.clone(),
                                untouched.clone(),
                                base.clone(),
                            );
                            Ok(async_fn(async move {
                                let row = get_or_undefined(&base, &file);
                                let stamp = row.get("stamp");
                                let precise = match &stamp {
                                    W::String(stamp) => {
                                        views::precise_stamp(Some(&stamp.to_string_lossy()))
                                    }
                                    _ => false,
                                };
                                // The walk descends only real directories and every writer has
                                // terminated, so the file's own lstat is sufficient here.
                                if reuse && truthy(&stamp) && precise {
                                    let stat = views::lstat_entry(&odb::join(&[&view, &file]))
                                        .then(
                                            |stat| Ok(Resolution::Value(stat)),
                                            |cause| {
                                                if ["ENOENT", "ENOTDIR"]
                                                    .contains(&code_of(&cause).as_str())
                                                {
                                                    return Ok(Resolution::Value(None));
                                                }
                                                Err(cause)
                                            },
                                        )
                                        .await?;
                                    if stat.as_ref().map(mutation_stat_stamp).as_deref()
                                        == Some(path_key(&stamp).as_str())
                                    {
                                        if let Some(untouched) = &untouched {
                                            untouched.borrow_mut().push((
                                                file.clone(),
                                                row.get("entry"),
                                                path_key(&stamp),
                                            ));
                                        }
                                        reused.set(reused.get() + 1);
                                        return Ok(Resolution::Value(row.get("entry")));
                                    }
                                }
                                inspected.set(inspected.get() + 1);
                                Ok(Resolution::Promise(Ledger::inspect_in(
                                    &ctx, &repo, &file, &view,
                                )))
                            }))
                        })
                    };
                    let files = view_files.clone();
                    timed_execution_step_of(&ctx, &js("finish_inspect"), move || {
                        Ok(Resolution::Promise(map_bounded(files, mapper)))
                    })
                }
                .await?;
                execution_step(
                    &ctx,
                    &js("finish_files"),
                    0.0,
                    Some(&W::Number(view_files.len() as f64)),
                );
                execution_step(
                    &ctx,
                    &js("finish_reused"),
                    0.0,
                    Some(&W::Number(reused.get() as f64)),
                );
                execution_step(
                    &ctx,
                    &js("finish_inspected"),
                    0.0,
                    Some(&W::Number(inspected.get() as f64)),
                );
                for (index, file) in view_files.iter().enumerate() {
                    collected.files.set(file, entries[index].clone());
                }
                let base_keys: Vec<String> = collected.base.keys().cloned().collect();
                for file in base_keys {
                    if collected.files.get(&file).is_none() {
                        collected.files.set(&file, W::Null);
                    }
                }
            }
            Ok(collected)
        }
    }

    /// `finishOwned({ directory, token, renames = [], effect })`: an async function.
    fn finish_owned(self: &Rc<Self>, input: &W, ctx: Ctx, label: Label) -> WPromise {
        let (ledger, input) = (self.clone(), input.clone());
        async_fn(async move {
            let directory = input.get("directory");
            let token = input.get("token");
            let renames = match input.get("renames") {
                W::Undefined => W::Array(Vec::new()),
                other => other,
            };
            let effect = input.get("effect");
            // Advisory capture; the publication transaction below re-reads the lease under the lock.
            let captured = {
                let token = token.clone();
                ledger.snapshot_or_locked(
                    &ctx,
                    &label,
                    &directory,
                    body(move |ctx, repo| {
                        let (ctx, token) = (ctx.clone(), token.clone());
                        let repo = repo.expect("a ledger");
                        Ok(Resolution::Promise(async_fn(async move {
                            let lease = repo.get(&ctx, key("leases", &token)?).await?;
                            // Absence is only authoritative behind the lock.
                            if !truthy(&lease) && repo.snapshot {
                                return Err(change_error("snapshot_lease_absent", 409.0));
                            }
                            Ok(Resolution::Value(lease))
                        })))
                    }),
                    LockedOptions::default(),
                )
            }
            .await?;
            if !truthy(&captured) {
                return Err(change_error("execution_unavailable", 409.0));
            }
            if seq_str(&captured.get("state"), "published") {
                return Ok(Resolution::Value(captured.get("result")));
            }
            if !seq_str(&captured.get("state"), "ready") {
                return Err(change_error("execution_not_ready", 409.0));
            }
            let collected = Rc::new(ledger.collect_view(&ctx, &captured, &token).await?);
            let snapshot_inactive: Rc<RefCell<Option<Rc<HashSet<JsStr>>>>> =
                Rc::new(RefCell::new(None));
            let result = {
                let (ledger, token, collected, captured) = (
                    ledger.clone(),
                    token.clone(),
                    collected.clone(),
                    captured.clone(),
                );
                let (renames, effect, snapshot_inactive) =
                    (renames.clone(), effect.clone(), snapshot_inactive.clone());
                ledger.clone().locked(
                    &ctx,
                    &label,
                    &directory,
                    body(move |ctx, repo| {
                        let repo = repo.expect("a ledger");
                        Ok(Resolution::Promise(ledger.publish(
                            ctx,
                            repo,
                            token.clone(),
                            collected.clone(),
                            captured.clone(),
                            renames.clone(),
                            effect.clone(),
                            snapshot_inactive.clone(),
                        )))
                    }),
                    LockedOptions::default(),
                )
            }
            .await?;
            // Recorded only after publication committed; cleanup parks the view.
            if let (Some(record), Some(untouched)) =
                (ledger.view_record(&token), &collected.untouched)
            {
                *record.files.borrow_mut() = Some(Rc::new(untouched.borrow().clone()));
            }
            let mut notice = Obj::new();
            notice.put("directory", directory.clone());
            spread_into(&mut notice, &result);
            let notify = {
                let (ledger, notice, here_ctx) = (ledger.clone(), W::Object(notice), ctx.clone());
                timed_execution_step(&ctx, &js("finish_notify"), move || {
                    if ledger.observers.has("onChange") {
                        Ok(Resolution::Promise(crate::proto::with_callback_meter(
                            &here_ctx,
                            || {
                                ledger
                                    .observers
                                    .callback("onChange", notice, &super::super::here())
                            },
                        )))
                    } else {
                        Ok(Resolution::Value(W::Undefined))
                    }
                })
            };
            notify.await?;
            Ok(Resolution::Value(result))
        })
    }
}

/// A conflict's input: `(file, from, entry, doc, wholeByComplexity)`.
struct Proposal<'a> {
    file: &'a str,
    from: &'a W,
    entry: &'a W,
    doc: &'a W,
    whole_by_complexity: bool,
    /// The change is in the same place of the text as another one
    /// (`merge_text`; not the JavaScript's).
    same_place: bool,
}

/// `Ledger::merge_text`'s answer: a conflict, or what `record_file` is given.
enum TextMerge {
    Conflict,
    Runs {
        current: Option<Rc<Vec<core_text::Run>>>,
        merged: Option<Vec<core_text::Run>>,
    },
}

/// `merge_text`'s input: the document, the base row's and the new entry, and
/// the runs the view was made from.
struct TextChange<'a> {
    doc: &'a W,
    before: &'a W,
    entry: &'a W,
    before_runs: &'a Rc<Vec<core_text::Run>>,
    disabled: &'a HashSet<JsStr>,
    whole_by_complexity: bool,
}

impl Ledger {
    /// Merges a publication's text into a document others changed since its
    /// base, or finds that both changed the same place
    /// (`ledger_core::text::merge`; the JavaScript mixed the two). It is
    /// decided here, at the publication, and never again when the ledger is
    /// read. An unchanged document costs one walk over its runs, which
    /// `record_file` then does not read again.
    // port: inline await (awaited where it is called)
    async fn merge_text(
        self: &Rc<Self>,
        ctx: &Ctx,
        repo: &Repo,
        snapshot: &Option<Repo>,
        snapshot_inactive: &Rc<RefCell<Option<Rc<HashSet<JsStr>>>>>,
        operation: &W,
        change: TextChange<'_>,
    ) -> Result<TextMerge, W> {
        let TextChange {
            doc,
            before,
            entry,
            before_runs,
            disabled,
            whole_by_complexity,
        } = change;
        let plain = TextMerge::Runs {
            current: None,
            merged: None,
        };
        // Whole content is `conflict`'s.
        if !truthy(doc)
            || whole_by_complexity
            || truthy(&entry.get("whole"))
            || truthy(&before.get("whole"))
            || seq(&hash_or_null(before), &hash_or_null(entry))
        {
            return Ok(plain);
        }
        let id = doc.get("id");
        let current = self.runs_for(ctx, repo, &id).await?;
        // An operation of the base that was undone since is no change of
        // another one: publishing after the undo gives what undoing after the
        // publication gives. So it counts as active here.
        let mut inactive = disabled.clone();
        let base_inactive = snapshot_inactive.borrow().clone();
        if !inactive.is_empty()
            && let (Some(snapshot), Some(base_inactive)) = (snapshot, base_inactive)
        {
            let known = self.runs_for(ctx, snapshot, &id).await?;
            // port: for-of over an awaited value
            for run in known.iter() {
                for owner in run.owner.iter().chain(&run.deleted_by) {
                    if !base_inactive.contains(owner) {
                        inactive.remove(owner);
                    }
                }
            }
        }
        let base: Vec<&core_text::Run> = before_runs.iter().collect();
        let since = core_text::changed_since(&current, &base, &inactive);
        if matches!(since, core_text::Since::Nothing) {
            return Ok(TextMerge::Runs {
                current: Some(current),
                merged: None,
            });
        }
        if self
            .revisions_for(ctx, repo, &id)
            .await?
            .iter()
            .any(|revision| truthy(&revision.get("binary")))
        {
            return Ok(plain);
        }
        let core_text::Since::Changed(concurrent) = since else {
            // Nothing says where the others' changes are.
            return Ok(TextMerge::Conflict);
        };
        let bytes = bytes_for(&repo.objects(), &entry.get("hash")).await?;
        let merged = concurrent.merge(
            &current,
            &base,
            &bytes,
            &to_js_string(&operation.get("id")),
            &inactive,
            core_text::MUTATION_HUNK_WORK_BUDGET,
        );
        Ok(match merged {
            core_text::Merged::Conflict => TextMerge::Conflict,
            core_text::Merged::Runs(runs) => TextMerge::Runs {
                current: Some(current),
                merged: Some(runs),
            },
        })
    }

    /// `conflict(file, from, entry, doc, wholeByComplexity)` of the
    /// publication transaction: an async arrow resolving whether the change
    /// is withheld (it is then pushed to `conflicts`).
    // port: inline await (the async arrow `conflict`, awaited where it is called)
    async fn conflict(
        self: &Rc<Self>,
        ctx: &Ctx,
        repo: &Repo,
        published: &Paths,
        proposal: Proposal<'_>,
        conflicts: &mut Vec<W>,
    ) -> Result<bool, W> {
        let promise = {
            let (ledger, ctx, repo) = (self.clone(), ctx.clone(), repo.clone());
            let (file, from, entry, doc, whole_by_complexity, same_place) = (
                proposal.file.to_owned(),
                proposal.from.clone(),
                proposal.entry.clone(),
                proposal.doc.clone(),
                proposal.whole_by_complexity,
                proposal.same_place,
            );
            let destination = published
                .get(&file)
                .map_or(W::Undefined, |doc| doc.get("published"));
            async_fn(async move {
                let before = or_null(from.get("entry"));
                let current = if truthy(&doc.get("published").get("deleted")) {
                    W::Null
                } else {
                    or_null(doc.get("published"))
                };
                let changes_content = !seq(&hash_or_null(&before), &hash_or_null(&entry));
                let changes_mode = !same_permissions(&before, &entry);
                let whole = truthy(&entry.get("whole"))
                    || truthy(&before.get("whole"))
                    || whole_by_complexity
                    || (truthy(&doc)
                        && ledger
                            .revisions_for(&ctx, &repo, &doc.get("id"))
                            .await?
                            .iter()
                            .any(|revision| truthy(&revision.get("binary"))));
                let from_path = from.get("path");
                let moved_away = truthy(&from) && !seq(&from_path, &text(&file));
                let source_moved = moved_away && !seq(&current.get("path"), &from_path);
                let destination_taken = moved_away
                    && truthy(&destination)
                    && !seq(&destination.get("path"), &current.get("path"));
                // Another operation deleted the text this one changed (the
                // JavaScript brought the file back and named nothing).
                let deleted = truthy(&before) && matches!(current, W::Null);
                let content = changes_content
                    && (whole || !truthy(&entry) || deleted)
                    && !seq(&hash_or_null(&current), &hash_or_null(&before))
                    && !seq(&current.get("hash"), &entry.get("hash"));
                let mode = changes_mode
                    && !same_permissions(&current, &before)
                    && !same_permissions(&current, &entry);
                if !(source_moved || destination_taken || content || mode || same_place) {
                    return Ok(Resolution::Value(W::Null));
                }
                let mut value = vec![
                    ("path", text(&file)),
                    ("base", before),
                    ("current", current),
                    ("proposed", entry),
                ];
                if moved_away {
                    value.push(("source", from_path));
                }
                Ok(Resolution::Value(object(value)))
            })
        };
        let value = promise.await?;
        if matches!(value, W::Null) {
            return Ok(false);
        }
        conflicts.push(value);
        Ok(true)
    }

    /// The publication transaction of `finishOwned`: its async arrow under
    /// `locked(directory, …)`, resolving `lease.result`.
    #[allow(clippy::too_many_arguments)]
    fn publish(
        self: &Rc<Self>,
        ctx: &Ctx,
        repo: Repo,
        token: W,
        collected: Rc<Collected>,
        captured: W,
        renames: W,
        effect: W,
        snapshot_inactive: Rc<RefCell<Option<Rc<HashSet<JsStr>>>>>,
    ) -> WPromise {
        let (ledger, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            // The transaction's exclusive steps: finish_lookup, finish_reconcile,
            // finish_publish, finish_receipt and finish_materialize.
            let mut step_started = date_now();
            let stored = repo.get(&ctx, key("leases", &token)?).await?;
            if !truthy(&stored) {
                return Err(change_error("execution_unavailable", 409.0));
            }
            if seq_str(&stored.get("state"), "published") {
                return Ok(Resolution::Value(stored.get("result")));
            }
            let lease = shared(&stored);
            let session_id = session_of(&stored)?;
            let session = repo.get(&ctx, key("sessions", &session_id)?).await?;
            if !seq(&prop(&session, "generation")?, &stored.get("generation"))
                || truthy(&session.get("pending"))
            {
                return Err(change_error("execution_reverted", 409.0));
            }
            assert_native_admission(&ctx, &repo, &session_id).await?;
            if !seq_str(&stored.get("state"), "ready") {
                return Err(change_error("execution_not_ready", 409.0));
            }
            let preparation = stored.get("preparation");
            if seq_str(&preparation, "none") || seq_str(&preparation, "read-only") {
                // A read-only lease never publishes, whatever its empty view holds.
                let kind = if seq_str(&preparation, "none") {
                    "control"
                } else {
                    "process"
                };
                if !seq_str(&stored.get("executionKind"), kind) {
                    return Err(change_error("execution_not_ready", 409.0));
                }
                let operation = object(vec![
                    ("id", text(&crate::seams::draw_uuid("operation"))),
                    ("sequence", W::Number(next(&repo))),
                    ("scope", stored.get("scope")),
                    ("parentCallID", stored.get("parentCallID")),
                    ("promptSequence", stored.get("promptSequence")),
                    ("origins", stored.get("origins")),
                    ("active", W::Bool(true)),
                    ("origin", text("execution")),
                    ("files", W::Array(Vec::new())),
                    ("baseSequence", stored.get("baseSequence")),
                ]);
                repo.db
                    .set(&key("operations", &operation.get("id"))?, &operation)?;
                assign(&lease, "state", text("published"));
                assign(&lease, "cleanupPending", W::Bool(true));
                assign(
                    &lease,
                    "result",
                    object(vec![
                        ("operationID", operation.get("id")),
                        ("sequence", operation.get("sequence")),
                        ("files", W::Array(Vec::new())),
                    ]),
                );
                repo.db.set(&key("leases", &token)?, &lease.borrow())?;
                stage_effect(&ctx, &repo, &stored.get("scope"), &token, &effect).await?;
                return Ok(Resolution::Value(field(&lease, "result")));
            }
            if truthy(&effect) {
                return Err(change_error("untrusted_tool_effect", 409.0));
            }
            let (base, files, identities) =
                (&collected.base, &collected.files, &collected.identities);
            let mut union = super::Names::default();
            for file in base.keys().chain(files.keys()) {
                union.add(file);
            }
            let touched: Vec<String> = union
                .order
                .iter()
                .filter(|file| {
                    let entry = base.get(file).map(|row| row.get_ref("entry"));
                    !equal(
                        entry.as_deref().unwrap_or(crate::value::UNDEFINED),
                        files.get(file).unwrap_or(crate::value::UNDEFINED),
                    )
                })
                .cloned()
                .collect();
            let policy = stored.get("publicationPolicy");
            if !policy.is_undefined() {
                if !super::super::one_of(&policy, &["context-images", "interview-document"]) {
                    return Err(change_error("invalid_publication_policy", 409.0));
                }
                let relation = relative(
                    &super::super::path_arg(&stored.get("viewDirectory"))?,
                    &super::super::path_arg(&stored.get("workingDirectory"))?,
                );
                if relation == ".." || relation.starts_with("../") || relation.starts_with('/') {
                    return Err(change_error("invalid_publication_policy", 409.0));
                }
                let prefix = if relation.is_empty() {
                    String::new()
                } else {
                    format!("{relation}/")
                };
                let interview = seq_str(&policy, "interview-document");
                if interview && !interview_path(&stored.get("publicationPath")) {
                    return Err(change_error("invalid_publication_policy", 409.0));
                }
                let document = format!("{prefix}{}", path_key(&stored.get("publicationPath")));
                let allowed = |file: &str| {
                    if interview {
                        file == document
                    } else {
                        file.starts_with(&format!("{prefix}.opencode/images/"))
                            || file == format!("{prefix}.opencode/.gitignore")
                            || file
                                == format!(
                                    "{prefix}.opencode/.gitignore.oh-my-opencode-slim-legacy"
                                )
                    }
                };
                // This runs before reconcile or any publication decision.
                if touched.iter().any(|file| {
                    !allowed(file) || seq_str(&get_or_undefined(files, file).get("mode"), "120000")
                }) || !collected.ignored_inputs.is_empty()
                {
                    let code = if interview {
                        "interview_document_output_denied"
                    } else {
                        "context_asset_output_denied"
                    };
                    return Err(change_error(code, 409.0));
                }
            }
            execution_step(
                &ctx,
                &js("finish_touched"),
                0.0,
                Some(&W::Number(touched.len() as f64)),
            );
            execution_step(&ctx, &js("finish_lookup"), date_now() - step_started, None);
            {
                let (ledger, phase_ctx, repo, touched) =
                    (ledger.clone(), ctx.clone(), repo.clone(), touched.clone());
                timed_execution_step_of(&ctx, &js("finish_reconcile"), move || {
                    Ok(Resolution::Promise(ledger.reconcile(
                        &phase_ctx,
                        &repo,
                        Some(touched),
                    )))
                })
            }
            .await?;
            step_started = date_now();
            let mut renamed = Paths::default();
            let mut sources: HashSet<String> = HashSet::new();
            let W::Array(moves) = &renames else {
                return Err(change_error("invalid_rename_receipt", 409.0));
            };
            for change in moves {
                let (from, to) = (change.get("from"), change.get("to"));
                let safe =
                    |value: &W| matches!(value, W::String(path) if safe_change_path(path.units()));
                if !safe(&from)
                    || !safe(&to)
                    || seq(&from, &to)
                    || sources.contains(&path_key(&from))
                    || renamed.get(&path_key(&to)).is_some()
                    || base.get(&path_key(&from)).is_none()
                    || truthy(&get_or_undefined(files, &path_key(&from)))
                    || !truthy(&get_or_undefined(files, &path_key(&to)))
                {
                    return Err(change_error("invalid_rename_receipt", 409.0));
                }
                sources.insert(path_key(&from));
                renamed.set(&path_key(&to), get_or_undefined(base, &path_key(&from)));
            }
            let mut operation = object(vec![
                ("id", text(&crate::seams::draw_uuid("operation"))),
                ("sequence", W::Number(next(&repo))),
                ("scope", stored.get("scope")),
                ("parentCallID", stored.get("parentCallID")),
                ("promptSequence", stored.get("promptSequence")),
                ("origins", stored.get("origins")),
                ("active", W::Bool(true)),
                ("origin", text("execution")),
                ("files", W::Array(Vec::new())),
                ("baseSequence", stored.get("baseSequence")),
            ]);
            let mut changed = Paths::default();
            let mut moved: HashSet<String> = HashSet::new();
            let disabled = ledger.inactive(&ctx, &repo).await?;
            let mut conflicts: Vec<W> = Vec::new();
            // Read-only; the tree-identity cache applies only without pending writes.
            let published = if repo.db.pending_count() == 0 {
                ledger.snapshot_paths(&ctx, &repo).await?
            } else {
                ledger.active_paths(&ctx, &repo).await?
            };
            // `files`, `base` and `identities` are not changed by these loops.
            for (file, entry) in files.iter() {
                let mut from = nullish_or(
                    get_or_undefined(&renamed, file),
                    get_or_undefined(base, file),
                );
                if renamed.get(file).is_some() {
                    moved.insert(path_key(&prop(&from, "path")?));
                }
                if !truthy(&from) && truthy(entry) {
                    let candidate = match entry.get("identity") {
                        W::String(identity) => {
                            get_or_undefined(identities, &identity.to_string_lossy())
                        }
                        _ => W::Undefined,
                    };
                    if truthy(&candidate)
                        && !truthy(&get_or_undefined(files, &path_key(&candidate.get("path"))))
                    {
                        from = candidate.clone();
                        moved.insert(path_key(&candidate.get("path")));
                    }
                }
                if (seq_str(&from.get_ref("path"), file) && equal(&from.get_ref("entry"), entry))
                    || (!truthy(&from) && !truthy(entry))
                {
                    continue;
                }
                if !truthy(entry) {
                    continue;
                }
                let doc = if truthy(&from) {
                    repo.get(&ctx, key("files", &from.get("documentID"))?)
                        .await?
                } else {
                    W::Null
                };
                // Decided once, before conflict detection.
                let candidate_doc = nullish_or(doc.clone(), get_or_undefined(&published, file));
                let whole_by_complexity = ledger.complexity_whole(&repo, &candidate_doc).await?;
                let proposal = Proposal {
                    file,
                    from: &from,
                    entry,
                    doc: &candidate_doc,
                    whole_by_complexity,
                    same_place: false,
                };
                if ledger
                    .conflict(&ctx, &repo, &published, proposal, &mut conflicts)
                    .await?
                {
                    continue;
                }
                let before_runs = if truthy(&from) {
                    ledger
                        .base_runs(
                            &ctx,
                            &repo,
                            &captured,
                            &collected.snapshot,
                            &snapshot_inactive,
                            &from.get("documentID"),
                        )
                        .await?
                } else {
                    Rc::new(Vec::new())
                };
                let change = TextChange {
                    doc: &doc,
                    before: &from.get("entry"),
                    entry,
                    before_runs: &before_runs,
                    disabled: &disabled,
                    whole_by_complexity,
                };
                let (current, merged) = match ledger
                    .merge_text(
                        &ctx,
                        &repo,
                        &collected.snapshot,
                        &snapshot_inactive,
                        &operation,
                        change,
                    )
                    .await?
                {
                    TextMerge::Runs { current, merged } => (current, merged),
                    TextMerge::Conflict => {
                        let proposal = Proposal {
                            file,
                            from: &from,
                            entry,
                            doc: &candidate_doc,
                            whole_by_complexity,
                            same_place: true,
                        };
                        ledger
                            .conflict(&ctx, &repo, &published, proposal, &mut conflicts)
                            .await?;
                        continue;
                    }
                };
                let updated = ledger
                    .record_file(
                        &ctx,
                        &repo,
                        RecordInput {
                            doc: doc.clone(),
                            entry: entry.clone(),
                            file: file.clone(),
                            operation: operation.clone(),
                            disabled: disabled.clone(),
                            before_runs: Some(before_runs),
                            base_entry: from.get("entry"),
                            base_path: from.get("path"),
                            whole_by_complexity: Some(truthy(&doc) && whole_by_complexity),
                            current,
                            merged,
                        },
                    )
                    .await?;
                changed.set(&path_key(&updated.get("id")), updated);
            }
            for (file, from) in base.iter() {
                if files.get(file).is_some_and(truthy) || moved.contains(file) {
                    continue;
                }
                let doc = repo
                    .get(&ctx, key("files", &from.get("documentID"))?)
                    .await?;
                let proposal = Proposal {
                    file,
                    from,
                    entry: &W::Null,
                    doc: &doc,
                    whole_by_complexity: false,
                    same_place: false,
                };
                if ledger
                    .conflict(&ctx, &repo, &published, proposal, &mut conflicts)
                    .await?
                {
                    continue;
                }
                let updated = ledger
                    .record_file(
                        &ctx,
                        &repo,
                        RecordInput {
                            doc,
                            entry: W::Null,
                            file: file.clone(),
                            operation: operation.clone(),
                            disabled: disabled.clone(),
                            before_runs: None,
                            base_entry: W::Undefined,
                            base_path: W::Undefined,
                            whole_by_complexity: None,
                            current: None,
                            merged: None,
                        },
                    )
                    .await?;
                changed.set(&path_key(&updated.get("id")), updated);
            }
            execution_step(&ctx, &js("finish_publish"), date_now() - step_started, None);
            step_started = date_now();
            set_field(
                &mut operation,
                "files",
                W::Array(changed.keys().map(|id| text(id)).collect()),
            );
            if !conflicts.is_empty() {
                // Old readers project every normal revision. Conflicting proposals must
                // therefore live outside that prefix, with objects retained by receipt.
                let prefix = text(&format!("conflicts/{}", path_key(&token)));
                set_field(&mut operation, "conflicts", prefix.clone());
                repo.db
                    .set_list(
                        &ctx,
                        &prefix,
                        Values::Array(conflicts.clone()),
                        false,
                        0.0,
                        None,
                    )
                    .await?;
            }
            let mut rejected: HashSet<String> = HashSet::new();
            for row in &conflicts {
                rejected.insert(path_key(&row.get("path")));
                if truthy(&row.get("source")) {
                    rejected.insert(path_key(&row.get("source")));
                }
            }
            let mut receipt = Vec::new();
            for file in &union.order {
                let before = or_null(get_or_undefined(base, file).get("entry"));
                let after = or_null(get_or_undefined(files, file));
                if !rejected.contains(file) && !equal(&before, &after) {
                    receipt.push(object(vec![
                        ("path", text(file)),
                        ("before", before),
                        ("after", after),
                    ]));
                }
            }
            repo.db
                .set_list(
                    &ctx,
                    &text(&format!("publications/{}/files", path_key(&token))),
                    Values::Array(receipt),
                    false,
                    0.0,
                    None,
                )
                .await?;
            repo.db
                .set(&key("operations", &operation.get("id"))?, &operation)?;
            execution_step(&ctx, &js("finish_receipt"), date_now() - step_started, None);
            let accept: Rc<dyn Fn(W) -> Ret> = {
                let (lease, repo, token, operation, conflicts) = (
                    lease.clone(),
                    repo.clone(),
                    token.clone(),
                    operation.clone(),
                    conflicts.clone(),
                );
                let ignored = collected.ignored_inputs.clone();
                Rc::new(move |files: W| {
                    assign(&lease, "state", text("published"));
                    assign(&lease, "cleanupPending", W::Bool(true));
                    let mut result = vec![
                        ("operationID", operation.get("id")),
                        ("sequence", operation.get("sequence")),
                        ("files", files),
                    ];
                    if !conflicts.is_empty() {
                        result.push(("outcome", text("partial")));
                        result.push((
                            "conflicts",
                            W::Array(
                                conflicts
                                    .iter()
                                    .map(|row| {
                                        let mut out = vec![("path", row.get("path"))];
                                        if truthy(&row.get("source")) {
                                            out.push(("source", row.get("source")));
                                        }
                                        object(out)
                                    })
                                    .collect(),
                            ),
                        ));
                    }
                    if !ignored.is_empty() {
                        result.push(("ignoredInputs", W::Array(ignored.clone())));
                    }
                    assign(&lease, "result", object(result));
                    repo.db.set(&key("leases", &token)?, &lease.borrow())?;
                    Ok(Resolution::Value(W::Undefined))
                })
            };
            {
                let (ledger, phase_ctx, repo) = (ledger.clone(), ctx.clone(), repo.clone());
                let documents: Vec<W> = changed.entries().into_iter().map(|(_, doc)| doc).collect();
                timed_execution_step(&ctx, &js("finish_materialize"), move || {
                    Ok(Resolution::Promise(ledger.materialize(
                        &phase_ctx,
                        &repo,
                        documents,
                        Some(accept),
                        None,
                    )))
                })
            }
            .await?;
            Ok(Resolution::Value(field(&lease, "result")))
        })
    }

    /// `cleanupLease(input)`: an async function resolving whether the lease
    /// was cleaned.
    pub(crate) fn cleanup_lease(self: &Rc<Self>, input: &W, ctx: Ctx, label: Label) -> WPromise {
        let (ledger, input) = (self.clone(), input.clone());
        async_fn(async move {
            let token = prop(&input, "token")?;
            let leases = &ledger.core.leases;
            if map_get(&leases.preparations, &token).is_some()
                || map_get(&leases.settlements, &token).is_some()
            {
                return Ok(Resolution::Value(W::Bool(false)));
            }
            let lease = {
                let token = token.clone();
                ledger.snapshot_or_locked(
                    &ctx,
                    &label,
                    &input.get("directory"),
                    body(move |ctx, repo| {
                        let (ctx, token) = (ctx.clone(), token.clone());
                        let repo = repo.expect("a ledger");
                        Ok(Resolution::Promise(async_fn(async move {
                            let lease = repo.get(&ctx, key("leases", &token)?).await?;
                            if !truthy(&lease)
                                || truthy(&lease.get("cleaned"))
                                || !super::super::one_of(
                                    &lease.get("state"),
                                    &["published", "cancelled"],
                                )
                            {
                                // Only a cleanable lease is answered from the snapshot.
                                if repo.snapshot {
                                    return Err(change_error("snapshot_lease_unsettled", 409.0));
                                }
                                return Ok(Resolution::Value(W::Null));
                            }
                            if seq_str(&lease.get("executionKind"), "process")
                                && !truthy(&lease.get("cancelledBeforeStart"))
                            {
                                read_session_execution_receipt(&lease).await?;
                            } else if seq_str(&lease.get("state"), "published")
                                && !seq_str(&lease.get("executionKind"), "control")
                            {
                                return Ok(Resolution::Value(W::Null));
                            }
                            Ok(Resolution::Value(lease))
                        })))
                    }),
                    LockedOptions::default(),
                )
            }
            .await?;
            if !truthy(&lease) {
                return Ok(Resolution::Value(W::Bool(false)));
            }
            let record = ledger.view_record(&token);
            ledger.forget_view(&token);
            if prepared_size() > 0 {
                forget_prepared_baseline(&token);
            }
            let view = super::super::path_arg(&lease.get("viewDirectory"))?;
            // Only a published process lease, whose termination receipt was verified
            // above and whose view publication fully inspected, is parked for reuse.
            let parkable = match &record {
                Some(record) => {
                    record.files.borrow().is_some()
                        && views::view_reuse()
                        && seq_str(&lease.get("state"), "published")
                        && seq_str(&lease.get("executionKind"), "process")
                        && lease.get("preparation").is_undefined()
                        && !truthy(&lease.get("cancelledBeforeStart"))
                        && !truthy(&lease.get("rebootRecovery"))
                        && record.root == ledger.root_for(&path_key(&lease.get("projectDirectory")))
                }
                None => false,
            };
            let parked = match record.filter(|_| parkable) {
                Some(record) => {
                    let ledger_in = ledger.clone();
                    ledger
                        .park_view(record, &view)
                        .then(
                            |parked| Ok(Resolution::Value(parked)),
                            move |cause| {
                                ledger_in.diagnostic(object(vec![
                                    ("phase", text("view_standby")),
                                    ("state", text("failed")),
                                    (
                                        "code",
                                        nullish_or(cause.get("code"), text("view_standby_failed")),
                                    ),
                                ]));
                                Ok(Resolution::Value(false))
                            },
                        )
                        .await?
                }
                None => false,
            };
            // The parent holds termination.json. It is recovery evidence, not scratch.
            if !parked {
                views::remove_execution_directory(&view).await?;
            }
            views::remove_execution_directory(&odb::join(&[&odb::dirname(&view), "scratch"]))
                .await?;
            remove_execution_socket_directory(&lease).await?;
            let lease_token = lease.get("token");
            ledger
                .locked(
                    &ctx,
                    &label,
                    &input.get("directory"),
                    body(move |ctx, repo| {
                        let (ctx, token) = (ctx.clone(), lease_token.clone());
                        let repo = repo.expect("a ledger");
                        Ok(Resolution::Promise(async_fn(async move {
                            // Deterministic ref identity also recovers pins from older crash windows.
                            repo.db.release(&ctx, &token)?.await?;
                            let pages = agen::for_await(
                                repo.db
                                    .entries(&ctx, &text(&format!("bases/{}", path_key(&token)))),
                            );
                            while let Some(page) = pages.next().await? {
                                if let Err(reason) = repo.db.remove(&page.get("key")) {
                                    return Err(pages.close_throw(reason).await);
                                }
                            }
                            let mut current = repo.get(&ctx, key("leases", &token)?).await?;
                            if matches!(current, W::Undefined | W::Null) {
                                let shown = if current.is_undefined() {
                                    "undefined"
                                } else {
                                    "null"
                                };
                                return Err(type_error(&format!(
                                    "Cannot set properties of {shown} (setting 'cleaned')"
                                )));
                            }
                            set_field(&mut current, "cleaned", W::Bool(true));
                            set_field(&mut current, "cleanupPending", W::Bool(false));
                            repo.db.set(&key("leases", &token)?, &current)?;
                            Ok(Resolution::Value(W::Undefined))
                        })))
                    }),
                    LockedOptions::default(),
                )
                .await?;
            Ok(Resolution::Value(W::Bool(true)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `visible_runs` is `visibleMutationRuns` copied: the runs themselves
    /// only when every run is visible.
    #[test]
    fn visible_runs_are_the_filter_s_runs() {
        let id = JsStr::from("d");
        let none = HashSet::new();
        let apply = |runs: &[core_text::Run], after: &[u8], operation: &str| {
            core_text::apply_mutation_text(
                runs,
                &core_text::visible_mutation_runs(runs, &none),
                after,
                &JsStr::from(operation),
                core_text::MUTATION_HUNK_WORK_BUDGET,
            )
        };
        let base = core_text::initial_mutation_runs(b"alpha\nbeta\ngamma\n", &id);
        // One line inserted: hiding its operation hides one run.
        let inserted = apply(&base, b"alpha\nbeta\nnew\ngamma\n", "op1");
        // Lines replaced and added by two operations.
        let edited = apply(
            &apply(&base, b"alpha\nBETA\ngamma\nmore\n", "op1"),
            b"ALPHA\nBETA\ngamma\nmore\n",
            "op2",
        );
        for runs in [base, inserted, edited] {
            let runs = Rc::new(runs);
            for inactive in [
                vec![],
                vec!["op1"],
                vec!["op2"],
                vec!["op1", "op2"],
                vec!["op3"],
            ] {
                let inactive: HashSet<JsStr> = inactive.into_iter().map(JsStr::from).collect();
                let expected: Vec<core_text::Run> =
                    core_text::visible_mutation_runs(&runs, &inactive)
                        .into_iter()
                        .cloned()
                        .collect();
                let visible = visible_runs(&runs, &inactive);
                assert_eq!(*visible, expected, "{inactive:?}");
                assert_eq!(Rc::ptr_eq(&visible, &runs), expected.len() == runs.len());
            }
        }
    }
}
