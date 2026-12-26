//! The threads: the engine's own, which decides everything (`core.rs`) and
//! alone holds the engine, and the ones that wait for the server on its
//! behalf: one reads the stream, and each request has its own for as long as
//! it takes. They know no engine and decide nothing.

use std::io::Read;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use devryan_app_backend::{Connection, EventsEnd};

use crate::core::{Core, Effect, Input, News, Now, Skipped};
use crate::sessions::Sessions;
use crate::sse::Parser;
use crate::watch::{Watch, Watching};

/// The most inputs taken before a snapshot has its turn.
const BATCH: usize = 256;

enum Message {
    Input(Input),
    End,
}

/// The reader of one run's server. Dropping it ends the stream and the engine.
pub struct Client {
    tell: Sender<Message>,
    sessions: Watch<Sessions>,
    skipped: Arc<Mutex<Skipped>>,
}

impl Client {
    /// Starts OpenCode, then the stream. `wake` is called from the engine's thread after a new snapshot.
    pub fn start(connection: Connection, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (tell, inputs) = channel();
        let client = Self {
            tell: tell.clone(),
            sessions: Watch::default(),
            skipped: Arc::default(),
        };
        let (sessions, skipped) = (client.sessions.clone(), client.skipped.clone());
        thread::spawn(move || {
            // Without its families there is no engine: a build's mistake, which every test of this crate finds.
            let Some(core) = Core::new() else { return };
            let run = Run {
                core,
                connection,
                tell,
                stream: None,
                since: Instant::now(),
            };
            run.go(&inputs, &sessions, &skipped, &*wake);
        });
        client
    }

    /// The session list, for as long as the answer is kept.
    pub fn sessions(&self) -> Watching<Sessions> {
        let watching = self.sessions.subscribe();
        self.input(Input::Look);
        watching
    }

    /// Whoever calls this shows something of the directory: OpenCode is asked about it from now on, which may
    /// start the project's MCP servers.
    pub fn open(&self, directory: &str) {
        self.input(Input::Open(directory.into()));
    }

    pub fn retry(&self) {
        self.input(Input::Retry);
    }

    /// The computer slept: looks at once whether the stream is dead, instead of with the next byte.
    pub fn woke(&self) {
        self.input(Input::Look);
    }

    /// How many events did not count so far.
    pub fn skipped(&self) -> Skipped {
        *self.skipped.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn input(&self, input: Input) {
        let _ = self.tell.send(Message::Input(input));
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.tell.send(Message::End);
    }
}

struct Run {
    core: Core,
    connection: Connection,
    tell: Sender<Message>,
    stream: Option<EventsEnd>,
    since: Instant,
}

impl Run {
    fn now(&self) -> Now {
        let wall = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        Now {
            up: self.since.elapsed(),
            wall: wall.as_millis() as f64,
        }
    }

    fn go(mut self, inputs: &Receiver<Message>, sessions: &Watch<Sessions>, skipped: &Mutex<Skipped>, wake: &dyn Fn()) {
        let effects = self.core.start();
        self.perform(effects);
        loop {
            let up = self.since.elapsed();
            let first = match self.core.due(sessions.watched()) {
                Some(due) => match inputs.recv_timeout(due.saturating_sub(up)) {
                    Ok(message) => message,
                    Err(RecvTimeoutError::Timeout) => Message::Input(Input::Look),
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match inputs.recv() {
                    Ok(message) => message,
                    Err(_) => break,
                },
            };
            for message in std::iter::once(first).chain(inputs.try_iter().take(BATCH)) {
                let Message::Input(input) = message else {
                    if let Some(stream) = self.stream.take() {
                        stream.end();
                    }
                    return;
                };
                let effects = self.core.handle(self.now(), input);
                self.perform(effects);
            }
            *skipped.lock().unwrap_or_else(PoisonError::into_inner) = self.core.skipped();
            if !sessions.watched() {
                continue;
            }
            let began = Instant::now();
            if let Some(snapshot) = self.core.snapshot(self.now()) {
                sessions.publish(snapshot);
                self.core.took(began.elapsed());
                wake();
            }
        }
    }

    fn perform(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            let (connection, tell) = (self.connection.clone(), self.tell.clone());
            let tell = move |input| tell.send(Message::Input(input)).is_ok();
            match effect {
                Effect::Start => {
                    thread::spawn(move || tell(Input::Started(connection.start_open_code())));
                }
                Effect::Get { request, path } => {
                    thread::spawn(move || {
                        tell(Input::Answered {
                            request,
                            answer: connection.get_raw(&path),
                        })
                    });
                }
                Effect::Connect {
                    connection: number,
                    last_event,
                } => {
                    let (open, end) = connection.events(last_event);
                    if let Some(before) = self.stream.replace(end) {
                        before.end();
                    }
                    thread::spawn(move || {
                        let news = |news| tell(Input::Stream { connection: number, news });
                        if let Ok(events) = open()
                            && news(News::Status(events.status))
                            && events.status == 200
                        {
                            read(events.body, news);
                        }
                        news(News::Ended)
                    });
                }
            }
        }
    }
}

/// Reads until the connection ends, whichever side ends it.
fn read(mut body: Box<dyn Read + Send>, news: impl Fn(News) -> bool) {
    let (mut parser, mut bytes) = (Parser::default(), vec![0; 64 * 1024]);
    while let Ok(count @ 1..) = body.read(&mut bytes) {
        let mut parts = vec![];
        let whole = parser.read(&bytes[..count], |part| parts.push(part));
        // An empty batch would only wake the engine's thread; a heartbeat shall, it is how a machine that slept is noticed.
        if (!parts.is_empty() && !news(News::Parts(parts))) || whole.is_err() {
            return;
        }
    }
}
