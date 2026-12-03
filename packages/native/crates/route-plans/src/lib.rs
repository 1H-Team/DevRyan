//! The `plans` route group of the web server (packages/web/server/lib/plans/routes.js) as a standalone
//! candidate for the backend conformance harness (packages/native/DOCUMENTATION.md, "devryan-route-plans").
//! **Nothing in the product starts, calls or ships it**: the forwarding seam that could send it traffic does
//! not exist, and whether production keeps the canonical identity reader in JavaScript is the owner's choice
//! (design Q2).
//!
//! It reproduces, at the group's boundary, everything between the request and the OpenCode host and the
//! native runtime, quirks included:
//!
//! - `routes`: the three routes of routes.js (authorization, identity check, the write's `authorize` and
//!   `observe`, the answers and their texts, the hub event and the diagnostics);
//! - `reader`: `readCanonicalPlanIdentity` of lib/opencode/harness-task-context.js;
//! - `source`: `validateCanonicalPlanSource` of lib/plans/canonical-source.js;
//! - `client`: the OpenCode client's requests on that path (lib/opencode/opencode-client: the requester, the
//!   v2 backend's `sessions.get`, `sessions.message`, `catalog.project`, the privileged
//!   `readCanonicalPlanSequence`), each through the native owner's `withNativeWebOperation`, and the native
//!   functions the path calls, as the harness's stand-ins (scripts/backend-conformance/stand-ins.mjs);
//! - `projection`: the v1 projection of sessions, projects and message pages those requests read
//!   (lib/opencode/v2/projection);
//! - `wire`: the HTTP requests themselves;
//! - `jsv`: the JavaScript value operations the above apply;
//! - the storage core is BH9's `devryan-plans-store`, on the native ledger's lock.

// A thrown JavaScript value (`client::Thrown`) carries its message and own properties; the plans path is not a
// hot path, so errors are returned unboxed (as devryan-plans-store returns its own).
#![allow(clippy::result_large_err)]

pub mod candidate;
pub mod client;
pub mod jsv;
pub mod plant;
pub mod projection;
pub mod reader;
pub mod routes;
pub mod source;
pub mod wire;
