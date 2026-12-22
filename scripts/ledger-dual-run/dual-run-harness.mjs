#!/usr/bin/env node
// The ledger dual-run harness, full run. See docs/TESTING.md, "Ledger dual-run harness".
//
//   node scripts/ledger-dual-run/dual-run-harness.mjs [--scenario=a,b] [--implementation=worker,process,native:<path>[,native-hooks:<path>][,native-unseeded:<path>]]
//       [--suite=scenarios,cross-read,aged,mutants,crash,contention] [--allow-inconclusive=<scenario>,...] [--json=<file>] [--keep-artifacts]
//       [--record=host-native-hooks:<path>]
//   node scripts/ledger-dual-run/dual-run-harness.mjs --service=changes [--scenario=S1,...] [--suite=scenarios,crash,contention,plants,segments]
//       [--crash=C1,...] [--plant=<id>,...] [--cuts=0,3,...] [--implementation=<service binary> | --product-host=<test-hooks devryan-ledger>]
//       [--json=<file>] [--keep-artifacts]
//
// `--service=changes` runs the session change runtime's mode instead
// (changes-harness.mjs, plan package X2d-1): exit 0 when every row passed and
// every method, observer and crash point was exercised, else 1.
// `--product-host=` replays on the product transport instead of the
// service binary alone: the change runtime as the change host builds it
// (createNativeSessionChangeService on a ledger owner) in front of that
// build (plan package X2d-4; changes-process.mjs `--native=`). The
// `segments` suite (asked for by name; plan package X2d-3a) is the change
// mode's segment replay (changes-segments.mjs): arm A writes up to each cut,
// the implementation replays the read path's calls after it.
//
// `--record=host-native-hooks:<path>` records every scenario (and the
// contention suite's product party) through the product host, whose ledger
// is the devryan-ledger process (plan packages L3i and X2b), instead of the
// JavaScript reference host (reference-host.mjs): <path> is devryan-ledger's
// test-hooks build, started with `--runtime=ledger` by a launcher the harness
// writes with the provenance the host checks. A recording made by a host
// whose ledger failed fatally fails the run. The contention suite's §8.1 row
// (the ledger process dies holding owner.lock while its host lives) always
// runs on the product host: with no --record, it takes the test-hooks build
// named by LEDGER_NATIVE_LEDGER_HOOKS (the verify's variable), else the
// harness builds it (cargo, as the native differentials do).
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
  let status = 'failed', launchers = null, disposeBuild = () => {};
  if (option('service') === 'changes') {
    // The session change runtime's mode (plan package X2d-1): changes-harness.mjs.
    try {
      const { changesMain } = await import('./changes-harness.mjs');
      const report = await changesMain({ workspace, option });
      status = report.passed ? 'passed' : 'failed';
      process.exitCode = report.passed ? 0 : 1;
    } finally { workspace.finish(status); }
  } else try {
    const record = option('record');
    const suites = (option('suite') ?? SUITES.join(',')).split(',');
    if (record && !record.startsWith('host-native-hooks:')) throw new TypeError(`unknown --record=${record} (use host-native-hooks:<path>)`);
    // The product host's ledger: the named test-hooks build, or (for the contention suite's §8.1 row) one built here.
    let hooks = record ? path.resolve(record.slice('host-native-hooks:'.length)) : null;
    if (!hooks && suites.includes('contention')) {
      const { LEDGER_HOOKS_VARIABLE, buildLedgerBinaries } = await import('../build-ledger-native.mjs');
      hooks = process.env[LEDGER_HOOKS_VARIABLE] ? path.resolve(process.env[LEDGER_HOOKS_VARIABLE]) : null;
      if (!hooks) {
        let binaries;
        ({ binaries, dispose: disposeBuild } = buildLedgerBinaries());
        hooks = binaries.hooks;
      }
    }
    if (hooks) {
      const { provisionLedger } = await import('../ledger-native/host-fixture.mjs');
      launchers = mkdtempSync(path.join(os.tmpdir(), 'devryan-dual-run-host-'));
      recordTransport.binary = await provisionLedger({ dir: launchers, binary: hooks, args: ['--runtime=ledger'] });
    }
    if (record) {
      Object.assign(recordTransport.env, { LEDGER_DUAL_RUN_RECORD: 'product-host', DEVRYAN_LEDGER_NATIVE_PATH: recordTransport.binary });
      console.log(`recording through the product host and its devryan-ledger process: ${recordTransport.binary}`);
    }
    const report = await runSuites({ workspace, suites, scenarios: option('scenario')?.split(','),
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
    disposeBuild();
  }
}
