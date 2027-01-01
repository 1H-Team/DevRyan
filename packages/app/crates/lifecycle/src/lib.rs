//! The app's lifecycle: one [`Lifecycle`] and [`Lifecycle::step`], which takes
//! an event and returns the effects to carry out. No I/O, no clock, no window:
//! the time comes with the event, the backend's facts come from
//! `devryan-app-backend`, and the screens (`devryan-app-ui`) only read
//! [`State`].
//!
//! One start of the backend is a [`Run`]. A run ends with exactly one of the
//! facts [`Fact::StartFailed`], [`Fact::Lost`] and [`Fact::Ended`], sent when
//! the edge's process is gone; a fact of any other run than the current one is
//! dropped, so a slow end never disturbs the next start.
//!
//! [`Access`] is the other question a window has: whether the server lets the
//! user in.

mod access;

use std::time::Duration;

pub use access::{Access, Gate, Refusal};

/// This many losses within [`LOSS_WINDOW`] end the automatic restarts.
pub const LOSS_LIMIT: usize = 3;
pub const LOSS_WINDOW: Duration = Duration::from_secs(5 * 60);
/// A start that says nothing new for this long may hang: the user is told, and has ways on.
pub const START_PATIENCE: Duration = Duration::from_secs(60);
/// The code of the failure the app names itself, after [`LOSS_LIMIT`] losses.
pub const LOST_REPEATEDLY: &str = "local_service_lost_repeatedly";

/// One start of the backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Run(pub u64);

/// A failure as the user can report it: the server's or the app's own code, and its message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub code: String,
    pub message: String,
}

impl Failure {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
    pub fn trouble(&self) -> Trouble {
        match self.code.as_str() {
            "runtime_service_owner_exists" | "runtime_service_owner_active" => Trouble::DataInUse,
            "bundle_reboot_required" => Trouble::RestartComputer,
            _ => Trouble::Start,
        }
    }
}

/// What kind of trouble a failure is: each has its own screen and way on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The server did not start.
    Start,
    /// Another running DevRyan has the data root.
    DataInUse,
    /// Recovery is prepared; only a restart of the computer finishes it.
    RestartComputer,
}

/// Which part of the backend was lost while the app ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loss {
    Server,
    Edge,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    /// The edge is starting.
    Launching,
    /// The server named the phase it is in (`startup-timing.js`; `previous_server` while it waits for the last one).
    Phase(String),
    /// The last server is still closing, and has been for longer than a user waits without a word.
    PreviousStays,
    /// The server is up; the app asks for the owner's session.
    SigningIn,
}

/// A server that holds its start until the user decides (`runtimeBundle.inspect`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub revision: u64,
    /// The server can resume the retained runtime.
    pub can_resume: bool,
}

/// Where the user's go-ahead for a held start is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Consent {
    Open,
    /// Asked; waiting for the second yes.
    Confirming,
    Resuming,
    Refused(Failure),
}

/// What a quit would interrupt (`quitRisk.status`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuitRisk {
    pub tunnel: bool,
    /// Scheduled tasks that run, and that wait. The server may know that there are some but not how many.
    pub running: Option<u64>,
    pub pending: Option<u64>,
    /// The server could not say, or not all of it.
    pub unverified: bool,
}

impl QuitRisk {
    pub fn is_none(self) -> bool {
        self == Self::default()
    }
}

/// How far a quit is that the app was asked for while its pages work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quitting {
    /// The server is asked what it would interrupt.
    Checking,
    /// It would interrupt this: the user decides.
    Confirming(QuitRisk),
}

/// What follows when the backend has stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    Quit,
    Start,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Starting {
        run: Run,
        progress: Progress,
        after: Option<Loss>,
        /// It has been at this for [`START_PATIENCE`].
        long: bool,
    },
    Held {
        run: Run,
        held: Held,
        consent: Consent,
    },
    /// The pages have the connection. `restarted` until the user has seen it.
    Running {
        run: Run,
        restarted: Option<Loss>,
        quitting: Option<Quitting>,
    },
    Failed(Failure),
    Stopping {
        run: Run,
        next: Next,
    },
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fact {
    Progress(Progress),
    Held(Held),
    /// The owner is signed in and the connection is open.
    Ready,
    /// The retained runtime is selected; it takes a new start.
    Resumed,
    ResumeRefused(Failure),
    /// The answer to [`Effect::CheckQuit`], which always comes and soon.
    QuitRisk(QuitRisk),
    /// The server asks its app to start it again (`restartHost`).
    RestartAsked,
    StartFailed(Failure),
    Lost(Loss),
    /// It ended because the app stopped it.
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Retry,
    AskResume,
    CancelResume,
    ConfirmResume,
    DismissRestarted,
    /// The user wants the app to end; work that would be interrupted is asked about first.
    Quit,
    CancelQuit,
    ConfirmQuit,
    /// The app is told to end (a signal, the end of the session): nobody is there to ask.
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Launch,
    Backend(Run, Fact),
    User(Action),
    /// Nothing but time has passed ([`Lifecycle::due`]).
    Look,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Start the backend as this run.
    Start(Run),
    Resume(Run, u64),
    /// Ask the server what a quit would interrupt.
    CheckQuit(Run),
    /// Ask the server to stop, and stop it if it refuses.
    Stop(Run),
    /// Let go of the run without waiting: the edge stops the server when its app is gone.
    Abandon(Run),
    Quit,
}

#[derive(Debug)]
pub struct Lifecycle {
    state: State,
    last: Run,
    /// When the backend was lost, within the window.
    losses: Vec<Duration>,
    /// The time of the present step, and of the last one that brought the start on.
    now: Duration,
    moved: Duration,
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self {
            // Replaced by `Launch`; shown for the frame before it.
            state: State::Starting {
                run: Run(0),
                progress: Progress::Launching,
                after: None,
                long: false,
            },
            last: Run(0),
            losses: Vec::new(),
            now: Duration::ZERO,
            moved: Duration::ZERO,
        }
    }
}

impl Lifecycle {
    pub fn state(&self) -> &State {
        &self.state
    }

    /// When time itself is the next event.
    pub fn due(&self) -> Option<Duration> {
        matches!(self.state, State::Starting { long: false, .. }).then(|| self.moved + START_PATIENCE)
    }

    /// Takes one event, `at` a time that never goes back, and returns what to do, in order.
    pub fn step(&mut self, at: Duration, event: Event) -> Vec<Effect> {
        self.now = at;
        match event {
            Event::Launch => self.start(None),
            Event::User(action) => self.user(action),
            Event::Backend(run, fact) if Some(run) == self.run() => self.backend(at, run, fact),
            Event::Backend(..) => vec![],
            Event::Look => {
                if self.due().is_some_and(|due| due <= at)
                    && let State::Starting { long, .. } = &mut self.state
                {
                    *long = true;
                }
                vec![]
            }
        }
    }

    /// The run whose facts count now.
    fn run(&self) -> Option<Run> {
        match &self.state {
            State::Starting { run, .. } | State::Held { run, .. } | State::Running { run, .. } | State::Stopping { run, .. } => Some(*run),
            State::Failed(_) | State::Quit => None,
        }
    }

    fn start(&mut self, after: Option<Loss>) -> Vec<Effect> {
        self.last = Run(self.last.0 + 1);
        self.state = State::Starting {
            run: self.last,
            progress: Progress::Launching,
            after,
            long: false,
        };
        self.moved = self.now;
        vec![Effect::Start(self.last)]
    }

    fn stop(&mut self, run: Run, next: Next) -> Vec<Effect> {
        self.state = State::Stopping { run, next };
        vec![Effect::Stop(run)]
    }

    fn user(&mut self, action: Action) -> Vec<Effect> {
        match (&mut self.state, action) {
            (State::Quit, _) => vec![],
            (State::Running { run, quitting, .. }, Action::Quit) => {
                if quitting.is_some() {
                    return vec![];
                }
                *quitting = Some(Quitting::Checking);
                vec![Effect::CheckQuit(*run)]
            }
            (State::Running { quitting, .. }, Action::CancelQuit) => {
                *quitting = None;
                vec![]
            }
            (
                State::Running {
                    run,
                    quitting: Some(Quitting::Confirming(_)),
                    ..
                },
                Action::ConfirmQuit,
            ) => {
                let run = *run;
                self.stop(run, Next::Quit)
            }
            (State::Failed(_), Action::Quit | Action::Stop) => {
                self.state = State::Quit;
                vec![Effect::Quit]
            }
            (State::Stopping { run, next: Next::Quit }, Action::Quit | Action::Stop) => {
                // Asked twice: go now. The edge ends the server by itself.
                let run = *run;
                self.state = State::Quit;
                vec![Effect::Abandon(run), Effect::Quit]
            }
            (State::Stopping { next, .. }, Action::Quit | Action::Stop) => {
                *next = Next::Quit;
                vec![]
            }
            (State::Starting { run, .. } | State::Held { run, .. } | State::Running { run, .. }, Action::Quit | Action::Stop) => {
                let run = *run;
                self.stop(run, Next::Quit)
            }
            (State::Failed(_), Action::Retry) => {
                self.losses.clear();
                self.start(None)
            }
            (State::Held { run, consent, .. }, Action::Retry) if *consent != Consent::Resuming => {
                let run = *run;
                self.stop(run, Next::Start)
            }
            (State::Held { held, consent, .. }, Action::AskResume) if held.can_resume && *consent != Consent::Resuming => {
                *consent = Consent::Confirming;
                vec![]
            }
            (State::Held { consent, .. }, Action::CancelResume) if *consent == Consent::Confirming => {
                *consent = Consent::Open;
                vec![]
            }
            (State::Held { run, held, consent }, Action::ConfirmResume) if *consent == Consent::Confirming => {
                *consent = Consent::Resuming;
                vec![Effect::Resume(*run, held.revision)]
            }
            (State::Running { restarted, .. }, Action::DismissRestarted) => {
                *restarted = None;
                vec![]
            }
            _ => vec![],
        }
    }

    fn backend(&mut self, at: Duration, run: Run, fact: Fact) -> Vec<Effect> {
        if let State::Stopping { next, .. } = &self.state {
            // Whatever ended it, it has ended.
            if !matches!(fact, Fact::StartFailed(_) | Fact::Lost(_) | Fact::Ended) {
                return vec![];
            }
            return match next {
                Next::Start => self.start(None),
                Next::Quit => {
                    self.state = State::Quit;
                    vec![Effect::Quit]
                }
            };
        }
        if let State::Running {
            quitting: Some(Quitting::Checking),
            ..
        } = &self.state
        {
            // The user wants out. Without a server there is nothing left to interrupt.
            match fact {
                Fact::QuitRisk(risk) if !risk.is_none() => {}
                Fact::QuitRisk(_) | Fact::RestartAsked => return self.stop(run, Next::Quit),
                Fact::Lost(_) | Fact::Ended => {
                    self.state = State::Quit;
                    return vec![Effect::Quit];
                }
                _ => return vec![],
            }
        }
        match (fact, &mut self.state) {
            (Fact::QuitRisk(risk), State::Running { quitting: Some(quitting), .. }) => *quitting = Quitting::Confirming(risk),
            (Fact::Progress(now), State::Starting { progress, long, .. }) => {
                (*progress, *long) = (now, false);
                self.moved = at;
            }
            (Fact::Held(held), State::Starting { .. }) => {
                self.state = State::Held {
                    run,
                    held,
                    consent: Consent::Open,
                }
            }
            (Fact::Ready, State::Starting { after, .. }) => {
                self.state = State::Running {
                    run,
                    restarted: *after,
                    quitting: None,
                }
            }
            (Fact::Resumed, State::Held { .. }) | (Fact::RestartAsked, _) => return self.stop(run, Next::Start),
            (Fact::ResumeRefused(failure), State::Held { consent, .. }) => *consent = Consent::Refused(failure),
            (Fact::StartFailed(failure), _) => self.state = State::Failed(failure),
            (Fact::Lost(loss), _) => {
                self.losses.retain(|lost| at.saturating_sub(*lost) < LOSS_WINDOW);
                self.losses.push(at);
                if self.losses.len() < LOSS_LIMIT {
                    return self.start(Some(loss));
                }
                self.state = State::Failed(Failure::new(LOST_REPEATEDLY, "The local service stopped several times in a few minutes."));
            }
            // It ended well, though nobody here asked: it is not there any more.
            (Fact::Ended, _) => return self.backend(at, run, Fact::Lost(Loss::Server)),
            _ => {}
        }
        vec![]
    }
}

#[cfg(test)]
mod tests;
