//! The whole app without a window or a process: Rune's headless runtime draws
//! it, and the backend's facts are sent by the test. What a user sees, can reach
//! by keyboard and hears read out is asked of the same tree the system gets.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use devryan_app_backend::{Address, Connection, Notice, Report};
use devryan_app_lifecycle::{Effect, Fact, Failure, Held, LOSS_LIMIT, Loss, Progress, QuitRisk, Run};
use rune::{Env, Key, KeyEvent, Mods, QuitReason, QuitResponse, Runtime};
use serde_json::{Value, json};

use super::*;
use crate::hosts::Host;
use crate::owner::News;
use crate::page::on;
use crate::server::Server;

/// A page that only says what it was told: `pressed 2, connected`.
#[derive(Default)]
struct Blank {
    pressed: usize,
    server: Option<Server>,
}

impl Page for Blank {
    fn connect(&mut self, server: Server) {
        assert!(self.server.replace(server).is_none(), "the old server was not taken back");
    }
    fn disconnect(&mut self) {
        self.server = None;
    }
    fn takes(&self, command: &Command) -> bool {
        matches!(command, Command::NewSession | Command::OpenSession(_)) && self.server.is_some()
    }
    fn command(&mut self, _command: &Command, _tx: &mut Tx) {
        self.pressed += 100;
    }
    fn woke(&mut self) {
        self.pressed += 1000;
    }
    fn poll(&mut self) -> bool {
        false
    }
    fn view(&self, theme: &Theme, _cx: &mut Cx<Shell>) -> El {
        let words = format!("pressed {}{}", self.pressed, if self.server.is_some() { ", connected" } else { "" });
        col().child(controls::button(
            theme,
            "press",
            &words,
            controls::Kind::Default,
            on(|page: &mut Blank, _| page.pressed += 1),
        ))
    }
}

/// The app with its first window.
struct Window {
    runtime: Runtime<Shell>,
    backend: Sender<News>,
    effects: Rc<RefCell<Vec<Effect>>>,
    notices: Rc<RefCell<Vec<String>>>,
    run: Run,
}

impl Window {
    fn open() -> Self {
        Self::knowing(Hosts::default())
    }
    fn knowing(hosts: Hosts) -> Self {
        let (backend, news) = channel();
        let effects = Rc::new(RefCell::new(vec![]));
        let carried = effects.clone();
        let notices = Rc::new(RefCell::new(vec![]));
        let shown = notices.clone();
        let shell = move |app| {
            let carry = Box::new(move |effect| carried.borrow_mut().push(effect));
            let notify = Box::new(move |notice: Notice| shown.borrow_mut().push(notice.title));
            let owner = Owner::new(news, carry);
            Shell::new(
                owner,
                app,
                || Box::new(Blank::default()),
                Box::new(move || hosts.clone()),
                Places::default(),
                notify,
                true,
            )
        };
        let runtime = crate::window::app(shell).headless_runtime((900.0, 700.0), Env::new(false, 1.0));
        let mut window = Self {
            runtime,
            backend,
            effects,
            notices,
            run: Run(1),
        };
        window.frame();
        window
    }
    fn with(facts: impl IntoIterator<Item = Fact>) -> Self {
        let mut window = Self::open();
        facts.into_iter().for_each(|fact| window.tell(fact));
        window
    }
    fn frame(&mut self) {
        self.runtime.frame(1.0 / 60.0);
        self.runtime.frame(1.0 / 60.0);
    }
    fn tell(&mut self, fact: Fact) {
        self.report(Report::Fact(fact));
    }
    fn report(&mut self, report: Report) {
        self.backend.send(News::Backend(self.run, report)).unwrap();
        self.frame();
        if let Some(Effect::Start(run)) = self.effects.borrow().last() {
            self.run = *run;
        }
    }
    /// The backend is there and the owner signed in.
    fn ready(&mut self) {
        self.report(Report::Connected(Connection::unconnected().unwrap()));
        self.tell(Fact::Ready);
    }
    fn press(&mut self, key: &str) {
        self.runtime.click(key);
        self.frame();
    }
    fn key(&mut self, key: Key) {
        self.runtime.key(KeyEvent { key, mods: Mods::default() });
        self.frame();
    }
    fn effects(&self) -> Vec<Effect> {
        std::mem::take(&mut *self.effects.borrow_mut())
    }
    fn heard(&self) -> Vec<(String, String)> {
        heard(&self.runtime)
    }
    fn hears(&self, words: &str) -> bool {
        self.heard().iter().any(|(_, name)| name.contains(words))
    }
    fn buttons(&self) -> Vec<String> {
        buttons(&self.runtime)
    }
    fn new_window(&mut self) {
        self.runtime.update(|shell, tx| shell.new_window(tx));
        self.frame();
    }
    /// Does `act` in another window, after a frame of it and before one.
    fn other<R>(&mut self, key: &str, act: impl FnOnce(&mut Runtime<Shell>) -> R) -> R {
        let act = |window: &mut Runtime<Shell>| {
            window.frame(1.0 / 60.0);
            let result = act(window);
            window.frame(1.0 / 60.0);
            result
        };
        let result = self.runtime.with_window(key, act).unwrap_or_else(|| panic!("{key} is not open"));
        self.frame();
        result
    }
    fn others(&self) -> Vec<&str> {
        self.runtime.shared_window_keys()
    }
}

/// What is read out: every node's role and name, in order.
fn heard(window: &Runtime<Shell>) -> Vec<(String, String)> {
    let mut heard = vec![];
    nodes(&window.accessibility_json(), &mut |node| {
        let text = |key: &str| node[key].as_str().unwrap_or_default().to_owned();
        heard.push((text("role"), text("name")));
    });
    heard
}

fn buttons(window: &Runtime<Shell>) -> Vec<String> {
    heard(window)
        .into_iter()
        .filter(|(role, _)| role.ends_with("button"))
        .map(|(_, name)| name)
        .collect()
}

fn nodes(value: &Value, see: &mut impl FnMut(&Value)) {
    match value {
        Value::Object(fields) => {
            if fields.contains_key("role") {
                see(value);
            }
            fields.values().for_each(|field| nodes(field, see));
        }
        Value::Array(values) => values.iter().for_each(|value| nodes(value, see)),
        _ => {}
    }
}

fn failed(code: &str) -> Fact {
    Fact::StartFailed(Failure::new(code, "What happened"))
}

fn held(can_resume: bool) -> Fact {
    Fact::Held(Held { revision: 4, can_resume })
}

#[test]
fn the_first_frame_already_says_that_the_app_starts() {
    let mut window = Window::open();
    assert!(window.hears("Starting DevRyan…"), "{:?}", window.heard());
    assert_eq!(window.effects(), [Effect::Start(Run(1))]);
    window.tell(Fact::Progress(Progress::Phase("bundle_data_copy".into())));
    assert!(window.hears("Updating the runtime: copying your data…"));
}

/// Every screen with something to decide: its title, and its buttons in the order Tab goes through them.
#[test]
fn every_trouble_has_its_screen_and_a_way_on() {
    let start = ("Startup needs attention", vec!["Copy Diagnostics", "Retry"]);
    let owned = ("Another DevRyan is running", vec!["Quit DevRyan", "Retry"]);
    let restart = ("Restart your computer to continue", vec!["Copy Diagnostics", "Quit DevRyan"]);
    let recovery = |buttons| ("Runtime recovery is required", buttons);
    for (fact, (title, buttons)) in [
        (failed("server_not_ready"), start),
        (failed("runtime_service_owner_exists"), owned),
        (failed("bundle_reboot_required"), restart),
        (held(true), recovery(vec!["Retry", "Resume retained runtime"])),
        (held(false), recovery(vec!["Retry"])),
    ] {
        let mut window = Window::with([fact]);
        let heard = window.heard();
        assert!(heard.contains(&("heading".into(), title.into())), "{title}: {heard:?}");
        assert!(heard.iter().any(|(role, _)| role == "alert"), "{title}: {heard:?}");
        assert_eq!(window.buttons(), buttons, "{title}");
        nodes(&window.runtime.accessibility_json(), &mut |node| {
            let wide = node["role"] == "label" && node["bounds"][2].as_f64().unwrap() > 461.0;
            assert!(!wide, "{title}: a text that does not wrap: {}", node["name"]);
        });
        // Each is reached by Tab, and after the last comes the first again.
        let mut reached = vec![];
        for _ in 0..buttons.len() {
            window.key(Key::Tab);
            reached.push(focused(&window));
        }
        reached.dedup();
        assert_eq!(reached.len(), buttons.len(), "{title}: {reached:?}");
    }
}

fn focused(window: &Window) -> String {
    let mut focused = None;
    nodes(&window.runtime.accessibility_json(), &mut |node| {
        if node["states"].as_array().is_some_and(|states| states.contains(&"focused".into())) && node["key"].is_string() {
            focused = node["name"].as_str().map(str::to_owned);
        }
    });
    focused.expect("a control has the focus")
}

#[test]
fn a_failure_is_shown_with_its_code_and_return_tries_again() {
    let mut window = Window::with([failed("bundle_rebind_failed")]);
    assert!(window.hears("What happened (bundle_rebind_failed)"));
    window.effects();
    window.key(Key::Enter);
    assert_eq!(window.effects(), [Effect::Start(Run(2))]);
    assert!(window.hears("Starting DevRyan…"));
}

#[test]
fn a_held_start_asks_twice_and_says_what_was_refused() {
    let mut window = Window::with([held(true)]);
    window.effects();
    window.press("resume");
    assert_eq!(window.buttons(), ["Cancel", "Resume and restart"]);
    assert_eq!(window.effects(), []);
    window.press("confirm-resume");
    assert_eq!(window.effects(), [Effect::Resume(Run(1), 4)]);
    assert_eq!(window.buttons(), [""; 0]);
    window.tell(Fact::ResumeRefused(Failure::new("bundle_recovery_proof_required", "")));
    assert!(window.hears("bundle_recovery_proof_required") && window.buttons().contains(&"Resume retained runtime".into()));
}

#[test]
fn a_lost_backend_is_told_while_it_starts_again_and_after() {
    for (loss, words) in [(Loss::Server, "stopped unexpectedly"), (Loss::Edge, "connection to the local service was lost")] {
        let mut window = Window::open();
        window.ready();
        window.press("press");
        assert_eq!(window.buttons(), ["pressed 1, connected"]);
        window.tell(Fact::Lost(loss));
        assert!(window.hears(words) && window.hears("Starting DevRyan…"), "{:?}", window.heard());
        window.ready();
        assert!(window.hears(words) && window.hears("started it again"));
        assert_eq!(window.buttons(), ["Dismiss", "pressed 1, connected"], "the page kept what it had");
        window.press("dismiss");
        assert_eq!(window.buttons(), ["pressed 1, connected"]);
    }
}

#[test]
fn a_connection_of_a_run_that_is_over_reaches_no_page() {
    let mut window = Window::open();
    window.tell(Fact::Lost(Loss::Edge));
    window.run = Run(1);
    window.report(Report::Connected(Connection::unconnected().unwrap()));
    window.run = Run(2);
    window.tell(Fact::Ready);
    assert_eq!(window.buttons(), ["Dismiss"], "there is no server to show a page of");
    window.report(Report::Connected(Connection::unconnected().unwrap()));
    assert_eq!(window.buttons(), ["Dismiss", "pressed 0, connected"]);
}

/// One backend however many windows: each has a page of its own on the same server.
#[test]
fn a_second_window_is_another_view_of_the_same_backend() {
    let mut app = Window::open();
    app.ready();
    app.new_window();
    assert_eq!(app.others(), ["main-2"]);
    app.other("main-2", |window| window.click("press"));
    assert_eq!(app.other("main-2", |window| buttons(window)), ["pressed 1, connected"]);
    assert_eq!(app.buttons(), ["pressed 0, connected"]);
    assert_eq!(app.effects(), [Effect::Start(Run(1))], "a window starts nothing");
}

#[test]
fn a_backend_that_restarts_is_told_in_every_window_and_each_keeps_its_page() {
    let mut app = Window::open();
    app.ready();
    app.new_window();
    app.other("main-2", |window| window.click("press"));
    app.effects();
    app.tell(Fact::Lost(Loss::Server));
    assert_eq!(app.effects(), [Effect::Start(Run(2))], "one restart for all");
    for heard in [app.heard(), app.other("main-2", |window| heard(window))] {
        assert!(heard.iter().any(|(_, name)| name.contains("stopped unexpectedly")), "{heard:?}");
    }
    app.ready();
    assert_eq!(app.buttons(), ["Dismiss", "pressed 0, connected"]);
    assert_eq!(app.other("main-2", |window| buttons(window)), ["Dismiss", "pressed 1, connected"]);
    // It is one notice: read in one window it is read.
    app.other("main-2", |window| window.click("dismiss"));
    assert_eq!(app.buttons(), ["pressed 0, connected"]);
}

#[test]
fn closing_one_of_two_windows_closes_it_and_the_backend_goes_on() {
    let mut app = Window::open();
    app.ready();
    app.new_window();
    app.effects();
    assert!(app.runtime.request_close_window("main-2"));
    app.frame();
    assert_eq!((app.others(), app.effects()), (vec![], vec![]));
    assert_eq!(app.runtime.state.views.len(), 1, "its page is gone with it");
    // The next is a new one, never the closed one's key.
    app.new_window();
    assert_eq!(app.others(), ["main-3"]);
}

/// The first window can only hide, so its view is what tells it closed from hidden.
#[test]
fn closing_the_first_of_two_windows_forgets_it() {
    let mut app = Window::open();
    app.ready();
    app.new_window();
    app.press("press");
    app.runtime.request_close();
    app.frame();
    assert_eq!(app.runtime.state.views.keys().collect::<Vec<_>>(), ["main-2"]);
    assert_eq!(app.other("main-2", |window| buttons(window)), ["pressed 0, connected"]);
}

#[test]
fn the_last_window_hides_and_comes_back_as_it_was_on_the_same_backend() {
    let mut app = Window::open();
    app.ready();
    app.press("press");
    app.effects();
    assert_eq!(app.runtime.request_close(), CloseResponse::Defer);
    app.frame();
    assert_eq!(app.effects(), [], "the server goes on");
    assert!(app.runtime.state.views[MAIN].hidden);
    assert!(app.runtime.state.reopen());
    app.frame();
    assert_eq!(app.buttons(), ["pressed 1, connected"]);
    assert!(!app.runtime.state.reopen(), "a window that shows is Rune's to bring forward");
}

/// Both ways to the last window: the first was closed before it, and it was opened after.
#[test]
fn the_last_window_may_be_another_than_the_first() {
    let mut app = Window::open();
    app.ready();
    app.new_window();
    app.runtime.request_close();
    app.frame();
    app.other("main-2", |window| window.click("press"));
    app.effects();
    assert!(!app.runtime.request_close_window("main-2"), "it hides");
    app.frame();
    assert_eq!((app.others(), app.effects()), (vec![], vec![]));
    app.new_window();
    assert_eq!(app.others(), ["main-2"], "with none on screen the hidden one comes");
    assert_eq!(app.other("main-2", |window| buttons(window)), ["pressed 1, connected"]);
    // What happened meanwhile is the owner's, so the window has it.
    assert_eq!(app.runtime.request_quit(QuitReason::User), QuitResponse::Defer);
    assert_eq!(app.effects(), [Effect::CheckQuit(Run(1))]);
}

#[test]
fn a_backend_that_is_lost_again_and_again_is_left_to_the_user() {
    let window = Window::with(vec![Fact::Lost(Loss::Edge); LOSS_LIMIT]);
    assert_eq!(window.buttons(), ["Copy Diagnostics", "Retry"]);
}

#[test]
fn a_menu_command_goes_to_the_front_window_and_only_if_its_page_takes_it() {
    let mut app = Window::open();
    let ask = |app: &mut Window, command| {
        app.runtime.update(|shell, tx| shell.command(&command, tx));
        app.frame();
    };
    ask(&mut app, Command::NewSession);
    app.ready();
    ask(&mut app, Command::Git);
    assert_eq!(app.buttons(), ["pressed 0, connected"], "not taken: once without a server, once not at all");
    app.new_window();
    app.other("main-2", |window| window.window_focus(true));
    ask(&mut app, Command::NewSession);
    assert_eq!(app.other("main-2", |window| buttons(window)), ["pressed 100, connected"]);
    assert_eq!(app.buttons(), ["pressed 0, connected"]);
    // Its window is gone: the command goes to the one that is left, hidden or not.
    app.runtime.request_close_window("main-2");
    app.runtime.request_close();
    ask(&mut app, Command::NewSession);
    assert_eq!(app.buttons(), ["pressed 100, connected"]);
    assert!(!app.runtime.state.views[MAIN].hidden);
}

#[test]
fn a_notice_is_shown_unless_the_user_looks_at_the_app() {
    let mut app = Window::open();
    app.ready();
    let notice = |title: &str, only_unfocused| Notice {
        title: title.into(),
        body: String::new(),
        session: None,
        only_unfocused,
    };
    app.report(Report::Notice(notice("one", true)));
    app.runtime.window_focus(true);
    app.report(Report::Notice(notice("two", true)));
    app.report(Report::Notice(notice("three", false)));
    app.runtime.window_focus(false);
    app.report(Report::Notice(notice("four", true)));
    assert_eq!(*app.notices.borrow(), ["one", "three", "four"]);
}

#[test]
fn what_is_asked_from_outside_comes_to_the_front_and_waits_for_the_server() {
    let mut app = Window::open();
    app.runtime.request_close();
    app.runtime.update(|shell, tx| shell.link("devryan://session/ses_1", tx));
    app.frame();
    assert!(!app.runtime.state.views[MAIN].hidden);
    app.ready();
    assert_eq!(app.buttons(), ["pressed 100, connected"]);
    for clicked in [Some(Command::OpenSession("ses_1".into())), None] {
        app.runtime.request_close();
        app.backend.send(News::Clicked(clicked)).unwrap();
        app.frame();
        assert!(!app.runtime.state.views[MAIN].hidden);
    }
    // What the page cannot show and what is no link of ours change nothing.
    app.runtime.update(|shell, tx| {
        shell.link("devryan://project/x", tx);
        shell.link("https://example.com", tx);
    });
    app.frame();
    assert_eq!(app.buttons(), ["pressed 200, connected"]);
}

/// A DevRyan on another machine, by its answers: to `/health`, and to who comes with which password.
fn elsewhere(accounts: bool) -> (Hosts, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = Address::read(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let asked = Arc::new(Mutex::new(vec![]));
    let heard = asked.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 4096];
            let mut read = 0;
            // The whole request fits, and its body is JSON or there is none.
            let request = loop {
                read += stream.read(&mut request[read..]).unwrap();
                let text = String::from_utf8_lossy(&request[..read]).into_owned();
                if (text.starts_with("GET") && text.ends_with("\r\n\r\n")) || text.ends_with('}') {
                    break text;
                }
            };
            let right = request.contains("made up");
            let (status, session, body) = if request.starts_with("GET /health") {
                (200, "", r#"{"devryanVersion":"2.0.15"}"#.to_owned())
            } else if right || request.contains("cookie: s=1") {
                (200, "Set-Cookie: s=1\r\n", r#"{"authenticated":true}"#.to_owned())
            } else {
                let mode = if accounts { "multi-user" } else { "local" };
                (401, "", format!(r#"{{"authenticated":false,"mode":"{mode}"}}"#))
            };
            heard.lock().unwrap().push(request);
            write!(
                stream,
                "HTTP/1.1 {status} X\r\nConnection: close\r\n{session}Content-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let host = Host {
        id: "office".into(),
        label: "Office".into(),
        address,
    };
    let hosts = Hosts {
        saved: vec![host],
        default: None,
    };
    (hosts, asked)
}

impl Window {
    /// Frames until the window says `words`: what it waits for comes from another thread.
    fn waits_for(&mut self, words: &str) {
        let since = Instant::now();
        while !self.hears(words) {
            assert!(since.elapsed() < Duration::from_secs(20), "no {words}: {:?}", self.heard());
            thread::sleep(Duration::from_millis(5));
            self.frame();
        }
    }
    fn types(&mut self, key: &str, text: &str) {
        self.press(key);
        self.key(Key::Text(text.into()));
    }
    fn link(&mut self, link: &str) {
        self.runtime.update(|shell, tx| shell.link(link, tx));
        self.frame();
    }
}

#[test]
fn a_link_shows_a_saved_server_and_a_person_signs_in_to_it() {
    let (hosts, asked) = elsewhere(true);
    let mut app = Window::knowing(hosts);
    app.ready();
    app.press("press");
    app.link("devryan://host/nowhere");
    assert_eq!(app.buttons(), ["pressed 1, connected"]);

    app.link("devryan://host/office");
    app.waits_for("Sign in to DevRyan");
    assert_eq!(app.buttons(), ["Connect", "Use Local"]);
    // Return sends nothing while something is missing.
    app.types("password", "not this");
    app.key(Key::Enter);
    assert_eq!(app.buttons(), ["Connect", "Use Local"]);
    assert!(!app.runtime.accessibility_json().to_string().contains("not this"), "the password is read out");
    app.types("email", "one@example.com");
    app.press("connect");
    app.waits_for("Incorrect password. Try again.");
    app.types("password", "made up");
    app.key(Key::Enter);
    app.waits_for("pressed 0, connected");
    assert!(asked.lock().unwrap().iter().any(|request| request.contains(r#""email":"one@example.com""#)));

    // The other windows stay where they are, and a new one on the same server is let in at once.
    app.new_window();
    assert_eq!(app.other("main-2", |window| buttons(window)), ["pressed 0, connected"]);
    // This machine's server may go: a window on another's does not notice, and asks nobody again.
    app.tell(Fact::Lost(Loss::Server));
    assert_eq!(app.buttons(), ["pressed 0, connected"]);
    let requests = asked.lock().unwrap().len();
    app.runtime.update(|shell, _| assert!(shell.show(MAIN, LOCAL)));
    app.frame();
    assert!(app.hears("The local service stopped unexpectedly."), "{:?}", app.heard());
    app.link("openchamber://host/office");
    assert_eq!(app.buttons(), ["pressed 0, connected"]);
    assert_eq!(asked.lock().unwrap().len(), requests);
}

#[test]
fn a_restart_behind_a_hidden_window_brings_nothing_up() {
    let mut app = Window::open();
    app.ready();
    app.runtime.request_close();
    app.tell(Fact::Lost(Loss::Server));
    app.ready();
    assert!(app.runtime.state.views[MAIN].hidden);
}

#[test]
fn a_first_server_that_is_away_is_said_and_can_be_left() {
    let hosts = Hosts::read(&json!({
        "desktopDefaultHostId": "away",
        "desktopHosts": [{ "id": "away", "label": "Away", "url": "http://127.0.0.1:1" }],
    }));
    let mut app = Window::knowing(hosts);
    app.waits_for("Could not connect to \"Away\".");
    assert_eq!(app.buttons(), ["Use Local", "Retry Connection"]);
    app.press("retry");
    app.waits_for("Could not connect to \"Away\".");
    app.ready();
    // A window beside it opens where there is someone.
    app.new_window();
    assert_eq!(app.other("main-2", |window| buttons(window)), ["pressed 0, connected"]);
    app.press("use-local");
    assert_eq!(app.buttons(), ["pressed 0, connected"]);
}

#[test]
fn a_server_with_a_password_only_asks_for_no_email() {
    let (mut hosts, _asked) = elsewhere(false);
    hosts.default = Some("office".into());
    let mut app = Window::knowing(hosts);
    app.waits_for("Unlock DevRyan");
    assert!(!app.hears("Email address"));
    app.types("password", "made up");
    app.press("connect");
    app.waits_for("pressed 0, connected");
    // The end of the app is every window's.
    app.runtime.update(|shell, tx| shell.act(Action::Quit, tx));
    app.frame();
    assert!(app.hears("Closing DevRyan…"), "{:?}", app.heard());
}

#[test]
fn every_page_hears_that_the_computer_slept() {
    let mut app = Window::open();
    app.ready();
    app.new_window();
    app.runtime.update(|shell, _| shell.woke());
    app.frame();
    assert_eq!(app.buttons(), ["pressed 1000, connected"]);
    assert_eq!(app.other("main-2", |window| buttons(window)), ["pressed 1000, connected"]);
}

#[test]
fn the_chosen_appearance_wins_over_the_systems() {
    let mut app = Window::open();
    let mut dark = |scheme| {
        app.runtime.state.show_as(scheme);
        [false, true].map(|system| app.runtime.state.theme(system).dark)
    };
    assert_eq!(dark(ColorScheme::Light), [false, false]);
    assert_eq!(dark(ColorScheme::Dark), [true, true]);
    assert_eq!(dark(ColorScheme::System), [false, true]);
}

#[test]
fn quitting_waits_for_the_server_and_a_second_quit_does_not() {
    let mut window = Window::with([Fact::Ready]);
    window.effects();
    assert_eq!(window.runtime.request_quit(QuitReason::User), QuitResponse::Defer);
    window.frame();
    assert_eq!(window.effects(), [Effect::CheckQuit(Run(1))]);
    window.tell(Fact::QuitRisk(QuitRisk::default()));
    assert_eq!(window.effects(), [Effect::Stop(Run(1))]);
    assert!(window.hears("Closing DevRyan…"));
    assert_eq!(window.runtime.request_quit(QuitReason::User), QuitResponse::Quit);
    assert_eq!(window.effects(), [Effect::Abandon(Run(1))]);
}

const BUSY: QuitRisk = QuitRisk {
    tunnel: true,
    running: Some(1),
    pending: Some(2),
    unverified: true,
};

/// The app with its window hidden, asked to quit while it has work.
#[test]
fn a_quit_that_would_interrupt_work_is_asked_about_where_it_can_be_seen() {
    let mut app = Window::open();
    app.ready();
    app.press("press");
    app.runtime.request_close();
    app.runtime.request_quit(QuitReason::User);
    app.frame();
    assert!(app.runtime.state.views[MAIN].hidden, "nothing to ask yet");
    app.tell(Fact::QuitRisk(BUSY));
    assert!(!app.runtime.state.views[MAIN].hidden);
    let words = "DevRyan detected an active tunnel, 1 running scheduled task, 2 pending scheduled tasks, \
        background activity that could not be verified. Quitting now will stop owned background processes and may interrupt pending work.";
    assert!(app.hears(words) && app.hears("Quit DevRyan?"), "{:?}", app.heard());
    assert!(app.heard().iter().any(|(role, _)| role == "alert-dialog"), "{:?}", app.heard());
    app.effects();

    // Tab stays in the question; Return and Escape keep the app.
    assert_eq!(focused(&app), "Cancel");
    app.key(Key::Tab);
    assert_eq!(focused(&app), "Quit Now");
    app.key(Key::Tab);
    assert_eq!(focused(&app), "Cancel");
    for key in [Key::Enter, Key::Escape] {
        app.key(key);
        assert!(!app.hears("Quit DevRyan?") && app.effects().is_empty());
        app.runtime.request_quit(QuitReason::User);
        app.tell(Fact::QuitRisk(BUSY));
        app.effects();
    }
    app.press("quit-now");
    assert_eq!(app.effects(), [Effect::Stop(Run(1))]);
    assert!(app.hears("Closing DevRyan…"));
}

#[test]
fn a_previous_app_that_stays_is_named_and_the_user_need_not_wait() {
    let mut window = Window::with([Fact::Progress(Progress::PreviousStays)]);
    assert!(window.hears("The previous DevRyan is still closing."));
    assert_eq!(window.buttons(), ["Quit DevRyan"]);
    window.effects();
    window.press("quit");
    assert_eq!(window.effects(), [Effect::Stop(Run(1))]);
}

#[test]
fn a_session_that_ends_is_not_held_up() {
    let mut window = Window::with([Fact::Ready]);
    window.effects();
    assert_eq!(window.runtime.request_quit(QuitReason::SessionEnd), QuitResponse::Quit);
    assert_eq!(window.effects(), [Effect::Stop(Run(1)), Effect::Abandon(Run(1))]);
}

#[test]
fn a_stop_signal_ends_the_app_through_its_server() {
    let mut window = Window::with([Fact::Ready]);
    window.effects();
    window.backend.send(News::StopRequested).unwrap();
    window.frame();
    assert_eq!(window.effects(), [Effect::Stop(Run(1))]);
}

/// What fails about a file says which: the code is enough for whoever helps.
#[test]
fn the_diagnostics_name_the_failure_and_nothing_of_the_machine() {
    let window = Window::with([failed("bundle_rebind_failed")]);
    let text = window.runtime.state.diagnostics();
    assert!(text.contains("What happened (bundle_rebind_failed)"), "{text}");

    let failure = |path: &str| Failure::new("bundle_file_denied", format!("EACCES: permission denied, open '{path}'"));
    for path in ["/Users/someone/.config/devryan/x", "~/Library/x", r"C:\Users\someone"] {
        let mut refused = Window::with([held(true)]);
        refused.press("resume");
        refused.press("confirm-resume");
        refused.tell(Fact::ResumeRefused(failure(path)));
        for window in [Window::with([Fact::StartFailed(failure(path))]), refused] {
            assert!(window.hears(path), "the screen says it all");
            let text = window.runtime.state.diagnostics();
            assert!(
                text.contains("bundle_file_denied") && !text.contains(path) && !text.contains("EACCES"),
                "{text}"
            );
        }
    }
}

#[test]
fn a_password_is_gone_from_the_form_once_it_is_sent() {
    let (mut hosts, _asked) = elsewhere(false);
    hosts.default = Some("office".into());
    let mut app = Window::knowing(hosts);
    app.waits_for("Unlock DevRyan");
    app.types("password", "not this");
    let typed = |app: &Window| app.runtime.state.guests["office"].form.password.text.to_string();
    assert_eq!(typed(&app), "not this");
    app.press("connect");
    assert_eq!(typed(&app), "");
}

/// What is still answered to whoever was there before ends their session, not the next one.
#[test]
fn each_sign_in_has_a_session_of_its_own() {
    let (mut hosts, _asked) = elsewhere(false);
    hosts.default = Some("office".into());
    let mut app = Window::knowing(hosts);
    app.waits_for("Unlock DevRyan");
    let now = |app: &Window| app.runtime.state.guests["office"].connection().unwrap().clone();
    let before = now(&app);
    app.types("password", "made up");
    app.press("connect");
    app.waits_for("pressed 0, connected");
    before.sign_out();
    assert!(now(&app).signed_in());
}

#[test]
fn a_sign_in_names_its_server_and_says_when_a_link_brought_it() {
    let (hosts, _asked) = elsewhere(true);
    let address = hosts.saved[0].address.to_string();
    let mut app = Window::knowing(Hosts {
        default: Some("office".into()),
        ..hosts.clone()
    });
    app.waits_for("Sign in to DevRyan");
    assert!(app.hears("Office") && app.hears(&address), "{:?}", app.heard());
    assert!(!app.hears("A link outside DevRyan"));

    let mut app = Window::knowing(hosts);
    app.ready();
    app.link("devryan://host/office");
    app.waits_for("Sign in to DevRyan");
    assert!(app.hears("A link outside DevRyan opened this server."), "{:?}", app.heard());
    // The user's own way there is no link's.
    app.press("use-local");
    app.runtime.update(|shell, _| assert!(shell.show(MAIN, "office")));
    app.frame();
    assert!(app.hears("Sign in to DevRyan") && !app.hears("A link outside DevRyan"));
}

/// A notification is this machine's, whatever server the front window shows.
#[test]
fn a_clicked_notification_opens_its_session_on_this_machines_server() {
    let (hosts, _asked) = elsewhere(false);
    let mut app = Window::knowing(hosts);
    app.ready();
    app.link("devryan://host/office");
    app.waits_for("Unlock DevRyan");
    app.types("password", "made up");
    app.press("connect");
    app.waits_for("pressed 0, connected");
    app.new_window();
    let click = |app: &mut Window| {
        app.backend.send(News::Clicked(Some(Command::OpenSession("ses_1".into())))).unwrap();
        app.frame();
    };
    click(&mut app);
    assert_eq!(app.buttons(), ["pressed 0, connected"], "the other server was asked");
    assert_eq!(app.other("main-2", |window| buttons(window)), ["pressed 100, connected"]);
    // With no window there, the front one goes.
    app.runtime.request_close_window("main-2");
    app.frame();
    click(&mut app);
    assert_eq!(app.runtime.state.views[MAIN].host, LOCAL);
    assert_eq!(app.buttons(), ["pressed 100, connected"]);
}

#[test]
fn a_start_that_hangs_is_said_and_can_be_left() {
    let mut app = Window::open();
    let later = |app: &mut Window, seconds| {
        app.runtime.state.owner.age(Duration::from_secs(seconds));
        // Another poll, as the timer brings it.
        app.runtime.state.app.wake();
        app.frame();
    };
    later(&mut app, 50);
    app.tell(Fact::Progress(Progress::Phase("bundle_data_copy".into())));
    later(&mut app, 50);
    assert_eq!(app.buttons(), [""; 0]);
    later(&mut app, 11);
    assert!(
        app.hears("waiting is safe. Quitting interrupts it, and DevRyan begins again at the next start.") && app.hears("copying your data"),
        "{:?}",
        app.heard()
    );
    assert_eq!(app.buttons(), ["Copy Diagnostics", "Quit DevRyan"]);
    app.tell(Fact::Progress(Progress::Phase("bundle_selection".into())));
    assert_eq!(app.buttons(), [""; 0], "it went on");
    later(&mut app, 61);
    app.effects();
    app.press("quit");
    assert_eq!(app.effects(), [Effect::Stop(Run(1))]);
}
