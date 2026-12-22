//! `packages/ui/src/lib/sessionTitles.ts` (family `session-titles`, package C11): placeholder titles, titles derived
//! from the user's text, display titles. The reducer keeps its own inline copy of the exports it reaches
//! (`session_record.rs`); this family is the whole module, its 25 regular expressions on the engine's regex engine.
//! The managed-task placeholder check of `@devryan/orchestration-runtime` is inlined (shared with the reducer's copy).
//!
//! `toLocaleLowerCase` (`collapseAdjacentDuplicateTitleWords`) depends on the host's default locale. Reproduced: V8
//! under a default locale without its own case rules (en-US, the root locale: what the recording's test asserts as its
//! precondition, `sessionTitles.test.ts:174`), whose mapping is `toLowerCase` (`string::to_lower_case`, the engine's
//! full Unicode mapping, as the reducer's copy of the managed-task check already does). A Turkic or Lithuanian default
//! locale (where `I` lowers to dotless `ı`) is not reproduced: the engine has no locale input (C11 report, for the owner).

use crate::ctx::Ctx;
use crate::js::regex::Literal;
use crate::js::string::{concat, split_by, to_lower_case, trim, trim_end};
use crate::js::{Js, Str, Value, error, get, s, spread, truthy};
use crate::plant;

use super::session_record::{is_managed_task_placeholder_session, upper_unit};

pub const EXPORTS: &[&str] = &[
    "isCursorAcpErrorTitle",
    "isGeneratedNewSessionTitle",
    "isPlanControlSessionTitle",
    "deriveSessionTitleFromUserText",
    "isPlaceholderSessionTitle",
    "mergeSessionPreservingMeaningfulTitle",
    "resolveDisplaySessionTitle",
];

const DEFAULT_SESSION_TITLE: &str = "Untitled Session";
const MAX_DERIVED_TITLE_LENGTH: usize = 80;

static CURSOR_ACP_ERROR_TITLE_PATTERN: Literal = Literal::new(r"^cursor-acp\s+error\s*:", "i");
static GENERATED_NEW_SESSION_TITLE_PATTERN: Literal = Literal::new(r"^new session\s*-\s*\d{4}-\d{2}-\d{2}t\d{2}:\d{2}:\d{2}(?:\.\d+)?z$", "i");
static PLAN_CONTROL_TITLE_PATTERN: Literal = Literal::new(r"^<(?:!|--)[!-]*plan-+>$", "i");
static ROUTE_CONTEXT_PATTERN: Literal = Literal::new(r"^(?:in|on|for)\s+((?:\/|\.{1,2}\/)[^,\s]+)\s*,?\s*(.+)$", "i");
static REQUEST_VERB_PATTERN: Literal = Literal::new(
    r"^(add|build|change|create|delete|diagnose|find|fix|hide|implement|investigate|make|move|refactor|remove|rename|replace|start|summarize|test|update)\b\s*(.*)$",
    "i",
);
static TRAILING_FIX_REFERENCE_PATTERN: Literal = Literal::new(r"\b(fix|repair|resolve|debug|diagnose)\s+(?:this|it|that|issue|bug)\.?$", "i");
static WHITESPACE_RUN: Literal = Literal::new(r"\s+", "g");
static DOUBLE_QUOTES: Literal = Literal::new("[\u{201c}\u{201d}]", "g");
static SINGLE_QUOTES: Literal = Literal::new("[\u{2018}\u{2019}]", "g");
static BACKTICK_OR_QUOTE: Literal = Literal::new("[`\"]", "g");
static TERM_API: Literal = Literal::new(r"\bapi\b", "gi");
static TERM_PDF: Literal = Literal::new(r"\bpdf\b", "gi");
static TERM_PR: Literal = Literal::new(r"\bpr\b", "gi");
static TERM_UI: Literal = Literal::new(r"\bui\b", "gi");
static TERM_URL: Literal = Literal::new(r"\burl\b", "gi");
static LEADING_ARTICLE: Literal = Literal::new(r"^(?:a|an|the)\s+", "i");
static PATH_SEPARATORS: Literal = Literal::new(r"[\\/]+", "");
static DASHES: Literal = Literal::new(r"[-_]+", "g");
static BUTTON_TO: Literal = Literal::new(r"^button\s+to\s+", "i");
static POLITE_PREFIX: Literal = Literal::new(r"^(?:please|can you|could you|would you|i want you to)\s+", "i");
static LINE_BREAK: Literal = Literal::new(r"\r?\n", "");
static MARKDOWN_HEADING: Literal = Literal::new(r"^\s{0,3}#{1,6}\s+(.+?)\s*#*\s*$", "");

pub fn call(_ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let arg = |index| super::arg(args, index);
    Some(match export {
        "isCursorAcpErrorTitle" => Ok(Value::Bool(matches!(arg(0), Value::String(title) if is_cursor_acp_error_title(&title)))),
        "isGeneratedNewSessionTitle" => Ok(Value::Bool(matches!(arg(0), Value::String(title) if is_generated_new_session_title(&title)))),
        "isPlanControlSessionTitle" => Ok(Value::Bool(matches!(arg(0), Value::String(title) if is_plan_control_session_title(&title)))),
        "deriveSessionTitleFromUserText" => derive_session_title_from_user_text(&arg(0), &default_title(arg(1))),
        "isPlaceholderSessionTitle" => Ok(Value::Bool(is_placeholder_session_title(&arg(0)))),
        "mergeSessionPreservingMeaningfulTitle" => merge_session_preserving_meaningful_title(&arg(0), &arg(1)),
        "resolveDisplaySessionTitle" => resolve_display_session_title(&arg(0)),
        _ => return None,
    })
}

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn eq(text: &[u16], literal: &str) -> bool {
    text.iter().copied().eq(literal.encode_utf16())
}

/// `fallback = DEFAULT_SESSION_TITLE`: the default for `undefined` only.
fn default_title(fallback: Value) -> Value {
    match fallback {
        Value::Undefined => Value::str(DEFAULT_SESSION_TITLE),
        other => other,
    }
}

/// `value.replace(/\s+/g, " ").trim()`.
fn normalize_title_whitespace(value: &[u16]) -> Vec<u16> {
    trim(&WHITESPACE_RUN.replace(value, " ")).to_vec()
}

fn is_cursor_acp_error_title(title: &[u16]) -> bool {
    CURSOR_ACP_ERROR_TITLE_PATTERN.test(trim(title))
}

fn is_generated_new_session_title(title: &[u16]) -> bool {
    GENERATED_NEW_SESSION_TITLE_PATTERN.test(trim(title))
}

fn is_plan_control_session_title(title: &[u16]) -> bool {
    PLAN_CONTROL_TITLE_PATTERN.test(&WHITESPACE_RUN.replace(title, ""))
}

/// `isPlaceholderSessionTitle(title)`.
fn is_placeholder_session_title(title: &Value) -> bool {
    let normalized = match title {
        Value::String(text) => normalize_title_whitespace(text),
        _ => Vec::new(),
    };
    normalized.is_empty()
        || to_lower_case(&normalized) == to_lower_case(&units(DEFAULT_SESSION_TITLE))
        || (is_cursor_acp_error_title(&normalized) && !plant::on("session-titles-cursor-error-meaningful"))
        || is_generated_new_session_title(&normalized)
        || is_plan_control_session_title(&normalized)
}

/// `normalizeTitleQuotes(value)`.
fn normalize_title_quotes(value: &[u16]) -> Str {
    let value = DOUBLE_QUOTES.replace(value, "\"");
    let value = SINGLE_QUOTES.replace(&value, "'");
    if plant::on("session-titles-quotes-kept") {
        return value;
    }
    BACKTICK_OR_QUOTE.replace(&value, "")
}

/// `normalizeKnownTitleTerms(value)`.
fn normalize_known_title_terms(value: &[u16]) -> Str {
    let value = TERM_API.replace(value, "API");
    let value = TERM_PDF.replace(&value, "PDF");
    let value = TERM_PR.replace(&value, "PR");
    let value = if plant::on("session-titles-ui-term-kept") {
        value
    } else {
        TERM_UI.replace(&value, "UI")
    };
    TERM_URL.replace(&value, "URL")
}

/// `capitalizeFirst(value)`: `value[0]?.toUpperCase()` of the first code unit.
fn capitalize_first(value: &[u16]) -> Vec<u16> {
    match value.first() {
        None => Vec::new(),
        Some(first) => {
            let mut out = upper_unit(*first);
            out.extend_from_slice(&value[1..]);
            out
        }
    }
}

/// `stripLeadingArticle(value)`.
fn strip_leading_article(value: &[u16]) -> Vec<u16> {
    trim(&LEADING_ARTICLE.replace(value, "")).to_vec()
}

/// `routeContextFromPath(value)`.
fn route_context_from_path(value: &[u16]) -> Vec<u16> {
    let segments: Vec<Str> = PATH_SEPARATORS
        .regexp()
        .split(value, None)
        .into_iter()
        .map(|segment| -> Str { trim(&segment.unwrap_or_else(|| s(""))).into() })
        .filter(|segment| !segment.is_empty())
        .collect();
    let last = if plant::on("session-titles-route-first-segment") {
        segments.first()
    } else {
        segments.last()
    };
    let last = last.cloned().unwrap_or_else(|| s(""));
    normalize_title_whitespace(&DASHES.replace(&last, " "))
}

/// `appendContext(object, context)`.
fn append_context(object: &[u16], context: &[u16]) -> Vec<u16> {
    if context.is_empty() {
        return object.to_vec();
    }
    let normalized_object = to_lower_case(object);
    let normalized_context = to_lower_case(context);
    let contains = crate::js::string::index_of(&normalized_object, &normalized_context).is_some();
    if object.is_empty() || (contains && !plant::on("session-titles-context-repeated")) {
        return object.to_vec();
    }
    concat(&[context, &units(" "), object]).to_vec()
}

/// `normalizeRequestObject(verb, value)`.
fn normalize_request_object(verb: &[u16], value: &[u16]) -> Vec<u16> {
    let mut object = strip_leading_article(value);
    if eq(verb, "find") {
        return object;
    }
    if (eq(verb, "remove") || eq(verb, "delete") || eq(verb, "hide")) && BUTTON_TO.test(&object) && !plant::on("session-titles-button-kept") {
        object = concat(&[trim(&BUTTON_TO.replace(&object, "")), &units(" button")]).to_vec();
    }
    strip_leading_article(&object)
}

/// `deriveSmartTitleFromUserText(text)`.
fn derive_smart_title_from_user_text(text: &[u16]) -> Option<Vec<u16>> {
    let mut request: Vec<u16> = normalize_title_quotes(text).to_vec();
    let mut route_context: Vec<u16> = Vec::new();
    if let Some(found) = ROUTE_CONTEXT_PATTERN.regexp().exec(&request) {
        route_context = route_context_from_path(&found.group(&request, 1).unwrap_or_else(|| s("")));
        if let Some(rest) = found.group(&request, 2) {
            request = rest.to_vec();
        }
    }
    request = trim(&POLITE_PREFIX.replace(&normalize_title_whitespace(&request), "")).to_vec();
    let trailing = TRAILING_FIX_REFERENCE_PATTERN.regexp().exec(&request);
    if !route_context.is_empty()
        && let Some(trailing) = trailing
    {
        let verb = to_lower_case(&trailing.group(&request, 1).unwrap_or_else(|| s("fix")));
        let normalized = normalize_known_title_terms(&normalize_title_whitespace(&concat(&[&verb, &units(" "), &route_context])));
        return (!normalized.is_empty()).then(|| capitalize_first(&normalized));
    }
    let found = REQUEST_VERB_PATTERN.regexp().exec(&request)?;
    let verb = to_lower_case(&found.group(&request, 1).unwrap_or_else(|| s("")));
    let object = normalize_request_object(&verb, &found.group(&request, 2).unwrap_or_else(|| s("")));
    let with_context = append_context(&object, &route_context);
    let normalized = normalize_known_title_terms(&normalize_title_whitespace(&concat(&[&verb, &units(" "), &with_context])));
    (!normalized.is_empty()).then(|| capitalize_first(&normalized))
}

/// `value.length <= MAX ? value : `${value.slice(0, MAX - 3).trimEnd()}...``.
fn bounded(value: &[u16]) -> Vec<u16> {
    let max = if plant::on("session-titles-limit-off-by-one") {
        MAX_DERIVED_TITLE_LENGTH - 1
    } else {
        MAX_DERIVED_TITLE_LENGTH
    };
    if value.len() <= max {
        return value.to_vec();
    }
    concat(&[trim_end(&value[..MAX_DERIVED_TITLE_LENGTH - 3]), &units("...")]).to_vec()
}

/// `deriveSessionTitleFromUserText(text, fallback)`.
fn derive_session_title_from_user_text(text: &Value, fallback: &Value) -> Js {
    let raw: Vec<u16> = match text {
        Value::String(text) => trim(text).to_vec(),
        _ => Vec::new(),
    };
    let heading = LINE_BREAK
        .regexp()
        .split(&raw, None)
        .into_iter()
        .map(|line| {
            let line = line.unwrap_or_else(|| s(""));
            MARKDOWN_HEADING
                .regexp()
                .exec(&line)
                .and_then(|found| found.group(&line, 1))
                .map(|heading| trim(&heading).to_vec())
                .unwrap_or_default()
        })
        .find(|heading| !heading.is_empty());
    if let Some(heading) = heading
        && !plant::on("session-titles-heading-ignored")
    {
        return Ok(Value::String(bounded(&normalize_known_title_terms(&normalize_title_quotes(&heading))).into()));
    }
    let normalized = normalize_title_whitespace(&raw);
    if normalized.is_empty() {
        return Ok(fallback.clone());
    }
    if let Some(smart) = derive_smart_title_from_user_text(&normalized) {
        return Ok(Value::String(bounded(&smart).into()));
    }
    Ok(Value::String(bounded(&normalized).into()))
}

/// `mergeSessionPreservingMeaningfulTitle(current, incoming)`.
fn merge_session_preserving_meaningful_title(current: &Value, incoming: &Value) -> Js {
    if !truthy(current)
        || is_placeholder_session_title(&get(current, "title", "current.title")?)
        || is_managed_task_placeholder_session(current)?
        || (!is_placeholder_session_title(&get(incoming, "title", "incoming.title")?) && !is_managed_task_placeholder_session(incoming)?)
        || plant::on("session-titles-title-not-preserved")
    {
        return Ok(incoming.clone());
    }
    let next = spread(incoming);
    next.borrow_mut().props.set(s("title"), get(current, "title", "current.title")?);
    Ok(Value::Object(next))
}

/// `word.toLocaleLowerCase()` in the root locale (ASCII directly; beyond it the full mapping of `toLowerCase`).
fn locale_lower(word: &[u16]) -> Vec<u16> {
    if word.iter().all(|unit| *unit < 0x80) {
        return word.iter().map(|unit| if (0x41..=0x5a).contains(unit) { unit + 32 } else { *unit }).collect();
    }
    if plant::on("session-titles-locale-lower-ascii-only") {
        return word.iter().map(|unit| if (0x41..=0x5a).contains(unit) { unit + 32 } else { *unit }).collect();
    }
    to_lower_case(word)
}

/// `collapseAdjacentDuplicateTitleWords(value)`: compared with the word before it in the original list.
fn collapse_adjacent_duplicate_title_words(value: &[u16]) -> Vec<u16> {
    let words = split_by(value, &units(" "));
    let mut kept: Vec<Str> = Vec::new();
    for (index, word) in words.iter().enumerate() {
        if index == 0 || plant::on("session-titles-duplicates-kept") || locale_lower(word) != locale_lower(&words[index - 1]) {
            kept.push(word.clone());
        }
    }
    let mut out: Vec<u16> = Vec::new();
    for (index, word) in kept.iter().enumerate() {
        if index > 0 {
            out.push(u16::from(b' '));
        }
        out.extend_from_slice(word);
    }
    out
}

/// `resolveDisplaySessionTitle({ title, latestUserText, fallback })`.
fn resolve_display_session_title(input: &Value) -> Js {
    let destructured = "{ title, latestUserText, fallback }";
    let title = get(input, "title", destructured)?;
    let latest_user_text = get(input, "latestUserText", destructured)?;
    let fallback = default_title(get(input, "fallback", destructured)?);
    let normalized_title = match &title {
        Value::String(text) => collapse_adjacent_duplicate_title_words(&normalize_title_whitespace(text)),
        _ => Vec::new(),
    };
    if is_cursor_acp_error_title(&normalized_title) {
        return derive_session_title_from_user_text(&latest_user_text, &fallback);
    }
    if is_placeholder_session_title(&Value::String(normalized_title.clone().into())) {
        // `normalizeTitleWhitespace(latestUserText ?? "")`: anything but a string has no `replace`.
        let prompt = match &latest_user_text {
            Value::String(text) => normalize_title_whitespace(text),
            Value::Undefined | Value::Null => Vec::new(),
            _ => return Err(error("TypeError", "client-engine: value.replace is not a function")),
        };
        if prompt.is_empty() {
            return Ok(fallback);
        }
        return Ok(Value::String(bounded(&prompt).into()));
    }
    Ok(Value::String(normalized_title.into()))
}
