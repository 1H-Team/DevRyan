#!/usr/bin/env node
// The session mutation host always runs the ledger in devryan-ledger
// (packages/harness-runtime/lib/session-mutation-host.js); there is no inline
// JavaScript ledger. Development (`bun run dev` and the web dev servers), the
// web package's `test` script and every test runner (through
// prepareScriptTestEnvironment) call ensurePackagedLedger before they start
// anything, so the binary the host finds beside its module,
// packages/harness-runtime/lib/native/devryan-ledger, is the one the current
// sources build.
//
// Fresh means all of: the binary exists and is executable; its provenance
// (devryan-ledger.json) is schema 1, protocol 1, of this platform and
// architecture; the binary's size and SHA-256 equal the provenance; and the
// provenance's build is `ledger+<sourceDigest>`, the SHA-256 over every path
// and byte of the ledger workspace and the ledger-core crate (the digest the
// build itself embeds, scripts/build-ledger-native.mjs). A fresh check reads
// and hashes those files only (milliseconds); it never starts cargo. Anything
// else is stale and runs `node scripts/build-ledger-native.mjs --package` once,
// then checks again and fails if the result is still not fresh. Two runners
// that find it stale at the same moment both build; each build renames its
// binary into place, so neither reads half a file.
//
// Inside a test isolation (scripts/test-isolation-guard.mjs) HOME is a private
// folder, so rustup, which finds its toolchains under $RUSTUP_HOME or
// $HOME/.rustup, would report the pinned toolchain as not installed. The
// build alone therefore gets RUSTUP_HOME and CARGO_HOME resolved from the real
// home the isolation marker records (ledgerBuildEnvironment); a value the
// developer set is kept, as the guard passes both through. The test
// environment itself is unchanged, and the build keeps the private HOME.
// RUSTUP_HOME is only read (`rustup which` with auto-install off; cargo and
// rustc then run from the toolchain's own bin). CARGO_HOME is only read too:
// the build copies already-cached locked crates from it into the private
// CARGO_HOME of its scratch folder (under the OS temp dir, removed afterwards),
// and cargo runs with that private CARGO_HOME. The one write outside the
// scratch folder is the product: the binary and its provenance in
// packages/harness-runtime/lib/native.
//
//   node scripts/ensure-ledger-native.mjs     build devryan-ledger when it is missing or stale
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync, statSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';
import { sourceDigest } from './build-ledger-native.mjs';
import { readIsolationMarker } from './test-isolation-check.mjs';
import { PACKAGED_LEDGER } from './ledger-native/workspace.mjs';

const repositoryRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const SUPPORTED = new Set(['darwin', 'linux']);

/** `{ fresh: true, build }` or `{ fresh: false, reason }` for the packaged devryan-ledger under `root`. */
export function packagedLedgerState(root = repositoryRoot, { platform = process.platform, arch = process.arch } = {}) {
  const binary = path.join(root, PACKAGED_LEDGER);
  let stat;
  try { stat = statSync(binary); } catch { return { fresh: false, reason: 'missing' }; }
  if (!stat.isFile() || (stat.mode & 0o111) === 0) return { fresh: false, reason: 'missing' };
  let provenance;
  try { provenance = JSON.parse(readFileSync(`${binary}.json`, 'utf8')); } catch { return { fresh: false, reason: 'provenance' }; }
  if (provenance?.schemaVersion !== 1 || provenance.protocol !== 1 || typeof provenance.build !== 'string') return { fresh: false, reason: 'provenance' };
  if (provenance.target !== `${platform}-${arch}`) return { fresh: false, reason: 'target' };
  const bytes = readFileSync(binary);
  if (bytes.length !== provenance.bytes || createHash('sha256').update(bytes).digest('hex') !== provenance.sha256) return { fresh: false, reason: 'hash' };
  if (provenance.build !== `ledger+${sourceDigest(root)}`) return { fresh: false, reason: 'sources' };
  return { fresh: true, build: provenance.build };
}

/**
 * The environment of the ledger build: `environment` itself, except inside a
 * test isolation, where RUSTUP_HOME and CARGO_HOME (when unset) name the real
 * home's toolchain and cargo cache instead of the private HOME's.
 */
export function ledgerBuildEnvironment(environment = process.env) {
  const realHome = readIsolationMarker(environment)?.realHomes[0];
  if (!realHome) return environment;
  return {
    ...environment,
    RUSTUP_HOME: environment.RUSTUP_HOME || path.join(realHome, '.rustup'),
    CARGO_HOME: environment.CARGO_HOME || path.join(realHome, '.cargo'),
  };
}

const packageLedger = (root, environment) => {
  const result = spawnSync(process.execPath, [path.join(root, 'scripts', 'build-ledger-native.mjs'), '--package'], { cwd: root, env: ledgerBuildEnvironment(environment), stdio: ['ignore', 'inherit', 'inherit'] });
  if (result.error || result.status !== 0) throw new Error(`node scripts/build-ledger-native.mjs --package failed${result.error ? `: ${result.error.message}` : ` (exit ${result.status ?? result.signal})`}`);
};

/**
 * Builds devryan-ledger when it is missing or stale; returns the state after.
 * Throws on an unsupported platform, a failed build, or a build that is still not fresh.
 */
export function ensurePackagedLedger({ root = repositoryRoot, platform = process.platform, environment = process.env, build = packageLedger, log = (line) => process.stderr.write(`${line}\n`) } = {}) {
  if (!SUPPORTED.has(platform)) throw new Error(`devryan-ledger runs on macOS and Linux only, not ${platform}`);
  const before = packagedLedgerState(root, { platform });
  if (before.fresh) return before;
  log(`devryan-ledger is ${before.reason === 'missing' ? 'missing' : `stale (${before.reason})`}: building it with node scripts/build-ledger-native.mjs --package`);
  build(root, environment);
  const after = packagedLedgerState(root, { platform });
  if (!after.fresh) throw new Error(`devryan-ledger is still not fresh after its build (${after.reason})`);
  return after;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const state = ensurePackagedLedger();
    console.log(`devryan-ledger is fresh (${state.build}).`);
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  }
}
