//! The group's route (packages/web/server/lib/image-assets/runtime.js `registerRoutes`) as Express 5's router
//! dispatches it: `POST /api/devryan/sessions/:sessionId/image-assets/prepare`, case-insensitive, an optional
//! trailing slash, the parameter percent-decoded, behind the route's own `express.json({ limit: '64kb' })`
//! (`plan`: the shared parsers leave an unlisted `/api` path unread, so this one reads a JSON body there; a
//! spelling the shared JSON parser takes, or a URL-encoded body, is read before it and it passes).
//!
//! The handler: the request checks (`Invalid image asset request`), the session's ownership (the disabled
//! multi-user runtime owns every session), the message (src/client.rs; a failure with a status is `null`, one
//! without is the 502), its checks (found, assistant, completed), the sources the message authorizes
//! (`extractAuthorizedAssistantImageSources`: its text parts' references, then its finished tool outputs, which
//! win), and each source in turn: canonical and supported, authorized, then `prepareSource` on the source as
//! given (runtime.js:247-326: remote, traversal, the workspace, the lexical and the real roots, links, the
//! extension, the file's type and size, its first 16 bytes). A ready source in the workspace answers a
//! `/api/fs/raw` URL with its directory; one in the temporary root a grant token (`crypto.randomUUID()` without
//! dashes: in harness mode the supplied UUIDs of `DEVRYAN_HARNESS_RANDOM_UUIDS`, in order).
//!
//! The grant store itself (expiry, pruning, `authorizeAssetGrant`) is not reproduced: nothing on this route reads
//! it back (the fs routes do, outside the group).

use std::fs::File;
use std::io::Read;
use std::sync::Mutex;

use devryan_route_common::answer::{self, page};
use devryan_route_common::body::{self, Body, Plan};
use devryan_route_common::http::{Headers, Response, pathname};
use devryan_route_common::order::Ticket;
use devryan_route_common::qs::Q;
use devryan_route_common::server::Exchange;
use devryan_route_plans::client::Stubs;
use devryan_route_plans::jsv::{self, JsObject, JsStr, Value, as_str, at, get, object, s};
use devryan_route_plans::routes::JsonValue;

use crate::client;
use crate::pathjs;
use crate::plant::{self, Plant};
use crate::sources;

const MAX_IMAGE_ASSETS: usize = 12;
const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_SOURCE_LENGTH: usize = 8192;
/// The route's own JSON parser's limit (`'64kb'`).
const ROUTE_JSON_LIMIT: usize = 64 * 1024;
/// The variable that carries the harness's supplied UUIDs (image-assets-composition.mjs `RANDOM_UUIDS_VARIABLE`).
const RANDOM_UUIDS_VARIABLE: &str = "DEVRYAN_HARNESS_RANDOM_UUIDS";

const FINAL_TOOL_STATUSES: &[&str] = &[
    "completed",
    "complete",
    "error",
    "failed",
    "aborted",
    "timeout",
    "timedout",
    "done",
    "cancelled",
    "canceled",
];

/// The route's parameter, raw, when the path is the route's (case-insensitive, an optional trailing slash).
pub fn route_param(path: &str) -> Option<&str> {
    let path = path.strip_suffix('/').unwrap_or(path);
    let segments: Vec<&str> = path.split('/').collect();
    let [empty, api, devryan, sessions, id, assets, prepare] = segments.as_slice() else {
        return None;
    };
    let same = |segment: &str, text: &str| {
        if plant::on(Plant::CaseSensitiveRoute) {
            segment == text
        } else {
            segment.eq_ignore_ascii_case(text)
        }
    };
    (empty.is_empty()
        && same(api, "api")
        && same(devryan, "devryan")
        && same(sessions, "sessions")
        && same(assets, "image-assets")
        && same(prepare, "prepare")
        && !id.is_empty())
    .then_some(id)
}

/// The body plan: the shared parsers', then the route's `express.json({ limit: '64kb' })` when they leave it unread.
pub fn plan(method: &str, headers: &Headers, path: &str) -> Plan {
    let shared = body::plan(headers, path);
    if shared == Plan::Unread
        && method == "POST"
        && route_param(path).is_some()
        && let Some(own) = body::json_plan(
            headers,
            if plant::on(Plant::RouteLimitShared) {
                50 * 1024 * 1024
            } else {
                ROUTE_JSON_LIMIT
            },
        )
    {
        return own;
    }
    shared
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

/// `decodeURIComponent(text)` of a path segment (`None`: a URIError).
fn decode_param(text: &str) -> Option<JsStr> {
    let units: Vec<u16> = text.encode_utf16().collect();
    devryan_config_text::js::decode_uri_component(&units).ok().map(JsStr::from_units)
}

fn trim(text: &JsStr) -> JsStr {
    JsStr::from_units(devryan_config_text::js::trim(text.units()).to_vec())
}

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// A source's outcome.
enum Outcome {
    Error(&'static str),
    Ready {
        url: String,
        filename: Vec<u16>,
        mime: &'static str,
        size: u64,
    },
}

/// runtime.js `MIME_BY_EXTENSION` of `path.extname(canonicalPath).toLowerCase()`.
fn mime_of_extension(extension: &[u16]) -> Option<&'static str> {
    if extension.iter().any(|unit| *unit > 0x7f) {
        // No non-ASCII text lowercases to one of these extensions.
        return None;
    }
    let lower: String = extension
        .iter()
        .map(|unit| {
            let character = char::from(*unit as u8);
            if plant::on(Plant::ExtensionCaseSensitive) {
                character
            } else {
                character.to_ascii_lowercase()
            }
        })
        .collect();
    match lower.as_str() {
        ".png" => Some("image/png"),
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".gif" => Some("image/gif"),
        ".webp" => Some("image/webp"),
        _ => None,
    }
}

/// runtime.js `detectImageMimeType(header)`.
fn detect(header: &[u8]) -> Option<&'static str> {
    if header.len() >= 8 && header[..8] == [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a] {
        return Some("image/png");
    }
    if header.len() >= 3 && header[..3] == [0xff, 0xd8, 0xff] {
        return Some("image/jpeg");
    }
    // `header.subarray(0, 6).toString('ascii')`: Node's ascii decoding clears the high bit of each byte.
    let ascii: Vec<u8> = header.iter().take(6).map(|byte| byte & 0x7f).collect();
    if ascii == b"GIF87a" || ascii == b"GIF89a" {
        return Some("image/gif");
    }
    if header.len() >= 12 {
        let riff: Vec<u8> = header[..4].iter().map(|byte| byte & 0x7f).collect();
        let webp: Vec<u8> = header[8..12].iter().map(|byte| byte & 0x7f).collect();
        if riff == b"RIFF" && webp == b"WEBP" {
            return Some("image/webp");
        }
    }
    None
}

/// runtime.js `isWithinRoot(target, root, path)`.
fn within(target: &[u16], root: &[u16]) -> bool {
    let relative = pathjs::relative(&pathjs::resolve(&[root]), &pathjs::resolve(&[target]));
    if relative.is_empty() {
        return true;
    }
    let dot_dot = if plant::on(Plant::DotDotNameInside) {
        relative == [0x2e, 0x2e] || relative.starts_with(&units("../"))
    } else {
        relative.starts_with(&[0x2e, 0x2e])
    };
    !dot_dot && !pathjs::is_absolute(&relative)
}

/// runtime.js `containsTraversal(source)`.
fn contains_traversal(source: &[u16]) -> bool {
    let replaced: Vec<u16> = source
        .iter()
        .map(|unit| if *unit == u16::from(b'\\') { u16::from(b'/') } else { *unit })
        .collect();
    let head = replaced
        .split(|unit| *unit == u16::from(b'?') || *unit == u16::from(b'#'))
        .next()
        .unwrap_or(&[]);
    head.split(|unit| *unit == u16::from(b'/')).any(|segment| segment == [0x2e, 0x2e])
}

/// runtime.js `isRemoteOrEmbedded(source)`: `/^(?:https?:|data:)/i`.
fn is_remote(source: &[u16]) -> bool {
    let lower: Vec<u16> = source
        .iter()
        .take(6)
        .map(|unit| {
            if plant::on(Plant::RemoteCheckCaseSensitive) {
                *unit
            } else if (0x41..=0x5a).contains(unit) {
                unit + 0x20
            } else {
                *unit
            }
        })
        .collect();
    lower.starts_with(&units("http:")) || lower.starts_with(&units("https:")) || lower.starts_with(&units("data:"))
}

/// A real path (`fs.promises.realpath`), or the error's `code === 'ENOENT'`.
fn realpath(path: &[u16]) -> Result<Vec<u16>, bool> {
    let Some(os) = pathjs::to_os(path) else { return Err(false) };
    match std::fs::canonicalize(os) {
        Ok(real) => Ok(pathjs::from_os(real.into_os_string())),
        Err(error) => Err(error.raw_os_error() == Some(libc_enoent())),
    }
}

const fn libc_enoent() -> i32 {
    2
}

/// `readImageHeader(fsPromises, canonicalPath)`: the first 16 bytes.
fn read_header(path: &[u16]) -> Option<Vec<u8>> {
    let mut file = File::open(pathjs::to_os(path)?).ok()?;
    let mut buffer = [0u8; 16];
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    Some(buffer[..filled].to_vec())
}

/// The group, with the stubs its reads go to and the UUIDs the harness supplies.
pub struct ImageAssets {
    stubs: Stubs,
    uuids: Mutex<(Option<Vec<String>>, usize)>,
}

/// What one request authorizes: the canonical source and whether a tool wrote it (`toolOutput`).
type Authorized = Vec<(Vec<u16>, bool)>;

impl ImageAssets {
    pub fn new(stubs: Stubs) -> Self {
        let supplied = std::env::var(RANDOM_UUIDS_VARIABLE)
            .ok()
            .map(|list| list.split(',').filter(|item| !item.is_empty()).map(str::to_owned).collect());
        ImageAssets {
            stubs,
            uuids: Mutex::new((supplied, 0)),
        }
    }

    /// `crypto.randomUUID()`: the next supplied UUID (none left: the harness's throw), or a random one.
    fn random_uuid(&self) -> Option<String> {
        let mut guard = self.uuids.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (list, next) = &mut *guard;
        match list {
            None => Some(devryan_route_common::fsjs::random_uuid()),
            Some(list) => {
                let value = list.get(*next).cloned()?;
                *next += 1;
                Some(value)
            }
        }
    }

    pub fn handle(&self, exchange: &Exchange, body: Result<Body<JsonValue>, body::Refusal>, envelope: Result<(), String>, ticket: &Ticket) -> Response {
        // The route writes nothing: its place in the order of writes is given back at once.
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
        let Some(raw) = route_param(path).filter(|_| method == "POST") else {
            return page(method, 404, &format!("Cannot {method} {path}"));
        };
        let Some(session) = decode_param(raw) else {
            return page(method, 400, "Bad Request");
        };
        let error = |status: u16, text: &str| answer::json(method, headers, status, answer::error_body(text));
        let body = request_body(decoded);
        let session = if plant::on(Plant::IdsUntrimmed) { session } else { trim(&session) };
        let message_id = match get(&body, "messageId") {
            Value::String(text) if plant::on(Plant::IdsUntrimmed) => text.clone(),
            Value::String(text) => trim(text),
            _ => JsStr::new(),
        };
        let limit = if plant::on(Plant::MaxSourcesOffByOne) {
            MAX_IMAGE_ASSETS + 1
        } else {
            MAX_IMAGE_ASSETS
        };
        let sources = match get(&body, "sources") {
            Value::Array(items) => Some(items.clone()),
            _ => None,
        };
        let invalid_source = |value: &Value| match value {
            Value::String(text) => {
                let blank = if plant::on(Plant::BlankSourceAccepted) {
                    text.is_empty()
                } else {
                    jsv::is_blank(text)
                };
                blank || text.len() > MAX_SOURCE_LENGTH
            }
            _ => true,
        };
        let Some(sources) = sources.filter(|list| !session.is_empty() && !message_id.is_empty() && list.len() <= limit && !list.iter().any(invalid_source))
        else {
            return error(400, "Invalid image asset request");
        };
        let (message, raw_rows) = match client::message(&self.stubs, &session, &message_id) {
            Ok(read) => read,
            Err(thrown) => {
                let status = thrown.get("statusCode");
                let has_status = matches!(status, Value::Number(n) if n.fract() == 0.0 && n > 0.0 && n.is_finite());
                if has_status && !plant::on(Plant::ClientErrorsAre502) {
                    (Value::Null, Vec::new())
                } else {
                    return error(502, "Unable to prepare image assets");
                }
            }
        };
        let info = get(&message, "info");
        let same_id = as_str(get(info, "id")) == Some(&message_id);
        if !jsv::is_record(&message) || !same_id {
            return error(404, "Message not found");
        }
        if !jsv::is(get(info, "role"), "assistant") && !plant::on(Plant::RoleUnchecked) {
            return error(400, "Assistant message required");
        }
        let completed = jsv::number(at(info, &["time", "completed"]));
        if !completed.is_some_and(|n| n.is_finite() && (n > 0.0 || plant::on(Plant::CompletedZeroAccepted))) {
            return error(if plant::on(Plant::IncompleteStatus400) { 400 } else { 409 }, "Assistant message is incomplete");
        }
        let authorized = authorized_sources(&message, &raw_rows);
        let workspace = match at(info, &["path", "cwd"]) {
            Value::String(cwd) => devryan_config_text::js::trim(cwd.units()).to_vec(),
            _ => Vec::new(),
        };
        let mut results: Vec<Value> = Vec::with_capacity(sources.len());
        for input in &sources {
            let Value::String(input) = input else { continue };
            let source = sources::canonicalize(input.units()).filter(|source| sources::is_supported(source));
            let Some(source) = source else {
                results.push(error_result(input, "UNSUPPORTED_FORMAT"));
                continue;
            };
            let Some((_, tool_output)) = authorized.iter().find(|(candidate, _)| *candidate == source) else {
                results.push(error_result(input, "UNREFERENCED_SOURCE"));
                continue;
            };
            let prepared = if plant::on(Plant::CanonicalPrepared) {
                source.clone()
            } else {
                input.units().to_vec()
            };
            match self.prepare(&prepared, *tool_output, &workspace) {
                Ok(Outcome::Error(code)) => results.push(error_result(input, code)),
                Ok(Outcome::Ready { url, filename, mime, size }) => results.push(object(vec![
                    ("source", Value::String(input.clone())),
                    ("status", s("ready")),
                    ("url", s(&url)),
                    ("filename", Value::String(JsStr::from_units(filename))),
                    ("mimeType", s(mime)),
                    ("size", Value::Number(size as f64)),
                ])),
                Err(()) => return error(502, "Unable to prepare image assets"),
            }
        }
        answer::json(method, headers, 200, jsv::json(&object(vec![("results", Value::Array(results))])))
    }

    /// runtime.js `prepareSource`; `Err` is a throw (the grant's token cannot be made): the route's 502.
    fn prepare(&self, source: &[u16], tool_output: bool, workspace: &[u16]) -> Result<Outcome, ()> {
        if is_remote(source) {
            return Ok(Outcome::Error("REMOTE_SOURCE_UNSUPPORTED"));
        }
        if contains_traversal(source) && !plant::on(Plant::TraversalIgnored) {
            return Ok(Outcome::Error("PATH_TRAVERSAL"));
        }
        if workspace.is_empty() {
            return Ok(Outcome::Error("WORKSPACE_UNAVAILABLE"));
        }
        let local: Vec<u16> = source
            .split(|unit| *unit == u16::from(b'?') || *unit == u16::from(b'#'))
            .next()
            .unwrap_or(&[])
            .to_vec();
        let lexical = if pathjs::is_absolute(&local) {
            pathjs::resolve(&[&local])
        } else {
            pathjs::resolve(&[workspace, &local])
        };
        let temp_root = pathjs::tmpdir();
        let lexical_workspace = within(&lexical, workspace);
        let temporary_allowed = tool_output || plant::on(Plant::TemporaryForText);
        let lexical_temporary = temporary_allowed && within(&lexical, &temp_root);
        if !lexical_workspace && !lexical_temporary {
            return Ok(Outcome::Error("OUTSIDE_ALLOWED_ROOT"));
        }
        let canonical = match realpath(&lexical) {
            Ok(canonical) => canonical,
            Err(enoent) => return Ok(Outcome::Error(if enoent { "FILE_NOT_FOUND" } else { "PREPARE_FAILED" })),
        };
        let canonical_workspace = realpath(workspace).unwrap_or_else(|_| pathjs::resolve(&[workspace]));
        let canonical_temp_root = realpath(&temp_root).unwrap_or_else(|_| pathjs::resolve(&[&temp_root]));
        let in_workspace = within(&canonical, &canonical_workspace);
        let in_temporary = temporary_allowed && within(&canonical, &canonical_temp_root);
        let escaped = (lexical_workspace && !in_workspace) || (lexical_temporary && !in_temporary);
        if escaped && !plant::on(Plant::LinkEscapeIgnored) {
            return Ok(Outcome::Error("SYMLINK_ESCAPE"));
        }
        if !in_workspace && !in_temporary {
            return Ok(Outcome::Error("OUTSIDE_ALLOWED_ROOT"));
        }
        let Some(expected) = mime_of_extension(pathjs::extname(&canonical)) else {
            return Ok(Outcome::Error("UNSUPPORTED_FORMAT"));
        };
        let Some(os) = pathjs::to_os(&canonical) else {
            return Ok(Outcome::Error("PREPARE_FAILED"));
        };
        let metadata = match std::fs::metadata(os) {
            Ok(metadata) => metadata,
            Err(error) => {
                return Ok(Outcome::Error(if error.raw_os_error() == Some(libc_enoent()) {
                    "FILE_NOT_FOUND"
                } else {
                    "PREPARE_FAILED"
                }));
            }
        };
        if !metadata.is_file() {
            return Ok(Outcome::Error("NOT_A_FILE"));
        }
        let size = metadata.len();
        let over = if plant::on(Plant::SizeLimitInclusive) {
            size >= MAX_IMAGE_BYTES
        } else {
            size > MAX_IMAGE_BYTES
        };
        if over {
            return Ok(Outcome::Error("FILE_TOO_LARGE"));
        }
        let Some(header) = read_header(&canonical) else {
            return Ok(Outcome::Error("PREPARE_FAILED"));
        };
        let Some(detected) = detect(&header) else {
            return Ok(Outcome::Error("INVALID_SIGNATURE"));
        };
        if detected != expected && !plant::on(Plant::MismatchAccepted) {
            return Ok(Outcome::Error("MIME_MISMATCH"));
        }
        let path_param = client::form_encode(&JsStr::from_units(canonical.clone()));
        let url = if in_workspace {
            let directory = if plant::on(Plant::DirectoryLexical) {
                workspace.to_vec()
            } else {
                canonical_workspace
            };
            format!("/api/fs/raw?path={path_param}&directory={}", client::form_encode(&JsStr::from_units(directory)))
        } else {
            let uuid = self.random_uuid().ok_or(())?;
            let token = if plant::on(Plant::TokenDashesKept) { uuid } else { uuid.replace('-', "") };
            format!("/api/fs/raw?path={path_param}&assetGrant={}", client::form_encode(&JsStr::from(token.as_str())))
        };
        let filename = if plant::on(Plant::FilenameFromSource) {
            pathjs::basename(&lexical).to_vec()
        } else {
            pathjs::basename(&canonical).to_vec()
        };
        Ok(Outcome::Ready {
            url,
            filename,
            mime: detected,
            size,
        })
    }
}

fn error_result(source: &JsStr, code: &str) -> Value {
    object(vec![("source", Value::String(source.clone())), ("status", s("error")), ("errorCode", s(code))])
}

/// JavaScript's `\s`: white space and line terminators.
fn js_space(unit: u16) -> bool {
    devryan_config_text::js::is_space(unit) || devryan_config_text::js::is_line_terminator(unit)
}

/// `value.toLowerCase()` of a text compared only with ASCII words (no other text lowercases to one of them).
fn ascii_lower(units: &[u16]) -> Vec<u16> {
    units
        .iter()
        .map(|unit| if (0x41..=0x5a).contains(unit) { unit + 0x20 } else { *unit })
        .collect()
}

/// runtime.js `isImageGenerationTool(normalizeToolName(part.tool))`, on the v1 tool name (tools.js renames v2
/// `shell`, `subagent` and `patch`; none of them, renamed or not, is an image tool).
fn image_generation_tool(name: &Value) -> bool {
    let Value::String(name) = name else { return false };
    let v1 = match String::from_utf16_lossy(name.units()).as_str() {
        "shell" => units_of("bash"),
        "subagent" => units_of("task"),
        "patch" => units_of("apply_patch"),
        _ => name.units().to_vec(),
    };
    let lowered = ascii_lower(devryan_config_text::js::trim(&v1));
    let mut normalized: Vec<u16> = Vec::new();
    let mut in_run = false;
    for unit in lowered {
        if js_space(unit) || unit == u16::from(b'-') {
            if !in_run {
                normalized.push(u16::from(b'_'));
            }
            in_run = true;
        } else {
            normalized.push(unit);
            in_run = false;
        }
    }
    ["gpt_imagegen", "imagegen", "image_gen", "image_generation"]
        .iter()
        .any(|word| normalized == units_of(word))
}

fn units_of(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// runtime.js `isFinalizedToolPart(part)` for a projected tool part.
fn finalized(part: &Value) -> bool {
    let state = get(part, "state");
    // `status.toLowerCase().trim().replace(/[\s_-]+/g, '')`.
    let status: Vec<u16> = match as_str(get(state, "status")) {
        Some(status) => ascii_lower(status.units())
            .into_iter()
            .filter(|unit| !js_space(*unit) && *unit != u16::from(b'_') && *unit != u16::from(b'-'))
            .collect(),
        None => Vec::new(),
    };
    let status = String::from_utf16_lossy(&status);
    let time = get(state, "time");
    let start = jsv::number(get(time, "start")).filter(|n| n.is_finite());
    let end = jsv::number(get(time, "end")).filter(|n| n.is_finite());
    let valid_end = end.is_some_and(|end| start.is_none_or(|start| end >= start));
    valid_end || FINAL_TOOL_STATUSES.contains(&status.as_str()) || plant::on(Plant::UnfinishedToolAccepted)
}

/// runtime.js `readToolOutput(part)`: the source a finished tool wrote, when it is an image.
fn tool_output(part: &Value, raw_rows: &[Value]) -> Option<Vec<u16>> {
    if !jsv::is(get(part, "type"), "tool") || !finalized(part) {
        return None;
    }
    let metadata = tool_metadata(part, raw_rows);
    let out = match get(&metadata, "out") {
        Value::String(out) => devryan_config_text::js::trim(out.units()).to_vec(),
        _ => Vec::new(),
    };
    let source = sources::canonicalize(&out).filter(|source| sources::is_supported(source))?;
    let mime = ["mimeType", "mime", "contentType"]
        .iter()
        .map(|key| get(&metadata, key))
        .find_map(|value| match value {
            Value::String(text) if !jsv::is_blank(text) => Some(text.clone()),
            _ => None,
        });
    let image_mime = mime.is_some_and(|mime| {
        let text = String::from_utf16_lossy(mime.units());
        if plant::on(Plant::MimeCaseSensitive) {
            text.starts_with("image/")
        } else {
            text.to_lowercase().starts_with("image/")
        }
    });
    if !image_mime && !image_generation_tool(get(part, "tool")) {
        return None;
    }
    Some(source)
}

/// The projected tool part's `state.metadata` (tools.js `toV1ToolState`: a record's metadata for a completed or
/// failed tool, `{}` for a completed one without), read from the raw v2 item the part came from (the shared
/// projection keeps only the status): the assistant row with the part's message id, its tool item with the
/// part's call id. A shell record's part carries `{ status, exit }`.
fn tool_metadata(part: &Value, raw_rows: &[Value]) -> Value {
    let message = get(part, "messageID");
    let call = get(part, "callID");
    let row = raw_rows
        .iter()
        .find(|row| jsv::is(get(row, "type"), "assistant") && jsv::strict_eq(get(row, "id"), message));
    let item = row.and_then(|row| match get(row, "content") {
        Value::Array(items) => items
            .iter()
            .find(|item| jsv::is(get(item, "type"), "tool") && jsv::strict_eq(get(item, "id"), call)),
        _ => None,
    });
    match item.map(|item| at(item, &["state", "metadata"])) {
        Some(metadata @ Value::Object(_)) => metadata.clone(),
        _ => object(Vec::new()),
    }
}

/// runtime.js `readPartText(part)`: the longest of `text`, `content` and `value` that is a string.
fn part_text(part: &Value) -> Vec<u16> {
    let mut longest: Vec<u16> = Vec::new();
    for key in ["text", "content", "value"] {
        if let Value::String(text) = get(part, key)
            && text.len() > longest.len()
        {
            longest = text.units().to_vec();
        }
    }
    longest
}

/// runtime.js `extractAuthorizedAssistantImageSources(message)`: text references first, then tool outputs (which
/// override a text reference of the same source).
fn authorized_sources(message: &Value, raw_rows: &[Value]) -> Authorized {
    let parts: &[Value] = match get(message, "parts") {
        Value::Array(parts) => parts,
        _ => &[],
    };
    let mut authorized: Authorized = Vec::new();
    for part in parts {
        if !jsv::is(get(part, "type"), "text") {
            continue;
        }
        for source in sources::references(&part_text(part)) {
            if !authorized.iter().any(|(known, _)| *known == source) {
                authorized.push((source, false));
            }
        }
    }
    for part in parts {
        let Some(source) = tool_output(part, raw_rows) else { continue };
        match authorized.iter_mut().find(|(known, _)| *known == source) {
            Some(entry) if !plant::on(Plant::TextWinsOverTool) => entry.1 = true,
            Some(_) => {}
            None => authorized.push((source, true)),
        }
    }
    authorized
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_as_runtime_js() {
        assert_eq!(route_param("/API/devryan/Sessions/ses_1/image-assets/prepare/"), Some("ses_1"));
        assert_eq!(route_param("/api/devryan/sessions//image-assets/prepare"), None);
        assert!(contains_traversal(&units("a\\..\\b.png")));
        assert!(!contains_traversal(&units("a/b.png?x=/../")));
        assert!(is_remote(&units("HTTPS://x")) && is_remote(&units("data:x")) && !is_remote(&units("//x")));
        assert!(!within(&units("/w/..foo.png"), &units("/w")));
        assert!(within(&units("/w/a/b.png"), &units("/w/")));
        assert_eq!(detect(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), Some("image/png"));
        assert_eq!(detect(b"GIF89a"), Some("image/gif"));
        assert_eq!(detect(&[0xc7, 0x49, 0x46, 0x38, 0x39, 0x61]), Some("image/gif"));
        assert_eq!(detect(b"RIFF\0\0\0\0WAVE"), None);
        assert!(image_generation_tool(&s(" Image Gen ")) && image_generation_tool(&s("gpt-imagegen")) && !image_generation_tool(&s("shell")));
        assert_eq!(mime_of_extension(&units(".JPEG")), Some("image/jpeg"));
    }
}
