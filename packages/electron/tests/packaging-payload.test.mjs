import assert from 'node:assert/strict';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import { test } from 'node:test';

const { build } = JSON.parse(fs.readFileSync(new URL('../package.json', import.meta.url), 'utf8'));
const runtimeCopy = (resources) => resources.find((resource) => resource.from === '../web/runtime');

test('the native runtime ships once, as the revert-runtime resource', () => {
  // The packaged server resolves executables from Resources/revert-runtime only
  // (packages/web/server/lib/opencode/execution-artifacts.js). A second copy inside
  // app.asar.unpacked added ~470 MB installed and ~165 MB to the DMG.
  for (const platform of ['darwin', 'win32', 'linux']) {
    assert.ok(build.files.includes(`!node_modules/@devryan/web/runtime/${platform}-*{,/**}`), platform);
  }
  // reviewed-inputs are build inputs of that runtime (the ast-grep input alone is ~49 MB).
  assert.ok(build.files.includes('!node_modules/@devryan/web/runtime/reviewed-inputs{,/**}'));
  assert.equal(runtimeCopy(build.mac.extraResources)?.to, 'revert-runtime');
  // No Windows target is built (the Windows preview was deleted).
  assert.equal(build.win, undefined);
  assert.equal(build.nsis, undefined);
});

test('the web package stays unpacked without the runtime forcing it', () => {
  assert.ok(build.asarUnpack.includes('node_modules/@devryan/web/**'));
});

test('the app ships no duplicate web build, source maps, tests, sources or Linux prebuilds', () => {
  // main.mjs serves Resources/web-dist only (DEVRYAN_DIST_DIR); nothing in the app
  // loads .ts: Electron's Node refuses type stripping under node_modules, Bun cannot
  // read inside app.asar and the runtime-host sources are compiled into revert-runtime.
  for (const pattern of ['!node_modules/@devryan/web/dist{,/**}', '!**/*.map', '!**/*.{test,spec}.*', '!**/__tests__{,/**}', '!**/*.{ts,tsx,mts,cts}']) {
    assert.ok(build.files.includes(pattern), pattern);
  }
  // Native modules load their compiled .node; no Linux or Windows app is built.
  for (const pattern of ['!**/*.{c,cc,cpp,h,hpp}', '!**/build/Release/obj{,/**}', '!**/prebuilds/linux-*{,/**}',
    // Rust sources never ship; the ledger core runs as its built WebAssembly module.
    '!**/*.rs', '!**/{Cargo.toml,Cargo.lock,rust-toolchain,rust-toolchain.toml}', '!node_modules/@devryan/harness-runtime/native/ledger-core{,/**}',
    '!node_modules/@devryan/harness-runtime/native/ledger{,/**}']) {
    assert.ok(build.files.includes(pattern), pattern);
  }
  // A platform `files` list makes electron-builder prepend `**/*`, which packs this
  // whole package directory (tests, scripts, a second web-dist) into app.asar.
  assert.equal(build.mac.files, undefined);
  assert.ok(build.extraResources.some((resource) => resource.from === 'resources/web-dist' && resource.to === 'web-dist'));
});

// The shell's dependencies install every macOS arch and some Windows prebuilds.
const PLATFORM_NATIVES = [
  'node_modules/@cursor/sdk-darwin-arm64/bin/rg',
  'node_modules/@cursor/sdk-darwin-x64/bin/rg',
  'node_modules/@ff-labs/fff-bin-darwin-arm64/fff',
  'node_modules/@ff-labs/fff-bin-darwin-x64/fff',
  'node_modules/@lydell/node-pty-darwin-arm64/prebuilds/darwin-arm64/pty.node',
  'node_modules/@lydell/node-pty-darwin-x64/prebuilds/darwin-x64/pty.node',
  'node_modules/node-pty/bin/darwin-arm64-145/node-pty.node',
  'node_modules/node-pty/bin/darwin-x64-145/node-pty.node',
  'node_modules/node-pty/bin/win32-x64-145/node-pty.node',
  'node_modules/node-pty/prebuilds/darwin-arm64/pty.node',
  'node_modules/node-pty/prebuilds/darwin-x64/pty.node',
  'node_modules/node-pty/prebuilds/win32-arm64/pty.node',
  'node_modules/node-pty/prebuilds/win32-x64/pty.node',
  'node_modules/tree-sitter-bash/prebuilds/win32-x64/tree-sitter-bash.node',
];
const RUNTIME_FILES = [
  'node_modules/node-pty/build/Release/pty.node',
  'node_modules/node-pty/lib/windowsPtyAgent.js',
  'node_modules/@cursor/sdk/dist/darwin-sandbox.js',
  'node_modules/@devryan/web/server/lib/win32-paths.js',
];

/** Paths electron-builder's own node-module matcher keeps for a target. */
const packedFor = (os, arch, files = [...PLATFORM_NATIVES, ...RUNTIME_FILES]) => {
  const builderRequire = createRequire(createRequire(import.meta.url).resolve('electron-builder'));
  const { FileMatcher } = builderRequire('app-builder-lib/out/fileMatcher.js');
  const { expandMacro } = builderRequire('app-builder-lib/out/util/macroExpander.js');
  const excludes = build.files.filter((pattern) => typeof pattern === 'string' && pattern.startsWith('!'));
  const matcher = new FileMatcher('/app', '/out', (pattern) => expandMacro(pattern, arch, { productName: 'DevRyan' }, { os }), ['**/*', ...excludes]);
  const keep = matcher.createFilter();
  const stat = { isDirectory: () => false };
  return files.filter((file) => keep(`/app/${file}`, stat));
};

test('packages omit vendored OpenAPI documents and captured test vectors but keep runtime routes', () => {
  const root = 'node_modules/@devryan/web/server/lib/opencode/v2';
  const runtime = [`${root}/routes.generated.js`, `${root}/openapi-routes.js`, `${root}/route-policy.js`];
  const files = [...runtime, `${root}/openapi-2.2.2.json`, `${root}/openapi-2.0.20.json`,
    `${root}/__vectors__/openapi.json`, `${root}/__vectors__/01-two-step-tool-turn.json`];
  for (const [os, arch] of [['mac', 'arm64'], ['mac', 'x64'], ['win', 'x64']]) {
    assert.deepEqual(packedFor(os, arch, files), runtime);
  }
});

test('each package ships only its own platform and arch natives', () => {
  // `${os}` and `${arch}` are the target's, so x64 Mac builds keep their prebuilds
  // (the `win` case below checks the patterns stay target-generic, not that a Windows build exists);
  // a platform `files` list is not used.
  assert.deepEqual(packedFor('mac', 'arm64'), [
    'node_modules/@cursor/sdk-darwin-arm64/bin/rg',
    'node_modules/@ff-labs/fff-bin-darwin-arm64/fff',
    'node_modules/@lydell/node-pty-darwin-arm64/prebuilds/darwin-arm64/pty.node',
    'node_modules/node-pty/bin/darwin-arm64-145/node-pty.node',
    'node_modules/node-pty/prebuilds/darwin-arm64/pty.node',
    ...RUNTIME_FILES,
  ]);
  assert.deepEqual(packedFor('mac', 'x64'), [
    'node_modules/@cursor/sdk-darwin-x64/bin/rg',
    'node_modules/@ff-labs/fff-bin-darwin-x64/fff',
    'node_modules/@lydell/node-pty-darwin-x64/prebuilds/darwin-x64/pty.node',
    'node_modules/node-pty/bin/darwin-x64-145/node-pty.node',
    'node_modules/node-pty/prebuilds/darwin-x64/pty.node',
    ...RUNTIME_FILES,
  ]);
  assert.deepEqual(packedFor('win', 'x64'), [
    'node_modules/node-pty/bin/win32-x64-145/node-pty.node',
    'node_modules/node-pty/prebuilds/win32-x64/pty.node',
    'node_modules/tree-sitter-bash/prebuilds/win32-x64/tree-sitter-bash.node',
    ...RUNTIME_FILES,
  ]);
});

test('the ledger core ships its WebAssembly module and provenance, and devryan-ledger its binary and provenance, never their sources', () => {
  const root = 'node_modules/@devryan/harness-runtime';
  const runtime = [`${root}/lib/ledger-core.js`, `${root}/lib/native/ledger-core.wasm`, `${root}/lib/native/ledger-core.json`,
    // The product host's ledger process (plan package X2b), unpacked with the rest of harness-runtime.
    `${root}/lib/native/devryan-ledger`, `${root}/lib/native/devryan-ledger.json`,
    // bun-pty loads its own Cargo build output at run time.
    'node_modules/bun-pty/rust-pty/target/release/librust_pty_arm64.dylib'];
  const crate = ['Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', '.gitignore', 'src/lib.rs', 'src/diff.rs', 'tests/vectors.rs',
    'tests/vectors.tsv', 'tests/generate-vectors.mjs', 'target/wasm32-unknown-unknown/release/ledger_core.wasm', 'build.rs']
    .map(file => `${root}/native/ledger-core/${file}`);
  // Of the native ledger workspace only the built binary above ships: its sources and build directory never do.
  const workspace = ['Cargo.toml', 'Cargo.lock', '.gitignore', 'ledger-io/Cargo.toml', 'ledger-io/src/fs.rs', 'ledger-io/src/bin/atomic-probe.rs',
    'target/debug/atomic-probe', 'target/release/libledger_io.rlib'].map(file => `${root}/native/ledger/${file}`);
  const elsewhere = ['node_modules/some-crate/Cargo.toml', 'node_modules/some-crate/src/main.rs', 'node_modules/some-crate/rust-toolchain'];
  for (const [os, arch] of [['mac', 'arm64'], ['mac', 'x64'], ['win', 'x64']]) {
    assert.deepEqual(packedFor(os, arch, [...runtime, ...crate, ...workspace, ...elsewhere]), runtime);
  }
});

test('Claude uses the installed CLI and keeps only the server SDK entrypoints', () => {
  const root = 'node_modules/@anthropic-ai';
  const runtime = ['sdk.mjs', 'core.mjs', 'core-6z7brxfa.mjs', 'core-x118ntbh.mjs', 'package.json']
    .map(file => `${root}/claude-agent-sdk/${file}`);
  const files = [...runtime, `${root}/claude-agent-sdk/bridge.mjs`, `${root}/claude-agent-sdk/browser-sdk.js`,
    ...['darwin-arm64', 'darwin-x64', 'linux-x64', 'win32-x64'].map(target => `${root}/claude-agent-sdk-${target}/claude`)];
  for (const [os, arch] of [['mac', 'arm64'], ['mac', 'x64'], ['win', 'x64']]) {
    assert.deepEqual(packedFor(os, arch, files), runtime);
  }
});

test('OpenCode 2.6 machine transport stays out of every target', () => {
  const kept = 'node_modules/@opencode/core/package.json';
  const files = [kept, 'node_modules/@number0/iroh/index.js', 'node_modules/@number0/iroh/package.json',
    ...['darwin-arm64', 'darwin-x64', 'win32-x64-msvc'].map(target => `node_modules/@number0/iroh-${target}/iroh.${target}.node`)];
  for (const [os, arch] of [['mac', 'arm64'], ['mac', 'x64'], ['win', 'x64']]) {
    assert.deepEqual(packedFor(os, arch, files), [kept]);
  }
});

test('afterPack checks packaged content before signing', () => {
  const source = fs.readFileSync(new URL('../scripts/adhoc-sign-macos-app.mjs', import.meta.url), 'utf8');
  assert.equal(build.afterPack, './scripts/adhoc-sign-macos-app.mjs');
  assert.match(source, /await assertPackagedApp\(\{ appPath, arch: resolvePackagedMacArch\(context\.arch\) \}\)/);
});

test('afterPack signs devryan-ledger explicitly and rewrites its provenance before the app is resealed', () => {
  const source = fs.readFileSync(new URL('../scripts/adhoc-sign-macos-app.mjs', import.meta.url), 'utf8');
  assert.ok(build.asarUnpack.some((pattern) => pattern.startsWith('node_modules/@devryan/harness-runtime/')), 'harness-runtime is unpacked');
  const sign = source.indexOf('run("codesign", ["--force", "--sign", "-", ledger])');
  const refresh = source.indexOf('refreshSignedLedgerProvenance(ledger,');
  const reseal = source.lastIndexOf('run("codesign", ["--force", "--sign", "-", appPath])');
  const verify = source.indexOf('run("codesign", ["--verify", "--deep", "--strict", "--verbose=2", appPath])');
  assert.ok(sign > source.indexOf('run("codesign", ["--force", "--deep", "--sign", "-", appPath])'), 'signed after the deep signature');
  assert.ok(sign > 0 && refresh > sign && reseal > refresh && verify > reseal, JSON.stringify({ sign, refresh, reseal, verify }));
});

test('devryan-edge ships as its built binary and provenance beside the server\'s edge module, unpacked, never its crate', () => {
  const root = 'node_modules/@devryan/web/server/lib/edge';
  const runtime = [`${root}/held.js`, `${root}/native-edge.js`, `${root}/native/devryan-edge`, `${root}/native/devryan-edge.json`];
  assert.ok(build.asarUnpack.some((pattern) => pattern.startsWith('node_modules/@devryan/web/')), '@devryan/web is unpacked');
  const crate = ['Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'src/main.rs', 'tests/transparency.rs'].map(file => `node_modules/@devryan/web/native/crates/edge/${file}`);
  for (const [os, arch] of [['mac', 'arm64'], ['mac', 'x64']]) {
    assert.deepEqual(packedFor(os, arch, [...runtime, ...crate]), runtime);
  }
});

test('afterPack signs devryan-edge explicitly and rewrites its provenance before the app is resealed', () => {
  const source = fs.readFileSync(new URL('../scripts/adhoc-sign-macos-app.mjs', import.meta.url), 'utf8');
  const sign = source.indexOf('run("codesign", ["--force", "--sign", "-", edge])');
  const refresh = source.indexOf('refreshSignedEdgeProvenance(edge,');
  const reseal = source.lastIndexOf('run("codesign", ["--force", "--sign", "-", appPath])');
  assert.ok(sign > source.indexOf('run("codesign", ["--force", "--deep", "--sign", "-", appPath])'), 'signed after the deep signature');
  assert.ok(sign > 0 && refresh > sign && reseal > refresh, JSON.stringify({ sign, refresh, reseal }));
});
