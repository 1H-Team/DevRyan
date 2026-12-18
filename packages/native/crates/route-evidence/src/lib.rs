//! The evidence route group of the web server (packages/web/server/lib/evidence/routes.js: GET, PUT and DELETE
//! `/api/evidence/project`, GET `/api/evidence/turns/:sessionID`, GET `/api/evidence/checkpoints/:checkpointID/diff`)
//! over the web evidence runtime (lib/evidence/runtime.js), harness-runtime's evidence ledger, record store, git
//! runtime and atomic files, and the project config (lib/projects/project-config.js), as a standalone candidate for the
//! backend conformance harness (packages/native/DOCUMENTATION.md, "devryan-route-evidence"). **Nothing in the product
//! starts, calls or ships it.**
//!
//! - `group`: the routes; `candidate`: the harness protocol; `plant`: the planted changes; `thrown`: `sendError`;
//! - `project`: the project cache, the config root and the project config; `files`: the atomic write and the
//!   cross-process lock; `tasks`: the scheduled tasks' normalization; `zones`: `IANAZone.isValidZone`; `cron`:
//!   cron-parser 4.9.0's parse and `next()`;
//! - `ledger`: the record store and the ledger; `git`: the git the runtime starts; `node`: Node's `execFile` (its
//!   errors' texts); `numstat`: `parseNumstat`; `sort`: V8's array sort (TimSort).

// A thrown JavaScript value is returned unboxed, as devryan-route-pwa-static does.
#![allow(clippy::result_large_err)]

pub mod candidate;
pub mod cron;
pub mod files;
pub mod git;
pub mod group;
pub mod ledger;
pub mod node;
pub mod numstat;
pub mod plant;
pub mod project;
pub mod sort;
pub mod tasks;
pub mod thrown;
pub mod zones;

/// The switches of this crate's table that devryan-route-pwa-static reads by name where it implements them (its
/// src/json_error.rs: V8's JSON.parse messages, which the routes answer for a project config that is not JSON).
pub const READ_BY_NAME: &[plant::Plant] = &[plant::Plant::JsonErrorWithoutLine, plant::Plant::JsonErrorWholeContext];
