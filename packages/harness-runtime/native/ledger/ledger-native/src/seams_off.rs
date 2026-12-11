//! The product's seams (`seams.rs` without the `test-hooks` feature): each
//! does nothing, so the code that calls them is the product's as written.
#![forbid(unsafe_code)]

use crate::value::W;

#[inline(always)]
pub fn sync_called() {}

#[inline(always)]
pub fn durability_opened(_directory: &str) {}

#[inline(always)]
pub fn durability_outcome(_op: &str, _directory: &str, outcome: Result<(), W>) -> Result<(), W> {
    outcome
}

#[inline(always)]
pub fn content_opened(_temporary: &str) {}

#[inline(always)]
pub fn content_outcome(_op: &str, _temporary: &str, outcome: Result<(), W>) -> Result<(), W> {
    outcome
}

#[inline(always)]
pub fn crash_point(_point: &str) {}

#[inline(always)]
pub fn observation(_event: &str, _path: &str) {}

#[inline(always)]
pub fn content_linked(_temporary: &str, _outcome: &str) {}

/// A random identifier drawn at a named site of the identifier protocol:
/// `crypto.randomUUID()` (the product never follows the protocol).
#[inline(always)]
pub fn draw_uuid(_site: &str) -> String {
    crate::node::odb::random_uuid()
}

/// The fault seams (`seams.rs`): the product asks no one.
#[inline(always)]
pub fn fault_writer(_out: &crate::proto::Writer) {}

#[inline(always)]
pub fn fault_armed(_op: &str) -> bool {
    false
}

#[inline(always)]
pub fn fs_fault(_op: &str, _path: &str) -> Option<crate::js::Promise<crate::node::fs::Fault, W>> {
    None
}

#[inline(always)]
pub fn fs_fault_result(_kind: &str, _message: &W) -> bool {
    false
}

/// The change service's stub (`seams.rs`): the product build answers no
/// change method.
#[inline(always)]
pub fn change_stub(
    _method: &str,
    _options: &W,
    _args: Vec<W>,
    _ctx: crate::ctx::Ctx,
    _scope: crate::runtime::Scope,
    _observers: std::rc::Rc<dyn crate::runtime::Observers>,
) -> Option<crate::Ret> {
    None
}
