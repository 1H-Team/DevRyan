//! `packages/ui/src/lib/sessionChangeAttribution.ts` (family `session-change-attribution`, package C18): the files a
//! session's successful tool calls changed, projected from a directory store's state. The visible messages are the
//! session's up to its revert marker (`sync/message-order`'s `messagesBefore`, inlined); of each assistant message's
//! tool parts, those whose status `normalizeToolStatus` (a module port, the tool-status family's) makes `complete`,
//! `completed` or `done` count. A shell tool marks the session as changed without a path; a file tool adds every
//! candidate path it names (input and metadata keys, patch headers, file lists, file diffs) that lies inside the
//! directory, relative to it; a file tool with none is unattributed too. Nothing found hands back the module's one
//! frozen empty attribution (by identity, which the unit keeps). The state is read member by member, as the
//! TypeScript reads it: `state.message`, then `state.session`, then `state.part` once per assistant message, so on a
//! caller's port object (the session message loader's directory state) each read is an effect of the call.

use crate::ctx::Ctx;
use crate::js::regex::Literal;
use crate::js::string::{split_by, to_lower_case, trim};
use crate::js::{Js, Obj, Str, Value, get, iterate, member, not_an_object, s, strict_equals, to_property_key, truthy};
use crate::plant;

use super::message_order::messages_before;
use super::part_delta::string_method;
use super::session_record::is_record;

pub const EXPORTS: &[&str] = &["areSessionChangeAttributionsEqual", "projectSessionChangeAttribution"];
pub const PORTS: &[&str] = &["normalizeToolStatus"];

const FILE_MUTATION_TOOLS: &[&str] = &[
    "apply_patch",
    "create",
    "edit",
    "file_write",
    "multiedit",
    "str_replace",
    "str_replace_based_edit_tool",
    "write",
];
const UNATTRIBUTED_MUTATION_TOOLS: &[&str] = &["bash", "cmd", "powershell", "terminal"];
const SUCCESS_TOOL_STATUSES: &[&str] = &["complete", "completed", "done"];
const TOOL_NAME_ALIASES: &[(&str, &str)] = &[
    ("applypatch", "apply_patch"),
    ("apply_patch_tool", "apply_patch"),
    ("patch", "apply_patch"),
    ("file_patch", "apply_patch"),
    ("patch_file", "apply_patch"),
    ("apply_diff", "apply_patch"),
    ("edit_file", "edit"),
    ("file_edit", "edit"),
    ("write_file", "write"),
    ("create_file", "create"),
    ("oc_write", "write"),
    ("oc_edit", "edit"),
    ("oc_bash", "bash"),
    ("shell_command", "bash"),
    ("terminal_command", "bash"),
    ("run_command", "bash"),
    ("execute_command", "bash"),
    ("exec_command", "bash"),
    ("command", "bash"),
    ("shell", "bash"),
    ("sh", "bash"),
];
const PATH_KEYS: &[&str] = &[
    "filePath",
    "file_path",
    "targetFile",
    "target_file",
    "relativePath",
    "movePath",
    "path",
    "file",
    "filename",
];
const PATCH_KEYS: &[&str] = &["patch", "patchText", "diff", "changes"];

static PORT_SUFFIX: Literal = Literal::new(r":\d+$", "");
static CAMEL: Literal = Literal::new("([a-z0-9])([A-Z])", "g");
static SEPARATORS: Literal = Literal::new(r"[-\s]+", "g");
static TOOL_CALL_SUFFIX: Literal = Literal::new("_?tool_?call$", "");
static BACKSLASHES: Literal = Literal::new(r"\\", "g");
static TRAILING_SLASHES: Literal = Literal::new(r"\/+$", "");
static DOUBLE_SLASHES: Literal = Literal::new(r"\/{2,}", "g");
static DRIVE: Literal = Literal::new(r"^[a-zA-Z]:\/", "");
static DOT_SLASH: Literal = Literal::new(r"^\.\/", "");
static APPLY_PATCH_HEADER: Literal = Literal::new(r"^\*\*\* (?:Add|Delete|Update|Move to) File:\s+(.+?)\s*$", "");
static UNIFIED_HEADER: Literal = Literal::new(r"^(?:\+\+\+|---)\s+(?:[ab]\/)?(.+?)\s*$", "");

fn is(text: &[u16], word: &str) -> bool {
    text.iter().copied().eq(word.encode_utf16())
}

fn listed(list: &[&str], text: &[u16]) -> bool {
    list.iter().any(|item| is(text, item))
}

/// The module's `EMPTY_ATTRIBUTION`: `Object.freeze({ paths: Object.freeze([]), hasUnattributedMutations: false })`
/// (the freeze is no state of a Rust value; no recorded case writes to it).
pub fn empty_attribution() -> Value {
    Value::Object(Obj::object_from(vec![
        (s("paths"), Value::Object(Obj::array(Vec::new()))),
        (s("hasUnattributedMutations"), Value::Bool(false)),
    ]))
}

/// `normalizeToolName(value)`.
fn normalize_tool_name(value: &Value) -> Str {
    let Value::String(text) = value else { return s("") };
    let trimmed = trim(text);
    if trimmed.is_empty() {
        return s("");
    }
    let mut normalized: Str = PORT_SUFFIX.replace(trimmed, "");
    if normalized.contains(&u16::from(b'.')) && !plant::on("sca-dotted-name-kept") {
        // `normalized.split('.').filter(Boolean)`, its last item `?? normalized`.
        let parts: Vec<Str> = split_by(&normalized, &s(".")).into_iter().filter(|part| !part.is_empty()).collect();
        if let Some(last) = parts.last() {
            normalized = last.clone();
        }
    }
    let normalized = if plant::on("sca-camel-unsplit") {
        normalized
    } else {
        CAMEL.replace(&normalized, "$1_$2")
    };
    let normalized = SEPARATORS.replace(&normalized, "_");
    let normalized = to_lower_case(&normalized);
    let normalized = TOOL_CALL_SUFFIX.replace(&normalized, "");
    if plant::on("sca-aliases-ignored") {
        return normalized;
    }
    TOOL_NAME_ALIASES
        .iter()
        .find(|(alias, _)| is(&normalized, alias))
        .map_or(normalized, |(_, name)| s(name))
}

/// `normalizeDirectory(value)`: `value.trim()`, backslashes made slashes, trailing slashes dropped, `/` for nothing.
pub fn normalize_directory(value: &Value, expression: &str) -> Js<Str> {
    let text = string_method(value, "trim", expression)?;
    let normalized = BACKSLASHES.replace(trim(&text), "/");
    let normalized = TRAILING_SLASHES.replace(&normalized, "");
    Ok(if normalized.is_empty() { s("/") } else { normalized })
}

/// `normalizeCandidatePath(value, directory)`: the path relative to the directory, `None` (null) outside it.
fn normalize_candidate_path(value: &Value, directory: &Value) -> Js<Option<Str>> {
    let Value::String(text) = value else { return Ok(None) };
    let raw = BACKSLASHES.replace(trim(text), "/");
    let raw = DOUBLE_SLASHES.replace(&raw, "/");
    if raw.is_empty() {
        return Ok(None);
    }
    let base = normalize_directory(directory, "value.trim")?;
    let is_absolute = raw.first() == Some(&u16::from(b'/')) || DRIVE.test(&raw);
    let mut relative: Str = raw.clone();
    if is_absolute {
        let lower_raw = to_lower_case(&raw);
        let lower_base = if plant::on("sca-case-sensitive-base") {
            base.to_vec()
        } else {
            to_lower_case(&base)
        };
        if lower_raw == lower_base {
            return Ok(None);
        }
        // `!lowerRaw.startsWith(`${lowerBase}/`)`.
        let mut prefix = lower_base.clone();
        if !plant::on("sca-prefix-without-slash") {
            prefix.push(u16::from(b'/'));
        }
        if !lower_raw.starts_with(&prefix) {
            return Ok(None);
        }
        // `raw.slice(base.length + 1)`: by the length of the directory as written (not lower-cased).
        let start = (base.len() + 1).min(raw.len());
        relative = raw[start..].into();
    }
    let relative = DOT_SLASH.replace(&relative, "");
    let relative = TRAILING_SLASHES.replace(&relative, "");
    let dot_dot_slash = s("../");
    let inner_dot_dot = s("/../");
    if relative.is_empty()
        || is(&relative, ".")
        || (relative.starts_with(&dot_dot_slash) && !plant::on("sca-parent-paths-kept"))
        || crate::js::string::index_of(&relative, &inner_dot_dot).is_some()
    {
        return Ok(None);
    }
    Ok(Some(relative))
}

/// `collectRecordPathCandidates(record, target)`.
fn collect_record_path_candidates(record: &Value, target: &mut Vec<Value>) -> Js<()> {
    for key in PATH_KEYS {
        target.push(get(record, key, "record[key]")?);
    }
    Ok(())
}

/// `collectPatchPaths(value, target)`.
fn collect_patch_paths(value: &Value, target: &mut Vec<Value>) {
    let Value::String(text) = value else { return };
    for line in split_by(text, &s("\n")) {
        if let Some(found) = APPLY_PATCH_HEADER.regexp().match_first(&line)
            && let Some(path) = found.group(&line, 1)
            && !path.is_empty()
        {
            target.push(Value::String(path));
            continue;
        }
        if let Some(found) = UNIFIED_HEADER.regexp().match_first(&line)
            && let Some(path) = found.group(&line, 1)
            && !path.is_empty()
            && (!is(&path, "/dev/null") || plant::on("sca-dev-null-kept"))
        {
            target.push(Value::String(path));
        }
    }
}

/// `isRecord(x) ? x : fallback`.
fn record_or(value: Value, fallback: impl FnOnce() -> Js) -> Js {
    if is_record(&value) { Ok(value) } else { fallback() }
}

fn empty_record() -> Value {
    Value::Object(Obj::object())
}

fn is_array(value: &Value) -> bool {
    value.as_object().is_some_and(Obj::is_array)
}

/// `collectToolPathCandidates(part)` for a tool part.
fn collect_tool_path_candidates(part: &Value) -> Js<Vec<Value>> {
    let state = record_or(get(part, "state", "part.state")?, || Ok(empty_record()))?;
    let input = record_or(get(&state, "input", "state.input")?, || {
        record_or(get(part, "input", "partRecord.input")?, || Ok(empty_record()))
    })?;
    let metadata = record_or(get(&state, "metadata", "state.metadata")?, || {
        record_or(get(part, "metadata", "partRecord.metadata")?, || Ok(empty_record()))
    })?;
    let mut candidates = Vec::new();
    collect_record_path_candidates(&input, &mut candidates)?;
    if !plant::on("sca-metadata-paths-ignored") {
        collect_record_path_candidates(&metadata, &mut candidates)?;
    }
    for container in [&input, &metadata] {
        for key in PATCH_KEYS {
            collect_patch_paths(&get(container, key, "container[key]")?, &mut candidates);
        }
    }
    let files = get(&metadata, "files", "metadata.files")?;
    if is_array(&files) {
        for file in iterate(&files, "files")? {
            if !is_record(&file) {
                continue;
            }
            collect_record_path_candidates(&file, &mut candidates)?;
        }
    }
    let filediff = get(&metadata, "filediff", "metadata.filediff")?;
    if is_record(&filediff) {
        collect_record_path_candidates(&filediff, &mut candidates)?;
    }
    let results = get(&metadata, "results", "metadata.results")?;
    if is_array(&results) {
        for result in iterate(&results, "results")? {
            if !is_record(&result) {
                continue;
            }
            let filediff = get(&result, "filediff", "result.filediff")?;
            if !is_record(&filediff) {
                continue;
            }
            collect_record_path_candidates(&filediff, &mut candidates)?;
        }
    }
    Ok(candidates)
}

/// `isSuccessfulToolPart(part)` for a tool part: `normalizeToolStatus(part.state?.status)` through the port.
fn is_successful_tool_part(ctx: &mut Ctx<'_>, part: &Value) -> Js<bool> {
    let state = get(part, "state", "part.state")?;
    let status = if state.is_nullish() {
        Value::Undefined
    } else {
        get(&state, "status", "part.state.status")?
    };
    let status = ctx.port("normalizeToolStatus", &[status])?;
    if !truthy(&status) {
        return Ok(false);
    }
    let Value::String(status) = &status else { return Ok(false) };
    if plant::on("sca-done-not-success") && is(status, "done") {
        return Ok(false);
    }
    Ok(listed(SUCCESS_TOOL_STATUSES, status))
}

/// `state.<key>`: a member read of the state, an effect when it is a port object.
fn state_member(ctx: &mut Ctx<'_>, state: &Value, key: &str, expression: &str) -> Js {
    ctx.member(state, key, expression)
}

/// `base[key]` for a computed key value (the engine's TypeError on `null` and `undefined`).
fn index(base: &Value, key: &Value, expression: &str) -> Js {
    if base.is_nullish() {
        return Err(not_an_object(base, expression));
    }
    Ok(member(base, &to_property_key(key)?).unwrap_or(Value::Undefined))
}

/// `getVisibleMessages(state, sessionID)`.
fn visible_messages(ctx: &mut Ctx<'_>, state: &Value, session_id: &Value) -> Js {
    let messages_by_session = state_member(ctx, state, "message", "state.message")?;
    let messages = index(&messages_by_session, session_id, "state.message")?;
    let messages = if messages.is_nullish() {
        Value::Object(Obj::array(Vec::new()))
    } else {
        messages
    };
    let sessions = state_member(ctx, state, "session", "state.session")?;
    // `state.session.find((entry) => entry.id === sessionID)`.
    if sessions.is_nullish() {
        return Err(not_an_object(&sessions, "state.session.find"));
    }
    if !is_array(&sessions) {
        return Err(crate::js::error("TypeError", "client-engine: state.session.find on no array is not reproduced"));
    }
    let mut session = Value::Undefined;
    for entry in iterate(&sessions, "state.session")? {
        if strict_equals(&get(&entry, "id", "entry.id")?, session_id) {
            session = entry;
            break;
        }
    }
    let revert = if session.is_nullish() {
        Value::Undefined
    } else {
        get(&session, "revert", "session.revert")?
    };
    let revert_message_id = if revert.is_nullish() {
        Value::Undefined
    } else {
        get(&revert, "messageID", "session.revert.messageID")?
    };
    match &revert_message_id {
        Value::String(text) if !text.is_empty() && !plant::on("sca-revert-ignored") => messages_before(&messages, &revert_message_id),
        _ => Ok(messages),
    }
}

/// `projectSessionChangeAttribution(state, sessionID, directory)`; `empty` is the module's frozen empty attribution.
pub fn project(ctx: &mut Ctx<'_>, state: &Value, session_id: &Value, directory: &Value, empty: &Value) -> Js {
    if !truthy(session_id) || !truthy(directory) {
        return Ok(empty.clone());
    }
    let mut paths: Vec<Str> = Vec::new();
    let mut has_unattributed_mutations = false;
    for message in iterate(&visible_messages(ctx, state, session_id)?, "getVisibleMessages(state, sessionID)")? {
        if !get(&message, "role", "message.role")?.is_str("assistant") {
            continue;
        }
        let parts_by_message = state_member(ctx, state, "part", "state.part")?;
        let parts = index(&parts_by_message, &get(&message, "id", "message.id")?, "state.part")?;
        let parts = if parts.is_nullish() { Value::Object(Obj::array(Vec::new())) } else { parts };
        for part in iterate(&parts, "state.part[message.id]")? {
            if !get(&part, "type", "part.type")?.is_str("tool") || !is_successful_tool_part(ctx, &part)? {
                continue;
            }
            let tool = normalize_tool_name(&get(&part, "tool", "part.tool")?);
            if listed(UNATTRIBUTED_MUTATION_TOOLS, &tool) {
                has_unattributed_mutations = true;
                continue;
            }
            if !listed(FILE_MUTATION_TOOLS, &tool) {
                continue;
            }
            let mut attributed = false;
            for candidate in collect_tool_path_candidates(&part)? {
                let Some(path) = normalize_candidate_path(&candidate, directory)? else {
                    continue;
                };
                if !paths.contains(&path) {
                    paths.push(path);
                }
                attributed = true;
            }
            if !attributed && !plant::on("sca-pathless-file-tool-attributed") {
                has_unattributed_mutations = true;
            }
        }
    }
    if paths.is_empty() && !has_unattributed_mutations {
        return Ok(empty.clone());
    }
    // `[...paths].sort()`: by UTF-16 code units.
    if !plant::on("sca-paths-unsorted") {
        paths.sort();
    }
    Ok(Value::Object(Obj::object_from(vec![
        (s("paths"), Value::Object(Obj::array(paths.into_iter().map(Value::String).collect()))),
        (s("hasUnattributedMutations"), Value::Bool(has_unattributed_mutations)),
    ])))
}

/// `areSessionChangeAttributionsEqual(left, right)`.
pub fn equal(left: &Value, right: &Value) -> Js<bool> {
    if !truthy(left) {
        let length = get(&get(right, "paths", "right.paths")?, "length", "right.paths.length")?;
        return Ok(strict_equals(&length, &Value::Number(0.0)) && !truthy(&get(right, "hasUnattributedMutations", "right.hasUnattributedMutations")?));
    }
    if !strict_equals(
        &get(left, "hasUnattributedMutations", "left.hasUnattributedMutations")?,
        &get(right, "hasUnattributedMutations", "right.hasUnattributedMutations")?,
    ) && !plant::on("sca-equal-ignores-unattributed")
    {
        return Ok(false);
    }
    let left_paths = get(left, "paths", "left.paths")?;
    let left_length = get(&left_paths, "length", "left.paths.length")?;
    let right_paths = get(right, "paths", "right.paths")?;
    if !strict_equals(&left_length, &get(&right_paths, "length", "right.paths.length")?) {
        return Ok(false);
    }
    // `left.paths.every((path, index) => path === right.paths[index])`: the present elements of an array.
    let array = match &left_paths {
        Value::Object(array) if array.is_array() => array.clone(),
        _ => return Err(crate::js::error("TypeError", "client-engine: left.paths.every on no array is not reproduced")),
    };
    for (index, path) in array.present_elements_indexed() {
        if plant::on("sca-equal-first-path-only") && index > 0 {
            break;
        }
        let other = get(&right_paths, &index.to_string(), "right.paths[index]")?;
        if !strict_equals(&path, &other) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The unit: the module's frozen empty attribution, the same object for every call.
pub struct SessionChangeAttribution {
    empty: Value,
}

impl super::Instance for SessionChangeAttribution {
    fn call(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        let first = super::arg(args, 0);
        Some(match export {
            "projectSessionChangeAttribution" => project(ctx, &first, &super::arg(args, 1), &super::arg(args, 2), &self.empty),
            "areSessionChangeAttributionsEqual" => equal(&first, &super::arg(args, 1)).map(Value::Bool),
            _ => return None,
        })
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(SessionChangeAttribution { empty: empty_attribution() })
}
