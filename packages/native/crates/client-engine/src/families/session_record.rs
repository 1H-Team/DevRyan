//! The session-record helpers the reducer inlines (family `reducer`, package C3): `sync/display-session.ts` (the
//! decode boundary and the lifecycle facts), `sync/session-recency.ts` (recency, lifecycle merges, structural
//! equality), `lib/sessionTitles.ts` (`isPlaceholderSessionTitle`, `mergeSessionPreservingMeaningfulTitle`) and
//! `isManagedTaskPlaceholderSession` with `formatManagedTaskDisplayName` of `@devryan/orchestration-runtime`
//! (`contract.js`). The regular expressions are matched by hand over UTF-16 code units (their letters are ASCII and
//! case-insensitive without the `u` flag, so only ASCII letters fold; `\s` is JavaScript white space and line
//! terminators; `\d` ASCII digits). Logic after `packages/native/ported/event-reducer-rs` (its `recency` and `titles`
//! modules), on this engine's values: lone surrogates are kept, never replaced.

use crate::js::string::{is_space, to_lower_case, trim};
use crate::js::{Js, Kind, Obj, Str, Value, array_index, error, get, get_opt, math_max, member, own_keys, s, spread, strict_equals, truthy, type_of};
use crate::plant;

// ------------------------------------------------------------------ display-session

/// `isRecord(value)`: an object that is no array (a function is none either: `typeof` is `"function"`).
pub(crate) fn is_record(value: &Value) -> bool {
    matches!(value, Value::Object(object) if !object.is_function() && !object.is_array())
}

fn is_lifecycle_timestamp(value: &Value) -> bool {
    matches!(value, Value::Number(number) if number.is_finite() && *number >= 0.0)
}

fn is_outcome(value: &Value) -> bool {
    value.is_str("succeeded") || value.is_str("failed") || value.is_str("interrupted")
}

fn non_empty_text(value: &Value) -> bool {
    matches!(value, Value::String(text) if !text.is_empty())
}

fn is_fork(value: &Value) -> Js<bool> {
    if !is_record(value) || !non_empty_text(&get(value, "sessionID", "value.sessionID")?) {
        return Ok(false);
    }
    let boundary = get(value, "boundary", "value.boundary")?;
    if !is_record(&boundary) {
        return Ok(false);
    }
    let kind = get(&boundary, "type", "boundary.type")?;
    Ok((kind.is_str("before") || kind.is_str("through")) && non_empty_text(&get(&boundary, "messageID", "boundary.messageID")?))
}

/// The record identity every session consumer relies on: a non-empty id and a time object.
fn is_session_record(value: &Value) -> Js<bool> {
    Ok(is_record(value) && non_empty_text(&get(value, "id", "value.id")?) && is_record(&get(value, "time", "value.time")?))
}

/// `SessionLifecycle`: the valid lifecycle facts of a record.
#[derive(Clone, Default)]
pub(crate) struct Lifecycle {
    busy: Option<f64>,
    idle: Option<f64>,
    viewed: Option<f64>,
    outcome: Option<Value>,
    fork: Option<Value>,
}

fn timestamp(value: Value) -> Option<f64> {
    if is_lifecycle_timestamp(&value) { value.as_number() } else { None }
}

pub(crate) fn read_session_lifecycle(session: &Value) -> Js<Lifecycle> {
    let time = get(session, "time", "session.time")?;
    let outcome = get(session, "outcome", "session.outcome")?;
    let fork = get(session, "fork", "session.fork")?;
    Ok(Lifecycle {
        busy: timestamp(get_opt(&time, "busy")),
        idle: timestamp(get_opt(&time, "idle")),
        viewed: if plant::on("reducer-viewed-unread") {
            None
        } else {
            timestamp(get_opt(&time, "viewed"))
        },
        outcome: is_outcome(&outcome).then_some(outcome),
        fork: if is_fork(&fork)? { Some(fork) } else { None },
    })
}

fn has_invalid_lifecycle_field(session: &Value) -> Js<bool> {
    let outcome = get(session, "outcome", "session.outcome")?;
    let fork = get(session, "fork", "session.fork")?;
    if (!matches!(outcome, Value::Undefined) && !is_outcome(&outcome)) || (!matches!(fork, Value::Undefined) && !is_fork(&fork)?) {
        return Ok(true);
    }
    let time = get(session, "time", "session.time")?;
    if !is_record(&time) {
        return Ok(false);
    }
    Ok(["busy", "idle", "viewed"].into_iter().any(|key| {
        let value = get_opt(&time, key);
        !matches!(value, Value::Undefined) && !is_lifecycle_timestamp(&value)
    }))
}

fn same_fork(left: &Option<Value>, right: &Option<Value>) -> Js<bool> {
    Ok(match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => {
            if strict_equals(left, right) {
                return Ok(true);
            }
            let (left_boundary, right_boundary) = (get(left, "boundary", "left.boundary")?, get(right, "boundary", "right.boundary")?);
            strict_equals(&get(left, "sessionID", "left.sessionID")?, &get(right, "sessionID", "right.sessionID")?)
                && strict_equals(
                    &get(&left_boundary, "type", "left.boundary.type")?,
                    &get(&right_boundary, "type", "right.boundary.type")?,
                )
                && strict_equals(
                    &get(&left_boundary, "messageID", "left.boundary.messageID")?,
                    &get(&right_boundary, "messageID", "right.boundary.messageID")?,
                )
        }
        _ => false,
    })
}

fn same_session_lifecycle(left: &Lifecycle, right: &Lifecycle) -> Js<bool> {
    let outcome = match (&left.outcome, &right.outcome) {
        (None, None) => true,
        (Some(a), Some(b)) => strict_equals(a, b),
        _ => false,
    };
    Ok(left.busy == right.busy && left.idle == right.idle && left.viewed == right.viewed && outcome && same_fork(&left.fork, &right.fork)?)
}

/// `withSessionLifecycle(session, lifecycle)`: `session` itself when nothing changes.
pub(crate) fn with_session_lifecycle(session: &Value, lifecycle: &Lifecycle) -> Js {
    if !has_invalid_lifecycle_field(session)? && same_session_lifecycle(&read_session_lifecycle(session)?, lifecycle)? {
        return Ok(session.clone());
    }
    let time = spread(&get(session, "time", "session.time")?);
    for (key, value) in [("busy", lifecycle.busy), ("idle", lifecycle.idle), ("viewed", lifecycle.viewed)] {
        match value {
            None => {
                time.borrow_mut().props.remove(&s(key));
            }
            Some(value) => time.borrow_mut().props.set(s(key), Value::Number(value)),
        }
    }
    let next = spread(session);
    next.borrow_mut().props.set(s("time"), Value::Object(time));
    for (key, value) in [("outcome", &lifecycle.outcome), ("fork", &lifecycle.fork)] {
        match value {
            None => {
                next.borrow_mut().props.remove(&s(key));
            }
            Some(value) => next.borrow_mut().props.set(s(key), value.clone()),
        }
    }
    Ok(Value::Object(next))
}

/// `decodeDisplaySession(value)`: `null` for a value without a session identity.
fn decode_display_session(value: &Value) -> Js {
    if !is_session_record(value)? {
        return Ok(Value::Null);
    }
    if !has_invalid_lifecycle_field(value)? || plant::on("reducer-invalid-lifecycle-kept") {
        return Ok(value.clone());
    }
    with_session_lifecycle(value, &read_session_lifecycle(value)?)
}

/// `decodeSessionEventInfo(properties)`.
pub(crate) fn decode_session_event_info(properties: &Value) -> Js {
    if !is_record(properties) {
        return Ok(Value::Null);
    }
    decode_display_session(&get(properties, "info", "properties.info")?)
}

// ------------------------------------------------------------------ session-recency

fn finite_timestamp(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) if number.is_finite() => Some(*number),
        _ => None,
    }
}

fn session_recency(session: &Value) -> Js<Option<f64>> {
    let time = get(session, "time", "session.time")?;
    Ok(finite_timestamp(&get_opt(&time, "updated")).or_else(|| finite_timestamp(&get_opt(&time, "created"))))
}

/// `isStrictlyOlderSession(incoming, current)`: missing timestamps are incomparable.
pub(crate) fn is_strictly_older_session(incoming: &Value, current: &Value) -> Js<bool> {
    let (incoming_time, current_time) = (session_recency(incoming)?, session_recency(current)?);
    Ok(match (incoming_time, current_time) {
        (Some(incoming_time), Some(current_time)) if incoming_time != current_time => {
            if plant::on("reducer-older-session-accepted") {
                false
            } else {
                incoming_time < current_time
            }
        }
        _ => false,
    })
}

fn max_defined(left: Option<f64>, right: Option<f64>) -> Option<f64> {
    match (left, right) {
        (None, right) => right,
        (left, None) => left,
        (Some(left), Some(right)) => Some(math_max(left, right)),
    }
}

fn resolve_session_lifecycle(current: &Value, incoming: &Value) -> Js<Lifecycle> {
    let left = read_session_lifecycle(current)?;
    let right = read_session_lifecycle(incoming)?;
    let incoming_idle_wins = match (left.idle, right.idle) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(left), Some(right)) => right > left,
    };
    let pair = if incoming_idle_wins { &right } else { &left };
    let outcome = if left.idle.is_none() && right.idle.is_none() {
        left.outcome.clone().or_else(|| right.outcome.clone())
    } else {
        pair.outcome.clone()
    };
    Ok(Lifecycle {
        busy: max_defined(left.busy, right.busy),
        idle: pair.idle,
        viewed: max_defined(left.viewed, right.viewed),
        outcome,
        fork: left.fork.clone().or_else(|| right.fork.clone()),
    })
}

/// `mergeSessionLifecycle(current, incoming)`.
pub(crate) fn merge_session_lifecycle(current: &Value, incoming: &Value) -> Js {
    if !truthy(current) || plant::on("reducer-lifecycle-not-merged") {
        return Ok(incoming.clone());
    }
    with_session_lifecycle(incoming, &resolve_session_lifecycle(current, incoming)?)
}

/// `retainSessionLifecycle(retained, rejected)`.
pub(crate) fn retain_session_lifecycle(retained: &Value, rejected: &Value) -> Js {
    with_session_lifecycle(retained, &resolve_session_lifecycle(retained, rejected)?)
}

/// How deep `structurallyEqual` recurses before this engine gives up (a cycle recurses until the JavaScript
/// engine's stack is exhausted, a RangeError; no recorded record is anywhere near this deep).
const EQUALITY_DEPTH: usize = 1_000;

fn object_is(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => (a.is_nan() && b.is_nan()) || (a == b && a.is_sign_negative() == b.is_sign_negative()),
        _ => strict_equals(left, right),
    }
}

/// `Object.hasOwn(object, key)` for an object.
pub(crate) fn has_own(object: &Obj, key: &[u16]) -> bool {
    let data = object.borrow();
    if let Kind::Array { elements, .. } = &data.kind {
        if key.iter().copied().eq("length".encode_utf16()) {
            return true;
        }
        if let Some(index) = array_index(key) {
            return elements.has(index);
        }
    }
    if let Kind::Error { cause, .. } = &data.kind
        && (key.iter().copied().eq("message".encode_utf16()) || (cause.is_some() && key.iter().copied().eq("cause".encode_utf16())))
    {
        return true;
    }
    data.props.has(key)
}

fn structurally_equal(left: &Value, right: &Value, depth: usize) -> Js<bool> {
    if object_is(left, right) {
        return Ok(true);
    }
    if !truthy(left) || !truthy(right) || type_of(left) != "object" || type_of(right) != "object" {
        return Ok(false);
    }
    if depth > EQUALITY_DEPTH {
        return Err(error("RangeError", "client-engine: a structural comparison this deep is not reproduced"));
    }
    let (Value::Object(left_object), Value::Object(right_object)) = (left, right) else {
        return Ok(false);
    };
    if left_object.is_array() || right_object.is_array() {
        let (Some(left_length), Some(right_length)) = (left_object.array_len(), right_object.array_len()) else {
            return Ok(false);
        };
        if left_length != right_length {
            return Ok(false);
        }
        // `every` visits the members the left array has (a hole is passed over), reading the right one's index.
        for (index, value) in left_object.present_elements_indexed() {
            let other = member(right, &s(&index.to_string())).unwrap_or(Value::Undefined);
            if !structurally_equal(&value, &other, depth + 1)? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    let left_keys = own_keys(left_object);
    let right_keys = own_keys(right_object);
    if left_keys.len() != right_keys.len() {
        return Ok(false);
    }
    for key in left_keys {
        if !has_own(right_object, &key) {
            return Ok(false);
        }
        let (a, b) = (member(left, &key).unwrap_or(Value::Undefined), member(right, &key).unwrap_or(Value::Undefined));
        if !structurally_equal(&a, &b, depth + 1)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `areSessionRecordsEqual(left, right)`.
pub(crate) fn are_session_records_equal(left: &Value, right: &Value) -> Js<bool> {
    if plant::on("reducer-equal-records-differ") {
        return Ok(false);
    }
    structurally_equal(left, right, 0)
}

// ------------------------------------------------------------------ sessionTitles

const DEFAULT_SESSION_TITLE: &str = "Untitled Session";

/// `value.replace(/\s+/g, " ").trim()`.
fn normalize_title_whitespace(value: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(value.len());
    let mut in_run = false;
    for unit in value {
        if is_space(*unit) {
            if !in_run {
                out.push(u16::from(b' '));
            }
            in_run = true;
        } else {
            out.push(*unit);
            in_run = false;
        }
    }
    trim(&out).to_vec()
}

/// Whether `text[at..]` starts with the ASCII literal, ASCII letters case-insensitive (a `/i` regular expression
/// without `u`: no non-ASCII unit folds to an ASCII letter).
fn ascii_ci_at(text: &[u16], at: usize, literal: &str) -> bool {
    let literal: Vec<u16> = literal.encode_utf16().collect();
    text.len() >= at + literal.len()
        && text[at..at + literal.len()].iter().zip(&literal).all(|(unit, want)| {
            let fold = |unit: u16| if (0x41..=0x5a).contains(&unit) { unit + 32 } else { unit };
            fold(*unit) == fold(*want)
        })
}

fn spaces_from(text: &[u16], at: usize) -> usize {
    text.get(at..).map_or(0, |rest| rest.iter().take_while(|unit| is_space(**unit)).count())
}

/// `/^cursor-acp\s+error\s*:/i.test(title.trim())`.
fn is_cursor_acp_error_title(title: &[u16]) -> bool {
    let text = trim(title);
    if !ascii_ci_at(text, 0, "cursor-acp") {
        return false;
    }
    let spaces = spaces_from(text, 10);
    if spaces == 0 || !ascii_ci_at(text, 10 + spaces, "error") {
        return false;
    }
    let at = 15 + spaces;
    text.get(at + spaces_from(text, at)) == Some(&u16::from(b':'))
}

/// `/^new session\s*-\s*\d{4}-\d{2}-\d{2}t\d{2}:\d{2}:\d{2}(?:\.\d+)?z$/i.test(title.trim())`.
fn is_generated_new_session_title(title: &[u16]) -> bool {
    let text = trim(title);
    if !ascii_ci_at(text, 0, "new session") {
        return false;
    }
    let mut at = 11 + spaces_from(text, 11);
    if text.get(at) != Some(&u16::from(b'-')) {
        return false;
    }
    at += 1;
    at += spaces_from(text, at);
    let digit = |unit: Option<&u16>| unit.is_some_and(|unit| (0x30..=0x39).contains(unit));
    for (count, after) in [(4, Some("-")), (2, Some("-")), (2, Some("t")), (2, Some(":")), (2, Some(":")), (2, None)] {
        for _ in 0..count {
            if !digit(text.get(at)) {
                return false;
            }
            at += 1;
        }
        if let Some(literal) = after {
            if !ascii_ci_at(text, at, literal) {
                return false;
            }
            at += 1;
        }
    }
    // `(?:\.\d+)?z$`: the fraction when it is there and a `z` ends the text after it, else `z` right here.
    if text.get(at) == Some(&u16::from(b'.')) {
        let digits = text[at + 1..].iter().take_while(|unit| (0x30..=0x39).contains(*unit)).count();
        if digits > 0 && at + 2 + digits == text.len() && ascii_ci_at(text, at + 1 + digits, "z") {
            return true;
        }
    }
    at + 1 == text.len() && ascii_ci_at(text, at, "z")
}

/// `/^<(?:!|--)[!-]*plan-+>$/i.test(title.replace(/\s+/g, ""))`.
fn is_plan_control_session_title(title: &[u16]) -> bool {
    let text: Vec<u16> = title.iter().copied().filter(|unit| !is_space(*unit)).collect();
    let (bang, dash) = (u16::from(b'!'), u16::from(b'-'));
    if text.first() != Some(&u16::from(b'<')) || text.last() != Some(&u16::from(b'>')) || text.len() < 2 {
        return false;
    }
    let run = text[1..].iter().take_while(|unit| **unit == bang || **unit == dash).count();
    let marks = &text[1..1 + run];
    if !(marks.first() == Some(&bang) || marks.starts_with(&[dash, dash])) {
        return false;
    }
    let at = 1 + run;
    if !ascii_ci_at(&text, at, "plan") || at + 4 > text.len() - 1 {
        return false;
    }
    let dashes = &text[at + 4..text.len() - 1];
    !dashes.is_empty() && dashes.iter().all(|unit| *unit == dash)
}

/// `isPlaceholderSessionTitle(title)`.
pub(crate) fn is_placeholder_session_title(title: &Value) -> bool {
    let normalized = match title {
        Value::String(text) => normalize_title_whitespace(text),
        _ => Vec::new(),
    };
    normalized.is_empty()
        || to_lower_case(&normalized) == to_lower_case(&s(DEFAULT_SESSION_TITLE))
        || (is_cursor_acp_error_title(&normalized) && !plant::on("reducer-cursor-error-title-meaningful"))
        || is_generated_new_session_title(&normalized)
        || is_plan_control_session_title(&normalized)
}

const MANAGED_TASK_INITIALISMS: [(&str, &str); 14] = [
    ("api", "API"),
    ("cli", "CLI"),
    ("css", "CSS"),
    ("html", "HTML"),
    ("http", "HTTP"),
    ("json", "JSON"),
    ("mcp", "MCP"),
    ("pdf", "PDF"),
    ("pr", "PR"),
    ("sdk", "SDK"),
    ("sse", "SSE"),
    ("ui", "UI"),
    ("url", "URL"),
    ("ux", "UX"),
];
const MANAGED_TASK_LOWERCASE_INTERNAL_WORDS: [&str; 18] = [
    "a", "an", "and", "as", "at", "but", "by", "for", "in", "nor", "of", "on", "or", "per", "the", "to", "via", "vs",
];

/// `unit.toUpperCase()` of one code unit (`charAt(0)`): full Unicode mapping; a lone surrogate maps to itself.
fn upper_unit(unit: u16) -> Vec<u16> {
    match char::from_u32(u32::from(unit)) {
        Some(character) => character.to_uppercase().collect::<String>().encode_utf16().collect(),
        None => vec![unit],
    }
}

fn is(text: &[u16], literal: &str) -> bool {
    text.iter().copied().eq(literal.encode_utf16())
}

/// `formatManagedTaskDisplayName(label)` for a string label (`toLocaleLowerCase` as `toLowerCase`: V8 outside the
/// tr, az and lt locales).
fn format_managed_task_display_name(label: &[u16]) -> Vec<u16> {
    let trimmed = trim(label);
    let mut dashes: Vec<u16> = Vec::with_capacity(trimmed.len());
    let mut in_run = false;
    for unit in trimmed {
        if *unit == u16::from(b'-') || *unit == u16::from(b'_') {
            if !in_run {
                dashes.push(u16::from(b' '));
            }
            in_run = true;
        } else {
            dashes.push(*unit);
            in_run = false;
        }
    }
    let normalized = normalize_title_whitespace(&dashes);
    if normalized.is_empty() {
        return Vec::new();
    }
    let all: Vec<&[u16]> = normalized.split(|unit| *unit == u16::from(b' ')).collect();
    let words: Vec<&[u16]> = all
        .iter()
        .enumerate()
        .filter(|(index, word)| *index == 0 || to_lower_case(word) != to_lower_case(all[index - 1]))
        .map(|(_, word)| *word)
        .collect();
    let count = words.len();
    let mut out: Vec<u16> = Vec::new();
    for (index, word) in words.iter().enumerate() {
        if index > 0 {
            out.push(u16::from(b' '));
        }
        let lowercase = to_lower_case(word);
        if let Some((_, initialism)) = MANAGED_TASK_INITIALISMS.iter().find(|(key, _)| is(&lowercase, key)) {
            out.extend(initialism.encode_utf16());
            continue;
        }
        if index > 0 && index < count - 1 && MANAGED_TASK_LOWERCASE_INTERNAL_WORDS.iter().any(|internal| is(&lowercase, internal)) && **word == lowercase[..] {
            out.extend_from_slice(&lowercase);
            continue;
        }
        if **word == lowercase[..] {
            if let Some(first) = word.first() {
                out.extend(upper_unit(*first));
                out.extend_from_slice(&word[1..]);
            }
        } else {
            out.extend_from_slice(word);
        }
    }
    out
}

fn text_of(value: &Value) -> Option<&Str> {
    value.as_str()
}

/// `isManagedTaskPlaceholderSession(session)` of `@devryan/orchestration-runtime`.
pub(crate) fn is_managed_task_placeholder_session(session: &Value) -> Js<bool> {
    if !is_record(session) {
        return Ok(false);
    }
    let (parent, agent, title) = (
        get(session, "parentID", "session.parentID")?,
        get(session, "agent", "session.agent")?,
        get(session, "title", "session.title")?,
    );
    let (Some(parent), Some(agent), Some(title)) = (text_of(&parent), text_of(&agent), text_of(&title)) else {
        return Ok(false);
    };
    if trim(parent).is_empty() || trim(agent).is_empty() {
        return Ok(false);
    }
    let trimmed = trim(title);
    if !ascii_ci_at(trimmed, 0, "managed") || !trimmed.get(7).is_some_and(|unit| is_space(*unit)) {
        return Ok(false);
    }
    let label: Vec<u16> = "Managed ".encode_utf16().chain(agent.iter().copied()).chain(" task".encode_utf16()).collect();
    Ok(to_lower_case(&normalize_title_whitespace(trimmed)) == to_lower_case(&format_managed_task_display_name(&label)))
}

/// `mergeSessionPreservingMeaningfulTitle(current, incoming)`.
pub(crate) fn merge_session_preserving_meaningful_title(current: &Value, incoming: &Value) -> Js {
    if !truthy(current)
        || is_placeholder_session_title(&get(current, "title", "current.title")?)
        || is_managed_task_placeholder_session(current)?
        || (!is_placeholder_session_title(&get(incoming, "title", "incoming.title")?) && !is_managed_task_placeholder_session(incoming)?)
        || plant::on("reducer-title-not-preserved")
    {
        return Ok(incoming.clone());
    }
    let next = spread(incoming);
    next.borrow_mut().props.set(s("title"), get(current, "title", "current.title")?);
    Ok(Value::Object(next))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn placeholder_titles_follow_the_regular_expressions() {
        for (title, placeholder) in [
            ("", true),
            ("  untitled   SESSION ", true),
            ("Cursor-ACP  Error :x", true),
            ("cursor-acperror:", false),
            ("New Session - 2026-01-02T03:04:05Z", true),
            ("new session-2026-01-02t03:04:05.123z", true),
            ("new session-2026-01-02t03:04:05.z", false),
            ("< ! plan -- >", true),
            ("<--plan->", true),
            ("<-plan->", false),
            ("<!plan>", false),
            ("A real title", false),
        ] {
            assert_eq!(is_placeholder_session_title(&Value::str(title)), placeholder, "{title:?}");
        }
        assert!(is_placeholder_session_title(&Value::Number(1.0)));
    }

    #[test]
    fn managed_task_names_are_formatted_as_the_runtime_formats_them() {
        assert_eq!(
            format_managed_task_display_name(&units("Managed  code-review_task")),
            units("Managed Code Review Task")
        );
        assert_eq!(
            format_managed_task_display_name(&units("managed api of the ui task")),
            units("Managed API of the UI Task")
        );
        assert_eq!(
            format_managed_task_display_name(&units("Managed builder builder task")),
            units("Managed Builder Task")
        );
        assert_eq!(format_managed_task_display_name(&units("managed ßeta task")), units("Managed SSeta Task"));
    }
}
