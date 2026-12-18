//! The group's four routes as project-icon-routes.js registers them (Express 5, path-to-regexp 8: any letter case,
//! an optional trailing slash, the parameter one raw segment, `decodeURIComponent`-decoded; HEAD taken by GET):
//!
//! - `GET /api/projects/:projectId/icon`: the project from the migrated settings, the store's `resolveIcon` (under its
//!   lock), then the candidate files read outside the lock (the manifest's file, else the one the metadata's type
//!   names, then every type); the type from the manifest, the metadata, then the extension; an SVG themed by `theme`
//!   and `iconColor`; `res.send` (Content-Type and Cache-Control first, then Content-Length, the weak ETag, 304);
//! - `PUT …/icon`: `parseProjectIconDataUrl(req.body?.dataUrl)`, then the project, then the store's `replaceIcon`
//!   with `persistMetadata` (the projects read before the lock, mapped, through `persistSettings`);
//! - `DELETE …/icon`: the store's `deleteIcon`;
//! - `POST …/icon/discover`: `force === true`, the custom-icon skip, the fs search for a favicon, `replaceIcon` with
//!   `source: 'auto'`, `discoveredPath`.
//!
//! The projects come from the settings read outside the store's lock, as the JavaScript reads them (`resolveProjectById`
//! before `runExclusive`): two writes on two projects that overlap can lose the first one's metadata there too; it is
//! reproduced, not fixed. A request waits for its turn (its ticket) before that read and gives the turn back after
//! it. Anything else goes to what the server composes after the group (never sent to a candidate by the harness).

use devryan_js_layer::js::{JsObject, JsStr, Value};
use devryan_route_common::answer;
use devryan_route_common::body::{self, Body, Plan};
use devryan_route_common::http::{Headers, Response, pathname};
use devryan_route_common::order::Ticket;
use devryan_route_common::qs::Q;
use devryan_route_common::server::Exchange;
use devryan_route_plans::jsv::{self, get, object, s};
use devryan_route_plans::routes::JsonValue;
use devryan_route_pwa_static::fsx::{self, Failure};
use devryan_route_pwa_static::group::{parse_query, query_value};
use devryan_route_pwa_static::icons;
use devryan_route_pwa_static::jsx;
use devryan_route_pwa_static::pathjs::{self, units};
use devryan_route_pwa_static::settings::Settings;
use devryan_route_pwa_static::statics::{self, NodeHeaders};

use crate::data_url::{self, MAX_BYTES, Parsed};
use crate::plant::{self, Plant};
use crate::search;
use crate::store::{self, Icon, Project};
use crate::svg;

const CACHE_CONTROL: &str = "public, max-age=31536000, immutable";
const FAVICON_EXTENSIONS: &[&str] = &["ico", "png", "svg", "jpg", "jpeg", "webp"];

/// How the request's body is read: the shared parsers' plan (the group mounts none of its own).
pub fn plan(_method: &str, headers: &Headers, path: &str) -> Plan {
    body::plan(headers, path)
}

/// Which route a path is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Icon,
    Discover,
}

/// The route of a path and its raw parameter (`/api/projects/:projectId/icon` or `…/icon/discover`).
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
    let (route, id) = match segments.as_slice() {
        [empty, api, projects, id, icon] if empty.is_empty() && same(api, "api") && same(projects, "projects") && same(icon, "icon") => (Route::Icon, id),
        [empty, api, projects, id, icon, discover]
            if empty.is_empty() && same(api, "api") && same(projects, "projects") && same(icon, "icon") && same(discover, "discover") =>
        {
            (Route::Discover, id)
        }
        _ => return None,
    };
    (!id.is_empty()).then_some((route, *id))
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

/// `req.params.projectId.trim()` (`None`: the parameter's `decodeURIComponent` throws).
fn project_id(raw: &str) -> Option<JsStr> {
    let raw = units(raw);
    let decoded = if plant::on(Plant::ParamUndecoded) {
        raw
    } else {
        devryan_config_text::js::decode_uri_component(&raw).ok()?
    };
    Some(if plant::on(Plant::IdUntrimmed) {
        JsStr::from_units(decoded)
    } else {
        JsStr::from_units(devryan_config_text::js::trim(&decoded).to_vec())
    })
}

/// `{ error: message }` with `status`.
fn error(method: &str, headers: &Headers, status: u16, message: &str) -> Response {
    answer::json(method, headers, status, answer::error_body(message))
}

/// `error?.message || fallback`.
fn message_of<'a>(failure: &'a Failure, fallback: &'a str) -> &'a str {
    match failure.message.as_deref() {
        Some(message) if !message.is_empty() && !plant::on(Plant::ErrorMessageGeneric) => message,
        _ => fallback,
    }
}

/// `/(^|\/)favicon\.(ico|png|svg|jpg|jpeg|webp)$/i` on a path's text.
fn favicon_named(path: &[u16]) -> bool {
    FAVICON_EXTENSIONS.iter().any(|extension| {
        let tail: Vec<u16> = units(&format!("favicon.{extension}"));
        if path.len() < tail.len() {
            return false;
        }
        let at = path.len() - tail.len();
        let same = path[at..]
            .iter()
            .zip(&tail)
            .all(|(a, b)| u8::try_from(*a).is_ok_and(|a| a.eq_ignore_ascii_case(&(*b as u8))));
        same && (at == 0 || path[at - 1] == u16::from(b'/'))
    })
}

/// The project a request names: the sanitized projects of the migrated settings and the one whose id is `id`.
struct Found {
    projects: Vec<Value>,
    project: Value,
    id: JsStr,
}

impl Found {
    fn store_project(&self) -> Project<'_> {
        Project {
            id: &self.id,
            path: get(&self.project, "path"),
        }
    }
}

/// The group on its data root.
pub struct ProjectIcons {
    settings: Settings,
}

impl ProjectIcons {
    pub fn new(data_root: &str) -> Self {
        let home = std::env::var_os("HOME").map(pathjs::from_os).unwrap_or_default();
        ProjectIcons {
            settings: Settings::new(&units(data_root), &home),
        }
    }

    fn store(&self) -> &icons::IconStore {
        self.settings.icons()
    }

    pub fn handle(&self, exchange: &Exchange, body: Result<Body<JsonValue>, body::Refusal>, envelope: Result<(), String>, ticket: &Ticket) -> Response {
        let response = self.route(exchange, body, envelope, ticket);
        ticket.release();
        response
    }

    fn route(&self, exchange: &Exchange, body: Result<Body<JsonValue>, body::Refusal>, envelope: Result<(), String>, ticket: &Ticket) -> Response {
        let Exchange { method, target, headers } = *exchange;
        let path = pathname(target);
        let decoded = match body {
            Ok(decoded) => decoded,
            Err(refusal) => return answer::page(method, refusal.status, &refusal.message),
        };
        if let Err(message) = envelope {
            return error(method, headers, 400, &message);
        }
        let matched = route(path).filter(|(route, _)| match route {
            Route::Icon => matches!(method, "GET" | "HEAD" | "PUT" | "DELETE"),
            Route::Discover => method == "POST",
        });
        let Some((route, raw)) = matched else {
            return answer::page(method, 404, &format!("Cannot {method} {path}"));
        };
        let Some(id) = project_id(raw) else {
            return answer::page(method, 400, "Bad Request");
        };
        if id.is_empty() {
            return error(method, headers, 400, "projectId is required");
        }
        let body = request_body(decoded);
        match (route, method) {
            (Route::Icon, "GET" | "HEAD") => self.get(method, target, headers, id, ticket),
            (Route::Icon, "PUT") => self.put(method, headers, id, &body, ticket),
            (Route::Icon, _) => self.delete(method, headers, id, ticket),
            (Route::Discover, _) => self.discover(method, headers, id, &body, ticket),
        }
    }

    /// `resolveProjectById(req, projectId)` (no managed runtime: settings projects only), in the request's turn.
    fn resolve(&self, id: JsStr, ticket: &Ticket) -> fsx::Result<Option<Found>> {
        ticket.wait();
        let read = self.settings.read_migrated();
        ticket.release();
        let settings = read?;
        let projects = self.settings.sanitize_projects(get(&settings, "projects")).unwrap_or_default();
        let project = projects.iter().find(|project| jsv::as_str(get(project, "id")) == Some(&id)).cloned();
        Ok(project.map(|project| Found { projects, project, id }))
    }

    /// `persistProjectIconImage({ projects, projectId, iconImage })`, as the answer's `{ project, settings }`.
    fn persist_metadata(&self, found: &Found, icon_image: Value) -> fsx::Result<Value> {
        let next: Vec<Value> = found
            .projects
            .iter()
            .map(|entry| {
                if jsv::as_str(get(entry, "id")) == Some(&found.id) {
                    icons::with_member(entry, "iconImage", icon_image.clone())
                } else {
                    entry.clone()
                }
            })
            .collect();
        let settings = self.settings.persist_settings(&object(vec![("projects", Value::Array(next))]))?;
        let project = match get(&settings, "projects") {
            Value::Array(list) => list.iter().find(|entry| jsv::as_str(get(entry, "id")) == Some(&found.id)).cloned(),
            _ => None,
        };
        Ok(object(vec![("project", project.unwrap_or(Value::Null)), ("settings", settings)]))
    }

    // ------------------------------------------------------------------ GET
    fn get(&self, method: &str, target: &str, headers: &Headers, id: JsStr, ticket: &Ticket) -> Response {
        const LOAD_FAILED: &str = "Failed to load project icon";
        let found = match self.resolve(id, ticket) {
            Ok(Some(found)) => found,
            Ok(None) => return error(method, headers, 404, "Project not found"),
            Err(_) => return error(method, headers, 500, LOAD_FAILED),
        };
        let resolved = match store::resolve_icon(self.store(), found.store_project()) {
            Ok(resolved) => resolved,
            Err(_) => return error(method, headers, 500, LOAD_FAILED),
        };
        let metadata_mime = match &resolved {
            Some(resolved) => data_url::normalize_mime(&Value::String(resolved.mime.clone())),
            None if plant::on(Plant::MetadataMimeIgnored) => None,
            None => data_url::normalize_mime(get(get(&found.project, "iconImage"), "mime")),
        };
        let path_for = |mime: &str| {
            self.store().file(&units(&format!(
                "{}.{}",
                icons::base_name(found.id.units()),
                data_url::extension_of(mime).unwrap_or_default()
            )))
        };
        let preferred = match &resolved {
            Some(resolved) => Some(resolved.file_path.clone()),
            None => metadata_mime.map(path_for),
        };
        let all = self.store().candidate_paths(found.id.units());
        let candidates: Vec<Vec<u16>> = match preferred {
            Some(preferred) => std::iter::once(preferred.clone())
                .chain(all.into_iter().filter(|candidate| *candidate != preferred))
                .collect(),
            None => all,
        };

        let search: Vec<u16> = target.find('?').map(|at| units(&target[at + 1..])).unwrap_or_default();
        let query = parse_query(&search);
        let first = |value: Value| match &value {
            Value::Array(list) if plant::on(Plant::ThemeArrayLast) => list.last().cloned().unwrap_or(Value::Undefined),
            Value::Array(list) => list.first().cloned().unwrap_or(Value::Undefined),
            _ => value,
        };
        let variant = svg::theme_variant(&first(query_value(&query, "theme")));
        let color = svg::icon_color(&first(query_value(&query, "iconColor")));

        for icon_path in candidates {
            match fsx::read(&icon_path) {
                Ok(data) => {
                    let extension = jsx::to_lower(pathjs::extname(&icon_path).get(1..).unwrap_or_default());
                    let extension_mime = if plant::on(Plant::ExtensionMimeIgnored) {
                        None
                    } else {
                        data_url::mime_of_extension(&extension)
                    };
                    let mime = metadata_mime.or(extension_mime).unwrap_or("application/octet-stream");
                    let svg = mime == "image/svg+xml";
                    let content_type = if svg && !plant::on(Plant::SvgWithoutCharset) {
                        "image/svg+xml; charset=utf-8"
                    } else {
                        mime
                    };
                    let themed = svg && (variant.is_some() || (color.is_some() && !plant::on(Plant::ColorWithoutThemeIgnored)));
                    let body = if themed { svg::themed(&data, variant, color.as_deref()) } else { data };
                    return send(method, headers, content_type, body);
                }
                Err(Failure { enoent: true, .. }) => {}
                Err(_) if plant::on(Plant::ReadErrorSkipped) => {}
                // console.warn('Failed to read project icon:', error)
                Err(_) => return error(method, headers, 500, "Failed to read project icon"),
            }
        }
        error(method, headers, 404, "Project icon not found")
    }

    // ------------------------------------------------------------------ PUT
    fn put(&self, method: &str, headers: &Headers, id: JsStr, body: &Value, ticket: &Ticket) -> Response {
        const FAILED: &str = "Failed to upload project icon";
        let (mime, bytes) = match data_url::parse(get(body, "dataUrl")) {
            Parsed::Icon { mime, bytes } => (mime, bytes),
            Parsed::Refused(message) => return error(method, headers, 400, message),
        };
        let found = match self.resolve(id, ticket) {
            Ok(Some(found)) => found,
            Ok(None) => return error(method, headers, 404, "Project not found"),
            Err(failure) => return error(method, headers, 500, message_of(&failure, FAILED)),
        };
        let icon = Icon {
            mime,
            source: "custom",
            updated_at: devryan_route_common::fsjs::now_ms().floor(),
            bytes: &bytes,
        };
        match store::replace_icon(self.store(), found.store_project(), &icon, |icon_image| {
            self.persist_metadata(&found, icon_image)
        }) {
            Ok(answer) => answer::json(method, headers, 200, jsv::json(&answer)),
            // console.warn('Failed to upload project icon:', error)
            Err(failure) => error(method, headers, 500, message_of(&failure, FAILED)),
        }
    }

    // ------------------------------------------------------------------ DELETE
    fn delete(&self, method: &str, headers: &Headers, id: JsStr, ticket: &Ticket) -> Response {
        const FAILED: &str = "Failed to remove project icon";
        let found = match self.resolve(id, ticket) {
            Ok(Some(found)) => found,
            Ok(None) => return error(method, headers, 404, "Project not found"),
            Err(failure) => return error(method, headers, 500, message_of(&failure, FAILED)),
        };
        match store::delete_icon(self.store(), found.store_project(), |icon_image| self.persist_metadata(&found, icon_image)) {
            Ok(answer) => answer::json(method, headers, 200, jsv::json(&answer)),
            // console.warn('Failed to remove project icon:', error)
            Err(failure) => error(method, headers, 500, message_of(&failure, FAILED)),
        }
    }

    // ------------------------------------------------------------------ POST discover
    fn discover(&self, method: &str, headers: &Headers, id: JsStr, body: &Value, ticket: &Ticket) -> Response {
        const FAILED: &str = "Failed to discover project icon";
        let found = match self.resolve(id, ticket) {
            Ok(Some(found)) => found,
            Ok(None) => return error(method, headers, 404, "Project not found"),
            Err(failure) => return error(method, headers, 500, message_of(&failure, FAILED)),
        };
        let force_value = get(body, "force");
        let force = if plant::on(Plant::ForceTruthy) {
            jsv::truthy(force_value)
        } else {
            matches!(force_value, Value::Bool(true))
        };
        let custom = jsv::is(get(get(&found.project, "iconImage"), "source"), "custom");
        if custom && !force && !plant::on(Plant::CustomSkipIgnored) {
            let answer = object(vec![
                ("project", found.project.clone()),
                ("skipped", Value::Bool(true)),
                ("reason", s("custom-icon-present")),
            ]);
            return answer::json(method, headers, 200, jsv::json(&answer));
        }

        let root = match get(&found.project, "path") {
            Value::String(path) => path.units().to_vec(),
            other => other.to_js_string().into_units(),
        };
        let mut favicons: Vec<search::Found> = search::search(&root, 200, &units("favicon"))
            .into_iter()
            .filter(|entry| favicon_named(&entry.path))
            .collect();
        if plant::on(Plant::LongestPathFirst) {
            favicons.sort_by_key(|entry| std::cmp::Reverse(entry.path.len()));
        } else {
            favicons.sort_by_key(|entry| entry.path.len());
        }
        let Some(selected) = favicons.into_iter().next() else {
            return error(method, headers, 404, "No favicon found in project");
        };
        let extension = jsx::to_lower(pathjs::extname(&selected.path).get(1..).unwrap_or_default());
        let mime = if plant::on(Plant::JpegAccepted) && extension.iter().copied().eq("jpeg".encode_utf16()) {
            Some("image/jpeg")
        } else {
            data_url::mime_of_extension(&extension)
        };
        let Some(mime) = mime else {
            return error(method, headers, 415, "Unsupported favicon format");
        };
        let bytes = match fsx::read_worded(&selected.path) {
            Ok(bytes) => bytes,
            // console.warn('Failed to discover project icon:', error)
            Err(failure) => return error(method, headers, 500, message_of(&failure, FAILED)),
        };
        if bytes.is_empty() {
            return error(method, headers, 400, "Discovered icon is empty");
        }
        if bytes.len() > MAX_BYTES {
            return error(method, headers, 400, "Discovered icon exceeds size limit (5 MB)");
        }
        let icon = Icon {
            mime,
            source: if plant::on(Plant::AutoSourceAsCustom) { "custom" } else { "auto" },
            updated_at: devryan_route_common::fsjs::now_ms().floor(),
            bytes: &bytes,
        };
        match store::replace_icon(self.store(), found.store_project(), &icon, |icon_image| {
            self.persist_metadata(&found, icon_image)
        }) {
            Ok(mut answer) => {
                if !plant::on(Plant::DiscoveredPathDropped)
                    && let Value::Object(members) = &mut answer
                {
                    members.set("discoveredPath", Value::String(JsStr::from_units(selected.path)));
                }
                answer::json(method, headers, 200, jsv::json(&answer))
            }
            Err(failure) => error(method, headers, 500, message_of(&failure, FAILED)),
        }
    }
}

/// `res.setHeader('Content-Type', type); res.setHeader('Cache-Control', …); res.send(body)`: Content-Length, the
/// weak ETag, and `req.fresh` (a 304 drops the type, the length and the body; HEAD the body).
fn send(method: &str, request: &Headers, content_type: &str, body: Vec<u8>) -> Response {
    let etag = answer::weak_etag(&body);
    let mut out = NodeHeaders::default();
    out.set("Content-Type", content_type);
    if !plant::on(Plant::IconCacheMutable) {
        out.set("Cache-Control", CACHE_CONTROL);
    }
    out.set("Content-Length", body.len().to_string());
    out.set("ETag", etag.clone());
    let never = devryan_route_common::plant::on(devryan_route_common::plant::Plant::NeverNotModified);
    if !never && answer::fresh(request, &etag) {
        out.remove("Content-Type");
        out.remove("Content-Length");
        out.remove("Transfer-Encoding");
        return statics::respond(method, 304, out, Vec::new());
    }
    statics::respond(method, 200, out, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes() {
        assert_eq!(route("/api/projects/p/icon"), Some((Route::Icon, "p")));
        assert_eq!(route("/API/Projects/p/ICON/"), Some((Route::Icon, "p")));
        assert_eq!(route("/api/projects/p/icon/Discover"), Some((Route::Discover, "p")));
        assert_eq!(route("/api/projects//icon"), None);
        assert_eq!(route("/api//projects/p/icon"), None);
        assert_eq!(route("/api/projects/p/ic%6Fn"), None);
        assert_eq!(route("/api/projects/p/icon//"), None);
        assert_eq!(project_id(" %20path%5Fx%09").map(|id| id.to_string_lossy()), Some("path_x".to_owned()));
        assert_eq!(project_id("%E0%A4%A"), None);
    }

    #[test]
    fn favicon_names() {
        let named = |text: &str| favicon_named(&units(text));
        assert!(named("/s/plain/favicon.svg"));
        assert!(named("/s/upper/FAVICON.PNG"));
        assert!(named("favicon.jpeg"));
        assert!(!named("/s/fuzzy/xfavicon.png"));
        assert!(!named("/s/none/favicon.gif"));
        assert!(!named("/s/none/favicon.png.bak"));
        assert!(named("/s/fuzzy/sub/favicon.PnG"));
    }
}
