#!/usr/bin/env node
// The ledger dual-run harness, full run. See docs/TESTING.md, "Ledger dual-run harness".
//
//   node scripts/ledger-dual-run/dual-run-harness.mjs [--scenario=a,b] [--implementation=worker,process,native:<path>[,native-hooks:<path>][,native-unseeded:<path>]]
//       [--suite=scenarios,cross-read,aged,mutants,crash,contention] [--allow-inconclusive=<scenario>,...] [--json=<file>] [--keep-artifacts]
//       [--record=host-native-hooks:<path>]
//
// `--record=host-native-hooks:<path>` records every scenario (and the
// contention suite's product party) through the product host on its native
// transport (DEVRYAN_LEDGER_NATIVE=1, plan package L3i) instead of its worker
// thread: <path> is devryan-ledger's test-hooks build, started with
// `--runtime=ledger` by a launcher the harness writes with the provenance the
// host checks. A recording made after the host fell back fails the run.
//
// Every row ends passed, failed, inconclusive or info. Exit status: 0 when
// nothing failed and nothing was inconclusive (an inconclusive row of a
// scenario named in --allow-inconclusive is shown and counted, not fatal);
// 1 when anything failed; 2 when nothing failed but a row was inconclusive.
// The last line gives the counts.
import { mkdtempSync, rmSync } from 'node:fs';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { createWorkspace } from './dual-run.mjs';
import { runSuites, SUITES } from './dual-run-suites.mjs';
import { recordTransport } from './dual-run-runner.mjs';

const option = (name) => process.argv.find((arg) => arg.startsWith(`--${name}=`))?.slice(name.length + 3);
export function parseImplementations(text = 'worker,process') {
  return text.split(',').filter(Boolean).map((item) => {
    if (item === 'worker') return { name: 'js-worker', endpoint: { kind: 'worker' } };
    if (item === 'process') return { name: 'js-process', endpoint: { kind: 'process' } };
    // A native ledger that implements the identifier protocol (dual-run-ids.cjs) is compared seeded; `native-unseeded:` one that does not.
    // `native:` the product build: its document and operation identifiers are random (`identifiers: 'random'`), so a
    // segment row whose calls after the cut draw identifiers that reach disk is not judged (`unseeded-draws`).
    if (item.startsWith('native:')) return { name: `native:${path.basename(item.slice(7))}`, endpoint: { kind: 'process', command: path.resolve(item.slice(7)), args: [] }, identifiers: 'random' };
    // `native-hooks:` the test-hooks build of devryan-ledger serving the ledger (`--runtime=ledger`): the native ledger following the protocol.
    if (item.startsWith('native-hooks:')) return { name: `native-hooks:${path.basename(item.slice(13))}`, endpoint: { kind: 'process', command: path.resolve(item.slice(13)), args: ['--runtime=ledger'] } };
    if (item.startsWith('native-unseeded:')) return { name: `native-unseeded:${path.basename(item.slice(16))}`, endpoint: { kind: 'process', command: path.resolve(item.slice(16)), args: [] }, ids: null };
    throw new TypeError(`unknown implementation ${item}`);
  });
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  // The run never reads the owner's home, Git configuration or hooks: the
  // process moves itself into a private environment before anything runs.
  const { ISOLATION_ROOT_VARIABLE } = await import('../test-isolation-check.mjs');
  if (!process.versions.bun && process.env[ISOLATION_ROOT_VARIABLE] === undefined) {
    const { isolateCurrentProcess } = await import('../test-isolation-guard.mjs');
    isolateCurrentProcess();
  }
  const workspace = createWorkspace({ keepArtifacts: process.argv.includes('--keep-artifacts') });
  let status = 'failed', launchers = null;
  try {
    const record = option('record');
    if (record) {
      if (!record.startsWith('host-native-hooks:')) throw new TypeError(`unknown --record=${record} (use host-native-hooks:<path>)`);
      const { provisionLedger } = await import('../ledger-native/host-fixture.mjs');
      launchers = mkdtempSync(path.join(os.tmpdir(), 'devryan-dual-run-host-'));
      const binary = await provisionLedger({ dir: launchers, binary: path.resolve(record.slice('host-native-hooks:'.length)), args: ['--runtime=ledger'] });
      Object.assign(recordTransport.env, { DEVRYAN_LEDGER_NATIVE: '1', DEVRYAN_LEDGER_NATIVE_PATH: binary });
      console.log(`recording through the product host on the native transport: ${binary}`);
    }
    const report = await runSuites({ workspace, suites: (option('suite') ?? SUITES.join(',')).split(','), scenarios: option('scenario')?.split(','),
      implementations: parseImplementations(option('implementation')), allowInconclusive: (option('allow-inconclusive') ?? '').split(',').filter(Boolean),
      log: (line) => console.log(line) });
    if (option('json')) await fs.writeFile(option('json'), `${JSON.stringify(report, (key, value) => (key === 'run' ? undefined : value), 2)}\n`);
    const { passed, failed, inconclusive, info } = report.counts;
    const verdict = failed ? 'FAILED' : inconclusive && !report.passed ? 'INCONCLUSIVE' : 'passed';
    console.log(`ledger dual run: ${verdict} (${passed} passed, ${failed} failed, ${inconclusive} inconclusive${inconclusive && report.passed ? ' (allowed)' : ''}, ${info} info; ${report.coverage.summary})`);
    status = report.passed ? 'passed' : 'failed';
    process.exitCode = failed ? 1 : report.passed ? 0 : 2;
  } finally {
    workspace.finish(status);
    if (launchers) rmSync(launchers, { recursive: true, force: true });
  }
}
