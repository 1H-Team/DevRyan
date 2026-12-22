//! The server as a page sees it: requests to the edge's loopback address with
//! the owner's session, and calls over the app's channel.

use std::sync::Arc;
use std::time::Duration;

use devryan_app_lifecycle::Failure;
use serde_json::Value;
use ureq::RequestBuilder;

use crate::Channel;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The most a JSON answer may carry: more is an error, never a cut answer.
const BODY_LIMIT: u64 = 64 * 1024 * 1024;

pub struct Answer {
    pub status: u16,
    /// `X-Next-Cursor`, on a list with more pages.
    pub next_cursor: Option<String>,
    pub body: Value,
}

#[derive(Clone)]
pub struct Connection {
    agent: ureq::Agent,
    origin: String,
    /// `name=value` of the owner's session; `None` when this server wants a person to sign in.
    session: Option<Arc<str>>,
    channel: Arc<Channel>,
}

fn failed(error: ureq::Error) -> Failure {
    Failure::new("local_service_unreachable", error.to_string())
}

impl Connection {
    pub(crate) fn new(listen: &str, session: Option<String>, channel: Arc<Channel>) -> Self {
        let agent = ureq::Agent::config_builder()
            // This machine's own server: never through a proxy the environment names.
            .proxy(None)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_global(Some(REQUEST_TIMEOUT))
            .build()
            .new_agent();
        Self {
            agent,
            origin: format!("http://{listen}"),
            session: session.map(Arc::from),
            channel,
        }
    }

    /// A connection to nothing, for the tests of what is built on it: every request fails.
    #[cfg(feature = "fixtures")]
    pub fn unconnected() -> std::io::Result<Self> {
        let (stream, _) = std::os::unix::net::UnixStream::pair()?;
        let channel = Channel::over(stream)?;
        channel.close();
        Ok(Self::new("127.0.0.1:0", None, Arc::new(channel)))
    }

    /// Tells the server whether a window of the app has the keyboard: it keeps quiet about what the user sees.
    pub fn focused(&self, focused: bool) {
        self.channel.push("window.focused", focused.into());
    }

    pub fn signed_in(&self) -> bool {
        self.session.is_some()
    }

    /// Asks for the JSON at `path` (which begins with `/`). A status that is no success is an answer too.
    pub fn get(&self, path: &str) -> Result<Answer, Failure> {
        let mut response = self.headed(self.agent.get(format!("{}{path}", self.origin))).call().map_err(failed)?;
        Self::answer(path, &mut response)
    }

    /// Sends `body` as JSON to `path`; the answer is as [`Self::get`]'s.
    pub fn put(&self, path: &str, body: &Value) -> Result<Answer, Failure> {
        let request = self
            .headed(self.agent.put(format!("{}{path}", self.origin)))
            .header("Content-Type", "application/json");
        let mut response = request.send(body.to_string()).map_err(failed)?;
        Self::answer(path, &mut response)
    }

    fn headed<B>(&self, request: RequestBuilder<B>) -> RequestBuilder<B> {
        let request = request.header("Accept", "application/json");
        match &self.session {
            Some(session) => request.header("Cookie", &**session),
            None => request,
        }
    }

    fn answer(path: &str, response: &mut ureq::http::Response<ureq::Body>) -> Result<Answer, Failure> {
        let status = response.status().as_u16();
        let next_cursor = response.headers().get("x-next-cursor").and_then(|value| value.to_str().ok()).map(str::to_owned);
        let body = response.body_mut().with_config().limit(BODY_LIMIT).read_to_vec().map_err(failed)?;
        let body = match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(_) if (200..300).contains(&status) => return Err(Failure::new("local_service_answer_invalid", format!("{path} did not answer with JSON"))),
            Err(_) => Value::Null,
        };
        Ok(Answer { status, next_cursor, body })
    }

    /// Starts OpenCode, which waits for the app's window, and returns once it is ready. Asked again it
    /// returns at once, or tries again if it had failed. It may take minutes: never on the window's thread.
    pub fn start_open_code(&self) -> Result<(), Failure> {
        self.channel.call("openCode.resumeDeferredStartup", Value::Null, None).map(|_| ())
    }
}
