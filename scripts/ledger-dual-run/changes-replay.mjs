// Replay of a change-runtime recording against an implementation of the
// change service's line protocol (changes-process.mjs, or later the native
// service): posts the recorded calls with their recorded clocks, makes the
// recorded file steps between them, answers each host observer with the
// scenario's own handler, serves input streams from the recorded items, and
// logs what came back. A crash point kills the service at a Git command
// (the git shim); the replay then starts the next process generation,
// re-opens and goes on with the calls after the crashed one.
import { spawn } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { decodeLine, decodeValue, encodeLine, encodeValue, lineReader } from './dual-run-codec.mjs';
import { applyFx, observerHandler } from './changes-scenarios.mjs';
import { CALL_CONTEXT, OPEN_METHOD } from './changes-service.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
export const CHANGES_PROCESS = path.join(here, 'changes-process.mjs');
const stripError = (error) => {
  if (!error || typeof error !== 'object') return error;
  const { stack, __devryanError, ...rest } = error;
  void stack; void __devryanError;
  if (rest.cause) rest.cause = stripError(rest.cause);
  if (Array.isArray(rest.errors)) rest.errors = rest.errors.map(stripError);
  return rest;
};
const exitError = (cause) => ({ name: 'Error', message: 'session_changes_unavailable', code: 'session_changes_unavailable', status: 503, cause: { name: 'Error', message: cause } });

/**
 * One service process: `{ command, args }` (default: the JavaScript arm on
 * `libDir`). A `command` is the ledger's process (`devryan-ledger`, test-hooks
 * build): it takes `init` first (protocol 2; its mutation runtime is the
 * stub, `--runtime=changes`, given the stage's store as workerData), each
 * call's execution context (`context`, arm A's CALL_CONTEXT) and freezes
 * `Date.now()` of a call to its `clock` as arm A does; its steps
 * (`[phase, {count, elapsedMs}]`) are compared as counts, as arm A gives them.
 */
export class ChangeServiceProcess {
  static async start({ stage, env, libDir, command, args, scenario, streams }) {
    const child = spawn(command ?? process.execPath, args ?? [CHANGES_PROCESS, libDir], { cwd: stage, env, stdio: ['pipe', 'pipe', 'inherit'] });
    const service = new ChangeServiceProcess(child, { stage, scenario, streams, native: command !== undefined });
    if (service.native) service.send({ type: 'init', protocol: 2, workerData: { directory: path.join(stage, 'native-mutations'), observers: {} } });
    await service.ready;
    return service;
  }

  constructor(child, { stage, scenario, streams, native = false }) {
    this.native = native;
    this.child = child;
    this.pid = child.pid;
    this.stage = stage;
    this.scenario = scenario;
    this.streams = streams;
    this.pending = new Map();
    this.state = new Map();
    this.methods = null;
    this.exited = new Promise((resolve) => child.on('exit', (code, signal) => { this.exit = { code, signal }; resolve(this.exit); this.failAll(); }));
    this.ready = new Promise((resolve, reject) => {
      this.onReady = resolve;
      child.on('error', reject);
      this.exited.then(() => reject(new Error('the change service exited before ready')));
    });
    child.stdout.on('data', lineReader((line) => this.onMessage(decodeLine(line))));
  }

  send(message) { if (!this.exit) this.child.stdin.write(encodeLine(message)); }

  failAll() {
    for (const [id, entry] of this.pending) entry.resolve({ ok: false, error: exitError('worker_exit'), steps: [], callbacks: entry.callbacks, streams: entry.streams, crashed: true, id });
    this.pending.clear();
  }

  async onMessage(message) {
    switch (message.type) {
      case 'ready': this.methods = message.methods; this.protocol = message.protocol; this.onReady(); return;
      // The product transport's arm (changes-process.mjs `--native=`): the pid of the ledger child its runtime runs in, which is the pid the store records (design file 36, OD-8).
      case 'service-pid': (this.servicePids ??= []).push(message.pid); return;
      case 'result': {
        const entry = this.pending.get(message.id);
        if (!entry) return;
        this.pending.delete(message.id);
        const steps = (message.steps ?? []).map(([phase, step]) => [phase, this.native && step && typeof step === 'object' ? step.count : step]);
        entry.resolve({ ok: !message.failed, ...(message.failed ? { error: stripError(message.error) } : { value: encodeValue(message.value) }),
          steps, callbacks: entry.callbacks, streams: entry.streams });
        return;
      }
      case 'callback': {
        const cause = message.target?.cause, entry = this.pending.get(cause);
        const observer = String(message.target?.observer ?? '').replace(/^changes\./, '');
        const record = { observer, args: encodeValue(message.args) };
        (entry?.callbacks ?? (this.orphans ??= [])).push(record);
        try {
          const answer = await observerHandler(this.scenario, observer)(decodeValue(encodeValue(message.args)), { stage: this.stage });
          record.answer = encodeValue(answer);
          this.send({ type: 'callback-result', id: message.id, failed: false, value: answer });
        } catch (error) {
          record.error = stripError({ name: error.name, message: error.message, ...(error.code !== undefined ? { code: error.code } : {}), ...(error.status !== undefined ? { status: error.status } : {}) });
          this.send({ type: 'callback-result', id: message.id, failed: true, error: { __devryanError: true, ...record.error } });
        }
        return;
      }
      case 'input-pull': {
        const entry = this.pending.get(message.call), stream = message.stream;
        const state = entry?.streams[stream] ?? { pulled: 0, returned: false };
        const items = decodeValue(this.streams[stream] ?? []);
        const index = state.pulled;
        state.pulled += 1;
        if (index < items.length) this.send({ type: 'input-chunk', stream, value: items[index] });
        else this.send({ type: 'input-chunk', stream, done: true });
        return;
      }
      case 'input-return': {
        for (const entry of this.pending.values()) if (entry.streams[message.stream]) entry.streams[message.stream].returned = true;
        return;
      }
      default: (this.unknown ??= []).push(message.type);
    }
  }

  /** Posts one call; resolves `{ ok, value | error, steps, callbacks, streams }` (values in the codec's form). */
  call(id, method, args, clock, streamIds = []) {
    return new Promise((resolve) => {
      const streams = Object.fromEntries(streamIds.map((stream) => [stream, { pulled: 0, returned: false }]));
      if (this.exit) { resolve({ ok: false, error: exitError('worker_exit'), steps: [], callbacks: [], streams, crashed: true }); return; }
      this.pending.set(id, { resolve, callbacks: [], streams });
      this.send({ type: 'call', id, method, input: args, clock, ...(this.native ? { context: CALL_CONTEXT } : {}) });
    });
  }

  async close() {
    if (this.exit) return this.exit;
    this.child.stdin.end();
    const timer = setTimeout(() => this.child.kill('SIGKILL'), 10_000);
    const exit = await this.exited;
    clearTimeout(timer);
    return exit;
  }

  kill() { if (!this.exit) this.child.kill('SIGKILL'); return this.exited; }
}

/** Every call of a recording, in order (groups flattened), with its group. */
export const recordedCalls = (recording) => recording.entries.flatMap((entry, index) => entry.kind === 'call' ? [{ ...entry, group: index }]
  : entry.kind === 'group' ? entry.calls.map((call) => ({ ...call, group: index })) : []);

/**
 * Replays `recording` on a fresh twin at `stage`. `crash` = `{ seq, armFile }`:
 * the arm file is created just before call `seq` is posted (the git shim then
 * acts). `onBefore(seq, service)` runs before each call is posted (C10's
 * contender). Returns `{ calls: {seq: outcome}, pids, crashed, generations }`.
 */
export async function replayChanges({ stage, recording, scenario, env, libDir, command, args, crash, onBefore }) {
  const options = decodeValue(recording.options);
  const services = [];
  let service = null;
  const startService = async () => {
    service = await ChangeServiceProcess.start({ stage, env, libDir, command, args, scenario, streams: recording.streams });
    services.push(service);
    const opened = await service.call(0, OPEN_METHOD, [options], recording.entries.find((entry) => entry.kind !== 'fx')?.clock ?? 0);
    if (!opened.ok) throw new Error(`changes.open failed: ${JSON.stringify(opened.error)}`);
    return service;
  };
  await startService();
  const methods = service.methods;
  const calls = {};
  let crashed = false;
  const post = async (call) => {
    if (service.exit) await startService();
    if (crash && call.seq === crash.seq) writeFileSync(crash.armFile, '');
    await onBefore?.(call.seq, service);
    const outcome = await service.call(call.seq, `changes.${call.method}`, decodeValue(call.args), call.clock, Object.keys(call.streams ?? {}));
    if (outcome.crashed) crashed = true;
    calls[call.seq] = outcome;
  };
  for (const entry of recording.entries) {
    if (entry.kind === 'fx') await applyFx(stage, entry);
    else if (entry.kind === 'call') await post(entry);
    else if (entry.kind === 'group') {
      if (service.exit) await startService();
      await Promise.all(entry.calls.map((call) => post(call)));
    }
  }
  await service.close();
  // A generation's service process is the process the runtime runs in: the
  // arm's own, or the ledger child it reported (each child its own generation).
  const pids = services.flatMap((entry) => entry.servicePids ?? [entry.pid]);
  return { calls, pids, crashed, methods, protocol: service.protocol, unknown: service.unknown ?? [], orphans: service.orphans ?? [] };
}
