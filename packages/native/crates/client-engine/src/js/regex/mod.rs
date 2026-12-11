//! Regular expressions (package C10, decision CD3): an in-house engine for
//! exactly the subset the client engine's TypeScript uses, with no
//! third-party crate, reproducing V8 (Electron's renderer, decision CD2).
//!
//! - `parse`: the subset's grammar, refusing everything else (`Refused`);
//! - `program`: the backtracking matcher over UTF-16 code units;
//! - this module: `RegExp` objects (`lastIndex` with `g`) and the methods of
//!   ES2025 §22.2.6 and §22.1.3 (`exec`, `test`, `match`, `matchAll`,
//!   `replace`, `replaceAll`, `split`, `search`) with `GetSubstitution`.
//!
//! The subset, its refusals and its proof are in research file 34 §2 and the
//! C10 report; the per-push census (`scripts/client-conformance/regex-census.mjs`)
//! holds every product pattern to it.

mod parse;
mod program;

use super::Js;
use super::value::{Str, Value};

pub use parse::MAX_BOUND;

/// Why a pattern is refused: outside the subset (valid JavaScript or not).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "regular expression outside the engine's subset: {}", self.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub global: bool,
    pub ignore_case: bool,
    pub unicode: bool,
}

impl Flags {
    /// The flags text: `g`, `i` and `u`, each at most once (V8 refuses a repeat; any other flag is outside the subset).
    pub fn parse(text: &str) -> Result<Flags, Refused> {
        let mut flags = Flags::default();
        for character in text.chars() {
            let slot = match character {
                'g' => &mut flags.global,
                'i' => &mut flags.ignore_case,
                'u' => &mut flags.unicode,
                _ => return Err(Refused(format!("the flag {character:?}"))),
            };
            if *slot {
                return Err(Refused(format!("the flag {character:?} twice")));
            }
            *slot = true;
        }
        if flags.unicode && flags.ignore_case {
            return Err(Refused("the flags i and u together (Unicode case folding)".to_owned()));
        }
        if flags.unicode && flags.global {
            return Err(Refused("the flags g and u together (lastIndex by code point)".to_owned()));
        }
        Ok(flags)
    }
}

/// A compiled pattern (what a `RegExp` literal or a constant `new RegExp` holds).
#[derive(Debug)]
pub struct Regex {
    program: program::Program,
    groups: usize,
    pub flags: Flags,
}

/// One match: the whole match and each group, `None` where a group took no part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub index: usize,
    pub end: usize,
    /// Group 1 onward.
    pub groups: Vec<Option<(usize, usize)>>,
}

impl Match {
    /// The matched text.
    pub fn text(&self, input: &[u16]) -> Str {
        input[self.index..self.end].into()
    }

    /// Group `number` (from 1), `None` for undefined.
    pub fn group(&self, input: &[u16], number: usize) -> Option<Str> {
        self.groups.get(number - 1).copied().flatten().map(|(start, end)| input[start..end].into())
    }
}

impl Regex {
    /// Compiles `source` (UTF-16) under `flags` (`g`, `i`, `u`).
    pub fn new(source: &[u16], flags: &str) -> Result<Regex, Refused> {
        let flags = Flags::parse(flags)?;
        let parsed = parse::parse(source, flags)?;
        let program = program::Program::compile(&parsed.node, parsed.groups, flags.ignore_case);
        Ok(Regex {
            program,
            groups: parsed.groups,
            flags,
        })
    }

    /// Compiles Rust text (a literal's source copied from the TypeScript).
    pub fn compile(source: &str, flags: &str) -> Result<Regex, Refused> {
        Regex::new(&source.encode_utf16().collect::<Vec<u16>>(), flags)
    }

    /// The number of capturing groups.
    pub fn groups(&self) -> usize {
        self.groups
    }

    /// One attempt anchored at `at` (a sticky match).
    pub fn match_at(&self, input: &[u16], at: usize) -> Option<Match> {
        let mut machine = program::Machine::default();
        self.attempt(&mut machine, input, at)
    }

    fn attempt(&self, machine: &mut program::Machine, input: &[u16], at: usize) -> Option<Match> {
        let slots = self.program.run(machine, input, at)?;
        let groups = (1..=self.groups)
            .map(|group| {
                let (start, end) = (slots[2 * group], slots[2 * group + 1]);
                (start >= 0 && end >= 0).then_some((start as usize, end as usize))
            })
            .collect();
        Some(Match {
            index: slots[0] as usize,
            end: slots[1] as usize,
            groups,
        })
    }

    /// The first match at or after `from`: RegExpBuiltinExec's loop, start positions advanced by AdvanceStringIndex
    /// (by code point under `u`, as Electron's V8 does; a `lastIndex` inside a surrogate pair, which only `g` with
    /// `u` could give and the subset refuses, is where V8 departs from the specification).
    fn search_from(&self, input: &[u16], from: usize) -> Option<Match> {
        let mut machine = program::Machine::default();
        let step_by_code_point = self.flags.unicode && !crate::plant::on("rx-scan-by-code-unit");
        let mut at = from;
        while at <= input.len() {
            if let Some(found) = self.attempt(&mut machine, input, at) {
                return Some(found);
            }
            at = if step_by_code_point { advance(input, at, true) } else { at + 1 };
        }
        None
    }
}

/// A pattern literal of the TypeScript, compiled once per process on first use (after the runner has chosen its
/// plant). Every literal a family uses is in the census (`tests/regex-census.json`), whose cargo test proves it inside
/// the subset, so a refusal here is a defect of the port and panics with the pattern.
pub struct Literal {
    source: &'static str,
    flags: &'static str,
    cell: std::sync::OnceLock<std::sync::Arc<Regex>>,
}

impl Literal {
    pub const fn new(source: &'static str, flags: &'static str) -> Literal {
        Literal {
            source,
            flags,
            cell: std::sync::OnceLock::new(),
        }
    }

    pub fn regex(&self) -> std::sync::Arc<Regex> {
        self.cell
            .get_or_init(|| {
                std::sync::Arc::new(Regex::compile(self.source, self.flags).unwrap_or_else(|refused| panic!("/{}/{}: {refused}", self.source, self.flags)))
            })
            .clone()
    }

    /// A fresh `RegExp` object of the literal (`lastIndex` 0), as each evaluation of a module constant's methods sees
    /// it when nothing observes `lastIndex` between calls.
    pub fn regexp(&self) -> RegExp {
        RegExp::new(self.regex())
    }

    /// `pattern.test(input)` on a fresh object.
    pub fn test(&self, input: &[u16]) -> bool {
        self.regexp().test(input)
    }

    /// `input.replace(pattern, template)`.
    pub fn replace(&self, input: &[u16], template: &str) -> Str {
        let template: Vec<u16> = template.encode_utf16().collect();
        self.regexp()
            .replace(input, Replacement::Template(&template))
            .unwrap_or_else(|_| unreachable!("a template replacement never throws"))
    }
}

/// AdvanceStringIndex (ES §22.2.7.3).
pub fn advance(input: &[u16], index: usize, unicode: bool) -> usize {
    if crate::plant::on("rx-empty-advance-two") {
        return index + 2;
    }
    if !unicode || crate::plant::on("rx-unicode-advance-unit") || index + 1 >= input.len() {
        return index + 1;
    }
    if (0xd800..=0xdbff).contains(&input[index]) && (0xdc00..=0xdfff).contains(&input[index + 1]) {
        index + 2
    } else {
        index + 1
    }
}

/// A `RegExp` object: its pattern and its `lastIndex` (an integer here: the client sets no other).
#[derive(Clone, Debug)]
pub struct RegExp {
    pub regex: std::sync::Arc<Regex>,
    pub last_index: usize,
}

/// What a replacement is: a template (`GetSubstitution`) or a function the engine calls.
pub enum Replacement<'a> {
    Template(&'a [u16]),
    /// Called with the match, each group (`undefined` when not taken), the position and the input; its answer goes
    /// through `ToString`.
    Function(&'a mut dyn FnMut(&[Value]) -> Js),
}

impl RegExp {
    pub fn new(regex: std::sync::Arc<Regex>) -> RegExp {
        RegExp { regex, last_index: 0 }
    }

    /// `exec` (RegExpBuiltinExec, ES §22.2.7.2).
    pub fn exec(&mut self, input: &[u16]) -> Option<Match> {
        let global = self.regex.flags.global;
        let from = if global { self.last_index } else { 0 };
        if from > input.len() {
            if global {
                self.last_index = 0;
            }
            return None;
        }
        match self.regex.search_from(input, from) {
            Some(found) => {
                if global {
                    self.last_index = found.end;
                }
                Some(found)
            }
            None => {
                if global && !crate::plant::on("rx-failure-keeps-last-index") {
                    self.last_index = 0;
                }
                None
            }
        }
    }

    /// `test`.
    pub fn test(&mut self, input: &[u16]) -> bool {
        self.exec(input).is_some()
    }

    /// `String.prototype.match` without `g`: `exec`.
    pub fn match_first(&mut self, input: &[u16]) -> Option<Match> {
        self.exec(input)
    }

    /// The matches `@@match` with `g` and `@@replace` collect: `lastIndex` from 0, past an empty match by one unit (or
    /// code point under `u`); `lastIndex` ends at 0.
    fn all(&mut self, input: &[u16]) -> Vec<Match> {
        self.last_index = 0;
        let mut out = Vec::new();
        while let Some(found) = self.exec(input) {
            if found.index == found.end {
                self.last_index = advance(input, self.last_index, self.regex.flags.unicode);
            }
            out.push(found);
        }
        out
    }

    /// `String.prototype.match` with `g`: every match's text, `None` (null) for none.
    pub fn match_global(&mut self, input: &[u16]) -> Option<Vec<Str>> {
        let found = self.all(input);
        if found.is_empty() {
            None
        } else {
            Some(found.iter().map(|item| item.text(input)).collect())
        }
    }

    /// `String.prototype.matchAll`: a TypeError without `g`; from a copy of the pattern starting at this `lastIndex`,
    /// which it leaves alone.
    pub fn match_all(&self, input: &[u16]) -> Js<Vec<Match>> {
        if !self.regex.flags.global {
            return Err(super::error("TypeError", "String.prototype.matchAll called with a non-global RegExp argument"));
        }
        let mut copy = RegExp {
            regex: self.regex.clone(),
            last_index: if crate::plant::on("rx-match-all-from-zero") { 0 } else { self.last_index },
        };
        let mut out = Vec::new();
        while let Some(found) = copy.exec(input) {
            if found.index == found.end {
                copy.last_index = advance(input, copy.last_index, self.regex.flags.unicode);
            }
            out.push(found);
        }
        Ok(out)
    }

    /// `String.prototype.replace` (RegExp.prototype[@@replace], ES §22.2.6.11).
    pub fn replace(&mut self, input: &[u16], replacement: Replacement<'_>) -> Js<Str> {
        let found = if self.regex.flags.global {
            self.all(input)
        } else {
            self.exec(input).into_iter().collect()
        };
        let mut out: Vec<u16> = Vec::with_capacity(input.len());
        let mut next = 0;
        let mut replacement = replacement;
        for item in &found {
            let position = item.index;
            let piece: Str = match &mut replacement {
                Replacement::Template(template) => substitution(input, item, template),
                Replacement::Function(function) => {
                    let mut args = vec![Value::String(item.text(input))];
                    for number in 1..=self.regex.groups {
                        args.push(item.group(input, number).map_or(Value::Undefined, Value::String));
                    }
                    let reported = if crate::plant::on("rx-function-position") { position + 1 } else { position };
                    args.push(Value::Number(reported as f64));
                    args.push(Value::String(input.into()));
                    super::to_string(&function(&args)?)?
                }
            };
            if position >= next {
                out.extend_from_slice(&input[next..position]);
                out.extend_from_slice(&piece);
                next = item.end;
            }
        }
        if next < input.len() {
            out.extend_from_slice(&input[next..]);
        }
        Ok(out.into())
    }

    /// `String.prototype.replaceAll`: a TypeError without `g`, else `replace`.
    pub fn replace_all(&mut self, input: &[u16], replacement: Replacement<'_>) -> Js<Str> {
        if !self.regex.flags.global {
            return Err(super::error("TypeError", "replaceAll must be called with a global RegExp"));
        }
        self.replace(input, replacement)
    }

    /// `String.prototype.search`: the first match's index from 0, or -1; `lastIndex` as it was.
    pub fn search(&mut self, input: &[u16]) -> isize {
        let previous = self.last_index;
        self.last_index = 0;
        let found = self.exec(input);
        if !crate::plant::on("rx-search-resets-last-index") {
            self.last_index = previous;
        }
        found.map_or(-1, |item| item.index as isize)
    }

    /// `String.prototype.split` (RegExp.prototype[@@split], ES §22.2.6.14): `limit` already `ToUint32`'d (`None` for
    /// undefined); each piece a string, each group `None` when it took no part. The splitter is a sticky copy, so
    /// this object's `lastIndex` is left alone.
    pub fn split(&self, input: &[u16], limit: Option<u32>) -> Vec<Option<Str>> {
        let limit = limit.unwrap_or(u32::MAX) as usize;
        let mut out: Vec<Option<Str>> = Vec::new();
        if limit == 0 {
            return out;
        }
        let size = input.len();
        if size == 0 {
            if crate::plant::on("rx-split-empty-input") || self.regex.match_at(input, 0).is_some() {
                return out;
            }
            out.push(Some(input.into()));
            return out;
        }
        let full = |out: &Vec<Option<Str>>| {
            if crate::plant::on("rx-split-limit-plus-one") {
                out.len() > limit
            } else {
                out.len() == limit
            }
        };
        let unicode = self.regex.flags.unicode;
        let mut machine = program::Machine::default();
        let (mut p, mut q) = (0, 0);
        while q < size {
            let Some(found) = self.regex.attempt(&mut machine, input, q) else {
                q = advance(input, q, unicode);
                continue;
            };
            let e = found.end.min(size);
            if e == p {
                q = advance(input, q, unicode);
                continue;
            }
            out.push(Some(input[p..q].into()));
            if full(&out) {
                return out;
            }
            p = e;
            if !crate::plant::on("rx-split-groups-dropped") {
                for number in 1..=self.regex.groups {
                    out.push(found.group(input, number));
                    if full(&out) {
                        return out;
                    }
                }
            }
            q = p;
        }
        out.push(Some(input[p..size].into()));
        out
    }
}

/// GetSubstitution (ES §22.1.3.19.1) without named groups: `$$`, `$&`, `` $` ``, `$'`, `$n` and `$nn`.
pub fn substitution(input: &[u16], found: &Match, template: &[u16]) -> Str {
    let dollar = u16::from(b'$');
    let digit = |value: Option<&u16>| {
        value
            .filter(|value| (u16::from(b'0')..=u16::from(b'9')).contains(value))
            .map(|value| usize::from(*value - u16::from(b'0')))
    };
    let captures = found.groups.len();
    let mut out = Vec::with_capacity(template.len());
    let mut at = 0;
    while at < template.len() {
        let unit = template[at];
        if unit != dollar || at + 1 >= template.len() {
            out.push(unit);
            at += 1;
            continue;
        }
        let next = template[at + 1];
        match char::from_u32(u32::from(next)) {
            Some('$') => {
                out.push(dollar);
                at += 2;
            }
            Some('&') => {
                out.extend_from_slice(&input[found.index..found.end]);
                at += 2;
            }
            Some('`') => {
                let end = if crate::plant::on("rx-before-includes-match") {
                    found.end
                } else {
                    found.index
                };
                out.extend_from_slice(&input[..end]);
                at += 2;
            }
            Some('\'') => {
                let tail = if crate::plant::on("rx-after-off-by-one") { found.end + 1 } else { found.end };
                out.extend_from_slice(&input[tail.min(input.len())..]);
                at += 2;
            }
            Some('0'..='9') => {
                let first = digit(template.get(at + 1)).unwrap_or(0);
                let second = digit(template.get(at + 2));
                let (mut index, mut length) = match second {
                    Some(second) => (first * 10 + second, 2),
                    None => (first, 1),
                };
                if index > captures && length == 2 && !crate::plant::on("rx-two-digit-no-fallback") {
                    index = first;
                    length = 1;
                }
                let zero = index == 0 && crate::plant::on("rx-dollar-zero-whole");
                if zero {
                    out.extend_from_slice(&input[found.index..found.end]);
                } else if (1..=captures).contains(&index) {
                    if let Some((start, end)) = found.groups[index - 1] {
                        out.extend_from_slice(&input[start..end]);
                    }
                } else {
                    out.extend_from_slice(&template[at..at + 1 + length]);
                }
                at += 1 + length;
            }
            _ => {
                out.push(dollar);
                at += 1;
            }
        }
    }
    out.into()
}

#[cfg(test)]
mod tests;
