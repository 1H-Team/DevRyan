// The native ledger opens a ledger the JavaScript wrote, answers its
// read-only methods (plan package L3e), maintains it (L3f), warms it on
// its mutating core (L3f, second part), prewarms standbys, restores foreign
// content and proves file restores (L3f, third part): segment replays
// (scripts/ledger-dual-run/dual-run-segments.mjs) against devryan-ledger as
// the product would have it (LEDGER_NATIVE_LEDGER) and, where the native
// ledger creates documents, its test-hooks build serving the ledger under the
// identifier protocol (LEDGER_NATIVE_LEDGER_HOOKS, `--runtime=ledger`;
// started alone, the test builds both through the build script). The gate
// keeps it short: every cut of the smoke scenario, the reopen scenario at its
// own restart and at its last cut, the maintenance scenario from its packing
// restart, the compaction scenario (a ledger older hosts wrote) from its
// start, the first build and the warm scenario from their start, after the
// first build and at the last call, the prewarm and restore scenarios
// from their start and the proof scenario after its confined edits (each
// proof then checked by the product's runtime over the native's ledger),
// and two
// crashed ledgers the native process must recover or
// reclaim (an intent committed between a publication's two commits; an
// owner lock left by a killed holder). The whole sweep, every scenario and
// cut, the cross-read, aged-profile and crash ledgers, is
// `node scripts/ledger-dual-run/dual-run-segment-sweep.mjs --implementation=native-hooks:<path>`
// (docs/TESTING.md); the extended run (the build script's --extended) runs
// it with three cuts per recording.
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import fs from 'node:fs/promises';
import path from 'node:path';
import process from 'node:process';
import { after, before, describe, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { LEDGER_HOOKS_VARIABLE, LEDGER_VARIABLE, buildLedgerBinaries } from '../build-ledger-native.mjs';
import { createWorkspace, dualRun } from '../ledger-dual-run/dual-run.mjs';
import { decodeValue } from '../ledger-dual-run/dual-run-codec.mjs';
import { cloneDirectory } from '../ledger-dual-run/dual-run-fixture.mjs';
import { PRODUCT_LIB } from '../ledger-dual-run/dual-run-runner.mjs';
import { scenarioNamed } from '../ledger-dual-run/dual-run-scenarios.mjs';
import { PORTED_METHODS, SEGMENT_SCENARIOS, crashedLedger, cutPoints, segmentReplay } from '../ledger-dual-run/dual-run-segments.mjs';
import { productMethods } from './generate-methods.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const crate = path.resolve(here, '../../packages/harness-runtime/native/ledger/ledger-native/src');
/** Each replay's deadline: a hung arm fails the test with the cut it was replaying. */
const SEGMENT_DEADLINE_MS = 300_000;

let binary = process.env[LEDGER_VARIABLE];
let hooks = process.env[LEDGER_HOOKS_VARIABLE];
let dispose = () => {};
let workspace = null;
let status = 'failed';
before(() => {
  if (!binary || !hooks) ({ binaries: { plain: binary, hooks }, dispose } = buildLedgerBinaries());
  for (const built of [binary, hooks]) assert.ok(existsSync(built), `${built} does not exist; build it with: node scripts/build-ledger-native.mjs --verify`);
  workspace = createWorkspace({ owner: 'ledger-segment-differential' });
});
after(() => { workspace?.finish(status); dispose(); });

const native = () => ({ name: `native:${path.basename(binary)}`, endpoint: { kind: 'process', command: binary, args: [] }, identifiers: 'random' });
/** The test-hooks build serving the ledger: it follows the identifier protocol, so documents it creates compare seeded. */
const nativeHooks = () => ({ name: `native-hooks:${path.basename(hooks)}`, endpoint: { kind: 'process', command: hooks, args: ['--runtime=ledger'] } });
const within = (promise, what) => {
  let timer;
  const deadline = new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(`${what} did not finish within ${SEGMENT_DEADLINE_MS / 1000} s`)), SEGMENT_DEADLINE_MS); });
  return Promise.race([promise, deadline]).finally(() => clearTimeout(timer));
};
/** A row's failure, with the platform and both arms' raw values. */
const explain = (name, row) => `${name} (${process.platform} ${process.arch}): ${row.outcome}; ${row.compared} calls compared, not judged: ${row.notJudged.join(', ') || 'none'}\n${row.differences.slice(0, 12).map((difference) => `  ${difference.category} | ${difference.where} | ${JSON.stringify(difference.detail)}`).join('\n')}`;
/**
 * One cut, which must pass. On the product build a row whose calls after the
 * cut draw identifiers that reach disk is not judged (`unseeded-draws`): it
 * is judged again on the test-hooks build, which must pass it.
 */
const replay = async (recorded, cut, label, implementation = native()) => {
  let row = await within(segmentReplay({ workspace, recording: recorded.recording, fixture: recorded.fixture, cut, implementation, label }), `the segment replay ${label}`);
  if (row.notJudgedReason === 'unseeded-draws') row = await within(segmentReplay({ workspace, recording: recorded.recording, fixture: recorded.fixture, cut, implementation: nativeHooks(), label: `${label}-hooks` }), `the segment replay ${label} (test-hooks)`);
  assert.equal(row.outcome, 'passed', explain(label, row));
  return row;
};

describe('native ledger: segment replay', () => {
  test('the ported methods are the read-only set, maintainLedger, warm, prewarmView, restoreForeign and previewFileRestore, each a product method', () => {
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

  test('warm: first builds, refreshes and budgets on the mutating core, under the identifier protocol', async () => {
    const first = await within(dualRun({ workspace, scenario: scenarioNamed('first-build'), label: 'segment-first-build', implementations: [] }), 'recording first-build');
    await replay(first, 1, 'first-build@1', nativeHooks());
    const scenario = SEGMENT_SCENARIOS.find((entry) => entry.name === 'segment-warm');
    const recorded = await within(dualRun({ workspace, scenario, label: 'segment-warm', implementations: [] }), 'recording segment-warm');
    const cuts = cutPoints(recorded.recording);
    // From the start (every call native), after the first build (the outside edits recorded natively), and the last call alone.
    const built = recorded.recording.steps.findIndex((step) => step.op === 'fs');
    const rows = [];
    for (const cut of [...new Set([1, cuts.find((at) => at >= built), cuts.at(-1)])]) rows.push(await replay(recorded, cut, `segment-warm@${cut}`, nativeHooks()));
    assert.ok(rows[0].compared >= 20, 'the warm calls were not compared');
  });

  test('standbys, restores and proofs: prewarmView, restoreForeign with reconcile, previewFileRestore, under the identifier protocol', async () => {
    const segment = async (name) => {
      const scenario = SEGMENT_SCENARIOS.find((entry) => entry.name === name);
      return within(dualRun({ workspace, scenario, label: name, implementations: [] }), `recording ${name}`);
    };
    const prewarmed = await segment('segment-prewarm');
    const prewarm = await replay(prewarmed, 1, 'segment-prewarm@1', nativeHooks());
    assert.ok(prewarm.compared >= 30, 'the prewarm calls were not compared');
    // Before the prewarm over a corrupted content object: the file action inside the storage takes effect only at the cuts after it.
    const corrupted = prewarmed.recording.steps.findIndex((step) => step.op === 'await' && step.labels.includes('project-single'));
    const failing = cutPoints(prewarmed.recording).find((at) => at > corrupted);
    await replay(prewarmed, failing, `segment-prewarm@${failing}`, nativeHooks());
    const restore = await replay(await segment('segment-restore'), 1, 'segment-restore@1', nativeHooks());
    assert.ok(restore.compared >= 10, 'the restore calls were not compared');
    // The proofs after the three confined edits the JavaScript published.
    const recorded = await segment('segment-preview');
    const edited = recorded.recording.steps.findIndex((step) => step.op === 'await' && step.labels.includes('third:cleanup'));
    const cut = cutPoints(recorded.recording).find((at) => at > edited);
    const preview = await replay(recorded, cut, `segment-preview@${cut}`, nativeHooks());
    assert.ok(preview.compared >= 10, 'the proofs were not compared');
    // A proof digest hashes tree IDs of records holding file stamps, so the replay pairs digests one to one and
    // never compares them. The product's runtime reads the native's ledger as it ends (no call after the proofs
    // writes it) and must prove each selection with the native's digest.
    const stage = path.join(workspace.dir, 'stage');
    await fs.rm(stage, { recursive: true, force: true });
    cloneDirectory(preview.dirs.candidate, stage);
    const { createSessionMutationRuntime } = await import(pathToFileURL(path.join(PRODUCT_LIB, 'session-mutations.js')).href);
    const runtime = createSessionMutationRuntime({ directory: decodeValue(recorded.recording.options).directory, synchronousWalks: true });
    const call = (user, id) => ({ sessionID: 's1', messageID: `${user}-assistant`, callID: id });
    const selection = (revision, calls, extra = {}) => ({ directory: path.join(stage, 'project'), sessionID: 's1', revision, calls, ...extra });
    const proofs = { 'preview-second': selection('r2', [call('u2', 'c2')]), 'preview-third': selection('r4', [call('u3', 'c3')]),
      'preview-both': selection('r5', [call('u3', 'c3'), call('u2', 'c2')]), 'preview-redo': selection('r6', [call('u2', 'c2')], { redo: true }) };
    try {
      for (const [label, input] of Object.entries(proofs)) {
        assert.ok(preview.results[label]?.digest, `${label}: no proof from the native run`);
        const product = await within(runtime.previewFileRestore(input), `the product's ${label}`);
        assert.equal(preview.results[label].digest, product.digest, `${label}: the native's proof is not the product's over the same ledger (${process.platform} ${process.arch})`);
      }
    } finally {
      await runtime.drain();
      await fs.rm(stage, { recursive: true, force: true });
    }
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
