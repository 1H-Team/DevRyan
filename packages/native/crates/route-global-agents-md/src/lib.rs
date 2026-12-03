//! The global AGENTS.md route group of the web server
//! (packages/web/server/lib/opencode/global-agents-md-routes.js and -runtime.js, composed by
//! registerOpenCodeRoutes with the server's configuration apply coordinator) as a standalone candidate for the
//! backend conformance harness (packages/native/DOCUMENTATION.md, "devryan-route-global-agents-md"). **Nothing
//! in the product starts, calls or ships it**: the forwarding seam that could send it traffic does not exist.
//!
//! The group's two routes and its runtime (`group`), the part of the apply coordinator a save reaches
//! (`coordinator`), and its planted changes (`plant`), on the request path every Rust group shares
//! (devryan-route-common).

pub mod coordinator;
pub mod group;
pub mod plant;
