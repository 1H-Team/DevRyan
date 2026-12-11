//! `packages/ui/src/sync/abort-retry-guard.ts` (family `abort-guard`, package C6): the manual-abort retry guard. Its
//! state is two module bindings (`records`, a Map, and `abortExecutor`, the executor the sync layer injects), no
//! store; a TTL over the clock it is handed (or `Date.now()`, a clock effect); a debounced re-abort on a timer whose
//! callback calls the executor (an injected port answered with a promise, which a `settle` input settles) and catches
//! its rejection.
//!
//! The re-abort's timer callback is a function this engine makes (`Kind::Closure`): it closes over the session id,
//! the record and the executor as the arrow function does, and reads `records` when it runs.

use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{
    Js, Obj, Value, add, get, is_finite_number, iterate, less_than, math_max, member, own_entries, s, strict_equals, to_number, to_primitive_number, truthy,
};
use crate::plant;
use crate::promise;

use super::store::{Callable, Core, StoreFamily, Unit, map_delete, map_get, map_set, new_map, record};
use super::{Injected, arg};

pub const TTL_MS: f64 = 60_000.0;
pub const MAX_REABORTS: f64 = 3.0;
pub const REABORT_DEBOUNCE_MS: f64 = 1_000.0;
const EPOCH_SECONDS_THRESHOLD: f64 = 1_000_000_000.0;
const EPOCH_MILLISECONDS_THRESHOLD: f64 = 1_000_000_000_000.0;
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// The module's function exports, in module order.
pub const EXPORTS: &[&str] = &[
    "setAbortGuardExecutor",
    "registerManualAbortGuard",
    "clearAbortGuard",
    "clearAbortGuards",
    "resetAbortGuardState",
    "isAbortGuardActive",
    "waitForAbortGuardSettlement",
    "filterSessionStatusThroughAbortGuard",
    "filterSessionStatusSnapshotThroughAbortGuard",
];

/// The executor the sync layer injects is a port (the port map's injected item: the argument itself).
pub const INJECTED: &[Injected] = &[Injected {
    entry: "setAbortGuardExecutor",
    member: None,
    arg: 0,
    key: None,
    name: "abortExecutor",
    only_function: false,
    collections: false,
}];

/// The module: `const records = new Map()`, `let abortExecutor = null`.
pub struct AbortGuard {
    records: Value,
    executor: Value,
}

/// `ToNumber(ToPrimitive(value))`: what `-` and the numeric comparisons take.
fn numeric(value: &Value) -> Js<f64> {
    Ok(to_number(&to_primitive_number(value)?))
}

/// `left >= right`.
fn at_least(left: &Value, right: &Value) -> Js<bool> {
    let (a, b) = (to_primitive_number(left)?, to_primitive_number(right)?);
    if let (Value::String(a), Value::String(b)) = (&a, &b) {
        return Ok(a >= b);
    }
    Ok(to_number(&a) >= to_number(&b))
}

/// `addWithSafeUpperBound(value, amount)`.
fn add_with_safe_upper_bound(value: &Value, amount: f64) -> Js {
    let bound = if plant::on("abort-guard-bound-off-by-one") {
        MAX_SAFE_INTEGER - amount + 1.0
    } else {
        MAX_SAFE_INTEGER - amount
    };
    if at_least(value, &Value::Number(bound))? {
        return Ok(Value::Number(MAX_SAFE_INTEGER));
    }
    add(value, &Value::Number(amount))
}

/// `normalizeRetryTargetAt(next, now)`: `undefined` for no usable target.
fn normalize_retry_target_at(next: &Value, now: &Value) -> Js {
    let Value::Number(number) = next else { return Ok(Value::Undefined) };
    if !is_finite_number(next) || *number <= 0.0 {
        return Ok(Value::Undefined);
    }
    if *number >= EPOCH_MILLISECONDS_THRESHOLD {
        return Ok(next.clone());
    }
    if *number >= EPOCH_SECONDS_THRESHOLD && !plant::on("abort-guard-seconds-as-delay") {
        let milliseconds = number * 1_000.0;
        return Ok(if milliseconds.is_finite() {
            Value::Number(milliseconds)
        } else {
            Value::Undefined
        });
    }
    add_with_safe_upper_bound(now, *number)
}

/// `extendGuardThroughRetry(record, status, now)`.
fn extend_guard_through_retry(record: &Value, status: &Value, now: &Value) -> Js<()> {
    if !get(status, "type", "status.type")?.is_str("retry") {
        return Ok(());
    }
    let Value::Object(object) = record else { return Ok(()) };
    let mut target = get(record, "retryTargetAt", "record.retryTargetAt")?;
    let attempt = get(status, "attempt", "status.attempt")?;
    let changed_attempt = !strict_equals(&get(record, "retryAttempt", "record.retryAttempt")?, &attempt);
    let changed = changed_attempt
        || {
            let next = get(status, "next", "status.next")?;
            !strict_equals(&get(record, "retryNext", "record.retryNext")?, &next)
        }
        || matches!(target, Value::Undefined);
    if changed && !plant::on("abort-guard-target-never-renewed") {
        let next = get(status, "next", "status.next")?;
        target = normalize_retry_target_at(&next, now)?;
        crate::js::set(object, s("retryAttempt"), get(status, "attempt", "status.attempt")?);
        crate::js::set(object, s("retryNext"), get(status, "next", "status.next")?);
        crate::js::set(object, s("retryTargetAt"), target.clone());
    }
    if matches!(target, Value::Undefined) {
        return Ok(());
    }
    let expires = get(record, "expiresAt", "record.expiresAt")?;
    let extended = add_with_safe_upper_bound(&target, TTL_MS)?;
    let latest = math_max(numeric(&expires)?, numeric(&extended)?);
    crate::js::set(object, s("expiresAt"), Value::Number(latest));
    Ok(())
}

impl AbortGuard {
    /// `isAbortGuardActive(sessionId, now)` with `now` evaluated.
    fn is_active(&self, session: &Value, now: &Value) -> Js<bool> {
        let found = map_get(&self.records, session, "records")?;
        if matches!(found, Value::Undefined) {
            return Ok(false);
        }
        let expires = get(&found, "expiresAt", "record.expiresAt")?;
        let expired = if plant::on("abort-guard-expiry-inclusive") {
            !less_than(now, &expires)?
        } else {
            less_than(&expires, now)?
        };
        if expired {
            map_delete(&self.records, session, "records")?;
            return Ok(false);
        }
        Ok(true)
    }

    /// `scheduleReabort(sessionId, record, now)`.
    fn schedule_reabort(&self, ctx: &mut Ctx<'_>, session: &Value, record: &Value, now: &Value) -> Js<()> {
        if !truthy(&self.executor) {
            return Ok(());
        }
        let count = get(record, "reabortCount", "record.reabortCount")?;
        let limit = if plant::on("abort-guard-cap-four") {
            MAX_REABORTS + 1.0
        } else {
            MAX_REABORTS
        };
        if at_least(&count, &Value::Number(limit))? {
            return Ok(());
        }
        let last = get(record, "lastReabortAt", "record.lastReabortAt")?;
        if numeric(now)? - numeric(&last)? < REABORT_DEBOUNCE_MS && !plant::on("abort-guard-debounce-off") {
            return Ok(());
        }
        let Value::Object(object) = record else { return Ok(()) };
        crate::js::set(object, s("reabortCount"), add(&count, &Value::Number(1.0))?);
        crate::js::set(object, s("lastReabortAt"), now.clone());
        let callback = reabort_callback(self.records.clone(), session.clone(), record.clone(), self.executor.clone());
        let delay = if plant::on("abort-guard-timer-one-ms") { 1.0 } else { 0.0 };
        ctx.set_timer(&callback, &[], &Value::Number(delay), false)?;
        Ok(())
    }

    /// `filterSessionStatusThroughAbortGuard(sessionId, status, now)` with `now` evaluated.
    fn filter(&self, ctx: &mut Ctx<'_>, session: &Value, status: &Value, now: &Value) -> Js {
        if get(status, "type", "status.type")?.is_str("idle") {
            map_delete(&self.records, session, "records")?;
            return Ok(status.clone());
        }
        if !self.is_active(session, now)? {
            return Ok(status.clone());
        }
        let found = map_get(&self.records, session, "records")?;
        if truthy(&found) {
            extend_guard_through_retry(&found, status, now)?;
            if !plant::on("abort-guard-reabort-skipped") {
                self.schedule_reabort(ctx, session, &found, now)?;
            }
        }
        if get(status, "type", "status.type")?.is_str("retry") && !plant::on("abort-guard-retry-passes") {
            return Ok(record(&[("type", Value::str("idle"))]));
        }
        Ok(status.clone())
    }
}

/// The re-abort's timer callback: `() => { if (records.get(sessionId) !== record) return; void executor(sessionId,
/// record.directory).catch(() => {}) }`.
fn reabort_callback(records: Value, session: Value, record: Value, executor: Value) -> Value {
    promise::closure(
        "",
        Rc::new(move |ctx: &mut Ctx<'_>, _args: &[Value]| {
            let current = map_get(&records, &session, "records")?;
            if !strict_equals(&current, &record) && !plant::on("abort-guard-cleared-guard-reaborts") {
                return Ok(Value::Undefined);
            }
            let directory = get(&record, "directory", "record.directory")?;
            let args = if plant::on("abort-guard-directory-dropped") {
                vec![session.clone()]
            } else {
                vec![session.clone(), directory]
            };
            let answer = ctx.call(&executor, &args, "executor")?;
            // `.catch(() => {})` on what the executor gave: a promise's own method; on anything else the member read
            // and its call (a TypeError when it is no function).
            match promise::as_promise(&answer) {
                Some(made) => {
                    let _ = promise::catch(ctx.jobs(), &made, Box::new(|_: &mut Ctx<'_>, _: Value| Ok(Value::Undefined)));
                }
                None => {
                    let catch = member(&answer, &s("catch")).ok_or_else(|| crate::js::not_an_object(&answer, "executor(...).catch"))?;
                    ctx.call(&catch, &[], "executor(...).catch")?;
                }
            }
            Ok(Value::Undefined)
        }),
    )
}

/// `now ?? Date.now()` for a parameter with that default (only `undefined` takes the default).
fn now_or_clock(ctx: &mut Ctx<'_>, given: Value) -> Js {
    if matches!(given, Value::Undefined) { ctx.date_now() } else { Ok(given) }
}

impl StoreFamily for AbortGuard {
    const STORE: &'static str = "";
    const HAS_STORE: bool = false;
    const EXPORTS: &'static [&'static str] = EXPORTS;
    const BINDINGS: &'static [&'static str] = &["records", "abortExecutor"];
    const LET_BINDINGS: &'static [&'static str] = &["abortExecutor"];

    fn load(_core: &mut Core) -> Self {
        AbortGuard {
            records: new_map(),
            executor: Value::Null,
        }
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.records.clone(), self.executor.clone()]
    }

    fn assign(&mut self, name: &str, value: Value) {
        if name == "abortExecutor" {
            self.executor = value;
        }
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        let Callable::Export(name) = callable else { return Ok(Value::Undefined) };
        let guard = &mut unit.family;
        match *name {
            "setAbortGuardExecutor" => {
                if !plant::on("abort-guard-executor-ignored") {
                    guard.executor = arg(args, 0);
                }
                Ok(Value::Undefined)
            }
            "registerManualAbortGuard" => {
                let (session, directory, status) = (arg(args, 0), arg(args, 1), arg(args, 2));
                let now = now_or_clock(ctx, arg(args, 3))?;
                if !truthy(&session) {
                    return Ok(Value::Undefined);
                }
                let ttl = if plant::on("abort-guard-ttl-short") { TTL_MS - 1.0 } else { TTL_MS };
                let made = record(&[
                    ("directory", directory),
                    ("expiresAt", add_with_safe_upper_bound(&now, ttl)?),
                    ("reabortCount", Value::Number(0.0)),
                    ("lastReabortAt", Value::Number(0.0)),
                ]);
                if truthy(&status) {
                    extend_guard_through_retry(&made, &status, &now)?;
                }
                map_set(&guard.records, session, made, "records")?;
                Ok(Value::Undefined)
            }
            "clearAbortGuard" => {
                if !plant::on("abort-guard-clear-kept") {
                    map_delete(&guard.records, &arg(args, 0), "records")?;
                }
                Ok(Value::Undefined)
            }
            "clearAbortGuards" => {
                for session in iterate(&arg(args, 0), "sessionIds")? {
                    map_delete(&guard.records, &session, "records")?;
                }
                Ok(Value::Undefined)
            }
            "resetAbortGuardState" => {
                if let Value::Object(map) = &guard.records {
                    map.borrow_mut().kind = crate::js::Kind::Map(Vec::new());
                }
                Ok(Value::Undefined)
            }
            "isAbortGuardActive" => {
                let now = now_or_clock(ctx, arg(args, 1))?;
                Ok(Value::Bool(guard.is_active(&arg(args, 0), &now)?))
            }
            "filterSessionStatusThroughAbortGuard" => {
                let now = now_or_clock(ctx, arg(args, 2))?;
                guard.filter(ctx, &arg(args, 0), &arg(args, 1), &now)
            }
            "filterSessionStatusSnapshotThroughAbortGuard" => {
                let statuses = arg(args, 0);
                let now = now_or_clock(ctx, arg(args, 1))?;
                // `Object.entries(statuses)`: a TypeError for `null` and `undefined`, nothing for other primitives.
                let entries = match &statuses {
                    Value::Undefined | Value::Null => return Err(crate::js::not_an_object(&statuses, "Object.entries(statuses)")),
                    Value::Object(object) => own_entries(object),
                    Value::String(_) => {
                        return Err(ctx.refuse("Object.entries of a string, which no recorded case takes".into()));
                    }
                    _ => Vec::new(),
                };
                let mut next: Option<Obj> = None;
                for (session, status) in entries {
                    let filtered = guard.filter(ctx, &Value::String(session.clone()), &status, &now)?;
                    if strict_equals(&filtered, &status) && !plant::on("abort-guard-snapshot-always-copied") {
                        continue;
                    }
                    let copy = next.get_or_insert_with(|| crate::js::spread(&statuses));
                    crate::js::set(copy, session, filtered);
                }
                Ok(next.map_or(statuses, Value::Object))
            }
            "waitForAbortGuardSettlement" => Err(ctx.refuse("waitForAbortGuardSettlement, which no judged case calls".into())),
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<AbortGuard>::load())
}
