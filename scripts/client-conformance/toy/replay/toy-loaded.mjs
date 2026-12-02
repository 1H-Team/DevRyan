// Harness-owned toy family of the replayer's load calls (client conformance
// harness, package CH1): a module that calls its ports while it loads, as the
// session message loader reads the feature flag store and the notification
// store takes its storage. What it took then (a flag, a store's state, a
// storage it later writes) shapes every later step, so a replay must open the
// family with the recording's answers. Product code never imports it.
import { openStore, readFlag } from './toy-loaded-host.mjs';
import { counterStore } from './toy-store.mjs';

const fastAtLoad = readFlag('fast');
const countAtLoad = counterStore.getState().count;
const storage = openStore('toy-loaded');
const seenAtLoad = storage.getItem('seen');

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
