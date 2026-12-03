// The recorder's self-test corpus: every test here must be recorded, twice
// byte-equal, and conformance.test.mjs checks each one's events by name
// (checks.mjs) and against the golden event list (golden.json). Nothing here
// depends on how long anything takes: at most one recorder timer is pending
// at a time, and timers that race are the test's own, fired in order.
// Named *.toy.mjs so that no suite discovers it.
import { expect, jest, test, vi } from 'bun:test';
import timers from 'node:timers';
import * as timerPromises from 'node:timers/promises';
import { promisify } from 'node:util';
import { createManagedTaskScheduler, ToyError } from './toy-scheduler.mjs';

const rest = () => new Promise((resolve) => { setImmediate(resolve); });

const harness = (extra = {}) => {
  const saves = [];
  const published = [];
  const starts = [];
  const scheduler = createManagedTaskScheduler({
    executor: { async start(task, control) { starts.push(task.taskId); await control.markAccepted(); } },
    persistence: { async load() { return null; }, async save(state, { onProgress }) { onProgress({ phase: 'write' }); saves.push(state); } },
    publishEvent: (event) => { published.push(event); },
    ...extra,
  });
  return { scheduler, saves, published, starts };
};

test('submits two tasks with the nominal clock and served identifiers', async () => {
  const h = harness();
  const first = await h.scheduler.submit({ prompt: 'one' });
  const second = await h.scheduler.submit({ prompt: 'two' });
  expect([first.status, second.status]).toEqual(['running', 'running']);
  expect(h.starts).toEqual([first.taskId, second.taskId]);
  expect(h.saves.length).toBe(4);
  expect(h.published.map((event) => event.type)).toEqual(['queued', 'running', 'queued', 'running']);
  expect(first.taskId.startsWith('toy_task_')).toBe(true);
  expect(first.createdAt).toBeLessThanOrEqual(Date.now());
});

test('an injected clock and injected identifiers are the test\'s', async () => {
  let n = 0;
  const h = harness({ now: () => 5000, createTaskId: () => `task-${(n += 1)}`, createLeaseToken: () => 'lease-1' });
  const task = await h.scheduler.submit({ prompt: 'three' });
  expect(task).toMatchObject({ taskId: 'task-1', leaseToken: 'lease-1', createdAt: 5000, startedAt: 5000 });
});

test('settlements stay with their calls', async () => {
  const timers = [];
  const h = harness({ scheduleTimeout: (fn, delay) => { timers.push({ fn, delay }); return timers.length; }, cancelTimeout: () => {} });
  const slow = h.scheduler.later('slow', 30);
  const fast = h.scheduler.later('fast', 1);
  for (const timer of [...timers].sort((a, b) => a.delay - b.delay)) timer.fn();
  expect(await Promise.all([slow, fast])).toEqual(['slow', 'fast']);
});

test('errors and identity', () => {
  const h = harness();
  expect(() => h.scheduler.fail('toy_code')).toThrow(ToyError);
  const value = { k: 1 };
  expect(h.scheduler.echo(value)).toBe(value);
  expect(h.scheduler.copy(value)).not.toBe(value);
});

test('a stop draws its request id at a named site', async () => {
  const aborts = [];
  const h = harness({ executor: { async start() {}, async abort(stop) { aborts.push(stop.requestId); } } });
  const stop = await h.scheduler.stop('task-x');
  expect(stop.requestId.startsWith('toy_stop_')).toBe(true);
  expect(aborts).toEqual([stop.requestId]);
});

test('mutation timing reads performance at named sites', async () => {
  const rows = [];
  const h = harness({ onMutationTiming: (row) => { rows.push(row); } });
  await h.scheduler.submit({ prompt: 'four' });
  expect(rows.length).toBe(2);
});

test('an abort reaches the scheduler as an input', async () => {
  const h = harness();
  const controller = new AbortController();
  const waiting = h.scheduler.waitForAbort({ signal: controller.signal });
  controller.abort('stopped');
  expect(await waiting).toBe('stopped');
});

test('a signal the scheduler hands a port and aborts is an output', () => {
  const reasons = [];
  const h = harness({ executor: { async start() {}, watch({ signal }) { signal.addEventListener('abort', () => { reasons.push(signal.reason.code); }); } } });
  expect(h.scheduler.abortPort()).toBe(true);
  expect(reasons).toEqual(['toy_abort']);
  expect(h.published).toEqual([{ type: 'aborted' }]);
});

test('signals are numbered in order of first sight, at any depth', async () => {
  const h = harness();
  const [first, second, deep] = [new AbortController(), new AbortController(), new AbortController()];
  const nested = { a: { b: { c: { d: { e: { f: { g: { h: { i: { j: { signal: deep.signal } } } } } } } } } } };
  const waiting = h.scheduler.waitForSignals({ first: first.signal, second: second.signal, nested });
  second.abort('two');
  deep.abort('three');
  first.abort('one');
  expect(await waiting).toEqual(['two', 'three', 'one']);
});

test('a callback the test passes is a port', async () => {
  const h = harness();
  let authorized = 0;
  expect(await h.scheduler.authorize((value) => value * 2, { value: 21, authorize: async () => { authorized += 1; } })).toBe(42);
  expect(authorized).toBe(1);
});

test('a later change to the options is what the scheduler reads', () => {
  const options = { executor: { async start() {} } };
  const scheduler = createManagedTaskScheduler(options);
  expect(scheduler.flags()).toEqual({ expire: undefined, timing: 'undefined', proofStore: false, load: true, hasNow: false, ownLoad: true });
  options.expireUnacknowledged = false;
  options.onMutationTiming = () => {};
  expect(scheduler.flags()).toEqual({ expire: false, timing: 'function', proofStore: false, load: true, hasNow: false, ownLoad: true });
});

test('without a persistence the scheduler saves through the recorded default', async () => {
  const scheduler = createManagedTaskScheduler({ executor: { async start(task, control) { await control.markAccepted(); } } });
  expect(await scheduler.initialize()).toBe(null);
  expect((await scheduler.submit({ prompt: 'five' })).status).toBe('running');
});

test('options set to null are left out, as the scheduler\'s ?? treats them', async () => {
  const scheduler = createManagedTaskScheduler({
    executor: { async start(task, control) { await control.markAccepted(); } },
    persistence: null, now: null, scheduleTimeout: null, cancelTimeout: null, createTaskId: null, createLeaseToken: null, publishEvent: null,
  });
  expect((await scheduler.submit({ prompt: 'six' })).taskId.startsWith('toy_task_')).toBe(true);
  expect(typeof (await scheduler.laterAt(5))).toBe('number');
});

test('a value the scheduler hands out and the test changes later keeps its case', () => {
  const h = harness();
  const copied = h.scheduler.copy({ k: 1 });
  copied.k = 2;
  expect(copied).toEqual({ k: 2 });
});

test('a clear through a handle two live timers share is ambiguous', () => {
  const h = harness({ scheduleTimeout: () => 7, cancelTimeout: () => {} });
  expect(h.scheduler.twoTimers(5)).toBe(true);
});

test('the nominal clock moves with the recorder\'s timers, and new Date() agrees with Date.now()', async () => {
  const h = harness();
  const before = [Date.now(), new Date().getTime()];
  expect(await h.scheduler.later('x', 20)).toBe('x');
  expect(h.scheduler.pause(50)).toBe(true);
  const after = [Date.now(), new Date().getTime(), Date.parse(Date()), new Date(5).getTime(), new Date() instanceof Date];
  expect(h.scheduler.echo([...before, ...after]).length).toBe(7);
});

test('where each input arrives is marked: at rest, in the same run, in a settlement\'s continuation, or busy', async () => {
  const starts = [];
  const h = harness({ executor: { start: () => new Promise((resolve) => { starts.push(resolve); }) } });
  const rest = () => new Promise((resolve) => { setImmediate(resolve); });
  const first = h.scheduler.submit({ prompt: 'five' }); // with: in the run the construction returned in
  await rest();
  h.scheduler.echo('at rest'); // rest: nothing written since the recorder's own setImmediate ran
  await rest();
  starts[0]();
  h.scheduler.echo('after a silent settlement'); // busy: the executor's promise settled since that rest point
  await first;
  await rest();
  const value = await h.scheduler.later('x', 1); // rest
  h.scheduler.echo(value); // settle: the continuation of later's settlement
  await null;
  h.scheduler.echo('after a job boundary'); // chain, generation 1 from the echo's return: one job after it, nothing written
  await rest();
  const again = await h.scheduler.later('y', 1); // rest
  await null;
  h.scheduler.echo(again); // chain, generation 1 of later's settlement: one job after the settlement's own
  queueMicrotask(() => { h.scheduler.echo('in another job'); }); // chain, generation 1 from the echo's return (O0i: queued before the next call, which split that chain); never with, its job holds another call's stamp
  h.scheduler.echo('in the same run'); // with: in the run the echo before it returned in
  await rest();
  // A recorder timer due before the recorder's next setImmediate (Bun runs the timers of the next turn first, and the
  // spin makes this one due whatever the load): its fire is at rest because a timer callback starts with no job queued.
  const fired = h.scheduler.laterAt(1);
  for (const until = performance.now() + 5; performance.now() < until;);
  await fired;
  expect(starts.length).toBe(1);
});

// Each way of awaiting a member, the echo after it with the mark it must get (checks.mjs `settle-window`). A
// settlement's window holds only the reactions its own settlement queued: one microtask later is not in it.
test('a settlement\'s window holds only the reactions it queued', async () => {
  const s = harness().scheduler;
  const rest = () => new Promise((resolve) => { setImmediate(resolve); });
  await rest();
  await s.settleAfter(1);
  s.echo('directly'); // settle
  await rest();
  await s.settleAfter(0);
  s.echo('already settled'); // settle: its promise was settled when it returned
  for (const k of [0, 1, 2, 3, 19]) {
    await rest();
    const kept = s.settleAfter(2);
    for (let i = 0; i < k; i += 1) await null;
    s.echo(`kept ${k}`); // with for 0, else busy: a chain beside the kept promise is never in its window
    await kept;
  }
  await rest();
  const kept = s.settleAfter(2);
  await kept;
  s.echo('kept, awaited before it settles'); // settle
  await rest();
  const wrapper = async () => { await s.settleAfter(1); s.echo('in a function that awaits it'); }; // settle
  await wrapper();
  s.echo('after that function'); // chain, generation 1 from the inner echo's return (the function's promise settled then)
  await rest();
  await s.settleAfter(1).then(() => { s.echo('in a then'); }).then(() => { s.echo('in the then of that then'); }); // settle, chain 1 from the first echo's return
  await rest();
  await Promise.all([s.settleAfter(1), s.settleAfter(1)]);
  s.echo('after Promise.all'); // chain, generation 1 of the later settlement
  await rest();
  const first = s.gate();
  const second = s.gate();
  s.open();
  await second;
  s.echo('after the second of two settled in one run'); // settle: its own settlement was written last
  await rest();
  const third = s.gate();
  const fourth = s.gate();
  s.open();
  await third;
  s.echo('after the first of two settled in one run'); // chain, generation 0: the other settlement was written before its window opened
  await Promise.all([first, fourth]);
  await rest();
  // Two timers of the test's own, due at once, so fired in one timer phase, before the recorder's next probe: the
  // second's entry is the rest point the echo after it stands on, whatever the load.
  await new Promise((resolve) => { setTimeout(() => { s.echo('in a test timer'); }, 1); setTimeout(resolve, 1); }); // rest
  s.echo('in the next test timer of that phase'); // rest: a timer callback starts with no job queued
});

// Fake timers (O0c review 3, B1): a fake clock runs timer callbacks from the test's own code, with microtasks still
// queued, so no such entry is a rest point (checks.mjs `fake-timers`). `settleAfter(3)` still has jobs queued when
// the fake clock runs the callback.
test('under fake timers a test timer the fake clock runs is no rest point (advanceTimersByTime)', async () => {
  const s = harness().scheduler;
  await rest();
  jest.useFakeTimers();
  try {
    const busy = s.settleAfter(3); // rest
    await null;
    setTimeout(() => { s.echo('in a fake timer'); }, 10);
    jest.advanceTimersByTime(20); // the echo: busy
    await busy;
  } finally { jest.useRealTimers(); }
});

test('under fake timers a test timer the fake clock runs is no rest point (runAllTimers, through vi)', async () => {
  const s = harness().scheduler;
  await rest();
  vi.useFakeTimers();
  try {
    const busy = s.settleAfter(3); // rest
    await null;
    setTimeout(() => { s.echo('in a fake timer'); }, 10);
    vi.runAllTimers(); // the echo: busy
    await busy;
  } finally { vi.useRealTimers(); }
});

test('under fake timers the recorder\'s own timer is no rest point either', async () => {
  const s = harness().scheduler;
  await rest();
  jest.useFakeTimers();
  try {
    const later = s.later('x', 5); // rest: its timer is the recorder's, over the native setTimeout, which the fake clock owns now
    await null;
    jest.advanceTimersByTime(10); // the fire: busy
    expect(await later).toBe('x');
  } finally { jest.useRealTimers(); }
});

// Two real timers of the test's own, set before fake timers are installed and fired by the event loop while they are
// (in one timer phase, before the recorder's next probe): while fake timers are installed no timer entry is a rest
// point, so the second echo is busy. The thread is held until both timers are overdue, so that they fire in the same
// timer phase on every machine: left to the clock, a slow runner fired them in two phases with a probe between, and
// the second echo was then at rest in one recording and busy in the other.
test('while fake timers are installed even a real timer\'s entry is no rest point', async () => {
  const s = harness().scheduler;
  await rest();
  const fired = new Promise((resolve) => { setTimeout(() => { s.echo('first real timer'); }, 1); setTimeout(() => { s.echo('second real timer'); resolve(); }, 1); });
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20);
  jest.useFakeTimers();
  try { await fired; } finally { jest.useRealTimers(); }
});

test('fake timers installed and removed mid-test, the clock set while they are: a real timer after them is a rest point again', async () => {
  const s = harness().scheduler;
  await rest();
  jest.useFakeTimers();
  jest.setSystemTime(new Date(1_800_000_000_000));
  const busy = s.settleAfter(3); // rest
  await null;
  setTimeout(() => { s.echo('in a fake timer'); }, 1);
  jest.advanceTimersByTime(5); // busy
  await busy;
  jest.useRealTimers();
  jest.setSystemTime();
  await new Promise((resolve) => { setTimeout(() => { s.echo('in a real timer after them'); resolve(); }, 1); }); // rest
});

test('setSystemTime alone installs no fake timers: a real timer is a rest point', async () => {
  const s = harness().scheduler;
  await rest();
  jest.setSystemTime(new Date(1_800_000_000_000));
  try { await new Promise((resolve) => { setTimeout(() => { s.echo('in a real timer'); resolve(); }, 1); }); } finally { jest.setSystemTime(); } // rest
});

// Work the scheduler queues of its own, outside its options (O0c review 3, S4; checks.mjs `own-macrotask`): after it
// no input is at rest. Each route its own case, since the first one ends rest marks for the case. The test waits for
// that work by order, not by time: a wait of its own queued behind it through the same route (each route runs its
// callbacks in the order they were queued), then a real timer of its own, whose entry is a rest point the work's
// note must keep from marking the next call (a timer or sleep of 1 ms runs before it by its deadline). A 5 ms timer
// alone raced the work: Bun runs an immediate or a message queued from an immediate's continuation in the next
// turn, after any timer due by then, and a runner that stalled the thread for 5 ms after the timer was set fired the
// timer first (CI run 46928792282).
const queuedBehind = {
  setImmediate: () => new Promise((resolve) => { setImmediate(resolve); }),
  postMessage: () => new Promise((resolve) => { const channel = new MessageChannel(); channel.port1.onmessage = () => { channel.port1.close(); resolve(); }; channel.port2.postMessage(0); }),
};
for (const route of ['setTimeout', 'setInterval', 'setImmediate', 'Bun.sleep', 'postMessage']) {
  test(`a scheduler that queues work of its own through ${route}: no rest mark after it`, async () => {
    const s = harness().scheduler;
    await rest();
    s.queueOwn(route); // rest
    await queuedBehind[route]?.();
    await new Promise((resolve) => { setTimeout(resolve, 5); });
    expect(s.ownWork()).toBe(1); // busy
  });
}

test('a scheduler that queues microtasks and ticks of its own keeps its rest marks', async () => {
  const s = harness().scheduler;
  await rest();
  s.queueOwn('queueMicrotask'); // rest
  s.queueOwn('nextTick'); // with
  await new Promise((resolve) => { setTimeout(resolve, 5); });
  expect(s.ownWork()).toBe(2); // rest
});

// What the recorder changes in what a test sees (O0c review 3, S2 and S3; checks.mjs `timer-globals`,
// `promise-identity`): the wrapped timer globals keep their own properties, util.promisify's custom function among
// them, and two calls answered with one promise get one promise.
test('the wrapped timer globals keep their name, length and promisified form', async () => {
  const s = harness().scheduler;
  const custom = promisify.custom;
  const woke = await promisify(setTimeout)(1, 'woke').catch((error) => error.name);
  s.echo([
    setTimeout.name, setTimeout.length === timers.setTimeout.length, setTimeout[custom] === timerPromises.setTimeout,
    setImmediate.name, setImmediate.length === timers.setImmediate.length, setImmediate[custom] === timerPromises.setImmediate,
    setInterval.name, setInterval.length === timers.setInterval.length, woke,
  ]);
});

test('a member that answers two calls with one promise answers with one promise under the recorder too', async () => {
  const s = harness().scheduler;
  const first = s.memo();
  const second = s.memo();
  s.echo([first === second, await first, await second]);
});

let carried = null;
test('leaves a recorder timer for the next test', () => {
  carried = harness().scheduler.laterAt(30);
  expect(typeof carried.then).toBe('function');
});

test('reads the clock after the previous test\'s timer fired', async () => {
  const at = await carried;
  const h = harness();
  expect(h.scheduler.echo([at, Date.now()]).length).toBe(2);
});

const pending = [];
let leftOver = null;
test('leaves a timer for the next test', () => {
  const h = harness({ scheduleTimeout: (fn) => { pending.push(fn); return pending.length; }, cancelTimeout: () => {} });
  leftOver = h.scheduler.later('late', 10);
  expect(pending.length).toBe(1);
});

test('fires the timer the previous test left', async () => {
  for (const fire of pending.splice(0)) fire();
  expect(await leftOver).toBe('late');
});

// The continuation chain (package O0h, checks.mjs `chain-marks`): a chain ends at anything its windows write (here a
// port's answer, settled by the test in a window), at a promise that went in and that the test settles in a window,
// and at its last generation; the chain from an input's return goes on through the jobs queued before an input in the
// same run (O0i: that input splits it) and ends when another job of its window writes after that return; an input
// after a test timer stands on that timer's entry (rest), never on a chain.
test('a continuation chain ends where its windows write, at a watched promise, and before a timer', async () => {
  const starts = [];
  const s = harness({ executor: { start: () => new Promise((resolve) => { starts.push(resolve); }) } }).scheduler;
  const submitted = s.submit({ prompt: 'chain' }); // with: in the construction's run
  await rest();
  await s.settleAfter(1); // rest
  starts[0](); // the executor's promise, settled in the settlement's window: its answer is written one generation on
  await null;
  s.echo('after an answer in the chain'); // busy: the answer was written in a window before it
  await submitted;
  let release;
  const held = new Promise((resolve) => { release = resolve; });
  await rest();
  s.echo([held]); // rest: a promise that went in
  await s.settleAfter(2); // rest
  release(true); // settled in the window, with no event
  await null;
  s.echo('after a watched promise settled'); // busy
  await rest();
  await s.settleAfter(1); // rest
  for (let i = 0; i < 2; i += 1) await null;
  s.echo('two generations on'); // chain, generation 2 of that settlement
  await rest();
  await s.settleAfter(1); // rest
  const controller = new AbortController();
  const aborted = s.waitForAbort({ signal: controller.signal }); // settle
  queueMicrotask(() => { s.echo('queued before an abort in the same run'); }); // chain, generation 1 from the wait's return: queued before the abort, which split that chain
  controller.abort('now'); // with: in the run the wait returned in
  await aborted;
  await rest();
  const settled = s.settleAfter(1); // rest
  const later = new AbortController();
  void settled.then(() => { s.waitForAbort({ signal: later.signal }); queueMicrotask(() => { s.echo('queued after a wait whose window another job wrote'); }); }); // settle; busy: the chain from the wait's return ended where another job of its window wrote
  void settled.then(() => { later.abort('later'); }); // busy: another job of the window the wait was written in
  await settled;
  await new Promise((resolve) => { setTimeout(resolve, 1); });
  s.echo('after a test timer'); // rest: the timer's entry is a rest point; the chain ended long before
});

// A port whose code runs the microtask queue before it returns (Bun's expect().rejects does): its answer is marked
// `drained`, and the comparison of the case ends at its call (trace.mjs casePlacement).
test('a port that runs the microtask queue inside it is marked drained', async () => {
  const later = () => new Promise((resolve, reject) => { queueMicrotask(() => { reject(new ToyError('toy_drain', 'drained')); }); });
  const s = harness({ executor: { start: () => { expect(later()).rejects.toThrow('drained'); return Promise.resolve(); } } }).scheduler;
  await s.submit({ prompt: 'drained' });
});

// A member called inside the compared prefix and again past the case's first busy input (the census places a member
// by its first call: its `last-call` plant).
test('a member called inside the compared prefix and again after the first busy input', async () => {
  const starts = [];
  const s = harness({ executor: { start: () => new Promise((resolve) => { starts.push(resolve); }) } }).scheduler;
  const first = s.submit({ prompt: 'one' }); // with: in the construction's run
  await rest();
  starts[0]();
  s.echo('after a silent settlement'); // busy
  const second = s.submit({ prompt: 'two' });
  await rest();
  starts[1]();
  await Promise.all([first, second]);
});

// The end of a drain the test's own code runs (O0i, checks.mjs `continuation-marks`): Bun's expect().resolves on a
// pending promise runs the microtask queue to its end before it returns, so the call after it is `drain`; a call the
// test queued to run inside that drain is busy (the drain had not ended), and so is one after an expect whose promise
// was already settled (no drain ran, and events were written since the last one).
test('the end of a drain the test runs is a rest point, and an input inside the drain is not', async () => {
  const s = harness().scheduler;
  await rest();
  await expect(s.settleAfter(2)).resolves.toBe(2); // rest
  s.echo('after a drain'); // drain: the matcher returned with the queue empty
  await rest();
  const pending = s.settleAfter(3); // rest
  queueMicrotask(() => { s.echo('inside the drain'); }); // busy: it runs inside the drain, which has not ended
  await expect(pending).resolves.toBe(3);
  s.echo('after the second drain'); // drain
  await rest();
  const settled = s.memo(); // rest
  await null;
  await expect(settled).resolves.toBe('memo');
  s.echo('after an expect that ran no drain'); // busy: no drain ran, and the call is in no window of the memo's settlement
});

// The continuation of a port call (O0i): the jobs the test's code of a port queued while it ran are its generation 1,
// so a call the test makes after awaiting a deferred that port resolved is `chain` from the port, and an async port's
// own promise, settled by its own continuation, is `chain` from the port at generation 2. A port whose code made an
// input has no continuation: the scheduler's jobs for that input were queued among the jobs its code queued.
test('the jobs a port\'s code queues are a continuation of that port call', async () => {
  let entered;
  const started = new Promise((resolve) => { entered = resolve; });
  const s = harness({ executor: { start() { entered(); return Promise.resolve(); } } }).scheduler;
  await rest();
  const submitted = s.submit({ prompt: 'port' }); // rest
  await started;
  s.echo('after a deferred the port resolved'); // chain from the executor's call, generation 1
  await submitted;
  await rest();
  const t = harness({ executor: { async start() { await null; } } }).scheduler; // rest
  await t.submit({ prompt: 'async port' }); // with; the executor's answer: chain from its call, generation 2
  await rest();
  let inside;
  const reached = new Promise((resolve) => { inside = resolve; });
  const u = harness({ executor: { start(task, control) { inside(); void control.markAccepted(); return Promise.resolve(); } } }).scheduler; // rest
  const third = u.submit({ prompt: 'a port that makes an input' }); // with
  await reached;
  u.echo('after a port that made an input'); // busy: that port's code wrote, so its jobs are no continuation
  await third;
});

// A continuation goes on past its first input (O0i): an answer the test settled before an input it made in the same job
// is placed in the generation after it, in the continuation that input split (from a settlement: `s`; from the return
// of an input whose chain had not opened yet: `r`), never behind the scheduler's work for that input.
test('a continuation goes on past its first input through the jobs queued before it', async () => {
  const starts = [];
  const s = harness({ executor: { start: () => new Promise((resolve) => { starts.push(resolve); }) } }).scheduler;
  const first = s.submit({ prompt: 'one' }); // with: in the construction's run
  const second = s.submit({ prompt: 'two' }); // with
  await rest();
  await s.settleAfter(1); // rest
  starts[0](); // settled before the next call, in the settlement's window
  s.echo('after a resolve in the same job'); // settle; the executor's answer: chain, generation 1 of that settlement
  starts[1](); // settled after the echo returned, before the next call
  s.echo('again after a resolve'); // with; the second answer: chain from the first echo's return, generation 1
  await Promise.all([first, second]);
});

// A test timer's callback (O0i): its jobs are a chain that gives no mark (an input in it is `rest`), so the chain from
// the return of a call placed there goes on: a call one job later is `chain` from that return.
test('the chain from the return of a call placed at rest in a test timer\'s jobs goes on', async () => {
  const s = harness().scheduler;
  await new Promise((resolve) => { setTimeout(resolve, 1); });
  s.echo('polled at rest'); // rest: in the jobs the timer's callback queued
  await null;
  s.echo('one job after a call placed at rest'); // chain from that echo's return, generation 1
});
