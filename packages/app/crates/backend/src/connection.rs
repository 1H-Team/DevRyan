//! The server as a page sees it: requests with the user's session, to the edge's
//! loopback address or to another machine, and calls over the app's channel to
//! the server it started.

use std::collections::BTreeMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use devryan_app_lifecycle::{Access, Failure};
use serde_json::Value;
use ureq::config::ConfigBuilder;
use ureq::typestate::AgentScope;
use ureq::{Agent, RequestBuilder};

use crate::{Address, Channel};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const SIGN_OUT: Duration = Duration::from_secs(5);
/// The most a JSON answer may carry: more is an error, never a cut answer.
const BODY_LIMIT: u64 = 64 * 1024 * 1024;
const EVENTS: &str = "/api/global/event";
/// The server writes to the event stream at least every 15 seconds; twice that without a byte and it is dead.
const EVENTS_SILENCE: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq)]
pub struct Answer {
    pub status: u16,
    /// `X-Next-Cursor`, on a list with more pages.
    pub next_cursor: Option<String>,
    pub body: Value,
}

/// An [`Answer`] as it came, for a reader with a parser of its own.
pub struct Raw {
    pub status: u16,
    pub next_cursor: Option<String>,
    pub body: Vec<u8>,
}

/// One connection to the server's event stream; reading ends with it, after 30 silent seconds or by [`EventsEnd::end`].
pub struct Events {
    pub status: u16,
    /// Server-sent events when the status is 200.
    pub body: Box<dyn Read + Send>,
}

/// Ends its connection from another thread, a read that waits included.
pub struct EventsEnd(Agent);

impl EventsEnd {
    pub fn end(self) {
        self.0.shutdown();
    }
}

/// What the server gave this app to be known by, and whether it still counts.
#[derive(Default)]
struct Session {
    /// By the names the server gave them.
    cookies: Mutex<BTreeMap<String, String>>,
    /// A request was answered with 401 since anybody looked ([`Connection::was_refused`]).
    refused: AtomicBool,
    /// Called when that happens.
    tell: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

#[derive(Clone)]
pub struct Connection {
    agent: Agent,
    /// `http://host:port` and the path the server is under, if any.
    origin: String,
    /// The server is from before the rename.
    old: bool,
    /// One for every clone.
    session: Arc<Session>,
    /// How long the event stream may say nothing.
    silence: Duration,
    /// Whose the session it was made with is, by the server's id for them.
    owner: Option<String>,
    /// Only to the server this app started.
    channel: Option<Arc<Channel>>,
}

impl std::fmt::Debug for Connection {
    /// Without the session.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Connection").field("origin", &self.origin).finish_non_exhaustive()
    }
}

fn failed(error: ureq::Error) -> Failure {
    Failure::new("local_service_unreachable", error.to_string())
}

impl Connection {
    /// To the server this app started. `session` is the owner's by name and value, or `None` when this
    /// server wants a person to sign in.
    pub(crate) fn new(listen: &str, session: Option<(String, String)>, channel: Arc<Channel>) -> Self {
        Self {
            // This machine's own server: never through a proxy the environment names.
            agent: Self::agent().proxy(None).build().new_agent(),
            origin: format!("http://{listen}"),
            old: false,
            session: Arc::new(Session {
                cookies: Mutex::new(session.into_iter().collect()),
                ..Session::default()
            }),
            silence: EVENTS_SILENCE,
            owner: None,
            channel: Some(channel),
        }
    }

    /// The same, knowing whose the session is. Only the server can say: the owner of this machine is `local-admin`
    /// to a server that never had accounts, and the account's own id to one whose accounts are switched off or
    /// cannot be reached. Blocks.
    pub(crate) fn of_owner(listen: &str, session: Option<(String, String)>, channel: Arc<Channel>) -> Self {
        let mut connection = Self::new(listen, session, channel);
        if connection.signed_in()
            && let Access::Granted(person) = connection.access()
        {
            connection.owner = Some(person);
        }
        connection
    }

    pub(crate) fn remote(agent: Agent, address: &Address) -> Self {
        Self {
            agent,
            origin: address.to_string(),
            old: false,
            session: Arc::default(),
            silence: EVENTS_SILENCE,
            owner: None,
            channel: None,
        }
    }

    /// The same, to a server that knows its own routes by the old name.
    pub(crate) fn renamed(self) -> Self {
        Self { old: true, ..self }
    }

    /// The same server with a session of its own, for the next person: what is still answered to the one before
    /// neither renews nor ends it.
    pub fn anew(&self) -> Self {
        Self {
            session: Arc::default(),
            owner: None,
            ..self.clone()
        }
    }

    /// Calls `tell`, from any thread, when a request of any clone is refused for want of a session.
    pub fn tell_refused(&self, tell: impl Fn() + Send + Sync + 'static) {
        let _ = self.session.tell.set(Box::new(tell));
    }

    /// Whether that has happened since this was last asked. It may be over, or it was only that request:
    /// [`Self::access`] asks.
    pub fn was_refused(&self) -> bool {
        self.session.refused.swap(false, SeqCst)
    }

    /// Ends the session where it was given, as `/auth/session` does for the web page. Blocks for a few seconds at most.
    pub fn sign_out(&self) {
        let request = self.headed(self.agent.delete(self.url("/auth/session")), "application/json");
        let request = request.header("X-DevRyan-CSRF", "1").config().timeout_global(Some(SIGN_OUT)).build();
        // It is dropped here whatever the server says, and there it ends by itself.
        let _ = request.call();
        self.cookies().clear();
    }

    /// What every connection has in common. A redirect is an answer: the session never goes elsewhere.
    pub(crate) fn agent() -> ConfigBuilder<AgentScope> {
        Agent::config_builder()
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_global(Some(REQUEST_TIMEOUT))
    }

    /// A connection to nothing, for the tests of what is built on it: every request fails.
    #[cfg(feature = "fixtures")]
    pub fn unconnected() -> std::io::Result<Self> {
        let (stream, _) = std::os::unix::net::UnixStream::pair()?;
        let channel = Channel::over(stream)?;
        channel.close();
        let session = ("session".into(), "fixture".into());
        Ok(Self {
            owner: Some(crate::OWNER.into()),
            ..Self::new("127.0.0.1:0", Some(session), Arc::new(channel))
        })
    }

    /// A connection to a test's own server at `listen`; every call over its channel succeeds.
    #[cfg(feature = "fixtures")]
    pub fn to(listen: &str) -> std::io::Result<Self> {
        Self::with(listen, None)
    }

    /// The same, as a run makes it for the owner, with this session.
    #[cfg(feature = "fixtures")]
    pub fn owned(listen: &str, name: &str, value: &str) -> std::io::Result<Self> {
        Self::with(listen, Some((name.into(), value.into())))
    }

    #[cfg(feature = "fixtures")]
    fn with(listen: &str, session: Option<(String, String)>) -> std::io::Result<Self> {
        use std::io::{BufRead, BufReader, Write};

        struct Nobody;
        impl crate::channel::Desk for Nobody {
            fn call(&mut self, _: &str, _: &Value) -> Option<Result<Value, Failure>> {
                None
            }
            fn told(&mut self, _: &str, _: &Value) {}
        }
        let (ours, mut theirs) = std::os::unix::net::UnixStream::pair()?;
        let channel = Arc::new(Channel::over(ours.try_clone()?)?);
        let calls = BufReader::new(theirs.try_clone()?);
        std::thread::spawn(move || {
            for call in calls.lines().map_while(Result::ok) {
                let id = serde_json::from_str::<Value>(&call).unwrap_or_default()["id"].take();
                let _ = writeln!(theirs, "{}", serde_json::json!({ "id": id, "result": null }));
            }
        });
        let reader = channel.clone();
        std::thread::spawn(move || reader.read(BufReader::new(ours), &mut Nobody));
        Ok(Self::of_owner(listen, session, channel))
    }

    /// Tells the server whether a window of the app has the keyboard: it keeps quiet about what the user sees.
    pub fn focused(&self, focused: bool) {
        if let Some(channel) = &self.channel {
            channel.push("window.focused", focused.into());
        }
    }

    /// This machine's owner, if the server let them in with the session of this run.
    pub fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    /// Whether there is a session. The server may have ended it since: [`Self::access`] asks.
    pub fn signed_in(&self) -> bool {
        !self.cookies().is_empty()
    }

    fn cookies(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.session.cookies.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn url(&self, path: &str) -> String {
        match path.strip_prefix("/api/devryan/").filter(|_| self.old) {
            Some(rest) => format!("{}/api/openchamber/{rest}", self.origin),
            None => format!("{}{path}", self.origin),
        }
    }

    /// Asks for the JSON at `path` (which begins with `/`). A status that is no success is an answer too.
    pub fn get(&self, path: &str) -> Result<Answer, Failure> {
        self.get_within(path, Some(REQUEST_TIMEOUT))
    }

    pub(crate) fn get_within(&self, path: &str, within: Option<Duration>) -> Result<Answer, Failure> {
        let request = self.agent.get(self.url(path)).config().timeout_global(within).build();
        self.answer(path, self.headed(request, "application/json").call())
    }

    /// Sends `body` as JSON to `path`; the answer is as [`Self::get`]'s.
    pub fn put(&self, path: &str, body: &Value) -> Result<Answer, Failure> {
        self.answer(path, self.changing(self.agent.put(self.url(path))).send(body.to_string()))
    }

    /// As [`Self::put`].
    pub fn post(&self, path: &str, body: &Value) -> Result<Answer, Failure> {
        self.answer(path, self.changing(self.agent.post(self.url(path))).send(body.to_string()))
    }

    /// A request that changes something says that no foreign page made it.
    fn changing<B>(&self, request: RequestBuilder<B>) -> RequestBuilder<B> {
        self.headed(request, "application/json")
            .header("Content-Type", "application/json")
            .header("X-DevRyan-CSRF", "1")
    }

    fn headed<B>(&self, request: RequestBuilder<B>, accept: &str) -> RequestBuilder<B> {
        let request = request.header("Accept", accept);
        let cookies = self.cookies();
        if cookies.is_empty() {
            return request;
        }
        let cookies: Vec<_> = cookies.iter().map(|(name, value)| format!("{name}={value}")).collect();
        request.header("Cookie", cookies.join("; "))
    }

    /// Keeps, renews or drops the session as the server says.
    fn keep(&self, headers: &ureq::http::HeaderMap) {
        for cookie in headers.get_all("set-cookie").iter().filter_map(|value| value.to_str().ok()) {
            let mut parts = cookie.split(';').map(str::trim);
            let Some((name, value)) = parts.next().and_then(|pair| pair.split_once('=')) else {
                continue;
            };
            let over = value.is_empty() || parts.any(|part| part.eq_ignore_ascii_case("Max-Age=0"));
            if over {
                self.cookies().remove(name);
            } else {
                self.cookies().insert(name.into(), value.into());
            }
        }
    }

    fn answer(&self, path: &str, response: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Answer, Failure> {
        let Raw { status, next_cursor, body } = self.raw(path, response)?;
        let body = match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(_) if (200..300).contains(&status) => return Err(Failure::new("local_service_answer_invalid", format!("{path} did not answer with JSON"))),
            Err(_) => Value::Null,
        };
        Ok(Answer { status, next_cursor, body })
    }

    /// [`Self::get`] without reading the body as JSON.
    pub fn get_raw(&self, path: &str) -> Result<Raw, Failure> {
        self.raw(path, self.headed(self.agent.get(self.url(path)), "application/json").call())
    }

    /// The sign-in's own 401 is an answer to it, every other one is about the session.
    fn heard(&self, path: &str, status: u16) {
        if status == 401
            && !path.starts_with("/auth/")
            && !self.session.refused.swap(true, SeqCst)
            && let Some(tell) = self.session.tell.get()
        {
            tell();
        }
    }

    fn raw(&self, path: &str, response: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Raw, Failure> {
        let mut response = response.map_err(failed)?;
        self.keep(response.headers());
        let status = response.status().as_u16();
        self.heard(path, status);
        let next_cursor = response.headers().get("x-next-cursor").and_then(|value| value.to_str().ok()).map(str::to_owned);
        let body = response.body_mut().with_config().limit(BODY_LIMIT).read_to_vec().map_err(failed)?;
        Ok(Raw { status, next_cursor, body })
    }

    /// A way to open the event stream of all directories, and the way to end it from another thread. It has
    /// an agent of its own: ending it leaves the other requests alone.
    pub fn events(&self, last_event_id: Option<String>) -> (impl FnOnce() -> Result<Events, Failure> + Send + 'static, EventsEnd) {
        let agent = Agent::new_with_config(self.agent.config().clone());
        let (connection, end) = (self.clone(), EventsEnd(agent.clone()));
        let open = move || {
            let request = agent.get(connection.url(EVENTS));
            let request = request.config().timeout_global(None).timeout_per_read(Some(connection.silence)).build();
            let mut request = connection
                .headed(request, "text/event-stream")
                // The server says when nothing more is missed, and speaks of itself by its own name.
                .header("X-DevRyan-Subscription-Ready", "1")
                .header("X-DevRyan-Events", "devryan");
            if let Some(id) = last_event_id {
                request = request.header("Last-Event-ID", id);
            }
            let response = request.call().map_err(failed)?;
            let status = response.status().as_u16();
            connection.heard(EVENTS, status);
            Ok(Events {
                status,
                body: Box::new(response.into_body().into_reader()),
            })
        };
        (open, end)
    }

    /// Starts OpenCode, which waits for the app's window, and returns once it is ready. Asked again it
    /// returns at once, or tries again if it had failed. It may take minutes: never on the window's thread.
    pub fn start_open_code(&self) -> Result<(), Failure> {
        // Another machine's server does not wait for this app.
        let Some(channel) = &self.channel else { return Ok(()) };
        channel.call("openCode.resumeDeferredStartup", Value::Null, None).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::process::Command;
    use std::sync::mpsc::channel;
    use std::thread;
    use std::time::Instant;

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    /// To a server at `listen` that this app started, with a session.
    fn home(listen: &str) -> Connection {
        let (stream, _) = std::os::unix::net::UnixStream::pair().unwrap();
        let session = ("devryan_session".into(), "made-up-session".into());
        Connection::new(listen, Some(session), Arc::new(Channel::over(stream).unwrap()))
    }

    /// Answers every request with the same words; its address.
    fn says(answer: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        thread::spawn(move || {
            for mut stream in listener.incoming().map_while(Result::ok) {
                let _ = stream.read(&mut [0; 4096]);
                let _ = std::io::Write::write_all(&mut stream, answer.as_bytes());
            }
        });
        address
    }

    #[test]
    fn a_connection_that_is_printed_shows_no_session() {
        let connection = home("127.0.0.1:1");
        assert!(connection.signed_in());
        let shown = format!("{connection:?} {connection:#?}");
        assert!(shown.contains("127.0.0.1:1") && !shown.contains("made-up-session"), "{shown}");
    }

    /// Asks itself in a process that has a proxy in its environment, where nobody listens.
    #[test]
    fn this_machines_server_is_reached_past_a_proxy_of_the_environment() {
        const INSIDE: &str = "DEVRYAN_TEST_BEHIND_PROXY";
        if std::env::var_os(INSIDE).is_some() {
            let server = says("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\n{}");
            assert_eq!(home(&server).get("/health").map(|answer| answer.status), Ok(200));
            return;
        }
        let name = thread::current().name().unwrap().to_owned();
        let mut test = Command::new(std::env::current_exe().unwrap());
        test.args(["--exact", &name]).env(INSIDE, "1").env_remove("NO_PROXY").env_remove("no_proxy");
        for variable in ["ALL_PROXY", "all_proxy", "HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"] {
            test.env(variable, "http://127.0.0.1:1");
        }
        let ran = test.output().unwrap();
        let said = String::from_utf8_lossy(&ran.stdout);
        assert!(ran.status.success() && said.contains("1 passed"), "{said}");
    }

    #[test]
    fn a_stream_that_says_nothing_is_ended() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut connection = home(&listener.local_addr().unwrap().to_string());
        assert_eq!(connection.silence, EVENTS_SILENCE);
        connection.silence = Duration::from_millis(300);
        let (told, ended) = channel();
        thread::spawn(move || {
            let (open, _end) = connection.events(None);
            let mut events = open().unwrap();
            let mut all = vec![];
            let since = Instant::now();
            let result = events.body.read_to_end(&mut all);
            told.send((all, result.is_err(), since.elapsed())).unwrap();
        });
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 4096]);
        std::io::Write::write_all(&mut stream, b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n: one\n\n").unwrap();
        // The socket stays open and nothing more comes.
        let (all, failed, after) = ended.recv_timeout(WAIT).expect("the stream is read for ever");
        assert_eq!((all.as_slice(), failed), (&b": one\n\n"[..], true));
        assert!(after >= Duration::from_millis(250), "{after:?}");
    }

    #[test]
    fn a_refused_request_is_told_once_until_somebody_asks_and_the_sign_in_is_none() {
        let connection = home(&says("HTTP/1.1 401 X\r\nConnection: close\r\nContent-Length: 2\r\n\r\n{}"));
        let (tell, told) = channel();
        connection.clone().tell_refused(move || tell.send(()).unwrap());
        connection.access();
        assert!(!connection.was_refused() && told.try_recv().is_err());
        connection.get("/api/x").unwrap();
        connection.get_raw("/api/x").unwrap();
        connection.events(None).0().unwrap();
        assert!(connection.was_refused() && !connection.was_refused());
        assert_eq!(told.try_iter().count(), 1);
        connection.events(None).0().unwrap();
        assert_eq!(told.try_iter().count(), 1, "the stream's is one too");
    }

    /// A late answer to the person before, which renews or ends their session, is not the next one's.
    #[test]
    fn the_next_person_has_a_session_of_their_own() {
        let old = home(&says(
            "HTTP/1.1 200 OK\r\nConnection: close\r\nSet-Cookie: devryan_session=old\r\nContent-Length: 2\r\n\r\n{}",
        ));
        let next = old.anew();
        assert!(!next.signed_in());
        old.get("/api/x").unwrap();
        assert!(!next.signed_in() && old.signed_in());
        old.get("/api/x").unwrap();
    }
}
