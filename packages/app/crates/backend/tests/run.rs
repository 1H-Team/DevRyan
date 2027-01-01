//! Runs against the real edge and, behind it, the real server entry
//! (`qa/server.fixture.mjs`): what the lifecycle hears, and that nothing is left.
//!
//! Needs `node` and the built edge (`node scripts/ensure-edge-native.mjs`).

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use devryan_app_backend::{Backend, Config, Connection, Report};
use devryan_app_lifecycle::{Access, Fact, Held, Loss, Progress};

/// A launch secret of the server's: it has it, and no process shows it.
const SECRET: &str = "made-up-launch-secret";
const WAIT: Duration = Duration::from_secs(60);

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..").canonicalize().unwrap()
}

/// A home of its own, gone with every process that was started with it.
struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("devryan-app-run-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst));
        let home = std::env::temp_dir().join(name);
        std::fs::DirBuilder::new().mode(0o700).create(&home).unwrap();
        Self(home.canonicalize().unwrap())
    }
    fn config(&self, mode: &str) -> Config {
        let root = self.0.to_str().unwrap();
        let fixture = repository().join("packages/app/qa/server.fixture.mjs");
        let arguments = format!("{} {root} {mode}", fixture.display());
        Config {
            edge: repository().join("packages/web/server/lib/edge/native/devryan-edge"),
            program: "node".into(),
            arguments: arguments.split(' ').map(str::to_owned).collect(),
            directory: Some(self.0.clone()),
            environment: vec![("HOME".into(), root.into()), ("ACME_TOKEN".into(), SECRET.into())],
        }
    }
    /// The processes started with this home: the edge, its watchdog and the server.
    fn processes(&self) -> Vec<(i32, String)> {
        let listed = Command::new("/bin/ps").args(["-ww", "-axo", "pid=,command="]).output().unwrap();
        let root = self.0.to_str().unwrap();
        String::from_utf8_lossy(&listed.stdout)
            .lines()
            .filter(|line| line.contains(root))
            .filter_map(|line| {
                line.trim_start()
                    .split_once(' ')
                    .map(|(pid, command)| (pid.parse().unwrap(), command.to_owned()))
            })
            .collect()
    }
    /// What each of them was started with, as any process of this user can read it.
    fn assert_shows_no_secret(&self) {
        let processes = self.processes();
        assert!(processes.len() >= 3, "{processes:?}");
        for (pid, _) in processes {
            let shown = Command::new("/bin/ps")
                .args(["-Eww", "-o", "command=", "-p", &pid.to_string()])
                .output()
                .unwrap();
            assert!(!String::from_utf8_lossy(&shown.stdout).contains(SECRET), "process {pid} shows a secret");
        }
    }
    /// Kills the process whose command line begins with this program.
    fn kill(&self, program: &str) {
        let processes = self.processes();
        let (pid, _) = processes
            .iter()
            .find(|(_, command)| command.starts_with(program))
            .unwrap_or_else(|| panic!("no {program} in {processes:?}"));
        assert!(Command::new("/bin/kill").args(["-KILL", &pid.to_string()]).status().unwrap().success());
    }
    fn assert_empty(&self) {
        let since = Instant::now();
        while !self.processes().is_empty() {
            assert!(since.elapsed() < WAIT, "still running: {:?}", self.processes());
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        // Only a failed test leaves any; they are this test's own.
        for (pid, _) in self.processes() {
            let _ = Command::new("/bin/kill").args(["-KILL", &pid.to_string()]).status();
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Run {
    backend: Backend,
    reports: Receiver<Report>,
    phases: Vec<String>,
    connection: Option<Connection>,
}

impl Run {
    fn start(config: Config) -> Self {
        let (tell, reports) = channel();
        let backend = Backend::start(config, move |report| drop(tell.send(report)));
        Self {
            backend,
            reports,
            phases: vec![],
            connection: None,
        }
    }
    /// The next fact that is no progress.
    fn fact(&mut self) -> Fact {
        loop {
            match self.reports.recv_timeout(WAIT).expect("a fact") {
                Report::Fact(Fact::Progress(Progress::Phase(phase))) => self.phases.push(phase),
                Report::Fact(Fact::Progress(_)) => {}
                Report::Connected(connection) => self.connection = Some(connection),
                Report::Notice(notice) => panic!("nothing was to be told: {notice:?}"),
                Report::Fact(fact) => return fact,
            }
        }
    }
    /// Nothing comes after the end, and the threads that could tell are gone.
    fn assert_over(self) {
        assert!(self.reports.recv_timeout(Duration::from_secs(1)).is_err());
    }
}

#[test]
fn a_start_signs_the_owner_in_and_a_stop_leaves_nothing() {
    let home = Home::new();
    let mut run = Run::start(home.config("ok"));
    assert_eq!(run.fact(), Fact::Ready);
    assert!(run.phases.contains(&"application_import".into()), "{:?}", run.phases);
    let connection = run.connection.take().unwrap();
    assert!(connection.signed_in());
    let owner = connection.get("/api/system/info").unwrap();
    assert_eq!(owner.status, 200, "{}", owner.body);
    home.assert_shows_no_secret();
    assert_eq!(std::fs::read_to_string(home.0.join("received")).unwrap(), "ACME_TOKEN");

    run.backend.stop();
    assert_eq!(run.fact(), Fact::Ended);
    assert!(connection.get("/api/system/info").is_err());
    home.assert_empty();
    run.assert_over();
}

/// What the real server calls the owner, which decides whose a page is: the same at every start, and the same as
/// when it is asked later. With accounts that work there is no owner's session: a person signs in.
#[test]
fn the_owner_has_the_name_the_server_gives_them() {
    for (mode, name) in [
        ("ok", "local-admin"),
        ("accounts-off", "2b0c8f4e-5d1a-4c3b-9e7f-1a2b3c4d5e6f"),
        ("accounts-away", "2b0c8f4e-5d1a-4c3b-9e7f-1a2b3c4d5e6f"),
    ] {
        let home = Home::new();
        for _ in 0..2 {
            let mut run = Run::start(home.config(mode));
            assert_eq!(run.fact(), Fact::Ready, "{mode}");
            let connection = run.connection.take().unwrap();
            assert_eq!(connection.owner(), Some(name), "{mode}");
            assert_eq!(connection.access(), Access::Granted(name.into()), "{mode}");
            run.backend.stop();
            assert_eq!(run.fact(), Fact::Ended, "{mode}");
        }
        home.assert_empty();
    }
}

#[test]
fn a_server_that_dies_and_an_edge_that_dies_are_each_told_and_leave_nothing() {
    let edge = repository().join("packages/web/server/lib/edge/native/devryan-edge").display().to_string();
    for (program, loss) in [("node ", Loss::Server), (edge.as_str(), Loss::Edge)] {
        let home = Home::new();
        let mut run = Run::start(home.config("ok"));
        assert_eq!(run.fact(), Fact::Ready);
        home.kill(program);
        assert_eq!(run.fact(), Fact::Lost(loss));
        home.assert_empty();
        run.assert_over();
    }
}

/// The server, the edge, or the app's end of the channel goes at each stage of a start: before the server has
/// said a word, while it reports a phase, while it takes long after one, and while it is held.
#[test]
fn whatever_dies_at_any_stage_of_a_start_is_told_once_and_leaves_nothing() {
    let edge = repository().join("packages/web/server/lib/edge/native/devryan-edge").display().to_string();
    for stage in ["silent", "previous", "ok", "held"] {
        for dies in ["node ", edge.as_str(), ""] {
            let home = Home::new();
            let mut run = Run::start(home.config(stage));
            let since = Instant::now();
            let there = |run: &mut Run| match stage {
                "silent" => home.processes().iter().any(|(_, command)| command.starts_with("node ")),
                "held" => run.fact() == Fact::Held(Held { revision: 7, can_resume: true }),
                _ => loop {
                    if let Report::Fact(Fact::Progress(Progress::Phase(_))) = run.reports.recv_timeout(WAIT).expect("a phase") {
                        break true;
                    }
                },
            };
            while !there(&mut run) {
                assert!(since.elapsed() < WAIT, "{stage}: {:?}", home.processes());
                std::thread::sleep(Duration::from_millis(5));
            }
            if dies.is_empty() {
                run.backend.abandon();
            } else {
                home.kill(dies);
                let fact = run.fact();
                let told = match &fact {
                    Fact::StartFailed(failure) => stage != "held" && !failure.code.is_empty(),
                    Fact::Lost(loss) => stage == "held" && *loss == if dies == "node " { Loss::Server } else { Loss::Edge },
                    _ => false,
                };
                assert!(told, "{stage}, {dies}: {fact:?}");
            }
            home.assert_empty();
            run.assert_over();
        }
    }
}

#[test]
fn a_start_that_fails_says_why() {
    let home = Home::new();
    let mut run = Run::start(home.config("fail bundle_rebind_failed"));
    let Fact::StartFailed(failure) = run.fact() else { panic!("no failure") };
    assert_eq!(
        (failure.code.as_str(), failure.message.as_str()),
        ("bundle_rebind_failed", "The runtime bundle does not verify")
    );
    assert_eq!(run.phases, ["bundle_artifact_verification"]);
    home.assert_empty();
    run.assert_over();

    let missing = Config {
        edge: "/nonexistent/devryan-edge".into(),
        ..home.config("ok")
    };
    assert!(matches!(Run::start(missing).fact(), Fact::StartFailed(failure) if failure.code == "edge_start_failed"));
}

#[test]
fn a_start_can_be_stopped_before_it_is_ready() {
    let home = Home::new();
    let mut run = Run::start(home.config("silent"));
    std::thread::sleep(Duration::from_millis(500));
    run.backend.stop();
    assert_eq!(run.fact(), Fact::Ended);
    home.assert_empty();
}

#[test]
fn a_run_that_is_let_go_ends_by_itself_and_tells_nothing() {
    let home = Home::new();
    let mut run = Run::start(home.config("ok"));
    assert_eq!(run.fact(), Fact::Ready);
    run.backend.abandon();
    home.assert_empty();
    run.assert_over();
}

#[test]
fn a_held_start_resumes_what_was_shown_and_the_next_start_opens() {
    let home = Home::new();
    let mut run = Run::start(home.config("held"));
    let shown = Held { revision: 7, can_resume: true };
    assert_eq!(run.fact(), Fact::Held(shown.clone()));
    run.backend.resume(6);
    assert!(matches!(run.fact(), Fact::ResumeRefused(failure) if failure.code == "bundle_selection_revision_conflict"));
    run.backend.resume(shown.revision);
    assert_eq!(run.fact(), Fact::Resumed);
    run.backend.stop();
    assert_eq!(run.fact(), Fact::Ended);
    home.assert_empty();

    let mut run = Run::start(home.config("held"));
    assert_eq!(run.fact(), Fact::Ready);
    run.backend.stop();
    assert_eq!(run.fact(), Fact::Ended);
}

#[test]
fn a_refused_resume_is_told_and_the_start_stays_held() {
    let home = Home::new();
    let mut run = Run::start(home.config("held-refused"));
    assert!(matches!(run.fact(), Fact::Held(_)));
    for _ in 0..2 {
        run.backend.resume(7);
        assert!(matches!(run.fact(), Fact::ResumeRefused(failure) if failure.code == "bundle_recovery_proof_required"));
    }
    run.backend.stop();
    assert_eq!(run.fact(), Fact::Ended);
}
