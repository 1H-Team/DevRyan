//! The plans route group's storage core, `packages/web/server/lib/plans/revisions.js`
//! (`resolveSessionPlanRevision`, `readPlanRevision`, `writePlanRevision`)
//! and the pure helpers it imports (`createProjectIdFromPath` of
//! `lib/projects/project-id.js`, `resolvePlanProjectStorageId` of
//! `@devryan/shared-runtime/lib/plan-storage-id.js`, `sanitizePlanPathSegment`),
//! reproduced byte for byte. **Nothing calls it and it is not shipped.**
//!
//! The lock and the file-system calls are not written again here: three of
//! the native ledger's own source files are compiled in by path, never
//! copied, as `crates/js-layer` compiles the ledger's JavaScript layers:
//!
//! - `fs`: `packages/harness-runtime/native/ledger/ledger-io/src/fs.rs`, the
//!   primitives exactly as libuv makes them for Node (and all of this
//!   crate's `unsafe` code);
//! - `path`: `.../ledger-io/src/path.rs`, `path.posix`;
//! - `atomic`: `.../ledger-io/src/atomic.rs`, `withCrossProcessFileLock` of
//!   `packages/harness-runtime/lib/atomic-file.js`, proven against Node by
//!   the ledger's differential (plan package L2).
//!
//! `atomic` imports `ledger_core::js`; the alias below makes that the
//! workspace's `devryan-js-layer`, which compiles the same ledger-core
//! directory by path. `rustfmt::skip` keeps this workspace's formatting off
//! the ledger's files, and `dead_code` is allowed because the ledger uses
//! what this crate does not. Their unit tests need the ledger's other
//! modules and run in the ledger's workspace, so this library has no
//! unit-test target (its tests are under `tests/`).
//!
//! Written here: [`text`] (the JavaScript string and number semantics the
//! core reads its arguments with), [`sha256`] and [`store`] (the three
//! functions).

extern crate devryan_js_layer as ledger_core;

#[allow(dead_code)]
#[rustfmt::skip]
#[path = "../../../../harness-runtime/native/ledger/ledger-io/src/fs.rs"]
pub mod fs;

#[allow(dead_code)]
#[rustfmt::skip]
#[path = "../../../../harness-runtime/native/ledger/ledger-io/src/path.rs"]
pub mod path;

#[allow(dead_code)]
#[rustfmt::skip]
#[path = "../../../../harness-runtime/native/ledger/ledger-io/src/atomic.rs"]
pub mod atomic;

pub mod sha256;
pub mod store;
pub mod text;

pub use ledger_core::js;
pub use store::{
    Error, Mark, NoHooks, PlanFs, PlanRead, ReadHandle, RealPlanFs, ResolveInput, Revision, WriteHooks, WriteKind, WriteOutcome, WriteRequest,
    read_plan_revision, resolve_session_plan_revision, write_plan_revision,
};
pub use text::Input;
