#!/usr/bin/env node
// The TypeScript replayer of the client engine conformance harness: the
// closure check (design file 29 §4.3, package C0d). It replays every recorded
// case of the families it can replay against the TypeScript modules
// themselves and requires an exact reproduction: what each step returned or
// threw, the arguments after it, the change set, every effect and their
// order (replay-compare.mjs). A difference means the recording missed an
// input (a recorder gap), the replayer is wrong, or the engine is not
// deterministic; it is never masked.
//
//   node scripts/client-conformance/replay.mjs --toys [--modes=file,isolated] [--json=<file>]
//   node scripts/client-conformance/replay.mjs --from=<directory of containers> --port-map=<file> [--cwd=<dir>] [--families=a,b] [--modes=] [--json=]
//
// Each case is replayed twice: in file order (the cases of one container, in
// order, on one fresh module instance, as the tests ran them) and alone (on
// a fresh module instance of its own). A step's input is delivered, the
// engine runs to quiescence, and only then is the next delivered. The engine
// is a process behind the protocol of engine.mjs; here the TypeScript one.
//
// Outcomes per case: `reproduced`; `different` (the first differing step,
// every check that differs there and its first differing path); `unrecordable`
// (as recorded: never judged); `no-reference` (recorded inconclusive or
// unstable: never judged); `not-replayable` (a feature a later package
// replays, named with that package); `inconclusive` (the replayer could not
// judge it: the engine was lost or did not answer in time, an entry it cannot
// place, an input it cannot rebuild); `not-ported` (an engine that is not
// the TypeScript one refused the family as one it does not implement: its
// cases are not judged, and this closure is inconclusive). Exit codes as every tool of the
// harness: 0 only when every case that should be judged was judged in both
// modes and none differs, and at least one was; 1 a difference; 3
// inconclusive (precedence over 1); 64 usage.
import { closeSync, existsSync, openSync, readdirSync, readFileSync, readSync, realpathSync, statSync, writeFileSync } from 'node:fs';
import { availableParallelism } from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { ENGINES, readContainer, VALUE_REF } from './container.mjs';
import { expandAnswer, LONG_STRING, openEngine, prefixBase, PROTOCOL, shareStrings, stringTable, tableEntries, typescriptEngine } from './engine.mjs';
import { checkManifest, readManifestText, recordedFamilies } from './manifest.mjs';
import { importPortName, loadPortMap } from './port-map.mjs';
import { createScratch, EXIT, HARNESS_DIR, parseOptions, recordOnce, REPOSITORY_ROOT, stopOnInterrupt, TOY_EXPECTED } from './record.mjs';
import { compareCandidate } from './candidate-compare.mjs';
import { bindPlan, caseLayout, envOf, groupHolds, notReplayable, stepSequence } from './replay-compare.mjs';

export { groupHolds };

export const MODES = Object.freeze(['file', 'isolated']);
/**
 * The recording semantics this replayer and the candidate comparer read (the
 * recorder's RECORDING_VERSION, which the self-test pins equal): a container
 * of another recording is refused, never read by rules it was not made by
 * (the group layout rests on how this recording places effects).
 */
export const RECORDING = 10;
export const REPLAY_TOY_DIR = path.join(HARNESS_DIR, 'toy', 'replay');
export const REPLAY_PORT_MAP = path.join(REPLAY_TOY_DIR, 'replay-port-map.json');
export const REPLAY_TOYS = Object.freeze(['toy-relay.toy.mjs', 'toy-store.toy.mjs', 'toy-loaded.toy.mjs', 'toy-stored.toy.mjs', 'toy-loaded-mocked.toy.mjs', 'toy-partial.toy.mjs']);
/**
 * Cases of the replayer's own toys that must be recorded unrecordable with exactly this flag (fixtures, never a
 * waiver): a module no family maps that writes the toy store, its module state or a box it handed out moves what
 * the family holds outside its steps.
 */
export const REPLAY_UNRECORDABLE = Object.freeze([
  { file: 'toy-store.toy.mjs', name: 'a module no family maps moves the state between the test\'s own calls (unrecordable: state-moved)', flags: ['state-moved'] },
  // C0e fix round: a passed-through call that changes module state with no notification (a state comparison, not the store's listener, sees it).
  { file: 'toy-store.toy.mjs', name: 'a module no family maps writes the module state, with no notification, between the test\'s own calls (unrecordable: state-moved)', flags: ['state-moved'] },
  // A box the family handed out, written through the family's own reference (the recorder's listener on the handed-out store sees it).
  { file: 'toy-store.toy.mjs', name: 'a module no family maps writes a box the family handed out, through the family\'s own reference (unrecordable: handed-out-touched)', flags: ['handed-out-touched'] },
  // Package C19: a promise job a passed-through call started writes the store and reads the clock with no step open:
  // the toy store's own line is flagged, the case is not (the toy relay's case of the same test stays recorded).
  { file: 'toy-store.toy.mjs', name: 'a job a module no family maps started writes the store (unrecordable: outside-chain, state-moved), the relay case stays recorded (package C19)', flags: ['outside-chain', 'state-moved'] },
  // Package C16c: a function in a Map a port object holds, and a member of a port the family lists with `members` that the list does not name.
  { file: 'toy-loaded.toy.mjs', name: 'a function in a Map a port object holds is flagged, never called unrecorded (package C16c)', flags: ['port-collection-code'] },
  { file: 'toy-loaded.toy.mjs', name: 'the family using a client member its port does not list is flagged (package C16c)', flags: ['port-member-unlisted'] },
  // Package C21: answers settling in one turn for reads the test started in a row, each continuation awaiting another
  // async function: the first answer's settle step holds what ran between the arrivals and forwards the rest.
  { file: 'toy-loaded.toy.mjs', name: 'reads whose answers settle in one turn, each awaiting another async function, are flagged interleaved (package C21)', flags: ['interleaved'] },
  // Package C22: a read of `process` in a step of a family that lists it in globalsAtLoad.
  { file: 'toy-loaded.toy.mjs', name: 'a read of process in a step is no input the recorder takes, and is flagged (package C22)', flags: ['process-read'] },
  // Package C28: a port of the family the test calls through another name before the family's first step: the call
  // site does not show the port, so it may be a closure of the family whose frame a tail call removed.
  { file: 'toy-relay.toy.mjs', name: 'the test calls a port of the family through another name before its first step (unrecordable: port-no-line)', flags: ['port-no-line'] },
  // Package C32: a stub the test writes onto a port object through a name the file does not bind to it: the write's
  // source does not show the port object, so it stays flagged.
  { file: 'toy-loaded.toy.mjs', name: 'a stub written through a name the file does not bind to the client is flagged (unrecordable: port-no-line)', flags: ['port-no-line'] },
  // Package C34: a test spying on an action of another family's store state (the toy store's line, whose step is the
  // test's mock), and a pass-through call through the store toy persisted handed a port while it loaded.
  { file: 'toy-loaded.toy.mjs', name: 'a test spying on an action of another family\'s store state flags that store, whose step would be the test\'s (unrecordable: test-function)', flags: ['test-function'] },
  { file: 'toy-stored.toy.mjs', name: 'an action called through the store the module handed a port while it loaded is a pass-through call (unrecordable: state-moved), the relay case stays recorded', flags: ['state-moved'] },
]);
/**
 * The replayer's own toy families: a pure one (C0d), a store and timer one (C0e), one that calls its ports while it
 * loads (CH1), a store whose setState persists to a port (C17) and a partial family, one entry of its module (C27).
 */
export const REPLAY_FAMILIES = Object.freeze(['toy-relay', 'toy-store', 'toy-loaded', 'toy-persisted', 'toy-partial']);
/**
 * The replayer's own fixtures: the cases of its toy family that must not be
 * reproduced in a mode, with the check that must report them. Every other
 * judged case must be reproduced in both modes.
 */
export const REPLAY_FIXTURES = Object.freeze([
  { case: /toy-relay\.toy\.mjs:\d+ toy relay > a later test sees the count the earlier test left #1\/toy-relay$/, mode: 'isolated', check: 'result', step: 1,
    reason: 'hidden module state (a counter no export snapshots): file order reproduces it, a case alone starts from a fresh module (design §5, "hidden module state")' },
]);
// A halt the replayer causes itself (it could not place or rebuild a step) is no judgement of the engine.
const INCONCLUSIVE_HALTS = new Set(['unplaced', 'rebuild', 'quiescence']);
const DEFAULT_DEADLINE_MS = 300000;

/** What the engine needs of a family of the port map: its module, entries, injected ports and module ports. */
export function familyDescriptor(portMap, name) {
  const family = portMap.families.find((item) => item.name === name);
  if (!family) return null;
  const ports = [];
  for (const [module, target] of portMap.modules) {
    for (const [exportName, port] of target.ports) if (port.families.includes(name)) ports.push({ module, export: exportName, name: port.name });
  }
  // A store's setState and subscribe take the test's functions as ports, as the recorder's store wrapper declares them.
  const storePorts = family.store ? [
    { entry: `${family.store}.setState`, arg: 0, name: 'updater', onlyFunction: true, seeds: true },
    { entry: `${family.store}.subscribe`, arg: 0, name: 'subscriber', perStep: true, onlyFunction: true },
    { entry: `${family.store}.subscribe`, arg: 1, name: 'subscriber.listener', perStep: true, onlyFunction: true },
  ] : [];
  // `onlyFunction`: the argument is a port only when it is a function (a partial state is data); an object handed in
  // at any other injected position is a port object (package C0f). `collections` (package C30): its Maps and Sets of
  // functions are ports too, which the Rust runner checks against its port.
  const injected = [...(family.injected ?? []).map((item) => ({ entry: item.entry, ...(item.member !== undefined ? { member: item.member } : {}), arg: item.arg, ...(item.key !== undefined ? { key: item.key } : {}), name: item.name, ...(item.onlyFunction ? { onlyFunction: true } : {}), ...(item.collections ? { collections: true } : {}) })), ...storePorts];
  // A per-step port (a store's subscriber) is named by the step that hands it in: `<name>@<n>`.
  const portNamePattern = (item) => (item.perStep ? `${item.name}@` : item.name);
  return {
    name, module: family.module, state: family.state ?? null,
    ...(family.store ? { store: family.store } : {}),
    ...(family.moduleState ? { moduleState: { bindings: [...family.moduleState.bindings], ...(family.moduleState.stores ? { stores: [...family.moduleState.stores] } : {}) } } : {}),
    // The globals whose reads by the module's body while it loads are load calls (package C22).
    ...(family.globalsAtLoad ? { globalsAtLoad: [...family.globalsAtLoad.names] } : {}),
    entries: (family.entries ?? []).map((entry) => ({ export: entry.export, ...(entry.draft !== undefined ? { draft: entry.draft } : {}) })),
    injected,
    injectedNames: injected.map(portNamePattern),
    // The ports whose answers are port objects when they have behaviour (a microtask later): injected items, module
    // ports and globals so listed; every port named after one of them (its members, its answers) wraps its answers too.
    wrapAnswers: [...(family.injected ?? []).filter((item) => item.wrapAnswers === true).map((item) => item.name),
      ...[...portMap.modules.values()].flatMap((target) => [...target.ports.values()].filter((port) => port.wrapAnswers && port.families.includes(name)).map((port) => port.name)),
      ...Object.entries(portMap.globals ?? {}).filter(([, options]) => options.wrapAnswers === true).map(([global]) => global),
      // A dynamic import's namespace is a port object a microtask after the import settles (package C32).
      ...(family.imports ?? []).map((item) => importPortName(item.specifier))],
    // The dynamic imports the module's engine code makes (package C32): each the port `import:<specifier>`.
    ...(family.imports ? { imports: family.imports.map((item) => item.specifier) } : {}),
    ports, unordered: (family.unorderedPorts ?? []).map((waiver) => waiver.port),
  };
}

/** A case with every value slot replaced by its tree (context left out: it is never replayed). */
function resolveCase(record, resolve) {
  // Each recorded value made once for the case and shared where it recurs (package X6b-h: a long case refers to the
  // same large values at every step); the replayer and its comparisons only read a resolved case.
  const made = new Map();
  const deep = (value) => {
    if (typeof value === 'string' && VALUE_REF.test(value)) return resolve(value, made);
    if (Array.isArray(value)) return value.map(deep);
    if (value !== null && typeof value === 'object') { const out = {}; for (const key of Object.keys(value)) out[key] = deep(value[key]); return out; }
    return value;
  };
  const { context: _context, ...rest } = record;
  return { ...rest, entry: deep(record.entry), steps: deep(record.steps), end: deep(record.end) };
}

/** A stateful family (package C0e): its state is recorded at entry, after every step and at the end, and seeded into a replay. */
export const isStatefulFamily = (family) => Boolean(family.store || family.moduleState);
/**
 * Every step is an input the engine delivers (a call, `new` or `get`, a timer firing, a port's promise
 * settling), so the case can be delivered in file order, to keep the module's history, even when it is not judged.
 */
const deliverable = (kase) => kase.steps.every((step) => ['call', 'new', 'get', 'timer', 'settle', 'callback'].includes(step.input.kind) && (step.input.during === undefined || step.input.duringCall !== undefined));

/**
 * The closure's comparison (the exact rules): replay-compare.mjs compareExact
 * on the engine's protocol-5 answer, through the candidate comparer so the
 * order of each group is compared as well (candidate-compare.mjs).
 */
export const compareClosure = (kase, replayed, options) => compareCandidate(kase, replayed, { ...options, rules: 'exact' });

/** Two codec trees with the same content, identity numbers aside (each read alone, its numbers by first appearance). */
/**
 * Whether a state the module's load left (`load.state`, package C23: taken alone, so with no identity wrappers) is the
 * content of a case's entry state, whose identity wrappers (`id`, `ref`) follow what the whole case line shares: both
 * compared with every `id` replaced by its value and every `ref` by the value of its `id`. Sharing is not compared here;
 * a first case not seeded on this has its entry state compared exactly, identities included.
 */
export function sameLoadState(loadState, entryState) {
  const plain = (tree) => {
    const values = new Map();
    const walk = (node) => {
      if (Array.isArray(node)) return node.map(walk);
      if (node === null || typeof node !== 'object') return node;
      if (node.$dr === 'id' && Number.isInteger(node.n)) { const value = walk(node.value); values.set(node.n, value); return value; }
      if (node.$dr === 'ref' && Number.isInteger(node.n)) return values.has(node.n) ? values.get(node.n) : node;
      const out = {};
      for (const key of Object.keys(node)) out[key] = walk(node[key]);
      return out;
    };
    return JSON.stringify(walk(tree));
  };
  return plain(loadState) === plain(entryState);
}

export function sameContent(left, right) {
  const canonical = (tree) => {
    const numbers = new Map();
    const walk = (node) => {
      if (Array.isArray(node)) return node.map(walk);
      if (node === null || typeof node !== 'object') return node;
      if ((node.$dr === 'id' || node.$dr === 'ref') && Number.isInteger(node.n)) {
        if (!numbers.has(node.n)) numbers.set(node.n, numbers.size + 1);
        return node.$dr === 'id' ? { $dr: 'id', n: numbers.get(node.n), value: walk(node.value) } : { $dr: 'ref', n: numbers.get(node.n) };
      }
      const out = {};
      for (const key of Object.keys(node)) out[key] = walk(node[key]);
      return out;
    };
    return JSON.stringify(walk(tree));
  };
  return canonical(left) === canonical(right);
}

/** A container's first line: read from the start of its file when it has one, else cut from its text. */
function headerLine(item) {
  if (!item.file) { const { text } = item; const end = text.indexOf('\n'); return end < 0 ? text : text.slice(0, end); }
  const fd = openSync(item.file, 'r');
  try {
    const parts = [];
    const chunk = Buffer.alloc(1 << 16);
    for (let read; (read = readSync(fd, chunk, 0, chunk.length, null)) > 0;) {
      const end = chunk.subarray(0, read).indexOf(10);
      if (end >= 0) { parts.push(Buffer.from(chunk.subarray(0, end))); break; }
      parts.push(Buffer.from(chunk.subarray(0, read)));
    }
    return Buffer.concat(parts).toString('utf8');
  } finally { closeSync(fd); }
}

/**
 * Reads containers (`{ name, text }`) and decides each case: judged, or why
 * not. Returns `{ containers, problems }`; each container keeps its reader so
 * its cases are resolved only when a unit needs them.
 */
export function planContainers(list, portMap, { families = null, portMapOf = null } = {}) {
  const problems = [];
  const containers = [];
  for (const item of list) {
    const { name } = item;
    // A container of a family not asked for is not read past its header line (package X6b-h: nor read whole, when it
    // is read from its file).
    if (families) {
      let head = null;
      try { head = JSON.parse(headerLine(item)); } catch { head = null; }
      if (head && typeof head.family === 'string' && !families.includes(head.family)) continue;
    }
    const { text } = item;
    let reader;
    try { reader = readContainer(text); } catch (error) { problems.push({ check: 'container', container: name, detail: error.message }); continue; }
    const { header } = reader;
    if (families && !families.includes(header.family)) continue;
    // A family client-reference.json pins is planned with its reference checkout's copy of the map (package X6b-r):
    // the same digest, its module paths in the checkout.
    const map = portMapOf ? portMapOf(header.family) : portMap;
    const family = familyDescriptor(map, header.family);
    if (!family) { problems.push({ check: 'family', container: name, detail: `family ${header.family} is not in the port map` }); continue; }
    if (header.portMap !== map.digest) { problems.push({ check: 'header', container: name, detail: `recorded with port map ${header.portMap}, replayed with ${map.digest}` }); continue; }
    if (header.recording !== RECORDING) { problems.push({ check: 'header', container: name, detail: `made by recording ${header.recording}, and this replayer reads recording ${RECORDING} only: record it again` }); continue; }
    // Decision CD6: the engine the recording ran on decides the job order at the engine-dependent sites, so a container
    // that names none (or one no engine reproduces) is refused, never replayed with a default.
    if (!ENGINES.includes(header.engine)) { problems.push({ check: 'engine', container: name, detail: `the recording names no engine it ran on (${JSON.stringify(header.engine ?? null)}), so whose job order to reproduce is unknown: record it again` }); continue; }
    const cases = reader.cases.map((record) => {
      const verdict = { id: record.id, outcome: record.outcome, judge: false, reason: null, later: null, deliver: false };
      if (record.outcome === 'unrecordable') verdict.reason = record.reason ?? 'unrecordable';
      else if (record.outcome !== 'recorded') verdict.reason = `recorded ${record.outcome}: ${record.reason ?? 'no reference'}`;
      return { record, verdict };
    });
    for (const item of cases) {
      const not = notReplayable(item.record, family, { resolve: reader.resolve });
      item.verdict.deliver = not === null && deliverable(item.record);
      if (item.record.outcome !== 'recorded') continue;
      if (not) { item.verdict.reason = not.feature; item.verdict.later = not.later; continue; }
      item.verdict.judge = true;
    }
    containers.push({ name, family, header, reader, cases });
  }
  return { containers, problems };
}

const outcomeOf = (verdict) => (verdict.judge ? null : verdict.outcome === 'unrecordable' ? 'unrecordable' : verdict.outcome !== 'recorded' ? 'no-reference' : 'not-replayable');

// A difference that something the engine noted after a case ended (or between its steps and its end) makes.
const outsideDifference = (entries, when) => ({ check: 'outside', kind: 'value', step: null, path: '/outside', expected: `nothing ${when}`, actual: JSON.stringify(entries.map((entry) => entry.what)).slice(0, 400) });

/**
 * Not ported is all or nothing (the C0i review's B1): a family is not ported
 * only when the engine refused it in every unit it was asked to open, in
 * every mode. One refused in some units and run in others (refused in file
 * order, where module history is, and run alone, say) is an engine that chose
 * what it is judged on: a problem (the run is inconclusive), and every case of
 * that family is inconclusive. So is an engine whose `hello` names a family it
 * then refuses. `opens`: `{ family, mode, refused }` per unit opened.
 */
export function notPortedProblems(opens, engineInfo) {
  const problems = [];
  const partlyRefused = new Set();
  for (const family of new Set(opens.filter((entry) => entry.refused).map((entry) => entry.family))) {
    const of = opens.filter((entry) => entry.family === family);
    const refused = of.filter((entry) => entry.refused);
    if (refused.length < of.length) {
      partlyRefused.add(family);
      problems.push({ check: 'not-ported-partly', detail: `the engine refused family ${family} as not ported in ${refused.length} of its ${of.length} units (${[...new Set(refused.map((entry) => entry.mode))].join(', ')}) and ran it in the others: a family is not ported in every unit or in none` });
    }
    if (engineInfo?.families?.includes(family)) problems.push({ check: 'not-ported-listed', detail: `the engine's hello names family ${family} as implemented, and it refused it as not ported` });
  }
  return { problems, partlyRefused };
}

/**
 * A case's outcome from what each mode gave: reproduced only when every mode
 * ran it and reproduced it; not ported only when every mode refused it and
 * its family was refused everywhere (`partlyRefused` false); refused in some
 * mode only, or in a family refused in some units only, inconclusive.
 */
export function caseOutcome(verdict, ran, modes, partlyRefused = false) {
  const recorded = outcomeOf(verdict);
  if (recorded !== null) return recorded;
  if (ran.length === modes.length && ran.every((entry) => entry.outcome === 'not-ported') && !partlyRefused) return 'not-ported';
  if (ran.some((entry) => entry.outcome === 'not-ported') || partlyRefused) return 'inconclusive';
  if (ran.length < modes.length) return 'inconclusive';
  if (ran.some((entry) => entry.outcome === 'inconclusive')) return 'inconclusive';
  if (ran.some((entry) => entry.outcome === 'different')) return 'different';
  return 'reproduced';
}

/** Runs one unit (a fresh module instance) on the engine: its cases in order, each step to quiescence before the next. */
async function runUnit(engine, unit, plants, results, notes, compare = compareClosure, opens = []) {
  const { container, mode, items, id } = unit;
  const where = `${container.name} (${mode})`;
  // What the family's module graph took when it loaded (container format 5): the same for every case of the container.
  // The recording's engine (decision CD6): the engine follows its job order at the engine-dependent sites and names the
  // one it took; one that took another is refused (its cases inconclusive), never judged.
  // The state the module's load left (`load.state`, package C23) is a recorded output: the engine is never told it.
  const { state: loadState, ...load } = container.header.load ?? {};
  const asked = await engine.request({ op: 'open', unit: id, family: container.family, plants, engine: container.header.engine, ...(container.header.load ? { load } : {}) }, { what: `open of ${container.family.name} for ${where}` }).catch((error) => ({ ok: false, error: error.message, lost: true }));
  const opened = asked.ok && asked.engine !== container.header.engine ? { ok: false, error: `the engine opened the unit as ${JSON.stringify(asked.engine ?? null)}; the recording ran on ${container.header.engine}` } : asked;
  const judgeAll = (outcome, detail) => { for (const item of items) if (item.verdict.judge) results.get(item.key)[mode] = { outcome, differences: [], detail, stepsCompared: 0 }; };
  // An engine that does not implement the family says so (`notPorted`, package C0i): its cases are not ported, never
  // judged, and a run that holds them is partial (candidate.mjs), never a pass.
  // Every open is noted (the family, the mode, whether it was refused), so a family refused in some units only is found.
  opens.push({ family: container.family.name, mode, refused: !opened.ok && opened.notPorted === true });
  if (!opened.ok && opened.notPorted === true) { judgeAll('not-ported', `the engine does not implement ${container.family.name}: ${opened.error}`); return; }
  if (!opened.ok) { judgeAll('inconclusive', `the engine could not open ${container.family.name}: ${opened.error}`); await engine.request({ op: 'close', unit: id, force: true }, { what: `close of ${where}` }).catch(() => {}); return; }
  if ((opened.load ?? []).length) notes.push(`${where}: module load noted ${JSON.stringify(opened.load.map((entry) => entry.what)).slice(0, 300)} (not compared: no case was open)`);
  // What the engine noted after a case ended is that case's: a case the replayer judged differs by it (check `outside`).
  let previous = null;
  const charge = (entries, when) => {
    if (!entries?.length || !previous) return;
    const entry = previous.verdict.judge ? results.get(previous.key)[mode] : null;
    if (!entry) { notes.push(`${where}: ${previous.verdict.id}, not judged, left ${JSON.stringify(entries.map((item) => item.what)).slice(0, 300)} ${when}`); return; }
    if (entry.outcome === 'inconclusive') return;
    entry.outcome = 'different';
    entry.differences.push(outsideDifference(entries, when));
  };
  let lost = null;
  // The recorded end state of the case delivered before, in file order; before the first, the state the module's load
  // left when the recording has it (package C23), so a first case that starts there is not seeded and the engine's own
  // load is judged by its entry state.
  let endedWith = mode === 'file' && loadState !== undefined ? loadState : null;
  for (const item of items) {
    if (lost) { if (item.verdict.judge) results.get(item.key)[mode] = { outcome: 'inconclusive', differences: [], detail: lost, stepsCompared: 0 }; continue; }
    const kase = resolveCase(item.record, container.reader.resolve);
    const plan = bindPlan(kase);
    const label = (what) => `${what} of ${kase.id} in ${where}`;
    try {
      // The engine is told nothing that names the case: the replayer keeps the mapping from its unit and order to `kase`.
      const begun = await engine.request({ op: 'case', unit: id }, { what: label('the case') });
      if (!begun.ok) throw new Error(begun.error);
      charge(begun.between, 'after the case ended');
      previous = item;
      // A stateful family's case starts from its recorded entry state: seeded alone, and in file order where the
      // recording says the state moved since the case before ended (a case not delivered, code no step holds).
      // In file order the first case is seeded too: what the module's load and the code before the first case (an
      // engine module no family maps, setting the guard's executor while it loads) left is recorded, not rebuilt.
      const seedIt = isStatefulFamily(container.family) && kase.entry?.state
        && (mode === 'isolated' || endedWith === null || !(loadState !== undefined && endedWith === loadState ? sameLoadState(loadState, kase.entry.state) : sameContent(endedWith, kase.entry.state)));
      // Only a judged case's end is where the engine's own history stands; after any other the next case is seeded.
      endedWith = item.verdict.judge ? (kase.end?.state ?? null) : null;
      // Protocol 6: the case's requests, their string tables, prefix strings and forget lists, planned from the
      // recording alone before the first request goes.
      const requests = caseRequests(kase, plan, { seed: seedIt ? kase.entry.state : null });
      let sent = -1;
      for (const request of requests.list) {
        if (request.seed) {
          const seeded = await engine.request({ op: 'seed', unit: id, ...request.message() }, { what: label('the seed') });
          if (!seeded.ok) throw new Error(seeded.error);
          sent = request.at;
          continue;
        }
        const message = { op: 'step', unit: id, step: request.message() };
        const answer = await engine.request(message, { what: label(`step ${request.index + 1} (recorded ${kase.steps[request.index].n})`) });
        if (!answer.ok) throw new Error(answer.error);
        if (answer.halted) { sent = request.at; break; }
        sent = request.at;
      }
      // What the requests a halt left unsent would have forgotten goes with the end, so the case still ends holding nothing.
      const rest = requests.forgetAfter(sent);
      const ended = await engine.request({ op: 'end', unit: id, ...(rest ? { forget: rest } : {}) }, { what: label('the end') });
      if (!ended.ok) throw new Error(ended.error);
      const replayed = readReplayed(ended.replayed, kase);
      // Protocol 6: every name the case's requests gave was forgotten by the last request that names it, so the engine
      // holds nothing when the case ends; anything held is a forget list that missed a name (check `forget-complete`).
      const held = ended.replayed?.held;
      if (!(held && held.strings === 0 && held.ids === 0)) throw new Error(`forget-complete: the case ended holding ${JSON.stringify(held ?? null)} (strings, object numbers) that no forget list named`);
      if (!item.verdict.judge) { if (replayed.outside.length) notes.push(`${where}: ${kase.id}, not judged, made ${JSON.stringify(replayed.outside.map((entry) => entry.what)).slice(0, 300)} while no step was open`); continue; }
      const { differences, stepsCompared, freedoms } = compare(kase, replayed, { unordered: container.family.unordered, family: container.family.name });
      const halt = replayed.halt;
      const inconclusive = halt && INCONCLUSIVE_HALTS.has(halt.check) && differences.every((entry) => entry.check === 'halt' || entry.step === halt.step);
      results.get(item.key)[mode] = {
        outcome: inconclusive ? 'inconclusive' : differences.length ? 'different' : 'reproduced',
        differences, stepsCompared, steps: kase.steps.length,
        detail: inconclusive ? `the replayer could not deliver step ${halt.step}: ${halt.check}: ${halt.detail}` : null,
        // A binding not found is no difference by itself: a later input that names the object then differs by identity.
        notes: replayed.bindFailures.length ? [`${replayed.bindFailures.length} bindings not found`] : [],
        // The freedoms a candidate engine's comparison needed to reproduce the case (none for the exact rules).
        ...(freedoms?.length ? { freedoms } : {}),
      };
    } catch (error) {
      lost = `the engine failed on ${kase.id}: ${error.message}`;
      if (item.verdict.judge) results.get(item.key)[mode] = { outcome: 'inconclusive', differences: [], detail: lost, stepsCompared: 0 };
    }
  }
  // A unit the engine lost (or that did not answer in time) is stopped at once, so a hung step takes no core for the rest of the run.
  const closed = await engine.request({ op: 'close', unit: id, ...(lost ? { force: true } : {}) }, { what: `close of ${where}` }).catch(() => null);
  if (!lost) charge(closed?.between, 'after the case ended');
}

/** The object numbers a request's binds name (the `n` of each). */
const bindNames = (binds, ids) => { for (const request of binds ?? []) if (Number.isInteger(request?.n)) ids.add(request.n); };

/**
 * The requests of one case (protocol 6), planned from the recording alone:
 * the seed (when `seed` is a state tree) and every top-level step, each with
 * the long strings it adds to the case's table (a string that extends one of
 * the newest entries as a prefix string), and the names no later request
 * names as its `forget`. A held step's names are used when the step that
 * delivers it comes, so they are forgotten there. Returns `{ list, forgetAfter }`:
 * `list` in order, each `{ at, seed?, index?, message() }`; `forgetAfter(at)`
 * the union of the forget lists of the requests after `at` (sent with the end
 * when a halt left them unsent), or null.
 */
export function caseRequests(kase, plan, { seed = null } = {}) {
  const layout = caseLayout(kase.steps);
  const holds = groupHolds(kase.steps);
  const table = [];
  const known = new Map();
  const bases = new Map();
  // One step's message: its input, the answers of its effects, the bind plan, and the inputs the test made inside
  // its port calls (`during`), which travel with it and are delivered inside those calls. Protocol 5: a top-level
  // step's env answers its effects and those of the inputs nested in it, in the order they were made (its part of
  // its group's answers); a nested input's own env is empty.
  const stepMessage = (index, share = (node) => shareStrings(node, table, known)) => {
    const step = kase.steps[index];
    const given = { kind: step.input.kind, entry: step.input.entry, args: step.input.args, now: step.input.now };
    // `together` and `immediate` (recording 8) say how the input arrived; the engine delivers by them and echoes neither.
    for (const key of ['id', 'port', 'call', 'outcome', 'together', 'immediate', 'seeded']) if (step.input[key] !== undefined) given[key] = step.input[key];
    if (Object.prototype.hasOwnProperty.call(step.input, 'value')) given.value = step.input.value;
    if (Object.prototype.hasOwnProperty.call(step.input, 'target')) given.target = step.input.target;
    const during = [];
    kase.steps.forEach((inner, at) => { if (at > index && inner.input.during === step.n && inner.input.duringCall !== undefined) during.push({ call: inner.input.duringCall, step: stepMessage(at, share) }); });
    const env = step.input.during === undefined ? envOf({ effects: stepSequence(layout, index) }) : [];
    return { input: share(given), env: share(env), bind: plan[index], ...(during.length ? { during } : {}) };
  };
  const top = kase.steps.map((step, index) => index).filter((index) => kase.steps[index].input.during === undefined);
  const list = [];
  if (seed !== null) list.push({ seed: true, build: (share = (node) => shareStrings(node, table, known)) => ({ state: share(seed), bind: plan.entry }) });
  for (const index of top) {
    const step = kase.steps[index];
    const hold = holds.has(index);
    list.push({ index, hold, build: (share) => ({ ...stepMessage(index, share), ...(index === 0 ? { entryBind: plan.entry } : {}), ...(step.late ? { late: true } : {}), ...(hold ? { hold: true } : {}) }) });
  }
  // The first pass walks every message once, in the order it is built, to number its strings and learn its names
  // without making it (package X6b-h: a long case's messages are large): messages are made one at a time, when sent.
  const lastUse = { strings: new Map(), ids: new Map() };
  const added = [];
  let deliveredAt = list.length - 1;
  const deliverer = new Array(list.length);
  for (let at = list.length - 1; at >= 0; at -= 1) { if (!list[at].hold) deliveredAt = at; deliverer[at] = deliveredAt; }
  list.forEach((request, at) => {
    const before = table.length;
    const strings = new Set();
    const ids = new Set();
    // shareStrings's walk (members in key order, items in order), numbering the long strings and noting the names.
    const scan = (value) => {
      if (typeof value === 'string') {
        if (value.length < LONG_STRING) return;
        let index = known.get(value);
        if (index === undefined) { index = table.length; table.push(value); known.set(value, index); }
        strings.add(index);
        return;
      }
      if (value === null || typeof value !== 'object') return;
      if (Array.isArray(value)) { for (const item of value) scan(item); return; }
      if (value.$dr === 'id' && Number.isInteger(value.n)) ids.add(value.n);
      for (const key of Object.keys(value)) scan(value[key]);
    };
    const message = request.build((node) => { scan(node); return null; });
    for (let index = before; index < table.length; index += 1) {
      // The longest of the newest entries that the string starts with (a streamed text's version before it).
      const base = prefixBase(table, index);
      if (base !== undefined) bases.set(index, base);
    }
    added.push([before, table.length]);
    bindNames(message.bind, ids);
    bindNames(message.entryBind, ids);
    for (const step of (function* nested(items) { for (const item of items ?? []) { yield item.step; yield* nested(item.step.during); } })(message.during)) bindNames(step.bind, ids);
    for (let index = before; index < table.length; index += 1) { strings.add(index); if (bases.has(index)) lastUse.strings.set(bases.get(index), Math.max(lastUse.strings.get(bases.get(index)) ?? -1, deliverer[at])); }
    for (const index of strings) lastUse.strings.set(index, Math.max(lastUse.strings.get(index) ?? -1, deliverer[at]));
    for (const n of ids) lastUse.ids.set(n, Math.max(lastUse.ids.get(n) ?? -1, deliverer[at]));
  });
  const forget = list.map(() => ({ strings: [], ids: [] }));
  for (const [index, at] of lastUse.strings) forget[at].strings.push(index);
  for (const [n, at] of lastUse.ids) forget[at].ids.push(n);
  const forgetOf = (at) => {
    const { strings, ids } = forget[at];
    return strings.length || ids.length ? { ...(strings.length ? { strings: strings.sort((a, b) => a - b) } : {}), ...(ids.length ? { ids: ids.sort((a, b) => a - b) } : {}) } : null;
  };
  return {
    list: list.map((request, at) => ({
      at, ...(request.seed ? { seed: true } : { index: request.index }),
      message: () => {
        const [from, to] = added[at];
        const out = forgetOf(at);
        return { ...request.build(), ...(to > from ? { strings: tableEntries(table, from, to, bases) } : {}), ...(out ? { forget: out } : {}) };
      },
    })),
    forgetAfter: (sent) => {
      const strings = [];
      const ids = [];
      for (let at = sent + 1; at < list.length; at += 1) { strings.push(...forget[at].strings); ids.push(...forget[at].ids); }
      return strings.length || ids.length ? { ...(strings.length ? { strings: strings.sort((a, b) => a - b) } : {}), ...(ids.length ? { ids: ids.sort((a, b) => a - b) } : {}) } : null;
    },
  };
}

/**
 * What an engine's `end` answered, in the shape the comparison reads: its
 * strings put back, and every member a careless engine might leave out
 * present (no steps is a step-count difference, not an engine failure; no
 * groups, a difference of every effect). Protocol 5: steps carry their group
 * and positions, `groups` the effects in the order the engine made them. The
 * halt's step is the engine's count, mapped back to the recorded step number.
 */
function readReplayed(replayed, kase) {
  const given = replayed !== null && typeof replayed === 'object' ? replayed : {};
  // Protocol 6: prefix strings made whole (JavaScript keeps a concatenation as a reference to its parts).
  const strings = Array.isArray(given.strings) ? stringTable(given.strings) : [];
  // Protocol 6: the answer's tree table, each entry made once and shared where it stands (the comparison only reads).
  const trees = Array.isArray(given.trees) ? given.trees : [];
  const made = new Map();
  const expandStrings = (node, table) => expandAnswer(node, table, trees, made);
  const steps = Array.isArray(given.steps) ? expandStrings(given.steps, strings).filter((step) => step !== null && typeof step === 'object').map((step) => ({ ...step, input: step.input ?? {} })) : [];
  const groups = Array.isArray(given.groups) ? expandStrings(given.groups, strings).map((group) => ({ effects: Array.isArray(group?.effects) ? group.effects : [] })) : [];
  const halt = given.halt && typeof given.halt === 'object' ? { ...given.halt, step: Number.isInteger(given.halt.step) ? (kase.steps[given.halt.step - 1]?.n ?? given.halt.step) : given.halt.step } : null;
  const state = (key) => (Object.prototype.hasOwnProperty.call(given, key) ? expandStrings(given[key], strings) : undefined);
  return { steps, groups, entry: state('entry'), end: state('end'), pending: Array.isArray(given.pending) ? expandStrings(given.pending, strings) : undefined, halt, outside: Array.isArray(given.outside) ? given.outside : [], bindFailures: Array.isArray(given.bindFailures) ? given.bindFailures : [] };
}

/**
 * Replays the planned containers on `engine` (a process description:
 * engine.mjs typescriptEngine) in `modes`, `concurrency` units at a time.
 * `plants` ({ module, source }) load a planted copy of a module in place of
 * its file. `compare` judges each replayed case (replay-compare.mjs
 * compareClosure, the exact rules; a candidate engine's comparer passes its own).
 * Resolves `{ cases, problems, engineStderr }`; each case
 * `{ container, family, id, outcome, modes: { file?, isolated? }, reason, later }`.
 */
export async function replayPlanned(planned, { engine, modes = MODES, plants = [], concurrency, deadlineMs = DEFAULT_DEADLINE_MS, startDeadlineMs, compare = compareClosure }) {
  const results = new Map();
  const units = [];
  let unitId = 0;
  for (const container of planned.containers) {
    const items = container.cases.map((item, index) => ({ ...item, key: `${container.name}\0${index}` }));
    for (const item of items) results.set(item.key, {});
    if (modes.includes('file')) {
      const delivered = items.filter((item) => item.verdict.deliver);
      if (delivered.some((item) => item.verdict.judge)) units.push({ id: (unitId += 1), container, mode: 'file', items: delivered });
    }
    if (modes.includes('isolated')) for (const item of items) if (item.verdict.judge) units.push({ id: (unitId += 1), container, mode: 'isolated', items: [item] });
  }
  const engineProcess = openEngine({ ...engine, deadlineMs });
  const problems = [];
  const notes = [];
  const opens = [];
  let engineInfo = null;
  try {
    const hello = await engineProcess.request({ op: 'hello', protocol: PROTOCOL }, { what: 'hello', deadlineMs: startDeadlineMs ?? deadlineMs });
    if (!hello.ok) throw new Error(hello.error);
    // An engine may name the families it implements (package C0i's runner does); the TypeScript engine runs them all.
    engineInfo = { name: typeof hello.engine === 'string' ? hello.engine : engineProcess.name, ...(Array.isArray(hello.families) ? { families: hello.families.filter((name) => typeof name === 'string') } : {}) };
    if (hello.protocol !== PROTOCOL) throw new Error(`engine ${engineProcess.name} speaks protocol ${hello.protocol}; this replayer speaks ${PROTOCOL}`);
    let next = 0;
    const width = Math.max(1, Math.min(units.length, concurrency ?? Math.max(1, Math.min(4, Math.floor(availableParallelism() / 2)))));
    await Promise.all(Array.from({ length: width }, async () => {
      while (next < units.length) {
        const unit = units[next];
        next += 1;
        await runUnit(engineProcess, unit, plants, results, notes, compare, opens);
      }
    }));
  } catch (error) {
    problems.push({ check: 'engine', detail: `${error.message}${engineProcess.stderr ? `\n${engineProcess.stderr.trim().slice(-2000)}` : ''}` });
  } finally {
    await engineProcess.stop();
  }
  const { problems: refusals, partlyRefused } = notPortedProblems(opens, engineInfo);
  problems.push(...refusals);
  const cases = [];
  for (const container of planned.containers) {
    container.cases.forEach((item, index) => {
      const byMode = results.get(`${container.name}\0${index}`);
      const ran = modes.map((mode) => byMode[mode]).filter(Boolean);
      const outcome = caseOutcome(item.verdict, ran, modes, partlyRefused.has(container.family.name));
      cases.push({ container: container.name, family: container.family.name, id: item.verdict.id, outcome, modes: byMode, reason: item.verdict.reason, later: item.verdict.later, delivered: item.verdict.deliver });
    });
  }
  return { cases, problems, notes, engineStderr: engineProcess.stderr, engine: engineInfo };
}

/** Counts per family and outcome, and per family the features a later package replays. */
export function summarize(cases, modes = MODES) {
  const families = {};
  for (const kase of cases) {
    const row = (families[kase.family] ??= { cases: 0, judged: 0, reproduced: 0, different: 0, inconclusive: 0, unrecordable: 0, 'no-reference': 0, 'not-replayable': 0, 'not-ported': 0, byMode: {}, later: {}, stepsCompared: 0, steps: 0 });
    row.cases += 1;
    row[kase.outcome] += 1;
    if (['reproduced', 'different', 'inconclusive'].includes(kase.outcome)) row.judged += 1;
    if (kase.later) row.later[`${kase.reason} (${kase.later})`] = (row.later[`${kase.reason} (${kase.later})`] ?? 0) + 1;
    for (const mode of modes) {
      const entry = kase.modes[mode];
      if (!entry) continue;
      const byMode = (row.byMode[mode] ??= { reproduced: 0, different: 0, inconclusive: 0, 'not-ported': 0 });
      byMode[entry.outcome] += 1;
      if (mode === modes[0]) { row.stepsCompared += entry.stepsCompared ?? 0; row.steps += entry.steps ?? 0; }
    }
  }
  return families;
}

/** One line for a difference: the case, the mode, the step, each check that differs there and its first differing path. */
export function formatCase(kase) {
  const parts = [];
  for (const [mode, entry] of Object.entries(kase.modes)) {
    if (entry.outcome === 'reproduced') continue;
    if (entry.outcome === 'inconclusive') { parts.push(`${mode}: inconclusive: ${entry.detail}`); continue; }
    const step = entry.differences[0]?.step;
    parts.push(`${mode}: step ${step}: ${entry.differences.map((item) => `${item.check}${item.kind ? `/${item.kind}` : ''} at ${item.path}: expected ${item.expected}, replayed ${item.actual}${item.detail && item.check !== 'halt' ? ` (${item.detail})` : ''}`).join('; ')}`);
  }
  return `${kase.outcome} ${kase.id} [${kase.container}]: ${parts.join(' | ')}`;
}

/**
 * Judges a replay: `expected` lists fixtures that must differ in a mode with
 * a check (REPLAY_FIXTURES); every other judged case must be reproduced;
 * every family of `requireFamilies` must have a judged case.
 * Returns `{ code, failures, inconclusive, fixtures }`.
 */
export function judgeReplay(result, { expected = [], modes = MODES, requireJudged = true, requireFamilies = [], allowNotPorted = false } = {}) {
  const failures = [];
  const inconclusive = [...result.problems.map((problem) => `${problem.check}${problem.container ? ` ${problem.container}` : ''}: ${problem.detail}`)];
  const fixtures = [];
  for (const kase of result.cases) {
    const fixture = expected.filter((item) => item.case.test(kase.id));
    for (const mode of modes) {
      const entry = kase.modes[mode];
      if (!entry) continue;
      const wanted = fixture.find((item) => item.mode === mode);
      if (entry.outcome === 'inconclusive') { inconclusive.push(`${kase.id} (${mode}): ${entry.detail}`); continue; }
      // A family the engine does not implement: inconclusive here, a skipped part of a candidate run (which says so).
      // A mode refused while the case is not not-ported as a whole (another mode ran it): inconclusive, allowed or not.
      if (entry.outcome === 'not-ported') { if (!allowNotPorted) inconclusive.push(`${kase.id} (${mode}): not ported: ${entry.detail}`); else if (kase.outcome !== 'not-ported') inconclusive.push(`${kase.id} (${mode}): not ported in this mode only (${kase.outcome} as a whole): ${entry.detail}`); continue; }
      if (wanted) {
        const hit = entry.outcome === 'different' && entry.differences.some((item) => item.check === wanted.check && (wanted.step === undefined || item.step === wanted.step));
        fixtures.push({ case: kase.id, mode, caught: hit });
        if (!hit) failures.push(`fixture ${kase.id} (${mode}) must differ by ${wanted.check}${wanted.step ? ` at step ${wanted.step}` : ''}: ${entry.outcome === 'reproduced' ? 'it was reproduced' : formatCase(kase)}`);
        continue;
      }
      if (entry.outcome === 'different') failures.push(formatCase({ ...kase, modes: { [mode]: entry } }));
    }
    if (kase.outcome === 'inconclusive' && modes.some((mode) => !kase.modes[mode])) inconclusive.push(`${kase.id}: not run in every mode`);
  }
  for (const item of expected) if (!result.cases.some((kase) => item.case.test(kase.id) && kase.modes[item.mode])) inconclusive.push(`fixture ${item.case} (${item.mode}) was not replayed`);
  if (requireJudged && !result.cases.some((kase) => ['reproduced', 'different'].includes(kase.outcome))) inconclusive.push('nothing was replayed: no case could be judged');
  // A family that must be judged and has no judged case was not judged at all: never a pass.
  for (const family of requireFamilies) {
    if (!result.cases.some((kase) => kase.family === family && ['reproduced', 'different'].includes(kase.outcome))) inconclusive.push(`family ${family} has no judged case`);
  }
  const code = inconclusive.length ? EXIT.inconclusive : failures.length ? EXIT.fail : EXIT.pass;
  return { code, failures, inconclusive, fixtures };
}

/** The summary lines of a replay: per family, then totals. */
export function reportLines(result, verdict, modes = MODES) {
  const families = summarize(result.cases, modes);
  const lines = [];
  const notYet = [];
  for (const [name, row] of Object.entries(families).sort(([a], [b]) => (a < b ? -1 : 1))) {
    const byMode = modes.map((mode) => `${mode} ${row.byMode[mode]?.reproduced ?? 0}/${row.judged}`).join(', ');
    lines.push(`${name}: ${row.cases} cases; ${row.judged} judged (reproduced ${byMode}; ${row.different} different, ${row.inconclusive} inconclusive), ${row.stepsCompared}/${row.steps} steps compared; ${row.unrecordable} unrecordable, ${row['no-reference']} no reference, ${row['not-replayable']} not replayable yet${row['not-ported'] ? `, ${row['not-ported']} not ported` : ''}${Object.keys(row.later).length ? `: ${Object.entries(row.later).map(([what, count]) => `${count} ${what}`).join('; ')}` : ''}`);
    if (row['not-replayable']) notYet.push(name);
  }
  const total = (key) => Object.values(families).reduce((sum, row) => sum + row[key], 0);
  const steps = Object.values(families).reduce((sum, row) => sum + row.stepsCompared, 0);
  const allSteps = Object.values(families).reduce((sum, row) => sum + row.steps, 0);
  lines.push(`${new Set(result.cases.map((kase) => kase.container)).size} containers, ${result.cases.length} cases: ${total('reproduced')} reproduced (${modes.join(' and ')}), ${total('different')} different, ${total('inconclusive')} inconclusive, ${total('unrecordable')} unrecordable, ${total('no-reference')} no reference, ${total('not-replayable')} not replayable yet${notYet.length ? ` (${notYet.join(', ')})` : ''}${total('not-ported') ? `, ${total('not-ported')} not ported (${Object.entries(families).filter(([, row]) => row['not-ported']).map(([name]) => name).join(', ')})` : ''}; ${steps}/${allSteps} steps compared; ${verdict.fixtures.length ? `${verdict.fixtures.filter((item) => item.caught).length}/${verdict.fixtures.length} fixtures caught; ` : ''}${verdict.failures.length} differences, ${verdict.inconclusive.length} inconclusive problems; exit ${verdict.code}`);
  return lines;
}

/** Containers of a directory, by name. */
export function readContainerDir(directory) {
  // Each container's text is read from its file whenever it is asked for (package X6b-h): a recording is hundreds of
  // megabytes, and a reader that judges some families, or one family at a time, holds only what it reads.
  return readdirSync(directory).filter((name) => name.endsWith('.ndjson')).sort().map((name) => {
    const file = path.join(directory, name);
    return { name, file, get text() { return readFileSync(file, 'utf8'); } };
  });
}

/**
 * A recording directory as the closure reads it: its containers, checked
 * against the recording's manifest (manifest.mjs; a missing, extra or altered
 * container, a changed count or a re-marked case is a `manifest` problem),
 * and the families it must judge: those asked for, or every family of the
 * manifest with a recorded case, and every family of the port map when the
 * recording was of all of them. Returns `{ list, problems, requireFamilies,
 * manifest }`.
 */
/**
 * The `reference-pin` problems of a recording's manifest against the pins in
 * force (client-reference.mjs clientPins, package X6b-r): each family it holds
 * must have been recorded from the commit its pin names (`references`), and a
 * family with no pin from the working tree. A pinned family recorded from the
 * working tree is no reference for it, nor one recorded from another commit.
 */
export function referenceProblems(manifest, pins, { families = null } = {}) {
  if (!manifest) return [];
  const problems = [];
  const recorded = manifest.references ?? {};
  if (typeof recorded !== 'object' || recorded === null || Array.isArray(recorded)) return [{ check: 'reference-pin', detail: 'the manifest\'s references are not an object of families to commits' }];
  for (const family of [...new Set([...Object.keys(manifest.families ?? {}), ...Object.keys(recorded)])].sort()) {
    if (families && !families.includes(family)) continue;
    const pinned = Object.hasOwn(pins, family) ? pins[family] : null;
    const from = Object.hasOwn(recorded, family) ? recorded[family] : null;
    if (pinned === from) continue;
    problems.push({ check: 'reference-pin', detail: pinned ? `family ${family} is pinned at ${pinned} (client-reference.json) but was recorded from ${from ?? 'the working tree'}: record it again` : `family ${family} was recorded from ${from}, and no pin names it: record it again from the working tree` });
  }
  return problems;
}

export function readRecording(directory, portMap, { families = null, pins = null } = {}) {
  const list = readContainerDir(directory);
  const { problems, manifest } = checkManifest(readManifestText(directory), list, { portMap: portMap.digest });
  if (pins) problems.push(...referenceProblems(manifest, pins, { families }));
  const required = new Set(families ?? recordedFamilies(manifest));
  if (manifest && manifest.scope === null && !families) {
    for (const family of portMap.families) if (!Object.hasOwn(manifest.families, family.name)) problems.push({ check: 'manifest', detail: `family ${family.name} of the port map is not in the recording` });
  }
  return { list, problems, requireFamilies: [...required].sort(), manifest };
}

/**
 * An engine given on the command line (`--engine=<file>`): a `.mjs` or `.js`
 * file is run by this Node, anything else as an executable; `args` follow.
 * The protocol is engine.mjs's; `cwd` is where it runs.
 */
export function commandEngine(file, { args = [], cwd }) {
  const absolute = path.resolve(file);
  const script = /\.[cm]?js$/.test(absolute);
  return { name: path.basename(absolute), command: script ? process.execPath : absolute, args: script ? [absolute, ...args] : args, cwd };
}

/** Records the replayer's own toy family into `workDir` (scratch); resolves the recording (record.mjs recordOnce). */
export async function recordReplayToys({ workDir, harnessDir = HARNESS_DIR, root: given = REPOSITORY_ROOT }) {
  // Port names are paths relative to the root: a root reached through a symbolic link (the OS temp dir) is resolved first.
  const root = realpathSync(given);
  const files = REPLAY_TOYS.map((name) => path.relative(root, path.join(harnessDir, 'toy', 'replay', name)).split(path.sep).join('/'));
  const recorded = await recordOnce({ files, cwd: root, root, portMap: path.join(harnessDir, 'toy', 'replay', 'replay-port-map.json'), families: [...REPLAY_FAMILIES], workDir, recorder: path.join(harnessDir, 'recorder.mjs') });
  // The fixtures of REPLAY_UNRECORDABLE are expected unrecordable, each with exactly its flags; one that is not is a problem.
  const expected = REPLAY_UNRECORDABLE.map((item) => ({ ...item, seen: false }));
  const incomplete = [];
  for (const entry of recorded.incomplete) {
    const match = entry.check === 'unrecordable' && expected.find((item) => String(entry.file).endsWith(`/${item.file}`) && item.name === entry.name && JSON.stringify([...entry.flags].sort()) === JSON.stringify([...item.flags].sort()));
    if (match) match.seen = true; else incomplete.push(entry);
  }
  for (const item of expected) if (!item.seen) incomplete.push({ check: 'unrecordable-expected', file: item.file, detail: `${item.name} must be unrecordable, flagged ${item.flags.join(', ')}` });
  return { ...recorded, incomplete };
}

/**
 * The toy closure: the tracked toy corpus (toy/expected) and a fresh recording
 * of the replayer's own toy family, each replayed with its port map; the
 * fixtures of REPLAY_FIXTURES must differ as listed. Resolves
 * `{ results: [toyCorpus, replayToys], verdicts, code }`.
 */
export async function toyClosure({ workDir, harnessDir: givenDir = HARNESS_DIR, root: given = REPOSITORY_ROOT, modes = MODES, plants = [], plantsReplay = plants, concurrency, recording, expectedDir = TOY_EXPECTED }) {
  const root = realpathSync(given);
  const harnessDir = realpathSync(givenDir);
  const toyMap = loadPortMap(path.join(harnessDir, 'toy', 'port-map.json'), { root });
  const replayMap = loadPortMap(path.join(harnessDir, 'toy', 'replay', 'replay-port-map.json'), { root });
  const engine = typescriptEngine({ cwd: root });
  const recorded = recording ?? await recordReplayToys({ workDir, harnessDir, root });
  const problems = recorded.incomplete.map((entry) => ({ check: `recording ${entry.check}`, detail: entry.detail }));
  const corpus = planContainers(readContainerDir(expectedDir), toyMap);
  const own = planContainers(recorded.containers.map((container) => ({ name: container.name, text: container.text })), replayMap);
  const [first, second] = await Promise.all([
    replayPlanned(corpus, { engine, modes, plants, concurrency }),
    replayPlanned(own, { engine, modes, plants: plantsReplay, concurrency }),
  ]);
  first.problems.unshift(...corpus.problems);
  second.problems.unshift(...own.problems, ...problems);
  const verdicts = [judgeReplay(first, { modes }), judgeReplay(second, { modes, expected: REPLAY_FIXTURES })];
  const code = verdicts.some((verdict) => verdict.code === EXIT.inconclusive) ? EXIT.inconclusive : verdicts.some((verdict) => verdict.code === EXIT.fail) ? EXIT.fail : EXIT.pass;
  return { results: [first, second], verdicts, code };
}

// ------------------------------------------------------------------ command line

export async function main(argv = process.argv.slice(2), { log = console.log, error = console.error } = {}) {
  const usage = 'usage: replay.mjs --toys | --from=<recording directory> --port-map=<file> [--cwd=<dir>] [--families=a,b] [--engine=<file> [--engine-args=a,b]]; [--modes=file,isolated] [--json=<file>] [--concurrency=N] [--deadline-ms=N] [--keep-artifacts]';
  const parsed = parseOptions(argv, { flags: ['toys', 'keep-artifacts'], values: ['from', 'port-map', 'cwd', 'families', 'modes', 'json', 'concurrency', 'deadline-ms', 'engine', 'engine-args'] });
  if (parsed.error) { error(`${parsed.error}\n${usage}`); return EXIT.usage; }
  const { options, positionals } = parsed;
  if (positionals.length || (options.toys === true) === (options.from !== undefined)) { error(usage); return EXIT.usage; }
  const modes = options.modes ? options.modes.split(',').filter(Boolean) : [...MODES];
  if (modes.length === 0 || modes.some((mode) => !MODES.includes(mode))) { error(`--modes takes ${MODES.join(', ')}\n${usage}`); return EXIT.usage; }
  const concurrency = options.concurrency !== undefined ? Number(options.concurrency) : undefined;
  if (concurrency !== undefined && (!Number.isInteger(concurrency) || concurrency < 1)) { error(`--concurrency must be a positive integer\n${usage}`); return EXIT.usage; }
  const deadlineMs = options['deadline-ms'] !== undefined ? Number(options['deadline-ms']) : DEFAULT_DEADLINE_MS;
  if (!Number.isInteger(deadlineMs) || deadlineMs < 1) { error(`--deadline-ms must be a positive integer\n${usage}`); return EXIT.usage; }
  if ((options.engine !== undefined || options['engine-args'] !== undefined) && (options.toys || !options.engine)) { error(`--engine takes a file and goes with --from\n${usage}`); return EXIT.usage; }
  // An interrupt stops the engine (and a recording's bun) first. Only the toy closure records (into scratch); a replay of a
  // given directory writes nothing.
  stopOnInterrupt();
  const scratch = options.toys ? createScratch('client-conformance-replay', { keepArtifacts: options['keep-artifacts'] === true }) : null;
  let status = 'failed';
  try {
    let results;
    let verdicts;
    let code;
    if (options.toys) {
      ({ results, verdicts, code } = await toyClosure({ workDir: scratch.dir, modes, concurrency }));
    } else {
      if (!options['port-map'] || !existsSync(options.from) || !statSync(options.from).isDirectory()) { error(`--from needs a directory and --port-map a file\n${usage}`); return EXIT.usage; }
      let portMap;
      try { portMap = loadPortMap(path.resolve(options['port-map']), { root: REPOSITORY_ROOT }); } catch (failure) { error(failure.message); return EXIT.usage; }
      const families = options.families ? options.families.split(',').filter(Boolean) : null;
      const recording = readRecording(path.resolve(options.from), portMap, { families });
      const planned = planContainers(recording.list, portMap, { families });
      const cwd = path.resolve(options.cwd ?? REPOSITORY_ROOT);
      const engine = options.engine ? commandEngine(options.engine, { args: options['engine-args'] ? options['engine-args'].split(',') : [], cwd }) : typescriptEngine({ cwd });
      const result = await replayPlanned(planned, { engine, modes, concurrency, deadlineMs });
      result.problems.unshift(...recording.problems, ...planned.problems);
      results = [result];
      verdicts = [judgeReplay(result, { modes, requireFamilies: recording.requireFamilies })];
      code = verdicts[0].code;
    }
    results.forEach((result, index) => {
      for (const line of verdicts[index].inconclusive) error(`inconclusive: ${line}`);
      for (const line of verdicts[index].failures) error(`different: ${line}`);
      for (const line of reportLines(result, verdicts[index], modes)) log(line);
    });
    if (options.json) writeFileSync(options.json, `${JSON.stringify({ code, runs: results.map((result, index) => ({ families: summarize(result.cases, modes), verdict: verdicts[index], cases: result.cases })) }, null, 2)}\n`);
    status = code === EXIT.pass ? 'passed' : 'failed';
    return code;
  } finally {
    scratch?.finish(status);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  process.exitCode = await main();
}

