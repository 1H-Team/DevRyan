//! The project-icons route group of the web server (packages/web/server/lib/opencode/project-icon-routes.js: GET, PUT
//! and DELETE `/api/projects/:projectId/icon`, POST `/api/projects/:projectId/icon/discover`), with the icon store's
//! route operations (project-icon-store.js `resolveIcon`, `replaceIcon`, `deleteIcon`) and the fs search the discover
//! route runs (lib/fs/search.js, gitignore off: no Git), as a standalone candidate for the backend conformance harness
//! (packages/native/DOCUMENTATION.md, "devryan-route-project-icons"). **Nothing in the product starts, calls or ships
//! it.** The settings runtime, its migrations and the icon store's migrations are devryan-route-pwa-static's.
//!
//! - `group`: the routes; `candidate`: the harness protocol; `plant`: the planted changes;
//! - `store`: the icon store's three route operations; `data_url`: `parseProjectIconDataUrl`; `svg`: the SVG theming;
//! - `search`: `searchFilesystemFiles` (the breadth-first walk, the fuzzy score, the order); `collation`:
//!   `localeCompare` on printable ASCII.

// A thrown JavaScript value is returned unboxed, as devryan-route-pwa-static does.
#![allow(clippy::result_large_err)]

pub mod candidate;
pub mod collation;
pub mod data_url;
pub mod group;
pub mod plant;
pub mod search;
pub mod store;
pub mod svg;

/// The switches of this crate's table that devryan-route-pwa-static reads by name where it implements them (its
/// src/json_error.rs: V8's JSON.parse messages, which the routes answer for a manifest that is not JSON).
pub const READ_BY_NAME: &[plant::Plant] = &[plant::Plant::JsonErrorWithoutLine, plant::Plant::JsonErrorWholeContext];
