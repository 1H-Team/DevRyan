import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';

import packagedAppConfig from '../packaged-app.config.mjs';
import { PACKAGED_LEDGER } from './workspace.mjs';
import { PACKAGED_LEDGER_RESOURCE, packagedLedgerPath, parseCodesignIdentity, refreshSignedLedgerProvenance } from './packaged-ledger.mjs';

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
const cdhash = 'a'.repeat(40);

test('the packaged binary is the one --package writes, unpacked beside the host module, and the app requires it and its provenance', () => {
  assert.equal(PACKAGED_LEDGER_RESOURCE, `app.asar.unpacked/node_modules/@devryan/harness-runtime/${PACKAGED_LEDGER.slice('packages/harness-runtime/'.length)}`);
  assert.equal(packagedLedgerPath('/A/DevRyan.app'), `/A/DevRyan.app/Contents/Resources/${PACKAGED_LEDGER_RESOURCE}`);
  const required = new Map(packagedAppConfig.required.map((rule) => [rule.id, rule.path]));
  assert.equal(required.get('ledger-native-binary'), PACKAGED_LEDGER_RESOURCE);
  assert.equal(required.get('ledger-native-provenance'), `${PACKAGED_LEDGER_RESOURCE}.json`);
});

test('signing rewrites the provenance\'s size and SHA-256 to the signed file\'s and keeps the rest', (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'devryan-packaged-ledger-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const binary = path.join(dir, 'devryan-ledger');
  writeFileSync(binary, 'unsigned');
  const before = { schemaVersion: 1, binary: 'devryan-ledger', sha256: sha256('unsigned'), bytes: 8, protocol: 1, build: 'ledger+abc', target: 'darwin-arm64',
    toolchain: { channel: '1.99.1' }, command: 'cargo build --release' };
  writeFileSync(`${binary}.json`, JSON.stringify(before));
  writeFileSync(binary, 'signed, and longer');
  const after = refreshSignedLedgerProvenance(binary, { mode: 'adhoc', cdhash });
  assert.deepEqual(after, { ...before, sha256: sha256('signed, and longer'), bytes: 18, signing: { mode: 'adhoc', cdhash } });
  assert.deepEqual(JSON.parse(readFileSync(`${binary}.json`, 'utf8')), after);
  // Not a packaged ledger's provenance, or no signature: refused, the file untouched.
  for (const wrong of [{ ...before, binary: 'other' }, { ...before, build: 'ledger-hooks' }, { ...before, schemaVersion: 2 }]) {
    writeFileSync(`${binary}.json`, JSON.stringify(wrong));
    assert.throws(() => refreshSignedLedgerProvenance(binary, { mode: 'adhoc', cdhash }), /is not the provenance of a packaged devryan-ledger/);
    assert.deepEqual(JSON.parse(readFileSync(`${binary}.json`, 'utf8')), wrong);
  }
  writeFileSync(`${binary}.json`, JSON.stringify(before));
  assert.throws(() => refreshSignedLedgerProvenance(binary, { mode: 'adhoc', cdhash: undefined }), /no signing identity/);
});

test('the codesign identity: ad hoc without a team, release with one', () => {
  assert.deepEqual(parseCodesignIdentity(`Executable=/x\nCDHash=${cdhash}\nSignature=adhoc\nTeamIdentifier=not set\n`), { mode: 'adhoc', cdhash });
  assert.deepEqual(parseCodesignIdentity(`CDHash=${cdhash}\nTeamIdentifier=ABCDE12345\n`), { mode: 'release', cdhash });
});
