//! Links that open in the app: `devryan://session/<id>`, `devryan://project/<path>`
//! and `devryan://host/<id>`, by today's rules (`parseDeepLink` in
//! `packages/electron/main.mjs`). Whoever writes a web page writes these: a link
//! only ever shows something, and what it names is checked by whoever shows it.
//! The system learns of the schemes from the bundle.

/// `openchamber` is the name from before the rename; its links keep working.
pub const SCHEMES: [&str; 2] = ["devryan", "openchamber"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Session(String),
    Project(String),
    Host(String),
}

impl Link {
    pub fn read(link: &str) -> Option<Self> {
        let rest = after_scheme(link)?;
        let path = rest.split(['?', '#']).next()?;
        let (kind, path) = path.split_once('/')?;
        let mut parts = vec![];
        for part in path.split('/').filter(|part| !part.is_empty()) {
            // As a browser reads a path, before the escapes.
            match part {
                "." => {}
                ".." => drop(parts.pop()),
                part => parts.push(part),
            }
        }
        let value = unescape(&parts.join("/"))?;
        if value.is_empty() || value.chars().any(char::is_control) {
            return None;
        }
        match kind {
            "session" => Some(Self::Session(value)),
            "project" => Some(Self::Project(value)),
            "host" => Some(Self::Host(value)),
            _ => None,
        }
    }
}

/// Whether the system would open this with the app, whatever it says.
pub fn ours(link: &str) -> bool {
    after_scheme(link).is_some()
}

fn after_scheme(link: &str) -> Option<&str> {
    let (scheme, rest) = link.trim().split_once("://")?;
    SCHEMES.iter().any(|own| own.eq_ignore_ascii_case(scheme)).then_some(rest)
}

/// `decodeURIComponent`: `None` for what it throws at.
fn unescape(text: &str) -> Option<String> {
    let mut bytes = text.bytes();
    let mut plain = vec![];
    while let Some(byte) = bytes.next() {
        plain.push(match byte {
            b'%' => {
                let mut digit = || char::from(bytes.next()?).to_digit(16);
                (digit()? * 16 + digit()?) as u8
            }
            byte => byte,
        });
    }
    String::from_utf8(plain).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_names_of_the_app_open_a_session_a_project_and_a_host() {
        for scheme in ["devryan", "openchamber", "DevRyan"] {
            let read = |rest: &str| Link::read(&format!("{scheme}://{rest}"));
            assert_eq!(read("session/ses_1"), Some(Link::Session("ses_1".into())));
            assert_eq!(read("session/ses_1/?from=mail#top"), Some(Link::Session("ses_1".into())));
            assert_eq!(read("project/%2FUsers%2Fme%2Fa%20b"), Some(Link::Project("/Users/me/a b".into())));
            assert_eq!(read("project/a/./x/../b"), Some(Link::Project("a/b".into())));
            assert_eq!(read("host/local"), Some(Link::Host("local".into())));
        }
    }

    #[test]
    fn anything_else_is_no_link() {
        let bad = "devryan:session/1 devryan://session devryan://session/ devryan://settings/x devryan://session/%zz \
            devryan://session/%ff devryan://session/a%0Ab https://session/1 devryan://user@session/1 devryan://session:1/1 \
            devryan://session/%2 file:///session/1";
        for bad in bad.split_whitespace().chain([""]) {
            assert_eq!(Link::read(bad), None, "{bad}");
        }
    }
}
