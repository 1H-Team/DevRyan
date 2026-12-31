// The login shell's environment for a server an app started from Finder: such
// a process has a minimal PATH and none of the user's variables. The entry
// (server/index.js) asks the shell once, before anything reads the data root,
// and the application uses the same answer (env-runtime.js). The shell runs
// the user's profile, which may print, hang or fail: whatever it does, the
// start goes on within the time limit.
import { spawn } from 'node:child_process';
import os from 'node:os';
import path from 'node:path';
import { adoptLegacyEnvironment } from '@devryan/shared-runtime/lib/legacy-environment.js';
import { isPackagedDesktopEnv, isUnsupportedLoginShellValue } from './login-shell-env-filter.js';
import { mergePathValues } from './path-utils.js';

const LIMIT_MS = 5_000;
/** For what a shell that has exited wrote last. */
const LAST_OUTPUT_MS = 500;
const OUTPUT_LIMIT = 10 * 1024 * 1024;
/** The shell's own bookkeeping, not the user's environment. */
const SHELL_OWN = new Set(['PWD', 'OLDPWD', 'SHLVL', '_']);
// What the profile prints comes before the first mark; NUL is in no variable.
const MARK = '\0devryan-env\0';
const COMMAND = "printf '\\0devryan-env\\0'; /usr/bin/env -0; printf '\\0devryan-env\\0'";

/**
 * Puts what `values` adds into `env`: names that are unset or empty there, and
 * the shell's PATH first. Returns the names it refused (login-shell-env-filter.js).
 */
export function mergeLoginShellEnv(env, values) {
  const packaged = isPackagedDesktopEnv(env);
  const dropped = [];
  for (const [name, value] of Object.entries(values)) {
    if (SHELL_OWN.has(name) || env[name]) continue;
    if (isUnsupportedLoginShellValue(name, value, { packaged })) dropped.push(name);
    else env[name] = value;
  }
  adoptLegacyEnvironment(env);
  if (values.PATH) env.PATH = mergePathValues(values.PATH, env.PATH || '', path.delimiter);
  return dropped.sort();
}

const parse = (text) => Object.fromEntries(text.split('\0').filter((entry) => entry.indexOf('=') > 0)
  .map((entry) => [entry.slice(0, entry.indexOf('=')), entry.slice(entry.indexOf('=') + 1)]));

/** One shell's answer, `null` when it gave none, or `'timed_out'`. */
const ask = (shell, env, limitMs) => new Promise((resolve) => {
  let child;
  try {
    // Its own group, so that a profile that hangs ends with all it started. Descriptors 3 and 4 are
    // the edge's secrets and ready pipe (edge/child.js), not close-on-exec yet: the shell gets neither.
    child = spawn(shell, ['-lic', COMMAND], { env, detached: true, stdio: ['ignore', 'pipe', 'ignore', 'ignore', 'ignore'] });
  } catch { resolve(null); return; }
  const chunks = [];
  let size = 0;
  let settled = false;
  const end = () => { try { process.kill(-child.pid, 'SIGKILL'); } catch { /* it has ended */ } };
  // It stays after an answer: the shell itself may still hang in a logout script.
  const timer = setTimeout(() => { end(); settle('timed_out'); }, limitMs);
  const settle = (answer) => {
    if (settled) return;
    settled = true;
    child.stdout?.destroy();
    child.unref();
    timer.unref();
    resolve(answer);
  };
  child.on('error', () => { clearTimeout(timer); settle(null); });
  // Its output may stay open in what it left running, so its end is not waited for.
  child.on('exit', () => { clearTimeout(timer); if (!settled) setTimeout(() => settle(null), LAST_OUTPUT_MS); });
  child.stdout?.on('data', (chunk) => {
    chunks.push(chunk);
    size += chunk.length;
    if (size > OUTPUT_LIMIT) { end(); settle(null); return; }
    const parts = Buffer.concat(chunks).toString('utf8').split(MARK);
    // Not its end: what the profile left running may hold the pipe open.
    if (parts.length >= 3) settle(parse(parts.at(-2)));
  });
  child.stdout?.on('end', () => settle(null));
});

/** The first of `shells` that answers, all of them within `limitMs`: `{ outcome: 'read' | 'timed_out' | 'failed', values }`. */
export async function readLoginShellEnv({ env = process.env, shells, limitMs = LIMIT_MS } = {}) {
  if (process.platform === 'win32') return { outcome: 'failed', values: null };
  const asked = Object.fromEntries(Object.entries(env).filter(([name]) => !name.startsWith('DEVRYAN_EDGE_')));
  const deadline = performance.now() + limitMs;
  const userShell = () => { try { return os.userInfo().shell; } catch { return null; } };
  for (const shell of new Set((shells ?? [env.SHELL || userShell(), '/bin/zsh', '/bin/bash', '/bin/sh']).filter(Boolean))) {
    const left = deadline - performance.now();
    const answer = left > 0 ? await ask(shell, asked, left) : 'timed_out';
    if (answer === 'timed_out') return { outcome: 'timed_out', values: null };
    if (answer && Object.keys(answer).length > 0) return { outcome: 'read', values: answer };
  }
  return { outcome: 'failed', values: null };
}

let startup;
/** What `settleLoginShellEnv` got: the variables, null when no shell answered, undefined when none was asked. */
export const startupLoginShellEnv = () => startup;

/**
 * Asks the login shell and settles `env` with its answer, without what the
 * filter refuses. Logs names and outcomes, never values. Without an answer
 * `env` stays as the app set it, and the shell is not asked again: the data
 * root must not change once the start has read it.
 */
export async function settleLoginShellEnv({ env = process.env, limitMs, log = console } = {}) {
  const began = performance.now();
  const { outcome, values } = await readLoginShellEnv({ env, limitMs });
  if (!values) {
    log.warn?.(`[shell-env] the login shell gave no environment (${outcome}); starting without it`);
    startup = null;
    return startup;
  }
  const packaged = isPackagedDesktopEnv(env);
  const dropped = mergeLoginShellEnv(env, values);
  startup = Object.fromEntries(Object.entries(values)
    .filter(([name, value]) => !SHELL_OWN.has(name) && !isUnsupportedLoginShellValue(name, value, { packaged })));
  if (dropped.length) log.info?.(`[shell-env] server ignored login-shell variables the runtime does not support: ${dropped.join(', ')}`);
  log.info?.(`[shell-env] login shell read in ${Math.round(performance.now() - began)} ms`);
  return startup;
}
