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

use crate::agen::{self, Abrupt, Co};
use crate::ctx::{Ctx, execution_step, timed_execution_step, type_error};
use crate::git::{self, GitOptions, Input, change_error};
use crate::host;
use crate::js::{Promise, Resolution, async_fn};
use crate::lock::{LockOptions, with_cross_process_file_lock};
use crate::node::fs::{self as nfs, Flags, MkdirOptions, RmOptions, constants};
use crate::node::{code_of, odb};
use crate::store::{ChangeStore, StoreOptions, Values, change_key, open_change_store};
use crate::value::{Obj, W, is_safe_integer, own_entries, to_js_string, to_number, truthy};
use crate::{Ret, WPromise};

/// `DIFF_BYTES`.
const DIFF_BYTES: usize = 64 * 1024;
/// The change lock's `timeoutMs`.
const LOCK_TIMEOUT_MS: f64 = 60_000.0;
/// V1's record guard.
const LEGACY_LIMIT: f64 = 16.0 * 1024.0 * 1024.0;
/// `makeChangeTree`'s `update-index` timeout without a deadline.
const TREE_TIMEOUT_MS: f64 = 120_000.0;

/// The methods this package ports.
pub const PORTED: [&str; 6] = [
    "registerSession",
    "findCall",
    "historyState",
    "unresolvedHistory",
    "summaryPage",
    "diff",
];

/// `SESSION_CHANGE_READ_ONLY_TOOLS` of `session-changes-tools.js` (with
/// `REVIEWED_READ_ONLY_TOOLS` of `session-tool-effects.js`), in its order.
const READ_ONLY_TOOLS: [&str; 24] = [
    "read",
    "oc_read",
    "glob",
    "oc_glob",
    "grep",
    "oc_grep",
    "list",
    "ls",
    "oc_ls",
    "stat",
    "oc_stat",
    "webfetch",
    "websearch",
    "todowrite",
    "todoread",
    "question",
    "skill",
    "task",
    "devryan_task",
    "council_session",
    "devryan_document",
    "devryan_plan_read",
    "ctx_search",
    "ctx_stats",
];
/// `FILE_TOOLS`.
const FILE_TOOLS: [&str; 8] = [
    "edit",
    "write",
    "apply_patch",
    "multiedit",
    "create",
    "file_write",
    "str_replace",
    "str_replace_based_edit_tool",
];
/// `ALIASES`.
const ALIASES: [(&str, &str); 13] = [
    ("multi_edit", "multiedit"),
    ("oc_edit", "edit"),
    ("oc_write", "write"),
    ("oc_apply_patch", "apply_patch"),
    ("oc_multiedit", "multiedit"),
    ("edit_file", "edit"),
    ("file_edit", "edit"),
    ("write_file", "write"),
    ("create_file", "create"),
    ("applypatch", "apply_patch"),
    ("patch", "apply_patch"),
    ("apply_diff", "apply_patch"),
    ("file_patch", "apply_patch"),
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
fn prop(value: &W, key: &str) -> Result<W, W> {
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
fn member(value: &W, key: &str) -> W {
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
fn seq(a: &W, b: &W) -> bool {
    match (a, b) {
        (W::Undefined, W::Undefined) | (W::Null, W::Null) => true,
        (W::Bool(a), W::Bool(b)) => a == b,
        (W::Number(a), W::Number(b)) => a == b,
        (W::String(a), W::String(b)) => a == b,
        _ => false,
    }
}

fn seq_str(value: &W, expected: &str) -> bool {
    matches!(value, W::String(text) if crate::value::units_are(text.units(), expected))
}

/// `a ?? b`.
fn nullish_or(value: W, other: impl FnOnce() -> W) -> W {
    match value {
        W::Undefined | W::Null => other(),
        value => value,
    }
}

/// How Node's argument errors show a value (`Received …`).
fn received(value: &W) -> String {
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

fn invalid_arg_type(message: String) -> W {
    let mut error = crate::value::JsError::new("TypeError", &message);
    error.set_field("code", text("ERR_INVALID_ARG_TYPE"));
    W::Error(Rc::new(error))
}

/// `hash(value)` (`changeKey`): a string or bytes, anything else refused as
/// `hash.update` refuses it.
fn hash(value: &W) -> Result<String, W> {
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
fn pair_hash(a: &W, b: &W) -> String {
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
fn equal_entry(a: &W, b: &W) -> bool {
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
fn for_of(value: &W) -> Result<Vec<W>, W> {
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
fn spread(value: &W) -> Obj {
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

fn put(value: &W, key: &str, entry: W) -> W {
    let mut object = spread(value);
    object.put(key, entry);
    W::Object(object)
}

/// `value.trim()`.
fn trim(value: &JsStr) -> JsStr {
    crate::store::trim(value)
}

/// `safeChangePath(value)`.
fn safe_change_path(value: &W) -> bool {
    matches!(value, W::String(text) if ledger_core::paths::safe_change_path(text.units()))
}

/// `normalizeSessionChangeTool(value)`.
fn normalize_tool(value: &W) -> String {
    let W::String(value) = value else {
        return String::new();
    };
    let source: Vec<char> = value.to_string_lossy().chars().collect();
    // `.replace(/([a-z0-9])([A-Z])/g, '$1_$2')`: matches do not overlap.
    let mut split = String::new();
    let mut index = 0;
    while index < source.len() {
        let current = source[index];
        if (current.is_ascii_lowercase() || current.is_ascii_digit())
            && source.get(index + 1).is_some_and(char::is_ascii_uppercase)
        {
            split.push(current);
            split.push('_');
            split.push(source[index + 1]);
            index += 2;
            continue;
        }
        split.push(current);
        index += 1;
    }
    // `.replace(/[-\s]+/g, '_')`.
    let mut joined = String::new();
    let mut run = false;
    for character in split.chars() {
        if character == '-' || js_space(character) {
            if !run {
                joined.push('_');
            }
            run = true;
        } else {
            joined.push(character);
            run = false;
        }
    }
    let lower = joined.to_lowercase();
    // `.replace(/_?tool_?call$/, '')`.
    let name = ["_tool_call", "tool_call", "_toolcall", "toolcall"]
        .iter()
        .find_map(|suffix| lower.strip_suffix(suffix))
        .map_or(lower.clone(), str::to_owned);
    ALIASES
        .iter()
        .find(|(alias, _)| *alias == name)
        .map_or(name.clone(), |(_, target)| (*target).to_owned())
}

/// JavaScript's `\s`.
fn js_space(character: char) -> bool {
    matches!(
        character,
        '\t' | '\n' | '\u{0b}' | '\u{0c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `classifySessionChangeTool(value)`.
pub fn classify_tool(value: &W) -> &'static str {
    let name = normalize_tool(value);
    if READ_ONLY_TOOLS.contains(&name.as_str()) {
        return "read-only";
    }
    if FILE_TOOLS.contains(&name.as_str()) {
        "file"
    } else {
        "execution"
    }
}

/// `/^[a-f0-9]{n}$/.test(value)` of a string value.
fn lower_hex(value: &W, length: usize) -> bool {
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

// --- the runtime ----------------------------------------------------------------

/// `repo`: `{ key, directory, storage, gitDir, run, db }`.
#[derive(Clone)]
struct Repo {
    key: String,
    directory: String,
    git_dir: String,
    db: ChangeStore,
}

/// The runtime one `changes.open` builds (`createSessionChangeRuntime(options)`).
pub struct ChangeRuntime {
    storage: String,
    /// `tails`: a directory's queue.
    tails: RefCell<Vec<(String, WPromise)>>,
    /// `active` and `nativeActive`: the call ids being captured. Nothing of
    /// this package adds one; `load` and `historyState` read and clear them.
    active: RefCell<Vec<(String, String)>>,
    native_active: RefCell<HashSet<String>>,
}

impl ChangeRuntime {
    /// `createSessionChangeRuntime(options)`: `options.directory` resolved.
    pub fn new(options: &W) -> Rc<ChangeRuntime> {
        let directory = to_js_string(&options.get("directory")).to_string_lossy();
        Rc::new(ChangeRuntime {
            storage: odb::resolve(".", &directory),
            tails: RefCell::new(Vec::new()),
            active: RefCell::new(Vec::new()),
            native_active: RefCell::new(HashSet::new()),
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

    /// `repo.run(args, extra)`: Git in the storage directory on the store.
    fn run(&self, ctx: &Ctx, repo: &Repo, args: Vec<String>, options: &GitOptions) -> WPromise {
        let mut full = vec![String::from("--git-dir"), repo.git_dir.clone()];
        full.extend(args);
        git::git(ctx, &self.storage, &full, options)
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

    /// `withChangeIndex(repo, fn)` around `makeChangeTree`'s body: a
    /// temporary index beside the store's repository.
    fn make_tree(self: &Rc<Self>, ctx: &Ctx, repo: &Repo, files: Vec<W>) -> WPromise {
        let (runtime, ctx, repo) = (self.clone(), ctx.clone(), repo.clone());
        async_fn(async move {
            let index = odb::join(&[
                &odb::dirname(&repo.git_dir),
                &format!("{}.index", odb::random_uuid()),
            ]);
            let env = vec![
                (String::from("GIT_INDEX_FILE"), Some(index.clone())),
                (String::from("GIT_WORK_TREE"), Some(repo.directory.clone())),
            ];
            let body: Result<W, W> = async {
                runtime
                    .run(
                        &ctx,
                        &repo,
                        strings(&["read-tree", "--empty"]),
                        &GitOptions {
                            env: env.clone(),
                            ..GitOptions::default()
                        },
                    )
                    .await?;
                let input = agen::async_gen(move |co: Co<W, W>| async move {
                    let rows = agen::for_await(agen::from_sync(agen::array(
                        files.into_iter().map(Resolution::Value).collect(),
                    )));
                    while let Some(row) = rows.next().await? {
                        let (file, entry) = match &row {
                            W::Array(items) => (
                                items.first().cloned().unwrap_or(W::Undefined),
                                items.get(1).cloned().unwrap_or(W::Undefined),
                            ),
                            _ => (W::Undefined, W::Undefined),
                        };
                        if !safe_change_path(&file) {
                            return Err(rows
                                .close_throw(failure("unsupported_path", 409.0))
                                .await
                                .into());
                        }
                        if truthy(&entry) {
                            let mut line = to_js_string(&entry.get("mode"));
                            line.push_str(" ");
                            line.push_units(to_js_string(&entry.get("oid")).units());
                            line.push_str("\t");
                            line.push_units(to_js_string(&file).units());
                            line.push_units(&[0]);
                            let step: Result<(), Abrupt<W, W>> = async {
                                co.yield_(Resolution::Value(W::String(line))).await?;
                                Ok(())
                            }
                            .await;
                            if let Err(abrupt) = step {
                                return Err(rows.exit(abrupt).await);
                            }
                        }
                    }
                    Ok(())
                });
                runtime
                    .run(
                        &ctx,
                        &repo,
                        strings(&["update-index", "-z", "--index-info"]),
                        &GitOptions {
                            env: env.clone(),
                            input: Input::Rows(input),
                            timeout_ms: Some(TREE_TIMEOUT_MS),
                            ..GitOptions::default()
                        },
                    )
                    .await?;
                let written = runtime
                    .run(
                        &ctx,
                        &repo,
                        strings(&["write-tree"]),
                        &GitOptions {
                            env: env.clone(),
                            ..GitOptions::default()
                        },
                    )
                    .await?;
                let bytes = match written {
                    W::Bytes(bytes) => bytes,
                    _ => Rc::new(Vec::new()),
                };
                let tree = trim(&git::utf8_text(&bytes)).to_string_lossy();
                // `retainTree(repo, tree)`: the empty tree is pinned like any
                // other, without its object (D13).
                runtime
                    .run(
                        &ctx,
                        &repo,
                        vec![
                            String::from("update-ref"),
                            format!("refs/devryan/trees/{tree}"),
                            tree.clone(),
                        ],
                        &GitOptions::default(),
                    )
                    .await?;
                Ok(text(&tree))
            }
            .await;
            // `finally`
            nfs::rm(
                &index,
                RmOptions {
                    recursive: false,
                    force: true,
                },
            )
            .await?;
            nfs::rm(
                &format!("{index}.lock"),
                RmOptions {
                    recursive: false,
                    force: true,
                },
            )
            .await?;
            Ok(Resolution::Value(body?))
        })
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
