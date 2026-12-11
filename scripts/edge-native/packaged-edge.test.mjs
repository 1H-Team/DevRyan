import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';

import packagedAppConfig from '../packaged-app.config.mjs';
import { PACKAGED_EDGE } from '../ensure-edge-native.mjs';
import { KNOWN_BUILD_OUTPUTS } from '../predict-packaged-app.mjs';
import { PACKAGED_EDGE_RESOURCE, packagedEdgePath, refreshSignedEdgeProvenance } from './packaged-edge.mjs';

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
const cdhash = 'b'.repeat(40);

test('the packaged binary is the one --package writes, unpacked beside the edge module, and the app requires it and its provenance', () => {
  assert.equal(PACKAGED_EDGE_RESOURCE, `app.asar.unpacked/node_modules/@devryan/web/${PACKAGED_EDGE.slice('packages/web/'.length)}`);
  assert.equal(packagedEdgePath('/A/DevRyan.app'), `/A/DevRyan.app/Contents/Resources/${PACKAGED_EDGE_RESOURCE}`);
  const required = new Map(packagedAppConfig.required.map((rule) => [rule.id, rule.path]));
  assert.equal(required.get('edge-native-binary'), PACKAGED_EDGE_RESOURCE);
  assert.equal(required.get('edge-native-provenance'), `${PACKAGED_EDGE_RESOURCE}.json`);
  assert.ok(KNOWN_BUILD_OUTPUTS.includes(PACKAGED_EDGE) && KNOWN_BUILD_OUTPUTS.includes(`${PACKAGED_EDGE}.json`));
});

test('signing rewrites the provenance\'s size and SHA-256 to the signed file\'s and keeps the rest', (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'devryan-packaged-edge-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const binary = path.join(dir, 'devryan-edge');
  writeFileSync(binary, 'unsigned');
  const before = { schemaVersion: 1, binary: 'devryan-edge', sha256: sha256('unsigned'), bytes: 8, build: 'edge+abc', target: 'darwin-arm64',
    toolchain: { channel: '1.99.1' }, command: 'cargo build --release' };
  writeFileSync(`${binary}.json`, JSON.stringify(before));
  writeFileSync(binary, 'signed, and longer');
  const after = refreshSignedEdgeProvenance(binary, { mode: 'adhoc', cdhash });
  assert.deepEqual(after, { ...before, sha256: sha256('signed, and longer'), bytes: 18, signing: { mode: 'adhoc', cdhash } });
  assert.deepEqual(JSON.parse(readFileSync(`${binary}.json`, 'utf8')), after);
  for (const wrong of [{ ...before, binary: 'devryan-ledger' }, { ...before, build: 'ledger+abc' }, { ...before, schemaVersion: 2 }]) {
    writeFileSync(`${binary}.json`, JSON.stringify(wrong));
    assert.throws(() => refreshSignedEdgeProvenance(binary, { mode: 'adhoc', cdhash }), /is not the provenance of a packaged devryan-edge/);
    assert.deepEqual(JSON.parse(readFileSync(`${binary}.json`, 'utf8')), wrong);
  }
  writeFileSync(`${binary}.json`, JSON.stringify(before));
  assert.throws(() => refreshSignedEdgeProvenance(binary, { mode: 'adhoc', cdhash: 'x' }), /no signing identity/);
});
