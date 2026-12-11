//! The session change runtime of `lib/session-changes.js`
//! (`createSessionChangeRuntime`) as far as plan package X2d-3a goes: its
//! read path, served by the change service of the ledger's process
//! (`changes.rs`, design file 36).
//!
//! - `serialize`: the per-project in-process queue (`tails`) in front of the
//!   cross-process lock `locks/<sha256(directory)>.lock` (60 s, `lock.rs`),
//!   the `changes_queue_wait` step and the `changes_transaction` timed step;
//! - `resolveDirectory` (the project's top level by `git rev-parse
//!   --show-toplevel`, then `realpath`), `load` (the store's bare repository
//!   made when `HEAD` is absent, the store opened, `migrate` when it has no
//!   state yet, pending captures whose owner process is gone marked
//!   `capture_interrupted`, the commit);
//! - `migrate`: a V1 record (`records/<key>.json`, refused past 16 MiB)
//!   moved into the store once, then verified from a store reopened on the
//!   committed tree; `makeChangeTree` (`withChangeIndex`, `read-tree
//!   --empty`, `update-index -z --index-info`, `write-tree`, `retainTree`);
//! - the methods `registerSession`, `findCall`, `historyState`,
//!   `unresolvedHistory`, `summaryPage` (with `observeCurrent` and
//!   `observeChangeEntry`) and `diff` (64 KiB pages, cursors, the diff cache
//!   file written by `gitToFile` through a temporary and a rename).
//!
//! Every other method of the runtime is not ported: `changes.rs` refuses it
//! (`session_changes_unavailable`, caused by `change_method_unimplemented`
//! naming the method). The defects of design file 36 section 7 on this path
//! are kept as the JavaScript has them: the empty tree pinned without its
//! object (D13), and D1 (a store with a repository and no state has no
//! `meta.json`).
//!
//! One JavaScript async function is one `async_fn`, one `await` one
//! `.await`, as in `ledger.rs`. The execution context is passed as `ctx`.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use ledger_core::js::{JsStr, number_to_string};

use crate::agen::{self, Abrupt, Co, IntoAsyncIterator};
use crate::change_receipts;
use crate::change_snapshot::{self, capture_snapshot, changed_entries, make_change_tree};
use crate::change_tools::classify_tool;
use crate::ctx::{Ctx, execution_step, timed_execution_step, type_error};
use crate::git::{self, GitOptions, change_error};
use crate::host;
use crate::js::{Promise, Resolution, async_fn};
use crate::lock::{LockOptions, with_cross_process_file_lock};
use crate::node::fs::{self as nfs, Flags, MkdirOptions, RmOptions, constants};
use crate::node::{code_of, odb};
use crate::runtime::{Observers, Scope};
use crate::store::{ChangeStore, StoreOptions, Values, change_key, open_change_store};
use crate::value::{Obj, W, is_safe_integer, own_entries, to_js_string, to_number, truthy};
use crate::{Ret, WPromise};

/// `DIFF_BYTES`.
const DIFF_BYTES: usize = 64 * 1024;
/// The change lock's `timeoutMs`.
const LOCK_TIMEOUT_MS: f64 = 60_000.0;
/// V1's record guard.
const LEGACY_LIMIT: f64 = 16.0 * 1024.0 * 1024.0;

/// The methods this package ports.
pub const PORTED: [&str; 15] = [
    "registerSession",
    "findCall",
    "historyState",
    "unresolvedHistory",
    "summaryPage",
    "diff",
    "begin",
    "finish",
    "observe",
    "settleHistoricalCall",
    "drain",
    "recordReceipt",
    "recordReceipts",
    "importHistorical",
    "recordExecution",
];

// --- helpers ------------------------------------------------------------------

fn js(text: &str) -> JsStr {
    crate::value::js_str(text)
}

fn text(value: &str) -> W {
    W::string(value)
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

/// `failure(code, status)` (`changeError`; 409 when omitted).
fn failure(code: &str, status: f64) -> W {
    change_error(code, status)
}

/// `value.key` where `value` may be `null` or `undefined`.
pub(crate) fn prop(value: &W, key: &str) -> Result<W, W> {
    match value {
        W::Undefined => Err(type_error(&format!(
            "Cannot read properties of undefined (reading '{key}')"
        ))),
        W::Null => Err(type_error(&format!(
            "Cannot read properties of null (reading '{key}')"
        ))),
        other => Ok(member(other, key)),
    }
}

/// `value[key]` of a value that is not `null` or `undefined`: an array's or
/// a string's `length` and index too (`W::get` reads objects only).
pub(crate) fn member(value: &W, key: &str) -> W {
    let index = || {
        key.parse::<usize>()
            .ok()
            .filter(|_| key == "0" || !key.starts_with('0'))
    };
    match value {
        W::Array(items) => match key {
            "length" => W::Number(items.len() as f64),
            _ => index()
                .and_then(|at| items.get(at).cloned())
                .unwrap_or(W::Undefined),
        },
        W::String(text) => match key {
            "length" => W::Number(text.len() as f64),
            _ => index()
                .and_then(|at| {
                    text.units()
                        .get(at)
                        .map(|unit| W::String(JsStr::from_units(vec![*unit])))
                })
                .unwrap_or(W::Undefined),
        },
        other => other.get(key),
    }
}

/// The parameter `{ key, … }` of an arrow function: a `null` or
/// `undefined` argument fails as V8 words it.
fn destructure(value: &W, first: &str) -> Result<(), W> {
    match value {
        W::Undefined => Err(type_error(&format!(
            "Cannot destructure property '{first}' of 'undefined' as it is undefined."
        ))),
        W::Null => Err(type_error(&format!(
            "Cannot destructure property '{first}' of 'null' as it is null."
        ))),
        _ => Ok(()),
    }
}

/// A destructured property with a default: `undefined` takes it.
fn or_default(value: W, default: W) -> W {
    match value {
        W::Undefined => default,
        other => other,
    }
}

/// `a === b` for the values records hold.
pub(crate) fn seq(a: &W, b: &W) -> bool {
    match (a, b) {
        (W::Undefined, W::Undefined) | (W::Null, W::Null) => true,
        (W::Bool(a), W::Bool(b)) => a == b,
        (W::Number(a), W::Number(b)) => a == b,
        (W::String(a), W::String(b)) => a == b,
        _ => false,
    }
}

pub(crate) fn seq_str(value: &W, expected: &str) -> bool {
    matches!(value, W::String(text) if crate::value::units_are(text.units(), expected))
}

/// `a ?? b`.
pub(crate) fn nullish_or(value: W, other: impl FnOnce() -> W) -> W {
    match value {
        W::Undefined | W::Null => other(),
        value => value,
    }
}

/// How Node's argument errors show a value (`Received …`).
pub(crate) fn received(value: &W) -> String {
    match value {
        W::Undefined => String::from("Received undefined"),
        W::Null => String::from("Received null"),
        W::Bool(flag) => format!("Received type boolean ({flag})"),
        W::Number(number) => {
            let shown = if *number == 0.0 && number.is_sign_negative() {
                String::from("-0")
            } else {
                number_to_string(*number)
            };
            format!("Received type number ({shown})")
        }
        W::Array(_) => String::from("Received an instance of Array"),
        W::Function(_) => String::from("Received function "),
        _ => String::from("Received an instance of Object"),
    }
}

pub(crate) fn invalid_arg_type(message: String) -> W {
    let mut error = crate::value::JsError::new("TypeError", &message);
    error.set_field("code", text("ERR_INVALID_ARG_TYPE"));
    W::Error(Rc::new(error))
}

/// `hash(value)` (`changeKey`): a string or bytes, anything else refused as
/// `hash.update` refuses it.
pub(crate) fn hash(value: &W) -> Result<String, W> {
    match value {
        W::String(text) => Ok(change_key(text)),
        W::Bytes(bytes) => Ok(odb::sha256_hex(bytes)),
        other => Err(invalid_arg_type(format!(
            "The \"data\" argument must be of type string or an instance of Buffer, TypedArray, or DataView. {}",
            received(other)
        ))),
    }
}

fn hash_text(value: &str) -> String {
    change_key(&js(value))
}

/// `` `${a}\0${b}` `` hashed.
pub(crate) fn pair_hash(a: &W, b: &W) -> String {
    let mut out = to_js_string(a);
    out.push_units(&[0]);
    out.push_units(to_js_string(b).units());
    change_key(&out)
}

/// `String(value).padStart(width, '0')`.
fn pad(value: &W, width: usize) -> String {
    let shown = to_js_string(value);
    let mut out = JsStr::new();
    for _ in shown.len()..width {
        out.push_str("0");
    }
    out.push_units(shown.units());
    out.to_string_lossy()
}

fn pad_number(value: f64, width: usize) -> String {
    pad(&W::Number(value), width)
}

fn session_key(id: &W) -> Result<W, W> {
    Ok(text(&format!("sessions/{}.json", hash(id)?)))
}

fn operation_key(id: &W) -> W {
    text(&format!("operations/{}.json", to_js_string(id)))
}

fn timeline_key(op: &W) -> W {
    text(&format!(
        "timeline/{}-{}.json",
        pad(&op.get("createdAt"), 16),
        to_js_string(&op.get("id"))
    ))
}

fn publication_key(op: &W) -> W {
    text(&format!(
        "publication-timeline/{}-{}.json",
        pad(&op.get("publicationSequence"), 16),
        to_js_string(&op.get("id"))
    ))
}

fn summary_key(id: &W) -> Result<W, W> {
    Ok(text(&format!("summaries/{}.json", hash(id)?)))
}

fn revision_key(id: &W, revision: &W) -> Result<W, W> {
    Ok(text(&format!(
        "revisions/{}/{}.json",
        hash(id)?,
        to_js_string(revision)
    )))
}

fn rows_key(id: &W, revision: &W) -> Result<String, W> {
    Ok(format!("rows/{}/{}", hash(id)?, to_js_string(revision)))
}

fn evidence_key(id: &W, revision: &W) -> Result<String, W> {
    Ok(format!(
        "current-evidence/{}/{}",
        hash(id)?,
        to_js_string(revision)
    ))
}

fn members_key(id: &W, revision: &W) -> Result<String, W> {
    Ok(format!("members/{}/{}", hash(id)?, to_js_string(revision)))
}

/// `revisionSegmentKey(id, revision, file, index)` of `session-changes-receipts.js`.
fn revision_segment_key(id: &W, revision: &W, file: &W, index: f64) -> Result<W, W> {
    Ok(text(&format!(
        "segments/{}/{}/{}/{}.json",
        hash(id)?,
        to_js_string(revision),
        hash(file)?,
        pad_number(index, 10)
    )))
}

/// `entry.oid === other.oid && entry.mode === other.mode` with `?.`.
pub(crate) fn equal_entry(a: &W, b: &W) -> bool {
    seq(&a.get("oid"), &b.get("oid")) && seq(&a.get("mode"), &b.get("mode"))
}

/// `list.includes(item)`.
fn includes(list: &W, item: &W) -> Result<bool, W> {
    match list {
        W::Array(items) => Ok(items.iter().any(|entry| seq(entry, item))),
        W::String(haystack) => {
            let needle = to_js_string(item);
            let (hay, nee) = (haystack.units(), needle.units());
            Ok(nee.is_empty() || hay.windows(nee.len()).any(|window| window == nee))
        }
        W::Undefined | W::Null => Err(prop(list, "includes").err().unwrap_or(W::Undefined)),
        _ => Err(type_error("entry.issues.includes is not a function")),
    }
}

/// `for (const x of value)` over a value the runtime iterates.
pub(crate) fn for_of(value: &W) -> Result<Vec<W>, W> {
    match value {
        W::Array(items) => Ok(items.clone()),
        W::Undefined | W::Null | W::Object(_) | W::Error(_) => Err(type_error(
            "object is not iterable (cannot read property Symbol(Symbol.iterator))",
        )),
        W::String(text) => Ok(text.to_string_lossy().chars().map(text_char).collect()),
        W::Bool(flag) => Err(type_error(&format!(
            "boolean {flag} is not iterable (cannot read property Symbol(Symbol.iterator))"
        ))),
        W::Number(number) => Err(type_error(&format!(
            "number {} is not iterable (cannot read property Symbol(Symbol.iterator))",
            number_to_string(*number)
        ))),
        _ => Err(type_error(
            "object is not iterable (cannot read property Symbol(Symbol.iterator))",
        )),
    }
}

fn text_char(character: char) -> W {
    W::String(js(&character.to_string()))
}

/// `{ ...value }`.
pub(crate) fn spread(value: &W) -> Obj {
    let mut object = Obj::new();
    for (name, entry) in own_entries(value) {
        object.set(name, entry);
    }
    object
}

/// The object without `key` (a rest pattern `{ key, ...rest }`).
fn without(object: &Obj, key: &str) -> Obj {
    let mut out = Obj::new();
    for (name, entry) in object.iter() {
        if !crate::value::units_are(name.units(), key) {
            out.set(name.clone(), entry.clone());
        }
    }
    out
}

/// `{ ...object, key: entry }` of an object already spread.
fn put_into(mut object: Obj, key: &str, entry: W) -> Obj {
    object.put(key, entry);
    object
}

fn put(value: &W, key: &str, entry: W) -> W {
    let mut object = spread(value);
    object.put(key, entry);
    W::Object(object)
}

/// `value.trim()`.
pub(crate) fn trim(value: &JsStr) -> JsStr {
    crate::store::trim(value)
}

/// `safeChangePath(value)`.
pub(crate) fn safe_change_path(value: &W) -> bool {
    matches!(value, W::String(text) if ledger_core::paths::safe_change_path(text.units()))
}

/// `/^[a-f0-9]{n}$/.test(value)` of a string value.
pub(crate) fn lower_hex(value: &W, length: usize) -> bool {
    matches!(value, W::String(text) if text.len() == length
        && text.units().iter().all(|unit| matches!(*unit, 0x30..=0x39 | 0x61..=0x66)))
}

/// `value.match(/^([a-f0-9]{64}):(\d{1,max})$/)`: the two groups.
fn match_cursor(value: &W, max: usize) -> Option<(JsStr, JsStr)> {
    let W::String(text) = value else {
        return None;
    };
    let units = text.units();
    if units.len() < 66 || units[64] != u16::from(b':') {
        return None;
    }
    let (head, digits) = (&units[..64], &units[65..]);
    let hex = head
        .iter()
        .all(|unit| matches!(*unit, 0x30..=0x39 | 0x61..=0x66));
    let number = !digits.is_empty()
        && digits.len() <= max
        && digits.iter().all(|unit| matches!(*unit, 0x30..=0x39));
    (hex && number).then(|| {
        (
            JsStr::from_units(head.to_vec()),
            JsStr::from_units(digits.to_vec()),
        )
    })
}

fn digits_number(digits: &JsStr) -> f64 {
    crate::value::string_to_number(digits.units())
}

/// `String(value)` matched against `/^(0|[1-9]\d{0,9})$/`.
fn segment_text(value: &W) -> bool {
    let shown = to_js_string(value);
    let units = shown.units();
    match units {
        [0x30] => true,
        [first, rest @ ..] => {
            (0x31..=0x39).contains(first)
                && rest.len() <= 9
                && rest.iter().all(|unit| (0x30..=0x39).contains(unit))
        }
        [] => false,
    }
}

/// `left <= right` of a stored key and a caller's cursor.
fn key_at_most(key: &W, cursor: &W) -> bool {
    match (key, cursor) {
        (W::String(key), W::String(cursor)) => key.units() <= cursor.units(),
        (W::String(key), W::Object(_) | W::Array(_)) => key.units() <= to_js_string(cursor).units(),
        (key, cursor) => {
            let (left, right) = (to_number(key), to_number(cursor));
            left <= right
        }
    }
}

/// The default capture deadline: 30 s after the call.
const CAPTURE_DEADLINE_MS: f64 = 30_000.0;
/// `collect`'s `gc --prune=now` timeout.
const COLLECT_TIMEOUT_MS: f64 = 120_000.0;

/// SameValueZero (a `Set`'s and `Map`'s key equality).
pub(crate) fn same_value_zero(a: &W, b: &W) -> bool {
    seq(a, b) || matches!((a, b), (W::Number(a), W::Number(b)) if a.is_nan() && b.is_nan())
}

/// A `Set` of tree ids: strings by their units, anything else by
/// SameValueZero.
#[derive(Default)]
struct TreeSet {
    strings: HashSet<Vec<u16>>,
    others: Vec<W>,
}

impl TreeSet {
    fn add(&mut self, value: &W) {
        match value {
            W::String(text) => {
                self.strings.insert(text.units().to_vec());
            }
            other => {
                if !self.others.iter().any(|seen| same_value_zero(seen, other)) {
                    self.others.push(other.clone());
                }
            }
        }
    }

    fn has(&self, value: &W) -> bool {
        match value {
            W::String(text) => self.strings.contains(text.units()),
            other => self.others.iter().any(|seen| same_value_zero(seen, other)),
        }
    }
}

/// `value + 1`.
fn plus_one(value: W) -> W {
    match value {
        W::String(_) | W::Object(_) | W::Array(_) | W::Error(_) => {
            let mut out = to_js_string(&value);
            out.push_str("1");
            W::String(out)
        }
        other => W::Number(to_number(&other) + 1.0),
    }
}

/// `a < b` (both strings by code unit, otherwise as numbers).
fn less_than(a: &W, b: &W) -> bool {
    match (a, b) {
        (W::String(a), W::String(b)) => a.units() < b.units(),
        (a, b) => to_number(a) < to_number(b),
    }
}

/// `object[key] = value` (strict mode) on a record: an object takes it;
/// `null` or `undefined` throws as V8 does.
fn assign(object: &W, key: &str, value: W) -> Result<W, W> {
    match object {
        W::Object(_) => Ok(put(object, key, value)),
        W::Undefined => Err(type_error(&format!(
            "Cannot set properties of undefined (setting '{key}')"
        ))),
        W::Null => Err(type_error(&format!(
            "Cannot set properties of null (setting '{key}')"
        ))),
        other => Err(type_error(&format!(
            "Cannot create property '{key}' on {}",
            to_js_string(other).to_string_lossy()
        ))),
    }
}

/// `Number(/^count: (\d+)$/m.exec(output.toString())?.[1] ?? 0)`.
fn loose_count(output: &W) -> f64 {
    let W::Bytes(bytes) = output else {
        return 0.0;
    };
    let text = git::utf8_text(bytes);
    // `^` and `$` with the `m` flag: at the input's ends and at each line terminator.
    let terminator = |unit: &u16| matches!(*unit, 0x0a | 0x0d | 0x2028 | 0x2029);
    for line in text.units().split(terminator) {
        if let Some(digits) = line.strip_prefix(&[0x63, 0x6f, 0x75, 0x6e, 0x74, 0x3a, 0x20][..])
            && !digits.is_empty()
            && digits.iter().all(|unit| (0x30..=0x39).contains(unit))
        {
            return digits_number(&JsStr::from_units(digits.to_vec()));
        }
    }
    0.0
}

/// `previous.paths.includes(file)` in `begin`'s overlap test.
fn paths_include(list: &W, item: &W) -> Result<bool, W> {
    match list {
        W::Array(_) | W::String(_) => includes(list, item),
        _ => Err(type_error("previous.paths.includes is not a function")),
    }
}

/// `normalizedError(error)`: storage failures as `storage_unavailable`,
/// otherwise the error's code, `capture_failed` without one.
fn normalized_error(error: &W) -> W {
    let code = error.get("code");
    if ["ENOSPC", "EDQUOT", "EIO", "EROFS"]
        .iter()
        .any(|storage| seq_str(&code, storage))
    {
        return text("storage_unavailable");
    }
    nullish_or(code, || text("capture_failed"))
}

/// `begin`'s scoped paths: `input.paths` (a non-empty array), each made
/// relative to the project (`path.isAbsolute(file) &&
/// file.startsWith(`${input.directory}/`)` resolved through the input
/// directory's real path), refused unless safe, without duplicates (`[...new
/// Set(…)]`); `null` otherwise.
fn scoped_paths(
    paths: &W,
    requested: &str,
    input_directory: &str,
    directory: &str,
) -> Result<W, W> {
    let W::Array(items) = paths else {
        return Ok(W::Null);
    };
    if items.is_empty() {
        return Ok(W::Null);
    }
    let prefix = format!("{requested}/");
    let mut mapped = Vec::with_capacity(items.len());
    for file in items {
        let W::String(file) = file else {
            return Err(invalid_arg_type(format!(
                "The \"path\" argument must be of type string. {}",
                received(file)
            )));
        };
        let file = file.to_string_lossy();
        let absolute = if file.starts_with('/') && file.starts_with(&prefix) {
            odb::resolve(input_directory, &crate::ledger::relative(requested, &file))
        } else {
            odb::resolve(input_directory, &file)
        };
        let relative = text(&crate::ledger::relative(directory, &absolute));
        if !safe_change_path(&relative) {
            return Err(failure("unsupported_path", 409.0));
        }
        mapped.push(relative);
    }
    let mut unique: Vec<W> = Vec::with_capacity(mapped.len());
    for file in mapped {
        if !unique.iter().any(|seen| same_value_zero(seen, &file)) {
            unique.push(file);
        }
    }
    Ok(W::Array(unique))
}

// --- the runtime ----------------------------------------------------------------

/// `repo`: `{ key, directory, storage, gitDir, run, db }`.
#[derive(Clone)]
pub(crate) struct Repo {
    pub(crate) key: String,
    pub(crate) directory: String,
    pub(crate) storage: String,
    pub(crate) git_dir: String,
    pub(crate) db: ChangeStore,
}

/// The runtime one `changes.open` builds (`createSessionChangeRuntime(options)`).
pub struct ChangeRuntime {
    storage: String,
    /// `tails`: a directory's queue.
    tails: RefCell<Vec<(String, WPromise)>>,
    /// `active` (a `Map` of call id to directory, in insertion order) and
    /// `nativeActive`: the call ids being captured. `begin` adds to
    /// `active`, `recordExecution` to `nativeActive`.
    active: RefCell<Vec<(String, String)>>,
    native_active: RefCell<HashSet<String>>,
    /// The host's observers: `options.onDiagnostic` and `options.onChange`
    /// are `changes.onDiagnostic` and `changes.onChange` when the host has them.
    observers: Rc<dyn Observers>,
    /// `options.maintenanceEvery` and `options.maintenanceLooseObjects`.
    maintenance_every: W,
    maintenance_loose_objects: W,
    /// `process.env.DEVRYAN_CONFINED_RECEIPT_AUTHORITY !== '0'`, read once
    /// when the process started (`changes::ChangeService::new`).
    confined_authority: bool,
}

impl ChangeRuntime {
    /// `createSessionChangeRuntime(options)`: `options.directory` resolved.
    pub fn new(
        options: &W,
        observers: Rc<dyn Observers>,
        confined_authority: bool,
    ) -> Rc<ChangeRuntime> {
        let directory = to_js_string(&options.get("directory")).to_string_lossy();
        Rc::new(ChangeRuntime {
            storage: odb::resolve(".", &directory),
            tails: RefCell::new(Vec::new()),
            active: RefCell::new(Vec::new()),
            native_active: RefCell::new(HashSet::new()),
            observers,
            maintenance_every: options.get("maintenanceEvery"),
            maintenance_loose_objects: options.get("maintenanceLooseObjects"),
            confined_authority,
        })
    }

    /// `runtime[method](...args)`: an async method's promise, or `None` for
    /// a method this package does not port.
    pub fn call(self: &Rc<Self>, method: &str, args: Vec<W>, ctx: &Ctx) -> Option<Ret> {
        let first = args.into_iter().next().unwrap_or(W::Undefined);
        let promise = match method {
            "registerSession" => self.register_session(ctx, first),
            "findCall" => self.find_call(ctx, first),
            "historyState" => self.history_state(ctx, first),
            "unresolvedHistory" => self.unresolved_history(ctx, first),
            "summaryPage" => self.summary_page(ctx, first),
            "diff" => self.diff(ctx, first),
            "begin" => self.begin(ctx, first),
            "finish" => self.finish(ctx, first),
            "observe" => self.observe(ctx, first),
            "settleHistoricalCall" => self.settle_historical_call(ctx, first),
            "drain" => self.drain(),
            "recordReceipt" => self.record_receipts(ctx, W::Array(vec![first]), false),
            "recordReceipts" => self.record_receipts(ctx, first, false),
            "importHistorical" => self.record_receipts(ctx, first, true),
            "recordExecution" => self.record_execution(ctx, first),
            _ => return None,
        };
        Some(Ok(Resolution::Promise(promise)))
    }

    fn tail(&self, key: &str) -> Option<WPromise> {
        self.tails
            .borrow()
            .iter()
            .find(|(existing, _)| existing == key)
            .map(|(_, promise)| promise.clone())
    }

    fn set_tail(&self, key: &str, promise: WPromise) {
        let mut tails = self.tails.borrow_mut();
        match tails.iter_mut().find(|(existing, _)| existing == key) {
            Some(slot) => slot.1 = promise,
            None => tails.push((key.to_owned(), promise)),
        }
    }

    /// `serialize(key, run)`: not an async function; `run` is the
    /// transaction (an async arrow).
    fn serialize(self: &Rc<Self>, ctx: &Ctx, key: &str, run: Box<dyn FnOnce() -> Ret>) -> WPromise {
        let queued = host::now();
        let previous = self
            .tail(key)
            .unwrap_or_else(|| Promise::resolve(Resolution::Value(W::Undefined)));
        let lock_path = odb::join(&[&self.storage, "locks", &format!("{}.lock", hash_text(key))]);
        let operation = {
            let ctx = ctx.clone();
            previous
                .catch(|_| Ok(Resolution::Value(W::Undefined)))
                .then_ok(move |_| {
                    let inner = ctx.clone();
                    let callback = Box::new(move || {
                        execution_step(
                            &inner,
                            &js("changes_queue_wait"),
                            host::now() - queued,
                            None,
                        );
                        Ok(Resolution::Promise(timed_execution_step(
                            &inner,
                            &js("changes_transaction"),
                            run,
                        )))
                    }) as Box<dyn FnOnce() -> Ret>;
                    Ok(Resolution::Promise(with_cross_process_file_lock(
                        &lock_path,
                        callback,
                        LockOptions {
                            timeout_ms: LOCK_TIMEOUT_MS,
                            signal: None,
                            owner_token: js(&odb::random_uuid().replace('-', "")),
                        },
                    )))
                })
        };
        let ours: Rc<RefCell<Option<WPromise>>> = Rc::new(RefCell::new(None));
        let settled = {
            let (runtime, key, ours) = (self.clone(), key.to_owned(), ours.clone());
            operation
                .catch(|_| Ok(Resolution::Value(W::Undefined)))
                .finally(move || {
                    let current = runtime.tail(&key);
                    let same = match (current, ours.borrow().as_ref()) {
                        (Some(current), Some(ours)) => current.same(ours),
                        _ => false,
                    };
                    if same {
                        runtime
                            .tails
                            .borrow_mut()
                            .retain(|(existing, _)| *existing != key);
                    }
                    Ok(Resolution::Value(W::Undefined))
                })
        };
        *ours.borrow_mut() = Some(settled.clone());
        self.set_tail(key, settled);
        operation
    }

    /// `resolveDirectory(directory)`: an async function.
    fn resolve_directory(&self, ctx: &Ctx, directory: &W) -> Promise<String, W> {
        let (ctx, directory) = (ctx.clone(), directory.clone());
        async_fn(async move {
            let directory = match &directory {
                W::String(text) if text.units().first() == Some(&u16::from(b'/')) => {
                    text.to_string_lossy()
                }
                _ => return Err(failure("invalid_change_directory", 400.0)),
            };
            let output = git::git(
                &ctx,
                &directory,
                &strings(&["rev-parse", "--show-toplevel"]),
                &GitOptions::default(),
            )
            .await?;
            let bytes = match output {
                W::Bytes(bytes) => bytes,
                _ => Rc::new(Vec::new()),
            };
            let top = trim(&git::utf8_text(&bytes)).to_string_lossy();
            Ok(Resolution::Promise(nfs::realpath(&top)))
        })
    }

    fn git_args(repo: &Repo, args: &[&str]) -> Vec<String> {
        let mut out = vec![String::from("--git-dir"), repo.git_dir.clone()];
        out.extend(args.iter().map(|arg| (*arg).to_owned()));
        out
    }

    /// `putOperation(repo, op)`.
    fn put_operation(repo: &Repo, op: &W) -> Result<(), W> {
        let mut value = spread(op);
        value = without(&value, "changes");
        let value = W::Object(value);
        let id = prop(op, "id")?;
        repo.db.set(&operation_key(&id), &value)?;
        repo.db.set(&timeline_key(op), &value)?;
        if !matches!(op.get("publicationSequence"), W::Undefined) {
            repo.db.set(&publication_key(op), &value)?;
        }
        let pending = text(&format!("pending/{}.json", to_js_string(&id)));
        if seq_str(&op.get("state"), "pending") {
            repo.db.set(&pending, &value)
        } else {
            repo.db.remove(&pending)
        }
    }

    /// `noteSession(repo, input)`: an async function.
    fn note_session(ctx: &Ctx, repo: &Repo, input: &W) -> WPromise {
        let (ctx, repo, input) = (ctx.clone(), repo.clone(), input.clone());
        async_fn(async move {
            let key = session_key(&prop(&input, "sessionID")?)?;
            let existing = repo.db.get(&ctx, &key).await?;
            if truthy(&existing) {
                let (parent, first) = (input.get("parentID"), input.get("userMessageID"));
                if truthy(&parent)
                    && truthy(&existing.get("parentID"))
                    && !seq(&existing.get("parentID"), &parent)
                {
                    return Err(failure("invalid_session_lineage", 503.0));
                }
                if (!truthy(&existing.get("parentID")) && truthy(&parent))
                    || (!truthy(&existing.get("firstUserMessageID")) && truthy(&first))
                {
                    let mut updated = spread(&existing);
                    let parent_id = nullish_or(existing.get("parentID"), || {
                        nullish_or(parent.clone(), || W::Null)
                    });
                    updated.put("parentID", parent_id);
                    let first_id = nullish_or(existing.get("firstUserMessageID"), || {
                        nullish_or(first.clone(), || W::Null)
                    });
                    updated.put("firstUserMessageID", first_id);
                    let updated = W::Object(updated);
                    repo.db.set(&key, &updated)?;
                    return Ok(Resolution::Value(updated));
                }
                return Ok(Resolution::Value(existing));
            }
            let value = W::object(vec![
                ("id", input.get("sessionID")),
                ("parentID", nullish_or(input.get("parentID"), || W::Null)),
                (
                    "firstUserMessageID",
                    nullish_or(input.get("userMessageID"), || W::Null),
                ),
                ("issues", W::Array(Vec::new())),
            ]);
            repo.db.set(&key, &value)?;
            Ok(Resolution::Value(value))
        })
    }

    /// `issue(repo, id, code)`: an async function.
    fn issue(ctx: &Ctx, repo: &Repo, id: &W, code: &W) -> WPromise {
        let (ctx, repo, id, code) = (ctx.clone(), repo.clone(), id.clone(), code.clone());
        async_fn(async move {
            let entry =
                Self::note_session(&ctx, &repo, &W::object(vec![("sessionID", id.clone())]))
                    .await?;
            let issues = prop(&entry, "issues")?;
            if !includes(&issues, &code)? {
                let mut list = match issues {
                    W::Array(items) => items,
                    _ => return Err(type_error("entry.issues.push is not a function")),
                };
                list.push(code);
                let entry = put(&entry, "issues", W::Array(list));
                repo.db.set(&session_key(&id)?, &entry)?;
            }
            Ok(Resolution::Value(W::Undefined))
        })
    }

    /// `makeChangeTree(repo, files)` of an array of rows
    /// (`change_snapshot::make_change_tree`).
    fn make_tree(self: &Rc<Self>, ctx: &Ctx, repo: &Repo, files: Vec<W>) -> WPromise {
        let rows = agen::from_sync(agen::array(
            files.into_iter().map(Resolution::Value).collect(),
        ));
        change_snapshot::make_change_tree(ctx, repo, rows, None)
    }

    /// `saveSummary(repo, id, stored, files, members)`: an async function.
    fn save_summary(ctx: &Ctx, repo: &Repo, id: &W, stored: &W, files: W, members: W) -> WPromise {
        let (ctx, repo, id, stored) = (ctx.clone(), repo.clone(), id.clone(), stored.clone());
        async_fn(async move {
            let revision = prop(&prop(&stored, "summary")?, "revision")?;
            if truthy(&files) {
                let values = Values::Array(for_of(&files)?);
                repo.db
                    .set_list(
                        &ctx,
                        &text(&rows_key(&id, &revision)?),
                        values,
                        false,
                        0.0,
                        None,
                    )
                    .await?;
            }
            if truthy(&members) {
                let values = Values::Array(for_of(&members)?);
                repo.db
                    .set_list(
                        &ctx,
                        &text(&members_key(&id, &revision)?),
                        values,
                        false,
                        0.0,
                        None,
                    )
                    .await?;
            }
            repo.db.set(&summary_key(&id)?, &stored)?;
            repo.db.set(&revision_key(&id, &revision)?, &stored)?;
            Ok(Resolution::Value(W::Undefined))
        })
    }

    /// `migrate(repo)`: an async function.
    fn migrate(self: &Rc<Self>, ctx: &Ctx, repo: &Repo) -> WPromise {
        let (runtime, ctx, repo) = (self.clone(), ctx.clone(), repo.clone());
        async_fn(async move {
            let legacy_path =
                odb::join(&[&runtime.storage, "records", &format!("{}.json", repo.key)]);
            let read: Result<W, W> = async {
                let stat = nfs::stat(&legacy_path, false).await?;
                if stat.size() > LEGACY_LIMIT {
                    return Err(failure("invalid_change_record", 503.0));
                }
                let data = nfs::read_file_utf8(&legacy_path).await?;
                prop(&git::json_parse(&data)?, "record")
            }
            .await;
            let legacy = match read {
                Ok(value) => value,
                Err(error) if code_of(&error) == "ENOENT" => W::Undefined,
                Err(error) => return Err(error),
            };
            if truthy(&legacy) {
                if !matches!(legacy.get("version"), W::Number(version) if version == 1.0)
                    || !seq_str(&legacy.get("directory"), &repo.directory)
                    || !matches!(legacy.get("operations"), W::Array(_))
                    || !matches!(legacy.get("sessions"), W::Array(_))
                {
                    return Err(failure("invalid_change_record", 409.0));
                }
                for entry in for_of(&legacy.get("sessions"))? {
                    let value = put(&entry, "issues", W::Array(Vec::new()));
                    repo.db.set(&session_key(&prop(&entry, "id")?)?, &value)?;
                }
                let empty_tree = runtime.make_tree(&ctx, &repo, Vec::new()).await?;
                let issues = nullish_or(legacy.get("issues"), || W::Array(Vec::new()));
                let operations = for_of(&legacy.get("operations"))?;
                let mut migrated = Vec::new();
                for op in &operations {
                    let mut op = op.clone();
                    let changes = op.get("changes");
                    if seq_str(&op.get("state"), "complete") && matches!(changes, W::Array(_)) {
                        let W::Array(items) = &changes else {
                            unreachable!()
                        };
                        let side = |name: &str| -> Result<Vec<W>, W> {
                            items
                                .iter()
                                .map(|entry| {
                                    Ok(W::Array(vec![prop(entry, "file")?, prop(entry, name)?]))
                                })
                                .collect()
                        };
                        let before = if items.is_empty() {
                            empty_tree.clone()
                        } else {
                            runtime.make_tree(&ctx, &repo, side("before")?).await?
                        };
                        op = put(&op, "before", before);
                        let after = if items.is_empty() {
                            empty_tree.clone()
                        } else {
                            runtime.make_tree(&ctx, &repo, side("after")?).await?
                        };
                        op = put(&op, "after", after);
                    }
                    let session = op.get("sessionID");
                    let related: Vec<W> = for_of(&issues)?
                        .into_iter()
                        .filter(|entry| seq(&entry.get("sessionID"), &session))
                        .collect();
                    let error_code = if seq_str(&op.get("state"), "unavailable") {
                        related
                            .iter()
                            .find(|entry| {
                                ["capture_limit", "storage_limit", "capture_timeout"]
                                    .iter()
                                    .any(|code| seq_str(&entry.get("code"), code))
                            })
                            .map_or_else(
                                || text("capture_unavailable"),
                                |entry| {
                                    nullish_or(entry.get("code"), || text("capture_unavailable"))
                                },
                            )
                    } else {
                        W::Null
                    };
                    let has_changes = match op.get("changes") {
                        W::Undefined | W::Null => false,
                        changes => truthy(&member(&changes, "length")),
                    };
                    let mut value = spread(&op);
                    value.put("hasChanges", W::Bool(has_changes));
                    value.put("errorCode", error_code);
                    Self::put_operation(&repo, &W::Object(value))?;
                    migrated.push(op);
                }
                for entry in for_of(&issues)? {
                    let code = entry.get("code");
                    if ["capture_limit", "storage_limit", "capture_unavailable"]
                        .iter()
                        .any(|known| seq_str(&code, known))
                        && migrated.iter().any(|op| {
                            seq(&op.get("sessionID"), &entry.get("sessionID"))
                                && seq_str(&op.get("state"), "unavailable")
                        })
                    {
                        continue;
                    }
                    Self::issue(&ctx, &repo, &entry.get("sessionID"), &code).await?;
                }
                let summaries = nullish_or(legacy.get("summaries"), || W::Object(Obj::new()));
                for (id, current) in own_entries(&summaries) {
                    let id = W::String(id);
                    let revisions = legacy.get("revisions");
                    let mut stored_list = match &revisions {
                        W::Undefined | W::Null => Vec::new(),
                        revisions => match revisions.get(&to_js_string(&id).to_string_lossy()) {
                            W::Undefined | W::Null => Vec::new(),
                            list => for_of(&list)?,
                        },
                    };
                    stored_list.push(current);
                    for stored in stored_list {
                        let summary = prop(&stored, "summary")?;
                        let files = summary.get("files");
                        let count = prop(&files, "length")?;
                        let mut rest = spread(&summary);
                        rest = without(&rest, "files");
                        rest.put("fileCount", count);
                        let mut value = spread(&stored);
                        value.put("summary", W::Object(rest));
                        value = without(&value, "operationIDs");
                        let members =
                            nullish_or(stored.get("operationIDs"), || W::Array(Vec::new()));
                        Self::save_summary(&ctx, &repo, &id, &W::Object(value), files, members)
                            .await?;
                    }
                }
                let generations = nullish_or(legacy.get("generations"), || W::Object(Obj::new()));
                for (id, generation) in own_entries(&generations) {
                    repo.db.set(
                        &text(&format!("generations/{}.json", change_key(&id))),
                        &generation,
                    )?;
                }
            }
            repo.db.set(
                &text("meta.json"),
                &W::object(vec![
                    ("version", W::Number(2.0)),
                    ("directory", text(&repo.directory)),
                    ("completedSinceMaintenance", W::Number(0.0)),
                    ("migrated", W::Bool(truthy(&legacy))),
                ]),
            )?;
            repo.db.commit(&ctx, None).await?;
            // Reopen from the committed tree; a failed verification leaves V1 intact.
            let verified = open_change_store(
                &ctx,
                &runtime.storage,
                &repo.git_dir,
                StoreOptions::default(),
            )
            .await?;
            let meta = verified.get(&ctx, &text("meta.json")).await?;
            if !matches!(meta.get("version"), W::Number(version) if version == 2.0) {
                return Err(failure("change_migration_failed", 503.0));
            }
            if truthy(&legacy) {
                let mut operations = 0.0;
                let entries = agen::for_await(verified.entries(&ctx, &text("operations")));
                while entries.next().await?.is_some() {
                    operations += 1.0;
                }
                if !matches!(prop(&legacy.get("operations"), "length")?, W::Number(length) if length == operations)
                {
                    return Err(failure("change_migration_failed", 503.0));
                }
            }
            Ok(Resolution::Value(W::Undefined))
        })
    }

    /// `load(directory)`: an async function.
    fn load(self: &Rc<Self>, ctx: &Ctx, directory: &str) -> Promise<Repo, W> {
        let (runtime, ctx, directory) = (self.clone(), ctx.clone(), directory.to_owned());
        async_fn(async move {
            let key = hash_text(&directory);
            let git_dir = odb::join(&[&runtime.storage, &key, "git"]);
            if nfs::access(&odb::join(&[&git_dir, "HEAD"]), constants::F_OK)
                .await
                .is_err()
            {
                nfs::mkdir(
                    &git_dir,
                    MkdirOptions {
                        recursive: true,
                        mode: 0o700,
                    },
                )
                .await?;
                git::git(
                    &ctx,
                    &runtime.storage,
                    &[
                        String::from("init"),
                        String::from("--bare"),
                        git_dir.clone(),
                    ],
                    &GitOptions::default(),
                )
                .await?;
            }
            let db = open_change_store(&ctx, &runtime.storage, &git_dir, StoreOptions::default())
                .await?;
            let repo = Repo {
                key,
                directory,
                storage: runtime.storage.clone(),
                git_dir,
                db,
            };
            if !repo.db.exists() {
                runtime.migrate(&ctx, &repo).await?;
            }
            let entries = agen::for_await(repo.db.entries(&ctx, &text("pending")));
            while let Some(entry) = entries.next().await? {
                let op = entry.get("value");
                let checked: Result<(), W> = (|| {
                    let id = to_js_string(&prop(&op, "id")?).to_string_lossy();
                    if runtime
                        .active
                        .borrow()
                        .iter()
                        .any(|(active, _)| *active == id)
                        || runtime.native_active.borrow().contains(&id)
                    {
                        return Ok(());
                    }
                    let owner = op.get("ownerPID");
                    let mut alive = false;
                    if truthy(&owner) && !seq(&owner, &W::Number(f64::from(std::process::id()))) {
                        // port: sync call (process.kill(pid, 0))
                        alive = ledger_io::atomic::is_process_alive(to_number(&owner));
                    }
                    if !alive {
                        let op = put(&op, "state", text("unavailable"));
                        let op = put(&op, "errorCode", text("capture_interrupted"));
                        Self::put_operation(&repo, &op)?;
                    }
                    Ok(())
                })();
                if let Err(error) = checked {
                    return Err(entries.close_throw(error).await);
                }
            }
            repo.db.commit(&ctx, None).await?;
            Ok(Resolution::Value(repo))
        })
    }

    /// `registerSession(input)`: an async function.
    fn register_session(self: &Rc<Self>, ctx: &Ctx, input: W) -> WPromise {
        let (runtime, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            let directory = runtime
                .resolve_directory(&ctx, &prop(&input, "directory")?)
                .await?;
            let body = {
                let (runtime, ctx, directory) = (runtime.clone(), ctx.clone(), directory.clone());
                Box::new(move || {
                    Ok(Resolution::Promise(async_fn(async move {
                        let repo = runtime.load(&ctx, &directory).await?;
                        Self::note_session(&ctx, &repo, &input).await?;
                        repo.db.commit(&ctx, None).await?;
                        Ok(Resolution::Value(W::Undefined))
                    })))
                }) as Box<dyn FnOnce() -> Ret>
            };
            Ok(Resolution::Promise(
                runtime.serialize(&ctx, &directory, body),
            ))
        })
    }

    /// `findCall({ directory, sessionID, callID })`: an async function.
    fn find_call(self: &Rc<Self>, ctx: &Ctx, input: W) -> WPromise {
        let (runtime, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            destructure(&input, "directory")?;
            let (session, call) = (input.get("sessionID"), input.get("callID"));
            let directory = runtime
                .resolve_directory(&ctx, &input.get("directory"))
                .await?;
            let body = {
                let (runtime, ctx, directory) = (runtime.clone(), ctx.clone(), directory.clone());
                Box::new(move || {
                    Ok(Resolution::Promise(async_fn(async move {
                        let repo = runtime.load(&ctx, &directory).await?;
                        let op = repo
                            .db
                            .get(&ctx, &operation_key(&text(&pair_hash(&session, &call))))
                            .await?;
                        let message = match &op {
                            W::Undefined | W::Null => W::Undefined,
                            op => op.get("messageID"),
                        };
                        if !matches!(message, W::Undefined | W::Null) {
                            return Ok(Resolution::Value(message));
                        }
                        let key = text(&format!(
                            "history/{}/calls/{}.json",
                            hash(&session)?,
                            hash(&call)?
                        ));
                        let found = repo.db.get(&ctx, &key).await?;
                        Ok(Resolution::Value(nullish_or(found, || W::Null)))
                    })))
                }) as Box<dyn FnOnce() -> Ret>
            };
            Ok(Resolution::Promise(
                runtime.serialize(&ctx, &directory, body),
            ))
        })
    }

    /// Removes an obsolete observation (`historyState`'s two removals).
    fn remove_observation(&self, repo: &Repo, id: &str, op: &W) -> Result<(), W> {
        repo.db.remove(&operation_key(&text(id)))?;
        repo.db.remove(&timeline_key(op))?;
        if !matches!(op.get("publicationSequence"), W::Undefined) {
            repo.db.remove(&publication_key(op))?;
        }
        repo.db.remove(&text(&format!("pending/{id}.json")))?;
        self.active.borrow_mut().retain(|(active, _)| active != id);
        self.native_active.borrow_mut().remove(id);
        Ok(())
    }

    /// `historyState({ directory, sessionID, state, messages = [] })`: an async function.
    fn history_state(self: &Rc<Self>, ctx: &Ctx, input: W) -> WPromise {
        let (runtime, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            destructure(&input, "directory")?;
            let session = input.get("sessionID");
            let state = input.get("state");
            let messages = or_default(input.get("messages"), W::Array(Vec::new()));
            let directory = runtime
                .resolve_directory(&ctx, &input.get("directory"))
                .await?;
            let body = {
                let (runtime, ctx, directory) = (runtime.clone(), ctx.clone(), directory.clone());
                Box::new(move || {
                    Ok(Resolution::Promise(async_fn(async move {
                        let repo = runtime.load(&ctx, &directory).await?;
                        let session_hash = hash(&session)?;
                        let key = text(&format!("history/{session_hash}/state.json"));
                        for message in for_of(&messages)? {
                            // `message.coveredCalls` is its first read (a null message fails there).
                            let covered =
                                nullish_or(
                                    prop(&message, "coveredCalls")?,
                                    || W::Array(Vec::new()),
                                );
                            // `message.calls.push(…)` mutates the caller's message, which is stored below.
                            let mut calls = match message.get("calls") {
                                W::Array(items) => items,
                                _ => Vec::new(),
                            };
                            let calls_present = matches!(message.get("calls"), W::Array(_));
                            let message_id = message.get("id");
                            for call in for_of(&covered)? {
                                let outer = repo
                                    .db
                                    .get(
                                        &ctx,
                                        &operation_key(&text(&pair_hash(
                                            &session,
                                            &prop(&call, "coveredBy")?,
                                        ))),
                                    )
                                    .await?;
                                let is_covered = seq(&outer.get("sessionID"), &session)
                                    && seq(&outer.get("messageID"), &message_id)
                                    && seq_str(&outer.get("tool"), "cursor_sdk")
                                    && seq_str(&outer.get("source"), "confined-execution")
                                    && seq_str(&outer.get("state"), "complete")
                                    && seq_str(&outer.get("evidence"), "exact")
                                    && !matches!(outer.get("receiptComplete"), W::Bool(false))
                                    && !truthy(&outer.get("receiptConflict"));
                                if !is_covered {
                                    if !calls_present {
                                        return Err(prop(&message.get("calls"), "push")
                                            .err()
                                            .unwrap_or_else(|| {
                                                type_error("message.calls.push is not a function")
                                            }));
                                    }
                                    calls.push(call.get("callID"));
                                    continue;
                                }
                                let id = pair_hash(&session, &call.get("callID"));
                                let op = repo.db.get(&ctx, &operation_key(&text(&id))).await?;
                                if !truthy(&op) {
                                    continue;
                                }
                                if !seq(&op.get("messageID"), &message_id)
                                    || (seq_str(&op.get("evidence"), "exact")
                                        && truthy(&op.get("hasChanges")))
                                {
                                    Self::issue(
                                        &ctx,
                                        &repo,
                                        &session,
                                        &text("capture_identity_reused"),
                                    )
                                    .await?;
                                    continue;
                                }
                                runtime.remove_observation(&repo, &id, &op)?;
                            }
                            let claimed = nullish_or(message.get("claimedReadOnlyCalls"), || {
                                W::Array(Vec::new())
                            });
                            for call_id in for_of(&claimed)? {
                                let op = repo
                                    .db
                                    .get(
                                        &ctx,
                                        &operation_key(&text(&pair_hash(&session, &call_id))),
                                    )
                                    .await?;
                                if seq(&op.get("messageID"), &message_id)
                                    && seq_str(&op.get("evidence"), "exact")
                                    && truthy(&op.get("hasChanges"))
                                {
                                    Self::issue(
                                        &ctx,
                                        &repo,
                                        &session,
                                        &text("capture_identity_reused"),
                                    )
                                    .await?;
                                }
                            }
                            let read_only =
                                nullish_or(message.get("readOnlyCalls"), || W::Array(Vec::new()));
                            for call in for_of(&read_only)? {
                                if classify_tool(&prop(&call, "tool")?) != "read-only"
                                    || !truthy(&call.get("callID"))
                                {
                                    return Err(failure("capture_identity_mismatch", 503.0));
                                }
                                let id = pair_hash(&session, &call.get("callID"));
                                let op = repo.db.get(&ctx, &operation_key(&text(&id))).await?;
                                if !truthy(&op) {
                                    continue;
                                }
                                if !seq(&op.get("messageID"), &message_id)
                                    || (seq_str(&op.get("evidence"), "exact")
                                        && truthy(&op.get("hasChanges")))
                                {
                                    Self::issue(
                                        &ctx,
                                        &repo,
                                        &session,
                                        &text("capture_identity_reused"),
                                    )
                                    .await?;
                                    continue;
                                }
                                runtime.remove_observation(&repo, &id, &op)?;
                            }
                            let message = if calls_present {
                                put(&message, "calls", W::Array(calls.clone()))
                            } else {
                                message.clone()
                            };
                            repo.db.set(
                                &text(&format!(
                                    "history/{session_hash}/messages/{}.json",
                                    hash(&message_id)?
                                )),
                                &message,
                            )?;
                            let listed = for_of(&message.get("calls"))?;
                            for call_id in &listed {
                                repo.db.set(
                                    &text(&format!(
                                        "history/{session_hash}/calls/{}.json",
                                        hash(call_id)?
                                    )),
                                    &message_id,
                                )?;
                            }
                            let mut unresolved = false;
                            for call_id in &listed {
                                let op = repo
                                    .db
                                    .get(&ctx, &operation_key(&text(&pair_hash(&session, call_id))))
                                    .await?;
                                if !truthy(&op)
                                    || !seq_str(&op.get("state"), "complete")
                                    || matches!(op.get("receiptComplete"), W::Bool(false))
                                    || (seq_str(&op.get("evidence"), "snapshot")
                                        && truthy(&op.get("hasChanges")))
                                {
                                    unresolved = true;
                                }
                            }
                            let unresolved_key = text(&format!(
                                "history/{session_hash}/unresolved/{}.json",
                                hash(&message_id)?
                            ));
                            if unresolved {
                                repo.db.set(&unresolved_key, &message_id)?;
                            } else {
                                repo.db.remove(&unresolved_key)?;
                            }
                        }
                        if !matches!(state, W::Undefined) {
                            repo.db.set(&key, &state)?;
                        }
                        let first = match &state {
                            W::Undefined | W::Null => W::Undefined,
                            state => state.get("first"),
                        };
                        if truthy(&state.get("complete")) && truthy(&first.get("id")) {
                            let noted = Self::note_session(
                                &ctx,
                                &repo,
                                &W::object(vec![("sessionID", session.clone())]),
                            )
                            .await?;
                            if !seq(&noted.get("firstUserMessageID"), &first.get("id")) {
                                let noted = put(&noted, "firstUserMessageID", first.get("id"));
                                repo.db.set(&session_key(&session)?, &noted)?;
                            }
                        }
                        repo.db.commit(&ctx, None).await?;
                        Ok(Resolution::Promise(repo.db.get(&ctx, &key)))
                    })))
                }) as Box<dyn FnOnce() -> Ret>
            };
            Ok(Resolution::Promise(
                runtime.serialize(&ctx, &directory, body),
            ))
        })
    }

    /// `unresolvedHistory({ directory, sessionID, cursor = null })`: an async function.
    fn unresolved_history(self: &Rc<Self>, ctx: &Ctx, input: W) -> WPromise {
        let (runtime, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            destructure(&input, "directory")?;
            let session = input.get("sessionID");
            let cursor = or_default(input.get("cursor"), W::Null);
            let directory = runtime
                .resolve_directory(&ctx, &input.get("directory"))
                .await?;
            let body = {
                let (runtime, ctx, directory) = (runtime.clone(), ctx.clone(), directory.clone());
                Box::new(move || {
                    Ok(Resolution::Promise(async_fn(async move {
                        let repo = runtime.load(&ctx, &directory).await?;
                        let mut messages = Vec::new();
                        let prefix = text(&format!("history/{}/unresolved", hash(&session)?));
                        let entries = agen::for_await(repo.db.entries(&ctx, &prefix));
                        while let Some(entry) = entries.next().await? {
                            let (key, value) = (entry.get("key"), entry.get("value"));
                            if truthy(&cursor) && key_at_most(&key, &cursor) {
                                continue;
                            }
                            if messages.len() == 128 {
                                entries.close().await?;
                                return Ok(Resolution::Value(W::object(vec![
                                    ("messages", W::Array(messages)),
                                    ("more", W::Bool(true)),
                                ])));
                            }
                            messages.push(W::object(vec![("id", value), ("cursor", key)]));
                        }
                        Ok(Resolution::Value(W::object(vec![
                            ("messages", W::Array(messages)),
                            ("more", W::Bool(false)),
                        ])))
                    })))
                }) as Box<dyn FnOnce() -> Ret>
            };
            Ok(Resolution::Promise(
                runtime.serialize(&ctx, &directory, body),
            ))
        })
    }

    // --- capture (plan package X2d-3b) -----------------------------------------

    /// `active.set(id, directory)`.
    fn set_active(&self, id: &str, directory: &str) {
        let mut active = self.active.borrow_mut();
        match active.iter_mut().find(|(existing, _)| existing == id) {
            Some(slot) => slot.1 = directory.to_owned(),
            None => active.push((id.to_owned(), directory.to_owned())),
        }
    }

    /// `active.delete(id)`.
    fn delete_active(&self, id: &str) {
        self.active
            .borrow_mut()
            .retain(|(existing, _)| existing != id);
    }

    /// `active.get(id)`.
    fn active_directory(&self, id: &str) -> Option<String> {
        self.active
            .borrow()
            .iter()
            .find(|(existing, _)| existing == id)
            .map(|(_, directory)| directory.clone())
    }

    /// `options[name]?.(payload)`: the host observer's promise, or
    /// `undefined` (awaited as a value) when the host has none.
    fn call_host(&self, name: &str, payload: W) -> WPromise {
        let observer = format!("changes.{name}");
        if self.observers.has(&observer) {
            self.observers.callback(
                &observer,
                payload,
                &Scope {
                    cause: crate::proto::frame_cause(),
                },
            )
        } else {
            crate::js::value(W::Undefined)
        }
    }

    /// `diagnostic(event)`: an async arrow; the observer's failure is swallowed.
    fn diagnostic(self: &Rc<Self>, event: W) -> WPromise {
        let runtime = self.clone();
        async_fn(async move {
            let answered = runtime.call_host("onDiagnostic", event).await;
            // Optional journaling never invalidates capture.
            drop(answered);
            Ok(Resolution::Value(W::Undefined))
        })
    }

    /// `notifyChanges(repo, sessionIDs)`: an async arrow; each session and
    /// its ancestors once.
    fn notify_changes(self: &Rc<Self>, ctx: &Ctx, repo: &Repo, session_ids: Vec<W>) -> WPromise {
        let (runtime, ctx, repo) = (self.clone(), ctx.clone(), repo.clone());
        async_fn(async move {
            let mut notified: Vec<W> = Vec::new();
            for session_id in session_ids {
                let mut id = session_id;
                while truthy(&id) && !notified.iter().any(|seen| same_value_zero(seen, &id)) {
                    notified.push(id.clone());
                    runtime
                        .call_host(
                            "onChange",
                            W::object(vec![
                                ("directory", text(&repo.directory)),
                                ("sessionID", id.clone()),
                            ]),
                        )
                        .await?;
                    let record = repo.db.get(&ctx, &session_key(&id)?).await?;
                    id = match record {
                        W::Undefined | W::Null => W::Undefined,
                        record => member(&record, "parentID"),
                    };
                }
            }
            Ok(Resolution::Value(W::Undefined))
        })
    }

    /// `collect(repo)`: an async arrow.
    fn collect(self: &Rc<Self>, ctx: &Ctx, repo: &Repo) -> WPromise {
        let (ctx, repo) = (ctx.clone(), repo.clone());
        async_fn(async move {
            // `trees`: a Set of the tree ids still referenced.
            let mut trees = TreeSet::default();
            let entries = agen::for_await(repo.db.entries(&ctx, &text("operations")));
            while let Some(entry) = entries.next().await? {
                let checked: Result<(), W> = (|| {
                    let op = entry.get("value");
                    for name in ["before", "after", "patchTree"] {
                        let tree = prop(&op, name)?;
                        if truthy(&tree) {
                            trees.add(&tree);
                        }
                    }
                    Ok(())
                })();
                if let Err(error) = checked {
                    return Err(entries.close_throw(error).await);
                }
            }
            let entries = agen::for_await(repo.db.entries(&ctx, &text("revisions")));
            while let Some(entry) = entries.next().await? {
                let checked: Result<(), W> = (|| {
                    let stored = entry.get("value");
                    trees.add(&prop(&stored, "before")?);
                    trees.add(&prop(&stored, "after")?);
                    Ok(())
                })();
                if let Err(error) = checked {
                    return Err(entries.close_throw(error).await);
                }
            }
            let entries = agen::for_await(repo.db.entries(&ctx, &text("segments")));
            while let Some(entry) = entries.next().await? {
                let checked: Result<(), W> = (|| {
                    let segment = entry.get("value");
                    for name in ["beforeTree", "afterTree", "patchTree"] {
                        let tree = prop(&segment, name)?;
                        if truthy(&tree) {
                            trees.add(&tree);
                        }
                    }
                    Ok(())
                })();
                if let Err(error) = checked {
                    return Err(entries.close_throw(error).await);
                }
            }
            let folder = odb::join(&[&repo.storage, &repo.key]);
            nfs::rm(
                &odb::join(&[&folder, "stat-cache"]),
                RmOptions {
                    recursive: true,
                    force: true,
                },
            )
            .await?;
            nfs::rm(
                &odb::join(&[&folder, "stat-cache.json"]),
                RmOptions {
                    recursive: false,
                    force: true,
                },
            )
            .await?;
            let rows = agen::for_await(git::git_tokens(
                &ctx,
                &repo.storage,
                &[
                    String::from("--git-dir"),
                    repo.git_dir.clone(),
                    String::from("for-each-ref"),
                    String::from("--format=%(refname) %(objectname)"),
                    String::from("refs/devryan/trees/"),
                ],
                &GitOptions {
                    delimiter: Some(10),
                    ..GitOptions::default()
                },
            ));
            while let Some(row) = rows.next().await? {
                // `const [ref, tree] = row.split(' ')`
                let row = to_js_string(&row);
                let mut parts = row.units().split(|unit| *unit == u16::from(b' '));
                let reference = parts.next().map(|part| JsStr::from_units(part.to_vec()));
                let tree = parts.next().map_or(W::Undefined, |part| {
                    W::String(JsStr::from_units(part.to_vec()))
                });
                let Some(reference) = reference.filter(|reference| !reference.units().is_empty())
                else {
                    continue;
                };
                if trees.has(&tree) {
                    continue;
                }
                let removed = change_snapshot::run(
                    &ctx,
                    &repo,
                    vec![
                        String::from("update-ref"),
                        String::from("-d"),
                        reference.to_string_lossy(),
                    ],
                    &GitOptions::default(),
                )
                .await;
                if let Err(error) = removed {
                    return Err(rows.close_throw(error).await);
                }
            }
            change_snapshot::run(
                &ctx,
                &repo,
                vec![String::from("gc"), String::from("--prune=now")],
                &GitOptions {
                    timeout_ms: Some(COLLECT_TIMEOUT_MS),
                    ..GitOptions::default()
                },
            )
            .await?;
            nfs::rm(
                &odb::join(&[&folder, "diffs"]),
                RmOptions {
                    recursive: true,
                    force: true,
                },
            )
            .await?;
            Ok(Resolution::Value(W::Undefined))
        })
    }

    /// `maintain(repo)`: an async arrow.
    fn maintain(self: &Rc<Self>, ctx: &Ctx, repo: &Repo) -> WPromise {
        let (runtime, ctx, repo) = (self.clone(), ctx.clone(), repo.clone());
        async_fn(async move {
            let meta = repo.db.get(&ctx, &text("meta.json")).await?;
            // `meta.completedSinceMaintenance = (meta.completedSinceMaintenance ?? 0) + 1`
            let count = plus_one(nullish_or(
                prop(&meta, "completedSinceMaintenance")?,
                || W::Number(0.0),
            ));
            let meta = assign(&meta, "completedSinceMaintenance", count.clone())?;
            repo.db.set(&text("meta.json"), &meta)?;
            repo.db.commit(&ctx, None).await?;
            let every = nullish_or(runtime.maintenance_every.clone(), || W::Number(128.0));
            if less_than(&count, &every) {
                let output = change_snapshot::run(
                    &ctx,
                    &repo,
                    vec![String::from("count-objects"), String::from("-v")],
                    &GitOptions::default(),
                )
                .await?;
                let loose = loose_count(&output);
                let limit = nullish_or(runtime.maintenance_loose_objects.clone(), || {
                    W::Number(1_000.0)
                });
                if less_than(&W::Number(loose), &limit) {
                    return Ok(Resolution::Value(W::Undefined));
                }
            }
            runtime.collect(&ctx, &repo).await?;
            let meta = assign(&meta, "completedSinceMaintenance", W::Number(0.0))?;
            repo.db.set(&text("meta.json"), &meta)?;
            repo.db.commit(&ctx, None).await?;
            Ok(Resolution::Value(W::Undefined))
        })
    }

    /// `begin(input)`: an async function.
    fn begin(self: &Rc<Self>, ctx: &Ctx, input: W) -> WPromise {
        let (runtime, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            let deadline = nullish_or(prop(&input, "captureDeadline")?, || {
                W::Number(host::now() + CAPTURE_DEADLINE_MS)
            });
            let directory = runtime
                .resolve_directory(&ctx, &input.get("directory"))
                .await?;
            let body = {
                let (runtime, ctx, directory) = (runtime.clone(), ctx.clone(), directory.clone());
                Box::new(move || {
                    Ok(Resolution::Promise(async_fn(async move {
                        let repo = runtime.load(&ctx, &directory).await?;
                        Self::note_session(&ctx, &repo, &input).await?;
                        let session = input.get("sessionID");
                        let id = pair_hash(&session, &input.get("callID"));
                        let existing = repo.db.get(&ctx, &operation_key(&text(&id))).await?;
                        if truthy(&existing) {
                            if !seq(&existing.get("messageID"), &input.get("messageID")) {
                                Self::issue(
                                    &ctx,
                                    &repo,
                                    &session,
                                    &text("capture_identity_reused"),
                                )
                                .await?;
                                repo.db.commit(&ctx, None).await?;
                            }
                            return Ok(Resolution::Value(W::Undefined));
                        }
                        let requested = to_js_string(&input.get("directory")).to_string_lossy();
                        let input_directory = nfs::realpath(&requested).await?;
                        let paths = scoped_paths(
                            &input.get("paths"),
                            &requested,
                            &input_directory,
                            &directory,
                        )?;
                        let mut overlap = false;
                        let entries = agen::for_await(repo.db.entries(&ctx, &text("pending")));
                        while let Some(entry) = entries.next().await? {
                            let checked: Result<(), W> = (|| {
                                let previous = entry.get("value");
                                let previous_paths = prop(&previous, "paths")?;
                                let mut hit = !truthy(&paths) || !truthy(&previous_paths);
                                if !hit {
                                    for file in for_of(&paths)? {
                                        if paths_include(&previous_paths, &file)? {
                                            hit = true;
                                            break;
                                        }
                                    }
                                }
                                if hit {
                                    let previous = assign(&previous, "overlap", W::Bool(true))?;
                                    Self::put_operation(&repo, &previous)?;
                                    overlap = true;
                                }
                                Ok(())
                            })();
                            if let Err(error) = checked {
                                return Err(entries.close_throw(error).await);
                            }
                        }
                        let mut op = Obj::with(vec![
                            ("id", text(&id)),
                            ("sessionID", session.clone()),
                            ("messageID", input.get("messageID")),
                            ("callID", input.get("callID")),
                            ("state", text("pending")),
                            ("evidence", text("snapshot")),
                            (
                                "source",
                                nullish_or(input.get("source"), || text("opencode")),
                            ),
                            ("tool", nullish_or(input.get("tool"), || W::Null)),
                            ("paths", paths.clone()),
                            ("ownerPID", W::Number(f64::from(std::process::id()))),
                            ("overlap", W::Bool(overlap)),
                            ("createdAt", W::Number(host::now())),
                        ]);
                        runtime.set_active(&id, &directory);
                        // No cumulative byte or count admission ceiling.
                        match capture_snapshot(&ctx, &repo, paths, to_number(&deadline)).await {
                            Ok(tree) => op.put("before", tree),
                            Err(error) => {
                                op.put("state", text("unavailable"));
                                op.put("errorCode", normalized_error(&error));
                                runtime.delete_active(&id);
                            }
                        }
                        let op = W::Object(op);
                        Self::put_operation(&repo, &op)?;
                        repo.db.commit(&ctx, None).await?;
                        if truthy(&op.get("errorCode")) {
                            runtime
                                .diagnostic(W::object(vec![
                                    ("code", op.get("errorCode")),
                                    ("phase", text("before")),
                                    ("sessionID", op.get("sessionID")),
                                    ("callID", op.get("callID")),
                                ]))
                                .await?;
                        }
                        Ok(Resolution::Value(W::Undefined))
                    })))
                }) as Box<dyn FnOnce() -> Ret>
            };
            Ok(Resolution::Promise(
                runtime.serialize(&ctx, &directory, body),
            ))
        })
    }

    /// `finish(input)`: an async function.
    fn finish(self: &Rc<Self>, ctx: &Ctx, input: W) -> WPromise {
        let (runtime, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            let directory = runtime
                .resolve_directory(&ctx, &prop(&input, "directory")?)
                .await?;
            let body = {
                let (runtime, ctx, directory) = (runtime.clone(), ctx.clone(), directory.clone());
                Box::new(move || {
                    Ok(Resolution::Promise(async_fn(async move {
                        let repo = runtime.load(&ctx, &directory).await?;
                        let session = input.get("sessionID");
                        let id = pair_hash(&session, &input.get("callID"));
                        let op = repo.db.get(&ctx, &operation_key(&text(&id))).await?;
                        if !truthy(&op) {
                            Self::note_session(&ctx, &repo, &input).await?;
                            Self::put_operation(
                                &repo,
                                &W::object(vec![
                                    ("id", text(&id)),
                                    ("sessionID", session.clone()),
                                    ("messageID", input.get("messageID")),
                                    ("callID", input.get("callID")),
                                    ("createdAt", W::Number(host::now())),
                                    ("state", text("unavailable")),
                                    ("evidence", text("snapshot")),
                                    ("errorCode", text("missing_capture")),
                                ]),
                            )?;
                            repo.db.commit(&ctx, None).await?;
                            runtime.notify_changes(&ctx, &repo, vec![session]).await?;
                            return Ok(Resolution::Value(W::Undefined));
                        }
                        let message = input.get("messageID");
                        if truthy(&message) && !seq(&message, &op.get("messageID")) {
                            return Err(failure("capture_identity_mismatch", 409.0));
                        }
                        if !seq_str(&op.get("state"), "pending") {
                            return Ok(Resolution::Value(W::Undefined));
                        }
                        let mut record = spread(&op);
                        let captured: Result<(W, W), W> = async {
                            let paths = op.get("paths");
                            let deadline = nullish_or(input.get("captureDeadline"), || {
                                W::Number(host::now() + CAPTURE_DEADLINE_MS)
                            });
                            let after =
                                capture_snapshot(&ctx, &repo, paths.clone(), to_number(&deadline))
                                    .await?;
                            // `side(name)`: an async generator over `changedEntries`.
                            let side = |name: &'static str| {
                                let (ctx, repo, before, after, paths) = (
                                    ctx.clone(),
                                    repo.clone(),
                                    op.get("before"),
                                    after.clone(),
                                    paths.clone(),
                                );
                                agen::async_gen(move |co: Co<W, W>| async move {
                                    let changes = agen::for_await(changed_entries(
                                        &ctx, &repo, before, after, paths,
                                    ));
                                    while let Some(change) = changes.next().await? {
                                        let step: Result<(), Abrupt<W, W>> = async {
                                            co.yield_(Resolution::Value(W::Array(vec![
                                                change.get("file"),
                                                member(&change, name),
                                            ])))
                                            .await?;
                                            Ok(())
                                        }
                                        .await;
                                        if let Err(abrupt) = step {
                                            return Err(changes.exit(abrupt).await);
                                        }
                                    }
                                    Ok(())
                                })
                            };
                            let before = make_change_tree(
                                &ctx,
                                &repo,
                                side("before").into_async_iterator(),
                                None,
                            )
                            .await?;
                            let changed_after = make_change_tree(
                                &ctx,
                                &repo,
                                side("after").into_async_iterator(),
                                None,
                            )
                            .await?;
                            Ok((before, changed_after))
                        }
                        .await;
                        match captured {
                            Ok((before, changed_after)) => {
                                let changes = !seq(&before, &changed_after);
                                record.put("before", before);
                                record.put("after", changed_after);
                                record.put("hasChanges", W::Bool(changes));
                                record.put("state", text("complete"));
                            }
                            Err(error) => {
                                record.put("state", text("unavailable"));
                                record.put("errorCode", normalized_error(&error));
                            }
                        }
                        runtime.delete_active(&id);
                        let op = W::Object(record);
                        Self::put_operation(&repo, &op)?;
                        repo.db.commit(&ctx, None).await?;
                        if truthy(&op.get("errorCode")) {
                            runtime
                                .diagnostic(W::object(vec![
                                    ("code", op.get("errorCode")),
                                    ("phase", text("after")),
                                    ("sessionID", op.get("sessionID")),
                                    ("callID", op.get("callID")),
                                ]))
                                .await?;
                        } else if truthy(&op.get("hasChanges")) {
                            runtime
                                .diagnostic(W::object(vec![
                                    ("code", text("snapshot_observation")),
                                    ("phase", text("after")),
                                    ("sessionID", op.get("sessionID")),
                                    ("callID", op.get("callID")),
                                    ("source", op.get("source")),
                                    ("evidence", text("snapshot")),
                                ]))
                                .await?;
                        }
                        runtime
                            .notify_changes(&ctx, &repo, vec![session.clone()])
                            .await?;
                        // Collection failure does not turn a durably captured change into a gap.
                        let reporter = runtime.clone();
                        runtime
                            .maintain(&ctx, &repo)
                            .catch(move |error| {
                                // `async (error) => diagnostic({…})`
                                Ok(Resolution::Promise(async_fn(async move {
                                    let mut event = Obj::with(vec![
                                        ("code", normalized_error(&error)),
                                        ("phase", text("maintenance")),
                                        ("sessionID", session),
                                    ]);
                                    for (name, value) in own_entries(&git::git_failure(&error)) {
                                        event.set(name, value);
                                    }
                                    Ok(Resolution::Promise(reporter.diagnostic(W::Object(event))))
                                })))
                            })
                            .await?;
                        Ok(Resolution::Value(W::Undefined))
                    })))
                }) as Box<dyn FnOnce() -> Ret>
            };
            Ok(Resolution::Promise(
                runtime.serialize(&ctx, &directory, body),
            ))
        })
    }

    /// `observe(event, directory)`: an async method; `directory` is unused.
    fn observe(self: &Rc<Self>, ctx: &Ctx, event: W) -> WPromise {
        let (runtime, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            let part = event.get("properties").get("part");
            let status = part.get("state").get("status");
            if seq_str(&part.get("type"), "tool")
                && (seq_str(&status, "completed") || seq_str(&status, "error"))
            {
                let id = pair_hash(&part.get("sessionID"), &part.get("callID"));
                if let Some(captured) = runtime.active_directory(&id) {
                    runtime
                        .finish(
                            &ctx,
                            W::object(vec![
                                ("directory", text(&captured)),
                                ("sessionID", part.get("sessionID")),
                                ("callID", part.get("callID")),
                            ]),
                        )
                        .await?;
                }
            }
            if seq_str(&event.get("type"), "session.deleted") {
                let id = prop(&prop(&prop(&event, "properties")?, "info")?, "id")?;
                runtime.delete_session(id).await?;
            }
            Ok(Resolution::Value(W::Undefined))
        })
    }

    /// `deleteSession(sessionID)`: not ported (plan package X2d-3d); the
    /// named refusal, as the service gives for the method itself.
    fn delete_session(&self, _session: W) -> WPromise {
        Promise::reject(crate::changes::unimplemented("deleteSession"))
    }

    /// `settleHistoricalCall(input)`: an async arrow.
    fn settle_historical_call(self: &Rc<Self>, ctx: &Ctx, input: W) -> WPromise {
        let (runtime, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            let id = pair_hash(&prop(&input, "sessionID")?, &input.get("callID"));
            if runtime.active_directory(&id).is_some() {
                runtime.finish(&ctx, input).await?;
            }
            Ok(Resolution::Value(W::Undefined))
        })
    }

    /// `drain()`: an async method; every queue's settled tail.
    fn drain(self: &Rc<Self>) -> WPromise {
        let runtime = self.clone();
        async_fn(async move {
            let tails: Vec<Resolution<W, W>> = runtime
                .tails
                .borrow()
                .iter()
                .map(|(_, promise)| Resolution::Promise(promise.clone()))
                .collect();
            Promise::all(tails).await?;
            Ok(Resolution::Value(W::Undefined))
        })
    }

    // --- receipts and executions (plan package X2d-3c) ----------------------

    /// `recordReceipts(inputs, historical)`: an async arrow; `recordReceipt`
    /// is `recordReceipts([input], false)`, `importHistorical` is
    /// `recordReceipts(inputs, true)`.
    fn record_receipts(self: &Rc<Self>, ctx: &Ctx, inputs: W, historical: bool) -> WPromise {
        let (runtime, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            let W::Array(list) = &inputs else {
                return Err(failure("invalid_change_receipt", 400.0));
            };
            if list.is_empty() {
                return Ok(Resolution::Value(W::Undefined));
            }
            // Validate the entire trusted batch before any transaction state changes.
            let first_directory = list[0].get("directory");
            for input in list {
                let identities = ["sessionID", "messageID", "callID"].iter().all(|name| {
                    matches!(input.get(name), W::String(id) if !id.is_empty() && id.len() <= 512)
                });
                let files = input.get("files");
                let iterable = truthy(&files)
                    && matches!(
                        files,
                        W::Array(_) | W::String(_) | W::Bytes(_) | W::Stream(_)
                    );
                if !truthy(input)
                    || !seq(&input.get("directory"), &first_directory)
                    || !identities
                    || !iterable
                {
                    return Err(failure("invalid_change_receipt", 400.0));
                }
            }
            let directory = runtime.resolve_directory(&ctx, &first_directory).await?;
            let input_directory =
                nfs::realpath(&to_js_string(&first_directory).to_string_lossy()).await?;
            let inputs = list.clone();
            let body = {
                let (runtime, ctx, directory) = (runtime.clone(), ctx.clone(), directory.clone());
                Box::new(move || {
                    Ok(Resolution::Promise(async_fn(async move {
                        let repo = runtime.load(&ctx, &directory).await?;
                        let mut changed: Vec<W> = Vec::new();
                        let mut diagnostics: Vec<W> = Vec::new();
                        let (mut settled, mut native_settled): (Vec<String>, Vec<String>) =
                            (Vec::new(), Vec::new());
                        let add = |set: &mut Vec<W>, value: W| {
                            if !set.iter().any(|seen| same_value_zero(seen, &value)) {
                                set.push(value);
                            }
                        };
                        for input in inputs {
                            let session = input.get("sessionID");
                            let id = pair_hash(&session, &input.get("callID"));
                            let existing = repo.db.get(&ctx, &operation_key(&text(&id))).await?;
                            Self::note_session(&ctx, &repo, &input).await?;
                            let existing_message = existing.get("messageID");
                            if truthy(&existing_message)
                                && !seq(&existing_message, &input.get("messageID"))
                            {
                                Self::issue(
                                    &ctx,
                                    &repo,
                                    &session,
                                    &text("capture_identity_reused"),
                                )
                                .await?;
                                continue;
                            }
                            let input_fingerprint =
                                change_receipts::receipt_input_fingerprint(&input)?;
                            if truthy(&input_fingerprint)
                                && seq_str(&existing.get("evidence"), "exact")
                                && seq(&existing.get("receiptInputFingerprint"), &input_fingerprint)
                            {
                                continue;
                            }
                            // A confined publication records the call's exact bytes and is the
                            // authority for it: receipts derived from tool metadata may fill a
                            // gap but never override or conflict with a confined receipt, and a
                            // confined receipt replaces them. DEVRYAN_CONFINED_RECEIPT_AUTHORITY=0
                            // compares them as before (read once, when the process started).
                            let confined_authority = runtime.confined_authority;
                            let confined = seq_str(&input.get("source"), "confined-execution");
                            let existing_exact = seq_str(&existing.get("evidence"), "exact");
                            let existing_confined =
                                seq_str(&existing.get("source"), "confined-execution");
                            if confined_authority
                                && !confined
                                && existing_exact
                                && existing_confined
                            {
                                continue;
                            }
                            let prior = if confined_authority
                                && confined
                                && existing_exact
                                && !existing_confined
                            {
                                W::Object(put_into(spread(&existing), "evidence", W::Null))
                            } else {
                                existing.clone()
                            };
                            // Textual historical receipts are immutable inputs. An unchanged failed
                            // read must not publish another update that asks the UI to read again.
                            // Object receipts can become valid when their referenced blobs arrive.
                            let textual = || -> Result<bool, W> {
                                for file in for_of(&input.get("files"))? {
                                    let patch = prop(&file, "patch")?;
                                    if matches!(patch, W::String(_)) {
                                        continue;
                                    }
                                    let sides = [prop(&file, "before")?, file.get("after")];
                                    if !sides
                                        .iter()
                                        .all(|value| matches!(value, W::Null | W::String(_)))
                                    {
                                        return Ok(false);
                                    }
                                }
                                Ok(true)
                            };
                            let rejected_fingerprint =
                                if historical && truthy(&input_fingerprint) && textual()? {
                                    text(&format!("v1:{}", to_js_string(&input_fingerprint)))
                                } else {
                                    W::Null
                                };
                            if truthy(&rejected_fingerprint)
                                && seq(
                                    &existing.get("rejectedReceiptFingerprint"),
                                    &rejected_fingerprint,
                                )
                                && seq_str(&existing.get("state"), "unavailable")
                                && seq_str(&existing.get("errorCode"), "invalid_change_receipt")
                            {
                                continue;
                            }
                            let mut stored_input = spread(&input);
                            stored_input.put("historical", W::Bool(historical));
                            stored_input.put("receiptInputFingerprint", input_fingerprint.clone());
                            let stored = change_receipts::store_session_change_receipt(
                                &ctx,
                                &repo,
                                W::Object(stored_input),
                                prior,
                                input_directory.clone(),
                            )
                            .await;
                            // The `try` holds the store, the operation put and what follows.
                            let outcome = match stored {
                                Ok(op) if !truthy(&op) => Ok(None),
                                Ok(op) => {
                                    settled.push(id.clone());
                                    native_settled.push(id.clone());
                                    Self::put_operation(&repo, &op).map(|()| Some(op))
                                }
                                Err(error) => Err(error),
                            };
                            match outcome {
                                Ok(None) => continue,
                                Ok(Some(op)) => {
                                    add(&mut changed, session.clone());
                                    diagnostics.push(W::object(vec![
                                        ("code", text("exact_tool_receipt")),
                                        (
                                            "phase",
                                            text(if historical { "history" } else { "receipt" }),
                                        ),
                                        ("sessionID", session.clone()),
                                        ("messageID", input.get("messageID")),
                                        ("callID", input.get("callID")),
                                        ("source", op.get("source")),
                                        ("evidence", text("exact")),
                                        (
                                            "hasChanges",
                                            W::Bool(matches!(op.get("hasChanges"), W::Bool(true))),
                                        ),
                                    ]));
                                }
                                Err(error) => {
                                    let code = error.get("code");
                                    if historical
                                        && (seq_str(&code, "unsupported_path")
                                            || seq_str(&code, "invalid_change_receipt"))
                                        && !existing_exact
                                    {
                                        // One malformed historical receipt must not hide other verified
                                        // files. Keep a call-scoped gap that a later valid receipt can repair.
                                        let mut gap = spread(&existing);
                                        let created = nullish_or(existing.get("createdAt"), || {
                                            nullish_or(input.get("createdAt"), || {
                                                W::Number(host::now())
                                            })
                                        });
                                        for (name, value) in [
                                            ("id", text(&id)),
                                            ("sessionID", session.clone()),
                                            ("messageID", input.get("messageID")),
                                            ("callID", input.get("callID")),
                                            ("createdAt", created),
                                            ("state", text("unavailable")),
                                            ("evidence", text("snapshot")),
                                            ("errorCode", text("invalid_change_receipt")),
                                            (
                                                "rejectedReceiptFingerprint",
                                                rejected_fingerprint.clone(),
                                            ),
                                            (
                                                "source",
                                                nullish_or(input.get("source"), || {
                                                    text("native-tool")
                                                }),
                                            ),
                                        ] {
                                            gap.put(name, value);
                                        }
                                        Self::put_operation(&repo, &W::Object(gap))?;
                                        settled.push(id.clone());
                                        add(&mut changed, session.clone());
                                        diagnostics.push(W::object(vec![
                                            ("code", text("invalid_change_receipt")),
                                            ("phase", text("history")),
                                            ("sessionID", session.clone()),
                                            ("callID", input.get("callID")),
                                        ]));
                                        continue;
                                    }
                                    if !seq_str(&code, "receipt_conflict") {
                                        return Err(error);
                                    }
                                    if matches!(existing.get("receiptConflict"), W::Bool(true)) {
                                        continue;
                                    }
                                    // Conflicting content is permanent for this call, not for unrelated
                                    // calls or messages hidden by conversation rewind.
                                    let conflict = put_into(
                                        spread(&existing),
                                        "receiptConflict",
                                        W::Bool(true),
                                    );
                                    Self::put_operation(&repo, &W::Object(conflict))?;
                                    add(&mut changed, session.clone());
                                    diagnostics.push(W::object(vec![
                                        ("code", text("receipt_conflict")),
                                        ("phase", text("receipt")),
                                        ("sessionID", session.clone()),
                                        ("callID", input.get("callID")),
                                    ]));
                                }
                            }
                        }
                        repo.db.commit(&ctx, None).await?;
                        for id in &settled {
                            runtime.delete_active(id);
                        }
                        for id in &native_settled {
                            runtime.native_active.borrow_mut().remove(id);
                        }
                        for event in diagnostics {
                            runtime.diagnostic(event).await?;
                        }
                        runtime.notify_changes(&ctx, &repo, changed).await?;
                        Ok(Resolution::Value(W::Undefined))
                    })))
                }) as Box<dyn FnOnce() -> Ret>
            };
            Ok(Resolution::Promise(
                runtime.serialize(&ctx, &directory, body),
            ))
        })
    }

    /// `recordExecution(input)`: an async arrow, the private provider
    /// channel. Native tasks remain operations of their real session; nested
    /// call IDs are scoped by the parent tool, never UI sessions.
    fn record_execution(self: &Rc<Self>, ctx: &Ctx, input: W) -> WPromise {
        let (runtime, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            let directory = runtime
                .resolve_directory(&ctx, &prop(&input, "directory")?)
                .await?;
            let parent = input.get("parentCallID");
            let call_id = if truthy(&parent) {
                text(&format!(
                    "native_{}",
                    pair_hash(&parent, &input.get("callID"))
                ))
            } else {
                input.get("callID")
            };
            let mut receipt_error = W::Null;
            let receipt = input.get("receipt");
            if truthy(&receipt) {
                let mut merged = spread(&input);
                for (name, value) in spread(&receipt).iter() {
                    merged.set(name.clone(), value.clone());
                }
                merged.put("callID", call_id.clone());
                if let Err(cause) = runtime
                    .record_receipts(&ctx, W::Array(vec![W::Object(merged)]), false)
                    .await
                {
                    let code = cause.get("code");
                    if !seq_str(&code, "invalid_change_receipt")
                        && !seq_str(&code, "unsupported_path")
                    {
                        return Err(cause);
                    }
                    receipt_error = text("invalid_change_receipt");
                }
            }
            let body = {
                let (runtime, ctx, directory) = (runtime.clone(), ctx.clone(), directory.clone());
                Box::new(move || {
                    Ok(Resolution::Promise(async_fn(async move {
                        let repo = runtime.load(&ctx, &directory).await?;
                        Self::note_session(&ctx, &repo, &input).await?;
                        let session = input.get("sessionID");
                        let phase = input.get("phase");
                        if seq_str(&phase, "run-settled") || seq_str(&phase, "interrupted") {
                            let entries =
                                agen::for_await(repo.db.entries(&ctx, &text("operations")));
                            while let Some(entry) = entries.next().await? {
                                let settled: Result<(), W> = (|| {
                                    let op = entry.get("value");
                                    let message = input.get("messageID");
                                    if !truthy(&prop(&op, "native")?)
                                        || !seq(&op.get("sessionID"), &session)
                                        || (truthy(&message)
                                            && !seq(&op.get("messageID"), &message))
                                        || (!seq_str(&op.get("state"), "pending")
                                            && !(seq_str(&phase, "run-settled")
                                                && seq_str(
                                                    &op.get("errorCode"),
                                                    "capture_interrupted",
                                                )))
                                    {
                                        return Ok(());
                                    }
                                    let complete = seq_str(&phase, "run-settled")
                                        && !truthy(&input.get("captureFailed"))
                                        && !truthy(&op.get("captureGap"))
                                        && seq_str(&op.get("evidence"), "task")
                                        && truthy(&op.get("taskStarted"))
                                        && truthy(&op.get("taskTerminal"));
                                    let mut record = spread(&op);
                                    record.put(
                                        "state",
                                        text(if complete { "complete" } else { "unavailable" }),
                                    );
                                    record.put(
                                        "errorCode",
                                        if complete {
                                            W::Null
                                        } else if seq_str(&phase, "interrupted") {
                                            text("capture_interrupted")
                                        } else {
                                            text("execution_receipt_unavailable")
                                        },
                                    );
                                    runtime
                                        .native_active
                                        .borrow_mut()
                                        .remove(&to_js_string(&op.get("id")).to_string_lossy());
                                    Self::put_operation(&repo, &W::Object(record))
                                })();
                                if let Err(error) = settled {
                                    return Err(entries.close_throw(error).await);
                                }
                            }
                        } else {
                            let tool = input.get("tool");
                            let task = seq_str(&tool, "task") && !truthy(&parent);
                            if !task
                                && !seq_str(&tool, "task")
                                && classify_tool(&tool) == "read-only"
                            {
                                return Ok(Resolution::Value(W::Undefined));
                            }
                            let id = pair_hash(&session, &call_id);
                            let existing = repo.db.get(&ctx, &operation_key(&text(&id))).await?;
                            let existing_message = existing.get("messageID");
                            if truthy(&existing_message)
                                && !seq(&existing_message, &input.get("messageID"))
                            {
                                return Err(failure("capture_identity_mismatch", 409.0));
                            }
                            let gap = seq_str(&phase, "stream-gap");
                            if seq_str(&existing.get("evidence"), "exact")
                                || (seq_str(&existing.get("state"), "complete") && !gap)
                            {
                                return Ok(Resolution::Value(W::Undefined));
                            }
                            let terminal = !gap && !seq_str(&input.get("state"), "running");
                            // Outbox replay and older observations cannot reopen a settled call.
                            if !terminal && truthy(&existing.get("terminalSeen")) && !gap {
                                return Ok(Resolution::Value(W::Undefined));
                            }
                            let settled_gap = gap && seq_str(&existing.get("state"), "complete");
                            let or =
                                |value: W, other: W| if truthy(&value) { value } else { other };
                            let pending = task || !terminal;
                            let mut op = spread(&existing);
                            let created = nullish_or(existing.get("createdAt"), || {
                                nullish_or(input.get("createdAt"), || W::Number(host::now()))
                            });
                            let error_code = nullish_or(receipt_error, || {
                                if settled_gap {
                                    text("execution_receipt_unavailable")
                                } else if pending {
                                    W::Null
                                } else {
                                    text("execution_receipt_unavailable")
                                }
                            });
                            for (name, value) in [
                                ("id", text(&id)),
                                ("sessionID", session.clone()),
                                ("messageID", input.get("messageID")),
                                ("callID", call_id.clone()),
                                ("createdAt", created),
                                ("native", W::Bool(true)),
                                ("ownerPID", W::Number(f64::from(std::process::id()))),
                                ("source", text("cursor-native")),
                                ("tool", tool.clone()),
                                ("evidence", text(if task { "task" } else { "snapshot" })),
                                ("hasChanges", W::Bool(false)),
                                (
                                    "state",
                                    text(if settled_gap {
                                        "unavailable"
                                    } else if pending {
                                        "pending"
                                    } else {
                                        "unavailable"
                                    }),
                                ),
                                (
                                    "terminalSeen",
                                    or(existing.get("terminalSeen"), W::Bool(terminal)),
                                ),
                                ("captureGap", or(existing.get("captureGap"), W::Bool(gap))),
                                ("errorCode", error_code),
                            ] {
                                op.put(name, value);
                            }
                            if task {
                                let state = input.get("state");
                                op.put(
                                    "taskStarted",
                                    or(
                                        existing.get("taskStarted"),
                                        W::Bool(seq_str(&state, "running")),
                                    ),
                                );
                                op.put(
                                    "taskTerminal",
                                    or(
                                        existing.get("taskTerminal"),
                                        W::Bool(seq_str(&state, "completed")),
                                    ),
                                );
                            }
                            if seq_str(op.get("state").unwrap_or(&W::Undefined), "pending") {
                                runtime.native_active.borrow_mut().insert(id.clone());
                            } else {
                                runtime.native_active.borrow_mut().remove(&id);
                            }
                            Self::put_operation(&repo, &W::Object(op))?;
                        }
                        repo.db.commit(&ctx, None).await?;
                        runtime.notify_changes(&ctx, &repo, vec![session]).await?;
                        Ok(Resolution::Value(W::Undefined))
                    })))
                }) as Box<dyn FnOnce() -> Ret>
            };
            Ok(Resolution::Promise(
                runtime.serialize(&ctx, &directory, body),
            ))
        })
    }

    /// `storedRevision(repo, id, revision)`: an async function.
    fn stored_revision(ctx: &Ctx, repo: &Repo, id: &W, revision: &W) -> WPromise {
        let (ctx, repo, id, revision) = (ctx.clone(), repo.clone(), id.clone(), revision.clone());
        async_fn(async move {
            if !lower_hex(&revision, 64) {
                return Err(failure("invalid_change_revision", 400.0));
            }
            let stored = repo.db.get(&ctx, &revision_key(&id, &revision)?).await?;
            if !truthy(&stored) {
                return Err(failure("summary_detail_expired", 410.0));
            }
            Ok(Resolution::Value(stored))
        })
    }

    /// `summaryPage({ directory, rootSessionID, revision, cursor = null })`: an async function.
    fn summary_page(self: &Rc<Self>, ctx: &Ctx, input: W) -> WPromise {
        let (runtime, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            destructure(&input, "directory")?;
            let (root, revision) = (input.get("rootSessionID"), input.get("revision"));
            let cursor = or_default(input.get("cursor"), W::Null);
            let directory = runtime
                .resolve_directory(&ctx, &input.get("directory"))
                .await?;
            let body = {
                let (runtime, ctx, directory) = (runtime.clone(), ctx.clone(), directory.clone());
                Box::new(move || {
                    Ok(Resolution::Promise(async_fn(async move {
                        let repo = runtime.load(&ctx, &directory).await?;
                        let stored = Self::stored_revision(&ctx, &repo, &root, &revision).await?;
                        Ok(Resolution::Promise(Self::page(
                            &ctx, &repo, &root, &stored, &cursor,
                        )))
                    })))
                }) as Box<dyn FnOnce() -> Ret>
            };
            Ok(Resolution::Promise(
                runtime.serialize(&ctx, &directory, body),
            ))
        })
    }

    /// `page(repo, id, stored, cursor = null)`: an async function.
    fn page(ctx: &Ctx, repo: &Repo, id: &W, stored: &W, cursor: &W) -> WPromise {
        let (ctx, repo, id, stored) = (ctx.clone(), repo.clone(), id.clone(), stored.clone());
        let cursor = or_default(cursor.clone(), W::Null);
        async_fn(async move {
            let summary = prop(&stored, "summary")?;
            let revision = prop(&summary, "revision")?;
            let mut index = 0.0;
            if !matches!(cursor, W::Null) {
                let matched = match_cursor(&cursor, 10);
                let Some((head, digits)) =
                    matched.filter(|(head, _)| seq(&W::String(head.clone()), &revision))
                else {
                    return Err(failure("invalid_change_cursor", 400.0));
                };
                let _ = head;
                index = digits_number(&digits);
            }
            let rows = rows_key(&id, &revision)?;
            let files = repo
                .db
                .get(
                    &ctx,
                    &text(&format!("{rows}/{}.json", pad_number(index, 10))),
                )
                .await?;
            if !truthy(&files) && index != 0.0 {
                return Err(failure("invalid_change_cursor", 400.0));
            }
            let next = repo
                .db
                .get(
                    &ctx,
                    &text(&format!("{rows}/{}.json", pad_number(index + 1.0, 10))),
                )
                .await?;
            let (current, observed, unobserved) =
                Self::observe_current(&ctx, &repo, &id, &stored).await?;
            let mut result = spread(&summary);
            result.put("current", current);
            let reconciliation = match summary.get("reconciliationState") {
                W::Undefined | W::Null => {
                    // `stored.summary.reasons?.some(…)`
                    let pending = match summary.get("reasons") {
                        W::Undefined | W::Null => false,
                        W::Array(reasons) => reasons.iter().any(|reason| {
                            ["history_pending", "capture_pending", "receipts_pending"]
                                .iter()
                                .any(|known| seq_str(reason, known))
                        }),
                        _ => {
                            return Err(type_error(
                                "stored.summary.reasons?.some is not a function",
                            ));
                        }
                    };
                    text(if pending { "pending" } else { "settled" })
                }
                state => state,
            };
            result.put("reconciliationState", reconciliation);
            let undone = truthy(&stored.get("undone"));
            let listed = if undone {
                Vec::new()
            } else {
                match nullish_or(files, || W::Array(Vec::new())) {
                    W::Array(items) => items
                        .iter()
                        .map(|file| -> Result<W, W> {
                            let path = prop(file, "path")?;
                            let verification = observed
                                .iter()
                                .find(|(observed, _)| seq(observed, &path))
                                .map(|(_, verification)| verification.clone())
                                .unwrap_or_else(|| {
                                    W::object(vec![
                                        ("state", text("uncertain")),
                                        ("reason", text(unobserved)),
                                    ])
                                });
                            Ok(put(file, "verification", verification))
                        })
                        .collect::<Result<Vec<W>, W>>()?,
                    _ => return Err(type_error("(files ?? []).map is not a function")),
                }
            };
            result.put("files", W::Array(listed));
            result.put(
                "undone",
                W::Bool(matches!(stored.get("undone"), W::Bool(true))),
            );
            result.put("pageIndex", W::Number(index));
            let revision_text = to_js_string(&revision).to_string_lossy();
            result.put(
                "previousCursor",
                if index > 1.0 {
                    text(&format!(
                        "{revision_text}:{}",
                        number_to_string(index - 1.0)
                    ))
                } else {
                    W::Null
                },
            );
            result.put(
                "nextCursor",
                if !undone && truthy(&next) {
                    text(&format!(
                        "{revision_text}:{}",
                        number_to_string(index + 1.0)
                    ))
                } else {
                    W::Null
                },
            );
            Ok(Resolution::Value(W::Object(result)))
        })
    }

    /// `observeCurrent(repo, id, stored)`: an async function resolving
    /// `{ current, files, unobservedReason }`.
    #[allow(clippy::type_complexity)]
    fn observe_current(
        ctx: &Ctx,
        repo: &Repo,
        id: &W,
        stored: &W,
    ) -> Promise<(W, Vec<(W, W)>, &'static str), W> {
        let (ctx, repo, id, stored) = (ctx.clone(), repo.clone(), id.clone(), stored.clone());
        async_fn(async move {
            let observed_at = host::now();
            let (mut verified, mut restored, mut uncertain, mut foreign, mut checked) =
                (0.0, 0.0, 0.0, 0.0, 0.0);
            let mut files: Vec<(W, W)> = Vec::new();
            let mut reasons: Vec<JsStr> = Vec::new();
            let add_reason = |reasons: &mut Vec<JsStr>, reason: JsStr| {
                if !reasons.contains(&reason) {
                    reasons.push(reason);
                }
            };
            let before_length = prop(&prop(&stored, "before")?, "length")?;
            let sha256 = matches!(before_length, W::Number(length) if length == 64.0);
            let budget = Rc::new(std::cell::Cell::new(32.0 * 1024.0 * 1024.0));
            let summary = prop(&stored, "summary")?;
            let mut examined = 0.0;
            let mut limit_reached = false;
            let prefix = text(&evidence_key(&id, &summary.get("revision"))?);
            let entries = agen::for_await(repo.db.list(&ctx, &prefix));
            while let Some(entry) = entries.next().await? {
                if examined == 256.0 {
                    limit_reached = true;
                    add_reason(&mut reasons, js("current_read_limit"));
                    entries.close().await?;
                    break;
                }
                examined += 1.0;
                let first_path =
                    prop(&entry, "paths").and_then(|paths| prop(&member(&paths, "0"), "path"));
                let record = |files: &mut Vec<(W, W)>, state: &str, reason: W| -> Result<(), W> {
                    let key = first_path.clone()?;
                    let value = W::object(vec![("state", text(state)), ("reason", reason)]);
                    match files.iter_mut().find(|(existing, _)| seq(existing, &key)) {
                        Some(slot) => slot.1 = value,
                        None => files.push((key, value)),
                    }
                    Ok(())
                };
                if !truthy(&entry.get("complete")) {
                    uncertain += 1.0;
                    add_reason(&mut reasons, js("current_evidence_unavailable"));
                    if let Err(error) = record(
                        &mut files,
                        "uncertain",
                        text("current_evidence_unavailable"),
                    ) {
                        return Err(entries.close_throw(error).await);
                    }
                    continue;
                }
                let attempt: Result<(bool, bool), W> = async {
                    let (mut is_restored, mut is_verified) = (true, true);
                    for file in for_of(&entry.get("paths"))? {
                        let live = Self::observe_change_entry(
                            &repo.directory,
                            &prop(&file, "path")?,
                            budget.clone(),
                            sha256,
                        )
                        .await?;
                        is_restored = is_restored && equal_entry(&live, &file.get("before"));
                        is_verified = is_verified && equal_entry(&live, &file.get("after"));
                    }
                    Ok((is_restored, is_verified))
                }
                .await;
                let recorded = match attempt {
                    Ok((is_restored, is_verified)) => {
                        checked += 1.0;
                        if is_restored {
                            restored += 1.0;
                            record(&mut files, "restored", text("matches_captured_before"))
                        } else if is_verified {
                            verified += 1.0;
                            record(&mut files, "verified", text("matches_captured_after"))
                        } else {
                            uncertain += 1.0;
                            foreign += 1.0;
                            add_reason(&mut reasons, js("current_content_diverged"));
                            record(&mut files, "uncertain", text("current_content_diverged"))
                        }
                    }
                    Err(error) => {
                        uncertain += 1.0;
                        let code =
                            nullish_or(error.get("code"), || text("current_read_unavailable"));
                        add_reason(&mut reasons, to_js_string(&code));
                        record(&mut files, "uncertain", code)
                    }
                };
                if let Err(error) = recorded {
                    return Err(entries.close_throw(error).await);
                }
            }
            let file_count = to_number(&summary.get("fileCount"));
            uncertain += crate::value::js_max(0.0, file_count - examined);
            if uncertain != 0.0 && !uncertain.is_nan() && reasons.is_empty() {
                add_reason(&mut reasons, js("current_evidence_unavailable"));
            }
            let state = if uncertain != 0.0 && !uncertain.is_nan() {
                "uncertain"
            } else if seq(&W::Number(restored), &summary.get("fileCount")) {
                "restored"
            } else {
                "verified"
            };
            reasons.sort_by(|a, b| a.units().cmp(b.units()));
            let current = W::object(vec![
                ("state", text(state)),
                ("verifiedFileCount", W::Number(verified)),
                ("restoredFileCount", W::Number(restored)),
                ("uncertainFileCount", W::Number(uncertain)),
                ("foreignModifiedCount", W::Number(foreign)),
                ("checkedFileCount", W::Number(checked)),
                ("observedAt", W::Number(observed_at)),
                (
                    "reasons",
                    W::Array(reasons.into_iter().map(W::String).collect()),
                ),
            ]);
            Ok(Resolution::Value((
                current,
                files,
                if limit_reached {
                    "current_read_limit"
                } else {
                    "current_evidence_unavailable"
                },
            )))
        })
    }

    /// `hasDirectoryAncestors(directory, file)` without a cache: an async function.
    fn has_directory_ancestors(directory: &str, file: &W) -> Promise<bool, W> {
        let (directory, file) = (directory.to_owned(), file.clone());
        async_fn(async move {
            if !safe_change_path(&file) {
                return Err(failure("unsupported_path", 409.0));
            }
            let joined = odb::join(&[&directory, &to_js_string(&file).to_string_lossy()]);
            let mut parent = odb::dirname(&joined);
            while parent != directory {
                let stat = nfs::lstat(&parent, false)
                    .then(
                        |stat| Ok(Resolution::Value(Some(stat))),
                        |error| {
                            if ["ENOENT", "ENOTDIR"].contains(&code_of(&error).as_str()) {
                                Ok(Resolution::Value(None))
                            } else {
                                Err(error)
                            }
                        },
                    )
                    .await?;
                if let Some(stat) = stat
                    && (!stat.is_directory() || stat.is_symbolic_link())
                {
                    return Ok(Resolution::Value(false));
                }
                parent = odb::dirname(&parent);
            }
            Ok(Resolution::Value(true))
        })
    }

    /// `observeChangeEntry(directory, file, budget)`: an async function.
    fn observe_change_entry(
        directory: &str,
        file: &W,
        budget: Rc<std::cell::Cell<f64>>,
        sha256: bool,
    ) -> WPromise {
        let (directory, file) = (directory.to_owned(), file.clone());
        async_fn(async move {
            if !Self::has_directory_ancestors(&directory, &file).await? {
                return Err(failure("current_path_unavailable", 409.0));
            }
            let target = odb::join(&[&directory, &to_js_string(&file).to_string_lossy()]);
            let before = nfs::lstat(&target, true)
                .then(
                    |stat| Ok(Resolution::Value(Some(stat))),
                    |error| {
                        if ["ENOENT", "ENOTDIR"].contains(&code_of(&error).as_str()) {
                            Ok(Resolution::Value(None))
                        } else {
                            Err(error)
                        }
                    },
                )
                .await?;
            let Some(before) = before else {
                return Ok(Resolution::Value(W::Null));
            };
            let limit = crate::value::js_min(8.0 * 1024.0 * 1024.0, budget.get());
            if (before.big().size as f64) > limit.trunc() {
                return Err(failure("current_read_limit", 409.0));
            }
            let signature = |stat: &nfs::Stats| {
                let big = stat.big();
                format!(
                    "{}:{}:{}:{}:{}:{}",
                    big.dev,
                    big.ino,
                    big.mode,
                    big.size,
                    stat.mtime_ns(),
                    stat.ctime_ns()
                )
            };
            let (data, mode): (Vec<u8>, &str) = if before.is_symbolic_link() {
                (nfs::readlink(&target).await?.into_bytes(), "120000")
            } else if before.is_file() {
                let handle = nfs::open(
                    &target,
                    Flags::Bits(constants::O_RDONLY | constants::O_NOFOLLOW),
                    None,
                )
                .await?;
                let read: Result<Vec<u8>, W> = async {
                    if signature(&before) != signature(&handle.stat(true).await?) {
                        return Err(failure("current_file_changed", 409.0));
                    }
                    let size = usize::try_from(before.big().size).unwrap_or(0);
                    let mut data = Vec::with_capacity(size);
                    while data.len() < size {
                        let offset = i64::try_from(data.len()).unwrap_or(i64::MAX);
                        let read = handle.read(size - data.len(), Some(offset)).await?;
                        if read.bytes_read == 0 {
                            return Err(failure("current_file_changed", 409.0));
                        }
                        data.extend_from_slice(&read.bytes[..read.bytes_read]);
                    }
                    if signature(&before) != signature(&handle.stat(true).await?) {
                        return Err(failure("current_file_changed", 409.0));
                    }
                    Ok(data)
                }
                .await;
                // `finally`
                handle.close().await?;
                let mode = if before.big().mode & 0o111 != 0 {
                    "100755"
                } else {
                    "100644"
                };
                (read?, mode)
            } else {
                return Err(failure("unsupported_file_type", 409.0));
            };
            let after = nfs::lstat(&target, true).await?;
            if signature(&before) != signature(&after) {
                return Err(failure("current_file_changed", 409.0));
            }
            budget.set(budget.get() - data.len() as f64);
            if budget.get() < 0.0 {
                return Err(failure("current_read_limit", 409.0));
            }
            // port: sync call (crypto.createHash(...).update(...).digest(): no I/O)
            let oid = odb::object_id("blob", &data, if sha256 { 64 } else { 40 });
            Ok(Resolution::Value(W::object(vec![
                ("mode", text(mode)),
                ("oid", text(&oid)),
            ])))
        })
    }

    /// `diff({ directory, rootSessionID, revision, file, cursor = null, segment = null })`: an async function.
    fn diff(self: &Rc<Self>, ctx: &Ctx, input: W) -> WPromise {
        let (runtime, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            destructure(&input, "directory")?;
            let (root, revision, file) = (
                input.get("rootSessionID"),
                input.get("revision"),
                input.get("file"),
            );
            let cursor = or_default(input.get("cursor"), W::Null);
            let segment = or_default(input.get("segment"), W::Null);
            let directory = runtime
                .resolve_directory(&ctx, &input.get("directory"))
                .await?;
            let body = {
                let (runtime, ctx, directory) = (runtime.clone(), ctx.clone(), directory.clone());
                Box::new(move || {
                    Ok(Resolution::Promise(async_fn(async move {
                        let repo = runtime.load(&ctx, &directory).await?;
                        let stored = Self::stored_revision(&ctx, &repo, &root, &revision).await?;
                        let mut row = W::Undefined;
                        let rows = agen::for_await(
                            repo.db.list(&ctx, &text(&rows_key(&root, &revision)?)),
                        );
                        while let Some(entry) = rows.next().await? {
                            let path = match prop(&entry, "path") {
                                Ok(path) => path,
                                Err(error) => return Err(rows.close_throw(error).await),
                            };
                            if seq(&path, &file) {
                                row = entry;
                                rows.close().await?;
                                break;
                            }
                        }
                        if !truthy(&row) {
                            return Err(failure("summary_file_not_found", 404.0));
                        }
                        let segmented = seq_str(&row.get("reviewMode"), "segments");
                        let segment_index = if matches!(segment, W::Null) {
                            0.0
                        } else {
                            to_number(&segment)
                        };
                        if (!matches!(segment, W::Null) && !segment_text(&segment))
                            || !is_safe_integer(&W::Number(segment_index))
                            || segment_index < 0.0
                            || (if segmented {
                                segment_index >= to_number(&row.get("segmentCount"))
                            } else {
                                !matches!(segment, W::Null)
                            })
                        {
                            return Err(failure("invalid_change_segment", 400.0));
                        }
                        let selected = if segmented {
                            repo.db
                                .get(
                                    &ctx,
                                    &revision_segment_key(
                                        &root,
                                        &stored.get("segmentRevision"),
                                        &file,
                                        segment_index,
                                    )?,
                                )
                                .await?
                        } else {
                            W::Null
                        };
                        if segmented && !truthy(&selected) {
                            return Err(failure("summary_detail_expired", 410.0));
                        }
                        let mut name = to_js_string(&root);
                        for part in [
                            revision.clone(),
                            file.clone(),
                            if segmented {
                                W::Number(segment_index)
                            } else {
                                text("net")
                            },
                        ] {
                            name.push_units(&[0]);
                            name.push_units(to_js_string(&part).units());
                        }
                        let key = change_key(&name);
                        let mut offset = 0.0;
                        if !matches!(cursor, W::Null) {
                            let matched = match_cursor(&cursor, 16);
                            let Some((head, digits)) = matched.filter(|(head, digits)| {
                                head.to_string_lossy() == key
                                    && is_safe_integer(&W::Number(digits_number(digits)))
                            }) else {
                                return Err(failure("invalid_change_cursor", 400.0));
                            };
                            let _ = head;
                            offset = digits_number(&digits);
                            if offset % (DIFF_BYTES as f64) != 0.0 {
                                return Err(failure("invalid_change_cursor", 400.0));
                            }
                        }
                        let directory_path = odb::join(&[&runtime.storage, &repo.key, "diffs"]);
                        let patch_path = odb::join(&[&directory_path, &format!("{key}.patch")]);
                        nfs::mkdir(
                            &directory_path,
                            MkdirOptions {
                                recursive: true,
                                mode: 0o700,
                            },
                        )
                        .await?;
                        if nfs::access(&patch_path, constants::F_OK).await.is_err() {
                            let temporary = format!("{patch_path}.{}", odb::random_uuid());
                            let written: Result<(), W> = async {
                                let patch_oid = selected.get("patchOID");
                                let args = if truthy(&patch_oid) {
                                    let mut args = Self::git_args(&repo, &["cat-file", "blob"]);
                                    args.push(to_js_string(&patch_oid).to_string_lossy());
                                    args
                                } else {
                                    let mut args = Self::git_args(
                                        &repo,
                                        &[
                                            "--literal-pathspecs",
                                            "diff",
                                            "--no-ext-diff",
                                            "--no-textconv",
                                        ],
                                    );
                                    let side = |name: &str, fallback: &str| {
                                        to_js_string(&nullish_or(selected.get(name), || {
                                            stored.get(fallback)
                                        }))
                                        .to_string_lossy()
                                    };
                                    args.push(side("beforeTree", "before"));
                                    args.push(side("afterTree", "after"));
                                    args.push(String::from("--"));
                                    if truthy(&row.get("oldPath")) {
                                        args.push(
                                            to_js_string(&row.get("oldPath")).to_string_lossy(),
                                        );
                                    }
                                    args.push(to_js_string(&row.get("path")).to_string_lossy());
                                    args
                                };
                                git::git_to_file(
                                    &ctx,
                                    &runtime.storage,
                                    &args,
                                    &temporary,
                                    &GitOptions::default(),
                                )
                                .await?;
                                nfs::rename(&temporary, &patch_path).await?;
                                Ok(())
                            }
                            .await;
                            // `finally`
                            nfs::rm(
                                &temporary,
                                RmOptions {
                                    recursive: false,
                                    force: true,
                                },
                            )
                            .await?;
                            written?;
                        }
                        let handle = nfs::open(&patch_path, Flags::Str("r"), None).await?;
                        let answer: Result<W, W> = async {
                            let size = handle.stat(false).await?.size();
                            if offset > size {
                                return Err(failure("invalid_change_cursor", 400.0));
                            }
                            #[allow(clippy::cast_possible_truncation)]
                            let read = handle.read(DIFF_BYTES + 4, Some(offset as i64)).await?;
                            let bytes = &read.bytes[..read.bytes_read];
                            let bytes_read = read.bytes_read;
                            let mut start = 0;
                            let mut length = DIFF_BYTES.min(bytes_read);
                            while start < bytes_read && bytes[start] & 0xc0 == 0x80 {
                                start += 1;
                            }
                            while length < bytes_read && bytes[length] & 0xc0 == 0x80 {
                                length += 1;
                            }
                            let patch = if start < length {
                                git::utf8_text(&bytes[start..length])
                            } else {
                                JsStr::new()
                            };
                            let page_bytes = DIFF_BYTES as f64;
                            let segment_value = if truthy(&selected) {
                                W::object(vec![
                                    ("sessionID", selected.get("sessionID")),
                                    ("messageID", selected.get("messageID")),
                                    ("callID", selected.get("callID")),
                                    ("source", selected.get("source")),
                                ])
                            } else {
                                W::Null
                            };
                            Ok(W::object(vec![
                                ("rootSessionID", root.clone()),
                                ("revision", revision.clone()),
                                ("path", file.clone()),
                                ("patch", W::String(patch)),
                                ("totalBytes", W::Number(size)),
                                (
                                    "reviewMode",
                                    text(if segmented { "segments" } else { "net" }),
                                ),
                                (
                                    "segmentIndex",
                                    if segmented {
                                        W::Number(segment_index)
                                    } else {
                                        W::Null
                                    },
                                ),
                                (
                                    "segmentCount",
                                    if segmented {
                                        row.get("segmentCount")
                                    } else {
                                        W::Number(0.0)
                                    },
                                ),
                                ("segment", segment_value),
                                ("pageIndex", W::Number(offset / page_bytes)),
                                (
                                    "previousCursor",
                                    if offset > page_bytes {
                                        text(&format!(
                                            "{key}:{}",
                                            number_to_string(offset - page_bytes)
                                        ))
                                    } else {
                                        W::Null
                                    },
                                ),
                                (
                                    "nextCursor",
                                    if offset + (length as f64) < size {
                                        text(&format!(
                                            "{key}:{}",
                                            number_to_string(offset + page_bytes)
                                        ))
                                    } else {
                                        W::Null
                                    },
                                ),
                            ]))
                        }
                        .await;
                        // `finally`
                        handle.close().await?;
                        Ok(Resolution::Value(answer?))
                    })))
                }) as Box<dyn FnOnce() -> Ret>
            };
            Ok(Resolution::Promise(
                runtime.serialize(&ctx, &directory, body),
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_are_classified_as_the_javascript_classifies_them() {
        for (name, expected) in [
            ("read", "read-only"),
            ("Read", "read-only"),
            ("oc_read", "read-only"),
            ("todoWrite", "execution"),
            ("readToolCall", "read-only"),
            ("edit", "file"),
            ("oc-edit", "file"),
            ("multi edit", "file"),
            ("applyPatch", "file"),
            ("write", "file"),
            ("bash", "execution"),
            ("", "execution"),
        ] {
            assert_eq!(classify_tool(&W::string(name)), expected, "{name}");
        }
        assert_eq!(classify_tool(&W::Number(1.0)), "execution");
    }

    #[test]
    fn cursors_and_segments_parse_as_the_javascript_patterns() {
        let key = "a".repeat(64);
        assert!(match_cursor(&W::string(&format!("{key}:0")), 10).is_some());
        assert!(match_cursor(&W::string(&format!("{key}:12345678901")), 10).is_none());
        assert!(match_cursor(&W::string(&format!("{key}:")), 10).is_none());
        assert!(match_cursor(&W::string(&format!("{}:1", "A".repeat(64))), 10).is_none());
        assert!(segment_text(&W::Number(0.0)));
        assert!(segment_text(&W::string("1")));
        assert!(!segment_text(&W::string("01")));
        assert!(!segment_text(&W::string("x")));
        assert!(!segment_text(&W::string("12345678901")));
    }
}
