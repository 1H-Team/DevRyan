import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { createPrimaryRecoveryController } from '@devryan/harness-runtime/lib/provider-recovery.js';
import { createNativeShellContinuationVerifier } from './native-shell-continuation.js';
import { createNativePrimaryStepOwner } from './primary-step-owner.js';

const cleanups = [];
afterEach(async () => { for (const cleanup of cleanups.splice(0).reverse()) await cleanup(); });

const user = (id, metadata) => ({ info: { id, sessionID: 'ses_root', role: 'user', metadata }, parts: [] });
const assistant = (id, parentID, callID) => ({ info: { id, sessionID: 'ses_root', role: 'assistant', parentID },
  turnOwnership: { source: 'native-sequence', userMessageID: parentID },
  parts: [{ type: 'tool', tool: 'bash', callID, state: { status: 'completed' } }] });
const compact = id => ({ ...user(id), parts: [{ type: 'compaction' }] });
function fixture() {
  const record = { sessionID: 'ses_root', directory: '/project', anchorID: 'msg_anchor' };
  const observation = { complete: true, session: { id: 'ses_root', directory: '/project' }, messages: [
    user('msg_anchor'), assistant('msg_first', 'msg_anchor', 'call_first'), compact('msg_compact'),
    assistant('msg_second', 'msg_compact', 'call_second'),
    user('msg_shell1', { source: 'shell', jobID: 'job_1', shellID: 'job_1' }),
    user('msg_shell2', { source: 'shell', jobID: 'job_2', shellID: 'job_2' }), compact('msg_tail'),
  ] };
  const proofs = Object.fromEntries(['1', '2'].map((index) => [`job_${index}`, {
    lease: { directory: '/project', state: 'published', scope: { sessionID: 'ses_root',
      userMessageID: index === '1' ? 'msg_anchor' : 'msg_compact',
      messageID: index === '1' ? 'msg_first' : 'msg_second', callID: index === '1' ? 'call_first' : 'call_second' },
    nativeShellJob: { jobID: `job_${index}`, notificationID: `msg_shell${index}`, deliveredID: `msg_shell${index}` } },
    receipt: { terminated: true, confined: true },
  }]));
  let reads = 0;
  const stored = {}, readMessage = async ({ messageID }) => stored[messageID] ?? null;
  const state = { revision: 4, held: false, reverting: false };
  const verifier = createNativeShellContinuationVerifier({ runtime: { nativeAdmissionState: async () => {
    reads++; return { ...state };
  } }, getShellJobReceipt: async ({ jobID }) => proofs[jobID] ?? {}, readMessage });
  return { record, observation, proofs, state, stored, verifier, reads: () => reads };
}

it('proves multiple background jobs across compaction with receipts from the same objective', async () => {
  const f = fixture();
  expect(await f.verifier(f.record, f.observation, 'msg_tail')).toEqual({ kind: 'native-shell' });
  expect(f.reads()).toBe(2);
  f.record.activeUserID = 'msg_shell1';
  expect(await f.verifier(f.record, f.observation, 'msg_tail')).toEqual({ kind: 'native-shell' });
});

it('rejects forged metadata, unowned calls, changed objectives and incomplete or reverted history', async () => {
  const invalidations = [
    f => { f.proofs.job_1.lease.nativeShellJob.deliveredID = 'msg_other'; },
    f => { f.proofs.job_1.receipt.terminated = false; },
    f => { f.proofs.job_1.receipt.confined = false; },
    f => { f.proofs.job_1.lease.state = 'active'; },
    f => { f.proofs.job_1.lease.scope.userMessageID = 'msg_foreign'; },
    f => { f.proofs.job_1.lease.scope.callID = 'call_foreign'; },
    f => { f.observation.messages[1].turnOwnership.source = 'display'; },
    f => { f.observation.messages[1].parts[0].tool = 'write'; },
    f => { f.observation.messages[1].parts[0].state.status = 'running'; },
    f => { f.observation.messages.splice(3, 0, user('msg_intervening')); },
    f => { f.observation.messages.push(user('msg_new')); },
    f => { f.observation.messages.push(compact('msg_anchor')); },
    f => { f.observation.messages[4].info.sessionID = 'ses_foreign'; },
    f => { f.observation.session.revert = { messageID: 'msg_anchor' }; },
    f => { f.observation.complete = false; },
    f => { f.state.held = true; },
  ];
  for (const invalidate of invalidations) {
    const f = fixture(); invalidate(f);
    expect(await f.verifier(f.record, f.observation, 'msg_tail')).toBeNull();
  }
});

it('fails closed when a hold races the receipt read or current-generation evidence is unavailable', async () => {
  const f = fixture();
  const verify = createNativeShellContinuationVerifier({
    runtime: { nativeAdmissionState: async () => ({ revision: f.state.revision++, held: false }) },
    getShellJobReceipt: async ({ jobID }) => f.proofs[jobID], readMessage: async () => null,
  });
  expect(await verify(f.record, f.observation, 'msg_tail')).toBeNull();
  const missing = createNativeShellContinuationVerifier({ runtime: { nativeAdmissionState: async () => f.state },
    getShellJobReceipt: async () => { throw new Error('execution_reverted'); }, readMessage: async () => null });
  await expect(missing(f.record, f.observation, 'msg_tail')).rejects.toThrow('execution_reverted');
});


it('ignores only projected native statuses inside a genuine receipt-backed shell and compaction chain',async()=>{
  const f=fixture();
  const notice={...user('msg_status',{devryan:{v:1,origin:'interview',statusOnly:true}}),
    nativeStatus:{source:'native-sequence',kind:'status-only'}};
  f.observation.messages.splice(2,0,notice);
  f.observation.messages.push({...notice,info:{...notice.info,id:'msg_status_tail'}});
  expect(await f.verifier(f.record,f.observation,'msg_tail')).toEqual({kind:'native-shell'});
  delete notice.nativeStatus;
  expect(await f.verifier(f.record,f.observation,'msg_tail')).toBeNull();
});

describe('a command of an earlier prompt that ends after a later one', () => {
  const later = () => {
    const f = fixture();
    f.record.anchorID = 'msg_later';
    f.observation.messages = [user('msg_anchor'), assistant('msg_first', 'msg_anchor', 'call_first'), user('msg_later'),
      { ...assistant('msg_answer', 'msg_later'), parts: [] }, user('msg_shell1', { source: 'shell', jobID: 'job_1', shellID: 'job_1' })];
    return f;
  };
  it('is proved by its own call under its own prompt', async () => {
    const f = later();
    expect(await f.verifier(f.record, f.observation, 'msg_shell1')).toEqual({ kind: 'native-shell' });
  });
  it('is proved together with a command of the later prompt', async () => {
    const f = later();
    f.observation.messages.splice(3, 1, assistant('msg_second', 'msg_later', 'call_second'));
    f.proofs.job_2.lease.scope.userMessageID = 'msg_later';
    f.observation.messages.push(user('msg_shell2', { source: 'shell', jobID: 'job_2', shellID: 'job_2' }));
    expect(await f.verifier(f.record, f.observation, 'msg_shell2')).toEqual({ kind: 'native-shell' });
  });
  it.each([
    ['its prompt is no longer in the history', f => { f.observation.messages.splice(0, 1); }],
    ['its call is no longer in the history', f => { f.observation.messages.splice(1, 1); }],
    ['its call stands under another prompt', f => { f.observation.messages[1].info.parentID = f.observation.messages[1].turnOwnership.userMessageID = 'msg_later'; }],
    ['its call stands before its prompt', f => { f.observation.messages.unshift(f.observation.messages.splice(1, 1)[0]); }],
    ['its call stands after its notice', f => { f.observation.messages.push(f.observation.messages.splice(1, 1)[0]); }],
    ['its prompt is a reply', f => { f.observation.messages[0].info.role = 'assistant'; }],
    ['it ran in another project', f => { f.proofs.job_1.lease.directory = '/other'; }],
    ['it ran in another session', f => { f.proofs.job_1.lease.scope.sessionID = 'ses_other'; }],
    ['a newer prompt waits for its answer', f => { f.observation.messages.splice(4, 0, user('msg_newest')); }],
  ])('proves nothing when %s', async (_name, change) => {
    const f = later(); change(f);
    expect(await f.verifier(f.record, f.observation, 'msg_shell1')).toBeNull();
  });
});

describe('a command from before the observed part of the history', () => {
  const old = () => {
    const f = fixture();
    Object.assign(f.stored, { msg_anchor: user('msg_anchor'), msg_first: assistant('msg_first', 'msg_anchor', 'call_first') });
    // One message read alone carries no proof of its turn; the ledger took the command only with one.
    delete f.stored.msg_first.turnOwnership; delete f.stored.msg_first.info.parentID;
    f.record.anchorID = 'msg_later';
    f.observation.messages = [user('msg_later'), { ...assistant('msg_answer', 'msg_later'), parts: [] },
      user('msg_shell1', { source: 'shell', jobID: 'job_1', shellID: 'job_1' })];
    return f;
  };
  it('is proved by its prompt and its call, each read by its ID', async () => {
    const f = old();
    expect(await f.verifier(f.record, f.observation, 'msg_shell1')).toEqual({ kind: 'native-shell' });
  });
  it.each([
    ['the prompt was undone', f => { delete f.stored.msg_anchor; }],
    ['the call was undone', f => { delete f.stored.msg_first; }],
    ['only its call is old', f => { f.observation.messages.unshift(user('msg_anchor')); }],
    ['the read answers with another message', f => { f.stored.msg_first = { ...f.stored.msg_first, info: { ...f.stored.msg_first.info, id: 'msg_other' } }; }],
    ['the message belongs to another session', f => { f.stored.msg_first.info.sessionID = 'ses_other'; }],
    ['the prompt is a reply', f => { f.stored.msg_anchor.info.role = 'assistant'; }],
    ['the reply holds another call', f => { f.stored.msg_first.parts[0].callID = 'call_other'; }],
    ['the call is no command', f => { f.stored.msg_first.parts[0].tool = 'write'; }],
    ['the call has not ended', f => { f.stored.msg_first.parts[0].state.status = 'running'; }],
  ])('proves nothing when %s', async (_name, change) => {
    const f = old(); change(f);
    expect(await f.verifier(f.record, f.observation, 'msg_shell1')).toBeNull();
  });
});

it("a command that ends after a reply core continued by itself is proved from the message that reply answered", async () => {
  const f = fixture();
  f.observation.messages = [user('msg_anchor'), assistant('msg_first', 'msg_anchor', 'call_first'), user('msg_core'),
    { ...assistant('msg_answer', 'msg_core'), parts: [] }, user('msg_shell1', { source: 'shell', jobID: 'job_1', shellID: 'job_1' })];
  // Not adopted by the record: text alone proves nothing.
  expect(await f.verifier(f.record, f.observation, 'msg_shell1')).toBeNull();
  f.record.activeUserID = 'msg_core';
  expect(await f.verifier(f.record, f.observation, 'msg_shell1')).toEqual({ kind: 'native-shell' });
  f.record.activeUserID = 'msg_gone';
  expect(await f.verifier(f.record, f.observation, 'msg_shell1')).toBeNull();
});

it('the step of an earlier command runs under the later prompt, with its limits, and never after a Stop', async () => {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-shell-step-'));
  cleanups.push(() => fs.rm(directory, { recursive: true, force: true }));
  const model = { providerID: 'openai', modelID: 'gpt-5.6-sol', agent: 'orchestrator' };
  const reply = (id, parentID, variant, callID) => ({ info: { id, sessionID: 'ses_root', role: 'assistant', parentID, ...model, variant, finish: 'stop', time: { created: 1, completed: 2 } },
    turnOwnership: { source: 'native-sequence', userMessageID: parentID },
    parts: callID ? [{ type: 'tool', tool: 'bash', callID, state: { status: 'completed' } }] : [{ type: 'text', text: 'Done.' }] });
  const f = fixture(), state = { complete: true, status: 'idle', blocked: false, blockedByRequests: false, managedBarrierState: 'clear', executionOutcomes: [],
    session: { id: 'ses_root', directory: '/project' }, messages: [] };
  const controller = createPrimaryRecoveryController({ directory, mode: 'observe', isManaged: () => true, now: () => 10, pollMs: 1_000_000, progressTimeoutMs: false,
    authorize: async () => true, observeTurn: async () => structuredClone(state), abortSession: async () => {}, promptSession: async () => {},
    verifyOwnedNativeContinuation: f.verifier });
  await controller.initialize(); cleanups.push(() => controller.drain());
  const hello = () => controller.plugin({ action: 'hello', instanceID: 'fixture', policyVersion: 1, version: '2.6.6' });
  await hello();
  const acknowledged = [];
  const step = createNativePrimaryStepOwner({ instanceID: 'fixture',
    admissionOwner: { handleRpc: async (_name, input) => input.existingPermit, acknowledgeStartedContinuation: async input => { acknowledged.push(input.userMessageID); } },
    openCodeClient: { sessions: { get: async () => state.session, message: async (_session, id) => state.messages.find(message => message.info.id === id) } },
    primaryRuntime: { readRecord: controller.readRecord, helloNative: hello, plugin: controller.plugin, adoptOwnedNativeContinuation: controller.adoptOwnedNativeContinuation } });
  const started = id => step({ permit: { token: 'permit' }, event: { type: 'session.step.started', durable: { seq: 1, aggregateID: 'ses_root' },
    data: { sessionID: 'ses_root', assistantMessageID: id, agent: model.agent, model: { providerID: model.providerID, id: model.modelID } } } });
  const answer = async (prompt, id, variant, callID, settles = true) => {
    await controller.admit({ sessionID: 'ses_root', directory: '/project', primary: true, executionGeneration: 2,
      body: { messageID: prompt, agent: model.agent, model: { providerID: model.providerID, modelID: model.modelID }, variant } });
    const message = reply(id, prompt, variant, callID), { completed } = message.info.time;
    delete message.info.time.completed; state.status = 'busy'; state.messages.push(user(prompt), message);
    await started(id); message.info.time.completed = completed;
    if (!settles) return;
    state.status = 'idle';
    await controller.observe({ type: 'session.status', properties: { sessionID: 'ses_root', status: { type: 'idle' } } });
    expect((await controller.readRecord('ses_root')).state).toBe('completed');
  };
  await answer('msg_anchor', 'msg_first', 'xhigh', 'call_first');
  await answer('msg_later', 'msg_answer', 'low');
  state.messages.push(user('msg_shell1', { source: 'shell', jobID: 'job_1', shellID: 'job_1' })); state.status = 'busy';
  const ask = (action, variant) => controller.nativeStreamContinuation({ action, sessionID: 'ses_root', directory: '/project', instanceID: 'fixture',
    configurationDigest: 'a'.repeat(64), permitSha256: 'b'.repeat(64), requestID: 'request', attempt: { traceID: 'trace', spanID: 'span' }, execution: { ...model, variant } }, async () => {});
  await expect(ask('prepare', 'xhigh')).rejects.toMatchObject({ code: 'native_stream_continuation_fenced' });
  expect(await ask('prepare', 'low')).toBe(true); expect(await ask('send', 'low')).toBe(true);
  // A step that ran as the earlier prompt did is refused, also with a proved notice.
  const wrong = reply('msg_wrong', 'msg_shell1', 'xhigh'); delete wrong.info.time.completed; state.messages.push(wrong);
  await expect(started('msg_wrong')).rejects.toMatchObject({ code: 'native_primary_step_invalid' }); state.messages.pop();
  const next = reply('msg_told', 'msg_shell1', 'low'); delete next.info.time.completed; state.messages.push(next);
  expect(await started('msg_told')).toEqual({ tracked: true });
  expect(acknowledged.at(-1)).toBe('msg_shell1');
  expect(await controller.readRecord('ses_root')).toMatchObject({ anchorID: 'msg_later', activeUserID: 'msg_shell1', variant: 'low', state: 'observing', stepID: 'msg_told' });
  // The other command ends while a third prompt is answered: core takes its notice into that turn.
  Object.assign(next.info.time, { completed: 3 });
  await answer('msg_third', 'msg_busy', 'low', undefined, false);
  state.messages.push(user('msg_shell2', { source: 'shell', jobID: 'job_2', shellID: 'job_2' }));
  Object.assign(f.proofs.job_2.lease.scope, { userMessageID: 'msg_anchor', messageID: 'msg_first', callID: 'call_first' });
  expect(await ask('prepare', 'low')).toBe(true); expect(await ask('send', 'low')).toBe(true);
  const during = reply('msg_during', 'msg_shell2', 'low'); delete during.info.time.completed; state.messages.push(during);
  expect(await started('msg_during')).toEqual({ tracked: true });
  expect(await controller.readRecord('ses_root')).toMatchObject({ anchorID: 'msg_third', activeUserID: 'msg_shell2', state: 'observing', stepID: 'msg_during' });
  // Stop on the later prompt: the next command of the earlier one starts nothing.
  await controller.control('ses_root', 'stop');
  await expect(ask('prepare', 'low')).rejects.toMatchObject({ code: 'native_stream_continuation_fenced' });
});
