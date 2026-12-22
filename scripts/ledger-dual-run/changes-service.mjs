// The session change runtime as a service, shared by the change-runtime
// mode's recorder (changes-recorder.mjs, in-process) and its JavaScript
// process arm (changes-process.mjs, the line protocol): the runtime of a
// `lib` directory (the frozen reference, `CHANGES_REFERENCE_COMMIT`), opened
// with the options of `changes.open`, each call run in an execution context
// that keeps its summary steps, and the call's clock.
//
// The clock. Every call carries a `clock` (milliseconds since the epoch) and
// `Date.now()` inside that call, its callbacks and every continuation it
// made, reads exactly that value: the time is frozen for the call. Times the
// runtime stores (`createdAt` of operations and summaries, `observedAt`,
// lock `createdAt`) and every digest that hashes them are then the same in
// every run of a recording, so nothing time-derived needs masking. Outside a
// call `Date.now()` is the wall clock. A native service honours the same
// field in its test-hooks build. Timers (Git's timeouts, lock retries) stay
// on the real clock.
import { AsyncLocalStorage } from 'node:async_hooks';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

export const CHANGE_PREFIX = 'changes.';
export const OPEN_METHOD = 'changes.open';
/** The runtime's constructor callbacks, as host observers (`changes.<name>`). */
export const CHANGE_OBSERVERS = Object.freeze(['onDiagnostic', 'onChange', 'previewOwned', 'restoreOwned']);
/** The numeric options `changes.open` carries besides `directory`. */
export const CHANGE_OPTIONS = Object.freeze(['maintenanceEvery', 'maintenanceLooseObjects', 'maxRevisions']);
/** The execution context every call runs in: a summary, so `changes_queue_wait` and `changes_transaction` are recorded. */
export const CALL_CONTEXT = Object.freeze({ deadline: null, cancellable: false, reporting: false, metered: false,
  summary: Object.freeze({ minMs: 0, slowMs: 1e12 }), observeOnly: false });

const calls = new AsyncLocalStorage();
const wallClock = Date.now.bind(Date);
let clockInstalled = false;
/** Installs the per-call clock (idempotent). */
export function installCallClock() {
  if (clockInstalled) return;
  clockInstalled = true;
  Date.now = () => { const store = calls.getStore(); return store ? store.clock : wallClock(); };
}
/** The seam call the current continuation belongs to (`{ id, clock }`), or undefined. */
export const currentCall = () => calls.getStore();

/** Steps as `[phase, count]` pairs: durations are not compared (the clock is frozen inside a call anyway). */
export const stepCounts = (steps) => steps.map(([phase, step]) => [phase, step.count]);

/** Loads the runtime, the execution context and the wire helpers of `libDir`. */
export async function loadChangeLib(libDir) {
  const load = (name) => import(pathToFileURL(path.join(libDir, name)).href);
  const [runtime, admission, wire] = await Promise.all([load('session-changes.js'), load('execution-admission.js'), load('session-mutation-wire.js')]);
  return { runtime, admission, wire };
}

/** The runtime's method names (constructing a runtime touches nothing on disk). */
export const runtimeMethods = (lib) => Object.entries(lib.runtime.createSessionChangeRuntime({ directory: path.sep }))
  .filter(([, value]) => typeof value === 'function').map(([name]) => name).sort();

/**
 * A change service over `lib`. `open(options, observe)` builds the runtime;
 * `observe(observer, args)` answers a constructor callback the options name
 * (`options.observers[name] === true`). `invoke(method, args, { id, clock })`
 * resolves `{ failed, result | failure, steps }`. `create(settings)` builds
 * the runtime instead of `lib`'s `createSessionChangeRuntime` (the product
 * transport's arm, changes-process.mjs `--native=`).
 */
export function createChangeService(lib, { create } = {}) {
  installCallClock();
  const methods = runtimeMethods(lib);
  let runtime = null;
  return {
    methods,
    get opened() { return runtime !== null; },
    open(options, observe) {
      if (typeof options?.directory !== 'string') throw Object.assign(new Error('invalid_change_directory'), { code: 'invalid_change_directory', status: 400 });
      const settings = { directory: options.directory };
      for (const name of CHANGE_OPTIONS) if (options[name] !== undefined) settings[name] = options[name];
      for (const name of CHANGE_OBSERVERS) if (options.observers?.[name] === true) settings[name] = (...args) => observe(name, args);
      runtime = (create ?? lib.runtime.createSessionChangeRuntime)(settings);
    },
    async invoke(method, args, { id, clock }) {
      return calls.run({ id, clock }, async () => {
        if (!runtime) return { failed: true, failure: Object.assign(new Error('session_changes_unavailable'), { code: 'session_changes_unavailable', status: 503 }), steps: [] };
        if (!methods.includes(method)) return { failed: true, failure: Object.assign(new Error('mutation_method_unknown'), { code: 'mutation_method_unknown' }), steps: [] };
        const outcome = await lib.admission.runInRemoteExecutionContext(CALL_CONTEXT, () => runtime[method](...args));
        return { ...outcome, steps: stepCounts(outcome.steps) };
      });
    },
  };
}

/** An error as it is compared: the wire's fields without the stack. */
export function comparableError(lib, error) {
  const encoded = lib.wire.encodeWireError(error);
  const strip = (value) => {
    const { stack, __devryanError: marker, ...rest } = value;
    void stack; void marker;
    if (rest.cause) rest.cause = strip(rest.cause);
    if (Array.isArray(rest.errors)) rest.errors = rest.errors.map(strip);
    return rest;
  };
  return strip(encoded);
}
