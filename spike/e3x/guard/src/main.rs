//! `Contents/MacOS/DevRyan`: the bundle's main executable. It has no window and links nothing but libSystem and libiconv.
//!
//! Without an update it becomes the app (`DevRyan-app` beside it) in the same process. During an update it first forks a
//! guardian, then becomes the app. The guardian answers the installer in the app's place:
//!
//!   guardian                                     app
//!   records itself as the candidate
//!   says "recorded"                     --->     starts (only now)
//!                                       <---     says "frame" once something was drawn
//!   waits SETTLE, writes `accepted`
//!   waits for `complete`, clears the update, exits
//!
//! The app dies, says "failed" or draws nothing within FRAME_LIMIT: the guardian ends it and asks for the rollback. The
//! guardian dies: the app sees the closed channel and becomes this program again (`--devryan-guard-lost`), which asks for
//! the rollback. Both die: the next start finds the unfinished update and carries on from what is written there.
//!
//! The guardian is an orphan (forked twice), so it is no child the app would have to reap, and it never talks to
//! AppKit, so macOS does not know it as an app.
use std::io::{Read, Write};
use std::fs::File;
use std::os::fd::{AsRawFd, IntoRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use e3x_update::{self as update, Fail, Log, Sealed};
use serde_json::{Map, Value, json};

const FRAME_LIMIT: Duration = Duration::from_secs(60); // of the installer's 120 s
const SETTLE: Duration = Duration::from_secs(5);
/// The installer counts its 120 s by the wall clock, also while the Mac sleeps. When they end, its write and ours must not
/// cross: if it finds the record changed in that moment, it gives up for good. From here on it has the first word.
const TOO_LATE: Duration = Duration::from_secs(90);
const STOP_LIMIT: Duration = Duration::from_secs(5);
const LOST: &str = "--devryan-guard-lost";
type Intent = Map<String, Value>;

struct Me { bundle: PathBuf, sealed: Sealed, packaged: bool, args: Vec<String>, intent: PathBuf, log: Log, started: Instant }

fn main() {
    let started = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // launchd starts the main executable with this flag when the background service was on; 0 means no restart.
    if args.iter().any(|a| a == "--runtime-service") { std::process::exit(0); }
    let code = run(started, args).unwrap_or_else(|e| { eprintln!("[e3x] {}", e.0); 78 });
    std::process::exit(code);
}

fn run(started: Instant, args: Vec<String>) -> Result<i32, Fail> {
    let (bundle, sealed, packaged) = update::own_bundle(&args)?;
    let data = update::electron_user_data()?;
    let log = Log::open(&data, "guard", started).ok_or_else(|| Fail(format!("{} is missing: this app runs only on a disposable machine", update::MARKER)))?;
    let me = Me { bundle, sealed, packaged, args, intent: data.join("updates/install-intent.json"), log, started };
        let Some(lock) = only_one(&data)? else { me.log.event("second-start", Value::Null); return Ok(0); };
    if me.args.iter().any(|a| a == LOST) { return me.take_back(&lock); }
    match update::load(&me.intent) {
        Ok(None) => {}
        Ok(Some(intent)) => if let Some(code) = me.unfinished(&intent, &lock)? { return Ok(code); },
        // A record nobody can read is no reason to keep the app from starting.
        Err(e) => me.log.event("intent-unreadable", json!(e.0)),
    }
    me.become_app(None, &lock)
}

/// One app per data folder, by a lock that macOS drops with its last holder; the file itself means nothing.
fn only_one(data: &Path) -> Result<Option<File>, Fail> {
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(data.join("app.lock"))?;
    // SAFETY: flock on a descriptor this function owns.
    Ok((unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).then_some(file))
}

/// Forks twice; true in the grandchild, which launchd owns and which does not hold the one-app lock.
fn orphan(lock: &File) -> Result<bool, Fail> {
    // SAFETY: this process has one thread and uses no framework that minds a fork; the middle process only ends.
    unsafe {
        let first = libc::fork();
        if first < 0 { return Err(std::io::Error::last_os_error().into()); }
        if first > 0 { libc::waitpid(first, std::ptr::null_mut(), 0); return Ok(false); }
        libc::setsid();
        match libc::fork() { 0 => {} pid => libc::_exit(i32::from(pid < 0)) }
        libc::close(lock.as_raw_fd());
    }
    Ok(true)
}

fn say(mut to: &UnixStream, word: &str) { let _ = to.write_all(format!("{word}\n").as_bytes()); }

impl Me {
    fn nonce(&self) -> Option<&str> { self.args.iter().find_map(|a| a.strip_prefix("--devryan-update-attempt=")) }
    fn trash(&self) -> PathBuf { PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".Trash") }
    fn limit(&self, key: &str, usual: Duration) -> Duration {
        if self.packaged { return usual; }
        std::env::var(key).ok().and_then(|v| v.parse().ok()).map_or(usual, Duration::from_millis)
    }
    /// The case that kills this program at one place, to show what the other side makes of it.
    fn die_at(&self, stage: &str) {
        if self.sealed.kill.as_deref() != Some(stage) { return; }
        self.log.event("killed", json!(stage));
        // SAFETY: ends this process.
        unsafe { libc::kill(libc::getpid(), libc::SIGKILL); }
    }

    /// Becomes the app in this process: macOS registered this one, so the Dock and `open` see a single app.
    fn become_app(&self, channel: Option<UnixStream>, lock: &File) -> Result<i32, Fail> {
        let exe = std::env::current_exe()?;
        let app = if self.packaged { exe.with_file_name("DevRyan-app") } else { PathBuf::from(std::env::var_os("E3X_APP").ok_or_else(|| Fail("E3X_APP is missing".into()))?) };
        let mut command = Command::new(app);
        command.args(self.args.iter().filter(|a| *a != LOST)).env_remove("DEVRYAN_GUARD_FD").env("DEVRYAN_GUARD", exe).env("DEVRYAN_LOCK_FD", lock.as_raw_fd().to_string());
        // SAFETY: the lock goes over to the app, which holds it until it ends, however it ends.
        unsafe { libc::fcntl(lock.as_raw_fd(), libc::F_SETFD, 0); }
        if let Some(channel) = channel {
            let fd = channel.into_raw_fd();
            // SAFETY: the descriptor is ours and stays open for the app.
            unsafe { libc::fcntl(fd, libc::F_SETFD, 0); }
            command.env("DEVRYAN_GUARD_FD", fd.to_string());
        }
        self.log.event("become-app", json!({ "afterUs": self.started.elapsed().as_micros() as u64 }));
        Err(command.exec().into())
    }

    /// An update is on record. None: it is no longer in the way, start the app.
    fn unfinished(&self, intent: &Intent, lock: &File) -> Result<Option<i32>, Fail> {
        let phase = update::s(intent, "phase").unwrap_or("");
        let helper = update::recorded_alive(intent, "helper");
        let ours = update::s(intent, "target").map(Path::new) == Some(&self.bundle) && update::is_recorded(intent, "candidateIdentity", &self.bundle);
        self.log.event("unfinished", json!({ "phase": phase, "helper": helper, "ours": ours }));
        match phase {
            "complete" | "rolled-back" | "aborted" => { self.clear(intent); Ok(None) }
            // Somebody installed this app by hand over a stuck update: that settles it.
            _ if !helper && !ours => { self.clear(intent); Ok(None) }
            "accepted" if helper => { self.clear_later(lock)?; Ok(None) }
            "accepted" => { self.clear(intent); Ok(None) }
            "launching" if ours => self.guarded_start(intent, !helper, lock).map(Some),
            // The app failed and nobody could say so: this start says it, and the old version comes back.
            "rollback-requested" if helper => {
                if intent.get("candidateStopped") != Some(&json!(true)) && !update::recorded_alive(intent, "candidate") {
                    update::roll_back(&self.intent, update::s(intent, "nonce").unwrap_or(""))?;
                    self.log.event("answered-for-the-dead", Value::Null);
                }
                Ok(Some(0))
            }
            _ if helper => { self.log.event("installer-busy", Value::Null); Ok(Some(0)) }
            // Accepted, and yet the installer gave up (see TOO_LATE): the app stays.
            "rollback-blocked" if ours && update::was_accepted(intent) => { self.clear(intent); Ok(None) }
            _ => match self.resume_rollback(intent) {
                Ok(()) => Ok(Some(0)),
                Err(e) => { self.log.event("resume-refused", json!(e.0)); Ok(None) }
            },
        }
    }

    fn clear(&self, intent: &Intent) {
        match update::clear(&self.intent, intent, &self.trash()) {
            Ok(how) => self.log.event("cleared", json!(how)),
            Err(e) => self.log.event("clear-refused", json!(e.0)),
        }
    }

    /// The installer is dead and the update has to be undone: its own program, sealed by its hash, does it, run by the old
    /// app as at first. Once only: if that does not help, the app starts.
    fn resume_rollback(&self, intent: &Intent) -> Result<(), Fail> {
        if intent.contains_key("recoveryAttempted") { return Err(Fail("already_tried".into())); }
        let (nonce, phase) = (update::s(intent, "nonce").unwrap_or(""), update::s(intent, "phase").unwrap_or(""));
        let me = std::process::id() as i64;
        let start = update::process_start(me).ok_or_else(|| Fail("update_owner_identity_unavailable".into()))?;
        if update::i(intent, "candidatePID") != Some(me) && update::recorded_alive(intent, "candidate") || update::recorded_alive(intent, "recoveryOwner") { return Err(Fail("update_installation_pending".into())); }
        let next = update::mutate_intent(&self.intent, nonce, &[phase], json!({ "recoveryAttempted": true, "recoveryOwnerPID": me, "recoveryOwnerStart": start,
            "candidatePID": me, "candidateStart": start, "candidateStopped": true }))?;
        self.start_installer(&next)
    }

    /// `launchPrepared({ recovery: true })`: the saved installer program under the old app's Electron, run as Node.
    fn start_installer(&self, intent: &Intent) -> Result<(), Fail> {
        let folder = self.intent.with_file_name(format!("installer-{}", update::s(intent, "nonce").unwrap_or("")));
        let program = folder.join("desktop-update-install.mjs");
        let sum = Command::new("/usr/bin/shasum").args(["-a", "256"]).arg(&program).output()?.stdout;
        if update::s(intent, "installerSha256").is_none_or(|want| !sum.starts_with(want.as_bytes())) { return Err(Fail("update_installer_changed".into())); }
        let old = ["backup", "candidate"].iter().filter_map(|k| update::s(intent, k).map(PathBuf::from)).find(|p| update::is_recorded(intent, "previous", p));
        let mut command = match (self.packaged, std::env::var_os("E3X_INSTALLER")) {
            (false, Some(stand_in)) => Command::new(stand_in), // the rehearsal starts no Electron
            _ => { let mut c = Command::new(old.ok_or_else(|| Fail("update_installation_changed".into()))?.join("Contents/MacOS/DevRyan")); c.arg(&program); c }
        };
        let errors = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(folder.join("recovery.log"))?;
        command.arg("--devryan-install-intent").arg(&self.intent).stdin(Stdio::null()).stdout(Stdio::null()).stderr(errors);
        if self.packaged {
            command.env_clear().envs([("ELECTRON_RUN_AS_NODE", "1"), ("PATH", "/usr/bin:/bin"), ("LANG", "en_US.UTF-8")]);
            command.env("HOME", std::env::var_os("HOME").unwrap_or_default());
        }
        // SAFETY: setsid is async-signal-safe.
        unsafe { command.pre_exec(|| { libc::setsid(); Ok(()) }); }
        let mut child = command.spawn()?;
        // It says it is there by recording itself; then it waits for this process to end.
        let (pid, deadline) = (child.id() as i64, Instant::now() + Duration::from_secs(10));
        while Instant::now() < deadline {
            if update::load(&self.intent)?.is_some_and(|v| update::i(&v, "helperPID") == Some(pid)) { self.log.event("installer-resumed", json!(pid)); return Ok(()); }
            if child.try_wait()?.is_some() { break; }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        Err(Fail("update_installer_start_failed".into()))
    }

    fn guarded_start(&self, intent: &Intent, resumed: bool, lock: &File) -> Result<i32, Fail> {
        if self.nonce().is_some() { self.die_at("launcher"); }
        let nonce = update::s(intent, "nonce").unwrap_or("").to_string();
        let (app_end, guard_end) = UnixStream::pair()?;
        let app = std::process::id() as i32;
        if orphan(lock)? {
            drop(app_end);
            let guardian = Guardian { me: self, log: self.log.as_who("guardian"), channel: guard_end, app, nonce, resumed };
            std::process::exit(guardian.run().unwrap_or_else(|e| { guardian.log.event("guardian-failed", json!(e.0)); 1 }));
        }
        drop(guard_end);
        let mut word = [0u8; 9];
        app_end.set_read_timeout(Some(Duration::from_secs(20)))?;
        if (&app_end).read_exact(&mut word).is_ok() && &word == b"recorded\n" {
            app_end.set_read_timeout(None)?;
            return self.become_app(Some(app_end), lock);
        }
        self.take_back(lock)
    }

    /// The update is accepted and the installer still busy with it: an orphan clears it, the app need not wait.
    fn clear_later(&self, lock: &File) -> Result<(), Fail> {
        if orphan(lock)? { std::process::exit(i32::from(self.clear_when_complete(&self.log.as_who("guardian")).is_err())); }
        Ok(())
    }

    /// The installer checks both apps once more and writes `complete`; nothing needs the record or the old copy then.
    /// It may instead give up on an update that was accepted (see TOO_LATE), which takes it another 120 s.
    fn clear_when_complete(&self, log: &Log) -> Result<(), Fail> {
        let deadline = Instant::now() + Duration::from_secs(300);
        while Instant::now() < deadline {
            // SAFETY: reaps the installer if this guardian resumed it; a dead child would still count as running.
            unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG); }
            let Some(intent) = update::load(&self.intent)? else { return Ok(()) };
            let over = match update::s(&intent, "phase") {
                Some("complete") => true,
                Some("rollback-blocked") => update::was_accepted(&intent) && update::is_recorded(&intent, "candidateIdentity", &self.bundle),
                _ => false,
            };
            if over && !update::recorded_alive(&intent, "helper") {
                match update::clear(&self.intent, &intent, &self.trash()) {
                    Ok(how) => log.event("cleared", json!(how)),
                    Err(e) => log.event("clear-refused", json!(e.0)),
                }
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        log.event("complete-never-came", Value::Null);
        Ok(())
    }

    /// The guardian is gone without having accepted.
    fn take_back(&self, lock: &File) -> Result<i32, Fail> {
        self.log.event("guard-lost", Value::Null);
        let Some(intent) = update::load(&self.intent)? else { return self.become_app(None, lock) };
        if ["accepted", "complete"].contains(&update::s(&intent, "phase").unwrap_or("")) { self.clear_later(lock)?; return self.become_app(None, lock); }
        update::roll_back(&self.intent, update::s(&intent, "nonce").unwrap_or(""))?;
        self.log.event("rollback-requested", json!("guardian lost"));
        Ok(0)
    }
}

struct Guardian<'a> { me: &'a Me, log: Log, channel: UnixStream, app: i32, nonce: String, resumed: bool }

impl Guardian<'_> {
    fn run(&self) -> Result<i32, Fail> {
        let data = self.me.intent.parent().and_then(Path::parent).ok_or_else(|| Fail("user_data_invalid".into()))?;
        self.me.die_at("unrecorded");
        let mut note = |line: String| self.log.event("update", json!(line));
        let Some(startup) = update::begin_startup(data, &self.me.bundle, &self.nonce, self.resumed, &mut note)? else { say(&self.channel, "recorded"); return Ok(0) };
        let app_start = update::process_start(self.app.into());
        self.me.die_at("recorded");
        if self.resumed && let Some(intent) = update::load(&self.me.intent)? { self.me.start_installer(&intent)?; }
        say(&self.channel, "recorded");
        let began = SystemTime::now();
        let why = match self.watch(&startup, began)? { None => return self.accepted(), Some(why) => why };
        self.log.event("app-failed", json!(why));
        self.me.die_at("failed");
        self.stop_app(app_start.as_deref());
        if self.too_late(began) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while startup.phase().as_deref() == Some("launching") && Instant::now() < deadline { std::thread::sleep(Duration::from_millis(100)); }
        }
        if let Err(e) = startup.roll_back() {
            // The installer has given up for good: the app is gone, so its rollback can be resumed at once.
            let Some(intent) = update::load(&self.me.intent)? else { return Err(e) };
            if update::s(&intent, "phase") != Some("rollback-blocked") { return Err(e); }
            while update::recorded_alive(&intent, "helper") { std::thread::sleep(Duration::from_millis(100)); }
            self.me.resume_rollback(&intent)?;
        }
        self.log.event("rollback-requested", json!(why));
        Ok(5)
    }

    fn too_late(&self, began: SystemTime) -> bool {
        began.elapsed().map_or(true, |t| t >= self.me.limit("E3X_TOO_LATE_MS", TOO_LATE))
    }

    /// None: the update is accepted. Otherwise why not.
    fn watch(&self, startup: &update::Startup, since: SystemTime) -> Result<Option<&'static str>, Fail> {
        let (limit, settle) = (self.me.limit("E3X_FRAME_LIMIT_MS", FRAME_LIMIT), self.me.limit("E3X_SETTLE_MS", SETTLE));
        let (began, mut frame, mut heard) = (Instant::now(), None::<Instant>, Vec::new());
        self.channel.set_read_timeout(Some(Duration::from_millis(100)))?;
        loop {
            let mut bytes = [0u8; 64];
            match (&self.channel).read(&mut bytes) {
                Ok(0) => return Ok(Some(if frame.is_some() { "died after the first frame" } else { "died" })),
                Ok(n) => heard.extend_from_slice(&bytes[..n]),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
                Err(_) => return Ok(Some("channel broken")),
            }
            let mut quit = false;
            while let Some(end) = heard.iter().position(|b| *b == b'\n') {
                match heard.drain(..=end).collect::<Vec<_>>().as_slice() {
                    b"frame\n" => { frame.get_or_insert_with(Instant::now); self.log.event("app-drew", Value::Null); self.me.die_at("frame"); }
                    b"failed\n" => return Ok(Some("reported a failure")),
                    b"bye\n" if frame.is_some() => quit = true,
                    b"bye\n" => return Ok(Some("quit without a window")),
                    _ => {}
                }
            }
            if self.too_late(since) { return Ok(Some("too late, the Mac slept")); }
            if startup.phase().as_deref() != Some("launching") { return Ok(Some("installer gave up")); }
            // A user who quits a window that worked has not refused the update.
            if quit || frame.is_some_and(|f| f.elapsed() >= settle) {
                return Ok(startup.accept().err().map(|_| "installer gave up"));
            }
            if frame.is_none() && began.elapsed() >= limit { return Ok(Some("drew nothing in time")); }
        }
    }

    fn accepted(&self) -> Result<i32, Fail> {
        self.log.event("accepted", Value::Null);
        self.me.die_at("accepted");
        say(&self.channel, "accepted");
        self.me.clear_when_complete(&self.log)?;
        Ok(0)
    }

    fn stop_app(&self, start: Option<&str>) {
        let runs = || start.is_some() && update::process_start(self.app.into()).as_deref() == start && !is_zombie(self.app);
        for signal in [libc::SIGTERM, libc::SIGKILL] {
            if !runs() { return; }
            // SAFETY: the pid was just checked to be the app this guardian was started for.
            unsafe { libc::kill(self.app, signal); }
            let deadline = Instant::now() + STOP_LIMIT;
            while Instant::now() < deadline && runs() { std::thread::sleep(Duration::from_millis(50)); }
        }
    }
}

fn is_zombie(pid: i32) -> bool {
    Command::new("/bin/ps").args(["-p", &pid.to_string(), "-o", "stat="]).output().is_ok_and(|o| o.stdout.starts_with(b"Z"))
}
