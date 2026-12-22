//! The window's state. It carries events to the lifecycle and the lifecycle's
//! effects to the backend, and shows either the lifecycle's screen or the page.
//! It makes no window and starts no process itself (`window.rs` does), so the
//! tests run it whole.

use std::any::Any;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use devryan_app_backend::Report;
use devryan_app_lifecycle::{Action, Effect, Event, Lifecycle, Run, State};
use devryan_app_ui::screens::{self, Copied, Request};
use devryan_app_ui::{Theme, controls};
use rune::{Cx, El, Tx, Waker, col};

use crate::launch_report::milestone;
use crate::page::{Page, Wake};

/// What other threads tell the window.
pub enum News {
    Backend(Run, Report),
    /// The process was told to stop (SIGTERM, SIGINT).
    StopRequested,
}

/// Rune's waker, which exists only once the window does: other threads ask for a frame through it.
#[derive(Clone, Default)]
pub struct Bell(Arc<OnceLock<Waker>>);

impl Bell {
    /// Asks for a frame. Before the window exists nothing is lost: its first frame polls.
    pub fn wake(&self) -> Wake {
        let bell = self.0.clone();
        Arc::new(move || {
            if let Some(waker) = bell.get() {
                waker();
            }
        })
    }

    fn hang(&self, waker: Waker) {
        // What was told before now has rung nothing: ring once for it.
        self.0.get_or_init(|| waker)();
    }
}

/// Carries out every effect but `Quit`, which is the window's.
pub type Carry = Box<dyn FnMut(Effect)>;

pub struct Shell {
    lifecycle: Lifecycle,
    since: Instant,
    news: Receiver<News>,
    carry: Carry,
    page: Box<dyn Page>,
    bell: Bell,
    copied: Copied,
}

impl Shell {
    /// A shell that has asked for its first start.
    pub fn new(news: Receiver<News>, carry: Carry, page: Box<dyn Page>, bell: Bell) -> Self {
        let mut shell = Self {
            lifecycle: Lifecycle::default(),
            since: Instant::now(),
            news,
            carry,
            page,
            bell,
            copied: Copied::NotYet,
        };
        shell.step(Event::Launch);
        shell
    }

    /// The window exists: from now on other threads can ask for a frame.
    pub fn attend(&mut self, waker: Waker) {
        self.bell.hang(waker);
    }

    /// Gives the lifecycle an event; true when the app is to end.
    fn step(&mut self, event: Event) -> bool {
        let was_running = matches!(self.lifecycle.state(), State::Running { .. });
        let mut quit = false;
        for effect in self.lifecycle.step(self.since.elapsed(), event) {
            match effect {
                Effect::Quit => quit = true,
                effect => (self.carry)(effect),
            }
        }
        if was_running && !matches!(self.lifecycle.state(), State::Running { .. }) {
            self.page.disconnect();
        }
        quit
    }

    /// Takes what has come since the last frame; true when the view has changed.
    pub fn poll(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        while let Ok(news) = self.news.try_recv() {
            changed = true;
            let quit = match news {
                News::StopRequested => self.step(Event::User(Action::Quit)),
                News::Backend(run, Report::Fact(fact)) => self.step(Event::Backend(run, fact)),
                News::Backend(run, Report::Connected(connection)) => {
                    // A run that was given up may still report its connection.
                    if matches!(self.lifecycle.state(), State::Starting { run: now, .. } if *now == run) {
                        self.page.connect(connection, self.bell.wake());
                        milestone("signed-in");
                    }
                    false
                }
            };
            if quit {
                tx.quit();
            }
        }
        self.page.poll() || changed
    }

    /// The user or the system wants the app to end; true when it may end now.
    pub fn quit(&mut self, at_once: bool) -> bool {
        // The second one is what a user does who will not wait.
        self.step(Event::User(Action::Quit)) || (at_once && self.step(Event::User(Action::Quit)))
    }

    fn ask(&mut self, request: Request, tx: &mut Tx) {
        match request {
            Request::Act(action) => {
                self.copied = Copied::NotYet;
                if self.step(Event::User(action)) {
                    tx.quit();
                }
            }
            Request::CopyDiagnostics => tx.copy_then(self.diagnostics(), |shell: &mut Self, result, _| {
                shell.copied = if result.is_ok() { Copied::Yes } else { Copied::Failed };
            }),
        }
    }

    /// What the user can send on: what failed, and of which app. No path, no name, no data.
    fn diagnostics(&self) -> String {
        let state = match self.lifecycle.state() {
            State::Failed(failure) => format!("start failed: {}", screens::described(failure)),
            state => format!("{state:?}"),
        };
        format!(
            "DevRyan app {} ({}, {})\n{state}\n",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    }

    /// The page, if it is a `P`.
    pub(crate) fn page_mut<P: Page>(&mut self) -> Option<&mut P> {
        let page: &mut dyn Any = &mut *self.page;
        page.downcast_mut()
    }

    pub fn view(&self, cx: &mut Cx<Self>) -> El {
        let theme = Theme::of(cx.system_dark());
        controls::focus(theme, cx);
        if let Some(screen) = screens::view(self.lifecycle.state(), self.copied, theme, cx, Self::ask) {
            return screen;
        }
        let window = col().w_full().h_full().fill(theme.background.into());
        let window = match self.lifecycle.state() {
            State::Running { restarted: Some(loss), .. } => window.child(screens::restarted(*loss, theme, Self::ask)),
            _ => window,
        };
        window.child(self.page.view(theme, cx).grow(1.0))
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
            Effect::Stop(run) => of(run).into_iter().for_each(Backend::stop),
            Effect::Abandon(run) => of(run).into_iter().for_each(Backend::abandon),
            Effect::Quit => {}
        }
    })
}

#[cfg(test)]
mod tests;
