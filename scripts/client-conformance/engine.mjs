// What the replayer of the client engine conformance harness needs from "an
// engine" (design file 29 §4.3, §6; package C0d), and the client side of it.
// The TypeScript engine (engine-ts.mjs, run by Bun) is its first
// implementation; a Rust runner is meant to implement the same protocol, so
// that the replayer, its comparison and its outcomes stay as they are and only
// the engine process changes (replay.mjs `--engine=` points it at another one).
//
// PROTOCOL 6 (package X6b-h: `forget` lists and prefix strings, so a case
// costs what it holds live, not every value it ever named; 5, package C0g
// fix round, was one ordered sequence of effects per
// group, positions instead of per-step effect lists, binds by group position;
// 4 was transports and inputs placed in their microtask drain, 3 calls,
// timers, promise answers and state, 2 synchronous calls only). One engine
// process, one JSON request per line on
// its stdin, one JSON response per line on its stdout, each response carrying
// the `id` of its request. Values are codec trees (codec.mjs), never live
// objects. The engine is told what a real engine needs to run a step and
// nothing that names or locates a recorded case: no case id, test file, test
// name, container or recording path, no step number (steps are delivered in
// order; the engine numbers them 1, 2, ... itself), and none of the recorded
// outputs (returns, throws, after, changes, states, effect arguments). The
// mapping from what the engine is sent to the recorded case stays in the
// replayer. What the engine is told of a recorded output is only where an
// object it makes sits, so a later input can name it again (`bind`), and the
// recording's own names for its port calls, timers and handed-out engine code.
//
//   {id, op:"hello", protocol}                  -> {id, ok, engine, protocol}
//       The replayer refuses an engine whose `protocol` is not PROTOCOL.
//   {id, op:"open", unit, family, plants?, load?, engine?} -> {id, ok, exports, engine?}
//       `unit` is an opaque number of the run. A unit is one fresh module
//       instance of a family, all of whose module state starts as the module's
//       own load leaves it. Every case of the unit runs on it, in the order the
//       replayer sends them. `family` is {name, module, entries: [{export,
//       draft?}], injected: [{entry, member?, arg, key?, name}], ports:
//       [{module, export, name}], unordered: [port], store?, moduleState?:
//       {bindings}}, module paths absolute (what a TypeScript engine loads; a
//       Rust runner maps the family name to its module); `plants` is a list of
//       {module, source}: the engine loads `source` in place of that module's
//       file (a planted difference; never written). `load` (protocol 4) is
//       what the family's module graph took when it loaded, the same for every
//       case of the container: `portData`, a data port export's value by port
//       name (a client id the module drew), which the module must get instead
//       of what the engine's own load made. `engine` (package C16b, decision
//       CD6) is the JavaScript engine the recording ran on (`javascriptcore`,
//       `v8`, from the container header): the engine follows its job order at
//       its engine-dependent sites and names the engine it took in its answer,
//       or refuses the open when it cannot reproduce that engine. `family.wrapAnswers` names the ports
//       whose answers with behaviour are port objects a microtask later (and
//       every port named after one of them). A stateful family (`store`:
//       a zustand store export; `moduleState`: module bindings no export
//       exposes) has a state, `{store?: <the store's state>, module?:
//       {<binding>: <value>}}`; the engine subscribes a listener of its own to
//       the store before any case, so every notification is an effect.
//   {id, op:"case", unit}                       -> {id, ok, between}
//       Opens a case: a fresh identity scope, port-call, timer and handed-out
//       numbering and halt state. `between` lists what the unit noted while no
//       case was open since its previous case ended (an effect, an uncaught
//       error): the replayer charges it to that previous case (check `outside`).
//   {id, op:"seed", unit, state, bind?, strings?, forget?} -> {id, ok, seeded}
//       Before a stateful case's first step: brings the family's state to the
//       recorded `state` tree (its `const` containers in place, its `let`
//       bindings assigned, the store's state replaced with its actions kept),
//       none of it an effect. Sent for a case alone, and in file order where the
//       recording says the state moved since the case before ended (the case
//       before was not judged, or code no step holds moved it). The entry state
//       the engine then holds is reported (`entry`) and compared.
//   {id, op:"step", unit, step}                 -> {id, ok, halted}
//       `step` is {input, env, bind, during?, late?, hold?, entryBind?, strings?, forget?}.
//       `input` is one of: {kind:"call"|"new"|"get", entry, args, now} (an
//       export of the module; `<store>.<action>`, `<store>.setState`,
//       `<store>.subscribe`; or engine code a step handed the test,
//       `<entry>#<n>`, and members read from it, the last one the method or
//       getter); {kind:"timer", id, now} (a timer this case set fires: `id` is
//       the recording's name of it, which `bind` gave the engine when it set
//       the timer; one it never set, cleared, or (a timeout) already ran halts
//       the case `fired-unknown-timer`); {kind:"settle", port, call, outcome,
//       value, now} (a port's promise answer settles: `call` is the
//       recording's name of the port call, given in that call's env item; an
//       unknown one halts `settled-unknown-call`); {kind:"callback", port,
//       args, target, now} (the test calls a function the engine handed a port:
//       `target` names it by identity). The engine rebuilds the arguments from
//       the trees (an `id` n the case already bound is that very object,
//       brought to the content the tree gives it; a new n is a new object,
//       bound to n), delivers the input, and runs to quiescence (no job of the
//       step left) before it answers. `now` is the clock value of the step.
//       `env` is what the step's effects were answered with, in recorded
//       order, and nothing else (protocol 5: a top-level step's env answers
//       its own effects and those of the inputs nested in its port calls, in
//       the order they were made, and a nested input's env is empty; the
//       engine answers a GROUP's effects from one list, the concatenation of
//       its top-level steps' envs, whichever step makes them): {kind:"port", port, call, answer | throws},
//       {kind:"read", port, key, value} (a data member of a port object the
//       engine was answered with), {kind:"clock", source, value},
//       {kind:"draw", source, value}, and (protocol 4) {kind:"new", port, call,
//       answer | throws} (a port function constructed: a socket) and reads of
//       the port `globalThis` (`key` a transport or DOM global the engine reads
//       itself: fetch, WebSocket, EventSource, localStorage, sessionStorage,
//       document, window, navigator; `value` undefined, a port function or a
//       port object), and (package C16c, an added kind of protocol 5)
//       {kind:"keys", port, value, functions?} (the own keys of a port object
//       the module listed, a spread: the keys in order and those holding a
//       function, whose later read is the port function `<port>.<key>` with no
//       read). A port call, read, keys, clock read or draw is
//       served the next item when that item is of its kind and name; anything
//       else halts the case (check `effect-order` when what was asked is later
//       in `env`, `unanswered` when it is not there). An answer {"$dr":
//       "promise"} is a promise the engine holds until a `settle` input names
//       its call; an answer {"$dr":"port"} is a port object whose member reads
//       are answered by `read` items and whose methods are port calls
//       `<port>.<member>` (a symbol-keyed method too: `<port>.Symbol(Symbol.
//       asyncIterator)`, so an answered async iterator is driven by `next`
//       calls whose promise answers settle with `{value, done}`); writing a
//       member is a `set` effect {port, key, value}, and a function written so
//       (a socket's onmessage) is the engine's own, called back by a
//       `callback` input. A function node with a `port` is a port function:
//       calling it is a port call, `new` a `new` effect, and its members
//       (`<port>.<member>`) port functions. Timers never run on their own: `timer.set` and
//       `timer.clear` are effects, and a firing is an input. `bind` lists
//       {slot, path, n} (when the engine takes that output slot: returns,
//       throws, after, changes, state, stateChanges, effects.<i>.args,
//       effects.<i>.state, effects.<i>.value; the object at `path` in it is the
//       recording's n from then on), {slot, path, name} (the value there is
//       the handed-out engine code `name`) and {timer, index} (the
//       index-th timer is the recording's timer `timer`). Protocol 5: an
//       `effects.<i>` slot and a {timer, index} name a position in the step's
//       GROUP (its i-th effect, its index-th timer set), whichever step of the
//       group makes it; the engine pools the binds of a group's steps. Binding tells where
//       an object sits in an output, never what the output holds. `during`
//       lists {call, step}: inputs the test made inside that port call of this
//       step (a subscriber calling back into the store), each delivered,
//       synchronously and as a step of its own, inside that call before it
//       answers. `late` says the test had ended before this input came (the
//       end state, and the pending timers, are those the test ended with); a
//       timer firing is never late (one that fires after its test ended is no
//       step: C0e fix round). `hold` (protocol 4) says the next input arrived
//       in the same microtask drain in a way the engine must reproduce, so it
//       keeps this one and delivers the group when a step comes without
//       `hold`: an input with `together` (it arrived before any microtask the
//       one before it started had run) is delivered right after the one
//       before it opened, and the one before forwards to it (what lands there
//       afterwards is the later input's); a settle with `immediate: g` (its
//       port's own promise settled g microtask generations after the call, in
//       the call's drain) is given by the call itself, through the same
//       promises as the recorder's (the port's own, then for a wrapAnswers
//       port the one the module holds a microtask later), g generations of a
//       no-op marker chain after the call, and never before a call or
//       callback of the group before it; any other input is delivered once
//       the engine has run out. An input opens when it is delivered (a call,
//       callback or timer: before its synchronous part; a settle: at the first
//       reaction of its promise, which the engine registers before the
//       module's). Steps are numbered in the recording's order, a step's
//       nested inputs right after it. `entryBind` binds the entry
//       state. `strings` (optional) are long strings added to the case's
//       string table (below), in order. `forget` (protocol 6, optional, on a
//       `seed` and on a step sent without `hold`) is {strings?, ids?}: the
//       string-table indices and the recording's object numbers no later
//       request of the case names (below).
//   {id, op:"end", unit}                        -> {id, ok, replayed}
//       Closes the case: `replayed` is {steps, groups, entry?, end?, pending,
//       halt, outside, bindFailures, strings?, held} with every value slot of the
//       case written in one identity scope (codec emitSlots). GROUPS (protocol
//       5): a group starts at every input delivered once the engine ran out
//       (a top-level step that came neither `together` with the held one
//       before it nor as an `immediate` answer to a call of its own
//       delivery), runs to the quiescence of what it set in motion, and holds
//       the inputs nested in its port calls; groups are numbered 1, 2, ... in
//       the case. `groups[g-1]` is {effects}: everything observable the engine
//       made in group g, ONE list in the order it made them, whichever step it
//       counts them to (port calls, `new`, reads, clock reads, draws,
//       timer.set and timer.clear, store notifications, `settled` answers,
//       `set` writes). `steps` are in the recording's order, each {n (the
//       engine's own count), group, input (args as the engine saw them),
//       openedAt, returnedAt?, returns or throws, after, changes, and for a
//       stateful family `state` and `stateChanges` after the synchronous
//       part} and no effects: `openedAt` is how many of its group's effects
//       came before the step opened (a call, `new`, `get`, callback or timer
//       before its synchronous part; a nested input when it is delivered
//       inside its call; a settle at the first reaction of its promise),
//       `returnedAt` how many came before its synchronous part returned or
//       threw (none for a settle). `entry` and `end` are a stateful family's
//       state when the case began and ended. `pending` lists the case's timers
//       still pending when its test ended (set, not cleared, a timeout not
//       fired), in the order they were set: {timer (the recording's name its
//       bind gave it, or null), delay (a codec tree), repeat, group (the
//       number of the group that set it)}; compared as `pending-timers`. `halt` is {step, check, detail} (step: the
//       engine's count) or null. `outside` lists what was made or thrown while
//       no step of the case was open, charged to the case (an effect, an
//       uncaught error from a job the case scheduled); before answering, the
//       engine waits (bounded) for the jobs the case scheduled with
//       setImmediate or queueMicrotask. `held` (protocol 6) is {strings, ids}:
//       how many string-table entries and bound object numbers (n >= 1) the
//       case still held when it ended, after every forget; the replayer
//       requires both 0 (check `forget-complete`).
//   {id, op:"close", unit, force?}              -> {id, ok, between}
//       `force` stops the unit at once (its engine did not answer in time).
//   {id, op:"stop"}                             -> {id, ok}, then the process exits.
//
// String tables. A string of 1,024 or more UTF-16 units may be sent once per
// case and stand in a tree as {"$dr":"slice","s":k}: in requests, strings[k] is
// the k-th string the case's requests added (`step.strings`, `seed.strings`;
// protocol 6: an entry may be a prefix string, and an entry may be forgotten);
// in an `end` answer, `replayed.strings[k]` (protocol 6: a prefix string, as
// in requests, made whole in order; and an end answer's array or object may
// stand as {"$dr":"tree","t":k}, `replayed.trees[k]`, see TREE_MIN). No codec tree has an own "$dr"
// member unescaped, so the node is never a value. Strings are JSON strings: a
// lone surrogate is a `\uD800`-style escape, which a reader that is not
// JavaScript must accept and keep as one UTF-16 unit (see ENGINE_ACCIDENTS). A
// line never holds a raw U+2028 or U+2029 (both are written as escapes,
// `protocolLine`), so a reader that ends lines there too reads one message per
// line; an engine must write its answers the same way.
//
// Forget lists and prefix strings (protocol 6). The replayer computes both from
// the recording alone (decision OD1: never from what an engine did). A request's
// `strings` entry is a string, or {"$dr":"ext","base":k,"add":"..."}: the
// string table's entry k followed by `add` (a streamed text that extends one
// the table holds costs its suffix); the engine makes the full string when the
// entry arrives. A request's `forget` names what no later request of the case
// names, the base of a later `ext` included: each name is forgotten once, on
// the request whose delivery is its last use (a held step's names on the step
// that delivers it). The engine drops a forgotten entry or number once it has
// answered the request; an index stays an index (the table never shifts). A
// later request that names a forgotten string is refused (`ok: false`), and a
// tree that names a forgotten object number halts the step `rebuild`: either
// is an inconclusive case, never a pass. A bind of a forgotten number binds
// nothing.
//
// A failure is {id, ok:false, error}; a unit whose engine died answers every
// later request so, with `lost: true`.
//
// What a non-JavaScript engine must implement, beyond the calls of protocol 2:
// the store's state and its notifications (a `notify` effect for every
// notification, with the state and the previous state, in order with the
// subscribers' port calls, before or after the return as the module makes
// them), the module state a family names, seeded and read as above, the
// change set of the state (every path below its root whose object changed:
// copy-on-write, `Arc` identity projected to paths), timers as effects and
// firings as inputs (an interval fires any number of times until cleared, a
// timeout once, and those still pending at the end are reported; a clear of a handle that is no timer of the case's own names
// the handle itself), promise answers settled by inputs, port objects
// answered member by member, engine code handed to the test and called by its
// name, callbacks handed to ports called back by the test, inputs nested in a
// port call, and `returnedAt` (what a step did before it returned, against
// what its continuation did: a notification before the state is set, or one
// delivered after the action returned, is a difference). What is an accident
// of JavaScript it need not copy is ENGINE_ACCIDENTS below.
//
// What the interface can and cannot prove. The replayer judges what the engine
// answers against the recording it keeps to itself: an engine that echoes what
// it is sent, that answers a step with another step's recording, or that looks
// a case up by anything the protocol carries fails the closure (replay.test.mjs
// runs three such engines, on the pure toy family and on the store and timer
// toy family). It cannot prove anything against an engine that reads the
// fixture files itself and matches a case by the content of its inputs: that
// engine cheats on purpose, and only not giving it the files (a runner that is
// not handed the recording directory) or reviewing its source stops it. A Rust
// runner is a test program over the fixtures; it must keep the part that reads
// recorded outputs (to compare) apart from the engine it runs.
//
// What the protocol still lacks (package C0f report, "Not done"): a module the
// test mocked (its exports as ports the map does not list, answered by the
// test's factory); a promise or a body inside an answer; inputs a drain places
// some generations after the one before them other than a port's own answer
// (they come once the engine ran out, which the replay judges); the abort of
// a signal the test handed in (flagged `signal-aborted`).
//
// What a comparer allows a runner that is no JavaScript executor (package
// C0g, candidate-compare.mjs; protocol 5 carries it). Inside a group, what an
// earlier member's continuations do after a later member opened is recorded
// in the later member's step (forwarding), because no input of the protocol
// can tell them apart; a sans-IO Rust engine attributes them to the member
// whose continuation made them. So the engine reports a group's effects as
// one sequence in the order it made them, and the comparer compares that
// order exactly and the attribution not at all; each step's synchronous part
// is pinned by its opening and return positions in that sequence. That order
// is exact, so the timing of an immediate answer is judged too: `immediate:
// g` is JavaScript's promise generations (counted up to
// IMMEDIATE_GENERATIONS, 64; an answer later in its call's drain is refused,
// `immediate-expired`), and where other continuation work of the group runs
// between the call and the answer's first reaction, a runner that gives the
// answer at another generation, or once the engine ran out, makes the
// group's effects in another order and differs. The C0g review 2 measured it
// on the product: 56 of the recording's 202 immediate answers, in 13 cases,
// have such work between; an engine that gives every immediate answer at
// generation 0 fails 4 judged cases (bootstrap 3, directory-bootstrap-request
// 1), one generation late 7 (bootstrap), in the next macrotask 11 (bootstrap
// 10, directory-bootstrap-request 1). A runner reproduces JavaScript's
// reaction order for these answers (docs/TESTING.md, the runner's
// checklist), or those cases are waived by name and their families' pins
// lowered. The counts themselves belong to the JavaScript engine (a Bun
// upgrade can move them, and the recorder's own promise wrappers move them by
// a generation in some patterns: the immediates toy), so a change of Bun
// regenerates the corpus.
// `load.portData` is drawn per test file, so with a case's ordinal it names
// the container: never hand a runner the recording.
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnTracked } from './children.mjs';

export const PROTOCOL = 6;
const HERE = path.dirname(fileURLToPath(import.meta.url));
const SCRIPTS = path.resolve(HERE, '..');
/** From this length (UTF-16 units) a string may travel once per case in a string table (see above). */
export const LONG_STRING = 1024;

/**
 * What in the recordings, and so in this protocol, is an accident of
 * JavaScript that a Rust engine should not have to imitate, with what its
 * runner should do instead. The TypeScript closure compares all of them
 * exactly (it is the same engine), except the two that are no behaviour
 * (replay-compare.mjs NOT_COMPARED); a Rust runner should judge them as stated.
 */
export const ENGINE_ACCIDENTS = Object.freeze([
  { what: 'clock reads as effects', instead: 'JavaScript reads Date.now(), new Date(), Date() and performance.now() as often as its code does, each a recorded `clock` effect with its source. A Rust module is handed the step\'s `now` and never reads a clock: its runner should drop `clock` effects from the comparison and judge stored times by the time oracle (a stored time must equal a supplied now, design §4.2)' },
  { what: 'the source names of draws', instead: 'a `draw` effect names its JavaScript source, and the source carries the draw\'s type: `Math.random` a float in [0, 1), `crypto.randomUUID` a UUID string, `crypto.getRandomValues` bytes of the length asked for. They are three kinds of draw, not one stream. A Rust module takes its draws in order by type; its runner should map each source name to its type once and compare the order, the type and the value of every draw, not the JavaScript name' },
  { what: 'port names of module ports', instead: '`module:<path>#<export>` names a JavaScript module file. The Rust module boundaries mirror the port map (§6), so a runner maps each such name to the Rust port once, in a table, rather than reproducing file paths' },
  { what: 'functions in values', instead: 'a function handed in (an injected callback) is written `{"$dr":"function","name":…}` with its JavaScript name; a Rust engine has its port, not the name. Its runner should treat the node as the port the map declares at that position' },
  { what: 'object identity numbers', instead: 'the codec numbers objects a case reaches more than once; a Rust engine has `Arc` identity instead. Its runner compares identity structure (which positions hold the same object), never the numbers: the replayer pairs the two namings position by position (replay-compare.mjs createIdentityJudge)' },
  { what: 'binding of engine-made objects to recorded numbers', instead: 'JavaScript passes the very object a step returned to the next call. A Rust engine that owns its state needs no binding for state it keeps; it needs it only for values the test hands back (`bind`)' },
  { what: 'messages the JavaScript engine writes itself', instead: 'a native error the engine throws, not the module\'s code (a TypeError from reading a member of null), carries the engine\'s own text: JavaScriptCore writes "null is not an object (evaluating \'diff.additions\')" (two recorded session-diff-stats cases), V8 "Cannot read properties of null (reading \'additions\')", and a Rust module cannot write either. The candidate rules compare the class, the `name` and the own data of such an error exactly and not its message (the `engine-message` freedom, candidate-compare.mjs ENGINE_ERRORS: decided from the recorded message\'s shape, a message the module builds compared exactly), and the C0i runner writes a text of its own. The TypeScript closure compares the message exactly (same engine)' },
  { what: 'timer handles in values', instead: 'a module that keeps a timer handle in its state (the history budget\'s accounting timer) holds Bun\'s `Timeout` object, written `{"$dr":"class","name":"Timeout","value":{}}`; a Rust module holds a handle of its own. Its runner should compare a handle as a timer handle by its identity (which position holds which handle), not by its class name' },
  { what: 'the numbers of port calls, timers and handed-out code', instead: 'a port call\'s `call`, a timer\'s `id` and the `<entry>#<n>` of engine code handed to the test are the recorder\'s counts in the order JavaScript made them (and, for handed-out code, of what it wrapped). They are names: the TypeScript closure compares port call numbers and timer ids as pairings across the case, and the replayer hands the engine the recording\'s names (`call` in env items, `{timer, index}` and `{name}` binds), so a Rust engine numbers its own and its runner maps them, never reproducing the counts' },
  { what: 'a store\'s actions as values of its state', instead: 'a zustand store keeps its actions in its state, so a recorded state holds `{"$dr":"function","name":"saveX"}` members (and groups of them, `actions`); a Rust store has methods. Its runner should take those members as the store\'s action names, present in every state, and compare the rest of the state as data' },
  { what: 'lone surrogates in JSON text', instead: 'codec strings are UTF-16: containers and this protocol carry a lone surrogate as a `\\uD800`-style escape (the replayer\'s toy family records one). A JSON reader that decodes into UTF-8 strings (serde_json\'s `String`) rejects or replaces it. A Rust runner must read codec strings as UTF-16 code units (the `ledger-core` JSON parser into `JsStr`), and write them back the same way' },
]);

/**
 * One protocol line: JSON with U+2028 and U+2029 written as escapes (JSON
 * allows both raw), so a reader that also ends lines there (Node's readline
 * does) still reads one request per line.
 */
export const protocolLine = (message) => JSON.stringify(message).replace(/[\u2028\u2029]/g, (character) => (character === '\u2028' ? '\\u2028' : '\\u2029'));

/**
 * Long strings of a tree put in a string table: each string of LONG_STRING
 * units or more becomes {"$dr":"slice","s":k}, k its index in `table` (an
 * array the caller keeps for the case; `known` maps a string to its index).
 * Returns the tree with the strings replaced; new strings are appended.
 */
export function shareStrings(node, table, known = new Map(table.map((text, index) => [text, index]))) {
  const visit = (value) => {
    if (typeof value === 'string') {
      if (value.length < LONG_STRING) return value;
      let index = known.get(value);
      if (index === undefined) { index = table.length; table.push(value); known.set(value, index); }
      return { $dr: 'slice', s: index };
    }
    if (value === null || typeof value !== 'object') return value;
    if (Array.isArray(value)) return value.map(visit);
    const out = {};
    for (const key of Object.keys(value)) {
      if (key === '__proto__') Object.defineProperty(out, key, { value: visit(value[key]), writable: true, enumerable: true, configurable: true });
      else out[key] = visit(value[key]);
    }
    return out;
  };
  return visit(node);
}

/** A tree with its string-table references put back (the inverse of shareStrings); an index out of the table, or forgotten, throws. */
export function expandStrings(node, table) {
  if (node === null || typeof node !== 'object') return node;
  if (Array.isArray(node)) return node.map((item) => expandStrings(item, table));
  if (node.$dr === 'slice' && Object.keys(node).length === 2 && Number.isInteger(node.s)) {
    if (node.s < 0 || node.s >= table.length) throw new Error(`a tree referred to string ${node.s} of a table of ${table.length}`);
    if (typeof table[node.s] !== 'string') throw new Error(`a tree referred to string ${node.s}, which the case forgot`);
    return table[node.s];
  }
  const out = {};
  for (const key of Object.keys(node)) {
    if (key === '__proto__') Object.defineProperty(out, key, { value: expandStrings(node[key], table), writable: true, enumerable: true, configurable: true });
    else out[key] = expandStrings(node[key], table);
  }
  return out;
}

/** Whether a `strings` entry is a prefix string, {"$dr":"ext","base":k,"add":"..."} (protocol 6). */
const isExt = (entry) => entry !== null && typeof entry === 'object' && !Array.isArray(entry) && entry.$dr === 'ext' && Object.keys(entry).length === 3 && Number.isInteger(entry.base) && typeof entry.add === 'string';

/**
 * Appends a request's `strings` to a case's table: each a string, or a prefix
 * string made whole from the entry it names (which must be held). Throws on
 * anything else, so the request is refused.
 */
export function addStrings(table, entries = []) {
  if (!Array.isArray(entries)) throw new Error('a string table that is no list');
  for (const entry of entries) {
    if (typeof entry === 'string') { table.push(entry); continue; }
    if (!isExt(entry)) throw new Error('a string table entry that is neither a string nor a prefix string');
    if (entry.base < 0 || entry.base >= table.length) throw new Error(`a prefix string named string ${entry.base} of a table of ${table.length}`);
    if (typeof table[entry.base] !== 'string') throw new Error(`a prefix string named string ${entry.base}, which the case forgot`);
    table.push(table[entry.base] + entry.add);
  }
}

// From this size (bytes, as written) an engine may write an array or object of its `end` answer once, in the
// answer's tree table (`replayed.trees`), and stand it as {"$dr":"tree","t":k} wherever it is written (protocol 6,
// package X6b-h; the Rust runner does).
export const TREE_MIN = 1024;

/**
 * An `end` answer's tree put back: its string-table references (`strings`, made whole) and its tree-table references
 * (`trees`: entry k refers to earlier entries only) replaced. Each tree-table entry is made once and shared wherever
 * it stands (`made`, a Map kept across the calls of one answer): the reader only reads it. Inside an escaped object's
 * content nothing is a tree reference.
 */
export function expandAnswer(node, strings, trees = [], made = new Map(), escaped = false) {
  if (node === null || typeof node !== 'object') return node;
  if (Array.isArray(node)) return node.map((item) => expandAnswer(item, strings, trees, made));
  if (!escaped && node.$dr === 'tree' && Object.keys(node).length === 2 && Number.isInteger(node.t)) {
    if (node.t < 0 || node.t >= trees.length) throw new Error(`a tree referred to tree ${node.t} of a table of ${trees.length}`);
    if (!made.has(node.t)) { made.set(node.t, null); made.set(node.t, expandAnswer(trees[node.t], strings, trees, made)); }
    if (made.get(node.t) === null) throw new Error(`tree ${node.t} refers to itself`);
    return made.get(node.t);
  }
  if (node.$dr === 'slice' && Object.keys(node).length === 2 && Number.isInteger(node.s)) return expandStrings(node, strings);
  const out = {};
  for (const key of Object.keys(node)) {
    const value = expandAnswer(node[key], strings, trees, made, node.$dr === 'escape' && key === 'value');
    if (key === '__proto__') Object.defineProperty(out, key, { value, writable: true, enumerable: true, configurable: true });
    else out[key] = value;
  }
  return out;
}

/** A string table made from its entries (an `end` answer's `strings`, or a case's requests'): prefix strings made whole. */
export function stringTable(entries = []) {
  const table = [];
  addStrings(table, entries);
  return table;
}

// How many of the newest entries a string is tried against as the prefix it extends (requests and answers alike).
export const PREFIX_CANDIDATES = 8;

/** The base a table's entry `index` is sent as a prefix string of: the longest of the PREFIX_CANDIDATES entries before it that it starts with, or undefined. */
export function prefixBase(table, index) {
  const text = table[index];
  let base;
  for (let back = index - 1; back >= Math.max(0, index - PREFIX_CANDIDATES); back -= 1) {
    if (typeof table[back] === 'string' && (base === undefined || table[back].length > table[base].length) && text.startsWith(table[back])) base = back;
  }
  return base;
}

/** A whole string table as entries, each string that extends one of the newest before it as a prefix string (an engine's `end` answer). */
export function prefixEntries(table) {
  const bases = new Map();
  for (let index = 0; index < table.length; index += 1) { const base = prefixBase(table, index); if (base !== undefined) bases.set(index, base); }
  return tableEntries(table, 0, table.length, bases);
}

/** The `strings` member of a request: the table's entries from `from` on, each as a prefix string when `bases` names its base. */
export function tableEntries(table, from, to, bases) {
  const out = [];
  for (let index = from; index < to; index += 1) {
    const base = bases.get(index);
    out.push(base === undefined ? table[index] : { $dr: 'ext', base, add: table[index].slice(table[base].length) });
  }
  return out;
}

/** A request's `forget` applied to a case's string table (its entries dropped, the indices kept) and its bound objects (`bound`: a Map, `forgotten`: a Set). */
export function applyForget(forget, table, bound, forgotten) {
  if (forget === undefined) return;
  if (forget === null || typeof forget !== 'object') throw new Error('a forget list that is no object');
  for (const index of forget.strings ?? []) {
    if (!Number.isInteger(index) || index < 0 || index >= table.length) throw new Error(`a forget list named string ${index} of a table of ${table.length}`);
    table[index] = undefined;
  }
  for (const n of forget.ids ?? []) {
    if (!Number.isInteger(n)) throw new Error('a forget list named an object number that is no integer');
    bound.delete(n);
    forgotten.add(n);
  }
}

/** What a case still holds when it ends (`held`): table entries not forgotten, bound recorded numbers (n >= 1). */
export function heldOf(table, bound) {
  let strings = 0;
  for (const text of table) if (typeof text === 'string') strings += 1;
  let ids = 0;
  for (const n of bound.keys()) if (n >= 1) ids += 1;
  return { strings, ids };
}

/** The command that runs the TypeScript engine under the test isolation guard (`cwd` decides how Bun resolves the product's path aliases). */
export function typescriptEngine({ cwd }) {
  return {
    name: 'typescript',
    command: process.execPath,
    args: [path.join(SCRIPTS, 'test-isolation-guard.mjs'), 'bun', '--preload', path.join(SCRIPTS, 'test-isolation-preload.mjs'), path.join(HERE, 'engine-ts.mjs')],
    cwd,
  };
}

// How long a stopping engine has to answer `stop` and then to exit before its process group is killed.
const STOP_MS = 10000;
const killGroup = (child) => { try { process.kill(-child.pid, 'SIGKILL'); } catch { try { child.kill('SIGKILL'); } catch { /* gone */ } } };

/**
 * Starts an engine process. Every request has a deadline (`deadlineMs`); one
 * that passes rejects with an error naming the engine, the request and what
 * it was waiting for, so a hung engine is an inconclusive run, never a pass.
 */
export function openEngine({ name, command, args, cwd, env = {}, deadlineMs = 300000 }) {
  const { GITHUB_ACTIONS: _hosted, ...inherited } = process.env;
  const child = spawnTracked(command, args, { cwd, env: { ...inherited, TZ: 'UTC', LANG: 'C', LC_ALL: 'C', ...env }, stdio: ['pipe', 'pipe', 'pipe'] });
  const pending = new Map();
  let nextId = 0;
  let stderr = '';
  let exited = null;
  const failAll = (reason) => {
    for (const [, waiter] of pending) { clearTimeout(waiter.timer); waiter.reject(new Error(reason)); }
    pending.clear();
  };
  child.stdout.setEncoding('utf8');
  // A line can be tens of megabytes (an `end` answer): the chunks of a line are kept in a list and only each new
  // chunk is searched for its end, so a long line costs its length once, not its length times its chunks.
  let parts = [];
  child.stdout.on('data', (chunk) => {
    let newline = chunk.indexOf('\n');
    if (newline < 0) { parts.push(chunk); return; }
    let rest = chunk;
    while (newline >= 0) {
      parts.push(rest.slice(0, newline));
      const line = parts.join('');
      parts = [];
      rest = rest.slice(newline + 1);
      newline = rest.indexOf('\n');
      if (!/\S/.test(line)) continue;
      let message;
      try { message = JSON.parse(line); } catch { stderr += `\n[engine wrote a line that is no JSON: ${line.slice(0, 200)}]`; continue; }
      const waiter = message !== null && typeof message === 'object' ? pending.get(message.id) : undefined;
      if (!waiter) continue;
      pending.delete(message.id);
      clearTimeout(waiter.timer);
      waiter.resolve(message);
    }
    if (rest) parts.push(rest);
  });
  child.stderr.setEncoding('utf8');
  child.stderr.on('data', (chunk) => { stderr = (stderr + chunk).slice(-20000); });
  const done = new Promise((resolve) => {
    child.on('error', (error) => { exited = { code: null, error: error.message }; failAll(`engine ${name} could not start: ${error.message}`); resolve(exited); });
    child.on('close', (code, signal) => { exited = { code, signal }; failAll(`engine ${name} exited (${signal ?? code}) with requests unanswered${stderr ? `: ${stderr.trim().slice(-2000)}` : ''}`); resolve(exited); });
  });
  // A write after the engine died fails with EPIPE: the close handler already failed what was waiting.
  child.stdin.on('error', () => {});
  /**
   * Sends `message`; `what` names it in a deadline's error (the replayer's own
   * words: what it was delivering, which the engine is never told), and
   * `deadlineMs` overrides the engine's deadline for this request.
   */
  const request = (message, { what = message.op, deadlineMs: limit = deadlineMs } = {}) => new Promise((resolve, reject) => {
    if (exited) { reject(new Error(`engine ${name} has exited (${exited.signal ?? exited.code})${stderr ? `: ${stderr.trim().slice(-2000)}` : ''}`)); return; }
    nextId += 1;
    const id = nextId;
    const timer = setTimeout(() => {
      pending.delete(id);
      reject(new Error(`engine ${name} did not answer ${what} within ${limit} ms`));
    }, limit);
    pending.set(id, { resolve, reject, timer });
    child.stdin.write(`${protocolLine({ ...message, id })}\n`);
  });
  return {
    name,
    request,
    get stderr() { return stderr; },
    async stop() {
      if (!exited) {
        try { await request({ op: 'stop' }, { what: 'stop', deadlineMs: STOP_MS }); } catch { /* already gone, or hung: killed below */ }
        child.stdin.end();
        const timer = setTimeout(() => { killGroup(child); }, STOP_MS);
        await done;
        clearTimeout(timer);
      }
      return exited;
    },
    kill() { killGroup(child); },
  };
}
