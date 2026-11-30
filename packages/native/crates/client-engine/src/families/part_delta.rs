//! `packages/ui/src/sync/part-delta.ts` (family `part-delta`, package C2):
//! delta de-duplication, repeat collapse and the stripping of tool-runner
//! diagnostics over UTF-16 text (lengths, slices and indices in code units; a
//! slice may split a surrogate pair, as JavaScript's does).
//!
//! The debug log `syncDebug` (`sync/debug.ts`) is a module port: every
//! `syncDebug.partDelta.<method>(...)` reads the port object's `partDelta`
//! member (a `read` effect) and calls its method (a port effect), in that
//! order, as the TypeScript evaluates the call (`debug` below).
//!
//! The regular expressions are matched by hand: `\s` and `trim` are
//! ECMAScript white space and line terminators (`js::string::is_space`), `.`
//! any code unit but a line terminator, `\d` ASCII digits; a global replace
//! scans from the end of the last match, as `String.prototype.replace` does.
//! The quirks the product's tests pin are kept: the malformed-tool-call marker
//! removal runs to the next line's start, so it joins lines; a long run of one
//! character is halved (its second half is an adjacent repeat); a restated
//! line collapses when a delta ends after the restated part; and so on.
//!
//! Text is what these functions take. Where the TypeScript would go on with
//! another value (an array's own `slice`, a number's `length`), the Rust
//! throws a TypeError of its own text (`client-engine: ...`): a difference the
//! harness reports, never a pass. Where JavaScript itself throws (a member of
//! `null`, a string method on a number), it throws the same class at the same
//! point; the arguments are handled by the JavaScript operations the
//! TypeScript applies to them (`??`, `+`, `.length`) up to that point.

use crate::ctx::Ctx;
use crate::js::string::{is_space, trim};
use crate::js::{Js, Str, Value, add, error, get, less_than, strict_equals, to_number, to_primitive_number, to_string, truthy, type_of};
use crate::plant;

pub const EXPORTS: &[&str] = &[
    "appendNonOverlappingDelta",
    "collapseExactAdjacentTextRepeats",
    "stripInternalToolRunnerDiagnostics",
    "normalizeAssistantVisibleText",
    "normalizeAssistantReasoningText",
    "normalizeAssistantPartText",
    "appendStreamingTextDelta",
    "appendStreamingOutputDelta",
    "appendStreamingFieldDelta",
];

pub fn call(ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let first = super::arg(args, 0);
    let second = super::arg(args, 1);
    Some(match export {
        "appendNonOverlappingDelta" => append_non_overlapping_delta(ctx, &first, &second, &super::arg(args, 2)),
        "collapseExactAdjacentTextRepeats" => collapse_exact_adjacent_text_repeats(ctx, &first),
        "stripInternalToolRunnerDiagnostics" => strip_internal_tool_runner_diagnostics(&first),
        "normalizeAssistantVisibleText" => normalize_assistant_visible_text(ctx, &first),
        "normalizeAssistantReasoningText" => normalize_assistant_reasoning_text(ctx, &first),
        "normalizeAssistantPartText" => normalize_assistant_part_text(ctx, &first, &second),
        "appendStreamingTextDelta" => append_streaming_text_delta(ctx, &first, &second),
        "appendStreamingOutputDelta" => append_streaming_output_delta(&first, &second),
        "appendStreamingFieldDelta" => append_streaming_field_delta(ctx, &first, &second, &super::arg(args, 2)),
        _ => return None,
    })
}

type Units = Vec<u16>;

fn min_partial_dedupe_overlap() -> usize {
    if plant::on("part-delta-overlap-floor-four") { 4 } else { 5 }
}
const MIN_LOGGED_FULL_DROP_LENGTH: f64 = 16.0;
const MIN_FULL_FRAME_DUPLICATE_LENGTH: usize = 32;
const MAX_JAMMED_DUPLICATE_SCAN_LENGTH: usize = 2_048;
const MALFORMED_TOOL_CALL_MARKER: &str = "Skipped malformed tool call \"";
const TOOL_BLOCKED_HEAD: &str = "Tool \"";
const TOOL_LOOP_GUARD_HEAD: &str = "Tool loop guard stopped repeated schema-invalid calls to \"";
const NEWLINE: u16 = 0x0a;

fn u(text: &str) -> Units {
    text.encode_utf16().collect()
}

fn text_value(units: &[u16]) -> Value {
    Value::String(units.into())
}

fn number(value: usize) -> Value {
    Value::Number(value as f64)
}

// ------------------------------------------------------------------ JavaScript at the boundary

/// `value ?? ""`.
fn or_empty(value: &Value) -> Value {
    if value.is_nullish() { Value::str("") } else { value.clone() }
}

/// `value >= bound` for a number bound (false when the value is no number: NaN compares false).
fn at_least(value: &Value, bound: f64) -> Js<bool> {
    Ok(to_number(&to_primitive_number(value)?) >= bound)
}

/// `value <= bound` for a number bound.
fn at_most(value: &Value, bound: f64) -> Js<bool> {
    Ok(to_number(&to_primitive_number(value)?) <= bound)
}

/// The receiver of a String.prototype method (`expression`: the call's source). A string is used as it is. On
/// another value V8 calls the member of that name the value has: none on `null` and `undefined` (the engine's
/// TypeError on the read), none on another primitive or an object without it (the engine's TypeError, not a
/// function: thrown here too); an array's own `slice`, `indexOf`, `lastIndexOf` or `includes`, or a function member,
/// the Rust does not run (a TypeError of its own text, always a difference).
pub(crate) fn string_method(value: &Value, method: &str, expression: &str) -> Js<Str> {
    if let Value::String(text) = value {
        return Ok(text.clone());
    }
    let member = get(value, method, expression)?;
    let array_method = value.as_object().is_some_and(|object| object.is_array()) && matches!(method, "slice" | "indexOf" | "lastIndexOf" | "includes");
    if array_method || type_of(&member) == "function" {
        return Err(error(
            "TypeError",
            &format!("client-engine: {expression} on a {} is not reproduced", type_of(value)),
        ));
    }
    Err(error("TypeError", &format!("client-engine: {expression} is not a function")))
}

/// Text where the TypeScript goes on into the text algorithms with a value that is no string (it would index an
/// array, read a number's missing `length`...): not reproduced, a TypeError of this engine's own text.
fn refuse_text(value: &Value, at: &str) -> Value {
    error(
        "TypeError",
        &format!("client-engine: part-delta reproduces text only; a {} as {at} is not reproduced", type_of(value)),
    )
}

// ------------------------------------------------------------------ the debug port

/// `syncDebug.partDelta.<method>(...args)`: the module port's `partDelta` read (an effect), then its method
/// called (a port effect); what the port throws goes on up, as in the TypeScript.
fn debug(ctx: &mut Ctx<'_>, method: &str, args: &[Value]) -> Js<()> {
    let expression = format!("syncDebug.partDelta.{method}");
    let sync_debug = ctx.port_object("syncDebug")?;
    let function = if plant::on("part-delta-debug-unread") {
        // The member read skipped: the method taken straight off the module port's name.
        ctx.member(&sync_debug, &format!("partDelta.{method}"), &expression)?
    } else {
        let part_delta = ctx.member(&sync_debug, "partDelta", "syncDebug.partDelta")?;
        ctx.member(&part_delta, method, &expression)?
    };
    ctx.call(&function, args, &expression)?;
    Ok(())
}

/// `syncDebug.partDelta.repeatCollapsed(fn, removedChars)`.
fn repeat_collapsed(ctx: &mut Ctx<'_>, function: &str, removed: usize) -> Js<()> {
    let function = match (plant::on("part-delta-repeat-names-swapped"), function) {
        (true, "collapseLineRepeats") => "collapseJammedRepeats",
        (true, "collapseJammedRepeats") => "collapseLineRepeats",
        (_, other) => other,
    };
    debug(ctx, "repeatCollapsed", &[Value::str(function), number(removed)])
}

// ------------------------------------------------------------------ string operations in code units

/// `hay.indexOf(needle, from)`.
fn index_of(hay: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    let from = from.min(hay.len());
    if needle.is_empty() {
        return Some(from);
    }
    if hay.len() - from < needle.len() {
        return None;
    }
    if let [unit] = needle {
        return hay[from..].iter().position(|item| item == unit).map(|at| at + from);
    }
    hay[from..].windows(needle.len()).position(|window| window == needle).map(|at| at + from)
}

/// `hay.lastIndexOf(unit, from)` for a one-unit search string.
fn last_index_of_unit(hay: &[u16], unit: u16, from: usize) -> Option<usize> {
    let last = hay.len().checked_sub(1)?;
    hay[..=from.min(last)].iter().rposition(|item| *item == unit)
}

fn contains(hay: &[u16], needle: &str) -> bool {
    index_of(hay, &u(needle), 0).is_some()
}

fn concat(left: &[u16], right: &[u16]) -> Units {
    let mut out = Vec::with_capacity(left.len() + right.len());
    out.extend_from_slice(left);
    out.extend_from_slice(right);
    out
}

// ------------------------------------------------------------------ appendNonOverlappingDelta

pub(crate) fn append_non_overlapping_delta(ctx: &mut Ctx<'_>, existing_value: &Value, delta: &Value, context: &Value) -> Js {
    // `if (!existingValue || delta.length === 0) return (existingValue ?? "") + delta`
    if !truthy(existing_value) || strict_equals(&get(delta, "length", "delta.length")?, &Value::Number(0.0)) {
        return add(&or_empty(existing_value), delta);
    }
    let existing = string_method(existing_value, "endsWith", "existingValue.endsWith")?;
    if existing.ends_with(&to_string(delta)?) {
        let length = get(delta, "length", "delta.length")?;
        if plant::on("part-delta-full-drop-always-logged") || at_least(&length, MIN_LOGGED_FULL_DROP_LENGTH)? {
            debug(ctx, "fullDeltaDropped", &[length, context.clone()])?;
        }
        return Ok(existing_value.clone());
    }
    let Value::String(delta_text) = delta else {
        // `Math.min(existingValue.length, delta.length - 1)`: a loop of `delta.slice` calls when that reaches the
        // floor, else `existingValue + delta`.
        let last = to_number(&to_primitive_number(&get(delta, "length", "delta.length")?)?) - 1.0;
        // `Math.min` gives NaN when either side is NaN (Rust's `min` would not).
        let reach = if last.is_nan() { f64::NAN } else { (existing.len() as f64).min(last) };
        if reach >= min_partial_dedupe_overlap() as f64 {
            return Err(refuse_text(delta, "the delta"));
        }
        return add(existing_value, delta);
    };
    let max_overlap = existing.len().min(delta_text.len() - 1);
    let floor = min_partial_dedupe_overlap();
    if max_overlap >= floor {
        for overlap in (floor..=max_overlap).rev() {
            if existing.ends_with(&delta_text[..overlap]) {
                debug(ctx, "partialOverlapSwallowed", &[number(overlap), number(delta_text.len()), context.clone()])?;
                return Ok(text_value(&concat(&existing, &delta_text[overlap..])));
            }
        }
    }
    Ok(text_value(&concat(&existing, delta_text)))
}

// ------------------------------------------------------------------ repeat collapse

/// `isMeaningfulDuplicateCandidate`: at least 32 units once trimmed.
fn meaningful(units: &[u16]) -> bool {
    trim(units).len() >= MIN_FULL_FRAME_DUPLICATE_LENGTH
}

/// `splitLineRecords`: `(content, separator)` pairs, a separator `\n` or `\r\n` (or empty for the last line).
fn split_line_records(value: &[u16]) -> Vec<(&[u16], &[u16])> {
    let mut records = Vec::new();
    let mut start = 0;
    while start < value.len() {
        let Some(newline) = index_of(value, &[NEWLINE], start) else {
            records.push((&value[start..], &value[value.len()..]));
            break;
        };
        let separator_start = if newline > start && value[newline - 1] == 0x0d {
            newline - 1
        } else {
            newline
        };
        records.push((&value[start..separator_start], &value[separator_start..=newline]));
        start = newline + 1;
    }
    records
}

/// `collapseLineRepeats`: a meaningful line restated on the next line (equal once trimmed) is written once, with
/// the second copy's line break (the first's when the second has none).
fn collapse_line_repeats(value: &[u16]) -> Units {
    let records = split_line_records(value);
    let mut output = Vec::with_capacity(value.len());
    let mut index = 0;
    while index < records.len() {
        let (content, separator) = records[index];
        if let Some(&(next_content, next_separator)) = records.get(index + 1)
            && !plant::on("part-delta-line-repeat-kept")
            && meaningful(content)
            && trim(content) == trim(next_content)
        {
            output.extend_from_slice(content);
            let kept = if next_separator.is_empty() || plant::on("part-delta-first-copy-separator") {
                separator
            } else {
                next_separator
            };
            output.extend_from_slice(kept);
            index += 2;
            continue;
        }
        output.extend_from_slice(content);
        output.extend_from_slice(separator);
        index += 1;
    }
    output
}

/// `collapseJammedRepeats`: the second copy of the earliest, then longest, adjacent repeat of at least 32
/// meaningful units removed, until none is left (a value past 2,048 units is not scanned).
fn collapse_jammed_repeats(value: &[u16]) -> Units {
    let mut output = value.to_vec();
    if output.len() > MAX_JAMMED_DUPLICATE_SCAN_LENGTH {
        return output;
    }
    let reach_short = plant::on("part-delta-jammed-scan-one-short");
    let mut changed = true;
    while changed {
        changed = false;
        for start in 0..output.len() {
            let max_length = (output.len() - start) / 2;
            if max_length < MIN_FULL_FRAME_DUPLICATE_LENGTH {
                break;
            }
            let lead = output[start];
            let from = if reach_short { start + max_length - 1 } else { start + max_length };
            let mut second = last_index_of_unit(&output, lead, from);
            while let Some(second_start) = second.filter(|at| *at >= start + MIN_FULL_FRAME_DUPLICATE_LENGTH) {
                let length = second_start - start;
                if output[start..second_start] == output[second_start..second_start + length] && meaningful(&output[start..second_start]) {
                    output.drain(second_start..second_start + length);
                    changed = true;
                    break;
                }
                second = last_index_of_unit(&output, lead, second_start - 1);
            }
            if changed {
                break;
            }
        }
    }
    output
}

/// `collapseExactAdjacentTextRepeats` on text: each pass that removes something is logged.
fn collapse(ctx: &mut Ctx<'_>, value: &[u16]) -> Js<Units> {
    if value.len() < MIN_FULL_FRAME_DUPLICATE_LENGTH * 2 {
        return Ok(value.to_vec());
    }
    let line_collapsed = collapse_line_repeats(value);
    if line_collapsed.len() != value.len() {
        repeat_collapsed(ctx, "collapseLineRepeats", value.len() - line_collapsed.len())?;
    }
    let jammed_collapsed = collapse_jammed_repeats(&line_collapsed);
    if jammed_collapsed.len() != line_collapsed.len() {
        repeat_collapsed(ctx, "collapseJammedRepeats", line_collapsed.len() - jammed_collapsed.len())?;
    }
    Ok(jammed_collapsed)
}

/// `collapseExactAdjacentTextRepeats(value)` on any value: `value.length < 64` returns it as it is.
fn collapse_exact_adjacent_text_repeats(ctx: &mut Ctx<'_>, value: &Value) -> Js {
    let length = get(value, "length", "value.length")?;
    if less_than(&length, &Value::Number((MIN_FULL_FRAME_DUPLICATE_LENGTH * 2) as f64))? {
        return Ok(value.clone());
    }
    let Value::String(text) = value else {
        return Err(refuse_text(value, "the value"));
    };
    Ok(text_value(&collapse(ctx, text)?))
}

// ------------------------------------------------------------------ tool-runner diagnostics

/// `stripMalformedToolCallDiagnostics`: from each marker to the next marker, diagnostic or line start (the line
/// break removed with it, so the lines around it are joined).
fn strip_malformed_tool_call_diagnostics(value: &[u16]) -> Units {
    let marker = u(MALFORMED_TOOL_CALL_MARKER);
    let (blocked, loop_guard) = (u(TOOL_BLOCKED_HEAD), u(TOOL_LOOP_GUARD_HEAD));
    let mut output = Vec::with_capacity(value.len());
    let mut cursor = 0;
    while cursor < value.len() {
        let Some(start) = index_of(value, &marker, cursor) else {
            output.extend_from_slice(&value[cursor..]);
            break;
        };
        output.extend_from_slice(&value[cursor..start]);
        let search_start = start + marker.len();
        let line_skip = usize::from(!plant::on("part-delta-malformed-line-kept"));
        let candidates = [
            index_of(value, &marker, search_start),
            index_of(value, &blocked, search_start),
            index_of(value, &loop_guard, search_start),
            index_of(value, &[NEWLINE], search_start).map(|newline| newline + line_skip),
        ];
        cursor = candidates.into_iter().flatten().min().unwrap_or(value.len());
    }
    output
}

/// After a diagnostic's head: `[^"]+"<middle>\d+<tail>...` (a digit run between each two literals), its end.
fn diagnostic_end(value: &[u16], at: usize, literals: &[&str]) -> Option<usize> {
    let close = at + value.get(at..)?.iter().position(|unit| *unit == u16::from(b'"'))?;
    if close == at {
        return None;
    }
    let mut at = close;
    for (index, literal) in literals.iter().enumerate() {
        let literal = u(literal);
        if !value.get(at..)?.starts_with(&literal) {
            return None;
        }
        at += literal.len();
        if index + 1 < literals.len() {
            let digits = value[at..]
                .iter()
                .take_while(|unit| (u16::from(b'0')..=u16::from(b'9')).contains(*unit))
                .count();
            if digits == 0 {
                return None;
            }
            at += digits;
        }
    }
    Some(at)
}

/// `value.replace(/\s*<head>[^"]+"<literal>\d+<literal>.../g, "")`: each match starts at the white space before
/// its head, never before the end of the last match.
fn remove_diagnostics(value: &[u16], head: &str, literals: &[&str]) -> Units {
    let head = u(head);
    let mut output = Vec::with_capacity(value.len());
    let (mut copied, mut search) = (0, 0);
    while let Some(found) = index_of(value, &head, search) {
        match diagnostic_end(value, found + head.len(), literals) {
            Some(end) => {
                let end = if plant::on("part-delta-diagnostic-end-short") { end - 1 } else { end };
                let mut begin = found;
                if !plant::on("part-delta-diagnostic-space-kept") {
                    while begin > copied && is_space(value[begin - 1]) {
                        begin -= 1;
                    }
                }
                output.extend_from_slice(&value[copied..begin]);
                copied = end;
                search = end;
            }
            None => search = found + 1,
        }
    }
    output.extend_from_slice(&value[copied..]);
    output
}

/// `cleanupDiagnosticWhitespace`: `/[ \t]+\n/g` → `\n`, `/\n{3,}/g` → `\n\n`, then `trim()`.
fn cleanup_diagnostic_whitespace(value: &[u16]) -> Units {
    let mut spaced = Vec::with_capacity(value.len());
    let mut pending = Vec::new();
    for &unit in value {
        match unit {
            0x20 | 0x09 => pending.push(unit),
            NEWLINE => {
                pending.clear();
                spaced.push(unit);
            }
            _ => {
                spaced.append(&mut pending);
                spaced.push(unit);
            }
        }
    }
    spaced.append(&mut pending);
    let keep = if plant::on("part-delta-blank-runs-kept") { usize::MAX } else { 2 };
    let mut joined: Units = Vec::with_capacity(spaced.len());
    let mut run = 0;
    for &unit in &spaced {
        run = if unit == NEWLINE { run + 1 } else { 0 };
        if run <= keep {
            joined.push(unit);
        }
    }
    trim(&joined).to_vec()
}

/// `stripInternalToolRunnerDiagnostics` on text.
fn strip_internal(value: &[u16]) -> Units {
    if !contains(value, MALFORMED_TOOL_CALL_MARKER)
        && !contains(value, "has been temporarily blocked after")
        && !contains(value, "Tool loop guard stopped repeated schema-invalid calls")
    {
        return value.to_vec();
    }
    let stripped = remove_diagnostics(
        &strip_malformed_tool_call_diagnostics(value),
        TOOL_BLOCKED_HEAD,
        &[
            "\" has been temporarily blocked after ",
            " repeated validation failures. Do not retry this tool. Use a different approach to complete the task.",
        ],
    );
    let stripped = remove_diagnostics(
        &stripped,
        TOOL_LOOP_GUARD_HEAD,
        &["\" after ", " attempts (limit ", "). Adjust tool arguments and retry."],
    );
    if stripped == value {
        value.to_vec()
    } else {
        cleanup_diagnostic_whitespace(&stripped)
    }
}

/// `stripInternalToolRunnerDiagnostics(value)` on any value (its first act is `value.includes(...)`).
fn strip_internal_value(value: &Value) -> Js {
    let text = string_method(value, "includes", "value.includes")?;
    let stripped = strip_internal(&text);
    // `stripped === value ? value : ...`: the very value when nothing changed.
    Ok(if stripped[..] == text[..] { value.clone() } else { text_value(&stripped) })
}

fn strip_internal_tool_runner_diagnostics(value: &Value) -> Js {
    strip_internal_value(value)
}

// ------------------------------------------------------------------ the cursor workaround lines

/// One piece of the two hand-matched patterns.
#[derive(Clone, Copy)]
enum Piece {
    Literal(&'static str),
    /// `` `? ``: an optional backtick (always followed by a literal that starts otherwise, so taking it when it is
    /// there is the only way a match goes on).
    Tick,
    /// `['’]`.
    Apostrophe,
}

const FIRST_PATTERN: &[Piece] = &[
    Piece::Literal("The "),
    Piece::Tick,
    Piece::Literal("edit"),
    Piece::Tick,
    Piece::Literal(" tool is blocked, so I"),
    Piece::Apostrophe,
    Piece::Literal("ll use "),
    Piece::Tick,
    Piece::Literal("Write"),
    Piece::Tick,
    Piece::Literal(" and "),
    Piece::Tick,
    Piece::Literal("StrReplace"),
    Piece::Tick,
    Piece::Literal(" to "),
];

const SECOND_PATTERN: &[Piece] = &[
    Piece::Literal("Continuing with "),
    Piece::Tick,
    Piece::Literal("Write"),
    Piece::Tick,
    Piece::Literal(" and "),
    Piece::Tick,
    Piece::Literal("StrReplace"),
    Piece::Tick,
    Piece::Literal(" since "),
    Piece::Tick,
    Piece::Literal("edit"),
    Piece::Tick,
    Piece::Literal(" is blocked."),
];

/// The pieces matched from the start of `text`: what is left after them.
fn eat<'t>(text: &'t [u16], pieces: &[Piece]) -> Option<&'t [u16]> {
    let mut rest = text;
    for piece in pieces {
        rest = match piece {
            Piece::Literal(literal) => rest.strip_prefix(u(literal).as_slice())?,
            Piece::Tick => rest.strip_prefix(&[u16::from(b'`')]).unwrap_or(rest),
            Piece::Apostrophe => match rest.first() {
                Some(0x27) => &rest[1..],
                Some(0x2019) if !plant::on("part-delta-curly-apostrophe") => &rest[1..],
                _ => return None,
            },
        };
    }
    Some(rest)
}

fn is_line_terminator(unit: u16) -> bool {
    matches!(unit, 0x0a | 0x0d | 0x2028 | 0x2029)
}

/// `isCursorAssistantToolWorkaroundLine`: the trimmed line matches either pattern.
fn is_cursor_assistant_tool_workaround_line(value: &[u16]) -> bool {
    let trimmed = trim(value);
    if trimmed.is_empty() {
        return false;
    }
    // `/^The ... to .*[.!?]$/`: what follows " to " holds no line terminator and ends with `.`, `!` or `?`.
    let first =
        eat(trimmed, FIRST_PATTERN).is_some_and(|rest| matches!(rest.last(), Some(0x2e | 0x21 | 0x3f)) && !rest.iter().any(|unit| is_line_terminator(*unit)));
    first || eat(trimmed, SECOND_PATTERN).is_some_and(<[u16]>::is_empty)
}

/// `stripCursorAssistantToolWorkaroundLines` on any value (its first act is `value.includes("edit")`).
fn strip_cursor_lines_value(value: &Value) -> Js {
    let text = string_method(value, "includes", "candidate.includes")?;
    if !(contains(&text, "edit") && contains(&text, "StrReplace")) {
        return Ok(value.clone());
    }
    let mut changed = false;
    let mut output = Vec::with_capacity(text.len());
    for (content, separator) in split_line_records(&text) {
        if is_cursor_assistant_tool_workaround_line(content) {
            changed = true;
            continue;
        }
        output.extend_from_slice(content);
        output.extend_from_slice(separator);
    }
    Ok(if changed {
        text_value(&cleanup_diagnostic_whitespace(&output))
    } else {
        value.clone()
    })
}

// ------------------------------------------------------------------ the normalizers

fn normalize_assistant_visible_text(ctx: &mut Ctx<'_>, value: &Value) -> Js {
    let collapsed = collapse_exact_adjacent_text_repeats(ctx, value)?;
    strip_cursor_lines_value(&strip_internal_value(&collapsed)?)
}

fn normalize_assistant_reasoning_text(ctx: &mut Ctx<'_>, value: &Value) -> Js {
    let collapsed = collapse_exact_adjacent_text_repeats(ctx, value)?;
    let stripped = strip_internal_value(&collapsed)?;
    if plant::on("part-delta-reasoning-lines-stripped") {
        return strip_cursor_lines_value(&stripped);
    }
    Ok(stripped)
}

/// `normalizeAssistantPartText(value, partType)`: reasoning text keeps the cursor workaround lines.
pub fn normalize_assistant_part_text(ctx: &mut Ctx<'_>, value: &Value, part_type: &Value) -> Js {
    if part_type.is_str("reasoning") {
        normalize_assistant_reasoning_text(ctx, value)
    } else {
        normalize_assistant_visible_text(ctx, value)
    }
}

/// `collapseExactAdjacentTextRepeats(value)`, for message-fetch.
pub fn collapse_exact_adjacent_text_repeats_value(ctx: &mut Ctx<'_>, value: &Value) -> Js {
    collapse_exact_adjacent_text_repeats(ctx, value)
}

// ------------------------------------------------------------------ streaming deltas

/// `streamingRepeatTailStart`: the start of the line before the last line.
fn streaming_repeat_tail_start(value: &[u16]) -> usize {
    match last_index_of_unit(value, NEWLINE, value.len()) {
        Some(last_break) if last_break > 0 => {
            if plant::on("part-delta-tail-from-last-line") {
                return last_break + 1;
            }
            last_index_of_unit(value, NEWLINE, last_break - 1).map_or(0, |at| at + 1)
        }
        _ => 0,
    }
}

/// `isFullFrameReplay(existing, delta)`: `delta.length >= 32 && existing.endsWith(delta)`.
fn is_full_frame_replay(existing: &Value, delta: &Value) -> Js<bool> {
    if !at_least(&get(delta, "length", "delta.length")?, MIN_FULL_FRAME_DUPLICATE_LENGTH as f64)? {
        return Ok(false);
    }
    let text = string_method(existing, "endsWith", "existing.endsWith")?;
    Ok(text.ends_with(&to_string(delta)?))
}

fn append_streaming_text_delta(ctx: &mut Ctx<'_>, existing_value: &Value, delta: &Value) -> Js {
    let existing = or_empty(existing_value);
    if strict_equals(&get(delta, "length", "delta.length")?, &Value::Number(0.0)) {
        return Ok(existing);
    }
    if strict_equals(&get(&existing, "length", "existing.length")?, &Value::Number(0.0)) {
        return collapse_exact_adjacent_text_repeats(ctx, delta);
    }
    if is_full_frame_replay(&existing, delta)? {
        return Ok(existing);
    }
    let combined = add(&existing, delta)?;
    let limit = if plant::on("part-delta-scan-limit-strict") {
        MAX_JAMMED_DUPLICATE_SCAN_LENGTH as f64 - 1.0
    } else {
        MAX_JAMMED_DUPLICATE_SCAN_LENGTH as f64
    };
    if at_most(&get(&combined, "length", "combined.length")?, limit)? {
        return collapse_exact_adjacent_text_repeats(ctx, &combined);
    }
    // Past the scan limit only adjacent line repeats collapse, and only the delta with the last two lines.
    let existing_text = string_method(&existing, "lastIndexOf", "value.lastIndexOf")?;
    let Value::String(combined_text) = &combined else {
        return Err(refuse_text(&combined, "the combined value"));
    };
    let tail_start = streaming_repeat_tail_start(&existing_text);
    let tail = &combined_text[tail_start.min(combined_text.len())..];
    let collapsed_tail = if plant::on("part-delta-tail-dedupe-skipped") {
        tail.to_vec()
    } else {
        collapse_line_repeats(tail)
    };
    if collapsed_tail.len() == tail.len() {
        return Ok(combined);
    }
    repeat_collapsed(ctx, "collapseLineRepeats", tail.len() - collapsed_tail.len())?;
    Ok(text_value(&concat(&existing_text[..tail_start], &collapsed_tail)))
}

/// `appendStreamingOutputDelta`: tool output keeps its repeats; only a replayed full frame is dropped.
fn append_streaming_output_delta(existing_value: &Value, delta: &Value) -> Js {
    let existing = or_empty(existing_value);
    if strict_equals(&get(delta, "length", "delta.length")?, &Value::Number(0.0)) || is_full_frame_replay(&existing, delta)? {
        return Ok(existing);
    }
    add(&existing, delta)
}

pub(crate) fn append_streaming_field_delta(ctx: &mut Ctx<'_>, field: &Value, existing_value: &Value, delta: &Value) -> Js {
    if field.is_str("output") && !plant::on("part-delta-output-collapsed") {
        append_streaming_output_delta(existing_value, delta)
    } else {
        append_streaming_text_delta(ctx, existing_value, delta)
    }
}
