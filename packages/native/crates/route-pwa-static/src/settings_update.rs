//! The settings update path the server's `persistSettings` runs, as project-icons-composition.mjs composes it:
//! settings-helpers.js `sanitizeSettingsUpdate(payload)` (every field) and `formatSettingsResponse(settings)` with
//! `normalizeMobileKeyboardMode`; the pieces of settings-normalization-runtime.js it is given (the tunnel TTLs with
//! application.js's constants, `sanitizeTypographySizesPartial`, `sanitizeModelRefs`, `sanitizeSkillCatalogs`,
//! `sanitizeHiddenSkills`; the rest are src/settings.rs's); lib/tunnels/types.js `normalizeTunnelProvider`,
//! `normalizeTunnelMode` and `normalizeOptionalPath`; shared-runtime's `parseHelperModelSelection`.
//!
//! Values keep JavaScript's shape: members the runtime sets to `undefined` stay as `Value::Undefined` (spread over
//! the current settings they replace a stored value, and the file leaves them out). A JavaScript throw is
//! `Err(Failure)` with the error's message.

use devryan_js_layer::js::{JsObject, JsStr, Value};
use devryan_route_plans::jsv::{self, get, object, s};

use crate::fsx::{self, Failure};
use crate::jsx;
use crate::pathjs::{self, units};
use crate::settings::{self, Settings, str_value};

/// application.js's tunnel TTL constants, as the composition passes them.
pub const TUNNEL_BOOTSTRAP_TTL_DEFAULT_MS: f64 = 30.0 * 60.0 * 1000.0;
pub const TUNNEL_BOOTSTRAP_TTL_MIN_MS: f64 = 60.0 * 1000.0;
pub const TUNNEL_BOOTSTRAP_TTL_MAX_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
pub const TUNNEL_SESSION_TTL_DEFAULT_MS: f64 = 8.0 * 60.0 * 60.0 * 1000.0;
pub const TUNNEL_SESSION_TTL_MIN_MS: f64 = 5.0 * 60.0 * 1000.0;
pub const TUNNEL_SESSION_TTL_MAX_MS: f64 = 30.0 * 24.0 * 60.0 * 60.0 * 1000.0;
/// settings-helpers.js `HIDDEN_MODEL_REFS_LIMIT`.
pub const HIDDEN_MODEL_REFS_LIMIT: usize = 2048;

const NOTIFICATION_EVENTS: &[&str] = &["completion", "planReady", "error", "question", "permission", "subtask"];
const TYPOGRAPHY_KEYS: &[&str] = &["markdown", "code", "uiHeader", "uiLabel", "meta", "micro"];
const RESPONSE_STYLE_PRESETS: &[&str] = &[
    "actions",
    "concise",
    "detailed",
    "mentor",
    "pushback",
    "noFiller",
    "matchEnergy",
    "warmPeer",
    "custom",
];
const HELPER_SELECTION_KEYS: &[&str] = &["providerID", "modelID", "variant", "revision"];

/// `Math.max(a, b)` (+0 above -0; no NaN reaches it).
fn js_max(a: f64, b: f64) -> f64 {
    if a == 0.0 && b == 0.0 {
        if a.is_sign_negative() && b.is_sign_negative() { -0.0 } else { 0.0 }
    } else if a >= b {
        a
    } else {
        b
    }
}

/// `Math.min(a, b)` (-0 below +0; no NaN reaches it).
fn js_min(a: f64, b: f64) -> f64 {
    if a == 0.0 && b == 0.0 {
        if a.is_sign_negative() || b.is_sign_negative() { -0.0 } else { 0.0 }
    } else if a <= b {
        a
    } else {
        b
    }
}

/// `Math.max(min, Math.min(max, value))`.
fn clamp(value: f64, min: f64, max: f64) -> f64 {
    js_max(min, js_min(max, value))
}

/// `value.slice(0, length)` on UTF-16 code units.
fn slice(text: &JsStr, length: usize) -> JsStr {
    let units_of = text.units();
    JsStr::from_units(units_of[..units_of.len().min(length)].to_vec())
}

/// `value && typeof value === 'object'`.
fn is_object_value(value: &Value) -> bool {
    jsx::is_object(value)
}

/// `Object.entries(value)` of an object or an array.
fn entries(value: &Value) -> Vec<(JsStr, Value)> {
    match value {
        Value::Object(object) => object.iter().map(|(key, member)| (key, member.clone())).collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (JsStr::from(index.to_string()), item.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

/// `target[key] = value` on a plain object: a `"__proto__"` key sets the prototype (an object) or is ignored (a
/// primitive), never an own property.
fn assign(target: &mut JsObject, key: JsStr, value: Value) {
    if !jsv::same(&key, "__proto__") {
        target.insert(key, value);
    }
}

/// `typeof value === 'string' ? value.trim() : <none>`.
fn trimmed_str(value: &Value) -> Option<JsStr> {
    jsv::as_str(value).map(jsx::trim)
}

/// `/[\x00-\x20\x7f]/.test(text)`.
fn has_control(text: &JsStr) -> bool {
    text.units().iter().any(|unit| *unit <= 0x20 || *unit == 0x7f)
}

/// shared-runtime `parseHelperModelSelection(value)`.
pub fn parse_helper_model_selection(value: &Value) -> Option<Value> {
    let Value::Object(members) = value else { return None };
    if members.iter().any(|(key, _)| !HELPER_SELECTION_KEYS.iter().any(|known| jsv::same(&key, known))) {
        return None;
    }
    let valid = |member: &Value| jsv::as_str(member).is_some_and(|text| !text.is_empty() && text.len() <= 256 && !has_control(text));
    let (provider, model, revision, variant) = (get(value, "providerID"), get(value, "modelID"), get(value, "revision"), get(value, "variant"));
    if !valid(provider) || !valid(model) || !valid(revision) {
        return None;
    }
    if !matches!(variant, Value::Undefined) && !valid(variant) {
        return None;
    }
    let mut out = JsObject::new();
    out.set("providerID", provider.clone());
    out.set("modelID", model.clone());
    if !matches!(variant, Value::Undefined) {
        out.set("variant", variant.clone());
    }
    out.set("revision", revision.clone());
    Some(Value::Object(out))
}

/// tunnels/types.js `normalizeTunnelProvider(value)` of a string: the one supported provider.
fn normalize_tunnel_provider(value: &JsStr) -> JsStr {
    let provider = jsx::to_lower(jsx::trim(value).units());
    if provider == units("cloudflare") {
        JsStr::from_units(provider)
    } else {
        JsStr::from("cloudflare")
    }
}

/// tunnels/types.js `normalizeTunnelMode(value)` of a string.
fn normalize_tunnel_mode(value: &JsStr) -> JsStr {
    let mode = JsStr::from_units(jsx::to_lower(jsx::trim(value).units()));
    for known in ["quick", "managed-remote", "managed-local"] {
        if jsv::same(&mode, known) {
            return JsStr::from(known);
        }
    }
    JsStr::from("quick")
}

/// `sanitizeTypographySizesPartial(input)`.
pub fn sanitize_typography_sizes_partial(input: &Value) -> Value {
    if !is_object_value(input) {
        return Value::Undefined;
    }
    let mut result = JsObject::new();
    for key in TYPOGRAPHY_KEYS {
        let member = get(input, key);
        if jsv::is_nonempty_str(member) {
            result.set(key, member.clone());
        }
    }
    if result.is_empty() { Value::Undefined } else { Value::Object(result) }
}

/// `sanitizeModelRefs(input, limit)`.
pub fn sanitize_model_refs(input: &Value, limit: usize) -> Value {
    let Value::Array(items) = input else { return Value::Undefined };
    let mut result: Vec<Value> = Vec::new();
    let mut seen: Vec<Vec<u16>> = Vec::new();
    for entry in items {
        if !is_object_value(entry) {
            continue;
        }
        let provider = jsx::trimmed(get(entry, "providerID"));
        let model = jsx::trimmed(get(entry, "modelID"));
        if provider.is_empty() || model.is_empty() {
            continue;
        }
        let mut key = provider.units().to_vec();
        key.push(u16::from(b'/'));
        key.extend_from_slice(model.units());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        result.push(object(vec![("providerID", str_value(&provider)), ("modelID", str_value(&model))]));
        if result.len() >= limit {
            break;
        }
    }
    Value::Array(result)
}

/// `sanitizeSkillCatalogs(input)`.
pub fn sanitize_skill_catalogs(input: &Value) -> Value {
    let Value::Array(items) = input else { return Value::Undefined };
    let mut result: Vec<Value> = Vec::new();
    let mut seen: Vec<JsStr> = Vec::new();
    for entry in items {
        if !is_object_value(entry) {
            continue;
        }
        let [id, label, source, subpath, git_identity] = ["id", "label", "source", "subpath", "gitIdentityId"].map(|key| jsx::trimmed(get(entry, key)));
        if id.is_empty() || label.is_empty() || source.is_empty() || seen.contains(&id) {
            continue;
        }
        seen.push(id.clone());
        let mut catalog = JsObject::new();
        catalog.set("id", str_value(&id));
        catalog.set("label", str_value(&label));
        catalog.set("source", str_value(&source));
        if !subpath.is_empty() {
            catalog.set("subpath", str_value(&subpath));
        }
        if !git_identity.is_empty() {
            catalog.set("gitIdentityId", str_value(&git_identity));
        }
        result.push(Value::Object(catalog));
    }
    Value::Array(result)
}

/// `{ ...target, ...value }` written as the runtime's `result.key = value` (the key keeps its place if set).
fn set(result: &mut JsObject, key: &str, value: Value) {
    result.set(key, value);
}

impl Settings {
    /// `sanitizeHiddenSkills(input)`.
    pub fn sanitize_hidden_skills(&self, input: &Value) -> Value {
        let Value::Array(items) = input else { return Value::Undefined };
        let mut result: Vec<Value> = Vec::new();
        let mut seen: Vec<JsStr> = Vec::new();
        for entry in items {
            if !is_object_value(entry) {
                continue;
            }
            let name = jsx::trimmed(get(entry, "name"));
            let raw_path = jsx::trimmed(get(entry, "path"));
            let normalized_path = if raw_path.is_empty() {
                JsStr::new()
            } else {
                let resolved = JsStr::from_units(pathjs::resolve(&[self.normalize_directory_path(&raw_path).units()]));
                self.normalize_path_for_persistence(&resolved)
            };
            let scope = get(entry, "scope");
            let scope = (jsv::is(scope, "user") || jsv::is(scope, "project")).then(|| scope.clone());
            let source = get(entry, "source");
            let source = (jsv::is(source, "opencode") || jsv::is(source, "claude") || jsv::is(source, "agents")).then(|| source.clone());
            if name.is_empty() || normalized_path.is_empty() || seen.contains(&normalized_path) {
                continue;
            }
            seen.push(normalized_path.clone());
            let mut skill = JsObject::new();
            skill.set("name", str_value(&name));
            skill.set("path", str_value(&normalized_path));
            if let Some(scope) = scope {
                skill.set("scope", scope);
            }
            if let Some(source) = source {
                skill.set("source", source);
            }
            result.push(Value::Object(skill));
        }
        Value::Array(result)
    }

    /// tunnels/types.js `normalizeOptionalPath(value)` of a non-empty trimmed string, the runtime HOME as
    /// `os.homedir()`: the path inside HOME, or the TunnelServiceError it throws.
    fn normalize_optional_path(&self, trimmed: &JsStr) -> fsx::Result<JsStr> {
        let text = jsx::trim(trimmed);
        if text.is_empty() {
            return Ok(JsStr::new());
        }
        let home = self.home();
        let tilde = u16::from(b'~');
        let text_units = text.units();
        let resolved = if text_units == [tilde] {
            home.to_vec()
        } else if text_units.len() >= 2 && text_units[0] == tilde && (text_units[1] == u16::from(b'/') || text_units[1] == u16::from(b'\\')) {
            pathjs::join(&[home, &text_units[2..]])
        } else {
            pathjs::resolve(&[text_units])
        };
        let mut prefix = home.to_vec();
        prefix.push(u16::from(b'/'));
        if resolved != home && !resolved.starts_with(&prefix) {
            return Err(Failure::thrown(format!(
                "Config path must be within the home directory ({}). Got: {}",
                pathjs::lossy(home),
                pathjs::lossy(&resolved)
            )));
        }
        Ok(JsStr::from_units(resolved))
    }

    /// settings-helpers.js `sanitizeSettingsUpdate(payload)`: the recognised fields, normalized, in the runtime's
    /// order (an object; `Err` for the TunnelServiceError of a config path outside HOME and the TypeError of a
    /// `null` entry in `usageModelGroups`).
    pub fn sanitize_settings_update(&self, payload: &Value) -> fsx::Result<Value> {
        let mut result = JsObject::new();
        if !is_object_value(payload) {
            return Ok(Value::Object(result));
        }
        let c = payload;
        let field = |key: &str| get(c, key);
        let r = &mut result;

        let copy_nonempty = |r: &mut JsObject, key: &str| {
            if jsv::is_nonempty_str(field(key)) {
                set(r, key, field(key).clone());
            }
        };
        let copy_bool = |r: &mut JsObject, key: &str| {
            if let Value::Bool(flag) = field(key) {
                set(r, key, Value::Bool(*flag));
            }
        };
        let copy_trimmed_nonempty = |r: &mut JsObject, key: &str| {
            if let Some(trimmed) = trimmed_str(field(key)).filter(|text| !text.is_empty()) {
                set(r, key, str_value(&trimmed));
            }
        };
        let copy_trimmed_or_undefined = |r: &mut JsObject, key: &str| {
            if let Some(trimmed) = trimmed_str(field(key)) {
                set(r, key, if trimmed.is_empty() { Value::Undefined } else { str_value(&trimmed) });
            }
        };
        let copy_mode = |r: &mut JsObject, key: &str, allowed: &[&str]| {
            if let Some(mode) = trimmed_str(field(key))
                && allowed.iter().any(|known| jsv::same(&mode, known))
            {
                set(r, key, str_value(&mode));
            }
        };
        let copy_one_of = |r: &mut JsObject, key: &str, allowed: &[&str]| {
            if allowed.iter().any(|known| jsv::is(field(key), known)) {
                set(r, key, field(key).clone());
            }
        };
        let copy_number = |r: &mut JsObject, key: &str, map: &dyn Fn(f64) -> f64| {
            if let Some(n) = jsx::finite(field(key)) {
                set(r, key, Value::Number(map(n)));
            }
        };
        let copy_bounded_text = |r: &mut JsObject, key: &str, limit: usize| {
            if let Some(trimmed) = trimmed_str(field(key))
                && trimmed.len() <= limit
            {
                set(r, key, str_value(&trimmed));
            }
        };
        let copy_non_negative_integer = |r: &mut JsObject, key: &str| {
            if jsv::is_integer(field(key)) && jsv::number(field(key)).is_some_and(|n| n >= 0.0) {
                set(r, key, field(key).clone());
            }
        };

        copy_nonempty(r, "themeId");
        if jsv::is_safe_integer(field("themeCatalogVersion")) && jsv::number(field("themeCatalogVersion")).is_some_and(|n| n >= 0.0) {
            set(r, "themeCatalogVersion", field("themeCatalogVersion").clone());
        }
        copy_one_of(r, "themeVariant", &["light", "dark"]);
        copy_bool(r, "useSystemTheme");
        copy_nonempty(r, "lightThemeId");
        copy_nonempty(r, "darkThemeId");
        for key in ["splashBgLight", "splashFgLight", "splashBgDark", "splashFgDark"] {
            copy_trimmed_nonempty(r, key);
        }
        if jsv::is(field("lastDirectory"), "") {
            set(r, "lastDirectory", s(""));
        } else if let Value::String(text) = field("lastDirectory") {
            let normalized = self.normalize_path_for_persistence(text);
            if !normalized.is_empty() {
                set(r, "lastDirectory", str_value(&normalized));
            }
        }
        if let Value::String(text) = field("homeDirectory")
            && !text.is_empty()
        {
            let normalized = self.normalize_path_for_persistence(text);
            if !normalized.is_empty() {
                set(r, "homeDirectory", str_value(&normalized));
            }
        }
        if let Value::String(text) = field("opencodeBinary") {
            set(r, "opencodeBinary", str_value(&jsx::trim(&self.normalize_directory_path(text))));
        }
        copy_bool(r, "desktopLanAccessEnabled");
        copy_bool(r, "desktopKeepAwakeEnabled");
        copy_bool(r, "agentBrowserControlEnabled");
        if let Some(projects) = self.sanitize_projects(field("projects")) {
            set(r, "projects", Value::Array(projects));
        }
        copy_nonempty(r, "activeProjectId");
        let path_array = |items: &[Value]| {
            let mapped: Vec<Value> = items
                .iter()
                .map(|entry| match entry {
                    Value::String(text) => str_value(&self.normalize_path_for_persistence(text)),
                    other => other.clone(),
                })
                .filter(jsv::is_nonempty_str)
                .collect();
            settings::string_array(&settings::normalize_string_array(&Value::Array(mapped)))
        };
        if let Value::Array(items) = field("approvedDirectories") {
            set(r, "approvedDirectories", path_array(items));
        }
        if let value @ Value::Array(_) = field("securityScopedBookmarks") {
            set(r, "securityScopedBookmarks", settings::string_array(&settings::normalize_string_array(value)));
        }
        if let Value::Array(items) = field("pinnedDirectories") {
            set(r, "pinnedDirectories", path_array(items));
        }
        copy_nonempty(r, "uiFont");
        copy_nonempty(r, "monoFont");
        copy_nonempty(r, "markdownDisplayMode");
        copy_trimmed_nonempty(r, "githubClientId");
        copy_trimmed_nonempty(r, "githubScopes");
        copy_bool(r, "showReasoningTraces");
        copy_bool(r, "showTextJustificationActivity");
        copy_bool(r, "showDeletionDialog");
        copy_bool(r, "nativeNotificationsEnabled");
        copy_mode(r, "notificationMode", &["always", "hidden-only"]);
        for key in [
            "notifyOnSubtasks",
            "notifyOnCompletion",
            "notifyOnPlanReady",
            "notifyOnError",
            "notifyOnQuestion",
            "notifyOnPermission",
        ] {
            copy_bool(r, key);
        }
        let templates_in = field("notificationTemplates");
        if is_object_value(templates_in) {
            let mut templates = JsObject::new();
            for event in NOTIFICATION_EVENTS {
                let entry = get(templates_in, event);
                if !is_object_value(entry) {
                    continue;
                }
                let (title, message) = (get(entry, "title"), get(entry, "message"));
                if jsv::as_str(title).is_none() || jsv::as_str(message).is_none() {
                    continue;
                }
                templates.set(event, object(vec![("title", title.clone()), ("message", message.clone())]));
            }
            if !templates.is_empty() {
                set(r, "notificationTemplates", Value::Object(templates));
            }
        }
        copy_bool(r, "summarizeLastMessage");
        copy_number(r, "summaryThreshold", &|n| js_max(0.0, jsx::round(n)));
        copy_number(r, "summaryLength", &|n| js_max(10.0, jsx::round(n)));
        copy_number(r, "maxLastMessageLength", &|n| js_max(10.0, jsx::round(n)));
        copy_bool(r, "usageAutoRefresh");
        copy_number(r, "usageRefreshIntervalMs", &|n| clamp(jsx::round(n), 30000.0, 300000.0));
        copy_one_of(r, "usageDisplayMode", &["usage", "remaining"]);
        copy_bool(r, "usageShowPredValues");
        if let value @ Value::Array(_) = field("usageDropdownProviders") {
            set(r, "usageDropdownProviders", settings::string_array(&settings::normalize_string_array(value)));
        }
        copy_bool(r, "autoDeleteEnabled");
        copy_number(r, "autoDeleteAfterDays", &|n| clamp(jsx::round(n), 1.0, 365.0));
        copy_bool(r, "sessionRetentionArchivedOnly");
        copy_one_of(r, "sessionRetentionAction", &["archive", "delete"]);
        if matches!(field("tunnelBootstrapTtlMs"), Value::Null) {
            set(r, "tunnelBootstrapTtlMs", Value::Null);
        } else {
            copy_number(r, "tunnelBootstrapTtlMs", &|n| {
                clamp(jsx::round(n), TUNNEL_BOOTSTRAP_TTL_MIN_MS, TUNNEL_BOOTSTRAP_TTL_MAX_MS)
            });
        }
        copy_number(r, "tunnelSessionTtlMs", &|n| {
            clamp(jsx::round(n), TUNNEL_SESSION_TTL_MIN_MS, TUNNEL_SESSION_TTL_MAX_MS)
        });
        if let Value::String(text) = field("tunnelProvider") {
            set(r, "tunnelProvider", str_value(&normalize_tunnel_provider(text)));
        }
        if let Value::String(text) = field("tunnelMode") {
            set(r, "tunnelMode", str_value(&normalize_tunnel_mode(text)));
        }
        match field("managedLocalTunnelConfigPath") {
            Value::Null => {
                set(r, "managedLocalTunnelConfigPath", Value::Null);
            }
            Value::String(text) => {
                let trimmed = jsx::trim(text);
                let value = if trimmed.is_empty() {
                    Value::Null
                } else {
                    str_value(&self.normalize_optional_path(&trimmed)?)
                };
                set(r, "managedLocalTunnelConfigPath", value);
            }
            _ => {}
        }
        if let hostname @ Value::String(_) = field("managedRemoteTunnelHostname") {
            let normalized = settings::tunnel_hostname(hostname).map_or(Value::Undefined, Value::String);
            set(r, "managedRemoteTunnelHostname", normalized);
        }
        match field("managedRemoteTunnelToken") {
            Value::Null => {
                set(r, "managedRemoteTunnelToken", Value::Null);
            }
            Value::String(token) => {
                set(r, "managedRemoteTunnelToken", str_value(&jsx::trim(token)));
            }
            _ => {}
        }
        let presets = settings::tunnel_presets(field("managedRemoteTunnelPresets"));
        if jsv::truthy(&presets) {
            set(r, "managedRemoteTunnelPresets", presets);
        }
        let tokens = settings::tunnel_preset_tokens(field("managedRemoteTunnelPresetTokens"));
        if jsv::truthy(&tokens) {
            set(r, "managedRemoteTunnelPresetTokens", tokens);
        }
        copy_trimmed_or_undefined(r, "managedRemoteTunnelSelectedPresetId");
        let typography = sanitize_typography_sizes_partial(field("typographySizes"));
        if jsv::truthy(&typography) {
            set(r, "typographySizes", typography);
        }
        if let Some(selection) = parse_helper_model_selection(field("helperModelSelection")) {
            set(r, "helperModelSelection", selection);
        }
        copy_trimmed_or_undefined(r, "defaultModel");
        copy_trimmed_or_undefined(r, "defaultVariant");
        copy_trimmed_or_undefined(r, "defaultAgent");
        copy_bool(r, "defaultPlanMode");
        copy_trimmed_or_undefined(r, "defaultGitIdentityId");
        copy_bool(r, "queueModeEnabled");
        copy_bool(r, "autoCreateWorktree");
        copy_bool(r, "gitmojiEnabled");
        copy_bool(r, "defaultFileViewerPreview");
        copy_trimmed_or_undefined(r, "zenModel");
        copy_trimmed_or_undefined(r, "gitProviderId");
        copy_trimmed_or_undefined(r, "gitModelId");
        // `normalizePwaAppName(value, undefined)` and `normalizePwaOrientation(value, undefined)`: an `undefined`
        // argument takes the parameter's default, so the fallbacks are `''` and `'system'`.
        if let name @ Value::String(_) = field("pwaAppName") {
            let normalized = settings::pwa_app_name(name, false).unwrap_or_default();
            set(r, "pwaAppName", str_value(&normalized));
        }
        if let Some(orientation) = trimmed_str(field("pwaOrientation")) {
            let known = ["system", "portrait", "landscape"].iter().any(|known| jsv::same(&orientation, known));
            set(r, "pwaOrientation", if known { str_value(&orientation) } else { s("system") });
        }
        copy_mode(r, "mobileKeyboardMode", &["native", "resize-content"]);
        copy_mode(r, "toolCallExpansion", &["collapsed", "activity", "detailed", "changes"]);
        copy_bool(r, "inputSpellcheckEnabled");
        copy_bool(r, "showToolFileIcons");
        copy_bool(r, "showExpandedBashTools");
        copy_bool(r, "showExpandedEditTools");
        copy_mode(r, "timeFormatPreference", &["auto", "12h", "24h"]);
        copy_mode(r, "weekStartPreference", &["auto", "sunday", "monday"]);
        copy_mode(r, "chatRenderMode", &["sorted", "live"]);
        copy_mode(r, "messageStreamTransport", &["auto", "ws", "sse"]);
        copy_mode(r, "activityRenderMode", &["collapsed", "summary"]);
        copy_mode(r, "mermaidRenderingMode", &["svg", "ascii"]);
        copy_mode(r, "userMessageRenderingMode", &["markdown", "plain"]);
        copy_bool(r, "stickyUserHeader");
        copy_bool(r, "showSplitAssistantMessageActions");
        copy_number(r, "fontSize", &|n| clamp(jsx::round(n), 50.0, 200.0));
        copy_number(r, "chatWidth", &|n| {
            let clamped = clamp(n, 640.0, 1408.0);
            640.0 + jsx::round((clamped - 640.0) / 16.0) * 16.0
        });
        copy_number(r, "terminalFontSize", &|n| clamp(jsx::round(n), 9.0, 52.0));
        copy_number(r, "padding", &|n| clamp(jsx::round(n), 50.0, 200.0));
        copy_number(r, "cornerRadius", &|n| clamp(jsx::round(n), 0.0, 32.0));
        copy_number(r, "inputBarOffset", &|n| clamp(jsx::round(n), 0.0, 100.0));
        let favorites = sanitize_model_refs(field("favoriteModels"), 64);
        if jsv::truthy(&favorites) {
            set(r, "favoriteModels", favorites);
        }
        copy_non_negative_integer(r, "favoriteModelsUpdatedAt");
        let hidden = sanitize_model_refs(field("hiddenModels"), HIDDEN_MODEL_REFS_LIMIT);
        if jsv::truthy(&hidden) {
            set(r, "hiddenModels", hidden);
        }
        copy_non_negative_integer(r, "hiddenModelsUpdatedAt");
        let recent = sanitize_model_refs(field("recentModels"), 16);
        if jsv::truthy(&recent) {
            set(r, "recentModels", recent);
        }
        copy_mode(r, "diffLayoutPreference", &["dynamic", "inline", "side-by-side"]);
        copy_mode(r, "diffViewMode", &["single", "stacked"]);
        copy_mode(r, "gitChangesViewMode", &["flat", "tree"]);
        copy_bool(r, "directoryShowHidden");
        copy_bool(r, "filesViewShowGitignored");
        copy_trimmed_nonempty(r, "openInAppId");
        copy_number(r, "messageLimit", &|n| clamp(jsx::round(n), 10.0, 500.0));
        let catalogs = sanitize_skill_catalogs(field("skillCatalogs"));
        if jsv::truthy(&catalogs) {
            set(r, "skillCatalogs", catalogs);
        }
        let hidden_skills = self.sanitize_hidden_skills(field("hiddenSkills"));
        if jsv::truthy(&hidden_skills) {
            set(r, "hiddenSkills", hidden_skills);
        }
        for key in ["usageSelectedModels", "usageCollapsedFamilies", "usageExpandedFamilies"] {
            let input = field(key);
            if !is_object_value(input) {
                continue;
            }
            let mut sanitized = JsObject::new();
            for (provider, list) in entries(input) {
                let Value::Array(items) = &list else { continue };
                let valid: Vec<Value> = items.iter().filter(|item| jsv::is_nonempty_str(item)).cloned().collect();
                if !valid.is_empty() {
                    assign(&mut sanitized, provider, Value::Array(valid));
                }
            }
            if !sanitized.is_empty() {
                set(r, key, Value::Object(sanitized));
            }
        }
        let groups_in = field("usageModelGroups");
        if is_object_value(groups_in) {
            let mut sanitized = JsObject::new();
            for (provider, config) in entries(groups_in) {
                if let Some(kind) = match config {
                    Value::Null => Some("null"),
                    Value::Undefined => Some("undefined"),
                    _ => None,
                } {
                    return Err(Failure::thrown(format!("Cannot read properties of {kind} (reading 'customGroups')")));
                }
                let mut provider_config = JsObject::new();
                if let Value::Array(groups) = get(&config, "customGroups") {
                    let valid: Vec<Value> = groups
                        .iter()
                        .filter(|group| jsv::truthy(group) && jsv::as_str(get(group, "id")).is_some() && jsv::as_str(get(group, "label")).is_some())
                        .map(|group| {
                            let id = jsv::as_str(get(group, "id")).map(|id| slice(id, 64)).unwrap_or_default();
                            let label = jsv::as_str(get(group, "label")).map(|label| slice(label, 128)).unwrap_or_default();
                            let models = match get(group, "models") {
                                Value::Array(models) => models.iter().filter(|model| jsv::as_str(model).is_some()).take(500).cloned().collect(),
                                _ => Vec::new(),
                            };
                            let order = get(group, "order");
                            let order = if jsv::number(order).is_some() { order.clone() } else { Value::Number(0.0) };
                            object(vec![
                                ("id", str_value(&id)),
                                ("label", str_value(&label)),
                                ("models", Value::Array(models)),
                                ("order", order),
                            ])
                        })
                        .collect();
                    if !valid.is_empty() {
                        provider_config.set("customGroups", Value::Array(valid));
                    }
                }
                let assignments_in = get(&config, "modelAssignments");
                if is_object_value(assignments_in) {
                    let mut assignments = JsObject::new();
                    for (model, group) in entries(assignments_in) {
                        if jsv::as_str(&group).is_some() {
                            assign(&mut assignments, model, group);
                        }
                    }
                    if !assignments.is_empty() {
                        provider_config.set("modelAssignments", Value::Object(assignments));
                    }
                }
                let renamed_in = get(&config, "renamedGroups");
                if is_object_value(renamed_in) {
                    let mut renamed = JsObject::new();
                    for (group, label) in entries(renamed_in) {
                        if let Some(label) = jsv::as_str(&label) {
                            assign(&mut renamed, group, str_value(&slice(label, 128)));
                        }
                    }
                    if !renamed.is_empty() {
                        provider_config.set("renamedGroups", Value::Object(renamed));
                    }
                }
                if !provider_config.is_empty() {
                    assign(&mut sanitized, provider, Value::Object(provider_config));
                }
            }
            if !sanitized.is_empty() {
                set(r, "usageModelGroups", Value::Object(sanitized));
            }
        }
        copy_bool(r, "reportUsage");
        if let Value::String(text) = field("globalBehaviorPrompt")
            && text.len() <= 1024 * 1024
        {
            set(r, "globalBehaviorPrompt", field("globalBehaviorPrompt").clone());
        }
        copy_bool(r, "responseStyleEnabled");
        copy_one_of(r, "responseStylePreset", RESPONSE_STYLE_PRESETS);
        if let Value::String(text) = field("responseStyleCustomInstructions")
            && text.len() <= 50_000
        {
            set(r, "responseStyleCustomInstructions", field("responseStyleCustomInstructions").clone());
        }
        copy_mode(r, "sttProvider", &["browser", "server", "macos", "wasm"]);
        copy_bounded_text(r, "sttServerUrl", 2048);
        copy_bounded_text(r, "sttModel", 256);
        copy_bounded_text(r, "wasmSttModel", 256);
        copy_bounded_text(r, "sttLanguage", 64);
        copy_number(r, "sttSilenceThresholdDb", &|n| clamp(n, -100.0, 0.0));
        copy_number(r, "sttSilenceHoldMs", &|n| clamp(n, 100.0, 10_000.0));
        Ok(Value::Object(result))
    }

    /// settings-helpers.js `formatSettingsResponse(settings)`: the settings as the client is answered (`Err` where
    /// `sanitizeSettingsUpdate` throws, or for a `null` or `undefined` settings value).
    pub fn format_settings_response(&self, settings: &Value) -> fsx::Result<Value> {
        let sanitized = self.sanitize_settings_update(settings)?;
        let mut sanitized = sanitized.as_object().cloned().unwrap_or_default();
        if !matches!(sanitized.get_str("chatWidth"), Some(Value::Number(_))) && matches!(get(settings, "wideChatLayoutEnabled"), Value::Bool(true)) {
            sanitized.set("chatWidth", Value::Number(1024.0));
        }
        sanitized.remove(&JsStr::from("managedRemoteTunnelToken"));
        sanitized.remove(&JsStr::from("managedRemoteTunnelPresetTokens"));
        if let Some(kind) = match settings {
            Value::Null => Some("null"),
            Value::Undefined => Some("undefined"),
            _ => None,
        } {
            return Err(Failure::thrown(format!("Cannot read properties of {kind} (reading 'approvedDirectories')")));
        }
        let list = |key: &str| settings::string_array(&settings::normalize_string_array(get(settings, key)));
        let has_token = jsv::as_str(get(settings, "managedRemoteTunnelToken")).is_some_and(|token| !jsx::trim(token).is_empty());
        let mut out = sanitized;
        out.set("hasManagedRemoteTunnelToken", Value::Bool(has_token));
        if let Some(name) = settings::pwa_app_name(get(settings, "pwaAppName"), false) {
            out.set("pwaAppName", str_value(&name));
        }
        let orientation = trimmed_str(get(settings, "pwaOrientation"))
            .filter(|text| ["system", "portrait", "landscape"].iter().any(|known| jsv::same(text, known)))
            .unwrap_or_else(|| JsStr::from("system"));
        out.set("pwaOrientation", str_value(&orientation));
        let keyboard = trimmed_str(get(settings, "mobileKeyboardMode"))
            .filter(|text| ["native", "resize-content"].iter().any(|known| jsv::same(text, known)))
            .unwrap_or_else(|| JsStr::from("native"));
        out.set("mobileKeyboardMode", str_value(&keyboard));
        out.set("approvedDirectories", list("approvedDirectories"));
        out.set("securityScopedBookmarks", list("securityScopedBookmarks"));
        out.set("pinnedDirectories", list("pinnedDirectories"));
        out.set("typographySizes", sanitize_typography_sizes_partial(get(settings, "typographySizes")));
        let reasoning = match (get(settings, "showReasoningTraces"), out.get_str("showReasoningTraces")) {
            (Value::Bool(flag), _) | (_, Some(Value::Bool(flag))) => *flag,
            _ => false,
        };
        out.set("showReasoningTraces", Value::Bool(reasoning));
        Ok(Value::Object(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn math_as_javascript() {
        assert!(js_max(0.0, -0.0).is_sign_positive());
        assert!(js_min(0.0, -0.0).is_sign_negative());
        assert!(clamp(-0.0, -100.0, 0.0).is_sign_negative());
        assert!(clamp(jsx::round(-0.3), 0.0, 100.0).is_sign_positive());
        assert_eq!(clamp(jsx::round(1e300), 9.0, 52.0), 52.0);
    }
}
