//! What becomes of a page when the person, the server or the session changes:
//! the real page over small servers on loopback, as the shell wires them.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use devryan_app_backend::{Address, Connection, Report};
use devryan_app_lifecycle::{Effect, Fact, Loss, Run};
use rune::{Env, Mods, Runtime};
use serde_json::{Value, json};

use super::*;
use crate::hosts::{Host, Hosts};
use crate::owner::{News, Owner};
use crate::place::Places;

/// A DevRyan with accounts. Whoever signs in is the person of that email address.
#[derive(Clone, Default)]
struct Devryan {
    address: String,
    asked: Arc<Mutex<Vec<String>>>,
    /// Nobody's session counts any more.
    over: Arc<AtomicBool>,
    /// Sessions count, but questions are refused all the same.
    fussy: Arc<AtomicBool>,
    /// The list does not come yet.
    slow: Arc<AtomicBool>,
    /// It hangs up when asked who is there.
    away: Arc<AtomicBool>,
    streams: Arc<Mutex<Vec<TcpStream>>>,
}

impl Devryan {
    /// Its one project is `directory`, with one session of this title.
    fn with(directory: &'static str, title: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Self {
            address: listener.local_addr().unwrap().to_string(),
            ..Self::default()
        };
        let serving = server.clone();
        thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let server = serving.clone();
                thread::spawn(move || server.serve(stream, directory, title));
            }
        });
        server
    }

    fn serve(&self, mut stream: TcpStream, directory: &str, title: &str) -> Option<()> {
        let mut reader = BufReader::new(stream.try_clone().ok()?);
        loop {
            let mut first = String::new();
            if reader.read_line(&mut first).ok()? == 0 {
                return None;
            }
            let head: Vec<String> = reader.by_ref().lines().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
            let header = |name: &str| head.iter().find_map(|line| line.to_lowercase().strip_prefix(name).map(str::to_owned));
            let mut body = vec![0; header("content-length: ").map_or(0, |length| length.parse().unwrap())];
            reader.read_exact(&mut body).ok()?;
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            let path = first.split(' ').nth(1)?;
            self.asked.lock().unwrap().push(format!("{} {path}", first.split(' ').next()?));
            let signs_in = (body["password"] == "made up").then(|| body["email"].as_str().unwrap_or_default().to_owned());
            if signs_in.is_some() {
                self.over.store(false, SeqCst);
            }
            let known = header("cookie: s=").filter(|_| !self.over.load(SeqCst));
            let person = signs_in.clone().or(known);
            let (status, answer) = match path.split('?').next()? {
                "/auth/session" if self.away.load(SeqCst) => return None,
                "/health" => (200, json!({ "devryanVersion": "2.0.18" })),
                "/auth/session" if person.is_some() => (200, json!({ "authenticated": true, "mode": "multi-user", "principal": { "id": person } })),
                _ if person.is_none() => (401, json!({ "authenticated": false, "locked": true, "mode": "multi-user" })),
                "/api/global/event" => {
                    let ready = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nevent: devryan.subscription-ready\ndata: {}\n\n";
                    stream.write_all(ready.as_bytes()).ok()?;
                    self.streams.lock().unwrap().push(stream);
                    return None;
                }
                "/api/question" if self.fussy.load(SeqCst) => (401, json!({ "error": "not you" })),
                "/api/config/settings" => (
                    200,
                    json!({ "projects": [{ "id": directory, "path": directory }], "activeProjectId": directory }),
                ),
                "/api/experimental/session" => {
                    while self.slow.load(SeqCst) {
                        thread::sleep(Duration::from_millis(5));
                    }
                    let time = json!({ "created": 1, "updated": 1 });
                    (
                        200,
                        json!([{ "id": format!("ses_{title}"), "title": title, "directory": directory, "time": time }]),
                    )
                }
                "/api/session-activity" => (200, json!({})),
                _ => (200, json!([])),
            };
            let cookie = signs_in.map_or(String::new(), |person| format!("Set-Cookie: s={person}; Path=/\r\n"));
            let answer = answer.to_string();
            write!(stream, "HTTP/1.1 {status} X\r\n{cookie}Content-Length: {}\r\n\r\n{answer}", answer.len()).ok()?;
        }
    }

    fn count(&self, part: &str) -> usize {
        self.asked.lock().unwrap().iter().filter(|asked| asked.contains(part)).count()
    }
    fn cut(&self) {
        self.streams.lock().unwrap().drain(..).for_each(|stream| drop(stream.shutdown(Shutdown::Both)));
    }
    fn end_sessions(&self) {
        self.over.store(true, SeqCst);
        self.cut();
    }
    fn saved(&self) -> Hosts {
        let address = Address::read(&format!("http://{}", self.address)).unwrap();
        let host = Host {
            id: "office".into(),
            label: "Office".into(),
            address,
        };
        Hosts {
            saved: vec![host],
            default: None,
        }
    }
}

struct Window {
    runtime: Runtime<Shell>,
    backend: Sender<News>,
    effects: Rc<RefCell<Vec<Effect>>>,
}

impl Window {
    fn open(hosts: Arc<Mutex<Hosts>>) -> Self {
        let (backend, news) = channel();
        let effects = Rc::new(RefCell::new(vec![]));
        let carried = effects.clone();
        let shell = move |app| {
            let owner = Owner::new(news, Box::new(move |effect| carried.borrow_mut().push(effect)));
            let page: crate::shell::NewPage = || Box::new(SessionsPage::default());
            let hosts = Box::new(move || hosts.lock().unwrap().clone());
            Shell::new(owner, app, page, hosts, Places::default(), Box::new(|_| {}), true)
        };
        let runtime = crate::window::app(shell).headless_runtime((900.0, 700.0), Env::new(false, 1.0));
        let mut window = Self { runtime, backend, effects };
        window.frame();
        window
    }
    /// On this server, which asks who comes.
    fn at_home(server: &Devryan) -> Self {
        let mut window = Self::open(Arc::default());
        window.starts(server);
        window
    }
    /// On a saved one.
    fn elsewhere(server: &Devryan) -> Self {
        let mut window = Self::open(Arc::new(Mutex::new(server.saved())));
        window.link("devryan://host/office");
        window
    }
    fn starts(&mut self, server: &Devryan) {
        self.tell(Report::Connected(Connection::to(&server.address).unwrap()));
        self.tell(Report::Fact(Fact::Ready));
    }
    fn frame(&mut self) {
        self.runtime.frame(1.0 / 60.0);
        self.runtime.frame(1.0 / 60.0);
    }
    fn tell(&mut self, report: Report) {
        let start = |effect: &Effect| if let Effect::Start(run) = effect { Some(*run) } else { None };
        let run: Run = self.effects.borrow().iter().rev().find_map(start).unwrap();
        self.backend.send(News::Backend(run, report)).unwrap();
        self.frame();
    }
    fn link(&mut self, link: &str) {
        self.runtime.update(|shell, tx| shell.link(link, tx));
        self.frame();
    }
    fn says(&self, words: &str) -> bool {
        self.runtime.accessibility_json().to_string().contains(words)
    }
    fn waits(&mut self, words: &str) {
        self.until(words, |window| window.says(words));
    }
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let since = Instant::now();
        while !done(self) {
            assert!(since.elapsed() < Duration::from_secs(20), "no {what}: {}", self.runtime.accessibility_json());
            thread::sleep(Duration::from_millis(5));
            self.frame();
        }
    }
    /// For a second, what must not be there is not there.
    fn never(&mut self, words: &str) {
        let since = Instant::now();
        while since.elapsed() < Duration::from_secs(1) {
            assert!(!self.says(words), "{words} is shown");
            thread::sleep(Duration::from_millis(5));
            self.frame();
        }
    }
    fn signs_in(&mut self, email: &str) {
        self.waits("Sign in to DevRyan");
        self.page(|page| assert!(page.server.is_none(), "the page has a server nobody is signed in to"));
        for (key, text) in [("email", email), ("password", "made up")] {
            self.runtime.click(key);
            self.frame();
            self.runtime.key(KeyEvent {
                key: Key::Text("a".into()),
                mods: Mods { cmd: true, ..Mods::default() },
            });
            self.runtime.key(KeyEvent {
                key: Key::Text(text.into()),
                mods: Mods::default(),
            });
            self.frame();
        }
        self.runtime.click("connect");
        self.frame();
    }
    fn page<R: 'static>(&mut self, act: impl FnOnce(&mut SessionsPage) -> R) -> R {
        let mut result = None;
        self.runtime.update(|shell, _| result = shell.page_mut::<SessionsPage>(None).map(act));
        self.frame();
        result.unwrap()
    }
    fn opens(&mut self, session: &str) {
        self.page(|page| {
            let key = page.lines.iter().find(|line| line.key.ends_with(session)).unwrap().key.clone();
            page.press(&key);
        });
        assert_eq!(self.current().as_deref(), Some(session));
    }
    fn current(&mut self) -> Option<String> {
        self.page(|page| page.current.clone())
    }
}

#[test]
fn someone_else_after_a_restart_sees_and_asks_nothing_of_the_one_before() {
    let (first, second) = (Devryan::with("/admin-only", "AdminSecret"), Devryan::with("/mine", "MyOwn"));
    let mut window = Window::at_home(&first);
    window.signs_in("admin@example.com");
    window.waits("AdminSecret");
    window.opens("ses_AdminSecret");
    second.slow.store(true, SeqCst);
    window.tell(Report::Fact(Fact::Lost(Loss::Server)));
    window.starts(&second);
    window.signs_in("one@example.com");
    window.waits("Loading sessions");
    window.never("AdminSecret");
    assert_eq!(window.current(), None);
    second.slow.store(false, SeqCst);
    window.waits("MyOwn");
    window.until("the questions of the own directory", |_| second.count("question?directory=%2Fmine") > 0);
    assert_eq!(second.count("admin"), 0, "{:?}", second.asked.lock().unwrap());
}

#[test]
fn the_same_person_after_a_restart_is_where_they_were() {
    let (first, second) = (Devryan::with("/one", "Alpha"), Devryan::with("/one", "Alpha"));
    let mut window = Window::at_home(&first);
    window.signs_in("one@example.com");
    window.waits("Alpha");
    window.opens("ses_Alpha");
    second.slow.store(true, SeqCst);
    window.tell(Report::Fact(Fact::Lost(Loss::Server)));
    window.starts(&second);
    window.signs_in("one@example.com");
    window.waits("Alpha");
    assert_eq!(window.current().as_deref(), Some("ses_Alpha"));
    // What the new server has not named, it is not asked for, also when the old list is clicked.
    window.opens("ses_Alpha");
    thread::sleep(Duration::from_millis(200));
    assert_eq!(second.count("directory="), 0, "{:?}", second.asked.lock().unwrap());
    second.slow.store(false, SeqCst);
    window.until("the questions", |_| second.count("question?directory=%2Fone") > 0);
}

#[test]
fn another_address_under_the_same_name_is_another_server() {
    let (first, second) = (Devryan::with("/old-machine", "OldSecret"), Devryan::with("/new", "NewOne"));
    let hosts = Arc::new(Mutex::new(Hosts {
        default: Some("office".into()),
        ..first.saved()
    }));
    let mut window = Window::open(hosts.clone());
    window.signs_in("one@example.com");
    window.waits("OldSecret");
    window.opens("ses_OldSecret");
    *hosts.lock().unwrap() = Hosts {
        default: Some("office".into()),
        ..second.saved()
    };
    second.slow.store(true, SeqCst);
    // The first window stays; the second asks for the server as it is saved now.
    window.runtime.update(|shell, tx| shell.new_window(tx));
    window.frame();
    window.signs_in("one@example.com");
    window.waits("Loading sessions");
    window.never("OldSecret");
    assert_eq!(window.current(), None);
    second.slow.store(false, SeqCst);
    window.waits("NewOne");
    window.until("the questions", |_| second.count("question?directory=%2Fnew") > 0);
    assert_eq!(second.count("old"), 0, "{:?}", second.asked.lock().unwrap());
}

#[test]
fn a_session_that_ends_brings_the_sign_in_and_then_the_page_as_it_was() {
    let server = Devryan::with("/one", "Alpha");
    let mut window = Window::elsewhere(&server);
    window.signs_in("one@example.com");
    window.waits("Alpha");
    window.opens("ses_Alpha");
    server.end_sessions();
    window.waits("Your session has ended. Sign in again to continue.");
    assert!(!window.says("Alpha") && window.says("Sign in to DevRyan"));
    // Nobody waits any more: nothing is asked while the person is away.
    thread::sleep(Duration::from_millis(300));
    let asked = server.count("/api/");
    thread::sleep(Duration::from_secs(1));
    assert_eq!(server.count("/api/"), asked);
    server.slow.store(true, SeqCst);
    window.signs_in("one@example.com");
    window.waits("Alpha");
    assert_eq!(window.current().as_deref(), Some("ses_Alpha"));
    server.slow.store(false, SeqCst);
}

#[test]
fn a_session_that_ends_leaves_nothing_to_the_next_person() {
    let server = Devryan::with("/one", "Alpha");
    let mut window = Window::elsewhere(&server);
    window.signs_in("admin@example.com");
    window.waits("Alpha");
    window.opens("ses_Alpha");
    server.end_sessions();
    window.waits("Your session has ended.");
    server.slow.store(true, SeqCst);
    window.signs_in("one@example.com");
    window.waits("Loading sessions");
    window.never("Alpha");
    assert_eq!(window.current(), None);
    server.slow.store(false, SeqCst);
    window.waits("Alpha");
}

/// Before the first list there is nothing on the screen but the wait, which must end too.
#[test]
fn a_session_that_ends_ends_the_wait_for_the_list() {
    let server = Devryan::with("/one", "Alpha");
    server.slow.store(true, SeqCst);
    let mut window = Window::elsewhere(&server);
    window.signs_in("one@example.com");
    window.waits("Loading sessions");
    server.end_sessions();
    server.slow.store(false, SeqCst);
    window.waits("Your session has ended.");
}

#[test]
fn one_refused_request_is_no_end_of_the_session() {
    let server = Devryan::with("/one", "Alpha");
    server.fussy.store(true, SeqCst);
    let mut window = Window::elsewhere(&server);
    window.signs_in("one@example.com");
    window.waits("Alpha");
    window.until("the question whether the session holds", |_| server.count("GET /auth/session") > 1);
    window.never("Sign in to DevRyan");
    assert!(window.says("Alpha"));
    assert_eq!(server.count("/api/global/event"), 1, "it was taken for a new session");
}

#[test]
fn a_project_from_a_link_is_shown_only_if_the_list_has_it() {
    let server = Devryan::with("/one", "Alpha");
    server.slow.store(true, SeqCst);
    let mut window = Window::elsewhere(&server);
    window.signs_in("one@example.com");
    window.waits("Loading sessions");
    // It waits for the list, which has it.
    window.link("devryan://project/%2Fone");
    window.page(|page| page.choices.toggled_projects.insert("/one".into()));
    server.slow.store(false, SeqCst);
    window.waits("Alpha");
    assert_eq!(window.page(|page| page.cursor.clone()).as_deref(), Some("project:/one"));
    for unknown in ["%2Fsecret-project", "one", "%2Fone%2F..%2Fsecret-project", "%2F"] {
        window.link(&format!("devryan://project/{unknown}"));
    }
    window.never("secret-project");
    assert_eq!(window.page(|page| page.cursor.clone()).as_deref(), Some("project:/one"));
    assert_eq!(server.count("secret"), 0, "{:?}", server.asked.lock().unwrap());
}

#[test]
fn what_a_link_asked_before_the_session_ended_is_not_the_next_persons() {
    let server = Devryan::with("/one", "Alpha");
    let mut window = Window::elsewhere(&server);
    window.signs_in("admin@example.com");
    window.waits("Alpha");
    server.end_sessions();
    window.waits("Your session has ended.");
    window.link("devryan://project/%2Fone");
    window.signs_in("one@example.com");
    window.waits("Alpha");
    assert_eq!(window.page(|page| page.cursor.clone()), None);
}

#[test]
fn a_server_taken_from_the_settings_loses_its_session_and_its_stream() {
    let (server, home) = (Devryan::with("/one", "Alpha"), Devryan::with("/home", "Home"));
    let mut window = Window::elsewhere(&server);
    window.starts(&home);
    window.signs_in("one@example.com");
    window.waits("Alpha");
    let now = |window: &mut Window, hosts| {
        window.backend.send(News::Hosts(hosts)).unwrap();
        window.frame();
    };
    // Another name for it changes nothing.
    let mut renamed = server.saved();
    renamed.saved[0].label = "Elsewhere".into();
    now(&mut window, renamed);
    assert!(window.says("Alpha") && server.count("DELETE") == 0);

    window.until("the stream", |_| !server.streams.lock().unwrap().is_empty());
    now(&mut window, Hosts::default());
    window.waits("This computer");
    assert!(!window.says("Alpha"));
    window.until("the end of the session", |_| server.count("DELETE /auth/session") == 1);
    let mut stream = server.streams.lock().unwrap().pop().unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert_eq!(stream.read(&mut [0]).map_err(|error| error.kind()), Ok(0), "the stream goes on");
    let asked = server.asked.lock().unwrap().len();
    thread::sleep(Duration::from_secs(2));
    assert_eq!(server.asked.lock().unwrap().len(), asked);
}

#[test]
fn a_server_saved_at_another_address_is_left_at_once() {
    let (old, new) = (Devryan::with("/old", "OldSecret"), Devryan::with("/new", "NewOne"));
    let mut window = Window::elsewhere(&old);
    window.signs_in("one@example.com");
    window.waits("OldSecret");
    window.backend.send(News::Hosts(new.saved())).unwrap();
    window.frame();
    assert!(!window.says("OldSecret"));
    window.signs_in("one@example.com");
    window.waits("NewOne");
    assert_eq!(new.count("old"), 0);
}

/// The server knows the owner by the id of their account when its accounts are switched off.
#[test]
fn the_owner_is_one_person_whatever_the_server_calls_them() {
    let (first, second) = (Devryan::with("/one", "Alpha"), Devryan::with("/one", "Alpha"));
    let starts = |window: &mut Window, server: &Devryan| {
        let connection = Connection::owned(&server.address, "s", "the-owners-account").unwrap();
        window.tell(Report::Connected(connection));
        window.tell(Report::Fact(Fact::Ready));
    };
    first.fussy.store(true, SeqCst);
    let mut window = Window::open(Arc::default());
    starts(&mut window, &first);
    window.waits("Alpha");
    window.opens("ses_Alpha");
    window.until("the question whether the session holds", |_| first.count("GET /auth/session") > 1);
    window.never("Sign in to DevRyan");
    assert_eq!(window.current().as_deref(), Some("ses_Alpha"));
    assert_eq!(first.count("/api/global/event"), 1, "it was taken for a new session");

    second.slow.store(true, SeqCst);
    window.tell(Report::Fact(Fact::Lost(Loss::Server)));
    starts(&mut window, &second);
    window.waits("Alpha");
    assert_eq!(window.current().as_deref(), Some("ses_Alpha"));
    second.slow.store(false, SeqCst);
}

#[test]
fn a_server_that_is_away_has_ended_no_session() {
    let server = Devryan::with("/one", "Alpha");
    let mut window = Window::elsewhere(&server);
    window.signs_in("one@example.com");
    window.waits("Alpha");
    window.opens("ses_Alpha");
    server.away.store(true, SeqCst);
    let asked = server.count("GET /auth/session");
    server.end_sessions();
    window.until("the question whether the session holds", |_| server.count("GET /auth/session") > asked);
    window.never("Sign in to DevRyan");
    assert!(window.says("Alpha") && !window.says("Your session has ended."));
    // It is asked again once it is back.
    server.away.store(false, SeqCst);
    window.waits("Your session has ended.");
}
