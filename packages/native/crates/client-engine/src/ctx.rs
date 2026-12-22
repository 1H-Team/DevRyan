//! What a step hands a family besides its arguments, and what the family
//! gives back besides its result (the C0i review's S6(a)): the step's time,
//! the host that answers its ports and draws from the recording, and the
//! microtask queue its continuations run in. Everything observable a family
//! makes goes through the host in the order it is made, so a delivery's
//! observables are one ordered list (protocol 5's group list); the host
//! records each one when it is made (its values taken then, as the
//! TypeScript engine takes them).
//!
//! Sans-IO: the engine never reads a clock or a random source; `now` is the
//! step's own time, and a draw is the recording's next one. A family that
//! needs none of this ignores the context.
//!
//! A module port that is an object (`syncDebug` of `sync/debug.ts`, package
//! C2) is a port object the recording names: reading one of its members is a
//! `read` effect answered by the recording (a nested port object, say), and a
//! member the step calls next is a port function `<port>.<member>`, whose
//! call is a port effect (engine-ts.mjs `portObjectStub`).

use std::collections::VecDeque;

use crate::js::{Js, Kind, Obj, Str, Value, error, get, s};

/// The members a function has of its own (engine-ts.mjs `FUNCTION_OWN`): never a port function's member port.
const FUNCTION_OWN: &[&str] = &[
    "name",
    "length",
    "prototype",
    "call",
    "apply",
    "bind",
    "toString",
    "constructor",
    "caller",
    "arguments",
];

/// The host stopped the case (an effect asked for out of order, one the
/// recording does not hold): the family's code unwinds and its result is not
/// used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Halted;

/// What answers a family's observables: the runner, from the step's env.
pub trait Host {
    /// A port call (`port`: the export the family calls): the effect is
    /// recorded (its arguments taken now) and the recording's next answer of
    /// that port is returned, as a value or as what the port threw.
    /// `jobs`: the delivery's microtask queue (package C6: a promise answer that settles at once queues its
    /// reactions there).
    fn port(&mut self, port: &str, args: &[Value], jobs: &mut Jobs) -> Result<Js, Halted>;
    /// A draw from a random source (`Math.random`, `crypto.randomUUID`, ...): the recording's next one.
    fn draw(&mut self, source: &str) -> Result<Value, Halted>;
    /// The port object a module port export is (`export`: the module's export name; the port map names the
    /// object). Taking it is no effect, as reading an imported binding is none.
    fn port_object(&mut self, export: &str) -> Result<Value, Halted>;
    /// `object[key]` on the port object the recording names `port`: the port function `<port>.<key>` when the
    /// group's next answer for this member is a call of it (no effect: the call is one), else the recording's next
    /// read of that member (a `read` effect, its value rebuilt from the recording).
    fn port_member(&mut self, port: &Str, key: &Str) -> Result<Value, Halted>;
    /// A call of a port function by the recording's name of it (`<port>.<member>`): a port effect, answered as `port`.
    fn call_port(&mut self, port: &Str, args: &[Value], jobs: &mut Jobs) -> Result<Js, Halted>;
    /// Something the runner does not deliver (a call of a function no port declares): the case halts `unplaced`.
    fn refuse(&mut self, detail: String) -> Halted;
    /// The port a function the test handed in stands for, when the port map makes it one (an injected port, package
    /// C3: the reducer's callbacks); `None` for any other function. Asking is no effect.
    fn injected(&mut self, function: &crate::js::Obj) -> Option<Str>;
    /// A clock read (`source`: `Date.now`): a `clock` effect, its value the recording's next read of that source in
    /// the group, else the step's `now` (the family is handed the step's time and never reads a clock of its own).
    fn clock(&mut self, source: &str, now: Option<f64>) -> Result<Value, Halted>;
    /// A store's notification of its listeners (package C4): a `notify` effect holding the state and the previous
    /// state, taken now (the recorder's own listener, subscribed first, sees every notification).
    fn notify(&mut self, state: &Value, previous: &Value) -> Result<(), Halted>;
    /// `setTimeout(callback, delay, ...args)` / `setInterval` (package C5): a `timer.set` effect; the timer never runs
    /// on its own (its firing is an input of the recording, which calls `callback` with `args`). Returns the handle.
    fn set_timer(&mut self, callback: &Value, args: &[Value], delay: &Value, repeat: bool) -> Result<Value, Halted>;
    /// `clearTimeout(handle)` / `clearInterval`: a `timer.clear` effect naming the case's timer, or the handle itself
    /// when it is no timer of this case.
    fn clear_timer(&mut self, handle: &Value) -> Result<(), Halted>;
    /// What the harness's own promise reactions do when they run (package C6, engine-ts.mjs): a settle input opens,
    /// an async entry's promise settles (`settled`), an immediate answer's generations ran out. A host that places
    /// none of these halts.
    fn harness(&mut self, _event: Harness, _jobs: &mut Jobs) -> Result<(), Halted> {
        Err(Halted)
    }
    /// A read of a global the recorder takes as an input (`WebSocket`, `window`, `document`, `navigator`, ...;
    /// package C8, engine-ts.mjs `readGlobal`): a `read` effect of the port `globalThis`, answered by the group's next
    /// read of that global (`undefined`, a port function, a port object), its value bound by its place in the group.
    fn global(&mut self, _name: &str) -> Result<Value, Halted> {
        Err(Halted)
    }
    /// `new <port function>(...args)` (package C8): a `new` effect of that port, answered by the group's next `new`
    /// of it (a port object, say).
    fn construct_port(&mut self, _port: &Str, _args: &[Value], _jobs: &mut Jobs) -> Result<Js, Halted> {
        Err(Halted)
    }
    /// `object[key] = value` on the port object the recording names `port` (package C8, a socket's `onmessage`): a
    /// `set` effect, the value bound by its place in the group (a function written is the engine's own, which a
    /// later callback input names).
    fn set_member(&mut self, _port: &Str, _key: &Str, _value: &Value) -> Result<(), Halted> {
        Err(Halted)
    }
    /// `object[Symbol.<symbol>]` on a port object (package C8, an async iterator's `Symbol.asyncIterator`): the port
    /// function `<port>.Symbol(Symbol.<symbol>)` when the group still holds a call of it, else `undefined` (the
    /// runtime's own symbol reads are no reads of the module's).
    fn port_symbol(&mut self, _port: &Str, _symbol: &str) -> Result<Value, Halted> {
        Err(Halted)
    }
    /// `function.key` on a port function (package C8, engine-ts.mjs `portFunctionStub`): the port function
    /// `<port>.<key>` when the group still holds a call of it (no effect); `None`: the function's own member.
    fn port_function_member(&mut self, _port: &Str, _key: &Str) -> Option<Value> {
        None
    }
    /// The own keys of the port object the recording names `port`, listed by the module (a spread `{ ...state }`;
    /// package C16c, engine-ts.mjs `portObjectStub` ownKeys): a `keys` effect, answered by the group's next `keys` of
    /// that port. A later read of a key the answer lists as holding a function is the port function `<port>.<key>`
    /// (no read), as the recorder's get gives it.
    fn port_keys(&mut self, _port: &Str) -> Result<Vec<Str>, Halted> {
        Err(Halted)
    }
    /// A module port export that is a function (a store hook whose members are ports), as the module holds it.
    fn port_function(&mut self, _export: &str) -> Result<Value, Halted> {
        Err(Halted)
    }
    /// A module port export that is data (a client id the module drew as it loaded, package C8): the value the
    /// recording's module exported (`load.portData`). Reading it is no effect, as reading an imported binding is none.
    fn port_data(&mut self, _export: &str) -> Result<Value, Halted> {
        Err(Halted)
    }
}

/// A job of the harness itself (engine-ts.mjs), queued as the TypeScript engine queues it, run by the host.
#[derive(Debug)]
pub enum Harness {
    /// The engine's first reaction to a port's promise answer ran (`opening`): the settle input that settled it
    /// opens. The number names the answer (the host's own count).
    Open(u64),
    /// An async entry's promise settled (`settled`): the step that called it, and how.
    Settled { step: u32, outcome: Result<Value, Value> },
    /// An immediate answer's generations after its call ran out (`give`): the number names the answer.
    Give(u64),
}

/// A continuation: a job the family queued (a promise reaction), run once the
/// synchronous parts of the delivery returned, in the order queued, as a
/// microtask is. What it throws is uncaught (the runner charges it to the
/// case, as `outside`).
pub type Job = Box<dyn FnOnce(&mut Ctx<'_>) -> Js<()>>;

/// The most jobs one delivery runs before it is taken as running forever (the TypeScript engine's 10,000 rounds).
pub const JOB_LIMIT: usize = 10_000;

/// A delivery's microtask queue, and what its jobs left: a halt, uncaught throws.
#[derive(Default)]
pub struct Jobs {
    queue: VecDeque<Job>,
    halted: bool,
    uncaught: Vec<Value>,
    /// Promises rejected while no reaction handled them (package C6: the host's rejection tracker), in order.
    pub(crate) rejected: Vec<Obj>,
    /// A host asked the run to stop after the job that runs now (package C13: an input to deliver inside that job).
    paused: bool,
    /// The engine whose job order the promise model takes at its engine-dependent sites (decision CD6): V8 unless the
    /// runner was told the recording's engine is JavaScriptCore (`promise::ENGINE_DEPENDENT_SITES`).
    pub engine: crate::promise::Engine,
}

/// How running a delivery's jobs ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quiet {
    /// The queue ran out.
    Quiet,
    /// The host stopped the case.
    Halted,
    /// More than `JOB_LIMIT` jobs ran.
    Endless,
    /// A host paused the run after a job (`Jobs::pause`): jobs may still be queued, and `run` goes on with them.
    Paused,
}

impl Jobs {
    /// Whether a host stopped the case.
    pub fn halted(&self) -> bool {
        self.halted
    }

    /// Runs the queued jobs, and those they queue, in order, until none is left.
    pub fn run(&mut self, now: Option<f64>, host: &mut dyn Host) -> Quiet {
        let mut ran = 0;
        while let Some(job) = self.queue.pop_front() {
            if self.halted {
                return Quiet::Halted;
            }
            if ran == JOB_LIMIT {
                return Quiet::Endless;
            }
            ran += 1;
            let mut ctx = Ctx { now, host, jobs: self };
            if let Err(thrown) = job(&mut ctx)
                && !self.halted
            {
                self.uncaught.push(thrown);
            }
            if std::mem::take(&mut self.paused) && !self.halted {
                return Quiet::Paused;
            }
        }
        if self.halted { Quiet::Halted } else { Quiet::Quiet }
    }

    /// Stops `run` once the job that runs now returned (package C13): the host delivers an input there, as the
    /// TypeScript engine delivers it inside that job, and runs the queue on. Nothing runs between the two, so the
    /// input's synchronous part comes right after the job and before every job queued behind it.
    pub fn pause(&mut self) {
        self.paused = true;
    }

    /// What the jobs threw that nothing caught, in order (taken).
    pub fn take_uncaught(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.uncaught)
    }

    /// Queues a job (a microtask), behind those queued so far.
    pub fn queue(&mut self, job: Job) {
        self.queue.push_back(job);
    }

    /// Whether a job is queued.
    pub fn idle(&self) -> bool {
        self.queue.is_empty()
    }

    /// The reasons of the promises rejected with no handler that still have none (taken): what the host reports as
    /// unhandled rejections once the queue ran out.
    pub fn take_unhandled(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.rejected)
            .into_iter()
            .filter_map(|promise| crate::promise::unhandled_reason(&promise))
            .collect()
    }
}

/// The context of one call or job.
pub struct Ctx<'a> {
    now: Option<f64>,
    host: &'a mut dyn Host,
    jobs: &'a mut Jobs,
}

impl<'a> Ctx<'a> {
    pub fn new(now: Option<f64>, host: &'a mut dyn Host, jobs: &'a mut Jobs) -> Ctx<'a> {
        Ctx { now, host, jobs }
    }

    /// `Date.now()`: the step's time (NaN when the step gave none, which no recorded step lacks).
    pub fn now(&self) -> f64 {
        self.now.unwrap_or(f64::NAN)
    }

    /// Whether the host stopped the case.
    pub fn halted(&self) -> bool {
        self.jobs.halted
    }

    /// A port call; on a halt the family's code sees `undefined` thrown and unwinds.
    pub fn port(&mut self, port: &str, args: &[Value]) -> Js {
        if self.jobs.halted {
            return Err(Value::Undefined);
        }
        match self.host.port(port, args, self.jobs) {
            Ok(answer) => answer,
            Err(Halted) => {
                self.jobs.halted = true;
                Err(Value::Undefined)
            }
        }
    }

    /// A draw; on a halt the family's code sees `undefined` thrown and unwinds.
    pub fn draw(&mut self, source: &str) -> Js {
        if self.jobs.halted {
            return Err(Value::Undefined);
        }
        match self.host.draw(source) {
            Ok(value) => Ok(value),
            Err(Halted) => {
                self.jobs.halted = true;
                Err(Value::Undefined)
            }
        }
    }

    /// What the host answers, or `undefined` thrown once it halted (the family's code unwinds).
    fn hosted<T>(&mut self, ask: impl FnOnce(&mut dyn Host) -> Result<T, Halted>) -> Js<T> {
        if self.jobs.halted {
            return Err(Value::Undefined);
        }
        match ask(&mut *self.host) {
            Ok(answer) => Ok(answer),
            Err(Halted) => {
                self.jobs.halted = true;
                Err(Value::Undefined)
            }
        }
    }

    /// A module port that is an object (`syncDebug`), as the module holds it.
    pub fn port_object(&mut self, export: &str) -> Js {
        self.hosted(|host| host.port_object(export))
    }

    /// `base.key` (`expression`: the source's member expression): on a port object the host's answer (a read effect,
    /// or a port function the step calls next); on any other value the ordinary member read, the engine's TypeError
    /// on `null` and `undefined`.
    pub fn member(&mut self, base: &Value, key: &str, expression: &str) -> Js {
        let (port, function_port) = match base {
            Value::Object(object) => match &object.borrow().kind {
                Kind::Port(name) => (Some(name.clone()), None),
                Kind::Function { port: Some(port), .. } => (None, Some(port.clone())),
                _ => (None, None),
            },
            _ => (None, None),
        };
        if let Some(name) = port {
            return self.hosted(|host| host.port_member(&name, &s(key)));
        }
        // A port function's member is a port function of its own when the group calls it next (package C8); any
        // other member is the function's own.
        if let Some(port) = function_port
            && !self.jobs.halted
            && !FUNCTION_OWN.contains(&key)
            && let Some(member) = self.host.port_function_member(&port, &s(key))
        {
            return Ok(member);
        }
        get(base, key, expression)
    }

    /// The own enumerable string keys of `base` in order (`Object.keys`, what a spread copies): on a port object the
    /// host's answer (a `keys` effect, package C16c), on any other object its own keys; anything else halts the case.
    pub fn keys(&mut self, base: &Value, expression: &str) -> Js<Vec<Str>> {
        match base {
            Value::Object(object) => {
                let port = match &object.borrow().kind {
                    Kind::Port(name) => Some(name.clone()),
                    _ => None,
                };
                match port {
                    Some(name) => self.hosted(|host| host.port_keys(&name)),
                    None => Ok(crate::js::own_keys(object)),
                }
            }
            _ => Err(self.refuse(format!("the keys of {expression}, which is no object"))),
        }
    }

    /// A global the recorder takes as an input (package C8): its `read` effect and the recording's value.
    pub fn global(&mut self, name: &str) -> Js {
        self.hosted(|host| host.global(name))
    }

    /// `typeof <global> !== "undefined"`: one read of the global.
    pub fn global_defined(&mut self, name: &str) -> Js<bool> {
        Ok(!matches!(self.global(name)?, Value::Undefined))
    }

    /// `new callee(...args)` (package C8): a port function's construction is a `new` effect; anything else this engine
    /// does not construct (a function the test handed in, code it does not have) halts the case, and what is no
    /// function is the engine's TypeError (not a constructor).
    pub fn construct(&mut self, callee: &Value, args: &[Value], expression: &str) -> Js {
        let port = match callee {
            Value::Object(object) => match &object.borrow().kind {
                Kind::Function { port, .. } => Some(port.clone()),
                Kind::Closure { .. } => Some(None),
                _ => None,
            },
            _ => None,
        };
        match port {
            Some(Some(port)) => {
                if self.jobs.halted {
                    return Err(Value::Undefined);
                }
                match self.host.construct_port(&port, args, self.jobs) {
                    Ok(answer) => answer,
                    Err(Halted) => {
                        self.jobs.halted = true;
                        Err(Value::Undefined)
                    }
                }
            }
            Some(None) => Err(self.refuse(format!(
                "new {expression} of a function no port declares, which the Rust runner does not construct"
            ))),
            None => Err(error("TypeError", &format!("client-engine: {expression} is not a constructor"))),
        }
    }

    /// `base.key = value` (`expression`: the member expression's source text; module code is strict): on a port object
    /// a `set` effect; on any other object the member written; on `null` and `undefined` the engine's TypeError; a
    /// primitive base (which strict code cannot write) halts the case.
    pub fn set_member(&mut self, base: &Value, key: &str, value: Value, expression: &str) -> Js<()> {
        match base {
            Value::Object(object) => {
                let port = match &object.borrow().kind {
                    Kind::Port(name) => Some(name.clone()),
                    _ => None,
                };
                match port {
                    Some(name) => self.hosted(|host| host.set_member(&name, &s(key), &value)),
                    None => {
                        crate::js::set(object, s(key), value);
                        Ok(())
                    }
                }
            }
            Value::Undefined | Value::Null => Err(crate::js::not_an_object(base, expression)),
            _ => Err(self.refuse(format!("{expression} written on a primitive, which no recorded case makes"))),
        }
    }

    /// `base[Symbol.<symbol>]` (package C8): on a port object the host's answer; on a plain object (no symbol member)
    /// `undefined`; on anything else (an array, a string: the platform's iterators) the case halts.
    pub fn symbol_member(&mut self, base: &Value, symbol: &str, expression: &str) -> Js {
        match base {
            Value::Object(object) => {
                let (port, plain) = {
                    let data = object.borrow();
                    match &data.kind {
                        Kind::Port(name) => (Some(name.clone()), false),
                        Kind::Object(_) => (None, true),
                        _ => (None, false),
                    }
                };
                match (port, plain) {
                    (Some(name), _) => self.hosted(|host| host.port_symbol(&name, symbol)),
                    (None, true) => Ok(Value::Undefined),
                    _ => Err(self.refuse(format!("{expression} of a platform value, which the Rust engine does not iterate"))),
                }
            }
            Value::Undefined | Value::Null => Err(crate::js::not_an_object(base, expression)),
            _ => Err(self.refuse(format!("{expression} of a primitive, which the Rust engine does not iterate"))),
        }
    }

    /// A module port export that is a function, as the module holds it.
    pub fn port_function(&mut self, export: &str) -> Js {
        self.hosted(|host| host.port_function(export))
    }

    /// A module port export that is data, as the recording's module exported it.
    pub fn port_data(&mut self, export: &str) -> Js {
        self.hosted(|host| host.port_data(export))
    }

    /// `callee(...args)` (`expression`: the callee's source text): a port function's call is a port effect; a
    /// function no port declares (one the test handed in, a platform method) is not delivered and halts the case;
    /// anything else is the engine's TypeError (not a function).
    pub fn call(&mut self, callee: &Value, args: &[Value], expression: &str) -> Js {
        // A function the engine made runs its own code (package C6).
        let code = match callee {
            Value::Object(object) => match &object.borrow().kind {
                Kind::Closure { code, .. } => Some(code.clone()),
                _ => None,
            },
            _ => None,
        };
        if let Some(code) = code {
            if self.jobs.halted {
                return Err(Value::Undefined);
            }
            return code(self, args);
        }
        let port = match callee {
            Value::Object(object) => match &object.borrow().kind {
                Kind::Function { port, .. } => Some(port.clone()),
                _ => None,
            },
            _ => None,
        };
        // A function the port map makes an injected port is that port, whatever name the codec gave it (engine-ts.mjs
        // deliverCall: the stub's port is the injected item's name).
        let port = match (port, callee) {
            (Some(own), Value::Object(object)) if !self.jobs.halted => Some(self.host.injected(object).or(own)),
            (port, _) => port,
        };
        match port {
            Some(Some(port)) => {
                if self.jobs.halted {
                    return Err(Value::Undefined);
                }
                match self.host.call_port(&port, args, self.jobs) {
                    Ok(answer) => answer,
                    Err(Halted) => {
                        self.jobs.halted = true;
                        Err(Value::Undefined)
                    }
                }
            }
            Some(None) => {
                if !self.jobs.halted {
                    self.host
                        .refuse(format!("{expression} is a function no port declares, which the Rust runner does not call"));
                    self.jobs.halted = true;
                }
                Err(Value::Undefined)
            }
            None => Err(error("TypeError", &format!("client-engine: {expression} is not a function"))),
        }
    }

    /// `Date.now()`: a clock effect; the recording's value of that read, else the step's time.
    pub fn date_now(&mut self) -> Js {
        let now = self.now;
        self.hosted(|host| host.clock("Date.now", now))
    }

    /// `performance.now()` (package C7): a clock effect of that source; the recording's value of that read, else the
    /// step's time (the recording's reads are the platform's monotonic clock, which no step hands the engine).
    pub fn performance_now(&mut self) -> Js {
        let now = self.now;
        self.hosted(|host| host.clock("performance.now", now))
    }

    /// A store notified its listeners: the `notify` effect (the recorder's own listener, always first).
    pub fn notify(&mut self, state: &Value, previous: &Value) -> Js<()> {
        self.hosted(|host| host.notify(state, previous))
    }

    /// Stops the case: something this engine does not reproduce (the runner halts it `unplaced`, inconclusive, never
    /// a pass). The family's code sees `undefined` thrown and unwinds.
    pub fn refuse(&mut self, detail: String) -> Value {
        if !self.jobs.halted {
            self.host.refuse(detail);
            self.jobs.halted = true;
        }
        Value::Undefined
    }

    /// `setTimeout(callback, delay)` (`repeat`: `setInterval`): the handle.
    pub fn set_timer(&mut self, callback: &Value, args: &[Value], delay: &Value, repeat: bool) -> Js {
        self.hosted(|host| host.set_timer(callback, args, delay, repeat))
    }

    /// `clearTimeout(handle)`: nothing for `undefined` and `null` (as Node), else the host's `timer.clear`.
    pub fn clear_timer(&mut self, handle: &Value) -> Js<()> {
        if handle.is_nullish() {
            return Ok(());
        }
        self.hosted(|host| host.clear_timer(handle))
    }

    /// Queues a microtask.
    pub fn queue(&mut self, job: Job) {
        self.jobs.queue.push_back(job);
    }

    /// The delivery's microtask queue (what the promise model queues reactions in).
    pub fn jobs(&mut self) -> &mut Jobs {
        self.jobs
    }

    /// A job of the harness itself runs (package C6): the host places it.
    pub fn harness(&mut self, event: Harness) -> Js<()> {
        if self.jobs.halted {
            return Err(Value::Undefined);
        }
        match self.host.harness(event, self.jobs) {
            Ok(()) => Ok(()),
            Err(Halted) => {
                self.jobs.halted = true;
                Err(Value::Undefined)
            }
        }
    }
}

/// A host for code that makes no observable (tests, the pure families'
/// vectors): every port call and draw halts.
pub struct NoHost;

impl Host for NoHost {
    fn port(&mut self, _port: &str, _args: &[Value], _jobs: &mut Jobs) -> Result<Js, Halted> {
        Err(Halted)
    }

    fn draw(&mut self, _source: &str) -> Result<Value, Halted> {
        Err(Halted)
    }

    fn port_object(&mut self, _export: &str) -> Result<Value, Halted> {
        Err(Halted)
    }

    fn port_member(&mut self, _port: &Str, _key: &Str) -> Result<Value, Halted> {
        Err(Halted)
    }

    fn call_port(&mut self, _port: &Str, _args: &[Value], _jobs: &mut Jobs) -> Result<Js, Halted> {
        Err(Halted)
    }

    fn refuse(&mut self, _detail: String) -> Halted {
        Halted
    }

    fn injected(&mut self, _function: &crate::js::Obj) -> Option<Str> {
        None
    }

    fn clock(&mut self, _source: &str, _now: Option<f64>) -> Result<Value, Halted> {
        Err(Halted)
    }

    fn notify(&mut self, _state: &Value, _previous: &Value) -> Result<(), Halted> {
        Err(Halted)
    }

    fn set_timer(&mut self, _callback: &Value, _args: &[Value], _delay: &Value, _repeat: bool) -> Result<Value, Halted> {
        Err(Halted)
    }

    fn clear_timer(&mut self, _handle: &Value) -> Result<(), Halted> {
        Err(Halted)
    }
}
