//! cron-parser 4.9.0 as project-config.js's `validateCronExpression(expression, timezone)` calls it:
//! `parser.parseExpression(expression, { tz, currentDate: new Date() }).next()` succeeds. Ported from its
//! lib/expression.js line by line, with JavaScript's coercions where the source relies on them (`+text`,
//! `text == +text`, `>=` between a field's string and a number, the list sort):
//!
//! - the parse: the predefined `@yearly`, `@monthly`, `@weekly`, `@daily`, `@hourly`; the fields split at white
//!   space (at most six; missing leading ones default to `0` and `*`); the month and weekday names replaced (an
//!   unknown three-letter name throws); each field's characters checked, `*` (else `?`) replaced by its range, the
//!   list, step and range rules with their checks; the weekday's `#n`; the day-of-month limit of a single month;
//! - `next()`: the search from now, one step at a time (a day, a month, an hour, a minute or a second), for at most
//!   10 000 steps (`Invalid expression, loop limit exceeded`), with `L` (last day, last weekday) and `#n`.
//!
//! The search runs on the zone's civil time without its daylight-saving changes (the clock of a fixed offset zone,
//! UTC for a named one): whether `next()` throws depends on that only for an expression whose first match is within
//! a few steps of the loop limit (tests/schedule_vectors.rs holds the port to cron-parser on the vectors).

use crate::plant::{self, Plant};

const LOOP_LIMIT: u32 = 10_000;
const DAYS_IN_MONTH: [u32; 12] = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// A field's element: a number, or a string holding `L` (NaN as a number).
#[derive(Clone, Debug, PartialEq)]
enum Elem {
    Num(f64),
    Text(String),
}

impl Elem {
    fn has_l(&self) -> bool {
        matches!(self, Elem::Text(text) if text.contains('L'))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Second,
    Minute,
    Hour,
    DayOfMonth,
    Month,
    DayOfWeek,
}

const FIELDS: [Field; 6] = [Field::Second, Field::Minute, Field::Hour, Field::DayOfMonth, Field::Month, Field::DayOfWeek];

impl Field {
    fn range(self) -> (f64, f64) {
        match self {
            Field::Second | Field::Minute => (0.0, 59.0),
            Field::Hour => (0.0, 23.0),
            Field::DayOfMonth => (1.0, 31.0),
            Field::Month => (1.0, 12.0),
            Field::DayOfWeek => (0.0, 7.0),
        }
    }

    /// `constraints.chars`.
    fn takes_l(self) -> bool {
        matches!(self, Field::DayOfMonth | Field::DayOfWeek)
    }

    /// `CronExpression.validCharacters[field]`.
    fn valid_char(self, c: char) -> bool {
        c.is_ascii_digit()
            || matches!(c, ',' | '*' | '/' | '-')
            || match self {
                Field::DayOfMonth => matches!(c, '?' | 'L'),
                Field::DayOfWeek => matches!(c, '?' | 'L' | '#'),
                _ => false,
            }
    }
}

/// A thrown error of the parse or the search (its message is not used: any throw makes the expression invalid).
#[derive(Debug, PartialEq, Eq)]
pub struct Invalid(pub &'static str);

/// `+text`: ECMAScript `StringToNumber`.
fn to_number(text: &str) -> f64 {
    devryan_plans_store::text::string_to_number(&text.encode_utf16().collect::<Vec<u16>>())
}

/// The month and weekday names (`/[a-z]{3}/gi`, left to right).
fn replace_aliases(field: Field, value: &str) -> Result<String, Invalid> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        if at + 3 <= chars.len() && chars[at..at + 3].iter().all(char::is_ascii_alphabetic) {
            let name: String = chars[at..at + 3].iter().collect();
            let lowered = if plant::on(Plant::CronNamesCaseSensitive) {
                name.clone()
            } else {
                name.to_ascii_lowercase()
            };
            let found = match field {
                Field::Month => MONTHS.iter().position(|known| *known == lowered).map(|index| index + 1),
                _ => DAYS.iter().position(|known| *known == lowered),
            };
            let Some(number) = found else {
                return Err(Invalid("Validation error, cannot resolve alias"));
            };
            out.push_str(&number.to_string());
            at += 3;
            continue;
        }
        out.push(chars[at]);
        at += 1;
    }
    Ok(out)
}

/// What `parseRange` and `parseRepeat` give back.
enum Parsed {
    List(Vec<f64>),
    Scalar(Elem),
}

/// `_parseField(field, value, constraints)`.
fn parse_field(field: Field, value: &str) -> Result<Vec<Elem>, Invalid> {
    let (min, max) = field.range();
    let mut value = match field {
        Field::Month | Field::DayOfWeek => replace_aliases(field, value)?,
        _ => value.to_owned(),
    };
    if value.is_empty() || !value.chars().all(|c| field.valid_char(c)) {
        return Err(Invalid("Invalid characters"));
    }
    let span = format!("{min}-{max}");
    if value.contains('*') {
        value = value.replace('*', &span);
    } else if value.contains('?') {
        value = value.replace('?', &span);
    }

    let parse_range = |val: &str, repeat: &str| -> Result<Parsed, Invalid> {
        let atoms: Vec<&str> = val.split('-').collect();
        if atoms.len() > 1 {
            if atoms[0].is_empty() {
                if atoms[1].is_empty() {
                    return Err(Invalid("Invalid range"));
                }
                return Ok(Parsed::Scalar(Elem::Num(to_number(val))));
            }
            let (low, high) = (to_number(atoms[0]), to_number(atoms[1]));
            if low.is_nan() || high.is_nan() || low < min || high > max {
                return Err(Invalid("Constraint error, got range"));
            } else if low > high {
                return Err(Invalid("Invalid range"));
            }
            let step = to_number(repeat);
            let mut repeat_index = step;
            if repeat_index.is_nan() || repeat_index <= 0.0 {
                return Err(Invalid("Constraint error, cannot repeat"));
            }
            let mut stack: Vec<f64> = Vec::new();
            if field == Field::DayOfWeek && high % 7.0 == 0.0 {
                stack.push(0.0);
            }
            let mut index = low;
            while index <= high {
                let exists = stack.contains(&index);
                if !exists && repeat_index > 0.0 && repeat_index % step == 0.0 {
                    repeat_index = 1.0;
                    stack.push(index);
                } else {
                    repeat_index += 1.0;
                }
                index += 1.0;
            }
            return Ok(Parsed::List(stack));
        }
        let number = to_number(val);
        Ok(Parsed::Scalar(if number.is_nan() { Elem::Text(val.to_owned()) } else { Elem::Num(number) }))
    };
    let parse_repeat = |val: &str| -> Result<Parsed, Invalid> {
        let atoms: Vec<&str> = val.split('/').collect();
        if atoms.len() > 2 {
            return Err(Invalid("Invalid repeat"));
        }
        if atoms.len() > 1 {
            if !to_number(atoms[0]).is_nan() {
                return parse_range(&format!("{}-{max}", atoms[0]), atoms[1]);
            }
            return parse_range(atoms[0], atoms[1]);
        }
        parse_range(val, "1")
    };

    let mut stack: Vec<Elem> = Vec::new();
    let mut handle = |result: Parsed| -> Result<(), Invalid> {
        match result {
            Parsed::List(values) => {
                for value in values {
                    if value.is_nan() || value < min || value > max {
                        return Err(Invalid("Constraint error, got value"));
                    }
                    stack.push(Elem::Num(value));
                }
            }
            Parsed::Scalar(result) => {
                if field.takes_l() && result.has_l() {
                    stack.push(result);
                    return Ok(());
                }
                let number = match result {
                    Elem::Num(number) => number,
                    Elem::Text(_) => f64::NAN,
                };
                if number.is_nan() || number < min || number > max {
                    return Err(Invalid("Constraint error, got value"));
                }
                stack.push(Elem::Num(if field == Field::DayOfWeek && !plant::on(Plant::CronWeekdaySevenKept) {
                    number % 7.0
                } else {
                    number
                }));
            }
        }
        Ok(())
    };
    let atoms: Vec<&str> = value.split(',').collect();
    if atoms.iter().any(|atom| atom.is_empty()) {
        return Err(Invalid("Invalid list value format"));
    }
    if atoms.len() > 1 {
        for atom in atoms {
            handle(parse_repeat(atom)?)?;
        }
    } else {
        handle(parse_repeat(&value)?)?;
    }
    Ok(sorted(stack))
}

/// `stack.sort(CronExpression._sortCompareFn)`: numbers ascending, then strings by `localeCompare`.
fn sorted(stack: Vec<Elem>) -> Vec<Elem> {
    crate::sort::sort_by(stack, |a, b| match (a, b) {
        (Elem::Num(a), Elem::Num(b)) => a - b,
        (Elem::Text(_), Elem::Num(_)) => 1.0,
        (Elem::Num(_), Elem::Text(_)) => -1.0,
        (Elem::Text(a), Elem::Text(b)) => {
            let (a, b): (Vec<u16>, Vec<u16>) = (a.encode_utf16().collect(), b.encode_utf16().collect());
            match devryan_route_project_icons::collation::locale_compare(&a, &b).unwrap_or_else(|| a.cmp(&b)) {
                std::cmp::Ordering::Less => -1.0,
                std::cmp::Ordering::Equal => 0.0,
                std::cmp::Ordering::Greater => 1.0,
            }
        }
    })
}

/// The parsed expression.
struct Expression {
    fields: [Vec<Elem>; 6],
    nth_day_of_week: f64,
}

/// JavaScript's `\s` (white space and line terminators).
fn is_space(c: char) -> bool {
    u16::try_from(u32::from(c)).is_ok_and(|unit| devryan_config_text::js::is_space(unit) || devryan_config_text::js::is_line_terminator(unit))
}

/// `CronExpression.parse(expression, options)` up to the expression object.
fn parse(expression: &str) -> Result<Expression, Invalid> {
    let expression = match expression {
        "@yearly" => "0 0 1 1 *",
        "@monthly" => "0 0 1 * *",
        "@weekly" => "0 0 * * 0",
        "@daily" => "0 0 * * *",
        "@hourly" => "0 * * * *",
        other => other,
    };
    let trimmed = expression.trim_matches(is_space);
    let atoms: Vec<&str> = if plant::on(Plant::CronSplitOnSpaceOnly) {
        trimmed.split(' ').collect()
    } else {
        trimmed.split(is_space).filter(|atom| !atom.is_empty()).collect()
    };
    let atoms = if atoms.is_empty() { vec![""] } else { atoms };
    if atoms.len() > 6 || (plant::on(Plant::CronSecondsRefused) && atoms.len() > 5) {
        return Err(Invalid("Invalid cron expression"));
    }
    let start = 6 - atoms.len();
    let mut nth = 0.0;
    let mut fields: Vec<Vec<Elem>> = Vec::new();
    for (index, field) in FIELDS.iter().enumerate() {
        let value = if index < start { "" } else { atoms[index - start] };
        if value.is_empty() {
            fields.push(parse_field(*field, if index == 0 { "0" } else { "*" })?);
            continue;
        }
        let value = if *field == Field::DayOfWeek {
            parse_nth_day(value, &mut nth)?
        } else {
            value.to_owned()
        };
        fields.push(parse_field(*field, &value)?);
    }
    let mut fields: [Vec<Elem>; 6] = fields.try_into().map_err(|_| Invalid("fields"))?;
    // _handleMaxDaysInMonth
    if fields[4].len() == 1 && !plant::on(Plant::CronMonthLengthUnchecked) {
        let month = match fields[4][0] {
            Elem::Num(month) => month,
            Elem::Text(_) => f64::NAN,
        };
        let days = DAYS_IN_MONTH.get((month - 1.0) as usize).map_or(f64::NAN, |days| f64::from(*days));
        if matches!(fields[3].first(), Some(Elem::Num(first)) if *first > days) {
            return Err(Invalid("Invalid explicit day of month definition"));
        }
        let kept: Vec<Elem> = fields[3]
            .iter()
            .filter(|day| match day {
                Elem::Text(text) => text == "L",
                Elem::Num(day) => *day <= days,
            })
            .cloned()
            .collect();
        fields[3] = sorted(kept);
    }
    Ok(Expression { fields, nth_day_of_week: nth })
}

/// `parseNthDay(val)`: the weekday's `#n` taken off (and kept as the option).
fn parse_nth_day(value: &str, nth: &mut f64) -> Result<String, Invalid> {
    let atoms: Vec<&str> = value.split('#').collect();
    if atoms.len() > 1 {
        let nth_value = to_number(atoms[atoms.len() - 1]);
        if value.contains(',') || value.contains('/') || value.contains('-') {
            return Err(Invalid("Constraint error, invalid dayOfWeek `#`"));
        }
        if atoms.len() > 2 || nth_value.is_nan() || !(1.0..=5.0).contains(&nth_value) {
            return Err(Invalid("Constraint error, invalid dayOfWeek occurrence number (#)"));
        }
        *nth = nth_value;
        return Ok(atoms[0].to_owned());
    }
    Ok(value.to_owned())
}

// ------------------------------------------------------------------ the civil clock

/// Days from 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let month = i64::from(month);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a day number.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

fn leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn month_length(year: i64, month: u32) -> u32 {
    if month == 2 && !leap(year) { 28 } else { DAYS_IN_MONTH[(month - 1) as usize] }
}

/// A civil time in milliseconds from the epoch of the zone's clock.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Clock(i64);

const DAY_MS: i64 = 86_400_000;

impl Clock {
    fn date(self) -> (i64, u32, u32) {
        civil_from_days(self.0.div_euclid(DAY_MS))
    }
    fn of_day(self) -> i64 {
        self.0.rem_euclid(DAY_MS)
    }
    fn hours(self) -> f64 {
        (self.of_day() / 3_600_000) as f64
    }
    fn minutes(self) -> f64 {
        (self.of_day() / 60_000 % 60) as f64
    }
    fn seconds(self) -> f64 {
        (self.of_day() / 1000 % 60) as f64
    }
    fn day(self) -> f64 {
        f64::from(self.date().2)
    }
    fn month(self) -> u32 {
        self.date().1
    }
    /// `getDay()`: 0 for Sunday.
    fn weekday(self) -> f64 {
        (self.0.div_euclid(DAY_MS) + 4).rem_euclid(7) as f64
    }
    fn add_day(&mut self) {
        self.0 = (self.0.div_euclid(DAY_MS) + 1) * DAY_MS;
    }
    fn add_month(&mut self) {
        let (year, month, _) = self.date();
        let (year, month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
        self.0 = days_from_civil(year, month, 1) * DAY_MS;
    }
    fn add_unit(&mut self, unit: i64) {
        self.0 = (self.0 + unit).div_euclid(unit) * unit;
    }
    fn is_last_day_of_month(self) -> bool {
        let (year, month, day) = self.date();
        day == month_length(year, month)
    }
    fn is_last_weekday_of_month(self) -> bool {
        let mut later = self;
        later.0 = (self.0.div_euclid(DAY_MS) + 7) * DAY_MS;
        later.month() != self.month()
    }
}

/// `matchSchedule(value, sequence)`.
fn match_schedule(value: f64, sequence: &[Elem]) -> bool {
    for elem in sequence {
        if let Elem::Num(number) = elem
            && *number >= value
        {
            return *number == value;
        }
    }
    matches!(sequence.first(), Some(Elem::Num(first)) if *first == value)
}

fn has_l(sequence: &[Elem]) -> bool {
    sequence.iter().any(Elem::has_l)
}

/// `isNthDayMatch(date, nthDayOfWeek)`.
fn is_nth_day_match(day: f64, nth: f64) -> bool {
    if nth < 6.0 {
        if day < 8.0 && nth == 1.0 {
            return true;
        }
        let offset = if day % 7.0 != 0.0 { 1.0 } else { 0.0 };
        let adjusted = day - day % 7.0;
        let occurrence = (adjusted / 7.0).floor() + offset;
        return occurrence == nth;
    }
    false
}

/// `_findSchedule()` from `now` (the zone's civil clock, in ms).
fn find_schedule(expression: &Expression, now: i64) -> Result<(), Invalid> {
    let [second, minute, hour, day_of_month, month, day_of_week] = &expression.fields;
    let mut current = Clock(now);
    let start = now;
    let mut steps = 0;
    while steps < LOOP_LIMIT {
        steps += 1;
        let mut day_of_month_match = match_schedule(current.day(), day_of_month);
        if has_l(day_of_month) {
            day_of_month_match = day_of_month_match || current.is_last_day_of_month();
        }
        let mut day_of_week_match = match_schedule(current.weekday(), day_of_week);
        if has_l(day_of_week) && !day_of_week_match {
            let mut found = false;
            for expression in day_of_week.iter().filter(|elem| elem.has_l()) {
                let Elem::Text(text) = expression else { continue };
                let first = text.chars().next().and_then(|c| c.to_digit(10));
                let Some(weekday) = first else {
                    return Err(Invalid("Invalid last weekday of the month expression"));
                };
                if current.weekday() == f64::from(weekday % 7) && current.is_last_weekday_of_month() {
                    found = true;
                    break;
                }
            }
            day_of_week_match = found;
        }
        let month_index = (current.month() - 1) as usize;
        let dom_wildcard = day_of_month.len() >= DAYS_IN_MONTH[month_index] as usize;
        let dow_wildcard = day_of_week.len() == 8;
        let current_hour = current.hours();
        if !day_of_month_match && (!day_of_week_match || dow_wildcard) {
            current.add_day();
            continue;
        }
        if !dom_wildcard && dow_wildcard && !day_of_month_match {
            current.add_day();
            continue;
        }
        if dom_wildcard && !dow_wildcard && !day_of_week_match {
            current.add_day();
            continue;
        }
        if expression.nth_day_of_week > 0.0 && !is_nth_day_match(current.day(), expression.nth_day_of_week) {
            current.add_day();
            continue;
        }
        if !match_schedule(f64::from(current.month()), month) {
            current.add_month();
            continue;
        }
        if !match_schedule(current_hour, hour) {
            current.add_unit(3_600_000);
            continue;
        }
        if !match_schedule(current.minutes(), minute) {
            current.add_unit(60_000);
            continue;
        }
        if !match_schedule(current.seconds(), second) {
            current.add_unit(1000);
            continue;
        }
        if start == current.0 {
            current.add_unit(1000);
            continue;
        }
        break;
    }
    if steps >= LOOP_LIMIT && !plant::on(Plant::CronLoopUnlimited) {
        return Err(Invalid("Invalid expression, loop limit exceeded"));
    }
    Ok(())
}

/// The offset of a fixed offset zone (`+05:30`, `-0800`, `+05`; `−` too), in ms; 0 for any other zone.
fn fixed_offset(zone: &str) -> i64 {
    let mut chars = zone.chars();
    let sign = match chars.next() {
        Some('+') => 1,
        Some('-' | '\u{2212}') => -1,
        _ => return 0,
    };
    let digits: String = chars.filter(char::is_ascii_digit).collect();
    let hours: i64 = digits.get(0..2).and_then(|text| text.parse().ok()).unwrap_or(0);
    let minutes: i64 = digits.get(2..4).and_then(|text| text.parse().ok()).unwrap_or(0);
    sign * (hours * 3_600_000 + minutes * 60_000)
}

/// `validateCronExpression(expression, timezone)` at `now_ms` (the epoch's milliseconds).
pub fn valid_at(expression: &str, zone: &str, now_ms: f64) -> bool {
    match parse(expression) {
        Ok(parsed) => find_schedule(&parsed, now_ms as i64 + fixed_offset(zone)).is_ok(),
        Err(_) => false,
    }
}

/// `validateCronExpression(expression, timezone)` now.
pub fn valid(expression: &str, zone: &str) -> bool {
    valid_at(expression, zone, devryan_route_common::fsjs::now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(days_from_civil(2028, 2, 29)), (2028, 2, 29));
        assert_eq!(Clock(0).weekday(), 4.0);
        let mut clock = Clock(days_from_civil(2026, 1, 31) * DAY_MS + 5000);
        clock.add_month();
        assert_eq!(clock.date(), (2026, 2, 1));
        assert!(Clock(days_from_civil(2028, 2, 29) * DAY_MS).is_last_day_of_month());
    }

    #[test]
    fn fields() {
        assert!(parse("1-2-3 * * * *").is_ok());
        assert!(parse("10-5 * * * *").is_err());
        assert!(parse("*/0 * * * *").is_err());
        assert!(parse("* * * janu *").is_err());
        assert!(parse("0 0 30 2 *").is_err());
        assert_eq!(parse("* * * * 0-7").unwrap().fields[5].len(), 8);
    }
}
