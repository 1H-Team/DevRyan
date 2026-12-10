import { expect, test } from 'bun:test';
import { changedPartMessages, getPartChangeHints, partsMayHaveChanged, hintPartChange, invalidatePartChangeHints } from './part-change-hints';
import type { State } from './types';

test('part receipts hold predecessor maps weakly and overflow/invalidation fail back to scans', () => {
  const original = globalThis.WeakRef;
  let weakBases = 0;
  class ObservedWeakRef<T extends WeakKey> extends original<T> {
    constructor(value: T) { super(value); weakBases++; }
  }
  globalThis.WeakRef = ObservedWeakRef;
  try {
    const previous: State['part'] = {}, next: State['part'] = {};
    hintPartChange(next, previous, 'first');
    hintPartChange(next, next, 'second');
    expect(weakBases).toBe(1);
    expect([...getPartChangeHints(next, previous) ?? []]).toEqual(['first', 'second']);
    expect(getPartChangeHints(next, {})).toBeUndefined();
    invalidatePartChangeHints(next);
    expect(getPartChangeHints(next, previous)).toBeUndefined();
    const bounded: State['part'] = {};
    hintPartChange(bounded, previous, 'zero');
    for (let index = 0; index < 513; index++) hintPartChange(bounded, bounded, String(index));
    expect(getPartChangeHints(bounded, previous)).toBeUndefined();
  } finally { globalThis.WeakRef = original; }
});

test('changed part messages: hinted IDs whose arrays changed, otherwise a scan of the asked IDs or of both maps', () => {
  const kept: State['part'][string] = [], old: State['part'][string] = [];
  const previous: State['part'] = { kept, changed: old, removed: old };
  expect(changedPartMessages({ part: previous }, { part: previous }).size).toBe(0);
  expect(partsMayHaveChanged({ part: previous }, { part: previous })).toBe(false);
  const hinted: State['part'] = { ...previous, changed: [] };
  hintPartChange(hinted, previous, 'changed');
  hintPartChange(hinted, hinted, 'kept');
  const answer = changedPartMessages({ part: hinted }, { part: previous });
  expect([...answer]).toEqual(['changed']);
  expect(changedPartMessages({ part: hinted }, { part: previous }, ['kept'])).toBe(answer);
  const scanned: State['part'] = { kept, changed: [], added: [] };
  expect(partsMayHaveChanged({ part: scanned }, { part: previous })).toBe(true);
  expect([...changedPartMessages({ part: scanned }, { part: previous })].sort()).toEqual(['added', 'changed', 'removed']);
  expect([...changedPartMessages({ part: scanned }, { part: previous }, ['kept', 'removed'])]).toEqual(['removed']);
  expect(changedPartMessages({ part: { ...previous } }, { part: previous }).size).toBe(0);
});
