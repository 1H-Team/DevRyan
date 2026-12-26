//! The server as a page sees it: requests with the user's session, to the edge's
//! loopback address or to another machine, and calls over the app's channel to
//! the server it started.

use std::collections::BTreeMap;
use std::io::Read;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use devryan_app_lifecycle::Failure;
use serde_json::Value;
use ureq::config::ConfigBuilder;
use ureq::typestate::AgentScope;
use ureq::{Agent, RequestBuilder};

use crate::{Address, Channel};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The most a JSON answer may carry: more is an error, never a cut answer.
const BODY_LIMIT: u64 = 64 * 1024 * 1024;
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

#[derive(Clone)]
pub struct Connection {
    agent: Agent,
    /// `http://host:port` and the path the server is under, if any.
    origin: String,
    /// The server is from before the rename.
    old: bool,
    /// The session, by the names the server gave it: one jar for every clone.
    cookies: Arc<Mutex<BTreeMap<String, String>>>,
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
            cookies: Arc::new(Mutex::new(session.into_iter().collect())),
            channel: Some(channel),
        }
    }

    pub(crate) fn remote(agent: Agent, address: &Address) -> Self {
        Self {
            agent,
            origin: address.to_string(),
            old: false,
            cookies: Arc::default(),
            channel: None,
        }
    }

    /// The same, to a server that knows its own routes by the old name.
    pub(crate) fn renamed(self) -> Self {
        Self { old: true, ..self }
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
        Ok(Self::new("127.0.0.1:0", Some(session), Arc::new(channel)))
    }

    /// A connection to a test's own server at `listen`; every call over its channel succeeds.
    #[cfg(feature = "fixtures")]
    pub fn to(listen: &str) -> std::io::Result<Self> {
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
        Ok(Self::new(listen, None, channel))
    }

    /// Tells the server whether a window of the app has the keyboard: it keeps quiet about what the user sees.
    pub fn focused(&self, focused: bool) {
        if let Some(channel) = &self.channel {
            channel.push("window.focused", focused.into());
        }
    }

    /// Whether there is a session. The server may have ended it since: [`Self::access`] asks.
    pub fn signed_in(&self) -> bool {
        !self.cookies().is_empty()
    }

    fn cookies(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.cookies.lock().unwrap_or_else(PoisonError::into_inner)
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
        let Raw { status, next_cursor, body } = self.raw(response)?;
        let body = match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(_) if (200..300).contains(&status) => return Err(Failure::new("local_service_answer_invalid", format!("{path} did not answer with JSON"))),
            Err(_) => Value::Null,
        };
        Ok(Answer { status, next_cursor, body })
    }

    /// [`Self::get`] without reading the body as JSON.
    pub fn get_raw(&self, path: &str) -> Result<Raw, Failure> {
        self.raw(self.headed(self.agent.get(self.url(path)), "application/json").call())
    }

    fn raw(&self, response: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Raw, Failure> {
        let mut response = response.map_err(failed)?;
        self.keep(response.headers());
        let status = response.status().as_u16();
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
            let request = agent.get(connection.url("/api/global/event"));
            let request = request.config().timeout_global(None).timeout_per_read(Some(EVENTS_SILENCE)).build();
            let mut request = connection
                .headed(request, "text/event-stream")
                // The server says when nothing more is missed, and speaks of itself by its own name.
                .header("X-DevRyan-Subscription-Ready", "1")
                .header("X-DevRyan-Events", "devryan");
            if let Some(id) = last_event_id {
                request = request.header("Last-Event-ID", id);
            }
            let response = request.call().map_err(failed)?;
            Ok(Events {
                status: response.status().as_u16(),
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
