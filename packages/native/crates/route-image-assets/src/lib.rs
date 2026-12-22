//! The image-assets route group of the web server (`POST /api/devryan/sessions/:sessionId/image-assets/prepare`:
//! packages/web/server/lib/image-assets/runtime.js, over the shared runtime's assistant image sources and the gen-2
//! OpenCode client) as a standalone candidate for the backend conformance harness
//! (packages/native/DOCUMENTATION.md, "devryan-route-image-assets"). **Nothing in the product starts, calls or
//! ships it**: the forwarding seam that could send it traffic does not exist.
//!
//! - `url`: the part of the WHATWG URL parser `new URL(source, 'https://devryan.invalid')` runs on this path;
//! - `sources`: packages/shared-runtime/lib/assistant-image-sources.js (canonical sources, the markdown scan);
//! - `client`: the gen-2 OpenCode client's `sessions.message` on this path (on devryan-route-plans's requester
//!   pieces and v1 projection);
//! - `pathjs`: Node's posix `path` and `os.tmpdir()` on JavaScript strings;
//! - `group`: the route, its body plan and the handler; `candidate`: the harness protocol; `plant`: the planted
//!   changes.

// A thrown JavaScript value (devryan-route-plans's `Thrown`) is returned unboxed, as that crate does.
#![allow(clippy::result_large_err)]

pub mod candidate;
pub mod client;
pub mod group;
pub mod pathjs;
pub mod plant;
pub mod sources;
pub mod url;
