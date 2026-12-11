//! The icon store's three route operations (project-icon-store.js `resolveIcon`, `replaceIcon`, `deleteIcon`) on
//! devryan-route-pwa-static's store: the same folder, manifest and lock the settings migrations use. Each holds the
//! store's lock for its whole run, `replaceIcon` and `deleteIcon` across their `persistMetadata` call, as the
//! JavaScript's `runExclusive` does. What the JavaScript only logs (`logger.warn`) is dropped here: the harness does not
//! observe it.

use devryan_js_layer::js::{JsStr, Value};
use devryan_route_plans::jsv;
use devryan_route_pwa_static::fsx::{self, Failure};
use devryan_route_pwa_static::icons::{self, Entry, IconStore};
use devryan_route_pwa_static::pathjs::units;

use crate::plant::{self, Plant};

/// The project an icon operation is for: the sanitized project's `id` and `path`.
#[derive(Clone, Copy, Debug)]
pub struct Project<'a> {
    pub id: &'a JsStr,
    pub path: &'a Value,
}

/// What `resolveIcon(project)` gives: the manifest entry's file (it exists) and its type.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    pub file_path: Vec<u16>,
    pub mime: JsStr,
}

fn path_is(entry: &Entry, project: Project<'_>) -> bool {
    jsv::strict_eq(&Value::String(entry.project_path.clone()), project.path)
}

/// `entryForProject(manifest, project)`: the entry by id, else by path.
fn entry_for<'a>(icons: &'a [Entry], project: Project<'_>) -> Option<&'a Entry> {
    icons
        .iter()
        .find(|entry| entry.project_id == *project.id)
        .or_else(|| icons.iter().find(|entry| path_is(entry, project)))
}

/// The manifest without the project's entries (`entry.projectId !== project.id && entry.projectPath !== project.path`).
fn without(icons: &[Entry], project: Project<'_>) -> Vec<Entry> {
    icons
        .iter()
        .filter(|entry| entry.project_id != *project.id && !path_is(entry, project))
        .cloned()
        .collect()
}

/// `removePaths(paths)`: each path once, every removal made (`Promise.all` over calls already started); the first
/// failure is the result (a folder: `rm` without `recursive` refuses it).
fn remove_paths(paths: &[Vec<u16>]) -> fsx::Result<()> {
    let mut unique: Vec<&Vec<u16>> = Vec::new();
    for path in paths {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    let mut first = Ok(());
    for path in unique {
        if let Err(failure) = fsx::rm_force(path)
            && first.is_ok()
        {
            first = Err(failure);
        }
    }
    first
}

/// `resolveIcon(project)`: the manifest entry's file when it exists. `Err`: the manifest cannot be read, or whether
/// the file exists cannot be told (`access` failing otherwise than ENOENT).
pub fn resolve_icon(store: &IconStore, project: Project<'_>) -> fsx::Result<Option<Resolved>> {
    let _held = store.exclusive();
    let manifest = store.read_manifest()?;
    let Some(entry) = entry_for(&manifest, project) else { return Ok(None) };
    let file_path = store.file(entry.file_name.units());
    if !IconStore::exists(&file_path)? {
        return Ok(None);
    }
    Ok(Some(Resolved {
        file_path,
        mime: entry.mime.clone(),
    }))
}

/// One icon to install: its type (a key of the type table), `source` and `updatedAt`, and its bytes.
pub struct Icon<'a> {
    pub mime: &'static str,
    pub source: &'static str,
    pub updated_at: f64,
    pub bytes: &'a [u8],
}

/// `replaceIcon({ project, mime, source, updatedAt, bytes }, persistMetadata)`: the manifest read, the folder made,
/// the file written under a temporary name and renamed over the old one (kept as a backup), the manifest written,
/// then `persist(iconImage)`. A failure from the temporary write on rolls back in the JavaScript's order (the
/// manifest, the installed file, the backup, the temporary) and is the result; after a success the backup and the
/// project's files of the other types are removed (failures there only logged).
pub fn replace_icon(store: &IconStore, project: Project<'_>, icon: &Icon<'_>, persist: impl FnOnce(Value) -> fsx::Result<Value>) -> fsx::Result<Value> {
    let _held = store.exclusive();
    let mime = JsStr::from(icon.mime);
    let Some(extension) = icons::extension_of(&mime) else {
        return Err(Failure::thrown("Unsupported icon format"));
    };
    let file_name = JsStr::from(format!("{}.{extension}", icons::base_name(project.id.units())));
    let previous = store.read_manifest()?;
    let next_entry = Entry {
        project_id: project.id.clone(),
        project_path: jsv::as_str(project.path).cloned().unwrap_or_else(|| project.path.to_js_string()),
        mime,
        source: JsStr::from(icon.source),
        updated_at: icon.updated_at,
        file_name: file_name.clone(),
    };
    let mut next = without(&previous, project);
    next.push(next_entry.clone());

    fsx::mkdir_recursive(store.directory())?;
    let final_path = store.file(file_name.units());
    let suffix = fsx::temporary_suffix();
    let mut temporary = final_path.clone();
    temporary.extend(units(&format!(".tmp-{suffix}")));
    let mut backup = final_path.clone();
    backup.extend(units(&format!(".bak-{suffix}")));
    let had_previous_final = IconStore::exists(&final_path)?;
    let mut final_installed = false;
    let mut manifest_installed = false;
    let attempt = (|| -> fsx::Result<Value> {
        fsx::write(&temporary, icon.bytes)?;
        if had_previous_final && !plant::on(Plant::BackupSkipped) {
            fsx::rename(&final_path, &backup)?;
        }
        fsx::rename(&temporary, &final_path)?;
        final_installed = true;
        store.write_manifest(&next)?;
        manifest_installed = true;
        persist(next_entry.icon_image())
    })();
    let result = match attempt {
        Ok(result) => result,
        Err(failure) => {
            if manifest_installed && !plant::on(Plant::ManifestNotRestored) {
                let _ = store.write_manifest(&previous);
            }
            if final_installed {
                let _ = fsx::rm_force(&final_path);
            }
            if had_previous_final {
                let _ = fsx::rename(&backup, &final_path);
            }
            let _ = fsx::rm_force(&temporary);
            return Err(failure);
        }
    };
    let _ = fsx::rm_force(&backup);
    if !plant::on(Plant::SupersededKept) {
        let superseded: Vec<Vec<u16>> = store
            .candidate_paths(project.id.units())
            .into_iter()
            .filter(|path| *path != final_path)
            .collect();
        let _ = remove_paths(&superseded);
    }
    Ok(result)
}

/// `deleteIcon({ project }, persistMetadata)`: the manifest without the project's entries (written only when it
/// changed), then `persist(null)` (the manifest restored when it fails), then the icon files of the project's id and
/// of its previous entry's id (failures there only logged).
pub fn delete_icon(store: &IconStore, project: Project<'_>, persist: impl FnOnce(Value) -> fsx::Result<Value>) -> fsx::Result<Value> {
    let _held = store.exclusive();
    let previous = store.read_manifest()?;
    let previous_entry = entry_for(&previous, project).cloned();
    let next = without(&previous, project);
    let changed = next.len() != previous.len() && !plant::on(Plant::DeleteManifestKept);
    if changed {
        store.write_manifest(&next)?;
    }
    let result = match persist(Value::Null) {
        Ok(result) => result,
        Err(failure) => {
            if changed {
                let _ = store.write_manifest(&previous);
            }
            return Err(failure);
        }
    };
    if !plant::on(Plant::DeleteFilesKept) {
        let mut ids: Vec<&JsStr> = vec![project.id];
        if let Some(entry) = &previous_entry {
            ids.push(&entry.project_id);
        }
        let paths: Vec<Vec<u16>> = ids
            .into_iter()
            .filter(|id| !id.is_empty())
            .flat_map(|id| store.candidate_paths(id.units()))
            .collect();
        let _ = remove_paths(&paths);
    }
    Ok(result)
}
