// Decision D25 for the session change runtime (X2d-0): a receipt's patches are
// ordered by UTF-16 code units, where the runtime before X2d-0 called
// `localeCompare`. The order reaches stored data only inside the operation's
// `receiptFingerprint` (the patch records are one key each). The old order is
// the product's own text with the two comparators put back (`en`, the order on
// an English machine), loaded from a copy under the test's temporary root;
// both runtimes share one storage, as a server restarted across the change does.
// The current runtime is the product's, devryan-ledger's change service
// (X2d-4); the old one is that JavaScript copy, in this process.
import { afterEach, beforeEach, expect, test as bunTest } from 'bun:test';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { changeRuntimes } from '../test/change-runtimes.js';
import { changeKey, readLedgerStore } from '../test/ledger-store-reader.js';

const test = (name, run) => bunTest(name, run, 60_000);
const LIB = import.meta.dir;
const CODE_UNITS = 'const byFile = (left, right) => left.file < right.file ? -1 : left.file > right.file ? 1 : 0;';
const LOCALE = "const byFile = (left, right) => left.file.localeCompare(right.file, 'en');";

const changeHosts = changeRuntimes();
let base, directory, storage, runtimes;
beforeEach(async () => {
  base = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-receipt-order-')));
  directory = path.join(base, 'repo'); storage = path.join(base, 'storage'); await fs.mkdir(directory);
  execFileSync('git', ['init', '-q'], { cwd: directory });
  runtimes = [];
});
afterEach(async () => {
  // The scratch is removed on every path (AGENTS.md), a failed drain included.
  try { for (const runtime of runtimes) await runtime.drain(); } finally {
    try { await changeHosts.close(); } finally { await fs.rm(base, { recursive: true, force: true }); }
  }
}, 30_000);

const imported = (text, replacements = {}) => text.replace(/from '\.\/([^']+)'/g, (_, file) =>
  `from '${replacements[file] ?? pathToFileURL(path.join(LIB, file)).href}'`);

/** The runtime as it ordered patches before X2d-0, over `storage`. */
async function localeOrdered() {
  const receipts = await fs.readFile(path.join(LIB, 'session-changes-receipts.js'), 'utf8');
  expect(receipts.split(CODE_UNITS).length, 'session-changes-receipts.js no longer holds the code-unit comparator').toBe(2);
  const receiptsCopy = path.join(base, 'locale-ordered-receipts.mjs');
  await fs.writeFile(receiptsCopy, imported(receipts.replace(CODE_UNITS, LOCALE)));
  const runtimeCopy = path.join(base, 'locale-ordered-session-changes.mjs');
  await fs.writeFile(runtimeCopy, imported(await fs.readFile(path.join(LIB, 'session-changes.js'), 'utf8'),
    { 'session-changes-receipts.js': pathToFileURL(receiptsCopy).href }));
  const { createSessionChangeRuntime: create } = await import(pathToFileURL(runtimeCopy).href);
  const runtime = create({ directory: storage }); runtimes.push(runtime);
  return runtime;
}
const current = () => { const runtime = changeHosts.create({ directory: storage }); runtimes.push(runtime); return runtime; };

const scope = (callID) => ({ directory, sessionID: 'a', messageID: 'm', userMessageID: 'u', callID });
const patch = (file) => ({ path: file, patch: `--- /dev/null\n+++ b/${file}\n@@ -0,0 +1 @@\n+${file}\n` });
const operation = async (callID) => (await readLedgerStore(storage, path.join(storage, changeKey(directory), 'git')))
  .get(`operations/${changeKey(`a\0${callID}`)}.json`);
const summary = (runtime) => runtime.summarize({ directory, rootSessionID: 'a' });

// `_` against letters and case: `en` orders `_c a B`, code units `B _c a`.
const MIXED = ['a.txt', 'B.txt', '_c.txt'];
// One name precomposed and decomposed: distinct strings that `localeCompare` calls equal.
const NFC = 'é.txt', NFD = 'é.txt';

test('a new receipt is fingerprinted with its patches in code-unit order, not the locale order', async () => {
  expect([...MIXED].sort((a, b) => a.localeCompare(b, 'en'))).not.toEqual([...MIXED].sort());
  await current().recordReceipt({ ...scope('new'), files: MIXED.map(patch) });
  const stored = await operation('new');
  const db = await readLedgerStore(storage, path.join(storage, changeKey(directory), 'git'));
  const patches = [];
  for await (const { value } of db.entries(`receipt-patches/${stored.id}`)) patches.push(value);
  expect(patches.map(entry => entry.file).sort()).toEqual([...MIXED].sort());
  const fingerprint = (order) => changeKey(JSON.stringify({ before: stored.before, after: stored.after,
    patches: [...patches].sort((left, right) => order(left.file, right.file)) }));
  expect(stored.receiptFingerprint).toBe(fingerprint((a, b) => a < b ? -1 : a > b ? 1 : 0));
  expect(stored.receiptFingerprint).not.toBe(fingerprint((a, b) => a.localeCompare(b, 'en')));
});

test('a receipt stored before the change keeps its fingerprint and summary revision after it', async () => {
  const old = await localeOrdered();
  await old.recordReceipt({ ...scope('stored'), complete: false, files: MIXED.map(patch) });
  const before = await operation('stored'), revision = (await summary(old)).revision;
  const now = current();
  // Read after the change: nothing stored is rewritten.
  expect((await summary(now)).revision).toBe(revision);
  expect(await operation('stored')).toEqual(before);
  // The same delivery is skipped by its input fingerprint; the same files in
  // another order reach the stored-receipt comparison, which sorts both lists
  // alike, so it neither conflicts nor rewrites the record.
  await now.recordReceipt({ ...scope('stored'), complete: false, files: MIXED.map(patch) });
  await now.recordReceipt({ ...scope('stored'), complete: false, files: MIXED.toReversed().map(patch) });
  expect(await operation('stored')).toEqual(before);
  expect((await summary(now)).revision).toBe(revision);
  // A delivery that does change the record (here its completion) recomputes
  // the fingerprint in the new order; the revision moves, as it does when the
  // old runtime folds the same delivery.
  await now.recordReceipt({ ...scope('stored'), files: MIXED.map(patch) });
  const completed = await operation('stored');
  expect(completed.receiptComplete).toBe(true); expect(completed.receiptConflict).toBeUndefined();
  expect(completed.receiptFingerprint).not.toBe(before.receiptFingerprint);
  const moved = (await summary(now)).revision;
  expect(moved).not.toBe(revision);
  await fs.rm(storage, { recursive: true, force: true });
  const reference = await localeOrdered();
  await reference.recordReceipt({ ...scope('stored'), complete: false, files: MIXED.map(patch) });
  const unchanged = (await summary(reference)).revision;
  await reference.recordReceipt({ ...scope('stored'), files: MIXED.map(patch) });
  expect((await summary(reference)).revision).not.toBe(unchanged);
});

test('names that compare equal under the locale no longer make a re-delivery a permanent receipt_conflict', async () => {
  expect(NFC.localeCompare(NFD, 'en')).toBe(0);
  // The same two files delivered twice, in both input orders. The stored
  // patches are read back in key order (by the digest of each name), so under
  // the locale order exactly one of the two re-deliveries compares unequal.
  const deliver = async (runtime, call) => {
    await runtime.recordReceipt({ ...scope(`${call}-1`), files: [NFC, NFD].map(patch) });
    await runtime.recordReceipt({ ...scope(`${call}-1`), files: [NFD, NFC].map(patch) });
    await runtime.recordReceipt({ ...scope(`${call}-2`), files: [NFD, NFC].map(patch) });
    await runtime.recordReceipt({ ...scope(`${call}-2`), files: [NFC, NFD].map(patch) });
    return [(await operation(`${call}-1`)).receiptConflict === true, (await operation(`${call}-2`)).receiptConflict === true];
  };
  const before = await deliver(await localeOrdered(), 'old');
  expect(before.filter(Boolean)).toHaveLength(1);
  expect((await summary(current())).reasons).toContain('receipt_conflict');
  await fs.rm(storage, { recursive: true, force: true });
  expect(await deliver(current(), 'new')).toEqual([false, false]);
  expect((await summary(current())).reasons).not.toContain('receipt_conflict');
});
