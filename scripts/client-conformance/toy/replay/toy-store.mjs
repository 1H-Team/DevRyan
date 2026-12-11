// Harness-owned toy store and timer family of the replayer's self-test (client
// conformance harness, package C0e): a stateful family the replayer must
// reproduce exactly. A store with the zustand interface (getState, setState
// with a partial, an updater or a replacement, subscribe with (state, previous)
// and an unsubscribe), whose actions replace what they change and leave the
// rest alone, a module Map and counter beside it, a module port, and timers: a
// timeout, a timeout whose callback sets another, an interval its own callback
// clears, a clear by the caller, and a clock read. It also hands out stores of
// its own (boxes, kept in a module Map), and waits on a loader the caller hands
// in (a promise answer that may settle after the test ended). Package C16a
// adds a vanilla store held in a module binding, which a test getter hands out.
// Package C16c adds an owner the caller registers and later clears by identity,
// as session-materializer holds the provider's SessionHistory. Package C18
// adds a debounce timer whose handle a `let` binding holds across cases, as
// the session folders store holds its write timers. Package C19 adds an export
// whose promise job writes the store after the call that started it returned.
// Package C26 adds a namespace of selectors (an object export whose function
// members are entries) and a tally store it hands out whose state holds an
// action, given back to a selector between the action's calls.
// Package C27 adds a selector that filters, for a test that counts the Array.prototype.filter calls.
// Package C31 adds an executor another family hands in while it loads, which a step of this family calls, as session
// actions hand the abort guard their abort call.
// Package C33 adds settle timers kept in a module Map, whose handles a test's own setTimeout answers.
// Package C34 adds a timer whose callback calls the module port, set by a call a module no family maps makes.
// Product code never imports it.
import { log } from '../toy-log.mjs';

function createStore(initializer) {
  let state;
  const listeners = new Set();
  const getState = () => state;
  const setState = (partial, replace) => {
    const next = typeof partial === 'function' ? partial(state) : partial;
    if (Object.is(next, state)) return;
    const previous = state;
    state = replace ? next : { ...state, ...next };
    for (const listener of listeners) listener(state, previous);
  };
  const subscribe = (listener) => {
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  };
  const api = { getState, setState, subscribe };
  state = initializer(setState, getState, api);
  return api;
}

const remembered = new Map();
const boxes = new Map();
let ticks = 0;
// The owner the caller registered (package C16c): an injected port object, compared by identity when cleared.
let registered = null;
// A vanilla store held in a module binding, as message-pagination-store holds its pagination (package C16a): its state is
// the family's (`moduleState.stores`), and a test getter hands the store itself out.
const shelf = createStore(() => ({ items: [] }));

export const counterStore = createStore((set, get) => ({
  count: 0,
  items: [],
  tags: new Set(),
  add: (item) => set((state) => ({ items: [...state.items, item], count: state.count + 1 })),
  tag: (name) => set((state) => { const tags = new Set(state.tags); tags.add(name); return { tags }; }),
  keep: () => set(get()),
  remember: (key, value) => { remembered.set(key, value); },
  recall: (key) => remembered.get(key) ?? null,
  persist: () => log('persist', String(get().count)),
}));

export function later(ms, label) {
  return setTimeout(() => { log('later', label); }, ms);
}

/** A timer that writes the module state when it fires (the C0e fix round's pending timer: it fires after its test ended). */
export function rememberLater(ms, key) {
  return setTimeout(() => {
    remembered.set(key, 'fired');
    log('remembered', key);
  }, ms);
}

/** A timer whose callback logs once before it returns and once in the job it started. */
export function laterThen(ms, label) {
  return setTimeout(async () => {
    log('before', label);
    await null;
    log('after', label);
  }, ms);
}

export function chain(label) {
  setTimeout(() => {
    log('first', label);
    setTimeout(() => { log('second', label); }, 5);
  }, 1);
}

export function tickTwice(label) {
  const id = setInterval(() => {
    ticks += 1;
    log('tick', `${label}:${ticks}`);
    if (ticks % 2 === 0) clearInterval(id);
  }, 2);
  return 'ticking';
}

export function cancel(handle) {
  clearTimeout(handle);
  return 'cancelled';
}

// A debounce timer's handle held in a `let` binding (package C18): a later case clears the handle an earlier case set, a
// value of the module state that a case replayed alone is seeded with.
let debounceTimer;

/** Clears the pending debounce timer, whichever case set it, and sets a new one. */
export function debounce(label) {
  clearTimeout(debounceTimer);
  debounceTimer = setTimeout(() => { log('debounced', label); }, 1000);
  return label;
}

/** Clears the pending debounce timer and forgets its handle. */
export function flush() {
  clearTimeout(debounceTimer);
  debounceTimer = undefined;
}

// Settle timers kept in a module Map by key (package C33), as the session UI store keeps its completion timers: a test
// that answers setTimeout with its own numbers sees those numbers in the module state, which a replay hands back.
const settleTimers = new Map();

/** Sets a settle timer for `key`, replacing a pending one, and keeps its handle. */
export function settleLater(key) {
  const pending = settleTimers.get(key);
  if (pending) clearTimeout(pending);
  settleTimers.set(key, setTimeout(() => { settleTimers.delete(key); log('settled', key); }, 250));
  return key;
}

/** Clears the settle timer of `key`, if one is pending. */
export function cancelSettle(key) {
  const pending = settleTimers.get(key);
  if (pending) clearTimeout(pending);
  settleTimers.delete(key);
}

/**
 * Logs `item` from a 1 ms timer (package C34), as the session UI store's completion timer calls a sync refs port: set
 * inside a call a module no family maps makes (the host), the timer fires as part of that pass-through call.
 */
export function addLater(item) {
  setTimeout(() => { log('added-later', item); }, 1);
}

export function stamp(label) {
  return `${label}@${Date.now()}`;
}

/** A store of its own the family hands out, kept by name. */
export function makeBox(name) {
  const box = createStore(() => ({ items: [] }));
  boxes.set(name, box);
  return box;
}

/** The box kept under `name` (a read), or null. */
export function boxOf(name) {
  return boxes.get(name) ?? null;
}

/** Waits on what the caller's loader answers, then adds it to the store. */
export async function loadInto(load) {
  const value = await load();
  counterStore.getState().add(value);
  return value;
}

/**
 * Waits on what the caller's source answers (package CH1): the source is an object the caller hands in that holds a
 * weak collection of its own (as the child store manager holds the history budget's size memo), injected as a port.
 */
export async function loadVia(source) {
  const value = await source.load();
  counterStore.getState().add(value);
  return value;
}

/** Hands back the weak collection an argument holds, untouched (package CH1): its type and identity are what a replay compares. */
export function memoOf(holder) {
  return { memo: holder.memo, again: holder.memo, label: holder.label };
}

/** The box kept under `name` as a hook (package CH1): a function with the store's members, as zustand's create makes. */
export function boxHook(name) {
  const box = boxes.get(name);
  const hook = () => box.getState().items;
  hook.getState = box.getState;
  hook.setState = box.setState;
  hook.subscribe = box.subscribe;
  return hook;
}

/** Puts an item on the shelf, the vanilla store in a module binding (package C16a); answers how many it holds. */
export function shelve(item) {
  shelf.setState((state) => ({ items: [...state.items, item] }));
  return shelf.getState().items.length;
}

/** Hands the shelf store itself out, the same object in every case, as a test getter of a module's store does. */
export function shelfForTest() {
  return shelf;
}

/** Registers the caller's owner (package C16c), as setSessionMaterializer does. */
export function register(owner) {
  registered = owner;
}

/** Clears the registration only when `owner` is the registered object itself, as clearSessionMaterializer does. */
export function unregister(owner) {
  if (registered === owner) registered = null;
}

/** Hands a name to the registered owner, if any (a port call of the owner). */
export function nudge(name) {
  registered?.nudge(name);
}

/** Hands the caller's source back in a plain holder (package C16c): the holder holds the port object the module got. */
export function holderOf(source) {
  return { source };
}

/**
 * Adds an item in a promise job (package C19), as the objective verification store's refresh writes the store from
 * the job it started: called through the host (a call no family maps, passed through), the job runs after that call
 * returned, with no step open. It reads the clock there first, as the store's job makes a platform timer
 * (`AbortSignal.timeout`): an effect with no step open while the family's code is on the stack.
 */
export function addSoon(item) {
  return Promise.resolve().then(() => {
    if (Date.now() < 0) return;
    counterStore.setState((state) => ({ items: [...state.items, item], count: state.count + 1 }));
  });
}

/** A store of its own with an action in its state (package C26), handed out as `createManagedOrchestrationStore` does. */
export function makeTally() {
  return createStore((set) => ({ items: [], add: (item) => set((state) => ({ items: [...state.items, item] })) }));
}

/** Selectors over a tally's state (package C26): a namespace whose function members are entries; `none` is data. */
export const tallySelectors = {
  none: Object.freeze([]),
  size: () => (state) => state.items.length,
  itemsOr: (fallback) => (state) => (state.items.length ? state.items : fallback),
  // A selector that calls the family's port: a namespace left unwrapped runs it as test code, outside any chain.
  logged: (label) => (state) => log('selected', `${label}:${state.items.length}`),
  // A selector that filters (package C27): the only Array.prototype.filter call of its case, which the test counts.
  matching: (prefix) => (state) => state.items.filter((item) => item.startsWith(prefix)),
};

// The executor another family handed in while it loaded (package C31): null until then.
let executor = null;

/** Keeps the executor the caller hands in (package C31), as the abort guard keeps the one session actions hand it. */
export function setExecutor(run) {
  executor = run;
}

/** Runs the executor handed in (package C31): a call of another family's load-time closure, that family's callback input. */
export function runExecutor(value) {
  return executor === null ? null : executor(value);
}
