//! E3-x and RN1-d: the smallest DevRyan app without Electron that an installed DevRyan can update to: a Rune window that
//! shows its version.
//!
//! In a bundle with the guardian this is `Contents/MacOS/DevRyan-app`; it says on the channel when it has drawn or
//! failed and leaves the update to the guardian. In the control bundle it is the main executable and answers the update
//! itself, before any window or graphics code. The case is sealed in `Contents/Resources/e3x.json`:
//!
//!   accept             draws its window
//!   refuse             reports a failure
//!   hang               never becomes ready
//!   silent             opens its window but never says so (control: never touches the update)
//!   crash              aborts at once
//!   crash-late         aborts once it is known to the guardian (control: once it has recorded itself)
//!   crash-after-frame  aborts one second after its first frame
//!   no-window          finds no GPU for its window
//!
//! It touches nothing unless the user-data folder holds the file `e3x-disposable`.
mod channel;
mod window;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use channel::Channel;
use e3x_update::{self as update, Log};
use serde_json::{Value, json};

fn main() {
    let started = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // launchd starts the bundle's executable with this flag when the background service was on; 0 means no restart.
    if args.iter().any(|a| a == "--runtime-service") { std::process::exit(0); }
    let code = match run(started, &args) { Ok(code) => code, Err(e) => { eprintln!("[e3x] {e}"); 78 } };
    std::process::exit(code);
}

fn run(started: Instant, args: &[String]) -> Result<i32, String> {
    let (bundle, sealed, packaged) = update::own_bundle(args).map_err(|e| e.0)?;
    let case = sealed.case.as_str();
    if case == "crash" { std::process::abort(); }
    let channel = Channel::open();
    let data = update::electron_user_data().map_err(|e| e.0)?;
    let log = Log::open(&data, "app", started).ok_or("this app runs only on a disposable machine")?;
    let version = update::own_version(&bundle).map_err(|e| e.0)?;
    log.event("start", json!({ "case": case, "guardian": sealed.guardian, "version": version, "home": std::env::var("HOME").ok() }));
    let mut show = Show { log: log.clone(), channel, version, data: data.clone(), no_gpu: case == "no-window", inactive: !packaged, crash_after_frame: case == "crash-after-frame", silent: case == "silent" };
    if sealed.guardian {
        match case {
            "crash-late" => std::process::abort(),
            "hang" => loop { std::thread::sleep(Duration::from_secs(60)); },
            "refuse" => { show.channel.say("failed"); log.event("refused", Value::Null); return Ok(5); }
            _ => return show.window_or_wait(),
        }
    }

    if case == "silent" { show.no_gpu = false; return show.window_or_wait(); }
    let nonce = args.iter().find_map(|a| a.strip_prefix("--devryan-update-attempt="));
    if let Some(nonce) = nonce {
        let mut note = { let log = log.clone(); move |line: String| log.event("update", json!(line)) };
        match update::begin_startup(&data, &bundle, nonce, false, &mut note) {
            Ok(None) => log.event("no-update", Value::Null),
            Err(e) => { log.event("begin-refused", json!(e.0)); return Ok(3); }
            Ok(Some(startup)) => if let Some(code) = attempt(&startup, case, &log)? { return Ok(code); },
        }
    } else {
        let trash = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?).join(".Trash");
        match update::finalize(&data, &bundle, &trash) {
            Ok(phase) => log.event("finalize", json!(phase)),
            Err(e) => log.event("finalize-refused", json!(e.0)),
        }
    }
    show.window_or_wait()
}

/// The control's answer. No window, graphics or AppKit call happens before or inside this.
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

pub struct Show { log: Log, channel: Channel, version: String, data: PathBuf, no_gpu: bool, inactive: bool, crash_after_frame: bool, silent: bool }

impl Show {
    /// The first frame is on the screen.
    fn drawn(&self) {
        if !self.silent { self.channel.say("frame"); }
        if self.crash_after_frame { std::thread::spawn(|| { std::thread::sleep(Duration::from_secs(1)); std::process::abort(); }); }
    }
    /// The window is optional for the update cases: `e3x-no-window` in the user-data folder leaves it out.
    fn window_or_wait(self) -> Result<i32, String> {
        if !self.no_gpu && self.data.join("e3x-no-window").exists() {
            self.log.event("window-skipped", Value::Null);
            self.drawn();
            loop { std::thread::sleep(Duration::from_secs(60)); }
        }
        let (log, channel) = (self.log.clone(), self.channel.clone());
        match window::show(self) {
            Ok(()) => { log.event("window-closed", Value::Null); channel.say("bye"); Ok(0) }
            Err(e) => { log.event("window-failed", json!(e)); channel.say("failed"); Ok(1) }
        }
    }
}
