// The JavaScript reference runtime of the native ledger's differential
// tests: the Node inside Electron, which runs the ledger in the product,
// started as plain Node (ELECTRON_RUN_AS_NODE=1). The binary is the one the
// installed `electron` package names for this platform; only where that
// binary is absent does the reference fall back to the Node running this
// script, and the description printed with the run says which one it is.
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { createRequire } from 'node:module';
import process from 'node:process';
import { pathToFileURL } from 'node:url';

const require = createRequire(import.meta.url);

/** The Electron binary of the installed `electron` package, or null with the reason it is unusable. */
export function electronBinary({ load = (name) => require(name), exists = existsSync } = {}) {
  let binary;
  try {
    // The package's entry point is the platform's binary path (dist/ plus its path.txt).
    binary = load('electron');
  } catch (error) {
    return { binary: null, reason: `the electron package names no binary (${error instanceof Error ? error.message : String(error)})` };
  }
  if (typeof binary !== 'string' || !exists(binary)) return { binary: null, reason: `Electron's binary is absent (${String(binary)})` };
  return { binary, reason: null };
}

/**
 * Makes Electron's binary present before tests run in parallel. The `electron`
 * package downloads its binary on its first `require` (it has no install
 * script, so `bun install` leaves it absent), and two processes that require it
 * at once both download and extract over the same dist/: on Linux the later
 * extraction holds the binary open for writing while the other process's arms
 * start it, which fails their spawn with ETXTBSY (census-bites, CI
 * 2026-12-10). One `require` here, before any unit starts, settles it. Returns
 * electronBinary's answer; a binary still absent is logged, not thrown, so the
 * units that need it fail with their own reason and the others run.
 */
export function ensureElectronBinary({ resolve = electronBinary, log = (line) => process.stderr.write(`${line}\n`) } = {}) {
  const result = resolve();
  if (!result.binary) log(`[electron] the reference runtime's binary is unavailable before the tests start: ${result.reason}`);
  return result;
}

let cached;

/**
 * `{ command, env, electron, versions, description }`: how to start the
 * reference, the environment it needs (merge it over the child's), and what
 * it is. Resolved once per process.
 */
export function referenceRuntime() {
  if (cached) return cached;
  const { binary, reason } = electronBinary();
  if (binary) {
    const env = { ELECTRON_RUN_AS_NODE: '1' };
    const probe = spawnSync(binary, ['-e', 'process.stdout.write(JSON.stringify(process.versions))'], { encoding: 'utf8', env: { ...process.env, ...env } });
    if (probe.status === 0) {
      const versions = JSON.parse(probe.stdout);
      cached = Object.freeze({ command: binary, env: Object.freeze(env), electron: true, versions,
        description: `Electron ${versions.electron}'s Node v${versions.node} (libuv ${versions.uv}), ${binary}` });
      return cached;
    }
    return fallback(`Electron's binary did not start as Node (exit ${probe.status ?? probe.signal}): ${probe.stderr.trim()}`);
  }
  return fallback(reason);
}

let strict;

/**
 * The server JavaScript's reference runtime, with no fallback: Electron's
 * Node, the runtime the product's server runs in (`{ command, env, versions,
 * description }` as above, `electron: true`). Every route group's reference
 * (its vector generators and their recomputations, the backend harness's
 * group host and JavaScript candidate) runs here. Throws, naming what is
 * missing, when the installed `electron` package has no binary or it does not
 * start as Node: a reference computed under another Node would judge the
 * port against a runtime the product does not run (docs/TESTING.md, "The
 * reference runtime of server JavaScript").
 */
export function electronNodeRuntime({ binaryOf = null, probe = probeVersions } = {}) {
  // Resolved once per process; an injected lookup (the tests') is never cached.
  if (!binaryOf) return (strict ??= electronNodeRuntime({ binaryOf: electronBinary }));
  const { binary, reason } = binaryOf();
  if (!binary) throw new Error(`Electron's Node is required as the reference runtime and is missing: ${reason}. Install it with \`bun install\` (the electron package downloads its binary); the system Node is never used instead.`);
  const env = Object.freeze({ ELECTRON_RUN_AS_NODE: '1' });
  const result = probe(binary, env);
  if (!result.versions?.electron) throw new Error(`Electron's Node is required as the reference runtime and ${binary} did not start as it (${result.problem ?? 'no process.versions.electron'}); the system Node is never used instead.`);
  const { versions } = result;
  return Object.freeze({ command: binary, env, electron: true, versions,
    description: `Electron ${versions.electron}'s Node v${versions.node} (libuv ${versions.uv}), ${binary}` });
}

function probeVersions(binary, env) {
  const probe = spawnSync(binary, ['-e', 'process.stdout.write(JSON.stringify(process.versions))'], { encoding: 'utf8', env: { ...process.env, ...env } });
  if (probe.status !== 0) return { versions: null, problem: `exit ${probe.status ?? probe.signal}: ${String(probe.stderr ?? probe.error ?? '').trim()}` };
  try { return { versions: JSON.parse(probe.stdout) }; } catch { return { versions: null, problem: `unreadable versions ${JSON.stringify(probe.stdout.slice(0, 200))}` }; }
}

/** Whether this process is Electron's Node (a script that must run there checks this before computing a reference). */
export const runningInElectronNode = () => Boolean(process.versions.electron) && process.env.ELECTRON_RUN_AS_NODE === '1';

/**
 * Runs `script` with `args` under Electron's Node (electronNodeRuntime), with
 * `env` over this process's environment: `{ status, signal, stdout, stderr }`.
 * `stdio: 'inherit'` passes the child's output through instead of capturing it.
 */
export function runInElectronNode(script, args = [], { env = {}, stdio = 'pipe', cwd = process.cwd(), maxBuffer = 512 * 1024 * 1024 } = {}) {
  const runtime = electronNodeRuntime();
  const result = spawnSync(runtime.command, [script, ...args], { cwd, stdio, maxBuffer, encoding: 'utf8', env: { ...process.env, ...env, ...runtime.env } });
  if (result.error) throw result.error;
  return { status: result.status, signal: result.signal, stdout: result.stdout ?? '', stderr: result.stderr ?? '' };
}

/**
 * For a script that computes a reference when run directly (a vector
 * generator): null when this process is Electron's Node, so the script goes
 * on; otherwise the script is run again there with the same arguments and
 * its output passed through, and the exit code to end with is returned.
 */
export function electronNodeRelaunch(script, argv = process.argv.slice(2)) {
  if (runningInElectronNode()) return null;
  const { status, signal } = runInElectronNode(script, argv, { stdio: 'inherit' });
  return status ?? (signal ? 1 : 0);
}

/** The line electronNodeCall's child ends its output with. */
export const CALL_LINE = 'devryan-reference-call ';

/**
 * `await module[name](...args)` computed under Electron's Node in a child
 * process: for a test that recomputes tracked vectors, whose answers must be
 * the product runtime's, not those of the Node running the test (CI's Node
 * floats; Node 26.15's base64 decoder answered differently, 2026-12-17). The
 * arguments and the answer are JSON values. Throws, naming the runtime, when
 * the child fails or prints no answer; never falls back to this Node.
 */
export function electronNodeCall(moduleFile, name, args = [], { cwd = process.cwd() } = {}) {
  const runtime = electronNodeRuntime();
  const source = `const module = await import(${JSON.stringify(pathToFileURL(moduleFile).href)});
const value = await module[${JSON.stringify(name)}](...${JSON.stringify(args)});
process.stdout.write(\`\\n${CALL_LINE}\${JSON.stringify(value)}\\n\`);`;
  const result = spawnSync(runtime.command, ['--input-type=module', '-e', source], { cwd, maxBuffer: 512 * 1024 * 1024, encoding: 'utf8', env: { ...process.env, ...runtime.env } });
  if (result.error) throw result.error;
  const line = (result.stdout ?? '').split('\n').findLast((entry) => entry.startsWith(CALL_LINE));
  if (result.status !== 0 || !line) throw new Error(`${name}() of ${moduleFile} under ${runtime.description} ended ${result.status ?? result.signal} without its answer:\n${String(result.stderr ?? '').slice(-4000)}`);
  return { value: JSON.parse(line.slice(CALL_LINE.length)), runtime };
}

/** The line a script run with `--problems-json` ends its output with (electronNodeProblems). */
export const PROBLEMS_LINE = 'devryan-reference-problems ';

/**
 * `script --problems-json` under Electron's Node: the JSON list it prints on
 * the line starting PROBLEMS_LINE (product modules may log before it).
 * Throws when the run fails or prints no such line.
 */
export function electronNodeProblems(script) {
  const { status, signal, stdout, stderr } = runInElectronNode(script, ['--problems-json']);
  const line = stdout.split('\n').findLast((entry) => entry.startsWith(PROBLEMS_LINE));
  if (status !== 0 || !line) throw new Error(`${script} --problems-json under ${electronNodeRuntime().description} ended ${status ?? signal} without its problems:\n${stderr.slice(-4000)}`);
  return JSON.parse(line.slice(PROBLEMS_LINE.length));
}

function fallback(reason) {
  cached = Object.freeze({ command: process.execPath, env: Object.freeze({}), electron: false, versions: process.versions,
    description: `this Node v${process.versions.node} (libuv ${process.versions.uv}), ${process.execPath}, because ${reason}` });
  return cached;
}
