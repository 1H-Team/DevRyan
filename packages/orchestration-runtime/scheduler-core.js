// The Rust scheduler core (`devryan-scheduler-core`), run as WebAssembly in
// this process (refactor plan section 0c, package X3b; decision OD-X3-1): the
// module and its provenance under lib/native (written by
// scripts/build-scheduler-core.mjs), its synchronous channel, and the shell
// that presents the scheduler's 53 members over it.
//
// The channel speaks the candidate protocol (`devryan-scheduler-candidate`,
// version 7, written out at the head of
// scripts/scheduler-conformance/process-candidate.mjs) through the module's
// one import and its re-entrant export (crates/scheduler-core-wasm): the core
// asks the host for what it reads and does (option members, clock, draws,
// ports, settlements), and the host delivers its inputs (calls, control
// methods, timers, port answers, aborts) and runs the core's jobs in one
// microtask after the deliveries that queued them, the job order the
// scheduler conformance harness proved (decision OD-X3-2: the harness's
// model, not V8's queue). The harness judges this channel as a candidate
// (process-candidate.mjs with `channel`), the product's shell
// (`createSchedulerCore`) answers the same requests from the real options.
//
// What crosses is held by id only while a side holds it (version 6,
// `release`): the shell holds the core's objects and functions weakly and
// tells the core which functions it dropped (`release`); the core tells the
// shell which of the host's values it dropped (`rel`). Objects the core
// changes are written into the host's live objects at every crossing
// (`eager`), as a JavaScript scheduler's changes are seen at once.
//
// The host's async context crosses too (version 7, `context`): every delivery
// carries a snapshot of the context it is made in (`AsyncLocalStorage
// .snapshot()`, held by id until the core drops it), the core runs what the
// delivery runs and every job it queues in a frame that holds it, as V8 does
// for the JavaScript scheduler, and each request of the core names the
// snapshot it was made under, which the shell runs it in. So a port, an option
// or a timer the core calls sees the caller's `AsyncLocalStorage` stores, not
// those of whichever delivery happened to queue the drain.
//
// Option B of decision OD-X3-2 (`interleave`, version 7; built, not yet used
// by the product): instead of draining the core's jobs in one microtask, the
// shell queues one V8 microtask for each job the core queues, at the moment it
// is queued (every message of the core counts the jobs queued since the last,
// `qj`), and each of those runs exactly the core's oldest job (`step`). Both
// queues are FIFO, so the core's jobs and V8's run in the one order a single
// queue gives them, as the JavaScript scheduler's jobs run among the server's.
//
// One promise of the core is one promise here (X3b-2d, `p`): a member that
// returns the same promise twice (`shutdown`) hands its caller the same
// promise twice, held weakly by the core's id and released (`release`) once
// collected, so `s1 === s2` and the caller's reactions on either run in the
// order it registered them, as with the JavaScript scheduler.
//
// No switch and no fallback: a module that is missing, altered or fails to
// instantiate, a refusal, a trap or a protocol failure throws an Error whose
// `code` is `scheduler_core_<cause>`; after a failure inside a call the
// instance is not used again (its frames were unwound without their
// destructors), every member throws that failure, and it is reported once
// through `onFailure`.
//
// Never load a native Rust module into this process instead: a fault there
// would end the process that hosts the server and every session.
import { AsyncLocalStorage } from 'node:async_hooks';
import { createHash, randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { REQUIRED_CHECK_CORRECTION } from './check-correction.js';
import { USER_CHECK_WAIVER } from './required-checks.js';
import { ManagedOrchestrationError, USER_STOPPED_RECOVERY } from './scheduler.js';

/** The ABI this loader speaks; the module's `sc_abi_version` must match. */
export const SCHEDULER_CORE_ABI_VERSION = 1;
export const SCHEDULER_CORE_PROTOCOL = 'devryan-scheduler-candidate';
export const SCHEDULER_CORE_PROTOCOL_VERSION = 7;
/** Why the core failed; the thrown error's `code` is `scheduler_core_<cause>`. */
export const SCHEDULER_CORE_ERROR_CAUSES = Object.freeze([
  'missing', 'provenance', 'hash', 'compile', 'abi', 'instantiate', 'trap', 'fatal', 'refused', 'protocol', 'failed',
]);
const EXPORTS = Object.freeze(['sc_abi_version', 'sc_input', 'sc_deliver', 'sc_output_ptr', 'sc_output_len', 'sc_panic_ptr', 'sc_panic_len', 'sc_table_len', 'sc_table_live']);
const IMPORT_MODULE = 'devryan_scheduler_core';
const DEFAULT_MODULE = new URL('./lib/native/scheduler-core.wasm', import.meta.url);
const DEFAULT_PROVENANCE = new URL('./lib/native/scheduler-core.json', import.meta.url);

/** The scheduler's public members, in the JavaScript scheduler's own order. */
export const SCHEDULER_MEMBERS = Object.freeze([
  'initialize', 'recoverStoppedRuntime', 'withRuntimeRestart', 'submit', 'cancelTask', 'recordOperatorStop', 'acceptOperatorStop',
  'withdrawOperatorStop', 'readOperatorStop', 'declareObjectiveChecks', 'discardObjectiveChecks', 'getObjectiveRequiredChecks',
  'getRequiredCheckTasks', 'acceptPrimaryPrompt', 'recordPrimaryStep', 'claimPrimaryStepBudgetWarning', 'correctRequiredCheck',
  'waiveRequiredChecks', 'getRequiredCheckTask', 'childAttempt', 'getChildAssignment', 'recordRequiredChecks', 'recordRequiredCheck',
  'waitForTask', 'waitForAnyTask', 'waitForResultCommit', 'waitForResultAction', 'waitForDispatchBarrier', 'inspectDispatchBarrier',
  'listReadyProviderRecoveryContinuations', 'claimProviderRecoveryContinuation', 'releaseProviderRecoveryContinuation',
  'verifyRecoveredCollection', 'inspectAgentHandoff', 'confirmAgentHandoff', 'acknowledgeResult', 'setResultAutoResume',
  'cancelAutoResumeForSession', 'cancelSessionsForRemoval', 'shutdown', 'releaseModeLease', 'flush', 'getTask', 'verifyTaskDispatch',
  'verifyNativeJobSegment', 'readNativeJobInputDispositions', 'verifyTaskSettlement', 'listTasks', 'withNativePromptContext',
  'getSnapshot', 'getDiagnostics', 'getResultEnvelope', 'listResultEnvelopes',
]);

/** The error a failure of the core throws: message and `code` `scheduler_core_<cause>`, status 500. */
export function schedulerCoreError(cause, detail, origin) {
  const code = `scheduler_core_${cause}`;
  return Object.assign(new Error(detail ? `${code}: ${detail}` : code, origin === undefined ? undefined : { cause: origin }), { code, status: 500 });
}

const loaded = new Map(); // module URL -> { compiled } | { cause }

/** The compiled module, after its provenance and hash check; loaded once per URL, synchronously. Throws on failure. */
export function loadSchedulerCoreModule({ moduleUrl = DEFAULT_MODULE, provenanceUrl = DEFAULT_PROVENANCE } = {}) {
  const key = `${moduleUrl}\u0000${provenanceUrl}`;
  let entry = loaded.get(key);
  if (!entry) {
    entry = compile(moduleUrl, provenanceUrl);
    loaded.set(key, entry);
  }
  if (entry.cause) throw schedulerCoreError(entry.cause);
  return entry.compiled;
}

/**
 * A module from bytes, checked only for its ABI (no provenance): for the harness's runs of a module built outside
 * the tracked one (a planted build). The product loads only the tracked module (`loadSchedulerCoreModule`).
 */
export function compileSchedulerCoreBytes(bytes) {
  const checked = checkAbi(bytes);
  if (checked.cause) throw schedulerCoreError(checked.cause);
  return checked.compiled;
}

function checkAbi(bytes) {
  let compiled;
  try { compiled = new WebAssembly.Module(bytes); } catch { return { cause: 'compile' }; }
  const exported = new Map(WebAssembly.Module.exports(compiled).map((item) => [item.name, item.kind]));
  if (exported.get('memory') !== 'memory' || EXPORTS.some((name) => exported.get(name) !== 'function')) return { cause: 'abi' };
  return { compiled };
}

function compile(moduleUrl, provenanceUrl) {
  let bytes;
  try { bytes = readFileSync(moduleUrl); } catch { return { cause: 'missing' }; }
  let provenance;
  try { provenance = JSON.parse(readFileSync(provenanceUrl, 'utf8')); } catch { return { cause: 'provenance' }; }
  if (provenance?.schemaVersion !== 1 || typeof provenance.sha256 !== 'string' || !/^[0-9a-f]{64}$/.test(provenance.sha256)
    || provenance.abiVersion !== SCHEDULER_CORE_ABI_VERSION) return { cause: 'provenance' };
  if (bytes.length !== provenance.bytes || createHash('sha256').update(bytes).digest('hex') !== provenance.sha256) return { cause: 'hash' };
  return checkAbi(bytes);
}

const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8', { fatal: true });

/**
 * A synchronous channel to a new instance of the core: `exchange(message, onRequest)` delivers one request of the
 * host and returns the core's answer (an object with `r`); a request of the core meanwhile goes to the innermost
 * exchange's `onRequest`, whose result answers it, and may itself exchange (an input delivered inside a port call).
 * `onMessage(message)` sees every message of the core first (version 6's `d` and `rel`). A fatal error of the core
 * throws `scheduler_core_fatal`; a trap `scheduler_core_trap`. After any throw out of an exchange the instance is
 * abandoned: its frames were unwound without their destructors.
 */
export function openSchedulerCoreChannel({ onMessage = () => {}, compiled = loadSchedulerCoreModule() } = {}) {
  const handlers = [];
  let exports = null;
  let abandoned = false;
  let closed = null;
  let failure = null; // the fatal error a request carried, thrown again at the export's caller

  const memory = () => exports.memory.buffer;
  const write = (text) => {
    const bytes = encoder.encode(text);
    const ptr = exports.sc_input(bytes.length) >>> 0;
    new Uint8Array(memory(), ptr, bytes.length).set(bytes);
    return bytes.length;
  };
  const read = (ptr, len) => decoder.decode(new Uint8Array(memory(), ptr >>> 0, len >>> 0));
  const panicText = () => { try { return read(exports.sc_panic_ptr(), exports.sc_panic_len()); } catch { return ''; } };
  const parse = (text, what) => {
    let parsed;
    try { parsed = JSON.parse(text); } catch { throw schedulerCoreError('protocol', `${what} that is no JSON`); }
    if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) throw schedulerCoreError('protocol', `${what} that is no object`);
    return parsed;
  };

  function hostExchange(ptr, len) {
    const request = parse(read(ptr, len), 'a request of the core');
    if ('x' in request) { failure = schedulerCoreError('fatal', String(request.x).slice(0, 2000)); throw failure; }
    onMessage(request);
    const handler = handlers.at(-1);
    if (!handler) { failure = schedulerCoreError('protocol', `a request of the core (${request.q}) outside an exchange`); throw failure; }
    return write(JSON.stringify({ r: handler(request) }));
  }

  try {
    exports = new WebAssembly.Instance(compiled, { [IMPORT_MODULE]: { host_exchange: hostExchange } }).exports;
  } catch (error) {
    throw schedulerCoreError('instantiate', String(error?.message ?? error), error);
  }
  if (exports.sc_abi_version() !== SCHEDULER_CORE_ABI_VERSION) throw schedulerCoreError('abi');

  function exchange(message, onRequest) {
    if (closed) throw schedulerCoreError('failed', 'the channel is closed');
    // An instance a throw left is not used again, but for `sync`: what it holds is read back once, as a candidate
    // process left waiting still answers it.
    if (abandoned && message?.t !== 'sync') throw schedulerCoreError('failed', 'the core failed in an earlier call and is not used again');
    handlers.push(onRequest);
    try {
      const len = write(JSON.stringify(message));
      exports.sc_deliver(len);
      const answer = parse(read(exports.sc_output_ptr(), exports.sc_output_len()), 'an answer of the core');
      onMessage(answer);
      if (!('r' in answer)) throw schedulerCoreError('protocol', 'an answer of the core with no r');
      return answer;
    } catch (error) {
      abandoned = true;
      if (error instanceof WebAssembly.RuntimeError) {
        const reported = failure;
        throw reported ?? schedulerCoreError('trap', panicText() || error.message, error);
      }
      throw error;
    } finally {
      handlers.pop();
    }
  }

  return {
    exchange,
    /** Ends the channel: no exchange after it (the instance is dropped with the channel). */
    close() { closed ??= { code: 0, signal: null }; return closed; },
    get closed() { return closed; },
    /** True once a throw left an exchange: the instance is not used again. */
    get abandoned() { return abandoned && handlers.length === 0; },
    /** The core's id table: `{ size, live }` (the bound's tests). */
    table() { return { size: exports.sc_table_len() >>> 0, live: exports.sc_table_live() >>> 0 }; },
    /** The module's linear memory in bytes (it never shrinks). */
    memoryBytes() { return memory().byteLength; },
  };
}

// ------------------------------------------------------------------ the product's shell

const IMPLICIT_READS = new Set(['then', 'constructor', 'toJSON']);
const isImplicitKey = (key) => (typeof key === 'symbol' ? Symbol.keyFor(key) === undefined && key.description?.startsWith('Symbol.') : IMPLICIT_READS.has(key));
/** The scheduler module's own symbols, by the description the protocol names them with. */
const MODULE_SYMBOLS = new Map([
  [REQUIRED_CHECK_CORRECTION.description, REQUIRED_CHECK_CORRECTION],
  [USER_CHECK_WAIVER.description, USER_CHECK_WAIVER],
  [USER_STOPPED_RECOVERY.description, USER_STOPPED_RECOVERY],
]);
const DEFAULT_PREFIXES = Object.freeze({ createTaskId: 'dvr_task_', createLeaseToken: 'dvr_lease_', createWaveId: 'dvr_wave_' });
const isPlainObject = (value) => value !== null && typeof value === 'object' && !Array.isArray(value)
  && (Object.getPrototypeOf(value) === Object.prototype || Object.getPrototypeOf(value) === null);
const isPortObject = (value) => value !== null && typeof value === 'object' && !Array.isArray(value) && !isSignal(value)
  && (holdsFunctions(value) || (!isPlainObject(value) && !(value instanceof Error)));
const holdsFunctions = (value) => isPlainObject(value) && Object.values(value).some((item) => typeof item === 'function');
const isSignal = (value) => value !== null && typeof value === 'object' && Object.prototype.isPrototypeOf.call(AbortSignal.prototype, value);

/**
 * The scheduler on the Rust core: an object with the JavaScript scheduler's 53 members, over a new instance of the
 * module. `options` are `createManagedTaskScheduler`'s; the defaults the JavaScript scheduler takes for a missing
 * clock, timers, identifiers, `publishEvent`, `logger` and `persistence` are supplied here, as the JavaScript
 * supplies them. `onFailure(error)` hears the core's failure once (a refusal, a trap, a protocol failure); the
 * scheduler then throws that failure from every member.
 */
export function createSchedulerCore(options = {}, { compiled = undefined, onFailure = undefined, interleave = false } = {}) {
  const C = 1; // one construction per instance
  const byId = new Map(); // id -> WeakRef of a value either side made (an object, a function of the core, a signal)
  const held = new Map(); // id -> a value of the host the core holds (a stand-in, an opaque value), until `rel`
  const idOf = new WeakMap(); // value -> id
  const records = new Map(); // id of a host function or object the core calls or reads -> { kind, name?, key?, target, self? }
  const controllers = new WeakMap(); // a core signal -> its AbortController
  const pending = new Map(); // call -> { resolve, reject } of a member's promise
  const promises = new Map(); // id of a promise of the core (`p`) -> WeakRef of the one promise the shell made for it
  const resolversOf = new WeakMap(); // a promise the shell made -> its { resolve, reject }
  const portPromises = new Map(); // port -> nothing (the core's port promises, answered by `answer`)
  const releasedFunctions = [];
  const finalized = new FinalizationRegistry((id) => { releasedFunctions.push(id); });
  const symbols = new Map(MODULE_SYMBOLS);
  let hostIds = 0;
  let calls = 0;
  let ports = 0;
  let scheduled = false;
  let failed = null;
  let scheduler = null;

  const report = (error) => {
    if (failed) return failed;
    failed = error?.code?.startsWith?.('scheduler_core_') ? error : schedulerCoreError('failed', String(error?.message ?? error), error);
    for (const { reject } of pending.values()) reject(failed);
    pending.clear();
    try { onFailure?.(failed); } catch { /* the report is best effort; the failure stands */ }
    return failed;
  };

  const channel = openSchedulerCoreChannel({ compiled: compiled ?? loadSchedulerCoreModule(), onMessage: (message) => {
    // Version 6: the host values the core dropped, then the objects it changed (written into the live ones).
    if (Array.isArray(message.rel)) for (const id of message.rel) { held.delete(id); records.delete(id); }
    // Option B (version 7, `interleave`): a microtask for each job the core queued since its last message, now.
    if (interleave && Number.isSafeInteger(message.qj) && message.qj > 0) for (let job = 0; job < message.qj; job += 1) queueMicrotask(step);
    if (Array.isArray(message.d)) for (const wire of message.d) if (live(wire.id) !== undefined) decode(wire);
  } });

  const live = (id) => {
    if (held.has(id)) return held.get(id);
    const ref = byId.get(id);
    if (ref === undefined) return undefined;
    const value = ref.deref();
    if (value === undefined) byId.delete(id);
    return value;
  };
  const remember = (value, id) => { byId.set(id, new WeakRef(value)); idOf.set(value, id); return value; };
  const hostId = (value) => { let id = idOf.get(value); if (id === undefined) { hostIds -= 1; id = hostIds; idOf.set(value, id); } return id; };
  /** A host value the core holds by id (a stand-in or an opaque value), until the core reports it dropped. */
  const hold = (value, record) => { const id = hostId(value); held.set(id, value); if (record) records.set(id, record); return id; };

  // ---------------------------------------------------------------- values

  function encode(value, seen = new Set()) {
    if (value === undefined) return { $: 'u' };
    if (value === null || typeof value === 'boolean' || typeof value === 'string') return value;
    if (typeof value === 'number') {
      if (Number.isNaN(value)) return { $: 'n', v: 'NaN' };
      if (value === Infinity) return { $: 'n', v: 'Infinity' };
      if (value === -Infinity) return { $: 'n', v: '-Infinity' };
      if (Object.is(value, -0)) return { $: 'n', v: '-0' };
      return value;
    }
    if (typeof value !== 'object' && typeof value !== 'function') return { $: 'x', what: typeof value };
    if (value === scheduler) return { $: 's' };
    const known = idOf.get(value);
    if (typeof value === 'function') {
      if (known !== undefined && known > 0) return { $: 'f', id: known };
      return standIn(value, { kind: 'port-function', target: value, name: value.name || undefined });
    }
    if (known !== undefined && known > 0 && controllers.has(value)) return { $: 'g', id: known };
    if (isSignal(value)) return hostSignal(value, seen);
    if (holdsFunctions(value) && !(known > 0)) return standIn(value, { kind: 'port-object', target: value });
    const prototype = Object.getPrototypeOf(value);
    if (!(value instanceof Error) && !Array.isArray(value) && prototype !== Object.prototype && prototype !== null) {
      return { $: 'x', id: hold(value), what: prototype?.constructor?.name ?? 'object' };
    }
    const id = known ?? hostId(value);
    remember(value, id);
    if (seen.has(value)) return { $: 'r', id };
    seen.add(value);
    if (value instanceof Error) {
      const own = Reflect.ownKeys(value).filter((key) => typeof key === 'string' && key !== 'message' && key !== 'stack');
      return { $: 'e', id, cls: value.constructor?.name ?? 'Error', name: String(value.name), message: String(value.message), p: own.map((key) => [key, encode(value[key], seen)]) };
    }
    if (Array.isArray(value)) return { $: 'a', id, i: value.map((item) => encode(item, seen)) };
    const members = [];
    const symbolMembers = [];
    for (const key of Reflect.ownKeys(value)) {
      const descriptor = Object.getOwnPropertyDescriptor(value, key);
      if (!('value' in descriptor)) return { $: 'x', id: hold(value), what: 'object with an accessor' };
      if (typeof key === 'string') { members.push([key, encode(descriptor.value, seen)]); continue; }
      const tag = symbolTag(key);
      if (tag === null || !descriptor.enumerable) return { $: 'x', id: hold(value), what: 'object with a symbol key' };
      symbolMembers.push([tag, encode(descriptor.value, seen)]);
    }
    return symbolMembers.length ? { $: 'o', id, p: members, y: symbolMembers } : { $: 'o', id, p: members };
  }

  function standIn(value, record) {
    const id = hold(value, record);
    return { $: 'h', id, k: record.kind, ...(record.name !== undefined ? { name: record.name } : {}), ...(record.key !== undefined ? { key: record.key } : {}) };
  }

  /** A signal of the host: its state now; its abort is delivered to the core as an input when it happens. */
  function hostSignal(signal, seen) {
    let id = idOf.get(signal);
    if (id === undefined) {
      id = hostId(signal);
      if (!signal.aborted) {
        const forward = () => {
          if (failed || !byId.has(id)) return;
          // A failure here is the core's, reported once (onFailure); the abort's dispatch goes on.
          try { deliver({ t: 'abort', c: C, signal: id, reason: encode(signal.reason) }); } catch { /* reported */ }
        };
        signal.addEventListener('abort', forward, { once: true });
      }
      finalized.register(signal, id);
    }
    remember(signal, id);
    return signal.aborted ? { $: 'G', id, aborted: true, reason: encode(signal.reason, seen) } : { $: 'G', id, aborted: false };
  }

  function symbolTag(symbol) {
    const registered = Symbol.keyFor(symbol);
    if (registered !== undefined) return { $: 'y', key: registered };
    const wellKnown = Object.getOwnPropertyNames(Symbol).find((name) => Symbol[name] === symbol);
    if (wellKnown !== undefined) return { $: 'y', wellKnown };
    return typeof symbol.description === 'string' && symbols.get(symbol.description) === symbol ? { $: 'y', description: symbol.description } : null;
  }

  function memberKey(key) {
    if (typeof key === 'string') return key;
    if (key === null || typeof key !== 'object' || key.$ !== 'y') throw schedulerCoreError('protocol', 'a member key that is neither a string nor a symbol');
    if (typeof key.wellKnown === 'string') return Symbol[key.wellKnown];
    if (typeof key.key === 'string') return Symbol.for(key.key);
    if (typeof key.description === 'string') {
      let made = symbols.get(key.description);
      if (!made) { made = Symbol(key.description); symbols.set(key.description, made); }
      return made;
    }
    throw schedulerCoreError('protocol', 'a symbol key the protocol cannot name');
  }

  function decode(wire) {
    if (wire === null || typeof wire !== 'object') return wire;
    if (Array.isArray(wire)) throw schedulerCoreError('protocol', 'a bare array on the wire');
    switch (wire.$) {
      case 'u': return undefined;
      case 'n': return { NaN, Infinity, '-Infinity': -Infinity, '-0': -0 }[wire.v];
      case 's': return scheduler;
      case 'r': case 'x': case 'h': case 'G': {
        const value = live(wire.id);
        if (value === undefined) throw schedulerCoreError('protocol', `a reference to ${wire.id}, which the host no longer holds`);
        return value;
      }
      case 'g': {
        let signal = live(wire.id);
        if (!signal) {
          const controller = new AbortController();
          signal = remember(controller.signal, wire.id);
          controllers.set(signal, controller);
          finalized.register(signal, wire.id);
        }
        return signal;
      }
      case 'f': {
        let stub = live(wire.id);
        if (!stub) {
          const id = wire.id;
          const name = typeof wire.name === 'string' ? wire.name : '';
          stub = { [name](...args) { return invoke(id, args); } }[name];
          remember(stub, id);
          finalized.register(stub, id);
        }
        return stub;
      }
      case 'a': {
        let array = live(wire.id);
        if (!Array.isArray(array)) array = remember([], wire.id); else array.length = 0;
        for (const item of wire.i) array.push(decode(item));
        return array;
      }
      case 'o': {
        let object = live(wire.id);
        if (!object || typeof object !== 'object') object = remember({}, wire.id);
        else for (const key of Reflect.ownKeys(object)) delete object[key];
        for (const [key, item] of wire.p) object[key] = decode(item);
        for (const [key, item] of wire.y ?? []) object[memberKey(key)] = decode(item);
        return object;
      }
      case 'e': {
        let error = live(wire.id);
        if (!error) {
          const Made = wire.cls === 'ManagedOrchestrationError' ? ManagedOrchestrationError : globalThis[wire.cls];
          const made = typeof Made === 'function' && (Made === Error || Made.prototype instanceof Error) ? Made : Error;
          error = remember(made === ManagedOrchestrationError ? new made(undefined, wire.message) : new made(wire.message), wire.id);
        }
        for (const [key, item] of wire.p) error[key] = decode(item);
        return error;
      }
      default: throw schedulerCoreError('protocol', `an unknown value tag ${JSON.stringify(wire.$)}`);
    }
  }

  // ---------------------------------------------------------------- what the core asks

  const defaultPersistence = { async load() { return null; }, async save() {} };
  /** An option member as the JavaScript scheduler takes it (`options.x ?? default`), as the core reads it. */
  function optionMember(key) {
    const value = options[key];
    if (key === 'now') return standIn(value ?? Date.now, { kind: 'option', target: value ?? Date.now });
    if (key === 'scheduleTimeout') return standIn(scheduleTimeout, { kind: 'option', target: scheduleTimeout });
    if (key === 'cancelTimeout') return standIn(cancelTimeout, { kind: 'option', target: cancelTimeout });
    if (key in DEFAULT_PREFIXES) {
      const draw = value ?? defaultDraws[key];
      return standIn(draw, { kind: 'option', target: draw });
    }
    if (key === 'publishEvent' && value == null) return standIn(noEvent, { kind: 'port-function', target: noEvent, name: 'publishEvent' });
    if (key === 'logger' && value == null) return standIn(console, { kind: 'port-object', target: console, name: 'logger' });
    if (key === 'persistence' && value == null) return standIn(defaultPersistence, { kind: 'port-object', target: defaultPersistence, name: 'persistence' });
    // `const publishEvent = options.publishEvent ?? ...` and the like: called with no receiver.
    if (typeof value === 'function') return standIn(value, { kind: 'port-function', target: value, name: key });
    // An executor, persistence or logger: an object whose methods the scheduler calls on it, its own or inherited.
    if (isPortObject(value)) return standIn(value, { kind: 'port-object', target: value, name: key });
    return encode(value);
  }
  const noEvent = () => undefined;
  const defaultDraws = Object.fromEntries(Object.entries(DEFAULT_PREFIXES).map(([key, prefix]) => [key, () => `${prefix}${randomUUID().replaceAll('-', '')}`]));
  // `unrefTimer(scheduleTimeout(...))` (scheduler.js): the handle is unref'd at once, as the JavaScript does right after
  // the call, and crosses as a value the core only passes back.
  const timerOf = options.scheduleTimeout ?? globalThis.setTimeout;
  const clearOf = options.cancelTimeout ?? globalThis.clearTimeout;
  const scheduleTimeout = (callback, delay) => {
    const handle = timerOf(callback, delay);
    if (handle && typeof handle.unref === 'function') handle.unref();
    return handle;
  };
  const cancelTimeout = (handle) => clearOf(handle);

  /** `Object.prototype.hasOwnProperty.call(object, key)` of an object the host handed the core (X3b-2d, `own`). */
  function ownMemberOf(id, wireKey) {
    const record = records.get(id);
    if (!record || (record.kind !== 'options' && record.kind !== 'port-object')) throw schedulerCoreError('protocol', `an own-member check of ${id}, which is no object the host handed the core`);
    return Object.prototype.hasOwnProperty.call(record.kind === 'options' ? options : record.target, memberKey(wireKey));
  }

  function memberOf(id, wireKey) {
    const record = records.get(id);
    if (!record) throw schedulerCoreError('protocol', `a member of ${id}, which is no object the host handed the core`);
    const key = memberKey(wireKey);
    if (record.kind === 'options') return optionMember(key);
    if (record.kind !== 'port-object') throw schedulerCoreError('protocol', `a member read of a ${record.kind}`);
    if (isImplicitKey(key)) return encode(undefined);
    const value = record.target[key];
    if (typeof value === 'function') return standIn(value, { kind: 'port-function', target: value, self: record.target, name: typeof key === 'string' ? key : undefined });
    return encode(value);
  }

  function callHost(id, args) {
    const record = records.get(id);
    if (!record || typeof record.target !== 'function') throw schedulerCoreError('protocol', `a call of ${id}, which is no function the host handed the core`);
    let result;
    try {
      result = Reflect.apply(record.target, record.kind === 'option' ? undefined : record.self, args);
    } catch (error) {
      return { throw: encode(error) };
    }
    if (record.target === scheduleTimeout) {
      if (result !== null && typeof result === 'object') return { return: { $: 'x', id: hold(result), what: 'timer' } };
      return { return: encode(result) };
    }
    // What the scheduler awaits: a promise, or any thenable (`await` adopts it).
    if (result !== null && (typeof result === 'object' || typeof result === 'function') && typeof result.then === 'function') {
      const port = (ports += 1);
      portPromises.set(port, true);
      const answer = (outcome) => (value) => {
        portPromises.delete(port);
        if (failed) return;
        try { deliver({ t: 'answer', c: C, port, outcome, value: encode(value) }); } catch { /* reported once */ }
      };
      Promise.resolve(result).then(answer('resolve'), answer('reject'));
      return { promise: port };
    }
    return { return: encode(result) };
  }

  function ask(kind, fields) {
    if (kind === 'clock' && fields.source === 'performance') return performance.now();
    if (kind === 'draw') return randomUUID();
    if (kind === 'env') return process.env[fields.name];
    throw schedulerCoreError('protocol', `a hidden read ${kind} the shell does not answer`);
  }

  /** A request of the core, run in the async context its delivery carried (version 7, `ctx`). */
  function onRequest(request) {
    if (request.ctx === undefined) return answer(request);
    const run = live(request.ctx);
    if (typeof run !== 'function') throw schedulerCoreError('protocol', `a request in context ${request.ctx}, which the host no longer holds`);
    return run(answer, request);
  }

  function answer(request) {
    switch (request.q) {
      case 'get': return memberOf(request.h, request.key);
      case 'own': return encode(ownMemberOf(request.h, request.key));
      case 'callHost': return callHost(request.h, (request.args ?? []).map(decode));
      case 'ask': return encode(ask(request.kind, request.fields ?? {}));
      case 'settle': {
        const entry = pending.get(request.call);
        if (!entry) throw schedulerCoreError('protocol', `a settlement of call ${request.call}, which has no promise`);
        pending.delete(request.call);
        const value = decode(request.value);
        if (request.outcome === 'reject') entry.reject(value); else entry.resolve(value);
        return null;
      }
      case 'answered': return null;
      case 'unhandled':
        // A rejection inside the core that nothing handled (the JavaScript scheduler's would reach the process's
        // unhandledRejection handlers): reported through the logger.
        options.logger?.error?.('[scheduler-core] a promise rejection inside the scheduler that nothing handled');
        return null;
      case 'abort': {
        const signal = live(request.signal);
        const controller = signal && controllers.get(signal);
        if (controller) controller.abort(decode(request.reason));
        return null;
      }
      case 'refuse': throw schedulerCoreError('refused', String(request.detail));
      default: throw schedulerCoreError('protocol', `a request ${JSON.stringify(request.q)} the shell does not answer`);
    }
  }

  // ---------------------------------------------------------------- inputs

  /**
   * One delivery, in the async context it is made in (version 7, `ctx`: a snapshot the core holds until its last
   * frame holding it is gone, `rel`); schedules the core's jobs when it queued any. Throws the core's failure.
   */
  function deliver(message) {
    if (failed) throw failed;
    message.ctx = { $: 'x', id: hold(AsyncLocalStorage.snapshot()), what: 'context' };
    if (releasedFunctions.length) {
      const ids = releasedFunctions.splice(0).filter((id) => byId.get(id)?.deref() === undefined && promises.get(id)?.deref() === undefined);
      for (const id of ids) { byId.delete(id); promises.delete(id); }
      if (ids.length) exchange({ t: 'release', ids });
    }
    return exchange(message);
  }

  function exchange(message) {
    let answer;
    try { answer = channel.exchange(message, onRequest); } catch (error) { throw report(error); }
    if (answer.pending && !interleave) schedule();
    return answer.r;
  }

  /** Option B: the core's oldest job, alone, in the V8 microtask queued when the core queued it. */
  function step() {
    if (failed) return;
    try { exchange({ t: 'step' }); } catch { /* reported once; every member throws it from now on */ }
  }

  function schedule() {
    if (scheduled) return;
    scheduled = true;
    queueMicrotask(() => {
      scheduled = false;
      if (failed) return;
      try { exchange({ t: 'run' }); } catch { /* reported once; every member throws it from now on */ }
    });
  }

  /**
   * A call's result: its value, what it threw, or a promise the core settles (`settle`). One promise of the core is
   * one promise here (X3b-2d, `p`): a member that returns the same promise twice (`shutdown`) gives its caller the
   * same promise twice, so the caller's reactions on either run in the order it registered them, as in JavaScript.
   */
  function outcome(call, result) {
    if ('throw' in result) throw decode(result.throw);
    if (result.promise === true) {
      // Option B: a promise the core settled before the call returned crosses settled (`settled`, its outcome).
      const value = result.settled === undefined ? undefined : decode(result.value);
      const known = result.p === undefined ? undefined : promises.get(result.p)?.deref();
      if (known !== undefined) {
        // Option A observes the promise again for this call (`settle` of this call): it settles the one promise.
        if (!interleave) pending.set(call, resolversOf.get(known));
        return known;
      }
      let made;
      if (result.settled === 'resolve') made = Promise.resolve(value);
      else if (result.settled === 'reject') made = Promise.reject(value);
      else {
        let resolvers;
        made = new Promise((resolve, reject) => { resolvers = { resolve, reject }; });
        pending.set(call, resolvers);
        resolversOf.set(made, resolvers);
      }
      if (result.p !== undefined) {
        promises.set(result.p, new WeakRef(made));
        finalized.register(made, result.p);
      }
      return made;
    }
    return decode(result.return);
  }

  /**
   * A function of the core the host calls (a control method, a callback, a timer): what it returns or throws. The
   * core's own failure is reported once (onFailure) and not thrown here, where a timer would carry it to the event
   * loop; the scheduler's members throw it from then on.
   */
  function invoke(id, args) {
    if (failed) return undefined;
    const call = (calls += 1);
    try {
      const encoded = args.map((item) => encode(item));
      return outcome(call, deliver({ t: 'invoke', c: C, call, fn: id, args: encoded }));
    } catch (error) {
      if (error === failed) return undefined;
      throw error;
    }
  }

  // ---------------------------------------------------------------- the start

  const hello = exchange({ t: 'hello', protocol: SCHEDULER_CORE_PROTOCOL, version: SCHEDULER_CORE_PROTOCOL_VERSION, engine: 'v8', eager: true, release: true, context: true, ...(interleave ? { interleave: true } : {}) });
  if (hello?.protocol !== SCHEDULER_CORE_PROTOCOL || hello?.version !== SCHEDULER_CORE_PROTOCOL_VERSION) {
    throw report(schedulerCoreError('protocol', `the module speaks ${JSON.stringify(hello)}`));
  }
  const members = {};
  for (const name of SCHEDULER_MEMBERS) {
    members[name] = { [name](...args) {
      if (failed) throw failed;
      const call = (calls += 1);
      const encoded = args.map((item) => encode(item));
      return outcome(call, deliver({ t: 'call', c: C, call, member: name, args: encoded }));
    } }[name];
  }
  scheduler = members;
  const optionsId = hold(options, { kind: 'options', target: options });
  // The construction (call 0): it throws what the JavaScript constructor throws (a missing executor, a bad option).
  const constructed = deliver({ t: 'construct', c: C, args: [{ $: 'h', id: optionsId, k: 'options' }] });
  if ('throw' in constructed) {
    const error = decode(constructed.throw);
    throw error;
  }
  Object.defineProperty(members, Symbol.for('devryan.schedulerCore'), { value: Object.freeze({
    table: () => channel.table(),
    memoryBytes: () => channel.memoryBytes(),
    held: () => held.size,
    failure: () => failed,
  }) });
  return members;
}
