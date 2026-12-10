// The session mutation runtime in the native ledger process `devryan-ledger`
// (research file 28, section 1.2), the only ledger behind the host of
// session-mutation-host.js wherever the ledger does not run inline: the same
// 64 methods, messages, results, errors, callbacks, streams, journal records,
// progress and summary steps as the JavaScript runtime.
//
// Process. One child per host object, started lazily by the first call. It
// inherits the host's environment and working directory. stdin and stdout
// carry the seam's messages, one JSON text per line
// (session-mutation-line.js); stderr is the host's own. The first line is
// `init {protocol: 1, workerData}`; the child answers
// `ready {methods, protocol, build}`. Calls made before `ready` are encoded
// at once (their input pinned) and wait in this host for the start to
// settle. When the child exits, pending calls fail with
// `mutation_runtime_unavailable` (503, cause `worker_exit` when it exited
// with a non-zero status or a signal) and the next call starts a new
// child, which must pass the same handshake. The child exits by itself when
// its stdin ends or its parent is gone; `close()` ends its stdin and kills it
// after 2 s, and the host process kills every child it still has when it
// exits.
//
// Checks (once per host, at the first start): macOS or Linux, the binary
// present and executable, its SHA-256 and size equal to its provenance file
// (`<binary>.json`), a `ledger+` build of protocol 1 (a test-hooks build only
// from the test-only DEVRYAN_LEDGER_NATIVE_PATH). Then the handshake: the
// protocol, the provenance's build and every seam method, within 10 s.
// There is no fallback. A refusal, a spawn failure, an exit, a corrupt line
// or a 10 s wait before `ready`, and three exits of a started child within
// 10 minutes are fatal: the host journals it once (`ledger_native` /
// `failed`, `ledger_native_<cause>`, `fatal: true`), starts no process again,
// and every call from then on rejects with `mutation_runtime_unavailable`
// (503) whose cause carries that code, until the host's process restarts.
//
// Fault seams (test-only). `fsFaults: { ops, on }` names `node:fs` calls of
// the ledger (`lstat`, `statfs`, `mkdir`, `readdir`, `open`, `writeFile`)
// that `on({ op, path })` decides before they run, as a test's spy did in the
// JavaScript ledger's process: the child gets DEVRYAN_LEDGER_FS_FAULTS,
// writes `fs-fault {id, op, path}` and waits for `fs-fault-result`. Only a
// test-hooks build has the seams; with any other build the host fails
// fatally (`ledger_native_fs_faults`) instead of running unfaulted.
//
// Owner locks. The child takes `owner.lock` under its own pid, so a dead
// child's lock is reclaimed by any later owner at its next retry under the
// cross-process rules (atomic-file.js).
import { AsyncLocalStorage } from 'node:async_hooks';
import { execFile, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { captureExecutionContext, remoteExecutionTarget, withForwardedProgress } from './execution-admission.js';
import { decodeLine, encodeLine, lineReader } from './session-mutation-line.js';
import { decodeWireError, decodeWireValue, encodeWireError, encodeWireValue } from './session-mutation-wire.js';

/** Test-only: the binary to use instead of the packaged one (the isolation guard strips it). */
export const NATIVE_LEDGER_PATH_VARIABLE = 'DEVRYAN_LEDGER_NATIVE_PATH';
export const NATIVE_LEDGER_PROTOCOL = 1;
export const NATIVE_LEDGER_READY_TIMEOUT_MS = 10_000;
export const NATIVE_LEDGER_CRASH_LIMIT = 3;
export const NATIVE_LEDGER_CRASH_WINDOW_MS = 10 * 60_000;
const CLOSE_GRACE_MS = 2_000;

// Packaged apps load this module from app.asar; the binary is one of the
// unpacked files beside it, as the worker script is.
const besideModule = (relative) => {
  const file = fileURLToPath(new URL(relative, import.meta.url));
  const unpacked = file.replace(`${path.sep}app.asar${path.sep}`, `${path.sep}app.asar.unpacked${path.sep}`);
  return unpacked !== file && existsSync(unpacked) ? unpacked : file;
};

/** Where the binary is: the test-only path when set, else the packaged `lib/native/devryan-ledger`. */
export function locateNativeLedger(env = process.env) {
  const named = env[NATIVE_LEDGER_PATH_VARIABLE];
  if (typeof named === 'string' && named !== '') return { binary: path.resolve(named), source: 'test' };
  return { binary: besideModule('./native/devryan-ledger'), source: 'packaged' };
}

const refuse = (code, detail = {}) => ({ ok: false, code, detail });
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

/**
 * The checks before the first spawn of a host's life. Returns
 * `{ ok: true, binary, build, source }` or `{ ok: false, code, detail }`.
 */
export function nativeLedgerEligibility({ binary, source }, { platform = process.platform } = {}) {
  if (platform !== 'darwin' && platform !== 'linux') return refuse('ledger_native_platform', { platform });
  let stat;
  try { stat = statSync(binary); } catch { return refuse('ledger_native_missing'); }
  if (!stat.isFile() || (stat.mode & 0o111) === 0) return refuse('ledger_native_missing');
  let provenance;
  try { provenance = JSON.parse(readFileSync(`${binary}.json`, 'utf8')); } catch { return refuse('ledger_native_provenance'); }
  if (provenance?.schemaVersion !== 1 || typeof provenance.sha256 !== 'string' || !Number.isSafeInteger(provenance.bytes) || typeof provenance.build !== 'string') {
    return refuse('ledger_native_provenance');
  }
  if (provenance.protocol !== NATIVE_LEDGER_PROTOCOL) return refuse('ledger_native_protocol');
  // Only a build of the whole ledger; a test-hooks build only from the test path.
  if (!provenance.build.startsWith('ledger+') || (source !== 'test' && provenance.build.startsWith('ledger+hooks+'))) return refuse('ledger_native_build');
  let bytes;
  try { bytes = readFileSync(binary); } catch { return refuse('ledger_native_missing'); }
  if (bytes.length !== provenance.bytes || sha256(bytes) !== provenance.sha256) return refuse('ledger_native_hash');
  return { ok: true, binary, build: provenance.build, source };
}

// Children still running, killed when the host process exits.
const children = new Set();
let exitHooked = false;
const killChildren = () => { for (const child of children) { try { child.kill('SIGKILL'); } catch { /* Gone already. */ } } };

/**
 * Starts one ledger process and runs its handshake. Resolves
 * `{ ok: true, endpoint }` once `ready` passed, or `{ ok: false, code }`
 * (the child killed). `endpoint.post(message)` writes one message;
 * `onMessage(message, endpoint)` gets every message after `ready`,
 * `onExit({ code, signal }, endpoint)` the child's end after `ready`. An
 * abort of `signal` before `ready` kills the child (`ledger_native_closed`).
 */
export function startNativeLedgerProcess({ binary, args = [], env = process.env, workerData, build, methods, readyTimeoutMs = NATIVE_LEDGER_READY_TIMEOUT_MS, signal, onMessage, onExit }) {
  return new Promise((resolve) => {
    let child;
    try { child = spawn(binary, args, { cwd: process.cwd(), env, stdio: ['pipe', 'pipe', 'inherit'] }); }
    catch { resolve({ ok: false, code: 'ledger_native_spawn' }); return; }
    let state = 'starting', timer = null;
    const settle = (result) => {
      if (state !== 'starting') return;
      clearTimeout(timer);
      signal?.removeEventListener('abort', closing);
      state = result.ok ? 'ready' : 'refused';
      resolve(result);
    };
    const refuseStart = (code) => { try { child.kill('SIGKILL'); } catch { /* Gone already. */ } settle({ ok: false, code }); };
    children.add(child);
    if (!exitHooked) { exitHooked = true; process.on('exit', killChildren); }
    const write = (line) => { if (child.stdin.writable) child.stdin.write(line); };
    const endpoint = {
      pid: child.pid,
      post: (message) => write(encodeLine(message)),
      write,
      ref: () => { child.ref(); child.stdin.ref?.(); child.stdout.ref?.(); },
      unref: () => { child.unref(); child.stdin.unref?.(); child.stdout.unref?.(); },
      exited: false,
      kill: () => { try { child.kill('SIGKILL'); } catch { /* Gone already. */ } },
      // Ends stdin (the child exits at once on EOF) and kills it after the grace period.
      stop: () => new Promise((done) => {
        if (endpoint.exited) { done(); return; }
        // Held until it is gone: an idle child is unreferenced.
        endpoint.ref();
        child.once('exit', () => done());
        const grace = setTimeout(endpoint.kill, CLOSE_GRACE_MS);
        grace.unref();
        child.once('exit', () => clearTimeout(grace));
        try { child.stdin.end(); } catch { endpoint.kill(); }
      }),
    };
    child.stdin.on('error', () => { /* The exit handler reports it. */ });
    child.on('error', () => { if (state === 'starting') refuseStart('ledger_native_spawn'); });
    child.on('exit', (code, exitSignal) => {
      endpoint.exited = true;
      children.delete(child);
      if (state === 'starting') { settle({ ok: false, code: 'ledger_native_exit' }); return; }
      if (state === 'ready') { state = 'exited'; onExit?.({ code, signal: exitSignal }, endpoint); }
    });
    const onLine = (line) => {
      let message;
      try { message = decodeLine(line); } catch { if (state === 'starting') refuseStart('ledger_native_corrupt'); else endpoint.kill(); return; }
      if (state === 'ready') { onMessage?.(message, endpoint); return; }
      if (state !== 'starting') return;
      if (message?.type !== 'ready') { refuseStart('ledger_native_handshake'); return; }
      if (message.protocol !== NATIVE_LEDGER_PROTOCOL) { refuseStart('ledger_native_protocol'); return; }
      if (message.build !== build) { refuseStart('ledger_native_build'); return; }
      if (!Array.isArray(message.methods) || !methods.every((method) => message.methods.includes(method))) { refuseStart('ledger_native_methods'); return; }
      settle({ ok: true, endpoint });
    };
    // A corrupt stream ends the child; its pending calls then fail as on any exit.
    child.stdout.on('data', lineReader(onLine, () => { if (state === 'starting') refuseStart('ledger_native_corrupt'); else endpoint.kill(); }));
    timer = setTimeout(() => refuseStart('ledger_native_ready_timeout'), readyTimeoutMs);
    timer.unref?.();
    const closing = () => refuseStart('ledger_native_closed');
    if (signal?.aborted) { closing(); return; }
    signal?.addEventListener('abort', closing, { once: true });
    write(encodeLine({ type: 'init', protocol: NATIVE_LEDGER_PROTOCOL, workerData }));
  });
}

const unavailable = (cause) => Object.assign(new Error('mutation_runtime_unavailable', cause ? { cause } : undefined),
  { code: 'mutation_runtime_unavailable', status: 503 });

const residentMB = (pid) => new Promise((resolve) => {
  execFile('ps', ['-o', 'rss=', '-p', String(pid)], { timeout: 5_000 }, (error, stdout) => {
    const kib = Number.parseInt(String(stdout ?? '').trim(), 10);
    resolve(!error && Number.isFinite(kib) && kib > 0 ? Math.round(kib / 1024) : null);
  });
});

/**
 * The error every call of a host whose ledger failed fatally rejects with:
 * `mutation_runtime_unavailable` (503), its cause the failure's code
 * (`ledger_native_<cause>`) and detail.
 */
export const nativeLedgerFailure = (code, detail = {}) => unavailable(Object.assign(
  new Error(`devryan-ledger failed: ${code}`), { code, ...detail }));

/**
 * The host on the native transport. `methods` is SESSION_MUTATION_METHODS.
 * `location` is what the host read when it was created
 * (locateNativeLedger), so nothing here reads the environment per call.
 */
export function createNativeSessionMutationHost(options, { methods, location }) {
  const { onChange, onMaterialize, onDiagnostic, onLockTiming, onWorkerStall } = options;
  const observers = { onChange, onMaterialize, onDiagnostic, onLockTiming, onWorkerStall };
  const readyTimeoutMs = Number.isFinite(options.nativeReadyTimeoutMs) && options.nativeReadyTimeoutMs > 0 ? options.nativeReadyTimeoutMs : NATIVE_LEDGER_READY_TIMEOUT_MS;
  const journal = (record) => { try { onDiagnostic?.({ phase: 'ledger_native', ...record }); } catch { /* Observer only. */ } };
  const workerData = {
    directory: options.directory,
    ...(options.maintenance ? { maintenance: options.maintenance } : {}),
    ...(options.batching ? { batching: options.batching } : {}),
    ...(options.complexity ? { complexity: options.complexity } : {}),
    ...(options.stallClock ? { stallClock: options.stallClock } : {}),
    observers: Object.fromEntries(Object.entries(observers).map(([name, fn]) => [name, typeof fn === 'function'])),
  };
  // Test-only: the `node:fs` calls of the ledger that `fsFaults.on({ op, path })`
  // decides before they run (it throws: the call fails with that error; it
  // returns an object: `statfs` reports those fields; else the call runs).
  const faults = Array.isArray(options.fsFaults?.ops) && options.fsFaults.ops.length ? options.fsFaults.ops.join(',') : null;
  let eligibility = null, live = null, starting = null, fatal = null, closed = false, nextCall = 1, nextFunction = 1, peakMB = null;
  const closing = new AbortController();
  const calls = new Map(), pulls = new Map(), exits = [];
  const hold = () => { if (!live) return; if (calls.size || pulls.size) live.ref(); else live.unref(); };
  const fail = (cause) => {
    const error = unavailable(cause);
    for (const call of calls.values()) { call.settle(); call.reject(error); }
    calls.clear();
    for (const pending of pulls.values()) pending.reject(error);
    pulls.clear();
  };
  const inContext = (callID, action) => {
    const run = calls.get(callID)?.context;
    return run ? run(action) : action();
  };
  // A stream is pulled from the process that returned it, and only while it lives.
  const toStream = (endpoint) => (stream) => (async function* () {
    let finished = false;
    try {
      for (;;) {
        const chunk = await new Promise((resolve, reject) => {
          if (endpoint !== live) { reject(unavailable()); return; }
          pulls.set(stream, { resolve, reject });
          hold();
          endpoint.post({ type: 'pull', stream });
        });
        if (chunk.done) { finished = true; return; }
        yield Buffer.isBuffer(chunk.value) || !(chunk.value instanceof Uint8Array) ? chunk.value
          : Buffer.from(chunk.value.buffer, chunk.value.byteOffset, chunk.value.byteLength);
      }
    } finally { if (!finished && endpoint === live) endpoint.post({ type: 'stream-return', stream }); }
  })();
  // Messages of one process: every answer goes back to the process that asked.
  const onMessage = async (message, endpoint) => {
    switch (message?.type) {
      case 'result': {
        const call = calls.get(message.id);
        if (!call || call.endpoint !== endpoint) return;
        calls.delete(message.id);
        call.target.steps(message.steps ?? []);
        call.settle();
        if (message.failed) call.reject(decodeWireError(message.error));
        else call.resolve(decodeWireValue(message.value, { toStream: toStream(endpoint) }));
        hold();
        return;
      }
      case 'report': { const call = calls.get(message.id); if (call?.endpoint === endpoint) call.target.report(message.record); return; }
      case 'progress': { const call = calls.get(message.id); if (call?.endpoint === endpoint) call.target.progress({ waiting: message.waiting === true }); return; }
      case 'observe': try { inContext(message.cause, () => observers[message.observer]?.(message.payload)); } catch { /* Observer only. */ } return;
      case 'callback': {
        const { id, target } = message;
        try {
          const owner = target?.observer ? null : calls.get(target?.call);
          const fn = target?.observer ? observers[target.observer] : owner?.endpoint === endpoint ? owner.functions.get(target?.fn) : undefined;
          if (typeof fn !== 'function') throw unavailable();
          const args = decodeWireValue(message.args ?? []);
          // Progress the callback reports moves the ledger's meter of the
          // context that called back (`callback-progress`), as inline.
          const value = await inContext(target?.call ?? target?.cause, () => withForwardedProgress(
            (waiting) => { if (endpoint === live) endpoint.post({ type: 'callback-progress', id, waiting }); }, () => fn(...args)));
          endpoint.post({ type: 'callback-result', id, failed: false, value: encodeWireValue(value) });
        } catch (cause) { endpoint.post({ type: 'callback-result', id, failed: true, error: encodeWireError(cause) }); }
        return;
      }
      // Test-only: a call the host decides (`fsFaults`, the test-hooks build).
      case 'fs-fault': {
        const { id, op, path: file } = message;
        try {
          const value = await options.fsFaults?.on?.({ op, path: file });
          endpoint.post({ type: 'fs-fault-result', id, ...(value && typeof value === 'object' ? { value } : {}) });
        } catch (cause) { endpoint.post({ type: 'fs-fault-result', id, error: encodeWireError(cause) }); }
        return;
      }
      case 'chunk': {
        if (endpoint !== live) return;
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
  // No fallback: the host stops starting processes, journals the failure once
  // and every call from now on reports it.
  const failFatally = (code, detail = {}) => {
    fatal = nativeLedgerFailure(code, detail);
    journal({ state: 'failed', code, fatal: true, ...detail });
  };
  const crashLooping = () => {
    const since = Date.now() - NATIVE_LEDGER_CRASH_WINDOW_MS;
    while (exits.length && exits[0] < since) exits.shift();
    return exits.length >= NATIVE_LEDGER_CRASH_LIMIT;
  };
  const begin = async () => {
    if (crashLooping()) { failFatally('ledger_native_crash_loop', { exits: exits.length, windowMs: NATIVE_LEDGER_CRASH_WINDOW_MS }); return; }
    eligibility ??= nativeLedgerEligibility(location);
    if (!eligibility.ok) { failFatally(eligibility.code, eligibility.detail); return; }
    // Only a test-hooks build has the fault seams; another would ignore them.
    if (faults && !eligibility.build.startsWith('ledger+hooks+')) { failFatally('ledger_native_fs_faults'); return; }
    const started = await startNativeLedgerProcess({ binary: eligibility.binary, workerData,
      env: faults ? { ...process.env, DEVRYAN_LEDGER_FS_FAULTS: faults } : process.env, build: eligibility.build, methods, readyTimeoutMs,
      signal: closing.signal, onMessage,
      onExit: ({ code, signal }, endpoint) => {
        if (live !== endpoint) return;
        live = null;
        if (!closed) {
          exits.push(Date.now());
          journal({ state: 'failed', code: 'ledger_native_exit', ...(Number.isInteger(code) ? { exitCode: code } : {}), ...(signal ? { signal } : {}) });
        }
        fail(code || signal ? Object.assign(new Error(`worker exited with ${code ?? signal}`), { code: 'worker_exit' }) : undefined);
      } });
    if (!started.ok) { if (!closed) failFatally(started.code); return; }
    if (closed) { started.endpoint.kill(); return; }
    live = started.endpoint;
    hold();
  };
  const ensure = () => {
    if (closed) return Promise.reject(unavailable());
    return (starting ??= begin().finally(() => { starting = null; }));
  };
  // A call's input, context and line are encoded when it is made, as the
  // worker's `postMessage` cloned them then: a caller that changes the input
  // afterwards, even while a host's first call waits for its process to
  // start, changes nothing the ledger records.
  const prepare = (method, args) => {
    const id = nextCall++, functions = new Map();
    const input = encodeWireValue(args, { onFunction: (fn) => { const fnID = nextFunction++; functions.set(fnID, fn); return fnID; } });
    return { id, functions, line: encodeLine({ type: 'call', id, method, input, context: captureExecutionContext() }) };
  };
  const call = (endpoint, { id, functions, line }) => new Promise((resolve, reject) => {
    const target = remoteExecutionTarget();
    try { target.signal?.throwIfAborted(); } catch (cause) { reject(cause); return; }
    const onAbort = () => { if (endpoint === live) endpoint.post({ type: 'abort', id, reason: encodeWireError(target.signal.reason) }); };
    target.signal?.addEventListener('abort', onAbort, { once: true });
    calls.set(id, { endpoint, target, functions, resolve, reject, context: AsyncLocalStorage.snapshot(),
      settle: () => { target.signal?.removeEventListener('abort', onAbort); target.settle(); } });
    hold();
    endpoint.write(line);
  });
  // The steady state calls the live process directly; a call that finds no
  // process waits for the start, in its caller's context, then goes to the
  // process it started or reports the start's fatal failure.
  const dispatch = (prepared) => {
    if (fatal) return Promise.reject(fatal);
    if (live) return call(live, prepared);
    const signal = remoteExecutionTarget().signal;
    if (signal?.aborted) return Promise.reject(signal.reason);
    const resume = AsyncLocalStorage.snapshot();
    return ensure().then(() => resume(() => dispatch(prepared)));
  };
  const invoke = (method, args) => {
    if (fatal) return Promise.reject(fatal);
    if (closed) return Promise.reject(unavailable());
    const signal = remoteExecutionTarget().signal;
    if (signal?.aborted) return Promise.reject(signal.reason);
    let prepared;
    try { prepared = prepare(method, args); } catch (cause) { return Promise.reject(cause); }
    return dispatch(prepared);
  };
  const host = Object.fromEntries(methods.map((method) => [method, (...args) => invoke(method, args)]));
  // Diagnostics: the worker's shape; the heap fields carry the child's
  // resident memory and the largest resident size seen, in MB.
  host.workerStatus = async () => {
    const current = live;
    const rss = current ? await residentMB(current.pid) : null;
    if (rss !== null) peakMB = Math.max(peakMB ?? 0, rss);
    return { running: Boolean(current), pendingCalls: calls.size, heapUsedMB: rss, heapTotalMB: current ? peakMB : null };
  };
  // Tests and host shutdown: stops the process; later calls fail.
  host.close = async () => {
    closed = true;
    closing.abort();
    const current = live, pending = starting;
    live = null;
    fail();
    await Promise.all([current?.stop(), pending]);
  };
  return host;
}
