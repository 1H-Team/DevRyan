import assert from 'node:assert/strict';
import { test } from 'node:test';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { readReleaseManifest } from '../../scripts/release-candidate.mjs';
import { RUNS, SCENARIOS, TEST_VERSION, differences, margin, scenarioOf } from './plan.mjs';
import { feedManifest, refusal } from './run.mjs';

const runner = { GITHUB_ACTIONS: 'true', RUNNER_ENVIRONMENT: 'github-hosted' };

test('it runs on a GitHub-hosted Mac without a DevRyan, and nowhere else', () => {
  const at = values => refusal({ platform: 'darwin', arch: 'arm64', environment: runner, installed: false, ...values });
  assert.equal(at({}), null);
  assert.equal(at({ installed: true }), 'devryan_is_installed_here');
  assert.equal(at({ environment: {} }), 'github_hosted_runner_required');
  assert.equal(at({ environment: { GITHUB_ACTIONS: 'true', RUNNER_ENVIRONMENT: 'self-hosted' } }), 'github_hosted_runner_required');
  assert.equal(at({ arch: 'x64' }), 'macos_arm64_required');
});

test('every run has a case, and every run is in one group', async () => {
  const plan = JSON.parse(await fs.readFile(new URL('./run.json', import.meta.url), 'utf8'));
  assert.deepEqual(Object.values(plan.groups).flat().sort(), Object.keys(RUNS).sort());
  for (const name of Object.keys(RUNS)) assert.ok(SCENARIOS[scenarioOf(name)], name);
  assert.match(plan.baseline.sha256, /^[a-f0-9]{64}$/);
});

test('a run is as predicted only when every part of it is', () => {
  const data = { missing: [], sentinel: 'unchanged', settings: 'kept' };
  const seen = { baseline: '2.0.14', phase: 'rolled-back', installed: '2.0.14', data, after: { electron: { means: 'starts' }, docked: 1 } };
  assert.deepEqual(differences('crash', seen), []);
  assert.equal(differences('crash', { ...seen, phase: 'rollback-blocked' }).length, 1);
  assert.equal(differences('crash', { ...seen, after: { electron: { means: 'starts' }, docked: 2 } }).length, 1);
  assert.equal(differences('crash', { ...seen, data: { ...data, missing: ['settings.json'] } }).length, 1);
  assert.ok(differences('control-crash', seen).length > 1, 'the control has to fail');
  assert.deepEqual(differences('sleep', seen), []);
  const updated = { baseline: '2.0.14', phase: 'complete', installed: TEST_VERSION, data, after: { window: 'first-frame', docked: 1, intentLeft: false, stageLeft: 0, beside: 0 } };
  assert.deepEqual(differences('guard-killed-accepted', { ...updated, wayBack: { means: 'starts', data } }), []);
  assert.ok(differences('sleep', updated).length);
  assert.equal(differences('launcher-killed-early', { ...updated, after: { ...updated.after, intentLeft: true } }).length, 1);
  assert.ok(differences('accept', { baseline: '2.0.14', error: 'stopped early' }).length > 1);
  assert.deepEqual(margin([{ phase: 'launching', at: 1000 }], [{ event: 'accepted', at: 1400 }]), { answeredAfterMs: 400, limitMs: 120_000 });
  assert.equal(margin([], []), null);
});

test('the feed manifest is one the release fixture reads', async () => {
  const folder = await fs.mkdtemp(path.join(os.tmpdir(), 'e3x-test-'));
  try {
    const file = path.join(folder, 'release-manifest.json');
    await fs.writeFile(file, JSON.stringify(feedManifest({ size: 1, sha256: 'a'.repeat(64) })));
    assert.equal((await readReleaseManifest(file)).version, TEST_VERSION);
  } finally { await fs.rm(folder, { recursive: true }); }
});
