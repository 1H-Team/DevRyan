// The scheduler harness on Electron's Node (decision OD3): the scripted
// scenarios recorded and replayed on V8 as the product runs the scheduler, as
// well as on Bun. `runNodeTests` is `runBunTests` (client-conformance/
// record.mjs) for one file under Electron run as Node: node:test, its junit
// reporter, the same isolation guard and preload, and `--allow-natives-syntax`
// for the driver's synchronous microtask drain (runtime.mjs). Only the
// scenario corpus runs here; the bun:test files stay Bun's.
import { readFileSync, mkdirSync } from 'node:fs';
import { createRequire } from 'node:module';
import { constants as osConstants } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnTracked } from '../client-conformance/children.mjs';
import { parseJunit } from '../client-conformance/junit.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPOSITORY_ROOT = path.resolve(HERE, '../..');
const ISOLATION_GUARD = path.join(REPOSITORY_ROOT, 'scripts/test-isolation-guard.mjs');
const ISOLATION_PRELOAD = path.join(REPOSITORY_ROOT, 'scripts/test-isolation-preload.mjs');

/** The engines a recording can be made on: `javascriptcore` (Bun) and `v8` (Electron's Node). */
export const ENGINES = Object.freeze(['javascriptcore', 'v8']);

/** The Electron binary of the repository's own dependency (its package exports the path). */
export function electronBinary() {
  return createRequire(path.join(REPOSITORY_ROOT, 'package.json'))('electron');
}

/** The command line that runs `script` with `args` on Electron's Node, with natives syntax on. */
export const electronNodeCommand = (script, args = []) => ({ command: electronBinary(), args: ['--allow-natives-syntax', script, ...args], env: { ELECTRON_RUN_AS_NODE: '1' } });

export function runNodeTests({ files, cwd, preload = [], env = {}, junitFile, root = REPOSITORY_ROOT }) {
  if (files.length !== 1) throw new Error(`runNodeTests runs one file at a time, not ${files.length}`);
  mkdirSync(path.dirname(junitFile), { recursive: true });
  const [file] = files;
  const args = [ISOLATION_GUARD, electronBinary(), '--allow-natives-syntax', '--import', ISOLATION_PRELOAD];
  for (const item of preload) args.push('--import', item);
  args.push('--test-reporter=junit', `--test-reporter-destination=${junitFile}`, file.startsWith('/') || file.startsWith('.') ? file : `./${file}`);
  return new Promise((resolve, reject) => {
    // A node:test parent (a self-test that records the quiet toy) sets NODE_TEST_CONTEXT, which would make this
    // child report to it instead of writing its junit file.
    const { GITHUB_ACTIONS: _hosted, NODE_TEST_CONTEXT: _parentRunner, ...inherited } = process.env;
    const child = spawnTracked(process.execPath, args, { cwd, env: { ...inherited, TZ: 'UTC', LANG: 'C', LC_ALL: 'C', DEVRYAN_CONFORMANCE_BASE: root, ELECTRON_RUN_AS_NODE: '1', ...env }, stdio: ['ignore', 'pipe', 'pipe'] });
    let output = '';
    child.stdout.on('data', (chunk) => { output += chunk; });
    child.stderr.on('data', (chunk) => { output += chunk; });
    child.on('error', reject);
    child.on('close', (status, signal) => {
      let junit = [];
      let junitError = null;
      try { junit = parseJunit(readFileSync(junitFile, 'utf8'), { cwd, root }); } catch (error) { junitError = error.message; output += `\n[scheduler-conformance] no junit report: ${error.message}`; }
      resolve({ status: status ?? (signal ? 128 + (osConstants.signals[signal] ?? 0) : 1), output, junit, junitError });
    });
  });
}
