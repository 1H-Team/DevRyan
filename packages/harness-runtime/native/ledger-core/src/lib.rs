//! The ledger core: the codecs and the text engine of devryan-ledger
//! (packages/harness-runtime/native/ledger), which links this crate, and the
//! JavaScript value layer that packages/native compiles in by `#[path]`.
//!
//! `js` and `base64` (JavaScript values and JSON, Node's base64) are the
//! native ledger's foundations; `tree`, `keys`, `text` and `paths` its codecs
//! (Git trees and direct tree commits, store keys and list pages, run rows and
//! the text engine, change paths); `diff` the bounded text diff. The crate held
//! a WebAssembly export layer for the JavaScript ledger's loader until X2c
//! deleted both; it has no unsafe code since.
#![forbid(unsafe_code)]

pub mod base64;
pub mod diff;
pub mod js;
pub mod keys;
pub mod paths;
pub mod text;
pub mod tree;
