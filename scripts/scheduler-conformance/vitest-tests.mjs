// Server-level recording of the scheduler (design file 30 §3.1 point 3 and
// §4.1 R4, package O0g): the server's own orchestration tests, which run
// under Vitest, recorded where the server builds its scheduler
// (`packages/web/server/lib/orchestration/runtime.js`, the
// `options.scheduler ?? createManagedTaskScheduler(...)` construction, and
// `native-bundle-task-recovery.js`'s settling scheduler): the recorder's
// facade of the scheduler module wraps the factory those sites call, so the
// server's own option set (its executor, persistence, `resolveExecutionBackend`,
// auto-resume hooks, `verifyTaskPrerequisites`, ...) is what crosses.
//
// `runVitestTests` is `runBunTests` (client-conformance/record.mjs) for these
// files: Vitest on Electron's Node (the product's engine, V8; containers
// recorded here replay there, decision OD3), packages/web's own Vitest
// configuration through `vitest-recorder.config.mjs`, inside the shared test
// isolation guard, with `TZ=UTC` and the C locale, and one file per Vitest
// process (the recorder writes one test file's recording per process), at
// most `parallel` at a time. Resolves `{ status, output, junit, junitError }`
// with the files' junit reports merged in file order.
import { existsSync, mkdirSync, readFileSync, rmSync } from 'node:fs';
import { constants as osConstants } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnTracked } from '../client-conformance/children.mjs';
import { parseJunit } from '../client-conformance/junit.mjs';
import { electronBinary } from './node-tests.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPOSITORY_ROOT = path.resolve(HERE, '../..');
const ISOLATION_GUARD = path.join(REPOSITORY_ROOT, 'scripts/test-isolation-guard.mjs');
export const WEB_DIR = path.join(REPOSITORY_ROOT, 'packages/web');
export const VITEST_CONFIG = path.join(HERE, 'vitest-recorder.config.mjs');
const VITEST_ENTRY = path.join(WEB_DIR, 'node_modules/vitest/vitest.mjs');

/**
 * The server's test files that build a scheduler (design §4.1 R4), relative
 * to packages/web: every Vitest file of the server that names the factory or
 * one of the server's two construction sites' entry points. The Bun-native
 * suites of the package (its `test:native` targets) are not Vitest files and
 * are left out.
 */
export const SERVER_TEST_FILES = Object.freeze([
  'server/lib/orchestration/runtime.test.js',
  'server/lib/orchestration/atomic-ledger.test.js',
  'server/lib/orchestration/native-job-transport.test.js',
  'server/lib/orchestration/operator-abort.integration.test.js',
  'server/lib/orchestration/required-check-observer.test.js',
  'server/lib/orchestration/required-check-runner.test.js',
  'server/lib/orchestration/result-contract-v2.test.js',
  'server/lib/orchestration/transport-recovery.integration.test.js',
  'server/lib/opencode/runtime-host/managed-task-attached.test.js',
  'server/lib/opencode/runtime-host/native-bundle-task-recovery.test.js',
  'server/lib/opencode/runtime-host/native-cursor-cancellation.test.js',
  'server/lib/opencode/runtime-host/native-session-removal.test.js',
  'server/default-config/plugins/devryan-managed-orchestration.test.mjs',
]);

/** One file under Vitest: recorded when `preload` names the recorder (the setup file loads it), plain otherwise. */
function runOne({ file, cwd, root, recorded, env, junitFile, tmpDir }) {
  if (!existsSync(VITEST_ENTRY)) throw new Error(`no Vitest at ${VITEST_ENTRY}: install packages/web's dependencies`);
  const args = [ISOLATION_GUARD, electronBinary(), VITEST_ENTRY, 'run', '--config', VITEST_CONFIG, file];
  return new Promise((resolve, reject) => {
    const { GITHUB_ACTIONS: _hosted, ...inherited } = process.env;
    const child = spawnTracked(process.execPath, args, {
      cwd,
      env: {
        ...inherited, TZ: 'UTC', LANG: 'C', LC_ALL: 'C', ELECTRON_RUN_AS_NODE: '1', VITE_CONFIG_NATIVE_IGNORE_WARNING: 'true', TMPDIR: tmpDir,
        DEVRYAN_CONFORMANCE_BASE: root, DEVRYAN_SCHEDULER_CONFORMANCE_JUNIT: junitFile,
        ...(recorded ? {} : { DEVRYAN_SCHEDULER_CONFORMANCE_PLAIN: '1' }), ...env,
      },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let output = '';
    child.stdout.on('data', (chunk) => { output += chunk; });
    child.stderr.on('data', (chunk) => { output += chunk; });
    child.on('error', reject);
    child.on('close', (status, signal) => {
      let junit = [];
      let junitError = null;
      try { junit = parseJunit(readFileSync(junitFile, 'utf8'), { cwd, root }); } catch (error) { junitError = `${file}: ${error.message}`; output += `\n[scheduler-conformance] no junit report for ${file}: ${error.message}`; }
      resolve({ status: status ?? (signal ? 128 + (osConstants.signals[signal] ?? 0) : 1), output, junit, junitError });
    });
  });
}

/**
 * Runs `files` (relative to `cwd`, packages/web by default) under Vitest, one
 * process per file, at most `parallel` at once. `preload` holding anything
 * means recorded (the recorder is the only preload the scheduler harness
 * passes); `junitFile` names the merged report's stem (each file's report is
 * written beside it).
 */
export async function runVitestTests({ files, cwd = WEB_DIR, preload = [], env = {}, junitFile, parallel, root = REPOSITORY_ROOT }) {
  mkdirSync(path.dirname(junitFile), { recursive: true });
  const recorded = preload.length > 0;
  // Every run (plain and each recording) gets the same TMPDIR, emptied first: the recorder names the directories the
  // tests make there from the file and their order (recorder.mjs, mkdtemp), so a path that reaches the scheduler is
  // the same in every recording.
  const tmpDir = path.join(path.dirname(junitFile), 'tmp');
  rmSync(tmpDir, { recursive: true, force: true });
  mkdirSync(tmpDir);
  const results = new Array(files.length);
  let next = 0;
  const worker = async () => {
    for (;;) {
      const index = next++;
      if (index >= files.length) return;
      results[index] = await runOne({ file: files[index], cwd, root, recorded, env, junitFile: `${junitFile}.${index}.xml`, tmpDir });
    }
  };
  await Promise.all(Array.from({ length: Math.max(1, Math.min(parallel ?? 4, files.length)) }, worker));
  const errors = results.map((result) => result.junitError).filter(Boolean);
  return {
    status: results.reduce((worst, result) => (worst !== 0 ? worst : result.status), 0),
    output: results.map((result) => result.output).join('\n'),
    junit: results.flatMap((result) => result.junit),
    junitError: errors.length ? errors.join('; ') : null,
  };
}
