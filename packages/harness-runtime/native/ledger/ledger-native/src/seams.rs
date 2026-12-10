//! Test-only (`test-hooks`): the seams the differential tests observe the
//! product's code through (the twin of `seams_off.rs`, whose functions do
//! nothing and are what the product is built with).
#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use ledger_core::js::JsStr;

use crate::value::W;

thread_local! {
    /// How many `filehandle.sync()` calls this thread made.
    static SYNC_CALLS: Cell<u64> = const { Cell::new(0) };
    /// How often each crash point was reached (and, with an arm file, since it appeared).
    static CRASH_COUNTS: RefCell<HashMap<String, (u64, u64)>> = RefCell::new(HashMap::new());
    /// The identifier protocol's draws per `<call>:<site>`.
    static ID_DRAWS: RefCell<HashMap<String, u64>> = RefCell::new(HashMap::new());
}

/// A random identifier drawn at a named site of the identifier protocol
/// (`scripts/ledger-dual-run/dual-run-ids.cjs`, docs/TESTING.md
/// "Identifiers and time"): with `LEDGER_DUAL_RUN_IDS=<seed>` the nth draw
/// at `site` during seam call `call` (the `id` of the `call` message whose
/// work draws it, else `background`) is `sha256("<seed>:<call>:<site>:<n>")`
/// laid out as a UUID with the version nibble 4 and the variant nibble 8;
/// without it, `crypto.randomUUID()`.
pub fn draw_uuid(site: &str) -> String {
    let Ok(seed) = std::env::var("LEDGER_DUAL_RUN_IDS") else {
        return crate::node::odb::random_uuid();
    };
    if seed.is_empty() {
        return crate::node::odb::random_uuid();
    }
    let call = match crate::proto::frame_cause() {
        W::Number(id) => ledger_core::js::number_to_string(id),
        W::String(id) => id.to_string_lossy(),
        _ => String::from("background"),
    };
    let kind = format!("{call}:{site}");
    let n = ID_DRAWS.with(|draws| {
        let mut draws = draws.borrow_mut();
        let count = draws.entry(kind).or_insert(0);
        *count += 1;
        *count
    });
    let hex = crate::node::odb::sha256_hex(format!("{seed}:{call}:{site}:{n}").as_bytes());
    format!(
        "{}-{}-4{}-8{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    )
}

/// A `filehandle.sync()` call made (`node::fs`).
pub fn sync_called() {
    SYNC_CALLS.with(|calls| calls.set(calls.get() + 1));
}

/// How many `filehandle.sync()` calls this thread made.
pub fn sync_calls() -> u64 {
    SYNC_CALLS.with(Cell::get)
}

/// The object directory's handle opened (`durability`): the store's and the
/// object store's shims, whichever a test turned on.
pub fn durability_opened(directory: &str) {
    crate::store_program::durability_opened(directory);
    crate::object_program::handle_opened(directory);
}

/// The outcome of the object directory's `sync` or `close` (`durability`),
/// as the durability tests' shims give it.
pub fn durability_outcome(op: &str, directory: &str, outcome: Result<(), W>) -> Result<(), W> {
    let outcome = crate::store_program::durability_outcome(op, directory, outcome);
    crate::object_program::handle_outcome(op, directory, outcome)
}

/// A content object's temporary opened (`objects`).
pub fn content_opened(temporary: &str) {
    crate::object_program::handle_opened(temporary);
}

/// The outcome of a content object temporary's `sync` or `close` (`objects`).
pub fn content_outcome(op: &str, temporary: &str, outcome: Result<(), W>) -> Result<(), W> {
    crate::object_program::handle_outcome(op, temporary, outcome)
}

/// A content object temporary's link (`objects`): `ok` or the code it failed with.
pub fn content_linked(temporary: &str, outcome: &str) {
    crate::object_program::handle_linked(temporary, outcome);
}

/// An observed file's handle opened, read to its end or closed
/// (`objects`): the object store tests' change hook.
pub fn observation(event: &str, path: &str) {
    crate::object_program::observation(event, path);
}

/// A crash point of the dual-run harness (`LEDGER_DUAL_RUN_CRASH`, as its
/// JavaScript preload reads it: `{point, nth, marker, armFile}`): at the
/// `nth` time `point` is reached (counted from when `armFile` exists, if
/// given), unless `marker` already exists, the point and its count are
/// written to `marker` and the process is killed with SIGKILL; the calling
/// thread then never returns.
pub fn crash_point(point: &str) {
    let Ok(text) = std::env::var("LEDGER_DUAL_RUN_CRASH") else {
        return;
    };
    let Ok(spec) = crate::git::json_parse(&JsStr::from(text.as_str())) else {
        return;
    };
    let field = |name: &str| match spec.get(name) {
        W::String(value) => Some(value.to_string_lossy()),
        _ => None,
    };
    let nth = match spec.get("nth") {
        W::Number(nth) => nth as u64,
        _ => 1,
    };
    let (Some(wanted), Some(marker)) = (field("point"), field("marker")) else {
        return;
    };
    // port: sync call (the arm file, as the preload's existsSync)
    let armed = field("armFile").map(|file| std::path::Path::new(&file).exists());
    let (n, since_armed) = CRASH_COUNTS.with(|counts| {
        let mut counts = counts.borrow_mut();
        let entry = counts.entry(point.to_owned()).or_insert((0, 0));
        entry.0 += 1;
        if armed == Some(true) {
            entry.1 += 1;
        }
        *entry
    });
    // port: sync call (the marker, as the preload's existsSync)
    if point != wanted || std::path::Path::new(&marker).exists() {
        return;
    }
    match armed {
        Some(false) => return,
        Some(true) if since_armed != nth => return,
        None if n != nth => return,
        _ => {}
    }
    let line = format!(
        "{{\"point\":\"{point}\",\"n\":{n},\"pid\":{},\"thread\":0}}\n",
        std::process::id()
    );
    // port: sync call (the marker, as the preload's writeFileSync)
    let _ = std::fs::write(&marker, line);
    // port: sync call (SIGKILL of this process, as the preload's process.kill)
    if ledger_io::fs::sys::kill(std::process::id() as i32, 9).is_err() {
        std::process::abort();
    }
    // The loop runs on a thread of its own (`process::run`). On macOS a
    // process-directed SIGKILL sent from a thread other than the main one
    // returns, and the caller runs on until the process is torn down: the
    // loop would carry on past the point (an owner lock's temporary removed
    // after `owner-lock:after`, as seen on the crash-point differential).
    // The preload's kill stops the JavaScript where it stands, so this
    // thread waits here for the end.
    loop {
        std::thread::park();
    }
}

/// The fault seams: what a test's `node:fs` spy did to the JavaScript
/// ledger's own calls. `DEVRYAN_LEDGER_FS_FAULTS` (read once; the host sets
/// it from its test-only `fsFaults` option) names the calls, comma
/// separated, among `lstat`, `statfs`, `mkdir`, `readdir`, `open` and
/// `writeFile` (a loose object's included). Each such call first posts
/// `fs-fault {id, op, path}` and waits, as the JavaScript awaited the spy,
/// for the host's `fs-fault-result {id, error?, value?}`: an `error` fails
/// the call with it, a `value` (`statfs`) reports its numeric fields,
/// anything else goes on.
struct Faults {
    out: Option<crate::proto::Writer>,
    next: u64,
    pending: HashMap<u64, crate::js::Resolvers<crate::node::fs::Fault, W>>,
}

thread_local! {
    static FAULTS: RefCell<Faults> = RefCell::new(Faults { out: None, next: 0, pending: HashMap::new() });
    static FAULT_OPS: Vec<String> = std::env::var("DEVRYAN_LEDGER_FS_FAULTS")
        .map(|ops| ops.split(',').filter(|op| !op.is_empty()).map(str::to_owned).collect())
        .unwrap_or_default();
}

/// Where the process writes its messages (`proto`): the fault requests go there too.
pub fn fault_writer(out: &crate::proto::Writer) {
    FAULTS.with(|faults| faults.borrow_mut().out = Some(out.clone()));
}

/// Whether the host asks to decide calls `op`.
pub fn fault_armed(op: &str) -> bool {
    FAULT_OPS.with(|ops| ops.iter().any(|armed| armed == op))
}

/// The host's decision on one call `op` of `path`, when it asks to decide them.
pub fn fs_fault(op: &str, path: &str) -> Option<crate::js::Promise<crate::node::fs::Fault, W>> {
    if !fault_armed(op) {
        return None;
    }
    let out = FAULTS.with(|faults| faults.borrow().out.clone())?;
    let (promise, resolvers) = crate::js::Promise::with_resolvers();
    let id = FAULTS.with(|faults| {
        let mut faults = faults.borrow_mut();
        faults.next += 1;
        let id = faults.next;
        faults.pending.insert(id, resolvers);
        id
    });
    let line = crate::codec::encode_line(&W::object(vec![
        ("type", W::string("fs-fault")),
        ("id", W::Number(id as f64)),
        ("op", W::string(op)),
        ("path", W::string(path)),
    ]))
    .expect("a fault request encodes");
    out(line);
    Some(promise)
}

/// Handles `fs-fault-result`; false for any other message.
pub fn fs_fault_result(kind: &str, message: &W) -> bool {
    use crate::node::fs::Fault;
    if kind != "fs-fault-result" {
        return false;
    }
    let W::Number(id) = message.get("id") else {
        return true;
    };
    let Some(resolvers) = FAULTS.with(|faults| faults.borrow_mut().pending.remove(&(id as u64)))
    else {
        return true;
    };
    match message.get("error") {
        W::Undefined | W::Null => {}
        error => {
            resolvers.reject(crate::wire::decode_wire_error(&error));
            return true;
        }
    }
    let value = message.get("value");
    let fields: Vec<(&'static str, f64)> = [
        "type", "bsize", "blocks", "bfree", "bavail", "files", "ffree",
    ]
    .into_iter()
    .filter_map(|field| match value.get(field) {
        W::Number(number) => Some((field, number)),
        _ => None,
    })
    .collect();
    resolvers.fulfill(if fields.is_empty() {
        Fault::Proceed
    } else {
        Fault::Report(fields)
    });
    true
}

/// The change service's stub: each method answered from the script of
/// `changes.open` (`stub::change_call`).
pub fn change_stub(
    method: &str,
    options: &W,
    args: Vec<W>,
    ctx: crate::ctx::Ctx,
    scope: crate::runtime::Scope,
    observers: std::rc::Rc<dyn crate::runtime::Observers>,
) -> Option<crate::Ret> {
    Some(crate::stub::change_call(
        method, options, args, ctx, scope, observers,
    ))
}
