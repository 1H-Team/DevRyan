//! The gen-2 OpenCode client on the image-assets path, as the server composes it for the harness
//! (scripts/backend-conformance/image-assets-composition.mjs): `sessions.message(sessionID, messageID,
//! { timeoutMs: 15000, allowNotFound: true })` of lib/opencode/opencode-client/v2.js, through the server
//! audience's requester (requester.js `resolveApiTarget`).
//!
//! - The path's ids are encoded with `encodeURIComponent` (a lone surrogate throws a URIError: no request, a
//!   failure without a status). The route policy (v2/route-policy.js) normalizes the path (`path_too_long`,
//!   `backslash` and `control_character` on the raw path, then each segment decoded once: `malformed_encoding`,
//!   a `.` segment dropped, `dot_dot_segment`, `encoded_separator`, `backslash`, `control_character`) and matches
//!   the known GET routes under `/api/session` with their parameter patterns (static segments first); a refusal
//!   is the client's diagnostic `opencode_client_route_denied` and the error `opencode_route_denied` (403). The
//!   request goes to the canonical path (each kept segment re-encoded), so a message id `.` asks the message list.
//! - Each request: the native owner's `withNativeWebOperation` (the stand-in), then `GET` with `accept` and the
//!   auth header; a 404 with `allowNotFound` is `null`; any other non-2xx answer the typed HTTP error; an empty
//!   body `NO_CONTENT`; a body that is not JSON `opencode_invalid_response`.
//! - The message, then the session (`readSessionInfo`), then for an assistant or shell row every page of the
//!   message list (`readAllMessageRows`, newest first, 200 a page, to the target's turn parent), then the v1
//!   projection (devryan-route-plans's `projection`), the record whose id is the one asked for, or `null`.
//!
//! Timeouts are not reproduced: the stubs answer at once, and no answer here depends on one.

use std::time::Duration;

use devryan_route_plans::client::{self, Stubs, Thrown, client_error, http_error, native, record};
use devryan_route_plans::jsv::{self, JsStr, Value, as_str, get, is_record, object, s};
use devryan_route_plans::projection;
use devryan_route_plans::wire;

use crate::plant::{self, Plant};

/// v2/route-policy.js `MAX_PATH_LENGTH`.
const MAX_PATH_LENGTH: usize = 4096;
const PAGE_MAX: usize = 200;
const MAX_PAGES: usize = 50;
/// The deadline of one request (the client's 15 s; the scripted stubs answer at once).
const DEADLINE: Duration = Duration::from_secs(15);

/// The known GET routes under `/api/session` (routes.generated.js): the template's segments after `/api/session`,
/// each parameter with its pattern's prefix (`None`: no pattern). Sorted as the matcher sorts them (fewer
/// parameters first, then by template).
const ROUTES: &[&[(&str, Option<&str>)]] = &[
    &[],
    &[("active", None)],
    &[("{", Some("ses"))],
    &[("{", Some("ses")), ("context", None)],
    &[("{", Some("ses")), ("diff", None)],
    &[("{", None), ("form", None)],
    &[("{", Some("ses")), ("inbox", None)],
    &[("{", Some("ses")), ("message", None)],
    &[("{", Some("ses")), ("permission", None)],
    &[("{", None), ("form", None), ("{", Some("frm_"))],
    &[("{", Some("ses")), ("message", None), ("{", Some("msg_"))],
    &[("{", Some("ses")), ("permission", None), ("{", Some("per"))],
];

fn has_control(units: &[u16]) -> bool {
    units.iter().any(|unit| *unit < 0x20 || *unit == 0x7f)
}

/// `normalizeOpenCodeV2Path(target)` for a path the client built (no origin, query or fragment): the decoded
/// segments, or the refusal's reason.
fn normalize(path: &str) -> Result<Vec<Vec<u16>>, &'static str> {
    let units: Vec<u16> = path.encode_utf16().collect();
    if units.len() > MAX_PATH_LENGTH {
        return Err("path_too_long");
    }
    if path.contains('\\') {
        return Err("backslash");
    }
    if has_control(&units) {
        return Err("control_character");
    }
    let mut segments = Vec::new();
    for raw in path.split('/') {
        if raw.is_empty() {
            continue;
        }
        let raw: Vec<u16> = raw.encode_utf16().collect();
        let Ok(decoded) = devryan_config_text::js::decode_uri_component(&raw) else {
            return Err("malformed_encoding");
        };
        if decoded == [0x2e] {
            continue;
        }
        if decoded == [0x2e, 0x2e] {
            return Err("dot_dot_segment");
        }
        if decoded.contains(&u16::from(b'/')) {
            return Err("encoded_separator");
        }
        if decoded.contains(&u16::from(b'\\')) {
            return Err("backslash");
        }
        if has_control(&decoded) {
            return Err("control_character");
        }
        segments.push(decoded);
    }
    Ok(segments)
}

/// Whether the decoded segments are a known GET route (`route_unknown` otherwise).
fn known(segments: &[Vec<u16>]) -> bool {
    let units = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
    if segments.len() < 2 || segments[0] != units("api") || segments[1] != units("session") {
        return false;
    }
    let rest = &segments[2..];
    ROUTES.iter().any(|route| {
        route.len() == rest.len()
            && route.iter().zip(rest).all(|((part, pattern), segment)| {
                if *part != "{" {
                    return *segment == units(part);
                }
                match pattern {
                    None => true,
                    Some(prefix) => segment.starts_with(&units(prefix)) || plant::on(Plant::RoutePatternsIgnored),
                }
            })
    })
}

/// `encodeURIComponent(segment)` of a decoded segment (well-formed: it came from a decoding).
fn encode(segment: &[u16]) -> String {
    jsv::encode_uri_component(&JsStr::from_units(segment.to_vec())).unwrap_or_default()
}

/// requester.js `deny`: the client's diagnostic and the 403.
fn deny(operation: &str, reason: &str) -> Thrown {
    if !plant::on(Plant::DenyDiagnosticDropped) {
        record(&object(vec![
            ("type", s("lifecycle")),
            ("event", s("opencode_client")),
            (
                "payload",
                object(vec![
                    ("code", s("opencode_client_route_denied")),
                    ("generation", Value::Number(2.0)),
                    ("audience", s("server")),
                    ("operation", s(operation)),
                    ("reason", s(reason)),
                ]),
            ),
        ]));
    }
    client_error(
        "opencode_route_denied",
        403,
        &format!("{operation} is not allowed for this OpenCode client ({reason})"),
    )
}

/// What one request resolved to.
enum Answer {
    /// `null`: an allowed 404.
    Null,
    NoContent,
    Body(Value),
}

impl Answer {
    /// envelope.js `unwrapData`.
    fn data(&self) -> Value {
        match self {
            Answer::Null | Answer::NoContent => Value::Null,
            Answer::Body(body) => projection::unwrap_data(body),
        }
    }
}

/// One GET of the server audience: the route policy, the native web operation, the request and its answer.
fn get_request(stubs: &Stubs, operation: &str, path: &str, query: &[(&str, String)], allow_not_found: bool) -> Result<Answer, Thrown> {
    let segments = normalize(path).map_err(|reason| deny(operation, reason))?;
    if !known(&segments) {
        return Err(deny(operation, "route_unknown"));
    }
    let canonical: String = segments.iter().map(|segment| format!("/{}", encode(segment))).collect();
    let canonical = if canonical.is_empty() { "/".to_owned() } else { canonical };
    let search: Vec<String> = query.iter().map(|(key, value)| format!("{key}={value}")).collect();
    let target = if search.is_empty() {
        canonical
    } else {
        format!("{canonical}?{}", search.join("&"))
    };
    if !plant::on(Plant::WebOperationSkipped) {
        native(
            stubs,
            "withNativeWebOperation",
            vec![object(vec![("operation", s(operation)), ("method", s("GET")), ("path", s(&target))])],
        )?;
    }
    let mut headers = vec![("accept".to_owned(), "application/json".to_owned())];
    if !plant::on(Plant::AuthHeaderDropped) {
        headers.push(("Authorization".to_owned(), client::AUTHORIZATION.to_owned()));
    }
    let reply = wire::request(&stubs.opencode, "GET", &target, &headers, None, DEADLINE, None).map_err(|failure| match failure {
        wire::Failure::Timeout => client::timed_out(),
        wire::Failure::Transport => client::fetch_failed(),
    })?;
    let text = JsStr::from_utf8_lossy(&reply.body);
    let blank = jsv::is_blank(&text);
    let parsed = if blank { None } else { devryan_js_layer::js::parse(text.units()).ok() };
    if !(200..300).contains(&reply.status) {
        if allow_not_found && reply.status == 404 && !plant::on(Plant::NotFoundThrows) {
            return Ok(Answer::Null);
        }
        return Err(http_error(reply.status, &parsed.unwrap_or(Value::Undefined), &text, operation));
    }
    if blank {
        return Ok(Answer::NoContent);
    }
    match parsed {
        Some(value) => Ok(Answer::Body(value)),
        None => Err(client_error("opencode_invalid_response", 502, &format!("{operation} returned invalid JSON"))),
    }
}

/// `encodeURIComponent(String(id))` (a lone surrogate: the URIError).
fn encode_id(id: &JsStr) -> Result<String, Thrown> {
    jsv::encode_uri_component(id).ok_or_else(|| Thrown::error("URIError", "URI malformed"))
}

/// `readAllMessageRows(sessionID, options, 'sessions.message', targetID)`: the raw rows in seq order.
fn all_rows(stubs: &Stubs, session_path: &str, session: &JsStr, target: &JsStr) -> Result<Vec<Value>, Thrown> {
    let label = "sessions.message";
    let mut rows: Vec<Value> = Vec::new();
    let mut seen: Vec<JsStr> = Vec::new();
    let mut cursor: Option<JsStr> = None;
    for _ in 0..MAX_PAGES {
        let query = match &cursor {
            None => vec![("order", "desc".to_owned()), ("limit", PAGE_MAX.to_string())],
            Some(cursor) => vec![("cursor", form_encode(cursor)), ("limit", PAGE_MAX.to_string())],
        };
        let answer = get_request(stubs, label, &format!("{session_path}/message"), &query, false)?;
        let body = match &answer {
            Answer::Body(body) => body.clone(),
            Answer::NoContent => Value::Undefined,
            Answer::Null => Value::Null,
        };
        let (data, next) = projection::unwrap_page(&body)?;
        let count = data.len();
        rows.extend(data);
        if let Some(found) = rows.iter().position(|row| is_record(row) && as_str(get(row, "id")) == Some(target))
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

/// `URLSearchParams#toString` of one value (application/x-www-form-urlencoded, UTF-8).
pub fn form_encode(value: &JsStr) -> String {
    let mut out = String::new();
    for byte in devryan_config_text::js::to_utf8(value.units()) {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => out.push(char::from(byte)),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// `client.sessions.message(sessionID, messageID, { timeoutMs: 15000, allowNotFound: true })`: the v1 record (or
/// `Value::Null`), with the raw rows it was projected from (the shared projection keeps a tool part's status only;
/// src/group.rs reads the rest of a tool's state from its raw item).
pub fn message(stubs: &Stubs, session: &JsStr, message: &JsStr) -> Result<(Value, Vec<Value>), Thrown> {
    let units = message.units();
    let suffix: Vec<u16> = ":summary".encode_utf16().collect();
    let base = if units.ends_with(&suffix) {
        JsStr::from_units(units[..units.len() - suffix.len()].to_vec())
    } else {
        message.clone()
    };
    let session_path = format!("/api/session/{}", encode_id(session)?);
    let body = get_request(stubs, "sessions.message", &format!("{session_path}/message/{}", encode_id(&base)?), &[], true)?;
    if matches!(body, Answer::Null) {
        return Ok((Value::Null, Vec::new()));
    }
    let row = body.data();
    let info = get_request(stubs, "sessions.message", &session_path, &[], true)?;
    if matches!(info, Answer::Null) {
        return Ok((Value::Null, Vec::new()));
    }
    let info = info.data();
    let context = projection::session_message_context(&info).unwrap_or_else(|| projection::Context::bare(session));
    let reads_page = is_record(&row) && (jsv::is(get(&row, "type"), "assistant") || jsv::is(get(&row, "type"), "shell"));
    let rows = if reads_page && !plant::on(Plant::MessagePageSkipped) {
        all_rows(stubs, &session_path, session, &base)?
    } else {
        vec![row]
    };
    let records = projection::project_message_page(&rows, &context);
    let found = records
        .into_iter()
        .find(|record| as_str(jsv::at(record, &["info", "id"])) == Some(message))
        .unwrap_or(Value::Null);
    Ok((found, rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segments(path: &str) -> Result<Vec<String>, &'static str> {
        normalize(path).map(|list| list.iter().map(|segment| String::from_utf16_lossy(segment)).collect())
    }

    #[test]
    fn the_route_policy() {
        assert_eq!(
            segments("/api/session/ses_1/message/msg_1"),
            Ok(vec!["api".into(), "session".into(), "ses_1".into(), "message".into(), "msg_1".into()])
        );
        assert_eq!(
            segments("/api/session/ses_1/message/."),
            Ok(vec!["api".into(), "session".into(), "ses_1".into(), "message".into()])
        );
        assert_eq!(segments("/api/session/ses_1/message/.."), Err("dot_dot_segment"));
        assert_eq!(segments("/api/session/ses_1/message/msg%2Fa"), Err("encoded_separator"));
        assert_eq!(segments("/api/session/ses_1/message/msg%5Ca"), Err("backslash"));
        assert_eq!(segments("/api/session/ses_1/message/msg%01"), Err("control_character"));
        let long = format!("/api/session/ses_1/message/msg_{}", "m".repeat(4096));
        assert_eq!(segments(&long), Err("path_too_long"));
        let known_path = |path: &str| normalize(path).map(|list| known(&list)).unwrap_or(false);
        assert!(known_path("/api/session/ses_1/message/msg_1"));
        assert!(known_path("/api/session/ses_1/message"));
        assert!(known_path("/api/session/ses_1"));
        assert!(!known_path("/api/session/other/message/msg_1"));
        assert!(!known_path("/api/session/ses_1/message/abc"));
        assert_eq!(form_encode(&JsStr::from("/a b/é~")), "%2Fa+b%2F%C3%A9%7E");
    }
}
