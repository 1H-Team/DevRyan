#!/usr/bin/env node
// The segment-replay sweep (dual-run-segments.mjs) over every scenario, the
// cross-read ledgers, the aged-profile corpus and the crash points' ledgers,
// against one implementation. See docs/TESTING.md, "Ledger dual-run harness".
//
//   node scripts/ledger-dual-run/dual-run-segment-sweep.mjs --implementation=native:<path>
//       [--suite=scenarios,cross-read,aged,crash] [--scenario=a,b] [--cuts=all|ends|<n>,<n>] [--crash=<n>,<n>] [--json=<file>] [--keep-artifacts]
//
// `--cuts=ends` keeps each recording's first, middle and last cut; numbers
// keep those step indexes; `--crash` keeps those crash points (from 1, in
// the order of `CRASH_POINTS` without the unreachable one). Exit
// status 0 when every row passed, 1 when one failed, 2 when the rest passed
// but a row was inconclusive (a call not judged, or a concurrent prefix that
// never committed alike). The last line gives the counts.
import { fork } from 'node:child_process';
import fs from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseImplementations } from './dual-run-harness.mjs';
import { createWorkspace, dualRun } from './dual-run.mjs';
import { releaseSelected } from '../ledger-native/ledger-reference.mjs';
import { armEnvironment, referenceLib } from './dual-run-runner.mjs';
import { copyOf, probeScenario, scenarioNamed } from './dual-run-scenarios.mjs';
import { AGED_MUTATIONS, COVERAGE_SCENARIOS } from './dual-run-scenarios-coverage.mjs';
import { SEGMENT_SCENARIOS, crashedLedger, cutPoints, ledgerRules, segmentReplay, segmentSweep } from './dual-run-segments.mjs';
import { ALL_SCENARIOS, CRASH_POINTS } from './dual-run-suites.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
export const SEGMENT_SUITES = Object.freeze(['scenarios', 'cross-read', 'aged', 'crash']);
const option = (name) => process.argv.find((arg) => arg.startsWith(`--${name}=`))?.slice(name.length + 3);
const ends = (cuts) => [...new Set([cuts[0], cuts[Math.floor(cuts.length / 2)], cuts.at(-1)])];

/** The aged-profile corpus, written by the product's own writers at the stage path. */
const agedFixture = async (stage) => {
  referenceLib(); // the writer reuses this run's reference checkout (named in the environment it inherits)
  await new Promise((resolve, reject) => {
    const child = fork(path.join(here, 'aged-writer.mjs'), [stage], { env: armEnvironment(stage), stdio: ['ignore', 'inherit', 'inherit', 'ipc'] });
    child.on('exit', (code) => (code === 0 ? resolve() : reject(new Error(`aged writer exited ${code}`))));
  });
};
const agedOptions = { buildAtStage: true, storage: 'webdata/harness/session-mutations', options: (stage) => ({ directory: path.join(stage, 'webdata', 'harness', 'session-mutations') }) };

/** Every suite's rows, one implementation. */
export async function runSegmentSuites({ workspace, implementation, suites = SEGMENT_SUITES, scenarios, cuts = 'all', crashes, log = () => {} }) {
  const unknown = suites.filter((suite) => !SEGMENT_SUITES.includes(suite));
  if (unknown.length) throw new TypeError(`unknown suite ${unknown.join(', ')}; known: ${SEGMENT_SUITES.join(', ')}`);
  const pick = cuts === 'ends' ? ends : Array.isArray(cuts) ? (all) => all.filter((cut) => cuts.includes(cut)) : (all) => all;
  const rows = [];
  const sweep = async (list) => { const result = await segmentSweep({ workspace, scenarios: list, implementation, pick, log }); rows.push(...result.rows); };
  if (suites.includes('scenarios')) await sweep((scenarios ?? [...ALL_SCENARIOS, ...SEGMENT_SCENARIOS].map((scenario) => scenario.name)).map((name) => scenarioNamed(name, [...COVERAGE_SCENARIOS, ...SEGMENT_SCENARIOS])));
  if (suites.includes('cross-read')) {
    // The product's ledger of the undo scenario, read back by the implementation from its first call.
    const source = await dualRun({ workspace, scenario: scenarioNamed('undo'), implementations: [] });
    await sweep([probeScenario({ name: 'cross-read-A', fixture: copyOf(source.dirA) })]);
  }
  if (suites.includes('aged')) {
    await sweep([{ ...probeScenario({ name: 'aged-profile', fixture: agedFixture, sessions: ['ses_aged_control', 'ses_aged_claimed'] }), ...agedOptions }]);
    await sweep([{ ...AGED_MUTATIONS, fixture: agedFixture, ...agedOptions }]);
  }
  if (suites.includes('crash')) {
    // Each crash point's ledger, made by the product (the worker for the git shim's points, the stdio
    // process for the preload's), then recovered and read: the implementation recovers it at its first locked call.
    const base = await dualRun({ workspace, scenario: scenarioNamed('smoke'), label: 'segment-crash-base', implementations: [] });
    let index = 0;
    for (const spec of CRASH_POINTS.filter((point) => point.reachable !== false)) {
      index += 1;
      if (crashes && !crashes.includes(index)) continue;
      const made = await crashedLedger({ workspace, base, spec, index });
      if (!made.reached) { rows.push({ scenario: `crash-${index}`, name: `crash ${spec.label} ${spec.point ?? spec.phase}#${spec.nth}`, outcome: 'failed', differences: [{ category: 'harness', where: 'crash point', detail: 'not reached' }], compared: 0, notJudged: [], skipped: 0 }); continue; }
      const { probe, recorded } = made;
      const name = `${probe.name}@1 (${spec.why})`;
      const row = await segmentReplay({ workspace, recording: recorded.recording, fixture: recorded.fixture, cut: 1, implementation, label: `segment-${probe.name}` });
      log(`[segment] ${row.notJudgedReason ? 'NOT JUDGED' : { passed: 'ok  ', intended: 'INTENDED', failed: 'FAIL', inconclusive: 'INCONCLUSIVE' }[row.outcome]}${row.notJudgedReason ? ` (${row.notJudgedReason}: ${row.seededDraws} seeded draws after the cut)` : ''} ${name} / ${implementation.name}: ${row.compared} calls compared, ${row.notJudged.length} not judged, ${row.differences.length} differences${row.rules?.length ? ` beyond ${row.rules.join(', ')}` : ''}`);
      for (const difference of row.differences.slice(0, 8)) log(`    ${difference.category} | ${difference.where} | ${JSON.stringify(difference.detail).slice(0, 600)}`);
      rows.push({ scenario: probe.name, name, ...row });
    }
  }
  const totals = { cuts: rows.length, scenarios: new Set(rows.map((row) => row.scenario)).size, passed: rows.filter((row) => row.outcome === 'passed').length,
    intended: rows.filter((row) => row.outcome === 'intended').length, failed: rows.filter((row) => row.outcome === 'failed').length, inconclusive: rows.filter((row) => row.outcome === 'inconclusive').length,
    compared: rows.reduce((sum, row) => sum + row.compared, 0), notJudged: rows.reduce((sum, row) => sum + row.notJudged.length, 0),
    // Rows not judged as a whole for a named reason (inconclusive too, never passed or failed).
    rowsNotJudged: rows.filter((row) => row.notJudgedReason).length };
  return { rows, totals };
}

export { cutPoints };

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { ISOLATION_ROOT_VARIABLE } = await import('../test-isolation-check.mjs');
  if (!process.versions.bun && process.env[ISOLATION_ROOT_VARIABLE] === undefined) {
    const { isolateCurrentProcess } = await import('../test-isolation-guard.mjs');
    isolateCurrentProcess();
  }
  const [implementation] = parseImplementations(option('implementation') ?? '');
  if (!implementation) throw new TypeError('--implementation=native:<path> is required');
  const workspace = createWorkspace({ keepArtifacts: process.argv.includes('--keep-artifacts') });
  let status = 'failed';
  try {
    const started = Date.now();
    const report = await runSegmentSuites({ workspace, implementation, suites: (option('suite') ?? SEGMENT_SUITES.join(',')).split(','), scenarios: option('scenario')?.split(','),
      cuts: /^\d+(,\d+)*$/.test(option('cuts') ?? '') ? option('cuts').split(',').map(Number) : option('cuts') ?? 'all',
      crashes: option('crash')?.split(',').map(Number), log: (line) => console.log(line) });
    if (option('json')) await fs.writeFile(option('json'), `${JSON.stringify(report.rows.map(({ dirs: _dirs, ...row }) => row), null, 2)}\n`);
    const { totals } = report;
    // Every cut of every scenario crosses a restore's proof: there the order rule must have been used.
    const full = !option('suite') && !option('scenario') && !option('cuts') && !option('crash');
    const intended = ledgerRules.finish(full ? [...(releaseSelected() ? ['path-order'] : []), 'same-place'] : []);
    for (const [id, used] of Object.entries(intended.used)) console.log(`intended, by rule ${id}: ${used.join(', ')}`);
    for (const problem of intended.problems) console.log(`FAIL ${problem}`);
    totals.failed += intended.problems.length;
    console.log(`ledger segment replay (${process.platform}, ${implementation.name}): ${totals.failed || !totals.cuts ? 'FAILED' : totals.inconclusive ? 'INCONCLUSIVE' : 'passed'} (${totals.scenarios} recordings, ${totals.cuts} cuts: ${totals.passed} passed, ${releaseSelected() || totals.intended ? `${totals.intended} intended, by rule, ` : ''}${totals.failed} failed, ${totals.inconclusive} inconclusive; ${totals.compared} calls compared after the cut, ${totals.notJudged} not judged; ${totals.rowsNotJudged} rows not judged (unseeded-draws); ${Math.round((Date.now() - started) / 1000)} s)`);
    // A sweep that judged nothing passed nothing.
    status = totals.failed || totals.inconclusive || !totals.cuts ? 'failed' : 'passed';
    process.exitCode = totals.failed || !totals.cuts ? 1 : totals.inconclusive ? 2 : 0;
  } finally {
    workspace.finish(status);
  }
}
