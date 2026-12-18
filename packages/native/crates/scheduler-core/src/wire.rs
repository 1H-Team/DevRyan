//! The candidate's protocol (`devryan-scheduler-candidate`, version 7;
//! `scripts/scheduler-conformance/process-candidate.mjs` is its other side and
//! says what each message means): one JSON object per message, values tagged
//! under `$`, objects named by ids that both sides keep while either holds the
//! object, so identity crosses both ways.
//!
//! This side only answers: every request of the host is answered once, after
//! the requests of this side it caused (a port call, an option read), which
//! the host answers in turn. A request this side makes waits for its answer;
//! a request the host sends meanwhile (a `sync`, an input the recording places
//! inside a port call, a continuation queued there) is dispatched there as at
//! the top. How a message travels is the [`Backend`]'s: lines on stdin and
//! stdout in the candidate process (`host.rs`), a host import and a re-entrant
//! export in the WebAssembly module (`devryan-scheduler-core-wasm`).
//!
//! Version 6 (plan package X3b) adds two things a host asks for in its
//! `hello`, both off unless asked:
//! - `eager`: every message of this side carries `d`, the objects this side
//!   changed since they last crossed (what `sync` gives), so a host sees each
//!   change at the next crossing, as it would in JavaScript, not only at a
//!   `sync`;
//! - `release`: every message of this side carries `rel`, the host values
//!   (`x`) this side no longer holds, which the host may then forget; and the
//!   host's `release {ids}` lets this side forget its functions the host no
//!   longer holds. The objects this side made or took are held weakly by id
//!   in any case, so the table of ids holds only what one side still holds.
//!
//! Version 7 (plan package X3b-2c) adds a third, `context`: every delivery
//! of the host may carry `ctx`, a host value (`x`) that stands for the async
//! context (`AsyncLocalStorage.snapshot()`) the delivery was made in. What
//! the delivery runs, and every job it queues, runs in a frame of the job
//! layer that holds it ([`CONTEXT`], the job layer's `AsyncContextFrame`), as
//! V8 carries the context into each job; every request of this side made
//! there names it (`ctx`, its id), and the host runs what the request does
//! inside that snapshot. The value is dropped with the last frame that holds
//! it, so the host hears of it as of any host value (`rel`).
//!
//! Version 7 also adds `interleave`, option B of decision OD-X3-2: every
//! message of this side carries `qj`, how many jobs this side queued since
//! its last message (the job layer's `on_queue`), so the host queues one job
//! of its own for each at that point of its own queue, and runs this side's
//! oldest job in it (`step`, the job layer's `run_next`).
//! A settlement crosses with no job of its own there (X3b-2d): a member's
//! promise settles the host's in the same instant (a `Promise::watch`; one
//! settled when the call returns crosses settled, `settled` beside
//! `promise`), and the host's answer to a port runs the awaiters here in the
//! host's own reaction job (the job layer's `settle_in_place`).
//!
//! A promise keeps its identity across too (X3b-2d, when the host asked for
//! `release`): a member's promise that crosses names its id (`p` beside
//! `promise`), the same id each time the same promise crosses again (a
//! `shutdown` called twice returns one promise in JavaScript), so the host
//! hands its caller the one promise of its own it made for that id. This side
//! holds the promise under that id until the host releases it (`release`),
//! and under option B observes it once, at its first crossing; it crosses
//! settled (`settled`, `value`) whenever it has settled by then.
//!
//! The request `own` (X3b-2d) asks whether an object the host handed this
//! side has an own member (`Object.prototype.hasOwnProperty.call`), answered
//! with a boolean: a retry in place under result contract v2 checks its
//! options' `variant` so.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::rc::{Rc, Weak};

use devryan_js_layer::jobs::{Promise, Store};
use devryan_js_layer::js::{self, JsObject, JsStr, Value};

use crate::value::{Body, HostRef, HostRefData, Obj, ObjData, Opaque, OpaqueData, Props, SymbolName, V};

pub const PROTOCOL: &str = "devryan-scheduler-candidate";
pub const PROTOCOL_VERSION: f64 = 7.0;

/// How this side's messages travel.
pub trait Backend {
    /// Sends a request of this side and returns the host's answer (its `r`); a request of the host that arrives
    /// meanwhile is dispatched before it.
    fn exchange(&self, request: Value) -> Value;
    /// Reports a fatal error of this side to the host; never returns.
    fn fatal(&self, message: &str) -> !;
    /// Reports what this side does not reproduce (`refuse`); never returns.
    fn refuse(&self, detail: &str) -> !;
}

/// One entry of the id table: functions and host signals are held until the host releases them (it calls the
/// one, aborts the other, by id); objects and host values only while this side holds them.
enum Entry {
    Strong(V),
    Object(Weak<ObjData>),
    Host(Weak<OpaqueData>),
    Stand(Weak<HostRefData>),
}

impl Entry {
    fn get(&self) -> Option<V> {
        match self {
            Entry::Strong(value) => Some(value.clone()),
            Entry::Object(weak) => weak.upgrade().map(|data| V::Obj(Obj(data))),
            Entry::Host(weak) => weak.upgrade().map(|data| V::Opaque(Opaque(data))),
            Entry::Stand(weak) => weak.upgrade().map(|data| V::Host(HostRef(data))),
        }
    }

    fn live(&self) -> bool {
        match self {
            Entry::Strong(_) => true,
            Entry::Object(weak) => weak.strong_count() > 0,
            Entry::Host(weak) => weak.strong_count() > 0,
            Entry::Stand(weak) => weak.strong_count() > 0,
        }
    }
}

thread_local! {
    static IO: RefCell<Option<Io>> = const { RefCell::new(None) };
    static BACKEND: RefCell<Option<Rc<dyn Backend>>> = const { RefCell::new(None) };
    /// Every object, function and host value that crossed, by id (`Entry`).
    static REGISTRY: RefCell<HashMap<i64, Entry>> = RefCell::new(HashMap::new());
    /// The table's size after its last sweep of dead entries.
    static SWEPT: Cell<usize> = const { Cell::new(0) };
    static NEXT_ID: Cell<i64> = const { Cell::new(0) };
    /// Objects with an id changed since they last crossed (`sync` sorts them by id). Held until they are written
    /// back: a change the host must see outlives this side's own use of the object.
    static DIRTY: RefCell<Vec<Rc<ObjData>>> = const { RefCell::new(Vec::new()) };
    /// Host values this side dropped, not yet reported (`rel`).
    static RELEASED: RefCell<Vec<i64>> = const { RefCell::new(Vec::new()) };
    /// What the host asked for in its `hello`.
    static EAGER: Cell<bool> = const { Cell::new(false) };
    static RELEASE: Cell<bool> = const { Cell::new(false) };
    static CONTEXT_ON: Cell<bool> = const { Cell::new(false) };
    /// Option B (`interleave`): whether every message counts the jobs queued since the last, and how many.
    static INTERLEAVE: Cell<bool> = const { Cell::new(false) };
    static QUEUED: Cell<usize> = const { Cell::new(0) };
    /// The member promises that crossed while the host asked for `release`, each under its id until the host
    /// releases it, with its outcome once this side's watch has seen it (option B).
    static PROMISES: RefCell<Vec<Crossed>> = const { RefCell::new(Vec::new()) };
}

/// Where a crossed promise's outcome is written once observed (option B's watch).
pub type Outcome = Rc<RefCell<Option<Result<V, V>>>>;

/// A member's promise the host holds by id (`p`), and its outcome once observed.
struct Crossed {
    id: i64,
    promise: Promise<V, V>,
    outcome: Outcome,
}

/// The host's async context a delivery carried (version 7, `context`), as the job layer's store: the frame of
/// what runs, and of every job it queues, holds it.
pub static CONTEXT: Store<V> = Store::new();

struct Io {
    input: Box<dyn BufRead>,
    output: Box<dyn Write>,
}

/// Installs the streams (stdin and stdout in the binary).
pub fn install(input: Box<dyn BufRead>, output: Box<dyn Write>) {
    IO.with(|io| *io.borrow_mut() = Some(Io { input, output }));
}

/// Installs how messages travel.
pub fn set_backend(backend: Rc<dyn Backend>) {
    BACKEND.with(|slot| *slot.borrow_mut() = Some(backend));
}

fn backend() -> Option<Rc<dyn Backend>> {
    BACKEND.with(|slot| slot.borrow().clone())
}

/// The host's `hello` options (version 6): `eager` changes and `release` of host values; (version 7) `context`,
/// the async context of each delivery.
pub fn set_options(eager: bool, release: bool, context: bool) {
    EAGER.with(|flag| flag.set(eager));
    RELEASE.with(|flag| flag.set(release));
    CONTEXT_ON.with(|flag| flag.set(context));
}

/// Option B (version 7, `interleave`): the job layer tells this side of every job it queues, and every message of
/// this side carries how many since the last (`qj`).
pub fn set_interleave(on: bool) {
    INTERLEAVE.with(|flag| flag.set(on));
    QUEUED.with(|queued| queued.set(0));
    if on {
        devryan_js_layer::jobs::on_queue(Some(std::rc::Rc::new(|count| QUEUED.with(|queued| queued.set(queued.get() + count)))));
    } else {
        devryan_js_layer::jobs::on_queue(None);
    }
}

/// Whether the host runs this side's jobs among its own (option B, `interleave`).
pub fn interleaved() -> bool {
    INTERLEAVE.with(Cell::get)
}

/// A member's promise about to cross, when the host asked for `release` (the product's shell): its id, the slot its
/// outcome is written to, and whether it crossed before under that id (the host still holds it). `None` when the
/// host did not ask (the conformance harness): each crossing then stands alone, as in protocol version 6.
pub fn cross_promise(promise: &Promise<V, V>) -> Option<(i64, Outcome, bool)> {
    if !RELEASE.with(Cell::get) {
        return None;
    }
    let known = PROMISES.with(|list| {
        list.borrow()
            .iter()
            .find(|crossed| crossed.promise.same(promise))
            .map(|crossed| (crossed.id, crossed.outcome.clone()))
    });
    if let Some((id, outcome)) = known {
        return Some((id, outcome, true));
    }
    let id = next_id();
    let outcome: Outcome = Rc::new(RefCell::new(None));
    PROMISES.with(|list| {
        list.borrow_mut().push(Crossed {
            id,
            promise: promise.clone(),
            outcome: outcome.clone(),
        })
    });
    Some((id, outcome, false))
}

/// How many member promises the host holds by id (tests of the bound).
pub fn crossed_promises() -> usize {
    PROMISES.with(|list| list.borrow().len())
}

/// Runs `run` (one delivery) in the async context the delivery carries (`ctx`, version 7): what it runs and every
/// job it queues hold it. A delivery with none runs in the frame current here.
pub fn in_context<R>(message: &Value, run: impl FnOnce() -> R) -> R {
    if !CONTEXT_ON.with(Cell::get) {
        return run();
    }
    match get(message, "ctx") {
        Value::Undefined => run(),
        tree => match decode(tree) {
            context @ V::Opaque(_) => CONTEXT.run(context, run),
            _ => fatal("a delivery whose ctx is no host value"),
        },
    }
}

/// Sends a request of this side and returns the host's answer. Version 7: a request made in a delivery's async
/// context names it (`ctx`), and the host runs it there.
pub fn exchange(request: Value) -> Value {
    let request = match (CONTEXT_ON.with(Cell::get), &request) {
        (true, Value::Object(object)) => match CONTEXT.get() {
            Some(V::Opaque(context)) => {
                let mut object = object.clone();
                object.set("ctx", Value::Number(context.0.id as f64));
                Value::Object(object)
            }
            _ => request,
        },
        _ => request,
    };
    match backend() {
        Some(backend) => backend.exchange(request),
        None => fatal("no backend is installed"),
    }
}

/// Refuses what the case needs (the host stops the case as not-ported).
pub fn refuse(detail: &str) -> ! {
    match backend() {
        Some(backend) => backend.refuse(detail),
        None => fatal("no backend is installed"),
    }
}

/// The next line as a JSON tree; `None` at the end of input (the process backend).
pub fn read() -> Option<Value> {
    let mut line = String::new();
    let read = IO.with(|io| io.borrow_mut().as_mut().expect("streams installed").input.read_line(&mut line));
    match read {
        Ok(0) => None,
        Ok(_) => match js::parse_utf8(line.trim_end_matches('\n').as_bytes()) {
            Ok(tree) => Some(tree),
            Err(_) => fatal("a line that is no JSON"),
        },
        Err(_) => None,
    }
}

/// Writes one line (the process backend), with what version 6 adds to every message of this side.
pub fn write(tree: &Value) {
    let tree = decorate(tree.clone());
    let Ok(Some(mut bytes)) = js::stringify_utf8(&tree) else {
        fatal("a message that does not stringify")
    };
    bytes.push(b'\n');
    let failed = IO.with(|io| {
        let mut io = io.borrow_mut();
        let output = &mut io.as_mut().expect("streams installed").output;
        output.write_all(&bytes).and_then(|()| output.flush()).is_err()
    });
    if failed {
        std::process::exit(0);
    }
}

/// A message of this side with `d` (its changed objects, when the host asked for them eagerly) and `rel` (the host
/// values it dropped, when the host asked to be told).
pub fn decorate(tree: Value) -> Value {
    let eager = EAGER.with(Cell::get);
    let release = RELEASE.with(Cell::get);
    let interleave = INTERLEAVE.with(Cell::get);
    if !eager && !release && !interleave {
        return tree;
    }
    let mut object = match &tree {
        Value::Object(object) => object.clone(),
        _ => return tree,
    };
    if eager {
        let changed = drain_changed();
        if !changed.is_empty() {
            object.set("d", Value::Array(changed.iter().map(encode).collect()));
        }
    }
    if release {
        let released = RELEASED.with(|list| std::mem::take(&mut *list.borrow_mut()));
        if !released.is_empty() {
            object.set("rel", Value::Array(released.into_iter().map(|id| Value::Number(id as f64)).collect()));
        }
    }
    if interleave {
        let queued = QUEUED.with(|queued| queued.replace(0));
        if queued > 0 {
            object.set("qj", Value::Number(queued as f64));
        }
    }
    Value::Object(object)
}

/// A fatal error of this side: reported, then this side ends (the process exits; the module traps).
pub fn fatal(message: &str) -> ! {
    if let Some(backend) = backend() {
        backend.fatal(message)
    }
    process_fatal(message)
}

/// The process backend's fatal error: the line `{x}`, then exit 70.
pub fn process_fatal(message: &str) -> ! {
    let mut out = JsObject::new();
    out.set("x", Value::string(message));
    let bytes = js::stringify_utf8(&Value::Object(out)).ok().flatten().unwrap_or_default();
    IO.with(|io| {
        if let Ok(mut io) = io.try_borrow_mut()
            && let Some(io) = io.as_mut()
        {
            let _ = io.output.write_all(&bytes);
            let _ = io.output.write_all(b"\n");
            let _ = io.output.flush();
        }
    });
    std::process::exit(70);
}

pub fn obj(entries: Vec<(&str, Value)>) -> Value {
    let mut out = JsObject::new();
    for (key, value) in entries {
        out.set(key, value);
    }
    Value::Object(out)
}

pub fn get<'a>(tree: &'a Value, key: &str) -> &'a Value {
    static UNDEFINED: Value = Value::Undefined;
    tree.as_object().and_then(|object| object.get_str(key)).unwrap_or(&UNDEFINED)
}

pub fn text(tree: &Value, key: &str) -> String {
    match get(tree, key) {
        Value::String(text) => text.to_string_lossy(),
        _ => String::new(),
    }
}

pub fn number(tree: &Value, key: &str) -> f64 {
    match get(tree, key) {
        Value::Number(value) => *value,
        _ => f64::NAN,
    }
}

// ------------------------------------------------------------------ values

fn next_id() -> i64 {
    NEXT_ID.with(|next| {
        next.set(next.get() + 1);
        next.get()
    })
}

fn register(id: i64, value: V) {
    let entry = match &value {
        V::Obj(object) => Entry::Object(Rc::downgrade(&object.0)),
        V::Opaque(host) => Entry::Host(Rc::downgrade(&host.0)),
        V::Host(reference) => Entry::Stand(Rc::downgrade(&reference.0)),
        _ => Entry::Strong(value),
    };
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        registry.insert(id, entry);
        // Dead entries are swept once the table has doubled since the last sweep: amortized constant time per
        // entry, and the table never holds more than twice what is live.
        let swept = SWEPT.with(Cell::get);
        if registry.len() > 64 && registry.len() > swept.saturating_mul(2) {
            registry.retain(|_, entry| entry.live());
            SWEPT.with(|cell| cell.set(registry.len()));
        }
    });
}

fn lookup(id: i64) -> Option<V> {
    REGISTRY.with(|registry| registry.borrow().get(&id).and_then(Entry::get))
}

/// How many ids the table holds, dead entries not yet swept included (tests of the bound).
pub fn registry_len() -> usize {
    REGISTRY.with(|registry| registry.borrow().len())
}

/// How many ids the table holds that are still live.
pub fn live_len() -> usize {
    REGISTRY.with(|registry| registry.borrow().values().filter(|entry| entry.live()).count())
}

/// The host's `release {ids}`: it no longer holds these functions, signals or promises of this side, so this side
/// forgets their ids (what it still holds itself lives on).
pub fn release(ids: &[i64]) {
    REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        for id in ids {
            registry.remove(id);
        }
    });
    PROMISES.with(|list| list.borrow_mut().retain(|crossed| !ids.contains(&crossed.id)));
}

/// An object with an id was changed here (`V::set`): it is written back at the next crossing (`eager`) or `sync`.
pub fn note_changed(object: &Rc<ObjData>) {
    DIRTY.with(|dirty| dirty.borrow_mut().push(object.clone()));
}

/// A host value this side held was dropped: the host may forget it (`rel`, when it asked).
pub fn note_dropped(id: i64) {
    if id == 0 || !RELEASE.with(Cell::get) {
        return;
    }
    RELEASED.with(|list| {
        if let Ok(mut list) = list.try_borrow_mut() {
            list.push(id);
        }
    });
}

/// The objects changed since they last crossed, live and still changed, each once, by id.
fn drain_changed() -> Vec<V> {
    let pending = DIRTY.with(|dirty| std::mem::take(&mut *dirty.borrow_mut()));
    let mut seen = HashSet::new();
    let mut objects: Vec<(i64, V)> = pending
        .into_iter()
        .filter(|data| data.dirty.get() && data.id.get() != 0 && seen.insert(data.id.get()))
        .map(|data| (data.id.get(), V::Obj(Obj(data))))
        .collect();
    objects.sort_by_key(|(id, _)| *id);
    objects.into_iter().map(|(_, value)| value).collect()
}

/// The id of an object or function, given when it first crosses.
fn id_of(value: &V) -> i64 {
    let cell = match value {
        V::Obj(object) => &object.0.id,
        V::Func(func) => &func.0.id,
        _ => unreachable!("only objects and functions have ids"),
    };
    if cell.get() == 0 {
        cell.set(next_id());
        register(cell.get(), value.clone());
    }
    cell.get()
}

fn tag(name: &str, mut rest: Vec<(&str, Value)>) -> Value {
    rest.insert(0, ("$", Value::string(name)));
    obj(rest)
}

fn props_tree(props: &Props, seen: &mut HashSet<i64>) -> Value {
    Value::Array(
        props
            .entries()
            .into_iter()
            .map(|(key, value)| Value::Array(vec![Value::String(key), encode_in(&value, seen)]))
            .collect(),
    )
}

/// An object's members on the wire: `p`, and `y` (protocol version 4) when it holds symbol-keyed ones.
fn members_tree(props: &Props, seen: &mut HashSet<i64>) -> Vec<(&'static str, Value)> {
    let mut fields = vec![("p", props_tree(props, seen))];
    if !props.symbols.is_empty() {
        let pairs = props
            .symbols
            .iter()
            .map(|(name, value)| {
                let (form, text) = match name {
                    SymbolName::WellKnown(text) => ("wellKnown", text),
                    SymbolName::Registered(text) => ("key", text),
                    SymbolName::Described(text) => ("description", text),
                };
                Value::Array(vec![tag("y", vec![(form, Value::String(text.clone()))]), encode_in(value, seen)])
            })
            .collect();
        fields.push(("y", Value::Array(pairs)));
    }
    fields
}

/// A value on the wire.
pub fn encode(value: &V) -> Value {
    encode_in(value, &mut HashSet::new())
}

fn encode_in(value: &V, seen: &mut HashSet<i64>) -> Value {
    match value {
        V::Undef => tag("u", vec![]),
        V::Null => Value::Null,
        V::Bool(value) => Value::Bool(*value),
        V::Str(text) => Value::String(text.clone()),
        V::Num(number) => {
            let special = if number.is_nan() {
                Some("NaN")
            } else if *number == f64::INFINITY {
                Some("Infinity")
            } else if *number == f64::NEG_INFINITY {
                Some("-Infinity")
            } else if *number == 0.0 && number.is_sign_negative() {
                Some("-0")
            } else {
                None
            };
            match special {
                Some(name) => tag("n", vec![("v", Value::string(name))]),
                None => Value::Number(*number),
            }
        }
        V::Host(reference) => tag("h", vec![("id", Value::Number(reference.id as f64))]),
        V::Opaque(host) => tag("x", vec![("id", Value::Number(host.0.id as f64))]),
        V::Signal(signal) => {
            if signal.0.id.get() == 0 {
                signal.0.id.set(next_id());
            }
            tag("g", vec![("id", Value::Number(signal.0.id.get() as f64))])
        }
        V::HostSignal(signal) => tag("G", vec![("id", Value::Number(signal.0.id as f64))]),
        V::Promise(_) => crate::host::refuse("a promise inside a value that crosses to the host"),
        V::Func(func) => {
            let id = id_of(value);
            tag("f", vec![("id", Value::Number(id as f64)), ("name", Value::string(&func.0.name))])
        }
        V::Obj(object) => {
            let id = id_of(value);
            if !seen.insert(id) {
                return tag("r", vec![("id", Value::Number(id as f64))]);
            }
            object.0.dirty.set(false);
            let body = object.0.body.borrow();
            match &*body {
                Body::Object(props) => {
                    let mut fields = vec![("id", Value::Number(id as f64))];
                    fields.extend(members_tree(props, seen));
                    tag("o", fields)
                }
                Body::Array(items) => {
                    let items = items.clone();
                    drop(body);
                    tag(
                        "a",
                        vec![
                            ("id", Value::Number(id as f64)),
                            ("i", Value::Array(items.iter().map(|item| encode_in(item, seen)).collect())),
                        ],
                    )
                }
                Body::Error { class, message, props } => {
                    let mut fields = vec![
                        ("id", Value::Number(id as f64)),
                        ("cls", Value::string(class)),
                        ("message", Value::String(message.clone())),
                    ];
                    fields.extend(members_tree(props, seen));
                    tag("e", fields)
                }
            }
        }
    }
}

fn wire_id(tree: &Value) -> i64 {
    let id = number(tree, "id");
    if !id.is_finite() || id == 0.0 {
        fatal("a value with no id");
    }
    id as i64
}

fn decode_props(tree: &Value) -> Props {
    let mut props = Props::new();
    for pair in get(tree, "p").as_array().unwrap_or(&[]) {
        let [Value::String(key), item] = pair.as_array().unwrap_or(&[]) else {
            fatal("a member that is no pair")
        };
        props.set_js(key.clone(), decode(item));
    }
    // `y` (protocol version 4): symbol-keyed own data members, each `[symbol tag, value]`.
    for pair in get(tree, "y").as_array().unwrap_or(&[]) {
        let [key, item] = pair.as_array().unwrap_or(&[]) else {
            fatal("a symbol-keyed member that is no pair")
        };
        let named = |form: &str| match get(key, form) {
            Value::String(text) => Some(text.clone()),
            _ => None,
        };
        let name = if text(key, "$") != "y" {
            fatal("a symbol-keyed member whose key is no symbol tag")
        } else if let Some(text) = named("wellKnown") {
            SymbolName::WellKnown(text)
        } else if let Some(text) = named("key") {
            SymbolName::Registered(text)
        } else if let Some(text) = named("description") {
            SymbolName::Described(text)
        } else {
            fatal("a symbol tag that names no symbol")
        };
        props.symbols.push((name, decode(item)));
    }
    props
}

/// The live object for an id: the one already known, its content replaced, or a new one.
fn object_for(id: i64, body: Body) -> V {
    if let Some(V::Obj(object)) = lookup(id) {
        *object.0.body.borrow_mut() = body;
        object.0.dirty.set(false);
        return V::Obj(object);
    }
    let made = V::Obj(Obj(Rc::new(ObjData {
        id: Cell::new(id),
        dirty: Cell::new(false),
        body: RefCell::new(body),
    })));
    register(id, made.clone());
    made
}

/// A value from the wire.
pub fn decode(tree: &Value) -> V {
    match tree {
        Value::Undefined => V::Undef,
        Value::Null => V::Null,
        Value::Bool(value) => V::Bool(*value),
        Value::Number(value) => V::Num(*value),
        Value::String(text) => V::Str(text.clone()),
        Value::Array(_) => fatal("a bare array on the wire"),
        Value::Object(_) => match text(tree, "$").as_str() {
            "u" => V::Undef,
            "n" => V::Num(match text(tree, "v").as_str() {
                "NaN" => f64::NAN,
                "Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                "-0" => -0.0,
                _ => fatal("an unknown number"),
            }),
            "r" => lookup(wire_id(tree)).unwrap_or_else(|| fatal("a reference to an object that never crossed")),
            "f" => match lookup(wire_id(tree)) {
                Some(func @ V::Func(_)) => func,
                _ => fatal("a function that is not this process's"),
            },
            "h" => {
                let optional = |key: &str| match get(tree, key) {
                    Value::String(text) => Some(Rc::from(text.to_string_lossy().as_str())),
                    _ => None,
                };
                let id = wire_id(tree);
                if let Some(known @ V::Host(_)) = lookup(id) {
                    return known;
                }
                RELEASED.with(|list| list.borrow_mut().retain(|held| *held != id));
                let made = V::Host(HostRef(Rc::new(HostRefData {
                    id,
                    kind: Rc::from(text(tree, "k").as_str()),
                    name: optional("name"),
                    key: optional("key"),
                })));
                register(id, made.clone());
                made
            }
            "x" => {
                // A value the host holds: one value per id while this side holds it, so the host hears when the
                // last copy here is dropped (`rel`). An id dropped and reported only later is taken back here.
                let id = number(tree, "id");
                let id = if id.is_finite() { id as i64 } else { 0 };
                if id != 0 {
                    if let Some(known @ V::Opaque(_)) = lookup(id) {
                        return known;
                    }
                    RELEASED.with(|list| list.borrow_mut().retain(|held| *held != id));
                }
                let made = V::Opaque(Opaque(Rc::new(OpaqueData {
                    id,
                    what: Rc::from(text(tree, "what").as_str()),
                })));
                if id != 0 {
                    register(id, made.clone());
                }
                made
            }
            "s" => crate::host::refuse("the scheduler object passed back in a value"),
            "G" => {
                // A signal of the host: one value for good, its state the host's when it first crossed.
                let id = wire_id(tree);
                if let Some(known @ V::HostSignal(_)) = lookup(id) {
                    return known;
                }
                let aborted = matches!(get(tree, "aborted"), Value::Bool(true));
                let reason = if aborted { decode(get(tree, "reason")) } else { V::Undef };
                let made = V::HostSignal(crate::value::HostSignal::new(id, aborted, reason));
                register(id, made.clone());
                made
            }
            "o" => {
                let id = wire_id(tree);
                let props = decode_props(tree);
                object_for(id, Body::Object(props))
            }
            "a" => {
                let id = wire_id(tree);
                let items = get(tree, "i").as_array().unwrap_or(&[]).iter().map(decode).collect();
                object_for(id, Body::Array(items))
            }
            "e" => {
                let id = wire_id(tree);
                if let Some(known @ V::Obj(_)) = lookup(id) {
                    return known;
                }
                let message = match get(tree, "message") {
                    Value::String(text) => text.clone(),
                    _ => JsStr::from(""),
                };
                let props = decode_props(tree);
                object_for(
                    id,
                    Body::Error {
                        class: Rc::from(text(tree, "cls").as_str()),
                        message,
                        props,
                    },
                )
            }
            _ => fatal("an unknown value tag"),
        },
    }
}

/// Every object changed since it last crossed, as it is now (`sync`), by id.
pub fn sync_list() -> Value {
    Value::Array(drain_changed().iter().map(encode).collect())
}

/// A signal of the host by its id (the host's `abort` names it).
pub fn host_signal(id: i64) -> Option<crate::value::HostSignal> {
    match lookup(id) {
        Some(V::HostSignal(signal)) => Some(signal),
        _ => None,
    }
}

/// A function of this process by its id (an input calls it).
pub fn function(id: i64) -> Option<V> {
    match lookup(id) {
        Some(found @ V::Func(_)) => Some(found),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field<'a>(tree: &'a Value, key: &str) -> &'a Value {
        get(tree, key)
    }

    #[test]
    fn a_change_after_crossing_goes_out_with_the_next_message_when_eager() {
        set_options(true, false, false);
        let object = V::object(vec![("status", V::str("queued"))]);
        let crossed = encode(&object);
        let id = number(&crossed, "id");
        assert!(id > 0.0);
        // Nothing changed: no `d`.
        assert!(matches!(field(&decorate(obj(vec![("r", Value::Null)])), "d"), Value::Undefined));
        object.set("status", V::str("running"));
        object.set("startedAt", V::Num(1.0));
        let out = decorate(obj(vec![("r", Value::Null)]));
        let changed = field(&out, "d").as_array().expect("d").to_vec();
        assert_eq!(changed.len(), 1, "one entry per changed object");
        assert_eq!(number(&changed[0], "id"), id);
        // Written back once: the next message carries nothing.
        assert!(matches!(field(&decorate(obj(vec![("r", Value::Null)])), "d"), Value::Undefined));
        set_options(false, false, false);
    }

    #[test]
    fn a_change_outlives_the_object_until_it_is_written_back() {
        set_options(false, false, false);
        let object = V::object(vec![("n", V::Num(1.0))]);
        encode(&object);
        object.set("n", V::Num(2.0));
        drop(object);
        let list = sync_list();
        assert_eq!(list.as_array().map(<[Value]>::len), Some(1));
    }

    #[test]
    fn the_id_table_holds_what_is_live_and_at_most_twice_that() {
        set_options(false, false, false);
        let kept: Vec<V> = (0..10).map(|n| V::object(vec![("n", V::Num(n as f64))])).collect();
        for item in &kept {
            encode(item);
        }
        for round in 0..2_000 {
            let passing = V::object(vec![("round", V::Num(round as f64))]);
            encode(&passing);
        }
        assert_eq!(live_len(), 10);
        assert!(registry_len() <= 2 * 64 + 10, "the table swept dead entries: {}", registry_len());
        drop(kept);
    }

    /// Records every request; answers each with null.
    struct Recording(RefCell<Vec<Value>>);

    impl Backend for Recording {
        fn exchange(&self, request: Value) -> Value {
            self.0.borrow_mut().push(request);
            Value::Null
        }
        fn fatal(&self, message: &str) -> ! {
            panic!("{message}")
        }
        fn refuse(&self, detail: &str) -> ! {
            panic!("{detail}")
        }
    }

    /// Version 7: what a delivery runs and the jobs it queues keep its `ctx`, each request made there names it,
    /// and the host hears the value released once the last frame that holds it is gone.
    #[test]
    fn a_delivery_s_context_reaches_its_jobs_and_their_requests_then_is_released() {
        use devryan_js_layer::jobs;
        let queues = jobs::Jobs::new(Rc::new(|| {}));
        jobs::install(queues.clone());
        let backend = Rc::new(Recording(RefCell::new(Vec::new())));
        set_backend(backend.clone());
        set_options(false, true, true);
        let delivery = |id: f64| {
            obj(vec![
                ("t", Value::string("call")),
                (
                    "ctx",
                    obj(vec![("$", Value::string("x")), ("id", Value::Number(id)), ("what", Value::string("context"))]),
                ),
            ])
        };
        let request = |name: &'static str| {
            move || {
                exchange(obj(vec![("q", Value::string(name))]));
            }
        };
        in_context(&delivery(-11.0), || {
            request("a-now")();
            jobs::queue_microtask(request("a-job"));
        });
        in_context(&delivery(-12.0), || jobs::queue_microtask(request("b-job")));
        // Outside any delivery's context: no ctx.
        request("none")();
        queues.checkpoint();
        let seen: Vec<(String, Value)> = backend.0.borrow().iter().map(|tree| (text(tree, "q"), get(tree, "ctx").clone())).collect();
        assert_eq!(
            seen,
            vec![
                ("a-now".to_string(), Value::Number(-11.0)),
                ("none".to_string(), Value::Undefined),
                ("a-job".to_string(), Value::Number(-11.0)),
                ("b-job".to_string(), Value::Number(-12.0)),
            ]
        );
        // The jobs ran and dropped their frames: both values are released.
        let out = decorate(obj(vec![("r", Value::Null)]));
        let mut released = field(&out, "rel").as_array().map(<[Value]>::to_vec).unwrap_or_default();
        released.sort_by(|a, b| match (a, b) {
            (Value::Number(a), Value::Number(b)) => a.total_cmp(b),
            _ => std::cmp::Ordering::Equal,
        });
        assert_eq!(released, vec![Value::Number(-12.0), Value::Number(-11.0)]);
        // Without `context` a ctx is not read.
        set_options(false, false, false);
        in_context(&delivery(-13.0), request("off"));
        assert!(matches!(get(backend.0.borrow().last().expect("a request"), "ctx"), Value::Undefined));
    }

    /// Option B: each message counts the jobs queued since the last (`qj`), and `step` runs them one at a time.
    #[test]
    fn under_interleave_every_message_counts_the_jobs_queued_since_the_last() {
        use devryan_js_layer::jobs;
        let queues = jobs::Jobs::new(Rc::new(|| {}));
        jobs::install(queues.clone());
        set_options(false, false, false);
        set_interleave(true);
        let ran = Rc::new(RefCell::new(Vec::new()));
        for name in ["one", "two"] {
            let ran = ran.clone();
            jobs::queue_microtask(move || ran.borrow_mut().push(name));
        }
        let out = decorate(obj(vec![("r", Value::Null)]));
        assert_eq!(field(&out, "qj"), &Value::Number(2.0));
        assert!(
            matches!(field(&decorate(obj(vec![("r", Value::Null)])), "qj"), Value::Undefined),
            "counted once"
        );
        assert!(jobs::run_next());
        assert_eq!(*ran.borrow(), ["one"]);
        assert!(jobs::run_next() && !jobs::run_next());
        set_interleave(false);
        jobs::queue_microtask(|| {});
        assert!(matches!(field(&decorate(obj(vec![("r", Value::Null)])), "qj"), Value::Undefined), "off");
        queues.checkpoint();
    }

    #[test]
    fn a_host_value_dropped_here_is_reported_once_and_taken_back_if_it_crosses_again() {
        set_options(false, true, false);
        let host = obj(vec![("$", Value::string("x")), ("id", Value::Number(-7.0)), ("what", Value::string("Timeout"))]);
        let first = decode(&host);
        let second = decode(&host);
        assert!(first.same(&second), "one value per id while held");
        drop(first);
        assert!(matches!(field(&decorate(obj(vec![("r", Value::Null)])), "rel"), Value::Undefined), "still held");
        drop(second);
        // Dropped, then crossing again before the report: taken back, never reported.
        let again = decode(&host);
        assert!(matches!(field(&decorate(obj(vec![("r", Value::Null)])), "rel"), Value::Undefined));
        drop(again);
        let out = decorate(obj(vec![("r", Value::Null)]));
        assert_eq!(field(&out, "rel").as_array().map(<[Value]>::to_vec), Some(vec![Value::Number(-7.0)]));
        set_options(false, false, false);
    }
}
