//! The shell and the patch on the native target: a reader of the patch written here (the loader's `decode` in Rust)
//! rebuilds the mirror from it, which must equal the engine's state member for member and keep every object the
//! engine kept.

use devryan_client_engine::js::{Kind, Obj, Proto, Str, Value, json_stringify, s};

use crate::patch::{
    self, APPEND, ARR, ARR_EDIT, ARR_PATCH, DELETE, FALSE, ITEM, KEEP, NONE, NULL, NUMBER, OBJ, OBJ_EDIT, OBJ_PATCH, RUN, STR, TRUE, UNDEFINED,
};
use crate::shell::{Queue, Shell, create_event_draft, parse};

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn u8(&mut self) -> u8 {
        self.at += 1;
        self.bytes[self.at - 1]
    }

    fn u32(&mut self) -> u32 {
        let value = u32::from_le_bytes(self.bytes[self.at..self.at + 4].try_into().unwrap());
        self.at += 4;
        value
    }

    fn text(&mut self) -> Str {
        let header = self.u32();
        let count = (header >> 1) as usize;
        if header & 1 == 1 {
            let units: Vec<u16> = (0..count)
                .map(|at| u16::from_le_bytes([self.bytes[self.at + 2 * at], self.bytes[self.at + 2 * at + 1]]))
                .collect();
            self.at += 2 * count;
            units.into()
        } else {
            let text = std::str::from_utf8(&self.bytes[self.at..self.at + count]).unwrap();
            self.at += count;
            s(text)
        }
    }

    fn member(old: Option<&Value>, key: &[u16]) -> Option<Value> {
        let Some(Value::Object(object)) = old else { return None };
        object.borrow().props.get(key).cloned()
    }

    fn value(&mut self, old: Option<&Value>) -> Value {
        match self.u8() {
            KEEP => old.cloned().expect("KEEP with nothing to keep"),
            UNDEFINED => Value::Undefined,
            NULL => Value::Null,
            FALSE => Value::Bool(false),
            TRUE => Value::Bool(true),
            NUMBER => {
                let value = f64::from_le_bytes(self.bytes[self.at..self.at + 8].try_into().unwrap());
                self.at += 8;
                Value::Number(value)
            }
            STR => Value::String(self.text()),
            APPEND => {
                let Some(Value::String(before)) = old else { panic!("APPEND to no string") };
                let tail = self.text();
                Value::String([&before[..], &tail[..]].concat().into())
            }
            OBJ => {
                let object = Obj::object();
                for _ in 0..self.u32() {
                    let key = self.text();
                    let value = self.value(Reader::member(old, &key).as_ref());
                    devryan_client_engine::js::set(&object, key, value);
                }
                Value::Object(object)
            }
            OBJ_PATCH => {
                let Some(Value::Object(before)) = old else { panic!("OBJ_PATCH of no object") };
                let object = Obj::new(Kind::Object(Proto::Object), before.borrow().props.clone());
                for _ in 0..self.u32() {
                    let key = self.text();
                    if self.bytes[self.at] == DELETE {
                        self.at += 1;
                        devryan_client_engine::js::delete(&object, &key);
                    } else {
                        let value = self.value(Reader::member(old, &key).as_ref());
                        devryan_client_engine::js::set(&object, key, value);
                    }
                }
                Value::Object(object)
            }
            OBJ_EDIT => {
                // On the previous object itself, as the loader does.
                let Some(Value::Object(object)) = old else { panic!("OBJ_EDIT of no object") };
                for _ in 0..self.u32() {
                    let key = self.text();
                    if self.bytes[self.at] == DELETE {
                        self.at += 1;
                        devryan_client_engine::js::delete(object, &key);
                    } else {
                        let value = self.value(Reader::member(old, &key).as_ref());
                        devryan_client_engine::js::set(object, key, value);
                    }
                }
                Value::Object(object.clone())
            }
            ARR => {
                let items = (0..self.u32()).map(|_| self.value(None)).collect();
                Value::Object(Obj::array(items))
            }
            // The loader rebuilds the list in place; here a new list holds the same members.
            ARR_PATCH | ARR_EDIT => {
                let before = old.and_then(Value::as_object).and_then(Obj::present_elements).expect("ARR_PATCH of no array");
                let length = self.u32() as usize;
                let mut items = Vec::new();
                while items.len() < length {
                    match self.u8() {
                        RUN => {
                            let (start, count) = (self.u32() as usize, self.u32() as usize);
                            items.extend_from_slice(&before[start..start + count]);
                        }
                        ITEM => {
                            let from = self.u32();
                            let relative = (from != NONE).then(|| before[from as usize].clone());
                            items.push(self.value(relative.as_ref()));
                        }
                        other => panic!("tag {other} in an array patch"),
                    }
                }
                Value::Object(Obj::array(items))
            }
            other => panic!("tag {other}"),
        }
    }
}

fn read(bytes: &[u8], old: Option<&Value>) -> Value {
    let mut reader = Reader { bytes, at: 0 };
    let value = reader.value(old);
    assert_eq!(reader.at, bytes.len(), "the patch is read to its end");
    value
}

fn json(value: &Value) -> String {
    String::from_utf16_lossy(&json_stringify(value).unwrap().unwrap())
}

fn event(text: &str) -> Value {
    parse(text.as_bytes()).unwrap()
}

fn member(value: &Value, key: &str) -> Value {
    devryan_client_engine::js::get_opt(value, key)
}

fn index(value: &Value, at: usize) -> Value {
    value.as_object().and_then(Obj::present_elements).expect("an array")[at].clone()
}

fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Object(left), Value::Object(right)) => left.same(right),
        _ => false,
    }
}

const STATE: &str = r#"{"session":[],"session_status":{},"session_diff":{},"todo":{},"permission":{},"question":{},"lsp":[],"session_user_activity":{},"revert_transaction":{},"message":{},"part":{}}"#;

/// A shell and its mirror, the mirror moved by patches only.
struct Pair {
    shell: Shell,
    mirror: Value,
    visible: Option<patch::Visible>,
}

impl Pair {
    fn new() -> Pair {
        let state = event(STATE);
        let mut out = Vec::new();
        let visible = patch::write_state_patch(&mut out, &state, None).unwrap();
        let mirror = read(&out, None);
        Pair {
            shell: Shell::new(state.clone()),
            mirror,
            visible: Some(visible),
        }
    }

    fn sync(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        self.visible = Some(patch::write_state_patch(&mut out, &self.shell.committed, self.visible.take()).unwrap());
        if !out.is_empty() {
            self.mirror = read(&out, Some(&self.mirror));
        }
        assert_eq!(json(&self.mirror), json(&self.shell.committed));
        out
    }

    fn apply(&mut self, text: &str) -> Vec<u8> {
        self.shell.apply(&event(text), 1_770_000_000_000.0).unwrap();
        self.shell.commit_batch();
        self.sync()
    }
}

const SESSION: &str = "ses_1";

fn message(id: &str, created: u32) -> String {
    format!(r#"{{"type":"message.updated","properties":{{"info":{{"id":"{id}","sessionID":"{SESSION}","role":"assistant","time":{{"created":{created}}}}}}}}}"#)
}

fn part(message: &str, id: &str, text: &str) -> String {
    format!(
        r#"{{"type":"message.part.updated","properties":{{"part":{{"id":"{id}","sessionID":"{SESSION}","messageID":"{message}","type":"text","text":"{text}","time":{{"start":1}}}}}}}}"#
    )
}

fn delta(message: &str, id: &str, text: &str) -> String {
    format!(
        r#"{{"type":"message.part.delta","properties":{{"sessionID":"{SESSION}","messageID":"{message}","partID":"{id}","field":"text","delta":"{text}"}}}}"#
    )
}

#[test]
fn the_mirror_follows_the_engine_and_keeps_what_the_engine_kept() {
    let mut pair = Pair::new();
    pair.apply(&format!(
        r#"{{"type":"session.status","properties":{{"sessionID":"{SESSION}","status":{{"type":"busy"}}}}}}"#
    ));
    pair.apply(&message("msg_1", 10));
    pair.apply(&part("msg_1", "prt_1", "first"));
    pair.apply(&message("msg_2", 20));
    pair.apply(&part("msg_2", "prt_2", ""));
    let before = pair.mirror.clone();
    for token in [
        "The ",
        "streamed ",
        "reply ",
        "grows ",
        "past ",
        "thirty-two ",
        "units ",
        "and ",
        "then ",
        "some",
    ] {
        pair.apply(&delta("msg_2", "prt_2", token));
    }
    let after = pair.mirror.clone();
    // The first message's parts and both message records are the same objects as before the stream.
    let (parts_before, parts_after) = (member(&member(&before, "part"), "msg_1"), member(&member(&after, "part"), "msg_1"));
    assert!(same(&parts_before, &parts_after));
    assert!(same(&member(&before, "message"), &member(&after, "message")));
    // The streamed part is a new object around the same `time`.
    let (streamed_before, streamed_after) = (
        index(&member(&member(&before, "part"), "msg_2"), 0),
        index(&member(&member(&after, "part"), "msg_2"), 0),
    );
    assert!(!same(&streamed_before, &streamed_after));
    assert!(same(&member(&streamed_before, "time"), &member(&streamed_after, "time")));
    assert!(member(&streamed_after, "text").is_str("The streamed reply grows past thirty-two units and then some"));
}

#[test]
fn a_long_text_travels_as_its_new_tail() {
    let mut pair = Pair::new();
    pair.apply(&message("msg_1", 10));
    pair.apply(&part("msg_1", "prt_1", "A reply that is longer than thirty-two units"));
    let written = pair.apply(&delta("msg_1", "prt_1", "TAIL"));
    assert!(
        written.windows(5).any(|window| window == [APPEND, 8, 0, 0, 0]),
        "the delta is an APPEND of 4 bytes"
    );
    assert!(
        !written.windows(7).any(|window| window == b"A reply"),
        "the patch does not carry the text before the tail"
    );
}

#[test]
fn a_lone_surrogate_survives_the_trip() {
    let mut pair = Pair::new();
    pair.apply(&message("msg_1", 10));
    pair.apply(&part("msg_1", "prt_1", "half \\ud83d"));
    let text = member(&index(&member(&member(&pair.mirror, "part"), "msg_1"), 0), "text");
    let units: &Str = text.as_str().unwrap();
    assert_eq!(units.last().copied(), Some(0xd83d));
}

#[test]
fn messages_are_inserted_in_order_with_the_others_kept() {
    let mut pair = Pair::new();
    for (id, created) in [("msg_1", 10), ("msg_3", 30), ("msg_4", 40)] {
        pair.apply(&message(id, created));
    }
    let before = member(&member(&pair.mirror, "message"), SESSION);
    pair.apply(&message("msg_2", 20));
    let after = member(&member(&pair.mirror, "message"), SESSION);
    let ids: Vec<String> = (0..4)
        .map(|at| String::from_utf16_lossy(member(&index(&after, at), "id").as_str().unwrap()))
        .collect();
    assert_eq!(ids, ["msg_1", "msg_2", "msg_3", "msg_4"]);
    for (old, new) in [(0, 0), (1, 2), (2, 3)] {
        assert!(same(&index(&before, old), &index(&after, new)), "message {old} kept as {new}");
    }
}

#[test]
fn deleted_and_re_added_keys_keep_the_engine_order() {
    let mut out = Vec::new();
    let old = event(r#"{"a":1,"b":{"x":1},"c":3}"#);
    let new = event(r#"{"a":1,"c":4,"b":2}"#);
    patch::write_patch(&mut out, &new, &old).unwrap();
    let rebuilt = read(&out, Some(&old));
    assert_eq!(json(&rebuilt), r#"{"a":1,"c":4,"b":2}"#);
    let new = event(r#"{"c":3,"d":5}"#);
    patch::write_patch(&mut out, &new, &old).unwrap();
    assert_eq!(json(&read(&out, Some(&old))), r#"{"c":3,"d":5}"#);
}

#[test]
fn a_value_the_patch_does_not_carry_is_refused() {
    let map = Value::Object(Obj::new(Kind::Map(Vec::new()), Default::default()));
    let mut out = Vec::new();
    assert!(patch::write_value(&mut out, &map).is_err());
}

#[test]
fn the_draft_copies_only_what_the_event_writes() {
    let state = event(STATE);
    let draft = create_event_draft(&state, &event(&delta("m", "p", "x")), None);
    assert!(!same(&member(&state, "part"), &member(&draft, "part")));
    assert!(same(&member(&state, "message"), &member(&draft, "message")));
    let owned = member(&draft, "part");
    let again = create_event_draft(&draft, &event(&delta("m", "p", "y")), Some(&owned));
    assert!(same(&member(&again, "part"), &owned), "a batch's owned part map is reused");
}

/// The planted difference named by `CLIENT_ENGINE_PLANT` turned on for the process (how the shell's plant is scored:
/// a test here must fail with it).
fn planted() {
    if let Ok(id) = std::env::var("CLIENT_ENGINE_PLANT") {
        let _ = devryan_client_engine::plant::activate(&id);
    }
}

#[test]
fn completing_an_assistant_message_copies_the_part_map_it_normalizes() {
    // `message.updated` normalizes the completed assistant's stored parts into `part` (X6c-0): into a copy, so the
    // committed state before it keeps its map and records.
    planted();
    let mut pair = Pair::new();
    pair.apply(&format!(
        r#"{{"type":"session.status","properties":{{"sessionID":"{SESSION}","status":{{"type":"busy"}}}}}}"#
    ));
    pair.apply(&message("msg_1", 10));
    pair.apply(&part(
        "msg_1",
        "prt_1",
        r#"before\nSkipped malformed tool call \"edit\": Invalid arguments for tool \"edit\": missing required: old_string."#,
    ));
    let parts = member(&pair.shell.committed, "part");
    let record = member(&parts, "msg_1");
    let draft = create_event_draft(&pair.shell.committed, &event(&message("msg_1", 10)), None);
    assert!(!same(&member(&draft, "part"), &parts), "the draft of a message.updated copies part");
    pair.apply(&format!(
        r#"{{"type":"message.updated","properties":{{"info":{{"id":"msg_1","sessionID":"{SESSION}","role":"assistant","finish":"stop","time":{{"created":10,"completed":11}}}}}}}}"#
    ));
    assert!(!same(&member(&pair.shell.committed, "part"), &parts), "a new part map");
    assert!(same(&member(&parts, "msg_1"), &record), "the previous map keeps its record");
    assert!(member(&index(&member(&member(&pair.shell.committed, "part"), "msg_1"), 0), "text").is_str("before"));
}

#[test]
fn the_queue_coalesces_deltas_of_one_part_and_respects_snapshots() {
    let mut queue = Queue::default();
    assert_eq!(queue.enqueue(event(&delta("m", "p", "Hello "))).unwrap(), (true, false));
    queue.enqueue(event(&delta("m", "p", "world"))).unwrap();
    assert_eq!(queue.len(), 1);
    queue.enqueue(event(&part("m", "p", "Hello world"))).unwrap();
    queue.enqueue(event(&delta("m", "p", "!"))).unwrap();
    let events = queue.take();
    assert_eq!(events.len(), 3, "a delta after a queued snapshot gets its own slot");
    assert!(member(&member(&events[0], "properties"), "delta").is_str("Hello world"));
    assert!(queue.is_empty());
}

#[test]
fn the_batch_commits_only_parts() {
    let mut pair = Pair::new();
    pair.apply(&format!(
        r#"{{"type":"session.status","properties":{{"sessionID":"{SESSION}","status":{{"type":"busy"}}}}}}"#
    ));
    pair.apply(&message("msg_1", 10));
    pair.apply(&part("msg_1", "prt_1", "a"));
    let committed = pair.shell.committed.clone();
    pair.shell.apply(&event(&delta("msg_1", "prt_1", "b")), 0.0).unwrap();
    assert!(same(&pair.shell.committed, &committed), "a batched delta waits for the commit");
    pair.shell.commit_batch();
    assert!(!same(&pair.shell.committed, &committed));
    assert!(same(&member(&pair.shell.committed, "message"), &member(&committed, "message")));
    pair.sync();
}

#[test]
fn a_slice_written_in_place_reaches_the_mirror_and_keeps_its_identity() {
    // `createEventDraft` copies the slices an event's case writes; the reducer can still write into another one (a
    // completed assistant message normalizes its parts into `part`), so the engine's slice keeps its identity.
    let state = event(r#"{"message":{},"part":{"msg_1":[1]}}"#);
    let mut out = Vec::new();
    let visible = patch::write_state_patch(&mut out, &state, None).unwrap();
    let mirror = read(&out, None);
    let mirror_parts = member(&mirror, "part");
    let next = Value::Object(Obj::object());
    devryan_client_engine::js::set(next.as_object().unwrap(), s("message"), Value::Object(Obj::object()));
    let parts = member(&state, "part");
    devryan_client_engine::js::set(next.as_object().unwrap(), s("part"), parts.clone());
    devryan_client_engine::js::set(parts.as_object().unwrap(), s("msg_1"), Value::Object(Obj::array(vec![Value::Number(2.0)])));
    let visible = patch::write_state_patch(&mut out, &next, Some(visible)).unwrap();
    assert!(out.contains(&OBJ_EDIT), "written as an edit of the mirror's own slice");
    let mirror = read(&out, Some(&mirror));
    assert_eq!(json(&mirror), r#"{"message":{},"part":{"msg_1":[2]}}"#);
    assert!(same(&member(&mirror, "part"), &mirror_parts), "the mirror's slice is the same object");
    // Nothing changed since: an empty patch.
    patch::write_state_patch(&mut out, &next, Some(visible)).unwrap();
    assert!(out.is_empty());
}

#[test]
fn a_streamed_delta_is_patched_from_the_journal_alone() {
    let mut pair = Pair::new();
    pair.apply(&format!(
        r#"{{"type":"session.status","properties":{{"sessionID":"{SESSION}","status":{{"type":"busy"}}}}}}"#
    ));
    for at in 0..20 {
        pair.apply(&message(&format!("msg_{at:02}"), 10 + at));
        pair.apply(&part(&format!("msg_{at:02}"), &format!("prt_{at:02}"), "x"));
    }
    let before = patch::journaled_patches();
    for token in ["one ", "two ", "three"] {
        pair.apply(&delta("msg_19", "prt_19", token));
    }
    // Each delta's `part` patch came from the journal (and, under test, equalled the member-by-member one).
    assert!(patch::journaled_patches() >= before + 3, "the journal named the changed key");
    assert!(member(&index(&member(&member(&pair.mirror, "part"), "msg_19"), 0), "text").is_str("xone two three"));
}

#[test]
fn a_copy_made_before_the_last_patch_is_compared_member_by_member() {
    // The batch's staged part map is a copy made before a patch the mirror took in between (a binding that patches
    // after every event); what was written to it before that patch must still reach the mirror at the commit.
    let mut pair = Pair::new();
    pair.apply(&format!(
        r#"{{"type":"session.status","properties":{{"sessionID":"{SESSION}","status":{{"type":"busy"}}}}}}"#
    ));
    for at in 1..=2 {
        pair.apply(&message(&format!("msg_{at}"), 10 * at));
        pair.apply(&part(&format!("msg_{at}"), &format!("prt_{at}"), "x"));
    }
    pair.shell.apply(&event(&delta("msg_1", "prt_1", "first")), 0.0).unwrap();
    pair.sync();
    pair.shell.apply(&event(&delta("msg_2", "prt_2", "second")), 0.0).unwrap();
    pair.shell.commit_batch();
    pair.sync();
    assert!(member(&index(&member(&member(&pair.mirror, "part"), "msg_1"), 0), "text").is_str("xfirst"));
    assert!(member(&index(&member(&member(&pair.mirror, "part"), "msg_2"), 0), "text").is_str("xsecond"));
}

#[test]
fn a_key_deleted_and_set_again_in_a_journaled_slice_moves_last_in_the_mirror() {
    let state = event(r#"{"message":{},"part":{"a":[1],"b":[2],"c":[3]}}"#);
    let mut out = Vec::new();
    let visible = patch::write_state_patch(&mut out, &state, None).unwrap();
    let mirror = read(&out, None);
    // The shell's draft: a copy of the slice (sharing its journal), one key deleted and set again.
    let parts = member(&state, "part");
    let copy = Obj::new(Kind::Object(Proto::Object), parts.as_object().unwrap().borrow().props.clone());
    devryan_client_engine::js::delete(&copy, &s("a"));
    devryan_client_engine::js::set(&copy, s("a"), Value::Object(Obj::array(vec![Value::Number(9.0)])));
    let next = Value::Object(Obj::object());
    devryan_client_engine::js::set(next.as_object().unwrap(), s("message"), member(&state, "message"));
    devryan_client_engine::js::set(next.as_object().unwrap(), s("part"), Value::Object(copy));
    patch::write_state_patch(&mut out, &next, Some(visible)).unwrap();
    let mirror = read(&out, Some(&mirror));
    assert_eq!(json(&mirror), r#"{"message":{},"part":{"b":[2],"c":[3],"a":[9]}}"#);
}

#[test]
fn a_long_one_byte_text_is_written_from_its_bytes_and_stays_narrow_in_the_engine() {
    let mut pair = Pair::new();
    pair.apply(&message("msg_1", 10));
    // One byte per unit, ASCII and not (two UTF-8 bytes each), past the length kept narrow.
    let output = "caf\u{e9} na\u{ef}ve \u{ff}\u{a0}".repeat(12);
    let tool = |output: &str| {
        format!(
            r#"{{"type":"message.part.updated","properties":{{"part":{{"id":"prt_1","sessionID":"{SESSION}","messageID":"msg_1","type":"tool","callID":"call_1","tool":"bash","state":{{"status":"completed","output":"{output}"}}}}}}}}"#
        )
    };
    let engine_output = |pair: &Pair| member(&member(&index(&member(&member(&pair.shell.committed, "part"), "msg_1"), 0), "state"), "output");
    pair.shell.apply(&event(&tool(&output)), 1_770_000_000_000.0).unwrap();
    pair.shell.commit_batch();
    let mut written = Vec::new();
    pair.visible = Some(patch::write_state_patch(&mut written, &pair.shell.committed, pair.visible.take()).unwrap());
    assert!(engine_output(&pair).as_str().unwrap().is_narrow(), "writing the patch read the string in place");
    let tagged: Vec<u8> = [&[STR][..], &((output.len() as u32) << 1).to_le_bytes(), output.as_bytes()].concat();
    assert!(
        written.windows(tagged.len()).any(|window| window == tagged),
        "the text is STR and its UTF-8 bytes"
    );
    pair.mirror = read(&written, Some(&pair.mirror));
    let mirrored = member(&member(&index(&member(&member(&pair.mirror, "part"), "msg_1"), 0), "state"), "output");
    assert_eq!(String::from_utf16_lossy(mirrored.as_str().unwrap()), output);
    // A longer output that extends it travels as its tail, the engine's strings still narrow.
    let longer = format!("{output}\u{e8}tape suivante");
    pair.shell.apply(&event(&tool(&longer)), 1_770_000_000_000.0).unwrap();
    pair.shell.commit_batch();
    let mut written = Vec::new();
    pair.visible = Some(patch::write_state_patch(&mut written, &pair.shell.committed, pair.visible.take()).unwrap());
    assert!(
        engine_output(&pair).as_str().unwrap().is_narrow(),
        "the APPEND check read both strings in place"
    );
    let tail = "\u{e8}tape suivante";
    let tagged: Vec<u8> = [&[APPEND][..], &((tail.len() as u32) << 1).to_le_bytes(), tail.as_bytes()].concat();
    assert!(
        written.windows(tagged.len()).any(|window| window == tagged),
        "the tail is an APPEND of its UTF-8 bytes"
    );
    pair.mirror = read(&written, Some(&pair.mirror));
    assert_eq!(json(&pair.mirror), json(&pair.shell.committed));
}
