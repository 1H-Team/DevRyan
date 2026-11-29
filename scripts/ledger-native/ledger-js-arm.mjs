// The JavaScript arm of the read-only methods' job-order test
// (ledger-jobs-differential.mjs): the product's own runtime
// (`createSessionMutationRuntime` of lib/session-mutations.js, inline, with
// no observers), one per storage directory, kept across requests. One JSON
// request per line on stdin, one answer line on stdout, the twin of
// `ledger-native-probe ledger` (ledger-native/src/ledger_program.rs):
// `{ directory, steps, abort? }`, each step awaited in turn inside one
// execution context with a signal (aborted before the call when `abort` is
// 'before'). Steps: `{ s: 'call', method, input }`, `{ s: 'ticks', n }` and
// `{ s: 'settleOrder', steps }`.
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const lib = path.resolve(here, '../../packages/harness-runtime/lib');
const { createSessionMutationRuntime } = await import(pathToFileURL(path.join(lib, 'session-mutations.js')).href);
const { runInRemoteExecutionContext } = await import(pathToFileURL(path.join(lib, 'execution-admission.js')).href);

/** A value as both arms print it (store_program.rs `show`). */
function show(value) {
  if (value === undefined) return { $undefined: true };
  if (typeof value === 'number') {
    if (Number.isNaN(value)) return { $num: 'NaN' };
    if (!Number.isFinite(value)) return { $num: value > 0 ? 'Infinity' : '-Infinity' };
    if (Object.is(value, -0)) return { $num: '-0' };
    return value;
  }
  if (Buffer.isBuffer(value) || value instanceof Uint8Array) return { $bytes: Buffer.from(value).toString('base64') };
  if (value instanceof Map) return { $map: [...value].map(([key, entry]) => [key, show(entry)]) };
  if (value instanceof Error) {
    const out = { name: value.name, message: value.name === 'SyntaxError' ? '<json>' : value.message };
    for (const key of ['code', 'status', 'command', 'failure', 'errno', 'syscall', 'committed', 'rollbackFailed']) if (value[key] !== undefined) out[key] = show(value[key]);
    if (Array.isArray(value.errors)) out.errors = value.errors.map(show);
    return { $error: out };
  }
  if (Array.isArray(value)) return value.map(show);
  if (value && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([key, entry]) => [key, show(entry)]));
  return value;
}
const errorWith = (code, message) => Object.assign(new Error(message), { code });

const runtimes = new Map();
const runtimeFor = (directory) => {
  if (!runtimes.has(directory)) runtimes.set(directory, createSessionMutationRuntime({ directory }));
  return runtimes.get(directory);
};

/** One step: its value (a promise for an async call) or what it throws at once. */
function step(runtime, spec) {
  switch (spec.s) {
    case 'call': return runtime[spec.method](spec.input);
    case 'ticks': { let chain = Promise.resolve(); for (let index = 0; index < spec.n; index += 1) chain = chain.then(() => undefined); return chain; }
    case 'settleOrder': {
      const order = [];
      const started = spec.steps.map((inner, index) => {
        let promise;
        try { promise = Promise.resolve(step(runtime, inner)); } catch (error) { promise = Promise.reject(error); }
        return promise.then(() => { order.push(index); }, () => { order.push(index); });
      });
      return Promise.all(started).then(() => order);
    }
    default: throw errorWith('unknown_step', spec.s);
  }
}

async function handle(request) {
  const controller = new AbortController();
  if (request.abort === 'before') controller.abort(errorWith('call_aborted', 'aborted before the call'));
  const runtime = runtimeFor(request.directory);
  const action = async () => {
    const outcomes = [];
    for (const item of request.steps) {
      try { outcomes.push({ ok: show(await step(runtime, item)) }); }
      catch (error) { outcomes.push({ error: show(error) }); }
    }
    return outcomes;
  };
  const settled = await runInRemoteExecutionContext({ cancellable: true }, action, { signal: controller.signal });
  return settled.failed ? { error: show(settled.failure) } : { ok: show(settled.result) };
}

// Lines split on '\n' only.
let pending = '';
let queue = Promise.resolve();
const serve = (line) => {
  queue = queue.then(async () => {
    let request;
    try { request = JSON.parse(line); } catch { process.stdout.write(`${JSON.stringify({ corrupt: true })}\n`); return; }
    process.stdout.write(`${JSON.stringify(await handle(request))}\n`);
  });
};
process.stdin.setEncoding('utf8');
process.stdin.on('data', (chunk) => {
  pending += chunk;
  let at;
  while ((at = pending.indexOf('\n')) !== -1) { serve(pending.slice(0, at)); pending = pending.slice(at + 1); }
});
process.stdin.on('end', () => { void queue.then(() => process.exit(0)); });
