// The regex engine against V8 in the full suite (package C10): the tracked
// regex vectors regenerated under Electron's Node must equal V8's answers
// today, and the differential (the census's product patterns and the
// classic nested patterns on generated inputs, and a grammar fuzz of 1,500
// random patterns of the subset) must find no probe where the Rust runner
// answers otherwise than V8. Neither reads a product source (the patterns
// come from the tracked census), so no edit under packages/ui can fail it
// (GD11). It needs the release runner (`node scripts/client-conformance/rust-runner.mjs --build`
// or `cargo build --release -p devryan-client-engine-runner`); one child
// process at a time.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { REPOSITORY_ROOT } from './record.mjs';

const RUNNER = path.join(REPOSITORY_ROOT, 'packages', 'native', 'target', 'release', 'client-engine-runner');
const run = (args) => spawnSync(process.execPath, args, { cwd: REPOSITORY_ROOT, encoding: 'utf8', timeout: 14 * 60 * 1000, maxBuffer: 16 * 1024 * 1024 });

test('the regex vectors are what V8 answers, and the Rust regex engine agrees with V8 on the differential and the grammar fuzz', { timeout: 30 * 60 * 1000 }, (t) => {
  const vectors = run([path.join(REPOSITORY_ROOT, 'scripts', 'client-conformance', 'regex-generators.mjs'), '--vectors-check']);
  t.diagnostic(`${vectors.stdout ?? ''}${vectors.stderr ?? ''}`.trim());
  assert.equal(vectors.status, 0, 'the tracked regex vectors are not what V8 answers now (node scripts/client-conformance/regex-generators.mjs --vectors)');
  assert.ok(existsSync(RUNNER), `the release runner is missing at ${path.relative(REPOSITORY_ROOT, RUNNER)} (node scripts/client-conformance/rust-runner.mjs --build)`);
  const differential = run([path.join(REPOSITORY_ROOT, 'scripts', 'client-conformance', 'client-differential.mjs'), '--families=regex', '--calls=20', '--fuzz=1500', '--fuzz-inputs=20', '--seed=11']);
  const said = `${differential.stdout ?? ''}${differential.stderr ?? ''}`.trim();
  t.diagnostic(said);
  assert.equal(differential.status, 0, `the regex differential exited ${differential.status ?? differential.signal}:\n${said.slice(-3000)}`);
});
