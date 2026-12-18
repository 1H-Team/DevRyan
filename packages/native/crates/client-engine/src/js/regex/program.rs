//! The matcher: the tree compiled to a small program, run by a backtracking
//! machine over UTF-16 code units with an explicit stack (no recursion) in
//! irregexp's order, which is the specification's (ES2025 §22.2.2): the
//! leftmost start, alternatives left to right, a greedy quantifier's longest
//! count first and a lazy one's shortest, the captures inside a quantified
//! atom reset at the start of each iteration (RepeatMatcher step 4), an
//! iteration past the minimum that matches empty refused (RepeatMatcher's
//! step 2.b), a lookahead matched once as a sub-match that is never
//! re-entered (atomic) and whose captures stay (positive) or never escape
//! (negative). Every register write is logged on a trail and undone when a
//! choice point is resumed, so a choice sees the state it was made in. There
//! is no step limit: a limit would be a difference V8 does not have.

use super::parse::{Assertion, Node, Set};

#[derive(Clone, Debug)]
enum Inst {
    Unit(u16),
    Set(usize),
    Assert(Assertion),
    /// Try `first`, keep `second` as a choice.
    Split {
        first: usize,
        second: usize,
    },
    Jump(usize),
    Save(usize),
    /// Reset the capture slots `from..to` (an iteration's start).
    Clear {
        from: usize,
        to: usize,
    },
    RepInit(usize),
    RepLoop {
        reg: usize,
        min: u32,
        max: Option<u32>,
        greedy: bool,
        enter: usize,
        exit: usize,
    },
    RepEnter(usize),
    RepTail {
        reg: usize,
        min: u32,
        again: usize,
    },
    /// A quantified single unit or set with no group inside (no empty iteration is possible).
    RepOne {
        matcher: Box<Inst>,
        min: u32,
        max: Option<u32>,
        greedy: bool,
    },
    LookStart {
        negative: bool,
        after: usize,
    },
    LookEnd,
    Match,
}

/// A compiled pattern.
#[derive(Debug)]
pub struct Program {
    insts: Vec<Inst>,
    sets: Vec<Set>,
    /// Capture slots: two per group, the whole match's included.
    slots: usize,
    registers: usize,
    ignore_case: bool,
}

#[derive(Clone, Copy)]
enum Trail {
    Slot(usize, isize),
    Count(usize, u32),
    Start(usize, usize),
}

#[derive(Clone, Copy)]
enum Choice {
    Resume {
        pc: usize,
        pos: usize,
        trail: usize,
    },
    /// A greedy single-unit loop that can give back units down to `low`.
    GiveBack {
        pc: usize,
        low: usize,
        pos: usize,
        trail: usize,
    },
    /// A lazy single-unit loop that can take one more unit (`taken` so far).
    TakeMore {
        pc: usize,
        matcher: usize,
        pos: usize,
        taken: u32,
        max: Option<u32>,
        trail: usize,
    },
    Barrier {
        negative: bool,
        after: usize,
        pos: usize,
        trail: usize,
    },
}

/// The registers and stacks of one run, kept between start positions.
#[derive(Default)]
pub struct Machine {
    slots: Vec<isize>,
    counts: Vec<u32>,
    starts: Vec<usize>,
    trail: Vec<Trail>,
    choices: Vec<Choice>,
}

fn word(text: &[u16], at: usize) -> bool {
    let Some(&value) = text.get(at) else { return false };
    if crate::plant::on("rx-boundary-surrogate") && (0xd800..=0xdfff).contains(&value) {
        return true;
    }
    matches!(value, 0x30..=0x39 | 0x41..=0x5a | 0x5f | 0x61..=0x7a)
}

fn other_case(value: u16) -> Option<u16> {
    match value {
        0x41..=0x5a => Some(value + 32),
        0x61..=0x7a => Some(value - 32),
        _ => None,
    }
}

/// Canonicalize (ES §22.2.2.7.3) without `u`: a non-ASCII unit never folds to ASCII, and the parser refuses every
/// non-ASCII character an `i` pattern could hold, so folding ASCII letters is the whole rule.
fn fold_non_ascii(value: u16) -> Option<u16> {
    if !crate::plant::on("rx-fold-non-ascii") || value < 0x80 {
        return None;
    }
    let character = char::from_u32(u32::from(value))?;
    let mut upper = character.to_uppercase();
    let first = upper.next()?;
    if upper.next().is_some() || u32::from(first) > 0xffff {
        return None;
    }
    Some(first as u16)
}

fn in_ranges(ranges: &[(u16, u16)], value: u16) -> bool {
    ranges
        .binary_search_by(|&(low, high)| {
            if high < value {
                std::cmp::Ordering::Less
            } else if low > value {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

impl Program {
    pub fn compile(node: &Node, groups: usize, ignore_case: bool) -> Program {
        let mut program = Program {
            insts: Vec::new(),
            sets: Vec::new(),
            slots: 2 * (groups + 1),
            registers: 0,
            ignore_case,
        };
        program.insts.push(Inst::Save(0));
        program.emit(node);
        program.insts.push(Inst::Save(1));
        program.insts.push(Inst::Match);
        program
    }

    fn at(&self) -> usize {
        self.insts.len()
    }

    fn single(&mut self, node: &Node) -> Option<Inst> {
        match node {
            Node::Unit(value) => Some(Inst::Unit(*value)),
            Node::Set(set) => {
                self.sets.push(set.clone());
                Some(Inst::Set(self.sets.len() - 1))
            }
            Node::Group(inner, None) => self.single(inner),
            _ => None,
        }
    }

    fn emit(&mut self, node: &Node) {
        match node {
            Node::Empty => {}
            Node::Unit(_) | Node::Set(_) => {
                let inst = self.single(node).unwrap_or(Inst::Match);
                self.insts.push(inst);
            }
            Node::Assert(kind) => self.insts.push(Inst::Assert(*kind)),
            Node::Group(inner, number) => {
                if let Some(number) = number {
                    self.insts.push(Inst::Save(2 * number));
                    self.emit(inner);
                    self.insts.push(Inst::Save(2 * number + 1));
                } else {
                    self.emit(inner);
                }
            }
            Node::Look(inner, negative) => {
                let start = self.at();
                self.insts.push(Inst::LookStart { negative: *negative, after: 0 });
                self.emit(inner);
                self.insts.push(Inst::LookEnd);
                let after = self.at();
                self.insts[start] = Inst::LookStart { negative: *negative, after };
            }
            Node::Concat(items) => {
                for item in items {
                    self.emit(item);
                }
            }
            Node::Alt(items) => {
                let mut jumps = Vec::new();
                for (index, item) in items.iter().enumerate() {
                    if index + 1 < items.len() {
                        let split = self.at();
                        self.insts.push(Inst::Split { first: split + 1, second: 0 });
                        self.emit(item);
                        jumps.push(self.at());
                        self.insts.push(Inst::Jump(0));
                        let next = self.at();
                        self.insts[split] = Inst::Split {
                            first: split + 1,
                            second: next,
                        };
                    } else {
                        self.emit(item);
                    }
                }
                let end = self.at();
                for jump in jumps {
                    self.insts[jump] = Inst::Jump(end);
                }
            }
            Node::Repeat {
                node: inner,
                min,
                max,
                greedy,
                first,
                count,
            } => {
                let greedy = *greedy || crate::plant::on("rx-lazy-greedy");
                let max = if !greedy && crate::plant::on("rx-lazy-max-ignored") { None } else { *max };
                if max == Some(0) {
                    return;
                }
                if *count == 0
                    && let Some(matcher) = self.single(inner)
                {
                    self.insts.push(Inst::RepOne {
                        matcher: Box::new(matcher),
                        min: *min,
                        max,
                        greedy,
                    });
                    return;
                }
                let reg = self.registers;
                self.registers += 1;
                self.insts.push(Inst::RepInit(reg));
                let again = self.at();
                self.insts.push(Inst::Jump(0));
                let enter = self.at();
                self.insts.push(Inst::RepEnter(reg));
                if *count > 0 && !crate::plant::on("rx-captures-kept") {
                    self.insts.push(Inst::Clear {
                        from: 2 * first,
                        to: 2 * (first + count),
                    });
                }
                self.emit(inner);
                self.insts.push(Inst::RepTail { reg, min: *min, again });
                let exit = self.at();
                self.insts[again] = Inst::RepLoop {
                    reg,
                    min: *min,
                    max,
                    greedy,
                    enter,
                    exit,
                };
            }
        }
    }

    fn matches(&self, inst: &Inst, value: u16) -> bool {
        match inst {
            Inst::Unit(expected) => {
                value == *expected
                    || (self.ignore_case && other_case(value) == Some(*expected))
                    || fold_non_ascii(value).is_some_and(|folded| folded == *expected || other_case(folded) == Some(*expected))
            }
            Inst::Set(index) => {
                let set = &self.sets[*index];
                let mut found = in_ranges(&set.ranges, value);
                if !found && self.ignore_case {
                    found = other_case(value).is_some_and(|other| in_ranges(&set.ranges, other))
                        || fold_non_ascii(value)
                            .is_some_and(|folded| in_ranges(&set.ranges, folded) || other_case(folded).is_some_and(|other| in_ranges(&set.ranges, other)));
                }
                found != set.negated
            }
            _ => false,
        }
    }

    fn assert(kind: Assertion, text: &[u16], pos: usize) -> bool {
        match kind {
            Assertion::Start => pos == 0,
            Assertion::End => pos == text.len() || (crate::plant::on("rx-end-before-newline") && pos + 1 == text.len() && text[pos] == 0x0a),
            Assertion::Boundary | Assertion::NotBoundary => {
                let before = pos > 0 && word(text, pos - 1);
                let boundary = before != word(text, pos);
                boundary == (kind == Assertion::Boundary)
            }
        }
    }

    /// One attempt anchored at `start`: the capture slots of the match, or `None`.
    pub fn run(&self, machine: &mut Machine, text: &[u16], start: usize) -> Option<Vec<isize>> {
        machine.slots.clear();
        machine.slots.resize(self.slots, -1);
        machine.counts.clear();
        machine.counts.resize(self.registers, 0);
        machine.starts.clear();
        machine.starts.resize(self.registers, 0);
        machine.trail.clear();
        machine.choices.clear();
        let mut pc = 0;
        let mut pos = start;
        loop {
            let mut fail = false;
            match &self.insts[pc] {
                inst @ (Inst::Unit(_) | Inst::Set(_)) => {
                    if pos < text.len() && self.matches(inst, text[pos]) {
                        pos += 1;
                        pc += 1;
                    } else {
                        fail = true;
                    }
                }
                Inst::Assert(kind) => {
                    if Self::assert(*kind, text, pos) {
                        pc += 1;
                    } else {
                        fail = true;
                    }
                }
                Inst::Split { first, second } => {
                    machine.choices.push(Choice::Resume {
                        pc: *second,
                        pos,
                        trail: machine.trail.len(),
                    });
                    pc = *first;
                }
                Inst::Jump(target) => pc = *target,
                Inst::Save(slot) => {
                    machine.trail.push(Trail::Slot(*slot, machine.slots[*slot]));
                    machine.slots[*slot] = pos as isize;
                    pc += 1;
                }
                Inst::Clear { from, to } => {
                    for slot in *from..*to {
                        if machine.slots[slot] != -1 {
                            machine.trail.push(Trail::Slot(slot, machine.slots[slot]));
                            machine.slots[slot] = -1;
                        }
                    }
                    pc += 1;
                }
                Inst::RepInit(reg) => {
                    machine.trail.push(Trail::Count(*reg, machine.counts[*reg]));
                    machine.counts[*reg] = 0;
                    pc += 1;
                }
                Inst::RepLoop {
                    reg,
                    min,
                    max,
                    greedy,
                    enter,
                    exit,
                } => {
                    let count = machine.counts[*reg];
                    if max.is_some_and(|max| count >= max) {
                        pc = *exit;
                    } else if count < *min {
                        pc = *enter;
                    } else if *greedy {
                        machine.choices.push(Choice::Resume {
                            pc: *exit,
                            pos,
                            trail: machine.trail.len(),
                        });
                        pc = *enter;
                    } else {
                        machine.choices.push(Choice::Resume {
                            pc: *enter,
                            pos,
                            trail: machine.trail.len(),
                        });
                        pc = *exit;
                    }
                }
                Inst::RepEnter(reg) => {
                    machine.trail.push(Trail::Start(*reg, machine.starts[*reg]));
                    machine.starts[*reg] = pos;
                    pc += 1;
                }
                Inst::RepTail { reg, min, again } => {
                    let count = machine.counts[*reg];
                    let checked = count >= *min || crate::plant::on("rx-empty-check-within-min");
                    if checked && pos == machine.starts[*reg] {
                        fail = true;
                    } else {
                        machine.trail.push(Trail::Count(*reg, count));
                        machine.counts[*reg] = count.saturating_add(1);
                        pc = *again;
                    }
                }
                Inst::RepOne { matcher, min, max, greedy } => {
                    let mut taken: u32 = 0;
                    let limit = if *greedy { *max } else { Some(*min) };
                    while limit.is_none_or(|limit| taken < limit) && pos < text.len() && self.matches(matcher, text[pos]) {
                        pos += 1;
                        taken += 1;
                    }
                    if taken < *min {
                        fail = true;
                    } else {
                        let trail = machine.trail.len();
                        if *greedy {
                            if taken > *min {
                                machine.choices.push(Choice::GiveBack {
                                    pc: pc + 1,
                                    low: pos - (taken - *min) as usize,
                                    pos,
                                    trail,
                                });
                            }
                        } else if max.is_none_or(|max| taken < max) {
                            machine.choices.push(Choice::TakeMore {
                                pc: pc + 1,
                                matcher: pc,
                                pos,
                                taken,
                                max: *max,
                                trail,
                            });
                        }
                        pc += 1;
                    }
                }
                Inst::LookStart { negative, after } => {
                    machine.choices.push(Choice::Barrier {
                        negative: *negative,
                        after: *after,
                        pos,
                        trail: machine.trail.len(),
                    });
                    pc += 1;
                }
                Inst::LookEnd => {
                    let Some(at) = machine.choices.iter().rposition(|choice| matches!(choice, Choice::Barrier { .. })) else {
                        unreachable!("a lookahead's end without its barrier");
                    };
                    let Choice::Barrier {
                        negative, after, pos: saved, ..
                    } = machine.choices[at]
                    else {
                        unreachable!()
                    };
                    machine.choices.truncate(at);
                    if negative {
                        fail = true;
                    } else {
                        if !crate::plant::on("rx-lookahead-consumes") {
                            pos = saved;
                        }
                        pc = after;
                    }
                }
                Inst::Match => return Some(machine.slots.clone()),
            }
            if !fail {
                continue;
            }
            // Backtrack: the latest choice, with the registers as they were when it was made.
            loop {
                let choice = machine.choices.pop()?;
                let trail = match choice {
                    Choice::Resume { trail, .. } | Choice::GiveBack { trail, .. } | Choice::TakeMore { trail, .. } | Choice::Barrier { trail, .. } => trail,
                };
                while machine.trail.len() > trail {
                    match machine.trail.pop() {
                        Some(Trail::Slot(slot, old)) => machine.slots[slot] = old,
                        Some(Trail::Count(reg, old)) => machine.counts[reg] = old,
                        Some(Trail::Start(reg, old)) => machine.starts[reg] = old,
                        None => break,
                    }
                }
                match choice {
                    Choice::Resume { pc: target, pos: at, .. } => {
                        pc = target;
                        pos = at;
                        break;
                    }
                    Choice::GiveBack {
                        pc: target,
                        low,
                        pos: at,
                        trail,
                    } => {
                        pos = at - 1;
                        if pos > low {
                            machine.choices.push(Choice::GiveBack { pc: target, low, pos, trail });
                        }
                        pc = target;
                        break;
                    }
                    Choice::TakeMore {
                        pc: target,
                        matcher,
                        pos: at,
                        taken,
                        max,
                        trail,
                    } => {
                        let Inst::RepOne { matcher: inst, .. } = &self.insts[matcher] else {
                            unreachable!()
                        };
                        if at < text.len() && self.matches(inst, text[at]) {
                            let taken = taken + 1;
                            if max.is_none_or(|max| taken < max) {
                                machine.choices.push(Choice::TakeMore {
                                    pc: target,
                                    matcher,
                                    pos: at + 1,
                                    taken,
                                    max,
                                    trail,
                                });
                            }
                            pos = at + 1;
                            pc = target;
                            break;
                        }
                    }
                    Choice::Barrier { negative, after, pos: at, .. } => {
                        if negative {
                            pos = at;
                            pc = after;
                            break;
                        }
                    }
                }
            }
        }
    }
}
