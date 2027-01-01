//! The page without a window: what is shown, read out and reached by keyboard.

use std::sync::mpsc::channel;

use devryan_app_backend::{Connection, Report};
use devryan_app_client::sessions::{Group as Branch, Node, Project, Session};
use devryan_app_lifecycle::{Effect, Fact};
use rune::{Env, Mods, Runtime};
use serde_json::Value;

use super::*;
use crate::hosts::Hosts;
use crate::owner::{News, Owner};
use crate::place::Places;

fn session(id: &str, title: &str, dot: Dot) -> Node {
    let mut session = Session::default();
    (session.id, session.title, session.words) = (id.into(), title.into(), title.to_lowercase());
    Node {
        session: Arc::new(session),
        dot,
        permissions: 0,
        ancestor: false,
        children: vec![],
    }
}

fn group(id: &str, kind: Group, sessions: Vec<Node>) -> Branch {
    Branch {
        id: id.into(),
        kind,
        name: id.into(),
        headed: true,
        description: String::new(),
        directory: None,
        words: id.into(),
        sessions,
    }
}

fn list() -> List {
    let mut parent = session("s1", "Fix the parser", Dot::Working);
    parent.children.push(session("s2", "Look for callers", Dot::Idle));
    parent.permissions = 1;
    let main = group("main", Group::Main, vec![parent, session("s3", "Write the docs", Dot::Completed)]);
    let project = |id: &str, groups| Project {
        id: id.into(),
        name: id.into(),
        path: format!("/home/{id}"),
        description: format!("~/{id}"),
        collapsed: false,
        groups,
    };
    let many = (0..40).map(|at| session(&format!("m{at}"), &format!("Many {at}"), Dot::Idle)).collect();
    List {
        projects: vec![
            project("one", vec![main, group("archived", Group::Archived, vec![])]),
            project("two", vec![group("dev", Group::Main, many)]),
        ],
        last_open: None,
    }
}

struct Window(Runtime<Shell>);

impl Window {
    fn open(sessions: Sessions) -> Self {
        let (backend, news) = channel();
        let starts = Arc::new(std::sync::Mutex::new(None));
        let started = starts.clone();
        let shell = move |app| {
            let carry = Box::new(move |effect| {
                if let Effect::Start(run) = effect {
                    *started.lock().unwrap() = Some(run);
                }
            });
            let owner = Owner::new(news, carry);
            Shell::new(
                owner,
                app,
                || Box::new(SessionsPage::default()),
                Box::new(Hosts::default),
                Places::default(),
                Box::new(|_| {}),
                true,
            )
        };
        let mut window = Self(crate::window::app(shell).headless_runtime((900.0, 700.0), Env::new(false, 1.0)));
        window.frame();
        let run = starts.lock().unwrap().unwrap();
        for report in [Report::Connected(Connection::unconnected().unwrap()), Report::Fact(Fact::Ready)] {
            backend.send(News::Backend(run, report)).unwrap();
        }
        window.frame();
        window.page(|page| {
            // From here on the test is the client.
            page.watching = None;
            page.sessions = Some(Arc::new(sessions));
            page.lay_out();
        });
        window
    }
    fn frame(&mut self) {
        for _ in 0..3 {
            self.0.frame(1.0 / 60.0);
        }
    }
    fn page<R: 'static>(&mut self, act: impl FnOnce(&mut SessionsPage) -> R) -> R {
        let mut result = None;
        self.0.update(|shell, _| result = shell.page_mut::<SessionsPage>(None).map(act));
        self.frame();
        result.unwrap()
    }
    fn key(&mut self, key: Key) {
        self.0.key(KeyEvent { key, mods: Mods::default() });
        self.frame();
    }
    fn write(&mut self, words: &str) {
        words.chars().for_each(|letter| self.key(Key::Text(letter.to_string())));
    }
    fn cursor(&mut self) -> String {
        self.page(|page| page.cursor.clone().unwrap_or_default())
    }
    fn focus(&self) -> String {
        self.0
            .elements()
            .into_iter()
            .find(|element| element.focused)
            .and_then(|element| element.key)
            .unwrap_or_default()
    }
    /// Where the element of this key is, when it exists.
    fn at(&self, key: &str) -> Option<[f32; 4]> {
        self.0
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .map(|element| element.rect)
    }
    /// The nodes of one role that are read out.
    fn heard(&self, role: &str) -> Vec<Value> {
        fn walk(value: &Value, role: &str, into: &mut Vec<Value>) {
            match value {
                Value::Array(items) => items.iter().for_each(|item| walk(item, role, into)),
                Value::Object(fields) => {
                    if fields.get("role").and_then(Value::as_str).is_some_and(|own| own.ends_with(role)) {
                        into.push(value.clone());
                    }
                    fields.values().for_each(|item| walk(item, role, into));
                }
                _ => {}
            }
        }
        let mut heard = vec![];
        walk(&self.0.accessibility_json(), role, &mut heard);
        heard
    }
    fn names(&self, role: &str) -> Vec<String> {
        self.heard(role)
            .iter()
            .map(|node| node["name"].as_str().unwrap_or_default().to_owned())
            .collect()
    }
}

#[test]
fn rows_are_read_out_with_level_place_and_state() {
    let window = Window::open(Sessions::Ready(list()));
    let items = window.heard("tree-item");
    let of = |name: &str| {
        items
            .iter()
            .find(|item| item["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {items:?}"))
            .to_string()
    };
    let first = of("Fix the parser");
    for said in ["Session active, Permission required", "\"level\":3", "\"collapsed\""] {
        assert!(first.contains(said), "{said} is not in {first}");
    }
    assert!(of("one").contains("~/one"));
    assert!(
        !items.iter().any(|item| item["name"] == "Look for callers"),
        "a closed row shows what is below it"
    );
    assert!(items.len() < 40, "rows out of view exist: {}", items.len());
}

#[test]
fn every_row_is_reached_with_the_keyboard() {
    let mut window = Window::open(Sessions::Ready(list()));
    window.key(Key::Tab);
    assert_eq!(window.focus(), SEARCH);
    window.key(Key::Tab);
    assert_eq!((window.focus(), window.cursor()), (LIST.into(), "project:one".into()));
    let page = window.page(|page| page.lines.iter().map(|line| line.key.clone()).collect::<Vec<_>>());
    for key in &page[1..] {
        window.key(Key::Down);
        assert_eq!(&window.cursor(), key);
        let [_, y, _, height] = window.at(key).unwrap_or_else(|| panic!("{key} does not exist"));
        assert!(y >= 0.0 && y + height <= 700.5, "{key} is out of view at {y}");
    }
    window.key(Key::Home);
    window.key(Key::Down);
    window.key(Key::Down);
    window.key(Key::Right);
    assert!(window.names("tree-item").contains(&"Look for callers".into()));
    window.key(Key::Right);
    assert!(window.cursor().ends_with("s2"));
    window.key(Key::Left);
    window.key(Key::Left);
    assert!(!window.names("tree-item").contains(&"Look for callers".into()));
    window.key(Key::Enter);
    assert_eq!(window.page(|page| page.current.clone()).as_deref(), Some("s1"));
    window.key(Key::Left);
    assert_eq!(window.cursor(), "group:one:main");
    window.key(Key::Left);
    assert!(!window.names("tree-item").contains(&"Fix the parser".into()), "Left closes what is open");
    window.key(Key::Left);
    assert_eq!(window.cursor(), "project:one");
    window.key(Key::Text(" ".into()));
    assert!(!window.names("tree-item").contains(&"main".into()), "Space on a project closes it");
}

#[test]
fn a_search_is_typed_and_left_again() {
    let mut window = Window::open(Sessions::Ready(list()));
    window.key(Key::Tab);
    window.write("callers");
    let shown = window.names("tree-item");
    assert!(
        shown.contains(&"Look for callers".into()) && !shown.contains(&"Write the docs".into()),
        "{shown:?}"
    );
    assert!(window.names("status").contains(&"2 matches".into()), "{:?}", window.heard("status"));
    window.key(Key::Down);
    assert_eq!(window.focus(), LIST);
    window.0.click("clear-search");
    window.frame();
    assert_eq!(window.focus(), SEARCH);
    assert!(window.names("tree-item").contains(&"Write the docs".into()));
    window.write("nothing like it");
    assert!(window.names("tree-item").is_empty());
    window.key(Key::Escape);
    assert!(window.names("tree-item").contains(&"Write the docs".into()));
}

#[test]
fn a_new_list_keeps_what_the_window_decided() {
    let mut window = Window::open(Sessions::Ready(list()));
    window.0.click("session:one:main:s3");
    window.frame();
    let mut next = list();
    next.projects[0].groups[0].sessions.reverse();
    window.page(move |page| {
        page.sessions = Some(Arc::new(Sessions::Ready(next)));
        page.lay_out();
    });
    assert_eq!(window.page(|page| page.current.clone()).as_deref(), Some("s3"));
    assert_eq!(window.cursor(), "session:one:main:s3");
}

#[test]
fn a_failure_is_said_and_can_be_tried_again() {
    let window = Window::open(Sessions::Failed(devryan_app_lifecycle::Failure::new("x", "It broke.")));
    assert!(window.names("button").contains(&"Retry".into()));
}
