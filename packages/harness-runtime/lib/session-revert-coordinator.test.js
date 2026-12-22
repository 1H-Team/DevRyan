import { afterEach, expect, test } from 'bun:test';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { git } from './session-changes-git.js';
import { createSessionRevertCoordinator } from './session-revert-coordinator.js';
import { cleanupRoots as closeLedgers, createLedger } from '../test/session-mutations-fixture.js';

const roots = [];
afterEach(async () => { await closeLedgers(); await Promise.all(roots.splice(0).map((root) => fs.rm(root, { recursive: true, force: true }))); });
async function fixture() {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-revert-coordinator-')); roots.push(root);
  const directory = await fs.realpath(root);
  const project = path.join(directory, 'project'); await fs.mkdir(project); await git(project, ['init', '--quiet']);
  const runtime = createLedger({ directory: path.join(directory, 'ledger') });
  const sessions = new Map(['a', 'b'].map((id) => [id, { id, directory: project }]));
  const calls = [], events = [];
  const conversation = {
    capabilities: async () => ({ conversationOnlyRevert: 1 }),
    get: async ({ sessionID }) => sessions.get(sessionID),
    revert: async (input) => { calls.push(input); const session = { ...sessions.get(input.sessionID),
      revert: { messageID: input.messageID, fileRestore: input.files !== false } }; sessions.set(input.sessionID, session); return session; },
    unrevert: async ({ sessionID }) => { const session = { ...sessions.get(sessionID), revert: undefined }; sessions.set(sessionID, session); return session; },
  };
  const cancellations = [];
  const executions = { isConfined: async () => true, cancelAndWait: async ({ sessions }) => {
    cancellations.push(sessions); return { terminated: true, sessions };
  } };
  const create = () => createSessionRevertCoordinator({ runtime, conversation, executions,
    directory: path.join(directory, 'coordinator'), onDiagnostic: (event) => events.push(event) });
  const begin = (sessionID) => runtime.begin({ directory: project, sessionID, userMessageID: `p${sessionID}`,
    messageID: `m${sessionID}`, callID: `c${sessionID}` });
  return { directory: project, runtime, conversation, executions, sessions, calls, events, cancellations, begin, create,
    read: () => fs.readFile(path.join(project, 'x'), 'utf8'), write: (value) => fs.writeFile(path.join(project, 'x'), value) };
}

test('cold cancellation clears only an unstarted revert after its writers settle', async () => {
  const f = await fixture(); await f.write('before');
  const lease = await f.begin('a');
  const tx = await f.runtime.prepareRevert({ directory: f.directory, sessionID: 'a', messageID: 'pa' });
  const cancel = () => f.runtime.settleRevert({ directory: f.directory, transactionID: tx.id, commit: false, cancelUnstarted: true });
  await expect(cancel()).rejects.toMatchObject({ code: 'mutation_termination_unconfirmed' });
  await f.runtime.cancelLease({ directory: f.directory, token: lease.token });
  await f.runtime.cleanupLease({ directory: f.directory, token: lease.token });
  await cancel();
  expect(await f.runtime.pendingTransactions({ directory: f.directory })).toEqual([]);
  expect(await f.runtime.transaction({ directory: f.directory, transactionID: tx.id })).toMatchObject({ state: 'cancelled' });
  expect(await f.read()).toBe('before'); expect(f.calls).toEqual([]);
  const next = await f.runtime.prepareRevert({ directory: f.directory, sessionID: 'a', messageID: 'pa' });
  await f.runtime.updateTransaction({ directory: f.directory, transactionID: next.id, expectedPhase: 'prepared', phase: 'stopped', boundaries: [{ id: 'a', revert: null }] });
  await expect(f.runtime.settleRevert({ directory: f.directory, transactionID: next.id, commit: false, cancelUnstarted: true }))
    .rejects.toMatchObject({ code: 'mutation_recovery_required' });
  expect(await f.runtime.pendingTransactions({ directory: f.directory })).toHaveLength(1);
});

test('a stale file proof after writer termination cancels the fence without overwriting foreign edits', async () => {
  const f = await fixture(); await f.write('before');
  const lease = await f.begin('a'); await fs.writeFile(path.join(lease.viewDirectory, 'x'), 'after');
  await f.runtime.finish({ directory: f.directory, token: lease.token });
  const selection = { directory: f.directory, sessionID: 'a', revision: 'review', calls: [{ sessionID: 'a', messageID: 'ma', callID: 'ca' }] };
  const proof = await f.runtime.previewFileRestore(selection);
  f.executions.cancelAndWait = async ({ sessions }) => { await f.write('foreign'); return { terminated: true, sessions }; };
  await expect(f.create().restoreFiles({ ...selection, proof })).rejects.toMatchObject({ code: 'restore_proof_stale' });
  expect(await f.read()).toBe('foreign');
  expect(await f.runtime.pendingTransactions({ directory: f.directory })).toEqual([]);
}, 60_000);

test('revert leaves a foreign execution running and merges its late result from its immutable base', async () => {
  const f = await fixture(); await f.write('a=1; b=2');
  const a = await f.begin('a'); await fs.writeFile(path.join(a.viewDirectory, 'x'), 'a=3; b=2');
  await f.runtime.finish({ directory: f.directory, token: a.token });
  const b = await f.begin('b'); await fs.writeFile(path.join(b.viewDirectory, 'x'), 'a=3; b=4');
  const result = await f.create().revert({ directory: f.directory, sessionID: 'a', messageID: 'pa' });
  expect(result.redoAvailable).toBe(true); expect(await f.read()).toBe('a=1; b=2');
  expect(f.cancellations).toEqual([['a']]); expect(f.calls.every((call) => call.files === false)).toBe(true);
  expect(await f.create().revert({ directory: f.directory, sessionID: 'a', messageID: 'pa' })).toEqual(result);
  expect(f.cancellations).toEqual([['a']]);
  await f.runtime.finish({ directory: f.directory, token: b.token }); expect(await f.read()).toBe('a=1; b=4');
  const redone = await f.create().redo({ directory: f.directory, sessionID: 'a' }); expect(await f.read()).toBe('a=3; b=4');
  const cancellations = f.cancellations.length;
  expect(await f.create().redo({ directory: f.directory, sessionID: 'a' })).toEqual(redone);
  expect(f.cancellations).toHaveLength(cancellations);
  await f.runtime.registerPrompt({ directory: f.directory, sessionID: 'a', userMessageID: 'new-prompt' });
  await expect(f.create().redo({ directory: f.directory, sessionID: 'a' })).rejects.toMatchObject({ code: 'redo_unavailable' });
  expect(f.events.some((event) => event.phase === 'committed' && event.transactionID)).toBe(true);
}, 60_000);

test('Revert and Redo preserve explicit partial publication conflicts in the host response', async () => {
  const f = await fixture(); await f.write(Buffer.from([0, 1]));
  const a = await f.begin('a'), b = await f.begin('b');
  await fs.writeFile(path.join(a.viewDirectory, 'x'), Buffer.from([0, 2]));
  await fs.writeFile(path.join(b.viewDirectory, 'x'), Buffer.from([0, 3]));
  await f.runtime.finish({ directory: f.directory, token: a.token });
  await f.runtime.finish({ directory: f.directory, token: b.token });
  const coordinator = f.create();
  expect(await coordinator.revert({ directory: f.directory, sessionID: 'b', messageID: 'pb' }))
    .toMatchObject({ outcome: 'partial', conflicts: [{ path: 'x' }] });
  expect(await coordinator.redo({ directory: f.directory, sessionID: 'b' }))
    .toMatchObject({ outcome: 'partial', conflicts: [{ path: 'x' }] });
  expect(await fs.readFile(path.join(f.directory, 'x'))).toEqual(Buffer.from([0, 2]));
}, 60_000);

test('native conversation holds release only after durable settlement and receive its exact transaction', async () => {
  const f = await fixture(); await f.write('before');
  const lease = await f.begin('a'); await fs.writeFile(path.join(lease.viewDirectory, 'x'), 'after');
  await f.runtime.finish({ directory: f.directory, token: lease.token });
  const releases = [];
  f.conversation.capabilities = async () => ({ conversationOnlyRevert: 1 });
  f.conversation.releaseHolds = async input => {
    const transaction = await f.runtime.transaction(input);
    expect(transaction.state).toBe('committed'); releases.push(input);
  };
  const result = await f.create().revert({ directory: f.directory, sessionID: 'a', messageID: 'pa' });
  expect(f.calls[0].transactionID).toBe(result.verification.transactionID);
  expect(releases).toEqual([{ directory: f.directory, sessions: ['a'], transactionID: result.verification.transactionID }]);
  expect(await f.read()).toBe('before');
}, 60_000);

test('cancellation acceptance without authoritative termination cannot change files or conversation', async () => {
  const f = await fixture(); await f.write('before');
  const a = await f.begin('a'); await fs.writeFile(path.join(a.viewDirectory, 'x'), 'after');
  f.executions.cancelAndWait = async () => ({ accepted: true });
  await expect(f.create().revert({ directory: f.directory, sessionID: 'a', messageID: 'pa' }))
    .rejects.toMatchObject({ code: 'mutation_cancellation_failed' });
  expect(f.calls).toHaveLength(0); expect(await f.read()).toBe('before');
  await expect(f.runtime.finish({ directory: f.directory, token: a.token })).rejects.toMatchObject({ code: 'execution_reverted' });
  f.executions.cancelAndWait = async ({ sessions }) => ({ terminated: true, sessions });
  await f.create().recover({ directory: f.directory }); expect(f.sessions.get('a').revert.messageID).toBe('pa');
}, 60_000);

test('missing ownership and unsupported execution do not mutate conversation or files', async () => {
  const f = await fixture(); await f.write('original');
  await expect(f.create().revert({ directory: f.directory, sessionID: 'a', messageID: 'old' }))
    .rejects.toMatchObject({ code: 'mutation_history_unavailable' });
  f.executions.isConfined = async () => false;
  await expect(f.create().revert({ directory: f.directory, sessionID: 'a', messageID: 'old' }))
    .rejects.toMatchObject({ code: 'mutation_runtime_unsupported' });
  expect(f.calls).toHaveLength(0); expect(await f.read()).toBe('original');
});

test('a lost conversation response restores the previous boundary without undoing foreign writes', async () => {
  const f = await fixture(); await f.write('a=1; b=2'); const a = await f.begin('a');
  await fs.writeFile(path.join(a.viewDirectory, 'x'), 'a=3; b=2');
  await f.runtime.finish({ directory: f.directory, token: a.token });
  const revert = f.conversation.revert;
  f.conversation.revert = async (input) => { await revert(input); await f.write('a=3; b=4'); throw new Error('lost response'); };
  await expect(f.create().revert({ directory: f.directory, sessionID: 'a', messageID: 'pa' })).rejects.toThrow('lost response');
  expect(f.sessions.get('a').revert).toBeUndefined(); expect(await f.read()).toBe('a=3; b=4');
  expect(await f.runtime.pendingTransactions({ directory: f.directory })).toEqual([]);
}, 60_000);

test('session directory mismatch cannot admit a revert', async () => {
  const f = await fixture(); f.sessions.set('a', { id: 'a', directory: path.dirname(f.directory) });
  await expect(f.create().revert({ directory: f.directory, sessionID: 'a', messageID: 'pa' }))
    .rejects.toMatchObject({ code: 'session_directory_mismatch' }); expect(f.cancellations).toHaveLength(0);
});

test('an unknown persisted phase cannot default to committing file changes', async () => {
  const f = await fixture(); await f.write('before'); const a = await f.begin('a');
  await fs.writeFile(path.join(a.viewDirectory, 'x'), 'after');
  await f.runtime.finish({ directory: f.directory, token: a.token });
  const readTransaction = f.runtime.transaction;
  f.runtime.transaction = async (input) => ({ ...await readTransaction(input), phase: 'unknown-version' });
  await expect(f.create().revert({ directory: f.directory, sessionID: 'a', messageID: 'pa' }))
    .rejects.toMatchObject({ code: 'mutation_recovery_required' });
  expect(f.calls).toHaveLength(0); expect(f.cancellations).toHaveLength(0);
  expect(await f.read()).toBe('after');
}, 60_000);

test('startup recovery and a subdirectory retry share the same transaction owner', async () => {
  const f = await fixture();
  const subdirectory = path.join(f.directory, 'nested'); await fs.mkdir(subdirectory);
  f.sessions.set('a', { id: 'a', directory: subdirectory });
  await f.runtime.registerPrompt({ directory: subdirectory, sessionID: 'a', userMessageID: 'pa' });
  await f.runtime.prepareRevert({ directory: subdirectory, sessionID: 'a', messageID: 'pa' });
  const entered = Promise.withResolvers(), release = Promise.withResolvers();
  f.executions.cancelAndWait = async ({ sessions }) => {
    f.cancellations.push(sessions); entered.resolve(); await release.promise;
    return { terminated: true, sessions };
  };
  const retry = f.create().revert({ directory: subdirectory, sessionID: 'a', messageID: 'pa' });
  await entered.promise;
  const recovery = f.create().recover({ directory: f.directory });
  // Allow recovery to contend while the first owner is awaiting termination.
  await new Promise((resolve) => setTimeout(resolve, 300));
  release.resolve(); await Promise.all([retry, recovery]);
  expect(f.cancellations).toEqual([['a']]);
  expect(f.calls).toHaveLength(1);
  expect(f.sessions.get('a').revert.messageID).toBe('pa');
}, 60_000);

test('a session its conversation owner refuses keeps its state: no durable fence is left by undo or redo', async () => {
  const f = await fixture(); await f.write('before');
  const lease = await f.begin('a'); await fs.writeFile(path.join(lease.viewDirectory, 'x'), 'after');
  await f.runtime.finish({ directory: f.directory, token: lease.token });
  const fenced = new Set(['a']), refusal = { code: 'native_recovered_input_fenced' };
  f.conversation.assertOpen = async ({ sessionID }) => { if (fenced.has(sessionID)) throw Object.assign(new Error('waiting'), refusal); };
  const input = { directory: f.directory, sessionID: 'a', messageID: 'pa' };
  const settled = async (text) => { expect(await f.read()).toBe(text); expect(await f.runtime.pendingTransactions({ directory: f.directory })).toEqual([]); };
  await expect(f.create().revert(input)).rejects.toMatchObject(refusal); await settled('after');
  expect(f.cancellations).toEqual([]);
  fenced.clear(); await f.create().revert(input); await settled('before');
  fenced.add('a'); await expect(f.create().redo(input)).rejects.toMatchObject(refusal); await settled('before');
  // Refused only once the writers have stopped, as for a subagent of the session: the transaction is cancelled.
  let asked = 0; f.conversation.assertOpen = async () => { if (++asked === 2) throw Object.assign(new Error('waiting'), refusal); };
  await expect(f.create().redo(input)).rejects.toMatchObject(refusal); await settled('before');
  fenced.clear(); delete f.conversation.assertOpen; await f.create().redo(input); await settled('after');
}, 60_000);

test('undo and redo restore the right files, or refuse before writing, in a session that lost messages', async () => {
  const lines = (...values) => values.map((value) => `${value}\n`).join('');
  const chat = async () => {
    const f = await fixture(), messages = new Set(); await f.write(lines('start'));
    const revert = f.conversation.revert;
    f.conversation.revert = async (input) => {
      if (!messages.has(input.messageID)) throw Object.assign(new Error('Message not found'), { code: 'message_not_found' });
      return revert(input);
    };
    // What OpenCode does with a new prompt: the undone messages go for good, and so does the marker.
    const say = async (id, text) => {
      const marker = f.sessions.get('a').revert?.messageID;
      if (marker) { const kept = [...messages]; for (const gone of kept.slice(kept.indexOf(marker))) messages.delete(gone); }
      f.sessions.set('a', { id: 'a', directory: f.directory }); messages.add(id);
      if (text === undefined) return f.runtime.registerPrompt({ directory: f.directory, sessionID: 'a', userMessageID: id });
      const lease = await f.runtime.begin({ directory: f.directory, sessionID: 'a', userMessageID: id, messageID: `${id}-reply`, callID: `${id}-call` });
      await fs.appendFile(path.join(lease.viewDirectory, 'x'), lines(text)); await f.runtime.finish({ directory: f.directory, token: lease.token });
    };
    const input = (messageID) => ({ directory: f.directory, sessionID: 'a', ...(messageID ? { messageID } : {}) });
    const refused = async (action) => {
      const file = await f.read(), session = f.sessions.get('a');
      await expect(action()).rejects.toBeDefined();
      expect(await f.read()).toBe(file); expect(f.sessions.get('a')?.revert).toEqual(session.revert);
      expect(await f.runtime.pendingTransactions({ directory: f.directory })).toEqual([]);
    };
    return { ...f, messages, say, refused, undo: (id) => f.create().revert(input(id)), redo: () => f.create().redo(input()) };
  };

  // Undo over two messages, then a new prompt: 2 and 3 are gone from the conversation.
  const undone = await chat();
  for (const id of ['1', '2']) await undone.say(id, id);
  await undone.say('3'); await undone.undo('2'); await undone.say('4', '4');
  expect([...undone.messages]).toEqual(['1', '4']); expect(await undone.read()).toBe(lines('start', 1, 4));
  await undone.refused(undone.redo);
  await undone.undo('4'); expect(await undone.read()).toBe(lines('start', 1));
  await undone.redo(); expect(await undone.read()).toBe(lines('start', 1, 4));
  await undone.undo('1'); expect(await undone.read()).toBe(lines('start'));
  await undone.redo(); expect(await undone.read()).toBe(lines('start', 1, 4));

  // An older database put back: 2 is missing and no undo says why. Its edit is still in the file.
  const older = await chat();
  for (const id of ['1', '2']) await older.say(id, id);
  older.messages.delete('2'); await older.say('3', '3');
  await older.refused(() => older.undo('2'));
  await older.undo('3'); expect(await older.read()).toBe(lines('start', 1, 2));
  await older.redo(); expect(await older.read()).toBe(lines('start', 1, 2, 3));
  await older.undo('1'); expect(await older.read()).toBe(lines('start'));
  await older.redo(); expect(await older.read()).toBe(lines('start', 1, 2, 3));

  // The same after an undo the older database knows nothing of: a redo would bring back 2's edit without 2.
  const redo = await chat();
  for (const id of ['1', '2']) await redo.say(id, id);
  await redo.undo('2'); redo.messages.delete('2'); redo.sessions.set('a', { id: 'a', directory: redo.directory });
  await redo.refused(redo.redo); expect(await redo.read()).toBe(lines('start', 1));
}, 60_000);
