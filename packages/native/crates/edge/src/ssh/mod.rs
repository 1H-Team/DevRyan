//! SSH remotes: the edge runs the user's own `ssh` for the remotes the server
//! saved (packages/web/server/lib/ssh-remotes).

pub mod askpass;
pub mod command;
pub mod hosts;
mod plain;
pub mod process;
