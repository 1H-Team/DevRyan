// Characterization tests of the global sessions store (C24, decision CD5): they
// pin today's behaviour for what the store's own test (one file with a
// beforeEach hook, whose loads go through a real SDK client and its fetch)
// leaves out, in recordable shape: the history pages (the cursor from a
// header read through get, from a header record, from the last session's
// update time; the loop guards; entries without an identity skipped), the
// retry of a transient failure, the fallback snapshot of a failed load, a
// shared load in flight, the refresh queued after a mutation, the list
// actions and their no-op paths, the directory map, the remote lifecycle
// events and the membership mutations. Each test resets the store and the
// overlays in its own body (no hooks); the SDK client is a plain object whose
// session list answers what each test queues.
import { describe, expect, setSystemTime, spyOn, test } from 'bun:test';
import type { Session } from '@opencode-ai/sdk/v2';
import { opencodeClient } from '@/lib/opencode/client';
import {
  applyGlobalSessionLifecycleEvent,
  beginGlobalSessionMembershipMutation,
  captureGlobalSessionLifecycleRevision,
  ensureGlobalSessionsLoaded,
  isGlobalSessionDeletionPending,
  queueGlobalSessionsRefreshAfterMutation,
  refreshGlobalSessions,
  resetGlobalSessionLifecycleOverlayForTest,
  resolveGlobalSessionDirectory,
  settleGlobalSessionMembershipMutation,
  type GlobalSessionMembershipMutationHandle,
  useGlobalSessionsStore,
} from './useGlobalSessionsStore';

type ListQuery = { archived: boolean; limit: number; cursor?: number };
type ListAnswer = {
  data?: unknown;
  error?: unknown;
  response?: { ok: boolean; status: number; headers?: unknown };
};

const listQueries: ListQuery[] = [];
let answers: Array<ListAnswer | Promise<ListAnswer>> = [];
const handles: GlobalSessionMembershipMutationHandle[] = [];

const sdk = {
  experimental: {
    session: {
      list: async (query: ListQuery): Promise<ListAnswer> => {
        listQueries.push(query);
        const next = answers.shift();
        if (!next) {
          throw new Error('no queued history page');
        }
        return next;
      },
    },
  },
};
spyOn(opencodeClient, 'getSdkClient').mockImplementation(
  () => sdk as unknown as ReturnType<typeof opencodeClient.getSdkClient>,
);

const session = (
  id: string,
  directory: string | null,
  updated = 2,
  extra: Record<string, unknown> = {},
): Session => ({
  id,
  title: id,
  time: { created: 1, updated },
  ...(directory === null ? {} : { directory }),
  ...extra,
} as unknown as Session);

// The store reads the next cursor from the result's own headers member (never from its response's).
const page = (sessions: unknown[], headers?: unknown): ListAnswer => ({
  data: sessions,
  response: { ok: true, status: 200 },
  ...(headers === undefined ? {} : { headers }),
});

const byDirectory = (sessions: Session[]) => {
  const map = new Map<string, Session[]>();
  for (const item of sessions) {
    const directory = resolveGlobalSessionDirectory(item);
    if (directory) map.set(directory, [...(map.get(directory) ?? []), item]);
  }
  return map;
};

const reset = (active: Session[] = [], archived: Session[] = [], status: 'idle' | 'ready' | 'error' = 'ready') => {
  resetGlobalSessionLifecycleOverlayForTest();
  for (const handle of handles.splice(0)) {
    settleGlobalSessionMembershipMutation(handle, {
      successfulIds: [],
      failedIds: handle.entries.map((entry) => entry.sessionID),
    });
  }
  listQueries.length = 0;
  answers = [];
  useGlobalSessionsStore.setState({
    activeSessions: active,
    archivedSessions: archived,
    sessionsByDirectory: byDirectory(active),
    hasLoaded: status !== 'idle',
    status,
  });
};

const begin = (input: Parameters<typeof beginGlobalSessionMembershipMutation>[0]) => {
  const handle = beginGlobalSessionMembershipMutation(input);
  handles.push(handle);
  return handle;
};

const ids = (sessions: Session[]) => sessions.map((item) => item.id);

describe('global sessions store characterization (C24)', () => {
  test('a session directory is its directory or project worktree, trimmed, with forward slashes and no trailing slash', () => {
    expect(resolveGlobalSessionDirectory(session('a', ' C:\\repo\\sub\\\\ '))).toBe('C:/repo/sub');
    expect(resolveGlobalSessionDirectory(session('b', '///'))).toBe('');
    expect(resolveGlobalSessionDirectory(session('c', '/'))).toBe('/');
    expect(resolveGlobalSessionDirectory(session('d', '   ', 2, { project: { worktree: '/work/' } }))).toBe('/work');
    expect(resolveGlobalSessionDirectory(session('e', null, 2, { project: { worktree: '/work//' } }))).toBe('/work');
    expect(resolveGlobalSessionDirectory(session('f', null, 2, { project: null }))).toBe(null);
    expect(resolveGlobalSessionDirectory(session('g', null))).toBe(null);
  });

  test('a load follows the cursor a header get answers and stops when the next cursor does not move back', async () => {
    reset([], [], 'idle');
    const first = Array.from({ length: 200 }, (_, index) => session(`p1-${index}`, '/repo', 1_000 - index));
    const second = Array.from({ length: 200 }, (_, index) => session(`p2-${index}`, index % 2 ? '/repo' : '/other', 500 - index));
    answers = [
      page(first, { get: (name: string) => (name === 'x-next-cursor' ? '900' : null) }),
      page(second, { 'x-next-cursor': '950' }),
    ];
    const result = await useGlobalSessionsStore.getState().loadSessions();
    expect(listQueries).toEqual([
      { archived: true, limit: 200 },
      { archived: true, limit: 200, cursor: 900 },
    ]);
    expect(result.activeSessions).toHaveLength(400);
    const state = useGlobalSessionsStore.getState();
    expect(state.status).toBe('ready');
    expect(state.hasLoaded).toBe(true);
    expect(state.sessionsByDirectory.get('/repo')).toHaveLength(300);
    expect(state.sessionsByDirectory.get('/other')).toHaveLength(100);
  });

  test('a load falls back to the last update time as the cursor and stops on a page that adds nothing new', async () => {
    reset([], [], 'idle');
    const first = Array.from({ length: 200 }, (_, index) => session(`s-${index}`, '/repo', 400 - index));
    const repeated = [{ title: 'no identity' }, ...first.slice(1)];
    answers = [
      { ...page(first), response: { ok: true, status: 200, headers: { 'x-next-cursor': '7' } } },
      page(repeated, { 'x-next-cursor': 'soon' }),
    ];
    await useGlobalSessionsStore.getState().loadSessions();
    expect(listQueries).toEqual([
      { archived: true, limit: 200 },
      { archived: true, limit: 200, cursor: 201 },
    ]);
    expect(useGlobalSessionsStore.getState().activeSessions).toHaveLength(200);
  });

  test('a load splits archived from active (a zero archive time is active) and skips entries without an identity', async () => {
    reset();
    answers = [page([
      session('active', '/repo'),
      session('zero', '/repo', 3, { time: { created: 1, updated: 3, archived: 0 } }),
      { id: '', time: {} },
      { id: 'no-time' },
      null,
      session('archived', '/repo', 4, { time: { created: 1, updated: 4, archived: 99 } }),
    ])];
    const result = await refreshGlobalSessions();
    expect(ids(result.activeSessions)).toEqual(['active', 'zero']);
    expect(ids(result.archivedSessions)).toEqual(['archived']);
    expect(ids(useGlobalSessionsStore.getState().activeSessions)).toEqual(['active', 'zero']);
  });

  test('a transient failure is retried after the backoff and the next answer loads', async () => {
    reset([], [], 'idle');
    answers = [
      { error: { message: 'warming up' }, response: { ok: false, status: 503 } },
      page([session('later', '/repo')]),
    ];
    await useGlobalSessionsStore.getState().loadSessions();
    expect(listQueries).toHaveLength(2);
    expect(ids(useGlobalSessionsStore.getState().activeSessions)).toEqual(['later']);
    expect(useGlobalSessionsStore.getState().status).toBe('ready');
  });

  test('a failed load keeps the saved sessions, merges the fallback ones and reports an error', async () => {
    const saved = session('saved', '/repo');
    const savedArchive = session('saved-archive', '/repo', 2, { time: { created: 1, updated: 2, archived: 5 } });
    reset([saved], [savedArchive]);
    answers = [{ error: { message: 'missing' }, response: { ok: false, status: 404 } }];
    const fallback = [session('saved', '/repo', 3, { title: 'Renamed' }), session('fallback', '/elsewhere')];
    const result = await useGlobalSessionsStore.getState().loadSessions(fallback);
    expect(ids(result.activeSessions)).toEqual(['saved', 'fallback']);
    expect(result.activeSessions[0].title).toBe('Renamed');
    const state = useGlobalSessionsStore.getState();
    expect(state.status).toBe('error');
    expect(state.archivedSessions).toEqual([savedArchive]);
    expect(Array.from(state.sessionsByDirectory.keys())).toEqual(['/repo', '/elsewhere']);
  });

  test('an answer that is no session list fails the load, and ensure loads again after an error', async () => {
    reset([], [], 'error');
    answers = [{ data: { sessions: [] }, response: { ok: true, status: 200 } }];
    await ensureGlobalSessionsLoaded();
    expect(useGlobalSessionsStore.getState().status).toBe('error');
    answers = [page([session('back', '/repo')])];
    const loaded = await ensureGlobalSessionsLoaded();
    expect(ids(loaded.activeSessions)).toEqual(['back']);
    const kept = await ensureGlobalSessionsLoaded();
    expect(kept.activeSessions).toBe(useGlobalSessionsStore.getState().activeSessions);
    expect(listQueries).toHaveLength(2);
  });

  // Not recordable (the two callers' continuations resume in one drain); kept as characterization.
  test('a load in flight is shared, and an unchanged snapshot keeps the lists', async () => {
    const one = session('one', '/repo');
    reset([one], []);
    let release!: (answer: ListAnswer) => void;
    answers = [new Promise<ListAnswer>((resolve) => { release = resolve; })];
    const first = useGlobalSessionsStore.getState().loadSessions();
    const second = useGlobalSessionsStore.getState().loadSessions();
    expect(useGlobalSessionsStore.getState().status).toBe('loading');
    const before = useGlobalSessionsStore.getState().activeSessions;
    release(page([session('one', '/repo')]));
    const [one1, one2] = await Promise.all([first, second]);
    expect(one2).toBe(one1);
    expect(listQueries).toHaveLength(1);
    expect(useGlobalSessionsStore.getState().activeSessions).toBe(before);
    expect(useGlobalSessionsStore.getState().status).toBe('ready');
  });

  test('a refresh queued after a mutation loads once and the next one starts afresh', async () => {
    reset();
    answers = [page([session('first', '/repo')]), page([session('second', '/repo')])];
    await queueGlobalSessionsRefreshAfterMutation();
    expect(listQueries).toHaveLength(1);
    expect(ids(useGlobalSessionsStore.getState().activeSessions)).toEqual(['first']);
    await queueGlobalSessionsRefreshAfterMutation();
    expect(listQueries).toHaveLength(2);
    expect(ids(useGlobalSessionsStore.getState().activeSessions)).toEqual(['second']);
  });

  // Not recordable (two inputs' continuations resume in one drain); kept as characterization.
  test('refreshes queued together share one run that loads again for the later request', async () => {
    reset();
    answers = [page([session('first', '/repo')]), page([session('second', '/repo')])];
    const first = queueGlobalSessionsRefreshAfterMutation();
    const second = queueGlobalSessionsRefreshAfterMutation();
    expect(second).toBe(first);
    await first;
    expect(listQueries).toHaveLength(2);
    expect(ids(useGlobalSessionsStore.getState().activeSessions)).toEqual(['second']);
  });

  // Not recordable (the load's and the refresh's continuations resume in one drain); kept as characterization.
  test('a refresh queued while a load is in flight waits for it and loads again', async () => {
    reset();
    let release!: (answer: ListAnswer) => void;
    answers = [new Promise<ListAnswer>((resolve) => { release = resolve; }), page([session('third', '/repo')])];
    const load = useGlobalSessionsStore.getState().loadSessions();
    const queued = queueGlobalSessionsRefreshAfterMutation();
    release(page([session('during', '/repo')]));
    await load;
    await queued;
    expect(listQueries).toHaveLength(2);
    expect(ids(useGlobalSessionsStore.getState().activeSessions)).toEqual(['third']);
  });

  test('an upsert prepends a new session, moves an archived one and keeps the state for an equal one', () => {
    reset([session('a', '/repo')], []);
    useGlobalSessionsStore.getState().upsertSession(session('b', '/other'));
    expect(ids(useGlobalSessionsStore.getState().activeSessions)).toEqual(['b', 'a']);
    const before = useGlobalSessionsStore.getState();
    useGlobalSessionsStore.getState().upsertSession(session('b', '/other'));
    expect(useGlobalSessionsStore.getState()).toBe(before);
    useGlobalSessionsStore.getState().upsertSession(session('a', '/repo', 5, { time: { created: 1, updated: 5, archived: 6 } }));
    const state = useGlobalSessionsStore.getState();
    expect(ids(state.activeSessions)).toEqual(['b']);
    expect(ids(state.archivedSessions)).toEqual(['a']);
    expect(Array.from(state.sessionsByDirectory.keys())).toEqual(['/other']);
    useGlobalSessionsStore.getState().upsertSession(session('a', '/repo', 7, { title: 'New session - 2026-01-01T00:00:00.000Z' }));
    const restored = useGlobalSessionsStore.getState();
    expect(ids(restored.activeSessions)).toEqual(['a', 'b']);
    expect(restored.archivedSessions).toEqual([]);
    expect(restored.activeSessions[0].title).toBe('New session - 2026-01-01T00:00:00.000Z');
  });

  test('restore puts each snapshot in its bucket, and an empty restore does nothing', () => {
    reset([session('a', '/repo')], [session('b', '/repo', 2, { time: { created: 1, updated: 2, archived: 3 } })]);
    const before = useGlobalSessionsStore.getState();
    useGlobalSessionsStore.getState().restoreSessions([]);
    expect(useGlobalSessionsStore.getState()).toBe(before);
    useGlobalSessionsStore.getState().restoreSessions([
      session('a', '/repo', 4, { time: { created: 1, updated: 4, archived: 9 } }),
      session('b', '/repo', 4),
    ]);
    const state = useGlobalSessionsStore.getState();
    expect(ids(state.activeSessions)).toEqual(['b']);
    expect(ids(state.archivedSessions)).toEqual(['a']);
  });

  test('archive, unarchive and remove by id move or drop only the sessions they hold', () => {
    reset([session('a', '/repo'), session('b', '/repo'), session('c', '/other')], [session('z', '/repo', 2, { time: { created: 1, updated: 2, archived: 1 } })]);
    const before = useGlobalSessionsStore.getState();
    useGlobalSessionsStore.getState().archiveSessions([]);
    useGlobalSessionsStore.getState().archiveSessions(['missing'], 10);
    useGlobalSessionsStore.getState().unarchiveSessions(new Set<string>());
    useGlobalSessionsStore.getState().unarchiveSessions(['a']);
    useGlobalSessionsStore.getState().removeSessions(['missing']);
    useGlobalSessionsStore.getState().removeSessions([]);
    expect(useGlobalSessionsStore.getState()).toBe(before);

    useGlobalSessionsStore.getState().archiveSessions(new Set(['a', 'c']), 10);
    let state = useGlobalSessionsStore.getState();
    expect(ids(state.activeSessions)).toEqual(['b']);
    expect(state.archivedSessions.map((item) => [item.id, item.time.archived])).toEqual([['a', 10], ['c', 10], ['z', 1]]);
    expect(Array.from(state.sessionsByDirectory.keys())).toEqual(['/repo']);

    useGlobalSessionsStore.getState().unarchiveSessions(['z', 'c']);
    state = useGlobalSessionsStore.getState();
    expect(ids(state.activeSessions)).toEqual(['c', 'z', 'b']);
    expect(state.activeSessions[0].time).toEqual({ created: 1, updated: 2 });
    expect(ids(state.archivedSessions)).toEqual(['a']);

    useGlobalSessionsStore.getState().removeSessions(['b', 'a']);
    state = useGlobalSessionsStore.getState();
    expect(ids(state.activeSessions)).toEqual(['c', 'z']);
    expect(state.archivedSessions).toEqual([]);
    expect(state.sessionsByDirectory.get('/repo')).toEqual([state.activeSessions[1]]);
  });

  test('archiving snapshots stamps the current time when none is given', () => {
    // The clock is held still, so the stamp and the read below see one millisecond (a moving clock raced them).
    setSystemTime(new Date(1_800_000_000_000));
    try {
      reset([session('a', '/repo'), session('b', '/repo')], []);
      useGlobalSessionsStore.getState().archiveSessionSnapshots([]);
      useGlobalSessionsStore.getState().archiveSessionSnapshots([session('a', '/repo', 3)]);
      const state = useGlobalSessionsStore.getState();
      expect(ids(state.activeSessions)).toEqual(['b']);
      expect(state.archivedSessions[0].time.archived).toBe(1_800_000_000_000);
      expect(state.archivedSessions[0].time.updated).toBe(3);
    } finally {
      setSystemTime();
    }
  });

  test('a snapshot keeps the store object when nothing changed and rebuilds the directory map when the active list did', () => {
    reset();
    useGlobalSessionsStore.getState().applySnapshot([session('a', '/repo')], []);
    const before = useGlobalSessionsStore.getState();
    useGlobalSessionsStore.getState().applySnapshot([session('a', '/repo')], []);
    expect(useGlobalSessionsStore.getState()).toBe(before);
    useGlobalSessionsStore.getState().applySnapshot([session('a', '/repo')], [], 'error');
    expect(useGlobalSessionsStore.getState().status).toBe('error');
    expect(useGlobalSessionsStore.getState().activeSessions).toBe(before.activeSessions);
    useGlobalSessionsStore.getState().applySnapshot([session('a', '/moved', 3)], [session('b', null, 2, { time: { created: 1, updated: 2, archived: 2 } })]);
    const state = useGlobalSessionsStore.getState();
    expect(Array.from(state.sessionsByDirectory.keys())).toEqual(['/moved']);
    expect(ids(state.archivedSessions)).toEqual(['b']);
  });

  test('remote lifecycle events: a blank delete or a session without id is refused, a delete is pending until a complete snapshot', () => {
    reset([session('gone', '/repo'), session('kept', '/repo')], []);
    expect(applyGlobalSessionLifecycleEvent({ type: 'delete', sessionID: '   ' })).toBe(false);
    expect(applyGlobalSessionLifecycleEvent({ type: 'upsert', session: { title: 'x' } as unknown as Session })).toBe(false);
    const revision = captureGlobalSessionLifecycleRevision();
    expect(applyGlobalSessionLifecycleEvent({ type: 'delete', sessionID: ' gone ' })).toBe(true);
    expect(captureGlobalSessionLifecycleRevision()).toBe(revision + 1);
    expect(isGlobalSessionDeletionPending('gone')).toBe(true);
    expect(ids(useGlobalSessionsStore.getState().activeSessions)).toEqual(['kept']);

    useGlobalSessionsStore.getState().applySnapshot(
      [session('gone', '/repo'), session('kept', '/repo')],
      [],
      'ready',
      { activeComplete: true, archivedComplete: false },
      revision,
    );
    expect(ids(useGlobalSessionsStore.getState().activeSessions)).toEqual(['kept']);
    useGlobalSessionsStore.getState().applySnapshot([session('kept', '/repo')], [], 'ready', undefined, revision);
    expect(isGlobalSessionDeletionPending('gone')).toBe(false);
    useGlobalSessionsStore.getState().applySnapshot([session('gone', '/repo'), session('kept', '/repo')], []);
    expect(ids(useGlobalSessionsStore.getState().activeSessions)).toEqual(['gone', 'kept']);
  });

  test('a remote upsert stays visible across stale snapshots until a snapshot holds it, and an older echo is ignored', () => {
    reset([session('old', '/repo')], []);
    const revision = captureGlobalSessionLifecycleRevision();
    const created = session('created', '/new', 10);
    expect(applyGlobalSessionLifecycleEvent({ type: 'upsert', session: created })).toBe(true);
    expect(applyGlobalSessionLifecycleEvent({ type: 'upsert', session: session('created', '/new', 9) })).toBe(false);
    useGlobalSessionsStore.getState().applySnapshot([session('old', '/repo')], [], 'ready', undefined, revision);
    expect(ids(useGlobalSessionsStore.getState().activeSessions)).toEqual(['created', 'old']);
    const archivedEcho = session('created', '/new', 11, { time: { created: 1, updated: 11, archived: 11 } });
    expect(applyGlobalSessionLifecycleEvent({ type: 'upsert', session: archivedEcho })).toBe(true);
    useGlobalSessionsStore.getState().applySnapshot([session('old', '/repo'), session('created', '/new', 10)], [], 'ready', undefined, revision);
    let state = useGlobalSessionsStore.getState();
    expect(ids(state.activeSessions)).toEqual(['old']);
    expect(ids(state.archivedSessions)).toEqual(['created']);
    useGlobalSessionsStore.getState().applySnapshot([session('old', '/repo')], [archivedEcho], 'ready', undefined, revision);
    useGlobalSessionsStore.getState().applySnapshot([session('old', '/repo')], [], 'ready', undefined, revision);
    state = useGlobalSessionsStore.getState();
    expect(state.archivedSessions).toEqual([]);
  });

  test('an older echo with newer lifecycle facts advances the newest record, and a local upsert folds into a pending intent', () => {
    reset();
    const newest = session('life', '/repo', 30, { time: { created: 1, updated: 30, busy: 100 } });
    applyGlobalSessionLifecycleEvent({ type: 'upsert', session: newest });
    const finished = session('life', '/repo', 20, {
      title: 'Older',
      time: { created: 1, updated: 20, busy: 100, idle: 140 },
      outcome: 'succeeded',
    });
    expect(applyGlobalSessionLifecycleEvent({ type: 'upsert', session: finished })).toBe(true);
    expect(useGlobalSessionsStore.getState().activeSessions).toEqual([
      session('life', '/repo', 30, { time: { created: 1, updated: 30, busy: 100, idle: 140 }, outcome: 'succeeded' }),
    ]);
    useGlobalSessionsStore.getState().upsertSession(session('life', '/repo', 25, { time: { created: 1, updated: 25, busy: 100, idle: 140, viewed: 150 } }));
    const revision = captureGlobalSessionLifecycleRevision();
    useGlobalSessionsStore.getState().applySnapshot([session('life', '/repo', 31, { title: 'Snap' })], [], 'ready', undefined, revision - 1);
    expect(useGlobalSessionsStore.getState().activeSessions[0]).toEqual(
      session('life', '/repo', 31, {
        title: 'Snap',
        time: { created: 1, updated: 31, busy: 100, idle: 140, viewed: 150 },
        outcome: 'succeeded',
      }),
    );
  });

  test('membership mutations hide their sessions until settled and a complete snapshot confirms them', () => {
    const a = session('a', '/repo');
    const b = session('b', '/repo');
    const c = session('c', '/repo', 2, { time: { created: 1, updated: 2, archived: 4 } });
    reset([a, b], [c]);
    const archive = begin({ kind: 'archive', sessionIds: ['a', 'a', ''], snapshots: [a], archivedAt: 50 });
    expect(archive.entries.map((entry) => entry.sessionID)).toEqual(['a']);
    const remove = begin({ kind: 'delete', sessionIds: ['b'] });
    const restore = begin({ kind: 'unarchive', sessionIds: ['c', 'unknown'], snapshots: [c] });
    expect(isGlobalSessionDeletionPending('b')).toBe(true);
    let state = useGlobalSessionsStore.getState();
    expect(ids(state.activeSessions)).toEqual(['c']);
    expect(state.activeSessions[0].time).toEqual({ created: 1, updated: 2 });
    expect(state.archivedSessions.map((item) => [item.id, item.time.archived])).toEqual([['a', 50]]);

    useGlobalSessionsStore.getState().applySnapshot([a, b], [c]);
    state = useGlobalSessionsStore.getState();
    expect(ids(state.activeSessions)).toEqual(['c']);
    expect(ids(state.archivedSessions)).toEqual(['a']);

    settleGlobalSessionMembershipMutation(archive, { successfulIds: ['a'], failedIds: [] });
    settleGlobalSessionMembershipMutation(remove, { successfulIds: [], failedIds: ['b'] });
    settleGlobalSessionMembershipMutation(restore, { successfulIds: ['c'], failedIds: [] });
    expect(isGlobalSessionDeletionPending('b')).toBe(false);
    useGlobalSessionsStore.getState().applySnapshot([a, b], [c], 'ready', { activeComplete: true, archivedComplete: false });
    state = useGlobalSessionsStore.getState();
    expect(ids(state.activeSessions)).toEqual(['c', 'b']);
    expect(ids(state.archivedSessions)).toEqual(['a']);

    const confirmedC = session('c', '/repo', 3);
    const confirmedA = session('a', '/repo', 3, { time: { created: 1, updated: 3, archived: 50 } });
    useGlobalSessionsStore.getState().applySnapshot([confirmedC, b], [confirmedA]);
    useGlobalSessionsStore.getState().applySnapshot([a, b], [c]);
    state = useGlobalSessionsStore.getState();
    expect(ids(state.activeSessions)).toEqual(['a', 'b']);
    expect(ids(state.archivedSessions)).toEqual(['c']);
  });

  test('a settlement from an older handle is ignored and a later mutation drops a pending lifecycle intent', () => {
    const a = session('a', '/repo');
    reset([a], []);
    applyGlobalSessionLifecycleEvent({ type: 'upsert', session: session('a', '/repo', 5, { title: 'Remote' }) });
    const first = begin({ kind: 'archive', sessionIds: ['a'], snapshots: [a], archivedAt: 7 });
    const second = begin({ kind: 'unarchive', sessionIds: ['a'], snapshots: [a] });
    settleGlobalSessionMembershipMutation(first, { successfulIds: ['a'], failedIds: [] });
    settleGlobalSessionMembershipMutation(first, { successfulIds: [], failedIds: ['a'] });
    useGlobalSessionsStore.getState().applySnapshot([], [session('a', '/repo', 6, { time: { created: 1, updated: 6, archived: 7 } })]);
    const state = useGlobalSessionsStore.getState();
    expect(ids(state.activeSessions)).toEqual(['a']);
    expect(state.activeSessions[0].title).toBe('a');
    expect(state.archivedSessions).toEqual([]);
    settleGlobalSessionMembershipMutation(second, { successfulIds: [], failedIds: ['a'] });
  });

  test('a failed response without an error member fails the load, and a failed load leaves a confirmed delete pending', async () => {
    reset([session('a', '/repo'), session('b', '/repo')], []);
    const remove = begin({ kind: 'delete', sessionIds: ['b'] });
    settleGlobalSessionMembershipMutation(remove, { successfulIds: ['b'], failedIds: [] });
    answers = [{ data: [session('a', '/repo')], response: { ok: false, status: 404 } }];
    await useGlobalSessionsStore.getState().loadSessions();
    expect(useGlobalSessionsStore.getState().status).toBe('error');
    expect(isGlobalSessionDeletionPending('b')).toBe(true);
    expect(ids(useGlobalSessionsStore.getState().activeSessions)).toEqual(['a']);
  });

  test('a failed load keeps a meaningful saved title over a placeholder fallback title', async () => {
    reset([session('saved', '/repo', 2, { title: 'Kept' })], []);
    answers = [{ error: { message: 'missing' }, response: { ok: false, status: 404 } }];
    const result = await useGlobalSessionsStore.getState().loadSessions([
      session('saved', '/repo', 3, { title: 'New session - 2026-01-01T00:00:00.000Z' }),
    ]);
    expect(result.activeSessions.map((item) => [item.id, item.title, item.time.updated])).toEqual([['saved', 'Kept', 3]]);
  });

  test('a page that adds nothing new stops the load even when its last update time moves the cursor back', async () => {
    reset([], [], 'idle');
    const first = Array.from({ length: 200 }, (_, index) => session(`s-${index}`, '/repo', 400 - index));
    const repeated = [{ title: 'no identity' }, ...first.slice(2), session('s-0', '/repo', 100)];
    answers = [page(first), page(repeated)];
    await useGlobalSessionsStore.getState().loadSessions();
    expect(listQueries).toEqual([
      { archived: true, limit: 200 },
      { archived: true, limit: 200, cursor: 201 },
    ]);
    expect(useGlobalSessionsStore.getState().status).toBe('ready');
  });

  test('archiving a snapshot already archived replaces it, and a session whose directory resolves to nothing is in no directory', () => {
    const z = session('z', '/repo', 2, { time: { created: 1, updated: 2, archived: 1 } });
    reset([session('a', '/repo')], [z]);
    useGlobalSessionsStore.getState().archiveSessionSnapshots([session('z', '/repo', 3)], 9);
    expect(useGlobalSessionsStore.getState().archivedSessions.map((item) => [item.id, item.time.archived])).toEqual([['z', 9]]);
    useGlobalSessionsStore.getState().applySnapshot([session('n', '///'), session('a', '/repo')], []);
    expect(Array.from(useGlobalSessionsStore.getState().sessionsByDirectory.keys())).toEqual(['/repo']);
  });

  test('an equal upsert does not notify, and an older upsert keeps the newer record', () => {
    reset([session('a', '/repo', 5, { title: 'Current' })], []);
    const notified: number[] = [];
    const unsubscribe = useGlobalSessionsStore.subscribe(() => {
      notified.push(notified.length);
    });
    useGlobalSessionsStore.getState().upsertSession(session('a', '/repo', 5, { title: 'Current' }));
    expect(notified).toEqual([]);
    useGlobalSessionsStore.getState().upsertSession(session('a', '/repo', 3, { title: 'Older' }));
    unsubscribe();
    const [kept] = useGlobalSessionsStore.getState().activeSessions;
    expect([kept.title, kept.time.updated]).toEqual(['Current', 5]);
  });
});
