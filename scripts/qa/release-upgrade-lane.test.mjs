import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { SUPPORTED_UPGRADE_FLOOR, gradeDataRootMigration, gradeHeldRecovery, gradeReleaseUpgrade, parseReleaseUpgradeArgs, prepareReleaseUpgradeLane, releaseHopAdapter, selectPreviousRelease } from './release-upgrade-lane.mjs';

test('upgrades are supported from v2.0.0; older release hops are refused', () => {
  assert.equal(SUPPORTED_UPGRADE_FLOOR, 'v2.0.0');
  for (const release of ['v2.0.0', 'v2.0.1', 'v3.0.0', 'candidate', 'held-recovery']) assert.equal(releaseHopAdapter(release).statusModule, true);
  for (const release of ['v1.0.12', 'v1.1.16', 'v1.2.21', 'v1.2.22']) assert.throws(() => releaseHopAdapter(release), /older than the supported upgrade floor v2\.0\.0/);
});

test('arguments default to the previous supported release and refuse retired baselines', () => {
  assert.deepEqual(parseReleaseUpgradeArgs(['--candidate-resources', '/a', '--keep-artifacts']), { candidateResources: '/a', chain: null, hopTimeoutMs: 240000, directBaseline: 'previous' });
  assert.deepEqual(parseReleaseUpgradeArgs(['--candidate-resources', '/a', '--direct-baseline', 'v2.0.0']).directBaseline, 'v2.0.0');
  assert.deepEqual(parseReleaseUpgradeArgs(['--candidate-resources', '/a', '--chain', 'v2.0.0,v2.0.1']).chain, ['v2.0.0', 'v2.0.1']);
  for (const argv of [[], ['--candidate-resources', 'relative'], ['--candidate-resources', '/a', '--chain', 'v2.0.0,v2.0.0'],
    ['--candidate-resources', '/a', '--chain', 'main'], ['--candidate-resources', '/a', '--hop-timeout-ms', '10'], ['--other', 'x'],
    ['--candidate-resources', '/a', '--direct-baseline', 'v1.2.21'], ['--candidate-resources', '/a', '--direct-baseline', 'v1.1.16'],
    ['--candidate-resources', '/a', '--chain', 'v1.2.22,v2.0.0'], ['--candidate-resources', '/a', '--direct-baseline', 'latest'],
    ['--candidate-resources', '/a', '--direct-baseline', 'v2.0.0', '--chain', 'v2.0.0']]) {
    assert.throws(() => parseReleaseUpgradeArgs(argv), { code: 'qa_release_upgrade_usage' });
  }
});

test('the previous supported release is the newest published one below the candidate', () => {
  const release = (tagName, extra = {}) => ({ tagName, isDraft: false, isPrerelease: false, ...extra });
  const releases = [release('v2.0.2', { isDraft: true }), release('v2.0.1'), release('v2.0.3', { isPrerelease: true }), release('v2.0.0'), release('v1.2.22'), release('nightly')];
  assert.equal(selectPreviousRelease(releases, '2.0.2'), 'v2.0.1');
  assert.equal(selectPreviousRelease(releases, '2.0.1'), 'v2.0.0');
  assert.equal(selectPreviousRelease(releases, '2.0.0'), 'v2.0.0', 'a dry run of the floor release re-qualifies it');
  assert.equal(selectPreviousRelease([release('v1.2.22')], '2.0.1'), null);
  assert.equal(selectPreviousRelease([release('v1.2.22')], '2.0.0'), null, 'the first floor release has no baseline; the lane records it as skipped');
});

const candidateManifestSha256 = 'c'.repeat(64);
const hops = [
  { release: 'v2.1.9', result: { provisioned: true, ready: true, kept: ['ses_a'], deleted: ['ses_b'] } },
  // A published upgrade that was refused, as 2.1.0 refused 2.0.30 databases, is what users have.
  { release: 'v2.1.10', result: { provisioned: true, ready: false, upgradeFailure: 'bundle_v2_upgrade_compatibility_required', kept: [], deleted: [] } },
];
const candidate = { result: { upgradeFailure: null, ready: true, sessions: ['ses_a'], selected: { artifactManifestSha256: candidateManifestSha256 } } };

test('only the candidate hop must upgrade, become ready and keep history', () => {
  assert.deepEqual(gradeReleaseUpgrade({ hops, candidate, candidateManifestSha256 }), { passed: true, failures: [] });
  const failing = [
    [{ ...candidate.result, upgradeFailure: 'bundle_v2_upgrade_compatibility_required' }, /was refused/],
    [{ ...candidate.result, ready: false }, /did not become ready/],
    [{ ...candidate.result, selected: { artifactManifestSha256: 'd'.repeat(64) } }, /not the selected bundle/],
    [{ ...candidate.result, sessions: [] }, /Sessions lost.*ses_a/],
    [{ ...candidate.result, sessions: ['ses_a', 'ses_b'] }, /Deleted sessions reappeared.*ses_b/],
    [{ ...candidate.result, error: { code: 'bundle_upgrade_required', message: 'refused' } }, /Candidate startup failed/],
  ];
  for (const [result, message] of failing) {
    const grade = gradeReleaseUpgrade({ hops, candidate: { result }, candidateManifestSha256 });
    assert.equal(grade.passed, false); assert.match(grade.failures.join('\n'), message);
  }
  assert.match(gradeReleaseUpgrade({ hops: [{ release: 'v2.1.9', result: { provisioned: false } }], candidate, candidateManifestSha256 }).failures.join('\n'),
    /did not provision/);
});

test('direct baseline requires actual ready history rather than an empty provisioned profile', () => {
  assert.equal(gradeReleaseUpgrade({ hops: [hops[0]], candidate, candidateManifestSha256, directBaseline: true }).passed, true);
  for (const result of [{ provisioned: true, ready: false }, { ...hops[0].result, kept: [] }, { ...hops[0].result, deleted: [] }]) {
    assert.match(gradeReleaseUpgrade({ hops: [{ result }], candidate, candidateManifestSha256, directBaseline: true }).failures.join('\n'), /direct baseline/);
  }
});

test('a held selection starts only the recovery composition and resumes once the hold clears', () => {
  const held = { result: { ready: false, held: { healthStatus: 503, executionRuntime: 'held', bundleState: 'held', reconciliationRequired: true, revision: 4 } } };
  const input = { hops, held, selectionUnchanged: true, selectedRevision: 4, resumed: candidate, candidateManifestSha256 };
  assert.deepEqual(gradeHeldRecovery(input), { passed: true, failures: [] });
  const failing = [
    [{ held: { result: { ...held.result, error: { code: 'bundle_rollback_reconciliation_required', message: 'refused' } } } }, /Held startup failed/],
    [{ held: { result: { ...held.result, held: { ...held.result.held, healthStatus: 200, executionRuntime: 'ready' } } } }, /did not start the recovery composition/],
    [{ held: { result: { ...held.result, held: { ...held.result.held, revision: 5 } } } }, /did not report the held selection/],
    [{ held: { result: { ...held.result, ready: true } } }, /reported a ready runtime/],
    [{ selectionUnchanged: false }, /changed the selection/],
    [{ resumed: { result: { ...candidate.result, sessions: [] } } }, /After the hold cleared: Sessions lost.*ses_a/],
    [{ resumed: { result: { ...candidate.result, ready: false } } }, /After the hold cleared: .*did not become ready/],
  ];
  for (const [override, message] of failing) {
    const grade = gradeHeldRecovery({ ...input, ...override });
    assert.equal(grade.passed, false); assert.match(grade.failures.join('\n'), message);
  }
});

test('data-root grading requires the aged folder to move whole and leave a devryan link', () => {
  const before = { legacy: { kind: 'directory', entries: ['logs', 'release-upgrade-sentinel.json'] }, root: { kind: 'absent' } };
  const after = { legacy: { kind: 'link', target: 'devryan' }, root: { kind: 'directory', entries: ['.devryan-migration.json', 'logs', 'release-upgrade-sentinel.json'] } };
  assert.deepEqual(gradeDataRootMigration({ before, after }), { passed: true, failures: [] });
  const cases = [
    [{ ...before, legacy: { kind: 'absent' } }, after, /no ~\/.config\/openchamber/],
    [{ ...before, root: { kind: 'directory', entries: [] } }, after, /existed before/],
    [before, { ...after, legacy: { kind: 'directory', entries: [] } }, /not a link/],
    [before, { ...after, root: { kind: 'directory', entries: ['logs'] } }, /missing after the move: release-upgrade-sentinel.json/],
  ];
  for (const [b, a, failure] of cases) assert.match(gradeDataRootMigration({ before: b, after: a }).failures.join('\n'), failure);
});

test('data-root grading preserves a profile already migrated by an aging release', () => {
  const before = { legacy: { kind: 'link', target: 'devryan' },
    root: { kind: 'directory', entries: ['.devryan-migration.json', 'logs', 'release-upgrade-sentinel.json'] } };
  assert.deepEqual(gradeDataRootMigration({ before, after: before }), { passed: true, failures: [] });
  const cases = [
    [before, { ...before, legacy: { kind: 'link', target: 'elsewhere' } }, /not a link to devryan/],
    [before, { ...before, root: { kind: 'absent' } }, /not a folder/],
    [before, { ...before, root: { kind: 'directory', entries: ['.devryan-migration.json', 'logs'] } }, /missing after the move: release-upgrade-sentinel.json/],
    [before, { ...before, root: { kind: 'directory', entries: ['logs', 'release-upgrade-sentinel.json'] } }, /missing after the move: .devryan-migration.json/],
    [{ ...before, legacy: { kind: 'link', target: 'elsewhere' } }, before, /without the migration link/],
    [{ ...before, legacy: { kind: 'absent' } }, before, /without the migration link/],
    [{ ...before, root: { kind: 'absent' } }, before, /no ~\/.config\/openchamber/],
  ];
  for (const [b, a, failure] of cases) {
    const grade = gradeDataRootMigration({ before: b, after: a });
    assert.equal(grade.passed, false);
    assert.match(grade.failures.join('\n'), failure);
  }
});


test('aging cannot qualify an empty history or an unclean hop', () => {
  assert.equal(gradeReleaseUpgrade({ hops: [{ result: { provisioned: true, kept: [], deleted: [] } }],
    candidate, candidateManifestSha256 }).passed, false);
  assert.equal(gradeReleaseUpgrade({ hops, candidate: { ...candidate, cleanupErrors: ['Owned process survived'] }, candidateManifestSha256 }).passed, false);
});

// The whole lane with its hops replaced: which tree and runtime each start gets.
async function laneWithFakeHops({ programs = true } = {}) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-upgrade-lane-test-'));
  const write = async (file, text, mode) => { await fs.mkdir(path.dirname(file), { recursive: true }); await fs.writeFile(file, text, { mode }); };
  const candidateSource = path.join(root, 'candidate-tree'), candidateResources = path.join(root, 'candidate-resources');
  const edge = 'server/lib/edge/native/devryan-edge', shipped = `app.asar.unpacked/node_modules/@devryan/web/${edge}`;
  const sha256 = text => createHash('sha256').update(text).digest('hex');
  await write(path.join(candidateSource, 'packages/web/package.json'), '{"name":"@devryan/web"}');
  await write(path.join(candidateSource, 'scripts/packaged-app.config.mjs'), `export default ${JSON.stringify({ required: [{ id: 'edge', path: shipped }, { id: 'edge-provenance', path: `${shipped}.json` }] })};`);
  await write(path.join(candidateResources, 'revert-runtime/darwin-arm64/native-bundle.json'), '{}');
  if (programs) {
    await write(path.join(candidateResources, shipped), 'edge', 0o755);
    await write(path.join(candidateResources, `${shipped}.json`), JSON.stringify({ binary: 'devryan-edge', bytes: 4, sha256: sha256('edge') }));
  }
  const starts = [];
  const hop = async ({ release, source, artifacts, layout, expectHeld }) => {
    const edgeInTree = await fs.readFile(path.join(source, 'packages/web', edge), 'utf8').catch(() => null);
    starts.push({ release, source, artifacts, edgeInTree });
    const config = path.join(layout.home, '.config'), selection = path.join(layout.controlRoot, 'selection.json');
    if (release === 'v2.0.14') return { release, exited: true, cleanupErrors: [], result: { provisioned: true, ready: true, kept: ['ses_a'], deleted: ['ses_b'] } };
    if (release === 'candidate') {
      await fs.rename(path.join(config, 'openchamber'), path.join(config, 'devryan'));
      await fs.symlink('devryan', path.join(config, 'openchamber'));
      await write(selection, JSON.stringify({ revision: 2, reconciliationRequired: false }));
    }
    const reconciliationRequired = JSON.parse(await fs.readFile(selection, 'utf8')).reconciliationRequired;
    assert.equal(reconciliationRequired, expectHeld === true);
    return { release, exited: true, cleanupErrors: [], result: expectHeld
      ? { ready: false, held: { healthStatus: 503, executionRuntime: 'held', bundleState: 'held', reconciliationRequired, revision: 2 } }
      : { ready: true, sessions: ['ses_a'], selected: { artifactManifestSha256: sha256('{}') } } };
  };
  const prepared = await prepareReleaseUpgradeLane({ directBaseline: 'v2.0.14', hopTimeoutMs: 30_000, hop,
    prepareInput: async release => ({ release, source: path.join(root, 'baseline-tree'), artifacts: path.join(root, 'baseline-runtime'), sourceRevision: 'a'.repeat(40), programs: [] }),
    prepareCandidateSource: async () => ({ source: candidateSource, sourceRevision: 'b'.repeat(40) }) });
  return { root, starts, prepared, candidateSource, candidateResources };
}

test('every candidate start, held recovery included, runs the shipped programs in its own tree and never the checkout', async () => {
  const lane = await laneWithFakeHops();
  try {
    const evidence = await lane.prepared.qualify(lane.candidateResources);
    assert.deepEqual(evidence.failures, []);
    assert.equal(evidence.passed, true);
    const runtime = path.join(lane.candidateResources, 'revert-runtime/darwin-arm64');
    assert.deepEqual(lane.starts, [{ release: 'v2.0.14', source: path.join(lane.root, 'baseline-tree'), artifacts: path.join(lane.root, 'baseline-runtime'), edgeInTree: null },
      ...['candidate', 'held-recovery', 'held-cleared'].map(release => ({ release, source: lane.candidateSource, artifacts: runtime, edgeInTree: 'edge' }))]);
    const checkout = fileURLToPath(new URL('../../', import.meta.url));
    assert.ok(lane.starts.every(start => !`${start.source}/`.startsWith(checkout)));
    assert.deepEqual([evidence.candidateInput.sourceRevision, evidence.candidateInput.programs.map(row => row.name)], ['b'.repeat(40), ['devryan-edge']]);
  } finally { await lane.prepared.cleanup(); await fs.rm(lane.root, { recursive: true, force: true }); }
});

test('a candidate installer without a program its tree expects fails before any candidate start', async () => {
  const lane = await laneWithFakeHops({ programs: false });
  try {
    await assert.rejects(lane.prepared.qualify(lane.candidateResources), error => error.qualificationClass === 'product' && /expects devryan-edge.*missing/.test(error.message));
    assert.deepEqual(lane.starts.map(start => start.release), ['v2.0.14']);
  } finally { await lane.prepared.cleanup(); await fs.rm(lane.root, { recursive: true, force: true }); }
});
