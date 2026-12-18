// Shared fixture for the session-mutations suites (one file per concern so
// Bun schedules them on separate workers). Each test gets a fresh repository,
// copied from a template rather than `git init`, and fresh private storage.
// The ledger is the product's: the session mutation host and its
// `devryan-ledger` process (createSessionMutationHost), closed after each
// test; what it left on disk is read by Git plumbing (ledger-store-reader.js),
// never through the JavaScript ledger.
import { test as bunTest } from 'bun:test';
import { assertTestIsolation } from '../../../scripts/test-isolation-check.mjs';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { initGitRepository } from '../../../scripts/test-git-template.mjs';
import { ledgerHosts } from './ledger-hosts.js';
import { changeKey, readLedgerStore } from './ledger-store-reader.js';

// A `bun test` started inside a source subfolder reads no bunfig.toml, so the
// test isolation preload never ran there: this shared setup stops such a run
// with the same explanation (scripts/test-isolation-check.mjs).
assertTestIsolation({ selectors: false });

export const roots = [];
const hosts = ledgerHosts();
/** A ledger on the product's host (its own `devryan-ledger` process), closed by `cleanupRoots`. */
export const createLedger = (options) => hosts.create(options);
/** A test with the suite's 60 s budget. */
export const test = (name, body, timeout = 60_000) => bunTest(name, body, timeout);
/** Register in each test file: `afterEach(cleanupRoots)` (a shared module loads once per process). */
export const cleanupRoots = async () => {
  await hosts.close();
  await Promise.all(roots.splice(0).map((root) => fs.rm(root, { recursive: true, force: true })));
};
// Small batches so tests cross install-batch boundaries with ~150 files (a few commits each), not thousands.
export const SMALL_BATCHES = Object.freeze({ install: 32, initialInstall: 64 });
/** `ledger` makes the runtime: the product's host by default (test/javascript-ledger.js for the X2c blockers). */
export async function fixture(options = {}, { ledger = createLedger } = {}) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-mutations-')); roots.push(root);
  const directory = path.join(root, 'project'), storage = path.join(root, 'private');
  await initGitRepository(directory);
  // The helpers call `f.runtime`, which withLedgerEnv replaces for its action.
  const f = { runtime: ledger({ directory: storage, ...options }), options, root, directory, storage };
  f.begin = (sessionID, userMessageID, callID, extra = {}) => f.runtime.begin({ directory, sessionID, userMessageID,
    messageID: `${userMessageID}-assistant`, callID, ...extra });
  f.finish = (lease) => f.runtime.finish({ directory, token: lease.token });
  f.revert = async (sessionID, messageID) => {
    const tx = await f.runtime.prepareRevert({ directory, sessionID, messageID });
    return f.runtime.settleRevert({ directory, transactionID: tx.id, commit: true });
  };
  f.read = (name) => fs.readFile(path.join(directory, name), 'utf8');
  f.write = (name, text) => fs.writeFile(path.join(directory, name), text);
  return f;
}

export async function ledgerState(f) {
  const root = path.join(f.storage, changeKey(await fs.realpath(f.directory)));
  const db = await readLedgerStore(root);
  const state = {};
  for await (const { value } of db.entries('files')) {
    if (!value.published) continue;
    let revisions = 0; for await (const _ of db.list(`revisions/${value.id}`)) revisions += 1;
    const text = [];
    for await (const { value: page } of db.entries(`runs/${value.id}`)) {
      if (!Array.isArray(page)) {
        // A format page (direct ancestry) precedes rows; only a baseline marker carries text.
        if (page.format === 'ancestry') continue;
        text.push((await fs.readFile(path.join(root, 'objects', page.baseline))).toString('latin1')); continue;
      }
      for (const run of page) text.push(Buffer.from(run.bytes, 'base64').toString('latin1'));
    }
    state[value.published.path] = { hash: value.published.hash, mode: value.published.mode, deleted: Boolean(value.published.deleted), revisions, text: text.join('') };
  }
  return state;
}
export async function manyFiles(f, count) {
  for (let index = 0; index < count; index += 1) {
    const directory = path.join(f.directory, `d${index % 17}`, `e${index % 5}`);
    await fs.mkdir(directory, { recursive: true });
    await fs.writeFile(path.join(directory, `f${index}.txt`), `line ${index}\n`.repeat(1 + (index % 4)));
  }
  await fs.writeFile(path.join(f.directory, 'bin.dat'), Buffer.from([0, 1, 2, 255]));
  await fs.writeFile(path.join(f.directory, 'run.sh'), '#!/bin/sh\necho hi\n', { mode: 0o755 });
  await fs.symlink('d0/e0/f0.txt', path.join(f.directory, 'link'));
}
export const withEnv = async (values, action) => {
  const previous = Object.fromEntries(Object.keys(values).map((name) => [name, process.env[name]]));
  Object.assign(process.env, values);
  try { return await action(); }
  finally { for (const [name, value] of Object.entries(previous)) { if (value === undefined) delete process.env[name]; else process.env[name] = value; } }
};
/**
 * `action` with `values` in the environment of the ledger it calls. The
 * native ledger reads its switches (DEVRYAN_VIEW_REUSE, DEVRYAN_LEDGER_PACK,
 * ...) from its own process environment, fixed when the process starts, so
 * for the action `f.runtime` is a second ledger on the same storage whose
 * process starts under `values`; it is drained and closed afterwards and
 * `f.runtime` is the first ledger again.
 */
export const withLedgerEnv = (f, values, action) => withEnv(values, async () => {
  const outer = f.runtime, inner = createLedger({ directory: f.storage, ...f.options });
  f.runtime = inner;
  try { return await action(); }
  finally { f.runtime = outer; await inner.drain(); await inner.close(); }
});

