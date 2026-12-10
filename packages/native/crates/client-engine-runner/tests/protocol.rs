//! Engine protocol 5 on fixed requests: what the runner answers, byte for
//! byte where the answer is fixed, and what it refuses.

use devryan_client_engine_runner::json::{Json, parse};
use devryan_client_engine_runner::serve;

/// The answers to `requests` (one JSON text each), as parsed lines. A planted difference named by
/// `CLIENT_ENGINE_PLANT` is turned on first (how a runner plant is scored here: some test must fail with it).
fn run(requests: &[&str]) -> Vec<String> {
    if let Ok(id) = std::env::var("CLIENT_ENGINE_PLANT") {
        let _ = devryan_client_engine::plant::activate(&id);
    }
    let input: String = requests.iter().map(|line| format!("{line}\n")).collect();
    let mut output = Vec::new();
    serve(input.as_bytes(), &mut output).expect("serve");
    String::from_utf8(output).expect("UTF-8").lines().map(str::to_owned).collect()
}

fn answer(line: &str) -> Json {
    parse(line.as_bytes()).expect("an answer is JSON")
}

const OPEN_STATUS: &str = r#"{"id":2,"op":"open","unit":1,"family":{"name":"tool-status","module":"/x/toolStatus.ts","state":null,"entries":[],"injected":[],"injectedNames":[],"wrapAnswers":["fetch"],"ports":[],"unordered":[]},"plants":[]}"#;

/// A tree with an answer's tree-table references (`{"$dr":"tree","t":k}`, protocol 6) put back.
fn untree(node: &Json, trees: &[Json]) -> Json {
    match node {
        Json::Array(items) => Json::Array(items.iter().map(|item| untree(item, trees)).collect()),
        Json::Object(members) if node.is_tag("tree") && members.len() == 2 => untree(&trees[node.integer("t").expect("index") as usize], trees),
        Json::Object(members) => Json::Object(members.iter().map(|(key, value)| (key.clone(), untree(value, trees))).collect()),
        other => other.clone(),
    }
}

#[test]
fn hello_names_protocol_6_and_the_families_it_implements() {
    let lines = run(&[
        r#"{"id":1,"op":"hello","protocol":6}"#,
        r#"{"id":2,"op":"stop"}"#,
        r#"{"id":3,"op":"hello","protocol":6}"#,
    ]);
    assert_eq!(lines.len(), 2, "nothing is answered after stop");
    let hello = answer(&lines[0]);
    assert_eq!(hello.get("protocol"), Some(&Json::Number(6.0)));
    let families = hello.get("families").and_then(Json::as_array).expect("families");
    assert!(families.contains(&Json::str("tool-status")) && families.contains(&Json::str("optimistic")));
    assert!(families.contains(&Json::str("reducer")));
    assert!(families.contains(&Json::str("child-store")) && families.contains(&Json::str("directory-disposal")));
    assert!(families.contains(&Json::str("abort-guard")) && families.contains(&Json::str("session-creation")));
    assert!(families.contains(&Json::str("event-pipeline")));
    assert!(families.contains(&Json::str("bootstrap")));
    assert!(families.contains(&Json::str("actionable-plan")) && families.contains(&Json::str("session-plan-selection")));
    assert!(families.contains(&Json::str("streaming")) && families.contains(&Json::str("notification-store")));
    assert!(families.contains(&Json::str("message-pagination-store")));
    assert!(families.contains(&Json::str("message-queue-store")) && families.contains(&Json::str("todos-persist-store")));
    assert!(families.contains(&Json::str("session-folders-store")) && families.contains(&Json::str("session-change-attribution-store")));
    assert!(families.contains(&Json::str("objective-verification-store")));
    assert!(families.contains(&Json::str("model-context-capacity")) && families.contains(&Json::str("context-usage")));
    assert!(families.contains(&Json::str("provider-context-usage-store")));
    assert!(families.contains(&Json::str("session-tree-changes-store")));
    assert!(families.contains(&Json::str("directory-store")) && families.contains(&Json::str("permission-store")));
    assert!(families.contains(&Json::str("global-sessions-store")));
    assert!(families.contains(&Json::str("projects-store")));
    assert!(families.contains(&Json::str("managed-orchestration-store")));
    assert!(families.contains(&Json::str("context-store")));
    assert!(families.contains(&Json::str("session-message-records")));
    assert!(families.contains(&Json::str("sync-context-handlers")));
    assert!(families.contains(&Json::str("managed-branches")));
    assert!(families.contains(&Json::str("message-text")));
    assert!(families.contains(&Json::str("managed-task-dispatch")));
    assert!(families.contains(&Json::str("pending-draft-worktree")));
    assert!(families.contains(&Json::str("managed-branch-target")));
    assert!(families.contains(&Json::str("session-actions")));
    assert!(families.contains(&Json::str("session-ui-store")));
    assert_eq!(families.len(), 98, "the 97 families of the port map and the toy");
    assert_eq!(lines[1], r#"{"id":2,"ok":true}"#);
}

/// Decision CD6: `open` takes the recording's engine (`engine`: `v8` or `javascriptcore`; none is V8, the reference)
/// and names the one it took in its answer, which the replayer checks against the recording's; any other name is
/// refused. `hello` lists the engines the runner reproduces.
#[test]
fn open_takes_the_recording_s_engine_names_it_back_and_refuses_an_unknown_one() {
    let with = |unit: u32, engine: &str| {
        OPEN_STATUS
            .replace(r#""unit":1"#, &format!(r#""unit":{unit}"#))
            .replace(r#","plants":[]}"#, &format!(r#","plants":[]{engine}}}"#))
    };
    let lines = run(&[
        r#"{"id":1,"op":"hello","protocol":6}"#,
        &with(1, r#","engine":"javascriptcore""#),
        &with(2, r#","engine":"v8""#),
        &with(3, ""),
        &with(4, r#","engine":"spidermonkey""#),
        &with(5, r#","engine":7"#),
    ]);
    let engines = answer(&lines[0]).get("engines").and_then(Json::as_array).expect("engines").to_vec();
    assert_eq!(engines, vec![Json::str("v8"), Json::str("javascriptcore")]);
    for (line, engine) in lines[1..4].iter().zip(["javascriptcore", "v8", "v8"]) {
        let opened = answer(line);
        assert_eq!(opened.get("ok"), Some(&Json::Bool(true)), "{line}");
        assert_eq!(opened.text("engine").as_deref(), Some(engine), "{line}");
    }
    for line in &lines[4..] {
        let refused = answer(line);
        assert_eq!(refused.get("ok"), Some(&Json::Bool(false)), "{line}");
        assert!(refused.text("error").unwrap().contains("neither v8 nor javascriptcore"), "{line}");
    }
}

#[test]
fn a_family_it_does_not_implement_is_refused_as_not_ported() {
    let lines = run(&[
        r#"{"id":1,"op":"open","unit":7,"family":{"name":"no-such-family","entries":[],"injected":[],"ports":[]}}"#,
        r#"{"id":2,"op":"case","unit":7}"#,
    ]);
    let refused = answer(&lines[0]);
    assert_eq!(refused.get("ok"), Some(&Json::Bool(false)));
    assert_eq!(refused.get("notPorted"), Some(&Json::Bool(true)));
    assert!(refused.text("error").unwrap().contains("family no-such-family is not ported to Rust"));
    assert!(answer(&lines[1]).text("error").unwrap().contains("unit 7 is not open"));
}

#[test]
fn a_descriptor_that_disagrees_with_the_port_is_refused() {
    let with_port = r#"{"id":1,"op":"open","unit":1,"family":{"name":"tool-status","entries":[],"injected":[],"ports":[{"module":"/x/debug.ts","export":"syncDebug","name":"module:x#syncDebug"}]}}"#;
    let with_store = r#"{"id":2,"op":"open","unit":2,"family":{"name":"tool-status","entries":[],"injected":[],"ports":[],"store":"useStore"}}"#;
    let with_plants =
        r#"{"id":3,"op":"open","unit":3,"family":{"name":"tool-status","entries":[],"injected":[],"ports":[]},"plants":[{"module":"/x","source":""}]}"#;
    let with_state =
        r#"{"id":4,"op":"open","unit":4,"family":{"name":"tool-status","entries":[],"injected":[],"ports":[],"moduleState":{"bindings":["cache"]}}}"#;
    let toy_without_port = r#"{"id":5,"op":"open","unit":5,"family":{"name":"toy-relay","entries":[],"injected":[],"ports":[]}}"#;
    let lines = run(&[with_port, with_store, with_plants, with_state, toy_without_port]);
    for (line, why) in lines.iter().zip([
        "port map and the port disagree",
        "the store",
        "planted copies of TypeScript",
        "the module state",
        "port map and the port disagree",
    ]) {
        let refused = answer(line);
        assert_eq!(refused.get("ok"), Some(&Json::Bool(false)));
        assert_eq!(refused.get("notPorted"), None, "a mismatch is no not-ported family");
        assert!(refused.text("error").unwrap().contains(why), "{line}");
    }
}

#[test]
fn a_dynamic_import_the_port_map_lists_is_the_port_import_specifier_the_rust_port_must_list() {
    // Package C32: the descriptor's `imports` make the ports `import:<specifier>`; a family whose Rust port calls no such
    // port is refused (tool-status lists none), and an import that is no specifier is refused too.
    let listed = r#"{"id":1,"op":"open","unit":1,"family":{"name":"tool-status","entries":[],"injected":[],"ports":[],"imports":["@/components/ui"],"wrapAnswers":["import:@/components/ui"]}}"#;
    let not_text = r#"{"id":2,"op":"open","unit":2,"family":{"name":"tool-status","entries":[],"injected":[],"ports":[],"imports":[7]}}"#;
    let none = r#"{"id":3,"op":"open","unit":3,"family":{"name":"tool-status","entries":[],"injected":[],"ports":[],"imports":[]}}"#;
    let lines = run(&[listed, not_text, none]);
    let refused = answer(&lines[0]);
    assert_eq!(refused.get("ok"), Some(&Json::Bool(false)), "{}", lines[0]);
    let error = refused.text("error").unwrap();
    assert!(
        error.contains("\"import:@/components/ui\"") && error.contains("port map and the port disagree"),
        "{error}"
    );
    assert!(answer(&lines[1]).text("error").unwrap().contains("no specifier"), "{}", lines[1]);
    assert_eq!(answer(&lines[2]).get("ok"), Some(&Json::Bool(true)), "{}", lines[2]);
}

#[test]
fn held_calls_together_make_one_group_and_the_end_writes_one_identity_scope() {
    // The object the test hands in twice is the case's object 1 both times, brought in place to its new content; the
    // time record it gains is seen in two slots of the third step, so it is numbered too.
    let lines = run(&[
        OPEN_STATUS,
        r#"{"id":3,"op":"case","unit":1}"#,
        r#"{"id":4,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"normalizeToolStatus","args":[{"$dr":"id","n":1,"value":{"status":"running"}}],"now":1700000001000},"env":[],"bind":[],"entryBind":[],"hold":true}}"#,
        r#"{"id":5,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"normalizeToolStatus","args":[" In_Pro-gress\u2028"],"now":1700000001000,"together":true},"env":[],"bind":[]}}"#,
        r#"{"id":6,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"getToolLifecycleState","args":[{"$dr":"id","n":1,"value":{"status":"running","time":{"start":5,"end":{"$dr":"number","value":"-0"}}}}],"now":1700000002000},"env":[{"kind":"clock","source":"Date.now","value":1}],"bind":[]}}"#,
        r#"{"id":7,"op":"end","unit":1}"#,
        r#"{"id":8,"op":"close","unit":1}"#,
    ]);
    assert_eq!(lines[2], r#"{"id":4,"ok":true,"halted":null,"held":true}"#);
    assert_eq!(lines[3], r#"{"id":5,"ok":true,"halted":null}"#);
    let steps = r#"[{"n":1,"input":{"kind":"call","entry":"normalizeToolStatus","now":1700000001000,"args":[{"$dr":"id","n":1,"value":{"status":"running"}}]},"group":1,"openedAt":0,"returnedAt":0,"returns":{"$dr":"undefined"},"after":[{"$dr":"id","n":1,"value":{"status":"running"}}]},{"n":2,"input":{"kind":"call","entry":"normalizeToolStatus","now":1700000001000,"args":[" In_Pro-gress\u2028"]},"group":1,"openedAt":0,"returnedAt":0,"returns":"inprogress","after":[" In_Pro-gress\u2028"]},{"n":3,"input":{"kind":"call","entry":"getToolLifecycleState","now":1700000002000,"args":[{"$dr":"id","n":1,"value":{"status":"running","time":{"$dr":"id","n":2,"value":{"start":5,"end":{"$dr":"number","value":"-0"}}}}}]},"group":2,"openedAt":0,"returnedAt":0,"returns":{"status":"running","start":5,"end":{"$dr":"undefined"},"hasStarted":true,"hasEnded":false,"isStatusActive":true,"isStatusFinal":false,"isInFlight":true,"isFinalized":false},"after":[{"$dr":"id","n":1,"value":{"status":"running","time":{"$dr":"id","n":2,"value":{"start":5,"end":{"$dr":"number","value":"-0"}}}}}]}]"#;
    let expected = format!(
        r#"{{"id":7,"ok":true,"replayed":{{"steps":{steps},"groups":[{{"effects":[]}},{{"effects":[]}}],"trees":[],"pending":[],"strings":[],"halt":null,"outside":[],"bindFailures":[],"flags":[],"held":{{"strings":0,"ids":1}}}}}}"#
    );
    // No forget list named object 1, so the end counts it held (protocol 6).
    assert_eq!(lines[5], expected);
    assert_eq!(lines[6], r#"{"id":8,"ok":true,"between":[]}"#);
}

#[test]
fn a_draft_entry_reports_its_change_set_and_binds_name_objects_by_slot_and_path() {
    let open = r#"{"id":1,"op":"open","unit":1,"family":{"name":"optimistic","entries":[{"export":"applyOptimisticAdd","draft":0},{"export":"applyOptimisticRemove","draft":0}],"injected":[],"ports":[]}}"#;
    let draft = r#"{"$dr":"id","n":1,"value":{"message":{"s":[{"id":"m1","time":{"created":1}}]},"part":{}}}"#;
    let add = format!(
        r#"{{"id":3,"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"applyOptimisticAdd","args":[{draft},{{"sessionID":"s","message":{{"id":"m0","time":{{"created":0}}}},"parts":[{{"id":"p"}},null]}}],"now":1}},"env":[],"bind":[{{"slot":"after","path":[0,"part","m0"],"n":9}},{{"slot":"after","path":[0,"nothing"],"n":10}}]}}}}"#
    );
    let lines = run(&[open, r#"{"id":2,"op":"case","unit":1}"#, &add, r#"{"id":4,"op":"end","unit":1}"#]);
    let replayed = answer(&lines[3]);
    let step = &replayed.get("replayed").and_then(|value| value.get("steps")).and_then(Json::as_array).unwrap()[0];
    let mut written = Vec::new();
    devryan_client_engine_runner::json::write(step.get("changes").unwrap(), &mut written);
    // The list changed in place (its members moved), the part list is new: the array itself keeps its path and identity.
    assert_eq!(
        String::from_utf8(written).unwrap(),
        r#"[["message","s",0],["message","s",0,"time"],["message","s",1],["message","s",1,"time"],["part","m0"],["part","m0",0]]"#
    );
    let failures = replayed
        .get("replayed")
        .and_then(|value| value.get("bindFailures"))
        .and_then(Json::as_array)
        .unwrap();
    assert_eq!(failures.len(), 1, "the path to nothing is a bind failure, the other binds");
    assert_eq!(failures[0].get("path"), Some(&Json::Array(vec![Json::Number(0.0), Json::str("nothing")])));
}

#[test]
fn what_no_ported_family_takes_halts_the_case_unplaced() {
    // A settle of a call the case never made halts as engine-ts.mjs halts it (package C6).
    let lines = run(&[
        OPEN_STATUS,
        r#"{"id":2,"op":"case","unit":1}"#,
        r#"{"id":3,"op":"step","unit":1,"step":{"input":{"kind":"settle","port":"p","call":1,"outcome":"fulfilled","value":null,"now":1},"env":[],"bind":[]}}"#,
    ]);
    assert_eq!(
        answer(&lines[2]).get("halted").and_then(|halt| halt.text("check")).as_deref(),
        Some("settled-unknown-call")
    );
    for input in [
        r#"{"kind":"new","entry":"normalizeToolStatus","args":[],"now":1}"#,
        r#"{"kind":"call","entry":"noSuchExport","args":[],"now":1}"#,
    ] {
        let step = format!(r#"{{"id":3,"op":"step","unit":1,"step":{{"input":{input},"env":[],"bind":[]}}}}"#);
        let lines = run(&[
            OPEN_STATUS,
            r#"{"id":2,"op":"case","unit":1}"#,
            &step,
            r#"{"id":4,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"normalizeToolStatus","args":["x"],"now":1},"env":[],"bind":[]}}"#,
        ]);
        let halted = answer(&lines[2]);
        assert_eq!(halted.get("halted").and_then(|halt| halt.text("check")).as_deref(), Some("unplaced"), "{input}");
        assert_eq!(answer(&lines[3]).get("skipped"), Some(&Json::Bool(true)), "a halted case takes no further step");
    }
    // An input nested in a port call the step never makes is never delivered (package C7, as engine-ts.mjs): its
    // number stays kept for it, and the step after it takes the next one.
    let nested = r#"{"id":3,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"normalizeToolStatus","args":["x"],"now":1},"env":[],"bind":[],"during":[{"call":1,"step":{"input":{"kind":"call","entry":"normalizeToolStatus","args":["y"],"now":1},"env":[],"bind":[]}}]}}"#;
    let next = r#"{"id":4,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"normalizeToolStatus","args":["z"],"now":1},"env":[],"bind":[]}}"#;
    let lines = run(&[OPEN_STATUS, r#"{"id":2,"op":"case","unit":1}"#, nested, next, r#"{"id":5,"op":"end","unit":1}"#]);
    assert_eq!(answer(&lines[2]).get("halted"), Some(&Json::Null));
    let numbers: Vec<f64> = answer(&lines[4])
        .get("replayed")
        .unwrap()
        .get("steps")
        .and_then(Json::as_array)
        .unwrap()
        .iter()
        .map(|step| step.get("n").and_then(Json::as_f64).unwrap())
        .collect();
    assert_eq!(numbers, [1.0, 3.0]);
    let lines = run(&[OPEN_STATUS, r#"{"id":2,"op":"case","unit":1}"#, r#"{"id":3,"op":"seed","unit":1,"state":{}}"#]);
    assert!(answer(&lines[2]).text("error").unwrap().contains("has no state to seed"));
}

#[test]
fn long_strings_come_and_go_through_the_string_tables() {
    let long: String = "ab".repeat(600);
    let step = format!(
        r#"{{"id":3,"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"normalizeToolStatus","args":[{{"$dr":"slice","s":0}}],"now":1}},"env":[],"bind":[],"strings":["{}"]}}}}"#,
        long.to_uppercase()
    );
    let lines = run(&[OPEN_STATUS, r#"{"id":2,"op":"case","unit":1}"#, &step, r#"{"id":4,"op":"end","unit":1}"#]);
    let replayed = answer(&lines[3]);
    let replayed = replayed.get("replayed").unwrap();
    let strings = replayed.get("strings").and_then(Json::as_array).unwrap();
    assert_eq!(strings, &[Json::str(&long.to_uppercase()), Json::str(&long)]);
    let step = &replayed.get("steps").and_then(Json::as_array).unwrap()[0];
    assert_eq!(
        step.get("returns"),
        Some(&Json::object(vec![("$dr", Json::str("slice")), ("s", Json::Number(1.0))]))
    );
    let bad = r#"{"id":3,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"normalizeToolStatus","args":[{"$dr":"slice","s":4}],"now":1},"env":[],"bind":[]}}"#;
    let lines = run(&[OPEN_STATUS, r#"{"id":2,"op":"case","unit":1}"#, bad]);
    assert!(answer(&lines[2]).text("error").unwrap().contains("string 4 of a table of 0"));
}

#[test]
fn an_end_answer_writes_a_large_subtree_once_in_its_tree_table() {
    let item = "x".repeat(40);
    let list = format!("[{}]", vec![format!(r#""{item}""#); 40].join(","));
    let step = |id: u32| {
        format!(
            r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"normalizeToolStatus","args":[{list}],"now":1}},"env":[],"bind":[]}}}}"#
        )
    };
    let lines = run(&[
        OPEN_STATUS,
        r#"{"id":2,"op":"case","unit":1}"#,
        &step(3),
        &step(4),
        r#"{"id":5,"op":"end","unit":1}"#,
    ]);
    let replayed = answer(&lines[4]);
    let replayed = replayed.get("replayed").unwrap();
    let trees = replayed.get("trees").and_then(Json::as_array).unwrap();
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    // Both steps' argument lists (and what they were after the call) are the one entry: written once.
    // (Each list is an object its step's argument and its after both reach: written with its number, its content
    // the tree reference.)
    let content = |list: &Json| list.get("value").cloned().unwrap_or_else(|| list.clone());
    let args: Vec<Json> = steps
        .iter()
        .map(|step| content(&step.get("input").unwrap().get("args").unwrap().as_array().unwrap()[0]))
        .collect();
    assert_eq!(args[0], args[1]);
    assert!(args[0].is_tag("tree"), "{}", text(&args[0]));
    assert_eq!(trees.len(), 1, "{}", text(&Json::Array(trees.to_vec())));
    assert_eq!(untree(&args[0], trees), Json::Array(vec![Json::str(&item); 40]));
}

#[test]
fn a_string_that_extends_an_earlier_one_is_held_and_written_as_its_extension() {
    let long: String = "AB".repeat(600);
    // The second argument extends the first (a prefix string); the module returns each as given.
    let first = format!(
        r#"{{"id":3,"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"normalizeToolStatus","args":[{{"$dr":"slice","s":0}}],"now":1}},"env":[],"bind":[],"strings":["{long}"]}}}}"#
    );
    let second = r#"{"id":4,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"normalizeToolStatus","args":[{"$dr":"slice","s":1}],"now":1},"env":[],"bind":[],"strings":[{"$dr":"ext","base":0,"add":"CD"}],"forget":{"strings":[0,1]}}}"#;
    let lines = run(&[
        OPEN_STATUS,
        r#"{"id":2,"op":"case","unit":1}"#,
        &first,
        second,
        r#"{"id":5,"op":"end","unit":1}"#,
    ]);
    let replayed = answer(&lines[4]);
    let replayed = replayed.get("replayed").unwrap();
    let strings = replayed.get("strings").and_then(Json::as_array).unwrap();
    let base = strings.iter().position(|entry| *entry == Json::str(&long)).expect("the first argument whole");
    let extension = Json::object(vec![("$dr", Json::str("ext")), ("base", Json::Number(base as f64)), ("add", Json::str("CD"))]);
    let at = strings
        .iter()
        .position(|entry| *entry == extension)
        .expect("the second argument as its extension");
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    let slice = |index: usize| Json::object(vec![("$dr", Json::str("slice")), ("s", Json::Number(index as f64))]);
    assert_eq!(steps[1].get("input").unwrap().get("args"), Some(&Json::Array(vec![slice(at)])));
}

#[test]
fn prefix_strings_and_forget_lists_cost_what_the_case_still_names() {
    let long: String = "AB".repeat(600);
    let slice = |s: usize| format!(r#"{{"$dr":"slice","s":{s}}}"#);
    let step = |id: u32, s: usize, extra: &str| {
        format!(
            r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"normalizeToolStatus","args":[{}],"now":1}},"env":[],"bind":[]{extra}}}}}"#,
            slice(s)
        )
    };
    // A prefix string is its base followed by its suffix; both entries are forgotten after the step that last names them.
    let first = step(3, 0, &format!(r#","strings":["{long}"]"#));
    let second = step(4, 1, r#","strings":[{"$dr":"ext","base":0,"add":"CD"}],"forget":{"strings":[0,1]}"#);
    let lines = run(&[
        OPEN_STATUS,
        r#"{"id":2,"op":"case","unit":1}"#,
        &first,
        &second,
        r#"{"id":5,"op":"end","unit":1}"#,
    ]);
    let replayed = answer(&lines[4]);
    let replayed = replayed.get("replayed").unwrap();
    assert_eq!(
        replayed.get("held"),
        Some(&Json::object(vec![("strings", Json::Number(0.0)), ("ids", Json::Number(0.0))]))
    );
    // The answer's own table sends the second step's argument as a prefix string of the first's.
    let strings = replayed.get("strings").and_then(Json::as_array).unwrap();
    let base = strings
        .iter()
        .position(|entry| *entry == Json::str(&long))
        .expect("the first argument in the answer's table");
    assert!(
        strings.contains(&Json::object(vec![
            ("$dr", Json::str("ext")),
            ("base", Json::Number(base as f64)),
            ("add", Json::str("CD"))
        ])),
        "{}",
        text(&Json::Array(strings.to_vec()))
    );
    // A forgotten entry named again, or a prefix string of one, is refused; a forget list naming no entry is refused.
    let again = step(6, 1, "");
    let lines = run(&[OPEN_STATUS, r#"{"id":2,"op":"case","unit":1}"#, &first, &second, &again]);
    assert!(answer(&lines[4]).text("error").unwrap().contains("string 1, which the case forgot"));
    let grown = step(6, 2, r#","strings":[{"$dr":"ext","base":0,"add":"EF"}]"#);
    let lines = run(&[OPEN_STATUS, r#"{"id":2,"op":"case","unit":1}"#, &first, &second, &grown]);
    assert!(answer(&lines[4]).text("error").unwrap().contains("string 0, which the case forgot"));
    let stray = step(4, 0, r#","forget":{"strings":[9]}"#);
    let lines = run(&[OPEN_STATUS, r#"{"id":2,"op":"case","unit":1}"#, &first, &stray]);
    assert!(answer(&lines[3]).text("error").unwrap().contains("named string"));
    // What a case still holds when it ends is counted: an entry no forget list named.
    let lines = run(&[OPEN_STATUS, r#"{"id":2,"op":"case","unit":1}"#, &first, r#"{"id":5,"op":"end","unit":1}"#]);
    let held = answer(&lines[3]);
    assert_eq!(
        held.get("replayed").unwrap().get("held"),
        Some(&Json::object(vec![("strings", Json::Number(1.0)), ("ids", Json::Number(0.0))]))
    );
    let lines = run(&[
        OPEN_STATUS,
        r#"{"id":2,"op":"case","unit":1}"#,
        &first,
        r#"{"id":5,"op":"end","unit":1,"forget":{"strings":[0]}}"#,
    ]);
    let held = answer(&lines[3]);
    assert_eq!(
        held.get("replayed").unwrap().get("held"),
        Some(&Json::object(vec![("strings", Json::Number(0.0)), ("ids", Json::Number(0.0))]))
    );
}

#[test]
fn an_engine_written_error_keeps_its_class_and_writes_this_engine_s_own_text() {
    let open = r#"{"id":1,"op":"open","unit":1,"family":{"name":"session-diff-stats","entries":[],"injected":[],"ports":[]}}"#;
    let step = r#"{"id":3,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"getScopedMessageDiffTotals","args":[{"diffs":[null]}],"now":1},"env":[],"bind":[]}}"#;
    let lines = run(&[open, r#"{"id":2,"op":"case","unit":1}"#, step, r#"{"id":4,"op":"end","unit":1}"#]);
    let replayed = answer(&lines[3]);
    let step = &replayed.get("replayed").and_then(|value| value.get("steps")).and_then(Json::as_array).unwrap()[0];
    let mut written = Vec::new();
    devryan_client_engine_runner::json::write(step.get("throws").unwrap(), &mut written);
    assert_eq!(
        String::from_utf8(written).unwrap(),
        r#"{"$dr":"class","name":"TypeError","error":{"name":"TypeError","message":"client-engine: null has no members (diff.additions)"},"value":{}}"#
    );
}

#[test]
fn a_line_that_is_no_json_is_answered_with_an_error_and_the_runner_goes_on() {
    let lines = run(&["{not json", r#"{"id":2,"op":"hello","protocol":6}"#, r#"{"id":3,"op":"frobnicate"}"#]);
    assert!(answer(&lines[0]).text("error").unwrap().starts_with("not JSON"));
    assert_eq!(answer(&lines[1]).get("ok"), Some(&Json::Bool(true)));
    assert!(answer(&lines[2]).text("error").unwrap().contains("unknown request frobnicate"));
}

const OPEN_RELAY: &str = r#"{"id":1,"op":"open","unit":1,"family":{"name":"toy-relay","entries":[{"export":"stamp","draft":0}],"injected":[],"ports":[{"module":"/x/toy-log.mjs","export":"log","name":"module:toy-log.mjs#log"}]},"plants":[]}"#;

#[test]
fn a_port_call_is_an_effect_of_its_group_answered_from_the_env_and_a_continuation_comes_after_the_return() {
    // `note` calls the port before it returns; `relay` calls it in a job after it returns (returnedAt counts it out).
    let note = r#"{"id":3,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"note","args":["abc"],"now":5},"env":[{"kind":"clock","source":"Date.now","value":5},{"kind":"port","port":"module:toy-log.mjs#log","call":1,"answer":"note:abc"}],"bind":[]}}"#;
    let relay = r#"{"id":4,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"relay","args":[[1,2]],"now":6},"env":[{"kind":"port","port":"module:toy-log.mjs#log","call":2,"answer":"relay:2"}],"bind":[]}}"#;
    let lines = run(&[OPEN_RELAY, r#"{"id":2,"op":"case","unit":1}"#, note, relay, r#"{"id":5,"op":"end","unit":1}"#]);
    let replayed = answer(&lines[4]);
    let replayed = replayed.get("replayed").expect("replayed");
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[4]);
    let groups = replayed.get("groups").and_then(Json::as_array).expect("groups");
    let effect = &groups[0].get("effects").and_then(Json::as_array).expect("effects")[0];
    assert_eq!(effect.text("kind").as_deref(), Some("port"));
    assert_eq!(effect.text("port").as_deref(), Some("module:toy-log.mjs#log"));
    assert_eq!(effect.get("answer"), Some(&Json::str("note:abc")));
    let steps = replayed.get("steps").and_then(Json::as_array).expect("steps");
    assert_eq!(steps[0].get("returnedAt"), Some(&Json::Number(1.0)), "note's call is before its return");
    assert_eq!(steps[1].get("returnedAt"), Some(&Json::Number(0.0)), "relay's call is after its return");
    assert_eq!(groups[1].get("effects").and_then(Json::as_array).map(<[Json]>::len), Some(1));
}

#[test]
fn a_port_call_the_env_holds_later_or_not_at_all_halts_the_case() {
    // pair calls `log` twice; the env holds a draw first (effect-order), or nothing (unanswered).
    let later = r#"{"id":3,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"pair","args":["x","y"],"now":1},"env":[{"kind":"draw","source":"crypto.randomUUID","value":"u"},{"kind":"port","port":"module:toy-log.mjs#log","call":1,"answer":"first:x"}],"bind":[]}}"#;
    let none = r#"{"id":3,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"note","args":["x"],"now":1},"env":[],"bind":[]}}"#;
    for (step, check) in [(later, "effect-order"), (none, "unanswered")] {
        let lines = run(&[OPEN_RELAY, r#"{"id":2,"op":"case","unit":1}"#, step]);
        let halted = answer(&lines[2]);
        assert_eq!(halted.get("halted").and_then(|halt| halt.text("check")).as_deref(), Some(check), "{}", lines[2]);
    }
}

#[test]
fn module_state_lives_as_long_as_the_unit() {
    let tally = |id: u32, name: &str| {
        format!(r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"tally","args":["{name}"],"now":1}},"env":[],"bind":[]}}}}"#)
    };
    let (first, second) = (tally(3, "a"), tally(6, "b"));
    let lines = run(&[
        OPEN_RELAY,
        r#"{"id":2,"op":"case","unit":1}"#,
        &first,
        r#"{"id":4,"op":"end","unit":1}"#,
        r#"{"id":5,"op":"case","unit":1}"#,
        &second,
        r#"{"id":7,"op":"end","unit":1}"#,
    ]);
    let returned = |line: &str| {
        answer(line)
            .get("replayed")
            .and_then(|value| value.get("steps"))
            .and_then(Json::as_array)
            .unwrap()[0]
            .get("returns")
            .cloned()
    };
    assert_eq!(returned(&lines[3]), Some(Json::str("a:1")));
    assert_eq!(
        returned(&lines[6]),
        Some(Json::str("b:2")),
        "the second case of the unit sees the first's count"
    );
}

const OPEN_PART_DELTA: &str = r#"{"id":1,"op":"open","unit":1,"family":{"name":"part-delta","entries":[],"injected":[],"ports":[{"module":"/x/debug.ts","export":"syncDebug","name":"module:debug.ts#syncDebug"}]},"plants":[]}"#;
const READ_PART_DELTA: &str =
    r#"{"kind":"read","port":"module:debug.ts#syncDebug","key":"partDelta","value":{"$dr":"port","name":"module:debug.ts#syncDebug.partDelta"}}"#;
const SWALLOWED: &str = r#"{"kind":"port","port":"module:debug.ts#syncDebug.partDelta.partialOverlapSwallowed","call":1,"answer":{"$dr":"undefined"}}"#;

/// A call of `appendNonOverlappingDelta` that swallows a 5-unit overlap (and so logs it through the debug port).
fn swallowing_step(id: u32, context: &str, env: &str, extra: &str) -> String {
    format!(
        r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"appendNonOverlappingDelta","args":["plan: words","words count",{context}],"now":1{extra}}},"env":{env},"bind":[]}}}}"#
    )
}

#[test]
fn a_port_object_member_is_a_read_effect_and_its_method_a_port_call_answered_from_the_group_env() {
    // `syncDebug.partDelta.partialOverlapSwallowed(5, 11, context)`: the member read, then the port call, in that
    // order, the context the test handed in shared by the step's arguments and the call's.
    let step = swallowing_step(3, r#"{"messageID":"m"}"#, &format!("[{READ_PART_DELTA},{SWALLOWED}]"), "");
    let lines = run(&[OPEN_PART_DELTA, r#"{"id":2,"op":"case","unit":1}"#, &step, r#"{"id":4,"op":"end","unit":1}"#]);
    assert_eq!(answer(&lines[0]).get("ok"), Some(&Json::Bool(true)), "{}", lines[0]);
    let replayed = answer(&lines[3]);
    let replayed = replayed.get("replayed").expect("replayed");
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[3]);
    let mut written = Vec::new();
    devryan_client_engine_runner::json::write(replayed.get("groups").unwrap(), &mut written);
    assert_eq!(
        String::from_utf8(written).unwrap(),
        r#"[{"effects":[{"kind":"read","port":"module:debug.ts#syncDebug","key":"partDelta","value":{"$dr":"port","name":"module:debug.ts#syncDebug.partDelta"}},{"kind":"port","port":"module:debug.ts#syncDebug.partDelta.partialOverlapSwallowed","call":1,"args":[5,11,{"$dr":"id","n":1,"value":{"messageID":"m"}}],"answer":{"$dr":"undefined"}}]}]"#
    );
    let step = &replayed.get("steps").and_then(Json::as_array).unwrap()[0];
    assert_eq!(step.get("returns"), Some(&Json::str("plan: words count")));
    assert_eq!(step.get("returnedAt"), Some(&Json::Number(2.0)), "both effects come before the return");
}

#[test]
fn a_port_object_member_the_env_holds_out_of_turn_or_not_at_all_halts_the_case() {
    // The call's answer before the member read: the read is asked before its turn; no answer at all: unanswered.
    let swapped = swallowing_step(3, r#"{"$dr":"undefined"}"#, &format!("[{SWALLOWED},{READ_PART_DELTA}]"), "");
    let missing = swallowing_step(3, r#"{"$dr":"undefined"}"#, "[]", "");
    let read_only = swallowing_step(3, r#"{"$dr":"undefined"}"#, &format!("[{READ_PART_DELTA}]"), "");
    for (step, check) in [(swapped, "effect-order"), (missing, "unanswered"), (read_only, "unanswered")] {
        let lines = run(&[OPEN_PART_DELTA, r#"{"id":2,"op":"case","unit":1}"#, &step]);
        let halted = answer(&lines[2]);
        assert_eq!(halted.get("halted").and_then(|halt| halt.text("check")).as_deref(), Some(check), "{}", lines[2]);
    }
}

#[test]
fn a_read_value_keeps_the_case_s_identities_and_an_effect_s_arguments_bind_by_their_place_in_the_group() {
    // Two calls arrive together: one group, effects [read, call 1, read, call 2], each read's value the case's object
    // 1 (the recording names it so). The second call's context is bound by its place in the group (`effects.3`), so the
    // third step's context, named by that number, is that very object.
    let read = r#"{"kind":"read","port":"module:debug.ts#syncDebug","key":"partDelta","value":{"$dr":"id","n":1,"value":{"$dr":"port","name":"module:debug.ts#syncDebug.partDelta"}}}"#;
    let call =
        |n: u32| format!(r#"{{"kind":"port","port":"module:debug.ts#syncDebug.partDelta.partialOverlapSwallowed","call":{n},"answer":{{"$dr":"undefined"}}}}"#);
    let first = format!(
        r#"{{"id":3,"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"appendNonOverlappingDelta","args":["plan: words","words count",{{"messageID":"a"}}],"now":1}},"env":[{read},{}],"bind":[],"hold":true}}}}"#,
        call(1)
    );
    let second = format!(
        r#"{{"id":4,"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"appendNonOverlappingDelta","args":["plan: words","words count",{{"messageID":"b"}}],"now":1,"together":true}},"env":[{read},{}],"bind":[{{"slot":"effects.3.args","path":[2],"n":9}}]}}}}"#,
        call(2)
    );
    let third = r#"{"id":5,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"appendNonOverlappingDelta","args":["","x",{"$dr":"id","n":9,"value":{"messageID":"b"}}],"now":2},"env":[],"bind":[]}}"#;
    let lines = run(&[
        OPEN_PART_DELTA,
        r#"{"id":2,"op":"case","unit":1}"#,
        &first,
        &second,
        third,
        r#"{"id":6,"op":"end","unit":1}"#,
    ]);
    let replayed = answer(&lines[5]);
    let replayed = replayed.get("replayed").expect("replayed");
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[5]);
    assert_eq!(replayed.get("bindFailures"), Some(&Json::Array(Vec::new())));
    let effects = replayed.get("groups").and_then(Json::as_array).unwrap()[0]
        .get("effects")
        .and_then(Json::as_array)
        .unwrap()
        .to_vec();
    assert_eq!(effects.len(), 4);
    let number = |node: &Json| node.get("n").cloned().unwrap_or_else(|| panic!("an id node: {node:?}"));
    let (first_read, second_read) = (effects[0].get("value").unwrap(), effects[2].get("value").unwrap());
    assert!(first_read.is_tag("id") && second_read.is_tag("id"), "the two reads give one object");
    assert_eq!(number(first_read), number(second_read));
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    let context = |step: &Json| step.get("input").and_then(|input| input.get("args")).and_then(Json::as_array).unwrap()[2].clone();
    let (second_context, third_context) = (context(&steps[1]), context(&steps[2]));
    assert!(
        second_context.is_tag("id") && third_context.is_tag("id"),
        "{second_context:?} {third_context:?}"
    );
    assert_eq!(number(&second_context), number(&third_context), "the bound context is the third step's");
    assert_ne!(
        number(&context(&steps[0])),
        number(&second_context),
        "the first call's context is another object"
    );
}

#[test]
fn message_fetch_normalizes_fetched_text_through_the_debug_port_and_builds_its_errors() {
    let open = r#"{"id":1,"op":"open","unit":1,"family":{"name":"message-fetch","entries":[],"injected":[],"ports":[{"module":"/x/debug.ts","export":"syncDebug","name":"module:debug.ts#syncDebug"}]},"plants":[]}"#;
    let line = "Indexed the workspace and found the module that owns this.";
    let records = format!(r#"[{{"info":{{"id":"m","role":"user"}},"parts":[{{"id":"p","type":"text","text":"{line}\n{line}"}}]}}]"#);
    let collapsed = r#"{"kind":"port","port":"module:debug.ts#syncDebug.partDelta.repeatCollapsed","call":1,"answer":{"$dr":"undefined"}}"#;
    let normalize = format!(
        r#"{{"id":3,"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"normalizeFetchedMessageRecords","args":[{records}],"now":1}},"env":[{READ_PART_DELTA},{collapsed}],"bind":[]}}}}"#
    );
    let failed = r#"{"id":5,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"unwrapMessageRecordsResult","args":[{"error":{"message":"down"},"response":{"status":503}}],"now":1},"env":[],"bind":[]}}"#;
    let limit =
        r#"{"id":7,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"normalizeMessageFetchLimit","args":[0.5,7],"now":1},"env":[],"bind":[]}}"#;
    let lines = run(&[
        open,
        r#"{"id":2,"op":"case","unit":1}"#,
        &normalize,
        r#"{"id":4,"op":"end","unit":1}"#,
        r#"{"id":4,"op":"case","unit":1}"#,
        failed,
        r#"{"id":6,"op":"end","unit":1}"#,
        r#"{"id":6,"op":"case","unit":1}"#,
        limit,
        r#"{"id":8,"op":"end","unit":1}"#,
    ]);
    let step = |line: &str| {
        answer(line)
            .get("replayed")
            .and_then(|value| value.get("steps"))
            .and_then(Json::as_array)
            .unwrap()[0]
            .clone()
    };
    let normalized = step(&lines[3]);
    let text = normalized.get("returns").and_then(Json::as_array).unwrap()[0]
        .get("parts")
        .and_then(Json::as_array)
        .unwrap()[0]
        .text("text");
    assert_eq!(text.as_deref(), Some(format!("{line}\n").as_str()), "{}", lines[3]);
    let mut written = Vec::new();
    devryan_client_engine_runner::json::write(step(&lines[6]).get("throws").unwrap(), &mut written);
    assert_eq!(
        String::from_utf8(written).unwrap(),
        r#"{"$dr":"class","name":"Error","error":{"name":"Error","message":"session.messages failed (503): down"},"value":{"status":503}}"#
    );
    assert_eq!(step(&lines[9]).get("returns"), Some(&Json::Number(0.0)), "a limit between 0 and 1 is 0");
}

/// The reducer's descriptor as the port map gives it (ports by export, the four callbacks injected at argument 2).
fn open_reducer(injected: &str) -> String {
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"reducer","entries":[{{"export":"applyDirectoryEvent","draft":0}}],"injected":{injected},"ports":[{{"module":"/x/debug.ts","export":"syncDebug","name":"module:debug.ts#syncDebug"}},{{"module":"/x/guard.ts","export":"clearAbortGuard","name":"module:guard.ts#clearAbortGuard"}},{{"module":"/x/guard.ts","export":"filterSessionStatusThroughAbortGuard","name":"module:guard.ts#filterSessionStatusThroughAbortGuard"}},{{"module":"/x/revert.ts","export":"isCommittedRevertResendInFlight","name":"module:revert.ts#isCommittedRevertResendInFlight"}}]}},"plants":[]}}"#
    )
}

const REDUCER_INJECTED: &str = r#"[{"entry":"applyDirectoryEvent","arg":2,"key":"onRefresh","name":"onRefresh"},{"entry":"applyDirectoryEvent","arg":2,"key":"onLoadLsp","name":"onLoadLsp"},{"entry":"applyDirectoryEvent","arg":2,"key":"onSetSessionTodo","name":"onSetSessionTodo"},{"entry":"applyDirectoryEvent","arg":2,"key":"resolveSessionIDForMessage","name":"resolveSessionIDForMessage"}]"#;

/// A step of `applyDirectoryEvent(draft, event, callbacks)` with this env.
fn reducer_step(id: u32, draft: &str, event: &str, callbacks: &str, env: &str, now: u32) -> String {
    format!(
        r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"applyDirectoryEvent","args":[{draft},{event},{callbacks}],"now":{now}}},"env":{env},"bind":[]}}}}"#
    )
}

fn effects_of(end: &str) -> (Json, Vec<Json>) {
    let replayed = answer(end).get("replayed").cloned().expect("replayed");
    let effects = replayed.get("groups").and_then(Json::as_array).unwrap()[0]
        .get("effects")
        .and_then(Json::as_array)
        .unwrap()
        .to_vec();
    (replayed, effects)
}

#[test]
fn an_injected_callback_is_a_port_of_its_step_and_the_descriptor_must_name_exactly_the_injected_ports() {
    // todo.updated calls `callbacks.onSetSessionTodo(sessionID, todos)`: the function the test handed in is the
    // injected port, its call a port effect named as the port map names it, answered from the env.
    let todo = reducer_step(
        3,
        r#"{"todo":{}}"#,
        r#"{"type":"todo.updated","properties":{"sessionID":"s","todos":{"$dr":"id","n":4,"value":[]}}}"#,
        r#"{"onSetSessionTodo":{"$dr":"function","name":"onSetSessionTodo"}}"#,
        r#"[{"kind":"port","port":"onSetSessionTodo","call":1,"answer":{"$dr":"undefined"}}]"#,
        1,
    );
    let lines = run(&[
        &open_reducer(REDUCER_INJECTED),
        r#"{"id":2,"op":"case","unit":1}"#,
        &todo,
        r#"{"id":4,"op":"end","unit":1}"#,
    ]);
    assert_eq!(answer(&lines[0]).get("ok"), Some(&Json::Bool(true)), "{}", lines[0]);
    let (replayed, effects) = effects_of(&lines[3]);
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[3]);
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].text("port").as_deref(), Some("onSetSessionTodo"));
    let args = effects[0].get("args").and_then(Json::as_array).unwrap();
    assert_eq!(args[0], Json::str("s"));
    assert!(args[1].is_tag("ref") || args[1].is_tag("id"), "the todos are the draft's object: {:?}", args[1]);
    let step = &replayed.get("steps").and_then(Json::as_array).unwrap()[0];
    assert_eq!(step.get("returns"), Some(&Json::Bool(true)));
    let callbacks = &step.get("input").and_then(|input| input.get("args")).and_then(Json::as_array).unwrap()[2];
    let mut written = Vec::new();
    devryan_client_engine_runner::json::write(callbacks, &mut written);
    assert!(
        String::from_utf8(written).unwrap().contains(r#"{"$dr":"function","name":"onSetSessionTodo"}"#),
        "the arguments keep the test's function as the test passed it"
    );

    // An object where the port map has a callback is a port object for the module (package C8, engine-ts.mjs
    // deliverCall): calling it is the engine's TypeError, the arguments keep the test's object.
    let object = reducer_step(
        3,
        r#"{"todo":{}}"#,
        r#"{"type":"todo.updated","properties":{"sessionID":"s","todos":[]}}"#,
        r#"{"onSetSessionTodo":{}}"#,
        "[]",
        1,
    );
    let lines = run(&[
        &open_reducer(REDUCER_INJECTED),
        r#"{"id":2,"op":"case","unit":1}"#,
        &object,
        r#"{"id":4,"op":"end","unit":1}"#,
    ]);
    assert_eq!(answer(&lines[2]).get("halted"), Some(&Json::Null), "{}", lines[2]);
    let (replayed, effects) = effects_of(&lines[3]);
    assert!(effects.is_empty(), "{}", lines[3]);
    let step = &replayed.get("steps").and_then(Json::as_array).unwrap()[0];
    let thrown = step.get("throws").expect("the call throws");
    assert_eq!(thrown.text("name").as_deref(), Some("TypeError"), "{}", text(thrown));
    let callbacks = &step.get("input").and_then(|input| input.get("args")).and_then(Json::as_array).unwrap()[2];
    let callbacks = text(callbacks);
    assert!(
        callbacks.contains(r#""onSetSessionTodo":{"$dr":"id""#) && !callbacks.contains(r#""$dr":"port""#),
        "{callbacks}"
    );

    // The descriptor must give exactly the injected ports the Rust takes, each a key of an argument and nothing more.
    let fewer = r#"[{"entry":"applyDirectoryEvent","arg":2,"key":"onRefresh","name":"onRefresh"}]"#;
    let flagged = REDUCER_INJECTED.replacen(r#""name":"onRefresh"}"#, r#""name":"onRefresh","wrapAnswers":true}"#, 1);
    let only_function = REDUCER_INJECTED.replacen(r#""name":"onRefresh"}"#, r#""name":"onRefresh","onlyFunction":true}"#, 1);
    // Package C30: an injected item listed with `collections` the Rust port does not take is a disagreement too.
    let collections = REDUCER_INJECTED.replacen(r#""name":"onRefresh"}"#, r#""name":"onRefresh","collections":true}"#, 1);
    for (injected, why) in [
        ("[]", "injected ports"),
        (fewer, "injected ports"),
        (flagged.as_str(), "other flags"),
        (only_function.as_str(), "injected ports"),
        (collections.as_str(), "injected ports"),
    ] {
        let lines = run(&[&open_reducer(injected)]);
        let refused = answer(&lines[0]);
        assert_eq!(refused.get("ok"), Some(&Json::Bool(false)), "{injected}");
        assert!(refused.text("error").unwrap().contains(why), "{}", lines[0]);
    }
}

#[test]
fn a_clock_read_is_an_effect_answered_by_the_recording_s_read_or_else_the_step_s_time() {
    // A live reasoning part of a message the draft does not hold: the provisional message takes `Date.now()` (the
    // part has no start time), then the debug port logs that the message had no parts.
    let draft = r#"{"message":{},"part":{},"session":[],"session_status":{},"session_user_activity":{},"revert_transaction":{}}"#;
    let event = r#"{"type":"message.part.updated","properties":{"part":{"id":"p","messageID":"m","sessionID":"s","type":"reasoning"}}}"#;
    let read = r#"{"kind":"read","port":"module:debug.ts#syncDebug","key":"reducer","value":{"$dr":"port","name":"module:debug.ts#syncDebug.reducer"}}"#;
    let call = r#"{"kind":"port","port":"module:debug.ts#syncDebug.reducer.partUpdatedNoExistingParts","call":1,"answer":{"$dr":"undefined"}}"#;
    for (env, created) in [
        (format!(r#"[{{"kind":"clock","source":"Date.now","value":5}},{read},{call}]"#), 5.0),
        (format!("[{read},{call}]"), 7.0),
    ] {
        let step = reducer_step(3, draft, event, r#"{"$dr":"undefined"}"#, &env, 7);
        let lines = run(&[
            &open_reducer(REDUCER_INJECTED),
            r#"{"id":2,"op":"case","unit":1}"#,
            &step,
            r#"{"id":4,"op":"end","unit":1}"#,
        ]);
        let (replayed, effects) = effects_of(&lines[3]);
        assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[3]);
        let kinds: Vec<String> = effects.iter().map(|effect| effect.text("kind").unwrap()).collect();
        assert_eq!(kinds, ["clock", "read", "port"], "the clock read comes first, in the group's one list");
        assert_eq!(effects[0].text("source").as_deref(), Some("Date.now"));
        assert_eq!(effects[0].get("value"), Some(&Json::Number(created)), "{env}");
        let step = &replayed.get("steps").and_then(Json::as_array).unwrap()[0];
        let mut written = Vec::new();
        devryan_client_engine_runner::json::write(step.get("after").unwrap(), &mut written);
        let after = String::from_utf8(written).unwrap();
        assert!(
            after.contains(&format!(r#""created":{}"#, created as u32)),
            "the provisional message's time is the clock's: {after}"
        );
        let returns = step.get("returns").unwrap();
        assert_eq!(
            returns.get("changed").or_else(|| returns.get("value").and_then(|value| value.get("changed"))),
            Some(&Json::Bool(true)),
            "{returns:?}"
        );
    }
}

// ---------------------------------------------------------------- stores (package C4)

const WORKTREE_PORTS: &str = r#"[{"entry":"useSessionWorktreeStore.setState","arg":0,"name":"updater","onlyFunction":true,"seeds":true},{"entry":"useSessionWorktreeStore.subscribe","arg":0,"name":"subscriber","perStep":true,"onlyFunction":true},{"entry":"useSessionWorktreeStore.subscribe","arg":1,"name":"subscriber.listener","perStep":true,"onlyFunction":true}]"#;

fn open_worktree(injected: &str, store: &str) -> String {
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"session-worktree-store","module":"/x/w.ts","state":null,"store":"{store}","entries":[],"injected":{injected},"injectedNames":[],"wrapAnswers":[],"ports":[],"unordered":[]}},"plants":[]}}"#
    )
}

fn store_step(id: u32, entry: &str, args: &str, env: &str, bind: &str, extra: &str) -> String {
    format!(
        r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"{entry}","args":{args},"now":1}},"env":{env},"bind":{bind}{extra}}}}}"#
    )
}

fn text(value: &Json) -> String {
    let mut out = Vec::new();
    devryan_client_engine_runner::json::write(value, &mut out);
    String::from_utf8(out).unwrap()
}

fn replayed_of(line: &str) -> Json {
    answer(line).get("replayed").cloned().expect("replayed")
}

fn effects_in(replayed: &Json, group: usize) -> Vec<Json> {
    replayed.get("groups").and_then(Json::as_array).unwrap()[group]
        .get("effects")
        .and_then(Json::as_array)
        .unwrap()
        .to_vec()
}

#[test]
fn a_store_family_s_descriptor_names_its_store_and_exactly_the_store_s_ports() {
    let lines = run(&[
        &open_worktree(WORKTREE_PORTS, "useSessionWorktreeStore"),
        &open_worktree(WORKTREE_PORTS, "useOtherStore").replace(r#""unit":1"#, r#""unit":2"#),
        &open_worktree(
            &WORKTREE_PORTS.replace(
                r#",{"entry":"useSessionWorktreeStore.subscribe","arg":1,"name":"subscriber.listener","perStep":true,"onlyFunction":true}"#,
                "",
            ),
            "useSessionWorktreeStore",
        )
        .replace(r#""unit":1"#, r#""unit":3"#),
        &open_worktree(
            &WORKTREE_PORTS.replace(r#""onlyFunction":true}]"#, r#""onlyFunction":true,"wrapAnswers":true}]"#),
            "useSessionWorktreeStore",
        )
        .replace(r#""unit":1"#, r#""unit":4"#),
        &open_worktree(
            &WORKTREE_PORTS.replace(r#""name":"updater","onlyFunction":true"#, r#""name":"updater""#),
            "useSessionWorktreeStore",
        )
        .replace(r#""unit":1"#, r#""unit":5"#),
    ]);
    assert_eq!(answer(&lines[0]).get("ok"), Some(&Json::Bool(true)), "{}", lines[0]);
    for (line, why) in lines[1..].iter().zip(["the store", "disagree", "other flags", "disagree"]) {
        let refused = answer(line);
        assert_eq!(refused.get("ok"), Some(&Json::Bool(false)));
        assert!(refused.text("error").unwrap().contains(why), "{line}");
    }
}

#[test]
fn a_store_action_notifies_and_the_case_reports_entry_state_step_states_change_sets_and_end_state() {
    let attachment = r#"{"path":"/w","meta":{"a":1}}"#;
    let lines = run(&[
        &open_worktree(WORKTREE_PORTS, "useSessionWorktreeStore"),
        r#"{"id":2,"op":"case","unit":1}"#,
        &store_step(3, "useSessionWorktreeStore.setAttachment", &format!(r#"["s1",{attachment}]"#), "[]", "[]", ""),
        &store_step(4, "useSessionWorktreeStore.getAttachment", r#"["s1"]"#, "[]", "[]", ""),
        // An input that came after the test ended: the end state is the one the test ended with.
        &store_step(5, "useSessionWorktreeStore.clearAttachment", r#"["s1"]"#, "[]", "[]", r#","late":true"#),
        r#"{"id":6,"op":"end","unit":1}"#,
    ]);
    let replayed = replayed_of(&lines[5]);
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    // The new Map, its entry and what the entry holds are new; the Map path member is one object shared below it.
    let changes = steps[0].get("stateChanges").and_then(Json::as_array).unwrap();
    assert_eq!(text(&changes[0]), r#"["store"]"#);
    assert_eq!(text(&changes[1]), r#"["store","attachments"]"#);
    let part = &changes[2].as_array().unwrap()[2];
    assert!(part.is_tag("id") && text(part.get("value").unwrap()) == r#"{"map":"s1"}"#, "{}", text(part));
    let again = &changes[3].as_array().unwrap()[2];
    assert!(again.is_tag("ref") && again.get("n") == part.get("n"), "{}", text(again));
    assert_eq!(
        steps[0].get("returnedAt"),
        Some(&Json::Number(1.0)),
        "the notification came before the action returned"
    );
    assert_eq!(text(steps[1].get("stateChanges").unwrap()), "[]", "a read changes nothing");
    assert!(steps[1].get("state").is_some());
    let effects = effects_in(&replayed, 0);
    assert_eq!(effects.len(), 1);
    let keys: Vec<String> = match &effects[0] {
        Json::Object(members) => members.iter().map(|(key, _)| String::from_utf16_lossy(key)).collect(),
        _ => Vec::new(),
    };
    assert_eq!(keys, ["kind", "state", "previous"]);
    assert_eq!(effects[0].text("kind").as_deref(), Some("notify"));
    // The entry state held an empty Map; the end state is the state before the late step (the attachment still there).
    let entry = text(replayed.get("entry").expect("entry state"));
    assert!(
        entry.contains(r#""attachments":{"$dr":"id","n":"#) && entry.contains(r#""value":{"$dr":"map","entries":[]}"#),
        "{entry}"
    );
    let end = text(replayed.get("end").expect("end state"));
    assert!(end.contains(r#""s1""#), "{end}");
    assert!(
        text(steps[2].get("state").unwrap()).contains(r#""entries":[]"#),
        "the late step itself still ran"
    );
}

#[test]
fn a_function_the_test_seeds_into_the_state_is_the_port_seeded_key_and_the_descriptor_must_say_seeds() {
    // Package C31: the test hands setState a plain object with a function of its own at a key the step names in
    // `seeded`; the state holds the port `seeded.<key>`, the arguments as the test passed them keep the test's function.
    let seeded = |id: u32, value: &str| {
        format!(
            r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"useSessionWorktreeStore.setState","args":[{{"ping":{value}}}],"now":1,"seeded":["ping"]}},"env":[],"bind":[]}}}}"#
        )
    };
    let lines = run(&[
        &open_worktree(WORKTREE_PORTS, "useSessionWorktreeStore"),
        r#"{"id":2,"op":"case","unit":1}"#,
        &seeded(3, r#"{"$dr":"function","name":"ping"}"#),
        r#"{"id":4,"op":"end","unit":1}"#,
        r#"{"id":5,"op":"case","unit":1}"#,
        &seeded(6, "1"),
        r#"{"id":7,"op":"end","unit":1}"#,
        &open_worktree(&WORKTREE_PORTS.replace(r#","seeds":true"#, ""), "useSessionWorktreeStore").replace(r#""unit":1"#, r#""unit":2"#),
    ]);
    let replayed = replayed_of(&lines[3]);
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[3]);
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    let state = text(steps[0].get("state").unwrap());
    assert!(state.contains(r#"{"$dr":"function","name":"ping","port":"seeded.ping"}"#), "{state}");
    let after = text(steps[0].get("after").unwrap());
    assert!(
        after.contains(r#"{"$dr":"function","name":"ping"}"#) && !after.contains("seeded.ping"),
        "{after}"
    );
    // A seeded key that holds no function of the test halts the case where the TypeScript engine does.
    let halted = replayed_of(&lines[6]);
    let halt = halted.get("halt").expect("halt");
    assert_eq!(halt.text("check").as_deref(), Some("rebuild"), "{}", lines[6]);
    assert!(halt.text("detail").unwrap().contains("seeded key ping"), "{}", lines[6]);
    // A store descriptor whose setState item does not say `seeds` disagrees with the Rust port.
    let refused = answer(&lines[7]);
    assert_eq!(refused.get("ok"), Some(&Json::Bool(false)), "{}", lines[7]);
    assert!(refused.text("error").unwrap().contains("disagree"), "{}", lines[7]);
}

#[test]
fn set_state_s_updater_and_subscribe_s_listener_are_ports_and_the_handed_out_unsubscribe_is_called_by_name() {
    let lines = run(&[
        &open_worktree(WORKTREE_PORTS, "useSessionWorktreeStore"),
        r#"{"id":2,"op":"case","unit":1}"#,
        &store_step(
            3,
            "useSessionWorktreeStore.subscribe",
            r#"[{"$dr":"function","name":"listen"}]"#,
            "[]",
            r#"[{"slot":"returns","path":[],"name":"useSessionWorktreeStore.subscribe#1"}]"#,
            "",
        ),
        &store_step(
            4,
            "useSessionWorktreeStore.setState",
            r#"[{"$dr":"function","name":"update"}]"#,
            r#"[{"kind":"port","port":"updater","call":1,"answer":{"attachments":{"$dr":"map","entries":[]}}},{"kind":"port","port":"subscriber@1","call":2,"answer":{"$dr":"undefined"}}]"#,
            "[]",
            "",
        ),
        &store_step(5, "useSessionWorktreeStore.subscribe#1", "[]", "[]", "[]", ""),
        &store_step(
            6,
            "useSessionWorktreeStore.setState",
            r#"[{"attachments":{"$dr":"map","entries":[]}}]"#,
            "[]",
            "[]",
            "",
        ),
        r#"{"id":7,"op":"end","unit":1}"#,
    ]);
    for line in &lines[2..6] {
        assert_eq!(answer(line).get("halted"), Some(&Json::Null), "{line}");
    }
    let replayed = replayed_of(&lines[6]);
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    assert_eq!(text(steps[0].get("returns").unwrap()), r#"{"$dr":"function","name":""}"#);
    // The updater answered the next state; the engine's listener notified first, then the test's (its port, per step).
    let kinds: Vec<String> = effects_in(&replayed, 1)
        .iter()
        .map(|effect| format!("{} {}", effect.text("kind").unwrap(), effect.text("port").unwrap_or_default()))
        .collect();
    assert_eq!(kinds, ["port updater", "notify ", "port subscriber@1"]);
    assert_eq!(
        steps[2].get("returns"),
        Some(&Json::Bool(true)),
        "the handed-out unsubscribe removed the listener"
    );
    let kinds: Vec<String> = effects_in(&replayed, 3).iter().map(|effect| effect.text("kind").unwrap()).collect();
    assert_eq!(kinds, ["notify"], "an unsubscribed listener is not called");
}

const SELECTION_PORTS: &str = r#"[{"entry":"useSelectionStore.setState","arg":0,"name":"updater","onlyFunction":true,"seeds":true},{"entry":"useSelectionStore.subscribe","arg":0,"name":"subscriber","perStep":true,"onlyFunction":true},{"entry":"useSelectionStore.subscribe","arg":1,"name":"subscriber.listener","perStep":true,"onlyFunction":true}]"#;

fn open_selection() -> String {
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"selection-store","module":"/x/s.ts","state":null,"store":"useSelectionStore","moduleState":{{"bindings":["agentModelVariantSelections","restoredSessionUserChoices","restoredSessionPlanModes","sessionModelSelectionIntents"]}},"entries":[],"injected":{SELECTION_PORTS},"injectedNames":[],"wrapAnswers":[],"ports":[],"unordered":[]}},"plants":[]}}"#
    )
}

#[test]
fn a_seed_brings_module_containers_in_place_keeps_the_module_s_actions_and_a_callback_calls_one_by_identity() {
    let state = r#"{"store":{"$dr":"id","n":1,"value":{"defaultPlanModeSelection":true,"getPlanModeSelection":{"$dr":"id","n":5,"value":{"$dr":"function","name":"getPlanModeSelection"}},"hasRestoredSessionUserChoice":{"$dr":"id","n":6,"value":{"$dr":"function","name":"hasRestoredSessionUserChoice"}}}},"module":{"agentModelVariantSelections":{"$dr":"id","n":7,"value":{"$dr":"map","entries":[]}},"restoredSessionUserChoices":{"$dr":"map","entries":[["s","k"]]},"restoredSessionPlanModes":{"$dr":"id","n":8,"value":{"$dr":"map","entries":[]}},"sessionModelSelectionIntents":{"$dr":"id","n":9,"value":{"$dr":"map","entries":[]}}}}"#;
    let seed = format!(r#"{{"id":3,"op":"seed","unit":1,"state":{state},"bind":[{{"slot":"entry","path":["store"],"n":1}}]}}"#);
    let callback = |id: u32, target: &str| {
        format!(
            r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"callback","port":"updater:0.getPlanModeSelection","target":{target},"args":[null,null],"now":1}},"env":[],"bind":[]}}}}"#
        )
    };
    let lines = run(&[
        &open_selection(),
        r#"{"id":2,"op":"case","unit":1}"#,
        &seed,
        &store_step(4, "useSelectionStore.hasRestoredSessionUserChoice", r#"["s","k"]"#, "[]", "[]", ""),
        &callback(5, r#"{"$dr":"id","n":5,"value":{"$dr":"function","name":"getPlanModeSelection"}}"#),
        r#"{"id":6,"op":"end","unit":1}"#,
        r#"{"id":7,"op":"case","unit":1}"#,
        &callback(8, r#"{"$dr":"function","name":"getPlanModeSelection"}"#),
        r#"{"id":9,"op":"seed","unit":1,"state":{}}"#,
    ]);
    assert_eq!(lines[2], r#"{"id":3,"ok":true,"seeded":true}"#);
    let replayed = replayed_of(&lines[5]);
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    assert_eq!(steps[0].get("returns"), Some(&Json::Bool(true)), "the seeded module Map answers");
    assert_eq!(
        steps[1].get("returns"),
        Some(&Json::Bool(true)),
        "the seeded state's own action ran on the seeded state"
    );
    assert!(steps[1].get("input").unwrap().get("target").is_some() && steps[1].get("after").is_none());
    // The entry state is the seeded one, numbered in the case's scope (the store object is the step's state too).
    let entry = text(replayed.get("entry").unwrap());
    assert!(
        entry.contains(r#""restoredSessionUserChoices":{"$dr":"id","n":"#) && entry.contains(r#"{"$dr":"map","entries":[["s","k"]]}"#),
        "{entry}"
    );
    assert!(entry.starts_with(r#"{"store":{"$dr":"id""#), "{entry}");
    // A function the module never made is no callback this engine handed a port.
    let halted = answer(&lines[7]).get("halted").cloned().unwrap();
    assert_eq!(halted.text("check").as_deref(), Some("rebuild"));
    assert!(answer(&lines[8]).text("error").unwrap().contains("seeded before its first step"));
}

#[test]
fn a_seed_assigns_let_bindings_and_a_listener_left_subscribed_by_an_earlier_case_stops_the_next_seed() {
    let open = r#"{"id":1,"op":"open","unit":1,"family":{"name":"input-store","module":"/x/i.ts","state":null,"store":"useInputStore","moduleState":{"bindings":["attachmentReadGeneration","sessionComposerRevisions","activeComposerSessionId","attachmentCache","attachmentInvalidationGenerations","attachmentMutationRevisions","attachmentPersistenceQueues","activeAttachmentTargetKey","attachmentTargetActivation","attachmentPersistenceWarningReported","attachmentRuntimePrincipal"]},"entries":[],"injected":[{"entry":"useInputStore.setState","arg":0,"name":"updater","onlyFunction":true,"seeds":true},{"entry":"useInputStore.subscribe","arg":0,"name":"subscriber","perStep":true,"onlyFunction":true},{"entry":"useInputStore.subscribe","arg":1,"name":"subscriber.listener","perStep":true,"onlyFunction":true}],"injectedNames":[],"wrapAnswers":[],"ports":[{"module":"/x/safe.ts","export":"getStoragePrincipal","name":"module:safe.ts#getStoragePrincipal"},{"module":"/x/a.ts","export":"readComposerAttachmentsAtKey","name":"module:a.ts#readComposerAttachmentsAtKey"},{"module":"/x/a.ts","export":"writeComposerAttachmentsAtKey","name":"module:a.ts#writeComposerAttachmentsAtKey"},{"module":"/x/a.ts","export":"removeComposerAttachmentsAtKey","name":"module:a.ts#removeComposerAttachmentsAtKey"}],"unordered":[]},"plants":[]}"#;
    let state = r#"{"store":{"attachedFiles":[],"clearAttachedFiles":{"$dr":"id","n":3,"value":{"$dr":"function","name":"clearAttachedFiles"}}},"module":{"activeComposerSessionId":"s1","attachmentRuntimePrincipal":"anonymous","sessionComposerRevisions":{"$dr":"map","entries":[]}}}"#;
    let principal = r#"[{"kind":"port","port":"module:safe.ts#getStoragePrincipal","call":1,"answer":"anonymous"}]"#;
    let lines = run(&[
        open,
        r#"{"id":2,"op":"case","unit":1}"#,
        &format!(r#"{{"id":3,"op":"seed","unit":1,"state":{state},"bind":[]}}"#),
        &store_step(4, "useInputStore.clearAttachedFiles", "[]", principal, "[]", ""),
        &store_step(5, "getSessionComposerRevision", r#"["s1"]"#, "[]", "[]", ""),
        &store_step(6, "useInputStore.subscribe", r#"[{"$dr":"function","name":"listen"}]"#, "[]", "[]", ""),
        r#"{"id":7,"op":"end","unit":1}"#,
        r#"{"id":8,"op":"case","unit":1}"#,
        &format!(r#"{{"id":9,"op":"seed","unit":1,"state":{state},"bind":[]}}"#),
        &store_step(10, "getSessionComposerRevision", r#"["s1"]"#, "[]", "[]", ""),
        r#"{"id":11,"op":"end","unit":1}"#,
    ]);
    let replayed = replayed_of(&lines[6]);
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    // The seeded active composer session counted the attachment change as an edit of its composer.
    assert_eq!(steps[1].get("returns"), Some(&Json::Number(1.0)), "{}", lines[6]);
    let kinds: Vec<String> = effects_in(&replayed, 0).iter().map(|effect| effect.text("kind").unwrap()).collect();
    assert_eq!(kinds, ["port", "notify"]);
    assert_eq!(lines[8], r#"{"id":9,"ok":true,"seeded":false}"#);
    assert_eq!(answer(&lines[9]).get("skipped"), Some(&Json::Bool(true)));
    let stopped = replayed_of(&lines[10]);
    assert_eq!(stopped.get("halt").and_then(|halt| halt.text("check")).as_deref(), Some("rebuild"));
    assert_eq!(stopped.get("outside").and_then(Json::as_array).map(<[Json]>::len), Some(1));
    assert!(stopped.get("entry").is_none() && stopped.get("end").is_none(), "a halted case takes no states");
}

#[test]
fn what_a_store_notified_with_is_bound_where_the_recording_names_it() {
    // The state step 1 notified with is named 20 by the recording; step 2 hands it back to setState, which is then the
    // store's own state (Object.is): no notification.
    let lines = run(&[
        &open_worktree(WORKTREE_PORTS, "useSessionWorktreeStore"),
        r#"{"id":2,"op":"case","unit":1}"#,
        &store_step(
            3,
            "useSessionWorktreeStore.setAttachment",
            r#"["s1",{"path":"/w"}]"#,
            "[]",
            r#"[{"slot":"effects.0.state","path":[],"n":20}]"#,
            "",
        ),
        &store_step(4, "useSessionWorktreeStore.setState", r#"[{"$dr":"id","n":20,"value":{}}]"#, "[]", "[]", ""),
        r#"{"id":5,"op":"end","unit":1}"#,
    ]);
    let replayed = replayed_of(&lines[4]);
    assert_eq!(effects_in(&replayed, 0).len(), 1);
    assert_eq!(effects_in(&replayed, 1).len(), 0, "the store's own state set again notifies no one");
    assert_eq!(replayed.get("bindFailures").and_then(Json::as_array).map(<[Json]>::len), Some(0));
}

// ------------------------------------------------------------------ package C5: time-driven families

const DISPOSAL_PORTS: &str =
    r#"[{"entry":"createRestartSafeOwnershipCleanup","arg":0,"name":"cleanup"},{"entry":"createRestartSafeOwnershipCleanup","arg":1,"name":"schedule"}]"#;

fn open_disposal(injected: &str) -> String {
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"directory-disposal","module":"/x/d.ts","state":null,"entries":[],"injected":{injected},"injectedNames":[],"wrapAnswers":[],"ports":[],"unordered":[]}},"plants":[]}}"#
    )
}

fn plain_step(id: u32, kind: &str, entry: &str, args: &str, env: &str, bind: &str, extra: &str) -> String {
    format!(
        r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"{kind}","entry":"{entry}","args":{args},"now":1{extra}}},"env":{env},"bind":{bind}}}}}"#
    )
}

#[test]
fn handed_out_closures_are_called_by_name_a_whole_function_is_its_port_and_a_callback_runs_the_job_the_port_got() {
    let job = r#"{"$dr":"id","n":3,"value":{"$dr":"function","name":""}}"#;
    let lines = run(&[
        &open_disposal(DISPOSAL_PORTS),
        r#"{"id":2,"op":"case","unit":1}"#,
        &plain_step(
            3,
            "call",
            "createRestartSafeOwnershipCleanup",
            r#"[{"$dr":"function","name":"cleanup"},{"$dr":"function","name":"schedule"}]"#,
            "[]",
            r#"[{"slot":"returns","path":[],"name":"createRestartSafeOwnershipCleanup#1"}]"#,
            "",
        ),
        &plain_step(
            4,
            "call",
            "createRestartSafeOwnershipCleanup#1",
            "[]",
            "[]",
            r#"[{"slot":"returns","path":[],"name":"createRestartSafeOwnershipCleanup#1#2"}]"#,
            "",
        ),
        &plain_step(
            5,
            "call",
            "createRestartSafeOwnershipCleanup#1#2",
            "[]",
            r#"[{"kind":"port","port":"schedule","call":1,"answer":1}]"#,
            r#"[{"slot":"effects.0.args","path":[0],"n":3}]"#,
            "",
        ),
        &format!(
            r#"{{"id":6,"op":"step","unit":1,"step":{{"input":{{"kind":"callback","port":"schedule:0","target":{job},"args":[],"now":1}},"env":[{{"kind":"port","port":"cleanup","call":2,"answer":{{"$dr":"undefined"}}}}],"bind":[]}}}}"#
        ),
        &plain_step(7, "call", "createRestartSafeOwnershipCleanup#9", "[]", "[]", "[]", ""),
    ]);
    for line in &lines[2..6] {
        assert_eq!(answer(line).get("halted"), Some(&Json::Null), "{line}");
    }
    assert_eq!(
        answer(&lines[6]).get("halted").and_then(|halt| halt.text("check")).as_deref(),
        Some("unplaced"),
        "a name no step handed out names nothing"
    );
    let lines = run(&[
        &open_disposal(DISPOSAL_PORTS),
        r#"{"id":2,"op":"case","unit":1}"#,
        &plain_step(
            3,
            "call",
            "createRestartSafeOwnershipCleanup",
            r#"[{"$dr":"function","name":"cleanup"},{"$dr":"function","name":"schedule"}]"#,
            "[]",
            r#"[{"slot":"returns","path":[],"name":"createRestartSafeOwnershipCleanup#1"}]"#,
            "",
        ),
        &plain_step(
            4,
            "call",
            "createRestartSafeOwnershipCleanup#1",
            "[]",
            "[]",
            r#"[{"slot":"returns","path":[],"name":"createRestartSafeOwnershipCleanup#1#2"}]"#,
            "",
        ),
        &plain_step(
            5,
            "call",
            "createRestartSafeOwnershipCleanup#1#2",
            "[]",
            r#"[{"kind":"port","port":"schedule","call":1,"answer":1}]"#,
            r#"[{"slot":"effects.0.args","path":[0],"n":3}]"#,
            "",
        ),
        &format!(
            r#"{{"id":6,"op":"step","unit":1,"step":{{"input":{{"kind":"callback","port":"schedule:0","target":{job},"args":[],"now":1}},"env":[{{"kind":"port","port":"cleanup","call":2,"answer":{{"$dr":"undefined"}}}}],"bind":[]}}}}"#
        ),
        r#"{"id":7,"op":"step","unit":1,"step":{"input":{"kind":"callback","port":"schedule:0","target":{"$dr":"function","name":""},"args":[],"now":1},"env":[],"bind":[]}}"#,
        r#"{"id":8,"op":"end","unit":1}"#,
    ]);
    assert_eq!(
        answer(&lines[6]).get("halted").and_then(|halt| halt.text("check")).as_deref(),
        Some("rebuild"),
        "a function the module never made is no callback this engine handed a port"
    );
    let replayed = replayed_of(&lines[7]);
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    // The arguments as the test passed them keep its functions; the module got the ports, whose calls are effects.
    assert_eq!(
        text(steps[0].get("after").unwrap()),
        r#"[{"$dr":"id","n":1,"value":{"$dr":"function","name":"cleanup"}},{"$dr":"id","n":2,"value":{"$dr":"function","name":"schedule"}}]"#
    );
    assert_eq!(text(steps[2].get("returns").unwrap()), r#"{"$dr":"undefined"}"#);
    let scheduled = &effects_in(&replayed, 2)[0];
    assert_eq!(scheduled.text("port").as_deref(), Some("schedule"));
    // The callback ran the job the scheduler got (its target the same object), which called the cleanup port.
    assert_eq!(
        text(steps[3].get("input").unwrap().get("target").unwrap()),
        r#"{"$dr":"id","n":3,"value":{"$dr":"function","name":""}}"#
    );
    assert!(steps[3].get("after").is_none());
    let cleaned: Vec<String> = effects_in(&replayed, 3).iter().map(|effect| effect.text("port").unwrap()).collect();
    assert_eq!(cleaned, ["cleanup"]);
}

#[test]
fn clearing_a_handle_that_is_no_timer_of_the_case_names_the_handle() {
    let pending = r#"{"$dr":"map","entries":[["a",{"directory":"/a","retryTimer":{"$dr":"class","name":"Timeout","value":{}}}],["b",{"directory":"/b","retryTimer":7}]]}"#;
    let lines = run(&[
        &open_disposal(DISPOSAL_PORTS),
        r#"{"id":2,"op":"case","unit":1}"#,
        &plain_step(3, "call", "clearDirectoryMaterializations", &format!(r#"[{pending},"/a"]"#), "[]", "[]", ""),
        &plain_step(4, "call", "clearDirectoryMaterializations", &format!(r#"[{pending},"/b"]"#), "[]", "[]", ""),
        r#"{"id":5,"op":"end","unit":1}"#,
    ]);
    let replayed = replayed_of(&lines[4]);
    // The handle is the test's own object (numbered: the arguments hold it too).
    assert_eq!(
        text(&Json::Array(effects_in(&replayed, 0))),
        r#"[{"kind":"timer.clear","id":null,"handle":{"$dr":"id","n":2,"value":{"$dr":"class","name":"Timeout","value":{}}}}]"#
    );
    assert_eq!(text(&Json::Array(effects_in(&replayed, 1))), r#"[{"kind":"timer.clear","id":null,"handle":7}]"#);
    assert_eq!(text(replayed.get("pending").unwrap()), "[]");
}

const CHILD_PORTS: &str = r#"[{"module":"/x/p.ts","export":"readDirCache","name":"module:p#readDirCache"},{"module":"/x/p.ts","export":"persistSessions","name":"module:p#persistSessions"},{"module":"/x/p.ts","export":"persistVcs","name":"module:p#persistVcs"},{"module":"/x/p.ts","export":"persistProjectMeta","name":"module:p#persistProjectMeta"},{"module":"/x/p.ts","export":"persistIcon","name":"module:p#persistIcon"}]"#;

const CHILD_INJECTED: &str = r#"[{"entry":"ChildStoreManager","member":"configure","arg":0,"key":"onBootstrap","name":"onBootstrap"},{"entry":"ChildStoreManager","member":"configure","arg":0,"key":"onDispose","name":"onDispose"},{"entry":"ChildStoreManager","member":"configure","arg":0,"key":"isBooting","name":"isBooting"},{"entry":"ChildStoreManager","member":"configure","arg":0,"key":"isLoadingSessions","name":"isLoadingSessions"},{"entry":"ChildStoreManager","member":"configure","arg":0,"key":"isHistoryProtected","name":"isHistoryProtected"},{"entry":"ChildStoreManager","member":"configure","arg":0,"key":"onHistoryEvict","name":"onHistoryEvict"},{"entry":"ChildStoreManager","member":"registerDisposer","arg":1,"name":"disposer"},{"entry":"ChildStoreManager","member":"update","arg":1,"name":"updater"},{"entry":"ChildStoreManager","member":"subscribeRegistry","arg":0,"name":"registryListener"},{"entry":"ChildStoreManager","member":"subscribeAll","arg":0,"name":"allListener"},{"entry":"ChildStoreManager","member":"subscribeSessionLists","arg":0,"name":"sessionListListener"},{"entry":"ChildStoreManager","member":"subscribeProviderRecoveryInputs","arg":0,"name":"recoveryListener"},{"entry":"ChildStoreManager","member":"subscribe","arg":0,"name":"subscriber","onlyFunction":true},{"entry":"ChildStoreManager","member":"setState","arg":0,"name":"updater","onlyFunction":true}]"#;

fn open_child(injected: &str) -> String {
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"child-store","module":"/x/c.ts","state":null,"entries":[],"injected":{injected},"injectedNames":[],"wrapAnswers":[],"ports":{CHILD_PORTS},"unordered":[]}},"plants":[]}}"#
    )
}

const EMPTY_CACHE: &str = r#"{"kind":"port","port":"module:p#readDirCache","call":1,"answer":{}}"#;

/// A case that constructs a manager, configures `onBootstrap`, ensures `/a` (its accounting timer named 1) and
/// snapshots the budget.
fn child_case() -> Vec<String> {
    vec![
        open_child(CHILD_INJECTED),
        r#"{"id":2,"op":"case","unit":1}"#.into(),
        plain_step(
            3,
            "new",
            "ChildStoreManager",
            "[]",
            "[]",
            r#"[{"slot":"returns","path":[],"name":"ChildStoreManager#1"}]"#,
            "",
        ),
        plain_step(
            4,
            "call",
            "ChildStoreManager#1.configure",
            r#"[{"onBootstrap":{"$dr":"function","name":"boot"}}]"#,
            "[]",
            "[]",
            "",
        ),
        plain_step(
            5,
            "call",
            "ChildStoreManager#1.ensureChild",
            r#"["/a"]"#,
            &format!(r#"[{EMPTY_CACHE},{{"kind":"port","port":"onBootstrap","call":2,"answer":{{"$dr":"undefined"}}}}]"#),
            r#"[{"timer":1,"index":0},{"slot":"returns","path":[],"name":"ChildStoreManager#1.ensureChild#2"}]"#,
            "",
        ),
        plain_step(6, "call", "ChildStoreManager#1.historyBudget#3.snapshot", "[]", "[]", "[]", ""),
    ]
}

#[test]
fn a_class_export_is_constructed_its_methods_are_its_prototype_s_and_a_handed_out_method_s_injected_items_apply() {
    let mut requests = child_case();
    requests.push(r#"{"id":7,"op":"end","unit":1}"#.into());
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    for line in &lines[2..6] {
        assert_eq!(answer(line).get("halted"), Some(&Json::Null), "{line}");
    }
    let replayed = replayed_of(&lines[6]);
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    let made = text(steps[0].get("returns").unwrap());
    assert!(
        made.starts_with(r#"{"$dr":"class","name":"ChildStoreManager","value":{"children":{"$dr":"map","entries":[]}"#),
        "{made}"
    );
    assert!(
        made.contains(r#""sizes":{"$dr":"weak","type":"WeakMap"}"#),
        "a weak collection is written by its type: {made}"
    );
    assert!(made.contains(r#""isProtected":{"$dr":"function","name":"isProtected"}"#), "{made}");
    // configure's callback is the port onBootstrap (a member of a handed-out method's argument); the store's timer is set.
    let kinds: Vec<String> = effects_in(&replayed, 2)
        .iter()
        .map(|effect| {
            format!(
                "{} {}",
                effect.text("kind").unwrap(),
                effect.text("port").or_else(|| effect.text("source")).unwrap_or_default()
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "port module:p#readDirCache",
            "timer.set ",
            "clock Date.now",
            "clock Date.now",
            "port onBootstrap"
        ]
    );
    assert_eq!(text(&effects_in(&replayed, 2)[1]), r#"{"kind":"timer.set","id":1,"delay":500,"repeat":false}"#);
    assert_eq!(text(steps[2].get("returns").unwrap()), r#"{"$dr":"function","name":"useBoundStore"}"#);
    assert_eq!(
        text(steps[3].get("returns").unwrap()),
        r#"{"estimatedBytes":0,"maxBytes":134217728,"overBudgetBytes":0}"#
    );
    assert_eq!(text(replayed.get("pending").unwrap()), r#"[{"timer":1,"delay":500,"repeat":false,"group":3}]"#);
    // A descriptor whose injected items disagree with the port's (a member left out) is refused at open.
    let without_member = CHILD_INJECTED.replacen(r#""member":"configure","#, "", 1);
    let refused = answer(&run(&[&open_child(&without_member)])[0]);
    assert!(refused.text("error").unwrap().contains("port map and the port disagree"));
}

#[test]
fn a_timer_fires_as_an_input_once_and_the_pending_list_is_taken_at_the_end_or_at_the_first_late_input() {
    let fire =
        |id: u32, timer: u32| format!(r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"timer","id":{timer},"now":1}},"env":[],"bind":[]}}}}"#);
    let mut requests = child_case();
    requests.extend([fire(7, 1), fire(8, 1)]);
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(answer(&lines[6]).get("halted"), Some(&Json::Null), "{}", lines[6]);
    let halted = answer(&lines[7]).get("halted").cloned().unwrap();
    assert_eq!(halted.text("check").as_deref(), Some("fired-unknown-timer"));
    // The flush the firing ran cleared its own (fired) timer, as engine-ts.mjs clears a known handle: so "cleared".
    assert!(halted.text("detail").unwrap().contains("cleared it"));
    // The firing ran the budget's flush (which clears its own, fired, timer); nothing is pending after it.
    let mut requests = child_case();
    requests.extend([fire(7, 1), r#"{"id":8,"op":"end","unit":1}"#.into()]);
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    let replayed = replayed_of(&lines[7]);
    assert_eq!(text(&Json::Array(effects_in(&replayed, 4))), r#"[{"kind":"timer.clear","id":1}]"#);
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    assert_eq!(text(steps[4].get("input").unwrap()), r#"{"kind":"timer","now":1,"id":1}"#);
    assert_eq!(steps[4].get("returnedAt"), Some(&Json::Number(1.0)));
    assert_eq!(text(replayed.get("pending").unwrap()), "[]");
    // A timer no bind named, and one the case cleared, are no timer to fire.
    let mut requests = child_case();
    requests.push(fire(7, 2));
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    assert!(
        answer(&lines[6])
            .get("halted")
            .and_then(|halt| halt.text("detail"))
            .unwrap()
            .contains("never set it")
    );
    let flush = plain_step(7, "call", "ChildStoreManager#1.historyBudget#3.flush", "[]", "[]", "[]", "");
    let mut requests = child_case();
    requests.extend([flush.clone(), fire(8, 1)]);
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    assert!(
        answer(&lines[7])
            .get("halted")
            .and_then(|halt| halt.text("detail"))
            .unwrap()
            .contains("cleared it")
    );
    // An input after the test ended finds the pending list where the test left it: the late flush clears the timer,
    // but the timer was pending when the test ended.
    let late = plain_step(7, "call", "ChildStoreManager#1.historyBudget#3.flush", "[]", "[]", "[]", "").replace(r#""bind":[]"#, r#""bind":[],"late":true"#);
    let mut requests = child_case();
    requests.extend([late, r#"{"id":8,"op":"end","unit":1}"#.into()]);
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    let replayed = replayed_of(&lines[7]);
    assert_eq!(text(replayed.get("pending").unwrap()), r#"[{"timer":1,"delay":500,"repeat":false,"group":3}]"#);
}

#[test]
fn a_timer_whose_bind_gives_the_recorded_handle_hands_that_value_back_and_a_clear_of_it_names_the_timer() {
    // Package C33: the test's own setTimeout answered the number 41 when the recording was made, so the bind of the
    // group's first timer set carries it; the set hands it back (the budget keeps it), the effect shows it, and the
    // budget's flush clears that number, which names timer 1.
    let mut requests = child_case();
    requests[4] = requests[4].replacen(r#"{"timer":1,"index":0}"#, r#"{"timer":1,"index":0,"handle":41}"#, 1);
    requests.extend([
        plain_step(7, "call", "ChildStoreManager#1.historyBudget#3.flush", "[]", "[]", "[]", ""),
        r#"{"id":8,"op":"end","unit":1}"#.into(),
    ]);
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    let replayed = replayed_of(&lines[7]);
    assert_eq!(
        text(&effects_in(&replayed, 2)[1]),
        r#"{"kind":"timer.set","id":1,"delay":500,"repeat":false,"handle":41}"#
    );
    assert_eq!(text(&Json::Array(effects_in(&replayed, 4))), r#"[{"kind":"timer.clear","id":1}]"#);
    assert_eq!(text(replayed.get("pending").unwrap()), "[]");
}

// ------------------------------------------------------------------ package C6: the async half

const CREATION_INJECTED: &str = r#"[{"entry":"runSessionCreation","arg":0,"name":"dispatch"},{"entry":"runSessionCreation","arg":1,"key":"onDispatch","name":"onDispatch"},{"entry":"runSessionCreation","arg":1,"key":"onLateSuccess","name":"onLateSuccess"},{"entry":"useSessionCreationStore.setState","arg":0,"name":"updater","onlyFunction":true,"seeds":true},{"entry":"useSessionCreationStore.subscribe","arg":0,"name":"subscriber","perStep":true,"onlyFunction":true},{"entry":"useSessionCreationStore.subscribe","arg":1,"name":"subscriber.listener","perStep":true,"onlyFunction":true}]"#;

fn open_creation() -> String {
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"session-creation","module":"/x/c.ts","state":null,"store":"useSessionCreationStore","moduleState":{{"bindings":["runtimePrincipal","recentTimings"]}},"entries":[],"injected":{CREATION_INJECTED},"injectedNames":[],"wrapAnswers":[],"ports":[{{"export":"getSafeStorage","name":"module:s#getSafeStorage"}},{{"export":"getStoragePrincipal","name":"module:s#getStoragePrincipal"}}],"unordered":[]}},"plants":[]}}"#
    )
}

/// `runSessionCreation(dispatch, options)` with its dispatch answered by a pending promise (port call 1).
fn creation_run(id: u32, options: &str, hold: bool) -> String {
    let hold = if hold { r#","hold":true"# } else { "" };
    format!(
        r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"runSessionCreation","args":[{{"$dr":"function","name":""}},{options}],"now":1000}},"env":[{{"kind":"clock","source":"Date.now","value":1000}},{{"kind":"port","port":"dispatch","call":1,"answer":{{"$dr":"promise"}}}}],"bind":[]{hold}}}}}"#
    )
}

fn settle(id: u32, call: u32, outcome: &str, value: &str, immediate: Option<u32>, extra: &str) -> String {
    let immediate = immediate.map(|count| format!(r#","immediate":{count}"#)).unwrap_or_default();
    format!(
        r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"settle","port":"dispatch","call":{call},"outcome":"{outcome}","value":{value},"now":1000{immediate}}},"env":[],"bind":[]{extra}}}}}"#
    )
}

#[test]
fn a_promise_answer_waits_for_its_settle_which_opens_at_the_promise_s_first_reaction_and_the_async_entry_settles_in_its_step() {
    let lines = run(&[
        &open_creation(),
        r#"{"id":2,"op":"case","unit":1}"#,
        &creation_run(3, r#"{"deadlineAt":2000}"#, false),
        &settle(4, 1, "fulfilled", r#""ses""#, None, ""),
        r#"{"id":5,"op":"end","unit":1}"#,
    ]);
    assert_eq!(answer(&lines[2]).get("halted"), Some(&Json::Null), "{}", lines[2]);
    assert_eq!(answer(&lines[3]).get("halted"), Some(&Json::Null), "{}", lines[3]);
    let replayed = replayed_of(&lines[4]);
    assert_eq!(
        text(&Json::Array(effects_in(&replayed, 0))),
        r#"[{"kind":"clock","source":"Date.now","value":1000},{"kind":"timer.set","id":1,"delay":1000,"repeat":false},{"kind":"port","port":"dispatch","call":1,"args":[{"$dr":"abortsignal","aborted":false,"reason":{"$dr":"undefined"}}],"answer":{"$dr":"promise"}}]"#
    );
    // The settle is a group of its own; it opened where its promise's first reaction ran (before the module's
    // continuation cleared the deadline timer and the entry's promise settled).
    assert_eq!(
        text(&Json::Array(effects_in(&replayed, 1))),
        r#"[{"kind":"timer.clear","id":1},{"kind":"settled","step":1,"outcome":"fulfilled","value":"ses"}]"#
    );
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    assert_eq!(text(steps[0].get("returns").unwrap()), r#"{"$dr":"promise"}"#);
    assert_eq!(
        text(steps[1].get("input").unwrap()),
        r#"{"kind":"settle","now":1000,"port":"dispatch","call":1,"outcome":"fulfilled","value":"ses"}"#
    );
    assert_eq!(
        (steps[1].get("group"), steps[1].get("openedAt"), steps[1].get("returnedAt")),
        (Some(&Json::Number(2.0)), Some(&Json::Number(0.0)), None)
    );
}

#[test]
fn an_immediate_answer_is_given_by_its_call_in_its_group_after_its_generations_and_one_whose_call_never_comes_stays_undelivered() {
    for generations in [0, 3] {
        let lines = run(&[
            &open_creation(),
            r#"{"id":2,"op":"case","unit":1}"#,
            &creation_run(3, r#"{"deadlineAt":2000}"#, true),
            &settle(
                4,
                1,
                "rejected",
                r#"{"$dr":"id","n":1,"value":{"code":"identity_unavailable","retryable":false}}"#,
                Some(generations),
                "",
            ),
            r#"{"id":5,"op":"end","unit":1}"#,
        ]);
        let replayed = replayed_of(&lines[4]);
        assert_eq!(
            replayed.get("groups").and_then(Json::as_array).map(<[Json]>::len),
            Some(1),
            "one group: {generations}"
        );
        let effects = effects_in(&replayed, 0);
        assert_eq!(effects.len(), 5);
        // The rejection the settle gave is the one the entry rejects with (a confirmed failure): one object, numbered
        // alike in the settle's value and in the settled effect.
        assert_eq!(text(&effects[3]), r#"{"kind":"timer.clear","id":1}"#);
        let settled = effects[4].get("value").unwrap();
        assert_eq!(settled.get("$dr"), Some(&Json::str("id")));
        let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
        let given = steps[1].get("input").unwrap().get("value").unwrap();
        assert_eq!((given.get("$dr"), given.get("n")), (Some(&Json::str("id")), settled.get("n")));
        assert_eq!(text(settled.get("value").unwrap()), r#"{"code":"identity_unavailable","retryable":false}"#);
        assert_eq!(
            (steps[1].get("group"), steps[1].get("openedAt")),
            (Some(&Json::Number(1.0)), Some(&Json::Number(3.0)))
        );
    }
    // An immediate answer of a call no member makes is never delivered: no value, never opened.
    let lines = run(&[
        &open_creation(),
        r#"{"id":2,"op":"case","unit":1}"#,
        r#"{"id":3,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"isSafeCreationRestart","args":[null],"now":1000},"env":[],"bind":[],"hold":true}}"#,
        &settle(4, 9, "fulfilled", "1", Some(0), ""),
        r#"{"id":5,"op":"end","unit":1}"#,
    ]);
    let replayed = replayed_of(&lines[4]);
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    assert_eq!(answer(&lines[3]).get("halted"), Some(&Json::Null));
    assert_eq!((steps[1].get("openedAt"), steps[1].get("input").unwrap().get("value")), (None, None));
}

#[test]
fn an_abort_signal_and_its_dom_exception_reason_keep_their_identity_through_the_entry_s_error() {
    let options = r#"{"signal":{"$dr":"abortsignal","aborted":true,"reason":{"$dr":"id","n":1,"value":{"$dr":"class","name":"DOMException","error":{"name":"AbortError","message":"m","code":20},"value":{}}}}}"#;
    let run_now = creation_run(3, options, false).replace(
        r#"{"kind":"port","port":"dispatch","call":1,"answer":{"$dr":"promise"}}"#,
        r#"{"kind":"clock","source":"Date.now","value":1000}"#,
    );
    let lines = run(&[
        &open_creation(),
        r#"{"id":2,"op":"case","unit":1}"#,
        &run_now,
        r#"{"id":4,"op":"end","unit":1}"#,
    ]);
    let replayed = replayed_of(&lines[3]);
    let effects = effects_in(&replayed, 0);
    assert_eq!(
        text(&effects[3]),
        r#"{"kind":"timer.clear","id":1}"#,
        "the caller's aborted signal stops it before dispatch"
    );
    let error = effects[4].get("value").unwrap();
    assert_eq!(
        text(error.get("value").unwrap()),
        r#"{"code":"session_create_not_dispatched","retryable":false}"#
    );
    // The cause is the reason the caller's signal carried: the same object as in the arguments (one number).
    let cause = error.get("cause").unwrap();
    assert_eq!(
        text(cause.get("value").unwrap()),
        r#"{"$dr":"class","name":"DOMException","error":{"name":"AbortError","message":"m","code":20},"value":{}}"#
    );
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    // The options are in the arguments and in the arguments after the call: an id node; so is the signal.
    let unwrap = |node: &Json| {
        if node.get("$dr") == Some(&Json::str("id")) {
            node.get("value").cloned().unwrap()
        } else {
            node.clone()
        }
    };
    let options = unwrap(&steps[0].get("input").unwrap().get("args").and_then(Json::as_array).unwrap()[1]);
    let reason = unwrap(options.get("signal").unwrap()).get("reason").cloned().unwrap();
    assert_eq!((reason.get("$dr"), reason.get("n")), (Some(&Json::str("id")), cause.get("n")));
}

fn open_guard(wrap: &str) -> String {
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"abort-guard","module":"/x/a.ts","state":null,"moduleState":{{"bindings":["records","abortExecutor"]}},"entries":[],"injected":[{{"entry":"setAbortGuardExecutor","arg":0,"name":"abortExecutor"}}],"injectedNames":[],"wrapAnswers":{wrap},"ports":[],"unordered":[]}},"plants":[]}}"#
    )
}

/// A seeded guard with an executor, a retry status that schedules the re-abort, and the timer firing (held) with
/// the executor's promise answer settled at once.
fn guard_case(wrap: &str, after: &[&str]) -> Vec<String> {
    let mut requests = vec![
        open_guard(wrap),
        r#"{"id":2,"op":"case","unit":1}"#.to_owned(),
        r#"{"id":3,"op":"seed","unit":1,"state":{"module":{"records":{"$dr":"map","entries":[["s",{"directory":"/d","expiresAt":5000,"reabortCount":0,"lastReabortAt":0}]]},"abortExecutor":{"$dr":"function","name":"","port":"abortExecutor"}}}}"#.to_owned(),
        r#"{"id":4,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"filterSessionStatusThroughAbortGuard","args":["s",{"type":"retry","attempt":1,"next":10},1000],"now":1000},"env":[],"bind":[{"timer":1,"index":0}]}}"#.to_owned(),
        r#"{"id":5,"op":"step","unit":1,"step":{"input":{"kind":"timer","id":1,"now":1000},"env":[{"kind":"port","port":"abortExecutor","call":1,"answer":{"$dr":"promise"}}],"bind":[],"hold":true}}"#.to_owned(),
    ];
    requests.extend(after.iter().map(|line| (*line).to_owned()));
    requests
}

#[test]
fn a_family_without_a_store_is_seeded_from_its_module_state_and_its_seeded_executor_is_a_port_answered_by_a_promise() {
    let settle_now = r#"{"id":6,"op":"step","unit":1,"step":{"input":{"kind":"settle","port":"abortExecutor","call":1,"outcome":"rejected","value":"no","immediate":0,"now":1000},"env":[],"bind":[]}}"#;
    let requests = guard_case("[]", &[settle_now, r#"{"id":7,"op":"end","unit":1}"#]);
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(answer(&lines[2]).get("seeded"), Some(&Json::Bool(true)), "{}", lines[2]);
    assert_eq!(answer(&lines[5]).get("halted"), Some(&Json::Null), "{}", lines[5]);
    let replayed = replayed_of(&lines[6]);
    let entry = replayed.get("entry").unwrap();
    assert!(
        entry.get("module").is_some() && entry.get("store").is_none(),
        "no store member: {}",
        text(entry)
    );
    assert_eq!(
        text(&Json::Array(effects_in(&replayed, 0))),
        r#"[{"kind":"timer.set","id":1,"delay":0,"repeat":false}]"#
    );
    // The executor's rejection is caught by the module: no unhandled rejection, nothing outside.
    assert_eq!(
        text(&Json::Array(effects_in(&replayed, 1))),
        r#"[{"kind":"port","port":"abortExecutor","call":1,"args":["s","/d"],"answer":{"$dr":"promise"}}]"#
    );
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    assert_eq!(
        (steps[2].get("group"), steps[2].get("openedAt")),
        (Some(&Json::Number(2.0)), Some(&Json::Number(1.0)))
    );
    assert_eq!(text(replayed.get("outside").unwrap()), "[]");
}

#[test]
fn what_the_async_half_cannot_place_halts_the_case_unplaced() {
    // A promise answer of a port that wraps its answers (refused until package C8, placed since).
    let requests = guard_case(r#"["abortExecutor"]"#, &[]);
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    let halted = answer(&lines[4]).get("halted").cloned();
    assert!(halted.is_none() || halted == Some(Json::Null), "held");
    let settle_now = r#"{"id":6,"op":"step","unit":1,"step":{"input":{"kind":"settle","port":"abortExecutor","call":1,"outcome":"fulfilled","value":1,"immediate":0,"now":1000},"env":[],"bind":[]}}"#;
    let requests = guard_case(r#"["abortExecutor"]"#, &[settle_now]);
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    // Package C8 places it: the module holds the port's promise a microtask later, and the case runs on.
    assert_eq!(answer(&lines[5]).get("halted"), Some(&Json::Null), "{}", lines[5]);
    // A call that came together with one that opened in a job (the settle opens in its promise's reaction): a settle
    // there is delivered since package C9, any other input since package C13 (inside that job; the ordering is
    // `an_input_that_came_together_with_one_that_opened_in_a_job_runs_inside_that_job`).
    let held_settle = r#"{"id":6,"op":"step","unit":1,"step":{"input":{"kind":"settle","port":"abortExecutor","call":1,"outcome":"fulfilled","value":1,"immediate":0,"now":1000},"env":[],"bind":[],"hold":true}}"#;
    let together = r#"{"id":7,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"clearAbortGuard","args":["s"],"now":1000,"together":true},"env":[],"bind":[]}}"#;
    let requests = guard_case("[]", &[held_settle, together]);
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(answer(&lines[6]).get("halted"), Some(&Json::Null), "{}", lines[6]);
}

/// A held entry whose promise settles in its own jobs, then the next input of the delivery (not together).
fn creation_then_set_state() -> Vec<String> {
    let options = r#"{"signal":{"$dr":"abortsignal","aborted":true,"reason":"stop"}}"#;
    let first = creation_run(3, options, true).replace(
        r#"{"kind":"port","port":"dispatch","call":1,"answer":{"$dr":"promise"}}"#,
        r#"{"kind":"clock","source":"Date.now","value":1000}"#,
    );
    vec![
        open_creation(),
        r#"{"id":2,"op":"case","unit":1}"#.to_owned(),
        first,
        r#"{"id":4,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"useSessionCreationStore.setState","args":[{"attempts":{}}],"now":1000},"env":[],"bind":[]}}"#.to_owned(),
        r#"{"id":5,"op":"end","unit":1}"#.to_owned(),
    ]
}

#[test]
fn the_next_member_of_a_delivery_comes_once_the_jobs_of_the_one_before_it_ran_out() {
    let requests = creation_then_set_state();
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    let replayed = replayed_of(&lines[4]);
    let kinds = |group: usize| {
        effects_in(&replayed, group)
            .iter()
            .map(|effect| effect.text("kind").unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(kinds(0), ["clock", "clock", "timer.set", "timer.clear", "settled"]);
    assert_eq!(kinds(1), ["notify"]);
}

#[test]
fn a_rejection_nothing_handles_once_the_jobs_ran_out_halts_the_case_unplaced() {
    // The deadline aborts the attempt (its request abandoned); the late success then reaches `onLateSuccess`, whose
    // throw rejects the promise `request.then(...)` made, which nothing handles.
    let options = r#"{"deadlineAt":1500,"onLateSuccess":{"$dr":"function","name":""}}"#;
    let start = creation_run(3, options, false).replace(r#""bind":[]"#, r#""bind":[{"timer":1,"index":0}]"#);
    let deadline = r#"{"id":4,"op":"step","unit":1,"step":{"input":{"kind":"timer","id":1,"now":1500},"env":[],"bind":[]}}"#;
    let late = settle(
        5,
        1,
        "fulfilled",
        r#""ses""#,
        None,
        "",
    )
    .replace(
        r#""env":[]"#,
        r#""env":[{"kind":"port","port":"onLateSuccess","call":2,"throws":{"$dr":"class","name":"Error","error":{"name":"Error","message":"boom"},"value":{}}}]"#,
    );
    let lines = run(&[&open_creation(), r#"{"id":2,"op":"case","unit":1}"#, &start, deadline, &late]);
    assert_eq!(answer(&lines[3]).get("halted"), Some(&Json::Null), "{}", lines[3]);
    let halt = answer(&lines[4]).get("halted").cloned().unwrap();
    assert_eq!(halt.text("check").as_deref(), Some("unplaced"), "{}", lines[4]);
    assert!(halt.text("detail").unwrap().contains("nothing handled"));
}

// ------------------------------------------------------------------ package C7: nested inputs, the race

const RECOVERY_INJECTED: &str = r#"[{"entry":"createClaudeCatalogRecovery","arg":0,"key":"hasClaudeModels","name":"hasClaudeModels"},{"entry":"createClaudeCatalogRecovery","arg":0,"key":"isConnected","name":"isConnected"},{"entry":"createClaudeCatalogRecovery","arg":0,"key":"reload","name":"reload"},{"entry":"createClaudeCatalogRecovery","arg":0,"key":"sleep","name":"sleep"}]"#;

fn open_recovery() -> String {
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"claude-catalog-recovery","module":"/x/r.ts","state":null,"entries":[],"injected":{RECOVERY_INJECTED},"injectedNames":[],"wrapAnswers":[],"ports":[],"unordered":[]}},"plants":[]}}"#
    )
}

/// `createClaudeCatalogRecovery(deps)` (delays `[10]`), its `{check}` bound by the name later steps call it by.
fn recovery_create(id: u32) -> String {
    format!(
        r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"createClaudeCatalogRecovery","args":[{{"hasClaudeModels":{{"$dr":"function","name":"hasClaudeModels"}},"isConnected":{{"$dr":"function","name":"isConnected"}},"reload":{{"$dr":"function","name":"reload"}},"sleep":{{"$dr":"function","name":"sleep"}},"delays":[10]}}],"now":1000}},"env":[],"bind":[{{"slot":"returns","path":[],"name":"createClaudeCatalogRecovery#1"}}],"hold":true}}}}"#
    )
}

fn port_item(port: &str, call: u32, answer: &str) -> String {
    format!(r#"{{"kind":"port","port":"{port}","call":{call},"answer":{answer}}}"#)
}

fn recovery_settle(id: u32, port: &str, call: u32, value: &str, immediate: u32, env: &[String], extra: &str) -> String {
    format!(
        r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"settle","port":"{port}","call":{call},"outcome":"fulfilled","value":{value},"immediate":{immediate},"now":1000}},"env":[{}],"bind":[]{extra}}}}}"#,
        env.join(",")
    )
}

/// The reload of a check calls `check` again from inside the `reload` port call (`during`); `nested` is that input.
fn recovery_case(nested: &str, nested_bind: &str, after: &str) -> Vec<String> {
    let promise = r#"{"$dr":"promise"}"#;
    let check = format!(
        r#"{{"id":3,"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"createClaudeCatalogRecovery#1.check","args":["/repo"],"now":1000,"together":true}},"env":[{},{}],"bind":[],"hold":true}}}}"#,
        port_item("hasClaudeModels", 1, "false"),
        port_item("isConnected", 2, promise)
    );
    let during = format!(
        r#","during":[{{"call":5,"step":{{"input":{{"kind":"call","entry":"{nested}","args":["/other"],"now":1000,"during":4,"duringCall":5}},"env":[],"bind":{nested_bind}}}}}],"hold":true"#
    );
    vec![
        open_recovery(),
        r#"{"id":2,"op":"case","unit":1}"#.to_owned(),
        recovery_create(2),
        check,
        recovery_settle(4, "isConnected", 2, "true", 0, &[port_item("sleep", 3, promise)], r#","hold":true"#),
        recovery_settle(
            5,
            "sleep",
            3,
            r#"{"$dr":"undefined"}"#,
            0,
            &[
                port_item("hasClaudeModels", 4, "false"),
                port_item("reload", 5, promise),
                port_item("hasClaudeModels", 6, "false"),
                port_item("isConnected", 7, promise),
            ],
            &during,
        ),
        recovery_settle(6, "reload", 5, r#"{"$dr":"undefined"}"#, 1, &[port_item("hasClaudeModels", 8, "true")], ""),
        after.to_owned(),
        r#"{"id":8,"op":"end","unit":1}"#.to_owned(),
    ]
}

#[test]
fn an_input_nested_in_a_port_call_is_delivered_inside_it_as_a_step_numbered_after_its_own_in_the_same_group() {
    let lines = recovery_case("createClaudeCatalogRecovery#1.check", "[]", r#"{"id":7,"op":"hello","protocol":6}"#);
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let lines = run(&lines);
    for line in &lines[2..7] {
        assert_eq!(answer(line).get("halted"), Some(&Json::Null), "{line}");
    }
    let replayed = replayed_of(&lines[8]);
    assert_eq!(replayed.get("groups").and_then(Json::as_array).map(<[Json]>::len), Some(1));
    let kinds: Vec<String> = effects_in(&replayed, 0)
        .iter()
        .map(|effect| match effect.text("kind").as_deref() {
            Some("port") => format!("{}#{}", effect.text("port").unwrap(), effect.get("call").and_then(Json::as_f64).unwrap()),
            Some("settled") => format!("settled:{}", effect.get("step").and_then(Json::as_f64).unwrap()),
            other => other.unwrap_or_default().to_owned(),
        })
        .collect();
    // The nested check ('/other', not active) makes its own port calls inside the reload call, before it answers; the
    // outer check goes on once the reload's answer settles a generation later, and its promise settles last.
    assert_eq!(
        kinds,
        [
            "hasClaudeModels#1",
            "isConnected#2",
            "sleep#3",
            "hasClaudeModels#4",
            "reload#5",
            "hasClaudeModels#6",
            "isConnected#7",
            "hasClaudeModels#8",
            "settled:2"
        ]
    );
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    let shape: Vec<String> = steps
        .iter()
        .map(|step| {
            format!(
                "{}:{}:{}:{}:{}",
                step.get("n").and_then(Json::as_f64).unwrap(),
                step.get("input").unwrap().text("kind").unwrap(),
                step.get("group").and_then(Json::as_f64).unwrap(),
                step.get("openedAt").and_then(Json::as_f64).unwrap_or(-1.0),
                step.get("returnedAt").and_then(Json::as_f64).unwrap_or(-1.0)
            )
        })
        .collect();
    // Step 5 is the nested input: kept the number after step 4 (the settle whose continuation made the reload call),
    // opened inside the call (after the reload effect) and returned after its own two port calls; the last settle
    // is step 6.
    assert_eq!(
        shape,
        [
            "1:call:1:0:0",
            "2:call:1:0:2",
            "3:settle:1:2:-1",
            "4:settle:1:3:-1",
            "5:call:1:5:7",
            "6:settle:1:7:-1"
        ]
    );
    assert_eq!(text(steps[4].get("returns").unwrap()), r#"{"$dr":"promise"}"#);
    assert_eq!(text(steps[4].get("after").unwrap()), r#"["/other"]"#);
}

#[test]
fn a_nested_input_s_binds_of_effect_slots_name_the_group_s_effects() {
    // The nested check's first port call (the group's effect 5) has its argument list bound to the case's object 9;
    // a later check is handed that very list, so both are one object in the end's identity scope.
    let later = r#"{"id":7,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"createClaudeCatalogRecovery#1.check","args":[{"$dr":"id","n":9,"value":["/other"]}],"now":1000},"env":[{"kind":"port","port":"hasClaudeModels","call":9,"answer":true}],"bind":[]}}"#;
    let lines = recovery_case("createClaudeCatalogRecovery#1.check", r#"[{"slot":"effects.5.args","path":[],"n":9}]"#, later);
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let lines = run(&lines);
    assert_eq!(answer(&lines[7]).get("halted"), Some(&Json::Null), "{}", lines[7]);
    let replayed = replayed_of(&lines[8]);
    let nested_args = effects_in(&replayed, 0)[5].get("args").cloned().unwrap();
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    let later_args = steps[6].get("input").unwrap().get("args").cloned().unwrap();
    let later_list = later_args.as_array().unwrap()[0].clone();
    assert_eq!(nested_args.get("$dr"), Some(&Json::str("id")), "{}", text(&nested_args));
    assert_eq!(later_list.get("$dr"), Some(&Json::str("id")), "{}", text(&later_args));
    assert_eq!(nested_args.get("n"), later_list.get("n"));
}

#[test]
fn a_nested_input_that_needs_the_unit_halts_the_case_unplaced() {
    let lines = recovery_case("createClaudeCatalogRecovery", "[]", r#"{"id":7,"op":"hello","protocol":6}"#);
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let lines = run(&lines);
    let replayed = replayed_of(&lines[8]);
    let halt = replayed.get("halt").unwrap();
    assert_eq!(halt.text("check").as_deref(), Some("unplaced"), "{}", text(halt));
    assert!(halt.text("detail").unwrap().contains("needs the unit"), "{}", text(halt));
    assert_eq!(halt.get("step"), Some(&Json::Number(5.0)));
}

const REQUEST_INJECTED: &str = r#"[{"entry":"directoryBootstrapRequest","arg":1,"name":"request"}]"#;

fn open_request() -> String {
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"directory-bootstrap-request","module":"/x/d.ts","state":null,"entries":[],"injected":{REQUEST_INJECTED},"injectedNames":[],"wrapAnswers":[],"ports":[],"unordered":[]}},"plants":[]}}"#
    )
}

#[test]
fn a_raced_request_settles_through_its_retry_and_its_deadline_aborts_the_race() {
    let clock = |value: u32| format!(r#"{{"kind":"clock","source":"performance.now","value":{value}}}"#);
    let call = |id: u32, name: &str, options: &str, env: &str, extra: &str| {
        format!(
            r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"directoryBootstrapRequest","args":["{name}",{{"$dr":"function","name":""}}{options}],"now":1000{extra}}},"env":[{env}],"bind":[{{"timer":1,"index":0}}]}}}}"#
        )
    };
    let promise = r#"{"$dr":"promise"}"#;
    // A request whose transport answers a transient failure, then (after the 500 ms backoff) a value.
    let lines = run(&[
        &open_request(),
        r#"{"id":2,"op":"case","unit":1}"#,
        &call(3, "config", "", &format!("{},{}", clock(5), port_item("request", 1, promise)), ""),
        r#"{"id":4,"op":"step","unit":1,"step":{"input":{"kind":"settle","port":"request","call":1,"outcome":"rejected","value":{"$dr":"class","name":"Error","error":{"name":"Error","message":"unavailable"},"value":{"status":503}},"now":1000},"env":[],"bind":[{"timer":2,"index":0}]}}"#,
        r#"{"id":5,"op":"step","unit":1,"step":{"input":{"kind":"timer","id":2,"now":1500},"env":[{"kind":"port","port":"request","call":2,"answer":{"$dr":"promise"}}],"bind":[]}}"#,
        r#"{"id":6,"op":"step","unit":1,"step":{"input":{"kind":"settle","port":"request","call":2,"outcome":"fulfilled","value":"ready","now":1500},"env":[{"kind":"clock","source":"performance.now","value":9}],"bind":[]}}"#,
        r#"{"id":7,"op":"end","unit":1}"#,
    ]);
    let replayed = replayed_of(&lines[6]);
    let groups: Vec<String> = (0..4).map(|group| text(&Json::Array(effects_in(&replayed, group)))).collect();
    // The request's signal is one object in both attempts (numbered in the end's identity scope).
    assert_eq!(
        groups[0],
        r#"[{"kind":"clock","source":"performance.now","value":5},{"kind":"timer.set","id":1,"delay":30000,"repeat":false},{"kind":"port","port":"request","call":1,"args":[{"$dr":"id","n":2,"value":{"$dr":"abortsignal","aborted":false,"reason":{"$dr":"undefined"}}}],"answer":{"$dr":"promise"}}]"#
    );
    assert_eq!(groups[1], r#"[{"kind":"timer.set","id":2,"delay":500,"repeat":false}]"#);
    assert_eq!(
        groups[2],
        r#"[{"kind":"port","port":"request","call":2,"args":[{"$dr":"id","n":2,"value":{"$dr":"abortsignal","aborted":false,"reason":{"$dr":"undefined"}}}],"answer":{"$dr":"promise"}}]"#
    );
    assert_eq!(
        groups[3],
        r#"[{"kind":"timer.clear","id":1},{"kind":"clock","source":"performance.now","value":9},{"kind":"settled","step":1,"outcome":"fulfilled","value":"ready"}]"#
    );
    // A hung transport: the deadline timer aborts the controller, the abort's promise wins the race and the entry
    // rejects with the module's own error.
    let lines = run(&[
        &open_request(),
        r#"{"id":2,"op":"case","unit":1}"#,
        &call(
            3,
            "sessions",
            r#",{"timeoutMs":10}"#,
            &format!("{},{}", clock(5), port_item("request", 1, promise)),
            "",
        ),
        r#"{"id":4,"op":"step","unit":1,"step":{"input":{"kind":"timer","id":1,"now":1010},"env":[],"bind":[]}}"#,
        r#"{"id":5,"op":"end","unit":1}"#,
    ]);
    let replayed = replayed_of(&lines[4]);
    assert_eq!(
        text(&Json::Array(effects_in(&replayed, 1))),
        r#"[{"kind":"timer.clear","id":1},{"kind":"clock","source":"performance.now","value":1010},{"kind":"settled","step":1,"outcome":"rejected","value":{"$dr":"class","name":"Error","error":{"name":"Error","message":"Preparing directory: sessions timed out. Retry to reconnect."},"value":{}}}]"#
    );
    assert_eq!(replayed.get("halt"), Some(&Json::Null));
}

// ------------------------------------------------------------------ event-pipeline (package C8)

const CLIENT: &str = "module:packages/ui/src/lib/opencode/client.ts#opencodeClient";
const RETENTION: &str = "module:packages/ui/src/lib/sessionRetention.ts";
const STREAM_DEBUG: &str = "module:packages/ui/src/stores/utils/streamDebug.ts";

/// The event pipeline's descriptor as replay.mjs familyDescriptor makes it (module paths aside), with `load`.
fn open_pipeline(load: &str) -> String {
    let keys = [
        "sdk",
        "onEvent",
        "onBatch",
        "onReconnect",
        "onSubscriptionReady",
        "onDisconnect",
        "onTransportSwitch",
        "onReplayGap",
        "onManagedOrchestrationEvent",
        "onUserNotificationEvent",
        "onIntegrationEvent",
        "onProviderCatalogEvent",
        "routeDirectory",
    ];
    let injected: Vec<String> = keys
        .iter()
        .map(|key| format!(r#"{{"entry":"createEventPipeline","arg":0,"key":"{key}","name":"{key}"}}"#))
        .collect();
    let ports = [
        ("lib/opencode/client.ts", "opencodeClient"),
        ("lib/sessionRetention.ts", "retentionClientID"),
        ("lib/sessionRetention.ts", "retentionConnectionChanged"),
        ("lib/sessionEvents.ts", "sessionEvents"),
        ("stores/usePrimaryRecoveryStore.ts", "usePrimaryRecoveryStore"),
        ("stores/utils/streamDebug.ts", "postRendererTurnTimingMark"),
        ("stores/utils/streamDebug.ts", "responsivenessPerfCount"),
        ("stores/utils/streamDebug.ts", "responsivenessPerfObserve"),
        ("sync/debug.ts", "syncDebug"),
    ];
    let ports: Vec<String> = ports
        .iter()
        .map(|(file, export)| format!(r#"{{"module":"/x/{file}","export":"{export}","name":"module:packages/ui/src/{file}#{export}"}}"#))
        .collect();
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"event-pipeline","module":"/x/event-pipeline.ts","state":null,"entries":[],"injected":[{}],"injectedNames":[],"wrapAnswers":["sdk","fetch"],"ports":[{}],"unordered":[]}},"plants":[]{load}}}"#,
        injected.join(","),
        ports.join(",")
    )
}

const PORT_DATA: &str = r#","load":{"portData":{"module:packages/ui/src/lib/sessionRetention.ts#retentionClientID":"cid"}}"#;

fn pipeline_step(id: u32, input: &str, env: &str, extra: &str) -> String {
    // `extra` may give the step's own bind list (`,"bind":[...]`), else the step binds nothing.
    let bind = if extra.starts_with(r#","bind":"#) { "" } else { r#","bind":[]"# };
    format!(r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{input},"env":[{env}]{bind}{extra}}}}}"#)
}

fn global(key: &str, value: &str) -> String {
    format!(r#"{{"kind":"read","port":"globalThis","key":"{key}","value":{value}}}"#)
}

fn clock_at(value: u32) -> String {
    format!(r#"{{"kind":"clock","source":"Date.now","value":{value}}}"#)
}

/// Two pipelines in one case (C8-probes/probe-requests.mjs `wrapped-order`): A over a WebSocket that a callback closes
/// before ready, B over the SDK's stream whose `next()` answer (a wrapped answer) settles together with that callback.
fn wrapped_order() -> Vec<String> {
    let undef = r#"{"$dr":"undefined"}"#;
    let ws = r#"{"$dr":"id","n":12,"value":{"$dr":"function","name":"WebSocket","port":"WebSocket"}}"#;
    let stream = r#"{"$dr":"id","n":30,"value":{"$dr":"port","name":"sdk.global.event#5.stream"}}"#;
    let sdk = r#"{"global":{"event":{"$dr":"function","name":"event"}}}"#;
    let create = |id: u32, transport: &str, env: &str, name: &str, extra: &str| {
        pipeline_step(
            id,
            &format!(
                r#"{{"kind":"call","entry":"createEventPipeline","args":[{{"sdk":{sdk},"onEvent":{{"$dr":"function","name":"onEvent"}},"transport":"{transport}"}}],"now":1000}}"#
            ),
            env,
            &format!(r#","bind":[{{"slot":"returns","path":[],"name":"{name}"}}{extra}]"#),
        )
    };
    let a_env = [
        port_item(
            &format!("{CLIENT}.registerInputSubscriptionGate"),
            1,
            r#"{"$dr":"function","name":"","port":"gateA"}"#,
        ),
        clock_at(1000),
        clock_at(1000),
        global("WebSocket", ws),
        global("WebSocket", ws),
        port_item(&format!("{CLIENT}.getBaseUrl"), 2, r#""http://h/api""#),
        r#"{"kind":"new","port":"WebSocket","call":3,"answer":{"$dr":"port","name":"WebSocket#3"}}"#.to_owned(),
        global("document", undef),
        global("window", undef),
    ]
    .join(",");
    let b_env = [
        port_item(
            &format!("{CLIENT}.registerInputSubscriptionGate"),
            4,
            r#"{"$dr":"function","name":"","port":"gateB"}"#,
        ),
        clock_at(1000),
        clock_at(1000),
        global("WebSocket", ws),
        r#"{"kind":"read","port":"sdk","key":"global","value":{"$dr":"port","name":"sdk.global"}}"#.to_owned(),
        port_item("sdk.global.event", 5, r#"{"$dr":"promise"}"#),
        global("document", undef),
        global("window", undef),
    ]
    .join(",");
    let stream_env = [
        clock_at(1000),
        clock_at(1000),
        format!(r#"{{"kind":"read","port":"sdk.global.event#5","key":"stream","value":{stream}}}"#),
        port_item("sdk.global.event#5.stream.Symbol(Symbol.asyncIterator)", 6, stream),
        port_item("sdk.global.event#5.stream.next", 7, r#"{"$dr":"promise"}"#),
    ]
    .join(",");
    let together_env = [
        port_item(&format!("{STREAM_DEBUG}#responsivenessPerfCount"), 8, undef),
        global("window", undef),
        global("document", undef),
        global("navigator", undef),
        global("document", undef),
        port_item(&format!("{RETENTION}#retentionConnectionChanged"), 9, undef),
        global("window", undef),
        clock_at(1000),
        port_item(&format!("{STREAM_DEBUG}#responsivenessPerfCount"), 10, undef),
        port_item(&format!("{STREAM_DEBUG}#responsivenessPerfObserve"), 11, undef),
        clock_at(1000),
        clock_at(1000),
        clock_at(1010),
        clock_at(1010),
    ]
    .join(",");
    vec![
        open_pipeline(PORT_DATA),
        r#"{"id":2,"op":"case","unit":1}"#.to_owned(),
        create(3, "ws", &a_env, "createEventPipeline#1", r#",{"slot":"effects.11.value","path":[],"n":20}"#),
        create(4, "sse", &b_env, "createEventPipeline#2", ""),
        pipeline_step(
            5,
            r#"{"kind":"settle","port":"sdk.global.event","call":5,"outcome":"fulfilled","value":{"$dr":"port","name":"sdk.global.event#5"},"now":1000}"#,
            &stream_env,
            "",
        ),
        pipeline_step(
            6,
            r#"{"kind":"callback","target":{"$dr":"id","n":20,"value":{"$dr":"function","name":""}},"args":[{"code":1006}],"now":1000}"#,
            "",
            r#","hold":true"#,
        ),
        pipeline_step(
            7,
            r#"{"kind":"settle","port":"sdk.global.event#5.stream.next","call":7,"outcome":"fulfilled","value":{"value":{"payload":{"type":"t","properties":{}}},"done":false},"together":true,"now":1000}"#,
            &together_env,
            "",
        ),
        r#"{"id":8,"op":"end","unit":1}"#.to_owned(),
    ]
}

fn kinds(effects: &[Json]) -> Vec<String> {
    effects
        .iter()
        .map(|effect| {
            let name = effect.text("port").or_else(|| effect.text("source")).unwrap_or_default();
            let name = name.rsplit(['#', '.']).next().unwrap_or_default().to_owned();
            format!(
                "{}{}",
                effect.text("kind").unwrap_or_default(),
                if name.is_empty() { String::new() } else { format!(":{name}") }
            )
        })
        .collect()
}

#[test]
fn a_pipeline_reads_its_globals_constructs_its_socket_writes_its_handlers_and_reads_its_sdk_port_object() {
    let requests = wrapped_order();
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    let replayed = replayed_of(&lines[7]);
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[7]);
    // A: the globals are `read` effects of `globalThis` (one stub of WebSocket, by its id), the socket a `new` effect
    // answered by a port object, its four handlers `set` effects.
    let a = effects_in(&replayed, 0);
    assert_eq!(
        kinds(&a),
        [
            "port:registerInputSubscriptionGate",
            "clock:now",
            "clock:now",
            "read:globalThis",
            "read:globalThis",
            "port:getBaseUrl",
            "new:WebSocket",
            "timer.set",
            "set:3",
            "set:3",
            "set:3",
            "set:3",
            "read:globalThis",
            "read:globalThis"
        ]
    );
    assert_eq!(text(a[3].get("key").unwrap()), r#""WebSocket""#);
    assert_eq!(a[3].get("value").and_then(|value| value.get("$dr")), Some(&Json::str("id")), "{}", text(&a[3]));
    // The URL: the base the client gave, the client id the recording's module loaded with, the ws scheme.
    assert_eq!(text(a[6].get("args").unwrap()), r#"["ws://h/api/global/event/ws?clientID=cid&events=devryan"]"#);
    assert_eq!(text(a[11].get("key").unwrap()), r#""onclose""#);
    // B: the SDK handed in at its key is the port object `sdk` (a read of `sdk.global`), the arguments as the test
    // passed them keep the test's object; the stream's `Symbol.asyncIterator` is a port call.
    let b = effects_in(&replayed, 1);
    assert_eq!(text(b[4].get("value").unwrap()), r#"{"$dr":"port","name":"sdk.global"}"#);
    let headers = b[5].get("args").unwrap().as_array().unwrap()[0].get("headers").unwrap();
    assert_eq!(headers.text("X-DevRyan-Client-ID").as_deref(), Some("cid"));
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    let after = text(steps[1].get("after").unwrap());
    assert!(
        after.contains(r#"{"$dr":"function","name":"event"}"#) && !after.contains(r#""$dr":"port""#),
        "{after}"
    );
    assert_eq!(kinds(&effects_in(&replayed, 2))[4], "port:asyncIterator)");
}

#[test]
fn a_wrapped_answer_s_continuation_runs_one_job_after_its_port_s_promise_settles() {
    let requests = wrapped_order();
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    let replayed = replayed_of(&lines[7]);
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[7]);
    // The callback's own effects (the ready timer cleared, the handlers unset), then A's catch two jobs on (its
    // disconnect count, the retry delay's reads and timer), and only then B, whose `next()` answer reached the module
    // one job after the port's promise: B's settle opens there (after A's effects), and its body yields (`wait(0)`).
    let group = effects_in(&replayed, 3);
    assert_eq!(
        kinds(&group),
        [
            "timer.clear",
            "set:3",
            "set:3",
            "set:3",
            "set:3",
            "port:responsivenessPerfCount",
            "read:globalThis",
            "read:globalThis",
            "read:globalThis",
            "read:globalThis",
            "timer.set",
            "port:retentionConnectionChanged",
            "read:globalThis",
            "clock:now",
            "timer.clear",
            "timer.set",
            "port:responsivenessPerfCount",
            "port:responsivenessPerfObserve",
            "clock:now",
            "clock:now",
            "timer.set",
            "clock:now",
            "clock:now",
            "timer.set"
        ]
    );
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    assert_eq!(steps[4].get("openedAt"), Some(&Json::Number(11.0)), "{}", text(&steps[4]));
    assert_eq!(text(group[23].get("delay").unwrap()), "0");
}

#[test]
fn load_time_port_data_is_read_for_a_data_port_and_refused_for_any_other_name() {
    // Data for a name that is no port of the family: the open fails.
    let lines = run(&[&open_pipeline(r#","load":{"portData":{"module:x#other":"cid"}}"#)]);
    let refused = answer(&lines[0]);
    assert_eq!(refused.get("ok"), Some(&Json::Bool(false)));
    assert!(text(&refused).contains("no port of its Rust port"), "{}", lines[0]);
    // No data for the data port the module reads: the case halts `unplaced` where it is read (no draw of its own).
    let requests = wrapped_order();
    let mut requests: Vec<String> = requests;
    requests[0] = open_pipeline("");
    let lines = run(&requests.iter().map(String::as_str).collect::<Vec<_>>());
    let halt = replayed_of(&lines[7]).get("halt").cloned().unwrap();
    assert_eq!(halt.text("check").as_deref(), Some("unplaced"), "{}", text(&halt));
    assert!(halt.text("detail").unwrap().contains("retentionClientID"), "{}", text(&halt));
}

#[test]
fn a_symbol_member_the_group_does_not_call_is_undefined_and_a_port_function_s_member_port_is_called() {
    let undef = r#"{"$dr":"undefined"}"#;
    let sdk = r#"{"global":{"event":{"$dr":"function","name":"event"}}}"#;
    let create = pipeline_step(
        3,
        &format!(
            r#"{{"kind":"call","entry":"createEventPipeline","args":[{{"sdk":{sdk},"onEvent":{{"$dr":"function","name":"onEvent"}},"transport":"sse"}}],"now":1000}}"#
        ),
        &[
            port_item(
                &format!("{CLIENT}.registerInputSubscriptionGate"),
                1,
                r#"{"$dr":"function","name":"","port":"gate"}"#,
            ),
            clock_at(1000),
            clock_at(1000),
            global("WebSocket", undef),
            r#"{"kind":"read","port":"sdk","key":"global","value":{"$dr":"port","name":"sdk.global"}}"#.to_owned(),
            port_item("sdk.global.event", 2, r#"{"$dr":"promise"}"#),
            global("document", undef),
            global("window", undef),
        ]
        .join(","),
        r#","bind":[{"slot":"returns","path":[],"name":"createEventPipeline#1"}]"#,
    );
    // The stream holds no call of `Symbol.asyncIterator` (nor of `Symbol.iterator`): it is not async iterable, the
    // attempt rejects with the engine's TypeError and the loop goes on to its retry delay.
    let settle = pipeline_step(
        4,
        r#"{"kind":"settle","port":"sdk.global.event","call":2,"outcome":"fulfilled","value":{"$dr":"port","name":"sdk.global.event#2"},"now":1000}"#,
        &[
            clock_at(1000),
            clock_at(1000),
            r#"{"kind":"read","port":"sdk.global.event#2","key":"stream","value":{"$dr":"port","name":"st"}}"#.to_owned(),
            port_item(&format!("{STREAM_DEBUG}#responsivenessPerfCount"), 3, undef),
            global("window", undef),
            global("document", undef),
            global("navigator", undef),
            global("document", undef),
        ]
        .join(","),
        "",
    );
    // A primary recovery event: `usePrimaryRecoveryStore.getState()` is a member port of the port function, then
    // `accept` a member port of what it answered.
    let recovery = pipeline_step(
        5,
        r#"{"kind":"call","entry":"createEventPipeline#1.enqueueEvent","args":["/repo",{"type":"devryan:primary-recovery","properties":{"sessionID":"s1","recovery":{"step":1}}}],"now":1000}"#,
        &[
            port_item(&format!("{STREAM_DEBUG}#responsivenessPerfCount"), 4, undef),
            port_item(
                "module:packages/ui/src/stores/usePrimaryRecoveryStore.ts#usePrimaryRecoveryStore.getState",
                5,
                r#"{"$dr":"port","name":"recoveryState"}"#,
            ),
            port_item("recoveryState.accept", 6, undef),
        ]
        .join(","),
        "",
    );
    let lines = run(&[
        &open_pipeline(PORT_DATA),
        r#"{"id":2,"op":"case","unit":1}"#,
        &create,
        &settle,
        &recovery,
        r#"{"id":6,"op":"end","unit":1}"#,
    ]);
    let replayed = replayed_of(&lines[5]);
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[5]);
    let settled = effects_in(&replayed, 1);
    assert_eq!(
        kinds(&settled),
        [
            "clock:now",
            "clock:now",
            "timer.set",
            "read:2",
            "port:responsivenessPerfCount",
            "timer.clear",
            "read:globalThis",
            "read:globalThis",
            "read:globalThis",
            "read:globalThis",
            "timer.set"
        ]
    );
    let accepted = effects_in(&replayed, 2);
    assert_eq!(kinds(&accepted), ["port:responsivenessPerfCount", "port:getState", "port:accept"]);
    let accepted_args = text(accepted[2].get("args").unwrap());
    assert!(
        accepted_args.starts_with(r#"["s1",{"$dr":"id""#) && accepted_args.ends_with(r#""value":{"step":1}}]"#),
        "{accepted_args}"
    );
}

#[test]
fn a_callback_nested_in_a_port_call_runs_the_function_the_engine_handed_the_sdk_inside_that_call() {
    let undef = r#"{"$dr":"undefined"}"#;
    let sdk = r#"{"global":{"event":{"$dr":"function","name":"event"}}}"#;
    let create = pipeline_step(
        3,
        &format!(
            r#"{{"kind":"call","entry":"createEventPipeline","args":[{{"sdk":{sdk},"onEvent":{{"$dr":"function","name":"onEvent"}},"onReplayGap":{{"$dr":"function","name":"onReplayGap"}},"transport":"sse"}}],"now":1000}}"#
        ),
        &[
            port_item(
                &format!("{CLIENT}.registerInputSubscriptionGate"),
                1,
                r#"{"$dr":"function","name":"","port":"gate"}"#,
            ),
            clock_at(1000),
            clock_at(1000),
            global("WebSocket", undef),
            r#"{"kind":"read","port":"sdk","key":"global","value":{"$dr":"port","name":"sdk.global"}}"#.to_owned(),
            port_item("sdk.global.event", 2, r#"{"$dr":"promise"}"#),
            global("document", undef),
            global("window", undef),
        ]
        .join(","),
        r#","bind":[{"slot":"returns","path":[],"name":"createEventPipeline#1"},{"slot":"effects.5.args","path":[0,"onSseEvent"],"n":9}]"#,
    );
    let stream = r#"{"$dr":"id","n":15,"value":{"$dr":"port","name":"sdk.global.event#2.stream"}}"#;
    // The stream's `next()` calls the engine's `onSseEvent` with a replay gap before it answers (a generator).
    let nested = r#","during":[{"call":5,"step":{"input":{"kind":"callback","target":{"$dr":"id","n":9,"value":{"$dr":"function","name":"onSseEvent"}},"args":[{"event":"devryan.replay-gap"}],"now":1000},"env":[],"bind":[]}}]"#;
    let settle = pipeline_step(
        4,
        r#"{"kind":"settle","port":"sdk.global.event","call":2,"outcome":"fulfilled","value":{"$dr":"port","name":"sdk.global.event#2"},"now":1000}"#,
        &[
            clock_at(1000),
            clock_at(1000),
            format!(r#"{{"kind":"read","port":"sdk.global.event#2","key":"stream","value":{stream}}}"#),
            port_item("sdk.global.event#2.stream.Symbol(Symbol.asyncIterator)", 4, stream),
            port_item("sdk.global.event#2.stream.next", 5, r#"{"$dr":"promise"}"#),
            port_item(&format!("{RETENTION}#retentionConnectionChanged"), 6, undef),
            global("window", undef),
            clock_at(1000),
            port_item("onReplayGap", 7, undef),
        ]
        .join(","),
        nested,
    );
    let lines = run(&[
        &open_pipeline(PORT_DATA),
        r#"{"id":2,"op":"case","unit":1}"#,
        &create,
        &settle,
        r#"{"id":5,"op":"end","unit":1}"#,
    ]);
    let replayed = replayed_of(&lines[4]);
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[4]);
    let group = effects_in(&replayed, 1);
    assert_eq!(
        kinds(&group),
        [
            "clock:now",
            "clock:now",
            "timer.set",
            "read:2",
            "port:asyncIterator)",
            "port:next",
            "port:retentionConnectionChanged",
            "read:globalThis",
            "clock:now",
            "timer.clear",
            "timer.set",
            "port:onReplayGap"
        ]
    );
    // The nested callback is a step of its own, numbered right after the settle, opened inside the `next()` call.
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    assert_eq!(steps[2].get("n"), Some(&Json::Number(3.0)));
    assert_eq!(steps[2].get("input").unwrap().text("kind").as_deref(), Some("callback"));
    assert_eq!(steps[2].get("openedAt"), Some(&Json::Number(6.0)));
    assert_eq!(steps[2].get("returnedAt"), Some(&Json::Number(12.0)));
}

/// `runSessionCreation` whose dispatch is port call `call` (each run its own deadline timer).
fn creation_run_call(id: u32, call: u32, now: u32) -> String {
    format!(
        r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"runSessionCreation","args":[{{"$dr":"function","name":""}},{{"deadlineAt":2000}}],"now":{now}}},"env":[{{"kind":"clock","source":"Date.now","value":{now}}},{{"kind":"port","port":"dispatch","call":{call},"answer":{{"$dr":"promise"}}}}],"bind":[]}}}}"#
    )
}

#[test]
fn a_settle_that_came_together_with_one_that_opened_in_a_job_is_delivered_inside_that_job() {
    // Two runs, each waiting on its dispatch; the second answer came together with the first (package C9: the
    // bootstrap's directory requests). The first settle opens at its promise's first reaction, in a job; the second is
    // delivered there (engine-ts.mjs `scheduleNext` → `deliverMember`): its promise settles behind the first's
    // continuation, so the first run's deadline timer is cleared, then the second settle opens, then the second run's
    // timer is cleared, and the two entries settle after that.
    let lines = run(&[
        &open_creation(),
        r#"{"id":2,"op":"case","unit":1}"#,
        &creation_run_call(3, 1, 1000),
        &creation_run_call(4, 2, 1000),
        &settle(5, 1, "fulfilled", r#""a""#, None, r#","hold":true"#),
        r#"{"id":6,"op":"step","unit":1,"step":{"input":{"kind":"settle","port":"dispatch","call":2,"outcome":"fulfilled","value":"b","together":true,"now":1000},"env":[],"bind":[]}}"#,
        r#"{"id":7,"op":"end","unit":1}"#,
    ]);
    for line in &lines[2..6] {
        assert_eq!(answer(line).get("halted"), Some(&Json::Null), "{line}");
    }
    let replayed = replayed_of(&lines[6]);
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[6]);
    // One group (the second settle came together with the first); the TypeScript engine answers the same request
    // with the same steps and groups (reports/C9-probes/together-settle.ndjson). Were the second settle left until the
    // engine ran out, the first run would settle before the second run's timer is cleared.
    assert_eq!(
        text(&Json::Array(effects_in(&replayed, 2))),
        r#"[{"kind":"timer.clear","id":1},{"kind":"timer.clear","id":2},{"kind":"settled","step":1,"outcome":"fulfilled","value":"a"},{"kind":"settled","step":2,"outcome":"fulfilled","value":"b"}]"#
    );
    let steps = replayed.get("steps").and_then(Json::as_array).unwrap();
    assert_eq!(
        (steps[3].get("group"), steps[3].get("openedAt")),
        (Some(&Json::Number(3.0)), Some(&Json::Number(0.0))),
        "{}",
        text(&steps[3])
    );
}

// ---------------------------------------------------------------- byte draws (package C12)

#[test]
fn a_draw_of_a_plain_byte_array_reaches_the_family_as_bytes_and_its_effect_holds_the_tree_as_it_came() {
    // `createClientMessageId('msg')` at 1700000001000 with the recorded 14 random bytes: the id the TypeScript gave.
    let open = r#"{"id":1,"op":"open","unit":1,"family":{"name":"client-message-id","module":"/x/c.ts","state":null,"moduleState":{"bindings":["lastTimestamp","counter"]},"entries":[],"injected":[],"injectedNames":[],"wrapAnswers":[],"ports":[],"unordered":[]},"plants":[]}"#;
    let bytes = r#"{"$dr":"bytes","base64":"XO37TqI8hyj30pdRp50="}"#;
    let step = format!(
        r#"{{"id":4,"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"createClientMessageId","args":["msg"],"now":1700000001000}},"env":[{{"kind":"clock","source":"Date.now","value":1700000001000}},{{"kind":"draw","source":"crypto.getRandomValues","value":{bytes}}}],"bind":[]}}}}"#
    );
    let lines = run(&[
        open,
        r#"{"id":2,"op":"case","unit":1}"#,
        r#"{"id":3,"op":"seed","unit":1,"state":{"module":{"lastTimestamp":0,"counter":0}}}"#,
        &step,
        r#"{"id":5,"op":"end","unit":1}"#,
    ]);
    let replayed = replayed_of(&lines[4]);
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[4]);
    let returned = replayed.get("steps").and_then(Json::as_array).unwrap()[0].get("returns").cloned();
    assert_eq!(returned, Some(Json::str("msg_bcfe56be8001Up3GcyBezORJhX")));
    let effects = effects_in(&replayed, 0);
    assert_eq!(effects[1].text("kind").as_deref(), Some("draw"));
    assert_eq!(text(effects[1].get("value").unwrap()), bytes, "the draw's value is written back as it came");
    // A draw that is no plain 14-byte array halts the case (never a guessed id).
    let short = step.replace("XO37TqI8hyj30pdRp50=", "AAE=");
    let lines = run(&[
        open,
        r#"{"id":2,"op":"case","unit":1}"#,
        r#"{"id":3,"op":"seed","unit":1,"state":{"module":{"lastTimestamp":0,"counter":0}}}"#,
        &short,
    ]);
    assert!(answer(&lines[3]).get("halted").is_some(), "{}", lines[3]);
}

// ---------------------------------------------------------------- an input together with one opened in a job (C13)

fn open_integration() -> String {
    let keys = [
        "origin",
        "canOpenBrowser",
        "supportsBrowserPanel",
        "openBrowserPanel",
        "openExternal",
        "imagesSkipped",
        "openBlocked",
    ];
    let injected: Vec<String> = keys
        .iter()
        .map(|key| format!(r#"{{"entry":"createIntegrationUIEvents","arg":0,"key":"{key}","name":"{key}"}}"#))
        .collect();
    let names: Vec<String> = keys.iter().map(|key| format!(r#""{key}""#)).collect();
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"integration-ui-events","module":"/x/i.ts","state":null,"entries":[],"injected":[{}],"injectedNames":[{}],"wrapAnswers":[],"ports":[],"unordered":[]}},"plants":[]}}"#,
        injected.join(","),
        names.join(",")
    )
}

#[test]
fn an_input_that_came_together_with_one_that_opened_in_a_job_runs_inside_that_job() {
    // integration-ui-events.test.ts's popup retry, recorded, then once more: the second external open answers `false`
    // (held) and the retry callback came together with that answer. The answer opens in its promise's first reaction,
    // a job; the callback is delivered inside that job (engine-ts.mjs `scheduleNext` → `deliverMember`), so its port
    // calls come before `open`'s continuation, which reports the blocked popup. Were the callback left until the engine
    // ran out, `openBlocked` would come first, which the group's env does not hold there: the case would halt.
    let deps = [
        "origin",
        "canOpenBrowser",
        "supportsBrowserPanel",
        "openBrowserPanel",
        "openExternal",
        "imagesSkipped",
        "openBlocked",
    ]
    .iter()
    .enumerate()
    .map(|(at, key)| format!(r#""{key}":{{"$dr":"id","n":{},"value":{{"$dr":"function","name":"{key}"}}}}"#, at + 2))
    .collect::<Vec<_>>()
    .join(",");
    let event = r#"{"$dr":"id","n":9,"value":{"type":"devryan:integration","properties":{"$dr":"id","n":10,"value":{"directory":"/repo","sessionID":"ses_one","eventID":"12345678-1234-1234-1234-123456789abc","kind":"interview-open","path":"/api/devryan/interviews/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/interview/interview_1"}}}}"#;
    let url = "https://devryan.test/api/devryan/interviews/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/interview/interview_1";
    let retry = r#"{"$dr":"id","n":11,"value":{"$dr":"function","name":""}}"#;
    let reopen = |first: u32| {
        format!(
            r#"{{"kind":"port","port":"canOpenBrowser","call":{first},"answer":true}},{{"kind":"port","port":"supportsBrowserPanel","call":{},"answer":false}},{{"kind":"port","port":"openExternal","call":{},"answer":{{"$dr":"promise"}}}}"#,
            first + 1,
            first + 2
        )
    };
    let lines = run(&[
        &open_integration(),
        r#"{"id":2,"op":"case","unit":1}"#,
        &format!(
            r#"{{"id":3,"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"createIntegrationUIEvents","args":[{{"$dr":"id","n":1,"value":{{{deps}}}}}],"now":1}},"env":[],"bind":[{{"slot":"returns","path":[],"name":"createIntegrationUIEvents#1"}}],"hold":true}}}}"#
        ),
        &format!(
            r#"{{"id":4,"op":"step","unit":1,"step":{{"input":{{"kind":"call","entry":"createIntegrationUIEvents#1.handle","args":["/repo",{event}],"now":1,"together":true}},"env":[{{"kind":"port","port":"origin","call":1,"answer":"https://devryan.test"}},{}],"bind":[],"hold":true}}}}"#,
            reopen(2)
        ),
        r#"{"id":5,"op":"step","unit":1,"step":{"input":{"kind":"settle","now":1,"port":"openExternal","call":4,"outcome":"fulfilled","immediate":0,"value":false},"env":[{"kind":"port","port":"openBlocked","call":5,"answer":{"$dr":"undefined"}}],"bind":[{"slot":"effects.4.args","path":[1],"n":11}]}}"#,
        &format!(
            r#"{{"id":6,"op":"step","unit":1,"step":{{"input":{{"kind":"callback","args":[],"now":1,"port":"openBlocked:1","target":{retry}}},"env":[{}],"bind":[]}}}}"#,
            reopen(6)
        ),
        r#"{"id":7,"op":"step","unit":1,"step":{"input":{"kind":"settle","now":1,"port":"openExternal","call":8,"outcome":"fulfilled","immediate":0,"value":false},"env":[],"bind":[],"hold":true}}"#,
        &format!(
            r#"{{"id":8,"op":"step","unit":1,"step":{{"input":{{"kind":"callback","args":[],"now":1,"port":"openBlocked:1","target":{retry},"together":true}},"env":[{},{{"kind":"port","port":"openBlocked","call":12,"answer":{{"$dr":"undefined"}}}}],"bind":[]}}}}"#,
            reopen(9)
        ),
        r#"{"id":9,"op":"end","unit":1}"#,
    ]);
    for line in &lines[2..8] {
        assert_eq!(answer(line).get("halted"), Some(&Json::Null), "{line}");
    }
    let replayed = replayed_of(&lines[8]);
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[8]);
    let groups = replayed.get("groups").and_then(Json::as_array).unwrap();
    let last = effects_in(&replayed, groups.len() - 1);
    let ports: Vec<String> = last.iter().map(|effect| effect.text("port").unwrap_or_default()).collect();
    assert_eq!(
        ports,
        ["canOpenBrowser", "supportsBrowserPanel", "openExternal", "openBlocked"],
        "{}",
        text(&Json::Array(last.clone()))
    );
    assert_eq!(last[2].get("args").map(text).as_deref(), Some(format!(r#"["{url}"]"#).as_str()));
}

/// notification-store's descriptor (package C16a), with the recording's load calls given as `load`.
fn open_notifications(load: &str) -> String {
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"notification-store","module":"/x/n.ts","state":null,"store":"useNotificationStore","moduleState":{{"bindings":["failureIndexList","unresolvedFailureSessions"]}},"entries":[],"injected":[{{"entry":"useNotificationStore.setState","arg":0,"name":"updater","onlyFunction":true,"seeds":true}},{{"entry":"useNotificationStore.subscribe","arg":0,"name":"subscriber","perStep":true,"onlyFunction":true}},{{"entry":"useNotificationStore.subscribe","arg":1,"name":"subscriber.listener","perStep":true,"onlyFunction":true}}],"injectedNames":[],"wrapAnswers":[],"ports":[{{"export":"isGitGenerationSession","name":"module:g#isGitGenerationSession"}},{{"export":"getSafeStorage","name":"module:s#getSafeStorage"}}],"unordered":[]}},"load":{{"calls":{load}}},"plants":[]}}"#
    )
}

const TAKE_STORAGE: &str = r#"{"port":"module:s#getSafeStorage","args":[],"answer":{"$dr":"port","name":"module:s#getSafeStorage#load1"}}"#;
const READ_NOTHING: &str = r#"{"port":"module:s#getSafeStorage#load1.getItem","args":["devryan:notification-completions:v1"],"answer":null}"#;

#[test]
fn a_module_s_load_time_port_calls_are_answered_by_the_recording_s_load_calls_in_order_and_exactly() {
    // The recorded load: the storage taken, nothing stored read from it; then a step's write is a call of that storage.
    let lines = run(&[
        &open_notifications(&format!("[{TAKE_STORAGE},{READ_NOTHING}]")),
        r#"{"id":2,"op":"case","unit":1}"#,
        r#"{"id":3,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"appendNotification","args":[{"type":"turn-complete","session":"s","time":1000,"viewed":false}],"now":1000},"env":[{"kind":"port","port":"module:g#isGitGenerationSession","call":1,"answer":false},{"kind":"clock","source":"Date.now","value":1000},{"kind":"clock","source":"Date.now","value":1000},{"kind":"port","port":"module:s#getSafeStorage#load1.setItem","call":2,"answer":{"$dr":"undefined"}}],"bind":[]}}"#,
        r#"{"id":4,"op":"end","unit":1}"#,
    ]);
    assert_eq!(answer(&lines[0]).get("ok"), Some(&Json::Bool(true)), "{}", lines[0]);
    assert_eq!(answer(&lines[2]).get("halted"), Some(&Json::Null), "{}", lines[2]);
    let replayed = replayed_of(&lines[3]);
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[3]);
    let effects = effects_in(&replayed, 0);
    let write = effects
        .iter()
        .find(|effect| effect.text("port").as_deref() == Some("module:s#getSafeStorage#load1.setItem"));
    let write = write.unwrap_or_else(|| panic!("no write of the storage: {}", text(&Json::Array(effects.clone()))));
    assert_eq!(
        write.get("args").map(text).as_deref(),
        Some(r#"["devryan:notification-completions:v1","[{\"type\":\"turn-complete\",\"session\":\"s\",\"time\":1000,\"viewed\":false}]"]"#)
    );
    // Another port first, a call short, a call too many, and a stored list (pruned by a clock with no case open): the
    // unit cannot open.
    let failures = [
        (
            format!("[{READ_NOTHING},{TAKE_STORAGE}]"),
            "the recording's load call 1 of 2 is port module:s#getSafeStorage#load1.getItem",
        ),
        (
            format!("[{TAKE_STORAGE}]"),
            "used module:s#getSafeStorage#load1.getItem while it loaded, past the recording's 1 load calls",
        ),
        (
            format!("[{TAKE_STORAGE},{READ_NOTHING},{TAKE_STORAGE}]"),
            "made 3 load calls while it loaded; the Rust port made 2",
        ),
        (
            format!(r#"[{TAKE_STORAGE},{{"port":"module:s#getSafeStorage#load1.getItem","args":["devryan:notification-completions:v1"],"answer":"[]"}}]"#),
            "a persisted notification list while the module loads",
        ),
    ];
    for (load, wanted) in failures {
        let lines = run(&[&open_notifications(&load)]);
        let opened = answer(&lines[0]);
        assert_eq!(opened.get("ok"), Some(&Json::Bool(false)), "{}", lines[0]);
        assert!(opened.text("error").unwrap_or_default().contains(wanted), "{}", lines[0]);
    }
}

#[test]
fn a_load_read_is_no_load_call_and_a_global_the_load_reads_must_be_the_recordings_next_load_read() {
    // Package C22: a load read (`{ port, key, answer }`) where the module calls a port is refused, even when it names
    // that port; and a module that calls a port where the recording read a global cannot open either.
    let failures = [
        (
            format!(r#"[{{"port":"module:s#getSafeStorage","key":"window","answer":{{"$dr":"port","name":"module:s#getSafeStorage#load1"}}}},{READ_NOTHING}]"#),
            "the recording's load call 1 of 2 is a read of module:s#getSafeStorage.window",
        ),
        (
            format!(r#"[{{"port":"globalThis","key":"window","answer":{{"$dr":"undefined"}}}},{TAKE_STORAGE},{READ_NOTHING}]"#),
            "the recording's load call 1 of 3 is a read of globalThis.window",
        ),
    ];
    for (load, wanted) in failures {
        let lines = run(&[&open_notifications(&load)]);
        let opened = answer(&lines[0]);
        assert_eq!(opened.get("ok"), Some(&Json::Bool(false)), "{}", lines[0]);
        assert!(opened.text("error").unwrap_or_default().contains(wanted), "{}", lines[0]);
    }
}

/// todos-persist-store's descriptor (package C17), with the recording's load calls given as `load`.
fn open_todos(load: &str) -> String {
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"todos-persist-store","module":"/x/t.ts","state":null,"store":"useTodosPersistStore","entries":[],"injected":[{{"entry":"useTodosPersistStore.setState","arg":0,"name":"updater","onlyFunction":true,"seeds":true}},{{"entry":"useTodosPersistStore.subscribe","arg":0,"name":"subscriber","perStep":true,"onlyFunction":true}},{{"entry":"useTodosPersistStore.subscribe","arg":1,"name":"subscriber.listener","perStep":true,"onlyFunction":true}}],"injectedNames":[],"wrapAnswers":[],"ports":[{{"export":"getSafeStorage","name":"module:s#getSafeStorage"}}],"unordered":[]}},"load":{{"calls":{load}}},"plants":[]}}"#
    )
}

#[test]
fn a_stored_copy_of_the_store_s_version_hydrates_through_the_merge_and_another_version_or_no_json_leaves_the_made_state() {
    // Package C23: the persist middleware reads the stored copy while the module loads and merges its `state` into the
    // state the module made (zustand's `{ ...made, ...persisted }` for the todos store, version 1); a copy of another
    // version is not migrated and text that is no JSON is the hydration's catch: both leave the sessions empty.
    let take = r#"{"port":"module:s#getSafeStorage","args":[],"answer":{"$dr":"port","name":"module:s#getSafeStorage#load1"}}"#;
    let stored = |copy: &str| {
        format!(
            r#"[{take},{{"port":"module:s#getSafeStorage#load1.getItem","args":["devryan-session-todos"],"answer":{}}}]"#,
            self::text(&Json::str(copy))
        )
    };
    let copy = |version: u32| format!(r#"{{"state":{{"sessions":{{"s":{{"todos":["t"],"touchedAt":5}}}}}},"version":{version}}}"#);
    let read = r#"{"id":3,"op":"step","unit":1,"step":{"input":{"kind":"call","entry":"useTodosPersistStore.getSessionTodos","args":["s"],"now":1000},"env":[],"bind":[]}}"#;
    let cases = [
        (stored(&copy(1)), r#"{"$dr":"id","n":4,"value":["t"]}"#),
        (stored(&copy(0)), r#"{"$dr":"undefined"}"#),
        (stored("{"), r#"{"$dr":"undefined"}"#),
    ];
    for (load, wanted) in cases {
        let lines = run(&[&open_todos(&load), r#"{"id":2,"op":"case","unit":1}"#, read, r#"{"id":4,"op":"end","unit":1}"#]);
        assert_eq!(answer(&lines[0]).get("ok"), Some(&Json::Bool(true)), "{}", lines[0]);
        let replayed = replayed_of(&lines[3]);
        assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[3]);
        let returned = replayed
            .get("steps")
            .and_then(Json::as_array)
            .and_then(|steps| steps.first())
            .and_then(|step| step.get("returns"))
            .map(text);
        assert_eq!(returned.as_deref(), Some(wanted), "{load}: {}", lines[3]);
    }
}

fn open_materializer() -> String {
    r#"{"id":1,"op":"open","unit":1,"family":{"name":"session-materializer","module":"/x/m.ts","state":null,"moduleState":{"bindings":["owner"]},"entries":[],"injected":[{"entry":"setSessionMaterializer","arg":0,"name":"owner"},{"entry":"clearSessionMaterializer","arg":0,"name":"owner"}],"injectedNames":[],"wrapAnswers":[],"ports":[],"unordered":[]},"plants":[]}"#.to_owned()
}

#[test]
fn an_object_handed_over_again_at_an_injected_position_is_the_port_object_it_stood_for_and_another_object_another() {
    // Package C16c: the recording numbers the history handed to set and then to clear (`id` 1 both times, its content
    // changed in between); the runner gives the module the same port object, so the clear's identity check holds.
    // Another object of equal content (no shared number) is another port object: the registration stays.
    let same = |first: u32| {
        vec![
            r#"{"id":%,"op":"case","unit":1}"#.replace('%', &first.to_string()),
            plain_step(
                first + 1,
                "call",
                "setSessionMaterializer",
                r#"[{"$dr":"id","n":1,"value":{"label":"a"}}]"#,
                "[]",
                "[]",
                "",
            ),
            plain_step(
                first + 2,
                "call",
                "clearSessionMaterializer",
                r#"[{"$dr":"id","n":1,"value":{"label":"b"}}]"#,
                "[]",
                "[]",
                "",
            ),
            format!(r#"{{"id":{},"op":"end","unit":1}}"#, first + 3),
        ]
    };
    let other = vec![
        r#"{"id":20,"op":"case","unit":1}"#.to_owned(),
        r#"{"id":21,"op":"seed","unit":1,"state":{"module":{"owner":null}},"bind":[]}"#.to_owned(),
        plain_step(22, "call", "setSessionMaterializer", r#"[{"label":"a"}]"#, "[]", "[]", ""),
        plain_step(23, "call", "clearSessionMaterializer", r#"[{"label":"a"}]"#, "[]", "[]", ""),
        r#"{"id":24,"op":"end","unit":1}"#.to_owned(),
    ];
    let mut requests = vec![open_materializer()];
    requests.extend(same(2));
    requests.extend(other);
    let refs: Vec<&str> = requests.iter().map(String::as_str).collect();
    let lines = run(&refs);
    let cleared = replayed_of(&lines[4]);
    assert_eq!(cleared.get("halt"), Some(&Json::Null), "{}", lines[4]);
    assert_eq!(text(cleared.get("end").unwrap()), r#"{"module":{"owner":null}}"#, "{}", lines[4]);
    let kept = replayed_of(&lines[9]);
    assert_eq!(kept.get("halt"), Some(&Json::Null), "{}", lines[9]);
    assert_eq!(
        text(kept.get("end").unwrap()),
        r#"{"module":{"owner":{"$dr":"id","n":2,"value":{"$dr":"port","name":"owner"}}}}"#,
        "{}",
        lines[9]
    );
}

const LOADER_PORTS: &str = r#"[{"module":"/x/client.ts","export":"opencodeClient","name":"module:o#opencodeClient"},{"module":"/x/flags.ts","export":"useFeatureFlagsStore","name":"module:f#useFeatureFlagsStore"},{"module":"/x/debug.ts","export":"streamPerfObserve","name":"module:d#streamPerfObserve"},{"module":"/x/attr.ts","export":"reconcileSessionChangeAttribution","name":"module:a#reconcileSessionChangeAttribution"},{"module":"/x/cache.ts","export":"clearSessionPrefetch","name":"module:c#clearSessionPrefetch"},{"module":"/x/cache.ts","export":"getSessionPrefetch","name":"module:c#getSessionPrefetch"},{"module":"/x/cache.ts","export":"setSessionPrefetch","name":"module:c#setSessionPrefetch"},{"module":"/x/pages.ts","export":"clearSessionMessagePagination","name":"module:p#clearSessionMessagePagination"},{"module":"/x/pages.ts","export":"setSessionMessagePagination","name":"module:p#setSessionMessagePagination"},{"module":"/x/perf.ts","export":"startSessionLoadPerformanceEvent","name":"module:l#startSessionLoadPerformanceEvent"},{"module":"/x/notes.ts","export":"reconcileSessionFailureNotifications","name":"module:n#reconcileSessionFailureNotifications"},{"module":"/x/select.ts","export":"useSelectionStore","name":"module:s#useSelectionStore"},{"module":"/x/refs.ts","export":"getSessionUIStoreIfInitialized","name":"module:r#getSessionUIStoreIfInitialized"}]"#;

fn open_loader() -> String {
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"session-message-loader","module":"/x/loader.ts","state":null,"entries":[],"injected":[{{"entry":"SessionMessageLoader","arg":0,"name":"childStores"}}],"injectedNames":[],"wrapAnswers":[],"ports":{LOADER_PORTS},"unordered":[]}},"load":{{"calls":[{{"port":"module:f#useFeatureFlagsStore.getState","args":[],"answer":{{"sessionFastLoadEnabled":true}}}}]}},"plants":[],"engine":"javascriptcore"}}"#
    )
}

#[test]
fn a_spread_of_a_port_object_s_state_lists_its_keys_and_reads_each_data_key_but_no_function_key() {
    // Package C16c: the session message loader's optimisticRemove spreads the directory store's state
    // (`{ ...current, message, part, ... }`). The engine lists the port object's keys (the `keys` effect, with the keys
    // holding functions), then reads each data key in order; `patch`, a function the answer listed, is the port
    // function `<state>.patch`, never a read (the recording holds none).
    let state = "childStores.ensureChild#4.getState#5";
    let read = |key: &str, value: &str| format!(r#"{{"kind":"read","port":"{state}","key":"{key}","value":{value}}}"#);
    let messages = r#"{"s":[{"id":"m","sessionID":"s","role":"user"}]}"#;
    let env = [
        r#"{"kind":"port","port":"module:c#getSessionPrefetch","call":1,"answer":{"$dr":"undefined"}}"#.to_owned(),
        r#"{"kind":"port","port":"module:f#useFeatureFlagsStore.getState","call":2,"answer":{"$dr":"port","name":"module:f#useFeatureFlagsStore.getState#2"}}"#
            .to_owned(),
        r#"{"kind":"read","port":"module:f#useFeatureFlagsStore.getState#2","key":"sessionFastLoadEnabled","value":true}"#.to_owned(),
        r#"{"kind":"port","port":"module:p#setSessionMessagePagination","call":3,"answer":{"$dr":"undefined"}}"#.to_owned(),
        r#"{"kind":"port","port":"childStores.ensureChild","call":4,"answer":{"$dr":"function","name":"useBoundStore","port":"childStores.ensureChild#4"}}"#
            .to_owned(),
        format!(r#"{{"kind":"port","port":"childStores.ensureChild#4.getState","call":5,"answer":{{"$dr":"port","name":"{state}"}}}}"#),
        read("message", messages),
        read("part", r#"{"m":[]}"#),
        read("message", messages),
        format!(r#"{{"kind":"keys","port":"{state}","value":["message","part","session","session_user_activity","patch"],"functions":["patch"]}}"#),
        read("message", messages),
        read("part", r#"{"m":[]}"#),
        read("session", "[]"),
        read("session_user_activity", "{}"),
        read("session_user_activity", "{}"),
        r#"{"kind":"port","port":"childStores.ensureChild#4.setState","call":6,"answer":{"$dr":"undefined"}}"#.to_owned(),
    ];
    let lines = run(&[
        &open_loader(),
        r#"{"id":2,"op":"case","unit":1}"#,
        &plain_step(
            3,
            "new",
            "SessionMessageLoader",
            r#"[{"$dr":"id","n":1,"value":{"label":"manager"}}]"#,
            "[]",
            r#"[{"slot":"returns","path":[],"name":"SessionMessageLoader#1"}]"#,
            "",
        ),
        &plain_step(
            4,
            "call",
            "SessionMessageLoader#1.optimisticRemove",
            r#"[{"directory":"/r","sessionID":"s","messageID":"m"}]"#,
            &format!("[{}]", env.join(",")),
            "[]",
            "",
        ),
        r#"{"id":5,"op":"end","unit":1}"#,
    ]);
    assert_eq!(answer(&lines[0]).get("ok"), Some(&Json::Bool(true)), "{}", lines[0]);
    for line in &lines[2..4] {
        assert_eq!(answer(line).get("halted"), Some(&Json::Null), "{line}");
    }
    let replayed = replayed_of(&lines[4]);
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[4]);
    let effects = effects_in(&replayed, 1);
    assert_eq!(
        effects.iter().map(|effect| effect.text("kind").unwrap_or_default()).collect::<Vec<_>>(),
        [
            "port", "port", "read", "port", "port", "port", "read", "read", "read", "keys", "read", "read", "read", "read", "read", "port"
        ],
        "{}",
        text(&Json::Array(effects.clone()))
    );
    assert_eq!(
        text(&effects[9]),
        format!(r#"{{"kind":"keys","port":"{state}","value":["message","part","session","session_user_activity","patch"],"functions":["patch"]}}"#),
    );
    assert!(
        !effects.iter().any(|effect| effect.text("key").as_deref() == Some("patch")),
        "the function key is no read: {}",
        text(&Json::Array(effects.clone()))
    );
    let written = effects.last().and_then(|effect| effect.get("args")).map(text);
    assert_eq!(written.as_deref(), Some(r#"[{"message":{"s":[]},"part":{}}]"#));
}

// ------------------------------------------------------------------ package C21b: inputs nested in a store unit's port call

const TREE_AUTH: &str = "module:packages/ui/src/lib/authSession.ts";
const TREE_CLIENT: &str = "module:packages/ui/src/lib/opencode/client.ts";
const TREE_EVENTS: &str = "module:packages/ui/src/lib/sessionEvents.ts";

/// The session tree changes store's unit, loaded through its ports (it reads the principal and subscribes two
/// listeners while it loads).
fn open_tree() -> String {
    let port = |module: &str, export: &str| format!(r#"{{"module":"/x/m.ts","export":"{export}","name":"{module}#{export}"}}"#);
    let ports = [
        port(TREE_CLIENT, "opencodeClient"),
        port(TREE_CLIENT, "ScopedRevertError"),
        port(TREE_EVENTS, "sessionEvents"),
        port(TREE_AUTH, "getAuthPrincipal"),
        port(TREE_AUTH, "subscribeAuthPrincipal"),
        port("module:packages/ui/src/sync/retry.ts", "isTransientError"),
    ]
    .join(",");
    let listener = |label: &str| format!(r#"{{"$dr":"function","name":"","port":"{label}"}}"#);
    let load = format!(
        r#"[{{"port":"{TREE_AUTH}#getAuthPrincipal","args":[],"answer":{{"id":"p"}}}},{{"port":"{TREE_AUTH}#subscribeAuthPrincipal","args":[{}],"answer":{}}},{{"port":"{TREE_EVENTS}#sessionEvents.onGitRefreshHint","args":[{}],"answer":{}}}]"#,
        listener(&format!("{TREE_AUTH}#subscribeAuthPrincipal:0#load1")),
        listener(&format!("{TREE_AUTH}#subscribeAuthPrincipal#load1")),
        listener(&format!("{TREE_EVENTS}#sessionEvents.onGitRefreshHint:0#load1")),
        listener(&format!("{TREE_EVENTS}#sessionEvents.onGitRefreshHint#load1")),
    );
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"session-tree-changes-store","module":"/x/t.ts","state":null,"store":"useSessionTreeChangesStore","moduleState":{{"bindings":["debounceMs","debounceTimers","requestSequence","inFlightControllers","inFlightReads","dirtyReads","subscriberCounts","workingByKey","sessionIdsByKey","pendingRetries","transientRetries","authIdentity"]}},"entries":[],"injected":[{{"entry":"setSessionTreeChangesFetcher","arg":0,"name":"fetcher","onlyFunction":true}},{{"entry":"useSessionTreeChangesStore.setState","arg":0,"name":"updater","onlyFunction":true,"seeds":true}},{{"entry":"useSessionTreeChangesStore.subscribe","arg":0,"name":"subscriber","perStep":true,"onlyFunction":true}},{{"entry":"useSessionTreeChangesStore.subscribe","arg":1,"name":"subscriber.listener","perStep":true,"onlyFunction":true}}],"injectedNames":["fetcher","updater","subscriber@","subscriber.listener@"],"wrapAnswers":["{TREE_CLIENT}#opencodeClient","{TREE_CLIENT}#ScopedRevertError","fetch"],"ports":[{ports}],"unordered":[]}},"plants":[],"engine":"javascriptcore","load":{{"calls":{load}}}}}"#
    )
}

/// A key computation's two port calls (`getBaseUrl`, then the principal), numbered from `call`.
fn tree_key(call: u32) -> String {
    format!(
        r#"{},{}"#,
        port_item(&format!("{TREE_CLIENT}#opencodeClient.getBaseUrl"), call, r#""/api""#),
        port_item(&format!("{TREE_AUTH}#getAuthPrincipal"), call + 1, r#"{"id":"p"}"#)
    )
}

#[test]
fn an_export_nested_in_a_re_entrant_store_unit_s_port_call_runs_on_the_same_unit_and_reports_its_state() {
    // The test's fetcher requests two refreshes of the tree it is fetching, from inside its own call: the first joins
    // the read in flight (a dirty mark), the second sets a delayed retry timer. The outer subscription is still running.
    let during = r#","during":[{"call":7,"step":{"input":{"kind":"call","entry":"requestSessionTreeChangesRefresh","args":["/repo","root",{"immediate":false}],"now":1000},"env":[],"bind":[]}},{"call":7,"step":{"input":{"kind":"call","entry":"requestSessionTreeChangesRefresh","args":["/repo","root",{"delayMs":10}],"now":1000},"env":[],"bind":[{"timer":1,"index":0}]}}]"#;
    let env = format!(
        "[{},{},{},{},{},{}]",
        tree_key(1),
        tree_key(3),
        tree_key(5),
        port_item("fetcher", 7, r#"{"$dr":"promise"}"#),
        tree_key(8),
        tree_key(10)
    );
    let lines = run(&[
        &open_tree(),
        r#"{"id":2,"op":"case","unit":1}"#,
        &store_step(3, "setSessionTreeChangesFetcher", r#"[{"$dr":"function","name":"fetch"}]"#, "[]", "[]", ""),
        &store_step(4, "subscribeSessionTreeChanges", r#"["/repo","root"]"#, &env, "[]", during),
        r#"{"id":5,"op":"end","unit":1}"#,
    ]);
    assert_eq!(answer(&lines[0]).get("ok"), Some(&Json::Bool(true)), "{}", lines[0]);
    for line in &lines[2..4] {
        assert_eq!(answer(line).get("halted"), Some(&Json::Null), "{line}");
    }
    let replayed = replayed_of(&lines[4]);
    let kinds: Vec<String> = effects_in(&replayed, 1)
        .iter()
        .map(|effect| match effect.text("kind").as_deref() {
            Some("port") => format!("port#{}", effect.get("call").and_then(Json::as_f64).unwrap()),
            other => other.unwrap_or_default().to_owned(),
        })
        .collect();
    // The nested inputs' key reads and the retry timer come inside the fetcher's call, after its effect.
    assert_eq!(
        kinds,
        [
            "port#1",
            "port#2",
            "port#3",
            "port#4",
            "port#5",
            "port#6",
            "notify",
            "port#7",
            "port#8",
            "port#9",
            "port#10",
            "port#11",
            "timer.set"
        ]
    );
    // The answer's tree table put back (protocol 6: large subtrees are written once).
    let steps = untree(
        replayed.get("steps").unwrap(),
        replayed.get("trees").and_then(Json::as_array).unwrap_or_default(),
    );
    let steps = steps.as_array().unwrap();
    let shape: Vec<String> = steps
        .iter()
        .map(|step| {
            format!(
                "{}:{}:{}",
                step.get("n").and_then(Json::as_f64).unwrap(),
                step.get("openedAt").and_then(Json::as_f64).unwrap_or(-1.0),
                step.get("returnedAt").and_then(Json::as_f64).unwrap_or(-1.0)
            )
        })
        .collect();
    // The outer subscription returns after its fetcher answered, so after both nested inputs.
    assert_eq!(shape, ["1:0:0", "2:0:13", "3:8:10", "4:10:13"]);
    for nested in &steps[2..4] {
        assert_eq!(text(nested.get("returns").expect("returns")), r#"{"$dr":"undefined"}"#);
        assert!(nested.get("after").is_some(), "{}", text(nested));
        assert!(nested.get("stateChanges").is_some(), "{}", text(nested));
    }
    // What each nested call left in the module: the dirty mark, then the retry timer.
    let dirty = text(steps[2].get("state").expect("the first nested input's state"));
    assert!(
        dirty.contains(r#""dirtyReads":{"$dr":"id""#) && dirty.contains(r#"{"$dr":"set","values":["[\"/api\",\"p\",\"/repo\",\"root\"]"]}"#),
        "{dirty}"
    );
    let timed = text(steps[3].get("state").expect("the second nested input's state"));
    assert!(!dirty.contains(r#""name":"Timeout""#), "{dirty}");
    assert!(timed.contains(r#""debounceTimers":{"$dr":"id","n":3,"value":{"$dr":"map","entries":[["[\"/api\",\"p\",\"/repo\",\"root\"]",{"$dr":"id","n":18,"value":{"$dr":"class","name":"Timeout""#), "{timed}");
}

/// useDirectoryStore.home.test.ts's "going home after the last project is removed" (package C22), as the replayer sends
/// it: `setDirectory` writes the desktop settings (call 13), `goHome` came together right after it, and call 13's
/// answer was settled when the call returned (generation 0). No job runs between the two inputs, so the answer settles
/// before `goHome` is delivered and its first reaction opens as `goHome`'s synchronous part returns (at 15, as recorded),
/// not one job later behind it.
#[test]
fn an_answer_settled_at_its_call_before_an_input_that_came_together_after_it_opens_as_that_input_returns() {
    let requests: Vec<&str> = include_str!("protocol-cases/directory-store-go-home-together.ndjson").lines().collect();
    let lines = run(&requests);
    let replayed = replayed_of(lines.last().expect("the end's answer"));
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines.last().unwrap());
    let steps = replayed.get("steps").and_then(Json::as_array).expect("steps");
    let at = |step: usize, key: &str| steps[step].get(key).cloned();
    assert_eq!(at(3, "returnedAt"), Some(Json::Number(15.0)), "goHome returns at 15");
    assert_eq!(at(4, "openedAt"), Some(Json::Number(15.0)), "call 13's answer opens as goHome returns");
    assert_eq!(
        at(5, "openedAt"),
        Some(Json::Number(15.0)),
        "goHome's own settings write's answer opens with it"
    );
}

// ------------------------------------------------------------------ package C23: the permission store

const PERMISSION_PORTS: &str = r#"[{"export":"getSafeStorage","name":"module:s#getSafeStorage"},{"export":"getAllSyncSessions","name":"module:r#getAllSyncSessions"},{"export":"getSyncChildStores","name":"module:r#getSyncChildStores"},{"export":"opencodeClient","name":"module:o#opencodeClient"},{"export":"respondToPermission","name":"module:a#respondToPermission"},{"export":"useSessionUIStore","name":"module:u#useSessionUIStore"},{"export":"sessionEvents","name":"module:e#sessionEvents"}]"#;

fn open_permissions() -> String {
    let load = r#"[{"port":"module:s#getSafeStorage","args":[],"answer":{"$dr":"port","name":"module:s#getSafeStorage#load1"}},{"port":"module:s#getSafeStorage#load1.getItem","args":["permission-store"],"answer":null},{"port":"module:e#sessionEvents.onRootSessionCreated","args":[{"$dr":"function","name":"","port":"module:packages/ui/src/lib/sessionEvents.ts#sessionEvents.onRootSessionCreated:0#load1"}],"answer":{"$dr":"function","name":""}}]"#;
    format!(
        r#"{{"id":1,"op":"open","unit":1,"family":{{"name":"permission-store","module":"/x/p.ts","state":null,"store":"usePermissionStore","moduleState":{{"bindings":["autoAcceptMirrorTailBySession"]}},"entries":[],"injected":[{{"entry":"usePermissionStore.setState","arg":0,"name":"updater","onlyFunction":true,"seeds":true}},{{"entry":"usePermissionStore.subscribe","arg":0,"name":"subscriber","perStep":true,"onlyFunction":true}},{{"entry":"usePermissionStore.subscribe","arg":1,"name":"subscriber.listener","perStep":true,"onlyFunction":true}}],"injectedNames":[],"wrapAnswers":["fetch"],"ports":{PERMISSION_PORTS},"unordered":[]}},"load":{{"calls":{load}}},"plants":[]}}"#
    )
}

/// A step whose env answers the given port calls (`env`: the env items, JSON).
fn permission_step(id: u32, input: &str, env: &str) -> String {
    format!(r#"{{"id":{id},"op":"step","unit":1,"step":{{"input":{input},"env":{env},"bind":[]}}}}"#)
}

const FETCH_READ: &str = r#"{"kind":"read","port":"globalThis","key":"fetch","value":{"$dr":"function","name":"","port":"fetch"}}"#;

#[test]
fn a_session_s_mirror_requests_wait_for_the_one_before_and_only_the_last_stays_its_tail() {
    // Two disables of one session: the second's request waits for the first's (no fetch in its step), goes out when
    // the first settles, and stays the session's tail after the first's finally ran.
    let set = |id: u32, sessions_call: u32, write_call: u32, fetch: Option<u32>| {
        let mut env = vec![
            format!(r#"{{"kind":"port","port":"module:r#getAllSyncSessions","call":{sessions_call},"answer":[]}}"#),
            format!(r#"{{"kind":"port","port":"module:s#getSafeStorage#load1.setItem","call":{write_call},"answer":{{"$dr":"undefined"}}}}"#),
        ];
        if let Some(call) = fetch {
            env.push(FETCH_READ.into());
            env.push(format!(r#"{{"kind":"port","port":"fetch","call":{call},"answer":{{"$dr":"promise"}}}}"#));
        }
        permission_step(
            id,
            r#"{"kind":"call","entry":"usePermissionStore.setSessionAutoAccept","args":["a",false],"now":1}"#,
            &format!("[{}]", env.join(",")),
        )
    };
    let settle_first = permission_step(
        5,
        r#"{"kind":"settle","port":"fetch","call":3,"outcome":"fulfilled","value":null,"now":1}"#,
        &format!(r#"[{FETCH_READ},{{"kind":"port","port":"fetch","call":6,"answer":{{"$dr":"promise"}}}}]"#),
    );
    let lines = run(&[
        &open_permissions(),
        r#"{"id":2,"op":"case","unit":1}"#,
        &set(3, 1, 2, Some(3)),
        &set(4, 4, 5, None),
        &settle_first,
        r#"{"id":6,"op":"end","unit":1}"#,
    ]);
    assert_eq!(answer(&lines[0]).get("ok"), Some(&Json::Bool(true)), "{}", lines[0]);
    let replayed = replayed_of(&lines[5]);
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[5]);
    let ports = |group: usize| -> Vec<String> {
        effects_in(&replayed, group)
            .iter()
            .filter(|effect| {
                effect
                    .get("kind")
                    .and_then(Json::as_str)
                    .is_some_and(|kind| kind[..] == *devryan_client_engine::js::s("port"))
            })
            .map(|effect| text(effect.get("port").unwrap()))
            .collect()
    };
    assert_eq!(
        ports(1),
        [r#""module:r#getAllSyncSessions""#, r#""module:s#getSafeStorage#load1.setItem""#],
        "{}",
        lines[5]
    );
    assert_eq!(ports(2), [r#""fetch""#], "{}", lines[5]);
    let tails = text(replayed.get("end").and_then(|end| end.get("module")).unwrap());
    assert!(tails.contains(r#""entries":[["a""#), "the second request is the session's tail: {tails}");
}

#[test]
fn enabling_answers_the_pending_permissions_of_the_stores_a_port_s_map_holds_once_each() {
    // getSyncChildStores answers a port object whose children Map holds a port (a `collections` port's answer):
    // its getState is called and the permission it lists answered "once".
    let env = [
        r#"{"kind":"port","port":"module:r#getAllSyncSessions","call":1,"answer":[]}"#,
        r#"{"kind":"port","port":"module:s#getSafeStorage#load1.setItem","call":2,"answer":{"$dr":"undefined"}}"#,
        FETCH_READ,
        r#"{"kind":"port","port":"fetch","call":3,"answer":{"$dr":"promise"}}"#,
        r#"{"kind":"port","port":"module:u#useSessionUIStore.getState","call":4,"answer":{"$dr":"port","name":"module:u#useSessionUIStore.getState#4"}}"#,
        r#"{"kind":"port","port":"module:u#useSessionUIStore.getState#4.getDirectoryForSession","call":5,"answer":null}"#,
        r#"{"kind":"port","port":"module:o#opencodeClient.getDirectory","call":6,"answer":" /repo "}"#,
        r#"{"kind":"port","port":"module:u#useSessionUIStore.getState","call":7,"answer":{"$dr":"port","name":"module:u#useSessionUIStore.getState#7"}}"#,
        r#"{"kind":"port","port":"module:u#useSessionUIStore.getState#7.getDirectoryForSession","call":8,"answer":null}"#,
        r#"{"kind":"port","port":"module:r#getSyncChildStores","call":9,"answer":{"$dr":"port","name":"module:r#getSyncChildStores#9"}}"#,
        r#"{"kind":"read","port":"module:r#getSyncChildStores#9","key":"children","value":{"$dr":"map","entries":[["/repo",{"$dr":"port","name":"module:r#getSyncChildStores#9.children[0]"}]]}}"#,
        r#"{"kind":"port","port":"module:r#getSyncChildStores#9.children[0].getState","call":10,"answer":{"permission":{"a":[{"id":"p1"}]}}}"#,
        r#"{"kind":"port","port":"module:o#opencodeClient.listPendingPermissions","call":11,"answer":{"$dr":"promise"}}"#,
    ];
    let enable = permission_step(
        3,
        r#"{"kind":"call","entry":"usePermissionStore.setSessionAutoAccept","args":["a",true],"now":1}"#,
        &format!("[{}]", env.join(",")),
    );
    let listed = permission_step(
        4,
        r#"{"kind":"settle","port":"module:o#opencodeClient.listPendingPermissions","call":11,"outcome":"fulfilled","value":[],"now":1}"#,
        r#"[{"kind":"port","port":"module:a#respondToPermission","call":12,"answer":{"$dr":"promise"}}]"#,
    );
    let lines = run(&[
        &open_permissions(),
        r#"{"id":2,"op":"case","unit":1}"#,
        &enable,
        &listed,
        r#"{"id":5,"op":"end","unit":1}"#,
    ]);
    let replayed = replayed_of(&lines[4]);
    assert_eq!(replayed.get("halt"), Some(&Json::Null), "{}", lines[4]);
    let replies: Vec<Json> = effects_in(&replayed, 1)
        .into_iter()
        .filter(|effect| effect.get("port").map(text).as_deref() == Some(r#""module:a#respondToPermission""#))
        .collect();
    assert_eq!(replies.len(), 1, "{}", lines[4]);
    assert_eq!(text(replies[0].get("args").unwrap()), r#"["a","p1","once"]"#);
}

#[test]
fn a_stored_copy_with_an_enabled_session_is_refused_at_load_since_its_rehydration_would_fetch() {
    // The merge coerces a stored 1 to true; the rehydration callback then mirrors that session to the server while the
    // module loads, a fetch no recording holds: the open is refused. A stored 0 coerces to false and loads.
    for (stored, refused) in [(1, true), (0, false)] {
        let copy = format!(r#"{{"state":{{"autoAccept":{{"a":{stored}}},"defaultAutoAccept":false}},"version":0}}"#);
        let open = open_permissions().replace(
            r#""args":["permission-store"],"answer":null"#,
            &format!(r#""args":["permission-store"],"answer":{}"#, text(&Json::str(&copy))),
        );
        let lines = run(&[&open]);
        let ok = answer(&lines[0]).get("ok") == Some(&Json::Bool(true));
        assert_eq!(ok, !refused, "stored {stored}: {}", lines[0]);
    }
}
