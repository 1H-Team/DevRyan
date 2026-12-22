//! `packages/ui/src/lib/messages/actionablePlan.ts` (family `actionable-plan`, package C11; inlined by
//! `plan-revisions`, `session-plan-selection` and the plan detectors): plan cards (the `<!--plan-->` sentinel, the
//! structured-heading fallback, plans in reasoning parts and plans that straddle reasoning and text), plan-mode intent,
//! and the plan implementation marker (`JSON.parse` of its body). Its regular expressions run on the engine's regex
//! engine (`crate::js::regex`), copied from the TypeScript (the census lists them).
//!
//! The module's two `WeakMap` caches are module state keyed by identity: the resolution of a parts array (per plan-mode
//! flag) and the projection of a reasoning part. A cached object is handed back again, so identity in results within a
//! unit depends on them, and a parts array changed in place after it was resolved keeps its first resolution: both are
//! reproduced by `PlanCards`, one per unit of every family that inlines the module.

use std::collections::HashMap;

use crate::ctx::Ctx;
use crate::js::regex::Literal;
use crate::js::string::{starts_with_at, trim, trim_end, trim_start};
use crate::js::{
    Js, Kind, Obj, Str, Value, error, get, get_key, get_opt, iterate, json_parse, json_stringify, s, spread, string, to_number, to_primitive_number, to_string,
    truthy,
};
use crate::plant;

use super::message_order::present_items;
use super::{Instance, arg};

pub const EXPORTS: &[&str] = &[
    "findPlanCardSentinel",
    "stripPlanCardSentinel",
    "splitPlanCardSentinel",
    "buildPlanImplementationRequestMarker",
    "parsePlanImplementationRequestPart",
    "getPlanBlockId",
    "getPlanImplementationKey",
    "isPlanModeInstructionPart",
    "hasPlanImplementationRequestPart",
    "isManagedPlanMaintenanceMessage",
    "isPlanSelectionMaintenanceMessage",
    "resolvePlanTurnIntent",
    "isPlanModeUserMessage",
    "collectAssistantTextParts",
    "hasStructuredPlanBody",
    "resolvePlanCardSplit",
    "splitReasoningPartPlan",
    "projectReasoningOutsidePlan",
    "resolveMessagePlanCardResolution",
    "resolveMessagePlanCard",
    "joinAssistantTextParts",
    "findPlanCardReasoningPartIndex",
];

const PLAN_MODE_INSTRUCTION_PREFIX: &str = "User has requested to enter plan mode";
const PLAN_IMPLEMENTATION_REQUEST_PREFIX: &str = "[devryan-plan-action:v1] ";
const LEGACY_PLAN_IMPLEMENTATION_REQUEST_PREFIX: &str = "[openchamber-plan-action:v1] ";
const PROVIDER_RECOVERY_PREFIX: &str = "[devryan-provider-recovery:v1:";
const OPEN_TODO_CONTINUATION_PREFIX: &str = "[devryan-open-todo-continuation:v1]\n";
const LEGACY_OPEN_TODO_CONTINUATION_PROMPT: &str = "Your turn ended with open todos. If a plan deviation stopped you, classify it (Class 1: note it and continue; Class 2: ask with the question tool) and continue from the first open todo. If everything is done, mark the todos complete and give the final summary.";

const PLAN_MODE_SECTION_HEADINGS: [&str; 15] = [
    "context",
    "critical files",
    "implementation",
    "visual details",
    "verification",
    "constraints & assumptions",
    "constraints",
    "assumptions",
    "steps",
    "implementation steps",
    "approach",
    "files to change",
    "testing",
    "verification steps",
    "risks",
];

const PLAN_CARD_SENTINEL: &str = "<!--plan-->";

static MARKDOWN_HEADING_LINE: Literal = Literal::new(r"^\s{0,3}(#{1,4})\s+(.+?)\s*$", "");
static SENTINEL_TOKEN: Literal = Literal::new(r"`{0,3}<!--\s*plan\s*-->`{0,3}", "");
static SENTINEL_STRIP: Literal = Literal::new(r"\s*`{0,3}<!--\s*plan\s*-->`{0,3}\s*", "");
static SENTINEL_LINE: Literal = Literal::new(r"(^|[\r\n])([ \t]*`{0,3}<!--\s*plan\s*-->`{0,3}[ \t]*)(?:\r?\n|$)", "");
static SENTINEL_MARKERS: Literal = Literal::new(r"(^|[\r\n])([ \t]*`{0,3}<!--\s*plan\s*-->`{0,3}[ \t]*)(?=\r?\n|$)", "g");
static CONTROL_CHARACTER: Literal = Literal::new(r"\p{Cc}", "u");
static WHITESPACE_RUN: Literal = Literal::new(r"\s+", "g");
static LINE_BREAK: Literal = Literal::new(r"\r?\n", "");
static LEADING_BACKTICKS: Literal = Literal::new(r"^`{1,3}", "");
static ANY_SPACE: Literal = Literal::new(r"\s", "g");

// ------------------------------------------------------------------ small JavaScript at the boundary

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn eq(text: &[u16], literal: &str) -> bool {
    text.iter().copied().eq(literal.encode_utf16())
}

fn starts(text: &[u16], prefix: &str) -> bool {
    starts_with_at(text, &units(prefix), 0)
}

/// `text.slice(start, end)` for code-unit positions the module computed (clamped, `start > end` empty).
fn slice(text: &[u16], start: usize, end: usize) -> Str {
    let end = end.min(text.len());
    let start = start.min(end);
    text[start..end].into()
}

/// `ToIntegerOrInfinity` of a `slice` argument made relative to `len` (`undefined`: `len`), clamped to `0..=len`.
fn relative_index(value: &Value, len: usize) -> Js<usize> {
    let number = match value {
        Value::Undefined => return Ok(len),
        Value::Object(_) => to_number(&to_primitive_number(value)?),
        other => to_number(other),
    };
    let integer = if number.is_nan() { 0.0 } else { number.trunc() };
    let len_f = len as f64;
    Ok(if integer < 0.0 {
        (len_f + integer).max(0.0) as usize
    } else {
        integer.min(len_f) as usize
    })
}

/// A fresh plain object of these members, in order.
fn record(members: Vec<(&str, Value)>) -> Value {
    Value::Object(Obj::object_from(members.into_iter().map(|(key, value)| (s(key), value)).collect()))
}

fn string_value(text: Str) -> Value {
    Value::String(text)
}

/// `part.type`, the engine's TypeError on `null` and `undefined`.
fn part_type(part: &Value) -> Js {
    get(part, "type", "part.type")
}

/// `getPartText(part)`: the longest of the part's string `text`, `content` and `value` (the first on a tie).
pub(crate) fn part_text(part: &Value) -> Js<Str> {
    let raw = get(part, "text", "textPart.text")?;
    let content = get(part, "content", "textPart.content")?;
    let value = get(part, "value", "textPart.value")?;
    let mut best: Str = s("");
    for candidate in [raw, content, value] {
        if let Value::String(text) = candidate
            && (text.len() > best.len() || (plant::on("actionable-plan-part-text-last-tie") && text.len() == best.len() && !text.is_empty()))
        {
            best = text;
        }
    }
    Ok(best)
}

/// `(parts ?? [])` as `some` visits it: present members of an array, the engine's TypeError for anything else.
fn parts_or_empty(parts: &Value, method: &str) -> Js<Vec<Value>> {
    if parts.is_nullish() { Ok(Vec::new()) } else { present_items(parts, method) }
}

/// `parts[index]`.
fn element(parts: &Value, index: usize) -> Js {
    get_key(parts, &units(&index.to_string()), "parts[index]")
}

/// An array's present members with their indices (what `forEach` and `flatMap` visit).
fn present_indexed(parts: &Value, method: &str) -> Js<Vec<(usize, Value)>> {
    match parts.as_object().filter(|object| object.is_array()) {
        Some(object) => Ok(object
            .present_elements_indexed()
            .into_iter()
            .map(|(index, value)| (index as usize, value))
            .collect()),
        None => Err(error(
            "TypeError",
            &format!("client-engine: {method} of a value that is no array is not reproduced"),
        )),
    }
}

// ------------------------------------------------------------------ the sentinel

/// `findPlanCardSentinel(text)`.
pub fn find_plan_card_sentinel(text: &Value) -> f64 {
    let Value::String(text) = text else { return -1.0 };
    if text.is_empty() {
        return -1.0;
    }
    SENTINEL_TOKEN.regexp().exec(text).map_or(-1.0, |found| found.index as f64)
}

/// `stripPlanCardSentinel(text)`.
pub fn strip_plan_card_sentinel(text: &Value) -> Value {
    let Value::String(units_of) = text else { return text.clone() };
    if units_of.is_empty() {
        return text.clone();
    }
    string_value(SENTINEL_STRIP.replace(units_of, if plant::on("actionable-plan-strip-to-nothing") { "" } else { "\n" }))
}

/// A plan card split (`PlanCardSentinelSplit`).
#[derive(Clone)]
pub(crate) struct Split {
    pub preamble: Str,
    pub plan: Str,
    pub source: &'static str,
}

impl Split {
    pub(crate) fn value(&self) -> Value {
        record(vec![
            ("preambleText", string_value(self.preamble.clone())),
            ("planText", string_value(self.plan.clone())),
            ("source", Value::str(self.source)),
        ])
    }
}

/// `splitPlanCardSentinel(text)` on a string.
fn split_plan_card_sentinel_text(text: &[u16]) -> Option<Split> {
    if text.is_empty() {
        return None;
    }
    let found = SENTINEL_LINE.regexp().exec(text)?;
    let line_prefix = found.group(text, 1).map_or(0, |prefix| prefix.len());
    let sentinel_start = found.index + line_prefix;
    let plan_start = if plant::on("actionable-plan-sentinel-line-kept") {
        sentinel_start
    } else {
        found.end
    };
    Some(Split {
        preamble: slice(text, 0, sentinel_start),
        plan: slice(text, plan_start, text.len()),
        source: "sentinel",
    })
}

fn split_plan_card_sentinel(text: &Value) -> Option<Split> {
    match text {
        Value::String(text) => split_plan_card_sentinel_text(text),
        _ => None,
    }
}

// ------------------------------------------------------------------ the implementation marker

/// `buildPlanImplementationRequestMarker({ sourceSessionId, sourceMessageId, planIndex, projectDirectory, version })`.
pub fn build_plan_implementation_request_marker(input: &Value) -> Js {
    let read = |key: &str| get(input, key, "{ sourceSessionId, sourceMessageId, planIndex, projectDirectory, version }");
    let source_session_id = read("sourceSessionId")?;
    let source_message_id = read("sourceMessageId")?;
    let plan_index = read("planIndex")?;
    let project_directory = read("projectDirectory")?;
    let version = read("version")?;
    let mut members = vec![
        ("action", Value::str("implement")),
        ("sourceSessionId", source_session_id),
        ("sourceMessageId", source_message_id),
        ("planIndex", plan_index),
    ];
    if !matches!(project_directory, Value::Undefined) {
        members.push(("projectDirectory", project_directory));
    }
    if !matches!(version, Value::Undefined) && !plant::on("actionable-plan-marker-version-dropped") {
        members.push(("version", version));
    }
    let json = json_stringify(&record(members))?.unwrap_or_else(|| s("undefined"));
    Ok(string_value(string::concat(&[&units(PLAN_IMPLEMENTATION_REQUEST_PREFIX), &json])))
}

/// `Number.isSafeInteger(value)`.
fn is_safe_integer(value: &Value) -> bool {
    matches!(value, Value::Number(number) if number.is_finite() && number.trunc() == *number && number.abs() <= 9_007_199_254_740_991.0)
}

/// The body of `parsePlanImplementationRequestPart` inside its `try` (whatever it throws is caught: `null`).
fn parse_marker_body(body: &[u16]) -> Js {
    let parsed = json_parse(body)?;
    let action = get(&parsed, "action", "parsed.action")?;
    if !action.is_str("implement") {
        return Ok(Value::Null);
    }
    let source_session_id = get(&parsed, "sourceSessionId", "parsed.sourceSessionId")?;
    match &source_session_id {
        Value::String(text) if !trim(text).is_empty() => {}
        _ => return Ok(Value::Null),
    }
    let source_message_id = get(&parsed, "sourceMessageId", "parsed.sourceMessageId")?;
    match &source_message_id {
        Value::String(text) if !trim(text).is_empty() => {}
        _ => return Ok(Value::Null),
    }
    let plan_index = get(&parsed, "planIndex", "parsed.planIndex")?;
    if !is_safe_integer(&plan_index) || plan_index.as_number().is_some_and(|number| number < 0.0) {
        return Ok(Value::Null);
    }
    let project_directory = get(&parsed, "projectDirectory", "parsed.projectDirectory")?;
    if !matches!(project_directory, Value::Undefined) {
        let valid = match &project_directory {
            Value::String(text) => {
                !trim(text).is_empty() && (text.len() <= 4096 || plant::on("actionable-plan-directory-length-unchecked")) && !CONTROL_CHARACTER.test(text)
            }
            _ => false,
        };
        if !valid {
            return Ok(Value::Null);
        }
    }
    let version = get(&parsed, "version", "parsed.version")?;
    let mut members = vec![
        ("action", Value::str("implement")),
        ("sourceSessionId", source_session_id),
        ("sourceMessageId", source_message_id),
        ("planIndex", plan_index),
    ];
    // The TypeScript spreads the version before the project directory.
    if matches!(version, Value::String(_)) {
        members.push(("version", version));
    }
    if matches!(project_directory, Value::String(_)) {
        members.push(("projectDirectory", project_directory));
    }
    Ok(record(members))
}

/// `parsePlanImplementationRequestPart(part)`.
pub fn parse_plan_implementation_request_part(part: &Value) -> Js {
    if !truthy(part) || !part_type(part)?.is_str("text") {
        return Ok(Value::Null);
    }
    if !matches!(get(part, "synthetic", "textPart.synthetic")?, Value::Bool(true)) && !plant::on("actionable-plan-marker-synthetic-unchecked") {
        return Ok(Value::Null);
    }
    let raw = part_text(part)?;
    let text = trim(&raw);
    let prefix = [PLAN_IMPLEMENTATION_REQUEST_PREFIX, LEGACY_PLAN_IMPLEMENTATION_REQUEST_PREFIX]
        .into_iter()
        .find(|candidate| starts(text, candidate));
    let Some(prefix) = prefix else { return Ok(Value::Null) };
    Ok(parse_marker_body(&text[prefix.encode_utf16().count()..]).unwrap_or(Value::Null))
}

/// `getPlanBlockId(assistantMessageId, planIndex)`.
pub fn get_plan_block_id(assistant_message_id: &Value, plan_index: &Value) -> Js<Str> {
    Ok(string::concat(&[&to_string(assistant_message_id)?, &units(":plan:"), &to_string(plan_index)?]))
}

/// `getPlanImplementationKey(sessionId, planBlockId)`.
pub fn get_plan_implementation_key(session_id: &Value, plan_block_id: &Value) -> Js<Str> {
    Ok(string::concat(&[&to_string(session_id)?, &units(":"), &to_string(plan_block_id)?]))
}

// ------------------------------------------------------------------ plan-mode intent

/// `isPlanModeInstructionPart(part)`.
pub fn is_plan_mode_instruction_part(part: &Value) -> Js<bool> {
    if !matches!(get(part, "synthetic", "textPart.synthetic")?, Value::Bool(true)) {
        return Ok(false);
    }
    Ok(starts(trim(&part_text(part)?), PLAN_MODE_INSTRUCTION_PREFIX))
}

/// `isPlanModeMetadata(message)`.
fn is_plan_mode_metadata(message: &Value) -> Js<bool> {
    if let Value::String(mode) = get(message, "mode", "candidate.mode")?
        && eq(&string::to_lower_case(trim(&mode)), "plan")
    {
        return Ok(true);
    }
    let metadata = get(message, "metadata", "candidate.metadata")?;
    Ok(matches!(get_opt(&metadata, "devryanPlanMode"), Value::Bool(true))
        || (matches!(get_opt(&metadata, "openchamberPlanMode"), Value::Bool(true)) && !plant::on("actionable-plan-legacy-metadata-ignored")))
}

/// `hasPlanImplementationRequestPart(parts)`.
pub fn has_plan_implementation_request_part(parts: &Value) -> Js<bool> {
    for part in parts_or_empty(parts, "(parts ?? []).some")? {
        if !matches!(parse_plan_implementation_request_part(&part)?, Value::Null) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `isManagedPlanMaintenanceMessage(parts)`.
pub fn is_managed_plan_maintenance_message(parts: &Value) -> Js<bool> {
    if has_plan_implementation_request_part(parts)? {
        return Ok(false);
    }
    for part in parts_or_empty(parts, "(parts ?? []).some")? {
        if !part_type(&part)?.is_str("text") || !matches!(get(&part, "synthetic", "part.synthetic")?, Value::Bool(true)) {
            continue;
        }
        let text = part_text(&part)?;
        if starts(&text, PROVIDER_RECOVERY_PREFIX)
            || starts(&text, OPEN_TODO_CONTINUATION_PREFIX)
            || (eq(&text, LEGACY_OPEN_TODO_CONTINUATION_PROMPT) && !plant::on("actionable-plan-legacy-wake-ignored"))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `isPlanSelectionMaintenanceMessage(parts)`.
pub fn is_plan_selection_maintenance_message(parts: &Value) -> Js<bool> {
    if has_plan_implementation_request_part(parts)? {
        return Ok(false);
    }
    if is_managed_plan_maintenance_message(parts)? {
        return Ok(true);
    }
    for part in present_items(parts, "parts.some")? {
        let kind = part_type(&part)?;
        if kind.is_str("compaction") {
            return Ok(true);
        }
        if kind.is_str("text")
            && matches!(get(&part, "synthetic", "part.synthetic")?, Value::Bool(true))
            && matches!(get_opt(&get(&part, "metadata", "part.metadata")?, "compaction_continue"), Value::Bool(true))
            && !plant::on("actionable-plan-compaction-continue-ignored")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A user turn's plan intent (`PlanTurnIntent`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Intent {
    Implement,
    Plan,
    Maintenance,
    None,
}

impl Intent {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Intent::Implement => "implement",
            Intent::Plan => "plan",
            Intent::Maintenance => "maintenance",
            Intent::None => "none",
        }
    }
}

/// `resolvePlanTurnIntent(message, parts, recordedPlanMode)`.
pub(crate) fn resolve_plan_turn_intent(message: &Value, parts: &Value, recorded_plan_mode: &Value) -> Js<Intent> {
    if !truthy(message) || !get(message, "role", "message.role")?.is_str("user") {
        return Ok(Intent::None);
    }
    if has_plan_implementation_request_part(parts)? {
        return Ok(Intent::Implement);
    }
    if is_managed_plan_maintenance_message(parts)? && !plant::on("actionable-plan-maintenance-is-plan") {
        return Ok(Intent::Maintenance);
    }
    if truthy(recorded_plan_mode) {
        return Ok(Intent::Plan);
    }
    if is_plan_mode_metadata(message)? {
        return Ok(Intent::Plan);
    }
    for part in parts_or_empty(parts, "(parts ?? []).some")? {
        if is_plan_mode_instruction_part(&part)? {
            return Ok(Intent::Plan);
        }
    }
    Ok(Intent::None)
}

/// `isPlanModeUserMessage(message, parts, recordedPlanMode)`.
pub(crate) fn is_plan_mode_user_message(message: &Value, parts: &Value, recorded_plan_mode: &Value) -> Js<bool> {
    Ok(resolve_plan_turn_intent(message, parts, recorded_plan_mode)? == Intent::Plan)
}

// ------------------------------------------------------------------ structured plans

/// `collectAssistantTextParts(parts)` (`for...of`: holes as `undefined`).
pub(crate) fn collect_assistant_text_parts(parts: &Value) -> Js<Vec<Str>> {
    let mut out = Vec::new();
    for part in iterate(parts, "for (const part of parts)")? {
        if !part_type(&part)?.is_str("text") {
            continue;
        }
        let text = part_text(&part)?;
        let trimmed = trim(&text);
        if !trimmed.is_empty() {
            out.push(trimmed.into());
        }
    }
    Ok(out)
}

fn join_lines(chunks: &[Str]) -> Str {
    let mut out: Vec<u16> = Vec::new();
    for (index, chunk) in chunks.iter().enumerate() {
        if index > 0 {
            out.push(u16::from(b'\n'));
        }
        out.extend_from_slice(chunk);
    }
    out.into()
}

/// `heading.trim().toLowerCase().replace(/\s+/g, ' ')`.
fn normalize_plan_section_heading(heading: &[u16]) -> Str {
    WHITESPACE_RUN.replace(&string::to_lower_case(trim(heading)), " ")
}

/// `text.split(/\r?\n/)`.
fn lines_of(text: &[u16]) -> Vec<Str> {
    LINE_BREAK
        .regexp()
        .split(text, None)
        .into_iter()
        .map(|line| line.unwrap_or_else(|| s("")))
        .collect()
}

/// Whether a line is a plan heading: level 1, or a known section (`MARKDOWN_HEADING_LINE` on the line).
fn is_plan_heading(line: &[u16]) -> bool {
    let Some(found) = MARKDOWN_HEADING_LINE.regexp().exec(line) else {
        return false;
    };
    let level = found.group(line, 1).map_or(0, |hashes| hashes.len());
    let heading = normalize_plan_section_heading(&found.group(line, 2).unwrap_or_else(|| s("")));
    let known = PLAN_MODE_SECTION_HEADINGS[..if plant::on("actionable-plan-risks-heading-unknown") { 14 } else { 15 }]
        .iter()
        .any(|name| eq(&heading, name));
    level == 1 || known
}

/// `countPlanModeSectionHeadings(text)`.
fn count_plan_mode_section_headings(text: &[u16]) -> usize {
    if text.is_empty() {
        return 0;
    }
    lines_of(text).iter().filter(|line| is_plan_heading(line)).count()
}

/// `findStructuredPlanStartIndex(text)`: the offset counts one unit per line break, a `\r\n` included (as the
/// TypeScript does).
fn find_structured_plan_start_index(text: &[u16]) -> Option<usize> {
    if text.is_empty() {
        return None;
    }
    let mut offset = 0;
    for line in lines_of(text) {
        if is_plan_heading(&line) {
            return Some(offset);
        }
        offset += line.len() + 1;
    }
    None
}

/// `splitStructuredPlanFallback(text, source)`.
fn split_structured_plan_fallback(text: &[u16], source: &'static str) -> Option<Split> {
    let plan_start = find_structured_plan_start_index(text)?;
    let plan = slice(text, plan_start, text.len());
    let minimum = if plant::on("actionable-plan-one-heading-plan") { 1 } else { 2 };
    if count_plan_mode_section_headings(&plan) < minimum {
        return None;
    }
    Some(Split {
        preamble: slice(text, 0, plan_start),
        plan,
        source,
    })
}

fn split_structured_plan_fallback_value(text: &Value, source: &'static str) -> Option<Split> {
    match text {
        Value::String(text) => split_structured_plan_fallback(text, source),
        _ => None,
    }
}

/// `hasStructuredPlanBody(text)`.
pub fn has_structured_plan_body(text: &Value) -> bool {
    split_structured_plan_fallback_value(text, "structured").is_some()
}

/// `options.isPlanModeSource === true` (the engine's TypeError when `options` is `null`).
fn plan_mode_source(options: &Value) -> Js<bool> {
    Ok(matches!(get(options, "isPlanModeSource", "options.isPlanModeSource")?, Value::Bool(true)))
}

/// `options = {}`: a default for `undefined` only.
fn options_or_default(options: &Value) -> Value {
    match options {
        Value::Undefined => Value::Object(Obj::object()),
        other => other.clone(),
    }
}

/// `resolvePlanCardSplit(text, options)`.
fn resolve_plan_card_split(text: &Value, options: &Value) -> Js<Option<Split>> {
    if let Some(split) = split_plan_card_sentinel(text) {
        return Ok(Some(split));
    }
    if !plan_mode_source(options)? {
        return Ok(None);
    }
    Ok(split_structured_plan_fallback_value(text, "structured"))
}

/// `splitReasoningPartPlan(text)`.
fn split_reasoning_part_plan(text: &Value) -> Option<Split> {
    let Value::String(units_of) = text else { return None };
    if units_of.is_empty() {
        return None;
    }
    if let Some(split) = split_plan_card_sentinel_text(units_of)
        && !trim(&split.plan).is_empty()
    {
        return Some(Split { source: "reasoning", ..split });
    }
    split_structured_plan_fallback(units_of, "reasoning")
}

// ------------------------------------------------------------------ plan sources across parts

/// A `PlanCardPartRange` object, kept as the object the module made (it may sit in two arrays of one result).
#[derive(Clone)]
struct Range {
    object: Value,
    part_index: usize,
}

fn range(part_index: usize, start: usize, end: usize) -> Range {
    Range {
        object: record(vec![
            ("partIndex", Value::Number(part_index as f64)),
            ("start", Value::Number(start as f64)),
            ("end", Value::Number(end as f64)),
        ]),
        part_index,
    }
}

fn array_of_ranges(ranges: &[Range]) -> Value {
    Value::Object(Obj::array(ranges.iter().map(|range| range.object.clone()).collect()))
}

struct Span {
    part_index: usize,
    start: usize,
    end: usize,
    raw_start: usize,
}

/// `PlanSourceText`.
struct Source {
    text: Vec<u16>,
    spans: Vec<Span>,
}

/// `joinPlanSourceParts(parts, indexes)`.
fn join_plan_source_parts(parts: &Value, indexes: &[usize]) -> Js<Source> {
    let mut text: Vec<u16> = Vec::new();
    let mut spans = Vec::new();
    let sentinel = units(PLAN_CARD_SENTINEL);
    for part_index in indexes {
        let raw = part_text(&element(parts, *part_index)?)?;
        let trimmed = trim(&raw);
        if trimmed.is_empty() {
            continue;
        }
        let last_break = text.iter().rposition(|unit| *unit == u16::from(b'\n')).map_or(0, |at| at + 1);
        let last_line = trim(&text[last_break..]).to_vec();
        let last_line = LEADING_BACKTICKS.replace(&last_line, "");
        let last_line = ANY_SPACE.replace(&last_line, "");
        let split_marker =
            !last_line.is_empty() && *last_line != sentinel[..] && sentinel.starts_with(&last_line) && !plant::on("actionable-plan-split-marker-newline");
        if !text.is_empty() && !split_marker {
            text.push(u16::from(b'\n'));
        }
        let start = text.len();
        text.extend_from_slice(trimmed);
        spans.push(Span {
            part_index: *part_index,
            start,
            end: text.len(),
            raw_start: raw.len() - trim_start(&raw).len(),
        });
    }
    Ok(Source { text, spans })
}

/// `sourcePartRanges(source, start, end)`.
fn source_part_ranges(source: &Source, start: usize, end: Option<usize>) -> Vec<Range> {
    let end = end.unwrap_or(source.text.len());
    source
        .spans
        .iter()
        .filter_map(|span| {
            let from = start.max(span.start);
            let to = end.min(span.end);
            (to > from).then(|| range(span.part_index, span.raw_start + from - span.start, span.raw_start + to - span.start))
        })
        .collect()
}

/// `ReasoningPlanCandidate`.
struct Candidate {
    split: Split,
    ranges: Vec<Range>,
    /// The `ranges` array itself (handed out as a resolution's `sourceRanges`).
    ranges_array: Value,
    consumed: Vec<Range>,
    last_part_index: usize,
}

impl Candidate {
    fn new(split: Split, ranges: Vec<Range>, consumed: Option<Vec<Range>>, last_part_index: usize) -> Candidate {
        let ranges_array = array_of_ranges(&ranges);
        Candidate {
            split,
            consumed: consumed.unwrap_or_else(|| ranges.clone()),
            ranges,
            ranges_array,
            last_part_index,
        }
    }

    /// `candidate.ranges[0].partIndex`.
    fn first_part_index(&self) -> Js<usize> {
        self.ranges
            .first()
            .map(|range| range.part_index)
            .ok_or_else(|| error("TypeError", "client-engine: undefined has no members (candidate.ranges[0].partIndex)"))
    }
}

/// `collectReasoningPlans(parts)`'s `flush`.
fn flush_reasoning(parts: &Value, indexes: &[usize], candidates: &mut Vec<Candidate>) -> Js<()> {
    if indexes.is_empty() {
        return Ok(());
    }
    let source = join_plan_source_parts(parts, indexes)?;
    let text = &source.text;
    let markers = SENTINEL_MARKERS.regexp().match_all(text)?;
    let last_part_index = indexes[indexes.len() - 1];
    let marker_start = |marker: &crate::js::regex::Match| marker.index + marker.group(text, 1).map_or(0, |prefix| prefix.len());
    let mut candidate = None;
    for index in (0..markers.len()).rev() {
        let marker = &markers[index];
        let start = marker_start(marker);
        let marker_end = marker.end;
        let body_start = marker_end
            + if starts_with_at(text, &units("\r\n"), marker_end) {
                2
            } else if text.get(marker_end) == Some(&u16::from(b'\n')) {
                1
            } else {
                0
            };
        let end = if plant::on("actionable-plan-draft-runs-to-end") {
            text.len()
        } else {
            markers.get(index + 1).map_or(text.len(), marker_start)
        };
        let plan = trim_end(&slice(text, body_start, end)).to_vec();
        if trim(&plan).is_empty() {
            continue;
        }
        candidate = Some(Candidate::new(
            Split {
                preamble: slice(text, 0, start),
                plan: plan.into(),
                source: "reasoning",
            },
            source_part_ranges(&source, start, Some(end)),
            Some(source_part_ranges(&source, marker_start(&markers[0]), None)),
            last_part_index,
        ));
        if !plant::on("actionable-plan-earliest-draft") {
            break;
        }
    }
    if candidate.is_none()
        && markers.is_empty()
        && let Some(split) = split_structured_plan_fallback(text, "reasoning")
    {
        let ranges = source_part_ranges(&source, split.preamble.len(), None);
        candidate = Some(Candidate::new(split, ranges, None, last_part_index));
    }
    if candidate.is_none() && !markers.is_empty() {
        let marker = &markers[markers.len() - 1];
        let start = marker_start(marker);
        candidate = Some(Candidate::new(
            Split {
                preamble: slice(text, 0, start),
                plan: s(""),
                source: "reasoning",
            },
            source_part_ranges(&source, start, None),
            Some(source_part_ranges(&source, marker_start(&markers[0]), None)),
            last_part_index,
        ));
    }
    if let Some(candidate) = candidate {
        candidates.push(candidate);
    }
    Ok(())
}

/// `collectReasoningPlans(parts)`.
fn collect_reasoning_plans(parts: &Value) -> Js<Vec<Candidate>> {
    let mut candidates = Vec::new();
    let mut indexes: Vec<usize> = Vec::new();
    for (index, part) in present_indexed(parts, "parts.forEach")? {
        let kind = part_type(&part)?;
        if kind.is_str("reasoning") {
            indexes.push(index);
        } else if !kind.is_str("step-start") && !kind.is_str("step-finish") {
            flush_reasoning(parts, &indexes, &mut candidates)?;
            indexes.clear();
        }
    }
    flush_reasoning(parts, &indexes, &mut candidates)?;
    Ok(candidates)
}

/// `buildReasoningPlanPreamble(parts, reasoningPartIndex, includeAllText)`.
fn build_reasoning_plan_preamble(parts: &Value, reasoning_part_index: usize, include_all_text: bool) -> Js<Str> {
    let scope = if include_all_text {
        parts.clone()
    } else {
        // `parts.slice(0, reasoningPartIndex)`: holes kept.
        let Some(object) = parts.as_object() else {
            return Err(error("TypeError", "client-engine: parts.slice of a value that is no array is not reproduced"));
        };
        let sliced = match &object.borrow().kind {
            Kind::Array { elements, .. } => {
                let end = (reasoning_part_index as u32).min(elements.len());
                elements.slice(0, end)
            }
            _ => return Err(error("TypeError", "client-engine: parts.slice of a value that is no array is not reproduced")),
        };
        Value::Object(Obj::array_of(sliced))
    };
    let mut chunks = collect_assistant_text_parts(&scope)?;
    for index in 0..reasoning_part_index {
        let part = element(parts, index)?;
        if !get_opt(&part, "type").is_str("reasoning") {
            continue;
        }
        let text = part_text(&part)?;
        let trimmed = trim(&text);
        if !trimmed.is_empty() {
            chunks.push(trimmed.into());
        }
    }
    let chunks: Vec<Str> = chunks.into_iter().filter(|chunk| !trim(chunk).is_empty()).collect();
    let preamble = join_lines(&chunks);
    Ok(if preamble.is_empty() {
        preamble
    } else {
        string::concat(&[&preamble, &units("\n")])
    })
}

/// A `MessagePlanCardResolution` under construction.
struct Resolution {
    split: Split,
    reasoning_part_index: f64,
    source_ranges: Value,
}

impl Resolution {
    fn value(self, reasoning_ranges: &Value) -> Value {
        record(vec![
            ("split", self.split.value()),
            ("reasoningPartIndex", Value::Number(self.reasoning_part_index)),
            ("sourceRanges", self.source_ranges),
            ("reasoningRanges", reasoning_ranges.clone()),
        ])
    }
}

/// `resolveReasoningStraddlePlan(parts, textSplit, candidates, reasoningRanges)`.
fn resolve_reasoning_straddle_plan(parts: &Value, text_split: &Option<Split>, candidates: &[Candidate]) -> Js<Option<Resolution>> {
    // The TypeScript's loop over the candidates from the last returns on its first pass on every path: only the last
    // candidate is ever examined.
    let Some(candidate) = candidates.last() else { return Ok(None) };
    {
        let index = candidate.first_part_index()?;
        let reasoning_split = &candidate.split;
        let mut tail_indexes = Vec::new();
        for (part_index, part) in present_indexed(parts, "parts.flatMap")? {
            if part_index > candidate.last_part_index && part_type(&part)?.is_str("text") {
                tail_indexes.push(part_index);
            }
        }
        let tail_source = join_plan_source_parts(parts, &tail_indexes)?;
        let text_tail = &tail_source.text;
        if trim(text_tail).is_empty() {
            return Ok(None);
        }
        let starts_body_in_text = trim(&reasoning_split.plan).is_empty()
            && !tail_indexes.is_empty()
            && {
                // `!parts.slice(candidate.lastPartIndex + 1, tailIndexes[0]).some(part => part.type === 'tool')`
                let mut tool = false;
                for (part_index, part) in present_indexed(parts, "parts.slice")? {
                    if part_index > candidate.last_part_index && part_index < tail_indexes[0] && part_type(&part)?.is_str("tool") {
                        tool = true;
                        break;
                    }
                }
                !tool
            }
            && split_plan_card_sentinel_text(text_tail).is_none();
        if !starts_body_in_text && count_plan_mode_section_headings(text_tail) < 1 {
            return Ok(None);
        }
        let combined: Str = if reasoning_split.plan.is_empty() {
            text_tail.as_slice().into()
        } else {
            string::concat(&[&reasoning_split.plan, &units("\n"), text_tail])
        };
        if !starts_body_in_text && count_plan_mode_section_headings(&combined) < 2 {
            return Ok(None);
        }
        if let Some(text_split) = text_split
            && !trim(&text_split.plan).is_empty()
        {
            if !trim_end(&combined).ends_with(trim(&text_split.plan)) && !plant::on("actionable-plan-straddle-suffix-unchecked") {
                return Ok(None);
            }
            let first_line = LINE_BREAK
                .regexp()
                .split(trim_start(&text_split.plan), Some(1))
                .into_iter()
                .next()
                .flatten()
                .unwrap_or_else(|| s(""));
            if let Some(heading) = MARKDOWN_HEADING_LINE.regexp().exec(&first_line)
                && heading.group(&first_line, 1).map_or(0, |hashes| hashes.len()) == 1
            {
                return Ok(None);
            }
        }
        let mut source_ranges: Vec<Value> = candidate.ranges.iter().map(|range| range.object.clone()).collect();
        source_ranges.extend(source_part_ranges(&tail_source, 0, None).into_iter().map(|range| range.object));
        Ok(Some(Resolution {
            split: Split {
                preamble: build_reasoning_plan_preamble(parts, index, false)?,
                plan: combined,
                source: "reasoning",
            },
            reasoning_part_index: index as f64,
            source_ranges: Value::Object(Obj::array(source_ranges)),
        }))
    }
}

/// `computeMessagePlanCardResolution(parts, isPlanModeSource)`.
fn compute_message_plan_card_resolution(parts: &Value, is_plan_mode_source: bool) -> Js {
    let options = record(vec![("isPlanModeSource", Value::Bool(is_plan_mode_source))]);
    let text_parts = collect_assistant_text_parts(parts)?;
    if text_parts.is_empty() && !is_plan_mode_source {
        return Ok(Value::Null);
    }
    let joined = string_value(join_lines(&text_parts));
    let text_split = resolve_plan_card_split(&joined, &options)?;
    let candidates = if is_plan_mode_source { collect_reasoning_plans(parts)? } else { Vec::new() };
    let reasoning_ranges = Value::Object(Obj::array(
        candidates
            .iter()
            .flat_map(|candidate| candidate.consumed.iter().map(|range| range.object.clone()))
            .collect(),
    ));
    let resolve_text_source = |split: &Split| -> Js {
        let mut indexes = Vec::new();
        for (index, part) in present_indexed(parts, "parts.flatMap")? {
            if part_type(&part)?.is_str("text") {
                indexes.push(index);
            }
        }
        let source = join_plan_source_parts(parts, &indexes)?;
        Ok(Resolution {
            split: split.clone(),
            reasoning_part_index: -1.0,
            source_ranges: array_of_ranges(&source_part_ranges(&source, split.preamble.len(), None)),
        }
        .value(&reasoning_ranges))
    };
    let nonempty = |split: &Option<Split>| split.as_ref().is_some_and(|split| !trim(&split.plan).is_empty());
    if nonempty(&text_split)
        && let Some(split) = &text_split
        && split.source == "sentinel"
        && !plant::on("actionable-plan-sentinel-not-first")
    {
        return resolve_text_source(split);
    }
    if !is_plan_mode_source {
        return match &text_split {
            Some(split) if nonempty(&text_split) => resolve_text_source(split),
            _ => Ok(Value::Null),
        };
    }
    if let Some(straddle) = resolve_reasoning_straddle_plan(parts, &text_split, &candidates)? {
        return Ok(straddle.value(&reasoning_ranges));
    }
    if let Some(split) = &text_split
        && nonempty(&text_split)
    {
        return resolve_text_source(split);
    }
    if let Some(candidate) = candidates.iter().rev().find(|candidate| !trim(&candidate.split.plan).is_empty()) {
        let index = candidate.first_part_index()?;
        return Ok(Resolution {
            split: Split {
                preamble: build_reasoning_plan_preamble(parts, index, true)?,
                plan: candidate.split.plan.clone(),
                source: "reasoning",
            },
            reasoning_part_index: index as f64,
            source_ranges: candidate.ranges_array.clone(),
        }
        .value(&reasoning_ranges));
    }
    Ok(Value::Null)
}

/// A unit's module caches (`planCardResolutionCache`, `reasoningPreambleCache`), keyed by object identity.
#[derive(Default)]
pub struct PlanCards {
    /// Per parts array: the resolution with and without the plan-mode flag (`None`: not computed yet).
    resolutions: HashMap<u64, (Option<Value>, Option<Value>)>,
    /// Per reasoning part: the range start it was projected for and the projection.
    preambles: HashMap<u64, (Value, Value)>,
}

impl PlanCards {
    /// `resolveMessagePlanCardResolution(parts, options)`.
    pub(crate) fn resolve_message_plan_card_resolution(&mut self, parts: &Value, options: &Value) -> Js {
        let options = options_or_default(options);
        let turn_intent = get(&options, "turnIntent", "options.turnIntent")?;
        if turn_intent.is_str("implement") || turn_intent.is_str("maintenance") {
            return Ok(Value::Null);
        }
        let is_plan_mode_source = matches!(get(&options, "isPlanModeSource", "options.isPlanModeSource")?, Value::Bool(true));
        let key = parts.as_object().map(Obj::id);
        if let Some(key) = key
            && !plant::on("actionable-plan-cache-off")
            && let Some((plan_mode, other)) = self.resolutions.get(&key)
            && let Some(cached) = if is_plan_mode_source { plan_mode } else { other }
        {
            return Ok(cached.clone());
        }
        let resolution = compute_message_plan_card_resolution(parts, is_plan_mode_source)?;
        // `WeakMap.prototype.set` of a primitive key: a TypeError.
        let Some(key) = key else {
            return Err(error("TypeError", "client-engine: Invalid value used as weak map key"));
        };
        let entry = self.resolutions.entry(key).or_default();
        if is_plan_mode_source {
            entry.0 = Some(resolution.clone());
        } else {
            entry.1 = Some(resolution.clone());
        }
        Ok(resolution)
    }

    /// `resolveMessagePlanCard(parts, options)` as its split (`null` for none).
    pub(crate) fn resolve_message_plan_card(&mut self, parts: &Value, options: &Value) -> Js {
        let resolution = self.resolve_message_plan_card_resolution(parts, &options_or_default(options))?;
        if resolution.is_nullish() {
            return Ok(Value::Null);
        }
        let split = get_opt(&resolution, "split");
        Ok(if split.is_nullish() { Value::Null } else { split })
    }

    /// `resolveMessagePlanCard(parts, options)?.source`.
    pub(crate) fn source(&mut self, parts: &Value, options: &Value) -> Js<Value> {
        let split = self.resolve_message_plan_card(parts, options)?;
        Ok(get_opt(&split, "source"))
    }

    /// `findPlanCardReasoningPartIndex(parts, options)`.
    fn find_plan_card_reasoning_part_index(&mut self, parts: &Value, options: &Value) -> Js<Value> {
        let options = options_or_default(options);
        if !plan_mode_source(&options)? {
            return Ok(Value::Number(-1.0));
        }
        let resolution = self.resolve_message_plan_card_resolution(parts, &options)?;
        let index = get_opt(&resolution, "reasoningPartIndex");
        Ok(if index.is_nullish() { Value::Number(-1.0) } else { index })
    }

    /// `projectReasoningOutsidePlan(part, range)`.
    fn project_reasoning_outside_plan(&mut self, part: &Value, range: &Value) -> Js {
        if !part_type(part)?.is_str("reasoning") || !truthy(range) {
            return Ok(part.clone());
        }
        let start = get(range, "start", "range.start")?;
        let key = part.as_object().map(Obj::id);
        let cached = key
            .and_then(|key| self.preambles.get(&key))
            .filter(|_| !plant::on("actionable-plan-preamble-cache-off"));
        match cached {
            Some((cached_start, projected)) if crate::js::strict_equals(cached_start, &start) => return Ok(projected.clone()),
            // `cached?.start === range.start` with no entry and no start: `cached.projected` of `undefined`.
            None if matches!(start, Value::Undefined) => {
                return Err(error("TypeError", "client-engine: undefined has no members (cached.projected)"));
            }
            _ => {}
        }
        let raw = part_text(part)?;
        let text: Str = slice(&raw, 0, relative_index(&start, raw.len())?);
        let Some(key) = key else {
            return Err(error("TypeError", "client-engine: Invalid value used as weak map key"));
        };
        if trim(&text).is_empty() {
            self.preambles.insert(key, (start, Value::Null));
            return Ok(Value::Null);
        }
        let projected = spread(part);
        crate::js::set(&projected, s("text"), string_value(text.clone()));
        for key in ["content", "value"] {
            if matches!(get_opt(&Value::Object(projected.clone()), key), Value::String(_)) {
                crate::js::set(&projected, s(key), string_value(text.clone()));
            }
        }
        let projected = Value::Object(projected);
        self.preambles.insert(key, (start, projected.clone()));
        Ok(projected)
    }

    /// An export of the module (`None` for none).
    pub(crate) fn call(&mut self, export: &str, args: &[Value]) -> Option<Js> {
        let (first, second, third) = (arg(args, 0), arg(args, 1), arg(args, 2));
        let split_value = |split: Option<Split>| split.map_or(Value::Null, |split| split.value());
        let text_list = |texts: Vec<Str>| Value::Object(Obj::array(texts.into_iter().map(Value::String).collect()));
        Some(match export {
            "findPlanCardSentinel" => Ok(Value::Number(find_plan_card_sentinel(&first))),
            "stripPlanCardSentinel" => Ok(strip_plan_card_sentinel(&first)),
            "splitPlanCardSentinel" => Ok(split_value(split_plan_card_sentinel(&first))),
            "buildPlanImplementationRequestMarker" => build_plan_implementation_request_marker(&first),
            "parsePlanImplementationRequestPart" => parse_plan_implementation_request_part(&first),
            "getPlanBlockId" => get_plan_block_id(&first, &second).map(Value::String),
            "getPlanImplementationKey" => get_plan_implementation_key(&first, &second).map(Value::String),
            "isPlanModeInstructionPart" => is_plan_mode_instruction_part(&first).map(Value::Bool),
            "hasPlanImplementationRequestPart" => has_plan_implementation_request_part(&first).map(Value::Bool),
            "isManagedPlanMaintenanceMessage" => is_managed_plan_maintenance_message(&first).map(Value::Bool),
            "isPlanSelectionMaintenanceMessage" => is_plan_selection_maintenance_message(&first).map(Value::Bool),
            "resolvePlanTurnIntent" => resolve_plan_turn_intent(&first, &second, &third).map(|intent| Value::str(intent.name())),
            "isPlanModeUserMessage" => is_plan_mode_user_message(&first, &second, &third).map(Value::Bool),
            "collectAssistantTextParts" => collect_assistant_text_parts(&first).map(text_list),
            "hasStructuredPlanBody" => Ok(Value::Bool(has_structured_plan_body(&first))),
            "resolvePlanCardSplit" => resolve_plan_card_split(&first, &options_or_default(&second)).map(split_value),
            "splitReasoningPartPlan" => Ok(split_value(split_reasoning_part_plan(&first))),
            "projectReasoningOutsidePlan" => self.project_reasoning_outside_plan(&first, &second),
            "resolveMessagePlanCardResolution" => self.resolve_message_plan_card_resolution(&first, &second),
            "resolveMessagePlanCard" => self.resolve_message_plan_card(&first, &second),
            "joinAssistantTextParts" => collect_assistant_text_parts(&first).map(|texts| Value::String(join_lines(&texts))),
            "findPlanCardReasoningPartIndex" => self.find_plan_card_reasoning_part_index(&first, &second),
            _ => return None,
        })
    }
}

/// The family's unit: the module and its caches.
#[derive(Default)]
pub struct ActionablePlan {
    cards: PlanCards,
}

impl Instance for ActionablePlan {
    fn call(&mut self, _ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        self.cards.call(export, args)
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn Instance> {
    Box::new(ActionablePlan::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Value {
        Value::str(value)
    }

    #[test]
    fn the_sentinel_line_splits_preamble_and_plan() {
        let split = split_plan_card_sentinel(&text("intro\n  `<!-- plan -->`  \n# Plan\nbody")).expect("a split");
        assert_eq!(String::from_utf16_lossy(&split.preamble), "intro\n");
        assert_eq!(String::from_utf16_lossy(&split.plan), "# Plan\nbody");
        assert_eq!(find_plan_card_sentinel(&text("a <!--plan--> b")), 2.0);
        assert!(matches!(strip_plan_card_sentinel(&text("a\n<!--plan-->\nb")), Value::String(units) if String::from_utf16_lossy(&units) == "a\nb"));
    }

    #[test]
    fn structured_plans_need_two_headings_and_count_a_crlf_as_one_unit() {
        assert!(has_structured_plan_body(&text("Intro\n## Context\nx\n## Verification\ny")));
        assert!(!has_structured_plan_body(&text("Intro\n## Context\nx")));
        let split = split_structured_plan_fallback(&units("ab\r\n## Context\n## Steps"), "structured").expect("a split");
        // The offset counts the `\r\n` as one unit, so the plan starts one unit early.
        assert_eq!(String::from_utf16_lossy(&split.plan), "\n## Context\n## Steps");
    }

    #[test]
    fn the_marker_round_trips_and_spreads_version_before_directory() {
        let input = record(vec![
            ("sourceSessionId", text("s")),
            ("sourceMessageId", text("m")),
            ("planIndex", Value::Number(0.0)),
            ("projectDirectory", text("/p")),
            ("version", text("v")),
        ]);
        let Value::String(marker) = build_plan_implementation_request_marker(&input).expect("a marker") else {
            panic!("a string")
        };
        let part = record(vec![("type", text("text")), ("synthetic", Value::Bool(true)), ("text", Value::String(marker))]);
        let parsed = parse_plan_implementation_request_part(&part).expect("parsed");
        let keys: Vec<String> = crate::js::own_keys(parsed.as_object().expect("an object"))
            .iter()
            .map(|key| String::from_utf16_lossy(key))
            .collect();
        assert_eq!(
            keys,
            ["action", "sourceSessionId", "sourceMessageId", "planIndex", "version", "projectDirectory"]
        );
        let control = record(vec![
            ("type", text("text")),
            ("synthetic", Value::Bool(true)),
            (
                "text",
                text(
                    "[devryan-plan-action:v1] {\"action\":\"implement\",\"sourceSessionId\":\"s\",\"sourceMessageId\":\"m\",\"planIndex\":0,\"projectDirectory\":\"a\\u0007\"}",
                ),
            ),
        ]);
        assert!(matches!(parse_plan_implementation_request_part(&control), Ok(Value::Null)));
    }
}
