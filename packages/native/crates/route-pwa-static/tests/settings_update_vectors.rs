//! The settings update path against the server's own JavaScript: settings-update-vectors.json (written by
//! generate-settings-update-vectors.mjs from the real helpers, composed as project-icons-composition.mjs composes
//! them) holds, per case, `sanitizeSettingsUpdate` and `formatSettingsResponse` of an input, and `persistSettings` of
//! changes over a seeded settings file (the answer and the file written). Each answer is compared as `JSON.stringify`
//! gives it and as `describe` writes it (with `undefined` members and -0).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use devryan_js_layer::js::{JsStr, Key, Value, number_to_string, write_json_string};
use devryan_route_plans::jsv::{self, get};
use devryan_route_pwa_static::fsx::Failure;
use devryan_route_pwa_static::icons::sha1_hex;
use devryan_route_pwa_static::jsx;
use devryan_route_pwa_static::pathjs::units;
use devryan_route_pwa_static::settings::Settings;

const VECTORS: &str = include_str!("settings-update-vectors.json");

/// The generator's `describe`: JSON with `undefined` and -0 written out.
fn describe(out: &mut Vec<u8>, value: &Value) {
    match value {
        Value::Undefined => out.extend_from_slice(b"undefined"),
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(flag) => out.extend_from_slice(if *flag { b"true" } else { b"false" }),
        Value::Number(n) if *n == 0.0 && n.is_sign_negative() => out.extend_from_slice(b"-0"),
        Value::Number(n) => out.extend_from_slice(number_to_string(*n).as_bytes()),
        Value::String(text) => write_json_string(out, text.units()),
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                describe(out, item);
            }
            out.push(b']');
        }
        Value::Object(object) => {
            out.push(b'{');
            for (index, (key, member)) in object.entries().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                match key {
                    Key::Index(index) => out.extend_from_slice(format!("\"{index}\"").as_bytes()),
                    Key::Named(name) => write_json_string(out, name.units()),
                }
                out.push(b':');
                describe(out, member);
            }
            out.push(b'}');
        }
    }
}

/// The generator's `digest`: the text, or `sha1:<hex>:<length>` past 16 KiB.
fn digest(utf8: &[u8]) -> String {
    let text = devryan_config_text::js::from_utf8(utf8);
    if text.len() > 16384 {
        format!("sha1:{}:{}", sha1_hex(&text), text.len())
    } else {
        String::from_utf16_lossy(&text)
    }
}

/// The generator's `compact` undone: `@@<letter>*<count>@@` back to the run.
fn expand(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("@@") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after.find("@@").expect("a closed run marker");
        let (letter, count) = after[..end].split_once('*').expect("a run marker");
        out.push_str(&letter.repeat(count.parse().expect("a run count")));
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

/// An outcome as the generator records it: `{ json, describe }` or `{ throws }`.
fn outcome(result: &Result<Value, Failure>) -> String {
    match result {
        Ok(value) => {
            let mut described = Vec::new();
            describe(&mut described, value);
            format!("json {}\ndescribe {}", digest(&jsv::json(value)), digest(&described))
        }
        Err(failure) => format!("throws {}", failure.message.clone().unwrap_or_else(|| "<no message>".to_owned())),
    }
}

fn expected(recorded: &Value) -> String {
    let text = |key: &str| jsv::as_str(get(recorded, key)).map(JsStr::to_string_lossy);
    match text("throws") {
        Some(message) => format!("throws {message}"),
        None => format!("json {}\ndescribe {}", text("json").unwrap_or_default(), text("describe").unwrap_or_default()),
    }
}

fn vectors() -> Value {
    jsv::parse(VECTORS.as_bytes()).expect("the vectors parse")
}

fn home(vectors: &Value) -> Vec<u16> {
    jsv::as_str(get(vectors, "home")).expect("a home").units().to_vec()
}

/// A scratch folder under the OS temp dir, removed (by its exact path) when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!("devryan-settings-update-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("a scratch folder");
        Scratch(path)
    }

    fn units(&self) -> Vec<u16> {
        units(self.0.to_str().expect("a UTF-8 temp path"))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn sanitize_and_format_match_the_javascript() {
    let vectors = vectors();
    // The generator ran in `/` (a relative path resolves against it); nothing else in this binary reads the cwd.
    std::env::set_current_dir(jsv::as_str(get(&vectors, "cwd")).expect("a cwd").to_string_lossy()).expect("the cwd");
    let settings = Settings::new(&units("/nonexistent-data-root"), &home(&vectors));
    let Value::Array(cases) = get(&vectors, "sanitize") else {
        panic!("no sanitize cases")
    };
    assert!(cases.len() > 200, "{} cases", cases.len());
    let mut failures: Vec<String> = Vec::new();
    for case in cases {
        let name = jsv::as_str(get(case, "name")).expect("a name").to_string_lossy();
        let input = expand(&jsv::as_str(get(case, "input")).expect("an input").to_string_lossy());
        let payload = jsv::parse(input.as_bytes()).expect("the input parses");
        for (step, result) in [
            ("sanitize", settings.sanitize_settings_update(&payload)),
            ("format", settings.format_settings_response(&payload)),
        ] {
            let (actual, wanted) = (outcome(&result), expected(get(case, step)));
            if actual != wanted {
                failures.push(format!("{name} ({step}):\n  rust: {actual}\n  node: {wanted}"));
            }
        }
    }
    assert!(failures.is_empty(), "{} mismatches:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn persist_matches_the_javascript() {
    let vectors = vectors();
    let Value::Array(cases) = get(&vectors, "persist") else {
        panic!("no persist cases")
    };
    let mut failures: Vec<String> = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let name = jsv::as_str(get(case, "name")).expect("a name").to_string_lossy();
        let scratch = Scratch::new(&format!("persist-{index}"));
        let settings_path = scratch.path().join("settings.json");
        if let Some(seed) = jsv::as_str(get(case, "seed")) {
            std::fs::write(&settings_path, seed.to_string_lossy()).expect("the seed");
        }
        let changes = jsv::parse(jsv::as_str(get(case, "changes")).expect("changes").to_string_lossy().as_bytes()).expect("changes parse");
        let settings = Settings::new(&scratch.units(), &home(&vectors));
        let (actual, wanted) = (outcome(&settings.persist_settings(&changes)), expected(get(case, "answer")));
        if actual != wanted {
            failures.push(format!("{name} (answer):\n  rust: {actual}\n  node: {wanted}"));
        }
        let file = std::fs::read_to_string(&settings_path).ok();
        let wanted_file = jsv::as_str(get(case, "file")).map(JsStr::to_string_lossy);
        if file != wanted_file {
            failures.push(format!("{name} (file):\n  rust: {file:?}\n  node: {wanted_file:?}"));
        }
        let leftovers: Vec<String> = std::fs::read_dir(scratch.path())
            .expect("the data folder")
            .map(|entry| entry.expect("an entry").file_name().to_string_lossy().into_owned())
            .filter(|entry| entry.starts_with("settings.json.tmp-"))
            .collect();
        if !leftovers.is_empty() {
            failures.push(format!("{name}: temporary files left {leftovers:?}"));
        }
    }
    assert!(failures.is_empty(), "{} mismatches:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn persist_writes_reads_back_and_answers() {
    let scratch = Scratch::new("read-back");
    let settings = Settings::new(&scratch.units(), &units("/home/harness"));
    let changes =
        jsv::parse(br#"{"projects":[{"id":"legacy","path":"/code/one","label":"One"}],"defaultModel":"a/b","pwaAppName":" My  App "}"#).expect("changes");
    let answer = settings.persist_settings(&changes).expect("persisted");
    let text = |value: &Value| String::from_utf8(jsx::stringify(value)).expect("UTF-8");
    assert_eq!(
        text(&answer),
        r#"{"projects":[{"id":"path_L2NvZGUvb25l","path":"/code/one","label":"One"}],"activeProjectId":"path_L2NvZGUvb25l","approvedDirectories":["/code/one"],"securityScopedBookmarks":[],"defaultModel":"a/b","pwaAppName":"My App","hasManagedRemoteTunnelToken":false,"pwaOrientation":"system","mobileKeyboardMode":"native","pinnedDirectories":[],"showReasoningTraces":false}"#
    );
    // The read path sees what was written (its migrations add the theme and notification defaults).
    let read = settings.read_migrated().expect("read back");
    assert_eq!(text(get(&read, "projects")), text(get(&answer, "projects")));
    assert!(jsv::is(get(&read, "activeProjectId"), "path_L2NvZGUvb25l"));
    assert!(jsv::is(get(&read, "defaultModel"), "a/b"));
    // A second write with `undefined` members drops the stored value from the file.
    let cleared = settings
        .persist_settings(&jsv::parse(br#"{"defaultModel":"  "}"#).expect("changes"))
        .expect("persisted");
    assert!(matches!(get(&cleared, "defaultModel"), Value::Undefined));
    let file = std::fs::read_to_string(scratch.path().join("settings.json")).expect("the file");
    assert!(!file.contains("defaultModel"), "{file}");
    assert!(file.contains("\"path_L2NvZGUvb25l\""), "{file}");
}

#[test]
fn a_failed_write_carries_nodes_message_and_leaves_no_temporary() {
    let scratch = Scratch::new("failed-write");
    let target = scratch.path().join("settings.json");
    std::fs::create_dir(&target).expect("a folder where the file goes");
    let settings = Settings::new(&scratch.units(), &units("/home/harness"));
    let failure = settings
        .persist_settings(&jsv::parse(br#"{"themeId":"x"}"#).expect("changes"))
        .expect_err("the rename fails");
    let message = failure.message.expect("a message");
    let target_text = target.to_str().expect("UTF-8");
    assert!(
        message.starts_with(&format!("EISDIR: illegal operation on a directory, rename '{target_text}.tmp-"))
            && message.ends_with(&format!("' -> '{target_text}'")),
        "{message}"
    );
    let entries: Vec<String> = std::fs::read_dir(scratch.path())
        .expect("the data folder")
        .map(|entry| entry.expect("an entry").file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["settings.json".to_owned()]);
}

#[test]
fn persists_run_one_at_a_time() {
    let scratch = Scratch::new("serialized");
    let settings = Arc::new(Settings::new(&scratch.units(), &units("/home/harness")));
    let events = ["completion", "planReady", "error", "question", "permission", "subtask"];
    let threads: Vec<_> = events
        .iter()
        .map(|event| {
            let settings = Arc::clone(&settings);
            let changes = format!(r#"{{"notificationTemplates":{{"{event}":{{"title":"T {event}","message":"M"}}}}}}"#);
            std::thread::spawn(move || settings.persist_settings(&jsv::parse(changes.as_bytes()).expect("changes")).expect("persisted"))
        })
        .collect();
    for thread in threads {
        thread.join().expect("a persist");
    }
    let file = jsv::parse(&std::fs::read(scratch.path().join("settings.json")).expect("the file")).expect("JSON");
    for event in events {
        let title = format!("T {event}");
        assert!(jsv::is(get(get(get(&file, "notificationTemplates"), event), "title"), &title), "{event} lost");
    }
}
