//! The candidate's side of the installed Electron app's macOS update (`devryan.desktop-update/1`), from spike S5
//! (`refactor/2026-11-native-spike`, `crates/client/src/update.rs`). It mirrors `beginStartup`, `acceptStartup`,
//! `refuseStartup`, `recordCandidateStopped` and `finalizeCompleted` of `packages/electron/desktop-updater-macos.mjs`
//! and the lock and atomic write of `packages/harness-runtime/lib/atomic-file.js`, byte for byte where the other side
//! reads the bytes. New here: the account's home, clearing an update that is over, answering for an app that died, and
//! carrying on for a helper that died (`launchPrepared({ recovery: true })`).

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

pub const MARKER: &str = "e3x-disposable";

/// One JSON line per event, with the clock the scripts compare with the installer's.
#[derive(Clone)]
pub struct Log { file: PathBuf, who: &'static str, started: Instant }
impl Log {
    /// None without the marker file, which only the runner's script and the local rehearsal write.
    pub fn open(user_data: &Path, who: &'static str, started: Instant) -> Option<Log> {
        user_data.join(MARKER).is_file().then(|| Log { file: user_data.join("e3x-app.jsonl"), who, started })
    }
    pub fn as_who(&self, who: &'static str) -> Log { Log { who, ..self.clone() } }
    pub fn event(&self, name: &str, detail: Value) {
        let line = json!({ "at": now_ms() as u64, "ms": self.started.elapsed().as_millis() as u64, "pid": std::process::id(), "who": self.who, "event": name, "detail": detail });
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.file) { let _ = f.write_all(format!("{line}\n").as_bytes()); }
    }
}

/// `Contents/Resources/e3x.json`: what this bundle does, sealed by its signature.
pub struct Sealed { pub case: String, pub guardian: bool, pub kill: Option<String> }
/// This program's bundle and what is sealed in it. Outside a bundle: `--target <bundle>` and a scratch data folder.
pub fn own_bundle(args: &[String]) -> Result<(PathBuf, Sealed, bool), Fail> {
    let exe = fs::canonicalize(std::env::current_exe()?)?;
    let packaged = exe.parent().is_some_and(|p| p.ends_with("Contents/MacOS"));
    let bundle = if packaged { exe.ancestors().nth(3).ok_or_else(|| Fail("bundle_unknown".into()))?.to_path_buf() } else {
        if std::env::var_os("DEVRYAN_ELECTRON_USER_DATA_DIR").is_none() { return fail("scratch_data_folder_needed"); }
        let at = args.iter().position(|a| a == "--target").ok_or_else(|| Fail("--target is missing".into()))?;
        PathBuf::from(args.get(at + 1).ok_or_else(|| Fail("--target is missing".into()))?)
    };
    let v: Value = serde_json::from_slice(&fs::read(bundle.join("Contents/Resources/e3x.json"))?)?;
    let case = v["case"].as_str().ok_or_else(|| Fail("e3x.json has no case".into()))?.to_string();
    Ok((bundle, Sealed { case, guardian: v["guardian"] == json!(true), kill: v["kill"].as_str().map(str::to_string) }, packaged))
}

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
pub fn alive(pid: i32) -> bool {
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

pub fn s<'a>(m: &'a Map<String, Value>, k: &str) -> Option<&'a str> { m.get(k).and_then(Value::as_str) }
pub fn i(m: &Map<String, Value>, k: &str) -> Option<i64> { m.get(k).and_then(Value::as_i64) }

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

/// beginStartup(nonce). `resumed`: the helper is dead and the caller starts another once this has recorded itself.
/// Otherwise the case the protocol is designed around: the
/// helper is alive and waiting, the intent is `launching`, and this process is
/// the swapped-in candidate. The recovery branches (dead helper: relaunch the
/// old installer from the old app's executable) are the guard's.
pub fn begin_startup(user_data: &Path, bundle: &Path, nonce: &str, resumed: bool, log: &mut dyn FnMut(String)) -> Result<Option<Startup>, Fail> {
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
        if recorded_alive(&intent, "helper") == resumed { return fail("update_helper_not_running"); }
        if phase != "launching" || s(&intent, "nonce") != Some(nonce) || s(&intent, "version") != Some(version.as_str())
            || s(&intent, "target").map(PathBuf::from).as_deref() != Some(bundle) {
            return fail("update_installation_pending");
        }
        if i(&intent, "candidatePID") != Some(std::process::id() as i64) && recorded_alive(&intent, "candidate") { return fail("update_installation_pending"); }
        // The swapped-in bundle must be the one the helper sealed.
        if !is_recorded(&intent, "candidateIdentity", bundle) { return fail("update_installation_changed"); }
        let me = std::process::id() as i64;
        let start = process_start(me).ok_or_else(|| Fail("update_owner_identity_unavailable".into()))?;
        mutate_intent(&intent_path, nonce, &["launching"],
            json!({ "candidatePID": me, "candidateStart": start, "candidateStopped": false, "recoveryOwnerPID": null, "recoveryOwnerStart": null }))?;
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
        mutate_intent(&self.intent_path, &self.nonce, &["launching"], json!({ "phase": "accepted", "acceptedByCandidate": true })).map(|_| ())
    }
    /// refuseStartup: `launching` -> `rollback-requested` with the product's code.
    pub fn refuse(&self) -> Result<(), Fail> {
        mutate_intent(&self.intent_path, &self.nonce, &["launching", "rollback-requested"],
            json!({ "phase": "rollback-requested", "errorCode": "update_candidate_startup_failed" })).map(|_| ())
    }
    /// recordCandidateStopped(true), written after the candidate's own owners
    /// stopped and immediately before it exits.
    /// The app is gone: ask for the rollback and give the receipt for it in one write, so that dying in between is
    /// impossible. This process is then the one the installer waits for. `rollback-requested`: the installer asked first.
    pub fn roll_back(&self) -> Result<(), Fail> { roll_back(&self.intent_path, &self.nonce) }
    pub fn record_stopped(&self) -> Result<(), Fail> {
        mutate_intent(&self.intent_path, &self.nonce, &["rollback-requested"], json!({ "candidateStopped": true })).map(|_| ())
    }
}

pub fn roll_back(intent_path: &Path, nonce: &str) -> Result<(), Fail> {
    let me = std::process::id() as i64;
    let start = process_start(me).ok_or_else(|| Fail("update_owner_identity_unavailable".into()))?;
    mutate_intent(intent_path, nonce, &["launching", "rollback-requested"], json!({ "phase": "rollback-requested",
        "errorCode": "update_candidate_startup_failed", "candidatePID": me, "candidateStart": start, "candidateStopped": true })).map(|_| ())
}

/// Whether the process recorded as `<role>PID`/`<role>Start` still runs.
pub fn recorded_alive(intent: &Map<String, Value>, role: &str) -> bool {
    matches!((i(intent, &format!("{role}PID")), s(intent, &format!("{role}Start"))), (Some(pid), Some(start)) if process_start(pid).as_deref() == Some(start))
}

/// Whether `file` is the very folder recorded under `key` (`candidateIdentity`, `previous`).
pub fn is_recorded(intent: &Map<String, Value>, key: &str, file: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(file) else { return false };
    intent.get(key).is_some_and(|v| v["dev"].as_u64() == Some(meta.dev()) && v["ino"].as_u64() == Some(meta.ino()))
}

/// `accept` leaves this beside the phase, which the installer may overwrite; it keeps keys it does not know.
pub fn was_accepted(intent: &Map<String, Value>) -> bool { intent.get("acceptedByCandidate") == Some(&json!(true)) }

pub fn load(intent_path: &Path) -> Result<Option<Map<String, Value>>, Fail> {
    match read_intent(intent_path) {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.0.contains("No such file") => Ok(None),
        Err(e) => Err(e),
    }
}

/// finalizeCompleted: keep a receipt, move the installer's folder (it holds the whole old app) to the Trash, remove the
/// intent. While the intent stays, the old app refuses to start if somebody installs it again. The caller has checked
/// that the update is over. macOS may refuse the Trash to a program without a window; then the folder is deleted.
pub fn clear(intent_path: &Path, intent: &Map<String, Value>, trash: &Path) -> Result<&'static str, Fail> {
    let nonce = s(intent, "nonce").filter(|n| n.len() == 36 && n.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'));
    let (Some(nonce), Some(updates)) = (nonce, intent_path.parent()) else { return fail("update_intent_invalid") };
    let name = format!(".DevRyan-update-{nonce}");
    let target = s(intent, "target").map(Path::new).filter(|t| t.ends_with("DevRyan.app")).and_then(Path::parent);
    let stage = target.ok_or_else(|| Fail("update_intent_invalid".into()))?.join(&name);
    if s(intent, "stage").map(Path::new) != Some(stage.as_path()) { return fail("update_intent_invalid"); }
    let mut receipt = serde_json::to_vec(&Value::Object(intent.clone()))?;
    receipt.push(b'\n');
    write_file_atomic(&updates.join(format!("install-{nonce}.json")), &receipt)?;
    let mut how = "no folder";
    if fs::symlink_metadata(&stage).is_ok_and(|m| m.is_dir()) {
        let moved = fs::DirBuilder::new().recursive(true).mode(0o700).create(trash).and_then(|()| fs::rename(&stage, trash.join(name.trim_start_matches('.'))));
        how = if moved.is_ok() { "trashed" } else { fs::remove_dir_all(&stage)?; "deleted" };
    }
    fs::remove_file(intent_path)?;
    Ok(how)
}

/// The control's clean-up, on the start after the update and only for its own completed update.
pub fn finalize(user_data: &Path, bundle: &Path, trash: &Path) -> Result<Option<String>, Fail> {
    let intent_path = user_data.join("updates/install-intent.json");
    let Some(intent) = load(&intent_path)? else { return Ok(None) };
    let phase = s(&intent, "phase").unwrap_or("").to_string();
    if phase != "complete" { return Ok(Some(phase)); }
    if s(&intent, "target").map(Path::new) != Some(bundle) || s(&intent, "version") != Some(own_version(bundle)?.as_str())
        || !is_recorded(&intent, "candidateIdentity", bundle) { return fail("update_installation_changed"); }
    clear(&intent_path, &intent, trash)?;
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
        fn begin(&self, nonce: &str) -> Result<Option<Startup>, Fail> { begin_startup(&self.data(), &self.bundle(), nonce, false, &mut |_| ()) }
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
    fn an_app_that_died_is_answered_for_in_one_write() {
        let s = Scratch::new();
        s.write("launching");
        s.begin(NONCE).unwrap().unwrap().roll_back().unwrap();
        let end = read_intent(&s.intent()).unwrap();
        assert_eq!((&end["phase"], &end["candidateStopped"], &end["candidatePID"]), (&json!("rollback-requested"), &json!(true), &json!(std::process::id())));
        s.write("accepted");
        assert_eq!(code(roll_back(&s.intent(), NONCE)), "update_intent_changed", "an accepted update stays");
    }

    #[test]
    fn a_dead_helper_is_resumed_only_when_asked() {
        let s = Scratch::new();
        s.write("launching");
        mutate_intent(&s.intent(), NONCE, &["launching"], json!({ "helperStart": "long ago" })).unwrap();
        assert_eq!(code(s.begin(NONCE)), "update_helper_not_running");
        assert!(begin_startup(&s.data(), &s.bundle(), NONCE, true, &mut |_| ()).unwrap().is_some());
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
