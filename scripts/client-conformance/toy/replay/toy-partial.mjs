// Harness-owned toy of a partial family (client conformance harness, package
// C27): the replayer's toy port map maps one export of this module (an entry),
// as sync-context is mapped by its selectors alone. Its other exports are code
// no family maps: one calls a module port of other families (the toy logger),
// one sets a timer whose callback calls it. Neither is the family's code, so
// neither flags the case.
// Product code never imports it.
import { log } from '../toy-log.mjs';

/** The family's entry: the first letter of each name. */
export function initials(names) {
  return names.map((name) => name[0]).join('');
}

/**
 * Code no family maps: a call of a module port (toy-store's and toy-relay's), kept out of tail position (Bun folds `const x = f(); return x;`
 * into a tail call, whose dropped frame would make the call look like the test's own).
 */
export function note(label) {
  return String(log('note', label));
}

/** Code no family maps: a timer whose callback calls that module port. */
export function noteSoon(label, done) {
  setTimeout(() => { done(log('soon', label)); }, 1);
}
