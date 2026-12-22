//! Ledger maintenance of `lib/session-mutations.js` (plan package L3f):
//! `maintainLedger(root)` (`:360-396`) with its two compactions,
//! `compactBaselines` (`:768-817`) and `compactAncestry` (`:831-925`),
//! `countObjects` (`:358-359`), `putBytes` (`:424-433`) and
//! `baselineText` (`:150-157`), and the seam method `maintainLedger`
//! (`:3312`). The text engine's parts the compaction calls
//! (`minimizeMutationAncestry`, the run-row codec, the ancestry fence) are
//! ledger-core's ports (`ledger_core::text`), the minimization awaiting this
//! module's pause where the JavaScript awaits `pause()`.
//!
//! One JavaScript async function is one `async_fn`, one `await` one
//! `.await`; `withoutExecutionDeadline(fn)` is the context `fn` is given.
//! Timing (the 5 ms compaction slice, the 25 ms gap after each locked
//! batch, `yieldToEventLoop` every 64 documents) is the JavaScript's,
//! read from the host's clock where the JavaScript reads `Date.now()` or
//! `performance.now()`. The audit table is in the L3f report.
//!
//! A record no JavaScript writer makes and the text model does not hold
//! (`ledger_core::text`'s `Unsupported`: a run with an `owner` that is a
//! number, a range with an extra property) is not reduced: the document is
//! skipped with a failed `ledger_ancestry_compaction` diagnostic of code
//! `ledger_native_ancestry_unmodelled`, and the pass leaves no stamp, so a
//! later pass sees it again. A run page whose `bytes` is an array or an
//! object (which `Buffer.from` would read as bytes) fails the baseline pass
//! with the code `ledger_native_record_unmodelled`.
#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ledger_core::js::JsStr;
use ledger_core::text::{
    self as core_text, ANCESTRY_COMPACTED, AncestryPause, BASELINE_COMPACTED, BASELINE_PAGE,
    Minimized, PauseSite, RowError, Run,
};

use super::{
    Label, Ledger, LockedOptions, Maintenance, Snapshot, body, js, key, object, path_arg, seq,
    spread_into, text,
};
use crate::WPromise;
use crate::agen::{self, Co};
use crate::atomic_file::write_file_atomic;
use crate::ctx::{Ctx, js_error, type_error, without_execution_deadline};
use crate::durability::mark_object_if_unsynced;
use crate::git::{self, GitOptions, from_core};
use crate::host;
use crate::js::{Promise, Resolution, async_fn};
use crate::node::fs::{self as nfs, Data, WriteOptions, constants};
use crate::node::{code_of, odb};
use crate::store::{StoreOptions, Values, open_change_store, to_core};
use crate::value::{JsError, Obj, W, own_entries, to_js_string, to_number, truthy};

/// `COMPACT_BATCH`.
const COMPACT_BATCH: usize = 1024;
/// `ANCESTRY_COMPACTION_ENTRIES`.
const ANCESTRY_COMPACTION_ENTRIES: f64 = 1024.0;
/// `ANCESTRY_ENTRY_MIN_BYTES`.
const ANCESTRY_ENTRY_MIN_BYTES: f64 = 30.0;
/// `ANCESTRY_READ_BYTES`.
const ANCESTRY_READ_BYTES: f64 = 2.0 * 1024.0 * 1024.0;
/// `COMPACTION_SLICE_MS`.
const COMPACTION_SLICE_MS: f64 = 5.0;
/// `WARM_BATCH_GAP_MS`.
const WARM_BATCH_GAP_MS: f64 = 25.0;
/// The `timeoutMs` of maintenance's Git commands.
const PACK_TIMEOUT_MS: f64 = 10.0 * 60_000.0;

/// `process.env.DEVRYAN_LEDGER_PACK === '0'`.
pub(super) fn pack_off() -> bool {
    host::env("DEVRYAN_LEDGER_PACK").as_deref() == Some("0")
}

/// `baselineRefs()`.
fn baseline_refs() -> bool {
    host::env("DEVRYAN_LEDGER_BASELINE_REFS").as_deref() != Some("0")
}

/// `ancestryCompaction()`.
fn ancestry_compaction() -> bool {
    host::env("DEVRYAN_LEDGER_ANCESTRY_COMPACTION").as_deref() != Some("0")
}

/// `countObjects`' object: `Object.fromEntries` of `[name, Number(value)]`
/// per line (a later name replaces an earlier one's value in its place).
#[derive(Clone, Default)]
pub(super) struct Stats(Vec<(String, f64)>);

impl Stats {
    /// `(await git(…)).toString().trim().split('\n').map((line) => line.split(': '))
    /// .map(([name, value]) => [name, Number(value)])`.
    fn parse(output: &W) -> Stats {
        let text = match output {
            W::Bytes(bytes) => JsStr::from_utf8_lossy(bytes),
            _ => JsStr::new(),
        };
        let text = text.to_string_lossy();
        let mut stats = Stats::default();
        for line in text.trim_matches(|c: char| c.is_whitespace()).split('\n') {
            let mut parts = line.split(": ");
            let name = parts.next().unwrap_or("").to_owned();
            let value = match parts.next() {
                Some(value) => crate::value::string_to_number(js(value).units()),
                None => f64::NAN,
            };
            match stats.0.iter_mut().find(|(known, _)| *known == name) {
                Some(slot) => slot.1 = value,
                None => stats.0.push((name, value)),
            }
        }
        stats
    }

    /// `stats[name]` (`None`: `undefined`).
    pub(super) fn get(&self, name: &str) -> Option<f64> {
        self.0
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, value)| *value)
    }
}

/// `map.get(key)` of a `prefixIdentities` answer (`[prefix, oid | null]`
/// pairs in the `Map`'s order): `undefined` when absent.
fn identity_of(pairs: &W, prefix: &W) -> W {
    match pairs {
        W::Array(items) => items
            .iter()
            .find_map(|pair| match pair {
                W::Array(entry) if entry.first().is_some_and(|known| seq(known, prefix)) => {
                    Some(entry.get(1).cloned().unwrap_or(W::Undefined))
                }
                _ => None,
            })
            .unwrap_or(W::Undefined),
        _ => W::Undefined,
    }
}

/// `page.slice('runs/'.length, page.lastIndexOf('/'))` of a key.
fn document_of(page: &W) -> JsStr {
    let units = match page {
        W::String(page) => page.units().to_vec(),
        other => to_js_string(other).units().to_vec(),
    };
    let last = units.iter().rposition(|unit| *unit == u16::from(b'/'));
    let start = 5.min(units.len());
    let end = last.unwrap_or(0).min(units.len());
    if end <= start {
        return JsStr::new();
    }
    JsStr::from_units(units[start..end].to_vec())
}

/// `` `runs/${id}` ``.
fn runs_prefix(id: &JsStr) -> W {
    let mut prefix = JsStr::from("runs/");
    prefix.push_units(id.units());
    W::String(prefix)
}

/// `` `${prefix}/${BASELINE_PAGE}` ``.
fn baseline_page(prefix: &W) -> W {
    let mut page = to_js_string(prefix);
    page.push_str("/");
    page.push_str(BASELINE_PAGE);
    W::String(page)
}

/// `value.length` as an operand of `||`: a TypeError on `null` or
/// `undefined`, as V8 words it.
fn length_of(value: &W) -> Result<W, W> {
    match value {
        W::Undefined => Err(type_error(
            "Cannot read properties of undefined (reading 'length')",
        )),
        W::Null => Err(type_error(
            "Cannot read properties of null (reading 'length')",
        )),
        W::Array(items) => Ok(W::Number(items.len() as f64)),
        W::String(text) => Ok(W::Number(text.len() as f64)),
        other => Ok(other.get("length")),
    }
}

/// A run page's run, `{ ...run, text: Buffer.from(run.bytes, 'base64').toString('latin1') }`:
/// the spread properties and the text's bytes.
#[derive(Clone)]
struct InlineRun {
    fields: W,
    text: Rc<Vec<u8>>,
}

/// The run of one stored row, or what JavaScript throws making it.
fn inline_run(run: &W) -> Result<InlineRun, W> {
    let mut fields = Obj::new();
    spread_into(&mut fields, run);
    let bytes = match run {
        W::Undefined => {
            return Err(type_error(
                "Cannot read properties of undefined (reading 'bytes')",
            ));
        }
        W::Null => {
            return Err(type_error(
                "Cannot read properties of null (reading 'bytes')",
            ));
        }
        other => other.get("bytes"),
    };
    let text = match &bytes {
        W::String(encoded) => ledger_core::base64::decode(encoded.units()),
        W::Undefined | W::Null | W::Number(_) | W::Bool(_) => {
            let mut error = JsError::new(
                "TypeError",
                "The first argument must be of type string or an instance of Buffer, ArrayBuffer, or Array or an Array-like Object.",
            );
            error.set_field("code", text("ERR_INVALID_ARG_TYPE"));
            return Err(W::Error(Rc::new(error)));
        }
        _ => {
            let mut error = JsError::new("Error", "ledger_native_record_unmodelled");
            error.set_field("code", text("ledger_native_record_unmodelled"));
            return Err(W::Error(Rc::new(error)));
        }
    };
    Ok(InlineRun {
        fields: W::Object(fields),
        text: Rc::new(text),
    })
}

/// `baselineText(runs, id)`.
fn baseline_text(stored: &[InlineRun], id: &JsStr) -> Result<Option<Vec<u8>>, W> {
    let mut baseline = id.clone();
    baseline.push_str(":baseline");
    let baseline = W::String(baseline);
    let mut text: Vec<u8> = Vec::new();
    for run in stored {
        let fields = &run.fields;
        if !seq(&fields.get("id"), &baseline)
            || !matches!(fields.get("owner"), W::Null)
            || truthy(&length_of(&fields.get("deletedBy"))?)
            || truthy(&length_of(&fields.get("replaces"))?)
            || !seq(&fields.get("start"), &W::Number(text.len() as f64))
        {
            return Ok(None);
        }
        text.extend_from_slice(&run.text);
    }
    Ok((!text.is_empty()).then_some(text))
}

/// `putBytes({ root }, bytes)`: an async function resolving the hash.
pub(super) fn put_bytes(root: &str, bytes: Rc<Vec<u8>>) -> Promise<JsStr, W> {
    let root = root.to_owned();
    async_fn(async move {
        let hash = odb::sha256_hex(&bytes);
        let target = odb::join(&[&root, "objects", &hash]);
        match nfs::lstat(&target, false).await {
            Ok(stat) => mark_object_if_unsynced(&odb::dirname(&target), stat.ctime_ms()),
            Err(error) => {
                if code_of(&error) != "ENOENT" {
                    return Err(error);
                }
                write_file_atomic(&target, bytes).await?;
            }
        }
        Ok(Resolution::Value(JsStr::from(hash.as_str())))
    })
}

/// A failed maintenance diagnostic: `{ phase, state: 'failed', code:
/// cause?.code ?? fallback }`, with `...gitFailure(cause)` for the whole
/// maintenance.
fn failed(phase: &str, cause: &W, fallback: &str, git_failure: bool) -> W {
    let mut record = Obj::new();
    record.put("phase", text(phase));
    record.put("state", text("failed"));
    record.put(
        "code",
        match cause.get("code") {
            W::Undefined | W::Null => text(fallback),
            code => code,
        },
    );
    if git_failure {
        for (name, value) in own_entries(&git::git_failure(cause)) {
            record.set(name, value);
        }
    }
    W::Object(record)
}

/// A baseline candidate: `{ id, pages, marker }`.
#[derive(Clone)]
struct Candidate {
    id: JsStr,
    pages: Vec<W>,
    marker: W,
}

/// A document of the ancestry pass: `{ rows, bytes }`.
#[derive(Default)]
struct Document {
    rows: Vec<W>,
    bytes: f64,
}

/// What `runsOf(document)` gives: `null`, the runs, or (outside the text
/// model) neither.
#[derive(Clone)]
enum RunsOf {
    Null,
    Runs(Rc<Vec<Run>>),
    Unmodelled,
}

/// The ancestry pass's clock: `sliceStarted`, shared by `pace` and the
/// minimization's yield.
#[derive(Clone)]
struct Pacing {
    ledger: Rc<Ledger>,
    slice_started: Rc<Cell<f64>>,
}

impl Pacing {
    /// `pace()`: an async function.
    fn pace(&self) -> Promise<(), W> {
        let pacing = self.clone();
        async_fn(async move {
            if host::now() - pacing.slice_started.get() < COMPACTION_SLICE_MS {
                return Ok(Resolution::Value(()));
            }
            pacing.ledger.yield_to_foreground().await?;
            pacing.slice_started.set(host::now());
            Ok(Resolution::Value(()))
        })
    }
}

/// `minimizeMutationAncestry`'s `pause()` (`yieldNow` is
/// `yieldToForeground`, `sliceMs` `COMPACTION_SLICE_MS`): its own slice
/// clock, started when the minimization starts.
struct MinimizePause {
    ledger: Rc<Ledger>,
    slice_started: Rc<Cell<f64>>,
}

/// `pause()`: an async function.
fn minimize_pause(ledger: Rc<Ledger>, slice_started: Rc<Cell<f64>>) -> Promise<(), W> {
    async_fn(async move {
        if host::now() - slice_started.get() < COMPACTION_SLICE_MS {
            return Ok(Resolution::Value(()));
        }
        ledger.yield_to_foreground().await?;
        slice_started.set(host::now());
        Ok(Resolution::Value(()))
    })
}

impl AncestryPause for MinimizePause {
    // port: inline await (one JavaScript `await pause()`: the call of the async function above)
    async fn pause(&mut self, _site: PauseSite) {
        let paused = minimize_pause(self.ledger.clone(), self.slice_started.clone());
        // `yieldToForeground` never rejects (an immediate and `allSettled`).
        let _ = paused.await;
    }
}

/// `minimizeMutationAncestry(runs, { yieldNow: yieldToForeground, sliceMs: COMPACTION_SLICE_MS })`:
/// an async function.
fn minimize(ledger: Rc<Ledger>, runs: Rc<Vec<Run>>) -> Promise<Rc<Minimized>, W> {
    async_fn(async move {
        let mut pause = MinimizePause {
            ledger,
            slice_started: Rc::new(Cell::new(host::now())),
        };
        match core_text::minimize_mutation_ancestry(&runs, &mut pause).await {
            Ok(reduced) => Ok(Resolution::Value(Rc::new(reduced))),
            Err(error) => Err(js_error("Error", error.message())),
        }
    })
}

impl Ledger {
    /// `maintenanceStates.get(root) ?? { commits: 0, running: null, check: null }`, then
    /// `maintenanceStates.set(root, state)`.
    pub(super) fn maintenance_state(&self, root: &str) -> Rc<Maintenance> {
        let state = self
            .maintenance
            .borrow()
            .get(root)
            .unwrap_or_else(|| Rc::new(Maintenance::default()));
        self.maintenance.borrow_mut().set(root, state.clone());
        state
    }

    /// `countObjects(root)`: an async function.
    pub(super) fn count_objects(&self, ctx: &Ctx, root: &str) -> Promise<Rc<Stats>, W> {
        let (ctx, root) = (ctx.clone(), root.to_owned());
        async_fn(async move {
            let args = [
                String::from("--git-dir"),
                odb::join(&[&root, "git"]),
                String::from("count-objects"),
                String::from("-v"),
            ];
            let output = git::git(&ctx, &root, &args, &GitOptions::default()).await?;
            Ok(Resolution::Value(Rc::new(Stats::parse(&output))))
        })
    }

    /// `maintainLedger(root)`: `null` when packing is off, else the running
    /// maintenance (a promise that never rejects). `label` is the
    /// lock-operation label of the code that calls it (the frame's).
    pub(super) fn maintain_ledger(
        self: &Rc<Self>,
        ctx: &Ctx,
        label: &Label,
        root: &str,
    ) -> Option<WPromise> {
        if pack_off() {
            return None;
        }
        let state = self.maintenance_state(root);
        if let Some(running) = state.running.borrow().clone() {
            return Some(running);
        }
        state.commits.set(0.0);
        let inner = without_execution_deadline(ctx);
        let run = {
            let (ledger, ctx, label, root) = (self.clone(), inner, label.clone(), root.to_owned());
            async_fn(async move {
                let git_dir = odb::join(&[&root, "git"]);
                let run = |args: &[&str]| {
                    let mut all = vec![String::from("--git-dir"), git_dir.clone()];
                    all.extend(args.iter().map(|arg| (*arg).to_owned()));
                    git::git(
                        &ctx,
                        &root,
                        &all,
                        &GitOptions {
                            timeout_ms: Some(PACK_TIMEOUT_MS),
                            ..GitOptions::default()
                        },
                    )
                };
                // Its loose objects are packed below; a failure leaves inline pages.
                {
                    let failure = ledger.clone();
                    ledger
                        .compact_baselines(&ctx, &label, &root)
                        .catch(move |cause| {
                            failure.diagnostic(failed(
                                "ledger_compaction",
                                &cause,
                                "ledger_compaction_failed",
                                false,
                            ));
                            Ok(Resolution::Value(W::Undefined))
                        })
                        .await?;
                }
                {
                    let failure = ledger.clone();
                    ledger
                        .compact_ancestry(&ctx, &label, &root)
                        .catch(move |cause| {
                            failure.diagnostic(failed(
                                "ledger_ancestry_compaction",
                                &cause,
                                "ledger_compaction_failed",
                                false,
                            ));
                            Ok(Resolution::Value(W::Undefined))
                        })
                        .await?;
                }
                let stats = ledger.count_objects(&ctx, &root).await?;
                let expiry = {
                    let mut expiry = JsStr::from("--expire=");
                    expiry.push_units(to_js_string(&ledger.prune_expiry).units());
                    expiry.to_string_lossy()
                };
                if stats.get("count").unwrap_or(f64::NAN) >= to_number(&ledger.loose_objects) {
                    run(&["repack", "-d", "-q", "--no-write-bitmap-index"]).await?;
                    run(&["prune", &expiry]).await?;
                }
                if stats.get("packs").unwrap_or(0.0) + 1.0 >= to_number(&ledger.packs) {
                    run(&["repack", "-a", "-d", "-q", "--no-write-bitmap-index"]).await?;
                    run(&["prune", &expiry]).await?;
                }
                Ok(Resolution::Value(W::Undefined))
            })
        };
        let failure = self.clone();
        let owner = state.clone();
        let running = run
            .catch(move |cause| {
                // Still best effort (an unpacked ledger is only slower), but visible.
                failure.diagnostic(failed(
                    "ledger_maintenance",
                    &cause,
                    "ledger_maintenance_failed",
                    true,
                ));
                Ok(Resolution::Value(W::Undefined))
            })
            .finally(move || {
                *owner.running.borrow_mut() = None;
                Ok(Resolution::Value(W::Undefined))
            });
        *state.running.borrow_mut() = Some(running.clone());
        Some(running)
    }

    /// The seam method `maintainLedger({ directory })`:
    /// `resolveRepository(directory).then(({ directory: project }) => maintainLedger(rootFor(project)))`.
    pub(super) fn maintain_ledger_method(
        self: &Rc<Self>,
        input: &W,
        ctx: Ctx,
        label: Label,
    ) -> Result<WPromise, W> {
        let directory = match input {
            W::Undefined => {
                return Err(type_error(
                    "Cannot destructure property 'directory' of 'undefined' as it is undefined.",
                ));
            }
            W::Null => {
                return Err(type_error(
                    "Cannot destructure property 'directory' of 'object null' as it is null.",
                ));
            }
            other => other.get("directory"),
        };
        let ledger = self.clone();
        Ok(self
            .resolve_repository(&ctx, &directory)
            .then_ok(move |resolved| {
                let root = ledger.root_for(&resolved.directory);
                Ok(match ledger.maintain_ledger(&ctx, &label, &root) {
                    Some(running) => Resolution::Promise(running),
                    None => Resolution::Value(W::Null),
                })
            }))
    }

    /// The foreground work compaction yields to: `[...queues.values(),
    /// ...snapshotReads, ...preparations.values(), ...settlements.values()]`
    /// (no method that starts a preparation or settlement is ported).
    fn foreground(&self) -> (Vec<WPromise>, Vec<Promise<Snapshot, W>>) {
        (
            self.queues.borrow().values(),
            self.snapshot_reads.borrow().clone(),
        )
    }

    /// `yieldToForeground()`: an async function.
    fn yield_to_foreground(self: &Rc<Self>) -> Promise<(), W> {
        let ledger = self.clone();
        async_fn(async move {
            host::immediate::<W>().await?;
            loop {
                let (queues, reads) = ledger.foreground();
                if queues.is_empty() && reads.is_empty() {
                    break;
                }
                all_settled_of(queues, reads).await?;
            }
            Ok(Resolution::Value(()))
        })
    }

    /// The snapshot store of a compaction pass, its `meta.json`, and
    /// whether the pass goes on: an absent or foreign `meta`, or a project
    /// that now resolves to another root, ends it.
    // port: inline await (the opening lines shared by `compactBaselines` and `compactAncestry`)
    async fn compaction_snapshot(
        self: &Rc<Self>,
        ctx: &Ctx,
        root: &str,
    ) -> Result<Option<(crate::store::ChangeStore, W)>, W> {
        let db = open_change_store(
            ctx,
            root,
            &odb::join(&[root, "git"]),
            StoreOptions::default(),
        )
        .await?;
        let meta = db.get(ctx, &text("meta.json")).await?;
        // `meta?.version !== 1 || !path.isAbsolute(meta.directory ?? '')`.
        if !matches!(meta.get("version"), W::Number(version) if version == 1.0) {
            return Ok(None);
        }
        let absolute = match meta.get("directory") {
            W::Undefined | W::Null => false,
            directory => path_arg(&directory)?.starts_with('/'),
        };
        if !absolute {
            return Ok(None);
        }
        // A moved or deleted project resolves elsewhere; never lock another root.
        let resolved = self
            .resolve_repository(ctx, &meta.get("directory"))
            .then(
                |resolved| Ok(Resolution::Value(Some(resolved))),
                |_| Ok(Resolution::Value(None)),
            )
            .await?;
        match resolved {
            Some(resolved) if self.root_for(&resolved.directory) == root => Ok(Some((db, meta))),
            _ => Ok(None),
        }
    }

    /// `compactBaselines(root)`: an async function.
    fn compact_baselines(self: &Rc<Self>, ctx: &Ctx, label: &Label, root: &str) -> WPromise {
        let (ledger, ctx, label, root) =
            (self.clone(), ctx.clone(), label.clone(), root.to_owned());
        async_fn(async move {
            if !baseline_refs() {
                return Ok(Resolution::Value(W::Undefined));
            }
            let stamp = odb::join(&[&root, BASELINE_COMPACTED]);
            match nfs::access(&stamp, constants::F_OK).await {
                Ok(()) => return Ok(Resolution::Value(W::Undefined)),
                Err(cause) if code_of(&cause) != "ENOENT" => return Err(cause),
                Err(_) => {}
            }
            let Some((db, meta)) = ledger.compaction_snapshot(&ctx, &root).await? else {
                return Ok(Resolution::Value(W::Undefined));
            };
            let candidates: Rc<RefCell<Vec<Candidate>>> = Rc::new(RefCell::new(Vec::new()));
            let mut id: Option<JsStr> = None;
            let (mut pages, mut runs, mut inline, mut visited) =
                (Vec::new(), Vec::new(), true, 0u64);
            let entries = agen::for_await(db.entries(&ctx, &text("runs")));
            while let Some(entry) = entries.next().await? {
                let (page, value) = (entry.get("key"), entry.get("value"));
                let doc = document_of(&page);
                if id.as_ref() != Some(&doc) {
                    let considered = consider(
                        &root,
                        id.clone(),
                        pages.clone(),
                        runs.clone(),
                        inline,
                        candidates.clone(),
                    )
                    .await;
                    if let Err(cause) = considered {
                        return Err(entries.close_throw(cause).await);
                    }
                    id = Some(doc);
                    pages = Vec::new();
                    runs = Vec::new();
                    inline = true;
                    visited += 1;
                    if visited % 64 == 0
                        && let Err(cause) = host::immediate::<W>().await
                    {
                        return Err(entries.close_throw(cause).await);
                    }
                }
                pages.push(page);
                let W::Array(items) = value else {
                    inline = false;
                    continue;
                };
                for run in &items {
                    match inline_run(run) {
                        Ok(run) => runs.push(run),
                        Err(cause) => return Err(entries.close_throw(cause).await),
                    }
                }
            }
            consider(&root, id.clone(), pages, runs, inline, candidates.clone()).await?;
            let candidates = candidates.borrow().clone();
            let prefixes: Vec<W> = candidates
                .iter()
                .map(|candidate| runs_prefix(&candidate.id))
                .collect();
            // Read while the snapshot is still the published tree.
            let expected = db.prefix_identities(&ctx, prefixes.clone()).await?;
            let skipped = Rc::new(Cell::new(0usize));
            let compaction = Label {
                operation: js("ledger_compaction"),
                session_id: label.session_id.clone(),
            };
            let mut start = 0;
            while start < candidates.len() {
                let end = (start + COMPACT_BATCH).min(candidates.len());
                let batch: Rc<Vec<Candidate>> = Rc::new(candidates[start..end].to_vec());
                let batch_prefixes: Rc<Vec<W>> = Rc::new(prefixes[start..end].to_vec());
                let work = {
                    let (root, expected, skipped) =
                        (root.clone(), expected.clone(), skipped.clone());
                    body(move |ctx, repo| {
                        let (ctx, root, expected, skipped) =
                            (ctx.clone(), root.clone(), expected.clone(), skipped.clone());
                        let (batch, prefixes) = (batch.clone(), batch_prefixes.clone());
                        Ok(Resolution::Promise(async_fn(async move {
                            let Some(repo) = repo.filter(|repo| repo.root == root) else {
                                skipped.set(skipped.get() + batch.len());
                                return Ok(Resolution::Value(W::Undefined));
                            };
                            let current =
                                repo.db.prefix_identities(&ctx, prefixes.to_vec()).await?;
                            for (index, candidate) in batch.iter().enumerate() {
                                let prefix = &prefixes[index];
                                let wanted = identity_of(&expected, prefix);
                                if !truthy(&wanted) || !seq(&identity_of(&current, prefix), &wanted)
                                {
                                    skipped.set(skipped.get() + 1);
                                    continue;
                                }
                                for page in &candidate.pages {
                                    repo.db.remove(page)?;
                                }
                                repo.db.set(&baseline_page(prefix), &candidate.marker)?;
                            }
                            Ok(Resolution::Value(W::Undefined))
                        })))
                    })
                };
                ledger
                    .locked(
                        &ctx,
                        &compaction,
                        &meta.get("directory"),
                        work,
                        LockedOptions {
                            require_existing: true,
                            ..LockedOptions::default()
                        },
                    )
                    .await?;
                host::sleep::<W>(WARM_BATCH_GAP_MS).await?;
                start += COMPACT_BATCH;
            }
            // Skipped documents changed meanwhile; the next maintenance retries them.
            if skipped.get() == 0 {
                nfs::write_file(&stamp, &Data::Text(JsStr::new()), WriteOptions::WRITE).await?;
            }
            Ok(Resolution::Value(W::Undefined))
        })
    }

    /// `compactAncestry(root)`: an async function.
    fn compact_ancestry(self: &Rc<Self>, ctx: &Ctx, label: &Label, root: &str) -> WPromise {
        let (ledger, ctx, label, root) =
            (self.clone(), ctx.clone(), label.clone(), root.to_owned());
        async_fn(async move {
            if !ancestry_compaction() {
                return Ok(Resolution::Value(W::Undefined));
            }
            let stamp = odb::join(&[&root, ANCESTRY_COMPACTED]);
            match nfs::access(&stamp, constants::F_OK).await {
                Ok(()) => return Ok(Resolution::Value(W::Undefined)),
                Err(cause) if code_of(&cause) != "ENOENT" => return Err(cause),
                Err(_) => {}
            }
            let started = host::now();
            let Some((db, meta)) = ledger.compaction_snapshot(&ctx, &root).await? else {
                return Ok(Resolution::Value(W::Undefined));
            };
            let pacing = Pacing {
                ledger: ledger.clone(),
                slice_started: Rc::new(Cell::new(host::now())),
            };
            let mut documents: Vec<(JsStr, Rc<RefCell<Document>>)> = Vec::new();
            let rows = agen::for_await(db.committed_rows(&ctx, &text("runs")));
            while let Some(row) = rows.next().await? {
                let id = document_of(&row.get("key"));
                let document = match documents.iter().find(|(known, _)| *known == id) {
                    Some((_, document)) => document.clone(),
                    None => {
                        let document = Rc::new(RefCell::new(Document::default()));
                        documents.push((id, document.clone()));
                        document
                    }
                };
                {
                    let mut document = document.borrow_mut();
                    document.bytes += to_number(&row.get("size"));
                    document.rows.push(row);
                }
                if let Err(cause) = pacing.pace().await {
                    return Err(rows.close_throw(cause).await);
                }
            }
            // `if (document.bytes < …) documents.delete(id)` (a NaN size keeps it).
            documents.retain(|(_, document)| {
                let bound = ANCESTRY_COMPACTION_ENTRIES * ANCESTRY_ENTRY_MIN_BYTES;
                document.borrow().bytes.partial_cmp(&bound) != Some(std::cmp::Ordering::Less)
            });
            // Read while the snapshot is still the published tree.
            let expected = db
                .prefix_identities(
                    &ctx,
                    documents.iter().map(|(id, _)| runs_prefix(id)).collect(),
                )
                .await?;
            let (mut skipped, mut compacted) = (0usize, 0usize);
            let compaction = Label {
                operation: js("ledger_compaction"),
                session_id: label.session_id.clone(),
            };
            // port: for-of over an awaited value
            for (id, document) in documents {
                let attempt: Result<Option<Rc<Minimized>>, W> = async {
                    let runs = match runs_of(&ctx, &db, &document, &pacing).await? {
                        RunsOf::Null => return Ok(None),
                        RunsOf::Unmodelled => return Err(unmodelled()),
                        RunsOf::Runs(runs) => runs,
                    };
                    Ok(Some(minimize(ledger.clone(), runs).await?))
                }
                .await;
                let reduction = match attempt {
                    Ok(Some(reduction)) => reduction,
                    Ok(None) => continue,
                    Err(cause) if code_of(&cause) == "ledger_native_ancestry_unmodelled" => {
                        ledger.diagnostic(object(vec![
                            ("phase", text("ledger_ancestry_compaction")),
                            ("state", text("failed")),
                            ("code", text("ledger_native_ancestry_unmodelled")),
                        ]));
                        skipped += 1;
                        continue;
                    }
                    Err(cause) => {
                        // Read failures end the pass, which the next maintenance retries.
                        let code = cause.get("code");
                        if truthy(&code)
                            && !matches!(&code, W::String(code) if *code == js("invalid_change_record"))
                        {
                            return Err(cause);
                        }
                        // Malformed or cyclic ancestry stays as stored; reading it is unchanged.
                        ledger.diagnostic(object(vec![
                            ("phase", text("ledger_ancestry_compaction")),
                            ("state", text("failed")),
                            ("code", text("ledger_ancestry_unsupported")),
                        ]));
                        continue;
                    }
                };
                if !reduction.changed {
                    continue;
                }
                let encoded = {
                    let (reduction, pacing) = (reduction.clone(), pacing.clone());
                    agen::async_gen(move |co: Co<W, W>| async move {
                        let mut start = 0;
                        while start < reduction.runs.len() {
                            let end = (start + 256).min(reduction.runs.len());
                            let rows: Vec<Resolution<W, W>> =
                                core_text::encode_mutation_run_rows(&reduction.runs[start..end])
                                    .iter()
                                    .map(|row| Resolution::Value(from_core(row)))
                                    .collect();
                            co.delegate(agen::from_sync(agen::array(rows))).await?;
                            pacing.pace().await?;
                            start += 256;
                        }
                        Ok(())
                    })
                };
                // Pages are written before the lock; the locked commit only records them.
                let written_list = db.write_list(Values::Gen(encoded)).await?;
                let (objects, bytes) = (written_list.get("objects"), written_list.get("bytes"));
                let prefix = runs_prefix(&id);
                let work = {
                    let (root, expected, prefix, id) =
                        (root.clone(), expected.clone(), prefix.clone(), id.clone());
                    let (document, reduction) = (document.clone(), reduction.clone());
                    body(move |ctx, repo| {
                        let (ctx, root, expected, prefix, id) = (
                            ctx.clone(),
                            root.clone(),
                            expected.clone(),
                            prefix.clone(),
                            id.clone(),
                        );
                        let (document, reduction, objects, bytes) = (
                            document.clone(),
                            reduction.clone(),
                            objects.clone(),
                            bytes.clone(),
                        );
                        Ok(Resolution::Promise(async_fn(async move {
                            let Some(repo) = repo.filter(|repo| repo.root == root) else {
                                return Ok(Resolution::Value(W::Bool(false)));
                            };
                            let current = repo
                                .db
                                .prefix_identities(&ctx, vec![prefix.clone()])
                                .await?;
                            let wanted = identity_of(&expected, &prefix);
                            if !truthy(&wanted) || !seq(&identity_of(&current, &prefix), &wanted) {
                                return Ok(Resolution::Value(W::Bool(false)));
                            }
                            for row in &document.borrow().rows {
                                repo.db.remove(&row.get("key"))?;
                            }
                            repo.db.set(
                                &baseline_page(&prefix),
                                &from_core(&core_text::ancestry_format()),
                            )?;
                            let oids = match &objects {
                                W::Array(oids) => oids.clone(),
                                _ => Vec::new(),
                            };
                            repo.db.set_list_objects(&prefix, &oids, 1.0)?;
                            // A complexity recorded before the reduction would trip the guard.
                            let doc = repo
                                .db
                                .get(&ctx, &key("files", &W::String(id.clone()))?)
                                .await?;
                            if truthy(&doc.get("runsComplexity")) {
                                let mut updated = Obj::new();
                                spread_into(&mut updated, &doc);
                                updated.put(
                                    "runsComplexity",
                                    object(vec![
                                        ("entries", W::Number(reduction.after as f64)),
                                        ("bytes", bytes.clone()),
                                    ]),
                                );
                                repo.db.set(
                                    &key("files", &W::String(id.clone()))?,
                                    &W::Object(updated),
                                )?;
                            }
                            Ok(Resolution::Value(W::Bool(true)))
                        })))
                    })
                };
                let written = ledger
                    .locked(
                        &ctx,
                        &compaction,
                        &meta.get("directory"),
                        work,
                        LockedOptions {
                            require_existing: true,
                            ..LockedOptions::default()
                        },
                    )
                    .await?;
                if truthy(&written) {
                    compacted += 1;
                } else {
                    skipped += 1;
                }
                host::sleep::<W>(WARM_BATCH_GAP_MS).await?;
            }
            if compacted > 0 {
                ledger.diagnostic(object(vec![
                    ("phase", text("ledger_ancestry_compaction")),
                    ("state", text("completed")),
                    ("count", W::Number(compacted as f64)),
                    ("elapsedMs", W::Number(host::now() - started)),
                ]));
            }
            if skipped == 0 {
                nfs::write_file(&stamp, &Data::Text(JsStr::new()), WriteOptions::WRITE).await?;
            }
            Ok(Resolution::Value(W::Undefined))
        })
    }
}

/// The refusal of a document outside the text model.
fn unmodelled() -> W {
    let mut error = JsError::new("Error", "ledger_native_ancestry_unmodelled");
    error.set_field("code", text("ledger_native_ancestry_unmodelled"));
    W::Error(Rc::new(error))
}

/// `consider()`: an async function over the loop's variables as they stand
/// when it is called (the caller awaits it before changing them).
fn consider(
    root: &str,
    id: Option<JsStr>,
    pages: Vec<W>,
    runs: Vec<InlineRun>,
    inline: bool,
    candidates: Rc<RefCell<Vec<Candidate>>>,
) -> WPromise {
    let root = root.to_owned();
    async_fn(async move {
        let found = match (&id, inline) {
            (Some(id), true) => baseline_text(&runs, id)?,
            _ => None,
        };
        let (Some(id), Some(found)) = (id, found) else {
            return Ok(Resolution::Value(W::Undefined));
        };
        let size = found.len();
        let hash = put_bytes(&root, Rc::new(found)).await?;
        candidates.borrow_mut().push(Candidate {
            id,
            pages,
            marker: object(vec![
                ("baseline", W::String(hash)),
                ("size", W::Number(size as f64)),
            ]),
        });
        Ok(Resolution::Value(W::Undefined))
    })
}

/// `runsOf(document)`: an async function.
fn runs_of(
    ctx: &Ctx,
    db: &crate::store::ChangeStore,
    document: &Rc<RefCell<Document>>,
    pacing: &Pacing,
) -> Promise<RunsOf, W> {
    let (ctx, db, document, pacing) = (ctx.clone(), db.clone(), document.clone(), pacing.clone());
    async_fn(async move {
        let rows = document.borrow().rows.clone();
        let mut pages: Vec<W> = Vec::new();
        let mut start = 0;
        while start < rows.len() {
            let mut batch = Vec::new();
            let mut bytes = 0.0;
            while start < rows.len()
                && (batch.is_empty()
                    || bytes + to_number(&rows[start].get("size")) <= ANCESTRY_READ_BYTES)
            {
                batch.push(rows[start].clone());
                bytes += to_number(&rows[start].get("size"));
                start += 1;
            }
            let read = agen::for_await(db.read_rows(&ctx, Values::Array(batch)));
            while let Some(entry) = read.next().await? {
                pages.push(entry.get("value"));
            }
            pacing.pace().await?;
        }
        let first = pages.first().cloned().unwrap_or(W::Undefined);
        let skip = usize::from(core_text::ancestry_format_page(&to_core(&first)));
        let body = &pages[skip.min(pages.len())..];
        if body.iter().any(|page| !matches!(page, W::Array(_))) {
            return Ok(Resolution::Value(RunsOf::Null));
        }
        let rows: Vec<W> = body
            .iter()
            .flat_map(|page| match page {
                W::Array(items) => items.clone(),
                _ => Vec::new(),
            })
            .collect();
        let entries: f64 = rows
            .iter()
            .map(|row| match row.get("replaces") {
                W::Array(replaces) => replaces.len() as f64,
                _ => 0.0,
            })
            .sum();
        if entries < ANCESTRY_COMPACTION_ENTRIES {
            return Ok(Resolution::Value(RunsOf::Null));
        }
        let values: Vec<_> = rows.iter().map(to_core).collect();
        match core_text::decode_mutation_run_rows(&values) {
            Ok(runs) => Ok(Resolution::Value(RunsOf::Runs(Rc::new(runs)))),
            Err(RowError::Invalid) => Err(type_error("invalid mutation run row")),
            Err(RowError::Unsupported) => Ok(Resolution::Value(RunsOf::Unmodelled)),
        }
    })
}

/// `Promise.allSettled([...queues, ...snapshotReads])`, its outcomes
/// dropped: each item's reaction in order, the result fulfilled once the
/// last has run.
fn all_settled_of(queues: Vec<WPromise>, reads: Vec<Promise<Snapshot, W>>) -> Promise<(), W> {
    let (promise, resolvers) = Promise::with_resolvers();
    let remaining = Rc::new(Cell::new(1usize));
    let finish = {
        let (remaining, resolvers) = (remaining.clone(), resolvers.clone());
        Rc::new(move || {
            remaining.set(remaining.get() - 1);
            if remaining.get() == 0 {
                resolvers.fulfill(());
            }
        })
    };
    for item in queues {
        remaining.set(remaining.get() + 1);
        let (done, failed) = (finish.clone(), finish.clone());
        let _ = item.then::<()>(
            move |_| {
                (*done)();
                Ok(Resolution::Value(()))
            },
            move |_| {
                (*failed)();
                Ok(Resolution::Value(()))
            },
        );
    }
    for item in reads {
        remaining.set(remaining.get() + 1);
        let (done, failed) = (finish.clone(), finish.clone());
        let _ = item.then::<()>(
            move |_| {
                (*done)();
                Ok(Resolution::Value(()))
            },
            move |_| {
                (*failed)();
                Ok(Resolution::Value(()))
            },
        );
    }
    (*finish)();
    promise
}
