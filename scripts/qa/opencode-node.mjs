// OpenCode 2.6's packages use explicit resource management (`await using` in
// @opencode/util's flock.js, which @opencode/util/global loads), and Node 22's V8
// cannot parse it. A QA entry point that loads OpenCode code under plain Node (a
// release runner's setup-node 22) re-runs itself under Electron's Node, the app's
// own runtime, and never under another system Node.
import { spawnSync } from 'node:child_process';
import { createRequire } from 'node:module';

/** Whether this process's JavaScript engine parses `await using` declarations. */
export function parsesExplicitResourceManagement() {
  try { new Function('return async () => { await using resource = null; };'); return true; } catch { return false; }
}

/**
 * The installed `electron` package's binary, run as Node (`ELECTRON_RUN_AS_NODE=1`) with asar
 * support off (`ELECTRON_NO_ASAR=1`): otherwise Electron's `fs` reads every `.asar` file as a
 * directory, and checks that measure or read a packaged app's archive break.
 */
export function electronNodeCommand({ load = createRequire(import.meta.url) } = {}) {
  let binary;
  try { binary = load('electron'); } catch (error) {
    throw new Error(`OpenCode 2.6 needs explicit resource management, which Node ${process.versions.node} cannot parse, and Electron's Node is unavailable (${error instanceof Error ? error.message : String(error)}). Run \`bun install\` so the electron package has its binary.`);
  }
  if (typeof binary !== 'string' || !binary) throw new Error('The electron package did not name its binary');
  return { command: binary, env: { ELECTRON_RUN_AS_NODE: '1', ELECTRON_NO_ASAR: '1' } };
}

/**
 * Returns null when this process can load OpenCode 2.6. Otherwise runs `script`
 * with `args` under Electron's Node, inheriting stdio, and returns its exit code.
 */
export function runUnderOpenCodeNode(script, args, { parses = parsesExplicitResourceManagement(), command = electronNodeCommand, spawn = spawnSync } = {}) {
  if (parses) return null;
  const runtime = command();
  const result = spawn(runtime.command, [script, ...args], { stdio: 'inherit', env: { ...process.env, ...runtime.env } });
  if (result.error) throw result.error;
  return typeof result.status === 'number' ? result.status : 1;
}
