//! Engine protocol 6 (scripts/client-conformance/engine.mjs; docs/TESTING.md,
//! "What package C0i's runner must implement"), for the families
//! `devryan-client-engine` implements. One request per line in, one answer
//! per line out, each with its request's `id`.
//!
//! What it implements: `hello` (protocol 6, and the families it runs),
//! `open` (a family it implements, checked against the port map's
//! descriptor; any other is refused as not ported, `notPorted: true`),
//! `case`, `step` (held deliveries, `together` members, groups cut as the
//! checklist says, each step's `group`, `openedAt` and `returnedAt`, the
//! group's one effect list, binds of the step's own slots, the arguments
//! after the call and a draft's change set), `end` (every value slot of the
//! case in one identity scope, long strings in a string table, and `held`), `close` and
//! `stop`. Protocol 6 (package X6b-h): a request's `strings` may hold prefix
//! strings (made whole as they arrive), and a seed, a step and the end may carry
//! `forget`: the string-table entries and object numbers no later request
//! names, dropped once the request is answered; a forgotten entry named again
//! is refused, a forgotten number named again halts the step `rebuild`. A family is called with a context (`devryan_client_engine::ctx`):
//! its port calls and draws are effects of the group, in the order made,
//! answered from the group's one env list (the concatenation of its
//! top-level steps' envs; the next item of that kind and name, a port the
//! family lists as unordered from any later item; anything else halts
//! `effect-order` or `unanswered`); clock items are passed over (the family
//! is handed the step's `now`); a module port that is an object (`syncDebug`)
//! is a port object, whose member read is a `read` effect `{port, key,
//! value}` answered by the group's next read of that member and whose member
//! is a port function `<port>.<member>` when the group's next answer for it
//! is a call of that (engine-ts.mjs `portObjectStub`); a function the test
//! hands in at an entry's argument key the port map makes an injected port
//! is that port (its calls port effects under that name, engine-ts.mjs
//! `deliverCall`); a clock read is a `clock` effect answered by the group's
//! recorded read of that source, else the step's time; binds of effect slots
//! (`effects.<i>.args`) name the group's i-th effect; continuations run once
//! every member of the delivery that came `together` was delivered, in the
//! order queued, and what
//! they throw is the case's `outside`. A unit keeps its family instance (its
//! module state) from case to case, as a module does in file order.
//!
//! A store family (package C4) adds engine-ts.mjs's stateful half: `seed`
//! (the recorded entry state brought in place: `const` module containers
//! reconciled where the module holds them, `let` bindings assigned, the
//! store's state replaced with the module's own actions kept, silently), the
//! entry state taken before the first input (its binds), each step's `state`
//! and `stateChanges`, the end state (a `late` input finds the state the test
//! ended with), notifications as `notify` effects `{state, previous}` bound by
//! group position, the store's ports (`setState`'s function `updater`,
//! `subscribe`'s `subscriber@<n>`), entries resolved as `resolveEntry` does
//! (an export, the store's API, `<store>.<action>`, `<store>.<group>.<action>`,
//! handed-out engine code by its bound name `<entry>#<n>`) and `callback`
//! inputs calling a function the module made.
//!
//! The time-driven families (package C5) add timers (engine-ts.mjs `setTimer`,
//! `clearTimer`, `deliverTimer`, `pendingTimers`: `timer.set`/`timer.clear`
//! effects, Timeout handles the unit keeps across cases, the recording's names
//! of timers from `{timer, index}` binds, `timer` inputs, the pending list at
//! the first late input or the end), and for a family without a store
//! handed-out code called by its name (prototype methods of objects the unit
//! made included), `callback` inputs, `new` of a class export and injected
//! ports with `member`, without a key, or `onlyFunction`.
//!
//! The async half (package C6, engine-ts.mjs `deliverMember`, `openMember`,
//! `scheduleNext`, `deliverSettle`, `give`, `callPort`, `deliverCall`): a
//! delivery's members delivered in order (the next once the one before it
//! opened: right after its synchronous part when it came together with it,
//! else once the jobs ran out; a member that came together with one that
//! opened in a job is delivered inside that job: a settle since package C9,
//! any other input since package C13, `Jobs::pause` stopping the run once
//! that job returned), a port's promise answer a pending promise
//! (the engine's opening reaction registered first) deferred by the
//! recording's call number, a `settle` input settling it and opening when
//! that reaction runs (the open step, `current`, is where effects go), an
//! immediate answer given by its call after its generations, an async
//! entry's promise observed as a `settled` effect, a seed of a family whose
//! state is its module bindings only, and a family's own injected ports beside
//! a store's.
//!
//! Inputs nested in a port call (package C7, engine-ts.mjs `deliverNested`):
//! the open step's `during` items for the port call being made are delivered
//! inside that call, after its effect and before it answers, each a step of
//! its own numbered right after the step that holds it, in its group; only
//! engine code a step handed out (a function the engine made, which runs
//! without the unit) is called so. Their group binds are the group's. A
//! store family whose unit is re-entrant (package C21b,
//! `StoreInstance::reentry`: its code holds no borrow of the unit across a
//! port call) takes any input nested in its port calls, an export or a
//! callback, as it takes a step (`deliver_store`: returns, `after`, state
//! and change set), through another handle on the unit while the outer
//! call still runs.
//!
//! Load calls (package C16a, engine-ts.mjs `loadAnswer`): a family whose port reproduces its module's load
//! (`Instance::loads_through_ports`) runs that load when the unit opens, its port calls (and the calls of the port
//! objects they answered) answered by the recording's `load.calls` in order; another port, one call past the list, one
//! fewer, or a clock, draw, read, timer or queued job while it loads fails the open.
//!
//! What it refuses, loudly: a family it does not implement (`open`), a
//! family whose descriptor gives it other ports, injected ports, store or
//! module state than its Rust port has, a planted TypeScript copy or
//! load-time port data (`open` fails), a `seed` of a family without state, a
//! promise answer of a port that wraps its answers, a rejection unhandled once the jobs ran out, an
//! effect while no step is open, a call of a function no port declares, an
//! object handed in where the port map has an injected port, a callback whose
//! target the module did not make (`rebuild`), a seed while a listener of an
//! earlier case is subscribed (`rebuild`), a timer firing of a timer the case
//! did not set or cleared (`fired-unknown-timer`), a settle of a call the
//! case did not make (`settled-unknown-call`), and a `get`, a `new` of
//! anything but a class export, an input nested in a port call that needs the
//! unit (an export, an entry with injected ports, any of a store family whose
//! unit is not re-entrant) or is no call (the step halts `unplaced`, which the replayer counts as
//! inconclusive, never as reproduced).

use std::collections::{HashMap, HashSet, VecDeque};

use devryan_client_engine::ctx::{Ctx, Halted, Harness, Host, Jobs, Quiet};
use devryan_client_engine::families::store::{STORE_API, StoreInstance};
use devryan_client_engine::families::{FAMILIES, Family, Instance, family};
use devryan_client_engine::js::{Js, Kind, Obj, Props, Str, Value};
use devryan_client_engine::plant;
use devryan_client_engine::promise;
use devryan_client_engine::toys::TOYS;

use crate::codec::{Binds, Part, RebuildError, Snapshot, at_path, changed_paths, emit_slots_with, identity_paths, paths_value, rebuild, snapshot};
use crate::json::Json;

pub const PROTOCOL: f64 = 6.0;
/// From this length (UTF-16 units) a string travels once per case in a string table (engine.mjs LONG_STRING).
const LONG_STRING: usize = 1024;

/// An answer: `Ok` members, or a failure (`error`, and `notPorted` for a family the engine does not implement).
pub enum Answer {
    Ok(Vec<(&'static str, Json)>),
    Fail { error: String, not_ported: bool },
}

fn fail(error: impl Into<String>) -> Answer {
    Answer::Fail {
        error: error.into(),
        not_ported: false,
    }
}

/// The halt of a case: the engine's step count, the check, why.
#[derive(Clone)]
struct Halt {
    step: Option<u32>,
    check: &'static str,
    detail: String,
}

impl Halt {
    fn json(&self) -> Json {
        Json::object(vec![
            ("step", self.step.map_or(Json::Null, |n| Json::Number(f64::from(n)))),
            ("check", Json::str(self.check)),
            ("detail", Json::String(self.detail.encode_utf16().collect::<Vec<u16>>().into())),
        ])
    }
}

/// A step of the case as the engine reports it.
struct Record {
    n: u32,
    echo: Vec<(&'static str, Json)>,
    /// The input without its arguments, value and target, which wait as written (`packed`, package X6b-h: a JSON
    /// tree costs many times its text, and a test's held calls wait together) until the step runs (`given_of`).
    given: Json,
    packed: Option<Vec<u8>>,
    /// The answers the step's env holds for its effects and those of its nested inputs.
    env: Vec<Json>,
    bind: Vec<Json>,
    together: bool,
    /// The inputs the test made inside the step's port calls (`during`: `{call, step}` items), and the number the next
    /// of them takes (engine-ts.mjs `nextNested`: a step's nested inputs are numbered right after it).
    during: Vec<Json>,
    next_nested: u32,
    group: Option<usize>,
    opened_at: Option<usize>,
    returned_at: Option<usize>,
    /// Value slots taken: `args` and a callback's `target`, then `returns` or `throws`, `after`, `changes`, and a
    /// stateful family's `state` and `stateChanges` (the end writes them in this order).
    args: Option<Snapshot>,
    target: Option<Snapshot>,
    returns: Option<Snapshot>,
    throws: Option<Snapshot>,
    after: Option<Snapshot>,
    changes: Option<Snapshot>,
    state: Option<Snapshot>,
    state_changes: Option<Snapshot>,
    /// A settle input's value (package C6), written in the input after its arguments.
    value: Option<Snapshot>,
    /// Where the step stands in its delivery (engine-ts.mjs `group`, `groupIndex`: the held inputs delivered
    /// together), and what the delivery's bookkeeping knows of it (`immediateMember`, `delivered`, `opened`,
    /// `scheduled`, `syncing`, `nextNow`, `thenDeliver`).
    delivery: usize,
    index: usize,
    immediate_member: bool,
    delivered: bool,
    opened: bool,
    scheduled: bool,
    syncing: bool,
    next_now: Option<Next>,
    then_deliver: Option<usize>,
    /// An immediate answer that waits behind a member that has not opened (engine-ts.mjs `waiting`, package C16b), and
    /// the immediate answer that keeps its distance from it, in generations (`trailing`).
    waiting: bool,
    trailing: Option<(usize, i64)>,
}

/// What a member delivers right after its synchronous part (engine-ts.mjs `nextNow`).
#[derive(Clone, Copy)]
enum Next {
    /// The next member of the delivery, which came together with it.
    Member(usize),
    /// An immediate answer whose generations ran out before the member opened (`deliverNow`).
    Settle(usize),
}

/// One observable of a group, its values taken when it was made.
struct Effect {
    kind: &'static str,
    /// `port` (a port call) or `source` (a draw), and its name.
    name_key: &'static str,
    name: Str,
    call: Option<u32>,
    args: Option<Snapshot>,
    /// A read's member name.
    key: Option<Snapshot>,
    answer: Option<Snapshot>,
    throws: Option<Snapshot>,
    value: Option<Snapshot>,
    /// A store notification's state and previous state.
    state: Option<Snapshot>,
    previous: Option<Snapshot>,
    /// A timer effect (package C5): the case's timer id (`None`: `null`, a handle that is no timer of this case),
    /// the delay it was set with and whether it repeats (`timer.set`), the handle a clear named (`timer.clear` of no
    /// timer of this case) and whether that handle is a timer of an earlier case.
    timer: Option<Option<u32>>,
    delay: Option<Snapshot>,
    repeat: Option<bool>,
    handle: Option<Snapshot>,
    earlier: bool,
    /// A `settled` effect (package C6): the step whose async entry settled, and how.
    step: Option<u32>,
    outcome: Option<&'static str>,
    /// A `keys` effect (package C16c): the listed keys that hold a function.
    functions: Option<Vec<Str>>,
}

impl Effect {
    /// An effect of this kind with nothing in it yet.
    fn bare(kind: &'static str) -> Effect {
        Effect {
            kind,
            name_key: "",
            name: devryan_client_engine::js::s(""),
            call: None,
            args: None,
            key: None,
            answer: None,
            throws: None,
            value: None,
            state: None,
            previous: None,
            timer: None,
            delay: None,
            repeat: None,
            handle: None,
            earlier: false,
            step: None,
            outcome: None,
            functions: None,
        }
    }
}

/// A timer pending when the test ended: the recording's name of it, its delay, whether it repeats, the group that set it.
type Pending = (Option<i64>, Snapshot, bool, usize);

/// A timer the case set (engine-ts.mjs `setTimer`): it never runs on its own; a `timer` input fires it.
struct Timer {
    callback: Value,
    args: Vec<Value>,
    delay: Value,
    repeat: bool,
    cleared: bool,
    fired: u32,
    /// The group that set it (1-based, as the pending list names it).
    group: usize,
}

impl Timer {
    /// Set, not cleared, and for a timeout not fired.
    fn pending(&self) -> bool {
        !self.cleared && (self.repeat || self.fired == 0)
    }
}

struct Group {
    /// Everything observable made in the group, in order.
    effects: Vec<Effect>,
    /// The answers: the group's top-level steps' envs, in order, and which of them were taken.
    env: Vec<Json>,
    env_next: usize,
    used: HashSet<usize>,
    /// The bind lists of the group's steps, pooled (binds of effect slots name the group's effects, and a timer bind
    /// `{timer, index}` the group's index-th timer).
    binds: Vec<Json>,
    /// How many timers the group set.
    timer_sets: usize,
}

/// The case's objects by the recording's number, and the numbers a forget list named (protocol 6): a forgotten
/// number is never bound again, and a tree that names it halts its step `rebuild`.
#[derive(Default)]
struct Bound {
    objects: HashMap<i64, Obj>,
    forgotten: HashSet<i64>,
}

impl Bound {
    /// Binds `n` to `made` unless it is bound already or was forgotten.
    fn bind(&mut self, n: i64, made: &Obj) {
        if !self.forgotten.contains(&n) {
            self.objects.entry(n).or_insert_with(|| made.clone());
        }
    }

    /// Binds `n` to `made` in place of what it held (a seed bringing a container in place), unless it was forgotten.
    fn insert(&mut self, n: i64, made: Obj) {
        if !self.forgotten.contains(&n) {
            self.objects.insert(n, made);
        }
    }

    fn forget(&mut self, n: i64) {
        self.objects.remove(&n);
        self.forgotten.insert(n);
    }

    /// The recording's numbers (n >= 1) still bound; a seed's own numbers for module bindings are below 1.
    fn held(&self) -> usize {
        self.objects.keys().filter(|n| **n >= 1).count()
    }
}

impl Binds for Bound {
    fn known(&self, n: i64) -> Option<Obj> {
        self.objects.get(&n).cloned()
    }

    fn make(&mut self, n: i64, made: &Obj) -> Result<(), RebuildError> {
        if self.forgotten.contains(&n) {
            return Err(RebuildError(format!("object {n} was forgotten before this request named it")));
        }
        self.objects.insert(n, made.clone());
        Ok(())
    }
}

struct Case {
    bound: Bound,
    /// The case's string table (protocol 6: an entry a forget list named is `None`; indices never shift).
    /// The request string table (protocol 6): each entry the number of a long string (`codec::LongStrings`), none
    /// once forgotten.
    strings: Vec<Option<usize>>,
    records: Vec<Record>,
    held: Vec<usize>,
    groups: Vec<Group>,
    next_n: u32,
    halt: Option<Halt>,
    bind_failures: Vec<Json>,
    /// The case's port calls, counted as they are made.
    port_calls: u32,
    /// The functions the test handed in that the port map makes injected ports, by object number: the port each
    /// stands for (engine-ts.mjs deliverCall: a stub's port is the injected item's name, from that step on).
    injected: HashMap<u64, Str>,
    /// The port object each object handed in whole at an injected position stands for, by the handed-in object's
    /// number (package C16c, engine-ts.mjs `injectedPort`): one per object the recording names, and the object
    /// is the case's object for the recording's number (`bound`), so a second hand-over of it is the same port.
    injected_ports: HashMap<u64, Obj>,
    /// The keys a `keys` answer listed as holding a function, by port object (package C16c): a later read of one of
    /// them that the group neither reads nor calls is the port function, as the recorder's get gives it.
    listed_functions: HashMap<Str, HashSet<Str>>,
    /// What was made while no step of the case was open (what a continuation threw, uncaught).
    outside: Vec<Json>,
    /// Engine code a step handed the test, by the name later steps call it by (`<entry>#<n>`), and what a step's
    /// entry read on the way (engine-ts.mjs `kase.names`).
    names: HashMap<String, Value>,
    /// A stateful family's entry state (taken before the first input, after a seed) and end state.
    entry: Option<Snapshot>,
    end: Option<Snapshot>,
    /// The unit's count of this case (a timer handle names the case that set it).
    ordinal: u64,
    /// The timers the case set, in order (the case's timer id is the index + 1), the recording's name of each (its
    /// bind), and the pending list taken when the test ended (at the first `late` input, else at the end).
    timers: Vec<Timer>,
    timer_names: Vec<(i64, usize)>,
    pending_at_end: Option<Vec<Pending>>,
    /// Every timer handle the unit made, by object number: the case that set it and its index there (kept by the
    /// unit across cases, lent to the open case).
    handles: HashMap<u64, (u64, usize)>,
    /// The handles the recording gave back (package C33: a primitive the test's own `setTimeout` answered, which a
    /// timer's bind names): the case that set each and its index there (kept by the unit across cases, as `handles`).
    primitive_handles: Vec<(Value, (u64, usize))>,
    /// The async half (package C6, engine-ts.mjs). The step that is open (`current`: effects go to its group).
    current: Option<usize>,
    /// The deliveries (the inputs held and delivered together), and the member each last opened.
    deliveries: Vec<Vec<usize>>,
    delivery_opened: Vec<Option<usize>>,
    /// The members that come once the engine ran out, in the order their predecessors opened (`quiesce().then`).
    after_quiet: VecDeque<usize>,
    /// A member that came together with one that opened in a job (package C13): delivered once that job returned,
    /// before the next job runs (engine-ts.mjs `scheduleNext` delivers it inside the job).
    in_job: Option<usize>,
    /// The port calls answered with a promise that has not settled: by the recording's number of the call, the
    /// port's own promise and the answer's number (`deferred`).
    deferred: HashMap<i64, (Obj, u64)>,
    /// Each promise answer's settle input, once one settled it (`settle.opens`), by the answer's number.
    openers: HashMap<u64, Option<usize>>,
    /// Immediate answers (settle inputs placed in their call's drain) waiting for their call, by call number; and
    /// those whose generations are counting, by answer number.
    immediates: HashMap<i64, usize>,
    gives: HashMap<u64, usize>,
    /// How many promise answers the case made (the answers' numbers).
    answers: u64,
    /// Another handle on a re-entrant store unit (package C21b, `StoreInstance::reentry`): an input nested in one of
    /// its port calls is delivered to the unit through it, while the outer step's call is still running.
    reentry: Option<Box<dyn StoreInstance>>,
}

struct Unit {
    family: &'static Family,
    /// The family's module instance: its module state lives as long as the unit.
    instance: Box<dyn Instance>,
    /// The exports the port map says take a draft (an argument changed in place), with its index.
    drafts: HashMap<String, usize>,
    /// The port map's name of each module port the family calls, by export.
    port_names: HashMap<String, Str>,
    /// Ports whose answers may be taken out of order (the family's `unordered` waivers).
    unordered: HashSet<String>,
    /// The ports whose answers are wrapped (the descriptor's `wrapAnswers`: a promise answer is the module's one
    /// microtask later, package C6).
    wraps: Vec<String>,
    /// What the family's module graph took when it loaded (`load.portData`, package C8): a data port export's codec
    /// tree by the port map's name of the port.
    data: HashMap<String, Json>,
    case: Option<Case>,
    /// The engine whose job order the unit's deliveries take at the engine-dependent sites (decision CD6): the
    /// recording's, as `open` names it (`engine`), V8 when it names none.
    engine: promise::Engine,
    /// The module's copies of objects the test handed in with port objects at injected keys, and the test's objects
    /// (package C16b, `codec::alias`): in force while the unit's requests run.
    aliases: crate::codec::Aliases,
    /// The long strings of its case (package X6b-h, `codec::LongStrings`): in force while the unit's requests run.
    longs: crate::codec::Longs,
    /// How many cases the unit opened, and the timer handles its cases made (see `Case::handles`).
    cases: u64,
    handles: HashMap<u64, (u64, usize)>,
    primitive_handles: Vec<(Value, (u64, usize))>,
}

#[derive(Default)]
pub struct Runner {
    units: HashMap<i64, Unit>,
}

/// The engine's name and the families it implements, as `hello` reports them.
pub fn implemented() -> Vec<&'static str> {
    FAMILIES.iter().chain(TOYS).map(|family| family.name).collect()
}

impl Runner {
    /// How many units are open (`open` answered, `close` not yet): with none, nothing a later request reads is held.
    pub fn open_units(&self) -> usize {
        self.units.len()
    }

    /// Handles one request; `true` as the second value when the process must stop after answering.
    pub fn handle(&mut self, request: &Json) -> (Answer, bool) {
        let op = request.text("op").unwrap_or_default();
        let unit = request.integer("unit");
        let answer = match op.as_str() {
            "hello" => Answer::Ok(vec![
                ("engine", Json::str("rust")),
                ("protocol", Json::Number(PROTOCOL)),
                ("families", Json::Array(implemented().into_iter().map(Json::str).collect())),
                ("engines", Json::Array(vec![Json::str("v8"), Json::str("javascriptcore")])),
            ]),
            "stop" => return (Answer::Ok(Vec::new()), true),
            "open" => match unit {
                Some(unit) => self.open(unit, request),
                None => fail("open needs a unit"),
            },
            "case" | "seed" | "step" | "end" | "close" => match unit {
                Some(id) if self.units.contains_key(&id) => {
                    crate::codec::with_aliases(self.units[&id].aliases.clone(), self.units[&id].longs.clone(), || match op.as_str() {
                        "case" => self.open_case(id),
                        "seed" => self.seed(id, request),
                        "step" => self.step(id, request.get("step").unwrap_or(&Json::Null)),
                        "end" => self.end(id, request),
                        _ => {
                            self.units.remove(&id);
                            Answer::Ok(vec![("between", Json::Array(Vec::new()))])
                        }
                    })
                }
                Some(id) => fail(format!("unit {id} is not open")),
                None => fail(format!("{op} needs a unit")),
            },
            other => fail(format!("unknown request {other}")),
        };
        (answer, false)
    }

    fn open(&mut self, id: i64, request: &Json) -> Answer {
        if self.units.contains_key(&id) {
            return fail(format!("unit {id} is already open"));
        }
        let descriptor = request.get("family").unwrap_or(&Json::Null);
        let name = descriptor.text("name").unwrap_or_default();
        let Some(family) = family(&name) else {
            return Answer::Fail {
                error: format!("family {name} is not ported to Rust: the Rust runner implements {}", implemented().join(", ")),
                not_ported: true,
            };
        };
        // The port map's descriptor must agree with what the Rust family is: exactly the module ports it calls,
        // exactly the injected ports it takes (each a function at a key of an argument, no other flag; a store
        // family's `updater` and `subscriber` ports besides, as replay.mjs familyDescriptor declares them), exactly the
        // store it keeps, exactly the module state it keeps.
        // The flags after the port: `onlyFunction`, `perStep`, `collections` (package C30, an injected object whose
        // Maps and Sets of functions are ports) and `seeds` (package C31, only a store's `setState` updater: functions
        // the test seeds into the state are ports).
        type Item = (String, Option<String>, i64, Option<String>, String, bool, bool, bool, bool);
        let mut injected: Vec<Item> = Vec::new();
        for item in descriptor.get("injected").and_then(Json::as_array).unwrap_or_default() {
            let known = matches!(item, Json::Object(members) if members.iter().all(|(key, _)| ["entry", "member", "arg", "key", "name", "reason", "onlyFunction", "perStep", "collections", "seeds"].contains(&String::from_utf16_lossy(key).as_str())));
            match (item.text("entry"), item.integer("arg"), item.text("name")) {
                (Some(entry), Some(arg), Some(port)) if known => injected.push((
                    entry,
                    item.text("member"),
                    arg,
                    item.text("key"),
                    port,
                    item.get("onlyFunction").is_some_and(Json::is_true),
                    item.get("perStep").is_some_and(Json::is_true),
                    // The planted difference: the port map's `collections` on an injected item is not checked.
                    item.get("collections").is_some_and(Json::is_true) && !plant::on("runner-injected-collections-unchecked"),
                    item.get("seeds").is_some_and(Json::is_true),
                )),
                _ => {
                    return fail(format!(
                        "the port map gives {name} an injected port the Rust runner does not hand in (one without an entry, argument and name, or with other flags): the port map and the port disagree"
                    ));
                }
            }
        }
        let mut wanted_injected: Vec<Item> = family
            .injected
            .iter()
            .map(|item| {
                (
                    item.entry.to_owned(),
                    item.member.map(str::to_owned),
                    item.arg as i64,
                    item.key.map(str::to_owned),
                    item.name.to_owned(),
                    item.only_function,
                    false,
                    item.collections && !plant::on("runner-injected-collections-unchecked"),
                    false,
                )
            })
            .collect();
        if let Some(store) = family.store {
            wanted_injected.push((format!("{store}.setState"), None, 0, None, "updater".into(), true, false, false, true));
            wanted_injected.push((format!("{store}.subscribe"), None, 0, None, "subscriber".into(), true, true, false, false));
            wanted_injected.push((
                format!("{store}.subscribe"),
                None,
                1,
                None,
                "subscriber.listener".into(),
                true,
                true,
                false,
                false,
            ));
        }
        wanted_injected.sort();
        injected.sort();
        if injected != wanted_injected {
            return fail(format!(
                "the port map gives {name} the injected ports {injected:?}, its Rust port takes {wanted_injected:?}: the port map and the port disagree"
            ));
        }
        let mut port_names = HashMap::new();
        for port in descriptor.get("ports").and_then(Json::as_array).unwrap_or_default() {
            match (port.text("export"), port.get("name").and_then(Json::as_str).cloned()) {
                (Some(export), Some(port_name)) => {
                    port_names.insert(export, port_name);
                }
                _ => return fail(format!("a port of {name} without its export or name")),
            }
        }
        // Package C32: a dynamic import the port map lists (`imports`) is the port `import:<specifier>`, which the
        // Rust port lists among its ports and calls by that name; its answer, the module namespace, is a port object
        // (the descriptor's `wrapAnswers` names it), whose reads answer the module's ports.
        for specifier in descriptor.get("imports").and_then(Json::as_array).unwrap_or_default() {
            let Some(specifier) = specifier.as_string() else {
                return fail(format!("an import of {name} that is no specifier"));
            };
            let port = format!("import:{specifier}");
            // The planted difference: the import's port is named by its bare specifier.
            let named = if plant::on("runner-import-port-misnamed") {
                specifier.clone()
            } else {
                port.clone()
            };
            port_names.insert(port, devryan_client_engine::js::s(&named));
        }
        let mut wanted: Vec<&str> = family.ports.to_vec();
        wanted.sort_unstable();
        let mut given: Vec<&str> = port_names.keys().map(String::as_str).collect();
        given.sort_unstable();
        if wanted != given {
            return fail(format!(
                "the port map gives {name} the module ports {given:?}, its Rust port calls {wanted:?}: the port map and the port disagree"
            ));
        }
        if descriptor.text("store").as_deref() != family.store {
            return fail(format!(
                "the port map gives {name} the store {:?}, its Rust port keeps {:?}",
                descriptor.text("store"),
                family.store
            ));
        }
        let bindings: Vec<String> = descriptor
            .get("moduleState")
            .and_then(|state| state.get("bindings"))
            .and_then(Json::as_array)
            .unwrap_or_default()
            .iter()
            .filter_map(Json::as_string)
            .collect();
        if bindings != family.module_state {
            return fail(format!(
                "the port map gives {name} the module state {bindings:?}, its Rust port keeps {:?}",
                family.module_state
            ));
        }
        let unordered: HashSet<String> = descriptor
            .get("unordered")
            .and_then(Json::as_array)
            .unwrap_or_default()
            .iter()
            .filter_map(Json::as_string)
            .collect();
        let wraps: Vec<String> = descriptor
            .get("wrapAnswers")
            .and_then(Json::as_array)
            .unwrap_or_default()
            .iter()
            .filter_map(Json::as_string)
            .collect();
        if request.get("plants").and_then(Json::as_array).is_some_and(|plants| !plants.is_empty()) {
            return fail("the Rust runner cannot load planted copies of TypeScript modules (a Rust planted difference is chosen with --plant)");
        }
        // Load-time port data (package C8): a data port export's value as the recording's module exported it, which
        // the Rust port reads instead of drawing its own; data for a name that is no port of the family is refused.
        let mut data = HashMap::new();
        match request.get("load").and_then(|load| load.get("portData")) {
            None | Some(Json::Null) => {}
            Some(Json::Object(members)) => {
                for (port, tree) in members {
                    let port = String::from_utf16_lossy(port);
                    if !port_names.values().any(|known| String::from_utf16_lossy(known) == port) {
                        return fail(format!(
                            "the recording gives {name} load-time port data for {port}, which is no port of its Rust port"
                        ));
                    }
                    data.insert(port, tree.clone());
                }
            }
            Some(_) => return fail("load-time port data that is no object"),
        }
        // Decision CD6: the recording's engine, which the promise model follows at the engine-dependent sites; V8 when
        // the request names none (the reference); any other name is refused.
        let engine = match request.get("engine") {
            None | Some(Json::Null) => promise::Engine::V8,
            Some(given) => match given.as_string().as_deref().and_then(promise::Engine::named) {
                Some(engine) => engine,
                None => return fail(format!("the recording's engine {given:?} is neither v8 nor javascriptcore")),
            },
        };
        let engine = if plant::on("runner-engine-ignored") { promise::Engine::V8 } else { engine };
        let mut drafts = HashMap::new();
        for entry in descriptor.get("entries").and_then(Json::as_array).unwrap_or_default() {
            if let (Some(export), Some(draft)) = (entry.text("export"), entry.integer("draft")) {
                drafts.insert(export, draft as usize);
            }
        }
        let mut instance = family.open();
        // Package C16a: a port whose module makes port calls while it loads runs that load now, answered by the
        // recording's load calls (`load.calls`), every one of them in order and no other (engine-ts.mjs `loadAnswer`).
        if instance.loads_through_ports() {
            let calls = request
                .get("load")
                .and_then(|load| load.get("calls"))
                .and_then(Json::as_array)
                .unwrap_or_default();
            if let Err(error) = run_load(&mut *instance, &port_names, calls, engine) {
                return fail(format!("{name}: {error}"));
            }
        }
        self.units.insert(
            id,
            Unit {
                family,
                instance,
                drafts,
                port_names,
                unordered,
                wraps,
                data,
                case: None,
                engine,
                aliases: std::rc::Rc::default(),
                longs: std::rc::Rc::default(),
                cases: 0,
                handles: HashMap::new(),
                primitive_handles: Vec::new(),
            },
        );
        Answer::Ok(vec![
            ("exports", Json::Array(family.exports.iter().map(|name| Json::str(name)).collect())),
            ("portObjects", Json::Array(Vec::new())),
            ("load", Json::Array(Vec::new())),
            (
                "engine",
                Json::str(match engine {
                    promise::Engine::V8 => "v8",
                    promise::Engine::JavaScriptCore => "javascriptcore",
                }),
            ),
        ])
    }

    fn open_case(&mut self, id: i64) -> Answer {
        crate::codec::forget_snapshot_bodies();
        crate::codec::forget_long_strings();
        let Some(unit) = self.units.get_mut(&id) else { return fail("no unit") };
        if unit.case.is_some() {
            return fail("a case is open: end it first");
        }
        unit.case = Some(Case {
            bound: Bound::default(),
            strings: Vec::new(),
            records: Vec::new(),
            held: Vec::new(),
            groups: Vec::new(),
            next_n: 1,
            halt: None,
            bind_failures: Vec::new(),
            port_calls: 0,
            injected: HashMap::new(),
            injected_ports: HashMap::new(),
            listed_functions: HashMap::new(),
            outside: Vec::new(),
            names: HashMap::new(),
            entry: None,
            end: None,
            ordinal: unit.cases + 1,
            timers: Vec::new(),
            timer_names: Vec::new(),
            pending_at_end: None,
            handles: std::mem::take(&mut unit.handles),
            primitive_handles: std::mem::take(&mut unit.primitive_handles),
            current: None,
            deliveries: Vec::new(),
            delivery_opened: Vec::new(),
            after_quiet: VecDeque::new(),
            in_job: None,
            deferred: HashMap::new(),
            openers: HashMap::new(),
            immediates: HashMap::new(),
            gives: HashMap::new(),
            answers: 0,
            reentry: unit.instance.store().and_then(|store| store.reentry()),
        });
        unit.cases += 1;
        Answer::Ok(vec![("between", Json::Array(Vec::new()))])
    }

    /// engine-ts.mjs `seed`: before the case's first step, the recorded entry state brought in place (its `const`
    /// bindings' containers reconciled, its `let` bindings assigned, the store's state replaced with the module's own
    /// actions kept), then the entry state taken. What cannot be seeded halts the case (`rebuild`, inconclusive).
    fn seed(&mut self, id: i64, request: &Json) -> Answer {
        let Some(unit) = self.units.get_mut(&id) else { return fail("no unit") };
        let name = unit.family.name;
        let Some(case) = unit.case.as_mut() else { return fail("no case is open") };
        let Some(store) = unit.instance.store() else {
            return fail(format!("{name} has no state to seed"));
        };
        if !case.records.is_empty() || case.entry.is_some() {
            return fail("a case is seeded before its first step");
        }
        if let Err(error) = add_strings(&mut case.strings, request.get("strings")) {
            return fail(error);
        }
        let tree = match expand(request.get("state").unwrap_or(&Json::Null), &case.strings) {
            Ok(tree) => tree,
            Err(error) => return fail(error),
        };
        let seeded = match seed_state(case, store, &tree) {
            Ok(()) => {
                take_entry(case, store, request.get("bind").and_then(Json::as_array).unwrap_or_default());
                true
            }
            Err(detail) => {
                case.halt = Some(Halt {
                    step: None,
                    check: "rebuild",
                    detail: format!("the recorded entry state could not be seeded: {detail}"),
                });
                false
            }
        };
        // Protocol 6: what no later request names is dropped once the request is answered.
        if let Err(error) = apply_forget(case, request.get("forget")) {
            return fail(error);
        }
        Answer::Ok(vec![("seeded", Json::Bool(seeded))])
    }

    fn step(&mut self, id: i64, message: &Json) -> Answer {
        let Some(unit) = self.units.get_mut(&id) else { return fail("no unit") };
        let family = unit.family;
        let Unit {
            instance,
            drafts,
            port_names,
            unordered,
            wraps,
            data,
            case,
            engine,
            ..
        } = unit;
        let engine = *engine;
        let Some(case) = case.as_mut() else { return fail("no case is open") };
        let names = Names {
            family,
            ports: port_names,
            unordered,
            wraps,
            data,
        };
        // A step after a halt is not run, but its strings keep the table's numbering and its forget list is applied.
        if let Some(halt) = &case.halt {
            let halted = halt.json();
            if let Err(error) = add_strings(&mut case.strings, message.get("strings")).and_then(|()| apply_forget(case, message.get("forget"))) {
                return fail(error);
            }
            return Answer::Ok(vec![("halted", halted), ("skipped", Json::Bool(true))]);
        }
        // A stateful family's entry state is taken when the first input comes (after a seed, if any); an input that
        // came after the test ended (`late`) finds the end state where the test left it.
        if let Some(store) = instance.store() {
            if !plant::on("runner-entry-at-end") {
                take_entry(case, store, message.get("entryBind").and_then(Json::as_array).unwrap_or_default());
            }
            if message.get("late").is_some_and(Json::is_true) && case.end.is_none() {
                case.end = Some(snapshot(&store.state()));
            }
        }
        // The timers pending when the test ended are those pending at its first late input.
        if message.get("late").is_some_and(Json::is_true) && case.pending_at_end.is_none() {
            case.pending_at_end = Some(pending_timers(case));
        }
        if let Err(error) = add_strings(&mut case.strings, message.get("strings")) {
            return fail(error);
        }
        let given = match expand(message.get("input").unwrap_or(&Json::Null), &case.strings) {
            Ok(given) => given,
            Err(error) => return fail(error),
        };
        // The env's answers share the case's string table too (replay.mjs shares the input's and the env's strings).
        let env = match expand(message.get("env").unwrap_or(&Json::Array(Vec::new())), &case.strings) {
            Ok(Json::Array(items)) => items,
            Ok(_) => return fail("a step's env that is no list"),
            Err(error) => return fail(error),
        };
        // The input as the engine echoes it: its kind, entry and time, and what names a timer, port or call.
        let echo: Vec<(&'static str, Json)> = ["kind", "entry", "now", "id", "port", "call", "outcome"]
            .into_iter()
            .filter_map(|key| given.get(key).map(|value| (key, value.clone())))
            .collect();
        let n = case.next_n;
        // A step's nested inputs keep the numbers right after it (delivered inside their port call: `deliver_nested`).
        case.next_n += 1 + nested_count(message);
        let (given, packed) = pack_given(given);
        let record = Record {
            n,
            echo,
            packed,
            together: given.get("together").is_some_and(Json::is_true),
            during: message.get("during").and_then(Json::as_array).map(<[Json]>::to_vec).unwrap_or_default(),
            next_nested: n + 1,
            env,
            given,
            bind: message.get("bind").and_then(Json::as_array).map(<[Json]>::to_vec).unwrap_or_default(),
            group: None,
            opened_at: None,
            returned_at: None,
            args: None,
            target: None,
            returns: None,
            throws: None,
            after: None,
            changes: None,
            state: None,
            state_changes: None,
            value: None,
            delivery: 0,
            index: 0,
            immediate_member: false,
            delivered: false,
            opened: false,
            scheduled: false,
            syncing: false,
            next_now: None,
            then_deliver: None,
            waiting: false,
            trailing: None,
        };
        case.records.push(record);
        let index = case.records.len() - 1;
        case.held.push(index);
        if message.get("hold").is_some_and(Json::is_true) {
            return Answer::Ok(vec![("halted", Json::Null), ("held", Json::Bool(true))]);
        }
        let delivery: Vec<usize> = std::mem::take(&mut case.held);
        // engine-ts.mjs `step`: the delivery's members know their place in it; a settle input placed in its call's
        // drain (`immediate`) whose call is not made yet is an immediate member, which its call delivers.
        let at_delivery = case.deliveries.len();
        for (at, member) in delivery.iter().enumerate() {
            case.records[*member].delivery = at_delivery;
            case.records[*member].index = at;
        }
        case.deliveries.push(delivery.clone());
        case.delivery_opened.push(None);
        for member in &delivery {
            let given = &case.records[*member].given;
            if given.text("kind").as_deref() == Some("settle")
                && given.get("immediate").is_some()
                && let Some(call) = given.integer("call")
                && !case.deferred.contains_key(&call)
            {
                case.records[*member].immediate_member = true;
                case.immediates.insert(call, *member);
            }
        }
        // Groups (protocol 5): the first member of a delivery starts one, and so does every later member that neither
        // arrived together with the one before it nor is an immediate answer (which joins its call's group). A group
        // answers from one list, its steps' envs in order, and pools their binds.
        for (at, member) in delivery.iter().enumerate() {
            let record = &case.records[*member];
            let joins = record.together || (record.immediate_member && !plant::on("runner-immediate-own-group"));
            if at == 0 || !joins {
                case.groups.push(Group {
                    effects: Vec::new(),
                    env: Vec::new(),
                    env_next: 0,
                    used: HashSet::new(),
                    binds: Vec::new(),
                    timer_sets: 0,
                });
            }
            let group = case.groups.len() - 1;
            case.records[*member].group = Some(group);
            let (env, bind) = (case.records[*member].env.clone(), case.records[*member].bind.clone());
            case.groups[group].env.extend(env);
            case.groups[group].binds.extend(bind);
            // engine-ts.mjs `joinGroup`: the group binds (effect slots, timers) of the inputs nested in the step's port
            // calls, at any depth, are the group's too.
            if !plant::on("runner-nested-binds-unpooled") {
                let during = case.records[*member].during.clone();
                pool_nested(&during, &mut case.groups[group].binds);
            }
        }
        // The first member is delivered now; each later one once the member before it opened: right after it when it
        // came together with it, else once the engine ran out (engine-ts.mjs `scheduleNext`).
        let mut jobs = Jobs::default();
        jobs.engine = engine;
        let mut sync = Sync {
            family,
            instance: instance.as_mut(),
            drafts,
            names: &names,
        };
        deliver_member(&mut sync, case, &mut jobs, delivery[0]);
        loop {
            run_jobs(&names, case, &mut jobs, delivery[0]);
            if case.halt.is_some() {
                break;
            }
            if let Some(next) = case.in_job.take() {
                deliver_member(&mut sync, case, &mut jobs, next);
                continue;
            }
            match case.after_quiet.pop_front() {
                Some(next) => deliver_member(&mut sync, case, &mut jobs, next),
                None => break,
            }
        }
        case.after_quiet.clear();
        case.current = None;
        // What the delivery was handed and nothing reads once it ran (package X6b-h): its members' argument trees
        // (rebuilt when the step ran; the end writes the values taken then) and their answers (pooled into the group's
        // env above). A group's env and binds stay: a timer or a continuation of the group runs in a later delivery.
        for member in &delivery {
            let record = &mut case.records[*member];
            if let Json::Object(members) = &mut record.given {
                members.retain(|(key, _)| !HEAVY_INPUT.iter().any(|heavy| key.iter().copied().eq(heavy.encode_utf16())));
            }
            record.packed = None;
            record.env = Vec::new();
        }
        // Protocol 6: what no later request names is dropped once the delivery ran to quiescence.
        if let Err(error) = apply_forget(case, message.get("forget")) {
            return fail(error);
        }
        Answer::Ok(vec![("halted", case.halt.as_ref().map_or(Json::Null, Halt::json))])
    }

    fn end(&mut self, id: i64, request: &Json) -> Answer {
        let Some(unit) = self.units.get_mut(&id) else { return fail("no unit") };
        let Some(mut case) = unit.case.take() else { return fail("no case is open") };
        // Protocol 6: what the requests a halt left unsent would have forgotten.
        if let Err(error) = apply_forget(&mut case, request.get("forget")) {
            return fail(error);
        }
        let held = Json::object(vec![
            ("strings", Json::Number(case.strings.iter().filter(|text| text.is_some()).count() as f64)),
            ("ids", Json::Number(case.bound.held() as f64)),
        ]);
        unit.handles = std::mem::take(&mut case.handles);
        unit.primitive_handles = std::mem::take(&mut case.primitive_handles);
        if case.pending_at_end.is_none() {
            case.pending_at_end = Some(pending_timers(&case));
        }
        // A stateful family's entry state (if no input came) and end state, unless the case halted.
        if let Some(store) = unit.instance.store()
            && case.halt.is_none()
        {
            take_entry(&mut case, store, &[]);
            if case.end.is_none() && !plant::on("runner-end-state-skipped") {
                case.end = Some(snapshot(&store.state()));
            }
        }
        case.records.sort_by_key(|record| record.n);
        // One identity scope (codec emitSlots), in the TypeScript engine's order: the entry state; each step's input
        // arguments and callback target, then its returns or throws, after, changes, state and change set of state;
        // every group's effects; the end state.
        let mut slots: Vec<&Snapshot> = Vec::new();
        let entry_place = case.entry.as_ref().map(|entry| {
            slots.push(entry);
            slots.len() - 1
        });
        let mut places: Vec<[Option<usize>; 9]> = Vec::new();
        for record in &case.records {
            let mut place = [None; 9];
            for (at, slot) in [
                &record.args,
                &record.value,
                &record.target,
                &record.returns,
                &record.throws,
                &record.after,
                &record.changes,
                &record.state,
                &record.state_changes,
            ]
            .into_iter()
            .enumerate()
            {
                if let Some(slot) = slot {
                    place[at] = Some(slots.len());
                    slots.push(slot);
                }
            }
            places.push(place);
        }
        // Then every group's effects, in order, each one's values in its key order (the TypeScript engine's order).
        let mut effect_places: Vec<Vec<[Option<usize>; 9]>> = Vec::new();
        for group in &case.groups {
            let mut list = Vec::new();
            for effect in &group.effects {
                let mut place = [None; 9];
                for (at, slot) in [
                    &effect.args,
                    &effect.key,
                    &effect.answer,
                    &effect.throws,
                    &effect.value,
                    &effect.state,
                    &effect.previous,
                    &effect.delay,
                    &effect.handle,
                ]
                .into_iter()
                .enumerate()
                {
                    if let Some(slot) = slot {
                        place[at] = Some(slots.len());
                        slots.push(slot);
                    }
                }
                list.push(place);
            }
            effect_places.push(list);
        }
        let end_place = case.end.as_ref().map(|end| {
            slots.push(end);
            slots.len() - 1
        });
        // The pending timers' delays come last (engine-ts.mjs endCase `pendingShapes`).
        let pending = case.pending_at_end.take().unwrap_or_default();
        let pending_places: Vec<usize> = pending
            .iter()
            .map(|(_, delay, _, _)| {
                slots.push(delay);
                slots.len() - 1
            })
            .collect();
        // Protocol 6 (package X6b-h): a subtree the answer would write again is written once, in its tree table.
        let mut folded = TreeTable::default();
        let trees = emit_slots_with(&slots, |tree| folded.fold(tree));
        let tree = |at: Option<usize>| at.map(|at| trees[at].clone());
        let mut steps = Vec::with_capacity(case.records.len());
        for (record, place) in case.records.iter().zip(&places) {
            let mut input = record.echo.clone();
            if let Some(args) = tree(place[0]) {
                input.push(("args", args));
            }
            if let Some(value) = tree(place[1]) {
                input.push(("value", value));
            }
            if let Some(target) = tree(place[2]) {
                input.push(("target", target));
            }
            let mut out = vec![("n", Json::Number(f64::from(record.n))), ("input", Json::object(input))];
            if let Some(group) = record.group {
                out.push(("group", Json::Number((group + 1) as f64)));
            }
            if let Some(at) = record.opened_at {
                out.push(("openedAt", Json::Number(at as f64)));
            }
            if let Some(at) = record.returned_at {
                out.push(("returnedAt", Json::Number(at as f64)));
            }
            for (key, at) in [
                ("returns", place[3]),
                ("throws", place[4]),
                ("after", place[5]),
                ("changes", place[6]),
                ("state", place[7]),
                ("stateChanges", place[8]),
            ] {
                if let Some(value) = tree(at) {
                    out.push((key, value));
                }
            }
            steps.push(Json::object(out));
        }
        let groups: Vec<Json> = case
            .groups
            .iter()
            .zip(&effect_places)
            .map(|(group, places)| {
                let effects = group
                    .effects
                    .iter()
                    .zip(places)
                    .map(|(effect, place)| {
                        let mut out = vec![("kind", Json::str(effect.kind))];
                        // A timer effect, in the TypeScript engine's member order: `{kind, id, delay, repeat}` or
                        // `{kind, id, handle?, earlier?}`.
                        if let Some(id) = effect.timer {
                            out.push(("id", id.map_or(Json::Null, |id| Json::Number(f64::from(id)))));
                            if let Some(delay) = tree(place[7]) {
                                out.push(("delay", delay));
                            }
                            if let Some(repeat) = effect.repeat {
                                out.push(("repeat", Json::Bool(repeat)));
                            }
                            if let Some(handle) = tree(place[8]) {
                                out.push(("handle", handle));
                            }
                            if effect.earlier {
                                out.push(("earlier", Json::Bool(true)));
                            }
                            return Json::object(out);
                        }
                        // A `settled` effect: `{kind, step, outcome, value}` (engine-ts.mjs deliverCall).
                        if let Some(step) = effect.step {
                            out.push(("step", Json::Number(f64::from(step))));
                        }
                        if let Some(outcome) = effect.outcome {
                            out.push(("outcome", Json::str(outcome)));
                        }
                        if !effect.name_key.is_empty() {
                            out.push((effect.name_key, Json::String(effect.name.clone())));
                        }
                        if let Some(call) = effect.call {
                            out.push(("call", Json::Number(f64::from(call))));
                        }
                        for (key, at) in [
                            ("args", place[0]),
                            ("key", place[1]),
                            ("answer", place[2]),
                            ("throws", place[3]),
                            ("value", place[4]),
                            ("state", place[5]),
                            ("previous", place[6]),
                        ] {
                            if let Some(value) = tree(at) {
                                out.push((key, value));
                            }
                        }
                        // A `keys` effect's function keys: `{kind, port, value, functions?}` (engine-ts.mjs).
                        if let Some(functions) = &effect.functions {
                            out.push(("functions", Json::Array(functions.iter().map(|key| Json::String(key.clone())).collect())));
                        }
                        Json::object(out)
                    })
                    .collect();
                Json::object(vec![("effects", Json::Array(effects))])
            })
            .collect();
        let mut table = AnswerStrings::default();
        let tree_table = table.share(&Json::Array(folded.table));
        let steps = table.share(&Json::Array(steps));
        let groups = table.share(&Json::Array(groups));
        let mut members = vec![("steps", steps), ("groups", groups), ("trees", tree_table)];
        if let Some(entry) = tree(entry_place) {
            members.push(("entry", table.share(&entry)));
        }
        if let Some(end) = tree(end_place) {
            members.push(("end", table.share(&end)));
        }
        let pending: Vec<Json> = pending
            .iter()
            .zip(&pending_places)
            .map(|((name, _, repeat, group), at)| {
                Json::object(vec![
                    ("timer", name.map_or(Json::Null, |name| Json::Number(name as f64))),
                    ("delay", trees[*at].clone()),
                    ("repeat", Json::Bool(*repeat)),
                    ("group", Json::Number(*group as f64)),
                ])
            })
            .collect();
        members.extend([
            ("pending", Json::Array(pending)),
            ("strings", Json::Array(table.entries())),
            ("halt", case.halt.as_ref().map_or(Json::Null, Halt::json)),
            ("outside", Json::Array(case.outside)),
            ("bindFailures", Json::Array(case.bind_failures)),
            ("flags", Json::Array(Vec::new())),
            ("held", held),
        ]);
        crate::codec::forget_snapshot_bodies();
        crate::codec::forget_long_strings();
        Answer::Ok(vec![("replayed", Json::object(members))])
    }
}

/// engine-ts.mjs `pendingTimers`: the case's timers still pending, in the order set: the recording's name of each,
/// its delay, whether it repeats and the group that set it.
fn pending_timers(case: &Case) -> Vec<Pending> {
    case.timers
        .iter()
        .enumerate()
        .filter(|(_, timer)| timer.pending() || plant::on("runner-pending-keeps-fired"))
        .map(|(at, timer)| {
            // A Map from timer to name filled in naming order: the last name of a timer wins.
            let name = case.timer_names.iter().filter(|(_, index)| *index == at).map(|(name, _)| *name).next_back();
            (name, snapshot(&timer.delay), timer.repeat, timer.group)
        })
        .collect()
}

/// engine-ts.mjs `groupBind`: a bind that names a position in the group (an effect slot, a timer).
fn group_bind(request: &Json) -> bool {
    request.get("timer").is_some() || request.text("slot").is_some_and(|slot| slot.starts_with("effects."))
}

/// The group binds of nested inputs (`during` items), at any depth, added to `binds`.
fn pool_nested(during: &[Json], binds: &mut Vec<Json>) {
    for item in during {
        let Some(step) = item.get("step") else { continue };
        binds.extend(
            step.get("bind")
                .and_then(Json::as_array)
                .unwrap_or_default()
                .iter()
                .filter(|request| group_bind(request))
                .cloned(),
        );
        pool_nested(step.get("during").and_then(Json::as_array).unwrap_or_default(), binds);
    }
}

/// How many inputs are nested in a step's port calls, at any depth.
fn nested_count(message: &Json) -> u32 {
    message
        .get("during")
        .and_then(Json::as_array)
        .unwrap_or_default()
        .iter()
        .map(|item| 1 + item.get("step").map_or(0, nested_count))
        .sum()
}

/// What the runner knows of a unit's ports.
struct Names<'u> {
    family: &'static Family,
    ports: &'u HashMap<String, Str>,
    unordered: &'u HashSet<String>,
    wraps: &'u [String],
    /// Load-time port data by port name (package C8).
    data: &'u HashMap<String, Json>,
}

impl Names<'_> {
    /// engine-ts.mjs `wrapsAnswers`: whether the port a name derives from (a module port's export, the root before
    /// the first `.` or `#` after the module) is listed as wrapping its answers.
    fn wraps(&self, name: &Str) -> bool {
        let text = String::from_utf16_lossy(name);
        // A dynamic import's port (package C32) is named by its specifier, which may hold dots: its root ends at its
        // call.
        if text.starts_with("import:") {
            let root = text.split('#').next().unwrap_or_default();
            return self.wraps.iter().any(|port| port == root);
        }
        let from = if text.starts_with("module:") {
            text.find('#').map_or(0, |at| at + 1)
        } else {
            0
        };
        let root = match text[from..].find(['.', '#']) {
            Some(cut) => &text[..from + cut],
            None => &text[..],
        };
        self.wraps.iter().any(|port| port == root)
    }
}

/// Answers the port calls a module makes while it loads (package C16a; engine-ts.mjs `loadAnswer`): each must be the
/// recording's next load call, of that port (a module port by the port map's name, or a member of a port object a load
/// call answered); its answer rebuilt in one scratch identity scope per call, or what it threw. A read of a global the
/// family lists in `globalsAtLoad`, or of a member of what such a read answered, is the next load call naming that port
/// and key (package C22: `{ port, key, answer }`, engine-ts.mjs `loadReadAnswer`). Anything else a load asks (a clock, a
/// draw, a timer, a read of any other global) fails the open.
struct LoadHost<'u> {
    ports: &'u HashMap<String, Str>,
    calls: &'u [Json],
    next: usize,
    failure: Option<String>,
}

impl LoadHost<'_> {
    fn stop(&mut self, detail: String) -> Halted {
        self.failure.get_or_insert(detail);
        Halted
    }

    fn answer(&mut self, name: &Str) -> Result<Js, Halted> {
        let wanted = String::from_utf16_lossy(name);
        let item = self.calls.get(self.next);
        if plant::on("runner-load-calls-unchecked") {
            self.next += 1;
        } else {
            match item {
                // A load read (package C22) is no call, even of a port of the same name.
                Some(item)
                    if item.get("port").and_then(Json::as_str) == Some(name) && (item.get("key").is_none() || plant::on("runner-load-read-taken-as-call")) =>
                {
                    self.next += 1
                }
                _ => {
                    let recorded = item.map_or_else(|| "none".to_owned(), describe_load_call);
                    let detail = format!(
                        "while its module loaded the Rust port called port {wanted}; the recording's load call {} of {} is {recorded}",
                        self.next + 1,
                        self.calls.len()
                    );
                    return Err(self.stop(detail));
                }
            }
        }
        let Some(item) = item else {
            return Err(self.stop(format!("port {wanted} while the module loaded, past the recording's load calls")));
        };
        let (tree, thrown) = match (item.get("throws"), item.get("answer")) {
            (Some(tree), _) => (tree, true),
            (None, Some(tree)) => (tree, false),
            (None, None) => (&Json::Null, false),
        };
        let value = if item.get("throws").is_none() && item.get("answer").is_none() {
            Value::Undefined
        } else {
            match rebuild(tree, &mut HashMap::new()) {
                Ok(value) => value,
                Err(error) => return Err(self.stop(format!("load call {}: {}", self.next, error.0))),
            }
        };
        Ok(if thrown { Err(value) } else { Ok(value) })
    }

    /// The recording's next load call when it is a read of `key` on `port` (package C22), its answer rebuilt (an
    /// object it names is a port object); `None` when the next load call is anything else.
    fn read(&mut self, port: &str, key: &str) -> Option<Result<Value, Halted>> {
        let item = self.calls.get(self.next)?;
        if item.text("port").as_deref() != Some(port) || item.text("key").as_deref() != Some(key) {
            return None;
        }
        self.next += 1;
        let Some(tree) = item.get("answer") else {
            return Some(Ok(Value::Undefined));
        };
        Some(rebuild(tree, &mut HashMap::new()).map_err(|error| self.stop(format!("load call {}: {}", self.next, error.0))))
    }
}

/// A load call as a refusal names it: `port <name>` for a call, `a read of <port>.<key>` for a load read (package C22).
fn describe_load_call(item: &Json) -> String {
    match (item.text("port"), item.text("key")) {
        (Some(port), Some(key)) => format!("a read of {port}.{key}"),
        (Some(port), None) => format!("port {port}"),
        _ => "none".to_owned(),
    }
}

impl Host for LoadHost<'_> {
    fn port(&mut self, port: &str, _args: &[Value], _jobs: &mut Jobs) -> Result<Js, Halted> {
        let Some(name) = self.ports.get(port).cloned() else {
            return Err(self.stop(format!(
                "the Rust port called {port} while its module loaded, which the port map does not give it"
            )));
        };
        self.answer(&name)
    }

    fn draw(&mut self, source: &str) -> Result<Value, Halted> {
        Err(self.stop(format!("a draw of {source} while the module loaded, which no recording answers")))
    }

    /// A port object whose member the module calls while it loads (package C21: `sessionEvents.onGitRefreshHint(...)`):
    /// the port itself, its member read answered by `port_member` (the next load call or none).
    fn port_object(&mut self, export: &str) -> Result<Value, Halted> {
        let name = self.ports.get(export).cloned().filter(|_| !plant::on("runner-load-port-object-refused"));
        let Some(name) = name else {
            return Err(self.stop(format!("the port object {export} while the module loaded")));
        };
        Ok(Value::Object(Obj::new(Kind::Port(name), Props::default())))
    }

    fn port_member(&mut self, port: &Str, key: &Str) -> Result<Value, Halted> {
        // A member the module reads of what a load read answered (package C22: `process.env`), the next load read.
        if !plant::on("runner-load-member-read-refused")
            && let Some(read) = self.read(&String::from_utf16_lossy(port), &String::from_utf16_lossy(key))
        {
            return read;
        }
        // A member the module calls next is the port function `<port>.<key>` (its call is the load call); any other
        // read of a member is no load call the recorder writes.
        let function: Str = [&port[..], &[u16::from(b'.')], &key[..]].concat().into();
        if self.next >= self.calls.len() && !plant::on("runner-load-calls-unchecked") {
            let detail = format!(
                "the module used {} while it loaded, past the recording's {} load calls",
                String::from_utf16_lossy(&function),
                self.calls.len()
            );
            return Err(self.stop(detail));
        }
        if self.calls.get(self.next).and_then(|item| item.get("port")).and_then(Json::as_str) == Some(&function) {
            return Ok(Value::Object(Obj::new(
                Kind::Function {
                    name: key.clone(),
                    port: Some(function),
                },
                Props::default(),
            )));
        }
        Err(self.stop(format!(
            "a read of {}.{} while the module loaded, which is no load call of the recording",
            String::from_utf16_lossy(port),
            String::from_utf16_lossy(key)
        )))
    }

    fn call_port(&mut self, port: &Str, _args: &[Value], _jobs: &mut Jobs) -> Result<Js, Halted> {
        self.answer(port)
    }

    /// A module port export that is a function (a store hook, package C16c: the session message loader's load reads
    /// `useFeatureFlagsStore.getState()`), as the module holds it; taking it is no load call.
    fn port_function(&mut self, export: &str) -> Result<Value, Halted> {
        let Some(name) = self.ports.get(export).cloned() else {
            return Err(self.stop(format!(
                "the Rust port holds {export} while its module loaded, which the port map does not give it"
            )));
        };
        Ok(Value::Object(Obj::new(
            Kind::Function {
                name: devryan_client_engine::js::s(export),
                port: Some(name),
            },
            Props::default(),
        )))
    }

    /// `function.key` on a port function while the module loads: the port function `<port>.<key>` when the recording's
    /// next load call is a call of it (its call is that load call); `None` (the function's own member) otherwise.
    fn port_function_member(&mut self, port: &Str, key: &Str) -> Option<Value> {
        let function: Str = [&port[..], &[u16::from(b'.')], &key[..]].concat().into();
        let next = self.calls.get(self.next).and_then(|item| item.get("port")).and_then(Json::as_str);
        (next == Some(&function)).then(|| {
            Value::Object(Obj::new(
                Kind::Function {
                    name: key.clone(),
                    port: Some(function),
                },
                Props::default(),
            ))
        })
    }

    fn refuse(&mut self, detail: String) -> Halted {
        self.stop(detail)
    }

    /// A global the module's body reads while it loads (package C22: `window`, `process`): the recording's next load
    /// call when it is a read of that global, else the open fails.
    fn global(&mut self, name: &str) -> Result<Value, Halted> {
        if let Some(read) = self.read("globalThis", name) {
            return read;
        }
        let recorded = self.calls.get(self.next).map_or_else(|| "none".to_owned(), describe_load_call);
        let detail = format!(
            "a read of the global {name} while the module loaded; the recording's load call {} of {} is {recorded}",
            self.next + 1,
            self.calls.len()
        );
        Err(self.stop(detail))
    }

    fn injected(&mut self, _function: &Obj) -> Option<Str> {
        None
    }

    fn clock(&mut self, source: &str, _now: Option<f64>) -> Result<Value, Halted> {
        Err(self.stop(format!("a {source} read while the module loaded, which no recording answers")))
    }

    fn notify(&mut self, _state: &Value, _previous: &Value) -> Result<(), Halted> {
        Err(self.stop("a store notification while the module loaded".into()))
    }

    fn set_timer(&mut self, _callback: &Value, _args: &[Value], _delay: &Value, _repeat: bool) -> Result<Value, Halted> {
        Err(self.stop("a timer set while the module loaded".into()))
    }

    fn clear_timer(&mut self, _handle: &Value) -> Result<(), Halted> {
        Err(self.stop("a timer cleared while the module loaded".into()))
    }
}

/// Runs a unit's load against the recording's load calls (package C16a): every call made in order, none left over, no
/// job left queued; else why the unit cannot open.
fn run_load(instance: &mut dyn Instance, ports: &HashMap<String, Str>, calls: &[Json], engine: promise::Engine) -> Result<(), String> {
    let mut host = LoadHost {
        ports,
        calls,
        next: 0,
        failure: None,
    };
    let mut jobs = Jobs::default();
    jobs.engine = engine;
    let result = {
        let mut ctx = Ctx::new(None, &mut host, &mut jobs);
        instance.load(&mut ctx)
    };
    if let Some(failure) = host.failure {
        return Err(failure);
    }
    if let Err(thrown) = result {
        return Err(format!("the module's load threw {}", describe(&thrown)));
    }
    if !jobs.idle() {
        return Err("the module's load queued a job, which no recording runs".into());
    }
    if host.next != calls.len() && !plant::on("runner-load-calls-unchecked") {
        return Err(format!(
            "the recording's module made {} load calls while it loaded; the Rust port made {}",
            calls.len(),
            host.next
        ));
    }
    Ok(())
}

/// Answers a family's observables from the group's env (the context's host).
struct CaseHost<'c, 'u> {
    case: &'c mut Case,
    names: &'c Names<'u>,
    group: usize,
    /// The step that is open (a halt names it).
    n: u32,
    /// Whether a step is open (package C6: jobs run before a settle input opened make no effect of a step).
    open: bool,
}

/// The job chain of an immediate answer placed `generations` microtasks after its call (engine-ts.mjs `tick`): the
/// last one gives the answer.
fn generations(left: i64, answer: u64) -> devryan_client_engine::ctx::Job {
    Box::new(move |ctx: &mut Ctx<'_>| {
        if left > 1 {
            ctx.queue(generations(left - 1, answer));
            Ok(())
        } else {
            ctx.harness(Harness::Give(answer))
        }
    })
}

impl CaseHost<'_, '_> {
    /// The open step's group and number, after a member opened in a job.
    fn follow_current(&mut self) {
        if let Some(current) = self.case.current {
            self.group = self.case.records[current].group.unwrap_or(0);
            self.n = self.case.records[current].n;
            self.open = true;
        }
    }

    /// An effect is made: a step must be open (engine-ts.mjs halts a port call made while none is).
    fn require_open(&mut self, what: &str) -> Result<(), Halted> {
        if self.open {
            Ok(())
        } else {
            Err(self.halt("unplaced", format!("{what} while no step is open")))
        }
    }

    fn halt(&mut self, check: &'static str, detail: String) -> Halted {
        self.case.halt.get_or_insert(Halt {
            step: Some(self.n),
            check,
            detail,
        });
        Halted
    }

    /// The group's next env item of this kind and name (and member, for a read; clock items passed over: the
    /// family is handed `now`).
    fn take(&mut self, kind: &str, name: &Str, member: Option<&Str>) -> Result<Json, Halted> {
        let group = &mut self.case.groups[self.group];
        let key = if kind == "draw" { "source" } else { "port" };
        let matches = |item: &Json| {
            item.text("kind").as_deref() == Some(kind)
                && item.get(key).and_then(Json::as_str) == Some(name)
                && member.is_none_or(|member| item.get("key").and_then(Json::as_str) == Some(member))
        };
        let unordered = kind == "port" && self.names.unordered.contains(&String::from_utf16_lossy(name));
        if unordered && let Some(at) = (group.env_next..group.env.len()).find(|at| !group.used.contains(at) && matches(&group.env[*at])) {
            group.used.insert(at);
            return Ok(group.env[at].clone());
        }
        while group.env_next < group.env.len() && (group.used.contains(&group.env_next) || group.env[group.env_next].text("kind").as_deref() == Some("clock")) {
            group.env_next += 1;
        }
        if kind == "port" && plant::on("runner-port-answer-skips-one") {
            group.env_next += 1;
        }
        if let Some(next) = group.env.get(group.env_next)
            && matches(next)
        {
            group.env_next += 1;
            return Ok(next.clone());
        }
        let later = (group.env_next + 1..group.env.len()).any(|at| !group.used.contains(&at) && matches(&group.env[at]));
        let next = group.env.get(group.env_next).map_or_else(
            || "nothing".to_owned(),
            |item| {
                let member = item.text("key").map(|key| format!(".{key}")).unwrap_or_default();
                format!(
                    "{} {}{member}",
                    item.text("kind").unwrap_or_default(),
                    item.text("port").or_else(|| item.text("source")).unwrap_or_default()
                )
            },
        );
        let member = member.map(|member| format!(".{}", String::from_utf16_lossy(member))).unwrap_or_default();
        let what = format!("{kind} {}{member}", String::from_utf16_lossy(name));
        Err(if later {
            self.halt(
                "effect-order",
                format!("{what} was asked before its turn; the recording's next effect is {next}"),
            )
        } else {
            self.halt("unanswered", format!("{what} has no recorded answer; the recording's next effect is {next}"))
        })
    }

    /// A port call by the recording's name of the port: the effect (its arguments taken now, bound by its position
    /// in the group), then the env's answer.
    fn call_named(&mut self, name: Str, args: &[Value], jobs: &mut Jobs) -> Result<Js, Halted> {
        self.call_kind("port", name, args, jobs)
    }

    /// A port call (`kind` "port") or a port function's construction (`kind` "new", package C8: engine-ts.mjs
    /// callPort with `isNew`), answered alike from the group's next item of that kind and name.
    fn call_kind(&mut self, kind: &'static str, name: Str, args: &[Value], jobs: &mut Jobs) -> Result<Js, Halted> {
        self.require_open(&format!("{kind} {}", String::from_utf16_lossy(&name)))?;
        self.case.port_calls += 1;
        let list = Value::Object(Obj::array(args.to_vec()));
        let group = self.group;
        let index = self.case.groups[group].effects.len();
        self.case.groups[group].effects.push(Effect {
            kind,
            name_key: "port",
            name: name.clone(),
            call: Some(self.case.port_calls),
            args: Some(snapshot(&list)),
            key: None,
            answer: None,
            throws: None,
            value: None,
            state: None,
            previous: None,
            timer: None,
            delay: None,
            repeat: None,
            handle: None,
            earlier: false,
            step: None,
            outcome: None,
            functions: None,
        });
        let binds = self.case.groups[group].binds.clone();
        let n = self.n;
        let position = if plant::on("runner-effect-bind-next-index") { index + 1 } else { index };
        bind_slot(self.case, Some(n), &format!("effects.{position}.args"), &list, &binds);
        let item = self.take(kind, &name, None)?;
        // What the test did inside this call (a stub calling back into the family) is delivered before it answers.
        if let Some(call) = item.integer("call")
            && !plant::on("runner-nested-skipped")
        {
            self.deliver_nested(call, jobs)?;
        }
        if let Some(thrown) = item.get("throws") {
            let thrown = self.rebuild(thrown)?;
            self.case.groups[group].effects[index].throws = Some(snapshot(&thrown));
            return Ok(Err(thrown));
        }
        let answer = item.get("answer").cloned().unwrap_or(Json::Null);
        // A promise answer (package C6, engine-ts.mjs callPort) settles later, by an input of its own (`settle`, naming
        // the call by the recording's number); it may be named (an id node) when the case reaches it again.
        let promise_node = |node: &Json| node.is_tag("promise") && matches!(node, Json::Object(members) if members.len() == 1);
        let named = if answer.is_tag("id") && answer.get("value").is_some_and(promise_node) {
            answer.integer("n")
        } else {
            None
        };
        if promise_node(&answer) || named.is_some() {
            let made = self.promise_answer(&name, &item, named, jobs)?;
            self.case.groups[group].effects[index].answer = Some(snapshot(&Value::Object(made.clone())));
            return Ok(Ok(Value::Object(made)));
        }
        let answer = self.rebuild(&answer)?;
        self.case.groups[group].effects[index].answer = Some(snapshot(&answer));
        Ok(Ok(answer))
    }

    /// A port call answered with a promise: the port's own promise (for a port that wraps its answers, the one the
    /// module holds a microtask later), the engine's opening reaction on it first, the call deferred until a settle
    /// input names it; an immediate answer waiting for this call is given now (generation 0) or after its
    /// generations.
    fn promise_answer(&mut self, name: &Str, item: &Json, named: Option<i64>, jobs: &mut Jobs) -> Result<Obj, Halted> {
        let raw = promise::new_promise();
        // A port that wraps its answers hands the module the port's promise a microtask later (engine-ts.mjs
        // `wrapsAnswers`, package C8): `raw.then(value => value, reason => { throw reason })`, one reaction whose
        // derived promise is what the module holds, names and awaits; the settle input settles `raw`.
        let made = if self.names.wraps(name) && !plant::on("runner-wrapped-answer-unwrapped") {
            promise::then(jobs, &raw, None, None)
        } else {
            raw.clone()
        };
        self.case.answers += 1;
        let answer = self.case.answers;
        self.case.openers.insert(answer, None);
        promise::react(
            jobs,
            &made,
            Box::new(move |ctx: &mut Ctx<'_>, _: promise::Outcome| ctx.harness(Harness::Open(answer))),
        );
        let key = item.integer("call").unwrap_or(i64::from(self.case.port_calls));
        self.case.deferred.insert(key, (raw, answer));
        if let Some(n) = named {
            self.case.bound.bind(n, &made);
        }
        if let Some(member) = self.case.immediates.remove(&key) {
            let count = self.case.records[member].given.integer("immediate").unwrap_or(0);
            let count = if plant::on("runner-immediate-one-generation-late") {
                count + 1
            } else {
                count
            };
            if count <= 0 {
                give(self.case, jobs, member, answer);
                if self.case.halt.is_some() {
                    return Err(Halted);
                }
            } else {
                self.case.gives.insert(answer, member);
                jobs.queue(generations(count, answer));
            }
        }
        Ok(made)
    }

    /// engine-ts.mjs `deliverNested`: the inputs the test made inside this port call of the open step (`during`: a
    /// stub calling back into the family), each delivered synchronously inside the call before it answers, as a step
    /// of its own in the open step's group, numbered right after the step that holds it (package C7). Only engine code
    /// a step handed out (a function this engine made, which runs without the unit) is called so; an export, a
    /// function the unit keeps, an entry with injected ports or another kind of input needs the unit, which a port
    /// call cannot reach, and halts the case `unplaced`, unless the unit is a re-entrant store unit (package C21b,
    /// `nested_call`).
    fn deliver_nested(&mut self, call: i64, jobs: &mut Jobs) -> Result<(), Halted> {
        let Some(outer) = self.case.records.iter().position(|record| record.n == self.n) else {
            return Ok(());
        };
        let items: Vec<Json> = self.case.records[outer]
            .during
            .iter()
            .filter(|item| item.integer("call") == Some(call))
            .cloned()
            .collect();
        for item in items {
            let step = item.get("step").cloned().unwrap_or(Json::Null);
            if let Err(error) = add_strings(&mut self.case.strings, step.get("strings")) {
                return Err(self.halt("rebuild", error));
            }
            let given = match expand(step.get("input").unwrap_or(&Json::Null), &self.case.strings) {
                Ok(given) => given,
                Err(error) => return Err(self.halt("rebuild", error)),
            };
            let echo: Vec<(&'static str, Json)> = ["kind", "entry", "now", "id", "port", "call", "outcome"]
                .into_iter()
                .filter_map(|key| given.get(key).map(|value| (key, value.clone())))
                .collect();
            let n = self.case.records[outer].next_nested + u32::from(plant::on("runner-nested-numbered-late"));
            self.case.records[outer].next_nested += 1 + nested_count(&step);
            let (delivery, at) = (self.case.records[outer].delivery, self.case.records[outer].index);
            let opened_at = self.case.groups[self.group].effects.len();
            self.case.records.push(Record {
                n,
                echo,
                given,
                packed: None,
                env: Vec::new(),
                bind: step.get("bind").and_then(Json::as_array).map(<[Json]>::to_vec).unwrap_or_default(),
                together: false,
                during: step.get("during").and_then(Json::as_array).map(<[Json]>::to_vec).unwrap_or_default(),
                next_nested: n + 1,
                group: Some(self.group),
                opened_at: Some(opened_at),
                returned_at: None,
                args: None,
                target: None,
                returns: None,
                throws: None,
                after: None,
                changes: None,
                state: None,
                state_changes: None,
                value: None,
                delivery,
                index: at,
                immediate_member: false,
                delivered: true,
                opened: true,
                scheduled: true,
                syncing: false,
                next_now: None,
                then_deliver: None,
                waiting: false,
                trailing: None,
            });
            let index = self.case.records.len() - 1;
            let saved = (self.n, self.case.current);
            self.n = n;
            self.case.current = Some(index);
            let delivered = self.nested_call(index, jobs);
            self.n = saved.0;
            self.case.current = saved.1;
            delivered?;
        }
        Ok(())
    }

    /// A nested input's synchronous part: a call of engine code a step handed out, by its name.
    fn nested_call(&mut self, index: usize, jobs: &mut Jobs) -> Result<(), Halted> {
        let n = self.n;
        // A re-entrant store unit (package C21b): the nested input is delivered to the unit as any step of a store
        // family is (its returns, `after`, state and change set), through another handle on it, while the outer
        // call still runs.
        if let Some(mut store) = self.case.reentry.as_ref().and_then(|store| store.reentry()) {
            deliver_store(self.names.family, &mut *store, self.names, self.case, jobs, index);
            if plant::on("runner-nested-store-unstated") {
                self.case.records[index].state = None;
                self.case.records[index].state_changes = None;
            }
            return if self.case.halt.is_some() { Err(Halted) } else { Ok(()) };
        }
        let given = given_of(&self.case.records[index]);
        let kind = given.text("kind").unwrap_or_default();
        let entry = given.text("entry").unwrap_or_default();
        if kind == "callback" && !plant::on("runner-nested-callback-refused") {
            return self.nested_callback(index, &given, jobs);
        }
        if kind != "call" {
            return Err(self.refuse(format!("an input of kind {kind} nested in a port call, which the Rust runner does not deliver")));
        }
        let family = self.names.family;
        if family.exports.contains(&entry.as_str()) || family.injected.iter().any(|item| injected_for(item, &entry)) {
            return Err(self.refuse(format!(
                "call {entry} nested in a port call, which needs the unit (an export, or an entry with injected ports)"
            )));
        }
        let function = match resolve_entry(self.case, None, &entry, &mut |_: &Obj, _: &str| None) {
            Some(Value::Object(function)) if matches!(function.borrow().kind, Kind::Closure { .. }) => function,
            _ => {
                return Err(self.refuse(format!("call {entry} nested in a port call names no function this engine made and handed out")));
            }
        };
        let args = self.rebuild(given.get("args").unwrap_or(&Json::Array(Vec::new())))?;
        let list = match &args {
            Value::Object(array) if array.is_array() => match array.elements() {
                Some(Ok(list)) => list,
                _ => return Err(self.refuse("the arguments are no list the engine can visit".into())),
            },
            _ => return Err(self.halt("rebuild", "the arguments are not a list".into())),
        };
        self.case.records[index].args = Some(snapshot(&args));
        let now = given.get("now").and_then(Json::as_f64);
        let result = {
            let mut ctx = Ctx::new(now, self, jobs);
            ctx.call(&Value::Object(function), &list, &entry)
        };
        if self.case.halt.is_some() {
            return Err(Halted);
        }
        let group = self.group;
        self.case.records[index].returned_at = Some(self.case.groups[group].effects.len());
        let bind = self.case.records[index].bind.clone();
        if !plant::on("runner-nested-settled-unobserved") {
            observe_settlement(jobs, &result, n);
        }
        match result {
            Ok(value) => {
                self.case.records[index].returns = Some(snapshot(&value));
                bind_slot(self.case, Some(n), "returns", &value, &bind);
            }
            Err(thrown) => {
                self.case.records[index].throws = Some(snapshot(&thrown));
                bind_slot(self.case, Some(n), "throws", &thrown, &bind);
            }
        }
        let after = Value::Object(Obj::array(list));
        self.case.records[index].after = Some(snapshot(&after));
        bind_slot(self.case, Some(n), "after", &after, &bind);
        Ok(())
    }

    /// A callback nested in a port call (package C8, engine-ts.mjs `deliverNested` → `deliverCallback`: a stream's
    /// generator calling the handler the engine handed the SDK): the function this engine made that the recording
    /// names by identity, called with the test's arguments inside the port call; its `args`, `target`, `returnedAt`
    /// and `returns` or `throws`. A target this engine did not make is not called (`rebuild`, as engine-ts.mjs).
    fn nested_callback(&mut self, index: usize, given: &Json, jobs: &mut Jobs) -> Result<(), Halted> {
        let n = self.n;
        let target = match self.rebuild(given.get("target").unwrap_or(&Json::Null))? {
            Value::Object(function) if matches!(function.borrow().kind, Kind::Closure { .. }) => function,
            _ => return Err(self.halt("rebuild", "the callback the test called is no function this engine handed a port".into())),
        };
        let args = self.rebuild(given.get("args").unwrap_or(&Json::Array(Vec::new())))?;
        let list = match &args {
            Value::Object(array) if array.is_array() => match array.elements() {
                Some(Ok(list)) => list,
                _ => return Err(self.refuse("the arguments are no list the engine can visit".into())),
            },
            _ => return Err(self.halt("rebuild", "the arguments are not a list".into())),
        };
        self.case.records[index].args = Some(snapshot(&args));
        self.case.records[index].target = Some(snapshot(&Value::Object(target.clone())));
        let now = given.get("now").and_then(Json::as_f64);
        let result = {
            let mut ctx = Ctx::new(now, self, jobs);
            ctx.call(&Value::Object(target), &list, "callback")
        };
        if self.case.halt.is_some() {
            return Err(Halted);
        }
        let group = self.group;
        self.case.records[index].returned_at = Some(self.case.groups[group].effects.len());
        let bind = self.case.records[index].bind.clone();
        match result {
            Ok(value) => {
                self.case.records[index].returns = Some(snapshot(&value));
                bind_slot(self.case, Some(n), "returns", &value, &bind);
            }
            Err(thrown) => {
                self.case.records[index].throws = Some(snapshot(&thrown));
                bind_slot(self.case, Some(n), "throws", &thrown, &bind);
            }
        }
        Ok(())
    }

    /// engine-ts.mjs `envHolds`: whether the group's env, from its next item on, still holds a call or `new` of the
    /// port `name` not taken yet.
    fn env_holds(&self, name: &Str) -> bool {
        let group = &self.case.groups[self.group];
        (group.env_next..group.env.len()).any(|at| {
            let item = &group.env[at];
            !group.used.contains(&at) && matches!(item.text("kind").as_deref(), Some("port" | "new")) && item.get("port").and_then(Json::as_str) == Some(name)
        })
    }

    fn rebuild(&mut self, tree: &Json) -> Result<Value, Halted> {
        match rebuild(tree, &mut self.case.bound) {
            Ok(value) => Ok(value),
            Err(error) => Err(self.halt("rebuild", error.0)),
        }
    }
}

impl Host for CaseHost<'_, '_> {
    fn port(&mut self, port: &str, args: &[Value], jobs: &mut Jobs) -> Result<Js, Halted> {
        let Some(name) = self.names.ports.get(port).cloned() else {
            return Err(self.halt("unplaced", format!("the Rust port called {port}, which the port map does not give it")));
        };
        self.call_named(name, args, jobs)
    }

    fn port_object(&mut self, export: &str) -> Result<Value, Halted> {
        let Some(name) = self.names.ports.get(export).cloned() else {
            return Err(self.halt("unplaced", format!("the Rust port holds {export}, which the port map does not give it")));
        };
        // The TypeScript engine's module port object is one per unit; no family hands it to a slot, so a fresh
        // object of that name is the same to every observer.
        Ok(Value::Object(Obj::new(Kind::Port(name), Props::default())))
    }

    fn port_keys(&mut self, port: &Str) -> Result<Vec<Str>, Halted> {
        self.require_open("a port object's keys")?;
        // engine-ts.mjs portObjectStub ownKeys (package C16c): the group's next `keys` answer of this port.
        let item = self.take("keys", port, None)?;
        let value = match item.get("value") {
            Some(tree) => self.rebuild(tree)?,
            None => Value::Undefined,
        };
        let keys: Option<Vec<Str>> = match &value {
            Value::Object(list) => {
                let data = list.borrow();
                match &data.kind {
                    Kind::Array { elements, .. } => elements
                        .present()
                        .map(|(_, item)| match item {
                            Value::String(key) => Some(key.clone()),
                            _ => None,
                        })
                        .collect(),
                    _ => None,
                }
            }
            _ => None,
        };
        let Some(keys) = keys else {
            return Err(self.halt("unplaced", format!("the keys of {} are no list of strings", String::from_utf16_lossy(port))));
        };
        let functions: Option<Vec<Str>> = item
            .get("functions")
            .map(|list| list.as_array().unwrap_or_default().iter().filter_map(|key| key.as_str().cloned()).collect());
        self.case.listed_functions.insert(port.clone(), functions.iter().flatten().cloned().collect());
        if !plant::on("runner-keys-unrecorded") {
            let group = self.group;
            let mut effect = Effect::bare("keys");
            effect.name_key = "port";
            effect.name = port.clone();
            effect.value = Some(snapshot(&value));
            effect.functions = functions;
            self.case.groups[group].effects.push(effect);
        }
        Ok(keys)
    }

    fn port_member(&mut self, port: &Str, key: &Str) -> Result<Value, Halted> {
        self.require_open("a port object's member")?;
        // engine-ts.mjs portObjectStub: the first unused env item from the group's next one that reads this member
        // or calls `<port>.<key>` decides; a call makes the member a port function (its call is the effect).
        let function: Str = [&port[..], &[u16::from(b'.')], &key[..]].concat().into();
        let group = &self.case.groups[self.group];
        let is = |item: &Json, kind: &str, name: &Str, member: Option<&Str>| {
            item.text("kind").as_deref() == Some(kind)
                && item.get("port").and_then(Json::as_str) == Some(name)
                && member.is_none_or(|member| item.get("key").and_then(Json::as_str) == Some(member))
        };
        let found = (group.env_next..group.env.len())
            .filter(|at| !group.used.contains(at))
            .map(|at| &group.env[at])
            .find(|item| is(item, "read", port, Some(key)) || is(item, "port", &function, None))
            .map(|item| item.text("kind").as_deref() == Some("port"));
        // A function member a `keys` answer named, which the group neither reads nor calls (a spread's copy of it;
        // package C16c).
        let listed = !plant::on("runner-keys-functions-ignored") && self.case.listed_functions.get(port).is_some_and(|keys| keys.contains(key));
        let called = !plant::on("runner-port-member-always-read") && found.unwrap_or(listed);
        if called {
            return Ok(Value::Object(Obj::new(
                Kind::Function {
                    name: key.clone(),
                    port: Some(function),
                },
                Props::default(),
            )));
        }
        let item = self.take("read", port, Some(key))?;
        let value = match item.get("value") {
            None => Value::Undefined,
            // The recording's object identities hold for a read's value too (an `id` the case holds is that object).
            Some(tree) if plant::on("runner-read-identity-lost") => match rebuild(tree, &mut HashMap::new()) {
                Ok(value) => value,
                Err(error) => return Err(self.halt("rebuild", error.0)),
            },
            Some(tree) => self.rebuild(tree)?,
        };
        if !plant::on("runner-read-unrecorded") {
            let group = self.group;
            self.case.groups[group].effects.push(Effect {
                kind: "read",
                name_key: "port",
                name: port.clone(),
                call: None,
                args: None,
                key: Some(snapshot(&Value::String(key.clone()))),
                answer: None,
                throws: None,
                value: Some(snapshot(&value)),
                state: None,
                previous: None,
                timer: None,
                delay: None,
                repeat: None,
                handle: None,
                earlier: false,
                step: None,
                outcome: None,
                functions: None,
            });
        }
        Ok(value)
    }

    fn call_port(&mut self, port: &Str, args: &[Value], jobs: &mut Jobs) -> Result<Js, Halted> {
        self.call_named(port.clone(), args, jobs)
    }

    fn harness(&mut self, event: Harness, jobs: &mut Jobs) -> Result<(), Halted> {
        match event {
            // engine-ts.mjs `opening`: the settle input that settled this answer opens.
            Harness::Open(answer) => {
                if let Some(Some(member)) = self.case.openers.get(&answer).copied() {
                    open_member(self.case, jobs, member);
                    self.follow_current();
                }
            }
            Harness::Give(answer) => {
                if let Some(member) = self.case.gives.remove(&answer) {
                    give(self.case, jobs, member, answer);
                }
            }
            // engine-ts.mjs deliverCall's reaction: a `settled` effect of the step open now, its value bound by its
            // place in the group; with no step open, a note outside.
            Harness::Settled { step, outcome } => {
                if !self.open {
                    self.case.outside.push(Json::object(vec![("what", Json::str("settled"))]));
                    return Ok(());
                }
                let (kind, value) = match outcome {
                    Ok(value) => ("fulfilled", value),
                    Err(reason) => ("rejected", reason),
                };
                let value = if plant::on("runner-settled-value-dropped") { Value::Undefined } else { value };
                let group = self.group;
                let index = self.case.groups[group].effects.len();
                let mut effect = Effect::bare("settled");
                effect.step = Some(step);
                effect.outcome = Some(kind);
                effect.value = Some(snapshot(&value));
                self.case.groups[group].effects.push(effect);
                let binds = self.case.groups[group].binds.clone();
                let n = self.n;
                bind_slot(self.case, Some(n), &format!("effects.{index}.value"), &value, &binds);
            }
        }
        if self.case.halt.is_some() { Err(Halted) } else { Ok(()) }
    }

    fn refuse(&mut self, detail: String) -> Halted {
        self.halt("unplaced", detail)
    }

    fn global(&mut self, name: &str) -> Result<Value, Halted> {
        self.require_open(&format!("a read of the global {name}"))?;
        // engine-ts.mjs readGlobal: the group's next read of the port `globalThis` with this key, its value rebuilt in
        // the case's scope, a `read` effect whose value is bound by its place in the group.
        let key = devryan_client_engine::js::s(name);
        let item = self.take("read", &devryan_client_engine::js::s("globalThis"), Some(&key))?;
        let value = match item.get("value") {
            None => Value::Undefined,
            Some(tree) => self.rebuild(tree)?,
        };
        if plant::on("runner-global-read-unrecorded") {
            // The planted difference: the global is answered but its read is no effect.
            return Ok(value);
        }
        let group = self.group;
        let index = self.case.groups[group].effects.len();
        let mut effect = Effect::bare("read");
        effect.name_key = "port";
        effect.name = devryan_client_engine::js::s("globalThis");
        effect.key = Some(snapshot(&Value::String(key)));
        effect.value = Some(snapshot(&value));
        self.case.groups[group].effects.push(effect);
        let binds = self.case.groups[group].binds.clone();
        let n = self.n;
        bind_slot(self.case, Some(n), &format!("effects.{index}.value"), &value, &binds);
        Ok(value)
    }

    fn construct_port(&mut self, port: &Str, args: &[Value], jobs: &mut Jobs) -> Result<Js, Halted> {
        let kind = if plant::on("runner-new-as-port-call") { "port" } else { "new" };
        self.call_kind(kind, port.clone(), args, jobs)
    }

    fn set_member(&mut self, port: &Str, key: &Str, value: &Value) -> Result<(), Halted> {
        self.require_open("a write of a port object's member")?;
        // engine-ts.mjs portObjectStub `set`: a `set` effect (no answer is taken); the value written is bound by its
        // place in the group, so a later callback input names the very function the engine wrote.
        if plant::on("runner-set-null-skipped") && matches!(value, Value::Null) {
            // The planted difference: writing `null` makes no effect.
            return Ok(());
        }
        let group = self.group;
        let index = self.case.groups[group].effects.len();
        let mut effect = Effect::bare("set");
        effect.name_key = "port";
        effect.name = port.clone();
        effect.key = Some(snapshot(&Value::String(key.clone())));
        effect.value = Some(snapshot(value));
        self.case.groups[group].effects.push(effect);
        let binds = self.case.groups[group].binds.clone();
        let n = self.n;
        bind_slot(self.case, Some(n), &format!("effects.{index}.value"), value, &binds);
        Ok(())
    }

    fn port_symbol(&mut self, port: &Str, symbol: &str) -> Result<Value, Halted> {
        self.require_open("a port object's symbol member")?;
        // engine-ts.mjs portObjectStub: a symbol member is the port function `<port>.Symbol(Symbol.<symbol>)` when the
        // group still holds a call of it, else the runtime's own read (`undefined`); no effect either way.
        let function: Str = [&port[..], &devryan_client_engine::js::s(&format!(".Symbol(Symbol.{symbol})"))[..]]
            .concat()
            .into();
        if self.env_holds(&function) {
            return Ok(Value::Object(Obj::new(
                Kind::Function {
                    name: devryan_client_engine::js::s(""),
                    port: Some(function),
                },
                Props::default(),
            )));
        }
        Ok(Value::Undefined)
    }

    fn port_function_member(&mut self, port: &Str, key: &Str) -> Option<Value> {
        // engine-ts.mjs portFunctionStub: `<port>.<key>` is a port function when the group still holds a call of it.
        let function: Str = [&port[..], &[u16::from(b'.')], &key[..]].concat().into();
        self.env_holds(&function).then(|| {
            Value::Object(Obj::new(
                Kind::Function {
                    name: key.clone(),
                    port: Some(function),
                },
                Props::default(),
            ))
        })
    }

    fn port_function(&mut self, export: &str) -> Result<Value, Halted> {
        let Some(name) = self.names.ports.get(export).cloned() else {
            return Err(self.halt("unplaced", format!("the Rust port holds {export}, which the port map does not give it")));
        };
        Ok(Value::Object(Obj::new(
            Kind::Function {
                name: devryan_client_engine::js::s(export),
                port: Some(name),
            },
            Props::default(),
        )))
    }

    fn port_data(&mut self, export: &str) -> Result<Value, Halted> {
        let Some(name) = self.names.ports.get(export).cloned() else {
            return Err(self.halt("unplaced", format!("the Rust port reads {export}, which the port map does not give it")));
        };
        // engine-ts.mjs `portExport`: a data export is the value the recording's module exported; without it the
        // TypeScript engine would hand its own load's draw, which this runner does not make.
        let Some(tree) = self.names.data.get(&String::from_utf16_lossy(&name)).cloned() else {
            return Err(self.halt(
                "unplaced",
                format!("the recording gives no load-time value of the data port {export}, which the Rust runner does not draw"),
            ));
        };
        if plant::on("runner-port-data-ignored") {
            return Ok(Value::str("00000000-0000-4000-8000-000000000000"));
        }
        match rebuild(&tree, &mut HashMap::new()) {
            Ok(value) => Ok(value),
            Err(error) => Err(self.halt("rebuild", error.0)),
        }
    }

    fn injected(&mut self, function: &Obj) -> Option<Str> {
        self.case.injected.get(&function.id()).cloned()
    }

    fn clock(&mut self, source: &str, now: Option<f64>) -> Result<Value, Halted> {
        self.require_open("a clock read")?;
        // engine-ts.mjs readClock takes the group's next clock item of that source; the other answers pass clock items
        // over, so the first one of this source not yet taken is that one. A read the recording does not hold (the
        // Rust reads where the TypeScript did not) gets the step's time, and its effect is still made, so the
        // recording's effect list tells it apart.
        let name: Str = source.encode_utf16().collect::<Vec<u16>>().into();
        let group = &mut self.case.groups[self.group];
        let found = (0..group.env.len()).find(|at| {
            !group.used.contains(at)
                && group.env[*at].text("kind").as_deref() == Some("clock")
                && group.env[*at].get("source").and_then(Json::as_str) == Some(&name)
        });
        let value = match found {
            Some(at) if !plant::on("runner-clock-step-now") => {
                group.used.insert(at);
                let tree = group.env[at].get("value").cloned().unwrap_or(Json::Null);
                self.rebuild(&tree)?
            }
            Some(at) => {
                group.used.insert(at);
                Value::Number(now.unwrap_or(f64::NAN))
            }
            None => Value::Number(now.unwrap_or(f64::NAN)),
        };
        if !plant::on("runner-clock-unrecorded") {
            let group = self.group;
            self.case.groups[group].effects.push(Effect {
                kind: "clock",
                name_key: "source",
                name,
                call: None,
                args: None,
                key: None,
                answer: None,
                throws: None,
                value: Some(snapshot(&value)),
                state: None,
                previous: None,
                timer: None,
                delay: None,
                repeat: None,
                handle: None,
                earlier: false,
                step: None,
                outcome: None,
                functions: None,
            });
        }
        Ok(value)
    }

    fn notify(&mut self, state: &Value, previous: &Value) -> Result<(), Halted> {
        self.require_open("a notification")?;
        // engine-ts.mjs's own listener: a `notify` effect of the open step's group; what the store notified with is
        // bound where the recording first names it (`effects.<i>.state`, `.previous`).
        let group = self.group;
        let index = self.case.groups[group].effects.len();
        self.case.groups[group].effects.push(Effect {
            kind: "notify",
            name_key: "",
            name: devryan_client_engine::js::s(""),
            call: None,
            args: None,
            key: None,
            answer: None,
            throws: None,
            value: None,
            state: Some(snapshot(state)),
            previous: Some(snapshot(previous)),
            timer: None,
            delay: None,
            repeat: None,
            handle: None,
            earlier: false,
            step: None,
            outcome: None,
            functions: None,
        });
        let binds = if plant::on("runner-notify-state-unbound") {
            Vec::new()
        } else {
            self.case.groups[group].binds.clone()
        };
        let n = self.n;
        bind_slot(self.case, Some(n), &format!("effects.{index}.state"), state, &binds);
        bind_slot(self.case, Some(n), &format!("effects.{index}.previous"), previous, &binds);
        Ok(())
    }

    fn set_timer(&mut self, callback: &Value, args: &[Value], delay: &Value, repeat: bool) -> Result<Value, Halted> {
        self.require_open("a timer")?;
        // engine-ts.mjs setTimer: the case's next id, a Timeout handle (a class instance with no own data), the
        // recording's name of the group's index-th timer from its bind, and the `timer.set` effect.
        let handle = Obj::new(
            Kind::Object(devryan_client_engine::js::Proto::Class(Some(devryan_client_engine::js::s("Timeout")))),
            Props::default(),
        );
        let group = self.group;
        let at = self.case.timers.len();
        self.case.timers.push(Timer {
            callback: callback.clone(),
            args: args.to_vec(),
            delay: delay.clone(),
            repeat,
            cleared: false,
            fired: 0,
            group: group + 1,
        });
        self.case.handles.insert(handle.id(), (self.case.ordinal, at));
        let index = self.case.groups[group].timer_sets;
        self.case.groups[group].timer_sets += 1;
        let request = self.case.groups[group]
            .binds
            .iter()
            .find(|request| request.get("timer").is_some() && request.integer("index") == Some(index as i64));
        let named = request.and_then(|request| request.integer("timer"));
        // A handle the test's own setTimeout answered in the recording (package C33, engine-ts.mjs setTimer): this
        // timer's set hands that value back, and a clear of it names this timer.
        let given = request.and_then(|request| match request.get("handle") {
            Some(Json::Number(number)) => Some(Value::Number(*number)),
            Some(Json::String(text)) => Some(Value::String(text.clone())),
            _ => None,
        });
        if let Some(name) = named
            && !plant::on("runner-timer-unnamed")
            && !self.case.timer_names.iter().any(|(known, _)| *known == name)
        {
            self.case.timer_names.push((name, at));
        }
        let mut effect = Effect::bare("timer.set");
        effect.timer = Some(Some(at as u32 + 1));
        effect.delay = Some(snapshot(delay));
        effect.repeat = Some(repeat);
        let handed = match given {
            Some(value) if !plant::on("runner-timer-handle-ignored") => {
                effect.handle = Some(snapshot(&value));
                let ordinal = self.case.ordinal;
                self.case.primitive_handles.push((value.clone(), (ordinal, at)));
                value
            }
            _ => Value::Object(handle),
        };
        self.case.groups[group].effects.push(effect);
        Ok(handed)
    }

    fn clear_timer(&mut self, handle: &Value) -> Result<(), Halted> {
        self.require_open("a timer's clear")?;
        // engine-ts.mjs clearTimer: a handle of this case's timer names it; any other (the test's, one rebuilt from the
        // recording, one of an earlier case) is named by itself.
        let known = match handle {
            Value::Object(object) => self.case.handles.get(&object.id()).copied(),
            Value::Number(_) | Value::String(_) => self
                .case
                .primitive_handles
                .iter()
                .rev()
                .find(|(given, _)| devryan_client_engine::js::strict_equals(given, handle))
                .map(|(_, known)| *known),
            _ => None,
        };
        let mut effect = Effect::bare("timer.clear");
        match known {
            Some((ordinal, at)) if ordinal == self.case.ordinal => {
                if !plant::on("runner-timer-clear-ignored") {
                    self.case.timers[at].cleared = true;
                }
                effect.timer = Some(Some(at as u32 + 1));
            }
            Some(_) => {
                effect.timer = Some(None);
                effect.handle = Some(snapshot(handle));
                effect.earlier = true;
            }
            None => {
                effect.timer = Some(None);
                effect.handle = Some(snapshot(handle));
            }
        }
        let group = self.group;
        self.case.groups[group].effects.push(effect);
        Ok(())
    }

    fn draw(&mut self, source: &str) -> Result<Value, Halted> {
        self.require_open("a draw")?;
        let name: Str = source.encode_utf16().collect::<Vec<u16>>().into();
        let item = self.take("draw", &name, None)?;
        let value = self.rebuild(item.get("value").unwrap_or(&Json::Null))?;
        let group = self.group;
        self.case.groups[group].effects.push(Effect {
            kind: "draw",
            name_key: "source",
            name,
            call: None,
            args: None,
            key: None,
            answer: None,
            throws: None,
            value: Some(snapshot(&value)),
            state: None,
            previous: None,
            timer: None,
            delay: None,
            repeat: None,
            handle: None,
            earlier: false,
            step: None,
            outcome: None,
            functions: None,
        });
        Ok(value)
    }
}

/// Runs the delivery's continuations to quiescence; what they throw uncaught is the case's `outside`.
fn run_jobs(names: &Names<'_>, case: &mut Case, jobs: &mut Jobs, member: usize) {
    // The jobs' effects are the open step's (package C6: a settle input opens in one of them).
    let open = case.current;
    let at = open.unwrap_or(member);
    let n = case.records[at].n;
    let group = case.records[at].group.unwrap_or(0);
    let now = case.records[at].given.get("now").and_then(Json::as_f64);
    let quiet = {
        let mut host = CaseHost {
            case,
            names,
            group,
            n,
            open: open.is_some(),
        };
        jobs.run(now, &mut host)
    };
    for thrown in jobs.take_uncaught() {
        case.outside.push(Json::object(vec![(
            "what",
            Json::String(format!("uncaught {}", describe(&thrown)).encode_utf16().collect::<Vec<u16>>().into()),
        )]));
    }
    if quiet == Quiet::Paused {
        // An input is delivered inside the job that just ran (package C13); the queue runs on after it.
        return;
    }
    if quiet == Quiet::Endless {
        case.halt.get_or_insert(Halt {
            step: Some(n),
            check: "quiescence",
            detail: format!("the step was still running after {} jobs", devryan_client_engine::ctx::JOB_LIMIT),
        });
    }
    // A rejection nothing handled once the jobs ran out: the TypeScript engine notes it where the host reports it,
    // which this runner does not place.
    let unhandled = jobs.take_unhandled();
    if let Some(reason) = unhandled.first()
        && case.halt.is_none()
    {
        case.halt = Some(Halt {
            step: Some(n),
            check: "unplaced",
            detail: format!(
                "a promise rejection nothing handled ({}), which the Rust runner does not place",
                describe(reason)
            ),
        });
    }
}

/// `name: message` of a thrown value, as the TypeScript engine describes what a job threw.
fn describe(thrown: &Value) -> String {
    let name = devryan_client_engine::js::get_opt(thrown, "name");
    let message = devryan_client_engine::js::get_opt(thrown, "message");
    let text = |value: &Value| devryan_client_engine::js::to_string(value).map_or_else(|_| "?".to_owned(), |text| String::from_utf16_lossy(&text));
    match thrown {
        Value::Object(_) => format!("{}: {}", text(&name), text(&message)),
        other => format!("{}: {}", devryan_client_engine::js::type_of(other), text(other)),
    }
}

/// What delivering a member's synchronous part needs besides the case: the family, its unit, the port map's drafts
/// and the unit's port names.
struct Sync<'s, 'u> {
    family: &'static Family,
    instance: &'s mut dyn Instance,
    drafts: &'s HashMap<String, usize>,
    names: &'s Names<'u>,
}

/// engine-ts.mjs `deliverMember`: a member of a delivery is delivered (an immediate answer is its call's to deliver):
/// a settle input settles its promise (it opens at that promise's first reaction); any other input opens, runs its
/// synchronous part, and then delivers what came right after it (a member together with it, or an immediate answer
/// whose generations ran out before it opened).
fn deliver_member(sync: &mut Sync<'_, '_>, case: &mut Case, jobs: &mut Jobs, index: usize) {
    if case.halt.is_some() || case.records[index].immediate_member {
        return;
    }
    case.records[index].delivered = true;
    if case.records[index].given.text("kind").as_deref() == Some("settle") {
        deliver_settle(case, jobs, index);
        return;
    }
    case.records[index].syncing = true;
    open_member(case, jobs, index);
    deliver(sync.family, &mut *sync.instance, sync.drafts, sync.names, case, jobs, index);
    case.records[index].syncing = false;
    match case.records[index].next_now.take() {
        Some(Next::Settle(waiting)) => {
            let call = case.records[waiting].given.integer("call");
            if call.is_some_and(|call| case.deferred.contains_key(&call)) {
                deliver_settle(case, jobs, waiting);
            }
        }
        Some(Next::Member(next)) => deliver_member(sync, case, jobs, next),
        None => {}
    }
}

/// engine-ts.mjs `openMember`: where the member opened in its group's effects; it becomes the open step unless a later
/// member of its delivery opened already; then what comes after it is scheduled.
fn open_member(case: &mut Case, jobs: &mut Jobs, index: usize) {
    let group = case.records[index].group.unwrap_or(0);
    if case.records[index].opened_at.is_none() {
        case.records[index].opened_at = Some(case.groups[group].effects.len());
    }
    let delivery = case.records[index].delivery;
    let opened = case.delivery_opened[delivery];
    if opened.is_none_or(|opened| case.records[opened].index <= case.records[index].index) {
        case.delivery_opened[delivery] = Some(index);
        case.current = Some(index);
    }
    schedule_next(case, jobs, index);
}

/// engine-ts.mjs `scheduleNext`, once per member when it opens: an immediate answer that waited for it is delivered
/// (right after its synchronous part, or now when it opened in a job); the next member of the delivery comes right
/// after it when it came together with it, is left to its call when it is an immediate answer, and else comes once
/// the engine ran out.
fn schedule_next(case: &mut Case, jobs: &mut Jobs, index: usize) {
    if case.records[index].scheduled {
        return;
    }
    case.records[index].scheduled = true;
    case.records[index].opened = true;
    let syncing = case.records[index].syncing;
    if let Some(waiting) = case.records[index].then_deliver.take() {
        if syncing {
            case.records[index].next_now = Some(Next::Settle(waiting));
        } else {
            let call = case.records[waiting].given.integer("call");
            if call.is_some_and(|call| case.deferred.contains_key(&call)) {
                deliver_settle(case, jobs, waiting);
            }
        }
    }
    let (delivery, at) = (case.records[index].delivery, case.records[index].index);
    let Some(next) = case.deliveries[delivery].get(at + 1).copied() else { return };
    if case.halt.is_some() || case.records[next].immediate_member {
        return;
    }
    if case.records[next].together {
        if syncing {
            case.records[index].next_now = Some(Next::Member(next));
        } else if case.records[next].given.text("kind").as_deref() == Some("settle") && !plant::on("runner-together-settle-after-quiet") {
            // A settle input that came together with one that opened in a job is delivered inside that job (package
            // C9, engine-ts.mjs `deliverMember` from `scheduleNext`): its promise settles now, its reactions queued
            // behind the jobs already waiting.
            case.records[next].delivered = true;
            deliver_settle(case, jobs, next);
        } else if case.records[next].given.text("kind").as_deref() == Some("settle") {
            // The planted difference: the settle waits until the engine ran out, as an input that came on its own.
            case.after_quiet.push_back(next);
        } else if plant::on("runner-together-in-job-after-quiet") {
            // The planted difference: the input waits until the engine ran out, as one that came on its own.
            case.after_quiet.push_back(next);
        } else {
            // Any other input together with one that opened in a job runs its synchronous part inside that job
            // (package C13): the run of the jobs pauses once this job returned, and the input is delivered there.
            case.in_job = Some(next);
            jobs.pause();
        }
        return;
    }
    if plant::on("runner-next-member-before-quiet") {
        // The planted difference: the next member comes as soon as this one opened, not once the engine ran out.
        case.records[index].next_now = Some(Next::Member(next));
        return;
    }
    case.after_quiet.push_back(next);
}

/// engine-ts.mjs `deliverSettle`: a port's promise answer settles, named by the recording's number of its call; the
/// input opens when the first reaction of that promise runs (the engine's own, registered before the module's).
fn deliver_settle(case: &mut Case, jobs: &mut Jobs, index: usize) {
    let n = case.records[index].n;
    let given = given_of(&case.records[index]);
    let call = given.integer("call");
    let found = call.and_then(|call| case.deferred.get(&call).cloned());
    let (Some(call), Some((raw, answer)), Some(_)) = (call, found, given.get("port")) else {
        case.halt = Some(Halt {
            step: Some(n),
            check: "settled-unknown-call",
            detail: format!(
                "port call {} ({}) settled, but this case made no such call with a promise answer",
                call.map_or_else(|| "?".to_owned(), |call| call.to_string()),
                given.text("port").unwrap_or_default()
            ),
        });
        return;
    };
    case.deferred.remove(&call);
    case.records[index].delivered = true;
    let value = match given.get("value") {
        None => Value::Undefined,
        Some(tree) => match rebuild(tree, &mut case.bound) {
            Ok(value) => value,
            Err(error) => {
                case.halt = Some(Halt {
                    step: Some(n),
                    check: "rebuild",
                    detail: error.0,
                });
                return;
            }
        },
    };
    if !plant::on("runner-settle-value-unrecorded") {
        case.records[index].value = Some(snapshot(&value));
    }
    case.openers.insert(answer, Some(index));
    let rejected = given.text("outcome").as_deref() == Some("rejected");
    let rejected = if plant::on("runner-settle-outcome-swapped") { !rejected } else { rejected };
    if rejected {
        promise::settle(jobs, &raw, Err(value));
    } else if promise::resolve(jobs, &raw, value).is_err() {
        case.halt.get_or_insert(Halt {
            step: Some(n),
            check: "unplaced",
            detail: "a settle input's value is an object whose then is code this engine does not have".into(),
        });
    }
    // An immediate answer that kept its distance from this one (package C16b, `give`): given that many generations on.
    case.records[index].waiting = false;
    if let Some((member, count)) = case.records[index].trailing.take() {
        let Some(answer) = case.records[member]
            .given
            .integer("call")
            .and_then(|call| case.deferred.get(&call))
            .map(|(_, answer)| *answer)
        else {
            return;
        };
        if count <= 0 {
            give(case, jobs, member, answer);
        } else {
            case.gives.insert(answer, member);
            jobs.queue(generations(count, answer));
        }
    }
}

/// engine-ts.mjs `give`: an immediate answer's generations ran out. Never before an input the test made before it (a
/// call, a callback) was delivered: then right after that one opens; nor before an answer that waits behind one
/// (package C16b): then right after that answer opens; else it settles now, if its call still waits.
fn give(case: &mut Case, jobs: &mut Jobs, index: usize, answer: u64) {
    let (delivery, at) = (case.records[index].delivery, case.records[index].index);
    if at > 0 {
        let before = case.deliveries[delivery][at - 1];
        // An answer settled when its call returned (generation 0) before an input that arrived together with, right
        // after, the input making the call (package C22): no job runs between the two, so it settles now, and its first
        // reaction still comes after that input's synchronous part, before any job that input queues.
        let settled_before = case.records[index].given.integer("immediate") == Some(0)
            && case.records[before].given.get("together") == Some(&Json::Bool(true))
            && at >= 2
            && case.current == Some(case.deliveries[delivery][at - 2])
            && !plant::on("runner-together-answer-waits");
        if !case.records[before].opened && case.records[before].given.text("kind").as_deref() != Some("settle") && !settled_before {
            case.records[before].then_deliver = Some(index);
            case.records[index].waiting = true;
            return;
        }
        // An answer that waits behind such an input: this one keeps its distance from it (engine-ts.mjs `trailing`).
        if !case.records[before].opened && case.records[before].waiting && !plant::on("runner-immediate-passes-waiting-answer") {
            let mine = case.records[index].given.integer("immediate").unwrap_or(0);
            let theirs = case.records[before].given.integer("immediate").unwrap_or(0);
            case.records[before].trailing = Some((index, (mine - theirs).max(0)));
            return;
        }
    }
    let call = case.records[index].given.integer("call");
    if call.and_then(|call| case.deferred.get(&call)).is_some_and(|(_, known)| *known == answer) {
        deliver_settle(case, jobs, index);
    }
}

/// Delivers one member of a delivery: the synchronous part of a call of an export (its continuations are queued).
fn deliver(
    family: &'static Family,
    instance: &mut dyn Instance,
    drafts: &HashMap<String, usize>,
    names: &Names<'_>,
    case: &mut Case,
    jobs: &mut Jobs,
    index: usize,
) {
    let n = case.records[index].n;
    let unplaced = |case: &mut Case, detail: String| {
        case.halt.get_or_insert(Halt {
            step: Some(n),
            check: "unplaced",
            detail,
        });
    };
    let given = given_of(&case.records[index]);
    let kind = given.text("kind").unwrap_or_default();
    let group = case.records[index].group.unwrap_or(0);
    if kind == "timer" {
        deliver_timer(instance, names, case, jobs, index);
        return;
    }
    if let Some(store) = instance.store() {
        deliver_store(family, store, names, case, jobs, index);
        return;
    }
    if kind == "callback" {
        deliver_callback(instance, names, case, jobs, index);
        return;
    }
    if kind != "call" && kind != "new" {
        unplaced(case, format!("an input of kind {kind}, which the Rust runner does not deliver yet"));
        return;
    }
    let entry = given.text("entry").unwrap_or_default();
    // An export is called (or constructed) by name; anything else is engine code a step handed out (`<entry>#<n>`, and
    // members read from it, package C5), called with the receiver it was read from.
    if kind == "new" && !family.exports.contains(&entry.as_str()) {
        unplaced(case, format!("new {entry}, which the Rust runner constructs only for a class export"));
        return;
    }
    let handed_out = if family.exports.contains(&entry.as_str()) {
        None
    } else {
        let mut methods = |holder: &Obj, key: &str| instance.method(holder, key);
        // The planted difference: a name handed out by handed-out code resolves to the code that handed it out.
        let label = match entry.rfind('#') {
            Some(at) if plant::on("runner-handed-out-parent") && entry[..at].contains('#') => entry[..at].to_owned(),
            _ => entry.clone(),
        };
        match resolve_entry(case, None, &label, &mut methods) {
            Some(Value::Object(function)) if instance.owns(&function) => Some(function),
            _ => {
                unplaced(
                    case,
                    format!(
                        "call {entry} names nothing {} has (an export of its Rust port, or code a step handed out)",
                        family.name
                    ),
                );
                return;
            }
        }
    };
    let args = match rebuild(given.get("args").unwrap_or(&Json::Array(Vec::new())), &mut case.bound) {
        Ok(Value::Object(array)) if array.is_array() => array,
        Ok(_) => {
            case.halt.get_or_insert(Halt {
                step: Some(n),
                check: "rebuild",
                detail: "the arguments are not a list".into(),
            });
            return;
        }
        Err(error) => {
            case.halt.get_or_insert(Halt {
                step: Some(n),
                check: "rebuild",
                detail: error.0,
            });
            return;
        }
    };
    // The runner made `args` from the step's list of arguments (an array shorter than the codec's bound).
    let mut list = match args.elements() {
        Some(Ok(list)) => list,
        _ => {
            unplaced(case, "the arguments are no list the engine can visit".to_owned());
            return;
        }
    };
    case.records[index].args = Some(snapshot(&Value::Object(args)));
    // Injected ports (engine-ts.mjs deliverCall): a function the test handed in at an entry's argument key the port
    // map names is that port from this step on; an object handed in there (a port object) is not delivered. A
    // function handed in whole is replaced, for the module, by the port (a function of its own named by the port); the
    // arguments as the test passed them keep the test's function.
    let mut final_list = list.clone();
    if !hand_in_ports(family, &|function: &Obj| instance.owns(function), case, &entry, &mut list, &mut final_list, n) {
        return;
    }
    let draft = drafts.get(&entry).copied();
    let before = draft.map(|at| identity_paths(list.get(at).unwrap_or(&Value::Undefined)));
    let now = given.get("now").and_then(Json::as_f64);
    let result = {
        let mut host = CaseHost {
            case,
            names,
            group,
            n,
            open: true,
        };
        let mut ctx = Ctx::new(now, &mut host, jobs);
        match &handed_out {
            Some(function) => instance.invoke(&mut ctx, function, &final_list),
            None if kind == "new" && !plant::on("runner-new-as-call") => instance.construct(&mut ctx, &entry, &final_list),
            None => instance.call(&mut ctx, &entry, &final_list),
        }
    };
    if case.halt.is_some() {
        return;
    }
    case.records[index].returned_at = Some(case.groups[group].effects.len());
    let Some(result) = result else {
        unplaced(case, format!("call {entry} names nothing {} has", family.name));
        return;
    };
    let bind = case.records[index].bind.clone();
    observe_settlement(jobs, &result, n);
    match result {
        Ok(value) => {
            case.records[index].returns = Some(snapshot(&value));
            bind_slot(case, Some(n), "returns", &value, &bind);
        }
        Err(thrown) => {
            case.records[index].throws = Some(snapshot(&thrown));
            bind_slot(case, Some(n), "throws", &thrown, &bind);
        }
    }
    let after = Value::Object(Obj::array(list.clone()));
    case.records[index].after = Some(snapshot(&after));
    bind_slot(case, Some(n), "after", &after, &bind);
    if let (Some(at), Some(before)) = (draft, before) {
        let changes = paths_value(&changed_paths(&before, &identity_paths(list.get(at).unwrap_or(&Value::Undefined))));
        case.records[index].changes = Some(snapshot(&changes));
        bind_slot(case, Some(n), "changes", &changes, &bind);
    }
}

/// engine-ts.mjs deliverCall's injected ports: a function the test hands in at an entry's argument key the port map
/// names is that port from this step on; an object handed in there (a port object) is not delivered (`false`, the
/// case halted). A function handed in whole is replaced, for the module, by the port (a function of its own named by
/// the port); the arguments as the test passed them keep the test's function.
fn hand_in_ports(
    family: &'static Family,
    owns: &dyn Fn(&Obj) -> bool,
    case: &mut Case,
    entry: &str,
    list: &mut [Value],
    final_list: &mut [Value],
    n: u32,
) -> bool {
    let halt_unplaced = |case: &mut Case, detail: String| {
        case.halt.get_or_insert(Halt {
            step: Some(n),
            check: "unplaced",
            detail,
        });
    };
    // Objects handed in at an injected key (package C8): the port object each stands for, by argument and key.
    let mut port_objects: Vec<(usize, Str, Str)> = Vec::new();
    for item in family.injected.iter().filter(|item| injected_for(item, entry)) {
        let holder = list.get(item.arg).cloned().unwrap_or(Value::Undefined);
        let Value::Object(holder) = holder else { continue };
        let Some(key) = item.key else {
            if !holder.is_function() && item.only_function {
                continue;
            }
            if !holder.is_function() {
                // engine-ts.mjs deliverCall: an object handed in (an SDK) is a port object for the module, named by the
                // port map; the arguments as the test passed them keep the test's object.
                if !port_like(&holder) {
                    halt_unplaced(
                        case,
                        format!("a value handed in as the injected port {} that is no object with behaviour", item.name),
                    );
                    return false;
                }
                // One port object per object the recording names (package C16c): the same object handed over again
                // (the materializer's history, set and then cleared) is the same port, another object another port.
                let port = match case.injected_ports.get(&holder.id()) {
                    Some(port) if !plant::on("runner-injected-port-per-hand-over") => port.clone(),
                    _ => {
                        let port = Obj::new(Kind::Port(devryan_client_engine::js::s(item.name)), Props::default());
                        case.injected_ports.insert(holder.id(), port.clone());
                        port
                    }
                };
                final_list[item.arg] = Value::Object(port);
                continue;
            }
            if owns(&holder) {
                continue;
            }
            let name = match &holder.borrow().kind {
                Kind::Function { name, .. } => name.clone(),
                _ => unreachable!("checked a function"),
            };
            let port = Some(devryan_client_engine::js::s(item.name));
            final_list[item.arg] = Value::Object(Obj::new(Kind::Function { name, port }, Props::default()));
            // The planted differences: the arguments as the test passed them show the module's port instead.
            if (item.member.is_none() && plant::on("runner-whole-port-in-after")) || (item.member.is_some() && plant::on("runner-member-port-in-after")) {
                list[item.arg] = final_list[item.arg].clone();
            }
            continue;
        };
        if holder.is_function() {
            continue;
        }
        let key: Str = key.encode_utf16().collect::<Vec<u16>>().into();
        let value = holder.borrow().props.get(&key).cloned();
        match value {
            Some(Value::Object(function)) if function.is_function() => {
                let name = if plant::on("runner-injected-wrong-name") { "onRefresh" } else { item.name };
                case.injected.insert(function.id(), name.encode_utf16().collect::<Vec<u16>>().into());
            }
            Some(Value::Object(object)) => {
                if !port_like(&object) {
                    halt_unplaced(
                        case,
                        format!("a value handed in as the injected port {} that is no object with behaviour", item.name),
                    );
                    return false;
                }
                port_objects.push((item.arg, key, devryan_client_engine::js::s(item.name)));
            }
            _ => {}
        }
    }
    // engine-ts.mjs deliverCall wraps the holder in a proxy whose member at the key is the port object; the module here
    // gets a copy of the holder's own members with the port at the key. The ported modules read the holder's members
    // and never write it; one keeps it (session-history's `options`), and a snapshot writes the test's object wherever
    // the copy is (`codec::alias`), as the TypeScript engine's codec unwraps its proxy.
    for (arg, key, name) in port_objects {
        let Value::Object(holder) = final_list[arg].clone() else { continue };
        let copy = Obj::object();
        for (member, value) in holder.borrow().props.entries() {
            copy.borrow_mut().props.set(member, value);
        }
        copy.borrow_mut().props.set(key, Value::Object(Obj::new(Kind::Port(name), Props::default())));
        // The copy stands for the test's object wherever the module keeps it (engine-ts.mjs `engineWrapped`): a
        // snapshot writes the test's object (package C16b). The first copy made from it is the one noted.
        if let Value::Object(original) = &list[arg] {
            crate::codec::alias(&copy, original);
        }
        final_list[arg] = Value::Object(copy);
        // The planted difference: the arguments as the test passed them show the module's copy with the port.
        if plant::on("runner-injected-object-in-after") {
            list[arg] = final_list[arg].clone();
        }
    }
    true
}

/// engine-ts.mjs deliverCall's `seeds` item (package C31): the object a test hands `setState` with a function of its own
/// at each key `seeded` names. The module gets a copy of the object with the port `seeded.<key>` (a function of its own
/// named by the port) at each such key, standing for the test's object wherever the module keeps it (`codec::alias`);
/// a key the recording names that holds no function of the test halts `rebuild`, as the TypeScript engine does.
fn seed_ports(store: &dyn StoreInstance, case: &mut Case, keys: &Json, list: &[Value], final_args: &mut [Value], n: u32) -> bool {
    let halt = |case: &mut Case, detail: String| {
        case.halt.get_or_insert(Halt {
            step: Some(n),
            check: "rebuild",
            detail,
        });
    };
    let Some(keys) = keys.as_array() else {
        halt(case, "the seeded keys of a setState step are no list".into());
        return false;
    };
    let holder = match list.first() {
        Some(Value::Object(holder)) if matches!(holder.borrow().kind, Kind::Object(_)) => holder.clone(),
        _ => {
            halt(case, "a setState step names seeded keys of no plain object".into());
            return false;
        }
    };
    let copy = Obj::object();
    for (member, value) in holder.borrow().props.entries() {
        copy.borrow_mut().props.set(member, value);
    }
    for key in keys {
        let Some(key) = key.as_string() else {
            halt(case, "a seeded key that is no string".into());
            return false;
        };
        let member: Str = key.encode_utf16().collect::<Vec<u16>>().into();
        let found = holder.borrow().props.get(&member).cloned();
        let name = match found {
            Some(Value::Object(function)) if function.is_function() && !store.owns(&function) => match &function.borrow().kind {
                Kind::Function { name, port: None } => name.clone(),
                _ => {
                    halt(case, format!("the seeded key {key} holds a port, not the test's function"));
                    return false;
                }
            },
            _ => {
                halt(case, format!("the seeded key {key} holds no function of the test"));
                return false;
            }
        };
        // The planted difference: a seeded function stays the test's own (a call of it is unanswered).
        if plant::on("runner-seeded-port-unmade") {
            continue;
        }
        let port: Str = format!("seeded.{key}").encode_utf16().collect::<Vec<u16>>().into();
        copy.borrow_mut()
            .props
            .set(member, Value::Object(Obj::new(Kind::Function { name, port: Some(port) }, Props::default())));
    }
    crate::codec::alias(&copy, &holder);
    final_args[0] = Value::Object(copy);
    true
}

/// engine-ts.mjs `stubs.has` aside, the objects the TypeScript engine takes for a port object when handed in at an
/// injected position: any object that is no function (the recording rebuilt it from the test's object). A platform
/// value the codec carries (a date, bytes) is refused rather than guessed.
fn port_like(object: &Obj) -> bool {
    matches!(object.borrow().kind, Kind::Object(_) | Kind::Port(_))
}

/// engine-ts.mjs `deliverCall`: a call that returned a promise (an async entry) settles in the step whose input made
/// it settle: the engine's reaction makes a `settled` effect of the step open then.
fn observe_settlement(jobs: &mut Jobs, result: &Js, n: u32) {
    let Ok(value) = result else { return };
    let Some(made) = promise::as_promise(value) else { return };
    let step = if plant::on("runner-settled-step-off") { n + 1 } else { n };
    promise::react(
        jobs,
        &made,
        Box::new(move |ctx: &mut Ctx<'_>, outcome: promise::Outcome| ctx.harness(Harness::Settled { step, outcome })),
    );
}

/// engine-ts.mjs `injectedFor`: an injected item applies to a step's entry when it names that entry, or (with
/// `member`) when the entry is a method of that name of something the entry handed out (`<entry>#<n>....<member>`).
fn injected_for(item: &devryan_client_engine::families::Injected, label: &str) -> bool {
    let segments: Vec<&str> = label.split('.').collect();
    let key = |segment: &str| segment.split('#').next().unwrap_or_default().to_owned();
    match item.member {
        None => item.entry == label,
        Some(member) => segments.len() > 1 && key(segments[0]) == item.entry && key(segments[segments.len() - 1]) == member,
    }
}

/// engine-ts.mjs `deliverCallback` for a family without a store: the test calls a function the module handed a port
/// (`target`, by the identity the recording gave it where the engine handed it out) with the test's arguments.
fn deliver_callback(instance: &mut dyn Instance, names: &Names<'_>, case: &mut Case, jobs: &mut Jobs, index: usize) {
    let n = case.records[index].n;
    let halt = |case: &mut Case, check: &'static str, detail: String| {
        case.halt.get_or_insert(Halt { step: Some(n), check, detail });
    };
    let given = given_of(&case.records[index]);
    let group = case.records[index].group.unwrap_or(0);
    let target = match rebuild(given.get("target").unwrap_or(&Json::Null), &mut case.bound) {
        Ok(Value::Object(function)) if function.is_function() && instance.owns(&function) => function,
        Ok(_) => {
            halt(case, "rebuild", "the callback the test called is no function this engine handed a port".into());
            return;
        }
        Err(error) => {
            halt(case, "rebuild", error.0);
            return;
        }
    };
    let args = match rebuild(given.get("args").unwrap_or(&Json::Array(Vec::new())), &mut case.bound) {
        Ok(Value::Object(array)) if array.is_array() => array,
        Ok(_) => {
            halt(case, "rebuild", "the arguments are not a list".into());
            return;
        }
        Err(error) => {
            halt(case, "rebuild", error.0);
            return;
        }
    };
    let Some(Ok(list)) = args.elements() else {
        halt(case, "unplaced", "the arguments are no list the engine can visit".into());
        return;
    };
    case.records[index].args = Some(snapshot(&Value::Object(args)));
    if !plant::on("runner-callback-no-target") {
        case.records[index].target = Some(snapshot(&Value::Object(target.clone())));
    }
    let now = given.get("now").and_then(Json::as_f64);
    let result = {
        let mut host = CaseHost {
            case,
            names,
            group,
            n,
            open: true,
        };
        let mut ctx = Ctx::new(now, &mut host, jobs);
        instance.invoke(&mut ctx, &target, &list)
    };
    if case.halt.is_some() {
        return;
    }
    case.records[index].returned_at = Some(case.groups[group].effects.len());
    let bind = case.records[index].bind.clone();
    // engine-ts.mjs deliverCallback: a callback that returned a promise (an async function the module handed a port,
    // as the abort executor session actions hand the abort guard; package C32) settles in the step open then.
    if let Some(result) = &result
        && !plant::on("runner-callback-settlement-unobserved")
    {
        observe_settlement(jobs, result, n);
    }
    match result {
        Some(Ok(value)) => {
            case.records[index].returns = Some(snapshot(&value));
            bind_slot(case, Some(n), "returns", &value, &bind);
        }
        Some(Err(thrown)) => {
            case.records[index].throws = Some(snapshot(&thrown));
            bind_slot(case, Some(n), "throws", &thrown, &bind);
        }
        None => halt(case, "rebuild", "the callback the test called is no function this engine handed a port".into()),
    }
}

/// engine-ts.mjs `deliverTimer`: a timer the case set fires (only one it set and did not clear; a timeout once, an
/// interval any number of times): its callback runs with its arguments; what it throws is the case's `outside`; a
/// stateful family's state and change set are taken after it.
fn deliver_timer(instance: &mut dyn Instance, names: &Names<'_>, case: &mut Case, jobs: &mut Jobs, index: usize) {
    let n = case.records[index].n;
    let given = given_of(&case.records[index]);
    let group = case.records[index].group.unwrap_or(0);
    let id = given.integer("id");
    let found = id.and_then(|id| case.timer_names.iter().find(|(name, _)| *name == id).map(|(_, at)| *at));
    let refused = match found.map(|at| &case.timers[at]) {
        None => Some("never set it"),
        Some(timer) if timer.cleared && !plant::on("runner-cleared-timer-fires") => Some("cleared it"),
        Some(timer) if !timer.repeat && timer.fired > 0 && !timer.cleared => Some("already ran it"),
        Some(_) => None,
    };
    let (Some(at), None) = (found, refused) else {
        let label = id.map_or_else(|| "?".to_owned(), |id| id.to_string());
        case.halt.get_or_insert(Halt {
            step: Some(n),
            check: "fired-unknown-timer",
            detail: format!("timer {label} fired, but this case {}", refused.unwrap_or("never set it")),
        });
        return;
    };
    case.timers[at].fired += 1;
    let before = instance.store().map(|store| state_paths(store));
    let (callback, args) = (case.timers[at].callback.clone(), case.timers[at].args.clone());
    let now = given.get("now").and_then(Json::as_f64);
    let result = {
        let mut host = CaseHost {
            case,
            names,
            group,
            n,
            open: true,
        };
        let mut ctx = Ctx::new(now, &mut host, jobs);
        let own = match &callback {
            Value::Object(function) if instance.owns(function) => instance.invoke(&mut ctx, function, &args),
            _ => None,
        };
        own.unwrap_or_else(|| ctx.call(&callback, &args, "callback"))
    };
    if case.halt.is_some() {
        return;
    }
    if let Err(thrown) = result {
        case.outside.push(Json::object(vec![(
            "what",
            Json::String(
                format!("uncaught {} (a timer callback)", describe(&thrown))
                    .encode_utf16()
                    .collect::<Vec<u16>>()
                    .into(),
            ),
        )]));
    }
    case.records[index].returned_at = Some(case.groups[group].effects.len());
    if let (Some(before), Some(store)) = (before, instance.store()) {
        take_state(case, index, store, &before);
    }
}

/// A stateful family's entry state, taken once (engine-ts.mjs `takeEntry`): its slot, and the entry binds.
fn take_entry(case: &mut Case, store: &mut dyn StoreInstance, bind: &[Json]) {
    if case.entry.is_some() {
        return;
    }
    let state = store.state();
    case.entry = Some(snapshot(&state));
    bind_slot(case, None, "entry", &state, bind);
}

/// The root of a family's state and its `module` member are fresh objects at every read: no identity of the family's.
fn fresh_path(path: &[Part]) -> bool {
    match path {
        [] => true,
        [Part::Key(key)] => key.iter().copied().eq("module".encode_utf16()),
        _ => false,
    }
}

/// The objects of the state with their paths, before a step (engine-ts.mjs `statePaths`).
fn state_paths(store: &dyn StoreInstance) -> Vec<(Vec<Part>, Obj)> {
    identity_paths(&store.state()).into_iter().filter(|(path, _)| !fresh_path(path)).collect()
}

/// After a step's synchronous part: its state (bound) and change set (engine-ts.mjs `takeState`).
fn take_state(case: &mut Case, index: usize, store: &dyn StoreInstance, before: &[(Vec<Part>, Obj)]) {
    let state = store.state();
    let n = case.records[index].n;
    case.records[index].state = Some(snapshot(&state));
    let bind = case.records[index].bind.clone();
    bind_slot(case, Some(n), "state", &state, &bind);
    let changes: Vec<Vec<Part>> = changed_paths(before, &identity_paths(&state))
        .into_iter()
        .filter(|path| !fresh_path(path) && !plant::on("runner-state-changes-dropped"))
        .collect();
    case.records[index].state_changes = Some(snapshot(&paths_value(&changes)));
}

/// engine-ts.mjs `seedState` on the Rust family's unit.
fn seed_state(case: &mut Case, store: &mut dyn StoreInstance, tree: &Json) -> Result<(), String> {
    let is_id = |node: &Json| matches!(node, Json::Object(_)) && node.is_tag("id");
    let plain = |node: &Json| matches!(node, Json::Object(_)) && node.get("$dr").is_none();
    let live = store.state();
    let live_store = devryan_client_engine::js::get_opt(&live, "store");
    let live_module = devryan_client_engine::js::get_opt(&live, "module");
    let mut tree = tree.clone();
    // A `const` binding's container is brought in place: its node is bound to the live one (a node the tree names
    // once only, with no id, gets a number of its own, below any the recording uses).
    if let (Some(Json::Object(given)), Value::Object(_)) = (tree.get("module").filter(|node| plain(node)).cloned(), &live_module) {
        let mut fresh = 0;
        let mut members = given.clone();
        for (key, node) in &mut members {
            let name = String::from_utf16_lossy(key);
            if store.let_bindings().contains(&name.as_str()) {
                continue;
            }
            let Value::Object(value) = devryan_client_engine::js::get_opt(&live_module, &name) else {
                continue;
            };
            if !is_id(node) {
                fresh -= 1;
                *node = Json::object(vec![("$dr", Json::str("id")), ("n", Json::Number(f64::from(fresh))), ("value", node.clone())]);
            }
            if let Some(n) = node.integer("n")
                && !plant::on("runner-seed-module-not-in-place")
            {
                case.bound.insert(n, value);
            }
        }
        if let Json::Object(root) = &mut tree {
            for (key, value) in root.iter_mut() {
                if key.iter().copied().eq("module".encode_utf16()) {
                    *value = Json::Object(members.clone());
                }
            }
        }
    }
    // The store's actions (and its action groups' actions, one level down) are the live ones the module made.
    fn prebind(node: &Json, live: &Value, depth: u32, bound: &mut Bound) {
        let fields = if node.is_tag("id") { node.get("value") } else { Some(node) };
        let Some(Json::Object(fields)) = fields.filter(|fields| matches!(fields, Json::Object(_)) && fields.get("$dr").is_none()) else {
            return;
        };
        let Value::Object(object) = live else { return };
        // The planted difference binds each recorded action to the module's next one (in member order).
        let functions: Vec<(Str, Value)> = devryan_client_engine::js::own_entries(object)
            .into_iter()
            .filter(|(_, value)| matches!(value, Value::Object(function) if function.is_function()))
            .collect();
        for (key, child) in fields {
            // A function the test seeded there (package C31) stays the recording's port `seeded.<key>`.
            let function = if child.is_tag("id") { child.get("value") } else { Some(child) };
            if function.is_some_and(|node| node.is_tag("function") && node.text("port").is_some_and(|port| port.starts_with("seeded.")))
                && !plant::on("store-seeded-port-kept-live")
            {
                continue;
            }
            let mut current = devryan_client_engine::js::get_key_opt(live, key);
            if plant::on("runner-seed-actions-misbound")
                && let Some(at) = functions.iter().position(|(name, _)| name == key)
            {
                current = functions[(at + 1) % functions.len()].1.clone();
            }
            if let Value::Object(function) = &current
                && function.is_function()
            {
                if child.is_tag("id")
                    && let Some(n) = child.integer("n")
                {
                    bound.insert(n, function.clone());
                }
                continue;
            }
            if depth > 0 {
                prebind(child, &current, depth - 1, bound);
            }
        }
    }
    if let Some(node) = tree.get("store") {
        prebind(node, &live_store, 1, &mut case.bound);
    }
    let rebuilt = rebuild(&tree, &mut case.bound).map_err(|error| error.0)?;
    let module = matches!(tree.get("module"), Some(node) if plain(node)).then(|| devryan_client_engine::js::get_opt(&rebuilt, "module"));
    let rebuilt_store = devryan_client_engine::js::get_opt(&rebuilt, "store");
    // A timer handle a `let` binding holds at the case's entry (package C18, engine-ts.mjs seedState) was set before
    // this case began: its clear is named by its handle and marked earlier.
    if let Some(module) = &module
        && !plant::on("runner-seeded-handle-not-earlier")
    {
        for name in store.let_bindings() {
            if let Value::Object(handle) = devryan_client_engine::js::get_opt(module, name)
                && matches!(&handle.borrow().kind, Kind::Object(devryan_client_engine::js::Proto::Class(Some(class))) if *class == devryan_client_engine::js::s("Timeout"))
            {
                case.handles.entry(handle.id()).or_insert((u64::MAX, 0));
            }
        }
    }
    store.seed(if family_has_store(&tree) { Some(rebuilt_store) } else { None }, module);
    // zustand set the state and then called its listeners: a listener the test subscribed in an earlier case is a
    // port called while no step is open (engine-ts.mjs callPort), which stops the seed.
    if store.test_listeners() > 0 {
        let what = "a listener the test subscribed in an earlier case, called by the seed while no step is open";
        case.outside.push(Json::object(vec![("what", Json::str(what))]));
        return Err(what.to_owned());
    }
    Ok(())
}

/// Whether the recorded state names the store (`store` present).
fn family_has_store(tree: &Json) -> bool {
    tree.get("store").is_some()
}

/// engine-ts.mjs `resolveEntry` for a store family: the function a step's entry names, an export of the module, the
/// store's API or an action read from its state (`<store>.<action>`, `<store>.<group>.<action>`), or engine code a
/// step handed out (`<entry>#<n>`, bound by name), and members read from it (`.<member>#<n>` naming what the read
/// gave). `None` when nothing it names is there.
fn resolve_entry(case: &mut Case, store: Option<&dyn StoreInstance>, label: &str, methods: &mut dyn FnMut(&Obj, &str) -> Option<Value>) -> Option<Value> {
    let segments: Vec<&str> = label.split('.').collect();
    let split = |segment: &str| match segment.find('#') {
        Some(at) => (segment[..at].to_owned(), Some(segment[at + 1..].to_owned())),
        None => (segment.to_owned(), None),
    };
    let mut found: Option<(Value, usize)> = None;
    for length in (1..=segments.len()).rev() {
        if let Some(value) = case.names.get(&segments[..length].join(".")) {
            found = Some((value.clone(), length));
            break;
        }
    }
    let (mut holder, rest_from) = match found {
        Some(found) => found,
        None => {
            let (key, number) = split(segments[0]);
            if number.is_some() {
                return None;
            }
            // A family without a store calls its exports by name (`deliver`): only handed-out code is resolved here.
            let store = store?;
            let mut holder = store.export(&key)?;
            if key == store.store() && segments.len() > 1 && !STORE_API.contains(&segments[1]) {
                holder = devryan_client_engine::js::get_opt(&store.state(), "store");
            }
            (holder, 1)
        }
    };
    let rest = &segments[rest_from..];
    let is_function = |value: &Value| matches!(value, Value::Object(object) if object.is_function());
    let is_base = |value: &Value| matches!(value, Value::Object(_));
    let Some((last, path)) = rest.split_last() else {
        return is_function(&holder).then_some(holder);
    };
    for (index, segment) in path.iter().enumerate() {
        let (key, number) = split(segment);
        if !is_base(&holder) {
            return None;
        }
        let value = member_or_method(&holder, &key, methods);
        if number.is_some() {
            let name = segments[..rest_from + index + 1].join(".");
            case.names.entry(name).or_insert_with(|| value.clone());
        }
        holder = value;
    }
    let (key, number) = split(last);
    if !is_base(&holder) {
        return None;
    }
    let value = member_or_method(&holder, &key, methods);
    if number.is_some() {
        case.names.insert(label.to_owned(), value.clone());
    }
    is_function(&value).then_some(value)
}

/// `holder[key]`: an own member, else a method the unit's prototype gives an object it made.
fn member_or_method(holder: &Value, key: &str, methods: &mut dyn FnMut(&Obj, &str) -> Option<Value>) -> Value {
    let value = devryan_client_engine::js::get_opt(holder, key);
    match (&value, holder) {
        // The planted difference: a method read gives the object's first method (in the unit's own list) instead.
        (Value::Undefined, Value::Object(object)) if plant::on("runner-method-misresolved") => methods(object, "notifyRegistrySubscribers")
            .or_else(|| methods(object, "size"))
            .unwrap_or(value),
        (Value::Undefined, Value::Object(object)) => methods(object, key).unwrap_or(value),
        _ => value,
    }
}

/// Delivers a member of a delivery to a store family: a call of what its entry names (engine-ts.mjs `deliverCall`)
/// or of engine code the test was handed (`callback`, engine-ts.mjs `deliverCallback`), with the state and change set
/// after its synchronous part.
///
/// An input nested in one of the unit's port calls comes here too (package C21b, `CaseHost::nested_call`), through
/// another handle on a re-entrant unit (`Case::reentry`): a unit that is not re-entrant cannot be reached from inside
/// its own port call, and a step with nested inputs halts `unplaced` there.
fn deliver_store(family: &'static Family, store: &mut dyn StoreInstance, names: &Names<'_>, case: &mut Case, jobs: &mut Jobs, index: usize) {
    let n = case.records[index].n;
    let halt = |case: &mut Case, check: &'static str, detail: String| {
        case.halt.get_or_insert(Halt { step: Some(n), check, detail });
    };
    let given = given_of(&case.records[index]);
    let kind = given.text("kind").unwrap_or_default();
    let group = case.records[index].group.unwrap_or(0);
    if !case.records[index].during.is_empty() && case.reentry.is_none() {
        // A store family's nested inputs call back into its store (the unit's code, which a port call cannot reach).
        halt(
            case,
            "unplaced",
            "inputs nested in a port call of a store family, which the Rust runner does not deliver yet".into(),
        );
        return;
    }
    let rebuilt = |case: &mut Case, key: &str| rebuild(given.get(key).unwrap_or(&Json::Array(Vec::new())), &mut case.bound);
    let (target, list) = match kind.as_str() {
        "call" => {
            let entry = given.text("entry").unwrap_or_default();
            let Some(target) = resolve_entry(case, Some(&*store), &entry, &mut |_: &Obj, _: &str| None) else {
                halt(
                    case,
                    "unplaced",
                    format!(
                        "call {entry} names nothing {} has (an entry, its store, or engine code a step handed out)",
                        family.name
                    ),
                );
                return;
            };
            (target, rebuilt(case, "args"))
        }
        "callback" => {
            let target = match rebuild(given.get("target").unwrap_or(&Json::Null), &mut case.bound) {
                Ok(target) => target,
                Err(error) => {
                    halt(case, "rebuild", error.0);
                    return;
                }
            };
            // A function the module handed a port while it loaded (package C21): the recording names it by its label,
            // and it is the unit's own function of that label.
            let target = match &target {
                Value::Object(function) if !store.owns(function) && !plant::on("runner-load-callback-unresolved") => {
                    let label = match &function.borrow().kind {
                        Kind::Function { port: Some(label), .. } => Some(label.clone()),
                        _ => None,
                    };
                    label.and_then(|label| store.load_callback(&label)).map(Value::Object).unwrap_or(target)
                }
                _ => target,
            };
            let args = rebuilt(case, "args");
            let engine = matches!(&target, Value::Object(function) if function.is_function() && store.owns(function));
            if !engine {
                halt(case, "rebuild", "the callback the test called is no function this engine handed a port".into());
                return;
            }
            (target, args)
        }
        other => {
            halt(
                case,
                "unplaced",
                format!("an input of kind {other}, which the Rust runner does not deliver to a store family yet"),
            );
            return;
        }
    };
    let args = match list {
        Ok(Value::Object(array)) if array.is_array() => array,
        Ok(_) => {
            halt(case, "rebuild", "the arguments are not a list".into());
            return;
        }
        Err(error) => {
            halt(case, "rebuild", error.0);
            return;
        }
    };
    let Some(Ok(list)) = args.elements() else {
        halt(case, "unplaced", "the arguments are no list the engine can visit".into());
        return;
    };
    // The store's ports (replay.mjs familyDescriptor): a function the test hands `setState` is the port `updater`, one it
    // hands `subscribe` the port `subscriber@<n>` (and its second argument `subscriber.listener@<n>`); the module gets
    // the port, the arguments as the test passed them keep the test's function (engine-ts.mjs deliverCall).
    let mut list = list;
    let mut final_args = list.clone();
    if kind == "call" {
        let entry = given.text("entry").unwrap_or_default();
        // The family's own injected ports (package C6: a family with module state and no store, or a store family that
        // takes callbacks), as for any family.
        if !hand_in_ports(family, &|function: &Obj| store.owns(function), case, &entry, &mut list, &mut final_args, n) {
            return;
        }
        let ports: &[(usize, &str, bool)] = if entry == format!("{}.setState", store.store()) {
            if plant::on("runner-updater-port-renamed") {
                &[(0, "setter", false)]
            } else {
                &[(0, "updater", false)]
            }
        } else if entry == format!("{}.subscribe", store.store()) {
            &[(0, "subscriber", true), (1, "subscriber.listener", true)]
        } else {
            &[]
        };
        for (at, port, per_step) in ports {
            let Some(Value::Object(function)) = list.get(*at) else { continue };
            if !function.is_function() || store.owns(function) {
                continue;
            }
            let name = match &function.borrow().kind {
                devryan_client_engine::js::Kind::Function { name, .. } => name.clone(),
                _ => continue,
            };
            let port = if *per_step && !plant::on("runner-subscriber-not-per-step") {
                format!("{port}@{n}")
            } else {
                (*port).to_owned()
            };
            final_args[*at] = Value::Object(Obj::new(
                devryan_client_engine::js::Kind::Function {
                    name,
                    port: Some(port.encode_utf16().collect::<Vec<u16>>().into()),
                },
                devryan_client_engine::js::Props::default(),
            ));
        }
        // Functions the test seeds into the state (package C31, engine-ts.mjs deliverCall's `seeds` item): the step
        // names the keys of `setState`'s plain object the recorder made ports, and each is the port `seeded.<key>`
        // for the module; the arguments as the test passed them keep the test's object.
        if entry == format!("{}.setState", store.store())
            && let Some(keys) = given.get("seeded")
            && !seed_ports(&*store, case, keys, &list, &mut final_args, n)
        {
            return;
        }
    }
    case.records[index].args = Some(snapshot(&Value::Object(args)));
    if kind == "callback" {
        case.records[index].target = Some(snapshot(&target));
    }
    let before = state_paths(store);
    let now = given.get("now").and_then(Json::as_f64);
    let result = {
        let mut host = CaseHost {
            case,
            names,
            group,
            n,
            open: true,
        };
        let mut ctx = Ctx::new(now, &mut host, jobs);
        let Value::Object(function) = &target else { return };
        match store.invoke(&mut ctx, function, &final_args) {
            Some(result) => result,
            None => ctx.call(&target, &final_args, &given.text("entry").unwrap_or_default()),
        }
    };
    if case.halt.is_some() {
        return;
    }
    case.records[index].returned_at = Some(case.groups[group].effects.len());
    let bind = case.records[index].bind.clone();
    // engine-ts.mjs deliverCallback: a callback that returned a promise settles in the step open then too (package
    // C32: the abort executor session actions hand the abort guard is an async function).
    if kind == "call" || (kind == "callback" && !plant::on("runner-callback-settlement-unobserved")) {
        observe_settlement(jobs, &result, n);
    }
    if kind == "callback" && !plant::on("runner-callback-no-state") {
        take_state(case, index, store, &before);
    }
    match result {
        Ok(value) => {
            case.records[index].returns = Some(snapshot(&value));
            bind_slot(case, Some(n), "returns", &value, &bind);
        }
        Err(thrown) => {
            case.records[index].throws = Some(snapshot(&thrown));
            bind_slot(case, Some(n), "throws", &thrown, &bind);
        }
    }
    if plant::on("runner-handed-out-misbound") {
        // The planted difference: a handed-out name names the store's getState instead of what the step returned.
        let get_state = store
            .export(store.store())
            .map(|hook| devryan_client_engine::js::get_opt(&hook, "getState"))
            .unwrap_or(Value::Undefined);
        for request in &bind {
            if let Some(name) = request.text("name") {
                case.names.insert(name, get_state.clone());
            }
        }
    }
    if kind == "call" {
        let after = Value::Object(Obj::array(list));
        case.records[index].after = Some(snapshot(&after));
        bind_slot(case, Some(n), "after", &after, &bind);
        take_state(case, index, store, &before);
    }
}

/// Binds what a step's own slot holds at each bind path of that slot to the recording's number (or notes the failure).
fn bind_slot(case: &mut Case, n: Option<u32>, slot: &str, live: &Value, bind: &[Json]) {
    for request in bind {
        if request.text("slot").as_deref() != Some(slot) {
            continue;
        }
        let path = request.get("path").and_then(Json::as_array).unwrap_or_default();
        match at_path(live, path) {
            Some(Value::Object(found)) => {
                // Handed-out engine code (`<entry>#<n>`), which later steps call by that name.
                if let Some(name) = request.text("name") {
                    case.names.entry(name).or_insert(Value::Object(found));
                    continue;
                }
                if let Some(number) = request.integer("n") {
                    case.bound.bind(number, &found);
                }
            }
            _ => {
                let mut failure = vec![
                    ("step", n.map_or(Json::Null, |n| Json::Number(f64::from(n)))),
                    ("slot", Json::str(slot)),
                    ("path", Json::Array(path.to_vec())),
                ];
                if let Some(number) = request.get("n") {
                    failure.push(("n", number.clone()));
                }
                if let Some(name) = request.get("name") {
                    failure.push(("name", name.clone()));
                }
                case.bind_failures.push(Json::object(failure));
            }
        }
    }
}

/// The members of a step's input that carry its values (package X6b-h): packed as written while the step waits.
const HEAVY_INPUT: [&str; 3] = ["args", "value", "target"];

/// A step's input split into what the bookkeeping reads and its values written as JSON (none when it has none).
fn pack_given(given: Json) -> (Json, Option<Vec<u8>>) {
    let Json::Object(members) = given else { return (given, None) };
    let (heavy, light): (Vec<_>, Vec<_>) = members
        .into_iter()
        .partition(|(key, _)| HEAVY_INPUT.iter().any(|name| key.iter().copied().eq(name.encode_utf16())));
    if heavy.is_empty() {
        return (Json::Object(light), None);
    }
    let mut bytes = Vec::new();
    crate::json::write(&Json::Object(heavy), &mut bytes);
    (Json::Object(light), Some(bytes))
}

/// A step's whole input: what `pack_given` set apart put back (after the other members, as the input's own order
/// matters to no reader: each reads its members by name).
fn given_of(record: &Record) -> Json {
    let Some(bytes) = &record.packed else { return record.given.clone() };
    let Ok(Json::Object(heavy)) = crate::json::parse(bytes) else {
        return record.given.clone();
    };
    let mut given = record.given.clone();
    if let Json::Object(members) = &mut given {
        members.extend(heavy);
    }
    given
}

/// Appends a request's `strings` to the case's table (protocol 6): each a string, or a prefix string
/// `{"$dr":"ext","base":k,"add":"..."}` made whole from the held entry k followed by `add`.
fn add_strings(table: &mut Vec<Option<usize>>, entries: Option<&Json>) -> Result<(), String> {
    let Some(entries) = entries else { return Ok(()) };
    let longs = crate::codec::current_longs().ok_or("a string table outside a unit")?;
    let mut longs = longs.borrow_mut();
    let Some(entries) = entries.as_array() else {
        return Err("a string table that is no list".into());
    };
    for entry in entries {
        match entry {
            Json::String(text) => table.push(Some(longs.intern(text))),
            Json::Object(members) if entry.is_tag("ext") && members.len() == 3 => {
                let base = entry.integer("base").ok_or("a prefix string without its base")?;
                let Some(Json::String(add)) = entry.get("add") else {
                    return Err("a prefix string without its suffix".into());
                };
                let Some(held) = usize::try_from(base).ok().and_then(|at| table.get(at)) else {
                    return Err(format!("a prefix string named string {base} of a table of {}", table.len()));
                };
                let Some(held) = *held else {
                    return Err(format!("a prefix string named string {base}, which the case forgot"));
                };
                let held = longs.whole(held);
                let mut whole = Vec::with_capacity(held.len() + add.len());
                whole.extend_from_slice(&held);
                whole.extend_from_slice(add);
                let whole: Str = whole.into();
                table.push(Some(longs.intern(&whole)));
            }
            _ => return Err("a string table entry that is neither a string nor a prefix string".into()),
        }
    }
    Ok(())
}

/// A request's `forget` (protocol 6): the string-table entries and the recording's object numbers no later request
/// of the case names, dropped (an index stays an index; a number is never bound again).
fn apply_forget(case: &mut Case, forget: Option<&Json>) -> Result<(), String> {
    let Some(forget) = forget else { return Ok(()) };
    if !matches!(forget, Json::Object(_)) {
        return Err("a forget list that is no object".into());
    }
    for index in forget.get("strings").and_then(Json::as_array).unwrap_or_default() {
        let at = index.as_f64().filter(|at| at.fract() == 0.0 && *at >= 0.0).map(|at| at as usize);
        let Some(slot) = at.and_then(|at| case.strings.get_mut(at)) else {
            return Err(format!("a forget list named string {index:?} of a table of {}", case.strings.len()));
        };
        *slot = None;
    }
    for n in forget.get("ids").and_then(Json::as_array).unwrap_or_default() {
        let Some(n) = n.as_f64().filter(|n| n.fract() == 0.0) else {
            return Err("a forget list named an object number that is no integer".into());
        };
        case.bound.forget(n as i64);
    }
    Ok(())
}

/// A tree with the case's string-table references put back (`{"$dr":"slice","s":k}`); a forgotten entry is refused.
fn expand(node: &Json, table: &[Option<usize>]) -> Result<Json, String> {
    Ok(match node {
        Json::Array(items) => Json::Array(items.iter().map(|item| expand(item, table)).collect::<Result<_, _>>()?),
        Json::Object(members) => {
            if node.is_tag("slice") && members.len() == 2 {
                let index = node.integer("s").ok_or("a string-table reference without its index")?;
                return match table.get(usize::try_from(index).map_err(|_| "a negative string-table index")?) {
                    Some(Some(at)) => Ok(crate::codec::long_marker(*at)),
                    Some(None) => Err(format!("a tree referred to string {index}, which the case forgot")),
                    None => Err(format!("a tree referred to string {index} of a table of {}", table.len())),
                };
            }
            Json::Object(
                members
                    .iter()
                    .map(|(key, value)| Ok((key.clone(), expand(value, table)?)))
                    .collect::<Result<_, String>>()?,
            )
        }
        other => other.clone(),
    })
}

/// From this size (bytes, as written) an array or object of an `end` answer is written once, in the answer's tree table
/// (engine.mjs TREE_MIN).
const TREE_MIN: usize = 1024;

/// An `end` answer's tree table (protocol 6, package X6b-h): every array or object of TREE_MIN bytes or more is
/// written once as an entry and stands as `{"$dr":"tree","t":k}` wherever it is written, inner ones first (an entry
/// refers to earlier ones only); an escaped object's content is left as it is.
#[derive(Default)]
struct TreeTable {
    table: Vec<Json>,
    by_hash: HashMap<u64, Vec<usize>>,
}

impl TreeTable {
    fn fold(&mut self, node: Json) -> Json {
        self.walk(node).0
    }

    /// The node with its large subtrees folded, and its size as written.
    fn walk(&mut self, node: Json) -> (Json, usize) {
        match node {
            Json::Array(items) => {
                let mut size = 2;
                let items = items
                    .into_iter()
                    .map(|item| {
                        let (item, bytes) = self.walk(item);
                        size += bytes + 1;
                        item
                    })
                    .collect();
                self.share(Json::Array(items), size)
            }
            Json::Object(members)
                if !members
                    .iter()
                    .any(|(key, value)| key.iter().copied().eq("$dr".encode_utf16()) && *value == Json::str("escape")) =>
            {
                let mut size = 2;
                let members = members
                    .into_iter()
                    .map(|(key, value)| {
                        let (value, bytes) = self.walk(value);
                        size += key.len() + 4 + bytes;
                        (key, value)
                    })
                    .collect();
                self.share(Json::Object(members), size)
            }
            // A string's size is its length (a close estimate: the table's threshold need not be exact).
            Json::String(text) => {
                let size = text.len() + 2;
                (Json::String(text), size)
            }
            other @ Json::Object(_) => {
                let mut bytes = Vec::new();
                crate::json::write(&other, &mut bytes);
                let size = bytes.len();
                (other, size)
            }
            other => (other, 8),
        }
    }

    fn share(&mut self, node: Json, size: usize) -> (Json, usize) {
        if size < TREE_MIN {
            return (node, size);
        }
        let mut bytes = Vec::new();
        crate::json::write(&node, &mut bytes);
        let mut hasher = std::hash::DefaultHasher::new();
        std::hash::Hash::hash(&bytes, &mut hasher);
        let hash = std::hash::Hasher::finish(&hasher);
        let found = self
            .by_hash
            .get(&hash)
            .and_then(|bucket| bucket.iter().copied().find(|at| self.table[*at] == node));
        let at = found.unwrap_or_else(|| {
            self.table.push(node);
            self.by_hash.entry(hash).or_default().push(self.table.len() - 1);
            self.table.len() - 1
        });
        (Json::object(vec![("$dr", Json::str("tree")), ("t", Json::Number(at as f64))]), 22)
    }
}

/// How many of the newest entries a string is tried against as the prefix it extends (engine.mjs PREFIX_CANDIDATES).
const PREFIX_CANDIDATES: usize = 8;

/// An `end` answer's string table (engine.mjs shareStrings, prefixEntries): a long string the case holds
/// (`codec::LongStrings`) is written as the string it extends and what it adds, after that string; any other long
/// string whole, or as the extension of the longest of the PREFIX_CANDIDATES entries before it that it starts with.
#[derive(Default)]
struct AnswerStrings {
    entries: Vec<AnswerString>,
    known: HashMap<Str, usize>,
    longs: HashMap<usize, usize>,
}

enum AnswerString {
    Whole(Str),
    Extends(usize, Str),
}

impl AnswerStrings {
    /// `node` with its long strings put in the table.
    fn share(&mut self, node: &Json) -> Json {
        if let Some(at) = crate::codec::long_of(node) {
            return Self::slice(self.long(at));
        }
        match node {
            Json::String(text) if text.len() >= LONG_STRING => {
                let index = match self.known.get(text) {
                    Some(index) => *index,
                    None => {
                        self.entries.push(AnswerString::Whole(text.clone()));
                        self.known.insert(text.clone(), self.entries.len() - 1);
                        self.entries.len() - 1
                    }
                };
                Self::slice(index)
            }
            Json::Array(items) => Json::Array(items.iter().map(|item| self.share(item)).collect()),
            Json::Object(members) => Json::Object(members.iter().map(|(key, value)| (key.clone(), self.share(value))).collect()),
            other => other.clone(),
        }
    }

    fn slice(index: usize) -> Json {
        Json::object(vec![("$dr", Json::str("slice")), ("s", Json::Number(index as f64))])
    }

    /// The entry of the case's long string `at`, the strings it extends written first.
    fn long(&mut self, at: usize) -> usize {
        let Some(longs) = crate::codec::current_longs() else {
            return self.entries.len();
        };
        let longs = longs.borrow();
        let mut missing = Vec::new();
        let mut next = Some(at);
        while let Some(index) = next.filter(|index| !self.longs.contains_key(index)) {
            missing.push(index);
            next = longs.parts(index).0;
        }
        for index in missing.into_iter().rev() {
            let (base, add) = longs.parts(index);
            self.entries.push(match base {
                Some(base) => AnswerString::Extends(self.longs[&base], add),
                None => AnswerString::Whole(add),
            });
            self.longs.insert(index, self.entries.len() - 1);
        }
        self.longs[&at]
    }

    fn entries(self) -> Vec<Json> {
        let whole_of = |index: usize| match &self.entries[index] {
            AnswerString::Whole(text) => Some(text),
            AnswerString::Extends(..) => None,
        };
        (0..self.entries.len())
            .map(|index| match &self.entries[index] {
                AnswerString::Extends(base, add) => ext_entry(*base, add.clone()),
                AnswerString::Whole(text) => {
                    let mut base: Option<usize> = None;
                    for back in (index.saturating_sub(PREFIX_CANDIDATES)..index).rev() {
                        let Some(candidate) = whole_of(back) else { continue };
                        if base.is_none_or(|base| candidate.len() > whole_of(base).map_or(0, |text| text.len())) && text.starts_with(candidate) {
                            base = Some(back);
                        }
                    }
                    match base {
                        Some(base) => ext_entry(base, text[whole_of(base).map_or(0, |text| text.len())..].into()),
                        None => Json::String(text.clone()),
                    }
                }
            })
            .collect()
    }
}

fn ext_entry(base: usize, add: Str) -> Json {
    Json::object(vec![("$dr", Json::str("ext")), ("base", Json::Number(base as f64)), ("add", Json::String(add))])
}
