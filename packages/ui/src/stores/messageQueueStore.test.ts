import { describe, expect, test } from 'bun:test';

import { trackQueuedDispatch, useMessageQueueStore, type QueuedMessage } from './messageQueueStore';
import { getSafeStorage } from './utils/safeStorage';

// Characterization (C17): pins what the queue store does today, quirks
// included. Written to be recordable by the client conformance harness: no
// hooks, every test resets the store in its own body, rows are seeded through
// setState (only one test draws an id), and the persisted copy is read back
// only through the safe storage.

const STORAGE_KEY = 'message-queue-store';

const row = (id: string, content = `content ${id}`): QueuedMessage => ({
  id,
  content,
  createdAt: 1,
});

const reset = () => {
  useMessageQueueStore.getState().clearAllQueues();
  useMessageQueueStore.setState({ queueModeEnabled: true });
};

const seed = (queues: Record<string, QueuedMessage[]>) => {
  useMessageQueueStore.setState({ queuedMessages: queues });
};

const ids = (sessionId: string) => useMessageQueueStore.getState().getQueueForSession(sessionId).map((message) => message.id);

const persistedIds = (sessionId: string): string[] | undefined => {
  const raw = getSafeStorage().getItem(STORAGE_KEY);
  if (raw === null) return undefined;
  const parsed = JSON.parse(raw) as { state: { queuedMessages: Record<string, QueuedMessage[]> } };
  return parsed.state.queuedMessages[sessionId]?.map((message) => message.id);
};

describe('message queue store characterization (C17)', () => {
  test('a queued message gets a drawn id, the clock and only the listed fields', () => {
    reset();
    useMessageQueueStore.getState().addToQueue('ses_1', {
      content: 'hello',
      directory: '/repo',
      messageId: 'msg_dropped',
      dispatchDelivery: 'steer',
      sendConfig: { providerID: 'p', modelID: 'm' },
    });
    const [message] = useMessageQueueStore.getState().getQueueForSession('ses_1');
    expect(message?.id).toMatch(/^queued-\d+-[0-9a-z]{1,7}$/);
    expect(Object.keys(message ?? {})).toEqual(['id', 'directory', 'content', 'attachments', 'createdAt', 'sendConfig']);
    expect(message?.content).toBe('hello');
    expect(message?.attachments).toBeUndefined();
    expect(message!.createdAt >= Number(message!.id.split('-')[1])).toBe(true);
  });

  test('restoring an empty claimed queue leaves every queue as it was', () => {
    reset();
    seed({ ses_1: [row('a')], ses_2: [row('x')] });
    useMessageQueueStore.getState().restoreClaimedQueue('ses_1', []);
    expect(ids('ses_1')).toEqual(['a']);
    expect(ids('ses_2')).toEqual(['x']);
  });

  test('an unknown session reads as a fresh empty queue each time', () => {
    reset();
    const first = useMessageQueueStore.getState().getQueueForSession('ses_none');
    const second = useMessageQueueStore.getState().getQueueForSession('ses_none');
    expect(first).toEqual([]);
    expect(first).not.toBe(second);
  });

  test('removing the last message drops the session key', () => {
    reset();
    seed({ ses_1: [row('a'), row('b')] });
    useMessageQueueStore.getState().removeFromQueue('ses_1', 'a');
    expect(ids('ses_1')).toEqual(['b']);
    useMessageQueueStore.getState().removeFromQueue('ses_1', 'b');
    expect('ses_1' in useMessageQueueStore.getState().queuedMessages).toBe(false);
  });

  test('removing from an unknown session still makes a new queue map', () => {
    reset();
    seed({ ses_1: [row('a')] });
    const before = useMessageQueueStore.getState().queuedMessages;
    useMessageQueueStore.getState().removeFromQueue('ses_none', 'a');
    const after = useMessageQueueStore.getState().queuedMessages;
    expect(after).not.toBe(before);
    expect(after).toEqual(before);
  });

  test('a claim hides the row but the persisted copy keeps it in place', () => {
    reset();
    seed({ ses_1: [row('a'), row('b'), row('c')] });
    const claim = useMessageQueueStore.getState().claimMessageForSession('ses_1', 'b');
    expect(claim).toEqual({ message: row('b'), index: 1 });
    expect(ids('ses_1')).toEqual(['a', 'c']);
    expect(persistedIds('ses_1')).toEqual(['a', 'b', 'c']);
  });

  test('claiming an unknown row answers null and keeps the state', () => {
    reset();
    seed({ ses_1: [row('a')] });
    const before = useMessageQueueStore.getState();
    expect(before.claimMessageForSession('ses_1', 'zz')).toBeNull();
    expect(useMessageQueueStore.getState()).toBe(before);
  });

  test('claiming the only row drops the session but persists the claim', () => {
    reset();
    seed({ ses_1: [row('a')] });
    useMessageQueueStore.getState().claimMessageForSession('ses_1', 'a');
    expect('ses_1' in useMessageQueueStore.getState().queuedMessages).toBe(false);
    expect(persistedIds('ses_1')).toEqual(['a']);
  });

  test('a restored claim returns to its place among the visible rows', () => {
    reset();
    seed({ ses_1: [row('a'), row('b'), row('c')] });
    const store = useMessageQueueStore.getState();
    const claim = store.claimMessageForSession('ses_1', 'b');
    store.restoreClaimedMessage('ses_1', claim!);
    expect(ids('ses_1')).toEqual(['a', 'b', 'c']);
    expect(persistedIds('ses_1')).toEqual(['a', 'b', 'c']);
  });

  test('a restore counts the claims still hidden before it', () => {
    reset();
    seed({ ses_1: [row('a'), row('b'), row('c'), row('d')] });
    const store = useMessageQueueStore.getState();
    store.claimMessageForSession('ses_1', 'a');
    const claimC = store.claimMessageForSession('ses_1', 'c');
    expect(claimC?.index).toBe(2);
    store.restoreClaimedMessage('ses_1', claimC!);
    expect(ids('ses_1')).toEqual(['b', 'c', 'd']);
    expect(persistedIds('ses_1')).toEqual(['a', 'b', 'c', 'd']);
  });

  test('restoring a row that is visible again changes nothing but drops the claim', () => {
    reset();
    seed({ ses_1: [row('a'), row('b')] });
    const store = useMessageQueueStore.getState();
    const claim = store.claimMessageForSession('ses_1', 'a');
    seed({ ses_1: [row('a'), row('b')] });
    const before = useMessageQueueStore.getState();
    store.restoreClaimedMessage('ses_1', claim!);
    expect(useMessageQueueStore.getState()).toBe(before);
    store.acknowledgeClaimedMessage('ses_1', 'a');
    expect(persistedIds('ses_1')).toEqual(['a', 'b']);
  });

  test('an acknowledged claim leaves the persisted copy and later claims move up', () => {
    reset();
    seed({ ses_1: [row('a'), row('b'), row('c')] });
    const store = useMessageQueueStore.getState();
    store.claimMessageForSession('ses_1', 'a');
    const claimC = store.claimMessageForSession('ses_1', 'c');
    expect(persistedIds('ses_1')).toEqual(['a', 'b', 'c']);
    store.acknowledgeClaimedMessage('ses_1', 'a');
    expect(persistedIds('ses_1')).toEqual(['b', 'c']);
    store.restoreClaimedMessage('ses_1', claimC!);
    expect(ids('ses_1')).toEqual(['b', 'c']);
  });

  test('acknowledging always notifies with the same queue map', () => {
    reset();
    seed({ ses_1: [row('a')] });
    const before = useMessageQueueStore.getState();
    let notified = 0;
    const unsubscribe = useMessageQueueStore.subscribe(() => {
      notified += 1;
    });
    before.acknowledgeClaimedMessage('ses_1', 'not-claimed');
    unsubscribe();
    expect(notified).toBe(1);
    expect(useMessageQueueStore.getState()).not.toBe(before);
    expect(useMessageQueueStore.getState().queuedMessages).toBe(before.queuedMessages);
  });

  test('a claimed message can be updated before it is acknowledged', () => {
    reset();
    seed({ ses_1: [row('a'), row('b')] });
    const store = useMessageQueueStore.getState();
    store.claimMessageForSession('ses_1', 'a');
    store.updateClaimedMessage('ses_1', { ...row('a', 'edited'), messageId: 'msg_1', messageIdScope: 'dispatch' });
    const raw = JSON.parse(getSafeStorage().getItem(STORAGE_KEY)!) as { state: { queuedMessages: Record<string, QueuedMessage[]> } };
    expect(raw.state.queuedMessages.ses_1?.[0]).toEqual({ ...row('a', 'edited'), messageId: 'msg_1', messageIdScope: 'dispatch' });
  });

  test('updating a message that is not claimed does nothing', () => {
    reset();
    seed({ ses_1: [row('a')] });
    const before = useMessageQueueStore.getState();
    before.updateClaimedMessage('ses_1', row('a', 'edited'));
    expect(useMessageQueueStore.getState()).toBe(before);
    expect(ids('ses_1')).toEqual(['a']);
  });

  test('claiming a whole queue hands it back and keeps every row persisted', () => {
    reset();
    seed({ ses_1: [row('a'), row('b')] });
    const queue = useMessageQueueStore.getState().queuedMessages.ses_1;
    const claimed = useMessageQueueStore.getState().claimQueueForSession('ses_1');
    expect(claimed).toBe(queue);
    expect('ses_1' in useMessageQueueStore.getState().queuedMessages).toBe(false);
    expect(persistedIds('ses_1')).toEqual(['a', 'b']);
  });

  test('claiming an empty queue answers an empty list and keeps the state', () => {
    reset();
    const before = useMessageQueueStore.getState();
    expect(before.claimQueueForSession('ses_1')).toEqual([]);
    expect(useMessageQueueStore.getState()).toBe(before);
  });

  test('a restored queue goes in front of rows queued meanwhile, skipping ones already there', () => {
    reset();
    seed({ ses_1: [row('a'), row('b')] });
    const store = useMessageQueueStore.getState();
    const claimed = store.claimQueueForSession('ses_1');
    seed({ ses_1: [row('b'), row('n')] });
    store.restoreClaimedQueue('ses_1', claimed);
    expect(ids('ses_1')).toEqual(['a', 'b', 'n']);
  });

  test('restoring rows that are all visible keeps the state', () => {
    reset();
    seed({ ses_1: [row('a')] });
    const before = useMessageQueueStore.getState();
    before.restoreClaimedQueue('ses_1', [row('a')]);
    expect(useMessageQueueStore.getState()).toBe(before);
  });

  test('popping to the input answers the row and removes it', () => {
    reset();
    seed({ ses_1: [row('a'), row('b')] });
    const popped = useMessageQueueStore.getState().popToInput('ses_1', 'a');
    expect(popped).toEqual(row('a'));
    expect(ids('ses_1')).toEqual(['b']);
    expect(useMessageQueueStore.getState().popToInput('ses_1', 'zz')).toBeNull();
    expect(useMessageQueueStore.getState().popToInput('ses_1', 'b')?.id).toBe('b');
    expect('ses_1' in useMessageQueueStore.getState().queuedMessages).toBe(false);
  });

  test('removing a visible row moves a later claim up in the persisted copy', () => {
    reset();
    seed({ ses_1: [row('a'), row('b'), row('c')] });
    const store = useMessageQueueStore.getState();
    const claimC = store.claimMessageForSession('ses_1', 'c');
    store.removeFromQueue('ses_1', 'a');
    expect(persistedIds('ses_1')).toEqual(['b', 'c']);
    store.restoreClaimedMessage('ses_1', claimC!);
    expect(ids('ses_1')).toEqual(['b', 'c']);
  });

  test('clearing a queue invalidates its dispatches and forgets its claims', () => {
    reset();
    seed({ ses_1: [row('a'), row('b')], ses_2: [row('x')] });
    const store = useMessageQueueStore.getState();
    const dispatch1 = trackQueuedDispatch('ses_1');
    const dispatch2 = trackQueuedDispatch('ses_2');
    store.claimMessageForSession('ses_1', 'a');
    store.clearQueue('ses_1');
    expect(dispatch1.isCurrent()).toBe(false);
    expect(dispatch2.isCurrent()).toBe(true);
    expect('ses_1' in useMessageQueueStore.getState().queuedMessages).toBe(false);
    expect(persistedIds('ses_1')).toBeUndefined();
    dispatch2.release();
  });

  test('a released dispatch is no longer invalidated by a clear', () => {
    reset();
    const dispatch = trackQueuedDispatch('ses_1');
    const other = trackQueuedDispatch('ses_1');
    dispatch.release();
    useMessageQueueStore.getState().clearQueue('ses_1');
    expect(dispatch.isCurrent()).toBe(true);
    expect(other.isCurrent()).toBe(false);
  });

  test('clearing every queue invalidates every dispatch and drops every claim', () => {
    reset();
    seed({ ses_1: [row('a')], ses_2: [row('x')] });
    const dispatch1 = trackQueuedDispatch('ses_1');
    const dispatch2 = trackQueuedDispatch('ses_2');
    useMessageQueueStore.getState().claimMessageForSession('ses_2', 'x');
    useMessageQueueStore.getState().clearAllQueues();
    expect(dispatch1.isCurrent()).toBe(false);
    expect(dispatch2.isCurrent()).toBe(false);
    expect(useMessageQueueStore.getState().queuedMessages).toEqual({});
    expect(persistedIds('ses_2')).toBeUndefined();
  });

  test('the queue mode is a plain flag that is persisted', () => {
    reset();
    useMessageQueueStore.getState().setQueueMode(false);
    expect(useMessageQueueStore.getState().queueModeEnabled).toBe(false);
    const raw = JSON.parse(getSafeStorage().getItem(STORAGE_KEY)!) as { state: { queueModeEnabled: boolean } };
    expect(raw.state.queueModeEnabled).toBe(false);
  });
});
