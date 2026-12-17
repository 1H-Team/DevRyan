// Job-order programs for the host's async context across the scheduler core's boundary (plan package X3b-2c,
// protocol version 7's `context`): each runs one script against a scheduler and records, at every port, option and
// control call the scheduler makes, the `AsyncLocalStorage` store the call runs in. The server reads such a store
// inside the scheduler's calls (runtime.js `nativeBackendSelection`, read by `resolveExecutionBackend` after the
// submission's `authorize` awaited), so a second, concurrent submission must never see the first one's.
//
// Arms: `js`, the JavaScript scheduler (the reference: V8 carries the context into every job); `core`, the Rust core
// in this process through the product's shell (scheduler-core.js, or `--shell <file>`: a planted copy), its jobs
// drained in one microtask after the deliveries that queued them (decision OD-X3-2, option A); `core-b`, the same
// under option B (`interleave`: one V8 microtask per job of the core, queued when the core queues it), where the
// order across tasks must be the JavaScript scheduler's too. The programs are judged under Electron's Node, the
// runtime the server runs in (async-context.test.mjs runs this file there).
//
//   node scripts/scheduler-conformance/async-context.mjs --arm js|core|core-b [--shell <file>]
// prints one JSON line: { arm, programs: { <name>: [[subject, call, store], ...] } }.
import { AsyncLocalStorage } from 'node:async_hooks';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const PACKAGE_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../packages/orchestration-runtime');
export const ARMS = Object.freeze(['js', 'core', 'core-b']);

const input = (label, overrides = {}) => ({
  idempotencyKey: `context-${label}`,
  rootSessionId: 'ses_root',
  parentTaskId: null,
  directory: '/workspace',
  mode: 'orchestrator',
  providerId: 'github-copilot',
  modelId: 'gpt-4.1',
  agent: 'explorer',
  variant: null,
  label,
  prompt: `Task ${label}`,
  timeoutAt: null,
  ...overrides,
});

/**
 * A scheduler on `create` whose every port records the store it runs in; `seen` is the record. `during(task, note)`,
 * when given, runs inside `executor.start` before it returns (a port that awaits a member, for one).
 */
function instrumented(create, store, { during = undefined } = {}) {
  const seen = [];
  const note = (subject, call) => { seen.push([subject, call, store.getStore() ?? null]); };
  let taskCounter = 0;
  let leaseCounter = 0;
  const labelOf = new Map(); // taskId -> label
  const scheduler = create({
    executor: {
      async start(task, control) {
        labelOf.set(task.taskId, task.label);
        note(task.label, 'executor.start');
        await control.setChildSessionId(`ses_child_${task.label}`);
        note(task.label, 'executor.start after setChildSessionId');
        await control.markAccepted();
        note(task.label, 'executor.start after markAccepted');
        if (during) await during(task, note);
        return { status: 'completed', recoverablePreview: `Finished ${task.label}`, canonicalRefs: [] };
      },
      async abort(task) { note(task.label, 'executor.abort'); },
      async reconcile(task) { note(task.label, 'executor.reconcile'); return { state: 'unavailable' }; },
      async readRecoverableResult(task) { note(task.label, 'executor.readRecoverableResult'); return { recoverablePreview: '', canonicalRefs: [] }; },
    },
    persistence: {
      async load() { note('persistence', 'load'); return null; },
      async save() { note('persistence', 'save'); },
    },
    now: () => 1_000,
    createTaskId: () => `dvr_task_${++taskCounter}`,
    createLeaseToken: () => `dvr_lease_${++leaseCounter}`,
    resolveExecutionBackend: (submitted) => { note(submitted.label, 'resolveExecutionBackend'); return 'legacy-session'; },
    publishEvent: (event) => { note(event.properties?.task?.label ?? 'event', `publishEvent ${event.type}`); },
    logger: { info() {}, warn() { note('logger', 'warn'); }, error() { note('logger', 'error'); } },
  });
  return { scheduler, seen, labelOf };
}

/** `authorize` as the server passes it (runtime.js submit): asynchronous, awaited before the record is made. */
const authorize = (note, label) => async () => {
  note(label, 'authorize');
  await Promise.resolve();
  note(label, 'authorize after await');
};

export const PROGRAMS = Object.freeze({
  /**
   * Two submissions started together, each in its own store, and a third outside any: every call made for one
   * runs in its store (the second never in the first's), the third's in none.
   */
  async 'concurrent-submissions'(create) {
    const store = new AsyncLocalStorage();
    const { scheduler, seen } = instrumented(create, store);
    const note = (subject, call) => { seen.push([subject, call, store.getStore() ?? null]); };
    await store.run('init', () => scheduler.initialize());
    const submit = (label) => scheduler.submit(input(label), { authorize: authorize(note, label) });
    const tasks = await Promise.all([store.run('A', () => submit('A')), store.run('B', () => submit('B')), submit('C')]);
    await Promise.all(tasks.map((task) => store.run(`wait ${task.label}`, () => scheduler.waitForTask(task.taskId))));
    await store.run('flush', () => scheduler.flush());
    await store.run('shutdown', () => scheduler.shutdown());
    return seen;
  },
  /**
   * A store set inside a port: what the scheduler then runs for that call, and the control calls the port makes
   * back, run in it; the caller's store is the one outside.
   */
  async 'store-inside-a-port'(create) {
    const store = new AsyncLocalStorage();
    const { scheduler, seen } = instrumented(create, store);
    const note = (subject, call) => { seen.push([subject, call, store.getStore() ?? null]); };
    await scheduler.initialize();
    const inner = (label) => async () => {
      note(label, 'authorize');
      await store.run(`${label} inner`, async () => { await Promise.resolve(); note(label, 'authorize inner'); });
      note(label, 'authorize after inner');
    };
    const tasks = await Promise.all(['D', 'E'].map((label) => store.run(label, () => scheduler.submit(input(label), { authorize: inner(label) }))));
    await Promise.all(tasks.map((task) => scheduler.waitForTask(task.taskId)));
    await scheduler.shutdown();
    return seen;
  },
  /**
   * The server's own microtasks among the scheduler's: the caller chains reactions on each member's promise and
   * queues microtasks of its own while tasks launch, settle and are waited for, so the order across tasks and the
   * caller is what one queue gives (option B holds it; option A runs the core's whole drain first).
   */
  async 'host-jobs-among-the-scheduler-s'(create) {
    const store = new AsyncLocalStorage();
    const { scheduler, seen } = instrumented(create, store);
    const note = (subject, call) => { seen.push([subject, call, store.getStore() ?? null]); };
    await scheduler.initialize();
    // Each chain is its own subject (its own order holds under either option); `between` is the caller's.
    const chain = (label, promise) => promise.then((task) => { note(`caller ${label}`, 'then'); queueMicrotask(() => note(`caller ${label}`, 'microtask')); return task; })
      .then((task) => { note(`caller ${label}`, 'then then'); return task; });
    const tasks = await Promise.all(['F', 'G', 'H'].map((label) => chain(label, scheduler.submit(input(label)))));
    queueMicrotask(() => note('caller', 'between'));
    await Promise.all(tasks.map((task) => chain(`wait ${task.label}`, scheduler.waitForTask(task.taskId))));
    await chain('flush', scheduler.flush());
    await scheduler.shutdown();
    return seen;
  },
  /**
   * The caller awaits each member in turn and queues microtasks of its own around the awaits: each member's
   * settlement must reach the caller's `await` in the job the JavaScript scheduler's would.
   */
  async 'caller-awaits-members'(create) {
    const store = new AsyncLocalStorage();
    const { scheduler, seen } = instrumented(create, store);
    const note = (subject, call) => { seen.push([subject, call, store.getStore() ?? null]); };
    await scheduler.initialize();
    note('caller', 'initialized');
    const tasks = [];
    for (const label of ['I', 'J']) {
      queueMicrotask(() => note('caller', `microtask before ${label}`));
      const task = await scheduler.submit(input(label));
      note('caller', `submitted ${label}`);
      queueMicrotask(() => note('caller', `microtask after ${label}`));
      tasks.push(task);
    }
    for (const task of tasks) {
      queueMicrotask(() => note('caller', `microtask before wait ${task.label}`));
      await scheduler.waitForTask(task.taskId);
      note('caller', `waited ${task.label}`);
    }
    await scheduler.flush();
    note('caller', 'flushed');
    await scheduler.shutdown();
    return seen;
  },
  /**
   * `Promise.all` over members' promises, and `then` chains of two and three links on each, against microtasks the
   * caller queues between them.
   */
  async 'promise-all-over-members'(create) {
    const store = new AsyncLocalStorage();
    const { scheduler, seen } = instrumented(create, store);
    const note = (subject, call) => { seen.push([subject, call, store.getStore() ?? null]); };
    await scheduler.initialize();
    const submitted = ['K', 'L', 'M'].map((label) => scheduler.submit(input(label)));
    submitted[1].then(() => note('caller', 'then L')).then(() => note('caller', 'then L then')).then(() => note('caller', 'then L then then'));
    queueMicrotask(() => note('caller', 'microtask after submits'));
    const tasks = await Promise.all(submitted);
    note('caller', 'all submitted');
    const waits = tasks.map((task) => scheduler.waitForTask(task.taskId));
    waits[0].then(() => { note('caller', 'then wait K'); queueMicrotask(() => note('caller', 'microtask in then wait K')); });
    await Promise.all(waits);
    note('caller', 'all waited');
    await Promise.all([scheduler.flush(), Promise.resolve().then(() => note('caller', 'beside flush'))]);
    await scheduler.shutdown();
    return seen;
  },
  /**
   * A port that awaits a member: the second task's `executor.start` waits for the first task, so a member's
   * settlement reaches an await inside a port call, which the core is waiting on in turn.
   */
  async 'member-awaited-inside-a-port'(create) {
    const store = new AsyncLocalStorage();
    const ids = new Map(); // label -> taskId
    // `during` runs only once the scheduler exists (inside a port call), so it reads `made` then.
    const made = instrumented(create, store, { during: async (task, note) => {
      if (task.label !== 'O') return;
      queueMicrotask(() => note('O', 'microtask before waiting for N'));
      await made.scheduler.waitForTask(ids.get('N'));
      note('O', 'executor.start after waiting for N');
    } });
    const { scheduler, seen } = made;
    const note = (subject, call) => { seen.push([subject, call, store.getStore() ?? null]); };
    await scheduler.initialize();
    const tasks = [];
    for (const label of ['N', 'O']) {
      const task = await scheduler.submit(input(label));
      ids.set(label, task.taskId);
      tasks.push(task);
    }
    queueMicrotask(() => note('caller', 'microtask after submits'));
    await Promise.all(tasks.map((task) => scheduler.waitForTask(task.taskId).then(() => note('caller', `waited ${task.label}`))));
    await scheduler.shutdown();
    return seen;
  },
  /**
   * A member that hands two calls one pending promise (`shutdown`, scheduler.js 3358, which returns
   * `shutdownPromise` again; X3b-2d review finding 1): the caller gets the same promise both times, before and after
   * it settles, and its reactions on either run in the order it registered them. `initialize` called twice returns
   * two promises (2320 returns `.then(...)`), which the program checks too.
   */
  async 'shared-promise'(create) {
    const store = new AsyncLocalStorage();
    const { scheduler, seen } = instrumented(create, store);
    const note = (subject, call) => { seen.push([subject, call, store.getStore() ?? null]); };
    const first = scheduler.initialize();
    const second = scheduler.initialize();
    note('caller', `initialize twice gives one promise: ${first === second}`);
    second.then(() => note('caller', 'then second initialize'));
    first.then(() => note('caller', 'then first initialize'));
    await Promise.all([first, second]);
    const task = await scheduler.submit(input('S'));
    await scheduler.waitForTask(task.taskId);
    const s1 = scheduler.shutdown();
    const s2 = scheduler.shutdown();
    note('caller', `shutdown twice gives one promise: ${s1 === s2}`);
    s2.then(() => note('caller', 'then s2'));
    s1.then(() => note('caller', 'then s1'));
    queueMicrotask(() => note('caller', 'microtask after the reactions'));
    await s1;
    note('caller', 'shut down');
    const s3 = scheduler.shutdown();
    note('caller', `shutdown once settled gives the same promise: ${s3 === s1}`);
    s3.then(() => note('caller', 'then s3'));
    s1.then(() => note('caller', 'then s1 again'));
    await s3;
    note('caller', 'done');
    return seen;
  },
  /**
   * A promise the scheduler settled before the call returned (a second `initialize` returns `Promise.resolve()`,
   * scheduler.js 2319; X3b-2d review finding 3), among microtask chains the caller queued before and after it.
   */
  async 'settled-at-return'(create) {
    const store = new AsyncLocalStorage();
    const { scheduler, seen } = instrumented(create, store);
    const note = (subject, call) => { seen.push([subject, call, store.getStore() ?? null]); };
    await scheduler.initialize();
    Promise.resolve().then(() => note('caller', 'm1')).then(() => note('caller', 'm2')).then(() => note('caller', 'm3'));
    scheduler.initialize().then(() => note('caller', 'initialize again'));
    scheduler.flush().then(() => note('caller', 'flush'));
    Promise.resolve().then(() => note('caller', 'n1')).then(() => note('caller', 'n2'));
    await new Promise((resolve) => { setTimeout(resolve, 5); });
    await scheduler.shutdown();
    note('caller', 'done');
    return seen;
  },
});

/** What a call must run in, when the program fixes it: a submission's own store (`<label> inner` inside its port). */
const STORES = Object.freeze({ A: 'A', B: 'B', C: null, D: 'D', E: 'E' });
const FIXED = /^(authorize|authorize after await|authorize after inner|resolveExecutionBackend)$/;

/**
 * The problems of an arm's run against the reference's (`js`): every call the programs fix ran in its submission's
 * own store, and each subject (a submission, the persistence, the logger, the caller) saw the same calls, in the same
 * order, in the same stores, as in the reference. With `exact` (option B) the whole order across subjects is
 * compared too; without it (option A, the shell's job model today, decision OD-X3-2) it is not: the server's
 * reactions land after the core's whole drain, a legal schedule other than the JavaScript scheduler's.
 */
export function contextProblems(result, reference, { exact = false } = {}) {
  const problems = [];
  const bySubject = (seen) => {
    const grouped = new Map();
    for (const [subject, ...rest] of seen) grouped.set(subject, [...(grouped.get(subject) ?? []), rest]);
    return grouped;
  };
  for (const [name, seen] of Object.entries(result.programs)) {
    for (const [subject, call, store] of seen) {
      if (!(subject in STORES)) continue;
      const expected = call === 'authorize inner' ? `${subject} inner` : FIXED.test(call) ? STORES[subject] : undefined;
      if (expected !== undefined && store !== expected) problems.push(`${name}: ${subject} ${call} ran in ${JSON.stringify(store)}, not ${JSON.stringify(expected)}`);
    }
    const got = bySubject(seen);
    const wanted = bySubject(reference.programs[name] ?? []);
    for (const subject of new Set([...wanted.keys(), ...got.keys()])) {
      const [mine, theirs] = [got.get(subject) ?? [], wanted.get(subject) ?? []];
      const length = Math.max(mine.length, theirs.length);
      for (let index = 0; index < length; index += 1) {
        if (JSON.stringify(mine[index]) === JSON.stringify(theirs[index])) continue;
        problems.push(`${name}: ${subject}'s call ${index} is ${JSON.stringify(mine[index] ?? null)} where the JavaScript scheduler's is ${JSON.stringify(theirs[index] ?? null)}`);
        break;
      }
    }
    if (!exact) continue;
    const all = reference.programs[name] ?? [];
    for (let index = 0; index < Math.max(seen.length, all.length); index += 1) {
      if (JSON.stringify(seen[index]) === JSON.stringify(all[index])) continue;
      problems.push(`${name}: call ${index} across tasks is ${JSON.stringify(seen[index] ?? null)} where the JavaScript scheduler's is ${JSON.stringify(all[index] ?? null)}`);
      break;
    }
  }
  return problems;
}

/** The scheduler factory of an arm (`shell`: the shell module to load for `core`). */
export async function factoryOf(arm, { shell } = {}) {
  if (arm === 'js') return (await import(pathToFileURL(path.join(PACKAGE_DIR, 'scheduler.js')).href)).createManagedTaskScheduler;
  if (arm === 'core' || arm === 'core-b') {
    const href = shell ? pathToFileURL(path.resolve(shell)).href : pathToFileURL(path.join(PACKAGE_DIR, 'scheduler-core.js')).href;
    const { createSchedulerCore } = await import(href);
    const interleave = arm === 'core-b';
    return (options) => createSchedulerCore(options, { interleave });
  }
  throw new Error(`async-context: no arm ${arm} (${ARMS.join(', ')})`);
}

export async function runPrograms(arm, options = {}) {
  const create = await factoryOf(arm, options);
  const programs = {};
  for (const [name, program] of Object.entries(PROGRAMS)) programs[name] = await program(create);
  return { arm, runtime: { node: process.versions.node, electron: process.versions.electron ?? null }, programs };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  const value = (flag) => { const at = args.indexOf(flag); return at < 0 ? undefined : args[at + 1]; };
  const result = await runPrograms(value('--arm'), { shell: value('--shell') });
  process.stdout.write(`${JSON.stringify(result)}\n`);
}
