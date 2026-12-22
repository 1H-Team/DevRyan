//! The DevRyan app (`DevRyan-app` in the bundle, started by the updater's
//! guardian): one window, the lifecycle's screens, and the pages.
//!
//! - [`shell`]: the window's state: the lifecycle, what the backend told, the page
//! - [`page`]: what a page is, and how its handlers reach it
//! - [`sessions`]: the only page yet
//! - [`window`]: Rune's app around the shell: the window, quitting, waking
//! - [`options`]: the command line
//! - [`launch_report`]: what the app owes the program that started it
//!
//! DOCUMENTATION.md says how they fit and how a page is added.

pub mod launch_report;
pub mod options;
pub mod page;
pub mod sessions;
pub mod shell;
pub mod window;
