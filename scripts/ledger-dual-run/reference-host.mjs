// The JavaScript reference ledger behind a host, for the dual-run harness's
// recordings (dual-run-arm.mjs, mode "record"): the ledger worker
// (`session-mutation-worker.js` of the lib the arm was given) on a worker
// thread, with the host half the product used before plan package X2b
// replaced it with the native ledger process. The product's host no longer
// has a worker (session-mutation-host.js starts devryan-ledger); the
// harness keeps this one so its recordings stay the JavaScript's answers,
// the reference every native replay is judged against, until X2c pins that
// reference to a commit. Only the harness loads it.
//
// It is the product's `createWorkerHost` as it was at aa65b327 (the X2b
// cutover's parent), less the lock-token release of b921be05 and the
// inline-entry flag filter: no caller here kills a worker inside its owner
// lock and goes on (the §8.1 contention row now kills the product's native
// process instead), and arms are never started from an inline entry.
import { AsyncLocalStorage } from 'node:async_hooks';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import workerThreads from 'node:worker_threads';

const unavailable = (cause) => Object.assign(new Error('mutation_runtime_unavailable', cause ? { cause } : undefined),
  { code: 'mutation_runtime_unavailable', status: 503 });

/**
 * A host for the JavaScript ledger worker in `libDir`, with the product
 * host's methods, messages and failure semantics. The Worker class is read
 * when a worker starts, so a tap installed on `node:worker_threads` first
 * sees its traffic.
 */
export async function createReferenceHost(options, { libDir }) {
  const lib = (name) => pathToFileURL(path.join(libDir, name)).href;
  const { SESSION_MUTATION_METHODS } = await import(lib('session-mutation-host.js'));
  const { captureExecutionContext, remoteExecutionTarget } = await import(lib('execution-admission.js'));
  const { decodeWireError, decodeWireValue, encodeWireError, encodeWireValue } = await import(lib('session-mutation-wire.js'));
  const { onChange, onMaterialize, onDiagnostic, onLockTiming, onWorkerStall } = options;
  const observers = { onChange, onMaterialize, onDiagnostic, onLockTiming, onWorkerStall };
  let worker = null, nextCall = 1, nextFunction = 1;
  const calls = new Map(), pulls = new Map();
  let closed = false;
  // Only outstanding work keeps the host process alive.
  const hold = () => { if (!worker) return; if (calls.size || pulls.size) worker.ref(); else worker.unref(); };
  const fail = (cause) => {
    const error = unavailable(cause);
    for (const call of calls.values()) { call.settle(); call.reject(error); }
    calls.clear();
    for (const pending of pulls.values()) pending.reject(error);
    pulls.clear();
  };
  const post = (message) => worker?.postMessage(message);
  // Host-side functions run in the context of the call that caused them.
  const inContext = (callID, action) => {
    const run = calls.get(callID)?.context;
    return run ? run(action) : action();
  };
  const onMessage = async (message) => {
    switch (message?.type) {
      case 'result': {
        const call = calls.get(message.id);
        if (!call) return;
        calls.delete(message.id);
        call.target.steps(message.steps ?? []);
        call.settle();
        if (message.failed) call.reject(decodeWireError(message.error));
        else call.resolve(decodeWireValue(message.value, { toStream }));
        hold();
        return;
      }
      case 'report': calls.get(message.id)?.target.report(message.record); return;
      case 'progress': calls.get(message.id)?.target.progress({ waiting: message.waiting === true }); return;
      case 'observe': try { inContext(message.cause, () => observers[message.observer]?.(message.payload)); } catch { /* Observer only. */ } return;
      case 'callback': {
        const { id, target } = message;
        try {
          const fn = target?.observer ? observers[target.observer] : calls.get(target?.call)?.functions.get(target?.fn);
          if (typeof fn !== 'function') throw unavailable();
          const args = decodeWireValue(message.args ?? []);
          const value = await inContext(target?.call ?? target?.cause, () => fn(...args));
          post({ type: 'callback-result', id, failed: false, value: encodeWireValue(value) });
        } catch (cause) { post({ type: 'callback-result', id, failed: true, error: encodeWireError(cause) }); }
        return;
      }
      case 'chunk': {
        const pending = pulls.get(message.stream);
        if (!pending) return;
        pulls.delete(message.stream);
        hold();
        if (message.error) pending.reject(decodeWireError(message.error)); else pending.resolve(message);
        return;
      }
      default:
    }
  };
  const start = () => {
    if (worker) return worker;
    if (closed) throw unavailable();
    const current = new workerThreads.Worker(path.join(libDir, 'session-mutation-worker.js'), { workerData: {
      directory: options.directory,
      ...(options.maintenance ? { maintenance: options.maintenance } : {}),
      ...(options.batching ? { batching: options.batching } : {}),
      ...(options.complexity ? { complexity: options.complexity } : {}),
      ...(options.stallClock ? { stallClock: options.stallClock } : {}),
      observers: Object.fromEntries(Object.entries(observers).map(([name, fn]) => [name, typeof fn === 'function'])),
    } });
    worker = current;
    current.on('message', onMessage);
    const stop = (cause) => { if (worker !== current) return; worker = null; fail(cause); };
    current.on('error', stop);
    current.on('exit', (code) => stop(code ? Object.assign(new Error(`worker exited with ${code}`), { code: 'worker_exit' }) : undefined));
    current.unref();
    return current;
  };
  const toStream = (stream) => (async function* () {
    let finished = false;
    try {
      for (;;) {
        const chunk = await new Promise((resolve, reject) => {
          pulls.set(stream, { resolve, reject });
          hold();
          post({ type: 'pull', stream });
        });
        if (chunk.done) { finished = true; return; }
        yield Buffer.isBuffer(chunk.value) || !(chunk.value instanceof Uint8Array) ? chunk.value
          : Buffer.from(chunk.value.buffer, chunk.value.byteOffset, chunk.value.byteLength);
      }
    } finally { if (!finished) post({ type: 'stream-return', stream }); }
  })();
  const call = (method, args) => new Promise((resolve, reject) => {
    const target = remoteExecutionTarget();
    try { target.signal?.throwIfAborted(); } catch (cause) { reject(cause); return; }
    let current;
    try { current = start(); } catch (cause) { reject(cause); return; }
    const id = nextCall++, functions = new Map();
    let input;
    try { input = encodeWireValue(args, { onFunction: (fn) => { const fnID = nextFunction++; functions.set(fnID, fn); return fnID; } }); }
    catch (cause) { reject(cause); return; }
    const onAbort = () => post({ type: 'abort', id, reason: encodeWireError(target.signal.reason) });
    target.signal?.addEventListener('abort', onAbort, { once: true });
    calls.set(id, { target, functions, resolve, reject, context: AsyncLocalStorage.snapshot(),
      settle: () => { target.signal?.removeEventListener('abort', onAbort); target.settle(); } });
    hold();
    current.postMessage({ type: 'call', id, method, input, context: captureExecutionContext() });
  });
  const host = Object.fromEntries(SESSION_MUTATION_METHODS.map((method) => [method, (...args) => call(method, args)]));
  host.close = async () => {
    closed = true;
    const current = worker;
    worker = null;
    fail();
    await current?.terminate();
  };
  return host;
}
