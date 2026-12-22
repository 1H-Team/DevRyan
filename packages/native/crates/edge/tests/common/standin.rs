//! A stand-in for `ssh`, `sshd` and the remote: this test's own executable
//! under the name `ssh`, first in a made-up `PATH`. It plays the steps in
//! `$HOME/plan` (a made-up home) and writes what it was given to `$HOME`:
//! its arguments and the names of its environment to `seen`, the answers it
//! got to `answers`.
//!
//! Steps: `say TEXT` (stderr), `flood` (stderr without end), `ask PROMPT`
//! (through `SSH_ASKPASS`; it goes on whatever the answer), `between PROMPT` (the same, with a
//! shell between it and the messenger, whose process id is in `$HOME/between`), `tell TEXT` (as for
//! a security key), `login` (binds the control socket), `wait FILE`, `exit CODE`. After
//! the last step it stays, as `ssh -N` does, until it is ended.
//!
//! Started with another connection's control socket it is what `ssh` is then:
//! `-O forward` has the first process listen and pass bytes on, and `sh -s`
//! runs here, with `$HOME/remote` as its home. If `$HOME/output` exists, the
//! remote says what is in it instead (`endless` and `silent` are names, not texts).
//! If `$HOME/old` exists it is an `ssh` that does not know `ForkAfterAuthentication`.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Stdio, exit};
use std::time::Duration;

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").expect("a made-up HOME"))
}

pub fn note(file: &str, line: &str) {
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(home().join(file)).expect("a note");
    file.write_all(format!("{line}\n").as_bytes()).expect("a note");
}

/// The value of `name=` among the `-o` options.
pub fn option(args: &[String], name: &str) -> Option<String> {
    let start = format!("{name}=");
    args.iter()
        .find_map(|arg| arg.strip_prefix(&start))
        .map(|value| value.trim_matches('"').replace("%%", "%"))
}

fn ask(prompt: &str, hint: Option<&str>) {
    let mut command = Command::new(std::env::var("SSH_ASKPASS").expect("SSH_ASKPASS"));
    command.arg(prompt);
    if let Some(hint) = hint {
        command.env("SSH_ASKPASS_PROMPT", hint);
    }
    let output = command.output().expect("the messenger");
    let answer = String::from_utf8(output.stdout).expect("text");
    note(
        "answers",
        &if output.status.success() {
            format!("got {}", answer.trim_end_matches('\n'))
        } else {
            "refused".into()
        },
    );
}

/// Passes what arrives at `spec` (`-L` as `HOST:PORT:HOST:PORT`) on; false when it cannot listen there.
fn listen(kind: &str, spec: &str) -> bool {
    let parts: Vec<&str> = spec.split(':').collect();
    if kind != "-L" {
        return true;
    }
    let target = format!("{}:{}", parts[2], parts[3]);
    let Ok(listener) = TcpListener::bind(format!("{}:{}", parts[0], parts[1])) else {
        return false;
    };
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let Ok(server) = TcpStream::connect(&target) else { continue };
            for (mut from, mut to) in [(client.try_clone().unwrap(), server.try_clone().unwrap()), (server, client)] {
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut from, &mut to);
                    let _ = to.shutdown(std::net::Shutdown::Write);
                });
            }
        }
    });
    true
}

/// The logged-in `ssh`: answers those that come through its control socket.
fn master(socket: UnixListener) {
    for mut client in socket.incoming().flatten() {
        let mut line = String::new();
        let _ = BufReader::new(client.try_clone().unwrap()).read_line(&mut line);
        let words: Vec<&str> = line.split_whitespace().collect();
        let done = words.first() != Some(&"forward") || listen(words[1], words[2]);
        let _ = client.write_all(if done { b"y" } else { b"n" });
    }
}

/// An `ssh` that goes through another's connection.
fn through(args: &[String]) -> ! {
    let Ok(mut master) = UnixStream::connect(option(args, "ControlPath").expect("ControlPath")) else {
        exit(255)
    };
    let forward = args
        .iter()
        .position(|arg| arg == "forward")
        .map(|at| format!("forward {} {}", args[at + 1], args[at + 2]));
    writeln!(master, "{}", forward.clone().unwrap_or_else(|| "run".into())).expect("the first ssh");
    let mut answer = [0u8; 1];
    let _ = master.read_exact(&mut answer);
    if forward.is_some() || answer != *b"y" {
        exit(if answer == *b"y" { 0 } else { 255 });
    }
    assert_eq!(args.last().map(String::as_str), Some("sh -s"), "the one command");
    match std::fs::read(home().join("output")).as_deref() {
        Ok(b"endless") => while std::io::stdout().write_all(&[b'x'; 4096]).is_ok() {},
        Ok(b"silent") => std::thread::sleep(Duration::from_secs(600)),
        Ok(text) => std::io::stdout().write_all(text).expect("stdout"),
        Err(_) => {
            let remote = home().join("remote");
            let mut shell = Command::new("/bin/sh");
            shell
                .arg("-s")
                .env_clear()
                .env("HOME", &remote)
                .env("PATH", format!("{}:/usr/bin:/bin", remote.join("bin").display()));
            let mut script = String::new();
            std::io::stdin().read_to_string(&mut script).expect("the script");
            // This machine's own programs are not the made-up remote's.
            let script = script.replace(":/usr/local/bin:/opt/homebrew/bin", "");
            let mut shell = shell.stdin(Stdio::piped()).spawn().expect("sh");
            shell.stdin.take().expect("stdin").write_all(script.as_bytes()).expect("the script");
            exit(shell.wait().expect("sh").code().unwrap_or(255));
        }
    }
    exit(0)
}

pub fn ssh(args: &[String]) -> ! {
    if home().join("old").exists() && option(args, "ForkAfterAuthentication").is_some() {
        eprintln!("command-line: line 0: Bad configuration option: forkafterauthentication");
        exit(255);
    }
    if args.iter().any(|arg| arg == "-G") {
        exit(0);
    }
    note("seen", &args.join("\u{1f}"));
    if option(args, "ControlMaster").as_deref() == Some("no") {
        through(args);
    }
    note("pids", &std::process::id().to_string());
    for (name, value) in std::env::vars() {
        // Names, and the values this test made up itself.
        let ours = name.starts_with("SSH_") || name.starts_with("DEVRYAN_");
        note("environment", &if ours { format!("{name}={value}") } else { name });
    }
    for step in std::fs::read_to_string(home().join("plan")).expect("a plan").lines() {
        let (step, rest) = step.split_once(' ').unwrap_or((step, ""));
        match step {
            "say" => eprintln!("{rest}"),
            "flood" => {
                std::thread::spawn(|| while std::io::stderr().write_all(&[b'.'; 4096]).is_ok() {});
            }
            "ask" => ask(&rest.replace("\\n", "\n"), None),
            "between" => {
                let script = "echo $$ > \"$HOME/between\"; \"$SSH_ASKPASS\" \"$0\" > \"$HOME/late\"; :";
                let _ = Command::new("/bin/sh").args(["-c", script, rest]).status();
            }
            "tell" => ask(rest, Some("none")),
            "login" => {
                let socket = UnixListener::bind(option(args, "ControlPath").expect("ControlPath")).expect("the control socket");
                std::thread::spawn(move || master(socket));
            }
            "wait" => {
                while !home().join(rest).exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            "exit" => exit(rest.parse().expect("a code")),
            other => panic!("no such step: {other}"),
        }
    }
    std::thread::sleep(Duration::from_secs(600));
    exit(0)
}
