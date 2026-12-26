//! What the app opens outside itself: links in the browser, files and folders
//! in their own app or in Finder. The rules are today's
//! (`packages/electron/main.mjs`, `desktop_open_external_url`,
//! `desktop_open_path`, `desktop_reveal_path`).

use std::path::Path;
use std::process::{Command, Stdio};

use rune::Tx;

/// The links of the Help menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    ReportBug,
    RequestFeature,
    Discord,
}

impl Link {
    fn url(self) -> &'static str {
        match self {
            Self::ReportBug => "https://github.com/1H-Team/DevRyan/issues/new?template=bug_report.yml",
            Self::RequestFeature => "https://github.com/1H-Team/DevRyan/issues/new?template=feature_request.yml",
            Self::Discord => "https://discord.gg/ZYRSdnwwKA",
        }
    }
}

pub fn link(link: Link, tx: &mut Tx) {
    if let Err(refused) = url(link.url(), tx) {
        eprintln!("devryan-app: {refused}");
    }
}

/// Opens a web address in the browser: `http` and `https` and nothing else, whoever asks. A model's answer
/// or a tool's output can hold any address, and others start programs.
pub fn url(url: &str, tx: &mut Tx) -> Result<(), String> {
    let url = url.trim();
    if !is_web(url) {
        return Err("Only HTTP URLs can be opened externally".into());
    }
    // Rune's failure text may hold the address; an address may hold a token.
    tx.open_url_redacted(url).map_err(|_| "The address could not be opened".into())
}

fn is_web(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && !rest.is_empty()
        && !rest.starts_with('/')
        && !url.chars().any(|letter| letter.is_control() || letter.is_whitespace())
}

/// What `open` is told: a path of this machine, with the app the user chose for it.
fn arguments<'a>(path: &'a str, with: Option<&'a str>) -> Result<Vec<&'a str>, &'static str> {
    // Relative to nothing the user knows, and one that begins with a dash would be an option.
    if !Path::new(path).is_absolute() {
        return Err("Path is required");
    }
    Ok(match with.map(str::trim).filter(|app| !app.is_empty()) {
        Some(app) => vec!["-a", app, path],
        None => vec![path],
    })
}

/// Opens a file or folder in its own app, or in the app named.
pub fn path(path: &str, with: Option<&str>) -> Result<(), String> {
    run(&arguments(path.trim(), with)?)
}

/// Shows a file in Finder; a folder is opened there.
pub fn reveal(path: &str) -> Result<(), String> {
    let arguments = arguments(path.trim(), None)?;
    if Path::new(arguments[0]).is_dir() {
        return run(&arguments);
    }
    run(&["-R", arguments[0]])
}

fn run(arguments: &[&str]) -> Result<(), String> {
    let mut open = Command::new("/usr/bin/open");
    // It needs none of this app's environment, which can hold secrets that `ps` would show.
    open.env_clear()
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut open = open.spawn().map_err(|error| error.to_string())?;
    // It ends at once; somebody has to take its exit.
    std::thread::spawn(move || open.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_leave_the_app() {
        for good in [
            "https://example.com/a?b=c#d",
            "HTTP://localhost:3000",
            Link::ReportBug.url(),
            Link::Discord.url(),
        ] {
            assert!(is_web(good), "{good}");
        }
        let bad = "file:///etc/hosts javascript:alert(1) x-apple.systempreferences:a mailto:a@b.c /etc/hosts https:// http:///x devryan://session/1";
        for bad in bad.split(' ').chain(["", "https://a b", "https://a\nb"]) {
            assert!(!is_web(bad), "{bad}");
        }
    }

    #[test]
    fn a_path_is_never_an_option_of_the_program_that_opens_it() {
        assert_eq!(arguments("/a b", None), Ok(vec!["/a b"]));
        assert_eq!(arguments("/a", Some(" Zed ")), Ok(vec!["-a", "Zed", "/a"]));
        assert_eq!(arguments("/a", Some(" ")), Ok(vec!["/a"]));
        for bad in ["", "-R", "a/b", "~/a", "https://example.com"] {
            assert!(arguments(bad, None).is_err(), "{bad}");
        }
    }
}
