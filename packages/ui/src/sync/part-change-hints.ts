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

const NO_CHANGES: ReadonlySet<string> = new Set();
// One hinted answer per committed pair, shared by every subscriber of the commit.
const answered = new WeakMap<State['part'], { base: WeakRef<State['part']>; messageIDs: ReadonlySet<string> }>();

/**
 * Part changes between two committed directory states, the only way a consumer
 * learns of them. Consumers never compare part maps or a previous state's part
 * records themselves: the store shell keeps one part table whose members change
 * in place and hands over the changed message keys instead (design 37 §3.2,
 * §3.3; `part-identity-readers.test.ts` enforces it).
 *
 * `changedPartMessages` answers message IDs whose part arrays changed: with a
 * hint binding the pair, the hinted IDs whose arrays differ; without one, the
 * IDs of `among` whose arrays differ (every ID of either map when `among` is not
 * given). A caller that asks about `among` intersects the answer with it.
 */
export function changedPartMessages(next: Pick<State, 'part'>, previous: Pick<State, 'part'>, among?: Iterable<string>): ReadonlySet<string> {
  const after = next.part, before = previous.part;
  if (after === before) return NO_CHANGES;
  const known = answered.get(after);
  if (known && known.base.deref() === before) return known.messageIDs;
  const hinted = getPartChangeHints(after, before);
  const changed = new Set<string>();
  if (hinted) {
    for (const messageID of hinted) if (after[messageID] !== before[messageID]) changed.add(messageID);
    const messageIDs = changed.size ? changed : NO_CHANGES;
    answered.set(after, { base: new WeakRef(before), messageIDs });
    return messageIDs;
  }
  if (among) {
    for (const messageID of among) if (after[messageID] !== before[messageID]) changed.add(messageID);
    return changed.size ? changed : NO_CHANGES;
  }
  for (const messageID of Object.keys(after)) if (after[messageID] !== before[messageID]) changed.add(messageID);
  for (const messageID of Object.keys(before)) if (!Object.prototype.hasOwnProperty.call(after, messageID)) changed.add(messageID);
  return changed.size ? changed : NO_CHANGES;
}

/**
 * Whether a commit may have changed any part: today, a new part map (which a
 * commit makes only when it writes parts, or copies the map for an event that
 * may); in the store shell, a non-empty set of changed keys. A cheap gate for
 * work that re-reads the state anyway.
 */
export function partsMayHaveChanged(next: Pick<State, 'part'>, previous: Pick<State, 'part'>): boolean {
  return next.part !== previous.part;
}
