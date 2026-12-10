//! The conformance runner's protocol (engine protocol 5, `devryan-client-engine-runner`) through this module, built
//! with the `conformance` feature only: `scripts/client-engine-wasm/runner.mjs` feeds it the harness's request lines,
//! so `rust-runner.mjs --runner=` judges the engine as compiled for wasm32 and run by V8 on the same recording as the
//! native runner.

use std::cell::RefCell;

use devryan_client_engine_runner::json::{self, Json};
use devryan_client_engine_runner::protocol::{Answer, Runner};

use crate::BINDING;

thread_local! {
    static RUNNER: RefCell<Runner> = RefCell::new(Runner::default());
}

/// One request line (`len` bytes of the input buffer): the output holds the answer line, newline included. Answers 1
/// after `stop`, else 0.
#[unsafe(no_mangle)]
pub extern "C" fn dr_conformance(len: usize) -> i32 {
    crate::install_panic_hook();
    let line = BINDING.with(|binding| binding.borrow().input.get(..len).map(<[u8]>::to_vec).unwrap_or_default());
    let (id, answer, stop) = match json::parse(&line) {
        Ok(request) => {
            let id = request.get("id").cloned().unwrap_or(Json::Null);
            let (answer, stop) = RUNNER.with(|runner| runner.borrow_mut().handle(&request));
            (id, answer, stop)
        }
        Err(error) => (
            Json::Null,
            Answer::Fail {
                error: format!("not JSON: {}", error.0),
                not_ported: false,
            },
            false,
        ),
    };
    let out = devryan_client_engine_runner::answer_line(id, answer);
    BINDING.with(|binding| binding.borrow_mut().output = out);
    i32::from(stop)
}

/// Turns on the planted difference named by the input (`--plant=<id>`): 0, or 2 with the reason in the error buffer.
#[unsafe(no_mangle)]
pub extern "C" fn dr_conformance_plant(len: usize) -> i32 {
    BINDING.with(|binding| {
        let mut binding = binding.borrow_mut();
        let id = binding
            .input
            .get(..len)
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            .unwrap_or_default();
        match devryan_client_engine::plant::activate(&id) {
            Ok(()) => 0,
            Err(reason) => {
                binding.error = reason.into_bytes();
                2
            }
        }
    })
}
