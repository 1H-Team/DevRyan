// Server-level recording of the scheduler (design file 30 §3.1 point 3 and
// §4.1 R4, package O0g): the Vitest setup file that loads the recorder into a
// server test file's worker. `vitest-recorder.config.mjs` adds it after the
// package's own setup files. It hands the recorder Vitest's API and the test
// file (runtime.mjs reads both), then imports the recorder natively (the
// config externalizes it and the scheduler's package, so the recorder's
// module load hook serves the scheduler module's facade exactly as on Node,
// and a stack frame of scheduler code names its real file and line).
//
// One test file per process: the recorder is a module, loaded once per
// process, that writes one test file's recording. A second test file in the
// same process is refused loudly, never recorded into the first's.
import * as vitest from 'vitest';

const HANDOFF = Symbol.for('devryan.scheduler-conformance.vitest');
const file = vitest.expect.getState().testPath;
if (typeof file !== 'string' || !file) throw new Error('scheduler-conformance: Vitest named no test file for the recorder');
const prior = globalThis[HANDOFF];
if (prior && prior.file !== file) throw new Error(`scheduler-conformance: two test files in one Vitest process (${prior.file}, then ${file}); run one file per process`);
if (!prior) {
  const version = (await import('vitest/package.json', { with: { type: 'json' } })).default.version;
  globalThis[HANDOFF] = { api: vitest, file, version };
  await import(new URL('./recorder.mjs', import.meta.url).href);
}
