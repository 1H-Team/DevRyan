//! The value codec of the harness (scripts/client-conformance/codec.mjs), on
//! the Rust side: codec trees rebuilt into engine values with the case's
//! identity scope (`bound`: the recording's numbers of objects the case
//! holds), values taken (`snapshot`) when a slot is taken, and the slots of a
//! case written together (`emit_slots`), objects reached more than once
//! numbered by first appearance, `id` at their first appearance in each slot
//! and `ref` after it. What the families exchange is covered: primitives,
//! `undefined`, the special numbers, plain objects (escaped, prototype-less
//! and class instances too), arrays with holes, subclasses and members, Map,
//! Set, errors, functions and ports by name; any other platform value (a
//! Date, bytes, a RegExp) is carried as its tree. What would need behaviour
//! the families do not have (accessors, symbols, bigints, promises) is
//! refused, so the step halts rather than run on a wrong value.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use devryan_client_engine::js::{Elements, Kind, MapKey, Obj, Props, Proto, Str, Value, array_index, s};

use crate::json::Json;

/// Why a tree could not be rebuilt.
#[derive(Debug)]
pub struct RebuildError(pub String);

fn refuse<T>(what: impl Into<String>) -> Result<T, RebuildError> {
    Err(RebuildError(what.into()))
}

/// A tagged node's tag.
fn tag(node: &Json) -> Option<String> {
    node.get("$dr").and_then(Json::as_string)
}

/// The members of a tagged node other than its tag.
fn number_word(word: &str) -> Option<f64> {
    match word {
        "NaN" => Some(f64::NAN),
        "Infinity" => Some(f64::INFINITY),
        "-Infinity" => Some(f64::NEG_INFINITY),
        "-0" => Some(-0.0),
        _ => None,
    }
}

/// Codec tags whose node is carried as it came (a platform value the families only hold).
const LEAVES: &[&str] = &[
    "date",
    "regexp",
    "bytes",
    "typed",
    "arraybuffer",
    "dataview",
    "url",
    "searchparams",
    "headers",
    "response",
    "request",
    "event",
    "weak",
    "opaque",
    "unencodable",
];

/// Where a case keeps the objects its trees name by the recording's number (`{"$dr":"id"}`): a plain map, or the
/// runner's `protocol::Bound`, which refuses a number a forget list named (protocol 6).
pub trait Binds {
    /// The object bound to `n`, if any.
    fn known(&self, n: i64) -> Option<Obj>;
    /// Binds a new object to `n`; refused when `n` may not be bound again.
    fn make(&mut self, n: i64, made: &Obj) -> Result<(), RebuildError>;
}

impl Binds for HashMap<i64, Obj> {
    fn known(&self, n: i64) -> Option<Obj> {
        self.get(&n).cloned()
    }
    fn make(&mut self, n: i64, made: &Obj) -> Result<(), RebuildError> {
        self.insert(n, made.clone());
        Ok(())
    }
}

/// Rebuilds a tree into a value of the case: an `id` the case already holds
/// is that object, brought in place to the content given; a new one is made
/// and bound.
pub fn rebuild(tree: &Json, bound: &mut dyn Binds) -> Result<Value, RebuildError> {
    let mut local: HashMap<i64, Obj> = HashMap::new();
    visit(tree, bound, &mut local)
}

fn visit(node: &Json, bound: &mut dyn Binds, local: &mut HashMap<i64, Obj>) -> Result<Value, RebuildError> {
    Ok(match node {
        Json::Null => Value::Null,
        Json::Bool(value) => Value::Bool(*value),
        Json::Number(value) => Value::Number(*value),
        Json::String(text) => Value::String(text.clone()),
        Json::Object(_) if let Some(at) = long_of(node) => match current_longs() {
            Some(longs) if at < longs.borrow().len() => Value::String(longs.borrow().whole(at)),
            _ => return Err(RebuildError(format!("a tree named long string {at}, which the case does not hold"))),
        },
        Json::Array(_) | Json::Object(_) => {
            let Some(kind) = tag(node) else {
                let made = shell(node)?;
                fill(&made, node, bound, local)?;
                return Ok(Value::Object(made));
            };
            match kind.as_str() {
                "undefined" => Value::Undefined,
                "number" => Value::Number(
                    node.text("value")
                        .and_then(|word| number_word(&word))
                        .ok_or_else(|| RebuildError("a number node of no known value".into()))?,
                ),
                "id" => {
                    let n = node.integer("n").ok_or_else(|| RebuildError("an id without its number".into()))?;
                    let value = node.get("value").ok_or_else(|| RebuildError("an id without its value".into()))?;
                    if let Some(known) = bound.known(n) {
                        local.insert(n, known.clone());
                        reconcile(&known, value, bound, local)?;
                        return Ok(Value::Object(known));
                    }
                    let made = shell(value)?;
                    bound.make(n, &made)?;
                    local.insert(n, made.clone());
                    fill(&made, value, bound, local)?;
                    Value::Object(made)
                }
                "ref" => {
                    let n = node.integer("n").ok_or_else(|| RebuildError("a ref without its number".into()))?;
                    Value::Object(local.get(&n).cloned().ok_or_else(|| RebuildError(format!("ref {n} before its id")))?)
                }
                _ => {
                    let made = shell(node)?;
                    fill(&made, node, bound, local)?;
                    Value::Object(made)
                }
            }
        }
    })
}

/// A fresh object of the node's kind with nothing in it yet.
fn shell(node: &Json) -> Result<Obj, RebuildError> {
    let array = |class: Option<Str>| {
        Obj::new(
            Kind::Array {
                elements: Elements::default(),
                class,
            },
            Props::default(),
        )
    };
    if node.as_array().is_some() {
        return Ok(array(None));
    }
    let Some(kind) = tag(node) else { return Ok(Obj::object()) };
    Ok(match kind.as_str() {
        "escape" => Obj::object(),
        "nullproto" => Obj::new(Kind::Object(Proto::Null), Props::default()),
        "array" => array(match node.get("className") {
            Some(Json::String(name)) => Some(name.clone()),
            Some(_) => return refuse("an array subclass with no constructor name"),
            None => None,
        }),
        "map" if node.get("className").is_none() => Obj::new(Kind::Map(Vec::new()), Props::default()),
        "set" if node.get("className").is_none() => Obj::new(Kind::Set(Vec::new()), Props::default()),
        "class" => {
            let name = match node.get("name") {
                Some(Json::String(name)) => Some(name.clone()),
                Some(Json::Null) => None,
                _ => return refuse("a class node without a name"),
            };
            if let Some(error) = node.get("error") {
                let text = |key: &str| error.get(key).and_then(Json::as_str).cloned().unwrap_or_else(|| s(""));
                // A DOMException (package C6) is an error whose code its name gives (the legacy code table); one
                // whose recorded code is another is refused.
                let dom = name.as_ref().is_some_and(|name| name.iter().copied().eq("DOMException".encode_utf16()));
                let code_agrees = match error.get("code") {
                    None => !dom,
                    Some(Json::Number(code)) => dom && *code == devryan_client_engine::signal::dom_exception_code(&text("name")),
                    Some(_) => false,
                };
                if node.get("errors").is_some() || !code_agrees {
                    return refuse("an AggregateError, or a DOMException whose code is not its name's");
                }
                Obj::new(
                    Kind::Error {
                        class: name.unwrap_or_else(|| s("")),
                        name: text("name"),
                        message: text("message"),
                        cause: None,
                    },
                    Props::default(),
                )
            } else if node.get("primitive").is_some() {
                leaf(node)
            } else {
                Obj::new(Kind::Object(Proto::Class(name)), Props::default())
            }
        }
        "function" => Obj::new(
            Kind::Function {
                name: node.get("name").and_then(Json::as_str).cloned().unwrap_or_else(|| s("")),
                port: node.get("port").and_then(Json::as_str).cloned(),
            },
            Props::default(),
        ),
        "port" => Obj::new(
            Kind::Port(node.get("name").and_then(Json::as_str).cloned().unwrap_or_else(|| s(""))),
            Props::default(),
        ),
        // An AbortSignal (package C6) is a value the families read and listen to: its state, its reason filled below.
        "abortsignal" => match node.get("aborted") {
            Some(Json::Bool(aborted)) => devryan_client_engine::signal::signal(*aborted, Value::Undefined),
            _ => return refuse("an abort signal without its state"),
        },
        // A Date is a value the families read (its text, its JSON, its time), so it is no carried leaf.
        "date" => {
            let time = match node.get("value") {
                Some(Json::Number(value)) => *value,
                Some(number) if number.is_tag("number") => number
                    .text("value")
                    .and_then(|word| number_word(&word))
                    .ok_or_else(|| RebuildError("a date of no known time".into()))?,
                _ => return refuse("a date without its time"),
            };
            Obj::new(Kind::Date(time), Props::default())
        }
        other if LEAVES.contains(&other) => {
            if holds_identity(node) {
                return refuse(format!("a {other} value that holds objects"));
            }
            bytes_leaf(node).unwrap_or_else(|| leaf(node))
        }
        other => return refuse(format!("a {other} value, which no ported family takes")),
    })
}

fn leaf(node: &Json) -> Obj {
    Obj::new(Kind::Leaf(Rc::new(node.clone())), Props::default())
}

/// A plain `Uint8Array` (`{"$dr":"bytes","base64"}` and nothing else, its base64 canonical): its bytes for the
/// families beside the tree as it came (`BytesLeaf`); any other bytes node stays a carried leaf.
fn bytes_leaf(node: &Json) -> Option<Obj> {
    let Json::Object(members) = node else { return None };
    if !node.is_tag("bytes") || members.len() != 2 {
        return None;
    }
    let text = node.text("base64")?;
    let mut bytes = decode_base64(&text)?;
    if devryan_client_engine::plant::on("runner-bytes-reversed") {
        bytes.reverse();
    }
    let leaf = devryan_client_engine::js::BytesLeaf {
        bytes,
        tree: Rc::new(node.clone()),
    };
    Some(Obj::new(Kind::Leaf(Rc::new(leaf)), Props::default()))
}

/// Standard base64 with its padding, as `Buffer.prototype.toString('base64')` writes it; `None` for any other text
/// (a non-canonical text would not be written back as it came).
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let input = text.as_bytes();
    if !input.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    for (index, chunk) in input.chunks(4).enumerate() {
        let last = index + 1 == input.len() / 4;
        let pad = chunk.iter().rev().take_while(|byte| **byte == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return None;
        }
        let mut value: u32 = 0;
        for byte in &chunk[..4 - pad] {
            value = (value << 6) | u32::try_from(ALPHABET.iter().position(|known| known == byte)?).ok()?;
        }
        value <<= 6 * pad as u32;
        let decoded = [(value >> 16) as u8, (value >> 8) as u8, value as u8];
        // A canonical text leaves the bits under the padding zero.
        if (pad == 1 && decoded[2] != 0) || (pad == 2 && (decoded[1] != 0 || decoded[2] != 0)) {
            return None;
        }
        out.extend_from_slice(&decoded[..3 - pad]);
    }
    Some(out)
}

/// The tree inside a leaf, as it came.
pub fn leaf_tree(object: &Obj) -> Option<Json> {
    match &object.borrow().kind {
        Kind::Leaf(tree) => match tree.downcast_ref::<devryan_client_engine::js::BytesLeaf>() {
            Some(bytes) => bytes.tree.downcast_ref::<Json>().cloned(),
            None => tree.downcast_ref::<Json>().cloned(),
        },
        _ => None,
    }
}

fn holds_identity(node: &Json) -> bool {
    match node {
        Json::Array(items) => items.iter().any(holds_identity),
        Json::Object(members) => node.is_tag("id") || node.is_tag("ref") || members.iter().any(|(_, value)| holds_identity(value)),
        _ => false,
    }
}

fn is_hole(node: &Json) -> Option<i64> {
    if node.is_tag("hole") { Some(node.integer("n").unwrap_or(-1)) } else { None }
}

/// An object's members from a tree of members (an accessor is refused).
fn members(node: &Json, bound: &mut dyn Binds, local: &mut HashMap<i64, Obj>) -> Result<Vec<(Str, Value)>, RebuildError> {
    let Json::Object(items) = node else {
        return refuse("members that are no object");
    };
    let mut out = Vec::with_capacity(items.len());
    for (key, value) in items {
        if value.is_tag("accessor") {
            return refuse("an accessor member");
        }
        out.push((key.clone(), visit(value, bound, local)?));
    }
    Ok(out)
}

/// An array's index members from its items: a hole run is a count, never an allocation (the C0i review's M4a), so
/// what this takes is bounded by the tree's own size; a length past 2^32 - 1, or a hole count that is no positive
/// integer, is refused as the JavaScript codec cannot have written it.
fn elements(items: &[Json], bound: &mut dyn Binds, local: &mut HashMap<i64, Obj>) -> Result<Elements, RebuildError> {
    let mut out = Elements::default();
    for item in items {
        if let Some(count) = is_hole(item) {
            let count = u64::try_from(count).ok().filter(|count| *count > 0);
            if !count.is_some_and(|count| out.push_holes(count)) {
                return refuse("a hole run that is no positive count, or an array longer than 2^32 - 1");
            }
            continue;
        }
        if item.is_tag("accessor") {
            return refuse("an accessor element");
        }
        let value = visit(item, bound, local)?;
        if !out.push(value) {
            return refuse("an array longer than 2^32 - 1");
        }
    }
    Ok(out)
}

/// Fills a fresh shell with the node's content.
fn fill(target: &Obj, node: &Json, bound: &mut dyn Binds, local: &mut HashMap<i64, Obj>) -> Result<(), RebuildError> {
    if let Some(items) = node.as_array() {
        let made = elements(items, bound, local)?;
        if let Kind::Array { elements, .. } = &mut target.borrow_mut().kind {
            *elements = made;
        }
        return Ok(());
    }
    let Some(kind) = tag(node) else {
        let made = members(node, bound, local)?;
        let mut data = target.borrow_mut();
        for (key, value) in made {
            data.props.set(key, value);
        }
        return Ok(());
    };
    match kind.as_str() {
        "escape" | "nullproto" | "class" => {
            let value = node.get("value").ok_or_else(|| RebuildError(format!("a {kind} node without its value")))?;
            if kind == "class" && node.get("primitive").is_some() {
                return Ok(());
            }
            let made = members(value, bound, local)?;
            let cause = match node.get("cause") {
                Some(cause) => Some(visit(cause, bound, local)?),
                None => None,
            };
            let mut data = target.borrow_mut();
            for (key, value) in made {
                data.props.set(key, value);
            }
            if let (Kind::Error { cause: slot, .. }, Some(cause)) = (&mut data.kind, cause) {
                *slot = Some(cause);
            }
        }
        "array" => {
            let items = node
                .get("items")
                .and_then(Json::as_array)
                .ok_or_else(|| RebuildError("an array node without items".into()))?;
            let made = elements(items, bound, local)?;
            let props = match node.get("props") {
                Some(props) => members(props, bound, local)?,
                None => Vec::new(),
            };
            let mut data = target.borrow_mut();
            if let Kind::Array { elements, .. } = &mut data.kind {
                *elements = made;
            }
            for (key, value) in props {
                if array_index(&key).is_some() {
                    return refuse("an array member with an index key");
                }
                data.props.set(key, value);
            }
        }
        "map" => {
            let entries = node
                .get("entries")
                .and_then(Json::as_array)
                .ok_or_else(|| RebuildError("a map without entries".into()))?;
            let mut made = Vec::with_capacity(entries.len());
            for entry in entries {
                let pair = entry
                    .as_array()
                    .filter(|pair| pair.len() == 2)
                    .ok_or_else(|| RebuildError("a map entry that is no pair".into()))?;
                let mut value = visit(&pair[1], bound, local)?;
                if devryan_client_engine::plant::on("runner-map-port-entry-plain")
                    && matches!(&value, Value::Object(object) if matches!(object.borrow().kind, Kind::Port(_)))
                {
                    // The planted difference: a port held in a Map (a `collections` port's answer) arrives as a plain object.
                    value = Value::Object(Obj::new(Kind::Object(Proto::Object), Props::default()));
                }
                made.push((visit(&pair[0], bound, local)?, value));
            }
            // A later entry of the same key replaces the value in the first one's place, as Map.prototype.set.
            let mut unique: Vec<(Value, Value)> = Vec::with_capacity(made.len());
            let mut seen: HashMap<MapKey, usize> = HashMap::with_capacity(made.len());
            for (key, value) in made {
                match seen.get(&MapKey::of(&key)) {
                    Some(at) => unique[*at].1 = value,
                    None => {
                        seen.insert(MapKey::of(&key), unique.len());
                        unique.push((key, value));
                    }
                }
            }
            target.borrow_mut().kind = Kind::Map(unique);
        }
        "abortsignal" => {
            let reason = visit(node.get("reason").unwrap_or(&Json::Null), bound, local)?;
            if let Kind::Signal(signal) = &mut target.borrow_mut().kind {
                signal.reason = reason;
            }
        }
        "set" => {
            let values = node
                .get("values")
                .and_then(Json::as_array)
                .ok_or_else(|| RebuildError("a set without values".into()))?;
            let mut made: Vec<Value> = Vec::with_capacity(values.len());
            let mut seen: HashSet<MapKey> = HashSet::with_capacity(values.len());
            for item in values {
                let value = visit(item, bound, local)?;
                if seen.insert(MapKey::of(&value)) {
                    made.push(value);
                }
            }
            target.borrow_mut().kind = Kind::Set(made);
        }
        _ => {}
    }
    Ok(())
}

/// Brings an object the case already holds to the content `node` gives it, in place (identity kept).
fn reconcile(target: &Obj, node: &Json, bound: &mut dyn Binds, local: &mut HashMap<i64, Obj>) -> Result<(), RebuildError> {
    let kind_matches = match (&target.borrow().kind, tag(node).as_deref()) {
        (Kind::Array { .. }, None) => node.as_array().is_some(),
        (Kind::Array { .. }, Some("array")) => true,
        (Kind::Object(_), None) => node.as_array().is_none(),
        (Kind::Object(_), Some("escape" | "nullproto" | "class")) => true,
        (Kind::Error { .. }, Some("class")) => true,
        (Kind::Map(_), Some("map")) | (Kind::Set(_), Some("set")) => true,
        (Kind::Function { .. } | Kind::Port(_) | Kind::Leaf(_) | Kind::Date(_) | Kind::Promise(_) | Kind::Closure { .. } | Kind::Signal(_), _) => {
            return Ok(());
        }
        _ => false,
    };
    if !kind_matches {
        return refuse("an object the case holds is named again as a value of another kind");
    }
    match tag(node).as_deref() {
        None if node.as_array().is_some() => {
            let made = elements(node.as_array().unwrap_or_default(), bound, local)?;
            if let Kind::Array { elements, .. } = &mut target.borrow_mut().kind {
                *elements = made;
            }
        }
        Some("array") => {
            target.borrow_mut().props = Props::default();
            fill(target, node, bound, local)?;
        }
        Some("map" | "set") => fill(target, node, bound, local)?,
        _ => {
            let value = if tag(node).is_some() {
                node.get("value").ok_or_else(|| RebuildError("a node without its value".into()))?
            } else {
                node
            };
            let made = members(value, bound, local)?;
            let mut data = target.borrow_mut();
            let same_keys = data
                .props
                .entries()
                .iter()
                .map(|(key, _)| key.clone())
                .eq(made.iter().map(|(key, _)| key.clone()));
            if !same_keys {
                data.props = Props::default();
            }
            for (key, value) in made {
                data.props.set(key, value);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- snapshots

/// A slot of a snapshot: a tree, or an object (its number in the case's identity scope, `id()`).
#[derive(Clone, PartialEq)]
enum Slot {
    Tree(Json),
    Object(u64),
}

/// An object's content when the snapshot was taken.
#[derive(PartialEq)]
enum Body {
    Members {
        members: Vec<(Str, Slot)>,
        wrap: Wrap,
    },
    Array {
        /// The members present by index, and the length (holes are the indices between).
        items: Vec<(u32, Slot)>,
        len: u32,
        class: Option<Str>,
        props: Vec<(Str, Slot)>,
    },
    Map(Vec<(Slot, Slot)>),
    Set(Vec<Slot>),
    Error {
        class: Str,
        name: Str,
        message: Str,
        members: Vec<(Str, Slot)>,
        cause: Option<Slot>,
    },
    Tree(Json),
    /// An AbortSignal (package C6): its state, and its reason in the slot's identity scope.
    Signal {
        aborted: bool,
        reason: Slot,
    },
}

#[derive(PartialEq)]
enum Wrap {
    Plain,
    NullProto,
    Class(Option<Str>),
}

/// A value taken now: its root and every object it reaches, with how often.
pub struct Snapshot {
    root: Slot,
    nodes: Vec<Node>,
}

/// An object of a snapshot: its identity, how often the snapshot reaches it, and its content (shared with the
/// object's last snapshot when that content is the same: package X6b-h).
type Node = (u64, usize, Rc<Body>);

thread_local! {
    /// Each object's content when it was last taken, by its identity (package X6b-h): a long case takes the same
    /// unchanged objects again at every step, and their snapshots share one content. Cleared when a case ends.
    static BODIES: RefCell<HashMap<u64, Rc<Body>>> = RefCell::new(HashMap::new());
}

/// The content of object `id` as one shared with its last snapshot when the two are the same.
fn interned(id: u64, body: Body) -> Rc<Body> {
    BODIES.with(|bodies| {
        let mut bodies = bodies.borrow_mut();
        if let Some(last) = bodies.get(&id).filter(|last| ***last == body) {
            return last.clone();
        }
        let made = Rc::new(body);
        bodies.insert(id, made.clone());
        made
    })
}

/// Forgets the contents of the last snapshots (a case ended: the next takes every object anew).
pub fn forget_snapshot_bodies() {
    BODIES.with(|bodies| bodies.borrow_mut().clear());
}

/// A unit's wrapped holders: the module's copy's identity, and the test's object it stands for.
pub type Aliases = std::rc::Rc<std::cell::RefCell<HashMap<u64, Obj>>>;

thread_local! {
    /// The unit's wrapped holders (package C16b, engine-ts.mjs `engineWrapped`): the module's copy of an object the
    /// test handed in with port objects at its injected keys, by the copy's identity, and the test's object it stands
    /// for. A snapshot writes the test's object wherever the module's copy is (its identity and its content), as the
    /// TypeScript engine's codec unwraps its proxy, so a field that holds the handed-in object shows the test's.
    static ALIASES: std::cell::RefCell<Option<Aliases>> = const { std::cell::RefCell::new(None) };
}

/// The unit's wrapped holders and long strings, in force while `run` runs (the runner installs its unit's for each
/// request).
pub fn with_aliases<R>(aliases: Aliases, longs: Longs, run: impl FnOnce() -> R) -> R {
    let before = ALIASES.with(|held| held.borrow_mut().replace(aliases));
    let longs_before = LONGS.with(|held| held.borrow_mut().replace(longs));
    let result = run();
    ALIASES.with(|held| *held.borrow_mut() = before);
    LONGS.with(|held| *held.borrow_mut() = longs_before);
    result
}

/// From this length (UTF-16 units) a string is a long string (engine.mjs LONG_STRING).
pub const LONG_STRING: usize = 1024;

/// How many of the newest long strings a new one is tried against as the string it extends (engine.mjs
/// PREFIX_CANDIDATES).
const LONG_CANDIDATES: usize = 8;

/// A case's long strings (package X6b-h): each held once, as the earlier one it extends and what it adds, so a case
/// whose strings grow by appending (a streamed text, taken at every step) holds them in the size of their growth. A
/// snapshot and a request's string table name one by its number (`{"$dr":"long","k":k}` in a tree, a codec tag no
/// recording writes); `rebuild` makes it whole, and the `end` answer writes the chain as prefix strings.
#[derive(Default)]
pub struct LongStrings {
    entries: Vec<LongEntry>,
    by_hash: HashMap<(u64, usize), Vec<usize>>,
    recent: std::collections::VecDeque<(usize, Str)>,
}

struct LongEntry {
    base: Option<usize>,
    add: Str,
    len: usize,
}

/// A unit's long strings (cleared when a case opens and when it ends).
pub type Longs = Rc<RefCell<LongStrings>>;

thread_local! {
    static LONGS: RefCell<Option<Longs>> = const { RefCell::new(None) };
}

fn text_hash(text: &[u16]) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(text, &mut hasher);
    std::hash::Hasher::finish(&hasher)
}

impl LongStrings {
    /// The number of `text`, the one an equal string already has or a new one, written as the extension of the
    /// longest of the newest strings it starts with.
    pub fn intern(&mut self, text: &Str) -> usize {
        if let Some((at, _)) = self.recent.iter().find(|(_, whole)| Str::ptr_eq(whole, text) || **whole == **text) {
            return *at;
        }
        let key = (text_hash(text), text.len());
        if let Some(bucket) = self.by_hash.get(&key) {
            for at in bucket.clone() {
                if *self.whole(at) == **text {
                    return at;
                }
            }
        }
        let base = self
            .recent
            .iter()
            .filter(|(_, whole)| whole.len() < text.len() && text.starts_with(whole))
            .max_by_key(|(_, whole)| whole.len())
            .map(|(at, whole)| (*at, whole.len()));
        let at = self.entries.len();
        self.entries.push(LongEntry {
            base: base.map(|(at, _)| at),
            add: base.map_or_else(|| text.clone(), |(_, len)| text[len..].into()),
            len: text.len(),
        });
        self.by_hash.entry(key).or_default().push(at);
        if self.recent.len() == LONG_CANDIDATES {
            self.recent.pop_front();
        }
        self.recent.push_back((at, text.clone()));
        at
    }

    /// String `at` made whole.
    pub fn whole(&self, at: usize) -> Str {
        if let Some((_, whole)) = self.recent.iter().find(|(held, _)| *held == at) {
            return whole.clone();
        }
        let mut chain = Vec::new();
        let mut next = Some(at);
        while let Some(index) = next {
            chain.push(index);
            next = self.entries[index].base;
        }
        let mut whole = Vec::with_capacity(self.entries[at].len);
        for index in chain.into_iter().rev() {
            whole.extend_from_slice(&self.entries[index].add);
        }
        whole.into()
    }

    /// String `at` as written: the string it extends and what it adds, or itself.
    pub fn parts(&self, at: usize) -> (Option<usize>, Str) {
        (self.entries[at].base, self.entries[at].add.clone())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The long strings in force (none outside a unit's request).
pub fn current_longs() -> Option<Longs> {
    LONGS.with(|held| held.borrow().clone())
}

/// Forgets the unit's long strings (a case opened or ended).
pub fn forget_long_strings() {
    LONGS.with(|held| {
        if let Some(longs) = held.borrow().as_ref() {
            *longs.borrow_mut() = LongStrings::default();
        }
    });
}

/// A tree that names long string `at`.
pub fn long_marker(at: usize) -> Json {
    Json::object(vec![("$dr", Json::str("long")), ("k", Json::Number(at as f64))])
}

/// The number a long-string marker names, when `node` is one.
pub fn long_of(node: &Json) -> Option<usize> {
    match node {
        Json::Object(members) if members.len() == 2 && node.is_tag("long") => node.integer("k").and_then(|k| usize::try_from(k).ok()),
        _ => None,
    }
}

/// Notes that `copy` is the module's copy of the test's `original` (for the unit whose aliases are in force).
pub fn alias(copy: &Obj, original: &Obj) {
    ALIASES.with(|held| {
        if let Some(map) = held.borrow().as_ref() {
            map.borrow_mut().insert(copy.id(), original.clone());
        }
    });
}

/// The object a snapshot writes for `object`: the test's object when `object` is the module's copy of one.
fn unaliased(object: &Obj) -> Obj {
    if devryan_client_engine::plant::on("runner-wrapped-holder-written-as-copy") {
        return object.clone();
    }
    ALIASES
        .with(|held| held.borrow().as_ref().and_then(|map| map.borrow().get(&object.id()).cloned()))
        .unwrap_or_else(|| object.clone())
}

/// Takes `value`'s content now (codec.mjs `snapshot`).
pub fn snapshot(value: &Value) -> Snapshot {
    let mut nodes: Vec<Node> = Vec::new();
    let mut index: HashMap<u64, usize> = HashMap::new();
    let root = build(value, &mut nodes, &mut index);
    Snapshot { root, nodes }
}

fn number_tree(value: f64) -> Json {
    if devryan_client_engine::plant::on("rv-codec-negative-zero-lost") && value == 0.0 {
        return Json::Number(0.0);
    }
    let word = if value.is_nan() {
        "NaN"
    } else if value == f64::INFINITY {
        "Infinity"
    } else if value == f64::NEG_INFINITY {
        "-Infinity"
    } else if value == 0.0 && value.is_sign_negative() {
        "-0"
    } else {
        return Json::Number(value);
    };
    Json::object(vec![("$dr", Json::str("number")), ("value", Json::str(word))])
}

fn build(value: &Value, nodes: &mut Vec<Node>, index: &mut HashMap<u64, usize>) -> Slot {
    match value {
        Value::Undefined => Slot::Tree(Json::object(vec![("$dr", Json::str("undefined"))])),
        Value::Null => Slot::Tree(Json::Null),
        Value::Bool(value) => Slot::Tree(Json::Bool(*value)),
        Value::Number(value) => Slot::Tree(number_tree(*value)),
        Value::String(text)
            if text.len() >= LONG_STRING
                && let Some(longs) = current_longs() =>
        {
            Slot::Tree(long_marker(longs.borrow_mut().intern(text)))
        }
        Value::String(text) => Slot::Tree(Json::String(text.clone())),
        Value::Object(object) => {
            let object = &unaliased(object);
            let id = object.id();
            if let Some(at) = index.get(&id) {
                nodes[*at].1 += 1;
                return Slot::Object(id);
            }
            index.insert(id, nodes.len());
            nodes.push((id, 1, Rc::new(Body::Tree(Json::Null))));
            let at = nodes.len() - 1;
            let body = describe(object, nodes, index);
            nodes[at].2 = interned(id, body);
            Slot::Object(id)
        }
    }
}

fn describe(object: &Obj, nodes: &mut Vec<Node>, index: &mut HashMap<u64, usize>) -> Body {
    let data = object.borrow();
    let props: Vec<(Str, Value)> = data.props.entries();
    let slots = |list: Vec<(Str, Value)>, nodes: &mut Vec<Node>, index: &mut HashMap<u64, usize>| {
        list.into_iter().map(|(key, value)| (key, build(&value, nodes, index))).collect::<Vec<_>>()
    };
    match &data.kind {
        Kind::Object(proto) => {
            let wrap = match proto {
                Proto::Object => Wrap::Plain,
                Proto::Null => Wrap::NullProto,
                Proto::Class(name) => Wrap::Class(name.clone()),
            };
            let kind_props = props;
            drop(data);
            Body::Members {
                members: slots(kind_props, nodes, index),
                wrap,
            }
        }
        Kind::Array { elements, class } => {
            let elements = elements.clone();
            let class = class.clone();
            drop(data);
            let items = elements.present().map(|(at, value)| (at, build(value, nodes, index))).collect();
            Body::Array {
                items,
                len: elements.len(),
                class,
                props: slots(props, nodes, index),
            }
        }
        Kind::Map(entries) => {
            let entries = entries.clone();
            drop(data);
            Body::Map(
                entries
                    .iter()
                    .map(|(key, value)| (build(key, nodes, index), build(value, nodes, index)))
                    .collect(),
            )
        }
        Kind::Set(values) => {
            let values = values.clone();
            drop(data);
            Body::Set(values.iter().map(|value| build(value, nodes, index)).collect())
        }
        Kind::Error { class, name, message, cause } => {
            let (class, name, message, cause) = (class.clone(), name.clone(), message.clone(), cause.clone());
            drop(data);
            let members = slots(props, nodes, index);
            Body::Error {
                class,
                name,
                message,
                members,
                cause: cause.map(|cause| build(&cause, nodes, index)),
            }
        }
        Kind::Function { name, port } => {
            let mut members = vec![("$dr", Json::str("function")), ("name", Json::String(name.clone()))];
            if let Some(port) = port {
                members.push(("port", Json::String(port.clone())));
            }
            Body::Tree(Json::object(members))
        }
        Kind::Port(name) => Body::Tree(Json::object(vec![("$dr", Json::str("port")), ("name", Json::String(name.clone()))])),
        // A weak collection the family made (package C5: the history budget's size memo): `{"$dr":"weak","type":...}`,
        // as codec.mjs writes one (its contents are never written).
        Kind::Leaf(tree) => Body::Tree(match tree.downcast_ref::<devryan_client_engine::js::WeakLeaf>() {
            Some(weak) if !devryan_client_engine::plant::on("runner-weak-as-object") => {
                Json::object(vec![("$dr", Json::str("weak")), ("type", Json::str(weak.0))])
            }
            Some(_) => Json::object(Vec::new()),
            // A plain Event the family made (package C8): its state as codec.mjs writes one, never dispatched here.
            None => match tree.downcast_ref::<devryan_client_engine::js::EventLeaf>() {
                Some(event) => Json::object(vec![
                    ("$dr", Json::str("event")),
                    ("type", Json::String(event.0.clone())),
                    ("bubbles", Json::Bool(false)),
                    ("cancelable", Json::Bool(false)),
                    ("composed", Json::Bool(false)),
                    ("defaultPrevented", Json::Bool(false)),
                ]),
                None => match tree.downcast_ref::<devryan_client_engine::js::BytesLeaf>() {
                    Some(bytes) => bytes.tree.downcast_ref::<Json>().cloned().unwrap_or(Json::Null),
                    None => tree.downcast_ref::<Json>().cloned().unwrap_or(Json::Null),
                },
            },
        }),
        Kind::Date(time) => Body::Tree(Json::object(vec![("$dr", Json::str("date")), ("value", number_tree(*time))])),
        // A promise is written as one (codec.mjs: no state); an engine-made function as a function of its name.
        Kind::Promise(_) => Body::Tree(Json::object(vec![("$dr", Json::str("promise"))])),
        Kind::Closure { name, .. } => Body::Tree(Json::object(vec![("$dr", Json::str("function")), ("name", Json::String(name.clone()))])),
        Kind::Signal(signal) => {
            let (aborted, reason) = (signal.aborted, signal.reason.clone());
            drop(data);
            Body::Signal {
                aborted,
                reason: build(&reason, nodes, index),
            }
        }
    }
}

/// Writes the snapshots of one identity scope, in order (codec.mjs `emitSlots`).
pub fn emit_slots(snapshots: &[&Snapshot]) -> Vec<Json> {
    emit_slots_with(snapshots, |tree| tree)
}

/// emit_slots, each slot's tree handed to `each` as soon as it is written (package X6b-h: the end folds each into its
/// tree table, so the written slots are never all held whole at once).
pub fn emit_slots_with(snapshots: &[&Snapshot], mut each: impl FnMut(Json) -> Json) -> Vec<Json> {
    let mut totals: HashMap<u64, usize> = HashMap::new();
    for snapshot in snapshots {
        for (id, seen, _) in &snapshot.nodes {
            *totals.entry(*id).or_default() += seen;
        }
    }
    let mut numbers: HashMap<u64, i64> = HashMap::new();
    let mut next = 0;
    let mut out = Vec::with_capacity(snapshots.len());
    for snapshot in snapshots {
        let bodies: HashMap<u64, &Body> = snapshot.nodes.iter().map(|(id, _, body)| (*id, &**body)).collect();
        let mut emitter = Emitter {
            bodies,
            totals: &totals,
            numbers: &mut numbers,
            next: &mut next,
            here: HashSet::new(),
        };
        out.push(each(emitter.emit(&snapshot.root)));
    }
    out
}

struct Emitter<'a> {
    bodies: HashMap<u64, &'a Body>,
    totals: &'a HashMap<u64, usize>,
    numbers: &'a mut HashMap<u64, i64>,
    next: &'a mut i64,
    here: HashSet<u64>,
}

impl Emitter<'_> {
    fn emit(&mut self, slot: &Slot) -> Json {
        let id = match slot {
            Slot::Tree(tree) => return tree.clone(),
            Slot::Object(id) => *id,
        };
        if self.totals.get(&id).copied().unwrap_or(0) > 1 {
            let n = match self.numbers.get(&id) {
                Some(n) => *n,
                None => {
                    *self.next += 1;
                    self.numbers.insert(id, *self.next);
                    *self.next
                }
            };
            if !self.here.insert(id) {
                return Json::object(vec![("$dr", Json::str("ref")), ("n", Json::Number(n as f64))]);
            }
            let body = self.body(id);
            return Json::object(vec![("$dr", Json::str("id")), ("n", Json::Number(n as f64)), ("value", body)]);
        }
        self.body(id)
    }

    fn members(&mut self, members: &[(Str, Slot)]) -> Vec<(Str, Json)> {
        members.iter().map(|(key, slot)| (key.clone(), self.emit(slot))).collect()
    }

    fn body(&mut self, id: u64) -> Json {
        let Some(body) = self.bodies.get(&id).copied() else { return Json::Null };
        let tagged = |tag: &str, rest: Vec<(&str, Json)>| {
            let mut members = vec![("$dr", Json::str(tag))];
            members.extend(rest);
            Json::object(members)
        };
        match body {
            Body::Tree(tree) => tree.clone(),
            Body::Signal { aborted, reason } => tagged("abortsignal", vec![("aborted", Json::Bool(*aborted)), ("reason", self.emit(reason))]),
            Body::Members { members, wrap } => {
                let written = Json::Object(self.members(members));
                match wrap {
                    Wrap::NullProto => tagged("nullproto", vec![("value", written)]),
                    Wrap::Class(name) => tagged("class", vec![("name", name.clone().map_or(Json::Null, Json::String)), ("value", written)]),
                    Wrap::Plain if written.get("$dr").is_some() => tagged("escape", vec![("value", written)]),
                    Wrap::Plain => written,
                }
            }
            Body::Array { items, len, class, props } => {
                let mut written = Vec::with_capacity(items.len());
                let mut next: u32 = 0;
                for (index, slot) in items {
                    if *index > next {
                        written.push(tagged("hole", vec![("n", Json::Number(f64::from(index - next)))]));
                    }
                    written.push(self.emit(slot));
                    next = index + 1;
                }
                if *len > next {
                    written.push(tagged("hole", vec![("n", Json::Number(f64::from(len - next)))]));
                }
                if class.is_none() && props.is_empty() {
                    return Json::Array(written);
                }
                let mut rest = vec![("items", Json::Array(written))];
                if let Some(class) = class {
                    rest.push(("className", Json::String(class.clone())));
                }
                if !props.is_empty() {
                    rest.push(("props", Json::Object(self.members(props))));
                }
                tagged("array", rest)
            }
            Body::Map(entries) => {
                let written = entries.iter().map(|(key, value)| Json::Array(vec![self.emit(key), self.emit(value)])).collect();
                tagged("map", vec![("entries", Json::Array(written))])
            }
            Body::Set(values) => {
                let written = values.iter().map(|value| self.emit(value)).collect();
                tagged("set", vec![("values", Json::Array(written))])
            }
            Body::Error {
                class,
                name,
                message,
                members,
                cause,
            } => {
                let mut fields = vec![("name", Json::String(name.clone())), ("message", Json::String(message.clone()))];
                // A DOMException's `code` is its name's (codec.mjs writes the getter's value).
                if class.iter().copied().eq("DOMException".encode_utf16()) {
                    fields.push(("code", Json::Number(devryan_client_engine::signal::dom_exception_code(name))));
                }
                let error = Json::object(fields);
                let mut rest = vec![
                    ("name", Json::String(class.clone())),
                    ("error", error),
                    ("value", Json::Object(self.members(members))),
                ];
                if let Some(cause) = cause {
                    rest.push(("cause", self.emit(cause)));
                }
                tagged("class", rest)
            }
        }
    }
}

// ---------------------------------------------------------------- paths

/// A part of a path into a value: a member key, an array index, or a Map entry (by its key) as the recorder writes it.
#[derive(Clone)]
pub enum Part {
    Key(Str),
    Index(u32),
    /// A Map entry by its key, and the path member `{map: key}` the walk made for it, one object shared by every
    /// path below that entry (the recorder's walk spreads the parent's path: `[...where, { map: key }]`).
    Map(Value, Obj),
}

/// The value at `path` in `root` (a bind's path: keys, indices, `{map, part}`, `{set}`, `{own}`).
pub fn at_path(root: &Value, path: &[Json]) -> Option<Value> {
    let mut value = root.clone();
    for part in path {
        let Value::Object(object) = &value else { return None };
        let next = match part {
            Json::String(key) => own_data(object, key),
            Json::Number(index) => own_data(object, &s(&devryan_client_engine::js::number::to_string(*index))),
            Json::Object(_) => {
                if let Some(index) = part.integer("map") {
                    let which = part.integer("part")?;
                    let data = object.borrow();
                    let Kind::Map(entries) = &data.kind else { return None };
                    let entry = entries.get(usize::try_from(index).ok()?)?;
                    match which {
                        0 => Some(entry.0.clone()),
                        1 => Some(entry.1.clone()),
                        _ => None,
                    }
                } else if let Some(index) = part.integer("set") {
                    let data = object.borrow();
                    let Kind::Set(values) = &data.kind else { return None };
                    values.get(usize::try_from(index).ok()?).cloned()
                } else if let Some(key) = part.get("own").and_then(Json::as_str) {
                    own_data(object, key)
                } else {
                    None
                }
            }
            _ => None,
        };
        value = next?;
    }
    Some(value)
}

/// An own data member, as `getOwnPropertyDescriptor(...).value` reads it (an array's `length` included).
fn own_data(object: &Obj, key: &[u16]) -> Option<Value> {
    let data = object.borrow();
    if let Kind::Array { elements, .. } = &data.kind {
        if key.iter().copied().eq("length".encode_utf16()) {
            return Some(Value::Number(f64::from(elements.len())));
        }
        if let Some(index) = array_index(key) {
            return elements.get(index).cloned();
        }
    }
    if let Kind::Error { message, .. } = &data.kind
        && key.iter().copied().eq("message".encode_utf16())
        && !data.props.has(key)
    {
        return Some(Value::String(message.clone()));
    }
    data.props.get(key).cloned()
}

/// Every object reached from `root` with its path (engine-ts.mjs `identityPaths`, the recorder's change-set rule):
/// each object once below (a second sight is listed, not walked), functions not walked, Map entries by key.
pub fn identity_paths(root: &Value) -> Vec<(Vec<Part>, Obj)> {
    let mut out = Vec::new();
    let mut visited: HashSet<u64> = HashSet::new();
    walk(root, Vec::new(), &mut out, &mut visited);
    out
}

fn walk(value: &Value, at: Vec<Part>, out: &mut Vec<(Vec<Part>, Obj)>, visited: &mut HashSet<u64>) {
    let Value::Object(object) = value else { return };
    out.push((at.clone(), object.clone()));
    if !visited.insert(object.id()) || object.is_function() {
        return;
    }
    let children: Vec<(Part, Value)> = {
        let data = object.borrow();
        match &data.kind {
            Kind::Map(entries) => entries
                .iter()
                .map(|(key, entry)| {
                    let part = Obj::object_from(vec![(s("map"), key.clone())]);
                    (Part::Map(key.clone(), part), entry.clone())
                })
                .collect(),
            // A Set has no own members; a port and a leaf are walked by their own members (none the families hold).
            // A function is not walked; a port and a leaf hold no member the families write.
            Kind::Port(_) | Kind::Leaf(_) | Kind::Function { .. } | Kind::Promise(_) | Kind::Closure { .. } | Kind::Signal(_) => Vec::new(),
            // A Set or a Date is walked by its own members, as the recorder walks every object.
            Kind::Set(_) | Kind::Date(_) => data.props.entries().into_iter().map(|(key, value)| (Part::Key(key), value)).collect(),
            Kind::Array { elements, .. } => {
                let mut list: Vec<(Part, Value)> = elements.present().map(|(index, item)| (Part::Index(index), item.clone())).collect();
                list.extend(data.props.entries().into_iter().map(|(key, value)| (Part::Key(key), value)));
                list
            }
            _ => data.props.entries().into_iter().map(|(key, value)| (Part::Key(key), value)).collect(),
        }
    };
    for (part, child) in children {
        let mut next = at.clone();
        next.push(part);
        walk(&child, next, out, visited);
    }
}

/// The change set: every path of `after`'s walk whose object is not the one the same path held in `before`.
pub fn changed_paths(before: &[(Vec<Part>, Obj)], after: &[(Vec<Part>, Obj)]) -> Vec<Vec<Part>> {
    let mut keys: Vec<Value> = Vec::new();
    let mut key_of = |path: &[Part]| -> Vec<u8> {
        let mut out = Vec::new();
        for part in path {
            match part {
                Part::Key(key) => {
                    out.push(b'k');
                    for unit in key.iter() {
                        out.extend_from_slice(&unit.to_le_bytes());
                    }
                }
                Part::Index(index) => {
                    out.push(b'i');
                    out.extend_from_slice(&index.to_le_bytes());
                }
                Part::Map(key, _) => {
                    let id = keys
                        .iter()
                        .position(|known| devryan_client_engine::js::same_value_zero(known, key))
                        .unwrap_or_else(|| {
                            keys.push(key.clone());
                            keys.len() - 1
                        });
                    out.push(b'm');
                    out.extend_from_slice(&id.to_le_bytes());
                }
            }
            out.push(0xff);
        }
        out
    };
    let mut known: HashMap<Vec<u8>, u64> = HashMap::new();
    for (path, object) in before {
        known.insert(key_of(path), object.id());
    }
    after
        .iter()
        .filter(|(path, object)| known.get(&key_of(path)) != Some(&object.id()))
        .map(|(path, _)| path.clone())
        .collect()
}

/// A change set as the value the recorder takes: a list of paths, each a list of keys, indices and `{map: key}`.
pub fn paths_value(paths: &[Vec<Part>]) -> Value {
    let items = paths
        .iter()
        .map(|path| {
            let parts = path
                .iter()
                .map(|part| match part {
                    Part::Key(key) => Value::String(key.clone()),
                    Part::Index(index) => Value::Number(f64::from(*index)),
                    Part::Map(_, part) if devryan_client_engine::plant::on("runner-map-part-unshared") => {
                        let key = part.borrow().props.get(&s("map")).cloned().unwrap_or(Value::Undefined);
                        Value::Object(Obj::object_from(vec![(s("map"), key)]))
                    }
                    Part::Map(_, part) => Value::Object(part.clone()),
                })
                .collect();
            Value::Object(Obj::array(parts))
        })
        .collect();
    Value::Object(Obj::array(items))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::{parse, write};

    fn text(tree: &Json) -> String {
        let mut out = Vec::new();
        write(tree, &mut out);
        String::from_utf8(out).unwrap()
    }

    /// Rebuilds each tree in one case scope and writes them back as one identity scope.
    fn round_trip(trees: &[&str]) -> Vec<String> {
        let mut bound = HashMap::new();
        let values: Vec<Value> = trees
            .iter()
            .map(|tree| rebuild(&parse(tree.as_bytes()).unwrap(), &mut bound).unwrap())
            .collect();
        let snapshots: Vec<Snapshot> = values.iter().map(snapshot).collect();
        emit_slots(&snapshots.iter().collect::<Vec<_>>()).iter().map(text).collect()
    }

    #[test]
    fn trees_the_families_exchange_round_trip_byte_for_byte() {
        for tree in [
            r#"[1,{"$dr":"hole","n":2},"x",{"$dr":"undefined"},{"$dr":"number","value":"NaN"},{"$dr":"number","value":"-0"}]"#,
            r#"{"$dr":"escape","value":{"$dr":"x","a":1}}"#,
            r#"{"$dr":"nullproto","value":{"b":2,"a":1}}"#,
            r#"{"$dr":"class","name":"Point","value":{"x":1}}"#,
            r#"{"$dr":"class","name":null,"value":{}}"#,
            r#"{"$dr":"array","items":[1],"props":{"extra":true}}"#,
            r#"{"$dr":"map","entries":[["k",{"$dr":"set","values":[1,"a"]}]]}"#,
            r#"{"$dr":"class","name":"Error","error":{"name":"Error","message":"m"},"value":{"status":503},"cause":"why"}"#,
            r#"{"$dr":"function","name":"f","port":"onRefresh"}"#,
            r#"{"$dr":"date","value":1700000000000}"#,
            r#"{"$dr":"bytes","base64":"AAE="}"#,
            r#"{"a":{"$dr":"id","n":1,"value":{"x":[{"$dr":"ref","n":1}]}},"b":{"$dr":"ref","n":1}}"#,
        ] {
            assert_eq!(round_trip(&[tree]), vec![tree.to_owned()], "{tree}");
        }
        // Integer-like keys come first, ascending, as JSON.parse and every JavaScript object order them.
        assert_eq!(
            round_trip(&[r#"{"b":"bee","2":"two","1":"one"}"#]),
            vec![r#"{"1":"one","2":"two","b":"bee"}"#.to_owned()]
        );
    }

    #[test]
    fn a_plain_byte_array_is_read_by_the_families_and_written_back_as_it_came() {
        let tree = r#"{"$dr":"bytes","base64":"XO37TqI8hyj30pdRp50="}"#;
        let value = rebuild(&parse(tree.as_bytes()).unwrap(), &mut HashMap::new()).unwrap();
        let Value::Object(object) = &value else { panic!("an object") };
        let bytes = match &object.borrow().kind {
            Kind::Leaf(leaf) => leaf.downcast_ref::<devryan_client_engine::js::BytesLeaf>().map(|leaf| leaf.bytes.clone()),
            _ => None,
        };
        assert_eq!(bytes, Some(vec![92, 237, 251, 78, 162, 60, 135, 40, 247, 210, 151, 81, 167, 157]));
        assert_eq!(round_trip(&[tree]), vec![tree.to_owned()]);
        assert_eq!(decode_base64("AA=="), Some(vec![0]));
        // Non-canonical or marked bytes stay carried leaves, written back as they came.
        for carried in [
            r#"{"$dr":"bytes","base64":"AB=="}"#,
            r#"{"$dr":"bytes","base64":"AAE=","buffer":true}"#,
            r#"{"$dr":"bytes","base64":"A"}"#,
        ] {
            let value = rebuild(&parse(carried.as_bytes()).unwrap(), &mut HashMap::new()).unwrap();
            let Value::Object(object) = &value else { panic!("an object") };
            assert!(
                matches!(&object.borrow().kind, Kind::Leaf(leaf) if leaf.downcast_ref::<Json>().is_some()),
                "{carried}"
            );
            assert_eq!(round_trip(&[carried]), vec![carried.to_owned()]);
        }
    }

    #[test]
    fn an_object_in_two_slots_gets_an_id_in_each_numbered_by_first_appearance() {
        let written = round_trip(&[
            r#"[{"$dr":"id","n":7,"value":{"a":1}},{"$dr":"id","n":3,"value":{}}]"#,
            r#"[{"$dr":"id","n":3,"value":{}},{"$dr":"id","n":7,"value":{"a":1}}]"#,
        ]);
        assert_eq!(
            written,
            vec![
                r#"[{"$dr":"id","n":1,"value":{"a":1}},{"$dr":"id","n":2,"value":{}}]"#,
                r#"[{"$dr":"id","n":2,"value":{}},{"$dr":"id","n":1,"value":{"a":1}}]"#
            ]
        );
    }

    #[test]
    fn what_needs_behaviour_the_families_lack_is_refused() {
        for tree in [
            r#"{"$dr":"bigint","value":"1"}"#,
            r#"{"$dr":"promise"}"#,
            r#"{"$dr":"symbol","n":1}"#,
            r#"{"a":{"$dr":"accessor","get":true,"set":false}}"#,
            r#"{"$dr":"ref","n":1}"#,
            r#"{"$dr":"class","name":"DOMException","error":{"name":"AbortError","message":"m","code":23},"value":{}}"#,
            r#"{"$dr":"abortsignal","reason":null}"#,
        ] {
            assert!(rebuild(&parse(tree.as_bytes()).unwrap(), &mut HashMap::new()).is_err(), "{tree}");
        }
    }

    #[test]
    fn a_known_object_is_brought_in_place_to_the_content_given() {
        let mut bound = HashMap::new();
        let first = rebuild(&parse(br#"{"$dr":"id","n":1,"value":{"a":1,"b":2}}"#).unwrap(), &mut bound).unwrap();
        let again = rebuild(&parse(br#"{"$dr":"id","n":1,"value":{"b":3}}"#).unwrap(), &mut bound).unwrap();
        let (Value::Object(first), Value::Object(again)) = (first, again) else {
            panic!("objects")
        };
        assert!(first.same(&again));
        assert_eq!(text(&emit_slots(&[&snapshot(&Value::Object(first))])[0]), r#"{"b":3}"#);
    }

    #[test]
    fn change_sets_follow_identity_by_path() {
        let mut bound = HashMap::new();
        let root = rebuild(&parse(br#"{"a":{"x":{}},"m":{"$dr":"map","entries":[[1,{}]]}}"#).unwrap(), &mut bound).unwrap();
        let before = identity_paths(&root);
        let Value::Object(object) = &root else { panic!("object") };
        let fresh = Value::Object(Obj::object());
        object.borrow_mut().props.set(s("b"), fresh);
        let after = identity_paths(&root);
        let changes = paths_value(&changed_paths(&before, &after));
        assert_eq!(text(&emit_slots(&[&snapshot(&changes)])[0]), r#"[["b"]]"#);
    }
}
