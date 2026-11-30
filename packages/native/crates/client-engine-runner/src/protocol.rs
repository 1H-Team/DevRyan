//! Engine protocol 5 (scripts/client-conformance/engine.mjs; docs/TESTING.md,
//! "What package C0i's runner must implement"), for the families
//! `devryan-client-engine` implements. One request per line in, one answer
//! per line out, each with its request's `id`.
//!
//! What it implements: `hello` (protocol 5, and the families it runs),
//! `open` (a family it implements, checked against the port map's
//! descriptor; any other is refused as not ported, `notPorted: true`),
//! `case`, `step` (held deliveries, `together` members, groups cut as the
//! checklist says, each step's `group`, `openedAt` and `returnedAt`, the
//! group's one effect list, binds of the step's own slots, the arguments
//! after the call and a draft's change set), `end` (every value slot of the
//! case in one identity scope, long strings in a string table), `close` and
//! `stop`. A family is called with a context (`devryan_client_engine::ctx`):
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
//! What it refuses, loudly: a family it does not implement (`open`), a
//! family whose descriptor gives it other ports, injected ports, store or
//! module state than its Rust port has, a planted TypeScript copy or
//! load-time port data (`open` fails), a `seed` of a family without state, a
//! promise as a port's answer, a call of a function no port declares, an
//! object handed in where the port map has an injected port, a callback whose
//! target the module did not make (`rebuild`), a seed while a listener of an
//! earlier case is subscribed (`rebuild`), a timer firing of a timer the case
//! did not set or cleared (`fired-unknown-timer`), and a `get`, a `new` of
//! anything but a class export, a settle, an input nested
//! in a port call (the step halts `unplaced`, which the replayer counts as
//! inconclusive, never as reproduced).

use std::collections::{HashMap, HashSet};

use devryan_client_engine::ctx::{Ctx, Halted, Host, Jobs, Quiet};
use devryan_client_engine::families::store::{STORE_API, StoreInstance};
use devryan_client_engine::families::{FAMILIES, Family, Instance, family};
use devryan_client_engine::js::{Js, Kind, Obj, Props, Str, Value};
use devryan_client_engine::plant;
use devryan_client_engine::toys::TOYS;

use crate::codec::{Part, Snapshot, at_path, changed_paths, emit_slots, identity_paths, paths_value, rebuild, snapshot};
use crate::json::Json;

pub const PROTOCOL: f64 = 5.0;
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
    given: Json,
    /// The answers the step's env holds for its effects and those of its nested inputs.
    env: Vec<Json>,
    bind: Vec<Json>,
    together: bool,
    /// The step carries inputs the test made inside its port calls (`during`).
    nested: bool,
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

struct Case {
    bound: HashMap<i64, Obj>,
    strings: Vec<Str>,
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
    case: Option<Case>,
    /// How many cases the unit opened, and the timer handles its cases made (see `Case::handles`).
    cases: u64,
    handles: HashMap<u64, (u64, usize)>,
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
    /// Handles one request; `true` as the second value when the process must stop after answering.
    pub fn handle(&mut self, request: &Json) -> (Answer, bool) {
        let op = request.text("op").unwrap_or_default();
        let unit = request.integer("unit");
        let answer = match op.as_str() {
            "hello" => Answer::Ok(vec![
                ("engine", Json::str("rust")),
                ("protocol", Json::Number(PROTOCOL)),
                ("families", Json::Array(implemented().into_iter().map(Json::str).collect())),
            ]),
            "stop" => return (Answer::Ok(Vec::new()), true),
            "open" => match unit {
                Some(unit) => self.open(unit, request),
                None => fail("open needs a unit"),
            },
            "case" | "seed" | "step" | "end" | "close" => match unit {
                Some(id) if self.units.contains_key(&id) => match op.as_str() {
                    "case" => self.open_case(id),
                    "seed" => self.seed(id, request),
                    "step" => self.step(id, request.get("step").unwrap_or(&Json::Null)),
                    "end" => self.end(id),
                    _ => {
                        self.units.remove(&id);
                        Answer::Ok(vec![("between", Json::Array(Vec::new()))])
                    }
                },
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
        type Item = (String, Option<String>, i64, Option<String>, String, bool, bool);
        let mut injected: Vec<Item> = Vec::new();
        for item in descriptor.get("injected").and_then(Json::as_array).unwrap_or_default() {
            let known = matches!(item, Json::Object(members) if members.iter().all(|(key, _)| ["entry", "member", "arg", "key", "name", "reason", "onlyFunction", "perStep"].contains(&String::from_utf16_lossy(key).as_str())));
            match (item.text("entry"), item.integer("arg"), item.text("name")) {
                (Some(entry), Some(arg), Some(port)) if known => injected.push((
                    entry,
                    item.text("member"),
                    arg,
                    item.text("key"),
                    port,
                    item.get("onlyFunction").is_some_and(Json::is_true),
                    item.get("perStep").is_some_and(Json::is_true),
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
                )
            })
            .collect();
        if let Some(store) = family.store {
            wanted_injected.push((format!("{store}.setState"), None, 0, None, "updater".into(), true, false));
            wanted_injected.push((format!("{store}.subscribe"), None, 0, None, "subscriber".into(), true, true));
            wanted_injected.push((format!("{store}.subscribe"), None, 1, None, "subscriber.listener".into(), true, true));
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
        if request.get("plants").and_then(Json::as_array).is_some_and(|plants| !plants.is_empty()) {
            return fail("the Rust runner cannot load planted copies of TypeScript modules (a Rust planted difference is chosen with --plant)");
        }
        if request
            .get("load")
            .and_then(|load| load.get("portData"))
            .is_some_and(|data| matches!(data, Json::Object(members) if !members.is_empty()))
        {
            return fail(format!("the recording gives {name} load-time port data, which its Rust port does not read"));
        }
        let mut drafts = HashMap::new();
        for entry in descriptor.get("entries").and_then(Json::as_array).unwrap_or_default() {
            if let (Some(export), Some(draft)) = (entry.text("export"), entry.integer("draft")) {
                drafts.insert(export, draft as usize);
            }
        }
        self.units.insert(
            id,
            Unit {
                family,
                instance: family.open(),
                drafts,
                port_names,
                unordered,
                case: None,
                cases: 0,
                handles: HashMap::new(),
            },
        );
        Answer::Ok(vec![
            ("exports", Json::Array(family.exports.iter().map(|name| Json::str(name)).collect())),
            ("portObjects", Json::Array(Vec::new())),
            ("load", Json::Array(Vec::new())),
        ])
    }

    fn open_case(&mut self, id: i64) -> Answer {
        let Some(unit) = self.units.get_mut(&id) else { return fail("no unit") };
        if unit.case.is_some() {
            return fail("a case is open: end it first");
        }
        unit.case = Some(Case {
            bound: HashMap::new(),
            strings: Vec::new(),
            records: Vec::new(),
            held: Vec::new(),
            groups: Vec::new(),
            next_n: 1,
            halt: None,
            bind_failures: Vec::new(),
            port_calls: 0,
            injected: HashMap::new(),
            outside: Vec::new(),
            names: HashMap::new(),
            entry: None,
            end: None,
            ordinal: unit.cases + 1,
            timers: Vec::new(),
            timer_names: Vec::new(),
            pending_at_end: None,
            handles: std::mem::take(&mut unit.handles),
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
        for text in request.get("strings").and_then(Json::as_array).unwrap_or_default() {
            match text {
                Json::String(text) => case.strings.push(text.clone()),
                _ => return fail("a string table entry that is no string"),
            }
        }
        let tree = match expand(request.get("state").unwrap_or(&Json::Null), &case.strings) {
            Ok(tree) => tree,
            Err(error) => return fail(error),
        };
        if let Err(detail) = seed_state(case, store, &tree) {
            case.halt = Some(Halt {
                step: None,
                check: "rebuild",
                detail: format!("the recorded entry state could not be seeded: {detail}"),
            });
            return Answer::Ok(vec![("seeded", Json::Bool(false))]);
        }
        take_entry(case, store, request.get("bind").and_then(Json::as_array).unwrap_or_default());
        Answer::Ok(vec![("seeded", Json::Bool(true))])
    }

    fn step(&mut self, id: i64, message: &Json) -> Answer {
        let Some(unit) = self.units.get_mut(&id) else { return fail("no unit") };
        let family = unit.family;
        let Unit {
            instance,
            drafts,
            port_names,
            unordered,
            case,
            ..
        } = unit;
        let Some(case) = case.as_mut() else { return fail("no case is open") };
        let names = Names { ports: port_names, unordered };
        if let Some(halt) = &case.halt {
            return Answer::Ok(vec![("halted", halt.json()), ("skipped", Json::Bool(true))]);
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
        for text in message.get("strings").and_then(Json::as_array).unwrap_or_default() {
            match text {
                Json::String(text) => case.strings.push(text.clone()),
                _ => return fail("a string table entry that is no string"),
            }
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
        // A step's nested inputs keep the numbers right after it (they are never delivered here: see `deliver`).
        case.next_n += 1 + nested_count(message);
        let record = Record {
            n,
            echo,
            together: given.get("together").is_some_and(Json::is_true),
            nested: message.get("during").and_then(Json::as_array).is_some_and(|items| !items.is_empty()),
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
        };
        case.records.push(record);
        let index = case.records.len() - 1;
        case.held.push(index);
        if message.get("hold").is_some_and(Json::is_true) {
            return Answer::Ok(vec![("halted", Json::Null), ("held", Json::Bool(true))]);
        }
        let delivery: Vec<usize> = std::mem::take(&mut case.held);
        // Groups (protocol 5): the first member of a delivery starts one, and so does every later member that did not
        // arrive together with the one before it (an immediate answer would join too; no family here gets a promise).
        // A group answers from one list, its steps' envs in order, and pools their binds.
        for (at, member) in delivery.iter().enumerate() {
            if at == 0 || !case.records[*member].together {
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
        }
        let mut jobs = Jobs::default();
        for (at, member) in delivery.iter().enumerate() {
            if case.halt.is_some() {
                break;
            }
            deliver(family, instance.as_mut(), drafts, &names, case, &mut jobs, *member);
            // A member that did not come together with the next runs its continuations before the next is delivered
            // (the next comes once the engine ran out); members that came together are delivered first.
            let next_together = delivery.get(at + 1).is_some_and(|next| case.records[*next].together);
            if !next_together && case.halt.is_none() {
                run_jobs(&names, case, &mut jobs, *member);
            }
        }
        Answer::Ok(vec![("halted", case.halt.as_ref().map_or(Json::Null, Halt::json))])
    }

    fn end(&mut self, id: i64) -> Answer {
        let Some(unit) = self.units.get_mut(&id) else { return fail("no unit") };
        let Some(mut case) = unit.case.take() else { return fail("no case is open") };
        unit.handles = std::mem::take(&mut case.handles);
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
        let mut places: Vec<[Option<usize>; 8]> = Vec::new();
        for record in &case.records {
            let mut place = [None; 8];
            for (at, slot) in [
                &record.args,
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
        let trees = emit_slots(&slots);
        let tree = |at: Option<usize>| at.map(|at| trees[at].clone());
        let mut steps = Vec::with_capacity(case.records.len());
        for (record, place) in case.records.iter().zip(&places) {
            let mut input = record.echo.clone();
            if let Some(args) = tree(place[0]) {
                input.push(("args", args));
            }
            if let Some(target) = tree(place[1]) {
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
                ("returns", place[2]),
                ("throws", place[3]),
                ("after", place[4]),
                ("changes", place[5]),
                ("state", place[6]),
                ("stateChanges", place[7]),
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
                        Json::object(out)
                    })
                    .collect();
                Json::object(vec![("effects", Json::Array(effects))])
            })
            .collect();
        let mut table: Vec<Str> = Vec::new();
        let mut known: HashMap<Str, usize> = HashMap::new();
        let steps = share_strings(&Json::Array(steps), &mut table, &mut known);
        let groups = share_strings(&Json::Array(groups), &mut table, &mut known);
        let mut members = vec![("steps", steps), ("groups", groups)];
        if let Some(entry) = tree(entry_place) {
            members.push(("entry", share_strings(&entry, &mut table, &mut known)));
        }
        if let Some(end) = tree(end_place) {
            members.push(("end", share_strings(&end, &mut table, &mut known)));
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
            ("strings", Json::Array(table.into_iter().map(Json::String).collect())),
            ("halt", case.halt.as_ref().map_or(Json::Null, Halt::json)),
            ("outside", Json::Array(case.outside)),
            ("bindFailures", Json::Array(case.bind_failures)),
            ("flags", Json::Array(Vec::new())),
        ]);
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
    ports: &'u HashMap<String, Str>,
    unordered: &'u HashSet<String>,
}

/// Answers a family's observables from the group's env (the context's host).
struct CaseHost<'c, 'u> {
    case: &'c mut Case,
    names: &'c Names<'u>,
    group: usize,
    /// The step that is open (a halt names it).
    n: u32,
}

impl CaseHost<'_, '_> {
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
    fn call_named(&mut self, name: Str, args: &[Value]) -> Result<Js, Halted> {
        self.case.port_calls += 1;
        let list = Value::Object(Obj::array(args.to_vec()));
        let group = self.group;
        let index = self.case.groups[group].effects.len();
        self.case.groups[group].effects.push(Effect {
            kind: "port",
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
        });
        let binds = self.case.groups[group].binds.clone();
        let n = self.n;
        let position = if plant::on("runner-effect-bind-next-index") { index + 1 } else { index };
        bind_slot(self.case, Some(n), &format!("effects.{position}.args"), &list, &binds);
        let item = self.take("port", &name, None)?;
        if let Some(thrown) = item.get("throws") {
            let thrown = self.rebuild(thrown)?;
            self.case.groups[group].effects[index].throws = Some(snapshot(&thrown));
            return Ok(Err(thrown));
        }
        let answer = item.get("answer").cloned().unwrap_or(Json::Null);
        let promise = |node: &Json| node.is_tag("promise") || (node.is_tag("id") && node.get("value").is_some_and(|value| value.is_tag("promise")));
        if promise(&answer) {
            return Err(self.halt(
                "unplaced",
                format!(
                    "a promise as the answer of {}: the Rust runner does not settle answers yet",
                    String::from_utf16_lossy(&name)
                ),
            ));
        }
        let answer = self.rebuild(&answer)?;
        self.case.groups[group].effects[index].answer = Some(snapshot(&answer));
        Ok(Ok(answer))
    }

    fn rebuild(&mut self, tree: &Json) -> Result<Value, Halted> {
        match rebuild(tree, &mut self.case.bound) {
            Ok(value) => Ok(value),
            Err(error) => Err(self.halt("rebuild", error.0)),
        }
    }
}

impl Host for CaseHost<'_, '_> {
    fn port(&mut self, port: &str, args: &[Value]) -> Result<Js, Halted> {
        let Some(name) = self.names.ports.get(port).cloned() else {
            return Err(self.halt("unplaced", format!("the Rust port called {port}, which the port map does not give it")));
        };
        self.call_named(name, args)
    }

    fn port_object(&mut self, export: &str) -> Result<Value, Halted> {
        let Some(name) = self.names.ports.get(export).cloned() else {
            return Err(self.halt("unplaced", format!("the Rust port holds {export}, which the port map does not give it")));
        };
        // The TypeScript engine's module port object is one per unit; no family hands it to a slot, so a fresh
        // object of that name is the same to every observer.
        Ok(Value::Object(Obj::new(Kind::Port(name), Props::default())))
    }

    fn port_member(&mut self, port: &Str, key: &Str) -> Result<Value, Halted> {
        // engine-ts.mjs portObjectStub: the first unused env item from the group's next one that reads this member
        // or calls `<port>.<key>` decides; a call makes the member a port function (its call is the effect).
        let function: Str = [&port[..], &[u16::from(b'.')], &key[..]].concat().into();
        let group = &self.case.groups[self.group];
        let is = |item: &Json, kind: &str, name: &Str, member: Option<&Str>| {
            item.text("kind").as_deref() == Some(kind)
                && item.get("port").and_then(Json::as_str) == Some(name)
                && member.is_none_or(|member| item.get("key").and_then(Json::as_str) == Some(member))
        };
        let called = !plant::on("runner-port-member-always-read")
            && (group.env_next..group.env.len())
                .filter(|at| !group.used.contains(at))
                .map(|at| &group.env[at])
                .find(|item| is(item, "read", port, Some(key)) || is(item, "port", &function, None))
                .is_some_and(|item| item.text("kind").as_deref() == Some("port"));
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
            });
        }
        Ok(value)
    }

    fn call_port(&mut self, port: &Str, args: &[Value]) -> Result<Js, Halted> {
        self.call_named(port.clone(), args)
    }

    fn refuse(&mut self, detail: String) -> Halted {
        self.halt("unplaced", detail)
    }

    fn injected(&mut self, function: &Obj) -> Option<Str> {
        self.case.injected.get(&function.id()).cloned()
    }

    fn clock(&mut self, source: &str, now: Option<f64>) -> Result<Value, Halted> {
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
            });
        }
        Ok(value)
    }

    fn notify(&mut self, state: &Value, previous: &Value) -> Result<(), Halted> {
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
        let named = self.case.groups[group]
            .binds
            .iter()
            .find(|request| request.get("timer").is_some() && request.integer("index") == Some(index as i64))
            .and_then(|request| request.integer("timer"));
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
        self.case.groups[group].effects.push(effect);
        Ok(Value::Object(handle))
    }

    fn clear_timer(&mut self, handle: &Value) -> Result<(), Halted> {
        // engine-ts.mjs clearTimer: a handle of this case's timer names it; any other (the test's, one rebuilt from the
        // recording, one of an earlier case) is named by itself.
        let known = match handle {
            Value::Object(object) => self.case.handles.get(&object.id()).copied(),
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
        });
        Ok(value)
    }
}

/// Runs the delivery's continuations to quiescence; what they throw uncaught is the case's `outside`.
fn run_jobs(names: &Names<'_>, case: &mut Case, jobs: &mut Jobs, member: usize) {
    let n = case.records[member].n;
    let group = case.records[member].group.unwrap_or(0);
    let now = case.records[member].given.get("now").and_then(Json::as_f64);
    let quiet = {
        let mut host = CaseHost { case, names, group, n };
        jobs.run(now, &mut host)
    };
    for thrown in jobs.take_uncaught() {
        case.outside.push(Json::object(vec![(
            "what",
            Json::String(format!("uncaught {}", describe(&thrown)).encode_utf16().collect::<Vec<u16>>().into()),
        )]));
    }
    if quiet == Quiet::Endless {
        case.halt.get_or_insert(Halt {
            step: Some(n),
            check: "quiescence",
            detail: format!("the step was still running after {} jobs", devryan_client_engine::ctx::JOB_LIMIT),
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
    let given = case.records[index].given.clone();
    let kind = given.text("kind").unwrap_or_default();
    let group = case.records[index].group.unwrap_or(0);
    // An input with a synchronous part opens before it (a settle would open at its promise's first reaction).
    if kind != "settle" {
        case.records[index].opened_at = Some(case.groups[group].effects.len());
    }
    let nested = case.records[index].nested;
    if nested {
        unplaced(case, "inputs nested in a port call, which the Rust runner does not deliver yet".into());
        return;
    }
    if kind == "timer" {
        deliver_timer(instance, names, case, jobs, index);
        return;
    }
    if instance.store().is_some() {
        deliver_store(family, instance, names, case, jobs, index);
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
    for item in family.injected.iter().filter(|item| injected_for(item, &entry)) {
        let holder = list.get(item.arg).cloned().unwrap_or(Value::Undefined);
        let Value::Object(holder) = holder else { continue };
        let Some(key) = item.key else {
            if !holder.is_function() && item.only_function {
                continue;
            }
            if !holder.is_function() {
                unplaced(
                    case,
                    format!("an object handed in as the injected port {}, which the Rust runner does not deliver", item.name),
                );
                return;
            }
            if instance.owns(&holder) {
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
            Some(Value::Object(_)) => {
                unplaced(
                    case,
                    format!("an object handed in as the injected port {}, which the Rust runner does not deliver", item.name),
                );
                return;
            }
            _ => {}
        }
    }
    let draft = drafts.get(&entry).copied();
    let before = draft.map(|at| identity_paths(list.get(at).unwrap_or(&Value::Undefined)));
    let now = given.get("now").and_then(Json::as_f64);
    let result = {
        let mut host = CaseHost { case, names, group, n };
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
    let given = case.records[index].given.clone();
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
        let mut host = CaseHost { case, names, group, n };
        let mut ctx = Ctx::new(now, &mut host, jobs);
        instance.invoke(&mut ctx, &target, &list)
    };
    if case.halt.is_some() {
        return;
    }
    case.records[index].returned_at = Some(case.groups[group].effects.len());
    let bind = case.records[index].bind.clone();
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
    let given = case.records[index].given.clone();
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
        let mut host = CaseHost { case, names, group, n };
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
    fn prebind(node: &Json, live: &Value, depth: u32, bound: &mut HashMap<i64, Obj>) {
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
fn deliver_store(family: &'static Family, instance: &mut dyn Instance, names: &Names<'_>, case: &mut Case, jobs: &mut Jobs, index: usize) {
    let n = case.records[index].n;
    let halt = |case: &mut Case, check: &'static str, detail: String| {
        case.halt.get_or_insert(Halt { step: Some(n), check, detail });
    };
    let Some(store) = instance.store() else { return };
    let given = case.records[index].given.clone();
    let kind = given.text("kind").unwrap_or_default();
    let group = case.records[index].group.unwrap_or(0);
    if case.records[index].nested {
        halt(
            case,
            "unplaced",
            "inputs nested in a port call, which the Rust runner does not deliver yet".into(),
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
    let mut final_args = list.clone();
    if kind == "call" {
        let entry = given.text("entry").unwrap_or_default();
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
    }
    case.records[index].args = Some(snapshot(&Value::Object(args)));
    if kind == "callback" {
        case.records[index].target = Some(snapshot(&target));
    }
    let before = state_paths(store);
    let now = given.get("now").and_then(Json::as_f64);
    let result = {
        let mut host = CaseHost { case, names, group, n };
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
                    case.bound.entry(number).or_insert(found);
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

/// A tree with the case's string-table references put back (`{"$dr":"slice","s":k}`).
fn expand(node: &Json, table: &[Str]) -> Result<Json, String> {
    Ok(match node {
        Json::Array(items) => Json::Array(items.iter().map(|item| expand(item, table)).collect::<Result<_, _>>()?),
        Json::Object(members) => {
            if node.is_tag("slice") && members.len() == 2 {
                let index = node.integer("s").ok_or("a string-table reference without its index")?;
                return table
                    .get(usize::try_from(index).map_err(|_| "a negative string-table index")?)
                    .map(|text| Json::String(text.clone()))
                    .ok_or_else(|| format!("a tree referred to string {index} of a table of {}", table.len()));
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

/// Long strings of a tree put in the answer's string table (engine.mjs shareStrings).
fn share_strings(node: &Json, table: &mut Vec<Str>, known: &mut HashMap<Str, usize>) -> Json {
    match node {
        Json::String(text) if text.len() >= LONG_STRING => {
            let index = *known.entry(text.clone()).or_insert_with(|| {
                table.push(text.clone());
                table.len() - 1
            });
            Json::object(vec![("$dr", Json::str("slice")), ("s", Json::Number(index as f64))])
        }
        Json::Array(items) => Json::Array(items.iter().map(|item| share_strings(item, table, known)).collect()),
        Json::Object(members) => Json::Object(members.iter().map(|(key, value)| (key.clone(), share_strings(value, table, known))).collect()),
        other => other.clone(),
    }
}
