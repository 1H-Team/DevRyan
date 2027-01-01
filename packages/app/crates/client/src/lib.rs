//! The app's one reader of the server: the event stream, the client engine it
//! feeds, and the plain snapshots pages show (../../DOCUMENTATION.md, "The
//! stream and the engine"). No window code; no engine or JSON type leaves it.

pub mod core;
pub mod engine;
mod run;
pub mod sessions;
pub mod sse;
mod watch;

pub use run::Client;
pub use watch::Watching;
