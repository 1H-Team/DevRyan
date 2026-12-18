//! The parser of the subset (decision CD3): a pattern's source, as UTF-16
//! code units, to a tree. It accepts exactly what research file 34's census
//! found the client's TypeScript using, read as V8 reads it (Annex B syntax
//! without `u`), and refuses everything else with a reason, valid
//! JavaScript or not: a refusal is never a guess at what V8 would do.

use super::{Flags, Refused};

/// A set of UTF-16 code units: sorted, merged, inclusive ranges, matched
/// after case folding when the pattern has `i` (ASCII only: the parser refuses
/// any non-ASCII member a fold could reach), then negated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Set {
    pub ranges: Vec<(u16, u16)>,
    pub negated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Assertion {
    Start,
    End,
    Boundary,
    NotBoundary,
}

#[derive(Clone, Debug)]
pub enum Node {
    Empty,
    Unit(u16),
    Set(Set),
    Assert(Assertion),
    /// A group: its capture number (from 1) when it captures.
    Group(Box<Node>, Option<usize>),
    /// A lookahead (`negative` for `(?!`).
    Look(Box<Node>, bool),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    /// A quantified atom; `groups` are the capture numbers inside it (`first..first + count`), reset on each iteration.
    Repeat {
        node: Box<Node>,
        min: u32,
        max: Option<u32>,
        greedy: bool,
        first: usize,
        count: usize,
    },
}

/// The largest bound a `{n,m}` quantifier may have (the product's largest is 128).
pub const MAX_BOUND: u32 = 1000;
/// The deepest nesting of groups the parser takes (the product's deepest is 3).
pub const MAX_DEPTH: usize = 32;

const SPACE_RANGES: &[(u16, u16)] = &[
    (0x09, 0x0d),
    (0x20, 0x20),
    (0xa0, 0xa0),
    (0x1680, 0x1680),
    (0x2000, 0x200a),
    (0x2028, 0x2029),
    (0x202f, 0x202f),
    (0x205f, 0x205f),
    (0x3000, 0x3000),
    (0xfeff, 0xfeff),
];
const DIGIT_RANGES: &[(u16, u16)] = &[(0x30, 0x39)];
const WORD_RANGES: &[(u16, u16)] = &[(0x30, 0x39), (0x41, 0x5a), (0x5f, 0x5f), (0x61, 0x7a)];
const LINE_TERMINATORS: &[(u16, u16)] = &[(0x0a, 0x0a), (0x0d, 0x0d), (0x2028, 0x2029)];
const CONTROL_RANGES: &[(u16, u16)] = &[(0x00, 0x1f), (0x7f, 0x9f)];

/// `\s` (ECMAScript WhiteSpace and LineTerminator).
pub fn space_ranges() -> Vec<(u16, u16)> {
    let mut ranges = SPACE_RANGES.to_vec();
    if crate::plant::on("rx-space-nel") {
        ranges.push((0x85, 0x85));
    }
    if crate::plant::on("rx-space-no-2028") {
        ranges.retain(|range| *range != (0x2028, 0x2029));
        ranges.push((0x2029, 0x2029));
    }
    normalized(ranges)
}

fn digit_ranges() -> Vec<(u16, u16)> {
    let mut ranges = DIGIT_RANGES.to_vec();
    if crate::plant::on("rx-digit-unicode") {
        ranges.push((0x660, 0x669));
    }
    ranges
}

/// What `.` matches: every unit but a line terminator.
pub fn dot() -> Set {
    let mut ranges = LINE_TERMINATORS.to_vec();
    if crate::plant::on("rx-dot-cr") {
        ranges.retain(|range| *range != (0x0d, 0x0d));
    }
    Set { ranges, negated: true }
}

/// Sorted and merged.
pub fn normalized(mut ranges: Vec<(u16, u16)>) -> Vec<(u16, u16)> {
    ranges.sort_unstable();
    let mut out: Vec<(u16, u16)> = Vec::with_capacity(ranges.len());
    for (low, high) in ranges {
        match out.last_mut() {
            Some(last) if u32::from(low) <= u32::from(last.1) + 1 => last.1 = last.1.max(high),
            _ => out.push((low, high)),
        }
    }
    out
}

/// The complement within the code units.
pub fn complement(ranges: &[(u16, u16)]) -> Vec<(u16, u16)> {
    let mut out = Vec::new();
    let mut next: u32 = 0;
    for &(low, high) in &normalized(ranges.to_vec()) {
        if u32::from(low) > next {
            out.push((next as u16, low - 1));
        }
        next = u32::from(high) + 1;
    }
    if next <= 0xffff {
        out.push((next as u16, 0xffff));
    }
    out
}

/// A class escape's members (`\d \D \s \S \w \W`, `\p{Cc}`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClassEscape {
    Digit(bool),
    Space(bool),
    Word(bool),
    Control,
}

impl ClassEscape {
    fn ranges(self) -> Vec<(u16, u16)> {
        let (base, negated) = match self {
            ClassEscape::Digit(negated) => (digit_ranges(), negated),
            ClassEscape::Space(negated) => (space_ranges(), negated),
            ClassEscape::Word(negated) => (WORD_RANGES.to_vec(), negated),
            ClassEscape::Control => (CONTROL_RANGES.to_vec(), false),
        };
        if negated { complement(&base) } else { base }
    }

    fn negated(self) -> bool {
        matches!(self, ClassEscape::Digit(true) | ClassEscape::Space(true) | ClassEscape::Word(true))
    }
}

/// One member of a class, or an atom escape.
enum Atom {
    Unit(u16),
    Class(ClassEscape),
}

pub struct Parsed {
    pub node: Node,
    pub groups: usize,
}

struct Parser<'a> {
    source: &'a [u16],
    at: usize,
    flags: Flags,
    groups: usize,
    depth: usize,
}

const fn unit(character: char) -> u16 {
    character as u16
}

fn is_syntax(value: u16) -> bool {
    matches!(
        char::from_u32(u32::from(value)),
        Some('^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '/')
    )
}

fn hex(value: u16) -> Option<u16> {
    char::from_u32(u32::from(value))
        .and_then(|character| character.to_digit(16))
        .map(|digit| digit as u16)
}

/// Parses `source` under `flags`.
pub fn parse(source: &[u16], flags: Flags) -> Result<Parsed, Refused> {
    let mut parser = Parser {
        source,
        at: 0,
        flags,
        groups: 0,
        depth: 0,
    };
    let node = parser.disjunction()?;
    if parser.at < source.len() {
        return Err(parser.refuse("an unmatched )"));
    }
    Ok(Parsed { node, groups: parser.groups })
}

impl Parser<'_> {
    fn refuse(&self, what: &str) -> Refused {
        Refused(format!("{what} at {} of /{}/", self.at, String::from_utf16_lossy(self.source)))
    }

    fn peek(&self) -> Option<u16> {
        self.source.get(self.at).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u16> {
        self.source.get(self.at + offset).copied()
    }

    fn eat(&mut self, value: char) -> bool {
        if self.peek() == Some(unit(value)) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn disjunction(&mut self) -> Result<Node, Refused> {
        let mut alternatives = vec![self.alternative()?];
        while self.eat('|') {
            alternatives.push(self.alternative()?);
        }
        if crate::plant::on("rx-alt-reversed") {
            alternatives.reverse();
        }
        Ok(if alternatives.len() == 1 {
            alternatives.pop().unwrap_or(Node::Empty)
        } else {
            Node::Alt(alternatives)
        })
    }

    fn alternative(&mut self) -> Result<Node, Refused> {
        let mut terms = Vec::new();
        while let Some(next) = self.peek() {
            if next == unit('|') || next == unit(')') {
                break;
            }
            terms.push(self.term()?);
        }
        Ok(match terms.len() {
            0 => Node::Empty,
            1 => terms.pop().unwrap_or(Node::Empty),
            _ => Node::Concat(terms),
        })
    }

    fn term(&mut self) -> Result<Node, Refused> {
        let groups_before = self.groups;
        let Some(next) = self.peek() else {
            return Err(self.refuse("the end of the pattern"));
        };
        let atom = match char::from_u32(u32::from(next)) {
            Some('^') => {
                self.at += 1;
                return self.unquantified(Node::Assert(Assertion::Start));
            }
            Some('$') => {
                self.at += 1;
                return self.unquantified(Node::Assert(Assertion::End));
            }
            Some('(') => {
                self.at += 1;
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return Err(self.refuse("groups nested deeper than 32"));
                }
                let node = if self.eat('?') {
                    if self.eat(':') {
                        Node::Group(Box::new(self.disjunction()?), None)
                    } else if self.eat('=') {
                        Node::Look(Box::new(self.disjunction()?), false)
                    } else if self.eat('!') {
                        Node::Look(Box::new(self.disjunction()?), true)
                    } else {
                        return Err(self.refuse("a group kind outside the subset (lookbehind or a named group)"));
                    }
                } else {
                    self.groups += 1;
                    let number = self.groups;
                    Node::Group(Box::new(self.disjunction()?), Some(number))
                };
                if !self.eat(')') {
                    return Err(self.refuse("an unterminated group"));
                }
                self.depth -= 1;
                if matches!(node, Node::Look(..)) {
                    return self.unquantified(node);
                }
                node
            }
            Some('.') => {
                self.at += 1;
                if self.flags.unicode {
                    return Err(self.refuse("`.` under the u flag"));
                }
                Node::Set(dot())
            }
            Some('[') => {
                self.at += 1;
                Node::Set(self.class()?)
            }
            Some('\\') => {
                self.at += 1;
                match self.peek().and_then(|value| char::from_u32(u32::from(value))) {
                    Some('b') => {
                        self.at += 1;
                        return self.unquantified(Node::Assert(Assertion::Boundary));
                    }
                    Some('B') => {
                        self.at += 1;
                        return self.unquantified(Node::Assert(Assertion::NotBoundary));
                    }
                    _ => match self.escape(false)? {
                        Atom::Unit(value) => self.literal(value)?,
                        Atom::Class(class) => self.class_escape_node(class)?,
                    },
                }
            }
            Some('*' | '+' | '?') => return Err(self.refuse("a quantifier with nothing to repeat")),
            Some(')') => return Err(self.refuse("an unmatched )")),
            Some(']' | '{' | '}') => return Err(self.refuse("an unescaped ], { or } (Annex B literal, outside the subset)")),
            _ => {
                self.at += 1;
                self.literal(next)?
            }
        };
        self.quantified(atom, groups_before)
    }

    /// An assertion: a quantifier after it is refused (V8 refuses most; Annex B allows one after a lookahead).
    fn unquantified(&mut self, node: Node) -> Result<Node, Refused> {
        if matches!(self.peek().and_then(|value| char::from_u32(u32::from(value))), Some('*' | '+' | '?' | '{')) {
            return Err(self.refuse("a quantified assertion"));
        }
        Ok(node)
    }

    fn literal(&self, value: u16) -> Result<Node, Refused> {
        if self.flags.unicode && (0xd800..=0xdfff).contains(&value) {
            return Err(self.refuse("a surrogate or astral character under the u flag"));
        }
        if self.flags.ignore_case && value >= 0x80 {
            return Err(self.refuse("a non-ASCII character under the i flag"));
        }
        Ok(Node::Unit(value))
    }

    fn class_escape_node(&self, class: ClassEscape) -> Result<Node, Refused> {
        if self.flags.unicode && class.negated() {
            return Err(self.refuse("\\S, \\D or \\W under the u flag"));
        }
        Ok(Node::Set(Set {
            ranges: normalized(class.ranges()),
            negated: false,
        }))
    }

    fn quantified(&mut self, atom: Node, groups_before: usize) -> Result<Node, Refused> {
        let Some(next) = self.peek() else { return Ok(atom) };
        let (min, max) = match char::from_u32(u32::from(next)) {
            Some('*') => {
                self.at += 1;
                (0, None)
            }
            Some('+') => {
                self.at += 1;
                (1, None)
            }
            Some('?') => {
                self.at += 1;
                (0, Some(1))
            }
            Some('{') => {
                self.at += 1;
                let min = self.number()?;
                let max = if self.eat(',') {
                    if self.peek() == Some(unit('}')) { None } else { Some(self.number()?) }
                } else {
                    Some(min)
                };
                if !self.eat('}') {
                    return Err(self.refuse("a malformed {n,m} quantifier"));
                }
                if max.is_some_and(|max| max < min) {
                    return Err(self.refuse("a quantifier whose bounds are out of order"));
                }
                (min, max)
            }
            _ => return Ok(atom),
        };
        let greedy = !self.eat('?');
        if matches!(self.peek().and_then(|value| char::from_u32(u32::from(value))), Some('*' | '+' | '?' | '{')) {
            return Err(self.refuse("a quantifier with nothing to repeat"));
        }
        Ok(Node::Repeat {
            node: Box::new(atom),
            min,
            max,
            greedy,
            first: groups_before + 1,
            count: self.groups - groups_before,
        })
    }

    fn number(&mut self) -> Result<u32, Refused> {
        let start = self.at;
        let mut value: u32 = 0;
        while let Some(digit) = self.peek().filter(|value| (unit('0')..=unit('9')).contains(value)) {
            value = value.saturating_mul(10).saturating_add(u32::from(digit - unit('0')));
            self.at += 1;
        }
        if self.at == start {
            return Err(self.refuse("a malformed {n,m} quantifier"));
        }
        if value > MAX_BOUND {
            return Err(self.refuse("a quantifier bound above 1000"));
        }
        Ok(value)
    }

    /// After a backslash: a character or class escape (`in_class`: inside `[...]`).
    fn escape(&mut self, in_class: bool) -> Result<Atom, Refused> {
        let Some(value) = self.peek() else {
            return Err(self.refuse("a backslash at the end of the pattern"));
        };
        self.at += 1;
        let atom = match char::from_u32(u32::from(value)) {
            Some('d') => Atom::Class(ClassEscape::Digit(false)),
            Some('D') => Atom::Class(ClassEscape::Digit(true)),
            Some('s') => Atom::Class(ClassEscape::Space(false)),
            Some('S') => Atom::Class(ClassEscape::Space(true)),
            Some('w') => Atom::Class(ClassEscape::Word(false)),
            Some('W') => Atom::Class(ClassEscape::Word(true)),
            Some('n') => Atom::Unit(0x0a),
            Some('r') => Atom::Unit(0x0d),
            Some('t') => Atom::Unit(0x09),
            Some('u') => {
                let digits: Option<Vec<u16>> = (0..4).map(|offset| self.peek_at(offset).and_then(hex)).collect();
                let Some(digits) = digits else {
                    return Err(self.refuse("a \\u escape without four hex digits"));
                };
                self.at += 4;
                let value = digits.iter().fold(0u16, |sum, digit| sum * 16 + digit);
                if self.flags.unicode && (0xd800..=0xdfff).contains(&value) {
                    return Err(self.refuse("a surrogate escape under the u flag"));
                }
                Atom::Unit(value)
            }
            Some('x') => {
                let digits: Option<Vec<u16>> = (0..2).map(|offset| self.peek_at(offset).and_then(hex)).collect();
                let Some(digits) = digits else {
                    return Err(self.refuse("a \\x escape without two hex digits"));
                };
                self.at += 2;
                Atom::Unit(digits[0] * 16 + digits[1])
            }
            Some('p') if self.flags.unicode => {
                let expected: Vec<u16> = "{Cc}".encode_utf16().collect();
                if self.source.get(self.at..self.at + expected.len()) != Some(&expected[..]) {
                    return Err(self.refuse("a property escape other than \\p{Cc}"));
                }
                self.at += expected.len();
                Atom::Class(ClassEscape::Control)
            }
            Some('-') if in_class || !self.flags.unicode => Atom::Unit(value),
            _ if is_syntax(value) => Atom::Unit(value),
            _ => return Err(self.refuse("an escape outside the subset")),
        };
        if self.flags.ignore_case
            && let Atom::Unit(value) = atom
            && value >= 0x80
        {
            return Err(self.refuse("a non-ASCII character under the i flag"));
        }
        Ok(atom)
    }

    fn class(&mut self) -> Result<Set, Refused> {
        let negated = self.eat('^');
        if negated && self.flags.unicode {
            return Err(self.refuse("a negated class under the u flag"));
        }
        let mut ranges: Vec<(u16, u16)> = Vec::new();
        loop {
            let Some(next) = self.peek() else {
                return Err(self.refuse("an unterminated class"));
            };
            if next == unit(']') {
                self.at += 1;
                break;
            }
            let first = self.class_atom()?;
            if self.peek() == Some(unit('-')) && self.peek_at(1).is_some_and(|after| after != unit(']')) {
                self.at += 1;
                let last = self.class_atom()?;
                let (Atom::Unit(low), Atom::Unit(high)) = (first, last) else {
                    return Err(self.refuse("a class range with a class escape at an end (Annex B, outside the subset)"));
                };
                if low > high {
                    return Err(self.refuse("a class range out of order"));
                }
                if crate::plant::on("rx-range-exclusive") && high > low {
                    ranges.push((low, high - 1));
                } else {
                    ranges.push((low, high));
                }
                continue;
            }
            match first {
                Atom::Unit(value) => ranges.push((value, value)),
                Atom::Class(class) => {
                    if self.flags.unicode && class.negated() {
                        return Err(self.refuse("\\S, \\D or \\W under the u flag"));
                    }
                    ranges.extend(class.ranges());
                }
            }
        }
        Ok(Set {
            ranges: normalized(ranges),
            negated,
        })
    }

    fn class_atom(&mut self) -> Result<Atom, Refused> {
        let Some(value) = self.peek() else {
            return Err(self.refuse("an unterminated class"));
        };
        self.at += 1;
        if value == unit('\\') {
            if self.peek() == Some(unit('b')) || self.peek() == Some(unit('B')) {
                return Err(self.refuse("\\b or \\B in a class"));
            }
            return self.escape(true);
        }
        if self.flags.unicode && (0xd800..=0xdfff).contains(&value) {
            return Err(self.refuse("a surrogate or astral character under the u flag"));
        }
        if self.flags.ignore_case && value >= 0x80 {
            return Err(self.refuse("a non-ASCII character under the i flag"));
        }
        Ok(Atom::Unit(value))
    }
}
