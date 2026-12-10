//! The session change service on the ledger's process (design file 36,
//! section 2; plan package X2d-2): its calls are `changes.<method>` beside
//! the mutation runtime's, on the same protocol (2).
//!
//! `changes.open {directory, <numeric options>, observers}` configures the
//! service for this process; it is idempotent, and the host sends it first
//! in each process and again after a restart. Any other change call before
//! it fails with `session_changes_unavailable` (503). The runtime's
//! constructor callbacks are host observers (`changes.onDiagnostic`,
//! `changes.onChange`, `changes.previewOwned`, `changes.restoreOwned`),
//! called through `callback {target: {observer, cause}}` and answered by
//! `callback-result`; `observers.<name>: true` in `changes.open` names the
//! ones the host has. Async iterables in a call's input are input streams
//! the process pulls from the host (`proto`: `input-pull`, `input-chunk`,
//! `input-return`).
//!
//! No change method is ported yet: the product build serves `changes.open`
//! and fails every other call with `session_changes_unavailable` whose cause
//! is `change_method_unimplemented`. With `test-hooks` only, the seam
//! `seams::change_stub` answers each method from the script `changes.open`
//! carries (`script.<method>`: a program of the conformance suite's stub
//! interpreter, `stub::change_call`, with the call's arguments in its
//! register `args`; a method the script does not name answers its
//! arguments), so the transport is tested end to end before the port.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use ledger_core::js::JsStr;

use crate::Ret;
use crate::ctx::Ctx;
use crate::js::{Promise, Resolution};
use crate::runtime::{Observers, Scope};
use crate::value::{W, code_error, status_error, truthy};

/// The prefix of every change call.
pub const PREFIX: &str = "changes.";
/// The first change call of each process generation.
pub const OPEN: &str = "changes.open";
/// The runtime's constructor callbacks, observed as `changes.<name>`.
pub const OBSERVERS: [&str; 4] = ["onDiagnostic", "onChange", "previewOwned", "restoreOwned"];

/// Whether `method` is a change call.
pub fn is_change_method(method: &JsStr) -> bool {
    method.to_string_lossy().starts_with(PREFIX)
}

/// `Object.assign(new Error('session_changes_unavailable', { cause }), { code, status: 503 })`.
pub fn unavailable(cause: Option<W>) -> W {
    let mut error = status_error("session_changes_unavailable", 503.0);
    error.cause = cause;
    W::Error(Rc::new(error))
}

/// What `changes.open` configured.
struct Opened {
    /// The options as the host sent them (`script` read by the stub only).
    options: W,
}

/// The observers a stub program may call: the host's change observers that
/// `changes.open` named.
struct ChangeObservers {
    host: Rc<dyn Observers>,
    named: RefCell<HashSet<String>>,
}

impl Observers for ChangeObservers {
    fn has(&self, observer: &str) -> bool {
        self.named.borrow().contains(observer)
    }

    fn callback(&self, observer: &str, payload: W, scope: &Scope) -> crate::WPromise {
        self.host.callback(observer, payload, scope)
    }

    fn observe(&self, observer: &str, payload: W, scope: &Scope) -> Result<(), W> {
        self.host.observe(observer, payload, scope)
    }
}

/// The change service of one process.
pub struct ChangeService {
    observers: Rc<ChangeObservers>,
    opened: RefCell<Option<Opened>>,
}

impl ChangeService {
    pub fn new(host: Rc<dyn Observers>) -> Rc<ChangeService> {
        Rc::new(ChangeService {
            observers: Rc::new(ChangeObservers {
                host,
                named: RefCell::new(HashSet::new()),
            }),
            opened: RefCell::new(None),
        })
    }

    /// `service[method](...args)` inside `ctx`: an async function's promise.
    pub fn call(&self, method: &JsStr, args: Vec<W>, ctx: Ctx, scope: Scope) -> Ret {
        let name = method.to_string_lossy();
        if name == OPEN {
            return Ok(Resolution::Promise(match self.open(args) {
                Ok(()) => Promise::resolve(Resolution::Value(W::Undefined)),
                Err(reason) => Promise::reject(reason),
            }));
        }
        if self.opened.borrow().is_none() {
            return Ok(Resolution::Promise(Promise::reject(unavailable(None))));
        }
        self.serve(&name[PREFIX.len()..], args, ctx, scope)
    }

    /// `changes.open(options)`: the directory checked, the options kept.
    fn open(&self, args: Vec<W>) -> Result<(), W> {
        let options = args.into_iter().next().unwrap_or(W::Undefined);
        if !matches!(options.get("directory"), W::String(_)) {
            return Err(W::Error(Rc::new(status_error(
                "invalid_change_directory",
                400.0,
            ))));
        }
        let observers = options.get("observers");
        *self.observers.named.borrow_mut() = OBSERVERS
            .iter()
            .filter(|name| truthy(&observers.get(name)))
            .map(|name| format!("{PREFIX}{name}"))
            .collect();
        *self.opened.borrow_mut() = Some(Opened { options });
        Ok(())
    }

    /// A change method after `changes.open`. None is ported: the product
    /// build fails it (`session_changes_unavailable`, caused by
    /// `change_method_unimplemented`); the test-hooks build's seam answers it
    /// from the open's script (`stub::change_call`).
    fn serve(&self, method: &str, args: Vec<W>, ctx: Ctx, scope: Scope) -> Ret {
        let options = match self.opened.borrow().as_ref() {
            Some(opened) => opened.options.clone(),
            None => W::Undefined,
        };
        let observers: Rc<dyn Observers> = self.observers.clone();
        if let Some(answered) =
            crate::seams::change_stub(method, &options, args, ctx, scope, observers)
        {
            return answered;
        }
        Ok(Resolution::Promise(Promise::reject(unavailable(Some(
            code_error("change_method_unimplemented"),
        )))))
    }
}
