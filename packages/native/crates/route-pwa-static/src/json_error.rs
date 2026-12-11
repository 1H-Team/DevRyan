//! The message of V8's `SyntaxError` for a text `JSON.parse` refuses (V8's JsonParser, as Electron's Node words it, and Node 26 alike): the
//! project icon store's manifest read throws it, and the icon routes answer it (`error.message`). The parser here only
//! finds where and why the text fails, as V8's does (one pass, the same states: a value, an object's property, an
//! array's element, the end); it builds nothing. Positions and the context excerpts count UTF-16 units of the text.
//!
//! The messages: an explicit one with its position (`Expected ',' or '}' after property value in JSON at position 27
//! (line 1 column 28)`), `Unexpected end of JSON input`, `Unexpected number|string in JSON at position …`, and for any
//! other character `Unexpected token 'c', "<text>" is not valid JSON` (the whole text when it is shorter than 21
//! units, else ten units on each side of the position, `...` where it was cut), or `"<text>" is not valid JSON` for
//! the whole text `undefined`, `NaN`, `Infinity` or `[object Object]`. Held to V8 by
//! tests/json_error_vectors.rs (tests/json-error-vectors.json, made by tests/generate-json-error-vectors.mjs).

/// A planted change of the project-icons group (devryan-route-project-icons's table; read by name, as
/// devryan_route_common::plant::named allows): the line and column are left out of the position.
const PLANT_NO_LINE: &str = "json-error-without-line";
/// Another: the context excerpt is the whole text, however long.
const PLANT_WHOLE_CONTEXT: &str = "json-error-whole-context";

const MAX_CONTEXT: usize = 10;
const MIN_LENGTH_FOR_CONTEXT: usize = 21;

const EXPECTED_PROPERTY_OR_BRACE: &str = "Expected property name or '}' in JSON";
const EXPECTED_DOUBLE_QUOTED_PROPERTY: &str = "Expected double-quoted property name in JSON";
const EXPECTED_COLON: &str = "Expected ':' after property name in JSON";
const EXPECTED_COMMA_OR_BRACE: &str = "Expected ',' or '}' after property value in JSON";
const EXPECTED_COMMA_OR_BRACKET: &str = "Expected ',' or ']' after array element in JSON";
const NON_WHITE_SPACE_AFTER: &str = "Unexpected non-whitespace character after JSON";
const NO_NUMBER_AFTER_MINUS: &str = "No number after minus sign in JSON";
const UNTERMINATED_FRACTION: &str = "Unterminated fractional number in JSON";
const EXPONENT_WITHOUT_NUMBER: &str = "Exponent part is missing a number in JSON";
const UNTERMINATED_STRING: &str = "Unterminated string in JSON";
const BAD_CONTROL: &str = "Bad control character in string literal in JSON";
const BAD_ESCAPE: &str = "Bad escaped character in JSON";
const BAD_UNICODE_ESCAPE: &str = "Bad Unicode escape in JSON";

/// V8's one-character tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token {
    String,
    Number,
    True,
    False,
    Null,
    WhiteSpace,
    Colon,
    Comma,
    OpenBracket,
    CloseBracket,
    OpenBrace,
    CloseBrace,
    Illegal,
    End,
}

fn token_of(unit: Option<u16>) -> Token {
    let Some(unit) = unit else { return Token::End };
    match unit {
        0x22 => Token::String,
        0x2d | 0x30..=0x39 => Token::Number,
        0x74 => Token::True,
        0x66 => Token::False,
        0x6e => Token::Null,
        0x20 | 0x09 | 0x0a | 0x0d => Token::WhiteSpace,
        0x3a => Token::Colon,
        0x2c => Token::Comma,
        0x5b => Token::OpenBracket,
        0x5d => Token::CloseBracket,
        0x7b => Token::OpenBrace,
        0x7d => Token::CloseBrace,
        _ => Token::Illegal,
    }
}

/// Where and why the parse failed: the token at the position and the explicit message, if any.
struct Report {
    token: Token,
    message: Option<&'static str>,
    at: usize,
}

type Step = Result<(), Report>;

#[derive(Clone, Copy)]
enum Container {
    Object,
    Array,
}

struct Parser<'a> {
    text: &'a [u16],
    at: usize,
}

const fn is_digit(unit: u16) -> bool {
    unit >= 0x30 && unit <= 0x39
}

impl Parser<'_> {
    fn current(&self) -> Option<u16> {
        self.text.get(self.at).copied()
    }

    fn peek(&self) -> Token {
        token_of(self.current())
    }

    fn report(&self, token: Token, message: Option<&'static str>) -> Report {
        Report { token, message, at: self.at }
    }

    fn skip_white_space(&mut self) {
        while self.peek() == Token::WhiteSpace {
            self.at += 1;
        }
    }

    fn check(&mut self, token: Token) -> bool {
        self.skip_white_space();
        if self.peek() != token {
            return false;
        }
        // The end is never consumed.
        if token != Token::End {
            self.at += 1;
        }
        true
    }

    fn expect(&mut self, token: Token, message: &'static str) -> Step {
        if self.peek() == token {
            self.at += 1;
            Ok(())
        } else {
            Err(self.report(self.peek(), Some(message)))
        }
    }

    fn expect_next(&mut self, token: Token, message: &'static str) -> Step {
        self.skip_white_space();
        self.expect(token, message)
    }

    /// `ScanLiteral`: the rest of `true`, `false` or `null`.
    fn literal(&mut self, word: &str) -> Step {
        let word: Vec<u16> = word.encode_utf16().collect();
        let remaining = self.text.len() - self.at;
        if remaining >= word.len() && self.text[self.at + 1..self.at + word.len()] == word[1..] {
            self.at += word.len();
            return Ok(());
        }
        self.at += 1;
        for expected in word.iter().skip(1).take(remaining - 1) {
            let unit = self.text[self.at];
            if unit != *expected {
                return Err(self.report(token_of(Some(unit)), None));
            }
            self.at += 1;
        }
        Err(self.report(Token::End, None))
    }

    /// `ScanJsonString` after its opening quote.
    fn string(&mut self) -> Step {
        loop {
            let Some(unit) = self.current() else {
                return Err(self.report(Token::End, Some(UNTERMINATED_STRING)));
            };
            match unit {
                0x22 => {
                    self.at += 1;
                    return Ok(());
                }
                0x5c => {
                    self.at += 1;
                    let Some(escaped) = self.current() else {
                        return Err(self.report(Token::End, None));
                    };
                    match escaped {
                        0x22 | 0x5c | 0x2f | 0x62 | 0x66 | 0x6e | 0x72 | 0x74 => self.at += 1,
                        0x75 => {
                            self.at += 1;
                            for _ in 0..4 {
                                let hex = self
                                    .current()
                                    .is_some_and(|unit| char::from_u32(u32::from(unit)).is_some_and(|c| c.is_ascii_hexdigit()));
                                if !hex {
                                    return Err(self.report(self.peek(), Some(BAD_UNICODE_ESCAPE)));
                                }
                                self.at += 1;
                            }
                        }
                        _ => return Err(self.report(self.peek(), Some(BAD_ESCAPE))),
                    }
                }
                _ if unit < 0x20 => return Err(self.report(self.peek(), Some(BAD_CONTROL))),
                _ => self.at += 1,
            }
        }
    }

    fn digit_here(&self) -> bool {
        self.current().is_some_and(is_digit)
    }

    fn skip_digits(&mut self) {
        while self.digit_here() {
            self.at += 1;
        }
    }

    /// Whether the unit is a number's part to V8's scanner (a digit, `.`, `e`, `E`, `+` or `-`).
    fn number_part_here(&self) -> bool {
        self.current()
            .is_some_and(|unit| is_digit(unit) || matches!(unit, 0x2e | 0x65 | 0x45 | 0x2b | 0x2d))
    }

    /// `ParseJsonNumber`.
    fn number(&mut self) -> Step {
        let mut negative = false;
        if self.current() == Some(0x2d) {
            negative = true;
            self.at += 1;
        }
        if self.current() == Some(0x30) {
            self.at += 1;
            if self.number_part_here() {
                if self.digit_here() {
                    return Err(self.report(Token::Number, None));
                }
            } else if !negative {
                return Ok(());
            }
        } else {
            let start = self.at;
            let stop = (start + 9).min(self.text.len());
            while self.at < stop && self.digit_here() {
                self.at += 1;
            }
            if self.at == start {
                return Err(self.report(Token::Illegal, Some(NO_NUMBER_AFTER_MINUS)));
            }
            if !self.number_part_here() {
                return Ok(());
            }
            self.skip_digits();
        }
        if self.current() == Some(0x2e) {
            self.at += 1;
            if !self.digit_here() {
                return Err(self.report(Token::Illegal, Some(UNTERMINATED_FRACTION)));
            }
            self.skip_digits();
        }
        if self.current().is_some_and(|unit| unit | 0x20 == 0x65) {
            self.at += 1;
            if matches!(self.current(), Some(0x2b | 0x2d)) {
                self.at += 1;
            }
            if !self.digit_here() {
                return Err(self.report(Token::Illegal, Some(EXPONENT_WITHOUT_NUMBER)));
            }
            self.skip_digits();
        }
        Ok(())
    }

    /// A property's key and colon (after the comma or the opening brace).
    fn property(&mut self, message: &'static str) -> Step {
        self.expect_next(Token::String, message)?;
        self.string()?;
        self.expect_next(Token::Colon, EXPECTED_COLON)
    }

    /// `ParseJson`.
    fn parse(&mut self) -> Step {
        let mut stack: Vec<Container> = Vec::new();
        'value: loop {
            self.skip_white_space();
            match self.peek() {
                Token::String => {
                    self.at += 1;
                    self.string()?;
                }
                Token::Number => self.number()?,
                Token::OpenBrace => {
                    self.at += 1;
                    if !self.check(Token::CloseBrace) {
                        stack.push(Container::Object);
                        self.property(EXPECTED_PROPERTY_OR_BRACE)?;
                        continue 'value;
                    }
                }
                Token::OpenBracket => {
                    self.at += 1;
                    if !self.check(Token::CloseBracket) {
                        stack.push(Container::Array);
                        continue 'value;
                    }
                }
                Token::True => self.literal("true")?,
                Token::False => self.literal("false")?,
                Token::Null => self.literal("null")?,
                token => return Err(self.report(token, None)),
            }
            loop {
                match stack.last() {
                    None => break 'value,
                    Some(Container::Object) => {
                        if self.check(Token::Comma) {
                            self.property(EXPECTED_DOUBLE_QUOTED_PROPERTY)?;
                            continue 'value;
                        }
                        self.expect(Token::CloseBrace, EXPECTED_COMMA_OR_BRACE)?;
                    }
                    Some(Container::Array) => {
                        if self.check(Token::Comma) {
                            continue 'value;
                        }
                        self.expect(Token::CloseBracket, EXPECTED_COMMA_OR_BRACKET)?;
                    }
                }
                stack.pop();
            }
        }
        if self.check(Token::End) {
            Ok(())
        } else {
            Err(self.report(self.peek(), Some(NON_WHITE_SPACE_AFTER)))
        }
    }
}

/// `CalculateFileLocation`: the line and column of `at` (`\r\n` one line break, `\r` and `\n` each one).
fn line_and_column(text: &[u16], at: usize) -> (usize, usize) {
    let mut line = 1;
    let mut line_start = 0;
    let mut cursor = 0;
    while cursor < at {
        if text[cursor] == 0x0d && cursor + 1 < at && text[cursor + 1] == 0x0a {
            cursor += 1;
        }
        if text[cursor] == 0x0d || text[cursor] == 0x0a {
            line += 1;
            line_start = cursor + 1;
        }
        cursor += 1;
    }
    (line, 1 + cursor - line_start)
}

fn lossy(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied()).map(|unit| unit.unwrap_or('\u{fffd}')).collect()
}

/// The message as UTF-16 units (a lone surrogate of the text stays one).
fn message(text: &[u16], report: &Report) -> Vec<u16> {
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let at = report.at;
    let located = |message: &str| -> Vec<u16> {
        if devryan_route_common::plant::named(PLANT_NO_LINE) {
            return units(&format!("{message} at position {at}"));
        }
        let (line, column) = line_and_column(text, at);
        units(&format!("{message} at position {at} (line {line} column {column})"))
    };
    if let Some(explicit) = report.message {
        return located(explicit);
    }
    match report.token {
        Token::End => units("Unexpected end of JSON input"),
        Token::Number => located("Unexpected number in JSON"),
        Token::String => located("Unexpected string in JSON"),
        _ => {
            if ["[object Object]", "undefined", "Infinity", "NaN"].iter().any(|special| units(special) == text) {
                let mut out = units("\"");
                out.extend_from_slice(text);
                out.extend(units("\" is not valid JSON"));
                return out;
            }
            let mut out = units("Unexpected token '");
            out.push(text[at]);
            out.extend(units("', "));
            let length = text.len();
            let (start, end, before, after) = if length < MIN_LENGTH_FOR_CONTEXT || devryan_route_common::plant::named(PLANT_WHOLE_CONTEXT) {
                (0, length, "", "")
            } else if at < MAX_CONTEXT {
                (0, at + MAX_CONTEXT, "", "...")
            } else if at < length - MAX_CONTEXT {
                (at - MAX_CONTEXT, at + MAX_CONTEXT, "...", "...")
            } else {
                (at - MAX_CONTEXT, length, "...", "")
            };
            out.extend(units(before));
            out.push(0x22);
            out.extend_from_slice(&text[start..end]);
            out.push(0x22);
            out.extend(units(after));
            out.extend(units(" is not valid JSON"));
            out
        }
    }
}

/// The message `JSON.parse(text)` throws, as UTF-16 units; `None` when the text parses.
pub fn parse_error_units(text: &[u16]) -> Option<Vec<u16>> {
    let mut parser = Parser { text, at: 0 };
    parser.parse().err().map(|report| message(text, &report))
}

/// The message `JSON.parse(text)` throws (a lone surrogate written as U+FFFD); `None` when the text parses.
pub fn parse_error(text: &[u16]) -> Option<String> {
    parse_error_units(text).map(|units| lossy(&units))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(text: &str) -> Option<String> {
        parse_error(&text.encode_utf16().collect::<Vec<u16>>())
    }

    #[test]
    fn messages_like_v8() {
        assert_eq!(of("{\"a\": [1, {\"b\": null}], \"c\": -1.5e+3}"), None);
        assert_eq!(of(""), Some("Unexpected end of JSON input".to_owned()));
        assert_eq!(
            of("{'version': 1}").as_deref(),
            Some("Expected property name or '}' in JSON at position 1 (line 1 column 2)")
        );
        assert_eq!(of("manifest").as_deref(), Some("Unexpected token 'm', \"manifest\" is not valid JSON"));
        assert_eq!(
            of("not a manifest at all, just words").as_deref(),
            Some("Unexpected token 'o', \"not a manif\"... is not valid JSON")
        );
        assert_eq!(of("NaN").as_deref(), Some("\"NaN\" is not valid JSON"));
        assert_eq!(
            of("{\"version\": 01}").as_deref(),
            Some("Unexpected number in JSON at position 13 (line 1 column 14)")
        );
        assert_eq!(
            of("{\r\n\"a\":x}").as_deref(),
            Some("Unexpected token 'x', \"{\r\n\"a\":x}\" is not valid JSON")
        );
        assert_eq!(
            of("[1,\r\n\r2 3]").as_deref(),
            Some("Expected ',' or ']' after array element in JSON at position 8 (line 3 column 3)")
        );
    }
}
