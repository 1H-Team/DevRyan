// The process owner of the native ledger process `devryan-ledger` (research
// file 28, section 1.2; design file 36, section 2.1): one child that serves
// every service table attached to it. Two services speak protocol 2: the
// session mutation runtime (session-mutation-native.js, its 64 methods under
// their own names) and the session change service (session-change-native.js,
// `changes.<method>`). The owner keeps the process, the handshake, the fatal
// rules and the routing of every message; a service table keeps its method
// names, its observers, its error and how it prepares a process before its
// calls (`changes.open`).
//
// Process. Started lazily by the first call of any service. It inherits the
// host's environment and working directory. stdin and stdout carry the
// seam's messages, one JSON text per line (session-mutation-line.js); stderr
// is the host's own. The first line is `init {protocol: 2, workerData}` (the
// mutation service's options); the child answers
// `ready {methods, protocol, build}`. Calls made before `ready` are encoded
// at once (their input pinned) and wait in this host for the start to
// settle. When the child exits, pending calls of every service fail with
// that service's unavailable error (503, cause `worker_exit` when it exited
// with a non-zero status or a signal) and the next call starts a new child,
// which must pass the same handshake; each start is a new generation, and a
// service that prepares a process (the change service's `changes.open`) does
// so again before its next call. The child exits by itself when its stdin
// ends or its parent is gone; the last share's release ends its stdin and
// kills it after 2 s, and the host process kills every child it still has
// when it exits.
//
// Checks (once per owner, at the first start): macOS or Linux, the binary
// present and executable, its SHA-256 and size equal to its provenance file
// (`<binary>.json`), a `ledger+` build of protocol 2 (a test-hooks build only
// from the test-only DEVRYAN_LEDGER_NATIVE_PATH). A protocol 1 binary is
// refused (`ledger_native_protocol`): it serves no change service. Then the
// handshake: the protocol, the provenance's build and every method of both
// services (`ledger_native_methods` when one is missing), within 10 s.
// There is no fallback. An exit before `ready` and a 10 s wait for it are
// failed starts: each is journaled and counts as an exit of a started child
// does, and the calls that waited go to the next process (none was sent to
// the failed one, so none runs twice). A refusal, a spawn failure and a
// corrupt or foreign first line can never succeed: they are fatal at once,
// as are three exits or failed starts within 10 minutes, for the owner and
// so for every service (decision OD-1, shared fate): the owner journals it once (`ledger_native` /
// `failed`, `ledger_native_<cause>`, `fatal: true`), starts no process
// again, and every call from then on rejects with its service's unavailable
// error (`mutation_runtime_unavailable` or `session_changes_unavailable`,
// both 503, decision OD-5) whose cause carries that code, until the host's
// process restarts.
//
// Sharing. `sharedNativeLedgerOwner` keeps one owner per host process (a
// module-level registry), so both hosts attach to the same child; a host
// built without one gets a private owner of its own. The composition gives
// the registry the ledger's storage once, before either host is built
// (`provideNativeLedgerStorage`, plan package X2d-3a): the registry's owner
// then starts the child for the change service alone too (its `init`
// carries that storage when no mutation share supplies one). Each attach is a share;
// a share's release fails that share's calls in flight and detaches it, and
// the child ends after the last share is released (the registry then
// forgets the owner). One share per service. `close()` releases every
// share at once (a composition's shutdown, so an in-process restart of the
// web host never leaves the previous construction's child running).
//
// Streams. Result streams (`{__devryanStream: n}` in a result, receipt
// bytes) are pulled from the process that returned them: `pull {stream}`,
// answered by `chunk`; `stream-return {stream}` when the host stops early.
// Input streams (a service that allows them, the change service: an async
// iterable in a call's input) cross the other way: the input carries
// `{__devryanStream: n}`, the child asks `input-pull {call, stream}` and the
// host answers `input-chunk {stream, value | done: true | error}` with the
// iterator's next item (encoded as a call input, so an item may hold
// streams of its own), in the call's context. Chunk boundaries are the
// producer's. `input-return {stream}` from the child makes the host call
// the iterator's `return()`; so does the end of the call (its result, its
// failure or the process's exit) for an iterator not yet done.
//
// Fault seams (test-only). `fsFaults: { ops, on }` (the mutation service's
// option) names `node:fs` calls of the ledger (`lstat`, `statfs`, `mkdir`,
// `readdir`, `open`, `writeFile`) that `on({ op, path })` decides before
// they run: the child gets DEVRYAN_LEDGER_FS_FAULTS, writes
// `fs-fault {id, op, path}` and waits for `fs-fault-result`. Only a
// test-hooks build has the seams; with any other build the owner fails
// fatally (`ledger_native_fs_faults`) instead of running unfaulted.
//
// Owner locks. The child takes the ledger's `owner.lock` and the change
// store's locks under its own pid, so a dead child's lock is reclaimed by
// any later owner at its next retry under the cross-process rules
// (atomic-file.js).
import { AsyncLocalStorage } from 'node:async_hooks';
import { execFile, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { captureExecutionContext, remoteExecutionTarget, withForwardedProgress } from './execution-admission.js';
import { decodeLine, encodeLine, lineReader } from './session-mutation-line.js';
import { decodeWireError, decodeWireValue, encodeWireError, encodeWireValue } from './session-mutation-wire.js';
import { withoutLaunchSecrets } from '@devryan/shared-runtime/lib/launch-secret-names.js';

/** Test-only: the binary to use instead of the packaged one (the isolation guard strips it). */
export const NATIVE_LEDGER_PATH_VARIABLE = 'DEVRYAN_LEDGER_NATIVE_PATH';
export const NATIVE_LEDGER_PROTOCOL = 2;
export const NATIVE_LEDGER_READY_TIMEOUT_MS = 10_000;
export const NATIVE_LEDGER_CRASH_LIMIT = 3;
export const NATIVE_LEDGER_CRASH_WINDOW_MS = 10 * 60_000;
const CLOSE_GRACE_MS = 2_000;
// Starts that may succeed the next time; every other refusal would repeat.
const FAILED_STARTS = new Set(['ledger_native_exit', 'ledger_native_ready_timeout']);

// Packaged apps load this module from app.asar; the binary is one of the
// unpacked files beside it, as the worker script is.
const besideModule = (relative) => {
  const file = fileURLToPath(new URL(relative, import.meta.url));
  const unpacked = file.replace(`${path.sep}app.asar${path.sep}`, `${path.sep}app.asar.unpacked${path.sep}`);
  return unpacked !== file && existsSync(unpacked) ? unpacked : file;
};

/** Every setting the ledger process reads from its environment, for a host that starts it with a chosen one (`getEnv`). */
export const NATIVE_LEDGER_SETTINGS = Object.freeze([
  'DEVRYAN_ARTIFACT_DIR', 'DEVRYAN_CHILD_VIEW_PREWARM', 'DEVRYAN_CONFINED_RECEIPT_AUTHORITY', 'DEVRYAN_EXECUTION_IO_CAP', 'DEVRYAN_LAZY_BASE_RUNS',
  'DEVRYAN_LEDGER_ANCESTOR_MEMO', 'DEVRYAN_LEDGER_ANCESTRY_COMPACTION', 'DEVRYAN_LEDGER_BASELINE_REFS', 'DEVRYAN_LEDGER_COMPLEXITY_GUARD',
  'DEVRYAN_LEDGER_DIRECT_LISTINGS', 'DEVRYAN_LEDGER_DIRECT_TREES', 'DEVRYAN_LEDGER_FAST_INGEST', 'DEVRYAN_LEDGER_INCREMENTAL_FILE_INDEX',
  'DEVRYAN_LEDGER_PACK', 'DEVRYAN_LEDGER_PATH_WINNERS', 'DEVRYAN_LEDGER_PERSISTENT_INDEX', 'DEVRYAN_LEDGER_PERSISTENT_READER',
  'DEVRYAN_LEDGER_RECORD_CACHE', 'DEVRYAN_LEDGER_REPOSITORY_CACHE', 'DEVRYAN_LEDGER_RESTAMP_BATCH', 'DEVRYAN_LEDGER_SNAPSHOT_REUSE',
  'DEVRYAN_LEDGER_SYNC_WALKS', 'DEVRYAN_MODULE_CACHE_OVERLAY', 'DEVRYAN_PERSISTENT_OBJECT_VERIFY', 'DEVRYAN_PREPARED_BASELINE_REUSE',
  'DEVRYAN_STALL_AWARE_DEADLINES', 'DEVRYAN_VIEW_CLONE', 'DEVRYAN_VIEW_FAST_MATERIALIZE', 'DEVRYAN_VIEW_REUSE', 'DEVRYAN_VIEW_SHARED_STANDBY',
  'DEVRYAN_VIEW_STAT_REUSE',
]);

/** Where the binary is: the test-only path when set, else the packaged `lib/native/devryan-ledger`. */
export function locateNativeLedger(env = process.env) {
  const named = env[NATIVE_LEDGER_PATH_VARIABLE];
  if (typeof named === 'string' && named !== '') return { binary: path.resolve(named), source: 'test' };
  return { binary: besideModule('./native/devryan-ledger'), source: 'packaged' };
}

const refuse = (code, detail = {}) => ({ ok: false, code, detail });
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

/**
 * The checks before the first spawn of an owner's life. Returns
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

/** The cause every service's unavailable error carries after a fatal failure of its owner. */
export const nativeLedgerFatalCause = (code, detail = {}) => Object.assign(new Error(`devryan-ledger failed: ${code}`), { code, ...detail });

const residentMB = (pid) => new Promise((resolve) => {
  execFile('ps', ['-o', 'rss=', '-p', String(pid)], { timeout: 5_000, env: withoutLaunchSecrets(process.env) }, (error, stdout) => {
    const kib = Number.parseInt(String(stdout ?? '').trim(), 10);
    resolve(!error && Number.isFinite(kib) && kib > 0 ? Math.round(kib / 1024) : null);
  });
});

/**
 * One ledger process for the services attached to it. `location` is what
 * the creator read (locateNativeLedger), so nothing here reads the
 * environment per call; `methods` is every method `ready` must list (both
 * services' tables).
 *
 * `attach(service)` returns a share. A service is
 * `{ name, unavailable(cause), observers?, journal?, workerData?, fsFaults?,
 * readyTimeoutMs?, prepare?(share, endpoint) }`: `unavailable(cause)` makes
 * the error its calls reject with when the process is gone or failed
 * fatally; `observers` maps the observer names the process may call back
 * or notify to their functions; `journal` takes the owner's `ledger_native`
 * records (the first attached service that has one, so each is journaled
 * once); `workerData`, `fsFaults` and `readyTimeoutMs` are the mutation
 * service's (`init` carries `workerData`); `prepare` runs before the
 * service's first call on each process (a promise its calls wait for).
 *
 * `getEnv` gives the environment each started process gets, and with it the
 * Git it starts; without one it is the host's own without its launch
 * secrets (`withoutLaunchSecrets`).
 */
export function createNativeLedgerOwner({ location, methods, storage, getEnv }) {
  let eligibility = null, live = null, starting = null, fatal = null, closed = false, nextCall = 1, nextFunction = 1, nextInput = 1, peakMB = null;
  const closing = new AbortController();
  const calls = new Map(), pulls = new Map(), inputs = new Map(), exits = [], shares = new Set();
  const services = () => [...shares].map((share) => share.service);
  const provider = () => services().find((service) => service.workerData);
  const journal = (record) => {
    const sink = services().find((service) => typeof service.journal === 'function')?.journal;
    try { sink?.({ phase: 'ledger_native', ...record }); } catch { /* Observer only. */ }
  };
  const observer = (name) => {
    for (const service of services()) if (typeof service.observers?.[name] === 'function') return service.observers[name];
    return undefined;
  };
  // The service a callback belongs to: its call's, or the one whose observers name it.
  const serviceOf = (call, name) => call?.share.service
    ?? services().find((service) => service.observers && Object.hasOwn(service.observers, name)) ?? services()[0]
    ?? { unavailable: () => new Error('mutation_runtime_unavailable') };
  const hold = () => { if (!live) return; if (calls.size || pulls.size) live.ref(); else live.unref(); };
  // An input stream's producer is told the call stopped reading it.
  const returnInput = (stream) => {
    const input = inputs.get(stream);
    if (!input) return;
    inputs.delete(stream);
    if (input.done || !input.iterator) return;
    input.done = true;
    Promise.resolve().then(() => input.iterator.return?.()).catch(() => { /* The producer's own failure. */ });
  };
  const endInputs = (call) => { for (const stream of call.inputs) returnInput(stream); };
  // Fails the calls (and result pulls) of `only` (a share) or of every share, each with its service's error.
  const fail = (cause, only = null) => {
    for (const [id, call] of calls) {
      if (only && call.share !== only) continue;
      calls.delete(id);
      call.settle();
      endInputs(call);
      call.reject(call.share.service.unavailable(cause));
    }
    for (const [stream, pending] of pulls) {
      if (only && pending.share !== only) continue;
      pulls.delete(stream);
      pending.reject(pending.share.service.unavailable(cause));
    }
  };
  const inContext = (callID, action) => {
    const run = calls.get(callID)?.context;
    return run ? run(action) : action();
  };
  // A stream is pulled from the process that returned it, and only while it lives.
  const toStream = (endpoint, share) => (stream) => (async function* () {
    let finished = false;
    try {
      for (;;) {
        const chunk = await new Promise((resolve, reject) => {
          if (endpoint !== live) { reject(share.service.unavailable()); return; }
          pulls.set(stream, { resolve, reject, share });
          hold();
          endpoint.post({ type: 'pull', stream });
        });
        if (chunk.done) { finished = true; return; }
        yield Buffer.isBuffer(chunk.value) || !(chunk.value instanceof Uint8Array) ? chunk.value
          : Buffer.from(chunk.value.buffer, chunk.value.byteOffset, chunk.value.byteLength);
      }
    } finally { if (!finished && endpoint === live) endpoint.post({ type: 'stream-return', stream }); }
  })();
  // An input value: its functions answered for call `owner`, its async iterables pulled as input streams of it.
  const encodeInput = (value, owner) => encodeWireValue(value, {
    onFunction: (fn) => { const fnID = nextFunction++; owner.functions.set(fnID, fn); return fnID; },
    ...(owner.streams ? { onStream: (iterable) => {
      const stream = nextInput++;
      inputs.set(stream, { call: owner.id, iterable, iterator: null, done: false });
      owner.inputs.add(stream);
      return stream;
    } } : {}),
  });
  // `input-pull`: the next item of one of the asking call's input streams, in that call's context.
  const pullInput = async (message, endpoint) => {
    const { stream } = message;
    const input = inputs.get(stream);
    const call = input ? calls.get(input.call) : undefined;
    if (!input || !call || call.endpoint !== endpoint || input.call !== message.call) {
      endpoint.post({ type: 'input-chunk', stream, done: true });
      return;
    }
    let answer;
    try {
      const step = await inContext(input.call, () => {
        input.iterator ??= input.iterable[Symbol.asyncIterator]();
        return input.iterator.next();
      });
      if (step?.done) { input.done = true; inputs.delete(stream); call.inputs.delete(stream); answer = { type: 'input-chunk', stream, done: true }; }
      else answer = { type: 'input-chunk', stream, value: encodeInput(step?.value, call) };
    } catch (cause) {
      input.done = true;
      inputs.delete(stream);
      call.inputs.delete(stream);
      answer = { type: 'input-chunk', stream, error: encodeWireError(cause) };
    }
    if (endpoint === live) endpoint.post(answer);
  };
  // Messages of one process: every answer goes back to the process that asked.
  const onMessage = async (message, endpoint) => {
    switch (message?.type) {
      case 'result': {
        const call = calls.get(message.id);
        if (!call || call.endpoint !== endpoint) return;
        calls.delete(message.id);
        call.target.steps(message.steps ?? []);
        call.settle();
        endInputs(call);
        if (message.failed) call.reject(decodeWireError(message.error));
        else call.resolve(decodeWireValue(message.value, { toStream: toStream(endpoint, call.share) }));
        hold();
        return;
      }
      case 'report': { const call = calls.get(message.id); if (call?.endpoint === endpoint) call.target.report(message.record); return; }
      case 'progress': { const call = calls.get(message.id); if (call?.endpoint === endpoint) call.target.progress({ waiting: message.waiting === true }); return; }
      case 'observe': try { inContext(message.cause, () => observer(message.observer)?.(message.payload)); } catch { /* Observer only. */ } return;
      case 'callback': {
        const { id, target } = message;
        try {
          const owner = target?.observer ? null : calls.get(target?.call);
          const fn = target?.observer ? observer(target.observer) : owner?.endpoint === endpoint ? owner.functions.get(target?.fn) : undefined;
          if (typeof fn !== 'function') throw serviceOf(owner, target?.observer).unavailable();
          const args = decodeWireValue(message.args ?? []);
          // Progress the callback reports moves the ledger's meter of the
          // context that called back (`callback-progress`), as inline.
          const value = await inContext(target?.call ?? target?.cause, () => withForwardedProgress(
            (waiting) => { if (endpoint === live) endpoint.post({ type: 'callback-progress', id, waiting }); }, () => fn(...args)));
          endpoint.post({ type: 'callback-result', id, failed: false, value: encodeWireValue(value) });
        } catch (cause) { endpoint.post({ type: 'callback-result', id, failed: true, error: encodeWireError(cause) }); }
        return;
      }
      case 'input-pull': await pullInput(message, endpoint); return;
      case 'input-return': { const input = inputs.get(message.stream); if (input) calls.get(input.call)?.inputs.delete(message.stream); returnInput(message.stream); return; }
      // Test-only: a call the host decides (`fsFaults`, the test-hooks build).
      case 'fs-fault': {
        const { id, op, path: file } = message;
        try {
          const value = await provider()?.fsFaults?.on?.({ op, path: file });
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
  // No fallback: the owner stops starting processes, journals the failure
  // once and every call of every service from now on reports it.
  const failFatally = (code, detail = {}) => {
    fatal = nativeLedgerFatalCause(code, detail);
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
    const options = provider() ?? {};
    // Test-only: the `node:fs` calls of the ledger that `fsFaults.on({ op, path })` decides.
    const faults = Array.isArray(options.fsFaults?.ops) && options.fsFaults.ops.length ? options.fsFaults.ops.join(',') : null;
    // Only a test-hooks build has the fault seams; another would ignore them.
    if (faults && !eligibility.build.startsWith('ledger+hooks+')) { failFatally('ledger_native_fs_faults'); return; }
    // No attached service supplies the init (the change service alone): the storage the registry was given, if any.
    const workerData = options.workerData ?? (typeof storage === 'string' ? { directory: storage, observers: {} } : { observers: {} });
    const env = getEnv?.() ?? withoutLaunchSecrets(process.env);
    const started = await startNativeLedgerProcess({ binary: eligibility.binary, workerData,
      env: faults ? { ...env, DEVRYAN_LEDGER_FS_FAULTS: faults } : env, build: eligibility.build, methods,
      readyTimeoutMs: options.readyTimeoutMs ?? NATIVE_LEDGER_READY_TIMEOUT_MS, signal: closing.signal, onMessage,
      onExit: ({ code, signal }, endpoint) => {
        if (live !== endpoint) return;
        live = null;
        if (!closed) {
          exits.push(Date.now());
          journal({ state: 'failed', code: 'ledger_native_exit', ...(Number.isInteger(code) ? { exitCode: code } : {}), ...(signal ? { signal } : {}) });
        }
        fail(code || signal ? Object.assign(new Error(`worker exited with ${code ?? signal}`), { code: 'worker_exit' }) : undefined);
      } });
    if (!started.ok) {
      if (closed) return;
      if (!FAILED_STARTS.has(started.code)) { failFatally(started.code); return; }
      // Not fatal: the waiting calls ask again, up to the limit an exit counts against.
      exits.push(Date.now());
      journal({ state: 'failed', code: started.code });
      return;
    }
    if (closed) { started.endpoint.kill(); return; }
    live = started.endpoint;
    hold();
  };
  const ensure = () => {
    if (closed) return Promise.reject(new Error('ledger_native_closed'));
    return (starting ??= begin().finally(() => { starting = null; }));
  };
  const call = (endpoint, { id, functions, inputs: streams, streams: streamed, line }, share) => new Promise((resolve, reject) => {
    const target = remoteExecutionTarget();
    try { target.signal?.throwIfAborted(); } catch (cause) { reject(cause); return; }
    const onAbort = () => { if (endpoint === live) endpoint.post({ type: 'abort', id, reason: encodeWireError(target.signal.reason) }); };
    target.signal?.addEventListener('abort', onAbort, { once: true });
    calls.set(id, { id, endpoint, share, target, functions, inputs: streams, streams: streamed, resolve, reject, context: AsyncLocalStorage.snapshot(),
      settle: () => { target.signal?.removeEventListener('abort', onAbort); target.settle(); } });
    hold();
    endpoint.write(line);
  });

  // Closes the owner for good: no process starts again, every call in flight fails, and the child ends.
  let stopped = null;
  const stop = () => (stopped ??= (async () => {
    closed = true;
    owner.onClosed?.();
    closing.abort();
    const current = live, pending = starting;
    live = null;
    fail();
    await Promise.all([current?.stop(), pending]);
  })());

  const owner = {
    /** The process's pid while one runs (diagnostics and tests). */
    get pid() { return live?.pid ?? null; },
    get closed() { return closed; },
    /**
     * Releases every share and ends the child: a composition's shutdown
     * (a web host stop before an in-process restart), so the next
     * construction's child is the only one on the data root and finds this
     * child's pending captures owned by a dead pid. Idempotent.
     */
    async close() {
      await Promise.all([...shares].map((share) => share.release()));
      await stop();
    },
    attach(service) {
      if (closed) throw Object.assign(new TypeError('The native ledger owner is closed'), { code: 'ledger_owner_closed' });
      if ([...shares].some((share) => share.service.name === service.name)) {
        throw Object.assign(new TypeError(`The native ledger owner already serves ${service.name}`), { code: 'ledger_owner_service_taken' });
      }
      let released = false, fatalError = null;
      const share = {
        service,
        get released() { return released; },
        // A call's input, context and line are encoded when it is made, as the
        // worker's `postMessage` cloned them then: a caller that changes the
        // input afterwards, even while the first call waits for its process
        // to start, changes nothing the ledger records.
        prepare(method, args, { streams = false } = {}) {
          const prepared = { id: nextCall++, functions: new Map(), inputs: new Set(), streams };
          const input = encodeInput(args, prepared);
          prepared.line = encodeLine({ type: 'call', id: prepared.id, method, input, context: captureExecutionContext() });
          return prepared;
        },
        // The steady state calls the live process directly; a call that finds no
        // process waits for the start, in its caller's context, then goes to the
        // process it started (prepared by its service first), asks for another
        // start when that one failed (at most the crash limit's) or reports the
        // owner's fatal failure. It is sent only to a process that is ready.
        dispatch(prepared) {
          if (fatal) return Promise.reject(fatalError ??= service.unavailable(fatal));
          if (released || closed) return Promise.reject(service.unavailable());
          const resume = AsyncLocalStorage.snapshot();
          if (live) {
            const ready = service.prepare?.(share, live);
            if (!ready) return call(live, prepared, share);
            return ready.then(() => resume(() => share.dispatch(prepared)));
          }
          const signal = remoteExecutionTarget().signal;
          if (signal?.aborted) return Promise.reject(signal.reason);
          return ensure().then(() => resume(() => share.dispatch(prepared)));
        },
        invoke(method, args, options) {
          if (fatal) return Promise.reject(fatalError ??= service.unavailable(fatal));
          if (released || closed) return Promise.reject(service.unavailable());
          const signal = remoteExecutionTarget().signal;
          if (signal?.aborted) return Promise.reject(signal.reason);
          let prepared;
          try { prepared = share.prepare(method, args, options); } catch (cause) { return Promise.reject(cause); }
          return share.dispatch(prepared);
        },
        /** One call on `endpoint` only (a service's preparation of that process). */
        callOn(endpoint, method, args) {
          let prepared;
          try { prepared = share.prepare(method, args); } catch (cause) { return Promise.reject(cause); }
          if (endpoint !== live) return Promise.reject(service.unavailable());
          return call(endpoint, prepared, share);
        },
        // Diagnostics: the worker's shape; the heap fields carry the child's
        // resident memory and the largest resident size seen, in MB.
        async status() {
          const current = live;
          const rss = current ? await residentMB(current.pid) : null;
          if (rss !== null) peakMB = Math.max(peakMB ?? 0, rss);
          return { running: Boolean(current), pendingCalls: calls.size, heapUsedMB: rss, heapTotalMB: current ? peakMB : null };
        },
        // Releases this share: its calls in flight fail; the last share's release stops the process.
        async release() {
          if (released) return;
          released = true;
          fail(undefined, share);
          shares.delete(share);
          if (shares.size) return;
          await stop();
        },
      };
      shares.add(share);
      return share;
    },
  };
  return owner;
}

// One owner per host process: both hosts of a process attach to it.
const registry = new Map();
// The ledger's storage, given once by the composition (provideNativeLedgerStorage).
let registryStorage = null;
/**
 * Gives the registry the ledger's storage directory (the mutation host's
 * `directory`), once, before either host is built: an owner the registry
 * creates then starts its process with `init.workerData = { directory,
 * observers: {} }` when no attached service supplies one, so the change
 * host can start the child on its own. Giving the same directory again does
 * nothing; another one throws `ledger_owner_conflict`; a relative or empty
 * one is refused (`TypeError`). A host built without the registry keeps an
 * owner of its own (privateNativeLedgerOwner), which this does not reach.
 * A process the change host started serves the mutation host when it
 * attaches, with no mutation observers until the next process generation
 * (the observers named in `init` are the started process's).
 */
export function provideNativeLedgerStorage(directory) {
  if (typeof directory !== 'string' || !path.isAbsolute(directory)) throw new TypeError('The native ledger storage must be an absolute directory');
  if (registryStorage !== null && registryStorage !== directory) {
    throw Object.assign(new TypeError(`This process's native ledger storage is ${registryStorage}, not ${directory}`), { code: 'ledger_owner_conflict' });
  }
  registryStorage = directory;
}
/** Test-only: forgets the storage given to the registry. */
export function resetNativeLedgerStorage() { registryStorage = null; }
/**
 * The owner every host of this process shares (created by the first
 * caller with its `location` and `methods`, and the storage given to the
 * registry; forgotten once its last share is released, so a later caller
 * starts a new one).
 */
export function sharedNativeLedgerOwner({ location, methods }) {
  const key = process.pid;
  const existing = registry.get(key);
  if (existing && !existing.closed) {
    if (existing.location.binary !== location.binary) {
      throw Object.assign(new TypeError(`This process's native ledger owner runs ${existing.location.binary}, not ${location.binary}`), { code: 'ledger_owner_conflict' });
    }
    return existing.owner;
  }
  const owner = createNativeLedgerOwner({ location, methods, ...(registryStorage !== null ? { storage: registryStorage } : {}) });
  owner.onClosed = () => { if (registry.get(key)?.owner === owner) registry.delete(key); };
  registry.set(key, { owner, location, get closed() { return owner.closed; } });
  return owner;
}
