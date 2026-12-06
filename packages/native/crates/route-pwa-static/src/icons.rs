//! The project icon store (packages/web/server/lib/opencode/project-icon-store.js) on the data folder: the two calls
//! the settings migrations make (`migrateProjectId`, `reconcileProjects`), and the pieces the project-icons candidate
//! builds the routes' three on (`resolveIcon`, `replaceIcon`, `deleteIcon`: devryan-route-project-icons src/store.rs).
//! Its lock (`runExclusive`, one promise chain) is a mutex each operation holds for its whole run
//! ([`IconStore::exclusive`]).

use std::sync::{Mutex, MutexGuard, PoisonError};

use devryan_js_layer::js::{JsObject, JsStr, Value};
use devryan_route_plans::jsv::{self, get, object};

use crate::fsx::{self, Failure, THROWN};
use crate::jsx;
use crate::pathjs::{self, units};
use crate::plant::{self, Plant};

const MANIFEST_VERSION: f64 = 1.0;
const MIME_TO_EXTENSION: &[(&str, &str)] = &[
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/svg+xml", "svg"),
    ("image/webp", "webp"),
    ("image/x-icon", "ico"),
];

pub fn extension_of(mime: &JsStr) -> Option<&'static str> {
    MIME_TO_EXTENSION
        .iter()
        .find(|(name, _)| jsv::same(mime, name))
        .map(|(_, extension)| *extension)
}

/// `sha1(text)` in lower-case hex (`crypto.createHash('sha1').update(text).digest('hex')`).
pub fn sha1_hex(text: &[u16]) -> String {
    devryan_route_common::answer::sha1(&devryan_config_text::js::to_utf8(text))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `project-<sha1(projectId)>`.
pub fn base_name(project_id: &[u16]) -> String {
    format!("project-{}", sha1_hex(project_id))
}

/// One normalized manifest entry.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub project_id: JsStr,
    pub project_path: JsStr,
    pub mime: JsStr,
    pub source: JsStr,
    pub updated_at: f64,
    pub file_name: JsStr,
}

impl Entry {
    fn value(&self) -> Value {
        object(vec![
            ("projectId", Value::String(self.project_id.clone())),
            ("projectPath", Value::String(self.project_path.clone())),
            ("mime", Value::String(self.mime.clone())),
            ("source", Value::String(self.source.clone())),
            ("updatedAt", Value::Number(self.updated_at)),
            ("fileName", Value::String(self.file_name.clone())),
        ])
    }

    /// `iconImageFromEntry(entry)`.
    pub fn icon_image(&self) -> Value {
        object(vec![
            ("mime", Value::String(self.mime.clone())),
            ("updatedAt", Value::Number(self.updated_at)),
            ("source", Value::String(self.source.clone())),
        ])
    }
}

/// `normalizeEntry(entry)`.
fn normalize_entry(entry: &Value) -> Option<Entry> {
    if !jsx::is_object(entry) {
        return None;
    }
    let project_id = jsx::trimmed(get(entry, "projectId"));
    let project_path = jsx::trimmed(get(entry, "projectPath"));
    let mime = match get(entry, "mime") {
        Value::String(mime) if extension_of(mime).is_some() => mime.clone(),
        _ => JsStr::new(),
    };
    let source = match get(entry, "source") {
        source if jsv::is(source, "custom") || jsv::is(source, "auto") => jsv::as_str(source).cloned().unwrap_or_default(),
        _ => JsStr::new(),
    };
    let updated_at = jsx::finite(get(entry, "updatedAt")).filter(|n| *n > 0.0).map_or(0.0, jsx::round);
    let file_name = jsx::trimmed(get(entry, "fileName"));
    if project_id.is_empty() || project_path.is_empty() || mime.is_empty() || source.is_empty() || updated_at == 0.0 || file_name.is_empty() {
        return None;
    }
    let extension = pathjs::extname(file_name.units());
    let wanted = extension_of(&mime).unwrap_or_default();
    if pathjs::basename(file_name.units()) != file_name.units() || extension.get(1..).unwrap_or(&[]) != units(wanted).as_slice() {
        return None;
    }
    Some(Entry {
        project_id,
        project_path,
        mime,
        source,
        updated_at,
        file_name,
    })
}

/// The store on `<data folder>/project-icons`.
pub struct IconStore {
    directory: Vec<u16>,
    manifest_path: Vec<u16>,
    /// `operationLock`: one store operation at a time.
    lock: Mutex<()>,
}

impl IconStore {
    pub fn new(data_directory: &[u16]) -> Self {
        let directory = pathjs::join(&[data_directory, &units("project-icons")]);
        let manifest_path = pathjs::join(&[&directory, &units("manifest.json")]);
        IconStore {
            directory,
            manifest_path,
            lock: Mutex::new(()),
        }
    }

    /// `runExclusive`: the store's lock, held for one operation.
    pub fn exclusive(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `candidatePaths(projectId)`: the icon file of every type, in the type table's order.
    pub fn candidate_paths(&self, project_id: &[u16]) -> Vec<Vec<u16>> {
        let base = base_name(project_id);
        MIME_TO_EXTENSION
            .iter()
            .map(|(_, extension)| self.file(&units(&format!("{base}.{extension}"))))
            .collect()
    }

    /// `path.join(iconsDirectory, name)`.
    pub fn file(&self, name: &[u16]) -> Vec<u16> {
        pathjs::join(&[&self.directory, name])
    }

    /// The icons folder (`<data folder>/project-icons`).
    pub fn directory(&self) -> &[u16] {
        &self.directory
    }

    /// `readManifestUnlocked()` (the caller holds the lock).
    pub fn read_manifest(&self) -> fsx::Result<Vec<Entry>> {
        let raw = match fsx::read_worded(&self.manifest_path) {
            Ok(raw) => raw,
            Err(Failure { enoent: true, .. }) => return Ok(Vec::new()),
            Err(failure) => return Err(failure),
        };
        // `readFile(path, 'utf8')` then `JSON.parse`: V8's SyntaxError message for a refused text.
        let text: Vec<u16> = String::from_utf8_lossy(&raw).encode_utf16().collect();
        if let Some(message) = crate::json_error::parse_error(&text) {
            return Err(Failure::thrown(message));
        }
        let parsed = jsv::parse(&raw).ok_or(THROWN)?;
        let invalid = || Failure::thrown("Project icon manifest is invalid");
        let version_ok = jsv::number(get(&parsed, "version")) == Some(MANIFEST_VERSION) || plant::on(Plant::IconVersionIgnored);
        let Value::Array(icons) = get(&parsed, "icons") else { return Err(invalid()) };
        if !jsv::truthy(&parsed) || !version_ok {
            return Err(invalid());
        }
        icons
            .iter()
            .map(|icon| normalize_entry(icon).ok_or_else(|| Failure::thrown("Project icon manifest contains an invalid entry")))
            .collect()
    }

    /// `writeManifestUnlocked(manifest)`: through a temporary file and a rename (the caller holds the lock).
    pub fn write_manifest(&self, icons: &[Entry]) -> fsx::Result<()> {
        fsx::mkdir_recursive(&self.directory)?;
        let manifest = object(vec![
            ("version", Value::Number(MANIFEST_VERSION)),
            ("icons", Value::Array(icons.iter().map(Entry::value).collect())),
        ]);
        let mut temporary = self.manifest_path.clone();
        temporary.extend(units(&format!(".tmp-{}", fsx::temporary_suffix())));
        let written = fsx::write(&temporary, &jsx::stringify_pretty(&manifest)).and_then(|()| fsx::rename(&temporary, &self.manifest_path));
        if written.is_err() {
            let _ = fsx::rm_force(&temporary);
        }
        written
    }

    /// `pathExists(path)`: ENOENT is false, any other failure throws.
    pub fn exists(path: &[u16]) -> fsx::Result<bool> {
        match fsx::access(path) {
            Ok(()) => Ok(true),
            Err(Failure { enoent: true, .. }) => Ok(false),
            Err(failure) => Err(failure),
        }
    }

    /// `migrateProjectId({ oldId, newId, projectPath })`.
    pub fn migrate_project_id(&self, old_id: &JsStr, new_id: &JsStr, project_path: &JsStr) -> fsx::Result<()> {
        let _held = self.exclusive();
        if old_id.is_empty() || new_id.is_empty() || old_id == new_id {
            return Ok(());
        }
        let icons = self.read_manifest()?;
        let index = icons
            .iter()
            .position(|entry| entry.project_id == *old_id || entry.project_path == *project_path);
        let Some(index) = index else {
            fsx::mkdir_recursive(&self.directory)?;
            for (_, extension) in MIME_TO_EXTENSION {
                let old_path = self.file(&units(&format!("{}.{extension}", base_name(old_id.units()))));
                let new_path = self.file(&units(&format!("{}.{extension}", base_name(new_id.units()))));
                if !Self::exists(&old_path)? {
                    continue;
                }
                if Self::exists(&new_path)? {
                    fsx::rm_force(&old_path)?;
                } else {
                    fsx::rename(&old_path, &new_path)?;
                }
            }
            return Ok(());
        };
        let previous = icons[index].clone();
        let old_path = self.file(previous.file_name.units());
        if !Self::exists(&old_path)? {
            return Ok(());
        }
        let extension = extension_of(&previous.mime).unwrap_or_default();
        let next_file_name = JsStr::from(format!("{}.{extension}", base_name(new_id.units())));
        let next_path = self.file(next_file_name.units());
        let mut next_icons = icons.clone();
        next_icons[index] = Entry {
            project_id: new_id.clone(),
            project_path: project_path.clone(),
            file_name: next_file_name,
            ..previous
        };
        if old_path == next_path {
            return self.write_manifest(&next_icons);
        }
        let suffix = fsx::temporary_suffix();
        let mut temporary = next_path.clone();
        temporary.extend(units(&format!(".tmp-{suffix}")));
        let mut backup = next_path.clone();
        backup.extend(units(&format!(".bak-{suffix}")));
        let had_previous_target = Self::exists(&next_path)?;
        let mut target_installed = false;
        let installed = (|| -> fsx::Result<()> {
            let bytes = fsx::read(&old_path)?;
            fsx::write(&temporary, &bytes)?;
            if had_previous_target {
                fsx::rename(&next_path, &backup)?;
            }
            fsx::rename(&temporary, &next_path)?;
            target_installed = true;
            self.write_manifest(&next_icons)
        })();
        if let Err(failure) = installed {
            if target_installed {
                let _ = fsx::rm_force(&next_path);
            }
            if had_previous_target {
                let _ = fsx::rename(&backup, &next_path);
            }
            let _ = fsx::rm_force(&temporary);
            return Err(failure);
        }
        let _ = fsx::rm_force(&backup);
        let _ = fsx::rm_force(&old_path);
        Ok(())
    }

    /// `reconcileProjects(projects)`: the projects (changed or not) and whether they changed.
    pub fn reconcile_projects(&self, projects: &Value) -> fsx::Result<(Value, bool)> {
        let _held = self.exclusive();
        let icons = self.read_manifest()?;
        let list = match projects {
            Value::Array(list) if !list.is_empty() && !icons.is_empty() => list,
            _ => return Ok((projects.clone(), false)),
        };
        let mut manifest_changed = false;
        let mut projects_changed = false;
        let mut entries = icons.clone();
        let mut next_projects: Vec<Value> = Vec::new();
        for project in list {
            let id = get(project, "id");
            let path = get(project, "path");
            let by_id = entries.iter().position(|entry| jsv::strict_eq(&Value::String(entry.project_id.clone()), id));
            let index = by_id.or_else(|| {
                entries
                    .iter()
                    .position(|entry| jsv::strict_eq(&Value::String(entry.project_path.clone()), path))
            });
            let Some(index) = index else {
                next_projects.push(project.clone());
                continue;
            };
            let mut entry = entries[index].clone();
            let file_path = self.file(entry.file_name.units());
            if !Self::exists(&file_path)? {
                entries.remove(index);
                manifest_changed = true;
                if !matches!(get(project, "iconImage"), Value::Null) {
                    next_projects.push(with_member(project, "iconImage", Value::Null));
                    projects_changed = true;
                } else {
                    next_projects.push(project.clone());
                }
                continue;
            }
            let project_id = jsv::as_str(id).cloned();
            if Some(&entry.project_id) != project_id.as_ref() {
                // `fileNameFor(project.id, entry.mime)` of a non-string id hashes its text; ids here are strings.
                let project_id = project_id.unwrap_or_else(|| id.to_js_string());
                let extension = extension_of(&entry.mime).unwrap_or_default();
                let next_file_name = JsStr::from(format!("{}.{extension}", base_name(project_id.units())));
                let next_file_path = self.file(next_file_name.units());
                if next_file_path != file_path {
                    let bytes = fsx::read(&file_path)?;
                    let mut temporary = next_file_path.clone();
                    temporary.extend(units(&format!(".tmp-{}", fsx::temporary_suffix())));
                    let copied = fsx::write(&temporary, &bytes).and_then(|()| fsx::rename(&temporary, &next_file_path));
                    if let Err(failure) = copied {
                        let _ = fsx::rm_force(&temporary);
                        return Err(failure);
                    }
                }
                entry = Entry {
                    project_id,
                    project_path: jsv::as_str(path).cloned().unwrap_or_else(|| path.to_js_string()),
                    file_name: next_file_name,
                    ..entry
                };
                entries[index] = entry.clone();
                manifest_changed = true;
            }
            let icon_image = entry.icon_image();
            let current = match get(project, "iconImage") {
                Value::Undefined => Value::Null,
                other => other.clone(),
            };
            if jsx::stringify(&current) != jsx::stringify(&icon_image) && !plant::on(Plant::IconImageKept) {
                next_projects.push(with_member(project, "iconImage", icon_image));
                projects_changed = true;
            } else {
                next_projects.push(project.clone());
            }
        }
        if manifest_changed {
            self.write_manifest(&entries)?;
            let referenced: Vec<&JsStr> = entries.iter().map(|entry| &entry.file_name).collect();
            let mut removed: Vec<Vec<u16>> = Vec::new();
            for entry in icons.iter().filter(|entry| !referenced.contains(&&entry.file_name)) {
                let path = self.file(entry.file_name.units());
                if !removed.contains(&path) {
                    removed.push(path);
                }
            }
            for path in removed {
                fsx::rm_force(&path)?;
            }
        }
        if projects_changed {
            Ok((Value::Array(next_projects), true))
        } else {
            Ok((projects.clone(), false))
        }
    }
}

/// `{ ...value, [key]: member }`.
pub fn with_member(value: &Value, key: &str, member: Value) -> Value {
    let mut next: JsObject = jsx::spread(value);
    next.set(key, member);
    Value::Object(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use devryan_route_plans::jsv::s;

    #[test]
    fn entries_and_names() {
        assert_eq!(base_name(&units("p1")), format!("project-{}", sha1_hex(&units("p1"))));
        assert_eq!(sha1_hex(&units("abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        let entry = object(vec![
            ("projectId", s(" p ")),
            ("projectPath", s("/x")),
            ("mime", s("image/png")),
            ("source", s("auto")),
            ("updatedAt", Value::Number(1.4)),
            ("fileName", s("a.png")),
        ]);
        assert_eq!(normalize_entry(&entry).map(|entry| entry.updated_at), Some(1.0));
        let wrong = with_member(&entry, "fileName", s("a.svg"));
        assert!(normalize_entry(&wrong).is_none());
        let nested = with_member(&entry, "fileName", s("d/a.png"));
        assert!(normalize_entry(&nested).is_none());
    }
}
