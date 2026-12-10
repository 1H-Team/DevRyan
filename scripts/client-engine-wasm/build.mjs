#!/usr/bin/env node
// Builds the client engine as WebAssembly (packages/native/crates/client-engine-wasm; docs/TESTING.md, "The client
// engine as WebAssembly") with the toolchain packages/native/rust-toolchain.toml pins, locked and offline.
//
//   node scripts/client-engine-wasm/build.mjs                  the measured module, into packages/native/target
//   node scripts/client-engine-wasm/build.mjs --conformance    with the conformance runner's protocol (the
//                                                              `conformance` feature), into its own target directory
//   node scripts/client-engine-wasm/build.mjs --twice          the measured module from two clean target directories
//                                                              in the OS temp dir: exit 0 only when they are byte
//                                                              for byte the same (the directories are deleted)
//   node scripts/client-engine-wasm/build.mjs --target-dir=<dir>
//
// Prints `<path> <bytes> <sha256>` per module built. Exit codes: 0 done, 1 the build failed or the two builds differ,
// 64 usage.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, mkdirSync, readFileSync, rmSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';
import { locateNativeToolchain, readNativeToolchain, repositoryRoot } from '../check-native.mjs';
import { scratchParent } from '../qa/run-root.mjs';

export const NATIVE_DIR = path.join(repositoryRoot, 'packages', 'native');
export const WASM_TARGET = 'wasm32-unknown-unknown';
export const CRATE = 'devryan-client-engine-wasm';
const MODULE = 'devryan_client_engine_wasm.wasm';
const BUILD_DEADLINE_MS = 900000;
const usage = 'usage: build.mjs [--conformance] [--twice] [--target-dir=<dir>]';

/** Where a build into `targetDir` leaves its module. */
export function modulePath(targetDir) {
  return path.join(targetDir, WASM_TARGET, 'release', MODULE);
}

/** The default target directories: the measured module beside the workspace's builds, the conformance one apart. */
export function defaultTargetDir({ conformance = false } = {}) {
  return conformance ? path.join(NATIVE_DIR, 'target', 'wasm-conformance') : path.join(NATIVE_DIR, 'target');
}

/** Builds the module; resolves `{ path, bytes, sha256 }`. */
export function buildModule({ conformance = false, targetDir = defaultTargetDir({ conformance }) } = {}) {
  const { bin } = locateNativeToolchain(readNativeToolchain());
  const args = ['build', '--release', '--locked', '--offline', '--target', WASM_TARGET, '-p', CRATE, '--target-dir', targetDir];
  if (conformance) args.push('--features', 'conformance');
  const built = spawnSync(path.join(bin, 'cargo'), args, {
    cwd: NATIVE_DIR,
    encoding: 'utf8',
    env: { ...process.env, PATH: `${bin}${path.delimiter}${process.env.PATH ?? ''}`, CARGO_BUILD_JOBS: process.env.CARGO_BUILD_JOBS ?? '2' },
    timeout: BUILD_DEADLINE_MS,
    killSignal: 'SIGKILL',
    maxBuffer: 16 * 1024 * 1024,
  });
  if (built.error || built.status !== 0) {
    throw new Error(`cargo build of ${CRATE} for ${WASM_TARGET} failed (${built.error?.message ?? `exit ${built.status ?? built.signal}`}):\n${String(built.stderr ?? '').slice(-4000)}`);
  }
  const file = modulePath(targetDir);
  const bytes = readFileSync(file);
  return { path: file, bytes: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex') };
}

/** Two builds from clean target directories in the OS temp dir, compared byte for byte; both deleted. */
export function buildTwice() {
  const parent = scratchParent('client-engine-wasm');
  mkdirSync(parent, { recursive: true });
  const root = mkdtempSync(path.join(parent, 'build-'));
  const remove = () => rmSync(root, { recursive: true, force: true });
  const stop = () => { remove(); process.exit(130); };
  process.once('SIGINT', stop);
  process.once('SIGTERM', stop);
  try {
    const first = buildModule({ targetDir: path.join(root, 'a') });
    const second = buildModule({ targetDir: path.join(root, 'b') });
    const same = readFileSync(first.path).equals(readFileSync(second.path));
    return { first, second, same };
  } finally {
    process.off('SIGINT', stop);
    process.off('SIGTERM', stop);
    remove();
  }
}

export function main(argv = process.argv.slice(2)) {
  let conformance = false;
  let twice = false;
  let targetDir;
  for (const arg of argv) {
    if (arg === '--conformance') conformance = true;
    else if (arg === '--twice') twice = true;
    else if (arg.startsWith('--target-dir=')) targetDir = path.resolve(arg.slice('--target-dir='.length));
    else {
      console.error(usage);
      return 64;
    }
  }
  try {
    if (twice) {
      const { first, second, same } = buildTwice();
      console.log(`clean build 1: ${first.bytes} bytes ${first.sha256}`);
      console.log(`clean build 2: ${second.bytes} bytes ${second.sha256}`);
      console.log(same ? 'byte-identical' : 'the two builds differ');
      return same ? 0 : 1;
    }
    const built = buildModule({ conformance, ...(targetDir ? { targetDir } : {}) });
    console.log(`${built.path} ${built.bytes} ${built.sha256}`);
    return 0;
  } catch (error) {
    console.error(error.message);
    return 1;
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) process.exitCode = main();
