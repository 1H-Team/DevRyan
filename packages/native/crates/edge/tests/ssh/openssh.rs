//! The same code against a real OpenSSH: `ssh`'s own words, a real `sshd`, real
//! keys. Only on a disposable machine that .github/workflows/ssh-remotes.yml has
//! prepared; anywhere else these say that they did not run, or refuse to. They use the
//! `ssh` config and `known_hosts` of whoever runs them.
//!
//! `DEVRYAN_SSH_TEST`: a directory with `password`, `passphrase`, `key` and `plain`
//! (a key without a passphrase) for the user `tester`, who can log in at 127.0.0.1
//! on the ports 2222 and 2223 (two servers, two host keys), as prepare.sh makes it.
//! With a file `devryan` in it, the user it names has this checkout's `devryan`.
//! `DEVRYAN_SSH_TEST_EDGE`: the built edge, as the program `ssh` asks through; without
//! it this test is that too.

use std::net::TcpStream;

use devryan_edge::ssh::{Remotes, remote};

use super::*;

struct Real {
    remotes: Arc<Remotes>,
    asked: Arc<Mutex<Vec<Value>>>,
    given: PathBuf,
    dir: PathBuf,
}
impl Drop for Real {
    fn drop(&mut self) {
        self.remotes.close_all(true);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn known_hosts() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap()).join(".ssh/known_hosts")
}

/// Without it the runner (`main` of ssh.rs) starts none of these.
pub const PREPARED: &str = "DEVRYAN_SSH_TEST";

/// These replace the `known_hosts` of whoever runs them, so a prepared directory is not enough:
/// the same test as prepare.sh makes, before the first of them starts.
pub fn is_disposable() -> bool {
    let is = |name: &str, value: &str| std::env::var_os(name).is_some_and(|given| given == value);
    is("GITHUB_ACTIONS", "true") && is("RUNNER_ENVIRONMENT", "github-hosted")
}

pub fn has_devryan() -> bool {
    std::env::var_os(PREPARED).is_some_and(|given| Path::new(&given).join("devryan").is_file())
}

/// What `ssh` asks through.
pub fn messenger() -> PathBuf {
    std::env::var_os("DEVRYAN_SSH_TEST_EDGE").map_or_else(|| std::env::current_exe().unwrap(), PathBuf::from)
}

/// With an app that takes unknown host keys if `trusts`, and knows both secrets.
fn real(trusts: bool) -> Real {
    let given = PathBuf::from(std::env::var_os(PREPARED).unwrap());
    let read = |name: &str| std::fs::read_to_string(given.join(name)).unwrap().trim().to_owned();
    let (password, passphrase) = (read("password"), read("passphrase"));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let asking = Arc::clone(&asked);
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("drr-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir(&dir).unwrap();
    let ask = move |question: Value, _: &dyn Fn() -> bool| {
        asking.lock().unwrap().push(question.clone());
        match question["kind"].as_str().unwrap() {
            "host_key" => Some(json!({ "accept": trusts })),
            "passphrase" => Some(json!({ "answer": passphrase })),
            "server_password" => Some(json!({ "answer": "" })),
            "password" | "remote" => Some(json!({ "answer": password })),
            other => panic!("unexpected question {other}"),
        }
    };
    let home = PathBuf::from(std::env::var("HOME").unwrap());
    let remotes = Remotes::new(&dir, messenger(), home, Duration::from_millis(100), Box::new(ask), Arc::new(|_: &str| {}));
    Real { remotes, asked, given, dir }
}

impl Real {
    fn open(&self, command: &str, more: Value) -> Result<Value, String> {
        let mut wish = json!({ "id": command, "name": "Real", "command": command, "mode": "external", "remotePort": remotes::some_server(), "timeoutSec": 30 });
        wish.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        self.remotes.call("ssh.open", &wish).map_err(|error| error.code)
    }
    fn status(&self) -> Value {
        self.remotes.call("ssh.status", &Value::Null).unwrap()[0].clone()
    }
    fn logs(&self, command: &str) -> Value {
        self.remotes.call("ssh.logs", &json!({ "id": command })).unwrap()
    }
    fn close(&self, command: &str) {
        self.remotes.call("ssh.close", &json!({ "id": command })).unwrap();
    }
    /// A config file of this test's own, in place of the user's: `ssh -F` with its full path.
    fn config(&self, lines: &[&str]) -> String {
        let file = self.dir.join("made-up.conf");
        std::fs::write(&file, lines.join("\n") + "\n").unwrap();
        file.display().to_string()
    }
    /// The option for the key that needs no passphrase.
    fn plain(&self) -> String {
        format!("IdentityFile {}", self.given.join("plain").display())
    }
    fn kinds(&self) -> Vec<String> {
        self.asked
            .lock()
            .unwrap()
            .drain(..)
            .map(|question| question["kind"].as_str().unwrap().to_owned())
            .collect()
    }
}

const PASSWORD_ONLY: &str = "ssh -o PreferredAuthentications=password -p 2222 tester@127.0.0.1";

pub fn openssh_logs_in_with_a_password_and_opens_the_tunnel() {
    let doubts = real(false);
    let _ = std::fs::remove_file(known_hosts());
    assert_eq!(doubts.open(PASSWORD_ONLY, json!({})).unwrap_err(), "ssh_host_key_refused");
    assert!(doubts.asked.lock().unwrap()[0]["fingerprint"].as_str().unwrap().starts_with("SHA256:"));
    assert_eq!(doubts.kinds(), ["host_key"]);
    let real = real(true);
    let status = real.open(PASSWORD_ONLY, json!({})).unwrap();
    assert_eq!(real.kinds(), ["host_key", "password"]);
    assert_eq!(remotes::health(&status["localPort"]), remotes::OK);
    // Known by now. A question the server asks is the remote's, not ssh's own.
    real.open("ssh -o PreferredAuthentications=keyboard-interactive -p 2222 tester@127.0.0.1", json!({}))
        .unwrap();
    assert_eq!(real.kinds(), ["remote"]);
}

pub fn openssh_asks_for_the_passphrase_of_a_key() {
    let real = real(true);
    let command = format!(
        "ssh -o PreferredAuthentications=publickey -i {} -p 2222 tester@127.0.0.1",
        real.given.join("key").display()
    );
    real.open(&command, json!({})).unwrap();
    assert_eq!(real.kinds().last().unwrap(), "passphrase");
}

pub fn openssh_refuses_a_changed_host_key_without_a_question() {
    let real = real(true);
    real.open(PASSWORD_ONLY, json!({})).unwrap();
    // As if the server on 2223 had been the one on 2222 before.
    let known = std::fs::read_to_string(known_hosts()).unwrap();
    std::fs::write(known_hosts(), known.clone() + &known.replace("]:2222", "]:2223")).unwrap();
    real.kinds();
    assert_eq!(
        real.open(&PASSWORD_ONLY.replace("2222", "2223"), json!({})).unwrap_err(),
        "ssh_host_key_changed"
    );
    assert!(real.kinds().is_empty());
}

pub fn openssh_runs_the_script_and_says_what_is_missing() {
    let real = real(true);
    let managed = json!({ "mode": "managed", "remotePort": null, "version": "0.0.1" });
    assert_eq!(real.open(PASSWORD_ONLY, managed).unwrap_err(), "ssh_devryan_missing");
}

/// The command lines on this machine with `text` in them, the watchdog's aside.
fn running(text: &str) -> Vec<String> {
    let listed = Command::new("/bin/ps").args(["-axww", "-o", "command="]).output().unwrap();
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    let ours = listed
        .lines()
        .filter(|line| line.contains(text) && line.contains("ssh") && !line.contains("--doomed-edge") && !line.contains("watchdog"));
    ours.map(str::to_owned).collect()
}

pub fn openssh_asks_for_a_jump_host_with_the_remotes_name() {
    let real = real(true);
    let _ = std::fs::remove_file(known_hosts());
    let config = real.config(&["PreferredAuthentications password"]);
    let status = real
        .open(&format!("ssh -F {config} -J tester@localhost:2223 -p 2222 tester@127.0.0.1"), json!({}))
        .unwrap();
    assert_eq!(remotes::health(&status["localPort"]), remotes::OK);
    let asked = real.asked.lock().unwrap().clone();
    let texts: Vec<&str> = asked.iter().map(|question| question["text"].as_str().unwrap()).collect();
    assert!(asked.iter().all(|question| question["name"] == "Real"));
    assert_eq!(real.kinds(), ["host_key", "password", "host_key", "password"], "{texts:?}");
    // Which machine asks is only in the text.
    assert!(texts[0].contains("localhost") && texts[1].starts_with("tester@localhost's"), "{texts:?}");
    assert!(texts[2].contains("127.0.0.1") && texts[3].starts_with("tester@127.0.0.1's"), "{texts:?}");
}

pub fn openssh_reconnects_with_a_key_and_asks_nobody() {
    let real = real(true);
    let config = real.config(&[&real.plain(), "IdentitiesOnly yes", "PreferredAuthentications publickey"]);
    let first = real.open(&format!("ssh -F {config} -p 2222 tester@127.0.0.1"), json!({})).unwrap();
    real.kinds();
    let ssh = remotes::first_ssh(&real.dir).unwrap();
    sys::kill_pid(ssh, sys::SIGKILL).unwrap();
    eventually("the second login", || {
        real.status()["phase"] == "ready" && remotes::first_ssh(&real.dir).is_some_and(|now| now != ssh)
    });
    assert_eq!(real.status()["localPort"], first["localPort"]);
    assert_eq!(remotes::health(&first["localPort"]), remotes::OK);
    assert!(real.kinds().is_empty());

    let real = self::real(true);
    real.open(PASSWORD_ONLY, json!({})).unwrap();
    real.kinds();
    sys::kill_pid(remotes::first_ssh(&real.dir).unwrap(), sys::SIGKILL).unwrap();
    eventually("the end", || real.status()["phase"] == "error");
    assert_eq!(real.status()["code"], "ssh_sign_in_again");
    assert!(real.kinds().is_empty());
    real.open(PASSWORD_ONLY, json!({})).unwrap();
    assert_eq!(real.kinds(), ["password"]);
}

pub fn openssh_of_a_killed_edge_ends_with_its_jump_host() {
    let root = Root::new();
    let given = PathBuf::from(std::env::var_os(PREPARED).unwrap());
    let config = root.0.join("made-up.conf");
    std::fs::write(&config, format!("IdentityFile {}\nIdentitiesOnly yes\n", given.join("plain").display())).unwrap();
    let config = config.display().to_string();
    kill_an_edge(&root, Some(&format!("ssh -F {config} -J tester@127.0.0.1:2223 -p 2222 tester@127.0.0.1")));
    eventually("the end of both", || running(&config).is_empty());
}

/// The first line of the health answer of 127.0.0.1:`port`, asked through the SOCKS5 proxy on `proxy`.
fn health_through(proxy: u16, port: u16) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", proxy)).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let mut answer = [0u8; 10];
    stream.write_all(&[5, 1, 0]).unwrap();
    stream.read_exact(&mut answer[..2]).unwrap();
    let [high, low] = port.to_be_bytes();
    stream.write_all(&[5, 1, 0, 1, 127, 0, 0, 1, high, low]).unwrap();
    stream.read_exact(&mut answer).unwrap();
    assert_eq!(answer[..2], [5, 0]);
    stream.write_all(b"GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
    let mut text = String::new();
    let _ = stream.read_to_string(&mut text);
    text.lines().next().unwrap_or_default().to_owned()
}

pub fn openssh_opens_every_kind_of_forward_and_names_a_taken_port() {
    let real = real(true);
    let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let held = holder.local_addr().unwrap().port();
    let server = remotes::some_server();
    let (local, there, proxy) = (remote::free_port().unwrap(), remote::free_port().unwrap(), remote::free_port().unwrap());
    let forwards = json!([
        { "id": "local", "type": "local", "localPort": local, "remotePort": server },
        // From the remote to this computer; both are this machine here.
        { "id": "remote", "type": "remote", "localPort": server, "remotePort": there },
        { "id": "dynamic", "type": "dynamic", "localPort": proxy },
        { "id": "taken", "type": "local", "localPort": held, "remotePort": server },
    ]);
    let status = real.open(PASSWORD_ONLY, json!({ "forwards": forwards, "localPort": held })).unwrap();
    // The saved port is in use today: another one is taken.
    assert_ne!(status["localPort"], held);
    assert_eq!(remotes::health(&status["localPort"]), remotes::OK);
    assert_eq!(status["detail"], "These tunnels could not be opened: taken");
    assert_eq!(
        (remotes::health(&json!(local)), remotes::health(&json!(there))),
        (remotes::OK.into(), remotes::OK.into())
    );
    assert_eq!(health_through(proxy, server), remotes::OK);
    real.close(PASSWORD_ONLY);
    for port in [local, there, proxy] {
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "{port} is still open");
    }
}

pub fn openssh_stays_in_the_foreground_whatever_the_config_says() {
    let real = real(true);
    let config = real.config(&[
        &real.plain(),
        "IdentitiesOnly yes",
        "ForkAfterAuthentication yes",
        "BatchMode yes",
        "LogLevel QUIET",
    ]);
    let _ = std::fs::remove_file(known_hosts());
    let command = format!("ssh -F {config} -p 2222 tester@127.0.0.1");
    let status = real.open(&command, json!({})).unwrap();
    assert_eq!(real.kinds(), ["host_key"]);
    assert_eq!(remotes::health(&status["localPort"]), remotes::OK);
    assert_eq!(running(&config).len(), 1);
    real.close(&command);
    assert!(running(&config).is_empty());
}

pub fn openssh_starts_and_stops_a_real_devryan() {
    let real = real(true);
    let user = std::fs::read_to_string(real.given.join("devryan")).unwrap();
    let package = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../web/package.json");
    let package: Value = serde_json::from_str(&std::fs::read_to_string(package).unwrap()).unwrap();
    let command = format!("ssh -i {} -p 2222 {}@127.0.0.1", real.given.join("plain").display(), user.trim());
    let managed = |keep: bool| json!({ "mode": "managed", "remotePort": null, "version": package["version"], "keepRunning": keep });
    let open = |keep: bool| {
        real.open(&command, managed(keep))
            .unwrap_or_else(|code| panic!("{code}: {}", real.logs(&command)))
    };
    let first = open(false);
    assert_eq!(first["startedByUs"], true);
    assert!(remotes::health(&first["localPort"]).starts_with("HTTP/1.1 "));
    real.close(&command);
    assert!(remotes::health(&first["remotePort"]).is_empty(), "the server we started is still there");
    // One that keeps running is known again as ours.
    let kept = open(true);
    real.close(&command);
    assert!(remotes::health(&kept["localPort"]).is_empty() && !remotes::health(&kept["remotePort"]).is_empty());
    let again = open(true);
    assert_eq!((&again["remotePort"], &again["startedByUs"]), (&kept["remotePort"], &json!(false)));
}
