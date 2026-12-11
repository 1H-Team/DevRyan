//! `status` and `logs`, ported from `commands.status` and `commands.logs` in
//! `packages/web/bin/cli.js`, with the instance discovery of `discovery.rs`; clack 1.7.0's
//! output (`intro`, `outro`, `log.*`) as clack writes it without colour; Node's text for the file
//! errors these commands can meet.
//!
//! Each command first decides whether it can answer at all (no colour, no clack-drawn error,
//! a data root it can read) and returns `None` (the original runs) before it changes anything.
//! Then it does what the original does, removals of stale pid records included.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::discovery::{self, Instance};
use crate::json::Value;
use crate::port::{Answer, Context, EXIT_GENERAL_ERROR, Json, Parsed, caught, js_number_to_string, out, print_json};

/// The default of `options.lines`.
const DEFAULT_TAIL_LINES: f64 = 200.0;

// ── status ──────────────────────────────────────────────────────────────────────────────────

/// One row of `status`: a CLI instance or the desktop app.
struct Row {
    desktop: bool,
    port: f64,
    pid: Option<f64>,
    launch_mode: Option<&'static str>,
    password_protected: Option<bool>,
}

/// `passwordProtected` from `readInstanceOptions(...) || {}`.
fn password_protected(options: Option<&Value>) -> bool {
    let Some(options) = options else {
        return false;
    };
    matches!(options.get("hasUiPassword"), Some(Value::Bool(true)))
        || options
            .get("uiPassword")
            .and_then(Value::string)
            .is_some_and(|p| !crate::port::js_trim(p).is_empty())
}

fn password_label(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "yes",
        Some(false) => "no",
        None => "unknown",
    }
}

pub(crate) fn status(parsed: &Parsed, ctx: &Context) -> Option<Answer> {
    let data_root = ctx.data_root?;
    let run_dir = discovery::run_dir(data_root)?;
    let human = !parsed.json && !parsed.quiet;
    if human && !ctx.plain_styles {
        return None;
    }
    let desktop_port = discovery::desktop_port(data_root).ok()?;
    let records = discovery::read_records(&run_dir)?;
    discovery::make_run_dir(&run_dir);
    let system = ctx.system;
    let (running, desktop) = std::thread::scope(|scope| {
        let desktop = scope.spawn(move || discovery::desktop_instance(desktop_port, system));
        let running = discovery::resolve_records(records, system);
        (running, desktop.join().ok().flatten())
    });

    let mut rows: Vec<Row> = running
        .iter()
        .map(|instance| Row {
            desktop: false,
            port: instance.port,
            pid: Some(instance.pid),
            launch_mode: Some(instance.launch_mode),
            password_protected: Some(password_protected(instance.options.as_ref())),
        })
        .collect();
    if let Some((port, pid)) = desktop
        && !running.iter().any(|i| i.port == port)
    {
        rows.push(Row {
            desktop: true,
            port,
            pid,
            launch_mode: None,
            password_protected: None,
        });
    }

    if parsed.json {
        let instances = rows
            .iter()
            .map(|row| {
                Json::Obj(vec![
                    ("runtime", Json::str(if row.desktop { "desktop" } else { "cli" })),
                    ("port", Json::Num(row.port)),
                    ("pid", row.pid.map_or(Json::Null, Json::Num)),
                    ("launchMode", row.launch_mode.map_or(Json::Null, Json::str)),
                    ("passwordProtected", row.password_protected.map_or(Json::Null, Json::Bool)),
                ])
            })
            .collect();
        let payload = vec![
            ("status", Json::str("ok")),
            ("state", Json::str(if rows.is_empty() { "stopped" } else { "running" })),
            ("runningCount", Json::Num(rows.len() as f64)),
            ("instances", Json::Arr(instances)),
        ];
        return Some(out(print_json(payload), 0));
    }
    if parsed.quiet {
        if rows.is_empty() {
            return Some(out("stopped\n".to_string(), 0));
        }
        let text = rows
            .iter()
            .map(|row| {
                format!(
                    "port {} mode:{} pass:{}\n",
                    js_number_to_string(row.port),
                    row.launch_mode.unwrap_or("n/a"),
                    password_label(row.password_protected)
                )
            })
            .collect();
        return Some(out(text, 0));
    }
    let clack = Clack::new(ctx);
    let mut text = clack.intro("DevRyan Status");
    if rows.is_empty() {
        text.push_str(&clack.log(Symbol::Warn, "stopped"));
        text.push_str(&clack.outro("no running instances"));
        return Some(out(text, 0));
    }
    for row in &rows {
        let pid_suffix = row.pid.map(|pid| format!(" (PID: {})", js_number_to_string(pid))).unwrap_or_default();
        let protection = format!("password: {}", password_label(row.password_protected));
        let detail = match row.launch_mode {
            Some(mode) => format!("mode: {mode}; {protection}"),
            None => protection,
        };
        let port = js_number_to_string(row.port);
        if row.desktop {
            text.push_str(&clack.log(Symbol::Info, &format!("desktop app on port {port}{pid_suffix}\n{detail}")));
        } else {
            text.push_str(&clack.log(Symbol::Success, &format!("port {port}{pid_suffix}\n{detail}")));
        }
    }
    text.push_str(&clack.outro(&format!("{} running runtime(s)", rows.len())));
    Some(out(text, 0))
}

// ── logs ────────────────────────────────────────────────────────────────────────────────────

/// What `logs` keeps following after it printed the tail: one log per target, polled every 400 ms
/// until SIGINT or SIGTERM (`followFile`).
#[derive(Debug, PartialEq, Eq)]
pub struct Follow {
    pub targets: Vec<(String, PathBuf)>,
    /// `[<port>] ` before each line.
    pub prefix: bool,
}

/// `daemonLogPath(getLogsDir(), port, { recordPath, exists: fs.existsSync })`.
fn log_path(data_root: &Path, port: f64, record: &Path) -> PathBuf {
    let logs = data_root.join("logs");
    let port = js_number_to_string(port);
    let canonical = logs.join(format!("devryan-{port}.log"));
    let legacy = logs.join(format!("openchamber-{port}.log"));
    let exists = |path: &Path| fs::metadata(path).is_ok();
    let from_legacy_record = record.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("openchamber-"));
    if from_legacy_record && exists(&legacy) {
        return legacy;
    }
    if exists(&canonical) || !exists(&legacy) { canonical } else { legacy }
}

/// `readTailLines(path, count)`; `Err` is the message of what `readFileSync` throws.
fn read_tail_lines(path: &Path, count: f64) -> Result<Vec<String>, String> {
    if fs::metadata(path).is_err() {
        return Ok(Vec::new());
    }
    let bytes = match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => return Err(fs_error_message(libc::EISDIR, "read", None)),
        _ => fs::read(path).map_err(|e| fs_error(&e, "open", Some(path)))?,
    };
    let text = String::from_utf8_lossy(&bytes);
    let parts: Vec<&str> = text.split('\n').collect();
    let last = parts.len() - 1;
    let mut lines: Vec<String> = parts
        .iter()
        .enumerate()
        .map(|(index, part)| if index < last { part.strip_suffix('\r').unwrap_or(part) } else { part }.to_string())
        .collect();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let start = (lines.len() as f64 - count).max(0.0);
    Ok(lines.split_off(start.min(lines.len() as f64) as usize))
}

pub(crate) fn logs(parsed: &Parsed, has_plain_flag: bool, ctx: &Context) -> Option<Answer> {
    let data_root = ctx.data_root?;
    let run_dir = discovery::run_dir(data_root)?;
    let human = !parsed.json && !parsed.quiet;
    if human && !ctx.plain_styles {
        return None;
    }
    // An error outside JSON mode is drawn by clack on a terminal without --plain.
    if !parsed.json && ctx.stdout_is_tty && !has_plain_flag {
        return None;
    }
    let records = discovery::read_records(&run_dir)?;
    discovery::make_run_dir(&run_dir);
    let running = discovery::resolve_records(records, ctx.system);
    let fail = |message: &str, stdout: String| {
        caught(message, EXIT_GENERAL_ERROR, parsed.json, has_plain_flag, ctx).map(|mut answer| {
            answer.stdout.insert_str(0, &stdout);
            answer
        })
    };
    let clack = Clack::new(ctx);
    let mut text = String::new();

    let targets: Vec<&Instance> = if parsed.all {
        if running.is_empty() {
            return fail("No running DevRyan instance found.", text);
        }
        running.iter().collect()
    } else if let Some(port) = parsed.explicit_port {
        match running.iter().find(|i| i.port == port) {
            Some(found) => vec![found],
            None => return fail(&format!("No running DevRyan instance found on port {}.", js_number_to_string(port)), text),
        }
    } else {
        let Some(latest) = discovery::latest(&running) else {
            return fail("No running DevRyan instance found.", text);
        };
        if human {
            text.push_str(&clack.log(
                Symbol::Info,
                &format!("no port specified; using latest started instance on port {}", js_number_to_string(latest.port)),
            ));
        }
        vec![latest]
    };
    let count = parsed.lines.unwrap_or(DEFAULT_TAIL_LINES);
    let follow = !parsed.no_follow;

    if parsed.json {
        if follow {
            return fail("`devryan logs --json` requires `--no-follow` for deterministic JSON output.", text);
        }
        let mut entries = Vec::new();
        for target in &targets {
            let path = log_path(data_root, target.port, &target.pid_path);
            let lines = match read_tail_lines(&path, count) {
                Ok(lines) => lines,
                Err(message) => return fail(&message, text),
            };
            entries.push(Json::Obj(vec![
                ("port", Json::Num(target.port)),
                ("logPath", Json::Str(path.to_string_lossy().into_owned())),
                ("lines", Json::Arr(lines.into_iter().map(Json::Str).collect())),
            ]));
        }
        return Some(out(print_json(vec![("status", Json::str("ok")), ("entries", Json::Arr(entries))]), 0));
    }

    let prefix = parsed.all || !human;
    if human {
        text.push_str(&clack.intro("DevRyan Logs"));
    }
    let mut followed = Vec::new();
    for target in &targets {
        let port = js_number_to_string(target.port);
        let path = log_path(data_root, target.port, &target.pid_path);
        let lines = match read_tail_lines(&path, count) {
            Ok(lines) => lines,
            Err(message) => return fail(&message, text),
        };
        if human {
            text.push_str(&clack.log(Symbol::Info, &format!("port {port}\n{}", path.to_string_lossy())));
        }
        for line in lines {
            if prefix {
                text.push_str(&format!("[{port}] {line}\n"));
            } else {
                text.push_str(&format!("{line}\n"));
            }
        }
        followed.push((port, path));
    }
    if human {
        text.push_str(&clack.outro(if follow { "following (Ctrl+C to stop)" } else { "tail complete" }));
    }
    let mut answer = out(text, 0);
    if follow {
        answer.follow = Some(Follow { targets: followed, prefix });
    }
    Some(answer)
}

/// `followFile` for every target until SIGINT or SIGTERM, then exit 0 (the original's handler
/// resolves and `main()` returns).
pub fn run_follow(plan: &Follow, stop: &dyn Fn() -> bool, write: &mut dyn FnMut(&str)) {
    struct Tail {
        position: u64,
        remainder: String,
    }
    let mut tails: Vec<Tail> = plan
        .targets
        .iter()
        .map(|(_, path)| Tail {
            position: fs::metadata(path).map_or(0, |m| m.len()),
            remainder: String::new(),
        })
        .collect();
    while !stop() {
        for ((port, path), tail) in plan.targets.iter().zip(tails.iter_mut()) {
            let Ok(meta) = fs::metadata(path) else {
                continue;
            };
            let size = meta.len();
            if size < tail.position {
                tail.position = 0;
            }
            if size == tail.position {
                continue;
            }
            let Some(chunk) = read_range(path, tail.position, size) else {
                continue;
            };
            tail.position = size;
            let text = format!("{}{}", tail.remainder, String::from_utf8_lossy(&chunk));
            let mut parts: Vec<&str> = text.split('\n').collect();
            tail.remainder = parts.pop().unwrap_or("").to_string();
            for part in parts {
                let line = part.strip_suffix('\r').unwrap_or(part);
                if plan.prefix {
                    write(&format!("[{port}] {line}\n"));
                } else {
                    write(&format!("{line}\n"));
                }
            }
        }
        for _ in 0..8 {
            if stop() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

fn read_range(path: &Path, from: u64, to: u64) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(path).ok()?;
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut buffer = vec![0u8; usize::try_from(to - from).ok()?];
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    // `fs.readSync` into a zero-filled buffer of the expected length.
    Some(buffer)
}

// ── Node's file error text ──────────────────────────────────────────────────────────────────

/// libuv's name and text for an errno, as Node's fs errors carry them.
fn errno_text(errno: i32) -> (&'static str, &'static str) {
    match errno {
        libc::EPERM => ("EPERM", "operation not permitted"),
        libc::ENOENT => ("ENOENT", "no such file or directory"),
        libc::EIO => ("EIO", "i/o error"),
        libc::EACCES => ("EACCES", "permission denied"),
        libc::EBUSY => ("EBUSY", "resource busy or locked"),
        libc::EEXIST => ("EEXIST", "file already exists"),
        libc::EXDEV => ("EXDEV", "cross-device link not permitted"),
        libc::ENOTDIR => ("ENOTDIR", "not a directory"),
        libc::EISDIR => ("EISDIR", "illegal operation on a directory"),
        libc::EINVAL => ("EINVAL", "invalid argument"),
        libc::EMFILE => ("EMFILE", "too many open files"),
        libc::EFBIG => ("EFBIG", "file too large"),
        libc::ENOSPC => ("ENOSPC", "no space left on device"),
        libc::EROFS => ("EROFS", "read-only file system"),
        libc::ELOOP => ("ELOOP", "too many symbolic links encountered"),
        libc::ENAMETOOLONG => ("ENAMETOOLONG", "name too long"),
        libc::ENOTEMPTY => ("ENOTEMPTY", "directory not empty"),
        libc::EAGAIN => ("EAGAIN", "resource temporarily unavailable"),
        _ => ("UNKNOWN", "unknown error"),
    }
}

fn fs_error_message(errno: i32, syscall: &str, path: Option<&Path>) -> String {
    let (code, text) = errno_text(errno);
    match path {
        Some(path) => format!("{code}: {text}, {syscall} '{}'", path.to_string_lossy()),
        None => format!("{code}: {text}, {syscall}"),
    }
}

/// The message of the error a `fs.*Sync` call throws: `<CODE>: <text>, <syscall> '<path>'`.
pub(crate) fn fs_error(error: &std::io::Error, syscall: &str, path: Option<&Path>) -> String {
    fs_error_message(error.raw_os_error().unwrap_or(0), syscall, path)
}

/// Same, for `renameSync`: `..., rename '<from>' -> '<to>'`.
pub(crate) fn fs_rename_error(error: &std::io::Error, from: &Path, to: &Path) -> String {
    format!("{} -> '{}'", fs_error(error, "rename", Some(from)), to.to_string_lossy())
}

// ── clack ───────────────────────────────────────────────────────────────────────────────────

pub(crate) enum Symbol {
    Info,
    Success,
    Step,
    Warn,
}

pub(crate) struct Clack {
    ascii: bool,
}

impl Clack {
    pub(crate) fn new(ctx: &Context) -> Self {
        Clack { ascii: ctx.ascii_symbols }
    }

    fn pick(&self, unicode: &'static str, ascii: &'static str) -> &'static str {
        if self.ascii { ascii } else { unicode }
    }

    fn bar(&self) -> &'static str {
        self.pick("\u{2502}", "|")
    }

    pub(crate) fn intro(&self, title: &str) -> String {
        format!("{}  {title}\n", self.pick("\u{250C}", "T"))
    }

    pub(crate) fn outro(&self, message: &str) -> String {
        format!("{}\n{}  {message}\n\n", self.bar(), self.pick("\u{2514}", "\u{2014}"))
    }

    /// `log.message(message, { symbol })` with the default spacing of one bar line.
    pub(crate) fn log(&self, symbol: Symbol, message: &str) -> String {
        let symbol = match symbol {
            Symbol::Info => self.pick("\u{25CF}", "\u{2022}"),
            Symbol::Success => self.pick("\u{25C6}", "*"),
            Symbol::Step => self.pick("\u{25C7}", "o"),
            Symbol::Warn => self.pick("\u{25B2}", "!"),
        };
        let mut lines = vec![self.bar().to_string()];
        for (index, line) in message.split('\n').enumerate() {
            let lead = if index == 0 { symbol } else { self.bar() };
            lines.push(if line.is_empty() { lead.to_string() } else { format!("{lead}  {line}") });
        }
        format!("{}\n", lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("devryan-cli-state-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn tail_lines_split_like_the_original() {
        let dir = scratch("tail");
        let file = dir.join("a.log");
        fs::write(&file, "one\r\ntwo\rx\nthree\n").expect("write");
        assert_eq!(read_tail_lines(&file, 2.0), Ok(vec!["two\rx".to_string(), "three".to_string()]));
        assert_eq!(read_tail_lines(&file, 200.0).map(|l| l.len()), Ok(3));
        assert_eq!(read_tail_lines(&dir.join("missing.log"), 5.0), Ok(Vec::new()));
        assert_eq!(read_tail_lines(&dir, 5.0), Err("EISDIR: illegal operation on a directory, read".to_string()));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn log_path_prefers_the_record_name() {
        let dir = scratch("logpath");
        let logs = dir.join("logs");
        fs::create_dir_all(&logs).expect("logs");
        let record = dir.join("run/openchamber-3000.pid");
        assert_eq!(log_path(&dir, 3000.0, &record), logs.join("devryan-3000.log"));
        fs::write(logs.join("openchamber-3000.log"), "").expect("legacy");
        assert_eq!(log_path(&dir, 3000.0, &record), logs.join("openchamber-3000.log"));
        assert_eq!(log_path(&dir, 3000.0, &dir.join("run/devryan-3000.pid")), logs.join("openchamber-3000.log"));
        fs::write(logs.join("devryan-3000.log"), "").expect("canonical");
        assert_eq!(log_path(&dir, 3000.0, &dir.join("run/devryan-3000.pid")), logs.join("devryan-3000.log"));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn follow_prints_appended_lines() {
        let dir = scratch("follow");
        let file = dir.join("devryan-3000.log");
        fs::write(&file, "old\n").expect("write");
        let plan = Follow {
            targets: vec![("3000".to_string(), file.clone())],
            prefix: true,
        };
        let mut seen = Vec::new();
        let polls = std::cell::Cell::new(0);
        let stop = || {
            polls.set(polls.get() + 1);
            if polls.get() == 2 {
                fs::write(&file, "old\nnew\r\npart").expect("append");
            }
            polls.get() > 12
        };
        run_follow(&plan, &stop, &mut |line| seen.push(line.to_string()));
        assert_eq!(seen, ["[3000] new\n"]);
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn node_error_text() {
        let error = std::io::Error::from_raw_os_error(libc::EACCES);
        assert_eq!(fs_error(&error, "open", Some(Path::new("/x"))), "EACCES: permission denied, open '/x'");
        assert_eq!(
            fs_rename_error(&error, Path::new("/a"), Path::new("/b")),
            "EACCES: permission denied, rename '/a' -> '/b'"
        );
    }
}
