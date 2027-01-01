//! The session list: what a page shows of it, as plain values.

pub mod dot;
pub mod load;
pub mod rows;
pub mod view;

use std::sync::Arc;

use devryan_app_lifecycle::Failure;

pub use dot::Dot;

/// The list at one moment. Projects, groups and sessions stand in the order they are shown in.
#[derive(Debug, Clone, PartialEq)]
pub enum Sessions {
    /// OpenCode is starting.
    Starting,
    /// The first list is on its way.
    Loading,
    /// There is no list and there will be none without another try.
    Failed(Failure),
    Ready(List),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct List {
    pub projects: Vec<Project>,
    /// The directory of the project the person had open last: the one a page opens at the start.
    pub last_open: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub id: String,
    pub name: String,
    /// Its directory, normalized.
    pub path: String,
    /// Its path as it is shown, `~` for the home directory.
    pub description: String,
    /// Whether it was collapsed when the server last heard of it.
    pub collapsed: bool,
    pub groups: Vec<Group>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The sessions of the project's own directory.
    Main,
    Worktree,
    Archived,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub id: String,
    pub kind: Kind,
    /// The branch, or what stands for it.
    pub name: String,
    /// A project that is no repository shows its sessions without a heading.
    pub headed: bool,
    pub description: String,
    pub directory: Option<String>,
    /// What a search looks through, in lower case.
    pub words: String,
    pub sessions: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub session: Arc<Session>,
    pub dot: Dot,
    /// Permissions the session waits for.
    pub permissions: usize,
    /// Shown in the archive only because a session below it is archived.
    pub ancestor: bool,
    pub children: Vec<Node>,
}

/// What the list knows of one session. Equal ones look the same everywhere in it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Session {
    pub id: String,
    /// The title it is shown with.
    pub title: String,
    /// What a search looks through, in lower case.
    pub words: String,
    /// Its own directory, normalized.
    pub directory: Option<String>,
    /// The worktree of its project's record, when it names one.
    pub(crate) worktree: Option<String>,
    /// The directory that decides whether its project is known, in lower case.
    pub(crate) place: Option<String>,
    pub parent: Option<String>,
    pub(crate) counsellor: Option<f64>,
    pub(crate) hidden: bool,
    pub(crate) created: f64,
    pub archived: bool,
    pub(crate) archived_at: f64,
}
