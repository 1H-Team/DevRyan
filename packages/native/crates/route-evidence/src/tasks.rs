//! project-config.js `normalizeTaskForStorage(task, { now, createId, existingTask: null, allowCreate: true })`, as
//! `readProjectConfigFromDisk` applies it to every stored scheduled task (a task that throws is left out): the PUT
//! writes the tasks back normalized. The id falls back to `crypto.randomUUID()`; `state.createdAt` and
//! `state.updatedAt` take the time.
//!
//! The schedule's time zone falls back to luxon's `DateTime.local().zoneName` (the process's zone: `TZ` when it is
//! a zone, else UTC); a cron expression is checked by src/cron.rs, a `once` date by the luxon round trip (a real
//! proleptic Gregorian date, years 0000 to 9999).

use devryan_js_layer::js::{JsObject, JsStr, Value};
use devryan_route_plans::jsv::get;
use devryan_route_pwa_static::jsx;

use crate::plant::{self, Plant};

const MAX_TASK_NAME_LENGTH: usize = 80;
const MAX_TASK_PROMPT_LENGTH: usize = 20_000;
const MAX_CRON_LENGTH: usize = 200;
const MAX_LAST_ERROR_LENGTH: usize = 2_000;

/// A normalization that throws (its message is never answered: the task is left out).
pub struct Refused;

type Normal<T> = Result<T, Refused>;

/// `value && typeof value === 'object'`.
fn is_object(value: &Value) -> bool {
    jsx::is_object(value)
}

/// `asNonEmptyString(value)`.
fn non_empty(value: &Value) -> Option<JsStr> {
    match value {
        Value::String(text) => {
            let trimmed = devryan_config_text::js::trim(text.units());
            (!trimmed.is_empty()).then(|| JsStr::from_units(trimmed.to_vec()))
        }
        _ => None,
    }
}

/// `clampLength(value, maxLength)` of a string.
fn clamp(text: JsStr, max: usize) -> JsStr {
    if text.units().len() > max {
        JsStr::from_units(text.units()[..max].to_vec())
    } else {
        text
    }
}

fn digits(units: &[u16]) -> Option<u32> {
    units.iter().try_fold(0u32, |acc, unit| {
        let digit = unit.checked_sub(u16::from(b'0')).filter(|digit| *digit <= 9)?;
        Some(acc * 10 + u32::from(digit))
    })
}

/// `normalizeTimeValue(value)`: `^([01]\d|2[0-3]):([0-5]\d)$` once trimmed.
fn time_value(value: &Value) -> Option<JsStr> {
    let time = non_empty(value)?;
    let units = time.units();
    if units.len() != 5 || units[2] != u16::from(b':') {
        return None;
    }
    let hours = digits(&units[..2])?;
    let minutes = digits(&units[3..])?;
    let hour_limit = if plant::on(Plant::HourTwentyFour) { 24 } else { 23 };
    (hours <= hour_limit && minutes <= 59).then_some(time)
}

/// `normalizeDateValue(value)`: `^\d{4}-\d{2}-\d{2}$` once trimmed, and a real date (luxon's round trip).
pub fn date_value(value: &Value) -> Option<JsStr> {
    let date = non_empty(value)?;
    let units = date.units();
    if units.len() != 10 || units[4] != u16::from(b'-') || units[7] != u16::from(b'-') {
        return None;
    }
    let year = digits(&units[..4])?;
    let month = digits(&units[5..7])?;
    let day = digits(&units[8..])?;
    let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0 && !plant::on(Plant::LeapCenturiesRefused));
    let length = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    (1..=length).contains(&day).then_some(date)
}

/// `normalizeWeekdays(value)`.
fn weekdays(value: &Value) -> Option<Vec<f64>> {
    let Value::Array(items) = value else {
        return None;
    };
    let mut unique: Vec<f64> = Vec::new();
    for entry in items {
        let Value::Number(day) = entry else {
            return None;
        };
        if !day.is_finite() || day.trunc() != *day || *day < 0.0 || *day > 6.0 {
            return None;
        }
        // A Set: -0 is +0.
        let day = *day + 0.0;
        if !unique.contains(&day) {
            unique.push(day);
        }
    }
    if unique.is_empty() {
        return None;
    }
    unique.sort_by(f64::total_cmp);
    Some(unique)
}

/// `resolveScheduleTimes(value, undefined)`.
fn schedule_times(value: &Value) -> Normal<Option<Vec<JsStr>>> {
    let mut times: Vec<JsStr> = Vec::new();
    if let Value::Array(items) = get(value, "times") {
        for item in items {
            times.push(time_value(item).ok_or(Refused)?);
        }
    }
    if let Some(time) = time_value(get(value, "time")) {
        times.push(time);
    }
    let mut unique: Vec<JsStr> = Vec::new();
    for time in times {
        if !unique.contains(&time) {
            unique.push(time);
        }
    }
    // localeCompare on `HH:mm` texts: their code-unit order.
    unique.sort_by(|left, right| left.units().cmp(right.units()));
    Ok((!unique.is_empty()).then_some(unique))
}

/// `resolveDefaultTimezone()`: luxon's local zone name (the process's `TZ` when V8 takes it, else UTC).
pub fn default_zone() -> JsStr {
    match std::env::var("TZ") {
        Ok(zone) if !zone.is_empty() && crate::zones::valid(&zone.encode_utf16().collect::<Vec<u16>>()) => JsStr::from(zone.as_str()),
        _ => JsStr::from("UTC"),
    }
}

fn strings(list: Vec<JsStr>) -> Value {
    Value::Array(list.into_iter().map(Value::String).collect())
}

/// `normalizeSchedule(value, undefined)`.
fn schedule(value: &Value, now_ms: f64) -> Normal<Value> {
    if !is_object(value) {
        return Err(Refused);
    }
    let kind = non_empty(get(value, "kind")).ok_or(Refused)?;
    let kind_text = String::from_utf16_lossy(kind.units());
    if !matches!(kind_text.as_str(), "daily" | "weekly" | "once" | "cron") {
        return Err(Refused);
    }
    let timezone = match non_empty(get(value, "timezone")) {
        None => default_zone(),
        Some(zone) if crate::zones::valid(zone.units()) => zone,
        Some(_) => return Err(Refused),
    };
    let mut out = JsObject::new();
    out.set("kind", Value::String(kind));
    match kind_text.as_str() {
        "daily" => {
            out.set("times", strings(schedule_times(value)?.ok_or(Refused)?));
        }
        "weekly" => {
            out.set("times", strings(schedule_times(value)?.ok_or(Refused)?));
            let days = weekdays(get(value, "weekdays")).ok_or(Refused)?;
            out.set("weekdays", Value::Array(days.into_iter().map(Value::Number).collect()));
        }
        "once" => {
            out.set("date", Value::String(date_value(get(value, "date")).ok_or(Refused)?));
            out.set("time", Value::String(time_value(get(value, "time")).ok_or(Refused)?));
        }
        _ => {
            let cron = clamp(non_empty(get(value, "cron")).unwrap_or_default(), MAX_CRON_LENGTH);
            if cron.is_empty() {
                return Err(Refused);
            }
            let checked = plant::on(Plant::CronUnchecked)
                || crate::cron::valid_at(&String::from_utf16_lossy(cron.units()), &String::from_utf16_lossy(timezone.units()), now_ms);
            if !checked {
                return Err(Refused);
            }
            out.set("cron", Value::String(cron));
        }
    }
    out.set("timezone", Value::String(timezone));
    Ok(Value::Object(out))
}

/// `normalizeExecution(value)`.
fn execution(value: &Value) -> Normal<Value> {
    if !is_object(value) {
        return Err(Refused);
    }
    let prompt = clamp(non_empty(get(value, "prompt")).unwrap_or_default(), MAX_TASK_PROMPT_LENGTH);
    let provider = non_empty(get(value, "providerID"));
    let model = non_empty(get(value, "modelID"));
    let variant = non_empty(get(value, "variant"));
    let agent = non_empty(get(value, "agent"));
    if prompt.is_empty() {
        return Err(Refused);
    }
    let (Some(provider), Some(model)) = (provider, model) else {
        return Err(Refused);
    };
    let mut out = JsObject::new();
    out.set("prompt", Value::String(prompt));
    out.set("providerID", Value::String(provider));
    out.set("modelID", Value::String(model));
    if let Some(variant) = variant {
        out.set("variant", Value::String(variant));
    }
    if let Some(agent) = agent {
        out.set("agent", Value::String(agent));
    }
    Ok(Value::Object(out))
}

/// `Math.max(0, Math.round(value))` of a finite number.
fn stamp(value: &Value) -> Option<f64> {
    jsx::finite(value).map(|value| 0f64.max(jsx::round(value)) + 0.0)
}

/// `normalizeState(value, undefined)`.
fn state(value: &Value, now_ms: f64) -> JsObject {
    let empty = Value::Object(JsObject::new());
    let source = if is_object(value) { value } else { &empty };
    let mut out = JsObject::new();
    out.set("createdAt", Value::Number(stamp(get(source, "createdAt")).unwrap_or(now_ms)));
    out.set("updatedAt", Value::Number(stamp(get(source, "updatedAt")).unwrap_or(now_ms)));
    let status = match get(source, "lastStatus") {
        Value::String(text)
            if ["running", "success", "error", "idle"]
                .iter()
                .any(|known| devryan_route_plans::jsv::same(text, known)) =>
        {
            text.clone()
        }
        _ => JsStr::from("idle"),
    };
    out.set("lastStatus", Value::String(status));
    for field in ["lastRunAt", "lastDurationMs", "nextRunAt"] {
        if let Some(at) = stamp(get(source, field)) {
            out.set(field, Value::Number(at));
        }
    }
    if let Some(at) = jsx::finite(get(source, "lastScheduledFor")).filter(|at| *at >= 0.0) {
        out.set("lastScheduledFor", Value::Number(jsx::round(at)));
    }
    if let Some(session) = non_empty(get(source, "lastSessionId")) {
        out.set("lastSessionId", Value::String(session));
    }
    if let Some(error) = non_empty(get(source, "lastError")) {
        out.set("lastError", Value::String(clamp(error, MAX_LAST_ERROR_LENGTH)));
    }
    out
}

/// `normalizeTaskForStorage(value, { now, createId, existingTask: null, allowCreate: true })` at `now_ms`.
pub fn normalize(value: &Value, now_ms: f64) -> Normal<Value> {
    if !is_object(value) {
        return Err(Refused);
    }
    let id = match non_empty(get(value, "id")) {
        Some(id) => id,
        None => JsStr::from(devryan_route_common::fsjs::random_uuid().as_str()),
    };
    let name = clamp(non_empty(get(value, "name")).unwrap_or_default(), MAX_TASK_NAME_LENGTH);
    if name.is_empty() {
        return Err(Refused);
    }
    let enabled = match get(value, "enabled") {
        Value::Bool(enabled) => *enabled,
        _ => true,
    };
    let schedule = schedule(get(value, "schedule"), now_ms)?;
    let execution = execution(get(value, "execution"))?;
    let owner = non_empty(get(value, "ownerUserId"));
    let branch = non_empty(get(get(value, "target"), "branchName"));
    let now = 0f64.max(jsx::round(now_ms)) + 0.0;
    let mut state = state(get(value, "state"), now);
    state.set("updatedAt", Value::Number(now));

    let mut out = JsObject::new();
    out.set("id", Value::String(id));
    out.set("name", Value::String(name));
    out.set("enabled", Value::Bool(enabled));
    out.set("schedule", schedule);
    out.set("execution", execution);
    if let Some(owner) = owner {
        out.set("ownerUserId", Value::String(owner));
    }
    if let Some(branch) = branch {
        let mut target = JsObject::new();
        target.set("branchName", Value::String(branch));
        out.set("target", Value::Object(target));
    }
    out.set("state", Value::Object(state));
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use devryan_route_plans::jsv;

    fn parse(text: &str) -> Value {
        jsv::parse(text.as_bytes()).unwrap()
    }

    #[test]
    fn a_cron_task() {
        let task = parse(
            r#"{"id":" t1 ","name":"n","schedule":{"kind":"cron","cron":"*/5 * * * *","timezone":"UTC"},"execution":{"prompt":"p","providerID":"a","modelID":"b","variant":" "},"state":{"createdAt":5.5,"lastError":"x"},"x":1}"#,
        );
        let out = normalize(&task, 1000.0).ok().unwrap();
        assert_eq!(
            String::from_utf8(jsv::json(&out)).unwrap(),
            r#"{"id":"t1","name":"n","enabled":true,"schedule":{"kind":"cron","cron":"*/5 * * * *","timezone":"UTC"},"execution":{"prompt":"p","providerID":"a","modelID":"b"},"state":{"createdAt":6,"updatedAt":1000,"lastStatus":"idle","lastError":"x"}}"#
        );
        let bad = parse(r#"{"name":"n","schedule":{"kind":"cron","cron":"0 0 30 2 *"},"execution":{"prompt":"p","providerID":"a","modelID":"b"}}"#);
        assert!(normalize(&bad, 0.0).is_err());
    }

    #[test]
    fn weekly_and_once() {
        let task = parse(
            r#"{"id":"w","name":"n","enabled":false,"schedule":{"kind":"weekly","times":["10:00","09:00"],"time":"09:00","weekdays":[3,1,3,-0],"timezone":"+05:30"},"execution":{"prompt":"p","providerID":"a","modelID":"b"},"target":{"branchName":"main"}}"#,
        );
        let out = normalize(&task, 1.0).ok().unwrap();
        assert_eq!(
            String::from_utf8(jsv::json(get(&out, "schedule"))).unwrap(),
            r#"{"kind":"weekly","times":["09:00","10:00"],"weekdays":[0,1,3],"timezone":"+05:30"}"#
        );
        assert!(date_value(&jsv::s("2028-02-29")).is_some() && date_value(&jsv::s("2100-02-29")).is_none());
        assert!(date_value(&jsv::s("0000-02-29")).is_some());
        assert!(time_value(&jsv::s("24:00")).is_none() && time_value(&jsv::s(" 23:59 ")).is_some());
    }
}
