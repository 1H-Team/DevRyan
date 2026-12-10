#!/usr/bin/env node
// The X6a measurement (docs/TESTING.md, "The client engine as WebAssembly"; refactor plan section 0c, checkpoint 4):
// the event reducer and the part-delta path driven the way the React UI's event pipeline drives them, by the
// TypeScript engine and by the Rust engine built to WebAssembly, in the same process kind, on the same events.
//
//   node scripts/client-engine-wasm/measure.mjs [--rounds=3] [--seconds=20] [--rates=50,200,1000]
//        [--runtimes=electron,bun] [--arms=ts,wasm-event,wasm-frame,wasm-records] [--build] [--json=<file>] [--keep-artifacts]
//
// What runs. The S1 spike's 5,000-message session (fixture.mjs, its SHA-256 checked) is replayed as 14,761 events in
// a burst, then a turn is streamed into it at each rate for `--seconds`, paced in real time. Every event arrives as
// JSON text (a WebSocket frame) and goes through a copy of the pipeline's directory queue (`enqueueEvent`: the
// coalescing of deltas and snapshots by key, the 24 ms streaming frame, the 33 ms frame, the flush at depth 8), then
// the flush applies it the way `applyStreamingEventBatch` and `handleEvent` do, into a zustand store, whose state is
// what React reads. The arms differ only in what applies the flush:
// - `ts`: the product's TypeScript (`event-reducer.ts`, `event-batch.ts`, `part-delta.ts`, `part-change-hints.ts`,
//   zustand), bundled from packages/ui with Bun into scratch;
// - `wasm-event`: the module, one call per event (the event's JSON text in, a patch out when the state the UI reads
//   changed), the queue in JavaScript and its delta coalescing a call into the module;
// - `wasm-frame`: the module holds the queue too: one call per arriving event (its text), one call per flush (one
//   patch);
// - `wasm-records`: as `wasm-frame`, but the mirror keeps its `part` object and changes its members in place, and the
//   changed message keys are handed over instead of the part-change hints (the store contract proposed for X6b).
// In every module arm the state lives in the module and the store holds the mirror the patches keep (the loader).
//
// What is measured, per arriving event: `proc`, the time spent on it (parsing and queueing it, then its flush from
// start to the store holding the state that shows it), and `e2e`, from its scheduled arrival to that point (with the
// pipeline's frame wait, the same in every arm). Per run: CPU (process.cpuUsage), memory (process.memoryUsage after a
// collection, once the session is loaded and after the stream; the peak resident size; the module's memory, which
// never shrinks), and the digest of the final state's `message`, `part` and `session_status`. A second, untimed pass
// per arm runs the same events on a virtual clock (the same flushes in every arm) and checks that every arm ends in
// the same state, that the arms keeping the store contract replace the same objects at every flush (React's
// reference stability) and every arm the same records, that `wasm-records` hands over exactly the changed keys, and
// that the module's own state equals the mirror. A breakdown pass per module arm times the loader's input writes,
// each export and the patch reading over the stream. Arms alternate within a round; each run is its own process; the load average is
// recorded before each. Exit codes: 0 the measurement ran and the states agree, 1 they differ or a run failed, 64 usage.
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { loadavg } from 'node:os';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(here, '..', '..');
const UI = path.join(ROOT, 'packages', 'ui');
const LOADER = path.join(ROOT, 'packages', 'native', 'crates', 'client-engine-wasm', 'loader.mjs');
const STREAMING_FLUSH_FRAME_MS = 24;
const FLUSH_FRAME_MS = 33;
const STREAMING_FLUSH_QUEUE_DEPTH = 8;
const ARMS = ['ts', 'wasm-event', 'wasm-frame', 'wasm-records'];
/** The arms that keep the product's store contract (every changed slice is a new object). */
const CONTRACT_ARMS = ['ts', 'wasm-event', 'wasm-frame'];
const RUN_DEADLINE_MS = 600000;
const usage = 'usage: measure.mjs [--rounds=3] [--seconds=20] [--rates=50,200,1000] [--runtimes=electron,bun] [--arms=ts,wasm-event,wasm-frame,wasm-records] [--build] [--json=<file>] [--keep-artifacts]';

// ------------------------------------------------------------------ the pipeline's directory queue (event-pipeline.ts)

/** `enqueueEvent`'s queue half, with `coalesce` for `coalescePartDeltaValue`. Entries keep the arrival's text. */
class DirectoryQueue {
  constructor(coalesce) {
    this.coalesce = coalesce;
    this.queue = [];
    this.coalesced = new Map();
  }

  static key(payload) {
    const props = payload.properties;
    if (payload.type === 'session.status') return `session.status:${props.sessionID}`;
    if (payload.type === 'lsp.updated') return 'lsp.updated';
    if (payload.type === 'message.part.delta') return `message.part.delta:${props.messageID}:${props.partID}:${props.field}`;
    if (payload.type === 'message.part.updated') {
      const part = props.part;
      if (part?.messageID && part.id) return `message.part.updated:${part.messageID}:${part.id}`;
    }
    return undefined;
  }

  static streaming(payload) {
    if (payload.type === 'message.part.delta') return true;
    if (payload.type === 'message.part.updated') return payload.properties.part?.type === 'text' || payload.properties.part?.type === 'reasoning';
    return false;
  }

  enqueue(payload, text) {
    if (payload.type === 'message.part.delta') {
      const props = payload.properties;
      if (props.messageID && props.partID) this.coalesced.delete(`message.part.updated:${props.messageID}:${props.partID}`);
    }
    if (payload.type === 'message.part.updated') {
      const part = payload.properties.part;
      if (part?.messageID && part.id) {
        const prefix = `message.part.delta:${part.messageID}:${part.id}:`;
        for (const key of this.coalesced.keys()) if (key.startsWith(prefix)) this.coalesced.delete(key);
      }
    }
    const streaming = DirectoryQueue.streaming(payload);
    const key = DirectoryQueue.key(payload);
    if (key) {
      const at = this.coalesced.get(key);
      if (at !== undefined) {
        if (payload.type === 'message.part.delta') {
          const previous = this.queue[at].event;
          const incoming = payload.properties;
          const event = { ...payload, properties: { ...incoming, delta: this.coalesce(typeof incoming.field === 'string' ? incoming.field : '', previous.properties.delta, incoming.delta) } };
          this.queue[at] = { event, text: undefined };
        } else {
          this.queue[at] = { event: payload, text };
        }
        return { streaming, flushNow: streaming && this.queue.length >= STREAMING_FLUSH_QUEUE_DEPTH };
      }
      this.coalesced.set(key, this.queue.length);
    }
    this.queue.push({ event: payload, text });
    return { streaming, flushNow: streaming && this.queue.length >= STREAMING_FLUSH_QUEUE_DEPTH };
  }

  take() {
    const entries = this.queue;
    this.queue = [];
    this.coalesced.clear();
    return entries;
  }

  get length() {
    return this.queue.length;
  }
}

// ------------------------------------------------------------------ the arms

function freshState(INITIAL_STATE) {
  return {
    ...INITIAL_STATE,
    session: [], session_status: {}, session_diff: {}, todo: {}, permission: {}, question: {},
    mcp: {}, lsp: [], session_user_activity: {}, revert_transaction: {}, message: {}, part: {},
  };
}

/** `handleEvent` as far as the reducer goes, on `store` (`sync-context.tsx`). */
function typescriptArm(ts) {
  const store = ts.createStore(() => freshState(ts.INITIAL_STATE));
  const routing = new Map();
  const callbacks = { onSetSessionTodo: () => undefined, resolveSessionIDForMessage: (messageID) => routing.get(messageID) };
  const queue = new DirectoryQueue((field, previous, incoming) => (field === 'text' || field === 'output' ? ts.appendStreamingFieldDelta(field, previous, incoming) : previous + incoming));
  const apply = (event, batch) => {
    const target = batch?.source === store ? batch.staged : store;
    const current = target.getState();
    const draft = batch ? batch.draft(current, event) : ts.createEventDraft(current, event);
    const result = ts.applyDirectoryEvent(draft, event, callbacks);
    if (typeof result === 'boolean' ? result : result.changed) target.setState(draft);
    if (event.type === 'message.updated') routing.set(event.properties.info.id, event.properties.info.sessionID);
  };
  return {
    store,
    arrive(text) {
      return queue.enqueue(JSON.parse(text), text);
    },
    flush() {
      const events = queue.take().map((entry) => entry.event);
      ts.applyStreamingEventBatch({
        events,
        resolveStore: () => store,
        resolveSession: (event) => (event.type === 'message.part.delta' ? routing.get(event.properties.messageID) : undefined),
        apply,
      });
    },
    queued: () => queue.length,
    engineJson: () => null,
    memoryBytes: () => 0,
  };
}

/**
 * The module arms: the store holds the loader's mirror. With `records` (the `wasm-records` arm) the `part` slice is
 * stable and changed in place, and the changed message keys are handed over with each commit instead of the
 * part-change hints.
 */
function wasmArm(ts, engine, frame, records = false) {
  const initial = freshState(ts.INITIAL_STATE);
  const store = ts.createStore(() => engine.init(JSON.stringify(initial)));
  let changedRecords = [];
  const commit = (mirror) => {
    if (mirror === undefined) {
      changedRecords = [];
      return;
    }
    const previous = store.getState();
    if (records) changedRecords = engine.changedPartKeys();
    else if (mirror.part !== previous.part) for (const key of engine.changedPartKeys()) ts.hintPartChange(mirror.part, previous.part, key);
    store.setState(mirror);
  };
  if (frame) {
    return {
      store,
      arrive: (text) => engine.enqueue(text),
      flush: () => commit(engine.flush(Date.now())),
      queued: () => engine.queueLength(),
      engineJson: () => engine.stateJson(),
      memoryBytes: () => engine.memoryBytes(),
      timings: () => engine.timings(),
      ...(records ? { changedRecords: () => changedRecords } : {}),
    };
  }
  const queue = new DirectoryQueue((field, previous, incoming) => engine.coalesce(field, previous, incoming));
  return {
    store,
    arrive: (text) => queue.enqueue(JSON.parse(text), text),
    flush() {
      for (const entry of queue.take()) commit(engine.apply(entry.text ?? JSON.stringify(entry.event), Date.now()));
      commit(engine.end());
    },
    queued: () => queue.length,
    engineJson: () => engine.stateJson(),
    memoryBytes: () => engine.memoryBytes(),
    timings: () => engine.timings(),
  };
}

// ------------------------------------------------------------------ the driver

const sleeper = new Int32Array(new SharedArrayBuffer(4));
const realClock = {
  now: () => performance.now(),
  sleepUntil(target) {
    const wait = target - performance.now();
    if (wait > 0) Atomics.wait(sleeper, 0, 0, wait);
  },
};

function virtualClock() {
  let time = 0;
  return { now: () => time, sleepUntil(target) { if (target > time) time = target; } };
}

// Each flush ends its task, as the pipeline's timer callbacks do: objects a `WeakRef` was made for (the part-change
// hints' base) are kept alive until the task ends, so one long synchronous loop would keep every replaced part map.
const endTask = () => new Promise((resolve) => setImmediate(resolve));

/**
 * Delivers `texts` at `times` (ms after the start; `null`: all at once, a burst) through the arm, firing the queue's
 * timer as the pipeline schedules it (`scheduleDir`), and calls `onFlush` after each flush; each flush is its own task.
 */
async function drive(arm, texts, times, { clock = realClock, onFlush, lastFlush = 0 } = {}) {
  const proc = new Float64Array(texts.length);
  const e2e = new Float64Array(texts.length);
  const flushMs = [];
  const pending = [];
  let last = lastFlush;
  let due;
  const start = clock.now();
  const flush = () => {
    due = undefined;
    if (arm.queued() === 0) return;
    const began = clock.now();
    last = began;
    arm.flush();
    const ended = clock.now();
    flushMs.push(ended - began);
    for (const { index, scheduled, own } of pending) {
      proc[index] = own + (ended - began);
      e2e[index] = ended - scheduled;
    }
    pending.length = 0;
    onFlush?.();
  };
  for (let index = 0; index < texts.length; index += 1) {
    const scheduled = times ? start + times[index] : start;
    while (due !== undefined && due <= scheduled) {
      clock.sleepUntil(due);
      flush();
      await endTask();
    }
    clock.sleepUntil(scheduled);
    const picked = clock.now();
    const { streaming, flushNow } = arm.arrive(texts[index]);
    pending.push({ index, scheduled, own: clock.now() - picked });
    if (flushNow) {
      flush();
      await endTask();
    } else if (due === undefined || streaming) {
      const now = clock.now();
      due = now + Math.max(0, (streaming ? STREAMING_FLUSH_FRAME_MS : FLUSH_FRAME_MS) - (now - last));
    }
  }
  while (arm.queued() > 0) {
    if (times && due !== undefined) clock.sleepUntil(due);
    flush();
    await endTask();
  }
  return { proc, e2e, flushMs, wallMs: clock.now() - start, last };
}

function percentiles(values) {
  const sorted = Float64Array.from(values).sort();
  const at = (q) => (sorted.length ? sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))] : 0);
  let sum = 0;
  for (const value of sorted) sum += value;
  return { n: sorted.length, p50: at(0.5), p95: at(0.95), p99: at(0.99), max: sorted.length ? sorted[sorted.length - 1] : 0, mean: sorted.length ? sum / sorted.length : 0 };
}

/** The loader's timings over the stream: `now` less `before`, ms rounded to µs. */
function since(now, before) {
  const out = {};
  for (const [name, value] of Object.entries(now)) {
    if (typeof value === 'number') out[name] = Math.round((value - before[name]) * 1000) / 1000;
    else out[name] = Object.fromEntries(Object.entries(value).map(([entry, row]) => [entry, { calls: row.calls - (before[name][entry]?.calls ?? 0), ms: Math.round((row.ms - (before[name][entry]?.ms ?? 0)) * 1000) / 1000 }]));
  }
  return out;
}

/** The first path where two JSON values differ (for a report when the mirror and the module disagree). */
function firstDifference(a, b, at = '') {
  if (a === b) return null;
  if (typeof a === 'string' && typeof b === 'string') {
    let index = 0;
    while (a[index] === b[index]) index += 1;
    return `${at}: strings of ${a.length} and ${b.length} units differ at ${index}: ${JSON.stringify(a.slice(Math.max(0, index - 20), index + 40))} vs ${JSON.stringify(b.slice(Math.max(0, index - 20), index + 40))}`;
  }
  if (typeof a !== 'object' || typeof b !== 'object' || a === null || b === null) return `${at}: ${JSON.stringify(a)?.slice(0, 120)} vs ${JSON.stringify(b)?.slice(0, 120)}`;
  const keys = Object.keys(a);
  const others = Object.keys(b);
  if (keys.join('\0') !== others.join('\0')) return `${at}: keys ${keys.slice(0, 8).join(',')} vs ${others.slice(0, 8).join(',')}`;
  for (const key of keys) {
    const found = firstDifference(a[key], b[key], `${at}.${key}`);
    if (found) return found;
  }
  return null;
}

const sliceJson = (state) => JSON.stringify({ message: state.message, part: state.part, session_status: state.session_status });
const digest = (text) => createHash('sha256').update(text).digest('hex');

/** The objects a flush replaced, as names: the slices, their keys, list members by id, and members of those. */
function replaced(previous, next) {
  const out = [];
  for (const slice of ['message', 'part', 'session_status']) {
    const before = previous[slice];
    const after = next[slice];
    for (const key of Object.keys(after)) {
      const x = before[key];
      const y = after[key];
      if (x === y) continue;
      out.push(`${slice}:${key}`);
      if (Array.isArray(x) && Array.isArray(y)) {
        const old = new Map(x.map((item) => [item?.id, item]));
        for (const item of y) {
          const was = old.get(item?.id);
          if (was === item) continue;
          out.push(`~${item?.id}`);
          if (was && typeof was === 'object') for (const member of Object.keys(item)) if (typeof item[member] === 'object' && item[member] !== was[member]) out.push(`~${item?.id}.${member}`);
        }
      } else if (x && y && typeof x === 'object' && typeof y === 'object') {
        for (const member of Object.keys(y)) if (x[member] !== y[member]) out.push(`.${member}`);
      }
    }
    for (const key of Object.keys(before)) if (!(key in after)) out.push(`-${slice}:${key}`);
  }
  return out.join(',');
}

function collect() {
  if (typeof globalThis.gc === 'function') globalThis.gc();
  else if (globalThis.Bun) globalThis.Bun.gc(true);
}

async function memory(arm) {
  await endTask();
  collect();
  const usage = process.memoryUsage();
  return { rss: usage.rss, heapUsed: usage.heapUsed, external: usage.external, arrayBuffers: usage.arrayBuffers, wasm: arm.memoryBytes() };
}

async function child(options) {
  const dir = options.dir;
  const ts = await import(pathToFileURL(path.join(dir, 'ts-engine.mjs')).href);
  const replay = JSON.parse(readFileSync(path.join(dir, 'replay.json'), 'utf8'));
  const stream = JSON.parse(readFileSync(path.join(dir, `stream-${options.rate}.json`), 'utf8'));
  const makeArm = async (timing) => {
    if (options.arm === 'ts') return typescriptArm(ts);
    const { loadClientEngine } = await import(pathToFileURL(LOADER).href);
    const records = options.arm === 'wasm-records';
    const engine = await loadClientEngine(readFileSync(path.join(dir, 'engine.wasm')), { timing, stableSlices: records ? ['part'] : [] });
    return wasmArm(ts, engine, options.arm !== 'wasm-event', records);
  };
  const streamTexts = [...stream.setup, ...stream.deltas, ...stream.finish];
  const interval = 1000 / options.rate;
  // The setup arrives at once, a token every 1/rate s, the finish right after the last token.
  const streamTimes = streamTexts.map((_, index) => (index < stream.setup.length ? 0 : Math.min(index - stream.setup.length + 1, stream.deltas.length) * interval));
  if (options.check) {
    // Untimed: a virtual clock gives every arm the same flushes; every flush's replaced objects are named, from a
    // shallow snapshot of the slices (a stable slice is changed in place). `identity` names every replaced object,
    // `records` all but the slices themselves (what the `wasm-records` arm keeps, by design).
    const arm = await makeArm(false);
    const hash = createHash('sha256');
    const recordsHash = createHash('sha256');
    const snapshot = (state) => ({ message: { ...state.message }, part: { ...state.part }, session_status: { ...state.session_status }, slices: { message: state.message, part: state.part, session_status: state.session_status } });
    let previous = snapshot(arm.store.getState());
    let flushes = 0;
    let handoffAgrees = true;
    const onFlush = () => {
      const state = arm.store.getState();
      const next = snapshot(state);
      const names = replaced(previous, next);
      const slices = ['message', 'part', 'session_status'].filter((slice) => previous.slices[slice] !== state[slice]);
      hash.update(`${slices.join(',')}|${names}\n`);
      if (arm.changedRecords) {
        // The handed-over keys are exactly the part keys whose records were replaced, added or deleted.
        const named = new Set(names.split(',').filter((name) => /^-?part:/.test(name)).map((name) => name.replace(/^-?part:/, '')));
        const handed = new Set(arm.changedRecords());
        if (named.size !== handed.size || [...named].some((key) => !handed.has(key))) handoffAgrees = false;
      }
      recordsHash.update(`${names}\n`);
      previous = next;
      flushes += 1;
    };
    const clock = virtualClock();
    const first = await drive(arm, replay, null, { clock, onFlush });
    await drive(arm, streamTexts, streamTimes, { clock, onFlush, lastFlush: first.last });
    const state = sliceJson(arm.store.getState());
    const engine = arm.engineJson();
    return { arm: options.arm, rate: options.rate, check: true, flushes, identity: hash.digest('hex'), records: recordsHash.digest('hex'), handoffAgrees: arm.changedRecords ? handoffAgrees : null, state: digest(state), engineState: engine === null ? null : digest(engine), engineAgrees: engine === null ? null : engine === state, difference: engine === null || engine === state ? null : firstDifference(JSON.parse(state), JSON.parse(engine)) };
  }
  const arm = await makeArm(options.breakdown);
  const loaded0 = await memory(arm);
  let cpu = process.cpuUsage();
  const replayRun = await drive(arm, replay, null);
  const replayCpu = process.cpuUsage(cpu);
  const loaded = await memory(arm);
  let peakRss = loaded.rss;
  let flushes = 0;
  const sample = () => {
    flushes += 1;
    if (flushes % 50 === 0) peakRss = Math.max(peakRss, process.memoryUsage().rss);
  };
  const timingsBefore = arm.timings?.();
  cpu = process.cpuUsage();
  const streamRun = await drive(arm, streamTexts, streamTimes, { onFlush: sample, lastFlush: replayRun.last });
  const streamCpu = process.cpuUsage(cpu);
  const breakdown = timingsBefore ? since(arm.timings(), timingsBefore) : null;
  const after = await memory(arm);
  const state = sliceJson(arm.store.getState());
  const engine = arm.engineJson();
  const resources = typeof process.resourceUsage === 'function' ? process.resourceUsage() : undefined;
  return {
    arm: options.arm,
    rate: options.rate,
    runtime: globalThis.Bun ? `bun ${globalThis.Bun.version}` : `node ${process.versions.node} v8 ${process.versions.v8}${process.versions.electron ? ` electron ${process.versions.electron}` : ''}`,
    replay: { events: replay.length, flushes: replayRun.flushMs.length, wallMs: replayRun.wallMs, cpuMs: (replayCpu.user + replayCpu.system) / 1000, proc: percentiles(replayRun.proc), flush: percentiles(replayRun.flushMs) },
    stream: {
      arrivals: streamTexts.length,
      deltas: stream.deltas.length,
      flushes: streamRun.flushMs.length,
      wallMs: streamRun.wallMs,
      cpuMs: (streamCpu.user + streamCpu.system) / 1000,
      proc: percentiles(streamRun.proc),
      procDeltas: percentiles(streamRun.proc.subarray(stream.setup.length, stream.setup.length + stream.deltas.length)),
      e2e: percentiles(streamRun.e2e),
      flush: percentiles(streamRun.flushMs),
    },
    memory: { initial: loaded0, loaded, after, peakRssSampled: Math.max(peakRss, after.rss), maxRss: resources ? resources.maxRSS * 1024 : null },
    breakdown,
    state: digest(state),
    engineState: engine === null ? null : digest(engine),
    engineAgrees: engine === null ? null : engine === state,
    difference: engine === null || engine === state ? null : firstDifference(JSON.parse(state), JSON.parse(engine)),
  };
}

// ------------------------------------------------------------------ the parent

function electronBinary() {
  return createRequire(path.join(ROOT, 'package.json'))('electron');
}

function runtimeCommand(runtime) {
  if (runtime === 'electron') return { command: electronBinary(), args: ['--expose-gc'], env: { ELECTRON_RUN_AS_NODE: '1' } };
  if (runtime === 'bun') return { command: process.env.DEVRYAN_BUN ?? 'bun', args: [], env: {} };
  if (runtime === 'node') return { command: process.execPath, args: ['--expose-gc'], env: {} };
  throw new Error(`unknown runtime ${runtime}`);
}

function runChild(runtime, args) {
  const { command, args: before, env } = runtimeCommand(runtime);
  const load = loadavg()[0];
  const ran = spawnSync(command, [...before, fileURLToPath(import.meta.url), '--child', ...args], {
    encoding: 'utf8', env: { ...process.env, ...env }, timeout: RUN_DEADLINE_MS, killSignal: 'SIGKILL', maxBuffer: 64 * 1024 * 1024,
  });
  if (ran.error || ran.status !== 0) throw new Error(`${runtime} ${args.join(' ')} failed (${ran.error?.message ?? `exit ${ran.status ?? ran.signal}`}):\n${String(ran.stderr).slice(-3000)}`);
  const lines = ran.stdout.trim().split('\n');
  return { ...JSON.parse(lines.at(-1)), load, loadAfter: loadavg()[0] };
}

async function prepare(dir, { seconds, rates, build }) {
  const fixture = await import(pathToFileURL(path.join(here, 'fixture.mjs')).href);
  const session = fixture.generateSession();
  const sha = fixture.sessionDigest(session);
  if (sha !== fixture.FIXTURE_SHA256) throw new Error(`the regenerated session is not the spike's (${sha})`);
  writeFileSync(path.join(dir, 'replay.json'), JSON.stringify(fixture.replayEvents(session).map((event) => JSON.stringify(event))));
  const streams = {};
  for (const rate of rates) {
    const { setup, deltas, finish, textUnits } = fixture.streamEvents(session, rate, seconds);
    const texts = (events) => events.map((event) => JSON.stringify(event));
    writeFileSync(path.join(dir, `stream-${rate}.json`), JSON.stringify({ setup: texts(setup), deltas: texts(deltas), finish: texts(finish) }));
    streams[rate] = { deltas: deltas.length, textUnits };
  }
  // The TypeScript arm: the product's modules bundled as they are, each from where its family's TypeScript is
  // (package X6b-r): the checkout of the commit client-reference.json pins the family at, else the working tree.
  // part-delta.ts is the part-delta family's; the reducer's own module and the modules inlined with it, the reducer's.
  const { clientPins, placeOf } = await import(pathToFileURL(path.join(ROOT, 'scripts', 'client-conformance', 'client-reference.mjs')).href);
  const pins = clientPins();
  const uiOf = (family) => placeOf(Object.hasOwn(pins, family) ? pins[family] : null).uiDir;
  const FAMILY_OF = { 'part-delta.ts': 'part-delta' };
  for (const family of ['part-delta', 'reducer']) if (Object.hasOwn(pins, family)) console.log(`ts arm: ${family}'s TypeScript from its client reference ${pins[family]} (${uiOf(family)})`);
  const zustand = createRequire(path.join(UI, 'package.json')).resolve('zustand/vanilla');
  const sync = (file) => JSON.stringify(path.join(uiOf(FAMILY_OF[file] ?? 'reducer'), 'src', 'sync', file));
  writeFileSync(path.join(dir, 'entry.mjs'), [
    `export { applyDirectoryEvent } from ${sync('event-reducer.ts')};`,
    `export { createEventDraft, applyStreamingEventBatch } from ${sync('event-batch.ts')};`,
    `export { appendStreamingFieldDelta } from ${sync('part-delta.ts')};`,
    `export { hintPartChange } from ${sync('part-change-hints.ts')};`,
    `export { INITIAL_STATE } from ${sync('types.ts')};`,
    `export { createStore } from ${JSON.stringify(zustand)};`,
  ].join('\n'));
  execFileSync(process.env.DEVRYAN_BUN ?? 'bun', ['build', path.join(dir, 'entry.mjs'), '--target=node', '--format=esm', `--outfile=${path.join(dir, 'ts-engine.mjs')}`], { cwd: dir, stdio: 'pipe' });
  const { buildModule, modulePath, defaultTargetDir } = await import(pathToFileURL(path.join(here, 'build.mjs')).href);
  const module = build || !existsSync(modulePath(defaultTargetDir())) ? buildModule() : { path: modulePath(defaultTargetDir()) };
  const bytes = readFileSync(module.path);
  writeFileSync(path.join(dir, 'engine.wasm'), bytes);
  return { sha, streams, module: { bytes: bytes.length, sha256: digest(bytes) } };
}

const median = (values) => {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted.length ? sorted[Math.floor((sorted.length - 1) / 2)] : NaN;
};
const fixed = (value, digits = 3) => (Number.isFinite(value) ? value.toFixed(digits) : String(value));
const mb = (bytes) => (bytes / 1048576).toFixed(1);

function summarize(runs, checks) {
  const lines = [];
  const groups = new Map();
  for (const run of runs) {
    const key = `${run.runtimeName}\t${run.rate}\t${run.arm}`;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(run);
  }
  const row = (list, pick) => median(list.map(pick));
  lines.push('runtime  rate  arm         stream proc p50 / p95 / p99 ms   deltas p95   e2e p95   flush p95   stream CPU ms   replay wall ms (proc p95)   loaded heap MB / rss MB / wasm MB   after-stream rss MB   max rss MB   load');
  for (const [key, list] of groups) {
    const [runtime, rate, arm] = key.split('\t');
    lines.push([
      runtime.padEnd(8), rate.padStart(5), arm.padEnd(11),
      `${fixed(row(list, (run) => run.stream.proc.p50))} / ${fixed(row(list, (run) => run.stream.proc.p95))} / ${fixed(row(list, (run) => run.stream.proc.p99))}`.padStart(28),
      fixed(row(list, (run) => run.stream.procDeltas.p95)).padStart(11),
      fixed(row(list, (run) => run.stream.e2e.p95), 2).padStart(9),
      fixed(row(list, (run) => run.stream.flush.p95)).padStart(10),
      fixed(row(list, (run) => run.stream.cpuMs), 0).padStart(14),
      `${fixed(row(list, (run) => run.replay.wallMs), 0)} (${fixed(row(list, (run) => run.replay.proc.p95))})`.padStart(26),
      `${mb(row(list, (run) => run.memory.loaded.heapUsed))} / ${mb(row(list, (run) => run.memory.loaded.rss))} / ${mb(row(list, (run) => run.memory.loaded.wasm))}`.padStart(34),
      mb(row(list, (run) => run.memory.after.rss)).padStart(20),
      (list[0].memory.maxRss === null ? 'n/a' : mb(row(list, (run) => run.memory.maxRss))).padStart(11),
      list.map((run) => run.load.toFixed(1)).join(',').padStart(6),
    ].join('  '));
  }
  lines.push('');
  lines.push('ratios, module arm over TypeScript (median of the per-round ratios; below 1 the module is quicker or smaller)');
  for (const [key, list] of groups) {
    const [runtime, rate, arm] = key.split('\t');
    if (arm === 'ts') continue;
    const base = groups.get(`${runtime}\t${rate}\tts`);
    if (!base) continue;
    const ratio = (pick) => median(list.map((run, at) => pick(run) / pick(base[Math.min(at, base.length - 1)])));
    lines.push(`${runtime} ${rate} tok/s ${arm}: proc p50 ${fixed(ratio((run) => run.stream.proc.p50), 2)}, p95 ${fixed(ratio((run) => run.stream.proc.p95), 2)}, p99 ${fixed(ratio((run) => run.stream.proc.p99), 2)}; stream CPU ${fixed(ratio((run) => run.stream.cpuMs), 2)}; replay wall ${fixed(ratio((run) => run.replay.wallMs), 2)}; loaded rss ${fixed(ratio((run) => run.memory.loaded.rss), 2)}`);
  }
  lines.push('');
  lines.push(...spread(runs, groups));
  lines.push('');
  const states = new Set(runs.map((run) => run.state));
  lines.push(`final states of the timed runs: ${states.size} distinct digest(s); module arms agree with their engine's own state: ${runs.filter((run) => run.engineAgrees === false).length === 0 ? 'yes' : 'NO'}`);
  for (const check of checks) lines.push(`check ${check.runtimeName} ${check.rate} ${check.arm}: ${check.flushes} flushes, state ${check.state.slice(0, 12)}, replaced objects ${check.identity.slice(0, 12)}${check.engineAgrees === null ? '' : `, engine agrees ${check.engineAgrees}`}`);
  return lines.join('\n');
}

/**
 * Every round's reading, so that a machine whose load moves between runs shows as spread rather than as a result: per
 * runtime, rate and arm the `proc` p95 of each round with the 1-minute load before and after it, and its range over
 * the median; per module arm the ratio to the TypeScript arm of the same round (runs of one round are adjacent in
 * time, their order rotated per round) with the median and range across rounds; and the bar of refactor plan section
 * 0c for X6 (the module not slower at p95 per event on Electron's Node at every rate), judged on that median.
 */
function spread(runs, groups) {
  const lines = ['per round: proc p95 ms (1-minute load before > after), then the range over the median'];
  const p95 = (run) => run.stream.proc.p95;
  for (const [key, list] of groups) {
    const [runtime, rate, arm] = key.split('\t');
    const values = list.map(p95);
    const middle = median(values);
    const readings = list.map((run) => `r${run.round + 1} ${fixed(p95(run), 2)} (${run.load.toFixed(1)}>${run.loadAfter.toFixed(1)})`).join('  ');
    lines.push(`${runtime} ${rate} ${arm}: ${readings}; median ${fixed(middle, 2)}, range ${fixed(Math.min(...values), 2)} to ${fixed(Math.max(...values), 2)} (${fixed((Math.max(...values) - Math.min(...values)) / middle * 100, 0)} % of the median)`);
  }
  lines.push('');
  lines.push('per round: module arm p95 over the TypeScript arm p95 of the same round; median and range across rounds');
  const verdict = new Map();
  for (const [key, list] of groups) {
    const [runtime, rate, arm] = key.split('\t');
    if (arm === 'ts') continue;
    const base = groups.get(`${runtime}\t${rate}\tts`);
    if (!base) continue;
    const ratios = list.map((run) => {
      const same = base.find((entry) => entry.round === run.round);
      return same ? p95(run) / p95(same) : NaN;
    }).filter(Number.isFinite);
    const middle = median(ratios);
    lines.push(`${runtime} ${rate} ${arm}: ${ratios.map((ratio, at) => `r${list[at].round + 1} ${fixed(ratio, 2)}`).join('  ')}; median ${fixed(middle, 2)}, range ${fixed(Math.min(...ratios), 2)} to ${fixed(Math.max(...ratios), 2)}`);
    if (runtime === 'electron') {
      if (!verdict.has(arm)) verdict.set(arm, []);
      verdict.get(arm).push({ rate, middle, low: Math.min(...ratios), high: Math.max(...ratios) });
    }
  }
  for (const [arm, cells] of verdict) {
    const met = cells.every((cell) => cell.middle <= 1);
    lines.push(`bar (section 0c, X6: not slower at p95 per event on Electron's Node at every rate), ${arm}: ${met ? 'met' : 'not met'} on the median ratio (${cells.map((cell) => `${cell.rate} tok/s ${fixed(cell.middle, 2)} [${fixed(cell.low, 2)} to ${fixed(cell.high, 2)}]`).join(', ')})`);
  }
  return lines;
}

async function parent(argv) {
  const options = { rounds: 3, seconds: 20, rates: [50, 200, 1000], runtimes: ['electron', 'bun'], arms: ARMS, build: false, json: undefined, keep: false };
  for (const arg of argv) {
    const [name, value] = arg.split(/=(.*)/s);
    if (name === '--rounds') options.rounds = Number(value);
    else if (name === '--seconds') options.seconds = Number(value);
    else if (name === '--rates') options.rates = value.split(',').map(Number);
    else if (name === '--runtimes') options.runtimes = value.split(',');
    else if (name === '--arms') options.arms = value.split(',');
    else if (name === '--build') options.build = true;
    else if (name === '--json') options.json = path.resolve(value);
    else if (name === '--keep-artifacts') options.keep = true;
    else {
      console.error(usage);
      return 64;
    }
  }
  if (!Number.isInteger(options.rounds) || options.rounds < 1 || !(options.seconds > 0) || options.rates.some((rate) => !(rate > 0)) || options.arms.some((arm) => !ARMS.includes(arm))) {
    console.error(usage);
    return 64;
  }
  const { scratchParent, keepArtifactsRequested } = await import(pathToFileURL(path.join(ROOT, 'scripts', 'qa', 'run-root.mjs')).href);
  const parentDir = scratchParent('client-engine-wasm');
  mkdirSync(parentDir, { recursive: true });
  const dir = mkdtempSync(path.join(parentDir, 'measure-'));
  const keep = options.keep || keepArtifactsRequested();
  let ok = false;
  const cleanup = () => { if (!keep || ok) rmSync(dir, { recursive: true, force: true }); };
  const stop = () => { cleanup(); process.exit(130); };
  process.once('SIGINT', stop);
  process.once('SIGTERM', stop);
  try {
    const prepared = await prepare(dir, options);
    console.log(`session ${prepared.sha.slice(0, 12)} (the spike's); module ${prepared.module.bytes} bytes ${prepared.module.sha256.slice(0, 12)}; streams ${JSON.stringify(prepared.streams)}`);
    const versions = {};
    for (const runtime of options.runtimes) {
      const { command, args, env } = runtimeCommand(runtime);
      versions[runtime] = spawnSync(command, [...args, '-e', 'console.log(globalThis.Bun ? "bun " + Bun.version : "node " + process.versions.node + " v8 " + process.versions.v8)'], { encoding: 'utf8', env: { ...process.env, ...env } }).stdout.trim();
    }
    console.log(`runtimes: ${JSON.stringify(versions)}`);
    const checks = [];
    for (const runtime of options.runtimes) {
      for (const rate of options.rates) {
        for (const arm of options.arms) checks.push({ ...runChild(runtime, [`--dir=${dir}`, `--arm=${arm}`, `--rate=${rate}`, '--check']), runtimeName: runtime });
      }
    }
    const runs = [];
    for (let round = 0; round < options.rounds; round += 1) {
      for (const runtime of options.runtimes) {
        for (const rate of options.rates) {
          const order = options.arms.map((_, at) => options.arms[(at + round) % options.arms.length]);
          for (const arm of order) {
            const run = { ...runChild(runtime, [`--dir=${dir}`, `--arm=${arm}`, `--rate=${rate}`]), runtimeName: runtime, round };
            console.log(`round ${round + 1} ${runtime} ${rate} ${arm}: load ${run.load.toFixed(1)}, stream proc p95 ${run.stream.proc.p95.toFixed(3)} ms, CPU ${run.stream.cpuMs.toFixed(0)} ms, replay ${run.replay.wallMs.toFixed(0)} ms`);
            runs.push(run);
          }
        }
      }
    }
    // One pass with the module's own timings (encoding in, the call, the patch out), on the first runtime.
    const breakdown = [];
    for (const rate of options.rates) {
      for (const arm of options.arms.filter((name) => name !== 'ts')) breakdown.push({ ...runChild(options.runtimes[0], [`--dir=${dir}`, `--arm=${arm}`, `--rate=${rate}`, '--breakdown']), runtimeName: options.runtimes[0] });
    }
    const summary = summarize(runs, checks);
    console.log(summary);
    for (const run of breakdown) console.log(`breakdown ${run.runtimeName} ${run.rate} ${run.arm}: ${JSON.stringify(run.breakdown)} (stream proc p95 ${run.stream.proc.p95.toFixed(3)} ms with timing on)`);
    // One final state per rate, across arms, runtimes and the timed runs; per runtime and rate, one sequence of replaced
    // objects across the arms that keep the store contract, one sequence of replaced records across all arms; the
    // module's own state equal to the mirror; the records arm's handed-over keys exact.
    const perRate = (list) => options.rates.every((rate) => new Set(list.filter((run) => run.rate === rate).map((run) => run.state)).size === 1);
    const sameStates = perRate([...checks, ...runs]);
    const agreeOn = (field, arms) => {
      const groups = new Map();
      for (const check of checks.filter((entry) => arms.includes(entry.arm))) {
        const key = `${check.runtimeName} ${check.rate}`;
        if (!groups.has(key)) groups.set(key, new Set());
        groups.get(key).add(`${check.flushes}:${check[field]}`);
      }
      return [...groups.values()].every((set) => set.size === 1);
    };
    const sameIdentity = agreeOn('identity', CONTRACT_ARMS);
    const sameRecords = agreeOn('records', ARMS);
    const engineAgrees = [...runs, ...checks].every((run) => run.engineAgrees !== false);
    const handoff = checks.every((check) => check.handoffAgrees !== false);
    ok = sameStates && sameIdentity && sameRecords && engineAgrees && handoff;
    console.log(`checks: one final state per rate in every run: ${sameStates}; the same objects replaced at every flush (${CONTRACT_ARMS.join(', ')}): ${sameIdentity}; the same records replaced at every flush (every arm): ${sameRecords}; module state = mirror: ${engineAgrees}; handed-over record keys exact: ${handoff}`);
    if (options.json) writeFileSync(options.json, JSON.stringify({ options, prepared, versions, checks, runs, breakdown, summary }, null, 1));
    return ok ? 0 : 1;
  } finally {
    process.off('SIGINT', stop);
    process.off('SIGTERM', stop);
    cleanup();
  }
}

const argv = process.argv.slice(2);
if (argv.includes('--child')) {
  const options = { check: false, breakdown: false };
  for (const arg of argv) {
    const [name, value] = arg.split(/=(.*)/s);
    if (name === '--dir') options.dir = value;
    else if (name === '--arm') options.arm = value;
    else if (name === '--rate') options.rate = Number(value);
    else if (name === '--check') options.check = true;
    else if (name === '--breakdown') options.breakdown = true;
  }
  child(options).then((result) => { process.stdout.write(`${JSON.stringify(result)}\n`); }, (error) => { process.stderr.write(`${error.stack ?? error}\n`); process.exitCode = 1; });
} else {
  parent(argv).then((code) => { process.exitCode = code; }, (error) => { console.error(error.stack ?? String(error)); process.exitCode = 1; });
}
