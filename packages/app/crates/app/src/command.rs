//! What the menu, a shortcut, a link or a notification asks of the page in
//! front. The names are today's menu actions
//! (`packages/ui/src/hooks/useMenuActions.ts`).

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    CheckForUpdates,
    Settings,
    CommandPalette,
    NewSession,
    NewWorktree,
    AddWorkspace,
    Git,
    Diff,
    Terminal,
    ToggleSidebar,
    ToggleMemoryDebug,
    KeyboardShortcuts,
    ShowDiagnostics,
    /// By its id.
    OpenSession(String),
    /// By its directory.
    OpenProject(String),
}
