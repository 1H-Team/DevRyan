//! The DevRyan app (`DevRyan-app` in the bundle, started by the updater's
//! guardian): one process, one backend, and any number of windows on it.
//!
//! - [`owner`]: the one backend: the lifecycle, the run, the signed-in server
//! - [`server`]: that server as every window has it; the place of the event stream and the engine
//! - [`shell`]: what the windows share, and what each has for itself
//! - [`page`]: what a page is, and how its handlers reach it
//! - [`sessions`]: the only page yet
//! - [`window`]: Rune's app around the shell: the windows, closing, quitting
//! - [`command`] and [`menu`]: what a page can be asked to do, and the menu bar
//! - [`open`]: links, files and folders opened outside the app
//! - [`place`]: where the first window was
//! - [`settings`]: the data root, and today's settings file, read only
//! - [`options`]: the command line
//! - [`launch_report`]: what the app owes the program that started it
//!
//! DOCUMENTATION.md says how they fit and how a page is added.

pub mod command;
pub mod launch_report;
pub mod menu;
pub mod open;
pub mod options;
pub mod owner;
pub mod page;
pub mod place;
pub mod server;
pub mod sessions;
pub mod settings;
pub mod shell;
#[cfg(test)]
mod test_home;
pub mod window;
