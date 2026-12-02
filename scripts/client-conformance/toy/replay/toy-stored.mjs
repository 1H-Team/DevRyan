// Harness-owned toy family of the replayer's persisted store (client
// conformance harness, package C17): a store with the zustand interface whose
// setState, as zustand's persist middleware wraps it, writes the state back to
// a storage the module took while it loaded, after every set, the test's own
// setState included. A replay that seeds the state (a case alone) calls that
// setState too: its write is the harness's, no effect of the case. It imports
// a module that takes a storage while it loads (toy-shell.mjs), which the test
// file loads first: that call is no load call of this family, whose load window
// is its own body. Product code never imports it.
import { openStore } from './toy-loaded-host.mjs';
import './toy-shell.mjs';

const storage = openStore('toy-persisted');

function createPersisted(initializer) {
  let state;
  const listeners = new Set();
  const getState = () => state;
  const write = () => storage.setItem('notes', JSON.stringify({ notes: state.notes, version: 1 }));
  const setState = (partial, replace) => {
    const next = typeof partial === 'function' ? partial(state) : partial;
    if (!Object.is(next, state)) {
      const previous = state;
      state = replace ? next : { ...state, ...next };
      for (const listener of listeners) listener(state, previous);
    }
    return write();
  };
  const subscribe = (listener) => {
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  };
  const api = { getState, setState, subscribe };
  state = initializer(setState, getState, api);
  return api;
}

export const notesStore = createPersisted((set) => ({
  notes: [],
  add: (note) => set((state) => ({ notes: [...state.notes, note] })),
  clear: () => set((state) => (state.notes.length ? { notes: [] } : state)),
}));
