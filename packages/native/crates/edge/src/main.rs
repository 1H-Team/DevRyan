//! The `devryan-edge` command line. See packages/native/DOCUMENTATION.md.
//!
//!   devryan-edge serve --listen HOST:PORT --spawn [--secrets-fd N] [child options] -- PROGRAM ARGS...
//!   devryan-edge serve --listen HOST:PORT --spawn --shell --upstream-dir DIR --secrets-fd N [child options] -- PROGRAM ARGS...
//!   devryan-edge serve --listen HOST:PORT --hold --upstream-dir DIR --secrets-fd N [--shell]
//!   devryan-edge watchdog --pgid N --expect TEXT [--grace-ms N]      (internal)
//!   devryan-edge tune-upstream --fd N                               (internal)
//!
//! `--spawn` (`devryan serve`): the edge generates the MAC key, creates the
//! private directory, starts the server as its child with the edge's own
//! environment plus `DEVRYAN_EDGE_*`, hands it `{"key","uiPassword"}` on the
//! child's descriptor 3 and waits for its ready line on descriptor 4. The
//! optional secrets descriptor carries `{"uiPassword":…}` from the CLI.
//!
//! `--spawn --shell` (an app that does not host its backend): the app listens
//! on `DIR/s.sock` in a private directory it makes for this start, and the
//! secrets descriptor carries `{"key","uiPassword"?,"browserCdpDiscoveryToken"?}`
//! as under `--hold`, and with any `--spawn` also `"environment"?`: the launch
//! secrets among the server's variables, which the caller leaves out of the
//! edge's own environment because `ps` shows that one. The edge proves the key
//! to the app before it starts the server, hands the server the same on its
//! descriptor 3 (and the plain fact `DEVRYAN_EDGE_SHELL=1`), and removes only
//! its own sockets from DIR.
//! The channel's rows pass between the app and the server (relay.rs, on
//! `DIR/k.sock`); a granted `server.stop` ends the edge with code 0 once the
//! server has exited, whether or not the app still waited for the answer, and an app that goes (the channel ends) has the server
//! stopped the same way as a stop signal does.
//!
//! `--hold` (Electron): the secrets descriptor carries `{"key":"<base64>"}`;
//! the server runs in the parent's process. The edge binds, prints its ready
//! line, and resets every connection until `go` arrives on stdin, which it
//! answers with `open` once connections are forwarded (`open-refused` for an
//! unknown profile, and it stays held); `stop` or the end of stdin stops it. With `--shell` the edge also connects to Electron's
//! shell channel `DIR/s.sock` (crates/edge/src/shell.rs) and proves the key
//! before it reports ready; a channel it cannot open refuses the start. The
//! secrets may then also carry `browserCdpDiscoveryToken`, held for the rows
//! that move into the edge (design 35 §1.5) and never printed.
//!
//! The server names its entry, whose front layers the edge then runs
//! (front.rs): `go recovery` under `--hold`, `"profile":"recovery"` in the
//! ready line under `--spawn`; with no name it is the main entry.
//!
//! `tune-upstream`: the server's listening private socket arrives as
//! descriptor N (3 or higher, shared by the server that listens on it); the
//! command sets its send and receive buffers (sys::UPSTREAM_SOCKET_BUFFER),
//! which every connection it accepts takes, and prints `tuned` with the sizes.
//!
//! Output on stdout is one JSON object per line (`ready`, `open`,
//! `open-refused`, `child-exited`, `server-unlinked`, `stopped`; before
//! `ready`, for an app, `server-phase` and `start-failed`). The edge puts no key, password or environment
//! value in any of them. `start-failed` carries the server's own code and message, which the server
//! redacts before it sends them (lib/edge/start-report.js); the edge cannot check them.
//!
//! Exit codes: 0 stopped cleanly, 2 refused (a bad option or address, a child
//! that could not start or never got ready), 3 the child or its watchdog died,
//! or the child lost its link to the relay for good.

use std::io::{BufRead, Write};
use std::net::TcpListener;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use devryan_edge::front::Front;
use devryan_edge::proxy::Proxy;
use devryan_edge::relay::{self, Relay};
use devryan_edge::request::Limits;
use devryan_edge::shell::{self, Owners};
use devryan_edge::ssh::{self, Remotes, askpass};
use devryan_edge::supervise::{self, ChildSpec, Supervised};
use devryan_edge::{crypto, gate, sys, util};

/// The command refused to run: a bad option or address, or a child that could not start or never got ready.
const REFUSED: u8 = 2;
/// `serve`: the supervised child or its watchdog died, or the child stayed without its link.
const CHILD_EXITED: u8 = 3;
/// The MAC key's length in bytes.
const KEY_BYTES: usize = 32;
/// The most a secrets descriptor may carry.
const SECRETS_LIMIT: usize = 64 * 1024;

/// How long a running server may be without its link to the relay. It connects again at once, so
/// this is for one that cannot; long, because ending the server ends the turns it runs.
const RELINK_TIMEOUT: Duration = Duration::from_secs(60);

struct Args {
    values: Vec<(String, String)>,
    flags: Vec<String>,
    rest: Vec<String>,
}

const FLAGS: &[&str] = &["--spawn", "--hold", "--shell"];

/// The options each command accepts; anything else is refused.
fn allowed(command: &str) -> &'static [&'static str] {
    match command {
        "serve" => &[
            "--listen",
            "--spawn",
            "--hold",
            "--shell",
            "--upstream-dir",
            "--secrets-fd",
            "--child-cwd",
            "--child-log",
            "--ready-timeout-ms",
            "--stop-grace-ms",
            "--relink-timeout-ms",
        ],
        "watchdog" => &["--pgid", "--expect", "--grace-ms"],
        "tune-upstream" => &["--fd"],
        _ => &[],
    }
}

fn parse(command: &str, argv: &[String]) -> Result<Args, String> {
    let mut args = Args {
        values: Vec::new(),
        flags: Vec::new(),
        rest: Vec::new(),
    };
    let mut index = 0;
    while index < argv.len() {
        let arg = &argv[index];
        if arg == "--" {
            if command != "serve" {
                return Err("-- is only for serve --spawn".into());
            }
            args.rest = argv[index + 1..].to_vec();
            break;
        }
        if arg.starts_with("--") && !allowed(command).contains(&arg.as_str()) {
            return Err(format!("{command} does not take {arg} (packages/native/DOCUMENTATION.md)"));
        }
        if FLAGS.contains(&arg.as_str()) {
            args.flags.push(arg.clone());
        } else if arg.starts_with("--") {
            let value = argv.get(index + 1).ok_or_else(|| format!("{arg} needs a value"))?;
            args.values.push((arg.clone(), value.clone()));
            index += 1;
        } else {
            return Err(format!("unexpected argument {arg:?}"));
        }
        index += 1;
    }
    Ok(args)
}

impl Args {
    fn one(&self, name: &str) -> Option<&str> {
        self.values.iter().rev().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
    fn required(&self, name: &str) -> Result<&str, String> {
        self.one(name).ok_or_else(|| format!("{name} is required"))
    }
    fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|flag| flag == name)
    }
    fn millis(&self, name: &str) -> Result<Option<Duration>, String> {
        self.one(name)
            .map(|text| text.parse().map(Duration::from_millis).map_err(|_| format!("{name} must be milliseconds")))
            .transpose()
    }
}

fn emit(value: Value) {
    let mut stdout = std::io::stdout();
    let _ = writeln!(stdout, "{value}");
    let _ = stdout.flush();
}

/// The JSON object on the secrets descriptor, or an empty one when none is named.
fn read_secrets(args: &Args) -> Result<serde_json::Map<String, Value>, String> {
    let Some(text) = args.one("--secrets-fd") else {
        return Ok(serde_json::Map::new());
    };
    let fd: i32 = text.parse().map_err(|_| "--secrets-fd must be a descriptor number")?;
    let bytes = sys::read_secrets_fd(fd, SECRETS_LIMIT).map_err(|e| format!("--secrets-fd {fd}: {e}"))?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(serde_json::Map::new());
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(map)) => Ok(map),
        // The value is never echoed: it may hold a password.
        _ => Err(format!("--secrets-fd {fd} must carry one JSON object")),
    }
}

/// The private directory's owner file: `{"pid":N,"startMs":N}` (lib/edge/held.js reads it).
const OWNER_FILE: &str = "owner";
/// When this process started, as near as it can tell (the first call, at the top of `main`).
static STARTED: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);

/// The sockets the edge and its server make in the private directory; the shell's own is not among them.
const EDGE_SOCKETS: [&str; 4] = ["c.sock", "k.sock", gate::SOCKET, askpass::SOCKET_NAME];

/// Removes the private directory the edge created, by exact names.
struct PrivateDir(PathBuf);

impl Drop for PrivateDir {
    fn drop(&mut self) {
        for name in EDGE_SOCKETS.into_iter().chain([OWNER_FILE]) {
            let _ = std::fs::remove_file(self.0.join(name));
        }
        let _ = std::fs::remove_dir(&self.0);
    }
}

/// Removes this edge's sockets from the shell's directory, and the directory if nothing of the
/// shell's is left in it (a shell that died cannot): the shell removes `s.sock` once this edge is
/// connected, and one that dies before that leaves both. Made only once `e.sock`
/// is bound there, so an edge refused beside a running one touches nothing.
struct ShellDirSockets(PathBuf);

impl Drop for ShellDirSockets {
    fn drop(&mut self) {
        for name in EDGE_SOCKETS {
            let _ = std::fs::remove_file(self.0.join(name));
        }
        let _ = std::fs::remove_dir(&self.0);
    }
}

fn create_private_dir() -> Result<PrivateDir, String> {
    let name = format!("dre-{}", util::hex(&sys::random_bytes(4).map_err(|e| e.to_string())?));
    let dir = util::private_dir_path(&std::env::temp_dir(), &name);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let created = PrivateDir(dir);
    // Who made it, so a later start can sweep it if this edge is killed (lib/edge/held.js).
    let started_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis())
        .saturating_sub(STARTED.elapsed().as_millis());
    let owner = format!("{}\n", json!({ "pid": std::process::id(), "startMs": started_ms }));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(created.0.join(OWNER_FILE))
        .and_then(|mut file| file.write_all(owner.as_bytes()))
        .map_err(|e| format!("{}: {e}", created.0.join(OWNER_FILE).display()))?;
    Ok(created)
}

fn public_host(listen: &std::net::SocketAddr) -> String {
    if listen.ip().is_unspecified() {
        "127.0.0.1".into()
    } else {
        listen.ip().to_string()
    }
}

/// The SSH remotes, which ask the app over `channel`.
fn open_remotes(dir: &std::path::Path, channel: &Arc<shell::Channel>) -> Result<Arc<Remotes>, String> {
    let messenger = std::env::current_exe().map_err(|error| format!("the edge's own path: {error}"))?;
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
    Ok(Remotes::new(
        dir,
        messenger,
        home,
        Duration::from_secs(1),
        ssh::ask_through(channel),
        ssh::tell_through(channel),
    ))
}

fn serve(args: &Args) -> Result<u8, String> {
    let listen = util::parse_listen(args.required("--listen")?)?;
    let (spawn, hold) = (args.flag("--spawn"), args.flag("--hold"));
    if spawn == hold {
        return Err("serve takes exactly one of --spawn and --hold".into());
    }
    if hold && !args.rest.is_empty() {
        return Err("--hold starts no child; -- PROGRAM is for --spawn".into());
    }
    if hold && (args.one("--child-cwd").is_some() || args.one("--child-log").is_some() || args.one("--ready-timeout-ms").is_some()) {
        return Err("--child-cwd, --child-log and --ready-timeout-ms are for --spawn".into());
    }
    let shell = args.flag("--shell");
    if !(spawn && shell) && args.one("--relink-timeout-ms").is_some() {
        return Err("--relink-timeout-ms is for --spawn --shell".into());
    }
    if spawn && !shell && args.one("--upstream-dir").is_some() {
        return Err("--upstream-dir is for --hold and --shell; --spawn alone creates its own directory".into());
    }
    let grace = args.millis("--stop-grace-ms")?.unwrap_or(Duration::from_millis(20_000));
    let relink_timeout = args.millis("--relink-timeout-ms")?.unwrap_or(RELINK_TIMEOUT);
    // Parsed before anything starts, so a bad value is refused with nothing running.
    let ready_timeout = args.millis("--ready-timeout-ms")?;
    let secrets = read_secrets(args)?;
    let key = if hold || shell {
        let text = secrets
            .get("key")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{} needs {{\"key\":\"<base64>\"}} on --secrets-fd", if hold { "--hold" } else { "--shell" }))?;
        crypto::base64_decode(text)
            .filter(|key| key.len() == KEY_BYTES)
            .ok_or("the key on --secrets-fd must be 32 bytes of base64")?
    } else {
        sys::random_bytes(KEY_BYTES).map_err(|e| format!("no random key: {e}"))?
    };
    let ui_password = match secrets.get("uiPassword") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(text)) => Value::String(text.clone()),
        Some(_) => return Err("uiPassword on --secrets-fd must be a string".into()),
    };
    if hold && !ui_password.is_null() {
        return Err("--hold takes no uiPassword: the server runs in the parent".into());
    }
    // Handed once at spawn (design 35 §1.5) and never printed: on to the server under --spawn; under
    // --hold the server has it in the parent's process, and it waits for the rows that move into the edge.
    let discovery_token = match secrets.get("browserCdpDiscoveryToken") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if shell => Some(text.clone()),
        Some(_) => return Err("browserCdpDiscoveryToken on --secrets-fd must be a string, and only with --shell".into()),
    };
    // The server's launch secrets by name: only passed on.
    let environment = match secrets.get("environment") {
        None | Some(Value::Null) => None,
        Some(Value::Object(names)) if spawn && names.values().all(Value::is_string) => Some(names.clone()),
        Some(_) => return Err("environment on --secrets-fd must be an object of strings, and only with --spawn".into()),
    };
    let program = if spawn {
        Some(args.rest.first().ok_or("--spawn needs -- PROGRAM ARGS...")?.clone())
    } else {
        None
    };
    let (dir, owned_dir) = if hold || shell {
        (PathBuf::from(args.required("--upstream-dir")?), None)
    } else {
        let created = create_private_dir()?;
        (created.0.clone(), Some(created))
    };
    let upstream = util::request_socket(&dir)?;
    sys::install_stop_handler();
    // Each connection holds two descriptors; macOS starts a process with a soft limit of 256.
    if let Err(error) = sys::raise_open_file_limit() {
        util::log_event(&json!({ "event": "open-file-limit-not-raised", "error": error.to_string() }));
    }
    // Bind first: no probe-then-bind race, and the port is known before the child starts.
    let listener = TcpListener::bind(listen).map_err(|e| format!("bind {listen}: {e}"))?;
    // Node's backlog, not Rust's 128: a burst Node would queue is not reset.
    sys::set_listen_backlog(&listener, sys::NODE_LISTEN_BACKLOG).map_err(|e| format!("listen {listen}: {e}"))?;
    let bound = listener.local_addr().map_err(|e| e.to_string())?;
    let proxy = Proxy::new(upstream, key.clone(), bound, Limits::default());
    // The lifecycle's channel to the admission gate, there before the server starts.
    let gate_listener = gate::listen(&dir, proxy.gate(), key.clone())?;
    let own_sockets = (spawn && shell).then(|| ShellDirSockets(dir.clone()));
    let serving = Arc::clone(&proxy);
    let accept = thread::spawn(move || serving.serve(listener));
    // The shell's channel. Under --hold every row's owner is in the parent's process (design 35 §1.5), so the
    // edge answers the shell's calls with `shell_owner_in_process` and calls nothing itself; under --spawn the
    // owner is the edge's child, and the relay passes the rows between the two.
    let relay = (spawn && shell).then(Relay::new);
    let mut remotes = None;
    let (channel, relay_listener) = if shell {
        let owners = match &relay {
            Some(relay) => Owners::default().relayed(Arc::clone(relay)),
            None => Owners::in_process(),
        };
        let connected = shell::Channel::connect(&dir.join(shell::SOCKET_NAME), &key, owners, shell::HANDSHAKE_TIMEOUT)
            .map_err(|error| format!("the shell channel: {error}"))
            .and_then(|channel| {
                if let Some(relay) = &relay {
                    // There before the server can ask for them.
                    let made = open_remotes(&dir, &channel)?;
                    let own = Arc::clone(&made);
                    relay.answer_own(Box::new(move |name, params| own.call(name, params)));
                    remotes = Some(made);
                }
                let listener = relay
                    .as_ref()
                    .map(|relay| relay::listen(&dir, key.clone(), Arc::clone(relay), Arc::clone(&channel)))
                    .transpose()?;
                Ok((Some(channel), listener))
            });
        match connected {
            Ok(connected) => connected,
            Err(error) => {
                proxy.stop();
                let _ = accept.join();
                return Err(error);
            }
        }
    } else {
        (None, None)
    };
    let mut child = None;
    if let Some(program) = program {
        let mut child_secrets = json!({ "key": crypto::base64(&key), "uiPassword": ui_password });
        if let Some(environment) = environment {
            child_secrets["environment"] = Value::Object(environment);
        }
        let mut env = vec![
            ("DEVRYAN_EDGE_DIR".into(), dir.display().to_string()),
            ("DEVRYAN_EDGE_PUBLIC_HOST".into(), public_host(&bound)),
            ("DEVRYAN_EDGE_PUBLIC_PORT".into(), bound.port().to_string()),
            ("DEVRYAN_EDGE_LISTEN_HOST".into(), bound.ip().to_string()),
        ];
        if shell {
            child_secrets["browserCdpDiscoveryToken"] = json!(discovery_token);
            env.push(("DEVRYAN_EDGE_SHELL".into(), "1".into()));
        }
        let spec = ChildSpec {
            program,
            args: args.rest[1..].to_vec(),
            env,
            secrets: format!("{child_secrets}\n").into_bytes(),
            cwd: args.one("--child-cwd").map(PathBuf::from),
            log: args.one("--child-log").map(PathBuf::from),
        };
        let started = Supervised::spawn(&spec, grace).map_err(|e| format!("could not start the child: {e}"));
        let mut supervised = match started {
            Ok(supervised) => supervised,
            Err(error) => {
                proxy.stop();
                let _ = accept.join();
                return Err(error);
            }
        };
        // The ready line names the server's entry: `{"event":"ready","profile":"recovery"}`.
        let shell_gone = || {
            let reason = channel.as_ref()?.ended()?;
            Some(format!("the shell went away before the child was ready ({})", reason.code))
        };
        // An app shows how the start goes and why it ended; nobody else reads these.
        let mut failure = None;
        let report = |line: &Value| {
            if !shell {
                return;
            }
            if line["event"] == "phase" {
                emit(json!({ "event": "server-phase", "phase": line["phase"] }));
            } else {
                failure = Some(json!({ "event": "start-failed", "code": line["code"], "message": line["message"] }));
            }
        };
        let front = supervised.wait_ready(ready_timeout, shell_gone, report).and_then(|line| {
            let profile = serde_json::from_str::<Value>(&line)
                .ok()
                .and_then(|ready| ready.get("profile").and_then(Value::as_str).map(str::to_owned));
            Front::named(profile.as_deref()).ok_or_else(|| "the child's ready line names an unknown profile".to_owned())
        });
        let front = match front {
            Ok(front) => front,
            Err(error) => {
                if shell {
                    emit(failure.unwrap_or_else(|| json!({ "event": "start-failed", "code": "server_not_ready", "message": error })));
                }
                let outcome = supervised.stop(grace);
                proxy.stop();
                let _ = accept.join();
                return Err(format!("{error}; child stopped ({outcome})"));
            }
        };
        child = Some(supervised);
        proxy.open_as(front);
    }
    emit(json!({
        "event": "ready",
        "listen": bound.to_string(),
        "upstream": dir.join("c.sock").display().to_string(),
        "pid": std::process::id(),
        "child_pid": child.as_ref().map(|c| c.pid),
        "watchdog_pid": child.as_ref().and_then(Supervised::watchdog_pid),
    }));
    let control_ended = Arc::new(AtomicBool::new(false));
    if hold {
        // The parent's control channel: `go` or `go <profile>` opens the edge
        // with that entry's front layers; `stop` or the end of stdin stops it.
        let (opening, ended) = (Arc::clone(&proxy), Arc::clone(&control_ended));
        thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                match line.as_deref().map(str::trim) {
                    Ok("stop") | Err(_) => break,
                    Ok(command) if command == "go" || command.starts_with("go ") => match Front::named(command.strip_prefix("go ").map(str::trim)) {
                        // The parent reports ready only after this line: before it a connection is reset.
                        Some(front) => {
                            opening.open_as(front);
                            emit(json!({ "event": "open" }));
                        }
                        None => emit(json!({ "event": "open-refused", "reason": "unknown-profile" })),
                    },
                    Ok(_) => {}
                }
            }
            ended.store(true, Ordering::SeqCst);
        });
    }
    let mut code = 0u8;
    let mut shell_reported = false;
    let granted_stop = || relay.as_ref().is_some_and(|relay| relay.stopped());
    loop {
        if sys::stop_requested() || control_ended.load(Ordering::SeqCst) {
            break;
        }
        if let Some(channel) = channel.as_ref()
            && !shell_reported
            && let Some(reason) = channel.ended()
        {
            emit(json!({ "event": "shell-closed", "code": reason.code }));
            shell_reported = true;
            // Under --hold the control pipe ends with the shell, which stops the edge. Under --spawn the
            // channel is all that ties the server to its app: it stops with it, as it did inside it.
            if spawn {
                break;
            }
        }
        if granted_stop() {
            // The server answered the shell's `server.stop` and is exiting by itself.
            break;
        }
        if let Some(supervised) = child.as_mut()
            && let Some(status) = supervised.try_exit()
        {
            if let Some(relay) = &relay {
                // What it wrote last may still be on its way: a granted stop among it is no crash.
                relay.wait_ended(Duration::from_secs(2));
            }
            // A stop whose answer was lost was carried out if the server ends well soon after.
            // If it goes on for as long as it may be without a link, it had refused.
            let stop_asked = relay
                .as_ref()
                .and_then(|relay| relay.stop_unanswered_for())
                .is_some_and(|since| since <= relink_timeout);
            if granted_stop() || (status.success() && stop_asked) {
                break;
            }
            emit(json!({ "event": "child-exited", "pid": supervised.pid, "status": supervise::describe(status) }));
            code = CHILD_EXITED;
            break;
        }
        if relay
            .as_ref()
            .and_then(|relay| relay.unlinked_for())
            .is_some_and(|since| since > relink_timeout)
        {
            // The app can neither ask this server anything nor stop it: end it, and say so.
            emit(json!({ "event": "server-unlinked" }));
            code = CHILD_EXITED;
            break;
        }
        if let Some(supervised) = child.as_mut()
            && let Some(status) = supervised.watchdog_exit()
        {
            // Without its watchdog a kill -9 of the edge would leave the child running: stop it now.
            emit(json!({ "event": "watchdog-exited", "status": supervise::describe(status) }));
            code = CHILD_EXITED;
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    proxy.stop();
    let _ = accept.join();
    // The tunnels end with the edge. Only an app that quits also has the servers it started on its remotes stopped.
    let quits = granted_stop();
    let closing = remotes.map(|remotes| thread::spawn(move || remotes.close_all(quits)));
    // A server that is the edge's child still calls the shell while it stops (it releases its browser leases).
    if let Some(channel) = channel.as_ref().filter(|_| hold) {
        channel.close();
    }
    // Connections end once their sockets are shut.
    if !proxy.wait_idle(Duration::from_secs(10)) {
        emit(json!({ "event": "connections-still-open" }));
    }
    if granted_stop() {
        if let Some(supervised) = child.as_mut() {
            supervised.wait_exit(grace);
        }
    } else if let Some(relay) = &relay {
        relay.refuse_stop();
    }
    let outcome = child.as_mut().map(|c| c.stop(grace));
    // First the channel: a remote that is telling an app which reads nothing more would never close.
    if let Some(channel) = channel.as_ref() {
        channel.close();
    }
    if let Some(closing) = closing {
        let _ = closing.join();
    }
    drop(gate_listener);
    drop(relay_listener);
    drop(own_sockets);
    drop(owned_dir);
    emit(json!({ "event": "stopped", "child": outcome, "connections": proxy.accepted.load(Ordering::SeqCst) }));
    Ok(code)
}

/// Sets the buffers of the server's listening private socket (descriptor `--fd`).
fn tune_upstream(args: &Args) -> Result<u8, String> {
    let fd: i32 = args.required("--fd")?.parse().map_err(|_| "--fd must be a descriptor number")?;
    if fd < 3 {
        return Err("--fd must be 3 or higher".into());
    }
    sys::check_unix_listener(fd).map_err(|e| format!("--fd {fd}: {e}"))?;
    let (send, receive) = sys::set_socket_buffers(fd, sys::UPSTREAM_SOCKET_BUFFER).map_err(|e| format!("--fd {fd}: {e}"))?;
    emit(json!({ "event": "tuned", "sndbuf": send, "rcvbuf": receive }));
    Ok(0)
}

/// Says why the command did not run; a stderr nobody reads does not keep the edge from exiting.
fn refuse(error: &str) {
    let _ = util::log_line(format!("devryan-edge: {error}")).recv_timeout(Duration::from_secs(1));
}

fn main() -> ExitCode {
    std::sync::LazyLock::force(&STARTED);
    let argv: Vec<String> = std::env::args().skip(1).collect();
    // Started by an `ssh` of the edge's: nothing but the messenger of its question.
    if let Some(socket) = std::env::var_os(askpass::SOCKET_ENV) {
        return ExitCode::from(askpass::messenger(std::path::Path::new(&socket), argv.first().map_or("", String::as_str)));
    }
    let Some(command) = argv.first().cloned() else {
        eprintln!("usage: devryan-edge serve ... (packages/native/DOCUMENTATION.md)");
        return ExitCode::from(REFUSED);
    };
    let args = match parse(&command, &argv[1..]) {
        Ok(args) => args,
        Err(error) => {
            refuse(&error);
            return ExitCode::from(REFUSED);
        }
    };
    let result = match command.as_str() {
        "serve" => serve(&args),
        "watchdog" => (|| {
            let pgid: i32 = args.required("--pgid")?.parse().map_err(|_| "--pgid must be a number")?;
            let grace = args.millis("--grace-ms")?.unwrap_or(Duration::from_millis(20_000));
            Ok(supervise::watchdog_main(pgid, args.required("--expect")?, grace) as u8)
        })(),
        "tune-upstream" => tune_upstream(&args),
        other => Err(format!("unknown command {other:?}")),
    };
    match result {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            // A refusal: the command did not run (see packages/native/DOCUMENTATION.md).
            refuse(&error);
            ExitCode::from(REFUSED)
        }
    }
}
