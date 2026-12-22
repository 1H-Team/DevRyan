//! The OpenCode client on the plans path and the native functions it calls, as the server composes them for the
//! harness (scripts/backend-conformance/plans-composition.mjs):
//!
//! - the gen-2 requester (lib/opencode/opencode-client/requester.js): the five routes the path asks, their
//!   parameter patterns (a mismatch is the route policy's refusal, `opencode_route_denied`, with the client's
//!   diagnostic), their location translation (`/api/location` carries `x-opencode-directory`), the native owner's
//!   `withNativeWebOperation` before each request (the stand-in `POST /withNativeWebOperation` with the
//!   operation's spec), the request with `accept` and the auth headers, the bounded body read
//!   (`opencode_response_too_large`), the typed HTTP errors (errors.js `createV2HttpError`) and the envelope
//!   (`NO_CONTENT` for an empty body, `opencode_invalid_response` for a body that is not JSON);
//! - the v2 backend's `sessions.get`, `sessions.message` (with `readAllMessageRows`) and `catalog.project`
//!   (lib/opencode/opencode-client/v2.js), and the privileged `readCanonicalPlanSequence` (privileged.js);
//! - the native functions (`readPrimaryRecord`, `nativeStreamContinuationReceipts`, `verifyPlanSourceSettled`,
//!   `getRegisteredProjects`, `withNativeWebOperation`) as the harness's stand-ins call the `native` stub
//!   (stand-ins.mjs): `POST /<name>` with the arguments as JSON; a 200 object answer's `value`, otherwise an
//!   Error with the answer's `error.message` and `error.fields`.
//!
//! What the JavaScript runs concurrently (`Promise.all` in `catalog.project` and the reader) runs here one
//! after the other, every branch to its end as the JavaScript's do; the first branch's failure is the one
//! thrown (the JavaScript's is whichever rejects first in time). The harness's script declares those requests
//! one phase, compared in any order.

use std::time::Duration;

use devryan_route_common::server;

use crate::jsv::{self, JsObject, JsStr, Value, as_str, get, is_record, object, s};
use crate::plant::{self, Plant};
use crate::projection;
use crate::wire;

/// A thrown JavaScript value as the plans path reads it: the prototype's `name`, the `message`, and the own
/// properties the thrower assigned (`code`, `statusCode`, `version`, `reason`, `details`, a stand-in's fields).
#[derive(Clone, Debug)]
pub struct Thrown {
    pub proto_name: &'static str,
    pub message: Value,
    pub props: JsObject,
}

impl Thrown {
    /// `new Error(message)` (a `TypeError`, `DOMException` ... by `proto_name`).
    pub fn error(proto_name: &'static str, message: &str) -> Thrown {
        Thrown {
            proto_name,
            message: s(message),
            props: JsObject::new(),
        }
    }

    /// `Object.assign(error, { key: value })`.
    pub fn with(mut self, key: &str, value: Value) -> Thrown {
        self.props.set(key, value);
        self
    }

    /// `planError(statusCode, code, message = code)` of revisions.js.
    pub fn plan(status_code: u16, code: &str, message: Option<&str>) -> Thrown {
        Thrown::error("Error", message.unwrap_or(code))
            .with("statusCode", Value::Number(f64::from(status_code)))
            .with("code", s(code))
    }

    /// `error?.[key]` (own properties first, then `message` and `name` as the prototype gives them).
    pub fn get(&self, key: &str) -> Value {
        if let Some(value) = self.props.get_str(key) {
            return value.clone();
        }
        match key {
            "message" => self.message.clone(),
            "name" => s(self.proto_name),
            _ => Value::Undefined,
        }
    }

    /// `error.code === code`.
    pub fn code_is(&self, code: &str) -> bool {
        jsv::is(&self.get("code"), code)
    }
}

/// The storage core's error as the route throws it on.
impl From<devryan_plans_store::Error> for Thrown {
    fn from(error: devryan_plans_store::Error) -> Thrown {
        let mut thrown = Thrown::error("Error", &error.message);
        if let Some(errno) = error.errno {
            thrown = thrown.with("errno", Value::Number(f64::from(errno)));
        }
        if !error.code.is_empty() {
            thrown = thrown.with("code", s(&error.code));
        }
        if let Some(syscall) = error.syscall {
            thrown = thrown.with("syscall", s(syscall));
        }
        if let Some(path) = &error.path {
            thrown = thrown.with("path", s(path));
        }
        if let Some(dest) = &error.dest {
            thrown = thrown.with("dest", s(dest));
        }
        if let Some(status) = error.status_code {
            thrown = thrown.with("statusCode", Value::Number(f64::from(status)));
        }
        if let Some(version) = &error.version {
            thrown = thrown.with("version", s(version));
        }
        thrown
    }
}

/// `harnessRuntime.record(entry)`: the hub's `diagnostic` channel.
pub fn record(entry: &Value) {
    if plant::on(Plant::DiagnosticsDropped) {
        return;
    }
    server::publish("diagnostic", &jsv::json(entry));
}

/// The fixed harness auth header the composition hands the clients (`OPENCODE_AUTH_HEADERS`; not a secret).
pub const AUTHORIZATION: &str = "Basic aGFybmVzczpub3QtYS1zZWNyZXQ=";
const NATIVE_FALLBACK: &str = "http://127.0.0.1:9";
/// A stand-in's `fetch` has no deadline; this only bounds a stub that never answers.
const NATIVE_DEADLINE: Duration = Duration::from_secs(120);
const MIB: usize = 1024 * 1024;

/// The stubs' addresses (`--stub opencode=URL --stub native=URL`).
#[derive(Clone, Debug, Default)]
pub struct Stubs {
    pub opencode: String,
    pub native: String,
}

impl Stubs {
    pub fn from_pairs(pairs: &[(String, String)]) -> Stubs {
        let find = |name: &str| pairs.iter().rev().find(|(key, _)| key == name).map(|(_, url)| url.clone());
        Stubs {
            opencode: find("opencode").unwrap_or_default(),
            native: find("native").unwrap_or_else(|| NATIVE_FALLBACK.to_owned()),
        }
    }
}

/// `fetch failed`: the TypeError a refused or broken connection gives.
pub fn fetch_failed() -> Thrown {
    Thrown::error("TypeError", "fetch failed")
}

/// The `DOMException` `AbortSignal.timeout` aborts with (its `code` is 23, `TIMEOUT_ERR`).
pub fn timed_out() -> Thrown {
    Thrown::error("TimeoutError", "The operation was aborted due to timeout").with("code", Value::Number(23.0))
}

/// One native stand-in call: `POST <native>/<name>` with `JSON.stringify(args)`.
pub fn native(stubs: &Stubs, name: &str, args: Vec<Value>) -> Result<Value, Thrown> {
    let body = jsv::json(&Value::Array(args));
    let headers = vec![
        ("content-type".to_owned(), "application/json".to_owned()),
        ("accept".to_owned(), "*/*".to_owned()),
    ];
    let reply = wire::request(&stubs.native, "POST", &format!("/{name}"), &headers, Some(&body), NATIVE_DEADLINE, None).map_err(|failure| match failure {
        wire::Failure::Timeout => timed_out(),
        wire::Failure::Transport => fetch_failed(),
    })?;
    let parsed = jsv::parse(&reply.body).unwrap_or_else(|| {
        let text = JsStr::from_utf8_lossy(&reply.body);
        let cut = JsStr::from_units(text.units().iter().copied().take(400).collect());
        object(vec![("unparsed", Value::String(cut))])
    });
    if reply.status == 200 && is_record(&parsed) {
        return Ok(get(&parsed, "value").clone());
    }
    let error = get(&parsed, "error");
    let message = match as_str(get(error, "message")) {
        Some(message) => Value::String(message.clone()),
        None => s(&format!("harness: the native stand-in {name} answered {}", reply.status)),
    };
    let mut thrown = Thrown {
        proto_name: "Error",
        message,
        props: JsObject::new(),
    };
    if let Value::Object(fields) = get(error, "fields") {
        for (key, value) in fields.iter() {
            if jsv::same(&key, "message") {
                thrown.message = value.clone();
            } else {
                thrown.props.insert(key, value.clone());
            }
        }
    }
    Err(thrown)
}

/// A gen-2 client error (`OpenCodeClientError`): `code`, `statusCode` and the message.
pub fn client_error(code: &str, status: u16, message: &str) -> Thrown {
    Thrown::error("OpenCodeClientError", message)
        .with("code", s(code))
        .with("statusCode", Value::Number(f64::from(status)))
}

/// errors.js `statusFallback` and the `_tag` table, as far as the plans path can meet them: (code, status).
fn map_error(status: u16, body: &Value) -> (String, u16, Option<String>) {
    let tag = as_str(get(body, "_tag")).filter(|tag| !tag.is_empty()).map(jsv::text);
    let tagged = tag.as_deref().and_then(|tag| {
        Some(match tag {
            "SessionNotFoundError"
            | "MessageNotFoundError"
            | "FormNotFoundError"
            | "PermissionNotFoundError"
            | "AgentNotFoundError"
            | "ProviderNotFoundError"
            | "CommandNotFoundError"
            | "SkillNotFoundError"
            | "McpServerNotFoundError"
            | "ProjectNotFoundError"
            | "IntegrationNotFoundError"
            | "IntegrationMethodNotFoundError"
            | "IntegrationAttemptNotFoundError"
            | "FileNotFoundError"
            | "RouteNotFound" => ("opencode_not_found", 404),
            "SessionBusyError" => ("opencode_session_busy", 409),
            "ConflictError" | "FormAlreadySettledError" => ("opencode_conflict", 409),
            "InvalidRequestError" | "InvalidCursorError" | "FormInvalidAnswerError" => ("opencode_invalid_request", 400),
            "UnauthorizedError" => ("opencode_unauthorized", 401),
            "ForbiddenError" => ("opencode_forbidden", 403),
            "InstructionEntryValueTooLargeError" => ("opencode_payload_too_large", 413),
            "ServiceUnavailableError" => ("opencode_unavailable", 503),
            "CommandExecutionError" | "UnknownError" => ("opencode_upstream_failure", 500),
            _ => return None,
        })
    });
    let (code, mapped) = tagged.unwrap_or(match status {
        404 => ("opencode_not_found", 404),
        409 => ("opencode_conflict", 409),
        400 => ("opencode_invalid_request", 400),
        401 => ("opencode_unauthorized", 401),
        403 => ("opencode_forbidden", 403),
        413 => ("opencode_payload_too_large", 413),
        503 => ("opencode_unavailable", 503),
        500.. => ("opencode_upstream_failure", status),
        _ => ("opencode_http_error", status),
    });
    (code.to_owned(), mapped, tag)
}

/// `truncate(text)`: the first 2 000 code units, trimmed.
fn truncate(text: &JsStr) -> JsStr {
    let cut: Vec<u16> = text.units().iter().copied().take(2000).collect();
    JsStr::from_units(devryan_plans_store::text::trim(&cut).to_vec())
}

/// errors.js `createV2HttpError({ status, body, bodyText, label })`.
pub fn http_error(status: u16, body: &Value, text: &JsStr, label: &str) -> Thrown {
    let (code, mapped, tag) = map_error(status, body);
    let upstream = match as_str(get(body, "message")) {
        Some(message) if is_record(body) => message.clone(),
        _ => truncate(text),
    };
    let mut message = JsStr::from(format!("{label} failed ({status}{})", tag.map(|tag| format!(" {tag}")).unwrap_or_default()));
    if !upstream.is_empty() {
        message.push_str(": ");
        message.push_units(truncate(&upstream).units());
    }
    Thrown {
        proto_name: "OpenCodeClientError",
        message: Value::String(message),
        props: JsObject::new(),
    }
    .with("code", s(&code))
    .with("statusCode", Value::Number(f64::from(mapped)))
}

/// What a request resolves to: a parsed body, `NO_CONTENT`, or `null` (an allowed 404).
#[derive(Debug)]
pub enum Answer {
    Body(Value),
    NoContent,
}

impl Answer {
    /// envelope.js `unwrapData`.
    pub fn data(&self) -> Value {
        match self {
            Answer::NoContent => Value::Null,
            Answer::Body(body) => projection::unwrap_data(body),
        }
    }

    pub fn body(&self) -> Value {
        match self {
            Answer::NoContent => Value::Undefined,
            Answer::Body(body) => body.clone(),
        }
    }
}

/// One request's spec (requester.js `V2RequestSpec`, the parts the path sets).
pub struct Spec<'a> {
    pub label: &'a str,
    pub path: String,
    pub query: Vec<(&'a str, String)>,
    pub directory: Option<&'a JsStr>,
    pub timeout_ms: u64,
    pub max_bytes: Option<usize>,
}

/// The route table rows the plans path asks: the template's segments, each `{param}` with its pattern, and the
/// location mode.
const ROUTES: &[(&[&str], &str)] = &[
    (&["api", "session", "{ses"], "session"),
    (&["api", "session", "{ses", "message"], "session"),
    (&["api", "session", "{ses", "message", "{msg_"], "session"),
    (&["api", "location"], "header"),
    (&["api", "project"], "none"),
];

/// `URLSearchParams#toString` of the pairs (application/x-www-form-urlencoded).
fn search(query: &[(&str, String)]) -> String {
    let encode = |text: &str| {
        let mut out = String::new();
        for byte in text.bytes() {
            match byte {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => out.push(char::from(byte)),
                b' ' => out.push('+'),
                _ => out.push_str(&format!("%{byte:02X}")),
            }
        }
        out
    };
    let text: Vec<String> = query.iter().map(|(key, value)| format!("{}={}", encode(key), encode(value))).collect();
    if text.is_empty() { String::new() } else { format!("?{}", text.join("&")) }
}

/// location.js `normalizeLocationDirectory`: the trimmed directory, `None` when absent or blank.
fn location_directory(directory: Option<&JsStr>, operation: &str) -> Result<Option<JsStr>, Thrown> {
    let Some(directory) = directory else { return Ok(None) };
    let trimmed = JsStr::from_units(devryan_plans_store::text::trim(directory.units()).to_vec());
    if trimmed.is_empty() {
        return Ok(None);
    }
    let units = trimmed.units();
    let control = units.iter().any(|unit| *unit < 0x20 || *unit == 0x7f);
    let dot_dot = units
        .split(|unit| *unit == u16::from(b'/') || *unit == u16::from(b'\\'))
        .any(|segment| segment == [0x2e, 0x2e]);
    if units.first() != Some(&u16::from(b'/')) || control || dot_dot {
        return Err(client_error(
            "opencode_location_invalid",
            400,
            &format!("{operation}: the directory must be an absolute path without '..'"),
        ));
    }
    Ok(Some(trimmed))
}

/// The requester for one audience (`server` or `privileged`).
pub struct Requester<'a> {
    pub stubs: &'a Stubs,
    pub audience: &'static str,
}

impl Requester<'_> {
    /// requester.js `deny`: the client's diagnostic and the 403.
    fn deny(&self, operation: &str, reason: &str) -> Thrown {
        let payload = object(vec![
            ("code", s("opencode_client_route_denied")),
            ("generation", Value::Number(2.0)),
            ("audience", s(self.audience)),
            ("operation", s(operation)),
            ("reason", s(reason)),
        ]);
        record(&object(vec![("type", s("lifecycle")), ("event", s("opencode_client")), ("payload", payload)]));
        client_error(
            "opencode_route_denied",
            403,
            &format!("{operation} is not allowed for this OpenCode client ({reason})"),
        )
    }

    /// One GET: the route, its location, the native web operation, the request and its answer.
    pub fn get(&self, spec: &Spec<'_>) -> Result<Answer, Thrown> {
        let operation = spec.label;
        // The paths the path builds are already canonical (identifiers in [A-Za-z0-9_-], encodeURIComponent
        // leaves them); only the parameter patterns can refuse.
        let segments: Vec<&str> = spec.path.split('/').filter(|segment| !segment.is_empty()).collect();
        let route = ROUTES.iter().find(|(template, _)| {
            template.len() == segments.len()
                && template.iter().zip(&segments).all(|(part, segment)| match part.strip_prefix('{') {
                    Some(prefix) => segment.starts_with(prefix) || plant::on(Plant::RoutePatternsIgnored),
                    None => part == segment,
                })
        });
        let Some((_, mode)) = route else {
            return Err(self.deny(operation, "route_unknown"));
        };
        let directory = location_directory(spec.directory, operation)?;
        let mut headers = vec![("accept".to_owned(), "application/json".to_owned())];
        if !plant::on(Plant::AuthHeaderDropped) {
            headers.push(("Authorization".to_owned(), AUTHORIZATION.to_owned()));
        }
        if *mode == "header" {
            let Some(directory) = &directory else {
                return Err(client_error(
                    "opencode_location_required",
                    400,
                    &format!("{operation} needs a project directory (OpenCode 2 would otherwise use its own working directory)"),
                ));
            };
            if !plant::on(Plant::LocationHeaderDropped) {
                headers.push(("x-opencode-directory".to_owned(), jsv::encode_uri_component(directory).unwrap_or_default()));
            }
        }
        let target = format!("{}{}", spec.path, search(&spec.query));
        if !plant::on(Plant::WebOperationSkipped) {
            let mut members = vec![("operation", s(operation)), ("method", s("GET")), ("path", s(&target))];
            if let Some(directory) = spec.directory.filter(|_| !plant::on(Plant::WebOperationWithoutDirectory)) {
                members.push(("directory", Value::String(directory.clone())));
            }
            native(self.stubs, "withNativeWebOperation", vec![object(members)])?;
        }
        let reply = wire::request(
            &self.stubs.opencode,
            "GET",
            &target,
            &headers,
            None,
            Duration::from_millis(spec.timeout_ms),
            spec.max_bytes,
        )
        .map_err(|failure| match failure {
            wire::Failure::Timeout => timed_out(),
            wire::Failure::Transport => fetch_failed(),
        })?;
        if reply.over {
            return Err(Thrown::error("Error", "OpenCode response exceeds the read limit")
                .with("code", s("opencode_response_too_large"))
                .with("statusCode", Value::Number(503.0)));
        }
        let text = JsStr::from_utf8_lossy(&reply.body);
        let blank = jsv::is_blank(&text);
        let parsed = if blank { None } else { devryan_js_layer::js::parse(text.units()).ok() };
        if !(200..300).contains(&reply.status) {
            let value = parsed.unwrap_or(Value::Undefined);
            return Err(http_error(reply.status, &value, &text, operation));
        }
        if blank {
            return Ok(Answer::NoContent);
        }
        match parsed {
            Some(value) => Ok(Answer::Body(value)),
            None => Err(client_error("opencode_invalid_response", 502, &format!("{operation} returned invalid JSON"))),
        }
    }
}

/// `encodeURIComponent(String(id))` for the identifiers the path puts in URLs.
fn encode(id: &JsStr) -> String {
    jsv::encode_uri_component(id).unwrap_or_default()
}

fn session_path(session: &JsStr, suffix: &str) -> String {
    format!("/api/session/{}{suffix}", encode(session))
}

/// The options the reader passes: `{ directory, timeoutMs: 5000, maxResponseBytes: 8 MiB }`.
pub struct ReadOptions<'a> {
    pub directory: Option<&'a JsStr>,
    pub max_bytes: Option<usize>,
}

/// The public client's v2 backend (v2.js), the three operations the reader uses.
pub struct Client<'a> {
    pub requester: Requester<'a>,
}

const PAGE_MAX: usize = 200;
const MAX_PAGES: usize = 50;

impl<'a> Client<'a> {
    pub fn new(stubs: &'a Stubs) -> Self {
        Client {
            requester: Requester { stubs, audience: "server" },
        }
    }

    /// `readSessionInfo`: the raw v2 `Session.Info` (`unwrapData`).
    fn session_info(&self, session: &JsStr, options: &ReadOptions<'_>, label: &str) -> Result<Value, Thrown> {
        let answer = self.requester.get(&Spec {
            label,
            path: session_path(session, ""),
            query: Vec::new(),
            directory: None,
            timeout_ms: 5000,
            max_bytes: options.max_bytes,
        })?;
        Ok(answer.data())
    }

    /// `sessions.get(sessionID, options)`: the v1 session or `null`.
    pub fn session(&self, session: &JsStr, options: &ReadOptions<'_>) -> Result<Value, Thrown> {
        let info = self.session_info(session, options, "sessions.get")?;
        if matches!(info, Value::Null) {
            return Ok(Value::Null);
        }
        Ok(projection::to_v1_session(&info).unwrap_or(Value::Null))
    }

    /// `readAllMessageRows(sessionID, options, label, targetID)`: the raw rows in seq order.
    fn all_rows(&self, session: &JsStr, options: &ReadOptions<'_>, label: &str, target: Option<&JsStr>) -> Result<Vec<Value>, Thrown> {
        let mut rows: Vec<Value> = Vec::new();
        let mut seen: Vec<JsStr> = Vec::new();
        let mut cursor: Option<JsStr> = None;
        for _ in 0..MAX_PAGES {
            let query = match &cursor {
                None => vec![("order", "desc".to_owned()), ("limit", PAGE_MAX.to_string())],
                Some(cursor) => vec![("cursor", jsv::text(cursor)), ("limit", PAGE_MAX.to_string())],
            };
            let answer = self.requester.get(&Spec {
                label,
                path: session_path(session, "/message"),
                query,
                directory: None,
                timeout_ms: 5000,
                max_bytes: options.max_bytes,
            })?;
            let (data, next) = projection::unwrap_page(&answer.body())?;
            let count = data.len();
            rows.extend(data);
            if let Some(target) = target
                && let Some(found) = rows.iter().position(|row| is_record(row) && as_str(get(row, "id")) == Some(target))
                && rows[found + 1..].iter().any(|row| is_record(row) && projection::is_native_turn_parent(row))
            {
                rows.reverse();
                return Ok(rows);
            }
            let Some(next) = next.filter(|_| count >= PAGE_MAX) else {
                rows.reverse();
                return Ok(rows);
            };
            if seen.contains(&next) {
                return Err(client_error("opencode_invalid_response", 502, "The OpenCode message cursor did not advance"));
            }
            seen.push(next.clone());
            cursor = Some(next);
        }
        record(&object(vec![
            ("type", s("lifecycle")),
            ("event", s("opencode_client")),
            (
                "payload",
                object(vec![
                    ("code", s("opencode_client_history_truncated")),
                    ("generation", Value::Number(2.0)),
                    ("operation", s(label)),
                    ("sessionID", Value::String(session.clone())),
                    ("pages", Value::Number(MAX_PAGES as f64)),
                ]),
            ),
        ]));
        Err(client_error(
            "opencode_unavailable",
            503,
            "Message history exceeded the complete-read budget; use paginated history",
        ))
    }

    /// `sessions.message(sessionID, messageID, options)`: one v1 record (`null` when the session reads as none).
    pub fn message(&self, session: &JsStr, message: &JsStr, options: &ReadOptions<'_>) -> Result<Value, Thrown> {
        let body = self.requester.get(&Spec {
            label: "sessions.message",
            path: session_path(session, &format!("/message/{}", encode(message))),
            query: Vec::new(),
            directory: None,
            timeout_ms: 5000,
            max_bytes: options.max_bytes,
        })?;
        let row = body.data();
        let info = self.session_info(session, options, "sessions.message")?;
        if matches!(info, Value::Null) {
            return Ok(Value::Null);
        }
        let context = projection::session_message_context(&info).unwrap_or_else(|| projection::Context::bare(session));
        let reads_page = is_record(&row) && (jsv::is(get(&row, "type"), "assistant") || jsv::is(get(&row, "type"), "shell"));
        let rows = if reads_page && !plant::on(Plant::MessagePageSkipped) {
            self.all_rows(session, options, "sessions.message", Some(message))?
        } else {
            vec![row]
        };
        let records = projection::project_message_page(&rows, &context);
        match records.into_iter().find(|record| as_str(jsv::at(record, &["info", "id"])) == Some(message)) {
            Some(record) => Ok(record),
            None => Err(client_error(
                "opencode_not_found",
                404,
                &format!("sessions.message: message {} not found", jsv::text(message)),
            )),
        }
    }

    /// `catalog.project({ directory }, { timeoutMs: 5000 })`: the v1 current project or `null`.
    pub fn project(&self, directory: &JsStr) -> Result<Value, Thrown> {
        let location = self.requester.get(&Spec {
            label: "catalog.project",
            path: "/api/location".to_owned(),
            query: Vec::new(),
            directory: Some(directory),
            timeout_ms: 5000,
            max_bytes: None,
        });
        let projects = self.requester.get(&Spec {
            label: "catalog.project",
            path: "/api/project".to_owned(),
            query: Vec::new(),
            directory: None,
            timeout_ms: 5000,
            max_bytes: None,
        });
        let location = location?;
        let projects = projects?;
        Ok(projection::to_v1_current_project(&location.data(), &projection::unwrap_list(&projects.data())))
    }
}

/// The privileged client's `readCanonicalPlanSequence(sessionID, { directory, timeoutMs: 5000 })`:
/// `{ records, nativeSequence }`, or `null` for an allowed 404 (never: it allows none).
pub fn read_canonical_plan_sequence(stubs: &Stubs, session: &JsStr, directory: &Value) -> Result<Value, Thrown> {
    let requester = Requester { stubs, audience: "privileged" };
    let label = "readCanonicalPlanSequence";
    let id_ok = {
        let units = session.units();
        units.len() >= 4
            && units.len() <= 131
            && units.starts_with(&[0x73, 0x65, 0x73])
            && units[3..]
                .iter()
                .all(|unit| matches!(*unit, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x5f | 0x2d))
    };
    let directory = match as_str(directory) {
        Some(directory) if id_ok && directory.units().first() == Some(&u16::from(b'/')) && !directory.units().contains(&0) => directory,
        _ => {
            return Err(client_error(
                "opencode_invalid_input",
                400,
                &format!("{label}: canonical session and directory are required"),
            ));
        }
    };
    let invalid = || client_error("opencode_invalid_response", 502, &format!("{label} returned invalid JSON"));
    let info = requester
        .get(&Spec {
            label,
            path: session_path(session, ""),
            query: Vec::new(),
            directory: Some(directory),
            timeout_ms: 5000,
            max_bytes: Some(MIB),
        })?
        .data();
    let context = projection::session_message_context(&info);
    let Some(context) = context
        .filter(|_| as_str(get(&info, "id")) == Some(session) && jsv::strict_eq(jsv::at(&info, &["location", "directory"]), &Value::String(directory.clone())))
    else {
        return Err(invalid());
    };
    let mut messages: Vec<Value> = Vec::new();
    let mut cursors: Vec<JsStr> = Vec::new();
    let mut cursor: Option<JsStr> = None;
    let mut bytes = 0usize;
    let mut pages = 0;
    while !plant::on(Plant::PrivilegedPageSkipped) {
        pages += 1;
        if pages > 20 {
            return Err(invalid());
        }
        let query = match &cursor {
            Some(cursor) => vec![("cursor", jsv::text(cursor)), ("limit", "200".to_owned())],
            None => vec![("order", "desc".to_owned()), ("limit", "200".to_owned())],
        };
        let body = requester
            .get(&Spec {
                label,
                path: session_path(session, "/message"),
                query,
                directory: Some(directory),
                timeout_ms: 5000,
                max_bytes: Some(8 * MIB - bytes),
            })?
            .body();
        let data = get(&body, "data");
        let page_cursor = get(&body, "cursor");
        let next = get(page_cursor, "next");
        let Some(rows) = data.as_array().filter(|rows| is_record(&body) && rows.len() <= 200) else {
            return Err(invalid());
        };
        if !jsv::is_nullish(page_cursor) && !is_record(page_cursor) || !jsv::is_nullish(next) && !jsv::is_nonempty_str(next) {
            return Err(invalid());
        }
        bytes += jsv::json_length(&body);
        if bytes > 8 * MIB || messages.len() + rows.len() > 2000 {
            return Err(invalid());
        }
        let mut page: Vec<Value> = rows.to_vec();
        page.reverse();
        page.append(&mut messages);
        messages = page;
        cursor = as_str(next).filter(|next| !next.is_empty()).cloned();
        let Some(next) = &cursor else { break };
        if next.len() > 8192 || cursors.contains(next) || messages.len() >= 2000 || bytes >= 8 * MIB {
            return Err(invalid());
        }
        cursors.push(next.clone());
    }
    let mut ids: Vec<JsStr> = Vec::new();
    let mut native_sequence = Vec::new();
    for (ordinal, row) in messages.iter().enumerate() {
        let id = as_str(get(row, "id"));
        let id_ok = id.is_some_and(|id| {
            let units = id.units();
            (4..=131).contains(&units.len())
                && units.starts_with(&[0x6d, 0x73, 0x67])
                && units[3..]
                    .iter()
                    .all(|unit| matches!(*unit, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x5f | 0x2d))
        });
        let (Some(id), true, Some(kind)) = (id, id_ok && is_record(row), as_str(get(row, "type"))) else {
            return Err(invalid());
        };
        if ids.contains(id) {
            return Err(invalid());
        }
        ids.push(id.clone());
        let mut members = vec![
            ("id", Value::String(id.clone())),
            ("type", Value::String(kind.clone())),
            ("ordinal", Value::Number(ordinal as f64)),
            ("turnParent", Value::Bool(projection::is_native_turn_parent(row))),
        ];
        if jsv::is(get(row, "type"), "compaction") {
            let or_unavailable = |value: &Value| if as_str(value).is_some() { value.clone() } else { s("unavailable") };
            members.push(("status", or_unavailable(get(row, "status"))));
            members.push(("reason", or_unavailable(get(row, "reason"))));
        }
        native_sequence.push(object(members));
    }
    let records = projection::project_message_page(&messages, &context);
    Ok(object(vec![
        ("records", Value::Array(records)),
        ("nativeSequence", Value::Array(native_sequence)),
    ]))
}
