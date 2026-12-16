#!/usr/bin/env node
// Builds the Rust scheduler core as WebAssembly (packages/native/crates/scheduler-core-wasm; plan package X3b) and
// writes the tracked module and its provenance file:
//   packages/orchestration-runtime/lib/native/scheduler-core.wasm
//   packages/orchestration-runtime/lib/native/scheduler-core.json
// The build uses the toolchain packages/native/rust-toolchain.toml pins, with --locked and --offline, deterministic
// flags and a target directory under the OS temp dir (removed afterwards unless --keep-artifacts).
//
//   node scripts/build-scheduler-core.mjs            build and write both files
//   node scripts/build-scheduler-core.mjs --check    rebuild; fail unless the tracked files are byte-identical
//   node scripts/build-scheduler-core.mjs --verify   cargo fmt --check, clippy (native and WebAssembly) and cargo test
//                                                    of the module's crates, then --check
//
// The module's sources are the four crates it is built from (scheduler-core-wasm, scheduler-core, scheduler-policy,
// js-layer) and the ledger's JavaScript layers js-layer compiles by path (ledger-native/src/js.rs,
// ledger-core/src/js/); the workspace manifest's shared sections and the toolchain pin are inputs too. The
// provenance names each with its SHA-256; --check is what proves the tracked module is what they build.
// Nothing here downloads a toolchain: a missing one fails with the command that installs it.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';
import { locateNativeToolchain, readNativeToolchain } from './check-native.mjs';
import { keepArtifactsRequested, scratchParent } from './qa/run-root.mjs';

export const repositoryRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
export const NATIVE_DIR = 'packages/native';
export const CRATE = 'devryan-scheduler-core-wasm';
export const MODULE_PATH = 'packages/orchestration-runtime/lib/native/scheduler-core.wasm';
export const PROVENANCE_PATH = 'packages/orchestration-runtime/lib/native/scheduler-core.json';
export const PROVENANCE_SCHEMA_VERSION = 1;
export const WASM_TARGET = 'wasm32-unknown-unknown';
/** The module's crates, in digest order, each a directory under packages/native/crates. */
export const MODULE_CRATES = Object.freeze(['scheduler-core-wasm', 'scheduler-core', 'scheduler-policy', 'js-layer']);
/** Source trees outside the crates that js-layer compiles by path (crates/js-layer/src/lib.rs). */
export const PATH_SOURCES = Object.freeze([
  'packages/harness-runtime/native/ledger/ledger-native/src/js.rs',
  'packages/harness-runtime/native/ledger-core/src/js',
]);
/** Crate files that cannot change the module: the test trees. */
export const NON_BUILD_CRATE_FILES = Object.freeze([/^tests\//, /^src\/tests\.rs$/]);
export const BUILD_ARGS = Object.freeze(['build', '--locked', '--offline', '--release', '--target', WASM_TARGET, '-p', CRATE, '--lib']);
/**
 * RUSTFLAGS of the module build: `{native}`, `{cargoHome}` and `{toolchain}` stand for this checkout's workspace,
 * CARGO_HOME and the toolchain directory, so no host path reaches the module and two checkouts build the same bytes.
 * `-Cstrip=symbols` drops the `name` section: cargo hashes the host's `rustc -vV` (its host triple) into symbol
 * names, so a module that kept them differed between a macOS and a Linux build of the same sources (same size,
 * other bytes). For wasm32 the strip is wasm-ld's own, with no objcopy needed. The ledger core strips too.
 */
export const RUSTFLAG_TEMPLATES = Object.freeze([
  '--remap-path-prefix={native}=/native',
  '--remap-path-prefix={cargoHome}=/cargo',
  '--remap-path-prefix={toolchain}=/toolchain',
  '-Ctarget-cpu=generic',
  '-Cstrip=symbols',
]);
export const BUILD_ENVIRONMENT = Object.freeze({ SOURCE_DATE_EPOCH: '0' });
const ARTIFACT = 'devryan_scheduler_core_wasm.wasm';

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
const byName = (left, right) => (left < right ? -1 : left > right ? 1 : 0);

/**
 * The workspace manifest's sections that reach every crate's build (`[workspace.package]`, `[workspace.lints*]`,
 * `[profile*]`), as text in file order: the members list and the other crates' dependencies are left out, so a crate
 * added to the workspace does not change the module's provenance.
 */
export function workspaceBuildSections(text) {
  const kept = [];
  let keep = false;
  for (const line of text.split('\n')) {
    const header = /^\s*\[([^\]]+)\]\s*$/.exec(line);
    if (header) keep = header[1] === 'workspace.package' || header[1].startsWith('workspace.lints') || header[1].startsWith('profile');
    if (keep && line.trim() && !line.trim().startsWith('#')) kept.push(line.trimEnd());
  }
  return `${kept.join('\n')}\n`;
}

/** Files that determine the module, in digest order, each with its SHA-256 (repository-relative POSIX paths). */
export function schedulerCoreSources(root = repositoryRoot) {
  const files = [];
  const walk = (base, relative, out) => {
    const directory = path.join(root, base, relative);
    for (const entry of readdirSync(directory, { withFileTypes: true }).sort((left, right) => byName(left.name, right.name))) {
      const file = relative ? path.posix.join(relative, entry.name) : entry.name;
      if (entry.isDirectory()) { if (file !== 'target') walk(base, file, out); } else if (entry.isFile()) out.push(file);
      else throw new Error(`${base}/${file} is not a regular file`);
    }
  };
  const hashFile = (file) => {
    const absolute = path.join(root, file);
    if (lstatSync(absolute).isSymbolicLink()) throw new Error(`${file} is a link`);
    return { path: file, sha256: sha256(readFileSync(absolute)) };
  };
  files.push({ path: `${NATIVE_DIR}/Cargo.toml#build-sections`, sha256: sha256(workspaceBuildSections(readFileSync(path.join(root, NATIVE_DIR, 'Cargo.toml'), 'utf8'))) });
  files.push(hashFile(`${NATIVE_DIR}/rust-toolchain.toml`));
  for (const crate of MODULE_CRATES) {
    const base = `${NATIVE_DIR}/crates/${crate}`;
    const found = [];
    walk(base, '', found);
    for (const file of found) if (!NON_BUILD_CRATE_FILES.some((pattern) => pattern.test(file))) files.push(hashFile(`${base}/${file}`));
  }
  for (const source of PATH_SOURCES) {
    if (lstatSync(path.join(root, source)).isDirectory()) {
      const found = [];
      walk(source, '', found);
      for (const file of found) files.push(hashFile(`${source}/${file}`));
    } else files.push(hashFile(source));
  }
  return files;
}

/** SHA-256 over one `<path>\0<sha256>\n` line per source, in `schedulerCoreSources` order. */
export function sourceDigest(sources) {
  return sha256(sources.map((source) => `${source.path}\0${source.sha256}\n`).join(''));
}

/** The ABI version a module reports (`sc_abi_version`), with a host import that refuses every request. */
export function moduleAbiVersion(bytes) {
  const imports = { devryan_scheduler_core: { host_exchange() { throw new Error('no request expected'); } } };
  return new WebAssembly.Instance(new WebAssembly.Module(bytes), imports).exports.sc_abi_version();
}

export function provenanceRecord({ sources, moduleBytes, abiVersion, toolchain, rustc, cargo }) {
  return {
    schemaVersion: PROVENANCE_SCHEMA_VERSION,
    module: path.posix.basename(MODULE_PATH),
    sha256: sha256(moduleBytes),
    bytes: moduleBytes.length,
    abiVersion,
    target: WASM_TARGET,
    toolchain: { channel: toolchain.channel, rustc, cargo },
    build: { command: `cargo ${BUILD_ARGS.join(' ')}`, rustflags: [...RUSTFLAG_TEMPLATES], environment: { ...BUILD_ENVIRONMENT } },
    sources: { crate: `${NATIVE_DIR}/crates/scheduler-core-wasm`, digest: sourceDigest(sources), files: Object.fromEntries(sources.map((source) => [source.path, source.sha256])) },
  };
}

export const renderProvenance = (record) => `${JSON.stringify(record, null, 2)}\n`;

/** A private build environment: no inherited Cargo or rustc settings, flags or wrappers; the target dir in scratch. */
function cargoEnvironment({ bin, toolchain, scratch, root, rustflags }) {
  const env = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (/^(?:CARGO_BUILD_|CARGO_TARGET_|CARGO_ENCODED_RUSTFLAGS|CARGO_INCREMENTAL|CARGO_PROFILE_|RUSTC|RUSTDOC|RUSTFLAGS|RUSTUP_TOOLCHAIN|RUSTUP_AUTO_INSTALL)/.test(key)) continue;
    env[key] = value;
  }
  Object.assign(env, {
    PATH: `${bin}${path.delimiter}${process.env.PATH ?? ''}`,
    RUSTC: path.join(bin, 'rustc'),
    RUSTUP_TOOLCHAIN: toolchain.channel,
    RUSTUP_AUTO_INSTALL: '0',
    CARGO_TARGET_DIR: path.join(scratch, 'target'),
    CARGO_INCREMENTAL: '0',
    CARGO_BUILD_JOBS: process.env.CARGO_BUILD_JOBS ?? '2',
    CARGO_TERM_COLOR: process.stdout.isTTY ? 'auto' : 'never',
    ...BUILD_ENVIRONMENT,
  });
  if (rustflags) {
    const cargoHome = process.env.CARGO_HOME ?? path.join(process.env.HOME ?? '', '.cargo');
    const values = { native: path.join(root, NATIVE_DIR), cargoHome, toolchain: path.dirname(bin) };
    env.RUSTFLAGS = RUSTFLAG_TEMPLATES.map((flag) => flag.replace(/\{(\w+)\}/g, (_, name) => values[name])).join(' ');
  }
  return env;
}

function runChecked(command, args, options, label = `${path.basename(command)} ${args.join(' ')}`) {
  console.log(`\n$ ${label}`);
  const result = spawnSync(command, args, { stdio: 'inherit', ...options });
  if (result.error || result.status !== 0) throw new Error(`${label} failed${result.error ? `: ${result.error.message}` : ` (exit ${result.status ?? result.signal})`}`);
}

function version(bin, binary, env) {
  const result = spawnSync(path.join(bin, binary), ['--version'], { encoding: 'utf8', env });
  if (result.status !== 0) throw new Error(`${binary} --version failed`);
  return result.stdout.trim();
}

function createScratch(keep) {
  const parent = scratchParent('scheduler-core');
  mkdirSync(parent, { recursive: true, mode: 0o700 });
  const scratch = mkdtempSync(path.join(parent, 'build-'));
  const remove = () => { if (!keep) rmSync(scratch, { recursive: true, force: true }); };
  const interrupted = (signal) => { remove(); process.exit(signal === 'SIGINT' ? 130 : 143); };
  process.once('SIGINT', interrupted);
  process.once('SIGTERM', interrupted);
  return {
    scratch,
    dispose(failed) {
      process.off('SIGINT', interrupted);
      process.off('SIGTERM', interrupted);
      if (keep) console.error(`Kept build files in ${scratch}`);
      else {
        remove();
        if (failed) console.error('Removed the build files; rerun with --keep-artifacts to keep them.');
      }
    },
  };
}

/** Builds the module and returns its bytes and provenance. */
export function buildModule({ root = repositoryRoot, scratch, toolchain = readNativeToolchain(root), bin = locateNativeToolchain(toolchain).bin }) {
  if (!existsSync(path.join(path.dirname(bin), 'lib', 'rustlib', WASM_TARGET, 'lib'))) {
    throw new Error(`Rust ${toolchain.channel} lacks the ${WASM_TARGET} target. Install it with:\n  rustup target add --toolchain ${toolchain.channel} ${WASM_TARGET}`);
  }
  const env = cargoEnvironment({ bin, toolchain, scratch, root, rustflags: true });
  const rustc = version(bin, 'rustc', env);
  const cargo = version(bin, 'cargo', env);
  if (!rustc.startsWith(`rustc ${toolchain.channel} `)) throw new Error(`${path.join(bin, 'rustc')} reports "${rustc}", not ${toolchain.channel}`);
  const sources = schedulerCoreSources(root);
  runChecked(path.join(bin, 'cargo'), BUILD_ARGS, { cwd: path.join(root, NATIVE_DIR), env }, `cargo ${BUILD_ARGS.join(' ')}`);
  const moduleBytes = readFileSync(path.join(scratch, 'target', WASM_TARGET, 'release', ARTIFACT));
  if (sourceDigest(schedulerCoreSources(root)) !== sourceDigest(sources)) throw new Error('the scheduler core\'s sources changed during the build');
  return { moduleBytes, provenance: provenanceRecord({ sources, moduleBytes, abiVersion: moduleAbiVersion(moduleBytes), toolchain, rustc, cargo }) };
}

/** Differences between a fresh build and the tracked files; empty when they are byte-identical. */
export function compareWithTracked({ moduleBytes, provenance }, root = repositoryRoot) {
  const problems = [];
  const tracked = (file) => { try { return readFileSync(path.join(root, file)); } catch { return null; } };
  const module = tracked(MODULE_PATH);
  if (!module) problems.push(`${MODULE_PATH} is missing`);
  else if (!module.equals(moduleBytes)) problems.push(`${MODULE_PATH} (sha256 ${sha256(module)}, ${module.length} bytes) differs from the rebuilt module (sha256 ${provenance.sha256}, ${provenance.bytes} bytes)`);
  const record = tracked(PROVENANCE_PATH);
  if (!record) problems.push(`${PROVENANCE_PATH} is missing`);
  else if (record.toString('utf8') !== renderProvenance(provenance)) problems.push(`${PROVENANCE_PATH} differs from the rebuilt provenance:\n${renderProvenance(provenance)}`);
  return problems;
}

function verify({ root, scratch, toolchain, bin }) {
  const env = cargoEnvironment({ bin, toolchain, scratch, root, rustflags: false });
  const cargo = path.join(bin, 'cargo');
  const cwd = path.join(root, NATIVE_DIR);
  const packages = MODULE_CRATES.flatMap((crate) => ['-p', `devryan-${crate}`]);
  runChecked(cargo, ['fmt', '--check', ...packages], { cwd, env });
  runChecked(cargo, ['clippy', '--locked', '--offline', ...packages, '--all-targets', '--', '-D', 'warnings'], { cwd, env });
  runChecked(cargo, ['clippy', '--locked', '--offline', '-p', CRATE, '-p', 'devryan-scheduler-core', '--lib', '--target', WASM_TARGET, '--', '-D', 'warnings'], { cwd, env });
  runChecked(cargo, ['test', '--locked', '--offline', '-p', CRATE, '-p', 'devryan-scheduler-core', '--lib', '--tests'], { cwd, env });
}

export function main(argv = process.argv.slice(2), root = repositoryRoot) {
  const unknown = argv.filter((arg) => !['--check', '--verify', '--keep-artifacts'].includes(arg));
  if (unknown.length) throw new Error(`Unknown argument: ${unknown.join(' ')} (use --check, --verify or --keep-artifacts)`);
  const mode = argv.includes('--verify') ? 'verify' : argv.includes('--check') ? 'check' : 'write';
  const toolchain = readNativeToolchain(root);
  const { bin } = locateNativeToolchain(toolchain);
  const { scratch, dispose } = createScratch(keepArtifactsRequested({ argv }));
  let failed = true;
  try {
    if (mode === 'verify') verify({ root, scratch, toolchain, bin });
    const built = buildModule({ root, scratch, toolchain, bin });
    if (mode === 'write') {
      mkdirSync(path.dirname(path.join(root, MODULE_PATH)), { recursive: true });
      writeFileSync(path.join(root, MODULE_PATH), built.moduleBytes);
      writeFileSync(path.join(root, PROVENANCE_PATH), renderProvenance(built.provenance));
      console.log(`\nWrote ${MODULE_PATH} (${built.provenance.bytes} bytes, sha256 ${built.provenance.sha256}) and ${PROVENANCE_PATH}.`);
    } else {
      const problems = compareWithTracked(built, root);
      if (problems.length) throw new Error(`The tracked scheduler core is not what its sources build:\n${problems.join('\n')}\nRebuild with: node scripts/build-scheduler-core.mjs`);
      console.log(`\nThe tracked module matches a rebuild (${built.provenance.bytes} bytes, sha256 ${built.provenance.sha256}).`);
    }
    failed = false;
  } finally {
    dispose(failed);
  }
  return 0;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { process.exitCode = main(); } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  }
}
