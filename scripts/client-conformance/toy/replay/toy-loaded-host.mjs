// Harness-owned port module of the replayer's load-call toy (client conformance
// harness, package CH1): a flag and a storage the toy family takes while its
// module loads. Product code never imports it.
const flags = { fast: true };

export function readFlag(name) {
  return flags[name] === true;
}

// What a test stored for a storage before a module opens it (package C23): the persisted toy hydrates from it.
const stored = new Map();

/** Stores `value` under `key` for the next storage opened by `name` (package C23); no port of any toy family. */
export function storeBeforeOpen(name, key, value) {
  if (!stored.has(name)) stored.set(name, new Map());
  stored.get(name).set(key, String(value));
}

/** A storage with behaviour (a port object when a port answers it): what it holds lives here, not in the family. */
export function openStore(name) {
  const items = new Map(stored.get(name) ?? []);
  return {
    name,
    getItem(key) { return items.has(key) ? items.get(key) : null; },
    setItem(key, value) { items.set(key, String(value)); },
  };
}

/** A client object with two members (package C16c): the toy family's port lists only `open` (`members`). */
export const client = {
  open(name) { return `open:${name}`; },
  other() { return 'other'; },
};

/**
 * A listener registry (package C21): the toy family subscribes one while its module loads, as the session tree changes
 * store subscribes to the git refresh hints; `signal` calls it back from outside any engine chain.
 */
const listeners = new Set();
export function onSignal(listener) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}
export function signal(value) {
  for (const listener of listeners) listener(value);
}

/** An error class of the port module (package C21): the toy family tests a value with `instanceof` against it. */
export class HostError extends Error {
  constructor(message, status) {
    super(message);
    this.name = 'HostError';
    this.status = status;
  }
}

/** A HostError made inside the port module (no use of the family's port by the test). */
export function hostFailure(status) {
  return new HostError('restart', status);
}

/**
 * Stores by directory (package C23), as the sync refs answer the child stores: a Map whose entries are objects with a
 * getState. The toy family's port lists it with `collections`, so each entry is a port object and getState a port call.
 */
export function childStores() {
  return { children: new Map([['/a', { getState: () => ({ count: 1 }) }], ['/b', { getState: () => ({ count: 2 }) }]]) };
}

/**
 * A scoped client (package C30), as the API client answers a directory's SDK: its answer holds the reply methods one
 * level down. The toy family's port lists it with `wrapAnswers`, so the answer is a port object and each reply a port
 * call, on the real port and on a mocked one alike.
 */
export function scopedClient(directory) {
  return { question: { reply: (id) => `${directory}:${id}` } };
}

/**
 * Keeps the store the toy persisted family hands it while its module loads (package C34), as the session UI store hands
 * the sync refs its store; a module no family maps reads it back (toy-store-host's addNoteViaRef).
 */
let keptNotes = null;
export function keepNotes(store) {
  keptNotes = store;
}
export function keptNotesStore() {
  return keptNotes;
}

/**
 * A wait that answers a bare function (package C34), as the API client's awaitInputSubscription answers the check the
 * shell send calls as assertCurrent: whether `token` is still the current one, asked when the family calls it.
 */
const currentToken = 'a';
export async function awaitCheck(token) {
  return () => token === currentToken;
}
