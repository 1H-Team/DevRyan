//! harness-runtime's atomic-file.js as the project config's write takes it: `writeFileAtomic(path, text, { mode:
//! 0o600 })` (the folder made with mode 0700, the day-old temporaries of the file removed, a `<file>.tmp-<pid>-<ms>-
//! <uuid32>` written with `wx` and mode 0600, synced, renamed over the file, chmod 0600, the folder synced) and
//! `withCrossProcessFileLock(lockPath, callback)` (the folder made with mode 0700; the owner `{ ownerToken, pid,
//! createdAt }` written to `<lock>.tmp-<pid>-<uuid>` and linked to the lock; a lock that exists is taken over when its
//! owner's process is gone (`process.kill(pid, 0)`) or, unreadable, when it is 30 s old, else waited for every 25 ms
//! up to 5 s (`LOCK_TIMEOUT`); the lock removed after the callback if it is still this owner's).
//!
//! Errors are Node's (`uvException` texts with the error's code).

use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::time::Duration;

use devryan_js_layer::js::{JsObject, JsStr, Value};
use devryan_route_common::{fsjs, uv};

use crate::plant::{self, Plant};
use crate::thrown::Thrown;

const LOCK_TIMEOUT_MS: f64 = 5_000.0;
const LOCK_RETRY_MS: f64 = 25.0;
const MALFORMED_LOCK_STALE_MS: f64 = 30_000.0;

/// A failed system call as Node throws it: the `uvException` text and the error's code.
pub fn io_error(error: &std::io::Error, syscall: &str, path: &str) -> Thrown {
    let code = error.raw_os_error().and_then(uv::name_of).unwrap_or("UNKNOWN");
    Thrown::coded(uv::fs_message(error, syscall, Some(path)), code)
}

/// `fsPromises.mkdir(dir, { recursive: true, mode })`.
pub fn mkdir(dir: &str, mode: u32) -> Result<(), Thrown> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(mode)
        .create(dir)
        .map_err(|error| io_error(&error, "mkdir", dir))
}

/// `fs.open(dir, 'r')` and `handle.sync()`.
fn sync_directory(dir: &str) -> Result<(), Thrown> {
    let handle = fs::File::open(dir).map_err(|error| io_error(&error, "open", dir))?;
    handle.sync_all().map_err(|error| io_error(&error, "fsync", dir))
}

/// `writeFileAtomic(path, bytes, { mode })`.
pub fn write_atomic(path: &str, bytes: &[u8], mode: u32) -> Result<(), Thrown> {
    let directory = fsjs::dirname(path);
    mkdir(directory, 0o700)?;
    fsjs::cleanup_stale_atomic_files(path, fsjs::STALE_TMP_AGE_MS, fsjs::now_ms).map_err(Thrown::plain)?;
    let uuid = fsjs::random_uuid().replace('-', "");
    let temporary = format!("{path}.tmp-{}-{}-{uuid}", std::process::id(), fsjs::now_ms() as u64);
    let written = (|| {
        let mut handle = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temporary)
            .map_err(|error| io_error(&error, "open", &temporary))?;
        handle.write_all(bytes).map_err(|error| io_error(&error, "write", &temporary))?;
        handle.sync_all().map_err(|error| io_error(&error, "fsync", &temporary))?;
        drop(handle);
        fs::rename(&temporary, path).map_err(|error| {
            let mut thrown = io_error(&error, "rename", &temporary);
            thrown.message = JsStr::from(format!("{} -> '{path}'", thrown.message));
            thrown
        })?;
        let mode = if plant::on(Plant::ConfigModeLoose) { 0o644 } else { mode };
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|error| io_error(&error, "chmod", path))?;
        sync_directory(directory)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

/// `isProcessAlive(pid)`: `process.kill(pid, 0)` succeeds or fails with EPERM. Node refuses (throws before any
/// signal) a pid that is not a 32-bit integer: not alive.
fn process_alive(pid: f64) -> bool {
    if pid != f64::from(pid as i32) || plant::on(Plant::LockOwnerAlwaysAlive) {
        return plant::on(Plant::LockOwnerAlwaysAlive);
    }
    let pid = pid as i32;
    // SAFETY: signal 0 checks that the process exists without signalling it.
    let status = unsafe { libc::kill(pid, 0) };
    status == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// `parseLockOwner(raw)`: the owner's token and pid.
fn lock_owner(raw: &[u8]) -> Option<(JsStr, f64)> {
    let parsed = devryan_route_plans::jsv::parse(raw)?;
    let Value::Object(_) = &parsed else {
        return None;
    };
    let get = devryan_route_plans::jsv::get;
    let token = match get(&parsed, "ownerToken") {
        Value::String(token) if !token.is_empty() => token.clone(),
        _ => return None,
    };
    let pid = match get(&parsed, "pid") {
        Value::Number(pid) if pid.is_finite() && pid.trunc() == *pid && *pid > 0.0 => *pid,
        _ => return None,
    };
    match get(&parsed, "createdAt") {
        Value::Number(at) if at.is_finite() && *at >= 0.0 => {}
        _ => return None,
    }
    Some((token, pid))
}

/// `removeObservedLock(lockPath, observedRaw, observedOwnerToken)`.
fn remove_observed(lock: &str, observed: &[u8], token: Option<&JsStr>) -> Result<bool, Thrown> {
    let latest = match fs::read(lock) {
        Ok(latest) => latest,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(io_error(&error, "open", lock)),
    };
    let matches = match token {
        Some(token) => lock_owner(&latest).is_some_and(|(latest, _)| latest == *token),
        None => latest == observed,
    };
    if !matches {
        return Ok(false);
    }
    match fs::remove_file(lock) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(true),
        Err(error) => Err(io_error(&error, "unlink", lock)),
    }
}

/// `publishLock(lockPath, owner)`: `Ok(false)` when the lock exists (EEXIST).
fn publish(lock: &str, raw: &[u8]) -> Result<bool, Thrown> {
    let temporary = format!("{lock}.tmp-{}-{}", std::process::id(), fsjs::random_uuid());
    let published = (|| {
        let mut handle = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
            .map_err(|error| io_error(&error, "open", &temporary))?;
        handle.write_all(raw).map_err(|error| io_error(&error, "write", &temporary))?;
        handle.sync_all().map_err(|error| io_error(&error, "fsync", &temporary))?;
        drop(handle);
        match fs::hard_link(&temporary, lock) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(false),
            Err(error) => {
                let mut thrown = io_error(&error, "link", &temporary);
                thrown.message = JsStr::from(format!("{} -> '{lock}'", thrown.message));
                Err(thrown)
            }
        }
    })();
    let _ = fs::remove_file(&temporary);
    published
}

/// `withCrossProcessFileLock(lockPath, callback)`.
pub fn with_lock<T>(lock: &str, callback: impl FnOnce() -> Result<T, Thrown>) -> Result<T, Thrown> {
    let started = fsjs::now_ms();
    let token = JsStr::from(fsjs::random_uuid().replace('-', ""));
    let mut owner = JsObject::new();
    owner.set("ownerToken", Value::String(token.clone()));
    owner.set("pid", Value::Number(f64::from(std::process::id())));
    owner.set("createdAt", Value::Number(started));
    let mut raw = devryan_route_plans::jsv::json(&Value::Object(owner));
    raw.push(b'\n');
    mkdir(fsjs::dirname(lock), 0o700)?;
    loop {
        if publish(lock, &raw)? {
            break;
        }
        let observed = match fs::read(lock) {
            Ok(observed) => observed,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(io_error(&error, "open", lock)),
        };
        match lock_owner(&observed) {
            Some((owner, pid)) => {
                if !process_alive(pid) {
                    remove_observed(lock, &observed, Some(&owner))?;
                    continue;
                }
            }
            None => {
                let stat = match fs::metadata(lock) {
                    Ok(stat) => stat,
                    Err(error) if error.kind() == ErrorKind::NotFound => continue,
                    Err(error) => return Err(io_error(&error, "stat", lock)),
                };
                use std::os::unix::fs::MetadataExt;
                let mtime = stat.mtime() as f64 * 1000.0 + stat.mtime_nsec() as f64 / 1_000_000.0;
                if fsjs::now_ms() - mtime >= MALFORMED_LOCK_STALE_MS {
                    remove_observed(lock, &observed, None)?;
                    continue;
                }
            }
        }
        let elapsed = fsjs::now_ms() - started;
        if elapsed >= LOCK_TIMEOUT_MS {
            return Err(Thrown::coded("Timed out acquiring cross-process file lock", "LOCK_TIMEOUT"));
        }
        let wait = LOCK_RETRY_MS.min((LOCK_TIMEOUT_MS - elapsed).max(1.0));
        std::thread::sleep(Duration::from_secs_f64(wait / 1000.0));
    }
    let result = callback();
    if !plant::on(Plant::LockLeftBehind) {
        // A failure of the removal (in `finally`) replaces the callback's outcome.
        remove_observed(lock, &raw, Some(&token))?;
    }
    result
}
