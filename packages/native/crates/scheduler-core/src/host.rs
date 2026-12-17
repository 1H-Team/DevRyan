//! What this side asks of the host (the replayer, through the process
//! candidate; the product's shell): every effect and every input the
//! scheduler reads. Each call sends one request and waits for its answer
//! (`wire::exchange`); a request of the host that arrives meanwhile is
//! dispatched there as at the top. In the candidate process that is
//! [`ProcessBackend`]: lines on stdin and stdout, the nested dispatch through
//! `set_nested`.

use devryan_js_layer::jobs::{Promise, Resolvers};
use devryan_js_layer::js::Value;
use std::cell::RefCell;
use std::collections::HashMap;

use crate::value::{HostRef, V};
use crate::wire::{self, decode, encode, get, obj, text};

/// The dispatch of an input that arrives while this process waits for an answer.
pub type Nested = Box<dyn Fn(&Value) -> Value>;

/// Installs the dispatch for nested inputs (`lib.rs`).
pub fn set_nested(handler: Nested) {
    NESTED.with(|nested| *nested.borrow_mut() = Some(handler));
}

thread_local! {
    static NESTED: RefCell<Option<Nested>> = const { RefCell::new(None) };
    /// Port promises not yet settled, by construction and port.
    static PORTS: RefCell<HashMap<(i64, i64), Resolvers<V, V>>> = RefCell::new(HashMap::new());
}

/// The candidate process's backend: one line per message on stdin and stdout.
pub struct ProcessBackend;

impl wire::Backend for ProcessBackend {
    fn exchange(&self, request: Value) -> Value {
        wire::write(&request);
        loop {
            let Some(tree) = wire::read() else { std::process::exit(0) };
            if let Some(answer) = tree.as_object().and_then(|object| object.get_str("r")) {
                return answer.clone();
            }
            match text(&tree, "t").as_str() {
                "" => wire::fatal("a line that is neither an answer nor a request"),
                _ => {
                    let answer = NESTED.with(|nested| {
                        let nested = nested.borrow();
                        let handler = nested.as_ref().expect("the dispatch is installed");
                        handler(&tree)
                    });
                    wire::write(&answer);
                }
            }
        }
    }

    fn fatal(&self, message: &str) -> ! {
        wire::process_fatal(message)
    }

    /// The host stops the case as not-ported and never answers; this process then only answers `sync` until its
    /// input ends.
    fn refuse(&self, detail: &str) -> ! {
        wire::write(&obj(vec![("q", Value::string("refuse")), ("detail", Value::string(detail))]));
        loop {
            let Some(tree) = wire::read() else { std::process::exit(0) };
            if text(&tree, "t") == "sync" {
                wire::write(&obj(vec![("r", wire::sync_list())]));
            }
        }
    }
}

/// Sends a request and returns its answer (`r`).
fn request(message: Value) -> Value {
    wire::exchange(message)
}

/// Refuses what the case needs: the host stops the case as not-ported (`wire::Backend::refuse`).
pub fn refuse(detail: &str) -> ! {
    wire::refuse(detail)
}

fn c_field(c: i64) -> (&'static str, Value) {
    ("c", Value::Number(c as f64))
}

/// A member of an object the host handed this process (the options, a port object).
pub fn get_member(c: i64, holder: &HostRef, key: &str) -> V {
    let answer = request(obj(vec![
        ("q", Value::string("get")),
        c_field(c),
        ("h", Value::Number(holder.id as f64)),
        ("key", Value::string(key)),
    ]));
    decode(&answer)
}

/// Whether an object the host handed this process has an own member `key`
/// (`Object.prototype.hasOwnProperty.call(holder, key)`; X3b-2d, the request `own`).
pub fn has_own_member(c: i64, holder: &HostRef, key: &str) -> bool {
    let answer = request(obj(vec![
        ("q", Value::string("own")),
        c_field(c),
        ("h", Value::Number(holder.id as f64)),
        ("key", Value::string(key)),
    ]));
    match decode(&answer) {
        V::Bool(found) => found,
        _ => wire::fatal("an answer to an own-member check that is no boolean"),
    }
}

/// A member keyed by a symbol of the scheduler's own module, named by its description (the tag `y`, as the
/// recording names it).
pub fn get_member_symbol(c: i64, holder: &HostRef, description: &str) -> V {
    let answer = request(obj(vec![
        ("q", Value::string("get")),
        c_field(c),
        ("h", Value::Number(holder.id as f64)),
        ("key", obj(vec![("$", Value::string("y")), ("description", Value::string(description))])),
    ]));
    decode(&answer)
}

/// A call of a function the host handed this process: an option member (the clock, a timer, an
/// identifier) or a port. A port's promise is this process's own, observed as the JavaScript candidate
/// observes it, and settled when the host delivers its answer.
pub fn call(c: i64, function: &HostRef, args: &[V]) -> Result<V, V> {
    let answer = request(obj(vec![
        ("q", Value::string("callHost")),
        c_field(c),
        ("h", Value::Number(function.id as f64)),
        ("args", Value::Array(args.iter().map(encode).collect())),
    ]));
    if let Some(value) = answer.as_object().and_then(|object| object.get_str("return")) {
        return Ok(decode(value));
    }
    if let Some(value) = answer.as_object().and_then(|object| object.get_str("throw")) {
        return Err(decode(value));
    }
    let port = wire::number(&answer, "promise");
    if !port.is_finite() {
        wire::fatal("a host call answered with nothing");
    }
    let port = port as i64;
    let (promise, resolvers) = Promise::<V, V>::with_resolvers();
    if wire::interleaved() {
        // Option B: no observer job. The watch handles a rejection as the observer did (the shell's reaction
        // handles the host's promise), and the host's answer runs the awaiter in its own job (`settle_port`).
        promise.watch(|_| {});
    } else {
        // The candidate's own observer of the port's promise: it writes the answer's settlement.
        let _ = promise.then(
            move |_| {
                answered(c, port, "resolve");
                Ok(devryan_js_layer::jobs::Resolution::Value(V::Undef))
            },
            move |_| {
                answered(c, port, "reject");
                Ok(devryan_js_layer::jobs::Resolution::Value(V::Undef))
            },
        );
    }
    let settle = get(&answer, "settle");
    if matches!(settle, Value::Object(_)) {
        let value = decode(get(settle, "value"));
        if text(settle, "outcome") == "reject" {
            resolvers.reject(value)
        } else {
            resolvers.fulfill(value)
        }
    } else {
        PORTS.with(|ports| ports.borrow_mut().insert((c, port), resolvers));
    }
    Ok(V::Promise(promise))
}

/// The host delivers a port's answer.
pub fn settle_port(c: i64, port: i64, reject: bool, value: V) {
    let Some(resolvers) = PORTS.with(|ports| ports.borrow_mut().remove(&(c, port))) else {
        wire::fatal("an answer to a port with no promise pending");
    };
    let settle = move || if reject { resolvers.reject(value) } else { resolvers.fulfill(value) };
    if wire::interleaved() {
        // Option B: the host's answer is its reaction to the port's promise, the job in which V8 resumes the
        // JavaScript scheduler's await of it; what the settlement queues here runs in it.
        devryan_js_layer::jobs::settle_in_place(settle);
    } else {
        settle();
    }
}

fn answered(c: i64, port: i64, outcome: &str) {
    request(obj(vec![
        ("q", Value::string("answered")),
        c_field(c),
        ("port", Value::Number(port as f64)),
        ("outcome", Value::string(outcome)),
    ]));
}

/// A hidden read (a draw, a clock, an environment variable) at a named site.
pub fn ask(c: i64, kind: &str, fields: Vec<(&str, Value)>) -> V {
    let answer = request(obj(vec![
        ("q", Value::string("ask")),
        c_field(c),
        ("kind", Value::string(kind)),
        ("fields", obj(fields)),
    ]));
    decode(&answer)
}

/// A member's promise settled (the candidate's own observer of it).
pub fn settled(c: i64, call: i64, reject: bool, value: &V) {
    request(obj(vec![
        ("q", Value::string("settle")),
        c_field(c),
        ("call", Value::Number(call as f64)),
        ("outcome", Value::string(if reject { "reject" } else { "resolve" })),
        ("value", encode(value)),
    ]));
}

/// A rejection nothing handled.
pub fn unhandled() {
    request(obj(vec![("q", Value::string("unhandled")), c_field(0)]));
}

/// The job a continuation reaction queued: the host delivers the input placed there (nested, here).
pub fn continue_call(c: i64, call: i64) {
    request(obj(vec![("q", Value::string("continue")), c_field(c), ("call", Value::Number(call as f64))]));
}

/// A `continue-now` job: the host delivers the input placed in the chain from a call's return (nested, here).
pub fn continue_token(c: i64, token: f64) {
    request(obj(vec![("q", Value::string("continue")), c_field(c), ("token", Value::Number(token))]));
}

/// `controller.abort(reason)` of a signal that crossed: the host aborts its controller (and writes the abort).
pub fn abort(c: i64, signal: i64, reason: &V) {
    request(obj(vec![
        ("q", Value::string("abort")),
        c_field(c),
        ("signal", Value::Number(signal as f64)),
        ("reason", encode(reason)),
    ]));
}
