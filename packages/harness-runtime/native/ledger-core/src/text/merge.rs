//! Whether two operations changed the same place of a text.
//!
//! `apply_mutation_text` puts an operation's hunks into the run list wherever
//! their base text stands. That is right for different places. Where another
//! operation changed the same place after the base was taken, both insertions
//! stay and the text is a mixture neither wrote. The JavaScript did that; this
//! module, which it has no counterpart for, decides it at the publication:
//! `changed_since` finds what others changed, `Concurrent::merge` answers with
//! the merged runs or with a conflict. The stored format is unchanged, and no
//! reader calls this.
//!
//! **The line.** Places are positions of the base text.
//! - A hunk that touches a word is a change of that word (letters, digits and
//!   `_`; a number's points belong to it, so `1.0.0` is one word). An added or
//!   removed line is also looked at as that line where the difference reads it
//!   shifted (`b\nfoo ` before `c` for the line `foo b\n`).
//! - Conflict: overlapping hunks; two insertions at one point unless both are
//!   whole lines; an insertion inside a line directly beside text the other
//!   operation replaced or deleted on that line.
//! - Not a conflict: both sides have the same text at the place, or the others
//!   brought the base's own text back. The operation's hunk then replaces
//!   theirs, so the text stands once, and still stands when either is undone.
//! - Whatever is left must give exactly the text in which every hunk stands at
//!   its place; if the run list gives another one, it is a conflict too.

use std::collections::HashSet;

use super::apply::{Edit, apply_edits, edits_of};
use super::{Range, Run, enabled, js_add, mutation_text};
use crate::js::JsStr;

/// What other operations made of `start..end` of the base text.
struct Hunk {
    start: usize,
    end: usize,
    text: Vec<u8>,
    /// Their visible runs there, as ranges, in the text's order.
    runs: Vec<Range>,
}

/// What other operations changed since the base was taken.
pub struct Concurrent {
    base: Vec<u8>,
    hunks: Vec<Hunk>,
}

/// `changed_since`'s answer.
pub enum Since {
    Nothing,
    Changed(Concurrent),
    /// The run list does not hold the base's runs in their order.
    Unknown,
}

/// `Concurrent::merge`'s answer.
#[derive(Debug)]
pub enum Merged {
    Runs(Vec<Run>),
    Conflict,
}

/// What the visible runs of `runs` changed in `base`, an earlier state's
/// visible runs. Walks both lists once and copies nothing while they agree.
pub fn changed_since(runs: &[Run], base: &[&Run], inactive: &HashSet<JsStr>) -> Since {
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut open = false;
    let mut position = 0usize;
    let mut pieces = base.iter().filter(|piece| !piece.text.is_empty());
    let mut piece = pieces.next();
    let mut within = 0usize;
    for run in runs.iter().filter(|run| !run.text.is_empty()) {
        let visible = enabled(run.owner.as_ref(), inactive)
            && !run.deleted_by.iter().any(|id| enabled(Some(id), inactive));
        let size = run.text.len();
        let of_base = piece.is_some_and(|piece| {
            run.start == js_add(piece.start, within as i64) && run.id == piece.id
        });
        if !of_base && !visible {
            continue;
        }
        if of_base && visible {
            open = false;
        } else {
            if !open {
                hunks.push(Hunk {
                    start: position,
                    end: position,
                    text: Vec::new(),
                    runs: Vec::new(),
                });
                open = true;
            }
            let hunk = hunks.last_mut().expect("a hunk is open");
            if of_base {
                hunk.end += size;
            } else {
                hunk.text.extend_from_slice(&run.text);
                hunk.runs.push(Range {
                    id: run.id.clone(),
                    start: run.start,
                    length: size as i64,
                });
            }
        }
        if let (true, Some(current)) = (of_base, piece) {
            position += size;
            within += size;
            if within > current.text.len() {
                return Since::Unknown;
            }
            if within == current.text.len() {
                piece = pieces.next();
                within = 0;
            }
        }
    }
    if piece.is_some() {
        return Since::Unknown;
    }
    if hunks.is_empty() {
        return Since::Nothing;
    }
    let base = base
        .iter()
        .flat_map(|run| run.text.iter().copied())
        .collect();
    Since::Changed(Concurrent { base, hunks })
}

/// The character that ends at `at`, and where it starts.
fn char_before(text: &[u8], at: usize) -> Option<(char, usize)> {
    let start = (at.saturating_sub(4)..at)
        .rev()
        .find(|&start| text[start] & 0xC0 != 0x80)?;
    Some((decode(&text[start..at]), start))
}

/// The character at `at`, and where it ends.
fn char_at(text: &[u8], at: usize) -> Option<(char, usize)> {
    let end = (at + 1..=text.len()).find(|&end| end == text.len() || text[end] & 0xC0 != 0x80)?;
    Some((decode(&text[at..end]), end))
}

fn decode(bytes: &[u8]) -> char {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| text.chars().next())
        .unwrap_or(char::REPLACEMENT_CHARACTER)
}

/// A character of a word. Scripts written without spaces (Han, kana) have no
/// words this can see: each of their characters stands alone.
fn word(char: char) -> bool {
    match char {
        '_' | '\u{300}'..='\u{36f}' => true,
        '\u{3040}'..='\u{30ff}'
        | '\u{3400}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}'
        | '\u{20000}'..='\u{3ffff}' => false,
        _ => char.is_alphanumeric(),
    }
}

/// Whether the characters on both sides of `at` belong to one word.
fn joins(text: &[u8], at: usize) -> bool {
    let (Some((left, start)), Some((right, end))) = (char_before(text, at), char_at(text, at))
    else {
        return false;
    };
    let digit = |found: Option<(char, usize)>| found.is_some_and(|(char, _)| char.is_ascii_digit());
    match (left, right) {
        ('.', right) => right.is_ascii_digit() && digit(char_before(text, start)),
        (left, '.') => left.is_ascii_digit() && digit(char_at(text, end)),
        (left, right) => word(left) && word(right),
    }
}

fn line_start(text: &[u8], at: usize) -> bool {
    at == 0 || text[at - 1] == b'\n'
}

fn line_end(text: &[u8], at: usize) -> bool {
    at == text.len() || text[at] == b'\n'
}

/// Whether `at..at + size` of `text` is whole lines: with their ends, or with
/// the ends before them.
fn whole_lines(text: &[u8], at: usize, size: usize) -> bool {
    size > 0
        && ((line_start(text, at) && text[at + size - 1] == b'\n')
            || (text[at] == b'\n' && line_end(text, at + size)))
}

/// Where a hunk stands in the base text.
#[derive(Clone, Copy)]
struct Place {
    /// As whole lines if it adds or removes some, else widened to words.
    read: (usize, usize),
    /// How far the whole lines stand from the hunk as it was made.
    by: isize,
    lines: bool,
}

impl Place {
    /// From the first to the last position the hunk as made or as read holds.
    fn span(&self) -> (usize, usize) {
        let made = |at: usize| at.strict_add_signed(-self.by);
        (
            self.read.0.min(made(self.read.0)),
            self.read.1.max(made(self.read.1)),
        )
    }
}

/// Whether two places share text, or one is a point inside the other. Two
/// equal points do not overlap.
fn overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1 && (a.0 < a.1 || b.0 < b.1)
}

/// Whether an insertion inside a line stands directly beside `other`'s
/// changed text on that line. Beside removed whole lines it does not when the
/// line it is on stays.
fn beside(base: &[u8], insertion: &Place, other: &Place) -> bool {
    let (at, end) = insertion.read;
    let (from, to) = other.read;
    if at < end || insertion.lines || from == to || (at != from && at != to) {
        return false;
    }
    if !other.lines {
        return true;
    }
    // Lines removed with their ends hold the line at `from`, lines removed
    // with the ends before them the one at `to`.
    (at == from && line_start(base, from) && base[to - 1] == b'\n')
        || (at == to && base[from] == b'\n' && line_end(base, to))
}

fn conflicting(base: &[u8], a: &Place, b: &Place) -> bool {
    let point = a.read.0 == a.read.1 && a.read == b.read;
    overlap(a.read, b.read)
        || (point && !a.lines && !b.lines)
        || beside(base, a, b)
        || beside(base, b, a)
}

/// How far `cut..cut + size` of `text`, an inserted or a removed piece, moves
/// for it to be whole lines while the rest of the text stays the same:
/// negative to the left. `left` and `right` are the room there is.
fn lines_at(text: &[u8], cut: usize, size: usize, left: usize, right: usize) -> Option<isize> {
    let whole = |at: usize| whole_lines(text, at, size);
    if whole(cut) {
        return Some(0);
    }
    for by in 1..=left {
        if text[cut - by] != text[cut + size - by] {
            break;
        }
        if whole(cut - by) {
            return Some(-(by as isize));
        }
    }
    for by in 1..=right {
        if text[cut + by - 1] != text[cut + size + by - 1] {
            break;
        }
        if whole(cut + by) {
            return Some(by as isize);
        }
    }
    None
}

/// The places of `hunks` (`start`, `end`, bytes inserted), which make `side`
/// of `base`.
fn places(base: &[u8], side: &[u8], hunks: &[(usize, usize, usize)]) -> Vec<Place> {
    let mut places = Vec::with_capacity(hunks.len());
    // Where the hunk starts in `side`, less where it starts in `base`.
    let mut shift = 0isize;
    let mut before = 0usize;
    for (index, &(start, end, inserted)) in hunks.iter().enumerate() {
        let after = hunks.get(index + 1).map_or(base.len(), |next| next.0);
        let at = start.strict_add_signed(shift);
        // Hunks of one side stay apart.
        let room = (
            (start - before).saturating_sub(usize::from(index > 0)),
            (after - end).saturating_sub(usize::from(index + 1 < hunks.len())),
        );
        let lines = match (end - start, inserted) {
            (0, size) => lines_at(side, at, size, room.0, room.1),
            (size, 0) => lines_at(base, start, size, room.0, room.1),
            _ => None,
        };
        places.push(match lines {
            Some(by) => Place {
                read: (start.strict_add_signed(by), end.strict_add_signed(by)),
                by,
                lines: true,
            },
            None => {
                let (mut from, mut to) = (start, end);
                if joins(base, start) || joins(side, at) {
                    while let Some((_, earlier)) = char_before(base, from) {
                        from = earlier;
                        if !joins(base, from) {
                            break;
                        }
                    }
                }
                if joins(base, end) || joins(side, at + inserted) {
                    while let Some((_, later)) = char_at(base, to) {
                        to = later;
                        if !joins(base, to) {
                            break;
                        }
                    }
                }
                Place {
                    read: (from, to),
                    by: 0,
                    lines: false,
                }
            }
        });
        shift += inserted as isize - (end - start) as isize;
        before = end;
    }
    places
}

/// `hunks` (`start`, `end`, text) applied to `from..to` of `base`.
fn text_of<'a>(
    base: &[u8],
    (from, to): (usize, usize),
    hunks: impl Iterator<Item = (usize, usize, &'a [u8])>,
) -> Vec<u8> {
    let mut text = Vec::new();
    let mut position = from;
    for (start, end, inserted) in hunks {
        text.extend_from_slice(&base[position..start]);
        text.extend_from_slice(inserted);
        position = end;
    }
    text.extend_from_slice(&base[position..to]);
    text
}

/// Hunks of both sides that overlap, by index: `theirs`, `ours`.
struct Cluster {
    span: (usize, usize),
    theirs: std::ops::Range<usize>,
    ours: std::ops::Range<usize>,
}

/// The hunks of both sides in the base's order, those that share a place
/// together.
fn clusters(theirs: &[Place], ours: &[Place]) -> Vec<Cluster> {
    let mut clusters: Vec<Cluster> = Vec::new();
    let (mut t, mut o) = (0, 0);
    while t < theirs.len() || o < ours.len() {
        let next = |list: &[Place], at: usize| list.get(at).map(Place::span);
        let (their, our) = (next(theirs, t), next(ours, o));
        let from_theirs = our.is_none_or(|our| their.is_some_and(|their| their <= our));
        let span = if from_theirs { their } else { our }.expect("a hunk is left");
        let joined = clusters.last_mut().filter(|cluster| {
            overlap(cluster.span, span) || (span.0 == span.1 && cluster.span == span)
        });
        let cluster = match joined {
            Some(cluster) => {
                cluster.span.1 = cluster.span.1.max(span.1);
                cluster
            }
            None => clusters.push_mut(Cluster {
                span,
                theirs: t..t,
                ours: o..o,
            }),
        };
        if from_theirs {
            t += 1;
            cluster.theirs.end = t;
        } else {
            o += 1;
            cluster.ours.end = o;
        }
    }
    clusters
}

/// One hunk of the merged text, whole lines as such.
struct Piece {
    start: usize,
    end: usize,
    text: Vec<u8>,
    lines: bool,
}

impl Piece {
    /// The hunk `start..end` to `text`, read at its place.
    fn read(base: &[u8], start: usize, end: usize, text: &[u8], place: &Place) -> Piece {
        let by = place.by;
        let mut moved = text.to_vec();
        if start == end && by != 0 {
            let far = by.unsigned_abs();
            if by < 0 {
                moved = [&base[start - far..start], text].concat();
                moved.truncate(text.len());
            } else {
                moved = [text, &base[start..start + far]].concat().split_off(far);
            }
        }
        Piece {
            start: start.strict_add_signed(by),
            end: end.strict_add_signed(by),
            text: moved,
            lines: place.lines,
        }
    }
}

/// Whether `text` is `base` with every piece at its place and every added line
/// a line of its own. Two pieces at one point may stand in either order.
fn stands(base: &[u8], pieces: &[&Piece], text: &[u8]) -> bool {
    /// Where `text` goes on after `pieces`, if they stand at `at`.
    fn after(text: &[u8], mut at: usize, pieces: &[&Piece]) -> Option<usize> {
        for piece in pieces {
            let size = piece.text.len();
            if !text[at..].starts_with(&piece.text)
                || (piece.lines && size > 0 && !whole_lines(text, at, size))
            {
                return None;
            }
            at += size;
        }
        Some(at)
    }
    let mut pieces = pieces.to_vec();
    pieces.sort_by_key(|piece| (piece.start, piece.end));
    let (mut position, mut at) = (0usize, 0usize);
    for group in pieces.chunk_by(|a, b| a.end == b.start && a.start == b.end) {
        let first = group[0];
        if first.start < position || !text[at..].starts_with(&base[position..first.start]) {
            return false;
        }
        at += first.start - position;
        position = first.end;
        let turned: Vec<&Piece> = group.iter().rev().copied().collect();
        match after(text, at, group).or_else(|| after(text, at, &turned)) {
            Some(next) => at = next,
            None => return false,
        }
    }
    text[at..] == base[position..]
}

impl Concurrent {
    /// `applyMutationText` where others changed the text since `base`: the
    /// runs with the operation's hunks in them, or a conflict. `runs`, `base`
    /// and `inactive` are what `changed_since` read.
    pub fn merge(
        &self,
        runs: &[Run],
        base: &[&Run],
        after: &[u8],
        operation_id: &JsStr,
        inactive: &HashSet<JsStr>,
        hunk_budget: f64,
    ) -> Merged {
        let edits = edits_of(runs.len(), base, after, hunk_budget);
        if edits.is_empty() {
            return Merged::Runs(runs.to_vec());
        }
        let whole = (0, self.base.len());
        let current = text_of(
            &self.base,
            whole,
            self.hunks
                .iter()
                .map(|hunk| (hunk.start, hunk.end, &hunk.text[..])),
        );
        if let Some(plan) = self.plan(edits, &current, after) {
            let pieces: Vec<&Piece> = plan.theirs.iter().chain(&plan.ours).collect();
            let try_edits = |mut edits: Vec<Edit>| {
                for edit in &mut edits {
                    edit.before = self.first_run_at(edit);
                }
                let result = apply_edits(runs, base, &edits, operation_id);
                stands(&self.base, &pieces, &mutation_text(&result, inactive)).then_some(result)
            };
            // As the difference made the hunks, else as they are read.
            let read = plan.ours.iter().zip(&plan.edits).map(|(piece, edit)| Edit {
                start: piece.start as i64,
                removed: (piece.end - piece.start) as i64,
                inserted: piece.text.clone(),
                over: edit.over.clone(),
                before: None,
            });
            let read: Vec<Edit> = read.collect();
            if let Some(result) = try_edits(plan.edits).or_else(|| try_edits(read)) {
                return Merged::Runs(result);
            }
        }
        if current != after {
            return Merged::Conflict;
        }
        // The same text, read as other hunks: one replacement over all of them.
        let ours = edits_of(runs.len(), base, after, hunk_budget);
        let first = self.hunks[0].start.min(ours[0].start as usize);
        let last = |ends: Option<usize>| ends.expect("a hunk on both sides");
        let end = last(self.hunks.last().map(|hunk| hunk.end)).max(last(
            ours.last().map(|edit| (edit.start + edit.removed) as usize),
        ));
        let edit = Edit {
            start: first as i64,
            removed: (end - first) as i64,
            inserted: after[first..after.len() - (self.base.len() - end)].to_vec(),
            over: self
                .hunks
                .iter()
                .flat_map(|hunk| hunk.runs.clone())
                .collect(),
            before: None,
        };
        let result = apply_edits(runs, base, &[edit], operation_id);
        if mutation_text(&result, inactive) == after {
            Merged::Runs(result)
        } else {
            Merged::Conflict
        }
    }

    /// For an insertion before text the others replaced, their first run
    /// there: the ledger would put it behind that run, and an added line
    /// belongs before it.
    fn first_run_at(&self, edit: &Edit) -> Option<(JsStr, i64)> {
        let at = edit.start as usize;
        if edit.removed > 0 {
            return None;
        }
        let found = self
            .hunks
            .binary_search_by_key(&at, |hunk| hunk.start)
            .ok()?;
        let hunk = &self.hunks[found];
        let range = hunk.runs.first().filter(|_| hunk.end > at)?;
        Some((range.id.clone(), range.start))
    }

    /// The operation's hunks for the merged text, one over each place both
    /// sides changed alike, and what that text must hold; `None` for a
    /// conflict.
    fn plan(&self, edits: Vec<Edit>, current: &[u8], after: &[u8]) -> Option<Plan> {
        let base = &self.base[..];
        let their_hunks: Vec<_> = self
            .hunks
            .iter()
            .map(|hunk| (hunk.start, hunk.end, hunk.text.len()))
            .collect();
        let bounds = |edit: &Edit| (edit.start as usize, (edit.start + edit.removed) as usize);
        let our_hunks: Vec<_> = edits
            .iter()
            .map(|edit| {
                let (start, end) = bounds(edit);
                (start, end, edit.inserted.len())
            })
            .collect();
        let theirs = places(base, current, &their_hunks);
        let ours = places(base, after, &our_hunks);
        // The cluster in which one of our hunks replaces one of theirs.
        let mut settled = vec![usize::MAX; theirs.len()];
        let mut cluster_of = vec![0usize; ours.len()];
        let mut plan = Plan {
            edits: Vec::new(),
            ours: Vec::new(),
            theirs: Vec::new(),
        };
        let mut left = edits.into_iter();
        for (index, cluster) in clusters(&theirs, &ours).into_iter().enumerate() {
            cluster_of[cluster.ours.clone()].fill(index);
            let mine: Vec<Edit> = left.by_ref().take(cluster.ours.len()).collect();
            let others = &self.hunks[cluster.theirs.clone()];
            if !others.is_empty() && !mine.is_empty() {
                let (from, to) = cluster.span;
                let their_text = text_of(
                    base,
                    cluster.span,
                    others
                        .iter()
                        .map(|hunk| (hunk.start, hunk.end, &hunk.text[..])),
                );
                let our_text = text_of(
                    base,
                    cluster.span,
                    mine.iter().map(|edit| {
                        let (start, end) = bounds(edit);
                        (start, end, &edit.inserted[..])
                    }),
                );
                if their_text == our_text || their_text == base[from..to] {
                    settled[cluster.theirs.clone()].fill(index);
                    plan.ours.push(Piece {
                        start: from,
                        end: to,
                        text: our_text.clone(),
                        lines: false,
                    });
                    plan.edits.push(Edit {
                        start: from as i64,
                        removed: (to - from) as i64,
                        inserted: our_text,
                        over: others.iter().flat_map(|hunk| hunk.runs.clone()).collect(),
                        before: None,
                    });
                    continue;
                }
            }
            for (edit, place) in mine.into_iter().zip(&ours[cluster.ours.clone()]) {
                let (start, end) = bounds(&edit);
                plan.ours
                    .push(Piece::read(base, start, end, &edit.inserted, place));
                plan.edits.push(edit);
            }
        }
        let mut first = 0usize;
        for (our, cluster) in ours.iter().zip(&cluster_of) {
            let (from, to) = our.span();
            while first < theirs.len() && theirs[first].span().1 < from {
                first += 1;
            }
            for (their, settled) in theirs[first..].iter().zip(&settled[first..]) {
                if their.span().0 > to {
                    break;
                }
                if settled != cluster && conflicting(base, their, our) {
                    return None;
                }
            }
        }
        plan.theirs = self
            .hunks
            .iter()
            .zip(&theirs)
            .zip(&settled)
            .filter(|(_, settled)| **settled == usize::MAX)
            .map(|((hunk, place), _)| Piece::read(base, hunk.start, hunk.end, &hunk.text, place))
            .collect();
        Some(plan)
    }
}

/// How the operation's hunks go into the text, and all the hunks the text
/// must then hold.
struct Plan {
    edits: Vec<Edit>,
    /// `edits` as they are read, one for one.
    ours: Vec<Piece>,
    /// Theirs that no hunk of ours replaces.
    theirs: Vec<Piece>,
}
