import { afterEach, beforeEach, describe, expect, test as bunTest } from 'bun:test';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { changeRuntimes } from '../test/change-runtimes.js';
import { createSessionMutationHost } from './session-mutation-host.js';
import { withExecutionSummary } from './execution-admission.js';
import { finishFixtureMutation, fixtureRestoreOwner, restoreFixtureChanges } from '../test/session-change-fixture.js';
import { changeKey, readLedgerStore } from '../test/ledger-store-reader.js';

// Real Git integration can share the host with builds; keep a bounded budget
// that does not tear down a live fixture at Bun's five-second default.
const test = (name, run) => bunTest(name, run, 60_000);

// The runtime is the product's: devryan-ledger's change service (X2d-4).
const runtimes = changeRuntimes();
const processAlive = (pid) => { try { process.kill(pid, 0); return true; } catch (error) { return error.code === 'EPERM'; } };

describe('session changes', () => {
  let base, directory, storage, runtime, n;
  const command = (...args) => execFileSync('git', args, { cwd: directory, encoding: 'utf8' });
  const write = (file, text) => fs.writeFile(path.join(directory, file), text);
  const input = (sessionID = 'a') => ({ directory, sessionID, messageID: 'msg_1', userMessageID: 'user_1', callID: `call_${++n}` });
  const summary = (rootSessionID = 'a', sessions = []) => runtime.summarize({ directory, rootSessionID, sessions });
  const finish = (op) => finishFixtureMutation(runtime, op, storage);
  const restore = (summary, redo = false, rootSessionID = 'a') => restoreFixtureChanges(runtime, { directory, rootSessionID, summary, redo });
  const change = async (fn, sessionID = 'a') => { const op = input(sessionID); await runtime.begin(op); await fn(); await finish(op); };
  beforeEach(async () => {
    base = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-session-changes-'));
    directory = path.join(base, 'repo'); storage = path.join(base, 'storage'); await fs.mkdir(directory);
    command('init', '-q'); command('config', 'user.name', 'Test'); command('config', 'user.email', 'test@example.invalid');
    await write('a.txt', 'base\n'); command('add', '.'); command('commit', '-qm', 'base');
    runtime = runtimes.create({ ...fixtureRestoreOwner(storage), directory: storage }); n = 0;
  }, 30_000);
  // On every path, a runtime the test already closed included (AGENTS.md: scratch is removed on failure too).
  afterEach(() => runtimes.settle(runtime, async () => { await fs.rm(base, { recursive: true, force: true }); }), 30_000);
  test('reports its project queue wait and transaction only to an active execution summary', async () => {
    await runtime.recordReceipt({ ...input(), source: 'confined-execution', files: [] });
    const records = [];
    await withExecutionSummary({ sessionID: 'a' }, () => runtime.recordReceipt({ ...input(), source: 'confined-execution', files: [] }),
      { phase: 'direct_finish', onDiagnostic: (record) => records.push(record) });
    expect(records).toHaveLength(1);
    expect(records[0].steps).toMatch(/^changes_queue_wait:1\/\d+,changes_transaction:1\/\d+$/);
  });
  test('trusted batches notify once, suppress identical evidence, and publish coverage improvements without file changes', async () => {
    const changes = [];
    runtime = await runtimes.restart(runtime, { directory: storage, onChange: event => changes.push(event) });
    const one = { ...input(), source: 'confined-execution', complete: false, files: [] };
    const two = { ...input(), source: 'confined-execution', complete: true, files: [] };
    await runtime.recordReceipts([one, two]);
    expect(changes).toHaveLength(1);
    await runtime.recordReceipts([one, two]);
    expect(changes).toHaveLength(1);
    await runtime.recordReceipts([{ ...one, complete: true }]);
    expect(changes).toHaveLength(2);
    expect((await summary()).files).toEqual([]);
  });
  test('trusted batches reject mixed directories or malformed identities before recording any call', async () => {
    const valid = { ...input(), source: 'confined-execution', files: [] };
    await expect(runtime.recordReceipts([valid, { ...input(), files: null }])).rejects.toMatchObject({ code: 'invalid_change_receipt' });
    expect(await runtime.findCall(valid)).toBeNull();
    await expect(runtime.recordReceipts([valid, { ...input(), directory: '/another', files: [] }])).rejects.toMatchObject({ code: 'invalid_change_receipt' });
    expect(await runtime.findCall(valid)).toBeNull();
  });
  test('a later receipt failure preserves active snapshot and native calls until retry commits',async()=>{
    const snapshot=input(),native=input();
    await runtime.begin(snapshot);
    await runtime.recordExecution({...native,phase:'tool',tool:'edit',state:'running'});
    const valid={...snapshot,source:'confined-execution',files:[]};
    const invalid={...input(),files:(async function*(){throw Object.assign(Error('later receipt failed'),{code:'EIO'});})()};
    await expect(runtime.recordReceipts([valid,{...native,source:'confined-execution',files:[]},invalid])).rejects.toMatchObject({code:'EIO'});
    const operation=async op=>{
      const db=await readLedgerStore(storage,path.join(storage,changeKey(await fs.realpath(directory)),'git'));
      return db.get(`operations/${changeKey(`${op.sessionID}\0${op.callID}`)}.json`);
    };
    // A fresh load must not mark either still-owned pending call interrupted.
    await runtime.findCall(snapshot);
    expect((await operation(snapshot)).state).toBe('pending');expect((await operation(native)).state).toBe('pending');
    await runtime.recordExecution({...native,phase:'tool',tool:'edit',state:'running'});
    expect((await operation(native)).state).toBe('pending');
    await runtime.recordReceipts([valid,{...native,source:'confined-execution',files:[]}]);
    await runtime.finish(snapshot);await runtime.recordExecution({...native,phase:'tool',tool:'edit',state:'running'});
    expect(await operation(snapshot)).toMatchObject({state:'complete',evidence:'exact'});
    expect(await operation(native)).toMatchObject({state:'complete',evidence:'exact'});
  });
  test('a failed receipt commit keeps snapshot and native ownership for late calls and retry',async()=>{
    const snapshot=input(),native=input();
    await runtime.begin(snapshot);
    await runtime.recordExecution({...native,phase:'tool',tool:'edit',state:'running'});
    const gitDir=path.join(storage,changeKey(await fs.realpath(directory)),'git');
    const lock=path.join(gitDir,'refs','devryan','state.lock');
    const receipts=[snapshot,native].map(op=>({...op,source:'confined-execution',files:[]}));
    // Introduce the real ref-write failure after load, at receipt staging.
    const files=(async function*(){await fs.writeFile(lock,'fixture\n',{flag:'wx'});})();
    try { await expect(runtime.recordReceipts([receipts[0],{...receipts[1],files}])).rejects.toThrow(); }
    finally { await fs.rm(lock,{force:true}); }
    const operation=async op=>(await readLedgerStore(storage,gitDir)).get(`operations/${changeKey(`${op.sessionID}\0${op.callID}`)}.json`);
    await runtime.findCall(snapshot);
    await runtime.recordExecution({...native,phase:'tool',tool:'edit',state:'running'});
    expect((await operation(snapshot)).state).toBe('pending');
    expect((await operation(native)).state).toBe('pending');
    await runtime.recordReceipts(receipts);
    await runtime.finish(snapshot);
    await runtime.recordExecution({...native,phase:'tool',tool:'edit',state:'running'});
    expect(await operation(snapshot)).toMatchObject({state:'complete',evidence:'exact'});
    expect(await operation(native)).toMatchObject({state:'complete',evidence:'exact'});
  });
  test('captures exact fixture changes with a dirty staged baseline, preserving index and HEAD', async () => {
    await write('a.txt', 'base\nuser\n'); command('add', 'a.txt');
    const index = command('diff', '--cached'); const head = command('rev-parse', 'HEAD');
    await change(() => write('a.txt', 'base\nuser\nagent\n'));
    const result = await summary();
    expect(result.files).toEqual([{ path: 'a.txt', oldPath: null, status: 'modified', additions: 1, deletions: 0, sessions: ['a'], reviewMode: 'net', segmentCount: 0, verification: { state: 'verified', reason: 'matches_captured_after' } }]);
    expect(command('diff', '--cached')).toBe(index); expect(command('rev-parse', 'HEAD')).toBe(head);
  });
  test('net edits cancel and add/delete disappears', async () => {
    await change(() => write('new.txt', 'one\n'));
    await change(() => write('new.txt', 'two\n'));
    expect((await summary()).files[0]).toMatchObject({ status: 'added', additions: 1, deletions: 0 });
    await change(() => fs.rm(path.join(directory, 'new.txt')));
    expect((await summary()).files).toEqual([]);
  });
  test('independent sessions remain separate and historical diffs stay stable', async () => {
    await change(() => write('a.txt', 'base\na\n'));
    const before = await summary();
    await change(() => write('b.txt', 'b\n'), 'b');
    expect((await summary()).revision).toBe(before.revision);
    expect((await summary('b')).files.map((file) => file.path)).toEqual(['b.txt']);
    expect((await runtime.diff({ directory, rootSessionID: 'a', revision: before.revision, file: 'a.txt' })).patch).toContain('+a');
  });
  test('overlapping observations without receipts remain unverified after a restart', async () => {
    const a = input('a'); const b = input('b');
    await runtime.begin(a); await runtime.begin(b);
    await write('a.txt', 'concurrent\n'); await runtime.finish(a); await runtime.finish(b);
    runtime = await runtimes.restart(runtime, { directory: path.join(base, 'storage') });
    for (const id of ['a', 'b']) {
      const result = await summary(id); expect(result.files).toEqual([]); expect(result.reasons).toContain('unverified_tool_changes');
    }
  });
  test('read-only shell does not create a warning or files', async () => {
    await change(async () => command('status', '--short'));
    expect(await summary()).toMatchObject({ files: [], coverage: 'complete', reasons: [] });
  });
  test('includes failed tools when the terminal event settles partial writes', async () => {
    const op = input(); await runtime.begin(op); await write('partial.txt', 'written before error\n');
    await runtime.observe({ properties: { part: { type: 'tool', sessionID: 'a', callID: op.callID, state: { status: 'error' } } } });
    await finish(op);
    expect((await summary()).files[0].path).toBe('partial.txt');
  });
  test('counts a verified child once and detects renamed and binary files', async () => {
    await runtime.registerSession({ directory, sessionID: 'a' });
    const op = { ...input('child'), parentID: 'a' }; await runtime.begin(op);
    await fs.rename(path.join(directory, 'a.txt'), path.join(directory, 'renamed.txt'));
    await write('image.bin', Buffer.from([0, 1, 2])); await finish(op);
    const result = await summary();
    expect(result.files.find((file) => file.path === 'renamed.txt')).toMatchObject({ status: 'renamed', oldPath: 'a.txt' });
    expect(result.files.find((file) => file.path === 'image.bin')).toMatchObject({ additions: null, deletions: null });
    expect(result.sessionCount).toBe(2);
  });
  test('Undo/Redo use verified changes and preserve independent work', async () => {
    await change(() => write('a.txt', 'base\na\n'));
    await change(() => write('b.txt', 'b\n'), 'b');
    const result = await summary();
    await restore(result);
    expect(await fs.readFile(path.join(directory, 'a.txt'), 'utf8')).toBe('base\n');
    expect(await fs.readFile(path.join(directory, 'b.txt'), 'utf8')).toBe('b\n');
    expect((await summary()).undone).toBe(true);
    await restore(await summary(), true);
    expect(await fs.readFile(path.join(directory, 'a.txt'), 'utf8')).toBe('base\na\n');
  });
  test('missing capture remains explicit', async () => {
    expect((await summary('old-session')).reasons).toContain('historical_capture_unavailable');
  });

  test('interrupted captures cannot masquerade as completed edits after restarting', async () => {
    await runtime.begin(input()); await write('a.txt', 'interrupted\n');
    await runtime.drain();
    runtime = await runtimes.restart(runtime, { directory: path.join(base, 'storage') });
    const result = await summary();
    expect(result.files).toEqual([]); expect(result.reasons).toContain('capture_interrupted');
  });

  test('an in-process host restart ends the first construction\'s ledger child, so its pending captures end interrupted', async () => {
    // The product's composition: one owner for the mutation host and the change host.
    const owner = runtime.owner;
    const mutations = createSessionMutationHost({ directory: `${storage}.ledger`, ledgerOwner: owner });
    try {
      await runtime.begin(input()); await write('a.txt', 'interrupted\n');
      // The change host's drain releases its share only; the mutation host still holds the child.
      await runtime.drain(); await runtime.close();
      const pid = owner.pid;
      expect(processAlive(pid)).toBe(true);
      // Graceful shutdown closes the construction's owner, as a web host stop does before Startup Retry.
      await owner.close();
      expect(owner.closed).toBe(true); expect(owner.pid).toBeNull(); expect(processAlive(pid)).toBe(false);
      await expect(mutations.activeLeases({ directory })).rejects.toMatchObject({ code: 'mutation_runtime_unavailable' });
      runtime = runtimes.create({ directory: storage });
      const result = await summary();
      expect(result.files).toEqual([]); expect(result.reasons).toContain('capture_interrupted');
      expect(result.reasons).not.toContain('capture_pending');
    } finally { await mutations.close(); await owner.close(); }
  });

  test('another writer between same-session edits preserves the recorded edit segments', async () => {
    await change(() => write('a.txt', 'first\n'));
    await change(() => write('a.txt', 'other\n'), 'b');
    await change(() => write('a.txt', 'last\n'));
    const result = await summary();
    expect(result.files[0]).toMatchObject({ path: 'a.txt', reviewMode: 'segments', segmentCount: 2, sessions: ['a'] });
    expect(result.coverage).toBe('complete'); expect(result.restoreReasons).toContain('segmented_changes');
    // The file still holds the session's last content: verified, not foreign.
    expect(result.current).toMatchObject({ state: 'verified', verifiedFileCount: 1, uncertainFileCount: 0, foreignModifiedCount: 0 });
    await write('a.txt', 'changed elsewhere\n');
    expect((await summary()).current).toMatchObject({ state: 'uncertain', uncertainFileCount: 1, foreignModifiedCount: 1 });
  });

  test('retains completed child contributions on child deletion and clears them with the parent', async () => {
    await runtime.registerSession({ directory, sessionID: 'a' });
    const op = { ...input('child'), parentID: 'a' };
    await runtime.begin(op); await write('a.txt', 'child\n'); await finish(op);
    const before = await summary();
    await runtime.deleteSession('child');
    expect((await summary()).files).toEqual(before.files);
    await runtime.deleteSession('a');
    expect((await summary()).files).toEqual([]);
  });

  test('honors Git ignores without touching ignored files', async () => {
    await write('.gitignore', 'ignored.bin\n'); command('add', '.gitignore'); command('commit', '-qm', 'ignore');
    await change(() => write('ignored.bin', 'ignored'));
    expect((await summary()).files).toEqual([]);
  });
  test('raw snapshots preserve CRLF and do not execute configured clean filters', async () => {
    await write('.gitattributes', '*.txt text eol=lf filter=unsafe\n');
    command('config', 'filter.unsafe.clean', 'touch filter-ran; cat');
    command('config', 'filter.unsafe.required', 'true');
    await write('a.txt', 'base\r\n');
    await change(() => write('a.txt', 'agent\r\n'));
    const result = await summary();
    await restore(result);
    expect(await fs.readFile(path.join(directory, 'a.txt'), 'utf8')).toBe('base\r\n');
    expect(await fs.stat(path.join(directory, 'filter-ran')).catch(() => null)).toBeNull();
  });

  test('captures and restores dangling symlinks without following their targets', async () => {
    await change(() => fs.symlink('/nonexistent-devryan-target', path.join(directory, 'link')));
    const result = await summary();
    expect(result.files[0].path).toBe('link');
    await restore(result);
    expect(await fs.lstat(path.join(directory, 'link')).catch(() => null)).toBeNull();
    await restore(await summary(), true);
    expect(await fs.readlink(path.join(directory, 'link'))).toBe('/nonexistent-devryan-target');
  });

  test('new child work after Undo replaces the undone projection', async () => {
    await change(() => write('a.txt', 'first\n'));
    await restore(await summary());
    const op = { ...input('child'), parentID: 'a' };
    await runtime.begin(op); await write('b.txt', 'child\n'); await finish(op);
    const result = await summary();
    expect(result.undone).not.toBe(true); expect(result.files.map((file) => file.path)).toEqual(['b.txt']);
  });

  test('keeps selected revisions across later edits and explicitly expires bounded old detail', async () => {
    runtime = await runtimes.restart(runtime, { directory: path.join(base, 'storage'), maxRevisions: 1 });
    await change(() => write('a.txt', 'first\n')); const first = await summary();
    await change(() => write('a.txt', 'second\n')); const second = await summary();
    expect((await runtime.diff({ directory, rootSessionID: 'a', revision: first.revision, file: 'a.txt' })).patch).toContain('+first');
    await change(() => write('a.txt', 'third\n')); await summary();
    await expect(runtime.diff({ directory, rootSessionID: 'a', revision: first.revision, file: 'a.txt' })).rejects.toMatchObject({ code: 'summary_detail_expired' });
    expect((await runtime.diff({ directory, rootSessionID: 'a', revision: second.revision, file: 'a.txt' })).patch).toContain('+second');
  });

  test('explicit native file targets disambiguate concurrent different-file edits', async () => {
    const a = { ...input('a'), paths: ['a.txt'] }; const b = { ...input('b'), paths: ['b.txt'] };
    await runtime.begin(a); await runtime.begin(b);
    await write('a.txt', 'a\n'); await write('b.txt', 'b\n');
    await finish(a); await finish(b);
    expect((await summary('a')).files.map((file) => file.path)).toEqual(['a.txt']);
    expect((await summary('b')).files.map((file) => file.path)).toEqual(['b.txt']);
    expect((await summary('a')).coverage).toBe('complete');
  });

  test('declared same-file targets without receipts do not establish ownership', async () => {
    const a = { ...input('a'), paths: ['a.txt'] }; const b = { ...input('b'), paths: ['a.txt'] };
    await runtime.begin(a); await runtime.begin(b); await write('a.txt', 'overlap\n');
    await runtime.finish(a); await runtime.finish(b);
    expect((await summary('a')).files).toEqual([]); expect((await summary('b')).files).toEqual([]);
  });

  test('expired before-capture deadlines never attribute writes made after the hook gives up', async () => {
    const op = { ...input(), captureDeadline: Date.now() - 1 };
    await runtime.begin(op); await write('a.txt', 'late\n'); await runtime.finish(op);
    const result = await summary();
    expect(result.files).toEqual([]); expect(result.reasons).toContain('capture_timeout');
  });

  test('stat caching detects same-size writes even when the tool restores modification time', async () => {
    await change(() => write('a.txt', 'one\n'));
    const previous = await fs.stat(path.join(directory, 'a.txt'));
    await change(async () => {
      await write('a.txt', 'two\n');
      await fs.utimes(path.join(directory, 'a.txt'), previous.atime, previous.mtime);
    });
    const result = await summary();
    expect((await runtime.diff({ directory, rootSessionID: 'a', revision: result.revision, file: 'a.txt' })).patch).toContain('+two');
    await restore(result);
    expect(await fs.readFile(path.join(directory, 'a.txt'), 'utf8')).toBe('base\n');
  });

  test('read-only shell calls preserve Undo/Redo before and after restoring files', async () => {
    // Confined read-only calls, as the product records them: an exact empty
    // receipt. One after Undo joins the operation set Redo restores.
    const readOnly = async () => {
      const op = input(); await runtime.begin(op); command('status', '--short'); await runtime.finish(op);
      await runtime.recordReceipt({ ...op, source: 'confined-execution', files: [] });
    };
    await change(() => write('a.txt', 'edited\n')); const original = await summary();
    await readOnly();
    expect((await summary()).revision).toBe(original.revision);
    await restore(original);
    await readOnly();
    const undone = await summary(); expect(undone.undone).toBe(true);
    await restore(undone, true);
    expect(await fs.readFile(path.join(directory, 'a.txt'), 'utf8')).toBe('edited\n');
  });

  // Pinned as found (X2d-0): a read-only call after Undo that has only a
  // snapshot (no exact receipt) joins the undone operation set, and the owned
  // preview refuses any member without exact evidence, so Redo is unavailable.
  // The runtime's own restore path (deleted in X2d-0, never reached by the
  // product since v2.0.0) did not check members.
  test('a snapshot-only read-only call after Undo leaves Redo without restore evidence', async () => {
    await change(() => write('a.txt', 'edited\n'));
    await restore(await summary());
    await change(async () => command('status', '--short'));
    const undone = await summary(); expect(undone).toMatchObject({ undone: true, restoreAvailable: true });
    const preview = await runtime.previewRestore({ directory, rootSessionID: 'a', summary: undone });
    expect(preview).toMatchObject({ restoreAvailable: false, restoreReasons: ['restore_evidence_unavailable'] });
    expect(preview.restoreProof).toBeUndefined();
    await expect(restore(undone, true)).rejects.toMatchObject({ code: 'restore_proof_stale' });
    expect(await fs.readFile(path.join(directory, 'a.txt'), 'utf8')).toBe('base\n');
  });

  test('deduplicates exact receipts but rejects a reused call identity in another message', async () => {
    const op = input(); await runtime.begin(op); await runtime.begin(op);
    await write('a.txt', 'first\n'); await finish(op); await runtime.finish(op);
    expect((await summary()).coverage).toBe('complete');
    expect((await summary()).files).toHaveLength(1);
    await runtime.begin({ ...op, messageID: 'another-message' });
    await write('a.txt', 'unobserved-reused-call\n');
    expect((await summary()).reasons).toContain('capture_identity_reused');
  });

});
