//! The owner of the app's one backend: the lifecycle, the run the edge is in,
//! and, while it serves, the [`Connection`] to it.
//! There is one in the process however many windows are open, and it knows none
//! of them: `shell.rs` tells the windows what changed.

use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use devryan_app_backend::{Connection, Notice, Report};
use devryan_app_lifecycle::{Action, Effect, Event, Lifecycle, Quitting, Run, State};

use crate::command::Command;
use crate::hosts::Hosts;
use crate::page::Wake;

/// What other threads tell the owner.
pub enum News {
    Backend(Run, Report),
    /// The process was told to stop (SIGTERM, SIGINT).
    StopRequested,
    /// The user clicked a notification.
    Clicked(Option<Command>),
    /// The saved servers are these now.
    Hosts(Hosts),
}

/// Carries out every effect but `Quit`, which is the shell's.
pub type Carry = Box<dyn FnMut(Effect)>;

/// What one event changed for the windows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    /// The server the pages had is gone.
    pub gone: bool,
    /// There is a server: [`Owner::connection`].
    pub came: bool,
    /// The app is to end now.
    pub quit: bool,
    /// The server has something for the user.
    pub notice: Option<Notice>,
    /// The user asked for the app from outside it.
    pub clicked: Option<Option<Command>>,
    pub hosts: Option<Hosts>,
}

pub struct Owner {
    lifecycle: Lifecycle,
    since: Instant,
    news: Receiver<News>,
    carry: Carry,
    connection: Option<(Run, Connection)>,
}

impl Owner {
    /// An owner that has asked for its first start.
    pub fn new(news: Receiver<News>, carry: Carry) -> Self {
        let mut owner = Self {
            lifecycle: Lifecycle::default(),
            since: Instant::now(),
            news,
            carry,
            connection: None,
        };
        owner.step(Event::Launch);
        owner
    }

    pub fn state(&self) -> &State {
        self.lifecycle.state()
    }

    pub fn connection(&self) -> Option<&Connection> {
        self.connection.as_ref().map(|(_, connection)| connection)
    }

    /// Whether the user is asked if the app may end.
    pub fn asks(&self) -> bool {
        matches!(
            self.state(),
            State::Running {
                quitting: Some(Quitting::Confirming(_)),
                ..
            }
        )
    }

    /// Lets time itself be heard; true when that changed something.
    pub fn look(&mut self) -> bool {
        let due = self.due().is_some_and(|rest| rest.is_zero());
        if due {
            self.step(Event::Look);
        }
        due
    }

    /// How long until [`Self::look`] has something to do.
    pub fn due(&self) -> Option<Duration> {
        self.lifecycle.due().map(|due| due.saturating_sub(self.since.elapsed()))
    }

    /// As if the app had run for this much longer.
    #[cfg(test)]
    pub(crate) fn age(&mut self, by: Duration) {
        self.since = self.since.checked_sub(by).unwrap();
    }

    pub fn act(&mut self, action: Action) -> Turn {
        self.step(Event::User(action))
    }

    /// Takes the next thing the backend told; `None` when there is nothing more.
    pub fn hear(&mut self) -> Option<Turn> {
        Some(match self.news.try_recv().ok()? {
            News::StopRequested => self.act(Action::Stop),
            News::Backend(run, Report::Fact(fact)) => self.step(Event::Backend(run, fact)),
            News::Backend(_, Report::Notice(notice)) => Turn {
                notice: Some(notice),
                ..Turn::default()
            },
            News::Clicked(command) => Turn {
                clicked: Some(command),
                ..Turn::default()
            },
            News::Hosts(hosts) => Turn {
                hosts: Some(hosts),
                ..Turn::default()
            },
            // A run that was given up may still report its connection.
            News::Backend(run, Report::Connected(connection)) => {
                let came = self.serves(run);
                if came {
                    self.connection = Some((run, connection));
                }
                Turn { came, ..Turn::default() }
            }
        })
    }

    /// Whether pages may use this run's server: from its connection, just before `Ready`, to its end.
    fn serves(&self, run: Run) -> bool {
        matches!(self.state(), State::Starting { run: now, .. } | State::Running { run: now, .. } if *now == run)
    }

    fn step(&mut self, event: Event) -> Turn {
        let mut quit = false;
        for effect in self.lifecycle.step(self.since.elapsed(), event) {
            match effect {
                Effect::Quit => quit = true,
                effect => (self.carry)(effect),
            }
        }
        let gone = self.connection.as_ref().is_some_and(|(run, _)| !self.serves(*run)) && self.connection.take().is_some();
        Turn { gone, quit, ..Turn::default() }
    }
}

/// The lifecycle's effects on real backends.
pub fn carry(config: Option<devryan_app_backend::Config>, news: Sender<News>, wake: Wake) -> Carry {
    use devryan_app_backend::Backend;
    use devryan_app_lifecycle::{Fact, Failure};

    let mut current: Option<(Run, Backend)> = None;
    Box::new(move |effect| {
        let of = |run: Run| current.as_ref().filter(|(now, _)| *now == run).map(|(_, backend)| backend);
        match effect {
            Effect::Start(run) => {
                let (news, wake) = (news.clone(), wake.clone());
                let tell = move |report| {
                    let _ = news.send(News::Backend(run, report));
                    wake();
                };
                match &config {
                    Some(config) => current = Some((run, Backend::start(config.clone(), tell))),
                    None => tell(Report::Fact(Fact::StartFailed(Failure::new(
                        "backend_not_configured",
                        "This app was started without its local service.",
                    )))),
                }
            }
            Effect::Resume(run, revision) => of(run).into_iter().for_each(|backend| backend.resume(revision)),
            Effect::CheckQuit(run) => of(run).into_iter().for_each(Backend::check_quit),
            Effect::Stop(run) => of(run).into_iter().for_each(Backend::stop),
            Effect::Abandon(run) => of(run).into_iter().for_each(Backend::abandon),
            Effect::Quit => {}
        }
    })
}
