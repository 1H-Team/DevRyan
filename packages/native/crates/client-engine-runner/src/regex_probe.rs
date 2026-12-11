//! The regex probe (package C10): one pattern on one input through every
//! method of the engine's regular expressions, answered as one JSON line in
//! the shape `scripts/client-conformance/regex-generators.mjs`'s V8 arm
//! writes, so the differential and the tracked vectors
//! (`tests/regex_vectors.rs`) compare the two lines as text.
//!
//! A request: `{ "source", "flags", "input" }`. The answer, in this order:
//! `exec` at each `lastIndex` of `PROBE_LAST_INDEXES` (the match's index and
//! every capture, `null` for one not taken, and `lastIndex` after), `test`,
//! `match`, `matchAll` (from `lastIndex` 1), `replace` with `PROBE_TEMPLATE`, `replace` with a
//! function that writes its arguments, `replaceAll`, `split` with no limit
//! and limits 1 and 2, and `search`. A method that throws answers its error's
//! class (`{ "throws": "TypeError" }`): the message is the engine's (CD2). A
//! pattern outside the subset answers `{ "refused": <reason> }`.

use std::io::{BufRead, Write};
use std::sync::Arc;

use devryan_client_engine::js::regex::{Match, RegExp, Regex, Replacement};
use devryan_client_engine::js::{Str, Value, to_string};

use crate::json::{Json, parse, write};

/// The replacement template the probe uses: every `GetSubstitution` form, a two-digit group that falls back to one
/// digit, `$0`, `$<` without named groups and a final lone `$`.
pub const PROBE_TEMPLATE: &str = "[$&|$1|$2|$`|$'|$$|$10|$01|$00|$0|$<|$]";

/// The `lastIndex` values `exec` is probed at: 0, 1, the middle, the length and one past it (repeats dropped).
pub fn probe_last_indexes(length: usize) -> Vec<usize> {
    let mut out = Vec::new();
    for value in [0, 1, length / 2, length, length + 1] {
        if !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

fn string(units: &[u16]) -> Json {
    Json::String(units.into())
}

fn found(input: &[u16], item: &Match) -> Json {
    let mut captures = vec![string(&input[item.index..item.end])];
    captures.extend(
        item.groups
            .iter()
            .map(|group| group.map_or(Json::Null, |(start, end)| string(&input[start..end]))),
    );
    Json::Array(vec![Json::Number(item.index as f64), Json::Array(captures)])
}

fn found_or_null(input: &[u16], item: Option<&Match>) -> Json {
    item.map_or(Json::Null, |item| found(input, item))
}

fn thrown(error: &Value) -> Json {
    let class = error
        .as_object()
        .and_then(|object| match &object.borrow().kind {
            devryan_client_engine::js::Kind::Error { class, .. } => Some(class.clone()),
            _ => None,
        })
        .map_or_else(|| Json::str("?"), Json::String);
    Json::object(vec![("throws", class)])
}

/// The probe's answer for one request.
pub fn answer(request: &Json) -> Json {
    let (Some(source), Some(flags), Some(input)) = (
        request.get("source").and_then(Json::as_str),
        request.text("flags"),
        request.get("input").and_then(Json::as_str),
    ) else {
        return Json::object(vec![("refused", Json::str("a request needs source, flags and input"))]);
    };
    let regex = match Regex::new(source, &flags) {
        Ok(regex) => Arc::new(regex),
        Err(refused) => return Json::object(vec![("refused", Json::str(&refused.0))]),
    };
    let input: &[u16] = input;
    let fresh = || RegExp::new(regex.clone());
    let mut out: Vec<(&str, Json)> = Vec::new();

    let exec = probe_last_indexes(input.len())
        .into_iter()
        .map(|last_index| {
            let mut pattern = fresh();
            pattern.last_index = last_index;
            let result = pattern.exec(input);
            Json::Array(vec![
                Json::Number(last_index as f64),
                found_or_null(input, result.as_ref()),
                Json::Number(pattern.last_index as f64),
            ])
        })
        .collect();
    out.push(("exec", Json::Array(exec)));

    let mut pattern = fresh();
    let passed = pattern.test(input);
    out.push(("test", Json::Array(vec![Json::Bool(passed), Json::Number(pattern.last_index as f64)])));

    let mut pattern = fresh();
    let matched = if regex.flags.global {
        pattern
            .match_global(input)
            .map_or(Json::Null, |all| Json::Array(all.iter().map(|item| string(item)).collect()))
    } else {
        found_or_null(input, pattern.match_first(input).as_ref())
    };
    out.push(("match", Json::Array(vec![matched, Json::Number(pattern.last_index as f64)])));

    let mut pattern = fresh();
    pattern.last_index = 1;
    out.push((
        "matchAll",
        match pattern.match_all(input) {
            Ok(all) => Json::Array(all.iter().map(|item| found(input, item)).collect()),
            Err(error) => thrown(&error),
        },
    ));

    let template: Vec<u16> = PROBE_TEMPLATE.encode_utf16().collect();
    let mut pattern = fresh();
    out.push((
        "replace",
        match pattern.replace(input, Replacement::Template(&template)) {
            Ok(text) => string(&text),
            Err(error) => thrown(&error),
        },
    ));

    // The replacer writes `<` its arguments joined by `|` `>`, `~` for undefined.
    let mut replacer = |args: &[Value]| -> devryan_client_engine::js::Js {
        let mut text: Vec<u16> = vec![u16::from(b'<')];
        for (index, arg) in args.iter().enumerate() {
            if index > 0 {
                text.push(u16::from(b'|'));
            }
            match arg {
                Value::Undefined => text.push(u16::from(b'~')),
                other => text.extend_from_slice(&to_string(other)?),
            }
        }
        text.push(u16::from(b'>'));
        Ok(Value::String(Str::from(text)))
    };
    let mut pattern = fresh();
    out.push((
        "replaceFunction",
        match pattern.replace(input, Replacement::Function(&mut replacer)) {
            Ok(text) => string(&text),
            Err(error) => thrown(&error),
        },
    ));

    let mut pattern = fresh();
    out.push((
        "replaceAll",
        match pattern.replace_all(input, Replacement::Template(&template)) {
            Ok(text) => string(&text),
            Err(error) => thrown(&error),
        },
    ));

    let pattern = fresh();
    let splits = [None, Some(1), Some(2)]
        .into_iter()
        .map(|limit| {
            Json::Array(
                pattern
                    .split(input, limit)
                    .iter()
                    .map(|piece| piece.as_ref().map_or(Json::Null, |piece| string(piece)))
                    .collect(),
            )
        })
        .collect();
    out.push(("split", Json::Array(splits)));

    let mut pattern = fresh();
    pattern.last_index = 1;
    let index = pattern.search(input);
    out.push(("search", Json::Array(vec![Json::Number(index as f64), Json::Number(pattern.last_index as f64)])));

    Json::object(out)
}

/// Answers each request line of `input` on a line of `output` (`client-engine-runner --regex-probe`).
pub fn serve(input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match parse(line.as_bytes()) {
            Ok(request) => answer(&request),
            Err(error) => Json::object(vec![("refused", Json::str(&format!("not JSON: {error:?}")))]),
        };
        let mut bytes = Vec::new();
        write(&reply, &mut bytes);
        bytes.push(b'\n');
        output.write_all(&bytes)?;
    }
    output.flush()
}
