//! A stand-in for `ssh`, `sshd` and the remote: this test's own executable
//! under the name `ssh`, first in a made-up `PATH`. It plays the steps in
//! `$HOME/plan` (a made-up home) and writes what it was given to `$HOME`:
//! its arguments and the names of its environment to `seen`, the answers it
//! got to `answers`.
//!
//! Steps: `say TEXT` (stderr), `flood` (stderr without end), `ask PROMPT`
//! (through `SSH_ASKPASS`; it goes on whatever the answer), `tell TEXT` (as for a security
//! key), `login` (binds the control socket), `wait FILE`, `exit CODE`. After
//! the last step it stays, as `ssh -N` does, until it is ended.
#![allow(dead_code)]

use std::io::Write;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Command, exit};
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

pub fn ssh(args: &[String]) -> ! {
    note("seen", &args.join("\u{1f}"));
    for (name, value) in std::env::vars() {
        // Names, and the values this test made up itself.
        let ours = name.starts_with("SSH_") || name.starts_with("DEVRYAN_");
        note("environment", &if ours { format!("{name}={value}") } else { name });
    }
    let mut control = None;
    for step in std::fs::read_to_string(home().join("plan")).expect("a plan").lines() {
        let (step, rest) = step.split_once(' ').unwrap_or((step, ""));
        match step {
            "say" => eprintln!("{rest}"),
            "flood" => {
                std::thread::spawn(|| while std::io::stderr().write_all(&[b'.'; 4096]).is_ok() {});
            }
            "ask" => ask(&rest.replace("\\n", "\n"), None),
            "tell" => ask(rest, Some("none")),
            "login" => control = Some(UnixListener::bind(option(args, "ControlPath").expect("ControlPath")).expect("the control socket")),
            "wait" => {
                while !home().join(rest).exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            "exit" => exit(rest.parse().expect("a code")),
            other => panic!("no such step: {other}"),
        }
    }
    let _control = control;
    std::thread::sleep(Duration::from_secs(600));
    exit(0)
}
