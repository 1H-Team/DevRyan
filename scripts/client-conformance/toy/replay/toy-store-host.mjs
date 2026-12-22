// Harness-owned host of the replayer's store toy (client conformance harness,
// package C0e): a module no family maps that writes or reads the toy store. A
// test whose call of it changes the store's state or its module state outside
// the family's steps is flagged `state-moved` (unrecordable: the replay could
// not know); one that only reads is not. A test whose call writes a box the
// family handed out is flagged `handed-out-touched`. One whose call starts a
// promise job of the family's that writes the store after the call returned
// flags the toy store (`outside-chain`, `state-moved`), not the whole case
// (package C19). A timer its call sets fires as part of that call, a pass-through call of the toy store, whose port
// call flags no case (package C34).
import { keptNotesStore } from './toy-loaded-host.mjs';
import { addLater, addSoon, boxOf, counterStore } from './toy-store.mjs';

export function addFromHost(item) {
  counterStore.getState().add(item);
}

/** Module state changed with no notification (the store's `remember` writes a module Map). */
export function rememberFromHost(key, value) {
  counterStore.getState().remember(key, value);
}

/** A read only: the state is what it was. */
export function recallFromHost(key) {
  return counterStore.getState().recall(key);
}

/** Writes the box kept under `name` through the family's own reference to it, never through what the test was handed. */
export function fillBox(name, item) {
  const box = boxOf(name);
  box.setState((state) => ({ items: [...state.items, item] }));
}

/** Starts the toy store's job that adds an item (package C19): the job writes the store after this call returned. */
let soonCalls = 0;
export function addSoonFromHost(item) {
  // Not a tail call (the count after it): JavaScriptCore's proper tail calls would drop this frame, and the test would
  // be the caller.
  const started = addSoon(item);
  soonCalls += 1;
  return started.then(() => soonCalls);
}

/** Sets the toy store's 1 ms timer that calls its port (package C34): the timer fires after this call returned. */
export function addLaterFromHost(item) {
  addLater(item);
  return item;
}

/**
 * Adds a note through the store the toy persisted family handed a port while it loaded (package C34), as sync-context
 * retires a session through the session UI store's ref: a pass-through call of that family, moving its state.
 */
export function addNoteViaRef(note) {
  keptNotesStore().getState().addChecked(note);
}
