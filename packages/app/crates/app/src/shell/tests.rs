//! The whole window without a window: Rune's headless runtime draws it, and the
//! backend's facts are sent by the test. What a user sees, can reach by keyboard
//! and hears read out is asked of the same tree the system gets.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel};

use devryan_app_lifecycle::{Fact, Failure, Held, LOSS_LIMIT, Loss, Progress};
use rune::{CloseResponse, Env, Key, KeyEvent, Mods, QuitReason, QuitResponse, Runtime};
use serde_json::Value;

use super::*;
use crate::page::on;

/// A page that needs no server.
#[derive(Default)]
struct Blank {
    pressed: usize,
    disconnected: Rc<RefCell<usize>>,
}

impl Page for Blank {
    fn connect(&mut self, _connection: devryan_app_backend::Connection, _wake: Wake) {}
    fn disconnect(&mut self) {
        *self.disconnected.borrow_mut() += 1;
    }
    fn poll(&mut self) -> bool {
        false
    }
    fn view(&self, theme: &Theme, _cx: &mut Cx<Shell>) -> El {
        let words = format!("pressed {}", self.pressed);
        col().child(controls::button(
            theme,
            "press",
            &words,
            controls::Kind::Default,
            on(|page: &mut Blank, _| page.pressed += 1),
        ))
    }
}

struct Window {
    runtime: Runtime<Shell>,
    backend: Sender<News>,
    effects: Rc<RefCell<Vec<Effect>>>,
    disconnected: Rc<RefCell<usize>>,
    run: Run,
}

impl Window {
    fn open() -> Self {
        let (backend, news) = channel();
        let effects = Rc::new(RefCell::new(vec![]));
        let page = Blank::default();
        let disconnected = page.disconnected.clone();
        let carried = effects.clone();
        let shell = move || {
            let carry = Box::new(move |effect| carried.borrow_mut().push(effect));
            Shell::new(news, carry, Box::new(page), Bell::default())
        };
        let runtime = crate::window::app(shell).headless_runtime((900.0, 700.0), Env::new(false, 1.0));
        let mut window = Self {
            runtime,
            backend,
            effects,
            disconnected,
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
        self.backend.send(News::Backend(self.run, Report::Fact(fact))).unwrap();
        self.frame();
        if let Some(Effect::Start(run)) = self.effects.borrow().last() {
            self.run = *run;
        }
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
    /// What is read out: every node's role and name, in order.
    fn heard(&self) -> Vec<(String, String)> {
        let mut heard = vec![];
        nodes(&self.runtime.accessibility_json(), &mut |node| {
            let text = |key: &str| node[key].as_str().unwrap_or_default().to_owned();
            heard.push((text("role"), text("name")));
        });
        heard
    }
    fn hears(&self, words: &str) -> bool {
        self.heard().iter().any(|(_, name)| name.contains(words))
    }
    fn buttons(&self) -> Vec<String> {
        self.heard()
            .into_iter()
            .filter(|(role, _)| role.ends_with("button"))
            .map(|(_, name)| name)
            .collect()
    }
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
        let mut window = Window::with([Fact::Ready]);
        window.press("press");
        assert_eq!(window.buttons(), ["pressed 1"]);
        window.tell(Fact::Lost(loss));
        assert_eq!(*window.disconnected.borrow(), 1);
        assert!(window.hears(words) && window.hears("Starting DevRyan…"), "{:?}", window.heard());
        window.tell(Fact::Ready);
        assert!(window.hears(words) && window.hears("started it again"));
        assert_eq!(window.buttons(), ["Dismiss", "pressed 1"], "the page kept what it had");
        window.press("dismiss");
        assert_eq!(window.buttons(), ["pressed 1"]);
    }
}

#[test]
fn a_backend_that_is_lost_again_and_again_is_left_to_the_user() {
    let window = Window::with(vec![Fact::Lost(Loss::Edge); LOSS_LIMIT]);
    assert_eq!(window.buttons(), ["Copy Diagnostics", "Retry"]);
}

#[test]
fn quitting_and_closing_wait_for_the_server_and_a_second_quit_does_not() {
    let mut window = Window::with([Fact::Ready]);
    window.effects();
    assert_eq!(window.runtime.request_close(), CloseResponse::Defer);
    window.frame();
    assert_eq!(window.effects(), [Effect::Stop(Run(1))]);
    assert!(window.hears("Closing DevRyan…"));
    assert_eq!(window.runtime.request_quit(QuitReason::User), QuitResponse::Quit);
    assert_eq!(window.effects(), [Effect::Abandon(Run(1))]);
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

#[test]
fn the_diagnostics_name_the_failure_and_nothing_of_the_machine() {
    let window = Window::with([failed("bundle_rebind_failed")]);
    let text = window.runtime.state.diagnostics();
    assert!(text.contains("What happened (bundle_rebind_failed)") && !text.contains("/Users/"), "{text}");
}
