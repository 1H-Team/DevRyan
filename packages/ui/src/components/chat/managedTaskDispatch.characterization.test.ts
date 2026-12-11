// Characterization tests of the Agent Dispatch projections (C29, decision
// CD5): they pin what the managed task list test leaves out of the pure
// module, called directly: the fallback rows read from tool output and their
// validation, pending and failed starts with their error text (whitespace,
// the permission rules tail, a known execution code, the 240-unit cut), tool
// names the classifier normalizes, and wave placement through isWaveActive
// and getWaveAwaitingTaskIds with closing dispositions.
import { describe, expect, test } from 'bun:test'
import type { Part } from '@opencode-ai/sdk/v2'

import {
  resolveManagedTaskDispatch,
  resolveManagedTaskFallbacks,
  resolveManagedTaskTurnProjection,
} from './managedTaskDispatch'

const tool = (id: string, state: Record<string, unknown>, extra: Record<string, unknown> = {}) => ({
  id,
  type: 'tool',
  tool: 'devryan_task',
  ...extra,
  state,
})

const task = (overrides: Record<string, unknown> = {}) => ({
  taskId: 'dvr_task_a',
  dispatchCallId: 'call-a',
  agent: 'explorer',
  label: 'inspect',
  status: 'running',
  childSessionId: 'ses_a',
  directory: '/w',
  ...overrides,
})

describe('resolveManagedTaskFallbacks', () => {
  test('keeps the latest valid row per task id from output and follow-up tasks, trimmed', () => {
    const parts = [
      tool('p1', { input: { action: 'start' }, output: JSON.stringify({ task: task({ label: '  first  ', dispatchCallId: ' call-a ' }) }) }),
      tool('p2', { input: { action: 'retry' }, output: { followUpTask: { task: task({ taskId: 'dvr_task_b', dispatchCallId: null, childSessionId: null }) } } }),
      tool('p3', { input: { action: 'status' }, output: JSON.stringify({ task: task({ status: 'completed', label: 'second' }) }) }),
      tool('p4', { output: '' }),
      tool('p5', { output: 'not json' }),
      tool('p6', { output: '[1]' }),
      tool('p7', { output: { task: task({ taskId: 'task_x' }) } }),
      tool('p8', { output: { task: task({ taskId: 'dvr_task_c', status: 'paused' }) } }),
      tool('p9', { output: { task: task({ taskId: 'dvr_task_d', dispatchCallId: 7 }) } }),
      tool('p10', { output: { task: task({ taskId: 'dvr_task_e', childSessionId: undefined }) } }),
      tool('p11', { output: { task: task({ taskId: 'dvr_task_f', directory: '  ' }) } }),
      tool('p12', { output: { task: task({ taskId: 'dvr_task_g', dispatchCallId: '' }) } }),
      { id: 'p13', type: 'tool', tool: 'bash', state: { output: { task: task({ taskId: 'dvr_task_h' }) } } },
      { id: 'p14', type: 'text', text: 'narration' },
      tool('p15', { output: { task: task({ taskId: 'dvr_task_i' }) } }, { tool: 'DevryanTask' }),
      tool('p16', { output: { task: task({ taskId: 'dvr_task_j' }) } }, { tool: 'functions.devryan_task:3' }),
      tool('p17', { output: { task: task({ taskId: 'dvr_task_k', dispatchCallId: undefined }) } }),
    ] as unknown as Part[]
    expect(resolveManagedTaskFallbacks(parts)).toEqual([
      { partId: 'p3', taskId: 'dvr_task_a', dispatchCallId: 'call-a', agent: 'explorer', label: 'second', status: 'completed', childSessionId: 'ses_a', directory: '/w' },
      { partId: 'p2', taskId: 'dvr_task_b', dispatchCallId: null, agent: 'explorer', label: 'inspect', status: 'running', childSessionId: null, directory: '/w' },
      { partId: 'p12', taskId: 'dvr_task_g', dispatchCallId: null, agent: 'explorer', label: 'inspect', status: 'running', childSessionId: 'ses_a', directory: '/w' },
      { partId: 'p15', taskId: 'dvr_task_i', dispatchCallId: 'call-a', agent: 'explorer', label: 'inspect', status: 'running', childSessionId: 'ses_a', directory: '/w' },
      { partId: 'p16', taskId: 'dvr_task_j', dispatchCallId: 'call-a', agent: 'explorer', label: 'inspect', status: 'running', childSessionId: 'ses_a', directory: '/w' },
      { partId: 'p17', taskId: 'dvr_task_k', dispatchCallId: null, agent: 'explorer', label: 'inspect', status: 'running', childSessionId: 'ses_a', directory: '/w' },
    ])
  })
})

describe('resolveManagedTaskDispatch', () => {
  test('pending and failed starts become rows; other statuses and actions do not', () => {
    const longError = `${'x'.repeat(250)}`
    const parts = [
      tool('s1', { status: 'pending', input: { action: 'start' } }, { callID: ' call-1 ' }),
      tool('s2', { status: 'running', input: { action: 'start', agent: 'designer', label: 'layout' } }),
      tool('s3', { status: 'Timed_Out', input: { action: 'start', agent: 'fixer' }, error: '  spaced\n\terror   text  ' }, { callID: 'call-3' }),
      tool('s4', { status: 'error', input: { action: 'start' }, error: { message: 'denied  Here are some of the relevant rules: a, b' } }),
      tool('s5', { status: 'failed', input: { action: 'start' }, error: 'boom: workspace_changing while preparing' }),
      tool('s6', { status: 'canceled', input: { action: 'start' }, error: 'execution_owner_lost cleanup unconfirmed' }),
      tool('s7', { status: 'aborted', input: { action: 'start' }, error: longError }),
      tool('s8', { status: 'cancelled', input: { action: 'start' }, error: { message: 7 } }),
      tool('s9', { status: 'completed', input: { action: 'start' } }),
      tool('s10', { status: 'pending', input: { action: 'retry' } }),
      tool('s11', { status: 'pending', input: { action: 'frobnicate' } }),
      { id: 'r1', type: 'reasoning', text: 'kept: an unknown managed action keeps reasoning' },
    ] as unknown as Part[]
    const presentation = resolveManagedTaskDispatch(parts)
    expect(presentation.taskIds).toEqual([])
    expect(presentation.contentParts.map((part) => part.id)).toEqual(['r1'])
    expect(presentation.pendingDispatches).toEqual([
      { partId: 's1', dispatchCallId: 'call-1', agent: 'agent', label: 'Managed agent task', status: 'preparing' },
      { partId: 's2', dispatchCallId: null, agent: 'designer', label: 'layout', status: 'preparing' },
      { partId: 's3', dispatchCallId: 'call-3', agent: 'fixer', label: 'Managed fixer task', status: 'error', errorMessage: 'spaced error text' },
      { partId: 's4', dispatchCallId: null, agent: 'agent', label: 'Managed agent task', status: 'error', errorMessage: 'denied' },
      { partId: 's5', dispatchCallId: null, agent: 'agent', label: 'Managed agent task', status: 'error', errorMessage: 'Workspace files kept changing during preparation. Pause the writer and retry the subtask. (workspace_changing)' },
      { partId: 's6', dispatchCallId: null, agent: 'agent', label: 'Managed agent task', status: 'error', errorMessage: 'Execution could not start and cleanup is still unconfirmed. Wait for recovery before retrying. (execution_owner_lost)' },
      { partId: 's7', dispatchCallId: null, agent: 'agent', label: 'Managed agent task', status: 'error', errorMessage: 'x'.repeat(240) },
      { partId: 's8', dispatchCallId: null, agent: 'agent', label: 'Managed agent task', status: 'error', errorMessage: '' },
    ])
  })

  test('control-only messages drop reasoning; duplicate task ids are kept once', () => {
    const start = (id: string, taskId: string) => tool(id, { input: { action: 'start' }, output: { task: { taskId } } })
    const control = resolveManagedTaskDispatch([
      { id: 'r', type: 'reasoning', text: 'polling' },
      tool('w', { input: { action: 'status' } }),
      { id: 't', type: 'text', text: 'visible' },
    ] as unknown as Part[])
    expect(control.contentParts.map((part) => part.id)).toEqual(['t'])
    const mixed = resolveManagedTaskDispatch([
      { id: 'r', type: 'reasoning', text: 'kept' },
      start('a', 'dvr_task_1'),
      start('b', 'dvr_task_1'),
      tool('c', { input: { action: 'start' }, output: { task: { taskId: 'other_1' } } }),
      tool('d', { input: { action: 'retry' }, output: { followUpTask: { task: { taskId: 'dvr_task_2' } } } }),
      tool('e', { input: { action: 'retry' }, output: { followUpTask: { taskId: 'dvr_task_3' } } }),
      tool('f', { input: { action: 'cancel' } }),
    ] as unknown as Part[])
    expect(mixed).toEqual({ contentParts: [{ id: 'r', type: 'reasoning', text: 'kept' }] as unknown as Part[], taskIds: ['dvr_task_1', 'dvr_task_2'], pendingDispatches: [] })
  })
})

describe('resolveManagedTaskTurnProjection', () => {
  const start = (id: string, callID: string, taskId?: string, status = 'completed') => tool(id, {
    status,
    input: { action: 'start', agent: 'explorer', label: id },
    ...(taskId ? { output: JSON.stringify({ task: task({ taskId, dispatchCallId: callID, label: id }) }) } : {}),
  }, { callID })

  test('a provisional start joins an active wave, or one whose awaited results are not disposed of', () => {
    const messages = [
      { messageId: 'm1', parts: [start('a', 'call-a', 'dvr_task_a')] },
      { messageId: 'm2', parts: [tool('cont', { status: 'completed', input: { action: 'continue', task_id: ' dvr_task_a ' } })] },
      { messageId: 'm3', parts: [start('b', 'call-b', undefined, 'running')] },
      { messageId: 'm1', parts: [start('c', 'call-c', undefined, 'pending')] },
    ] as unknown as Parameters<typeof resolveManagedTaskTurnProjection>[0]
    const waves: Record<string, string> = { dvr_task_a: 'dvr_wave_1' }
    const calls: string[] = []
    const awaited = (ids: string[]) => resolveManagedTaskTurnProjection(messages, {
      getTaskWaveId: (taskId) => { calls.push(`task:${taskId}`); return waves[taskId] },
      isWaveActive: (waveId) => { calls.push(`active:${waveId}`); return false },
      getWaveAwaitingTaskIds: (waveId) => { calls.push(`awaiting:${waveId}`); return ids },
      isWaveOpen: () => { calls.push('legacy'); return true },
    })
    // The wave's only awaited task has a continue in the transcript: the wave closes, so b opens a card at m3.
    expect(awaited(['dvr_task_a']).map((projection) => [projection.ownerMessageId, projection.waveId, projection.taskIds, projection.pendingDispatches.map((row) => row.partId)])).toEqual([
      ['m1', 'dvr_wave_1', ['dvr_task_a'], ['c']],
      ['m3', null, [], ['b']],
    ])
    expect(calls).toEqual(['task:dvr_task_a', 'active:dvr_wave_1', 'awaiting:dvr_wave_1', 'active:dvr_wave_1', 'awaiting:dvr_wave_1'])
    calls.length = 0
    // Another awaited task without a disposition keeps the wave open: b joins it at m1.
    expect(awaited(['dvr_task_a', 'dvr_task_z']).map((projection) => [projection.ownerMessageId, projection.waveId, projection.pendingDispatches.map((row) => row.partId)])).toEqual([
      ['m1', 'dvr_wave_1', ['c', 'b']],
    ])
  })

  test('a stored wave by dispatch call is authoritative, and authoritative output retires the provisional row', () => {
    const messages = [
      { messageId: 'm1', parts: [start('a', 'call-a', undefined, 'running')] },
      { messageId: 'm2', parts: [start('b', 'call-b', undefined, 'running'), start('x', 'call-x', undefined, 'pending')] },
      { messageId: 'm3', parts: [tool('out', { status: 'completed', input: { action: 'status' }, output: { task: task({ taskId: 'dvr_task_a', dispatchCallId: 'call-a' }) } })] },
    ] as unknown as Parameters<typeof resolveManagedTaskTurnProjection>[0]
    const projections = resolveManagedTaskTurnProjection(messages, {
      getTaskWaveId: () => 'dvr_wave_9',
      getDispatchCallWaveId: (callId) => (callId === 'call-b' ? 'dvr_wave_9' : callId === 'call-x' ? 'wave_bad' : undefined),
    })
    expect(projections).toEqual([{
      ownerMessageId: 'm1',
      waveId: 'dvr_wave_9',
      taskIds: ['dvr_task_a'],
      pendingDispatches: [
        { partId: 'b', dispatchCallId: 'call-b', agent: 'explorer', label: 'b', status: 'preparing' },
      ],
      fallbackTasks: [
        { partId: 'out', taskId: 'dvr_task_a', dispatchCallId: 'call-a', agent: 'explorer', label: 'inspect', status: 'running', childSessionId: 'ses_a', directory: '/w' },
      ],
    }, {
      ownerMessageId: 'm2',
      waveId: null,
      taskIds: [],
      pendingDispatches: [
        { partId: 'x', dispatchCallId: 'call-x', agent: 'explorer', label: 'x', status: 'preparing' },
      ],
      fallbackTasks: [],
    }])
  })

  test('a resume keeps the wave open, and a part seen in two messages is placed once', () => {
    const shared = start('p', 'call-p', undefined, 'running')
    const messages = [
      { messageId: 'm1', parts: [start('a', 'call-a', 'dvr_task_a')] },
      { messageId: 'm2', parts: [tool('res', { status: 'running', input: { action: 'resume', task_id: 'dvr_task_a' } }), shared] },
      { messageId: 'm3', parts: [shared] },
    ] as unknown as Parameters<typeof resolveManagedTaskTurnProjection>[0]
    const projections = resolveManagedTaskTurnProjection(messages, {
      getTaskWaveId: () => 'dvr_wave_1',
      isWaveActive: () => false,
      getWaveAwaitingTaskIds: () => ['dvr_task_a'],
    })
    expect(projections.map((projection) => [projection.ownerMessageId, projection.waveId, projection.taskIds, projection.pendingDispatches.map((row) => row.partId)])).toEqual([
      ['m1', 'dvr_wave_1', ['dvr_task_a'], ['p']],
    ])
  })

  test('groups merged into one owner keep the first wave; empty owners are dropped', () => {
    const messages = [
      { messageId: 'm1', parts: [start('a', 'call-a', 'dvr_task_a'), start('b', 'call-b', 'dvr_task_b')] },
      { messageId: 'm2', parts: [{ id: 't', type: 'text', text: 'no dispatch' }] },
    ] as unknown as Parameters<typeof resolveManagedTaskTurnProjection>[0]
    const projections = resolveManagedTaskTurnProjection(messages, {
      getTaskWaveId: (taskId) => (taskId === 'dvr_task_a' ? null : 'dvr_wave_2'),
    })
    expect(projections.map((projection) => [projection.ownerMessageId, projection.waveId, projection.taskIds, projection.fallbackTasks.map((row) => row.partId)])).toEqual([
      ['m1', 'dvr_wave_2', ['dvr_task_a', 'dvr_task_b'], ['a', 'b']],
    ])
  })
})
