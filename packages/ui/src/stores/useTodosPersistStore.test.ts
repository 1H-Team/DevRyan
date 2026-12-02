import { describe, expect, test } from 'bun:test';
import type { Todo } from '@opencode-ai/sdk/v2/client';

import { useTodosPersistStore } from './useTodosPersistStore';
import { getSafeStorage } from './utils/safeStorage';

// Characterization (C17): pins what the store does today, quirks included.
// Written to be recordable by the client conformance harness: no hooks, every
// test resets the store in its own body, and the store's persisted copy is
// read back only through the safe storage.

const STORAGE_KEY = 'devryan-session-todos';

const todo = (id: string, content = `todo ${id}`): Todo => ({
  content,
  status: 'pending',
  priority: 'medium',
});

const reset = () => {
  useTodosPersistStore.setState({ sessions: {} });
};

const persisted = (): unknown => {
  const raw = getSafeStorage().getItem(STORAGE_KEY);
  return raw === null ? null : JSON.parse(raw);
};

describe('todos persist store characterization (C17)', () => {
  test('a write keeps the caller array itself and stamps the touch time', () => {
    reset();
    const todos = [todo('a'), todo('b')];
    const before = Date.now();
    useTodosPersistStore.getState().setSessionTodos('ses_1', todos);
    const record = useTodosPersistStore.getState().sessions.ses_1;
    expect(record?.todos).toBe(todos);
    expect(typeof record?.touchedAt).toBe('number');
    expect(record!.touchedAt >= before).toBe(true);
    expect(useTodosPersistStore.getState().getSessionTodos('ses_1')).toBe(todos);
  });

  test('an empty session id is ignored by the write and answers undefined on read', () => {
    reset();
    const state = useTodosPersistStore.getState();
    state.setSessionTodos('', [todo('a')]);
    expect(useTodosPersistStore.getState()).toBe(state);
    expect(useTodosPersistStore.getState().sessions).toEqual({});
    expect(useTodosPersistStore.getState().getSessionTodos('')).toBeUndefined();
  });

  test('an unknown session reads as undefined', () => {
    reset();
    useTodosPersistStore.getState().setSessionTodos('ses_1', [todo('a')]);
    expect(useTodosPersistStore.getState().getSessionTodos('ses_2')).toBeUndefined();
  });

  test('an empty or missing list removes the session', () => {
    reset();
    const store = useTodosPersistStore.getState();
    store.setSessionTodos('ses_1', [todo('a')]);
    store.setSessionTodos('ses_2', [todo('b')]);
    store.setSessionTodos('ses_1', []);
    expect(Object.keys(useTodosPersistStore.getState().sessions)).toEqual(['ses_2']);
    store.setSessionTodos('ses_2', undefined);
    expect(useTodosPersistStore.getState().sessions).toEqual({});
  });

  test('clearing a session that holds nothing keeps the same state and notifies no one', () => {
    reset();
    useTodosPersistStore.getState().setSessionTodos('ses_1', [todo('a')]);
    const before = useTodosPersistStore.getState();
    const seen: unknown[] = [];
    const unsubscribe = useTodosPersistStore.subscribe((state) => {
      seen.push(state);
    });
    before.setSessionTodos('ses_other', []);
    unsubscribe();
    expect(useTodosPersistStore.getState()).toBe(before);
    expect(seen).toEqual([]);
  });

  test('a rewrite of the same session replaces its record in place among the keys', () => {
    reset();
    const store = useTodosPersistStore.getState();
    store.setSessionTodos('ses_1', [todo('a')]);
    store.setSessionTodos('ses_2', [todo('b')]);
    const next = [todo('c')];
    store.setSessionTodos('ses_1', next);
    expect(Object.keys(useTodosPersistStore.getState().sessions)).toEqual(['ses_1', 'ses_2']);
    expect(useTodosPersistStore.getState().getSessionTodos('ses_1')).toBe(next);
  });

  test('above fifty sessions the least recently touched one is dropped', () => {
    reset();
    const sessions: Record<string, { todos: Todo[]; touchedAt: number }> = {};
    for (let index = 0; index < 50; index += 1) {
      sessions[`ses_${index}`] = { todos: [todo(`t${index}`)], touchedAt: 100 + ((index * 7) % 50) };
    }
    useTodosPersistStore.setState({ sessions });
    useTodosPersistStore.getState().setSessionTodos('ses_new', [todo('n')]);
    const kept = useTodosPersistStore.getState().sessions;
    expect(Object.keys(kept)).toHaveLength(50);
    // index 0 has the smallest touch time (100).
    expect(kept.ses_0).toBeUndefined();
    expect(kept.ses_new?.todos[0]?.content).toBe('todo n');
  });

  test('fifty sessions exactly are kept as they are', () => {
    reset();
    const sessions: Record<string, { todos: Todo[]; touchedAt: number }> = {};
    for (let index = 0; index < 49; index += 1) {
      sessions[`ses_${index}`] = { todos: [todo(`t${index}`)], touchedAt: index };
    }
    useTodosPersistStore.setState({ sessions });
    useTodosPersistStore.getState().setSessionTodos('ses_new', [todo('n')]);
    expect(Object.keys(useTodosPersistStore.getState().sessions)).toHaveLength(50);
    expect(useTodosPersistStore.getState().sessions.ses_0).toBeDefined();
  });

  test('the session just written is the one dropped when every other was touched later', () => {
    reset();
    const sessions: Record<string, { todos: Todo[]; touchedAt: number }> = {};
    for (let index = 0; index < 50; index += 1) {
      sessions[`ses_${index}`] = { todos: [todo(`t${index}`)], touchedAt: Number.MAX_SAFE_INTEGER };
    }
    useTodosPersistStore.setState({ sessions });
    useTodosPersistStore.getState().setSessionTodos('ses_new', [todo('n')]);
    const kept = useTodosPersistStore.getState().sessions;
    expect(Object.keys(kept)).toHaveLength(50);
    expect(kept.ses_new).toBeUndefined();
  });

  test('equal touch times drop the earliest key first (a stable sort)', () => {
    reset();
    const sessions: Record<string, { todos: Todo[]; touchedAt: number }> = {};
    for (let index = 0; index < 52; index += 1) {
      sessions[`ses_${index}`] = { todos: [todo(`t${index}`)], touchedAt: 5 };
    }
    useTodosPersistStore.setState({ sessions });
    // Over the cap already: the next write trims to fifty, the two earliest equal keys first.
    useTodosPersistStore.getState().setSessionTodos('ses_new', [todo('n')]);
    const kept = useTodosPersistStore.getState().sessions;
    expect(Object.keys(kept)).toHaveLength(50);
    expect(kept.ses_0).toBeUndefined();
    expect(kept.ses_1).toBeUndefined();
    expect(kept.ses_2).toBeUndefined();
    expect(kept.ses_3).toBeDefined();
    expect(kept.ses_new).toBeDefined();
  });

  test('every write is persisted as the sessions alone with version one', () => {
    reset();
    const todos = [todo('a', 'first')];
    useTodosPersistStore.getState().setSessionTodos('ses_1', todos);
    const touchedAt = useTodosPersistStore.getState().sessions.ses_1!.touchedAt;
    expect(persisted()).toEqual({
      state: { sessions: { ses_1: { todos: [{ content: 'first', status: 'pending', priority: 'medium' }], touchedAt } } },
      version: 1,
    });
  });

  test('a write that changes nothing still rewrites the persisted copy', () => {
    reset();
    useTodosPersistStore.getState().setSessionTodos('ses_1', [todo('a')]);
    getSafeStorage().setItem(STORAGE_KEY, 'stale');
    useTodosPersistStore.getState().setSessionTodos('ses_missing', undefined);
    expect(persisted()).toEqual({
      state: { sessions: { ses_1: useTodosPersistStore.getState().sessions.ses_1 } },
      version: 1,
    });
  });
});
