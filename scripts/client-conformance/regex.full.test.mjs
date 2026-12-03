// The regex engine against V8 in the full suite (package C10): the tracked
// regex vectors regenerated under Electron's Node must equal V8's answers
// today. The Rust engine is held to the same vectors per push by
// `regex_vectors.rs` in `node scripts/check-native.mjs`, so together the two
// require the Rust to answer as V8 does on every tracked probe. The wider
// differential and grammar fuzz (`client-differential.mjs --families=regex`)
// need the release runner, which the test lanes do not build; like the
// config-text and plans-store differentials they are run by hand
// (docs/TESTING.md, "Client-engine regular expressions"). This test reads no
// product source (the patterns come from the tracked census), so no edit
// under packages/ui can fail it (GD11).
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { test } from 'node:test';
import { REPOSITORY_ROOT } from './record.mjs';

const run = (args) => spawnSync(process.execPath, args, { cwd: REPOSITORY_ROOT, encoding: 'utf8', timeout: 14 * 60 * 1000, maxBuffer: 16 * 1024 * 1024 });

test('the regex vectors are what V8 answers', { timeout: 30 * 60 * 1000 }, (t) => {
  const vectors = run([path.join(REPOSITORY_ROOT, 'scripts', 'client-conformance', 'regex-generators.mjs'), '--vectors-check']);
  t.diagnostic(`${vectors.stdout ?? ''}${vectors.stderr ?? ''}`.trim());
  assert.equal(vectors.status, 0, 'the tracked regex vectors are not what V8 answers now (node scripts/client-conformance/regex-generators.mjs --vectors)');
});
