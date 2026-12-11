#!/usr/bin/env node
// Writes the method lists of the native ledger's `ready` message
// (packages/harness-runtime/native/ledger/ledger-native/src/methods.rs) from
// the references themselves: every function key of the runtime the ledger
// worker builds, in the worker's order, then (protocol 2) the change
// service's: `changes.open` and each method of the change runtime under the
// `changes.` prefix, sorted (the change reference, CHANGES_REFERENCE_COMMIT;
// the order of the dual run's change arm, changes-process.mjs).
// Constructing either runtime touches no file.
//
//   node scripts/ledger-native/generate-methods.mjs           rewrite the file
//   node scripts/ledger-native/generate-methods.mjs --check   fail when it is stale
import { readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';
import { pathToFileURL } from 'node:url';
import { changesReferenceLib, referenceModule } from './ledger-reference.mjs';

// The JavaScript this arm runs: the frozen ledger reference's (ledger-reference.mjs), never the working tree's.
const { createSessionMutationRuntime } = await referenceModule('session-mutations.js');
const { createSessionChangeRuntime } = await import(pathToFileURL(path.join(changesReferenceLib(), 'session-changes.js')).href);

const repositoryRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
export const METHODS_FILE = 'packages/harness-runtime/native/ledger/ledger-native/src/methods.rs';

/** The runtime's methods as the worker's `ready` lists them. */
export function productMethods() {
  // An absolute storage root is all the factory checks; nothing is created.
  const runtime = createSessionMutationRuntime({ directory: path.join(os.tmpdir(), 'devryan-ledger-methods-unused'), synchronousWalks: true });
  return Object.keys(runtime).filter((name) => typeof runtime[name] === 'function');
}

/** The change service's methods as `ready` lists them after the runtime's. */
export function changeMethods() {
  const runtime = createSessionChangeRuntime({ directory: path.join(os.tmpdir(), 'devryan-ledger-methods-unused') });
  return ['changes.open', ...Object.keys(runtime).filter((name) => typeof runtime[name] === 'function').sort().map((name) => `changes.${name}`)];
}

/** The generated Rust source for the method lists. */
export function methodsSource(methods = productMethods(), changes = changeMethods()) {
  const rows = (list) => list.map((name) => `    ${JSON.stringify(name)},`).join('\n');
  return `//! Every method of the product's ledger runtime, in the order the worker's
//! \`ready\` lists them. Generated from the product by
//! \`node scripts/ledger-native/generate-methods.mjs\`; the build script's
//! contract test fails when it is stale. Do not edit.
#![forbid(unsafe_code)]

pub const METHODS: &[&str] = &[
${rows(methods)}
];

/// The change service's methods (protocol 2): \`changes.open\`, then each
/// method of the change reference's runtime under the \`changes.\` prefix.
pub const CHANGE_METHODS: &[&str] = &[
${rows(changes)}
];
`;
}

/** The tracked file's text, or null when it is missing. */
export function trackedSource(root = repositoryRoot) {
  try { return readFileSync(path.join(root, METHODS_FILE), 'utf8'); } catch { return null; }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const expected = methodsSource();
  if (process.argv.includes('--check')) {
    if (trackedSource() !== expected) {
      console.error(`${METHODS_FILE} is stale; regenerate it with: node scripts/ledger-native/generate-methods.mjs`);
      process.exitCode = 1;
    }
  } else {
    writeFileSync(path.join(repositoryRoot, METHODS_FILE), expected);
    console.log(`Wrote ${METHODS_FILE}.`);
  }
}
