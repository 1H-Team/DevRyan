//! The session UI store's sends (`session_ui_store.rs` holds the unit): `sendMessage` (a new session from the open
//! draft, or a send to the current session), `sendMessageToSession`, and the module functions they share:
//! `routeMessage` (shell, a live subtask, a slash command or a normal prompt), the questions a send dismisses first,
//! the cross-runtime handoff context, the starter assistant context, the viewport memory and the auto-unarchive.
//!
//! The async functions run on the engine's promise model, one `promise::async_call` each, so every `await` costs the
//! jobs it costs in V8. The draft send's `try`/`catch`/`finally` spans several awaits: its handlers are applied to the
//! completion of whichever continuation ends the block (`DraftSend::complete`).

use std::cell::RefCell;
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::regex::Literal;
use crate::js::{Js, Props, Value, add, iterate, s, strict_equals, string, to_string, truthy};
use crate::plant;
use crate::promise::{self, Flow, Outcome};
use crate::signal;

use super::session_actions::{array, call_member, is_error, new_error, object, opt_member, or_else, spread_into};
use super::session_creation::wait_for_creation_step;
use super::session_ui_store::{
    H, call_own, clean_string, concat, field, hand, normalize_path, nullish_or, plan_mode_instruction, signal_of, store_state, text, ui, update,
};
use super::session_ui_store_drafts::{activate_config_for_directory, catch, client_call, draft_of, normalize_draft_send_config, persist_draft_target, then};
use super::store::{copy_map, map_entries, map_get, map_set, record};

const CURSOR_ACP_PROVIDER_ID: &str = "cursor-acp";
const CROSS_RUNTIME_HANDOFF_MAX_MESSAGES: usize = 8;
const CROSS_RUNTIME_HANDOFF_MAX_CHARS: usize = 6000;
const CROSS_RUNTIME_HANDOFF_MAX_TEXT_CHARS: usize = 1400;
const CROSS_RUNTIME_HANDOFF_OMISSION_MARKER: &str = "[older conversation context omitted]";

static BLANK_LINES: Literal = Literal::new(r"\n\s*\n+", "g");
static ALREADY_GONE: Literal = Literal::new(r"\b(404|not found|gone|missing|already\s+(gone|removed|dismissed|answered|rejected))\b", "i");

// ---------------------------------------------------------------- small pieces

/// `createAbortError()`.
fn abort_error() -> Value {
    signal::dom_exception("Aborted", "AbortError")
}

/// `throwIfAborted(signal)`.
fn throw_if_aborted(signal: &Value) -> Js<()> {
    match signal::as_signal(signal) {
        Some(signal) if signal::aborted(&signal) => Err(abort_error()),
        _ => Ok(()),
    }
}

/// `new Error(message)`.
fn error_of(message: &str) -> Value {
    new_error(s(message))
}

/// `useSelectionStore.getState().<method>(...args)`.
fn selection(ctx: &mut Ctx<'_>, method: &str, args: &[Value]) -> Js {
    let state = store_state(ctx, "useSelectionStore")?;
    call_member(ctx, &state, method, args, &format!("useSelectionStore.getState().{method}"))
}

/// `streamDebugMark(label, details)`.
fn debug_mark(ctx: &mut Ctx<'_>, label: &str, details: Value) -> Js<()> {
    ctx.port("streamDebugMark", &[Value::str(label), details])?;
    Ok(())
}

/// `attachments?.map((a) => ({ type: "file", mime: a.mimeType, url: a.dataUrl, filename: a.filename }))`.
fn file_parts(ctx: &mut Ctx<'_>, attachments: &Value) -> Js {
    if attachments.is_nullish() {
        return Ok(Value::Undefined);
    }
    let mut files = Vec::new();
    for attachment in iterate(attachments, "attachments.map")? {
        let mime = ctx.member(&attachment, "mimeType", "a.mimeType")?;
        let url = ctx.member(&attachment, "dataUrl", "a.dataUrl")?;
        let filename = ctx.member(&attachment, "filename", "a.filename")?;
        files.push(record(&[("type", Value::str("file")), ("mime", mime), ("url", url), ("filename", filename)]));
    }
    Ok(array(files))
}

/// `parts?.map((p) => ({ text: p.text, synthetic: p.synthetic, files: p.attachments?.map(...) }))`.
fn route_parts(ctx: &mut Ctx<'_>, parts: &Value) -> Js {
    if parts.is_nullish() {
        return Ok(Value::Undefined);
    }
    let mut mapped = Vec::new();
    for part in iterate(parts, "additionalParts.map")? {
        let text_value = ctx.member(&part, "text", "p.text")?;
        let synthetic = ctx.member(&part, "synthetic", "p.synthetic")?;
        let attachments = ctx.member(&part, "attachments", "p.attachments")?;
        let files = file_parts(ctx, &attachments)?;
        mapped.push(record(&[("text", text_value), ("synthetic", synthetic), ("files", files)]));
    }
    Ok(array(mapped))
}

/// `notifyMessageSent(sessionId)`: `fetch(...).catch(() => {})`.
fn notify_message_sent(ctx: &mut Ctx<'_>, session: &Value) -> Js<()> {
    let fetch = ctx.global("fetch")?;
    let id = to_string(session)?;
    let url = concat(&[&s("/api/sessions/"), &id, &s("/message-sent")]);
    let request = ctx.call(&fetch, &[url, record(&[("method", Value::str("POST"))])], "fetch")?;
    catch(ctx, &request, |_, _| Ok(Value::Undefined))?;
    Ok(())
}

/// The viewport memory a send stamps: `lastUserMessageAt` (and a fresh entry) when the session has none.
fn stamp_viewport(ctx: &mut Ctx<'_>, session: &Value) -> Js<()> {
    let viewport = store_state(ctx, "useViewportStore")?;
    let memory = ctx.member(&viewport, "sessionMemoryState", "viewportState.sessionMemoryState")?;
    let state = super::session_ui_store::map_lookup(ctx, &memory, session, "viewportState.sessionMemoryState.get")?;
    if truthy(&state) && truthy(&ctx.member(&state, "lastUserMessageAt", "memState.lastUserMessageAt")?) {
        return Ok(());
    }
    let next = copy_map(&memory, "new Map(viewportState.sessionMemoryState)")?;
    let accessed = ctx.date_now()?;
    let mut props = Props::default();
    props.set(s("viewportAnchor"), Value::Number(0.0));
    props.set(s("isStreaming"), Value::Bool(false));
    props.set(s("lastAccessedAt"), accessed);
    props.set(s("backgroundMessageCount"), Value::Number(0.0));
    spread_into(ctx, &mut props, &state, "...memState")?;
    let sent = ctx.date_now()?;
    if !plant::on("sui-viewport-send-unstamped") {
        props.set(s("lastUserMessageAt"), sent);
    }
    map_set(&next, session.clone(), object(props), "newMemState")?;
    let hook = ctx.port_function("useViewportStore")?;
    call_member(ctx, &hook, "setState", &[record(&[("sessionMemoryState", next)])], "useViewportStore.setState")?;
    Ok(())
}

/// `isKnownArchivedSession(sessionId)`.
fn is_known_archived(ctx: &mut Ctx<'_>, session: &Value) -> Js<bool> {
    if !truthy(session) {
        return Ok(false);
    }
    let sessions = store_state(ctx, "useGlobalSessionsStore")?;
    let archived = or_else(ctx.member(&sessions, "archivedSessions", "archivedSessions")?, || Ok(array(Vec::new())))?;
    for record in iterate(&archived, "archivedSessions.some")? {
        if strict_equals(&ctx.member(&record, "id", "session.id")?, session) {
            return Ok(true);
        }
    }
    let all = ctx.port("getAllSyncSessions", &[])?;
    for record in iterate(&all, "getAllSyncSessions().some")? {
        if strict_equals(&ctx.member(&record, "id", "session.id")?, session) {
            let time = ctx.member(&record, "time", "session.time")?;
            if truthy(&opt_member(ctx, &time, "archived", "session.time?.archived")?) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// `autoUnarchiveAfterSuccessfulSend(sessionId)` (its warnings are console output, no effect).
fn auto_unarchive(ctx: &mut Ctx<'_>, session: &Value) -> Js {
    let session = session.clone();
    let made = promise::async_call(ctx, move |ctx, task| {
        if !truthy(&session) || !is_known_archived(ctx, &session)? {
            return Ok(Flow::Return(Value::Undefined));
        }
        let unarchived = match ctx.port("unarchiveSession", std::slice::from_ref(&session)) {
            Ok(value) => value,
            Err(thrown) if ctx.halted() => return Err(thrown),
            Err(_) => return Ok(Flow::Return(Value::Undefined)),
        };
        promise::await_value(ctx, task, unarchived, |ctx, outcome: Outcome| match outcome {
            Err(thrown) if ctx.halted() => Err(thrown),
            _ => Ok(Flow::Return(Value::Undefined)),
        })
    })?;
    Ok(Value::Object(made))
}

// ---------------------------------------------------------------- starter assistant context

/// `clearStarterAssistantPendingContext(sessionId)`.
pub(super) fn clear_starter_pending_context(ctx: &mut Ctx<'_>, h: &H, session: &Value) -> Js<()> {
    mark_starter(ctx, h, session, false)
}

/// The starter of `session` with its `pendingContext` set to `pending` (the state kept when it already is).
fn mark_starter(ctx: &mut Ctx<'_>, h: &H, session: &Value, pending: bool) -> Js<()> {
    update(ctx, h, |ctx, state| {
        let starters = field(state, "starterAssistantMessages")?;
        let current = map_get(&starters, session, "state.starterAssistantMessages")?;
        let marked = truthy(&opt_member(ctx, &current, "pendingContext", "current?.pendingContext")?);
        let unchanged = if pending { !truthy(&current) || marked } else { !marked };
        if unchanged {
            return Ok(state.clone());
        }
        let next = copy_map(&starters, "new Map(state.starterAssistantMessages)")?;
        let mut props = Props::default();
        spread_into(ctx, &mut props, &current, "...current")?;
        props.set(s("pendingContext"), Value::Bool(pending));
        map_set(&next, session.clone(), object(props), "starterAssistantMessages")?;
        Ok(record(&[("starterAssistantMessages", next)]))
    })
}

/// `consumeStarterAssistantContext(get, set, sessionId)`.
fn consume_starter(ctx: &mut Ctx<'_>, h: &H, session: &Value) -> Js {
    if !truthy(session) {
        return Ok(Value::Undefined);
    }
    let state = ui(ctx, h)?;
    let starter = map_get(&field(&state, "starterAssistantMessages")?, session, "get().starterAssistantMessages")?;
    if !truthy(&opt_member(ctx, &starter, "pendingContext", "starter?.pendingContext")?) {
        return Ok(Value::Undefined);
    }
    if !plant::on("sui-starter-context-not-consumed") {
        mark_starter(ctx, h, session, false)?;
    }
    Ok(starter)
}

/// `restoreStarterAssistantContext(set, starter)`.
fn restore_starter(ctx: &mut Ctx<'_>, h: &H, starter: &Value) -> Js<()> {
    if !truthy(starter) || plant::on("sui-starter-context-unrestored") {
        return Ok(());
    }
    let session = ctx.member(starter, "sessionId", "starter.sessionId")?;
    mark_starter(ctx, h, &session, true)
}

/// `withStarterAssistantContext(parts, starter)`.
fn with_starter_context(ctx: &mut Ctx<'_>, parts: &Value, starter: &Value) -> Js {
    if !truthy(&opt_member(ctx, starter, "pendingContext", "starter?.pendingContext")?) {
        return Ok(parts.clone());
    }
    let meta = to_string(&ctx.port_data("EXECUTION_FORK_META_TEXT")?)?;
    let starter_text = to_string(&ctx.member(starter, "text", "starter.text")?)?;
    let heading = s("Assistant response shown at the top of this chat:");
    let newline = s("\n");
    let context = concat(&[&meta, &newline, &newline, &heading, &newline, &starter_text]);
    let mut items = vec![record(&[("text", context), ("synthetic", Value::Bool(true))])];
    if !parts.is_nullish() {
        items.extend(iterate(parts, "...parts")?);
    }
    Ok(array(items))
}

// ---------------------------------------------------------------- cross-runtime handoff

/// `getProviderBackend(providerId)`: `Some(true)` for Cursor, `Some(false)` for OpenCode.
fn provider_backend(provider: &Value) -> Option<bool> {
    let Value::String(raw) = provider else {
        return None;
    };
    let cleaned = string::trim(raw);
    if cleaned.is_empty() {
        return None;
    }
    Some(cleaned == s(CURSOR_ACP_PROVIDER_ID).as_ref())
}

/// `getMessageProviderId(message)`.
fn message_provider(ctx: &mut Ctx<'_>, message: &Value) -> Js {
    let model = ctx.member(message, "model", "message.model")?;
    let from_model = opt_member(ctx, &model, "providerID", "model?.providerID")?;
    if let Value::String(raw) = &from_model {
        let trimmed = string::trim(raw);
        if !trimmed.is_empty() {
            return Ok(text(trimmed.to_vec()));
        }
    }
    Ok(clean_string(&ctx.member(message, "providerID", "message.providerID")?))
}

/// `getVisibleTextFromParts(parts)`.
fn visible_text(ctx: &mut Ctx<'_>, parts: &Value) -> Js<Vec<u16>> {
    let mut kept = Vec::new();
    for part in iterate(parts, "parts.filter")? {
        let is_text = truthy(&part) && opt_member(ctx, &part, "type", "part?.type")?.is_str("text");
        if is_text && !truthy(&ctx.port("isSyntheticPart", std::slice::from_ref(&part))?) {
            kept.push(part);
        }
    }
    let mut texts: Vec<Vec<u16>> = Vec::new();
    for part in kept {
        let own = ctx.member(&part, "text", "textPart.text")?;
        let chosen = if truthy(&own) {
            own
        } else {
            let content = ctx.member(&part, "content", "textPart.content")?;
            if truthy(&content) { content } else { Value::str("") }
        };
        let Value::String(raw) = &chosen else {
            return Err(ctx.refuse("a part text that is no string".into()));
        };
        let trimmed = string::trim(raw);
        if !trimmed.is_empty() {
            texts.push(trimmed.to_vec());
        }
    }
    let joined = texts.join(&u16::from(b'\n'));
    let collapsed = BLANK_LINES.replace(&joined, "\n");
    Ok(string::trim(&collapsed).to_vec())
}

/// `truncateHandoffText(text)`.
fn truncate_handoff(text_units: Vec<u16>) -> Vec<u16> {
    if text_units.len() <= CROSS_RUNTIME_HANDOFF_MAX_TEXT_CHARS {
        return text_units;
    }
    let mut cut = string::trim_end(&text_units[..CROSS_RUNTIME_HANDOFF_MAX_TEXT_CHARS]).to_vec();
    cut.extend("\n[truncated]".encode_utf16());
    cut
}

/// `buildCrossRuntimeHandoffPart({ sessionId, targetProviderID, directory })`.
fn handoff_part(ctx: &mut Ctx<'_>, session: &Value, target_provider: &Value, directory: &Value) -> Js {
    let Some(target_cursor) = provider_backend(target_provider) else {
        return Ok(Value::Undefined);
    };
    if !truthy(session) {
        return Ok(Value::Undefined);
    }
    let source_cursor = !target_cursor;
    let scope = nullish_or(directory.clone(), Value::Undefined);
    let messages = ctx.port("getSyncMessages", &[session.clone(), scope.clone()])?;
    let Value::Object(list) = &messages else {
        return Ok(Value::Undefined);
    };
    if !list.is_array() {
        return Ok(Value::Undefined);
    }
    let messages = iterate(&messages, "messages")?;
    if messages.is_empty() {
        return Ok(Value::Undefined);
    }
    let mut candidates: Vec<(bool, Vec<u16>)> = Vec::new();
    for message in messages.iter().rev() {
        let role = opt_member(ctx, message, "role", "message?.role")?;
        let user = role.is_str("user");
        if !user && !role.is_str("assistant") {
            continue;
        }
        let provider = message_provider(ctx, message)?;
        let backend = provider_backend(&provider);
        if backend != Some(source_cursor) {
            if !candidates.is_empty() {
                break;
            }
            if !user && backend == Some(target_cursor) {
                return Ok(Value::Undefined);
            }
            continue;
        }
        let id = ctx.member(message, "id", "message.id")?;
        let parts = ctx.port("getSyncParts", &[id, scope.clone()])?;
        let visible = visible_text(ctx, &parts)?;
        if visible.is_empty() {
            continue;
        }
        candidates.push((user, truncate_handoff(visible)));
        if candidates.len() > CROSS_RUNTIME_HANDOFF_MAX_MESSAGES {
            break;
        }
    }
    if candidates.is_empty() {
        return Ok(Value::Undefined);
    }
    let label = |cursor: bool| if cursor { "Cursor SDK" } else { "OpenCode" };
    let header = format!(
        "Conversation context from {} turns, supplied because this reply is switching to {}:",
        label(source_cursor),
        label(target_cursor)
    );
    let bounded: Vec<(bool, Vec<u16>)> = candidates.iter().take(CROSS_RUNTIME_HANDOFF_MAX_MESSAGES).cloned().collect();
    let transcript = |entries: &[(bool, Vec<u16>)], omitted: bool| -> Vec<u16> {
        let mut pieces: Vec<Vec<u16>> = vec![header.encode_utf16().collect()];
        if omitted {
            pieces.push(CROSS_RUNTIME_HANDOFF_OMISSION_MARKER.encode_utf16().collect());
        }
        for (user, entry) in entries.iter().rev() {
            let mut line: Vec<u16> = if *user { "User: " } else { "Assistant: " }.encode_utf16().collect();
            line.extend_from_slice(entry);
            pieces.push(line);
        }
        let separator: Vec<u16> = "\n\n".encode_utf16().collect();
        string::trim(&pieces.join(separator.as_slice())).to_vec()
    };
    let complete = transcript(&bounded, false);
    let overflow = candidates.len() > CROSS_RUNTIME_HANDOFF_MAX_MESSAGES || complete.len() > CROSS_RUNTIME_HANDOFF_MAX_CHARS;
    if !overflow {
        return Ok(record(&[("text", text(complete)), ("synthetic", Value::Bool(true))]));
    }
    let mut retained: Vec<(bool, Vec<u16>)> = Vec::new();
    for candidate in &bounded {
        let mut next = retained.clone();
        next.push(candidate.clone());
        if transcript(&next, true).len() > CROSS_RUNTIME_HANDOFF_MAX_CHARS {
            break;
        }
        retained.push(candidate.clone());
    }
    Ok(record(&[("text", text(transcript(&retained, true))), ("synthetic", Value::Bool(true))]))
}

// ---------------------------------------------------------------- pending questions

/// `getQuestionRequestId(question)`.
fn question_request_id(ctx: &mut Ctx<'_>, question: &Value) -> Js {
    if !matches!(question, Value::Object(_)) {
        return Ok(Value::Null);
    }
    let id = ctx.member(question, "id", "question.id")?;
    Ok(match &id {
        Value::String(raw) if !string::trim(raw).is_empty() => id,
        _ => Value::Null,
    })
}

/// One `PendingQuestionDismissal`: the session, the request id, whether it is orphaned.
type Dismissal = (Value, Value, bool);

/// `collectPendingQuestionDismissals(sessionId, directory)`.
fn collect_dismissals(ctx: &mut Ctx<'_>, session: &Value, directory: &Value) -> Js<Vec<Dismissal>> {
    let ids = ctx.port("getSessionIdsWithDescendants", &[array(vec![session.clone()])])?;
    let scope = nullish_or(directory.clone(), Value::Undefined);
    let mut seen: Vec<(Value, Value)> = Vec::new();
    let mut dismissals = Vec::new();
    for candidate in iterate(&ids, "sessionIds")? {
        let questions = ctx.port("getSyncQuestions", &[candidate.clone(), scope.clone()])?;
        for question in iterate(&questions, "questions")? {
            let request = question_request_id(ctx, &question)?;
            if !truthy(&request) {
                continue;
            }
            if seen.iter().any(|(known, id)| strict_equals(known, &candidate) && strict_equals(id, &request)) {
                continue;
            }
            seen.push((candidate.clone(), request.clone()));
            let tool = ctx.member(&question, "tool", "question.tool")?;
            let parts = if truthy(&tool) {
                let message = ctx.member(&tool, "messageID", "question.tool.messageID")?;
                ctx.port("getSyncParts", &[message, scope.clone()])?
            } else {
                Value::Undefined
            };
            let messages = ctx.port("getSyncMessages", &[candidate.clone(), scope.clone()])?;
            let orphaned = ctx.port("isQuestionOrphaned", &[question.clone(), record(&[("parts", parts), ("messages", messages)])])?;
            dismissals.push((candidate.clone(), request, truthy(&orphaned)));
        }
    }
    Ok(dismissals)
}

/// `clearPendingQuestionsOptimistically(dismissals, directory)`.
fn clear_questions(ctx: &mut Ctx<'_>, h: &H, dismissals: &[Dismissal], directory: &Value) -> Js<()> {
    if dismissals.is_empty() {
        return Ok(());
    }
    let mut by_session: Vec<(Value, Vec<Value>)> = Vec::new();
    for (session, request, _) in dismissals {
        match by_session.iter_mut().find(|(known, _)| strict_equals(known, session)) {
            Some((_, ids)) => {
                if !ids.iter().any(|id| strict_equals(id, request)) {
                    ids.push(request.clone());
                }
            }
            None => by_session.push((session.clone(), vec![request.clone()])),
        }
    }
    let stores = ctx.port("getSyncChildStores", &[])?;
    let mut candidates: Vec<Value> = Vec::new();
    let children = ctx.member(&stores, "children", "stores.children")?;
    if !children.is_nullish() {
        for (_, store) in map_entries(&children, "stores.children.values()")? {
            if !candidates.iter().any(|known| strict_equals(known, &store)) {
                candidates.push(store);
            }
        }
    }
    if truthy(directory) {
        let store = call_member(
            ctx,
            &stores,
            "ensureChild",
            &[directory.clone(), record(&[("bootstrap", Value::Bool(false))])],
            "stores.ensureChild",
        )?;
        if !candidates.iter().any(|known| strict_equals(known, &store)) {
            candidates.push(store);
        }
    }
    let by_session = Rc::new(by_session);
    for store in candidates {
        let wanted = by_session.clone();
        let updater = hand(
            ctx,
            h,
            "",
            Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
                let state = super::arg(args, 0);
                let current = or_else(ctx.member(&state, "question", "state.question")?, || Ok(object(Props::default())))?;
                let mut next = Props::default();
                spread_into(ctx, &mut next, &current, "...currentQuestion")?;
                let mut changed = false;
                for (session, ids) in wanted.iter() {
                    let listed = or_else(super::session_actions::at(ctx, &current, session, "currentQuestion[id]")?, || {
                        Ok(array(Vec::new()))
                    })?;
                    let all = iterate(&listed, "current.filter")?;
                    let mut kept = Vec::new();
                    for question in &all {
                        let request = question_request_id(ctx, question)?;
                        if !truthy(&request) || !ids.iter().any(|id| strict_equals(id, &request)) {
                            kept.push(question.clone());
                        }
                    }
                    if kept.len() != all.len() {
                        next.set(crate::js::to_property_key(session)?, array(kept));
                        changed = true;
                    }
                }
                Ok(if changed { record(&[("question", object(next))]) } else { record(&[]) })
            }),
        )?;
        call_member(ctx, &store, "setState", &[updater], "store.setState")?;
    }
    Ok(())
}

/// `isAlreadyGoneQuestionError(error)`.
fn is_already_gone(ctx: &mut Ctx<'_>, error: &Value) -> Js<bool> {
    let message = if is_error(error) {
        to_string(&ctx.member(error, "message", "error.message")?)?
    } else {
        to_string(&nullish_or(error.clone(), Value::str("")))?
    };
    Ok(ALREADY_GONE.test(&message))
}

/// The parameters `queuePromptAfterPendingQuestions` takes.
struct Queued {
    session: Value,
    content: Value,
    provider: Value,
    model: Value,
    agent: Value,
    attachments: Value,
    variant: Value,
    plan_mode: Value,
    directory: Value,
    input_mode: Value,
}

/// `queuePromptAfterPendingQuestions(params)`.
fn queue_after_questions(ctx: &mut Ctx<'_>, h: &H, params: Queued) -> Js {
    let h = h.clone();
    let made = promise::async_call(ctx, move |ctx, task| {
        if params.input_mode.is_str("shell") {
            return Ok(Flow::Return(Value::Bool(false)));
        }
        let dismissals = collect_dismissals(ctx, &params.session, &params.directory)?;
        if dismissals.is_empty() || plant::on("sui-questions-not-dismissed") {
            return Ok(Flow::Return(Value::Bool(false)));
        }
        if dismissals.iter().all(|(_, _, orphaned)| *orphaned) {
            clear_questions(ctx, &h, &dismissals, &params.directory)?;
            for (session, request, _) in &dismissals {
                ctx.port("discardOrphanedQuestion", &[session.clone(), request.clone()])?;
            }
            return Ok(Flow::Return(Value::Bool(false)));
        }
        let queue = store_state(ctx, "useMessageQueueStore")?;
        let send_config = record(&[
            ("providerID", params.provider.clone()),
            ("modelID", params.model.clone()),
            ("agent", params.agent.clone()),
            ("variant", params.variant.clone()),
            ("planMode", params.plan_mode.clone()),
        ]);
        let entry = record(&[
            ("content", params.content.clone()),
            ("directory", nullish_or(params.directory.clone(), Value::Undefined)),
            ("attachments", params.attachments.clone()),
            ("sendConfig", send_config),
        ]);
        call_member(
            ctx,
            &queue,
            "addToQueue",
            &[params.session.clone(), entry],
            "useMessageQueueStore.getState().addToQueue",
        )?;
        clear_questions(ctx, &h, &dismissals, &params.directory)?;
        let mut rejections = Vec::new();
        for (session, request, _) in &dismissals {
            let (session, request) = (session.clone(), request.clone());
            let rejection = promise::async_call(ctx, move |ctx, task| {
                let rejected = ctx.port("rejectQuestion", &[session, request]);
                let rejected = match rejected {
                    Ok(value) => value,
                    Err(thrown) if ctx.halted() => return Err(thrown),
                    Err(thrown) => {
                        return if is_already_gone(ctx, &thrown)? {
                            Ok(Flow::Return(Value::Undefined))
                        } else {
                            Err(thrown)
                        };
                    }
                };
                promise::await_value(ctx, task, rejected, |ctx, outcome: Outcome| match outcome {
                    Ok(_) => Ok(Flow::Return(Value::Undefined)),
                    Err(thrown) if ctx.halted() => Err(thrown),
                    Err(thrown) => {
                        if is_already_gone(ctx, &thrown)? {
                            Ok(Flow::Return(Value::Undefined))
                        } else {
                            Err(thrown)
                        }
                    }
                })
            })?;
            rejections.push(Value::Object(rejection));
        }
        let all = promise::all(ctx, &rejections)?;
        promise::await_value(ctx, task, Value::Object(all), |_, outcome: Outcome| {
            outcome.map(|_| Flow::Return(Value::Bool(true)))
        })
    })?;
    Ok(Value::Object(made))
}

// ---------------------------------------------------------------- routeMessage

/// `routeMessage(params)`'s parameters.
#[derive(Clone)]
struct Route {
    session: Value,
    content: Value,
    provider: Value,
    model: Value,
    agent: Value,
    mention: Value,
    variant: Value,
    plan_mode: Value,
    input_mode: Value,
    files: Value,
    directory: Value,
    additional: Value,
    lifecycle: Value,
}

/// What a route shares with its handed closures.
struct Routed {
    h: H,
    route: Route,
    directory: Value,
    agent: Value,
    gate: RefCell<Option<Value>>,
}

impl Routed {
    /// `params.lifecycleCallbacks?.<key>`.
    fn lifecycle(&self, ctx: &mut Ctx<'_>, key: &str) -> Js {
        opt_member(ctx, &self.route.lifecycle, key, "params.lifecycleCallbacks")
    }

    /// `assertTransportAllowed()`.
    fn assert_transport(&self, ctx: &mut Ctx<'_>) -> Js<()> {
        let scope = nullish_or(self.directory.clone(), Value::Undefined);
        ctx.port("assertSessionRevertMutationAllowed", &[self.route.session.clone(), scope, Value::str("send")])?;
        Ok(())
    }

    /// `assertTransportAllowed`, the function handed to the transport (one per route).
    fn assert_transport_fn(self: &Rc<Self>, ctx: &mut Ctx<'_>) -> Js {
        if let Some(made) = self.gate.borrow().clone() {
            return Ok(made);
        }
        let routed = self.clone();
        let made = hand(
            ctx,
            &self.h,
            "assertTransportAllowed",
            Rc::new(move |ctx: &mut Ctx<'_>, _: &[Value]| {
                routed.assert_transport(ctx)?;
                Ok(Value::Undefined)
            }),
        )?;
        *self.gate.borrow_mut() = Some(made.clone());
        Ok(made)
    }

    /// `await params.lifecycleCallbacks?.awaitTransportGate?.()`'s operand.
    fn transport_gate(&self, ctx: &mut Ctx<'_>) -> Js {
        let gate = self.lifecycle(ctx, "awaitTransportGate")?;
        if gate.is_nullish() {
            Ok(Value::Undefined)
        } else {
            ctx.call(&gate, &[], "params.lifecycleCallbacks.awaitTransportGate")
        }
    }

    /// The `onMessageID` and `onMessageRollback` closures handed to `optimisticSend`.
    fn message_callbacks(self: &Rc<Self>, ctx: &mut Ctx<'_>) -> Js<(Value, Value)> {
        let routed = self.clone();
        let on_id = hand(
            ctx,
            &self.h,
            "onMessageID",
            Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
                let message = super::arg(args, 0);
                let plan = Value::Bool(strict_equals(&routed.route.plan_mode, &Value::Bool(true)) != plant::on("sui-message-plan-mode-inverted"));
                call_own(
                    ctx,
                    &routed.h,
                    "recordUserMessagePlanMode",
                    &[routed.route.session.clone(), message.clone(), plan],
                )?;
                let own = routed.lifecycle(ctx, "onMessageID")?;
                if !own.is_nullish() {
                    ctx.call(&own, &[message], "params.lifecycleCallbacks.onMessageID")?;
                }
                Ok(Value::Undefined)
            }),
        )?;
        let routed = self.clone();
        let on_rollback = hand(
            ctx,
            &self.h,
            "onMessageRollback",
            Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
                let message = super::arg(args, 0);
                call_own(
                    ctx,
                    &routed.h,
                    "recordUserMessagePlanMode",
                    &[routed.route.session.clone(), message.clone(), Value::Bool(false)],
                )?;
                let own = routed.lifecycle(ctx, "onMessageRollback")?;
                if !own.is_nullish() {
                    ctx.call(&own, &[message], "params.lifecycleCallbacks.onMessageRollback")?;
                }
                Ok(Value::Undefined)
            }),
        )?;
        Ok((on_id, on_rollback))
    }

    /// `optimisticSend({ ... })` with `send` the transport call (`additional`: the normal prompt's parts, `None` for a
    /// command, whose options have no `additionalParts`).
    fn optimistic(self: &Rc<Self>, ctx: &mut Ctx<'_>, additional: Option<Value>, send: crate::js::Native) -> Js {
        let route = &self.route;
        let message_id = self.lifecycle(ctx, "messageID")?;
        let mut members: Vec<(&str, Value)> = vec![
            ("messageID", message_id),
            ("sessionId", route.session.clone()),
            ("content", route.content.clone()),
            ("providerID", route.provider.clone()),
            ("modelID", route.model.clone()),
            ("agent", self.agent.clone()),
            ("variant", route.variant.clone()),
            ("files", route.files.clone()),
            ("directory", self.directory.clone()),
            ("planMode", route.plan_mode.clone()),
        ];
        if let Some(parts) = additional {
            members.push(("additionalParts", parts));
        }
        members.push(("includeAssistantPlaceholder", Value::Bool(route.provider.is_str(CURSOR_ACP_PROVIDER_ID))));
        let (on_id, on_rollback) = self.message_callbacks(ctx)?;
        members.push(("onMessageID", on_id));
        members.push(("onMessageRollback", on_rollback));
        let signal = self.lifecycle(ctx, "signal")?;
        members.push(("signal", signal));
        let preserve = self.lifecycle(ctx, "preserveProviderRecovery")?;
        members.push(("preserveProviderRecovery", preserve));
        let gate = self.lifecycle(ctx, "awaitTransportGate")?;
        members.push(("awaitTransportGate", gate));
        members.push(("send", hand(ctx, &self.h, "send", send)?));
        ctx.port("optimisticSend", &[record(&members)])
    }
}

/// `routeMessage(params)`.
fn route_message(ctx: &mut Ctx<'_>, h: &H, route: Route) -> Js {
    let h = h.clone();
    let made = promise::async_call(ctx, move |ctx, task| {
        let signal = opt_member(ctx, &route.lifecycle, "signal", "params.lifecycleCallbacks?.signal")?;
        throw_if_aborted(&signal)?;
        let directory = if route.directory.is_nullish() {
            let own = call_own(ctx, &h, "getDirectoryForSession", std::slice::from_ref(&route.session))?;
            let fallback = or_else(own, || client_call(ctx, "getDirectory", &[]))?;
            normalize_path(&nullish_or(fallback, Value::Null))
        } else {
            normalize_path(&route.directory)
        };
        let sessions = ctx.port("getAllSyncSessions", &[])?;
        let session = super::session_ui_store::find_by(ctx, &sessions, "id", &route.session, "getAllSyncSessions().find")?;
        let parent = match &session {
            Some(found) => ctx.member(found, "parentID", "session?.parentID")?,
            None => Value::Undefined,
        };
        let subtask = truthy(&parent);
        let agent = if subtask {
            let messages = ctx.port("getSyncMessages", &[route.session.clone(), nullish_or(directory.clone(), Value::Undefined)])?;
            let resolved = ctx.port("resolveSubtaskAgentFromMessages", &[messages])?;
            nullish_or(resolved, route.agent.clone())
        } else {
            route.agent.clone()
        };
        let routed = Rc::new(Routed {
            h: h.clone(),
            route: route.clone(),
            directory: directory.clone(),
            agent: agent.clone(),
            gate: RefCell::new(None),
        });
        routed.assert_transport(ctx)?;
        if !truthy(&routed.lifecycle(ctx, "preserveProviderRecovery")?) && !plant::on("sui-provider-recovery-kept") {
            let recovery = store_state(ctx, "useProviderRecoveryStore")?;
            call_member(
                ctx,
                &recovery,
                "clearRecovery",
                std::slice::from_ref(&route.session),
                "useProviderRecoveryStore.getState().clearRecovery",
            )?;
        }
        if route.input_mode.is_str("shell") {
            return route_shell(ctx, task, routed);
        }
        let handoff = handoff_part(ctx, &route.session, &route.provider, &directory)?;
        let additional = if matches!(handoff, Value::Undefined) || plant::on("sui-handoff-dropped") {
            route.additional.clone()
        } else {
            let mut items = vec![handoff];
            if !route.additional.is_nullish() {
                items.extend(iterate(&route.additional, "...params.additionalParts")?);
            }
            array(items)
        };
        let mut all_files: Vec<Value> = Vec::new();
        if !route.files.is_nullish() {
            all_files.extend(iterate(&route.files, "...params.files")?);
        }
        if !additional.is_nullish() {
            for part in iterate(&additional, "additionalParts.flatMap")? {
                let files = ctx.member(&part, "files", "part.files")?;
                if !files.is_nullish() {
                    all_files.extend(iterate(&files, "part.files")?);
                }
            }
        }
        let check = record(&[
            ("providerID", route.provider.clone()),
            ("modelID", route.model.clone()),
            ("files", array(all_files)),
        ]);
        ctx.port("assertPdfAttachmentsSupported", &[check])?;
        let status = ctx.port(
            "getSyncSessionStatus",
            &[route.session.clone(), nullish_or(directory.clone(), Value::Undefined)],
        )?;
        let status_type = opt_member(ctx, &status, "type", "sessionStatus?.type")?;
        let active_subtask = subtask && (status_type.is_str("busy") || status_type.is_str("retry"));
        if active_subtask {
            return route_live_subtask(ctx, task, routed, additional);
        }
        if let Value::String(content) = &route.content
            && content.first() == Some(&u16::from(b'/'))
        {
            let pieces = string::split_by(content, &s(" "));
            let head = pieces.first().cloned().unwrap_or_else(|| s(""));
            let command = text(head.get(1..).unwrap_or(&[]).to_vec());
            let tail: Vec<Vec<u16>> = pieces.iter().skip(1).map(|piece| piece.to_vec()).collect();
            let arguments = text(tail.join(&u16::from(b' ')));
            let listed = client_call(ctx, "listCommandsForDirectory", &[directory.clone(), signal.clone()])?;
            let task_next = task.clone();
            return promise::await_value(ctx, task, listed, move |ctx, outcome: Outcome| {
                let commands = outcome?;
                let mut known = false;
                for entry in iterate(&commands, "commands.some")? {
                    if strict_equals(&ctx.member(&entry, "name", "command.name")?, &command) {
                        known = true;
                        break;
                    }
                }
                if !known || plant::on("sui-slash-command-as-prompt") {
                    return route_prompt(ctx, &task_next, routed, additional);
                }
                route_command(ctx, &task_next, routed, command, arguments)
            });
        }
        route_prompt(ctx, task, routed, additional)
    })?;
    Ok(Value::Object(made))
}

/// The shell path of `routeMessage`.
fn route_shell(ctx: &mut Ctx<'_>, task: &crate::js::Obj, routed: Rc<Routed>) -> Js<Flow> {
    let task_after = task.clone();
    let after_bootstrap = move |ctx: &mut Ctx<'_>, routed: Rc<Routed>| -> Js<Flow> {
        let signal = routed.lifecycle(ctx, "signal")?;
        throw_if_aborted(&signal)?;
        let gate = routed.transport_gate(ctx)?;
        let task = task_after.clone();
        promise::await_value(ctx, &task_after, gate, move |ctx, outcome: Outcome| {
            outcome?;
            routed.assert_transport(ctx)?;
            let signal = routed.lifecycle(ctx, "signal")?;
            let subscription = client_call(ctx, "awaitInputSubscription", &[signal])?;
            let task_next = task.clone();
            promise::await_value(ctx, &task, subscription, move |ctx, outcome: Outcome| {
                let assert_subscription = outcome?;
                routed.assert_transport(ctx)?;
                ctx.call(&assert_subscription, &[], "assertSubscription")?;
                let sdk = client_call(ctx, "getSdkClient", &[])?;
                let session_api = ctx.member(&sdk, "session", "sdk.session")?;
                let route = &routed.route;
                let directory = if truthy(&routed.directory) {
                    routed.directory.clone()
                } else {
                    Value::Undefined
                };
                let model = record(&[("providerID", route.provider.clone()), ("modelID", route.model.clone())]);
                let request = record(&[
                    ("sessionID", route.session.clone()),
                    ("directory", directory),
                    ("agent", routed.agent.clone()),
                    ("model", model),
                    ("command", route.content.clone()),
                ]);
                let shell = call_member(ctx, &session_api, "shell", &[request], "sdk.session.shell")?;
                let task_last = task_next.clone();
                promise::await_value(ctx, &task_next, shell, move |ctx, outcome: Outcome| {
                    outcome?;
                    let unarchive = auto_unarchive(ctx, &routed.route.session)?;
                    promise::await_value(ctx, &task_last, unarchive, |_, outcome: Outcome| {
                        outcome.map(|_| Flow::Return(Value::Bool(false)))
                    })
                })
            })
        })
    };
    if truthy(&routed.directory) {
        let wait = ctx.port("waitForWorktreeBootstrapForSend", std::slice::from_ref(&routed.directory))?;
        return promise::await_value(ctx, task, wait, move |ctx, outcome: Outcome| {
            outcome?;
            after_bootstrap(ctx, routed)
        });
    }
    after_bootstrap(ctx, routed)
}

/// The live-subtask path of `routeMessage`.
fn route_live_subtask(ctx: &mut Ctx<'_>, task: &crate::js::Obj, routed: Rc<Routed>, additional: Value) -> Js<Flow> {
    let choice = call_own(ctx, &routed.h, "getLastUserChoice", std::slice::from_ref(&routed.route.session))?;
    let provider = nullish_or(
        opt_member(ctx, &choice, "providerID", "lastUserChoice?.providerID")?,
        routed.route.provider.clone(),
    );
    if provider.is_str(CURSOR_ACP_PROVIDER_ID) {
        return Err(error_of(
            "Cursor SDK cannot accept live messages into a running subtask yet. Stop or wait for it to finish, then send.",
        ));
    }
    let gate = routed.transport_gate(ctx)?;
    let task = task.clone();
    promise::await_value(ctx, &task.clone(), gate, move |ctx, outcome: Outcome| {
        outcome?;
        let route = &routed.route;
        let files = match &route.files {
            Value::Object(list) if list.is_array() && !iterate(&route.files, "params.files")?.is_empty() => route.files.clone(),
            _ => Value::Undefined,
        };
        let mentions = if truthy(&route.mention) {
            array(vec![record(&[("name", route.mention.clone())])])
        } else {
            Value::Undefined
        };
        let signal = routed.lifecycle(ctx, "signal")?;
        let before = routed.assert_transport_fn(ctx)?;
        let request = record(&[
            ("id", route.session.clone()),
            ("text", route.content.clone()),
            ("files", files),
            ("agentMentions", mentions),
            ("additionalParts", additional),
            ("directory", routed.directory.clone()),
            ("signal", signal),
            ("beforeTransport", before),
        ]);
        let sent = client_call(ctx, "sendImmediateSubtaskPrompt", &[request])?;
        let task_next = task.clone();
        promise::await_value(ctx, &task, sent, move |ctx, outcome: Outcome| {
            outcome?;
            let refetch = ctx.port("refetchSessionMessages", std::slice::from_ref(&routed.route.session))?;
            let task_last = task_next.clone();
            promise::await_value(ctx, &task_next, refetch, move |ctx, outcome: Outcome| {
                outcome?;
                let unarchive = auto_unarchive(ctx, &routed.route.session)?;
                promise::await_value(ctx, &task_last, unarchive, |_, outcome: Outcome| {
                    outcome.map(|_| Flow::Return(Value::Bool(true)))
                })
            })
        })
    })
}

/// The slash-command path of `routeMessage`: `optimisticSend` whose `send` is `opencodeClient.sendCommand`.
fn route_command(ctx: &mut Ctx<'_>, task: &crate::js::Obj, routed: Rc<Routed>, command: Value, arguments: Value) -> Js<Flow> {
    let sender = routed.clone();
    let send: crate::js::Native = Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
        let message = super::arg(args, 0);
        let route = &sender.route;
        let delivery = sender.lifecycle(ctx, "delivery")?;
        let signal = sender.lifecycle(ctx, "signal")?;
        let before = sender.assert_transport_fn(ctx)?;
        let request = record(&[
            ("id", route.session.clone()),
            ("providerID", route.provider.clone()),
            ("modelID", route.model.clone()),
            ("command", command.clone()),
            ("arguments", arguments.clone()),
            ("agent", sender.agent.clone()),
            ("variant", route.variant.clone()),
            ("files", route.files.clone()),
            ("messageId", message),
            ("delivery", delivery),
            ("directory", sender.directory.clone()),
            ("signal", signal),
            ("beforeTransport", before),
        ]);
        let sent = client_call(ctx, "sendCommand", &[request])?;
        then(ctx, &sent, |_, _| Ok(Value::Undefined))
    });
    let optimistic = routed.optimistic(ctx, None, send)?;
    let task_last = task.clone();
    promise::await_value(ctx, task, optimistic, move |ctx, outcome: Outcome| {
        outcome?;
        let unarchive = auto_unarchive(ctx, &routed.route.session)?;
        promise::await_value(ctx, &task_last, unarchive, |_, outcome: Outcome| {
            outcome.map(|_| Flow::Return(Value::Bool(false)))
        })
    })
}

/// The normal prompt path of `routeMessage`.
fn route_prompt(ctx: &mut Ctx<'_>, task: &crate::js::Obj, routed: Rc<Routed>, additional: Value) -> Js<Flow> {
    let sender = routed.clone();
    let parts = additional.clone();
    let send: crate::js::Native = Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
        let message = super::arg(args, 0);
        let route = &sender.route;
        let planned = strict_equals(&route.plan_mode, &Value::Bool(true)) && !plant::on("sui-plan-preface-dropped");
        let preface = if planned { plan_mode_instruction() } else { Value::Undefined };
        let synthetic = if planned { Value::Bool(true) } else { Value::Undefined };
        let delivery = sender.lifecycle(ctx, "delivery")?;
        let signal = sender.lifecycle(ctx, "signal")?;
        let before = sender.assert_transport_fn(ctx)?;
        let request = record(&[
            ("id", route.session.clone()),
            ("providerID", route.provider.clone()),
            ("modelID", route.model.clone()),
            ("text", route.content.clone()),
            ("prefaceText", preface),
            ("prefaceTextSynthetic", synthetic),
            ("agent", sender.agent.clone()),
            ("variant", route.variant.clone()),
            ("planMode", route.plan_mode.clone()),
            ("files", route.files.clone()),
            ("additionalParts", parts.clone()),
            ("messageId", message),
            ("delivery", delivery),
            ("directory", sender.directory.clone()),
            ("signal", signal),
            ("beforeTransport", before),
        ]);
        let sent = client_call(ctx, "sendMessage", &[request])?;
        then(ctx, &sent, |_, _| Ok(Value::Undefined))
    });
    let optimistic = routed.optimistic(ctx, Some(additional), send)?;
    let task_last = task.clone();
    promise::await_value(ctx, task, optimistic, move |ctx, outcome: Outcome| {
        outcome?;
        let unarchive = auto_unarchive(ctx, &routed.route.session)?;
        promise::await_value(ctx, &task_last, unarchive, |_, outcome: Outcome| {
            outcome.map(|_| Flow::Return(Value::Bool(true)))
        })
    })
}

// ---------------------------------------------------------------- sends to an existing session

/// The tail both existing-session sends share: the queued-questions check, the message-sent notice, the starter
/// context and the route (`plan_mode`: the route's plan mode, computed when the route's parameters are).
struct ExistingSend {
    h: H,
    queued: Queued,
    mention: Value,
    additional: Value,
    files: Value,
    lifecycle: Value,
    route_plan: Rc<dyn Fn(&mut Ctx<'_>) -> Js>,
}

/// `if (await queuePromptAfterPendingQuestions(...)) return; notifyMessageSent(...); ...; await routeMessage(...)`.
fn send_existing(ctx: &mut Ctx<'_>, task: &crate::js::Obj, send: ExistingSend) -> Js<Flow> {
    let session = send.queued.session.clone();
    let route = Route {
        session: session.clone(),
        content: send.queued.content.clone(),
        provider: send.queued.provider.clone(),
        model: send.queued.model.clone(),
        agent: send.queued.agent.clone(),
        mention: send.mention.clone(),
        variant: send.queued.variant.clone(),
        plan_mode: Value::Undefined,
        input_mode: send.queued.input_mode.clone(),
        files: send.files.clone(),
        directory: send.queued.directory.clone(),
        additional: Value::Undefined,
        lifecycle: send.lifecycle.clone(),
    };
    let queued = queue_after_questions(ctx, &send.h, send.queued)?;
    let (h, additional, route_plan) = (send.h.clone(), send.additional.clone(), send.route_plan.clone());
    let task_next = task.clone();
    promise::await_value(ctx, task, queued, move |ctx, outcome: Outcome| {
        if truthy(&outcome?) {
            return Ok(Flow::Return(Value::Undefined));
        }
        notify_message_sent(ctx, &session)?;
        ctx.port("markPendingUserSendAnimation", std::slice::from_ref(&session))?;
        let starter = consume_starter(ctx, &h, &session)?;
        let parts = with_starter_context(ctx, &additional, &starter)?;
        let plan = route_plan(ctx)?;
        let parts = route_parts(ctx, &parts)?;
        let routed = route_message(
            ctx,
            &h,
            Route {
                plan_mode: plan,
                additional: parts,
                ..route
            },
        )?;
        promise::await_value(ctx, &task_next, routed, move |ctx, outcome: Outcome| match outcome {
            Ok(consumed) => {
                if !truthy(&consumed) {
                    restore_starter(ctx, &h, &starter)?;
                }
                Ok(Flow::Return(Value::Undefined))
            }
            Err(thrown) if ctx.halted() => Err(thrown),
            Err(thrown) => {
                restore_starter(ctx, &h, &starter)?;
                Err(thrown)
            }
        })
    })
}

/// `sendMessageToSession(sessionId, content, providerID, modelID, agent, attachments, agentMentionName,
/// additionalParts, variant, inputMode, planMode, lifecycleCallbacks)`.
pub(super) fn send_message_to_session(ctx: &mut Ctx<'_>, h: &H, args: &[Value]) -> Js {
    let arg = |index: usize| super::arg(args, index);
    let (session, content, provider, model, agent, attachments) = (arg(0), arg(1), arg(2), arg(3), arg(4), arg(5));
    let (mention, additional, variant, input_mode, plan_mode, lifecycle) = (arg(6), arg(7), arg(8), arg(9), arg(10), arg(11));
    let h = h.clone();
    let made = promise::async_call(ctx, move |ctx, task| {
        let details = record(&[
            ("sessionId", session.clone()),
            ("inputMode", nullish_or(input_mode.clone(), Value::str("normal"))),
        ]);
        debug_mark(ctx, "first-reply-send-start", details)?;
        call_own(ctx, &h, "clearSessionTurnCompletion", std::slice::from_ref(&session))?;
        let trimmed = clean_string(&agent);
        let request = record(&[
            ("providerID", provider.clone()),
            ("modelID", model.clone()),
            ("agent", trimmed),
            ("variant", variant.clone()),
            ("planMode", plan_mode.clone()),
        ]);
        let chosen = ctx.port("resolveSessionSendConfig", &[session.clone(), request])?;
        let provider = nullish_or(ctx.member(&chosen, "providerID", "sendSelection.providerID")?, provider.clone());
        let model = nullish_or(ctx.member(&chosen, "modelID", "sendSelection.modelID")?, model.clone());
        let agent = ctx.member(&chosen, "agent", "sendSelection.agent")?;
        let variant = ctx.member(&chosen, "variant", "sendSelection.variant")?;
        if truthy(&agent) {
            selection(ctx, "saveSessionAgentSelection", &[session.clone(), agent.clone()])?;
            selection(
                ctx,
                "saveAgentModelVariantForSession",
                &[session.clone(), agent.clone(), provider.clone(), model.clone(), variant.clone()],
            )?;
        }
        stamp_viewport(ctx, &session)?;
        let own = opt_member(ctx, &lifecycle, "directory", "lifecycleCallbacks?.directory")?;
        let directory = if own.is_nullish() {
            call_own(ctx, &h, "getDirectoryForSession", std::slice::from_ref(&session))?
        } else {
            own
        };
        let directory = normalize_path(&directory);
        let files = file_parts(ctx, &attachments)?;
        let plan_of = {
            let (chosen, session) = (chosen.clone(), session.clone());
            Rc::new(move |ctx: &mut Ctx<'_>| -> Js {
                let own = ctx.member(&chosen, "planMode", "sendSelection.planMode")?;
                if own.is_nullish() {
                    selection(ctx, "getPlanModeSelection", std::slice::from_ref(&session))
                } else {
                    Ok(own)
                }
            })
        };
        let plan = plan_of(ctx)?;
        let queued = Queued {
            session: session.clone(),
            content: content.clone(),
            provider,
            model,
            agent,
            attachments: attachments.clone(),
            variant,
            plan_mode: plan,
            directory,
            input_mode: input_mode.clone(),
        };
        let send = ExistingSend {
            h: h.clone(),
            queued,
            mention: mention.clone(),
            additional: additional.clone(),
            files,
            lifecycle: lifecycle.clone(),
            route_plan: plan_of,
        };
        send_existing(ctx, task, send)
    })?;
    Ok(Value::Object(made))
}

// ---------------------------------------------------------------- sendMessage

/// `sendMessage(content, providerID, modelID, agent, attachments, agentMentionName, additionalParts, variant,
/// inputMode, planMode)`.
pub(super) fn send_message(ctx: &mut Ctx<'_>, h: &H, args: &[Value]) -> Js {
    let args: Vec<Value> = (0..10).map(|index| super::arg(args, index)).collect();
    let h = h.clone();
    let made = promise::async_call(ctx, move |ctx, task| {
        let state = ui(ctx, &h)?;
        let current = field(&state, "currentSessionId")?;
        let input_mode = args[8].clone();
        let details = record(&[
            ("hasCurrentSession", Value::Bool(truthy(&current))),
            ("inputMode", nullish_or(input_mode, Value::str("normal"))),
        ]);
        debug_mark(ctx, "first-reply-send-start", details)?;
        let state = ui(ctx, &h)?;
        let sid = field(&state, "currentSessionId")?;
        if truthy(&sid) {
            call_own(ctx, &h, "clearSessionTurnCompletion", &[sid])?;
        }
        let state = ui(ctx, &h)?;
        let draft = field(&state, "newSessionDraft")?;
        let trimmed = clean_string(&args[3]);
        if truthy(&opt_member(ctx, &draft, "open", "draft?.open")?) {
            return send_from_draft(ctx, task, &h, args, draft, trimmed);
        }
        send_to_current(ctx, task, &h, args, trimmed)
    })?;
    Ok(Value::Object(made))
}

/// `sendMessage` without an open draft: to the current session, or to a session it creates first.
fn send_to_current(ctx: &mut Ctx<'_>, task: &crate::js::Obj, h: &H, args: Vec<Value>, trimmed: Value) -> Js<Flow> {
    let (content, provider, model) = (args[0].clone(), args[1].clone(), args[2].clone());
    let (attachments, mention, additional, variant, input_mode, plan_mode) = (
        args[4].clone(),
        args[5].clone(),
        args[6].clone(),
        args[7].clone(),
        args[8].clone(),
        args[9].clone(),
    );
    let state = ui(ctx, h)?;
    let target = field(&state, "currentSessionId")?;
    if truthy(&target) && matches!(plan_mode, Value::Undefined) {
        ctx.port("assertSessionPlanSelectionReady", std::slice::from_ref(&target))?;
    }
    let plan = if plan_mode.is_nullish() {
        selection(ctx, "getPlanModeSelection", std::slice::from_ref(&target))?
    } else {
        plan_mode
    };
    let chosen = if truthy(&target) {
        let request = record(&[
            ("providerID", provider.clone()),
            ("modelID", model.clone()),
            ("agent", trimmed),
            ("variant", variant.clone()),
            ("planMode", plan.clone()),
        ]);
        ctx.port("resolveSessionSendConfig", &[target.clone(), request])?
    } else {
        record(&[
            ("providerID", provider.clone()),
            ("modelID", model.clone()),
            ("agent", trimmed),
            ("variant", variant.clone()),
            ("planMode", plan.clone()),
        ])
    };
    let provider = nullish_or(ctx.member(&chosen, "providerID", "existingSelection.providerID")?, provider);
    let model = nullish_or(ctx.member(&chosen, "modelID", "existingSelection.modelID")?, model);
    let agent = ctx.member(&chosen, "agent", "existingSelection.agent")?;
    let variant = ctx.member(&chosen, "variant", "existingSelection.variant")?;
    if !truthy(&provider) || !truthy(&model) {
        return Err(error_of("Cannot send message: provider or model not selected"));
    }
    let directory = if truthy(&target) {
        normalize_path(&call_own(ctx, h, "getDirectoryForSession", std::slice::from_ref(&target))?)
    } else {
        Value::Null
    };
    let (h_created, agent_created, plan_for_created) = (h.clone(), agent.clone(), plan.clone());
    let h = h.clone();
    let task_next = task.clone();
    let rest = move |ctx: &mut Ctx<'_>, target: Value, directory: Value| -> Js<Flow> {
        selection(ctx, "saveSessionModelSelection", &[target.clone(), provider.clone(), model.clone()])?;
        if truthy(&agent) {
            selection(ctx, "saveSessionAgentSelection", &[target.clone(), agent.clone()])?;
            selection(
                ctx,
                "saveAgentModelVariantForSession",
                &[target.clone(), agent.clone(), provider.clone(), model.clone(), variant.clone()],
            )?;
        }
        stamp_viewport(ctx, &target)?;
        let files = file_parts(ctx, &attachments)?;
        let queued = Queued {
            session: target,
            content,
            provider,
            model,
            agent,
            attachments,
            variant,
            plan_mode: plan.clone(),
            directory,
            input_mode,
        };
        let send = ExistingSend {
            h,
            queued,
            mention,
            additional,
            files,
            lifecycle: Value::Undefined,
            route_plan: Rc::new(move |_| Ok(plan.clone())),
        };
        send_existing(ctx, &task_next, send)
    };
    if truthy(&target) {
        return rest(ctx, target, directory);
    }
    let expected = ctx.port("getRetentionNavigationRevision", &[])?;
    let fallback = normalize_path(&client_call(ctx, "getDirectory", &[])?);
    let created = ctx.port("createSessionRecord", &[Value::Undefined, fallback.clone(), Value::Null])?;
    let (h, builder_agent, plan_created) = (h_created, agent_created, plan_for_created);
    promise::await_value(ctx, task, created, move |ctx, outcome: Outcome| {
        let created = outcome?;
        let id = opt_member(ctx, &created, "id", "created?.id")?;
        if !truthy(&id) {
            let failure = ctx.port("consumeLastCreateSessionError", &[])?;
            return Err(if is_error(&failure) { failure } else { error_of("Failed to create session") });
        }
        let own = ctx.member(&created, "directory", "created.directory")?;
        let directory = normalize_path(&nullish_or(own, fallback));
        if is_builder(&builder_agent) {
            selection(ctx, "markBuilderHandoffCleared", std::slice::from_ref(&id))?;
        }
        let navigation = record(&[("expectedNavigationRevision", expected)]);
        call_own(ctx, &h, "setCurrentSession", &[id.clone(), directory.clone(), navigation])?;
        let config = store_state(ctx, "useConfigStore")?;
        let agents = or_else(ctx.member(&config, "agents", "useConfigStore.getState().agents")?, || Ok(array(Vec::new())))?;
        call_own(ctx, &h, "initializeNewDevRyanSession", &[id.clone(), agents])?;
        if truthy(&directory) {
            let stores = ctx.port("getSyncChildStores", &[])?;
            call_member(
                ctx,
                &stores,
                "ensureChild",
                std::slice::from_ref(&directory),
                "getSyncChildStores().ensureChild",
            )?;
        }
        if truthy(&plan_created) {
            selection(ctx, "setSessionPlanMode", &[id.clone(), Value::Bool(true)])?;
        }
        debug_mark(
            ctx,
            "first-reply-session-created",
            record(&[("sessionId", id.clone()), ("directory", directory.clone())]),
        )?;
        rest(ctx, id, directory)
    })
}

/// `agent?.trim().toLowerCase() === "builder"`.
fn is_builder(agent: &Value) -> bool {
    match agent {
        Value::String(raw) => string::to_lower_case(string::trim(raw)) == s("builder").as_ref(),
        _ => false,
    }
}

// ---------------------------------------------------------------- sendMessage from the open draft

/// The draft send's `try { ... } catch (error) { updateFailedCreationAttempt(...); throw error } finally {
/// clearPendingSendAbort(pendingAbortKey, draftAbortController) }`, applied to the completion of the continuation
/// that ends the block.
struct DraftSend {
    h: H,
    controller: Value,
    pending_key: RefCell<Value>,
    attempt: RefCell<Value>,
}

impl DraftSend {
    fn complete(&self, ctx: &mut Ctx<'_>, completion: Js<Flow>) -> Js<Flow> {
        match completion {
            Ok(Flow::Suspended) => Ok(Flow::Suspended),
            Err(thrown) if ctx.halted() => Err(thrown),
            Ok(Flow::Return(value)) => {
                self.finally(ctx)?;
                Ok(Flow::Return(value))
            }
            Err(thrown) => {
                let attempt = self.attempt.borrow().clone();
                let mut failure = thrown;
                if truthy(&attempt)
                    && let Err(again) = ctx.port("updateFailedCreationAttempt", &[attempt, failure.clone()])
                {
                    if ctx.halted() {
                        return Err(again);
                    }
                    failure = again;
                }
                self.finally(ctx)?;
                Err(failure)
            }
        }
    }

    fn finally(&self, ctx: &mut Ctx<'_>) -> Js<()> {
        let key = self.pending_key.borrow().clone();
        call_own(ctx, &self.h, "clearPendingSendAbort", &[key, self.controller.clone()])?;
        Ok(())
    }
}

/// `await value` inside the draft send's `try`: the rest's completion goes through the block's handlers.
fn draft_await(
    ctx: &mut Ctx<'_>,
    task: &crate::js::Obj,
    guard: &Rc<DraftSend>,
    value: Value,
    rest: impl FnOnce(&mut Ctx<'_>, Outcome) -> Js<Flow> + 'static,
) -> Js<Flow> {
    let guard = guard.clone();
    promise::await_value(ctx, task, value, move |ctx, outcome| {
        let completion = rest(ctx, outcome);
        guard.complete(ctx, completion)
    })
}

/// What the draft send has resolved before it creates the session.
struct Prepared {
    h: H,
    args: Vec<Value>,
    draft: Value,
    guard: Rc<DraftSend>,
    abort_key: Value,
    controller: Value,
    controller_signal: Value,
    preparation: Value,
    expected: Value,
    captured: Value,
    duplicates: Value,
    text_at_submit: Value,
    revision: Value,
    plan: Value,
    attachments: Value,
    directory: RefCell<Value>,
    bootstrap: RefCell<Value>,
    bootstrap_wait: RefCell<Value>,
    project: Value,
    agent: Value,
    provider: Value,
    model: Value,
    variant: Value,
    attempt: Value,
    config: Value,
}

/// `sendMessage`'s draft branch.
fn send_from_draft(ctx: &mut Ctx<'_>, task: &crate::js::Obj, h: &H, args: Vec<Value>, draft: Value, trimmed: Value) -> Js<Flow> {
    let expected = ctx.port("getRetentionNavigationRevision", &[])?;
    let state = ui(ctx, h)?;
    let captured = or_else(field(&state, "currentDraftId")?, || {
        let own = ctx.member(&draft, "id", "draft.id")?;
        Ok(nullish_or(own, Value::Null))
    })?;
    let abort_key = if truthy(&captured) {
        concat(&[&s("draft:"), &to_string(&captured)?])
    } else {
        Value::str("draft")
    };
    let controller = call_own(ctx, h, "claimPendingSendAbort", std::slice::from_ref(&abort_key))?;
    if !truthy(&controller) {
        return Ok(Flow::Return(Value::Undefined));
    }
    let guard = Rc::new(DraftSend {
        h: h.clone(),
        controller: controller.clone(),
        pending_key: RefCell::new(abort_key.clone()),
        attempt: RefCell::new(Value::Undefined),
    });
    let completion = prepare_draft_send(ctx, task, h, args, draft, trimmed, &guard, expected, captured, abort_key, controller);
    guard.complete(ctx, completion)
}

/// The draft send's `try` block up to the creation (its synchronous part).
#[allow(clippy::too_many_arguments)]
fn prepare_draft_send(
    ctx: &mut Ctx<'_>,
    task: &crate::js::Obj,
    h: &H,
    args: Vec<Value>,
    draft: Value,
    trimmed: Value,
    guard: &Rc<DraftSend>,
    expected: Value,
    captured: Value,
    abort_key: Value,
    controller: Value,
) -> Js<Flow> {
    let failure = ctx.member(&draft, "targetPreparationError", "draft.targetPreparationError")?;
    if truthy(&failure) {
        call_own(ctx, h, "clearPendingSendAbort", &[abort_key.clone(), controller.clone()])?;
        return Err(new_error(to_string(&failure)?));
    }
    let (content, provider_in, model_in, attachments, variant_in, plan_in) = (
        args[0].clone(),
        args[1].clone(),
        args[2].clone(),
        args[4].clone(),
        args[7].clone(),
        args[9].clone(),
    );
    let state = ui(ctx, h)?;
    let captured_draft = if truthy(&captured) {
        draft_of(ctx, &field(&state, "draftsById")?, &captured)?
    } else {
        Value::Null
    };
    let state = ui(ctx, h)?;
    let duplicates = field(&state, "draftsById")?;
    let text_at_submit = nullish_or(opt_member(ctx, &captured_draft, "text", "capturedDraft?.text")?, content.clone());
    let revision = if truthy(&captured) {
        let key = ctx.port("getDraftComposerTargetKey", std::slice::from_ref(&captured))?;
        ctx.port("getAttachmentMutationRevision", &[key])?
    } else {
        Value::Undefined
    };
    let own_config = opt_member(ctx, &captured_draft, "sendConfig", "capturedDraft?.sendConfig")?;
    let config_source = if own_config.is_nullish() {
        ctx.member(&draft, "sendConfig", "draft.sendConfig")?
    } else {
        own_config
    };
    let draft_config = normalize_draft_send_config(ctx, &config_source)?;
    let config_plan = opt_member(ctx, &draft_config, "planMode", "draftSendConfig?.planMode")?;
    let plan = if matches!(config_plan, Value::Bool(_)) {
        config_plan
    } else if !plan_in.is_nullish() {
        plan_in
    } else {
        let own = ctx.member(&draft, "planMode", "draft.planMode")?;
        if own.is_nullish() {
            selection(ctx, "getPlanModeSelection", &[Value::Null, captured.clone()])?
        } else {
            own
        }
    };
    let submitted_attachments = if attachments.is_nullish() {
        Value::Undefined
    } else {
        let mut copies = Vec::new();
        for attachment in iterate(&attachments, "attachments.map")? {
            let mut props = Props::default();
            spread_into(ctx, &mut props, &attachment, "...attachment")?;
            copies.push(object(props));
        }
        array(copies)
    };
    let directory = directory_for_draft_send(ctx, &draft)?;
    let bootstrap_own = ctx.member(&draft, "bootstrapPendingDirectory", "draft.bootstrapPendingDirectory")?;
    let bootstrap = normalize_path(&nullish_or(bootstrap_own, Value::Null));
    let project = nullish_or(ctx.member(&draft, "selectedProjectId", "draft.selectedProjectId")?, Value::Null);
    let chooser = store_state(ctx, "useSelectionStore")?;
    let agent_selection = if truthy(&captured) {
        call_member(
            ctx,
            &chooser,
            "getDraftAgentSelection",
            std::slice::from_ref(&captured),
            "selectionState.getDraftAgentSelection",
        )?
    } else {
        Value::Null
    };
    let model_selection = if truthy(&captured) {
        call_member(
            ctx,
            &chooser,
            "getDraftModelSelection",
            std::slice::from_ref(&captured),
            "selectionState.getDraftModelSelection",
        )?
    } else {
        Value::Null
    };
    let agent_for_model = nullish_or(agent_selection.clone(), trimmed.clone());
    let agent_model = if truthy(&captured) && truthy(&agent_for_model) {
        call_member(
            ctx,
            &chooser,
            "getDraftAgentModelForSelection",
            &[captured.clone(), agent_for_model.clone()],
            "selectionState.getDraftAgentModelForSelection",
        )?
    } else {
        Value::Null
    };
    let pick = |ctx: &mut Ctx<'_>, key: &str, fallback: &Value| -> Js {
        let from_agent = opt_member(ctx, &agent_model, key, "draftAgentModelSelection?.id")?;
        if !from_agent.is_nullish() {
            return Ok(from_agent);
        }
        let from_model = opt_member(ctx, &model_selection, key, "draftModelSelection?.id")?;
        Ok(nullish_or(from_model, fallback.clone()))
    };
    let variant_provider = pick(ctx, "providerId", &provider_in)?;
    let variant_model = pick(ctx, "modelId", &model_in)?;
    let agent_variant = if truthy(&captured) && truthy(&agent_for_model) && truthy(&variant_provider) && truthy(&variant_model) {
        call_member(
            ctx,
            &chooser,
            "getDraftAgentModelVariantForSelection",
            &[captured.clone(), agent_for_model, variant_provider, variant_model],
            "selectionState.getDraftAgentModelVariantForSelection",
        )?
    } else {
        Value::Undefined
    };
    let config = store_state(ctx, "useConfigStore")?;
    let requested = if truthy(&agent_selection) { Value::Undefined } else { trimmed };
    let read_config = |ctx: &mut Ctx<'_>, key: &str| ctx.member(&config, key, "configState");
    let current_agent = read_config(ctx, "currentAgentName")?;
    let default_agent = read_config(ctx, "settingsDefaultAgent")?;
    let agents = or_else(read_config(ctx, "agents")?, || Ok(array(Vec::new())))?;
    let providers = or_else(read_config(ctx, "providers")?, || Ok(array(Vec::new())))?;
    let current_provider = read_config(ctx, "currentProviderId")?;
    let current_model = read_config(ctx, "currentModelId")?;
    let current_variant = read_config(ctx, "currentVariant")?;
    let selections = read_config(ctx, "agentModelSelections")?;
    let request = record(&[
        ("requestedAgent", requested),
        ("currentAgent", current_agent),
        ("settingsDefaultAgent", default_agent),
        ("agents", agents),
        ("providers", providers),
        ("inputProviderID", provider_in),
        ("inputModelID", model_in),
        ("inputVariant", variant_in),
        ("currentProviderID", current_provider),
        ("currentModelID", current_model),
        ("currentVariant", current_variant),
        ("draftAgentSelection", agent_selection),
        ("draftModelSelection", model_selection),
        ("draftAgentModelSelection", agent_model),
        ("draftAgentModelVariant", agent_variant),
        ("draftSendConfig", draft_config),
        ("agentModelSelections", selections),
    ]);
    let chosen = ctx.port("resolveDraftSendSelection", &[request])?;
    let agent = ctx.member(&chosen, "agent", "draftSelection.agent")?;
    let provider = ctx.member(&chosen, "providerID", "draftSelection.providerID")?;
    let model = ctx.member(&chosen, "modelID", "draftSelection.modelID")?;
    let chosen_variant = ctx.member(&chosen, "variant", "draftSelection.variant")?;
    let providers = or_else(ctx.member(&config, "providers", "configState.providers")?, || Ok(array(Vec::new())))?;
    let normalized = ctx.port(
        "normalizeNewChatSendConfig",
        &[
            record(&[("providerID", provider.clone()), ("modelID", model.clone()), ("variant", chosen_variant)]),
            providers,
        ],
    )?;
    let variant = ctx.member(&normalized, "variant", "normalizeNewChatSendConfig(...).variant")?;
    if !truthy(&provider) || !truthy(&model) {
        return Err(error_of("Cannot send message: provider or model not selected"));
    }
    let snapshot = record(&[
        ("draftId", if truthy(&captured) { captured.clone() } else { abort_key.clone() }),
        ("directory", directory.clone()),
        ("text", content.clone()),
        ("attachments", submitted_attachments.clone()),
        ("providerID", provider.clone()),
        ("modelID", model.clone()),
        ("agent", agent.clone()),
        ("variant", variant.clone()),
        ("planMode", plan.clone()),
    ]);
    let attempt = ctx.port("beginCreationAttempt", &[snapshot])?;
    *guard.attempt.borrow_mut() = attempt.clone();
    let controller_signal = Value::Object(signal_of(ctx, h, &controller)?);
    ctx.port_data("SESSION_CREATION_DEADLINE_MS")?;
    let timeout = Value::Object(signal::signal(false, Value::Undefined));
    let preparation = Value::Object(signal::any(&[controller_signal.clone(), timeout])?);
    let prepared = Rc::new(Prepared {
        h: h.clone(),
        args,
        draft: draft.clone(),
        guard: guard.clone(),
        abort_key,
        controller,
        controller_signal,
        preparation,
        expected,
        captured,
        duplicates,
        text_at_submit,
        revision,
        plan,
        attachments: submitted_attachments,
        directory: RefCell::new(directory),
        bootstrap: RefCell::new(bootstrap),
        bootstrap_wait: RefCell::new(Value::Null),
        project,
        agent,
        provider,
        model,
        variant,
        attempt,
        config,
    });
    let request = ctx.member(&draft, "pendingWorktreeRequestId", "draft.pendingWorktreeRequestId")?;
    if !truthy(&request) {
        return wait_for_bootstrap(ctx, task, prepared);
    }
    let pending = ctx.port("waitForPendingDraftWorktreeRequest", std::slice::from_ref(&request))?;
    let step = Value::Object(wait_for_creation_step(ctx, &pending, &prepared.preparation)?);
    let task_next = task.clone();
    draft_await(ctx, task, guard, step, move |ctx, outcome: Outcome| {
        let directory = outcome?;
        *prepared.directory.borrow_mut() = directory.clone();
        throw_if_aborted(&prepared.controller_signal)?;
        call_own(ctx, &prepared.h, "resolvePendingDraftWorktreeTarget", &[request.clone(), directory.clone()])?;
        let source = if truthy(&prepared.captured) {
            let state = ui(ctx, &prepared.h)?;
            let current = draft_of(ctx, &field(&state, "draftsById")?, &prepared.captured)?;
            opt_member(ctx, &current, "bootstrapPendingDirectory", "draftsById[id]?.bootstrapPendingDirectory")?
        } else {
            ctx.member(&prepared.draft, "bootstrapPendingDirectory", "draft.bootstrapPendingDirectory")?
        };
        let bootstrap = normalize_path(&nullish_or(source, Value::Null));
        *prepared.bootstrap.borrow_mut() = bootstrap.clone();
        if truthy(&directory) && truthy(&bootstrap) {
            let wait = ctx.port("waitForWorktreeBootstrapForSend", std::slice::from_ref(&directory))?;
            if promise::as_promise(&wait).is_some() {
                catch(ctx, &wait, |_, _| Ok(Value::Undefined))?;
            }
            *prepared.bootstrap_wait.borrow_mut() = wait;
        }
        let activation = activate_config_for_directory(ctx, &directory)?;
        let step = Value::Object(wait_for_creation_step(ctx, &activation, &prepared.preparation)?);
        let guard = prepared.guard.clone();
        let task_last = task_next.clone();
        draft_await(ctx, &task_next, &guard, step, move |ctx, outcome: Outcome| {
            outcome?;
            throw_if_aborted(&prepared.controller_signal)?;
            wait_for_bootstrap(ctx, &task_last, prepared)
        })
    })
}

/// `resolveDirectoryForDraftSend(draft)`.
fn directory_for_draft_send(ctx: &mut Ctx<'_>, draft: &Value) -> Js {
    let bootstrap = ctx.member(draft, "bootstrapPendingDirectory", "draft.bootstrapPendingDirectory")?;
    let explicit = if bootstrap.is_nullish() {
        ctx.member(draft, "directoryOverride", "draft.directoryOverride")?
    } else {
        bootstrap
    };
    let explicit = normalize_path(&nullish_or(explicit, Value::Null));
    if truthy(&explicit) {
        return Ok(explicit);
    }
    if truthy(&ctx.member(draft, "pendingWorktreeRequestId", "draft.pendingWorktreeRequestId")?)
        || truthy(&ctx.member(draft, "targetPreparationError", "draft.targetPreparationError")?)
    {
        return Ok(Value::Null);
    }
    let projects_state = store_state(ctx, "useProjectsStore")?;
    let selected_id = ctx.member(draft, "selectedProjectId", "draft.selectedProjectId")?;
    let selected = if truthy(&selected_id) {
        let projects = ctx.member(&projects_state, "projects", "projectsState.projects")?;
        super::session_ui_store::find_by(ctx, &projects, "id", &selected_id, "projects.find")?.unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let active = if selected.is_nullish() {
        call_member(ctx, &projects_state, "getActiveProject", &[], "projectsState.getActiveProject")?
    } else {
        selected
    };
    let path = normalize_path(&nullish_or(opt_member(ctx, &active, "path", "activeProject?.path")?, Value::Null));
    if truthy(&path) {
        return Ok(path);
    }
    let directory_state = store_state(ctx, "useDirectoryStore")?;
    let current = normalize_path(&nullish_or(ctx.member(&directory_state, "currentDirectory", "currentDirectory")?, Value::Null));
    if truthy(&current) {
        return Ok(current);
    }
    Ok(normalize_path(&nullish_or(client_call(ctx, "getDirectory", &[])?, Value::Null)))
}

/// The worktree bootstrap gate (`try { await waitForCreationStep(...) } catch { clearPendingSendAbort(...); throw }`),
/// then the creation.
fn wait_for_bootstrap(ctx: &mut Ctx<'_>, task: &crate::js::Obj, prepared: Rc<Prepared>) -> Js<Flow> {
    let directory = prepared.directory.borrow().clone();
    let bootstrap = prepared.bootstrap.borrow().clone();
    if !truthy(&directory) || !truthy(&bootstrap) {
        return create_from_draft(ctx, task, prepared);
    }
    let started = prepared.bootstrap_wait.borrow().clone();
    let wait = if truthy(&started) {
        started
    } else {
        ctx.port("waitForWorktreeBootstrapForSend", std::slice::from_ref(&directory))?
    };
    let step = Value::Object(wait_for_creation_step(ctx, &wait, &prepared.preparation)?);
    let guard = prepared.guard.clone();
    let task_next = task.clone();
    draft_await(ctx, task, &guard, step, move |ctx, outcome: Outcome| {
        let gate = outcome.and_then(|_| throw_if_aborted(&prepared.controller_signal));
        if let Err(thrown) = gate {
            if ctx.halted() {
                return Err(thrown);
            }
            call_own(
                ctx,
                &prepared.h,
                "clearPendingSendAbort",
                &[prepared.abort_key.clone(), prepared.controller.clone()],
            )?;
            return Err(thrown);
        }
        create_from_draft(ctx, &task_next, prepared)
    })
}

/// `preparationSignal.throwIfAborted()` and the creation of the session record.
fn create_from_draft(ctx: &mut Ctx<'_>, task: &crate::js::Obj, prepared: Rc<Prepared>) -> Js<Flow> {
    if let Some(preparation) = signal::as_signal(&prepared.preparation) {
        signal::throw_if_aborted(&preparation)?;
    }
    let attempt = prepared.attempt.clone();
    let attempt_id = ctx.member(&attempt, "id", "attempt.id")?;
    ctx.port("markCreationTiming", &[attempt_id.clone(), Value::str("target-prepared")])?;
    ctx.port("updateCreationAttempt", &[attempt.clone(), record(&[("phase", Value::str("creating"))])])?;
    ctx.port("markCreationTiming", &[attempt_id.clone(), Value::str("upstream-create")])?;
    let title = ctx.member(&prepared.draft, "title", "draft.title")?;
    let directory = prepared.directory.borrow().clone();
    let parent = nullish_or(ctx.member(&prepared.draft, "parentID", "draft.parentID")?, Value::Null);
    let started = ctx.member(&attempt, "startedAt", "attempt.startedAt")?;
    let deadline = ctx.port_data("SESSION_CREATION_DEADLINE_MS")?;
    let deadline_at = add(&started, &deadline)?;
    let (late_attempt, late_directory) = (attempt.clone(), directory.clone());
    let on_late = hand(
        ctx,
        &prepared.h,
        "onLateSuccess",
        Rc::new(move |ctx: &mut Ctx<'_>, args: &[Value]| {
            let session = super::arg(args, 0);
            let id = ctx.member(&session, "id", "session.id")?;
            let hint = if late_directory.is_nullish() {
                ctx.member(&session, "directory", "session.directory")?
            } else {
                late_directory.clone()
            };
            let patch = record(&[("phase", Value::str("created")), ("sessionId", id), ("directoryHint", hint)]);
            ctx.port("updateCreationAttempt", &[late_attempt.clone(), patch])
        }),
    )?;
    let options = record(&[
        ("signal", prepared.controller_signal.clone()),
        ("attemptId", attempt_id),
        ("deadlineAt", deadline_at),
        ("throwOnError", Value::Bool(true)),
        ("onLateSuccess", on_late),
    ]);
    let creation = ctx.port("createSessionRecord", &[title, directory.clone(), parent, options])?;
    let Some(created_promise) = promise::as_promise(&creation) else {
        return Err(ctx.refuse("createSessionRecord answered no promise".into()));
    };
    let (seen_attempt, seen_directory, seen_signal) = (attempt.clone(), directory, prepared.controller_signal.clone());
    let _ = promise::then(
        ctx.jobs(),
        &created_promise,
        Some(Box::new(move |ctx: &mut Ctx<'_>, session: Value| {
            let aborted = signal::as_signal(&seen_signal).is_some_and(|signal| signal::aborted(&signal));
            if truthy(&session) && aborted {
                let id = ctx.member(&session, "id", "session.id")?;
                let hint = if seen_directory.is_nullish() {
                    ctx.member(&session, "directory", "session.directory")?
                } else {
                    seen_directory
                };
                let patch = record(&[("phase", Value::str("created")), ("sessionId", id), ("directoryHint", hint)]);
                ctx.port("updateCreationAttempt", &[seen_attempt, patch])?;
            }
            Ok(Value::Undefined)
        })),
        Some(Box::new(|_: &mut Ctx<'_>, _: Value| Ok(Value::Undefined))),
    );
    let step = Value::Object(wait_for_creation_step(ctx, &creation, &prepared.controller_signal)?);
    let guard = prepared.guard.clone();
    let task_next = task.clone();
    draft_await(ctx, task, &guard, step, move |ctx, outcome: Outcome| {
        let created = outcome?;
        after_creation(ctx, &task_next, prepared, created)
    })
}

/// The draft send after its session record exists: the abort promotion, the selections, the promotion of the draft and
/// the route.
fn after_creation(ctx: &mut Ctx<'_>, task: &crate::js::Obj, prepared: Rc<Prepared>, created: Value) -> Js<Flow> {
    let h = prepared.h.clone();
    let id = opt_member(ctx, &created, "id", "created?.id")?;
    if !truthy(&id) {
        call_own(ctx, &h, "clearPendingSendAbort", &[prepared.abort_key.clone(), prepared.controller.clone()])?;
        let failure = ctx.port("consumeLastCreateSessionError", &[])?;
        return Err(if is_error(&failure) { failure } else { error_of("Failed to create session") });
    }
    let directory = prepared.directory.borrow().clone();
    let own_directory = ctx.member(&created, "directory", "created.directory")?;
    let created_directory = normalize_path(&nullish_or(nullish_or(directory.clone(), own_directory.clone()), Value::Null));
    let attempt = prepared.attempt.clone();
    let patch = record(&[
        ("phase", Value::str("created")),
        ("sessionId", id.clone()),
        ("directoryHint", nullish_or(created_directory.clone(), Value::Undefined)),
    ]);
    ctx.port("updateCreationAttempt", &[attempt.clone(), patch])?;
    let attempt_id = ctx.member(&attempt, "id", "attempt.id")?;
    ctx.port("markCreationTiming", &[attempt_id.clone(), Value::str("acknowledged"), id.clone()])?;
    if is_builder(&prepared.agent) {
        selection(ctx, "markBuilderHandoffCleared", std::slice::from_ref(&id))?;
    }
    let promoted = call_own(ctx, &h, "promotePendingSendAbort", &[prepared.abort_key.clone(), id.clone()])?;
    let promoted = nullish_or(promoted, prepared.controller.clone());
    *prepared.guard.pending_key.borrow_mut() = id.clone();
    let promoted_signal = Value::Object(signal_of(ctx, &h, &promoted)?);
    if signal::as_signal(&promoted_signal).is_some_and(|signal| signal::aborted(&signal)) {
        let aborting = ctx.port("abortCurrentOperation", std::slice::from_ref(&id))?;
        let (guard, h) = (prepared.guard.clone(), h.clone());
        return draft_await(ctx, task, &guard, aborting, move |ctx, outcome: Outcome| {
            outcome?;
            call_own(ctx, &h, "clearPendingSendAbort", &[id, promoted])?;
            Err(abort_error())
        });
    }
    debug_mark(
        ctx,
        "first-reply-session-created",
        record(&[("sessionId", id.clone()), ("directory", created_directory.clone())]),
    )?;
    persist_draft_target(ctx, &h, prepared.project.clone(), created_directory.clone())?;
    let synthetic = ctx.member(&prepared.draft, "syntheticParts", "draft.syntheticParts")?;
    let background = nullish_or(nullish_or(directory.clone(), own_directory.clone()), Value::Null);
    let activation = activate_config_for_directory(ctx, &background)?;
    catch(ctx, &activation, |_, _| Ok(Value::Undefined))?;
    let captured = prepared.captured.clone();
    if truthy(&captured) {
        let state = ui(ctx, &h)?;
        let current = draft_of(ctx, &field(&state, "draftsById")?, &captured)?;
        let unedited = if !truthy(&current) {
            true
        } else {
            let state = ui(ctx, &h)?;
            let again = draft_of(ctx, &field(&state, "draftsById")?, &captured)?;
            strict_equals(&opt_member(ctx, &again, "text", "draftsById[id]?.text")?, &prepared.text_at_submit)
        };
        if unedited {
            let key = ctx.port("getDraftComposerTargetKey", std::slice::from_ref(&captured))?;
            let revision = ctx.port("getAttachmentMutationRevision", &[key])?;
            if strict_equals(&revision, &prepared.revision) && !plant::on("sui-draft-selection-not-promoted") {
                selection(ctx, "promoteDraftSelectionToSession", &[captured.clone(), id.clone()])?;
            }
        }
    }
    let (provider, model, agent, variant) = (
        prepared.provider.clone(),
        prepared.model.clone(),
        prepared.agent.clone(),
        prepared.variant.clone(),
    );
    selection(ctx, "saveSessionModelSelection", &[id.clone(), provider.clone(), model.clone()])?;
    if truthy(&agent) {
        selection(ctx, "saveSessionAgentSelection", &[id.clone(), agent.clone()])?;
        selection(ctx, "saveAgentModelForSession", &[id.clone(), agent.clone(), provider.clone(), model.clone()])?;
        selection(
            ctx,
            "saveAgentModelVariantForSession",
            &[id.clone(), agent.clone(), provider.clone(), model.clone(), variant.clone()],
        )?;
    }
    if truthy(&prepared.plan) {
        selection(ctx, "setSessionPlanMode", &[id.clone(), Value::Bool(true)])?;
    }
    if truthy(&captured) && !plant::on("sui-draft-plan-mode-kept") {
        selection(ctx, "clearDraftPlanMode", std::slice::from_ref(&captured))?;
    }
    let agents = or_else(ctx.member(&prepared.config, "agents", "configState.agents")?, || Ok(array(Vec::new())))?;
    call_own(ctx, &h, "initializeNewDevRyanSession", &[id.clone(), agents])?;
    let promotion = record(&[
        ("expectedNavigationRevision", prepared.expected.clone()),
        ("draftId", captured.clone()),
        ("sessionId", id.clone()),
        ("directoryHint", created_directory.clone()),
        ("submittedText", prepared.args[0].clone()),
        ("draftTextAtSubmit", prepared.text_at_submit.clone()),
        ("draftAttachmentRevision", prepared.revision.clone()),
        ("duplicateDraftCandidates", prepared.duplicates.clone()),
    ]);
    call_own(ctx, &h, "promoteDraftToSession", &[promotion])?;
    ctx.port("markCreationTiming", &[attempt_id.clone(), Value::str("promoted"), id.clone()])?;
    let folder = ctx.member(&prepared.draft, "targetFolderId", "draft.targetFolderId")?;
    if truthy(&folder) {
        let scope = if truthy(&directory) {
            directory.clone()
        } else if truthy(&own_directory) {
            own_directory.clone()
        } else {
            Value::Null
        };
        if truthy(&scope) {
            let folders = store_state(ctx, "useSessionFoldersStore")?;
            call_member(
                ctx,
                &folders,
                "addSessionToFolder",
                &[scope, folder, id.clone()],
                "useSessionFoldersStore.getState().addSessionToFolder",
            )?;
        }
    }
    let additional = prepared.args[6].clone();
    let synthetic_count = if synthetic.is_nullish() {
        0
    } else {
        iterate(&synthetic, "draftSyntheticParts")?.len()
    };
    let merged = if synthetic_count > 0 {
        let mut items = if truthy(&additional) {
            iterate(&additional, "...additionalParts")?
        } else {
            Vec::new()
        };
        items.extend(iterate(&synthetic, "...draftSyntheticParts")?);
        array(items)
    } else {
        additional
    };
    if truthy(&created_directory) {
        let stores = ctx.port("getSyncChildStores", &[])?;
        call_member(
            ctx,
            &stores,
            "ensureChild",
            std::slice::from_ref(&created_directory),
            "getSyncChildStores().ensureChild",
        )?;
    }
    notify_message_sent(ctx, &id)?;
    ctx.port("markPendingUserSendAnimation", std::slice::from_ref(&id))?;
    let files = file_parts(ctx, &prepared.attachments)?;
    let parts = route_parts(ctx, &merged)?;
    let route = Route {
        session: id.clone(),
        content: prepared.args[0].clone(),
        provider,
        model,
        agent,
        mention: prepared.args[5].clone(),
        variant,
        plan_mode: prepared.plan.clone(),
        input_mode: prepared.args[8].clone(),
        files,
        directory: created_directory,
        additional: parts,
        lifecycle: record(&[("signal", promoted_signal), ("onSessionReady", Value::Undefined)]),
    };
    let routed = route_message(ctx, &h, route)?;
    let guard = prepared.guard.clone();
    draft_await(ctx, task, &guard, routed, move |ctx, outcome: Outcome| {
        let body = outcome.and_then(|_| {
            ctx.port("markCreationTiming", &[attempt_id.clone(), Value::str("prompt-accepted"), id.clone()])?;
            let state = ui(ctx, &h)?;
            let kept = truthy(&captured) && truthy(&draft_of(ctx, &field(&state, "draftsById")?, &captured)?);
            if !kept {
                let draft_id = ctx.member(&attempt, "draftId", "attempt.draftId")?;
                ctx.port("forgetCreationAttempt", &[draft_id, attempt_id.clone()])?;
            }
            Ok(())
        });
        if let Err(thrown) = &body
            && ctx.halted()
        {
            return Err(thrown.clone());
        }
        if !plant::on("sui-routed-abort-kept") {
            call_own(ctx, &h, "clearPendingSendAbort", &[id, promoted])?;
        }
        body.map(|()| Flow::Return(Value::Undefined))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn blank_line_runs_collapse_to_one_newline() {
        assert_eq!(BLANK_LINES.replace(&units("a\n \n\nb\n c"), "\n").to_vec(), units("a\nb\n c"));
    }

    #[test]
    fn long_handoff_text_is_cut_and_marked() {
        let long = vec![u16::from(b'x'); CROSS_RUNTIME_HANDOFF_MAX_TEXT_CHARS + 5];
        let cut = truncate_handoff(long);
        assert!(cut.ends_with(&units("\n[truncated]")));
        assert_eq!(cut.len(), CROSS_RUNTIME_HANDOFF_MAX_TEXT_CHARS + "\n[truncated]".len());
    }

    #[test]
    fn gone_questions_match_case_blind() {
        assert!(ALREADY_GONE.test(&units("Request NOT FOUND")));
        assert!(!ALREADY_GONE.test(&units("server exploded")));
    }

    #[test]
    fn only_a_trimmed_builder_agent_is_the_builder() {
        assert!(is_builder(&Value::str(" Builder ")));
        assert!(!is_builder(&Value::str("builders")));
        assert!(!is_builder(&Value::Undefined));
    }
}
