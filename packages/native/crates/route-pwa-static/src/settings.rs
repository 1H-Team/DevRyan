//! The server's settings read with its migrations, as pwa-static-composition.mjs composes it:
//! `readSettingsFromDiskMigrated` of packages/web/server/lib/opencode/settings-runtime.js on
//! `<data root>/settings.json`, with the pieces of settings-normalization-runtime.js (the arm's HOME as the home
//! directory, posix), settings-helpers.js (`mergePersistedSettings`, the PWA name and orientation),
//! notification-settings.js, projects/project-id.js, harness-runtime's stale temporary sweep and the project icon
//! store (src/icons.rs).
//!
//! The migrations in order: lastDirectory to a project, theme preferences, the theme catalog, collapsed projects,
//! notification defaults and templates, the named tunnel keys, wide chat, the persisted paths, deterministic project
//! ids (the projects' configs merged, their storage moved, their icons moved, orphan configs recovered once per
//! process), the icons reconciled; the settings file written (`JSON.stringify(settings, null, 2)` through a temporary
//! file and a rename) when any changed. Values keep JavaScript's shape throughout (`undefined` members included,
//! which the file leaves out).

use std::sync::Mutex;

use devryan_js_layer::js::{JsObject, JsStr, Value};
use devryan_route_plans::jsv::{self, get, object, s};

use crate::fsx::{self, Failure, THROWN};
use crate::icons::IconStore;
use crate::jsx;
use crate::pathjs::{self, units};
use crate::plant::{self, Plant};

const THEME_CATALOG_VERSION: f64 = 3.0;
const DEFAULT_LIGHT_THEME_ID: &str = "devryan-default-light";
const DEFAULT_DARK_THEME_ID: &str = "devryan-default-dark";
const REMOVED_THEME_IDS: &[(&str, &str)] = &[
    ("carbonfox-light", DEFAULT_LIGHT_THEME_ID),
    ("onedarkpro-light", DEFAULT_LIGHT_THEME_ID),
    ("carbonfox-dark", DEFAULT_DARK_THEME_ID),
    ("onedarkpro-dark", DEFAULT_DARK_THEME_ID),
];
/// `Object.prototype`'s members: a lookup of one in an object literal finds a function (JSON leaves it out).
const PROTOTYPE_KEYS: &[&str] = &[
    "constructor",
    "__defineGetter__",
    "__defineSetter__",
    "hasOwnProperty",
    "__lookupGetter__",
    "__lookupSetter__",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "valueOf",
    "__proto__",
    "toLocaleString",
];
const NOTIFICATION_EVENTS: &[&str] = &["completion", "planReady", "error", "question", "permission", "subtask"];
const DEFAULT_TEMPLATES: &[(&str, &str, &str)] = &[
    ("completion", "Session complete", "{session_name} is ready to review"),
    ("planReady", "Plan ready", "A plan is ready for review"),
    ("error", "Tool error", "{last_message}"),
    ("question", "Input needed", "{last_message}"),
    ("permission", "Permissions needed", "Folder access is required: {last_message}"),
    ("subtask", "{agent_name} is ready", "{model_name} completed the task"),
];
const LEGACY_COMPLETION_TEMPLATES: &[(&str, &str)] = &[
    ("{agent_name} is ready", "{model_name} completed the task"),
    ("{agent_name} is ready", "{last_message}"),
];
const PWA_APP_NAME_MAX_LENGTH: usize = 64;

/// A migration's result.
struct Step {
    settings: Value,
    changed: bool,
}

fn unchanged(settings: Value) -> Step {
    Step { settings, changed: false }
}

/// `current && typeof current === 'object' ? current : {}`.
fn as_settings(current: &Value) -> Value {
    if jsx::is_object(current) {
        current.clone()
    } else {
        Value::Object(JsObject::new())
    }
}

pub(crate) fn str_value(text: &JsStr) -> Value {
    Value::String(text.clone())
}

/// `normalizePwaAppName(value, fallback)`: trimmed, runs of white space as one space, at most 64 code units.
pub fn normalize_pwa_app_name(value: &Value, fallback: &str) -> JsStr {
    pwa_app_name(value, plant::on(Plant::NameWhiteSpaceKept)).unwrap_or_else(|| JsStr::from(fallback))
}

/// `normalizePwaAppName(value, fallback)`, `None` where it gives the fallback (`white_space_kept`: the planted change).
pub(crate) fn pwa_app_name(value: &Value, white_space_kept: bool) -> Option<JsStr> {
    let Value::String(text) = value else { return None };
    let trimmed = devryan_config_text::js::trim(text.units());
    let mut collapsed: Vec<u16> = Vec::with_capacity(trimmed.len());
    let mut in_run = false;
    for unit in trimmed {
        if jsx::is_js_space(*unit) && !white_space_kept {
            if !in_run {
                collapsed.push(u16::from(b' '));
            }
            in_run = true;
        } else {
            collapsed.push(*unit);
            in_run = false;
        }
    }
    if collapsed.is_empty() {
        return None;
    }
    collapsed.truncate(PWA_APP_NAME_MAX_LENGTH);
    Some(JsStr::from_units(collapsed))
}

/// `normalizePwaOrientation(value, fallback)`.
pub fn normalize_pwa_orientation(value: &Value, fallback: &str) -> String {
    let Value::String(text) = value else { return fallback.to_owned() };
    let trimmed = jsx::trim(text).to_string_lossy();
    if ["system", "portrait", "landscape"].contains(&trimmed.as_str()) {
        trimmed
    } else {
        fallback.to_owned()
    }
}

/// projects/project-id.js `createProjectIdFromPath(path)`.
pub fn project_id_from_path(path: &Value) -> JsStr {
    let Value::String(text) = path else { return JsStr::new() };
    let replaced: Vec<u16> = text
        .units()
        .iter()
        .map(|unit| if *unit == u16::from(b'\\') { u16::from(b'/') } else { *unit })
        .collect();
    let end = replaced.iter().rposition(|unit| *unit != u16::from(b'/')).map_or(0, |at| at + 1);
    let stripped = if end == 0 { text.units() } else { &replaced[..end] };
    let normalized = devryan_config_text::js::trim(stripped);
    if normalized.is_empty() {
        return JsStr::new();
    }
    let encoded = devryan_route_common::answer::base64(&devryan_config_text::js::to_utf8(normalized))
        .replace('+', "-")
        .replace('/', "_")
        .replace('=', "");
    JsStr::from(format!("path_{encoded}"))
}

/// `Array.from(new Set(values))` of strings.
fn dedupe(values: Vec<JsStr>) -> Vec<JsStr> {
    let mut out: Vec<JsStr> = Vec::with_capacity(values.len());
    for value in values {
        if !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

pub(crate) fn string_array(values: &[JsStr]) -> Value {
    Value::Array(values.iter().map(str_value).collect())
}

/// `normalizeStringArray(input)`: the non-empty strings, each once.
pub fn normalize_string_array(input: &Value) -> Vec<JsStr> {
    let Value::Array(items) = input else { return Vec::new() };
    dedupe(items.iter().filter_map(jsv::as_str).filter(|text| !text.is_empty()).cloned().collect())
}

/// Whether a lookup in a plain object literal finds an inherited member.
fn is_prototype_key(text: &JsStr) -> bool {
    PROTOTYPE_KEYS.iter().any(|key| jsv::same(text, key))
}

/// The settings runtime on one data folder.
pub struct Settings {
    home: Vec<u16>,
    settings_path: Vec<u16>,
    projects_root: Vec<u16>,
    icons: IconStore,
    /// Whether the stale temporary sweep and the orphan recovery have run in this process.
    once: Mutex<(bool, bool)>,
    /// `persistSettingsLock`: one `persistSettings` at a time in this process.
    persist_lock: Mutex<()>,
}

impl Settings {
    pub fn new(data_root: &[u16], home: &[u16]) -> Self {
        Settings {
            home: home.to_vec(),
            settings_path: pathjs::join(&[data_root, &units("settings.json")]),
            projects_root: pathjs::join(&[data_root, &units("projects")]),
            icons: IconStore::new(data_root),
            once: Mutex::new((false, false)),
            persist_lock: Mutex::new(()),
        }
    }

    /// The project icon store the migrations use (one store, one lock: the routes of the project-icons candidate
    /// call it too, as the server hands both the same `projectIconStore`).
    pub fn icons(&self) -> &IconStore {
        &self.icons
    }

    /// The runtime HOME (`os.homedir()`).
    pub fn home(&self) -> &[u16] {
        &self.home
    }

    // ------------------------------------------------------------------ normalization runtime

    /// `normalizeDirectoryPath(value)` of a string.
    pub fn normalize_directory_path(&self, value: &JsStr) -> JsStr {
        let trimmed = jsx::trim(value);
        let units_of = trimmed.units();
        if units_of.is_empty() {
            return trimmed;
        }
        if units_of == [u16::from(b'~')] {
            return JsStr::from_units(self.home.clone());
        }
        if units_of.len() >= 2 && units_of[0] == u16::from(b'~') && (units_of[1] == u16::from(b'/') || units_of[1] == u16::from(b'\\')) {
            return JsStr::from_units(pathjs::join(&[&self.home, &units_of[2..]]));
        }
        trimmed
    }

    /// `normalizePathForPersistence(value)` of a string (posix: no separator rewrite).
    pub fn normalize_path_for_persistence(&self, value: &JsStr) -> JsStr {
        jsx::trim(&self.normalize_directory_path(value))
    }

    /// project-directory-runtime.js `resolveDirectoryCandidate(value)`.
    pub fn resolve_directory_candidate(&self, value: &Value) -> Option<JsStr> {
        let Value::String(text) = value else { return None };
        let trimmed = jsx::trim(text);
        if trimmed.is_empty() {
            return None;
        }
        let normalized = self.normalize_directory_path(&trimmed);
        Some(JsStr::from_units(pathjs::resolve(&[normalized.units()])))
    }

    /// `sanitizeProjects(input)`: `None` when the input is not an array.
    pub fn sanitize_projects(&self, input: &Value) -> Option<Vec<Value>> {
        let Value::Array(entries) = input else { return None };
        let mut result: Vec<Value> = Vec::new();
        let mut seen_ids: Vec<JsStr> = Vec::new();
        let mut seen_paths: Vec<JsStr> = Vec::new();
        for candidate in entries {
            if !jsx::is_object(candidate) {
                continue;
            }
            let id = jsx::trimmed(get(candidate, "id"));
            let raw_path = jsx::trimmed(get(candidate, "path"));
            let normalized_path = if raw_path.is_empty() {
                JsStr::new()
            } else {
                let resolved = JsStr::from_units(pathjs::resolve(&[self.normalize_directory_path(&raw_path).units()]));
                if resolved.is_empty() {
                    resolved
                } else {
                    self.normalize_path_for_persistence(&resolved)
                }
            };
            let label = jsx::trimmed(get(candidate, "label"));
            let icon = jsx::trimmed(get(candidate, "icon"));
            let icon_image = get(candidate, "iconImage");
            let icon_background = normalize_icon_background(get(candidate, "iconBackground"));
            let color = jsx::trimmed(get(candidate, "color"));
            let added_at = jsx::finite(get(candidate, "addedAt"));
            let last_opened_at = jsx::finite(get(candidate, "lastOpenedAt"));
            if id.is_empty() || normalized_path.is_empty() || seen_ids.contains(&id) || seen_paths.contains(&normalized_path) {
                continue;
            }
            seen_ids.push(id.clone());
            seen_paths.push(normalized_path.clone());
            let mut project = JsObject::new();
            project.set("id", str_value(&id));
            project.set("path", str_value(&normalized_path));
            if !label.is_empty() {
                project.set("label", str_value(&label));
            }
            if !icon.is_empty() {
                project.set("icon", str_value(&icon));
            }
            if let Some(background) = &icon_background {
                project.set("iconBackground", str_value(background));
            }
            if !color.is_empty() {
                project.set("color", str_value(&color));
            }
            if let Some(added_at) = added_at.filter(|n| *n >= 0.0) {
                project.set("addedAt", Value::Number(added_at));
            }
            if let Some(last_opened_at) = last_opened_at.filter(|n| *n >= 0.0) {
                project.set("lastOpenedAt", Value::Number(last_opened_at));
            }
            if matches!(icon_image, Value::Null) {
                project.set("iconImage", Value::Null);
            } else if jsx::is_object(icon_image) {
                let mime = jsx::trimmed(get(icon_image, "mime"));
                let updated_at = jsx::finite(get(icon_image, "updatedAt")).map_or(0.0, |n| jsx::round(n).max(0.0));
                let source = get(icon_image, "source");
                if !mime.is_empty() && updated_at > 0.0 && (jsv::is(source, "custom") || jsv::is(source, "auto")) {
                    project.set(
                        "iconImage",
                        object(vec![
                            ("mime", str_value(&mime)),
                            ("updatedAt", Value::Number(updated_at)),
                            ("source", source.clone()),
                        ]),
                    );
                }
            }
            if matches!(get(candidate, "iconBackground"), Value::Null) {
                project.set("iconBackground", Value::Null);
            }
            if let Value::Bool(collapsed) = get(candidate, "sidebarCollapsed") {
                project.set("sidebarCollapsed", Value::Bool(*collapsed));
            }
            result.push(Value::Object(project));
        }
        Some(result)
    }

    /// `normalizeSettingsPaths(input)`.
    fn normalize_settings_paths(&self, input: &Value) -> Step {
        let settings = as_settings(input);
        let mut next: Option<JsObject> = None;
        let mut changed = false;
        let set = |next: &mut Option<JsObject>, key: &str, value: Value| {
            next.get_or_insert_with(|| jsx::spread(&settings)).set(key, value);
        };
        for key in ["lastDirectory", "homeDirectory"] {
            let Value::String(text) = get(&settings, key) else { continue };
            if text.is_empty() {
                continue;
            }
            let normalized = self.normalize_path_for_persistence(text);
            if normalized != *text {
                set(&mut next, key, str_value(&normalized));
                changed = true;
            }
        }
        for key in ["approvedDirectories", "pinnedDirectories"] {
            let Value::Array(items) = get(&settings, key) else { continue };
            let mapped: Vec<Value> = items
                .iter()
                .map(|entry| match entry {
                    Value::String(text) => str_value(&self.normalize_path_for_persistence(text)),
                    other => other.clone(),
                })
                .filter(jsv::is_nonempty_str)
                .collect();
            let normalized = normalize_string_array(&Value::Array(mapped));
            let equal = normalized.len() == items.len() && normalized.iter().zip(items).all(|(a, b)| jsv::as_str(b) == Some(a));
            if !equal && !plant::on(Plant::PathArraysKept) {
                set(&mut next, key, string_array(&normalized));
                changed = true;
            }
        }
        if let projects @ Value::Array(_) = get(&settings, "projects") {
            let normalized = Value::Array(self.sanitize_projects(projects).unwrap_or_default());
            if jsx::stringify(&normalized) != jsx::stringify(projects) {
                set(&mut next, "projects", normalized);
                changed = true;
            }
        }
        Step {
            settings: next.map_or(settings, Value::Object),
            changed,
        }
    }

    // ------------------------------------------------------------------ settings helpers

    /// settings-helpers.js `mergePersistedSettings(current, changes)`.
    pub fn merge_persisted_settings(current: &Value, changes: &Value) -> Value {
        let base_approved: &[Value] = match (get(changes, "approvedDirectories"), get(current, "approvedDirectories")) {
            (Value::Array(items), _) | (_, Value::Array(items)) => items,
            _ => &[],
        };
        let mut approved_source: Vec<Value> = base_approved.to_vec();
        for key in ["lastDirectory", "homeDirectory"] {
            if jsv::is_nonempty_str(get(changes, key)) {
                approved_source.push(get(changes, key).clone());
            }
        }
        let project_entries: &[Value] = match (get(changes, "projects"), get(current, "projects")) {
            (Value::Array(items), _) | (_, Value::Array(items)) => items,
            _ => &[],
        };
        for project in project_entries {
            if jsv::truthy(project) && jsv::is_nonempty_str(get(project, "path")) {
                approved_source.push(get(project, "path").clone());
            }
        }
        let approved = dedupe(
            approved_source
                .iter()
                .filter_map(jsv::as_str)
                .filter(|text| !text.is_empty())
                .cloned()
                .collect(),
        );
        let base_bookmarks: &[Value] = match (get(changes, "securityScopedBookmarks"), get(current, "securityScopedBookmarks")) {
            (Value::Array(items), _) | (_, Value::Array(items)) => items,
            _ => &[],
        };
        let bookmarks = dedupe(base_bookmarks.iter().filter_map(jsv::as_str).filter(|text| !text.is_empty()).cloned().collect());
        let merged_member = |key: &str| {
            let change = get(changes, key);
            if jsv::truthy(change) {
                let mut merged = JsObject::new();
                if jsv::truthy(get(current, key)) {
                    jsx::spread_into(&mut merged, get(current, key));
                }
                jsx::spread_into(&mut merged, change);
                Value::Object(merged)
            } else {
                get(current, key).clone()
            }
        };
        let typography = merged_member("typographySizes");
        let templates = merged_member("notificationTemplates");
        let mut next = jsx::spread(current);
        jsx::spread_into(&mut next, changes);
        next.set("approvedDirectories", string_array(&approved));
        next.set("securityScopedBookmarks", string_array(&bookmarks));
        next.set("typographySizes", typography);
        next.set("notificationTemplates", templates);
        if jsx::has_own(changes, "chatWidth") {
            next.remove(&JsStr::from("wideChatLayoutEnabled"));
        }
        Value::Object(next)
    }

    // ------------------------------------------------------------------ the migrations

    /// `migrateSettingsFromLegacyLastDirectory(current)`.
    fn migrate_last_directory(&self, current: &Value) -> Step {
        let settings = as_settings(current);
        let mut next_projects = self.sanitize_projects(get(&settings, "projects")).unwrap_or_default();
        let mut next_active: Option<JsStr> = jsv::as_str(get(&settings, "activeProjectId")).cloned();
        let mut changed = false;
        if next_projects.is_empty() {
            let legacy = jsx::trimmed(get(&settings, "lastDirectory"));
            let candidate = if legacy.is_empty() {
                None
            } else {
                self.resolve_directory_candidate(&str_value(&legacy))
            };
            if let Some(candidate) = candidate {
                let id = project_id_from_path(&str_value(&candidate));
                let now = devryan_route_common::fsjs::now_ms();
                next_projects = vec![object(vec![
                    ("id", str_value(&id)),
                    ("path", str_value(&candidate)),
                    ("addedAt", Value::Number(now)),
                    ("lastOpenedAt", Value::Number(now)),
                ])];
                next_active = Some(id);
                changed = true;
            }
        }
        if !next_projects.is_empty() {
            let active = next_projects
                .iter()
                .any(|project| next_active.as_ref().is_some_and(|active| jsv::as_str(get(project, "id")) == Some(active)));
            if !active {
                next_active = jsv::as_str(get(&next_projects[0], "id")).cloned();
                changed = true;
            }
        } else if next_active.as_ref().is_some_and(|active| !active.is_empty()) {
            next_active = None;
            changed = true;
        }
        if !changed {
            return unchanged(settings);
        }
        let mut changes = jsx::spread(&settings);
        changes.set("projects", Value::Array(next_projects));
        let active = next_active
            .filter(|active| !active.is_empty())
            .map_or(Value::Undefined, |active| str_value(&active));
        changes.set("activeProjectId", active);
        Step {
            settings: Self::merge_persisted_settings(&settings, &Value::Object(changes)),
            changed: true,
        }
    }

    /// `migrateSettingsFromLegacyThemePreferences(current)`.
    fn migrate_theme_preferences(current: &Value) -> Step {
        let settings = as_settings(current);
        let theme_id = jsx::trimmed(get(&settings, "themeId"));
        let variant = jsx::trimmed(get(&settings, "themeVariant"));
        let has = |key: &str| jsv::as_str(get(&settings, key)).is_some_and(|text| !jsx::trim(text).is_empty());
        let (has_light, has_dark) = (has("lightThemeId"), has("darkThemeId"));
        if has_light && has_dark {
            return unchanged(settings);
        }
        let pick = |has: bool, key: &str, wanted: &str, default: &str| {
            if has {
                get(&settings, key).clone()
            } else if !theme_id.is_empty() && jsv::same(&variant, wanted) {
                str_value(&theme_id)
            } else {
                s(default)
            }
        };
        let light = pick(has_light, "lightThemeId", "light", DEFAULT_LIGHT_THEME_ID);
        let dark = pick(has_dark, "darkThemeId", "dark", DEFAULT_DARK_THEME_ID);
        let mut changes = jsx::spread(&settings);
        if jsv::truthy(&light) {
            changes.set("lightThemeId", light);
        }
        if jsv::truthy(&dark) {
            changes.set("darkThemeId", dark);
        }
        Step {
            settings: Self::merge_persisted_settings(&settings, &Value::Object(changes)),
            changed: true,
        }
    }

    /// `migrateSettingsThemeCatalog(current)`.
    fn migrate_theme_catalog(current: &Value) -> Step {
        let settings = as_settings(current);
        let version = get(&settings, "themeCatalogVersion");
        if jsv::is_safe_integer(version) && jsv::number(version).is_some_and(|n| n >= THEME_CATALOG_VERSION) {
            return unchanged(settings);
        }
        let migrate = |value: &Value| match value {
            Value::String(text) if is_prototype_key(text) => Value::Undefined,
            Value::String(text) => REMOVED_THEME_IDS
                .iter()
                .find(|(removed, _)| jsv::same(text, removed))
                .map_or_else(|| value.clone(), |(_, replacement)| s(replacement)),
            other => other.clone(),
        };
        let mut next = jsx::spread(&settings);
        for key in ["themeId", "lightThemeId", "darkThemeId"] {
            next.set(key, migrate(get(&settings, key)));
        }
        next.set("themeCatalogVersion", Value::Number(THEME_CATALOG_VERSION));
        Step {
            settings: Value::Object(next),
            changed: true,
        }
    }

    /// `migrateSettingsFromLegacyCollapsedProjects(current)`.
    fn migrate_collapsed_projects(&self, current: &Value) -> Step {
        let settings = as_settings(current);
        let collapsed = normalize_string_array(get(&settings, "collapsedProjects"));
        let collapsed_key = JsStr::from("collapsedProjects");
        let without_key = |settings: &Value| {
            let mut next = jsx::spread(settings);
            next.remove(&collapsed_key);
            Value::Object(next)
        };
        if collapsed.is_empty() || !matches!(get(&settings, "projects"), Value::Array(_)) {
            if collapsed.is_empty() {
                return unchanged(settings);
            }
            return Step {
                settings: without_key(&settings),
                changed: true,
            };
        }
        let projects = self.sanitize_projects(get(&settings, "projects")).unwrap_or_default();
        let mut changed = false;
        let next_projects: Vec<Value> = projects
            .into_iter()
            .map(|project| {
                let should = jsv::as_str(get(&project, "id")).is_some_and(|id| collapsed.contains(id));
                if !jsv::strict_eq(get(&project, "sidebarCollapsed"), &Value::Bool(should)) {
                    changed = true;
                    crate::icons::with_member(&project, "sidebarCollapsed", Value::Bool(should))
                } else {
                    project
                }
            })
            .collect();
        if !changed {
            if jsx::has_own(&settings, "collapsedProjects") {
                return Step {
                    settings: without_key(&settings),
                    changed: true,
                };
            }
            return unchanged(settings);
        }
        let mut next = jsx::spread(&settings);
        next.set("projects", Value::Array(next_projects));
        next.remove(&collapsed_key);
        Step {
            settings: Value::Object(next),
            changed: true,
        }
    }

    /// `migrateSettingsNotificationDefaults(current)`.
    fn migrate_notification_defaults(current: &Value) -> Step {
        let settings = as_settings(current);
        let mut changed = false;
        let mut next = jsx::spread(&settings);
        let is_bool = |key: &str| matches!(get(&settings, key), Value::Bool(_));
        for (key, default) in [
            ("notifyOnSubtasks", false),
            ("notifyOnCompletion", true),
            ("notifyOnPlanReady", true),
            ("notifyOnError", true),
            ("notifyOnQuestion", true),
        ] {
            if !is_bool(key) {
                next.set(key, Value::Bool(default));
                changed = true;
            }
        }
        if !is_bool("notifyOnPermission") {
            let value = match get(&settings, "notifyOnQuestion") {
                Value::Bool(question) => *question,
                _ => true,
            };
            next.set("notifyOnPermission", Value::Bool(value));
            changed = true;
        }
        let input = get(&settings, "notificationTemplates");
        let (templates, templates_changed) = normalize_notification_templates(input);
        if templates_changed || !jsv::truthy(input) || !jsx::is_object(input) {
            next.set("notificationTemplates", templates);
            changed = true;
        }
        Step {
            settings: if changed { Value::Object(next) } else { settings },
            changed,
        }
    }

    /// `migrateSettingsFromLegacyNamedTunnelKeys(current)`.
    fn migrate_named_tunnel_keys(current: &Value) -> Step {
        let settings = as_settings(current);
        let mut next = jsx::spread(&settings);
        let mut changed = false;
        let owns = |next: &JsObject, key: &str| next.get_str(key).is_some();
        if !owns(&next, "managedRemoteTunnelHostname") && owns(&next, "namedTunnelHostname") {
            let hostname = tunnel_hostname(next.get_str("namedTunnelHostname").unwrap_or(jsv::undefined()));
            next.set("managedRemoteTunnelHostname", hostname.map_or(Value::Undefined, Value::String));
            changed = true;
        }
        if !owns(&next, "managedRemoteTunnelToken") && owns(&next, "namedTunnelToken") {
            match next.get_str("namedTunnelToken").cloned().as_ref().unwrap_or(jsv::undefined()) {
                Value::Null => {
                    next.set("managedRemoteTunnelToken", Value::Null);
                }
                Value::String(token) => {
                    next.set("managedRemoteTunnelToken", str_value(&jsx::trim(token)));
                }
                _ => {}
            }
            changed = true;
        }
        if !owns(&next, "managedRemoteTunnelPresets") && owns(&next, "namedTunnelPresets") {
            let presets = tunnel_presets(next.get_str("namedTunnelPresets").unwrap_or(jsv::undefined()));
            next.set("managedRemoteTunnelPresets", presets);
            changed = true;
        }
        if !owns(&next, "managedRemoteTunnelPresetTokens") && owns(&next, "namedTunnelPresetTokens") {
            let tokens = tunnel_preset_tokens(next.get_str("namedTunnelPresetTokens").unwrap_or(jsv::undefined()));
            next.set("managedRemoteTunnelPresetTokens", tokens);
            changed = true;
        }
        if !owns(&next, "managedRemoteTunnelSelectedPresetId") && owns(&next, "namedTunnelSelectedPresetId") {
            let selected = jsx::trimmed(next.get_str("namedTunnelSelectedPresetId").unwrap_or(jsv::undefined()));
            if !selected.is_empty() {
                next.set("managedRemoteTunnelSelectedPresetId", str_value(&selected));
            }
            changed = true;
        }
        for key in [
            "namedTunnelHostname",
            "namedTunnelToken",
            "namedTunnelPresets",
            "namedTunnelPresetTokens",
            "namedTunnelSelectedPresetId",
        ] {
            if next.remove(&JsStr::from(key)).is_some() {
                changed = true;
            }
        }
        Step {
            settings: if changed { Value::Object(next) } else { settings },
            changed,
        }
    }

    /// `migrateSettingsFromLegacyWideChatLayout(current)`.
    fn migrate_wide_chat(current: &Value) -> Step {
        let settings = as_settings(current);
        if !jsx::has_own(&settings, "wideChatLayoutEnabled") {
            return unchanged(settings);
        }
        let mut next = jsx::spread(&settings);
        if !matches!(get(&settings, "chatWidth"), Value::Number(_)) && matches!(get(&settings, "wideChatLayoutEnabled"), Value::Bool(true)) {
            next.set("chatWidth", Value::Number(1024.0));
        }
        next.remove(&JsStr::from("wideChatLayoutEnabled"));
        Step {
            settings: Value::Object(next),
            changed: true,
        }
    }

    fn project_file(&self, id: &JsStr, suffix: &str) -> Vec<u16> {
        let mut name = id.units().to_vec();
        name.extend(units(suffix));
        pathjs::join(&[&self.projects_root, &name])
    }

    /// `readJsonFile(path)`: the parsed object (or array), `null` (None) for a missing file or a non-object.
    fn read_json_file(path: &[u16]) -> fsx::Result<Option<Value>> {
        let raw = match fsx::read(path) {
            Ok(raw) => raw,
            Err(Failure { enoent: true, .. }) => return Ok(None),
            Err(failure) => return Err(failure),
        };
        let parsed = jsv::parse(&raw).ok_or(THROWN)?;
        Ok(jsx::is_object(&parsed).then_some(parsed))
    }

    /// `writeJsonFile(path, value)`.
    fn write_json_file(path: &[u16], value: &Value) -> fsx::Result<()> {
        fsx::mkdir_recursive(&pathjs::join(&[path, &units("..")]))?;
        fsx::write(path, &jsx::stringify_pretty(value))
    }

    /// `moveDirectoryContents(fromDir, toDir)`: ENOENT anywhere ends it quietly.
    fn move_directory_contents(from: &[u16], to: &[u16]) -> fsx::Result<()> {
        let moved = (|| -> fsx::Result<()> {
            let entries = fsx::read_dir(from)?;
            fsx::mkdir_recursive(to)?;
            for entry in entries {
                let from_path = pathjs::join(&[from, &entry.name]);
                let to_path = pathjs::join(&[to, &entry.name]);
                if entry.is_dir {
                    Self::move_directory_contents(&from_path, &to_path)?;
                    continue;
                }
                if fsx::access(&to_path).is_err() {
                    fsx::rename(&from_path, &to_path)?;
                }
            }
            fsx::rm_recursive(from)
        })();
        match moved {
            Err(Failure { enoent: true, .. }) => Ok(()),
            other => other,
        }
    }

    /// `migrateProjectScopedStorage({ oldId, newId, projectPath })`.
    fn migrate_project_storage(&self, old_id: &JsStr, new_id: &JsStr, project_path: &Value) -> fsx::Result<()> {
        if old_id.is_empty() || new_id.is_empty() || old_id == new_id {
            return Ok(());
        }
        let old_config_path = self.project_file(old_id, ".json");
        let new_config_path = self.project_file(new_id, ".json");
        let old_storage = self.project_file(old_id, "");
        let new_storage = self.project_file(new_id, "");
        let old_config = Self::read_json_file(&old_config_path);
        let new_config = Self::read_json_file(&new_config_path);
        let (old_config, new_config) = (old_config?, new_config?);
        if (old_config.is_some() || new_config.is_some()) && !plant::on(Plant::ProjectConfigsNotMerged) {
            let merged = merge_project_config(
                old_config.as_ref(),
                new_config.as_ref(),
                &str_value(&JsStr::from_units(old_storage.clone())),
                &str_value(&JsStr::from_units(new_storage.clone())),
                project_path,
            );
            Self::write_json_file(&new_config_path, &merged)?;
        }
        Self::move_directory_contents(&old_storage, &new_storage)?;
        fsx::rm_force(&old_config_path)
    }

    /// `migrateSettingsToDeterministicProjectIds(current, { migrateIcons })`: the icon store's `migrateProjectId` runs
    /// only with `migrate_icons` (the read path; `persistSettings` passes `false`).
    fn migrate_deterministic_ids(&self, current: &Value, migrate_icons: bool) -> fsx::Result<Step> {
        let settings = as_settings(current);
        let projects = self.sanitize_projects(get(&settings, "projects")).unwrap_or_default();
        if projects.is_empty() {
            return Ok(unchanged(settings));
        }
        let mut changed = false;
        let mut id_map: Vec<(JsStr, JsStr)> = Vec::new();
        let mut next_projects: Vec<Value> = Vec::new();
        for project in &projects {
            let id = jsv::as_str(get(project, "id")).cloned().unwrap_or_default();
            let canonical = if plant::on(Plant::LegacyIdsKept) {
                JsStr::new()
            } else {
                project_id_from_path(get(project, "path"))
            };
            let next_id = if canonical.is_empty() { id.clone() } else { canonical };
            if !id_map.iter().any(|(key, _)| *key == id) {
                id_map.push((id.clone(), next_id.clone()));
            } else if let Some(entry) = id_map.iter_mut().find(|(key, _)| *key == id) {
                entry.1 = next_id.clone();
            }
            if next_id != id {
                changed = true;
                self.migrate_project_storage(&id, &next_id, get(project, "path"))?;
                if migrate_icons {
                    let path = jsv::as_str(get(project, "path")).cloned().unwrap_or_default();
                    self.icons.migrate_project_id(&id, &next_id, &path)?;
                }
            }
            next_projects.push(if next_id == id {
                project.clone()
            } else {
                crate::icons::with_member(project, "id", str_value(&next_id))
            });
        }
        let recover = {
            let mut once = self.once.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let first = !once.1 || plant::on(Plant::OrphansEveryRead);
            once.1 = true;
            first
        };
        if recover {
            // A failed recovery is logged and skipped (the runtime's console.warn).
            let _ = self.recover_orphans(&next_projects);
        }
        if !changed {
            return Ok(unchanged(settings));
        }
        let current_active = jsv::as_str(get(&settings, "activeProjectId")).cloned().unwrap_or_default();
        let mapped = id_map
            .iter()
            .find(|(key, _)| *key == current_active)
            .map(|(_, value)| value.clone())
            .filter(|value| !value.is_empty());
        let next_active = mapped
            .or_else(|| (!current_active.is_empty()).then(|| current_active.clone()))
            .or_else(|| next_projects.first().and_then(|project| jsv::as_str(get(project, "id")).cloned()))
            .filter(|active| !active.is_empty());
        let mut next = jsx::spread(&settings);
        next.set("projects", Value::Array(next_projects));
        if let Some(active) = next_active {
            next.set("activeProjectId", str_value(&active));
        }
        Ok(Step {
            settings: Value::Object(next),
            changed: true,
        })
    }

    /// `recoverOrphanProjectFiles(canonicalProjects)`.
    fn recover_orphans(&self, canonical: &[Value]) -> fsx::Result<()> {
        let entries = match fsx::read_dir(&self.projects_root) {
            Ok(entries) => entries,
            Err(Failure { enoent: true, .. }) => return Ok(()),
            Err(failure) => return Err(failure),
        };
        let canonical_ids: Vec<&Value> = canonical.iter().map(|project| get(project, "id")).collect();
        let json = units(".json");
        let orphan_ids: Vec<JsStr> = entries
            .iter()
            .filter(|entry| entry.is_file && entry.name.ends_with(&json))
            .map(|entry| JsStr::from_units(entry.name[..entry.name.len() - json.len()].to_vec()))
            .filter(|id| !id.is_empty() && !id.units().starts_with(&units("path_")))
            .filter(|id| !canonical_ids.iter().any(|known| jsv::as_str(known) == Some(id)))
            .collect();
        let mut orphans: Vec<(JsStr, Vec<u16>, Value)> = Vec::new();
        for orphan_id in orphan_ids {
            let file_path = self.project_file(&orphan_id, ".json");
            let Some(content) = Self::read_json_file(&file_path)? else { continue };
            let nonempty_array = |key: &str| matches!(get(&content, key), Value::Array(items) if !items.is_empty());
            let has_content = jsv::as_str(get(&content, "projectNotes")).is_some_and(|notes| !jsx::trim(notes).is_empty())
                || nonempty_array("projectTodos")
                || nonempty_array("projectActions")
                || nonempty_array("setup-worktree")
                || nonempty_array("projectPlanFiles");
            if has_content {
                orphans.push((orphan_id, file_path, content));
            }
        }
        if orphans.is_empty() {
            return Ok(());
        }
        let mut matches: Vec<(JsStr, Vec<usize>)> = Vec::new();
        for (index, (_, _, content)) in orphans.iter().enumerate() {
            let mut matched: Vec<&Value> = Vec::new();
            for project in canonical {
                if orphan_matches(content, project) {
                    matched.push(project);
                }
            }
            if let [project] = matched.as_slice() {
                let id = jsv::as_str(get(project, "id")).cloned().unwrap_or_default();
                match matches.iter_mut().find(|(key, _)| *key == id) {
                    Some((_, list)) => list.push(index),
                    None => matches.push((id, vec![index])),
                }
            }
        }
        for (project_id, list) in matches {
            let Some(project) = canonical.iter().find(|project| jsv::as_str(get(project, "id")) == Some(&project_id)) else {
                continue;
            };
            let target = self.project_file(&project_id, ".json");
            for index in list {
                let (orphan_id, file_path, content) = &orphans[index];
                let existing = Self::read_json_file(&target)?.unwrap_or_else(|| Value::Object(JsObject::new()));
                let merged = merge_project_config(
                    Some(content),
                    Some(&existing),
                    &str_value(&JsStr::from_units(self.project_file(orphan_id, ""))),
                    &str_value(&JsStr::from_units(self.project_file(&project_id, ""))),
                    get(project, "path"),
                );
                Self::write_json_file(&target, &merged)?;
                Self::move_directory_contents(&self.project_file(orphan_id, ""), &self.project_file(&project_id, ""))?;
                fsx::rm_force(file_path)?;
            }
        }
        Ok(())
    }

    /// `readSettingsFromDisk()`: the parsed object (or array), `{}` for anything else or any failure.
    fn read_from_disk(&self) -> Value {
        let parsed = fsx::read(&self.settings_path).ok().and_then(|raw| jsv::parse(&raw));
        match parsed {
            Some(value) if jsx::is_object(&value) => value,
            _ => Value::Object(JsObject::new()),
        }
    }

    /// The stale temporary sweep, once per process (failures ignored).
    fn sweep(&self) {
        let first = {
            let mut once = self.once.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let first = !once.0;
            once.0 = true;
            first
        };
        if first && !plant::on(Plant::SweepSkipped) {
            let path = pathjs::lossy(&self.settings_path);
            let _ =
                devryan_route_common::fsjs::cleanup_stale_atomic_files(&path, devryan_route_common::fsjs::STALE_TMP_AGE_MS, devryan_route_common::fsjs::now_ms);
        }
    }

    /// `writeSettingsToDisk(settings)`.
    fn write_to_disk(&self, settings: &Value) -> fsx::Result<()> {
        fsx::mkdir_recursive(&pathjs::join(&[&self.settings_path, &units("..")]))?;
        self.sweep();
        let mut temporary = self.settings_path.clone();
        temporary.extend(units(&format!(".tmp-{}", fsx::temporary_suffix())));
        let written = fsx::write(&temporary, &jsx::stringify_pretty(settings)).and_then(|()| fsx::rename(&temporary, &self.settings_path));
        if written.is_err() {
            let _ = fsx::rm_force(&temporary);
        }
        written
    }

    /// `readSettingsFromDiskMigrated()`: the migrated settings, or `Err` where the runtime's promise rejects.
    pub fn read_migrated(&self) -> fsx::Result<Value> {
        self.sweep();
        let current = self.read_from_disk();
        if plant::on(Plant::MigrationsSkipped) {
            return Ok(current);
        }
        let m1 = self.migrate_last_directory(&current);
        let m2 = Self::migrate_theme_preferences(&m1.settings);
        let m3 = Self::migrate_theme_catalog(&m2.settings);
        let m4 = self.migrate_collapsed_projects(&m3.settings);
        let m5 = Self::migrate_notification_defaults(&m4.settings);
        let m6 = Self::migrate_named_tunnel_keys(&m5.settings);
        let m7 = Self::migrate_wide_chat(&m6.settings);
        let m8 = self.normalize_settings_paths(&m7.settings);
        let m9 = self.migrate_deterministic_ids(&m8.settings, true)?;
        let projects = match get(&m9.settings, "projects") {
            value if jsv::truthy(value) => value.clone(),
            _ => Value::Array(Vec::new()),
        };
        let (reconciled, m10_changed) = self.icons.reconcile_projects(&projects)?;
        let settings = if m10_changed {
            crate::icons::with_member(&m9.settings, "projects", reconciled)
        } else {
            m9.settings
        };
        let changed = [
            m1.changed,
            m2.changed,
            m3.changed,
            m4.changed,
            m5.changed,
            m6.changed,
            m7.changed,
            m8.changed,
            m9.changed,
            m10_changed,
        ];
        if changed.iter().any(|changed| *changed) && !plant::on(Plant::SettingsNotWritten) {
            self.write_to_disk(&settings)?;
        }
        Ok(settings)
    }

    /// `persistSettings(changes)`: the changes sanitized and merged over the settings file, the paths normalized, the
    /// project ids made deterministic (icons not migrated), the active project fixed up, the file written and the
    /// settings answered as `formatSettingsResponse` gives them. One call at a time in this process
    /// (`persistSettingsLock`); `Err` where the runtime's promise rejects, with the thrown error's message.
    pub fn persist_settings(&self, changes: &Value) -> fsx::Result<Value> {
        let _held = self.persist_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = self.read_from_disk();
        let sanitized = self.sanitize_settings_update(changes)?;
        let mut next = Self::merge_persisted_settings(&current, &sanitized);
        let normalized = self.normalize_settings_paths(&next);
        if normalized.changed {
            next = normalized.settings;
        }
        let migrated = self.migrate_deterministic_ids(&next, false)?;
        if migrated.changed {
            next = migrated.settings;
        }
        let first_id = match get(&next, "projects") {
            Value::Array(projects) if !projects.is_empty() => {
                let active_id = jsv::as_str(get(&next, "activeProjectId")).cloned().unwrap_or_default();
                let active = projects.iter().any(|project| jsv::as_str(get(project, "id")) == Some(&active_id));
                (!active).then(|| get(&projects[0], "id").clone())
            }
            _ if jsv::truthy(get(&next, "activeProjectId")) => Some(Value::Undefined),
            _ => None,
        };
        if let Some(active) = first_id {
            next = crate::icons::with_member(&next, "activeProjectId", active);
        }
        if jsx::has_own(&sanitized, "managedRemoteTunnelPresets") {
            return Err(Failure::thrown(OFF_PATH_SYNC));
        }
        let tokens = get(&sanitized, "managedRemoteTunnelPresetTokens");
        if jsx::has_own(&sanitized, "managedRemoteTunnelPresetTokens") && jsv::truthy(tokens) {
            let presets = get(&next, "managedRemoteTunnelPresets");
            let entries: &[Value] = match presets {
                Value::Array(entries) => entries,
                value if jsv::truthy(value) => {
                    return Err(Failure::thrown("(next.managedRemoteTunnelPresets || []).map is not a function"));
                }
                _ => &[],
            };
            if let Some(entry) = entries.iter().find(|entry| jsv::is_nullish(entry)) {
                let kind = if matches!(entry, Value::Null) { "null" } else { "undefined" };
                return Err(Failure::thrown(format!("Cannot read properties of {kind} (reading 'id')")));
            }
            // `presetsById.get(presetId)`: an entry whose `id` is that string (only an object has one).
            let matched = tokens.as_object().is_some_and(|tokens| {
                tokens.iter().any(|(preset_id, token)| {
                    jsv::as_str(token).is_some_and(|token| !jsv::is_blank(token))
                        && entries.iter().any(|entry| jsv::as_str(get(entry, "id")) == Some(&preset_id))
                })
            });
            if matched {
                return Err(Failure::thrown(OFF_PATH_UPSERT));
            }
        }
        self.write_to_disk(&next)?;
        self.format_settings_response(&next)
    }
}

/// The composition's stand-ins for the managed tunnel config calls (never on the project icon routes' path).
const OFF_PATH_SYNC: &str = "harness: syncManagedRemoteTunnelConfigWithPresets is off the project icon routes' path";
const OFF_PATH_UPSERT: &str = "harness: upsertManagedRemoteTunnelToken is off the project icon routes' path";

/// `normalizeIconBackground(value)`: a trimmed `#rgb` or `#rrggbb` in lower case.
fn normalize_icon_background(value: &Value) -> Option<JsStr> {
    let trimmed = jsx::trimmed(value);
    let text = trimmed.units();
    let hex = |unit: &u16| char::from_u32(u32::from(*unit)).is_some_and(|c| c.is_ascii_hexdigit());
    let valid = (text.len() == 4 || text.len() == 7) && text[0] == u16::from(b'#') && text[1..].iter().all(hex);
    valid.then(|| JsStr::from_units(text.iter().map(|unit| if (0x41..=0x5a).contains(unit) { unit + 0x20 } else { *unit }).collect()))
}

/// notification-settings.js `normalizeNotificationTemplates(value)`: the templates and whether any was replaced.
fn normalize_notification_templates(value: &Value) -> (Value, bool) {
    let input = match value {
        Value::Object(_) => value.clone(),
        _ => Value::Object(JsObject::new()),
    };
    let is_template =
        |entry: &Value| matches!(entry, Value::Object(_)) && jsv::as_str(get(entry, "title")).is_some() && jsv::as_str(get(entry, "message")).is_some();
    let mut templates = JsObject::new();
    let mut changed = false;
    for event in NOTIFICATION_EVENTS {
        let entry = get(&input, event);
        let legacy = *event == "completion"
            && LEGACY_COMPLETION_TEMPLATES
                .iter()
                .any(|(title, message)| jsv::is(get(entry, "title"), title) && jsv::is(get(entry, "message"), message));
        if is_template(entry) && !legacy {
            templates.set(event, entry.clone());
            continue;
        }
        let (_, title, message) = DEFAULT_TEMPLATES.iter().find(|(name, _, _)| name == event).copied().unwrap_or_default();
        templates.set(event, object(vec![("title", s(title)), ("message", s(message))]));
        changed = true;
    }
    (Value::Object(templates), changed)
}

/// `normalizeManagedRemoteTunnelHostname(value)`: the URL's hostname in lower case, or undefined (`None`).
pub(crate) fn tunnel_hostname(value: &Value) -> Option<JsStr> {
    let trimmed = jsx::trimmed(value);
    if trimmed.is_empty() {
        return None;
    }
    let text = trimmed.to_string_lossy();
    let input = if text.contains("://") {
        // `new URL(text)` without a base: the text must start with a scheme (after the C0-and-space strip).
        let stripped = text.trim_start_matches(|c: char| c <= ' ');
        let scheme_end = stripped.find(':')?;
        let scheme = &stripped[..scheme_end];
        let valid = scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
        if !valid {
            return None;
        }
        text.clone()
    } else {
        format!("https://{text}")
    };
    let url = devryan_route_image_assets::url::Url::parse(&units(&input))?;
    let hostname = hostname_of(&url.href());
    let lowered = jsx::to_lower(jsx::trim(&JsStr::from(hostname.as_str())).units());
    (!lowered.is_empty()).then(|| JsStr::from_units(lowered))
}

/// `url.hostname` from a serialized href: the authority's host without userinfo or port.
fn hostname_of(href: &str) -> String {
    let Some(at) = href.find("//") else { return String::new() };
    if !href[..at].ends_with(':') {
        return String::new();
    }
    let rest = &href[at + 2..];
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    if host.starts_with('[') {
        return host[..host.find(']').map_or(host.len(), |end| end + 1)].to_owned();
    }
    host[..host.rfind(':').unwrap_or(host.len())].to_owned()
}

/// `normalizeManagedRemoteTunnelPresets(value)`.
pub(crate) fn tunnel_presets(value: &Value) -> Value {
    let Value::Array(entries) = value else { return Value::Undefined };
    let mut result: Vec<Value> = Vec::new();
    let mut seen_ids: Vec<JsStr> = Vec::new();
    let mut seen_hosts: Vec<JsStr> = Vec::new();
    for candidate in entries {
        if !jsx::is_object(candidate) {
            continue;
        }
        let id = jsx::trimmed(get(candidate, "id"));
        let name = jsx::trimmed(get(candidate, "name"));
        let hostname = tunnel_hostname(get(candidate, "hostname"));
        let port = get(candidate, "originPort");
        let origin_port = match jsv::number(port) {
            Some(n) if jsv::is_integer(port) && (1024.0..=65535.0).contains(&n) => n,
            _ => 3000.0,
        };
        let Some(hostname) = hostname else { continue };
        if id.is_empty() || name.is_empty() || seen_ids.contains(&id) || seen_hosts.contains(&hostname) {
            continue;
        }
        seen_ids.push(id.clone());
        seen_hosts.push(hostname.clone());
        result.push(object(vec![
            ("id", str_value(&id)),
            ("name", str_value(&name)),
            ("hostname", str_value(&hostname)),
            ("originPort", Value::Number(origin_port)),
        ]));
    }
    Value::Array(result)
}

/// `normalizeManagedRemoteTunnelPresetTokens(value)`.
pub(crate) fn tunnel_preset_tokens(value: &Value) -> Value {
    let Value::Object(entries) = value else { return Value::Undefined };
    let mut result = JsObject::new();
    for (key, token) in entries.iter() {
        let id = jsx::trim(&key);
        let token = jsx::trimmed(token);
        if id.is_empty() || token.is_empty() || jsv::same(&id, "__proto__") {
            continue;
        }
        result.insert(id, str_value(&token));
    }
    if result.is_empty() { Value::Undefined } else { Value::Object(result) }
}

/// `uniqueStrings(values)`: the strings with something besides white space, each once.
fn unique_strings(values: &[Value]) -> Vec<JsStr> {
    dedupe(
        values
            .iter()
            .filter_map(jsv::as_str)
            .filter(|text| !jsx::trim(text).is_empty())
            .cloned()
            .collect(),
    )
}

/// A `Set` key as SameValueZero compares it: primitives by value, every object distinct.
fn same_key(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x == y || (x.is_nan() && y.is_nan()),
        (Value::Object(_) | Value::Array(_), _) | (_, Value::Object(_) | Value::Array(_)) => false,
        _ => jsv::strict_eq(a, b),
    }
}

/// `mergeByKey(oldItems, newItems, getKey)`: the new items, then the old, the first of each key.
fn merge_by_key(old: &Value, new: &Value, key_of: impl Fn(&Value) -> Value) -> Vec<Value> {
    let mut result: Vec<Value> = Vec::new();
    let mut seen: Vec<Value> = Vec::new();
    let list = |value: &Value| match value {
        Value::Array(items) => items.clone(),
        _ => Vec::new(),
    };
    for item in list(new).into_iter().chain(list(old)) {
        if !jsx::is_object(&item) {
            continue;
        }
        let key = key_of(&item);
        if !jsv::truthy(&key) || seen.iter().any(|known| same_key(known, &key)) {
            continue;
        }
        seen.push(key);
        result.push(item);
    }
    result
}

/// `remapPlanPaths(entries, fromDir, toDir)`.
fn remap_plan_paths(entries: &Value, from: &Value, to: &Value) -> Value {
    let Value::Array(items) = entries else { return Value::Array(Vec::new()) };
    let (Some(from), Some(to)) = (jsv::as_str(from), jsv::as_str(to)) else {
        return entries.clone();
    };
    if from.is_empty() || to.is_empty() || from == to {
        return entries.clone();
    }
    Value::Array(
        items
            .iter()
            .map(|entry| {
                let Some(path) = jsv::as_str(get(entry, "path")).filter(|_| jsx::is_object(entry)) else {
                    return entry.clone();
                };
                let trimmed = jsx::trim(path);
                if !trimmed.units().starts_with(from.units()) {
                    return entry.clone();
                }
                let mut next = to.units().to_vec();
                next.extend_from_slice(&trimmed.units()[from.len()..]);
                crate::icons::with_member(entry, "path", Value::String(JsStr::from_units(next)))
            })
            .collect(),
    )
}

/// `mergeProjectConfigData({ oldConfig, newConfig, oldStorageDir, newStorageDir, projectPath })`.
fn merge_project_config(old: Option<&Value>, new: Option<&Value>, old_storage: &Value, new_storage: &Value, project_path: &Value) -> Value {
    let empty = Value::Object(JsObject::new());
    let old = old.filter(|value| jsx::is_object(value)).unwrap_or(&empty);
    let new = new.filter(|value| jsx::is_object(value)).unwrap_or(&empty);
    let old_plans = remap_plan_paths(get(old, "projectPlanFiles"), old_storage, new_storage);
    let new_plans = remap_plan_paths(get(new, "projectPlanFiles"), old_storage, new_storage);
    let notes = |value: &Value| jsv::as_str(get(value, "projectNotes")).cloned().unwrap_or_default();
    let (old_notes, new_notes) = (notes(old), notes(new));
    let mut result = jsx::spread(old);
    jsx::spread_into(&mut result, new);
    if jsv::as_str(project_path).is_some_and(|path| !jsx::trim(path).is_empty()) {
        result.set("projectPath", project_path.clone());
    }
    let list = |value: &Value| match value {
        Value::Array(items) => items.clone(),
        _ => Vec::new(),
    };
    let setup: Vec<Value> = list(get(old, "setup-worktree")).into_iter().chain(list(get(new, "setup-worktree"))).collect();
    let setup = unique_strings(&setup);
    if !setup.is_empty() {
        result.set("setup-worktree", string_array(&setup));
    }
    if !old_notes.is_empty() || !new_notes.is_empty() {
        result.set("projectNotes", str_value(if new_notes.is_empty() { &old_notes } else { &new_notes }));
    }
    let by_id = |item: &Value| get(item, "id").clone();
    for key in ["projectTodos", "projectActions", "scheduledTasks"] {
        let merged = merge_by_key(get(old, key), get(new, key), by_id);
        if !merged.is_empty() {
            result.set(key, Value::Array(merged));
        }
    }
    let by_id_or_path = |item: &Value| {
        let id = get(item, "id");
        if jsv::truthy(id) { id.clone() } else { get(item, "path").clone() }
    };
    let plans = merge_by_key(&old_plans, &new_plans, by_id_or_path);
    if !plans.is_empty() {
        result.set("projectPlanFiles", Value::Array(plans));
    }
    let primary = |value: &Value| {
        jsv::as_str(get(value, "projectActionsPrimaryId"))
            .filter(|id| !jsx::trim(id).is_empty())
            .cloned()
    };
    if let Some(primary) = primary(new).or_else(|| primary(old)) {
        result.set("projectActionsPrimaryId", str_value(&primary));
    }
    Value::Object(result)
}

/// `String(value)` as `Array.prototype.join` writes an element (`undefined` and `null` as nothing).
fn join_text(value: &Value) -> Vec<u16> {
    match value {
        Value::Undefined | Value::Null => Vec::new(),
        Value::Array(items) => {
            let mut out: Vec<u16> = Vec::new();
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(u16::from(b','));
                }
                out.extend(join_text(item));
            }
            out
        }
        other => other.to_js_string().units().to_vec(),
    }
}

/// The root-relative paths of an orphan's commands: `/\$(?:\{)?ROOT_(?:PROJECT|WORKTREE)_PATH\}?\/([A-Za-z0-9._/-]+)/g`.
fn root_relative_paths(content: &Value) -> Vec<Vec<u16>> {
    let list = |value: &Value| match value {
        Value::Array(items) => items.clone(),
        _ => Vec::new(),
    };
    let mut commands: Vec<Vec<u16>> = list(get(content, "setup-worktree"))
        .iter()
        .filter_map(jsv::as_str)
        .map(|text| text.units().to_vec())
        .collect();
    for action in list(get(content, "projectActions")) {
        commands.push(jsv::as_str(get(&action, "command")).map(|text| text.units().to_vec()).unwrap_or_default());
    }
    let allowed = |unit: u16| char::from_u32(u32::from(unit)).is_some_and(|c| c.is_ascii_alphanumeric() || "._/-".contains(c));
    let mut results: Vec<Vec<u16>> = Vec::new();
    for command in commands {
        let mut at = 0;
        while at < command.len() {
            let matched = (|| {
                let mut i = at;
                if command.get(i) != Some(&u16::from(b'$')) {
                    return None;
                }
                i += 1;
                if command.get(i) == Some(&u16::from(b'{')) {
                    i += 1;
                }
                let rest = &command[i..];
                let take = |word: &str, i: &mut usize| {
                    let word = units(word);
                    command[*i..].starts_with(&word).then(|| *i += word.len())
                };
                let _ = rest;
                take("ROOT_", &mut i)?;
                if take("PROJECT", &mut i).is_none() {
                    take("WORKTREE", &mut i)?;
                }
                take("_PATH", &mut i)?;
                let after_brace = if command.get(i) == Some(&u16::from(b'}')) && command.get(i + 1) == Some(&u16::from(b'/')) {
                    i + 1
                } else {
                    i
                };
                if command.get(after_brace) != Some(&u16::from(b'/')) {
                    return None;
                }
                let start = after_brace + 1;
                let mut end = start;
                while end < command.len() && allowed(command[end]) {
                    end += 1;
                }
                (end > start).then(|| (command[start..end].to_vec(), end))
            })();
            match matched {
                Some((path, end)) => {
                    if !results.contains(&path) {
                        results.push(path);
                    }
                    at = end;
                }
                None => at += 1,
            }
        }
    }
    results
}

/// `basenameOf(projectPath)`, in lower case.
fn project_basename(path: &Value) -> Vec<u16> {
    let Value::String(text) = path else { return Vec::new() };
    let replaced: Vec<u16> = text
        .units()
        .iter()
        .map(|unit| if *unit == u16::from(b'\\') { u16::from(b'/') } else { *unit })
        .collect();
    let end = replaced.iter().rposition(|unit| *unit != u16::from(b'/')).map_or(0, |at| at + 1);
    let normalized = &replaced[..end];
    let start = normalized.iter().rposition(|unit| *unit == u16::from(b'/')).map_or(0, |at| at + 1);
    jsx::to_lower(&normalized[start..])
}

/// `orphanMatchesProject(orphan, project)`.
fn orphan_matches(content: &Value, project: &Value) -> bool {
    let Some(path) = jsv::as_str(get(project, "path")).filter(|path| !jsx::trim(path).is_empty()) else {
        return false;
    };
    for relative in root_relative_paths(content) {
        if fsx::access(&pathjs::join(&[path.units(), &relative])).is_ok() {
            return true;
        }
    }
    let name = project_basename(get(project, "path"));
    if name.is_empty() {
        return false;
    }
    let list = |value: &Value| match value {
        Value::Array(items) => items.clone(),
        _ => Vec::new(),
    };
    let mut haystacks: Vec<Vec<u16>> = list(get(content, "setup-worktree")).iter().map(join_text).collect();
    for action in list(get(content, "projectActions")) {
        let part = |key: &str| {
            let value = get(&action, key);
            if jsv::truthy(value) { join_text(value) } else { Vec::new() }
        };
        let mut text = part("name");
        text.push(u16::from(b' '));
        text.extend(part("command"));
        haystacks.push(text);
    }
    let joined = jsx::to_lower(&haystacks.join(&u16::from(b' ')));
    devryan_config_text::js::contains(&joined, &name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &Value) -> String {
        String::from_utf8(jsx::stringify(value)).unwrap()
    }

    #[test]
    fn helpers_as_javascript() {
        assert_eq!(project_id_from_path(&s("/usr/bin")).to_string_lossy(), "path_L3Vzci9iaW4");
        assert_eq!(
            project_id_from_path(&s("/usr/lib/")).to_string_lossy(),
            project_id_from_path(&s("/usr/lib")).to_string_lossy()
        );
        assert_eq!(project_id_from_path(&s("///")).to_string_lossy(), "path_Ly8v");
        assert_eq!(normalize_pwa_app_name(&s("\tA\n\nB "), "").to_string_lossy(), "A B");
        assert_eq!(normalize_pwa_app_name(&s(" "), "x").to_string_lossy(), "x");
        assert_eq!(normalize_pwa_orientation(&s(" landscape "), "system"), "landscape");
        assert_eq!(normalize_icon_background(&s(" #ABC ")).map(|v| v.to_string_lossy()), Some("#abc".to_owned()));
        assert_eq!(normalize_icon_background(&s("nothex")), None);
        assert_eq!(
            tunnel_hostname(&s(" HTTPS://Example.COM:8443/path ")).map(|v| v.to_string_lossy()),
            Some("example.com".to_owned())
        );
        assert_eq!(
            tunnel_hostname(&s("A.example.com")).map(|v| v.to_string_lossy()),
            Some("a.example.com".to_owned())
        );
        assert_eq!(hostname_of("https://u:p@[::1]:80/x"), "[::1]");
        let paths = root_relative_paths(&object(vec![(
            "projectActions",
            Value::Array(vec![object(vec![("command", s("${ROOT_WORKTREE_PATH}/bin/true; $ROOT_PROJECT_PATH/.env"))])]),
        )]));
        assert_eq!(paths, vec![units("bin/true"), units(".env")]);
        let tokens = tunnel_preset_tokens(&object(vec![(" p ", s(" t1 ")), ("q", s("")), ("3", s("num"))]));
        assert_eq!(text(&tokens), "{\"3\":\"num\",\"p\":\"t1\"}");
        let (templates, changed) = normalize_notification_templates(&object(vec![
            (
                "completion",
                object(vec![("title", s("{agent_name} is ready")), ("message", s("{last_message}"))]),
            ),
            ("error", object(vec![("title", s("Custom")), ("message", s("Kept"))])),
        ]));
        assert!(changed);
        assert!(text(&templates).starts_with("{\"completion\":{\"title\":\"Session complete\""));
    }

    #[test]
    fn merges_project_configs() {
        let old = object(vec![
            ("projectNotes", s("old notes")),
            ("setup-worktree", Value::Array(vec![s("a"), s("")])),
            ("projectTodos", Value::Array(vec![object(vec![("id", s("t0"))]), object(vec![("id", s("t1"))])])),
        ]);
        let new = object(vec![("projectTodos", Value::Array(vec![object(vec![("id", s("t1")), ("text", s("new"))])]))]);
        let merged = merge_project_config(Some(&old), Some(&new), &s("/p/old"), &s("/p/new"), &s("/usr/bin"));
        assert_eq!(
            text(&merged),
            "{\"projectNotes\":\"old notes\",\"setup-worktree\":[\"a\"],\"projectTodos\":[{\"id\":\"t1\",\"text\":\"new\"},{\"id\":\"t0\"}],\"projectPath\":\"/usr/bin\"}"
        );
    }
}
