// Ledger binaries placed where a host on the native transport takes them
// (DEVRYAN_LEDGER_NATIVE_PATH, test-only): a copy of a built devryan-ledger,
// or a small launcher script, with the provenance file the host checks
// (`<binary>.json`: SHA-256, size, protocol and the build identity the
// binary's own `ready` reports). Used by host-transport-differential.mjs,
// host-planted.mjs, the dual-run harness's host arm and the speed bench.
import { spawn } from 'node:child_process';
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { writeLedgerProvenance } from '../build-ledger-native.mjs';
import { decodeLine, encodeLine, lineReader } from '../../packages/harness-runtime/lib/session-mutation-line.js';
import { NATIVE_LEDGER_PROTOCOL } from '../../packages/harness-runtime/lib/native-ledger-owner.js';

/** The `ready` message a ledger binary answers to `init` (it is killed right after). */
export function probeReady(command, args = [], { timeoutMs = 60_000 } = {}) {
  const scratch = mkdtempSync(path.join(path.dirname(command), '.probe-'));
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { stdio: ['pipe', 'pipe', 'inherit'] });
    const timer = setTimeout(() => { child.kill('SIGKILL'); reject(new Error(`${command} sent no ready within ${timeoutMs} ms`)); }, timeoutMs);
    const done = (error, ready) => { clearTimeout(timer); child.kill('SIGKILL'); rmSync(scratch, { recursive: true, force: true }); if (error) reject(error); else resolve(ready); };
    child.on('error', (error) => done(error));
    child.on('exit', (code, signal) => done(new Error(`${command} exited before ready (${code ?? signal})`)));
    child.stdin.on('error', () => {});
    child.stdout.on('data', lineReader((line) => { child.removeAllListeners('exit'); done(null, decodeLine(line)); }));
    child.stdin.write(encodeLine({ type: 'init', protocol: NATIVE_LEDGER_PROTOCOL, workerData: { directory: path.join(scratch, 'storage'), observers: {} } }));
  });
}

/** A launcher script at `target` that runs `command args...` with the host's arguments after them (exec: the same pid). */
export function writeLauncher(target, command, args = [], { before = '' } = {}) {
  const quote = (text) => `'${String(text).replaceAll("'", "'\\''")}'`;
  writeFileSync(target, `#!/bin/sh\n${before}exec ${[command, ...args].map(quote).join(' ')} "$@"\n`);
  chmodSync(target, 0o755);
  return target;
}

/**
 * Places a ledger at `<dir>/<name>`: a copy of `binary` (no `args`) or a
 * launcher for `binary args...`, and writes its provenance with the build
 * identity `binary` reports (or `build` when given). Returns the path.
 */
export async function provisionLedger({ dir, binary, name = 'devryan-ledger', args = [], build, before }) {
  mkdirSync(dir, { recursive: true });
  const target = path.join(dir, name);
  if (args.length || before) writeLauncher(target, binary, args, { before });
  else { copyFileSync(binary, target); chmodSync(target, 0o755); }
  const identity = build ?? (await probeReady(binary, args)).build;
  writeLedgerProvenance(target, { build: identity });
  return target;
}
