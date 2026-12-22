// The ledger core's contract with no Rust toolchain: a crate with no
// dependencies, vectors that are the reference's answers and what Electron's
// Node writes, and the build script's toolchain lookup. `--verify` (CI and
// fast validate, with Rust) runs fmt, clippy and cargo test.
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, describe, test } from 'node:test';

import { VECTORS_FILE, parseVectors, vectorCases, vectorHeader } from '../packages/harness-runtime/native/ledger-core/tests/generate-vectors.mjs';
import { LEDGER_DIFF_REFERENCE_COMMIT } from './perf/ledger-diff-reference.mjs';
import { BASE64_TRACKED } from '../packages/harness-runtime/native/ledger-core/tests/generate-base64.mjs';
import { JSON_TRACKED } from '../packages/harness-runtime/native/ledger-core/tests/generate-json.mjs';
import { NUMBERS_TRACKED } from '../packages/harness-runtime/native/ledger-core/tests/generate-numbers.mjs';
import { SORT_TRACKED } from '../packages/harness-runtime/native/ledger-core/tests/generate-sort.mjs';
import { STRINGS_TRACKED } from '../packages/harness-runtime/native/ledger-core/tests/generate-strings.mjs';
import { stripRuntime } from '../packages/harness-runtime/native/ledger-core/tests/vector-tools.mjs';
import { COMMITS_FILE, COMMITS_TRACKED, TREES_FILE, TREES_TRACKED } from '../packages/harness-runtime/native/ledger-core/tests/generate-trees.mjs';
import { KEYS_FILE, KEYS_TRACKED } from '../packages/harness-runtime/native/ledger-core/tests/generate-keys.mjs';
import { TEXT_FILE, TEXT_TRACKED } from '../packages/harness-runtime/native/ledger-core/tests/generate-text.mjs';
import { electronNodeCall } from './ledger-native/reference-runtime.mjs';
import { CRATE_DIR, ancestorCargoConfigs, installCommand, ledgerCoreCrateFiles, locateToolchain, main, readToolchainFile, repositoryRoot } from './build-ledger-core.mjs';

const read = (file) => readFileSync(path.join(repositoryRoot, file));
const toolchain = readToolchainFile();
const scratch = [];
after(() => { for (const directory of scratch) rmSync(directory, { recursive: true, force: true }); });

describe('ledger core contract', () => {
  test('the crate has no dependencies of any kind', () => {
    const manifest = read(`${CRATE_DIR}/Cargo.toml`).toString('utf8');
    const sections = [...manifest.matchAll(/^\[([^\]]+)\]\s*$/gm)].map((match) => match[1]);
    assert.ok(sections.includes('dependencies'));
    for (const section of sections.filter((name) => /(?:^|[.])(?:dev-|build-)?dependencies(?:\.|$)/.test(name) || name.startsWith('target.') || name === 'patch' || name.startsWith('patch.') || name === 'replace')) {
      const body = manifest.split(`[${section}]`)[1].split(/^\[/m)[0];
      assert.equal(body.replace(/#.*$/gm, '').trim(), '', `[${section}] must stay empty`);
    }
    const lock = read(`${CRATE_DIR}/Cargo.lock`).toString('utf8');
    assert.deepEqual([...lock.matchAll(/^name = "([^"]+)"$/gm)].map((match) => match[1]), ['ledger-core'], 'Cargo.lock holds only the crate itself');
  });

  test('the committed vectors are the reference commit\'s answers for the generator\'s cases', () => {
    const text = readFileSync(VECTORS_FILE, 'utf8');
    assert.deepEqual(text.split('\n').slice(0, 2), vectorHeader(LEDGER_DIFF_REFERENCE_COMMIT));
    assert.deepEqual(parseVectors(text).map(({ name, budget, before, after }) => ({ name, budget, before, after })), vectorCases(),
      `${path.relative(repositoryRoot, VECTORS_FILE)} does not hold the generator's cases`);
    // The answers are frozen at the reference commit: cargo test (tests/vectors.rs) holds the Rust to them, and
    // `node ${CRATE_DIR}/tests/generate-vectors.mjs --check` (by hand) regenerates them from a checkout of that commit.
  });

  // The JavaScript-semantics vectors record what Electron's Node does, the
  // runtime the ledger's JavaScript ran in and the one the Rust reproduces:
  // each file is rendered there in a child process, never under the Node
  // running this test (CI's floats; Node 26.15 decodes malformed base64
  // further). A stale file, or an Electron whose JSON, number layout or base64
  // differs from the one that wrote them, fails here (the runtime header line
  // is ignored); a missing Electron binary fails loudly.
  test('the JavaScript-semantics vectors are what Electron\'s Node writes', () => {
    const generators = [['json.tsv', 'renderJson', JSON_TRACKED, 'generate-json.mjs'], ['numbers.tsv', 'renderNumbers', NUMBERS_TRACKED, 'generate-numbers.mjs'],
      ['strings.tsv', 'renderStrings', STRINGS_TRACKED, 'generate-strings.mjs'], ['sort.tsv', 'renderSort', SORT_TRACKED, 'generate-sort.mjs'],
      ['base64.tsv', 'renderBase64', BASE64_TRACKED, 'generate-base64.mjs']];
    // The files are long: a failure names the first line that differs, not the whole text.
    const sameText = (tracked, rendered, message) => {
      if (tracked === rendered) return;
      const [trackedLines, renderedLines] = [tracked.split('\n'), rendered.split('\n')];
      const at = trackedLines.findIndex((line, index) => line !== renderedLines[index]);
      const line = at === -1 ? trackedLines.length : at;
      assert.fail(`${message}\nfirst difference at line ${line + 1} (${process.platform} ${process.arch}):\n  tracked:  ${JSON.stringify(trackedLines[line] ?? null)}\n  rendered: ${JSON.stringify(renderedLines[line] ?? null)}`);
    };
    for (const [file, render, count, generator] of generators) {
      const { value, runtime } = electronNodeCall(path.join(repositoryRoot, CRATE_DIR, 'tests', generator), render, [count]);
      sameText(stripRuntime(read(`${CRATE_DIR}/tests/${file}`).toString('utf8')), stripRuntime(value),
        `${CRATE_DIR}/tests/${file} is not what ${runtime.description} writes: node ${CRATE_DIR}/tests/${generator}`);
    }
  });

  // The codec vectors record what today's JavaScript does (trees, commits,
  // keys and pages, the text engine) under Electron's Node, rendered there in
  // a child process as above: a change to that JavaScript, or an Electron
  // that behaves differently, fails here. Git, the trees' second oracle, is
  // consulted only when the vectors are written (generate-trees.mjs).
  test('the codec vectors are what today\'s JavaScript writes under Electron\'s Node', () => {
    const generators = [[TREES_FILE, 'renderTrees', [TREES_TRACKED, { oracle: false }], 'generate-trees.mjs'], [COMMITS_FILE, 'renderCommits', [COMMITS_TRACKED], 'generate-trees.mjs'],
      [KEYS_FILE, 'renderKeys', [KEYS_TRACKED], 'generate-keys.mjs'], [TEXT_FILE, 'renderText', [TEXT_TRACKED], 'generate-text.mjs']];
    for (const [file, render, args, generator] of generators) {
      const { value, runtime } = electronNodeCall(path.join(repositoryRoot, CRATE_DIR, 'tests', generator), render, args);
      assert.equal(stripRuntime(read(`${CRATE_DIR}/tests/${file}`).toString('utf8')), stripRuntime(value),
        `${CRATE_DIR}/tests/${file} is not what today's JavaScript writes under ${runtime.description}: node ${CRATE_DIR}/tests/${generator}`);
    }
  });
});

describe('ledger core build script', () => {
  test('a missing toolchain, component or target fails with the command that installs it', () => {
    const install = installCommand(toolchain);
    assert.equal(install, `rustup toolchain install ${toolchain.channel} --profile minimal --component rustfmt,clippy --target wasm32-unknown-unknown`);
    const calls = [];
    const missing = (args, options) => { calls.push({ args, auto: options.env.RUSTUP_AUTO_INSTALL }); return { status: 1, stdout: '', stderr: 'not installed' }; };
    assert.throws(() => locateToolchain(toolchain, { run: (command, args, options) => missing(args, options) }),
      (error) => error.message.includes(`Rust ${toolchain.channel} is not installed`) && error.message.includes(install));
    assert.deepEqual(calls, [{ args: ['which', '--toolchain', toolchain.channel, 'rustc'], auto: '0' }]);
    assert.throws(() => locateToolchain(toolchain, { run: () => ({ error: Object.assign(new Error('spawn rustup ENOENT'), { code: 'ENOENT' }) }) }),
      (error) => error.message.includes('rustup is not installed') && error.message.includes(install));
    // A toolchain directory without clippy and without the WebAssembly target.
    const home = mkdtempSync(path.join(os.tmpdir(), 'ledger-core-toolchain-'));
    scratch.push(home);
    mkdirSync(path.join(home, 'bin'));
    for (const name of ['cargo', 'rustc', 'rustdoc', 'rustfmt', 'cargo-fmt']) writeFileSync(path.join(home, 'bin', name), '');
    assert.throws(() => locateToolchain(toolchain, { run: () => ({ status: 0, stdout: `${path.join(home, 'bin', 'rustc')}\n` }) }),
      (error) => error.message.includes('cargo-clippy, clippy-driver, the wasm32-unknown-unknown target') && error.message.includes(install));
    for (const name of ['cargo-clippy', 'clippy-driver']) writeFileSync(path.join(home, 'bin', name), '');
    mkdirSync(path.join(home, 'lib', 'rustlib', 'wasm32-unknown-unknown', 'lib'), { recursive: true });
    assert.deepEqual(locateToolchain(toolchain, { run: () => ({ status: 0, stdout: `${path.join(home, 'bin', 'rustc')}\n` }) }), { bin: path.join(home, 'bin'), home });
  });

  test('the build copy takes every crate file but target/, and refuses Cargo configuration above it', () => {
    const root = mkdtempSync(path.join(os.tmpdir(), 'ledger-core-crate-'));
    scratch.push(root);
    const crate = path.join(root, CRATE_DIR);
    for (const file of ['Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'src/lib.rs', 'tests/vectors.rs', '.gitignore', 'target/debug/x']) {
      mkdirSync(path.dirname(path.join(crate, file)), { recursive: true });
      writeFileSync(path.join(crate, file), file);
    }
    assert.deepEqual(ledgerCoreCrateFiles(root), ['.gitignore', 'Cargo.lock', 'Cargo.toml', 'rust-toolchain.toml', 'src/lib.rs', 'tests/vectors.rs']);
    assert.deepEqual(ancestorCargoConfigs(crate), []);
    mkdirSync(path.join(root, 'packages', '.cargo'));
    writeFileSync(path.join(root, 'packages', '.cargo', 'config.toml'), '[build]\n');
    assert.deepEqual(ancestorCargoConfigs(crate), [path.join(root, 'packages', '.cargo', 'config.toml')]);
  });

  test('the toolchain file pins an exact release with what the checks use', () => {
    assert.match(toolchain.channel, /^\d+\.\d+\.\d+$/);
    assert.deepEqual([...toolchain.components].sort(), ['clippy', 'rustfmt']);
    // packages/native's WebAssembly crates share the pin (scripts/check-native.test.mjs).
    assert.deepEqual(toolchain.targets, ['wasm32-unknown-unknown']);
  });

  test('refuses an unknown argument, or none, before checking anything', () => {
    assert.throws(() => main(['--chek']), /Unknown argument: --chek/);
    assert.throws(() => main(['--check']), /Unknown argument: --check/);
    assert.throws(() => main([]), /Nothing to do: use --verify/);
  });
});
