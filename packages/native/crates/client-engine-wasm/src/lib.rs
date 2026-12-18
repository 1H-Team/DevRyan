//! The client engine as a WebAssembly module (refactor plan section 0c, package X6a): the directory event reducer and
//! the part-delta path of `devryan-client-engine`, behind a store shell (`shell`) whose state lives in the module, and
//! a hand-written binding of plain exports (no third-party crate). **Nothing in the product loads it yet**; the X6a
//! measurement (`scripts/client-engine-wasm/measure.mjs`) and its loader
//! (`packages/native/crates/client-engine-wasm/loader.mjs`) do.
//!
//! The boundary. The JavaScript side asks for an input buffer (`dr_input`), writes UTF-8 into it and calls an entry
//! point with the byte count; an entry point answers a status and leaves its result in the output buffer
//! (`dr_output_ptr`, `dr_output_len`) or its failure text in the error buffer. Both buffers belong to the module and
//! are reused, so no call allocates across the boundary. Into the module go events as their JSON text (what the
//! transport delivered, read by the engine's own `JSON.parse`); out comes a patch (`patch`), the state's changes
//! relative to the mirror the JavaScript side holds.
//!
//! Entry points: `dr_init` (a state as JSON; a new shell), `dr_apply` and `dr_end` (one event at a time, then the end
//! of the flush), `dr_apply_frame` (a flush's events as one JSON array, one patch), `dr_enqueue` and `dr_flush` (the
//! pipeline's queue in the module: an event as it arrives, then the flush), `dr_coalesce` (the pipeline's delta
//! coalescing), `dr_state_json` (the reducer's slices as JSON, for the end-state check), `dr_free`.
//!
//! Status: 0 done; 1 the reducer threw (the event changed nothing, as in the TypeScript); 2 the shell refused (a port
//! it does not answer, a value the patch does not carry, input that is no event): the error buffer says what. A
//! panic traps the module (WebAssembly has no unwinding here): the hook keeps its text (`dr_panic_ptr`), the loader
//! reads it and the instance is not used again.

pub mod patch;
pub mod shell;

use std::cell::RefCell;

use devryan_client_engine::js::{Obj, Value, json_stringify, s};

use shell::{Failure, Shell};

#[cfg(feature = "conformance")]
pub mod conformance;

/// Everything the module holds between calls.
#[derive(Default)]
struct Binding {
    shell: Option<Shell>,
    /// The state the JavaScript mirror holds: what the last patch was written up to (none before the first, or after a
    /// patch failed: the next one is then the whole state).
    visible: Option<patch::Visible>,
    input: Vec<u8>,
    output: Vec<u8>,
    error: Vec<u8>,
}

thread_local! {
    static BINDING: RefCell<Binding> = RefCell::new(Binding::default());
    static PANIC: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

const DONE: i32 = 0;
const THREW: i32 = 1;
const REFUSED: i32 = 2;

fn status(failure: &Failure) -> i32 {
    match failure {
        Failure::Threw(_) => THREW,
        Failure::Refused(_) => REFUSED,
    }
}

impl Binding {
    fn fail(&mut self, failure: &Failure) -> i32 {
        self.error = failure.text().into_bytes();
        status(failure)
    }

    fn shell(&mut self) -> Result<&mut Shell, Failure> {
        self.shell.as_mut().ok_or_else(|| Failure::Refused("dr_init was not called".to_owned()))
    }

    /// Writes the patch from the visible state to the committed one; the mirror holds the committed state after it.
    fn patch(&mut self) -> Result<(), Failure> {
        let Some(shell) = self.shell.as_ref() else {
            return Err(Failure::Refused("dr_init was not called".to_owned()));
        };
        let next = shell.committed.clone();
        let visible = self.visible.take();
        self.visible = Some(patch::write_state_patch(&mut self.output, &next, visible).map_err(|unsupported| Failure::Refused(unsupported.0))?);
        Ok(())
    }

    fn input(&self, len: usize) -> Result<&[u8], Failure> {
        self.input
            .get(..len)
            .ok_or_else(|| Failure::Refused("the input is longer than the buffer dr_input gave".to_owned()))
    }

    fn run(&mut self, work: impl FnOnce(&mut Binding) -> Result<i32, Failure>) -> i32 {
        self.output.clear();
        self.error.clear();
        match work(self) {
            Ok(code) => code,
            Err(failure) => self.fail(&failure),
        }
    }
}

fn with(work: impl FnOnce(&mut Binding) -> Result<i32, Failure>) -> i32 {
    BINDING.with(|binding| binding.borrow_mut().run(work))
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let text = info.to_string().into_bytes();
        PANIC.with(|panic| *panic.borrow_mut() = text);
    }));
}

/// A buffer of at least `len` bytes the JavaScript side writes the next call's input into (valid until the next
/// `dr_input`). It only grows, so asking again for the same size neither moves nor clears it; a call reads only the
/// length it is given.
#[unsafe(no_mangle)]
pub extern "C" fn dr_input(len: usize) -> usize {
    BINDING.with(|binding| {
        let mut binding = binding.borrow_mut();
        if binding.input.len() < len {
            binding.input.resize(len, 0);
        }
        binding.input.as_mut_ptr() as usize
    })
}

/// Where the last call's result starts.
#[unsafe(no_mangle)]
pub extern "C" fn dr_output_ptr() -> usize {
    BINDING.with(|binding| binding.borrow().output.as_ptr() as usize)
}

/// How long the last call's result is.
#[unsafe(no_mangle)]
pub extern "C" fn dr_output_len() -> usize {
    BINDING.with(|binding| binding.borrow().output.len())
}

/// Where the last call's failure text (UTF-8) starts.
#[unsafe(no_mangle)]
pub extern "C" fn dr_error_ptr() -> usize {
    BINDING.with(|binding| binding.borrow().error.as_ptr() as usize)
}

#[unsafe(no_mangle)]
pub extern "C" fn dr_error_len() -> usize {
    BINDING.with(|binding| binding.borrow().error.len())
}

/// The text of the panic that trapped the module, if one did.
#[unsafe(no_mangle)]
pub extern "C" fn dr_panic_ptr() -> usize {
    PANIC.with(|panic| panic.borrow().as_ptr() as usize)
}

#[unsafe(no_mangle)]
pub extern "C" fn dr_panic_len() -> usize {
    PANIC.with(|panic| panic.borrow().len())
}

/// A new shell over the state in the input (JSON text, `len` bytes); the output holds the whole state as a patch
/// against nothing, which the mirror starts from.
#[unsafe(no_mangle)]
pub extern "C" fn dr_init(len: usize) -> i32 {
    install_panic_hook();
    with(|binding| {
        let state = shell::parse(binding.input(len)?)?;
        if !state.as_object().is_some_and(Obj::is_plain) {
            return Err(Failure::Refused("the state is a plain object".to_owned()));
        }
        binding.shell = Some(Shell::new(state));
        binding.visible = None;
        binding.patch()?;
        Ok(DONE)
    })
}

/// One event (JSON text) of a flush. The output holds a patch when the event committed (an event no streaming batch
/// takes), else nothing (a batched delta waits for the batch's commit).
#[unsafe(no_mangle)]
pub extern "C" fn dr_apply(len: usize, now: f64) -> i32 {
    with(|binding| {
        let event = shell::parse(binding.input(len)?)?;
        let applied = binding.shell()?.apply(&event, now);
        binding.patch()?;
        applied.map(|()| DONE)
    })
}

/// The flush ended: the streaming batch commits; the output holds its patch, if any.
#[unsafe(no_mangle)]
pub extern "C" fn dr_end() -> i32 {
    with(|binding| {
        binding.shell()?.commit_batch();
        binding.patch()?;
        Ok(DONE)
    })
}

fn apply_all(binding: &mut Binding, events: &[Value], now: f64) -> Result<i32, Failure> {
    let shell = binding.shell()?;
    let mut outcome = Ok(DONE);
    for event in events {
        if let Err(failure) = shell.apply(event, now) {
            outcome = Err(failure);
            break;
        }
    }
    shell.commit_batch();
    binding.patch()?;
    outcome
}

/// A whole flush (a JSON array of events) in one call: applied in order, the batch committed, one patch.
#[unsafe(no_mangle)]
pub extern "C" fn dr_apply_frame(len: usize, now: f64) -> i32 {
    with(|binding| {
        let events = shell::parse(binding.input(len)?)?;
        let items = events
            .as_object()
            .and_then(Obj::present_elements)
            .ok_or_else(|| Failure::Refused("a frame is an array of events".to_owned()))?;
        apply_all(binding, &items, now)
    })
}

/// An arriving event (JSON text) into the module's queue: bit 0 of the answer says it is a streaming event (the
/// pipeline's shorter frame), bit 1 that the queue must flush now; a negative answer is a failure.
#[unsafe(no_mangle)]
pub extern "C" fn dr_enqueue(len: usize) -> i32 {
    let code = with(|binding| {
        let event = shell::parse(binding.input(len)?)?;
        let (streaming, now) = binding.shell()?.queue.enqueue(event)?;
        Ok(i32::from(streaming) | (i32::from(now) << 1))
    });
    if BINDING.with(|binding| binding.borrow().error.is_empty()) {
        code
    } else {
        -code
    }
}

/// The queue's flush: its events applied, the batch committed, one patch.
#[unsafe(no_mangle)]
pub extern "C" fn dr_flush(now: f64) -> i32 {
    with(|binding| {
        let events = binding.shell()?.queue.take();
        apply_all(binding, &events, now)
    })
}

/// How many events the module's queue holds.
#[unsafe(no_mangle)]
pub extern "C" fn dr_queue_len() -> usize {
    BINDING.with(|binding| binding.borrow().shell.as_ref().map_or(0, |shell| shell.queue.len()))
}

/// `coalescePartDeltaValue(field, previous, incoming)` of a JSON array of the three: the output holds the result as a
/// patch value against nothing.
#[unsafe(no_mangle)]
pub extern "C" fn dr_coalesce(len: usize) -> i32 {
    with(|binding| {
        let arguments = shell::parse(binding.input(len)?)?;
        let items = arguments
            .as_object()
            .and_then(Obj::present_elements)
            .filter(|items| items.len() == 3)
            .ok_or_else(|| Failure::Refused("dr_coalesce takes [field, previous, incoming]".to_owned()))?;
        let value = shell::coalesce(&items[0], &items[1], &items[2])?;
        patch::write_value(&mut binding.output, &value).map_err(|unsupported| Failure::Refused(unsupported.0))?;
        Ok(DONE)
    })
}

/// `JSON.stringify({ message, part, session_status })` of the committed state (UTF-8), for the end-state check.
#[unsafe(no_mangle)]
pub extern "C" fn dr_state_json() -> i32 {
    with(|binding| {
        let committed = binding.shell()?.committed.clone();
        let slice = Obj::object();
        for key in ["message", "part", "session_status"] {
            devryan_client_engine::js::set(&slice, s(key), devryan_client_engine::js::get_opt(&committed, key));
        }
        let text = json_stringify(&Value::Object(slice))
            .map_err(|_| Failure::Threw("JSON.stringify threw".to_owned()))?
            .ok_or_else(|| Failure::Refused("the state has no JSON".to_owned()))?;
        binding.output = String::from_utf16_lossy(&text).into_bytes();
        Ok(DONE)
    })
}

/// Drops the shell and the buffers (the module's memory keeps its size: WebAssembly memory never shrinks).
#[unsafe(no_mangle)]
pub extern "C" fn dr_free() {
    BINDING.with(|binding| *binding.borrow_mut() = Binding::default());
}

#[cfg(test)]
mod tests;
