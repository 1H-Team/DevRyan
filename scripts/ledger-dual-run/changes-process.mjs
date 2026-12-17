// Arm A of the change-runtime mode: the session change runtime of a `lib`
// directory (the frozen reference) behind the ledger's line protocol, as a
// process of its own. It defines the protocol a native change service
// implements (design file 36 §2; docs/TESTING.md, "Change-runtime mode").
//
//   node changes-process.mjs <lib directory> [--native=<devryan-ledger>]
//
// With `--native=` (the harness's `--product-host=`; plan package X2d-4) the
// runtime is the product's: `<lib directory>` is the working tree's lib and
// each `changes.open` builds `createNativeSessionChangeService` on a ledger
// owner of that binary (test-hooks build, provenance beside it), exactly as
// the change host builds it, so every call crosses the product transport to
// the ledger process. The only addition is the test-hooks build's per-call
// clock: each `call` line the owner writes carries the harness call's clock.
//
// stdout: one line per service -> host message, `ready` first:
//   ready {methods: ['changes.open', 'changes.<method>', ...], protocol: 2}
//   result {id, failed, value | error, steps}       steps: [[phase, count], ...]
//   callback {id, target: {observer: 'changes.<name>', cause: <call id>}, args}
//   input-pull {call, stream}                        ask for the next item of an input stream
//   input-return {stream}                            the service stopped reading it early
// stdin: one line per host -> service message:
//   call {id, method, input: [args], clock}          `changes.open` first in each process
//   callback-result {id, failed, value | error}
//   input-chunk {stream, value | done: true | error}
// Values are the tagged JSON of dual-run-codec.mjs around the mutation wire's
// markers (session-mutation-wire.js): `{__devryanStream: n}` in a call's
// input is an input stream, errors cross as encodeWireError. A call before
// `changes.open` fails with `session_changes_unavailable` (503). The process
// exits when stdin closes.
import childProcess from 'node:child_process';
import { syncBuiltinESMExports } from 'node:module';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { decodeLine, encodeLine, lineReader } from './dual-run-codec.mjs';
import { CHANGE_PREFIX, OPEN_METHOD, createChangeService, currentCall, loadChangeLib } from './changes-service.mjs';

const libDir = path.resolve(process.argv[2] ?? '');
const nativeBinary = process.argv.slice(3).find((arg) => arg.startsWith('--native='))?.slice('--native='.length);
const lib = await loadChangeLib(libDir);
let create, closeNative = async () => {};
// Ledger child pids spawned before the protocol's `send` exists wait here.
let reportServicePid = (pid) => { (reportServicePid.early ??= []).push(pid); };
if (nativeBinary) {
  const binary = path.resolve(nativeBinary);
  // The clock: the owner writes each call line in its caller's context (a
  // call that waits for the process resumes in it), so the line gets the
  // harness call's clock there. Nothing else in the line changes.
  const spawnReal = childProcess.spawn;
  childProcess.spawn = function spawnWithClock(command, ...rest) {
    const child = spawnReal.call(this, command, ...rest);
    if (command !== binary) return child;
    // The pid the runtime records as `ownerPID`: the harness names it the generation's service process.
    reportServicePid(child.pid);
    const write = child.stdin.write.bind(child.stdin);
    child.stdin.write = (chunk, ...args) => {
      const text = String(chunk), clock = currentCall()?.clock;
      if (clock === undefined || !text.startsWith('{"type":"call"')) return write(chunk, ...args);
      const message = JSON.parse(text);
      return write(`${JSON.stringify({ ...message, clock })}\n`, ...args);
    };
    return child;
  };
  syncBuiltinESMExports();
  const load = (name) => import(pathToFileURL(path.join(libDir, name)).href);
  const [{ createNativeSessionChangeService }, { privateNativeLedgerOwner }] = await Promise.all([load('session-change-native.js'), load('session-mutation-native.js')]);
  // The owner the change host makes when it is given none: the mutation storage beside the stage's.
  const owner = privateNativeLedgerOwner({ binary, source: 'test' }, path.join(process.cwd(), 'native-mutations'));
  const services = [];
  create = (settings) => { const runtime = createNativeSessionChangeService(settings, { owner }); services.push(runtime); return runtime; };
  closeNative = () => Promise.all(services.map((runtime) => runtime.close()));
}
const service = createChangeService(lib, { create });
const writeProtocol = process.stdout.write.bind(process.stdout);
for (const name of ['log', 'info', 'debug']) console[name] = (...args) => console.error(...args);
process.stdout.write = (chunk, ...rest) => process.stderr.write(chunk, ...rest);
const send = (message) => writeProtocol(encodeLine(message));
{
  const early = reportServicePid.early ?? [];
  reportServicePid = (pid) => send({ type: 'service-pid', pid });
  for (const pid of early) reportServicePid(pid);
}

let nextCallback = 1;
const callbacks = new Map(), streams = new Map();
const observe = (name, args) => new Promise((resolve, reject) => {
  const id = nextCallback++;
  callbacks.set(id, { resolve, reject });
  send({ type: 'callback', id, target: { observer: `${CHANGE_PREFIX}${name}`, cause: currentCall()?.id ?? null }, args: lib.wire.encodeWireValue(args) });
});
// An input stream: each `next()` asks the host for one item.
const inputStream = (call, stream) => {
  let done = false;
  const pull = () => new Promise((resolve, reject) => {
    streams.set(stream, { resolve, reject });
    send({ type: 'input-pull', call, stream });
  });
  return {
    [Symbol.asyncIterator]() { return this; },
    async next() {
      if (done) return { done: true, value: undefined };
      const item = await pull();
      if (item.done) done = true;
      return item;
    },
    async return() {
      if (!done) { done = true; send({ type: 'input-return', stream }); }
      return { done: true, value: undefined };
    },
  };
};

const onCall = async (message) => {
  const { id, method, clock } = message;
  let outcome;
  if (method === OPEN_METHOD) {
    try { service.open(message.input?.[0], observe); outcome = { failed: false, result: undefined, steps: [] }; }
    catch (failure) { outcome = { failed: true, failure, steps: [] }; }
  } else {
    const name = typeof method === 'string' && method.startsWith(CHANGE_PREFIX) ? method.slice(CHANGE_PREFIX.length) : '';
    const input = lib.wire.decodeWireValue(message.input ?? [], { toStream: (stream) => inputStream(id, stream) });
    outcome = await service.invoke(name, input, { id, clock });
  }
  let value;
  try { value = outcome.failed ? undefined : lib.wire.encodeWireValue(outcome.result); }
  catch (cause) { outcome = { ...outcome, failed: true, failure: cause }; }
  send({ type: 'result', id, failed: outcome.failed, steps: outcome.steps,
    ...(outcome.failed ? { error: lib.wire.encodeWireError(outcome.failure) } : { value }) });
};

process.stdin.on('data', lineReader((line) => {
  const message = decodeLine(line);
  switch (message?.type) {
    case 'call': void onCall(message); return;
    case 'callback-result': {
      const pending = callbacks.get(message.id);
      if (!pending) return;
      callbacks.delete(message.id);
      if (message.failed) pending.reject(lib.wire.decodeWireError(message.error)); else pending.resolve(lib.wire.decodeWireValue(message.value));
      return;
    }
    case 'input-chunk': {
      const pending = streams.get(message.stream);
      if (!pending) return;
      streams.delete(message.stream);
      if (message.error) pending.reject(lib.wire.decodeWireError(message.error));
      else pending.resolve(message.done ? { done: true, value: undefined } : { done: false, value: message.value });
      return;
    }
    default: console.error(`changes-process: unknown message ${message?.type}`);
  }
}));
process.stdin.on('end', () => { void closeNative().finally(() => process.exit(0)); });
send({ type: 'ready', protocol: 2, methods: [OPEN_METHOD, ...service.methods.map((name) => `${CHANGE_PREFIX}${name}`)] });
