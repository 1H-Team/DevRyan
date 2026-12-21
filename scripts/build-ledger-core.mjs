#!/usr/bin/env node
// Checks the Rust ledger core (packages/harness-runtime/native/ledger-core),
// the crate devryan-ledger links and packages/native compiles parts of by
// path: cargo fmt --check, clippy -D warnings and cargo test (the vectors and
// codec suites and the unpacked mutation-diff-reference.jsonl.gz, which hold
// the Rust to the frozen JavaScript reference's answers), with the toolchain the crate's rust-toolchain.toml pins, --locked
// and --offline, on a copy of the crate under the OS temp dir (removed
// afterwards unless --keep-artifacts). X2c deleted the WebAssembly module this
// script used to build and its loader.
//
//   node scripts/build-ledger-core.mjs --verify   cargo fmt --check, clippy, cargo test
//
// Nothing here downloads a toolchain: a missing one fails with the command
// that installs it. packages/harness-runtime/DOCUMENTATION.md ("Rust ledger
// core") describes the crate; scripts/build-ledger-core.test.mjs is the
// contract that needs no Rust.
import { spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';
import { keepArtifactsRequested, scratchParent } from './qa/run-root.mjs';

export const repositoryRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
export const CRATE_DIR = 'packages/harness-runtime/native/ledger-core';

/** The pinned channel, components and targets of the crate's rust-toolchain.toml. */
export function readToolchainFile(root = repositoryRoot) {
  const text = readFileSync(path.join(root, CRATE_DIR, 'rust-toolchain.toml'), 'utf8');
  const value = (key) => text.match(new RegExp(`^\\s*${key}\\s*=\\s*(.+?)\\s*$`, 'm'))?.[1];
  const list = (key) => [...(value(key) ?? '').matchAll(/"([^"]+)"/g)].map((match) => match[1]);
  const channel = /^"(\d+\.\d+\.\d+)"$/.exec(value('channel') ?? '')?.[1];
  if (!channel) throw new Error(`${CRATE_DIR}/rust-toolchain.toml must pin channel = "<major>.<minor>.<patch>"`);
  return { channel, components: list('components'), targets: list('targets') };
}

/** The command that installs the pinned toolchain (the target is packages/native's WebAssembly crates', which share the pin). */
export function installCommand({ channel, components, targets }) {
  return `rustup toolchain install ${channel} --profile minimal --component ${components.join(',')} --target ${targets.join(',')}`;
}

/** Every file of the crate (the build directory `target/` excluded), as crate-relative POSIX paths. */
export function ledgerCoreCrateFiles(root = repositoryRoot) {
  const crate = path.join(root, CRATE_DIR);
  const files = [];
  const walk = (relative) => {
    for (const entry of readdirSync(path.join(crate, relative), { withFileTypes: true })) {
      const file = relative ? path.posix.join(relative, entry.name) : entry.name;
      if (entry.isDirectory()) { if (file !== 'target') walk(file); } else files.push(file);
    }
  };
  walk('');
  return files.sort();
}

/**
 * Cargo configuration in a directory above `crate`, which would change what
 * is built and tested. Cargo reads `.cargo/config[.toml]` in the
 * crate directory and every ancestor (a developer's `~/.cargo/config.toml` is
 * one for a checkout under the home folder), so every cargo command runs on a
 * copy of the crate under the OS temp dir, and this must find nothing there.
 */
export function ancestorCargoConfigs(crate) {
  const found = [];
  for (let directory = path.dirname(crate); ; directory = path.dirname(directory)) {
    for (const name of ['config.toml', 'config']) if (existsSync(path.join(directory, '.cargo', name))) found.push(path.join(directory, '.cargo', name));
    if (path.dirname(directory) === directory) return found;
  }
}

/** Copies the crate (without `target/`) to `<scratch>/ledger-core` and returns that directory. */
function copyCrate(root, scratch) {
  const copy = path.join(scratch, 'ledger-core');
  for (const file of ledgerCoreCrateFiles(root)) {
    mkdirSync(path.dirname(path.join(copy, file)), { recursive: true });
    copyFileSync(path.join(root, CRATE_DIR, file), path.join(copy, file));
  }
  const outside = ancestorCargoConfigs(copy);
  if (outside.length) throw new Error(`Cargo configuration above the build copy would change the build: ${outside.join(', ')}`);
  return copy;
}

/**
 * The pinned toolchain's binaries, found through rustup without ever
 * installing one. Throws with the install command when it is missing or lacks
 * a component or target.
 */
export function locateToolchain(toolchain, { env = process.env, run = spawnSync } = {}) {
  const install = installCommand(toolchain);
  const found = run('rustup', ['which', '--toolchain', toolchain.channel, 'rustc'], { encoding: 'utf8', env: { ...env, RUSTUP_AUTO_INSTALL: '0' } });
  if (found.error || found.status !== 0) {
    const why = found.error?.code === 'ENOENT' ? 'rustup is not installed (https://rustup.rs)' : `Rust ${toolchain.channel} is not installed`;
    throw new Error(`${why}. The ledger core needs the pinned toolchain; install it with:\n  ${install}`);
  }
  const bin = path.dirname(found.stdout.trim());
  const home = path.dirname(bin);
  const missing = [
    ...['cargo', 'rustc', 'rustdoc', 'rustfmt', 'cargo-fmt', 'cargo-clippy', 'clippy-driver'].filter((name) => !existsSync(path.join(bin, name))),
    ...toolchain.targets.filter((target) => !existsSync(path.join(home, 'lib', 'rustlib', target, 'lib'))).map((target) => `the ${target} target`),
  ];
  if (missing.length) throw new Error(`Rust ${toolchain.channel} lacks ${missing.join(', ')}. Install what the ledger core needs with:\n  ${install}`);
  return { bin, home };
}

/** A private build environment: no inherited Cargo or rustc settings, flags or wrappers. */
function cargoEnvironment({ located, toolchain, scratch }) {
  const env = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (/^(?:CARGO_|RUSTC|RUSTDOC|RUSTFLAGS|RUSTUP_TOOLCHAIN|RUSTUP_AUTO_INSTALL)/.test(key)) continue;
    env[key] = value;
  }
  Object.assign(env, {
    PATH: `${located.bin}${path.delimiter}${process.env.PATH ?? ''}`,
    RUSTC: path.join(located.bin, 'rustc'),
    RUSTDOC: path.join(located.bin, 'rustdoc'),
    RUSTUP_TOOLCHAIN: toolchain.channel,
    RUSTUP_AUTO_INSTALL: '0',
    CARGO_HOME: path.join(scratch, 'cargo-home'),
    CARGO_TARGET_DIR: path.join(scratch, 'target'),
    CARGO_INCREMENTAL: '0',
    CARGO_TERM_COLOR: process.stdout.isTTY ? 'auto' : 'never',
  });
  return env;
}

function runChecked(command, args, options, label = `${path.basename(command)} ${args.join(' ')}`) {
  console.log(`\n$ ${label}`);
  const result = spawnSync(command, args, { stdio: 'inherit', ...options });
  if (result.error || result.status !== 0) throw new Error(`${label} failed${result.error ? `: ${result.error.message}` : ` (exit ${result.status ?? result.signal})`}`);
}

/** A private scratch directory under the OS temp dir, removed on exit and interruption unless kept. */
function createScratch(keep) {
  const parent = scratchParent('ledger-core');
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

function verify({ root, scratch, toolchain, located, crate }) {
  const env = cargoEnvironment({ located, toolchain, scratch });
  const cargo = path.join(located.bin, 'cargo');
  runChecked(cargo, ['fmt', '--check'], { cwd: crate, env });
  // `--test corpus`, `--test diff_corpus`: those targets are `test = false` (they need a corpus), so `--all-targets` alone skips them.
  runChecked(cargo, ['clippy', '--locked', '--offline', '--all-targets', '--test', 'corpus', '--test', 'diff_corpus', '--', '-D', 'warnings'], { cwd: crate, env });
  runChecked(cargo, ['test', '--locked', '--offline'], { cwd: crate, env });
  // The frozen diff reference, unpacked by Node: the crate has no dependencies.
  const corpus = path.join(scratch, 'mutation-diff-corpus.bin');
  runChecked(process.execPath, [path.join(root, CRATE_DIR, 'tests/generate-mutation-diff-reference.mjs'), '--replay', corpus], { cwd: root, env: process.env });
  runChecked(cargo, ['test', '--locked', '--offline', '--test', 'diff_corpus', '--', '--nocapture'], { cwd: crate, env: { ...env, LEDGER_CORE_DIFF_CORPUS: corpus } });
}

export function main(argv = process.argv.slice(2), root = repositoryRoot) {
  const unknown = argv.filter((arg) => !['--verify', '--keep-artifacts'].includes(arg));
  if (unknown.length) throw new Error(`Unknown argument: ${unknown.join(' ')} (use --verify or --keep-artifacts)`);
  if (!argv.includes('--verify')) throw new Error('Nothing to do: use --verify (X2c deleted the WebAssembly module this script built)');
  const toolchain = readToolchainFile(root);
  const located = locateToolchain(toolchain);
  const { scratch, dispose } = createScratch(keepArtifactsRequested({ argv }));
  let failed = true;
  try {
    verify({ root, scratch, toolchain, located, crate: copyCrate(root, scratch) });
    console.log('\nThe ledger core is formatted, lint-free and passes its tests.');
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
