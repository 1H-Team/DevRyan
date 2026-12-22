//! `AbortController`, `AbortSignal` and `DOMException` as the families use them (package C6): a signal's state
//! (aborted, its reason), its `abort` listeners in registration order (a listener added twice is kept once, `once`
//! removes it before it runs), the signals `AbortSignal.any` made that follow it, and the DOM's "signal abort": the
//! reason set on the signal and on each dependent not aborted yet, then the signal's listeners called in order,
//! then each dependent's (DOM §3.1.3.1, as WebKit and Node run it).

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Value, error, s};

/// What a signal object holds.
pub struct SignalData {
    pub aborted: bool,
    pub reason: Value,
    /// The `abort` listeners: the function, and whether it was added with `{ once: true }`.
    pub listeners: Vec<(Value, bool)>,
    /// The signals `AbortSignal.any` made that follow this one (they abort when it does).
    pub dependents: Vec<Obj>,
}

/// A fresh signal object in this state (no listener).
pub fn signal(aborted: bool, reason: Value) -> Obj {
    Obj::new(
        Kind::Signal(SignalData {
            aborted,
            reason,
            listeners: Vec::new(),
            dependents: Vec::new(),
        }),
        Props::default(),
    )
}

/// The signal `value` is, if it is one.
pub fn as_signal(value: &Value) -> Option<Obj> {
    match value {
        Value::Object(object) if matches!(object.borrow().kind, Kind::Signal(_)) => Some(object.clone()),
        _ => None,
    }
}

/// `signal.aborted`.
pub fn aborted(signal: &Obj) -> bool {
    matches!(&signal.borrow().kind, Kind::Signal(data) if data.aborted)
}

/// `signal.reason`.
pub fn reason(signal: &Obj) -> Value {
    match &signal.borrow().kind {
        Kind::Signal(data) => data.reason.clone(),
        _ => Value::Undefined,
    }
}

/// `signal.throwIfAborted()`.
pub fn throw_if_aborted(signal: &Obj) -> Js<()> {
    if aborted(signal) { Err(reason(signal)) } else { Ok(()) }
}

/// `signal.addEventListener('abort', listener, { once })`: a listener already there is not added again.
pub fn add_listener(signal: &Obj, listener: Value, once: bool) {
    if let Kind::Signal(data) = &mut signal.borrow_mut().kind
        && !data.listeners.iter().any(|(known, _)| crate::js::strict_equals(known, &listener))
    {
        data.listeners.push((listener, once));
    }
}

/// `signal.removeEventListener('abort', listener)`.
pub fn remove_listener(signal: &Obj, listener: &Value) {
    if let Kind::Signal(data) = &mut signal.borrow_mut().kind {
        data.listeners.retain(|(known, _)| !crate::js::strict_equals(known, listener));
    }
}

/// `new DOMException(message, name)`.
pub fn dom_exception(message: &str, name: &str) -> Value {
    Value::Object(Obj::new(
        Kind::Error {
            class: s("DOMException"),
            name: s(name),
            message: s(message),
            cause: None,
        },
        Props::default(),
    ))
}

/// Sets the state of a signal not aborted yet; whether it was.
fn set_aborted(signal: &Obj, reason: &Value) -> bool {
    match &mut signal.borrow_mut().kind {
        Kind::Signal(data) if !data.aborted => {
            data.aborted = true;
            data.reason = reason.clone();
            true
        }
        _ => false,
    }
}

/// Fires `abort` at a signal: each listener present when the dispatch started and still present when its turn comes
/// is called in order (a `once` listener removed first). A listener's throw is reported by the platform, which this
/// engine does not place: the case stops.
fn fire(ctx: &mut Ctx<'_>, signal: &Obj) -> Js<()> {
    let listeners: Vec<(Value, bool)> = match &signal.borrow().kind {
        Kind::Signal(data) => data.listeners.clone(),
        _ => Vec::new(),
    };
    for (listener, once) in listeners {
        let present = matches!(&signal.borrow().kind, Kind::Signal(data) if data.listeners.iter().any(|(known, _)| crate::js::strict_equals(known, &listener)));
        if !present {
            continue;
        }
        if once {
            remove_listener(signal, &listener);
        }
        if ctx.call(&listener, &[], "an abort listener").is_err() {
            if ctx.halted() {
                return Err(Value::Undefined);
            }
            return Err(ctx.refuse("an abort listener threw, which the platform reports and this engine does not place".into()));
        }
    }
    Ok(())
}

/// `controller.abort(reason)` on the controller's signal (DOM "signal abort"): `undefined` becomes a DOMException
/// `AbortError`, whose message is the engine's (decision CD6, package C26: V8's "This operation was aborted",
/// JavaScriptCore's "The operation was aborted.", which a reset or cancelled recovery intent of the managed
/// orchestration store shows); nothing happens to a signal aborted already.
pub fn abort(ctx: &mut Ctx<'_>, signal: &Obj, reason: Value) -> Js<()> {
    let reason = if matches!(reason, Value::Undefined) {
        let message = match ctx.jobs().engine {
            crate::promise::Engine::V8 => "This operation was aborted",
            crate::promise::Engine::JavaScriptCore => "The operation was aborted.",
        };
        dom_exception(message, "AbortError")
    } else {
        reason
    };
    if !set_aborted(signal, &reason) {
        return Ok(());
    }
    let dependents: Vec<Obj> = match &signal.borrow().kind {
        Kind::Signal(data) => data.dependents.clone(),
        _ => Vec::new(),
    };
    let to_fire: Vec<Obj> = dependents.into_iter().filter(|dependent| set_aborted(dependent, &reason)).collect();
    fire(ctx, signal)?;
    for dependent in to_fire {
        fire(ctx, &dependent)?;
    }
    Ok(())
}

/// `AbortSignal.any(signals)`: aborted at once with the first aborted source's reason, else a signal that follows
/// every source (a source made by `any` itself is followed through its own sources).
pub fn any(signals: &[Value]) -> Js<Obj> {
    let mut sources: Vec<Obj> = Vec::with_capacity(signals.len());
    for value in signals {
        let Some(source) = as_signal(value) else {
            return Err(error("TypeError", "client-engine: AbortSignal.any of something that is no AbortSignal"));
        };
        sources.push(source);
    }
    if let Some(first) = sources.iter().find(|source| aborted(source)) {
        return Ok(signal(true, reason(first)));
    }
    let made = signal(false, Value::Undefined);
    for source in sources {
        let follows = match &source.borrow().kind {
            Kind::Signal(data) => data.dependents.iter().any(|known| known.same(&made)),
            _ => true,
        };
        if !follows && let Kind::Signal(data) = &mut source.borrow_mut().kind {
            data.dependents.push(made.clone());
        }
    }
    Ok(made)
}

/// A DOMException's legacy `code`, which its name gives (WebIDL's table; 0 for any other name).
pub fn dom_exception_code(name: &[u16]) -> f64 {
    const CODES: &[(&str, f64)] = &[
        ("IndexSizeError", 1.0),
        ("HierarchyRequestError", 3.0),
        ("WrongDocumentError", 4.0),
        ("InvalidCharacterError", 5.0),
        ("NoModificationAllowedError", 7.0),
        ("NotFoundError", 8.0),
        ("NotSupportedError", 9.0),
        ("InUseAttributeError", 10.0),
        ("InvalidStateError", 11.0),
        ("SyntaxError", 12.0),
        ("InvalidModificationError", 13.0),
        ("NamespaceError", 14.0),
        ("InvalidAccessError", 15.0),
        ("TypeMismatchError", 17.0),
        ("SecurityError", 18.0),
        ("NetworkError", 19.0),
        ("AbortError", 20.0),
        ("URLMismatchError", 21.0),
        ("QuotaExceededError", 22.0),
        ("TimeoutError", 23.0),
        ("InvalidNodeTypeError", 24.0),
        ("DataCloneError", 25.0),
    ];
    CODES
        .iter()
        .find(|(known, _)| known.encode_utf16().eq(name.iter().copied()))
        .map_or(0.0, |(_, code)| *code)
}
