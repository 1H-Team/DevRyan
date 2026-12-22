//! What all windows share, which is Rune's one state: the owner of the backend
//! (`owner.rs`) and, for each window, what is that window's alone ([`View`]).
//! A window shows either the lifecycle's screen, the same in all of them, or
//! its page. No process is started here (`window.rs` does), so the tests run it whole.

use std::any::Any;
use std::collections::BTreeMap;
use std::time::Instant;

use devryan_app_lifecycle::{Action, State};
use devryan_app_ui::screens::{self, Copied, Request};
use devryan_app_ui::{Theme, controls};
use rune::{AppHandle, CloseResponse, Cx, El, SharedWindowSpec, Tx, WindowHandle, WindowPlacement, col};

use crate::launch_report::milestone;
use crate::owner::{Owner, Turn};
use crate::page::Page;
use crate::place::{self, Places};
use crate::window;

/// The key of the window Rune opens the app with. It hides and never closes, so there is always
/// a window that hears the system ask the app to quit.
pub const MAIN: &str = "main";

/// Makes the page of a new window.
pub type NewPage = fn() -> Box<dyn Page>;

/// How the shell shows and hides a window.
enum Frame {
    Main(AppHandle<Shell>),
    Other(WindowHandle),
}

impl Frame {
    /// `quietly` leaves the focus where it is (the test driver).
    fn show(&self, quietly: bool) {
        match (self, quietly) {
            (Self::Main(window), false) => window.open(),
            (Self::Main(window), true) => window.show(),
            (Self::Other(window), false) => window.open(),
            (Self::Other(window), true) => window.show(),
        }
    }
    fn hide(&self) {
        match self {
            Self::Main(window) => window.hide(),
            Self::Other(window) => window.hide(),
        }
    }
}

/// What belongs to one window.
struct View {
    frame: Frame,
    page: Box<dyn Page>,
    copied: Copied,
    hidden: bool,
}

pub struct Shell {
    owner: Owner,
    app: AppHandle<Self>,
    views: BTreeMap<String, View>,
    new_page: NewPage,
    places: Places,
    /// The number in the key of the last window opened after the first (`main-2`).
    last: u32,
    /// Windows never take the focus: the test driver's.
    quiet: bool,
}

impl Shell {
    pub fn new(owner: Owner, app: AppHandle<Self>, new_page: NewPage, places: Places, quiet: bool) -> Self {
        let mut shell = Self {
            owner,
            app: app.clone(),
            views: BTreeMap::new(),
            new_page,
            places,
            last: 1,
            quiet,
        };
        shell.add(MAIN.into(), Frame::Main(app));
        shell
    }

    fn add(&mut self, key: String, frame: Frame) {
        let mut page = (self.new_page)();
        if let Some(server) = self.owner.server() {
            page.connect(server.clone());
        }
        let view = View {
            frame,
            page,
            copied: Copied::NotYet,
            hidden: false,
        };
        self.views.insert(key, view);
    }

    /// Tells the windows what the owner's turn changed.
    fn follow(&mut self, turn: Turn, tx: &mut Tx) {
        if turn.gone {
            self.views.values_mut().for_each(|view| view.page.disconnect());
        }
        if turn.came {
            if let Some(server) = self.owner.server() {
                self.views.values_mut().for_each(|view| view.page.connect(server.clone()));
            }
            milestone("signed-in");
        }
        if turn.quit {
            tx.quit();
        }
    }

    /// Takes what has come since the last frame; true when a view has changed. Any window may poll for all.
    pub fn poll(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        while let Some(turn) = self.owner.hear() {
            changed = true;
            self.follow(turn, tx);
        }
        self.places.save(Instant::now(), false);
        // Every page takes its own: `any` would stop at the first.
        self.views.values_mut().fold(changed, |changed, view| view.page.poll() || changed)
    }

    pub fn act(&mut self, action: Action, tx: &mut Tx) {
        let turn = self.owner.act(action);
        self.follow(turn, tx);
    }

    /// The user or the system wants the app to end; true when it may end now.
    pub fn quit(&mut self, at_once: bool, tx: &mut Tx) -> bool {
        let mut turn = self.owner.act(Action::Quit);
        if at_once && !turn.quit {
            self.follow(turn, tx);
            // The second one is what a user does who will not wait.
            turn = self.owner.act(Action::Quit);
        }
        let quit = turn.quit;
        // The caller ends the app itself.
        self.follow(Turn { quit: false, ..turn }, tx);
        quit
    }

    /// New Window. With none on screen it is the hidden one that comes, as from the Dock.
    pub fn new_window(&mut self, tx: &mut Tx) {
        if self.reopen() {
            return;
        }
        self.last += 1;
        let key = format!("{MAIN}-{}", self.last);
        let spec: SharedWindowSpec<Self> = window::another(&key);
        let frame = Frame::Other(tx.open_shared_window(spec));
        self.add(key, frame);
    }

    /// A window's close button or Close Window. The last one on screen only hides: the server goes on, and
    /// the Dock brings the window back as it was.
    pub fn close(&mut self, tx: &Tx) -> CloseResponse {
        let key = tx.window_key().unwrap_or(MAIN);
        let last = !self.views.iter().any(|(other, view)| other != key && !view.hidden);
        if key != MAIN && !last {
            return CloseResponse::Close;
        }
        if let Some(view) = self.views.get_mut(key) {
            view.frame.hide();
            view.hidden = true;
        }
        if !last {
            // The user closed it: when it comes back it is a new one.
            self.forget(key);
        }
        CloseResponse::Defer
    }

    /// The window is gone, whatever closed it.
    pub fn forget(&mut self, key: &str) {
        if let Some(mut view) = self.views.remove(key) {
            view.page.disconnect();
        }
    }

    /// The app was asked for again (the Dock, Finder, a second start). True when it brought a window back
    /// itself; a window that shows is Rune's to bring forward.
    pub fn reopen(&mut self) -> bool {
        if self.views.values().any(|view| !view.hidden) {
            return false;
        }
        if self.views.is_empty() {
            self.add(MAIN.into(), Frame::Main(self.app.clone()));
        }
        let quiet = self.quiet;
        if let Some(view) = self.views.values_mut().next() {
            view.hidden = false;
            view.frame.show(quiet);
        }
        true
    }

    /// The first window moved, was resized, or fills the screen or no longer does.
    pub fn placed(&mut self, to: WindowPlacement, tx: &mut Tx) {
        self.places.moved(to, Instant::now());
        tx.wake_after(place::REST);
    }

    /// The app ends now.
    pub fn end(&mut self) {
        self.places.save(Instant::now(), true);
    }

    fn ask(&mut self, request: Request, tx: &mut Tx) {
        let key = tx.window_key().unwrap_or(MAIN).to_owned();
        match request {
            Request::Act(action) => {
                self.views.values_mut().for_each(|view| view.copied = Copied::NotYet);
                self.act(action, tx);
            }
            Request::CopyDiagnostics => tx.copy_then(self.diagnostics(), move |shell: &mut Self, result, _| {
                if let Some(view) = shell.views.get_mut(&key) {
                    view.copied = if result.is_ok() { Copied::Yes } else { Copied::Failed };
                }
            }),
        }
    }

    /// What the user can send on: what failed, and of which app. No path, no name, no data.
    fn diagnostics(&self) -> String {
        let state = match self.owner.state() {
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

    /// The page of the window `key`, if it is a `P`.
    pub(crate) fn page_mut<P: Page>(&mut self, key: Option<&str>) -> Option<&mut P> {
        let page: &mut dyn Any = &mut *self.views.get_mut(key.unwrap_or(MAIN))?.page;
        page.downcast_mut()
    }

    pub fn view(&self, cx: &mut Cx<Self>) -> El {
        let theme = Theme::of(cx.system_dark());
        controls::focus(theme, cx);
        let window = col().w_full().h_full().fill(theme.background.into());
        // A hidden main window the user has closed has no view until it comes back.
        let Some(view) = self.views.get(cx.window_key().unwrap_or(MAIN)) else {
            return window;
        };
        if let Some(screen) = screens::view(self.owner.state(), view.copied, theme, cx, Self::ask) {
            return screen;
        }
        let window = match self.owner.state() {
            State::Running { restarted: Some(loss), .. } => window.child(screens::restarted(*loss, theme, Self::ask)),
            _ => window,
        };
        window.child(view.page.view(theme, cx).grow(1.0))
    }
}

#[cfg(test)]
mod tests;
