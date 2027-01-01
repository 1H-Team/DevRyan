//! What the engine's thread does when the server, the connection or the
//! machine misbehaves. No thread, no clock, no socket: the test is all three.

use std::time::Duration;

use devryan_app_backend::Raw;
use devryan_app_client::core::{Core, Effect, Input, News, Now};
use devryan_app_client::sessions::{Dot, List, Node, Sessions};
use devryan_app_client::sse::{Event, Parser, Part};
use devryan_app_lifecycle::Failure;
use serde_json::{Value, json};

/// The server: what it holds now, and what it was asked.
struct World {
    core: Core,
    now: Now,
    projects: Vec<&'static str>,
    sessions: Vec<Value>,
    working: Vec<&'static str>,
    questions: Vec<(&'static str, &'static str)>,
    connection: u64,
    last_event: Option<String>,
    /// Requests that wait for [`World::answer`].
    open: Vec<(u64, String)>,
    /// Every path asked for.
    asked: Vec<String>,
}

fn session(id: &str, directory: &str, title: &str) -> Value {
    json!({ "id": id, "directory": directory, "title": title, "time": { "created": 1, "updated": 1 } })
}

impl World {
    fn new() -> Self {
        let mut core = Core::new().unwrap();
        let started = core.start();
        let mut world = Self {
            core,
            now: Now {
                up: Duration::from_secs(1),
                wall: 1e12,
            },
            projects: vec!["/one", "/two"],
            sessions: vec![session("a", "/one", "Alpha"), session("b", "/two", "Beta")],
            working: vec![],
            questions: vec![],
            connection: 0,
            last_event: None,
            open: vec![],
            asked: vec![],
        };
        assert!(started.contains(&Effect::Start));
        world.perform(started);
        world.tell(Input::Started(Ok(())));
        world
    }

    /// Signed in, subscribed and read.
    fn ready() -> Self {
        let mut world = Self::new();
        world.subscribed();
        world.answer();
        world
    }

    fn perform(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Start => {}
                Effect::Connect { connection, last_event } => (self.connection, self.last_event) = (connection, last_event),
                Effect::Get { request, path } => {
                    self.asked.push(path.clone());
                    self.open.push((request, path));
                }
            }
        }
    }

    fn tell(&mut self, input: Input) {
        let effects = self.core.handle(self.now, input);
        self.perform(effects);
    }

    fn news(&mut self, news: News) {
        self.tell(Input::Stream {
            connection: self.connection,
            news,
        });
    }

    fn part(&mut self, name: &str, id: Option<&str>, data: &Value) {
        let event = Event {
            name: name.into(),
            id: id.map(str::to_owned),
            data: data.to_string().into_bytes(),
        };
        self.news(News::Parts(vec![Part::Event(event)]));
    }

    fn event(&mut self, payload: Value) {
        self.part("message", Some("e1"), &json!({ "directory": "/one", "payload": payload }));
    }

    fn subscribed(&mut self) {
        self.news(News::Status(200));
        self.part("devryan.subscription-ready", None, &json!({}));
    }

    fn body(&self, path: &str) -> Value {
        let directory = path.split_once("directory=").map(|(_, directory)| directory.replace("%2F", "/"));
        match path.split('?').next().unwrap() {
            "/api/config/settings" => {
                let projects = self.projects.iter().map(|path| json!({ "id": path[1..], "path": path })).collect::<Vec<_>>();
                json!({ "projects": projects, "activeProjectId": "one", "homeDirectory": "/home" })
            }
            "/api/experimental/session" => json!(self.sessions),
            "/api/session-activity" => self.working.iter().map(|id| ((*id).to_owned(), json!({ "type": "busy" }))).collect(),
            "/api/question" => {
                let of = |id: &str| {
                    self.sessions
                        .iter()
                        .find(|session| session["id"] == id)
                        .map(|session| session["directory"].clone())
                };
                let here = self.questions.iter().filter(|(_, session)| of(session) == directory.clone().map(Value::from));
                here.map(|(id, session)| json!({ "id": id, "sessionID": session, "questions": [] })).collect()
            }
            _ => json!([]),
        }
    }

    /// Answers one request with what the server holds now.
    fn answer_one(&mut self, at: usize) {
        let (request, path) = self.open.remove(at);
        let body = self.body(&path).to_string().into_bytes();
        self.tell(Input::Answered {
            request,
            answer: Ok(Raw {
                status: 200,
                next_cursor: None,
                body,
            }),
        });
    }

    fn answer(&mut self) {
        while !self.open.is_empty() {
            self.answer_one(0);
        }
    }

    fn refuse(&mut self, status: u16) {
        for (request, _) in std::mem::take(&mut self.open) {
            let body = br#"{"error":"no"}"#.to_vec();
            self.tell(Input::Answered {
                request,
                answer: Ok(Raw {
                    status,
                    next_cursor: None,
                    body,
                }),
            });
        }
    }

    fn pass(&mut self, time: Duration) {
        self.now.up += time;
        self.now.wall += time.as_secs_f64() * 1000.0;
        self.tell(Input::Look);
        let due = self.core.due(false);
        assert!(due.is_none_or(|due| due > self.now.up), "what is due is not done: the thread would never rest");
    }

    fn snapshot(&mut self) -> Option<Sessions> {
        self.pass(Duration::from_millis(20));
        self.core.snapshot(self.now)
    }

    fn list(&mut self) -> List {
        match self.snapshot() {
            Some(Sessions::Ready(list)) => list,
            other => panic!("no new list: {other:?}"),
        }
    }

    fn titles(&mut self) -> Vec<String> {
        nodes(&self.list()).iter().map(|node| node.session.title.clone()).collect()
    }

    fn count(&self, begins: &str) -> usize {
        self.asked.iter().filter(|path| path.starts_with(begins)).count()
    }
}

fn nodes(list: &List) -> Vec<Node> {
    list.projects
        .iter()
        .flat_map(|project| &project.groups)
        .flat_map(|group| group.sessions.clone())
        .collect()
}

fn dot(list: &List, id: &str) -> Dot {
    nodes(list).iter().find(|node| node.session.id == id).unwrap().dot
}

#[test]
fn the_first_list_comes_once_the_stream_is_subscribed_and_events_change_it() {
    let mut world = World::new();
    assert!(world.snapshot().is_some_and(|sessions| sessions == Sessions::Loading));
    assert_eq!(world.count("/api/experimental/session"), 0);
    world.subscribed();
    world.answer();
    let list = world.list();
    assert_eq!(list.last_open.as_deref(), Some("/one"));
    assert_eq!(nodes(&list).len(), 2);
    assert!(world.snapshot().is_none(), "nothing has changed");

    world.event(json!({ "type": "session.updated", "properties": { "info": session("a", "/one", "Renamed") } }));
    world.event(json!({ "type": "session.created", "properties": { "info": session("c", "/one", "New") } }));
    world.event(json!({ "type": "session.deleted", "properties": { "info": session("b", "/two", "Beta") } }));
    let mut titles = world.titles();
    titles.sort();
    assert_eq!(titles, ["New", "Renamed"]);

    world.event(json!({ "type": "session.status", "properties": { "sessionID": "a", "status": { "type": "busy" } } }));
    assert_eq!(dot(&world.list(), "a"), Dot::Working);
    world.event(json!({ "type": "question.asked", "properties": { "id": "q", "sessionID": "a", "questions": [] } }));
    assert_eq!(dot(&world.list(), "a"), Dot::Question);
    world.event(json!({ "type": "question.replied", "properties": { "requestID": "q", "sessionID": "a" } }));
    world.event(json!({ "type": "session.idle", "properties": { "sessionID": "a" } }));
    assert_eq!(dot(&world.list(), "a"), Dot::Idle);
}

#[test]
fn what_changed_while_events_were_lost_is_what_the_server_says() {
    let mut world = World::ready();
    world.event(json!({ "type": "session.status", "properties": { "sessionID": "a", "status": { "type": "busy" } } }));
    assert_eq!(dot(&world.list(), "a"), Dot::Working);

    // Nobody told: one renamed, one gone, one new, the work moved on.
    world.sessions = vec![session("a", "/one", "Other"), session("c", "/two", "New")];
    world.working = vec!["c"];
    world.part("devryan.replay-gap", None, &json!({}));
    world.answer();
    let list = world.list();
    let mut titles: Vec<String> = nodes(&list).iter().map(|node| node.session.title.clone()).collect();
    titles.sort();
    assert_eq!(titles, ["New", "Other"]);
    assert_eq!((dot(&list, "a"), dot(&list, "c")), (Dot::Idle, Dot::Working));
}

#[test]
fn a_stream_cut_in_an_event_is_opened_again_and_read_again() {
    let mut world = World::ready();
    world.list();
    let mut parser = Parser::default();
    let mut parts = vec![];
    let whole = json!({ "payload": { "type": "session.updated", "properties": { "info": session("a", "/one", "Whole") } } });
    let cut = json!({ "payload": { "type": "session.updated", "properties": { "info": session("a", "/one", "Cut") } } }).to_string();
    let bytes = format!("id: 7\ndata: {whole}\n\nid: 8\ndata: {}", &cut[..60]);
    parser.read(bytes.as_bytes(), |part| parts.push(part)).unwrap();
    world.news(News::Parts(parts));
    world.news(News::Ended);
    assert_eq!(world.titles().iter().filter(|title| *title == "Whole").count(), 1);

    let (before, asked) = (world.connection, world.count("/api/experimental/session"));
    world.pass(Duration::from_secs(1));
    assert_eq!((world.connection, world.last_event.as_deref()), (before + 1, Some("7")));
    // What the ended connection still brings is nobody's.
    let late = Event {
        name: "devryan.replay-gap".into(),
        id: None,
        data: b"{}".to_vec(),
    };
    world.tell(Input::Stream {
        connection: before,
        news: News::Parts(vec![Part::Event(late)]),
    });
    assert_eq!(world.count("/api/experimental/session"), asked);

    world.sessions[0] = session("a", "/one", "Cut");
    world.subscribed();
    world.answer();
    assert!(world.titles().contains(&"Cut".into()));
}

/// The one before may still bring something once the new one is subscribed.
#[test]
fn an_older_stream_neither_changes_nor_ends_anything() {
    let mut world = World::ready();
    let old = world.connection;
    world.news(News::Ended);
    world.pass(Duration::from_secs(1));
    world.subscribed();
    world.answer();
    world.list();
    let (now, asked) = (world.connection, world.asked.len());
    assert_eq!(now, old + 1);
    let renamed = json!({ "payload": { "type": "session.updated", "properties": { "info": session("a", "/one", "Ghost") } } });
    let part = |name: &str, data: &Value| {
        Part::Event(Event {
            name: name.into(),
            id: Some("old".into()),
            data: data.to_string().into_bytes(),
        })
    };
    let parts = vec![part("message", &renamed), part("devryan.replay-gap", &json!({}))];
    for news in [News::Parts(parts), News::Status(500), News::Ended] {
        world.tell(Input::Stream { connection: old, news });
    }
    world.pass(Duration::from_secs(10));
    assert_eq!((world.connection, world.asked.len()), (now, asked));
    assert!(world.snapshot().is_none(), "an older stream changed the list");
    world.news(News::Ended);
    world.pass(Duration::from_secs(1));
    assert_ne!(world.last_event.as_deref(), Some("old"));
}

#[test]
fn a_server_that_is_away_is_tried_again_and_the_list_stays() {
    let mut world = World::ready();
    world.list();
    let first = world.connection;
    world.part("devryan.replay-gap", None, &json!({}));
    for _ in 0..20 {
        world.news(News::Ended);
        world.pass(Duration::from_secs(5));
    }
    assert_eq!(world.connection, first + 20);
    assert!(world.snapshot().is_none(), "the list stays");
    world.sessions.push(session("c", "/one", "Later"));
    world.subscribed();
    world.answer();
    assert_eq!(world.titles().len(), 3);
}

#[test]
fn a_machine_that_slept_opens_the_stream_anew() {
    let mut world = World::ready();
    let first = world.connection;
    world.pass(Duration::from_secs(3600));
    assert_eq!(world.connection, first, "an hour awake is no sleep");
    world.now.wall += 60_000.0;
    world.news(News::Parts(vec![Part::Beat]));
    assert_eq!(world.connection, first + 1);
    world.sessions.clear();
    world.subscribed();
    world.answer();
    assert_eq!(world.titles().len(), 0);
}

#[test]
fn an_event_wins_over_an_answer_asked_for_before_it() {
    let mut world = World::ready();
    world.working = vec!["a"];
    world.part("devryan.replay-gap", None, &json!({}));
    // The answers are on their way, made before these.
    let old = world.sessions.clone();
    world.event(json!({ "type": "session.idle", "properties": { "sessionID": "a" } }));
    world.event(json!({ "type": "session.updated", "properties": { "info": session("b", "/two", "Newer") } }));
    world.event(json!({ "type": "session.created", "properties": { "info": session("c", "/two", "Born") } }));
    world.sessions = old;
    world.answer();
    let list = world.list();
    let mut titles: Vec<String> = nodes(&list).iter().map(|node| node.session.title.clone()).collect();
    titles.sort();
    assert_eq!(titles, ["Alpha", "Born", "Newer"]);
    assert_eq!(dot(&list, "a"), Dot::Idle);
}

#[test]
fn what_is_not_understood_is_counted_and_read_again_but_not_shown() {
    let mut world = World::ready();
    world.list();
    world.event(json!({ "type": "something.new", "properties": { "deep": [1] } }));
    world.event(json!({ "type": "message.part.updated", "properties": {} }));
    let asked = world.count("/api/experimental/session");
    world.event(json!({ "type": "session.updated", "properties": { "info": 3 } }));
    world.event(json!({ "type": "session.status", "properties": { "sessionID": "a", "status": "busy" } }));
    world.event(json!({ "type": "session.status", "properties": 7 }));
    world.part("message", None, &json!([1]));
    world.news(News::Parts(vec![Part::Event(Event {
        name: "message".into(),
        id: None,
        data: b"{\"payload".to_vec(),
    })]));
    let skipped = world.core.skipped();
    assert_eq!((skipped.other, skipped.refused, skipped.unreadable), (2, 3, 2));
    assert!(world.snapshot().is_none());
    // Once, and not at once.
    world.pass(Duration::from_secs(6));
    assert_eq!(world.count("/api/experimental/session"), asked + 1);
    world.answer();
    world.pass(Duration::from_secs(60));
    assert_eq!(world.count("/api/experimental/session"), asked + 1);
}

#[test]
fn only_a_directory_a_person_opened_is_asked_about() {
    let mut world = World::ready();
    world.questions = vec![("q1", "a"), ("q2", "b")];
    world.list();
    world.part("devryan.replay-gap", None, &json!({}));
    world.answer();
    world.pass(Duration::from_secs(120));
    world.answer();
    // Everything until here is DevRyan's own or of no directory; git is asked by path and starts nothing.
    let quiet = [
        "/api/config/settings",
        "/api/experimental/session?archived=true&limit=200",
        "/api/session-activity",
        "/api/git/worktrees?directory=",
    ];
    let loud: Vec<_> = world.asked.iter().filter(|path| !quiet.iter().any(|quiet| path.starts_with(quiet))).collect();
    assert!(loud.is_empty(), "{loud:?}");

    let before = world.asked.len();
    world.tell(Input::Open("/one/".into()));
    world.tell(Input::Open("/one".into()));
    world.answer();
    let mut asked = world.asked.split_off(before);
    asked.sort();
    assert_eq!(
        asked,
        [
            "/api/permission?directory=%2Fone",
            "/api/question?directory=%2Fone",
            "/api/session/a/message?limit=50&directory=%2Fone"
        ]
    );
    let list = world.list();
    assert_eq!((dot(&list, "a"), dot(&list, "b")), (Dot::Question, Dot::Idle));
}

#[test]
fn a_first_list_that_cannot_be_read_is_told_and_can_be_tried_again() {
    let mut world = World::new();
    world.subscribed();
    for _ in 0..5 {
        world.refuse(500);
        world.pass(Duration::from_secs(4));
    }
    assert_eq!(world.snapshot(), Some(Sessions::Failed(Failure::new("http_500", "no"))));
    world.tell(Input::Retry);
    assert_eq!(world.snapshot(), Some(Sessions::Loading));
    world.subscribed();
    world.answer();
    assert_eq!(world.titles().len(), 2);
}

#[test]
fn open_code_that_does_not_start_is_told_and_started_again() {
    let mut core = Core::new().unwrap();
    core.start();
    let now = Now {
        up: Duration::from_secs(1),
        wall: 1e12,
    };
    let failure = Failure::new("opencode_start", "It did not start.");
    core.handle(now, Input::Started(Err(failure.clone())));
    assert_eq!(core.snapshot(now), Some(Sessions::Failed(failure)));
    assert!(core.handle(now, Input::Retry).contains(&Effect::Start));
    let later = Now {
        up: Duration::from_secs(2),
        ..now
    };
    assert_eq!(core.snapshot(later), Some(Sessions::Starting));
}

#[test]
fn a_server_whose_open_code_is_not_there_is_told_and_the_list_still_comes_by_itself() {
    let mut world = World::new();
    world.news(News::Status(200));
    world.pass(Duration::from_secs(10));
    assert_eq!(world.snapshot(), Some(Sessions::Loading));
    world.pass(Duration::from_secs(10));
    assert!(matches!(world.snapshot(), Some(Sessions::Failed(failure)) if failure.code == "opencode_not_ready"));
    // Another try has as long as the first.
    world.tell(Input::Retry);
    assert_eq!(world.snapshot(), Some(Sessions::Loading));
    world.pass(Duration::from_secs(20));
    assert!(matches!(world.snapshot(), Some(Sessions::Failed(_))));
    world.subscribed();
    world.answer();
    assert_eq!(nodes(&world.list()).len(), 2);
}
