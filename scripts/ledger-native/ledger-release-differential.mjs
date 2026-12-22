// Written by the previous release, read by this build (plan package M1-U).
// The previous release (v2.0.14, RELEASE_REFERENCE_COMMIT) kept its mutation
// ledger in JavaScript; this build's native ledger opens the same folders.
// Segment replays (scripts/ledger-dual-run/dual-run-segments.mjs) with that
// release as the reference: it writes a ledger up to a cut, or dies in the
// middle of a Revert, and the native ledger finishes, compared call by call
// and byte by byte with the release finishing its own ledger. Then the way
// back: the native ledger writes, the release reads.
//
// One recording (`segment-release`), and the cuts and crash points where a
// version could be replaced under a user. LEDGER_NATIVE_ODB_EXTENDED (the
// build script's --extended) takes every cut and every crash point, both
// ways. Every scenario of the sweep against the release:
// `LEDGER_REFERENCE_SELECT=release node scripts/ledger-dual-run/dual-run-segment-sweep.mjs --implementation=native-hooks:<path>`.
//
// One known difference, pinned (D25): a file restore's proof is a digest over
// its paths in order, which the release sorts with `localeCompare` and this
// build by code unit. A restore one version prepared and the other must finish
// (names such as `a.txt` and `B.txt` together) is refused as stale and
// cancelled, the files left as they were; Undo then works again. The rows it
// touches must be covered by the rule `path-order` (release-rules.mjs): the
// release itself, with only its comparers changed, does the same byte for byte.
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import process from 'node:process';
import { after, before, describe, test } from 'node:test';

import { createSessionMutationHost } from '../../packages/harness-runtime/lib/session-mutation-host.js';
import { createSessionRevertCoordinator } from '../../packages/harness-runtime/lib/session-revert-coordinator.js';
import { EXTENDED_VARIABLE, LEDGER_HOOKS_VARIABLE, LEDGER_VARIABLE, buildLedgerBinaries } from '../build-ledger-native.mjs';
import { decodeValue } from '../ledger-dual-run/dual-run-codec.mjs';
import { createWorkspace, dualRun, freshStage } from '../ledger-dual-run/dual-run.mjs';
import { productHostArm, runChangesMode } from '../ledger-dual-run/changes-harness.mjs';
import { SEGMENT_SCENARIOS, adoptScenario, crashedLedger, cutPoints, ledgerRules, segmentReplay } from '../ledger-dual-run/dual-run-segments.mjs';
import { provisionLedger } from './host-fixture.mjs';
import { CHANGES_REFERENCE_VARIABLE, LEDGER_REFERENCE_VARIABLE, REFERENCE_SELECT_VARIABLE, referenceModule } from './ledger-reference.mjs';

// This process and its children judge against the release: a checkout of its
// own, not the reference the verify's other files share (read at first use).
process.env[REFERENCE_SELECT_VARIABLE] = 'release';
delete process.env[LEDGER_REFERENCE_VARIABLE];
delete process.env[CHANGES_REFERENCE_VARIABLE];

const extended = process.env[EXTENDED_VARIABLE] === '1';
/** Where the release may die: `gate` points run in the verify, the rest in the extended run. */
const CRASHES = [
  { label: 'again:finish', via: 'shim', phase: 'after', nth: 1, why: 'an edit decided, no project file written' },
  { label: 'again:finish', via: 'preload', point: 'project-write:after', nth: 2, why: 'an edit half written' },
  { label: 'revert:prepare', via: 'shim', phase: 'after', nth: 1, why: 'a Revert prepared' },
  { label: 'revert:conversation', via: 'shim', phase: 'after', nth: 1, why: 'a Revert between the conversation and the files' },
  { label: 'revert:settle', via: 'preload', point: 'owner-lock:after', nth: 1, why: 'holding the owner lock for the settle' },
  { label: 'revert:settle', via: 'shim', phase: 'before', nth: 1, why: 'a Revert decided, not committed' },
  { label: 'revert:settle', via: 'preload', point: 'project-write:after', nth: 2, why: 'a Revert half written', gate: true },
  { label: 'revert:settle', via: 'shim', phase: 'before', nth: 2, why: 'every reverted file written, not recorded' },
  { label: 'redo:prepare', via: 'shim', phase: 'after', nth: 1, why: 'a redo prepared' },
  { label: 'redo:settle', via: 'preload', point: 'project-write:after', nth: 2, why: 'a redo half written' },
  { label: 'restore:prepare', via: 'shim', phase: 'after', nth: 1, why: 'a file restore prepared, its proof stored', pinned: true },
  { label: 'restore:settle', via: 'preload', point: 'project-write:after', nth: 2, why: 'a file restore half written' },
  { label: 'restore-redo:prepare', via: 'shim', phase: 'after', nth: 1, why: 'a file restore\'s redo prepared', pinned: true },
  { label: 'open:claim', via: 'shim', phase: 'after', nth: 1, why: 'a lease claimed, its process lost' },
];

let hooks = process.env[LEDGER_HOOKS_VARIABLE], plain = process.env[LEDGER_VARIABLE];
let dispose = () => {};
let workspace = null, base = null, status = 'failed', crashes = 0;
before(async () => {
  if (!hooks || !plain) ({ binaries: { hooks, plain }, dispose } = buildLedgerBinaries());
  workspace = createWorkspace({ owner: 'ledger-release-differential' });
  base = await dualRun({ workspace, scenario: SEGMENT_SCENARIOS.find(({ name }) => name === 'segment-release'), implementations: [] });
});
after(() => { workspace?.finish(status); dispose(); });

/** The native ledger following the seeded identifier protocol, so the documents it creates compare byte for byte. */
const native = () => ({ name: 'native-hooks', endpoint: { kind: 'process', command: hooks, args: ['--runtime=ledger'] } });
const release = { name: 'release', endpoint: { kind: 'worker' } };
const cuts = () => cutPoints(base.recording);
const answeredAt = (label) => base.recording.steps.findIndex((step) => step.op === 'await' && step.labels.includes(label));
/** Whether a file restore's proof crosses the cut: taken before it, used after it. */
const proofCrosses = (cut) => ['restore', 'restore-redo'].some((label) => cut > answeredAt(`${label}:preview`) && cut <= answeredAt(`${label}:settle`));
/** The first cut after the call `label` answered. */
const cutAfter = (label) => {
  const answered = answeredAt(label);
  assert.ok(answered >= 0, `no call ${label}`);
  return cuts().find((cut) => cut > answered);
};
const failures = [];
const judge = (label, row, pinned) => {
  const text = `${label}: ${row.outcome}, ${row.compared} calls compared, ${row.differences.length} differences\n${row.differences.slice(0, 12).map((difference) => `  ${difference.category} | ${difference.where} | ${JSON.stringify(difference.detail)}`).join('\n')}`;
  process.stdout.write(`# ${text.trimEnd().replaceAll('\n', '\n# ')}\n`);
  if (pinned) { if (row.outcome !== 'intended' || row.rules.join() !== 'path-order') failures.push(`expected to differ by the rule path-order alone, a restore's proof having crossed versions\n${text}`); }
  else if (row.outcome !== 'passed') failures.push(text);
};
const settled = () => { const found = failures.splice(0); assert.equal(found.length, 0, found.join('\n')); };
const replayAt = async (cut, back) => {
  const label = `segment-release@${cut}${back ? ' back' : ''}`;
  judge(label, await segmentReplay({ workspace, recording: base.recording, fixture: base.fixture, cut, label: label.replace(' ', '-'),
    ...(back ? { implementation: release, before: native() } : { implementation: native() }) }), proofCrosses(cut));
};
const replayCrash = async (spec, back) => {
  const what = `${spec.label} ${spec.point ?? `update-ref:${spec.phase}`}#${spec.nth}${back ? ' back' : ''} (${spec.why})`;
  const made = await crashedLedger({ workspace, base, spec, index: crashes += 1, by: back ? native().endpoint : null, probeOf: adoptScenario });
  assert.ok(made.reached, `${what}: not reached`);
  // The recording is the release adopting the crashed ledger; going back, the native ledger that wrote it is the one to agree with.
  judge(what, await segmentReplay({ workspace, recording: made.recorded.recording, fixture: made.recorded.fixture, cut: 1, implementation: native(), label: `release-crash-${crashes}` }), spec.pinned);
};

describe('written by the previous release, read by this build', () => {
  test('a ledger the release wrote, taken over by the native ledger', async () => {
    const chosen = extended ? cuts() : [cutAfter('again:cleanup'), cutAfter('open:claim')];
    for (const cut of chosen) await replayAt(cut, false);
    settled();
  });
  test('a ledger the release died in, recovered by the native ledger', async () => {
    for (const spec of CRASHES.filter(({ gate }) => extended || gate)) await replayCrash(spec, false);
    settled();
  });
  test('pinned (D25): a file restore the release prepared is cancelled by startup recovery, its files untouched, and Undo works again', async () => {
    process.env.DEVRYAN_LEDGER_NATIVE_PATH = await provisionLedger({ dir: path.join(workspace.dir, 'native'), binary: plain });
    const made = await crashedLedger({ workspace, base, spec: CRASHES.find(({ label }) => label === 'restore:prepare'), index: crashes += 1 });
    assert.ok(made.reached);
    const storage = decodeValue(base.recording.options).directory;
    const start = {
      release: async () => { const { createSessionMutationRuntime } = await referenceModule('session-mutations.js'); const runtime = createSessionMutationRuntime({ directory: storage, synchronousWalks: true }); return { runtime, stop: () => runtime.drain() }; },
      native: async () => { const runtime = createSessionMutationHost({ directory: storage }); return { runtime, stop: async () => { await runtime.drain(); await runtime.close(); } }; },
    };
    const recovered = {};
    for (const version of Object.keys(start)) {
      const stage = await freshStage(workspace), directory = path.join(stage, 'project');
      await made.probe.fixture(stage);
      const contents = async () => Object.fromEntries(await Promise.all(['a.txt', 'B.txt', '\u00e9.txt', '_x'].map(async (name) => [name, await fs.readFile(path.join(directory, name), 'utf8')])));
      const { runtime, stop } = await start[version]();
      try {
        const coordinator = createSessionRevertCoordinator({ directory: path.join(stage, 'reverts'), runtime,
          executions: { isConfined: async () => true, cancelAndWait: async ({ sessions }) => ({ terminated: true, sessions }) },
          conversation: { capabilities: async () => ({ conversationOnlyRevert: 1 }), get: async ({ sessionID }) => ({ id: sessionID, directory }) } });
        const before = await contents();
        const recovery = await coordinator.recover({ directory }).then(() => 'recovered', (error) => error.code);
        const after = await contents();
        recovered[version] = { recovery, after };
        assert.deepEqual(await runtime.pendingTransactions({ directory }), []);
        if (version === 'release') { assert.notDeepEqual(after, before); continue; }
        assert.deepEqual(after, before, 'the cancelled restore changed a file');
        assert.equal(await coordinator.recover({ directory }).then(() => 'recovered', (error) => error.code), 'recovered');
        const selection = { directory, sessionID: 's1', revision: 'r1', calls: [{ sessionID: 's1', messageID: 'u2-assistant', callID: 'c2' }] };
        await coordinator.restoreFiles({ ...selection, proof: await runtime.previewFileRestore(selection) });
        assert.deepEqual(await contents(), recovered.release.after, 'Undo again: not the bytes the release restores');
      } finally { await stop(); }
    }
    assert.equal(recovered.release.recovery, 'recovered');
    assert.equal(recovered.native.recovery, 'restore_proof_stale');
  });
  test('the way back: a ledger the native ledger wrote, or died in, taken over by the release', async () => {
    for (const cut of extended ? cuts() : [cutAfter('open:claim')]) await replayAt(cut, true);
    if (extended) for (const spec of CRASHES) await replayCrash(spec, true);
    settled();
  });
  test('the change store, both ways: a turn over names each version orders differently is shown, undone and redone', async () => {
    // S16 of the change-runtime mode, handed over once the turn has been shown (cut 8); extended, every cut.
    const report = await runChangesMode({ workspace, scenarios: ['S16'], suites: ['segments', 'segments-back'], cuts: extended ? undefined : [8],
      implementation: await productHostArm(workspace, hooks), log: (line) => process.stdout.write(`# ${line}\n`) });
    assert.deepEqual(report.rows.filter((row) => row.outcome !== 'passed').map((row) => row.name), []);
    assert.ok(report.rows.length >= 2);
    const { problems } = ledgerRules.finish(extended ? ['path-order'] : []);
    assert.deepEqual(problems, []);
    status = 'passed';
  });
});
