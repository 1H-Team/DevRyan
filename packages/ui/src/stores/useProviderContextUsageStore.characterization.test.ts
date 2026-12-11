import { describe, expect, test } from 'bun:test';
import { registerRuntimeAPIs } from '@/contexts/runtimeAPIRegistry';
import type { ProviderContextUsageSnapshot, RuntimeAPIs } from '@/lib/api/types';
import {
  clearAllProviderContextUsageForSession,
  getProviderContextUsageStoreKey,
  invalidateProviderContextUsageForCompaction,
  refreshProviderContextUsage,
  useProviderContextUsageStore,
} from './useProviderContextUsageStore';

// Characterization (C20): the provider context usage store's keys, its entry states, the in-flight coalescing, the
// 100-entry bound, compaction invalidation and the per-session clear, as they are today. Each test resets the store
// and the registered runtime APIs in its own body; no hooks, and every answer settles by itself (no promise the test
// settles by hand).

type Options = { directory?: string; refreshSession?: boolean };
type Usage = (sessionID: string, options?: Options) => Promise<ProviderContextUsageSnapshot>;

const reset = (getSessionUsage?: Usage) => {
  useProviderContextUsageStore.setState({ entries: new Map(), compactionRevisions: new Map() });
  registerRuntimeAPIs(getSessionUsage ? ({ contextUsage: { getSessionUsage } } as unknown as RuntimeAPIs) : null);
};

const snapshot = (overrides: Partial<ProviderContextUsageSnapshot> = {}): ProviderContextUsageSnapshot => ({
  sessionID: 'ses_1',
  status: 'available',
  source: 'meridian',
  inputTokens: 10,
  cacheReadTokens: 20,
  cacheWriteTokens: 30,
  activeInputTokens: 60,
  lastOutputTokens: 5,
  fetchedAt: 100,
  ...overrides,
});

const settle = () => new Promise<void>((resolve) => { setTimeout(resolve, 0); });

const entry = (sessionID = 'ses_1', directory: string | null = '/repo') =>
  useProviderContextUsageStore.getState().entries.get(getProviderContextUsageStoreKey(sessionID, directory));

describe('provider context usage store characterization (C20)', () => {
  test('a key is the JSON of the normalized directory and the trimmed session id', () => {
    expect(getProviderContextUsageStoreKey(' ses_1 ', ' C:\\repo\\sub\\ ')).toBe('["C:/repo/sub","ses_1"]');
    expect(getProviderContextUsageStoreKey('ses_1', '/repo///')).toBe('["/repo","ses_1"]');
    expect(getProviderContextUsageStoreKey('ses_1', '/')).toBe('["/","ses_1"]');
    expect(getProviderContextUsageStoreKey('ses_1', '//')).toBe('["","ses_1"]');
    expect(getProviderContextUsageStoreKey('ses_1', null)).toBe('["","ses_1"]');
    expect(getProviderContextUsageStoreKey('ses_1')).toBe('["","ses_1"]');
  });

  // The loading state before it is the recording's first notification; a listener of the test's own would be an
  // input nested in the port call, which the Rust runner does not deliver.
  test('without the runtime API the entry is unavailable', async () => {
    reset();
    await refreshProviderContextUsage({ sessionID: 'ses_1', directory: '/repo', requestKey: 'message:1' });
    expect(entry()).toEqual({ requestKey: 'message:1', status: 'unavailable', snapshot: null });
  });

  test('a blank session id does nothing', async () => {
    reset();
    await refreshProviderContextUsage({ sessionID: '   ', directory: '/repo', requestKey: 'message:1' });
    expect(useProviderContextUsageStore.getState().entries.size).toBe(0);
  });

  test('an available snapshot is stored; the request carries the directory and the session refresh only when set', async () => {
    const seen: Array<[string, Options | undefined]> = [];
    reset(async (sessionID, options) => {
      seen.push([sessionID, options]);
      return snapshot();
    });
    await refreshProviderContextUsage({ sessionID: 'ses_1', directory: '/repo', requestKey: 'message:1' });
    expect(entry()).toEqual({ requestKey: 'message:1', status: 'available', snapshot: snapshot() });
    await refreshProviderContextUsage({ sessionID: 'ses_1', directory: '', requestKey: 'message:2', refreshSession: true });
    expect(seen).toEqual([['ses_1', { directory: '/repo' }], ['ses_1', { refreshSession: true }]]);
    expect(entry('ses_1', '')?.status).toBe('available');
  });

  test('an unavailable snapshot is stored without its data, and a failed request is unavailable', async () => {
    reset(async () => snapshot({ status: 'unavailable' }));
    await refreshProviderContextUsage({ sessionID: 'ses_1', directory: '/repo', requestKey: 'message:1' });
    expect(entry()).toEqual({ requestKey: 'message:1', status: 'unavailable', snapshot: null });

    reset(async () => {
      throw new Error('offline');
    });
    await refreshProviderContextUsage({ sessionID: 'ses_1', directory: '/repo', requestKey: 'message:1' });
    expect(entry()).toEqual({ requestKey: 'message:1', status: 'unavailable', snapshot: null });
  });

  test('a settled entry of the same request key is not requested again; another key is', async () => {
    let calls = 0;
    reset(async () => {
      calls += 1;
      return snapshot({ activeInputTokens: calls });
    });
    await refreshProviderContextUsage({ sessionID: 'ses_1', directory: '/repo', requestKey: 'message:1' });
    await refreshProviderContextUsage({ sessionID: 'ses_1', directory: '/repo', requestKey: 'message:1' });
    expect(calls).toBe(1);
    await refreshProviderContextUsage({ sessionID: 'ses_1', directory: '/repo', requestKey: 'message:2' });
    expect(calls).toBe(2);
    expect(entry()?.snapshot?.activeInputTokens).toBe(2);
  });

  test('the entries are bounded to 100, the oldest dropped; a written key moves to the end', async () => {
    reset();
    const seeded = new Map(Array.from({ length: 100 }, (_, index) => [
      getProviderContextUsageStoreKey(`ses_${index}`, '/repo'),
      { requestKey: 'old', status: 'unavailable' as const, snapshot: null },
    ]));
    useProviderContextUsageStore.setState({ entries: seeded });
    await refreshProviderContextUsage({ sessionID: 'ses_5', directory: '/repo', requestKey: 'new' });
    let keys = [...useProviderContextUsageStore.getState().entries.keys()];
    expect(keys).toHaveLength(100);
    expect(keys.at(-1)).toBe(getProviderContextUsageStoreKey('ses_5', '/repo'));
    await refreshProviderContextUsage({ sessionID: 'ses_new', directory: '/repo', requestKey: 'new' });
    keys = [...useProviderContextUsageStore.getState().entries.keys()];
    expect(keys).toHaveLength(100);
    expect(keys[0]).toBe(getProviderContextUsageStoreKey('ses_1', '/repo'));
    expect(keys.at(-1)).toBe(getProviderContextUsageStoreKey('ses_new', '/repo'));
  });

  test('compaction numbers revisions per key, drops the entry and refreshes the session', async () => {
    const seen: Array<Options | undefined> = [];
    reset(async (_sessionID, options) => {
      seen.push(options);
      return snapshot({ activeInputTokens: 7 });
    });
    useProviderContextUsageStore.setState({
      entries: new Map([[getProviderContextUsageStoreKey('ses_1', '/repo'), { requestKey: 'message:9', status: 'available', snapshot: snapshot() }]]),
    });
    expect(invalidateProviderContextUsageForCompaction('ses_1', '/repo')).toBe(1);
    expect(entry()).toEqual({ requestKey: 'compaction:1', status: 'loading', snapshot: null });
    await settle();
    expect(entry()?.snapshot?.activeInputTokens).toBe(7);
    expect(invalidateProviderContextUsageForCompaction('ses_1', '/repo')).toBe(2);
    await settle();
    expect(invalidateProviderContextUsageForCompaction('ses_1')).toBe(1);
    await settle();
    expect(entry()?.requestKey).toBe('compaction:2');
    expect(seen).toEqual([{ directory: '/repo', refreshSession: true }, { directory: '/repo', refreshSession: true }, { refreshSession: true }]);
    expect(useProviderContextUsageStore.getState().compactionRevisions).toEqual(new Map([
      [getProviderContextUsageStoreKey('ses_1', '/repo'), 2],
      [getProviderContextUsageStoreKey('ses_1'), 1],
    ]));
  });

  test('an identical refresh while one is in flight joins it, through a promise of its own', async () => {
    let calls = 0;
    reset(async () => {
      calls += 1;
      return snapshot();
    });
    const first = refreshProviderContextUsage({ sessionID: 'ses_1', directory: '/repo', requestKey: 'message:1' });
    const second = refreshProviderContextUsage({ sessionID: 'ses_1', directory: '/repo', requestKey: 'message:1' });
    expect(calls).toBe(1);
    expect(second).not.toBe(first);
    await Promise.all([first, second]);
    expect(entry()?.status).toBe('available');
  });

  test('a loading entry of the same request key that is not in flight is requested again', async () => {
    let calls = 0;
    reset(async () => {
      calls += 1;
      return snapshot();
    });
    useProviderContextUsageStore.setState({
      entries: new Map([[getProviderContextUsageStoreKey('ses_1', '/repo'), { requestKey: 'message:1', status: 'loading', snapshot: null }]]),
    });
    await refreshProviderContextUsage({ sessionID: 'ses_1', directory: '/repo', requestKey: 'message:1' });
    expect(calls).toBe(1);
    expect(entry()?.status).toBe('available');
  });

  test('an answer for a request key the entry no longer carries is dropped', async () => {
    const answers: Array<(value: ProviderContextUsageSnapshot) => void> = [];
    reset(() => new Promise<ProviderContextUsageSnapshot>((resolve) => { answers.push(resolve); }));
    const first = refreshProviderContextUsage({ sessionID: 'ses_1', directory: '/repo', requestKey: 'message:1' });
    const second = refreshProviderContextUsage({ sessionID: 'ses_1', directory: '/repo', requestKey: 'message:2' });
    expect(answers).toHaveLength(2);
    answers[0]?.(snapshot({ activeInputTokens: 1 }));
    await first;
    expect(entry()).toEqual({ requestKey: 'message:2', status: 'loading', snapshot: null });
    answers[1]?.(snapshot({ activeInputTokens: 2 }));
    await second;
    expect(entry()?.snapshot?.activeInputTokens).toBe(2);
  });

  test('compaction without the runtime API leaves the entry unavailable at once', () => {
    reset();
    expect(invalidateProviderContextUsageForCompaction('ses_1', '/repo')).toBe(1);
    expect(entry()).toEqual({ requestKey: 'compaction:1', status: 'unavailable', snapshot: null });
  });

  test('clearing a session drops its entries and revisions under every directory; other keys stay', () => {
    reset();
    const unavailable = { requestKey: 'old', status: 'unavailable' as const, snapshot: null };
    useProviderContextUsageStore.setState({
      entries: new Map([
        [getProviderContextUsageStoreKey('ses_1', '/a'), unavailable],
        [getProviderContextUsageStoreKey('ses_2', '/a'), unavailable],
        ['not json', unavailable],
        [getProviderContextUsageStoreKey('ses_1', '/b'), unavailable],
      ]),
      compactionRevisions: new Map([[getProviderContextUsageStoreKey('ses_1'), 3], ['{"0":1,"1":"ses_1"}', 1]]),
    });
    clearAllProviderContextUsageForSession('ses_1');
    expect([...useProviderContextUsageStore.getState().entries.keys()]).toEqual([
      getProviderContextUsageStoreKey('ses_2', '/a'),
      'not json',
    ]);
    expect([...useProviderContextUsageStore.getState().compactionRevisions.keys()]).toEqual(['{"0":1,"1":"ses_1"}']);
  });

  test('clearing a session with nothing to drop keeps the state; the id is not trimmed', () => {
    reset();
    useProviderContextUsageStore.setState({
      entries: new Map([[getProviderContextUsageStoreKey('ses_1', '/a'), { requestKey: 'old', status: 'unavailable', snapshot: null }]]),
    });
    const before = useProviderContextUsageStore.getState();
    clearAllProviderContextUsageForSession('ses_2');
    clearAllProviderContextUsageForSession(' ses_1 ');
    expect(useProviderContextUsageStore.getState()).toBe(before);
  });
});
