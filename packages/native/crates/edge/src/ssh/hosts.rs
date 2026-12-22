//! The host names in the user's SSH config, offered when the user asks for an
//! import. Only `Host` and `Include` lines are looked at, only names leave.

use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::command;

const MAX_FILE: u64 = 1024 * 1024;
const MAX_FILES: usize = 256;

/// `pattern` with `*` and `?`, as `ssh` matches file names.
fn matches(pattern: &[u8], name: &[u8]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some((b'*', rest)) => (0..=name.len()).any(|skip| matches(rest, &name[skip..])),
        Some((b'?', rest)) => !name.is_empty() && matches(rest, &name[1..]),
        Some((byte, rest)) => name.first() == Some(byte) && matches(rest, &name[1..]),
    }
}

fn included(token: &str, home: &Path, base: &Path) -> Vec<PathBuf> {
    let path = match token.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => base.join(token),
    };
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    if !name.contains(['*', '?']) {
        return vec![path];
    }
    let mut found: Vec<PathBuf> = path
        .parent()
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| matches(name.as_bytes(), entry.file_name().to_string_lossy().as_bytes()))
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found
}

fn read(file: &Path, home: &Path, base: &Path, seen: &mut HashSet<PathBuf>, take: &mut impl FnMut(&str)) {
    let Ok(file) = file.canonicalize() else { return };
    if seen.len() >= MAX_FILES || !file.is_file() || !seen.insert(file.clone()) {
        return;
    }
    let mut text = Vec::new();
    if std::fs::File::open(&file).and_then(|open| open.take(MAX_FILE).read_to_end(&mut text)).is_err() {
        return;
    }
    for line in String::from_utf8_lossy(&text).lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        let Some((keyword, rest)) = line.split_once(|c: char| c.is_whitespace() || c == '=') else {
            continue;
        };
        let tokens = rest.split_whitespace().map(|token| token.trim_matches(['"', '=']));
        if keyword.eq_ignore_ascii_case("host") {
            tokens.for_each(&mut *take);
        } else if keyword.eq_ignore_ascii_case("include") {
            for path in tokens.flat_map(|token| included(token, home, base)) {
                read(&path, home, base, seen, take);
            }
        }
    }
}

/// The hosts of `<home>/.ssh/config` and of the system's file, by name; the user's own first.
pub fn import(home: &Path, system: &Path) -> Value {
    let mut hosts = BTreeMap::new();
    for (file, source) in [(home.join(".ssh/config"), "user"), (system.to_owned(), "global")] {
        let base = file.parent().unwrap_or(Path::new("/")).to_owned();
        read(&file, home, &base, &mut HashSet::new(), &mut |host| {
            let pattern = host.contains(['*', '?']);
            let name = host.replace(['*', '?'], "x");
            if host != "*" && !host.starts_with('!') && command::parse(&format!("ssh {name}")).is_ok() {
                hosts
                    .entry(host.to_owned())
                    .or_insert_with(|| json!({ "host": host, "pattern": pattern, "source": source, "sshCommand": format!("ssh {host}") }));
            }
        });
    }
    hosts.into_values().collect()
}
