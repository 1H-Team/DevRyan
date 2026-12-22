//! The `devryan` CLI (`packages/web/bin/cli.js`) in Rust, its future home: `answer` mirrors
//! `parseArgs` and `main()` and answers every command that starts no server, sends no signal
//! beyond `kill(pid, 0)` and talks to no remote service (`port.rs`); `status` and `logs` with the
//! instance checks (`state.rs`, `discovery.rs`, `http.rs`); `tunnel profile` without `add`
//! (`profiles.rs`). The binary (`main.rs`) hands everything else to the original. Nothing in the
//! product calls, builds into the app or ships it yet.
mod discovery;
mod http;
mod json;
pub mod port;
mod profiles;
mod state;
pub use discovery::{Host, System, SystemInfo};
pub use port::{Answer, Context, answer};
pub use state::{Follow, run_follow};
