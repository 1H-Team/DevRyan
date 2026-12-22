// Harness-owned toy family of the replayer's load calls (client conformance
// harness, package CH1): a module that calls its ports while it loads, as the
// session message loader reads the feature flag store and the notification
// store takes its storage. What it took then (a flag, a store's state, a
// storage it later writes) shapes every later step, so a replay must open the
// family with the recording's answers. Package C16c adds reads of the toy
// store in a step (a port call answered by a port object, its action a step
// of the toy store), a spread of that state (the `keys` effect), a header
// deep in a wrapped answer, a Map of functions in a port object (flagged),
// and a client port listed with `members`. Package C18 adds a crossing whose
// argument holds this family's port object, which the toy store reads.
// Package C21 adds a listener the module subscribes while it loads (called
// back later from outside) and an `instanceof` of a port module's class, and
// reads whose answers settle in one turn, each continuation awaiting another
// async function (flagged interleaved). Package C22 adds reads of `window` and
// `process` while the module loads (load reads), one of `process` in a step
// (flagged process-read), and an answer settled when its call returned,
// before an async entry the test calls right after it. Package C23 adds a
// module it imports that reads a member of its client port while it loads,
// before the toy's own body starts, and a Map of stores a port answers (listed
// with `collections`), whose entries' getState it calls. Package C32 adds a
// dynamic import of the host module (listed under `imports`: its promise
// settles as an input, its namespace a port object), a gate one call derives
// and a later call hands out again (its settlement placed by the job that
// settles it), an import whose answer a test-released settle overtakes, and
// a port call an earlier input's chain makes in a later input's step, which
// calls back a listener while it runs. Package C34 adds a step that sets the
// toy store's state (a crossing: its setState a port call of this family), and
// a call of the function a wrapped port's promise answers (a port function).
// Product code never imports it.
import { awaitCheck, childStores, client, HostError, onSignal, openStore, readFlag, scopedClient } from './toy-loaded-host.mjs';
import { peerAtLoad } from './toy-loaded-peer.mjs';
import { counterStore, memoOf, setExecutor } from './toy-store.mjs';

const fastAtLoad = readFlag('fast');
const countAtLoad = counterStore.getState().count;
const storage = openStore('toy-loaded');
const seenAtLoad = storage.getItem('seen');
// A listener handed to a port while the module loads (package C21): a call of it from outside is this family's input.
onSignal((value) => { storage.setItem('heard', value); });
// An executor handed to the toy store while the module loads (package C31): the toy store's step that calls it is a
// crossing into this family's load-time closure, its callback input.
setExecutor((value) => { storage.setItem('ran', value); return `ran:${value}`; });
// Globals the body reads while it loads (package C22, `globalsAtLoad`): whether a window is there, and the process's
// HOME (the isolated HOME of the run, written as <isolation-root>): load reads, answered from the recording.
const windowAtLoad = typeof window;
const homeAtLoad = typeof process === 'undefined' ? null : (process.env.HOME ?? null);

export function remember(key, value) {
  storage.setItem(key, value);
  return `${fastAtLoad ? 'fast' : 'slow'}:${key}`;
}

export function recall(key) {
  return { value: storage.getItem(key), countAtLoad, seenAtLoad };
}

/**
 * Opens a box another family handed out through the source the caller hands in (package CH1), as the history opens a
 * directory store through the child store manager: what this family does with the box is its port calls.
 */
export function sizeVia(source, name) {
  const box = source.open(name);
  const again = source.open(name);
  return { size: box.getState().items.length, same: box === again };
}

/** Reads the toy store in a step (package C16c): a port call answered by a port object; its action a step of the toy store. */
export function countNow(key) {
  const state = counterStore.getState();
  state.remember(key, state.count);
  return state.count;
}

/** Copies the toy store's state with a spread (package C16c): the `keys` effect, then a read per data key. */
export function copyState() {
  const copy = { ...counterStore.getState() };
  return { count: copy.count, items: copy.items.length, add: typeof copy.add };
}

/** Reads a header deep in what the caller's api answers (package C16c): a wrapped answer, three plain levels down. */
export async function headerVia(api) {
  const answer = await api.fetch();
  return answer.response.headers.get('x-next');
}

/** Calls the first function of a Map the caller's source holds (package C16c): the case is flagged port-collection-code. */
export function firstOf(source) {
  for (const [, run] of source.runs) return run();
  return null;
}

/** Opens through the client, a port this family lists with `members: ["open"]` (package C16c). */
export function openVia(name) {
  return client.open(name);
}

/** Uses a member of the client the port does not list (package C16c): the case is flagged port-member-unlisted. */
export function otherVia() {
  return client.other();
}

/**
 * Hands the caller's source, this family's port object, to the toy store (package C18), as the session message loader
 * hands the change attribution store its directory store's state: a crossing. What the store reads of it is the store's
 * step's, and the harness's own look into the arguments is no use of it, so no key of it is this family's effect.
 */
export function labelVia(source) {
  return memoOf(source).label;
}

/** Tests an error against the port module's class (package C21): `instanceof` asks the port's Symbol.hasInstance. */
export function classify(error) {
  return error instanceof HostError ? `host:${error.status}` : 'other';
}

async function readOne(source, id) {
  const value = await source.read(id);
  source.seen(value);
}

/**
 * Starts one read (package C21, as the session tree changes store's refresh awaits its fetch): when the test starts
 * several in a row and their answers settle in one turn, each read's continuation after `await readOne` runs after
 * every answer arrived, while what `readOne` did after its own await ran between them, so where those effects land
 * follows microtask order.
 */
export function startRead(source, id) {
  void (async () => { await readOne(source, id); source.done(id); })();
  return id;
}

/** What the body read of the globals while it loaded (package C22): the recording's load reads, never this run's. */
export function loadedGlobals() {
  return { windowAtLoad, homeAtLoad };
}

/** Reads `process` in a step (package C22): no input the recorder takes, so the case is flagged process-read. */
export function homeNow() {
  return process.env.HOME ?? null;
}

/** Saves through the caller's saver, not awaiting its answer (package C22, as the directory store writes its settings). */
export function saveVia(saver, value) {
  void saver.save(value);
  return value;
}

/** An async function with no await that saves the same way (package C22, as the directory store's goHome with a known home). */
export async function finishVia(saver, value) {
  void saver.save(value);
  return value;
}

/** What the module it imports read of the client port while it loaded (package C23): the real client's answer. */
export function peerNow() {
  return peerAtLoad;
}

/** Sums the counts of the stores a port answers in a Map (package C23): each entry's getState is a port call. */
export function totalOf() {
  let total = 0;
  for (const store of childStores().children.values()) total += store.getState().count;
  return total;
}

/**
 * Sums the counts of the stores the caller's refs hold in a Map (package C30), as session actions read the child store
 * manager handed to setActionRefs: the injected item lists `collections`, so each entry is a port object and its
 * getState a port call.
 */
export function storesVia(refs) {
  let total = 0;
  for (const [directory, store] of refs.children) total += directory.length * store.getState().count;
  return total;
}

/** Replies through the scoped client a port answers (package C30): the answer is wrapped, so its reply is a port call. */
export function replyVia(directory, id) {
  return scopedClient(directory).question.reply(id);
}

/**
 * Calls a function the test seeded into the toy store's state over its own action (package C31), as session actions
 * call the cancelTask a test seeds into the managed orchestration store: the toy store answers it as its port
 * `seeded.persist`, and a later case that starts from that state keeps the port, not the store's action.
 */
export function persistVia(value) {
  return counterStore.getState().persist(value);
}

/**
 * An export toy loaded lists under `inline` (package C31): never a step. The test calls it, so it runs as a pass-through
 * call of toy loaded, as code no family maps does: its clock read flags nothing, where family code running with no chain
 * would flag the whole case, and the family's case keeps its own step.
 */
export function clockInline() {
  return Date.now() > 0;
}

/**
 * Imports the host module when called and reads a flag through it once the import settled (package C32), as session
 * actions import the toast module when a stop fails: the import is a port call of `import:./toy-loaded-host.mjs`, its
 * settlement an input of its own, and the namespace a port object whose `readFlag` read answers the host's port.
 */
export function notifyVia(key) {
  void import('./toy-loaded-host.mjs').then(({ readFlag: read }) => { storage.setItem('notified', read(key)); });
  return key;
}

// The gate gateVia derives and hands out again (package C32); null when none is pending.
let gate = null;
/**
 * Hands out the gate the first call derived from the caller's read while it is pending (package C32), as the managed
 * orchestration store hands a second acknowledgement the first one's promise: each call's returned promise settles
 * by the first call's reaction, in the step of the answer that settles it, whichever call handed it out.
 */
export function gateVia(source) {
  if (gate === null) gate = source.read('gate').then((value) => { gate = null; return `gate:${value}`; });
  return gate;
}

/** Waits for the caller's stop (package C32): the test releases its answer later, while an import's answer is pending. */
export async function holdVia(api) {
  const value = await api.stop();
  storage.setItem('held', value);
  return value;
}

/**
 * Waits through the caller's api once a microtask passed (package C32), as the managed orchestration store's second
 * acknowledgement: called twice in a row, the first call's chain makes its port call after the second arrived, so the
 * call lands in the second call's step, and the listener the api calls back while it runs is an input nested in it.
 */
export async function waitVia(api, id) {
  await null;
  return api.wait(id, { onWaiting: () => { storage.setItem(`waiting:${id}`, id); } });
}

/** Sets the toy store's count from a step (package C34), as the projects store sets the session UI store's state: a crossing. */
export function resetCountVia(count) {
  counterStore.setState({ count });
  return counterStore.getState().count;
}

/** Waits for the check a port answers, then calls it (package C34), as the shell send calls assertCurrent. */
export async function checkVia(token) {
  const check = await awaitCheck(token);
  return check() ? `current:${token}` : `stale:${token}`;
}
