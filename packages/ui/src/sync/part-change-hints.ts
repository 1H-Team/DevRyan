import type { State } from './types';

// Optimization receipts bind both immutable map identities. They never replace
// reducer state or authorize a merge. Unhinted hydration/pruning always scans.
const hints = new WeakMap<State['part'], { base: WeakRef<State['part']>; messageIDs: Set<string> }>();
const MAX_HINTED_MESSAGES = 512;
export function hintPartChange(next: State['part'], previous: State['part'], messageID: string): void {
  if (!messageID) return;
  const existing = hints.get(next);
  const hint = next === previous ? existing : { base: new WeakRef(previous), messageIDs: new Set<string>() };
  if (!hint) return;
  hint.messageIDs.add(messageID);
  if (hint.messageIDs.size > MAX_HINTED_MESSAGES) { hints.delete(next); return; }
  hints.set(next, hint);
}
export function getPartChangeHints(next: State['part'], previous: State['part']): ReadonlySet<string> | undefined {
  const hint = hints.get(next);
  return hint?.base.deref() === previous ? hint.messageIDs : undefined;
}

export function invalidatePartChangeHints(parts: State['part']): void { hints.delete(parts); }

type PartChanges = { base: WeakRef<State['part']>; messageIDs: ReadonlySet<string> };
const NO_CHANGES: ReadonlySet<string> = new Set();
// One answer per committed pair, shared by every subscriber of the commit.
const answered = new WeakMap<State['part'], PartChanges>();

/**
 * The message IDs whose part arrays differ between two committed directory
 * states: the only way a consumer learns which parts changed. Consumers never
 * compare part maps or a previous state's part records themselves (the store
 * shell keeps one part table and hands over changed keys instead; design 37
 * §3.2, §3.3; `part-identity-readers.test.ts` enforces it). Today the answer is
 * the hinted IDs whose arrays changed, or a scan of both maps when no hint binds
 * the pair.
 */
export function changedPartMessages(next: Pick<State, 'part'>, previous: Pick<State, 'part'>): ReadonlySet<string> {
  const after = next.part, before = previous.part;
  if (after === before) return NO_CHANGES;
  const known = answered.get(after);
  if (known && known.base.deref() === before) return known.messageIDs;
  const changed = new Set<string>();
  const hinted = getPartChangeHints(after, before);
  if (hinted) {
    for (const messageID of hinted) if (after[messageID] !== before[messageID]) changed.add(messageID);
  } else {
    for (const messageID of Object.keys(after)) if (after[messageID] !== before[messageID]) changed.add(messageID);
    for (const messageID of Object.keys(before)) if (!Object.prototype.hasOwnProperty.call(after, messageID)) changed.add(messageID);
  }
  const messageIDs = changed.size ? changed : NO_CHANGES;
  answered.set(after, { base: new WeakRef(before), messageIDs });
  return messageIDs;
}
