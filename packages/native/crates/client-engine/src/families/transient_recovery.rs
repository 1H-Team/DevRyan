//! `packages/ui/src/lib/messages/transientRecovery.ts` (family `transient-recovery`, package C14): the plan that
//! recovers a turn after a transient provider failure (`planTransientRecovery`, keyed on the errored assistant message)
//! or on the user's request (`planManualRecovery`, keyed on the anchor user message): continue when an assistant
//! after the anchor already shows content, else resend the anchor's own text and attachments. The caller's
//! `getParts` is an injected port (each call an effect, its answer an input). Inlined: synthetic's
//! `isSyntheticPart`, chatMessageLayout's `hasRenderableAssistantContent`.

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Proto, Value, error, get, get_key, iterate, number, s, strict_equals, string, to_number, truthy, type_of};
use crate::plant;

use super::message_order::{array_items, present_items};
use super::store::record;
use super::synthetic::is_synthetic_part;
use super::{Injected, arg};

pub const EXPORTS: &[&str] = &["planTransientRecovery", "planManualRecovery"];

const fn parts_reader(entry: &'static str) -> Injected {
    Injected {
        entry,
        member: None,
        arg: 0,
        key: Some("getParts"),
        name: "getParts",
        only_function: false,
        collections: false,
    }
}

/// The caller's parts reader is a port (the port map's injected items).
pub const INJECTED: &[Injected] = &[parts_reader("planTransientRecovery"), parts_reader("planManualRecovery")];

const TRANSIENT_CONTINUATION_PROMPT: &str = "Continue where you left off. The previous step failed due to a temporary provider connection error — resume the task without repeating work that already completed.";

pub fn call(ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    Some(match export {
        "planTransientRecovery" => plan_transient(ctx, &arg(args, 0)),
        "planManualRecovery" => plan_manual(ctx, &arg(args, 0)),
        _ => return None,
    })
}

/// chatMessageLayout's `getTextContent(part)`: the first string of `text`, `content`, `value`, else `""`.
fn text_content(part: &Value) -> Js<Vec<u16>> {
    for key in ["text", "content", "value"] {
        if let Value::String(text) = get(part, key, "part")? {
            return Ok(text.to_vec());
        }
    }
    Ok(Vec::new())
}

/// chatMessageLayout's `hasRenderableAssistantContent(parts)`: a part that is no compaction and no empty text part.
fn has_renderable_assistant_content(parts: &Value) -> Js<bool> {
    for part in present_items(parts, "parts.some")? {
        if get(&part, "type", "part.type")?.is_str("compaction") && !plant::on("tr-compaction-renders") {
            continue;
        }
        let empty_text = get(&part, "type", "part.type")?.is_str("text") && string::trim(&text_content(&part)?).is_empty();
        if !empty_text || plant::on("tr-empty-text-renders") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `getParts(messageId)`: the injected port, called as a plain function.
fn get_parts(ctx: &mut Ctx<'_>, get_parts: &Value, message: &Value) -> Js {
    let id = get(message, "id", "message.id")?;
    ctx.call(get_parts, &[id], "getParts")
}

/// `value?.trim() || undefined` for a member that should be a string.
fn trimmed_or_undefined(value: &Value, expression: &str) -> Js {
    match value {
        Value::Undefined | Value::Null => Ok(Value::Undefined),
        Value::String(text) => {
            let trimmed = string::trim(text);
            Ok(if trimmed.is_empty() {
                Value::Undefined
            } else {
                Value::String(trimmed.into())
            })
        }
        other => Err(error(
            "TypeError",
            &format!("client-engine: {expression}.trim is not a function ({})", type_of(other)),
        )),
    }
}

/// `getRestorableText(parts)`: the non-synthetic text parts' `text` (else `content`, else `""`), joined by newlines and
/// trimmed.
fn restorable_text(parts: &Value) -> Js<Vec<u16>> {
    let mut texts: Vec<Vec<u16>> = Vec::new();
    for part in present_items(parts, "parts.filter")? {
        if !get(&part, "type", "part.type")?.is_str("text") || (is_synthetic_part(&part)? && !plant::on("tr-synthetic-text-restored")) {
            continue;
        }
        texts.push(match (get(&part, "text", "record.text")?, get(&part, "content", "record.content")?) {
            (Value::String(text), _) => text.to_vec(),
            (_, Value::String(content)) => content.to_vec(),
            _ => Vec::new(),
        });
    }
    let joined = texts.join(&u16::from(b'\n'));
    Ok(string::trim(&joined).to_vec())
}

/// `typeof value === "string" ? value.trim() : ""`.
fn trimmed_string(value: &Value) -> Vec<u16> {
    match value {
        Value::String(text) => string::trim(text).to_vec(),
        _ => Vec::new(),
    }
}

/// `getRestorableAttachments(parts)`: every non-synthetic file part with a data URL and a MIME type (`for ... of`: a hole
/// is `undefined`).
fn restorable_attachments(parts: &Value) -> Js<Vec<Value>> {
    let mut attachments = Vec::new();
    for part in iterate(parts, "for (const part of parts)")? {
        if !get(&part, "type", "part.type")?.is_str("file") || is_synthetic_part(&part)? {
            continue;
        }
        let filename = match get(&part, "filename", "part.filename")? {
            Value::String(text) if !string::trim(&text).is_empty() => string::trim(&text).to_vec(),
            _ => s("attachment").to_vec(),
        };
        let data_url = trimmed_string(&get(&part, "url", "part.url")?);
        let mime_type = trimmed_string(&get(&part, "mime", "part.mime")?);
        if data_url.is_empty() || (mime_type.is_empty() && !plant::on("tr-mime-unchecked")) {
            continue;
        }
        attachments.push(record(&[
            ("mimeType", Value::String(mime_type.into())),
            ("dataUrl", Value::String(data_url.into())),
            ("filename", Value::String(filename.into())),
        ]));
    }
    Ok(attachments)
}

/// `{ ...basePlan, ...members }`.
fn plan(base: &[(&str, Value)], members: Vec<(&str, Value)>) -> Value {
    let mut props = Props::default();
    for (key, value) in base.iter().cloned().chain(members) {
        props.set(s(key), value);
    }
    Value::Object(Obj::new(Kind::Object(Proto::Object), props))
}

/// The continue plan, or the resend plan of the anchor's own text and attachments (`null` when it has neither).
fn finish(ctx: &mut Ctx<'_>, base: &[(&str, Value)], has_content: bool, reader: &Value, anchor: &Value) -> Js {
    if has_content {
        return Ok(plan(
            base,
            vec![
                ("mode", Value::str("continue")),
                ("content", Value::str(TRANSIENT_CONTINUATION_PROMPT)),
                ("attachments", Value::Object(Obj::array(Vec::new()))),
            ],
        ));
    }
    let anchor_parts = get_parts(ctx, reader, anchor)?;
    let content = restorable_text(&anchor_parts)?;
    let attachments = restorable_attachments(&anchor_parts)?;
    if content.is_empty() && attachments.is_empty() {
        return Ok(Value::Null);
    }
    Ok(plan(
        base,
        vec![
            ("mode", Value::str("resend")),
            ("content", Value::String(content.into())),
            ("attachments", Value::Object(Obj::array(attachments))),
        ],
    ))
}

/// `messages[index]`.
fn at(messages: &Value, index: f64) -> Js {
    get_key(messages, &s(&number::to_string(index)), "messages[index]")
}

/// `planTransientRecovery({ messages, getParts, erroredMessageId })`.
fn plan_transient(ctx: &mut Ctx<'_>, input: &Value) -> Js {
    let messages = get(input, "messages", "{ messages }")?;
    let reader = get(input, "getParts", "{ getParts }")?;
    let errored_id = get(input, "erroredMessageId", "{ erroredMessageId }")?;
    let errored = array_items(&messages, "messages.at")?.last().cloned().unwrap_or(Value::Undefined);
    if !truthy(&errored)
        || (!strict_equals(&get(&errored, "id", "erroredMessage.id")?, &errored_id) && !plant::on("tr-errored-id-unchecked"))
        || !get(&errored, "role", "erroredMessage.role")?.is_str("assistant")
    {
        return Ok(Value::Null);
    }
    let length = to_number(&get(&messages, "length", "messages.length")?);
    let mut anchor_index = -1.0;
    let mut index = length - 2.0;
    while index >= 0.0 {
        let message = at(&messages, index)?;
        if !message.is_nullish() && get(&message, "role", "messages[index]?.role")?.is_str("user") {
            anchor_index = index;
            break;
        }
        index -= 1.0;
    }
    if anchor_index < 0.0 {
        return Ok(if plant::on("tr-missing-anchor-undefined") {
            Value::Undefined
        } else {
            Value::Null
        });
    }
    let anchor = at(&messages, anchor_index)?;
    if !truthy(&anchor) || !get(&anchor, "role", "anchorMessage.role")?.is_str("user") {
        return Ok(Value::Null);
    }
    // messages.slice(anchorIndex + 1).some(...): the present members after the anchor.
    let mut has_content = false;
    if let Value::Object(object) = &messages {
        let after: Vec<Value> = object
            .present_elements_indexed()
            .into_iter()
            .filter(|(at, _)| f64::from(*at) > anchor_index)
            .map(|(_, message)| message)
            .collect();
        for message in after {
            if get(&message, "role", "message.role")?.is_str("assistant") && has_renderable_assistant_content(&get_parts(ctx, &reader, &message)?)? {
                has_content = true;
                break;
            }
        }
    }
    let provider = trimmed_or_undefined(&get(&errored, "providerID", "erroredMessage.providerID")?, "erroredMessage.providerID")?;
    let model = trimmed_or_undefined(&get(&errored, "modelID", "erroredMessage.modelID")?, "erroredMessage.modelID")?;
    let base = [
        ("anchorUserMessageId", get(&anchor, "id", "anchorMessage.id")?),
        ("erroredMessageId", errored_id),
        ("providerID", provider),
        ("modelID", model),
    ];
    finish(ctx, &base, has_content && !plant::on("tr-transient-always-resend"), &reader, &anchor)
}

/// `planManualRecovery({ messages, getParts, anchorUserMessageId })`.
fn plan_manual(ctx: &mut Ctx<'_>, input: &Value) -> Js {
    let messages = get(input, "messages", "{ messages }")?;
    let reader = get(input, "getParts", "{ getParts }")?;
    let anchor_id = get(input, "anchorUserMessageId", "{ anchorUserMessageId }")?;
    let items = array_items(&messages, "messages.findIndex")?;
    let mut anchor_index = None;
    for (at, message) in items.iter().enumerate() {
        if strict_equals(&get(message, "id", "message.id")?, &anchor_id) && get(message, "role", "message.role")?.is_str("user") {
            anchor_index = Some(at);
            break;
        }
    }
    let Some(anchor_index) = anchor_index else {
        return Ok(Value::Null);
    };
    let anchor = items[anchor_index].clone();
    // messages.slice(anchorIndex + 1): the members after the anchor; some and filter skip holes.
    let trailing: Vec<Value> = match &messages {
        Value::Object(object) => object
            .present_elements_indexed()
            .into_iter()
            .filter(|(at, _)| *at as usize > anchor_index)
            .map(|(_, message)| message)
            .collect(),
        _ => Vec::new(),
    };
    for message in &trailing {
        if get(message, "role", "message.role")?.is_str("user") && !plant::on("tr-manual-later-user-ignored") {
            return Ok(Value::Null);
        }
    }
    let mut assistants = Vec::new();
    for message in trailing {
        if get(&message, "role", "message.role")?.is_str("assistant") {
            assistants.push(message);
        }
    }
    let latest = assistants.last().cloned().unwrap_or(Value::Undefined);
    let mut has_content = false;
    for message in &assistants {
        if has_renderable_assistant_content(&get_parts(ctx, &reader, message)?)? {
            has_content = true;
            break;
        }
    }
    let mut base: Vec<(&str, Value)> = vec![("anchorUserMessageId", anchor_id)];
    if truthy(&latest) {
        base.push(("erroredMessageId", get(&latest, "id", "latestAssistant.id")?));
    }
    let model = get(&anchor, "model", "anchorMessage.model")?;
    for (key, expression) in [("providerID", "providerID"), ("modelID", "modelID")] {
        let own = if latest.is_nullish() {
            Value::Undefined
        } else {
            trimmed_or_undefined(&get(&latest, key, "latestAssistant")?, expression)?
        };
        let value = if truthy(&own) || plant::on("tr-manual-anchor-model-ignored") {
            own
        } else if model.is_nullish() {
            Value::Undefined
        } else {
            trimmed_or_undefined(&get(&model, key, "anchorMessage.model")?, expression)?
        };
        base.push((key, value));
    }
    finish(ctx, &base, has_content, &reader, &anchor)
}
