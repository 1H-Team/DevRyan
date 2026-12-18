// Server-level recording of the scheduler (package O0g): packages/web's own
// Vitest configuration with two additions, nothing else changed:
// - the recorder's setup file (`vitest-recorder.setup.mjs`) after the
//   package's own setup files;
// - the scheduler's package and this harness loaded by Node itself, not
//   through Vite's module runner, so the recorder's module load hook
//   (recorder-hooks.mjs) serves the scheduler module's facade and a frame of
//   scheduler code names its real file and line, as in the product, where
//   Node loads the scheduler.
// record.mjs runs the plain (unrecorded) pass with this same file and
// DEVRYAN_SCHEDULER_CONFORMANCE_PLAIN=1, which leaves the setup file out, so
// the externalized loading is what both runs share and pass-set parity
// compares the recorder alone.
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import base from '../../packages/web/vitest.config.ts';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const escape = (text) => text.replace(/[.*+?^${}()|[\]\\/]/g, '\\$&');
const ROOT = path.resolve(HERE, '../..');
const external = [
  new RegExp(`^${escape(path.join(ROOT, 'packages/orchestration-runtime'))}/`),
  new RegExp(`^${escape(HERE)}/`),
  new RegExp(`^${escape(path.join(ROOT, 'scripts/client-conformance'))}/`),
];
const plain = process.env.DEVRYAN_SCHEDULER_CONFORMANCE_PLAIN === '1';
// The junit report record.mjs reads the pass set from (each test case naming its file).
const junit = process.env.DEVRYAN_SCHEDULER_CONFORMANCE_JUNIT || '';

export default {
  ...base,
  root: path.join(ROOT, 'packages/web'),
  test: {
    ...base.test,
    setupFiles: [...base.test.setupFiles.map((file) => path.resolve(ROOT, 'packages/web', file)), ...(plain ? [] : [path.join(HERE, 'vitest-recorder.setup.mjs')])],
    globalSetup: base.test.globalSetup.map((file) => path.resolve(ROOT, 'packages/web', file)),
    ...(junit ? { reporters: [['junit', { addFileAttribute: true }]], outputFile: { junit } } : {}),
    server: { ...base.test.server, deps: { ...base.test.server?.deps, external: [...(base.test.server?.deps?.external ?? []), ...external] } },
  },
};
