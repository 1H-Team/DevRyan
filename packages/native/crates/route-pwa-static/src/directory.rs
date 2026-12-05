//! packages/web/server/lib/opencode/project-directory-runtime.js `resolveProjectDirectory(req)` as the manifest
//! calls it (its rejection is the manifest's `{ directory: null }`): the request's `x-opencode-directory` header,
//! else its query's `directory` (the first of several), validated; without either, the settings read again
//! (`readSettingsFromDiskMigrated`, migrations and all): a valid `lastDirectory`, else the active project (or the
//! first), else, with no project, the default directory (a fresh server's working directory, the HOME).
//!
//! The managed principal's branch (assignments) is not reproduced: the group's paths are off /api, where the edge
//! attaches no managed principal.

use devryan_js_layer::js::{JsStr, Value};
use devryan_route_plans::jsv::{self, get};

use crate::pathjs;
use crate::plant::{self, Plant};
use crate::settings::Settings;

/// `validateDirectoryPath(candidate)`: the directory's real path, or `None` (not found, not a directory, unreadable).
pub fn validate(settings: &Settings, candidate: &Value) -> Option<JsStr> {
    let resolved = if plant::on(Plant::HomeTildeUnexpanded) {
        match candidate {
            Value::String(text) if !crate::jsx::trim(text).is_empty() => Some(JsStr::from_units(pathjs::resolve(&[crate::jsx::trim(text).units()]))),
            _ => None,
        }
    } else {
        settings.resolve_directory_candidate(candidate)
    }?;
    let os = pathjs::to_os(resolved.units())?;
    let meta = std::fs::metadata(&os).ok()?;
    if !meta.is_dir() {
        return None;
    }
    let canonical = std::fs::canonicalize(&os).ok()?;
    Some(JsStr::from_units(pathjs::resolve(&[&pathjs::from_os(canonical.into_os_string())])))
}

/// `resolveProjectDirectory(req)` for the manifest: `Ok(directory)` (None for `directory: null`), `Err(())` when it
/// rejects (the settings read failed).
pub(crate) fn resolve(settings: &Settings, header: Option<&[u16]>, query: Option<&Value>) -> Result<Option<JsStr>, ()> {
    let header = header.filter(|value| !value.is_empty() && !plant::on(Plant::DirectoryHeaderIgnored));
    let requested: Option<Value> = match (header, query) {
        (Some(value), _) => Some(Value::String(JsStr::from_units(value.to_vec()))),
        (None, Some(value)) if jsv::truthy(value) => Some(value.clone()),
        _ => None,
    };
    if let Some(requested) = requested {
        return Ok(validate(settings, &requested));
    }
    let current = settings.read_migrated().map_err(|_| ())?;
    if let Value::String(last) = get(&current, "lastDirectory")
        && !crate::jsx::trim(last).is_empty()
        && let Some(directory) = validate(settings, &Value::String(last.clone()))
    {
        return Ok(Some(directory));
    }
    let projects = settings.sanitize_projects(get(&current, "projects")).unwrap_or_default();
    if projects.is_empty() {
        return Ok(validate(settings, &Value::String(JsStr::from_units(settings.home().to_vec()))));
    }
    let active_id = jsv::as_str(get(&current, "activeProjectId")).cloned().unwrap_or_default();
    let active = projects
        .iter()
        .find(|project| jsv::as_str(get(project, "id")) == Some(&active_id))
        .unwrap_or(&projects[0]);
    if !jsv::truthy(get(active, "path")) {
        return Ok(None);
    }
    Ok(validate(settings, get(active, "path")))
}
