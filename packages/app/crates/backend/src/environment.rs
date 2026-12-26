//! What the edge is started with. An environment given to a process at its start
//! stays readable to this user's other processes (`ps`), so the launch secrets
//! among the server's variables go with the key on descriptor 3 and the server
//! puts them back (`packages/web/server/lib/edge/child-secrets.js`). Which ones
//! they are is `@devryan/shared-runtime/lib/launch-secret-names.js`'s rule;
//! `tests/launch_secrets.rs` holds the two together.

use std::collections::BTreeMap;
use std::ffi::OsString;

/// The hand-over marker of `devryan serve`, which is not how this server is started.
const MARKER: &str = "DEVRYAN_LAUNCH_SECRETS";
const NAMES: [&str; 10] = [
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "PASSPHRASE",
    "CREDENTIAL",
    "AUTHORIZATION",
    "AUTH_CONTENT",
    "CRED_CONTENTS",
    "APIKEY",
];

pub struct Split {
    /// What the edge, and through it the server, starts with.
    pub plain: BTreeMap<OsString, OsString>,
    pub secret: BTreeMap<String, String>,
}

pub fn split(environment: impl Iterator<Item = (OsString, OsString)>) -> Split {
    let mut split = Split {
        plain: BTreeMap::new(),
        secret: BTreeMap::new(),
    };
    for (name, value) in environment {
        let (known, text) = (name.to_string_lossy(), value.to_string_lossy());
        if known == MARKER {
            continue;
        }
        if is_launch_secret(&known, &text) {
            split.secret.insert(known.into_owned(), text.into_owned());
        } else {
            split.plain.insert(name, value);
        }
    }
    split
}

pub fn is_launch_secret(name: &str, value: &str) -> bool {
    let name = name.to_ascii_uppercase();
    NAMES.iter().any(|part| name.contains(part))
        || name.ends_with("_KEY")
        || name.contains("API_KEY")
        || is_authorization_header(value)
        // A runtime can read its proxy before the secrets arrive.
        || (has_url_with_password(value) && !name.ends_with("_PROXY"))
}

/// `Authorization:` as a word, such as in Git's `http.extraHeader`.
fn is_authorization_header(value: &str) -> bool {
    let value = value.to_ascii_lowercase();
    value.match_indices("authorization").any(|(at, word)| {
        let begins = !value[..at].ends_with(|letter: char| letter.is_ascii_alphanumeric() || letter == '_');
        begins && value[at + word.len()..].trim_start().starts_with(':')
    })
}

/// `://user:password@`, such as a database's connection string.
fn has_url_with_password(value: &str) -> bool {
    value.match_indices("://").any(|(at, mark)| {
        let rest = &value[at + mark.len()..];
        let end = rest
            .find(|letter: char| letter == '/' || letter == '@' || letter.is_whitespace())
            .unwrap_or(rest.len());
        rest[end..].starts_with('@') && rest[..end].split_once(':').is_some_and(|(_, password)| !password.is_empty())
    })
}
