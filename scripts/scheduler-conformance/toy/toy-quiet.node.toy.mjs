// The quiet run's toy (package X3b-2b), on Electron's Node under node:test,
// where the recorder sees jobs and asynchronous resources through async_hooks:
// every test builds the toy and calls `ownWork` (the probe) after microtasks
// only, with no rest point between. The recorder may place the probe `quiet`
// only when every run since the case's schedulers were last idle (the
// construction, then synchronous member calls) queued no job; a run that queued
// a promise reaction, a microtask, a thenable's adoption or a tick leaves the
// probe `busy`, and there the probe answers 0 although at quiescence it would
// answer 1, so a replay that delivered it `quiet` would differ. checks.mjs (`quiet-marks`)
// checks each test's marks by name. Named *.toy.mjs so that no suite
// discovers it.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createManagedTaskScheduler } from './toy-scheduler.mjs';

const make = () => createManagedTaskScheduler({
  executor: { async start() {} },
  persistence: { async load() { return null; }, async save() {} },
});

test('quiet: the first call after the construction, microtasks later', async () => {
  const scheduler = make();
  await null;
  await null;
  assert.equal(scheduler.ownWork(), 0);
});

test('quiet: synchronous calls that queued nothing keep the case idle', async () => {
  const scheduler = make();
  await null;
  assert.equal(scheduler.echo(1), 1);
  assert.equal(scheduler.echo(2), 2);
  await null;
  assert.equal(scheduler.ownWork(), 0);
});

for (const route of ['then2', 'microtask2', 'thenable2', 'nextTick']) {
  test(`busy: a call that queued work through ${route}`, async () => {
    const scheduler = make();
    await null;
    assert.equal(scheduler.queueOwn(route), route);
    await null;
    assert.equal(scheduler.ownWork(), 0);
  });
}

test('busy: a quiet call that arrived while work was queued does not make the case idle', async () => {
  const scheduler = make();
  await null;
  scheduler.queueOwn('then2');
  assert.equal(scheduler.echo(1), 1);
  await null;
  assert.equal(scheduler.ownWork(), 0);
});
