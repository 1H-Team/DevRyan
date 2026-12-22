import assert from 'node:assert/strict';
import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { EDGE_CRATE_DIR, EDGE_WORKSPACE_FILES, NATIVE_WORKSPACE_DIR, PACKAGED_EDGE, edgeSourceDigest, ensurePackagedEdge, packagedEdgeState, writeEdgeProvenance } from './ensure-edge-native.mjs';
import { scratchParent } from './qa/run-root.mjs';
import { edgeEligibility } from '../packages/web/server/lib/edge/native-edge.js';

// A repository of the edge's source files and a stand-in binary: no Rust is built here.
const fixture = (t) => {
  const parent = scratchParent('test');
  mkdirSync(parent, { recursive: true });
  const root = mkdtempSync(path.join(parent, 'ensure-edge-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  for (const file of [...EDGE_WORKSPACE_FILES.map((name) => path.join(NATIVE_WORKSPACE_DIR, name)), path.join(EDGE_CRATE_DIR, 'src', 'main.rs')]) {
    mkdirSync(path.dirname(path.join(root, file)), { recursive: true });
    writeFileSync(path.join(root, file), `// ${file}\n`);
  }
  const binary = path.join(root, PACKAGED_EDGE);
  const build = (target = root) => {
    mkdirSync(path.dirname(binary), { recursive: true });
    writeFileSync(binary, `#!/bin/sh\n# ${edgeSourceDigest(target)}\n`);
    chmodSync(binary, 0o755);
    writeEdgeProvenance(binary, { build: `edge+${edgeSourceDigest(target)}`, target: `${process.platform}-${process.arch}` });
  };
  return { root, binary, build };
};

test('fresh only when the binary, its provenance and the sources agree', (t) => {
  const { root, binary, build } = fixture(t);
  assert.deepEqual(packagedEdgeState(root), { fresh: false, reason: 'missing' });
  build();
  assert.equal(packagedEdgeState(root).fresh, true);
  assert.deepEqual(packagedEdgeState(root, { arch: 'other' }), { fresh: false, reason: 'target' });
  // A changed crate file, workspace lock or toolchain pin is a different build.
  for (const file of [path.join(EDGE_CRATE_DIR, 'src', 'main.rs'), path.join(NATIVE_WORKSPACE_DIR, 'Cargo.lock'), path.join(NATIVE_WORKSPACE_DIR, 'rust-toolchain.toml')]) {
    writeFileSync(path.join(root, file), '// changed\n');
    assert.deepEqual(packagedEdgeState(root), { fresh: false, reason: 'sources' });
    build();
  }
  // A crate's target directory is not a source.
  mkdirSync(path.join(root, EDGE_CRATE_DIR, 'target'), { recursive: true });
  writeFileSync(path.join(root, EDGE_CRATE_DIR, 'target', 'x'), 'x');
  assert.equal(packagedEdgeState(root).fresh, true);
  writeFileSync(binary, '#!/bin/sh\n# altered\n');
  assert.deepEqual(packagedEdgeState(root), { fresh: false, reason: 'hash' });
  build();
  writeFileSync(`${binary}.json`, '{"schemaVersion":1}');
  assert.deepEqual(packagedEdgeState(root), { fresh: false, reason: 'provenance' });
});

test('ensurePackagedEdge builds a missing or stale binary once and never a fresh one', (t) => {
  const { root, build } = fixture(t);
  const builds = [], log = [];
  assert.equal(ensurePackagedEdge({ root, build: (target) => { builds.push(target); build(target); }, log: (line) => log.push(line) }).fresh, true);
  assert.deepEqual(builds, [root]);
  assert.match(log[0], /devryan-edge is missing: building it/);
  ensurePackagedEdge({ root, build: () => { throw new Error('a fresh edge was rebuilt'); }, log: () => {} });
  writeFileSync(path.join(root, EDGE_CRATE_DIR, 'src', 'main.rs'), '// changed\n');
  assert.throws(() => ensurePackagedEdge({ root, build: () => {}, log: () => {} }), /still not fresh after its build \(sources\)/);
  assert.throws(() => ensurePackagedEdge({ root, platform: 'win32', build: () => {}, log: () => {} }), /macOS and Linux only/);
});

test('the server refuses a binary its provenance does not describe', (t) => {
  const { binary, build } = fixture(t);
  assert.deepEqual(edgeEligibility(binary), { ok: false, code: 'edge_native_missing' });
  build();
  assert.equal(edgeEligibility(binary).ok, true);
  assert.deepEqual(edgeEligibility(binary, { platform: 'win32' }), { ok: false, code: 'edge_native_platform' });
  chmodSync(binary, 0o644);
  assert.deepEqual(edgeEligibility(binary), { ok: false, code: 'edge_native_missing' });
  chmodSync(binary, 0o755);
  writeFileSync(`${binary}.json`, JSON.stringify({ schemaVersion: 1, binary: 'devryan-edge', sha256: 'x', bytes: 1, build: 'ledger+x' }));
  assert.deepEqual(edgeEligibility(binary), { ok: false, code: 'edge_native_provenance' });
  build();
  writeFileSync(binary, '#!/bin/sh\n# signed later\n');
  assert.deepEqual(edgeEligibility(binary), { ok: false, code: 'edge_native_hash' });
});
