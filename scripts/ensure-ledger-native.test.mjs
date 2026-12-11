import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { sourceDigest, writeLedgerProvenance } from './build-ledger-native.mjs';
import { ensurePackagedLedger, ledgerBuildEnvironment, packagedLedgerState } from './ensure-ledger-native.mjs';
import { createTestIsolation } from './test-isolation-guard.mjs';
import { ISOLATION_ROOT_VARIABLE } from './test-isolation-check.mjs';
import { scratchParent } from './qa/run-root.mjs';
import { PACKAGED_LEDGER, WORKSPACE_DIR } from './ledger-native/workspace.mjs';
import { CRATE_DIR, readToolchainFile } from './build-ledger-core.mjs';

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

test('outside a test isolation the build gets the environment unchanged', () => {
  const environment = { HOME: '/home/someone', PATH: '/usr/bin' };
  assert.equal(ledgerBuildEnvironment(environment), environment);
});

// The regression of X2w: a checkout without a built devryan-ledger ran the
// build inside the test isolation, whose private HOME hid rustup's toolchains
// ("Rust <pin> is not installed"). Here a stand-in home holds the pinned
// toolchain, a stand-in rustup resolves it exactly as rustup does
// ($RUSTUP_HOME, else $HOME/.rustup), and the root's build script runs the
// real toolchain lookup of scripts/build-ledger-core.mjs before it writes the
// binary. No Rust is compiled.
test('a missing ledger builds inside a fresh test isolation with the real home\'s toolchain', (t) => {
  const { root, binary } = fixture(t);
  const scripts = path.dirname(fileURLToPath(import.meta.url));
  const toolchain = readToolchainFile(path.resolve(scripts, '..'));
  const parent = scratchParent('test');
  const outside = mkdtempSync(path.join(parent, 'ensure-ledger-home-'));
  t.after(() => rmSync(outside, { recursive: true, force: true }));
  const realHome = path.join(outside, 'home'), bin = path.join(outside, 'bin');
  const toolchainHome = path.join(realHome, '.rustup', 'toolchains', toolchain.channel);
  mkdirSync(path.join(toolchainHome, 'bin'), { recursive: true });
  for (const name of ['cargo', 'rustc', 'rustdoc', 'rustfmt', 'cargo-fmt', 'cargo-clippy', 'clippy-driver']) writeFileSync(path.join(toolchainHome, 'bin', name), '');
  for (const target of toolchain.targets) mkdirSync(path.join(toolchainHome, 'lib', 'rustlib', target, 'lib'), { recursive: true });
  mkdirSync(path.join(realHome, '.cargo'), { recursive: true });
  mkdirSync(bin);
  writeFileSync(path.join(bin, 'rustup'), [
    '#!/bin/sh',
    '# rustup which --toolchain <channel> rustc',
    'home="${RUSTUP_HOME:-$HOME/.rustup}"',
    'if [ -x "$home/toolchains/$3/bin/$4" ] || [ -f "$home/toolchains/$3/bin/$4" ]; then echo "$home/toolchains/$3/bin/$4"; exit 0; fi',
    'echo "error: toolchain \'$3\' is not installed" >&2; exit 1', ''].join('\n'));
  chmodSync(path.join(bin, 'rustup'), 0o755);
  mkdirSync(path.join(root, 'scripts'));
  const module = (name) => JSON.stringify(pathToFileURL(path.join(scripts, name)).href);
  writeFileSync(path.join(root, 'scripts', 'build-ledger-native.mjs'), [
    `import { chmodSync, mkdirSync, writeFileSync } from 'node:fs';`,
    `import path from 'node:path';`,
    `import { locateToolchain } from ${module('build-ledger-core.mjs')};`,
    `import { sourceDigest, writeLedgerProvenance } from ${module('build-ledger-native.mjs')};`,
    `const located = locateToolchain(${JSON.stringify(toolchain)});`,
    `if (process.env.HOME === ${JSON.stringify(realHome)}) throw new Error('the build saw the real HOME');`,
    `const binary = path.join(process.cwd(), ${JSON.stringify(PACKAGED_LEDGER)});`,
    `mkdirSync(path.dirname(binary), { recursive: true });`,
    `writeFileSync(binary, '#!/bin/sh\\n# ' + located.home + '\\n'); chmodSync(binary, 0o755);`,
    `writeLedgerProvenance(binary, { build: 'ledger+' + sourceDigest(process.cwd()), target: process.platform + '-' + process.arch });`, ''].join('\n'));

  const environment = { ...process.env, HOME: realHome, PATH: `${bin}${path.delimiter}${process.env.PATH}` };
  for (const key of [ISOLATION_ROOT_VARIABLE, 'RUSTUP_HOME', 'CARGO_HOME']) delete environment[key];
  const isolation = createTestIsolation({ environment, parent });
  t.after(() => isolation.cleanup());
  assert.notEqual(isolation.env.HOME, realHome);

  // The bare isolated environment is the failure being guarded against.
  const bare = spawnSync(process.execPath, [path.join(root, 'scripts', 'build-ledger-native.mjs')], { cwd: root, env: isolation.env, encoding: 'utf8' });
  assert.notEqual(bare.status, 0);
  assert.match(bare.stderr, new RegExp(`Rust ${toolchain.channel.replaceAll('.', '\\.')} is not installed`));

  const log = [];
  assert.equal(ensurePackagedLedger({ root, environment: isolation.env, log: (line) => log.push(line) }).fresh, true);
  assert.match(log[0], /devryan-ledger is missing/);
  assert.match(readFileSync(binary, 'utf8'), new RegExp(toolchainHome.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')));
  // Only the build's environment names the real homes; the test environment keeps the private one.
  assert.equal(isolation.env.RUSTUP_HOME, undefined);
  assert.deepEqual(
    [ledgerBuildEnvironment(isolation.env).RUSTUP_HOME, ledgerBuildEnvironment(isolation.env).CARGO_HOME, ledgerBuildEnvironment(isolation.env).HOME],
    [path.join(realHome, '.rustup'), path.join(realHome, '.cargo'), isolation.env.HOME]);
  // A value the developer set is kept.
  assert.equal(ledgerBuildEnvironment({ ...isolation.env, RUSTUP_HOME: '/opt/rustup' }).RUSTUP_HOME, '/opt/rustup');
});
