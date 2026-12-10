//! `JSON.parse(text)` with no reviver (package C6: what `session-creation` reads back from storage), by ECMA-404's
//! grammar as V8 parses it: objects in V8's member order (a repeated key keeps its first place and its last value),
//! arrays without holes, strings as UTF-16 (a `\u` escape may be a lone surrogate), numbers correctly rounded. Text
//! that is no JSON is the engine's SyntaxError (its class compared, its message this engine's own).

use std::cell::RefCell;
use std::collections::HashSet;

use super::ops::{Js, error};
use super::value::{Obj, Props, Str, Value};

/// Member names up to this many code units are shared between parses (`name`); a longer one is made each time.
const NAME_UNITS: usize = 64;
/// How many member names the shared table keeps at most; past it a new name is made each time (the table never drops
/// one, so it stays bounded whatever text is parsed).
const NAMES_KEPT: usize = 4_096;

thread_local! {
    /// The member names parses on this thread made, each kept once: every object JSON.parse makes with a known name
    /// holds that one string rather than a copy of its own, as V8 internalizes property names. A string's identity is
    /// nothing a family can see (strings compare by their units), so sharing changes no answer.
    static NAMES: RefCell<HashSet<Str>> = RefCell::new(HashSet::new());
}

/// The member name `units`: the shared string when the table holds it, else a new one (kept when it is short and the
/// table has room).
fn name(units: Vec<u16>) -> Str {
    if units.len() > NAME_UNITS {
        return units.into();
    }
    NAMES.with(|names| {
        let mut names = names.borrow_mut();
        if let Some(known) = names.get(units.as_slice()) {
            return known.clone();
        }
        let made: Str = units.into();
        if names.len() < NAMES_KEPT {
            names.insert(made.clone());
        }
        made
    })
}

/// `JSON.parse(text)`.
pub fn json_parse(text: &[u16]) -> Js {
    let mut parser = Parser { text, at: 0 };
    parser.space();
    let value = parser.value(0)?;
    parser.space();
    if parser.at != text.len() {
        return Err(parser.fail("text after the value"));
    }
    Ok(value)
}

/// How deep values nest before this engine gives up (V8's own limit is the stack; no stored text comes near).
const DEPTH: usize = 4_096;

struct Parser<'t> {
    text: &'t [u16],
    at: usize,
}

impl Parser<'_> {
    fn fail(&self, what: &str) -> Value {
        error("SyntaxError", &format!("client-engine: JSON.parse: {what} at {}", self.at))
    }

    fn peek(&self) -> Option<u16> {
        self.text.get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(0x20 | 0x09 | 0x0a | 0x0d)) {
            self.at += 1;
        }
    }

    fn word(&mut self, word: &str, value: Value) -> Js {
        for unit in word.encode_utf16() {
            if self.peek() != Some(unit) {
                return Err(self.fail("an unexpected token"));
            }
            self.at += 1;
        }
        Ok(value)
    }

    fn value(&mut self, depth: usize) -> Js {
        if depth > DEPTH {
            return Err(error("RangeError", "client-engine: JSON.parse: nested too deeply"));
        }
        match self.peek() {
            Some(0x7b) => self.object(depth),
            Some(0x5b) => self.array(depth),
            Some(0x22) => Ok(Value::String(self.string()?)),
            Some(0x74) => self.word("true", Value::Bool(true)),
            Some(0x66) => self.word("false", Value::Bool(false)),
            Some(0x6e) => self.word("null", Value::Null),
            Some(0x2d | 0x30..=0x39) => self.number(),
            _ => Err(self.fail("an unexpected token")),
        }
    }

    fn object(&mut self, depth: usize) -> Js {
        self.at += 1;
        let mut props = Props::default();
        self.space();
        if self.peek() == Some(0x7d) {
            self.at += 1;
            return Ok(Value::Object(Obj::new(super::value::Kind::Object(super::value::Proto::Object), props)));
        }
        loop {
            self.space();
            if self.peek() != Some(0x22) {
                return Err(self.fail("a member name that is no string"));
            }
            let key = name(self.units()?);
            self.space();
            if self.peek() != Some(0x3a) {
                return Err(self.fail("a missing ':'"));
            }
            self.at += 1;
            self.space();
            let value = self.value(depth + 1)?;
            props.set(key, value);
            self.space();
            match self.peek() {
                Some(0x2c) => self.at += 1,
                Some(0x7d) => {
                    self.at += 1;
                    props.fit();
                    return Ok(Value::Object(Obj::new(super::value::Kind::Object(super::value::Proto::Object), props)));
                }
                _ => return Err(self.fail("a missing ',' or '}'")),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Js {
        self.at += 1;
        let mut items = Vec::new();
        self.space();
        if self.peek() == Some(0x5d) {
            self.at += 1;
            return Ok(Value::Object(Obj::array(items)));
        }
        loop {
            self.space();
            items.push(self.value(depth + 1)?);
            self.space();
            match self.peek() {
                Some(0x2c) => self.at += 1,
                Some(0x5d) => {
                    self.at += 1;
                    return Ok(Value::Object(Obj::array(items)));
                }
                _ => return Err(self.fail("a missing ',' or ']'")),
            }
        }
    }

    fn hex(&mut self) -> Js<u16> {
        let mut unit: u16 = 0;
        for _ in 0..4 {
            let digit = match self.peek() {
                Some(digit @ 0x30..=0x39) => digit - 0x30,
                Some(digit @ 0x61..=0x66) => digit - 0x61 + 10,
                Some(digit @ 0x41..=0x46) => digit - 0x41 + 10,
                _ => return Err(self.fail("a bad \\u escape")),
            };
            unit = unit * 16 + digit;
            self.at += 1;
        }
        Ok(unit)
    }

    fn string(&mut self) -> Js<Str> {
        self.units().map(Str::from)
    }

    /// A string's code units, the quotes and escapes read.
    fn units(&mut self) -> Js<Vec<u16>> {
        self.at += 1;
        let mut out: Vec<u16> = Vec::new();
        loop {
            let Some(unit) = self.peek() else {
                return Err(self.fail("an unterminated string"));
            };
            self.at += 1;
            match unit {
                0x22 => return Ok(out),
                0x5c => {
                    let Some(escape) = self.peek() else {
                        return Err(self.fail("an unterminated string"));
                    };
                    self.at += 1;
                    out.push(match escape {
                        0x22 => 0x22,
                        0x5c => 0x5c,
                        0x2f => 0x2f,
                        0x62 => 0x08,
                        0x66 => 0x0c,
                        0x6e => 0x0a,
                        0x72 => 0x0d,
                        0x74 => 0x09,
                        0x75 => self.hex()?,
                        _ => return Err(self.fail("a bad escape")),
                    });
                }
                unit if unit < 0x20 => return Err(self.fail("a control character in a string")),
                unit => out.push(unit),
            }
        }
    }

    fn number(&mut self) -> Js {
        let start = self.at;
        let digits = |parser: &mut Parser<'_>| {
            let from = parser.at;
            while matches!(parser.peek(), Some(0x30..=0x39)) {
                parser.at += 1;
            }
            parser.at > from
        };
        if self.peek() == Some(0x2d) {
            self.at += 1;
        }
        match self.peek() {
            Some(0x30) => self.at += 1,
            Some(0x31..=0x39) => {
                digits(self);
            }
            _ => return Err(self.fail("a number without digits")),
        }
        if self.peek() == Some(0x2e) {
            self.at += 1;
            if !digits(self) {
                return Err(self.fail("a fraction without digits"));
            }
        }
        if matches!(self.peek(), Some(0x65 | 0x45)) {
            self.at += 1;
            if matches!(self.peek(), Some(0x2b | 0x2d)) {
                self.at += 1;
            }
            if !digits(self) {
                return Err(self.fail("an exponent without digits"));
            }
        }
        let text: String = self.text[start..self.at].iter().map(|unit| char::from(*unit as u8)).collect();
        text.parse::<f64>().map(Value::Number).map_err(|_| self.fail("a number"))
    }
}

/// How many member names the shared table holds (tests).
#[cfg(test)]
fn names_kept() -> usize {
    NAMES.with(|names| names.borrow().len())
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::{NAME_UNITS, NAMES_KEPT, json_parse, names_kept};
    use crate::js::{Obj, Str, Value, json_stringify, s};

    fn round(text: &str) -> String {
        let value = json_parse(&s(text)).unwrap_or_else(|_| panic!("{text} parses"));
        String::from_utf16_lossy(&json_stringify(&value).unwrap().unwrap())
    }

    #[test]
    fn parses_what_json_stringify_writes_and_keeps_v8_s_member_order() {
        assert_eq!(
            round(r#" {"b":1,"a":[true,false,null,"x\u0041\n"],"1":2,"b":3} "#),
            r#"{"1":2,"b":3,"a":[true,false,null,"xA\n"]}"#
        );
        assert_eq!(round("-0.5e2"), "-50");
        assert_eq!(round("[]"), "[]");
        assert!(matches!(json_parse(&s("\"\\ud800\"")), Ok(Value::String(text)) if text.len() == 1));
        for bad in ["", "[1,]", "{\"a\" 1}", "01", "1.", "\"\u{1}\"", "tru", "[1] x", "{'a':1}"] {
            assert!(json_parse(&s(bad)).is_err(), "{bad:?}");
        }
    }

    fn names(text: &str) -> Vec<Str> {
        let Ok(Value::Object(object)) = json_parse(&s(text)) else {
            panic!("{text} parses to an object")
        };
        let names = object.borrow().props.named_members().iter().map(|(name, _)| name.clone()).collect();
        names
    }

    fn member(object: &Obj, name: &str) -> Value {
        object.borrow().props.get(&s(name)).cloned().unwrap_or(Value::Undefined)
    }

    #[test]
    fn member_names_are_shared_between_parses_and_each_keeps_its_own_units() {
        let first = names(r#"{"id":1,"sessionID":2,"ab":3,"ba":4,"cd":5}"#);
        let second = names(r#"{"cd":1,"ba":2,"ab":3,"sessionID":4,"id":5}"#);
        for (name, units) in first.iter().zip(["id", "sessionID", "ab", "ba", "cd"]) {
            assert_eq!(&**name, &*s(units), "a member's name is its own units");
            let again = second.iter().find(|other| ***other == **name).expect("the second parse has the name");
            assert!(Rc::ptr_eq(name, again), "{units}: the second parse holds the first parse's string");
        }
        // Same length, other units: never taken for one another.
        let Ok(Value::Object(object)) = json_parse(&s(r#"{"ab":"x","ba":"y","cd":"z"}"#)) else {
            panic!()
        };
        assert!(member(&object, "ab").is_str("x") && member(&object, "ba").is_str("y") && member(&object, "cd").is_str("z"));
        // A name longer than the shared ones is made each time, with its units.
        let long = "n".repeat(NAME_UNITS + 1);
        let (one, two) = (names(&format!(r#"{{"{long}":1}}"#)), names(&format!(r#"{{"{long}":1}}"#)));
        assert!(!Rc::ptr_eq(&one[0], &two[0]) && *one[0] == *s(&long) && *two[0] == *s(&long));
        // An escaped name is the name its units spell.
        assert!(Rc::ptr_eq(&names(r#"{"\u0069d":0}"#)[0], &first[0]));
    }

    #[test]
    fn the_shared_member_names_stay_bounded_whatever_is_parsed() {
        // A thread of its own: its table starts empty.
        std::thread::spawn(|| {
            for at in 0..NAMES_KEPT + 100 {
                let parsed = names(&format!(r#"{{"name{at}":{at}}}"#));
                assert_eq!(*parsed[0], *s(&format!("name{at}")));
            }
            assert_eq!(names_kept(), NAMES_KEPT, "the table keeps at most NAMES_KEPT names");
            // A name past the bound is still right, and made each time.
            let late = format!("name{}", NAMES_KEPT + 50);
            let (one, two) = (names(&format!(r#"{{"{late}":1}}"#)), names(&format!(r#"{{"{late}":1}}"#)));
            assert!(!Rc::ptr_eq(&one[0], &two[0]) && *one[0] == *s(&late));
        })
        .join()
        .expect("the thread's checks pass");
    }

    #[test]
    fn a_parsed_object_holds_no_room_beyond_its_members_and_finds_each_of_them() {
        for count in 1..=40 {
            let members: Vec<String> = (0..count).map(|at| format!(r#""m{at}":{at}"#)).collect();
            let Ok(Value::Object(object)) = json_parse(&s(&format!("{{{}}}", members.join(",")))) else {
                panic!("{count} members parse")
            };
            let data = object.borrow();
            assert_eq!(data.props.named_capacity(), count, "{count} members, no spare room");
            for at in 0..count {
                let found = data.props.get(&s(&format!("m{at}"))).and_then(Value::as_number);
                assert_eq!(found, Some(at as f64), "{count} members: m{at}");
                assert_eq!(data.props.named_position(&s(&format!("m{at}"))), Some(at));
            }
            assert!(data.props.get(&s("m")).is_none() && data.props.get(&s(&format!("m{count}"))).is_none());
        }
    }
}
