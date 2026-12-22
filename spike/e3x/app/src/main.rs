//! E3-x and RN1-d: the smallest `DevRyan.app` without Electron that an installed DevRyan can update to. It answers the
//! update before any window or graphics code, then opens a Rune window that shows its version.
//!
//! What it does with the update is sealed into the bundle (`Contents/Resources/e3x.json`), so every start of one bundle
//! behaves the same:
//!
//!   accept      records itself, accepts, then opens the window
//!   refuse      records itself, asks for the rollback, records that it stopped, exits
//!   hang        records itself and never becomes ready; stops when the installer asks for the rollback
//!   silent      runs, but never touches the update
//!   crash       aborts before touching the update
//!   crash-late  records itself, then aborts
//!   no-window   accepts, then finds no GPU for its window
//!
//! It touches nothing unless the user-data folder holds the file `e3x-disposable`, which only the runner's script and
//! the local rehearsal write. Outside a bundle it needs `--target <bundle folder> --case <name>`.
mod update;
mod window;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

pub const MARKER: &str = "e3x-disposable";

/// One JSON line per event, with the clock the script compares with the installer's.
#[derive(Clone)]
pub struct Log { file: PathBuf, started: Instant }
impl Log {
    pub fn event(&self, name: &str, detail: Value) {
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let line = json!({ "at": at, "ms": self.started.elapsed().as_millis() as u64, "pid": std::process::id(), "event": name, "detail": detail });
        eprintln!("[e3x] {line}");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.file) { let _ = writeln!(f, "{line}"); }
    }
}

struct Start { bundle: PathBuf, case: String, packaged: bool }

/// `…/DevRyan.app` from `…/DevRyan.app/Contents/MacOS/DevRyan`, as main.mjs derives `installedBundle`.
fn start(args: &[String]) -> Result<Start, String> {
    let exe = std::env::current_exe().and_then(std::fs::canonicalize).map_err(|e| e.to_string())?;
    let value = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    if exe.parent().is_some_and(|p| p.ends_with("Contents/MacOS")) {
        let bundle = exe.ancestors().nth(3).ok_or("no bundle")?.to_path_buf();
        let sealed = std::fs::read(bundle.join("Contents/Resources/e3x.json")).map_err(|e| format!("e3x.json: {e}"))?;
        let sealed: Value = serde_json::from_slice(&sealed).map_err(|e| e.to_string())?;
        return Ok(Start { bundle, case: sealed["case"].as_str().ok_or("e3x.json has no case")?.into(), packaged: true });
    }
    if std::env::var_os("DEVRYAN_ELECTRON_USER_DATA_DIR").is_none() { return Err("outside a bundle, DEVRYAN_ELECTRON_USER_DATA_DIR must be set".into()); }
    Ok(Start { bundle: value("--target").ok_or("--target is missing")?.into(), case: value("--case").ok_or("--case is missing")?, packaged: false })
}

fn main() {
    let started = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // launchd starts the bundle's executable with this flag when the background service was on; 0 means no restart.
    if args.iter().any(|a| a == "--runtime-service") { std::process::exit(0); }
    let code = match run(started, &args) { Ok(code) => code, Err(e) => { eprintln!("[e3x] {e}"); 78 } };
    std::process::exit(code);
}

fn run(started: Instant, args: &[String]) -> Result<i32, String> {
    let Start { bundle, case, packaged } = start(args)?;
    if case == "crash" { std::process::abort(); }
    let data = update::electron_user_data().map_err(|e| e.0)?;
    if !data.join(MARKER).is_file() { return Err(format!("{MARKER} is missing: this app runs only on a disposable machine")); }
    let log = Log { file: data.join("e3x-app.jsonl"), started };
    let version = update::own_version(&bundle).map_err(|e| e.0)?;
    log.event("start", json!({ "case": case, "version": version, "args": args.len(), "home": std::env::var("HOME").ok() }));
    if case == "silent" { return window_or_wait(&log, &version, false, !packaged); }

    let nonce = args.iter().find_map(|a| a.strip_prefix("--devryan-update-attempt="));
    if let Some(nonce) = nonce {
        let mut note = { let log = log.clone(); move |line: String| log.event("update", json!(line)) };
        match update::begin_startup(&data, &bundle, nonce, &mut note) {
            Ok(None) => log.event("no-update", Value::Null),
            Err(e) => { log.event("begin-refused", json!(e.0)); return Ok(3); }
            Ok(Some(startup)) => if let Some(code) = attempt(&startup, &case, &log)? { return Ok(code); },
        }
    } else {
        let trash = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?).join(".Trash");
        match update::finalize(&data, &bundle, &trash) {
            Ok(phase) => log.event("finalize", json!(phase)),
            Err(e) => log.event("finalize-refused", json!(e.0)),
        }
    }
    window_or_wait(&log, &version, case == "no-window", !packaged)
}

/// The update's answer. No window, graphics or AppKit call happens before or inside this.
fn attempt(startup: &update::Startup, case: &str, log: &Log) -> Result<Option<i32>, String> {
    match case {
        "crash-late" => std::process::abort(),
        "refuse" => {
            startup.refuse().and_then(|()| startup.record_stopped()).map_err(|e| e.0)?;
            log.event("refused", Value::Null);
            Ok(Some(5))
        }
        "hang" => loop {
            if startup.phase().as_deref() == Some("rollback-requested") {
                startup.record_stopped().map_err(|e| e.0)?;
                log.event("stopped-on-request", Value::Null);
                return Ok(Some(4));
            }
            std::thread::sleep(Duration::from_millis(100));
        },
        _ => { startup.accept().map_err(|e| e.0)?; log.event("accepted", Value::Null); Ok(None) }
    }
}

/// The window is optional for the update cases: `e3x-no-window` in the user-data folder leaves it out.
fn window_or_wait(log: &Log, version: &str, no_gpu: bool, inactive: bool) -> Result<i32, String> {
    if !no_gpu && log.file.parent().is_some_and(|d: &Path| d.join("e3x-no-window").exists()) {
        log.event("window-skipped", Value::Null);
        loop { std::thread::sleep(Duration::from_secs(60)); }
    }
    match window::show(log, version, no_gpu, inactive) {
        Ok(()) => { log.event("window-closed", Value::Null); Ok(0) }
        Err(e) => { log.event("window-failed", json!(e)); Ok(1) }
    }
}
