//! Finding running instances, ported from `discoverRunningInstances`, `validatePidFileIdentity`,
//! `readProcessCommand`, `isDevRyanPidFileCommand`, `fetchSystemInfoFromPort` and
//! `discoverDesktopInstance` in `packages/web/bin/cli.js`.
//!
//! What the original asks the system goes through [`System`]: whether a pid is running
//! (`process.kill(pid, 0)`), what `GET /api/system/info` on a port answers, and what
//! `ps -p <pid> -o command=` prints. [`Host`] asks the real system the way the original does;
//! tests give fakes. A record that fails the identity check is removed with its `.json`, as the
//! original removes it.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::json::{self, JsonError, Value};
use crate::port::{is_js_whitespace, js_parse_int, js_trim};

/// What `fetchSystemInfoFromPort` returns.
#[derive(Clone, Debug, PartialEq)]
pub struct SystemInfo {
    pub runtime: String,
    /// `Number.isFinite(body.pid) ? body.pid : null`.
    pub pid: Option<f64>,
}

/// The system calls the read-only commands make. `Sync`: the desktop probe runs beside the
/// record scan, as `Promise.all` runs them.
pub trait System: Sync {
    /// `process.kill(pid, 0)` did not throw.
    fn process_running(&self, pid: f64) -> bool;
    /// `fetchSystemInfoFromPort(port)`.
    fn system_info(&self, port: f64) -> Option<SystemInfo>;
    /// `readProcessCommand(pid)`: `ps`'s trimmed output, `None` when empty or failed.
    fn process_command(&self, pid: f64) -> Option<String>;
    /// `Date.now()`.
    fn now_ms(&self) -> f64;
    /// `crypto.randomUUID()`.
    fn random_uuid(&self) -> String;
}

/// The real system, asked as the original asks it.
pub struct Host;

impl System for Host {
    fn process_running(&self, pid: f64) -> bool {
        // `process.kill` throws for a pid that is not an int32 (`pid != (pid | 0)`), and for
        // EPERM as for ESRCH: only a delivered signal 0 counts.
        if !(pid.fract() == 0.0 && pid >= f64::from(i32::MIN) && pid <= f64::from(i32::MAX)) {
            return false;
        }
        // SAFETY: kill(2) with signal 0 checks for a process and sends nothing.
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    fn system_info(&self, port: f64) -> Option<SystemInfo> {
        // buildLocalUrl(port, ...) with a port that is not an integer is not a valid URL.
        if !(port.fract() == 0.0 && port > 0.0 && port <= 65535.0) {
            return None;
        }
        let host = format_host_for_url(&resolve_api_host()?);
        let deadline = Instant::now() + Duration::from_millis(1500);
        let response = crate::http::get(&host, port as u16, "/api/system/info", deadline)?;
        if !(200..=299).contains(&response.status) {
            return None;
        }
        system_info_from_body(&response.body)
    }

    fn process_command(&self, pid: f64) -> Option<String> {
        if !(pid.is_finite() && pid > 0.0) {
            return None;
        }
        let output = std::process::Command::new("ps")
            .args(["-p", &format!("{}", pid.trunc() as i64), "-o", "command="])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let command = js_trim(&text);
        (!command.is_empty()).then(|| command.to_string())
    }

    fn now_ms(&self) -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_millis() as f64)
    }

    fn random_uuid(&self) -> String {
        let mut bytes = [0u8; 16];
        fill_random(&mut bytes);
        uuid_v4(bytes)
    }
}

/// Fills `bytes` from the system's cryptographic random source, as Node's
/// `crypto.randomUUID()` does: `arc4random_buf` on macOS, `getrandom(2)` on
/// Linux (the `libc` crate has no `arc4random_buf` for glibc targets).
#[cfg(target_os = "macos")]
fn fill_random(bytes: &mut [u8]) {
    // SAFETY: arc4random_buf fills exactly `bytes.len()` bytes of the buffer it is given.
    unsafe { libc::arc4random_buf(bytes.as_mut_ptr().cast(), bytes.len()) };
}

#[cfg(not(target_os = "macos"))]
fn fill_random(bytes: &mut [u8]) {
    let mut filled = 0;
    while filled < bytes.len() {
        // SAFETY: the pointer and length name the unfilled tail of `bytes`.
        let n = unsafe { libc::getrandom(bytes[filled..].as_mut_ptr().cast(), bytes.len() - filled, 0) };
        if n < 0 {
            let error = std::io::Error::last_os_error();
            assert!(error.kind() == std::io::ErrorKind::Interrupted, "getrandom failed: {error}");
            continue;
        }
        filled += n as usize;
    }
}

/// An RFC 9562 version-4 UUID from 16 random bytes, lower-case as `crypto.randomUUID()`.
pub(crate) fn uuid_v4(mut bytes: [u8; 16]) -> String {
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// `resolveApiHost()`; `None` when `DEVRYAN_HOST` is not Unicode (the original's host would then
/// hold U+FFFD and fetch would reject it).
fn resolve_api_host() -> Option<String> {
    let configured = match std::env::var("DEVRYAN_HOST") {
        Ok(value) => js_trim(&value).to_string(),
        Err(std::env::VarError::NotPresent) => String::new(),
        Err(std::env::VarError::NotUnicode(_)) => return None,
    };
    Some(match configured.as_str() {
        "" | "0.0.0.0" => "127.0.0.1".to_string(),
        "::" | "[::]" => "::1".to_string(),
        bracketed if bracketed.starts_with('[') && bracketed.ends_with(']') && bracketed.len() >= 2 => bracketed[1..bracketed.len() - 1].to_string(),
        other => other.to_string(),
    })
}

/// `formatHostForUrl`.
fn format_host_for_url(host: &str) -> String {
    if host.contains(':') { format!("[{host}]") } else { host.to_string() }
}

/// `response.json()` (a leading BOM skipped, as the body's UTF-8 decode does), then the
/// `runtime` string and a finite `pid`.
fn system_info_from_body(body: &[u8]) -> Option<SystemInfo> {
    let text = String::from_utf8_lossy(body);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let parsed = json::parse(text).ok()?;
    let runtime = parsed.value.get("runtime")?.string()?.to_string();
    let pid = parsed.value.get("pid").and_then(Value::number).filter(|n| n.is_finite());
    Some(SystemInfo { runtime, pid })
}

// ── pid records ─────────────────────────────────────────────────────────────────────────────

/// `daemonRecordPort`: `(devryan|openchamber)-<digits>.pid` with a safe integer port in 1..=65535.
pub(crate) fn record_port(name: &str) -> Option<f64> {
    let rest = name.strip_prefix("devryan-").or_else(|| name.strip_prefix("openchamber-"))?;
    let digits = rest.strip_suffix(".pid")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = crate::port::digits_to_f64(digits);
    (1.0..=65535.0).contains(&port).then_some(port)
}

/// One record as the scan reads it before any check.
pub(crate) struct Record {
    pub(crate) port: f64,
    pub(crate) pid_path: PathBuf,
    pub(crate) instance_path: PathBuf,
    /// `readPidFile`: `parseInt` of the trimmed text, `None` when unreadable or not a number.
    pid: Option<f64>,
    /// `readInstanceOptions`: the parsed `.json`, `None` when missing or malformed.
    pub(crate) options: Option<Value>,
}

/// A record that passed the identity check.
pub(crate) struct Instance {
    pub(crate) port: f64,
    pub(crate) pid: f64,
    pub(crate) pid_path: PathBuf,
    pub(crate) options: Option<Value>,
    mtime: f64,
    started_at: f64,
    pub(crate) launch_mode: &'static str,
}

/// `getRunDir()`'s folder when the original's `mkdirSync(recursive)` would succeed on it;
/// `None` (the original answers) when the data root or `run` is something other than a folder.
pub(crate) fn run_dir(data_root: &Path) -> Option<PathBuf> {
    let run = data_root.join("run");
    for dir in [data_root, run.as_path()] {
        match fs::metadata(dir) {
            Ok(meta) if meta.is_dir() => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            _ => return None,
        }
    }
    Some(run)
}

/// `getRunDir()`: the folder made with mode 0700 (and so its missing parents).
pub(crate) fn make_run_dir(run_dir: &Path) {
    use std::os::unix::fs::DirBuilderExt;
    let _ = fs::DirBuilder::new().recursive(true).mode(0o700).create(run_dir);
}

/// The records `discoverRunningInstances` walks, read before anything is checked or removed.
/// `None` when an instance file is deeper than the JSON parser follows (the original answers).
pub(crate) fn read_records(run_dir: &Path) -> Option<Vec<Record>> {
    let Ok(entries) = fs::read_dir(run_dir) else {
        // readdirSync throws inside the original's try: no instances.
        return Some(Vec::new());
    };
    // A name that is not UTF-8 cannot match `daemonRecordPort` after Node's lossy decoding.
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| record_port(n).is_some())
        .collect();
    names.sort();
    let mut records = Vec::new();
    for name in names {
        let port = record_port(&name)?;
        let pid_path = run_dir.join(&name);
        let pid = fs::read(&pid_path)
            .ok()
            .map(|bytes| js_parse_int(js_trim(&String::from_utf8_lossy(&bytes))))
            .filter(|pid| pid.is_finite());
        let instance_path = run_dir.join(format!("{}.json", name.strip_suffix(".pid")?));
        let options = match fs::read(&instance_path) {
            Err(_) => None,
            Ok(bytes) => match json::parse(&String::from_utf8_lossy(&bytes)) {
                Ok(parsed) => Some(parsed.value),
                Err(JsonError::Syntax) => None,
                Err(JsonError::TooDeep) => return None,
            },
        };
        records.push(Record {
            port,
            pid_path,
            instance_path,
            pid,
            options,
        });
    }
    Some(records)
}

/// `storedOptions?.launchMode === 'foreground' ? 'foreground' : 'daemon'`.
fn launch_mode(options: Option<&Value>) -> &'static str {
    match options.and_then(|o| o.get("launchMode")).and_then(Value::string) {
        Some("foreground") => "foreground",
        _ => "daemon",
    }
}

/// `validatePidFileIdentity({ port, pid, launchMode })`.
pub(crate) fn identity_valid(port: f64, pid: Option<f64>, launch_mode: &str, system: &dyn System) -> bool {
    let pid = pid.unwrap_or(0.0); // Number(null) is 0
    if !(pid.is_finite() && pid > 0.0) {
        return false;
    }
    if !system.process_running(pid) {
        return false;
    }
    let info = if port.is_finite() && port > 0.0 { system.system_info(port) } else { None };
    if let Some(info) = &info {
        if info.runtime == "desktop" {
            return false;
        }
        if !info.runtime.is_empty()
            && let Some(reported) = info.pid
        {
            return reported == pid;
        }
    }
    if let Some(command) = system.process_command(pid)
        && !js_trim(&command).is_empty()
    {
        return is_pid_file_command(&command, launch_mode);
    }
    !info.is_some_and(|info| !info.runtime.is_empty())
}

/// `removePidFile` / `removeInstanceFile`: unlink when `existsSync` (which follows links) says so.
fn remove_if_exists(path: &Path) {
    if fs::metadata(path).is_ok() {
        let _ = fs::remove_file(path);
    }
}

/// The checks and removals of `discoverRunningInstances`, in its order; instances by port.
pub(crate) fn resolve_records(records: Vec<Record>, system: &dyn System) -> Vec<Instance> {
    let mut instances: Vec<Instance> = Vec::new();
    for record in records {
        let mode = launch_mode(record.options.as_ref());
        if !identity_valid(record.port, record.pid, mode, system) {
            remove_if_exists(&record.pid_path);
            remove_if_exists(&record.instance_path);
            continue;
        }
        let pid = record.pid.unwrap_or(0.0);
        let mtime = fs::metadata(&record.pid_path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0.0, |d| d.as_nanos() as f64 / 1e6);
        let started_at = record
            .options
            .as_ref()
            .and_then(|o| o.get("startedAt"))
            .and_then(Value::number)
            .filter(|n| n.is_finite())
            .unwrap_or(0.0);
        if !instances.iter().any(|i| i.port == record.port && i.pid == pid) {
            instances.push(Instance {
                port: record.port,
                pid,
                pid_path: record.pid_path,
                options: record.options,
                mtime,
                started_at,
                launch_mode: mode,
            });
        }
    }
    instances.sort_by(|a, b| a.port.total_cmp(&b.port));
    instances
}

/// `getLatestInstance`: the latest `startedAt`, then pid-file time, then the highest port.
pub(crate) fn latest(instances: &[Instance]) -> Option<&Instance> {
    let mut sorted: Vec<&Instance> = instances.iter().collect();
    sorted.sort_by(|a, b| {
        let started = b.started_at - a.started_at;
        if started != 0.0 && !started.is_nan() {
            return started.total_cmp(&0.0);
        }
        let mtime = b.mtime - a.mtime;
        if mtime != 0.0 && !mtime.is_nan() {
            return mtime.total_cmp(&0.0);
        }
        (b.port - a.port).total_cmp(&0.0)
    });
    sorted.first().copied()
}

/// `readDesktopLocalPortFromSettings()`: `Ok(None)` when no usable port, `Err(())` when the file
/// is deeper than the JSON parser follows (the original answers).
pub(crate) fn desktop_port(data_root: &Path) -> Result<Option<f64>, ()> {
    let Ok(bytes) = fs::read(data_root.join("settings.json")) else {
        return Ok(None);
    };
    match json::parse(&String::from_utf8_lossy(&bytes)) {
        Ok(parsed) => Ok(parsed
            .value
            .get("desktopLocalPort")
            .and_then(Value::number)
            .filter(|p| p.is_finite() && *p > 0.0 && *p <= 65535.0)),
        Err(JsonError::Syntax) => Ok(None),
        Err(JsonError::TooDeep) => Err(()),
    }
}

/// `discoverDesktopInstance()`: the port and the reported pid when a desktop runtime answers.
pub(crate) fn desktop_instance(port: Option<f64>, system: &dyn System) -> Option<(f64, Option<f64>)> {
    let port = port?;
    let info = system.system_info(port)?;
    (info.runtime == "desktop").then_some((port, info.pid))
}

// ── process commands ────────────────────────────────────────────────────────────────────────

/// `normalizeProcessCommand`: backslashes to slashes, whitespace runs to one space, trimmed.
fn normalize_command(command: &str) -> Vec<char> {
    let mut out: Vec<char> = Vec::new();
    let mut in_space = false;
    for c in command.chars() {
        if is_js_whitespace(c) {
            in_space = true;
            continue;
        }
        if in_space && !out.is_empty() {
            out.push(' ');
        }
        in_space = false;
        out.push(if c == '\\' { '/' } else { c });
    }
    out
}

fn lower(text: &[char]) -> Vec<char> {
    text.iter().collect::<String>().to_lowercase().chars().collect()
}

fn quote_or_space(c: char) -> bool {
    c == '"' || c == '\'' || is_js_whitespace(c)
}

fn starts_at(text: &[char], at: usize, needle: &[char]) -> bool {
    text.len() >= at + needle.len() && text[at..at + needle.len()] == *needle
}

/// Every position where `needle` occurs and is followed by the end or `[\s"']`.
fn ends_on_boundary(text: &[char], needle: &str) -> Vec<usize> {
    let needle: Vec<char> = needle.chars().collect();
    (0..text.len())
        .filter(|&at| starts_at(text, at, &needle) && text.get(at + needle.len()).is_none_or(|&c| quote_or_space(c)))
        .collect()
}

/// `/(?:^|[\s"'])\S*<needle>(?:$|[\s"'])/`: the leading `\S*` can always reach back to the start
/// of its word, so only the end needs a boundary.
fn word_ending(text: &[char], needle: &str) -> bool {
    !ends_on_boundary(text, needle).is_empty()
}

/// `/(?:^|[\s"'])<needle>(?:$|[\s"'])/`.
fn bounded(text: &[char], needle: &str) -> bool {
    ends_on_boundary(text, needle).into_iter().any(|at| at == 0 || quote_or_space(text[at - 1]))
}

/// `/(?:^|\s)<needle>(?:$|\s)/`.
fn space_bounded(text: &[char], needle: &str) -> bool {
    let chars: Vec<char> = needle.chars().collect();
    (0..text.len())
        .any(|at| starts_at(text, at, &chars) && (at == 0 || is_js_whitespace(text[at - 1])) && text.get(at + chars.len()).is_none_or(|&c| is_js_whitespace(c)))
}

/// `isDevRyanServerCommand`.
pub(crate) fn is_server_command(command: &str) -> bool {
    let normalized = normalize_command(command);
    if normalized.is_empty() {
        return false;
    }
    let text = lower(&normalized);
    if word_ending(&text, "/packages/web/server/index.js")
        || word_ending(&text, "/@devryan/web/server/index.js")
        || word_ending(&text, "/@openchamber/web/server/index.js")
    {
        return true;
    }
    // `\S*(?:devryan|openchamber)\S*\/server\/index\.js`: a name inside the same word, before it.
    ends_on_boundary(&text, "/server/index.js").into_iter().any(|at| {
        let start = text[..at].iter().rposition(|&c| is_js_whitespace(c)).map_or(0, |p| p + 1);
        let word: String = text[start..at].iter().collect();
        word.contains("devryan") || word.contains("openchamber")
    })
}

/// `isDevRyanForegroundCliCommand`.
pub(crate) fn is_foreground_cli_command(command: &str) -> bool {
    let normalized = normalize_command(command);
    if normalized.is_empty() {
        return false;
    }
    let text = lower(&normalized);
    let invokes_cli = word_ending(&normalized, "/bin/cli.js")
        || word_ending(&text, "/openchamber")
        || bounded(&text, "openchamber")
        || word_ending(&text, "/devryan")
        || bounded(&text, "devryan");
    invokes_cli && (space_bounded(&text, "serve") || space_bounded(&text, "--foreground") || space_bounded(&text, "--no-daemon"))
}

/// `isDevRyanPidFileCommand(command, { launchMode })`.
pub(crate) fn is_pid_file_command(command: &str, launch_mode: &str) -> bool {
    is_server_command(command) || (launch_mode == "foreground" && is_foreground_cli_command(command))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn server_commands() {
        assert!(is_server_command("node /Users/x/DevRyan/packages/web/server/index.js --port 3000"));
        assert!(is_server_command("node C:\\x\\packages\\web\\server\\index.js"));
        assert!(is_server_command("node \"/opt/@devryan/web/server/index.js\""));
        assert!(is_server_command("bun /tmp/OpenChamber-1/server/index.js"));
        assert!(is_server_command("bun /tmp/devryan/server/index.js"));
        assert!(!is_server_command("bun /tmp/other/server/index.js"));
        assert!(!is_server_command("node /x/packages/web/server/index.jsx"));
        assert!(!is_server_command("devryan /x/server/index.js"));
        assert!(!is_server_command("   "));
    }

    #[test]
    fn foreground_cli_commands() {
        assert!(is_foreground_cli_command("node /x/bin/cli.js serve"));
        assert!(!is_foreground_cli_command("node /x/BIN/CLI.JS serve"));
        assert!(is_foreground_cli_command("devryan --foreground"));
        assert!(is_foreground_cli_command("'devryan' --no-daemon"));
        assert!(is_foreground_cli_command("/usr/local/bin/OpenChamber serve"));
        assert!(!is_foreground_cli_command("xdevryan serve"));
        assert!(!is_foreground_cli_command("devryan status"));
        assert!(!is_foreground_cli_command("devryan observe"));
        assert!(is_pid_file_command("devryan serve", "foreground"));
        assert!(!is_pid_file_command("devryan serve", "daemon"));
    }

    #[test]
    fn uuid_has_version_and_variant() {
        let id = uuid_v4([0xff; 16]);
        assert_eq!(id, "ffffffff-ffff-4fff-bfff-ffffffffffff");
        assert_eq!(Host.random_uuid().len(), 36);
    }

    #[test]
    fn system_info_body() {
        assert_eq!(
            system_info_from_body(b"\xef\xbb\xbf{\"runtime\":\"desktop\",\"pid\":12}"),
            Some(SystemInfo {
                runtime: "desktop".into(),
                pid: Some(12.0)
            })
        );
        assert_eq!(
            system_info_from_body(b"{\"runtime\":\"web\",\"pid\":\"12\"}"),
            Some(SystemInfo {
                runtime: "web".into(),
                pid: None
            })
        );
        assert_eq!(system_info_from_body(b"{\"runtime\":1}"), None);
        assert_eq!(system_info_from_body(b"nope"), None);
    }

    #[test]
    fn kill_check_refuses_pids_node_refuses() {
        assert!(!Host.process_running(2_147_483_648.0));
        assert!(!Host.process_running(1.5));
        assert!(Host.process_running(f64::from(std::process::id())));
    }

    struct Fake {
        running: bool,
        info: Option<SystemInfo>,
        command: Option<String>,
        asked: Mutex<Vec<&'static str>>,
    }

    impl System for Fake {
        fn process_running(&self, _: f64) -> bool {
            self.asked.lock().expect("lock").push("kill");
            self.running
        }
        fn system_info(&self, _: f64) -> Option<SystemInfo> {
            self.asked.lock().expect("lock").push("info");
            self.info.clone()
        }
        fn process_command(&self, _: f64) -> Option<String> {
            self.asked.lock().expect("lock").push("ps");
            self.command.clone()
        }
        fn now_ms(&self) -> f64 {
            0.0
        }
        fn random_uuid(&self) -> String {
            String::new()
        }
    }

    fn fake(running: bool, info: Option<(&str, Option<f64>)>, command: Option<&str>) -> Fake {
        Fake {
            running,
            info: info.map(|(runtime, pid)| SystemInfo { runtime: runtime.into(), pid }),
            command: command.map(str::to_string),
            asked: Mutex::new(Vec::new()),
        }
    }

    fn asked(f: &Fake) -> Vec<&'static str> {
        f.asked.lock().expect("lock").clone()
    }

    #[test]
    fn identity_follows_the_original_order() {
        let f = fake(false, None, None);
        assert!(!identity_valid(3000.0, Some(5.0), "daemon", &f));
        assert_eq!(asked(&f), ["kill"]);
        let f = fake(true, None, None);
        assert!(!identity_valid(3000.0, None, "daemon", &f));
        assert!(asked(&f).is_empty());
        let f = fake(true, Some(("desktop", Some(5.0))), None);
        assert!(!identity_valid(3000.0, Some(5.0), "daemon", &f));
        let f = fake(true, Some(("web", Some(5.0))), Some("unrelated"));
        assert!(identity_valid(3000.0, Some(5.0), "daemon", &f));
        assert_eq!(asked(&f), ["kill", "info"]);
        let f = fake(true, Some(("web", Some(6.0))), None);
        assert!(!identity_valid(3000.0, Some(5.0), "daemon", &f));
        let f = fake(true, Some(("web", None)), Some("node /x/packages/web/server/index.js"));
        assert!(identity_valid(3000.0, Some(5.0), "daemon", &f));
        let f = fake(true, Some(("web", None)), Some("vim"));
        assert!(!identity_valid(3000.0, Some(5.0), "daemon", &f));
        let f = fake(true, Some(("web", None)), None);
        assert!(!identity_valid(3000.0, Some(5.0), "daemon", &f));
        let f = fake(true, Some(("", Some(5.0))), None);
        assert!(identity_valid(3000.0, Some(5.0), "daemon", &f));
        let f = fake(true, None, None);
        assert!(identity_valid(3000.0, Some(5.0), "daemon", &f));
        assert_eq!(asked(&f), ["kill", "info", "ps"]);
    }

    #[test]
    fn record_names() {
        assert_eq!(record_port("devryan-3000.pid"), Some(3000.0));
        assert_eq!(record_port("openchamber-1.pid"), Some(1.0));
        for name in [
            "devryan-0.pid",
            "devryan-70000.pid",
            "devryan-x.pid",
            "devryan-.pid",
            "devryan-3000.json",
            "Devryan-3000.pid",
        ] {
            assert_eq!(record_port(name), None, "{name}");
        }
    }
}
