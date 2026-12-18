//! The pwa-static route group of the web server (packages/web/server/lib/opencode/static-routes-runtime.js and
//! pwa-manifest-routes.js: express.static over the dist folder, `GET /manifest.webmanifest`, the index.html fallback
//! for client routes, the 404 text without a dist folder), with the server subsystems it reads through (the settings
//! runtime and its migrations, the project icon store, the project directory runtime, the gen-2 OpenCode client's
//! `sessions.list`), as a standalone candidate for the backend conformance harness (packages/native/DOCUMENTATION.md,
//! "devryan-route-pwa-static"). **Nothing in the product starts, calls or ships it**.
//!
//! - `statics`: serve-static, send, `res.sendFile` and finalhandler; `mime`: send's content types; `date`:
//!   `Date.parse` and `toUTCString`;
//! - `settings`: `readSettingsFromDiskMigrated` with its migrations, and `persistSettings`; `settings_update`:
//!   `sanitizeSettingsUpdate` and `formatSettingsResponse` (the write path, for the project-icons candidate);
//!   `icons`: the project icon store; `fsx`: the `fs.promises` calls they make; `jsx`: the JavaScript value
//!   operations they apply;
//! - `directory`: `resolveProjectDirectory`; `client`: `sessions.list`;
//! - `pathjs`: Node's posix `path` on JavaScript strings;
//! - `group`: the layers and the manifest; `candidate`: the harness protocol; `plant`: the planted changes.

// A thrown JavaScript value (devryan-route-plans's `Thrown`) is returned unboxed, as that crate does.
#![allow(clippy::result_large_err)]

pub mod candidate;
pub mod client;
pub mod date;
pub mod directory;
pub mod fsx;
pub mod group;
pub mod icons;
pub mod json_error;
pub mod jsx;
pub mod mime;
pub mod pathjs;
pub mod plant;
pub mod settings;
pub mod settings_update;
pub mod statics;
