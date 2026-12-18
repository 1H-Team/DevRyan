//! `packages/ui/src/sync/question-orphan.ts` (family `question-orphan`, package C12): question requests whose turn
//! stopped (orphaned), the live pending count, the server's orphan refusal, and orphan answers as a prompt.

use crate::js::{Js, Obj, Str, Value, get, get_key, get_opt, iterate, s, strict_equals, string, truthy, type_of};
use crate::plant;

use super::message_order::present_items;
use super::projection::{find, trim_text};
use super::turn_state::at;

pub const EXPORTS: &[&str] = &[
    "isQuestionOrphaned",
    "isPendingQuestionOrphaned",
    "countLivePendingQuestions",
    "isQuestionOrphanedError",
    "formatOrphanedQuestionAnswers",
];

pub fn call(_ctx: &mut crate::ctx::Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    let arg = |index| super::arg(args, index);
    Some(match export {
        "isQuestionOrphaned" => is_question_orphaned(&arg(0), &Evidence::Object(arg(1))).map(Value::Bool),
        "isPendingQuestionOrphaned" => is_pending_question_orphaned(&arg(0), &arg(1)).map(Value::Bool),
        "countLivePendingQuestions" => count_live_pending_questions(&arg(0), &arg(1)),
        "isQuestionOrphanedError" => Ok(Value::Bool(is_question_orphaned_error(&arg(0)))),
        "formatOrphanedQuestionAnswers" => format_orphaned_question_answers(&arg(0)),
        _ => return None,
    })
}

/// The evidence: the caller's object (its members read when reached) or the one `isPendingQuestionOrphaned` built.
enum Evidence {
    Object(Value),
    Built { parts: Value, messages: Value },
}

impl Evidence {
    fn read(&self, key: &str) -> Js {
        match self {
            Evidence::Object(object) => get(object, key, "evidence"),
            Evidence::Built { parts, messages } => Ok(if key == "parts" { parts.clone() } else { messages.clone() }),
        }
    }
}

/// `isSettledToolStatus(status)`.
fn is_settled_tool_status(status: &Value) -> bool {
    let Value::String(text) = status else { return false };
    let is = |literal: &str| text.iter().copied().eq(literal.encode_utf16());
    (!text.is_empty() || plant::on("question-orphan-empty-status-settled"))
        && !is("pending")
        && (!is("running") || plant::on("question-orphan-running-settled"))
}

/// `isQuestionOrphaned(request, evidence)`.
fn is_question_orphaned(request: &Value, evidence: &Evidence) -> Js<bool> {
    let tool = get(request, "tool", "request.tool")?;
    if !truthy(&get_opt(&tool, "messageID")) || (!truthy(&get(&tool, "callID", "tool.callID")?) && !plant::on("question-orphan-call-id-unchecked")) {
        return Ok(false);
    }
    let parts = evidence.read("parts")?;
    let tool_part = if parts.is_nullish() {
        Value::Undefined
    } else {
        find(&parts, "evidence.parts.find", &mut |part| {
            Ok(get(part, "type", "part.type")?.is_str("tool") && strict_equals(&get(part, "callID", "part.callID")?, &get(&tool, "callID", "tool.callID")?))
        })?
    };
    if truthy(&tool_part) && get(&tool_part, "type", "toolPart.type")?.is_str("tool") && !plant::on("question-orphan-tool-part-ignored") {
        let status = get_opt(&get(&tool_part, "state", "toolPart.state")?, "status");
        return Ok(is_settled_tool_status(&status) != plant::on("question-orphan-settled-inverted"));
    }
    let messages = evidence.read("messages")?;
    let message = if messages.is_nullish() {
        Value::Undefined
    } else {
        find(&messages, "evidence.messages.find", &mut |entry| {
            Ok(strict_equals(&get(entry, "id", "entry.id")?, &get(&tool, "messageID", "tool.messageID")?))
        })?
    };
    if !truthy(&message) || (!get(&message, "role", "message.role")?.is_str("assistant") && !plant::on("question-orphan-any-role")) {
        return Ok(false);
    }
    let aborted = get_opt(&get(&message, "error", "message.error")?, "name").is_str("MessageAbortedError") || plant::on("question-orphan-any-error");
    if !aborted {
        return Ok(false);
    }
    Ok(matches!(get_opt(&get(&message, "time", "message.time")?, "completed"), Value::Number(_)) || plant::on("question-orphan-incomplete-counts"))
}

/// `isPendingQuestionOrphaned(state, request)`: the evidence object is built first (both members read), then judged.
fn is_pending_question_orphaned(state: &Value, request: &Value) -> Js<bool> {
    let tool = get(request, "tool", "request.tool")?;
    let parts = if truthy(&tool) && !plant::on("question-orphan-pending-parts-dropped") {
        let message_id = get(&get(request, "tool", "request.tool")?, "messageID", "request.tool.messageID")?;
        at(state, "part", &message_id, "state.part[request.tool.messageID]")?
    } else {
        Value::Undefined
    };
    let messages = at(
        state,
        "message",
        &get(request, "sessionID", "request.sessionID")?,
        "state.message[request.sessionID]",
    )?;
    is_question_orphaned(request, &Evidence::Built { parts, messages })
}

/// `countLivePendingQuestions(state, sessionId)`.
fn count_live_pending_questions(state: &Value, session_id: &Value) -> Js {
    let questions = at(state, "question", session_id, "state.question[sessionId]")?;
    if !truthy(&questions) || strict_equals(&get(&questions, "length", "questions.length")?, &Value::Number(0.0)) {
        return Ok(Value::Number(0.0));
    }
    let mut count = 0.0;
    for question in iterate(&questions, "questions")? {
        if !is_pending_question_orphaned(state, &question)? || plant::on("question-orphan-count-all") {
            count += 1.0;
        }
    }
    Ok(Value::Number(count))
}

/// `isQuestionOrphanedError(error)`.
fn is_question_orphaned_error(error: &Value) -> bool {
    type_of(error) == "object"
        && !matches!(error, Value::Null)
        && (get_opt(error, "code").is_str("question_orphaned") != plant::on("question-orphan-error-inverted"))
}

/// `texts.join(separator)` over strings.
fn join_texts(texts: &[Str], separator: &str) -> Str {
    let separator = s(separator);
    let mut out: Vec<u16> = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        if index > 0 {
            out.extend_from_slice(&separator);
        }
        out.extend_from_slice(text);
    }
    out.into()
}

/// `formatOrphanedQuestionAnswers(entries)`.
fn format_orphaned_question_answers(entries: &Value) -> Js {
    let mut lines: Vec<Str> = Vec::new();
    for entry in iterate(entries, "entries")? {
        let request = get(&entry, "request", "{ request, answers }")?;
        let answers = get(&entry, "answers", "{ request, answers }")?;
        let questions = get(&request, "questions", "request.questions")?;
        present_items(&questions, "request.questions.forEach")?;
        let Value::Object(list) = &questions else {
            unreachable!("present_items checked the array")
        };
        for (index, item) in list.present_elements_indexed() {
            let trimmed = trim_text(&get(&item, "question", "entry.question")?, "entry.question")?;
            let question: Str = if !trimmed.is_empty() && !plant::on("question-orphan-question-ignored") {
                trimmed
            } else {
                let header = get(&item, "header", "entry.header")?;
                let header = if header.is_nullish() {
                    None
                } else {
                    Some(trim_text(&header, "entry.header")?)
                };
                match header {
                    Some(header) if !header.is_empty() => header,
                    _ => s(&format!(
                        "Question {}",
                        lines.len() + usize::from(!plant::on("question-orphan-number-from-zero"))
                    )),
                }
            };
            let given = get_key(&answers, &s(&index.to_string()), "answers[index]")?;
            let given = if given.is_nullish() { Value::Object(Obj::array(Vec::new())) } else { given };
            let mut answer: Vec<Str> = Vec::new();
            for value in present_items(&given, "(answers[index] ?? []).map")? {
                let text = trim_text(&value, "value")?;
                if !text.is_empty() || plant::on("question-orphan-blank-answer-kept") {
                    answer.push(text);
                }
            }
            let shown = if answer.is_empty() {
                s("(no answer)")
            } else {
                join_texts(&answer, if plant::on("question-orphan-answers-joined-tight") { "," } else { ", " })
            };
            lines.push(string::concat(&[&s("- "), &question, &s("\n  Answer: "), &shown]));
        }
    }
    let mut all: Vec<Str> = vec![s("My answers to the question you asked before the previous turn stopped:")];
    all.extend(lines);
    if !plant::on("question-orphan-footer-dropped") {
        all.push(s("Continue the task using these answers."));
    }
    Ok(Value::String(join_texts(&all, "\n")))
}
