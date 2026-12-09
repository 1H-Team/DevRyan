//! The project side of the routes: runtime.js `resolveProject(directory)` (the primary repository, cached per
//! process under the resolved folder and under the primary repository itself; the project id `path_` and the
//! base64url of the primary repository's path, project-id.js `createProjectIdFromPath`) and project-config.js's
//! `getEvidenceCheckpoints(projectID)` and `setEvidenceCheckpoints(projectID, value)` on
//! `<config root>/projects/<id>.json`:
//!
//! - the read: `readFile(path, 'utf8')`, ENOENT an empty config, `JSON.parse` (its SyntaxError answered as V8 words
//!   it), anything but a plain object an empty config; the scheduled tasks normalized (src/tasks.rs);
//! - the write, under the cross-process lock `<file>.lock` (src/files.rs): the config read and normalized, then read
//!   again raw and written as `{ ...raw, version: 2, scheduledTasks, evidenceCheckpoints }` (two-space JSON and a
//!   newline, mode 0600, atomically).
//!
//! The config root is `resolveDevRyanDataRoot({ env: {} })` of the arm's HOME: `<HOME>/.config/openchamber` while it
//! holds the data (a real folder, or a link resolving elsewhere than the DevRyan root), else `<HOME>/.config/devryan`.

use std::collections::HashMap;
use std::sync::Mutex;

use devryan_js_layer::js::{JsObject, JsStr, Value};
use devryan_route_common::fsjs;
use devryan_route_plans::jsv::{self, get};
use devryan_route_pwa_static::jsx;

use crate::files;
use crate::git;
use crate::plant::{self, Plant};
use crate::thrown::Thrown;

const PROJECT_CONFIG_VERSION: f64 = 2.0;

/// `resolveDevRyanDataRoot({ env: {} })` for `home`.
pub fn config_root(home: &str) -> String {
    let config = fsjs::join(home, ".config");
    let root = fsjs::join(&config, "devryan");
    let legacy = fsjs::join(&config, "openchamber");
    if plant::on(Plant::LegacyConfigIgnored) {
        return root;
    }
    let real = |target: &str| std::fs::canonicalize(target).ok();
    let in_place = match std::fs::symlink_metadata(&legacy) {
        Err(_) => false,
        Ok(stat) if stat.is_dir() => true,
        Ok(stat) if !stat.file_type().is_symlink() => false,
        Ok(_) => match real(&legacy) {
            None => false,
            Some(target) => Some(target) != real(&root),
        },
    };
    if in_place { legacy } else { root }
}

/// A resolved project.
#[derive(Clone)]
pub struct Project {
    pub primary: Vec<u16>,
    pub id: String,
}

/// The per-process cache of `resolveProject`.
#[derive(Default)]
pub struct Projects {
    cache: Mutex<HashMap<Vec<u16>, Project>>,
}

impl Projects {
    /// `resolveProject(directory)` (the directory already trimmed and not empty).
    pub fn resolve(&self, directory: &[u16]) -> Result<Project, Thrown> {
        let key = git::resolve(directory, &[]);
        if !plant::on(Plant::ProjectCacheSkipped)
            && let Some(project) = self.cache.lock().ok().and_then(|cache| cache.get(&key).cloned())
        {
            return Ok(project);
        }
        let primary = git::primary_repository(&key)?;
        let id = devryan_plans_store::text::create_project_id_from_path(&JsStr::from_units(primary.clone()));
        let project = Project { primary: primary.clone(), id };
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(key, project.clone());
            if !plant::on(Plant::PrimaryNotCached) {
                cache.insert(primary, project.clone());
            }
        }
        Ok(project)
    }
}

/// The project config runtime on `<root>/projects`.
pub struct Config {
    pub projects_dir: String,
}

/// `normalizeEvidenceCheckpoints(value)`.
fn checkpoints(enabled: bool) -> Value {
    let mut out = JsObject::new();
    out.set("enabled", Value::Bool(enabled));
    Value::Object(out)
}

impl Config {
    /// `resolveProjectConfigPath(projectID)` (the id is `path_` and base64url: always safe).
    fn path(&self, id: &str) -> String {
        fsjs::join(&self.projects_dir, &format!("{id}.json"))
    }

    /// `readRawProjectConfigFromDisk(projectID)`.
    fn read_raw(&self, id: &str) -> Result<Value, Thrown> {
        let path = self.path(id);
        let bytes = match fsjs::read_file(&path) {
            Ok(None) => return Ok(Value::Object(JsObject::new())),
            Ok(Some(bytes)) => bytes,
            Err((code, message)) => return Err(Thrown::coded(message, code.unwrap_or_default())),
        };
        let text = devryan_config_text::js::from_utf8(&bytes);
        let well_formed = devryan_config_text::js::to_utf8(&text);
        let parsed = match jsv::parse(&well_formed) {
            Some(parsed) => parsed,
            None => {
                let message = devryan_route_pwa_static::json_error::parse_error_units(&text).unwrap_or_default();
                return Err(Thrown::plain(JsStr::from_units(message)));
            }
        };
        Ok(match parsed {
            Value::Object(_) => parsed,
            _ => Value::Object(JsObject::new()),
        })
    }

    /// `readProjectConfigFromDisk(projectID)`: the raw config, the normalized tasks, and `enabled`.
    fn read(&self, id: &str, normalize: bool) -> Result<(Vec<Value>, bool), Thrown> {
        let raw = self.read_raw(id)?;
        let mut tasks = Vec::new();
        if normalize && let Value::Array(stored) = get(&raw, "scheduledTasks") {
            let now = fsjs::now_ms();
            for task in stored {
                if let Ok(task) = crate::tasks::normalize(task, now) {
                    tasks.push(task);
                }
            }
        }
        let enabled = matches!(get(get(&raw, "evidenceCheckpoints"), "enabled"), Value::Bool(true));
        Ok((tasks, enabled))
    }

    /// `getEvidenceCheckpoints(projectID)` (the tasks' normalization, which only the PUT writes, left out).
    pub fn get(&self, id: &str) -> Result<Value, Thrown> {
        let (_, enabled) = self.read(id, false)?;
        Ok(checkpoints(enabled))
    }

    /// `setEvidenceCheckpoints(projectID, { enabled })`.
    pub fn set(&self, id: &str, enabled: bool) -> Result<Value, Thrown> {
        let path = self.path(id);
        files::with_lock(&format!("{path}.lock"), || {
            let (tasks, _) = self.read(id, !plant::on(Plant::TasksDropped))?;
            let existing = self.read_raw(id)?;
            let mut merged = jsx::spread(&existing);
            merged.set("version", Value::Number(PROJECT_CONFIG_VERSION));
            merged.set("scheduledTasks", Value::Array(tasks));
            merged.set("evidenceCheckpoints", checkpoints(enabled));
            let mut text = jsx::stringify_pretty(&Value::Object(merged));
            text.push(b'\n');
            files::mkdir(fsjs::dirname(&path), 0o777)?;
            files::write_atomic(&path, &text, 0o600)?;
            Ok(checkpoints(enabled))
        })
    }
}
