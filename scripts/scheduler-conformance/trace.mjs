// Trace format of the scheduler conformance harness (design file 30 §4.2) and
// the judgements every tool shares. Runtime-neutral: the recorder loads it
// under Bun, the tools and the self-test under Node.
//
// A container is one NDJSON file per recorded test file:
//   line 1  {"format":"devryan-scheduler-conformance","version":2,...provenance}
//   line 2  {"values":{"<hash>":<codec tree>,...}}   values in order of first reference
//   line 3+ {"case":{...}}                            one line per test (and per hooks block that built a scheduler), in file order
//   last    {"end":{"cases":<n>,"events":<n>}}        how many case lines and events the file holds (a reader refuses a file
//                                                whose counts differ: a lost case line, a cut file)
// Provenance, in every container: the recorder's digest (its own files and
// the shared codec), the digest of every product module the scheduler is
// built from (its static import closure), and the Bun version.
//
// A case holds `events` (the recorder's own count of the events it wrote) and
// its constructions; a construction is one call of
// `createManagedTaskScheduler`, and its `events` are one total order (`seq`,
// from 1). `at` orders the events of all constructions of one case. Every
// value is a slot `"=<16 hex>"` into the value table, encoded with the codec of
// scripts/client-conformance (one identity scope per case line, so an object
// seen twice in a case is numbered, in any construction).
//
// Events (`dir` in: what reaches the scheduler; out: what it does). Inputs
// the scheduler asked for (answer, clock, draw, env, read) and inputs that
// arrived on their own (call, control, callback, fire, abort) are told apart
// by kind:
//   in  call     {call, member, args}            a public member called (call 0: the construction, member createManagedTaskScheduler;
//                                                its args hold the options as they were at construction, its return the members as a port)
//   in  control  {call, of, method, args}        a method of the task control object the scheduler handed executor call `of`
//   in  callback {call, of, path, args}          another function the scheduler handed port call `of` (onProgress, ...)
//   in  fire     {call, timer}                   a timer the scheduler set fired
//   in  answer   {port, outcome, value?, settled?, drained?}  a port call's answer: return | throw | promise, then resolve | reject;
//                                                settled (on promise): resolve | reject, the promise was already settled
//                                                when the port returned (Bun.peek.status); drained (on return | throw |
//                                                promise): the port's code ran the microtask queue before it returned
//   in  abort    {signal, reason}                an AbortSignal that reached the scheduler aborted
//   in  read     {object, key?, op?, found?, value, supplied?}  the scheduler read a member of the options (`object: "options"`) or
//                                                of an object holding functions (a port): no op, a member read; op has, `key in`;
//                                                op keys, the list of own keys; op own, an own-member check (hasOwnProperty, a
//                                                descriptor, a spread): found, and the member's value when it is a data member.
//                                                supplied: the test left it out (undefined or null, which the scheduler's `??`
//                                                treats alike) and the recorder gave the scheduler its default (the construction's
//                                                `defaulted` lists them)
//   in  clock    {source, site?, value}          a clock read: source option (the test's `now`), nominal | real (the
//                                                recorder's default `now`), performance (a hidden read, named by site)
//   in  draw     {site, source, value}           an identifier: source option | default (the three factories) | hidden (randomUUID, named by site)
//   in  env      {site, name, value}             an environment variable the scheduler read (hidden, named by site)
//   in  step     {step, now, inputs}             written only by the scripted driver (driver.mjs): input group `step`
//                                                (numbered per case from 1) begins here, at virtual time `now`; `inputs`
//                                                lists the inputs it delivers in one macrotask, in delivery order, each
//                                                {kind, label, construction, ...}: call {member, call}, control {method,
//                                                of: port, call}, fire {timer, call}, answer {port, outcome: resolve |
//                                                reject, by: auto | hold (who settled it: the driver after quiescence, or
//                                                the scenario)}, abort {signal}; the numbers are this recorder's. The events
//                                                an input causes need not follow in this order (a resolve is written by a
//                                                reaction, a microtask later than the calls of the same group): deliver from
//                                                the marker, not from the events. The group then drains to quiescence before
//                                                the next marker. Plain data, no slots; in the latest construction of the case.
//                                                A driver's `timer.clear {timer: null}` is a cancelTimeout of a handle the
//                                                scheduler never set (it clears unconditionally), not an error
//   out port     {port, name, args, ledger?}     a call to an option (executor.start, persistence.save, publishEvent, a hook,
//                                                logger.warn) or to a function the caller passed a member (submit#3.arg1.authorize);
//                                                ledger: for the target's save port, "sha256:<hex>" of the saved state's bytes as the
//                                                reference ledger encoder writes them (or {error} when it refused the state)
//   out abort    {signal, reason}                an AbortSignal the scheduler handed out (to a port or the test) aborted
// Every input that arrived on its own (call, control, callback, fire, abort,
// step, and an answer's resolve | reject) carries `place`, where the recorder
// can show it arrived (recorder.mjs, "the rest rule"): rest (the scheduler had
// come to rest), drain with `since: <at>` (the scheduler had come to rest at the
// end of a drain of the microtask queue the test's own code ran, after event
// `since` of the case, which is the event right before it; package O0i), quiet
// with `since: <at>` (package X3b-2b, Node only: the case's schedulers were idle,
// since every run after its last idle point, a construction or a synchronous
// member call, queued no job, which async_hooks showed the recorder; `since` is
// the event right before it, and `quietChain` checks the runs), during
// (a port call was on the stack), group (a step marker's
// group), return (the settlement of a promise already settled when its port
// returned), with and `after: <call>` (in the same synchronous run as that
// call's return or throw, which is the event right before it), settle with
// `after: <call>` (in the continuation of that call's settlement, which is the
// event right before it), chain with `from: <construction>`, `after: <call>`
// and `generation: g` (in the g-th generation of the jobs that call's
// settlement queued for its caller, with nothing written by those jobs before
// it; the scheduler's own events between them are part of the trace; an
// answer's settlement at g >= 1, the generation its recorded reaction ran in;
// with `anchor: 'return'`, g >= 1 generations of the jobs queued after that
// call's return, the call being an input in a chain's window or placed rest
// in a window of the jobs a test timer's callback queued; with `anchor:
// 'port'`, `after` is a port number and g >= 1 (an answer g >= 2) generations
// of the jobs the test's code of that port call queued, package O0i; several
// inputs may be placed in one continuation, at increasing generations, each
// the first thing written in its generation: the continuation goes on past
// it through the jobs its generation queued before it arrived),
// busy (none of these shown: a replay compares the case only up to its first
// busy input).
// An abort through AbortController.prototype.abort is written before the
// signal dispatches, so what any listener does follows the abort that caused
// it; one without a controller (AbortSignal.timeout, any) when it dispatches.
//   out timer.set {timer, delay, handle}, timer.clear {timer, ambiguous?}   timer ids numbered per construction; handle: object |
//                                                primitive, what scheduleTimeout returned (a primitive handle is forgotten when its
//                                                timer fires); null: a handle it never set;
//                                                ambiguous: the live timers a primitive handle stood for (the clear is the last's)
//   out return   {call, value | promise: true}, throw {call, error}, settle {call, outcome, value}
// An event lists under `unwrapped` its fields whose value held a function the
// recorder did not wrap, and under `mutated` those whose objects had other
// content when the case ended (each also flags the case), except a value that
// went out (the scheduler handed it over) whose objects never crossed the
// boundary again in the case: what it recorded is what the scheduler handed
// over then, so the event lists the field under `mutatedByReceiver` and the
// case keeps its outcome with the note `mutated-by-receiver`.
// AbortSignals are numbered per construction in order of first sight; an
// event whose value holds one lists `signals: [{signal, at, in}]` (`in` the
// field, `at` the member path inside its value, null if not reachable by
// plain members). Inputs that arrive while one of the construction's port
// calls is still on the stack carry `during: <port>`; events after the owning
// test ended carry `late: true` (they stay with the case that built the
// scheduler).
import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync, realpathSync } from 'node:fs';
import path from 'node:path';
import { hashText, stringifyTree } from '../client-conformance/codec.mjs';
import { pathStem, VALUE_REF } from '../client-conformance/container.mjs';
import { testKeys } from '../client-conformance/junit.mjs';

export const FORMAT = 'devryan-scheduler-conformance';
export const FORMAT_VERSION = 2;
export const RAW_VERSION = 2;
// What a recording says: bumped by hand whenever the events, their attribution or the flags change.
export const RECORDING_VERSION = 8;
// Date.now() returning one nominal time this many times in a row, with no event between, throws (recorder.mjs).
export const SPIN_LIMIT = 1_000_000;
export const EPOCH = 1700000000000;
export const PERFORMANCE_ORIGIN = 1000;
export const HEADER_KEYS = Object.freeze(['format', 'version', 'codec', 'recording', 'recorder', 'modules', 'target', 'clock', 'bun', 'node', 'electron', 'vitest', 'testFile', 'testFileDigest']);
export const EXIT = Object.freeze({ pass: 0, fail: 1, inconclusive: 2, usage: 64 });
export const OUTCOMES = Object.freeze(['recorded', 'unrecordable', 'inconclusive', 'empty']);
export const FLAG_REASONS = Object.freeze({
  accessor: 'a value has an own accessor; it is never called, so its value is not recorded',
  proxy: 'a value is a Proxy the recorder did not make; its traps would run',
  unencodable: 'a value could not be encoded',
  concurrent: 'the test overlapped another test: effects cannot be told apart',
  'late-after-write': 'a scheduler this case built received or did something after the file\'s recording was written',
  'handed-code': 'a public member handed the test a function or an object holding one: the test could run scheduler code with no input recorded',
  'unwrapped-function': 'a function the recorder did not wrap crossed the boundary (in a port\'s answer, nested in an argument, in a value read): calls of it would not be recorded',
  'mutated-after-crossing': 'an object that crossed the boundary had other content when its case ended: the recorded value is not what the other side saw later',
});
export const flagReason = (flag) => `${flag}: ${FLAG_REASONS[flag] ?? 'unrecordable'}`;
// Notes on a case that keep its outcome (information for the replayer).
export const NOTE_REASONS = Object.freeze({
  'mutated-by-receiver': 'a value the scheduler handed out, never seen crossing again, had other content when its case ended: the recorded value is what the scheduler handed over then',
  'fake-timers': 'the test runner\'s fake timers were installed: no timer callback the fake clock ran was taken as a rest point',
  'own-macrotask': 'product code queued a macrotask of its own (a timer, an immediate, a sleep or a message outside its options): no input after it is marked rest',
});

const compare = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
export const sha256 = (bytes) => `sha256:${createHash('sha256').update(bytes).digest('hex')}`;

/**
 * A served identifier: a version 4 UUID laid out from SHA-256 of `key` (the
 * case, the construction, the site and the draw's number at that site), so
 * two recordings of a test serve the same values and a reader in another
 * language can recompute them.
 */
export function servedUuid(key) {
  const hex = createHash('sha256').update(`scheduler-conformance:${key}`).digest('hex');
  const variant = ((Number.parseInt(hex[16], 16) & 0x3) | 0x8).toString(16);
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-4${hex.slice(13, 16)}-${variant}${hex.slice(17, 20)}-${hex.slice(20, 32)}`;
}

/**
 * Reads a target spec: the module that exports the scheduler factory, the
 * named sites of its hidden inputs (each found by a one-line text anchor that
 * must occur exactly once), and the hidden-input reads the recorder never
 * reaches, each with its reason, and the product helpers tests may call
 * directly (`direct`: a hidden read on that line, called by code that is no
 * product module, is not a scheduler input). Paths in the spec are relative to it.
 */
export function loadTarget(file) {
  const spec = JSON.parse(readFileSync(file, 'utf8'));
  const base = path.dirname(file);
  const module = path.resolve(base, spec.module);
  const sources = new Map();
  const source = (relative) => {
    const absolute = realpathSync(path.resolve(path.dirname(module), relative));
    if (!sources.has(absolute)) sources.set(absolute, readFileSync(absolute, 'utf8'));
    return { absolute, text: sources.get(absolute) };
  };
  const lineOf = (entry) => {
    const { absolute, text } = source(entry.file ?? path.basename(module));
    const lines = text.split('\n');
    const hits = [];
    lines.forEach((line, index) => { if (line.includes(entry.anchor)) hits.push(index + 1); });
    if (hits.length !== 1) throw new Error(`scheduler-conformance target: anchor ${JSON.stringify(entry.anchor)} occurs ${hits.length} times in ${path.basename(absolute)}`);
    return { file: absolute, line: hits[0] };
  };
  const sites = (spec.sites ?? []).map((entry) => ({ ...entry, ...lineOf(entry) }));
  const unreached = (spec.unreached ?? []).map((entry) => ({ ...entry, ...lineOf(entry) }));
  const accepted = (spec.accepted ?? []).map((entry) => ({ ...entry, ...lineOf(entry) }));
  const direct = (spec.direct ?? []).map((entry) => ({ ...entry, ...lineOf(entry) }));
  // The scheduler's default persistence, which the recorder supplies member for member: each text (several lines
  // allowed) must occur exactly once in the module, so a change to that default fails here, loudly.
  const defaultPersistence = spec.defaultPersistence ?? null;
  for (const text of defaultPersistence ?? []) {
    const { absolute, text: body } = source(path.basename(module));
    const hits = body.split(text).length - 1;
    if (hits !== 1) throw new Error(`scheduler-conformance target: default persistence text ${JSON.stringify(text)} occurs ${hits} times in ${path.basename(absolute)}`);
  }
  const savedState = spec.savedState ? { ...spec.savedState, file: realpathSync(path.resolve(path.dirname(module), spec.savedState.file)) } : null;
  return { file, module: realpathSync(module), export: spec.export ?? 'createManagedTaskScheduler', sites, unreached, accepted, direct, defaults: spec.defaults ?? {}, env: spec.env ?? [], defaultPersistence, savedState };
}

// Static relative imports and re-exports: the product modules are plain ESM with no dynamic import.
const RELATIVE_IMPORT = /(?:^|[\s;}])(?:import|export)\s+(?:[^'";]*?\sfrom\s+)?['"](\.\.?\/[^'"]+)['"]/g;
/** The module and its static relative import closure, as canonical paths in code-unit order: the product code a recording is of. */
export function importClosure(entry) {
  const seen = new Set();
  const visit = (file) => {
    const real = realpathSync(file);
    if (seen.has(real)) return;
    seen.add(real);
    for (const match of readFileSync(real, 'utf8').matchAll(RELATIVE_IMPORT)) visit(path.resolve(path.dirname(real), match[1]));
  };
  visit(entry);
  return [...seen].sort(compare);
}

// What a hidden input looks like in source: a clock, a random source, the environment or the locale, and a
// macrotask the code could queue of its own. A text
// scan, so it over-approximates on purpose (a string that names one counts); what it cannot see is listed in
// docs/TESTING.md (a computed member such as globalThis[name], a name bound by an import it does not list).
export const HIDDEN_INPUT = new RegExp([
  'randomUUID', 'getRandomValues', 'randomBytes', 'randomInt', 'Math\\.random', 'performance\\.now', 'hrtime', 'Date\\.now', 'new Date\\(\\)', 'Date\\(\\)',
  'process\\??\\.env', 'Bun\\.env', '\\{[^}]*\\benv\\b[^}]*\\}\\s*=\\s*(?:globalThis\\??\\.)?process', "globalThis\\[", 'Intl\\b', 'toLocale[A-Za-z]*String', 'localeCompare',
  "from\\s+['\"](?:node:)?(?:crypto|os|process|perf_hooks)['\"]",
  // A macrotask product code could queue of its own (O0c review 3, S4): the recorder watches the globals at run time,
  // this sees the names it cannot (an import of node:timers or timers/promises, a promisified timer).
  'setTimeout', 'setInterval', 'setImmediate', 'MessageChannel', 'postMessage', 'Bun\\.sleep', "['\"](?:node:)?timers(?:/promises)?['\"]",
].join('|'));

/**
 * Every line of the given sources that reads a hidden input, with what names
 * it: a site, an unreached entry, or nothing (a gap). Comment lines are skipped.
 */
export function hiddenInputLines(target, files) {
  const named = new Map();
  for (const entry of [...target.sites, ...target.unreached, ...target.accepted, ...target.direct]) named.set(`${entry.file}:${entry.line}`, entry);
  const out = [];
  for (const file of files) {
    readFileSync(file, 'utf8').split('\n').forEach((line, index) => {
      const trimmed = line.trim();
      if (trimmed.startsWith('//') || trimmed.startsWith('*') || trimmed.startsWith('/*')) return;
      if (!HIDDEN_INPUT.test(line)) return;
      const entry = named.get(`${file}:${index + 1}`) ?? null;
      out.push({ file, line: index + 1, text: trimmed, site: entry?.site ?? null, reason: entry?.reason ?? null });
    });
  }
  return out;
}

/**
 * The recorder's files of one run, with each file's late-after-write record
 * merged in. A file that cannot be read, or that another raw version wrote,
 * comes back as `{ name, unreadable }` (buildContainers reports it).
 */
export function readRaws(directory) {
  if (!existsSync(directory)) return [];
  const names = readdirSync(directory).sort(compare);
  return names.filter((name) => name.endsWith('.raw.json')).map((name) => {
    let raw;
    try {
      raw = JSON.parse(readFileSync(path.join(directory, name), 'utf8'));
    } catch (error) {
      return { name, unreadable: `not JSON (${error.message})` };
    }
    if (raw === null || typeof raw !== 'object' || raw.version !== RAW_VERSION) return { name, unreadable: `raw version ${JSON.stringify(raw?.version)}, this reader reads ${RAW_VERSION}` };
    if (typeof raw.file !== 'string' || !Array.isArray(raw.cases) || !Array.isArray(raw.errors) || raw.values === null || typeof raw.values !== 'object') return { name, unreadable: 'not a recorder raw (file, cases, errors, values)' };
    // The recorder writes each value as the canonical JSON it is: back to its text.
    raw.values = Object.fromEntries(Object.entries(raw.values).map(([hash, tree]) => [hash, stringifyTree(tree)]));
    const late = name.replace(/\.raw\.json$/, '.unplaced.json');
    raw.lateCases = [];
    if (names.includes(late)) {
      try {
        const record = JSON.parse(readFileSync(path.join(directory, late), 'utf8'));
        raw.unplaced = record.unplaced ?? 0;
        raw.lateCases = record.cases ?? [];
        // Recorder errors noted after the recording was written (a listener that fires in the last hooks).
        if (Array.isArray(record.errors)) raw.errors = [...raw.errors, ...record.errors];
      } catch (error) {
        return { name: late, unreadable: `not JSON (${error.message})` };
      }
    }
    return raw;
  });
}

/** The digest of a recorder (its own files and the shared codec and container), computed as recorder.mjs does. */
export function recorderDigest(harnessDir) {
  return sha256([path.join(harnessDir, 'recorder.mjs'), path.join(harnessDir, 'trace.mjs'), path.join(harnessDir, '../client-conformance/codec.mjs'), path.join(harnessDir, '../client-conformance/container.mjs'), path.join(harnessDir, 'runtime.mjs'), path.join(harnessDir, 'recorder-hooks.mjs')]
    .map((file) => `${path.basename(path.dirname(file))}/${path.basename(file)} ${sha256(readFileSync(file))}`).join('\n'));
}

/**
 * Provenance of a recording (design §4.1): its recorder digest and the digest
 * of every product module of the target's import closure, recomputed from the
 * files on disk, must equal what the header says. `root` is the base its
 * paths are relative to, `harnessDir` the recorder's folder. Returns null
 * when it holds, or what differs.
 */
export function checkProvenance(header, { root, harnessDir }) {
  const found = [];
  try {
    const want = recorderDigest(harnessDir);
    if (header.recorder !== want) found.push(`recorder ${header.recorder} is not ${want}`);
    const closure = importClosure(path.join(root, header.target));
    const rel = (file) => path.relative(realpathSync(root), file).split(path.sep).join('/');
    const modules = Object.fromEntries(closure.map((file) => [rel(file), sha256(readFileSync(file))]));
    const keys = (object) => Object.keys(object ?? {}).sort(compare).join(',');
    if (keys(header.modules) !== keys(modules)) found.push(`modules ${keys(header.modules)} are not the closure ${keys(modules)}`);
    for (const [file, digest] of Object.entries(modules)) if (header.modules?.[file] !== undefined && header.modules[file] !== digest) found.push(`module ${file} ${header.modules[file]} is not ${digest}`);
  } catch (error) {
    found.push(`cannot recompute: ${error.message}`);
  }
  return found.length ? found.join('; ') : null;
}

const caseKey = (entry) => (entry.kind === 'test' ? `test:${entry.ordinal}` : `hooks:${entry.hooks}`);

/** Visits every value slot inside `item`. */
function forEachSlot(item, visit) {
  if (typeof item === 'string') { if (VALUE_REF.test(item)) visit(item.slice(1)); return; }
  if (item === null || typeof item !== 'object') return;
  if (Array.isArray(item)) { for (const entry of item) forEachSlot(entry, visit); return; }
  for (const key of Object.keys(item)) forEachSlot(item[key], visit);
}

/**
 * The JavaScript engine a container was recorded on, from its header's runtime (decision OD3): `bun` (Bun.version)
 * is JavaScriptCore's, `node` (process.versions.node, with `electron` under Electron) V8's. Null when the header
 * names neither, or both.
 */
export function headerEngine(header) {
  const named = (key) => typeof header?.[key] === 'string' && header[key] !== '';
  if (named('bun') && !named('node')) return 'javascriptcore';
  if (named('node') && !named('bun')) return 'v8';
  return null;
}

/** The container text of one file: header, the value table in order of first reference, the cases. */
export function containerText(header, cases, table) {
  for (const key of Object.keys(header)) if (!HEADER_KEYS.includes(key)) throw new TypeError(`scheduler-conformance container: unknown header member ${key}`);
  const ordered = [];
  const seen = new Set();
  for (const record of cases) forEachSlot(record.constructions, (hash) => {
    if (seen.has(hash)) return;
    if (!(hash in table)) throw new Error(`scheduler-conformance container: a case refers to unknown value ${hash}`);
    seen.add(hash);
    ordered.push(hash);
  });
  const head = { format: FORMAT, version: FORMAT_VERSION };
  for (const key of HEADER_KEYS) if (key in header) head[key] = header[key];
  const lines = [JSON.stringify(head), `{"values":{${ordered.map((hash) => `${JSON.stringify(hash)}:${table[hash]}`).join(',')}}}`];
  for (const record of cases) lines.push(JSON.stringify({ case: record }));
  lines.push(JSON.stringify({ end: { cases: cases.length, events: cases.reduce((sum, record) => sum + record.events, 0) } }));
  return `${lines.join('\n')}\n`;
}

/** Reads a container strictly (canonical lines, hashes that match, the exact table); `resolve(slot)` gives a value's tree. */
export function readContainer(text) {
  if (typeof text !== 'string' || !text.endsWith('\n') || text.includes('\r')) throw new Error('scheduler-conformance container: not LF-terminated NDJSON');
  const lines = text.slice(0, -1).split('\n');
  const parse = (line, index) => {
    const parsed = JSON.parse(line);
    if (JSON.stringify(parsed) !== line) throw new Error(`scheduler-conformance container: line ${index + 1} is not canonical JSON`);
    return parsed;
  };
  const header = parse(lines[0], 0);
  if (header.format !== FORMAT || header.version !== FORMAT_VERSION) throw new Error(`scheduler-conformance container: unsupported format ${header.format}@${header.version}`);
  if (header.recording !== RECORDING_VERSION) throw new Error(`scheduler-conformance container: recording version ${header.recording}, this reader reads ${RECORDING_VERSION}`);
  const values = new Map(Object.entries(parse(lines[1], 1).values ?? {}));
  for (const [hash, tree] of values) if (hashText(stringifyTree(tree)) !== hash) throw new Error(`scheduler-conformance container: value ${hash} does not match its content`);
  const order = [];
  const seen = new Set();
  const end = parse(lines[lines.length - 1], lines.length - 1).end;
  if (lines.length < 3 || !end || typeof end !== 'object' || !Number.isSafeInteger(end.cases) || !Number.isSafeInteger(end.events)) throw new Error('scheduler-conformance container: no end line (a cut file)');
  const cases = lines.slice(2, -1).map((line, index) => {
    const record = parse(line, index + 2).case;
    if (!record || typeof record !== 'object' || !Array.isArray(record.constructions)) throw new Error(`scheduler-conformance container: line ${index + 3} is no case`);
    const held = record.constructions.reduce((sum, construction) => sum + construction.events.length, 0);
    if (record.events !== held) throw new Error(`scheduler-conformance container: line ${index + 3} says ${record.events} events and holds ${held}`);
    forEachSlot(record.constructions, (hash) => {
      if (!values.has(hash)) throw new Error(`scheduler-conformance container: line ${index + 3} refers to missing value ${hash}`);
      if (!seen.has(hash)) { seen.add(hash); order.push(hash); }
    });
    return record;
  });
  if (end.cases !== cases.length || end.events !== cases.reduce((sum, record) => sum + record.events, 0)) throw new Error(`scheduler-conformance container: the end line says ${end.cases} cases and ${end.events} events, the file holds ${cases.length} cases`);
  const tableOrder = [...values.keys()];
  if (tableOrder.length !== order.length || tableOrder.some((hash, index) => hash !== order[index])) throw new Error('scheduler-conformance container: the value table is not exactly the referenced values in order of first reference');
  return { header, values, cases, lines, end, resolve: (slot) => values.get(String(slot).slice(1)) };
}

const outcomeOf = (flags, status, constructions) => (flags.length ? 'unrecordable' : status === 'failed' ? 'inconclusive' : constructions === 0 ? 'empty' : 'recorded');

/**
 * Builds the containers of one recording: the recorder's raws joined with
 * the junit tests of each file (cases are paired with junit by order).
 * Returns `{ containers, incomplete, info, outcomes, cases }`; `incomplete`
 * lists `{ check, file?, case?, detail }` for everything that keeps the
 * recording from being complete, `info` the notes on cases that keep their
 * outcome (`{ note, file, case, detail }`). `expectedFiles` are the test files the run named.
 */
export function buildContainers({ raws: all, junit, root, expectedFiles = [], harnessDir = null }) {
  const incomplete = [];
  for (const raw of all) if (raw.unreadable) incomplete.push({ check: 'unreadable-raw', file: raw.name, detail: `the recording ${raw.name} cannot be read: ${raw.unreadable}` });
  const raws = all.filter((raw) => !raw.unreadable);
  const containers = [];
  const info = [];
  const outcomes = Object.fromEntries(OUTCOMES.map((name) => [name, 0]));
  const byFile = new Map();
  for (const test of testKeys(junit)) {
    if (!byFile.has(test.file)) byFile.set(test.file, []);
    byFile.get(test.file).push(test);
  }
  const rawFiles = new Map();
  for (const raw of raws) {
    if (rawFiles.has(raw.file)) incomplete.push({ check: 'duplicate', file: raw.file, detail: 'two recordings name the same test file' });
    rawFiles.set(raw.file, raw);
  }
  for (const file of new Set([...expectedFiles, ...byFile.keys()])) {
    if (!rawFiles.has(file)) incomplete.push({ check: 'no-recording', file, detail: 'no recording: the recorder never finished this file (it crashed, timed out or did not load)' });
    if (!byFile.has(file)) incomplete.push({ check: 'no-tests', file, detail: 'Bun reported no test of this file' });
  }
  for (const raw of raws) {
    for (const error of raw.errors) incomplete.push({ check: 'recorder-error', file: raw.file, detail: `recorder error: ${error}` });
    if (harnessDir) {
      const provenance = checkProvenance(raw, { root, harnessDir });
      if (provenance) incomplete.push({ check: 'provenance', file: raw.file, detail: `provenance: ${provenance}` });
    }
    const late = new Set(raw.lateCases ?? []);
    if (raw.unplaced && late.size === 0) incomplete.push({ check: 'unplaced', file: raw.file, detail: `${raw.unplaced} scheduler events arrived after the recording was written and belong to no case` });
    const ran = (byFile.get(raw.file) ?? []).filter((test) => test.status !== 'skipped');
    const tests = raw.cases.filter((entry) => entry.kind === 'test');
    if (ran.length !== tests.length) { incomplete.push({ check: 'count', file: raw.file, detail: `junit lists ${ran.length} tests that ran, the recorder saw ${tests.length}` }); continue; }
    const built = raw.cases.reduce((sum, entry) => sum + entry.constructions.length, 0);
    if (built === 0) incomplete.push({ check: 'no-construction', file: raw.file, detail: 'the file built no scheduler under the recorder (was the factory intercepted?)' });
    const cases = [];
    let index = 0;
    for (const entry of raw.cases) {
      const test = entry.kind === 'test' ? ran[index++] : null;
      const held = entry.constructions.reduce((sum, construction) => sum + construction.events.length, 0);
      if (entry.events !== held) incomplete.push({ check: 'event-count', file: raw.file, detail: `a case of ${raw.file} says it wrote ${entry.events} events and holds ${held}` });
      const flags = [...entry.flags, ...(late.has(caseKey(entry)) ? ['late-after-write'] : [])].filter((flag, at, list) => list.indexOf(flag) === at).sort(compare);
      const status = test ? test.status : 'ran';
      const outcome = outcomeOf(flags, status, entry.constructions.length);
      outcomes[outcome] += 1;
      const id = test ? test.key : `${raw.file} #hooks:${entry.hooks}`;
      if (outcome === 'unrecordable') incomplete.push({ check: 'unrecordable', file: raw.file, case: id, flags, detail: `${id} is unrecordable: ${flags.map(flagReason).join('; ')}` });
      if (outcome === 'inconclusive') incomplete.push({ check: 'failed', file: raw.file, case: id, detail: `${id} failed: its case is no reference` });
      const notes = [...(entry.notes ?? [])].sort(compare);
      for (const note of notes) info.push({ note, file: raw.file, case: id, detail: `${id}: ${note}: ${NOTE_REASONS[note] ?? 'a note'}` });
      cases.push({
        id, kind: entry.kind, file: raw.file, line: test ? test.line : null, describe: test ? test.describe : [], name: test ? test.name : `hooks after ${entry.hooks} tests`,
        status, outcome, flags, notes, events: held, constructions: entry.constructions,
      });
    }
    const testFilePath = path.join(root, raw.file);
    const header = {
      codec: raw.codec, recording: raw.recording, recorder: raw.recorder, modules: raw.modules, target: raw.target, clock: raw.clock, ...(raw.bun !== undefined ? { bun: raw.bun } : {}), ...(raw.node !== undefined ? { node: raw.node } : {}), ...(raw.electron !== undefined ? { electron: raw.electron } : {}), ...(raw.vitest !== undefined ? { vitest: raw.vitest } : {}),
      testFile: raw.file, testFileDigest: existsSync(testFilePath) ? sha256(readFileSync(testFilePath)) : null,
    };
    containers.push({ testFile: raw.file, name: `${pathStem(raw.file)}.ndjson`, cases: cases.length, text: containerText(header, cases, raw.values) });
  }
  if (raws.length === 0) incomplete.push({ check: 'empty', detail: 'no recording at all: did the preload run?' });
  else if (outcomes.recorded === 0) incomplete.push({ check: 'empty', detail: 'no case recorded a scheduler' });
  return { containers, incomplete, info, outcomes, cases: containers.reduce((sum, container) => sum + container.cases, 0) };
}

/**
 * Compares two recordings of the same files case by case, byte for byte:
 * a case whose line differs, or that only one recording has, is unstable.
 * The case line holds content hashes, so equal lines mean equal values.
 */
export function compareRecordings(first, second) {
  const unstable = [];
  const lines = (containers) => {
    const out = new Map();
    for (const container of containers) {
      const { lines: all, cases } = readContainer(container.text);
      cases.forEach((record, index) => out.set(record.id, { line: all[index + 2], record }));
    }
    return out;
  };
  const a = lines(first);
  const b = lines(second);
  for (const id of new Set([...a.keys(), ...b.keys()])) {
    const left = a.get(id);
    const right = b.get(id);
    if (!left || !right) { unstable.push({ case: id, detail: `recorded ${left ? 'only the first' : 'only the second'} time` }); continue; }
    if (left.line !== right.line) unstable.push({ case: id, detail: firstDifference(left.record, right.record) });
  }
  const order = (containers) => containers.map((container) => readContainer(container.text).cases.map((record) => record.id).join('\n')).join('\n');
  if (unstable.length === 0 && order(first) !== order(second)) unstable.push({ case: '(order)', detail: 'the cases were recorded in a different order' });
  return unstable;
}

function firstDifference(left, right) {
  const walk = (a, b, where) => {
    if (JSON.stringify(a) === JSON.stringify(b)) return null;
    if (a && b && typeof a === 'object' && typeof b === 'object') {
      for (const key of new Set([...Object.keys(a), ...Object.keys(b)])) {
        const found = walk(a[key], b[key], `${where}.${key}`);
        if (found) return found;
      }
    }
    return `${where}: ${JSON.stringify(a)?.slice(0, 120)} then ${JSON.stringify(b)?.slice(0, 120)}`;
  };
  return walk(left, right, 'case') ?? 'the bytes differ';
}

/** Every case of a set of containers, with its container's resolver. */
export function allCases(containers) {
  const out = [];
  for (const container of containers) {
    const read = readContainer(container.text);
    for (const record of read.cases) out.push({ ...record, resolve: read.resolve, header: read.header });
  }
  return out;
}

/**
 * Identifier order (design §8.2 Q7): every task, lease and wave identifier a
 * recording drew, and the pairs whose order by code unit differs from their
 * order by `localeCompare` with the `en` locale (the scheduler sorts task IDs
 * with `localeCompare` at the default locale).
 */
export function identifierOrder(containers) {
  const bySite = new Map();
  for (const record of allCases(containers)) for (const construction of record.constructions) for (const event of construction.events) {
    if (event.kind !== 'draw' || !['createTaskId', 'createLeaseToken', 'createWaveId'].includes(event.site)) continue;
    const value = record.resolve(event.value);
    if (typeof value !== 'string') continue;
    if (!bySite.has(event.site)) bySite.set(event.site, new Set());
    bySite.get(event.site).add(value);
  }
  const result = {};
  for (const [site, set] of [...bySite].sort(([a], [b]) => compare(a, b))) {
    const ids = [...set];
    let pairs = 0;
    const differing = [];
    for (let i = 0; i < ids.length; i += 1) for (let j = i + 1; j < ids.length; j += 1) {
      pairs += 1;
      const byUnit = Math.sign(compare(ids[i], ids[j]));
      const byLocale = Math.sign(ids[i].localeCompare(ids[j], 'en'));
      if (byUnit !== byLocale) differing.push([ids[i], ids[j]]);
    }
    result[site] = { identifiers: ids.length, pairs, differing: differing.length, examples: differing.slice(0, 3) };
  }
  return result;
}

export const PLACES = Object.freeze(['rest', 'drain', 'quiet', 'during', 'group', 'return', 'with', 'settle', 'chain', 'busy']);
/** The anchors of a `chain` mark (none: a settlement's continuation; `return`: a call's return; `port`: a port call). */
export const CHAIN_ANCHORS = Object.freeze(['return', 'port']);
/**
 * How many generations of a settlement's continuation the `chain` mark counts (recorder.mjs, "the continuation
 * chain"): an input in a later one is `busy`.
 */
export const CHAIN_GENERATIONS = 64;
const ARRIVED_KINDS = new Set(['call', 'control', 'callback', 'fire', 'abort', 'step']);
/** An input that arrived on its own (the replayer delivers it), not one the scheduler asked for. */
export const isArrivedEvent = (event) => event.dir === 'in' && (ARRIVED_KINDS.has(event.kind) || (event.kind === 'answer' && (event.outcome === 'resolve' || event.outcome === 'reject')));
/** A case's events in one total order (`at`), each with its construction `c`. */
export const caseEvents = (record) => record.constructions.flatMap((construction) => construction.events.map((event) => ({ ...event, c: construction.n }))).sort((a, b) => a.at - b.at);

/**
 * What a `quiet` mark (package X3b-2b) needs the recording to show: right before the input, a run of member calls
 * (constructions included), each a call through its own return with no promise returned, with nothing between them,
 * back to one that arrived with its case idle: the case's first event, or one placed at a rest point (`rest`, `drain`)
 * or `quiet` itself. What the recording cannot show, that each of those runs queued no job, is the recorder's claim.
 */
export function quietChain(list, index) {
  let at = index;
  for (;;) {
    const end = list[at - 1];
    if (!end || end.dir !== 'out' || end.kind !== 'return' || end.promise === true || !Number.isSafeInteger(end.call)) return false;
    let start = at - 2;
    while (start >= 0 && !(list[start].dir === 'in' && list[start].kind === 'call' && list[start].call === end.call && list[start].c === end.c)) start -= 1;
    if (start < 0) return false;
    // Inside the run: only what the call itself read, drew, was answered or handed out, never another input or settlement.
    for (const event of list.slice(start + 1, at - 1)) if (isArrivedEvent(event) || event.kind === 'return' || event.kind === 'throw' || event.kind === 'settle') return false;
    const call = list[start];
    if (start === 0 || call.place === 'rest' || call.place === 'drain' || call.place === 'quiet') return true;
    at = start;
  }
}

/**
 * Where the comparison of a recorded case ends, read from the recording alone
 * (never from a replay): the index, in `at` order, of its first arrived input
 * whose place does not fix where it arrived (`busy`, or a mark the recording
 * does not back: `during` with no port, `return` whose port's promise answer
 * is not marked settled that way, `with` or `settle` that does not follow
 * that call's return or settlement, `drain` whose `since` is not the event
 * right before it, `quiet` whose `since` is not the event right before it or
 * that no run of synchronous calls back to an idle point precedes
 * (`quietChain`), `chain` whose call has no settlement (or return, for
 * `anchor: 'return'`; or whose port has not answered, for `anchor: 'port'`)
 * before it, whose generation is out of range (a settlement's own at 0, an
 * answer's in a port's continuation at 2), or whose continuation another input
 * already took at the same or a later generation, an unknown place; and a port
 * whose answer says its code ran the microtask queue, `drained`: the comparison
 * then ends at its call). Returns `{ events, limit, busy }`: the case is
 * compared on events [0, limit); `busy` is that input's event, or null when
 * every input is placed (limit = events).
 */
export function casePlacement(record, list = caseEvents(record)) {
  const answers = new Map();
  const settled = new Set(); // `${construction}:${call}:settle` of the settlements so far, `:return` of the returns and throws, `${construction}:${port}:port` of the ports that answered
  const taken = new Map(); // a continuation an input was placed in (`settle`, `chain`) -> the generation of the latest one: each later one at a higher generation (O0i)
  const ports = new Map(); // `${construction}:${port}` -> index of its call
  for (const [index, event] of list.entries()) {
    if (event.kind === 'port') ports.set(`${event.c}:${event.port}`, index);
    // A port whose code ran the microtask queue before it answered: the comparison ends at its call.
    if (event.kind === 'answer' && event.drained === true) return { events: list.length, limit: ports.get(`${event.c}:${event.port}`) ?? index, busy: event };
    if (event.kind === 'answer' && event.outcome === 'promise') answers.set(`${event.c}:${event.port}`, event);
    if (event.kind === 'answer' && (event.outcome === 'return' || event.outcome === 'throw' || event.outcome === 'promise') && ports.has(`${event.c}:${event.port}`)) settled.add(`${event.c}:${event.port}:port`);
    if (event.kind === 'settle') settled.add(`${event.c}:${event.call}:settle`);
    if (event.kind === 'return' || event.kind === 'throw') settled.add(`${event.c}:${event.call}:return`);
    if (!isArrivedEvent(event)) continue;
    const before = list[index - 1];
    const known = event.anchor === undefined || CHAIN_ANCHORS.includes(event.anchor);
    const anchor = event.place === 'chain' ? `${event.from}:${event.after}:${known && event.anchor !== undefined ? event.anchor : 'settle'}` : event.place === 'settle' ? `${before?.c}:${event.after}:settle` : null;
    const generation = event.place === 'settle' ? 0 : event.generation;
    if (anchor !== null && taken.has(anchor) && !(generation > taken.get(anchor))) return { events: list.length, limit: index, busy: event };
    if (anchor !== null) taken.set(anchor, generation);
    const least = event.anchor === 'port' ? (event.kind === 'answer' ? 2 : 1) : (event.kind === 'answer' || event.anchor === 'return' ? 1 : 0);
    const placed = (event.place === 'rest' && event.during === undefined)
      || (event.place === 'drain' && event.during === undefined && Number.isSafeInteger(event.since) && event.since >= 1 && before?.at === event.since)
      || (event.place === 'quiet' && event.during === undefined && Number.isSafeInteger(event.since) && before?.at === event.since && quietChain(list, index))
      || (event.place === 'during' && event.during !== undefined && event.kind !== 'answer')
      || (event.place === 'group' && event.during === undefined)
      || (event.place === 'return' && event.kind === 'answer' && answers.get(`${event.c}:${event.port}`)?.settled === event.outcome)
      || (event.place === 'with' && event.during === undefined && (before?.kind === 'return' || before?.kind === 'throw') && before.call === event.after && Number.isSafeInteger(event.after))
      || (event.place === 'settle' && event.during === undefined && before?.kind === 'settle' && before.call === event.after && Number.isSafeInteger(event.after))
      || (event.place === 'chain' && event.during === undefined && Number.isSafeInteger(event.from) && Number.isSafeInteger(event.after) && known
        && settled.has(anchor) && Number.isSafeInteger(event.generation) && event.generation >= least && event.generation <= CHAIN_GENERATIONS);
    if (!placed) return { events: list.length, limit: index, busy: event };
  }
  return { events: list.length, limit: list.length, busy: null };
}

/** One line per outcome count, in a fixed order. */
export const outcomeLine = (outcomes) => OUTCOMES.map((name) => `${outcomes[name] ?? 0} ${name}`).join(', ');
export const formatIncomplete = (entry) => `inconclusive (${entry.check})${entry.file ? ` ${entry.file}` : ''}: ${entry.detail}`;
