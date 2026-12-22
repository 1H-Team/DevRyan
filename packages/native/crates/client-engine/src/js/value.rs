//! JavaScript values as the ported families see them: primitives, and
//! objects with identity (`Rc` pointer plus a number of its own, so a freed
//! object's address is never taken for a new one), V8's own-property order
//! (integer-like keys ascending, then insertion order), holes in arrays,
//! Map and Set insertion order, errors, functions and platform values the
//! engine only carries (a codec tree kept as it came).

use std::any::Any;
use std::cell::{Cell as Flag, OnceCell, Ref, RefCell, RefMut};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

/// A JavaScript string: UTF-16 code units, lone surrogates kept. What the families see is always the units (`Deref`
/// to `[u16]`); how they are kept is this type's own: a long string whose units are all below U+0100 (most text the
/// transport delivers: a tool's output, a diff) is kept one byte per unit, as V8 keeps a one-byte string, until
/// something reads it as UTF-16, which widens it once and drops the bytes. Comparing, hashing, measuring and the
/// patch's writing read the bytes in place (`units`), so a string that is only carried stays narrow.
#[derive(Clone)]
pub struct Str(Repr);

#[derive(Clone)]
enum Repr {
    Wide(Rc<[u16]>),
    Narrow(Rc<Narrow>),
}

/// A narrow string: its bytes until it is first read as UTF-16, then its units (never both for long).
struct Narrow {
    len: usize,
    bytes: RefCell<Option<Box<[u8]>>>,
    wide: OnceCell<Box<[u16]>>,
}

/// From this many units a string whose units all fit in a byte is kept narrow (below it the bookkeeping costs more
/// than the bytes save).
pub const NARROW_FROM: usize = 64;

/// A string's units as they are kept: borrowed, not copied.
#[derive(Clone, Copy)]
pub enum Units<'a> {
    Wide(&'a [u16]),
    /// Each byte one unit (`u16::from(byte)`).
    Narrow(&'a [u8]),
}

impl Units<'_> {
    pub fn len(&self) -> usize {
        match self {
            Units::Wide(units) => units.len(),
            Units::Narrow(bytes) => bytes.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, at: usize) -> Option<u16> {
        match self {
            Units::Wide(units) => units.get(at).copied(),
            Units::Narrow(bytes) => bytes.get(at).map(|byte| u16::from(*byte)),
        }
    }

    /// The units in order.
    pub fn iter(&self) -> impl Iterator<Item = u16> + '_ {
        let (wide, narrow) = match self {
            Units::Wide(units) => (Some(units.iter().copied()), None),
            Units::Narrow(bytes) => (None, Some(bytes.iter().map(|byte| u16::from(*byte)))),
        };
        wide.into_iter().flatten().chain(narrow.into_iter().flatten())
    }
}

impl Str {
    /// A string of these units, kept narrow when it is long and every unit fits in a byte: what `JSON.parse` makes
    /// of the text the transport delivers. Strings a family builds (`From`, a concatenation, a slice) are kept as
    /// UTF-16, so a streamed text that grows by a delta at a time is never narrowed only to be widened again.
    pub fn compact(units: Vec<u16>) -> Str {
        Str::make(&units)
    }

    fn make(units: &[u16]) -> Str {
        if units.len() >= NARROW_FROM && units.iter().all(|unit| *unit < 0x100) {
            let bytes: Box<[u8]> = units.iter().map(|unit| *unit as u8).collect();
            return Str(Repr::Narrow(Rc::new(Narrow {
                len: bytes.len(),
                bytes: RefCell::new(Some(bytes)),
                wide: OnceCell::new(),
            })));
        }
        Str(Repr::Wide(Rc::from(units)))
    }

    /// How many code units the string has (without reading them).
    pub fn len(&self) -> usize {
        match &self.0 {
            Repr::Wide(units) => units.len(),
            Repr::Narrow(narrow) => narrow.len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The same string (not merely equal units).
    pub fn ptr_eq(left: &Str, right: &Str) -> bool {
        match (&left.0, &right.0) {
            (Repr::Wide(left), Repr::Wide(right)) => Rc::ptr_eq(left, right),
            (Repr::Narrow(left), Repr::Narrow(right)) => Rc::ptr_eq(left, right),
            _ => false,
        }
    }

    /// Whether the string holds its units one byte each now (not read as UTF-16 yet).
    pub fn is_narrow(&self) -> bool {
        matches!(&self.0, Repr::Narrow(narrow) if narrow.bytes.borrow().is_some())
    }

    /// Reads the units as they are kept, without widening a narrow string. `read` must not read this same string as
    /// UTF-16 (`Deref`): the bytes are lent to it.
    pub fn units<R>(&self, read: impl FnOnce(Units<'_>) -> R) -> R {
        match &self.0 {
            Repr::Wide(units) => read(Units::Wide(units)),
            Repr::Narrow(narrow) => {
                if let Some(wide) = narrow.wide.get() {
                    return read(Units::Wide(wide));
                }
                let bytes = narrow.bytes.borrow();
                read(Units::Narrow(bytes.as_deref().expect("a narrow string not yet widened holds its bytes")))
            }
        }
    }

    /// Whether the string begins with `prefix`'s units (neither widened).
    pub fn starts_with_str(&self, prefix: &Str) -> bool {
        prefix.len() <= self.len()
            && self.units(|own| {
                prefix.units(|start| match (own, start) {
                    (Units::Wide(own), Units::Wide(start)) => own.starts_with(start),
                    (Units::Narrow(own), Units::Narrow(start)) => own.starts_with(start),
                    _ => own.iter().zip(start.iter()).all(|(a, b)| a == b),
                })
            })
    }
}

impl std::ops::Deref for Str {
    type Target = [u16];

    fn deref(&self) -> &[u16] {
        match &self.0 {
            Repr::Wide(units) => units,
            Repr::Narrow(narrow) => narrow.wide.get_or_init(|| {
                let bytes = narrow.bytes.borrow_mut().take().expect("a narrow string is widened once");
                bytes.iter().map(|byte| u16::from(*byte)).collect()
            }),
        }
    }
}

impl std::borrow::Borrow<[u16]> for Str {
    fn borrow(&self) -> &[u16] {
        self
    }
}

impl AsRef<[u16]> for Str {
    fn as_ref(&self) -> &[u16] {
        self
    }
}

impl Default for Str {
    fn default() -> Str {
        Str(Repr::Wide(Rc::from(&[][..])))
    }
}

impl From<&[u16]> for Str {
    fn from(units: &[u16]) -> Str {
        Str(Repr::Wide(Rc::from(units)))
    }
}

impl From<Vec<u16>> for Str {
    fn from(units: Vec<u16>) -> Str {
        Str(Repr::Wide(Rc::from(units)))
    }
}

impl<const N: usize> From<[u16; N]> for Str {
    fn from(units: [u16; N]) -> Str {
        Str(Repr::Wide(Rc::from(units)))
    }
}

impl FromIterator<u16> for Str {
    fn from_iter<I: IntoIterator<Item = u16>>(units: I) -> Str {
        Str(Repr::Wide(units.into_iter().collect()))
    }
}

impl PartialEq for Str {
    fn eq(&self, other: &Str) -> bool {
        Str::ptr_eq(self, other)
            || (self.len() == other.len()
                && self.units(|left| {
                    other.units(|right| match (left, right) {
                        (Units::Wide(left), Units::Wide(right)) => left == right,
                        (Units::Narrow(left), Units::Narrow(right)) => left == right,
                        _ => left.iter().eq(right.iter()),
                    })
                }))
    }
}

impl Eq for Str {}

impl PartialEq<[u16]> for Str {
    fn eq(&self, other: &[u16]) -> bool {
        self.len() == other.len()
            && self.units(|own| match own {
                Units::Wide(own) => own == other,
                Units::Narrow(_) => own.iter().eq(other.iter().copied()),
            })
    }
}

impl PartialOrd for Str {
    fn partial_cmp(&self, other: &Str) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Str {
    fn cmp(&self, other: &Str) -> std::cmp::Ordering {
        self.units(|left| {
            other.units(|right| match (left, right) {
                (Units::Wide(left), Units::Wide(right)) => left.cmp(right),
                // One byte per unit: byte order is unit order.
                (Units::Narrow(left), Units::Narrow(right)) => left.cmp(right),
                _ => left.iter().cmp(right.iter()),
            })
        })
    }
}

impl std::hash::Hash for Str {
    /// As `[u16]` hashes (so a map keyed by strings is read with `&[u16]`), a narrow string through a copy of its units.
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.units(|units| match units {
            Units::Wide(units) => units.hash(state),
            Units::Narrow(bytes) => bytes.iter().map(|byte| u16::from(*byte)).collect::<Vec<u16>>().hash(state),
        });
    }
}

impl std::fmt::Debug for Str {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.units(|units| formatter.debug_list().entries(units.iter()).finish())
    }
}

/// A string from Rust text.
pub fn s(text: &str) -> Str {
    text.encode_utf16().collect::<Vec<u16>>().into()
}

#[derive(Clone)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(Str),
    Object(Obj),
}

impl std::fmt::Debug for Value {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Undefined => formatter.write_str("undefined"),
            Value::Null => formatter.write_str("null"),
            Value::Bool(value) => write!(formatter, "{value}"),
            Value::Number(value) => write!(formatter, "{value}"),
            Value::String(text) => write!(formatter, "{:?}", String::from_utf16_lossy(text)),
            Value::Object(object) => write!(formatter, "<object {}>", object.id()),
        }
    }
}

impl Value {
    pub fn str(text: &str) -> Value {
        Value::String(s(text))
    }

    pub fn is_nullish(&self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }

    pub fn as_object(&self) -> Option<&Obj> {
        match self {
            Value::Object(object) => Some(object),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&Str> {
        match self {
            Value::String(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Number(number) => Some(*number),
            _ => None,
        }
    }

    /// The value is this very string (Rust text).
    pub fn is_str(&self, text: &str) -> bool {
        matches!(self, Value::String(units) if units.iter().copied().eq(text.encode_utf16()))
    }
}

/// What an object's prototype is, as far as the families can tell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Proto {
    /// `Object.prototype`: a plain object.
    Object,
    /// No prototype (`Object.create(null)`).
    Null,
    /// An instance of a class the codec names (`None`: no constructor on the chain).
    Class(Option<Str>),
}

/// The kinds of objects.
pub enum Kind {
    Object(Proto),
    /// An array: `elements` holds its length and index members (a hole costs nothing); `props` any other own member.
    Array {
        elements: Elements,
        class: Option<Str>,
    },
    Map(Vec<(Value, Value)>),
    Set(Vec<Value>),
    /// An error: its class (the constructor's name), `name` and `message` (own, not enumerable), `cause`.
    Error {
        class: Str,
        name: Str,
        message: Str,
        cause: Option<Value>,
    },
    /// A function the test handed in (`port`: the port it stands for) or one the platform has (a method read off a value).
    Function {
        name: Str,
        port: Option<Str>,
    },
    /// A port object the recording names.
    Port(Str),
    /// A Date: its time value (ms since the epoch; NaN for an invalid date).
    Date(f64),
    /// A platform value the engine only carries (a Date, bytes, a RegExp...): its codec tree, re-emitted as it came.
    Leaf(Rc<dyn std::any::Any>),
    /// A promise (package C6): pending with its reactions in order, or settled (`crate::promise`).
    Promise(crate::promise::PromiseData),
    /// A function the engine made with its code (package C6: a promise's resolving functions, a closure the module
    /// hands a timer or an event target): calling it runs `code`; `name` is its JavaScript name.
    Closure {
        name: Str,
        code: Native,
    },
    /// An `AbortSignal` (package C6, `crate::signal`): whether it aborted, its reason, its listeners.
    Signal(crate::signal::SignalData),
}

/// The code of an engine-made function: called with the call's context and its arguments.
pub type Native = Rc<dyn for<'c> Fn(&mut crate::ctx::Ctx<'c>, &[Value]) -> Result<Value, Value>>;

/// A weak collection (`WeakMap`, `WeakSet`) a family made, held in a `Kind::Leaf`: the codec writes only its type
/// (its contents are the family's own, kept beside it).
pub struct WeakLeaf(pub &'static str);

/// A plain DOM `Event` a family made (`new Event(type)`, package C8: `event-pipeline`'s reconnect notice), held in a
/// `Kind::Leaf`: the codec writes its state as codec.mjs writes a plain Event (not dispatched by the engine: a port
/// dispatches it, so it is neither cancelled nor prevented).
pub struct EventLeaf(pub Str);

/// A plain `Uint8Array` the recording carries (`{"$dr":"bytes","base64":...}` with no other member, package C12: the
/// answer of a `crypto.getRandomValues` draw), held in a `Kind::Leaf`: its bytes, which a family reads, and the
/// codec's tree as it came (`tree`, the runner's own type), which the codec writes back unchanged.
pub struct BytesLeaf {
    pub bytes: Vec<u8>,
    pub tree: Rc<dyn std::any::Any>,
}

pub struct ObjectData {
    pub kind: Kind,
    pub props: Props,
}

struct Cell {
    id: u64,
    data: RefCell<ObjectData>,
}

/// An object: shared, mutable, compared by identity.
#[derive(Clone)]
pub struct Obj(Rc<Cell>);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

impl Obj {
    pub fn new(kind: Kind, props: Props) -> Obj {
        Obj(Rc::new(Cell {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            data: RefCell::new(ObjectData { kind, props }),
        }))
    }

    /// A fresh plain object.
    pub fn object() -> Obj {
        Obj::new(Kind::Object(Proto::Object), Props::default())
    }

    /// A fresh plain object with these members, in this order (V8's order applied).
    pub fn object_from(members: Vec<(Str, Value)>) -> Obj {
        let mut props = Props::default();
        for (key, value) in members {
            props.set(key, value);
        }
        Obj::new(Kind::Object(Proto::Object), props)
    }

    /// A fresh array of these elements.
    pub fn array(items: Vec<Value>) -> Obj {
        Obj::new(
            Kind::Array {
                elements: Elements::from_values(items),
                class: None,
            },
            Props::default(),
        )
    }

    /// A fresh array of these index members.
    pub fn array_of(elements: Elements) -> Obj {
        Obj::new(Kind::Array { elements, class: None }, Props::default())
    }

    pub fn id(&self) -> u64 {
        self.0.id
    }

    pub fn same(&self, other: &Obj) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    pub fn borrow(&self) -> Ref<'_, ObjectData> {
        self.0.data.borrow()
    }

    pub fn borrow_mut(&self) -> RefMut<'_, ObjectData> {
        self.0.data.borrow_mut()
    }

    pub fn is_array(&self) -> bool {
        matches!(self.borrow().kind, Kind::Array { .. })
    }

    pub fn is_function(&self) -> bool {
        matches!(self.borrow().kind, Kind::Function { .. } | Kind::Closure { .. })
    }

    /// A plain object (`Object.prototype`), the only kind the families copy, spread and read as records.
    pub fn is_plain(&self) -> bool {
        matches!(self.borrow().kind, Kind::Object(Proto::Object))
    }

    /// The array's elements, holes as `undefined` (what iteration and spread give); `None` for no array, a
    /// RangeError for an array longer than this engine iterates (`Elements::values`).
    pub fn elements(&self) -> Option<Result<Vec<Value>, Value>> {
        match &self.borrow().kind {
            Kind::Array { elements, .. } => Some(elements.values()),
            _ => None,
        }
    }

    /// The array's present members in index order (what `some`, `filter` and `forEach` visit).
    pub fn present_elements(&self) -> Option<Vec<Value>> {
        match &self.borrow().kind {
            Kind::Array { elements, .. } => Some(elements.present().map(|(_, value)| value.clone()).collect()),
            _ => None,
        }
    }

    /// The array's present members with their indices, in index order.
    pub fn present_elements_indexed(&self) -> Vec<(u32, Value)> {
        match &self.borrow().kind {
            Kind::Array { elements, .. } => elements.present().map(|(index, value)| (index, value.clone())).collect(),
            _ => Vec::new(),
        }
    }

    /// The array's length.
    pub fn array_len(&self) -> Option<u32> {
        match &self.borrow().kind {
            Kind::Array { elements, .. } => Some(elements.len()),
            _ => None,
        }
    }

    /// Replaces the array's elements.
    pub fn set_elements(&self, items: Vec<Value>) {
        if let Kind::Array { elements, .. } = &mut self.borrow_mut().kind {
            *elements = Elements::from_values(items);
        }
    }
}

/// The largest array length (2^32 - 1).
pub const MAX_ARRAY_LENGTH: u64 = 4_294_967_295;
/// The most elements, holes included, an operation that visits every index (a spread, `join`, `for...of`) takes
/// before it gives up with a RangeError: a sparse array keeps no hole in memory, and visiting 2^32 - 1 of them
/// would exhaust what any JavaScript engine has too (the C0i review's M4a). No recorded or generated case comes near.
pub const ITERATION_LIMIT: u32 = 1 << 24;

/// An array's index members: its length (up to 2^32 - 1) and the members present, so a hole costs nothing and a
/// codec tree's hole count never becomes an allocation.
#[derive(Default)]
pub struct Elements {
    present: BTreeMap<u32, Value>,
    len: u32,
    /// What a family derived from exactly these members (`findMessageIndex`'s positions by id), kept until the next
    /// write: every method that takes `&mut self` drops it first (`written`), and a copy starts without it.
    memo: RefCell<Option<Rc<dyn Any>>>,
}

impl Clone for Elements {
    fn clone(&self) -> Elements {
        Elements {
            present: self.present.clone(),
            len: self.len,
            memo: RefCell::default(),
        }
    }
}

impl Elements {
    pub fn from_values(items: Vec<Value>) -> Elements {
        let len = u32::try_from(items.len()).expect("an array the engine made is shorter than 2^32");
        Elements {
            present: items.into_iter().enumerate().map(|(at, item)| (at as u32, item)).collect(),
            len,
            memo: RefCell::default(),
        }
    }

    /// Every write comes here first: what was derived from the members before it no longer holds.
    fn written(&mut self) {
        *self.memo.get_mut() = None;
    }

    /// What a family derived from these members since the last write, if it kept something.
    pub fn memo(&self) -> Option<Rc<dyn Any>> {
        self.memo.borrow().clone()
    }

    /// Keeps what a family derived from these members, until the next write.
    pub fn set_memo(&self, memo: Rc<dyn Any>) {
        *self.memo.borrow_mut() = Some(memo);
    }

    pub fn len(&self) -> u32 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The member at `index`, `None` for a hole or past the end.
    pub fn get(&self, index: u32) -> Option<&Value> {
        self.present.get(&index)
    }

    /// Whether `index` holds a member (no hole, not past the end).
    pub fn has(&self, index: u32) -> bool {
        self.present.contains_key(&index)
    }

    /// `array[index] = value` (the length grows to `index + 1`, holes between).
    pub fn set(&mut self, index: u32, value: Value) {
        self.written();
        self.present.insert(index, value);
        self.len = self.len.max(index + 1);
    }

    /// `delete array[index]`: a hole, the length kept.
    pub fn delete(&mut self, index: u32) {
        self.written();
        self.present.remove(&index);
    }

    /// `array.push(value)`; false when the length would pass 2^32 - 1.
    pub fn push(&mut self, value: Value) -> bool {
        self.written();
        if u64::from(self.len) >= MAX_ARRAY_LENGTH {
            return false;
        }
        self.present.insert(self.len, value);
        self.len += 1;
        true
    }

    /// Appends `count` holes; false when the length would pass 2^32 - 1.
    pub fn push_holes(&mut self, count: u64) -> bool {
        self.written();
        match u64::from(self.len).checked_add(count) {
            Some(len) if len <= MAX_ARRAY_LENGTH => {
                self.len = len as u32;
                true
            }
            _ => false,
        }
    }

    /// The members present, by ascending index.
    pub fn present(&self) -> impl Iterator<Item = (u32, &Value)> {
        self.present.iter().map(|(index, value)| (*index, value))
    }

    /// Every index from 0 to the length, holes as `undefined`; a RangeError past `ITERATION_LIMIT`.
    pub fn values(&self) -> Result<Vec<Value>, Value> {
        if self.len > ITERATION_LIMIT {
            return Err(crate::js::error(
                "RangeError",
                &format!("client-engine: an array of length {} is longer than this engine visits", self.len),
            ));
        }
        let mut out = vec![Value::Undefined; self.len as usize];
        for (index, value) in &self.present {
            out[*index as usize] = value.clone();
        }
        Ok(out)
    }

    /// Every index from 0 to the length, `None` for a hole; the same limit as `values`.
    pub fn slots(&self) -> Result<Vec<Option<Value>>, Value> {
        if self.len > ITERATION_LIMIT {
            return Err(crate::js::error(
                "RangeError",
                &format!("client-engine: an array of length {} is longer than this engine visits", self.len),
            ));
        }
        let mut out = vec![None; self.len as usize];
        for (index, value) in &self.present {
            out[*index as usize] = Some(value.clone());
        }
        Ok(out)
    }

    /// `array.slice(start, end)` for `start <= end <= length`: holes kept.
    pub fn slice(&self, start: u32, end: u32) -> Elements {
        Elements {
            present: self.present.range(start..end).map(|(index, value)| (index - start, value.clone())).collect(),
            len: end.saturating_sub(start),
            memo: RefCell::default(),
        }
    }

    /// `array.splice(index, 0, value)` for `index <= length`: later members move up one place, holes with them;
    /// false when the length would pass 2^32 - 1.
    pub fn insert_at(&mut self, index: u32, value: Value) -> bool {
        self.written();
        if u64::from(self.len) >= MAX_ARRAY_LENGTH {
            return false;
        }
        let later = self.present.split_off(&index);
        for (at, item) in later {
            self.present.insert(at + 1, item);
        }
        self.present.insert(index, value);
        self.len = self.len.max(index) + 1;
        true
    }

    /// `array.splice(index, 1)` for `index < length`: later members move down one place, holes with them.
    pub fn remove_at(&mut self, index: u32) {
        self.written();
        let later = self.present.split_off(&index);
        for (at, value) in later {
            if at > index {
                self.present.insert(at - 1, value);
            }
        }
        self.len -= 1;
    }
}

/// A property key as an object stores it.
pub fn array_index(key: &[u16]) -> Option<u32> {
    if key.is_empty() || key.len() > 10 || (key.len() > 1 && key[0] == u16::from(b'0')) {
        return None;
    }
    let mut value: u64 = 0;
    for unit in key {
        let digit = unit.checked_sub(u16::from(b'0')).filter(|digit| *digit < 10)?;
        value = value * 10 + u64::from(digit);
    }
    let max = if crate::plant::on("rv-index-max") { 4_294_967_295 } else { 4_294_967_294 };
    (value <= max).then_some(value as u32)
}

/// Own enumerable string-keyed data members in V8's order: integer-like keys
/// ascending, then every other key in insertion order. Setting an existing
/// key keeps its place; deleting it and setting it again moves it last.
#[derive(Default)]
pub struct Props {
    indexed: BTreeMap<u32, Value>,
    named: Vec<(Str, Value)>,
    /// Positions of the named keys, kept once an object has more than a few (a session map, a part map); boxed, so an
    /// object without one (nearly every record) carries a pointer, not an empty map.
    positions: Option<Box<Positions>>,
    /// Where writes are noted, when a binding attached one (`attach_journal`); a copy shares it.
    journal: Option<Journal>,
    /// Whether something was derived from this object's `id` (`watch_id`): a write or deletion of `id`, or the
    /// members dropped (replaced wholesale), then moves `id_epoch` on. A copy is not watched.
    id_watched: Flag<bool>,
}

impl Clone for Props {
    fn clone(&self) -> Props {
        Props {
            indexed: self.indexed.clone(),
            named: self.named.clone(),
            positions: self.positions.clone(),
            journal: self.journal.clone(),
            id_watched: Flag::new(false),
        }
    }
}

impl Drop for Props {
    fn drop(&mut self) {
        if self.id_watched.get() {
            moved_id();
        }
    }
}

thread_local! {
    /// How many times the `id` of a watched object changed (or its members were dropped) on this thread, which is
    /// the only one that holds its objects: what was derived from those ids holds while this stays where it was.
    static ID_EPOCH: Flag<u64> = const { Flag::new(0) };
}

/// The current `id` epoch (`Props::watch_id`).
pub fn id_epoch() -> u64 {
    ID_EPOCH.with(Flag::get)
}

fn moved_id() {
    ID_EPOCH.with(|epoch| epoch.set(epoch.get().wrapping_add(1)));
}

fn is_id(key: &[u16]) -> bool {
    key == [u16::from(b'i'), u16::from(b'd')]
}

/// A key `Props::set` or `Props::remove` was called with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Touched {
    Index(u32),
    Named(Str),
}

/// The keys written or deleted on the members of every `Props` that carries this journal, in the order of the calls
/// (a key may repeat). A binding attaches one to a state's slices so it can name what changed without comparing
/// every member; a copy of the members (`Props::clone`, what `{ ...slice }` makes of them in the shell's draft)
/// shares the journal, so writes to the copy are noted too. Nothing in the engine reads it: what the families see of
/// an object is unchanged.
#[derive(Clone, Default)]
pub struct Journal(Rc<RefCell<Vec<Touched>>>);

impl Journal {
    /// The same journal (not a copy of its notes).
    pub fn same(&self, other: &Journal) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    /// The notes since the last `take`, the journal empty again.
    pub fn take(&self) -> Vec<Touched> {
        std::mem::take(&mut self.0.borrow_mut())
    }

    fn note(&self, touched: Touched) {
        self.0.borrow_mut().push(touched);
    }
}

/// The positions of an object's named members by name (`Props::positions`).
#[derive(Clone)]
struct Positions(HashMap<Str, usize>);

/// From this many named members an object keeps an index of their positions.
const INDEXED_FROM: usize = 12;

impl Props {
    pub fn len(&self) -> usize {
        self.indexed.len() + self.named.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn position(&self, key: &[u16]) -> Option<usize> {
        match &self.positions {
            // The first member is checked before the index is hashed: a record's `id` comes first.
            Some(_) if self.named.first().is_some_and(|(name, _)| &**name == key) => Some(0),
            Some(positions) => positions.0.get(key).copied(),
            None => self.named.iter().position(|(name, _)| &**name == key),
        }
    }

    pub fn get(&self, key: &[u16]) -> Option<&Value> {
        match array_index(key).filter(|_| !crate::plant::on("rv-props-insertion-order")) {
            Some(index) => self.indexed.get(&index),
            None => self.position(key).map(|at| &self.named[at].1),
        }
    }

    /// The member `key` for a key that is no array index (the caller knows it), without the index check `get` makes.
    pub fn get_named(&self, key: &[u16]) -> Option<&Value> {
        self.position(key).map(|at| &self.named[at].1)
    }

    pub fn has(&self, key: &[u16]) -> bool {
        self.get(key).is_some()
    }

    pub fn set(&mut self, key: Str, value: Value) {
        if let Some(index) = array_index(&key).filter(|_| !crate::plant::on("rv-props-insertion-order")) {
            if let Some(journal) = &self.journal {
                journal.note(Touched::Index(index));
            }
            self.indexed.insert(index, value);
            return;
        }
        if let Some(journal) = &self.journal {
            journal.note(Touched::Named(key.clone()));
        }
        if self.id_watched.get() && is_id(&key) {
            moved_id();
        }
        match self.position(&key) {
            Some(at) => self.named[at].1 = value,
            None => {
                if let Some(positions) = &mut self.positions {
                    positions.0.insert(key.clone(), self.named.len());
                }
                self.named.push((key, value));
                if self.positions.is_none() && self.named.len() > INDEXED_FROM {
                    self.positions = Some(Box::new(Positions(
                        self.named.iter().enumerate().map(|(at, (name, _))| (name.clone(), at)).collect(),
                    )));
                }
            }
        }
    }

    pub fn remove(&mut self, key: &[u16]) -> Option<Value> {
        if let Some(index) = array_index(key).filter(|_| !crate::plant::on("rv-props-insertion-order")) {
            if let Some(journal) = &self.journal {
                journal.note(Touched::Index(index));
            }
            return self.indexed.remove(&index);
        }
        if let Some(journal) = &self.journal {
            journal.note(Touched::Named(key.into()));
        }
        if self.id_watched.get() && is_id(key) {
            moved_id();
        }
        let position = self.position(key)?;
        let (_, value) = self.named.remove(position);
        if let Some(positions) = &mut self.positions {
            positions.0.remove(key);
            for (at, (name, _)) in self.named.iter().enumerate().skip(position) {
                positions.0.insert(name.clone(), at);
            }
        }
        Some(value)
    }

    /// Gives back the room the members' list holds beyond its members (an object whose members are all set, as
    /// `JSON.parse` makes one): nothing the families see changes.
    pub fn fit(&mut self) {
        self.named.shrink_to_fit();
    }

    /// The room the named members' list holds, members included (tests).
    pub fn named_capacity(&self) -> usize {
        self.named.capacity()
    }

    /// Notes every later write and deletion on these members, and on every copy made of them from now on, in
    /// `journal` (a binding's record of what changed; nothing the families see changes).
    pub fn attach_journal(&mut self, journal: Journal) {
        self.journal = Some(journal);
    }

    /// Marks these members as ones something was derived from by their `id`: from now on a write or deletion of
    /// `id`, or dropping the members, moves `id_epoch` on (a copy is not marked).
    pub fn watch_id(&self) {
        self.id_watched.set(true);
    }

    /// The journal these members note their writes in, if any.
    pub fn journal(&self) -> Option<&Journal> {
        self.journal.as_ref()
    }

    /// Where the named member `key` sits among `named_members`, if it is one.
    pub fn named_position(&self, key: &[u16]) -> Option<usize> {
        if array_index(key).is_some_and(|_| !crate::plant::on("rv-props-insertion-order")) {
            return None;
        }
        self.position(key)
    }

    /// The integer-like members, ascending, borrowed (a binding's diff walks them without copying).
    pub fn indexed_members(&self) -> &BTreeMap<u32, Value> {
        &self.indexed
    }

    /// Every other member in insertion order, borrowed.
    pub fn named_members(&self) -> &[(Str, Value)] {
        &self.named
    }

    /// The members in V8's order.
    pub fn entries(&self) -> Vec<(Str, Value)> {
        let mut out = Vec::with_capacity(self.len());
        for (index, value) in &self.indexed {
            out.push((crate::js::s(&index.to_string()), value.clone()));
        }
        for (key, value) in &self.named {
            out.push((key.clone(), value.clone()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_journal_notes_writes_and_deletions_on_the_members_and_on_their_copies() {
        let mut props = Props::default();
        props.set(s("a"), Value::Number(1.0));
        let journal = Journal::default();
        props.attach_journal(journal.clone());
        let mut copy = props.clone();
        props.set(s("b"), Value::Number(2.0));
        copy.set(s("7"), Value::Null);
        copy.remove(&s("a"));
        assert_eq!(journal.take(), vec![Touched::Named(s("b")), Touched::Index(7), Touched::Named(s("a"))]);
        assert!(journal.take().is_empty(), "take leaves the journal empty");
        // The members themselves are what they would be without a journal.
        assert_eq!(props.named_members().len(), 2);
        assert!(copy.get(&s("a")).is_none() && copy.get(&s("7")).is_some());
        assert_eq!(copy.named_position(&s("7")), None);
    }

    fn hash_of<T: std::hash::Hash + ?Sized>(value: &T) -> u64 {
        let mut hasher = std::hash::DefaultHasher::new();
        value.hash(&mut hasher);
        std::hash::Hasher::finish(&hasher)
    }

    /// `count` units cycling through every value below U+0100, from `from`.
    fn one_byte_units(count: usize, from: u16) -> Vec<u16> {
        (0..count).map(|at| (from + at as u16) % 0x100).collect()
    }

    #[test]
    fn a_long_one_byte_string_is_kept_narrow_and_answers_as_its_units() {
        let units = one_byte_units(NARROW_FROM + 37, 3);
        let text = Str::compact(units.clone());
        assert!(text.is_narrow());
        assert_eq!(text.len(), units.len());
        assert!(text == *units.as_slice(), "compared with units, read in place");
        assert!(text.is_narrow(), "comparing, measuring and reading in place keep it narrow");
        let units_read = text.units(|kept| kept.iter().collect::<Vec<u16>>());
        assert_eq!(units_read, units);
        assert_eq!(hash_of(&text), hash_of(units.as_slice()), "hashed as its units are");
        let mut map = HashMap::new();
        map.insert(text.clone(), 7);
        assert!(text.is_narrow());
        assert_eq!(map.get(units.as_slice()), Some(&7), "a map keyed by it is read with the units");
        // Read as UTF-16: the same units, widened once.
        assert_eq!(&*text, units.as_slice());
        assert!(!text.is_narrow());
        let first = text.as_ptr();
        assert_eq!(text.as_ptr(), first, "widened once, then kept");
        assert_eq!(text.len(), units.len());
        assert!(text == *units.as_slice() && hash_of(&text) == hash_of(units.as_slice()));
    }

    #[test]
    fn short_strings_and_strings_with_a_wider_unit_are_kept_as_utf_16() {
        assert!(!Str::compact(one_byte_units(NARROW_FROM - 1, 0)).is_narrow(), "below the length");
        assert!(Str::compact(one_byte_units(NARROW_FROM, 0)).is_narrow(), "from the length");
        for wide in [0x100, 0x2028, 0xd83d, 0xffff] {
            let mut units = one_byte_units(NARROW_FROM * 2, 0);
            units[NARROW_FROM + 5] = wide;
            let text = Str::compact(units.clone());
            assert!(!text.is_narrow(), "{wide:#x} is no byte");
            assert_eq!(&*text, units.as_slice());
        }
        // A string a family builds is kept as UTF-16 whatever its units.
        for built in [
            Str::from(one_byte_units(NARROW_FROM * 3, 0)),
            Str::from(one_byte_units(NARROW_FROM * 3, 0).as_slice()),
            one_byte_units(NARROW_FROM * 3, 0).into_iter().collect::<Str>(),
        ] {
            assert!(!built.is_narrow() && built.len() == NARROW_FROM * 3);
        }
        let empty = Str::default();
        assert!(empty.is_empty() && !empty.is_narrow() && *empty == [] as [u16; 0]);
    }

    #[test]
    fn narrow_and_wide_strings_compare_order_and_hash_as_their_units() {
        let base = one_byte_units(NARROW_FROM + 10, 40);
        // Pairs of unit lists; each is made narrow and also wide (one unit past a byte appended, then compared
        // through a prefix), and every relation must be the slices'.
        let variants: Vec<Vec<u16>> = vec![
            base.clone(),
            [base.clone(), vec![0x41]].concat(),
            [&base[..base.len() - 1], &[0xff][..]].concat(),
            [&base[..base.len() - 1], &[0x00][..]].concat(),
            base[..NARROW_FROM].to_vec(),
        ];
        for left in &variants {
            for right in &variants {
                let (narrow_left, narrow_right) = (Str::compact(left.clone()), Str::compact(right.clone()));
                let wide_right = {
                    // The same units, held as UTF-16 (read once).
                    let made = Str::compact(right.clone());
                    let _ = &*made;
                    made
                };
                let built_right = Str::from(right.clone());
                for other in [&narrow_right, &wide_right, &built_right] {
                    assert_eq!(narrow_left == *other, left == right, "{left:?} == {right:?}");
                    assert_eq!(narrow_left.cmp(other), left.as_slice().cmp(right.as_slice()));
                    assert_eq!(narrow_left.starts_with_str(other), left.starts_with(right));
                    assert_eq!(other.starts_with_str(&narrow_left), right.starts_with(left));
                    if left == right {
                        assert_eq!(hash_of(&narrow_left), hash_of(other));
                    }
                }
                assert!(narrow_left.is_narrow() && narrow_right.is_narrow(), "nothing above widened them");
            }
        }
        let text = Str::compact(base.clone());
        assert!(Str::ptr_eq(&text, &text.clone()) && !Str::ptr_eq(&text, &Str::compact(base.clone())));
        assert_eq!(format!("{text:?}"), format!("{base:?}"), "printed as its units");
    }
}
