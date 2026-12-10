//! `JSON.parse` as the CLI meets it: strict syntax, the last duplicate key wins, strings decoded
//! from UTF-16 units. A string holding a lone surrogate is kept with U+FFFD in its place and the
//! parse is marked `lossy`, so a caller whose output would show that string can decline.

pub(crate) enum Value {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Value>),
    Obj(Vec<(String, Value)>),
}

pub(crate) enum JsonError {
    /// `JSON.parse` throws.
    Syntax,
    /// Deeper than this parser follows (V8's parser has no such limit).
    TooDeep,
}

pub(crate) struct Parsed {
    pub(crate) value: Value,
    /// A string held a lone surrogate, replaced here with U+FFFD.
    pub(crate) lossy: bool,
}

impl Value {
    /// A property of an object (the last duplicate, as `JSON.parse` keeps it); nothing otherwise.
    pub(crate) fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Obj(fields) => fields.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub(crate) fn number(&self) -> Option<f64> {
        match self {
            Value::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub(crate) fn string(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
}

const MAX_DEPTH: usize = 256;

pub(crate) fn parse(text: &str) -> Result<Parsed, JsonError> {
    let mut parser = Parser {
        bytes: text.as_bytes(),
        at: 0,
        lossy: false,
    };
    parser.space();
    let value = parser.value(0)?;
    parser.space();
    if parser.at != parser.bytes.len() {
        return Err(JsonError::Syntax);
    }
    Ok(Parsed { value, lossy: parser.lossy })
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
    lossy: bool,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn literal(&mut self, word: &str, value: Value) -> Result<Value, JsonError> {
        if self.bytes[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            Ok(value)
        } else {
            Err(JsonError::Syntax)
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, JsonError> {
        if depth > MAX_DEPTH {
            return Err(JsonError::TooDeep);
        }
        match self.peek().ok_or(JsonError::Syntax)? {
            b'{' => {
                self.at += 1;
                let mut fields = Vec::new();
                self.space();
                if self.peek() == Some(b'}') {
                    self.at += 1;
                    return Ok(Value::Obj(fields));
                }
                loop {
                    self.space();
                    if self.peek() != Some(b'"') {
                        return Err(JsonError::Syntax);
                    }
                    let key = self.string()?;
                    self.space();
                    if self.peek() != Some(b':') {
                        return Err(JsonError::Syntax);
                    }
                    self.at += 1;
                    self.space();
                    let value = self.value(depth + 1)?;
                    fields.push((key, value));
                    self.space();
                    match self.peek() {
                        Some(b',') => self.at += 1,
                        Some(b'}') => {
                            self.at += 1;
                            return Ok(Value::Obj(fields));
                        }
                        _ => return Err(JsonError::Syntax),
                    }
                }
            }
            b'[' => {
                self.at += 1;
                let mut items = Vec::new();
                self.space();
                if self.peek() == Some(b']') {
                    self.at += 1;
                    return Ok(Value::Arr(items));
                }
                loop {
                    self.space();
                    items.push(self.value(depth + 1)?);
                    self.space();
                    match self.peek() {
                        Some(b',') => self.at += 1,
                        Some(b']') => {
                            self.at += 1;
                            return Ok(Value::Arr(items));
                        }
                        _ => return Err(JsonError::Syntax),
                    }
                }
            }
            b'"' => Ok(Value::Str(self.string()?)),
            b't' => self.literal("true", Value::Bool(true)),
            b'f' => self.literal("false", Value::Bool(false)),
            b'n' => self.literal("null", Value::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(JsonError::Syntax),
        }
    }

    fn number(&mut self) -> Result<Value, JsonError> {
        let start = self.at;
        let digits = |p: &mut Self| {
            let n = p.bytes[p.at..].iter().take_while(|b| b.is_ascii_digit()).count();
            p.at += n;
            n
        };
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        match self.peek() {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => {
                digits(self);
            }
            _ => return Err(JsonError::Syntax),
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if digits(self) == 0 {
                return Err(JsonError::Syntax);
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if digits(self) == 0 {
                return Err(JsonError::Syntax);
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.at]).map_err(|_| JsonError::Syntax)?;
        text.parse::<f64>().map(Value::Num).map_err(|_| JsonError::Syntax)
    }

    fn string(&mut self) -> Result<String, JsonError> {
        self.at += 1; // the opening quote
        let mut units: Vec<u16> = Vec::new();
        let mut start = self.at;
        loop {
            let byte = self.peek().ok_or(JsonError::Syntax)?;
            match byte {
                b'"' | b'\\' => {
                    let plain = std::str::from_utf8(&self.bytes[start..self.at]).map_err(|_| JsonError::Syntax)?;
                    units.extend(plain.encode_utf16());
                    self.at += 1;
                    if byte == b'"' {
                        return Ok(match String::from_utf16(&units) {
                            Ok(text) => text,
                            Err(_) => {
                                self.lossy = true;
                                String::from_utf16_lossy(&units)
                            }
                        });
                    }
                    let escape = self.peek().ok_or(JsonError::Syntax)?;
                    self.at += 1;
                    let unit = match escape {
                        b'"' => 0x22,
                        b'\\' => 0x5C,
                        b'/' => 0x2F,
                        b'b' => 0x08,
                        b'f' => 0x0C,
                        b'n' => 0x0A,
                        b'r' => 0x0D,
                        b't' => 0x09,
                        b'u' => {
                            let hex = self.bytes.get(self.at..self.at + 4).ok_or(JsonError::Syntax)?;
                            if !hex.iter().all(u8::is_ascii_hexdigit) {
                                return Err(JsonError::Syntax);
                            }
                            self.at += 4;
                            let hex = std::str::from_utf8(hex).map_err(|_| JsonError::Syntax)?;
                            u16::from_str_radix(hex, 16).map_err(|_| JsonError::Syntax)?
                        }
                        _ => return Err(JsonError::Syntax),
                    };
                    units.push(unit);
                    start = self.at;
                }
                0x00..=0x1F => return Err(JsonError::Syntax),
                _ => self.at += 1,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_and_keeps_the_last_duplicate() {
        assert!(matches!(parse("{\"a\":1,}"), Err(JsonError::Syntax)));
        assert!(matches!(parse("\u{feff}{}"), Err(JsonError::Syntax)));
        let value = parse("{\"v\":1,\"v\":2}").ok().and_then(|p| p.value.get("v").and_then(Value::number));
        assert_eq!(value, Some(2.0));
    }

    #[test]
    fn a_lone_surrogate_is_replaced_and_marked() {
        let parsed = parse("\"a\\ud800b\"").ok();
        assert!(parsed.as_ref().is_some_and(|p| p.lossy));
        assert_eq!(parsed.and_then(|p| p.value.string().map(str::to_string)).as_deref(), Some("a\u{fffd}b"));
        assert!(parse("\"\\ud83d\\ude00\"").is_ok_and(|p| !p.lossy));
    }

    #[test]
    fn too_deep_is_not_a_syntax_error() {
        let deep = format!("{}{}", "[".repeat(300), "]".repeat(300));
        assert!(matches!(parse(&deep), Err(JsonError::TooDeep)));
    }
}
