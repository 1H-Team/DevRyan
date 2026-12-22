//! Remotes from the first login to the end, through the rows the server calls.
//! The script of `src/ssh/remote.js` really runs, on a made-up remote whose
//! `devryan` is a stand-in with the product's own proof of identity.

use std::net::{TcpListener, TcpStream};

use devryan_edge::ssh::{Remotes, remote};

use super::*;

const VERSION: &str = "2.0.99";

struct Remote {
    remotes: Arc<Remotes>,
    asked: Arc<Mutex<Vec<Value>>>,
    /// The ids the app was told of.
    told: Arc<Mutex<Vec<String>>>,
    root: Root,
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.remotes.close_all(false);
    }
}

impl Remote {
    fn new(steps: &[&str], answer: Answer) -> Self {
        let root = Root::new();
        root.plan(steps);
        std::fs::create_dir_all(root.0.join("home/remote/bin")).unwrap();
        let path = std::env::var_os("PATH").unwrap();
        let node = std::env::split_paths(&path)
            .map(|dir| dir.join("node"))
            .find(|file| file.is_file())
            .expect("node");
        std::os::unix::fs::symlink(node, root.0.join("home/remote/bin/node")).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let asking = Arc::clone(&asked);
        let told = Arc::new(Mutex::new(Vec::new()));
        let telling = Arc::clone(&told);
        let ask = move |question: Value, wanted: &dyn Fn() -> bool| {
            asking.lock().unwrap().push(question.clone());
            answer(&question, wanted)
        };
        let remotes = Remotes::new(
            &root.0.join("e"),
            std::env::current_exe().unwrap(),
            root.0.join("home"),
            Duration::from_millis(100),
            Box::new(ask),
            Arc::new(move |id: &str| telling.lock().unwrap().push(id.to_owned())),
        );
        Self { remotes, asked, told, root }
    }
    /// With `version` of the stand-in `devryan` installed.
    fn with_devryan(steps: &[&str], answer: Answer, version: &str) -> Self {
        let made = Self::new(steps, answer);
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let write = |name: &str, text: &str| std::fs::write(made.root.0.join("home/remote").join(name), text).unwrap();
        write("version", version);
        write(
            "identity",
            &here
                .join("../../../web/server/lib/opencode/ssh-managed-identity.js")
                .canonicalize()
                .unwrap()
                .display()
                .to_string(),
        );
        write(
            "bin/devryan",
            &format!("#!/bin/sh\nexec node '{}' \"$@\"\n", here.join("tests/ssh/devryan.mjs").display()),
        );
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(made.root.0.join("home/remote/bin/devryan"), mode).unwrap();
        made
    }
    fn wish(&self, more: Value) -> Value {
        let mut wish = json!({
            // Its own per test, and so are its ports.
            "id": self.root.0.display().to_string(), "name": "Box", "command": "ssh me@box", "mode": "managed", "keepRunning": false,
            "remotePort": null, "localPort": null, "bindHost": "127.0.0.1", "timeoutSec": 20, "forwards": [], "version": VERSION,
            "environment": { "PATH": self.root.0.join("bin").display().to_string() },
        });
        wish.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        wish
    }
    fn open(&self, more: Value) -> Result<Value, (String, String)> {
        self.remotes.call("ssh.open", &self.wish(more)).map_err(|error| (error.code, error.message))
    }
    fn refused(&self, more: Value) -> String {
        self.open(more).unwrap_err().0
    }
    fn close(&self) {
        self.remotes.call("ssh.close", &self.wish(json!({}))).unwrap();
    }
    fn status(&self) -> Value {
        self.remotes.call("ssh.status", &Value::Null).unwrap()[0].clone()
    }
    fn started(&self) -> Vec<String> {
        self.root.notes("remote/started")
    }
    /// The logged-in `ssh` processes there have been.
    fn logins(&self) -> usize {
        self.root.notes("seen").iter().filter(|args| args.contains("ControlMaster=yes")).count()
    }
}

/// The first line of the health answer on `port` here; empty when nobody answers.
pub fn health(port: &Value) -> String {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port.as_u64().unwrap() as u16)) else {
        return String::new();
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.write_all(b"GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
    let mut text = String::new();
    let _ = stream.read_to_string(&mut text);
    text.lines().next().unwrap_or_default().to_owned()
}
pub const OK: &str = "HTTP/1.1 200 OK";

/// A server that is not DevRyan's, or one the user runs: it answers everything with 200.
pub fn some_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0u8; 4096]);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
        }
    });
    port
}

fn password(question: &Value, _: &dyn Fn() -> bool) -> Option<Value> {
    assert_eq!(question["kind"], "server_password");
    Some(json!({ "answer": "it's a \"made-up\" $(x) pass wörd" }))
}

pub fn a_remote_without_devryan_is_told_and_not_changed() {
    let remote = Remote::new(&["login"], never);
    let (code, message) = remote.open(json!({})).unwrap_err();
    assert_eq!(code, "ssh_devryan_missing");
    assert!(message.contains("not installed") && message.contains(VERSION), "{message}");
    assert_eq!(
        (&remote.status()["phase"], &remote.status()["code"]),
        (&json!("error"), &json!("ssh_devryan_missing"))
    );
    // Only what this test put there.
    assert_eq!(std::fs::read_dir(remote.root.0.join("home/remote")).unwrap().count(), 1);
    std::fs::remove_file(remote.root.0.join("home/remote/bin/node")).unwrap();
    let (_, message) = remote.open(json!({})).unwrap_err();
    assert!(message.contains("neither Node.js nor Bun") && message.contains(VERSION), "{message}");

    let remote = Remote::with_devryan(&["login"], never, "1.9.0");
    let (code, message) = remote.open(json!({})).unwrap_err();
    assert_eq!(code, "ssh_devryan_missing");
    assert!(message.contains("1.9.0") && message.contains(VERSION), "{message}");
    assert!(remote.started().is_empty() && !remote.root.0.join("home/remote/.config").exists());
}

pub fn a_server_is_started_with_its_password_and_stopped_again() {
    let remote = Remote::with_devryan(&["login"], password, VERSION);
    let status = remote.open(json!({})).unwrap();
    assert_eq!(
        (&status["phase"], &status["startedByUs"], &status["detail"]),
        (&json!("ready"), &json!(true), &Value::Null)
    );
    assert_eq!(status["localUrl"], format!("http://127.0.0.1:{}", status["localPort"]));
    assert_eq!(health(&status["localPort"]), OK);
    assert_eq!(remote.asked.lock().unwrap().len(), 1);
    let started = format!(
        "serve --hostname 127.0.0.1 --port {} password=it's a \"made-up\" $(x) pass wörd",
        status["remotePort"]
    );
    assert_eq!(remote.started(), [started]);
    let written = remote.root.notes("seen").concat() + &remote.remotes.call("ssh.logs", &remote.wish(json!({}))).unwrap().to_string();
    assert!(!written.contains("made-up"));
    let key = std::fs::read_dir(remote.root.0.join("home/remote/.config/devryan/ssh-managed"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&key.metadata().unwrap().permissions()) & 0o777, 0o600);
    // Whoever opens it again gets the one that is open.
    assert_eq!(remote.open(json!({})).unwrap()["localPort"], status["localPort"]);
    assert_eq!(remote.logins(), 1);
    remote.close();
    assert_eq!(remote.status()["phase"], "idle");
    assert_eq!((health(&status["localPort"]), health(&status["remotePort"])), (String::new(), String::new()));
    // Every ssh but the first can only go through the first.
    for args in remote.root.notes("seen").iter().filter(|args| !args.contains("ControlMaster=yes")) {
        assert!(args.starts_with("-F\u{1f}none\u{1f}-o\u{1f}ProxyCommand=/usr/bin/false\u{1f}"), "{args}");
    }
}

pub fn a_server_that_keeps_running_is_found_again() {
    let remote = Remote::with_devryan(&["login"], password, VERSION);
    let first = remote.open(json!({ "keepRunning": true })).unwrap();
    remote.close();
    assert_eq!(health(&first["remotePort"]), OK);
    let again = remote.open(json!({ "keepRunning": false })).unwrap();
    assert_eq!((&again["remotePort"], &again["startedByUs"]), (&first["remotePort"], &json!(false)));
    assert_eq!(remote.started().len(), 1);
    // The app is gone: the tunnel closes, the server stays.
    remote.remotes.close_all(false);
    assert_eq!((health(&again["localPort"]), health(&again["remotePort"])), (String::new(), OK.to_owned()));
    // Nothing is opened behind that.
    assert_eq!(remote.refused(json!({})), "ssh_cancelled");
    assert_eq!((remote.logins(), remote.root.0.join("e/a.sock").exists()), (2, false));
}

pub fn a_port_of_somebody_elses_is_left_alone() {
    let remote = Remote::with_devryan(&["login"], password, VERSION);
    let other = some_server();
    assert_eq!(remote.refused(json!({ "remotePort": other })), "ssh_not_ours");
    assert!(remote.started().is_empty());
    // Without a saved port the next of the usual ones is taken.
    let usual = remote::usual_ports(remote.wish(json!({}))["id"].as_str().unwrap());
    let _taken = TcpListener::bind(("127.0.0.1", usual[0])).unwrap();
    assert_eq!(remote.open(json!({})).unwrap()["remotePort"], usual[1]);
}

pub fn a_server_of_the_users_own_only_gets_a_tunnel() {
    let remote = Remote::new(&["login"], never);
    let (server, other) = (some_server(), TcpListener::bind("127.0.0.1:0").unwrap());
    let taken = json!(other.local_addr().unwrap().port());
    assert_eq!(remote.refused(json!({ "mode": "external" })), "ssh_port_missing");
    let status = remote.open(json!({ "mode": "external", "remotePort": server, "localPort": taken })).unwrap();
    assert_ne!(status["localPort"], taken);
    assert_eq!(health(&status["localPort"]), OK);
    assert!(!remote.root.notes("seen").iter().any(|args| args.contains("sh -s")));
}

pub fn the_saved_forwards_are_opened_and_a_missing_one_is_named() {
    let remote = Remote::new(&["login"], never);
    let (server, taken, free) = (some_server(), TcpListener::bind("127.0.0.1:0").unwrap(), remote::free_port().unwrap());
    let forward = |id: &str, local: u16| json!({ "id": id, "type": "local", "localHost": "127.0.0.1", "localPort": local, "remoteHost": "127.0.0.1", "remotePort": server });
    let forwards = json!([forward("good", free), forward("bad", taken.local_addr().unwrap().port())]);
    let status = remote.open(json!({ "mode": "external", "remotePort": server, "forwards": forwards })).unwrap();
    assert_eq!((&status["phase"], &status["code"]), (&json!("ready"), &json!("ssh_forward_failed")));
    assert_eq!(status["detail"], "These tunnels could not be opened: bad");
    assert_eq!(health(&json!(free)), OK);
}

fn end_ssh(remote: &Remote) -> i32 {
    let pid = first_ssh(&remote.root.0.join("e")).expect("the ssh of this test");
    sys::kill_group(pid, sys::SIGKILL).unwrap();
    pid
}

/// Until our child `pid` is dead, whether or not the edge has seen it: a kill takes a moment.
fn wait_dead(pid: i32) {
    let deadline = Instant::now() + WAIT;
    loop {
        // SAFETY: waitid fills `info`, a plain C struct, and WNOWAIT leaves the child to the edge.
        let (gone, found) = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
            (libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, options) != 0, info.si_signo != 0)
        };
        if gone || found {
            return;
        }
        assert!(Instant::now() < deadline, "the ssh did not die");
        std::thread::sleep(Duration::from_micros(100));
    }
}

/// The `ssh` that owns a connection whose control socket is in `dir`.
pub fn first_ssh(dir: &Path) -> Option<i32> {
    let control = dir.display().to_string();
    let listed = Command::new("/bin/ps").args(["-axww", "-o", "pid=,command="]).output().unwrap();
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    let line = listed
        .lines()
        .find(|line| line.contains(&control) && line.contains("ControlMaster=yes") && !line.contains("watchdog"));
    line?.split_whitespace().next()?.parse().ok()
}

pub fn a_lost_connection_comes_back_where_it_was() {
    let remote = Remote::new(&["ask me@box's password: ", "login"], secret);
    let server = some_server();
    let first = remote.open(json!({ "mode": "external", "remotePort": server })).unwrap();
    // A key or an agent this time.
    remote.root.plan(&["login"]);
    end_ssh(&remote);
    eventually("the second login", || remote.logins() == 2 && remote.status()["phase"] == "ready");
    assert_eq!(remote.status()["localPort"], first["localPort"]);
    assert_eq!(health(&first["localPort"]), OK);
    // Connecting, forwarding, ready, lost, and the three again.
    let told = remote.told.lock().unwrap().clone();
    assert!(told.len() >= 7 && told.iter().all(|id| *id == first["id"]), "{told:?}");
    assert_eq!(remote.asked.lock().unwrap().len(), 1);
}

pub fn a_reconnect_never_asks() {
    for question in ["me@box's password: ", "Enter passphrase for key '/k': ", "(me@box) Code: "] {
        let remote = Remote::new(&[&format!("ask {question}"), "login"], secret);
        let wish = json!({ "mode": "external", "remotePort": some_server() });
        remote.open(wish.clone()).unwrap();
        end_ssh(&remote);
        eventually("the end", || remote.status()["phase"] == "error");
        assert_eq!((remote.logins(), &remote.status()["code"]), (2, &json!("ssh_sign_in_again")));
        // Asked once, and no password was kept: the user's own click asks again.
        assert_eq!(remote.asked.lock().unwrap().len(), 1);
        assert_eq!(remote.open(wish).unwrap()["phase"], "ready");
        assert_eq!(remote.asked.lock().unwrap().len(), 2);
    }
}

pub fn a_click_while_it_reconnects_may_be_asked() {
    let remote = Remote::new(&["login"], secret);
    let wish = json!({ "mode": "external", "remotePort": some_server() });
    remote.open(wish.clone()).unwrap();
    remote.root.plan(&["wait go", "ask me@box's password: ", "login"]);
    end_ssh(&remote);
    eventually("the second login", || remote.logins() == 2);
    std::thread::scope(|scope| {
        let click = scope.spawn(|| remote.open(wish.clone()));
        std::thread::sleep(Duration::from_millis(500));
        std::fs::write(remote.root.0.join("home/go"), "").unwrap();
        assert_eq!(click.join().unwrap().unwrap()["phase"], "ready");
    });
    assert_eq!((remote.logins(), remote.asked.lock().unwrap().len()), (2, 1));
}

pub fn a_click_right_after_a_drop_gets_a_connection_that_lives() {
    let remote = Remote::new(&["ask me@box's password: ", "login"], secret);
    let wish = json!({ "mode": "external", "remotePort": some_server() });
    for round in 0..20 {
        remote.open(wish.clone()).unwrap();
        let (asked, logins) = (remote.asked.lock().unwrap().len(), remote.logins());
        let pid = end_ssh(&remote);
        wait_dead(pid);
        // Before the edge has seen it, and after.
        std::thread::sleep(Duration::from_millis(round * 18));
        assert_eq!(remote.open(wish.clone()).unwrap()["phase"], "ready", "round {round}");
        assert!(
            first_ssh(&remote.root.0.join("e")).is_some() && remote.logins() > logins,
            "round {round}: ready without an ssh"
        );
        assert_eq!(remote.asked.lock().unwrap().len(), asked + 1, "round {round}");
        assert_eq!(health(&remote.status()["localPort"]), OK, "round {round}");
    }
}

pub fn a_connection_that_keeps_dropping_is_given_up() {
    let remote = Remote::new(&["login"], never);
    remote.open(json!({ "mode": "external", "remotePort": some_server() })).unwrap();
    for logins in 1..=6 {
        eventually("a login", || remote.logins() == logins && remote.status()["phase"] == "ready");
        end_ssh(&remote);
        eventually("its loss", || remote.status()["phase"] != "ready");
    }
    eventually("the end", || remote.status()["phase"] == "error");
    assert_eq!((remote.logins(), &remote.status()["code"]), (6, &json!("ssh_closed")));
}

pub fn a_server_that_is_gone_is_not_started_without_the_user() {
    let remote = Remote::with_devryan(&["login"], password, VERSION);
    let status = remote.open(json!({ "keepRunning": true })).unwrap();
    std::fs::write(remote.root.0.join("home/remote/gone"), "").unwrap();
    eventually("the end of the server", || health(&status["remotePort"]).is_empty());
    std::fs::remove_file(remote.root.0.join("home/remote/gone")).unwrap();
    end_ssh(&remote);
    eventually("the end", || remote.status()["phase"] == "error");
    assert_eq!(remote.status()["code"], "ssh_sign_in_again");
    assert_eq!((remote.started().len(), remote.asked.lock().unwrap().len()), (1, 1));
}

pub fn a_remote_that_was_changed_connects_anew() {
    let remote = Remote::new(&["login"], never);
    let wish = |command: &str, port: &Value| json!({ "mode": "external", "remotePort": some_server(), "command": command, "localPort": port });
    let old = wish("ssh old-host", &Value::Null);
    let first = remote.open(old.clone()).unwrap();
    // Opened again with the port the server saved meanwhile, it is the same remote.
    let mut saved = old.clone();
    saved["localPort"] = first["localPort"].clone();
    saved["name"] = json!("Another name");
    remote.open(saved).unwrap();
    assert_eq!(remote.logins(), 1);
    let second = remote.open(wish("ssh new-host", &first["localPort"])).unwrap();
    let logins: Vec<String> = remote
        .root
        .notes("seen")
        .into_iter()
        .filter(|args| args.contains("ControlMaster=yes"))
        .collect();
    assert_eq!(logins.len(), 2);
    assert!(logins[0].ends_with("\u{1f}old-host") && logins[1].ends_with("\u{1f}new-host"));
    assert_eq!((&second["localPort"], health(&second["localPort"])), (&first["localPort"], OK.to_owned()));
    let first_ssh: i32 = remote.root.notes("pids")[0].parse().unwrap();
    assert!(!sys::group_alive(first_ssh));
}

pub fn a_remote_with_an_old_node_is_told_so() {
    let remote = Remote::new(&["login"], never);
    let node = remote.root.0.join("home/remote/bin/node");
    std::fs::remove_file(&node).unwrap();
    // What Node.js 16 does: no `fetch`.
    std::fs::write(&node, "#!/bin/sh\n[ \"$1\" = --version ] && echo v16.20.2 && exit 0\nexit 1\n").unwrap();
    std::fs::set_permissions(&node, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let (code, message) = remote.open(json!({})).unwrap_err();
    assert_eq!(code, "ssh_devryan_missing");
    assert!(message.contains("v16.20.2") && message.contains("22.13"), "{message}");
}

pub fn a_connection_that_stays_lost_is_given_up() {
    let remote = Remote::new(&["login"], never);
    let server = some_server();
    remote.open(json!({ "mode": "external", "remotePort": server })).unwrap();
    remote.root.plan(&["exit 255"]);
    end_ssh(&remote);
    eventually("the end", || remote.status()["phase"] == "error");
    assert_eq!((remote.logins(), &remote.status()["code"]), (6, &json!("ssh_failed")));
    // What only the user can change is not tried again.
    let remote = Remote::new(&["login"], never);
    remote.open(json!({ "mode": "external", "remotePort": server })).unwrap();
    remote.root.plan(&["say Host key verification failed.", "exit 255"]);
    end_ssh(&remote);
    eventually("the end", || remote.status()["phase"] == "error");
    assert_eq!((remote.logins(), &remote.status()["code"]), (2, &json!("ssh_host_key_refused")));
}

pub fn an_answer_of_the_wrong_shape_is_refused() {
    let remote = Remote::new(&["login"], never);
    for output in [
        "",
        "ready\n",
        "devryan-ssh:{\"state\":\"made-up\"}\n",
        "devryan-ssh:{\"state\":[1]}\n",
        "devryan-ssh:nothing\n",
        "endless",
    ] {
        std::fs::write(remote.root.0.join("home/output"), output).unwrap();
        assert_eq!(remote.refused(json!({})), "ssh_answer_invalid", "{output}");
    }
}

pub fn a_remote_that_is_closed_while_it_opens_leaves_nothing() {
    let remote = Remote::new(&["login"], never);
    std::fs::write(remote.root.0.join("home/output"), "silent").unwrap();
    std::thread::scope(|scope| {
        let opening = scope.spawn(|| remote.refused(json!({})));
        eventually("the script", || remote.root.notes("seen").len() == 2);
        let begun = Instant::now();
        remote.close();
        assert_eq!(opening.join().unwrap(), "ssh_cancelled");
        assert!(begun.elapsed() < Duration::from_secs(10));
    });
    assert_eq!(std::fs::read_dir(remote.root.0.join("e")).unwrap().count(), 1, "only the socket for questions");
}

pub fn what_the_server_sends_is_checked_again() {
    let remote = Remote::new(&["login"], never);
    for (more, code) in [
        (json!({ "command": "ssh -o ProxyCommand=x box" }), "ssh_option_refused"),
        (json!({ "command": "ssh -i ~/.ssh/id box" }), "ssh_path_not_full"),
        (json!({ "bindHost": "192.0.2.1" }), "ssh_remote_invalid"),
        (json!({ "mode": "install" }), "ssh_remote_invalid"),
        (json!({ "remotePort": 70000 }), "ssh_remote_invalid"),
        (json!({ "id": "" }), "ssh_remote_invalid"),
        (
            json!({ "forwards": [{ "id": "a", "type": "local", "localPort": 1, "remoteHost": "a -oX", "remotePort": 2 }] }),
            "ssh_remote_invalid",
        ),
    ] {
        assert_eq!(remote.refused(more.clone()), code, "{more}");
    }
    assert!(remote.root.notes("seen").is_empty());
    assert_eq!(remote.remotes.call("ssh.exec", &Value::Null).unwrap_err().code, "shell_unknown_method");
}

pub fn hosts_and_logs_are_given_when_asked() {
    let remote = Remote::new(&["say hello", "exit 255"], never);
    std::fs::create_dir_all(remote.root.0.join("home/.ssh")).unwrap();
    std::fs::write(remote.root.0.join("home/.ssh/config"), "Host made-up-host\n").unwrap();
    let hosts = remote.remotes.call("ssh.hosts", &Value::Null).unwrap();
    assert!(hosts.as_array().unwrap().iter().any(|host| host["host"] == "made-up-host"));
    let check = remote.remotes.call("ssh.check", &json!({ "command": "ssh -p 22 box" })).unwrap();
    assert_eq!(check, json!({ "destination": "box", "args": ["-p", "22"] }));
    assert_eq!(remote.refused(json!({})), "ssh_failed");
    let logs = |more: Value| remote.remotes.call("ssh.logs", &remote.wish(more)).unwrap();
    assert!(logs(json!({ "clear": true }))[0].as_str().unwrap().ends_with("Z hello"));
    assert_eq!(logs(json!({})), json!([]));
}
