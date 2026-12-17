// The Rust scheduler core in this process (scheduler-core.js; plan package X3b): the loader's refusals, and the
// shell against the JavaScript scheduler on the same script, port by port. The harness judges the core in full
// (scripts/scheduler-conformance/process-run.mjs --wasm); these pin the product's own side of the boundary: the
// defaults it supplies, its values, the bound on what it holds, and its failure.
import { afterAll, describe, expect, test } from 'bun:test';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

import { createManagedTaskScheduler } from './scheduler.js';
import { createSchedulerCore, loadSchedulerCoreModule, SCHEDULER_MEMBERS } from './scheduler-core.js';

const scratch = mkdtempSync(path.join(tmpdir(), 'scheduler-core-test-'));
afterAll(() => { rmSync(path.join(scratch), { recursive: true, force: true }); });

const input = (overrides = {}) => ({
  idempotencyKey: 'core-task',
  rootSessionId: 'ses_root',
  parentTaskId: null,
  directory: '/workspace',
  mode: 'orchestrator',
  providerId: 'github-copilot',
  modelId: 'gpt-4.1',
  agent: 'explorer',
  variant: null,
  label: 'Core task',
  prompt: 'Inspect the core.',
  timeoutAt: null,
  ...overrides,
});

/**
 * One script, run against a factory: what each port saw, and what the members answered once every task settled.
 * The clock is fixed: under the job model X3b-1 runs (decision OD-X3-2, option A) the server's reactions land after
 * the core's drain, a legal schedule other than the JavaScript scheduler's, so effects across tasks may interleave
 * differently; each task's own effects and the end state may not. Under option B (`interleave`) they may not either.
 */
async function runScript(create, { tasks = 3 } = {}) {
  const log = [];
  let taskCounter = 0;
  let leaseCounter = 0;
  let lastSave = null;
  const scheduler = create({
    executor: {
      async start(task, control) {
        log.push([task.taskId, 'start', task.status]);
        await control.setChildSessionId(`ses_child_${task.taskId.slice('dvr_task_'.length)}`);
        await control.markAccepted();
        log.push([task.taskId, 'accepted']);
        return { status: 'completed', recoverablePreview: `Finished ${task.taskId}`, canonicalRefs: [{ type: 'message', id: `msg_${task.taskId}` }] };
      },
      async abort(task) { log.push([task.taskId, 'abort']); },
      async reconcile() { return { state: 'unavailable' }; },
      async readRecoverableResult() { return { recoverablePreview: '', canonicalRefs: [] }; },
    },
    persistence: {
      async load() { return null; },
      async save(snapshot) { lastSave = structuredClone(snapshot); },
    },
    now: () => 1_000,
    createTaskId: () => `dvr_task_${++taskCounter}`,
    createLeaseToken: () => `dvr_lease_${++leaseCounter}`,
    publishEvent: (event) => log.push([event.properties.task.taskId, 'event', structuredClone(event)]),
    logger: { info() {}, warn(message) { log.push(['logger', 'warn', String(message)]); }, error(message) { log.push(['logger', 'error', String(message)]); } },
  });
  await scheduler.initialize();
  const submitted = [];
  for (let index = 0; index < tasks; index += 1) submitted.push(await scheduler.submit(input({ idempotencyKey: `core-task-${index}`, prompt: `Task ${index}` })));
  const settled = [];
  for (const task of submitted) settled.push(await scheduler.waitForTask(task.taskId));
  await scheduler.flush();
  const answers = {
    submitted,
    settled,
    envelopes: submitted.map((task) => scheduler.getResultEnvelope(task.taskId)),
    tasks: scheduler.listTasks({ rootSessionId: 'ses_root' }),
    snapshot: scheduler.getSnapshot(),
    lastSave,
  };
  await scheduler.shutdown();
  return { log, answers, scheduler };
}

/**
 * A grouped task that fails resumably, then `acknowledgeResult` `retry_in_place` under result contract v2 with
 * options that hold a function (`authorize`, as the server passes them), plus `extra`: what it answered, and the
 * ports the retry reached.
 */
async function retryInPlace(create, extra) {
  const log = [];
  let taskCounter = 0;
  let leaseCounter = 0;
  const scheduler = create({
    executor: {
      async start(task, control) {
        await control.setChildSessionId('ses_child_retry');
        await control.markAccepted();
        return { status: 'failed', failureReason: 'harness failure', partial: true, recoverablePreview: 'half', canonicalRefs: [], resumable: true };
      },
      async abort() {},
      async reconcile() { return { state: 'unavailable' }; },
      async readRecoverableResult() { return { recoverablePreview: '', canonicalRefs: [] }; },
      async retryInPlace(task) {
        log.push(['retryInPlace', task.label, task.providerId, task.modelId, task.variant ?? null]);
        return { status: 'completed', recoverablePreview: 'retried', canonicalRefs: [] };
      },
    },
    persistence: { async load() { return null; }, async save() {} },
    now: () => 1_000,
    createTaskId: () => `dvr_task_${++taskCounter}`,
    createLeaseToken: () => `dvr_lease_${++leaseCounter}`,
    logger: { info() {}, warn() {}, error() {} },
  });
  // The scheduler at rest before each input (a macrotask between them), every task settled and saved before the end,
  // so the census judges the case to its end (no input while the scheduler's jobs are queued).
  const rest = () => new Promise((resolve) => { setTimeout(resolve, 0); });
  await scheduler.initialize();
  await rest();
  const task = await scheduler.submit(input({ idempotencyKey: 'retry-v2', dispatchGroupId: 'msg_retry_v2' }));
  await rest();
  await scheduler.waitForTask(task.taskId);
  await rest();
  await scheduler.flush();
  await rest();
  const options = {
    action: 'retry_in_place', idempotencyKey: 'retry-v2-ack', acknowledgementIdentity: 'ab'.repeat(32),
    authorize: async () => { log.push(['authorize']); }, providerId: 'github-copilot', modelId: 'gpt-4.1', ...extra,
  };
  let followUp = null;
  const outcome = await scheduler.acknowledgeResult(task.taskId, options)
    .then((value) => { followUp = value?.followUpTask?.taskId ?? null; return ['resolved', value?.followUpTask?.status ?? null]; },
      (error) => ['rejected', error?.code ?? String(error)]);
  await rest();
  if (followUp) await scheduler.waitForTask(followUp);
  await rest();
  await scheduler.flush();
  await rest();
  await scheduler.shutdown();
  return { outcome, log };
}

/** Each subject's effects in their order (a task's, the logger's). */
const bySubject = (log) => {
  const grouped = {};
  for (const [subject, ...rest] of log) (grouped[subject] ??= []).push(rest);
  return grouped;
};

/** A save's owner identity is a random draw on both sides (scheduler.js `createRandomId('dvr_save_')`). */
const masked = (value) => JSON.parse(JSON.stringify(value, (key, item) => (typeof item === 'string' && /^dvr_save_[0-9a-f]{32}$/.test(item) ? 'dvr_save_<draw>' : item)));

describe('the scheduler on the Rust core', () => {
  test('has the JavaScript scheduler\'s 53 members', async () => {
    const { scheduler } = await runScript(createSchedulerCore, { tasks: 0 });
    expect(Object.keys(scheduler)).toEqual(SCHEDULER_MEMBERS);
    expect(SCHEDULER_MEMBERS).toHaveLength(53);
    const javascript = createManagedTaskScheduler({ executor: { async start() {} }, persistence: { async load() { return null; }, async save() {} } });
    expect(SCHEDULER_MEMBERS).toEqual(Object.keys(javascript));
  });

  test('answers a script as the JavaScript scheduler does: each task\'s effects and the end state', async () => {
    const javascript = await runScript(createManagedTaskScheduler);
    const rust = await runScript(createSchedulerCore);
    expect(masked(bySubject(rust.log))).toEqual(masked(bySubject(javascript.log)));
    expect(masked(rust.answers)).toEqual(masked(javascript.answers));
    expect(rust.scheduler[Symbol.for('devryan.schedulerCore')].failure()).toBeNull();
  });

  test('under option B (interleave) answers it with the JavaScript scheduler\'s order of effects across tasks too', async () => {
    const javascript = await runScript(createManagedTaskScheduler);
    const rust = await runScript((options) => createSchedulerCore(options, { interleave: true }));
    expect(masked(rust.log)).toEqual(masked(javascript.log));
    expect(masked(rust.answers)).toEqual(masked(javascript.answers));
    expect(rust.scheduler[Symbol.for('devryan.schedulerCore')].failure()).toBeNull();
  });

  test('holds no more ids however often values cross', async () => {
    const { scheduler } = await runScript(createSchedulerCore, { tasks: 5 });
    const probe = scheduler[Symbol.for('devryan.schedulerCore')];
    const read = () => { for (let round = 0; round < 200; round += 1) { scheduler.getSnapshot(); scheduler.listTasks({ rootSessionId: 'ses_root' }); } };
    read();
    Bun.gc(true);
    const before = probe.table();
    read();
    read();
    Bun.gc(true);
    const after = probe.table();
    // What crossed and was dropped on both sides is gone: the live count does not grow with the crossings, and
    // the table holds at most twice what is live (plus the sweep's floor of 64 entries).
    expect(after.live).toBeLessThanOrEqual(before.live);
    expect(after.size).toBeLessThanOrEqual(2 * after.live + 64);
    expect(probe.failure()).toBeNull();
  });

  // X3b-2d review finding 2: the shell answers the core's `own` (`Object.prototype.hasOwnProperty.call`) for options
  // that cross as the host's object (they hold a function, as the server's `authorize` hook), which the conformance
  // runs answer through their own host, never through this shell.
  test('a retry in place under result contract v2 reads the options\' own variant as the JavaScript scheduler does', async () => {
    const cases = {
      'no variant': {},
      'variant undefined': { variant: undefined },
      'variant high': { variant: 'high' },
    };
    for (const interleave of [false, true]) {
      for (const [name, extra] of Object.entries(cases)) {
        const javascript = await retryInPlace(createManagedTaskScheduler, extra);
        const rust = await retryInPlace((options) => createSchedulerCore(options, { interleave }), extra);
        // The follow-up's status when the caller's reaction reads it depends on where the core's jobs run among the
        // caller's: option B runs them where the JavaScript scheduler's run, option A after (OD-X3-2), so only
        // option B is held to it.
        if (!interleave) for (const answer of [javascript, rust]) answer.outcome = answer.outcome.slice(0, answer.outcome[0] === 'resolved' ? 1 : 2);
        expect({ name, interleave, ...rust }).toEqual({ name, interleave, ...javascript });
      }
    }
    expect((await retryInPlace(createManagedTaskScheduler, {})).outcome).toEqual(['rejected', 'missing_recovery_model']);
    expect((await retryInPlace(createManagedTaskScheduler, { variant: 'high' })).outcome[0]).toBe('resolved');
  });

  // X3b-2d review finding 1: one promise of the core is one promise of the shell.
  test('a member that returns one promise twice gives the caller one promise, and holds no more ids for it', async () => {
    for (const interleave of [false, true]) {
      const scheduler = createSchedulerCore({
        executor: { async start() { return { status: 'completed', recoverablePreview: '', canonicalRefs: [] }; } },
        persistence: { async load() { return null; }, async save() {} },
        now: () => 1_000,
      }, { interleave });
      const probe = scheduler[Symbol.for('devryan.schedulerCore')];
      await scheduler.initialize();
      const flushes = async () => { for (let round = 0; round < 100; round += 1) await scheduler.flush(); };
      await flushes();
      Bun.gc(true);
      await new Promise((resolve) => { setTimeout(resolve, 0); });
      await scheduler.flush();
      const before = probe.table();
      await flushes();
      await flushes();
      Bun.gc(true);
      await new Promise((resolve) => { setTimeout(resolve, 0); });
      await scheduler.flush();
      const after = probe.table();
      expect(after.live).toBeLessThanOrEqual(before.live);
      const order = [];
      const first = scheduler.shutdown();
      const second = scheduler.shutdown();
      expect(second).toBe(first);
      second.then(() => order.push('second'));
      first.then(() => order.push('first'));
      await first;
      order.push('awaited');
      expect(scheduler.shutdown()).toBe(first);
      expect(order).toEqual(['second', 'first', 'awaited']);
      expect(probe.failure()).toBeNull();
    }
  });

  test('a construction the JavaScript refuses throws the same error', () => {
    let javascript;
    try { createManagedTaskScheduler({ executor: {} }); } catch (error) { javascript = error; }
    let rust;
    try { createSchedulerCore({ executor: {} }); } catch (error) { rust = error; }
    expect(rust?.constructor).toBe(javascript.constructor);
    expect(rust?.message).toBe(javascript.message);
  });
});

describe('the loader', () => {
  const write = (name, bytes) => { const file = path.join(scratch, name); writeFileSync(file, bytes); return pathToFileURL(file); };

  test('refuses a missing module, a missing provenance and a module that is not the one recorded', () => {
    const missing = pathToFileURL(path.join(scratch, 'none.wasm'));
    expect(() => loadSchedulerCoreModule({ moduleUrl: missing, provenanceUrl: missing })).toThrow(expect.objectContaining({ code: 'scheduler_core_missing' }));
    const moduleUrl = write('altered.wasm', Buffer.from([0, 97, 115, 109, 1, 0, 0, 0]));
    expect(() => loadSchedulerCoreModule({ moduleUrl, provenanceUrl: missing })).toThrow(expect.objectContaining({ code: 'scheduler_core_provenance' }));
    const provenanceUrl = write('altered.json', JSON.stringify({ schemaVersion: 1, sha256: '0'.repeat(64), bytes: 8, abiVersion: 1 }));
    expect(() => loadSchedulerCoreModule({ moduleUrl, provenanceUrl })).toThrow(expect.objectContaining({ code: 'scheduler_core_hash' }));
  });

  test('loads the tracked module after its check', () => {
    expect(loadSchedulerCoreModule()).toBeInstanceOf(WebAssembly.Module);
  });
});
