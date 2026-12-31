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
// the two lease scenarios from their start and the first after its parked
// view, an open lease the native prepared and the product publishes (its
// base rows checked against the view's files), crash points on the lease
// path, the transaction scenarios (plan package L3h) from their start and
// after their JavaScript prefixes, a Revert the native prepared settled by
// the product, crash points on the revert path, and two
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
import { fileURLToPath } from 'node:url';

import { LEDGER_HOOKS_VARIABLE, LEDGER_VARIABLE, buildLedgerBinaries } from '../build-ledger-native.mjs';
import { compareRuns, createWorkspace, dualRun, freshStage, parkStage } from '../ledger-dual-run/dual-run.mjs';
import { decodeValue } from '../ledger-dual-run/dual-run-codec.mjs';
import { cloneDirectory } from '../ledger-dual-run/dual-run-fixture.mjs';
import { replayRecording } from '../ledger-dual-run/dual-run-runner.mjs';
import { referenceModule } from './ledger-reference.mjs';
import { createIdentityMap } from '../ledger-dual-run/dual-run-identity.mjs';
import { copyOf, probeScenario, scenarioNamed } from '../ledger-dual-run/dual-run-scenarios.mjs';
import { PORTED_METHODS, SEGMENT_SCENARIOS, crashedLedger, cutPoints, ledgerRules, segmentReplay } from '../ledger-dual-run/dual-run-segments.mjs';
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
const explain = (name, row) => `${name} (${process.platform} ${process.arch}): ${row.outcome}; ${row.compared} calls compared, not judged: ${row.notJudged.join(', ') || 'none'}; ${row.differences.length} differences${row.differences.length > 12 ? ', the first 12' : ''}\n${row.differences.slice(0, 12).map((difference) => `  ${difference.category} | ${difference.where} | ${JSON.stringify(difference.detail)}`).join('\n')}`;
/**
 * One cut, which must pass. On the product build a row whose calls after the
 * cut draw identifiers that reach disk is not judged (`unseeded-draws`): it
 * is judged again on the test-hooks build, which must pass it. `rules`: the
 * intended differences (release-rules.mjs) that must cover it instead.
 */
const replay = async (recorded, cut, label, implementation = native(), rules = []) => {
  let row = await within(segmentReplay({ workspace, recording: recorded.recording, fixture: recorded.fixture, cut, implementation, label }), `the segment replay ${label}`);
  if (row.notJudgedReason === 'unseeded-draws') row = await within(segmentReplay({ workspace, recording: recorded.recording, fixture: recorded.fixture, cut, implementation: nativeHooks(), label: `${label}-hooks` }), `the segment replay ${label} (test-hooks)`);
  assert.equal(row.outcome, rules.length ? 'intended' : 'passed', explain(label, row));
  assert.deepEqual(row.rules, rules, `${label}: the intended differences it may use`);
  return row;
};

/**
 * Each crash point of `points` on the recording `base`: the product and the native process (the test-hooks build)
 * each crashed there; the two crashed stages compared (files, Git, history, ledger, stamps; a dead holder's lock and
 * its temporary without their pid and token), then the native's crashed ledger recovered by the product (recorded)
 * and by the native process (replayed at cut 1).
 */
async function crashPoints(base, prefix, points) {
  const audit = path.join(workspace.dir, 'audit');
  await fs.mkdir(audit, { recursive: true });
  const storage = path.relative(base.recording.stage, decodeValue(base.recording.options).directory);
  const crashed = async (spec, name, endpoint) => {
    const marker = path.join(workspace.dir, `${name}.marker`), armFile = path.join(workspace.dir, `${name}.armed`), log = path.join(audit, `${name}.git`);
    for (const file of [marker, `${marker}.count`, armFile, log]) await fs.rm(file, { force: true });
    const stage = await freshStage(workspace);
    await base.fixture.place(stage);
    const crash = spec.via === 'preload' ? { point: spec.point, nth: spec.nth, action: 'kill', marker, armFile, label: spec.label } : undefined;
    const shimCrash = spec.via === 'shim' ? { phase: spec.phase, nth: spec.nth, action: 'kill', marker, armFile, label: spec.label } : undefined;
    const run = await replayRecording({ stage, recording: base.recording, implementation: endpoint, crash, shim: { bin: workspace.bin, log, crash: shimCrash } });
    const dir = await parkStage(workspace, name);
    return { run, dir, log, reached: existsSync(marker) };
  };
  const kinds = new Set(['file', 'git', 'history', 'ledger', 'stamp']);
  for (const [index, spec] of points.entries()) {
    const what = `${spec.label} ${spec.point ?? `update-ref:${spec.phase}`}#${spec.nth}`;
    const a = await within(crashed(spec, `${prefix}-${index}-js`, spec.via === 'preload' ? { kind: 'process' } : { kind: 'worker' }), `the product crashed at ${what}`);
    const b = await within(crashed(spec, `${prefix}-${index}-native`, nativeHooks().endpoint), `the native process crashed at ${what}`);
    assert.ok(a.reached, `${what}: not reached by the product`);
    assert.ok(b.reached, `${what}: not reached by the native process`);
    const calls = Object.fromEntries(Object.entries(a.run.calls).map(([label, call]) => [label, { ...call, method: base.recording.calls[label].method }]));
    const compared = await compareRuns({ recording: { stage: base.recording.stage, options: base.recording.options, calls, generations: a.run.generations, timeline: a.run.timeline, observations: a.run.observations },
      run: { ...b.run, identities: createIdentityMap() }, dirA: a.dir, dirB: b.dir, storage, gitLogA: a.log, gitLogB: b.log, seeded: true });
    // A dead holder's owner lock names its own process and its own token (drawn at random, never at rest otherwise):
    // both runs must leave one, with the same fields and creation time.
    const lockOf = (text) => { try { const { ownerToken, pid, ...rest } = JSON.parse(text); return typeof ownerToken === 'string' && Number.isInteger(pid) ? JSON.stringify(rest) : null; } catch { return null; } };
    const sameLock = (difference) => difference.category === 'file' && String(difference.where).endsWith('/owner.lock')
      && lockOf(difference.detail?.a) !== null && lockOf(difference.detail?.a) === lockOf(difference.detail?.b);
    // Its temporary, named by pid and a random identifier: one in each run, in the same ledger.
    const temporary = /\/owner\.lock\.tmp-\d+-[0-9a-f-]{36}$/;
    const temporaries = (detail) => compared.differences.filter((difference) => difference.category === 'file' && temporary.test(String(difference.where))
      && JSON.stringify(difference.detail).includes(detail)).map((difference) => path.dirname(String(difference.where))).sort();
    const paired = JSON.stringify(temporaries('missing in run B')) === JSON.stringify(temporaries('only in run B'));
    const disk = compared.differences.filter((difference) => kinds.has(difference.category) && !sameLock(difference)
      && !(paired && difference.category === 'file' && temporary.test(String(difference.where)))
      && !(spec.viewInFlight && difference.category === 'file' && /\/views\/[0-9a-f-]{36}(\/|$)/.test(String(difference.where)))
      && !(spec.objectsInFlight && difference.category === 'file' && /\/objects\/\.pending-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(String(difference.where))));
    assert.deepEqual(disk.map((difference) => `${difference.category} | ${difference.where} | ${JSON.stringify(difference.detail).slice(0, 300)}`), [], `${what}: the crashed disks differ (${process.platform} ${process.arch})`);
    // The native's crashed ledger, recovered by the product (the recording) and by the native process (the replay).
    const probe = probeScenario({ name: `${prefix}-${index}-probe`, fixture: copyOf(b.dir), sessions: ['s1'] });
    const recorded = await within(dualRun({ workspace, scenario: probe, implementations: [] }), `recording the probe of ${what}`);
    await replay(recorded, 1, `${probe.name}@1`, nativeHooks());
  }
}

describe('native ledger: segment replay', () => {
  test('the ported methods are the read-only set, maintainLedger, warm, prewarmView, restoreForeign, previewFileRestore, the lease methods, the transactions and the native families with the direct receipts: every product method', () => {
    const text = readFileSync(path.join(crate, 'ledger.rs'), 'utf8');
    const block = /pub const PORTED: \[&str; \d+\] = \[([\s\S]*?)\];/.exec(text)?.[1] ?? '';
    const ported = [...block.matchAll(/"([^"]+)"/g)].map((match) => match[1]);
    assert.deepEqual([...ported].sort(), [...PORTED_METHODS].sort());
    for (const method of ported) assert.ok(productMethods().includes(method), `${method} is not a method of the product's runtime`);
    assert.deepEqual(productMethods().filter((method) => !ported.includes(method)), [], 'a product method the native ledger does not port');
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
    // Before the prewarm over a corrupted content object (the JavaScript's prefix having warmed the one-file repository).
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
    const { createSessionMutationRuntime } = await referenceModule('session-mutations.js');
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

  test('leases, views and publication: every lease kind begun, claimed, published and cleaned, under the identifier protocol, and a lease the native prepared published by the product', async () => {
    const segment = async (name) => {
      const scenario = SEGMENT_SCENARIOS.find((entry) => entry.name === name);
      return within(dualRun({ workspace, scenario, label: name, implementations: [] }), `recording ${name}`);
    };
    const leased = await segment('segment-lease');
    const lease = await replay(leased, 1, 'segment-lease@1', nativeHooks(), ['same-place']);
    assert.ok(lease.compared >= 40, 'the lease calls were not compared');
    // After the first publication and its parked view: the second lease, without the standby (a new process), and the conflict.
    const parked = leased.recording.steps.findIndex((step) => step.op === 'await' && step.labels.includes('first:cleanup-again'));
    const later = cutPoints(leased.recording).find((at) => at > parked);
    await replay(leased, later, `segment-lease@${later}`, nativeHooks(), ['same-place']);
    assert.deepEqual(ledgerRules.finish(['same-place']).problems, []);
    const kinds = await replay(await segment('segment-lease-kinds'), 1, 'segment-lease-kinds@1', nativeHooks());
    assert.ok(kinds.compared >= 50, 'the lease kinds were not compared');
    // Cross-reading, native to JavaScript: the replay pairs a view's stamps, identities and the view tree, so a wrong
    // base row would pass it. The product publishes the open lease each run prepared, and every untouched view file
    // keeps the stamp and identity its base row records.
    const open = await segment('segment-lease-open');
    const row = await replay(open, 1, 'segment-lease-open@1', nativeHooks());
    const token = row.results['open:begin']?.token;
    assert.ok(token, 'the open lease was not begun by the native run');
    const { createSessionMutationRuntime } = await referenceModule('session-mutations.js');
    const { openChangeStore } = await referenceModule('session-changes-store.js');
    const storage = decodeValue(open.recording.options).directory;
    const stamp = (stat) => [stat.dev, stat.ino, stat.size, stat.mtimeNs, stat.ctimeNs, stat.mode].join(':');
    const publish = async (dir) => {
      const stage = path.join(workspace.dir, 'stage');
      await fs.rm(stage, { recursive: true, force: true });
      cloneDirectory(dir, stage);
      const runtime = createSessionMutationRuntime({ directory: storage, synchronousWalks: true });
      try {
        const project = path.join(stage, 'project');
        const [stored] = (await runtime.activeLeases({ directory: project })).filter((entry) => entry.token === token);
        assert.ok(stored?.snapshotRef, `the open lease is not ready in ${dir}`);
        const root = path.dirname(path.dirname(path.dirname(stored.viewDirectory)));
        const db = await openChangeStore(root, path.join(root, 'git'), { ref: stored.snapshotRef });
        // The view as the run left it (the clone gives every file a new inode and ctime).
        const view = path.join(dir, path.relative(stage, stored.viewDirectory));
        const untouched = [];
        for await (const base of db.list(`bases/${token}/files`)) {
          const stat = await fs.lstat(path.join(view, base.path), { bigint: true }).catch(() => null);
          if (stat && !['src/m1/f1.js', 'src/m2/f2.js'].includes(base.path)) untouched.push([base.path, base.identity === `${stat.dev}:${stat.ino}`, base.stamp === stamp(stat)]);
        }
        const published = await runtime.finish({ directory: project, token });
        const receipt = await runtime.executionReceipt({ directory: project, token });
        const files = receipt.files.map((file) => [path.relative(project, file.path), file.before?.sha256 ?? null, file.after?.sha256 ?? null]);
        for (const file of receipt.files) for (const side of [file.before, file.after]) if (side) for await (const _ of side.byteStream) { /* drained */ }
        const bytes = { appended: await fs.readFile(path.join(project, 'src/m1/f1.js'), 'utf8'), added: await fs.readFile(path.join(project, 'src/open/added.js'), 'utf8').catch(() => null),
          deleted: existsSync(path.join(project, 'src/m2/f2.js')) };
        return { untouched, files: published.files, sequence: published.sequence, receipt: files, bytes };
      } finally {
        await runtime.drain();
        await fs.rm(stage, { recursive: true, force: true });
      }
    };
    const reference = await within(publish(row.dirs.reference), 'the product publishing the reference\'s open lease');
    const candidate = await within(publish(row.dirs.candidate), 'the product publishing the native\'s open lease');
    assert.ok(candidate.untouched.length > 20, 'too few untouched view files to check');
    assert.deepEqual(reference.untouched.filter(([, identity, same]) => !identity || !same), [], 'the check itself: the product\'s base rows stamp its view');
    assert.deepEqual(candidate.untouched.filter(([, identity, same]) => !identity || !same), [], `base rows of the native's view that do not stamp the file (${process.platform} ${process.arch})`);
    assert.deepEqual(candidate, reference, `the product publishes the native's lease differently (${process.platform} ${process.arch})`);
  });

  test('revert, redo and file restore: every transaction native from the start and after the JavaScript\'s prefix, under the identifier protocol, and a Revert the native prepared settled by the product', async () => {
    const segment = async (name) => {
      const scenario = SEGMENT_SCENARIOS.find((entry) => entry.name === name);
      return within(dualRun({ workspace, scenario, label: name, implementations: [] }), `recording ${name}`);
    };
    for (const [name, least] of [['segment-revert-refusals', 15], ['segment-revert', 50], ['segment-revert-cancel', 10], ['segment-revert-tree', 10], ['segment-file-restore', 20], ['segment-file-restore-stale', 15]]) {
      const recorded = await segment(name);
      const row = await replay(recorded, 1, `${name}@1`, nativeHooks());
      assert.ok(row.compared >= least, `${name}: the transaction calls were not compared`);
    }
    // After the three confined edits the JavaScript published: every Revert of them native.
    const reverted = await segment('segment-revert');
    const edited = reverted.recording.steps.findIndex((step) => step.op === 'await' && step.labels.includes('third:cleanup'));
    const afterEdits = cutPoints(reverted.recording).find((at) => at > edited);
    await replay(reverted, afterEdits, `segment-revert@${afterEdits}`, nativeHooks());
    // After the removals the JavaScript made: the refusals they cause, native (and, since L3h's second part, the removals at cuts before them).
    const removed = await segment('segment-restore-removed');
    const completed = removed.recording.steps.findIndex((step) => step.op === 'await' && step.labels.includes('removal:complete'));
    const afterRemoval = cutPoints(removed.recording).find((at) => at > completed);
    const during = removed.recording.steps.findIndex((step) => step.op === 'await' && step.labels.includes('removal:commit'));
    const whileRemoving = cutPoints(removed.recording).find((at) => at > during);
    for (const cut of [whileRemoving, afterRemoval]) await replay(removed, cut, `segment-restore-removed@${cut}`, nativeHooks());
    // Cross-reading, native to JavaScript: the product settles the Revert each run left prepared; the transaction,
    // its result and the project files must agree (identifiers the product draws aside).
    const restarted = await segment('segment-revert-restart');
    const row = await replay(restarted, 1, 'segment-revert-restart@1', nativeHooks());
    const open = row.results['open:prepare'];
    assert.ok(open?.id, 'the open Revert was not prepared by the native run');
    const { createSessionMutationRuntime } = await referenceModule('session-mutations.js');
    const storage = decodeValue(restarted.recording.options).directory;
    const settle = async (dir) => {
      const stage = path.join(workspace.dir, 'stage');
      await fs.rm(stage, { recursive: true, force: true });
      cloneDirectory(dir, stage);
      const runtime = createSessionMutationRuntime({ directory: storage, synchronousWalks: true });
      try {
        const project = path.join(stage, 'project');
        const pending = await runtime.pendingTransactions({ directory: project });
        assert.equal(pending.length, 1, `one prepared Revert in ${dir}`);
        const [tx] = pending;
        const reference = { directory: project, transactionID: tx.id };
        await runtime.updateTransaction({ ...reference, expectedPhase: 'prepared', phase: 'stopped', boundaries: tx.targets.map((target) => ({ id: target.id, revert: null })) });
        await runtime.updateTransaction({ ...reference, expectedPhase: 'stopped', phase: 'conversation' });
        const result = await runtime.settleRevert({ ...reference, commit: true });
        const settled = await runtime.transaction(reference);
        const redo = await runtime.prepareRedo({ directory: project, sessionID: 's1' });
        const redone = await runtime.settleRevert({ directory: project, transactionID: redo.id, commit: true });
        const bytes = { first: await fs.readFile(path.join(project, 'src/m0/f0.js'), 'utf8'), second: await fs.readFile(path.join(project, 'src/second.js'), 'utf8').catch(() => null) };
        const { id: _id, ...kept } = settled;
        return { tx: { ...tx, id: tx.id === open.id }, result, settled: kept, redo: { ...redo, id: typeof redo.id }, redone, bytes,
          captured: await runtime.capturedSessionState({ directory: project, sessionID: 's1' }) };
      } finally {
        await runtime.drain();
        await fs.rm(stage, { recursive: true, force: true });
      }
    };
    const reference = await within(settle(row.dirs.reference), 'the product settling the reference\'s open Revert');
    const candidate = await within(settle(row.dirs.candidate), 'the product settling the native\'s open Revert');
    assert.equal(candidate.tx.id, true, 'the product found the native\'s transaction');
    assert.deepEqual(candidate, reference, `the product settles the native's Revert differently (${process.platform} ${process.arch})`);
  });

  test('native admission, removal, continuation and shell families and direct receipts: every call native from the start, removal ownership adopted from a checkpoint, under the identifier protocol', async () => {
    const segment = async (name) => {
      const scenario = SEGMENT_SCENARIOS.find((entry) => entry.name === name);
      return within(dualRun({ workspace, scenario, label: name, implementations: [] }), `recording ${name}`);
    };
    for (const [name, least] of [['segment-native-admission', 50], ['segment-native-removal', 60], ['segment-native-shell', 55], ['segment-direct', 35], ['segment-direct-batch', 10]]) {
      const row = await replay(await segment(name), 1, `${name}@1`, nativeHooks());
      assert.ok(row.compared >= least, `${name}: the native family's calls were not compared`);
    }
    // A checkpoint names the ledger's state tree as the JavaScript's prefix left it (the identifier protocol seeds each
    // generation, and a cut starts one): the adoption is native only from a cut after the checkpoint is written.
    const inherited = await segment('segment-native-inherit');
    await replay(inherited, 1, 'segment-native-inherit@1', nativeHooks());
    // The last cut before the call (a cut stands after an await; the checkpoint's file action between them is replayed).
    const before = (label) => cutPoints(inherited.recording).filter((cut) => cut <= inherited.recording.steps.findIndex((step) => step.op === 'call' && step.label === label)).at(-1);
    const unsettled = await replay(inherited, before('recover-unsettled'), `segment-native-inherit@${before('recover-unsettled')}`, nativeHooks());
    assert.equal(unsettled.results['recover-unsettled'], null, 'a member held by another controller was adopted');
    const adopted = await replay(inherited, before('recover'), `segment-native-inherit@${before('recover')}`, nativeHooks());
    assert.equal(adopted.results.recover, 2, 'the native process did not adopt both intents');
    assert.equal(adopted.results['read-p1-intent']?.ownerID, 'adopter');
  });

  test('crash points on the removal, admission and direct-receipt paths: the native process crashed where the JavaScript crashes leaves the same disk and recovers the same way', async () => {
    const recorded = async (name) => within(dualRun({ workspace, scenario: SEGMENT_SCENARIOS.find((entry) => entry.name === name), label: `${name}-crash-base`, implementations: [] }), `recording the ${name} crash base`);
    await crashPoints(await recorded('segment-native-removal'), 'removal-crash', [
      { label: 'begin-r2', via: 'shim', phase: 'after', nth: 1, why: 'the removal intent and its hold committed, the answer never sent' },
      { label: 'commit', via: 'preload', point: 'owner-lock:after', nth: 1, why: 'holding the owner lock for the commit, beforeCommit not yet called' },
      { label: 'commit', via: 'shim', phase: 'after', nth: 1, why: 'the members\' holds and the committed intent written' },
      { label: 'ack-r3', via: 'shim', phase: 'after', nth: 1, why: 'a member acknowledged (removed, continuations cleared)' },
      { label: 'quiet-begin', via: 'shim', phase: 'after', nth: 1, why: 'a quiet intent from a retention hold committed' },
    ]);
    await crashPoints(await recorded('segment-native-admission'), 'admission-crash', [
      { label: 'hold-a1', via: 'shim', phase: 'after', nth: 1, why: 'a hold committed, its answer never sent' },
      { label: 'recover-transient', via: 'preload', point: 'owner-lock:after', nth: 1, why: 'holding the owner lock for a transient-hold recovery' },
      { label: 'recover-transient', via: 'shim', phase: 'after', nth: 1, why: 'two transient holds released' },
      { label: 'ack-wake', via: 'shim', phase: 'after', nth: 1, why: 'a continuation acknowledged' },
    ]);
    await crashPoints(await recorded('segment-direct'), 'direct-crash', [
      { label: 'finish', via: 'preload', point: 'owner-lock:after', nth: 1, why: 'holding the owner lock for a direct finish batch' },
      { label: 'finish', via: 'shim', phase: 'after', nth: 1, why: 'a direct receipt committed, its answer never sent (a retry answers the same receipt)' },
    ]);
  });

  test('crash points on the lease path: the native process crashed where the JavaScript crashes leaves the same disk and recovers the same way', async () => {
    const base = await within(dualRun({ workspace, scenario: scenarioNamed('smoke'), label: 'lease-crash-base', implementations: [] }), 'recording the lease crash base');
    await crashPoints(base, 'lease-crash', [
      { label: 'edit:finish', via: 'shim', phase: 'after', nth: 1, why: 'intent committed, project file not written' },
      { label: 'edit:finish', via: 'preload', point: 'owner-lock:after', nth: 1, why: 'holding the owner lock' },
      // finish inspects the view's files through mapBounded, each inspection installing a content object through its own
      // .pending-<uuid> temporary; when the first link (or the directory sync before it) is reached, which sibling
      // installs have opened their temporary follows I/O completion (decision D30), in the JavaScript too (seen once on a
      // hosted macOS runner). Those temporaries, named at random and never at rest, are left out; every linked object,
      // ref, commit and ledger file is compared, and the recovery below judges what the ledger makes of the rest.
      { label: 'edit:finish', via: 'preload', point: 'content-object-link:after', nth: 1, why: 'a content object installed, not yet committed', objectsInFlight: true },
      { label: 'edit:finish', via: 'preload', point: 'directory-sync:before', nth: 1, why: 'objects directory sync before the commit that names it', objectsInFlight: true },
      { label: 'edit:finish', via: 'preload', point: 'project-write:after', nth: 1, why: 'project file written, second commit not made' },
      // The view is half copied there: up to eight copies (copyFile, then chmod) are in flight, and which of them
      // completed when the first link lands follows I/O completion (decision D30), in the JavaScript too. Everything but
      // that view is compared; the recovery below judges what the ledger makes of it.
      { label: 'edit:begin', via: 'preload', point: 'project-write:after', nth: 1, why: 'view materialization of the lease', viewInFlight: true },
    ]);
  });

  test('crash points on the revert path: the native process crashed in a Revert\'s prepare and settle and in a redo\'s settle leaves the same disk and recovers the same way', async () => {
    const base = await within(dualRun({ workspace, scenario: scenarioNamed('undo'), label: 'revert-crash-base', implementations: [] }), 'recording the revert crash base');
    await crashPoints(base, 'revert-crash', [
      { label: 'revert-first:prepare', via: 'shim', phase: 'after', nth: 1, why: 'the Revert prepared and committed, its answer never sent' },
      { label: 'revert-first:settle', via: 'preload', point: 'owner-lock:after', nth: 1, why: 'holding the owner lock for the settle' },
      { label: 'revert-first:settle', via: 'shim', phase: 'before', nth: 1, why: 'reconciled, the operations disabled, the intent commit not made' },
      { label: 'revert-first:settle', via: 'shim', phase: 'after', nth: 1, why: 'the Revert\'s intent committed (its result and receipt with it), project files not written' },
      { label: 'revert-first:settle', via: 'preload', point: 'project-write:after', nth: 1, why: 'a reverted file written, the recovery commit not made' },
      { label: 'revert-first:settle', via: 'shim', phase: 'before', nth: 2, why: 'every reverted file written, before the commit that records them' },
      { label: 'redo:settle', via: 'shim', phase: 'after', nth: 1, why: 'the redo\'s intent committed, project files not written' },
    ]);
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
