#!/usr/bin/env node
// Planted bugs in the host's ledger process transport (packages/harness-runtime/lib/
// session-mutation-native.js): each is one small change to a copy of the
// product's lib (dual-run-mutants.mjs `buildMutant`), run against the test of
// host-transport-differential.mjs named for it (LEDGER_NATIVE_HOST_LIB names
// the copy), which must fail. The unchanged copy must pass those tests
// first. Outside the gate.
//
//   LEDGER_NATIVE_LEDGER=<devryan-ledger> LEDGER_NATIVE_LEDGER_HOOKS=<test-hooks build> node scripts/ledger-native/host-planted.mjs
//
// Without both, the binaries are built once. Exit status 0 when
// every bug was caught by its named test, 1 otherwise; a JSON summary is the
// last line.
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

import { LEDGER_HOOKS_VARIABLE, LEDGER_VARIABLE, buildLedgerBinaries } from '../build-ledger-native.mjs';
import { buildMutant } from '../ledger-dual-run/dual-run-mutants.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');
const DIFFERENTIAL = path.join(here, 'host-transport-differential.mjs');
const NATIVE = 'session-mutation-native.js';

/** `{ name, file, anchor, replacement, named }`: `named` is a pattern of the test that must fail. */
export const BUGS = Object.freeze([
  { name: 'a callback runs the function of another call (the newest call\'s table)', file: NATIVE,
    anchor: 'owner?.endpoint === endpoint ? owner.functions.get(target?.fn) : undefined',
    replacement: '[...calls.values()].at(-1)?.functions.get(target?.fn)',
    named: 'concurrent calls each run their own input guards' },
  { name: 'a callback is answered to the live process, not to the process that asked', file: NATIVE,
    anchor: "endpoint.post({ type: 'callback-result', id, failed: true, error: encodeWireError(cause) });",
    replacement: "live?.post({ type: 'callback-result', id, failed: true, error: encodeWireError(cause) });",
    named: 'killed inside a callback while it holds owner.lock' },
  { name: 'a restart skips the handshake (only the first start waits for ready)', file: NATIVE,
    anchor: "    write(encodeLine({ type: 'init', protocol: NATIVE_LEDGER_PROTOCOL, workerData }));\n  });",
    replacement: "    write(encodeLine({ type: 'init', protocol: NATIVE_LEDGER_PROTOCOL, workerData }));\n    if (globalThis.__plantedStarted) settle({ ok: true, endpoint });\n    globalThis.__plantedStarted = true;\n  });",
    named: 'every start passes the handshake again' },
  // X2b: these two replace the plants of the worker fallback ("the fallback lasts one call", caught by the fallback test
  // "exits before ready makes the host use the worker for its whole life") and of the switch ("the switch is read per
  // call", caught by "the switch and the binary are read once"); both tests are now the fatal-error and location cases.
  { name: 'a fatal failure lasts one call (the next call starts a process again)', file: NATIVE,
    anchor: '    if (fatal) return Promise.reject(fatal);',
    replacement: '    if (fatal) { const once = fatal; fatal = null; return Promise.reject(once); }',
    named: 'exits before ready is a fatal error' },
  { name: 'the binary is located at the first start, not when the host is created', file: NATIVE,
    anchor: '    eligibility ??= nativeLedgerEligibility(location);',
    replacement: '    eligibility ??= nativeLedgerEligibility(locateNativeLedger());',
    named: 'the binary is located once' },
  { name: 'the crash-loop limit counts nothing (a crashing binary restarts forever)', file: NATIVE,
    anchor: '          exits.push(Date.now());',
    replacement: '          void exits;',
    named: 'three exits of a started process within ten minutes' },
]);

const escape = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
function runTests(libDir, pattern, { plain, hooks }) {
  const env = { ...process.env, LEDGER_NATIVE_HOST_LIB: libDir, [LEDGER_VARIABLE]: plain, [LEDGER_HOOKS_VARIABLE]: hooks };
  delete env.NODE_TEST_CONTEXT;
  const result = spawnSync(process.execPath, ['--import=./scripts/test-isolation-preload.mjs', '--test', `--test-name-pattern=${pattern}`, DIFFERENTIAL],
    { cwd: root, env, encoding: 'utf8', timeout: 600_000, maxBuffer: 64 * 1024 * 1024 });
  const count = (name) => Number(result.stdout.match(new RegExp(`^ℹ ${name} (\\d+)$`, 'm'))?.[1] ?? NaN);
  // The first failure's message, so a catch can be read for the right reason.
  const reason = result.stdout.split('\n').map((line) => line.trim()).find((line) => /^(?:AssertionError|Error)\b|^\+ actual|"stale_answer"|did not settle/.test(line)) ?? null;
  return { status: result.status, pass: count('pass'), fail: count('fail'), reason, output: result.stdout.slice(-3000) };
}

export async function main() {
  let binary = { plain: process.env[LEDGER_VARIABLE], hooks: process.env[LEDGER_HOOKS_VARIABLE] }, dispose = () => {};
  if (!binary.plain || !binary.hooks) ({ binaries: binary, dispose } = buildLedgerBinaries());
  const parent = mkdtempSync(path.join(os.tmpdir(), 'devryan-host-planted-'));
  const summary = { control: null, bugs: [] };
  try {
    const pattern = BUGS.map((bug) => escape(bug.named)).join('|');
    const control = runTests(await buildMutant({ name: 'control', edits: [] }, parent), pattern, binary);
    summary.control = { status: control.status, pass: control.pass, fail: control.fail };
    console.log(`control: exit ${control.status}, ${control.pass} passed, ${control.fail} failed`);
    if (control.status !== 0) { console.log(control.output); return 1; }
    for (const [index, bug] of BUGS.entries()) {
      const libDir = await buildMutant({ name: `bug-${index}`, edits: [{ file: bug.file, anchor: bug.anchor, replacement: () => bug.replacement }] }, parent);
      const run = runTests(libDir, escape(bug.named), binary);
      const caught = run.status !== 0 && run.fail > 0;
      summary.bugs.push({ name: bug.name, named: bug.named, caught, pass: run.pass, fail: run.fail, reason: run.reason });
      console.log(`${caught ? 'caught' : 'MISSED'}: ${bug.name} (by "${bug.named}": ${run.fail} failed; ${run.reason})`);
    }
  } finally {
    rmSync(parent, { recursive: true, force: true });
    dispose();
  }
  console.log(JSON.stringify(summary));
  return summary.bugs.every((bug) => bug.caught) ? 0 : 1;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().then((code) => { process.exitCode = code; }, (error) => { console.error(error); process.exitCode = 1; });
}
