//! The two functions of `lib/session-changes-tools.js` the session change
//! runtime calls (design file 36 section 1.5; plan package X2d-3c):
//! `classifySessionChangeTool` (with `normalizeSessionChangeTool`) and
//! `sessionChangePatchFiles`, the patch parser and hunk counter receipts are
//! checked with. The JavaScript module stays for the host; these copies are
//! held equal to it by the vectors `tests/change-tools-vectors.jsonl`, which
//! `scripts/ledger-native/generate-change-tools-vectors.mjs` writes from the
//! change runtime's reference commit (`tests/change_tools_vectors.rs`).
#![forbid(unsafe_code)]

use ledger_core::js::JsStr;

use crate::value::{Obj, W, truthy};

/// `SESSION_CHANGE_READ_ONLY_TOOLS` of `session-changes-tools.js` (with
/// `REVIEWED_READ_ONLY_TOOLS` of `session-tool-effects.js`), in its order.
pub const READ_ONLY_TOOLS: [&str; 24] = [
    "read",
    "oc_read",
    "glob",
    "oc_glob",
    "grep",
    "oc_grep",
    "list",
    "ls",
    "oc_ls",
    "stat",
    "oc_stat",
    "webfetch",
    "websearch",
    "todowrite",
    "todoread",
    "question",
    "skill",
    "task",
    "devryan_task",
    "council_session",
    "devryan_document",
    "devryan_plan_read",
    "ctx_search",
    "ctx_stats",
];
/// `FILE_TOOLS`.
pub const FILE_TOOLS: [&str; 8] = [
    "edit",
    "write",
    "apply_patch",
    "multiedit",
    "create",
    "file_write",
    "str_replace",
    "str_replace_based_edit_tool",
];
/// `ALIASES`.
pub const ALIASES: [(&str, &str); 13] = [
    ("multi_edit", "multiedit"),
    ("oc_edit", "edit"),
    ("oc_write", "write"),
    ("oc_apply_patch", "apply_patch"),
    ("oc_multiedit", "multiedit"),
    ("edit_file", "edit"),
    ("file_edit", "edit"),
    ("write_file", "write"),
    ("create_file", "create"),
    ("applypatch", "apply_patch"),
    ("patch", "apply_patch"),
    ("apply_diff", "apply_patch"),
    ("file_patch", "apply_patch"),
];

/// `normalizeSessionChangeTool(value)`.
pub fn normalize_tool(value: &W) -> String {
    let W::String(value) = value else {
        return String::new();
    };
    let source: Vec<char> = value.to_string_lossy().chars().collect();
    // `.replace(/([a-z0-9])([A-Z])/g, '$1_$2')`: matches do not overlap.
    let mut split = String::new();
    let mut index = 0;
    while index < source.len() {
        let current = source[index];
        if (current.is_ascii_lowercase() || current.is_ascii_digit())
            && source.get(index + 1).is_some_and(char::is_ascii_uppercase)
        {
            split.push(current);
            split.push('_');
            split.push(source[index + 1]);
            index += 2;
            continue;
        }
        split.push(current);
        index += 1;
    }
    // `.replace(/[-\s]+/g, '_')`.
    let mut joined = String::new();
    let mut run = false;
    for character in split.chars() {
        if character == '-' || js_space(character) {
            if !run {
                joined.push('_');
            }
            run = true;
        } else {
            joined.push(character);
            run = false;
        }
    }
    let lower = joined.to_lowercase();
    // `.replace(/_?tool_?call$/, '')`.
    let name = ["_tool_call", "tool_call", "_toolcall", "toolcall"]
        .iter()
        .find_map(|suffix| lower.strip_suffix(suffix))
        .map_or(lower.clone(), str::to_owned);
    ALIASES
        .iter()
        .find(|(alias, _)| *alias == name)
        .map_or(name.clone(), |(_, target)| (*target).to_owned())
}

/// JavaScript's `\s`.
fn js_space(character: char) -> bool {
    matches!(
        character,
        '\t' | '\n' | '\u{0b}' | '\u{0c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `classifySessionChangeTool(value)`.
pub fn classify_tool(value: &W) -> &'static str {
    let name = normalize_tool(value);
    if READ_ONLY_TOOLS.contains(&name.as_str()) {
        return "read-only";
    }
    if FILE_TOOLS.contains(&name.as_str()) {
        "file"
    } else {
        "execution"
    }
}

// --- sessionChangePatchFiles --------------------------------------------------

/// The marker line a hunk may carry after its last line.
const NO_NEWLINE: &str = "\\ No newline at end of file";

/// `line.startsWith(prefix)` of an ASCII prefix.
fn starts(line: &[u16], prefix: &str) -> bool {
    line.len() >= prefix.len()
        && line
            .iter()
            .zip(prefix.bytes())
            .all(|(unit, byte)| *unit == u16::from(byte))
}

/// `line === text` of an ASCII text.
fn is(line: &[u16], text: &str) -> bool {
    line.len() == text.len() && starts(line, text)
}

/// `value.slice(4)`.
fn after_four(line: &[u16]) -> &[u16] {
    line.get(4..).unwrap_or(&[])
}

/// `patchPath(header)`: the header's file (`null` for `/dev/null` and for a
/// quoted name JSON cannot read), its `a/` or `b/` prefix removed.
fn patch_path(header: &[u16]) -> W {
    let rest = after_four(header);
    let value = rest
        .split(|unit| *unit == u16::from(b'\t'))
        .next()
        .unwrap_or(&[]);
    let value: Vec<u16> = if value.first() == Some(&u16::from(b'"')) {
        // `JSON.parse(value)`: a valid text that opens with a quote is a string.
        match crate::git::parse_json(value) {
            Ok(W::String(text)) => text.units().to_vec(),
            Ok(_) | Err(_) => return W::Null,
        }
    } else {
        value.to_vec()
    };
    if is(&value, "/dev/null") {
        return W::Null;
    }
    // `.replace(/^[ab]\//, '')`.
    let stripped = if value.len() >= 2
        && (value[0] == u16::from(b'a') || value[0] == u16::from(b'b'))
        && value[1] == u16::from(b'/')
    {
        value[2..].to_vec()
    } else {
        value
    };
    W::String(JsStr::from_units(stripped))
}

/// `Number(digits)` of an ASCII digit run is a safe integer: its value when it is.
fn safe_digits(digits: &[u16]) -> Option<f64> {
    let significant: Vec<u16> = digits
        .iter()
        .copied()
        .skip_while(|unit| *unit == u16::from(b'0'))
        .collect();
    if significant.len() > 16 {
        return None;
    }
    let mut value: u64 = 0;
    for unit in significant {
        value = value * 10 + u64::from(unit - u16::from(b'0'));
    }
    // `Number.isSafeInteger`: at most 2 ** 53 - 1 (every value under 10 ** 16 is exact).
    (value < (1u64 << 53)).then_some(value as f64)
}

/// A run of ASCII digits at `at`: its end.
fn digits_end(line: &[u16], at: usize) -> usize {
    let mut end = at;
    while end < line.len() && (u16::from(b'0')..=u16::from(b'9')).contains(&line[end]) {
        end += 1;
    }
    end
}

/// The groups of `/^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(?:.*)$/` (no
/// flags: `.` stops at a line terminator, `$` is the end of the line).
fn hunk_header(line: &[u16]) -> Option<[Option<&[u16]>; 4]> {
    if !starts(line, "@@ -") {
        return None;
    }
    let mut at = 4;
    let mut groups: [Option<&[u16]>; 4] = [None; 4];
    for (pair, separator) in [(0usize, " +"), (2usize, " @@")] {
        let end = digits_end(line, at);
        if end == at {
            return None;
        }
        groups[pair] = Some(&line[at..end]);
        at = end;
        if line.get(at) == Some(&u16::from(b',')) {
            let count_end = digits_end(line, at + 1);
            if count_end > at + 1 {
                groups[pair + 1] = Some(&line[at + 1..count_end]);
                at = count_end;
            }
        }
        if !starts(&line[at..], separator) {
            return None;
        }
        at += separator.len();
    }
    // `(?:.*)$`: the rest holds no line terminator.
    if line[at..]
        .iter()
        .any(|unit| matches!(*unit, 0x0a | 0x0d | 0x2028 | 0x2029))
    {
        return None;
    }
    Some(groups)
}

/// `/^=+$/.test(line)`.
fn rule_line(line: &[u16]) -> bool {
    !line.is_empty() && line.iter().all(|unit| *unit == u16::from(b'='))
}

/// The headers a patch may carry between files.
fn extended_header(line: &[u16]) -> bool {
    [
        "new file mode ",
        "deleted file mode ",
        "old mode ",
        "new mode ",
        "similarity index ",
        "rename from ",
        "rename to ",
    ]
    .iter()
    .any(|prefix| starts(line, prefix))
}

/// The file being read: `current` of the JavaScript.
struct Current {
    path: W,
    old_path: W,
    /// The fallback path stands for both: `oldPath !== path` is false
    /// whatever its type (one value, compared by identity).
    same: bool,
    deleted: bool,
    lines: Vec<Vec<u16>>,
    hunks: u32,
    additions: f64,
    deletions: f64,
}

impl Current {
    /// `current.oldPath !== current.path`.
    fn moved(&self) -> bool {
        !self.same && !crate::change_runtime::seq(&self.old_path, &self.path)
    }

    /// The entry `flush` pushes.
    fn file(&self) -> W {
        let old_path = if truthy(&self.old_path) && self.moved() {
            self.old_path.clone()
        } else {
            W::Null
        };
        let status = if !truthy(&self.old_path) {
            "added"
        } else if self.deleted {
            "deleted"
        } else if self.moved() {
            "renamed"
        } else {
            "modified"
        };
        let mut patch: Vec<u16> = Vec::new();
        for (index, line) in self.lines.iter().enumerate() {
            if index > 0 {
                patch.push(u16::from(b'\n'));
            }
            patch.extend_from_slice(line);
        }
        patch.push(u16::from(b'\n'));
        W::Object(Obj::with(vec![
            ("path", self.path.clone()),
            ("oldPath", old_path),
            ("status", W::string(status)),
            ("patch", W::String(JsStr::from_units(patch))),
            ("additions", W::Number(self.additions)),
            ("deletions", W::Number(self.deletions)),
        ]))
    }
}

/// `sessionChangePatchFiles(patch, fallbackPath = null)`: the files of a
/// unified diff (`{ path, oldPath, status, patch, additions, deletions }`
/// each), or none when a hunk's lengths do not match its lines or a line
/// cannot belong to a patch. `fallback` names the file of hunks with no
/// header (`undefined` is the default, `null`).
pub fn session_change_patch_files(patch: &W, fallback: &W) -> Vec<W> {
    let W::String(patch) = patch else {
        return Vec::new();
    };
    if patch.is_empty() {
        return Vec::new();
    }
    let fallback = match fallback {
        W::Undefined => W::Null,
        other => other.clone(),
    };
    let lines: Vec<&[u16]> = patch
        .units()
        .split(|unit| *unit == u16::from(b'\n'))
        .collect();
    let mut files = Vec::new();
    let mut current: Option<Current> = None;
    let (mut old_remaining, mut new_remaining, mut in_hunk) = (0.0_f64, 0.0_f64, false);
    // `flush()`: false when the file read so far is incomplete.
    let flush = |current: &Option<Current>, old: f64, new: f64, files: &mut Vec<W>| -> bool {
        let Some(current) = current else {
            return true;
        };
        if old != 0.0 || new != 0.0 || current.hunks == 0 || !truthy(&current.path) {
            return false;
        }
        files.push(current.file());
        true
    };
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if in_hunk && (old_remaining != 0.0 || new_remaining != 0.0) {
            let file = current.as_mut().expect("a hunk has a file");
            if starts(line, " ") {
                old_remaining -= 1.0;
                new_remaining -= 1.0;
            } else if starts(line, "-") {
                old_remaining -= 1.0;
                file.deletions += 1.0;
            } else if starts(line, "+") {
                new_remaining -= 1.0;
                file.additions += 1.0;
            } else if !is(line, NO_NEWLINE) {
                return Vec::new();
            }
            if old_remaining < 0.0 || new_remaining < 0.0 {
                return Vec::new();
            }
            file.lines.push(line.to_vec());
            index += 1;
            continue;
        }
        if starts(line, "--- ")
            && lines
                .get(index + 1)
                .is_some_and(|next| starts(next, "+++ "))
        {
            if !flush(&current, old_remaining, new_remaining, &mut files) {
                return Vec::new();
            }
            let old_path = patch_path(line);
            index += 1;
            let next_line = lines[index];
            let next_path = patch_path(next_line);
            if (!truthy(&old_path) && !is(after_four(line), "/dev/null"))
                || (!truthy(&next_path) && !is(after_four(next_line), "/dev/null"))
            {
                return Vec::new();
            }
            let deleted = matches!(next_path, W::Null);
            current = Some(Current {
                path: if deleted { old_path.clone() } else { next_path },
                old_path,
                same: false,
                deleted,
                lines: vec![line.to_vec(), next_line.to_vec()],
                hunks: 0,
                additions: 0.0,
                deletions: 0.0,
            });
            in_hunk = false;
            index += 1;
            continue;
        }
        if let Some(groups) = hunk_header(line) {
            if current.is_none() && truthy(&fallback) {
                current = Some(Current {
                    path: fallback.clone(),
                    old_path: fallback.clone(),
                    same: true,
                    deleted: false,
                    lines: Vec::new(),
                    hunks: 0,
                    additions: 0.0,
                    deletions: 0.0,
                });
            }
            let Some(file) = current.as_mut() else {
                return Vec::new();
            };
            let count = |group: Option<&[u16]>| group.map_or(Some(1.0), safe_digits);
            let (Some(_), Some(_), Some(old), Some(new)) = (
                groups[0].and_then(safe_digits),
                groups[2].and_then(safe_digits),
                count(groups[1]),
                count(groups[3]),
            ) else {
                return Vec::new();
            };
            old_remaining = old;
            new_remaining = new;
            file.hunks += 1;
            file.lines.push(line.to_vec());
            in_hunk = true;
            index += 1;
            continue;
        }
        if is(line, NO_NEWLINE)
            && in_hunk
            && let Some(file) = current.as_mut()
        {
            file.lines.push(line.to_vec());
            index += 1;
            continue;
        }
        // A truncated or unexpected line inside a patch cannot establish receipt fidelity.
        if !line.is_empty()
            && !starts(line, "diff --git ")
            && !starts(line, "index ")
            && !starts(line, "Index: ")
            && !rule_line(line)
            && !extended_header(line)
        {
            return Vec::new();
        }
        index += 1;
    }
    if flush(&current, old_remaining, new_remaining, &mut files) {
        files
    } else {
        Vec::new()
    }
}

/// Every vector of `change_tools_vectors.rs` (what the reference answers,
/// written by `scripts/ledger-native/generate-change-tools-vectors.mjs`),
/// none skipped. Needs no JavaScript.
#[cfg(test)]
mod vectors {
    use super::{classify_tool, session_change_patch_files};
    use crate::change_tools_vectors::VECTORS;
    use crate::git::parse_json;
    use crate::store::stringify;
    use crate::value::W;

    fn json(value: &W) -> String {
        stringify(value)
            .ok()
            .flatten()
            .map_or_else(|| String::from("undefined"), |text| text.to_string_lossy())
    }

    #[test]
    fn the_port_reproduces_every_tools_vector() {
        let (mut classified, mut parsed) = (0, 0);
        let mut failures = Vec::new();
        for (number, line) in VECTORS.lines().enumerate().skip(1) {
            let units: Vec<u16> = line.encode_utf16().collect();
            let Ok(vector) = parse_json(&units) else {
                panic!("line {}: not JSON", number + 1);
            };
            let function = json(&vector.get("fn"));
            let expected = vector.get("output");
            let actual = match function.as_str() {
                "\"classify\"" => {
                    classified += 1;
                    W::string(classify_tool(&vector.get("input")))
                }
                "\"patchFiles\"" => {
                    parsed += 1;
                    W::Array(session_change_patch_files(
                        &vector.get("patch"),
                        &vector.get("fallback"),
                    ))
                }
                other => panic!("line {}: unknown function {other}", number + 1),
            };
            if json(&actual) != json(&expected) {
                failures.push(format!(
                    "line {}: {line}\n  got {}",
                    number + 1,
                    json(&actual)
                ));
            }
        }
        assert!(
            classified >= 500 && parsed >= 600,
            "only {classified} classifier and {parsed} parser vectors"
        );
        assert!(
            failures.is_empty(),
            "{} of {} vectors differ:\n{}",
            failures.len(),
            classified + parsed,
            failures.join("\n")
        );
    }
}
