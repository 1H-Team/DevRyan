//! The ledger's mutating core of `lib/session-mutations.js` as far as plan
//! package L3f (second part) goes, and on it the warm family:
//!
//! - the record readers: `revisionsFor` (`:926-930`), `runsFor`
//!   (`:696-722`), `cachedRecords`, `readInactive` and `inactive`
//!   (`:675-695`), `readActivePaths` (`:946-953`), `committedFileIndex`
//!   (`:967-1014`, without `byPath`, which only `activePathsFor` reads),
//!   `activePaths` and `snapshotPaths` (`:1015-1020`);
//! - the writers: `saveRuns` (`:733-751`), `complexityWhole` (`:753-760`),
//!   `recordFile` (`:1055-1094`), and `inspect` (`ledger.rs`, L3c's
//!   `inspectMutationFile`) with `putBytes` (`maintenance.rs`);
//! - the walk: `inputClassifier`, `ignoredAmong`, `classifierFor`
//!   (`:1095-1129`), `walkFiles` (`:1130-1167`), `observedNames`
//!   (`:1168-1178`), `mapBounded` (`:239-253`);
//! - `observe` (`:1207-1354`) with its install batches, and the seam method
//!   `warm` (`:2465-2487`).
//!
//! The text engine (`initialMutationRuns`, `applyMutationText`,
//! `visibleMutationRuns`, the run-row codec and the choice `saveRuns`
//! makes) is ledger-core's (`ledger_core::text`).
//!
//! One JavaScript async function is one `async_fn`, one `await` one
//! `.await`, an async generator one `agen::async_gen`. Batch sizes, the
//! 64-file chunks, the 32-row warm yield, the 25 ms warm batch gap and every
//! `yieldToEventLoop` are the JavaScript's. The audit table is in the L3f
//! report (part 2).
//!
//! A run record outside the text model, or a row the JavaScript reads with
//! a `TypeError`, is refused when the document's pages have all been read
//! (the JavaScript refuses it at its page): the code
//! `ledger_native_record_unmodelled` for the first, a `TypeError` for the
//! second.
#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ledger_core::js::{JsStr, Value};
use ledger_core::paths::safe_change_path;
use ledger_core::text::{
    self as core_text, BASELINE_PAGE, LoadError, MUTATION_HUNK_WORK_BUDGET, Run, SavePlan,
};

use super::{
    Label, Ledger, LockedOptions, Ordered, Repo, body, equal, js, key, object, permissions, seq,
    seq_str, spread_into, stringify, text,
};
use crate::WPromise;
use crate::agen::{self, Abrupt, Co};
use crate::ctx::{
    Ctx, Meter, check_execution_admission, execution_diagnostic, execution_progress,
    execution_progress_meter, type_error, wait_for_execution_queue,
};
use crate::git::{self, GitOptions, Input, change_error, from_core};
use crate::host;
use crate::js::{Promise, Resolution, async_fn};
use crate::node::fs::{self as nfs, Data, WriteOptions, constants};
use crate::node::{code_of, odb};
use crate::objects::{Verified, bytes_for, mutation_file_stamp, mutation_file_stamp_sync};
use crate::store::{ChangeStore, StoreOptions, Values, open_change_store, to_core};
use crate::value::{JsError, Obj, W, is_safe_integer, same_json, to_js_string, to_number, truthy};

#[path = "leases.rs"]
mod leases;
#[path = "natives.rs"]
mod natives;
#[path = "restore.rs"]
mod restore;
#[path = "transactions.rs"]
mod transactions;
#[path = "views.rs"]
mod views;

/// `FILE_CONCURRENCY`.
const FILE_CONCURRENCY: usize = 8;
/// `INSTALL_BATCH` (the diagnostics' threshold; the batches are the options').
const INSTALL_BATCH: f64 = 128.0;
/// `INITIAL_INSTALL_BATCH`.
const INITIAL_INSTALL_BATCH: f64 = 1024.0;
/// `INSTALL_BATCH_BYTES`.
const INSTALL_BATCH_BYTES: f64 = 32.0 * 1024.0 * 1024.0;
/// `WARM_MAX_FILES`, `WARM_MAX_BYTES`.
const WARM_MAX_FILES: f64 = 20_000.0;
const WARM_MAX_BYTES: f64 = 512.0 * 1024.0 * 1024.0;
/// `WARM_BATCH_GAP_MS`.
const WARM_BATCH_GAP_MS: f64 = 25.0;
/// `WARM_YIELD_ROWS`.
const WARM_YIELD_ROWS: usize = 32;
/// `GRANULAR_TEXT_BYTES`.
const GRANULAR_TEXT_BYTES: f64 = 8.0 * 1024.0 * 1024.0;
/// `DEPENDENCY_INPUT_NAMES` (`execution-inputs.js`).
const INPUT_NAMES: [&str; 3] = ["node_modules", ".venv", "__pycache__"];
/// `DOCUMENT_COMPLEXITY`.
const COMPLEXITY: [(&str, f64); 4] = [
    ("warnEntries", 250_000.0),
    ("warnBytes", 16.0 * 1024.0 * 1024.0),
    ("ceilingEntries", 1_000_000.0),
    ("ceilingBytes", 64.0 * 1024.0 * 1024.0),
];
/// The `limit` of the listing and `check-ignore` commands.
const LISTING_LIMIT: f64 = 64.0 * 1024.0 * 1024.0;

fn env_is(name: &str, value: &str) -> bool {
    host::env(name).as_deref() == Some(value)
}

/// `fastIngest()`.
fn fast_ingest() -> bool {
    !env_is("DEVRYAN_LEDGER_FAST_INGEST", "0")
}

/// `restampBatching()`.
fn restamp_batching() -> bool {
    !env_is("DEVRYAN_LEDGER_RESTAMP_BATCH", "0")
}

/// `recordCacheOff()`.
fn record_cache_off() -> bool {
    env_is("DEVRYAN_LEDGER_RECORD_CACHE", "0")
}

/// `syncWalks()`: the runtime is the ledger worker's (`synchronousWalks: true`).
fn sync_walks() -> bool {
    !env_is("DEVRYAN_LEDGER_SYNC_WALKS", "0")
}

/// `complexityGuard()`.
fn complexity_guard() -> bool {
    !env_is("DEVRYAN_LEDGER_COMPLEXITY_GUARD", "0")
}

/// `baselineRefs()`.
fn baseline_refs() -> bool {
    !env_is("DEVRYAN_LEDGER_BASELINE_REFS", "0")
}

/// `Date.now()`.
fn date_now() -> f64 {
    host::now().floor()
}

/// `value ?? fallback`.
fn nullish_or(value: W, fallback: W) -> W {
    match value {
        W::Undefined | W::Null => fallback,
        other => other,
    }
}

/// `(value ?? 0)` as an operand of `<`.
fn number_or_zero(value: W) -> f64 {
    to_number(&nullish_or(value, W::Number(0.0)))
}

/// `value >= limit` of a stored count (`undefined` is `NaN`: false).
fn at_least(value: &W, limit: f64) -> bool {
    to_number(value) >= limit
}

/// The string a path key is held as.
fn path_key(value: &W) -> String {
    match value {
        // `String(text)` is the text itself.
        W::String(text) => text.to_string_lossy(),
        other => to_js_string(other).to_string_lossy(),
    }
}

/// `path.posix.dirname(file)` of a relative path.
fn posix_dirname(file: &str) -> String {
    let trimmed = file.trim_end_matches('/');
    match trimmed.rfind('/') {
        None => String::from("."),
        Some(0) => String::from("/"),
        Some(at) => trimmed[..at].to_owned(),
    }
}

/// `underInput(file, inputs)`.
fn under_input(file: &str, inputs: &HashSet<String>) -> bool {
    if inputs.contains(file) {
        return true;
    }
    let mut parent = posix_dirname(file);
    while parent != "." {
        if inputs.contains(&parent) {
            return true;
        }
        let next = posix_dirname(&parent);
        if next == parent {
            break;
        }
        parent = next;
    }
    false
}

// --- the records' maps --------------------------------------------------------

/// A `Map` from a file path to its document, in insertion order: the
/// entries in that order, and where each key is among them (so iterating
/// looks nothing up).
#[derive(Clone, Default)]
pub(super) struct Paths {
    entries: Vec<(String, W)>,
    at: HashMap<String, usize>,
}

impl Paths {
    fn get(&self, file: &str) -> Option<&W> {
        self.at.get(file).map(|at| &self.entries[*at].1)
    }

    /// `map.set(file, doc)`: a known key keeps its place.
    fn set(&mut self, file: &str, doc: W) {
        match self.at.entry(file.to_owned()) {
            std::collections::hash_map::Entry::Occupied(known) => {
                self.entries[*known.get()].1 = doc;
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                self.entries.push((slot.key().clone(), doc));
                slot.insert(self.entries.len() - 1);
            }
        }
    }

    fn delete(&mut self, file: &str) {
        if let Some(removed) = self.at.remove(file) {
            self.entries.remove(removed);
            for at in self.at.values_mut() {
                if *at > removed {
                    *at -= 1;
                }
            }
        }
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn keys(&self) -> impl Iterator<Item = &String> {
        self.entries.iter().map(|(file, _)| file)
    }

    /// `for (const [file, value] of map)` over a map the loop leaves as it
    /// is: the entries in insertion order, borrowed.
    pub(super) fn iter(&self) -> impl Iterator<Item = (&String, &W)> {
        self.entries.iter().map(|(file, value)| (file, value))
    }

    /// `[...map]`: the entries in insertion order.
    fn entries(&self) -> Vec<(String, W)> {
        self.entries.clone()
    }

    /// The winner rule of `readActivePaths` and `committedFileIndex`: the
    /// highest published sequence, the earliest on a tie.
    fn consider(&mut self, value: &W) {
        let published = value.get("published");
        if !truthy(&published) {
            return;
        }
        let file = path_key(&published.get("path"));
        let wins = match self.get(&file) {
            None => true,
            Some(known) => {
                number_or_zero(known.get("published").get("sequence"))
                    < number_or_zero(published.get("sequence"))
            }
        };
        if wins {
            self.set(&file, value.clone());
        }
    }
}

/// An ordered set of strings (`new Set()` of paths).
#[derive(Default)]
struct Names {
    order: Vec<String>,
    seen: HashSet<String>,
}

impl Names {
    fn add(&mut self, name: &str) {
        if self.seen.insert(name.to_owned()) {
            self.order.push(name.to_owned());
        }
    }
}

/// `fileIndexRecords`' value: document key to `{ oid, value }`.
type Records = HashMap<JsStr, (W, W)>;

/// `committedFileIndex`'s answer: `{ winners, byPath }`, `byPath` every
/// published document per path as `[documentKey, value]` in listing order.
#[derive(Clone, Default)]
pub(super) struct FileIndex {
    winners: Rc<Paths>,
    by_path: Rc<HashMap<String, Vec<(JsStr, W)>>>,
}

/// `observations`' value: a pass `{ started, work, progress, authoritative, superseded }`.
pub(super) struct Pass {
    started: f64,
    work: RefCell<Option<WPromise>>,
    progress: Option<Meter>,
    authoritative: bool,
    superseded: Cell<bool>,
}

impl Pass {
    fn work(&self) -> WPromise {
        self.work
            .borrow()
            .clone()
            .unwrap_or_else(|| crate::js::value(W::Undefined))
    }
}

/// The runtime's state of this module.
pub(super) struct Core {
    install_batch: f64,
    initial_install_batch: f64,
    warn_entries: f64,
    warn_bytes: f64,
    ceiling_entries: f64,
    ceiling_bytes: f64,
    record_cache: RefCell<Ordered<Promise<Rc<HashSet<JsStr>>, W>>>,
    file_indexes: RefCell<Ordered<Promise<Rc<FileIndex>, W>>>,
    file_index_records: RefCell<Ordered<Rc<Records>>>,
    compacted_roots: RefCell<HashSet<String>>,
    observations: RefCell<Ordered<Rc<Pass>>>,
    /// The view standbys' state (`views.rs`).
    views: views::Views,
    /// The leases' state (`leases.rs`).
    leases: leases::Leases,
    /// The direct receipts' open batches (`natives.rs`).
    natives: natives::Natives,
}

impl Core {
    /// The options `createSessionMutationRuntime` reads (checked by
    /// `check_runtime_options` before).
    pub(super) fn new(worker_data: &W) -> Core {
        let batching = worker_data.get("batching");
        let batch = |name: &str, default: f64| match batching.get(name) {
            W::Number(value) => value,
            _ => default,
        };
        let complexity = worker_data.get("complexity");
        let limit = |name: &str| {
            let default = COMPLEXITY
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, value)| *value)
                .unwrap_or(f64::NAN);
            match complexity.get(name) {
                W::Number(value) => value,
                _ => default,
            }
        };
        Core {
            install_batch: batch("install", INSTALL_BATCH),
            initial_install_batch: batch("initialInstall", INITIAL_INSTALL_BATCH),
            warn_entries: limit("warnEntries"),
            warn_bytes: limit("warnBytes"),
            ceiling_entries: limit("ceilingEntries"),
            ceiling_bytes: limit("ceilingBytes"),
            record_cache: RefCell::new(Ordered::new()),
            file_indexes: RefCell::new(Ordered::new()),
            file_index_records: RefCell::new(Ordered::new()),
            compacted_roots: RefCell::new(HashSet::new()),
            observations: RefCell::new(Ordered::new()),
            views: views::Views::default(),
            leases: leases::Leases::new(),
            natives: natives::Natives::default(),
        }
    }

    /// `overWarning(stored)`.
    fn over_warning(&self, stored: &W) -> bool {
        at_least(&stored.get("entries"), self.warn_entries)
            || at_least(&stored.get("bytes"), self.warn_bytes)
    }
}

/// `map.delete(key); map.set(key, value)` then the LRU bound.
fn touch<V: Clone>(map: &RefCell<Ordered<V>>, key: &str, value: V, bound: usize) {
    let mut map = map.borrow_mut();
    map.set(key, value);
    while map.0.len() > bound {
        map.0.remove(0);
    }
}

// --- mapBounded ---------------------------------------------------------------

/// The mapper of `mapBounded`: `fn(item, index)`, which may throw before it
/// returns its promise.
type Mapper<I, T> = Rc<dyn Fn(I, usize) -> Result<Promise<T, W>, W>>;

/// `mapBounded(items, fn, FILE_CONCURRENCY)`: an async function.
fn map_bounded<I: Clone + 'static, T: Clone + Default + 'static>(
    items: Vec<I>,
    f: Mapper<I, T>,
) -> Promise<Vec<T>, W> {
    async_fn(async move {
        let items = Rc::new(items);
        let results: Rc<RefCell<Vec<T>>> = Rc::new(RefCell::new(vec![T::default(); items.len()]));
        let next = Rc::new(Cell::new(0usize));
        let failed = Rc::new(Cell::new(false));
        let worker = || {
            let (items, results, next, failed, f) = (
                items.clone(),
                results.clone(),
                next.clone(),
                failed.clone(),
                f.clone(),
            );
            async_fn(async move {
                while !failed.get() && next.get() < items.len() {
                    let index = next.get();
                    next.set(index + 1);
                    let outcome = match f(items[index].clone(), index) {
                        Ok(pending) => pending.await,
                        Err(reason) => Err(reason),
                    };
                    match outcome {
                        Ok(value) => results.borrow_mut()[index] = value,
                        Err(reason) => {
                            failed.set(true);
                            return Err(reason);
                        }
                    }
                }
                Ok(Resolution::Value(()))
            })
        };
        let workers: Vec<Resolution<(), W>> = (0..FILE_CONCURRENCY.min(items.len()))
            .map(|_| Resolution::Promise(worker()))
            .collect();
        let settled = Promise::all_settled(workers).await?;
        if let Some(Err(reason)) = settled.into_iter().find(Result::is_err) {
            return Err(reason);
        }
        let out = results.borrow().clone();
        Ok(Resolution::Value(out))
    })
}

// --- the walk -----------------------------------------------------------------

/// `inputClassifier`'s answer: `{ directory, tracked }`.
pub(super) struct Classifier {
    directory: String,
    tracked: HashSet<String>,
}

/// `walk`: `{ classifier, strict, inputs, maxFiles?, maxEntries?, assertCurrent?, excluded? }`.
struct Walk {
    classifier: RefCell<Option<Rc<Classifier>>>,
    strict: bool,
    /// `excluded`: paths never yielded nor descended (`finishOwned`'s inputs).
    excluded: Option<Rc<HashSet<String>>>,
    inputs: RefCell<HashSet<String>>,
    max_files: f64,
    max_entries: f64,
    assert_current: Option<Rc<dyn Fn() -> Result<(), W>>>,
}

impl Walk {
    /// `walk.assertCurrent?.()`.
    fn assert_current(&self) -> Result<(), W> {
        match &self.assert_current {
            Some(check) => check(),
            None => Ok(()),
        }
    }
}

/// A directory listing awaited: `await fs.readdir(…)`, or `await` of
/// `readdirSync`'s array.
fn list_directory(directory: &str) -> Result<Promise<Rc<Vec<nfs::Dirent>>, W>, W> {
    if sync_walks() {
        // port: sync call
        let entries = nfs::readdir_with_file_types_sync(directory)?;
        return Ok(crate::js::value(Rc::new(entries)));
    }
    Ok(nfs::readdir_with_file_types(directory)
        .then_ok(|entries| Ok(Resolution::Value(Rc::new(entries)))))
}

/// The failed input classification diagnostic.
fn inputs_failed(cause: &W) -> W {
    object(vec![
        ("phase", text("ledger_inputs")),
        ("state", text("failed")),
        (
            "code",
            nullish_or(cause.get("code"), text("ledger_inputs_failed")),
        ),
    ])
}

impl Ledger {
    /// `inputClassifier(directory, vcs)`: an async function.
    fn input_classifier(
        &self,
        ctx: &Ctx,
        directory: &str,
        vcs: bool,
    ) -> Promise<Option<Rc<Classifier>>, W> {
        let (ctx, directory) = (ctx.clone(), directory.to_owned());
        async_fn(async move {
            if !vcs {
                return Ok(Resolution::Value(None));
            }
            let mut tracked: HashSet<String> = HashSet::new();
            let args = [
                String::from("ls-files"),
                String::from("-z"),
                String::from("--cached"),
            ];
            let files = agen::for_await(git::git_tokens(
                &ctx,
                &directory,
                &args,
                &GitOptions::default(),
            ));
            while let Some(file) = files.next().await? {
                if let Err(reason) = check_execution_admission(&ctx) {
                    return Err(files.close_throw(reason).await);
                }
                let mut parent = posix_dirname(&path_key(&file));
                while parent != "." && !tracked.contains(&parent) {
                    tracked.insert(parent.clone());
                    let next = posix_dirname(&parent);
                    if next == parent {
                        break;
                    }
                    parent = next;
                }
            }
            Ok(Resolution::Value(Some(Rc::new(Classifier {
                directory,
                tracked,
            }))))
        })
    }

    /// `ignoredAmong(classifier, directories)`: an async function.
    fn ignored_among(
        &self,
        ctx: &Ctx,
        classifier: Rc<Classifier>,
        directories: Vec<String>,
    ) -> Promise<Rc<HashSet<String>>, W> {
        let ctx = ctx.clone();
        async_fn(async move {
            let candidates: Vec<String> = directories
                .into_iter()
                .filter(|directory| !classifier.tracked.contains(directory))
                .collect();
            if candidates.is_empty() {
                return Ok(Resolution::Value(Rc::new(HashSet::new())));
            }
            let mut input = candidates.join("\0");
            input.push('\0');
            let options = GitOptions {
                input: Input::Text(JsStr::from(input.as_str())),
                limit: Some(LISTING_LIMIT),
                accept_exit_codes: vec![1.0],
                ..GitOptions::default()
            };
            let args = [
                String::from("check-ignore"),
                String::from("-z"),
                String::from("--stdin"),
            ];
            let output = git::git(&ctx, &classifier.directory, &args, &options).await?;
            let text = match &output {
                W::Bytes(bytes) => JsStr::from_utf8_lossy(bytes).to_string_lossy(),
                other => to_js_string(other).to_string_lossy(),
            };
            Ok(Resolution::Value(Rc::new(
                text.split('\0')
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect(),
            )))
        })
    }

    /// `classifierFor(directory, vcs, strict)`: an async function.
    fn classifier_for(
        self: &Rc<Self>,
        ctx: &Ctx,
        directory: &str,
        vcs: bool,
        strict: bool,
    ) -> Promise<Option<Rc<Classifier>>, W> {
        let (ledger, ctx, directory) = (self.clone(), ctx.clone(), directory.to_owned());
        async_fn(async move {
            match ledger.input_classifier(&ctx, &directory, vcs).await {
                Ok(classifier) => Ok(Resolution::Value(classifier)),
                Err(cause) => {
                    check_execution_admission(&ctx)?;
                    if strict {
                        return Err(cause);
                    }
                    ledger.diagnostic(inputs_failed(&cause));
                    Ok(Resolution::Value(None))
                }
            }
        })
    }

    /// `walkFiles(root, walk)`: an async generator of relative file paths.
    fn walk_files(self: &Rc<Self>, ctx: &Ctx, root: &str, walk: Rc<Walk>) -> agen::AsyncGen<W, W> {
        let (ledger, ctx, root) = (self.clone(), ctx.clone(), root.to_owned());
        agen::async_gen(move |co: Co<W, W>| async move {
            let mut visited = 0f64;
            let mut level: Vec<String> = vec![String::new()];
            while !level.is_empty() {
                let mut directories: Vec<String> = Vec::new();
                for relative in &level {
                    walk.assert_current()?;
                    let listed = list_directory(&odb::join(&[&root, relative]))?.await?;
                    // port: for-of over an awaited value
                    for entry in listed.iter() {
                        check_execution_admission(&ctx)?;
                        walk.assert_current()?;
                        if entry.name == ".git"
                            || odb::resolve(&root, &odb::join(&[relative, &entry.name]))
                                == ledger.storage
                        {
                            continue;
                        }
                        visited += 1.0;
                        if visited > walk.max_entries {
                            return Err(Abrupt::Throw(change_error("ledger_warm_budget", 409.0)));
                        }
                        let file = if relative.is_empty() {
                            entry.name.clone()
                        } else {
                            format!("{relative}/{}", entry.name)
                        };
                        if walk
                            .excluded
                            .as_ref()
                            .is_some_and(|excluded| excluded.contains(&file))
                        {
                            continue;
                        }
                        if INPUT_NAMES.contains(&entry.name.as_str()) {
                            walk.inputs.borrow_mut().insert(file);
                            continue;
                        }
                        if entry.is_directory() {
                            directories.push(file);
                        } else {
                            co.yield_(Resolution::Value(W::String(JsStr::from(file.as_str()))))
                                .await?;
                        }
                    }
                    execution_progress(&ctx);
                }
                let mut ignored: Rc<HashSet<String>> = Rc::new(HashSet::new());
                let classifier = walk.classifier.borrow().clone();
                if let Some(classifier) = classifier
                    && !directories.is_empty()
                {
                    match ledger
                        .ignored_among(&ctx, classifier, directories.clone())
                        .await
                    {
                        Ok(found) => ignored = found,
                        Err(cause) => {
                            check_execution_admission(&ctx)?;
                            if walk.strict {
                                return Err(Abrupt::Throw(cause));
                            }
                            ledger.diagnostic(inputs_failed(&cause));
                            *walk.classifier.borrow_mut() = None;
                        }
                    }
                }
                for directory in ignored.iter() {
                    walk.inputs.borrow_mut().insert(directory.clone());
                }
                level = if ignored.is_empty() {
                    directories
                } else {
                    directories
                        .into_iter()
                        .filter(|directory| !ignored.contains(directory))
                        .collect()
                };
                host::immediate::<W>().await?;
            }
            Ok(())
        })
    }

    /// `observedNames(directory, paths, walk)`: an async function.
    fn observed_names(
        self: &Rc<Self>,
        ctx: &Ctx,
        directory: &str,
        paths: Rc<Paths>,
        walk: Rc<Walk>,
    ) -> Promise<Rc<Vec<String>>, W> {
        let (ledger, ctx, directory) = (self.clone(), ctx.clone(), directory.to_owned());
        async_fn(async move {
            let mut found: Vec<String> = Vec::new();
            let files = agen::for_await(ledger.walk_files(&ctx, &directory, walk.clone()));
            while let Some(file) = files.next().await? {
                let W::String(name) = &file else { continue };
                if safe_change_path(name.units()) {
                    found.push(name.to_string_lossy());
                    if found.len() as f64 > walk.max_files {
                        return Err(files
                            .close_throw(change_error("ledger_warm_budget", 409.0))
                            .await);
                    }
                }
            }
            let mut names = Names::default();
            {
                let inputs = walk.inputs.borrow();
                for file in paths.keys() {
                    if !under_input(file, &inputs) {
                        names.add(file);
                    }
                }
            }
            for file in &found {
                names.add(file);
            }
            Ok(Resolution::Value(Rc::new(names.order)))
        })
    }
}

// --- the record readers -------------------------------------------------------

/// `` `${prefix}/${id}` ``.
fn under(prefix: &str, id: &W) -> W {
    let mut out = JsStr::from(prefix);
    out.push_str("/");
    out.push_units(to_js_string(id).units());
    W::String(out)
}

fn invalid_record() -> W {
    change_error("invalid_change_record", 409.0)
}

fn unmodelled() -> W {
    let mut error = JsError::new("Error", "ledger_native_record_unmodelled");
    error.set_field("code", text("ledger_native_record_unmodelled"));
    W::Error(Rc::new(error))
}

impl Ledger {
    /// `revisionsFor(repo, id)`: an async function.
    fn revisions_for(&self, ctx: &Ctx, repo: &Repo, id: &W) -> Promise<Vec<W>, W> {
        let (ctx, db, prefix) = (ctx.clone(), repo.db.clone(), under("revisions", id));
        async_fn(async move {
            let mut revisions = Vec::new();
            let listed = agen::for_await(db.list(&ctx, &prefix));
            while let Some(revision) = listed.next().await? {
                revisions.push(revision);
            }
            Ok(Resolution::Value(revisions))
        })
    }

    /// `runsFor(repo, id)`: an async function. The pages are read as the
    /// JavaScript reads them (a marker's content object awaited at its
    /// page); the runs are ledger-core's `load_document` of them.
    fn runs_for(&self, ctx: &Ctx, repo: &Repo, id: &W) -> Promise<Rc<Vec<Run>>, W> {
        self.runs_for_in(ctx, repo, id, "runs")
    }

    /// `runsFor(repo, id, prefix)`: an async function. Every page is read,
    /// awaited and checked as before; what is computed from the pages alone
    /// (each page's two tests, and the runs `load_document` decodes from
    /// the pages, the id and the baselines read) is taken from
    /// [`read_page`] and [`decoded_runs`] when the same pages were read
    /// before, which give what the computation gives.
    fn runs_for_in(
        &self,
        ctx: &Ctx,
        repo: &Repo,
        id: &W,
        prefix: &str,
    ) -> Promise<Rc<Vec<Run>>, W> {
        let (ctx, repo, id, prefix) = (ctx.clone(), repo.clone(), id.clone(), prefix.to_owned());
        async_fn(async move {
            let mut pages: Vec<W> = Vec::new();
            let mut oids: Option<Vec<JsStr>> = Some(Vec::new());
            let mut cores: Vec<Option<Value>> = Vec::new();
            let mut baselines: Vec<Vec<u8>> = Vec::new();
            let (mut marker, mut fenced, mut first, mut runs) = (false, false, true, 0usize);
            let entries = agen::for_await(repo.db.entries(&ctx, &under(&prefix, &id)));
            while let Some(entry) = entries.next().await? {
                let value = entry.get("value");
                let oid = page_oid(&entry);
                // Kept as it is read; the checks below read the kept copy.
                let reading = read_page(&value, oid.as_ref(), &mut cores);
                oids = oids.zip(oid).map(|(mut oids, oid)| {
                    oids.push(oid);
                    oids
                });
                pages.push(value.clone());
                // The format page is valid only as a document's first page.
                if first && reading.format {
                    fenced = true;
                    first = false;
                    continue;
                }
                first = false;
                if fenced {
                    if !matches!(value, W::Array(_)) {
                        return Err(entries.close_throw(invalid_record()).await);
                    }
                    continue;
                }
                // A marker is the document's only page.
                if marker {
                    return Err(entries.close_throw(invalid_record()).await);
                }
                let is_marker = match reading.marker {
                    Ok(found) => found,
                    Err(()) => {
                        let reason = type_error("Cannot convert object to primitive value");
                        return Err(entries.close_throw(reason).await);
                    }
                };
                if is_marker && runs > 0 {
                    return Err(entries.close_throw(invalid_record()).await);
                }
                if is_marker {
                    let bytes = match bytes_for(&repo.objects(), &value.get("baseline")).await {
                        Ok(bytes) => bytes,
                        Err(reason) => return Err(entries.close_throw(reason).await),
                    };
                    if !seq(&W::Number(bytes.len() as f64), &value.get("size")) {
                        return Err(entries.close_throw(invalid_record()).await);
                    }
                    runs += usize::from(!bytes.is_empty());
                    baselines.push(bytes.as_ref().clone());
                    marker = true;
                    continue;
                }
                let W::Array(items) = &value else {
                    return Err(entries.close_throw(invalid_record()).await);
                };
                runs += items.len();
            }
            let id = to_js_string(&id);
            if let Some(runs) = decoded_runs(&id, oids.as_deref(), &pages, &baselines) {
                return Ok(Resolution::Value(runs));
            }
            let cores: Vec<Value> = pages
                .iter()
                .zip(cores)
                .map(|(page, core)| core.unwrap_or_else(|| to_core(page)))
                .collect();
            let mut supplied = baselines.clone().into_iter();
            let loaded = core_text::load_document::<()>(&cores, &id, |_| {
                Ok(supplied.next().unwrap_or_default())
            });
            match loaded {
                Ok(runs) => {
                    let runs = Rc::new(runs);
                    keep_decoded(DecodedRuns {
                        id,
                        oids,
                        pages,
                        baselines,
                        runs: runs.clone(),
                    });
                    Ok(Resolution::Value(runs))
                }
                Err(LoadError::InvalidChangeRecord | LoadError::Bytes(())) => Err(invalid_record()),
                Err(LoadError::TypeError) => Err(type_error(
                    "Cannot read properties of undefined (reading 'bytes')",
                )),
                Err(LoadError::Unsupported) => Err(unmodelled()),
            }
        })
    }

    /// `readInactive(repo)`: an async function.
    fn read_inactive(&self, ctx: &Ctx, repo: &Repo) -> Promise<Rc<HashSet<JsStr>>, W> {
        let (ctx, db) = (ctx.clone(), repo.db.clone());
        async_fn(async move {
            let mut ids = HashSet::new();
            let entries = agen::for_await(db.entries(&ctx, &text("operations")));
            while let Some(entry) = entries.next().await? {
                let value = entry.get("value");
                if !truthy(&value.get("active")) || truthy(&value.get("fileUndone")) {
                    ids.insert(to_js_string(&value.get("id")));
                }
            }
            Ok(Resolution::Value(Rc::new(ids)))
        })
    }

    /// `inactive(repo)`: `cachedRecords(repo, 'operations', readInactive, (ids) => new Set(ids))`,
    /// an async function.
    fn inactive(self: &Rc<Self>, ctx: &Ctx, repo: &Repo) -> Promise<Rc<HashSet<JsStr>>, W> {
        let (ledger, ctx, repo) = (self.clone(), ctx.clone(), repo.clone());
        async_fn(async move {
            if record_cache_off() || repo.db.pending_count() != 0 {
                return Ok(Resolution::Promise(ledger.read_inactive(&ctx, &repo)));
            }
            let identity = repo.db.prefix_identity(&ctx, &text("operations")).await?;
            if !truthy(&identity) {
                return Ok(Resolution::Promise(ledger.read_inactive(&ctx, &repo)));
            }
            let cache_key = format!(
                "{}\0operations\0{}",
                repo.root,
                to_js_string(&identity).to_string_lossy()
            );
            let known = ledger.core.record_cache.borrow().get(&cache_key);
            let entry = match known {
                Some(entry) => {
                    ledger.core.record_cache.borrow_mut().delete(&cache_key);
                    entry
                }
                None => {
                    let entry = ledger.read_inactive(&ctx, &repo);
                    let (owner, ours, key) = (ledger.clone(), entry.clone(), cache_key.clone());
                    let _ = entry.catch(move |_| {
                        let current = owner.core.record_cache.borrow().get(&key);
                        if current.is_some_and(|current| current.same(&ours)) {
                            owner.core.record_cache.borrow_mut().delete(&key);
                        }
                        Ok(Resolution::Value(Rc::new(HashSet::new())))
                    });
                    entry
                }
            };
            touch(&ledger.core.record_cache, &cache_key, entry.clone(), 8);
            let ids = entry.await?;
            Ok(Resolution::Value(Rc::new((*ids).clone())))
        })
    }

    /// `readActivePaths(repo)`: an async function.
    fn read_active_paths(&self, ctx: &Ctx, repo: &Repo) -> Promise<Rc<Paths>, W> {
        let (ctx, db) = (ctx.clone(), repo.db.clone());
        async_fn(async move {
            let mut paths = Paths::default();
            let entries = agen::for_await(db.entries(&ctx, &text("files")));
            while let Some(entry) = entries.next().await? {
                paths.consider(&entry.get("value"));
            }
            Ok(Resolution::Value(Rc::new(paths)))
        })
    }

    /// `committedFileIndex(repo)`: an async function resolving `{ winners, byPath }`.
    fn committed_file_index(self: &Rc<Self>, ctx: &Ctx, repo: &Repo) -> Promise<Rc<FileIndex>, W> {
        let (ledger, ctx, repo) = (self.clone(), ctx.clone(), repo.clone());
        async_fn(async move {
            let Some(tree) = repo.db.tree() else {
                return Ok(Resolution::Value(Rc::new(FileIndex::default())));
            };
            let identity = repo.db.committed_identity(&ctx, &text("files")).await?;
            if !truthy(&identity) {
                return Ok(Resolution::Value(Rc::new(FileIndex::default())));
            }
            let cache_key = format!(
                "{}\0{}",
                repo.root,
                to_js_string(&identity).to_string_lossy()
            );
            let known = ledger.core.file_indexes.borrow().get(&cache_key);
            let work = match known {
                Some(work) => {
                    ledger.core.file_indexes.borrow_mut().delete(&cache_key);
                    work
                }
                None => {
                    let work = ledger.build_file_index(&ctx, &repo, tree);
                    let (owner, ours, key, root) = (
                        ledger.clone(),
                        work.clone(),
                        cache_key.clone(),
                        repo.root.clone(),
                    );
                    let _ = work.catch(move |_| {
                        let current = owner.core.file_indexes.borrow().get(&key);
                        if current.is_some_and(|current| current.same(&ours)) {
                            owner.core.file_indexes.borrow_mut().delete(&key);
                        }
                        owner.core.file_index_records.borrow_mut().delete(&root);
                        Ok(Resolution::Value(Rc::new(FileIndex::default())))
                    });
                    work
                }
            };
            touch(&ledger.core.file_indexes, &cache_key, work.clone(), 2);
            Ok(Resolution::Promise(work))
        })
    }

    /// The async arrow `committedFileIndex` runs for a new tree identity.
    fn build_file_index(
        self: &Rc<Self>,
        ctx: &Ctx,
        repo: &Repo,
        tree: JsStr,
    ) -> Promise<Rc<FileIndex>, W> {
        let (ledger, ctx, root) = (self.clone(), ctx.clone(), repo.root.clone());
        async_fn(async move {
            // A read-only store of the committed tree never lists a staged row.
            let committed = open_change_store(
                &ctx,
                &root,
                &odb::join(&[&root, "git"]),
                StoreOptions {
                    at: Some(W::String(tree)),
                    ..StoreOptions::default()
                },
            )
            .await?;
            let previous = if env_is("DEVRYAN_LEDGER_INCREMENTAL_FILE_INDEX", "0") {
                None
            } else {
                ledger.core.file_index_records.borrow().get(&root)
            };
            let mut records: Records = HashMap::new();
            let mut rows: Vec<JsStr> = Vec::new();
            if let Some(previous) = previous {
                let mut missing: Vec<W> = Vec::new();
                let listed = agen::for_await(committed.committed_rows(&ctx, &text("files")));
                while let Some(row) = listed.next().await? {
                    let document = to_js_string(&row.get("key"));
                    rows.push(document.clone());
                    match previous.get(&document) {
                        Some(known) if seq(&known.0, &row.get("oid")) => {
                            records.insert(document, known.clone());
                        }
                        _ => missing.push(row),
                    }
                }
                let read = agen::for_await(committed.read_rows(&ctx, Values::Array(missing)));
                while let Some(row) = read.next().await? {
                    records.insert(
                        to_js_string(&row.get("key")),
                        (row.get("oid"), row.get("value")),
                    );
                }
            } else {
                let entries = agen::for_await(committed.entries(&ctx, &text("files")));
                while let Some(entry) = entries.next().await? {
                    let document = to_js_string(&entry.get("key"));
                    rows.push(document.clone());
                    records.insert(document, (entry.get("oid"), entry.get("value")));
                }
            }
            let records = Rc::new(records);
            ledger.core.file_index_records.borrow_mut().delete(&root);
            touch(&ledger.core.file_index_records, &root, records.clone(), 2);
            let mut winners = Paths::default();
            let mut by_path: HashMap<String, Vec<(JsStr, W)>> = HashMap::new();
            for document in &rows {
                if let Some((_, value)) = records.get(document) {
                    let published = value.get("published");
                    if !truthy(&published) {
                        continue;
                    }
                    by_path
                        .entry(path_key(&published.get("path")))
                        .or_default()
                        .push((document.clone(), value.clone()));
                    winners.consider(value);
                }
            }
            Ok(Resolution::Value(Rc::new(FileIndex {
                winners: Rc::new(winners),
                by_path: Rc::new(by_path),
            })))
        })
    }

    /// `activePaths(repo)`: an async function (a private copy).
    fn active_paths(self: &Rc<Self>, ctx: &Ctx, repo: &Repo) -> Promise<Rc<Paths>, W> {
        let (ledger, ctx, repo) = (self.clone(), ctx.clone(), repo.clone());
        async_fn(async move {
            if record_cache_off() || repo.db.pending_count() != 0 {
                return Ok(Resolution::Promise(ledger.read_active_paths(&ctx, &repo)));
            }
            let index = ledger.committed_file_index(&ctx, &repo).await?;
            Ok(Resolution::Value(Rc::new((*index.winners).clone())))
        })
    }

    /// `snapshotPaths(repo)`: an async function (the shared winners).
    fn snapshot_paths(self: &Rc<Self>, ctx: &Ctx, repo: &Repo) -> Promise<Rc<Paths>, W> {
        let (ledger, ctx, repo) = (self.clone(), ctx.clone(), repo.clone());
        async_fn(async move {
            if env_is("DEVRYAN_LEDGER_SNAPSHOT_REUSE", "0")
                || record_cache_off()
                || repo.db.pending_count() != 0
            {
                return Ok(Resolution::Promise(ledger.read_active_paths(&ctx, &repo)));
            }
            let index = ledger.committed_file_index(&ctx, &repo).await?;
            Ok(Resolution::Value(index.winners.clone()))
        })
    }
}

// --- what runsFor computes from pages alone ----------------------------------

/// The two tests `runsFor` makes on a page: the format page, and the
/// baseline marker (`Err`: its `baseline` has no string form).
#[derive(Clone, Copy)]
struct PageReading {
    format: bool,
    marker: Result<bool, ()>,
}

/// A document's runs as `load_document` gave them, and all it was given
/// (with the pages' object ids when every page had one: they only narrow
/// the search).
struct DecodedRuns {
    id: JsStr,
    oids: Option<Vec<JsStr>>,
    pages: Vec<W>,
    baselines: Vec<Vec<u8>>,
    runs: Rc<Vec<Run>>,
}

const PAGE_READINGS_KEPT: usize = 16;
const DECODED_KEPT: usize = 4;

thread_local! {
    /// Recent pages (with their object ids) and their readings, most recent last.
    static PAGE_READINGS: RefCell<Vec<(JsStr, W, PageReading)>> = const { RefCell::new(Vec::new()) };
    /// Recent documents' runs, most recent last.
    static DECODED: RefCell<Vec<DecodedRuns>> = const { RefCell::new(Vec::new()) };
}

/// A listed page's object id (`entry.oid`), when it is a string.
fn page_oid(entry: &W) -> Option<JsStr> {
    match entry.get_ref("oid").as_ref() {
        W::String(oid) => Some(oid.clone()),
        _ => None,
    }
}

/// The page's two tests: both are functions of the page alone, so a page
/// the same as one tested before ([`same_json`], which converts alike) has
/// its answers; only pages read under the same object id are compared
/// (the id narrows the search, `same_json` decides), and a page without
/// one is not kept. Otherwise the page is converted to the core model,
/// tested, and the conversion kept in `cores` for `load_document`.
fn read_page(page: &W, oid: Option<&JsStr>, cores: &mut Vec<Option<Value>>) -> PageReading {
    let known = oid.and_then(|oid| {
        PAGE_READINGS.with(|readings| {
            let mut readings = readings.borrow_mut();
            let at = readings
                .iter()
                .position(|(known_oid, known, _)| known_oid == oid && same_json(known, page))?;
            let entry = readings.remove(at);
            let reading = entry.2;
            readings.push(entry);
            Some(reading)
        })
    });
    if let Some(reading) = known {
        cores.push(None);
        return reading;
    }
    let core = to_core(page);
    let reading = PageReading {
        format: core_text::ancestry_format_page(&core),
        marker: core_text::baseline_marker(&core).map_err(|_| ()),
    };
    cores.push(Some(core));
    if let Some(oid) = oid {
        PAGE_READINGS.with(|readings| {
            let mut readings = readings.borrow_mut();
            readings.push((oid.clone(), page.clone(), reading));
            if readings.len() > PAGE_READINGS_KEPT {
                readings.remove(0);
            }
        });
    }
    reading
}

/// The runs `load_document` decoded before from the same id, the same
/// pages ([`same_json`]) and the same baselines: it is a function of them
/// alone. Where both reads have every page's object id, different ids skip
/// the comparison (they only narrow the search). The runs are shared;
/// every reader only reads them.
fn decoded_runs(
    id: &JsStr,
    oids: Option<&[JsStr]>,
    pages: &[W],
    baselines: &[Vec<u8>],
) -> Option<Rc<Vec<Run>>> {
    DECODED.with(|decoded| {
        let mut decoded = decoded.borrow_mut();
        let at = decoded.iter().position(|known| {
            known.id == *id
                && match (&known.oids, oids) {
                    (Some(known), Some(oids)) => known.as_slice() == oids,
                    _ => true,
                }
                && known.baselines == baselines
                && known.pages.len() == pages.len()
                && known
                    .pages
                    .iter()
                    .zip(pages)
                    .all(|(known, page)| same_json(known, page))
        })?;
        let entry = decoded.remove(at);
        let runs = entry.runs.clone();
        decoded.push(entry);
        Some(runs)
    })
}

fn keep_decoded(entry: DecodedRuns) {
    DECODED.with(|decoded| {
        let mut decoded = decoded.borrow_mut();
        decoded.push(entry);
        if decoded.len() > DECODED_KEPT {
            decoded.remove(0);
        }
    });
}

// --- the writers --------------------------------------------------------------

/// `recordFile`'s input: `{ doc, entry, file, operation, disabled }`.
struct RecordInput {
    doc: W,
    entry: W,
    file: String,
    operation: W,
    disabled: Rc<HashSet<JsStr>>,
    /// `beforeRuns` (publication: the runs the view was materialized from).
    before_runs: Option<Rc<Vec<Run>>>,
    /// `baseEntry` and `basePath` (publication; `undefined` elsewhere).
    base_entry: W,
    base_path: W,
    /// `wholeByComplexity` (`undefined`: decided by `complexityWhole`).
    whole_by_complexity: Option<bool>,
    /// The document's runs, where the caller has read them already.
    current: Option<Rc<Vec<Run>>>,
    /// The document's next runs where a publication merged them with what
    /// others changed meanwhile (`Ledger::merge_text`; not the JavaScript's).
    merged: Option<Vec<Run>>,
}

/// `{ entries, bytes }`.
fn complexity(entries: f64, bytes: W) -> W {
    object(vec![("entries", W::Number(entries)), ("bytes", bytes)])
}

/// `doc.name = value` (a known property keeps its place).
fn assign(doc: &mut W, name: &str, value: W) {
    if let W::Object(object) = doc {
        object.set(JsStr::from(name), value);
    }
}

impl Ledger {
    /// The `for await (const { key: page } of repo.db.entries(prefix)) repo.db.remove(page)` of `saveRuns`.
    // port: inline await (the removal loop inside `saveRuns`)
    async fn remove_pages(ctx: &Ctx, db: &ChangeStore, prefix: &W) -> Result<(), W> {
        let entries = agen::for_await(db.entries(ctx, prefix));
        while let Some(entry) = entries.next().await? {
            if let Err(reason) = db.remove(&entry.get("key")) {
                return Err(entries.close_throw(reason).await);
            }
        }
        Ok(())
    }

    /// `saveRuns(repo, id, runs, 'runs', { absent })`: an async function
    /// resolving the stored complexity.
    fn save_runs(
        &self,
        ctx: &Ctx,
        repo: &Repo,
        id: &W,
        runs: Rc<Vec<Run>>,
        absent: bool,
    ) -> WPromise {
        self.save_runs_in(ctx, repo, id, runs, "runs", absent)
    }

    /// `saveRuns(repo, id, runs, prefix, { absent })`: an async function.
    fn save_runs_in(
        &self,
        ctx: &Ctx,
        repo: &Repo,
        id: &W,
        runs: Rc<Vec<Run>>,
        prefix: &str,
        absent: bool,
    ) -> WPromise {
        let (ctx, repo, id, under_prefix) =
            (ctx.clone(), repo.clone(), id.clone(), prefix.to_owned());
        async_fn(async move {
            let prefix = under(&under_prefix, &id);
            let (plan, entries) = core_text::save_plan(&runs, &to_js_string(&id), baseline_refs());
            let mut page = to_js_string(&prefix);
            page.push_str("/");
            page.push_str(BASELINE_PAGE);
            let page = W::String(page);
            match plan {
                SavePlan::Marker(baseline) => {
                    // The object is normally present already; this also marks it for sync.
                    let size = baseline.len();
                    let hash = super::maintenance::put_bytes(&repo.root, Rc::new(baseline)).await?;
                    if !absent {
                        Ledger::remove_pages(&ctx, &repo.db, &prefix).await?;
                    }
                    repo.db
                        .set(&page, &from_core(&core_text::marker_value(&hash, size)))?;
                    Ok(Resolution::Value(complexity(0.0, W::Number(0.0))))
                }
                SavePlan::FormatOne(rows) => {
                    if !absent {
                        Ledger::remove_pages(&ctx, &repo.db, &prefix).await?;
                    }
                    let rows = rows.into_iter().map(git::from_core_owned).collect();
                    let bytes = repo
                        .db
                        .set_list(&ctx, &prefix, Values::Array(rows), true, 0.0, None)
                        .await?;
                    Ok(Resolution::Value(complexity(entries as f64, bytes)))
                }
                SavePlan::Fenced(rows) => {
                    if !absent {
                        Ledger::remove_pages(&ctx, &repo.db, &prefix).await?;
                    }
                    repo.db
                        .set(&page, &from_core(&core_text::ancestry_format()))?;
                    let rows = rows.into_iter().map(git::from_core_owned).collect();
                    let bytes = repo
                        .db
                        .set_list(&ctx, &prefix, Values::Array(rows), true, 1.0, None)
                        .await?;
                    Ok(Resolution::Value(complexity(entries as f64, bytes)))
                }
            }
        })
    }

    /// `complexityWhole(repo, doc)`: an async function.
    fn complexity_whole(self: &Rc<Self>, repo: &Repo, doc: &W) -> Promise<bool, W> {
        let (ledger, root, stored) = (self.clone(), repo.root.clone(), doc.get("runsComplexity"));
        async_fn(async move {
            let core = &ledger.core;
            if !complexity_guard()
                || !(at_least(&stored.get("entries"), core.ceiling_entries)
                    || at_least(&stored.get("bytes"), core.ceiling_bytes))
            {
                return Ok(Resolution::Value(false));
            }
            if core.compacted_roots.borrow().contains(&root)
                || env_is("DEVRYAN_LEDGER_ANCESTRY_COMPACTION", "0")
                || super::maintenance::pack_off()
            {
                return Ok(Resolution::Value(true));
            }
            let stamp = odb::join(&[&root, core_text::ANCESTRY_COMPACTED]);
            let present = nfs::access(&stamp, constants::F_OK)
                .then(
                    |()| Ok(Resolution::Value(true)),
                    |_| Ok(Resolution::Value(false)),
                )
                .await?;
            if !present {
                return Ok(Resolution::Value(false));
            }
            core.compacted_roots.borrow_mut().insert(root);
            Ok(Resolution::Value(true))
        })
    }

    /// The complexity diagnostic of `recordFile`.
    fn complexity_diagnostic(&self, state: &str, stored: &W) {
        self.diagnostic(object(vec![
            ("phase", text("ledger_document_complexity")),
            ("state", text(state)),
            ("count", stored.get("entries")),
            ("bytes", stored.get("bytes")),
        ]));
    }

    /// `recordFile(repo, { doc, entry, file, operation, disabled })`: an
    /// async function resolving the document.
    fn record_file(self: &Rc<Self>, ctx: &Ctx, repo: &Repo, input: RecordInput) -> WPromise {
        let (ledger, ctx, repo) = (self.clone(), ctx.clone(), repo.clone());
        async_fn(async move {
            let RecordInput {
                doc,
                entry,
                file,
                operation,
                disabled,
                before_runs,
                base_entry,
                base_path,
                whole_by_complexity,
                current,
                merged,
            } = input;
            // A new document's id was just generated, so it has no stored
            // revisions or runs.
            let fresh = !truthy(&doc) && fast_ingest();
            let mut doc = match doc {
                W::Undefined | W::Null => object(vec![
                    ("id", text(&crate::seams::draw_uuid("document"))),
                    ("published", W::Null),
                ]),
                other => other,
            };
            let id = doc.get("id");
            let mut revisions = if fresh {
                Vec::new()
            } else {
                ledger.revisions_for(&ctx, &repo, &id).await?
            };
            if truthy(&entry) {
                // Keep whole-content ancestry once a document crosses the threshold.
                let mut binary = truthy(&entry.get("whole"))
                    || to_number(&entry.get("size")) > GRANULAR_TEXT_BYTES
                    || revisions
                        .iter()
                        .any(|revision| truthy(&revision.get("binary")));
                if !binary
                    && match whole_by_complexity {
                        Some(whole) => whole,
                        None => ledger.complexity_whole(&repo, &doc).await?,
                    }
                {
                    binary = true;
                    ledger.complexity_diagnostic("whole", &doc.get("runsComplexity"));
                }
                let bytes = if binary {
                    None
                } else {
                    Some(bytes_for(&repo.objects(), &entry.get("hash")).await?)
                };
                if let Some(bytes) = &bytes {
                    binary = seq_str(&entry.get("mode"), "120000")
                        || bytes.contains(&0)
                        || std::str::from_utf8(bytes).is_err();
                }
                if !binary && let Some(bytes) = bytes {
                    let before = match current {
                        Some(runs) => runs,
                        None => ledger.runs_for(&ctx, &repo, &id).await?,
                    };
                    let runs = if matches!(operation, W::Null) {
                        let mut baseline = to_js_string(&id);
                        baseline.push_str(":baseline");
                        core_text::initial_mutation_runs(&bytes, &baseline)
                    } else if let Some(merged) = merged {
                        merged
                    } else {
                        let base = match &before_runs {
                            Some(runs) => runs.iter().collect(),
                            None => core_text::visible_mutation_runs(&before, &disabled),
                        };
                        core_text::apply_mutation_text(
                            &before,
                            &base,
                            &bytes,
                            &to_js_string(&operation.get("id")),
                            MUTATION_HUNK_WORK_BUDGET,
                        )
                    };
                    assign(
                        &mut doc,
                        "runsUnfiltered",
                        W::Bool(runs.iter().all(|run| run.deleted_by.is_empty())),
                    );
                    let previous = doc.get("runsComplexity");
                    let stored = ledger
                        .save_runs(&ctx, &repo, &id, Rc::new(runs), fresh)
                        .await?;
                    assign(&mut doc, "runsComplexity", stored.clone());
                    if ledger.core.over_warning(&stored) && !ledger.core.over_warning(&previous) {
                        ledger.complexity_diagnostic("warning", &stored);
                    }
                }
                // `baseEntry ?? doc.published`, `basePath ?? doc.published?.path`.
                let base = nullish_or(base_entry, doc.get("published"));
                let base_path = nullish_or(base_path, doc.get("published").get("path"));
                let mut revision = Obj::new();
                revision.put("owner", nullish_or(operation.get("id"), W::Null));
                revision.put(
                    "sequence",
                    nullish_or(operation.get("sequence"), W::Number(0.0)),
                );
                let file_value = text(&file);
                if !seq(&file_value, &base_path) {
                    revision.put("path", file_value);
                }
                if !seq(&entry.get("mode"), &base.get("mode")) {
                    revision.put("mode", entry.get("mode"));
                }
                let (mine, theirs) = (permissions(&entry), permissions(&base));
                let same_permissions = match (&mine, &theirs) {
                    (None, None) => true,
                    (Some(a), Some(b)) => seq(a, b),
                    _ => false,
                };
                if !same_permissions {
                    revision.put("permissions", mine.unwrap_or(W::Null));
                }
                if !seq(&entry.get("hash"), &base.get("hash")) {
                    revision.put("hash", entry.get("hash"));
                    revision.put("binary", W::Bool(binary));
                }
                revision.put("deleted", W::Bool(false));
                revisions.push(W::Object(revision));
            } else {
                revisions.push(object(vec![
                    ("owner", super::prop(&operation, "id")?),
                    ("sequence", operation.get("sequence")),
                    ("deleted", W::Bool(true)),
                ]));
            }
            repo.db
                .set_list(
                    &ctx,
                    &under("revisions", &id),
                    Values::Array(revisions),
                    fresh,
                    0.0,
                    None,
                )
                .await?;
            repo.db.set(&key("files", &id)?, &doc)?;
            Ok(Resolution::Value(doc))
        })
    }
}

// --- observe ------------------------------------------------------------------

/// The lease `observe` is given: `{ directory, projectDirectory, vcs, reservedAt }`.
#[derive(Clone)]
pub(super) struct Lease {
    pub(super) directory: W,
    pub(super) project_directory: String,
    pub(super) vcs: bool,
    pub(super) reserved_at: f64,
}

/// `observe`'s options: `{ warm, refresh, maxFiles, maxBytes }`.
#[derive(Clone, Copy)]
pub(super) struct ObserveOptions {
    pub(super) warm: bool,
    pub(super) refresh: bool,
    pub(super) max_files: f64,
    pub(super) max_bytes: f64,
}

/// One observed row: `{ file, published, entry }`.
#[derive(Clone, Default)]
struct Row {
    file: String,
    published: W,
    entry: W,
}

/// What a batch carries to the next while no other writer committed:
/// `{ tree, latest, disabled }`.
#[derive(Clone)]
struct Carried {
    tree: Option<JsStr>,
    latest: Paths,
    disabled: Rc<HashSet<JsStr>>,
}

/// The pass's batch state (the closure variables `install` shares).
struct Batch {
    rows: Vec<Row>,
    row_bytes: f64,
    changed_rows: f64,
    carried: Option<Carried>,
    installed: f64,
}

/// What one attempt shares with its `install` calls.
struct Attempt {
    ledger: Rc<Ledger>,
    ctx: Ctx,
    label: Label,
    lease: Lease,
    warm: bool,
    fast: bool,
    restamp: bool,
    dirty: Rc<Cell<bool>>,
    recorded: Rc<Cell<f64>>,
    restamped: Rc<Cell<f64>>,
    assert_current: Rc<dyn Fn() -> Result<(), W>>,
    batch: RefCell<Batch>,
}

/// What the locked batch leaves: `{ db, latest, disabled, done }`.
struct Written {
    db: ChangeStore,
    latest: Paths,
    disabled: Rc<HashSet<JsStr>>,
    done: usize,
}

/// `row.entry && !row.entry.whole ? row.entry.size : 0`.
fn staged_bytes(row: &Row) -> f64 {
    if truthy(&row.entry) && !truthy(&row.entry.get("whole")) {
        to_number(&row.entry.get("size"))
    } else {
        0.0
    }
}

/// A stamp (`null` for `None`) `===` a stored observation.
fn same_stamp(stamp: &Option<String>, observation: &W) -> bool {
    match (stamp, observation) {
        (None, W::Null) => true,
        (Some(stamp), W::String(observation)) => *observation == stamp.as_str(),
        _ => false,
    }
}

/// `{ ...a, ...b }`.
fn merged(a: &W, b: &W) -> W {
    let mut out = Obj::new();
    spread_into(&mut out, a);
    spread_into(&mut out, b);
    W::Object(out)
}

impl Attempt {
    /// `install()`: an async function.
    fn install(self: &Rc<Self>) -> Promise<(), W> {
        let attempt = self.clone();
        async_fn(async move {
            if attempt.batch.borrow().rows.is_empty() {
                return Ok(Resolution::Value(()));
            }
            (attempt.assert_current)()?;
            let written: Rc<RefCell<Option<Written>>> = Rc::new(RefCell::new(None));
            let work = {
                let (attempt, written) = (attempt.clone(), written.clone());
                body(move |ctx, repo| {
                    let (attempt, written, ctx) = (attempt.clone(), written.clone(), ctx.clone());
                    let repo = repo.expect("a ledger");
                    Ok(Resolution::Promise(
                        attempt.install_locked(ctx, repo, written),
                    ))
                })
            };
            let guard: Option<crate::store::Guard> = attempt.warm.then(|| {
                let check = attempt.assert_current.clone();
                Rc::new(move || check().map(|()| Resolution::Value(W::Undefined)))
                    as crate::store::Guard
            });
            let operation = if attempt.warm {
                "ledger_warm_install"
            } else {
                "observation_install"
            };
            attempt
                .ledger
                .locked(
                    &attempt.ctx,
                    &attempt.label,
                    &attempt.lease.directory,
                    work,
                    LockedOptions {
                        operation: Some(js(operation)),
                        assert_current: guard,
                        ..LockedOptions::default()
                    },
                )
                .await?;
            let written = written.borrow_mut().take();
            {
                let mut batch = attempt.batch.borrow_mut();
                // The store's tree is the one this batch committed (or read);
                // the next batch reuses state only from that tree.
                batch.carried = match (&written, attempt.fast) {
                    (Some(written), true) => Some(Carried {
                        tree: written.db.tree(),
                        latest: written.latest.clone(),
                        disabled: written.disabled.clone(),
                    }),
                    _ => None,
                };
            }
            execution_progress(&attempt.ctx);
            {
                let mut batch = attempt.batch.borrow_mut();
                // A yielded warm batch keeps its uninstalled rows for the next one.
                let done = written
                    .as_ref()
                    .map_or(batch.rows.len(), |written| written.done);
                batch.installed += done as f64;
                batch.rows.drain(..done);
                batch.row_bytes = 0.0;
                batch.changed_rows = 0.0;
                let (mut bytes, mut changed) = (0.0, 0.0);
                for row in &batch.rows {
                    bytes += staged_bytes(row);
                    if !equal(&row.published, &row.entry) {
                        changed += 1.0;
                    }
                }
                batch.row_bytes = bytes;
                batch.changed_rows = changed;
            }
            if attempt.warm {
                host::sleep::<W>(WARM_BATCH_GAP_MS).await?;
            }
            Ok(Resolution::Value(()))
        })
    }

    /// The transaction of one install batch: an async arrow.
    fn install_locked(
        self: &Rc<Self>,
        ctx: Ctx,
        repo: Repo,
        written: Rc<RefCell<Option<Written>>>,
    ) -> WPromise {
        let attempt = self.clone();
        async_fn(async move {
            let ledger = attempt.ledger.clone();
            let carried = attempt.batch.borrow().carried.clone();
            // While no other writer has committed since this pass's previous
            // batch, its parsed state is still exact.
            let reuse = carried
                .as_ref()
                .filter(|carried| repo.db.tree() == carried.tree);
            let mut latest = match reuse {
                Some(carried) => carried.latest.clone(),
                None => (*ledger.active_paths(&ctx, &repo).await?).clone(),
            };
            let disabled = match reuse {
                Some(carried) => carried.disabled.clone(),
                None => ledger.inactive(&ctx, &repo).await?,
            };
            let rows = attempt.batch.borrow().rows.clone();
            // Same checks, same lock; only the independent lstat work overlaps.
            let stamps = if attempt.restamp {
                let (stamp_ctx, directory) = (ctx.clone(), repo.directory.clone());
                let mapper: Mapper<Row, Option<String>> = Rc::new(move |row: Row, _| {
                    check_execution_admission(&stamp_ctx)?;
                    Ok(mutation_file_stamp(&directory, &row.file, None))
                });
                Some(map_bounded(rows.clone(), mapper).await?)
            } else {
                None
            };
            let mut done = rows.len();
            for (index, row) in rows.iter().enumerate() {
                if attempt.warm
                    && index > 0
                    && index % WARM_YIELD_ROWS == 0
                    && ledger.queued_calls.borrow().get(&repo.directory).is_some()
                {
                    done = index;
                    break;
                }
                let doc = latest.get(&row.file).cloned();
                let published = doc
                    .as_ref()
                    .map_or(W::Undefined, |doc| doc.get("published"));
                let mut changed = stringify(&nullish_or(published.clone(), W::Null))?
                    != stringify(&row.published)?;
                if !changed {
                    let stamp = match &stamps {
                        Some(stamps) => stamps[index].clone(),
                        None => mutation_file_stamp(&repo.directory, &row.file, None).await?,
                    };
                    changed =
                        !same_stamp(&stamp, &nullish_or(row.entry.get("observation"), W::Null));
                }
                if changed {
                    attempt.dirty.set(true);
                    continue;
                }
                if equal(&published, &row.entry) {
                    if let Some(mut doc) = doc
                        && truthy(&published)
                        && truthy(&row.entry)
                    {
                        assign(&mut doc, "published", merged(&published, &row.entry));
                        repo.db.set(&key("files", &doc.get("id"))?, &doc)?;
                        latest.set(&row.file, doc);
                        attempt.restamped.set(attempt.restamped.get() + 1.0);
                    }
                    continue;
                }
                attempt.recorded.set(attempt.recorded.get() + 1.0);
                advance_file_epoch(&repo);
                let mut operation = match &doc {
                    Some(_) => object(vec![
                        ("id", text(&crate::seams::draw_uuid("operation"))),
                        ("sequence", W::Number(next(&repo))),
                        ("active", W::Bool(true)),
                        ("origin", text("external")),
                        ("scope", W::Null),
                    ]),
                    None => W::Null,
                };
                let mut changed_doc = ledger
                    .record_file(
                        &ctx,
                        &repo,
                        RecordInput {
                            doc: doc.unwrap_or(W::Undefined),
                            entry: row.entry.clone(),
                            file: row.file.clone(),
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
                let published = if truthy(&row.entry) {
                    let mut out = Obj::new();
                    spread_into(&mut out, &row.entry);
                    out.set(JsStr::from("path"), text(&row.file));
                    out.set(
                        JsStr::from("sequence"),
                        nullish_or(operation.get("sequence"), W::Number(0.0)),
                    );
                    W::Object(out)
                } else {
                    W::Null
                };
                assign(&mut changed_doc, "published", published.clone());
                let id = changed_doc.get("id");
                repo.db.set(&key("files", &id)?, &changed_doc)?;
                if truthy(&published) {
                    latest.set(&row.file, changed_doc);
                } else {
                    latest.delete(&row.file);
                }
                if truthy(&operation) {
                    assign(&mut operation, "files", W::Array(vec![id]));
                    repo.db
                        .set(&key("operations", &operation.get("id"))?, &operation)?;
                }
                execution_progress(&ctx);
            }
            *written.borrow_mut() = Some(Written {
                db: repo.db.clone(),
                latest,
                disabled,
                done,
            });
            Ok(Resolution::Value(W::Undefined))
        })
    }
}

/// `next(repo)`: `++repo.meta.sequence`.
fn next(repo: &Repo) -> f64 {
    let mut meta = repo.meta.borrow_mut();
    let sequence = to_number(&meta.get("sequence")) + 1.0;
    assign(&mut meta, "sequence", W::Number(sequence));
    sequence
}

/// `advanceFileEpoch(repo)`: `repo.meta.fileEpoch = (repo.meta.fileEpoch ?? 0) + 1`.
fn advance_file_epoch(repo: &Repo) {
    let mut meta = repo.meta.borrow_mut();
    let epoch = number_or_zero(meta.get("fileEpoch")) + 1.0;
    assign(&mut meta, "fileEpoch", W::Number(epoch));
}

impl Ledger {
    /// `observe(lease, { warm, refresh, maxFiles, maxBytes })`: an async function.
    pub(super) fn observe(
        self: &Rc<Self>,
        ctx: &Ctx,
        label: &Label,
        lease: Lease,
        options: ObserveOptions,
    ) -> WPromise {
        let (ledger, ctx, label) = (self.clone(), ctx.clone(), label.clone());
        async_fn(async move {
            let warm = options.warm;
            let project = lease.project_directory.clone();
            let joinable =
                |pass: &Rc<Pass>| warm || (pass.authoritative && pass.started >= lease.reserved_at);
            let previous = ledger.core.observations.borrow().get(&project);
            if let Some(previous) = &previous
                && !warm
                && !previous.authoritative
            {
                previous.superseded.set(true);
            }
            if let Some(previous) = previous.as_ref().filter(|pass| joinable(pass)) {
                match wait_for_execution_queue(&ctx, previous.work(), previous.progress.clone())
                    .await
                {
                    Ok(value) => return Ok(Resolution::Value(value)),
                    // The observing caller may have been cancelled independently.
                    Err(_) => check_execution_admission(&ctx)?,
                }
            }
            if let Some(previous) = &previous {
                let settled = previous
                    .work()
                    .catch(|_| Ok(Resolution::Value(W::Undefined)));
                wait_for_execution_queue(&ctx, settled, previous.progress.clone()).await?;
            }
            // Recheck after waiting: another reservation may have installed the
            // next sufficiently fresh pass while this caller was queued.
            let current = ledger.core.observations.borrow().get(&project);
            let other = current.filter(|current| {
                previous
                    .as_ref()
                    .is_none_or(|previous| !Rc::ptr_eq(current, previous))
            });
            if let Some(current) = &other
                && !warm
                && !current.authoritative
            {
                current.superseded.set(true);
                let settled = current
                    .work()
                    .catch(|_| Ok(Resolution::Value(W::Undefined)));
                wait_for_execution_queue(&ctx, settled, current.progress.clone()).await?;
            }
            if let Some(current) = other.as_ref().filter(|pass| joinable(pass)) {
                match wait_for_execution_queue(&ctx, current.work(), current.progress.clone()).await
                {
                    Ok(value) => return Ok(Resolution::Value(value)),
                    Err(_) => check_execution_admission(&ctx)?,
                }
            }
            let pass = Rc::new(Pass {
                started: date_now(),
                work: RefCell::new(None),
                progress: execution_progress_meter(&ctx),
                authoritative: !warm,
                superseded: Cell::new(false),
            });
            let assert_current: Rc<dyn Fn() -> Result<(), W>> = {
                let pass = Rc::downgrade(&pass);
                Rc::new(move || {
                    if warm && pass.upgrade().is_some_and(|pass| pass.superseded.get()) {
                        return Err(change_error("ledger_warm_superseded", 409.0));
                    }
                    Ok(())
                })
            };
            let work = ledger
                .observe_pass(&ctx, &label, lease, options, assert_current)
                .catch(move |cause| {
                    let code = cause.get("code");
                    if warm
                        && (seq_str(&code, "ledger_warm_budget")
                            || seq_str(&code, "ledger_warm_superseded"))
                    {
                        let skipped = if seq_str(&code, "ledger_warm_budget") {
                            "too-large"
                        } else {
                            "foreground"
                        };
                        return Ok(Resolution::Value(object(vec![("skipped", text(skipped))])));
                    }
                    Err(cause)
                });
            *pass.work.borrow_mut() = Some(work.clone());
            ledger
                .core
                .observations
                .borrow_mut()
                .set(&project, pass.clone());
            let result = work.await;
            // finally
            let current = ledger.core.observations.borrow().get(&project);
            if current.is_some_and(|current| Rc::ptr_eq(&current, &pass)) {
                ledger.core.observations.borrow_mut().delete(&project);
            }
            result.map(Resolution::Value)
        })
    }

    /// The async arrow of one observation pass.
    fn observe_pass(
        self: &Rc<Self>,
        ctx: &Ctx,
        label: &Label,
        lease: Lease,
        options: ObserveOptions,
        assert_current: Rc<dyn Fn() -> Result<(), W>>,
    ) -> WPromise {
        let (ledger, ctx, label) = (self.clone(), ctx.clone(), label.clone());
        async_fn(async move {
            let warm = options.warm;
            let project = lease.project_directory.clone();
            let root = ledger.root_for(&project);
            let git_dir = odb::join(&[&root, "git"]);
            let dirty = Rc::new(Cell::new(false));
            let (recorded, restamped) = (Rc::new(Cell::new(0.0)), Rc::new(Cell::new(0.0)));
            let (mut attempts, mut installed, mut ingested_bytes) = (0u32, 0.0f64, 0.0f64);
            let mut skipped: Option<&'static str> = None;
            let mut inputs: HashSet<String> = HashSet::new();
            loop {
                attempts += 1;
                if attempts > 4 {
                    return Err(change_error("workspace_changing", 503.0));
                }
                dirty.set(false);
                let db = open_change_store(&ctx, &root, &git_dir, StoreOptions::default()).await?;
                let snapshot = Repo {
                    directory: project.clone(),
                    logical_directory: project.clone(),
                    root: root.clone(),
                    db,
                    meta: Rc::new(RefCell::new(W::Undefined)),
                    snapshot: true,
                    vcs: false,
                };
                // Read-only here: reuse the listing cached by immutable `files` tree identity.
                let paths = ledger.snapshot_paths(&ctx, &snapshot).await?;
                let classifier = ledger
                    .classifier_for(&ctx, &project, lease.vcs, warm)
                    .await?;
                let walk = Rc::new(Walk {
                    excluded: None,
                    classifier: RefCell::new(classifier),
                    strict: warm,
                    inputs: RefCell::new(HashSet::new()),
                    max_files: if warm {
                        options.max_files
                    } else {
                        f64::INFINITY
                    },
                    max_entries: if warm {
                        options.max_files * 4.0
                    } else {
                        f64::INFINITY
                    },
                    assert_current: warm.then(|| assert_current.clone()),
                });
                let names = ledger
                    .observed_names(&ctx, &project, paths.clone(), walk.clone())
                    .await?;
                inputs.clone_from(&walk.inputs.borrow());
                if names.len() as f64 > options.max_files {
                    skipped = Some("too-large");
                    break;
                }
                let fast = fast_ingest();
                let restamp = fast && (!warm || options.refresh) && restamp_batching();
                let batch_rows = if fast && (paths.len() == 0 || restamp) {
                    ledger.core.initial_install_batch
                } else {
                    ledger.core.install_batch
                };
                let changed_batch_rows = if fast && paths.len() == 0 {
                    ledger.core.initial_install_batch
                } else {
                    ledger.core.install_batch
                };
                // Each directory is checked for symlinks once per pass.
                let ancestors: Option<Verified> = if env_is("DEVRYAN_LEDGER_ANCESTOR_MEMO", "0") {
                    None
                } else {
                    Some(Rc::new(RefCell::new(HashSet::new())))
                };
                let attempt = Rc::new(Attempt {
                    ledger: ledger.clone(),
                    ctx: ctx.clone(),
                    label: label.clone(),
                    lease: lease.clone(),
                    warm,
                    fast,
                    restamp,
                    dirty: dirty.clone(),
                    recorded: recorded.clone(),
                    restamped: restamped.clone(),
                    assert_current: assert_current.clone(),
                    batch: RefCell::new(Batch {
                        rows: Vec::new(),
                        row_bytes: 0.0,
                        changed_rows: 0.0,
                        carried: None,
                        installed,
                    }),
                });
                let mut start = 0;
                while start < names.len() && skipped.is_none() {
                    assert_current()?;
                    host::immediate::<W>().await?;
                    let chunk: Vec<String> = names[start..(start + 64).min(names.len())].to_vec();
                    let mapper: Mapper<String, Option<Row>> = {
                        let (ctx, paths, snapshot, dirty, ancestors) = (
                            ctx.clone(),
                            paths.clone(),
                            snapshot.clone(),
                            dirty.clone(),
                            ancestors.clone(),
                        );
                        Rc::new(move |file: String, _| {
                            let (ctx, paths, snapshot, dirty, ancestors) = (
                                ctx.clone(),
                                paths.clone(),
                                snapshot.clone(),
                                dirty.clone(),
                                ancestors.clone(),
                            );
                            Ok(async_fn(async move {
                                check_execution_admission(&ctx)?;
                                let published = nullish_or(
                                    paths
                                        .get(&file)
                                        .map_or(W::Undefined, |doc| doc.get("published")),
                                    W::Null,
                                );
                                // Advisory only: publication and projection inspect again.
                                let observation = published.get("observation");
                                if truthy(&observation) {
                                    let stamp = if sync_walks() {
                                        mutation_file_stamp_sync(
                                            &snapshot.directory,
                                            &file,
                                            ancestors.as_ref(),
                                        )?
                                    } else {
                                        mutation_file_stamp(
                                            &snapshot.directory,
                                            &file,
                                            ancestors.clone(),
                                        )
                                        .await?
                                    };
                                    if same_stamp(&stamp, &observation) {
                                        execution_progress(&ctx);
                                        return Ok(Resolution::Value(None));
                                    }
                                }
                                match Ledger::inspect(&ctx, &snapshot, &file).await {
                                    Ok(entry) => Ok(Resolution::Value(Some(Row {
                                        file,
                                        published,
                                        entry,
                                    }))),
                                    Err(cause) => {
                                        if code_of(&cause) != "observation_changed" {
                                            return Err(cause);
                                        }
                                        dirty.set(true);
                                        Ok(Resolution::Value(None))
                                    }
                                }
                            }))
                        })
                    };
                    let observed = map_bounded(chunk, mapper).await?;
                    // port: for-of over an awaited value
                    for row in observed {
                        let Some(row) = row else { continue };
                        if !truthy(&row.published) && !truthy(&row.entry) {
                            continue;
                        }
                        let full = {
                            let mut batch = attempt.batch.borrow_mut();
                            if !equal(&row.published, &row.entry) {
                                batch.changed_rows += 1.0;
                            }
                            // Only granular text is staged in memory.
                            batch.row_bytes += staged_bytes(&row);
                            ingested_bytes +=
                                to_number(&nullish_or(row.entry.get("size"), W::Number(0.0)));
                            batch.rows.push(row);
                            batch.rows.len() as f64 >= batch_rows
                                || batch.changed_rows >= changed_batch_rows
                                || batch.row_bytes >= INSTALL_BATCH_BYTES
                        };
                        if full {
                            attempt.install().await?;
                        }
                        if ingested_bytes > options.max_bytes {
                            skipped = Some("too-large");
                            break;
                        }
                    }
                    start += 64;
                }
                while !attempt.batch.borrow().rows.is_empty() {
                    attempt.install().await?;
                }
                installed = attempt.batch.borrow().installed;
                if !(dirty.get() && !warm && skipped.is_none()) {
                    break;
                }
            }
            // Counts only (no paths).
            if recorded.get() >= INSTALL_BATCH {
                execution_diagnostic(
                    &ctx,
                    object(vec![
                        ("phase", text("reconciliation_install")),
                        ("state", text("completed")),
                        ("count", W::Number(recorded.get())),
                    ]),
                );
            }
            if restamped.get() >= INSTALL_BATCH {
                execution_diagnostic(
                    &ctx,
                    object(vec![
                        ("phase", text("reconciliation_restamp")),
                        ("state", text("completed")),
                        ("count", W::Number(restamped.get())),
                    ]),
                );
            }
            // Marks that a background build is not to be repeated.
            nfs::write_file(
                &odb::join(&[&root, "observed"]),
                &Data::Text(JsStr::new()),
                WriteOptions::WRITE,
            )
            .await?;
            // A large first build leaves one loose object per record: pack now.
            if installed >= to_number(&ledger.loose_objects) {
                let _ = ledger.maintain_ledger(&ctx, &label, &root);
            }
            let mut sorted: Vec<JsStr> = inputs
                .iter()
                .map(|name| JsStr::from(name.as_str()))
                .collect();
            sorted.sort();
            let mut out = Obj::new();
            out.put(
                "inputs",
                W::Array(sorted.into_iter().map(W::String).collect()),
            );
            if let Some(skipped) = skipped {
                out.put("skipped", text(skipped));
            }
            Ok(Resolution::Value(W::Object(out)))
        })
    }

    /// The seam method `warm({ directory, refresh, maxFiles, maxBytes })`: an async function.
    pub(super) fn warm(self: &Rc<Self>, input: &W, ctx: Ctx, label: Label) -> WPromise {
        let (ledger, input) = (self.clone(), input.clone());
        async_fn(async move {
            let field = |name: &str, default: W| match input.get(name) {
                W::Undefined => default,
                other => other,
            };
            match &input {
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
                _ => {}
            }
            let directory = input.get("directory");
            let refresh = field("refresh", W::Bool(false));
            let max_files = field("maxFiles", W::Number(WARM_MAX_FILES));
            let max_bytes = field("maxBytes", W::Number(WARM_MAX_BYTES));
            let within = |value: &W, ceiling: f64| {
                is_safe_integer(value) && to_number(value) >= 1.0 && to_number(value) <= ceiling
            };
            if !matches!(refresh, W::Bool(_))
                || !within(&max_files, WARM_MAX_FILES)
                || !within(&max_bytes, WARM_MAX_BYTES)
            {
                return Err(change_error("invalid_warm_request", 400.0));
            }
            let (refresh, max_files, max_bytes) = (
                truthy(&refresh),
                to_number(&max_files),
                to_number(&max_bytes),
            );
            check_execution_admission(&ctx)?;
            let resolved = ledger.resolve_repository(&ctx, &directory).await?;
            if !resolved.vcs {
                return Ok(Resolution::Value(object(vec![(
                    "skipped",
                    text("not-git"),
                )])));
            }
            let home = host::env("HOME").unwrap_or_default();
            let fallback = home.clone();
            let home = nfs::realpath(&home)
                .catch(move |_| Ok(Resolution::Value(fallback)))
                .await?;
            if resolved.directory == home {
                return Ok(Resolution::Value(object(vec![(
                    "skipped",
                    text("home-directory"),
                )])));
            }
            let observed = odb::join(&[&ledger.root_for(&resolved.directory), "observed"]);
            match nfs::access(&observed, constants::F_OK).await {
                Ok(()) => {
                    if !refresh {
                        return Ok(Resolution::Value(object(vec![(
                            "skipped",
                            text("already-built"),
                        )])));
                    }
                }
                Err(cause) => {
                    if code_of(&cause) != "ENOENT" {
                        return Err(cause);
                    }
                }
            }
            // A cheap lower bound before walking; the pass enforces the exact count.
            let args = [
                String::from("ls-files"),
                String::from("-z"),
                String::from("--cached"),
                String::from("--others"),
                String::from("--exclude-standard"),
            ];
            let options = GitOptions {
                limit: Some(LISTING_LIMIT),
                ..GitOptions::default()
            };
            let listing = git::git(&ctx, &resolved.directory, &args, &options)
                .catch(|_| Ok(Resolution::Value(W::Null)))
                .await?;
            let W::Bytes(listing) = listing else {
                return Ok(Resolution::Value(object(vec![(
                    "skipped",
                    text("listing-unavailable"),
                )])));
            };
            let mut files = 0f64;
            // port: for-of over an awaited value
            for byte in listing.iter() {
                if *byte == 0 {
                    files += 1.0;
                    if files > max_files {
                        return Ok(Resolution::Value(object(vec![(
                            "skipped",
                            text("too-large"),
                        )])));
                    }
                }
            }
            // Creates the ledger root and store exactly as a reservation would.
            let logical = text(&resolved.logical_directory);
            ledger
                .locked(
                    &ctx,
                    &label,
                    &logical,
                    body(|_, _| Ok(Resolution::Promise(crate::js::value(W::Undefined)))),
                    LockedOptions::default(),
                )
                .await?;
            let started = date_now();
            let lease = Lease {
                directory: logical,
                project_directory: resolved.directory.clone(),
                vcs: resolved.vcs,
                reserved_at: date_now(),
            };
            let result = ledger
                .observe(
                    &ctx,
                    &label,
                    lease,
                    ObserveOptions {
                        warm: true,
                        refresh,
                        max_files,
                        max_bytes,
                    },
                )
                .await?;
            let skipped = result.get("skipped");
            if truthy(&skipped) {
                return Ok(Resolution::Value(object(vec![("skipped", skipped)])));
            }
            Ok(Resolution::Value(object(vec![
                ("built", W::Bool(true)),
                ("files", W::Number(files)),
                ("elapsedMs", W::Number(date_now() - started)),
            ])))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Paths` is a `Map`: insertion order, a known key in its place, a
    /// deleted key gone and set again last; checked against a list.
    #[test]
    fn paths_keep_a_map_s_order() {
        let mut paths = Paths::default();
        let mut model: Vec<(String, f64)> = Vec::new();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for step in 0..2_000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let file = format!("f{}", seed % 12);
            if seed.is_multiple_of(5) {
                paths.delete(&file);
                model.retain(|(known, _)| *known != file);
            } else {
                paths.set(&file, W::Number(f64::from(step)));
                match model.iter_mut().find(|(known, _)| *known == file) {
                    Some(entry) => entry.1 = f64::from(step),
                    None => model.push((file.clone(), f64::from(step))),
                }
            }
            let listed: Vec<(String, f64)> = paths
                .iter()
                .map(|(file, value)| (file.clone(), to_number(value)))
                .collect();
            assert_eq!(listed, model, "step {step}");
            assert_eq!(paths.len(), model.len());
            assert!(paths.keys().eq(model.iter().map(|(file, _)| file)));
            for (file, value) in &model {
                assert_eq!(paths.get(file).map(to_number), Some(*value));
            }
            assert!(paths.get("absent").is_none());
        }
    }

    /// A page's readings are its tests' answers, read again or not; the
    /// conversion is kept only when it was made.
    #[test]
    fn a_page_reads_as_its_tests_answer() {
        let format = from_core(&core_text::ancestry_format());
        let marker = from_core(&core_text::marker_value(
            &JsStr::from("ab".repeat(32).as_str()),
            3,
        ));
        let rows = W::Array(vec![W::object(vec![("bytes", W::string("YQ=="))])]);
        for _ in 0..2 {
            for page in [&format, &marker, &rows] {
                let core = to_core(page);
                let mut cores = Vec::new();
                let reading = read_page(page, Some(&JsStr::from("oid")), &mut cores);
                assert_eq!(reading.format, core_text::ancestry_format_page(&core));
                assert_eq!(
                    reading.marker,
                    core_text::baseline_marker(&core).map_err(|_| ())
                );
                assert!(cores[0].as_ref().is_none_or(|kept| *kept == core));
            }
        }
        let oid = JsStr::from("oid");
        assert!(read_page(&format, Some(&oid), &mut Vec::new()).format);
        assert_eq!(
            read_page(&marker, Some(&oid), &mut Vec::new()).marker,
            Ok(true)
        );
        assert_eq!(read_page(&rows, None, &mut Vec::new()).marker, Ok(false));
        // A page read under another id, or none, is tested again.
        let mut cores = Vec::new();
        read_page(&rows, Some(&JsStr::from("other")), &mut cores);
        read_page(&rows, None, &mut cores);
        assert!(cores.iter().all(Option::is_some));
    }

    /// Decoded runs are given back only for the same id, the same pages
    /// and the same baselines.
    #[test]
    fn decoded_runs_need_the_same_inputs() {
        let id = JsStr::from("d1");
        let oids = vec![JsStr::from("o1")];
        let page = |text: &str| vec![W::Array(vec![W::object(vec![("bytes", W::string(text))])])];
        let pages = page("YQ==");
        let runs = Rc::new(Vec::new());
        keep_decoded(DecodedRuns {
            id: id.clone(),
            oids: Some(oids.clone()),
            pages: pages.clone(),
            baselines: vec![b"x".to_vec()],
            runs: runs.clone(),
        });
        let x = [b"x".to_vec()];
        let some = Some(oids.as_slice());
        let hit = decoded_runs(&id, some, &page("YQ=="), &x);
        assert!(hit.is_some_and(|found| Rc::ptr_eq(&found, &runs)));
        // Without object ids the pages alone decide.
        let hit = decoded_runs(&id, None, &page("YQ=="), &x);
        assert!(hit.is_some_and(|found| Rc::ptr_eq(&found, &runs)));
        assert!(decoded_runs(&id, None, &page("Yg=="), &x).is_none());
        assert!(decoded_runs(&JsStr::from("d2"), some, &pages, &x).is_none());
        assert!(decoded_runs(&id, some, &pages, &[b"y".to_vec()]).is_none());
        assert!(decoded_runs(&id, some, &pages, &[]).is_none());
        // The same object id with other pages: the pages decide.
        assert!(decoded_runs(&id, some, &page("Yg=="), &x).is_none());
        assert!(decoded_runs(&id, some, &[], &x).is_none());
        // The same pages under another object id: not searched.
        let other = [JsStr::from("o2")];
        assert!(decoded_runs(&id, Some(&other), &pages, &x).is_none());
    }
}
