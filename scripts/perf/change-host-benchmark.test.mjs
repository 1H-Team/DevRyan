import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const script = fileURLToPath(new URL('./change-host-benchmark.mjs', import.meta.url));

// The bench loads its helpers by dynamic import, which lint and type-check do
// not follow: a helper removed from its module (referenceRuntime, X2d-4
// review S3) must fail here, not at the first measurement.
test('the bench loads its helpers and parses its options without running', () => {
  const run = spawnSync(process.execPath, [script, '--parent', 'HEAD', '--rounds', '2', '--phases', 'summary,capture', '--arms', 'native', '--dry-run'],
    { encoding: 'utf8', env: { ...process.env, CHANGE_BENCH_CHILD: '' } });
  assert.equal(run.status, 0, run.stderr);
  assert.deepEqual(JSON.parse(run.stdout.trim()), { parent: 'HEAD', rounds: 2, routeWarm: 3, checkouts: 4, paths: 5000, captureWarm: 3,
    infoPaths: 50000, infoWarm: 1, phases: ['summary', 'capture'], arms: ['native'], out: null });
});

test('the bench refuses to start without a parent commit', () => {
  const run = spawnSync(process.execPath, [script, '--dry-run'], { encoding: 'utf8', env: { ...process.env, CHANGE_BENCH_CHILD: '' } });
  assert.equal(run.status, 2);
  assert.match(run.stderr, /usage: change-host-benchmark\.mjs --parent/);
});
