//! The evidence ledger the routes read (harness-runtime's evidence-ledger.js over record-store.js), as the server
//! loads it once at start:
//!
//! - the record store's `listRecords()`: the records folder made (mode 0700), its entries sorted by `localeCompare`,
//!   each regular `.json` file whose name before `.json` is a SAFE_KEY (`/^[a-zA-Z0-9._:-]+$/`) read with
//!   `readJsonGuarded` (at most 16 MiB, `JSON.parse`, the envelope `{ version: 1, key, record }` and
//!   `validateEvidenceRecord`); a file that fails is moved to `quarantine/<key>.<ms>.<uuid32>.corrupt` (and
//!   `console.warn` names it);
//! - the ledger's records: a Map by the record's own `checkpointID` in load order (a later file with the same id
//!   replaces the value and keeps the first place);
//! - the start's `reconcile` (a capturing record of a session the server has not seen stays active: no change) and
//!   `prune` (records grouped by `projectDirectory || directory`, each group sorted by `createdAt` newest first, and
//!   those older than seven days or beyond 200 deleted: each capture's ref, then the Map entry, then the file named
//!   by the record's checkpoint id).
//!
//! The routes then read it (`listBySession`, `get`) and clear a project from it (`clearProject`).

use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;

use devryan_js_layer::js::{JsObject, JsStr, Key, Value};
use devryan_route_common::fsjs;
use devryan_route_plans::jsv::{self, get};

use crate::git;
use crate::plant::{self, Plant};
use crate::sort;
use crate::thrown::Thrown;

const MAX_READ_BYTES: u64 = 16 * 1024 * 1024;
pub const RETENTION_MS: f64 = 7.0 * 24.0 * 60.0 * 60.0 * 1000.0;
pub const MAX_TURNS_PER_REPOSITORY: usize = 200;
const STATUSES: &[&str] = &["capturing_before", "capturing_after", "complete", "gap"];

/// `SAFE_KEY.test(key)`.
pub fn safe_key(key: &[u16]) -> bool {
    !key.is_empty()
        && key
            .iter()
            .all(|unit| u8::try_from(*unit).is_ok_and(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-')))
}

/// A JavaScript Map from checkpoint ids to records: insertion order, a set of a known key keeps its place.
#[derive(Default)]
pub struct Records {
    entries: Vec<Option<(JsStr, Value)>>,
    index: HashMap<JsStr, usize>,
}

impl Records {
    /// `map.set(key, value)`.
    pub fn set(&mut self, key: JsStr, value: Value) {
        match self.index.get(&key) {
            Some(&at) if !plant::on(Plant::DuplicateIdMovesLast) => self.entries[at] = Some((key, value)),
            Some(&at) => {
                self.entries[at] = None;
                self.index.insert(key.clone(), self.entries.len());
                self.entries.push(Some((key, value)));
            }
            None => {
                self.index.insert(key.clone(), self.entries.len());
                self.entries.push(Some((key, value)));
            }
        }
    }

    /// `map.delete(key)`.
    pub fn delete(&mut self, key: &JsStr) {
        if let Some(at) = self.index.remove(key) {
            self.entries[at] = None;
        }
    }

    /// `map.get(key)`.
    pub fn get(&self, key: &JsStr) -> Option<&Value> {
        self.index.get(key).and_then(|at| self.entries[*at].as_ref()).map(|(_, value)| value)
    }

    /// `[...map.values()]`.
    pub fn values(&self) -> impl Iterator<Item = &Value> {
        self.entries.iter().flatten().map(|(_, value)| value)
    }

    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }
}

/// `asString(value)` is not empty.
fn has_text(value: &Value) -> bool {
    !git::as_string(value).is_empty()
}

/// `validateEvidenceRecord(value)`: its TypeError's message, if any.
pub fn validate_record(value: &Value) -> Result<(), &'static str> {
    if !matches!(value, Value::Object(_)) || !matches!(get(value, "version"), Value::Number(n) if *n == 1.0) {
        return Err("evidence record version is invalid");
    }
    for (field, message) in [
        ("checkpointID", "evidence checkpointID is required"),
        ("directory", "evidence directory is required"),
        ("sessionID", "evidence sessionID is required"),
        ("turnID", "evidence turnID is required"),
    ] {
        if !has_text(get(value, field)) {
            return Err(message);
        }
    }
    let status_ok = match get(value, "status") {
        Value::String(status) => STATUSES.iter().any(|known| jsv::same(status, known)) || plant::on(Plant::StatusUnchecked),
        _ => plant::on(Plant::StatusUnchecked),
    };
    if !status_ok {
        return Err("evidence status is invalid");
    }
    Ok(())
}

/// The record store's `validateEnvelope`: the record, or the thrown error's message.
fn validate_envelope(value: Value) -> Result<Value, &'static str> {
    if !matches!(value, Value::Object(_)) {
        return Err("record envelope must be an object");
    }
    if !matches!(get(&value, "version"), Value::Number(n) if *n == 1.0) {
        return Err("record version must be 1");
    }
    let key = git::as_string(get(&value, "key"));
    if !safe_key(&key) {
        return Err("record key contains unsupported characters");
    }
    let record = get(&value, "record").clone();
    validate_record(&record)?;
    Ok(record)
}

/// `fsPromises.mkdir(dir, { recursive: true, mode })`.
fn mkdir_mode(dir: &str, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().recursive(true).mode(mode).create(dir)
}

/// `fs.open(dir, 'r')` then `handle.sync()`.
fn sync_directory(dir: &str) -> std::io::Result<()> {
    fs::File::open(dir)?.sync_all()
}

/// The ledger's store: the records folder.
pub struct Store {
    pub directory: String,
}

impl Store {
    /// `filePathFor(key)` of a normalized key.
    fn file(&self, key: &str) -> String {
        fsjs::join(&self.directory, &format!("{key}.json"))
    }

    /// `readJsonGuarded(path)`: the validated record, `Ok(None)` when the file is gone or was quarantined.
    fn read(&self, key: &str) -> Result<Option<Value>, String> {
        let path = self.file(key);
        let failure: String = match fs::metadata(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => devryan_route_common::uv::fs_message(&error, "stat", Some(&path)),
            Ok(stat) if !stat.is_file() => "JSON record is not a regular file".to_owned(),
            Ok(stat) if stat.len() > MAX_READ_BYTES => format!("JSON record exceeds {MAX_READ_BYTES} bytes"),
            // fsPromises.readFile, with its texts (an open names the path, a read does not: route-common's fsjs).
            Ok(_) => match fsjs::read_file(&path) {
                Ok(None) => return Ok(None),
                Err((_, message)) => message,
                Ok(Some(bytes)) => match jsv::parse(&bytes) {
                    None => "JSON record does not parse".to_owned(),
                    Some(value) => match validate_envelope(value) {
                        Ok(record) => return Ok(Some(record)),
                        Err(message) => message.to_owned(),
                    },
                },
            },
        };
        if plant::on(Plant::QuarantineSkipped) {
            return Ok(None);
        }
        self.quarantine(key, &path, &failure)?;
        Ok(None)
    }

    /// `quarantineInvalidFile(path)`: moved to `quarantine/<key>.<Date.now()>.<uuid32>.corrupt`, both folders synced.
    fn quarantine(&self, key: &str, path: &str, reason: &str) -> Result<(), String> {
        let quarantine = fsjs::join(&self.directory, "quarantine");
        let uuid = fsjs::random_uuid().replace('-', "");
        let destination = fsjs::join(&quarantine, &format!("{key}.{}.{uuid}.corrupt", fsjs::now_ms() as u64));
        let moved = mkdir_mode(&quarantine, 0o700)
            .map_err(|error| (error.kind(), devryan_route_common::uv::fs_message(&error, "mkdir", Some(&quarantine))))
            .and_then(|()| {
                fs::rename(path, &destination).map_err(|error| {
                    let text = devryan_route_common::uv::fs_message(&error, "rename", Some(path));
                    (error.kind(), format!("{text} -> '{destination}'"))
                })
            })
            .and_then(|()| sync_directory(&quarantine).map_err(|error| (error.kind(), error.to_string())))
            .and_then(|()| sync_directory(&self.directory).map_err(|error| (error.kind(), error.to_string())));
        match moved {
            Ok(()) => {
                eprintln!("[HarnessRecordStore] Quarantined invalid record {{ key: '{key}', quarantinedPath: '{destination}', reason: '{reason}' }}");
                Ok(())
            }
            Err((ErrorKind::NotFound, _)) => Ok(()),
            Err((_, message)) => Err(message),
        }
    }

    /// `deleteRecord(key)`: the key normalized (a TypeError for an unsafe one), the file removed (`rm`, force).
    fn delete(&self, key: &JsStr) -> Result<(), Thrown> {
        let trimmed = git::trim(key.units());
        if !safe_key(trimmed) && !plant::on(Plant::UnsafeKeyIgnored) {
            return Err(Thrown::plain("record key contains unsupported characters"));
        }
        if !safe_key(trimmed) {
            return Ok(());
        }
        let path = self.file(&String::from_utf16_lossy(trimmed));
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => match fs::symlink_metadata(&path) {
                Ok(stat) if stat.is_dir() => Err(Thrown::coded(
                    format!("Path is a directory: rm returned EISDIR (is a directory) {path}"),
                    "ERR_FS_EISDIR",
                )),
                _ => {
                    let name = error.raw_os_error().and_then(devryan_route_common::uv::name_of).unwrap_or("UNKNOWN");
                    Err(Thrown::coded(devryan_route_common::uv::fs_message(&error, "rm", Some(&path)), name))
                }
            },
        }
    }
}

/// The ledger: the store and the records.
pub struct Ledger {
    pub store: Store,
    pub records: Records,
}

/// `JSON.stringify`'s view of a member that is there (`undefined` for one that is not).
fn member(record: &Value, key: &str) -> Value {
    get(record, key).clone()
}

/// A member that is not there.
static UNDEFINED: Value = Value::Undefined;

/// `record.createdAt` as the operand of V8's `left.createdAt - right.createdAt`.
fn created_number(record: &Value) -> f64 {
    let value = get(record, "createdAt");
    if plant::on(Plant::CreatedAtStringsNaN) && matches!(value, Value::String(_)) {
        f64::NAN
    } else {
        jsv::to_number(value)
    }
}

/// A Map key of `projectDirectory || directory`: SameValueZero for primitives, identity for objects.
#[derive(Clone, Debug, PartialEq)]
enum GroupKey {
    Text(JsStr),
    Number(u64),
    Nan,
    Bool(bool),
    Null,
    Object(usize),
}

fn group_key(value: &Value, position: usize) -> GroupKey {
    match value {
        Value::String(text) => GroupKey::Text(text.clone()),
        Value::Number(n) if n.is_nan() => GroupKey::Nan,
        Value::Number(n) => GroupKey::Number(if *n == 0.0 { 0 } else { n.to_bits() }),
        Value::Bool(b) => GroupKey::Bool(*b),
        Value::Null | Value::Undefined => GroupKey::Null,
        Value::Array(_) | Value::Object(_) => GroupKey::Object(position),
    }
}

/// `record.projectDirectory || record.directory`.
fn repository_of(record: &Value) -> &Value {
    let project = get(record, "projectDirectory");
    if jsv::truthy(project) { project } else { get(record, "directory") }
}

impl Ledger {
    /// The store's initialize and load, and the ledger's records (`initialize()`); `Err`: the start fails.
    pub fn load(directory: String) -> Result<Ledger, String> {
        let store = Store { directory };
        mkdir_mode(&store.directory, 0o700).map_err(|error| devryan_route_common::uv::fs_message(&error, "mkdir", Some(&store.directory)))?;
        let listed = fs::read_dir(&store.directory).map_err(|error| devryan_route_common::uv::fs_message(&error, "scandir", Some(&store.directory)))?;
        let mut names: Vec<Vec<u16>> = Vec::new();
        for entry in listed {
            let entry = entry.map_err(|error| error.to_string())?;
            let regular = entry
                .file_type()
                .is_ok_and(|kind| kind.is_file() || (plant::on(Plant::LinkedRecordsRead) && kind.is_symlink()));
            let Some(name) = entry.file_name().to_str().map(|name| name.encode_utf16().collect::<Vec<u16>>()) else {
                continue;
            };
            let json: Vec<u16> = ".json".encode_utf16().collect();
            if regular && name.ends_with(&json) && safe_key(&name[..name.len() - json.len()]) {
                names.push(name);
            }
        }
        names.sort();
        let names = if plant::on(Plant::RecordsByCodeUnits) {
            names
        } else {
            sort::sort_by(names, |left, right| match devryan_route_project_icons::collation::locale_compare(left, right) {
                Some(std::cmp::Ordering::Less) => -1.0,
                Some(std::cmp::Ordering::Greater) => 1.0,
                _ => 0.0,
            })
        };
        let mut records = Records::default();
        for name in names {
            let key = String::from_utf16_lossy(&name[..name.len() - 5]);
            if let Some(record) = store.read(&key)? {
                let id = match get(&record, "checkpointID") {
                    Value::String(id) => id.clone(),
                    _ => JsStr::new(),
                };
                records.set(id, record);
            }
        }
        Ok(Ledger { store, records })
    }

    /// `deleteRecord(record)`: each capture's ref (`deleteRef`, its failure ignored), the Map entry, then the file.
    fn delete_record(&mut self, record: &Value) -> Result<(), Thrown> {
        for phase in ["before", "after"] {
            let reference = get(get(record, phase), "ref");
            if !jsv::truthy(reference) || plant::on(Plant::RefsKept) {
                continue;
            }
            let _ = git::delete_ref(get(record, "directory"), reference);
        }
        let id = match get(record, "checkpointID") {
            Value::String(id) => id.clone(),
            other => other.to_js_string(),
        };
        self.records.delete(&id);
        self.store.delete(&id)
    }

    /// The start's `prune()` at `now`: how many were removed, or the error that stopped it.
    pub fn prune(&mut self, now: f64) -> Result<usize, Thrown> {
        if plant::on(Plant::PruneSkipped) {
            return Ok(0);
        }
        let cutoff = now - RETENTION_MS;
        let mut groups: Vec<(GroupKey, Vec<Value>)> = Vec::new();
        for (position, record) in self.records.values().enumerate() {
            let repository = if plant::on(Plant::GroupedByDirectory) {
                get(record, "directory")
            } else {
                repository_of(record)
            };
            let key = group_key(repository, position);
            match groups.iter_mut().find(|(known, _)| *known == key) {
                Some((_, list)) => list.push(record.clone()),
                None => groups.push((key, vec![record.clone()])),
            }
        }
        let limit = if plant::on(Plant::TurnLimitOffByOne) {
            MAX_TURNS_PER_REPOSITORY + 1
        } else {
            MAX_TURNS_PER_REPOSITORY
        };
        let mut removed = 0;
        for (_, list) in groups {
            let list = sort::sort_by(list, |left, right| created_number(right) - created_number(left));
            for (index, record) in list.iter().enumerate() {
                let created = jsv::to_number(get(record, "createdAt"));
                let young = if plant::on(Plant::RetentionInclusive) {
                    created > cutoff
                } else {
                    created >= cutoff
                };
                if young && index < limit {
                    continue;
                }
                self.delete_record(record)?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// `listBySession({ sessionID, directory, userMessageID })`: the records of the session (and folder and user
    /// message, when given and not empty), by `createdAt`, in their public form.
    pub fn list_by_session(&self, session: &JsStr, directory: Option<&JsStr>, user_message: Option<&JsStr>) -> Vec<Value> {
        self.select_by_session(session, directory, user_message)
            .into_iter()
            .map(public_record)
            .collect()
    }

    /// `JSON.stringify(listBySession(...))`: the same bytes as `jsv::json` of `list_by_session`, written straight
    /// from the records when every public member is a scalar (the general path otherwise).
    pub fn list_by_session_json(&self, session: &JsStr, directory: Option<&JsStr>, user_message: Option<&JsStr>) -> Vec<u8> {
        let sorted = self.select_by_session(session, directory, user_message);
        let fields = public_fields();
        let names: Vec<Vec<u16>> = fields.iter().map(|field| field.encode_utf16().collect()).collect();
        // Each record's public members in `fields` order, read in one pass over its own members.
        let picked: Vec<Vec<&Value>> = sorted
            .iter()
            .map(|record| {
                let mut slots: Vec<&Value> = vec![&UNDEFINED; names.len()];
                if let Value::Object(object) = record {
                    for (key, value) in object.entries() {
                        if let Key::Named(key) = key
                            && let Some(slot) = names.iter().position(|name| name.as_slice() == key.units())
                        {
                            slots[slot] = value;
                        }
                    }
                }
                slots
            })
            .collect();
        let scalar = |value: &&Value| !matches!(value, Value::Array(_) | Value::Object(_));
        if !picked.iter().all(|slots| slots.iter().all(scalar)) {
            return jsv::json(&Value::Array(sorted.into_iter().map(public_record).collect()));
        }
        let mut out = Vec::with_capacity(sorted.len() * 320 + 2);
        out.push(b'[');
        for (index, slots) in picked.into_iter().enumerate() {
            if index > 0 {
                out.push(b',');
            }
            out.push(b'{');
            let mut first = true;
            for (field, value) in fields.iter().zip(slots) {
                if matches!(value, Value::Undefined) {
                    continue;
                }
                if !first {
                    out.push(b',');
                }
                first = false;
                out.push(b'"');
                out.extend_from_slice(field.as_bytes());
                out.extend_from_slice(b"\":");
                write_scalar(&mut out, value);
            }
            out.push(b'}');
        }
        out.push(b']');
        out
    }

    /// The records `listBySession` answers, sorted by `createdAt`.
    fn select_by_session(&self, session: &JsStr, directory: Option<&JsStr>, user_message: Option<&JsStr>) -> Vec<&Value> {
        let matches = |value: &Value, wanted: Option<&JsStr>| match wanted {
            None => true,
            Some(wanted) if wanted.is_empty() => true,
            Some(wanted) => matches!(value, Value::String(text) if text == wanted),
        };
        let selected: Vec<&Value> = self
            .records
            .values()
            .filter(|record| {
                (session.is_empty() || matches!(get(record, "sessionID"), Value::String(text) if text == session))
                    && matches(get(record, "directory"), directory)
                    && (plant::on(Plant::UserMessageIgnored) || matches(get(record, "userMessageID"), user_message))
            })
            .collect();
        // The comparator reads nothing but `createdAt` and has no effect, so each record's number is read once.
        let keyed: Vec<(f64, &Value)> = selected.into_iter().map(|record| (created_number(record), record)).collect();
        sort::sort_by(keyed, |left, right| left.0 - right.0)
            .into_iter()
            .map(|(_, record)| record)
            .collect()
    }

    /// `clearProject(projectDirectory)`: every record whose `projectDirectory || directory` is that folder, deleted
    /// in order; how many.
    pub fn clear_project(&mut self, project: &[u16]) -> Result<usize, Thrown> {
        let targets: Vec<Value> = self
            .records
            .values()
            .filter(|record| {
                let repository = if plant::on(Plant::ClearByDirectory) {
                    get(record, "directory")
                } else {
                    repository_of(record)
                };
                matches!(repository, Value::String(text) if text.units() == project)
            })
            .cloned()
            .collect();
        for record in &targets {
            self.delete_record(record)?;
        }
        Ok(targets.len())
    }
}

/// The members `toPublicRecord` copies, in order.
fn public_fields() -> Vec<&'static str> {
    let mut fields = vec![
        "checkpointID",
        "directory",
        "sessionID",
        "turnID",
        "userMessageID",
        "status",
        "contended",
        "gapReason",
        "createdAt",
        "updatedAt",
    ];
    if plant::on(Plant::PublicProjectDirectory) {
        fields.insert(2, "projectDirectory");
    }
    fields
}

/// `JSON.stringify` of a value that is neither an array nor an object.
fn write_scalar(out: &mut Vec<u8>, value: &Value) {
    match value {
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(number) if number.is_finite() => {
            let mut text = String::new();
            devryan_js_layer::js::write_number(&mut text, *number);
            out.extend_from_slice(text.as_bytes());
        }
        Value::String(text) => devryan_js_layer::js::write_json_string(out, text.units()),
        _ => out.extend_from_slice(b"null"),
    }
}

/// `toPublicRecord(record)`.
pub fn public_record(record: &Value) -> Value {
    let mut out = JsObject::new();
    for field in public_fields() {
        let value = member(record, field);
        if !matches!(value, Value::Undefined) {
            out.set(field, value);
        }
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert!(safe_key(&"ev_one.x:y-z".encode_utf16().collect::<Vec<u16>>()));
        assert!(!safe_key(&"a b".encode_utf16().collect::<Vec<u16>>()));
        assert!(!safe_key(&[]));
    }

    #[test]
    fn map_order() {
        let mut map = Records::default();
        map.set(JsStr::from("a"), Value::Number(1.0));
        map.set(JsStr::from("b"), Value::Number(2.0));
        map.set(JsStr::from("a"), Value::Number(3.0));
        let values: Vec<f64> = map.values().map(jsv::to_number).collect();
        assert_eq!(values, [3.0, 2.0]);
        map.delete(&JsStr::from("a"));
        assert_eq!(map.len(), 1);
    }

    /// The turns answer written straight from the records is `JSON.stringify` of the public records.
    #[test]
    fn turns_json_matches_stringify() {
        let parse = |text: &str| jsv::parse(text.as_bytes()).expect("a test record");
        let mut ledger = Ledger {
            store: Store { directory: String::new() },
            records: Records::default(),
        };
        let records = [
            r#"{"checkpointID":"ev_a","directory":"/r","sessionID":"s","turnID":"t\u0001\"\\é\ud800","status":"complete","contended":false,"gapReason":null,"createdAt":3,"updatedAt":1e21,"extra":[1]}"#,
            r#"{"checkpointID":"ev_b","directory":"/r","sessionID":"s","userMessageID":"m","createdAt":-0.5,"updatedAt":0.1}"#,
            r#"{"checkpointID":"ev_c","directory":"/r","sessionID":"s","createdAt":"2","contended":true}"#,
            r#"{"checkpointID":"ev_d","directory":"/other","sessionID":"s","createdAt":1}"#,
            r#"{"checkpointID":"ev_e","directory":"/r","sessionID":"x","createdAt":1}"#,
        ];
        for (index, text) in records.iter().enumerate() {
            ledger.records.set(JsStr::from(format!("k{index}").as_str()), parse(text));
        }
        let session = JsStr::from("s");
        let folder = JsStr::from("/r");
        for directory in [None, Some(&folder)] {
            let expected = jsv::json(&Value::Array(ledger.list_by_session(&session, directory, None)));
            assert_eq!(ledger.list_by_session_json(&session, directory, None), expected);
        }
        let mut nan = parse(r#"{"checkpointID":"ev_n","sessionID":"s","createdAt":0}"#);
        if let Value::Object(object) = &mut nan {
            object.set("updatedAt", Value::Number(f64::NAN));
            object.set("status", Value::Undefined);
        }
        ledger.records.set(JsStr::from("kn"), nan);
        let expected = jsv::json(&Value::Array(ledger.list_by_session(&session, None, None)));
        assert_eq!(ledger.list_by_session_json(&session, None, None), expected);
        ledger.records.set(
            JsStr::from("ko"),
            parse(r#"{"checkpointID":"ev_o","sessionID":"s","gapReason":{"a":[1,"b"]},"createdAt":9}"#),
        );
        let expected = jsv::json(&Value::Array(ledger.list_by_session(&session, None, None)));
        assert_eq!(ledger.list_by_session_json(&session, None, None), expected);
        assert!(String::from_utf8(expected).unwrap().contains(r#""gapReason":{"a":[1,"b"]}"#));
    }
}
