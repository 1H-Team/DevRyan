//! The group's three routes (packages/web/server/lib/plans/routes.js) as Express 5's router dispatches them
//! (`/api/session/:sessionID/plan-revisions/:sourceMessageID`, case-insensitive, an optional trailing slash, each
//! parameter percent-decoded; HEAD answered by GET; the query read by Node's `querystring`):
//!
//! - `POST` and `PUT`: the `received`, `authorized` and `source_validated` diagnostics, the session ID check, the
//!   canonical identity (src/reader.rs) and its check against the submitted one, then the storage core's write
//!   (devryan-plans-store) with the route's `authorize` (both reads under the lock must find the same identity)
//!   and `observe` (each lock stage a diagnostic), then `saved` and, for a PUT or a fresh create, the hub event
//!   `session.plan.updated`; a refusal is `refused` with its code and answered by `sendRouteError`.
//! - `GET`: the same checks, then the storage core's read.
//!
//! `sendRouteError`: `Number(error.statusCode)`, else 403 for EACCES and EPERM, else 500; `{ error: message ||
//! fallback, code?, version?, reason? }`. Every answer is Express's `res.json` (src of devryan-route-common's
//! `answer`). Diagnostics and the event go to the hub (devryan-route-common's `server::publish`).

use std::time::Instant;

use devryan_plans_store::atomic::{FileHandle, Fs as AtomicFs, SystemEnv};
use devryan_plans_store::fs::{self as nodefs, DirEntry, OpenFlags, Stat};
use devryan_plans_store::{Input, Mark, PlanFs, ReadHandle, RealPlanFs, ResolveInput, Revision, WriteHooks, WriteKind, WriteRequest};
use devryan_route_common::answer::{self, page};
use devryan_route_common::body::{self, Body, JsonReader};
use devryan_route_common::http::{Headers, Response, pathname};
use devryan_route_common::json::Thrown as ParseThrown;
use devryan_route_common::order::Ticket;
use devryan_route_common::qs::Q;
use devryan_route_common::server::{self, Exchange};

use crate::client::{self, Stubs, Thrown};
use crate::jsv::{self, JsObject, JsStr, Value, as_str, get, object, s};
use crate::plant::{self, Plant};
use crate::reader::{self, Canonical};

/// What the group reads of a JSON body: the value `JSON.parse` gives (the ledger's JavaScript values).
pub struct PlanBody;

impl JsonReader for PlanBody {
    type Value = JsonValue;
    fn utf8(bytes: &[u8]) -> Result<Self::Value, ParseThrown> {
        devryan_js_layer::js::parse(JsStr::from_utf8_lossy(bytes).units())
            .map(JsonValue)
            .map_err(|_| ParseThrown)
    }
    fn units(text: &[u16]) -> Result<Self::Value, ParseThrown> {
        devryan_js_layer::js::parse(text).map(JsonValue).map_err(|_| ParseThrown)
    }
    fn empty() -> Self::Value {
        JsonValue(object(Vec::new()))
    }
}

/// A parsed JSON body (a newtype so it carries `Debug` for the shared server).
pub struct JsonValue(pub Value);

impl std::fmt::Debug for JsonValue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("JsonValue")
    }
}

/// The URL-encoded parser's object as a JavaScript value (qs's `compact` drops the holes).
fn form_value(form: &Q) -> Value {
    match form {
        Q::Str(text) => Value::String(JsStr::from_units(text.clone())),
        Q::Arr(items) => Value::Array(items.iter().flatten().map(form_value).collect()),
        Q::Obj(props, _) => {
            let mut object = JsObject::new();
            for (key, value) in props.entries() {
                object.insert(JsStr::from_units(key), form_value(value));
            }
            Value::Object(object)
        }
    }
}

/// `req.body`.
fn request_body(body: Body<JsonValue>) -> Value {
    match body {
        Body::Unparsed => Value::Undefined,
        Body::Json(JsonValue(value)) => value,
        Body::Form(form) => form_value(&form),
    }
}

/// `decodeURIComponent(text)` (`None`: a URIError).
fn decode_uri_component(text: &str) -> Option<JsStr> {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut at = 0;
    let hex = |byte: u8| char::from(byte).to_digit(16);
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let high = hex(*bytes.get(at + 1)?)?;
            let low = hex(*bytes.get(at + 2)?)?;
            out.push((high * 16 + low) as u8);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    std::str::from_utf8(&out).ok().map(JsStr::from)
}

/// Node's `querystring.parse(text)` (Express 5's `simple` query parser): `+` is a space, escapes decoded (an
/// ill-formed one kept as it is), a repeated key an array, at most 1 000 pairs.
fn query_value(query: &str) -> Value {
    let mut object = JsObject::new();
    let unescape = |text: &str| {
        let bytes = text.replace('+', " ").into_bytes();
        let mut out = Vec::new();
        let mut at = 0;
        let hex = |byte: u8| char::from(byte).to_digit(16);
        while at < bytes.len() {
            match (bytes[at], bytes.get(at + 1).copied().and_then(hex), bytes.get(at + 2).copied().and_then(hex)) {
                (b'%', Some(high), Some(low)) => {
                    out.push((high * 16 + low) as u8);
                    at += 3;
                }
                (byte, _, _) => {
                    out.push(byte);
                    at += 1;
                }
            }
        }
        JsStr::from_utf8_lossy(&out)
    };
    for pair in query.split('&').filter(|pair| !pair.is_empty()).take(1000) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let (key, value) = (unescape(key), Value::String(unescape(value)));
        match object.get(&key).cloned() {
            None => {
                object.insert(key, value);
            }
            Some(mut first) => {
                let items = match first.take_array() {
                    Some(mut items) => {
                        items.push(value);
                        items
                    }
                    None => vec![first, value],
                };
                object.insert(key, Value::Array(items));
            }
        }
    }
    Value::Object(object)
}

/// The route's two parameters, raw, when the path is the route's.
fn route_params(path: &str) -> Option<(&str, &str)> {
    let path = path.strip_suffix('/').unwrap_or(path);
    let segments: Vec<&str> = path.split('/').collect();
    let [empty, api, session, id, revisions, source] = segments.as_slice() else {
        return None;
    };
    (empty.is_empty()
        && api.eq_ignore_ascii_case("api")
        && session.eq_ignore_ascii_case("session")
        && revisions.eq_ignore_ascii_case("plan-revisions")
        && !id.is_empty()
        && !source.is_empty())
    .then_some((id, source))
}

/// `/^[A-Za-z0-9_-]{1,200}$/` on `String(req.params.sessionID || '').trim()`.
fn session_id_ok(id: &JsStr) -> bool {
    let trimmed = devryan_plans_store::text::trim(id.units());
    (1..=200).contains(&trimmed.len())
        && trimmed
            .iter()
            .all(|unit| matches!(*unit, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x5f | 0x2d))
}

/// `Math.round(performance.now() - started)` in milliseconds.
fn elapsed(started: Instant) -> f64 {
    (started.elapsed().as_secs_f64() * 1000.0 + 0.5).floor()
}

/// The group on its data root, with the stubs its reads go to.
pub struct Plans {
    data_root: String,
    stubs: Stubs,
}

/// One request as the handlers read it.
struct Request<'a> {
    method: &'a str,
    session: JsStr,
    source: JsStr,
    query: Value,
    body: Value,
}

impl Request<'_> {
    /// `req.method === 'GET' ? req.query : req.body`.
    fn submitted(&self) -> &Value {
        if self.method == "GET" { &self.query } else { &self.body }
    }
}

/// `authorizeSession(req)` for this process's principals: `{ directory: null }`, or the refusals.
fn authorize_session(request: &Request<'_>, stubs: &Stubs) -> Result<(), Thrown> {
    if !session_id_ok(&request.session) {
        return Err(Thrown::plan(400, "plan_identity_invalid", Some("Plan session ID is invalid")));
    }
    if server::current_scope().as_deref() != Some("managed") {
        return Ok(());
    }
    // The multi-user runtime's resolver is an off-path stand-in here: it asks the native stub, answers nothing.
    let _ = devryan_route_common_off_path(stubs, "resolveOwnedSessionPlanContext");
    Err(Thrown::plan(404, "plan_owner_unavailable", Some("Session not found")))
}

/// stand-ins.mjs `offPath`: `POST <native>/off-path/<name>` with the body `[]`, its answer ignored.
fn devryan_route_common_off_path(stubs: &Stubs, name: &str) -> Option<()> {
    let headers = vec![
        ("content-type".to_owned(), "text/plain;charset=UTF-8".to_owned()),
        ("accept".to_owned(), "*/*".to_owned()),
    ];
    crate::wire::request(
        &stubs.native,
        "POST",
        &format!("/off-path/{name}"),
        &headers,
        Some(b"[]"),
        std::time::Duration::from_secs(30),
        None,
    )
    .ok()
    .map(|_| ())
}

/// `resolveFromRequest(req, sessionContext)`: the canonical identity and the plan's revision.
fn resolve_from_request(request: &Request<'_>, plans: &Plans) -> Result<(Canonical, Revision), Thrown> {
    let submitted = request.submitted();
    let directory = get(submitted, "directory").clone();
    let allow_selected = request.method == "GET" || request.method == "PUT";
    let canonical = reader::read_canonical_plan_identity(
        &plans.stubs,
        &Value::String(request.session.clone()),
        &Value::String(request.source.clone()),
        &directory,
        allow_selected,
    )?;
    let slug_matches = jsv::strict_eq(get(submitted, "sessionSlug"), &Value::String(canonical.session_slug.clone()));
    if jsv::to_number(get(submitted, "sessionCreated")) != canonical.session_created || !slug_matches {
        let status = if plant::on(Plant::MismatchStatus400) { 400 } else { 409 };
        return Err(Thrown::plan(status, "plan_identity_mismatch", Some("Plan identity does not match its session")));
    }
    let revision = devryan_plans_store::resolve_session_plan_revision(&ResolveInput {
        data_directory: Input::String(JsStr::from(plans.data_root.as_str())),
        directory: input_of(&directory),
        session_created: Input::Number(canonical.session_created),
        session_slug: Input::String(canonical.session_slug.clone()),
        source_message_id: Input::String(request.source.clone()),
    })
    .map_err(Thrown::from)?;
    Ok((canonical, revision))
}

/// A JavaScript value as the storage core reads it (objects and arrays are no string and no number it uses).
fn input_of(value: &Value) -> Input {
    match value {
        Value::Undefined | Value::Array(_) | Value::Object(_) => Input::Undefined,
        Value::Null => Input::Null,
        Value::Bool(value) => Input::Bool(*value),
        Value::Number(n) => Input::Number(*n),
        Value::String(text) => Input::String(text.clone()),
    }
}

/// `sendRouteError(res, error, fallback)`.
fn send_route_error(method: &str, headers: &Headers, error: &Thrown, fallback: &str) -> Response {
    let code = error.get("code");
    let status = jsv::to_number(&error.get("statusCode"));
    let eacces = (jsv::is(&code, "EACCES") && !plant::on(Plant::EaccesAs500)) || jsv::is(&code, "EPERM");
    let status = if status != 0.0 && !status.is_nan() {
        status
    } else if eacces {
        403.0
    } else {
        500.0
    };
    let message = error.get("message");
    let mut members = vec![("error", if jsv::truthy(&message) { message } else { s(fallback) })];
    if jsv::truthy(&code) {
        members.push(("code", code));
    }
    let version = error.get("version");
    if jsv::truthy(&version) {
        members.push(("version", version));
    }
    let reason = error.get("reason");
    if let Some(reason) =
        as_str(&reason).filter(|reason| (1..=64).contains(&reason.len()) && reason.units().iter().all(|unit| matches!(*unit, 0x61..=0x7a | 0x5f)))
        && !plant::on(Plant::ReasonDropped)
    {
        members.push(("reason", Value::String(reason.clone())));
    }
    // res.status(status): Express 5 refuses a code that is not an integer from 100 to 999 (the default error page).
    if status.trunc() != status || !(100.0..=999.0).contains(&status) {
        return page(method, 500, "Internal Server Error");
    }
    answer::json(method, headers, status as u16, jsv::json(&object(members)))
}

/// The route's `diagnostic(req, outcome, result, correlation)`.
struct Diagnostics {
    session: JsStr,
    request_id: String,
    source: JsStr,
    trigger: Value,
    started: Instant,
}

impl Diagnostics {
    fn record(&self, outcome: &str, code: Value, version: Value, wait: Option<f64>, hold: Option<f64>, with_wait: bool) {
        let request_id = if plant::on(Plant::RequestIdPerStage) {
            devryan_route_common::fsjs::random_uuid()
        } else {
            self.request_id.clone()
        };
        let outcome = if outcome == "source_validated" && plant::on(Plant::StageRenamed) {
            "validated"
        } else {
            outcome
        };
        let mut payload = vec![
            ("outcome", s(outcome)),
            ("code", code),
            ("version", version),
            ("requestId", s(&request_id)),
            ("sourceMessageID", Value::String(self.source.clone())),
            ("trigger", self.trigger.clone()),
            ("elapsedMs", Value::Number(elapsed(self.started))),
        ];
        if with_wait {
            payload.push(("waitMs", wait.map_or(Value::Undefined, Value::Number)));
            payload.push(("holdMs", hold.map_or(Value::Undefined, Value::Number)));
        }
        client::record(&object(vec![
            ("type", s("lifecycle")),
            ("event", s("session_plan_write")),
            ("sessionID", Value::String(self.session.clone())),
            ("payload", object(payload)),
        ]));
    }

    /// `observe({ stage, waitMs, holdMs })`.
    fn observe(&self, stage: &str, wait: Option<f64>, hold: Option<f64>) {
        self.record(stage, Value::Undefined, Value::Undefined, wait, hold, true);
    }
}

/// The marker of an `authorize` failure carried through the storage core (the route's own error is kept aside).
const AUTHORIZE_FAILED: &str = "\u{0}route-plans-authorize";

/// The write's `authorize` and `observe`.
struct Hooks<'a> {
    plans: &'a Plans,
    request: &'a Request<'a>,
    revision: &'a Revision,
    canonical: &'a Canonical,
    diagnostics: &'a Diagnostics,
    failure: Option<Thrown>,
}

impl Hooks<'_> {
    /// The route's `authorize`: the session again, the identity again, both unchanged.
    fn check(&self) -> Result<(), Thrown> {
        authorize_session(self.request, &self.plans.stubs).map_err(|error| {
            if error.code_is("plan_owner_unavailable") {
                Thrown::plan(404, "plan_owner_changed", Some("Session not found"))
            } else {
                error
            }
        })?;
        let (refreshed, revision) = resolve_from_request(self.request, self.plans)?;
        if revision.path != self.revision.path
            || jsv::json(&refreshed.source_identity) != jsv::json(&self.canonical.source_identity)
            || refreshed.content != self.canonical.content
        {
            return Err(owner_changed());
        }
        Ok(())
    }
}

fn owner_changed() -> Thrown {
    Thrown::plan(
        404,
        "plan_owner_changed",
        Some(if plant::on(Plant::OwnerChangedText) {
            "Session changed"
        } else {
            "Session not found"
        }),
    )
}

impl WriteHooks for Hooks<'_> {
    fn authorize(&mut self) -> Result<(), devryan_plans_store::Error> {
        match self.check() {
            Ok(()) => Ok(()),
            Err(error) => {
                self.failure = Some(error);
                Err(devryan_plans_store::Error::plan(500, AUTHORIZE_FAILED, AUTHORIZE_FAILED))
            }
        }
    }

    fn observe(&mut self, mark: &Mark) {
        self.diagnostics.observe(mark.stage, Some(mark.wait_ms), mark.hold_ms);
    }
}

impl Plans {
    pub fn new(data_root: &str, stubs: Stubs) -> Plans {
        Plans {
            data_root: data_root.to_owned(),
            stubs,
        }
    }

    /// One request.
    pub fn handle(&self, exchange: &Exchange, body: Result<Body<JsonValue>, body::Refusal>, envelope: Result<(), String>, ticket: &Ticket) -> Response {
        // The plans path takes no place in the order of writes: its lock is the storage core's (the harness has no
        // concurrent plans scenario).
        ticket.release();
        let Exchange { method, target, headers } = *exchange;
        let path = pathname(target);
        let decoded = match body {
            Ok(decoded) => decoded,
            Err(refusal) => return page(method, refusal.status, &refusal.message),
        };
        if let Err(message) = envelope {
            return answer::json(method, headers, 400, answer::error_body(&message));
        }
        let not_found = || page(method, 404, &format!("Cannot {method} {path}"));
        let Some((session, source)) = route_params(path) else { return not_found() };
        if !matches!(method, "GET" | "HEAD" | "POST" | "PUT") {
            return not_found();
        }
        let (Some(session), Some(source)) = (decode_uri_component(session), decode_uri_component(source)) else {
            return page(method, 400, "Bad Request");
        };
        let query = target.split_once('?').map_or("", |(_, query)| query);
        let request = Request {
            method,
            session,
            source,
            query: query_value(query),
            body: request_body(decoded),
        };
        match method {
            "POST" | "PUT" => self.write(&request, headers),
            _ => self.read(&request, headers),
        }
    }

    /// `app.get(...)`.
    fn read(&self, request: &Request<'_>, headers: &Headers) -> Response {
        let outcome = (|| -> Result<Value, Thrown> {
            authorize_session(request, &self.stubs)?;
            let (canonical, revision) = resolve_from_request(request, self)?;
            authorize_session(request, &self.stubs)?;
            let read = devryan_plans_store::read_plan_revision(&revision, &PlannedFs).map_err(Thrown::from)?;
            Ok(object(vec![
                ("path", self.path_value(&read.path)),
                ("content", Value::String(read.content)),
                ("version", s(&read.version)),
                ("sourceIdentity", canonical.source_identity),
            ]))
        })();
        match outcome {
            Ok(value) => answer::json(request.method, headers, 200, jsv::json(&value)),
            Err(error) => {
                let fallback = if plant::on(Plant::GetFallbackText) {
                    "Failed to save plan revision"
                } else {
                    "Failed to read plan revision"
                };
                send_route_error(request.method, headers, &error, fallback)
            }
        }
    }

    fn path_value(&self, path: &JsStr) -> Value {
        if plant::on(Plant::PathRelative) {
            let prefix = JsStr::from(format!("{}/", self.data_root));
            if let Some(rest) = path.units().strip_prefix(prefix.units()) {
                return Value::String(JsStr::from_units(rest.to_vec()));
            }
        }
        Value::String(path.clone())
    }

    /// `app.post(...)` and `app.put(...)`.
    fn write(&self, request: &Request<'_>, headers: &Headers) -> Response {
        let started = Instant::now();
        let trigger = get(&request.body, "trigger");
        let known = ["completion", "retry", "hydration", "edit"].iter().any(|name| jsv::is(trigger, name));
        let diagnostics = Diagnostics {
            session: request.session.clone(),
            request_id: devryan_route_common::fsjs::random_uuid(),
            source: request.source.clone(),
            trigger: if known && !plant::on(Plant::TriggerIgnored) {
                trigger.clone()
            } else {
                s("unknown")
            },
            started,
        };
        let create = request.method == "POST";
        let outcome = (|| -> Result<Value, Thrown> {
            if !plant::on(Plant::StagesReordered) {
                diagnostics.record("received", Value::Undefined, Value::Undefined, None, None, false);
            }
            authorize_session(request, &self.stubs)?;
            diagnostics.record("authorized", Value::Undefined, Value::Undefined, None, None, false);
            if plant::on(Plant::StagesReordered) {
                diagnostics.record("received", Value::Undefined, Value::Undefined, None, None, false);
            }
            let (canonical, revision) = resolve_from_request(request, self)?;
            diagnostics.record("source_validated", Value::Undefined, Value::Undefined, None, None, false);
            let text = if create {
                Input::String(canonical.content.clone())
            } else {
                input_of(get(&request.body, "markdown"))
            };
            let write = WriteRequest {
                text,
                expected_version: input_of(get(&request.body, "expectedVersion")),
                create,
            };
            let mut hooks = Hooks {
                plans: self,
                request,
                revision: &revision,
                canonical: &canonical,
                diagnostics: &diagnostics,
                failure: None,
            };
            let written = devryan_plans_store::write_plan_revision(&revision, &write, &PlannedFs, &mut SystemEnv, &mut hooks);
            let failure = hooks.failure.take();
            let mut result = match written {
                Ok(result) => result,
                Err(error) if error.code == AUTHORIZE_FAILED => return Err(failure.unwrap_or_else(|| Thrown::from(error))),
                Err(error) => return Err(Thrown::from(error)),
            };
            diagnostics.record("saved", Value::Undefined, s(&result.version), None, None, false);
            let created = result.kind == WriteKind::Created;
            let publish = (!create || created || plant::on(Plant::EventOnExisting)) && !plant::on(Plant::EventDropped);
            if publish {
                let directory = get(&request.body, "directory").clone();
                let event = object(vec![
                    ("type", s("session.plan.updated")),
                    (
                        "properties",
                        object(vec![
                            ("sessionID", Value::String(request.session.clone())),
                            ("sourceMessageID", Value::String(request.source.clone())),
                            ("directory", directory.clone()),
                            ("sessionCreated", get(&request.body, "sessionCreated").clone()),
                            ("sessionSlug", get(&request.body, "sessionSlug").clone()),
                            ("version", s(&result.version)),
                        ]),
                    ),
                ]);
                server::publish(
                    "event",
                    &jsv::json(&object(vec![("event", event), ("options", object(vec![("directory", directory)]))])),
                );
            }
            // `method === 'put' ? req.body.markdown : canonical.content`.
            let mut content = if create || plant::on(Plant::PutEchoesCanonical) {
                Value::String(canonical.content.clone())
            } else {
                get(&request.body, "markdown").clone()
            };
            if create && !created {
                match devryan_plans_store::read_plan_revision(&revision, &PlannedFs) {
                    Ok(saved) => {
                        content = Value::String(saved.content);
                        result.version = saved.version;
                    }
                    Err(_) => content = Value::Undefined,
                }
            }
            let mut members = vec![("path", self.path_value(&result.path))];
            match result.kind {
                WriteKind::Created => members.push(("created", Value::Bool(true))),
                WriteKind::Existing => members.push(("created", Value::Bool(false))),
                WriteKind::Saved => members.push(("saved", Value::Bool(true))),
            }
            members.push(("version", s(&result.version)));
            members.push(("sourceIdentity", canonical.source_identity.clone()));
            members.push(("content", content));
            Ok(object(members))
        })();
        match outcome {
            Ok(value) => answer::json(request.method, headers, 200, jsv::json(&value)),
            Err(error) => {
                let code = if plant::on(Plant::RefusedCodeDropped) {
                    Value::Undefined
                } else {
                    error.get("code")
                };
                diagnostics.record("refused", code, error.get("version"), None, None, false);
                send_route_error(request.method, headers, &error, "Failed to save plan revision")
            }
        }
    }
}

// ------------------------------------------------------------------ the file system the store is handed

/// `fs.promises` as the route hands it to the storage core: the machine's (the ledger's port), with the storage
/// plants applied (a build without the plants feature has them all off).
pub struct PlannedFs;

fn is_lock(path: &str) -> bool {
    path.ends_with(".md.lock")
}

/// `<plan>.md.<UUID>.tmp`.
fn is_temporary(path: &str) -> bool {
    path.ends_with(".tmp") && path.contains(".md.")
}

/// Where a planted path goes: the lock outside the plans folder, the temporary without its UUID.
fn planted(path: &str) -> String {
    if is_lock(path) && plant::on(Plant::LockSkipped) {
        let digest = devryan_plans_store::sha256::hex(&devryan_plans_store::sha256::digest(path.as_bytes()));
        return format!(
            "{}/devryan-route-plans-lock-{digest}",
            std::env::temp_dir().to_string_lossy().trim_end_matches('/')
        );
    }
    if is_temporary(path)
        && plant::on(Plant::TemporaryMisnamed)
        && let Some(at) = path.find(".md.")
    {
        return format!("{}.md.tmp", &path[..at]);
    }
    path.to_owned()
}

impl AtomicFs for PlannedFs {
    fn mkdir_recursive(&self, path: &str, mode: u32) -> nodefs::Result<()> {
        RealPlanFs.mkdir_recursive(path, mode)
    }
    fn readdir(&self, path: &str) -> nodefs::Result<Vec<DirEntry>> {
        RealPlanFs.readdir(path)
    }
    fn stat(&self, path: &str) -> nodefs::Result<Stat> {
        RealPlanFs.stat(&planted(path))
    }
    fn rm_force(&self, path: &str) -> nodefs::Result<()> {
        RealPlanFs.rm_force(&planted(path))
    }
    fn open(&self, path: &str, flags: OpenFlags, mode: u32) -> nodefs::Result<Box<dyn FileHandle + '_>> {
        let mode = if is_temporary(path) && plant::on(Plant::PlanMode644) { 0o644 } else { mode };
        RealPlanFs.open(&planted(path), flags, mode)
    }
    fn rename(&self, from: &str, to: &str) -> nodefs::Result<()> {
        RealPlanFs.rename(&planted(from), &planted(to))
    }
    fn chmod(&self, path: &str, mode: u32) -> nodefs::Result<()> {
        RealPlanFs.chmod(&planted(path), mode)
    }
    fn link(&self, from: &str, to: &str) -> nodefs::Result<()> {
        RealPlanFs.link(&planted(from), &planted(to))
    }
    fn unlink(&self, path: &str) -> nodefs::Result<()> {
        if is_lock(path) && plant::on(Plant::LockLeft) {
            return Ok(());
        }
        RealPlanFs.unlink(&planted(path))
    }
    fn read_file_utf8(&self, path: &str) -> nodefs::Result<JsStr> {
        RealPlanFs.read_file_utf8(&planted(path))
    }
}

impl PlanFs for PlannedFs {
    fn realpath(&self, path: &str) -> nodefs::Result<String> {
        RealPlanFs.realpath(path)
    }
    fn lstat(&self, path: &str) -> nodefs::Result<Stat> {
        RealPlanFs.lstat(path)
    }
    fn mkdir(&self, path: &str) -> nodefs::Result<()> {
        if plant::on(Plant::MkdirMode700) {
            return nodefs::mkdir(path, 0o700);
        }
        RealPlanFs.mkdir(path)
    }
    fn open_flags(&self, path: &str, flags: i32) -> nodefs::Result<Box<dyn ReadHandle + '_>> {
        RealPlanFs.open_flags(path, flags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_and_queries() {
        assert_eq!(route_params("/api/session/ses_1/plan-revisions/msg_a1"), Some(("ses_1", "msg_a1")));
        assert_eq!(route_params("/API/SESSION/ses_1/PLAN-REVISIONS/msg_a1/"), Some(("ses_1", "msg_a1")));
        assert_eq!(route_params("//api/session/ses_1/plan-revisions/msg_a1"), None);
        assert_eq!(route_params("/api/s%65ssion/ses_1/plan-revisions/msg_a1"), None);
        assert_eq!(decode_uri_component("ses%5Fplan1"), Some(JsStr::from("ses_plan1")));
        assert_eq!(decode_uri_component("ses%ZZ"), None);
        assert_eq!(decode_uri_component("%FF"), None);
        let query = query_value("directory=%2Fa+b&x=1&x=2&bad=%ZZ");
        assert!(jsv::is(get(&query, "directory"), "/a b"));
        assert!(matches!(get(&query, "x"), Value::Array(items) if items.len() == 2));
        assert!(jsv::is(get(&query, "bad"), "%ZZ"));
    }
}
