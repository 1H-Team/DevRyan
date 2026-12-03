// Harness-owned host of the replayer's store toy (client conformance harness,
// package C0e): a module no family maps that writes or reads the toy store. A
// test whose call of it changes the store's state or its module state outside
// the family's steps is flagged `state-moved` (unrecordable: the replay could
// not know); one that only reads is not. A test whose call writes a box the
// family handed out is flagged `handed-out-touched`. One whose call starts a
// promise job of the family's that writes the store after the call returned
// flags the toy store (`outside-chain`, `state-moved`), not the whole case
// (package C19).
import { addSoon, boxOf, counterStore } from './toy-store.mjs';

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
