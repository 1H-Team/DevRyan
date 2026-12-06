//! `packages/ui/src/stores/utils/contextUsageUtils.ts` (family `context-usage`, package C20): a session's context usage
//! from its messages (the newest assistant message after the last compaction boundary whose active input, input plus
//! cache reads and writes, else the total, is positive), from a provider's snapshot over a fallback, and over a
//! sub-agent tree (breadth first, each child through the caller's `getMessages`, an injected port). Inlined:
//! `tokenUtils` (a message's breakdown from its info's `tokens`, else its last measured step-finish part),
//! `modelContextCapacity` (`super::model_context_capacity::resolve`) and `contextUtils` (`calculateContextUsage`).
//! The clock is read where the TypeScript reads `Date.now()`: the default `updatedAt` and the time fallback. The
//! module constants never leave a call (each is copied or only read), so the family keeps no unit state.

use crate::ctx::Ctx;
use crate::js::{
    Js, Obj, Str, Value, add, error, get, get_key, has_property, is_finite_number, less_than, math_max, s, same_value_zero, strict_equals, string, to_number,
    truthy,
};
use crate::plant;

use super::message_order::{array_items, present_items};
use super::model_context_capacity::{resolve, unavailable};
use super::{Injected, arg};

pub const EXPORTS: &[&str] = &[
    "attachRelatedSubagentContextUsage",
    "buildContextUsageFromProviderSnapshot",
    "buildContextUsageFromTokenBreakdown",
    "getContextUsageFromMessages",
    "getContextUsageRequestState",
    "getProviderContextUsageFromMessages",
    "getSubagentContextUsageForSession",
    "isSameSessionContextUsage",
];

/// The caller's messages reader is a port (the port map's injected item).
pub const INJECTED: &[Injected] = &[Injected {
    entry: "getSubagentContextUsageForSession",
    member: None,
    arg: 2,
    key: None,
    name: "getMessages",
    only_function: false,
    collections: false,
}];

pub fn call(ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let (first, second) = (arg(args, 0), arg(args, 1));
    Some(match export {
        "getContextUsageFromMessages" => from_messages(ctx, &first, Capacity::Given(&second)),
        "getProviderContextUsageFromMessages" => from_messages(ctx, &first, Capacity::Providers(&second)),
        "buildContextUsageFromTokenBreakdown" => build_from_breakdown(ctx, &first, &second, &arg(args, 2), &arg(args, 3), &arg(args, 4), &arg(args, 5)),
        "getContextUsageRequestState" => request_state(&first),
        "buildContextUsageFromProviderSnapshot" => from_snapshot(&first, &second),
        "getSubagentContextUsageForSession" => subagents(ctx, &first, &second, &arg(args, 2), &arg(args, 3)),
        "attachRelatedSubagentContextUsage" => attach(&first, &second),
        "isSameSessionContextUsage" => same_usage(&first, &second).map(Value::Bool),
        _ => return None,
    })
}

fn record(members: Vec<(&str, Value)>) -> Value {
    Value::Object(Obj::object_from(members.into_iter().map(|(key, value)| (s(key), value)).collect()))
}

/// `value > 0`.
fn positive(value: &Value) -> Js<bool> {
    less_than(&Value::Number(0.0), value)
}

/// `key in value`: a TypeError for a value that is no object.
fn has(value: &Value, key: &str, expression: &str) -> Js<bool> {
    match value {
        Value::Object(object) => Ok(has_property(object, &s(key))),
        _ => Err(error(
            "TypeError",
            &format!("client-engine: cannot use 'in' operator to search for '{key}' in {expression}"),
        )),
    }
}

// --- tokenUtils (inlined) ---

/// `toNonNegativeInteger(value)`: a finite number above zero rounded (`Math.round`, exact for positive numbers), else 0.
fn non_negative_integer(value: &Value) -> f64 {
    match value {
        Value::Number(number) if number.is_finite() && *number > 0.0 => {
            if plant::on("tu-floor") {
                number.floor()
            } else {
                number.round()
            }
        }
        _ => 0.0,
    }
}

/// tokenUtils' `ExtractedTokenBreakdown`.
#[derive(Clone, Copy, Default)]
struct Breakdown {
    input: f64,
    output: f64,
    reasoning: f64,
    cache_read: f64,
    cache_write: f64,
    total: f64,
}

impl Breakdown {
    fn measured(&self) -> bool {
        self.total > 0.0 || self.input > 0.0 || self.output > 0.0 || self.reasoning > 0.0 || self.cache_read > 0.0 || self.cache_write > 0.0
    }

    /// contextUsageUtils' `activeInputTokens(breakdown)`.
    fn active(&self) -> f64 {
        let detailed = if plant::on("cu-active-without-cache-write") {
            self.input + self.cache_read
        } else {
            self.input + self.cache_read + self.cache_write
        };
        if detailed > 0.0 { detailed } else { self.total }
    }
}

/// tokenUtils' `extractTokenBreakdown(source)`.
fn extract(source: &Value) -> Js<Breakdown> {
    if let Value::Number(_) = source {
        return Ok(Breakdown {
            total: non_negative_integer(source),
            ..Breakdown::default()
        });
    }
    if !truthy(source) || crate::js::type_of(source) != "object" {
        return Ok(Breakdown::default());
    }
    let input = non_negative_integer(&get(source, "input", "breakdown.input")?);
    let output = non_negative_integer(&get(source, "output", "breakdown.output")?);
    let reasoning = non_negative_integer(&get(source, "reasoning", "breakdown.reasoning")?);
    let cache = get(source, "cache", "breakdown.cache")?;
    let cache_object = truthy(&cache) && crate::js::type_of(&cache) == "object";
    let cache_read = if cache_object {
        non_negative_integer(&get(&cache, "read", "breakdown.cache.read")?)
    } else {
        0.0
    };
    let cache_write = if cache_object {
        non_negative_integer(&get(&cache, "write", "breakdown.cache.write")?)
    } else {
        0.0
    };
    let flat = input + output + reasoning + cache_read + cache_write;
    let reported = non_negative_integer(&get(source, "total", "breakdown.total")?);
    let total = if reported > 0.0 && !plant::on("tu-reported-total-ignored") {
        reported
    } else {
        flat
    };
    Ok(Breakdown {
        input,
        output,
        reasoning,
        cache_read,
        cache_write,
        total,
    })
}

/// `extractTokenBreakdownFromMessage(message)`: the info's tokens, else the newest measured step-finish part's.
fn breakdown_of_message(message: &Value) -> Js<Breakdown> {
    // tokenUtils' `getMessageInfo`: `"info" in message && message.info ? message.info : message`.
    let info = if has(message, "info", "message")? && truthy(&get(message, "info", "message.info")?) {
        get(message, "info", "message.info")?
    } else {
        message.clone()
    };
    let from_message = extract(&get(&info, "tokens", "info.tokens")?)?;
    if from_message.measured() {
        return Ok(from_message);
    }
    // tokenUtils' `getMessageParts`: `"parts" in message && Array.isArray(message.parts) ? message.parts : []`.
    let parts = if has(message, "parts", "message")? {
        let parts = get(message, "parts", "message.parts")?;
        if parts.as_object().is_some_and(Obj::is_array) {
            array_items(&parts, "parts")?
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let indices: Vec<usize> = if plant::on("tu-first-step-finish") {
        (0..parts.len()).collect()
    } else {
        (0..parts.len()).rev().collect()
    };
    for index in indices {
        let part = &parts[index];
        if !get(part, "type", "part.type")?.is_str("step-finish") {
            continue;
        }
        let from_part = extract(&get(part, "tokens", "part.tokens")?)?;
        if from_part.measured() {
            return Ok(from_part);
        }
    }
    Ok(from_message)
}

/// `extractTokenBreakdownFromMessage(message).total` (package C27: the context store's token poll).
pub(crate) fn message_total_tokens(message: &Value) -> Js<f64> {
    Ok(breakdown_of_message(message)?.total)
}

/// `isSameSessionContextUsage(a, b)` (package C27: the context store's usage comparison, inside its updaters).
pub(crate) fn same_session_usage(a: &Value, b: &Value) -> Js<bool> {
    same_usage(a, b)
}

// --- contextUsageUtils ---

/// `getMessageInfo(message)`: `"info" in message ? message.info : message` (no truthiness check, unlike tokenUtils').
fn info_of(message: &Value) -> Js {
    if has(message, "info", "message")? {
        get(message, "info", "message.info")
    } else {
        Ok(message.clone())
    }
}

fn is_assistant(message: &Value) -> Js<bool> {
    Ok(get(&info_of(message)?, "role", "getMessageInfo(message).role")?.is_str("assistant"))
}

/// `getMessageId(message)`: the info's `id` when it is a string.
fn message_id(message: &Value) -> Js {
    Ok(match get(&info_of(message)?, "id", "getMessageInfo(message).id")? {
        Value::String(id) => Value::String(id),
        _ => Value::Undefined,
    })
}

/// `getMessageParts(message)`: `"info" in message && Array.isArray(message.parts)`, else none.
fn parts_of(message: &Value) -> Js<Vec<Value>> {
    if !has(message, "info", "message")? {
        return Ok(Vec::new());
    }
    let parts = get(message, "parts", "message.parts")?;
    if parts.as_object().is_some_and(Obj::is_array) {
        present_items(&parts, "getMessageParts(message).some")
    } else {
        Ok(Vec::new())
    }
}

/// A part that is a compaction, or a text part whose text (else content) trims to `/compact`.
fn is_boundary_part(part: &Value) -> Js<bool> {
    let kind = get(part, "type", "part.type")?;
    if kind.is_str("compaction") {
        return Ok(true);
    }
    if !kind.is_str("text") {
        return Ok(false);
    }
    let text = get(part, "text", "part.text")?;
    let content = get(part, "content", "part.content")?;
    let value: Str = match (&text, &content) {
        (Value::String(text), _) => text.clone(),
        (_, Value::String(content)) => content.clone(),
        _ => s(""),
    };
    let value: &[u16] = if plant::on("cu-compact-untrimmed") { &value } else { string::trim(&value) };
    Ok(value.iter().copied().eq("/compact".encode_utf16()))
}

/// `getCompactionBoundary(messages)`: the newest message with a boundary part, its index and id (`-1`, `null` for none).
fn compaction_boundary(messages: &[Value]) -> Js<(isize, Value)> {
    for index in (0..messages.len()).rev() {
        let message = &messages[index];
        let mut boundary = false;
        for part in parts_of(message)? {
            if is_boundary_part(&part)? {
                boundary = true;
                break;
            }
        }
        if !boundary {
            continue;
        }
        let id = message_id(message)?;
        return Ok((index as isize, if id.is_nullish() { Value::Null } else { id }));
    }
    Ok((-1, Value::Null))
}

/// `getProcessedInputTokens(messages)`: the active input of every assistant message summed (`reduce` skips holes).
fn processed_input_tokens(messages: &Value) -> Js {
    let mut sum = Value::Number(0.0);
    for message in present_items(messages, "messages.reduce")? {
        if !is_assistant(&message)? {
            continue;
        }
        sum = add(&sum, &Value::Number(breakdown_of_message(&message)?.active()))?;
    }
    Ok(sum)
}

/// `getLatestTokenBearingAssistantMessage(messages)`: after the compaction boundary, the newest assistant message with
/// positive active input.
fn latest_token_bearing(messages: &Value) -> Js<Option<(Value, Breakdown)>> {
    let items = array_items(messages, "messages")?;
    let (boundary, _) = compaction_boundary(&items)?;
    let boundary = if plant::on("cu-boundary-ignored") { -1 } else { boundary };
    let mut index = items.len() as isize - 1;
    while index > boundary {
        let message = &items[index as usize];
        index -= 1;
        if !is_assistant(message)? {
            continue;
        }
        let breakdown = breakdown_of_message(message)?;
        if breakdown.active() <= 0.0 {
            continue;
        }
        return Ok(Some((message.clone(), breakdown)));
    }
    Ok(None)
}

/// `resolveMessageContextCapacity(message, providers)`: the producing provider's model's capacity, with the message's
/// variant.
fn message_capacity(message: &Value, providers: &Value) -> Js {
    let info = info_of(message)?;
    let provider_id = get(&info, "providerID", "info.providerID")?;
    let model_id = get(&info, "modelID", "info.modelID")?;
    if !matches!(provider_id, Value::String(_)) || !matches!(model_id, Value::String(_)) {
        return Ok(unavailable());
    }
    let mut provider = Value::Undefined;
    for entry in array_items(providers, "providers.find")? {
        if strict_equals(&get(&entry, "id", "entry.id")?, &provider_id) {
            provider = entry;
            break;
        }
    }
    let models = if provider.is_nullish() {
        Value::Undefined
    } else {
        get(&provider, "models", "provider.models")?
    };
    let mut model = Value::Undefined;
    if !models.is_nullish() {
        for entry in array_items(&models, "provider.models.find")? {
            if strict_equals(&get(&entry, "id", "entry.id")?, &model_id) || plant::on("cu-first-model") {
                model = entry;
                break;
            }
        }
    }
    if !truthy(&model) {
        return Ok(unavailable());
    }
    let variant = match get(&info, "variant", "info.variant")? {
        Value::String(text) => Value::String(text),
        _ => Value::Undefined,
    };
    resolve(&model, &variant, &Value::Undefined, &unavailable())
}

/// contextUtils' `calculateContextUsage(totalTokens, capacity)`, its members as the callers read them.
struct Usage {
    percentage: Value,
    capacity_limit: Value,
    capacity_basis: Value,
    input_limit: Value,
    context_limit: Value,
    output_limit: Value,
}

fn calculate(total_tokens: &Value, capacity: &Value) -> Js<Usage> {
    let reported = if is_finite_number(total_tokens) {
        math_max(to_number(total_tokens), 0.0)
    } else {
        0.0
    };
    let capacity_limit = get(capacity, "capacityLimit", "capacity.capacityLimit")?;
    let percentage = if matches!(capacity_limit, Value::Null) {
        Value::Null
    } else if plant::on("cu-percentage-fraction") {
        Value::Number(reported / to_number(&capacity_limit))
    } else {
        Value::Number((reported / to_number(&capacity_limit)) * 100.0)
    };
    // `{ ...capacity, percentage }`: a member `percentage` of the capacity is overwritten; every other is read back.
    Ok(Usage {
        percentage,
        capacity_limit,
        capacity_basis: get(capacity, "capacityBasis", "usage.capacityBasis")?,
        input_limit: get(capacity, "inputLimit", "usage.inputLimit")?,
        context_limit: get(capacity, "contextLimit", "usage.contextLimit")?,
        output_limit: get(capacity, "outputLimit", "usage.outputLimit")?,
    })
}

/// `activeInputTokens(breakdown)` over a caller's breakdown record (`+` and `>` as JavaScript has them).
fn active_of(breakdown: &Value) -> Js {
    let detailed = add(
        &add(
            &get(breakdown, "input", "breakdown.input")?,
            &get(breakdown, "cacheRead", "breakdown.cacheRead")?,
        )?,
        &get(breakdown, "cacheWrite", "breakdown.cacheWrite")?,
    )?;
    if positive(&detailed)? {
        Ok(detailed)
    } else {
        get(breakdown, "total", "breakdown.total")
    }
}

fn breakdown_record(breakdown: &Breakdown) -> Value {
    record(vec![
        ("input", Value::Number(breakdown.input)),
        ("output", Value::Number(breakdown.output)),
        ("reasoning", Value::Number(breakdown.reasoning)),
        ("cacheRead", Value::Number(breakdown.cache_read)),
        ("cacheWrite", Value::Number(breakdown.cache_write)),
        ("total", Value::Number(breakdown.total)),
    ])
}

/// `buildContextUsageFromTokenBreakdown(breakdown, capacity, lastMessageId, processedInputTokens, updatedAt = Date.now(),
/// providerID)`.
fn build_from_breakdown(
    ctx: &mut Ctx<'_>,
    breakdown: &Value,
    capacity: &Value,
    last_message_id: &Value,
    processed: &Value,
    updated_at: &Value,
    provider_id: &Value,
) -> Js {
    let updated_at = if matches!(updated_at, Value::Undefined) {
        ctx.date_now()?
    } else {
        updated_at.clone()
    };
    let active = active_of(breakdown)?;
    let usage = calculate(&active, capacity)?;
    let members: Vec<(&str, Value)> = ["input", "output", "reasoning", "cacheRead", "cacheWrite", "total"]
        .iter()
        .map(|key| Ok((*key, get(breakdown, key, "breakdown")?)))
        .collect::<Js<_>>()?;
    let token_breakdown = Obj::object_from(members.into_iter().map(|(key, value)| (s(key), value)).collect());
    if !plant::on("cu-total-kept") {
        crate::js::set(&token_breakdown, s("total"), active.clone());
    }
    let mut detailed = false;
    for key in ["input", "output", "reasoning", "cacheRead", "cacheWrite"] {
        if positive(&get(&Value::Object(token_breakdown.clone()), key, "breakdown")?)? {
            detailed = true;
            break;
        }
    }
    let mut members: Vec<(&str, Value)> = Vec::new();
    if truthy(provider_id) {
        members.push(("providerID", provider_id.clone()));
    }
    members.push(("activeInputTokens", active));
    members.push(("lastOutputTokens", get(breakdown, "output", "breakdown.output")?));
    if !matches!(processed, Value::Undefined) && !plant::on("cu-processed-dropped") {
        members.push(("processedInputTokens", processed.clone()));
    }
    members.push(("source", Value::String(s("message-fallback"))));
    members.push(("updatedAt", updated_at));
    members.push(("percentage", usage.percentage));
    members.push(("capacityLimit", usage.capacity_limit));
    members.push(("capacityBasis", usage.capacity_basis));
    members.push(("inputLimit", usage.input_limit));
    members.push(("contextLimit", usage.context_limit));
    members.push(("outputLimit", usage.output_limit));
    members.push(("lastMessageId", last_message_id.clone()));
    members.push(("tokenBreakdown", Value::Object(token_breakdown)));
    members.push(("hasTokenBreakdown", Value::Bool(detailed)));
    Ok(record(members))
}

enum Capacity<'a> {
    Given(&'a Value),
    Providers(&'a Value),
}

/// `getContextUsageFromMessages(messages, capacity)` and `getProviderContextUsageFromMessages(messages, providers)`.
fn from_messages(ctx: &mut Ctx<'_>, messages: &Value, capacity: Capacity<'_>) -> Js {
    let Some((message, breakdown)) = latest_token_bearing(messages)? else {
        return Ok(Value::Null);
    };
    let info = info_of(&message)?;
    let capacity = match capacity {
        Capacity::Given(capacity) => capacity.clone(),
        Capacity::Providers(providers) => message_capacity(&message, providers)?,
    };
    let id = message_id(&message)?;
    let processed = processed_input_tokens(messages)?;
    // `info.time?.completed ?? info.time?.created ?? Date.now()`.
    let time = get(&info, "time", "info.time")?;
    let member = |key: &str| -> Js {
        if time.is_nullish() {
            Ok(Value::Undefined)
        } else {
            get(&time, key, "info.time?.member")
        }
    };
    let (first, second) = if plant::on("cu-created-first") {
        ("created", "completed")
    } else {
        ("completed", "created")
    };
    let mut updated_at = member(first)?;
    if updated_at.is_nullish() {
        updated_at = member(second)?;
    }
    if updated_at.is_nullish() {
        updated_at = ctx.date_now()?;
    }
    let provider_id = match get(&info, "providerID", "info.providerID")? {
        Value::String(text) => Value::String(text),
        _ => Value::Undefined,
    };
    build_from_breakdown(ctx, &breakdown_record(&breakdown), &capacity, &id, &processed, &updated_at, &provider_id)
}

/// `getContextUsageRequestState(messages)`.
fn request_state(messages: &Value) -> Js {
    let latest = latest_token_bearing(messages)?;
    let (provider_id, last_message_id, active) = match &latest {
        Some((message, breakdown)) => {
            let info = info_of(message)?;
            let provider_id = match get(&info, "providerID", "info?.providerID")? {
                Value::String(text) => Value::String(text),
                _ => Value::Null,
            };
            let id = message_id(message)?;
            (provider_id, if id.is_nullish() { Value::Null } else { id }, breakdown.active())
        }
        None => (Value::Null, Value::Null, 0.0),
    };
    let items = array_items(messages, "messages")?;
    let (_, boundary_id) = compaction_boundary(&items)?;
    Ok(record(vec![
        ("providerID", provider_id),
        ("lastMessageId", last_message_id),
        ("activeInputTokens", Value::Number(active)),
        (
            "compactionBoundaryId",
            if plant::on("cu-boundary-id-dropped") { Value::Null } else { boundary_id },
        ),
    ]))
}

/// `fallback?.[key]`.
fn optional(base: &Value, key: &str) -> Js {
    if base.is_nullish() {
        Ok(Value::Undefined)
    } else {
        get(base, key, "fallback?.member")
    }
}

/// `buildContextUsageFromProviderSnapshot(snapshot, fallback)`.
fn from_snapshot(snapshot: &Value, fallback: &Value) -> Js {
    let capacity = if truthy(fallback) {
        record(vec![
            ("capacityLimit", get(fallback, "capacityLimit", "fallback.capacityLimit")?),
            ("capacityBasis", get(fallback, "capacityBasis", "fallback.capacityBasis")?),
            ("inputLimit", get(fallback, "inputLimit", "fallback.inputLimit")?),
            ("contextLimit", get(fallback, "contextLimit", "fallback.contextLimit")?),
            ("outputLimit", get(fallback, "outputLimit", "fallback.outputLimit")?),
        ])
    } else {
        unavailable()
    };
    let usage = calculate(&get(snapshot, "activeInputTokens", "snapshot.activeInputTokens")?, &capacity)?;
    let mut members: Vec<(&str, Value)> = Vec::new();
    let provider_id = optional(fallback, "providerID")?;
    if truthy(&provider_id) {
        members.push(("providerID", get(fallback, "providerID", "fallback.providerID")?));
    }
    members.push(("activeInputTokens", get(snapshot, "activeInputTokens", "snapshot.activeInputTokens")?));
    members.push(("lastOutputTokens", get(snapshot, "lastOutputTokens", "snapshot.lastOutputTokens")?));
    if !matches!(optional(fallback, "processedInputTokens")?, Value::Undefined) {
        members.push(("processedInputTokens", get(fallback, "processedInputTokens", "fallback.processedInputTokens")?));
    }
    members.push(("source", Value::String(s("meridian"))));
    members.push(("updatedAt", get(snapshot, "fetchedAt", "snapshot.fetchedAt")?));
    members.push(("percentage", usage.percentage));
    members.push(("capacityLimit", usage.capacity_limit));
    members.push(("capacityBasis", usage.capacity_basis));
    members.push(("inputLimit", usage.input_limit));
    members.push(("contextLimit", usage.context_limit));
    members.push(("outputLimit", usage.output_limit));
    if truthy(&optional(fallback, "lastMessageId")?) {
        members.push(("lastMessageId", get(fallback, "lastMessageId", "fallback.lastMessageId")?));
    }
    // `fallback?.tokenBreakdown.reasoning ?? 0`: a fallback without a breakdown throws.
    let reasoning = if fallback.is_nullish() {
        Value::Undefined
    } else {
        get(
            &get(fallback, "tokenBreakdown", "fallback.tokenBreakdown")?,
            "reasoning",
            "fallback?.tokenBreakdown.reasoning",
        )?
    };
    members.push((
        "tokenBreakdown",
        record(vec![
            ("input", get(snapshot, "inputTokens", "snapshot.inputTokens")?),
            ("output", get(snapshot, "lastOutputTokens", "snapshot.lastOutputTokens")?),
            (
                "reasoning",
                if reasoning.is_nullish() || plant::on("cu-snapshot-reasoning-dropped") {
                    Value::Number(0.0)
                } else {
                    reasoning
                },
            ),
            ("cacheRead", get(snapshot, "cacheReadTokens", "snapshot.cacheReadTokens")?),
            ("cacheWrite", get(snapshot, "cacheWriteTokens", "snapshot.cacheWriteTokens")?),
            ("total", get(snapshot, "activeInputTokens", "snapshot.activeInputTokens")?),
        ]),
    ));
    members.push(("hasTokenBreakdown", Value::Bool(true)));
    if truthy(&optional(fallback, "relatedSubagentSessions")?) && !plant::on("cu-snapshot-subagents-dropped") {
        members.push((
            "relatedSubagentSessions",
            get(fallback, "relatedSubagentSessions", "fallback.relatedSubagentSessions")?,
        ));
    }
    if !matches!(optional(fallback, "relatedSubagentActiveInputTokens")?, Value::Undefined) {
        members.push((
            "relatedSubagentActiveInputTokens",
            get(fallback, "relatedSubagentActiveInputTokens", "fallback.relatedSubagentActiveInputTokens")?,
        ));
    }
    Ok(record(members))
}

/// `session.title?.trim()`: a title that is no string (nor nullish) throws.
fn trimmed_title(session: &Value) -> Js<Option<Value>> {
    match get(session, "title", "session.title")? {
        Value::Undefined | Value::Null => Ok(None),
        Value::String(title) => {
            let trimmed = string::trim(&title);
            Ok(if trimmed.is_empty() { None } else { Some(Value::String(trimmed.into())) })
        }
        _ => Err(error("TypeError", "client-engine: session.title?.trim is not a function")),
    }
}

/// A `Map` keyed by SameValueZero, in insertion order.
fn map_get<'a>(map: &'a [(Value, Vec<Value>)], key: &Value) -> Option<&'a Vec<Value>> {
    map.iter().find(|(candidate, _)| same_value_zero(candidate, key)).map(|(_, values)| values)
}

/// `getSubagentContextUsageForSession(rootSessionId, sessions, getMessages, providers)`: the descendants breadth first,
/// each with its own usage (or a row with no data), and their active input summed.
fn subagents(ctx: &mut Ctx<'_>, root: &Value, sessions: &Value, get_messages: &Value, providers: &Value) -> Js {
    if !truthy(root) || strict_equals(&get(sessions, "length", "sessions.length")?, &Value::Number(0.0)) {
        return Ok(record(vec![
            ("sessions", Value::Object(Obj::array(Vec::new()))),
            ("activeInputTokens", Value::Number(0.0)),
        ]));
    }
    let mut children: Vec<(Value, Vec<Value>)> = Vec::new();
    for session in crate::js::iterate(sessions, "for (const session of sessions)")? {
        let id = get(&session, "id", "session.id")?;
        if !truthy(&id) {
            continue;
        }
        let parent = get(&session, "parentID", "session.parentID")?;
        if !truthy(&parent) {
            continue;
        }
        match children.iter_mut().find(|(candidate, _)| same_value_zero(candidate, &parent)) {
            Some((_, list)) => list.push(session),
            None => children.push((parent, vec![session])),
        }
    }

    let mut related: Vec<Value> = Vec::new();
    let mut visited: Vec<Value> = vec![root.clone()];
    let mut queue: Vec<(Value, Value, f64)> = map_get(&children, root)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|session| (session, root.clone(), 0.0))
        .collect();
    let mut index = 0;
    while index < queue.len() {
        let (session, parent, depth) = queue[index].clone();
        index += 1;
        let session_id = get(&session, "id", "session.id")?;
        if !truthy(&session_id) || (visited.iter().any(|seen| same_value_zero(seen, &session_id)) && !plant::on("cu-revisits")) {
            continue;
        }
        visited.push(session_id.clone());

        let child_messages = ctx.call(get_messages, &[session_id.clone(), session.clone()], "getMessages")?;
        let usage = if positive(&get(&child_messages, "length", "childMessages.length")?)? {
            from_messages(ctx, &child_messages, Capacity::Providers(providers))?
        } else {
            Value::Null
        };

        let mut members: Vec<(&str, Value)> = vec![("sessionId", session_id.clone())];
        let measured = truthy(&usage) && positive(&get(&usage, "activeInputTokens", "usage.activeInputTokens")?)?;
        if trimmed_title(&session)?.is_some() {
            members.push(("title", trimmed_title(&session)?.unwrap_or(Value::Undefined)));
        }
        if measured {
            members.push(("activeInputTokens", get(&usage, "activeInputTokens", "usage.activeInputTokens")?));
            let processed = get(&usage, "processedInputTokens", "usage.processedInputTokens")?;
            if !matches!(processed, Value::Undefined) {
                members.push(("processedInputTokens", processed));
            }
            for key in ["capacityLimit", "capacityBasis", "inputLimit", "contextLimit", "outputLimit", "percentage"] {
                members.push((key, get(&usage, key, "usage")?));
            }
            let last = get(&usage, "lastMessageId", "usage.lastMessageId")?;
            if truthy(&last) {
                members.push(("lastMessageId", last));
            }
            members.push(("parentSessionId", parent));
            members.push(("depth", Value::Number(depth)));
            members.push(("hasData", Value::Bool(true)));
            members.push(("tokenBreakdown", get(&usage, "tokenBreakdown", "usage.tokenBreakdown")?));
        } else {
            members.push(("activeInputTokens", Value::Number(0.0)));
            members.push(("capacityLimit", Value::Null));
            members.push(("capacityBasis", Value::String(s("unavailable"))));
            members.push(("inputLimit", Value::Null));
            members.push(("contextLimit", Value::Null));
            members.push(("outputLimit", Value::Null));
            members.push(("percentage", Value::Null));
            members.push(("parentSessionId", parent));
            members.push(("depth", Value::Number(depth)));
            members.push(("hasData", Value::Bool(false)));
        }
        related.push(record(members));

        let next_depth = if plant::on("cu-depth-flat") { depth } else { depth + 1.0 };
        let parent_for_children = if plant::on("cu-parent-is-root") { root.clone() } else { session_id.clone() };
        for child in map_get(&children, &session_id).cloned().unwrap_or_default() {
            queue.push((child, parent_for_children.clone(), next_depth));
        }
    }

    let mut total = Value::Number(0.0);
    for session in &related {
        total = add(&total, &get(session, "activeInputTokens", "session.activeInputTokens")?)?;
    }
    Ok(record(vec![("sessions", Value::Object(Obj::array(related))), ("activeInputTokens", total)]))
}

/// `attachRelatedSubagentContextUsage(usage, related)`: the usage itself for an empty tree, else a spread copy with the
/// tree attached.
fn attach(usage: &Value, related: &Value) -> Js {
    let sessions = get(related, "sessions", "related.sessions")?;
    if strict_equals(&get(&sessions, "length", "related.sessions.length")?, &Value::Number(0.0)) && !plant::on("cu-attach-empty-copied") {
        return Ok(usage.clone());
    }
    let copy = crate::js::spread(usage);
    crate::js::set(&copy, s("relatedSubagentSessions"), get(related, "sessions", "related.sessions")?);
    crate::js::set(
        &copy,
        s("relatedSubagentActiveInputTokens"),
        get(related, "activeInputTokens", "related.activeInputTokens")?,
    );
    Ok(Value::Object(copy))
}

/// `value ?? fallback`.
fn or(value: Value, fallback: Value) -> Value {
    if value.is_nullish() { fallback } else { value }
}

/// `a[key] === b[key]`.
fn same(a: &Value, b: &Value, key: &str) -> Js<bool> {
    Ok(strict_equals(&get(a, key, "a")?, &get(b, key, "b")?))
}

/// `(a[key] ?? fallback) === (b[key] ?? fallback)`.
fn same_or(a: &Value, b: &Value, key: &str, fallback: &Value) -> Js<bool> {
    Ok(strict_equals(
        &or(get(a, key, "a")?, fallback.clone()),
        &or(get(b, key, "b")?, fallback.clone()),
    ))
}

/// One related row of `isSameSessionContextUsage`'s `every` callback (`other && ...`).
fn same_row(session: &Value, other: &Value) -> Js<bool> {
    if !truthy(other) {
        return Ok(false);
    }
    let empty = Value::String(s(""));
    let zero = Value::Number(0.0);
    let total = |row: &Value| -> Js {
        let breakdown = get(row, "tokenBreakdown", "session.tokenBreakdown")?;
        Ok(or(
            if breakdown.is_nullish() {
                Value::Undefined
            } else {
                get(&breakdown, "total", "tokenBreakdown?.total")?
            },
            Value::Number(0.0),
        ))
    };
    Ok(same(session, other, "sessionId")?
        && same_or(session, other, "title", &empty)?
        && same(session, other, "activeInputTokens")?
        && same_or(session, other, "processedInputTokens", &zero)?
        && same(session, other, "capacityLimit")?
        && same(session, other, "capacityBasis")?
        && same(session, other, "inputLimit")?
        && same(session, other, "contextLimit")?
        && same(session, other, "outputLimit")?
        && same(session, other, "percentage")?
        && same_or(session, other, "lastMessageId", &empty)?
        && same_or(session, other, "parentSessionId", &empty)?
        && same_or(session, other, "depth", &zero)?
        && same_or(session, other, "hasData", &Value::Bool(true))?
        && (plant::on("cu-same-row-total-ignored") || strict_equals(&total(session)?, &total(other)?)))
}

/// `isSameSessionContextUsage(a, b)`.
fn same_usage(a: &Value, b: &Value) -> Js<bool> {
    if strict_equals(a, b) {
        return Ok(true);
    }
    if !truthy(a) || !truthy(b) {
        return Ok(false);
    }
    let empty_list = || Value::Object(Obj::array(Vec::new()));
    let a_rows = or(get(a, "relatedSubagentSessions", "a.relatedSubagentSessions")?, empty_list());
    let b_rows = or(get(b, "relatedSubagentSessions", "b.relatedSubagentSessions")?, empty_list());
    let empty = Value::String(s(""));
    let zero = Value::Number(0.0);
    let breakdown_same = |key: &str| -> Js<bool> {
        let left = get(&get(a, "tokenBreakdown", "a.tokenBreakdown")?, key, "a.tokenBreakdown")?;
        let right = get(&get(b, "tokenBreakdown", "b.tokenBreakdown")?, key, "b.tokenBreakdown")?;
        Ok(strict_equals(&left, &right))
    };
    if !(same(a, b, "activeInputTokens")?
        && same_or(a, b, "providerID", &empty)?
        && same(a, b, "lastOutputTokens")?
        && same_or(a, b, "processedInputTokens", &zero)?
        && same(a, b, "source")?
        && (plant::on("cu-same-updated-ignored") || same(a, b, "updatedAt")?)
        && same(a, b, "percentage")?
        && same(a, b, "capacityLimit")?
        && same(a, b, "capacityBasis")?
        && same(a, b, "inputLimit")?
        && same(a, b, "contextLimit")?
        && same(a, b, "outputLimit")?
        && same_or(a, b, "lastMessageId", &empty)?
        && same(a, b, "hasTokenBreakdown")?
        && breakdown_same("input")?
        && breakdown_same("output")?
        && breakdown_same("reasoning")?
        && breakdown_same("cacheRead")?
        && breakdown_same("cacheWrite")?
        && breakdown_same("total")?
        && same_or(a, b, "relatedSubagentActiveInputTokens", &zero)?
        && strict_equals(&get(&a_rows, "length", "aSubagents.length")?, &get(&b_rows, "length", "bSubagents.length")?))
    {
        return Ok(false);
    }
    for (index, session) in present_items_indexed(&a_rows)? {
        let other = get_key(&b_rows, &s(&index.to_string()), "bSubagents[index]")?;
        if !same_row(&session, &other)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// An array's present members with their indices (`every` skips holes).
fn present_items_indexed(value: &Value) -> Js<Vec<(u32, Value)>> {
    match value.as_object().filter(|object| object.is_array()) {
        Some(object) => Ok(object.present_elements_indexed()),
        None => Err(error(
            "TypeError",
            "client-engine: aSubagents.every of a value that is no array is not reproduced",
        )),
    }
}
