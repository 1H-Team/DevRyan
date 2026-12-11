//! The gen-2 OpenCode client on the manifest's path, as pwa-static-composition.mjs composes it:
//! `client.sessions.list(directory ? { directory } : {}, { timeoutMs: 2500 })` of
//! lib/opencode/opencode-client/v2.js (`listSessions`), through the server audience's requester.
//!
//! - Each page: the location (location.js `normalizeLocationDirectory`: trimmed, blank as none, absolute without
//!   control characters or a `..` segment, else `opencode_location_invalid`), the native owner's
//!   `withNativeWebOperation` (the stand-in, with the spec's directory as given), then `GET /api/session` with
//!   `accept` and the auth header: the first page `?limit=200&order=desc[&directory=…]`, a later one
//!   `?cursor=…&limit=200` (the cursor carries the first page's filters). A non-2xx answer is the typed HTTP error, an
//!   empty body `NO_CONTENT`, a body that is not JSON `opencode_invalid_response`.
//! - The page's rows through the v1 projection (`toV1SessionList`: rows without an id dropped); no next cursor ends
//!   the list, a cursor seen before is `The OpenCode session cursor did not advance` (502), and 50 pages are the
//!   diagnostic `opencode_client_list_truncated` and a 503.
//!
//! Timeouts are not reproduced: the stubs answer at once.

use std::time::Duration;

use devryan_route_plans::client::{self, Stubs, Thrown, client_error, http_error, native, record};
use devryan_route_plans::jsv::{self, JsStr, Value, get, object, s};
use devryan_route_plans::projection;
use devryan_route_plans::wire;

use crate::plant::{self, Plant};

const PAGE_SIZE: usize = 200;
const MAX_PAGES: usize = 50;
const LABEL: &str = "sessions.list";
/// The manifest's `timeoutMs: 2500`.
const DEADLINE: Duration = Duration::from_millis(2500);

/// location.js `normalizeLocationDirectory(directory, operation)`.
fn location(directory: Option<&JsStr>) -> Result<Option<JsStr>, Thrown> {
    let Some(directory) = directory else { return Ok(None) };
    let trimmed = devryan_config_text::js::trim(directory.units());
    if trimmed.is_empty() {
        return Ok(None);
    }
    let control = trimmed.iter().any(|unit| *unit < 0x20 || *unit == 0x7f);
    let dot_dot = trimmed
        .split(|unit| *unit == u16::from(b'/') || *unit == u16::from(b'\\'))
        .any(|segment| segment == [0x2e, 0x2e]);
    if trimmed.first() != Some(&u16::from(b'/')) || control || dot_dot {
        return Err(client_error(
            "opencode_location_invalid",
            400,
            &format!("{LABEL}: the directory must be an absolute path without '..'"),
        ));
    }
    Ok(Some(JsStr::from_units(trimmed.to_vec())))
}

/// One page's request: the native web operation, the GET and its body (`Value::Undefined` for `NO_CONTENT`).
fn page(stubs: &Stubs, target: &str, directory: Option<&JsStr>) -> Result<Value, Thrown> {
    let mut members = vec![("operation", s(LABEL)), ("method", s("GET")), ("path", s(target))];
    if let Some(directory) = directory {
        members.push(("directory", Value::String(directory.clone())));
    }
    native(stubs, "withNativeWebOperation", vec![object(members)])?;
    let headers = vec![
        ("accept".to_owned(), "application/json".to_owned()),
        ("Authorization".to_owned(), client::AUTHORIZATION.to_owned()),
    ];
    let reply = wire::request(&stubs.opencode, "GET", target, &headers, None, DEADLINE, None).map_err(|failure| match failure {
        wire::Failure::Timeout => client::timed_out(),
        wire::Failure::Transport => client::fetch_failed(),
    })?;
    let text = JsStr::from_utf8_lossy(&reply.body);
    let blank = jsv::is_blank(&text);
    let parsed = if blank { None } else { devryan_js_layer::js::parse(text.units()).ok() };
    if !(200..300).contains(&reply.status) {
        return Err(http_error(reply.status, &parsed.unwrap_or(Value::Undefined), &text, LABEL));
    }
    if blank {
        return Ok(Value::Undefined);
    }
    parsed.ok_or_else(|| client_error("opencode_invalid_response", 502, &format!("{LABEL} returned invalid JSON")))
}

/// `client.sessions.list(query, { timeoutMs: 2500 })`: the v1 sessions (each with `id`, `directory`, `title` and
/// `time`).
pub fn sessions_list(stubs: &Stubs, directory: Option<&JsStr>) -> Result<Vec<Value>, Thrown> {
    let mut sessions: Vec<Value> = Vec::new();
    let mut seen: Vec<JsStr> = Vec::new();
    let mut cursor: Option<JsStr> = None;
    for _ in 0..MAX_PAGES {
        let first = cursor.is_none();
        let spec_directory = if first { directory } else { None };
        let resolved = location(spec_directory)?;
        let target = match &cursor {
            None => {
                let mut target = format!("/api/session?limit={PAGE_SIZE}&order=desc");
                if let Some(resolved) = resolved.filter(|_| !plant::on(Plant::ListDirectoryDropped)) {
                    target.push_str(&format!("&directory={}", devryan_route_image_assets::client::form_encode(&resolved)));
                }
                target
            }
            Some(cursor) => format!(
                "/api/session?cursor={}&limit={PAGE_SIZE}",
                devryan_route_image_assets::client::form_encode(cursor)
            ),
        };
        let body = page(stubs, &target, spec_directory)?;
        let (data, next) = projection::unwrap_page(&body)?;
        for row in &data {
            let Some(mut session) = projection::to_v1_session(row) else { continue };
            if let Value::Object(members) = &mut session {
                let title = match get(row, "title") {
                    Value::String(text) => Value::String(text.clone()),
                    _ => s(""),
                };
                members.set("title", title);
            }
            sessions.push(session);
        }
        let Some(next) = next.filter(|next| !next.is_empty()) else {
            return Ok(sessions);
        };
        if seen.contains(&next) {
            return Err(client_error("opencode_invalid_response", 502, "The OpenCode session cursor did not advance"));
        }
        seen.push(next.clone());
        cursor = Some(next);
    }
    if !plant::on(Plant::TruncationDiagnosticDropped) {
        record(&object(vec![
            ("type", s("lifecycle")),
            ("event", s("opencode_client")),
            (
                "payload",
                object(vec![
                    ("code", s("opencode_client_list_truncated")),
                    ("generation", Value::Number(2.0)),
                    ("operation", s(LABEL)),
                    ("pages", Value::Number(MAX_PAGES as f64)),
                ]),
            ),
        ]));
    }
    Err(client_error(
        "opencode_unavailable",
        503,
        "Session enumeration exceeded the complete-read budget",
    ))
}

/// `openCodeClientErrorStatus(error)`: the thrown value's integer `statusCode` above 0, or 0.
pub fn error_status(thrown: &Thrown) -> f64 {
    match thrown.get("statusCode") {
        Value::Number(n) if n.is_finite() && n.fract() == 0.0 && n > 0.0 => n,
        _ => 0.0,
    }
}
