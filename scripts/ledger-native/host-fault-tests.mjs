// The ledger's fault-injection tests (plan package X2b-fix, finding 6), on
// the product host and the test-hooks build of devryan-ledger. Each of them
// ran on the JavaScript ledger, in its suite of
// packages/harness-runtime/lib, with a `node:fs` spy (`spyOn(fs, …)`) that
// delayed, failed, counted or interleaved the ledger's own file calls; a
// spy in the test's process cannot reach the ledger's process. Here the
// same spy is the host's test-only `fsFaults` option: the test-hooks build
// asks the host before each named call (`fs-fault`, the fault seams of
// seams.rs; session-mutation-native.js) and the spy's body answers, so the
// tests are the suites' own, with the spy moved. Not a lane test: it needs
// the test-hooks build, so the native verify runs it
// (host-transport-differential.mjs starts this file under `bun test` with
// that build in DEVRYAN_LEDGER_NATIVE_PATH).
import { afterEach, describe, expect, test as bunTest } from 'bun:test';
import { createHash, randomUUID } from 'node:crypto';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { git } from '../../packages/harness-runtime/lib/session-changes-git.js';
import { openChangeStore } from '../../packages/harness-runtime/lib/session-changes-store.js';
import { withExecutionAdmission, withExecutionPreparation } from '../../packages/harness-runtime/lib/execution-admission.js';
import { changeKey, readLedgerStore } from '../../packages/harness-runtime/test/ledger-store-reader.js';
import { cleanupRoots, createLedger, fixture, ledgerState, manyFiles, SMALL_BATCHES, test, withEnv, withLedgerEnv } from '../../packages/harness-runtime/test/session-mutations-fixture.js';

if (!process.env.DEVRYAN_LEDGER_NATIVE_PATH) throw new Error('the fault tests need the test-hooks devryan-ledger in DEVRYAN_LEDGER_NATIVE_PATH (host-transport-differential.mjs sets it)');

afterEach(cleanupRoots);

/**
 * A spy on the ledger process's `node:fs` calls `ops`: `options` go to the
 * ledger; `set(fn)` is `mockImplementation` (`fn({ op, path })` runs before
 * the call: a throw fails it, an object is what `statfs` resolves to),
 * `restore()` is `mockRestore` (calls run unchanged again).
 */
const fsSpy = (ops) => {
  let handler = null;
  return { options: { fsFaults: { ops, on: (call) => handler?.(call) } }, set: (fn) => { handler = fn; }, restore: () => { handler = null; } };
};

/**
 * The ledger's project and view walks list directories with synchronous
 * calls, as the worker's runtime did (`synchronousWalks: true`,
 * session-mutation-worker.js); the `readdir` spies were written against the
 * inline runtime's asynchronous walks, which the ledger runs with
 * DEVRYAN_LEDGER_SYNC_WALKS=0 in its environment (read when its process
 * starts: at the test's first call, inside `body`).
 */
const asyncWalks = (body) => () => withEnv({ DEVRYAN_LEDGER_SYNC_WALKS: '0' }, body);

describe('session-mutations-lock-timing', () => {
  const roots = [];
  afterEach(async () => { await Promise.all(roots.splice(0).map((root) => fs.rm(root, { recursive: true, force: true }))); });
  const lockFixture = async (options) => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-lock-timing-')); roots.push(root);
    const directory = path.join(root, 'project'), storage = path.join(root, 'private');
    await fs.mkdir(directory); await git(directory, ['init', '--quiet']);
    const timings = [], diagnostics = [];
    const runtime = createLedger({ directory: storage, onLockTiming: (timing) => timings.push(timing),
      onDiagnostic: (record) => diagnostics.push(record), ...options });
    return { runtime, directory, timings, diagnostics };
  };
  // Delay directory setup inside the transaction; snapshot HEAD reads do not hold the lock.
  const holdFirstTransaction = (spy, ms) => {
    let held = false;
    spy.set(async ({ path: file }) => {
      if (!held && await fs.access(path.join(String(file), 'owner.lock')).then(() => true, () => false)) {
        held = true;
        await new Promise((resolve) => setTimeout(resolve, ms));
      }
    });
    return spy;
  };

  test('native registration outside any execution context reports lock wait and hold time, and journals contention', async () => {
    const mkdir = fsSpy(['mkdir']);
    const f = await lockFixture(mkdir.options);
    const spy = holdFirstTransaction(mkdir, 300);
    try {
      await Promise.all([
        f.runtime.registerNativeSession({ directory: f.directory, sessionID: 'ses_first' }),
        f.runtime.registerNativeSession({ directory: f.directory, sessionID: 'ses_second' }),
      ]);
    } finally { spy.restore(); }
    expect(f.timings).toHaveLength(2);
    for (const timing of f.timings) expect(timing).toMatchObject({ operation: 'registerNativeSession', wrote: true, failed: false });
    expect(f.timings.map((timing) => timing.sessionID).sort()).toEqual(['ses_first', 'ses_second']);
    // Whichever acquired first held the lock; the other queued behind it.
    const [holder, waiter] = [...f.timings].sort((a, b) => b.holdMs - a.holdMs);
    expect(holder.holdMs).toBeGreaterThanOrEqual(290);
    expect(waiter.waitMs).toBeGreaterThanOrEqual(250);
    expect(waiter.queueMs).toBeLessThanOrEqual(waiter.waitMs);
    // No admission summary carries them, so the slow acquisitions are journaled here.
    const journaled = f.diagnostics.filter((record) => record.phase === 'ledger_lock');
    expect(journaled).toEqual(expect.arrayContaining([
      expect.objectContaining({ state: 'completed', slow: true, action: 'registerNativeSession', sessionID: 'ses_first',
        steps: expect.stringMatching(/^queue_wait:1\/\d+,lock_wait:1\/\d+,lock_hold:1\/\d+$/) }),
      expect.objectContaining({ state: 'completed', slow: true, action: 'registerNativeSession', sessionID: 'ses_second' }),
    ]));
  });
});

describe('session-mutations-inputs', () => {
  const roots = [];
  afterEach(async () => { await Promise.all(roots.splice(0).map((root) => fs.rm(root, { recursive: true, force: true }))); });
  const inputsFixture = async (options) => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-inputs-')); roots.push(root);
    const directory = path.join(root, 'project'), storage = path.join(root, 'private');
    await fs.mkdir(directory); await git(directory, ['init', '--quiet']);
    const diagnostics = [];
    const runtime = createLedger({ directory: storage, onDiagnostic: (record) => diagnostics.push(record), ...options });
    const put = async (name, text) => {
      await fs.mkdir(path.dirname(path.join(directory, name)), { recursive: true });
      await fs.writeFile(path.join(directory, name), text);
    };
    return { runtime, root, directory, storage, diagnostics, put };
  };

  bunTest('a real call never settles for a dirty warm pass that started after its reservation', async () => {
    const lstat = fsSpy(['lstat']);
    const f = await inputsFixture(lstat.options);
    await f.put('hot', 'original'); await f.put('stable', 'stable');
    const target = await fs.realpath(path.join(f.directory, 'hot'));
    const lease = await f.runtime.reserve({ directory: f.directory, sessionID: 's', userMessageID: 'p', messageID: 'p-assistant', callID: 'c' });
    // Change the file after the warm pass inspected it, at its install re-check,
    // so the reserved call starts preparing while that dirty advisory pass is
    // still in flight. Foreground preparation supersedes it and observes anew.
    // The JavaScript told the inspection's stats (`inspectMutationFile`, three
    // of the file) from the re-check by the stack; the ledger's process has
    // none to show, so the re-check is the fourth stat of the file.
    let stats = 0, preparing = null;
    lstat.set(async ({ path: file }) => {
      if (file === target && !preparing && ++stats > 3) {
        await fs.writeFile(target, 'changed during warm'); preparing = f.runtime.prepare(lease);
        void preparing.catch(() => {}); // Drained below, including after a warm/assertion failure.
      }
    });
    try {
      expect(await f.runtime.warm({ directory: f.directory })).toEqual({ skipped: 'foreground' });
      expect(preparing).not.toBeNull();
      const ready = await preparing;
      expect(await fs.readFile(path.join(ready.viewDirectory, 'hot'), 'utf8')).toBe('changed during warm');
      expect(await fs.readFile(path.join(ready.viewDirectory, 'stable'), 'utf8')).toBe('stable');
      expect(await f.runtime.warm({ directory: f.directory })).toEqual({ skipped: 'already-built' });
    } finally {
      lstat.restore();
      await Promise.allSettled([preparing]);
    }
  }, 120_000);
});

describe('session-mutations.concurrency-receipts', () => {
  test('slow reconciliation retains I/O ownership while unrelated control admission remains available', async () => {
    const open = fsSpy(['open']);
    const f = await fixture(open.options); await f.write('slow.txt', 'preserve me');
    let release, enter;
    const held = new Promise((resolve) => { release = resolve; });
    const entered = new Promise((resolve) => { enter = resolve; });
    const slow = path.join(await fs.realpath(f.directory), 'slow.txt');
    open.set(async ({ path: file }) => { if (String(file) === slow) { enter(); await held; } });
    const phases = [];
    let ownerSettled = false;
    const owner = withExecutionAdmission({ sessionID: 's0', callID: 'c0' }, () => f.begin('s0', 'p0', 'c0'), {
      timeoutMs: 1000, onDiagnostic: (row) => phases.push(row),
    }).then((result) => { ownerSettled = true; return result; }, (cause) => { ownerSettled = true; return cause; });
    let waiting = Promise.resolve([]);
    try {
      await Promise.race([entered, owner.then(() => { throw new Error('fixture failed before reconciliation'); })]);
      waiting = Promise.allSettled([
        ...Array.from({ length: 3 }, (_, index) => withExecutionAdmission({ sessionID: `s${index + 1}` },
          () => f.begin(`s${index + 1}`, `p${index + 1}`, `c${index + 1}`), { timeoutMs: 1000 })),
        withExecutionAdmission({ sessionID: 'prompt' }, () => f.runtime.registerPrompt({ directory: f.directory,
          sessionID: 'prompt', userMessageID: 'next' }), { timeoutMs: 5000 }),
      ]);
      const results = await waiting;
      expect(results.slice(0, 3).every((result) => result.status === 'rejected' && result.reason.code === 'local_execution_timeout')).toBe(true);
      expect(results[3].status).toBe('fulfilled');
      expect(ownerSettled).toBe(false);
    } finally {
      release(); await owner; await waiting; open.restore();
    }
    expect((await owner).code).toBe('local_execution_timeout');
    expect(phases.some((row) => row.phase === 'reconciliation' && row.state === 'failed')).toBe(true);
    await f.runtime.drain();
    expect(await f.runtime.activeLeases({ directory: f.directory })).toHaveLength(0);
    const healthy = await f.begin('healthy', 'p-ok', 'c-ok');
    expect(await fs.readFile(path.join(healthy.viewDirectory, 'slow.txt'), 'utf8')).toBe('preserve me');
  });

  test('exhausted storage cancels preparation without publication and permits recovery', async () => {
    const statfs = fsSpy(['statfs']);
    const f = await fixture(statfs.options); await f.write('preserved', 'user content');
    const lease = await f.runtime.reserve({ directory: f.directory, sessionID: 'a', userMessageID: 'pa', messageID: 'ma', callID: 'ca' });
    statfs.set(() => ({ bavail: 0, bsize: 4096 }));
    try {
      await expect(f.runtime.prepare(lease)).rejects.toMatchObject({ code: 'storage_unavailable' });
      await expect(f.runtime.claimLease({ directory: f.directory, token: lease.token, kind: 'process' })).rejects.toBeDefined();
      expect(await f.read('preserved')).toBe('user content');
      expect(await f.runtime.activeLeases({ directory: f.directory })).toHaveLength(0);
    } finally { statfs.restore(); }
    const recovered = await f.begin('b', 'pb', 'cb');
    expect(await fs.readFile(path.join(recovered.viewDirectory, 'preserved'), 'utf8')).toBe('user content');
  });

  test('changing file stamps stop preparation with a retryable error and no stale base', async () => {
    const lstat = fsSpy(['lstat']);
    const f = await fixture(lstat.options); await f.write('hot', 'original');
    const target = await fs.realpath(path.join(f.directory, 'hot'));
    let reads = 0;
    lstat.set(async ({ path: file }) => {
      if (file === target) { reads++; await f.write('hot', `write-${reads}`); }
    });
    try { await expect(f.begin('s', 'u', 'c')).rejects.toMatchObject({ code: 'workspace_changing', status: 503 }); }
    finally { lstat.restore(); }
    expect(reads).toBeLessThan(20);
    const lease = await f.runtime.leaseForCall({ directory: f.directory, sessionID: 's', callID: 'c' });
    expect(lease.state).toBe('cancelled'); expect(lease.cleaned).toBe(true);
    const retry = await f.begin('s', 'u', 'retry');
    expect(await fs.readFile(path.join(retry.viewDirectory, 'hot'), 'utf8')).toBe(await f.read('hot'));
  });

  test('concurrent ledger changes are bounded independently of stable file stamps', async () => {
    const lstat = fsSpy(['lstat']);
    const f = await fixture(lstat.options); await f.write('hot', 'original');
    await f.begin('baseline', 'u0', 'c0');
    const root = path.join(f.storage, changeKey(await fs.realpath(f.directory))), gitDir = path.join(root, 'git');
    const churn = async () => {
      const db = await openChangeStore(root, gitDir);
      for await (const { key, value } of db.entries('files')) {
        delete value.published.observation;
        value.published.sequence = (value.published.sequence ?? 0) + 1;
        db.set(key, value);
      }
      await db.commit();
    };
    await churn();
    // Churn once per inspection, at the object-store probe every inspection makes.
    let changes = 0;
    lstat.set(async ({ path: file }) => {
      if (/^[a-f0-9]{64}$/.test(path.basename(String(file))) && path.dirname(String(file)) === path.join(root, 'objects')) { changes++; await churn(); }
    });
    try { await expect(f.begin('s', 'u', 'c')).rejects.toMatchObject({ code: 'workspace_changing' }); }
    finally { lstat.restore(); }
    expect(changes).toBe(4); expect(await f.read('hot')).toBe('original');
  });

  test('slow unchanged workspace enumeration keeps concurrent preparation making progress', asyncWalks(async () => {
    const readdir = fsSpy(['readdir']);
    const f = await fixture(readdir.options);
    for (let i = 0; i < 24; i++) {
      await fs.mkdir(path.join(f.directory, `d${i}`));
      await f.write(`d${i}/file`, 'unchanged');
    }
    const warm = await f.begin('warm', 'p0', 'c0'); await f.finish(warm);
    // The project as the ledger names it: on macOS the temporary folder is
    // behind /var -> /private/var, where the suite's `f.directory` prefix
    // matched none of the ledger's calls and the spy slowed nothing.
    const project = await fs.realpath(f.directory);
    let slowed = 0;
    readdir.set(async ({ path: file }) => {
      if (String(file).startsWith(project)) { slowed++; await new Promise(resolve => setTimeout(resolve, 35)); }
    });
    try {
      const leases = await Promise.all(['a', 'b'].map(id => withExecutionPreparation({ sessionID: id },
        () => f.begin(id, `p-${id}`, `c-${id}`), { stallMs: 700 })));
      for (const lease of leases) {
        expect(await fs.readFile(path.join(lease.viewDirectory, 'd0/file'), 'utf8')).toBe('unchanged');
        await f.finish(lease);
      }
      // The spy reached the preparations' walks (in the ledger's process, not this one).
      expect(slowed).toBeGreaterThan(0);
    } finally { readdir.restore(); await f.runtime.drain(); }
  }));
});

describe('session-mutations.git-ingest', () => {
  test('a writer committing between first-build batches is re-read, not overwritten by carried state', async () => {
    const open = fsSpy(['open']);
    const f = await fixture({ batching: SMALL_BATCHES, ...open.options }); await manyFiles(f, 150);
    let triggered = null;
    open.set(async ({ path: file }) => {
      // Well after the first 64-row batch has committed (d9 sorts last), another writer lands.
      if (!triggered && String(file).endsWith(`${path.sep}f145.txt`)) {
        triggered = f.runtime.registerPrompt({ directory: f.directory, sessionID: 'other', userMessageID: 'up' });
        await triggered;
      }
    });
    try { await f.finish(await f.begin('a', 'pa', 'ca')); }
    finally { open.restore(); }
    expect(triggered).not.toBeNull();
    const state = await ledgerState(f);
    expect(Object.keys(state).length).toBe(153);
    expect(state['d0/e0/f0.txt'].text).toBe('line 0\n');
    expect(state[`d${128 % 17}/e${128 % 5}/f128.txt`].text).toBe('line 128\n');
    // The concurrent writer's record survived both install batches.
    expect((await f.runtime.capturedSessionState({ directory: f.directory, sessionID: 'other' })).captured).toBe(true);
  });

  test('a warm first build yields its lock to a queued call and still installs every file', async () => {
    // One 1024-row initial batch would hold the lock for the whole build.
    const lstat = fsSpy(['lstat']);
    const f = await fixture(lstat.options); await manyFiles(f, 150);
    const seen = new Map();
    let queued = null, called = false, stampedAfterCall = 0;
    lstat.set(({ path: file }) => {
      const name = String(file);
      if (called && /f\d+\.txt$/.test(name)) stampedAfterCall += 1;
      // Inspection stats each file three times; the fourth is the under-lock check.
      // Queue on the batch's first under-lock check: the walk follows directory
      // order (hash-seeded on ext4), so a fixed file can land after the last yield.
      const count = (seen.get(name) ?? 0) + 1;
      seen.set(name, count);
      if (!queued && /f\d+\.txt$/.test(name) && count === 4) {
        queued = f.runtime.registerPrompt({ directory: f.directory, sessionID: 'other', userMessageID: 'up' }).then(() => { called = true; });
      }
    });
    try { expect(await f.runtime.warm({ directory: f.directory })).toMatchObject({ built: true }); }
    finally { lstat.restore(); }
    expect(queued).not.toBeNull(); await queued;
    // The call ran between batches: the warm still had rows to stamp after it.
    expect(stampedAfterCall).toBeGreaterThan(0);
    const state = await ledgerState(f);
    expect(Object.keys(state).length).toBe(153);
    expect(state[`d${149 % 17}/e${149 % 5}/f149.txt`].text).toBe('line 149\n'.repeat(2));
    expect((await f.runtime.capturedSessionState({ directory: f.directory, sessionID: 'other' })).captured).toBe(true);
  });

  test('warm enumeration is bounded even for empty directories omitted by Git', asyncWalks(async () => {
    const readdir = fsSpy(['readdir']);
    const f = await fixture(readdir.options);
    const project = await fs.realpath(f.directory);
    await Promise.all(Array.from({ length: 50 }, (_, index) => fs.mkdir(path.join(f.directory, `empty-${index}`))));
    let reads = 0;
    readdir.set(({ path: file }) => { if (String(file).startsWith(project)) reads++; });
    try {
      expect(await f.runtime.warm({ directory: f.directory, maxFiles: 5 })).toEqual({ skipped: 'too-large' });
      expect(reads).toBe(1);
      await expect(f.runtime.warm({ directory: f.directory, maxFiles: Infinity })).rejects.toMatchObject({ code: 'invalid_warm_request' });
    } finally { readdir.restore(); await f.runtime.drain(); }
  }));

  test('foreground observation stops a slow warm walk before unrelated directories and proves current bytes', asyncWalks(async () => {
    const readdir = fsSpy(['readdir']);
    const f = await fixture(readdir.options);
    const project = await fs.realpath(f.directory);
    await f.write('keep.txt', 'before');
    for (let index = 0; index < 12; index++) {
      await fs.mkdir(path.join(f.directory, `d${index}`));
      await f.write(`d${index}/file`, 'original');
    }
    let entered, release;
    const paused = new Promise(resolve => { entered = resolve; });
    const gate = new Promise(resolve => { release = resolve; });
    let pausedOnce = false, warmReads = 0;
    readdir.set(async ({ path: file }) => {
      if (String(file).startsWith(project) && !pausedOnce) {
        pausedOnce = true; entered(); await gate;
      }
      if (String(file).startsWith(project) && !released) warmReads++;
    });
    let released = false;
    const warming = f.runtime.warm({ directory: f.directory });
    try {
      await paused;
      await f.write('keep.txt', 'after reservation');
      let observing;
      const observed = new Promise(resolve => { observing = resolve; });
      const preparing = withExecutionAdmission({}, () => f.begin('foreground', 'p1', 'c1'), {
        onDiagnostic: record => { if (record.phase === 'reconciliation' && record.state === 'started') observing(); },
      });
      await observed;
      released = true; release();
      const lease = await preparing;
      expect(await warming).toEqual({ skipped: 'foreground' });
      expect(warmReads).toBe(0);
      expect(await fs.readFile(path.join(lease.viewDirectory, 'keep.txt'), 'utf8')).toBe('after reservation');
      await f.runtime.cancelLease(lease); await f.runtime.cleanupLease(lease);
    } finally { release(); readdir.restore(); await f.runtime.drain(); }
  }));
});

describe('session-mutations.direct-receipts', () => {
  describe('baseline content references', () => {
    const documents = async (f) => {
      const root = path.join(f.storage, changeKey(await fs.realpath(f.directory)));
      const db = await readLedgerStore(root), byPath = {};
      for await (const { value } of db.entries('files')) {
        if (!value.published) continue;
        const pages = [];
        for await (const { key, value: page } of db.entries(`runs/${value.id}`)) pages.push({ key: key.slice(key.lastIndexOf('/') + 1), page });
        byPath[value.published.path] = { id: value.id, pages };
      }
      return { root, db, byPath };
    };
    const sha = (text) => createHash('sha256').update(text).digest('hex');
    // Granular runs: row pages, behind the direct-ancestry fence when any run
    // replaced text. A baseline marker is never granular.
    const FENCE = { format: 'ancestry', version: 2 };
    const granular = (pages) => pages.length > 0
      && pages.every(({ page }, index) => Array.isArray(page) || (index === 0 && JSON.stringify(page) === JSON.stringify(FENCE)));
    // Longer than one 32 KiB inline row, with multibyte text across a row boundary.
    const large = `${'α'.repeat(20_000)}\nmiddle\n${'ω'.repeat(20_000)}\n`;

    test('maintenance compacts inline baselines in place; pinned leases and concurrent edits stay exact', async () => {
      const lstat = fsSpy(['lstat']);
      const f = await fixture({ maintenance: { looseObjects: 1_000_000, packs: 1_000, commits: 1_000_000 }, ...lstat.options });
      await manyFiles(f, 40); await f.write('large.txt', large);
      // The ledger reads DEVRYAN_LEDGER_BASELINE_REFS from its own environment, fixed when its process starts.
      const { pinned, before } = await withLedgerEnv(f, { DEVRYAN_LEDGER_BASELINE_REFS: '0' }, async () => {
        const first = await f.begin('s', 'p1', 'c1');
        await fs.writeFile(path.join(first.viewDirectory, 'd1/e1/f1.txt'), 'edited\n');
        await f.finish(first);
        // Prepared before compaction: its pinned snapshot holds inline pages.
        return { pinned: await f.begin('s', 'p2', 'c2'), before: await ledgerState(f) };
      });
      const inline = await documents(f);
      expect(inline.byPath['large.txt'].pages.map(({ page }) => page.length)).toEqual([3]);
      // With references off, no document stores a baseline marker.
      expect(Object.values(inline.byPath).some(({ pages }) => pages.some(({ page }) => !Array.isArray(page) && page.baseline !== undefined))).toBe(false);

      // A writer lands while candidates are read outside the lock: its document
      // must keep the writer's runs, and the pass must not claim completion.
      let concurrent = null;
      lstat.set(async ({ path: file }) => {
        if (!concurrent && String(file).includes(`${path.sep}objects${path.sep}`)) {
          concurrent = (async () => {
            const lease = await f.begin('t', 'q1', 'd1');
            await fs.writeFile(path.join(lease.viewDirectory, 'large.txt'), large.replace('middle', 'concurrent'));
            return f.finish(lease);
          })();
          await concurrent;
        }
      });
      try { await f.runtime.maintainLedger({ directory: f.directory }); }
      finally { lstat.restore(); }
      expect((await concurrent).files).toEqual([{ path: 'large.txt', status: 'modified' }]);
      const stamp = path.join(inline.root, 'baseline-refs');
      await expect(fs.access(stamp)).rejects.toMatchObject({ code: 'ENOENT' });
      const compacted = await documents(f);
      expect(granular(compacted.byPath['large.txt'].pages)).toBe(true);
      expect(granular(compacted.byPath['d1/e1/f1.txt'].pages)).toBe(true);
      expect(compacted.byPath['d0/e0/f0.txt'].pages).toEqual([{ key: '0000000000.json',
        page: { baseline: sha('line 0\n'), size: 7 } }]);
      expect(await f.read('large.txt')).toBe(large.replace('middle', 'concurrent'));
      const after = await ledgerState(f);
      expect(after['large.txt'].revisions).toBe(before['large.txt'].revisions + 1);
      expect({ ...after, 'large.txt': before['large.txt'] }).toEqual(before);
      // Nothing left to convert: the next pass completes.
      await f.runtime.maintainLedger({ directory: f.directory });
      await fs.access(stamp);

      // The lease prepared from inline pages publishes onto compacted state.
      await fs.writeFile(path.join(pinned.viewDirectory, 'd0/e0/f0.txt'), 'line 0\nadded\n');
      expect((await f.finish(pinned)).files).toEqual([{ path: 'd0/e0/f0.txt', status: 'modified' }]);
      expect(await f.read('large.txt')).toBe(large.replace('middle', 'concurrent'));
      await f.revert('t', 'q1');
      expect(await f.read('large.txt')).toBe(large);
      await f.revert('s', 'p2');
      expect(await f.read('d0/e0/f0.txt')).toBe('line 0\n');
      await f.revert('s', 'p1');
      expect(await f.read('d1/e1/f1.txt')).toBe('line 1\nline 1\n');
    }, 600_000);
  });

  describe('direct receipts for native read-only tools', () => {
    const digest = 'a'.repeat(64);
    const scope = (f, call, user = 'pd') => ({ directory: f.directory, sessionID: 's', userMessageID: user, messageID: `${user}-assistant`, callID: call });
    const outcome = async (f, call, user = 'pd') => (await f.runtime.executionOutcomes({ directory: f.directory, sessionID: 's',
      calls: [{ messageID: `${user}-assistant`, callID: call }] }))[0].outcome;

    test('a failed shared commit acknowledges no call and all original tokens remain retryable', async () => {
      const writeFile = fsSpy(['writeFile']);
      const f = await fixture(writeFile.options); await f.runtime.registerPrompt(scope(f, 'seed'));
      const inputs = ['c1', 'c2'].map(call => ({ ...scope(f, call), token: randomUUID(), generation: 0, executionFingerprint: digest }));
      writeFile.set(({ path: file }) => {
        // Ledger metadata writes: index staging, or a direct tree commit's loose objects.
        if (/\.metadata-index\.blobs|[/\\]tmp_obj_/.test(String(file))) throw new Error('fixture commit unavailable');
      });
      try {
        const failed = await Promise.allSettled(inputs.map(input => f.runtime.finishDirect(input)));
        expect(failed.every(row => row.status === 'rejected' && row.reason.message === 'fixture commit unavailable')).toBe(true);
      } finally { writeFile.restore(); }
      for (const input of inputs) expect(await outcome(f, input.callID)).toBe('uncertain');
      const results = await Promise.all(inputs.map(input => f.runtime.finishDirect(input)));
      expect(results).toHaveLength(2);
      for (const input of inputs) expect(await outcome(f, input.callID)).toBe('finished');
    });
  });
});

describe('session-mutations.lease-ownership', () => {
  test('read-only lease and outcome lookups do not stage Git metadata, while mutations remain durable', async () => {
    const f = await fixture();
    const lease = await f.begin('a', 'pa', 'ca', { kind: 'control' });
    const writeFile = fsSpy(['writeFile']);
    writeFile.set(({ path: file }) => {
      // Ledger metadata writes: index staging, or a direct tree commit's loose objects.
      if (String(file).startsWith(`${f.storage}${path.sep}`) && /\.metadata-index\.blobs|[/\\]tmp_obj_/.test(String(file))) throw new Error('unexpected metadata write');
    });
    try {
      const reopened = createLedger({ directory: f.storage, ...writeFile.options });
      expect((await reopened.leaseForCall({ directory: f.directory, sessionID: 'a', callID: 'ca' })).token).toBe(lease.token);
      expect((await reopened.executionOutcomes({ directory: f.directory, sessionID: 'a',
        calls: [{ messageID: 'pa-assistant', callID: 'ca' }] }))[0].outcome).toBe('uncertain');
      await expect(reopened.claimLease({ directory: f.directory, token: lease.token, kind: 'control' }))
        .rejects.toThrow('unexpected metadata write');
    } finally { writeFile.restore(); }
    await f.runtime.claimLease({ directory: f.directory, token: lease.token, kind: 'control' });
    const reopened = createLedger({ directory: f.storage });
    await expect(reopened.claimLease({ directory: f.directory, token: lease.token, kind: 'control' }))
      .rejects.toMatchObject({ code: 'execution_already_started' });
  });

  test('control admission and finish never inspect or copy project files, and preserve one-time claim and receipts', asyncWalks(async () => {
    const readdir = fsSpy(['readdir']);
    const f = await fixture(readdir.options);
    await f.write('input', 'keep');
    readdir.set(() => { throw new Error('must not inspect project'); });
    let lease;
    try {
      lease = await f.begin('a', 'pa', 'ca', { kind: 'control' });
      expect(lease.preparation).toBe('none');
      await expect(f.runtime.claimLease({ directory: f.directory, token: lease.token, kind: 'process' }))
        .rejects.toMatchObject({ code: 'capture_identity_mismatch' });
      await f.runtime.claimLease({ directory: f.directory, token: lease.token, kind: 'control' });
      await expect(f.runtime.claimLease({ directory: f.directory, token: lease.token, kind: 'control' }))
        .rejects.toMatchObject({ code: 'execution_already_started' });
      const result = await f.finish(lease);
      expect(result.operationID).toBeString();
      expect(result.files).toEqual([]);
      expect(await f.finish(lease)).toEqual(result);
      expect((await f.runtime.executionReceipt({ directory: f.directory, token: lease.token })).files).toEqual([]);
      await expect(f.begin('a', 'pa', 'ca')).rejects.toMatchObject({ code: 'capture_identity_mismatch' });
      // The spy reaches the walk a process lease makes (in the ledger's process, not this one).
      await expect(f.begin('b', 'pb', 'cb')).rejects.toThrow('must not inspect project');
    } finally { readdir.restore(); }
    expect(await fs.readdir(lease.viewDirectory)).toEqual([]);
    expect(await f.read('input')).toBe('keep');
  }));
});
