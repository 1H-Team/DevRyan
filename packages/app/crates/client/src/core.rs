//! Everything the engine's thread decides, without a thread, a clock or a
//! socket: an input and the time go in, effects come out, and [`Core::due`]
//! says when time itself is the next input. `run.rs` does the effects.
//!
//! The server is the authority. A list is read after the stream says that it
//! is subscribed, never before, and read again whole whenever something may
//! have been missed: a new connection, a replay gap the server names, a
//! machine that slept, an event the engine did not take. What events bring
//! while an answer is on its way wins over that answer; for the lists the
//! engine's lifecycle revision decides it, for the rest [`Core::told`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::mem::take;
use std::sync::Arc;
use std::time::Duration;

use devryan_app_backend::Raw;
use devryan_app_lifecycle::Failure;

use crate::engine::{Engine, Refused, Value, elements, identity, member, number, parse, text};
use crate::sessions::load::{self, Settings};
use crate::sessions::rows::{self, Doing, Input as Rows, Own, Repository, normalized};
use crate::sessions::{List, Session, Sessions};
use crate::sse;

/// `GET /api/experimental/session`, as today's store pages through it.
const PAGE: usize = 200;
/// Requests at a time, so that a list of many projects does not hold up everything else.
const AT_ONCE: usize = 4;
/// The questions of recency among them (`useSidebarUserActivityHydration.ts`).
const PROMPTS_AT_ONCE: usize = 3;
const PROMPT_PAGE: usize = 50;
const PROMPT_PAGES: usize = 8;
const TRIES: u32 = 5;
const AGAIN: Duration = Duration::from_millis(500);
const AGAIN_AT_MOST: Duration = Duration::from_secs(4);
const RECONNECT: Duration = Duration::from_millis(250);
const RECONNECT_AT_MOST: Duration = Duration::from_secs(5);
/// Connections that failed in a row before a window without a list is told.
const PATIENCE: u32 = 6;
/// How long a connection may leave a window without a list before that is told: the server accepts it at once,
/// but calls it ready only when OpenCode is.
const QUIET: Duration = Duration::from_secs(20);
/// The least time between two readings nobody but a refused event asked for.
const REREAD: Duration = Duration::from_secs(5);
/// `useWorktreeDiscovery.ts`.
const REPOSITORIES: Duration = Duration::from_secs(90);
/// The wall clock ran this much further than the one that stands still while the machine sleeps.
const SLEPT: f64 = 5_000.0;
/// One frame: the least time between two snapshots.
const FRAME: Duration = Duration::from_millis(16);

/// Two clocks: one that only runs while the machine does, and the wall's in milliseconds.
#[derive(Debug, Clone, Copy, Default)]
pub struct Now {
    pub up: Duration,
    pub wall: f64,
}

pub enum Input {
    /// OpenCode is ready, or will not be.
    Started(Result<(), Failure>),
    Stream {
        connection: u64,
        news: News,
    },
    Answered {
        request: u64,
        answer: Result<Raw, Failure>,
    },
    /// A person opened something in this directory: it may be asked about from now on.
    Open(String),
    /// The person asks for another try.
    Retry,
    /// Nothing but time has passed, or somebody began to look.
    Look,
}

pub enum News {
    /// The server answered the connection with this status.
    Status(u16),
    Parts(Vec<sse::Part>),
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Start OpenCode (`Connection::start_open_code`).
    Start,
    /// Open the stream; one that is open ends first.
    Connect {
        connection: u64,
        last_event: Option<String>,
    },
    Get {
        request: u64,
        path: String,
    },
}

/// Events that did not count, by reason. Never what was in them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Skipped {
    /// No event at all.
    pub unreadable: u64,
    /// The engine did not take it.
    pub refused: u64,
    /// Nothing the list shows, known or new.
    pub other: u64,
}

#[derive(Debug, Clone)]
enum Ask {
    Settings,
    Page {
        load: u64,
        cursor: Option<String>,
    },
    Activity {
        since: u64,
    },
    Repository {
        project: String,
    },
    /// The questions or permissions of an open directory.
    Waiting {
        slice: &'static str,
        directory: String,
        since: u64,
    },
    /// When a session was last prompted, read backwards through its messages.
    Prompted {
        session: String,
        directory: String,
        revert: Option<String>,
        pages: usize,
        read: Vec<Message>,
        before: Option<String>,
        since: u64,
    },
}

/// What recency needs of a message.
#[derive(Debug, Clone)]
struct Message {
    id: String,
    user: bool,
    created: Option<f64>,
}

impl Ask {
    /// Without its answer there is no list.
    fn vital(&self) -> bool {
        matches!(self, Self::Settings | Self::Page { .. } | Self::Activity { .. })
    }

    fn path(&self) -> String {
        match self {
            Self::Settings => "/api/config/settings".into(),
            Self::Page { cursor, .. } => {
                let from = cursor.as_ref().map_or(String::new(), |cursor| format!("&cursor={}", encoded(cursor)));
                format!("/api/experimental/session?archived=true&limit={PAGE}{from}")
            }
            Self::Activity { .. } => "/api/session-activity".into(),
            Self::Repository { project } => format!("/api/git/worktrees?directory={}", encoded(project)),
            Self::Waiting { slice, directory, .. } => format!("/api/{slice}?directory={}", encoded(directory)),
            Self::Prompted {
                session, directory, before, ..
            } => {
                let from = before.as_ref().map_or(String::new(), |before| format!("&before={}", encoded(before)));
                format!(
                    "/api/session/{}/message?limit={PROMPT_PAGE}&directory={}{from}",
                    encoded(session),
                    encoded(directory)
                )
            }
        }
    }
}

/// `encodeURIComponent`.
fn encoded(text: &str) -> String {
    let plain = |byte: &u8| byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(byte);
    text.as_bytes()
        .iter()
        .map(|byte| if plain(byte) { char::from(*byte).to_string() } else { format!("%{byte:02X}") })
        .collect()
}

/// The lists on their way.
struct Load {
    number: u64,
    revision: Value,
    records: Vec<Value>,
}

enum Link {
    /// OpenCode is not started.
    Off,
    /// `ready` once the server says that nothing more is missed.
    Open {
        ready: bool,
    },
    Broken {
        until: Duration,
    },
}

pub struct Core {
    engine: Engine,
    effects: Vec<Effect>,
    before: Option<Now>,

    link: Link,
    connection: u64,
    /// Until when the connection may be neither ready nor lost.
    quiet: Duration,
    broken: u32,
    last_event: Option<String>,

    requests: u64,
    asked: HashMap<u64, (Ask, u32)>,
    waiting: VecDeque<(Ask, u32)>,
    /// To be asked again at a time.
    later: Vec<(Duration, Ask, u32)>,

    loads: u64,
    load: Option<Load>,
    loaded: bool,
    failure: Option<Failure>,
    /// When the lists were last read, and when they are to be read again.
    read: Duration,
    reread: Option<Duration>,

    settings: Option<Settings>,
    repositories: HashMap<String, Repository>,
    repositories_at: Option<Duration>,
    open: HashSet<String>,
    /// Counts events; `told` is the count at which a session's slice was last told of.
    events: u64,
    told: HashMap<(&'static str, String), u64>,
    /// The sessions whose messages were read for their recency, at which `time.updated`.
    prompts: HashMap<String, Option<f64>>,

    records: HashMap<String, (u64, Arc<Session>)>,
    active: Vec<Arc<Session>>,
    archived: Vec<Arc<Session>>,
    own: Own,
    list: Option<List>,
    skipped: Skipped,
    /// What a new snapshot has to be made for.
    stale: Stale,
    published: Duration,
    /// How long the last one took to make.
    cost: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stale {
    No,
    Marks,
    /// The store's lists may hold something the rows show.
    Records,
    Rows,
}

impl Core {
    pub fn new() -> Option<Self> {
        Some(Self {
            engine: Engine::new()?,
            effects: vec![],
            before: None,
            link: Link::Off,
            connection: 0,
            quiet: Duration::ZERO,
            broken: 0,
            last_event: None,
            requests: 0,
            asked: HashMap::new(),
            waiting: VecDeque::new(),
            later: vec![],
            loads: 0,
            load: None,
            loaded: false,
            failure: None,
            read: Duration::ZERO,
            reread: None,
            settings: None,
            repositories: HashMap::new(),
            repositories_at: None,
            open: HashSet::new(),
            events: 0,
            told: HashMap::new(),
            prompts: HashMap::new(),
            records: HashMap::new(),
            active: vec![],
            archived: vec![],
            own: Own::default(),
            list: None,
            skipped: Skipped::default(),
            stale: Stale::Rows,
            published: Duration::ZERO,
            cost: Duration::ZERO,
        })
    }

    pub fn start(&mut self) -> Vec<Effect> {
        // The settings are DevRyan's own and answer before OpenCode does.
        self.effects.push(Effect::Start);
        self.ask(Ask::Settings, 0);
        self.send();
        take(&mut self.effects)
    }

    pub fn skipped(&self) -> Skipped {
        self.skipped
    }

    pub fn handle(&mut self, now: Now, input: Input) -> Vec<Effect> {
        let slept = self.before.replace(now).is_some_and(|before| {
            let ran = (now.up.saturating_sub(before.up)).as_secs_f64() * 1000.0;
            now.wall - before.wall - ran > SLEPT
        });
        if slept && matches!(self.link, Link::Open { .. }) {
            self.connect();
        }
        match input {
            Input::Started(Ok(())) => {
                if matches!(self.link, Link::Off) {
                    self.connect();
                    self.outdate(Stale::Rows);
                }
            }
            Input::Started(Err(failure)) => self.fail(failure),
            Input::Stream { connection, news } if connection == self.connection => self.news(now, news),
            Input::Stream { .. } => {}
            Input::Answered { request, answer } => {
                if let Some((ask, tries)) = self.asked.remove(&request) {
                    self.answered(now, ask, tries, answer);
                }
            }
            Input::Open(directory) => {
                if let Some(directory) = normalized(&directory)
                    && self.open.insert(directory.clone())
                    && self.loaded
                {
                    self.ask_waiting(&directory);
                    self.ask_prompts();
                }
            }
            Input::Retry => self.retry(),
            Input::Look => {}
        }
        self.time(now);
        self.send();
        take(&mut self.effects)
    }

    /// When to come back though nothing has happened.
    pub fn due(&self, watched: bool) -> Option<Duration> {
        let link = match self.link {
            Link::Broken { until } => Some(until),
            Link::Open { ready: false } if self.unexplained() => Some(self.quiet),
            _ => None,
        };
        // Without a stream nothing is read; its subscription reads everything.
        let reread = self.reread.filter(|_| matches!(self.link, Link::Open { ready: true }));
        let publish = (watched && self.stale > Stale::No).then_some(self.published + self.spacing());
        let repositories = self.repositories_at.filter(|_| watched);
        self.later
            .iter()
            .map(|(at, ..)| *at)
            .chain(link)
            .chain(publish)
            .chain(reread)
            .chain(repositories)
            .min()
    }

    fn time(&mut self, now: Now) {
        if matches!(self.link, Link::Broken { until } if until <= now.up) {
            self.connect();
        }
        if matches!(self.link, Link::Open { ready: false }) && self.unexplained() && self.quiet <= now.up {
            // The connection stays: once OpenCode is there the list comes by itself.
            self.fail(Failure::new("opencode_not_ready", "The server answers, but its OpenCode is not ready yet."));
        }
        if self.reread.is_some_and(|at| at <= now.up) && matches!(self.link, Link::Open { ready: true }) {
            self.sync(now);
        }
        if self.repositories_at.is_some_and(|at| at <= now.up) {
            self.ask_repositories(now);
        }
        for (at, ask, tries) in take(&mut self.later) {
            if at <= now.up {
                self.waiting.push_front((ask, tries))
            } else {
                self.later.push((at, ask, tries))
            }
        }
    }

    /// The window has no list and no reason for it.
    fn unexplained(&self) -> bool {
        !self.loaded && self.failure.is_none()
    }

    // ------------------------------------------------------------ the stream

    fn connect(&mut self) {
        self.connection += 1;
        self.quiet = self.before.unwrap_or_default().up + QUIET;
        self.link = Link::Open { ready: false };
        self.effects.push(Effect::Connect {
            connection: self.connection,
            last_event: self.last_event.clone(),
        });
    }

    fn news(&mut self, now: Now, news: News) {
        match news {
            News::Status(200) => {}
            News::Status(status) => self.broke(now, Failure::new(format!("http_{status}"), "The server's event stream is not available.")),
            News::Ended => self.broke(now, Failure::new("event_stream_ended", "The connection to the server's event stream was lost.")),
            News::Parts(parts) => {
                for part in parts {
                    if let sse::Part::Event(event) = part {
                        self.event(now, event);
                    }
                }
            }
        }
    }

    fn broke(&mut self, now: Now, failure: Failure) {
        if !matches!(self.link, Link::Open { .. }) {
            return;
        }
        let pause = (RECONNECT * 2u32.saturating_pow(self.broken.min(8))).min(RECONNECT_AT_MOST);
        self.broken += 1;
        self.link = Link::Broken { until: now.up + pause };
        // Whatever is still answered was asked before the loss.
        self.load = None;
        if self.broken >= PATIENCE {
            self.fail(failure);
        }
    }

    fn event(&mut self, now: Now, event: sse::Event) {
        match event.name.as_str() {
            "devryan.subscription-ready" => {
                self.link = Link::Open { ready: true };
                self.broken = 0;
                return self.sync(now);
            }
            "devryan.replay-gap" => {
                // Before the server is ready, its word that it is does the same.
                if matches!(self.link, Link::Open { ready: true }) {
                    self.sync(now);
                }
                return;
            }
            _ => {}
        }
        if let Some(id) = event.id {
            self.last_event = Some(id);
        }
        // Parts of answers are most of what a stream carries, and nothing here shows one.
        let begins = &event.data[..event.data.len().min(4096)];
        const PART: &[u8] = b"\"payload\":{\"type\":\"message.part.";
        if begins.windows(PART.len()).any(|window| window == PART) {
            self.skipped.other += 1;
            return;
        }
        let Ok(envelope) = parse(&event.data) else {
            self.skipped.unreadable += 1;
            return self.reread_soon(now);
        };
        let payload = member(&envelope, "payload");
        let Some(kind) = text(&payload, "type") else {
            self.skipped.unreadable += 1;
            return self.reread_soon(now);
        };
        self.events += 1;
        if self.apply(now, &kind, &payload) == Err(Refused) {
            self.skipped.refused += 1;
            self.reread_soon(now);
        }
    }

    fn apply(&mut self, now: Now, kind: &str, payload: &Value) -> Result<(), Refused> {
        let properties = member(payload, "properties");
        let session = || text(&properties, "sessionID").filter(|id| !id.is_empty()).ok_or(Refused);
        let slice = match kind {
            "session.created" | "session.updated" => {
                self.engine.upsert(&properties, now.wall)?;
                self.outdate(Stale::Records);
                return Ok(());
            }
            "session.deleted" => {
                let id = text(&member(&properties, "info"), "id").map_or_else(session, Ok)?;
                self.engine.delete(&id)?;
                self.outdate(Stale::Records);
                return Ok(());
            }
            "session.status" | "session.idle" | "session.error" => "session_status",
            "permission.asked" | "permission.replied" => "permission",
            "question.asked" | "question.replied" | "question.rejected" => "question",
            "message.updated" => {
                let info = member(&properties, "info");
                if !member(&info, "role").is_str("user") {
                    self.skipped.other += 1;
                    return Ok(());
                }
                let id = text(&info, "sessionID").ok_or(Refused)?;
                self.told.insert(("session_user_activity", id), self.events);
                return self.reduce(now, kind, payload, Stale::Rows);
            }
            "message.removed" => return self.reduce(now, kind, payload, Stale::Rows),
            "server.connected" | "global.disposed" => {
                // `isRecentBoot`: the first of them comes with the connection itself.
                if now.up.saturating_sub(self.read) > REREAD {
                    self.reread_soon(now);
                }
                return Ok(());
            }
            _ => {
                self.skipped.other += 1;
                return Ok(());
            }
        };
        // An error may be of no session; then it says nothing about one.
        if kind == "session.error" && session().is_err() {
            return Ok(());
        }
        let id = session()?;
        // A state in a shape nobody knows would show as working for ever.
        if kind == "session.status" && text(&member(&properties, "status"), "type").is_none() {
            return Err(Refused);
        }
        self.told.insert((slice, id), self.events);
        self.reduce(now, kind, payload, Stale::Marks)
    }

    fn reduce(&mut self, now: Now, kind: &str, payload: &Value, stale: Stale) -> Result<(), Refused> {
        if self.engine.reduce(kind, payload, now.wall)? {
            self.outdate(stale);
        }
        Ok(())
    }

    fn outdate(&mut self, stale: Stale) {
        self.stale = self.stale.max(stale);
    }

    // ------------------------------------------------------------ reading

    fn reread_soon(&mut self, now: Now) {
        self.reread.get_or_insert(now.up.max(self.read + REREAD));
    }

    /// Reads everything the list is made of again.
    fn sync(&mut self, now: Now) {
        self.read = now.up;
        self.reread = None;
        let Ok(revision) = self.engine.revision() else { return };
        self.loads += 1;
        self.load = Some(Load {
            number: self.loads,
            revision,
            records: vec![],
        });
        let old = |ask: &Ask| ask.vital() || matches!(ask, Ask::Waiting { .. });
        self.waiting.retain(|(ask, _)| !old(ask));
        self.later.retain(|(_, ask, _)| !old(ask));
        self.asked.retain(|_, (ask, _)| !old(ask) || matches!(ask, Ask::Settings));
        self.ask(
            Ask::Page {
                load: self.loads,
                cursor: None,
            },
            0,
        );
        self.ask(Ask::Activity { since: self.events }, 0);
        if !self.asked.values().any(|(ask, _)| matches!(ask, Ask::Settings)) {
            self.ask(Ask::Settings, 0);
        }
        for directory in self.open.clone() {
            self.ask_waiting(&directory);
        }
    }

    fn retry(&mut self) {
        self.failure = None;
        self.outdate(Stale::Rows);
        self.broken = 0;
        match self.link {
            Link::Off => {
                self.effects.push(Effect::Start);
                self.ask(Ask::Settings, 0);
            }
            _ => self.connect(),
        }
    }

    fn fail(&mut self, failure: Failure) {
        if !self.loaded {
            self.failure = Some(failure);
            self.outdate(Stale::Rows);
        }
    }

    fn ask(&mut self, ask: Ask, tries: u32) {
        if ask.vital() {
            // The first page before the settings of a second reading, in the order they are asked in.
            let at = self.waiting.iter().take_while(|(ask, _)| ask.vital()).count();
            self.waiting.insert(at, (ask, tries));
        } else {
            self.waiting.push_back((ask, tries));
        }
    }

    fn ask_waiting(&mut self, directory: &str) {
        for slice in ["question", "permission"] {
            self.ask(
                Ask::Waiting {
                    slice,
                    directory: directory.into(),
                    since: self.events,
                },
                0,
            );
        }
    }

    fn ask_repositories(&mut self, now: Now) {
        self.repositories_at = Some(now.up + REPOSITORIES);
        let projects: Vec<String> = self
            .settings
            .iter()
            .flat_map(|settings| &settings.projects)
            .filter_map(|project| normalized(&project.path))
            .collect();
        self.waiting.retain(|(ask, _)| !matches!(ask, Ask::Repository { .. }));
        for project in projects {
            self.ask(Ask::Repository { project }, 0);
        }
    }

    /// The recency of the open directories' sessions, for those not known at their present state.
    fn ask_prompts(&mut self) {
        let lists = self.engine.lists();
        for record in &lists.active {
            let Some(id) = text(record, "id") else { continue };
            let directory = text(record, "directory").as_deref().and_then(normalized);
            let Some(directory) = directory.filter(|directory| self.open.contains(directory)) else {
                continue;
            };
            let updated = number(&member(&member(record, "time"), "updated"));
            if text(record, "parentID").is_some_and(|parent| !parent.is_empty()) || self.prompts.get(&id) == Some(&updated) {
                continue;
            }
            self.prompts.insert(id.clone(), updated);
            let revert = text(&member(record, "revert"), "messageID");
            let ask = Ask::Prompted {
                session: id,
                directory,
                revert,
                pages: 0,
                read: vec![],
                before: None,
                since: self.events,
            };
            self.ask(ask, 0);
        }
    }

    fn send(&mut self) {
        let prompts = |ask: &Ask| matches!(ask, Ask::Prompted { .. });
        let mut index = 0;
        while self.asked.len() < AT_ONCE && index < self.waiting.len() {
            if prompts(&self.waiting[index].0) && self.asked.values().filter(|(ask, _)| prompts(ask)).count() >= PROMPTS_AT_ONCE {
                index += 1;
                continue;
            }
            let Some((ask, tries)) = self.waiting.remove(index) else { break };
            self.requests += 1;
            self.effects.push(Effect::Get {
                request: self.requests,
                path: ask.path(),
            });
            self.asked.insert(self.requests, (ask, tries));
        }
    }

    fn answered(&mut self, now: Now, ask: Ask, tries: u32, answer: Result<Raw, Failure>) {
        if matches!(ask, Ask::Page { load, .. } if self.load.as_ref().is_none_or(|now| now.number != load)) {
            return;
        }
        let (failure, again) = match answer {
            Ok(raw) if (200..300).contains(&raw.status) => match parse(&raw.body) {
                Ok(body) => match self.take(now, ask.clone(), &body, raw.next_cursor) {
                    Ok(()) => return,
                    Err(Refused) => (Failure::new("local_service_answer_invalid", "The server's answer could not be read."), false),
                },
                Err(Refused) => (Failure::new("local_service_answer_invalid", "The server's answer could not be read."), false),
            },
            Ok(raw) => {
                let words = parse(&raw.body).ok().and_then(|body| text(&body, "error"));
                let failure = Failure::new(
                    format!("http_{}", raw.status),
                    words.unwrap_or_else(|| "The sessions could not be loaded.".into()),
                );
                (failure, raw.status >= 500 || raw.status == 429)
            }
            Err(failure) => (failure, true),
        };
        if again && tries + 1 < TRIES {
            let pause = (AGAIN * 2u32.pow(tries)).min(AGAIN_AT_MOST);
            self.later.push((now.up + pause, ask, tries + 1));
        } else if ask.vital() {
            self.fail(failure);
            // With a list on the screen it stays, and the next reading replaces it.
            self.reread = Some(now.up + REREAD);
        }
    }

    fn take(&mut self, now: Now, ask: Ask, body: &Value, next: Option<String>) -> Result<(), Refused> {
        match ask {
            Ask::Settings => {
                let settings = load::settings(body);
                if self.settings.as_ref() != Some(&settings) {
                    self.settings = Some(settings);
                    self.outdate(Stale::Rows);
                }
                if self.loaded {
                    self.ask_repositories(now);
                }
            }
            Ask::Page { load, cursor } => {
                let page = elements(body).ok_or(Refused)?;
                let ends = next.is_none() || next == cursor || page.is_empty();
                let Some(reading) = self.load.as_mut() else { return Ok(()) };
                reading.records.extend(page);
                if !ends {
                    self.ask(Ask::Page { load, cursor: next }, 0);
                    return Ok(());
                }
                let Some(reading) = self.load.take() else { return Ok(()) };
                self.engine.replace(reading.records, &reading.revision, now.wall)?;
                self.failure = None;
                self.loaded = true;
                self.outdate(Stale::Rows);
                self.ask_repositories(now);
                self.ask_prompts();
            }
            Ask::Activity { since } => {
                if body.as_object().is_none() {
                    return Err(Refused);
                }
                let working: HashMap<String, Value> = load::working(body).into_iter().collect();
                self.settle("session_status", since, |_| true, working);
            }
            Ask::Repository { project } => {
                let repository = load::repository(&project, body);
                if self.repositories.get(&project) != repository.as_ref() {
                    match repository {
                        Some(repository) => self.repositories.insert(project, repository),
                        None => self.repositories.remove(&project),
                    };
                    self.outdate(Stale::Rows);
                }
            }
            Ask::Waiting { slice, directory, since } => {
                elements(body).ok_or(Refused)?;
                let here: HashSet<String> = self
                    .engine
                    .lists()
                    .active
                    .iter()
                    .filter(|record| text(record, "directory").as_deref().and_then(normalized).as_ref() == Some(&directory))
                    .filter_map(|record| text(record, "id"))
                    .collect();
                let waiting = load::waiting(body)
                    .into_iter()
                    .map(|(session, requests)| (session, crate::engine::array(requests)))
                    .collect();
                self.settle(slice, since, |session| here.contains(session), waiting);
            }
            Ask::Prompted {
                session,
                directory,
                revert,
                mut pages,
                mut read,
                since,
                ..
            } => {
                let records = elements(body).ok_or(Refused)?;
                read.extend(records.iter().filter_map(|record| {
                    let info = member(record, "info");
                    let created = number(&member(&member(&info, "time"), "created"));
                    Some(Message {
                        id: text(&info, "id")?,
                        user: member(&info, "role").is_str("user"),
                        created,
                    })
                }));
                pages += 1;
                match last_prompt(&read, revert.as_deref()) {
                    Some(at) => {
                        let values = HashMap::from([(session.clone(), Value::Number(at))]);
                        self.settle("session_user_activity", since, |known| known == session, values);
                    }
                    None if next.is_some() && pages < PROMPT_PAGES => {
                        self.ask(
                            Ask::Prompted {
                                session,
                                directory,
                                revert,
                                pages,
                                read,
                                before: next,
                                since,
                            },
                            0,
                        );
                    }
                    None => {}
                }
            }
        }
        Ok(())
    }

    /// A slice becomes what the server answered for the sessions it spoke of, except where an event came later.
    fn settle(&mut self, slice: &'static str, since: u64, spoken_of: impl Fn(&str) -> bool, mut answer: HashMap<String, Value>) {
        for session in self.engine.holds(slice) {
            if spoken_of(&session) && !answer.contains_key(&session) && !self.told_since(slice, &session, since) {
                self.engine.put(slice, &session, None);
            }
        }
        answer.retain(|session, _| !self.told_since(slice, session, since));
        for (session, value) in answer {
            self.engine.put(slice, &session, Some(value));
        }
        self.outdate(if slice == "session_user_activity" { Stale::Rows } else { Stale::Marks });
    }

    fn told_since(&self, slice: &'static str, session: &str, since: u64) -> bool {
        self.told.get(&(slice, session.to_owned())).is_some_and(|at| *at > since)
    }

    // ------------------------------------------------------------ the snapshot

    /// Room for everything else, however long a snapshot takes to make.
    fn spacing(&self) -> Duration {
        FRAME.max(self.cost * 4)
    }

    /// The list, when it is another than the last one and a frame has passed.
    pub fn snapshot(&mut self, now: Now) -> Option<Sessions> {
        if self.stale == Stale::No || (self.published > Duration::ZERO && now.up < self.published + self.spacing()) {
            return None;
        }
        let stale = std::mem::replace(&mut self.stale, Stale::No);
        let (Some(settings), true) = (&self.settings, self.loaded) else {
            self.published = now.up;
            let waiting = if matches!(self.link, Link::Off) {
                Sessions::Starting
            } else {
                Sessions::Loading
            };
            return Some(self.failure.clone().map_or(waiting, Sessions::Failed));
        };
        let settings = (settings.home.clone(), settings.last_open.clone());
        if stale >= Stale::Records && !self.records() && stale == Stale::Records && self.list.is_some() {
            return None;
        }
        let doing = self.doing();
        let doing = |session: &str| doing.get(session).copied().unwrap_or_default();
        let list = match self.list.take() {
            Some(mut list) if stale == Stale::Marks => {
                rows::mark_all(&doing, &mut list.projects);
                list
            }
            _ => {
                let prompted = self.prompted();
                let projects = self.settings.as_ref().map_or(&[][..], |settings| &settings.projects);
                let input = Rows {
                    home: settings.0.as_deref(),
                    projects,
                    repositories: &self.repositories,
                    active: &self.active,
                    archived: &self.archived,
                    prompted: &prompted,
                    own: &self.own,
                    doing: &doing,
                };
                List {
                    projects: rows::projects(&input),
                    last_open: settings.1,
                }
            }
        };
        self.published = now.up;
        self.list = Some(list.clone());
        Some(Sessions::Ready(list))
    }

    /// How long the last snapshot took, from the thread that has a clock.
    pub fn took(&mut self, cost: Duration) {
        self.cost = cost;
    }

    /// Brings the plain records up to the store's; whether one looks different or stands elsewhere.
    fn records(&mut self) -> bool {
        let lists = self.engine.lists();
        let mut known = HashMap::with_capacity(self.records.len());
        let mut read = |engine: &mut Engine, old: &mut HashMap<String, (u64, Arc<Session>)>, records: &[Value]| -> Vec<Arc<Session>> {
            let mut out = Vec::with_capacity(records.len());
            for record in records {
                let (Some(id), Some(object)) = (text(record, "id"), identity(record)) else {
                    continue;
                };
                let kept = old.remove(&id);
                let session = match kept {
                    Some((same, session)) if same == object => session,
                    kept => {
                        let Some(session) = load::session(engine, record) else { continue };
                        match kept {
                            Some((_, before)) if *before == session => before,
                            _ => Arc::new(session),
                        }
                    }
                };
                known.insert(id, (object, session.clone()));
                out.push(session);
            }
            out
        };
        let active = read(&mut self.engine, &mut self.records, &lists.active);
        let archived = read(&mut self.engine, &mut self.records, &lists.archived);
        self.records = known;
        let same =
            |left: &[Arc<Session>], right: &[Arc<Session>]| left.len() == right.len() && left.iter().zip(right).all(|(left, right)| Arc::ptr_eq(left, right));
        let changed = !same(&active, &self.active) || !same(&archived, &self.archived);
        (self.active, self.archived) = (active, archived);
        changed
    }

    fn doing(&self) -> HashMap<String, Doing> {
        let mut doing: HashMap<String, Doing> = HashMap::new();
        for session in self.engine.holds("session_status") {
            // `isSessionWorkingFromState` with a status: anything but idle.
            let working = !member(&self.engine.held("session_status", &session), "type").is_str("idle");
            doing.entry(session).or_default().working = working;
        }
        let count = |slice, session: &str| elements(&self.engine.held(slice, session)).map_or(0, |list| list.len());
        for session in self.engine.holds("question") {
            let questions = count("question", &session);
            doing.entry(session).or_default().questions = questions;
        }
        for session in self.engine.holds("permission") {
            let permissions = count("permission", &session);
            doing.entry(session).or_default().permissions = permissions;
        }
        doing
    }

    fn prompted(&self) -> HashMap<String, f64> {
        let held = self.engine.holds("session_user_activity").into_iter();
        held.filter_map(|session| Some((session.clone(), number(&self.engine.held("session_user_activity", &session))?)))
            .collect()
    }
}

/// `fetchLastUserMessageAt`: the newest of the user's messages that a revert does not hide; nothing while the
/// reverted message is still on a page that was not read.
fn last_prompt(read: &[Message], revert: Option<&str>) -> Option<f64> {
    let at = |message: &Message| (message.created.unwrap_or_default(), message.id.clone());
    let end = match revert {
        Some(revert) => Some(at(read.iter().find(|message| message.id == revert)?)),
        None => None,
    };
    let shown = read.iter().filter(|message| message.user && end.as_ref().is_none_or(|end| at(message) < *end));
    shown
        .filter_map(|message| message.created)
        .fold(None, |last: Option<f64>, at| Some(last.map_or(at, |last| last.max(at))))
}
