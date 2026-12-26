//! The one mark at the end of a row, by today's priority
//! (`packages/ui/src/components/session/sidebar/sessionIndicator.ts`).

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Dot {
    #[default]
    Idle,
    Working,
    Question,
    PlanReady,
    PlanCompleted,
    Completed,
    Error,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Plan {
    #[default]
    None,
    Proposed,
    Implementing,
    Completed,
}

/// Everything the mark depends on. What the app does not know yet stays `false`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Facts {
    /// No parent: only such a session shows questions, plans and what is below it.
    pub root: bool,
    /// It works, or for a root one below it does.
    pub working: bool,
    /// Questions it or one below it waits for.
    pub questions: usize,
    pub open: bool,
    pub unread: bool,
    pub completed: bool,
    pub error: bool,
    pub plan: Plan,
}

impl Dot {
    pub fn of(facts: Facts) -> Self {
        let Facts {
            root,
            working,
            questions,
            open,
            unread,
            completed,
            error,
            plan,
        } = facts;
        if !root {
            return match () {
                () if working => Self::Working,
                () if open => Self::Idle,
                () if error => Self::Error,
                () if unread => Self::Completed,
                () => Self::Idle,
            };
        }
        match () {
            () if questions > 0 => Self::Question,
            () if working => Self::Working,
            () if plan == Plan::Proposed => Self::PlanReady,
            () if error => Self::Error,
            () if open || !unread => Self::Idle,
            () if plan == Plan::Completed => Self::PlanCompleted,
            () if completed => Self::Completed,
            () => Self::Idle,
        }
    }
}
