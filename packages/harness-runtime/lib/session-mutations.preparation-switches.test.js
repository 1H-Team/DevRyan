// Preparation and publication behind the ledger's switches, at the seam: the
// product's host and its devryan-ledger process, which reads each switch from
// its own environment when it starts (withLedgerEnv; a whole test under
// withEnv when the first call starts the process). These are the internal
// JavaScript ledger tests X2c re-expressed before deleting them
// (docs/LEDGER_X2C_DELETION.md): session-mutations-views (persistent object
// verification, its kill switch, a cancelled preparation, re-stamp batches),
// ancestry-compaction (its kill switch), baseline-cache (a moved lease ref)
// and latency-budget (the read-only shell). What they read is what the seam
// shows: summary steps, diagnostics, results, the files on disk and the
// ledger's store.
import { afterAll, afterEach, expect } from 'bun:test';
import fs from 'node:fs/promises';
import path from 'node:path';
import { git } from './session-changes-git.js';
import { changeKey, openChangeStore } from './session-changes-store.js';
import { withExecutionAdmission, withExecutionPreparation, withExecutionTiming } from './execution-admission.js';
import { cleanupRoots, fixture, manyFiles, test, withEnv, withLedgerEnv } from '../test/session-mutations-fixture.js';
import { pathToFileURL } from 'node:url';
import { openLedgerReference } from '../../../scripts/ledger-native/ledger-reference.mjs';

afterEach(cleanupRoots);
// Bun's test runner does not run exit hooks, so this file closes the reference checkout itself.
let reference = null;
afterAll(() => reference?.close());
/** The row decoder of the frozen reference: reads the planted rows back (the product has no JavaScript one since X2c). */
const decodeRows = async (rows) => {
  reference ??= openLedgerReference({ owner: 'session-mutations.preparation-switches.test.js' });
  return (await import(pathToFileURL(path.join(reference.lib, 'session-mutation-text.js')).href)).decodeMutationRunRows(rows);
};

const ledgerRoot = async (f) => path.join(f.storage, changeKey(await fs.realpath(f.directory)));
const store = async (f, options) => { const root = await ledgerRoot(f); return openChangeStore(root, path.join(root, 'git'), options); };
const stepsOf = (record) => Object.fromEntries(String(record?.steps ?? '').split(',').filter(Boolean).map((step) => {
  const [phase, value] = step.split(':');
  return [phase, Number(value.split('/')[0])];
}));
const terminate = (lease) => fs.writeFile(path.join(path.dirname(lease.viewDirectory), 'termination.json'),
  JSON.stringify({ terminated: true, confined: true, exitCode: 0, cancelled: false }), { flag: 'wx', mode: 0o600 });
/** Claims, optionally edits, terminates and publishes a process lease; the finish summary steps with the result. */
const publish = async (f, lease, edit) => {
  await f.runtime.claimLease({ directory: f.directory, token: lease.token, kind: 'process' });
  await edit?.(lease.viewDirectory);
  await terminate(lease);
  const records = [];
  const result = await withExecutionTiming({ sessionID: lease.scope.sessionID, callID: lease.scope.callID },
    () => f.runtime.finish({ directory: f.directory, token: lease.token }),
    { phase: 'finish', minMs: 0, onDiagnostic: (record) => records.push(record) });
  await f.runtime.cleanupLease({ directory: f.directory, token: lease.token });
  return { result, steps: stepsOf(records.find((record) => record.phase === 'finish' && record.state === 'completed')) };
};
let calls = 0;
const input = (f, extra = {}) => { calls += 1; return { directory: f.directory, sessionID: `s${calls}`, userMessageID: `p${calls}`, messageID: `m${calls}`, callID: `c${calls}`, ...extra }; };
/** One preparation under the execution preparation context: the lease and its summary steps. */
const prepared = async (f) => {
  const records = [], call = input(f);
  const lease = await withExecutionPreparation(call, () => f.runtime.begin(call), { onDiagnostic: (record) => records.push(record), summary: { minMs: 0 } });
  return { lease, steps: stepsOf(records.find((record) => record.phase === 'preparation' && record.state === 'completed')) };
};
/** One preparation under the admission context: the lease, the admission steps and every diagnostic record. */
const admitted = async (f) => {
  const records = [], call = input(f);
  const lease = await withExecutionAdmission(call, () => f.runtime.begin(call),
    { timeoutMs: 110_000, onDiagnostic: (record) => records.push(record), summary: { minMs: 0 } });
  return { lease, records, steps: stepsOf(records.find((record) => record.phase === 'admission' && record.state === 'completed')) };
};
const put = async (f, name, value) => {
  await fs.mkdir(path.dirname(path.join(f.directory, name)), { recursive: true });
  await fs.writeFile(path.join(f.directory, name), value);
};

test('verified object identities survive a restart, and a changed object is rehashed and refused', async () => {
  const f = await fixture();
  for (let index = 0; index < 40; index += 1) await put(f, `many/${index}.txt`, `file ${index}`);
  await publish(f, (await prepared(f)).lease);
  const ledger = await ledgerRoot(f);
  expect((await fs.stat(path.join(ledger, 'verified-objects.v1'))).mode & 0o777).toBe(0o600);

  // A new process: nothing verified in memory, the persisted identities load.
  const restarted = await withLedgerEnv(f, {}, async () => {
    const each = await prepared(f);
    await publish(f, each.lease);
    return each.steps;
  });
  expect(restarted.view_copied).toBeGreaterThanOrEqual(40);
  expect(restarted.object_verify_hashed ?? 0).toBe(0);

  // A rewritten object changes its identity, so a new process hashes it and refuses it.
  const [objectHash] = (await fs.readdir(path.join(ledger, 'objects'))).filter((name) => /^[a-f0-9]{64}$/.test(name));
  await fs.writeFile(path.join(ledger, 'objects', objectHash), 'corrupted');
  await withLedgerEnv(f, {}, async () => {
    await expect(prepared(f)).rejects.toMatchObject({ code: 'invalid_change_record' });
  });
});

test('the persistent verification kill switch rehashes objects after a restart', async () => {
  const f = await fixture();
  for (let index = 0; index < 10; index += 1) await put(f, `few/${index}.txt`, `file ${index}`);
  await publish(f, (await prepared(f)).lease);
  const steps = await withLedgerEnv(f, { DEVRYAN_PERSISTENT_OBJECT_VERIFY: '0' }, async () => {
    const each = await prepared(f);
    await publish(f, each.lease);
    return each.steps;
  });
  expect(steps.object_verify_hashed).toBeGreaterThanOrEqual(10);
});

test('a cancelled fast preparation cleans up and the next call prepares normally', async () => {
  const f = await fixture();
  for (let index = 0; index < 200; index += 1) await put(f, `many/${index}.txt`, `file ${index}`);
  await publish(f, (await prepared(f)).lease);

  const controller = new AbortController(), call = input(f);
  const attempt = withExecutionAdmission(call, () => f.runtime.begin(call), { signal: controller.signal, timeoutMs: 60_000 });
  setTimeout(() => controller.abort(Object.assign(new Error('cancelled'), { code: 'execution_cancelled' })), 5);
  await attempt.then(() => {}, () => {});

  const next = (await prepared(f)).lease;
  expect(await fs.readFile(path.join(next.viewDirectory, 'many/199.txt'), 'utf8')).toBe('file 199');
  expect((await publish(f, next)).result.files).toEqual([]);
});

test('identical-content re-stamps install in large batches while content changes keep small batches', async () => {
  const f = await fixture();
  const count = 600;
  const restamp = async () => {
    for (let index = 0; index < count; index += 1) {
      const file = path.join(f.directory, `restamp/${index}.txt`);
      await fs.rm(file); await fs.writeFile(file, `same ${index}`);
    }
  };
  for (let index = 0; index < count; index += 1) await put(f, `restamp/${index}.txt`, `same ${index}`);
  const first = await admitted(f);
  await publish(f, first.lease);
  expect(first.steps.view_files).toBe(1);
  expect(first.steps.view_git).toBe(1);
  expect(first.steps.view_inputs).toBe(1);

  // Identical bytes, new inode/ctime: every row is a re-stamp.
  await restamp();
  const batched = await admitted(f);
  // Reservation, pin and ready transactions commit on every call; the whole
  // re-stamp adds exactly one install.
  expect(batched.steps.ledger_commit).toBe(4);
  expect(batched.records.some((record) => record.phase === 'reconciliation_restamp' && record.count === count)).toBe(true);
  await publish(f, batched.lease);

  const settled = await admitted(f);
  expect(settled.steps.ledger_commit).toBe(3);
  await publish(f, settled.lease);

  await restamp();
  await withLedgerEnv(f, { DEVRYAN_LEDGER_RESTAMP_BATCH: '0' }, async () => {
    const legacy = await admitted(f);
    expect(legacy.steps.ledger_commit).toBe(Math.ceil(count / 128) + 3);
    await publish(f, legacy.lease);
  });

  for (let index = 0; index < 300; index += 1) await put(f, `restamp/${index}.txt`, `changed ${index}`);
  const changed = await admitted(f);
  expect(changed.steps.ledger_commit).toBe(Math.ceil(300 / 128) + 3);
  expect(changed.records.some((record) => record.phase === 'reconciliation_install' && record.count === 300)).toBe(true);
  expect(await fs.readFile(path.join(changed.lease.viewDirectory, 'restamp/0.txt'), 'utf8')).toBe('changed 0');
  await publish(f, changed.lease);
}, 180_000);

// Every edit rewrites the same six lines; `header` and `footer` stay.
const version = (number) => `header\n${Array.from({ length: 6 }, (_, line) => `line ${line} version ${number}\n`).join('')}footer\n`;
const documentID = async (db, file) => {
  for await (const { value } of db.entries('files')) if (value.published?.path === file) return value.id;
  throw new Error(`no document for ${file}`);
};
const pagesOf = async (db, id) => {
  const pages = [];
  for await (const { value } of db.entries(`runs/${id}`)) pages.push(value);
  return pages;
};
const runsOf = (pages) => decodeRows(pages.filter((page, index) => !(index === 0 && page.format === 'ancestry')).flat());
const entries = (runs) => runs.reduce((sum, run) => sum + run.replaces.length, 0);

test('the ancestry compaction kill switch leaves stored closures and writes no stamp', async () => {
  await withEnv({ DEVRYAN_LEDGER_BASELINE_REFS: '0', DEVRYAN_LEDGER_ANCESTRY_COMPACTION: '0' }, async () => {
    // Maintenance runs only when the test asks (a commit count it never reaches).
    const f = await fixture({ maintenance: { commits: 1_000_000_000 } }), file = 'hot.txt';
    await f.write(file, version(0));
    for (let number = 1; number <= 20; number++) {
      const lease = await f.begin('s', `p${number}`, `p${number}-call`);
      await fs.writeFile(path.join(lease.viewDirectory, file), version(number));
      await f.finish(lease);
    }
    // Rewrite the document as a host before direct ancestry stored it: every
    // run lists its whole closure, in unfenced format 1 rows.
    let db = await store(f);
    const id = await documentID(db, file), runs = await runsOf(await pagesOf(db, id));
    const byId = new Map();
    for (const run of runs) { const same = byId.get(run.id); if (same) same.push(run); else byId.set(run.id, [run]); }
    const closure = (list) => {
      const seen = new Map();
      const visit = (range) => {
        const key = `${range.id}:${range.start}:${range.length}`;
        if (seen.has(key)) return;
        seen.set(key, range);
        for (const run of byId.get(range.id) ?? []) {
          if (run.start >= range.start && run.start < range.start + range.length) for (const ancestor of run.replaces) visit(ancestor);
        }
      };
      for (const range of list) visit(range);
      return [...seen.values()];
    };
    const rows = runs.flatMap(({ text, ...metadata }) => Array.from({ length: Math.ceil(text.length / 32_768) }, (_, chunk) => ({
      ...metadata, replaces: closure(metadata.replaces), start: metadata.start + chunk * 32_768,
      bytes: Buffer.from(text.slice(chunk * 32_768, (chunk + 1) * 32_768), 'latin1').toString('base64') })));
    await db.setList(`runs/${id}`, rows);
    await db.commit();
    const planted = entries(rows);
    expect(planted).toBeGreaterThan(entries(runs));

    await f.runtime.maintainLedger({ directory: f.directory });
    db = await store(f);
    const pages = await pagesOf(db, id);
    expect(pages.every(Array.isArray)).toBe(true);
    expect(entries(await runsOf(pages))).toBe(planted);
    await expect(fs.access(path.join(await ledgerRoot(f), 'ancestry-compacted'))).rejects.toMatchObject({ code: 'ENOENT' });
  });
}, 120_000);

test('a lease ref that no longer names the committed view tree publishes from the durable rows', async () => withEnv({ DEVRYAN_PREPARED_BASELINE_REUSE: '1' }, async () => {
  const f = await fixture();
  await manyFiles(f, 20);
  const edit = (view) => fs.appendFile(path.join(view, 'd0/e0/f0.txt'), 'edited\n');
  // The lease whose ref still names its tree publishes from its prepared baseline.
  const kept = await publish(f, await f.begin('s', 'u0', 'c0', { kind: 'process' }), edit);
  expect(kept.steps.finish_baseline_prepared).toBeGreaterThan(0);
  const lease = await f.begin('s', 'u1', 'c1', { kind: 'process' });
  // Move the lease ref to another tree holding the same base rows.
  const db = await store(f, { ref: lease.snapshotRef });
  db.set('probe/marker.json', { moved: true });
  await db.commit();
  const { result, steps } = await publish(f, lease, edit);
  expect(steps.finish_baseline_prepared).toBe(0);
  expect(result.files).toEqual([{ path: 'd0/e0/f0.txt', status: 'modified' }]);
  expect(await f.read('d0/e0/f0.txt')).toBe('line 0\nedited\nedited\n');
}));

test('read-only shell: no reconciliation, no view copy, and an empty publication', async () => {
  const f = await fixture();
  await manyFiles(f, 60);
  const stateCommits = async () => Number((await git(path.join(await ledgerRoot(f), 'git'), ['rev-list', '--count', 'refs/devryan/state'])).toString().trim());
  const shell = async (index) => {
    const records = [];
    const lease = await withExecutionPreparation({ directory: f.directory, sessionID: 's', callID: `r${index}`, kind: 'shell' },
      () => f.begin('s', `r${index}`, `shell${index}`, { kind: 'process', preparation: 'read-only' }),
      { onDiagnostic: (record) => records.push(record), summary: { minMs: 0 } });
    expect(lease).toMatchObject({ state: 'ready', preparation: 'read-only' });
    // The private view is empty: the command reads the live project instead.
    expect(await fs.readdir(lease.viewDirectory)).toEqual([]);
    await f.runtime.claimLease({ directory: f.directory, token: lease.token, kind: 'process' });
    // Nothing a read-only lease's view holds is ever published.
    await fs.writeFile(path.join(lease.viewDirectory, 'stray.txt'), 'never published');
    await terminate(lease);
    expect((await f.finish(lease)).files).toEqual([]);
    expect((await f.runtime.executionReceipt({ directory: f.directory, token: lease.token })).files).toEqual([]);
    await f.runtime.cleanupLease({ directory: f.directory, token: lease.token });
    return records.find((record) => record.phase === 'preparation' && record.state === 'completed');
  };
  await shell(0);
  const before = await stateCommits();
  const summary = await shell(1);
  // The phases that cost 2.5 s (reconciliation) and 3.8 s (view_files) at p50 in live QA never run.
  for (const phase of ['reconciliation', 'view_files', 'view_commit', 'view_git', 'view_inputs']) expect(summary.steps).not.toContain(`${phase}:`);
  // Reserve, ready, claim, publication, cleanup; no pin and no view Git repository.
  expect(await stateCommits() - before).toBeLessThanOrEqual(5);
  expect(await fs.access(path.join(f.directory, 'stray.txt')).then(() => true, () => false)).toBe(false);
  // A read-only lease cannot be claimed as a control call, nor reserved as one.
  const other = await f.begin('s', 'r2', 'shell2', { kind: 'process', preparation: 'read-only' });
  await expect(f.runtime.claimLease({ directory: f.directory, token: other.token, kind: 'control' })).rejects.toMatchObject({ code: 'capture_identity_mismatch' });
  await expect(f.begin('s', 'r3', 'shell3', { kind: 'control', preparation: 'read-only' })).rejects.toMatchObject({ code: 'invalid_capture_identity' });
  await expect(f.begin('s', 'r2', 'shell2', { kind: 'process' })).rejects.toMatchObject({ code: 'capture_identity_mismatch' });
});
