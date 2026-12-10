import assert from 'node:assert/strict';
import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { sourceDigest, writeLedgerProvenance } from './build-ledger-native.mjs';
import { ensurePackagedLedger, packagedLedgerState } from './ensure-ledger-native.mjs';
import { scratchParent } from './qa/run-root.mjs';
import { PACKAGED_LEDGER, WORKSPACE_DIR } from './ledger-native/workspace.mjs';
import { CRATE_DIR } from './build-ledger-core.mjs';

// A repository of two source files and a stand-in binary: no Rust is built here.
const fixture = (t) => {
  const parent = scratchParent('test');
  mkdirSync(parent, { recursive: true });
  const root = mkdtempSync(path.join(parent, 'ensure-ledger-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  for (const [directory, file] of [[WORKSPACE_DIR, 'Cargo.toml'], [CRATE_DIR, 'src/lib.rs']]) {
    mkdirSync(path.dirname(path.join(root, directory, file)), { recursive: true });
    writeFileSync(path.join(root, directory, file), `// ${file}\n`);
  }
  const binary = path.join(root, PACKAGED_LEDGER);
  const build = (target = root) => {
    mkdirSync(path.dirname(binary), { recursive: true });
    writeFileSync(binary, `#!/bin/sh\n# ${sourceDigest(target)}\n`);
    chmodSync(binary, 0o755);
    writeLedgerProvenance(binary, { build: `ledger+${sourceDigest(target)}`, target: `${process.platform}-${process.arch}` });
  };
  return { root, binary, build };
};

test('fresh only when the binary, its provenance and the sources agree', (t) => {
  const { root, binary, build } = fixture(t);
  assert.deepEqual(packagedLedgerState(root), { fresh: false, reason: 'missing' });
  build();
  assert.equal(packagedLedgerState(root).fresh, true);
  assert.deepEqual(packagedLedgerState(root, { arch: 'other' }), { fresh: false, reason: 'target' });
  // A changed source makes it stale; so does a binary that is not the one its provenance names.
  writeFileSync(path.join(root, CRATE_DIR, 'src/lib.rs'), '// changed\n');
  assert.deepEqual(packagedLedgerState(root), { fresh: false, reason: 'sources' });
  build();
  writeFileSync(binary, '#!/bin/sh\n# replaced\n');
  assert.deepEqual(packagedLedgerState(root), { fresh: false, reason: 'hash' });
  writeFileSync(`${binary}.json`, '{');
  assert.deepEqual(packagedLedgerState(root), { fresh: false, reason: 'provenance' });
  build();
  chmodSync(binary, 0o644);
  assert.deepEqual(packagedLedgerState(root), { fresh: false, reason: 'missing' });
});

test('builds only when stale, and fails when the build leaves it stale', (t) => {
  const { root, build } = fixture(t);
  const builds = [], log = [];
  assert.equal(ensurePackagedLedger({ root, build: (target) => { builds.push(target); build(target); }, log: (line) => log.push(line) }).fresh, true);
  assert.deepEqual(builds, [root]);
  assert.match(log[0], /devryan-ledger is missing: building it with node scripts\/build-ledger-native\.mjs --package/);
  // Fresh: no build at all.
  ensurePackagedLedger({ root, build: () => { throw new Error('a fresh ledger was rebuilt'); }, log: () => {} });
  writeFileSync(path.join(root, WORKSPACE_DIR, 'Cargo.toml'), '# changed\n');
  assert.throws(() => ensurePackagedLedger({ root, build: () => {}, log: () => {} }), /still not fresh after its build \(sources\)/);
  assert.throws(() => ensurePackagedLedger({ root, platform: 'win32', build: () => {}, log: () => {} }), /macOS and Linux only/);
});
