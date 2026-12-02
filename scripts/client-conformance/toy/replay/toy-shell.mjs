// Harness-owned toy module of the replayer's persisted store (client
// conformance harness, package C17): a module that takes a storage of its own
// while it loads, imported by the toy persisted store and, before it, by the
// store's test file, as the product's settings shell is loaded by many modules.
// Its load-time call is no load call of the store: the store's load window is
// its own body. Product code never imports it.
import { openStore } from './toy-loaded-host.mjs';

export const shellStorage = openStore('shell');
