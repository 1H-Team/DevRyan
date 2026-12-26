//! The client state engine of `packages/ui/src/sync`, ported to Rust family
//! by family (refactor program plan file 29, packages C1 to C16a and CT1b), behind the
//! client conformance harness (`scripts/client-conformance/`,
//! docs/TESTING.md). The app in `packages/app` calls it
//! (`crates/client`); nothing that is released does.
//!
//! Sans-IO: no thread, no clock, no system call, no randomness. A family is
//! a step function: its arguments in (and the state it keeps, for the
//! stateful families), its result out; the pure families here
//! make no other observable, `part-delta` and `message-fetch` only the
//! reads and calls of the debug port (`ctx`), and the reducer its module
//! ports, the callbacks its caller hands in and `Date.now()`; the store
//! families their zustand store's notifications and its state; the
//! time-driven families (`directory-disposal`, `child-store`) set and clear
//! timers (effects; a firing is an input) and hand out code the test calls
//! back; the async families (`abort-guard`, `session-creation`, package C6)
//! run on JavaScript's promises and async functions (`promise`) and on
//! `AbortSignal`s (`signal`). The port
//! reproduces today's TypeScript as V8
//! (the product's renderer) runs it, the behaviour earlier reviews flagged as
//! looking wrong included: it fixes nothing. Where V8 and JavaScriptCore (the
//! engine the recordings are made with) differ, V8 is the reference, and the
//! difference is a named rule (docs/TESTING.md, "Engine differences").
//!
//! - `js`: the JavaScript semantics the families depend on;
//! - `families`: the ported families and their registry (`FAMILIES`);
//! - `plant` and `plants`: the planted differences that prove the harness
//!   bites on this code (off unless a runner turns one on).
#![forbid(unsafe_code)]

pub mod ctx;
pub mod families;
pub mod js;
pub mod plant;
pub mod plants;
pub mod promise;
pub mod signal;
pub mod toys;
