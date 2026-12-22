//! The group's layers in the order startup-pipeline-runtime.js composes them (static-routes-runtime.js
//! `registerStaticRoutes`), the dist folder decided once at start (`DEVRYAN_DIST_DIR` trimmed and resolved, or
//! packages/web/dist of this checkout; `fs.existsSync`):
//!
//! - with the folder: express.static (src/statics.rs), then `GET /manifest.webmanifest` (pwa-manifest-routes.js;
//!   path-to-regexp 8: any letter case, an optional trailing slash, on the raw pathname), then
//!   `GET /^(?!\/api|.*\.(js|css|svg|png|jpg|jpeg|gif|ico|woff|woff2|ttf|eot|map)).*$/` (index.html through
//!   `res.sendFile`, `Cache-Control: no-cache` first);
//! - without it: that expression's GETs answer 404 `Static files not found. Please build the application first.`
//!
//! Anything else goes on to what the server composes after the group (Express's 404 page here; the harness never
//! sends such a request to a candidate). Express routes take HEAD where they take GET.

use std::sync::Mutex;

use devryan_js_layer::js::{JsObject, JsStr, Value};
use devryan_route_common::answer;
use devryan_route_common::body::{self, Body, Plan};
use devryan_route_common::http::{Headers, Response, pathname};
use devryan_route_common::order::Ticket;
use devryan_route_common::server::Exchange;
use devryan_route_plans::client::Stubs;
use devryan_route_plans::jsv::{self, get, object, s};
use devryan_route_plans::routes::JsonValue;

use crate::client;
use crate::directory;
use crate::jsx;
use crate::pathjs::{self, units};
use crate::plant::{self, Plant};
use crate::settings::{self, Settings};
use crate::statics::{self, Layer, NodeHeaders};

const DEFAULT_PWA_APP_NAME: &str = "DevRyan - AI Coding Assistant";
const NOT_BUILT: &str = "Static files not found. Please build the application first.";
const ASSET_EXTENSIONS: &[&str] = &["js", "css", "svg", "png", "jpg", "jpeg", "gif", "ico", "woff", "woff2", "ttf", "eot", "map"];
const CACHE_MS: f64 = 5000.0;

/// How the request's body is read: the shared parsers' plan (the group mounts none of its own).
pub fn plan(_method: &str, headers: &Headers, path: &str) -> Plan {
    body::plan(headers, path)
}

/// `/^(?!\/api|.*\.(js|css|…|map)).*$/` on the raw pathname (case-sensitive; `.` matches no line terminator).
pub fn client_route(path: &str) -> bool {
    if path.starts_with("/api") {
        return false;
    }
    let units = units(path);
    if units.iter().any(|unit| matches!(*unit, 0x0a | 0x0d | 0x2028 | 0x2029)) {
        return false;
    }
    !path
        .match_indices('.')
        .any(|(at, _)| ASSET_EXTENSIONS.iter().any(|extension| path[at + 1..].starts_with(extension)))
}

/// path-to-regexp 8's `/manifest.webmanifest` (not sensitive, not strict, to the end).
fn manifest_route(path: &str) -> bool {
    const ROUTE: &str = "/manifest.webmanifest";
    let path = if plant::on(Plant::ManifestStrictSlash) {
        path
    } else {
        path.strip_suffix('/').unwrap_or(path)
    };
    if plant::on(Plant::ManifestCaseSensitive) {
        path == ROUTE
    } else {
        path.eq_ignore_ascii_case(ROUTE)
    }
}

/// A query value of Node's `querystring.parse` (Express 5's `simple` parser).
#[derive(Clone, Debug, PartialEq)]
pub enum Query {
    One(JsStr),
    Many(Vec<JsStr>),
}

/// `querystring.unescape(text)`: decodeURIComponent, else the lenient byte decoding.
fn unescape(text: &[u16]) -> Vec<u16> {
    if let Ok(decoded) = devryan_config_text::js::decode_uri_component(text) {
        return decoded;
    }
    let hex = |unit: u16| char::from_u32(u32::from(unit)).and_then(|c| c.to_digit(16));
    let mut bytes: Vec<u8> = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if text[at] == u16::from(b'%')
            && let (Some(high), Some(low)) = (text.get(at + 1).copied().and_then(hex), text.get(at + 2).copied().and_then(hex))
        {
            bytes.push((high * 16 + low) as u8);
            at += 3;
            continue;
        }
        bytes.push(text[at] as u8);
        at += 1;
    }
    devryan_config_text::js::from_utf8(&bytes)
}

/// Node's `querystring.parse(search)` (`&`, `=`, `+` as a space, at most 1000 keys).
pub fn parse_query(search: &[u16]) -> Vec<(Vec<u16>, Query)> {
    let mut out: Vec<(Vec<u16>, Query)> = Vec::new();
    if search.is_empty() {
        return out;
    }
    for pair in search.split(|unit| *unit == u16::from(b'&')).take(1000) {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = match pair.iter().position(|unit| *unit == u16::from(b'=')) {
            Some(at) => (&pair[..at], &pair[at + 1..]),
            None => (pair, &[][..]),
        };
        let plus = |text: &[u16]| -> Vec<u16> { text.iter().map(|unit| if *unit == u16::from(b'+') { 0x20 } else { *unit }).collect() };
        let key = unescape(&plus(key));
        let value = JsStr::from_units(unescape(&plus(value)));
        match out.iter_mut().find(|(known, _)| *known == key) {
            Some((_, Query::One(first))) => {
                let first = first.clone();
                if let Some(entry) = out.iter_mut().find(|(known, _)| *known == key) {
                    entry.1 = Query::Many(vec![first, value]);
                }
            }
            Some((_, Query::Many(list))) => list.push(value),
            None => out.push((key, Query::One(value))),
        }
    }
    out
}

/// `req.query[name]` as a JavaScript value.
pub fn query_value(query: &[(Vec<u16>, Query)], name: &str) -> Value {
    let name = units(name);
    match query.iter().find(|(key, _)| *key == name).map(|(_, value)| value) {
        None => Value::Undefined,
        Some(Query::One(text)) => Value::String(text.clone()),
        Some(Query::Many(list)) if plant::on(Plant::QueryArrayLast) => Value::String(list.last().cloned().unwrap_or_default()),
        Some(Query::Many(list)) => Value::Array(list.iter().cloned().map(Value::String).collect()),
    }
}

fn cut(text: &JsStr, length: usize) -> JsStr {
    JsStr::from_units(text.units()[..text.len().min(length)].to_vec())
}

/// The manifest's `normalizeDirectory(value)`.
fn normalize_directory(value: &Value) -> Vec<u16> {
    let Value::String(text) = value else { return Vec::new() };
    let trimmed = devryan_config_text::js::trim(text.units());
    if trimmed.is_empty() {
        return Vec::new();
    }
    let normalized: Vec<u16> = trimmed
        .iter()
        .map(|unit| if *unit == u16::from(b'\\') { u16::from(b'/') } else { *unit })
        .collect();
    if normalized == [u16::from(b'/')] {
        return normalized;
    }
    let end = normalized.iter().rposition(|unit| *unit != u16::from(b'/')).map_or(0, |at| at + 1);
    normalized[..end].to_vec()
}

/// The manifest's `filterSessionsByDirectory(sessions, directory)`.
fn filter_by_directory(sessions: &[Value], directory: &JsStr) -> Vec<Value> {
    let wanted = normalize_directory(&Value::String(directory.clone()));
    if wanted.is_empty() {
        return sessions.to_vec();
    }
    let root = wanted == [u16::from(b'/')];
    let mut prefix = wanted.clone();
    if !root {
        prefix.push(u16::from(b'/'));
    }
    sessions
        .iter()
        .filter(|session| {
            let directory = normalize_directory(get(session, "directory"));
            !directory.is_empty() && (directory == wanted || (!root && directory.starts_with(&prefix)))
        })
        .cloned()
        .collect()
}

fn icon(src: &str, sizes: &str, purpose: Option<&str>) -> Value {
    let mut members = vec![("src", s(src)), ("sizes", s(sizes)), ("type", s("image/png"))];
    if let Some(purpose) = purpose {
        members.push(("purpose", s(purpose)));
    }
    object(members)
}

/// One cached shortcut list: its directory key, when it was made and its shortcuts.
type CacheEntry = (Vec<u16>, f64, Vec<Value>);

/// The group on its data root.
pub struct PwaStatic {
    stubs: Stubs,
    settings: Settings,
    /// The resolved dist folder when it existed at start.
    dist: Option<Vec<u16>>,
    /// The shortcuts per directory key: when they were made and what they were.
    cache: Mutex<Vec<CacheEntry>>,
}

/// `resolveDistPath()`.
fn dist_path() -> Vec<u16> {
    let env = std::env::var_os("DEVRYAN_DIST_DIR").map(pathjs::from_os).unwrap_or_default();
    let env = devryan_config_text::js::trim(&env);
    if !env.is_empty() {
        return pathjs::resolve(&[env]);
    }
    // `path.join(__dirname, '..', 'dist')` with __dirname packages/web/server of this checkout.
    let manifest_dir = units(env!("CARGO_MANIFEST_DIR"));
    pathjs::join(&[&manifest_dir, &units("../../../web/dist")])
}

impl PwaStatic {
    pub fn new(data_root: &str, stubs: Stubs) -> Self {
        let home = std::env::var_os("HOME").map(pathjs::from_os).unwrap_or_default();
        let dist = dist_path();
        let exists = pathjs::to_os(&dist).is_some_and(|os| std::fs::metadata(os).is_ok());
        PwaStatic {
            stubs,
            settings: Settings::new(&units(data_root), &home),
            dist: exists.then_some(dist),
            cache: Mutex::new(Vec::new()),
        }
    }

    pub fn handle(&self, exchange: &Exchange, body: Result<Body<JsonValue>, body::Refusal>, envelope: Result<(), String>, ticket: &Ticket) -> Response {
        // The group's writes are its settings file's; its requests are taken one at a time in their order anyway.
        ticket.release();
        let Exchange { method, target, headers } = *exchange;
        let path = pathname(target);
        if let Err(refusal) = body {
            return answer::page(method, refusal.status, &refusal.message);
        }
        if let Err(message) = envelope {
            return answer::json(method, headers, 400, answer::error_body(&message));
        }
        let gets = method == "GET" || method == "HEAD";
        let Some(dist) = &self.dist else {
            if gets && client_route(path) {
                let body = NOT_BUILT.as_bytes().to_vec();
                let mut out = NodeHeaders::default();
                out.set("Content-Type", "text/html; charset=utf-8");
                out.set("Content-Length", body.len().to_string());
                out.set("ETag", answer::weak_etag(&body));
                return statics::respond(method, if plant::on(Plant::NoDist200) { 200 } else { 404 }, out, body);
            }
            return tail(method, path);
        };
        if let Layer::Answer(response) = statics::serve_static(method, target, headers, dist) {
            return response;
        }
        if gets && manifest_route(path) {
            return self.manifest(method, target, headers);
        }
        if gets
            && client_route(path)
            && let Layer::Answer(response) = statics::send_index_file(method, headers, dist)
        {
            return response;
        }
        tail(method, path)
    }

    /// `GET /manifest.webmanifest`.
    fn manifest(&self, method: &str, target: &str, headers: &Headers) -> Response {
        let search: Vec<u16> = target.find('?').map(|at| units(&target[at + 1..])).unwrap_or_default();
        let query = parse_query(&search);
        let names = ["pwa_name", "app_name", "appName"].map(|name| query_value(&query, name));
        let has_override = names.iter().any(|value| matches!(value, Value::String(_)));
        let raw = names.iter().find(|value| matches!(value, Value::String(_))).cloned().unwrap_or_else(|| s(""));
        let query_name = settings::normalize_pwa_app_name(&raw, "");
        let orientation = query_value(&query, "orientation");
        let has_orientation = matches!(orientation, Value::String(_));
        let query_orientation = settings::normalize_pwa_orientation(&orientation, "system");
        let (stored_name, stored_orientation) = match self.settings.read_migrated() {
            Ok(stored) => (
                settings::normalize_pwa_app_name(get(&stored, "pwaAppName"), ""),
                settings::normalize_pwa_orientation(get(&stored, "pwaOrientation"), "system"),
            ),
            Err(_) => (JsStr::new(), "system".to_owned()),
        };
        let chosen = if has_override { query_name } else { stored_name };
        let app_name = if chosen.is_empty() { JsStr::from(DEFAULT_PWA_APP_NAME) } else { chosen };
        let orientation = if has_orientation { query_orientation } else { stored_orientation };
        let manifest_orientation = match orientation.as_str() {
            "portrait" | "landscape" if plant::on(Plant::OrientationUnmapped) => Some(orientation.clone()),
            "portrait" => Some("portrait-primary".to_owned()),
            "landscape" => Some("landscape-primary".to_owned()),
            _ => None,
        };
        let short_name = if plant::on(Plant::ShortNameUncut) {
            app_name.clone()
        } else {
            cut(&app_name, 30)
        };
        let directory_query = query_value(&query, "directory");
        let directory_query = match &directory_query {
            Value::Array(list) => list.first().cloned().unwrap_or(Value::Undefined),
            other => other.clone(),
        };
        let recent = self.shortcuts(headers.get("x-opencode-directory"), &directory_query);

        let mut manifest = JsObject::new();
        manifest.set("name", Value::String(app_name));
        manifest.set("short_name", Value::String(short_name));
        manifest.set("description", s("Web interface companion for OpenCode AI coding agent"));
        manifest.set("id", s("/"));
        manifest.set("start_url", s("/"));
        manifest.set("scope", s("/"));
        manifest.set("display", s("standalone"));
        manifest.set("display_override", Value::Array(vec![s("window-controls-overlay")]));
        manifest.set("background_color", s("#151313"));
        manifest.set("theme_color", s("#edb449"));
        if let Some(orientation) = manifest_orientation {
            manifest.set("orientation", s(&orientation));
        }
        manifest.set(
            "icons",
            Value::Array(vec![
                icon("/pwa-192.png", "192x192", Some("any")),
                icon("/pwa-512.png", "512x512", Some("any")),
                icon("/pwa-maskable-192.png", "192x192", Some("any maskable")),
                icon("/pwa-maskable-512.png", "512x512", Some("any maskable")),
                icon("/apple-touch-icon-180x180.png", "180x180", Some("any")),
                icon("/apple-touch-icon-152x152.png", "152x152", Some("any")),
                icon("/favicon-32.png", "32x32", None),
                icon("/favicon-16.png", "16x16", None),
            ]),
        );
        let mut shortcuts = vec![object(vec![
            ("name", s("Appearance Settings")),
            ("short_name", s("Settings")),
            ("description", s("Open appearance settings")),
            ("url", s("/?settings=appearance")),
            ("icons", Value::Array(vec![icon("/pwa-192.png", "192x192", None)])),
        ])];
        shortcuts.extend(recent);
        manifest.set("shortcuts", Value::Array(shortcuts));
        manifest.set("categories", Value::Array(vec![s("developer"), s("tools"), s("productivity")]));
        manifest.set("lang", s("en"));
        let body = jsv::json(&Value::Object(manifest));

        // res.setHeader('Cache-Control', …); res.type(…); res.send(text): Content-Length, ETag, req.fresh.
        let etag = answer::weak_etag(&body);
        let mut out = NodeHeaders::default();
        if !plant::on(Plant::ManifestCacheable) {
            out.set("Cache-Control", "no-store, must-revalidate");
        }
        out.set("Content-Type", "application/manifest+json; charset=utf-8");
        out.set("Content-Length", body.len().to_string());
        out.set("ETag", etag.clone());
        let never = devryan_route_common::plant::on(devryan_route_common::plant::Plant::NeverNotModified);
        if !never && answer::fresh(headers, &etag) {
            out.remove("Content-Type");
            out.remove("Content-Length");
            out.remove("Transfer-Encoding");
            return statics::respond(method, 304, out, Vec::new());
        }
        statics::respond(method, 200, out, body)
    }

    /// `getRecentPwaSessionShortcuts(req)`.
    fn shortcuts(&self, header: Option<&[u16]>, directory_query: &Value) -> Vec<Value> {
        let now = devryan_route_common::fsjs::now_ms();
        let directory = directory::resolve(&self.settings, header, Some(directory_query)).unwrap_or(None);
        let key = match &directory {
            Some(directory) => {
                let mut key = units("dir:");
                key.extend_from_slice(directory.units());
                key
            }
            None => units("global"),
        };
        if !plant::on(Plant::ShortcutCacheOff) {
            let cache = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((_, at, data)) = cache.iter().find(|(known, _, _)| *known == key)
                && now - at < CACHE_MS
            {
                return data.clone();
            }
        }
        let data = self.read_shortcuts(directory.as_ref()).unwrap_or_default();
        let mut cache = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match cache.iter_mut().find(|(known, _, _)| *known == key) {
            Some(entry) => *entry = (key, now, data.clone()),
            None => cache.push((key, now, data.clone())),
        }
        data
    }

    /// `listSessions(directory)`: a client error with a status is an empty list.
    fn list(&self, directory: Option<&JsStr>) -> Result<Vec<Value>, ()> {
        match client::sessions_list(&self.stubs, directory.filter(|directory| !directory.is_empty())) {
            Ok(sessions) => Ok(sessions),
            Err(thrown) if client::error_status(&thrown) > 0.0 && !plant::on(Plant::ListStatusThrows) => Ok(Vec::new()),
            Err(_) => Err(()),
        }
    }

    /// The `try` of `getRecentPwaSessionShortcuts`: `Err` is its `catch` (an empty list, cached).
    fn read_shortcuts(&self, directory: Option<&JsStr>) -> Result<Vec<Value>, ()> {
        let payload = match directory {
            Some(directory) => {
                let scoped = self.list(Some(directory))?;
                let filtered = filter_by_directory(&scoped, directory);
                if !filtered.is_empty() || plant::on(Plant::GlobalFallbackSkipped) {
                    filtered
                } else {
                    let global = self.list(None)?;
                    let filtered = filter_by_directory(&global, directory);
                    if filtered.is_empty() { global } else { filtered }
                }
            }
            None => self.list(None)?,
        };
        let mut seen: Vec<JsStr> = Vec::new();
        let mut rows: Vec<(JsStr, JsStr, f64)> = Vec::new();
        for item in &payload {
            if !jsx::is_object(item) {
                continue;
            }
            let id = match get(item, "id") {
                Value::String(text) => cut(&jsx::trim(text), 160),
                _ => JsStr::new(),
            };
            if id.is_empty() || seen.contains(&id) {
                continue;
            }
            seen.push(id.clone());
            let fallback = format!("Session {}", rows.len() + 1);
            let title = settings::normalize_pwa_app_name(get(item, "title"), &fallback);
            let title = if plant::on(Plant::TitleUncut) { title } else { cut(&title, 48) };
            let time = get(item, "time");
            let updated_at = jsx::finite(get(time, "updated")).or_else(|| jsx::finite(get(time, "created"))).unwrap_or(0.0);
            rows.push((id, title, updated_at));
        }
        rows.sort_by(|a, b| {
            let difference = b.2 - a.2;
            difference.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
        });
        let take = if plant::on(Plant::FourShortcuts) { 4 } else { 3 };
        let mut shortcuts = Vec::new();
        for (id, title, _) in rows.into_iter().take(take) {
            let encoded = if plant::on(Plant::SessionUrlUnencoded) {
                id.to_string_lossy()
            } else {
                jsv::encode_uri_component(&id).ok_or(())?
            };
            shortcuts.push(object(vec![
                ("name", Value::String(title.clone())),
                ("short_name", Value::String(cut(&title, 32))),
                ("description", s("Open recent session")),
                ("url", s(&format!("/?session={encoded}"))),
                ("icons", Value::Array(vec![icon("/pwa-192.png", "192x192", None)])),
            ]));
        }
        Ok(shortcuts)
    }
}

/// What the server composes after the group: Express's 404 page (never sent to a candidate by the harness).
fn tail(method: &str, path: &str) -> Response {
    answer::page(method, 404, &format!("Cannot {method} {path}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_and_queries() {
        assert!(client_route("/"));
        assert!(client_route("/settings/deep/link"));
        assert!(client_route("/.hidden"));
        assert!(!client_route("/apiary"));
        assert!(!client_route("/data.json"));
        assert!(!client_route("/assets/app.js.map"));
        assert!(client_route("/UPPER.JS"));
        assert!(client_route("/manifest.webmanifest"));
        assert!(manifest_route("/MANIFEST.WEBMANIFEST/"));
        assert!(!manifest_route("/manifest.webm%61nifest"));
        assert!(!manifest_route("//manifest.webmanifest"));
        let query = parse_query(&units("pwa_name=a&pwa_name=b&app_name=Second&x=%E0%A4%A&y=a+b"));
        assert_eq!(query_value(&query, "pwa_name"), Value::Array(vec![s("a"), s("b")]));
        assert_eq!(query_value(&query, "app_name"), s("Second"));
        assert_eq!(query_value(&query, "y"), s("a b"));
        assert!(matches!(query_value(&query, "x"), Value::String(_)));
        assert_eq!(normalize_directory(&s(" C:\\a\\b\\ ")), units("C:/a/b"));
        assert_eq!(normalize_directory(&s("/")), units("/"));
    }
}
