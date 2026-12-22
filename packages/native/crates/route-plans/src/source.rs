//! `validateCanonicalPlanSource` of packages/web/server/lib/plans/canonical-source.js, step for step: the same
//! checks in the same order, each refusal `planError(409, code)` with the JavaScript's code. Records are the
//! projected v1 records (src/projection.rs), receipts what the native runtime answered (any JSON: a receipt
//! that is `null` throws the JavaScript's TypeError), identities compared as `===` and `Map` keys compare them.

use devryan_plans_store::sha256;

use crate::client::Thrown;
use crate::jsv::{self, JsStr, Value, as_str, at, get, is, object, s, strict_eq};
use crate::plant::{self, Plant};

/// What the validation returns: the plan's content and its `sourceIdentity`.
pub struct Validated {
    pub content: JsStr,
    pub source_identity: Value,
    pub current: bool,
}

fn reject(code: &str) -> Thrown {
    Thrown::plan(409, code, None)
}

/// `receipt.key` for a receipt the native runtime answered (`null` and `undefined` throw, as property reads do).
fn field(receipt: &Value, key: &str) -> Result<Value, Thrown> {
    match receipt {
        Value::Undefined | Value::Null => Err(Thrown::error(
            "TypeError",
            &format!(
                "Cannot read properties of {} (reading '{key}')",
                if matches!(receipt, Value::Null) { "null" } else { "undefined" }
            ),
        )),
        other => Ok(get(other, key).clone()),
    }
}

/// `/^pattern$/.test(String(value ?? ''))` with a pattern of one character class and a length range.
fn matches_class(value: &Value, prefix: &str, class: fn(u16) -> bool, lengths: std::ops::RangeInclusive<usize>) -> bool {
    let text = if jsv::is_nullish(value) { JsStr::new() } else { value.to_js_string() };
    let units = text.units();
    let prefix: Vec<u16> = prefix.encode_utf16().collect();
    units.starts_with(&prefix) && lengths.contains(&(units.len() - prefix.len())) && units[prefix.len()..].iter().all(|unit| class(*unit))
}

fn hex_lower(unit: u16) -> bool {
    matches!(unit, 0x30..=0x39 | 0x61..=0x66)
}

fn word_dash(unit: u16) -> bool {
    matches!(unit, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x5f | 0x2d)
}

/// `validAttempt(value)`: exactly `{traceID, spanID}`, each `/^[a-f0-9]{1,128}$/`.
fn valid_attempt(value: &Value) -> bool {
    let Value::Object(fields) = value else { return false };
    fields.len() == 2
        && ["traceID", "spanID"]
            .iter()
            .all(|key| as_str(get(value, key)).is_some() && matches_class(get(value, key), "", hex_lower, 1..=128))
}

const FINISHED: &[&str] = &["stop", "end_turn", "complete", "completed", "tool-calls", "tool_calls"];
const SUCCEEDED: &[&str] = &["stop", "end_turn", "complete", "completed"];

fn finish_in(row: &Value, list: &[&str]) -> bool {
    list.iter().any(|finish| is(at(row, &["info", "finish"]), finish))
}

fn parts(row: &Value) -> &[Value] {
    get(row, "parts").as_array().unwrap_or(&[])
}

/// `settled(row)`.
fn settled(row: &Value) -> bool {
    let completed = at(row, &["info", "time", "completed"]);
    jsv::is_safe_integer(completed)
        && jsv::number(completed).is_some_and(|n| n > 0.0)
        && !parts(row)
            .iter()
            .any(|part| is(get(part, "type"), "tool") && !(is(at(part, &["state", "status"]), "completed") || is(at(part, &["state", "status"]), "error")))
}

/// `successful(row)`.
fn successful(row: &Value) -> bool {
    settled(row)
        && !jsv::truthy(at(row, &["info", "error"]))
        && finish_in(row, SUCCEEDED)
        && !parts(row)
            .iter()
            .any(|part| is(get(part, "type"), "tool") && is(at(part, &["state", "status"]), "error"))
}

/// `text(row)`: the text parts' `text ?? ''`, joined.
fn text(row: &Value) -> JsStr {
    let mut out = JsStr::new();
    for part in parts(row).iter().filter(|part| is(get(part, "type"), "text")) {
        let value = get(part, "text");
        if !jsv::is_nullish(value) {
            out.push_units(value.to_js_string().units());
        }
    }
    out
}

/// The sentinel `/(^|\r?\n)[ \t]*`{0,3}<!--[ \t]*plan[ \t]*-->`{0,3}[ \t]*(?:\r?\n|$)/`: (index, length) of the
/// leftmost match.
pub fn sentinel(content: &[u16]) -> Option<(usize, usize)> {
    let at = |index: usize| content.get(index).copied();
    let blanks = |mut index: usize| {
        while matches!(at(index), Some(0x20 | 0x09)) {
            index += 1;
        }
        index
    };
    let ticks = |mut index: usize| {
        let mut count = 0;
        while count < 3 && at(index) == Some(0x60) {
            index += 1;
            count += 1;
        }
        index
    };
    let literal = |index: usize, text: &str| {
        let units: Vec<u16> = text.encode_utf16().collect();
        content
            .get(index..index + units.len())
            .is_some_and(|slice| slice == units.as_slice())
            .then_some(index + units.len())
    };
    let rest = |index: usize| -> Option<usize> {
        let index = ticks(blanks(index));
        let index = literal(index, "<!--")?;
        let index = literal(blanks(index), "plan")?;
        let index = literal(blanks(index), "-->")?;
        let index = blanks(ticks(index));
        if at(index) == Some(0x0d) && at(index + 1) == Some(0x0a) {
            Some(index + 2)
        } else if at(index) == Some(0x0a) {
            Some(index + 1)
        } else if index == content.len() {
            Some(index)
        } else {
            None
        }
    };
    for start in 0..=content.len() {
        if start == 0
            && let Some(end) = rest(0)
        {
            return Some((0, end));
        }
        let after = if at(start) == Some(0x0d) && at(start + 1) == Some(0x0a) {
            Some(start + 2)
        } else if at(start) == Some(0x0a) {
            Some(start + 1)
        } else {
            None
        };
        if let Some(end) = after.and_then(rest) {
            return Some((start, end - start));
        }
    }
    None
}

/// A stable sort by `compare(a, b) < 0` alone, as V8's sort treats an inconsistent comparator (no panic).
fn stable_sort_by(items: &mut [Value], less: impl Fn(&Value, &Value) -> bool) {
    for index in 1..items.len() {
        let mut at = index;
        while at > 0 && less(&items[at], &items[at - 1]) {
            items.swap(at, at - 1);
            at -= 1;
        }
    }
}

struct Edge {
    id: Value,
    parent: Value,
    previous_step: Value,
}

/// `validateCanonicalPlanSource({ sessionID, sourceMessageID, records, receipts, nativeSequence, allowSelected })`.
pub fn validate(
    session: &JsStr,
    source_id: &JsStr,
    records: &[Value],
    receipts: &Value,
    native_sequence: &[Value],
    allow_selected: bool,
) -> Result<Validated, Thrown> {
    let session_value = Value::String(session.clone());
    let source_value = Value::String(source_id.clone());
    if records.len() > 2000
        || records
            .iter()
            .any(|row| !strict_eq(at(row, &["info", "sessionID"]), &session_value) || get(row, "parts").as_array().is_none())
    {
        return Err(reject("plan_source_unavailable"));
    }
    let id_of = |row: &Value| at(row, &["info", "id"]).clone();
    for (index, row) in records.iter().enumerate() {
        if records[..index].iter().any(|earlier| strict_eq(&id_of(earlier), &id_of(row))) {
            return Err(reject("plan_source_unavailable"));
        }
    }
    // `byID.get(id)`: the index of the record with that id.
    let by_id = |id: &Value| records.iter().position(|row| strict_eq(&id_of(row), id));
    if native_sequence.len() > 2000 {
        return Err(reject("plan_source_unavailable"));
    }
    let mut compactions: Vec<Edge> = Vec::new();
    let mut summary_ids: Vec<JsStr> = Vec::new();
    let mut native_ids: Vec<JsStr> = Vec::new();
    let (mut parent, mut previous_step) = (Value::Undefined, Value::Undefined);
    for (ordinal, row) in native_sequence.iter().enumerate() {
        let id = as_str(get(row, "id"));
        let ordinal_ok = matches!(get(row, "ordinal"), Value::Number(n) if *n == ordinal as f64);
        let Some(id) = id.filter(|id| ordinal_ok && !native_ids.contains(id)) else {
            return Err(reject("plan_source_unavailable"));
        };
        native_ids.push(id.clone());
        let kind = get(row, "type");
        if is(kind, "assistant") {
            previous_step = Value::String(id.clone());
        } else if is(kind, "user") || is(kind, "synthetic") && matches!(get(row, "turnParent"), Value::Bool(true)) || is(kind, "compaction") {
            if is(kind, "compaction") {
                let mut summary = id.clone();
                summary.push_str(":summary");
                summary_ids.push(summary);
                if is(get(row, "reason"), "auto") && is(get(row, "status"), "completed") && jsv::truthy(&parent) {
                    let edge = Edge {
                        id: Value::String(id.clone()),
                        parent: parent.clone(),
                        previous_step: previous_step.clone(),
                    };
                    match compactions.iter_mut().find(|existing| strict_eq(&existing.id, &edge.id)) {
                        Some(existing) => *existing = edge,
                        None => compactions.push(edge),
                    }
                }
            }
            parent = Value::String(id.clone());
            previous_step = Value::Undefined;
        }
    }
    let compaction = |id: &Value| compactions.iter().find(|edge| strict_eq(&edge.id, id));
    let source_index = by_id(&source_value);
    let source = source_index.map(|index| &records[index]);
    let source_parent = source.map_or(Value::Undefined, |row| at(row, &["info", "parentID"]).clone());
    let owned = source.is_some_and(|row| {
        is(at(row, &["turnOwnership", "source"]), "native-sequence") && strict_eq(at(row, &["turnOwnership", "userMessageID"]), &source_parent)
    });
    if !source.is_some_and(|row| is(at(row, &["info", "role"]), "assistant")) || summary_ids.contains(source_id) || !owned {
        return Err(reject("plan_source_mismatch"));
    }
    let (source_index, source) = (source_index.unwrap_or_default(), source.unwrap_or(jsv::undefined()));
    let Value::Array(receipts) = receipts else {
        return Err(Thrown::error("TypeError", "receipts.filter is not a function"));
    };
    let mut proof = Vec::new();
    for receipt in receipts {
        if strict_eq(&field(receipt, "assistantMessageID")?, &source_value) || strict_eq(&field(receipt, "previousStepID")?, &source_value) {
            proof.push(receipt);
        }
    }
    let mut ancestor = source_parent.clone();
    while let Some(edge) = compaction(&ancestor) {
        ancestor = edge.parent.clone();
    }
    let mut ancestor_receipt = None;
    for receipt in receipts {
        if strict_eq(&field(receipt, "userMessageID")?, &ancestor) {
            ancestor_receipt = Some(receipt);
            break;
        }
    }
    let first = |key: &str| proof.first().map(|receipt| get(receipt, key).clone()).filter(|value| !jsv::is_nullish(value));
    let from_ancestor = |key: &str| {
        ancestor_receipt
            .map(|receipt| get(receipt, key).clone())
            .filter(|value| !jsv::is_nullish(value))
    };
    let objective = first("objectiveID")
        .or_else(|| from_ancestor("objectiveID"))
        .unwrap_or_else(|| ancestor.clone());
    let root_user = first("anchorID").or_else(|| from_ancestor("anchorID")).unwrap_or_else(|| objective.clone());
    let root_index = by_id(&root_user);
    let root = root_index.map(|index| &records[index]);
    let native_root_ok = native_sequence.is_empty()
        || native_sequence
            .iter()
            .find(|row| strict_eq(get(row, "id"), &root_user))
            .is_some_and(|row| is(get(row, "type"), "user"));
    let root_ok = root.is_some_and(|root| {
        is(at(root, &["info", "role"]), "user")
            && !parts(root).iter().all(|part| matches!(get(part, "synthetic"), Value::Bool(true)))
            && !parts(root).iter().any(|part| is(get(part, "type"), "compaction"))
    });
    if !root_ok || !native_root_ok {
        return Err(reject("plan_source_mismatch"));
    }
    let (root_index, root) = (root_index.unwrap_or_default(), root.unwrap_or(jsv::undefined()));
    let mut chain: Vec<Value> = Vec::new();
    for receipt in receipts {
        if strict_eq(&field(receipt, "objectiveID")?, &objective) && strict_eq(&field(receipt, "anchorID")?, &root_user) {
            chain.push(receipt.clone());
        }
    }
    stable_sort_by(&mut chain, |a, b| jsv::to_number(get(a, "ordinal")) - jsv::to_number(get(b, "ordinal")) < 0.0);
    if chain.len() > 2 && !plant::on(Plant::ContinuationChainUnbounded) {
        return Err(reject("plan_continuation_invalid"));
    }
    let mut members_users: Vec<Value> = vec![root_user.clone()];
    let mut continued_steps: Vec<Value> = Vec::new();
    let mut used_compactions: Vec<&Edge> = Vec::new();
    let mut previous_user = root_user.clone();
    let mut previous_ordinal = chain.first().map_or(0.0, |first| jsv::to_number(get(first, "ordinal")) - 1.0);
    let mut previous_seq = 0.0;
    let (mut configuration_digest, mut tool_policy) = (Value::Undefined, Value::Undefined);
    let index_of = |index: Option<usize>| index.map_or(-1, |index| index as i64);
    let add_compaction = |edge: &Edge, previous_user: &mut Value, members_users: &mut Vec<Value>, continued_steps: &mut Vec<Value>| -> Result<(), Thrown> {
        let boundary = by_id(&edge.id);
        let previous = if jsv::truthy(&edge.previous_step) { by_id(&edge.previous_step) } else { None };
        let previous_row = previous.map(|index| &records[index]);
        let previous_bad = previous_row.is_some_and(|row| {
            !is(at(row, &["info", "role"]), "assistant")
                || !strict_eq(at(row, &["info", "parentID"]), previous_user)
                || !settled(row)
                || jsv::truthy(at(row, &["info", "error"]))
                || !finish_in(row, FINISHED)
        });
        if !strict_eq(&edge.parent, previous_user)
            || !boundary.is_some_and(|index| is(at(&records[index], &["info", "role"]), "user"))
            || previous_bad
            || jsv::truthy(&edge.previous_step) && previous.is_none()
            || index_of(boundary) <= index_of(by_id(previous_user))
            || previous.is_some() && index_of(previous) >= index_of(boundary)
        {
            return Err(reject("plan_continuation_invalid"));
        }
        if let Some(row) = previous_row {
            let id = id_of(row);
            if !continued_steps.iter().any(|step| strict_eq(step, &id)) {
                continued_steps.push(id);
            }
        }
        *previous_user = edge.id.clone();
        members_users.push(edge.id.clone());
        Ok(())
    };
    for receipt in &chain {
        // advanceTo(receipt.sourceUserMessageID)
        let mut path: Vec<&Edge> = Vec::new();
        let mut current = get(receipt, "sourceUserMessageID").clone();
        while !strict_eq(&current, &previous_user)
            && let Some(edge) = compaction(&current)
        {
            path.insert(0, edge);
            current = edge.parent.clone();
        }
        if !strict_eq(&current, &previous_user) {
            return Err(reject("plan_continuation_invalid"));
        }
        for edge in path {
            add_compaction(edge, &mut previous_user, &mut members_users, &mut continued_steps)?;
            used_compactions.push(edge);
        }
        let previous = by_id(get(receipt, "previousStepID"));
        let user = by_id(get(receipt, "userMessageID"));
        let assistant = by_id(get(receipt, "assistantMessageID"));
        let ordinal = get(receipt, "ordinal");
        let ordinal_n = jsv::to_number(ordinal);
        let event_seq = get(receipt, "eventSeq");
        let event_id = get(receipt, "eventID");
        let event_ok = matches_class(event_id, "evt_", word_dash, 1..=512);
        if event_ok && as_str(event_id).is_none() {
            return Err(Thrown::error("TypeError", "receipt.eventID.replace is not a function"));
        }
        let event_message = as_str(event_id).map(|id| {
            let mut out = JsStr::from("msg_");
            out.push_units(&id.units()[4.min(id.len())..]);
            Value::String(out)
        });
        let digests_ok = ["permitSha256", "configurationDigest", "toolPolicySha256", "syntheticFingerprint"]
            .iter()
            .all(|key| matches_class(get(receipt, key), "", hex_lower, 64..=64));
        let previous_row = previous.map(|index| &records[index]);
        let user_row = user.map(|index| &records[index]);
        let assistant_row = assistant.map(|index| &records[index]);
        let previous_ok = previous_row.is_some_and(|row| {
            is(at(row, &["info", "role"]), "assistant")
                && strict_eq(at(row, &["info", "parentID"]), &previous_user)
                && settled(row)
                && jsv::truthy(at(row, &["info", "error"]))
        });
        let user_ok = user_row.is_some_and(|row| {
            is(at(row, &["info", "role"]), "user")
                && !parts(row).is_empty()
                && !parts(row)
                    .iter()
                    .any(|part| !is(get(part, "type"), "text") || !matches!(get(part, "synthetic"), Value::Bool(true)) || as_str(get(part, "text")).is_none())
                && strict_eq(&s(&sha256::hex(&sha256::digest(&text(row).to_utf8()))), get(receipt, "syntheticFingerprint"))
        });
        let user_message = get(receipt, "userMessageID");
        let assistant_ok = assistant_row.is_some_and(|row| {
            is(at(row, &["info", "role"]), "assistant")
                && strict_eq(at(row, &["info", "parentID"]), user_message)
                && is(at(row, &["turnOwnership", "source"]), "native-sequence")
                && strict_eq(at(row, &["turnOwnership", "userMessageID"]), user_message)
        });
        let bad = !strict_eq(get(receipt, "anchorID"), &root_user)
            || !jsv::is_safe_integer(ordinal)
            || ordinal_n < 1.0
            || ordinal_n > 2.0
            || !strict_eq(get(receipt, "sourceUserMessageID"), &previous_user)
            || ordinal_n != previous_ordinal + 1.0
            || !jsv::is_safe_integer(event_seq)
            || jsv::to_number(event_seq) <= previous_seq
            || !event_ok
            || !event_message.is_some_and(|message| strict_eq(user_message, &message))
            || !valid_attempt(get(receipt, "successorAttempt"))
            || !digests_ok
            || jsv::truthy(&configuration_digest) && !strict_eq(&configuration_digest, get(receipt, "configurationDigest"))
            || jsv::truthy(&tool_policy) && !strict_eq(&tool_policy, get(receipt, "toolPolicySha256"))
            || !previous_ok
            || !user_ok
            || !assistant_ok
            || index_of(previous) >= index_of(user)
            || index_of(user) >= index_of(assistant);
        if bad {
            return Err(reject("plan_continuation_invalid"));
        }
        configuration_digest = get(receipt, "configurationDigest").clone();
        tool_policy = get(receipt, "toolPolicySha256").clone();
        previous_ordinal = ordinal_n;
        previous_seq = jsv::to_number(event_seq);
        previous_user = user_message.clone();
        members_users.push(previous_user.clone());
        let step = get(receipt, "previousStepID").clone();
        if !continued_steps.iter().any(|existing| strict_eq(existing, &step)) {
            continued_steps.push(step);
        }
    }
    while let Some(edge) = compactions.iter().find(|edge| strict_eq(&edge.parent, &previous_user)) {
        add_compaction(edge, &mut previous_user, &mut members_users, &mut continued_steps)?;
        used_compactions.push(edge);
    }
    let member_user = |id: &Value| members_users.iter().any(|member| strict_eq(member, id));
    if !member_user(&source_parent) {
        return Err(reject("plan_source_mismatch"));
    }
    let native_context: Vec<Value> = native_sequence
        .iter()
        .filter(|row| is(get(row, "type"), "skill") || is(get(row, "type"), "synthetic") && matches!(get(row, "turnParent"), Value::Bool(false)))
        .map(|row| get(row, "id").clone())
        .collect();
    let tail_index = records.iter().enumerate().position(|(index, row)| {
        index > root_index && is(at(row, &["info", "role"]), "user") && !native_context.iter().any(|id| strict_eq(id, &id_of(row))) && !member_user(&id_of(row))
    });
    let end = tail_index.unwrap_or(records.len());
    let members: Vec<usize> = (root_index..end.max(root_index))
        .filter(|index| {
            is(at(&records[*index], &["info", "role"]), "assistant") && !as_str(&id_of(&records[*index])).is_some_and(|id| summary_ids.contains(id))
        })
        .collect();
    if !allow_selected && tail_index.is_some() && !plant::on(Plant::StaleSourceAllowed) {
        return Err(reject("plan_source_stale"));
    }
    let incomplete = members.is_empty()
        || !members.contains(&source_index)
        || members.iter().any(|index| {
            let row = &records[*index];
            !member_user(at(row, &["info", "parentID"]))
                || !is(at(row, &["turnOwnership", "source"]), "native-sequence")
                || !strict_eq(at(row, &["turnOwnership", "userMessageID"]), at(row, &["info", "parentID"]))
                || !settled(row)
                || !continued_steps.iter().any(|step| strict_eq(step, &id_of(row)))
                    && (!settled(row) || jsv::truthy(at(row, &["info", "error"])) || !finish_in(row, FINISHED))
        });
    if incomplete {
        return Err(reject("plan_source_incomplete"));
    }
    let tail = *members.last().unwrap_or(&source_index);
    if !successful(&records[tail]) {
        return Err(reject("plan_source_incomplete"));
    }
    let continued = !chain.is_empty() || !used_compactions.is_empty();
    let stale = if let Some(last_receipt) = chain.last() {
        let receipt_user = index_of(by_id(get(last_receipt, "userMessageID")));
        let receipt_after = used_compactions.last().is_none_or(|last| receipt_user > index_of(by_id(&last.id)));
        receipt_after && !strict_eq(get(last_receipt, "assistantMessageID"), &id_of(&records[tail]))
    } else {
        false
    };
    if !continued && source_index != tail || stale {
        return Err(reject("plan_source_stale"));
    }
    let mut content_members: Vec<usize> = if continued {
        let mut list: Vec<usize> = continued_steps.iter().filter_map(by_id).collect();
        list.push(tail);
        let mut unique: Vec<usize> = Vec::new();
        for index in list {
            if !unique.contains(&index) {
                unique.push(index);
            }
        }
        unique
    } else {
        vec![source_index]
    };
    content_members.sort_unstable();
    if !content_members.contains(&source_index) {
        return Err(reject("plan_source_mismatch"));
    }
    let mut content = JsStr::new();
    for index in &content_members {
        content.push_units(text(&records[*index]).units());
    }
    match sentinel(content.units()) {
        Some((index, length)) if !plant::on(Plant::SentinelIgnored) => content = JsStr::from_units(content.units()[index + length..].to_vec()),
        _ => {
            let metadata = at(root, &["info", "metadata"]);
            if !matches!(get(metadata, "devryanPlanMode"), Value::Bool(true)) && !matches!(get(metadata, "openchamberPlanMode"), Value::Bool(true)) {
                return Err(reject("plan_source_not_plan"));
            }
        }
    }
    if jsv::is_blank(&content) {
        return Err(reject("plan_source_empty"));
    }
    let current = tail_index.is_none();
    let source_identity = object(vec![
        ("sessionID", session_value),
        ("sourceMessageID", source_value),
        ("rootUserMessageID", root_user),
        ("memberUserMessageIDs", Value::Array(members_users)),
        (
            "memberAssistantMessageIDs",
            Value::Array(members.iter().map(|index| id_of(&records[*index])).collect()),
        ),
        ("currentSourceMessageID", id_of(&records[tail])),
        ("successful", Value::Bool(true)),
        ("settled", Value::Bool(true)),
        ("current", Value::Bool(current)),
    ]);
    let _ = source;
    Ok(Validated {
        content,
        source_identity,
        current,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn sentinels() {
        assert_eq!(sentinel(&units("<!-- plan -->\n# Plan")), Some((0, 14)));
        assert_eq!(sentinel(&units("intro\r\n  ```<!--plan-->```  \r\nbody")), Some((5, 25)));
        assert_eq!(sentinel(&units("x<!-- plan -->\n")), None);
        assert_eq!(sentinel(&units("a\n<!-- plan -->")), Some((1, 14)));
        assert_eq!(sentinel(&units("````<!-- plan -->\n")), None);
    }
}
