//! `packages/ui/src/stores/useProjectsStore.ts` (family `projects-store`, package C25): the project list and the
//! active project, a zustand store behind the dev-gated devtools middleware, beside one module binding,
//! `shouldSortNextSettingsSync` (`let`): only the first settings sync sorts the incoming list. Inlined:
//! `lib/projectDisplayName.ts`, `lib/projectId.ts` (the path's UTF-8 in URL-safe base64) and `lib/projectMeta.ts`'s
//! colours (pure).
//!
//! The module's load (package C25, `globalsAtLoad`): it takes the safe storage (`getSafeStorage()`, an `atLoad` port),
//! reads and sanitizes the stored list (`JSON.parse` inside a `try`), sorts it, reads the stored active project, and
//! then zustand's devtools middleware and the module's settings-synced listener each read `window`: a window there is
//! refused (no recording answers the devtools extension or the listener).
//!
//! Every path is normalized as the module does: trimmed, a leading `~` expanded with the stored home (a port call on
//! the storage each time) or the directory store's (`useDirectoryStore.getState().homeDirectory`), backslashes made
//! slashes and trailing slashes dropped. Names sort with `new Intl.Collator(undefined, { numeric: true, sensitivity:
//! 'base' })` (`js::collation::numeric_base_compare`, decision CD4): a name beyond printable ASCII is refused.
//!
//! The ports: the storage, the client's `setDirectory`, the desktop settings (`updateDesktopSettings`, its promise
//! dropped), the directory store's moves, the stream debug switch, the session UI store (`setState` with an updater
//! the module makes, which the store calls back inside the call: a closure that runs without the unit; the managed
//! sync's draft reselected in a `queueMicrotask` job), the principal, the toasts, the managed projects API
//! (`updateManagedProject`, rolled back in its `.catch`), and the i18n store with its formatter. The icon flows are
//! async functions over the global `fetch` (its response a port object); an upload's `FileReader` is refused.
//!
//! The family's code borrows the unit only between port calls and store notifications (`StoreFamily::REENTRANT`): the
//! actions call one another through the state (`get().setActiveProject(...)`), and a test's listener may call back.

use crate::ctx::Ctx;
use crate::js::collation::numeric_base_compare;
use crate::js::{Js, Kind, Obj, Props, Proto, Str, Value, error, get, iterate, json_parse, json_stringify, s, spread_into, strict_equals, to_string, truthy};
use crate::plant;
use crate::promise::{self, Flow, Outcome};

use super::arg;
use super::store::{Callable, Core, Handle, Shared, StoreFamily, Unit, copy_map, detached_state, map_delete, record, set_detached, with_unit};

/// The module's function exports besides the store, in module order.
pub const EXPORTS: &[&str] = &[
    "isIntegrateTempProjectPath",
    "normalizeGeneratedProjectLabels",
    "sortProjectsAlphabetically",
    "projectManagedAssignments",
];

/// The module ports (export names; the port map names the modules).
pub const PORTS: &[&str] = &[
    "getSafeStorage",
    "opencodeClient",
    "updateDesktopSettings",
    "useDirectoryStore",
    "streamDebugEnabled",
    "useSessionUIStore",
    "getAuthPrincipal",
    "toast",
    "updateManagedProject",
    "formatMessage",
    "useI18nStore",
];

/// The module state bindings (the port map's order).
pub const BINDINGS: &[&str] = &["shouldSortNextSettingsSync"];

const ACTIONS: &[&str] = &[
    "validateProjectPath",
    "addProject",
    "removeProject",
    "setActiveProject",
    "setActiveProjectIdOnly",
    "renameProject",
    "updateProjectMeta",
    "uploadProjectIcon",
    "removeProjectIcon",
    "discoverProjectIcon",
    "reorderProjects",
    "synchronizeManagedAssignments",
    "synchronizeFromSettings",
    "getActiveProject",
];

/// `PROJECT_COLORS.map((c) => c.key)` (`lib/projectMeta.ts`).
const COLOR_KEYS: &[&str] = &["keyword", "string", "number", "type", "constant", "comment", "error", "primary", "success"];

const PROJECTS_STORAGE_KEY: &str = "projects";
const ACTIVE_PROJECT_STORAGE_KEY: &str = "activeProjectId";
const INTEGRATE_TMP_PREFIX: &str = "devryan-integrate-";
const ADMIN_ONLY: &str = "projectEditDialog.toast.adminOnly";
const FAILED_TO_SAVE: &str = "projectEditDialog.toast.failedToSave";
const ICON_LIMIT: f64 = 5.0 * 1024.0 * 1024.0;

const SLASH: u16 = b'/' as u16;
const BACKSLASH: u16 = b'\\' as u16;
const TILDE: u16 = b'~' as u16;

type H = Handle<ProjectsStore>;

/// The module: the sort switch, the storage it took while it loaded, and the handle its jobs reach the unit by.
pub struct ProjectsStore {
    should_sort: Value,
    storage: Value,
    handle: H,
}

fn plain(props: Props) -> Value {
    Value::Object(Obj::new(Kind::Object(Proto::Object), props))
}

fn array(items: Vec<Value>) -> Value {
    Value::Object(Obj::array(items))
}

fn string(units: Vec<u16>) -> Value {
    Value::String(units.into())
}

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// A string's code units; anything else is the engine's TypeError (`<expression>.<method> is not a function`).
fn text_of(value: &Value, expression: &str, method: &str) -> Js<Str> {
    match value {
        Value::String(text) => Ok(text.clone()),
        _ => Err(error("TypeError", &format!("{expression}.{method} is not a function"))),
    }
}

/// `text.replace(/\\/g, '/')`.
fn forward_slashes(text: &[u16]) -> Vec<u16> {
    if plant::on("pj-backslashes-kept") {
        return text.to_vec();
    }
    text.iter().map(|unit| if *unit == BACKSLASH { SLASH } else { *unit }).collect()
}

/// `text.replace(/\/+$/, '')`.
fn without_trailing_slashes(text: &[u16]) -> Vec<u16> {
    let end = text.iter().rposition(|unit| *unit != SLASH).map_or(0, |at| at + 1);
    text[..end].to_vec()
}

/// `text.split('/').filter(Boolean)`.
fn segments(text: &[u16]) -> Vec<&[u16]> {
    text.split(|unit| *unit == SLASH).filter(|segment| !segment.is_empty()).collect()
}

/// The module bindings, read or written with the unit borrowed for that moment only.
fn module<T>(ctx: &mut Ctx<'_>, h: &H, run: impl FnOnce(&mut ProjectsStore) -> Js<T>) -> Js<T> {
    with_unit(ctx, h, |unit, _| run(&mut unit.family))
}

fn storage_of(ctx: &mut Ctx<'_>, h: &H) -> Js {
    module(ctx, h, |module| Ok(module.storage.clone()))
}

/// `safeStorage.<method>(...args)` on the storage the module took while it loaded.
fn storage_call(ctx: &mut Ctx<'_>, storage: &Value, method: &str, args: &[Value]) -> Js {
    let expression = format!("safeStorage.{method}");
    let function = ctx.member(storage, method, &expression)?;
    ctx.call(&function, args, &expression)
}

/// `base.key(...args)`.
fn call_member(ctx: &mut Ctx<'_>, base: &Value, key: &str, args: &[Value], expression: &str) -> Js {
    let function = ctx.member(base, key, expression)?;
    ctx.call(&function, args, expression)
}

/// `useDirectoryStore.getState()`.
fn directory_state(ctx: &mut Ctx<'_>) -> Js {
    let store = ctx.port_function("useDirectoryStore")?;
    call_member(ctx, &store, "getState", &[], "useDirectoryStore.getState")
}

/// `resolveTildePath(value, homeDir)` for a string.
fn resolve_tilde_path(trimmed: &[u16], home: &Value) -> Js<Value> {
    if trimmed.first() != Some(&TILDE) || !truthy(home) {
        return Ok(string(trimmed.to_vec()));
    }
    if trimmed.len() == 1 {
        return Ok(home.clone());
    }
    if trimmed[1] == SLASH || (trimmed[1] == BACKSLASH && !plant::on("pj-tilde-backslash-kept")) {
        let mut joined = to_string(home)?.to_vec();
        joined.extend_from_slice(&trimmed[1..]);
        return Ok(string(joined));
    }
    Ok(string(trimmed.to_vec()))
}

/// `normalizeProjectPath(value)`: trimmed (empty stays empty), a leading `~` expanded with the stored home or the
/// directory store's, backslashes made slashes, and trailing slashes dropped from anything but `/`.
fn normalize_project_path(ctx: &mut Ctx<'_>, storage: &Value, value: &Value) -> Js<Str> {
    let text = text_of(value, "value", "trim")?;
    let trimmed = crate::js::string::trim(&text).to_vec();
    if trimmed.is_empty() {
        return Ok(Vec::new().into());
    }
    // safeStorage.getItem('homeDirectory') || useDirectoryStore.getState().homeDirectory || ''
    let mut home = storage_call(ctx, storage, "getItem", &[Value::str("homeDirectory")])?;
    if !truthy(&home) && !plant::on("pj-directory-home-ignored") {
        let state = directory_state(ctx)?;
        home = ctx.member(&state, "homeDirectory", "useDirectoryStore.getState().homeDirectory")?;
    }
    if !truthy(&home) {
        home = Value::str("");
    }
    let expanded = resolve_tilde_path(&trimmed, &home)?;
    let expanded = text_of(&expanded, "expanded", "replace")?;
    let normalized = forward_slashes(&expanded);
    if normalized[..] == [SLASH] {
        return Ok(normalized.into());
    }
    if normalized.len() > 1 && !plant::on("pj-trailing-slashes-kept") {
        return Ok(without_trailing_slashes(&normalized).into());
    }
    Ok(normalized.into())
}

/// `isIntegrateTempProjectPath(value)`.
fn is_integrate_temp_project_path(ctx: &mut Ctx<'_>, storage: &Value, value: &Value) -> Js<bool> {
    let normalized = normalize_project_path(ctx, storage, value)?;
    if normalized.is_empty() || plant::on("pj-temp-paths-kept") {
        return Ok(false);
    }
    let parts = segments(&normalized);
    let base: &[u16] = parts.last().copied().unwrap_or(&[]);
    Ok(base.starts_with(&units(INTEGRATE_TMP_PREFIX)))
}

/// `getExactProjectBasename(projectPath, "Root")`.
fn exact_basename(path: &Value) -> Js<Str> {
    let text = text_of(path, "projectPath", "replaceAll")?;
    let normalized = without_trailing_slashes(&forward_slashes(&text));
    if normalized.is_empty() {
        return Ok(s("Root"));
    }
    Ok(segments(&normalized).last().map_or_else(|| s("Root"), |last| last.to_vec().into()))
}

/// `resolveProjectDisplayName(project)`: a label with anything but white space, untrimmed, else the path's basename.
fn display_name(project: &Value) -> Js<Str> {
    let label = get(project, "label", "project.label")?;
    if let Value::String(text) = &label
        && !crate::js::string::trim(text).is_empty()
        && !plant::on("pj-display-label-ignored")
    {
        return Ok(text.clone());
    }
    exact_basename(&get(project, "path", "projectPath")?)
}

/// `deriveProjectLabel(path)`.
fn derive_project_label(ctx: &mut Ctx<'_>, storage: &Value, path: &Value) -> Js<Str> {
    let normalized = normalize_project_path(ctx, storage, path)?;
    exact_basename(&Value::String(normalized))
}

/// `legacyGeneratedLabel(path)`: the basename with `-` and `_` as spaces and each word's first ASCII letter capital.
fn legacy_generated_label(ctx: &mut Ctx<'_>, storage: &Value, path: &Value) -> Js<Str> {
    let normalized = normalize_project_path(ctx, storage, path)?;
    if normalized.is_empty() || normalized[..] == [SLASH] {
        return Ok(s("Root"));
    }
    let parts = segments(&normalized);
    let raw: Vec<u16> = parts.last().map_or_else(|| normalized.to_vec(), |last| last.to_vec());
    let spaced: Vec<u16> = raw
        .iter()
        .map(|unit| {
            if *unit == u16::from(b'-') || *unit == u16::from(b'_') {
                u16::from(b' ')
            } else {
                *unit
            }
        })
        .collect();
    // .replace(/\b\w/g, (c) => c.toUpperCase())
    let word = |unit: u16| unit < 0x80 && (unit as u8).is_ascii_alphanumeric() || unit == u16::from(b'_');
    let mut out = Vec::with_capacity(spaced.len());
    for (at, unit) in spaced.iter().enumerate() {
        let starts = word(*unit) && (at == 0 || !word(spaced[at - 1]));
        out.push(if starts && (0x61..=0x7a).contains(unit) && !plant::on("pj-legacy-label-lower") {
            unit - 32
        } else {
            *unit
        });
    }
    Ok(out.into())
}

/// `createProjectIdFromPath(projectPath)`: `path_` and the normalized path's UTF-8 in base64 with `-`, `_` and no padding.
fn project_id(path: &[u16]) -> Str {
    let normalized = without_trailing_slashes(&forward_slashes(path));
    let trimmed = crate::js::string::trim(&normalized);
    if trimmed.is_empty() {
        return s("");
    }
    // new TextEncoder().encode(normalized): a lone surrogate is U+FFFD.
    let mut bytes = Vec::new();
    for decoded in char::decode_utf16(trimmed.iter().copied()) {
        let character = decoded.unwrap_or('\u{fffd}');
        let mut buffer = [0u8; 4];
        bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
    }
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut encoded = String::from("path_");
    for chunk in bytes.chunks(3) {
        let triple = chunk.iter().enumerate().fold(0u32, |acc, (at, byte)| acc | u32::from(*byte) << (16 - 8 * at));
        let count = if plant::on("pj-id-padding-kept") { 4 } else { chunk.len() + 1 };
        for at in 0..count {
            if at <= chunk.len() {
                encoded.push(char::from(ALPHABET[(triple >> (18 - 6 * at) & 0x3f) as usize]));
            } else {
                encoded.push('=');
            }
        }
    }
    s(&encoded)
}

/// `HEX_COLOR_PATTERN.test(value)`: `#` and three or six hex digits.
fn hex_color(text: &[u16]) -> bool {
    let hex = |unit: &u16| *unit < 0x80 && (*unit as u8).is_ascii_hexdigit();
    text.first() == Some(&u16::from(b'#')) && matches!(text.len() - 1, 3 | 6) && text[1..].iter().all(hex)
}

/// `normalizeIconBackground(value)`.
fn normalize_icon_background(value: &Value) -> Value {
    let Value::String(text) = value else {
        return Value::Null;
    };
    let trimmed = crate::js::string::trim(text);
    if trimmed.is_empty() {
        return Value::Null;
    }
    if !hex_color(trimmed) && !plant::on("pj-background-unchecked") {
        return Value::Null;
    }
    if plant::on("pj-background-case-kept") {
        return string(trimmed.to_vec());
    }
    string(crate::js::string::to_lower_case(trimmed))
}

/// `Math.round(value)`.
fn math_round(value: f64) -> f64 {
    if !value.is_finite() || value == 0.0 {
        return value;
    }
    let floor = value.floor();
    let rounded = if value - floor >= 0.5 { floor + 1.0 } else { floor };
    if rounded == 0.0 && value < 0.0 { -0.0 } else { rounded }
}

/// A finite number.
fn finite(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) if number.is_finite() => Some(*number),
        _ => None,
    }
}

/// `sanitizeProjectIconImage(value)`: `None` for `undefined`.
fn sanitize_icon_image(value: &Value) -> Js<Option<Value>> {
    if !truthy(value) || !matches!(value, Value::Object(_)) {
        return Ok(None);
    }
    let mime = match get(value, "mime", "candidate.mime")? {
        Value::String(text) => crate::js::string::trim(&text).to_vec(),
        _ => Vec::new(),
    };
    let updated = finite(&get(value, "updatedAt", "candidate.updatedAt")?).map_or(0.0, |number| crate::js::math_max(0.0, math_round(number)));
    let source = get(value, "source", "candidate.source")?;
    let source_ok = source.is_str("custom") || source.is_str("auto");
    if mime.is_empty() || updated == 0.0 || !source_ok {
        return Ok(None);
    }
    Ok(Some(record(&[
        ("mime", string(mime)),
        ("updatedAt", Value::Number(updated)),
        ("source", source),
    ])))
}

/// `sanitizeProjectBranches(value)`: `None` for `undefined`.
fn sanitize_branches(ctx: &mut Ctx<'_>, storage: &Value, value: &Value) -> Js<Option<Value>> {
    if !matches!(value, Value::Object(object) if object.is_array()) {
        return Ok(None);
    }
    let mut branches = Vec::new();
    let mut seen: Vec<Vec<u16>> = Vec::new();
    for entry in iterate(value, "value")? {
        if !truthy(&entry) || !matches!(entry, Value::Object(_)) {
            continue;
        }
        let name = match get(&entry, "name", "candidate.name")? {
            Value::String(text) => crate::js::string::trim(&text).to_vec(),
            _ => Vec::new(),
        };
        let directory = match get(&entry, "directory", "candidate.directory")? {
            directory @ Value::String(_) => normalize_project_path(ctx, storage, &directory)?.to_vec(),
            _ => Vec::new(),
        };
        let mut key = name.clone();
        key.push(0);
        key.extend_from_slice(&directory);
        if name.is_empty() || directory.is_empty() || (seen.contains(&key) && !plant::on("pj-branch-duplicates-kept")) {
            continue;
        }
        seen.push(key);
        let mut members = vec![("name", string(name)), ("directory", string(directory))];
        let default = get(&entry, "isDefault", "candidate.isDefault")?;
        if matches!(default, Value::Bool(_)) {
            members.push(("isDefault", default));
        }
        branches.push(record(&members));
    }
    Ok((!branches.is_empty()).then(|| array(branches)))
}

/// `sanitizeProjects(value)`.
fn sanitize_projects(ctx: &mut Ctx<'_>, storage: &Value, value: &Value) -> Js<Vec<Value>> {
    if !matches!(value, Value::Object(object) if object.is_array()) {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    let mut seen_ids: Vec<Str> = Vec::new();
    let mut seen_paths: Vec<Str> = Vec::new();
    let trimmed_string = |value: Value| -> Vec<u16> {
        match value {
            Value::String(text) => crate::js::string::trim(&text).to_vec(),
            _ => Vec::new(),
        }
    };
    for entry in iterate(value, "value")? {
        if !truthy(&entry) || !matches!(entry, Value::Object(_)) {
            continue;
        }
        let raw_path = trimmed_string(get(&entry, "path", "candidate.path")?);
        if raw_path.is_empty() {
            continue;
        }
        let path = normalize_project_path(ctx, storage, &string(raw_path))?;
        if path.is_empty() {
            continue;
        }
        if is_integrate_temp_project_path(ctx, storage, &Value::String(path.clone()))? {
            continue;
        }
        let provided = trimmed_string(get(&entry, "id", "candidate.id")?);
        let id: Str = if provided.is_empty() { project_id(&path) } else { provided.into() };
        if id.is_empty() {
            continue;
        }
        if (seen_ids.contains(&id) || seen_paths.contains(&path)) && !plant::on("pj-sanitize-duplicates-kept") {
            continue;
        }
        seen_ids.push(id.clone());
        seen_paths.push(path.clone());
        let mut props = Props::default();
        props.set(s("id"), Value::String(id));
        props.set(s("path"), Value::String(path));
        if let Some(branches) = sanitize_branches(ctx, storage, &get(&entry, "branches", "candidate.branches")?)? {
            props.set(s("branches"), branches);
        }
        for key in ["label", "icon"] {
            if let Value::String(text) = get(&entry, key, "candidate")?
                && !crate::js::string::trim(&text).is_empty()
            {
                props.set(s(key), string(crate::js::string::trim(&text).to_vec()));
            }
        }
        let icon_image = get(&entry, "iconImage", "candidate.iconImage")?;
        if matches!(icon_image, Value::Null) {
            props.set(s("iconImage"), Value::Null);
        } else if let Some(image) = sanitize_icon_image(&icon_image)? {
            props.set(s("iconImage"), image);
        }
        if let Value::String(text) = get(&entry, "color", "candidate.color")?
            && !crate::js::string::trim(&text).is_empty()
        {
            props.set(s("color"), string(crate::js::string::trim(&text).to_vec()));
        }
        let background = get(&entry, "iconBackground", "candidate.iconBackground")?;
        if matches!(background, Value::Null) {
            props.set(s("iconBackground"), Value::Null);
        } else {
            let normalized = normalize_icon_background(&background);
            if truthy(&normalized) {
                props.set(s("iconBackground"), normalized);
            }
        }
        for key in ["addedAt", "lastOpenedAt"] {
            let time = get(&entry, key, "candidate")?;
            if finite(&time).is_some_and(|number| number >= 0.0 || plant::on("pj-negative-times-kept")) {
                props.set(s(key), time);
            }
        }
        let collapsed = get(&entry, "sidebarCollapsed", "candidate.sidebarCollapsed")?;
        if matches!(collapsed, Value::Bool(_)) {
            props.set(s("sidebarCollapsed"), collapsed);
        }
        result.push(plain(props));
    }
    Ok(result)
}

/// `sortProjectsAlphabetically(projects)`: a sorted copy, by display name then path, with the numeric, case-blind
/// collator; a name or path beyond printable ASCII is refused.
fn sort_projects(ctx: &mut Ctx<'_>, projects: &Value) -> Js<Vec<Value>> {
    let mut items = iterate(projects, "projects")?;
    if plant::on("pj-sort-off") {
        return Ok(items);
    }
    let refused = std::cell::Cell::new(false);
    let mut compare = |left: &Value, right: &Value| -> Js<f64> {
        let collate = |a: &[u16], b: &[u16]| {
            if plant::on("pj-sort-code-units") {
                return Some(match a.cmp(b) {
                    std::cmp::Ordering::Less => -1.0,
                    std::cmp::Ordering::Equal => 0.0,
                    std::cmp::Ordering::Greater => 1.0,
                });
            }
            numeric_base_compare(a, b)
        };
        let (left_name, right_name) = (display_name(left)?, display_name(right)?);
        let Some(order) = collate(&left_name, &right_name) else {
            refused.set(true);
            return Err(Value::Undefined);
        };
        if order != 0.0 || plant::on("pj-sort-path-ignored") {
            return Ok(order);
        }
        let left_path = to_string(&get(left, "path", "left.path")?)?;
        let right_path = to_string(&get(right, "path", "right.path")?)?;
        match collate(&left_path, &right_path) {
            Some(order) => Ok(order),
            None => {
                refused.set(true);
                Err(Value::Undefined)
            }
        }
    };
    let sorted = crate::js::sort_by(&mut items, &mut compare);
    if refused.get() {
        return Err(ctx.refuse("a project name or path beyond printable ASCII, which the numeric collator does not place (decision CD4)".into()));
    }
    sorted?;
    Ok(items)
}

/// `normalizeGeneratedProjectLabels(projects)`: `{ projects, changed }`.
fn normalize_generated_labels(ctx: &mut Ctx<'_>, storage: &Value, projects: &Value) -> Js<(Value, bool)> {
    let mut changed = false;
    let mut normalized = Vec::new();
    for project in iterate(projects, "projects.map")? {
        let path = get(&project, "path", "project.path")?;
        let exact = derive_project_label(ctx, storage, &path)?;
        let legacy = legacy_generated_label(ctx, storage, &path)?;
        let label = get(&project, "label", "project.label")?;
        if matches!(&label, Value::String(text) if *text == legacy && *text != exact) && !plant::on("pj-labels-never-migrated") {
            changed = true;
            let mut props = Props::default();
            spread_into(&mut props, &project);
            props.set(s("label"), Value::String(exact));
            normalized.push(plain(props));
        } else {
            normalized.push(project);
        }
    }
    Ok((if changed { array(normalized) } else { projects.clone() }, changed))
}

/// `projectManagedAssignments(principal, existingProjects = [])`: the projected list and the active project.
fn project_managed_assignments(ctx: &mut Ctx<'_>, storage: &Value, principal: &Value, existing: &Value) -> Js<(Vec<Value>, Value)> {
    let existing = if matches!(existing, Value::Undefined) {
        array(Vec::new())
    } else {
        existing.clone()
    };
    let assignments = get(principal, "assignments", "principal.assignments")?;
    let mut ordered: Vec<(Str, Vec<Value>)> = Vec::new();
    for assignment in iterate(&assignments, "principal.assignments")? {
        let directory = normalize_project_path(ctx, storage, &get(&assignment, "publicDirectory", "assignment.publicDirectory")?)?;
        if directory.is_empty() {
            continue;
        }
        let raw_id = text_of(&get(&assignment, "projectId", "assignment.projectId")?, "assignment.projectId", "trim")?;
        let trimmed = crate::js::string::trim(&raw_id);
        let project: Str = if trimmed.is_empty() {
            project_id(&directory)
        } else {
            trimmed.to_vec().into()
        };
        let mut props = Props::default();
        spread_into(&mut props, &assignment);
        props.set(s("projectId"), Value::String(project.clone()));
        props.set(s("publicDirectory"), Value::String(directory));
        let grouped = plain(props);
        match ordered.iter_mut().find(|(id, _)| *id == project) {
            Some((_, group)) => group.push(grouped),
            None => ordered.push((project, vec![grouped])),
        }
    }
    let existing_items = iterate(&existing, "existingProjects")?;
    let mut projected = Vec::new();
    for (project, group) in &ordered {
        let mut primary = None;
        for assignment in group {
            if truthy(&get(assignment, "isDefault", "assignment.isDefault")?) && !plant::on("pj-default-branch-ignored") {
                primary = Some(assignment.clone());
                break;
            }
        }
        let Some(primary) = primary.or_else(|| group.first().cloned()) else {
            continue;
        };
        let directory = get(&primary, "publicDirectory", "primary.publicDirectory")?;
        let mut found = None;
        for item in &existing_items {
            if strict_equals(&get(item, "id", "project.id")?, &Value::String(project.clone())) || strict_equals(&get(item, "path", "project.path")?, &directory)
            {
                found = Some(item.clone());
                break;
            }
        }
        let mut props = Props::default();
        if let Some(found) = &found {
            for key in ["addedAt", "lastOpenedAt", "sidebarCollapsed"] {
                let value = get(found, key, "existing")?;
                if !matches!(value, Value::Undefined) {
                    props.set(s(key), value);
                }
            }
        }
        // sharedPresentation: the assignment's visuals (null as undefined), else the cached project's.
        for key in ["icon", "iconImage", "iconBackground", "color"] {
            let shared = get(&primary, key, "primary")?;
            if !matches!(shared, Value::Undefined) && !plant::on("pj-shared-visuals-ignored") {
                // `primary.<key> ?? undefined`, but the icon image as it is.
                props.set(
                    s(key),
                    if key != "iconImage" && shared.is_nullish() {
                        Value::Undefined
                    } else {
                        shared
                    },
                );
            } else if let Some(found) = &found {
                let cached = get(found, key, "existing")?;
                if !matches!(cached, Value::Undefined) {
                    props.set(s(key), cached);
                }
            }
        }
        let mut branches = Vec::new();
        for assignment in group {
            let name = text_of(&get(assignment, "branchName", "assignment.branchName")?, "assignment.branchName", "trim")?;
            let trimmed = crate::js::string::trim(&name);
            if trimmed.is_empty() {
                continue;
            }
            branches.push(record(&[
                ("name", string(trimmed.to_vec())),
                ("directory", get(assignment, "publicDirectory", "assignment.publicDirectory")?),
                ("isDefault", get(assignment, "isDefault", "assignment.isDefault")?),
            ]));
        }
        props.set(s("id"), Value::String(project.clone()));
        props.set(s("path"), directory.clone());
        let label = text_of(&get(&primary, "label", "primary.label")?, "primary.label", "trim")?;
        let label = crate::js::string::trim(&label);
        let label = if !label.is_empty() {
            string(label.to_vec())
        } else {
            let cached = match &found {
                Some(found) => get(found, "label", "existing?.label")?,
                None => Value::Undefined,
            };
            if truthy(&cached) {
                cached
            } else {
                Value::String(derive_project_label(ctx, storage, &directory)?)
            }
        };
        props.set(s("label"), label);
        if !branches.is_empty() {
            props.set(s("branches"), array(branches));
        }
        projected.push(plain(props));
    }
    let projects = sort_projects(ctx, &array(projected))?;
    let mut default = None;
    let assignment_items = iterate(&assignments, "principal.assignments.find")?;
    for assignment in &assignment_items {
        if truthy(&get(assignment, "isDefault", "assignment.isDefault")?) {
            default = Some(assignment.clone());
            break;
        }
    }
    let default = default
        .or_else(|| assignment_items.first().cloned())
        .filter(|found| !matches!(found, Value::Undefined));
    let default_id = match default {
        Some(found) => {
            let raw = text_of(&get(&found, "projectId", "defaultAssignment.projectId")?, "defaultAssignment.projectId", "trim")?;
            let trimmed = crate::js::string::trim(&raw);
            if trimmed.is_empty() {
                let directory = normalize_project_path(ctx, storage, &get(&found, "publicDirectory", "defaultAssignment.publicDirectory")?)?;
                Value::String(project_id(&directory))
            } else {
                string(trimmed.to_vec())
            }
        }
        None => Value::Null,
    };
    let mut active = None;
    for project in &projects {
        if strict_equals(&get(project, "id", "project.id")?, &default_id) && !plant::on("pj-managed-default-ignored") {
            active = Some(default_id.clone());
            break;
        }
    }
    let active = match active {
        Some(active) => active,
        None => match projects.first() {
            Some(first) => {
                let id = get(first, "id", "projects[0]?.id")?;
                if id.is_nullish() { Value::Null } else { id }
            }
            None => Value::Null,
        },
    };
    Ok((projects, active))
}

/// `pickAutoColor(projects)`: a key among the least used, drawn with `Math.random()`.
fn pick_auto_color(ctx: &mut Ctx<'_>, projects: &Value) -> Js {
    let mut usage = vec![0u32; COLOR_KEYS.len()];
    for project in iterate(projects, "projects")? {
        let color = get(&project, "color", "p.color")?;
        if let Value::String(text) = &color
            && let Some(at) = COLOR_KEYS.iter().position(|key| units(key) == **text)
        {
            usage[at] += 1;
        }
    }
    let least = usage.iter().copied().min().unwrap_or(0);
    let candidates: Vec<&str> = COLOR_KEYS
        .iter()
        .zip(&usage)
        .filter(|(_, used)| **used == least || plant::on("pj-color-any"))
        .map(|(key, _)| *key)
        .collect();
    let drawn = ctx.draw("Math.random")?;
    let Value::Number(random) = drawn else {
        return Err(error("TypeError", "client-engine: Math.random answered no number"));
    };
    let at = (random * candidates.len() as f64).floor();
    Ok(candidates
        .get(at as usize)
        .filter(|_| at >= 0.0)
        .map_or(Value::Undefined, |key| Value::str(key)))
}

/// `encodeURIComponent(value)`.
pub(crate) fn encode_uri_component(value: &Value) -> Js<Str> {
    let text = to_string(value)?;
    let mut out = Vec::new();
    for decoded in char::decode_utf16(text.iter().copied()) {
        let Ok(character) = decoded else {
            return Err(error("URIError", "URI malformed"));
        };
        if character.is_ascii_alphanumeric() || "-_.!~*'()".contains(character) {
            out.push(character as u16);
            continue;
        }
        let mut buffer = [0u8; 4];
        for byte in character.encode_utf8(&mut buffer).as_bytes() {
            out.extend(format!("%{byte:02X}").encode_utf16());
        }
    }
    Ok(out.into())
}

/// `getAuthPrincipal()`.
fn principal(ctx: &mut Ctx<'_>) -> Js {
    ctx.port("getAuthPrincipal", &[])
}

/// `principal.scope === 'managed' && principal.role !== 'admin'`.
fn managed_developer(ctx: &mut Ctx<'_>, principal: &Value) -> Js<bool> {
    let scope = ctx.member(principal, "scope", "principal.scope")?;
    if !scope.is_str("managed") {
        return Ok(false);
    }
    let role = ctx.member(principal, "role", "principal.role")?;
    Ok(!role.is_str("admin") || plant::on("pj-admin-treated-as-developer"))
}

/// `translateNow(key)`: `formatMessage(useI18nStore.getState().dictionary, key)`.
fn translate_now(ctx: &mut Ctx<'_>, key: &str) -> Js {
    let store = ctx.port_function("useI18nStore")?;
    let state = call_member(ctx, &store, "getState", &[], "useI18nStore.getState")?;
    let dictionary = ctx.member(&state, "dictionary", "useI18nStore.getState().dictionary")?;
    ctx.port("formatMessage", &[dictionary, Value::str(key)])
}

/// `toast.error(translateNow(key), ...rest)`: the member read before the arguments, as JavaScript evaluates the call.
fn toast_error(ctx: &mut Ctx<'_>, key: &str, description: Option<Value>) -> Js<()> {
    let toast = ctx.port_object("toast")?;
    let function = ctx.member(&toast, "error", "toast.error")?;
    let message = translate_now(ctx, key)?;
    let mut args = vec![message];
    if let Some(description) = description {
        args.push(record(&[("description", description)]));
    }
    ctx.call(&function, &args, "toast.error").map(|_| ())
}

/// `cacheProjects(projects, activeProjectId)`: each write inside a `try` whose `catch` ignores it; a halt unwinds.
fn cache_projects(ctx: &mut Ctx<'_>, storage: &Value, projects: &Value, active: &Value) -> Js<()> {
    let attempt = |ctx: &mut Ctx<'_>, run: &mut dyn FnMut(&mut Ctx<'_>) -> Js<()>| -> Js<()> {
        match run(ctx) {
            Err(thrown) if ctx.halted() => Err(thrown),
            _ => Ok(()),
        }
    };
    attempt(ctx, &mut |ctx| {
        let text = json_stringify(projects)?.map_or(Value::Undefined, Value::String);
        storage_call(ctx, storage, "setItem", &[Value::str(PROJECTS_STORAGE_KEY), text]).map(|_| ())
    })?;
    if plant::on("pj-active-uncached") {
        return Ok(());
    }
    attempt(ctx, &mut |ctx| {
        if truthy(active) {
            storage_call(ctx, storage, "setItem", &[Value::str(ACTIVE_PROJECT_STORAGE_KEY), active.clone()]).map(|_| ())
        } else {
            storage_call(ctx, storage, "removeItem", &[Value::str(ACTIVE_PROJECT_STORAGE_KEY)]).map(|_| ())
        }
    })
}

/// `persistProjects(projects, activeProjectId)`: cached, then written to the desktop settings unless the account is
/// managed and no admin.
fn persist_projects(ctx: &mut Ctx<'_>, storage: &Value, projects: &Value, active: &Value) -> Js<()> {
    cache_projects(ctx, storage, projects, active)?;
    let principal = principal(ctx)?;
    if managed_developer(ctx, &principal)? && !plant::on("pj-managed-settings-written") {
        return Ok(());
    }
    let active = if active.is_nullish() { Value::Undefined } else { active.clone() };
    ctx.port(
        "updateDesktopSettings",
        &[record(&[("projects", projects.clone()), ("activeProjectId", active)])],
    )
    .map(|_| ())
}

/// `opencodeClient.setDirectory(path); useDirectoryStore.getState().setDirectory(path, { showOverlay: false })`.
fn move_to(ctx: &mut Ctx<'_>, path: &Value) -> Js<()> {
    if plant::on("pj-directory-not-moved") {
        return Ok(());
    }
    let client = ctx.port_object("opencodeClient")?;
    call_member(ctx, &client, "setDirectory", std::slice::from_ref(path), "opencodeClient.setDirectory")?;
    let state = directory_state(ctx)?;
    let options = record(&[("showOverlay", Value::Bool(false))]);
    call_member(
        ctx,
        &state,
        "setDirectory",
        &[path.clone(), options],
        "useDirectoryStore.getState().setDirectory",
    )
    .map(|_| ())
}

fn state_of(ctx: &mut Ctx<'_>, h: &H) -> Js {
    detached_state(ctx, h)
}

fn set_state(ctx: &mut Ctx<'_>, h: &H, members: &[(&str, Value)]) -> Js<()> {
    set_detached(ctx, h, record(members), &Value::Undefined)
}

/// `get().<key>(...args)`: the state's function, the module's own run as ported.
fn call_state(ctx: &mut Ctx<'_>, h: &H, key: &str, args: &[Value]) -> Js {
    let state = state_of(ctx, h)?;
    let expression = format!("get().{key}");
    let callee = get(&state, key, &expression)?;
    if let Value::Object(function) = &callee {
        let callable = with_unit(ctx, h, |unit, _| Ok(unit.core.callable(function)))?;
        if let Some(callable @ (Callable::Action(_) | Callable::Export(_))) = callable {
            return ProjectsStore::run_detached(h, ctx, &callable, args);
        }
    }
    ctx.call(&callee, args, &expression)
}

/// `projects.find((project) => project[key] === value)`.
fn find_by(projects: &Value, key: &str, value: &Value) -> Js<Option<Value>> {
    for project in iterate(projects, "projects.find")? {
        if strict_equals(&get(&project, key, "project")?, value) {
            return Ok(Some(project));
        }
    }
    Ok(None)
}

/// `{ ...project, <key>: value }`.
fn with_member(project: &Value, key: &str, value: Value) -> Value {
    let mut props = Props::default();
    spread_into(&mut props, project);
    props.set(s(key), value);
    plain(props)
}

/// `validateProjectPath(path)`.
fn validate_project_path(ctx: &mut Ctx<'_>, h: &H, path: &Value) -> Js {
    let blank = match path {
        Value::String(text) => crate::js::string::trim(text).is_empty(),
        _ => true,
    };
    if blank {
        return Ok(record(&[("ok", Value::Bool(false)), ("reason", Value::str("Provide a directory path."))]));
    }
    let storage = storage_of(ctx, h)?;
    let normalized = normalize_project_path(ctx, &storage, path)?;
    if normalized.is_empty() {
        return Ok(record(&[("ok", Value::Bool(false)), ("reason", Value::str("Directory path cannot be empty."))]));
    }
    Ok(record(&[("ok", Value::Bool(true)), ("normalizedPath", Value::String(normalized))]))
}

/// `addProject(path, options)`.
fn add_project(ctx: &mut Ctx<'_>, h: &H, path: &Value, options: &Value) -> Js {
    let validation = call_state(ctx, h, "validateProjectPath", std::slice::from_ref(path))?;
    let normalized = get(&validation, "normalizedPath", "validation.normalizedPath")?;
    if !truthy(&get(&validation, "ok", "validation.ok")?) || !truthy(&normalized) {
        return Ok(Value::Null);
    }
    let storage = storage_of(ctx, h)?;
    if is_integrate_temp_project_path(ctx, &storage, &normalized)? {
        return Ok(Value::Null);
    }
    let projects = get(&state_of(ctx, h)?, "projects", "get().projects")?;
    if let Some(existing) = find_by(&projects, "path", &normalized)?
        && !plant::on("pj-existing-path-added")
    {
        let id = get(&existing, "id", "existing.id")?;
        call_state(ctx, h, "setActiveProject", &[id])?;
        return Ok(existing);
    }
    let now = ctx.date_now()?;
    // options?.label?.trim() || deriveProjectLabel(normalizedPath)
    let given = if options.is_nullish() {
        Value::Undefined
    } else {
        get(options, "label", "options?.label")?
    };
    let given = if given.is_nullish() {
        Value::Undefined
    } else {
        string(crate::js::string::trim(&text_of(&given, "options.label", "trim")?).to_vec())
    };
    let label = if truthy(&given) {
        given
    } else {
        Value::String(derive_project_label(ctx, &storage, &normalized)?)
    };
    let id = Value::String(project_id(&text_of(&normalized, "projectPath", "replace")?));
    let projects = get(&state_of(ctx, h)?, "projects", "get().projects")?;
    let color = pick_auto_color(ctx, &projects)?;
    let entry = record(&[
        ("id", id.clone()),
        ("path", normalized),
        ("label", label),
        ("color", color),
        ("addedAt", now.clone()),
        ("lastOpenedAt", now),
    ]);
    let mut next = iterate(&get(&state_of(ctx, h)?, "projects", "get().projects")?, "get().projects")?;
    next.push(entry.clone());
    set_state(ctx, h, &[("projects", array(next))])?;
    // if (streamDebugEnabled()) console.info(...): the switch is read, the log is no observable.
    ctx.port("streamDebugEnabled", &[])?;
    call_state(ctx, h, "setActiveProject", std::slice::from_ref(&id))?;
    if !plant::on("pj-icon-not-discovered") {
        call_state(ctx, h, "discoverProjectIcon", &[id])?;
    }
    Ok(entry)
}

/// `removeProject(id)`.
fn remove_project(ctx: &mut Ctx<'_>, h: &H, id: &Value) -> Js<()> {
    let current = state_of(ctx, h)?;
    let projects = get(&current, "projects", "current.projects")?;
    let project = find_by(&projects, "id", id)?;
    let mut next = Vec::new();
    for item in iterate(&projects, "current.projects.filter")? {
        if !strict_equals(&get(&item, "id", "project.id")?, id) {
            next.push(item);
        }
    }
    let active = get(&current, "activeProjectId", "current.activeProjectId")?;
    let next_active = if strict_equals(&active, id) && !plant::on("pj-removed-active-kept") {
        match next.first() {
            Some(first) => {
                let first = get(first, "id", "nextProjects[0]?.id")?;
                if first.is_nullish() { Value::Null } else { first }
            }
            None => Value::Null,
        }
    } else {
        active
    };
    let next = array(next);
    set_state(ctx, h, &[("projects", next.clone()), ("activeProjectId", next_active.clone())])?;
    let storage = storage_of(ctx, h)?;
    persist_projects(ctx, &storage, &next, &next_active)?;
    if let Some(project) = project
        && !plant::on("pj-worktrees-kept")
    {
        let path = text_of(&get(&project, "path", "project.path")?, "project.path", "replace")?;
        let mut normalized = without_trailing_slashes(&forward_slashes(&path));
        if normalized.is_empty() {
            normalized = vec![SLASH];
        }
        let key = string(normalized);
        // The session UI store calls it inside `setState`: a function the unit hands out, so the call reaches the unit.
        let updater = with_unit(ctx, h, |unit, _| Ok(unit.core.hand_out_anonymous("worktreesUpdater", vec![key])))?;
        let store = ctx.port_function("useSessionUIStore")?;
        call_member(ctx, &store, "setState", &[updater], "useSessionUIStore.setState")?;
    }
    if truthy(&next_active) {
        if let Some(found) = find_by(&next, "id", &next_active)? {
            let path = get(&found, "path", "nextActive.path")?;
            move_to(ctx, &path)?;
        }
    } else {
        let state = directory_state(ctx)?;
        call_member(ctx, &state, "goHome", &[], "useDirectoryStore.getState().goHome")?;
    }
    Ok(())
}

/// The updater `removeProject` hands `useSessionUIStore.setState`: the worktree map without the removed path.
fn worktrees_updater(ctx: &mut Ctx<'_>, key: &Value, state: &Value) -> Js {
    let worktrees = ctx.member(state, "availableWorktreesByProject", "s.availableWorktreesByProject")?;
    let copy = copy_map(&worktrees, "s.availableWorktreesByProject")?;
    map_delete(&copy, key, "next.delete")?;
    Ok(record(&[("availableWorktreesByProject", copy)]))
}

/// `setActiveProject(id)` (`move`) and `setActiveProjectIdOnly(id)`.
fn set_active(ctx: &mut Ctx<'_>, h: &H, id: &Value, moves: bool) -> Js<()> {
    let state = state_of(ctx, h)?;
    let projects = get(&state, "projects", "get().projects")?;
    if strict_equals(&get(&state, "activeProjectId", "get().activeProjectId")?, id) && !plant::on("pj-reactivation-stamped") {
        return Ok(());
    }
    let Some(target) = find_by(&projects, "id", id)? else {
        return Ok(());
    };
    let now = ctx.date_now()?;
    let mut next = Vec::new();
    for project in iterate(&projects, "projects.map")? {
        let stamped = strict_equals(&get(&project, "id", "project.id")?, id) && !plant::on("pj-open-time-kept");
        next.push(if stamped {
            with_member(&project, "lastOpenedAt", now.clone())
        } else {
            project
        });
    }
    let next = array(next);
    set_state(ctx, h, &[("projects", next.clone()), ("activeProjectId", id.clone())])?;
    let storage = storage_of(ctx, h)?;
    persist_projects(ctx, &storage, &next, id)?;
    if moves {
        let path = get(&target, "path", "target.path")?;
        move_to(ctx, &path)?;
    }
    Ok(())
}

/// `renameProject(id, label)`.
fn rename_project(ctx: &mut Ctx<'_>, h: &H, id: &Value, label: &Value) -> Js<()> {
    let text = text_of(label, "label", "trim")?;
    let trimmed = crate::js::string::trim(&text);
    if trimmed.is_empty() {
        return Ok(());
    }
    let meta = record(&[("label", string(trimmed.to_vec()))]);
    call_state(ctx, h, "updateProjectMeta", &[id.clone(), meta]).map(|_| ())
}

/// The members of `meta` the edit names (`meta.<key> !== undefined`), in the module's order.
const META_KEYS: &[&str] = &["label", "icon", "color", "iconBackground"];

/// `updateProjectMeta(id, meta)`.
fn update_project_meta(ctx: &mut Ctx<'_>, h: &H, id: &Value, meta: &Value) -> Js<()> {
    let principal = principal(ctx)?;
    if managed_developer(ctx, &principal)? && !plant::on("pj-managed-edit-allowed") {
        return toast_error(ctx, ADMIN_ONLY, None);
    }
    let state = state_of(ctx, h)?;
    let projects = get(&state, "projects", "get().projects")?;
    let active = get(&state, "activeProjectId", "get().activeProjectId")?;
    let Some(previous) = find_by(&projects, "id", id)? else {
        return Ok(());
    };
    let mut next = Vec::new();
    for project in iterate(&projects, "projects.map")? {
        if !strict_equals(&get(&project, "id", "project.id")?, id) {
            next.push(project);
            continue;
        }
        let mut props = Props::default();
        spread_into(&mut props, &project);
        for key in META_KEYS {
            let value = get(meta, key, "meta")?;
            if matches!(value, Value::Undefined) {
                continue;
            }
            match *key {
                "label" => {
                    let text = text_of(&value, "meta.label", "trim")?;
                    let trimmed = crate::js::string::trim(&text);
                    if !trimmed.is_empty() || plant::on("pj-blank-label-taken") {
                        props.set(s("label"), string(trimmed.to_vec()));
                    }
                }
                "iconBackground" => props.set(s(key), normalize_icon_background(&value)),
                _ => props.set(s(key), value),
            }
        }
        next.push(plain(props));
    }
    let next = array(next);
    set_state(ctx, h, &[("projects", next.clone())])?;
    let storage = storage_of(ctx, h)?;
    let scope = ctx.member(&principal, "scope", "principal.scope")?;
    if !scope.is_str("managed") {
        return persist_projects(ctx, &storage, &next, &active);
    }
    cache_projects(ctx, &storage, &next, &active)?;
    let mut patch = Props::default();
    spread_into(&mut patch, meta);
    let answer = ctx.port("updateManagedProject", &[id.clone(), plain(patch)])?;
    let Some(pending) = promise::as_promise(&answer) else {
        return Err(error("TypeError", "updateManagedProject(...).catch is not a function"));
    };
    let (h, id, meta) = (h.clone(), id.clone(), meta.clone());
    promise::catch(
        ctx.jobs(),
        &pending,
        Box::new(move |ctx: &mut Ctx<'_>, failure: Value| {
            if plant::on("pj-rollback-off") {
                return Ok(Value::Undefined);
            }
            let current = state_of(ctx, &h)?;
            let mut rolled = Vec::new();
            for project in iterate(&get(&current, "projects", "current.projects")?, "current.projects.map")? {
                if !strict_equals(&get(&project, "id", "project.id")?, &id) {
                    rolled.push(project);
                    continue;
                }
                let mut props = Props::default();
                spread_into(&mut props, &project);
                for key in META_KEYS {
                    if !matches!(get(&meta, key, "meta")?, Value::Undefined) {
                        props.set(s(key), get(&previous, key, "previousProject")?);
                    }
                }
                rolled.push(plain(props));
            }
            let rolled = array(rolled);
            set_state(ctx, &h, &[("projects", rolled.clone())])?;
            let storage = storage_of(ctx, &h)?;
            let active = get(&current, "activeProjectId", "current.activeProjectId")?;
            cache_projects(ctx, &storage, &rolled, &active)?;
            let description = error_message(ctx, &failure)?;
            toast_error(ctx, FAILED_TO_SAVE, Some(description))?;
            Ok(Value::Undefined)
        }),
    );
    Ok(())
}

/// `error instanceof Error ? error.message : String(error)`.
fn error_message(ctx: &mut Ctx<'_>, thrown: &Value) -> Js {
    match thrown {
        Value::Object(object) if matches!(object.borrow().kind, Kind::Error { .. }) => get(thrown, "message", "error.message"),
        Value::Object(object) if matches!(object.borrow().kind, Kind::Port(_)) => Err(ctx.refuse("String() of a port object".into())),
        _ => Ok(Value::String(to_string(thrown)?)),
    }
}

/// `canEditManagedProjectMetadata()`.
fn can_edit(ctx: &mut Ctx<'_>) -> Js<bool> {
    let principal = principal(ctx)?;
    Ok(!managed_developer(ctx, &principal)? || plant::on("pj-icon-guard-off"))
}

fn failure(message: Value) -> Value {
    record(&[("ok", Value::Bool(false)), ("error", message)])
}

/// The `catch (error)` of an icon flow: `{ ok: false, error: message || fallback }`; a halt unwinds.
fn caught(ctx: &mut Ctx<'_>, thrown: Value, fallback: &str) -> Js<Flow> {
    if ctx.halted() {
        return Err(thrown);
    }
    let message = error_message(ctx, &thrown)?;
    Ok(Flow::Return(failure(if truthy(&message) { message } else { Value::str(fallback) })))
}

/// `resolveUploadMime(file)`.
fn upload_mime(file: &Value) -> Js<Option<&'static str>> {
    let raw = match get(file, "type", "file.type")? {
        Value::String(text) => crate::js::string::to_lower_case(crate::js::string::trim(&text)),
        _ => Vec::new(),
    };
    for mime in ["image/png", "image/jpeg", "image/svg+xml"] {
        if raw == units(mime) {
            return Ok(Some(mime));
        }
    }
    let name = crate::js::string::to_lower_case(&text_of(&get(file, "name", "file.name")?, "file.name", "toLowerCase")?);
    let ends = |suffix: &str| name.ends_with(&units(suffix));
    Ok(if ends(".png") {
        Some("image/png")
    } else if ends(".jpg") || ends(".jpeg") {
        Some("image/jpeg")
    } else if ends(".svg") {
        Some("image/svg+xml")
    } else {
        None
    })
}

/// `uploadProjectIcon(id, file)`: the checks; reading the file (`FileReader`) is refused.
fn upload_project_icon(ctx: &mut Ctx<'_>, file: &Value) -> Js {
    let file = file.clone();
    let task = promise::async_call(ctx, move |ctx, _task| {
        // `canEditManagedProjectMetadata()` (the plant `pj-icon-guard-off` is the server flows' only: an upload past the
        // guard reaches the refused file read).
        let principal = principal(ctx)?;
        if managed_developer(ctx, &principal)? {
            return Ok(Flow::Return(failure(translate_now(ctx, ADMIN_ONLY)?)));
        }
        if upload_mime(&file)?.is_none() {
            return Ok(Flow::Return(failure(Value::str("Only PNG, JPEG, and SVG are supported"))));
        }
        let size = get(&file, "size", "file.size")?;
        let finite_size = finite(&size);
        if finite_size.is_none_or(|size| size <= 0.0) {
            let message = if plant::on("pj-empty-icon-too-large") {
                "Icon exceeds size limit (5 MB)"
            } else {
                "Icon file is empty"
            };
            return Ok(Flow::Return(failure(Value::str(message))));
        }
        if finite_size.is_some_and(|size| size > ICON_LIMIT) {
            return Ok(Flow::Return(failure(Value::str("Icon exceeds size limit (5 MB)"))));
        }
        Err(ctx.refuse("an icon file read with a FileReader, which no recording answers".into()))
    })?;
    Ok(Value::Object(task))
}

/// `response.json().catch(() => null)`.
fn json_or_null(ctx: &mut Ctx<'_>, response: &Value) -> Js {
    let answer = call_member(ctx, response, "json", &[], "response.json")?;
    let Some(pending) = promise::as_promise(&answer) else {
        return Err(error("TypeError", "response.json(...).catch is not a function"));
    };
    Ok(Value::Object(promise::catch(
        ctx.jobs(),
        &pending,
        Box::new(|_: &mut Ctx<'_>, _: Value| Ok(Value::Null)),
    )))
}

/// The answered settings synchronized, or the answered project's icon taken, as the three icon flows end.
fn take_icon_answer(ctx: &mut Ctx<'_>, h: &H, id: &Value, payload: &Value) -> Js<()> {
    if payload.is_nullish() {
        return Ok(());
    }
    let settings = get(payload, "settings", "payload?.settings")?;
    if truthy(&settings) && !plant::on("pj-icon-settings-ignored") {
        call_state(ctx, h, "synchronizeFromSettings", &[settings])?;
        return Ok(());
    }
    let project = get(payload, "project", "payload?.project")?;
    if !truthy(&project) {
        return Ok(());
    }
    let current = state_of(ctx, h)?;
    let image = get(&project, "iconImage", "payload.project?.iconImage")?;
    let image = if image.is_nullish() { Value::Null } else { image };
    let mut next = Vec::new();
    for item in iterate(&get(&current, "projects", "current.projects")?, "current.projects.map")? {
        let mine = strict_equals(&get(&item, "id", "project.id")?, id) || plant::on("pj-icon-every-project");
        next.push(if mine { with_member(&item, "iconImage", image.clone()) } else { item });
    }
    let next = array(next);
    set_state(ctx, h, &[("projects", next.clone())])?;
    let storage = storage_of(ctx, h)?;
    let active = get(&current, "activeProjectId", "current.activeProjectId")?;
    cache_projects(ctx, &storage, &next, &active)
}

/// `fetch(url, init)` for an icon flow: the global read, the URL with the id encoded, and the call.
fn icon_fetch(ctx: &mut Ctx<'_>, id: &Value, suffix: &str, init: Value) -> Js {
    let fetch = ctx.global("fetch")?;
    let mut url = units("/api/projects/");
    url.extend_from_slice(&encode_uri_component(id)?);
    url.extend(suffix.encode_utf16());
    ctx.call(&fetch, &[string(url), init], "fetch")
}

/// `removeProjectIcon(id)`.
fn remove_project_icon(ctx: &mut Ctx<'_>, h: &H, id: &Value) -> Js {
    const FALLBACK: &str = "Failed to remove project icon";
    let (h, id) = (h.clone(), id.clone());
    let task = promise::async_call(ctx, move |ctx, task| {
        if !can_edit(ctx)? {
            return Ok(Flow::Return(failure(translate_now(ctx, ADMIN_ONLY)?)));
        }
        let headers = record(&[("Accept", Value::str("application/json")), ("X-DevRyan-CSRF", Value::str("1"))]);
        let init = record(&[("method", Value::str("DELETE")), ("headers", headers)]);
        let response = match icon_fetch(ctx, &id, "/icon", init) {
            Ok(response) => response,
            Err(thrown) => return caught(ctx, thrown, FALLBACK),
        };
        let resumed = task.clone();
        promise::await_value(ctx, task, response, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let response = match outcome {
                Ok(response) => response,
                Err(thrown) => return caught(ctx, thrown, FALLBACK),
            };
            let read = (|| -> Js<(Value, Value)> {
                let ok = ctx.member(&response, "ok", "response.ok")?;
                Ok((ok, json_or_null(ctx, &response)?))
            })();
            let (ok, json) = match read {
                Ok(read) => read,
                Err(thrown) => return caught(ctx, thrown, FALLBACK),
            };
            promise::await_value(ctx, &resumed, json, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                let payload = match outcome {
                    Ok(payload) => payload,
                    Err(thrown) => return caught(ctx, thrown, FALLBACK),
                };
                let ended = (|| -> Js<Value> {
                    if !truthy(&ok) {
                        let message = if payload.is_nullish() {
                            Value::Undefined
                        } else {
                            get(&payload, "error", "payload?.error")?
                        };
                        return Ok(failure(if truthy(&message) { message } else { Value::str(FALLBACK) }));
                    }
                    take_icon_answer(ctx, &h, &id, &payload)?;
                    Ok(record(&[("ok", Value::Bool(true))]))
                })();
                match ended {
                    Ok(value) => Ok(Flow::Return(value)),
                    Err(thrown) => caught(ctx, thrown, FALLBACK),
                }
            })
        })
    })?;
    Ok(Value::Object(task))
}

/// `discoverProjectIcon(id, options)`: the answer read before `response.ok`.
fn discover_project_icon(ctx: &mut Ctx<'_>, h: &H, id: &Value, options: &Value) -> Js {
    const FALLBACK: &str = "Failed to discover project icon";
    let (h, id, options) = (h.clone(), id.clone(), options.clone());
    let task = promise::async_call(ctx, move |ctx, task| {
        if !can_edit(ctx)? {
            return Ok(Flow::Return(failure(translate_now(ctx, ADMIN_ONLY)?)));
        }
        let sent = (|| -> Js {
            let force = if options.is_nullish() {
                Value::Undefined
            } else {
                get(&options, "force", "options?.force")?
            };
            let force = matches!(force, Value::Bool(true)) || plant::on("pj-discovery-forced");
            let body = json_stringify(&record(&[("force", Value::Bool(force))]))?.map_or(Value::Undefined, Value::String);
            let headers = record(&[
                ("Content-Type", Value::str("application/json")),
                ("Accept", Value::str("application/json")),
                ("X-DevRyan-CSRF", Value::str("1")),
            ]);
            let init = record(&[("method", Value::str("POST")), ("headers", headers), ("body", body)]);
            icon_fetch(ctx, &id, "/icon/discover", init)
        })();
        let response = match sent {
            Ok(response) => response,
            Err(thrown) => return caught(ctx, thrown, FALLBACK),
        };
        let resumed = task.clone();
        promise::await_value(ctx, task, response, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
            let response = match outcome {
                Ok(response) => response,
                Err(thrown) => return caught(ctx, thrown, FALLBACK),
            };
            let json = match json_or_null(ctx, &response) {
                Ok(json) => json,
                Err(thrown) => return caught(ctx, thrown, FALLBACK),
            };
            promise::await_value(ctx, &resumed, json, move |ctx: &mut Ctx<'_>, outcome: Outcome| {
                let payload = match outcome {
                    Ok(payload) => payload,
                    Err(thrown) => return caught(ctx, thrown, FALLBACK),
                };
                let ended = (|| -> Js<Value> {
                    let member = |key: &str| {
                        if payload.is_nullish() {
                            Ok(Value::Undefined)
                        } else {
                            get(&payload, key, "payload")
                        }
                    };
                    if !truthy(&ctx.member(&response, "ok", "response.ok")?) {
                        let message = member("error")?;
                        return Ok(failure(if truthy(&message) { message } else { Value::str(FALLBACK) }));
                    }
                    take_icon_answer(ctx, &h, &id, &payload)?;
                    let skipped = matches!(member("skipped")?, Value::Bool(true));
                    let reason = member("reason")?;
                    let reason = if matches!(reason, Value::String(_)) { reason } else { Value::Undefined };
                    Ok(record(&[("ok", Value::Bool(true)), ("skipped", Value::Bool(skipped)), ("reason", reason)]))
                })();
                match ended {
                    Ok(value) => Ok(Flow::Return(value)),
                    Err(thrown) => caught(ctx, thrown, FALLBACK),
                }
            })
        })
    })?;
    Ok(Value::Object(task))
}

/// An index the module compares (`fromIndex < 0`, ...): a number, else refused.
fn index_of(ctx: &mut Ctx<'_>, value: &Value, name: &str) -> Js<f64> {
    match value {
        Value::Number(number) => Ok(*number),
        _ => Err(ctx.refuse(format!("a {name} that is no number"))),
    }
}

/// `reorderProjects(fromIndex, toIndex)`.
fn reorder_projects(ctx: &mut Ctx<'_>, h: &H, from: &Value, to: &Value) -> Js<()> {
    let state = state_of(ctx, h)?;
    let projects = get(&state, "projects", "get().projects")?;
    let active = get(&state, "activeProjectId", "get().activeProjectId")?;
    let mut items = iterate(&projects, "projects")?;
    let len = items.len() as f64;
    let (from, to) = (index_of(ctx, from, "fromIndex")?, index_of(ctx, to, "toIndex")?);
    // `index < 0 || index >= projects.length` (both false for NaN), then splice's ToIntegerOrInfinity.
    let out = |index: f64| index < 0.0 || index >= len;
    if out(from) || out(to) || from == to {
        return Ok(());
    }
    let integer = |index: f64| if index.is_nan() { 0 } else { index.trunc() as usize };
    let moved = items.remove(integer(from).min(items.len().saturating_sub(1)));
    let at = integer(to) + usize::from(plant::on("pj-reorder-off-by-one"));
    items.insert(at.min(items.len()), moved);
    let next = array(items);
    set_state(ctx, h, &[("projects", next.clone())])?;
    let storage = storage_of(ctx, h)?;
    persist_projects(ctx, &storage, &next, &active)
}

/// `synchronizeManagedAssignments(principal)`.
fn synchronize_managed_assignments(ctx: &mut Ctx<'_>, h: &H, principal: &Value) -> Js<()> {
    if !managed_developer(ctx, principal)? {
        return Ok(());
    }
    let current = state_of(ctx, h)?;
    let storage = storage_of(ctx, h)?;
    let projects = get(&current, "projects", "current.projects")?;
    let (projected, active) = project_managed_assignments(ctx, &storage, principal, &projects)?;
    let projected = array(projected);
    let changed = json_stringify(&projects)? != json_stringify(&projected)? || plant::on("pj-managed-always-set");
    let active_changed = !strict_equals(&get(&current, "activeProjectId", "current.activeProjectId")?, &active);
    if !changed && !active_changed {
        return Ok(());
    }
    set_state(ctx, h, &[("projects", projected.clone()), ("activeProjectId", active.clone())])?;
    cache_projects(ctx, &storage, &projected, &active)
}

/// `synchronizeFromSettings(settings)`.
fn synchronize_from_settings(ctx: &mut Ctx<'_>, h: &H, settings: &Value) -> Js<()> {
    let storage = storage_of(ctx, h)?;
    let listed = get(settings, "projects", "settings.projects")?;
    let listed = if listed.is_nullish() { array(Vec::new()) } else { listed };
    let settings_projects = array(sanitize_projects(ctx, &storage, &listed)?);
    let active = get(settings, "activeProjectId", "settings.activeProjectId")?;
    let settings_active = match &active {
        Value::String(text) if !crate::js::string::trim(text).is_empty() => string(crate::js::string::trim(text).to_vec()),
        _ => Value::Null,
    };
    let current = state_of(ctx, h)?;
    let current_projects = get(&current, "projects", "current.projects")?;
    let current_active = get(&current, "activeProjectId", "current.activeProjectId")?;
    let principal = principal(ctx)?;
    let developer = managed_developer(ctx, &principal)?;
    let managed = if developer {
        let mut both = iterate(&settings_projects, "settingsProjects")?;
        both.extend(iterate(&current_projects, "current.projects")?);
        Some(project_managed_assignments(ctx, &storage, &principal, &array(both))?)
    } else {
        None
    };
    let (normalized, label_changed) = if developer {
        (settings_projects.clone(), false)
    } else {
        normalize_generated_labels(ctx, &storage, &settings_projects)?
    };
    let (projected, managed_active) = match managed {
        Some((projects, active)) => (array(projects), Some(active)),
        None => (normalized, None),
    };
    let sorts = module(ctx, h, |module| Ok(truthy(&module.should_sort)))?;
    let incoming = if sorts && !plant::on("pj-first-sync-unsorted") {
        array(sort_projects(ctx, &projected)?)
    } else {
        projected
    };
    if !plant::on("pj-every-sync-sorted") {
        module(ctx, h, |module| {
            module.should_sort = Value::Bool(false);
            Ok(())
        })?;
    }
    let incoming_active = match managed_active {
        Some(active) if !active.is_nullish() => active,
        _ => settings_active,
    };
    let incoming_len = iterate(&incoming, "incomingProjects")?.len();
    let scope = ctx.member(&principal, "scope", "principal.scope")?;
    let current_len = iterate(&current_projects, "current.projects")?.len();
    if !scope.is_str("managed") && incoming_len == 0 && current_len > 0 && !plant::on("pj-race-guard-off") {
        if !strict_equals(&incoming_active, &current_active) {
            let exists = if truthy(&incoming_active) {
                find_by(&current_projects, "id", &incoming_active)?.is_some()
            } else {
                true
            };
            if exists {
                set_state(ctx, h, &[("activeProjectId", incoming_active.clone())])?;
                cache_projects(ctx, &storage, &current_projects, &incoming_active)?;
            }
        }
        return Ok(());
    }
    let projects_changed = json_stringify(&current_projects)? != json_stringify(&incoming)?;
    let active_changed = !strict_equals(&current_active, &incoming_active);
    if !projects_changed && !active_changed && !label_changed {
        return Ok(());
    }
    if projects_changed || active_changed {
        set_state(ctx, h, &[("projects", incoming.clone()), ("activeProjectId", incoming_active.clone())])?;
    }
    if label_changed && !plant::on("pj-migrated-labels-cached-only") {
        persist_projects(ctx, &storage, &incoming, &incoming_active)?;
    } else {
        cache_projects(ctx, &storage, &incoming, &incoming_active)?;
    }
    if truthy(&incoming_active)
        && let Some(found) = find_by(&incoming, "id", &incoming_active)?
    {
        let path = get(&found, "path", "activeProject.path")?;
        move_to(ctx, &path)?;
    }
    let scope = ctx.member(&principal, "scope", "principal.scope")?;
    if scope.is_str("managed") && !plant::on("pj-draft-not-reselected") {
        let store = ctx.port_function("useSessionUIStore")?;
        let state = call_member(ctx, &store, "getState", &[], "useSessionUIStore.getState")?;
        let draft = ctx.member(&state, "currentDraftId", "useSessionUIStore.getState().currentDraftId")?;
        if truthy(&draft) {
            ctx.queue(Box::new(move |ctx: &mut Ctx<'_>| {
                let store = ctx.port_function("useSessionUIStore")?;
                let state = call_member(ctx, &store, "getState", &[], "useSessionUIStore.getState")?;
                call_member(
                    ctx,
                    &state,
                    "selectNewSessionDraft",
                    &[draft],
                    "useSessionUIStore.getState().selectNewSessionDraft",
                )
                .map(|_| ())
            }));
        }
    }
    Ok(())
}

/// `getActiveProject()`.
fn get_active_project(ctx: &mut Ctx<'_>, h: &H) -> Js {
    let state = state_of(ctx, h)?;
    let active = get(&state, "activeProjectId", "get().activeProjectId")?;
    if !truthy(&active) {
        return Ok(Value::Null);
    }
    let projects = get(&state, "projects", "get().projects")?;
    Ok(find_by(&projects, "id", &active)?.unwrap_or(Value::Null))
}

/// `readPersistedProjects()` while the module loads: the stored list parsed and sanitized, `[]` on any throw.
fn read_persisted_projects(ctx: &mut Ctx<'_>, storage: &Value) -> Js<Vec<Value>> {
    let attempt = (|| -> Js<Vec<Value>> {
        let raw = storage_call(ctx, storage, "getItem", &[Value::str(PROJECTS_STORAGE_KEY)])?;
        if !truthy(&raw) {
            return Ok(Vec::new());
        }
        let text = to_string(&raw)?;
        let parsed = json_parse(&text)?;
        sanitize_projects(ctx, storage, &parsed)
    })();
    match attempt {
        Err(thrown) if ctx.halted() => Err(thrown),
        Err(_) => Ok(Vec::new()),
        Ok(projects) => Ok(projects),
    }
}

/// `readPersistedActiveProjectId()` while the module loads.
fn read_persisted_active(ctx: &mut Ctx<'_>, storage: &Value) -> Js {
    match storage_call(ctx, storage, "getItem", &[Value::str(ACTIVE_PROJECT_STORAGE_KEY)]) {
        Ok(Value::String(text)) if !crate::js::string::trim(&text).is_empty() => Ok(string(crate::js::string::trim(&text).to_vec())),
        Err(thrown) if ctx.halted() => Err(thrown),
        _ => Ok(Value::Null),
    }
}

impl StoreFamily for ProjectsStore {
    const STORE: &'static str = "useProjectsStore";
    const EXPORTS: &'static [&'static str] = EXPORTS;
    const BINDINGS: &'static [&'static str] = BINDINGS;
    const LET_BINDINGS: &'static [&'static str] = BINDINGS;

    /// The bindings and the actions; the state's data comes from the load's port calls (`loaded`).
    fn load(core: &mut Core) -> Self {
        let mut members: Vec<(&str, Value)> = vec![("projects", array(Vec::new())), ("activeProjectId", Value::Null)];
        for action in ACTIONS {
            members.push((action, core.action(action, action)));
        }
        core.init(record(&members));
        ProjectsStore {
            should_sort: Value::Bool(true),
            storage: Value::Undefined,
            handle: Handle::new(),
        }
    }

    const LOADS_THROUGH_PORTS: bool = true;

    /// The module's body (module comment).
    fn loaded(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>) -> Js<()> {
        let storage = ctx.port("getSafeStorage", &[])?;
        unit.family.storage = storage.clone();
        let persisted = read_persisted_projects(ctx, &storage)?;
        let projects = sort_projects(ctx, &array(persisted))?;
        let stored_active = read_persisted_active(ctx, &storage)?;
        let mut active = Value::Null;
        for project in &projects {
            if strict_equals(&get(project, "id", "project.id")?, &stored_active) {
                active = stored_active.clone();
                break;
            }
        }
        if matches!(active, Value::Null) {
            active = match projects.first() {
                Some(first) => {
                    let id = get(first, "id", "effectiveInitialProjects[0]?.id")?;
                    if id.is_nullish() { Value::Null } else { id }
                }
                None => Value::Null,
            };
        }
        // zustand's devtools middleware reads `window` while the store is made, and the module's body subscribes to
        // the settings-synced event when there is one.
        for what in ["the devtools middleware", "the settings-synced listener"] {
            if ctx.global_defined("window")? {
                return Err(ctx.refuse(format!("a window when {what} loads, which no recording answers yet")));
            }
        }
        let state = unit.core.state();
        let mut members: Vec<(&str, Value)> = vec![("projects", array(projects)), ("activeProjectId", active)];
        for action in ACTIONS {
            members.push((action, get(&state, action, "the action")?));
        }
        unit.core.init(record(&members));
        Ok(())
    }

    fn bind(&mut self, handle: Handle<Self>) {
        self.handle = handle;
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.should_sort.clone()]
    }

    fn assign(&mut self, name: &str, value: Value) {
        if name == "shouldSortNextSettingsSync" {
            self.should_sort = value;
        }
    }

    /// The unit runs re-entrantly only (`run_detached`): a `Shared` unit never calls this.
    fn run(_unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, _callable: &Callable, _args: &[Value]) -> Js {
        Err(ctx.refuse("the projects store's unit runs re-entrantly only".into()))
    }

    const REENTRANT: bool = true;

    fn run_detached(h: &H, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let (first, second) = (arg(args, 0), arg(args, 1));
        let undefined = |result: Js<()>| result.map(|()| Value::Undefined);
        match callable {
            Callable::Action("validateProjectPath") => validate_project_path(ctx, h, &first),
            Callable::Action("addProject") => add_project(ctx, h, &first, &second),
            Callable::Action("removeProject") => undefined(remove_project(ctx, h, &first)),
            Callable::Action("setActiveProject") => undefined(set_active(ctx, h, &first, true)),
            Callable::Action("setActiveProjectIdOnly") => undefined(set_active(ctx, h, &first, false)),
            Callable::Action("renameProject") => undefined(rename_project(ctx, h, &first, &second)),
            Callable::Action("updateProjectMeta") => undefined(update_project_meta(ctx, h, &first, &second)),
            Callable::Action("uploadProjectIcon") => upload_project_icon(ctx, &second),
            Callable::Action("removeProjectIcon") => remove_project_icon(ctx, h, &first),
            Callable::Action("discoverProjectIcon") => discover_project_icon(ctx, h, &first, &second),
            Callable::Action("reorderProjects") => undefined(reorder_projects(ctx, h, &first, &second)),
            Callable::Action("synchronizeManagedAssignments") => undefined(synchronize_managed_assignments(ctx, h, &first)),
            Callable::Action("synchronizeFromSettings") => undefined(synchronize_from_settings(ctx, h, &first)),
            Callable::Action("getActiveProject") => get_active_project(ctx, h),
            Callable::Handed("worktreesUpdater", captures) => worktrees_updater(ctx, &captures[0], &first),
            Callable::Export("isIntegrateTempProjectPath") => {
                let storage = storage_of(ctx, h)?;
                is_integrate_temp_project_path(ctx, &storage, &first).map(Value::Bool)
            }
            Callable::Export("normalizeGeneratedProjectLabels") => {
                let storage = storage_of(ctx, h)?;
                let (projects, changed) = normalize_generated_labels(ctx, &storage, &first)?;
                Ok(record(&[("projects", projects), ("changed", Value::Bool(changed))]))
            }
            Callable::Export("sortProjectsAlphabetically") => sort_projects(ctx, &first).map(array),
            Callable::Export("projectManagedAssignments") => {
                let storage = storage_of(ctx, h)?;
                let (projects, active) = project_managed_assignments(ctx, &storage, &first, &second)?;
                Ok(record(&[("projects", array(projects)), ("activeProjectId", active)]))
            }
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded), shared with its promise jobs.
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Shared::<ProjectsStore>::load())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_ids_are_the_path_in_url_safe_base64() {
        assert_eq!(project_id(&units("/work/my_API-v2")), s("path_L3dvcmsvbXlfQVBJLXYy"));
        assert_eq!(project_id(&units("/work/ünï code")), s("path_L3dvcmsvw7xuw68gY29kZQ"));
        assert_eq!(project_id(&units("/projects/p2")), s("path_L3Byb2plY3RzL3Ay"));
        assert_eq!(project_id(&units("\\a\\b\\")), s("path_L2EvYg"));
        assert_eq!(project_id(&units("  ")), s(""));
        assert_eq!(project_id(&[0xd800]), s("path_77-9"));
    }

    #[test]
    fn hex_colours_and_rounding_follow_the_module() {
        assert!(hex_color(&units("#abc")) && hex_color(&units("#A1B2C3")));
        assert!(!hex_color(&units("#12")) && !hex_color(&units("abc")) && !hex_color(&units("#abcd")));
        assert_eq!(math_round(12.5), 13.0);
        assert_eq!(math_round(-0.5), 0.0);
        assert!(math_round(-0.5).is_sign_negative());
        assert_eq!(math_round(-1.5), -1.0);
    }

    #[test]
    fn uri_components_encode_as_javascript() {
        let encoded = encode_uri_component(&Value::str("a b/é'(x)")).expect("encodes");
        assert_eq!(String::from_utf16_lossy(&encoded), "a%20b%2F%C3%A9'(x)");
    }
}
