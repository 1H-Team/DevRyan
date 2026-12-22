//! The candidate's side of the installed Electron app's macOS update (`devryan.desktop-update/1`), from spike S5
//! (`refactor/2026-11-native-spike`, `crates/client/src/update.rs`). It mirrors `beginStartup`, `acceptStartup`,
//! `refuseStartup`, `recordCandidateStopped` and `finalizeCompleted` of `packages/electron/desktop-updater-macos.mjs`
//! and the lock and atomic write of `packages/harness-runtime/lib/atomic-file.js`, byte for byte where the other side
//! reads the bytes. New here: the account's home, the completed update's clean-up, and no scratch guard (see main.rs).
//!
//! Not here: carrying on for a helper that died (`launchPrepared({ recovery: true })`).

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

const PROTOCOL: &str = "devryan.desktop-update/1";
const LOCK_TIMEOUT: Duration = Duration::from_millis(5_000); // DEFAULT_LOCK_TIMEOUT_MS
const LOCK_RETRY: Duration = Duration::from_millis(25); // DEFAULT_LOCK_RETRY_MS
const MALFORMED_LOCK_STALE: Duration = Duration::from_millis(30_000);
const STALE_TMP_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_INTENT_BYTES: u64 = 16 * 1024; // readUpdateIntent

#[derive(Debug)]
pub struct Fail(pub String);
impl<E: std::fmt::Display> From<E> for Fail {
    fn from(e: E) -> Self {
        Fail(e.to_string())
    }
}
fn fail<T>(code: &str) -> Result<T, Fail> {
    Err(Fail(code.to_string()))
}

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

/// 32 lowercase hex characters, like `crypto.randomUUID().replaceAll('-', '')`.
fn random_hex() -> Result<String, Fail> {
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn sync_directory(dir: &Path) -> Result<(), Fail> {
    File::open(dir)?.sync_all()?;
    Ok(())
}

/// EPERM means the process exists but is someone else's.
fn alive(pid: i32) -> bool {
    // SAFETY: kill(2) takes plain integers; signal 0 only checks.
    unsafe { libc::kill(pid, 0) == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) }
}

/// `ps -p <pid> -o lstart=` trimmed, exactly as `processStart` in
/// desktop-update-install.mjs:18 computes it (the protocol compares strings).
pub fn process_start(pid: i64) -> Option<String> {
    let out = Command::new("/bin/ps").args(["-p", &pid.to_string(), "-o", "lstart="]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

// ---------------------------------------------------------------------------
// atomic-file.js: writeFileAtomic
// ---------------------------------------------------------------------------

fn cleanup_stale_atomic_files(file: &Path) -> Result<(), Fail> {
    let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else { return Ok(()) };
    let prefix = format!("{}.tmp-", name.to_string_lossy());
    let Ok(entries) = fs::read_dir(dir) else { return Ok(()) };
    for entry in entries.flatten() {
        let ok = entry.file_type().map(|t| t.is_file()).unwrap_or(false);
        if !ok || !entry.file_name().to_string_lossy().starts_with(&prefix) { continue; }
        if let Ok(meta) = entry.metadata() {
            let age = meta.modified().ok().and_then(|m| SystemTime::now().duration_since(m).ok());
            if age.is_some_and(|a| a >= STALE_TMP_AGE) { let _ = fs::remove_file(entry.path()); }
        }
    }
    Ok(())
}

/// `writeFileAtomic(file, data)` with its defaults: parent 0700, temporary
/// `<file>.tmp-<pid>-<ms>-<hex>` opened `wx` 0600, fsync, rename, chmod 0600,
/// directory fsync.
pub fn write_file_atomic(file: &Path, data: &[u8]) -> Result<(), Fail> {
    let dir = file.parent().ok_or_else(|| Fail("no parent".into()))?;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    cleanup_stale_atomic_files(file)?;
    let tmp = PathBuf::from(format!("{}.tmp-{}-{}-{}", file.display(), std::process::id(), now_ms(), random_hex()?));
    let result = (|| -> Result<(), Fail> {
        let mut handle = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        handle.write_all(data)?;
        handle.sync_all()?;
        drop(handle);
        fs::rename(&tmp, file)?;
        fs::set_permissions(file, fs::Permissions::from_mode(0o600))?;
        sync_directory(dir)
    })();
    if result.is_err() { let _ = fs::remove_file(&tmp); }
    result
}

// ---------------------------------------------------------------------------
// atomic-file.js: withCrossProcessFileLock (POSIX branch)
// ---------------------------------------------------------------------------

struct LockOwner { token: String, pid: i64 }

fn parse_lock_owner(raw: &str) -> Option<LockOwner> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let token = v.get("ownerToken")?.as_str().filter(|s| !s.is_empty())?.to_string();
    let pid = v.get("pid")?.as_i64().filter(|p| *p > 0)?;
    let created = v.get("createdAt")?.as_f64()?;
    if !created.is_finite() || created < 0.0 { return None; }
    Some(LockOwner { token, pid })
}

/// removeObservedLock: unlink only if the lock still holds what was observed.
fn remove_observed_lock(lock: &Path, observed_raw: &str, observed_token: Option<&str>) -> Result<bool, Fail> {
    let latest = match fs::read_to_string(lock) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e.into()),
    };
    let matches = match observed_token {
        Some(token) => parse_lock_owner(&latest).is_some_and(|o| o.token == token),
        None => latest == observed_raw,
    };
    if !matches { return Ok(false); }
    match fs::remove_file(lock) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
    }
}

/// publishLock: write the owner record to a private temporary and hard-link
/// it to the lock name (link(2) fails with EEXIST while another owner holds it).
fn publish_lock(lock: &Path, raw: &str) -> std::io::Result<()> {
    let tmp = PathBuf::from(format!("{}.tmp-{}-{}", lock.display(), std::process::id(),
        random_hex().map_err(|e| std::io::Error::other(e.0))?));
    let result = (|| {
        let mut handle = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        handle.write_all(raw.as_bytes())?;
        handle.sync_all()?;
        drop(handle);
        fs::hard_link(&tmp, lock)
    })();
    let _ = fs::remove_file(&tmp);
    result
}

pub fn with_cross_process_file_lock<T>(lock: &Path, f: impl FnOnce() -> Result<T, Fail>) -> Result<T, Fail> {
    let token = random_hex()?;
    let started = Instant::now();
    // Same key order as JSON.stringify({ ownerToken, pid, createdAt }) + '\n'.
    let raw = format!("{{\"ownerToken\":\"{token}\",\"pid\":{},\"createdAt\":{}}}\n", std::process::id(), now_ms());
    let dir = lock.parent().ok_or_else(|| Fail("no parent".into()))?;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    loop {
        match publish_lock(lock, &raw) {
            Ok(()) => break,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        let observed = match fs::read_to_string(lock) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        match parse_lock_owner(&observed) {
            Some(owner) => {
                if !alive(owner.pid as i32) {
                    remove_observed_lock(lock, &observed, Some(&owner.token))?;
                    continue;
                }
            }
            None => {
                let age = fs::metadata(lock).ok().and_then(|m| m.modified().ok())
                    .and_then(|m| SystemTime::now().duration_since(m).ok());
                if age.is_some_and(|a| a >= MALFORMED_LOCK_STALE) {
                    remove_observed_lock(lock, &observed, None)?;
                    continue;
                }
            }
        }
        if started.elapsed() >= LOCK_TIMEOUT { return fail("LOCK_TIMEOUT"); }
        std::thread::sleep(LOCK_RETRY.min(LOCK_TIMEOUT.saturating_sub(started.elapsed())).max(Duration::from_millis(1)));
    }
    let result = f();
    let released = remove_observed_lock(lock, &raw, Some(&token));
    match (result, released) {
        (Ok(v), Ok(_)) => Ok(v),
        (Err(e), _) => Err(e),
        (Ok(_), Err(e)) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// The intent file
// ---------------------------------------------------------------------------

/// The ownership and shape checks of readUpdateIntent that this side relies
/// on (desktop-update-install.mjs:25-36): O_NOFOLLOW, a regular private file
/// with one link, owned by us, at most 16 KiB, unchanged while read.
pub fn read_intent(path: &Path) -> Result<Map<String, Value>, Fail> {
    let mut handle = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let before = handle.metadata()?;
    // SAFETY: getuid(2) has no arguments and cannot fail.
    let uid = unsafe { libc::getuid() };
    if !before.is_file() || before.nlink() != 1 || before.mode() & 0o077 != 0 || before.uid() != uid
        || before.len() > MAX_INTENT_BYTES || fs::canonicalize(path)? != path { return fail("update_intent_invalid"); }
    let mut text = String::new();
    handle.read_to_string(&mut text)?;
    let after = handle.metadata()?;
    let named = fs::symlink_metadata(path)?;
    if after.len() != before.len() || after.mtime_nsec() != before.mtime_nsec() || after.ctime_nsec() != before.ctime_nsec()
        || named.dev() != before.dev() || named.ino() != before.ino() { return fail("update_intent_changed"); }
    let Value::Object(intent) = serde_json::from_str::<Value>(&text)? else { return fail("update_intent_invalid") };
    if intent.get("protocol").and_then(Value::as_str) != Some(PROTOCOL) { return fail("update_intent_invalid"); }
    Ok(intent)
}

fn s<'a>(m: &'a Map<String, Value>, k: &str) -> Option<&'a str> { m.get(k).and_then(Value::as_str) }
fn i(m: &Map<String, Value>, k: &str) -> Option<i64> { m.get(k).and_then(Value::as_i64) }

/// mutateUpdateIntent: under `<intent>.lock`, re-read, require the nonce and
/// one of the allowed phases, merge the patch (a JSON `null` removes a key,
/// as `undefined` does through JSON.stringify), write atomically.
pub fn mutate_intent(path: &Path, nonce: &str, allowed: &[&str], patch: Value) -> Result<Map<String, Value>, Fail> {
    let lock = PathBuf::from(format!("{}.lock", path.display()));
    with_cross_process_file_lock(&lock, || {
        let mut intent = read_intent(path)?;
        if s(&intent, "nonce") != Some(nonce) || !allowed.contains(&s(&intent, "phase").unwrap_or("")) {
            return fail("update_intent_changed");
        }
        if let Value::Object(fields) = patch {
            for (k, v) in fields {
                if v.is_null() { intent.remove(&k); } else { intent.insert(k, v); }
            }
        }
        let mut bytes = serde_json::to_vec(&Value::Object(intent.clone()))?;
        bytes.push(b'\n');
        write_file_atomic(path, &bytes)?;
        Ok(intent)
    })
}

// ---------------------------------------------------------------------------
// Where things are
// ---------------------------------------------------------------------------

/// The account's home as the directory service knows it, which is where Electron's appData comes from; `$HOME` may
/// say something else.
fn account_home() -> Result<PathBuf, Fail> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: called before any thread exists; the record is copied before anything else can overwrite it.
    let dir = unsafe {
        let record = libc::getpwuid(libc::getuid());
        if record.is_null() || (*record).pw_dir.is_null() { return fail("account_home_unknown"); }
        std::ffi::CStr::from_ptr((*record).pw_dir).to_owned()
    };
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(dir.as_bytes())))
}

/// The Electron app's userData, chosen as early-startup.mjs:19-46 does.
pub fn electron_user_data() -> Result<PathBuf, Fail> {
    for key in ["DEVRYAN_ELECTRON_USER_DATA_DIR", "OPENCHAMBER_ELECTRON_USER_DATA_DIR"] {
        if let Ok(v) = std::env::var(key) {
            let p = PathBuf::from(&v);
            if !p.is_absolute() || v.chars().any(|c| (c as u32) < 0x20) { return fail("user_data_invalid"); }
            return Ok(p);
        }
    }
    Ok(user_data_in(&account_home()?.join("Library/Application Support")))
}

pub fn user_data_in(app_data: &Path) -> PathBuf {
    let legacy = app_data.join("@openchamber/electron");
    if fs::symlink_metadata(&legacy).is_ok_and(|m| m.is_dir()) { legacy } else { app_data.join("@devryan/electron") }
}

pub fn own_version(bundle: &Path) -> Result<String, Fail> {
    let out = Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleShortVersionString", "raw", "-o", "-"])
        .arg(bundle.join("Contents/Info.plist")).output()?;
    if !out.status.success() { return fail("bundle_version_unreadable"); }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

// ---------------------------------------------------------------------------
// The candidate's startup protocol
// ---------------------------------------------------------------------------

pub struct Startup { pub intent_path: PathBuf, pub nonce: String }

/// beginStartup(nonce) for the case the protocol is designed around: the
/// helper is alive and waiting, the intent is `launching`, and this process is
/// the swapped-in candidate. The recovery branches (dead helper: relaunch the
/// old installer from the old app's executable) are not reproduced; they are
/// refused here.
pub fn begin_startup(user_data: &Path, bundle: &Path, nonce: &str, log: &mut dyn FnMut(String)) -> Result<Option<Startup>, Fail> {
    let intent_path = user_data.join("updates/install-intent.json");
    let version = own_version(bundle)?;
    log(format!("own bundle {} version {version}", bundle.display()));
    let startup_lock = PathBuf::from(format!("{}.startup.lock", intent_path.display()));
    with_cross_process_file_lock(&startup_lock, || {
        let intent = match read_intent(&intent_path) {
            Ok(v) => v,
            Err(e) if e.0.contains("No such file") => return Ok(None),
            Err(e) => return Err(e),
        };
        let phase = s(&intent, "phase").unwrap_or("");
        log(format!("intent phase {phase}"));
        if ["complete", "rolled-back", "aborted"].contains(&phase) { return Ok(None); }
        let helper_alive = match (i(&intent, "helperPID"), s(&intent, "helperStart")) {
            (Some(pid), Some(start)) => process_start(pid).as_deref() == Some(start),
            _ => false,
        };
        if !helper_alive { return fail("update_helper_not_running"); }
        if phase != "launching" || s(&intent, "nonce") != Some(nonce) || s(&intent, "version") != Some(version.as_str())
            || s(&intent, "target").map(PathBuf::from).as_deref() != Some(bundle) {
            return fail("update_installation_pending");
        }
        if let (Some(pid), Some(start)) = (i(&intent, "candidatePID"), s(&intent, "candidateStart")) {
            if pid != std::process::id() as i64 && process_start(pid).as_deref() == Some(start) { return fail("update_installation_pending"); }
        }
        // The swapped-in bundle must be the one the helper sealed.
        let meta = fs::symlink_metadata(bundle)?;
        let identity = intent.get("candidateIdentity").cloned().unwrap_or(Value::Null);
        if identity.get("dev").and_then(Value::as_u64) != Some(meta.dev())
            || identity.get("ino").and_then(Value::as_u64) != Some(meta.ino()) { return fail("update_installation_changed"); }
        let me = std::process::id() as i64;
        let start = process_start(me).ok_or_else(|| Fail("update_owner_identity_unavailable".into()))?;
        mutate_intent(&intent_path, nonce, &["launching"],
            json!({ "candidatePID": me, "candidateStart": start, "candidateStopped": false }))?;
        log(format!("recorded candidatePID {me}"));
        Ok(Some(Startup { intent_path: intent_path.clone(), nonce: nonce.to_string() }))
    })
}

impl Startup {
    pub fn phase(&self) -> Option<String> {
        read_intent(&self.intent_path).ok().and_then(|m| s(&m, "phase").map(str::to_string))
    }
    /// acceptStartup: `launching` -> `accepted` (desktop-updater-macos.mjs:228-235).
    pub fn accept(&self) -> Result<(), Fail> {
        mutate_intent(&self.intent_path, &self.nonce, &["launching"], json!({ "phase": "accepted" })).map(|_| ())
    }
    /// refuseStartup: `launching` -> `rollback-requested` with the product's code.
    pub fn refuse(&self) -> Result<(), Fail> {
        mutate_intent(&self.intent_path, &self.nonce, &["launching", "rollback-requested"],
            json!({ "phase": "rollback-requested", "errorCode": "update_candidate_startup_failed" })).map(|_| ())
    }
    /// recordCandidateStopped(true), written after the candidate's own owners
    /// stopped and immediately before it exits.
    pub fn record_stopped(&self) -> Result<(), Fail> {
        mutate_intent(&self.intent_path, &self.nonce, &["rollback-requested"], json!({ "candidateStopped": true })).map(|_| ())
    }
}

/// finalizeCompleted, on the start after the update: keep a receipt, move the installer's folder (it holds the whole
/// old app) to the Trash and remove the intent. While the intent stays, the old app refuses to start if it is
/// installed again, so this must not wait for a window.
pub fn finalize(user_data: &Path, bundle: &Path, trash: &Path) -> Result<Option<String>, Fail> {
    let updates = user_data.join("updates");
    let intent_path = updates.join("install-intent.json");
    let intent = match read_intent(&intent_path) {
        Ok(v) => v,
        Err(e) if e.0.contains("No such file") => return Ok(None),
        Err(e) => return Err(e),
    };
    let phase = s(&intent, "phase").unwrap_or("").to_string();
    if phase != "complete" { return Ok(Some(phase)); }
    let meta = fs::symlink_metadata(bundle)?;
    let identity = intent.get("candidateIdentity").cloned().unwrap_or(Value::Null);
    if s(&intent, "target").map(Path::new) != Some(bundle) || s(&intent, "version") != Some(own_version(bundle)?.as_str())
        || identity.get("dev").and_then(Value::as_u64) != Some(meta.dev()) || identity.get("ino").and_then(Value::as_u64) != Some(meta.ino()) {
        return fail("update_installation_changed");
    }
    let nonce = s(&intent, "nonce").filter(|n| n.len() == 36 && n.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'));
    let Some(nonce) = nonce else { return fail("update_intent_invalid") };
    let name = format!(".DevRyan-update-{nonce}");
    let stage = bundle.parent().ok_or_else(|| Fail("bundle_unknown".into()))?.join(&name);
    if s(&intent, "stage").map(Path::new) != Some(stage.as_path()) { return fail("update_intent_invalid"); }
    let mut receipt = serde_json::to_vec(&Value::Object(intent.clone()))?;
    receipt.push(b'\n');
    write_file_atomic(&updates.join(format!("install-{nonce}.json")), &receipt)?;
    if fs::symlink_metadata(&stage).is_ok() {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(trash)?;
        fs::rename(&stage, trash.join(name.trim_start_matches('.')))?;
    }
    fs::remove_file(&intent_path)?;
    Ok(Some("finalized".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Scratch {
            let dir = fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("e3x-unit-{}", random_hex().unwrap()));
            fs::create_dir_all(dir.join("data/updates")).unwrap();
            fs::create_dir_all(dir.join("Applications/DevRyan.app/Contents")).unwrap();
            fs::write(dir.join("Applications/DevRyan.app/Contents/Info.plist"), "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key><string>2.99.0</string></dict></plist>").unwrap();
            Scratch(dir)
        }
        fn data(&self) -> PathBuf { self.0.join("data") }
        fn bundle(&self) -> PathBuf { self.0.join("Applications/DevRyan.app") }
        fn intent(&self) -> PathBuf { self.0.join("data/updates/install-intent.json") }
        /// An intent as the installer leaves it at `phase`; this process stands in for the helper.
        fn write(&self, phase: &str) {
            let (meta, me) = (fs::metadata(self.bundle()).unwrap(), std::process::id() as i64);
            let value = json!({ "protocol": PROTOCOL, "nonce": NONCE, "phase": phase, "target": self.bundle(), "version": "2.99.0",
                "stage": self.0.join(format!("Applications/.DevRyan-update-{NONCE}")), "candidateIdentity": { "dev": meta.dev(), "ino": meta.ino() },
                "helperPID": me, "helperStart": process_start(me), "kept": { "by": "the other side" } });
            write_file_atomic(&self.intent(), format!("{value}\n").as_bytes()).unwrap();
        }
        fn begin(&self, nonce: &str) -> Result<Option<Startup>, Fail> { begin_startup(&self.data(), &self.bundle(), nonce, &mut |_| ()) }
    }
    impl Drop for Scratch { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
    const NONCE: &str = "0b2d9a52-3a55-4a5c-9e0a-0f6f1c1f2a3b";
    fn code<T>(r: Result<T, Fail>) -> String { r.err().map(|e| e.0).unwrap_or_default() }

    #[test]
    fn a_launched_candidate_records_itself_and_accepts() {
        let s = Scratch::new();
        s.write("launching");
        let startup = s.begin(NONCE).unwrap().unwrap();
        let recorded = read_intent(&s.intent()).unwrap();
        assert_eq!(recorded["candidatePID"], json!(std::process::id()));
        assert_eq!(recorded["candidateStopped"], json!(false));
        assert_eq!(recorded["kept"], json!({ "by": "the other side" }));
        startup.accept().unwrap();
        assert_eq!(startup.phase().as_deref(), Some("accepted"));
        assert_eq!(code(startup.accept()), "update_intent_changed");
        assert_eq!(fs::metadata(s.intent()).unwrap().mode() & 0o777, 0o600);
        assert_eq!(fs::read_dir(s.data().join("updates")).unwrap().count(), 1, "no lock or temporary file is left");
    }

    #[test]
    fn a_refusal_asks_for_the_rollback_and_then_says_it_stopped() {
        let s = Scratch::new();
        s.write("launching");
        let startup = s.begin(NONCE).unwrap().unwrap();
        assert_eq!(code(startup.record_stopped()), "update_intent_changed");
        startup.refuse().unwrap();
        startup.record_stopped().unwrap();
        let end = read_intent(&s.intent()).unwrap();
        assert_eq!((&end["phase"], &end["candidateStopped"], &end["errorCode"]), (&json!("rollback-requested"), &json!(true), &json!("update_candidate_startup_failed")));
    }

    #[test]
    fn a_start_that_is_not_this_update_is_refused() {
        let s = Scratch::new();
        assert!(s.begin(NONCE).unwrap().is_none(), "no update");
        s.write("launching");
        assert_eq!(code(s.begin("another")), "update_installation_pending");
        s.write("swapping");
        assert_eq!(code(s.begin(NONCE)), "update_installation_pending");
        s.write("complete");
        assert!(s.begin(NONCE).unwrap().is_none(), "already over");
        s.write("launching");
        fs::rename(s.bundle(), s.0.join("old")).unwrap();
        fs::create_dir_all(s.bundle().join("Contents")).unwrap();
        fs::copy(s.0.join("old/Contents/Info.plist"), s.bundle().join("Contents/Info.plist")).unwrap();
        assert_eq!(code(s.begin(NONCE)), "update_installation_changed");
    }

    #[test]
    fn an_intent_others_can_read_or_replace_is_not_trusted() {
        let s = Scratch::new();
        s.write("launching");
        fs::set_permissions(s.intent(), fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(code(read_intent(&s.intent())), "update_intent_invalid");
        fs::rename(s.intent(), s.0.join("elsewhere")).unwrap();
        std::os::unix::fs::symlink(s.0.join("elsewhere"), s.intent()).unwrap();
        assert!(read_intent(&s.intent()).is_err());
    }

    #[test]
    fn a_dead_owners_lock_is_taken_over_and_a_live_ones_is_waited_for() {
        let s = Scratch::new();
        let lock = s.0.join("a.lock");
        let mut gone = Command::new("/usr/bin/true").spawn().unwrap();
        gone.wait().unwrap();
        fs::write(&lock, format!("{{\"ownerToken\":\"t\",\"pid\":{},\"createdAt\":1}}\n", gone.id())).unwrap();
        assert_eq!(with_cross_process_file_lock(&lock, || Ok(7)).unwrap(), 7);
        assert!(!lock.exists());
        fs::write(&lock, format!("{{\"ownerToken\":\"t\",\"pid\":{},\"createdAt\":1}}\n", std::process::id())).unwrap();
        let (held, started) = (lock.clone(), Instant::now());
        let release = std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(200)); fs::remove_file(held).unwrap(); });
        with_cross_process_file_lock(&lock, || Ok(())).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(200));
        release.join().unwrap();
    }

    #[test]
    fn the_next_start_clears_a_completed_update_and_only_that() {
        let s = Scratch::new();
        let (stage, trash) = (s.0.join(format!("Applications/.DevRyan-update-{NONCE}")), s.0.join("Trash"));
        fs::create_dir_all(stage.join("previous.app")).unwrap();
        s.write("rollback-blocked");
        assert_eq!(finalize(&s.data(), &s.bundle(), &trash).unwrap().as_deref(), Some("rollback-blocked"));
        assert!(stage.exists() && s.intent().exists());
        s.write("complete");
        assert_eq!(finalize(&s.data(), &s.bundle(), &trash).unwrap().as_deref(), Some("finalized"));
        assert!(!stage.exists() && !s.intent().exists());
        assert!(trash.join(format!("DevRyan-update-{NONCE}/previous.app")).exists());
        assert!(s.data().join(format!("updates/install-{NONCE}.json")).exists());
        assert_eq!(finalize(&s.data(), &s.bundle(), &trash).unwrap(), None);
    }

    #[test]
    fn an_older_profile_keeps_its_folder() {
        let s = Scratch::new();
        assert_eq!(user_data_in(&s.0), s.0.join("@devryan/electron"));
        fs::create_dir_all(s.0.join("@openchamber/electron")).unwrap();
        assert_eq!(user_data_in(&s.0), s.0.join("@openchamber/electron"));
        assert!(account_home().unwrap().is_absolute());
    }
}
