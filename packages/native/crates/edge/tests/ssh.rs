//! SSH remotes against a stand-in `ssh` (common/standin.rs): no `sshd`, no
//! host, no key, nothing of the user's. This target has its own main
//! (harness = false) so that the same executable is also that `ssh`, the
//! messenger it asks through, the watchdog, and an edge that can be killed.

#[path = "ssh/openssh.rs"]
mod openssh;
#[path = "ssh/remotes.rs"]
mod remotes;
#[path = "common/standin.rs"]
mod standin;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use devryan_edge::ssh::askpass::{self, Desk, Log, Session};
use devryan_edge::ssh::command;
use devryan_edge::ssh::process::{Connection, Setting};
use devryan_edge::{supervise, sys};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(20);
const SECRET: &str = "made-up pass wörd";

/// A directory of this test's own, removed with everything in it.
struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!("drs-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
        for dir in ["bin", "home", "e"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), root.join("bin/ssh")).unwrap();
        Self(root)
    }
    fn plan(&self, steps: &[&str]) {
        std::fs::write(self.0.join("home/plan"), steps.join("\n")).unwrap();
    }
    /// What the stand-in wrote to `name`, a line at a time.
    fn notes(&self, name: &str) -> Vec<String> {
        let text = std::fs::read_to_string(self.0.join("home").join(name)).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }
    fn setting(&self, timeout: Duration) -> Setting {
        Setting {
            dir: self.0.join("e"),
            messenger: std::env::current_exe().unwrap(),
            environment: vec![
                ("PATH".into(), format!("relative:{}", self.0.join("bin").display())),
                ("HOME".into(), self.0.join("home").display().to_string()),
            ],
            timeout,
        }
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn eventually(what: &str, mut holds: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !holds() {
        assert!(Instant::now() < deadline, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(10));
    }
}

type Answer = fn(&Value, &dyn Fn() -> bool) -> Option<Value>;

/// One remote, and an app that answers with `answer`.
struct Rig {
    root: Root,
    desk: Arc<Desk>,
    asked: Arc<Mutex<Vec<Value>>>,
    log: Arc<Log>,
    listening: askpass::Listener,
}
impl Rig {
    fn new(steps: &[&str], answer: Answer) -> Self {
        let root = Root::new();
        root.plan(steps);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let asking = Arc::clone(&asked);
        let desk = Desk::new(Box::new(move |question, wanted| {
            asking.lock().unwrap().push(question.clone());
            answer(&question, wanted)
        }));
        let listening = askpass::listen(&root.0.join("e"), Arc::clone(&desk)).unwrap();
        Self {
            root,
            desk,
            asked,
            log: Arc::default(),
            listening,
        }
    }
    fn session(&self, id: &str) -> Arc<Session> {
        Session::new(id, &format!("Box {id}"), Arc::clone(&self.log), self.root.0.join("e").join(format!("m-{id}")))
    }
    fn open_with(&self, command: &str, timeout: Duration, wanted: &dyn Fn() -> bool) -> Result<Connection, String> {
        let target = command::parse(command).unwrap();
        Connection::open(&self.root.setting(timeout), &self.desk, self.session("one"), &target, wanted).map_err(|error| error.code)
    }
    fn open(&self) -> Result<Connection, String> {
        self.open_with("ssh me@box", WAIT, &|| true)
    }
    fn refused(&self) -> String {
        self.open().err().expect("the login fails")
    }
    fn asked(&self) -> Vec<Value> {
        self.asked.lock().unwrap().clone()
    }
}

fn never(question: &Value, _: &dyn Fn() -> bool) -> Option<Value> {
    panic!("nobody is asked, but: {question}")
}
fn secret(_: &Value, _: &dyn Fn() -> bool) -> Option<Value> {
    Some(json!({ "answer": SECRET }))
}
fn accept(_: &Value, _: &dyn Fn() -> bool) -> Option<Value> {
    Some(json!({ "accept": true }))
}

fn a_password_goes_from_the_app_to_ssh_and_nowhere_else() {
    let rig = Rig::new(&["ask me@box's password: ", "ask (me@box) Code: ", "login"], secret);
    let connection = rig.open().unwrap();
    let ask = |kind: &str, text: &str, again: bool| json!({ "id": "one", "name": "Box one", "kind": kind, "text": text, "again": again });
    assert_eq!(
        rig.asked(),
        [ask("password", "me@box's password:", false), ask("remote", "(me@box) Code:", true)]
    );
    assert_eq!(rig.root.notes("answers"), [format!("got {SECRET}"), format!("got {SECRET}")]);
    for place in ["seen", "environment"] {
        assert!(!rig.root.notes(place).concat().contains(SECRET), "{place}");
    }
    assert!(!rig.log.last(100).concat().contains(SECRET));
    let (pid, control) = (connection.pid(), connection.session.control.clone());
    assert!(control.exists());
    drop(connection);
    assert!(!sys::group_alive(pid) && !control.exists());
}

fn an_empty_answer_is_an_answer() {
    let rig = Rig::new(&["ask (me@box) Press Enter: ", "login"], |_, _| Some(json!({ "answer": "" })));
    rig.open().unwrap();
    assert_eq!(rig.root.notes("answers"), ["got "]);
}

fn what_the_edge_forces_comes_before_what_was_saved() {
    let rig = Rig::new(&["login"], never);
    drop(
        rig.open_with("ssh -p 2222 -o ConnectTimeout=9 -J hop box", Duration::from_secs(30), &|| true)
            .unwrap(),
    );
    let args: Vec<String> = rig.root.notes("seen")[0].split('\u{1f}').map(str::to_owned).collect();
    let saved = args.iter().position(|arg| arg == "-p").unwrap();
    for forced in [
        "StrictHostKeyChecking=ask",
        "PermitLocalCommand=no",
        "RemoteCommand=none",
        "ForwardAgent=no",
        "ForwardX11=no",
        "Tunnel=no",
        "ControlMaster=yes",
        "ControlPersist=no",
    ] {
        assert!(args.iter().position(|arg| arg == forced).unwrap() < saved, "{forced}");
    }
    let saved: Vec<&str> = args[saved..].iter().map(String::as_str).collect();
    assert_eq!(
        saved,
        [
            "-p",
            "2222",
            "-o",
            "ConnectTimeout=9",
            "-J",
            "hop",
            "-o",
            "ConnectTimeout=30",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "-N",
            "-T",
            "--",
            "box"
        ]
    );
    // The edge's own settings stay with the edge: only the one that names the socket goes along.
    let own: Vec<String> = rig.root.notes("environment").into_iter().filter(|line| line.starts_with("DEVRYAN_")).collect();
    assert_eq!(own, [format!("{}={}", askpass::SOCKET_ENV, rig.listening.path.display())]);
}

const UNKNOWN_HOST: &str = "ask The authenticity of host 'box (192.0.2.1)' can't be established.\\nED25519 key fingerprint is SHA256:abc+/9.\\n\
     Are you sure you want to continue connecting (yes/no/[fingerprint])? ";

fn an_unknown_host_key_is_taken_only_when_the_user_says_so() {
    let rig = Rig::new(&[UNKNOWN_HOST, "login"], accept);
    rig.open().unwrap();
    assert_eq!(rig.root.notes("answers"), ["got yes"]);
    assert_eq!(
        (&rig.asked()[0]["kind"], &rig.asked()[0]["fingerprint"]),
        (&json!("host_key"), &json!("SHA256:abc+/9"))
    );
    let others: [Answer; 4] = [
        |_, _| None,
        |_, _| Some(json!({ "accept": false })),
        |_, _| Some(json!({ "accept": "true" })),
        |_, _| Some(json!({ "answer": "yes" })),
    ];
    for answer in others {
        let rig = Rig::new(&[UNKNOWN_HOST, "wait never"], answer);
        assert_eq!(rig.refused(), "ssh_host_key_refused");
        assert_ne!(rig.root.notes("answers"), ["got yes"]);
    }
}

fn a_changed_host_key_is_refused_and_nobody_is_asked() {
    let warning = "say @    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @";
    let rig = Rig::new(&[warning, "say Host key verification failed.", "exit 255"], never);
    assert_eq!(rig.refused(), "ssh_host_key_changed");
    let rig = Rig::new(&["say me@box: Permission denied (publickey).", "exit 255"], never);
    assert_eq!(rig.refused(), "ssh_denied");
    let rig = Rig::new(&["say ssh: connect to host box port 22: Connection refused", "exit 255"], never);
    assert_eq!(rig.refused(), "ssh_failed");
    assert_eq!(rig.log.last(1), ["ssh: connect to host box port 22: Connection refused"]);
}

fn a_question_without_an_answer_ends_the_login() {
    let others: [Answer; 3] = [
        |_, _| None,
        |_, _| Some(json!({ "answer": "two\nlines" })),
        |_, _| Some(json!({ "answer": "x".repeat(2000) })),
    ];
    for answer in others {
        let rig = Rig::new(&["ask me@box's password: ", "ask me@box's password: ", "wait never"], answer);
        assert_eq!(rig.refused(), "ssh_cancelled");
        assert_eq!(rig.asked().len(), 1);
        assert!(!rig.root.notes("answers").iter().any(|line| line.starts_with("got")));
    }
}

fn after_the_login_nothing_is_asked_any_more() {
    let rig = Rig::new(&["login", "ask Enter passphrase for key '/Users/you/.ssh/id_ed25519': ", UNKNOWN_HOST], never);
    let connection = rig.open().unwrap();
    eventually("both answers", || rig.root.notes("answers").len() == 2);
    assert_eq!(rig.root.notes("answers"), ["refused", "refused"]);
    drop(connection);
}

fn a_remote_cannot_ask_without_end() {
    let steps = ["ask (me@box) Again: "; 40];
    let rig = Rig::new(&steps, secret);
    assert_eq!(rig.refused(), "ssh_too_many_questions");
    assert_eq!(rig.asked().len(), 12);
}

fn what_the_remote_writes_is_bounded_plain_text() {
    let long = format!("say {}", "x".repeat(5000));
    let prompt = format!("ask (me@box) \u{1b}]0;title\u{7}\u{202e}Code\\n\\n{} ", "y".repeat(5000));
    let rig = Rig::new(&["say \u{1b}[2Jhello\u{202e}", &long, &prompt, "flood", "wait never"], secret);
    assert_eq!(rig.open_with("box", Duration::from_secs(2), &|| true).err().unwrap(), "ssh_timeout");
    let text = rig.asked()[0]["text"].as_str().unwrap().to_owned();
    assert!(text.starts_with("(me@box) ]0;titleCode yyy") && text.chars().count() == 501, "{text}");
    let lines = rig.log.last(5000);
    assert_eq!(lines[0], "[2Jhello");
    assert!(lines.len() < 10 && lines.iter().all(|line| line.chars().count() <= 501 && !line.contains(char::is_control)));
}

fn the_time_to_answer_is_the_users() {
    let rig = Rig::new(&["ask me@box's password: ", "login"], |_, _| {
        std::thread::sleep(Duration::from_secs(3));
        Some(json!({ "answer": SECRET }))
    });
    rig.open_with("box", Duration::from_secs(2), &|| true).unwrap();
    let rig = Rig::new(&["wait never"], never);
    assert_eq!(rig.open_with("box", Duration::from_secs(1), &|| true).err().unwrap(), "ssh_timeout");
}

fn a_cancelled_login_takes_its_question_back() {
    let rig = Rig::new(&["ask me@box's password: ", "wait never"], |_, wanted| {
        eventually("the question's end", || !wanted());
        None
    });
    let begun = Instant::now();
    let code = rig.open_with("box", WAIT, &|| begun.elapsed() < Duration::from_secs(1)).err().unwrap();
    assert_eq!(code, "ssh_cancelled");
    assert_eq!(rig.asked().len(), 1);
}

fn only_a_process_of_an_ssh_we_started_is_heard() {
    let rig = Rig::new(&["login"], never);
    let _connection = rig.open().unwrap();
    let mut stranger = UnixStream::connect(&rig.listening.path).unwrap();
    // The edge may already have hung up.
    let _ = stranger.write_all(b"{\"prompt\":\"Enter passphrase for key '/k': \",\"hint\":null}\n");
    let mut answer = Vec::new();
    let _ = stranger.read_to_end(&mut answer);
    assert!(answer.is_empty());
}

fn two_remotes_ask_one_after_the_other() {
    static AT_ONCE: AtomicUsize = AtomicUsize::new(0);
    let rig = Rig::new(&["ask me@box's password: ", "login"], |question, _| {
        assert_eq!(AT_ONCE.fetch_add(1, Ordering::SeqCst), 0, "one question at a time");
        std::thread::sleep(Duration::from_millis(500));
        AT_ONCE.fetch_sub(1, Ordering::SeqCst);
        Some(json!({ "answer": question["id"] }))
    });
    let target = command::parse("box").unwrap();
    std::thread::scope(|scope| {
        for id in ["one", "two"] {
            let (rig, target) = (&rig, &target);
            scope.spawn(move || {
                Connection::open(&rig.root.setting(WAIT), &rig.desk, rig.session(id), target, &|| true)
                    .map(drop)
                    .unwrap()
            });
        }
    });
    let mut names: Vec<Value> = rig.asked().iter().map(|question| question["name"].clone()).collect();
    names.sort_by_key(Value::to_string);
    assert_eq!(names, [json!("Box one"), json!("Box two")]);
    let mut answers = rig.root.notes("answers");
    answers.sort();
    assert_eq!(answers, ["got one", "got two"]);
}

fn a_security_key_is_only_a_line_in_the_log() {
    let rig = Rig::new(&["tell Confirm user presence for key ED25519-SK", "login"], never);
    rig.open().unwrap();
    assert!(rig.log.last(10).contains(&"Confirm user presence for key ED25519-SK".to_owned()));
}

fn without_an_ssh_program_it_says_so() {
    let rig = Rig::new(&[], never);
    std::fs::remove_file(rig.root.0.join("bin/ssh")).unwrap();
    assert_eq!(rig.refused(), "ssh_missing");
}

/// An edge that opens one connection, says which, and waits to be killed.
fn doomed_edge(root: &Path) -> ! {
    let desk = Desk::new(Box::new(|_, _| None));
    let session = Session::new("one", "Box", Arc::default(), root.join("e/m-one"));
    let setting = Setting {
        dir: root.join("e"),
        messenger: std::env::current_exe().unwrap(),
        environment: vec![
            ("PATH".into(), root.join("bin").display().to_string()),
            ("HOME".into(), root.join("home").display().to_string()),
        ],
        timeout: WAIT,
    };
    let connection = Connection::open(&setting, &desk, session, &command::parse("box").unwrap(), &|| true).unwrap();
    println!("{}", connection.pid());
    std::thread::sleep(Duration::from_secs(600));
    std::process::exit(0)
}

fn an_edge_that_is_killed_leaves_no_ssh() {
    let root = Root::new();
    root.plan(&["login"]);
    let mut edge = Command::new(std::env::current_exe().unwrap())
        .arg("--doomed-edge")
        .arg(&root.0)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(edge.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let ssh: i32 = line.trim().parse().unwrap();
    assert!(sys::group_alive(ssh));
    edge.kill().unwrap();
    edge.wait().unwrap();
    eventually("the end of ssh", || !sys::group_alive(ssh));
}

macro_rules! tests {
    ($($name:path),* $(,)?) => { &[$((stringify!($name), $name as fn())),*] };
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args[0].ends_with("/ssh") || args[0] == "ssh" {
        standin::ssh(&args[1..]);
    }
    if let Some(socket) = std::env::var_os(askpass::SOCKET_ENV) {
        std::process::exit(askpass::messenger(Path::new(&socket), args.get(1).map_or("", String::as_str)).into());
    }
    match args.get(1).map(String::as_str) {
        Some("watchdog") => {
            let value = |name: &str| args[args.iter().position(|arg| arg == name).unwrap() + 1].clone();
            let grace = Duration::from_millis(value("--grace-ms").parse().unwrap());
            std::process::exit(supervise::watchdog_main(value("--pgid").parse().unwrap(), &value("--expect"), grace));
        }
        Some("--doomed-edge") => doomed_edge(Path::new(&args[2])),
        _ => {}
    }
    let filter = args.iter().skip(1).find(|arg| !arg.starts_with('-'));
    let tests: &[(&str, fn())] = tests![
        a_password_goes_from_the_app_to_ssh_and_nowhere_else,
        an_empty_answer_is_an_answer,
        what_the_edge_forces_comes_before_what_was_saved,
        an_unknown_host_key_is_taken_only_when_the_user_says_so,
        a_changed_host_key_is_refused_and_nobody_is_asked,
        a_question_without_an_answer_ends_the_login,
        after_the_login_nothing_is_asked_any_more,
        a_remote_cannot_ask_without_end,
        what_the_remote_writes_is_bounded_plain_text,
        the_time_to_answer_is_the_users,
        a_cancelled_login_takes_its_question_back,
        only_a_process_of_an_ssh_we_started_is_heard,
        two_remotes_ask_one_after_the_other,
        a_security_key_is_only_a_line_in_the_log,
        without_an_ssh_program_it_says_so,
        an_edge_that_is_killed_leaves_no_ssh,
        remotes::a_remote_without_devryan_is_told_and_not_changed,
        remotes::a_server_is_started_with_its_password_and_stopped_again,
        remotes::a_server_that_keeps_running_is_found_again,
        remotes::a_port_of_somebody_elses_is_left_alone,
        remotes::a_server_of_the_users_own_only_gets_a_tunnel,
        remotes::the_saved_forwards_are_opened_and_a_missing_one_is_named,
        remotes::a_lost_connection_comes_back_where_it_was,
        remotes::a_connection_that_stays_lost_is_given_up,
        remotes::an_answer_of_the_wrong_shape_is_refused,
        remotes::a_remote_that_is_closed_while_it_opens_leaves_nothing,
        remotes::what_the_server_sends_is_checked_again,
        remotes::hosts_and_logs_are_given_when_asked,
        openssh::openssh_logs_in_with_a_password_and_opens_the_tunnel,
        openssh::openssh_asks_for_the_passphrase_of_a_key,
        openssh::openssh_refuses_a_changed_host_key_without_a_question,
        openssh::openssh_runs_the_script_and_says_what_is_missing,
    ];
    let mut failed = 0;
    for (name, test) in tests {
        if filter.is_some_and(|filter| !name.contains(filter.as_str())) {
            continue;
        }
        if name.starts_with("openssh::") && std::env::var_os(openssh::PREPARED).is_none() {
            println!("test {name} ... not run: no prepared machine ({})", openssh::PREPARED);
            continue;
        }
        let outcome = std::panic::catch_unwind(test);
        println!("test {name} ... {}", if outcome.is_ok() { "ok" } else { "FAILED" });
        failed += usize::from(outcome.is_err());
    }
    println!("{failed} failed");
    std::process::exit(i32::from(failed > 0));
}
