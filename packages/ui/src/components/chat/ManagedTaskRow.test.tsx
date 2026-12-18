import React from 'react';
import { afterEach, describe, expect, mock, test } from 'bun:test';
import { renderToStaticMarkup } from 'react-dom/server';
import type { StoreApi } from 'zustand';
import {
  createManagedTaskRecord,
  createManagedTaskResultEnvelope,
  toManagedTaskEvent,
  type ManagedTaskEventRecord,
  type ManagedTaskRecord,
  type ManagedTaskStatus,
  type ManagedTransportRecovery,
} from '@devryan/orchestration-runtime';

import { I18nProvider } from '@/lib/i18n';
import { managedTitleFixture, renderManagedTaskMarkup } from './managedTaskTestFixture';
import type {
  ManagedTaskAutoResume,
  ManagedTaskProjectedEnvelope,
} from '@/lib/orchestrationApi';

mock.module('@/components/ui/ProviderLogo', () => ({
  ProviderLogo: ({ providerId }: { providerId: string }) => React.createElement('img', { src: `/logos/${providerId}.svg` }),
}));
// The connected row reads the child's live status; there is no sync provider in these tests.
// `session-ui-store` (imported by the row) also binds `setActiveSession`, so the
// mock must export it or the store fails to link against the mocked module.
const syncModule = { ...(await import('@/sync/sync-context')) };
mock.module('@/sync/sync-context', () => ({
  ...syncModule,
  useSessionStatus: () => undefined,
  useDirectoryStore: () => managedTitleFixture,
  useSyncResyncSession: () => async () => undefined,
  setActiveSession: () => undefined,
}));
// Static markup cannot receive clicks, so capture the checkbox's change handler instead.
let latestCheckboxChange: ((checked: boolean) => void) | null = null;
mock.module('@/components/ui/checkbox', () => ({
  Checkbox: ({ checked, onChange, disabled, ariaLabel }: {
    checked: boolean;
    onChange: (checked: boolean) => void;
    disabled?: boolean;
    ariaLabel?: string;
  }) => {
    latestCheckboxChange = onChange;
    return React.createElement('button', {
      type: 'button',
      role: 'checkbox',
      'aria-checked': checked ? 'true' : 'false',
      'aria-label': ariaLabel,
      disabled,
    });
  },
}));

// zustand's hook serves `getInitialState()` to the server renderer, so a
// connected row would never see seeded state. Swap the hook for a static
// selector over a real store instance; `getState()` and friends stay real.
const storeModule = { ...(await import('@/stores/useManagedOrchestrationStore')) };
const makeStore = () => storeModule.createManagedOrchestrationStore({
  api: {
    async handoff() { throw new Error('not implemented'); },
    async getSnapshot() { return { available: true, bridgeReady: true, recoveryWarning: null, tasks: [], resultEnvelopes: [] }; },
    async getTask() { throw new Error('not implemented'); },
    async cancelTask() { throw new Error('not implemented'); },
    async acknowledgeTask() { throw new Error('not implemented'); },
    async setAutoResume() { throw new Error('not implemented'); },
  },
});
// Each test makes the store it uses on its first touch, and the hooks only drop it (C26): a store made while the file
// loads, or in a hook, is no object the recorded case made, so a replay of that test alone could not reach it.
type ManagedStore = ReturnType<typeof makeStore>;
let currentStore: ManagedStore | null = null;
const current = () => (currentStore ??= makeStore());
const store: StoreApi<ReturnType<ManagedStore['getState']>> = {
  getState: () => current().getState(),
  getInitialState: () => current().getInitialState(),
  setState: ((...args: Parameters<ManagedStore['setState']>) => current().setState(...args)) as ManagedStore['setState'],
  subscribe: (listener) => current().subscribe(listener),
};
mock.module('@/stores/useManagedOrchestrationStore', () => ({
  ...storeModule,
  useManagedOrchestrationStore: Object.assign(
    <T,>(selector: (state: ReturnType<typeof store.getState>) => T) => selector(store.getState()),
    store,
  ),
}));

const { ManagedTaskRow, ManagedTaskRowView } = await import('./ManagedTaskRow');
const { ManagedTaskList } = await import('./ManagedTaskList');

const record = (
  taskId: string,
  status: ManagedTaskStatus,
  overrides: Partial<ManagedTaskRecord> = {},
): ManagedTaskRecord => ({
  ...createManagedTaskRecord({
    taskId,
    idempotencyKey: taskId,
    rootSessionId: 'ses_root',
    parentTaskId: null,
    directory: '/workspace',
    sequence: 1,
    mode: 'orchestrator',
    providerId: 'github-copilot',
    modelId: 'gpt-4.1',
    agent: 'explorer',
    variant: null,
    label: 'Map the workspace',
    prompt: 'Map it.',
    attempt: 1,
    priorTaskId: null,
    executionKind: 'start',
    createdAt: 1_000,
    timeoutAt: null,
  }),
  status,
  recoverablePreview: status === 'completed' ? 'Finished analysis\n\n**Status:** complete' : '',
  childSessionId: 'ses_child',
  ...(status === 'queued' ? {} : { startedAt: 1_100 }),
  ...(['completed', 'failed', 'aborted', 'interrupted'].includes(status) ? { finishedAt: 2_000 } : {}),
  ...overrides,
});

const autoResumeBlock = (overrides: Partial<ManagedTaskAutoResume> = {}): ManagedTaskAutoResume => ({
  revision: 1,
  enabled: true,
  state: 'scheduled',
  cancelGeneration: 0,
  lineageStartedAt: 2_000,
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

/** A terminal failure of `failureKind` whose envelope is resumable and still unacknowledged. */
const manualRecoveryFailure = (
  failureKind: 'provider_usage_limit' | 'model_unavailable',
  autoResume: ManagedTaskAutoResume | null,
) => {
  const failed = record('dvr_task_limit', 'failed', {
    failureReason: failureKind === 'provider_usage_limit' ? 'usage limit reached' : 'model unavailable',
    partial: true,
    recoverablePreview: 'Partial result',
  });
  const baseEnvelope = createManagedTaskResultEnvelope(failed, {
    sequence: 1,
    createdAt: 2_000,
    resumable: true,
  });
  const envelope: ManagedTaskProjectedEnvelope = { ...baseEnvelope, providerResetAt: 9_000, autoResume };
  const task: ManagedTaskEventRecord = {
    ...toManagedTaskEvent(failed, baseEnvelope).properties.task,
    failureKind,
    agentRetryAvailable: false,
  };
  return { task, envelope };
};

const ingest = (task: ManagedTaskEventRecord, resultEnvelope?: ManagedTaskProjectedEnvelope) => {
  store.getState().ingestEvent({
    type: 'devryan:managed-task',
    properties: {
      owner: 'devryan',
      directory: '/workspace',
      task,
      ...(resultEnvelope ? { resultEnvelope } : {}),
    },
  });
};

const renderView = (element: React.ReactElement) => renderToStaticMarkup(
  <I18nProvider>{element}</I18nProvider>,
);

test('dispatch shows execution status without verification subtitles', () => {
  const verification: NonNullable<ManagedTaskEventRecord['verification']> = {
    objectiveId: 'implementation', ready: false, status: 'failed', observedAt: 2_000,
    remaining: [{ name: 'Focused tests', status: 'failed', reason: 'command_failed' }],
    checks: [{ name: 'Focused tests', kind: 'command', status: 'failed', reason: 'command_failed', evidence: null,
      coverage: { kind: 'declared-files', paths: ['src/cards.tsx'], contentHash: 'a'.repeat(64) } }],
  };
  const renderStatus = (status: ManagedTaskStatus) => renderView(<ManagedTaskRowView
    task={{ ...toManagedTaskEvent(record('dvr_task_verify', status, { firstAssistantPartAt: 1_200 })).properties.task, verification }}
    onOpenChild={() => undefined}
  />);
  const repairing = renderStatus('running');
  expect(repairing).toContain('>Running...</p>');
  expect(repairing).not.toContain('>Failed</p>');
  const terminal = renderStatus('completed');
  expect(terminal).toContain('>Complete</p>');
  expect(terminal).not.toContain('data-task-verification');
  expect(terminal).not.toContain('Checks failed');
  expect(terminal).not.toContain('>Failed</p>');
  for (const html of [repairing, terminal]) {
    expect(html).toContain('Map the Workspace');
    expect(html).toContain('Open Subtask');
    expect(html).not.toContain('Focused tests');
    expect(html).not.toContain('Waive');
    expect(html).not.toContain('Verification incomplete');
  }
  const skipped = renderView(<ManagedTaskRowView
    task={{ ...toManagedTaskEvent(record('dvr_task_skipped', 'completed')).properties.task,
      verification: { ...verification, ready: true, status: 'skipped', remaining: [],
        checks: verification.checks.map(check => ({ ...check, status: 'skipped', reason: 'environment_unavailable' })) } }}
    onOpenChild={() => undefined}
  />);
  expect(skipped).toContain('>Complete</p>');
  expect(skipped).not.toContain('>Failed</p>');
  expect(skipped).not.toContain('Passed');
  expect(skipped).not.toContain('Focused tests');
  expect(skipped).not.toContain('Waive');
  expect(skipped).not.toContain('Verification skipped');
  expect(skipped).not.toContain('data-task-verification');
});

for (const [status, reason, expected] of [
  ['pending', 'check_not_observed', 'Verification pending'],
  ['pending', 'content_changed_or_check_incomplete', 'Checks need rerunning'],
  ['blocked', 'required_evidence_unavailable', 'Verification blocked'],
  ['passed', 'observed_exit_zero_for_current_content', 'Verified'],
] as const) test(`completed dispatch omits ${expected.toLowerCase()} and preserves its execution outcome`, () => {
  const check: NonNullable<ManagedTaskEventRecord['verification']>['checks'][number] = {
    name: 'Focused tests', kind: 'command', status, reason, evidence: null,
    coverage: { kind: 'declared-files', paths: ['src/cards.tsx'], contentHash: 'a'.repeat(64) },
  };
  const html = renderView(<ManagedTaskRowView
    task={{ ...toManagedTaskEvent(record('dvr_task_verification', 'completed')).properties.task,
      verification: { objectiveId: 'implementation', ready: status === 'passed', status, observedAt: 2_000,
        checks: [check], remaining: status === 'passed' ? [] : [{ name: check.name, status, reason }] } }}
    onOpenChild={() => undefined}
  />);
  expect(html).toContain('>Complete</p>');
  expect(html).not.toContain(expected);
  expect(html).not.toContain('data-task-verification');
  expect(html).not.toContain('>Failed</p>');
});

for (const [status, partial, label] of [
  ['failed', true, 'Error'],
  ['interrupted', true, 'Error'],
  ['completed', true, 'Result needs review'],
] as const) test(`dispatch preserves ${status} execution with partial=${partial}`, () => {
  const task = toManagedTaskEvent(record('dvr_task_execution_outcome', status, { partial })).properties.task;
  const html = renderView(<ManagedTaskRowView task={task} onOpenChild={() => undefined} />);
  expect(html).toContain(`>${label}</p>`);
  expect(html).not.toContain('>Complete</p>');
});

const transportRecovery: ManagedTransportRecovery = {
  revision: 3, phase: 'exhausted', kind: 'connection_failure', sameModelAttempts: 1, backupAttempts: 0,
  failedMessageId: 'msg_failed', failedUserMessageId: 'msg_user', recoveryMessageId: 'msg_recovery',
  eventId: 'evt_failed', reservedAt: 1_000, submittedAt: 1_100,
};

test('a queued dependency hold explains the prerequisite instead of claiming execution started', () => {
  const html = renderView(<ManagedTaskRowView
    task={toManagedTaskEvent(record('dvr_task_prerequisites', 'queued', {
      waitingReason: { kind: 'prerequisites', activeCount: 1, limit: null, since: 1_500 },
    })).properties.task}
    onOpenChild={() => undefined}
  />);
  expect(html).toContain('Waiting for prerequisite checks');
  expect(html).not.toContain('>Running');
  expect(html).not.toContain('>Failed');
});

test('connection recovery shows a backup control without claiming a usage limit', () => {
  const failed = record('dvr_task_transport', 'failed', {
    failureReason: 'Connection closed mid-response', transportRecovery,
  });
  const envelope = {
    ...createManagedTaskResultEnvelope(failed, { sequence: 1, createdAt: 2_000, resumable: true }),
    autoResume: autoResumeBlock({ trigger: 'provider_transport', resetAt: null, resetSource: null }),
  };
  const html = renderView(<ManagedTaskRowView
    task={toManagedTaskEvent(failed, envelope).properties.task}
    resultEnvelope={envelope} onOpenChild={() => undefined} onRetryInPlace={async () => undefined}
    onAutoResumeChange={async () => undefined}
  />);
  expect(html).toContain('The model connection was interrupted');
  expect(html).toContain('Automatically switch to the configured backup');
  expect(html).not.toContain('Limit Lifts');
  expect(html).not.toContain('usage limit');
});

test('connection backup completion shows the recovered model and thinking', () => {
  const { envelope } = manualRecoveryFailure('provider_usage_limit', autoResumeBlock({
    trigger: 'provider_transport', state: 'succeeded', lastAttemptTaskId: 'dvr_task_backup',
  }));
  const backup = toManagedTaskEvent(record('dvr_task_backup', 'completed', {
    priorTaskId: envelope.taskId, executionKind: 'retry_in_place',
    transportRecovery: { ...transportRecovery, phase: 'recovered', backupAttempts: 1 },
  })).properties.task;
  const html = renderView(<ManagedTaskRowView task={backup} priorEnvelope={envelope} onOpenChild={() => undefined} />);
  expect(html).toContain('Recovered with gpt-4.1 · Default');
  expect(html).not.toContain('after the usage limit');
});

for (const [recoverablePreview, label] of [
  ['No tools could execute.\n\n**Status:** blocked', 'Child reports blocked'],
  ['**Status:** blocked\n\nReason: execution unavailable', 'Result needs review'],
]) test(`completed transport preserves reported result uncertainty: ${recoverablePreview}`, () => {
  const task = toManagedTaskEvent(record('dvr_task_blocked', 'completed', {
    recoverablePreview, transportRecovery: { ...transportRecovery, phase: 'recovered', backupAttempts: 1 },
  })).properties.task;
  const html = renderView(<ManagedTaskRowView task={task} onOpenChild={() => undefined} />);
  expect(html).toContain(label);
  expect(html).not.toContain('Recovered with');
  expect(html).not.toContain('>Complete<');
});

for (const recoverablePreview of ['Implemented the change without a terminal marker.', 'Done.\n\n**Status:** Complete.', `${'Long retained output. '.repeat(2_900)}`]) {
  test(`a completed result without a reported marker stays complete (${recoverablePreview.length} chars)`, () => {
    const task = toManagedTaskEvent(record('dvr_task_unmarked', 'completed', {
      recoverablePreview, transportRecovery: { ...transportRecovery, phase: 'recovered', backupAttempts: 1 },
    })).properties.task;
    const html = renderView(<ManagedTaskRowView task={task} onOpenChild={() => undefined} />);
    expect(html).not.toContain('Result needs review');
    expect(html).not.toContain('Child reports blocked');
    expect(html).toContain('Recovered with');
  });
}

test('an unavailable backup keeps a clear manual recovery action', () => {
  const failed = record('dvr_task_no_backup', 'failed', { failureReason: 'Connection closed mid-response', transportRecovery });
  const envelope = {
    ...createManagedTaskResultEnvelope(failed, { sequence: 1, createdAt: 2_000, resumable: true }),
    autoResume: autoResumeBlock({ trigger: 'provider_transport', state: 'exhausted', reason: 'backup_unavailable' }),
  };
  const html = renderView(<ManagedTaskRowView
    task={toManagedTaskEvent(failed, envelope).properties.task} resultEnvelope={envelope}
    onOpenChild={() => undefined} onRetryInPlace={async () => undefined}
  />);
  expect(html).toContain('No distinct, available backup model is configured');
  expect(html).toContain('Try Again');
});

afterEach(() => {
  latestCheckboxChange = null;
  currentStore = null;
});

describe('ManagedTaskRow', () => {
  test('a historical failed dispatch renders its retained sixth attempt after original and intermediate tasks are pruned', async () => {
    const active = record('dvr_task_six', 'running', {
      sequence: 6, attempt: 6, priorTaskId: 'dvr_task_pruned', executionKind: 'retry_in_place',
      dispatchCallId: 'call_original', modelId: 'deepseek-v4-flash',
    });
    ingest(toManagedTaskEvent(active).properties.task);
    const render = () => renderManagedTaskMarkup(<I18nProvider><ManagedTaskList
      rootSessionId="ses_root" taskIds={['dvr_task_original']}
      fallbackTasks={[{ partId: 'part_original', taskId: 'dvr_task_original', dispatchCallId: 'call_original', agent: 'explorer',
        label: 'Map the workspace', status: 'failed', childSessionId: 'ses_child', directory: '/workspace' }]}
    /></I18nProvider>);
    const runningMarkup = await render();
    expect(runningMarkup).toContain('data-managed-task-id="dvr_task_six"');
    expect(runningMarkup).toContain('Running...');
    expect(runningMarkup).not.toContain('data-managed-task-fallback-id');
    expect(runningMarkup).not.toContain('>Error<');
    expect(runningMarkup).toContain('deepseek-v4-flash · ');
    ingest(toManagedTaskEvent({ ...active, status: 'completed', finishedAt: 3_000, recoverablePreview: '**Status:** complete' }).properties.task);
    const completedMarkup = await render();
    expect(completedMarkup).toContain('Complete');
    expect(completedMarkup).not.toContain('>Error<');
  });
  test('shows Starting model… between the child prompt and the first assistant part', () => {
    const running = toManagedTaskEvent(record('dvr_task_run', 'running')).properties.task;

    const starting = renderView(
      <ManagedTaskRowView
        task={{ ...running, childPromptedAt: 1_200, firstAssistantPartAt: null }}
        onOpenChild={() => undefined}
      />,
    );
    expect(starting).toContain('Starting model…');
    expect(starting).not.toContain('Running...');

    const streaming = renderView(
      <ManagedTaskRowView
        task={{ ...running, childPromptedAt: 1_200, firstAssistantPartAt: 1_500 }}
        onOpenChild={() => undefined}
      />,
    );
    expect(streaming).toContain('Running...');
    expect(streaming).not.toContain('Starting model…');

    const legacy = renderView(<ManagedTaskRowView task={running} onOpenChild={() => undefined} />);
    expect(legacy).toContain('Running...');
  });

  test('shows real activity before prompt acceptance, while terminal and queued states retain precedence', () => {
    for (const [status, label] of [
      ['starting', 'Running...'], ['completed', 'Complete'], ['failed', 'Error'], ['queued', 'Queued'],
    ] as const) {
      const task = toManagedTaskEvent(record('dvr_task_early', status)).properties.task;
      expect(renderView(<ManagedTaskRowView
        task={{ ...task, childPromptedAt: null, firstAssistantPartAt: 0 }} onOpenChild={() => undefined}
      />)).toContain(label);
    }
  });

  test('routes recovery controls to the latest failed attempt from an older dispatch row', () => {
    const original = record('dvr_task_original', 'failed', { dispatchCallId: 'call_original', failureReason: 'usage limit reached' });
    const current = record('dvr_task_current', 'failed', {
      sequence: 6, attempt: 6, priorTaskId: 'dvr_task_pruned', executionKind: 'retry_in_place',
      dispatchCallId: 'call_original', failureReason: 'usage limit reached',
    });
    const envelope = createManagedTaskResultEnvelope(current, { sequence: 6, createdAt: 2_000, resumable: true });
    ingest(toManagedTaskEvent(original).properties.task);
    ingest(toManagedTaskEvent(current, envelope).properties.task, envelope);
    const calls: Array<[string, boolean]> = [];
    store.setState({ setAutoResume: async (taskId: string, enabled: boolean) => { calls.push([taskId, enabled]); } });
    const html = renderView(<ManagedTaskRow taskId="dvr_task_original" />);
    expect(html).toContain('data-managed-task-id="dvr_task_current"');
    expect(html).toContain('Try Again');
    expect(html).toContain('>Error<');
    latestCheckboxChange?.(true);
    expect(calls).toEqual([['dvr_task_current', true]]);
  });

  test('announces the automatic continuation on the attempt the prior envelope launched', () => {
    const { envelope } = manualRecoveryFailure('provider_usage_limit', autoResumeBlock({
      revision: 3,
      state: 'attempting',
      attemptCount: 1,
      lastAttemptTaskId: 'dvr_task_backup',
    }));
    const backup = toManagedTaskEvent(record('dvr_task_backup', 'running', {
      providerId: 'anthropic',
      modelId: 'claude-sonnet-5',
      variant: 'high',
      attempt: 2,
      priorTaskId: 'dvr_task_limit',
      executionKind: 'retry_in_place',
      createdAt: 3_000,
    })).properties.task;

    const continued = renderView(
      <ManagedTaskRowView task={backup} priorEnvelope={envelope} onOpenChild={() => undefined} />,
    );
    expect(continued).toContain('Continued on claude-sonnet-5');
    expect(continued).not.toContain('anthropic / claude-sonnet-5');
    expect(continued).toContain('after the usage limit');
    expect(continued).toContain('role="status"');

    const unrelated = renderView(
      <ManagedTaskRowView
        task={backup}
        priorEnvelope={{ ...envelope, autoResume: autoResumeBlock({ lastAttemptTaskId: 'dvr_task_other' }) }}
        onOpenChild={() => undefined}
      />,
    );
    expect(unrelated).not.toContain('after the usage limit');
  });

  test('renders a follow-up on its own when its prior task was compacted away', () => {
    const orphan = toManagedTaskEvent(record('dvr_task_orphan', 'running', {
      attempt: 2,
      priorTaskId: 'dvr_task_gone',
      executionKind: 'retry_in_place',
      createdAt: 3_000,
    })).properties.task;
    ingest(orphan);
    expect(store.getState().tasksById.dvr_task_orphan).toBeDefined();

    const html = renderView(<ManagedTaskRow taskId="dvr_task_orphan" />);

    expect(html).toContain('Map the Workspace');
    expect(html).toContain('Running...');
    expect(html).not.toContain('after the usage limit');
    expect(html.match(/ · /g)?.length).toBe(1);
  });

  test('renders the auto-resume box from the envelope and toggles it through the store', () => {
    const { task, envelope } = manualRecoveryFailure('provider_usage_limit', autoResumeBlock());
    ingest(task, envelope);
    expect(store.getState().resultEnvelopesByTaskId.dvr_task_limit?.autoResume?.enabled).toBe(true);
    const calls: Array<[string, boolean]> = [];
    store.setState({
      setAutoResume: async (taskId: string, enabled: boolean) => { calls.push([taskId, enabled]); },
    });

    const html = renderView(<ManagedTaskRow taskId="dvr_task_limit" />);

    expect(html).toContain('Auto-Resume When the Limit Lifts');
    expect(html).toContain('aria-checked="true"');
    expect(html).toContain('Try Again');
    expect(latestCheckboxChange).not.toBeNull();

    latestCheckboxChange?.(false);
    expect(calls).toEqual([['dvr_task_limit', false]]);
  });

  test('renders the box unchecked and off when the host sent no auto-resume block', () => {
    const { task, envelope } = manualRecoveryFailure('provider_usage_limit', null);

    const html = renderView(
      <ManagedTaskRowView
        task={task}
        resultEnvelope={envelope}
        onRetryInPlace={() => undefined}
        onAutoResumeChange={() => undefined}
        onOpenChild={() => undefined}
      />,
    );

    expect(html).toContain('aria-checked="false"');
    expect(html).toContain('Auto-resume off');
    expect(html).toContain('Try Again');
  });

  test('does not offer auto-resume for manual recoveries that are not usage limits', () => {
    const { task, envelope } = manualRecoveryFailure('model_unavailable', autoResumeBlock());

    const html = renderView(
      <ManagedTaskRowView
        task={task}
        resultEnvelope={envelope}
        onRetryInPlace={() => undefined}
        onAutoResumeChange={() => undefined}
        onOpenChild={() => undefined}
      />,
    );

    expect(html).toContain('Try Again');
    expect(html).not.toContain('Auto-Resume');
    expect(html).not.toContain('role="checkbox"');
  });
});

 test('user stopped tasks offer explicit model recovery and stay stopped during independent child work', () => {
  const stopped = record('dvr_task_stopped', 'aborted', { terminationIntent: 'user_stopped', failureReason: 'Stopped by the user' });
  const envelope = createManagedTaskResultEnvelope(stopped, { sequence: 1, createdAt: 2000, resumable: true });
  const task = toManagedTaskEvent(stopped, envelope).properties.task;
  const html = renderView(<ManagedTaskRowView task={task} onOpenChild={() => undefined} resultEnvelope={envelope} onRetryInPlace={() => undefined} />);
  expect(html).toContain('Stopped by you');
  expect(html).toContain('Resume as Task');
  expect(html).not.toContain('>Error<');
  expect(html).not.toContain('>Running');
  const active = renderView(<ManagedTaskRowView task={task} onOpenChild={() => undefined} resultEnvelope={envelope} childActive onRetryInPlace={() => undefined} />);
  expect(active).toContain('Stopped by you');
  expect(active).not.toContain('>Running');
  expect(active).not.toContain('Resume as Task');
});

test('a user stop keeps Dismiss beside Resume as Task and names the last model, not a failed one', () => {
  const stopped = record('dvr_task_stopped', 'aborted', { terminationIntent: 'user_stopped', failureReason: 'Stopped by the user' });
  const envelope = createManagedTaskResultEnvelope(stopped, { sequence: 1, createdAt: 2000, resumable: true });
  const task = toManagedTaskEvent(stopped, envelope).properties.task;
  const html = renderView(<ManagedTaskRowView task={task} onOpenChild={() => undefined} resultEnvelope={envelope}
    onRetryInPlace={() => undefined} onDismissStopped={() => undefined} />);
  const panel = html.slice(html.indexOf('aria-label="Stopped by you"'));
  expect(panel).toContain('Dismiss Stopped Task');
  expect(panel.indexOf('Dismiss Stopped Task')).toBeLessThan(panel.indexOf('Resume as Task'));
  expect(html.match(/Dismiss Stopped Task/g)).toHaveLength(1);
  expect(html).toContain('Last model: github-copilot / gpt-4.1');
  expect(html).not.toContain('Failed model');
  expect(html).toContain('Open Subtask');

  const active = renderView(<ManagedTaskRowView task={task} onOpenChild={() => undefined} resultEnvelope={envelope} childActive
    onRetryInPlace={() => undefined} onDismissStopped={() => undefined} />);
  expect(active).not.toContain('Model Recovery');
  expect(active.match(/Dismiss Stopped Task/g)).toHaveLength(1);
});

test('a user stop is not presented as Model Recovery', () => {
  const stopped = record('dvr_task_stopped', 'aborted', { terminationIntent: 'user_stopped', failureReason: 'Stopped by the user' });
  const envelope = createManagedTaskResultEnvelope(stopped, { sequence: 1, createdAt: 2000, resumable: true });
  const task = toManagedTaskEvent(stopped, envelope).properties.task;
  const html = renderView(<ManagedTaskRowView task={task} onOpenChild={() => undefined} resultEnvelope={envelope}
    onRetryInPlace={() => undefined} onDismissStopped={() => undefined} />);
  expect(html).toContain('aria-label="Stopped by you"');
  expect(html).toContain('You stopped this subtask.');
  expect(html).not.toContain('Model Recovery');
  expect(html).not.toContain('Choose a model');
  expect(html).not.toContain('role="alert"');
  // The last model is the default; choosing another is a secondary control.
  expect(html).toContain('Change Model');
  expect(html).not.toContain('aria-haspopup');
});

test('a provider failure still shows Model Recovery, not the stopped panel', () => {
  const { task, envelope } = manualRecoveryFailure('provider_usage_limit', null);
  const html = renderView(<ManagedTaskRowView task={task} resultEnvelope={envelope} onRetryInPlace={() => undefined} onOpenChild={() => undefined} />);
  expect(html).toContain('aria-label="Model Recovery"');
  expect(html).toContain('Choose a model to continue this subtask');
  expect(html).toContain('Try Again');
  expect(html).not.toContain('Stopped by you');
  expect(html).not.toContain('Resume as Task');
});

test('the session surface renders its own card without linking to the session it is in', () => {
  const stopped = record('dvr_task_stopped', 'aborted', { terminationIntent: 'user_stopped', failureReason: 'Stopped by the user' });
  const envelope = createManagedTaskResultEnvelope(stopped, { sequence: 1, createdAt: 2000, resumable: true });
  const task = toManagedTaskEvent(stopped, envelope).properties.task;
  const html = renderView(<ManagedTaskRowView task={task} surface="session" onOpenChild={() => undefined} resultEnvelope={envelope}
    onRetryInPlace={() => undefined} onDismissStopped={() => undefined} />);
  expect(html).toContain('chat-message-column');
  expect(html).toContain('rounded-xl');
  expect(html).not.toContain('Open Subtask');
  expect(html).toContain('Resume as Task');
});

test('a provider failure still names the failed model', () => {
  const { task, envelope } = manualRecoveryFailure('model_unavailable', null);
  const html = renderView(<ManagedTaskRowView task={task} resultEnvelope={envelope} onRetryInPlace={() => undefined} onOpenChild={() => undefined} />);
  expect(html).toContain('Failed model: github-copilot / gpt-4.1');
  expect(html).not.toContain('Last model');
});


test('runtime admission failures explain repair without claiming a connection interruption', () => {
  const failed = record('dvr_task_capability', 'failed', {
    failureReason: 'admission.prompt: the native permission action for tool todoread is unavailable',
  });
  const html = renderView(<ManagedTaskRowView task={toManagedTaskEvent(failed).properties.task} onOpenChild={() => undefined} />);
  expect(html).toContain('required tool permission is unavailable');
  expect(html).toContain('Repair or update the runtime');
  expect(html).not.toContain('model connection was interrupted');
});
