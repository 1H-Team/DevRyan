//! One run of the backend, from the edge's start to its end.
//!
//! A thread of its own waits for whatever comes next ([`Message`]): a line of
//! the edge, the end of its output, or what the app asks for. Calls to the
//! server block, so each sequence of them has its own thread and reports back.
//! The run ends when the edge has: with one of the three ending facts, once.

use std::io::BufRead;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use devryan_app_lifecycle::{Fact, Failure, Held, Loss, Progress, QuitRisk};
use devryan_edge::sys;
use serde_json::{Value, json};

use crate::channel::{CLOSED, Desk};
use crate::process::{self, Home, Log};
use crate::{Channel, Connection, Notice};

/// How long a server may take to answer `server.stop` before the edge stops it without its consent.
const STOP_ANSWER: Duration = Duration::from_secs(25);
/// The edge's longest stop (10 s for its connections, then three times its 20 s grace) and the answer
/// above. An edge that takes longer is killed; its watchdog ends the server.
const STOP_LIMIT: Duration = Duration::from_secs(100);

/// How long a user who quits waits for `quitRisk.status`.
const RISK_ANSWER: Duration = Duration::from_secs(2);
/// How long the wait for the last server passes for a normal start.
const PREVIOUS_STAYS: Duration = Duration::from_secs(5);

/// What to start. No secret in the arguments: they are for every process to read.
#[derive(Clone, Debug)]
pub struct Config {
    /// `devryan-edge`.
    pub edge: PathBuf,
    /// The server's program and its arguments: the server itself, not a launcher that becomes it. The
    /// edge's watchdog knows the server by this command line.
    pub program: String,
    pub arguments: Vec<String>,
    /// The server's working directory; the app's own when `None`.
    pub directory: Option<PathBuf>,
    /// Added to the app's own environment, for the server. Secrets among all of them go by descriptor.
    pub environment: Vec<(String, String)>,
}

pub enum Report {
    Fact(Fact),
    /// Comes before [`Fact::Ready`].
    Connected(Connection),
    Notice(Notice),
}

type Tell = Arc<dyn Fn(Report) + Send + Sync>;

enum Message {
    Edge(Value),
    /// The edge's output ended: it has exited, or is about to.
    EdgeEnded,
    Linked(Arc<Channel>),
    /// The run cannot go on, though its edge could.
    Broken(Failure),
    Resume(u64),
    /// The phase with this number has lasted for [`PREVIOUS_STAYS`].
    Waited(u32),
    CheckQuit,
    Stop,
    Abandon,
}

/// One running (or starting, or stopping) backend.
pub struct Backend {
    messages: Sender<Message>,
}

impl Backend {
    /// Starts a run. `tell` is called from the run's threads.
    pub fn start(config: Config, tell: impl Fn(Report) + Send + Sync + 'static) -> Self {
        let (messages, inbox) = mpsc::channel();
        let own = messages.clone();
        thread::spawn(move || {
            let tell: Tell = Arc::new(tell);
            let end = match Running::start(&config, own, tell.clone()) {
                Ok(running) => running.wait(&inbox),
                Err(error) => Some(Fact::StartFailed(Failure::new(
                    "edge_start_failed",
                    format!("The local service could not be started: {error}"),
                ))),
            };
            if let Some(end) = end {
                tell(Report::Fact(end));
            }
        });
        Self { messages }
    }

    pub fn resume(&self, revision: u64) {
        let _ = self.messages.send(Message::Resume(revision));
    }
    /// Asks the server what a quit would interrupt; [`Fact::QuitRisk`] answers, whatever the server does.
    pub fn check_quit(&self) {
        let _ = self.messages.send(Message::CheckQuit);
    }
    /// Asks the server to stop. The run ends with [`Fact::Ended`].
    pub fn stop(&self) {
        let _ = self.messages.send(Message::Stop);
    }
    /// Lets the run go: the edge stops the server by itself and nothing more is told.
    pub fn abandon(&self) {
        let _ = self.messages.send(Message::Abandon);
    }
}

/// The app's answers to the server's calls.
struct AppDesk {
    tell: Tell,
}

impl Desk for AppDesk {
    fn call(&mut self, method: &str, _params: &Value) -> Option<Result<Value, Failure>> {
        (method == "restartHost").then(|| {
            (self.tell)(Report::Fact(Fact::RestartAsked));
            Ok(Value::Null)
        })
    }
    fn told(&mut self, name: &str, value: &Value) {
        if name == "desktop.notification" {
            (self.tell)(Report::Notice(Notice::read(value)));
        }
    }
}

struct Running {
    home: Home,
    edge: std::process::Child,
    log: Log,
    messages: Sender<Message>,
    tell: Tell,
    channel: Option<Arc<Channel>>,
    /// The edge's exit, for the thread that waits for its connection.
    gone: Arc<AtomicBool>,
    listen: Option<String>,
    opening: bool,
    /// How many phases the start has gone through.
    phases: u32,
    stopping: Option<Instant>,
    failure: Option<Failure>,
    loss: Option<Loss>,
    stopped: bool,
}

impl Running {
    fn start(config: &Config, messages: Sender<Message>, tell: Tell) -> std::io::Result<Self> {
        let key = sys::random_bytes(32)?;
        let home = Home::create()?;
        let listener = home.listener.try_clone()?;
        let socket = home.dir.join(devryan_edge::shell::SOCKET_NAME);
        let log = Log::default();
        let (edge, mut lines) = process::start(config, &home, &key, &log)?;
        let events = messages.clone();
        thread::spawn(move || {
            let mut line = String::new();
            while let Ok(1..) = lines.read_line(&mut line) {
                if let Ok(event) = serde_json::from_str(&line) {
                    let _ = events.send(Message::Edge(event));
                }
                line.clear();
            }
            let _ = events.send(Message::EdgeEnded);
        });
        let gone = Arc::new(AtomicBool::new(false));
        let (ended, link, mut desk) = (gone.clone(), messages.clone(), AppDesk { tell: tell.clone() });
        thread::spawn(move || match Channel::open(&listener, &key, || ended.load(Ordering::SeqCst)) {
            Ok((channel, reader)) => {
                // Nobody else connects. Without it the edge can remove the directory if this app dies.
                let _ = std::fs::remove_file(&socket);
                let _ = link.send(Message::Linked(channel.clone()));
                channel.read(reader, &mut desk);
            }
            Err(failure) => {
                let _ = link.send(Message::Broken(failure));
            }
        });
        Ok(Self {
            home,
            edge,
            log,
            messages,
            tell,
            channel: None,
            gone,
            listen: None,
            opening: false,
            phases: 0,
            stopping: None,
            failure: None,
            loss: None,
            stopped: false,
        })
    }

    /// Until the edge has exited; `None` when the app let the run go.
    fn wait(mut self, inbox: &Receiver<Message>) -> Option<Fact> {
        loop {
            // The backend's handle and this run hold senders: it never disconnects before the end.
            let message = match self.stopping {
                None => inbox.recv().ok()?,
                Some(since) => match inbox.recv_timeout(STOP_LIMIT.saturating_sub(since.elapsed())) {
                    Ok(message) => message,
                    Err(_) => {
                        let _ = self.edge.kill();
                        self.stopping = Some(Instant::now());
                        continue;
                    }
                },
            };
            match message {
                Message::Edge(event) => self.edge_said(&event),
                Message::EdgeEnded => break,
                Message::Linked(channel) => {
                    self.channel = Some(channel);
                    self.open();
                }
                Message::Broken(failure) => {
                    self.failure.get_or_insert(failure);
                    self.end_edge();
                }
                Message::Resume(revision) => self.resume(revision),
                Message::Waited(phase) if phase == self.phases && self.listen.is_none() => {
                    (self.tell)(Report::Fact(Fact::Progress(Progress::PreviousStays)));
                }
                Message::Waited(_) => {}
                Message::CheckQuit => self.check_quit(),
                Message::Stop => self.stop(),
                Message::Abandon => {
                    self.end_edge();
                    // The directory is the edge's to remove: it still uses it.
                    std::mem::forget(self.home);
                    return None;
                }
            }
        }
        let status = self.edge.wait();
        self.gone.store(true, Ordering::SeqCst);
        if let Some(channel) = &self.channel {
            channel.close();
        }
        Some(if self.stopping.is_some() {
            Fact::Ended
        } else if let Some(failure) = self.failure {
            Fact::StartFailed(failure)
        } else if self.listen.is_none() {
            let reason = self.log.refusal().unwrap_or_else(|| match status {
                Ok(status) => format!("devryan-edge ended before the server was ready ({status})"),
                Err(error) => error.to_string(),
            });
            Fact::StartFailed(Failure::new("edge_refused", reason))
        } else if self.stopped && self.loss.is_none() {
            Fact::Ended
        } else {
            Fact::Lost(self.loss.unwrap_or(Loss::Edge))
        })
    }

    fn edge_said(&mut self, event: &Value) {
        let text = |key: &str| event[key].as_str().unwrap_or_default().to_owned();
        match event["event"].as_str() {
            Some("server-phase") => {
                self.phases += 1;
                let phase = text("phase");
                if phase == "previous_server" {
                    let (number, messages) = (self.phases, self.messages.clone());
                    thread::spawn(move || {
                        thread::sleep(PREVIOUS_STAYS);
                        let _ = messages.send(Message::Waited(number));
                    });
                }
                (self.tell)(Report::Fact(Fact::Progress(Progress::Phase(phase))));
            }
            Some("start-failed") => self.failure = Some(Failure::new(text("code"), text("message"))),
            Some("ready") => {
                self.listen = Some(text("listen"));
                self.open();
            }
            Some("child-exited" | "server-unlinked") => self.loss = Some(Loss::Server),
            Some("watchdog-exited") => self.loss = Some(Loss::Edge),
            Some("stopped") => self.stopped = true,
            _ => {}
        }
    }

    /// Once the server is ready and the channel is there: signs the owner in, or finds the start held.
    fn open(&mut self) {
        let (Some(listen), Some(channel)) = (&self.listen, &self.channel) else {
            return;
        };
        if std::mem::replace(&mut self.opening, true) {
            return;
        }
        let (listen, channel, tell, messages) = (listen.clone(), channel.clone(), self.tell.clone(), self.messages.clone());
        thread::spawn(move || match open(&listen, &channel, &tell) {
            // The run is ending and says so itself.
            Err(failure) if failure.code != CLOSED => {
                let _ = messages.send(Message::Broken(failure));
            }
            _ => {}
        });
    }

    fn resume(&self, revision: u64) {
        let (Some(channel), tell) = (self.channel.clone(), self.tell.clone()) else {
            return;
        };
        thread::spawn(move || {
            tell(Report::Fact(match resume(&channel, revision) {
                Ok(()) => Fact::Resumed,
                Err(failure) if failure.code == CLOSED => return,
                Err(failure) => Fact::ResumeRefused(failure),
            }));
        });
    }

    fn check_quit(&self) {
        let (channel, tell) = (self.channel.clone(), self.tell.clone());
        thread::spawn(move || {
            let status = channel.and_then(|channel| channel.call("quitRisk.status", Value::Null, Some(RISK_ANSWER)).ok());
            tell(Report::Fact(Fact::QuitRisk(quit_risk(&status.unwrap_or_default()))));
        });
    }

    fn stop(&mut self) {
        if self.stopping.replace(Instant::now()).is_some() {
            return;
        }
        // A server that is not up yet would answer only once it is.
        let (Some(channel), Some(_)) = (self.channel.clone(), &self.listen) else {
            return self.end_edge();
        };
        thread::spawn(move || {
            if channel.call("server.stop", Value::Null, Some(STOP_ANSWER)).is_err() {
                // Refused, or it does not answer. The app is going either way: without its channel the edge
                // stops the server with a signal, and by force if that is not enough.
                channel.close();
            }
        });
    }

    /// The edge stops the server and exits, whatever it is doing.
    fn end_edge(&mut self) {
        // Not reaped yet, so the pid is still this edge's.
        if let Ok(None) = self.edge.try_wait() {
            let _ = sys::kill_pid(self.edge.id() as i32, sys::SIGTERM);
        }
    }
}

fn open(listen: &str, channel: &Arc<Channel>, tell: &Tell) -> Result<(), Failure> {
    if let Some(held) = held(&channel.call("runtimeBundle.inspect", Value::Null, None)?) {
        tell(Report::Fact(Fact::Held(held)));
        return Ok(());
    }
    tell(Report::Fact(Fact::Progress(Progress::SigningIn)));
    let session = channel.call("issueLocalOwnerSession", Value::Null, None)?;
    let session = match (session["name"].as_str(), session["value"].as_str()) {
        (Some(name), Some(value)) => Some((name.to_owned(), value.to_owned())),
        _ => None,
    };
    tell(Report::Connected(Connection::of_owner(listen, session, channel.clone())));
    tell(Report::Fact(Fact::Ready));
    Ok(())
}

/// The held start `runtimeBundle.inspect` describes, if it is one.
fn held(status: &Value) -> Option<Held> {
    (status["state"] == "held").then(|| Held {
        revision: status["revision"].as_u64().unwrap_or(0),
        can_resume: status["resumeAvailable"] == true,
    })
}

/// `buildQuitRiskSnapshot` (packages/electron/quit-risk.mjs): what cannot be read counts as a risk.
fn quit_risk(status: &Value) -> QuitRisk {
    let (tasks, tunnel) = (&status["scheduledTasks"], &status["tunnel"]);
    let verified = tasks.is_object() && status["scheduledTasksVerified"] != false && tasks["verified"] != false;
    let some = |has: &str, count: &str| {
        let count = tasks[count].as_u64().unwrap_or(0);
        (verified && (count > 0 || tasks[has] == true)).then_some(count)
    };
    QuitRisk {
        tunnel: tunnel["active"] == true,
        running: some("hasRunningScheduledTasks", "runningScheduledTasksCount"),
        pending: some("hasPendingScheduledTasks", "pendingScheduledTasksCount"),
        unverified: !verified || !tunnel.is_object(),
    }
}

/// Resumes what the user saw: a status that changed since is refused, as Electron's confirmation does.
fn resume(channel: &Channel, revision: u64) -> Result<(), Failure> {
    let status = channel.call("runtimeBundle.inspect", Value::Null, None)?;
    match held(&status) {
        Some(held) if held.revision == revision && held.can_resume => {}
        Some(held) if held.revision == revision => {
            return Err(Failure::new(
                "bundle_recovery_proof_required",
                "The original checkpoint and runtime do not verify",
            ));
        }
        _ => {
            return Err(Failure::new(
                "bundle_selection_revision_conflict",
                "The retained runtime changed since it was shown",
            ));
        }
    }
    let answer = channel.call("runtimeBundle.resume", json!({ "expectedRevision": revision }), None)?;
    if answer["state"] == "restart_required" {
        return Ok(());
    }
    Err(Failure::new("bundle_recovery_failed", "The retained runtime was not resumed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quit_is_free_only_if_the_server_says_so() {
        let idle = json!({ "scheduledTasks": { "verified": true }, "tunnel": { "active": false }, "scheduledTasksVerified": true });
        assert!(quit_risk(&idle).is_none());
        for unknown in [
            Value::Null,
            json!({ "tunnel": { "active": false } }),
            json!({ "scheduledTasks": {} }),
            json!({ "scheduledTasks": { "verified": false, "runningScheduledTasksCount": 2 }, "tunnel": {} }),
            json!({ "scheduledTasks": {}, "tunnel": {}, "scheduledTasksVerified": false }),
        ] {
            let risk = quit_risk(&unknown);
            assert!(risk.unverified && risk.running.is_none(), "{unknown}");
        }
        let busy = json!({
            "scheduledTasks": { "runningScheduledTasksCount": 2, "hasPendingScheduledTasks": true },
            "tunnel": { "active": true },
        });
        let expected = QuitRisk {
            tunnel: true,
            running: Some(2),
            pending: Some(0),
            unverified: false,
        };
        assert_eq!(quit_risk(&busy), expected);
    }
}
