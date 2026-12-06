//! `packages/ui/src/lib/messages/messageText.ts` (family `message-text`, package C29): the flattened text of an
//! assistant message's text parts. Pure; its one regular expression (`/\n\s*\n+/g`) runs on the engine's regex engine.

use crate::js::regex::Literal;
use crate::js::{Js, Str, Value, error, get, get_opt, iterate, string, truthy, type_of};
use crate::plant;

pub const EXPORTS: &[&str] = &["flattenAssistantTextParts"];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    match export {
        "flattenAssistantTextParts" => Some(flatten(&super::arg(args, 0))),
        _ => None,
    }
}

static BLANK_LINES: Literal = Literal::new(r"\n\s*\n+", "g");

/// `flattenAssistantTextParts(parts)`.
fn flatten(parts: &Value) -> Js {
    let array = match parts {
        Value::Object(object) if object.is_array() => iterate(parts, "parts.filter")?,
        _ => {
            return Err(error(
                "TypeError",
                &format!("client-engine: parts.filter of a {} is not reproduced", type_of(parts)),
            ));
        }
    };
    let mut texts: Vec<Str> = Vec::new();
    for part in array {
        let text_part = get_opt(&part, "type").is_str("text") || plant::on("message-text-any-part");
        if !text_part {
            continue;
        }
        let (first, second) = if plant::on("message-text-content-first") {
            ("content", "text")
        } else {
            ("text", "content")
        };
        let mut text = get(&part, first, "part.text")?;
        if !truthy(&text) {
            text = get(&part, second, "part.content")?;
        }
        if !truthy(&text) {
            text = Value::str("");
        }
        let Value::String(text) = text else {
            return Err(error(
                "TypeError",
                &format!(
                    "client-engine: (part.text || part.content || '').trim of a {} is not reproduced",
                    type_of(&text)
                ),
            ));
        };
        let trimmed: Str = if plant::on("message-text-untrimmed") {
            text
        } else {
            string::trim(&text).into()
        };
        if !trimmed.is_empty() || plant::on("message-text-blank-kept") {
            texts.push(trimmed);
        }
    }
    let separator: Vec<u16> = "\n".encode_utf16().collect();
    let mut combined: Vec<u16> = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        if index > 0 {
            combined.extend_from_slice(&separator);
        }
        combined.extend_from_slice(text);
    }
    if plant::on("message-text-blank-lines-kept") {
        return Ok(Value::String(combined.into()));
    }
    Ok(Value::String(BLANK_LINES.replace(&combined, "\n")))
}
