#!/usr/bin/env node
// The files whose change reruns the native ledger's verify: fast validate's
// `ledger-native` command and CI's two "Rust native ledger I/O" steps (whose
// pull-request filter prints this list). They are the Rust workspace and the
// ledger core it builds on, the pin of the frozen JavaScript reference it must
// stay equal to (ledger-reference.mjs: the JavaScript arms load the ledger
// from a checkout of that commit, never from the working tree), the product
// modules the Rust mirrors and X2c keeps (the lock, the store, its trees and
// Git runner, object durability, the stall clock), the product host's
// transport modules, and every local module the build script and the
// differential tests load, the
// isolation preload the verify starts them with included. The build script's
// contract test follows those imports and fails when one is missing here.
// A product module the tests load is listed itself; its own imports are the
// product's and are gated by its package's tests, and the product modules the
// isolation guard imports for its canary (which the verify never runs) are not
// inputs. Files a test starts by path rather than imports (the product's
// worker under the stdio process, that process's module hooks) are listed
// too (the product host the dual-run arm records through, the identifier
// protocol the crash preload requires). The extended run (the build
// script's --extended) is not the gate: what only it loads, such as the
// aged-profile corpus, the coverage scenarios and the segment sweep, is not
// listed, and the contract test fails on a listed file the verify does not
// load.
//
//   node scripts/ledger-native/inputs.mjs   prints the list, space-separated, as git pathspecs
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

/** Inputs: a path ending in `/` is a directory prefix; any other is one file. */
export const LEDGER_NATIVE_INPUTS = Object.freeze([
  'packages/harness-runtime/native/ledger/',
  'packages/harness-runtime/native/ledger-core/',
  'packages/harness-runtime/lib/atomic-file.js',
  'packages/harness-runtime/lib/execution-admission.js',
  'packages/harness-runtime/lib/host-stall-clock.js',
  'packages/harness-runtime/lib/native-ledger-owner.js',
  'packages/harness-runtime/lib/object-durability.js',
  'packages/harness-runtime/lib/session-change-native.js',
  'packages/harness-runtime/lib/session-changes-git.js',
  'packages/harness-runtime/lib/session-changes-store.js',
  'packages/harness-runtime/lib/session-changes-trees.js',
  'packages/harness-runtime/lib/session-mutation-host.js',
  'packages/harness-runtime/lib/session-mutation-line.js',
  'packages/harness-runtime/lib/session-mutation-native.js',
  'packages/harness-runtime/lib/session-mutation-wire.js',
  'packages/harness-runtime/lib/session-revert-coordinator.js',
  'scripts/build-ledger-native.mjs',
  'scripts/ledger-native/',
  'scripts/build-ledger-core.mjs',
  'scripts/ledger-dual-run/changes-compare.mjs',
  'scripts/ledger-dual-run/changes-harness.mjs',
  'scripts/ledger-dual-run/changes-process.mjs',
  'scripts/ledger-dual-run/changes-recorder.mjs',
  'scripts/ledger-dual-run/changes-replay.mjs',
  'scripts/ledger-dual-run/changes-scenarios.mjs',
  'scripts/ledger-dual-run/changes-segments.mjs',
  'scripts/ledger-dual-run/changes-service.mjs',
  'scripts/ledger-dual-run/compaction-writer.mjs',
  'scripts/ledger-dual-run/dual-run-arm.mjs',
  'scripts/ledger-dual-run/dual-run-codec.mjs',
  'scripts/ledger-dual-run/dual-run-compare.mjs',
  'scripts/ledger-dual-run/dual-run-fixture.mjs',
  'scripts/ledger-dual-run/dual-run-git-shim.mjs',
  'scripts/ledger-dual-run/dual-run-identity.mjs',
  'scripts/ledger-dual-run/dual-run-ids.cjs',
  'scripts/ledger-dual-run/dual-run-runner.mjs',
  'scripts/ledger-dual-run/dual-run-scenarios.mjs',
  'scripts/ledger-dual-run/dual-run-segments.mjs',
  'scripts/ledger-dual-run/dual-run-snapshot.mjs',
  'scripts/ledger-dual-run/dual-run.mjs',
  'scripts/ledger-dual-run/ledger-preload.cjs',
  'scripts/ledger-dual-run/ledger-process-hooks.mjs',
  'scripts/ledger-dual-run/ledger-process.mjs',
  'scripts/ledger-dual-run/reference-host.mjs',
  'scripts/ledger-dual-run/release-rules.mjs',
  'scripts/ledger-dual-run/worker-threads-shim.mjs',
  'scripts/qa/run-root.mjs',
  'scripts/test-isolation-check.mjs',
  'scripts/test-isolation-guard.mjs',
  'scripts/test-isolation-preload.mjs',
]);

/** Whether a repository-relative POSIX path is an input of the native ledger's verify. */
export const isLedgerNativeInput = (file) => LEDGER_NATIVE_INPUTS.some((input) => (input.endsWith('/') ? file.startsWith(input) : file === input));

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.stdout.write(`${LEDGER_NATIVE_INPUTS.join(' ')}\n`);
}
