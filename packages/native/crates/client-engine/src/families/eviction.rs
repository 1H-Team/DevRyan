//! `packages/ui/src/sync/eviction.ts` (family `eviction`, package C12): which directory stores to evict, and whether
//! one may be disposed. child-store inlines the same module; `hasPendingBlockingRequests` is its code, reused. The
//! caller's pending-request check is the injected port `hasPendingBlockingRequests` (a key of the plan).

use crate::ctx::Ctx;
use crate::js::{Js, Obj, Value, get, math_max, sort_by, to_number, truthy};
use crate::plant;

use super::child_store::has_pending_blocking_requests;
use super::message_order::present_items;
use super::store::{map_get, set_has};
use super::{Injected, arg};

pub const EXPORTS: &[&str] = &["hasPendingBlockingRequests", "pickDirectoriesToEvict", "canDisposeDirectory"];

pub const INJECTED: &[Injected] = &[Injected {
    entry: "pickDirectoriesToEvict",
    member: None,
    arg: 0,
    key: Some("hasPendingBlockingRequests"),
    name: "hasPendingBlockingRequests",
    only_function: false,
    collections: false,
}];

pub fn call(ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
    Some(match export {
        "hasPendingBlockingRequests" => {
            if plant::on("eviction-pending-never") {
                Ok(Value::Bool(false))
            } else {
                has_pending_blocking_requests(&arg(args, 0)).map(Value::Bool)
            }
        }
        "pickDirectoriesToEvict" => pick_directories_to_evict(ctx, &arg(args, 0)),
        "canDisposeDirectory" => can_dispose_directory(&arg(args, 0)).map(Value::Bool),
        _ => return None,
    })
}

/// `input.state.get(directory)?.lastAccessAt ?? 0`.
fn last_access_at(state: &Value, directory: &Value) -> Js {
    let entry = map_get(state, directory, "input.state")?;
    let last = crate::js::get_opt(&entry, "lastAccessAt");
    Ok(if last.is_nullish() { Value::Number(0.0) } else { last })
}

/// `pickDirectoriesToEvict(input)`.
fn pick_directories_to_evict(ctx: &mut Ctx<'_>, input: &Value) -> Js {
    let stores = get(input, "stores", "input.stores")?;
    let length = to_number(&get(&stores, "length", "input.stores.length")?);
    let overflow = math_max(0.0, length - to_number(&get(input, "max", "input.max")?));
    let mut pending_overflow = if plant::on("eviction-overflow-ignored") { 0.0 } else { overflow };
    let pins = get(input, "pins", "input.pins")?;
    let mut unpinned = Vec::new();
    for directory in present_items(&stores, "input.stores.filter")? {
        if !set_has(&pins, &directory, "input.pins")? || plant::on("eviction-pins-ignored") {
            unpinned.push(directory);
        }
    }
    let mut sorted = Vec::new();
    for directory in unpinned {
        let check = get(input, "hasPendingBlockingRequests", "input.hasPendingBlockingRequests")?;
        let pending = if check.is_nullish() {
            false
        } else {
            truthy(&ctx.call(&check, std::slice::from_ref(&directory), "input.hasPendingBlockingRequests")?)
        };
        if !pending || plant::on("eviction-pending-ignored") {
            sorted.push(directory);
        }
    }
    let state = get(input, "state", "input.state")?;
    sort_by(&mut sorted, &mut |a: &Value, b: &Value| {
        let order = to_number(&last_access_at(&state, a)?) - to_number(&last_access_at(&state, b)?);
        Ok(if plant::on("eviction-newest-first") { -order } else { order })
    })?;
    let mut output = Vec::new();
    for directory in sorted {
        let last = to_number(&last_access_at(&state, &directory)?);
        let elapsed = to_number(&get(input, "now", "input.now")?) - last;
        let ttl = to_number(&get(input, "ttl", "input.ttl")?);
        let idle = if plant::on("eviction-idle-strict") { elapsed > ttl } else { elapsed >= ttl };
        if !idle && pending_overflow <= 0.0 {
            continue;
        }
        output.push(directory);
        if pending_overflow > 0.0 && !plant::on("eviction-overflow-not-counted") {
            pending_overflow -= 1.0;
        }
    }
    Ok(Value::Object(Obj::array(output)))
}

/// `canDisposeDirectory(input)`.
fn can_dispose_directory(input: &Value) -> Js<bool> {
    if !truthy(&get(input, "directory", "input.directory")?) {
        return Ok(false);
    }
    let mut checks: Vec<(&str, bool)> = vec![("hasStore", false), ("pinned", true), ("booting", true), ("loadingSessions", true)];
    if !plant::on("eviction-dispose-pending-ignored") {
        checks.push(("hasPendingBlockingRequests", true));
    }
    for (key, blocks_when_truthy) in checks {
        if plant::on("eviction-dispose-booting-ignored") && key == "booting" {
            continue;
        }
        if truthy(&get(input, key, key)?) == blocks_when_truthy {
            return Ok(false);
        }
    }
    Ok(true)
}
