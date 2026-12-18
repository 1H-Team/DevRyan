// The recording wrapper of the change-runtime mode: runs a scenario's driver
// (changes-scenarios.mjs) against the reference runtime in this process and
// records every call at the runtime's seam: its input (input streams as item
// lists), its clock, its result or error, its summary steps, each
// constructor callback with its arguments and answer in order, and how far
// each input stream was read. File steps between calls are recorded too.
// Started by the harness as a process of its own with the arm's environment
// (stage HOME, Git configuration, the git shim first on PATH), so every Git
// command it runs is the same as an arm's.
//
//   CHANGES_RECORDER='{"mode":"record"|"fixture","scenario","stage","out","libDir"}' node changes-recorder.mjs
//
// `fixture` runs the scenario's `prepare` instead (a store written by
// another process before the scenario starts) and records nothing.
import { writeFileSync } from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { encodeValue } from './dual-run-codec.mjs';
import { comparableError, createChangeService, currentCall, loadChangeLib } from './changes-service.mjs';
import { BASE_CLOCK, CLOCK_STEP, STORE, STREAM_ITEMS, changeOptions, changeScenario, createFx, observerHandler } from './changes-scenarios.mjs';

const job = JSON.parse(process.env.CHANGES_RECORDER ?? '{}');
const lib = await loadChangeLib(job.libDir);
const service = createChangeService(lib);
const scenario = changeScenario(job.scenario);
const options = changeOptions(scenario, job.stage);
const encode = (value) => encodeValue(lib.wire.encodeWireValue(value));
const recording = { service: 'changes', scenario: scenario.name, id: scenario.id, stage: job.stage, options: encodeValue(options),
  servicePid: process.pid, methods: service.methods, entries: [], streams: {} };

const callbacks = new Map();
service.open(options, async (observer, args) => {
  const list = callbacks.get(currentCall()?.id) ?? [];
  const entry = { observer, args: encode(args) };
  list.push(entry);
  try {
    const answer = await observerHandler(scenario, observer)(args, { stage: job.stage });
    entry.answer = encode(answer);
    return answer;
  } catch (error) { entry.error = comparableError(lib, error); throw error; }
});

let seq = 0, nextStream = 1;
const liveItems = new Map();
// An input stream as the process arm sees one: each `next()` is one pull.
const inputStream = (items, state) => {
  let index = 0, done = false;
  return {
    [Symbol.asyncIterator]() { return this; },
    async next() {
      if (done) return { done: true, value: undefined };
      state.pulled += 1;
      if (index >= items.length) { done = true; return { done: true, value: undefined }; }
      return { done: false, value: items[index++] };
    },
    async return() { if (!done) { done = true; state.returned = true; } return { done: true, value: undefined }; },
  };
};
const start = (method, args) => {
  const record = { kind: 'call', seq: ++seq, method, clock: BASE_CLOCK + seq * CLOCK_STEP, streams: {} };
  const wire = lib.wire.encodeWireValue(args, { onStream: (iterable) => {
    const id = nextStream++;
    liveItems.set(id, iterable[STREAM_ITEMS] ?? []);
    recording.streams[id] = encodeValue(liveItems.get(id));
    record.streams[id] = { pulled: 0, returned: false };
    return id;
  } });
  record.args = encodeValue(wire);
  const live = lib.wire.decodeWireValue(wire, { toStream: (id) => inputStream(liveItems.get(id), record.streams[id]) });
  callbacks.set(record.seq, []);
  const done = service.invoke(method, live, { id: record.seq, clock: record.clock }).then((outcome) => {
    record.ok = !outcome.failed;
    record.steps = outcome.steps;
    if (outcome.failed) record.error = comparableError(lib, outcome.failure); else record.value = encode(outcome.result);
    record.callbacks = callbacks.get(record.seq);
    callbacks.delete(record.seq);
    return { ok: record.ok, value: outcome.result, error: outcome.failure };
  });
  return { record, done };
};

const rt = {
  async call(method, ...args) {
    const { record, done } = start(method, args);
    recording.entries.push(record);
    return done;
  },
  async together(list) {
    const started = list.map(([method, ...args]) => start(method, args));
    recording.entries.push({ kind: 'group', calls: started.map((entry) => entry.record) });
    return Promise.all(started.map((entry) => entry.done));
  },
};
const fx = createFx(job.stage, (step) => recording.entries.push({ kind: 'fx', ...step }));

// Fixture mode: rewrite the owner of a pending operation (S12), as another process would have left it.
const setOwner = async (directory, sessionID, callID, pid) => {
  const { openChangeStore, changeKey } = await import(pathToFileURL(path.join(job.libDir, 'session-changes-store.js')).href);
  const { realpath } = await import('node:fs/promises');
  const key = changeKey(await realpath(directory)), storage = path.join(job.stage, STORE);
  const store = await openChangeStore(storage, path.join(storage, key, 'git'));
  const id = changeKey(`${sessionID}\0${callID}`), op = await store.get(`operations/${id}.json`);
  op.ownerPID = pid;
  for (const name of [`operations/${id}.json`, `timeline/${String(op.createdAt).padStart(16, '0')}-${id}.json`, `pending/${id}.json`]) store.set(name, op);
  await store.commit();
};

try {
  if (job.mode === 'fixture') await scenario.prepare(rt, fx, { stage: job.stage, setOwner });
  else {
    await scenario.drive(rt, fx, { stage: job.stage });
    writeFileSync(job.out, `${JSON.stringify(recording)}\n`);
  }
  process.exit(0);
} catch (error) {
  console.error(error);
  process.exit(1);
}
