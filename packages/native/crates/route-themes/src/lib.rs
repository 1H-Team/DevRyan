//! The custom themes route group of the web server (`GET /api/config/themes`: registerSettingsUtilityRoutes in
//! packages/web/server/lib/opencode/core-routes.js over lib/opencode/theme-runtime.js, with the themes folder
//! application.js composes) as a standalone candidate for the backend conformance harness
//! (packages/native/DOCUMENTATION.md, "devryan-route-themes"). **Nothing in the product starts, calls or ships
//! it**: the forwarding seam that could send it traffic does not exist.
//!
//! The route, the folder's listing and each theme's check (`group`), and its planted changes (`plant`), on the
//! request path every Rust group shares (devryan-route-common).

pub mod group;
pub mod plant;
