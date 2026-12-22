//! The same code against a real OpenSSH: `ssh`'s own words, a real `sshd`, real
//! keys. Only on a disposable machine that .github/workflows/ssh-remotes.yml has
//! prepared; anywhere else these say that they did not run. They use the `ssh`
//! config and `known_hosts` of whoever runs them.
//!
//! `DEVRYAN_SSH_TEST`: a directory with `password`, `passphrase` and `key` for
//! the user `tester`, who can log in at 127.0.0.1 on the ports 2222 and 2223
//! (two servers, two host keys).

use devryan_edge::ssh::Remotes;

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
            "password" | "remote" => Some(json!({ "answer": password })),
            other => panic!("unexpected question {other}"),
        }
    };
    let home = PathBuf::from(std::env::var("HOME").unwrap());
    let remotes = Remotes::new(&dir, std::env::current_exe().unwrap(), home, Duration::from_millis(100), Box::new(ask));
    Real { remotes, asked, given, dir }
}

impl Real {
    fn open(&self, command: &str, more: Value) -> Result<Value, String> {
        let mut wish = json!({ "id": command, "name": "Real", "command": command, "mode": "external", "remotePort": remotes::some_server(), "timeoutSec": 30 });
        wish.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        self.remotes.call("ssh.open", &wish).map_err(|error| error.code)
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
