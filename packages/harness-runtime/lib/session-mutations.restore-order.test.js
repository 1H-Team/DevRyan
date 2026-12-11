// Decision D25 (X2a): the file-restore proof orders its rows by UTF-16 code
// units, where the ledger before X2a called `localeCompare`. A restore
// prepared under the old order and settled under the new one is the one
// stored effect of the change: its settle recomputes another digest and fails
// closed with `restore_proof_stale`, changes nothing, and the restore can be
// cancelled and made again. The old order is the JavaScript ledger's text
// (the frozen ledger reference's, scripts/ledger-native/ledger-reference.mjs)
// with the two comparators X2a replaced put back (root collation, `en`, the
// order on an English machine), loaded from a copy under the test's temporary
// root; the ledger that settles is the product's, on its devryan-ledger
// process.
import { afterAll, afterEach, expect } from 'bun:test';
import fs from 'node:fs/promises';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { git } from './session-changes-git.js';
import { changeKey } from '../test/ledger-store-reader.js';
import { cleanupRoots, fixture, test } from '../test/session-mutations-fixture.js';
import { openLedgerReference } from '../../../scripts/ledger-native/ledger-reference.mjs';

afterEach(cleanupRoots);
// Bun's test runner does not run exit hooks, so this file closes the reference checkout itself.
let reference = null;
afterAll(() => reference?.close());
const referenceLib = () => (reference ??= openLedgerReference({ owner: 'session-mutations.restore-order.test.js' })).lib;

const CODE_UNITS_ROWS = 'targets.rows.sort((a, b) => a.path < b.path ? -1 : a.path > b.path ? 1 : 0)';
const CODE_UNITS_STAGED = '[...staged].sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0)';

/** The runtime as it ordered before X2a, over the same storage. */
async function localeOrderedRuntime(root, storage) {
  const LIB = referenceLib();
  let text = await fs.readFile(path.join(LIB, 'session-mutations.js'), 'utf8');
  for (const [now, before] of [[CODE_UNITS_ROWS, "targets.rows.sort((a, b) => a.path.localeCompare(b.path, 'en'))"],
    [CODE_UNITS_STAGED, "[...staged].sort(([a], [b]) => a.localeCompare(b, 'en'))"]]) {
    expect(text.split(now).length, `session-mutations.js no longer holds ${now}`).toBe(2);
    text = text.replace(now, before);
  }
  text = text.replace(/from '\.\/([^']+)'/g, (_, file) => `from '${pathToFileURL(path.join(LIB, file)).href}'`);
  const copy = path.join(root, 'locale-ordered-session-mutations.mjs');
  await fs.writeFile(copy, text);
  const { createSessionMutationRuntime } = await import(pathToFileURL(copy).href);
  return createSessionMutationRuntime({ directory: storage });
}

// Names whose code-unit order differs from `en` (case, `_`, letters beyond
// ASCII) and, for the last two, from UTF-8 byte order.
const NAMES = ['Zeta.js', 'alpha.js', '_under.js', 'Ärger.js', 'ж.js', '\u{1d49c}.js', 'ｚ.js'];

const edited = async (names) => {
  const f = await fixture();
  await f.write('kept.js', 'kept\n');
  const lease = await f.begin('a', 'pa', 'write');
  for (const name of names) await fs.writeFile(path.join(lease.viewDirectory, name), `// ${name}\n`);
  await fs.writeFile(path.join(lease.viewDirectory, 'kept.js'), 'kept, edited\n');
  await f.finish(lease);
  const selection = { directory: f.directory, sessionID: 'a', revision: 'review', calls: [{ sessionID: 'a', messageID: 'pa-assistant', callID: 'write' }] };
  const gitDir = path.join(f.storage, changeKey(await fs.realpath(f.directory)), 'git');
  const state = async () => (await git(path.dirname(gitDir), ['--git-dir', gitDir, 'rev-parse', 'refs/devryan/state'])).toString().trim();
  const files = async () => (await fs.readdir(f.directory)).filter((name) => name !== '.git').sort();
  return { f, selection, state, files };
};

test('the proof orders rows by code unit, not by the locale', async () => {
  const { f, selection } = await edited(NAMES);
  const old = await localeOrderedRuntime(f.root, f.storage);
  try {
    const before = await old.previewFileRestore(selection);
    const now = await f.runtime.previewFileRestore(selection);
    expect(now.version).toBe(1);
    expect(now.digest).not.toBe(before.digest);
    // Code-unit order and `en` order of the names differ, which is why the digests do.
    expect([...NAMES].sort((a, b) => a < b ? -1 : a > b ? 1 : 0)).not.toEqual([...NAMES].sort((a, b) => a.localeCompare(b, 'en')));
  } finally { await old.drain(); }
});

test('a restore prepared in the locale order fails closed once at its settle, changes nothing, and is made again', async () => {
  const { f, selection, state, files } = await edited(NAMES);
  const old = await localeOrderedRuntime(f.root, f.storage);
  let prepared;
  try {
    prepared = await old.prepareFileRestore({ ...selection, proof: await old.previewFileRestore(selection) });
  } finally { await old.drain(); }
  expect(prepared).toMatchObject({ kind: 'files', state: 'prepared' });
  const ref = await state(), listed = await files();
  expect(listed).toEqual([...NAMES, 'kept.js'].sort());
  await expect(f.runtime.settleRevert({ directory: f.directory, transactionID: prepared.id, commit: true }))
    .rejects.toMatchObject({ code: 'restore_proof_stale' });
  // Refused before any write: the ledger's state and the project are as they were.
  expect(await state()).toBe(ref);
  expect(await files()).toEqual(listed);
  expect(await f.read('kept.js')).toBe('kept, edited\n');
  expect(await f.runtime.transaction({ directory: f.directory, transactionID: prepared.id })).toMatchObject({ state: 'prepared' });
  // The coordinator cancels a proof refusal; the restore is then made again in the new order.
  await f.runtime.settleRevert({ directory: f.directory, transactionID: prepared.id, commit: false });
  expect(await f.runtime.transaction({ directory: f.directory, transactionID: prepared.id })).toMatchObject({ state: 'cancelled' });
  const again = await f.runtime.prepareFileRestore({ ...selection, revision: 'review-again', proof: await f.runtime.previewFileRestore({ ...selection, revision: 'review-again' }) });
  await f.runtime.settleRevert({ directory: f.directory, transactionID: again.id, commit: true });
  expect(await files()).toEqual(['kept.js']);
  expect(await f.read('kept.js')).toBe('kept\n');
});

test('a restore prepared in the locale order whose rows the two orders agree on settles as before', async () => {
  const { f, selection, files } = await edited(['beta.js', 'gamma-delta.js']);
  const old = await localeOrderedRuntime(f.root, f.storage);
  let prepared;
  try {
    prepared = await old.prepareFileRestore({ ...selection, proof: await old.previewFileRestore(selection) });
  } finally { await old.drain(); }
  await f.runtime.settleRevert({ directory: f.directory, transactionID: prepared.id, commit: true });
  expect(await files()).toEqual(['kept.js']);
});
