//! What all windows share, which is Rune's one state: the owner of the backend
//! (`owner.rs`) and, for each window, what is that window's alone ([`View`]).
//! A window shows either the lifecycle's screen, the same in all of them, or
//! its page. No process is started here (`window.rs` does), so the tests run it whole.

use std::any::Any;
use std::collections::BTreeMap;
use std::thread;
use std::time::Instant;

use devryan_app_lifecycle::{Action, Quitting, State};
use devryan_app_ui::screens::{self, Copied, Request};
use devryan_app_ui::{Theme, controls};
use rune::{AppHandle, CloseResponse, ColorScheme, Cx, El, SharedWindowSpec, Tx, WindowHandle, WindowPlacement, col};

use crate::awake::Awake;
use crate::command::Command;
use crate::launch_report::milestone;
use crate::link::Link;
use crate::menu;
use crate::notice::Notify;
use crate::owner::{Owner, Turn};
use crate::page::Page;
use crate::place::{self, Places};
use crate::settings;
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
    /// The user's choice. The system draws its part of each window by it, the views theirs.
    scheme: ColorScheme,
    /// The number in the key of the last window opened after the first (`main-2`).
    last: u32,
    /// The window that has the keyboard, or had it last.
    front: String,
    /// What the menu was last told the front page takes.
    takes: Vec<bool>,
    /// Whether one of the windows has the keyboard.
    focused: bool,
    notify: Notify,
    awake: Awake,
    /// Asked from outside while there was no server; its page gets it with the server.
    asked: Option<Command>,
    /// Windows never take the focus: the test driver's.
    quiet: bool,
}

impl Shell {
    pub fn new(owner: Owner, app: AppHandle<Self>, new_page: NewPage, places: Places, notify: Notify, quiet: bool) -> Self {
        let mut shell = Self {
            owner,
            app: app.clone(),
            views: BTreeMap::new(),
            new_page,
            places,
            scheme: ColorScheme::System,
            last: 1,
            front: MAIN.into(),
            takes: vec![],
            focused: false,
            notify,
            awake: Awake::default(),
            asked: None,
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
            self.tell_focus();
            if let Some(command) = self.asked.take() {
                self.command(&command, tx);
            }
        }
        if let Some(notice) = turn.notice
            && !(notice.only_unfocused && self.focused)
        {
            (self.notify)(notice);
        }
        if let Some(command) = turn.clicked {
            self.ask_from_outside(command, tx);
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
            // A question is asked where it can be seen.
            if self.owner.asks() {
                self.reopen();
            }
        }
        self.places.save(Instant::now(), false);
        // Every page takes its own: `any` would stop at the first.
        let changed = self.views.values_mut().fold(changed, |changed, view| view.page.poll() || changed);
        self.refresh_menu();
        changed
    }

    pub fn act(&mut self, action: Action, tx: &mut Tx) {
        let turn = self.owner.act(action);
        self.follow(turn, tx);
    }

    /// The user or the system wants the app to end; true when it may end now.
    pub fn quit(&mut self, at_once: bool, tx: &mut Tx) -> bool {
        let mut turn = self.owner.act(if at_once { Action::Stop } else { Action::Quit });
        if at_once && !turn.quit {
            self.follow(turn, tx);
            // The second one lets go of the backend, which ends by itself.
            turn = self.owner.act(Action::Stop);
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

    /// The user clicked a link or a notification of the app: it comes to the front and shows it.
    fn ask_from_outside(&mut self, command: Option<Command>, tx: &mut Tx) {
        let quiet = self.quiet;
        if let Some(view) = self.front() {
            view.frame.show(quiet);
        }
        match command {
            Some(command) if self.owner.server().is_some() => self.command(&command, tx),
            Some(command) => self.asked = Some(command),
            None => {}
        }
    }

    /// A link the system opens with the app. One that is none of ours is ignored.
    pub fn link(&mut self, link: &str, tx: &mut Tx) {
        match Link::read(link) {
            Some(Link::Session(id)) => self.ask_from_outside(Some(Command::OpenSession(id)), tx),
            Some(Link::Project(path)) => self.ask_from_outside(Some(Command::OpenProject(path)), tx),
            Some(Link::Host(_)) | None => eprintln!("devryan-app: a link that opens nothing was ignored"),
        }
    }

    /// The computer woke up.
    pub fn woke(&mut self) {
        self.views.values_mut().for_each(|view| view.page.woke());
    }

    /// Whether the display may sleep while the app runs. The settings keep the choice, not the shell.
    pub fn keep_awake(&mut self, on: bool) {
        self.awake.set(on);
    }

    fn tell_focus(&self) {
        if let Some(server) = self.owner.server() {
            server.connection().focused(self.focused);
        }
    }

    pub fn focus(&mut self, focused: bool, tx: &Tx) {
        if self.focused != focused {
            self.focused = focused;
            self.tell_focus();
        }
        if let (true, Some(key)) = (focused, tx.window_key()) {
            self.front = key.to_owned();
            self.refresh_menu();
        }
    }

    /// The window a command goes to: the front one, or the one that comes when none is on screen.
    fn front(&mut self) -> Option<&mut View> {
        self.reopen();
        let shown = self.views.get(&self.front).is_some_and(|view| !view.hidden);
        let key = if shown {
            Some(&self.front)
        } else {
            self.views.iter().find(|(_, view)| !view.hidden).map(|(key, _)| key)
        };
        let key = key?.clone();
        self.views.get_mut(&key)
    }

    /// A menu item, a shortcut, a link or a notification asks this of the front window's page.
    pub fn command(&mut self, command: &Command, tx: &mut Tx) {
        if let Some(view) = self.front()
            && view.page.takes(command)
        {
            view.page.command(command, tx);
        }
    }

    /// Greys what the front page does not take. Cheap when nothing changed: it is asked at every poll.
    fn refresh_menu(&mut self) {
        let page = self.views.get(&self.front).map(|view| &view.page);
        let takes = |command: &Command| page.is_some_and(|page| page.takes(command));
        let now: Vec<bool> = menu::commands().iter().map(takes).collect();
        if now != self.takes {
            if let Err(error) = self.app.set_menu(menu::items(takes)) {
                eprintln!("devryan-app: {error}");
            }
            self.takes = now;
        }
    }

    /// Light, dark or the system's, in every window.
    pub fn show_as(&mut self, scheme: ColorScheme) {
        self.scheme = scheme;
        self.app.set_color_scheme(scheme);
    }

    /// The user's choice of it, which the settings keep.
    pub fn appearance(&mut self, scheme: ColorScheme) {
        self.show_as(scheme);
        if let Some(server) = self.owner.server().cloned() {
            thread::spawn(move || {
                let kept = server.connection().put("/api/config/settings", &settings::appearance_change(scheme));
                match kept {
                    Ok(answer) if (200..300).contains(&answer.status) => {}
                    Ok(answer) => eprintln!("devryan-app: the appearance was not kept ({})", answer.status),
                    Err(failure) => eprintln!("devryan-app: the appearance was not kept ({})", failure.code),
                }
            });
        }
    }

    /// The first window moved, was resized, or fills the screen or no longer does.
    pub fn placed(&mut self, to: WindowPlacement, tx: &mut Tx) {
        self.places.moved(to, Instant::now());
        tx.wake_after(place::REST);
    }

    /// The app ends now.
    pub fn end(&mut self) {
        self.places.save(Instant::now(), true);
        self.awake.set(false);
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
            State::Failed(failure) => format!("start failed: {} ({})", failure.message, failure.code),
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

    fn theme(&self, system_dark: bool) -> &'static Theme {
        Theme::of(match self.scheme {
            ColorScheme::Light => false,
            ColorScheme::Dark => true,
            ColorScheme::System => system_dark,
        })
    }

    pub fn view(&self, cx: &mut Cx<Self>) -> El {
        let theme = self.theme(cx.system_dark());
        controls::focus(theme, cx);
        let window = col().w_full().h_full().fill(theme.background.into());
        // A hidden main window the user has closed has no view until it comes back.
        let Some(view) = self.views.get(cx.window_key().unwrap_or(MAIN)) else {
            return window;
        };
        if let Some(screen) = screens::view(self.owner.state(), view.copied, theme, cx, Self::ask) {
            return screen;
        }
        let State::Running { restarted, quitting, .. } = self.owner.state() else {
            return window;
        };
        let window = match restarted {
            Some(loss) => window.child(screens::restarted(*loss, theme, Self::ask)),
            None => window,
        };
        let window = window.child(view.page.view(theme, cx).grow(1.0));
        match quitting {
            Some(Quitting::Confirming(risk)) => window.child(screens::confirm_quit(*risk, theme, Self::ask)),
            _ => window,
        }
    }
}

#[cfg(test)]
mod tests;
