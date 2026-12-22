//! `packages/ui/src/sync/child-store.ts` (family `child-store`, package C5) with what it inlines:
//! `history-cache-budget.ts` (its 500 ms accounting timer, size estimates and eviction), `eviction.ts`,
//! `session-cache.ts` (`getProtectedSessionCacheIds`, `dropSessionCaches`) and `INITIAL_STATE` of `types.ts`.
//!
//! The test constructs a `ChildStoreManager` (a `new` input), and calls its methods, those of the history budget it
//! holds and those of the directory stores `ensureChild` hands out (zustand stores, one per directory) by the names
//! the recording gives what the steps handed out. The manager and the budget are class instances whose fields are
//! their own members (a snapshot shows them as the recorder does); their methods live on the prototype, so the unit
//! hands out a function per receiver and method (`Instance::method`). Every function the module makes (a method, a
//! closure it returns or subscribes, a store's API) is kept by identity with what it closes over.
//!
//! Ports: the persisted directory cache (`readDirCache`, `persistVcs`, `persistProjectMeta`, `persistIcon`,
//! `persistSessions`), and the functions the test hands in (`configure`'s callbacks, a disposer, an updater,
//! listeners), which the runner makes the port map's injected ports. The budget's accounting timer is a `timer.set`
//! effect; it fires only as an input of the recording.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ctx::Ctx;
use crate::js::{
    Js, Kind, Obj, Props, Proto, Str, Value, WeakLeaf, error, get, get_opt, get_value_key_opt, iterate, less_than, math_max, own_entries, s, same_value_zero,
    sort_by, spread, spread_into, strict_equals, to_number, to_string, truthy, type_of,
};
use crate::plant;

use super::store::{map_delete, map_entries, map_get, map_has, map_set, new_map, new_set, record, set_add, set_delete, set_has};
use super::{Injected, Instance, arg};

pub const EXPORTS: &[&str] = &[
    "shouldBootstrapDirectorySubscription",
    "getActiveDirectoryStoreKeys",
    "getReconnectRecoveryDirectoryStoreKeys",
    "ChildStoreManager",
];

/// The persisted directory cache (`persist-cache.ts`), a module port.
pub const PORTS: &[&str] = &["readDirCache", "persistVcs", "persistProjectMeta", "persistIcon", "persistSessions"];

const fn configured(key: &'static str) -> Injected {
    Injected {
        entry: "ChildStoreManager",
        member: Some("configure"),
        arg: 0,
        key: Some(key),
        name: key,
        only_function: false,
        collections: false,
    }
}

const fn whole(member: &'static str, arg: usize, name: &'static str, only_function: bool) -> Injected {
    Injected {
        entry: "ChildStoreManager",
        member: Some(member),
        arg,
        key: None,
        name,
        only_function,
        collections: false,
    }
}

/// The port map's injected items: `configure`'s callbacks, and the functions handed to the manager's methods and to a
/// directory store's `subscribe` and `setState` (those two only when a function).
pub const INJECTED: &[Injected] = &[
    configured("onBootstrap"),
    configured("onDispose"),
    configured("isBooting"),
    configured("isLoadingSessions"),
    configured("isHistoryProtected"),
    configured("onHistoryEvict"),
    whole("registerDisposer", 1, "disposer", false),
    whole("update", 1, "updater", false),
    whole("subscribeRegistry", 0, "registryListener", false),
    whole("subscribeAll", 0, "allListener", false),
    whole("subscribeSessionLists", 0, "sessionListListener", false),
    whole("subscribeProviderRecoveryInputs", 0, "recoveryListener", false),
    whole("subscribe", 0, "subscriber", true),
    whole("setState", 0, "updater", true),
];

const MAX_DIR_STORES: f64 = 30.0;
const DIR_IDLE_TTL_MS: f64 = 20.0 * 60.0 * 1000.0;
const HISTORY_CACHE_BYTE_LIMIT: f64 = 128.0 * 1024.0 * 1024.0;
const ACCOUNTING_DELAY_MS: f64 = 500.0;

const MANAGER_METHODS: &[&str] = &[
    "notifyRegistrySubscribers",
    "configure",
    "mark",
    "pin",
    "unpin",
    "pinned",
    "ensureChild",
    "getChild",
    "registerDisposer",
    "releaseDirectory",
    "disposeDirectory",
    "discardDirectory",
    "runEviction",
    "hasPendingBlockingRequestsForDirectory",
    "update",
    "getState",
    "disposeAll",
    "subscribeRegistry",
    "subscribeAll",
    "subscribeSessionLists",
    "subscribeProviderRecoveryInputs",
];

const BUDGET_METHODS: &[&str] = &[
    "size",
    "schedule",
    "track",
    "touch",
    "account",
    "flush",
    "snapshot",
    "removeDirectory",
    "dispose",
];

/// The zustand API members, in `createStore`'s order.
const STORE_API: &[&str] = &["setState", "getState", "getInitialState", "subscribe"];

/// What the three registry subscriptions forward to the test's listener.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sync {
    /// `subscribeAll`: every change of every store (the listener subscribed as it is).
    All,
    /// `subscribeSessionLists`: a store's `session` list replaced.
    SessionLists,
    /// `subscribeProviderRecoveryInputs`: a store's `session_status` or `message` replaced.
    Recovery,
}

/// A function the module made, and what it closes over.
#[derive(Clone)]
enum Fun {
    ManagerMethod(Obj, &'static str),
    BudgetMethod(Obj, &'static str),
    /// The budget options' `isProtected` and `onEvict` arrows (closing over the manager).
    IsProtected(Obj),
    OnEvict(Obj),
    /// A directory store's React hook (`useBoundStore`), and its API.
    Hook,
    Api(u64, &'static str),
    /// The state's `patch` and `replace` (`(partial) => set(partial)`).
    Patch(u64),
    Replace(u64),
    /// The store listener that persists metadata (`createDirectoryStore`).
    Persist(Value),
    /// The budget's store listener (`track`).
    BudgetListener(Obj, Value),
    /// zustand's `() => listeners.delete(listener)`.
    Unsubscribe(u64, Value),
    /// `registerDisposer`'s `() => undefined` for a directory with no store.
    Noop,
    DisposerRelease {
        manager: Obj,
        directory: Value,
        disposer: Value,
        active: Rc<Cell<bool>>,
    },
    /// `subscribeRegistry`'s `() => { registrySubscribers.delete(listener) }`.
    RegistryUnsubscribe(Obj, Value),
    /// A registry subscription's `() => { syncStoreSubscriptions(); listener() }`.
    Registry {
        sync: Sync,
        manager: Obj,
        listener: Value,
        unsubscribers: Value,
    },
    /// What the three subscriptions return.
    SyncUnsubscribe {
        registry: Value,
        unsubscribers: Value,
    },
    /// The per-store listener of `subscribeSessionLists` and `subscribeProviderRecoveryInputs`.
    Filter(Sync, Value),
    /// The accounting timer's `() => this.flush()`.
    Flush(Obj),
}

/// A directory store: zustand's state and listeners.
struct Store {
    state: Value,
    initial: Value,
    listeners: Vec<Value>,
}

/// A unit: the module's `INITIAL_STATE`, the functions it made, its directory stores, the managers and budgets it
/// constructed and each budget's size memo (its `WeakMap`, by object number).
pub struct ChildStore {
    initial_state: Value,
    functions: HashMap<u64, Fun>,
    stores: HashMap<u64, Store>,
    managers: HashSet<u64>,
    budgets: HashSet<u64>,
    methods: HashMap<(u64, &'static str), Obj>,
    sizes: HashMap<u64, HashMap<u64, f64>>,
}

fn function(name: &str) -> Obj {
    Obj::new(Kind::Function { name: s(name), port: None }, Props::default())
}

fn number(value: f64) -> Value {
    Value::Number(value)
}

fn text(value: &str) -> Value {
    Value::String(s(value))
}

/// `object.key` (the engine's TypeError on `null` and `undefined`).
fn read(base: &Value, key: &str) -> Js {
    get(base, key, key)
}

fn write(object: &Value, key: &str, value: Value) {
    if let Value::Object(object) = object {
        crate::js::set(object, s(key), value);
    }
}

/// `Object.entries(value)` (the engine's TypeError on `null` and `undefined`).
fn entries(value: &Value, expression: &str) -> Js<Vec<(Str, Value)>> {
    match value {
        Value::Undefined | Value::Null => Err(error(
            "TypeError",
            &format!("client-engine: Object.entries of {} ({expression})", type_of(value)),
        )),
        Value::Object(object) => Ok(own_entries(object)),
        Value::String(text) => Ok(text
            .iter()
            .enumerate()
            .map(|(index, unit)| (s(&index.to_string()), Value::String(vec![*unit].into())))
            .collect()),
        _ => Ok(Vec::new()),
    }
}

/// `value ?? fallback`.
fn or(value: Value, fallback: Value) -> Value {
    if value.is_nullish() { fallback } else { value }
}

/// `left > right`.
fn greater(left: &Value, right: &Value) -> Js<bool> {
    less_than(right, left)
}

fn map_clear(map: &Value) {
    if let Value::Object(object) = map
        && let Kind::Map(entries) = &mut object.borrow_mut().kind
    {
        entries.clear();
    }
}

fn set_clear(set: &Value) {
    if let Value::Object(object) = set
        && let Kind::Set(values) = &mut object.borrow_mut().kind
    {
        values.clear();
    }
}

fn set_values(set: &Value, expression: &str) -> Js<Vec<Value>> {
    iterate(set, expression)
}

fn set_size(set: &Value) -> usize {
    match set {
        Value::Object(object) => match &object.borrow().kind {
            Kind::Set(values) => values.len(),
            _ => 0,
        },
        _ => 0,
    }
}

/// `Object.is(left, right)`.
fn same_value(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => (a.is_nan() && b.is_nan()) || (a == b && a.is_sign_negative() == b.is_sign_negative()),
        _ => strict_equals(left, right),
    }
}

/// `getDirectorySubscriptionKey`: a trimmed, slash-normalized, lower-cased key, or `null`.
fn subscription_key(value: &Value) -> Value {
    let Value::String(raw) = value else { return Value::Null };
    let trimmed = crate::js::string::trim(raw);
    if trimmed.is_empty() {
        return Value::Null;
    }
    // `.replace(/\\/g, "/")`, then `.replace(/\/+$/, "")`, else "/".
    let mut normalized: Vec<u16> = trimmed
        .iter()
        .map(|unit| if *unit == u16::from(b'\\') { u16::from(b'/') } else { *unit })
        .collect();
    if !plant::on("child-store-trailing-slash-kept") {
        while normalized.last() == Some(&u16::from(b'/')) {
            normalized.pop();
        }
    }
    if normalized.is_empty() {
        normalized.push(u16::from(b'/'));
    }
    if plant::on("child-store-key-case-kept") {
        return Value::String(normalized.into());
    }
    Value::String(crate::js::string::to_lower_case(&normalized).into())
}

fn should_bootstrap(requested: &Value, active: &Value) -> Value {
    let active_key = subscription_key(active);
    let requested_key = subscription_key(&or(requested.clone(), active.clone()));
    Value::Bool(!matches!(active_key, Value::Null) && !matches!(requested_key, Value::Null) && strict_equals(&active_key, &requested_key))
}

/// `INITIAL_STATE` of `types.ts` (one object per module, shared by every store's spread).
fn initial_state() -> Value {
    let empty = || record(&[]);
    let list = || Value::Object(Obj::array(Vec::new()));
    let path = || {
        record(&[
            ("state", text("")),
            ("config", text("")),
            ("worktree", text("")),
            ("directory", text("")),
            ("home", text("")),
        ])
    };
    record(&[
        ("project", text("")),
        ("projectMeta", Value::Undefined),
        ("icon", Value::Undefined),
        ("provider", record(&[("all", list()), ("connected", list()), ("default", empty())])),
        ("config", empty()),
        ("path", path()),
        ("status", text("loading")),
        ("agent", list()),
        ("command", list()),
        ("session", list()),
        ("sessionListStatus", text("idle")),
        ("sessionListError", Value::Undefined),
        ("sessionTotal", number(0.0)),
        ("session_status", empty()),
        ("session_diff", empty()),
        ("todo", empty()),
        ("permission", empty()),
        ("question", empty()),
        ("mcp", empty()),
        ("lsp", list()),
        ("vcs", Value::Undefined),
        ("limit", number(5.0)),
        ("session_user_activity", empty()),
        ("revert_transaction", empty()),
        ("message", empty()),
        ("part", empty()),
    ])
}

impl ChildStore {
    fn make(&mut self, name: &str, fun: Fun) -> Value {
        let made = function(name);
        self.functions.insert(made.id(), fun);
        Value::Object(made)
    }

    /// Calls a function value: the module's own as ported, any other as the context calls it (a port, else refused).
    fn call(&mut self, ctx: &mut Ctx<'_>, callee: &Value, args: &[Value], expression: &str) -> Js {
        if let Value::Object(object) = callee
            && let Some(fun) = self.functions.get(&object.id()).cloned()
        {
            return self.run(ctx, fun, args);
        }
        ctx.call(callee, args, expression)
    }

    /// `value.key(...args)`: the member read (a method of an object the unit made too), then called.
    fn call_method(&mut self, ctx: &mut Ctx<'_>, base: &Value, key: &'static str, args: &[Value]) -> Js {
        let mut callee = read(base, key)?;
        if let (Value::Undefined, Value::Object(object)) = (&callee, base)
            && let Some(method) = self.method(object, key)
        {
            callee = method;
        }
        self.call(ctx, &callee, args, key)
    }

    /// `callee?.(...args)`: `undefined` for `null` and `undefined`.
    fn call_optional(&mut self, ctx: &mut Ctx<'_>, callee: &Value, args: &[Value], expression: &str) -> Js {
        if callee.is_nullish() {
            return Ok(Value::Undefined);
        }
        self.call(ctx, callee, args, expression)
    }

    fn run(&mut self, ctx: &mut Ctx<'_>, fun: Fun, args: &[Value]) -> Js {
        let a = |index: usize| arg(args, index);
        match fun {
            Fun::ManagerMethod(manager, name) => self.manager_method(ctx, &manager, name, args),
            Fun::BudgetMethod(budget, name) => self.budget_method(ctx, &budget, name, args),
            Fun::IsProtected(manager) => {
                let callback = get_opt(&Value::Object(manager), "isHistoryProtected");
                let answer = self.call_optional(ctx, &callback, &[a(0), a(1)], "this.isHistoryProtected")?;
                Ok(or(answer, Value::Bool(false)))
            }
            Fun::OnEvict(manager) => {
                let callback = get_opt(&Value::Object(manager), "onHistoryEvict");
                self.call_optional(ctx, &callback, &[a(0), a(1)], "this.onHistoryEvict")
            }
            Fun::Hook => Err(ctx.refuse("a call of a directory store's React hook, which the Rust runner does not render".into())),
            Fun::Api(store, name) => self.api(ctx, store, name, args),
            Fun::Patch(store) | Fun::Replace(store) => {
                self.set_state(ctx, store, a(0), &Value::Undefined)?;
                Ok(Value::Undefined)
            }
            Fun::Persist(directory) => {
                let (state, previous) = (a(0), a(1));
                for (key, port) in [
                    ("vcs", "persistVcs"),
                    ("projectMeta", "persistProjectMeta"),
                    ("icon", "persistIcon"),
                    ("session", "persistSessions"),
                ] {
                    if !strict_equals(&read(&state, key)?, &read(&previous, key)?) && !plant::on("child-store-persist-skipped") {
                        ctx.port(port, &[directory.clone(), read(&state, key)?])?;
                        if plant::on("child-store-persist-doubled") {
                            ctx.port(port, &[directory.clone(), read(&state, key)?])?;
                        }
                    }
                }
                Ok(Value::Undefined)
            }
            Fun::BudgetListener(budget, directory) => {
                let (state, previous) = (a(0), a(1));
                let keys: &[&str] = if plant::on("child-store-budget-ignores-parts") {
                    &["message", "session_status", "permission", "question", "revert_transaction"]
                } else {
                    &["message", "part", "session_status", "permission", "question", "revert_transaction"]
                };
                for key in keys {
                    if !strict_equals(&read(&state, key)?, &read(&previous, key)?) {
                        self.schedule(ctx, &budget, &directory)?;
                        break;
                    }
                }
                Ok(Value::Undefined)
            }
            Fun::Unsubscribe(store, listener) => {
                let Some(data) = self.stores.get_mut(&store) else {
                    return Ok(Value::Bool(false));
                };
                Ok(Value::Bool(match data.listeners.iter().position(|known| same_value_zero(known, &listener)) {
                    Some(at) => {
                        data.listeners.remove(at);
                        true
                    }
                    None => false,
                }))
            }
            Fun::Noop => Ok(Value::Undefined),
            Fun::DisposerRelease {
                manager,
                directory,
                disposer,
                active,
            } => {
                if !active.get() {
                    return Ok(Value::Undefined);
                }
                active.set(false);
                let disposers = read(&Value::Object(manager), "disposers")?;
                let current = map_get(&disposers, &directory, "this.disposers")?;
                if !current.is_nullish() {
                    set_delete(&current, &disposer, "current")?;
                    if set_size(&current) == 0 {
                        map_delete(&disposers, &directory, "this.disposers")?;
                    }
                }
                Ok(Value::Undefined)
            }
            Fun::RegistryUnsubscribe(manager, listener) => {
                let subscribers = read(&Value::Object(manager), "registrySubscribers")?;
                set_delete(&subscribers, &listener, "this.registrySubscribers")?;
                Ok(Value::Undefined)
            }
            Fun::Registry {
                sync,
                manager,
                listener,
                unsubscribers,
            } => {
                self.sync_subscriptions(ctx, sync, &manager, &listener, &unsubscribers)?;
                self.call(ctx, &listener, &[], "listener")?;
                Ok(Value::Undefined)
            }
            Fun::SyncUnsubscribe { registry, unsubscribers } => {
                self.call(ctx, &registry, &[], "unsubscribeRegistry")?;
                for (_, unsubscribe) in map_entries(&unsubscribers, "storeUnsubscribers")? {
                    self.call(ctx, &unsubscribe, &[], "unsubscribe")?;
                }
                map_clear(&unsubscribers);
                Ok(Value::Undefined)
            }
            Fun::Filter(sync, listener) => {
                let (state, previous) = (a(0), a(1));
                let changed = match sync {
                    Sync::SessionLists => !strict_equals(&read(&state, "session")?, &read(&previous, "session")?),
                    _ => {
                        !strict_equals(&read(&state, "session_status")?, &read(&previous, "session_status")?)
                            || (!plant::on("child-store-recovery-ignores-messages") && !strict_equals(&read(&state, "message")?, &read(&previous, "message")?))
                    }
                };
                if changed {
                    self.call(ctx, &listener, &[], "listener")?;
                }
                Ok(Value::Undefined)
            }
            Fun::Flush(budget) => {
                self.flush(ctx, &budget)?;
                Ok(Value::Undefined)
            }
        }
    }

    // ------------------------------------------------------------------ zustand

    /// `createDirectoryStore(directory)`.
    fn create_directory_store(&mut self, ctx: &mut Ctx<'_>, directory: &Value) -> Js {
        let cached = ctx.port("readDirCache", std::slice::from_ref(directory))?;
        let initial = self.initial_state.clone();
        let sessions = or(read(&cached, "sessions")?, read(&initial, "session")?);
        let state = spread(&initial);
        let set = |key: &str, value: Value| crate::js::set(&state, s(key), value);
        set("vcs", or(read(&cached, "vcs")?, read(&initial, "vcs")?));
        set("projectMeta", or(read(&cached, "projectMeta")?, read(&initial, "projectMeta")?));
        set("icon", or(read(&cached, "icon")?, read(&initial, "icon")?));
        set("session", sessions.clone());
        let length = read(&sessions, "length")?;
        set("sessionTotal", length.clone());
        set("limit", number(math_max(to_number(&length), to_number(&read(&initial, "limit")?))));
        let hook = function("useBoundStore");
        let id = hook.id();
        self.functions.insert(id, Fun::Hook);
        set("patch", self.make("patch", Fun::Patch(id)));
        set("replace", self.make("replace", Fun::Replace(id)));
        for name in STORE_API {
            let api = self.make(name, Fun::Api(id, name));
            crate::js::set(&hook, s(name), api);
        }
        let state = Value::Object(state);
        self.stores.insert(
            id,
            Store {
                state: state.clone(),
                initial: state,
                listeners: Vec::new(),
            },
        );
        let persist = self.make("", Fun::Persist(directory.clone()));
        self.subscribe(id, persist);
        Ok(Value::Object(hook))
    }

    /// zustand's `subscribe(listener)`: added once (a Set), and the function that removes it.
    fn subscribe(&mut self, store: u64, listener: Value) -> Value {
        if let Some(data) = self.stores.get_mut(&store)
            && !data.listeners.iter().any(|known| same_value_zero(known, &listener))
        {
            data.listeners.push(listener.clone());
        }
        self.make("", Fun::Unsubscribe(store, listener))
    }

    /// zustand's `setState(partial, replace)`.
    fn set_state(&mut self, ctx: &mut Ctx<'_>, store: u64, partial: Value, replace: &Value) -> Js<()> {
        let Some(current) = self.stores.get(&store).map(|data| data.state.clone()) else {
            return Ok(());
        };
        let next = match &partial {
            Value::Object(object) if object.is_function() => self.call(ctx, &partial, std::slice::from_ref(&current), "partial")?,
            _ => partial,
        };
        if same_value(&next, &current) {
            return Ok(());
        }
        let whole = if replace.is_nullish() {
            !matches!(&next, Value::Object(object) if !object.is_function())
        } else {
            truthy(replace)
        };
        let state = if whole {
            next
        } else {
            for source in [&current, &next] {
                if let Value::Object(object) = source
                    && object.borrow().props.has(&s("__proto__"))
                {
                    return Err(error("TypeError", "client-engine: Object.assign of a __proto__ member is not reproduced"));
                }
            }
            let mut props = Props::default();
            spread_into(&mut props, &current);
            spread_into(&mut props, &next);
            Value::Object(Obj::new(Kind::Object(Proto::Object), props))
        };
        let listeners = match self.stores.get_mut(&store) {
            Some(data) => {
                data.state = state;
                data.listeners.clone()
            }
            None => return Ok(()),
        };
        for listener in listeners {
            let state = self.stores.get(&store).map_or(Value::Undefined, |data| data.state.clone());
            self.call(ctx, &listener, &[state, current.clone()], "listener")?;
        }
        Ok(())
    }

    fn api(&mut self, ctx: &mut Ctx<'_>, store: u64, name: &str, args: &[Value]) -> Js {
        match name {
            "getState" => Ok(self.stores.get(&store).map_or(Value::Undefined, |data| data.state.clone())),
            "getInitialState" => Ok(self.stores.get(&store).map_or(Value::Undefined, |data| data.initial.clone())),
            "subscribe" => Ok(self.subscribe(store, arg(args, 0))),
            _ => {
                self.set_state(ctx, store, arg(args, 0), &arg(args, 1))?;
                Ok(Value::Undefined)
            }
        }
    }

    /// `store.getState()`.
    fn state_of(&mut self, ctx: &mut Ctx<'_>, store: &Value) -> Js {
        self.call_method(ctx, store, "getState", &[])
    }

    // ------------------------------------------------------------------ ChildStoreManager

    fn construct_manager(&mut self, ctx: &mut Ctx<'_>, args: &[Value]) -> Js {
        let options = match arg(args, 0) {
            Value::Undefined => record(&[]),
            given => given,
        };
        let manager = Obj::new(Kind::Object(Proto::Class(Some(s("ChildStoreManager")))), Props::default());
        let this = Value::Object(manager.clone());
        for (key, value) in [
            ("children", new_map()),
            ("lifecycle", new_map()),
            ("pins", new_map()),
            ("disposers", new_map()),
            ("registrySubscribers", new_set()),
            ("onBootstrap", Value::Undefined),
            ("onDispose", Value::Undefined),
            ("isBooting", Value::Undefined),
            ("isLoadingSessions", Value::Undefined),
            ("isHistoryProtected", Value::Undefined),
            ("onHistoryEvict", Value::Undefined),
            ("historyBudget", Value::Undefined),
        ] {
            write(&this, key, value);
        }
        self.managers.insert(manager.id());
        let limit = get(&options, "historyByteLimit", "options.historyByteLimit")?;
        let budget_options = record(&[
            ("maxBytes", limit),
            ("isProtected", self.make("isProtected", Fun::IsProtected(manager.clone()))),
            ("onEvict", self.make("onEvict", Fun::OnEvict(manager.clone()))),
        ]);
        let budget = self.construct_budget(ctx, budget_options)?;
        write(&this, "historyBudget", budget);
        Ok(this)
    }

    fn manager_method(&mut self, ctx: &mut Ctx<'_>, manager: &Obj, name: &str, args: &[Value]) -> Js {
        let this = Value::Object(manager.clone());
        let a = |index: usize| arg(args, index);
        match name {
            "notifyRegistrySubscribers" => {
                self.notify_registry(ctx, &this)?;
                Ok(Value::Undefined)
            }
            "configure" => {
                let callbacks = a(0);
                for key in [
                    "onBootstrap",
                    "onDispose",
                    "isBooting",
                    "isLoadingSessions",
                    "isHistoryProtected",
                    "onHistoryEvict",
                ] {
                    let value = get(&callbacks, key, "callbacks")?;
                    if !(plant::on("child-store-configure-drops-evict") && key == "onHistoryEvict") {
                        write(&this, key, value);
                    }
                }
                Ok(Value::Undefined)
            }
            "mark" => {
                self.mark(ctx, &this, &a(0))?;
                Ok(Value::Undefined)
            }
            "pin" => {
                let directory = a(0);
                if !truthy(&directory) {
                    return Ok(Value::Undefined);
                }
                let pins = read(&this, "pins")?;
                let count = or(map_get(&pins, &directory, "this.pins")?, number(0.0));
                map_set(&pins, directory.clone(), crate::js::add(&count, &number(1.0))?, "this.pins")?;
                self.mark(ctx, &this, &directory)?;
                Ok(Value::Undefined)
            }
            "unpin" => {
                let directory = a(0);
                if !truthy(&directory) {
                    return Ok(Value::Undefined);
                }
                let pins = read(&this, "pins")?;
                let next = number(to_number(&or(map_get(&pins, &directory, "this.pins")?, number(0.0))) - 1.0);
                if greater(&next, &number(0.0))? {
                    map_set(&pins, directory, next, "this.pins")?;
                    return Ok(Value::Undefined);
                }
                map_delete(&pins, &directory, "this.pins")?;
                self.run_eviction(ctx, &this, &Value::Undefined)?;
                Ok(Value::Undefined)
            }
            "pinned" => Ok(Value::Bool(self.pinned(&this, &a(0))?)),
            "ensureChild" => self.ensure_child(ctx, &this, a(0), &a(1)),
            "getChild" => map_get(&read(&this, "children")?, &a(0), "this.children"),
            "registerDisposer" => {
                let (directory, disposer) = (a(0), a(1));
                let children = read(&this, "children")?;
                if !truthy(&directory) || !map_has(&children, &directory, "this.children")? {
                    return Ok(self.make("", Fun::Noop));
                }
                let disposers = read(&this, "disposers")?;
                let registered = or(map_get(&disposers, &directory, "this.disposers")?, new_set());
                set_add(&registered, disposer.clone(), "registered")?;
                map_set(&disposers, directory.clone(), registered, "this.disposers")?;
                Ok(self.make(
                    "",
                    Fun::DisposerRelease {
                        manager: manager.clone(),
                        directory,
                        disposer,
                        active: Rc::new(Cell::new(true)),
                    },
                ))
            }
            "releaseDirectory" => {
                let notify = match a(1) {
                    Value::Undefined => true,
                    given => truthy(&given),
                };
                Ok(Value::Bool(self.release_directory(ctx, &this, &a(0), notify)?))
            }
            "disposeDirectory" => Ok(Value::Bool(self.dispose_directory(ctx, &this, &a(0))?)),
            "discardDirectory" => Ok(Value::Bool(self.release_directory(ctx, &this, &a(0), true)?)),
            "runEviction" => {
                self.run_eviction(ctx, &this, &a(0))?;
                Ok(Value::Undefined)
            }
            "hasPendingBlockingRequestsForDirectory" => Ok(Value::Bool(self.has_pending_for(ctx, &this, &a(0))?)),
            "update" => {
                let store = map_get(&read(&this, "children")?, &a(0), "this.children")?;
                if !truthy(&store) {
                    return Ok(Value::Undefined);
                }
                let current = self.state_of(ctx, &store)?;
                let patch = self.call(ctx, &a(1), &[current], "fn")?;
                self.call_method(ctx, &store, "setState", &[patch])?;
                Ok(Value::Undefined)
            }
            "getState" => {
                let store = map_get(&read(&this, "children")?, &a(0), "this.children")?;
                if store.is_nullish() {
                    return Ok(Value::Undefined);
                }
                self.state_of(ctx, &store)
            }
            "disposeAll" => {
                let children = read(&this, "children")?;
                for (directory, _) in map_entries(&children, "this.children")? {
                    self.release_directory(ctx, &this, &directory, false)?;
                }
                self.notify_registry(ctx, &this)?;
                map_clear(&read(&this, "lifecycle")?);
                map_clear(&read(&this, "pins")?);
                map_clear(&read(&this, "disposers")?);
                let budget = read(&this, "historyBudget")?;
                self.call_method(ctx, &budget, "dispose", &[])?;
                Ok(Value::Undefined)
            }
            "subscribeRegistry" => Ok(self.subscribe_registry(&this, a(0))?),
            "subscribeAll" => self.subscribe_sync(ctx, Sync::All, manager, a(0)),
            "subscribeSessionLists" => self.subscribe_sync(ctx, Sync::SessionLists, manager, a(0)),
            "subscribeProviderRecoveryInputs" => self.subscribe_sync(ctx, Sync::Recovery, manager, a(0)),
            _ => Ok(Value::Undefined),
        }
    }

    fn notify_registry(&mut self, ctx: &mut Ctx<'_>, this: &Value) -> Js<()> {
        if plant::on("child-store-registry-silent") {
            return Ok(());
        }
        for subscriber in set_values(&read(this, "registrySubscribers")?, "this.registrySubscribers")? {
            self.call(ctx, &subscriber, &[], "subscriber")?;
        }
        Ok(())
    }

    fn mark(&mut self, ctx: &mut Ctx<'_>, this: &Value, directory: &Value) -> Js<()> {
        if !truthy(directory) {
            return Ok(());
        }
        let lifecycle = read(this, "lifecycle")?;
        let now = ctx.date_now()?;
        map_set(&lifecycle, directory.clone(), record(&[("lastAccessAt", now)]), "this.lifecycle")?;
        self.run_eviction(ctx, this, directory)
    }

    fn pinned(&self, this: &Value, directory: &Value) -> Js<bool> {
        let count = or(map_get(&read(this, "pins")?, directory, "this.pins")?, number(0.0));
        greater(&count, &number(0.0))
    }

    fn ensure_child(&mut self, ctx: &mut Ctx<'_>, this: &Value, directory: Value, options: &Value) -> Js {
        if !truthy(&directory) {
            return Err(error("Error", "No directory provided to ensureChild"));
        }
        let children = read(this, "children")?;
        let mut store = map_get(&children, &directory, "this.children")?;
        if !truthy(&store) {
            store = self.create_directory_store(ctx, &directory)?;
            map_set(&children, directory.clone(), store.clone(), "this.children")?;
            let budget = read(this, "historyBudget")?;
            self.call_method(ctx, &budget, "track", &[directory.clone(), store.clone()])?;
            self.notify_registry(ctx, this)?;
        }
        if !plant::on("child-store-ensure-unmarked") {
            self.mark(ctx, this, &directory)?;
        }
        let bootstrap = if options.is_nullish() {
            Value::Undefined
        } else {
            read(options, "bootstrap")?
        };
        let should = or(bootstrap, Value::Bool(true));
        let state = self.state_of(ctx, &store)?;
        let status = read(&state, "status")?;
        let failed = strict_equals(&status, &text("partial"))
            && !plant::on("child-store-failed-retried")
            && (truthy(&read(&state, "bootstrapError")?) || strict_equals(&read(&state, "sessionListStatus")?, &text("error")));
        if truthy(&should) && !strict_equals(&status, &text("complete")) && !failed {
            let callback = read(this, "onBootstrap")?;
            self.call_optional(ctx, &callback, std::slice::from_ref(&directory), "this.onBootstrap")?;
        }
        Ok(store)
    }

    fn release_directory(&mut self, ctx: &mut Ctx<'_>, this: &Value, directory: &Value, notify: bool) -> Js<bool> {
        let children = read(this, "children")?;
        let store = map_get(&children, directory, "this.children")?;
        if !truthy(&store) {
            return Ok(false);
        }
        let snapshot = self.state_of(ctx, &store)?;
        let disposers_map = read(this, "disposers")?;
        let registered = or(map_get(&disposers_map, directory, "this.disposers")?, Value::Object(Obj::array(Vec::new())));
        let disposers = iterate(&registered, "this.disposers.get(directory)")?;
        map_delete(&disposers_map, directory, "this.disposers")?;
        map_delete(&children, directory, "this.children")?;
        let budget = read(this, "historyBudget")?;
        self.call_method(ctx, &budget, "removeDirectory", std::slice::from_ref(directory))?;
        map_delete(&read(this, "lifecycle")?, directory, "this.lifecycle")?;
        map_delete(&read(this, "pins")?, directory, "this.pins")?;
        // A disposer or the ownership callback that throws is logged (console.error) and the release goes on.
        let callback = read(this, "onDispose")?;
        if plant::on("child-store-dispose-before-disposers") {
            let _ = self.call_optional(ctx, &callback, &[directory.clone(), snapshot.clone()], "this.onDispose");
        }
        for dispose in disposers {
            if !plant::on("child-store-disposers-skipped") {
                let _ = self.call(ctx, &dispose, &[], "dispose");
            }
        }
        if !plant::on("child-store-dispose-before-disposers") {
            let _ = self.call_optional(ctx, &callback, &[directory.clone(), snapshot], "this.onDispose");
        }
        if notify {
            self.notify_registry(ctx, this)?;
        }
        Ok(true)
    }

    fn dispose_directory(&mut self, ctx: &mut Ctx<'_>, this: &Value, directory: &Value) -> Js<bool> {
        // The check's input is built in full (both callbacks asked) before any of it is checked.
        let has_store = map_has(&read(this, "children")?, directory, "this.children")?;
        let pinned = self.pinned(this, directory)?;
        let booting = read(this, "isBooting")?;
        let booting = or(
            self.call_optional(ctx, &booting, std::slice::from_ref(directory), "this.isBooting")?,
            Value::Bool(false),
        );
        let loading = read(this, "isLoadingSessions")?;
        let loading = or(
            self.call_optional(ctx, &loading, std::slice::from_ref(directory), "this.isLoadingSessions")?,
            Value::Bool(false),
        );
        let blocking = self.has_pending_for(ctx, this, directory)?;
        let can =
            truthy(directory) && has_store && (!pinned || plant::on("child-store-pinned-disposed")) && !truthy(&booting) && !truthy(&loading) && !blocking;
        if !can {
            return Ok(false);
        }
        self.release_directory(ctx, this, directory, true)
    }

    fn run_eviction(&mut self, ctx: &mut Ctx<'_>, this: &Value, skip: &Value) -> Js<()> {
        let children = read(this, "children")?;
        let stores: Vec<Value> = map_entries(&children, "this.children")?.into_iter().map(|(key, _)| key).collect();
        if stores.is_empty() {
            return Ok(());
        }
        let lifecycle = read(this, "lifecycle")?;
        let mut pins = Vec::new();
        for directory in &stores {
            if self.pinned(this, directory)? {
                pins.push(directory.clone());
            }
        }
        let now = to_number(&ctx.date_now()?);
        // pickDirectoriesToEvict
        let overflow = math_max(0.0, stores.len() as f64 - MAX_DIR_STORES);
        let mut pending_overflow = overflow;
        let mut sorted = Vec::new();
        for directory in &stores {
            if pins.iter().any(|pinned| same_value_zero(pinned, directory)) {
                continue;
            }
            sorted.push(directory.clone());
        }
        let mut kept = Vec::new();
        for directory in sorted {
            if !self.has_pending_for(ctx, this, &directory)? {
                kept.push(directory);
            }
        }
        let last_access = |directory: &Value| -> Js<Value> {
            let entry = map_get(&lifecycle, directory, "input.state")?;
            let last = if entry.is_nullish() {
                Value::Undefined
            } else {
                read(&entry, "lastAccessAt")?
            };
            Ok(or(last, number(0.0)))
        };
        sort_by(&mut kept, &mut |a: &Value, b: &Value| {
            Ok(to_number(&last_access(a)?) - to_number(&last_access(b)?))
        })?;
        let mut list = Vec::new();
        for directory in kept {
            let last = to_number(&last_access(&directory)?);
            let idle = now - last >= DIR_IDLE_TTL_MS;
            if !idle && pending_overflow <= 0.0 {
                continue;
            }
            list.push(directory);
            if pending_overflow > 0.0 {
                pending_overflow -= 1.0;
            }
        }
        for directory in list {
            if strict_equals(&directory, skip) {
                continue;
            }
            self.dispose_directory(ctx, this, &directory)?;
        }
        Ok(())
    }

    fn has_pending_for(&mut self, ctx: &mut Ctx<'_>, this: &Value, directory: &Value) -> Js<bool> {
        let store = map_get(&read(this, "children")?, directory, "this.children")?;
        let state = if store.is_nullish() { Value::Undefined } else { self.state_of(ctx, &store)? };
        has_pending_blocking_requests(&state)
    }

    fn subscribe_registry(&mut self, this: &Value, listener: Value) -> Js {
        let Value::Object(manager) = this else { return Ok(Value::Undefined) };
        set_add(&read(this, "registrySubscribers")?, listener.clone(), "this.registrySubscribers")?;
        Ok(self.make("", Fun::RegistryUnsubscribe(manager.clone(), listener)))
    }

    fn subscribe_sync(&mut self, ctx: &mut Ctx<'_>, sync: Sync, manager: &Obj, listener: Value) -> Js {
        let unsubscribers = new_map();
        self.sync_subscriptions(ctx, sync, manager, &listener, &unsubscribers)?;
        let registry = self.make(
            "",
            Fun::Registry {
                sync,
                manager: manager.clone(),
                listener,
                unsubscribers: unsubscribers.clone(),
            },
        );
        let unsubscribe = self.subscribe_registry(&Value::Object(manager.clone()), registry)?;
        Ok(self.make(
            "",
            Fun::SyncUnsubscribe {
                registry: unsubscribe,
                unsubscribers,
            },
        ))
    }

    /// `syncStoreSubscriptions()`: drop the subscriptions of stores that went away, subscribe the new ones.
    fn sync_subscriptions(&mut self, ctx: &mut Ctx<'_>, sync: Sync, manager: &Obj, listener: &Value, unsubscribers: &Value) -> Js<()> {
        let this = Value::Object(manager.clone());
        let children = read(&this, "children")?;
        let active: Vec<Value> = map_entries(&children, "this.children")?.into_iter().map(|(key, _)| key).collect();
        for (directory, unsubscribe) in map_entries(unsubscribers, "storeUnsubscribers")? {
            if active.iter().any(|known| same_value_zero(known, &directory)) {
                continue;
            }
            self.call(ctx, &unsubscribe, &[], "unsubscribe")?;
            map_delete(unsubscribers, &directory, "storeUnsubscribers")?;
        }
        for (directory, store) in map_entries(&children, "this.children")? {
            if map_has(unsubscribers, &directory, "storeUnsubscribers")? {
                continue;
            }
            let subscribed = match sync {
                Sync::All => listener.clone(),
                other => self.make("", Fun::Filter(other, listener.clone())),
            };
            let unsubscribe = self.call_method(ctx, &store, "subscribe", &[subscribed])?;
            map_set(unsubscribers, directory, unsubscribe, "storeUnsubscribers")?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------ HistoryCacheBudget

    fn construct_budget(&mut self, _ctx: &mut Ctx<'_>, options: Value) -> Js {
        let budget = Obj::new(Kind::Object(Proto::Class(Some(s("HistoryCacheBudget")))), Props::default());
        let this = Value::Object(budget.clone());
        let weak = Value::Object(Obj::new(Kind::Leaf(Rc::new(WeakLeaf("WeakMap"))), Props::default()));
        for (key, value) in [
            ("options", options.clone()),
            ("stores", new_map()),
            ("unsubscribers", new_map()),
            ("entries", new_map()),
            ("dirty", new_set()),
            ("sizes", weak),
            ("timer", Value::Undefined),
            ("clock", number(0.0)),
            ("totalBytes", number(0.0)),
            ("sweeping", Value::Bool(false)),
            ("maxBytes", Value::Undefined),
        ] {
            write(&this, key, value);
        }
        self.budgets.insert(budget.id());
        self.sizes.insert(budget.id(), HashMap::new());
        let max = or(read(&options, "maxBytes")?, number(HISTORY_CACHE_BYTE_LIMIT));
        write(&this, "maxBytes", max.clone());
        let safe = matches!(max, Value::Number(value) if value.is_finite() && value.trunc() == value && value.abs() <= 9_007_199_254_740_991.0);
        if !safe || less_than(&max, &number(0.0))? {
            return Err(error("Error", "Invalid history byte limit"));
        }
        Ok(this)
    }

    fn budget_method(&mut self, ctx: &mut Ctx<'_>, budget: &Obj, name: &str, args: &[Value]) -> Js {
        let this = Value::Object(budget.clone());
        let a = |index: usize| arg(args, index);
        match name {
            "size" => Ok(number(self.size(budget, &a(0))?)),
            "schedule" => {
                self.schedule(ctx, budget, &a(0))?;
                Ok(Value::Undefined)
            }
            "track" => {
                let (directory, store) = (a(0), a(1));
                self.remove_directory(ctx, budget, &directory)?;
                map_set(&read(&this, "stores")?, directory.clone(), store.clone(), "this.stores")?;
                let listener = self.make("", Fun::BudgetListener(budget.clone(), directory.clone()));
                let unsubscribe = self.call_method(ctx, &store, "subscribe", &[listener])?;
                map_set(&read(&this, "unsubscribers")?, directory.clone(), unsubscribe, "this.unsubscribers")?;
                self.schedule(ctx, budget, &directory)?;
                Ok(Value::Undefined)
            }
            "touch" => {
                let (directory, session) = (a(0), a(1));
                if !map_has(&read(&this, "stores")?, &directory, "this.stores")? {
                    return Ok(Value::Undefined);
                }
                let all = read(&this, "entries")?;
                let entries = or(map_get(&all, &directory, "this.entries")?, new_map());
                let entry = or(
                    map_get(&entries, &session, "entries")?,
                    record(&[
                        ("directory", directory.clone()),
                        ("sessionID", session.clone()),
                        ("bytes", number(0.0)),
                        ("accessed", number(0.0)),
                    ]),
                );
                let clock = self.tick(&this);
                if !plant::on("child-store-touch-not-dated") {
                    write(&entry, "accessed", clock);
                }
                map_set(&entries, session, entry, "entries")?;
                map_set(&all, directory.clone(), entries, "this.entries")?;
                self.schedule(ctx, budget, &directory)?;
                Ok(Value::Undefined)
            }
            "account" => {
                self.account(ctx, budget, &a(0))?;
                Ok(Value::Undefined)
            }
            "flush" => {
                self.flush(ctx, budget)?;
                Ok(Value::Undefined)
            }
            "snapshot" => {
                let total = read(&this, "totalBytes")?;
                let max = read(&this, "maxBytes")?;
                let over = math_max(0.0, to_number(&total) - to_number(&max));
                Ok(record(&[("estimatedBytes", total), ("maxBytes", max), ("overBudgetBytes", number(over))]))
            }
            "removeDirectory" => {
                self.remove_directory(ctx, budget, &a(0))?;
                Ok(Value::Undefined)
            }
            "dispose" => {
                for (directory, _) in map_entries(&read(&this, "stores")?, "this.stores")? {
                    self.remove_directory(ctx, budget, &directory)?;
                }
                let weak = Value::Object(Obj::new(Kind::Leaf(Rc::new(WeakLeaf("WeakMap"))), Props::default()));
                write(&this, "sizes", weak);
                self.sizes.insert(budget.id(), HashMap::new());
                Ok(Value::Undefined)
            }
            _ => Ok(Value::Undefined),
        }
    }

    /// `++this.clock`.
    fn tick(&self, this: &Value) -> Value {
        let next = number(to_number(&get_opt(this, "clock")) + 1.0);
        write(this, "clock", next.clone());
        next
    }

    /// `size(value)`: the estimated retained bytes, memoized by object identity (a provisional 0 bounds cycles).
    fn size(&mut self, budget: &Obj, value: &Value) -> Js<f64> {
        match value {
            Value::String(text) if plant::on("child-store-string-bytes-halved") => Ok(16.0 + text.len() as f64),
            Value::String(text) => Ok(16.0 + text.len() as f64 * 2.0),
            Value::Object(object) if !object.is_function() => {
                let memo = self.sizes.entry(budget.id()).or_default();
                if let Some(cached) = memo.get(&object.id()) {
                    return Ok(*cached);
                }
                memo.insert(object.id(), 0.0);
                let mut bytes = 32.0;
                for (key, child) in own_entries(object) {
                    let key_bytes = if plant::on("child-store-key-bytes-dropped") {
                        0.0
                    } else {
                        key.len() as f64 * 2.0
                    };
                    bytes += 16.0 + key_bytes + self.size(budget, &child)?;
                }
                self.sizes.entry(budget.id()).or_default().insert(object.id(), bytes);
                Ok(bytes)
            }
            _ => Ok(8.0),
        }
    }

    fn schedule(&mut self, ctx: &mut Ctx<'_>, budget: &Obj, directory: &Value) -> Js<()> {
        let this = Value::Object(budget.clone());
        set_add(&read(&this, "dirty")?, directory.clone(), "this.dirty")?;
        if truthy(&read(&this, "sweeping")?) || (truthy(&read(&this, "timer")?) && !plant::on("child-store-timer-extra")) {
            return Ok(());
        }
        self.start_timer(ctx, budget)
    }

    /// `this.timer = setTimeout(() => this.flush(), ACCOUNTING_DELAY_MS)`.
    fn start_timer(&mut self, ctx: &mut Ctx<'_>, budget: &Obj) -> Js<()> {
        let callback = self.make("", Fun::Flush(budget.clone()));
        let delay = if plant::on("child-store-timer-late") {
            ACCOUNTING_DELAY_MS + 1.0
        } else if plant::on("child-store-timer-early") {
            ACCOUNTING_DELAY_MS - 1.0
        } else {
            ACCOUNTING_DELAY_MS
        };
        let handle = ctx.set_timer(&callback, &[], &number(delay), false)?;
        write(&Value::Object(budget.clone()), "timer", handle);
        Ok(())
    }

    fn account(&mut self, ctx: &mut Ctx<'_>, budget: &Obj, directory: &Value) -> Js<()> {
        let this = Value::Object(budget.clone());
        let store = map_get(&read(&this, "stores")?, directory, "this.stores")?;
        let state = if store.is_nullish() { Value::Undefined } else { self.state_of(ctx, &store)? };
        if !truthy(&state) {
            return Ok(());
        }
        let all = read(&this, "entries")?;
        let previous = or(map_get(&all, directory, "this.entries")?, new_map());
        let bytes = new_map();
        let owners = new_map();
        for (session, messages) in entries(&read(&state, "message")?, "state.message")? {
            if !truthy(&messages) {
                continue;
            }
            let size = self.size(budget, &messages)? + session.len() as f64 * 2.0;
            map_set(&bytes, Value::String(session.clone()), number(size), "bytes")?;
            for message in iterate(&messages, "messages")? {
                map_set(&owners, read(&message, "id")?, Value::String(session.clone()), "owners")?;
            }
        }
        for (message, parts) in entries(&read(&state, "part")?, "state.part")? {
            let first = if parts.is_nullish() { Value::Undefined } else { read(&parts, "0")? };
            let owner = if first.is_nullish() { Value::Undefined } else { read(&first, "sessionID")? };
            let session = or(owner, map_get(&owners, &Value::String(message.clone()), "owners")?);
            if !truthy(&parts) || !truthy(&session) {
                continue;
            }
            let known = to_number(&or(map_get(&bytes, &session, "bytes")?, number(0.0)));
            let size = known + self.size(budget, &parts)? + message.len() as f64 * 2.0;
            map_set(&bytes, session, number(size), "bytes")?;
        }
        let mut total = to_number(&read(&this, "totalBytes")?);
        for (_, entry) in map_entries(&previous, "previous")? {
            total -= to_number(&read(&entry, "bytes")?);
        }
        let next = new_map();
        for (session, size) in map_entries(&bytes, "bytes")? {
            let known = map_get(&previous, &session, "previous")?;
            let accessed = if known.is_nullish() { Value::Undefined } else { read(&known, "accessed")? };
            let accessed = if accessed.is_nullish() || plant::on("child-store-access-forgotten") {
                write(&this, "totalBytes", number(total));
                self.tick(&this)
            } else {
                accessed
            };
            let entry = record(&[
                ("directory", directory.clone()),
                ("sessionID", session.clone()),
                ("bytes", size.clone()),
                ("accessed", accessed),
            ]);
            map_set(&next, session, entry, "next")?;
            total += to_number(&size);
        }
        write(&this, "totalBytes", number(total));
        map_set(&all, directory.clone(), next, "this.entries")?;
        Ok(())
    }

    fn flush(&mut self, ctx: &mut Ctx<'_>, budget: &Obj) -> Js<()> {
        let this = Value::Object(budget.clone());
        let timer = read(&this, "timer")?;
        if truthy(&timer) && !plant::on("child-store-flush-keeps-timer") {
            ctx.clear_timer(&timer)?;
        }
        write(&this, "timer", Value::Undefined);
        if truthy(&read(&this, "sweeping")?) {
            return Ok(());
        }
        write(&this, "sweeping", Value::Bool(true));
        let result = self.sweep(ctx, budget);
        write(&this, "sweeping", Value::Bool(false));
        if set_size(&read(&this, "dirty")?) > 0 && !truthy(&read(&this, "timer")?) {
            self.start_timer(ctx, budget)?;
        }
        result
    }

    /// The `try` block of `flush`.
    fn sweep(&mut self, ctx: &mut Ctx<'_>, budget: &Obj) -> Js<()> {
        let this = Value::Object(budget.clone());
        let dirty = read(&this, "dirty")?;
        for directory in set_values(&dirty, "this.dirty")? {
            self.account(ctx, budget, &directory)?;
        }
        set_clear(&dirty);
        let over = |this: &Value| -> Js<bool> {
            let (total, max) = (read(this, "totalBytes")?, read(this, "maxBytes")?);
            // `totalBytes <= maxBytes` is false for NaN too: over the budget is its negation.
            Ok(to_number(&total)
                .partial_cmp(&to_number(&max))
                .is_none_or(|order| order == std::cmp::Ordering::Greater))
        };
        if !over(&this)? {
            return Ok(());
        }
        let all = read(&this, "entries")?;
        let mut candidates = Vec::new();
        for (_, entries) in map_entries(&all, "this.entries")? {
            for (_, entry) in map_entries(&entries, "entries")? {
                candidates.push(entry);
            }
        }
        if !plant::on("child-store-evicts-newest") {
            sort_by(&mut candidates, &mut |a: &Value, b: &Value| {
                Ok(to_number(&read(a, "accessed")?) - to_number(&read(b, "accessed")?))
            })?;
        } else {
            sort_by(&mut candidates, &mut |a: &Value, b: &Value| {
                Ok(to_number(&read(b, "accessed")?) - to_number(&read(a, "accessed")?))
            })?;
        }
        let stores = read(&this, "stores")?;
        let options = read(&this, "options")?;
        let mut protected: Vec<(Value, Value)> = Vec::new();
        let mut evictions: Vec<(Value, Vec<Value>)> = Vec::new();
        for entry in candidates {
            if !over(&this)? {
                break;
            }
            let directory = read(&entry, "directory")?;
            let session = read(&entry, "sessionID")?;
            let store = map_get(&stores, &directory, "this.stores")?;
            if !truthy(&store) {
                continue;
            }
            let state = self.state_of(ctx, &store)?;
            let sessions = match protected.iter().find(|(known, _)| same_value_zero(known, &directory)) {
                Some((_, sessions)) => sessions.clone(),
                None => {
                    let sessions = protected_session_ids(&state)?;
                    protected.push((directory.clone(), sessions.clone()));
                    sessions
                }
            };
            if set_has(&sessions, &session, "protectedSessions")? && !plant::on("child-store-protection-ignored") {
                continue;
            }
            let transactions = read(&state, "revert_transaction")?;
            let transaction = get_value_key_opt(&transactions, &session)?;
            let status = if transaction.is_nullish() {
                Value::Undefined
            } else {
                read(&transaction, "status")?
            };
            if strict_equals(&status, &text("pending")) {
                continue;
            }
            let check = read(&options, "isProtected")?;
            if truthy(&self.call_optional(ctx, &check, &[directory.clone(), session.clone()], "this.options.isProtected")?) {
                continue;
            }
            match evictions.iter_mut().find(|(known, _)| same_value_zero(known, &directory)) {
                Some((_, stale)) => stale.push(session.clone()),
                None => evictions.push((directory.clone(), vec![session.clone()])),
            }
            let entries = map_get(&all, &directory, "this.entries")?;
            if !entries.is_nullish() {
                map_delete(&entries, &session, "this.entries.get(entry.directory)")?;
            }
            let total = to_number(&read(&this, "totalBytes")?) - to_number(&read(&entry, "bytes")?);
            write(&this, "totalBytes", number(total));
        }
        for (directory, sessions) in evictions {
            let store = map_get(&stores, &directory, "this.stores")?;
            if !truthy(&store) {
                continue;
            }
            let evict = read(&options, "onEvict")?;
            for session in &sessions {
                self.call_optional(ctx, &evict, &[directory.clone(), session.clone()], "this.options.onEvict")?;
            }
            let state = self.state_of(ctx, &store)?;
            let mut members = Vec::new();
            for key in [
                "message",
                "part",
                "todo",
                "session_diff",
                "session_status",
                "permission",
                "question",
                "revert_transaction",
            ] {
                members.push((key, Value::Object(spread(&read(&state, key)?))));
            }
            let patch = record(&members);
            drop_session_caches(&patch, &sessions)?;
            let transactions = read(&patch, "revert_transaction")?;
            for session in &sessions {
                if let Value::Object(object) = &transactions {
                    crate::js::delete(object, &crate::js::to_property_key(session)?);
                }
            }
            if !plant::on("child-store-eviction-unapplied") {
                self.call_method(ctx, &store, "setState", &[patch])?;
            }
        }
        Ok(())
    }

    fn remove_directory(&mut self, ctx: &mut Ctx<'_>, budget: &Obj, directory: &Value) -> Js<()> {
        let this = Value::Object(budget.clone());
        let unsubscribers = read(&this, "unsubscribers")?;
        let unsubscribe = map_get(&unsubscribers, directory, "this.unsubscribers")?;
        self.call_optional(ctx, &unsubscribe, &[], "this.unsubscribers.get(directory)")?;
        map_delete(&unsubscribers, directory, "this.unsubscribers")?;
        map_delete(&read(&this, "stores")?, directory, "this.stores")?;
        let all = read(&this, "entries")?;
        let entries = map_get(&all, directory, "this.entries")?;
        if !entries.is_nullish() {
            let mut total = to_number(&read(&this, "totalBytes")?);
            for (_, entry) in map_entries(&entries, "this.entries.get(directory)")? {
                total -= to_number(&read(&entry, "bytes")?);
            }
            write(&this, "totalBytes", number(total));
        }
        map_delete(&all, directory, "this.entries")?;
        let dirty = read(&this, "dirty")?;
        set_delete(&dirty, directory, "this.dirty")?;
        let timer = read(&this, "timer")?;
        if set_size(&dirty) == 0 && truthy(&timer) && !plant::on("child-store-removal-keeps-timer") {
            ctx.clear_timer(&timer)?;
            write(&this, "timer", Value::Undefined);
        }
        Ok(())
    }
}

/// `hasPendingBlockingRequests(state)` (`eviction.ts`).
pub(crate) fn has_pending_blocking_requests(state: &Value) -> Js<bool> {
    if !truthy(state) {
        return Ok(false);
    }
    for key in ["question", "permission"] {
        let lists = or(read(state, key)?, record(&[]));
        for (_, list) in entries(&lists, key)? {
            if truthy(&list) && greater(&read(&list, "length")?, &number(0.0))? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// `getProtectedSessionCacheIds(state)` (`session-cache.ts`).
pub(crate) fn protected_session_ids(state: &Value) -> Js<Value> {
    let ids = new_set();
    for (session, status) in entries(&or(read(state, "session_status")?, record(&[])), "store.session_status")? {
        if truthy(&status) && !strict_equals(&read(&status, "type")?, &text("idle")) {
            set_add(&ids, Value::String(session), "protectedIds")?;
        }
    }
    for key in ["permission", "question"] {
        for (session, list) in entries(&or(read(state, key)?, record(&[])), key)? {
            let length = if list.is_nullish() { Value::Undefined } else { read(&list, "length")? };
            if greater(&or(length, number(0.0)), &number(0.0))? {
                set_add(&ids, Value::String(session), "protectedIds")?;
            }
        }
    }
    for (session, messages) in entries(&or(read(state, "message")?, record(&[])), "store.message")? {
        let last = if messages.is_nullish() {
            Value::Undefined
        } else {
            let length = to_number(&read(&messages, "length")?);
            get_value_key_opt(&messages, &number(length - 1.0))?
        };
        let role = if last.is_nullish() { Value::Undefined } else { read(&last, "role")? };
        if !strict_equals(&role, &text("assistant")) {
            continue;
        }
        let time = read(&last, "time")?;
        let completed = if time.is_nullish() { Value::Undefined } else { read(&time, "completed")? };
        if !matches!(completed, Value::Number(_)) {
            set_add(&ids, Value::String(session), "protectedIds")?;
        }
    }
    Ok(ids)
}

/// `dropSessionCaches(store, sessionIDs)` (`session-cache.ts`): the patch's records lose the stale sessions' entries.
pub(crate) fn drop_session_caches(store: &Value, sessions: &[Value]) -> Js<()> {
    let stale = new_set();
    for session in sessions {
        if truthy(session) {
            set_add(&stale, session.clone(), "stale")?;
        }
    }
    if set_size(&stale) == 0 {
        return Ok(());
    }
    let stale_sessions = set_values(&stale, "stale")?;
    let messages = read(store, "message")?;
    let stale_messages = new_set();
    for session in &stale_sessions {
        let list = if messages.is_nullish() {
            Value::Undefined
        } else {
            get_value_key_opt(&messages, session)?
        };
        for message in iterate(&or(list, Value::Object(Obj::array(Vec::new()))), "store.message?.[sessionID] ?? []")? {
            let id = if message.is_nullish() { Value::Undefined } else { read(&message, "id")? };
            if truthy(&id) {
                set_add(&stale_messages, id, "staleMessageIds")?;
            }
        }
    }
    let parts = read(store, "part")?;
    let keys = match &or(parts.clone(), record(&[])) {
        Value::Object(object) => crate::js::own_keys(object),
        _ => Vec::new(),
    };
    for key in keys {
        let Value::Object(record) = &parts else { break };
        if set_has(&stale_messages, &Value::String(key.clone()), "staleMessageIds")? {
            crate::js::delete(record, &key);
            continue;
        }
        let list = get_opt(&parts, &String::from_utf16_lossy(&key));
        let mut owned = false;
        if !list.is_nullish() {
            let Value::Object(array) = &list else {
                return Err(error("TypeError", "client-engine: parts.some is not a function"));
            };
            if !array.is_array() {
                return Err(error("TypeError", "client-engine: parts.some is not a function"));
            }
            for (_, part) in array.present_elements_indexed() {
                let owner = if part.is_nullish() { Value::Undefined } else { read(&part, "sessionID")? };
                if set_has(&stale, &or(owner, text("")), "stale")? {
                    owned = true;
                    break;
                }
            }
        }
        if !owned {
            continue;
        }
        crate::js::delete(record, &key);
    }
    for session in &stale_sessions {
        let key = to_string(session)?;
        for member in ["message", "todo", "session_diff", "session_status", "permission", "question"] {
            match read(store, member)? {
                Value::Object(object) => crate::js::delete(&object, &key),
                Value::Undefined | Value::Null => {
                    return Err(error("TypeError", &format!("client-engine: delete of a member of {member}, which is nullish")));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

impl Instance for ChildStore {
    fn call(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        Some(match export {
            "shouldBootstrapDirectorySubscription" => Ok(should_bootstrap(&arg(args, 0), &arg(args, 1))),
            "getActiveDirectoryStoreKeys" => (|| {
                let active = arg(args, 1);
                let directories = iterate(&arg(args, 0), "Array.from(directories)")?;
                let kept: Vec<Value> = directories
                    .into_iter()
                    .filter(|directory| truthy(&should_bootstrap(directory, &active)))
                    .collect();
                Ok(Value::Object(Obj::array(kept)))
            })(),
            "getReconnectRecoveryDirectoryStoreKeys" => self.reconnect_keys(ctx, &arg(args, 0), &arg(args, 1)),
            "ChildStoreManager" => Err(error(
                "TypeError",
                "client-engine: Class constructor ChildStoreManager cannot be invoked without 'new'",
            )),
            _ => return None,
        })
    }

    fn construct(&mut self, ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        (export == "ChildStoreManager").then(|| self.construct_manager(ctx, args))
    }

    fn method(&mut self, holder: &Obj, key: &str) -> Option<Value> {
        let (list, manager) = if self.managers.contains(&holder.id()) {
            (MANAGER_METHODS, true)
        } else if self.budgets.contains(&holder.id()) {
            (BUDGET_METHODS, false)
        } else {
            return None;
        };
        let name = *list.iter().find(|name| **name == key)?;
        if let Some(made) = self.methods.get(&(holder.id(), name)) {
            return Some(Value::Object(made.clone()));
        }
        let fun = if manager {
            Fun::ManagerMethod(holder.clone(), name)
        } else {
            Fun::BudgetMethod(holder.clone(), name)
        };
        let made = self.make(name, fun);
        if let Value::Object(object) = &made {
            self.methods.insert((holder.id(), name), object.clone());
        }
        Some(made)
    }

    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js> {
        let fun = self.functions.get(&function.id())?.clone();
        Some(self.run(ctx, fun, args))
    }

    fn owns(&self, function: &Obj) -> bool {
        self.functions.contains_key(&function.id())
    }
}

impl ChildStore {
    /// `getReconnectRecoveryDirectoryStoreKeys(stores, activeDirectory)`.
    fn reconnect_keys(&mut self, ctx: &mut Ctx<'_>, stores: &Value, active: &Value) -> Js {
        let mut directories = Vec::new();
        for item in iterate(stores, "stores")? {
            let pair = iterate(&item, "[directory, store]")?;
            let directory = pair.first().cloned().unwrap_or(Value::Undefined);
            let store = pair.get(1).cloned().unwrap_or(Value::Undefined);
            if truthy(&should_bootstrap(&directory, active)) {
                directories.push(directory);
                continue;
            }
            let state = self.state_of(ctx, &store)?;
            let statuses = or(read(&state, "session_status")?, record(&[]));
            let mut busy = false;
            for (_, status) in entries(&statuses, "statuses")? {
                let kind = if status.is_nullish() { Value::Undefined } else { read(&status, "type")? };
                if strict_equals(&kind, &text("busy")) || strict_equals(&kind, &text("retry")) {
                    busy = true;
                    break;
                }
            }
            if busy {
                directories.push(directory);
            }
        }
        Ok(Value::Object(Obj::array(directories)))
    }
}

/// A fresh unit (the module loaded: its `INITIAL_STATE`).
pub fn instance() -> Box<dyn Instance> {
    Box::new(ChildStore {
        initial_state: initial_state(),
        functions: HashMap::new(),
        stores: HashMap::new(),
        managers: HashSet::new(),
        budgets: HashSet::new(),
        methods: HashMap::new(),
        sizes: HashMap::new(),
    })
}
