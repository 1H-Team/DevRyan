//! `devryan`: the CLI's front door. Every argument vector goes to `devryan_cli::answer`
//! (`glue.rs` reads what the original reads besides its arguments); what it does not answer runs
//! the original (`original.rs`). After an answer of `logs` that follows, the logs are followed
//! here until SIGINT or SIGTERM.
mod glue;
mod original;

use std::process::ExitCode;

fn main() -> ExitCode {
    original::report_fallbacks();
    glue::run()
}
