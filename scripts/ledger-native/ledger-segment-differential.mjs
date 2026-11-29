// The native ledger opens a ledger the JavaScript wrote, answers its
// read-only methods (plan package L3e) and maintains it (L3f): segment replays
// (scripts/ledger-dual-run/dual-run-segments.mjs) against devryan-ledger as
// the product would have it (LEDGER_NATIVE_LEDGER; started alone, the test
// builds it through the build script). The gate keeps it short: every cut
// of the smoke scenario, the reopen scenario at its own restart and at its
// last cut, the maintenance scenario from its packing restart, the
// compaction scenario (a ledger older hosts wrote) from its start, and two
// crashed ledgers the native process must recover or
// reclaim (an intent committed between a publication's two commits; an
// owner lock left by a killed holder). The whole sweep, every scenario and
// cut, the cross-read, aged-profile and crash ledgers, is
// `node scripts/ledger-dual-run/dual-run-segment-sweep.mjs --implementation=native:<path>`
// (docs/TESTING.md); the extended run (the build script's --extended) runs
// it with three cuts per recording.
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { after, before, describe, test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { LEDGER_VARIABLE, buildLedgerBinaries } from '../build-ledger-native.mjs';
import { createWorkspace, dualRun } from '../ledger-dual-run/dual-run.mjs';
import { scenarioNamed } from '../ledger-dual-run/dual-run-scenarios.mjs';
import { PORTED_METHODS, SEGMENT_SCENARIOS, crashedLedger, cutPoints, segmentReplay } from '../ledger-dual-run/dual-run-segments.mjs';
import { productMethods } from './generate-methods.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const crate = path.resolve(here, '../../packages/harness-runtime/native/ledger/ledger-native/src');
/** Each replay's deadline: a hung arm fails the test with the cut it was replaying. */
const SEGMENT_DEADLINE_MS = 300_000;

let binary = process.env[LEDGER_VARIABLE];
let dispose = () => {};
let workspace = null;
let status = 'failed';
before(() => {
  if (!binary) ({ binaries: { plain: binary }, dispose } = buildLedgerBinaries());
  assert.ok(existsSync(binary), `${binary} does not exist; build it with: node scripts/build-ledger-native.mjs --verify`);
  workspace = createWorkspace({ owner: 'ledger-segment-differential' });
});
after(() => { workspace?.finish(status); dispose(); });

const native = () => ({ name: `native:${path.basename(binary)}`, endpoint: { kind: 'process', command: binary, args: [] } });
const within = (promise, what) => {
  let timer;
  const deadline = new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(`${what} did not finish within ${SEGMENT_DEADLINE_MS / 1000} s`)), SEGMENT_DEADLINE_MS); });
  return Promise.race([promise, deadline]).finally(() => clearTimeout(timer));
};
/** A row's failure, with the platform and both arms' raw values. */
const explain = (name, row) => `${name} (${process.platform} ${process.arch}): ${row.outcome}; ${row.compared} calls compared, not judged: ${row.notJudged.join(', ') || 'none'}\n${row.differences.slice(0, 12).map((difference) => `  ${difference.category} | ${difference.where} | ${JSON.stringify(difference.detail)}`).join('\n')}`;
const replay = async (recorded, cut, label) => {
  const row = await within(segmentReplay({ workspace, recording: recorded.recording, fixture: recorded.fixture, cut, implementation: native(), label }), `the segment replay ${label}`);
  assert.equal(row.outcome, 'passed', explain(label, row));
  return row;
};

describe('native ledger: segment replay', () => {
  test('the ported methods are the read-only set and maintainLedger, each a product method', () => {
    const text = readFileSync(path.join(crate, 'ledger.rs'), 'utf8');
    const block = /pub const PORTED: \[&str; \d+\] = \[([\s\S]*?)\];/.exec(text)?.[1] ?? '';
    const ported = [...block.matchAll(/"([^"]+)"/g)].map((match) => match[1]);
    assert.deepEqual([...ported].sort(), [...PORTED_METHODS].sort());
    for (const method of ported) assert.ok(productMethods().includes(method), `${method} is not a method of the product's runtime`);
  });

  test('smoke: every cut, the native process answering every read-only call after it', async () => {
    const recorded = await within(dualRun({ workspace, scenario: scenarioNamed('smoke'), label: 'segment-smoke', implementations: [] }), 'recording smoke');
    let compared = 0;
    for (const cut of cutPoints(recorded.recording)) compared += (await replay(recorded, cut, `smoke@${cut}`)).compared;
    assert.ok(compared > 0, 'no read-only call was compared');
  });

  test('reopen: the native process takes over at the scenario\'s own restart and at its last cut', async () => {
    const recorded = await within(dualRun({ workspace, scenario: scenarioNamed('reopen'), label: 'segment-reopen', implementations: [] }), 'recording reopen');
    const restart = recorded.recording.steps.findIndex((step) => step.op === 'restart');
    for (const cut of [restart, cutPoints(recorded.recording).at(-1)]) await replay(recorded, cut, `reopen@${cut}`);
  });

  test('maintenance: the native process packs a ledger the JavaScript wrote, from the scenario\'s packing restart', async () => {
    const recorded = await within(dualRun({ workspace, scenario: scenarioNamed('maintenance'), label: 'segment-maintenance', implementations: [] }), 'recording maintenance');
    const restart = recorded.recording.steps.findIndex((step) => step.op === 'restart');
    const row = await replay(recorded, restart, `maintenance@${restart}`);
    assert.ok(row.compared >= 2, 'maintainLedger and drain were not compared');
  });

  test('compaction: inline baselines and stored closures an older host wrote, compacted, then packed', async () => {
    const scenario = SEGMENT_SCENARIOS.find((entry) => entry.name === 'segment-compaction');
    const recorded = await within(dualRun({ workspace, scenario, label: 'segment-compaction', implementations: [] }), 'recording segment-compaction');
    const row = await replay(recorded, 1, 'segment-compaction@1');
    assert.ok(row.compared >= 4, 'the maintenance calls were not compared');
  });

  test('crashed ledgers: an intent between two commits is recovered, a dead holder\'s owner lock reclaimed', async () => {
    const base = await within(dualRun({ workspace, scenario: scenarioNamed('smoke'), label: 'segment-crash-base', implementations: [] }), 'recording the crash base');
    const points = [
      { label: 'edit:finish', via: 'shim', phase: 'after', nth: 1, why: 'intent committed, project file not written' },
      { label: 'edit:finish', via: 'preload', point: 'owner-lock:after', nth: 1, why: 'holding the owner lock, nothing written yet' },
    ];
    for (const [offset, spec] of points.entries()) {
      const made = await within(crashedLedger({ workspace, base, spec, index: 100 + offset }), `the crash at ${spec.point ?? spec.phase}`);
      assert.ok(made.reached, `crash point ${spec.point ?? spec.phase} not reached`);
      await replay(made.recorded, 1, `${made.probe.name}@1`);
    }
    status = 'passed';
  });
});
