//! The patch: how a new state reaches the JavaScript mirror, written relative to the state the mirror already holds
//! (the last one patched), so the JavaScript side rebuilds only what changed and keeps every other object as the
//! same object (React's selectors compare by identity).
//!
//! The rule is the engine's own identity: a value that is the same engine object as the one at the same place in the
//! previous state is `KEEP` (the mirror's object stays); a new object is written member by member, each member again
//! relative to the previous object's member of that key, so a part rebuilt around an unchanged `time` keeps that
//! `time`. Large maps and lists, which the reducer copies and changes in one or two places, are written as changes
//! (`OBJ_PATCH`: members set or deleted on a copy of the previous object; `ARR_PATCH`: runs of the previous list's
//! elements and new elements); a string that extends the previous string at that place by more than a few units is
//! written as its new tail (`APPEND`, a streamed part's text).
//!
//! Layout, little-endian, one value:
//! `KEEP` | `UNDEFINED` | `NULL` | `FALSE` | `TRUE` | `NUMBER` f64 | `STR` text | `APPEND` text |
//! `OBJ` u32 count, (key, value)* | `OBJ_PATCH` u32 count, (key, value | `DELETE`)* |
//! `ARR` u32 length, value* | `ARR_PATCH` u32 length, (`RUN` u32 start u32 count | `ITEM` u32 from value)* until
//! `length` elements are made (`from`: the previous element the item is written relative to, `NONE` for none).
//! A text is u32 `(units << 1) | 1` and that many UTF-16 units when it holds a lone surrogate, else u32 `bytes << 1`
//! and its UTF-8 bytes (most text, and what the JavaScript `TextDecoder` reads fastest). A key is a text.

use std::collections::{BTreeMap, HashMap};

use devryan_client_engine::js::{Elements, Journal, Kind, Obj, Props, Proto, Str, Touched, Units, Value, s};

pub const KEEP: u8 = 0;
pub const UNDEFINED: u8 = 1;
pub const NULL: u8 = 2;
pub const FALSE: u8 = 3;
pub const TRUE: u8 = 4;
pub const NUMBER: u8 = 5;
pub const STR: u8 = 6;
pub const APPEND: u8 = 7;
pub const OBJ: u8 = 8;
pub const OBJ_PATCH: u8 = 9;
pub const DELETE: u8 = 10;
pub const ARR: u8 = 11;
pub const ARR_PATCH: u8 = 12;
pub const RUN: u8 = 13;
pub const ITEM: u8 = 14;
/// `OBJ_PATCH`'s changes made on the previous object itself, not a copy: the reducer wrote into a slice the draft
/// did not copy (`createEventDraft` copies the slices an event's case writes), so the engine's object kept its
/// identity and the mirror's must too. No reducer case writes so since `message.updated` copies `part` (X6c-0).
pub const OBJ_EDIT: u8 = 15;
/// `ARR_PATCH` made on the previous list itself, for the same reason.
pub const ARR_EDIT: u8 = 16;
/// `ITEM`'s `from` when the item is written relative to nothing.
pub const NONE: u32 = u32::MAX;
/// The shortest previous string an `APPEND` extends (below it the whole string is cheaper than the check).
pub const APPEND_FROM: usize = 32;

/// A value the patch does not carry (a Map, an error, a function, an array with holes or members of its own): the
/// state the reducer keeps holds none, so meeting one is a failure, never a guess.
#[derive(Debug)]
pub struct Unsupported(pub String);

/// An object's members borrowed: the integer-like ones, then the others in order.
type MembersRef<'m> = (&'m BTreeMap<u32, Value>, &'m [(Str, Value)]);

pub struct Writer<'a> {
    out: &'a mut Vec<u8>,
}

fn same_value(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Object(left), Value::Object(right)) => left.same(right),
        (Value::String(left), Value::String(right)) => left == right,
        (Value::Number(left), Value::Number(right)) => left.to_bits() == right.to_bits(),
        (Value::Bool(left), Value::Bool(right)) => left == right,
        (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
        _ => false,
    }
}

fn well_formed(units: &[u16]) -> bool {
    char::decode_utf16(units.iter().copied()).all(|unit| unit.is_ok())
}

impl Writer<'_> {
    pub fn new(out: &mut Vec<u8>) -> Writer<'_> {
        Writer { out }
    }

    fn u8(&mut self, value: u8) {
        self.out.push(value);
    }

    fn u32(&mut self, value: u32) {
        self.out.extend_from_slice(&value.to_le_bytes());
    }

    fn len(value: usize) -> Result<u32, Unsupported> {
        u32::try_from(value).map_err(|_| Unsupported("a length past 2^32".to_owned()))
    }

    /// A string, read as it is kept (a narrow string is written from its bytes, not widened).
    fn string(&mut self, text: &Str) -> Result<(), Unsupported> {
        text.units(|units| match units {
            Units::Wide(units) => self.text(units),
            Units::Narrow(bytes) => {
                // Every unit below U+0100: well formed, so UTF-8, one or two bytes per unit.
                let at = self.out.len();
                self.u32(0);
                let start = self.out.len();
                for byte in bytes {
                    let mut buffer = [0u8; 4];
                    self.out.extend_from_slice(char::from(*byte).encode_utf8(&mut buffer).as_bytes());
                }
                let written = Writer::len(self.out.len() - start)?;
                if written > u32::MAX >> 1 {
                    return Err(Unsupported("a text past 2^31 bytes".to_owned()));
                }
                self.out[at..at + 4].copy_from_slice(&(written << 1).to_le_bytes());
                Ok(())
            }
        })
    }

    /// A text: UTF-8 when it is well formed, else its UTF-16 units.
    fn text(&mut self, units: &[u16]) -> Result<(), Unsupported> {
        if well_formed(units) {
            let at = self.out.len();
            self.u32(0);
            let start = self.out.len();
            for decoded in char::decode_utf16(units.iter().copied()) {
                let mut buffer = [0u8; 4];
                let character = decoded.unwrap_or(char::REPLACEMENT_CHARACTER);
                self.out.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
            }
            let bytes = Writer::len(self.out.len() - start)?;
            if bytes > u32::MAX >> 1 {
                return Err(Unsupported("a text past 2^31 bytes".to_owned()));
            }
            self.out[at..at + 4].copy_from_slice(&(bytes << 1).to_le_bytes());
        } else {
            let count = Writer::len(units.len())?;
            if count > u32::MAX >> 1 {
                return Err(Unsupported("a text past 2^31 units".to_owned()));
            }
            self.u32((count << 1) | 1);
            for unit in units {
                self.out.extend_from_slice(&unit.to_le_bytes());
            }
        }
        Ok(())
    }

    /// `new`, relative to `old` (the value at the same place in the previous state, if any).
    pub fn value(&mut self, new: &Value, old: Option<&Value>) -> Result<(), Unsupported> {
        if let Some(old) = old
            && same_value(new, old)
        {
            self.u8(KEEP);
            return Ok(());
        }
        match new {
            Value::Undefined => self.u8(UNDEFINED),
            Value::Null => self.u8(NULL),
            Value::Bool(false) => self.u8(FALSE),
            Value::Bool(true) => self.u8(TRUE),
            Value::Number(number) => {
                self.u8(NUMBER);
                self.out.extend_from_slice(&number.to_le_bytes());
            }
            Value::String(text) => match old {
                Some(Value::String(previous)) if previous.len() >= APPEND_FROM && text.len() > previous.len() && text.starts_with_str(previous) => {
                    self.u8(APPEND);
                    let tail: Str = text.units(|units| (previous.len()..units.len()).filter_map(|at| units.get(at)).collect());
                    self.string(&tail)?;
                }
                _ => {
                    self.u8(STR);
                    self.string(text)?;
                }
            },
            Value::Object(object) => self.object(object, old.and_then(Value::as_object))?,
        }
        Ok(())
    }

    fn object(&mut self, object: &Obj, old: Option<&Obj>) -> Result<(), Unsupported> {
        let data = object.borrow();
        match &data.kind {
            Kind::Object(Proto::Object) => {
                let previous = old.filter(|old| old.is_plain());
                match previous {
                    Some(previous) => {
                        let previous = previous.borrow();
                        if !self.object_patch(&data.props, previous.props.indexed_members(), previous.props.named_members())? {
                            self.object_whole(&data.props, Some((previous.props.indexed_members(), previous.props.named_members())))?;
                        }
                    }
                    None => self.object_whole(&data.props, None)?,
                }
            }
            Kind::Array { elements, class: None } if data.props.is_empty() => {
                if let Some(old) = old {
                    let previous = old.borrow();
                    if let Kind::Array { elements: before, class: None } = &previous.kind {
                        return self.array_patch(elements, &Writer::dense(before)?);
                    }
                }
                self.array_whole(elements)?;
            }
            _ => return Err(Unsupported("a value that is no plain object, array or primitive".to_owned())),
        }
        Ok(())
    }

    fn key_index(&mut self, index: u32) -> Result<(), Unsupported> {
        self.text(&s(&index.to_string()))
    }

    fn object_whole(&mut self, props: &Props, previous: Option<MembersRef<'_>>) -> Result<(), Unsupported> {
        self.u8(OBJ);
        self.u32(Writer::len(props.len())?);
        let named: Option<HashMap<&[u16], &Value>> = previous.map(|(_, named)| named.iter().map(|(key, value)| (&key[..], value)).collect());
        for (index, value) in props.indexed_members() {
            self.key_index(*index)?;
            self.value(value, previous.and_then(|(indexed, _)| indexed.get(index)))?;
        }
        for (key, value) in props.named_members() {
            self.text(key)?;
            self.value(value, named.as_ref().and_then(|named| named.get(&key[..]).copied()))?;
        }
        Ok(())
    }

    /// The members of `props` as changes on a copy of `previous`: `false` when a copy cannot reach `props`'s order
    /// (a kept key moved), and nothing is written then.
    fn object_patch(&mut self, props: &Props, previous_indexed: &BTreeMap<u32, Value>, previous_named: &[(Str, Value)]) -> Result<bool, Unsupported> {
        enum Change<'v> {
            Set(&'v [u16], &'v Value, Option<&'v Value>),
            SetIndex(u32, &'v Value, Option<&'v Value>),
            Delete(&'v [u16]),
            DeleteIndex(u32),
        }
        let mut changes: Vec<Change<'_>> = Vec::new();
        // Integer-like keys: their order is the number's, in the mirror too.
        for (index, value) in props.indexed_members() {
            let before = previous_indexed.get(index);
            if !before.is_some_and(|before| same_value(value, before)) {
                changes.push(Change::SetIndex(*index, value, before));
            }
        }
        for index in previous_indexed.keys() {
            if !props.indexed_members().contains_key(index) {
                changes.push(Change::DeleteIndex(*index));
            }
        }
        // Named keys: the copy keeps the previous order; deleted keys leave it, new keys go last.
        let (new, old) = (props.named_members(), previous_named);
        let (mut at_new, mut at_old) = (0, 0);
        while at_new < new.len() && at_old < old.len() {
            let ((key, value), (old_key, old_value)) = (&new[at_new], &old[at_old]);
            if key != old_key {
                break;
            }
            if !same_value(value, old_value) {
                changes.push(Change::Set(key, value, Some(old_value)));
            }
            at_new += 1;
            at_old += 1;
        }
        if at_new < new.len() && at_old < old.len() {
            // Off the lockstep: where each remaining previous key sits, then the remaining new keys in order.
            let positions: HashMap<&[u16], usize> = old[at_old..].iter().enumerate().map(|(at, (key, _))| (&key[..], at_old + at)).collect();
            let mut kept = vec![false; old.len()];
            let (mut last, mut added) = (None, false);
            for (key, value) in &new[at_new..] {
                match positions.get(&key[..]) {
                    Some(&position) => {
                        if added || last.is_some_and(|last| position < last) {
                            return Ok(false);
                        }
                        last = Some(position);
                        kept[position] = true;
                        if !same_value(value, &old[position].1) {
                            changes.push(Change::Set(key, value, Some(&old[position].1)));
                        }
                    }
                    None => {
                        added = true;
                        changes.push(Change::Set(key, value, None));
                    }
                }
            }
            for (position, (key, _)) in old.iter().enumerate().skip(at_old) {
                if !kept[position] {
                    changes.push(Change::Delete(key));
                }
            }
        } else {
            for (key, value) in &new[at_new..] {
                changes.push(Change::Set(key, value, None));
            }
            for (key, _) in &old[at_old..] {
                changes.push(Change::Delete(key));
            }
        }
        self.u8(OBJ_PATCH);
        self.u32(Writer::len(changes.len())?);
        // Deletions first, so a key deleted and set again goes last, as in the engine's object.
        for change in &changes {
            match change {
                Change::Delete(key) => {
                    self.text(key)?;
                    self.u8(DELETE);
                }
                Change::DeleteIndex(index) => {
                    self.key_index(*index)?;
                    self.u8(DELETE);
                }
                _ => {}
            }
        }
        for change in &changes {
            match change {
                Change::Set(key, value, before) => {
                    self.text(key)?;
                    self.value(value, *before)?;
                }
                Change::SetIndex(index, value, before) => {
                    self.key_index(*index)?;
                    self.value(value, *before)?;
                }
                _ => {}
            }
        }
        Ok(true)
    }

    fn dense(elements: &Elements) -> Result<Vec<&Value>, Unsupported> {
        let items: Vec<&Value> = elements.present().map(|(_, value)| value).collect();
        if items.len() != elements.len() as usize {
            return Err(Unsupported("an array with holes".to_owned()));
        }
        Ok(items)
    }

    fn array_whole(&mut self, elements: &Elements) -> Result<(), Unsupported> {
        let items = Writer::dense(elements)?;
        self.u8(ARR);
        self.u32(Writer::len(items.len())?);
        for item in items {
            self.value(item, None)?;
        }
        Ok(())
    }

    fn array_patch(&mut self, elements: &Elements, old: &[&Value]) -> Result<(), Unsupported> {
        let new = Writer::dense(elements)?;
        self.u8(ARR_PATCH);
        self.u32(Writer::len(new.len())?);
        let mut run: Option<(usize, usize)> = None;
        let mut where_old: Option<HashMap<u64, usize>> = None;
        let (mut at_new, mut at_old) = (0, 0);
        let flush = |writer: &mut Writer<'_>, run: &mut Option<(usize, usize)>| -> Result<(), Unsupported> {
            if let Some((start, count)) = run.take() {
                writer.u8(RUN);
                writer.u32(Writer::len(start)?);
                writer.u32(Writer::len(count)?);
            }
            Ok(())
        };
        while at_new < new.len() {
            let item = new[at_new];
            // The same element as the previous list's next one: the run goes on.
            let found = if at_old < old.len() && same_value(item, old[at_old]) {
                Some(at_old)
            } else if at_old + 1 < old.len() && same_value(item, old[at_old + 1]) {
                Some(at_old + 1)
            } else if let Value::Object(object) = item {
                let map = where_old.get_or_insert_with(|| {
                    old.iter()
                        .enumerate()
                        .filter_map(|(at, value)| value.as_object().map(|object| (object.id(), at)))
                        .collect()
                });
                map.get(&object.id())
                    .copied()
                    .filter(|&at| old[at].as_object().is_some_and(|candidate| candidate.same(object)))
            } else {
                None
            };
            match found {
                Some(position) => {
                    match &mut run {
                        Some((start, count)) if *start + *count == position => *count += 1,
                        _ => {
                            flush(self, &mut run)?;
                            run = Some((position, 1));
                        }
                    }
                    at_old = position + 1;
                }
                None => {
                    flush(self, &mut run)?;
                    // An insertion leaves the previous element where it is; a replacement is written relative to it.
                    let inserted = at_new + 1 < new.len() && at_old < old.len() && same_value(new[at_new + 1], old[at_old]);
                    self.u8(ITEM);
                    if !inserted && at_old < old.len() {
                        self.u32(Writer::len(at_old)?);
                        self.value(item, Some(old[at_old]))?;
                        at_old += 1;
                    } else {
                        self.u32(NONE);
                        self.value(item, None)?;
                    }
                }
            }
            at_new += 1;
        }
        flush(self, &mut run)
    }
}

/// One top-level slice as the mirror holds it: the value the last patch left there and, for a plain object or a list,
/// its members then. The members are kept apart from the object because the reducer may write into a slice in place
/// (see `OBJ_EDIT`): comparing the object with itself would then show nothing.
///
/// A plain-object slice also has a journal (`js::Journal`), attached to the slice's members when the patch left it:
/// every write and deletion on those members, and on every copy the shell's drafts make of them afterwards, is noted
/// there. When the next state's slice carries that same journal, it is the held slice plus the noted writes, so only
/// the noted keys are compared (`journaled_patch`); a slice with any other journal or none (a copy made before the last
/// patch, an object the reducer built) is compared member by member as before. Each patch attaches a new journal, so
/// a copy made before it can never pass for one made after.
struct Slice {
    key: Str,
    value: Value,
    members: Option<Members>,
    journal: Option<Journal>,
}

enum Members {
    Object { indexed: BTreeMap<u32, Value>, named: Vec<(Str, Value)> },
    Array(Vec<Value>),
}

impl Members {
    fn of(value: &Value) -> Option<Members> {
        let Value::Object(object) = value else { return None };
        let data = object.borrow();
        match &data.kind {
            Kind::Object(Proto::Object) => Some(Members::Object {
                indexed: data.props.indexed_members().clone(),
                named: data.props.named_members().to_vec(),
            }),
            Kind::Array { elements, class: None } if data.props.is_empty() => {
                let items: Vec<Value> = elements.present().map(|(_, value)| value.clone()).collect();
                (items.len() == elements.len() as usize).then_some(Members::Array(items))
            }
            _ => None,
        }
    }
}

/// The state the JavaScript mirror holds, as the patches left it: the state's slices and their members.
pub struct Visible {
    slices: Vec<Slice>,
}

impl Visible {
    fn of(props: &Props) -> Visible {
        Visible {
            slices: props
                .named_members()
                .iter()
                .map(|(key, value)| Slice {
                    key: key.clone(),
                    value: value.clone(),
                    members: Members::of(value),
                    journal: attach_journal(value),
                })
                .collect(),
        }
    }
}

/// A new journal on a plain-object slice's members (none for any other value).
fn attach_journal(value: &Value) -> Option<Journal> {
    let object = value.as_object().filter(|object| object.is_plain())?;
    let journal = Journal::default();
    object.borrow_mut().props.attach_journal(journal.clone());
    Some(journal)
}

#[cfg(test)]
thread_local! {
    static JOURNALED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many slice patches this thread wrote from a journal alone (tests).
#[cfg(test)]
pub fn journaled_patches() -> usize {
    JOURNALED.with(std::cell::Cell::get)
}

impl Members {
    #[cfg(test)]
    fn copy(&self) -> Members {
        match self {
            Members::Object { indexed, named } => Members::Object {
                indexed: indexed.clone(),
                named: named.clone(),
            },
            Members::Array(items) => Members::Array(items.clone()),
        }
    }
}

/// Under test, every patch `journaled_patch` writes is checked against the member-by-member patch from the held
/// members as they were (`before`): the same bytes, or a missed key would show here before any mirror diverged.
#[cfg(test)]
fn cross_check(written: &[u8], props: &Props, kept: bool, before: Option<Members>) {
    let Some(Members::Object { indexed, named }) = before else {
        panic!("a journaled patch of a slice held without members");
    };
    let mut walked = Vec::new();
    let mut writer = Writer::new(&mut walked);
    assert!(
        writer.object_patch(props, &indexed, &named).expect("the walk writes"),
        "the journaled patch kept an order the walk does not"
    );
    let changes = u32::from_le_bytes(walked[1..5].try_into().unwrap_or_default());
    if kept && changes == 0 {
        walked.clear();
    } else if kept {
        walked[0] = OBJ_EDIT;
    }
    assert_eq!(written, &walked[..], "the journaled patch differs from the member-by-member one");
}

/// A change `journaled_patch` found, in the order `object_patch` writes it.
enum Noted {
    DeleteIndex(u32),
    SetIndex(u32, Value, Option<Value>),
    Set(usize, Value),
}

impl Writer<'_> {
    /// A plain-object slice that carries the held slice's journal, from the noted keys alone: `None` (nothing written)
    /// when the noted keys do not show the held order kept, and the slice is then compared member by member. Else the
    /// patch `object_patch` would write (`OBJ_PATCH`, `OBJ_EDIT` when the slice is the held object, nothing when no
    /// member changed) and the held members brought up to date; `Some(false)` when nothing changed.
    ///
    /// Why the noted keys are enough: the slice is the held one plus writes that were all noted. An unnoted key was
    /// neither written nor deleted, so it is in both or in neither, with the same value, and the unnoted keys keep
    /// their order. With as many named members as the held slice, and every noted key that the slice has at the same
    /// position as in the held one, the two orders are the same (the unnoted keys fill the other positions, in their
    /// order), so a noted key the slice lacks was not held either: nothing moved and nothing named was deleted.
    fn journaled_patch(&mut self, props: &Props, kept: bool, held: &mut Slice, touched: Vec<Touched>) -> Result<Option<bool>, Unsupported> {
        let Some(Members::Object { indexed, named }) = &mut held.members else {
            return Ok(None);
        };
        if props.named_members().len() != named.len() {
            return Ok(None);
        }
        let new = props.named_members();
        let mut positions: Vec<usize> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        for key in &touched {
            match key {
                Touched::Index(index) => indices.push(*index),
                Touched::Named(key) => {
                    if let Some(position) = props.named_position(key) {
                        if named[position].0[..] != key[..] {
                            return Ok(None);
                        }
                        positions.push(position);
                    }
                }
            }
        }
        positions.sort_unstable();
        positions.dedup();
        indices.sort_unstable();
        indices.dedup();
        let mut changes: Vec<Noted> = Vec::new();
        for index in &indices {
            if !props.indexed_members().contains_key(index) && indexed.contains_key(index) {
                changes.push(Noted::DeleteIndex(*index));
            }
        }
        for index in &indices {
            if let Some(value) = props.indexed_members().get(index) {
                let before = indexed.get(index);
                if !before.is_some_and(|before| same_value(value, before)) {
                    changes.push(Noted::SetIndex(*index, value.clone(), before.cloned()));
                }
            }
        }
        for position in positions {
            if !same_value(&new[position].1, &named[position].1) {
                changes.push(Noted::Set(position, new[position].1.clone()));
            }
        }
        if changes.is_empty() {
            if kept {
                return Ok(Some(false));
            }
            self.u8(OBJ_PATCH);
            self.u32(0);
            return Ok(Some(true));
        }
        self.u8(if kept { OBJ_EDIT } else { OBJ_PATCH });
        self.u32(Writer::len(changes.len())?);
        for change in &changes {
            match change {
                Noted::DeleteIndex(index) => {
                    self.key_index(*index)?;
                    self.u8(DELETE);
                    indexed.remove(index);
                }
                Noted::SetIndex(index, value, before) => {
                    self.key_index(*index)?;
                    self.value(value, before.as_ref())?;
                    indexed.insert(*index, value.clone());
                }
                Noted::Set(position, value) => {
                    self.text(&named[*position].0)?;
                    self.value(value, Some(&named[*position].1))?;
                    named[*position].1 = value.clone();
                }
            }
        }
        Ok(Some(true))
    }

    /// A slice relative to what the mirror holds, the held slice brought up to date: `false` (nothing written) when
    /// it did not change.
    fn slice(&mut self, value: &Value, held: &mut Slice) -> Result<bool, Unsupported> {
        let kept = same_value(value, &held.value);
        if let (Value::Object(object), Some(journal)) = (value, held.journal.clone()) {
            let data = object.borrow();
            if matches!(data.kind, Kind::Object(Proto::Object)) && data.props.journal().is_some_and(|carried| carried.same(&journal)) {
                let touched = journal.take();
                #[cfg(test)]
                let before = held.members.as_ref().map(Members::copy);
                let at = self.out.len();
                if let Some(changed) = self.journaled_patch(&data.props, kept, held, touched)? {
                    #[cfg(test)]
                    {
                        cross_check(&self.out[at..], &data.props, kept, before);
                        JOURNALED.with(|count| count.set(count.get() + 1));
                    }
                    held.value = value.clone();
                    return Ok(changed);
                }
                self.out.truncate(at);
            }
        }
        let changed = self.slice_walked(value, held, kept)?;
        if changed {
            held.members = Members::of(value);
            held.value = value.clone();
        }
        Ok(changed)
    }

    /// A slice compared member by member with the held one (`slice` without a journal).
    fn slice_walked(&mut self, value: &Value, held: &Slice, kept: bool) -> Result<bool, Unsupported> {
        let (Value::Object(object), Some(members)) = (value, &held.members) else {
            if kept {
                return Ok(false);
            }
            self.value(value, Some(&held.value))?;
            return Ok(true);
        };
        let data = object.borrow();
        let at = self.out.len();
        match (&data.kind, members) {
            (Kind::Object(Proto::Object), Members::Object { indexed, named }) => {
                if !self.object_patch(&data.props, indexed, named)? {
                    if kept {
                        return Err(Unsupported("a slice whose keys the reducer reordered in place".to_owned()));
                    }
                    self.object_whole(&data.props, Some((indexed, named)))?;
                    return Ok(true);
                }
                let changes = u32::from_le_bytes(self.out[at + 1..at + 5].try_into().unwrap_or_default());
                if kept {
                    if changes == 0 {
                        self.out.truncate(at);
                        return Ok(false);
                    }
                    self.out[at] = OBJ_EDIT;
                }
                Ok(true)
            }
            (Kind::Array { elements, class: None }, Members::Array(items)) if data.props.is_empty() => {
                let old: Vec<&Value> = items.iter().collect();
                if kept {
                    let new = Writer::dense(elements)?;
                    if new.len() == old.len() && new.iter().zip(&old).all(|(new, old)| same_value(new, old)) {
                        return Ok(false);
                    }
                }
                self.array_patch(elements, &old)?;
                if kept {
                    self.out[at] = ARR_EDIT;
                }
                Ok(true)
            }
            _ => {
                if kept {
                    return Err(Unsupported("a slice that changed kind in place".to_owned()));
                }
                self.value(value, None)?;
                Ok(true)
            }
        }
    }
}

/// The patch from the state the mirror holds (`visible`; none before the first) to `next`, and what the mirror holds
/// after it. Empty when nothing the mirror holds changed. Every slice is compared member by member with what the
/// mirror holds, so a slice the reducer wrote into in place is caught (`OBJ_EDIT`); a list or object inside a slice is
/// compared by identity, the reducer's rule for everything below its slices.
pub fn write_state_patch(out: &mut Vec<u8>, next: &Value, visible: Option<Visible>) -> Result<Visible, Unsupported> {
    out.clear();
    let Value::Object(state) = next else {
        return Err(Unsupported("a state that is no object".to_owned()));
    };
    let data = state.borrow();
    if !matches!(data.kind, Kind::Object(Proto::Object)) || !data.props.indexed_members().is_empty() {
        return Err(Unsupported("a state that is no plain object with named slices".to_owned()));
    }
    let Some(mut visible) = visible else {
        Writer::new(out).value(next, None)?;
        return Ok(Visible::of(&data.props));
    };
    let named = data.props.named_members();
    if named.len() != visible.slices.len() || named.iter().zip(&visible.slices).any(|((key, _), slice)| key[..] != slice.key[..]) {
        return Err(Unsupported("a state whose slices changed".to_owned()));
    }
    let mut writer = Writer::new(out);
    writer.u8(OBJ_PATCH);
    writer.u32(0);
    let mut changes = 0u32;
    for ((key, value), held) in named.iter().zip(visible.slices.iter_mut()) {
        let at = writer.out.len();
        writer.text(key)?;
        if writer.slice(value, held)? {
            changes += 1;
        } else {
            writer.out.truncate(at);
        }
        // A new journal for what comes after this patch: a copy made before it keeps the old one.
        held.journal = attach_journal(value);
    }
    if changes == 0 {
        out.clear();
    } else {
        out[1..5].copy_from_slice(&changes.to_le_bytes());
    }
    Ok(visible)
}

/// `next` relative to `previous`, any two values (empty when they are the same object): the state goes through
/// `write_state_patch`.
pub fn write_patch(out: &mut Vec<u8>, next: &Value, previous: &Value) -> Result<(), Unsupported> {
    out.clear();
    if let (Value::Object(next), Value::Object(previous)) = (next, previous)
        && next.same(previous)
    {
        return Ok(());
    }
    Writer::new(out).value(next, Some(previous))
}

/// A whole value with nothing to keep (the first state, a coalesced delta).
pub fn write_value(out: &mut Vec<u8>, value: &Value) -> Result<(), Unsupported> {
    out.clear();
    Writer::new(out).value(value, None)
}

/// Rust text as engine text (tests).
pub fn text(value: &str) -> Str {
    s(value)
}
