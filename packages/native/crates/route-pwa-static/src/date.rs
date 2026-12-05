//! `Date.parse(text)` as V8 does it (src/date/dateparser-inl.h and dateparser.cc: the ES5 ISO form first, then the
//! legacy parser's tokens, keywords and composers), and `date.toUTCString()`. The arms run with `TZ=UTC`, so a time
//! without a zone (local time) is read as UTC here; that is the one liberty taken.

const NONE: i64 = i64::MAX;
const MAX_SIGNIFICANT_DIGITS: usize = 9;

#[derive(Clone, Copy, Debug, PartialEq)]
enum KeywordType {
    Invalid,
    MonthName,
    TimeZoneName,
    TimeSeparator,
    AmPm,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Token {
    Invalid,
    Unknown,
    Number { value: i64, length: usize },
    Symbol(u16),
    WhiteSpace,
    Keyword { kind: KeywordType, value: i64, length: usize },
    EndOfInput,
}

impl Token {
    fn is_number(&self) -> bool {
        matches!(self, Token::Number { .. })
    }
    fn number(&self) -> i64 {
        match self {
            Token::Number { value, .. } => *value,
            _ => 0,
        }
    }
    fn is_fixed_length_number(&self, wanted: usize) -> bool {
        matches!(self, Token::Number { length, .. } if *length == wanted)
    }
    fn is_symbol(&self, symbol: u8) -> bool {
        *self == Token::Symbol(u16::from(symbol))
    }
    fn is_ascii_sign(&self) -> bool {
        self.is_symbol(b'+') || self.is_symbol(b'-')
    }
    fn ascii_sign(&self) -> i64 {
        if self.is_symbol(b'-') { -1 } else { 1 }
    }
    fn is_keyword_type(&self, wanted: KeywordType) -> bool {
        matches!(self, Token::Keyword { kind, .. } if *kind == wanted)
    }
    fn is_keyword_z(&self) -> bool {
        matches!(
            self,
            Token::Keyword {
                kind: KeywordType::TimeZoneName,
                length: 1,
                value: 0
            }
        )
    }
}

/// V8's KeywordTable: a three-letter prefix, its type and value (a longer word only matches a month name).
const KEYWORDS: &[(&[u8; 3], KeywordType, i64)] = &[
    (b"jan", KeywordType::MonthName, 1),
    (b"feb", KeywordType::MonthName, 2),
    (b"mar", KeywordType::MonthName, 3),
    (b"apr", KeywordType::MonthName, 4),
    (b"may", KeywordType::MonthName, 5),
    (b"jun", KeywordType::MonthName, 6),
    (b"jul", KeywordType::MonthName, 7),
    (b"aug", KeywordType::MonthName, 8),
    (b"sep", KeywordType::MonthName, 9),
    (b"oct", KeywordType::MonthName, 10),
    (b"nov", KeywordType::MonthName, 11),
    (b"dec", KeywordType::MonthName, 12),
    (b"am\0", KeywordType::AmPm, 0),
    (b"pm\0", KeywordType::AmPm, 12),
    (b"ut\0", KeywordType::TimeZoneName, 0),
    (b"utc", KeywordType::TimeZoneName, 0),
    (b"z\0\0", KeywordType::TimeZoneName, 0),
    (b"gmt", KeywordType::TimeZoneName, 0),
    (b"cdt", KeywordType::TimeZoneName, -5),
    (b"cst", KeywordType::TimeZoneName, -6),
    (b"edt", KeywordType::TimeZoneName, -4),
    (b"est", KeywordType::TimeZoneName, -5),
    (b"mdt", KeywordType::TimeZoneName, -6),
    (b"mst", KeywordType::TimeZoneName, -7),
    (b"pdt", KeywordType::TimeZoneName, -7),
    (b"pst", KeywordType::TimeZoneName, -8),
    (b"t\0\0", KeywordType::TimeSeparator, 0),
];

/// ECMAScript WhiteSpace or LineTerminator.
fn is_white_space(unit: u16) -> bool {
    devryan_config_text::js::is_space(unit) || devryan_config_text::js::is_line_terminator(unit)
}

struct Reader<'a> {
    text: &'a [u16],
    at: usize,
}

impl Reader<'_> {
    /// The current character (0 at the end, as V8's reader).
    fn ch(&self) -> u16 {
        self.text.get(self.at).copied().unwrap_or(0)
    }
    fn next(&mut self) {
        if self.at < self.text.len() {
            self.at += 1;
        } else {
            self.at = self.text.len() + 1;
        }
    }
    fn is_end(&self) -> bool {
        self.at >= self.text.len()
    }
    fn is_digit(&self) -> bool {
        (u16::from(b'0')..=u16::from(b'9')).contains(&self.ch()) && !self.is_end()
    }
    fn skip(&mut self, symbol: u8) -> bool {
        if !self.is_end() && self.ch() == u16::from(symbol) {
            self.next();
            return true;
        }
        false
    }
    fn read_unsigned_numeral(&mut self) -> i64 {
        let mut n: i64 = 0;
        let mut digits = 0;
        while self.ch() == u16::from(b'0') && !self.is_end() {
            self.next();
        }
        while self.is_digit() {
            if digits < MAX_SIGNIFICANT_DIGITS {
                n = n * 10 + i64::from(self.ch() - u16::from(b'0'));
            }
            digits += 1;
            self.next();
        }
        n
    }
    fn is_alpha_or_above(&self) -> bool {
        !self.is_end() && self.ch() >= u16::from(b'A')
    }
    fn read_word(&mut self) -> ([u16; 3], usize) {
        let mut prefix = [0u16; 3];
        let mut length = 0;
        while self.is_alpha_or_above() && !is_white_space(self.ch()) {
            if length < 3 {
                prefix[length] = self.ch() | 0x20;
            }
            length += 1;
            self.next();
        }
        (prefix, length)
    }
    fn skip_parentheses(&mut self) -> bool {
        if self.is_end() || self.ch() != u16::from(b'(') {
            return false;
        }
        let mut balance = 0;
        loop {
            if self.ch() == u16::from(b')') {
                balance -= 1;
            } else if self.ch() == u16::from(b'(') {
                balance += 1;
            }
            self.next();
            if !(balance > 0 && !self.is_end()) {
                break;
            }
        }
        true
    }
    fn scan(&mut self) -> Token {
        let start = self.at;
        if self.is_end() {
            return Token::EndOfInput;
        }
        if self.is_digit() {
            let value = self.read_unsigned_numeral();
            return Token::Number {
                value,
                length: self.at - start,
            };
        }
        for symbol in *b":-+.)" {
            if self.skip(symbol) {
                return Token::Symbol(u16::from(symbol));
            }
        }
        if self.is_alpha_or_above() && !is_white_space(self.ch()) {
            let (prefix, length) = self.read_word();
            for (word, kind, value) in KEYWORDS {
                let matches = word.iter().zip(prefix.iter()).all(|(a, b)| u16::from(*a) == *b);
                if matches && (length <= 3 || *kind == KeywordType::MonthName) {
                    return Token::Keyword {
                        kind: *kind,
                        value: *value,
                        length,
                    };
                }
            }
            return Token::Keyword {
                kind: KeywordType::Invalid,
                value: 0,
                length,
            };
        }
        if is_white_space(self.ch()) {
            self.next();
            return Token::WhiteSpace;
        }
        if self.skip_parentheses() {
            return Token::Unknown;
        }
        self.next();
        Token::Unknown
    }
}

struct Scanner<'a> {
    reader: Reader<'a>,
    next: Token,
}

impl<'a> Scanner<'a> {
    fn new(text: &'a [u16]) -> Self {
        let mut reader = Reader { text, at: 0 };
        let next = reader.scan();
        Scanner { reader, next }
    }
    fn next(&mut self) -> Token {
        let current = self.next;
        self.next = self.reader.scan();
        current
    }
    fn peek(&self) -> Token {
        self.next
    }
    fn skip_symbol(&mut self, symbol: u8) -> bool {
        if self.next.is_symbol(symbol) {
            self.next();
            return true;
        }
        false
    }
}

fn between(x: i64, low: i64, high: i64) -> bool {
    x >= low && x <= high
}
fn is_month(x: i64) -> bool {
    between(x, 1, 12)
}
fn is_day(x: i64) -> bool {
    between(x, 1, 31)
}
fn is_hour(x: i64) -> bool {
    between(x, 0, 23)
}
fn is_minute(x: i64) -> bool {
    between(x, 0, 59)
}
fn is_second(x: i64) -> bool {
    between(x, 0, 59)
}
fn is_hour12(x: i64) -> bool {
    between(x, 0, 12)
}
fn is_millisecond(x: i64) -> bool {
    between(x, 0, 999)
}

#[derive(Default)]
struct Day {
    comp: [i64; 3],
    index: usize,
    named_month: Option<i64>,
    iso: bool,
}

impl Day {
    fn add(&mut self, n: i64) -> bool {
        if self.index < 3 {
            self.comp[self.index] = n;
            self.index += 1;
            return true;
        }
        false
    }
    fn write(&mut self) -> Option<(i64, i64, i64)> {
        if self.index < 1 {
            return None;
        }
        while self.index < 3 {
            self.comp[self.index] = 1;
            self.index += 1;
        }
        let (mut year, month, day);
        match self.named_month {
            None => {
                if self.iso || (self.index == 3 && !is_day(self.comp[0])) {
                    year = self.comp[0];
                    month = self.comp[1];
                    day = self.comp[2];
                } else {
                    month = self.comp[0];
                    day = self.comp[1];
                    year = if self.index == 3 { self.comp[2] } else { 0 };
                }
            }
            Some(named) => {
                month = named;
                if self.index == 1 {
                    day = self.comp[0];
                    year = 0;
                } else if !is_day(self.comp[0]) {
                    year = self.comp[0];
                    day = self.comp[1];
                } else {
                    day = self.comp[0];
                    year = self.comp[1];
                }
            }
        }
        if !self.iso {
            if between(year, 0, 49) {
                year += 2000;
            } else if between(year, 50, 99) {
                year += 1900;
            }
        }
        if !is_month(month) || !is_day(day) {
            return None;
        }
        Some((year, month - 1, day))
    }
}

#[derive(Default)]
struct Time {
    comp: [i64; 4],
    index: usize,
    hour_offset: Option<i64>,
}

impl Time {
    fn is_empty(&self) -> bool {
        self.index == 0
    }
    fn is_expecting(&self, n: i64) -> bool {
        (self.index == 1 && is_minute(n)) || (self.index == 2 && is_second(n)) || (self.index == 3 && is_millisecond(n))
    }
    fn add(&mut self, n: i64) -> bool {
        if self.index < 4 {
            self.comp[self.index] = n;
            self.index += 1;
            return true;
        }
        false
    }
    fn add_final(&mut self, n: i64) -> bool {
        if !self.add(n) {
            return false;
        }
        while self.index < 4 {
            self.comp[self.index] = 0;
            self.index += 1;
        }
        true
    }
    fn write(&mut self) -> Option<(i64, i64, i64, i64)> {
        while self.index < 4 {
            self.comp[self.index] = 0;
            self.index += 1;
        }
        let [mut hour, minute, second, millisecond] = self.comp;
        if let Some(offset) = self.hour_offset {
            if !is_hour12(hour) {
                return None;
            }
            hour %= 12;
            hour += offset;
        }
        if (!is_hour(hour) || !is_minute(minute) || !is_second(second) || !is_millisecond(millisecond))
            && (hour != 24 || minute != 0 || second != 0 || millisecond != 0)
        {
            return None;
        }
        Some((hour, minute, second, millisecond))
    }
}

struct Zone {
    sign: i64,
    hour: i64,
    minute: i64,
}

impl Default for Zone {
    fn default() -> Self {
        Zone {
            sign: NONE,
            hour: NONE,
            minute: NONE,
        }
    }
}

impl Zone {
    fn set(&mut self, offset_in_hours: i64) {
        self.sign = if offset_in_hours < 0 { -1 } else { 1 };
        self.hour = offset_in_hours * self.sign;
        self.minute = 0;
    }
    fn set_sign(&mut self, sign: i64) {
        self.sign = if sign < 0 { -1 } else { 1 };
    }
    fn is_expecting(&self, n: i64) -> bool {
        self.hour != NONE && self.minute == NONE && is_minute(n)
    }
    fn is_utc(&self) -> bool {
        self.hour == 0 && self.minute == 0
    }
    fn is_empty(&self) -> bool {
        self.hour == NONE
    }
    /// The offset in seconds, or `None` for local time (UTC here).
    fn write(&mut self) -> Option<Option<i64>> {
        if self.sign == NONE {
            return Some(None);
        }
        if self.hour == NONE {
            self.hour = 0;
        }
        if self.minute == NONE {
            self.minute = 0;
        }
        let total = self.hour.checked_mul(3600)?.checked_add(self.minute.checked_mul(60)?)?;
        if !(0..=i64::from(i32::MAX)).contains(&total) {
            return None;
        }
        Some(Some(if self.sign < 0 { -total } else { total }))
    }
}

fn read_milliseconds(token: Token) -> i64 {
    let Token::Number { value, length } = token else { return 0 };
    let mut number = value;
    let mut length = length;
    if length < 3 {
        if length == 1 {
            number *= 100;
        } else if length == 2 {
            number *= 10;
        }
    } else if length > 3 {
        if length > MAX_SIGNIFICANT_DIGITS {
            length = MAX_SIGNIFICANT_DIGITS;
        }
        let mut factor = 1;
        loop {
            factor *= 10;
            length -= 1;
            if length <= 3 {
                break;
            }
        }
        number /= factor;
    }
    number
}

/// dateparser-inl.h `ParseES5DateTime`: the next token the legacy parser goes on with.
fn parse_es5(scanner: &mut Scanner<'_>, day: &mut Day, time: &mut Time, zone: &mut Zone) -> Token {
    if scanner.peek().is_ascii_sign() {
        let sign_token = scanner.next();
        if !scanner.peek().is_fixed_length_number(6) {
            return sign_token;
        }
        let sign = sign_token.ascii_sign();
        let year = scanner.next().number();
        if sign < 0 && year == 0 {
            return sign_token;
        }
        day.add(sign * year);
    } else if scanner.peek().is_fixed_length_number(4) {
        let year = scanner.next().number();
        day.add(year);
    } else {
        return scanner.next();
    }
    if scanner.skip_symbol(b'-') {
        if !scanner.peek().is_fixed_length_number(2) || !is_month(scanner.peek().number()) {
            return scanner.next();
        }
        let month = scanner.next().number();
        day.add(month);
        if scanner.skip_symbol(b'-') {
            if !scanner.peek().is_fixed_length_number(2) || !is_day(scanner.peek().number()) {
                return scanner.next();
            }
            let date = scanner.next().number();
            day.add(date);
        }
    }
    if !scanner.peek().is_keyword_type(KeywordType::TimeSeparator) {
        if !matches!(scanner.peek(), Token::EndOfInput) {
            return scanner.next();
        }
    } else {
        scanner.next();
        if !scanner.peek().is_fixed_length_number(2) || !between(scanner.peek().number(), 0, 24) {
            return Token::Invalid;
        }
        let hour_is_24 = scanner.peek().number() == 24;
        let hour = scanner.next().number();
        time.add(hour);
        if !scanner.skip_symbol(b':') {
            return Token::Invalid;
        }
        if !scanner.peek().is_fixed_length_number(2) || !is_minute(scanner.peek().number()) || (hour_is_24 && scanner.peek().number() > 0) {
            return Token::Invalid;
        }
        let minute = scanner.next().number();
        time.add(minute);
        if scanner.skip_symbol(b':') {
            if !scanner.peek().is_fixed_length_number(2) || !is_second(scanner.peek().number()) || (hour_is_24 && scanner.peek().number() > 0) {
                return Token::Invalid;
            }
            let second = scanner.next().number();
            time.add(second);
            if scanner.skip_symbol(b'.') {
                if !scanner.peek().is_number() || (hour_is_24 && scanner.peek().number() > 0) {
                    return Token::Invalid;
                }
                let token = scanner.next();
                time.add(read_milliseconds(token));
            }
        }
        if scanner.peek().is_keyword_z() {
            scanner.next();
            zone.set(0);
        } else if scanner.peek().is_symbol(b'+') || scanner.peek().is_symbol(b'-') {
            let sign = if scanner.next().is_symbol(b'+') { 1 } else { -1 };
            zone.set_sign(sign);
            if scanner.peek().is_fixed_length_number(4) {
                let hourmin = scanner.next().number();
                let (hour, minute) = (hourmin / 100, hourmin % 100);
                if !is_hour(hour) || !is_minute(minute) {
                    return Token::Invalid;
                }
                zone.hour = hour;
                zone.minute = minute;
            } else {
                if !scanner.peek().is_fixed_length_number(2) || !is_hour(scanner.peek().number()) {
                    return Token::Invalid;
                }
                zone.hour = scanner.next().number();
                if !scanner.skip_symbol(b':') {
                    return Token::Invalid;
                }
                if !scanner.peek().is_fixed_length_number(2) || !is_minute(scanner.peek().number()) {
                    return Token::Invalid;
                }
                zone.minute = scanner.next().number();
            }
        }
        if !matches!(scanner.peek(), Token::EndOfInput) {
            return Token::Invalid;
        }
    }
    if zone.is_empty() && time.is_empty() {
        zone.set(0);
    }
    day.iso = true;
    Token::EndOfInput
}

/// The days from 1970-01-01 to the civil date (proleptic Gregorian).
fn days_from_civil(year: i64, month0: i64, day: i64) -> f64 {
    // ECMAScript MakeDay: the month folds into the year.
    let year = year + month0.div_euclid(12);
    let month = month0.rem_euclid(12) + 1;
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe - 719_468) as f64 + (day - 1) as f64
}

/// `Date.parse(text)`: the time value, or NaN.
pub fn parse(text: &[u16]) -> f64 {
    let mut scanner = Scanner::new(text);
    let mut day = Day::default();
    let mut time = Time::default();
    let mut zone = Zone::default();
    let first = parse_es5(&mut scanner, &mut day, &mut time, &mut zone);
    if first == Token::Invalid {
        return f64::NAN;
    }
    let mut has_read_number = day.index > 0;
    let mut token = first;
    while token != Token::EndOfInput {
        match token {
            Token::Number { value: n, .. } => {
                has_read_number = true;
                if scanner.skip_symbol(b':') {
                    if scanner.skip_symbol(b':') {
                        if !time.is_empty() {
                            return f64::NAN;
                        }
                        time.add(n);
                        time.add(0);
                    } else {
                        if !time.add(n) {
                            return f64::NAN;
                        }
                        if scanner.peek().is_symbol(b'.') {
                            scanner.next();
                        }
                    }
                } else if scanner.skip_symbol(b'.') && time.is_expecting(n) {
                    time.add(n);
                    if !scanner.peek().is_number() {
                        return f64::NAN;
                    }
                    let ms = read_milliseconds(scanner.next());
                    if ms < 0 {
                        return f64::NAN;
                    }
                    time.add_final(ms);
                } else if zone.is_expecting(n) {
                    zone.minute = n;
                } else if time.is_expecting(n) {
                    time.add_final(n);
                    let peek = scanner.peek();
                    if !matches!(peek, Token::EndOfInput | Token::WhiteSpace) && !peek.is_keyword_z() && !peek.is_ascii_sign() {
                        return f64::NAN;
                    }
                } else {
                    if !day.add(n) {
                        return f64::NAN;
                    }
                    scanner.skip_symbol(b'-');
                }
            }
            Token::Keyword { kind, value, .. } => {
                if kind == KeywordType::AmPm && !time.is_empty() {
                    time.hour_offset = Some(value);
                } else if kind == KeywordType::MonthName {
                    day.named_month = Some(value);
                    scanner.skip_symbol(b'-');
                } else if kind == KeywordType::TimeZoneName && has_read_number {
                    zone.set(value);
                } else {
                    if has_read_number {
                        return f64::NAN;
                    }
                    if scanner.peek().is_number() {
                        return f64::NAN;
                    }
                }
            }
            sign if sign.is_ascii_sign() && (zone.is_utc() || !time.is_empty()) => {
                zone.set_sign(sign.ascii_sign());
                let mut n = 0;
                let mut length = 0;
                if let Token::Number { value, length: digits } = scanner.peek() {
                    scanner.next();
                    n = value;
                    length = digits;
                }
                has_read_number = true;
                if scanner.peek().is_symbol(b':') {
                    zone.hour = n;
                    zone.minute = NONE;
                } else if length == 1 || length == 2 {
                    zone.hour = n;
                    zone.minute = 0;
                } else if length == 3 || length == 4 {
                    zone.hour = n / 100;
                    zone.minute = n % 100;
                } else {
                    return f64::NAN;
                }
            }
            other if (other.is_ascii_sign() || other.is_symbol(b')')) && has_read_number => return f64::NAN,
            _ => {}
        }
        token = scanner.next();
    }
    let Some((year, month, date)) = day.write() else { return f64::NAN };
    let Some((hour, minute, second, millisecond)) = time.write() else {
        return f64::NAN;
    };
    let Some(offset) = zone.write() else { return f64::NAN };
    let days = days_from_civil(year, month, date);
    let ms_in_day = (hour * 3_600_000 + minute * 60_000 + second * 1000 + millisecond) as f64;
    let mut value = days * 86_400_000.0 + ms_in_day;
    if let Some(offset) = offset {
        value -= offset as f64 * 1000.0;
    }
    // TimeClip.
    if !value.is_finite() || value.abs() > 8.64e15 {
        return f64::NAN;
    }
    value.trunc() + 0.0
}

/// `new Date(ms).toUTCString()` of a valid time value.
pub fn to_utc_string(ms: f64) -> String {
    let ms = ms as i64;
    let days = ms.div_euclid(86_400_000);
    let of_day = ms.rem_euclid(86_400_000) / 1000;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let day_of_year = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let year_text = if year < 0 { format!("-{:06}", -year) } else { format!("{year:04}") };
    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
        WEEKDAYS[days.rem_euclid(7) as usize],
        day,
        MONTHS[(month - 1) as usize],
        year_text,
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(text: &str) -> f64 {
        parse(&text.encode_utf16().collect::<Vec<u16>>())
    }

    #[test]
    fn as_v8() {
        assert_eq!(p("Thu, 01 Jan 1970 00:00:00 GMT"), 0.0);
        assert_eq!(p("Fri, 01 Jan 2100 00:00:00 GMT"), 4_102_444_800_000.0);
        assert_eq!(p("Tue, 14 Nov 2023 22:13:20 GMT"), 1_700_000_000_000.0);
        assert!(p("not a date").is_nan());
        assert!(p("W/\"stale\"").is_nan());
        assert_eq!(p("2023-11-14"), 1_699_920_000_000.0);
        assert_eq!(p("2023-11-14T22:13:20Z"), 1_700_000_000_000.0);
        assert_eq!(p("2023-11-14T22:13:20.5+01:00"), 1_699_996_400_500.0);
        assert_eq!(p("Nov 14 2023 22:13:20 GMT+0100"), 1_699_996_400_000.0);
        assert_eq!(p("11/14/2023"), 1_699_920_000_000.0);
        assert_eq!(p("Tuesday, November 14, 2023 10:13:20 PM UTC"), 1_700_000_000_000.0);
        assert_eq!(to_utc_string(1_700_000_000_000.0), "Tue, 14 Nov 2023 22:13:20 GMT");
        assert_eq!(to_utc_string(0.0), "Thu, 01 Jan 1970 00:00:00 GMT");
    }
}
