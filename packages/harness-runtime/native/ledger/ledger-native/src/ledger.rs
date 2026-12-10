//! The ledger runtime of `lib/session-mutations.js` (`createSessionMutationRuntime`)
//! as far as plan packages L3e and L3f go: a ledger opened as the JavaScript
//! opens it, its read-only methods answered as the JavaScript answers them,
//! and its maintenance run as the JavaScript runs it.
//!
//! - `resolveRepository` (the project's top level by `git rev-parse
//!   --show-toplevel`, cached per logical directory while its `.git` entry
//!   keeps its identity), `rootFor`;
//! - `locked`: the per-directory in-process queue (`queues`, `queueMeters`,
//!   `queuedCalls`, the `queue_wait` phase), the cross-process owner lock
//!   (`lock.rs`), the ledger root made, `git init --bare` when `HEAD` is
//!   absent, the store opened (`ledger_open`), `meta.json` read and written
//!   only where the JavaScript writes it, recovery of a pending
//!   materialization (`ledger_recovery`), the transaction, the commit
//!   (`ledger_commit`), the first commit's loose-object check, and the lock
//!   timing observer;
//! - `readLedgerSnapshot`, `readSnapshot`, `snapshotOrLocked`: the lock-free
//!   read of the last committed tree, falling back to the lock;
//! - the read-only methods (`projectDirectories`, `projectDirectory`,
//!   `activeLeases`, `pendingCleanup`, `executionOutcomes`,
//!   `pendingTransactions`, `nativeAdmissionState`, `nativeRemovals`,
//!   `nativeRemoval`, `nativeContinuations`, `nativeShellContinuations`,
//!   `nativeExecutionContinuations`, `nativeTransactionHolds`,
//!   `nativeRetentionHolds`, `nativeShellJob`, `pendingPromptBoundary`,
//!   `leaseForCall`, `viewFreshness`, `capturedSessionState`,
//!   `executionReceipt` with its byte streams) and `drain`, each behind the
//!   runtime's lock-operation label.
//!
//! - ledger maintenance (plan package L3f, `maintenance.rs`): the seam
//!   method `maintainLedger`, `maintainLedger(root)` with the baseline and
//!   ancestry compactions, `git repack` and `git prune`, reached also from
//!   the first commit's loose-object check and past `maintenance.commits`
//!   commits, and `putBytes` with `writeFileAtomic` (`atomic_file.rs`).
//!
//! - the revert, redo and file-restore transactions (plan package L3h,
//!   first part, `transactions.rs`): `prepareRevert`, `settleRevert`,
//!   `prepareRedo`, `prepareFileRestore`, `transaction` and
//!   `updateTransaction`.
//!
//! - the native admission, removal, continuation and shell families and the
//!   direct receipts (plan package L3h, second part, `natives.rs`):
//!   `assertAdmission`, `registerNativeSession`, `holdNativeAdmission`,
//!   `releaseNativeAdmission`, `recoverNativeTransientHolds`, the removal
//!   methods, `deferNativeContinuation`, `acknowledgeNativeContinuation`,
//!   `bindNativeShellJob`, `bindNativeShellNotification`,
//!   `acknowledgeNativeShellCompletion`, `admitDirect` and `finishDirect`.
//!
//! Every method of the seam is ported; a method name the seam does not
//! know is refused with `mutation_method_unimplemented`, as the unported
//! runtime refuses it.
//!
//! One JavaScript async function is one `async_fn`, one `await` one
//! `.await`, a promise returned from an async function is returned
//! (`Resolution::Promise`, followed two jobs later), and every combinator
//! (`then`, `catch`, `finally`, `allSettled`) is the same combinator. The
//! execution context (an `AsyncLocalStorage` in JavaScript) is passed as
//! `ctx` with the store the JavaScript would read at that point; the cause
//! of observer payloads is read from the frame where the JavaScript reads
//! `activeCall`. The audit table, JavaScript line to Rust line, is in the
//! L3e report.
#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ledger_core::js::{JsStr, number_to_string};

use crate::agen::{self, Abrupt, Co};
use crate::ctx::{
    Ctx, Meter, check_execution_admission, execution_diagnostic, execution_phase,
    execution_progress, execution_progress_meter, execution_reporting, execution_signal,
    execution_step, quiet_execution_phase, quiet_execution_phase_of, type_error,
    wait_for_execution_queue, with_execution_meter, without_execution_deadline,
};
use crate::git::{self, GitOptions, change_error};
use crate::host;
use crate::iopool::{with_execution_io, with_execution_io_of};
use crate::js::{self, Promise, Resolution, async_fn};
use crate::lock::{LockOptions, with_cross_process_file_lock};
use crate::node::fs::{self as nfs, MkdirOptions, RmOptions, constants};
use crate::node::stream::{ReadStreamOptions, create_read_stream};
use crate::node::{code_of, odb};
use crate::objects::{self, bytes_for, copy_mutation_object, inspect_mutation_file};
use crate::runtime::{Observers, Runtime, Scope, check_runtime_options, unimplemented_error};
use crate::store::{ChangeStore, StoreOptions, change_key, open_change_store};
use crate::value::{
    Key, Obj, W, is_safe_integer, js_max, own_entries, to_js_string, to_number, truthy,
};
use crate::{Ret, WPromise};

/// `LOCK_TIMING_SLOW_MS`.
const LOCK_TIMING_SLOW_MS: f64 = 250.0;
/// The owner lock's `timeoutMs`.
const OWNER_LOCK_TIMEOUT_MS: f64 = 30_000.0;
/// `LEDGER_MAINTENANCE.looseObjects`, `.packs`, `.commits` and `.pruneExpiry`.
const DEFAULT_LOOSE_OBJECTS: f64 = 1_000.0;
const DEFAULT_PACKS: f64 = 12.0;
const DEFAULT_COMMITS: f64 = 64.0;
const DEFAULT_PRUNE_EXPIRY: &str = "2.hours.ago";
/// `quietExecutionPhase`'s default `slowMs`.
const QUIET_SLOW_MS: f64 = 250.0;
/// Repositories the resolver remembers.
const REPOSITORY_CACHE: usize = 256;

#[path = "maintenance.rs"]
mod maintenance;
#[path = "observe.rs"]
mod observe;

/// The lease, view and publication methods (plan package L3g).
const LEASE_METHODS: [&str; 12] = [
    "registerPrompt",
    "reservePromptBoundary",
    "registerChild",
    "reserve",
    "prepare",
    "begin",
    "claimLease",
    "aliasCalls",
    "cancelLease",
    "cancelUnstartedCall",
    "finish",
    "cleanupLease",
];

/// The revert, redo and file-restore transactions (plan package L3h, first part).
const TRANSACTION_METHODS: [&str; 6] = [
    "prepareRevert",
    "settleRevert",
    "prepareRedo",
    "prepareFileRestore",
    "transaction",
    "updateTransaction",
];

/// The native admission, removal, continuation and shell families and the
/// direct receipts (plan package L3h, second part).
const NATIVE_METHODS: [&str; 20] = [
    "assertAdmission",
    "registerNativeSession",
    "holdNativeAdmission",
    "releaseNativeAdmission",
    "recoverNativeTransientHolds",
    "beginNativeRemoval",
    "recoverNativeRemovalOwnership",
    "abandonQuietNativeRemoval",
    "commitNativeRemoval",
    "prepareNativeRemovalMembers",
    "stageNativeRemovalMember",
    "acknowledgeNativeRemoval",
    "completeNativeRemoval",
    "deferNativeContinuation",
    "acknowledgeNativeContinuation",
    "bindNativeShellJob",
    "bindNativeShellNotification",
    "acknowledgeNativeShellCompletion",
    "admitDirect",
    "finishDirect",
];

/// The methods ported (the read-only methods of L3e, the families of L3f,
/// the lease methods of L3g, the transactions of L3h and its native
/// families and direct receipts): every method of the seam, in no
/// particular order.
pub const PORTED: [&str; 64] = [
    "projectDirectories",
    "projectDirectory",
    "activeLeases",
    "pendingCleanup",
    "executionOutcomes",
    "pendingTransactions",
    "nativeAdmissionState",
    "nativeRemovals",
    "nativeRemoval",
    "nativeContinuations",
    "nativeShellContinuations",
    "nativeExecutionContinuations",
    "nativeTransactionHolds",
    "nativeRetentionHolds",
    "nativeShellJob",
    "pendingPromptBoundary",
    "leaseForCall",
    "viewFreshness",
    "capturedSessionState",
    "executionReceipt",
    "drain",
    "maintainLedger",
    "warm",
    "prewarmView",
    "restoreForeign",
    "previewFileRestore",
    "registerPrompt",
    "reservePromptBoundary",
    "registerChild",
    "reserve",
    "prepare",
    "begin",
    "claimLease",
    "aliasCalls",
    "cancelLease",
    "cancelUnstartedCall",
    "finish",
    "cleanupLease",
    "prepareRevert",
    "settleRevert",
    "prepareRedo",
    "prepareFileRestore",
    "transaction",
    "updateTransaction",
    "assertAdmission",
    "registerNativeSession",
    "holdNativeAdmission",
    "releaseNativeAdmission",
    "recoverNativeTransientHolds",
    "beginNativeRemoval",
    "recoverNativeRemovalOwnership",
    "abandonQuietNativeRemoval",
    "commitNativeRemoval",
    "prepareNativeRemovalMembers",
    "stageNativeRemovalMember",
    "acknowledgeNativeRemoval",
    "completeNativeRemoval",
    "deferNativeContinuation",
    "acknowledgeNativeContinuation",
    "bindNativeShellJob",
    "bindNativeShellNotification",
    "acknowledgeNativeShellCompletion",
    "admitDirect",
    "finishDirect",
];

// --- JavaScript semantics the methods lean on ------------------------------

fn js(text: &str) -> JsStr {
    crate::value::js_str(text)
}

fn text(value: &str) -> W {
    W::string(value)
}

/// `value.key` where `value` may be `null` or `undefined` (a TypeError
/// there, as V8 words it); `value?.key` is `W::get`.
fn prop(value: &W, key: &str) -> Result<W, W> {
    match value {
        W::Undefined => Err(type_error(&format!(
            "Cannot read properties of undefined (reading '{key}')"
        ))),
        W::Null => Err(type_error(&format!(
            "Cannot read properties of null (reading '{key}')"
        ))),
        other => Ok(other.get(key)),
    }
}

/// `a === b` for the values the records hold (objects and arrays are
/// distinct values: never equal).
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

/// SameValueZero (`Array.prototype.includes`).
fn same_value_zero(a: &W, b: &W) -> bool {
    match (a, b) {
        (W::Number(a), W::Number(b)) if a.is_nan() && b.is_nan() => true,
        _ => seq(a, b),
    }
}

/// `validID(id)`.
fn valid_id(id: &W) -> bool {
    match id {
        W::String(text) => !text.is_empty() && text.len() <= 1024 && !text.units().contains(&0),
        _ => false,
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

/// `key(kind, id)`: `${kind}/${changeKey(id)}.json`; `changeKey` hashes a
/// string or bytes and refuses anything else as `hash.update` does.
fn key(kind: &str, id: &W) -> Result<W, W> {
    let digest = match id {
        W::String(id) => change_key(id),
        W::Bytes(bytes) => odb::sha256_hex(bytes),
        other => {
            return Err(invalid_arg_type(format!(
                "The \"data\" argument must be of type string or an instance of Buffer, TypedArray, or DataView. {}",
                received(other)
            )));
        }
    };
    Ok(text(&format!("{kind}/{digest}.json")))
}

/// `` `${a}\0${b}` ``.
fn pair(a: &W, b: &W) -> W {
    let mut out = to_js_string(a);
    out.push_units(&[0]);
    out.push_units(to_js_string(b).units());
    W::String(out)
}

/// A path argument of `path.join` or `path.isAbsolute`.
fn path_arg(value: &W) -> Result<String, W> {
    match value {
        W::String(text) => Ok(text.to_string_lossy()),
        other => Err(invalid_arg_type(format!(
            "The \"path\" argument must be of type string. {}",
            received(other)
        ))),
    }
}

/// `for (const x of value)`: the elements of an array, the characters
/// (code points) of a string; anything else throws as V8 does.
fn for_of(value: &W) -> Result<Vec<W>, W> {
    match value {
        W::Array(items) => Ok(items.clone()),
        W::String(text) => Ok(code_points(text)),
        W::Undefined | W::Null | W::Object(_) | W::Error(_) => Err(type_error(
            "object is not iterable (cannot read property Symbol(Symbol.iterator))",
        )),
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

/// `[...(value ?? [])]` (an array spread of that expression).
fn spread_array(value: &W) -> Result<Vec<W>, W> {
    match value {
        W::Array(items) => Ok(items.clone()),
        W::String(text) => Ok(code_points(text)),
        _ => Err(type_error("((intermediate value) ?? []) is not iterable")),
    }
}

fn code_points(text: &JsStr) -> Vec<W> {
    let units = text.units();
    let mut out = Vec::new();
    let mut index = 0;
    while index < units.len() {
        let high = units[index];
        let width = if (0xd800..0xdc00).contains(&high)
            && units
                .get(index + 1)
                .is_some_and(|low| (0xdc00..0xe000).contains(low))
        {
            2
        } else {
            1
        };
        out.push(W::String(JsStr::from_units(
            units[index..index + width].to_vec(),
        )));
        index += width;
    }
    out
}

/// `list.includes(item)`, where `what` names `list` in V8's message.
fn includes(list: &W, item: &W, what: &str) -> Result<bool, W> {
    match list {
        W::Array(items) => Ok(items.iter().any(|entry| same_value_zero(entry, item))),
        W::String(haystack) => {
            let needle = to_js_string(item);
            let (hay, nee) = (haystack.units(), needle.units());
            Ok(nee.is_empty() || hay.windows(nee.len()).any(|window| window == nee))
        }
        W::Undefined | W::Null => Err(prop(list, "includes").err().unwrap_or(W::Undefined)),
        _ => Err(type_error(&format!("{what}.includes is not a function"))),
    }
}

/// `value.startsWith(prefix)`, where `what` names `value` in V8's message.
fn starts_with(value: &W, prefix: &str, what: &str) -> Result<bool, W> {
    match value {
        W::String(text) => Ok(text.units().starts_with(js(prefix).units())),
        W::Undefined | W::Null => Err(prop(value, "startsWith").err().unwrap_or(W::Undefined)),
        _ => Err(type_error(&format!("{what}.startsWith is not a function"))),
    }
}

/// `{ ...value }` into `object` (own enumerable properties; `null` and
/// `undefined` add nothing).
fn spread_into(object: &mut Obj, value: &W) {
    for (name, entry) in own_entries(value) {
        object.set(name, entry);
    }
}

/// `['a', 'b'].includes(value)` of literal strings.
fn one_of(value: &W, options: &[&str]) -> bool {
    options.iter().any(|option| seq_str(value, option))
}

/// `JSON.stringify(value)` (`None` for `undefined`); a record nested past
/// the JSON writer's depth is refused as the store refuses it.
fn stringify(value: &W) -> Result<Option<JsStr>, W> {
    crate::store::stringify(value)
}

/// `path.relative(from, to)` (posix) of two absolute paths.
pub(crate) fn relative(from: &str, to: &str) -> String {
    if from == to {
        return String::new();
    }
    let (from, to) = (odb::resolve("/", from), odb::resolve("/", to));
    if from == to {
        return String::new();
    }
    let (from, to) = (from.as_bytes(), to.as_bytes());
    let (from_start, to_start) = (1usize, 1usize);
    let from_end = from.len();
    let from_len = from_end - from_start;
    let to_len = to.len() - to_start;
    let length = from_len.min(to_len);
    let mut last_common_sep: isize = -1;
    let mut index = 0usize;
    while index < length {
        let code = from[from_start + index];
        if code != to[to_start + index] {
            break;
        } else if code == b'/' {
            last_common_sep = index as isize;
        }
        index += 1;
    }
    if index == length {
        if to_len > length {
            if to[to_start + index] == b'/' {
                return String::from_utf8_lossy(&to[to_start + index + 1..]).into_owned();
            }
            if index == 0 {
                return String::from_utf8_lossy(&to[to_start + index..]).into_owned();
            }
        } else if from_len > length {
            if from[from_start + index] == b'/' {
                last_common_sep = index as isize;
            } else if index == 0 {
                last_common_sep = 0;
            }
        }
    }
    let mut out = String::new();
    let mut at = (from_start as isize + last_common_sep + 1) as usize;
    while at <= from_end {
        if at == from_end || from[at] == b'/' {
            out.push_str(if out.is_empty() { ".." } else { "/.." });
        }
        at += 1;
    }
    let rest = (to_start as isize + last_common_sep) as usize;
    format!("{out}{}", String::from_utf8_lossy(&to[rest..]))
}

/// The properties `equal` and `permissions` read of an entry, in one pass:
/// `hash`, `mode`, `deleted` and `permissions`, each what `get` reads (the
/// first property of that name), borrowed where a plain object holds it.
/// These reads only compare.
struct EntryReads<'a>([std::borrow::Cow<'a, W>; 4]);

const ENTRY_READS: [&str; 4] = ["hash", "mode", "deleted", "permissions"];

/// An ASCII name's UTF-16, as a constant.
const fn ascii_units<const N: usize>(name: &str) -> [u16; N] {
    let bytes = name.as_bytes();
    let mut units = [0u16; N];
    let mut at = 0;
    while at < N {
        units[at] = bytes[at] as u16;
        at += 1;
    }
    units
}

const HASH: [u16; 4] = ascii_units("hash");
const MODE: [u16; 4] = ascii_units("mode");
const DELETED: [u16; 7] = ascii_units("deleted");
const PERMISSIONS: [u16; 11] = ascii_units("permissions");

fn entry_reads(entry: &W) -> EntryReads<'_> {
    use std::borrow::Cow;
    match entry {
        W::Object(object) => {
            let mut found: [Option<&W>; 4] = [None; 4];
            for (key, value) in object.iter() {
                // The names' UTF-16, compared whole (`JsStr == str`).
                let slot = match key.units() {
                    units if units == HASH => 0,
                    units if units == MODE => 1,
                    units if units == DELETED => 2,
                    units if units == PERMISSIONS => 3,
                    _ => continue,
                };
                if found[slot].is_none() {
                    found[slot] = Some(value);
                }
            }
            EntryReads(found.map(|value| Cow::Borrowed(value.unwrap_or(crate::value::UNDEFINED))))
        }
        other => EntryReads(ENTRY_READS.map(|name| Cow::Owned(other.get(name)))),
    }
}

/// `permissions(entry)`; `None` is `null`.
fn permissions(entry: &W) -> Option<W> {
    permissions_of(entry, &entry_reads(entry))
}

/// `permissions(entry)` of the reads made of it.
fn permissions_of(entry: &W, reads: &EntryReads<'_>) -> Option<W> {
    let [_, mode, deleted, permissions] = &reads.0;
    if !truthy(entry) || truthy(deleted) || seq_str(mode, "120000") {
        return None;
    }
    match permissions.as_ref() {
        W::Undefined | W::Null => Some(W::Number(if seq_str(mode, "100755") {
            f64::from(0o755u32)
        } else {
            f64::from(0o644u32)
        })),
        other => Some(other.clone()),
    }
}

/// `equal(a, b)`.
fn equal(a: &W, b: &W) -> bool {
    // `value ?? null`.
    fn or_null(value: &W) -> &W {
        if value.is_undefined() {
            &W::Null
        } else {
            value
        }
    }
    let (of_a, of_b) = (entry_reads(a), entry_reads(b));
    seq(or_null(&of_a.0[0]), or_null(&of_b.0[0]))
        && seq(or_null(&of_a.0[1]), or_null(&of_b.0[1]))
        && match (permissions_of(a, &of_a), permissions_of(b, &of_b)) {
            (None, None) => true,
            (Some(x), Some(y)) => seq(&x, &y),
            _ => false,
        }
}

fn object(entries: Vec<(&str, W)>) -> W {
    W::object(entries)
}

/// `await assertCurrent?.()` with no guard: `await undefined`.
// port: inline await (one JavaScript `await` of `undefined`)
async fn await_undefined() -> Result<(), W> {
    js::value::<W, W>(W::Undefined).await.map(|_| ())
}

/// `await action()`: what it returns awaited, what it throws at once.
// port: inline await (one JavaScript `await` of a call that may throw first)
async fn await_call(called: Ret) -> Result<W, W> {
    match called {
        Ok(resolution) => Promise::resolve(resolution).await,
        Err(reason) => Err(reason),
    }
}

/// The cause of the work in progress (`activeCall.getStore()`).
fn here() -> Scope {
    Scope {
        cause: crate::proto::frame_cause(),
    }
}

// --- the runtime's state ----------------------------------------------------

/// An insertion-ordered map (a JavaScript `Map` of string keys).
struct Ordered<V>(Vec<(String, V)>);

impl<V: Clone> Ordered<V> {
    fn new() -> Ordered<V> {
        Ordered(Vec::new())
    }

    fn get(&self, key: &str) -> Option<V> {
        self.0
            .iter()
            .find(|(existing, _)| existing == key)
            .map(|(_, value)| value.clone())
    }

    /// `map.set(key, value)`: a known key keeps its place.
    fn set(&mut self, key: &str, value: V) {
        match self.0.iter_mut().find(|(existing, _)| existing == key) {
            Some(slot) => slot.1 = value,
            None => self.0.push((key.to_owned(), value)),
        }
    }

    fn delete(&mut self, key: &str) {
        self.0.retain(|(existing, _)| existing != key);
    }

    fn values(&self) -> Vec<V> {
        self.0.iter().map(|(_, value)| value.clone()).collect()
    }
}

/// `repositories`' entries: `{ directory, marker }`.
#[derive(Clone)]
struct Cached {
    directory: String,
    marker: String,
}

/// One ledger's maintenance state: `{ commits, running, check }`.
#[derive(Default)]
struct Maintenance {
    commits: Cell<f64>,
    running: RefCell<Option<WPromise>>,
    check: RefCell<Option<WPromise>>,
}

/// The lock-operation label (`lockOperation`'s store):
/// `{ operation, sessionID }`.
#[derive(Clone, Default)]
pub struct Label {
    operation: JsStr,
    session_id: W,
}

/// `{ logicalDirectory, directory, vcs }`.
#[derive(Clone)]
struct Resolved {
    logical_directory: String,
    directory: String,
    vcs: bool,
}

/// `repo`: `{ directory, logicalDirectory, root, gitDir, db, meta, vcs, snapshot? }`.
#[derive(Clone)]
pub struct Repo {
    directory: String,
    logical_directory: String,
    root: String,
    db: ChangeStore,
    meta: Rc<RefCell<W>>,
    snapshot: bool,
    vcs: bool,
}

impl Repo {
    fn objects(&self) -> objects::Repo {
        objects::Repo {
            root: self.root.clone(),
            directory: self.directory.clone(),
        }
    }

    fn get(&self, ctx: &Ctx, key: W) -> WPromise {
        self.db.get(ctx, &key)
    }
}

/// A transaction body: `fn(repo)`, called with `null` where the ledger is
/// absent (`requireExisting`).
type Body = Rc<dyn Fn(&Ctx, Option<Repo>) -> Ret>;

/// `assertCurrent`: a function called before the transaction, after
/// recovery, after the transaction and by the commit (`await
/// assertCurrent?.()`); what it throws fails the call.
type AssertCurrent = crate::store::Guard;

/// `locked`'s options this package passes.
#[derive(Clone, Default)]
struct LockedOptions {
    require_existing: bool,
    /// `operation` (`explicitOperation`): the lock timing's operation in
    /// place of the label's.
    operation: Option<JsStr>,
    assert_current: Option<AssertCurrent>,
    snapshot_miss: Option<&'static str>,
}

/// `await assertCurrent?.()`: `await undefined` without a guard; with one,
/// what it throws at once, else its value awaited.
// port: inline await (one JavaScript `await` of an optional call)
async fn await_assert_current(guard: &Option<AssertCurrent>) -> Result<(), W> {
    match guard {
        None => await_undefined().await,
        Some(guard) => await_call(guard()).await.map(|_| ()),
    }
}

/// `{ value }` or `{ miss }` of a snapshot read.
#[derive(Clone)]
enum Snapshot {
    Value(W),
    Miss(&'static str),
}

/// The lock timing: `{ operation, sessionID?, snapshotMiss?, queueMs,
/// waitMs, holdMs, wrote, failed }`.
#[derive(Default)]
struct Timing {
    /// The lock-operation label the call runs under (the frame's).
    label: Label,
    /// The call's `assertCurrent`, carried to the transaction with the timing.
    assert_current: Option<AssertCurrent>,
    operation: JsStr,
    session_id: Option<W>,
    snapshot_miss: Option<&'static str>,
    queue_ms: f64,
    wait_ms: f64,
    hold_ms: f64,
    wrote: bool,
    failed: bool,
}

impl Timing {
    fn value(&self) -> W {
        let mut out = Obj::new();
        out.put("operation", W::String(self.operation.clone()));
        if let Some(session) = &self.session_id {
            out.put("sessionID", session.clone());
        }
        if let Some(miss) = self.snapshot_miss {
            out.put("snapshotMiss", text(miss));
        }
        out.put("queueMs", W::Number(self.queue_ms));
        out.put("waitMs", W::Number(self.wait_ms));
        out.put("holdMs", W::Number(self.hold_ms));
        out.put("wrote", W::Bool(self.wrote));
        out.put("failed", W::Bool(self.failed));
        W::Object(out)
    }
}

/// The runtime of one `createSessionMutationRuntime` call.
pub struct Ledger {
    storage: String,
    observers: Rc<dyn Observers>,
    loose_objects: W,
    packs: W,
    commits: W,
    prune_expiry: W,
    queues: RefCell<Ordered<WPromise>>,
    queue_meters: RefCell<Ordered<Meter>>,
    queued_calls: RefCell<Ordered<f64>>,
    repositories: RefCell<Ordered<Cached>>,
    maintenance: RefCell<Ordered<Rc<Maintenance>>>,
    /// `snapshotReads`: the lock-free reads in flight (compaction yields to them).
    snapshot_reads: RefCell<Vec<Promise<Snapshot, W>>>,
    /// `materializing`: a ledger root to the tree committed before the intent
    /// its owner in this process applies now (`materialize`).
    materializing: RefCell<Vec<(String, JsStr)>>,
    /// The mutating core's state (`observe.rs`).
    core: observe::Core,
}

/// The product factory: the options checked as `createSessionMutationRuntime`
/// checks them, then this runtime.
pub fn factory() -> crate::runtime::Factory {
    Box::new(|worker_data, observers| {
        check_runtime_options(worker_data)?;
        Ok(Rc::new(LedgerRuntime(Ledger::new(worker_data, observers))))
    })
}

impl Ledger {
    pub fn new(worker_data: &W, observers: Rc<dyn Observers>) -> Rc<Ledger> {
        let storage = to_js_string(&worker_data.get("directory")).to_string_lossy();
        // `{ ...LEDGER_MAINTENANCE, ...maintenanceOptions }`.
        let maintenance = worker_data.get("maintenance");
        let option = |name: &str, default: W| {
            own_entries(&maintenance)
                .into_iter()
                .rev()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value)
                .unwrap_or(default)
        };
        Rc::new(Ledger {
            storage,
            observers,
            loose_objects: option("looseObjects", W::Number(DEFAULT_LOOSE_OBJECTS)),
            packs: option("packs", W::Number(DEFAULT_PACKS)),
            commits: option("commits", W::Number(DEFAULT_COMMITS)),
            prune_expiry: option("pruneExpiry", text(DEFAULT_PRUNE_EXPIRY)),
            queues: RefCell::new(Ordered::new()),
            queue_meters: RefCell::new(Ordered::new()),
            queued_calls: RefCell::new(Ordered::new()),
            repositories: RefCell::new(Ordered::new()),
            maintenance: RefCell::new(Ordered::new()),
            snapshot_reads: RefCell::new(Vec::new()),
            materializing: RefCell::new(Vec::new()),
            core: observe::Core::new(worker_data),
        })
    }

    /// `rootFor(directory)`.
    fn root_for(&self, directory: &str) -> String {
        odb::join(&[&self.storage, &change_key(&js(directory))])
    }

    /// `diagnostic(record)`: `onDiagnostic`, an observer only.
    fn diagnostic(&self, record: W) {
        if self.observers.has("onDiagnostic") {
            let _ = self.observers.observe("onDiagnostic", record, &here());
        }
    }

    /// `lockTiming(timing)`.
    fn lock_timing(&self, ctx: &Ctx, timing: &Timing) {
        if self.observers.has("onLockTiming") {
            let _ = self
                .observers
                .observe("onLockTiming", timing.value(), &here());
        }
        if execution_reporting(ctx)
            || (timing.wait_ms < LOCK_TIMING_SLOW_MS
                && timing.hold_ms < LOCK_TIMING_SLOW_MS
                && !timing.failed)
        {
            return;
        }
        let mut record = Obj::new();
        record.put("phase", text("ledger_lock"));
        record.put(
            "state",
            text(if timing.failed { "failed" } else { "completed" }),
        );
        record.put("elapsedMs", W::Number(timing.wait_ms + timing.hold_ms));
        record.put("slow", W::Bool(true));
        record.put("action", W::String(timing.operation.clone()));
        if let Some(session) = timing.session_id.clone().filter(truthy) {
            record.put("sessionID", session);
        }
        if let Some(miss) = timing.snapshot_miss {
            record.put("reason", text(&format!("snapshot_{miss}")));
        }
        record.put(
            "steps",
            text(&format!(
                "queue_wait:1/{},lock_wait:1/{},lock_hold:1/{}",
                number_to_string(timing.queue_ms),
                number_to_string(timing.wait_ms - timing.queue_ms),
                number_to_string(timing.hold_ms)
            )),
        );
        self.diagnostic(W::Object(record));
    }
}

// --- repositories -------------------------------------------------------------

/// `fs.realpath(requested)` of an input: a string, or Node's refusal.
fn realpath(requested: &W) -> Promise<String, W> {
    match requested {
        W::String(path) => nfs::realpath(&path.to_string_lossy()),
        other => Promise::reject(invalid_arg_type(format!(
            "The \"path\" argument must be of type string or an instance of Buffer or URL. {}",
            received(other)
        ))),
    }
}

/// `gitMarker(directory)`: an async function; the `.git` entry's
/// `dev:ino:ctimeNs`, or `null`.
fn git_marker(directory: &str) -> Promise<Option<String>, W> {
    let directory = directory.to_owned();
    async_fn(async move {
        let stat = nfs::lstat(&odb::join(&[&directory, ".git"]), true)
            .then(
                |stat| Ok(Resolution::Value(Some(stat))),
                |cause| {
                    if ["ENOENT", "ENOTDIR"].contains(&code_of(&cause).as_str()) {
                        Ok(Resolution::Value(None))
                    } else {
                        Err(cause)
                    }
                },
            )
            .await?;
        Ok(Resolution::Value(stat.map(|stat| {
            let big = stat.big();
            format!("{}:{}:{}", big.dev, big.ino, stat.ctime_ns())
        })))
    })
}

impl Ledger {
    /// `cachedRepository(logicalDirectory)`: an async function.
    fn cached_repository(self: &Rc<Self>, logical: &str) -> Promise<Option<Cached>, W> {
        let (ledger, logical) = (self.clone(), logical.to_owned());
        async_fn(async move {
            let cached = ledger.repositories.borrow().get(&logical);
            let Some(cached) = cached else {
                return Ok(Resolution::Value(None));
            };
            if git_marker(&cached.directory).await?.as_deref() != Some(cached.marker.as_str()) {
                return Ok(Resolution::Value(None));
            }
            let mut current = logical.clone();
            while current != cached.directory {
                if current == odb::dirname(&current) || git_marker(&current).await?.is_some() {
                    return Ok(Resolution::Value(None));
                }
                current = odb::dirname(&current);
            }
            Ok(Resolution::Value(Some(cached)))
        })
    }

    /// `resolveRepository(requested)`: an async function.
    fn resolve_repository(self: &Rc<Self>, ctx: &Ctx, requested: &W) -> Promise<Resolved, W> {
        let (ledger, ctx, requested) = (self.clone(), ctx.clone(), requested.clone());
        async_fn(async move {
            let logical = realpath(&requested).await?;
            if host::env("DEVRYAN_LEDGER_REPOSITORY_CACHE").as_deref() != Some("0") {
                let cached = ledger.cached_repository(&logical).await?;
                if let Some(cached) = cached {
                    return Ok(Resolution::Value(Resolved {
                        logical_directory: logical,
                        directory: cached.directory,
                        vcs: true,
                    }));
                }
            }
            let vcs = Rc::new(Cell::new(true));
            let options = GitOptions {
                limit: Some(16.0 * 1024.0),
                ..GitOptions::default()
            };
            let args = [String::from("rev-parse"), String::from("--show-toplevel")];
            let root = {
                let (vcs, logical) = (vcs.clone(), logical.clone());
                git::git(&ctx, &logical, &args, &options).then(
                    |value| {
                        let bytes = match value {
                            W::Bytes(bytes) => bytes,
                            _ => Rc::new(Vec::new()),
                        };
                        Ok(Resolution::Value(W::String(JsStr::from_utf8_lossy(&bytes))))
                    },
                    move |cause| {
                        if code_of(&cause) != "capture_not_git" {
                            return Err(cause);
                        }
                        vcs.set(false);
                        Ok(Resolution::Value(text(&logical)))
                    },
                )
            }
            .await?;
            let root = to_js_string(&root).to_string_lossy();
            let trimmed = root.strip_suffix('\n').unwrap_or(&root).to_owned();
            let directory = nfs::realpath(&trimmed).await?;
            let relative = relative(&directory, &logical);
            if relative == ".." || relative.starts_with("../") || relative.starts_with('/') {
                return Err(change_error("session_directory_mismatch", 409.0));
            }
            let marker = if vcs.get() {
                git_marker(&directory).await?
            } else {
                None
            };
            if let Some(marker) = marker {
                let mut repositories = ledger.repositories.borrow_mut();
                repositories.delete(&logical);
                repositories.set(
                    &logical,
                    Cached {
                        directory: directory.clone(),
                        marker,
                    },
                );
                while repositories.0.len() > REPOSITORY_CACHE {
                    repositories.0.remove(0);
                }
            }
            Ok(Resolution::Value(Resolved {
                logical_directory: logical,
                directory,
                vcs: vcs.get(),
            }))
        })
    }
}

// --- the lock ---------------------------------------------------------------

impl Ledger {
    /// `locked(requested, fn, options)`: an async function.
    fn locked(
        self: &Rc<Self>,
        ctx: &Ctx,
        label: &Label,
        requested: &W,
        body: Body,
        options: LockedOptions,
    ) -> WPromise {
        let (ledger, ctx, label, requested) =
            (self.clone(), ctx.clone(), label.clone(), requested.clone());
        async_fn(async move {
            await_assert_current(&options.assert_current).await?;
            check_execution_admission(&ctx)?;
            let resolved = ledger.resolve_repository(&ctx, &requested).await?;
            let directory = resolved.directory.clone();
            if options.require_existing {
                let head = odb::join(&[&ledger.root_for(&directory), "git", "HEAD"]);
                if let Err(error) = nfs::access(&head, constants::F_OK).await {
                    if code_of(&error) == "ENOENT" {
                        return body(&ctx, None);
                    }
                    return Err(error);
                }
            }
            let queued = host::now();
            let timing = Rc::new(RefCell::new(Timing {
                label: label.clone(),
                operation: options
                    .operation
                    .clone()
                    .unwrap_or_else(|| label.operation.clone()),
                session_id: valid_id(&label.session_id).then(|| label.session_id.clone()),
                snapshot_miss: options.snapshot_miss,
                assert_current: options.assert_current.clone(),
                ..Timing::default()
            }));
            let previous = ledger
                .queues
                .borrow()
                .get(&directory)
                .unwrap_or_else(|| js::value(W::Undefined));
            let queue_meter = ledger.queue_meters.borrow().get(&directory);
            let queue_meter = match queue_meter {
                Some(meter) => meter,
                None => {
                    let meter = Meter::new(host::now());
                    ledger
                        .queue_meters
                        .borrow_mut()
                        .set(&directory, meter.clone());
                    meter
                }
            };
            let count = ledger.queued_calls.borrow().get(&directory).unwrap_or(0.0);
            ledger
                .queued_calls
                .borrow_mut()
                .set(&directory, count + 1.0);
            let ready = {
                let (phase_ctx, previous, queue_meter) =
                    (ctx.clone(), previous.clone(), queue_meter.clone());
                let (ledger, directory) = (ledger.clone(), directory.clone());
                execution_phase(&ctx, js("queue_wait"), move || {
                    let settled = previous.catch(|_| Ok(Resolution::Value(W::Undefined)));
                    Ok(Resolution::Promise(wait_for_execution_queue(
                        &phase_ctx,
                        settled,
                        Some(queue_meter),
                    )))
                })
                .finally(move || {
                    let left = ledger.queued_calls.borrow().get(&directory).unwrap_or(0.0) - 1.0;
                    if left != 0.0 {
                        ledger.queued_calls.borrow_mut().set(&directory, left);
                    } else {
                        ledger.queued_calls.borrow_mut().delete(&directory);
                    }
                    Ok(Resolution::Value(W::Undefined))
                })
            };
            let work = {
                let (ledger, ctx, timing, queue_meter) = (
                    ledger.clone(),
                    ctx.clone(),
                    timing.clone(),
                    queue_meter.clone(),
                );
                let (resolved, body) = (resolved.clone(), body.clone());
                ready.then_ok(move |_| {
                    Ok(Resolution::Promise(ledger.acquire(
                        &ctx,
                        resolved,
                        body,
                        timing,
                        queue_meter,
                        queued,
                    )))
                })
            };
            // An expired waiter must not replace the actual owner in the queue.
            let tail = Promise::all_settled(vec![
                Resolution::Promise(previous),
                Resolution::Promise(work.clone()),
            ])
            .then_ok(|_| Ok(Resolution::Value(W::Undefined)));
            ledger.queues.borrow_mut().set(&directory, tail.clone());
            let outcome = work.await;
            if outcome.is_err() {
                let mut timing = timing.borrow_mut();
                timing.failed = true;
                if timing.wait_ms == 0.0 || timing.wait_ms.is_nan() {
                    timing.wait_ms = host::now() - queued;
                }
            }
            // finally
            ledger.lock_timing(&ctx, &timing.borrow());
            {
                let (ledger, ours) = (ledger.clone(), tail.clone());
                let _ = tail.then_ok(move |_| {
                    let current = ledger.queues.borrow().get(&directory);
                    if current.is_some_and(|current| current.same(&ours)) {
                        ledger.queues.borrow_mut().delete(&directory);
                        ledger.queue_meters.borrow_mut().delete(&directory);
                    }
                    Ok(Resolution::Value(W::Undefined))
                });
            }
            outcome.map(Resolution::Value)
        })
    }

    /// The async arrow `ready.then` runs: the owner lock taken, and the
    /// transaction run while it is held.
    fn acquire(
        self: &Rc<Self>,
        ctx: &Ctx,
        resolved: Resolved,
        body: Body,
        timing: Rc<RefCell<Timing>>,
        queue_meter: Meter,
        queued: f64,
    ) -> WPromise {
        let (ledger, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            check_execution_admission(&ctx)?;
            let lock_started = host::now();
            timing.borrow_mut().queue_ms = lock_started - queued;
            let acquired = Rc::new(Cell::new(false));
            let lock_path = odb::join(&[&ledger.root_for(&resolved.directory), "owner.lock"]);
            let owner_token = odb::random_uuid().replace('-', "");
            let callback = {
                let (ledger, ctx, acquired, timing) = (
                    ledger.clone(),
                    ctx.clone(),
                    acquired.clone(),
                    timing.clone(),
                );
                Box::new(move || {
                    let held_ctx = with_execution_meter(&ctx);
                    Ok(Resolution::Promise(ledger.hold(
                        &held_ctx,
                        resolved,
                        body,
                        timing,
                        queue_meter,
                        acquired,
                        lock_started,
                        queued,
                    )))
                }) as Box<dyn FnOnce() -> Ret>
            };
            let locking = with_cross_process_file_lock(
                &lock_path,
                callback,
                LockOptions {
                    timeout_ms: OWNER_LOCK_TIMEOUT_MS,
                    signal: execution_signal(&ctx),
                    owner_token: js(&owner_token),
                },
            );
            let caught = {
                let ctx = ctx.clone();
                locking.catch(move |cause| {
                    if !acquired.get() {
                        let code = if code_of(&cause) == "LOCK_TIMEOUT" {
                            "local_execution_timeout"
                        } else {
                            "local_execution_failed"
                        };
                        execution_diagnostic(
                            &ctx,
                            object(vec![
                                ("phase", text("lock_wait")),
                                ("state", text("failed")),
                                ("elapsedMs", W::Number(host::now() - lock_started)),
                                ("code", text(code)),
                            ]),
                        );
                    }
                    let mut timing = timing.borrow_mut();
                    timing.failed = true;
                    if !acquired.get() {
                        timing.wait_ms = host::now() - queued;
                    }
                    Err(cause)
                })
            };
            Ok(Resolution::Promise(
                caught.finally(|| Ok(Resolution::Value(W::Undefined))),
            ))
        })
    }

    /// The lock's callback, `withExecutionMeter(async () => …)` in `ctx`
    /// (the call's context with a meter): the queue's meter follows this
    /// holder while `holdLock` runs.
    #[allow(clippy::too_many_arguments)]
    fn hold(
        self: &Rc<Self>,
        ctx: &Ctx,
        resolved: Resolved,
        body: Body,
        timing: Rc<RefCell<Timing>>,
        queue_meter: Meter,
        acquired: Rc<Cell<bool>>,
        lock_started: f64,
        queued: f64,
    ) -> WPromise {
        let (ledger, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            acquired.set(true);
            execution_progress(&ctx);
            let holder = execution_progress_meter(&ctx);
            {
                let mut state = queue_meter.0.borrow_mut();
                state.following = holder.clone();
                state.progress = host::now();
            }
            let result = ledger
                .hold_lock(&ctx, resolved, body, timing, lock_started, queued)
                .await;
            // finally
            {
                let mut state = queue_meter.0.borrow_mut();
                let same = match (&state.following, &holder) {
                    (Some(following), Some(holder)) => following.same(holder),
                    (None, None) => true,
                    _ => false,
                };
                if same {
                    state.following = None;
                }
                state.progress = host::now();
            }
            result.map(Resolution::Value)
        })
    }

    /// `holdLock()`: an async function.
    fn hold_lock(
        self: &Rc<Self>,
        ctx: &Ctx,
        resolved: Resolved,
        body: Body,
        timing: Rc<RefCell<Timing>>,
        lock_started: f64,
        queued: f64,
    ) -> WPromise {
        let (ledger, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            let lock_wait_ms = host::now() - lock_started;
            let held = host::now();
            timing.borrow_mut().wait_ms = held - queued;
            execution_step(&ctx, &js("lock_wait"), lock_wait_ms, None);
            let result = ledger
                .hold_locked_transaction(&ctx, resolved, body, timing.clone(), lock_wait_ms)
                .await;
            // finally
            let hold_ms = host::now() - held;
            timing.borrow_mut().hold_ms = hold_ms;
            execution_step(&ctx, &js("lock_hold"), hold_ms, None);
            result.map(Resolution::Value)
        })
    }

    /// `holdLockedTransaction(lockWaitMs)`: an async function.
    fn hold_locked_transaction(
        self: &Rc<Self>,
        ctx: &Ctx,
        resolved: Resolved,
        body: Body,
        timing: Rc<RefCell<Timing>>,
        lock_wait_ms: f64,
    ) -> WPromise {
        let (ledger, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            if lock_wait_ms >= 250.0 {
                execution_diagnostic(
                    &ctx,
                    object(vec![
                        ("phase", text("lock_wait")),
                        ("state", text("completed")),
                        ("elapsedMs", W::Number(lock_wait_ms)),
                        ("slow", W::Bool(true)),
                    ]),
                );
            }
            let directory = resolved.directory.clone();
            let root = ledger.root_for(&directory);
            let git_dir = odb::join(&[&root, "git"]);
            nfs::mkdir(
                &root,
                MkdirOptions {
                    recursive: true,
                    mode: 0o700,
                },
            )
            .await?;
            if let Err(error) = nfs::access(&odb::join(&[&git_dir, "HEAD"]), constants::F_OK).await
            {
                if code_of(&error) != "ENOENT" {
                    return Err(error);
                }
                let args = [
                    String::from("init"),
                    String::from("--bare"),
                    String::from("--quiet"),
                    git_dir.clone(),
                ];
                git::git(&ctx, &root, &args, &GitOptions::default()).await?;
            }
            let db = {
                let (root, git_dir) = (root.clone(), git_dir.clone());
                let open_ctx = ctx.clone();
                quiet_execution_phase_of(
                    &ctx,
                    js("ledger_open"),
                    move || {
                        Ok(Resolution::Promise(open_change_store(
                            &open_ctx,
                            &root,
                            &git_dir,
                            StoreOptions {
                                persistent_index: true,
                                ..StoreOptions::default()
                            },
                        )))
                    },
                    QUIET_SLOW_MS,
                )
            }
            .await?;
            let stored_meta = db.get(&ctx, &text("meta.json")).await?;
            let original_meta = stringify(&stored_meta)?;
            let meta = match &stored_meta {
                W::Undefined | W::Null => object(vec![
                    ("version", W::Number(1.0)),
                    ("directory", text(&directory)),
                    ("sequence", W::Number(0.0)),
                ]),
                other => other.clone(),
            };
            if !matches!(meta.get("version"), W::Number(version) if version == 1.0)
                || !seq_str(&meta.get("directory"), &directory)
            {
                return Err(change_error("invalid_change_record", 409.0));
            }
            let repo = Repo {
                directory: directory.clone(),
                logical_directory: resolved.logical_directory.clone(),
                root: root.clone(),
                db: db.clone(),
                meta: Rc::new(RefCell::new(meta)),
                snapshot: false,
                vcs: resolved.vcs,
            };
            {
                let recovery_ctx = without_execution_deadline(&ctx);
                let (ledger, repo, inner) = (ledger.clone(), repo.clone(), recovery_ctx.clone());
                quiet_execution_phase(
                    &recovery_ctx,
                    js("ledger_recovery"),
                    move || Ok(Resolution::Promise(ledger.recover(&inner, repo))),
                    QUIET_SLOW_MS,
                )
                .await?;
            }
            let assert_current = timing.borrow().assert_current.clone();
            await_assert_current(&assert_current).await?;
            check_execution_admission(&ctx)?;
            let result = {
                let (repo, inner) = (repo.clone(), ctx.clone());
                quiet_execution_phase(
                    &ctx,
                    js("ledger_transaction"),
                    move || body(&inner, Some(repo)),
                    QUIET_SLOW_MS,
                )
            }
            .await?;
            await_assert_current(&assert_current).await?;
            check_execution_admission(&ctx)?;
            // A lease lookup must not stage an unchanged blob and rebuild Git's
            // index under the owner lock. Mutations still commit atomically.
            let meta = repo.meta.borrow().clone();
            if stringify(&meta)? != original_meta {
                db.set(&text("meta.json"), &meta)?;
            }
            let wrote = db.pending_count() > 0;
            {
                let commit_ctx = without_execution_deadline(&ctx);
                let (db, inner) = (db.clone(), commit_ctx.clone());
                quiet_execution_phase(
                    &commit_ctx,
                    js("ledger_commit"),
                    move || Ok(Resolution::Promise(db.commit(&inner, assert_current))),
                    QUIET_SLOW_MS,
                )
                .await?;
            }
            if wrote {
                let label = timing.borrow().label.clone();
                ledger.note_ledger_commit(&ctx, &label, &root);
            }
            timing.borrow_mut().wrote = wrote;
            Ok(Resolution::Value(result))
        })
    }
}

// --- snapshot reads -----------------------------------------------------------

impl Ledger {
    /// `readLedgerSnapshot(requested, fn)`: an async function. While an
    /// owner in this process applies an intent (`materialize`), the store
    /// opens at the tree committed before it (`materializing`).
    fn read_ledger_snapshot(
        self: &Rc<Self>,
        ctx: &Ctx,
        requested: &W,
        body: Body,
    ) -> Promise<Snapshot, W> {
        let (ledger, ctx, requested) = (self.clone(), ctx.clone(), requested.clone());
        async_fn(async move {
            let resolved = ledger.resolve_repository(&ctx, &requested).await?;
            let directory = resolved.directory.clone();
            let root = ledger.root_for(&directory);
            let git_dir = odb::join(&[&root, "git"]);
            if let Err(error) = nfs::access(&odb::join(&[&git_dir, "HEAD"]), constants::F_OK).await
            {
                if code_of(&error) == "ENOENT" {
                    return Ok(Resolution::Value(Snapshot::Miss("absent")));
                }
                return Err(error);
            }
            // While an owner in this process applies a publication or revert intent,
            // answer from the tree committed before that intent.
            let before = ledger
                .materializing
                .borrow()
                .iter()
                .find(|(known, _)| *known == root)
                .map(|(_, tree)| W::String(tree.clone()));
            let db = {
                let (root, git_dir, open_ctx) = (root.clone(), git_dir.clone(), ctx.clone());
                quiet_execution_phase_of(
                    &ctx,
                    js("ledger_snapshot"),
                    move || {
                        Ok(Resolution::Promise(open_change_store(
                            &open_ctx,
                            &root,
                            &git_dir,
                            StoreOptions {
                                at: before,
                                ..StoreOptions::default()
                            },
                        )))
                    },
                    QUIET_SLOW_MS,
                )
            }
            .await?;
            // A pending materialization may be unrecoverable (for example a
            // foreign edit); only the locked path can recover it or fail closed.
            if !db.exists() {
                return Ok(Resolution::Value(Snapshot::Miss("absent")));
            }
            if truthy(&db.get(&ctx, &text("materialization.json")).await?) {
                return Ok(Resolution::Value(Snapshot::Miss("materialization")));
            }
            let meta = db.get(&ctx, &text("meta.json")).await?;
            if !matches!(meta.get("version"), W::Number(version) if version == 1.0)
                || !seq_str(&meta.get("directory"), &directory)
            {
                return Ok(Resolution::Value(Snapshot::Miss("meta")));
            }
            let mut copy = Obj::new();
            spread_into(&mut copy, &meta);
            let repo = Repo {
                directory,
                logical_directory: resolved.logical_directory,
                root,
                db: db.clone(),
                meta: Rc::new(RefCell::new(W::Object(copy))),
                snapshot: true,
                vcs: resolved.vcs,
            };
            let result = await_call(body(&ctx, Some(repo.clone()))).await?;
            let unchanged = seq(&repo.meta.borrow().get("sequence"), &meta.get("sequence"));
            Ok(Resolution::Value(if db.pending_count() == 0 && unchanged {
                Snapshot::Value(result)
            } else {
                Snapshot::Miss("write")
            }))
        })
    }

    /// `readSnapshot(requested, fn)`: the read, registered in `snapshotReads`
    /// until it settles (`work.then(settled, settled)`; the ancestry
    /// compaction yields to it).
    fn read_snapshot(
        self: &Rc<Self>,
        ctx: &Ctx,
        requested: &W,
        body: Body,
    ) -> Promise<Snapshot, W> {
        let work = self.read_ledger_snapshot(ctx, requested, body);
        self.snapshot_reads.borrow_mut().push(work.clone());
        let settled = {
            let (ledger, ours) = (self.clone(), work.clone());
            Rc::new(move || {
                ledger
                    .snapshot_reads
                    .borrow_mut()
                    .retain(|read| !read.same(&ours))
            })
        };
        let again = settled.clone();
        let _ = work.then::<()>(
            move |_| {
                (*settled)();
                Ok(Resolution::Value(()))
            },
            move |_| {
                (*again)();
                Ok(Resolution::Value(()))
            },
        );
        work
    }

    /// `snapshotOrLocked(requested, fn, options)`: an async function.
    fn snapshot_or_locked(
        self: &Rc<Self>,
        ctx: &Ctx,
        label: &Label,
        requested: &W,
        body: Body,
        options: LockedOptions,
    ) -> WPromise {
        let (ledger, ctx, label, requested) =
            (self.clone(), ctx.clone(), label.clone(), requested.clone());
        async_fn(async move {
            check_execution_admission(&ctx)?;
            let result = match ledger.read_snapshot(&ctx, &requested, body.clone()).await {
                Ok(result) => result,
                // The locked path reports the authoritative error.
                Err(_) => {
                    check_execution_admission(&ctx)?;
                    Snapshot::Miss("error")
                }
            };
            match result {
                Snapshot::Value(value) => Ok(Resolution::Value(value)),
                Snapshot::Miss(miss) => Ok(Resolution::Promise(ledger.locked(
                    &ctx,
                    &label,
                    &requested,
                    body,
                    LockedOptions {
                        snapshot_miss: Some(miss),
                        ..options
                    },
                ))),
            }
        })
    }
}

// --- maintenance: the first commit's check ------------------------------------

impl Ledger {
    /// `noteLedgerCommit(root)`, in the frame of the call that committed
    /// (`label`: its lock-operation label).
    fn note_ledger_commit(self: &Rc<Self>, ctx: &Ctx, label: &Label, root: &str) {
        let existing = self.maintenance.borrow().get(root);
        let state = match existing {
            Some(state) => state,
            None => {
                let state = Rc::new(Maintenance::default());
                self.maintenance.borrow_mut().set(root, state.clone());
                let (ledger, ctx, label, path) =
                    (self.clone(), ctx.clone(), label.clone(), root.to_owned());
                let ledger_failure = self.clone();
                let checking = host::immediate::<W>()
                    .then_ok(move |()| {
                        Ok(Resolution::Promise(
                            ledger.check_loose_objects(&ctx, &label, &path),
                        ))
                    })
                    .catch(move |cause| {
                        let mut record = Obj::new();
                        record.put("phase", text("ledger_maintenance"));
                        record.put("state", text("failed"));
                        record.put(
                            "code",
                            match cause.get("code") {
                                W::Undefined | W::Null => text("ledger_maintenance_failed"),
                                code => code,
                            },
                        );
                        for (name, value) in own_entries(&git::git_failure(&cause)) {
                            record.set(name, value);
                        }
                        ledger_failure.diagnostic(W::Object(record));
                        Ok(Resolution::Value(W::Undefined))
                    });
                // `const checking = state.check = ….finally(() => { if (state.check === checking) state.check = null; })`.
                let ours: Rc<RefCell<Option<WPromise>>> = Rc::new(RefCell::new(None));
                let (owner, mine) = (state.clone(), ours.clone());
                let checking = checking.finally(move || {
                    let current = owner.check.borrow().clone();
                    let same = match (&current, &*mine.borrow()) {
                        (Some(current), Some(mine)) => current.same(mine),
                        _ => false,
                    };
                    if same {
                        *owner.check.borrow_mut() = None;
                    }
                    Ok(Resolution::Value(W::Undefined))
                });
                *ours.borrow_mut() = Some(checking.clone());
                *state.check.borrow_mut() = Some(checking);
                state
            }
        };
        state.commits.set(state.commits.get() + 1.0);
        if state.commits.get() >= to_number(&self.commits) && state.running.borrow().is_none() {
            let (ledger, ctx, label, root) =
                (self.clone(), ctx.clone(), label.clone(), root.to_owned());
            host::set_immediate(move || {
                let _ = ledger.maintain_ledger(&ctx, &label, &root);
            });
        }
    }

    /// `checkLooseObjects(root)`: an async function.
    fn check_loose_objects(self: &Rc<Self>, ctx: &Ctx, label: &Label, root: &str) -> WPromise {
        let (ledger, ctx, label, root) =
            (self.clone(), ctx.clone(), label.clone(), root.to_owned());
        async_fn(async move {
            if maintenance::pack_off() {
                return Ok(Resolution::Value(W::Undefined));
            }
            let stats = ledger.count_objects(&ctx, &root).await?;
            if stats.get("count").unwrap_or(f64::NAN) >= to_number(&ledger.loose_objects) {
                match ledger.maintain_ledger(&ctx, &label, &root) {
                    Some(running) => running.await?,
                    None => js::value::<W, W>(W::Null).await?,
                };
            }
            Ok(Resolution::Value(W::Undefined))
        })
    }
}

// --- recovery -----------------------------------------------------------------

/// A record's `path` as the object store takes it; a path that is not a
/// string is no change path (`safeChangePath` refuses it).
fn change_path(value: &W) -> Result<String, W> {
    match value {
        W::String(path) => Ok(path.to_string_lossy()),
        _ => Err(change_error("unsupported_path", 409.0)),
    }
}

/// `verifyAncestors(directory, file)` of `session-changes-snapshot.js`: an
/// async function.
fn verify_ancestors(directory: &str, file: &str) -> Promise<(), W> {
    let (directory, file) = (directory.to_owned(), file.to_owned());
    async_fn(async move {
        if !ledger_core::paths::safe_change_path(js(&file).units()) {
            return Err(change_error("unsupported_path", 409.0));
        }
        let mut parent = odb::dirname(&odb::join(&[&directory, &file]));
        while parent != directory {
            let stat = nfs::lstat(&parent, false)
                .then(
                    |stat| Ok(Resolution::Value(Some(stat))),
                    |error| {
                        if code_of(&error) == "ENOENT" {
                            Ok(Resolution::Value(None))
                        } else {
                            Err(error)
                        }
                    },
                )
                .await?;
            if let Some(stat) = &stat
                && (!stat.is_directory() || stat.is_symbolic_link())
            {
                return Err(change_error("unsupported_path", 409.0));
            }
            parent = odb::dirname(&parent);
        }
        Ok(Resolution::Value(()))
    })
}

impl Ledger {
    /// `inspect(repo, file)`: the inspection inside the project's I/O pool.
    fn inspect(ctx: &Ctx, repo: &Repo, file: &str) -> WPromise {
        Ledger::inspect_with(ctx, repo, file, false)
    }

    /// `inspect(repo, file, undefined, { preview })`.
    fn inspect_with(ctx: &Ctx, repo: &Repo, file: &str, preview: bool) -> WPromise {
        let (inner, objects_repo, file) = (ctx.clone(), repo.objects(), file.to_owned());
        with_execution_io(ctx, &text(&repo.root), move || {
            Ok(Resolution::Promise(inspect_mutation_file(
                &inner,
                &objects_repo,
                &file,
                None,
                preview,
            )))
        })
    }

    /// `inspect(repo, file, directory)`: a file of another directory (a view).
    fn inspect_in(ctx: &Ctx, repo: &Repo, file: &str, directory: &str) -> WPromise {
        let (inner, objects_repo, file, directory) = (
            ctx.clone(),
            repo.objects(),
            file.to_owned(),
            directory.to_owned(),
        );
        with_execution_io(ctx, &text(&repo.root), move || {
            Ok(Resolution::Promise(inspect_mutation_file(
                &inner,
                &objects_repo,
                &file,
                Some(&directory),
                false,
            )))
        })
    }

    /// `write(repo, file, entry)` (durable, into the project): an async
    /// function.
    fn write(ctx: &Ctx, repo: &Repo, file: &str, entry: &W) -> Promise<(), W> {
        Ledger::write_into(ctx, repo, file, entry, &repo.directory, true)
    }

    /// `write(repo, file, entry, directory, { durable })`: an async function.
    fn write_into(
        ctx: &Ctx,
        repo: &Repo,
        file: &str,
        entry: &W,
        directory: &str,
        durable: bool,
    ) -> Promise<(), W> {
        let (ctx, repo, file, entry, directory) = (
            ctx.clone(),
            repo.clone(),
            file.to_owned(),
            entry.clone(),
            directory.to_owned(),
        );
        async_fn(async move {
            verify_ancestors(&directory, &file).await?;
            let target = odb::join(&[&directory, &file]);
            if !truthy(&entry) {
                nfs::rm(
                    &target,
                    RmOptions {
                        recursive: false,
                        force: true,
                    },
                )
                .await?;
                return Ok(Resolution::Value(()));
            }
            if !seq_str(&entry.get("mode"), "120000") {
                // copyMutationObject creates the parent directory.
                let mode = match permissions(&entry) {
                    Some(W::Number(mode)) => mode as u32,
                    _ => 0o666,
                };
                let (inner, objects_repo, entry, target) =
                    (ctx.clone(), repo.objects(), entry.clone(), target.clone());
                with_execution_io_of(&ctx, &text(&repo.root), move || {
                    Ok(Resolution::Promise(copy_mutation_object(
                        &inner,
                        &objects_repo,
                        &entry,
                        &target,
                        mode,
                        durable,
                    )))
                })
                .await?;
                return Ok(Resolution::Value(()));
            }
            nfs::mkdir(
                &odb::dirname(&target),
                MkdirOptions {
                    recursive: true,
                    mode: 0o777,
                },
            )
            .await?;
            let bytes = bytes_for(&repo.objects(), &entry.get("hash")).await?;
            let temporary = format!("{target}.devryan-{}", odb::random_uuid());
            let body: Result<(), W> = async {
                nfs::symlink_bytes(&bytes, &temporary, None).await?;
                crate::seams::crash_point("project-write:before");
                nfs::rename(&temporary, &target).await?;
                crate::seams::crash_point("project-write:after");
                Ok(())
            }
            .await;
            // finally
            nfs::rm(
                &temporary,
                RmOptions {
                    recursive: false,
                    force: true,
                },
            )
            .await?;
            body?;
            Ok(Resolution::Value(()))
        })
    }

    /// `await onMaterialize?.(row)`, its progress reported to the meter of
    /// `ctx` (the host's `executionProgress()` in it moves this context's
    /// meter, as inline).
    fn on_materialize(&self, ctx: &Ctx, row: &W) -> WPromise {
        if self.observers.has("onMaterialize") {
            crate::proto::with_callback_meter(ctx, || {
                self.observers
                    .callback("onMaterialize", row.clone(), &here())
            })
        } else {
            js::value(W::Undefined)
        }
    }

    /// `recover(repo)`: an async function.
    fn recover(self: &Rc<Self>, ctx: &Ctx, repo: Repo) -> WPromise {
        let (ledger, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            let pending = repo.get(&ctx, text("materialization.json")).await?;
            if !truthy(&pending) {
                return Ok(Resolution::Value(W::Undefined));
            }
            let mut written: Vec<(W, W)> = Vec::new();
            let mut prefix = js("materializations/");
            prefix.push_units(to_js_string(&prop(&pending, "id")?).units());
            let rows = agen::for_await(repo.db.list(&ctx, &W::String(prefix)));
            while let Some(row) = rows.next().await? {
                let step: Result<(), W> = async {
                    let path = change_path(&prop(&row, "path")?)?;
                    let mut current = Ledger::inspect(&ctx, &repo, &path).await?;
                    let after = prop(&row, "after")?;
                    if !equal(&current, &after) {
                        if !equal(&current, &prop(&row, "before")?) {
                            return Err(change_error("mutation_recovery_required", 503.0));
                        }
                        ledger.on_materialize(&ctx, &row).await?;
                        Ledger::write(&ctx, &repo, &path, &after).await?;
                        current = Ledger::inspect(&ctx, &repo, &path).await?;
                        if !equal(&current, &after) {
                            return Err(change_error("mutation_recovery_required", 503.0));
                        }
                    }
                    let document = row.get("documentID");
                    if truthy(&current) && truthy(&document) {
                        written.push((document, current));
                    }
                    Ok(())
                }
                .await;
                if let Err(reason) = step {
                    return Err(rows.close_throw(reason).await);
                }
            }
            // Record the observation of each verified write, as reconciliation would.
            for (id, entry) in written {
                let file = key("files", &id)?;
                let doc = repo.get(&ctx, file.clone()).await?;
                let published = doc.get("published");
                if !truthy(&published)
                    || truthy(&published.get("deleted"))
                    || !equal(&published, &entry)
                {
                    continue;
                }
                let mut merged = Obj::new();
                spread_into(&mut merged, &published);
                spread_into(&mut merged, &entry);
                let mut updated = doc.as_object().cloned().unwrap_or_default();
                updated.put("published", W::Object(merged));
                repo.db.set(&file, &W::Object(updated))?;
            }
            repo.db.remove(&text("materialization.json"))?;
            repo.db.commit(&ctx, None).await?;
            Ok(Resolution::Value(W::Undefined))
        })
    }
}

// --- the read-only methods ----------------------------------------------------

/// A `for await (const { value } of repo.db.entries(prefix))` loop whose
/// body has no await of its own: `each` runs per value and may stop the
/// loop (`Ok(false)`: `break`, the iterator closed) or throw (the iterator
/// closed, the error kept).
// port: inline await (the for await loop of the caller, not a JavaScript function)
async fn each_entry(
    ctx: &Ctx,
    repo: &Repo,
    prefix: &str,
    mut each: impl FnMut(W) -> Result<bool, W>,
) -> Result<(), W> {
    let entries = agen::for_await(repo.db.entries(ctx, &text(prefix)));
    while let Some(entry) = entries.next().await? {
        match each(entry.get("value")) {
            Ok(true) => {}
            Ok(false) => return entries.close().await,
            Err(reason) => return Err(entries.close_throw(reason).await),
        }
    }
    Ok(())
}

fn body(f: impl Fn(&Ctx, Option<Repo>) -> Ret + 'static) -> Body {
    Rc::new(f)
}

/// `nativeAdmission(repo, sessionID)`: an async function.
fn native_admission(ctx: &Ctx, repo: &Repo, session_id: &W) -> WPromise {
    let (ctx, repo, session_id) = (ctx.clone(), repo.clone(), session_id.clone());
    async_fn(async move {
        let mut holds: Vec<W> = Vec::new();
        let mut seen: Vec<Key> = Vec::new();
        let mut fresh = 0u64;
        let mut revision = 0.0f64;
        let mut reverting = false;
        let mut id = session_id;
        while truthy(&id) {
            let seen_key = Key::insert_key(&id, &mut fresh);
            if Key::of(&id).is_some() && seen.contains(&seen_key) {
                return Err(change_error("invalid_session_lineage", 409.0));
            }
            seen.push(seen_key);
            let session = repo.get(&ctx, key("sessions", &id)?).await?;
            if !truthy(&session) {
                break;
            }
            let directory = prop(&session, "directory")?;
            if truthy(&directory) && !seq_str(&directory, &repo.logical_directory) {
                return Err(change_error("session_directory_mismatch", 409.0));
            }
            let state = match prop(&session, "nativeAdmission")? {
                W::Undefined | W::Null => object(vec![
                    ("revision", W::Number(0.0)),
                    ("holds", W::Array(Vec::new())),
                ]),
                other => other,
            };
            let state_revision = state.get("revision");
            let valid = is_safe_integer(&state_revision)
                && matches!(state_revision, W::Number(n) if n >= 0.0)
                && matches!(state.get("holds"), W::Array(_));
            if !valid {
                return Err(change_error("invalid_change_record", 409.0));
            }
            revision += to_number(&state_revision);
            reverting = reverting || truthy(&session.get("pending"));
            if let W::Array(items) = state.get("holds") {
                for hold in items {
                    let mut copy = Obj::new();
                    spread_into(&mut copy, &hold);
                    copy.put("sessionID", id.clone());
                    holds.push(W::Object(copy));
                }
            }
            id = session.get("parentID");
        }
        Ok(Resolution::Value(object(vec![
            ("revision", W::Number(revision)),
            ("held", W::Bool(reverting || !holds.is_empty())),
            ("reverting", W::Bool(reverting)),
            ("holds", W::Array(holds)),
        ])))
    })
}

/// `neverStartedCall({ ...call, sessionID, directory, pointer, lease, cancelled })`.
fn never_started_call(
    call: &W,
    session_id: &W,
    directory: &str,
    pointer: &W,
    lease: &W,
    cancelled: &W,
) -> Result<bool, W> {
    let (message_id, call_id) = (call.get("messageID"), call.get("callID"));
    if !valid_id(&message_id) {
        return Ok(false);
    }
    if !truthy(pointer) {
        return Ok(seq(&cancelled.get("sessionID"), session_id)
            && seq(&prop(cancelled, "messageID")?, &message_id));
    }
    if !seq_str(&lease.get("directory"), directory) {
        return Ok(false);
    }
    let scope = prop(lease, "scope")?;
    Ok(seq(&prop(&scope, "sessionID")?, session_id)
        && seq(&prop(&scope, "messageID")?, &message_id)
        && seq(&prop(&scope, "callID")?, &call_id)
        && seq_str(&lease.get("state"), "cancelled")
        && !truthy(&lease.get("rebootRecovery"))
        && matches!(lease.get("cleaned"), W::Bool(true))
        && !truthy(&lease.get("cleanupPending"))
        && (matches!(lease.get("cancelledBeforeStart"), W::Bool(true))
            || !truthy(&lease.get("executionKind"))))
}

/// `content(entry)` of `executionReceipt`: `null`, or the entry's lazy byte
/// stream with its hash and mode.
fn receipt_content(ctx: &Ctx, root: &str, entry: &W) -> Ret {
    if !truthy(entry) {
        return Ok(Resolution::Value(W::Null));
    }
    let hash = match entry.get("hash") {
        W::Undefined | W::Null => JsStr::new(),
        hash => to_js_string(&hash),
    };
    let hash_text = hash.to_string_lossy();
    let named = matches!(entry.get("hash"), W::Undefined | W::Null | W::String(_))
        && hash_text.len() == 64
        && hash_text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if !named {
        return Err(change_error("invalid_change_record", 409.0));
    }
    let _ = ctx;
    let file = odb::join(&[root, "objects", &hash_text]);
    let expected = hash_text.clone();
    let stream = agen::async_gen(move |co: Co<W, W>| async move {
        let mut digest = odb::Sha256::new();
        let chunks = agen::for_await(create_read_stream(
            &file,
            ReadStreamOptions {
                high_water_mark: 128 * 1024,
            },
        ));
        while let Some(chunk) = chunks.next().await? {
            let step: Result<(), Abrupt<W, W>> = async {
                if let W::Bytes(bytes) = &chunk {
                    digest.update(bytes);
                }
                co.yield_(Resolution::Value(chunk)).await?;
                Ok(())
            }
            .await;
            if let Err(abrupt) = step {
                return Err(chunks.exit(abrupt).await);
            }
        }
        if digest.digest_hex() != expected {
            return Err(Abrupt::Throw(change_error("invalid_change_record", 409.0)));
        }
        Ok(())
    });
    Ok(Resolution::Value(object(vec![
        ("byteStream", W::Stream(Rc::new(stream))),
        ("sha256", entry.get("hash")),
        ("mode", entry.get("mode")),
    ])))
}

impl Ledger {
    fn read_only(self: &Rc<Self>, method: &str, args: Vec<W>, ctx: Ctx) -> Ret {
        let input = args.into_iter().next().unwrap_or(W::Undefined);
        // `lockOperation.run({ operation: name, sessionID: input?.sessionID }, …)`.
        let label = Label {
            operation: js(method),
            session_id: input.get("sessionID"),
        };
        let ledger = self.clone();
        match method {
            "projectDirectories" => Ok(Resolution::Promise(ledger.project_directories(&ctx))),
            "projectDirectory" => Ok(Resolution::Promise(ledger.locked(
                &ctx,
                &label,
                &prop(&input, "directory")?,
                body(|_, repo| {
                    Ok(Resolution::Value(text(
                        &repo.map(|repo| repo.directory).unwrap_or_default(),
                    )))
                }),
                LockedOptions::default(),
            ))),
            "activeLeases" | "pendingCleanup" | "pendingTransactions" => {
                let directory = prop(&input, "directory")?;
                let (method, input) = (method.to_owned(), input.clone());
                Ok(Resolution::Promise(ledger.locked(
                    &ctx,
                    &label,
                    &directory,
                    body(move |ctx, repo| {
                        let (ctx, repo, method, input) = (
                            ctx.clone(),
                            repo.expect("a ledger"),
                            method.clone(),
                            input.clone(),
                        );
                        Ok(Resolution::Promise(async_fn(async move {
                            let entries = Rc::new(RefCell::new(Vec::new()));
                            let found = entries.clone();
                            let prefix = if method == "pendingTransactions" {
                                "transactions"
                            } else {
                                "leases"
                            };
                            each_entry(&ctx, &repo, prefix, move |value: W| {
                                let keep = match method.as_str() {
                                    "activeLeases" => {
                                        one_of(&prop(&value, "state")?, &["preparing", "ready"])
                                            && (!truthy(&input.get("sessions"))
                                                || includes(
                                                    &input.get("sessions"),
                                                    &prop(&prop(&value, "scope")?, "sessionID")?,
                                                    "input.sessions",
                                                )?)
                                    }
                                    "pendingCleanup" => {
                                        // Include pre-marker terminal records to recover existing installations.
                                        !truthy(&prop(&value, "cleaned")?)
                                            && one_of(
                                                &value.get("state"),
                                                &["published", "cancelled"],
                                            )
                                    }
                                    _ => seq_str(&prop(&value, "state")?, "prepared"),
                                };
                                if keep {
                                    found.borrow_mut().push(value);
                                }
                                Ok(true)
                            })
                            .await?;
                            let entries = entries.borrow().clone();
                            Ok(Resolution::Value(W::Array(entries)))
                        })))
                    }),
                    LockedOptions::default(),
                )))
            }
            "executionOutcomes" => {
                let directory = prop(&input, "directory")?;
                Ok(Resolution::Promise(ledger.locked(
                    &ctx,
                    &label,
                    &directory,
                    body(move |ctx, repo| execution_outcomes(ctx, repo, &input)),
                    LockedOptions {
                        require_existing: true,
                        ..LockedOptions::default()
                    },
                )))
            }
            "capturedSessionState" => {
                let directory = prop(&input, "directory")?;
                Ok(Resolution::Promise(ledger.snapshot_or_locked(
                    &ctx,
                    &label,
                    &directory,
                    body(move |ctx, repo| captured_session_state(ctx, repo, &input)),
                    LockedOptions {
                        require_existing: true,
                        ..LockedOptions::default()
                    },
                )))
            }
            "pendingPromptBoundary" => {
                let directory = prop(&input, "directory")?;
                Ok(Resolution::Promise(ledger.snapshot_or_locked(
                    &ctx,
                    &label,
                    &directory,
                    body(move |ctx, repo| {
                        let (ctx, input) = (ctx.clone(), input.clone());
                        Ok(Resolution::Promise(async_fn(async move {
                            let Some(repo) = repo else {
                                return Ok(Resolution::Value(W::Null));
                            };
                            let prompt = repo
                                .get(
                                    &ctx,
                                    key(
                                        "prompts",
                                        &pair(&input.get("sessionID"), &input.get("userMessageID")),
                                    )?,
                                )
                                .await?;
                            Ok(Resolution::Value(if truthy(&prompt.get("provisional")) {
                                prompt
                            } else {
                                W::Null
                            }))
                        })))
                    }),
                    LockedOptions {
                        require_existing: true,
                        ..LockedOptions::default()
                    },
                )))
            }
            "nativeShellContinuations" | "nativeExecutionContinuations" => {
                let method = method.to_owned();
                Ok(Resolution::Promise(async_fn(async move {
                    let directory = prop(&input, "directory")?;
                    let rows = ledger
                        .native_deferred_continuations(&ctx, &label, &directory)
                        .await?;
                    let W::Array(rows) = rows else {
                        return Ok(Resolution::Value(W::Array(Vec::new())));
                    };
                    let mut out = Vec::new();
                    // port: for-of over an awaited value (`(await …).filter(…)`)
                    for row in rows {
                        let operation = row.get("operation");
                        if method == "nativeShellContinuations" {
                            if starts_with(&operation, "shell.complete:", "row.operation")? {
                                out.push(row);
                            }
                        } else if seq_str(&operation, "execution.wake") {
                            out.push(row.get("sessionID"));
                        }
                    }
                    Ok(Resolution::Value(W::Array(out)))
                })))
            }
            "drain" => Ok(Resolution::Promise(ledger.drain())),
            _ => {
                let directory = prop(&input, "directory")?;
                let fn_ = snapshot_body(method, input)?;
                Ok(Resolution::Promise(ledger.snapshot_or_locked(
                    &ctx,
                    &label,
                    &directory,
                    fn_,
                    LockedOptions::default(),
                )))
            }
        }
    }

    /// `projectDirectories()`: an async function.
    fn project_directories(self: &Rc<Self>, ctx: &Ctx) -> WPromise {
        let (ledger, ctx) = (self.clone(), ctx.clone());
        async_fn(async move {
            let mut directories = Vec::new();
            let listed = nfs::readdir_with_file_types(&ledger.storage)
                .then(
                    |entries| Ok(Resolution::Value(entries)),
                    |cause| {
                        if code_of(&cause) == "ENOENT" {
                            Ok(Resolution::Value(Vec::new()))
                        } else {
                            Err(cause)
                        }
                    },
                )
                .await?;
            // port: for-of over an awaited value
            for entry in listed {
                let named = entry.name.len() == 64
                    && entry
                        .name
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
                if !entry.is_directory() || !named {
                    continue;
                }
                let root = odb::join(&[&ledger.storage, &entry.name]);
                let db = open_change_store(
                    &ctx,
                    &root,
                    &odb::join(&[&root, "git"]),
                    StoreOptions::default(),
                )
                .await?;
                let meta = db.get(&ctx, &text("meta.json")).await?;
                if matches!(meta.get("version"), W::Number(version) if version == 1.0) {
                    let directory = match meta.get("directory") {
                        W::Undefined | W::Null => text(""),
                        other => other,
                    };
                    if path_arg(&directory)?.starts_with('/') {
                        directories.push(meta.get("directory"));
                    }
                }
            }
            Ok(Resolution::Value(W::Array(directories)))
        })
    }

    /// `nativeDeferredContinuations(input)`: a snapshot read.
    fn native_deferred_continuations(
        self: &Rc<Self>,
        ctx: &Ctx,
        label: &Label,
        directory: &W,
    ) -> WPromise {
        self.snapshot_or_locked(
            ctx,
            label,
            directory,
            body(|ctx, repo| {
                let (ctx, repo) = (ctx.clone(), repo.expect("a ledger"));
                Ok(Resolution::Promise(async_fn(async move {
                    let result = Rc::new(RefCell::new(Vec::new()));
                    let found = result.clone();
                    each_entry(&ctx, &repo, "sessions", move |session: W| {
                        let admission = prop(&session, "nativeAdmission")?;
                        let operations = match admission.get("continuations") {
                            W::Undefined | W::Null => W::Array(Vec::new()),
                            other => other,
                        };
                        for operation in for_of(&operations)? {
                            if starts_with(&operation, "shell.complete:", "operation")?
                                || seq_str(&operation, "execution.wake")
                            {
                                if found.borrow().len() >= 4096 {
                                    return Err(change_error(
                                        "native_continuation_recovery_unbounded",
                                        409.0,
                                    ));
                                }
                                found.borrow_mut().push(object(vec![
                                    ("sessionID", session.get("id")),
                                    ("operation", operation),
                                ]));
                            }
                        }
                        Ok(true)
                    })
                    .await?;
                    let rows = result.borrow().clone();
                    Ok(Resolution::Value(W::Array(rows)))
                })))
            }),
            LockedOptions::default(),
        )
    }

    /// `drain()`: every queue tail, retiring standby or view disposal
    /// (`views.rs`), maintenance run and loose-object check settled.
    /// Preparations and settlements are always empty here (no method that
    /// starts one is ported), and so are this runtime's prepared baselines.
    fn drain(self: &Rc<Self>) -> WPromise {
        // `[...preparations.values(), ...settlements.values(), ...queues.values(), ...retiring, …]`.
        let mut items: Vec<Resolution<W, W>> = self
            .lease_work()
            .into_iter()
            .map(Resolution::Promise)
            .collect();
        items.extend(
            self.queues
                .borrow()
                .values()
                .into_iter()
                .map(Resolution::Promise),
        );
        // `[...maintenanceStates.values()].flatMap((state) => [state.running, state.check]).filter(Boolean)`.
        items.extend(self.retiring().into_iter().map(Resolution::Promise));
        for state in self.maintenance.borrow().values() {
            if let Some(running) = state.running.borrow().clone() {
                items.push(Resolution::Promise(running));
            }
            if let Some(check) = state.check.borrow().clone() {
                items.push(Resolution::Promise(check));
            }
        }
        let ledger = self.clone();
        Promise::all_settled(items).then_ok(move |settled| {
            // Shutdown: this runtime's prepared baselines go with it.
            ledger.forget_own_baselines();
            let rows = settled
                .into_iter()
                .map(|outcome| match outcome {
                    Ok(value) => object(vec![("status", text("fulfilled")), ("value", value)]),
                    Err(reason) => object(vec![("status", text("rejected")), ("reason", reason)]),
                })
                .collect();
            Ok(Resolution::Value(W::Array(rows)))
        })
    }
}

/// `executionOutcomes`' transaction body.
fn execution_outcomes(ctx: &Ctx, repo: Option<Repo>, input: &W) -> Ret {
    let (ctx, input) = (ctx.clone(), input.clone());
    Ok(Resolution::Promise(async_fn(async move {
        let session_id = input.get("sessionID");
        let calls = input.get("calls");
        let valid = valid_id(&session_id)
            && match &calls {
                W::Array(items) => {
                    let mut ok = items.len() <= 10_000;
                    if ok {
                        for call in items {
                            let bad = !valid_id(&prop(call, "callID")?)
                                || !valid_id(&call.get("messageID"))
                                || (!call.get("tool").is_undefined()
                                    && !matches!(call.get("tool"), W::String(_)));
                            if bad {
                                ok = false;
                                break;
                            }
                        }
                    }
                    ok
                }
                _ => false,
            };
        if !valid {
            return Err(change_error("invalid_capture_identity", 409.0));
        }
        let W::Array(calls) = calls else {
            unreachable!("checked above")
        };
        let Some(repo) = repo else {
            let rows = calls
                .iter()
                .map(|call| {
                    object(vec![
                        ("sessionID", session_id.clone()),
                        ("messageID", call.get("messageID")),
                        ("callID", call.get("callID")),
                        ("outcome", text("uncertain")),
                    ])
                })
                .collect();
            return Ok(Resolution::Value(W::Array(rows)));
        };
        let mut outcomes = Vec::new();
        // port: for-of over an awaited value
        for call in &calls {
            let (message_id, call_id) = (call.get("messageID"), call.get("callID"));
            let scope_key = pair(&session_id, &call_id);
            let cancelled = repo.get(&ctx, key("cancelled-calls", &scope_key)?).await?;
            let pointer = repo.get(&ctx, key("calls", &scope_key)?).await?;
            let token = pointer.get("token");
            let lease = if truthy(&token) {
                repo.get(&ctx, key("leases", &token)?).await?
            } else {
                W::Null
            };
            let mut outcome = "uncertain";
            if truthy(&lease) && seq_str(&lease.get("directory"), &repo.logical_directory) {
                let scope = prop(&lease, "scope")?;
                if seq(&prop(&scope, "sessionID")?, &session_id)
                    && seq(&prop(&scope, "messageID")?, &message_id)
                    && seq(&prop(&scope, "callID")?, &call_id)
                    && seq_str(&lease.get("state"), "published")
                {
                    outcome = "finished";
                }
            }
            if outcome != "finished"
                && never_started_call(
                    call,
                    &session_id,
                    &repo.logical_directory,
                    &pointer,
                    &lease,
                    &cancelled,
                )?
            {
                outcome = "never_started";
            }
            let effect = pointer.get("effect");
            let trusted = outcome == "finished"
                && matches!(effect.get("version"), W::Number(version) if version == 1.0)
                && seq_str(&prop(&effect, "effect")?, "read-only")
                && seq(&pointer.get("effectScope").get("sessionID"), &session_id)
                && seq(
                    &prop(&pointer.get("effectScope"), "messageID")?,
                    &message_id,
                )
                && seq(&prop(&pointer.get("effectScope"), "callID")?, &call_id)
                && seq(&prop(&effect, "tool")?, &call.get("tool"));
            let covered_by = if seq_str(&lease.get("state"), "published")
                && seq_str(&prop(&lease, "directory")?, &repo.logical_directory)
            {
                let scope = prop(&lease, "scope")?;
                let lease_call = prop(&scope, "callID")?;
                if seq(&prop(&scope, "sessionID")?, &session_id)
                    && seq(&prop(&scope, "messageID")?, &message_id)
                    && !seq(&lease_call, &call_id)
                    && valid_id(&lease_call)
                {
                    Some(lease_call)
                } else {
                    None
                }
            } else {
                None
            };
            let mut row = Obj::new();
            row.put("sessionID", session_id.clone());
            row.put("messageID", message_id);
            row.put("callID", call_id);
            row.put("outcome", text(outcome));
            if trusted {
                row.put("effect", prop(&effect, "effect")?);
            }
            if let Some(covered) = covered_by.filter(truthy) {
                row.put("coveredBy", covered);
            }
            outcomes.push(W::Object(row));
        }
        Ok(Resolution::Value(W::Array(outcomes)))
    })))
}

/// `capturedSessionState`'s transaction body.
fn captured_session_state(ctx: &Ctx, repo: Option<Repo>, input: &W) -> Ret {
    let (ctx, input) = (ctx.clone(), input.clone());
    Ok(Resolution::Promise(async_fn(async move {
        let Some(repo) = repo else {
            return Ok(Resolution::Value(object(vec![
                ("captured", W::Bool(false)),
                ("pending", W::Bool(false)),
            ])));
        };
        let session = repo
            .get(&ctx, key("sessions", &input.get("sessionID"))?)
            .await?;
        let mut pending = truthy(&session.get("pending"));
        if !pending && !seq_str(&input.get("pendingScope"), "session") {
            each_entry(&ctx, &repo, "transactions", |value| {
                if seq_str(&prop(&value, "state")?, "prepared") {
                    pending = true;
                    return Ok(false);
                }
                Ok(true)
            })
            .await?;
        }
        let mut out = Obj::new();
        out.put("captured", W::Bool(truthy(&session)));
        out.put("pending", W::Bool(pending));
        if truthy(&session) && !pending {
            out.put("generation", prop(&session, "generation")?);
        }
        Ok(Resolution::Value(W::Object(out)))
    })))
}

/// The transaction bodies of the snapshot reads that take no options.
fn snapshot_body(method: &str, input: W) -> Result<Body, W> {
    let method = method.to_owned();
    Ok(body(move |ctx, repo| {
        let (ctx, repo, input) = (ctx.clone(), repo.expect("a ledger"), input.clone());
        match method.as_str() {
            // `repo => repo.db.get(key('native-removals', input.intentID))`: not async.
            "nativeRemoval" => Ok(Resolution::Promise(
                repo.get(&ctx, key("native-removals", &input.get("intentID"))?),
            )),
            "nativeAdmissionState" => Ok(Resolution::Promise(async_fn(async move {
                if !valid_id(&input.get("sessionID")) {
                    return Err(change_error("invalid_capture_identity", 400.0));
                }
                Ok(Resolution::Promise(native_admission(
                    &ctx,
                    &repo,
                    &input.get("sessionID"),
                )))
            }))),
            "nativeRemovals" => Ok(Resolution::Promise(async_fn(async move {
                let mut result = Vec::new();
                each_entry(&ctx, &repo, "native-removals", |value| {
                    if !seq_str(&prop(&value, "state")?, "completed") {
                        result.push(value);
                    }
                    Ok(true)
                })
                .await?;
                Ok(Resolution::Value(W::Array(result)))
            }))),
            "nativeRetentionHolds" => Ok(Resolution::Promise(async_fn(async move {
                let mut result = Vec::new();
                let owner = input.get("ownerID");
                each_entry(&ctx, &repo, "sessions", |session| {
                    let admission = prop(&session, "nativeAdmission")?;
                    let holds = match admission.get("holds") {
                        W::Undefined | W::Null => W::Array(Vec::new()),
                        other => other,
                    };
                    for hold in for_of(&holds)? {
                        if seq(&prop(&hold, "ownerID")?, &owner)
                            && truthy(&hold.get("retentionInstanceID"))
                        {
                            if result.len() >= 512 {
                                return Err(change_error("native_retention_tree_unbounded", 409.0));
                            }
                            let mut copy = Obj::new();
                            spread_into(&mut copy, &hold);
                            copy.put("sessionID", session.get("id"));
                            copy.put(
                                "revision",
                                prop(&session, "nativeAdmission")?.get("revision"),
                            );
                            result.push(W::Object(copy));
                        }
                    }
                    Ok(true)
                })
                .await?;
                Ok(Resolution::Value(W::Array(result)))
            }))),
            "nativeContinuations" => Ok(Resolution::Promise(async_fn(async move {
                let session = repo
                    .get(&ctx, key("sessions", &input.get("sessionID"))?)
                    .await?;
                let continuations = match session.get("nativeAdmission").get("continuations") {
                    W::Undefined | W::Null => W::Array(Vec::new()),
                    other => other,
                };
                Ok(Resolution::Value(W::Array(spread_array(&continuations)?)))
            }))),
            "nativeTransactionHolds" => Ok(Resolution::Promise(native_transaction_holds(
                &ctx, &repo, &input,
            ))),
            "nativeShellJob" => Ok(Resolution::Promise(async_fn(async move {
                let (session_id, job_id) = (input.get("sessionID"), input.get("jobID"));
                if !(valid_id(&session_id) && valid_id(&job_id)) {
                    return Err(change_error("invalid_capture_identity", 400.0));
                }
                let pointer = repo
                    .get(&ctx, key("native-shell-jobs", &pair(&session_id, &job_id))?)
                    .await?;
                let lease = if truthy(&pointer) {
                    repo.get(&ctx, key("leases", &prop(&pointer, "token")?)?)
                        .await?
                } else {
                    pointer
                };
                if !truthy(&lease)
                    || !seq(&prop(&prop(&lease, "scope")?, "sessionID")?, &session_id)
                    || !seq(&lease.get("nativeShellJob").get("jobID"), &job_id)
                {
                    return Err(change_error("native_shell_job_unavailable", 409.0));
                }
                let session = repo.get(&ctx, key("sessions", &session_id)?).await?;
                if !truthy(&session)
                    || !seq(&prop(&session, "generation")?, &prop(&lease, "generation")?)
                    || truthy(&session.get("pending"))
                {
                    return Err(change_error("execution_reverted", 409.0));
                }
                Ok(Resolution::Value(lease))
            }))),
            "leaseForCall" => Ok(Resolution::Promise(async_fn(async move {
                let call = repo
                    .get(
                        &ctx,
                        key(
                            "calls",
                            &pair(&input.get("sessionID"), &input.get("callID")),
                        )?,
                    )
                    .await?;
                // Absence is only authoritative behind any queued reservation.
                if !truthy(&call) && repo.snapshot {
                    return Err(change_error("snapshot_lease_absent", 409.0));
                }
                let token = call.get("token");
                if truthy(&token) {
                    return Ok(Resolution::Promise(repo.get(&ctx, key("leases", &token)?)));
                }
                Ok(Resolution::Value(W::Null))
            }))),
            "viewFreshness" => Ok(Resolution::Promise(async_fn(async move {
                let token = input.get("token");
                let lease = if matches!(&token, W::String(text) if !text.is_empty()) {
                    repo.get(&ctx, key("leases", &token)?).await?
                } else {
                    W::Null
                };
                if !truthy(&lease) || !one_of(&lease.get("state"), &["preparing", "ready"]) {
                    return Ok(Resolution::Value(object(vec![("state", text("unknown"))])));
                }
                if seq_str(&lease.get("preparation"), "read-only") {
                    return Ok(Resolution::Value(object(vec![
                        ("state", text("fresh")),
                        ("behind", W::Number(0.0)),
                    ])));
                }
                let lease_epoch = lease.get("fileEpoch");
                if !is_safe_integer(&lease_epoch) {
                    return Ok(Resolution::Value(object(vec![("state", text("unknown"))])));
                }
                let epoch = match repo.meta.borrow().get("fileEpoch") {
                    W::Undefined | W::Null => W::Number(0.0),
                    other => other,
                };
                let behind = js_max(0.0, to_number(&epoch) - to_number(&lease_epoch));
                let stale = !(behind.is_nan() || behind == 0.0);
                Ok(Resolution::Value(object(vec![
                    ("state", text(if stale { "stale" } else { "fresh" })),
                    ("behind", W::Number(behind)),
                ])))
            }))),
            "executionReceipt" => Ok(Resolution::Promise(execution_receipt(&ctx, &repo, &input))),
            other => unreachable!("{other} is not a snapshot read"),
        }
    }))
}

/// `nativeTransactionHolds`' transaction body: an async function.
fn native_transaction_holds(ctx: &Ctx, repo: &Repo, input: &W) -> WPromise {
    let (ctx, repo, input) = (ctx.clone(), repo.clone(), input.clone());
    async_fn(async move {
        let mut result: Vec<(W, W)> = Vec::new();
        let owner = input.get("ownerID");
        let entries = agen::for_await(repo.db.entries(&ctx, &text("sessions")));
        while let Some(entry) = entries.next().await? {
            let session = entry.get("value");
            let step: Result<(), W> = async {
                let admission = prop(&session, "nativeAdmission")?;
                let holds = match admission.get("holds") {
                    W::Undefined | W::Null => W::Array(Vec::new()),
                    other => other,
                };
                // port: for-of over an awaited value
                for hold in for_of(&holds)? {
                    if !seq(&prop(&hold, "ownerID")?, &owner) || !truthy(&hold.get("transactionID"))
                    {
                        continue;
                    }
                    let tx = repo
                        .get(&ctx, key("transactions", &hold.get("transactionID"))?)
                        .await?;
                    if truthy(&tx)
                        && one_of(&tx.get("state"), &["committed", "cancelled"])
                        && includes(&prop(&tx, "members")?, &prop(&session, "id")?, "tx.members")?
                    {
                        result.push((tx.get("id"), tx.get("members")));
                    }
                }
                Ok(())
            }
            .await;
            if let Err(reason) = step {
                return Err(entries.close_throw(reason).await);
            }
        }
        let mut unique: Vec<W> = Vec::new();
        // port: for-of over an awaited value (`result.filter(…)`, no await in it)
        for (index, (id, sessions)) in result.iter().enumerate() {
            let first = result.iter().position(|(candidate, _)| seq(candidate, id));
            if first == Some(index) {
                unique.push(object(vec![
                    ("transactionID", id.clone()),
                    ("sessions", sessions.clone()),
                ]));
            }
        }
        Ok(Resolution::Value(W::Array(unique)))
    })
}

/// `executionReceipt`'s transaction body: an async function.
fn execution_receipt(ctx: &Ctx, repo: &Repo, input: &W) -> WPromise {
    let (ctx, repo, input) = (ctx.clone(), repo.clone(), input.clone());
    async_fn(async move {
        let token = input.get("token");
        let lease = repo.get(&ctx, key("leases", &token)?).await?;
        if !seq_str(&lease.get("state"), "published") {
            return Err(change_error("execution_unavailable", 409.0));
        }
        let mut files = Vec::new();
        let mut prefix = js("publications/");
        prefix.push_units(to_js_string(&token).units());
        prefix.push_str("/files");
        let rows = agen::for_await(repo.db.list(&ctx, &W::String(prefix)));
        while let Some(file) = rows.next().await? {
            let step: Result<(), W> = async {
                let path = odb::join(&[&repo.directory, &path_arg(&prop(&file, "path")?)?]);
                let before =
                    await_call(receipt_content(&ctx, &repo.root, &prop(&file, "before")?)).await?;
                let after =
                    await_call(receipt_content(&ctx, &repo.root, &prop(&file, "after")?)).await?;
                files.push(object(vec![
                    ("path", text(&path)),
                    ("before", before),
                    ("after", after),
                ]));
                Ok(())
            }
            .await;
            if let Err(reason) = step {
                return Err(rows.close_throw(reason).await);
            }
        }
        let mut out = Obj::new();
        spread_into(&mut out, &prop(&lease, "scope")?);
        out.put("directory", lease.get("directory"));
        out.put("source", text("confined-execution"));
        out.put("complete", W::Bool(true));
        out.put("files", W::Array(files));
        out.put("createdAt", lease.get("reservedAt"));
        out.put(
            "publicationSequence",
            prop(&prop(&lease, "result")?, "sequence")?,
        );
        let result = lease.get("result");
        if truthy(&result.get("outcome")) {
            out.put("outcome", result.get("outcome"));
            out.put("conflicts", result.get("conflicts"));
        }
        Ok(Resolution::Value(W::Object(out)))
    })
}

// --- the runtime ----------------------------------------------------------------

/// The product's runtime with the read-only methods ported.
pub struct LedgerRuntime(pub Rc<Ledger>);

impl Runtime for LedgerRuntime {
    fn methods(&self) -> Vec<JsStr> {
        crate::methods::METHODS
            .iter()
            .map(|name| JsStr::from(*name))
            .collect()
    }

    fn call(&self, method: &JsStr, args: Vec<W>, ctx: Ctx, _scope: Scope) -> Ret {
        let name = method.to_string_lossy();
        if name == "maintainLedger" {
            let input = args.into_iter().next().unwrap_or(W::Undefined);
            // `lockOperation.run({ operation: name, sessionID: input?.sessionID }, …)`.
            let label = Label {
                operation: js("maintainLedger"),
                session_id: input.get("sessionID"),
            };
            return self
                .0
                .maintain_ledger_method(&input, ctx, label)
                .map(Resolution::Promise);
        }
        if name == "warm" {
            let input = args.into_iter().next().unwrap_or(W::Undefined);
            let label = Label {
                operation: js("warm"),
                session_id: input.get("sessionID"),
            };
            return Ok(Resolution::Promise(self.0.warm(&input, ctx, label)));
        }
        if name == "previewFileRestore" {
            let input = args.into_iter().next().unwrap_or(W::Undefined);
            let label = Label {
                operation: js("previewFileRestore"),
                session_id: input.get("sessionID"),
            };
            return self
                .0
                .preview_file_restore(&input, ctx, label)
                .map(Resolution::Promise);
        }
        if name == "restoreForeign" {
            let input = args.into_iter().next().unwrap_or(W::Undefined);
            let label = Label {
                operation: js("restoreForeign"),
                session_id: input.get("sessionID"),
            };
            return self
                .0
                .restore_foreign(&input, ctx, label)
                .map(Resolution::Promise);
        }
        if name == "prewarmView" {
            let input = args.into_iter().next().unwrap_or(W::Undefined);
            return Ok(Resolution::Promise(self.0.prewarm_view(&input, ctx)));
        }
        if LEASE_METHODS.contains(&name.as_str()) {
            let input = args.into_iter().next().unwrap_or(W::Undefined);
            // `lockOperation.run({ operation: name, sessionID: input?.sessionID }, …)`.
            let label = Label {
                operation: js(&name),
                session_id: input.get("sessionID"),
            };
            let ledger = &self.0;
            return match name.as_str() {
                "registerPrompt" => ledger
                    .register_prompt(&input, ctx, label)
                    .map(Resolution::Promise),
                "reservePromptBoundary" => ledger
                    .reserve_prompt_boundary(&input, ctx, label)
                    .map(Resolution::Promise),
                "registerChild" => ledger
                    .register_child(&input, ctx, label)
                    .map(Resolution::Promise),
                "reserve" => Ok(Resolution::Promise(ledger.reserve(&input, ctx, label))),
                "prepare" => ledger.prepare(Rc::new(RefCell::new(input)), ctx, label),
                "begin" => Ok(Resolution::Promise(ledger.begin(&input, ctx, label))),
                "claimLease" => ledger
                    .claim_lease(&input, ctx, label)
                    .map(Resolution::Promise),
                "aliasCalls" => ledger
                    .alias_calls(&input, ctx, label)
                    .map(Resolution::Promise),
                "cancelLease" => ledger
                    .cancel_lease(&input, ctx, label)
                    .map(Resolution::Promise),
                "cancelUnstartedCall" => ledger
                    .cancel_unstarted_call(&input, ctx, label)
                    .map(Resolution::Promise),
                "finish" => ledger.finish(&input, ctx, label),
                _ => Ok(Resolution::Promise(
                    ledger.cleanup_lease(&input, ctx, label),
                )),
            };
        }
        if TRANSACTION_METHODS.contains(&name.as_str()) {
            let input = args.into_iter().next().unwrap_or(W::Undefined);
            // `lockOperation.run({ operation: name, sessionID: input?.sessionID }, …)`.
            let label = Label {
                operation: js(&name),
                session_id: input.get("sessionID"),
            };
            let ledger = &self.0;
            let started = match name.as_str() {
                "prepareRevert" => ledger.prepare_revert(&input, ctx, label),
                "settleRevert" => ledger.settle_revert(&input, ctx, label),
                "prepareRedo" => ledger.prepare_redo(&input, ctx, label),
                "prepareFileRestore" => ledger.prepare_file_restore(&input, ctx, label),
                "transaction" => ledger.transaction(&input, ctx, label),
                _ => ledger.update_transaction(&input, ctx, label),
            };
            return started.map(Resolution::Promise);
        }
        if NATIVE_METHODS.contains(&name.as_str()) {
            let input = args.into_iter().next().unwrap_or(W::Undefined);
            // `lockOperation.run({ operation: name, sessionID: input?.sessionID }, …)`.
            let label = Label {
                operation: js(&name),
                session_id: input.get("sessionID"),
            };
            let ledger = &self.0;
            let started = match name.as_str() {
                "finishDirect" => return ledger.finish_direct(&input, ctx, label),
                "admitDirect" => ledger.admit_direct(&input, ctx, label),
                "assertAdmission" => ledger.assert_admission(&input, ctx, label),
                "registerNativeSession" => ledger.register_native_session(&input, ctx, label),
                "holdNativeAdmission" => ledger.hold_native_admission(&input, ctx, label),
                "releaseNativeAdmission" => ledger.release_native_admission(&input, ctx, label),
                "recoverNativeTransientHolds" => {
                    ledger.recover_native_transient_holds(&input, ctx, label)
                }
                "beginNativeRemoval" => ledger.begin_native_removal(&input, ctx, label),
                "recoverNativeRemovalOwnership" => {
                    ledger.recover_native_removal_ownership(&input, ctx, label)
                }
                "abandonQuietNativeRemoval" => {
                    ledger.abandon_quiet_native_removal(&input, ctx, label)
                }
                "commitNativeRemoval" => ledger.commit_native_removal(&input, ctx, label),
                // `input => commitNativeRemoval({ ...input, prepareOnly: true })`.
                "prepareNativeRemovalMembers" => {
                    let mut spread = Obj::new();
                    spread_into(&mut spread, &input);
                    spread.set(js("prepareOnly"), W::Bool(true));
                    ledger.commit_native_removal(&W::Object(spread), ctx, label)
                }
                "stageNativeRemovalMember" => {
                    ledger.stage_native_removal_member(&input, ctx, label)
                }
                "acknowledgeNativeRemoval" => ledger.acknowledge_native_removal(&input, ctx, label),
                "completeNativeRemoval" => ledger.complete_native_removal(&input, ctx, label),
                "deferNativeContinuation" => ledger.defer_native_continuation(&input, ctx, label),
                "acknowledgeNativeContinuation" => {
                    ledger.acknowledge_native_continuation(&input, ctx, label)
                }
                "bindNativeShellJob" => ledger.bind_native_shell_job(&input, ctx, label),
                "bindNativeShellNotification" => {
                    ledger.bind_native_shell_notification(&input, ctx, label)
                }
                _ => ledger.acknowledge_native_shell_completion(&input, ctx, label),
            };
            return started.map(Resolution::Promise);
        }
        if PORTED.contains(&name.as_str()) {
            return self.0.read_only(&name, args, ctx);
        }
        // An async function that throws: a promise rejected at once.
        Ok(Resolution::Promise(Promise::reject(unimplemented_error())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `equal` and `permissions` were: each property read with `get`.
    fn permissions_reference(entry: &W) -> Option<W> {
        if !truthy(entry) || truthy(&entry.get("deleted")) || seq_str(&entry.get("mode"), "120000")
        {
            return None;
        }
        match entry.get("permissions") {
            W::Undefined | W::Null => Some(W::Number(if seq_str(&entry.get("mode"), "100755") {
                f64::from(0o755u32)
            } else {
                f64::from(0o644u32)
            })),
            other => Some(other),
        }
    }

    fn equal_reference(a: &W, b: &W) -> bool {
        let or_null = |value: W| if value.is_undefined() { W::Null } else { value };
        seq(&or_null(a.get("hash")), &or_null(b.get("hash")))
            && seq(&or_null(a.get("mode")), &or_null(b.get("mode")))
            && match (permissions_reference(a), permissions_reference(b)) {
                (None, None) => true,
                (Some(x), Some(y)) => seq(&x, &y),
                _ => false,
            }
    }

    /// One pass over an entry reads what `get` reads, for entries of every
    /// shape the records hold and some they never do.
    #[test]
    fn an_entry_read_in_one_pass_compares_as_before() {
        let mut entries = vec![
            W::Undefined,
            W::Null,
            W::Bool(true),
            W::string("x"),
            W::object(vec![]),
            W::Error(Rc::new(crate::value::status_error("e", 1.0))),
        ];
        let hashes = [W::Undefined, W::Null, W::string("h1"), W::string("h2")];
        let modes = [
            W::Undefined,
            W::string("100644"),
            W::string("100755"),
            W::string("120000"),
        ];
        let deleted = [W::Undefined, W::Bool(false), W::Bool(true)];
        let modes_set = [W::Undefined, W::Null, W::Number(420.0), W::Number(493.0)];
        for hash in &hashes {
            for mode in &modes {
                for deleted in &deleted {
                    for permission in &modes_set {
                        let mut properties = vec![("size", W::Number(3.0))];
                        for (key, value) in [
                            ("permissions", permission),
                            ("hash", hash),
                            ("deleted", deleted),
                            ("mode", mode),
                        ] {
                            if !value.is_undefined() {
                                properties.push((key, value.clone()));
                            }
                        }
                        entries.push(W::object(properties));
                    }
                }
            }
        }
        for a in &entries {
            assert_eq!(
                format!("{:?}", permissions(a)),
                format!("{:?}", permissions_reference(a))
            );
            for b in &entries {
                assert_eq!(equal(a, b), equal_reference(a, b), "{a:?} {b:?}");
            }
        }
    }
}
