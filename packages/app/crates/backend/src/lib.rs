//! The app's side of its backend: `devryan-edge serve --spawn --shell` with
//! the server behind it (packages/native/DOCUMENTATION.md, "An app that owns a
//! supervised server"). [`Backend::start`] starts one run in a private
//! directory, holds its channel and tells what happens as the lifecycle's
//! facts; [`Connection`] is what a page uses once the owner is signed in.
//! [`connect`] makes one to a server on another machine.
//!
//! The channel is what ties the server to the app: when this process ends for
//! any reason the edge stops the server, so nothing here has to run at exit.

mod channel;
mod connection;
mod environment;
mod notice;
mod process;
mod remote;
mod run;

pub use channel::Channel;
pub use connection::{Answer, Connection, Events, EventsEnd, Raw};
pub use environment::is_launch_secret;
pub use notice::Notice;
pub use remote::{Address, OWNER, Person, connect};
pub use run::{Backend, Config, Report};
