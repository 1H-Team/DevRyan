// Harness-owned toy family of the replayer's persisted store (client
// conformance harness, package C17): a store with the zustand interface whose
// setState, as zustand's persist middleware wraps it, writes the state back to
// a storage the module took while it loaded, after every set, the test's own
// setState included. A replay that seeds the state (a case alone) calls that
// setState too: its write is the harness's, no effect of the case. It imports
// a module that takes a storage while it loads (toy-shell.mjs), which the test
// file loads first: that call is no load call of this family, whose load window
// is its own body. Package C23: it hydrates while it loads as zustand's persist
// does, from the stored copy its storage holds (the test stores one before the
// module loads): a callback before the read, the read, a merge of the copy into
// the state it made, and the callback's own callback after, which writes to
// the storage: each read and write a load call. Package C34: it hands its store
// to a port while it loads (keepNotes), as the session UI store hands the sync
// refs its store; a module no family maps calls its action through that ref.
// Product code never imports it.
import { keepNotes, openStore, readFlag } from './toy-loaded-host.mjs';
import './toy-shell.mjs';

const storage = openStore('toy-persisted');

function createPersisted(initializer, { merge, onRehydrate }) {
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
  const after = onRehydrate(state);
  const text = storage.getItem('notes');
  if (text) state = merge(JSON.parse(text), state);
  after(state);
  return api;
}

export const notesStore = createPersisted((set) => ({
  notes: [],
  add: (note) => set((state) => ({ notes: [...state.notes, note] })),
  clear: () => set((state) => (state.notes.length ? { notes: [] } : state)),
  // Adds a note unless the flag says not to (package C34): a module port call, as the session UI store's retire reads storage.
  addChecked: (note) => (readFlag('frozen') ? undefined : set((state) => ({ notes: [...state.notes, note] }))),
}), {
  // The stored notes, trimmed, the empty ones dropped.
  merge: (persisted, current) => ({ ...current, notes: (persisted.notes ?? []).map((note) => note.trim()).filter(Boolean) }),
  onRehydrate: () => (state) => { storage.setItem('hydrated', String(state.notes.length)); },
});

keepNotes(notesStore);
