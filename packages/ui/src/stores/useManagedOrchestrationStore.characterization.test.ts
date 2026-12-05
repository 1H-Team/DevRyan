import { describe, expect, test } from 'bun:test';
import {
  createManagedTaskRecord,
  createManagedTaskResultEnvelope,
  projectRequiredCheckCompletion,
  projectRequiredCheckEvidence,
  toManagedTaskEvent,
  type ManagedTaskEventRecord,
  type ManagedTaskStatus,
} from '@devryan/orchestration-runtime';

import {
  managedOrchestrationApi,
  type ManagedOrchestrationApi,
  type ManagedTaskAutoResume,
  type ManagedTaskProjectedEnvelope,
  type ManagedTaskProjectedRecord,
} from '@/lib/orchestrationApi';
import { createManagedOrchestrationStore, managedOrchestrationSelectors, useManagedOrchestrationStore } from './useManagedOrchestrationStore';

// Characterization (C26, decision CD5): the module store `useManagedOrchestrationStore` as the product uses it,
// answering through the members of `managedOrchestrationApi`. Each test resets the store and assigns the members it
// answers through in its own body, and restores them at its end; no hooks, and no promise the test settles by hand,
// so the action chains run without the test interleaving them. A second call while the first is pending (the shared
// promise) is left to the store's own tests: it interleaves two inputs, which a recording cannot judge.

type Member = 'getSnapshot' | 'cancelTask' | 'acknowledgeTask' | 'setAutoResume';

const originals = {
  getSnapshot: managedOrchestrationApi.getSnapshot,
  cancelTask: managedOrchestrationApi.cancelTask,
  acknowledgeTask: managedOrchestrationApi.acknowledgeTask,
  setAutoResume: managedOrchestrationApi.setAutoResume,
};
const define = <K extends Member>(member: K, fn: ManagedOrchestrationApi[K]) => {
  Object.defineProperty(managedOrchestrationApi, member, { configurable: true, writable: true, value: fn });
};
const restore = () => {
  define('getSnapshot', originals.getSnapshot);
  define('cancelTask', originals.cancelTask);
  define('acknowledgeTask', originals.acknowledgeTask);
  define('setAutoResume', originals.setAutoResume);
  useManagedOrchestrationStore.getState().reset();
};
const state = () => useManagedOrchestrationStore.getState();

const taskRecord = (index: number, status: ManagedTaskStatus, overrides: Partial<ManagedTaskEventRecord> = {}) => ({
  ...createManagedTaskRecord({
    taskId: `dvr_task_${index}`,
    idempotencyKey: `key-${index}`,
    rootSessionId: 'ses_root',
    parentTaskId: null,
    directory: '/workspace',
    sequence: index,
    mode: 'orchestrator',
    providerId: 'github-copilot',
    modelId: 'gpt-4.1',
    agent: 'explorer',
    variant: null,
    label: `Task ${index}`,
    prompt: `Run task ${index}.`,
    attempt: 1,
    priorTaskId: null,
    executionKind: 'start',
    createdAt: 1_000 + index,
    timeoutAt: null,
  }),
  status,
  ...(status === 'queued' ? {} : { startedAt: 2_000 + index }),
  ...(['completed', 'failed', 'aborted', 'interrupted'].includes(status) ? { finishedAt: 3_000 + index } : {}),
  ...overrides,
});
const projectedTask = (...args: Parameters<typeof taskRecord>): ManagedTaskProjectedRecord => (
  toManagedTaskEvent(taskRecord(...args)).properties.task
);
const taskEvent = (task: ManagedTaskProjectedRecord, resultEnvelope?: ManagedTaskProjectedEnvelope, type = 'devryan:managed-task') => ({
  type,
  properties: { owner: 'devryan', directory: task.directory, task, ...(resultEnvelope ? { resultEnvelope } : {}) },
});
const failedWithEnvelope = () => {
  const failed = taskRecord(1, 'failed', { childSessionId: 'ses_child', failureReason: 'Provider failed', partial: true, recoverablePreview: 'Partial result' });
  const envelope = createManagedTaskResultEnvelope(failed, { sequence: 1, createdAt: 4_000, resumable: true });
  return { projected: toManagedTaskEvent(failed, envelope).properties.task, envelope };
};
const autoResumeBlock = (overrides: Partial<ManagedTaskAutoResume> = {}): ManagedTaskAutoResume => ({
  revision: 1,
  enabled: true,
  state: 'scheduled',
  cancelGeneration: 0,
  lineageStartedAt: 4_000,
  expiresAt: 40_000,
  attemptCount: 0,
  noSignalProbes: 0,
  rejectionsInWindow: 0,
  windowResetAt: null,
  nextAttemptAt: 10_000,
  resetAt: 9_000,
  resetSource: 'opencode_status',
  target: { kind: 'backup', providerId: 'anthropic', modelId: 'claude-sonnet-5', variant: null },
  recoveryCycleTaskId: null,
  backupAttemptTaskId: null,
  lastAttemptTaskId: null,
  lastAttemptAt: null,
  lastError: null,
  hostFailures: 0,
  reason: null,
  ...overrides,
});

describe('managed orchestration module store characterization (C26)', () => {
  test('a warning event is trimmed, bounded to 16 KiB of UTF-8, kept by identity when repeated, and read under the old alias', () => {
    restore();
    state().ingestEvent({ type: 'devryan:managed-orchestration-warning', properties: { message: '  Bridge degraded  ' } });
    expect(state().recoveryWarning).toBe('Bridge degraded');
    const before = state();
    state().ingestEvent({ type: 'openchamber:managed-orchestration-warning', properties: { message: 'Bridge degraded' } });
    expect(state()).toBe(before);
    state().ingestEvent({ type: 'devryan:managed-orchestration-warning', properties: { message: '   ' } });
    expect(state().recoveryWarning).toBe('Bridge degraded');
    state().ingestEvent({ type: 'devryan:managed-orchestration-warning', properties: { message: 'é'.repeat(9_000) } });
    const bounded = state().recoveryWarning ?? '';
    expect(new TextEncoder().encode(bounded).length).toBeLessThanOrEqual(16 * 1024);
    expect(bounded.length).toBeGreaterThan(7_000);
    state().ingestEvent({ type: 'devryan:managed-orchestration-warning', properties: 'no' });
    expect(state().recoveryWarning).toBe(bounded);
    restore();
  });

  test('task events are read only from the owner, with a matching directory, under either prefix', () => {
    restore();
    const running = projectedTask(1, 'running', { childSessionId: 'ses_child' });
    state().ingestEvent(null);
    state().ingestEvent({ type: 7 });
    state().ingestEvent({ type: 'devryan:managed-task', properties: { owner: 'other', directory: '/workspace', task: running } });
    state().ingestEvent({ type: 'devryan:managed-task', properties: { owner: 'devryan', directory: '/elsewhere', task: running } });
    state().ingestEvent({ type: 'devryan:managed-task', properties: { owner: 'devryan', directory: '/workspace', task: { taskId: 'broken' } } });
    expect(state().tasksById).toEqual({});
    state().ingestEvent(taskEvent(running, undefined, 'openchamber:managed-task'));
    expect(state().tasksById.dvr_task_1?.status).toBe('running');
    expect(state().taskIdsByRootId.ses_root).toEqual(['dvr_task_1']);
    expect(managedOrchestrationSelectors.latestTaskForChildSession('ses_child')(state())?.taskId).toBe('dvr_task_1');
    state().ingestEvent({ type: 'openchamber:managed-task-removed', properties: { owner: 'devryan', taskId: 'dvr_task_1', rootSessionId: 'ses_root', directory: '/workspace', sequence: 1 } });
    expect(state().tasksById.dvr_task_1).toBeUndefined();
    restore();
  });

  test('a scoped snapshot load trims the root, marks the scope loading, then confirms it; a terminal task without its result makes it unavailable', async () => {
    restore();
    const requests: unknown[] = [];
    const running = projectedTask(2, 'running', { childSessionId: 'ses_child_2' });
    define('getSnapshot', async (options) => {
      requests.push(options);
      return { available: true, bridgeReady: true, recoveryWarning: null, tasks: [running], resultEnvelopes: [] };
    });
    const first = state().loadSnapshot({ rootSessionId: '  ses_root  ' });
    expect(state().isLoadingSnapshot).toBe(true);
    expect(managedOrchestrationSelectors.isLoadingSnapshotForRoot('ses_root')(state())).toBe(true);
    expect(managedOrchestrationSelectors.isLoadingSnapshotForRoot('ses_other')(state())).toBe(false);
    await first;
    expect(requests).toEqual([{ rootSessionId: 'ses_root' }]);
    expect(state().isLoadingSnapshot).toBe(false);
    expect(state().snapshotStateByScope).toEqual({ ses_root: 'confirmed' });
    expect(managedOrchestrationSelectors.isLoadingSnapshotForRoot('ses_root')(state())).toBe(false);
    expect(managedOrchestrationSelectors.hasConfirmedSnapshotForRoot('ses_root')(state())).toBe(true);
    expect(state().snapshotError).toBeNull();
    expect(state().tasksById.dvr_task_2?.status).toBe('running');
    define('getSnapshot', async () => ({ available: true, bridgeReady: true, recoveryWarning: null, tasks: [projectedTask(4, 'completed')], resultEnvelopes: [] }));
    await state().loadSnapshot({ rootSessionId: 'ses_four' });
    expect(state().snapshotError).toBe('Managed orchestration returned an invalid snapshot');
    expect(state().snapshotStateByScope).toEqual({ ses_root: 'confirmed', ses_four: 'unavailable' });
    expect(state().tasksById.dvr_task_4).toBeUndefined();
    restore();
  });

  test('an unscoped load of an unavailable host leaves the scope unavailable; a throwing host leaves an error', async () => {
    restore();
    define('getSnapshot', async () => ({ available: false, bridgeReady: false, recoveryWarning: 'Host offline', tasks: [], resultEnvelopes: [] }));
    await state().loadSnapshot();
    expect(state().snapshotStateByScope).toEqual({ '*': 'unavailable' });
    expect(state().recoveryWarning).toBe('Host offline');
    expect(managedOrchestrationSelectors.isLoadingSnapshotForRoot('ses_root')(state())).toBe(false);
    define('getSnapshot', async () => { throw new Error('snapshot transport failed'); });
    await state().loadSnapshot();
    expect(state().snapshotError).toBe('snapshot transport failed');
    expect(state().isLoadingSnapshot).toBe(false);
    define('getSnapshot', async () => ({ available: true }));
    await state().loadSnapshot({ rootSessionId: '   ' });
    expect(state().snapshotError).toBe('Managed orchestration returned an invalid snapshot');
    restore();
  });

  test('cancelling a missing task records an error without calling the host', async () => {
    restore();
    let calls = 0;
    define('cancelTask', async () => { calls += 1; return {}; });
    await state().cancelTask('dvr_task_missing');
    expect(calls).toBe(0);
    expect(managedOrchestrationSelectors.actionError('dvr_task_missing')(state())).toBe('Managed task was not found');
    restore();
  });

  test('a cancellation posts the trimmed reason, holds a pending action, and applies the returned task', async () => {
    restore();
    const requests: unknown[] = [];
    const aborted = projectedTask(1, 'aborted', { childSessionId: 'ses_child', failureReason: 'Stopped by user', partial: true, recoverablePreview: 'Useful work' });
    define('cancelTask', async (taskId, body) => { requests.push({ taskId, body }); return { task: aborted }; });
    state().ingestEvent(taskEvent(projectedTask(1, 'running', { childSessionId: 'ses_child' })));
    const first = state().cancelTask('dvr_task_1', { reason: '  user stop  ' });
    expect(managedOrchestrationSelectors.pendingAction('dvr_task_1')(state())).toBe('cancel');
    await first;
    expect(requests).toEqual([{ taskId: 'dvr_task_1', body: { rootSessionId: 'ses_root', directory: '/workspace', cascade: false, reason: 'user stop' } }]);
    expect(state().tasksById.dvr_task_1?.status).toBe('aborted');
    expect(state().tasksById.dvr_task_1?.recoverablePreview).toBe('Useful work');
    expect(managedOrchestrationSelectors.pendingAction('dvr_task_1')(state())).toBeUndefined();
    expect(managedOrchestrationSelectors.actionError('dvr_task_1')(state())).toBeUndefined();
    restore();
  });

  test('a cancellation answered for another root, or with nothing, is refused and the task kept', async () => {
    restore();
    const running = projectedTask(1, 'running', { childSessionId: 'ses_child' });
    state().ingestEvent(taskEvent(running));
    define('cancelTask', async () => ({ task: { ...projectedTask(1, 'aborted'), rootSessionId: 'ses_other' } }));
    await state().cancelTask('dvr_task_1', { cascade: true });
    expect(managedOrchestrationSelectors.actionError('dvr_task_1')(state())).toBe('Managed orchestration response included an invalid task scope');
    define('cancelTask', async () => ({ tasks: [] }));
    await state().cancelTask('dvr_task_1');
    expect(managedOrchestrationSelectors.actionError('dvr_task_1')(state())).toBe('Managed orchestration response did not include a valid task');
    define('cancelTask', async () => 'no');
    await state().cancelTask('dvr_task_1');
    expect(managedOrchestrationSelectors.actionError('dvr_task_1')(state())).toBe('Managed orchestration response did not include a valid task');
    expect(state().tasksById.dvr_task_1?.status).toBe('running');
    restore();
  });

  test('acknowledging without a result records an error; an acknowledgement takes a default key and applies the envelope', async () => {
    restore();
    await state().acknowledgeTask('dvr_task_1', 'abandon');
    expect(managedOrchestrationSelectors.actionError('dvr_task_1')(state())).toBe('Managed task result was not found');
    const { projected, envelope } = failedWithEnvelope();
    state().ingestEvent(taskEvent(projected, envelope));
    expect(managedOrchestrationSelectors.resultEnvelope('dvr_task_1')(state())?.envelopeId).toBe(envelope.envelopeId);
    expect(managedOrchestrationSelectors.resultEnvelope('dvr_task_missing')(state())).toBeUndefined();
    const keys: string[] = [];
    let waited = false;
    define('acknowledgeTask', async (taskId, body, options) => {
      keys.push(body.idempotencyKey);
      expect(options?.signal?.aborted).toBe(false);
      waited = typeof options?.onWaiting === 'function';
      return { resultEnvelope: { ...envelope, acknowledgedAt: 5_000, action: 'abandon', followUpTaskId: null }, followUpTask: null };
    });
    const pending = state().acknowledgeTask('dvr_task_1', 'abandon');
    expect(managedOrchestrationSelectors.pendingAction('dvr_task_1')(state())).toBe('abandon');
    await pending;
    expect(waited).toBe(true);
    expect(keys).toHaveLength(1);
    expect(keys[0]?.startsWith('devryan-ui-')).toBe(true);
    expect(keys[0]?.length).toBe('devryan-ui-'.length + 36);
    expect(managedOrchestrationSelectors.resultEnvelope('dvr_task_1')(state())?.action).toBe('abandon');
    expect(managedOrchestrationSelectors.pendingAction('dvr_task_1')(state())).toBeUndefined();
    expect(managedOrchestrationSelectors.hasUndispositionedTasksForRoot('ses_root')(state())).toBe(false);
    restore();
  });

  test('a failed acknowledgement keeps its key for the retry of the same action and the envelope unchanged', async () => {
    restore();
    const { projected, envelope } = failedWithEnvelope();
    state().ingestEvent(taskEvent(projected, envelope));
    const keys: string[] = [];
    define('acknowledgeTask', async (_taskId, body) => { keys.push(body.idempotencyKey); throw new Error('temporary bridge failure'); });
    await state().acknowledgeTask('dvr_task_1', 'abandon');
    expect(managedOrchestrationSelectors.actionError('dvr_task_1')(state())).toBe('temporary bridge failure');
    define('acknowledgeTask', async (_taskId, body) => { keys.push(body.idempotencyKey); return { resultEnvelope: { ...envelope, acknowledgedAt: 5_000, action: 'continue', followUpTaskId: null }, followUpTask: null }; });
    await state().acknowledgeTask('dvr_task_1', 'abandon');
    expect(keys).toHaveLength(2);
    expect(keys[1]).toBe(keys[0]);
    expect(managedOrchestrationSelectors.actionError('dvr_task_1')(state())).toBe('Managed orchestration response did not match the requested result action');
    expect(managedOrchestrationSelectors.resultEnvelope('dvr_task_1')(state())?.action).toBeNull();
    restore();
  });

  test('a recovery waiting for live events is cancelled by cancelTask and never sent', async () => {
    restore();
    const { projected, envelope } = failedWithEnvelope();
    state().ingestEvent(taskEvent(projected, envelope));
    const seen: unknown[] = [];
    define('acknowledgeTask', async (taskId, _body, options) => {
      options?.onWaiting?.();
      seen.push(managedOrchestrationSelectors.waitingReasonForTask(taskId)(state()) ?? null, state().waitingForEventsByTaskId[taskId] ?? null);
      await state().cancelTask(taskId);
      seen.push(options?.signal?.aborted ?? null);
      options?.beforeSend?.();
      seen.push('sent');
      return {};
    });
    await state().acknowledgeTask('dvr_task_1', 'retry');
    expect(seen).toEqual([null, true, true]);
    expect(state().waitingForEventsByTaskId.dvr_task_1).toBeUndefined();
    expect(managedOrchestrationSelectors.pendingAction('dvr_task_1')(state())).toBeUndefined();
    expect(managedOrchestrationSelectors.actionError('dvr_task_1')(state())).toBeUndefined();
    expect(managedOrchestrationSelectors.resultEnvelope('dvr_task_1')(state())?.action).toBeNull();
    restore();
  });

  test('cancelRecoveryIntent aborts a waiting recovery, and does nothing without one', async () => {
    restore();
    const { projected, envelope } = failedWithEnvelope();
    state().ingestEvent(taskEvent(projected, envelope));
    const before = state();
    state().cancelRecoveryIntent('dvr_task_1');
    expect(state()).toBe(before);
    const seen: unknown[] = [];
    define('acknowledgeTask', async (taskId, _body, options) => {
      options?.onWaiting?.();
      state().cancelRecoveryIntent(taskId);
      seen.push(options?.signal?.aborted ?? null, state().waitingForEventsByTaskId[taskId] ?? null);
      options?.beforeSend?.();
      return {};
    });
    await state().acknowledgeTask('dvr_task_1', 'resume');
    expect(seen).toEqual([true, null]);
    expect(managedOrchestrationSelectors.pendingAction('dvr_task_1')(state())).toBeUndefined();
    expect(managedOrchestrationSelectors.actionError('dvr_task_1')(state())).toBeUndefined();
    restore();
  });

  test('setAutoResume posts the toggle and applies an envelope that carries the new block', async () => {
    restore();
    const { projected, envelope } = failedWithEnvelope();
    const initial: ManagedTaskProjectedEnvelope = { ...envelope, providerResetAt: 9_000, autoResume: autoResumeBlock() };
    state().ingestEvent(taskEvent(projected, initial));
    const requests: unknown[] = [];
    define('setAutoResume', async (taskId, body) => {
      requests.push({ taskId, body });
      return { resultEnvelope: { ...initial, autoResume: autoResumeBlock({ revision: 2, enabled: false, state: 'cancelled', cancelGeneration: 1 }) } };
    });
    const first = state().setAutoResume('dvr_task_1', false);
    expect(managedOrchestrationSelectors.pendingAction('dvr_task_1')(state())).toBe('auto_resume');
    await first;
    expect(requests).toEqual([{ taskId: 'dvr_task_1', body: { rootSessionId: 'ses_root', directory: '/workspace', enabled: false } }]);
    expect(managedOrchestrationSelectors.autoResume('dvr_task_1')(state())).toMatchObject({ revision: 2, enabled: false, state: 'cancelled' });
    define('setAutoResume', async () => ({ resultEnvelope: { ...initial, autoResume: null } }));
    await state().setAutoResume('dvr_task_1', true);
    expect(managedOrchestrationSelectors.actionError('dvr_task_1')(state())).toBe('Managed orchestration response did not match the auto-resume request');
    await state().setAutoResume('dvr_task_missing', true);
    expect(managedOrchestrationSelectors.actionError('dvr_task_missing')(state())).toBe('Managed task result was not found');
    restore();
  });

  test('reset returns the initial state, and a load answered after it is dropped', async () => {
    restore();
    state().ingestEvent(taskEvent(projectedTask(1, 'running')));
    define('getSnapshot', async () => {
      state().reset();
      return { available: true, bridgeReady: true, recoveryWarning: null, tasks: [projectedTask(3, 'running')], resultEnvelopes: [] };
    });
    await state().loadSnapshot();
    expect(state().tasksById).toEqual({});
    expect(state().snapshotStateByScope).toEqual({});
    expect(state().isLoadingSnapshot).toBe(false);
    expect(state().recoveryWarning).toBeNull();
    restore();
  });
});

describe('managed orchestration merge and index rules characterization (C26)', () => {
  test('a root lists its tasks by sequence, then creation time, and keeps the list when an update leaves the order', () => {
    restore();
    state().ingestEvent(taskEvent(projectedTask(1, 'running', { sequence: 3 })));
    state().ingestEvent(taskEvent(projectedTask(2, 'running', { sequence: 1 })));
    state().ingestEvent(taskEvent(projectedTask(3, 'queued', { sequence: 3, createdAt: 900 })));
    expect(state().taskIdsByRootId.ses_root).toEqual(['dvr_task_2', 'dvr_task_3', 'dvr_task_1']);
    const ids = state().taskIdsByRootId.ses_root;
    state().ingestEvent(taskEvent(projectedTask(3, 'starting', { sequence: 3, createdAt: 900 })));
    expect(state().tasksById.dvr_task_3?.status).toBe('starting');
    expect(state().taskIdsByRootId.ses_root).toBe(ids);
    restore();
  });

  test('a status that moves backwards, or a start time that changed, is not merged', () => {
    restore();
    state().ingestEvent(taskEvent(projectedTask(1, 'running')));
    state().ingestEvent(taskEvent(projectedTask(1, 'starting')));
    expect(state().tasksById.dvr_task_1?.status).toBe('running');
    state().ingestEvent(taskEvent(projectedTask(1, 'queued')));
    expect(state().tasksById.dvr_task_1?.status).toBe('running');
    state().ingestEvent(taskEvent(projectedTask(1, 'completed', { startedAt: 2_500 })));
    expect(state().tasksById.dvr_task_1?.status).toBe('running');
    state().ingestEvent(taskEvent(projectedTask(1, 'completed')));
    expect(state().tasksById.dvr_task_1?.status).toBe('completed');
    restore();
  });

  test('a removal event needs the owner, a task id of the scheduler, a scope and a positive sequence', () => {
    restore();
    state().ingestEvent(taskEvent(projectedTask(1, 'running')));
    const removal = { owner: 'devryan', taskId: 'dvr_task_1', rootSessionId: 'ses_root', directory: '/workspace', sequence: 1 };
    for (const properties of [{ ...removal, owner: 'other' }, { ...removal, taskId: 'task_1' }, { ...removal, rootSessionId: '' }, { ...removal, sequence: 0 }, { ...removal, sequence: 1.5 }]) {
      state().ingestEvent({ type: 'devryan:managed-task-removed', properties });
      expect(state().tasksById.dvr_task_1).toBeDefined();
    }
    state().ingestEvent({ type: 'devryan:managed-task-removed', properties: removal });
    expect(state().tasksById.dvr_task_1).toBeUndefined();
    restore();
  });

  test('a task stopped by the host with a resumable result is manual recovery for its child; recovery in place follows the latest attempt only', () => {
    restore();
    const failed = taskRecord(1, 'aborted', { childSessionId: 'ses_child', dispatchCallId: 'call_1' });
    const envelope = createManagedTaskResultEnvelope(failed, { sequence: 1, createdAt: 4_000, resumable: true });
    const stopped = { ...toManagedTaskEvent(failed, envelope).properties.task, stoppedRecoveryAvailable: true };
    state().ingestEvent(taskEvent(stopped, envelope));
    expect(managedOrchestrationSelectors.manualRecoveryTaskIdForChildSession('ses_child')(state())).toBe('dvr_task_1');
    expect(managedOrchestrationSelectors.hasManualRecoveryForRoot('ses_root')(state())).toBe(true);
    const scope = { rootSessionId: 'ses_root', dispatchCallId: 'call_1', childSessionId: 'ses_child', directory: '/workspace' };
    state().ingestEvent(taskEvent(projectedTask(2, 'running', { childSessionId: 'ses_child', dispatchCallId: 'call_1', priorTaskId: 'dvr_task_1', executionKind: 'retry', attempt: 2 })));
    expect(managedOrchestrationSelectors.taskIdForRecovery('dvr_task_1', scope)(state())).toBe('dvr_task_1');
    state().ingestEvent(taskEvent(projectedTask(3, 'running', { childSessionId: 'ses_child', dispatchCallId: 'call_1', priorTaskId: 'dvr_task_2', executionKind: 'retry_in_place', attempt: 3 })));
    expect(managedOrchestrationSelectors.taskIdForRecovery('dvr_task_1', scope)(state())).toBe('dvr_task_3');
    restore();
  });

  test('an acted envelope without an acknowledgement time does not replace the held one; a snapshot that keeps the order keeps the root list', async () => {
    restore();
    const { projected, envelope } = failedWithEnvelope();
    state().ingestEvent(taskEvent(projected, envelope));
    state().ingestEvent(taskEvent(projected, { ...envelope, sequence: 2, action: 'abandon', acknowledgedAt: null }));
    expect(managedOrchestrationSelectors.resultEnvelope('dvr_task_1')(state())?.action).toBeNull();
    state().ingestEvent(taskEvent(projectedTask(2, 'running')));
    const ids = state().taskIdsByRootId.ses_root;
    expect(ids).toEqual(['dvr_task_1', 'dvr_task_2']);
    define('getSnapshot', async () => ({ available: true, bridgeReady: true, recoveryWarning: null, tasks: [projected, projectedTask(2, 'running')], resultEnvelopes: [envelope] }));
    await state().loadSnapshot({ rootSessionId: 'ses_root' });
    expect(state().snapshotError).toBeNull();
    expect(state().taskIdsByRootId.ses_root).toBe(ids);
    restore();
  });

  test('a scoped snapshot drops its root\'s tasks it does not list and leaves the tasks of other roots', async () => {
    restore();
    state().ingestEvent(taskEvent(projectedTask(1, 'running')));
    state().ingestEvent(taskEvent(projectedTask(9, 'running', { rootSessionId: 'ses_other' })));
    define('getSnapshot', async () => ({ available: true, bridgeReady: true, recoveryWarning: null, tasks: [], resultEnvelopes: [] }));
    await state().loadSnapshot({ rootSessionId: 'ses_root' });
    expect(Object.keys(state().tasksById)).toEqual(['dvr_task_9']);
    expect(state().taskIdsByRootId).toEqual({ ses_other: ['dvr_task_9'] });
    restore();
  });

  test('a wave lists the results it awaits sorted by task id', () => {
    restore();
    state().ingestEvent(taskEvent(projectedTask(2, 'failed', { dispatchWaveId: 'dvr_wave_1' })));
    state().ingestEvent(taskEvent(projectedTask(10, 'failed', { dispatchWaveId: 'dvr_wave_1' })));
    const index = managedOrchestrationSelectors.dispatchWaveIndex(state());
    expect(index.awaitingAcknowledgementTaskIdsByWaveId.get('dvr_wave_1')).toEqual(['dvr_task_10', 'dvr_task_2']);
    expect([...index.openWaveIds]).toEqual(['dvr_wave_1']);
    restore();
  });

  test('a retry with the same required checks supersedes its ancestor in the verification selector', () => {
    restore();
    const requiredChecks = [{ name: 'Cards', command: 'bun test cards.test.ts', paths: ['src/cards.tsx'] }];
    const hash = 'a'.repeat(64);
    const verification = (passed: boolean, observedAt: number) => {
      const checks = projectRequiredCheckEvidence(requiredChecks, passed ? [{ name: 'Cards', callId: 'call_check',
        messageId: 'msg_check', exitCode: 0, observedAt, status: 'passed', contentHash: hash }] : [], { Cards: hash });
      return { ...projectRequiredCheckCompletion(checks), checks, observedAt, objectiveId: 'implementation' };
    };
    state().ingestEvent(taskEvent({ ...projectedTask(1, 'completed', { requiredChecks }), verification: verification(false, 10) }));
    expect(managedOrchestrationSelectors.hasIncompleteVerificationForObjective('ses_root', 'implementation')(state())).toBe(true);
    state().ingestEvent(taskEvent({ ...projectedTask(2, 'completed', { requiredChecks, priorTaskId: 'dvr_task_1', executionKind: 'retry', attempt: 2 }), verification: verification(true, 20) }));
    expect(managedOrchestrationSelectors.hasIncompleteVerificationForObjective('ses_root', 'implementation')(state())).toBe(false);
    restore();
  });

  test('acknowledgement answers are checked: the acknowledgement time, the follow-up task, and a fresh key after success', async () => {
    const { projected, envelope } = failedWithEnvelope();
    let made = 0;
    const keys: string[] = [];
    let reply: unknown = null;
    const store = createManagedOrchestrationStore({
      api: {
        async handoff() { throw new Error('not used'); },
        async getSnapshot() { throw new Error('not used'); },
        async getTask() { throw new Error('not used'); },
        async cancelTask() { throw new Error('not used'); },
        async acknowledgeTask(_taskId, body) { keys.push(body.idempotencyKey); return reply; },
        async setAutoResume() { return reply; },
      },
      createIdempotencyKey: () => `key-${made += 1}`,
    });
    store.getState().ingestEvent(taskEvent(projected, envelope));
    reply = { resultEnvelope: { ...envelope, acknowledgedAt: null, action: 'abandon', followUpTaskId: null }, followUpTask: null };
    await store.getState().acknowledgeTask('dvr_task_1', 'abandon');
    expect(store.getState().actionErrorByTaskId.dvr_task_1).toBe('Managed orchestration response did not match the requested result action');
    reply = { resultEnvelope: { ...envelope, acknowledgedAt: 5_000, action: 'abandon', followUpTaskId: 'dvr_task_2' }, followUpTask: null };
    await store.getState().acknowledgeTask('dvr_task_1', 'abandon');
    expect(store.getState().actionErrorByTaskId.dvr_task_1).toBe('Managed orchestration response included an invalid follow-up task');
    reply = { resultEnvelope: { ...envelope, sequence: 2, autoResume: autoResumeBlock() } };
    await store.getState().setAutoResume('dvr_task_1', true);
    expect(store.getState().actionErrorByTaskId.dvr_task_1).toBe('Managed orchestration response did not match the auto-resume request');
    reply = { resultEnvelope: { ...envelope, acknowledgedAt: 5_000, action: 'abandon', followUpTaskId: null }, followUpTask: null };
    await store.getState().acknowledgeTask('dvr_task_1', 'abandon');
    expect(store.getState().resultEnvelopesByTaskId.dvr_task_1?.action).toBe('abandon');
    reply = { resultEnvelope: { ...envelope, sequence: 2, acknowledgedAt: 6_000, action: 'abandon', followUpTaskId: null }, followUpTask: null };
    await store.getState().acknowledgeTask('dvr_task_1', 'abandon');
    expect(keys).toEqual(['key-1', 'key-1', 'key-1', 'key-2']);
  });
});
