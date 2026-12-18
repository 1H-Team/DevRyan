//! The v1 projection of what OpenCode 2 answers, as far as the plans path reads it
//! (lib/opencode/v2/projection and lib/opencode/opencode-client/envelope.js):
//!
//! - envelopes: `unwrapData`, `unwrapPage` (its two refusals), `unwrapList`;
//! - `toV1Session`: the fields the reader reads (`id`, `slug` (the id: no `session.created` cache on this
//!   path), `projectID`, `directory`, `time.created`, `time.archived` with the owned archive override,
//!   `revert`);
//! - `toV1CurrentProject` (`id`, `worktree`, `time`, `sandboxes` and the copied keys);
//! - `sessionMessageContext` and `projectMessagePage`: every row type (user with its text segments, files and
//!   agents; synthetic, folded or standing alone; skill; assistant with step parts, text, reasoning and tools;
//!   compaction pairs; shell; the switched rows' folds; dropped rows), the clamped times, the parent rule, the
//!   seeded users' refinement and the native-sequence turn ownership.
//!
//! Not reproduced (no check reads them; named in DOCUMENTATION.md): a tool part's input, output, title,
//! metadata and attachments beyond its `state.status` (and `error` text for shells), the v1 tool-name mapping,
//! a provider error's details, and the turn summaries (`info.summary.diffs` of user records, from tool file
//! metadata). They change only the size `JSON.stringify` gives the native sequence (the reader's 16 MiB bound).

use devryan_plans_store::path;

use crate::client::Thrown;
use crate::jsv::{self, JsObject, JsStr, Value, as_str, at, get, is, is_finite_number, is_nonempty_str, is_record, number, object, s};

/// envelope.js `unwrapData`: `{data}` → `data`; anything else as it is (`null` for nothing).
pub fn unwrap_data(body: &Value) -> Value {
    match body {
        Value::Undefined | Value::Null => Value::Null,
        Value::Object(object) => match object.get_str("data") {
            Some(data) => data.clone(),
            None => body.clone(),
        },
        _ => body.clone(),
    }
}

/// envelope.js `unwrapList` of a value already unwrapped.
pub fn unwrap_list(data: &Value) -> Vec<Value> {
    data.as_array().map(<[Value]>::to_vec).unwrap_or_default()
}

fn invalid_page(message: &str) -> Thrown {
    Thrown::error("Error", message)
        .with("code", s("opencode_invalid_response"))
        .with("statusCode", Value::Number(502.0))
}

/// envelope.js `unwrapPage`: the rows and the next cursor.
pub fn unwrap_page(body: &Value) -> Result<(Vec<Value>, Option<JsStr>), Thrown> {
    let cursor = get(body, "cursor");
    let Some(data) = get(body, "data").as_array().filter(|_| is_record(body)) else {
        return Err(invalid_page("Invalid OpenCode page envelope"));
    };
    if !jsv::is_nullish(cursor) && !is_record(cursor) {
        return Err(invalid_page("Invalid OpenCode page envelope"));
    }
    if let Value::Object(fields) = cursor
        && fields.values().any(|value| !jsv::is_nullish(value) && !is_nonempty_str(value))
    {
        return Err(invalid_page("Invalid OpenCode page cursor"));
    }
    let next = as_str(get(cursor, "next")).filter(|next| !next.is_empty()).cloned();
    Ok((data.to_vec(), next))
}

/// shared-runtime/lib/native-message-status.js `isNativeStatusMessage`.
pub fn is_native_status_message(row: &Value) -> bool {
    is_record(row)
        && is(get(row, "type"), "synthetic")
        && matches!(at(row, &["metadata", "devryan", "v"]), Value::Number(n) if *n == 1.0)
        && is(at(row, &["metadata", "devryan", "origin"]), "interview")
        && matches!(at(row, &["metadata", "devryan", "statusOnly"]), Value::Bool(true))
}

/// `isNativeTurnParent`.
pub fn is_native_turn_parent(row: &Value) -> bool {
    is_record(row)
        && (is(get(row, "type"), "user") || is(get(row, "type"), "compaction") || is(get(row, "type"), "synthetic") && !is_native_status_message(row))
}

fn finite_or(value: &Value, fallback: Value) -> Value {
    if is_finite_number(value) { value.clone() } else { fallback }
}

/// sessions.js `toV1Session`: the fields the plans path reads.
pub fn to_v1_session(info: &Value) -> Option<Value> {
    if !is_record(info) || !is_nonempty_str(get(info, "id")) {
        return None;
    }
    let time = get(info, "time");
    let created = finite_or(get(time, "created"), Value::Number(0.0));
    let id = get(info, "id").clone();
    let override_entry = at(info, &["metadata", "devryan", "archive"]);
    let owned = is_record(override_entry) && jsv::strict_eq(get(override_entry, "sessionID"), &id);
    let archived = match get(override_entry, "at") {
        Value::Null if owned => Value::Null,
        at if owned && is_finite_number(at) => at.clone(),
        _ => get(time, "archived").clone(),
    };
    let mut projected_time = vec![("created", created.clone()), ("updated", finite_or(get(time, "updated"), created))];
    if is_finite_number(&archived) {
        projected_time.push(("archived", archived));
    }
    let directory = at(info, &["location", "directory"]);
    let mut members = vec![
        ("id", id.clone()),
        ("slug", id),
        (
            "projectID",
            if as_str(get(info, "projectID")).is_some() {
                get(info, "projectID").clone()
            } else {
                s("")
            },
        ),
        ("directory", if is_nonempty_str(directory) { directory.clone() } else { s("") }),
        ("time", object(projected_time)),
    ];
    let revert = get(info, "revert");
    if is_record(revert) && is_nonempty_str(get(revert, "messageID")) {
        members.push(("revert", object(vec![("messageID", get(revert, "messageID").clone())])));
    }
    Some(object(members))
}

/// catalog.js `toV1CurrentProject(location, projects)`.
pub fn to_v1_current_project(location: &Value, projects: &[Value]) -> Value {
    let project = get(location, "project");
    if !is_record(location) || !is_record(project) || !is_nonempty_str(get(project, "id")) {
        return Value::Null;
    }
    let id = get(project, "id");
    if let Some(listed) = projects.iter().find(|entry| jsv::strict_eq(get(entry, "id"), id)) {
        return to_v1_project(listed);
    }
    to_v1_project(&object(vec![
        ("id", id.clone()),
        ("canonical", get(project, "canonical").clone()),
        ("time", object(vec![("created", Value::Number(0.0)), ("updated", Value::Number(0.0))])),
        ("sandboxes", Value::Array(Vec::new())),
    ]))
}

fn to_v1_project(project: &Value) -> Value {
    if !is_record(project) || !is_nonempty_str(get(project, "id")) || !is_nonempty_str(get(project, "canonical")) {
        return Value::Null;
    }
    let time = get(project, "time");
    let sandboxes = get(project, "sandboxes")
        .as_array()
        .map(|items| items.iter().filter(|item| as_str(item).is_some()).cloned().collect())
        .unwrap_or_default();
    let mut members = vec![
        ("id", get(project, "id").clone()),
        ("worktree", get(project, "canonical").clone()),
        (
            "time",
            object(vec![
                ("created", finite_or(get(time, "created"), Value::Number(0.0))),
                ("updated", finite_or(get(time, "updated"), Value::Number(0.0))),
            ]),
        ),
        ("sandboxes", Value::Array(sandboxes)),
    ];
    for key in ["vcs", "name", "icon", "commands"] {
        if !matches!(get(project, key), Value::Undefined) {
            members.push((key, get(project, key).clone()));
        }
    }
    object(members)
}

/// A page's context (`MessagePageContext`).
#[derive(Clone, Debug)]
pub struct Context {
    pub session: JsStr,
    pub directory: JsStr,
    pub cwd: JsStr,
    pub agent: Option<Value>,
    pub model: Option<Value>,
}

impl Context {
    /// `{ sessionID }` alone.
    pub fn bare(session: &JsStr) -> Context {
        Context {
            session: session.clone(),
            directory: JsStr::new(),
            cwd: JsStr::new(),
            agent: None,
            model: None,
        }
    }
}

/// messages.js `toV1PathInfo(directory, subpath)`: (cwd, root).
fn path_info(directory: &Value, subpath: &Value) -> (JsStr, JsStr) {
    let cwd = as_str(directory).cloned().unwrap_or_default();
    let mut root = cwd.clone();
    if let (false, Some(sub)) = (
        cwd.is_empty(),
        as_str(subpath).filter(|sub| !sub.is_empty() && sub.units().first() != Some(&u16::from(b'/'))),
    ) {
        let sub_text = jsv::text(sub);
        let cwd_text = jsv::text(&cwd);
        let segments: Vec<&str> = sub_text.split('/').filter(|segment| !segment.is_empty() && *segment != ".").collect();
        if !segments.is_empty() && !segments.contains(&"..") {
            let mut candidate = cwd_text.clone();
            for _ in &segments {
                candidate = path::dirname(&candidate);
            }
            if path::normalize(&path::join(&[&candidate, &sub_text])) == path::normalize(&cwd_text) {
                root = JsStr::from(candidate.as_str());
            }
        }
    }
    (cwd, root)
}

/// messages.js `toV2ModelRef`.
fn model_ref(model: &Value) -> Option<Value> {
    if !is_record(model) || as_str(get(model, "id")).is_none() || as_str(get(model, "providerID")).is_none() {
        return None;
    }
    let mut members = vec![("id", get(model, "id").clone()), ("providerID", get(model, "providerID").clone())];
    if as_str(get(model, "variant")).is_some() {
        members.push(("variant", get(model, "variant").clone()));
    }
    Some(object(members))
}

/// sessions.js `sessionMessageContext(info)`.
pub fn session_message_context(info: &Value) -> Option<Context> {
    if !is_record(info) || !is_nonempty_str(get(info, "id")) {
        return None;
    }
    let directory = at(info, &["location", "directory"]);
    let directory = if is_nonempty_str(directory) { directory.clone() } else { Value::Undefined };
    let (cwd, root) = path_info(&directory, get(info, "subpath"));
    Some(Context {
        session: as_str(get(info, "id")).cloned().unwrap_or_default(),
        directory: root,
        cwd,
        agent: is_nonempty_str(get(info, "agent")).then(|| get(info, "agent").clone()),
        model: model_ref(get(info, "model")),
    })
}

/// ids.js `clampIncreasingTime(created, previous)`.
fn clamp_time(created: &Value, previous: Option<f64>) -> Option<f64> {
    let created = number(created).filter(|n| n.is_finite());
    match (previous, created) {
        (None, created) => created,
        (Some(previous), None) => Some(previous + 1.0),
        (Some(previous), Some(created)) => Some(if created > previous { created } else { previous + 1.0 }),
    }
}

fn opt_number(value: Option<f64>) -> Value {
    value.map_or(Value::Undefined, Value::Number)
}

fn tokens(tokens: &Value) -> Value {
    let cache = get(tokens, "cache");
    let n = |value: &Value| number(value).filter(|n| n.is_finite()).unwrap_or(0.0);
    let (input, output, reasoning, read, write) = (
        n(get(tokens, "input")),
        n(get(tokens, "output")),
        n(get(tokens, "reasoning")),
        n(get(cache, "read")),
        n(get(cache, "write")),
    );
    object(vec![
        ("total", Value::Number(input + output + reasoning + read + write)),
        ("input", Value::Number(input)),
        ("output", Value::Number(output)),
        ("reasoning", Value::Number(reasoning)),
        ("cache", object(vec![("read", Value::Number(read)), ("write", Value::Number(write))])),
    ])
}

/// messages.js `readDevryanPromptSelection(metadata)`: (agent, providerID, modelID, variant (present?), planMode).
struct Selection {
    agent: Option<Value>,
    provider: Option<Value>,
    model: Option<Value>,
    variant: Option<Value>,
    plan_mode: bool,
}

fn prompt_selection(metadata: &Value) -> Option<Selection> {
    let devryan = get(metadata, "devryan");
    if !is_record(metadata) || !is_record(devryan) || !matches!(get(devryan, "v"), Value::Number(n) if *n == 1.0) {
        return None;
    }
    let nonempty = |key: &str| is_nonempty_str(get(devryan, key)).then(|| get(devryan, key).clone());
    let variant = get(devryan, "variant");
    Some(Selection {
        agent: nonempty("agent"),
        provider: nonempty("providerID"),
        model: nonempty("modelID"),
        variant: (as_str(variant).is_some() || matches!(variant, Value::Null)).then(|| variant.clone()),
        plan_mode: matches!(get(devryan, "planMode"), Value::Bool(true)),
    })
}

/// messages.js `toV1UserMetadata`.
fn user_metadata(metadata: &Value) -> Value {
    let Value::Object(fields) = metadata else { return object(Vec::new()) };
    let mut rest = JsObject::new();
    for (key, value) in fields.iter() {
        if !jsv::same(&key, "devryan") {
            rest.insert(key, value.clone());
        }
    }
    if prompt_selection(metadata).is_some_and(|selection| selection.plan_mode) {
        rest.set("devryanPlanMode", Value::Bool(true));
    }
    Value::Object(rest)
}

/// messages.js `toV1UserModel(selection, fallback)`.
fn user_model(selection: Option<&Selection>, fallback: Option<&Value>) -> Value {
    let fallback = fallback.unwrap_or(jsv::undefined());
    let provider = selection
        .and_then(|selection| selection.provider.clone())
        .or_else(|| as_str(get(fallback, "providerID")).map(|_| get(fallback, "providerID").clone()))
        .unwrap_or_else(|| s(""));
    let model = selection
        .and_then(|selection| selection.model.clone())
        .or_else(|| as_str(get(fallback, "id")).map(|_| get(fallback, "id").clone()))
        .unwrap_or_else(|| s(""));
    let mut members = vec![("providerID", provider), ("modelID", model)];
    match selection {
        Some(Selection { variant: Some(variant), .. }) => members.push(("variant", if matches!(variant, Value::Null) { s("") } else { variant.clone() })),
        _ if selection.is_none_or(|selection| selection.model.is_none()) && as_str(get(fallback, "variant")).is_some() => {
            members.push(("variant", get(fallback, "variant").clone()))
        }
        _ => {}
    }
    object(members)
}

fn text_part(id: String, session: &JsStr, message: &Value, text: Value, synthetic: bool) -> JsObject {
    let mut part = JsObject::new();
    part.set("id", s(&id));
    part.set("sessionID", Value::String(session.clone()));
    part.set("messageID", message.clone());
    part.set("type", s("text"));
    part.set("text", text);
    if synthetic {
        part.set("synthetic", Value::Bool(true));
    }
    part
}

fn id_text(value: &Value) -> String {
    match value {
        Value::String(text) => jsv::text(text),
        other => jsv::text(&other.to_js_string()),
    }
}

/// ids.js `readDevryanPartDescriptors` then `userTextSegments`: (id, kind, text).
fn user_text_segments(message_id: &str, text: &Value, metadata: &Value) -> Vec<(String, String, JsStr)> {
    let value = as_str(text).cloned().unwrap_or_default();
    let descriptors = (|| {
        let devryan = get(metadata, "devryan");
        let parts = get(devryan, "parts").as_array()?;
        if !is_record(metadata) || !is_record(devryan) || !matches!(get(devryan, "v"), Value::Number(n) if *n == 1.0) {
            return None;
        }
        let mut seen: Vec<JsStr> = Vec::new();
        let mut out = Vec::new();
        for entry in parts {
            let kind = as_str(get(entry, "kind")).map(jsv::text)?;
            let length = get(entry, "length");
            if !is_record(entry) || !["text", "synthetic", "attachment"].contains(&kind.as_str()) || !jsv::is_safe_integer(length) || number(length)? < 0.0 {
                return None;
            }
            let id = match get(entry, "id") {
                Value::Undefined => None,
                Value::String(id) if !id.is_empty() && !seen.contains(id) => {
                    seen.push(id.clone());
                    Some(jsv::text(id))
                }
                _ => return None,
            };
            out.push((kind, number(length)? as usize, id));
        }
        Some(out)
    })();
    let total: Option<usize> = descriptors.as_ref().map(|list| list.iter().map(|(_, length, _)| length).sum());
    match descriptors {
        Some(list) if !list.is_empty() && total == Some(value.len()) => {
            let mut segments = Vec::new();
            let mut offset = 0;
            for (index, (kind, length, id)) in list.into_iter().enumerate() {
                let end = offset + length;
                if length > 0 {
                    segments.push((
                        id.unwrap_or_else(|| format!("{message_id}:text:{index}")),
                        kind,
                        JsStr::from_units(value.units()[offset..end].to_vec()),
                    ));
                }
                offset = end;
            }
            segments
        }
        _ if value.is_empty() => Vec::new(),
        _ => vec![(format!("{message_id}:text:0"), "text".to_owned(), value)],
    }
}

/// messages.js `toV1UserParts(message, sessionID)`.
fn user_parts(message: &Value, session: &JsStr) -> Vec<Value> {
    let message_id = id_text(get(message, "id"));
    let id_value = s(&message_id);
    let mut parts: Vec<Value> = user_text_segments(&message_id, get(message, "text"), get(message, "metadata"))
        .into_iter()
        .map(|(id, kind, text)| Value::Object(text_part(id, session, &id_value, Value::String(text), kind != "text")))
        .collect();
    for (index, file) in get(message, "files").as_array().unwrap_or(&[]).iter().enumerate() {
        let Some(data) = as_str(get(file, "data")).filter(|_| is_record(file)) else {
            continue;
        };
        let mime = as_str(get(file, "mime")).map_or_else(|| "application/octet-stream".to_owned(), jsv::text);
        let mut url = JsStr::from(format!("data:{mime};base64,"));
        url.push_units(data.units());
        let mut members = vec![
            ("id", s(&format!("{message_id}:file:{index}"))),
            ("sessionID", Value::String(session.clone())),
            ("messageID", id_value.clone()),
            ("type", s("file")),
            ("mime", s(&mime)),
            ("url", Value::String(url)),
        ];
        if is_nonempty_str(get(file, "name")) {
            members.push(("filename", get(file, "name").clone()));
        }
        parts.push(object(members));
    }
    for (index, agent) in get(message, "agents").as_array().unwrap_or(&[]).iter().enumerate() {
        if !is_record(agent) || as_str(get(agent, "name")).is_none() {
            continue;
        }
        let mut members = vec![
            ("id", s(&format!("{message_id}:agent:{index}"))),
            ("sessionID", Value::String(session.clone())),
            ("messageID", id_value.clone()),
            ("type", s("agent")),
            ("name", get(agent, "name").clone()),
        ];
        let mention = get(agent, "mention");
        if is_record(mention) && as_str(get(mention, "text")).is_some() && is_finite_number(get(mention, "start")) && is_finite_number(get(mention, "end")) {
            members.push((
                "source",
                object(vec![
                    ("value", get(mention, "text").clone()),
                    ("start", get(mention, "start").clone()),
                    ("end", get(mention, "end").clone()),
                ]),
            ));
        }
        parts.push(object(members));
    }
    parts
}

/// `toV1UserInfo(message, { sessionID, created, agent, model })`.
fn user_info(message: &Value, session: &JsStr, created: Option<f64>, agent: Option<&Value>, model: Option<&Value>) -> Value {
    let selection = prompt_selection(get(message, "metadata"));
    let agent = selection
        .as_ref()
        .and_then(|selection| selection.agent.clone())
        .or_else(|| agent.cloned())
        .unwrap_or_else(|| s(""));
    object(vec![
        ("id", get(message, "id").clone()),
        ("sessionID", Value::String(session.clone())),
        ("role", s("user")),
        ("time", object(vec![("created", opt_number(created))])),
        ("agent", agent),
        ("model", user_model(selection.as_ref(), model)),
        ("metadata", user_metadata(get(message, "metadata"))),
    ])
}

/// messages.js `syntheticPart(message, sessionID, messageID)`.
fn synthetic_part(message: &Value, session: &JsStr, record_id: &Value) -> Value {
    let own = id_text(get(message, "id"));
    let text = if as_str(get(message, "text")).is_some() {
        get(message, "text").clone()
    } else {
        s("")
    };
    let mut part = text_part(format!("{own}:text:0"), session, record_id, text, true);
    let mut metadata: Option<JsObject> = None;
    if is_nonempty_str(get(message, "description")) {
        let mut fields = JsObject::new();
        fields.set("opencodeDescription", get(message, "description").clone());
        metadata = Some(fields);
    }
    if is(get(message, "type"), "synthetic")
        && as_str(record_id).is_some_and(|id| jsv::same(id, &own))
        && matches!(at(message, &["metadata", "compaction_continue"]), Value::Bool(true))
    {
        let mut fields = metadata.take().unwrap_or_default();
        fields.set("compaction_continue", Value::Bool(true));
        metadata = Some(fields);
    }
    if let Some(fields) = metadata {
        part.set("metadata", Value::Object(fields));
    }
    Value::Object(part)
}

/// ids.js `isCursorAssistant`.
fn is_cursor_assistant(message: &Value) -> bool {
    is(at(message, &["model", "providerID"]), "cursor-acp") && is(at(message, &["metadata", "devryan", "cursor", "source"]), "cursor-acp")
}

/// ids.js `readCursorPartID(metadata, item)`.
fn cursor_part_id(metadata: Option<&Value>, item: &Value) -> Option<String> {
    let metadata = metadata?;
    if !is(at(metadata, &["devryan", "cursor", "source"]), "cursor-acp") || !is_record(item) {
        return None;
    }
    let state = match get(item, "native") {
        Value::Undefined | Value::Null if is(get(item, "type"), "tool") => get(item, "providerState"),
        Value::Undefined | Value::Null => get(item, "state"),
        native => native,
    };
    let id = at(state, &["devryan", "cursor", "partID"]);
    as_str(id).filter(|id| !id.is_empty() && id.len() <= 256).map(jsv::text)
}

/// tools.js `projectProviderState(state)`.
fn provider_state(state: &Value) -> Option<Value> {
    (is_record(state) && is_record(get(state, "devryan"))).then(|| object(vec![("devryan", get(state, "devryan").clone())]))
}

fn native_or(item: &Value, other: &str) -> Value {
    match get(item, "native") {
        Value::Undefined | Value::Null => get(item, other).clone(),
        native => native.clone(),
    }
}

/// errors.js `toV1Error(error)`: `{ name, data: { message, statusCode?, v2Type, retryAfterMs? } }`.
fn to_v1_error(error: &Value) -> Option<Value> {
    if !is_record(error) {
        return None;
    }
    let message = if as_str(get(error, "message")).is_some() {
        get(error, "message").clone()
    } else {
        s("")
    };
    let v2_type = as_str(get(error, "type"))
        .filter(|kind| !kind.is_empty())
        .map_or_else(|| "unknown".to_owned(), jsv::text);
    let mut data = vec![("message", message)];
    let status = get(error, "status");
    if jsv::is_integer(status) && number(status).is_some_and(|n| (100.0..=599.0).contains(&n)) {
        data.push(("statusCode", status.clone()));
    }
    data.push(("v2Type", s(&v2_type)));
    let retry = get(error, "retryAfterMs");
    if is_finite_number(retry) && number(retry).is_some_and(|n| n >= 0.0) {
        data.push(("retryAfterMs", retry.clone()));
    }
    let name = match v2_type.as_str() {
        "provider.auth" => "ProviderAuthError",
        "aborted" => "MessageAbortedError",
        "provider.content-filter" => "ContentFilterError",
        "provider.invalid-output" => "StructuredOutputError",
        "output-limit" => "MessageOutputLengthError",
        "provider.error"
        | "provider.invalid-request"
        | "provider.rate-limit"
        | "provider.quota"
        | "provider.free-limit"
        | "provider.transport"
        | "provider.timeout"
        | "provider.internal"
        | "provider.no-route"
        | "provider.unsupported-operation"
        | "provider.unknown" => "APIError",
        _ => "UnknownError",
    };
    Some(object(vec![("name", s(name)), ("data", object(data))]))
}

/// tools.js `toV1ToolState` (its status) and `toV1ToolPart`, reduced to what the checks read.
fn tool_part(item: &Value, session: &JsStr, message_id: &str) -> Option<JsObject> {
    let id = as_str(get(item, "id")).filter(|id| !id.is_empty())?;
    let name = as_str(get(item, "name"))?;
    let state = get(item, "state");
    if !is_record(state) {
        return None;
    }
    let status = match as_str(get(state, "status")).map(jsv::text).as_deref() {
        Some("streaming") => "pending",
        Some("running") => "running",
        Some("completed") => "completed",
        Some("error") => "error",
        _ => return None,
    };
    let mut part = JsObject::new();
    part.set("id", s(&format!("{message_id}:tool:{}", jsv::text(id))));
    part.set("sessionID", Value::String(session.clone()));
    part.set("messageID", s(message_id));
    part.set("type", s("tool"));
    part.set("callID", Value::String(id.clone()));
    part.set("tool", Value::String(name.clone()));
    part.set("state", object(vec![("status", s(status))]));
    let mut metadata = vec![("opencodeTool", Value::String(name.clone()))];
    if let Some(state) = provider_state(&native_or(item, "providerState")) {
        metadata.push(("providerState", state));
    }
    part.set("metadata", object(metadata));
    Some(part)
}

struct AssistantContext<'a> {
    session: &'a JsStr,
    parent: Value,
    created: Option<f64>,
    path: &'a (JsStr, JsStr),
}

fn path_value(path: &(JsStr, JsStr)) -> Value {
    object(vec![("cwd", Value::String(path.0.clone())), ("root", Value::String(path.1.clone()))])
}

fn completed_of(message: &Value) -> Option<f64> {
    number(at(message, &["time", "completed"])).filter(|n| n.is_finite())
}

fn times(created: Option<f64>, completed: Option<f64>) -> Value {
    match completed {
        None => object(vec![("created", opt_number(created))]),
        Some(completed) => object(vec![("created", opt_number(created)), ("completed", Value::Number(completed))]),
    }
}

/// messages.js `toV1AssistantInfo` and `toV1AssistantParts`.
fn assistant_record(message: &Value, context: &AssistantContext<'_>) -> Value {
    let model = model_ref(get(message, "model"));
    let agent = if as_str(get(message, "agent")).is_some() {
        get(message, "agent").clone()
    } else {
        s("")
    };
    let completed = completed_of(message);
    let mut info = JsObject::new();
    info.set("id", get(message, "id").clone());
    info.set("sessionID", Value::String(context.session.clone()));
    info.set("role", s("assistant"));
    info.set("parentID", context.parent.clone());
    info.set("agent", agent.clone());
    info.set("mode", agent);
    info.set("providerID", model.as_ref().map_or_else(|| s(""), |model| get(model, "providerID").clone()));
    info.set("modelID", model.as_ref().map_or_else(|| s(""), |model| get(model, "id").clone()));
    info.set("path", path_value(context.path));
    info.set("time", times(context.created, completed));
    info.set("cost", finite_or(get(message, "cost"), Value::Number(0.0)));
    info.set("tokens", tokens(get(message, "tokens")));
    if let Some(model) = &model
        && as_str(get(model, "variant")).is_some()
    {
        info.set("variant", get(model, "variant").clone());
    }
    if as_str(get(message, "finish")).is_some() {
        info.set("finish", get(message, "finish").clone());
    }
    if let Some(error) = to_v1_error(get(message, "error")) {
        let aborted = is(get(&error, "name"), "MessageAbortedError");
        info.set("error", error);
        if matches!(info.get_str("finish"), None | Some(Value::Undefined | Value::Null)) {
            info.set("finish", s(if aborted { "cancelled" } else { "error" }));
        }
    }
    let message_id = id_text(get(message, "id"));
    let id_value = s(&message_id);
    let snapshot = get(message, "snapshot");
    let cursor = is_cursor_assistant(message);
    let mut parts: Vec<Value> = Vec::new();
    if !cursor {
        let mut start = vec![
            ("id", s(&format!("{message_id}:step-start"))),
            ("sessionID", Value::String(context.session.clone())),
            ("messageID", id_value.clone()),
            ("type", s("step-start")),
        ];
        if is_nonempty_str(get(snapshot, "start")) {
            start.push(("snapshot", get(snapshot, "start").clone()));
        }
        parts.push(object(start));
    }
    let content = get(message, "content").as_array().unwrap_or(&[]);
    let (mut texts, mut reasonings) = (0, 0);
    let metadata = cursor.then(|| get(message, "metadata"));
    for item in content {
        if !is_record(item) {
            continue;
        }
        if is(get(item, "type"), "text") {
            let id = cursor_part_id(metadata, item).unwrap_or_else(|| format!("{message_id}:text:{texts}"));
            texts += 1;
            let text = if as_str(get(item, "text")).is_some() {
                get(item, "text").clone()
            } else {
                s("")
            };
            let mut part = text_part(id, context.session, &id_value, text, false);
            part.set("time", times_part(context.created, completed));
            if let Some(state) = provider_state(&native_or(item, "state")) {
                part.set("metadata", object(vec![("providerState", state)]));
            }
            parts.push(Value::Object(part));
        } else if is(get(item, "type"), "reasoning") {
            let id = cursor_part_id(metadata, item).unwrap_or_else(|| format!("{message_id}:reasoning:{reasonings}"));
            reasonings += 1;
            let time = get(item, "time");
            let start = number(get(time, "created")).filter(|n| n.is_finite()).or(context.created);
            let end = number(get(time, "completed")).filter(|n| n.is_finite()).or(completed);
            let mut part = vec![
                ("id", s(&id)),
                ("sessionID", Value::String(context.session.clone())),
                ("messageID", id_value.clone()),
                ("type", s("reasoning")),
                (
                    "text",
                    if as_str(get(item, "text")).is_some() {
                        get(item, "text").clone()
                    } else {
                        s("")
                    },
                ),
                ("time", times_part(start, end)),
            ];
            if let Some(state) = provider_state(&native_or(item, "state")) {
                part.push(("metadata", state));
            }
            parts.push(object(part));
        } else if is(get(item, "type"), "tool") && is_nonempty_str(get(item, "id")) {
            let id = cursor_part_id(metadata, item).unwrap_or_else(|| format!("{message_id}:tool:{}", id_text(get(item, "id"))));
            if let Some(mut part) = tool_part(item, context.session, &message_id) {
                part.set("id", s(&id));
                parts.push(Value::Object(part));
            }
        }
    }
    if !cursor && (completed.is_some() || as_str(get(message, "finish")).is_some()) {
        let mut finish = vec![
            ("id", s(&format!("{message_id}:step-finish"))),
            ("sessionID", Value::String(context.session.clone())),
            ("messageID", id_value),
            ("type", s("step-finish")),
            (
                "reason",
                if as_str(get(message, "finish")).is_some() {
                    get(message, "finish").clone()
                } else {
                    s("stop")
                },
            ),
            ("cost", finite_or(get(message, "cost"), Value::Number(0.0))),
            ("tokens", tokens(get(message, "tokens"))),
        ];
        if is_nonempty_str(get(snapshot, "end")) {
            finish.push(("snapshot", get(snapshot, "end").clone()));
        }
        parts.push(object(finish));
    }
    object(vec![("info", Value::Object(info)), ("parts", Value::Array(parts))])
}

fn times_part(start: Option<f64>, end: Option<f64>) -> Value {
    match end {
        None => object(vec![("start", opt_number(start))]),
        Some(end) => object(vec![("start", opt_number(start)), ("end", Value::Number(end))]),
    }
}

/// messages.js `toV1CompactionRecords`.
fn compaction_records(
    message: &Value,
    session: &JsStr,
    created: Option<f64>,
    summary_created: Option<f64>,
    agent: Option<&Value>,
    model: Option<&Value>,
    path: &(JsStr, JsStr),
) -> [Value; 2] {
    let message_id = id_text(get(message, "id"));
    let summary_id = format!("{message_id}:summary");
    let model = model_ref(get(message, "model")).or_else(|| model.cloned());
    let user = object(vec![
        (
            "info",
            object(vec![
                ("id", s(&message_id)),
                ("sessionID", Value::String(session.clone())),
                ("role", s("user")),
                ("time", object(vec![("created", opt_number(created))])),
                ("agent", agent.cloned().unwrap_or_else(|| s(""))),
                ("model", user_model(None, model.as_ref())),
                ("metadata", object(Vec::new())),
            ]),
        ),
        (
            "parts",
            Value::Array(vec![object(vec![
                ("id", s(&format!("{message_id}:compaction"))),
                ("sessionID", Value::String(session.clone())),
                ("messageID", s(&message_id)),
                ("type", s("compaction")),
                ("auto", Value::Bool(is(get(message, "reason"), "auto"))),
            ])]),
        ),
    ]);
    let status = get(message, "status");
    let terminal = is(status, "completed") || is(status, "failed");
    let mut info = vec![
        ("id", s(&summary_id)),
        ("sessionID", Value::String(session.clone())),
        ("role", s("assistant")),
        ("parentID", s(&message_id)),
        ("agent", s("compaction")),
        ("mode", s("compaction")),
        ("summary", Value::Bool(true)),
        ("providerID", model.as_ref().map_or_else(|| s(""), |model| get(model, "providerID").clone())),
        ("modelID", model.as_ref().map_or_else(|| s(""), |model| get(model, "id").clone())),
        ("path", path_value(path)),
        ("time", times(summary_created, if terminal { summary_created } else { None })),
        ("cost", finite_or(get(message, "cost"), Value::Number(0.0))),
        ("tokens", tokens(get(message, "tokens"))),
    ];
    if is(status, "completed") {
        info.push(("finish", s("stop")));
    }
    if is(status, "failed") {
        info.push(("finish", s("error")));
        if let Some(error) = to_v1_error(get(message, "error")) {
            info.push(("error", error));
        }
    }
    let summary = as_str(get(message, "summary")).cloned().unwrap_or_default();
    let parts = if !summary.is_empty() || is(status, "running") {
        vec![Value::Object(text_part(
            format!("{summary_id}:text:0"),
            session,
            &s(&summary_id),
            Value::String(summary),
            false,
        ))]
    } else {
        Vec::new()
    };
    [user, object(vec![("info", object(info)), ("parts", Value::Array(parts))])]
}

/// messages.js `toV1ShellRecord`, its tool part reduced to its status.
fn shell_record(message: &Value, context: &AssistantContext<'_>, agent: Option<&Value>, model: Option<&Value>) -> Value {
    let message_id = id_text(get(message, "id"));
    let call = if is_nonempty_str(get(message, "shellID")) {
        id_text(get(message, "shellID"))
    } else {
        message_id.clone()
    };
    let status = get(message, "status");
    let exit = get(message, "exit");
    let cancelled = is(status, "killed");
    let failed = cancelled || is(status, "timeout") || !is(status, "running") && (!is(status, "exited") || !matches!(exit, Value::Number(n) if *n == 0.0));
    let failure = if cancelled {
        "Shell cancelled.".to_owned()
    } else if is(status, "timeout") {
        "Shell timed out.".to_owned()
    } else {
        format!(
            "Shell exited unsuccessfully{}.",
            number(exit)
                .filter(|n| n.is_finite())
                .map(|n| format!(" (exit {})", devryan_js_layer::js::number_to_string(n)))
                .unwrap_or_default()
        )
    };
    let state_status = if failed {
        "error"
    } else if is(status, "running") {
        "running"
    } else {
        "completed"
    };
    let agent = agent.cloned().unwrap_or_else(|| s(""));
    let mut info = vec![
        ("id", s(&message_id)),
        ("sessionID", Value::String(context.session.clone())),
        ("role", s("assistant")),
        ("parentID", context.parent.clone()),
        ("agent", agent.clone()),
        ("mode", agent),
        ("providerID", model.map_or_else(|| s(""), |model| get(model, "providerID").clone())),
        ("modelID", model.map_or_else(|| s(""), |model| get(model, "id").clone())),
        ("path", path_value(context.path)),
        ("time", times(context.created, completed_of(message))),
    ];
    if failed {
        info.push(("finish", s(if cancelled { "cancelled" } else { "error" })));
        info.push((
            "error",
            object(vec![
                ("name", s(if cancelled { "MessageAbortedError" } else { "UnknownError" })),
                ("data", object(vec![("message", s(&failure))])),
            ]),
        ));
    } else if is(status, "exited") {
        info.push(("finish", s("stop")));
    }
    info.push(("cost", Value::Number(0.0)));
    info.push(("tokens", tokens(&Value::Undefined)));
    let part = object(vec![
        ("id", s(&format!("{message_id}:tool:{call}"))),
        ("sessionID", Value::String(context.session.clone())),
        ("messageID", s(&message_id)),
        ("type", s("tool")),
        ("callID", s(&call)),
        ("tool", s("bash")),
        ("state", object(vec![("status", s(state_status))])),
        ("metadata", object(vec![("opencodeTool", s("shell"))])),
    ]);
    object(vec![("info", object(info)), ("parts", Value::Array(vec![part]))])
}

/// A user record whose agent or model may still be refined from the assistant that answers it.
struct Seeded {
    record: usize,
    agent: bool,
    model: bool,
}

/// messages.js `projectMessagePage(messages, context)`: the records.
pub fn project_message_page(messages: &[Value], context: &Context) -> Vec<Value> {
    let session = &context.session;
    let mut agent: Option<Value> = context.agent.clone();
    let mut model: Option<Value> = context.model.as_ref().and_then(model_ref);
    let mut path_now = (
        if context.cwd.is_empty() {
            context.directory.clone()
        } else {
            context.cwd.clone()
        },
        context.directory.clone(),
    );
    let mut last_time: Option<f64> = None;
    let mut last_parent: Option<Value> = None;
    let mut records: Vec<Value> = Vec::new();
    let mut pending: Vec<&Value> = Vec::new();
    let mut seeded: Vec<(JsStr, Seeded)> = Vec::new();
    let (mut agent_from_switch, mut model_from_switch) = (false, false);
    let next_time = |raw: &Value, last: &mut Option<f64>| {
        let clamped = clamp_time(raw, *last);
        if clamped.is_some() {
            *last = clamped;
        }
        clamped
    };
    let created_of = |message: &Value| at(message, &["time", "created"]).clone();
    let track = |seeded: &mut Vec<(JsStr, Seeded)>, id: &Value, record: usize, metadata: &Value, agent_from_switch: bool, model_from_switch: bool| {
        let selection = prompt_selection(metadata);
        let refine_agent = selection.as_ref().is_none_or(|selection| selection.agent.is_none()) && !agent_from_switch;
        let refine_model = selection.as_ref().is_none_or(|selection| selection.model.is_none()) && !model_from_switch;
        if refine_agent || refine_model {
            let key = JsStr::from(id_text(id));
            seeded.retain(|(existing, _)| *existing != key);
            seeded.push((
                key,
                Seeded {
                    record,
                    agent: refine_agent,
                    model: refine_model,
                },
            ));
        }
    };
    let parent_for = |last_parent: &Option<Value>| last_parent.clone().unwrap_or_else(|| s(""));
    for message in messages {
        if !is_record(message) || !is_nonempty_str(get(message, "id")) {
            continue;
        }
        let kind = as_str(get(message, "type")).map(jsv::text).unwrap_or_default();
        match kind.as_str() {
            "agent-switched" | "model-switched" | "location-switched" => {
                if kind == "agent-switched" && is_nonempty_str(get(message, "agent")) {
                    agent = Some(get(message, "agent").clone());
                    agent_from_switch = true;
                }
                if kind == "model-switched"
                    && let Some(switched) = model_ref(get(message, "model"))
                {
                    model = Some(switched);
                    model_from_switch = true;
                }
                if kind == "location-switched" && is_record(get(message, "location")) {
                    path_now = path_info(at(message, &["location", "directory"]), get(message, "subpath"));
                }
                continue;
            }
            "system" | "idle" => continue,
            "synthetic" => {
                pending.push(message);
                continue;
            }
            "user" => {
                let id = s(&id_text(get(message, "id")));
                let folded: Vec<Value> = pending
                    .drain(..)
                    .map(|synthetic| synthetic_part(synthetic, session, get(message, "id")))
                    .collect();
                let created = next_time(&created_of(message), &mut last_time);
                let info = user_info(message, session, created, agent.as_ref(), model.as_ref());
                let mut parts = folded;
                parts.extend(user_parts(message, session));
                records.push(object(vec![("info", info), ("parts", Value::Array(parts))]));
                last_parent = Some(id.clone());
                track(
                    &mut seeded,
                    &id,
                    records.len() - 1,
                    get(message, "metadata"),
                    agent_from_switch,
                    model_from_switch,
                );
                continue;
            }
            _ => {}
        }
        flush_synthetic(
            &mut pending,
            &mut records,
            &mut seeded,
            session,
            &mut last_time,
            &mut last_parent,
            agent.as_ref(),
            model.as_ref(),
            &track,
            agent_from_switch,
            model_from_switch,
        );
        match kind.as_str() {
            "assistant" => {
                let created = next_time(&created_of(message), &mut last_time);
                records.push(assistant_record(
                    message,
                    &AssistantContext {
                        session,
                        parent: parent_for(&last_parent),
                        created,
                        path: &path_now,
                    },
                ));
                if is_nonempty_str(get(message, "agent")) {
                    agent = Some(get(message, "agent").clone());
                }
                model = model_ref(get(message, "model")).or(model);
                agent_from_switch = false;
                model_from_switch = false;
            }
            "compaction" => {
                let created = next_time(&created_of(message), &mut last_time);
                let summary_created = next_time(&opt_number(created), &mut last_time);
                let [user, summary] = compaction_records(message, session, created, summary_created, agent.as_ref(), model.as_ref(), &path_now);
                records.push(user);
                records.push(summary);
                last_parent = Some(s(&id_text(get(message, "id"))));
            }
            "shell" => {
                let created = next_time(&created_of(message), &mut last_time);
                records.push(shell_record(
                    message,
                    &AssistantContext {
                        session,
                        parent: parent_for(&last_parent),
                        created,
                        path: &path_now,
                    },
                    agent.as_ref(),
                    model.as_ref(),
                ));
            }
            "skill" => {
                let created = next_time(&created_of(message), &mut last_time);
                let info = user_info(message, session, created, agent.as_ref(), model.as_ref());
                let id = id_text(get(message, "id"));
                let text = if as_str(get(message, "text")).is_some() {
                    get(message, "text").clone()
                } else {
                    s("")
                };
                let mut part = text_part(format!("{id}:text:0"), session, &s(&id), text, true);
                part.set(
                    "metadata",
                    object(vec![(
                        "opencodeSkill",
                        object(vec![("id", get(message, "skill").clone()), ("name", get(message, "name").clone())]),
                    )]),
                );
                records.push(object(vec![("info", info), ("parts", Value::Array(vec![Value::Object(part)]))]));
            }
            _ => {}
        }
    }
    flush_synthetic(
        &mut pending,
        &mut records,
        &mut seeded,
        session,
        &mut last_time,
        &mut last_parent,
        agent.as_ref(),
        model.as_ref(),
        &track,
        agent_from_switch,
        model_from_switch,
    );

    // Only the sequence parent is authority.
    let parents: Vec<&JsStr> = messages
        .iter()
        .filter(|row| is_native_turn_parent(row))
        .filter_map(|row| as_str(get(row, "id")))
        .collect();
    let mut exact: Option<Value> = None;
    for record in &mut records {
        let role = at(record, &["info", "role"]).clone();
        let id = at(record, &["info", "id"]).clone();
        if is(&role, "user") {
            if as_str(&id).is_some_and(|id| parents.contains(&id)) {
                exact = Some(id);
            }
        } else if is(&role, "assistant")
            && let Some(parent) = exact
                .as_ref()
                .filter(|parent| jsv::truthy(parent) && jsv::strict_eq(at(record, &["info", "parentID"]), parent))
            && let Value::Object(fields) = record
        {
            fields.set(
                "turnOwnership",
                object(vec![("source", s("native-sequence")), ("userMessageID", parent.clone())]),
            );
        }
    }
    refine_seeded(&mut records, seeded);
    records
}

#[allow(clippy::too_many_arguments)]
fn flush_synthetic(
    pending: &mut Vec<&Value>,
    records: &mut Vec<Value>,
    seeded: &mut Vec<(JsStr, Seeded)>,
    session: &JsStr,
    last_time: &mut Option<f64>,
    last_parent: &mut Option<Value>,
    agent: Option<&Value>,
    model: Option<&Value>,
    track: &Track,
    agent_from_switch: bool,
    model_from_switch: bool,
) {
    for message in pending.drain(..) {
        let id = s(&id_text(get(message, "id")));
        let created = clamp_time(at(message, &["time", "created"]), *last_time);
        if created.is_some() {
            *last_time = created;
        }
        let info = user_info(message, session, created, agent, model);
        let mut members = vec![("info", info), ("parts", Value::Array(vec![synthetic_part(message, session, &id)]))];
        let status = is_native_status_message(message);
        if status {
            members.push(("nativeStatus", object(vec![("source", s("native-sequence")), ("kind", s("status-only"))])));
        }
        records.push(object(members));
        if !status {
            *last_parent = Some(id.clone());
            track(seeded, &id, records.len() - 1, get(message, "metadata"), agent_from_switch, model_from_switch);
        }
    }
}

/// `trackSeeded(messageID, info, metadata)` (with the switch flags it reads).
type Track = dyn Fn(&mut Vec<(JsStr, Seeded)>, &Value, usize, &Value, bool, bool);

/// messages.js `refineSeededUsers`.
fn refine_seeded(records: &mut [Value], mut seeded: Vec<(JsStr, Seeded)>) {
    if seeded.is_empty() {
        return;
    }
    for index in 0..records.len() {
        let info = get(&records[index], "info").clone();
        if !is(get(&info, "role"), "assistant") || matches!(get(&info, "summary"), Value::Bool(true)) {
            continue;
        }
        let parent = JsStr::from(id_text(get(&info, "parentID")));
        let Some(position) = seeded.iter().position(|(key, _)| *key == parent) else {
            continue;
        };
        let (_, pending) = seeded.remove(position);
        let target = &mut records[pending.record];
        let Value::Object(fields) = target else { continue };
        let Some(mut user) = fields.get_str("info").cloned().and_then(|mut info| info.take_object()) else {
            continue;
        };
        if pending.agent && is_nonempty_str(get(&info, "agent")) {
            user.set("agent", get(&info, "agent").clone());
        }
        if pending.model && is_nonempty_str(get(&info, "modelID")) {
            let mut model = vec![("providerID", get(&info, "providerID").clone()), ("modelID", get(&info, "modelID").clone())];
            if as_str(get(&info, "variant")).is_some() {
                model.push(("variant", get(&info, "variant").clone()));
            }
            user.set("model", object(model));
        }
        fields.set("info", Value::Object(user));
        if seeded.is_empty() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_conversation() {
        let rows = jsv::parse(
            br#"[{"id":"msg_u1","type":"user","text":"Make a plan","time":{"created":1000}},
            {"id":"msg_a1","type":"assistant","agent":"plan","model":{"providerID":"harness","id":"model"},"content":[{"type":"text","text":"<!-- plan -->\n# Plan\n"}],"finish":"stop","time":{"created":1001,"completed":1002}}]"#,
        )
        .expect("json");
        let context = session_message_context(&jsv::parse(br#"{"id":"ses_1","location":{"directory":"/p"}}"#).expect("json")).expect("context");
        let records = project_message_page(rows.as_array().expect("rows"), &context);
        assert_eq!(records.len(), 2);
        assert!(is(at(&records[1], &["turnOwnership", "userMessageID"]), "msg_u1"));
        assert!(is(at(&records[1], &["parts", "1", "text"]), "<!-- plan -->\n# Plan\n"));
        assert!(is(at(&records[0], &["model", "modelID"]), "") || is(at(&records[0], &["info", "model", "modelID"]), "model"));
    }
}
