//! The orchestration scheduler's core (`devryan-scheduler-core`) as a WebAssembly module (refactor plan section 0c,
//! package X3b), run in the server's own process: the candidate protocol (`devryan-scheduler-candidate`, version 6,
//! written out at the head of `scripts/scheduler-conformance/process-candidate.mjs`) over a hand-written binding of
//! plain exports and one import (no third-party crate). The loader and shell are
//! `packages/orchestration-runtime/scheduler-core.js`.
//!
//! The boundary. A message is UTF-8 JSON, the same text the candidate process reads and writes as one line.
//! - The host delivers a request (`hello`, `construct`, `call`, `invoke`, `answer`, `run`, `abort`, `sync`,
//!   `release`, …): it asks for an input buffer (`sc_input`), writes the message into it and calls `sc_deliver` with
//!   its length; the answer (`{r, pending}`, with version 6's `d` and `rel` when asked for) is in the output buffer
//!   (`sc_output_ptr`, `sc_output_len`) when the call returns.
//! - The core makes a request of the host (`get`, `callHost`, `ask`, `settle`, `answered`, …) through the import
//!   `devryan_scheduler_core.host_exchange(ptr, len)`: the request is `len` bytes at `ptr`; the host answers `{r}`
//!   by writing it into the input buffer and returning its length. While it handles the request the host may
//!   deliver requests of its own (an input placed inside a port call): `sc_deliver` is re-entrant, and every frame
//!   reads its message out of the buffers before it can be re-entered.
//! - A fatal error (`{x}`) and a refusal (`{q: "refuse"}`) go out through the same import, and the host throws
//!   from it: the throw unwinds this module's frames without running their destructors, so the instance is not used
//!   again (the harness takes a new one per case; the product's shell reports the scheduler failed, with no
//!   fallback). Should the host return instead, the module traps.
//! - A panic traps the module (WebAssembly has no unwinding here); its text is kept (`sc_panic_ptr`,
//!   `sc_panic_len`) for the host to report.

use std::cell::RefCell;
use std::rc::Rc;

use devryan_js_layer::js::{self, Value};
use devryan_scheduler_core::Server;
use devryan_scheduler_core::wire::{self, Backend, obj};

/// The ABI the loader speaks (`SCHEDULER_CORE_ABI_VERSION` in scheduler-core.js).
pub const ABI_VERSION: u32 = 1;

thread_local! {
    static SERVER: RefCell<Option<Rc<Server>>> = const { RefCell::new(None) };
    /// What the host writes: a delivered request, or its answer to this side's request.
    static INPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// The answer to the latest `sc_deliver`.
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static PANIC: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "devryan_scheduler_core")]
unsafe extern "C" {
    /// The host handles the request at `ptr` (`len` bytes) and returns the length of its answer in the input buffer.
    fn host_exchange(ptr: *const u8, len: usize) -> usize;
}

/// The native tests' host: a request's bytes in, the answer's bytes out.
#[cfg(not(target_arch = "wasm32"))]
pub type TestHost = Rc<dyn Fn(&[u8]) -> Vec<u8>>;

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    /// The native tests' host (the import's stand-in): a request in, the answer's bytes out.
    static TEST_HOST: RefCell<Option<TestHost>> = const { RefCell::new(None) };
}

/// Installs the native tests' host.
#[cfg(not(target_arch = "wasm32"))]
pub fn set_test_host(host: TestHost) {
    TEST_HOST.with(|slot| *slot.borrow_mut() = Some(host));
}

/// Sends `bytes` to the host and returns its answer's bytes (read out of the input buffer at once).
fn call_host(bytes: &[u8]) -> Vec<u8> {
    #[cfg(target_arch = "wasm32")]
    let len = {
        // SAFETY: the host reads `bytes.len()` bytes at `bytes.as_ptr()` before it returns; `bytes` is this frame's
        // own and lives across the call, whatever the host delivers meanwhile.
        unsafe { host_exchange(bytes.as_ptr(), bytes.len()) }
    };
    #[cfg(not(target_arch = "wasm32"))]
    let len = {
        let host = TEST_HOST.with(|slot| slot.borrow().clone()).expect("a test host is installed");
        let answer = host(bytes);
        let len = answer.len();
        INPUT.with(|input| {
            let mut input = input.borrow_mut();
            if input.len() < len {
                input.resize(len, 0);
            }
            input[..len].copy_from_slice(&answer);
        });
        len
    };
    INPUT
        .with(|input| input.borrow().get(..len).map(<[u8]>::to_vec))
        .unwrap_or_else(|| trap("the host's answer is longer than the input buffer"))
}

/// The module cannot go on: a trap (a native test panics).
fn trap(why: &str) -> ! {
    PANIC.with(|panic| *panic.borrow_mut() = why.as_bytes().to_vec());
    #[cfg(target_arch = "wasm32")]
    core::arch::wasm32::unreachable();
    #[cfg(not(target_arch = "wasm32"))]
    panic!("{why}");
}

fn stringify(tree: &Value) -> Vec<u8> {
    match js::stringify_utf8(tree) {
        Ok(Some(bytes)) => bytes,
        _ => trap("a message that does not stringify"),
    }
}

/// This module's backend: requests and reports through the import.
struct ModuleBackend;

impl Backend for ModuleBackend {
    fn exchange(&self, request: Value) -> Value {
        let answer = call_host(&stringify(&wire::decorate(request)));
        let Ok(tree) = js::parse_utf8(&answer) else {
            wire::fatal("an answer of the host that is no JSON")
        };
        match tree.as_object().and_then(|object| object.get_str("r")) {
            Some(answer) => answer.clone(),
            None => wire::fatal("an answer of the host with no r"),
        }
    }

    fn fatal(&self, message: &str) -> ! {
        call_host(&stringify(&obj(vec![("x", Value::string(message))])));
        trap(message)
    }

    fn refuse(&self, detail: &str) -> ! {
        call_host(&stringify(&obj(vec![("q", Value::string("refuse")), ("detail", Value::string(detail))])));
        trap(detail)
    }
}

fn server() -> Rc<Server> {
    if let Some(server) = SERVER.with(|slot| slot.borrow().clone()) {
        return server;
    }
    std::panic::set_hook(Box::new(|info| {
        let text = info.to_string().into_bytes();
        PANIC.with(|panic| *panic.borrow_mut() = text);
    }));
    wire::set_backend(Rc::new(ModuleBackend));
    let server = Server::start(false);
    SERVER.with(|slot| *slot.borrow_mut() = Some(server.clone()));
    server
}

/// The ABI version (`ABI_VERSION`).
#[unsafe(no_mangle)]
pub extern "C" fn sc_abi_version() -> u32 {
    ABI_VERSION
}

/// A buffer of at least `len` bytes the host writes its next message into (valid until the next `sc_input`). It
/// only grows.
#[unsafe(no_mangle)]
pub extern "C" fn sc_input(len: usize) -> usize {
    INPUT.with(|input| {
        let mut input = input.borrow_mut();
        if input.len() < len {
            input.resize(len, 0);
        }
        input.as_mut_ptr() as usize
    })
}

/// One request of the host (`len` bytes in the input buffer), answered in the output buffer. 0: answered.
#[unsafe(no_mangle)]
pub extern "C" fn sc_deliver(len: usize) -> i32 {
    let server = server();
    let bytes = INPUT.with(|input| input.borrow().get(..len).map(<[u8]>::to_vec));
    let Some(bytes) = bytes else {
        wire::fatal("a request longer than the input buffer")
    };
    let Ok(message) = js::parse_utf8(&bytes) else {
        wire::fatal("a request that is no JSON")
    };
    let answer = stringify(&wire::decorate(server.dispatch(&message)));
    OUTPUT.with(|output| *output.borrow_mut() = answer);
    0
}

/// Where the latest answer starts.
#[unsafe(no_mangle)]
pub extern "C" fn sc_output_ptr() -> usize {
    OUTPUT.with(|output| output.borrow().as_ptr() as usize)
}

/// How long the latest answer is.
#[unsafe(no_mangle)]
pub extern "C" fn sc_output_len() -> usize {
    OUTPUT.with(|output| output.borrow().len())
}

/// The text of the panic (or trap reason) that stopped the module, if any.
#[unsafe(no_mangle)]
pub extern "C" fn sc_panic_ptr() -> usize {
    PANIC.with(|panic| panic.borrow().as_ptr() as usize)
}

#[unsafe(no_mangle)]
pub extern "C" fn sc_panic_len() -> usize {
    PANIC.with(|panic| panic.borrow().len())
}

/// How many ids the core's table holds and how many of them are live (`wire`), the member promises the host holds
/// by id among them (X3b-2d): the bound's tests read them.
#[unsafe(no_mangle)]
pub extern "C" fn sc_table_len() -> usize {
    wire::registry_len() + wire::crossed_promises()
}

#[unsafe(no_mangle)]
pub extern "C" fn sc_table_live() -> usize {
    wire::live_len() + wire::crossed_promises()
}

#[cfg(test)]
mod tests;
