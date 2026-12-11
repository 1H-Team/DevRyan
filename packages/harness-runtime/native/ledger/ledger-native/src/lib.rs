//! The native ledger's process (research file 28, sections 1 to 3; plan
//! packages L3d and L3e): the protocol, the execution context and the I/O
//! pool of the JavaScript ledger worker, with **only the read-only methods
//! implemented** (`ledger`). Every method of the product's runtime is
//! listed in `ready`; every mutating one fails with
//! `mutation_method_unimplemented`, so this build cannot serve the product;
//! nothing in the product starts it.
//!
//! - `proto`: the stdio protocol of `session-mutation-worker.js` (calls,
//!   aborts, callbacks, streams, reports, progress, observers), over
//!   `codec` (the line codec) and `wire` (the wire markers), at protocol 2:
//!   `changes`, the session change service beside the mutation runtime
//!   (`changes.open` and its methods; a stub of it with `test-hooks`).
//! - `ctx`, `stall`, `iopool`: `execution-admission.js`,
//!   `host-stall-clock.js` and `execution-io-pool.js` as the worker uses them.
//! - `js`: JavaScript's jobs (promises, microtasks, ticks, async functions,
//!   `await`, the combinators), with no ledger type in it; `agen`: async
//!   generators, `for await` and `yield*` on it; `emitter`: Node's
//!   `EventEmitter`; `host`: the event
//!   loop around them (units of work, Node's timers and immediates, blocking
//!   work); `node`: what the worker calls of Node's library on that loop
//!   (`fs.promises`, the file read stream, `zlib.deflate`, child processes
//!   and their sockets, the ledger repository's object database); `runtime`:
//!   the methods and the worker's options.
//! - `git`, `store`, `durability`: the Git runner, the change store and the
//!   object directory's sync (plan package L3b), ported and proven against
//!   the JavaScript; `objects`: the content object store (plan package
//!   L3c); `lock`: the cross-process owner lock on the job layer; `ledger`:
//!   the runtime's repository resolution, lock queue, open, recovery and
//!   snapshot reads, and its read-only methods (plan package L3e), the
//!   product build's runtime (every other method still refused).
//! - With the `test-hooks` feature only: `stub` (the stub methods of the
//!   conformance suite), `program` (the job-order programs' interpreter),
//!   `io_program` (the `node` module's programs and file-system steps),
//!   `child_program` (its child-process cases and programs),
//!   `store_program` (the Git runner's and the store's requests),
//!   `object_program` (the content object store's requests),
//!   `ledger_program` (the read-only methods' job-order requests), `seams`
//!   (what those tests observe the product through; without the feature
//!   `seams_off.rs`, whose functions do nothing) and
//!   `virtual_host` (a clock tests move by hand).
#![forbid(unsafe_code)]

use std::rc::Rc;

pub mod agen;
pub mod atomic_file;
pub mod change_receipts;
pub mod change_runtime;
pub mod change_snapshot;
pub mod change_tools;
#[cfg(test)]
mod change_tools_vectors;
pub mod changes;
pub mod codec;
pub mod ctx;
pub mod durability;
pub mod emitter;
pub mod git;
pub mod host;
pub mod iopool;
pub mod js;
pub mod ledger;
pub mod lock;
pub mod methods;
pub mod node;
pub mod objects;
pub mod process;
pub mod proto;
pub mod runtime;
#[cfg(feature = "test-hooks")]
pub mod seams;
#[cfg(not(feature = "test-hooks"))]
#[path = "seams_off.rs"]
pub mod seams;
pub mod signal;
pub mod stall;
pub mod store;
pub mod value;
pub mod wire;

#[cfg(feature = "test-hooks")]
pub mod child_program;
#[cfg(feature = "test-hooks")]
pub mod io_program;
#[cfg(feature = "test-hooks")]
pub mod ledger_program;
#[cfg(feature = "test-hooks")]
pub mod object_program;
#[cfg(feature = "test-hooks")]
pub mod program;
#[cfg(feature = "test-hooks")]
pub mod store_program;
#[cfg(feature = "test-hooks")]
pub mod stub;
#[cfg(feature = "test-hooks")]
pub mod virtual_host;

/// A JavaScript promise of a seam value.
pub type WPromise = js::Promise<value::W, value::W>;

/// What calling a JavaScript function gives: its return value (a plain
/// value or a promise) or what it throws.
pub type Ret = Result<js::Resolution<value::W, value::W>, value::W>;

/// A journal record sink (`report(record)`).
pub type Report = Rc<dyn Fn(value::W)>;

/// Whether this build has the test hooks (never a shipped build).
pub const TEST_HOOKS: bool = cfg!(feature = "test-hooks");

/// The wire protocol version of `init` and `ready`: 2 since the change
/// service shares the process (plan package X2d-2).
pub const PROTOCOL: f64 = 2.0;
