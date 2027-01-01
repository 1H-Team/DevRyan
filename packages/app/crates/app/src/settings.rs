//! The data root, and what the app reads of the server's `settings.json` before
//! there is a server to ask. The file is the server's: the app never writes it.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rune::ColorScheme;
use serde_json::{Value, json};

/// The folder every DevRyan process keeps its data in: `packages/shared-runtime/lib/data-root.js`,
/// whose rules these are.
pub fn data_root() -> Option<PathBuf> {
    root(&env::home_dir()?, |name| env::var_os(name))
}

fn root(home: &Path, variable: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let config = home.join(".config");
    let (current, legacy) = (config.join("devryan"), config.join("openchamber"));
    let named = ["DEVRYAN_DATA_DIR", "OPENCHAMBER_DATA_DIR"].into_iter().find_map(variable);
    let named = named.as_ref().and_then(|value| value.to_str()).map(str::trim).filter(|value| !value.is_empty());
    let named = named.and_then(|value| std::path::absolute(value).ok());
    if let Some(named) = named.filter(|named| *named != current && *named != legacy) {
        return Some(named);
    }
    // The old folder counts while it holds the data itself: once moved, it is a link to the new one.
    let holds = match fs::symlink_metadata(&legacy) {
        Ok(found) if found.is_dir() => true,
        Ok(found) if found.is_symlink() => fs::canonicalize(&legacy).is_ok_and(|target| fs::canonicalize(&current).ok() != Some(target)),
        _ => false,
    };
    Some(if holds { legacy } else { current })
}

/// The settings the server will start with, or `Null` when there are none that can be read: the selected
/// runtime bundle's, or the data root's while there is no bundle (`native-settings-directory.mjs`). The
/// bundle is not verified here: only the window's place and appearance are taken from the file.
pub fn read(root: &Path) -> Value {
    directory(root).as_deref().map(settings_in).unwrap_or_default()
}

/// `None` while nobody can say which it is.
fn directory(root: &Path) -> Option<PathBuf> {
    match bundles(env::home_dir().as_deref(), |name| env::var_os(name)) {
        Some(bundles) => data_of(&bundles, root),
        None => Some(root.into()),
    }
}

/// Notices that the server has written the settings.
pub struct Changes {
    directory: Box<dyn Fn() -> Option<PathBuf> + Send>,
    seen: Option<(PathBuf, SystemTime, u64)>,
}

impl Changes {
    pub fn of(root: PathBuf) -> Self {
        Self::within(move || directory(&root))
    }

    fn within(directory: impl Fn() -> Option<PathBuf> + Send + 'static) -> Self {
        Self {
            directory: Box::new(directory),
            seen: None,
        }
    }

    /// The settings, when they are others than at the last call. Ones that cannot be read are no change: they
    /// say nothing about what the user has removed.
    pub fn look(&mut self) -> Option<Value> {
        let file = (self.directory)()?.join("settings.json");
        let found = fs::metadata(&file).ok()?;
        let now = Some((file, found.modified().ok()?, found.len()));
        if now == self.seen {
            return None;
        }
        let settings = json_in(&now.as_ref()?.0)?;
        self.seen = now;
        Some(settings)
    }
}

fn settings_in(directory: &Path) -> Value {
    json_in(&directory.join("settings.json")).unwrap_or_default()
}

fn json_in(file: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(file).ok()?).ok()
}

/// Where the runtime bundles are: `runtime-bundle-root.js`.
fn bundles(home: Option<&Path>, variable: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let named = |name| variable(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    if let Some(root) = named("DEVRYAN_RUNTIME_BUNDLE_ROOT") {
        return Some(root);
    }
    let state = named("XDG_STATE_HOME").or_else(|| Some(home?.join(".local/state")))?;
    Some(state.join("devryan/runtime-bundles"))
}

/// The selected bundle's data directory, and `root` only where no bundle was ever selected: beside a selection
/// that cannot be read, the settings in `root` are an old copy.
fn data_of(bundles: &Path, root: &Path) -> Option<PathBuf> {
    let selection = match fs::read(bundles.join("selection.json")) {
        Ok(selection) => serde_json::from_slice::<Value>(&selection).ok()?,
        Err(error) if error.kind() == ErrorKind::NotFound => return Some(root.into()),
        Err(_) => return None,
    };
    let id = selection["selectedBundleID"].as_str()?;
    let plain = !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte));
    plain.then(|| bundles.join("bundles").join(id).join("web-data"))
}

/// The appearance the user chose, in today's order (`readThemeSource`): `themeVariant` is only what the
/// system had when the choice "system" was saved.
pub fn appearance(settings: &Value) -> ColorScheme {
    let (mode, variant) = (settings["themeMode"].as_str(), settings["themeVariant"].as_str());
    if mode == Some("system") || settings["useSystemTheme"] == true {
        return ColorScheme::System;
    }
    match mode.filter(|mode| ["light", "dark"].contains(mode)).or(variant) {
        Some("light") => ColorScheme::Light,
        Some("dark") => ColorScheme::Dark,
        _ => ColorScheme::System,
    }
}

/// The change to the settings that keeps `scheme`.
pub fn appearance_change(scheme: ColorScheme) -> Value {
    match scheme {
        ColorScheme::Light => json!({ "useSystemTheme": false, "themeVariant": "light" }),
        ColorScheme::Dark => json!({ "useSystemTheme": false, "themeVariant": "dark" }),
        _ => json!({ "useSystemTheme": true }),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::test_home::TestHome;

    #[test]
    fn the_data_root_is_the_servers() {
        let home = TestHome::new();
        let config = home.join(".config");
        let (current, legacy) = (config.join("devryan"), config.join("openchamber"));
        let none = |_: &str| None;
        assert_eq!(root(&home, none).unwrap(), current);
        fs::create_dir_all(&legacy).unwrap();
        assert_eq!(root(&home, none).unwrap(), legacy, "not moved yet");
        fs::rename(&legacy, &current).unwrap();
        symlink(&current, &legacy).unwrap();
        assert_eq!(root(&home, none).unwrap(), current, "moved, with a link in the old place");

        let named = |path: &'static str| move |name: &str| (name == "DEVRYAN_DATA_DIR").then(|| path.into());
        assert_eq!(root(&home, named("/elsewhere")).unwrap(), Path::new("/elsewhere"));
        assert_eq!(root(&home, named("  ")).unwrap(), current);
        let old = |name: &str| (name == "OPENCHAMBER_DATA_DIR").then(|| legacy.clone().into());
        assert_eq!(root(&home, old).unwrap(), current, "a default named in full is the default");
    }

    #[test]
    fn settings_that_cannot_be_read_are_none() {
        let home = TestHome::new();
        assert_eq!(settings_in(&home), Value::Null);
        fs::write(home.join("settings.json"), "{\"themeMode\":").unwrap();
        assert_eq!(settings_in(&home), Value::Null);
    }

    #[test]
    fn settings_are_noticed_once_when_they_change_and_not_while_they_cannot_be_read() {
        let home = TestHome::new();
        let (at, file) = (home.to_path_buf(), home.join("settings.json"));
        let mut changes = Changes::within(move || Some(at.clone()));
        assert_eq!(changes.look(), None);
        fs::write(&file, r#"{"a":1}"#).unwrap();
        assert_eq!(changes.look(), Some(json!({ "a": 1 })));
        assert_eq!(changes.look(), None);
        fs::write(&file, r#"{"a":"#).unwrap();
        assert_eq!(changes.look(), None);
        fs::remove_file(&file).unwrap();
        assert_eq!(changes.look(), None);
        fs::write(&file, r#"{"a":22}"#).unwrap();
        assert_eq!(changes.look(), Some(json!({ "a": 22 })));
    }

    /// Servers that an old copy does not know would be signed out of.
    #[test]
    fn a_selection_that_cannot_be_read_is_no_change_and_an_absent_one_is_the_data_root() {
        let home = TestHome::new();
        let (root, at) = (home.join("root"), home.join("bundles"));
        let data = at.join("bundles/one/web-data");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::write(root.join("settings.json"), r#"{"old":1}"#).unwrap();
        fs::write(data.join("settings.json"), r#"{"new":1}"#).unwrap();
        let (bundles, selection) = (at.clone(), at.join("selection.json"));
        let mut changes = Changes::within(move || data_of(&bundles, &root));
        assert_eq!(changes.look(), Some(json!({ "old": 1 })));
        fs::write(&selection, r#"{"selectedBundleID":"one"}"#).unwrap();
        assert_eq!(changes.look(), Some(json!({ "new": 1 })));
        for broken in ["", r#"{"selectedBundleID":"#, "{}"] {
            fs::write(&selection, broken).unwrap();
            assert_eq!(changes.look(), None, "{broken}");
        }
        fs::remove_file(&selection).unwrap();
        fs::create_dir(&selection).unwrap();
        assert_eq!(changes.look(), None, "a folder in its place");
    }

    #[test]
    fn the_selected_bundles_settings_count() {
        let home = TestHome::new();
        let at = bundles(Some(&home), |_| None).unwrap();
        assert_eq!(at, home.join(".local/state/devryan/runtime-bundles"));
        let root = Path::new("/root");
        assert_eq!(data_of(&at, root).as_deref(), Some(root), "no bundle yet");
        fs::create_dir_all(&at).unwrap();
        for (id, there) in [("one-2_3", true), ("", false), ("../../elsewhere", false)] {
            fs::write(at.join("selection.json"), json!({ "selectedBundleID": id }).to_string()).unwrap();
            assert_eq!(data_of(&at, root), there.then(|| at.join("bundles").join(id).join("web-data")), "{id}");
        }
        let named = |name: &str| (name == "DEVRYAN_RUNTIME_BUNDLE_ROOT").then(|| "/bundles".into());
        assert_eq!(bundles(Some(&home), named).unwrap(), Path::new("/bundles"));
    }

    #[test]
    fn the_chosen_appearance_is_read_as_it_was_kept() {
        for scheme in [ColorScheme::Light, ColorScheme::Dark, ColorScheme::System] {
            assert_eq!(appearance(&appearance_change(scheme)), scheme);
        }
        assert_eq!(appearance(&Value::Null), ColorScheme::System);
        assert_eq!(appearance(&json!({ "useSystemTheme": true, "themeVariant": "dark" })), ColorScheme::System);
        assert_eq!(appearance(&json!({ "themeMode": "dark", "themeVariant": "light" })), ColorScheme::Dark);
    }
}
