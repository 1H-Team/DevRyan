//! The client-engine vectors (`tests/client-vectors/<family>.ndjson`,
//! written by `scripts/client-conformance/client-vectors.mjs`): for every
//! family ported to Rust, generated calls and the answers its TypeScript
//! gives under V8 (Electron's Node), replayed here through the runner over
//! protocol 5, one case per call, with no recording, no Bun and no Node. Each
//! call's record (the arguments the engine saw, what it returned or threw,
//! the arguments after, a draft's change set) must equal V8's, identity
//! numbers compared as structure (renumbered by first appearance on both
//! sides) and the message of an error V8 wrote itself (`engineMessages`)
//! compared by class only, as the candidate comparer does.
//!
//! The families with a module port (`WITHOUT_VECTORS`) have no vectors yet: a
//! vector record holds no effects and the generators' V8 arm runs no port, so
//! their calls are judged on the product recordings only (`rust-runner.mjs`).
//! The reducer (package C3) is one: it calls the debug, abort-guard and revert
//! ports, the injected callbacks and the clock on most events. So are the
//! store families (package C4), ports or not: a call's observables are its
//! store's notifications (effects) and the state and change set of state
//! after it, from a state seeded before the case, none of which a vector
//! record carries (it holds the arguments, the result and a draft's change
//! set of one call on a fresh module). So are the time-driven families
//! (package C5): `directory-disposal` hands out closures that call the
//! caller's injected cleanup and scheduler (ports) and clears timers (effects),
//! and `child-store` is a class whose instance the test drives step by step
//! through handed-out methods, with persist-cache ports and an accounting
//! timer; a vector record carries no effect, no handed-out code and no `new`.
//! So are the async families (package C6): `abort-guard` keeps its state in
//! module bindings seeded before the case and calls its injected executor from
//! a timer, answered by a promise a settle input settles; `session-creation`
//! is a store with storage and principal ports whose async entry is judged by
//! its settles and `settled` effects. A vector record carries no state, no
//! effect, no settle and no job order. Nor do the async families of package
//! C7: `directory-bootstrap-request` is an async entry whose every call reads
//! the clock, sets a deadline timer and calls its injected transport (a port
//! answered by a promise), judged by its settles, timers and `settled`
//! effects; `claude-catalog-recovery` hands out `check`, whose calls are port
//! effects of its injected dependencies answered by promises, and is called
//! back from inside a port call (a nested input). Nor does `event-pipeline`
//! (package C8): its pure exports read the debug port (`coalescePartDeltaValue`
//! through `appendStreamingFieldDelta`), and `createEventPipeline` is a
//! transport loop whose every observable is an effect (reads of the platform's
//! globals, the SDK's stream, a WebSocket's `new` and handlers, timers, clock
//! reads, module ports) and whose cases are judged by their settles. Nor does
//! `bootstrap` (package C9): its three exports are async entries whose every
//! observable is an effect (the injected SDK's port calls and reads of its
//! answers, the caller's `set` and `getState`, the global `fetch` of
//! `/health`, the directory request, abort guard and streaming ports, backoff
//! timers), judged by their settles and `settled` effects. Nor do the four
//! detectors of package C11 that call the caller's plan-mode record
//! (`plan-proposed-detection`, `plan-completion-detection`,
//! `turn-completion-detection`, `session-plan-selection`, whose selector is
//! handed-out code): each record call is a port effect. Nor do the C12
//! families with ports, injected ports or module state: `session-selectors`
//! (the caller's `subscribe` and `notify`), `eviction` (the caller's pending
//! check), `subtask-agent` (the caller's parts reader), `reconnect-recovery`
//! (the abort guard's module port, the clock) and `client-message-id`
//! (module bindings seeded before the case, the clock and a
//! `crypto.getRandomValues` draw). Nor do the five families of package C13:
//! `streaming` and `notification-store` are stores (the latter with module
//! bindings, a port and clock reads), `pending-part-deltas` changes the
//! caller's Maps (drafts) against the clock and logs through the debug port,
//! and `provider-catalog-recovery` and `integration-ui-events` hand out
//! functions whose calls are port effects of their injected dependencies,
//! answered by promises. Nor do five families of package C14: two stores
//! (`primary-recovery-store`, `provider-recovery-store`), `transient-recovery`
//! (the caller's parts reader, an injected port) and two async functions over
//! injected dependencies (`provider-stall-recovery`, with a module port, and
//! `long-running-tool-recovery`), judged by their port effects, settles and
//! `settled` effects. Nor does the `feature-flags-store` store (package C15), nor `message-pagination-store` (package
//! C16a: a vanilla store in a module binding, whose state a vector record does not carry).
//!
//! The six pure families of package C11, the thirteen of package C12 and
//! `synthetic` (package C14)
//! (`RECORDINGS_ONLY`) have no vectors yet: their generators belong in the harness's family generators
//! (`scripts/client-conformance/client-family-generators.mjs`), outside that
//! package's paths. They are judged on the product recordings and their
//! plants only, which is weaker than the other pure families' proof (no V8
//! answers on generated inputs); each leaves the list when client-vectors.mjs
//! writes its file.

use std::path::PathBuf;

use devryan_client_engine::families::FAMILIES;
use devryan_client_engine_runner::json::{Json, parse, write};
use devryan_client_engine_runner::serve;

fn text_of(json: &Json) -> String {
    let mut out = Vec::new();
    write(json, &mut out);
    String::from_utf8(out).expect("UTF-8")
}

/// The record with identity numbers renumbered by first appearance.
fn renumbered(node: &Json, numbers: &mut Vec<f64>) -> Json {
    match node {
        Json::Array(items) => Json::Array(items.iter().map(|item| renumbered(item, numbers)).collect()),
        Json::Object(members) => {
            let identity = node.is_tag("id") || node.is_tag("ref");
            Json::Object(
                members
                    .iter()
                    .map(|(key, value)| {
                        if identity
                            && String::from_utf16_lossy(key) == "n"
                            && let Json::Number(n) = value
                        {
                            let at = numbers.iter().position(|known| known == n).unwrap_or_else(|| {
                                numbers.push(*n);
                                numbers.len() - 1
                            });
                            return (key.clone(), Json::Number((at + 1) as f64));
                        }
                        (key.clone(), renumbered(value, numbers))
                    })
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

fn locate<'a>(node: &'a mut Json, path: &[Json]) -> Option<&'a mut Json> {
    let Some((first, rest)) = path.split_first() else { return Some(node) };
    let next = match (node, first) {
        (Json::Array(items), Json::Number(index)) => items.get_mut(*index as usize)?,
        (Json::Object(members), Json::String(key)) => members.iter_mut().find(|(name, _)| name == key).map(|(_, value)| value)?,
        _ => return None,
    };
    locate(next, rest)
}

fn member_mut<'a>(node: &'a mut Json, key: &str) -> Option<&'a mut Json> {
    match node {
        Json::Object(members) => members
            .iter_mut()
            .find(|(name, _)| String::from_utf16_lossy(name) == key)
            .map(|(_, value)| value),
        _ => None,
    }
}

/// The error at `path` (through an identity node) with its message put as a marker, where an error is there.
fn without_message(node: &mut Json, path: &[Json]) {
    let Some(found) = locate(node, path) else { return };
    let target = if found.is_tag("id") { member_mut(found, "value") } else { Some(found) };
    let Some(target) = target else { return };
    if !target.is_tag("class") {
        return;
    }
    if let Some(message) = member_mut(target, "error").and_then(|error| member_mut(error, "message")) {
        *message = Json::str("<engine-written>");
    }
}

/// The compared parts of a record, in a fixed order.
fn record_of(args: &Json, step: &Json) -> Json {
    let mut out = vec![(
        "args",
        step.get("input").and_then(|input| input.get("args")).cloned().unwrap_or_else(|| args.clone()),
    )];
    for key in ["returns", "throws", "after", "changes"] {
        if let Some(value) = step.get(key) {
            out.push((key, value.clone()));
        }
    }
    Json::object(out)
}

/// An answer's string table with its prefix strings (`{"$dr":"ext","base":k,"add":"..."}`, protocol 6) made whole.
fn whole_strings(entries: &[Json]) -> Vec<Json> {
    let mut table: Vec<Json> = Vec::new();
    for entry in entries {
        let whole = if entry.is_tag("ext") {
            let base = entry.integer("base").expect("a prefix string's base") as usize;
            let (Json::String(base), Some(Json::String(add))) = (&table[base], entry.get("add")) else {
                panic!("a prefix string of no string")
            };
            Json::String([&base[..], &add[..]].concat().into())
        } else {
            entry.clone()
        };
        table.push(whole);
    }
    table
}

/// A tree with the answer's string-table and tree-table references put back (`trees`: protocol 6).
fn expand(node: &Json, table: &[Json], trees: &[Json]) -> Json {
    match node {
        Json::Array(items) => Json::Array(items.iter().map(|item| expand(item, table, trees)).collect()),
        Json::Object(members) if node.is_tag("slice") && members.len() == 2 => table[node.integer("s").expect("index") as usize].clone(),
        Json::Object(members) if node.is_tag("tree") && members.len() == 2 => expand(&trees[node.integer("t").expect("index") as usize], table, trees),
        Json::Object(members) => Json::Object(members.iter().map(|(key, value)| (key.clone(), expand(value, table, trees))).collect()),
        other => other.clone(),
    }
}

/// Families without vectors, each for the reason the test checks: it calls a module port (`part-delta` and
/// `message-fetch` log through `syncDebug`), whose effects a vector record does not hold. A family leaves this list
/// when client-vectors.mjs writes its file.
const WITHOUT_VECTORS: &[&str] = &[
    "part-delta",
    "message-fetch",
    "reducer",
    "global-sync-store",
    "session-worktree-store",
    "selection-store",
    "input-store",
    "directory-disposal",
    "child-store",
    "abort-guard",
    "session-creation",
    "directory-bootstrap-request",
    "claude-catalog-recovery",
    "event-pipeline",
    "bootstrap",
    "plan-proposed-detection",
    "plan-completion-detection",
    "turn-completion-detection",
    "session-plan-selection",
    "session-selectors",
    "eviction",
    "subtask-agent",
    "reconnect-recovery",
    "client-message-id",
    "streaming",
    "pending-part-deltas",
    "provider-catalog-recovery",
    "integration-ui-events",
    "notification-store",
    "session-prefetch-cache",
    "primary-recovery-store",
    "provider-recovery-store",
    "transient-recovery",
    "provider-stall-recovery",
    "long-running-tool-recovery",
    "feature-flags-store",
    "message-pagination-store",
    "session-history",
    "session-materializer",
    "session-message-loader",
    "session-plan-file-store",
    "todos-persist-store",
    "message-queue-store",
    "session-folders-store",
    "session-change-attribution",
    "session-change-attribution-store",
    "objective-verification-store",
    "provider-context-usage-store",
    "context-usage",
    "session-tree-changes-store",
    "directory-store",
    "permission-store",
    "global-sessions-store",
    "projects-store",
    "managed-orchestration-store",
    "context-store",
    "sync-context-handlers",
    "managed-task-dispatch",
    "pending-draft-worktree",
    "session-actions",
    "session-ui-store",
];

/// Pure families with no vectors yet (packages C11, C12, C14): judged on the product recordings only, until the harness has
/// their generators. Only a family with no port, no store and no injected port can be listed here.
const RECORDINGS_ONLY: &[&str] = &[
    "actionable-plan",
    "plan-revisions",
    "session-titles",
    "plan-indicator",
    "plan-idle-settlement",
    "plan-implementation-detection",
    "event-pipeline-connection-state",
    "subtask-parent-materialization",
    "session-assistant-activity",
    "session-cache",
    "question-orphan",
    "session-failure",
    "execution-failure",
    "provider-token-expired",
    "session-worktree-contract",
    "user-message-history",
    "display-session",
    "session-recency",
    "session-children",
    "synthetic",
    "model-context-capacity",
    "session-message-records",
    "managed-branches",
    "message-text",
    "managed-branch-target",
];

#[test]
fn every_ported_family_answers_its_vectors_as_v8() {
    // The records nest as deep as the generators make them; the runner's main thread has the room a test thread lacks.
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(check_vectors)
        .expect("a thread")
        .join()
        .expect("the check passes");
}

fn check_vectors() {
    // A planted difference of the engine turned on for this run only (scoring the plants against this gate; unset
    // in every gate): the run must then fail.
    if let Ok(id) = std::env::var("CLIENT_ENGINE_PLANT") {
        devryan_client_engine::plant::activate(&id).expect("a known planted difference");
    }
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("client-vectors");
    let mut failures = Vec::new();
    let mut calls = 0;
    for name in WITHOUT_VECTORS.iter().chain(RECORDINGS_ONLY) {
        assert!(FAMILIES.iter().any(|family| family.name == *name), "{name} is no ported family");
    }
    for family in FAMILIES {
        let file = directory.join(format!("{}.ndjson", family.name));
        if RECORDINGS_ONLY.contains(&family.name) {
            assert!(
                family.ports.is_empty() && family.store.is_none() && family.injected.is_empty(),
                "{} is no pure family: list it in WITHOUT_VECTORS with its reason",
                family.name
            );
            assert!(!file.exists(), "{} has vectors now: take it off RECORDINGS_ONLY", family.name);
            continue;
        }
        if WITHOUT_VECTORS.contains(&family.name) {
            assert!(
                !family.ports.is_empty() || family.store.is_some() || !family.injected.is_empty() || !family.module_state.is_empty(),
                "{} calls no port, keeps no store or module state and takes no injected port: a pure family has vectors",
                family.name
            );
            assert!(!file.exists(), "{} has vectors now: take it off WITHOUT_VECTORS", family.name);
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap_or_else(|error| panic!("{}: {error} (write it with client-vectors.mjs)", file.display()));
        let mut lines = text.lines();
        let header = parse(lines.next().expect("a header").as_bytes()).expect("the header is JSON");
        assert_eq!(header.text("format").as_deref(), Some("devryan-client-vectors@1"), "{}", file.display());
        assert_eq!(header.text("family").as_deref(), Some(family.name));
        let descriptor = header.get("descriptor").expect("a descriptor");
        let vectors: Vec<Json> = lines.map(|line| parse(line.as_bytes()).expect("a vector line is JSON")).collect();
        let counts = header.get("counts").expect("counts");
        assert_eq!(
            vectors.len() as i64,
            counts.integer("full").unwrap() + counts.integer("typed").unwrap() + counts.integer("witnesses").unwrap_or(0),
            "{}",
            file.display()
        );
        // One unit, one case per call: open, then case, step and end for each.
        let mut requests = vec![text_of(&Json::object(vec![
            ("id", Json::Number(1.0)),
            ("op", Json::str("open")),
            ("unit", Json::Number(1.0)),
            ("family", descriptor.clone()),
            ("plants", Json::Array(Vec::new())),
        ]))];
        for (at, vector) in vectors.iter().enumerate() {
            let id = 10.0 + 3.0 * at as f64;
            let step = Json::object(vec![
                (
                    "input",
                    Json::object(vec![
                        ("kind", Json::str("call")),
                        ("entry", vector.get("entry").cloned().expect("entry")),
                        ("args", vector.get("args").cloned().expect("args")),
                        ("now", Json::Number(1.0)),
                    ]),
                ),
                ("env", Json::Array(Vec::new())),
                ("bind", Json::Array(Vec::new())),
                ("entryBind", Json::Array(Vec::new())),
            ]);
            requests.push(text_of(&Json::object(vec![
                ("id", Json::Number(id)),
                ("op", Json::str("case")),
                ("unit", Json::Number(1.0)),
            ])));
            requests.push(text_of(&Json::object(vec![
                ("id", Json::Number(id + 1.0)),
                ("op", Json::str("step")),
                ("unit", Json::Number(1.0)),
                ("step", step),
            ])));
            requests.push(text_of(&Json::object(vec![
                ("id", Json::Number(id + 2.0)),
                ("op", Json::str("end")),
                ("unit", Json::Number(1.0)),
            ])));
        }
        let input: String = requests.iter().map(|line| format!("{line}\n")).collect();
        let mut output = Vec::new();
        serve(input.as_bytes(), &mut output).expect("serve");
        let answers: Vec<Json> = String::from_utf8(output)
            .expect("UTF-8")
            .lines()
            .map(|line| parse(line.as_bytes()).expect("an answer is JSON"))
            .collect();
        assert_eq!(answers[0].get("ok"), Some(&Json::Bool(true)), "open {}: {}", family.name, text_of(&answers[0]));
        for (at, vector) in vectors.iter().enumerate() {
            calls += 1;
            let end = &answers[3 + 3 * at];
            let replayed = end
                .get("replayed")
                .unwrap_or_else(|| panic!("{} call {}: {}", family.name, at + 1, text_of(end)));
            let table = whole_strings(replayed.get("strings").and_then(Json::as_array).unwrap_or_default());
            let args = vector.get("args").expect("args");
            let mut actual = match replayed.get("halt") {
                Some(halt) if !matches!(halt, Json::Null) => Json::object(vec![("halt", halt.clone())]),
                _ => {
                    let trees = replayed.get("trees").and_then(Json::as_array).unwrap_or_default();
                    record_of(args, &expand(&replayed.get("steps").and_then(Json::as_array).expect("steps")[0], &table, trees))
                }
            };
            let mut wanted = vector.get("record").cloned().expect("record");
            for path in vector.get("engineMessages").and_then(Json::as_array).unwrap_or_default() {
                let path = path.as_array().unwrap_or_default();
                without_message(&mut wanted, path);
                without_message(&mut actual, path);
            }
            let (wanted, actual) = (text_of(&renumbered(&wanted, &mut Vec::new())), text_of(&renumbered(&actual, &mut Vec::new())));
            if wanted != actual {
                failures.push(format!(
                    "{} call {} ({}): V8 {}\n    Rust {}",
                    family.name,
                    at + 1,
                    vector.text("entry").unwrap_or_default(),
                    wanted.chars().take(400).collect::<String>(),
                    actual.chars().take(400).collect::<String>()
                ));
            }
        }
    }
    assert!(calls >= 1000, "{calls} calls");
    assert!(
        failures.is_empty(),
        "{} of {calls} calls answered otherwise than V8:\n{}",
        failures.len(),
        failures.iter().take(5).cloned().collect::<Vec<_>>().join("\n")
    );
}
