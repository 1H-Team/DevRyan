#!/usr/bin/env node
// The web server always listens behind devryan-edge (packages/native/crates/edge,
// started by packages/web/server/lib/edge/held.js); there is no direct listen.
// Every path that starts a server in a checkout (the web dev servers, the web
// package's `test` script and every test runner through
// prepareScriptTestEnvironment, Electron's development start) calls
// ensurePackagedEdge first, so the binary the server finds beside its module,
// packages/web/server/lib/edge/native/devryan-edge, is the one the current
// sources build.
//
// Fresh means all of: the binary exists and is executable; its provenance
// (devryan-edge.json) is schema 1 with an `edge+` build, of this platform and
// architecture; the binary's size and SHA-256 equal the provenance; and the
// build is `edge+<sourceDigest>`, the SHA-256 over every path and byte of the
// edge crate and the workspace's Cargo.toml, Cargo.lock and
// rust-toolchain.toml. A fresh check reads and hashes those files only
// (milliseconds); it never starts cargo. Anything else is stale and runs the
// release build once (`--package`), then checks again and fails if the
// result is still not fresh.
//
// The build: `cargo build --release --locked --offline -p devryan-edge` in
// packages/native with the toolchain its rust-toolchain.toml pins, a private
// CARGO_HOME and target directory under the OS temp dir (removed afterwards
// unless --keep-artifacts), the locked crates copied from the developer's
// cargo cache when it holds them all (else `cargo fetch --locked` from the
// network, as on a cold runner). Inside a test isolation the private HOME
// hides rustup's toolchains, so the build alone gets RUSTUP_HOME and
// CARGO_HOME from the real home the isolation marker records
// (ledgerBuildEnvironment); both are only read. The one write outside the
// scratch folder is the product: the binary (renamed into place, so a running
// start never reads half a file) and its provenance.
//
//   node scripts/ensure-edge-native.mjs              build devryan-edge when it is missing or stale
//   node scripts/ensure-edge-native.mjs --package    the release build and its provenance, always
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';
import { ledgerBuildEnvironment, seedCargoHome } from './build-ledger-native.mjs';
import { locateNativeToolchain, readNativeToolchain } from './check-native.mjs';
import { keepArtifactsRequested, scratchParent } from './qa/run-root.mjs';
import { cargoEnvironment, treeFiles } from './ledger-native/workspace.mjs';
import { EDGE_BINARY_NAME, EDGE_BUILD_PREFIX, edgeEligibility } from '../packages/web/server/lib/edge/native-edge.js';

export const repositoryRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
/** Repository-relative: the binary the server starts, and where electron-builder packs it from. */
export const PACKAGED_EDGE = 'packages/web/server/lib/edge/native/devryan-edge';
export const EDGE_CRATE_DIR = 'packages/native/crates/edge';
export const NATIVE_WORKSPACE_DIR = 'packages/native';
/** The workspace files the edge's build reads besides its crate. */
export const EDGE_WORKSPACE_FILES = Object.freeze(['Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml']);
export const EDGE_RELEASE_BUILD_ARGS = Object.freeze(['build', '--release', '--locked', '--offline', '-p', 'devryan-edge']);
const SUPPORTED = new Set(['darwin', 'linux']);

/** SHA-256 over the edge crate's files and the workspace files (paths and bytes): the build identity. */
export function edgeSourceDigest(root = repositoryRoot) {
  const hash = createHash('sha256');
  const add = (label, file) => { hash.update(`${label}\0`); hash.update(readFileSync(file)); hash.update('\0'); };
  for (const file of EDGE_WORKSPACE_FILES) add(file, path.join(root, NATIVE_WORKSPACE_DIR, file));
  for (const file of treeFiles(path.join(root, EDGE_CRATE_DIR))) add(`crates/edge/${file}`, path.join(root, EDGE_CRATE_DIR, file));
  return hash.digest('hex');
}

/** Writes `<binary>.json`: schema, name, SHA-256, size, build identity and `extra`. */
export function writeEdgeProvenance(binary, { build, ...extra }) {
  const bytes = readFileSync(binary);
  const provenance = { schemaVersion: 1, binary: EDGE_BINARY_NAME, sha256: createHash('sha256').update(bytes).digest('hex'), bytes: bytes.length, build, ...extra };
  writeFileSync(`${binary}.json`, `${JSON.stringify(provenance, null, 2)}\n`);
  return provenance;
}

/** `{ fresh: true, build }` or `{ fresh: false, reason }` for the packaged devryan-edge under `root`. */
export function packagedEdgeState(root = repositoryRoot, { platform = process.platform, arch = process.arch } = {}) {
  const eligible = edgeEligibility(path.join(root, PACKAGED_EDGE), { platform });
  if (!eligible.ok) return { fresh: false, reason: { edge_native_missing: 'missing', edge_native_provenance: 'provenance', edge_native_hash: 'hash', edge_native_platform: 'platform' }[eligible.code] ?? eligible.code };
  if (eligible.target !== `${platform}-${arch}`) return { fresh: false, reason: 'target' };
  if (eligible.build !== `${EDGE_BUILD_PREFIX}${edgeSourceDigest(root)}`) return { fresh: false, reason: 'sources' };
  return { fresh: true, build: eligible.build };
}

function runChecked(command, args, options) {
  const label = `${path.basename(command)} ${args.join(' ')}`;
  console.error(`\n$ ${label}`);
  const result = spawnSync(command, args, { stdio: ['ignore', 'inherit', 'inherit'], ...options });
  if (result.error || result.status !== 0) throw new Error(`${label} failed${result.error ? `: ${result.error.message}` : ` (exit ${result.status ?? result.signal})`}`);
}

/** The release build of devryan-edge into PACKAGED_EDGE with its provenance; returns the provenance. */
export function packageEdge({ root = repositoryRoot, environment = process.env, keep = keepArtifactsRequested() } = {}) {
  const resolved = ledgerBuildEnvironment(environment);
  const toolchain = readNativeToolchain(root);
  const located = locateNativeToolchain(toolchain, { env: resolved });
  const parent = scratchParent('edge-native');
  mkdirSync(parent, { recursive: true, mode: 0o700 });
  const scratch = mkdtempSync(path.join(parent, 'build-'));
  let failed = true;
  try {
    const env = cargoEnvironment({ located, toolchain, scratch, environment: resolved });
    const cargo = path.join(located.bin, 'cargo');
    const workspace = path.join(root, NATIVE_WORKSPACE_DIR);
    const seeded = seedCargoHome({ lockText: readFileSync(path.join(workspace, 'Cargo.lock'), 'utf8'), cargoHome: env.CARGO_HOME,
      sourceHome: resolved.CARGO_HOME || path.join(os.homedir(), '.cargo') });
    const offline = seeded && spawnSync(cargo, ['fetch', '--locked', '--offline'], { cwd: workspace, env, stdio: ['ignore', 'ignore', 'inherit'] }).status === 0;
    if (!offline) runChecked(cargo, ['fetch', '--locked'], { cwd: workspace, env });
    runChecked(cargo, EDGE_RELEASE_BUILD_ARGS, { cwd: workspace, env });
    const target = path.join(root, PACKAGED_EDGE);
    mkdirSync(path.dirname(target), { recursive: true });
    copyFileSync(path.join(env.CARGO_TARGET_DIR, 'release', EDGE_BINARY_NAME), `${target}.partial`);
    chmodSync(`${target}.partial`, 0o755);
    renameSync(`${target}.partial`, target);
    const provenance = writeEdgeProvenance(target, { build: `${EDGE_BUILD_PREFIX}${edgeSourceDigest(root)}`, target: `${process.platform}-${process.arch}`,
      toolchain: { channel: toolchain.channel }, command: `cargo ${EDGE_RELEASE_BUILD_ARGS.join(' ')}` });
    failed = false;
    return provenance;
  } finally {
    if (keep) console.error(`Kept build files in ${scratch}`);
    else {
      rmSync(scratch, { recursive: true, force: true });
      if (failed) console.error('Removed the edge build files; rerun with --keep-artifacts to keep them.');
    }
  }
}

/**
 * Builds devryan-edge when it is missing or stale; returns the state after.
 * Throws on an unsupported platform, a failed build, or a build that is still not fresh.
 */
export function ensurePackagedEdge({ root = repositoryRoot, platform = process.platform, environment = process.env,
  build = (target, env) => packageEdge({ root: target, environment: env }), log = (line) => process.stderr.write(`${line}\n`) } = {}) {
  if (!SUPPORTED.has(platform)) throw new Error(`devryan-edge runs on macOS and Linux only, not ${platform}`);
  const before = packagedEdgeState(root, { platform });
  if (before.fresh) return before;
  log(`devryan-edge is ${before.reason === 'missing' ? 'missing' : `stale (${before.reason})`}: building it with node scripts/ensure-edge-native.mjs --package`);
  build(root, environment);
  const after = packagedEdgeState(root, { platform });
  if (!after.fresh) throw new Error(`devryan-edge is still not fresh after its build (${after.reason})`);
  return after;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const argv = process.argv.slice(2);
    const unknown = argv.filter((arg) => !['--package', '--keep-artifacts'].includes(arg));
    if (unknown.length) throw new Error(`Unknown argument: ${unknown.join(' ')} (use --package or --keep-artifacts)`);
    if (argv.includes('--package')) {
      const provenance = packageEdge({ keep: keepArtifactsRequested({ argv }) });
      console.log(`Packaged ${PACKAGED_EDGE} (${provenance.bytes} bytes, sha256 ${provenance.sha256}, build ${provenance.build}).`);
    } else {
      const state = ensurePackagedEdge();
      console.log(`devryan-edge is fresh (${state.build}).`);
    }
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  }
}
