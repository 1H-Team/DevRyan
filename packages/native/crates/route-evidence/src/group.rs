//! The group's five routes as lib/evidence/routes.js registers them (Express 5, path-to-regexp 8: any letter case, an
//! optional trailing slash, a parameter one raw segment, `decodeURIComponent`-decoded; HEAD taken by GET):
//!
//! - `GET /api/evidence/project`: `requireDirectory(req)` (the query's `directory` when it is a string, else the
//!   body's, trimmed; 400 when empty), the project (src/project.rs) and its `evidenceCheckpoints`, answered as
//!   `{ enabled, projectID, directory }`;
//! - `PUT /api/evidence/project`: the same with `enabled: req.body?.enabled === true` written;
//! - `DELETE /api/evidence/project`: the ledger's `clearProject(primary repository)`, answered as `{ removed }`;
//! - `GET /api/evidence/turns/:sessionID`: the ledger's records of the session (and of `directory` and
//!   `userMessageID` when the query gives them), in their public form;
//! - `GET /api/evidence/checkpoints/:checkpointID/diff`: evidence-runtime.js `getDiff(checkpointID, file)`.
//!
//! A failure is `sendError(res, error, fallback)` (src/thrown.rs). The ledger is loaded, reconciled (no session
//! runtime: every capturing record stays active, nothing changes) and pruned when the group starts, before the
//! ready line, as `harnessRuntime.initialize()` runs before the registrar. A request waits for its turn (its
//! ticket) when it starts and gives it back when it has answered: the requests run one at a time, in order.

use std::sync::Mutex;

use devryan_js_layer::js::{JsObject, JsStr, Value};
use devryan_route_common::answer;
use devryan_route_common::body::{self, Body, Plan};
use devryan_route_common::http::{Headers, Response, pathname};
use devryan_route_common::order::Ticket;
use devryan_route_common::qs::Q;
use devryan_route_common::server::Exchange;
use devryan_route_plans::jsv::{self, get};
use devryan_route_plans::routes::JsonValue;
use devryan_route_pwa_static::group::{parse_query, query_value};
use devryan_route_pwa_static::pathjs::units;

use crate::git::{self, Commits};
use crate::ledger::Ledger;
use crate::numstat;
use crate::plant::{self, Plant};
use crate::project::{Config, Projects};
use crate::thrown::Thrown;

const MIB: usize = 1024 * 1024;

/// How the request's body is read: the shared parsers' plan.
pub fn plan(_method: &str, headers: &Headers, path: &str) -> Plan {
    body::plan(headers, path)
}

/// Which route a path is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Project,
    Turns,
    Diff,
}

/// The route of a path and its raw parameter.
fn route(path: &str) -> Option<(Route, &str)> {
    let path = if plant::on(Plant::StrictTrailingSlash) {
        path
    } else {
        path.strip_suffix('/').unwrap_or(path)
    };
    let same = |segment: &str, text: &str| {
        if plant::on(Plant::CaseSensitiveRoute) {
            segment == text
        } else {
            segment.eq_ignore_ascii_case(text)
        }
    };
    let segments: Vec<&str> = path.split('/').collect();
    let found = match segments.as_slice() {
        [empty, api, evidence, project] if empty.is_empty() && same(api, "api") && same(evidence, "evidence") && same(project, "project") => {
            (Route::Project, "")
        }
        [empty, api, evidence, turns, id] if empty.is_empty() && same(api, "api") && same(evidence, "evidence") && same(turns, "turns") && !id.is_empty() => {
            (Route::Turns, *id)
        }
        [empty, api, evidence, checkpoints, id, diff]
            if empty.is_empty()
                && same(api, "api")
                && same(evidence, "evidence")
                && same(checkpoints, "checkpoints")
                && same(diff, "diff")
                && !id.is_empty() =>
        {
            (Route::Diff, *id)
        }
        _ => return None,
    };
    Some(found)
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

/// `typeof value === 'string' ? value.trim() : undefined`.
fn trimmed(value: &Value) -> Option<JsStr> {
    match value {
        Value::String(text) => Some(JsStr::from_units(devryan_config_text::js::trim(text.units()).to_vec())),
        _ => None,
    }
}

/// `requireDirectory(req)`.
fn require_directory(query: &Value, body: &Value) -> Result<JsStr, Thrown> {
    let value = trimmed(query)
        .or_else(|| {
            if plant::on(Plant::BodyDirectoryIgnored) {
                None
            } else {
                trimmed(get(body, "directory"))
            }
        })
        .unwrap_or_default();
    if value.is_empty() {
        return Err(Thrown::plain("directory is required").with_status(400));
    }
    Ok(value)
}

/// `sendError(res, error, fallback)`.
fn send_error(method: &str, headers: &Headers, error: &Thrown, fallback: &str) -> Response {
    answer::json(method, headers, error.status(), jsv::json(&error.body(fallback)))
}

fn ok(method: &str, headers: &Headers, value: &Value) -> Response {
    answer::json(method, headers, 200, jsv::json(value))
}

/// The group on its data root.
pub struct Evidence {
    ledger: Mutex<Ledger>,
    projects: Projects,
    config: Config,
}

impl Evidence {
    /// The group with the ledger loaded and pruned; `Err`: the start fails, as `harnessRuntime.initialize()` would.
    pub fn new(data_root: &str) -> Result<Self, String> {
        let home = std::env::var("HOME").unwrap_or_default();
        let config = Config {
            projects_dir: devryan_route_common::fsjs::join(&crate::project::config_root(&home), "projects"),
        };
        let records = [data_root, "harness", "evidence", "records"].join("/");
        let mut ledger = Ledger::load(records)?;
        ledger
            .prune(devryan_route_common::fsjs::now_ms())
            .map_err(|error| String::from_utf16_lossy(error.message.units()))?;
        Ok(Evidence {
            ledger: Mutex::new(ledger),
            projects: Projects::default(),
            config,
        })
    }

    pub fn handle(&self, exchange: &Exchange, body: Result<Body<JsonValue>, body::Refusal>, envelope: Result<(), String>, ticket: &Ticket) -> Response {
        ticket.wait();
        let response = self.route(exchange, body, envelope);
        ticket.release();
        response
    }

    fn route(&self, exchange: &Exchange, body: Result<Body<JsonValue>, body::Refusal>, envelope: Result<(), String>) -> Response {
        let Exchange { method, target, headers } = *exchange;
        let path = pathname(target);
        let decoded = match body {
            Ok(decoded) => decoded,
            Err(refusal) => return answer::page(method, refusal.status, &refusal.message),
        };
        if let Err(message) = envelope {
            return answer::json(method, headers, 400, answer::error_body(&message));
        }
        let matched = route(path).filter(|(route, _)| match route {
            Route::Project => matches!(method, "GET" | "HEAD" | "PUT" | "DELETE"),
            Route::Turns | Route::Diff => matches!(method, "GET" | "HEAD"),
        });
        let Some((route, raw)) = matched else {
            return answer::page(method, 404, &format!("Cannot {method} {path}"));
        };
        let parameter = if plant::on(Plant::ParamUndecoded) {
            Some(units(raw))
        } else {
            devryan_config_text::js::decode_uri_component(&units(raw)).ok()
        };
        let Some(parameter) = parameter else {
            return answer::page(method, 400, "Bad Request");
        };
        let search: Vec<u16> = target.find('?').map(|at| units(&target[at + 1..])).unwrap_or_default();
        let query = parse_query(&search);
        let body = request_body(decoded);
        match (route, method) {
            (Route::Project, "GET" | "HEAD") => self.get_project(method, headers, &query_value(&query, "directory"), &body),
            (Route::Project, "PUT") => self.put_project(method, headers, &query_value(&query, "directory"), &body),
            (Route::Project, _) => self.delete_project(method, headers, &query_value(&query, "directory"), &body),
            (Route::Turns, _) => self.turns(
                method,
                headers,
                JsStr::from_units(parameter),
                &query_value(&query, "directory"),
                &query_value(&query, "userMessageID"),
            ),
            (Route::Diff, _) => {
                let file = match query_value(&query, "file") {
                    Value::String(ref file) => file.clone(),
                    _ => JsStr::new(),
                };
                match self.diff(&parameter, &file) {
                    Ok(value) => ok(method, headers, &value),
                    Err(error) => send_error(method, headers, &error, "Failed to read turn evidence"),
                }
            }
        }
    }

    /// `{ ...setting, projectID, directory }`.
    fn setting(setting: Value, project: &crate::project::Project) -> Value {
        let mut out = devryan_route_pwa_static::jsx::spread(&setting);
        out.set("projectID", Value::String(JsStr::from(project.id.as_str())));
        out.set("directory", Value::String(JsStr::from_units(project.primary.clone())));
        Value::Object(out)
    }

    fn get_project(&self, method: &str, headers: &Headers, query: &Value, body: &Value) -> Response {
        let answered = (|| {
            let directory = require_directory(query, body)?;
            let project = self.projects.resolve(directory.units())?;
            Ok(Self::setting(self.config.get(&project.id)?, &project))
        })();
        match answered {
            Ok(value) => ok(method, headers, &value),
            Err(error) => send_error(method, headers, &error, "Failed to read evidence settings"),
        }
    }

    fn put_project(&self, method: &str, headers: &Headers, query: &Value, body: &Value) -> Response {
        let answered = (|| {
            let directory = require_directory(query, body)?;
            let enabled = match get(body, "enabled") {
                Value::Bool(enabled) => *enabled,
                other => plant::on(Plant::EnabledTruthy) && jsv::truthy(other),
            };
            let project = self.projects.resolve(directory.units())?;
            Ok(Self::setting(self.config.set(&project.id, enabled)?, &project))
        })();
        match answered {
            Ok(value) => ok(method, headers, &value),
            Err(error) => send_error(method, headers, &error, "Failed to update evidence settings"),
        }
    }

    fn delete_project(&self, method: &str, headers: &Headers, query: &Value, body: &Value) -> Response {
        let answered = (|| {
            let directory = require_directory(query, body)?;
            let project = self.projects.resolve(directory.units())?;
            let mut ledger = self.ledger.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            ledger.clear_project(&project.primary)
        })();
        match answered {
            Ok(removed) => ok(method, headers, &jsv::object(vec![("removed", Value::Number(removed as f64))])),
            Err(error) => send_error(method, headers, &error, "Failed to clear project evidence"),
        }
    }

    fn turns(&self, method: &str, headers: &Headers, session: JsStr, directory: &Value, user_message: &Value) -> Response {
        let directory = trimmed(directory);
        let user_message = trimmed(user_message);
        let ledger = self.ledger.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let body = ledger.list_by_session_json(&session, directory.as_ref(), user_message.as_ref());
        answer::json(method, headers, 200, body)
    }

    /// evidence-runtime.js `getDiff(checkpointID, file)`.
    fn diff(&self, checkpoint: &[u16], file: &JsStr) -> Result<Value, Thrown> {
        let id = JsStr::from_units(devryan_config_text::js::trim(checkpoint).to_vec());
        let record = {
            let ledger = self.ledger.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            ledger.records.get(&id).cloned()
        };
        let Some(record) = record else {
            return Err(Thrown::coded("Evidence checkpoint not found", "EVIDENCE_CHECKPOINT_NOT_FOUND").with_status(404));
        };
        let before = get(get(&record, "before"), "commit");
        let after = get(get(&record, "after"), "commit");
        if !jsv::truthy(before) || !jsv::truthy(after) {
            let gap = get(&record, "gapReason");
            let message = if jsv::truthy(gap) && !plant::on(Plant::GapReasonDropped) {
                gap.to_js_string()
            } else {
                JsStr::from("Evidence checkpoint is incomplete")
            };
            return Err(Thrown::coded(message, "EVIDENCE_CHECKPOINT_INCOMPLETE").with_status(409));
        }
        let commits = Commits {
            directory: get(&record, "directory"),
            before,
            after,
        };
        let files = numstat::parse(&git::diff_summary(&commits)?);
        let head = |out: &mut JsObject| {
            out.set("checkpointID", get(&record, "checkpointID").clone());
            let contended = get(&record, "contended");
            if !matches!(contended, Value::Undefined) {
                out.set("contended", contended.clone());
            }
        };
        let wanted = devryan_config_text::js::trim(file.units()).to_vec();
        let mut out = JsObject::new();
        head(&mut out);
        if wanted.is_empty() {
            out.set("files", Value::Array(files.iter().map(|entry| Value::Object(entry.value())).collect()));
            return Ok(Value::Object(out));
        }
        let Some(entry) = files.iter().find(|entry| entry.path == wanted) else {
            return Err(Thrown::coded("File is not part of this evidence checkpoint", "EVIDENCE_FILE_NOT_FOUND").with_status(404));
        };
        let old_path = entry
            .old_path
            .as_ref()
            .map_or(Value::Undefined, |old| Value::String(JsStr::from_units(old.clone())));
        let metadata = git::file_metadata(&commits, &wanted, &old_path)?;
        let largest = metadata.before_size.unwrap_or(0.0).max(metadata.after_size.unwrap_or(0.0));
        let limit = if plant::on(Plant::PatchLimitInclusive) {
            MIB as f64 - 1.0
        } else {
            MIB as f64
        };
        let described = |out: &mut JsObject| {
            let mut described = entry.value();
            described.set("kind", Value::string("metadata"));
            described.set("size", Value::Number(metadata.size));
            described.set("sha256", Value::String(JsStr::from(metadata.sha256.as_str())));
            out.set("file", Value::Object(described));
        };
        if (entry.binary && !plant::on(Plant::BinaryPatched)) || largest > limit {
            described(&mut out);
            return Ok(Value::Object(out));
        }
        let patch = git::diff_file(&commits, &wanted, &old_path)?;
        if devryan_config_text::js::to_utf8(&patch).len() > MIB {
            described(&mut out);
            return Ok(Value::Object(out));
        }
        let mut patched = entry.value();
        patched.set("kind", Value::string("patch"));
        patched.set("patch", Value::String(JsStr::from_units(patch)));
        out.set("file", Value::Object(patched));
        Ok(Value::Object(out))
    }
}
