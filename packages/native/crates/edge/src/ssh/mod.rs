//! SSH remotes (packages/native/DOCUMENTATION.md, "SSH remotes"): the edge
//! runs the user's own `ssh`, one process per connected remote, and keeps the
//! tunnels through it. The server owns what is saved and who may ask
//! (packages/web/server/lib/ssh-remotes); it calls the edge's `ssh.*` rows.
//!
//! Each open remote has one thread: it logs in, finds or starts the DevRyan
//! server there, opens the tunnels, watches them, and connects again when the
//! connection is lost, without asking anybody anything. Whoever opens or closes the remote waits for that
//! thread. Nothing is remembered past the edge's end.

pub mod askpass;
pub mod command;
pub mod hosts;
mod plain;
pub mod process;
pub mod remote;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::shell::ShellError;
use askpass::{Ask, Desk, Log, Session};
use command::Target;
use process::{Connection, Setting};
use remote::{Forward, Found, Managed};

/// How often a lost connection is tried again before it counts as lost.
const RETRIES: u32 = 5;
/// A connection that held for this many first pauses (a minute) was a good one: the count begins anew.
const STEADY: u32 = 60;
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
/// The most remotes that may be open at once.
const MOST_OPEN: usize = 50;

/// A remote as the server wants it opened.
struct Wish {
    id: String,
    name: String,
    target: Target,
    /// The version of the server to find or start; without it only the tunnel is opened.
    managed: Option<String>,
    keep_running: bool,
    remote_port: Option<u16>,
    local_port: Option<u16>,
    bind: &'static str,
    timeout: Duration,
    forwards: Vec<Forward>,
    environment: Vec<(String, String)>,
}

impl Wish {
    fn read(params: &Value) -> Result<Self, ShellError> {
        let invalid = |what: &str| ShellError::new("ssh_remote_invalid", format!("the saved remote's {what} cannot be used"));
        let text = |name: &str| params.get(name).and_then(Value::as_str);
        let port = |name: &str| match params.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => remote::port(value).map(Some).ok_or_else(|| invalid(name)),
        };
        let remote_port = port("remotePort")?;
        let managed = match text("mode") {
            Some("managed") => Some(text("version").ok_or_else(|| invalid("version"))?.to_owned()),
            Some("external") if remote_port.is_some() => None,
            Some("external") => return Err(ShellError::new("ssh_port_missing", "a server you run yourself needs its port on the remote")),
            _ => return Err(invalid("mode")),
        };
        Ok(Self {
            id: text("id")
                .filter(|id| !id.is_empty() && id.len() <= 200)
                .ok_or_else(|| invalid("id"))?
                .to_owned(),
            name: text("name").unwrap_or_default().to_owned(),
            target: command::parse(text("command").unwrap_or_default())?,
            managed,
            keep_running: params["keepRunning"] != json!(false),
            remote_port,
            local_port: port("localPort")?,
            bind: remote::bind_host(text("bindHost")).ok_or_else(|| invalid("bindHost"))?,
            timeout: Duration::from_secs(params["timeoutSec"].as_u64().unwrap_or(60).clamp(1, 600)),
            forwards: params["forwards"]
                .as_array()
                .map(|forwards| {
                    forwards
                        .iter()
                        .map(|forward| Forward::read(forward).ok_or_else(|| invalid("forward")))
                        .collect()
                })
                .unwrap_or(Ok(Vec::new()))?,
            environment: ["PATH", "SSH_AUTH_SOCK"]
                .iter()
                .filter_map(|name| Some(((*name).to_owned(), params["environment"][*name].as_str()?.to_owned())))
                .collect(),
        })
    }
}

/// What the app shows of a remote.
#[derive(Clone, Default)]
struct Status {
    phase: &'static str,
    detail: Option<String>,
    code: Option<String>,
    local_port: Option<u16>,
    remote_port: Option<u16>,
    started_by_us: bool,
    retry: u32,
    updated_ms: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    No,
    /// As the user wants it: with the server we started, unless it keeps running.
    Close,
    /// The app is gone: whatever runs on the remote stays, and is found again.
    Leave,
}

/// Tells the app that the status of the remote with this id is another now; `ssh.status` says which.
pub type Tell = dyn Fn(&str) + Send + Sync;

struct State {
    status: Status,
    stop: Stop,
    /// How often the user opened it since its thread began, and how many of these clicks the
    /// thread has seen: it answers one at `ready` only after it looked at the connection again.
    clicks: u64,
    seen: u64,
    /// How it ended, once its thread is done.
    done: Option<Option<ShellError>>,
}

struct Remote {
    wish: Wish,
    log: Arc<Log>,
    /// Whether `ssh` may ask: from the user's own click until the remote is ready.
    may_ask: Arc<AtomicBool>,
    tell: Arc<Tell>,
    state: Mutex<State>,
    changed: Condvar,
}

impl Remote {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn is_done(&self) -> bool {
        self.lock().done.is_some()
    }
    fn wanted(&self) -> bool {
        self.lock().stop == Stop::No
    }
    fn set(&self, change: impl FnOnce(&mut Status)) {
        self.update(|state| change(&mut state.status));
    }
    fn update(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.lock();
        change(&mut state);
        state.status.updated_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64);
        self.changed.notify_all();
        drop(state);
        (self.tell)(&self.wish.id);
    }
    fn phase(&self, phase: &'static str) {
        self.set(|status| status.phase = phase);
    }
    fn stop(&self, how: Stop) {
        let mut state = self.lock();
        if state.stop == Stop::No {
            state.stop = how;
        }
        self.changed.notify_all();
    }
    fn wait(&self, until: impl Fn(&State) -> bool) -> MutexGuard<'_, State> {
        self.changed
            .wait_while(self.lock(), |state| !until(state))
            .unwrap_or_else(PoisonError::into_inner)
    }
    /// Waits as long as nobody wants it stopped, connected or looked at now.
    fn pause(&self, time: Duration) {
        let waited = self
            .changed
            .wait_timeout_while(self.lock(), time, |state| state.stop == Stop::No && state.clicks == state.seen);
        drop(waited.unwrap_or_else(PoisonError::into_inner));
    }
    /// The user wants this one, which is open or being opened; says which click it is. Unless it is
    /// ready they may be asked, and if it only looks ready, once its thread finds out.
    fn click(&self) -> u64 {
        let mut state = self.lock();
        state.clicks += 1;
        if state.status.phase != "ready" {
            self.may_ask.store(true, Ordering::SeqCst);
        }
        self.changed.notify_all();
        state.clicks
    }
    /// Whether a click waits for the thread.
    fn is_clicked(&self) -> bool {
        let state = self.lock();
        state.clicks != state.seen
    }
    /// The thread has done what the first `clicks` clicks wanted.
    fn saw(&self, clicks: u64) {
        let mut state = self.lock();
        if state.seen < clicks {
            state.seen = clicks;
            self.changed.notify_all();
        }
    }
    /// Whether `wish` is what is open. A new name is no other remote, and neither is the port that
    /// was given to this one and saved.
    fn is_as(&self, wish: &Wish) -> bool {
        let mine = &self.wish;
        (
            &mine.target,
            &mine.managed,
            mine.keep_running,
            mine.remote_port,
            mine.bind,
            mine.timeout,
            &mine.forwards,
        ) == (
            &wish.target,
            &wish.managed,
            wish.keep_running,
            wish.remote_port,
            wish.bind,
            wish.timeout,
            &wish.forwards,
        ) && (wish.local_port == mine.local_port || wish.local_port == self.lock().status.local_port)
    }
    fn status(&self) -> Value {
        let status = self.lock().status.clone();
        json!({
            "id": self.wish.id, "phase": status.phase, "detail": status.detail, "code": status.code,
            "localUrl": status.local_port.map(|port| format!("http://127.0.0.1:{port}")),
            "localPort": status.local_port, "remotePort": status.remote_port, "startedByUs": status.started_by_us,
            "retryAttempt": status.retry, "updatedAtMs": status.updated_ms,
        })
    }
}

/// The remotes of one edge.
pub struct Remotes {
    dir: PathBuf,
    messenger: PathBuf,
    /// Where the user's own SSH config is.
    home: PathBuf,
    /// The first pause before a lost connection is tried again.
    pause: Duration,
    desk: Arc<Desk>,
    tell: Arc<Tell>,
    /// Made with the first remote that is opened.
    listener: Mutex<Option<askpass::Listener>>,
    remotes: Mutex<HashMap<String, Arc<Remote>>>,
    /// Set while `remotes` is locked: from then on none is opened.
    ending: AtomicBool,
    logins: AtomicUsize,
}

/// A failure the user has to do something about: trying again by itself would only ask or fail again.
fn is_final(error: &ShellError) -> bool {
    ![
        "ssh_closed",
        "ssh_failed",
        "ssh_timeout",
        "ssh_no_server",
        "ssh_forward_failed",
        "ssh_unwatched",
    ]
    .contains(&error.code.as_str())
}

impl Remotes {
    pub fn new(dir: &Path, messenger: PathBuf, home: PathBuf, pause: Duration, ask: Box<Ask>, tell: Arc<Tell>) -> Arc<Self> {
        Arc::new(Self {
            dir: dir.to_owned(),
            messenger,
            home,
            pause,
            desk: Desk::new(ask),
            tell,
            listener: Mutex::default(),
            remotes: Mutex::default(),
            ending: AtomicBool::new(false),
            logins: AtomicUsize::new(0),
        })
    }

    fn open_remotes(&self) -> MutexGuard<'_, HashMap<String, Arc<Remote>>> {
        self.remotes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers the server's call of the row `name`.
    pub fn call(self: &Arc<Self>, name: &str, params: &Value) -> Result<Value, ShellError> {
        let id = params["id"].as_str().unwrap_or_default();
        match name {
            "ssh.check" => {
                let target = command::parse(params["command"].as_str().unwrap_or_default())?;
                Ok(json!({ "destination": target.destination, "args": target.args }))
            }
            "ssh.hosts" => Ok(hosts::import(&self.home, Path::new("/etc/ssh/ssh_config"))),
            "ssh.open" => self.open(Wish::read(params)?),
            "ssh.close" => {
                self.close(id);
                Ok(Value::Null)
            }
            "ssh.status" => Ok(self.open_remotes().values().map(|remote| remote.status()).collect()),
            "ssh.logs" => {
                let log = self.open_remotes().get(id).map(|remote| Arc::clone(&remote.log));
                let lines = log
                    .as_ref()
                    .map(|log| log.last(params["limit"].as_u64().unwrap_or(200) as usize))
                    .unwrap_or_default();
                if let Some(log) = log.filter(|_| params["clear"] == json!(true)) {
                    log.clear();
                }
                Ok(json!(lines))
            }
            _ => Err(ShellError::new("shell_unknown_method", format!("{name} is not a row of the edge's"))),
        }
    }

    /// Opens a remote, or waits for the one that is being opened. Its status once it is ready.
    /// One that is open but was saved differently since is closed first.
    fn open(self: &Arc<Self>, wish: Wish) -> Result<Value, ShellError> {
        loop {
            let open = self.open_remotes().get(&wish.id).cloned();
            match open.filter(|open| !open.is_done() && !open.is_as(&wish)) {
                Some(changed) => {
                    changed.log.add("The saved remote was changed: it is connected anew");
                    changed.stop(Stop::Close);
                    drop(changed.wait(|state| state.done.is_some()));
                }
                None => break,
            }
        }
        let (remote, click) = {
            let mut remotes = self.open_remotes();
            if self.ending.load(Ordering::SeqCst) {
                return Err(ShellError::new("ssh_cancelled", "the app is closing"));
            }
            self.listen()?;
            let known = remotes.get(&wish.id).cloned();
            match known {
                Some(open) if !open.is_done() => {
                    let click = open.click();
                    (open, click)
                }
                known => {
                    if remotes.values().filter(|remote| !remote.is_done()).count() >= MOST_OPEN {
                        return Err(ShellError::new("ssh_too_many", "too many remotes are open"));
                    }
                    let remote = Arc::new(Remote {
                        log: known.map(|known| Arc::clone(&known.log)).unwrap_or_default(),
                        wish,
                        may_ask: Arc::new(AtomicBool::new(true)),
                        tell: Arc::clone(&self.tell),
                        state: Mutex::new(State {
                            status: Status::default(),
                            stop: Stop::No,
                            clicks: 0,
                            seen: 0,
                            done: None,
                        }),
                        changed: Condvar::new(),
                    });
                    remote.phase("master_connecting");
                    let (remotes_of, running) = (Arc::clone(self), Arc::clone(&remote));
                    thread::Builder::new()
                        .name("ssh-remote".into())
                        .spawn(move || remotes_of.run(&running))
                        .map_err(|error| ShellError::new("ssh_not_started", error.to_string()))?;
                    remotes.insert(remote.wish.id.clone(), Arc::clone(&remote));
                    (remote, 0)
                }
            }
        };
        let answered = |state: &State| state.done.is_some() || (state.status.phase == "ready" && state.seen >= click);
        let outcome = remote.wait(answered).done.clone();
        match outcome {
            None => Ok(remote.status()),
            Some(error) => Err(error.unwrap_or_else(|| ShellError::new("ssh_cancelled", "connecting was cancelled"))),
        }
    }

    fn listen(&self) -> Result<(), ShellError> {
        let mut listener = self.listener.lock().unwrap_or_else(PoisonError::into_inner);
        if listener.is_none() {
            let made = askpass::listen(&self.dir, Arc::clone(&self.desk));
            *listener = Some(made.map_err(|error| ShellError::new("ssh_not_started", format!("the socket for ssh's questions: {error}")))?);
        }
        Ok(())
    }

    /// Closes a remote and waits until it is closed.
    fn close(&self, id: &str) {
        let remote = self.open_remotes().get(id).cloned();
        if let Some(remote) = remote {
            remote.stop(Stop::Close);
            drop(remote.wait(|state| state.done.is_some()));
        }
    }

    /// Closes every remote, for the edge's end; `app_quits` tells a quit from an app that is gone.
    /// The server lives a little longer and may still ask for one: it gets none.
    pub fn close_all(&self, app_quits: bool) {
        let remotes: Vec<_> = {
            let remotes = self.open_remotes();
            self.ending.store(true, Ordering::SeqCst);
            remotes.values().cloned().collect()
        };
        for remote in &remotes {
            remote.stop(if app_quits { Stop::Close } else { Stop::Leave });
        }
        for remote in &remotes {
            drop(remote.wait(|state| state.done.is_some()));
        }
        self.listener.lock().unwrap_or_else(PoisonError::into_inner).take();
    }

    /// The remote's thread, from the first login to the end.
    fn run(&self, remote: &Remote) {
        // Whoever waits for this thread must hear of its end, whatever that is.
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.keep(remote)))
            .unwrap_or_else(|_| Some(ShellError::new("ssh_failed", "the remote's thread broke off")));
        let code = ended.as_ref().map(|error| error.code.clone());
        remote::log("ssh-remote-closed", code.as_deref());
        if let Some(error) = &ended {
            remote.log.add(&error.to_string());
        }
        remote.update(|state| {
            state.status = Status {
                phase: if ended.is_some() { "error" } else { "idle" },
                detail: ended.as_ref().map(|error| error.message.clone()),
                code,
                ..Status::default()
            };
            state.done = Some(ended);
        });
    }

    /// Connects, watches, and connects again. `None` when it was closed on purpose.
    fn keep(&self, remote: &Remote) -> Option<ShellError> {
        let (mut was_ready, mut retry) = (false, 0);
        loop {
            let lost = match self.connect(remote) {
                Ok(mut connection) => {
                    was_ready = true;
                    let ready = Instant::now();
                    loop {
                        if !remote.wanted() {
                            self.leave(remote, &connection);
                            return None;
                        }
                        let clicks = remote.lock().clicks;
                        if let Some(reason) = connection.ended() {
                            // One that drops right after every success is lost all the same, unless the user wants it now.
                            if ready.elapsed() >= self.pause * STEADY || remote.is_clicked() {
                                retry = 0;
                            }
                            break reason;
                        }
                        remote.saw(clicks);
                        remote.pause(Duration::from_millis(100));
                    }
                }
                Err(_) if !remote.wanted() => return None,
                // Refused to ask, just before the user came to answer.
                Err(error) if error.code == Session::SIGN_IN_AGAIN && remote.may_ask.load(Ordering::SeqCst) => continue,
                Err(error) => error,
            };
            retry += 1;
            if !was_ready || retry > RETRIES || is_final(&lost) {
                return Some(lost);
            }
            remote.log.add(&lost.to_string());
            remote.update(|state| {
                // Clicked while it was gone but still looked ready.
                if state.clicks != state.seen {
                    remote.may_ask.store(true, Ordering::SeqCst);
                }
                state.status.phase = "degraded";
                state.status.detail = Some(lost.message.clone());
                state.status.code = Some(lost.code.clone());
                state.status.retry = retry;
            });
            remote.pause((self.pause * 2u32.pow(retry - 1)).min(LONGEST_PAUSE));
            let clicks = remote.lock().clicks;
            remote.saw(clicks);
            if !remote.wanted() {
                return None;
            }
        }
    }

    /// Before an end: stops the server we started there, unless it is to keep running.
    fn leave(&self, remote: &Remote, connection: &Connection) {
        let (stop, status) = {
            let state = remote.lock();
            (state.stop, state.status.clone())
        };
        if let (Some(version), Some(port), true) = (&remote.wish.managed, status.remote_port, status.started_by_us)
            && stop != Stop::Leave
            && !remote.wish.keep_running
        {
            let managed = Managed {
                id: remote.wish.id.clone(),
                port,
                version: version.clone(),
            };
            if !connection.stop(&managed) {
                remote.log.add("The DevRyan server on the remote could not be stopped");
            }
        }
    }

    /// One login with everything that belongs to it, up to a server that answers through the tunnel.
    fn connect(&self, remote: &Remote) -> Result<Connection, ShellError> {
        let wish = &remote.wish;
        let wanted = || remote.wanted();
        remote.phase("master_connecting");
        // Short, and never the same twice: `ssh` takes no path that is there.
        let control = self.dir.join(format!("m{}", self.logins.fetch_add(1, Ordering::SeqCst)));
        let session = Session::new(&wish.id, &wish.name, Arc::clone(&remote.log), control, Arc::clone(&remote.may_ask));
        let setting = Setting {
            dir: self.dir.clone(),
            messenger: self.messenger.clone(),
            environment: [wish.environment.clone(), vec![("HOME".into(), self.home.display().to_string())]].concat(),
            timeout: wish.timeout,
        };
        let mut connection = Connection::open(&setting, &self.desk, session, &wish.target, &wanted)?;
        let opened = self.serve_through(remote, &mut connection, &wanted);
        if opened.is_err() {
            // A server that was started for nothing; one the app has used stays.
            if remote.lock().status.local_port.is_none() {
                self.leave(remote, &connection);
            }
            // The reason may be that the connection itself is gone.
            return Err(connection
                .ended()
                .or(opened.err())
                .unwrap_or_else(|| ShellError::new("ssh_failed", "the remote could not be opened")));
        }
        Ok(connection)
    }

    fn serve_through(&self, remote: &Remote, connection: &mut Connection, wanted: &dyn Fn() -> bool) -> Result<(), ShellError> {
        let wish = &remote.wish;
        let remote_port = match (&wish.managed, wish.remote_port) {
            (Some(version), port) => self.serve_managed(remote, connection, version, port, wanted)?,
            (None, Some(port)) => port,
            (None, None) => return Err(ShellError::new("ssh_port_missing", "the server's port on the remote is not known")),
        };
        remote.set(|status| {
            status.phase = "forwarding";
            status.remote_port = Some(remote_port);
        });
        // After a lost connection the app still uses the port it was given.
        let given = remote.lock().status.local_port;
        let first = match given.or(wish.local_port) {
            Some(port) => port,
            None => remote::free_port()?,
        };
        let mut local_port = first;
        let mut opened = connection.forward(&Forward::main(wish.bind, first, remote_port), wanted);
        if opened.as_ref().is_err_and(|error| error.code == "ssh_forward_failed") && given.is_none() {
            // Something else uses the saved port today.
            local_port = remote::free_port()?;
            opened = connection.forward(&Forward::main(wish.bind, local_port, remote_port), wanted);
        }
        opened?;
        connection.wait_healthy(local_port, wanted)?;
        let mut missing = Vec::new();
        for forward in &wish.forwards {
            match connection.forward(forward, wanted) {
                Ok(()) => {}
                Err(error) if error.code == "ssh_forward_failed" => missing.push(forward.id.clone()),
                Err(error) => return Err(error),
            }
        }
        remote.update(|state| {
            // In one step: a click comes before it, and is answered by it, or finds it ready.
            remote.may_ask.store(false, Ordering::SeqCst);
            state.seen = state.clicks;
            let status = &mut state.status;
            status.phase = "ready";
            status.local_port = Some(local_port);
            status.retry = 0;
            status.code = (!missing.is_empty()).then(|| "ssh_forward_failed".into());
            status.detail = (!missing.is_empty()).then(|| format!("These tunnels could not be opened: {}", missing.join(", ")));
        });
        remote::log("ssh-remote-ready", None);
        Ok(())
    }

    /// The port of the DevRyan server on the remote: one of ours that runs, or one started now.
    fn serve_managed(&self, remote: &Remote, connection: &Connection, version: &str, port: Option<u16>, wanted: &dyn Fn() -> bool) -> Result<u16, ShellError> {
        remote.phase("server_detecting");
        let ports = port.map_or_else(|| remote::usual_ports(&remote.wish.id).to_vec(), |port| vec![port]);
        for port in ports {
            let managed = Managed {
                id: remote.wish.id.clone(),
                port,
                version: version.to_owned(),
            };
            match connection.find(&managed, wanted)? {
                Found::NotOurs => continue,
                Found::Ready => return Ok(port),
                Found::Absent => {}
            }
            remote.phase("server_starting");
            let password = self.desk.ask_server_password(&connection.session, wanted)?;
            let started = connection.start(&managed, &password, wanted);
            let mut password = password.into_bytes();
            password.fill(0);
            if started? {
                remote.set(|status| {
                    status.started_by_us = true;
                    status.remote_port = Some(port);
                });
            }
            return Ok(port);
        }
        Err(ShellError::new(
            "ssh_not_ours",
            "another program uses the remote's port; choose another one for this remote",
        ))
    }
}

/// Asks the app over its channel; the user has `ANSWER_TIME` for each answer.
pub fn ask_through(channel: &Arc<crate::shell::Channel>) -> Box<Ask> {
    let channel = Arc::downgrade(channel);
    Box::new(move |question, wanted| {
        let answer = channel.upgrade()?.call_while("ssh.ask", question, Some(askpass::ANSWER_TIME), Some(wanted));
        if let Err(error) = &answer {
            remote::log("ssh-question-unanswered", Some(&error.code));
        }
        answer.ok()
    })
}

/// Tells the app over its channel. The id only: what is saved, and who may see it, is the server's.
pub fn tell_through(channel: &Arc<crate::shell::Channel>) -> Arc<Tell> {
    let channel = Arc::downgrade(channel);
    Arc::new(move |id| {
        if let Some(channel) = channel.upgrade() {
            // An app that is gone needs no telling.
            let _ = channel.notify("sshRemotes.changed", json!({ "id": id }));
        }
    })
}
