import assert from 'node:assert/strict';
import { test } from 'node:test';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { readReleaseManifest } from '../../scripts/release-candidate.mjs';
import { CASES } from './bundle.mjs';
import { EXPECTED, RUNS, TEST_VERSION, differences, margin } from './plan.mjs';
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

test('every case has a prediction and every run a case', async () => {
  assert.deepEqual(Object.keys(EXPECTED).sort(), [...CASES].sort());
  for (const run of Object.values(RUNS)) assert.ok(EXPECTED[run.scenario]);
  const plan = JSON.parse(await fs.readFile(new URL('./run.json', import.meta.url), 'utf8'));
  for (const name of plan.runs) assert.ok(RUNS[name], name);
  assert.match(plan.baseline.sha256, /^[a-f0-9]{64}$/);
});

test('a run is as predicted only when every part of it is', () => {
  const seen = { baseline: '2.0.14', phase: 'rollback-blocked', installed: TEST_VERSION, data: { missing: [], sentinel: 'unchanged', settings: 'kept' }, after: {},
    wayBack: { means: 'exits without a window', data: { missing: [] } }, remedy: { means: 'starts' } };
  assert.deepEqual(differences('crash', seen), []);
  assert.equal(differences('crash', { ...seen, phase: 'rolled-back' }).length, 1);
  assert.equal(differences('crash', { ...seen, wayBack: { means: 'starts', data: { missing: [] } } }).length, 1);
  assert.equal(differences('crash', { ...seen, data: { missing: ['settings.json'], sentinel: 'unchanged', settings: 'kept' } }).length, 1);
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
