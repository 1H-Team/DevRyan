//! zustand's vanilla store (`zustand@5.0.15`, `esm/vanilla.mjs`, wrapped by its React `create`), as the store
//! families of `packages/ui/src/sync` use it (package C4), and the machinery every store family shares: the store's
//! state and listeners, the functions the module made (its exports, the store's API, the actions in its state, an
//! unsubscribe it handed out) known by identity, the family's state as the recorder reads it (`{store, module}`), and
//! seeding.
//!
//! The store as zustand writes it:
//!
//! ```js
//! const setState = (partial, replace) => {
//!   const nextState = typeof partial === "function" ? partial(state) : partial;
//!   if (!Object.is(nextState, state)) {
//!     const previousState = state;
//!     state = (replace != null ? replace : typeof nextState !== "object" || nextState === null) ? nextState : Object.assign({}, state, nextState);
//!     listeners.forEach((listener) => listener(state, previousState));
//!   }
//! };
//! const subscribe = (listener) => { listeners.add(listener); return () => listeners.delete(listener); };
//! ```
//!
//! The recorder's own listener is subscribed first, when the module loads (engine-ts.mjs `open`): every notification
//! is a `notify` effect of the step that made it (`Ctx::notify`) before any listener the test subscribed (a port of
//! its own, `subscriber@<n>`) is called. While a seed sets the state, the engine's listener is silent.
//!
//! A function the family's code reads from the state and calls (`get().setSessionPlanMode(...)`) is dispatched by
//! identity: one of the module's own runs as ported; any other (a function the test put in the state) is called as
//! the context calls a function, a port effect when it is one, else a refusal (`unplaced`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use crate::ctx::Ctx;
use crate::js::{Js, Kind, Obj, Props, Value, error, member, not_an_object, s, same_value_zero, spread_into, truthy, type_of};

/// The members of the store's API, as the React hook carries them (`Object.assign(useBoundStore, api)`).
pub const STORE_API: &[&str] = &["setState", "getState", "getInitialState", "subscribe"];

/// What a function the module made runs.
#[derive(Clone)]
pub enum Callable {
    /// The React hook (the store export itself): a component's call, which no step makes.
    Hook,
    /// A member of the store's API.
    Api(&'static str),
    /// An action in the store's state, by its path there (`setAttachment`, `actions.set`).
    Action(&'static str),
    /// A plain function export of the module.
    Export(&'static str),
    /// The function `subscribe` handed out (`() => listeners.delete(listener)`).
    Unsubscribe(Value),
    /// A closure an export of the module made and handed out (package C17: `trackQueuedDispatch`'s `isCurrent` and
    /// `release`), by its name and the values it closed over.
    Handed(&'static str, Vec<Value>),
}

/// A listener of the store.
#[derive(Clone)]
enum Listener {
    /// The recorder's own (the engine's `notify`).
    Engine,
    /// A function the test subscribed (a port, `subscriber@<n>`).
    Test(Value),
    /// A listener the module subscribed while it loaded, before the recorder subscribed its own (package C34: the
    /// session UI store's retention listener), which the family runs as ported.
    Module(ModuleListener),
}

/// A listener the module's own code subscribed (`Listener::Module`): called with the state and the previous state.
pub type ModuleListener = Rc<dyn Fn(&mut Ctx<'_>, &Value, &Value) -> Js<()>>;

/// One store: its state, its listeners, and every function the module made, by identity.
pub struct Core {
    /// The store export's name (`useSelectionStore`).
    pub store: &'static str,
    state: Value,
    initial: Value,
    listeners: Vec<Listener>,
    hook: Obj,
    functions: HashMap<u64, (Obj, Callable)>,
    exports: Vec<(&'static str, Obj)>,
    /// The vanilla API object handed out (`vanilla_api`), once made.
    vanilla: Option<Obj>,
}

/// A function object the module made, named as JavaScript names it.
fn function(name: &str) -> Obj {
    Obj::new(Kind::Function { name: s(name), port: None }, Props::default())
}

impl Core {
    /// A store module loading: the hook and its API, and the plain function exports (in module order).
    pub fn new(store: &'static str, exports: &[&'static str]) -> Core {
        let hook = function("useBoundStore");
        let mut core = Core {
            store,
            state: Value::Undefined,
            initial: Value::Undefined,
            listeners: vec![Listener::Engine],
            hook: hook.clone(),
            functions: HashMap::new(),
            exports: Vec::new(),
            vanilla: None,
        };
        core.functions.insert(hook.id(), (hook.clone(), Callable::Hook));
        for name in STORE_API {
            let api = function(name);
            core.functions.insert(api.id(), (api.clone(), Callable::Api(name)));
            hook.borrow_mut().props.set(s(name), Value::Object(api));
        }
        for name in exports {
            let made = function(name);
            core.functions.insert(made.id(), (made.clone(), Callable::Export(name)));
            core.exports.push((name, made));
        }
        core
    }

    /// An action of the state (`path`: where it sits, `name`: its function name), made once as the module makes it.
    pub fn action(&mut self, path: &'static str, name: &str) -> Value {
        let made = function(name);
        self.functions.insert(made.id(), (made.clone(), Callable::Action(path)));
        Value::Object(made)
    }

    /// The state the module made at load (`createState(...)`), which is also the initial state.
    pub fn init(&mut self, state: Value) {
        self.initial = state.clone();
        self.state = state;
    }

    /// A closure the module hands out (`Callable::Handed`), named as JavaScript names it, made once per call.
    pub fn hand_out(&mut self, name: &'static str, captures: Vec<Value>) -> Value {
        let made = function(name);
        self.functions.insert(made.id(), (made.clone(), Callable::Handed(name, captures)));
        Value::Object(made)
    }

    /// An arrow function the module hands out (`Callable::Handed`, package C21: a returned `() => {}`, a timer's
    /// callback), which JavaScript names `""`; `name` is what the family runs it as.
    pub fn hand_out_anonymous(&mut self, name: &'static str, captures: Vec<Value>) -> Value {
        let made = function("");
        self.functions.insert(made.id(), (made.clone(), Callable::Handed(name, captures)));
        Value::Object(made)
    }

    /// A function the module hands a port while it loads (package C21: a listener it subscribes), named by the label
    /// the recorder gives it (`<port>:<arg>#load<n>`), so a later callback input that names it calls this one; the
    /// family runs it as `Callable::Handed(name, [])`. JavaScript names such an arrow function `""`.
    pub fn hand_to_port_at_load(&mut self, label: &str, name: &'static str) -> Value {
        let made = Obj::new(
            Kind::Function {
                name: s(""),
                port: Some(s(label)),
            },
            Props::default(),
        );
        self.functions.insert(made.id(), (made.clone(), Callable::Handed(name, Vec::new())));
        Value::Object(made)
    }

    /// The function the module handed a port while it loaded under `label` (`hand_to_port_at_load`).
    pub fn load_callback(&self, label: &[u16]) -> Option<Obj> {
        self.functions.values().find_map(|(made, _)| match &made.borrow().kind {
            Kind::Function { port: Some(port), .. } if **port == *label => Some(made.clone()),
            _ => None,
        })
    }

    /// The vanilla store's API object (`createStore`'s `{ setState, getState, getInitialState, subscribe }`, package
    /// C16a), the same object every time.
    pub fn vanilla_api(&mut self) -> Value {
        if let Some(api) = &self.vanilla {
            return Value::Object(api.clone());
        }
        let mut props = Props::default();
        for name in STORE_API {
            props.set(s(name), member(&Value::Object(self.hook.clone()), &s(name)).unwrap_or(Value::Undefined));
        }
        let api = Obj::new(Kind::Object(crate::js::Proto::Object), props);
        self.vanilla = Some(api.clone());
        Value::Object(api)
    }

    /// An object export of the module (package C26: a namespace of entries, `managedOrchestrationSelectors`, whose
    /// function members the module made with `hand_out`): `export(name)` gives this object.
    pub fn export_object(&mut self, name: &'static str, object: Obj) {
        self.exports.push((name, object));
    }

    /// `getInitialState()`.
    pub fn initial(&self) -> Value {
        self.initial.clone()
    }

    /// `getState()`.
    pub fn state(&self) -> Value {
        self.state.clone()
    }

    /// What the module exports under `name`: the store (the hook) or a plain function export.
    pub fn export(&self, name: &str) -> Option<Value> {
        if name == self.store {
            return Some(Value::Object(self.hook.clone()));
        }
        self.exports
            .iter()
            .find(|(export, _)| *export == name)
            .map(|(_, made)| Value::Object(made.clone()))
    }

    /// What a function is, when the module made it.
    pub fn callable(&self, function: &Obj) -> Option<Callable> {
        self.functions.get(&function.id()).map(|(_, callable)| callable.clone())
    }

    /// Whether a listener the test subscribed is still subscribed (a seed would call it).
    pub fn test_listeners(&self) -> usize {
        self.listeners.iter().filter(|listener| matches!(listener, Listener::Test(_))).count()
    }

    /// `subscribe(listener)` by the module's own code while it loads (package C34): the listener goes before the
    /// recorder's, which subscribes once the module's body ran.
    pub fn subscribe_module(&mut self, listener: ModuleListener) {
        let at = self
            .listeners
            .iter()
            .position(|item| matches!(item, Listener::Engine))
            .unwrap_or(self.listeners.len());
        self.listeners.insert(at, Listener::Module(listener));
    }

    /// `setState(partial, replace)` with `partial` already applied (`nextState`).
    pub fn set(&mut self, ctx: &mut Ctx<'_>, next: Value, replace: &Value) -> Js<()> {
        let Some(previous) = self.commit(next, replace)? else {
            return Ok(());
        };
        let listeners = self.listeners_in_order();
        let state = self.state.clone();
        notify_each(ctx, listeners, &previous, &mut |_: &mut Ctx<'_>| Ok(state.clone()))
    }

    /// `setState`'s state change without its notification: `None` when `nextState` is the state (`Object.is`), else
    /// the previous state (package C21b: a re-entrant unit notifies with no borrow of it held, `set_detached`).
    fn commit(&mut self, next: Value, replace: &Value) -> Js<Option<Value>> {
        if same_value(&next, &self.state) && !crate::plant::on("store-set-same-notifies") {
            return Ok(None);
        }
        let previous = self.state.clone();
        let whole = if replace.is_nullish() {
            !matches!(&next, Value::Object(object) if !object.is_function())
        } else {
            truthy(replace)
        };
        self.state = if whole || crate::plant::on("store-set-replaces") {
            next
        } else {
            Value::Object(assign(&previous, &next)?)
        };
        Ok(Some(previous))
    }

    /// `setState(updater)` where the updater is the module's own (`set((s) => ...)`).
    pub fn update(&mut self, ctx: &mut Ctx<'_>, updater: impl FnOnce(&Value) -> Js) -> Js<()> {
        let next = updater(&self.state)?;
        self.set(ctx, next, &Value::Undefined)
    }

    /// The listeners a notification calls, in the order it calls them (the Set's, taken when it starts).
    fn listeners_in_order(&self) -> Vec<Listener> {
        let mut listeners = self.listeners.clone();
        if crate::plant::on("store-listeners-reversed") {
            listeners.reverse();
        }
        listeners
    }

    /// A seed's `setState(state, true)`: the state replaced, no notification (the engine's listener is silent and
    /// no listener of the test is left: the runner refuses a seed while one is).
    pub fn seed(&mut self, state: Value) {
        self.state = state;
    }

    /// `subscribe(listener)`: added once (a Set), and the function that removes it.
    fn subscribe(&mut self, listener: Value) -> Value {
        let known = self
            .listeners
            .iter()
            .any(|item| matches!(item, Listener::Test(value) if same_value_zero(value, &listener)));
        if !known {
            self.listeners.push(Listener::Test(listener.clone()));
        }
        let made = function("");
        self.functions.insert(made.id(), (made.clone(), Callable::Unsubscribe(listener)));
        Value::Object(made)
    }

    /// The handed-out `() => listeners.delete(listener)`.
    fn unsubscribe(&mut self, listener: &Value) -> bool {
        match self
            .listeners
            .iter()
            .position(|item| matches!(item, Listener::Test(value) if same_value_zero(value, listener)))
        {
            Some(at) if !crate::plant::on("store-unsubscribe-kept") => {
                self.listeners.remove(at);
                true
            }
            _ => false,
        }
    }

    /// A call of the store's API.
    pub fn api(&mut self, ctx: &mut Ctx<'_>, name: &str, args: &[Value]) -> Js {
        let first = args.first().cloned().unwrap_or(Value::Undefined);
        match name {
            "getState" => Ok(self.state.clone()),
            "getInitialState" => Ok(self.initial.clone()),
            "subscribe" => Ok(self.subscribe(first)),
            "setState" => {
                let replace = args.get(1).cloned().unwrap_or(Value::Undefined);
                // `typeof partial === "function"`: the test's updater (a port, `updater`), called with the state.
                let next = if matches!(&first, Value::Object(object) if object.is_function()) {
                    let state = self.state.clone();
                    ctx.call(&first, &[state], "partial")?
                } else {
                    first
                };
                self.set(ctx, next, &replace)?;
                Ok(Value::Undefined)
            }
            _ => Ok(Value::Undefined),
        }
    }
}

/// `listeners.forEach((listener) => listener(state, previousState))`: the engine's own first, then the test's; `state`
/// reads the store's state at each call, as the module's `state` binding is read at each.
fn notify_each(ctx: &mut Ctx<'_>, listeners: Vec<Listener>, previous: &Value, state: &mut dyn FnMut(&mut Ctx<'_>) -> Js) -> Js<()> {
    for listener in listeners {
        let state = state(ctx)?;
        match listener {
            Listener::Engine => {
                if crate::plant::on("store-notify-skipped") {
                    continue;
                }
                let shown = if crate::plant::on("store-notify-previous-is-state") {
                    state.clone()
                } else {
                    previous.clone()
                };
                ctx.notify(&state, &shown)?;
                if crate::plant::on("store-notify-doubled") {
                    ctx.notify(&state, &shown)?;
                }
            }
            Listener::Test(function) => {
                ctx.call(&function, &[state, previous.clone()], "listener")?;
            }
            Listener::Module(listener) => listener(ctx, &state, previous)?,
        }
    }
    Ok(())
}

/// `Object.is(left, right)`.
fn same_value(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => (a.is_nan() && b.is_nan()) || (a == b && a.is_sign_negative() == b.is_sign_negative()),
        _ => crate::js::strict_equals(left, right),
    }
}

/// `Object.assign({}, state, nextState)`: own enumerable members, `state`'s then `nextState`'s, each a [[Set]] on a
/// fresh plain object. A member named `__proto__` would set the prototype: not reproduced.
fn assign(state: &Value, next: &Value) -> Js<Obj> {
    let mut props = Props::default();
    for source in [state, next] {
        if let Value::Object(object) = source
            && object.borrow().props.has(&s("__proto__"))
        {
            return Err(error("TypeError", "client-engine: Object.assign of a __proto__ member is not reproduced"));
        }
        spread_into(&mut props, source);
    }
    Ok(Obj::new(Kind::Object(crate::js::Proto::Object), props))
}

/// A store family: its module's own code, beside the store `Core` holds.
pub trait StoreFamily: Sized + 'static {
    /// The store export (`""` for a family whose state is its module bindings only, `HAS_STORE` false).
    const STORE: &'static str;
    /// Whether the module has a zustand store (package C6: `abort-guard` keeps module bindings only, and its state is
    /// `{module}`).
    const HAS_STORE: bool = true;
    /// The plain function exports besides the store, in module order.
    const EXPORTS: &'static [&'static str];
    /// The module state bindings the port map names (`moduleState.bindings`), in its order.
    const BINDINGS: &'static [&'static str];
    /// The `let` bindings among them (a seed assigns these; the `const` ones are brought in place).
    const LET_BINDINGS: &'static [&'static str];

    /// The module loads: its bindings, and the store's initial state (through `core.action` and `core.init`).
    fn load(core: &mut Core) -> Self;
    /// Whether the module's load makes port calls this port reproduces (`loaded`; package C16a).
    const LOADS_THROUGH_PORTS: bool = false;
    /// A module binding (among `LET_BINDINGS`) that holds a zustand vanilla store, which the unit's `core` is (the
    /// port map's `moduleState.stores`, package C16a): its value in the state is the store's state, a seed replaces
    /// that state, and no listener of the recorder's is subscribed to it (no `notify` effect).
    const STORE_BINDING: Option<&'static str> = None;
    /// The module's load-time port calls (package C16a), answered by the recording's load calls: run once after `load`.
    fn loaded(_unit: &mut Unit<Self>, _ctx: &mut Ctx<'_>) -> Js<()> {
        Ok(())
    }
    /// The module state bindings' values, in `BINDINGS` order.
    fn bindings(&self) -> Vec<Value>;
    /// A seed assigns a `let` binding.
    fn assign(&mut self, name: &str, value: Value);
    /// An action of the state (by its path) or a plain export (by name) runs.
    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js;
    /// Whether the store sits behind zustand's persist middleware (package C17, `persist.rs`): the API's `setState`
    /// then writes the state to the storage after it sets it, and answers what that write answered (`persist`).
    const PERSISTED: bool = false;
    /// The persist middleware's write after a `setState` of the API (`savedSetState(...); return setItem()`).
    fn persist(_unit: &mut Unit<Self>, _ctx: &mut Ctx<'_>) -> Js {
        Ok(Value::Undefined)
    }
    /// A shared unit's family gets its handle once the unit loaded (`Shared`, package C19); other families ignore it.
    fn bind(&mut self, _handle: Handle<Self>) {}
    /// Whether the family's code runs re-entrantly (package C21b): a `Shared` unit then calls `run_detached` with no
    /// borrow of the unit held, and the family's code borrows it only between port calls, so a test that calls back
    /// into the module from inside a port call (an input nested in it) reaches the same unit.
    const REENTRANT: bool = false;
    /// An action, export or handed-out closure of a re-entrant family (`REENTRANT`), given the unit's handle.
    fn run_detached(_handle: &Handle<Self>, ctx: &mut Ctx<'_>, _callable: &Callable, _args: &[Value]) -> Js {
        Err(ctx.refuse("a re-entrant call of a family whose code borrows its unit across port calls".into()))
    }
}

/// A unit of a store family: the module's bindings and its store.
pub struct Unit<F: StoreFamily> {
    pub family: F,
    pub core: Core,
}

impl<F: StoreFamily> Unit<F> {
    pub fn load() -> Unit<F> {
        let mut core = Core::new(F::STORE, F::EXPORTS);
        if F::STORE_BINDING.is_some() {
            core.listeners.clear();
        }
        let family = F::load(&mut core);
        Unit { family, core }
    }

    /// Calls a function: the module's own as ported (`None` for one the module did not make).
    pub fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js> {
        let callable = self.core.callable(function)?;
        Some(match &callable {
            Callable::Hook => Err(ctx.refuse("a call of the store's React hook, which the Rust runner does not render".into())),
            Callable::Api(name) if *name == "setState" && F::PERSISTED && !crate::plant::on("persist-test-set-unwritten") => {
                self.core.api(ctx, name, args).and_then(|_| F::persist(self, ctx))
            }
            Callable::Api(name) => self.core.api(ctx, name, args),
            Callable::Unsubscribe(listener) => Ok(Value::Bool(self.core.unsubscribe(listener))),
            Callable::Action(_) | Callable::Export(_) | Callable::Handed(..) => F::run(self, ctx, &callable, args),
        })
    }

    /// `get().<key>(...args)`: the member of the current state, called (`expression`: the source's callee).
    pub fn call_state(&mut self, ctx: &mut Ctx<'_>, key: &str, args: &[Value], expression: &str) -> Js {
        let state = self.core.state();
        let callee = member(&state, &s(key)).ok_or_else(|| not_an_object(&state, expression))?;
        if let Value::Object(function) = &callee
            && let Some(result) = self.invoke(ctx, function, args)
        {
            return result;
        }
        ctx.call(&callee, args, expression)
    }
}

/// What the runner asks of a store family's unit.
pub trait StoreInstance {
    /// The store export's name.
    fn store(&self) -> &'static str;
    /// What the module exports under `name` (a function export or the store), as the namespace holds it.
    fn export(&self, name: &str) -> Option<Value>;
    /// The family's state as the recorder reads it: `{store: getState(), module: {binding: value}}`, a fresh root.
    fn state(&self) -> Value;
    /// The `let` bindings of the module state.
    fn let_bindings(&self) -> &'static [&'static str];
    /// Calls a function the module made (`None`: no function of this unit's module).
    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js>;
    /// How many listeners the test subscribed and did not remove.
    fn test_listeners(&self) -> usize;
    /// Whether the module made this function (engine code, not one the test handed in).
    fn owns(&self, function: &Obj) -> bool;
    /// The function the module handed a port while it loaded, by the recorder's label (package C21).
    fn load_callback(&self, label: &[u16]) -> Option<Obj>;
    /// Another handle on this same unit, for an input nested in one of its port calls (package C21b): `Some` only for
    /// a unit whose code holds no borrow of it across a port call (`StoreFamily::REENTRANT` on a `Shared` unit).
    fn reentry(&self) -> Option<Box<dyn StoreInstance>> {
        None
    }
    /// A seed: the `let` bindings assigned from `module` (its own members), then the store's state replaced by
    /// `store` (its functions the module's own where the live state has one: engine-ts.mjs `keepLive`), silently.
    fn seed(&mut self, store: Option<Value>, module: Option<Value>);
}

impl<F: StoreFamily> StoreInstance for Unit<F> {
    fn store(&self) -> &'static str {
        F::STORE
    }

    fn export(&self, name: &str) -> Option<Value> {
        self.core.export(name)
    }

    fn state(&self) -> Value {
        let mut members = if F::HAS_STORE { vec![(s("store"), self.core.state())] } else { Vec::new() };
        if !F::BINDINGS.is_empty() {
            let mut values = self.family.bindings();
            if let Some(at) = F::STORE_BINDING.and_then(|binding| F::BINDINGS.iter().position(|name| *name == binding))
                && at < values.len()
            {
                values[at] = self.core.state();
            }
            let module = Obj::object_from(F::BINDINGS.iter().zip(values).map(|(name, value)| (s(name), value)).collect());
            members.push((s("module"), Value::Object(module)));
        }
        Value::Object(Obj::object_from(members))
    }

    fn let_bindings(&self) -> &'static [&'static str] {
        F::LET_BINDINGS
    }

    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js> {
        Unit::invoke(self, ctx, function, args)
    }

    fn test_listeners(&self) -> usize {
        self.core.test_listeners()
    }

    fn owns(&self, function: &Obj) -> bool {
        self.core.callable(function).is_some()
    }

    fn load_callback(&self, label: &[u16]) -> Option<Obj> {
        self.core.load_callback(label)
    }

    fn seed(&mut self, store: Option<Value>, module: Option<Value>) {
        if let Some(Value::Object(module)) = module {
            for name in F::LET_BINDINGS {
                let value = module.borrow().props.get(&s(name)).cloned();
                if let Some(value) = value
                    && !crate::plant::on("store-seed-lets-unassigned")
                {
                    if F::STORE_BINDING == Some(*name) {
                        self.core.seed(value);
                    } else {
                        self.family.assign(name, value);
                    }
                }
            }
        }
        if let Some(Value::Object(made)) = store
            && !made.is_function()
        {
            keep_live(&made, &self.core.state(), 1);
            self.core.seed(Value::Object(made));
        }
    }
}

/// A unit whose promise jobs reach it after the step returned (package C19: the objective verification store's
/// `refresh` sets the store and its pending Map from a job): the unit behind a shared cell, its family handed a weak
/// handle to it once it loaded (`StoreFamily::bind`). A job takes the unit with `with_unit`; the runner never delivers
/// an input while a job runs (a member delivered inside a job comes after that job returned), so the cell is free
/// then, and a job that finds it taken halts the case.
pub struct Shared<F: StoreFamily>(Rc<RefCell<Unit<F>>>);

/// The handle a shared unit's family keeps to it (a weak one: the unit owns the family).
pub type Handle<F> = Weak<RefCell<Unit<F>>>;

impl<F: StoreFamily> Shared<F> {
    /// A fresh unit (the module loaded), its family bound to it.
    pub fn load() -> Shared<F> {
        let unit = Rc::new(RefCell::new(Unit::<F>::load()));
        let handle = Rc::downgrade(&unit);
        unit.borrow_mut().family.bind(handle);
        Shared(unit)
    }
}

impl<F: StoreFamily> Shared<F> {
    /// The module's load-time port calls (`StoreFamily::loaded`, package C21: a shared unit's module loads through its
    /// ports too).
    pub fn loaded(&mut self, ctx: &mut Ctx<'_>) -> Js<()> {
        F::loaded(&mut self.0.borrow_mut(), ctx)
    }
}

/// Runs `run` on the unit a job's handle names; a unit gone or taken halts the case.
pub fn with_unit<F: StoreFamily, T>(ctx: &mut Ctx<'_>, handle: &Handle<F>, run: impl FnOnce(&mut Unit<F>, &mut Ctx<'_>) -> Js<T>) -> Js<T> {
    let Some(unit) = handle.upgrade() else {
        return Err(ctx.refuse("a job of a unit that is gone".into()));
    };
    let Ok(mut unit) = unit.try_borrow_mut() else {
        return Err(ctx.refuse("a job of a unit that is running another call".into()));
    };
    run(&mut unit, ctx)
}

impl<F: StoreFamily> StoreInstance for Shared<F> {
    fn store(&self) -> &'static str {
        F::STORE
    }

    fn export(&self, name: &str) -> Option<Value> {
        self.0.borrow().core.export(name)
    }

    fn state(&self) -> Value {
        StoreInstance::state(&*self.0.borrow())
    }

    fn let_bindings(&self) -> &'static [&'static str] {
        F::LET_BINDINGS
    }

    fn invoke(&mut self, ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js> {
        if F::REENTRANT {
            return invoke_detached(&self.0, ctx, function, args);
        }
        let Ok(mut unit) = self.0.try_borrow_mut() else {
            return Some(Err(ctx.refuse("a call into a unit that is running another call".into())));
        };
        Unit::invoke(&mut unit, ctx, function, args)
    }

    fn test_listeners(&self) -> usize {
        self.0.borrow().core.test_listeners()
    }

    fn reentry(&self) -> Option<Box<dyn StoreInstance>> {
        F::REENTRANT.then(|| Box::new(Shared(self.0.clone())) as Box<dyn StoreInstance>)
    }

    fn owns(&self, function: &Obj) -> bool {
        self.0.borrow().core.callable(function).is_some()
    }

    fn load_callback(&self, label: &[u16]) -> Option<Obj> {
        self.0.borrow().core.load_callback(label)
    }

    fn seed(&mut self, store: Option<Value>, module: Option<Value>) {
        StoreInstance::seed(&mut *self.0.borrow_mut(), store, module);
    }
}

/// A call of a function a re-entrant unit's module made (package C21b), with no borrow of the unit held across a
/// port call: the store's API borrows it only to read or commit its state (a test's updater and listeners are called
/// with none held, `set_detached`), the family's own code gets the handle (`StoreFamily::run_detached`). `None` for a
/// function the module did not make.
fn invoke_detached<F: StoreFamily>(cell: &Rc<RefCell<Unit<F>>>, ctx: &mut Ctx<'_>, function: &Obj, args: &[Value]) -> Option<Js> {
    let callable = match cell.try_borrow() {
        Ok(unit) => unit.core.callable(function)?,
        Err(_) => return Some(Err(ctx.refuse("a call into a unit that is running another call".into()))),
    };
    let handle = Rc::downgrade(cell);
    Some(match &callable {
        Callable::Hook => Err(ctx.refuse("a call of the store's React hook, which the Rust runner does not render".into())),
        Callable::Api(_) if F::PERSISTED => Err(ctx.refuse("the persist middleware on a re-entrant unit, which no family has".into())),
        Callable::Api(name) => api_detached(ctx, &handle, name, args),
        Callable::Unsubscribe(listener) => with_unit(ctx, &handle, |unit, _| Ok(Value::Bool(unit.core.unsubscribe(listener)))),
        Callable::Action(_) | Callable::Export(_) | Callable::Handed(..) => F::run_detached(&handle, ctx, &callable, args),
    })
}

/// A call of the store's API on a re-entrant unit (`Core::api` with no borrow held while the test's updater runs).
fn api_detached<F: StoreFamily>(ctx: &mut Ctx<'_>, handle: &Handle<F>, name: &str, args: &[Value]) -> Js {
    let first = args.first().cloned().unwrap_or(Value::Undefined);
    match name {
        "setState" => {
            let replace = args.get(1).cloned().unwrap_or(Value::Undefined);
            // `typeof partial === "function"`: the test's updater (a port, `updater`), called with the state.
            let next = if matches!(&first, Value::Object(object) if object.is_function()) {
                let state = detached_state(ctx, handle)?;
                ctx.call(&first, &[state], "partial")?
            } else {
                first
            };
            set_detached(ctx, handle, next, &replace)?;
            Ok(Value::Undefined)
        }
        _ => with_unit(ctx, handle, |unit, ctx| unit.core.api(ctx, name, args)),
    }
}

/// `getState()` of a re-entrant unit.
pub fn detached_state<F: StoreFamily>(ctx: &mut Ctx<'_>, handle: &Handle<F>) -> Js {
    with_unit(ctx, handle, |unit, _| Ok(unit.core.state()))
}

/// `setState(nextState, replace)` on a re-entrant unit (package C21b): the state committed under a borrow, the
/// listeners called with none held (each call reads the state then, as zustand's loop reads its `state` binding).
pub fn set_detached<F: StoreFamily>(ctx: &mut Ctx<'_>, handle: &Handle<F>, next: Value, replace: &Value) -> Js<()> {
    let committed = with_unit(ctx, handle, |unit, _| {
        Ok(unit.core.commit(next, replace)?.map(|previous| (previous, unit.core.listeners_in_order())))
    })?;
    let Some((previous, listeners)) = committed else {
        return Ok(());
    };
    notify_each(ctx, listeners, &previous, &mut |ctx: &mut Ctx<'_>| detached_state(ctx, handle))
}

/// `set((state) => ...)` with the module's own updater on a re-entrant unit (`Core::update`; the updater makes no
/// port call).
pub fn update_detached<F: StoreFamily>(ctx: &mut Ctx<'_>, handle: &Handle<F>, updater: impl FnOnce(&Value) -> Js) -> Js<()> {
    let state = detached_state(ctx, handle)?;
    let next = updater(&state)?;
    set_detached(ctx, handle, next, &Value::Undefined)
}

/// engine-ts.mjs `keepLive`: a member that is a function where the live state has a function is the live one (the
/// store's actions, and its action groups' one level down), unless it is a function the test seeded there (the port
/// `seeded.<key>`, package C31), which stays the port.
fn keep_live(made: &Obj, live: &Value, depth: u32) {
    let Value::Object(live) = live else { return };
    for (key, value) in crate::js::own_entries(made) {
        let current = member(&Value::Object(live.clone()), &key).unwrap_or(Value::Undefined);
        match (&value, &current) {
            (Value::Object(given), _) if seeded_port(given) && !crate::plant::on("store-seeded-port-kept-live") => {}
            (Value::Object(given), Value::Object(own)) if given.is_function() && own.is_function() => {
                made.borrow_mut().props.set(key, current.clone());
            }
            (Value::Object(given), _) if depth > 0 && !given.is_function() => keep_live(given, &current, depth - 1),
            _ => {}
        }
    }
}

/// A function the test seeded into a store's state, which the recording names the port `seeded.<key>` (package C31).
pub fn seeded_port(function: &Obj) -> bool {
    matches!(&function.borrow().kind, Kind::Function { port: Some(port), .. } if port.starts_with(&s("seeded.")[..]))
}

// ---------------------------------------------------------------- Map and Set, as the stores use them

/// The Map `value` is (`expression`: the source's, for the engine's TypeError on `null` and `undefined`).
pub fn map_of(value: &Value, method: &str, expression: &str) -> Js<Obj> {
    match value {
        Value::Undefined | Value::Null => Err(not_an_object(value, expression)),
        Value::Object(object) if matches!(object.borrow().kind, Kind::Map(_)) => Ok(object.clone()),
        other => Err(error(
            "TypeError",
            &format!("client-engine: {expression}.{method} on a {} is not reproduced", type_of(other)),
        )),
    }
}

fn set_of(value: &Value, method: &str, expression: &str) -> Js<Obj> {
    match value {
        Value::Undefined | Value::Null => Err(not_an_object(value, expression)),
        Value::Object(object) if matches!(object.borrow().kind, Kind::Set(_)) => Ok(object.clone()),
        other => Err(error(
            "TypeError",
            &format!("client-engine: {expression}.{method} on a {} is not reproduced", type_of(other)),
        )),
    }
}

/// A Map key or Set member as it is stored: -0 becomes +0 (`-0 + 0` is `+0`; every other number is itself).
fn positive_zero(value: Value) -> Value {
    match value {
        Value::Number(number) => Value::Number(number + 0.0),
        other => other,
    }
}

/// `map.get(key)`.
pub fn map_get(map: &Value, key: &Value, expression: &str) -> Js {
    let map = map_of(map, "get", expression)?;
    let data = map.borrow();
    let Kind::Map(entries) = &data.kind else {
        unreachable!("map_of checked the kind")
    };
    Ok(entries
        .iter()
        .find(|(known, _)| same_value_zero(known, key))
        .map_or(Value::Undefined, |(_, value)| value.clone()))
}

/// `map?.get(key)`.
pub fn map_get_opt(map: &Value, key: &Value, expression: &str) -> Js {
    if map.is_nullish() {
        Ok(Value::Undefined)
    } else {
        map_get(map, key, expression)
    }
}

/// `map.has(key)`.
pub fn map_has(map: &Value, key: &Value, expression: &str) -> Js<bool> {
    let map = map_of(map, "has", expression)?;
    let data = map.borrow();
    let Kind::Map(entries) = &data.kind else {
        unreachable!("map_of checked the kind")
    };
    Ok(entries.iter().any(|(known, _)| same_value_zero(known, key)))
}

/// `map.set(key, value)` (an existing key keeps its place; -0 is stored as +0).
pub fn map_set(map: &Value, key: Value, value: Value, expression: &str) -> Js<()> {
    let map = map_of(map, "set", expression)?;
    let key = positive_zero(key);
    let mut data = map.borrow_mut();
    let Kind::Map(entries) = &mut data.kind else {
        unreachable!("map_of checked the kind")
    };
    match entries.iter_mut().find(|(known, _)| same_value_zero(known, &key)) {
        Some(entry) => entry.1 = value,
        None => entries.push((key, value)),
    }
    Ok(())
}

/// `map.delete(key)`.
pub fn map_delete(map: &Value, key: &Value, expression: &str) -> Js<bool> {
    let map = map_of(map, "delete", expression)?;
    let mut data = map.borrow_mut();
    let Kind::Map(entries) = &mut data.kind else {
        unreachable!("map_of checked the kind")
    };
    match entries.iter().position(|(known, _)| same_value_zero(known, key)) {
        Some(at) => {
            entries.remove(at);
            Ok(true)
        }
        None => Ok(false),
    }
}

/// `map.size`.
pub fn map_size(map: &Value, expression: &str) -> Js<usize> {
    let map = map_of(map, "size", expression)?;
    let data = map.borrow();
    let Kind::Map(entries) = &data.kind else {
        unreachable!("map_of checked the kind")
    };
    Ok(entries.len())
}

/// `[...map.entries()]`: the entries as they are now (what the stores do to a Map while iterating it, deleting the
/// entry just visited, is what a snapshot gives).
pub fn map_entries(map: &Value, expression: &str) -> Js<Vec<(Value, Value)>> {
    let map = map_of(map, "entries", expression)?;
    let data = map.borrow();
    let Kind::Map(entries) = &data.kind else {
        unreachable!("map_of checked the kind")
    };
    Ok(entries.clone())
}

/// `new Map()`.
pub fn new_map() -> Value {
    Value::Object(Obj::new(Kind::Map(Vec::new()), Props::default()))
}

/// `new Map(source)` for a Map (its entries copied), `undefined` or `null` (empty); any other source is not
/// reproduced (no store copies one).
pub fn copy_map(source: &Value, expression: &str) -> Js {
    if source.is_nullish() {
        return Ok(new_map());
    }
    let entries = match source {
        Value::Object(object) => match &object.borrow().kind {
            Kind::Map(entries) => Some(entries.clone()),
            _ => None,
        },
        _ => None,
    };
    match entries {
        Some(entries) => Ok(Value::Object(Obj::new(Kind::Map(entries), Props::default()))),
        None => Err(error(
            "TypeError",
            &format!("client-engine: new Map({expression}) of a {} is not reproduced", type_of(source)),
        )),
    }
}

/// `set.has(value)`.
pub fn set_has(set: &Value, value: &Value, expression: &str) -> Js<bool> {
    let set = set_of(set, "has", expression)?;
    let data = set.borrow();
    let Kind::Set(values) = &data.kind else {
        unreachable!("set_of checked the kind")
    };
    Ok(values.iter().any(|known| same_value_zero(known, value)))
}

/// `set.add(value)`.
pub fn set_add(set: &Value, value: Value, expression: &str) -> Js<()> {
    let set = set_of(set, "add", expression)?;
    let value = positive_zero(value);
    let mut data = set.borrow_mut();
    let Kind::Set(values) = &mut data.kind else {
        unreachable!("set_of checked the kind")
    };
    if !values.iter().any(|known| same_value_zero(known, &value)) {
        values.push(value);
    }
    Ok(())
}

/// `set.delete(value)`.
pub fn set_delete(set: &Value, value: &Value, expression: &str) -> Js<bool> {
    let set = set_of(set, "delete", expression)?;
    let mut data = set.borrow_mut();
    let Kind::Set(values) = &mut data.kind else {
        unreachable!("set_of checked the kind")
    };
    match values.iter().position(|known| same_value_zero(known, value)) {
        Some(at) => {
            values.remove(at);
            Ok(true)
        }
        None => Ok(false),
    }
}

/// `new Set()`.
pub fn new_set() -> Value {
    Value::Object(Obj::new(Kind::Set(Vec::new()), Props::default()))
}

/// `new Set(source)` for a Set (its values copied), `undefined` or `null`; any other source is not reproduced.
pub fn copy_set(source: &Value, expression: &str) -> Js {
    if source.is_nullish() {
        return Ok(new_set());
    }
    let values = match source {
        Value::Object(object) => match &object.borrow().kind {
            Kind::Set(values) => Some(values.clone()),
            _ => None,
        },
        _ => None,
    };
    match values {
        Some(values) => Ok(Value::Object(Obj::new(Kind::Set(values), Props::default()))),
        None => Err(error(
            "TypeError",
            &format!("client-engine: new Set({expression}) of a {} is not reproduced", type_of(source)),
        )),
    }
}

/// A fresh plain object of these members (an object literal).
pub fn record(members: &[(&str, Value)]) -> Value {
    Value::Object(Obj::object_from(members.iter().map(|(key, value)| (s(key), value.clone())).collect()))
}

/// `state.<key>` (a member read of the state or of what it holds; `expression` for the TypeError).
pub fn read(base: &Value, key: &str, expression: &str) -> Js {
    member(base, &s(key)).ok_or_else(|| not_an_object(base, expression))
}
