// The JavaScript runtime the scheduler harness runs on (decision OD3): Bun
// (JavaScriptCore), where the test files are recorded and replayed, or
// Electron's Node (V8, run as Node), where the scripted scenarios are
// recorded and replayed as well. Everything the recorder, the driver and the
// replayer take from the runtime comes from here:
// - `drainMicrotasks`: runs the microtask queue to the end, synchronously
//   (Bun: bun:jsc; V8: `%PerformMicrotaskCheckpoint`, which needs
//   `--allow-natives-syntax` and does nothing while a microtask runs, so the
//   driver calls it only from its own macrotasks);
// - `peekStatus`: a promise's state without running a job (Bun.peek.status;
//   V8: `util.inspect` of the promise alone, proxies shown, no getters, no
//   custom inspection);
// - `testApi`: bun:test or node:test, or Vitest's API under the server-level
//   recording (package O0g: `vitest-recorder.setup.mjs` hands it over, with
//   the test file, before it loads the recorder);
// - `mainFile`: the test file the process runs;
// - `runtimeHeader`: what a recording's header says about its runtime (`bun`,
//   or `node` with `electron`, and `vitest` under Vitest).
import { inspect } from 'node:util';

export const IS_BUN = typeof Bun !== 'undefined';

/** Under Vitest (package O0g): `{ api, file, version }`, set by `vitest-recorder.setup.mjs` before the recorder loads. */
export const VITEST_HANDOFF = Symbol.for('devryan.scheduler-conformance.vitest');
const vitest = globalThis[VITEST_HANDOFF] ?? null;
export const IS_VITEST = vitest !== null;

/** The V8 checkpoint, or null when natives syntax is off (the run then refuses at its start). */
function v8Drain() {
  try { return new Function('%PerformMicrotaskCheckpoint()'); } catch { return null; }
}

export const drainMicrotasks = IS_BUN ? (await import('bun:jsc')).drainMicrotasks : v8Drain();

/** Why `drainMicrotasks` is missing, for the refusal. */
export const drainMissing = IS_BUN ? 'bun:jsc has no drainMicrotasks' : 'V8 needs --allow-natives-syntax for %PerformMicrotaskCheckpoint';

const INSPECT = Object.freeze({ depth: 0, customInspect: false, showProxy: true, getters: false, showHidden: false });
const v8Status = (promise) => {
  // `Promise { <pending>, … }`: the state comes first, before any symbol an async hook adds.
  const text = inspect(promise, INSPECT);
  if (/^Promise \{\s*<pending>/.test(text)) return 'pending';
  if (/^Promise \{\s*<rejected>/.test(text)) return 'rejected';
  return 'fulfilled';
};

export const peekStatus = IS_BUN ? Bun.peek.status : v8Status;

export const testApi = IS_VITEST ? vitest.api : IS_BUN ? await import('bun:test') : await import('node:test');

export const mainFile = () => (IS_VITEST ? vitest.file : IS_BUN ? Bun.main : process.argv[1]);

/** The runtime fields of a recording's header: `bun` on Bun; `node` (and `electron` under Electron, `vitest` under Vitest) on Node. */
export const runtimeHeader = () => (IS_BUN
  ? { bun: Bun.version }
  : { node: process.versions.node, ...(process.versions.electron ? { electron: process.versions.electron } : {}), ...(IS_VITEST ? { vitest: vitest.version } : {}) });
