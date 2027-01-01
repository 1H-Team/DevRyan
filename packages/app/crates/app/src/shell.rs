//! What all windows share, which is Rune's one state: the owner of the backend
//! (`owner.rs`) and, for each window, what is that window's alone ([`View`]).
//! A window shows either the lifecycle's screen, the same in all of them, or
//! its page. No process is started here (`window.rs` does), so the tests run it whole.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use devryan_app_lifecycle::{Action, Consent, Failure, Next, Quitting, State};
use devryan_app_ui::screens::{self, Copied, Request};
use devryan_app_ui::sign_in::{self, Form, Hears, Wish};
use devryan_app_ui::{Theme, controls};
use rune::{AppHandle, CloseResponse, ColorScheme, Cx, El, SharedWindowSpec, Tx, WakeKey, WindowHandle, WindowPlacement, col};

use crate::awake::Awake;
use crate::command::Command;
use crate::hosts::{Guest, Heard, Hosts, LOCAL};
use crate::launch_report::milestone;
use crate::link::Link;
use crate::menu;
use crate::notice::Notify;
use crate::owner::{Owner, Turn};
use crate::page::{Page, Wake};
use crate::place::{self, Places};
use crate::server::{Server, Whose};
use crate::settings;
use crate::window;

/// The key of the window Rune opens the app with. It hides and never closes, so there is always
/// a window that hears the system ask the app to quit.
pub const MAIN: &str = "main";

/// Wakes the app when a start has taken long.
const PATIENCE: WakeKey = WakeKey::new(1);

/// Makes the page of a new window.
pub type NewPage = fn() -> Box<dyn Page>;

/// Reads the saved servers as they are now.
pub type ReadHosts = Box<dyn Fn() -> Hosts>;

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
    /// The server it shows: a key of the shell's guests.
    host: String,
    page: Box<dyn Page>,
    /// Whose things the page holds, once it has had a server.
    whose: Option<Whose>,
    /// A link from outside brought the window to its server, where nobody has signed in since.
    by_link: bool,
    copied: Copied,
    hidden: bool,
}

impl View {
    /// The one way a page gets a server. What it holds is the person's who was there, on that server: for
    /// anybody else there is a new page.
    fn give(&mut self, server: &Server, new_page: NewPage) {
        if self.whose.as_ref().is_some_and(|whose| whose != server.whose()) {
            self.empty(new_page);
        }
        self.whose = Some(server.whose().clone());
        self.by_link = false;
        self.page.connect(server.clone());
    }

    fn empty(&mut self, new_page: NewPage) {
        self.page.disconnect();
        self.page = new_page();
        self.whose = None;
    }
}

/// What a link or a notification asked of a window that had no server then.
struct Asked {
    key: String,
    host: String,
    /// Whose page it was: nobody else is asked it.
    whose: Option<Whose>,
    command: Command,
}

pub struct Shell {
    owner: Owner,
    /// The app at the door of every server a window shows or has shown.
    guests: BTreeMap<String, Guest>,
    hosts: ReadHosts,
    wake: Wake,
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
    /// Its page gets it with the server.
    asked: Option<Asked>,
    /// Where the last keys go of a field whose server has just been removed.
    nobody: Form,
    /// Windows never take the focus: the test driver's.
    quiet: bool,
}

impl Shell {
    pub fn new(owner: Owner, app: AppHandle<Self>, new_page: NewPage, hosts: ReadHosts, places: Places, notify: Notify, quiet: bool) -> Self {
        let wake: Wake = {
            let app = app.clone();
            Arc::new(move || app.wake())
        };
        let mut shell = Self {
            owner,
            guests: BTreeMap::new(),
            hosts,
            wake,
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
            nobody: Form::default(),
            quiet,
        };
        shell.add(MAIN.into(), Frame::Main(app));
        shell
    }

    /// A window on the server the user wants to see first, unless that one has just let nobody in.
    fn add(&mut self, key: String, frame: Frame) {
        let view = View {
            frame,
            host: LOCAL.into(),
            page: (self.new_page)(),
            whose: None,
            by_link: false,
            copied: Copied::NotYet,
            hidden: false,
        };
        self.views.insert(key.clone(), view);
        let first = (self.hosts)().default.unwrap_or_else(|| LOCAL.into());
        let refused = self.guests.get(&first).is_some_and(Guest::refused);
        if refused || !self.show(&key, &first) {
            self.show(&key, LOCAL);
        }
    }

    /// Shows the server `host` in the window `key`; false when there is none of that name.
    fn show(&mut self, key: &str, host: &str) -> bool {
        if host != LOCAL {
            let Some(saved) = (self.hosts)().find(host).cloned() else { return false };
            match self.guests.get_mut(host) {
                // The user may have given the name to another address since.
                Some(guest) if guest.is_at(&saved) => {
                    guest.rename(&saved.label);
                    if guest.refused() {
                        guest.knock(&self.wake);
                    }
                }
                _ => {
                    self.part(host);
                    self.guests.insert(host.into(), Guest::at(saved, &self.wake));
                }
            }
        }
        let server = self.guests.get(host).and_then(Guest::server).cloned();
        if let Some(view) = self.views.get_mut(key) {
            if view.host != host {
                // Nothing of the one server stays on screen under the other.
                view.empty(self.new_page);
                view.host = host.into();
                view.by_link = false;
            }
            if let Some(server) = server {
                view.page.disconnect();
                view.give(&server, self.new_page);
            }
        }
        true
    }

    /// The pages of `host` lose their server.
    fn leave(&mut self, host: &str) {
        if self.guests.remove(host).is_some_and(|guest| guest.server().is_some()) {
            self.views.values_mut().filter(|view| view.host == host).for_each(|view| view.page.disconnect());
        }
    }

    /// The user has given up `host`, or it is at another address now: nothing that was there stays.
    fn part(&mut self, host: &str) {
        self.guests.remove(host).into_iter().for_each(Guest::part);
        self.views
            .values_mut()
            .filter(|view| view.host == host)
            .for_each(|view| view.empty(self.new_page));
    }

    /// The saved servers are others now.
    fn take_hosts(&mut self, hosts: &Hosts) {
        let known: Vec<String> = self.guests.keys().filter(|host| *host != LOCAL).cloned().collect();
        for host in known {
            match (hosts.find(&host), self.guests.get_mut(&host)) {
                (Some(saved), Some(guest)) if guest.is_at(saved) => guest.rename(&saved.label),
                (saved, _) => {
                    self.part(&host);
                    let keys = self.views.iter().filter(|(_, view)| view.host == host).map(|(key, _)| key.clone());
                    let keys: Vec<String> = keys.collect();
                    if let Some(saved) = saved.filter(|_| !keys.is_empty()) {
                        self.guests.insert(host.clone(), Guest::at(saved.clone(), &self.wake));
                    } else {
                        for key in keys {
                            self.show(&key, LOCAL);
                        }
                    }
                }
            }
        }
    }

    /// `host` has let the user in: its pages get the server.
    fn enter(&mut self, host: &str, tx: &mut Tx) {
        let Some(server) = self.guests.get(host).and_then(Guest::server) else {
            return;
        };
        for view in self.views.values_mut().filter(|view| view.host == host) {
            view.give(server, self.new_page);
        }
        if host == LOCAL {
            milestone("signed-in");
        }
        let whose = server.whose().clone();
        if let Some(asked) = self.asked.take_if(|asked| asked.host == host)
            && asked.whose.is_none_or(|before| before == whose)
            && self.views.get(&asked.key).is_some_and(|view| view.host == host)
        {
            self.command_in(&asked.key, &asked.command, tx);
        }
    }

    /// Tells the windows what the owner's turn changed.
    fn follow(&mut self, turn: Turn, tx: &mut Tx) {
        if turn.gone {
            self.leave(LOCAL);
        }
        if let Some(connection) = self.owner.connection().filter(|_| turn.came) {
            self.guests.insert(LOCAL.into(), Guest::at_home(connection.clone(), &self.wake));
            self.tell_focus();
            self.enter(LOCAL, tx);
        }
        if let Some(notice) = turn.notice
            && !(notice.only_unfocused && self.focused)
        {
            (self.notify)(notice);
        }
        if let Some(hosts) = turn.hosts {
            self.take_hosts(&hosts);
        }
        if let Some(command) = turn.clicked {
            // Only this machine's server sends notifications.
            self.ask_from_outside(command, Some(LOCAL), tx);
        }
        if turn.quit {
            tx.quit();
        }
    }

    /// Takes what has come since the last frame; true when a view has changed. Any window may poll for all.
    pub fn poll(&mut self, tx: &mut Tx) -> bool {
        let mut changed = self.owner.look();
        while let Some(turn) = self.owner.hear() {
            changed = true;
            self.follow(turn, tx);
            // A question is asked where it can be seen.
            if self.owner.asks() {
                self.reopen();
            }
        }
        if let Some(rest) = self.owner.due() {
            tx.wake_after_key(PATIENCE, rest);
        }
        let heard = self.guests.iter_mut().map(|(host, guest)| (host.clone(), guest.poll(&self.wake)));
        let heard: Vec<(String, Heard)> = heard.filter(|(_, heard)| *heard != Heard::Nothing).collect();
        for (host, heard) in heard {
            changed = true;
            match heard {
                Heard::Came => self.enter(&host, tx),
                Heard::Gone => self.views.values_mut().filter(|view| view.host == host).for_each(|view| view.page.disconnect()),
                Heard::Door | Heard::Nothing => {}
            }
            let here = self.views.get(tx.window_key().unwrap_or(MAIN)).is_some_and(|view| view.host == host);
            if here && self.guests.get(&host).is_some_and(Guest::asks_password) {
                tx.focus_when_shown("password", false);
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

    /// The user clicked a link or a notification of the app: it comes to the front and shows it. What is of
    /// one server, `of`, is asked of a window on that one.
    fn ask_from_outside(&mut self, command: Option<Command>, of: Option<&str>, tx: &mut Tx) {
        let Some(mut key) = self.front_key() else { return };
        if let (Some(of), true) = (of, command.is_some()) {
            let there = |view: &View| view.host == of && !view.hidden;
            if !self.views.get(&key).is_some_and(there) {
                match self.views.iter().find(|(_, view)| there(view)) {
                    Some((other, _)) => key = other.clone(),
                    None => {
                        self.show(&key, of);
                    }
                }
            }
        }
        let quiet = self.quiet;
        let Some(view) = self.views.get(&key) else { return };
        view.frame.show(quiet);
        let Some(command) = command else { return };
        if self.guests.get(&view.host).and_then(Guest::server).is_some() {
            self.command_in(&key, &command, tx);
        } else {
            let (host, whose) = (view.host.clone(), view.whose.clone());
            self.asked = Some(Asked { key, host, whose, command });
        }
    }

    /// A link the system opens with the app. One that is none of ours is ignored.
    pub fn link(&mut self, link: &str, tx: &mut Tx) {
        match Link::read(link) {
            Some(Link::Session(id)) => self.ask_from_outside(Some(Command::OpenSession(id)), None, tx),
            Some(Link::Project(path)) => self.ask_from_outside(Some(Command::OpenProject(path)), None, tx),
            Some(Link::Host(host)) => {
                self.ask_from_outside(None, None, tx);
                let key = self.front_key();
                let shows = key.as_ref().and_then(|key| self.views.get(key)).is_some_and(|view| view.host == host);
                let Some(key) = key.filter(|_| !shows) else { return };
                if !self.show(&key, &host) {
                    return eprintln!("devryan-app: a link to a server that is not saved was ignored");
                }
                let inside = self.guests.get(&host).is_some_and(|guest| guest.server().is_some());
                if let Some(view) = self.views.get_mut(&key) {
                    view.by_link = !inside;
                }
            }
            None => eprintln!("devryan-app: a link that opens nothing was ignored"),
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
        if let Some(connection) = self.owner.connection() {
            connection.focused(self.focused);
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
    fn front_key(&mut self) -> Option<String> {
        self.reopen();
        if self.views.get(&self.front).is_some_and(|view| !view.hidden) {
            return Some(self.front.clone());
        }
        self.views.iter().find(|(_, view)| !view.hidden).map(|(key, _)| key.clone())
    }

    /// A menu item, a shortcut, a link or a notification asks this of the front window's page.
    pub fn command(&mut self, command: &Command, tx: &mut Tx) {
        if let Some(key) = self.front_key() {
            self.command_in(&key, command, tx);
        }
    }

    fn command_in(&mut self, key: &str, command: &Command, tx: &mut Tx) {
        if let Some(view) = self.views.get_mut(key)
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
        // They are this machine's, whatever server the window shows.
        // With the session the user has now, which the run's first connection does not know of.
        if let Some(connection) = self.guests.get(LOCAL).and_then(Guest::connection).cloned() {
            thread::spawn(move || {
                let kept = connection.put("/api/config/settings", &settings::appearance_change(scheme));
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

    /// What a sign-in screen asks, of the server its window shows.
    fn wish(&mut self, wish: Wish, tx: &mut Tx) {
        let key = tx.window_key().unwrap_or(MAIN).to_owned();
        if wish == Wish::UseLocal {
            self.show(&key, LOCAL);
            return;
        }
        let Some(guest) = self.views.get(&key).and_then(|view| self.guests.get_mut(&view.host)) else {
            return;
        };
        match wish {
            Wish::SignIn => guest.sign_in(&self.wake),
            Wish::Test(role) => guest.sign_in_as_test(role, &self.wake),
            Wish::Retry | Wish::UseLocal => guest.knock(&self.wake),
        }
    }

    /// What is typed for the server `host`.
    fn form(&mut self, host: &str) -> &mut Form {
        match self.guests.get_mut(host) {
            Some(guest) => &mut guest.form,
            None => {
                self.nobody = Form::default();
                &mut self.nobody
            }
        }
    }

    /// What the user can send on: what failed, and of which app. No path, no name, no data.
    fn diagnostics(&self) -> String {
        // Messages come from wherever something failed, and the ones about files name them.
        let told = |failure: &Failure| match failure.message.trim() {
            message if message.contains(['/', '\\']) => format!("(its message names a file) ({})", failure.code),
            message => format!("{message} ({})", failure.code),
        };
        let state = match self.owner.state() {
            State::Failed(failure) => format!("start failed: {}", told(failure)),
            State::Held {
                consent: Consent::Refused(failure),
                ..
            } => format!("start held, and its resume refused: {}", told(failure)),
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
        let (state, local) = (self.owner.state(), view.host == LOCAL);
        // How this machine's server does is nothing to a window on another's, until the app ends.
        let ending = matches!(state, State::Stopping { next: Next::Quit, .. } | State::Quit);
        if (local || ending)
            && let Some(screen) = screens::view(state, view.copied, theme, cx, Self::ask)
        {
            return screen;
        }
        let window = match state {
            State::Running { restarted: Some(loss), .. } if local => window.child(screens::restarted(*loss, theme, Self::ask)),
            _ => window,
        };
        let window = match self.guests.get(&view.host) {
            Some(guest) if guest.server().is_some() => window.child(view.page.view(theme, cx).grow(1.0)),
            Some(guest) => {
                let hears = Hears {
                    wish: Self::wish,
                    form: Self::form,
                };
                window.child(sign_in::view(&guest.door(&view.host, view.by_link), theme, cx, hears).grow(1.0))
            }
            None => window,
        };
        match state {
            State::Running {
                quitting: Some(Quitting::Confirming(risk)),
                ..
            } => window.child(screens::confirm_quit(*risk, theme, Self::ask)),
            _ => window,
        }
    }
}

#[cfg(test)]
mod tests;
