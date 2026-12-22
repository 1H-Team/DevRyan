import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { afterEach, expect, it } from 'vitest';
import { createWebPrimaryRecoveryRuntime } from './provider-recovery.js';

const cleanup = [];
afterEach(async () => { for (const action of cleanup.splice(0).reverse()) await action(); });

it('refuses to start without the session execution host', () => {
  expect(() => createWebPrimaryRecoveryRuntime({ dataDirectory: '/unused' })).toThrow('session execution host is required');
});

it('lets a background command that ended after the reply start the next step, with the proof the application gives it', async () => {
  const dataDirectory = await fs.mkdtemp(path.join(os.tmpdir(), 'web-primary-recovery-'));
  cleanup.push(() => fs.rm(dataDirectory, { recursive: true, force: true }));
  const sessionID = 'ses_root', directory = '/project';
  const execution = { providerID: 'fixture', modelID: 'model', agent: 'build', variant: 'default' };
  const message = (id, role, extra = {}, parts = []) => ({ info: { id, sessionID, role, ...extra }, parts });
  const reply = message('msg_reply', 'assistant', { parentID: 'msg_user', ...execution, time: { created: 2, completed: 3 }, finish: 'stop' },
    [{ type: 'tool', tool: 'bash', callID: 'call_shell', state: { status: 'completed' } }]);
  reply.turnOwnership = { source: 'native-sequence', userMessageID: 'msg_user' };
  const messages = [message('msg_user', 'user'), reply,
    message('msg_notice', 'user', { metadata: { source: 'shell', jobID: 'sh_1', shellID: 'sh_1' } }, [{ type: 'text', synthetic: true, text: 'ended' }])];
  const client = { generation: () => 2, health: { runtimeInfo: async () => ({ version: '2.6.6' }) },
    interaction: { permissions: { list: async () => [] }, questions: { list: async () => [] } },
    sessions: { get: async () => ({ id: sessionID, directory }), status: async () => ({}), messages: async () => ({ records: messages }) } };
  const now = Date.now(), key = createHash('sha256').update(sessionID).digest('hex');
  const records = path.join(dataDirectory, 'harness', 'provider-recovery');
  await fs.mkdir(records, { recursive: true });
  await fs.writeFile(path.join(records, `${key}.json`), JSON.stringify({ version: 1, key, record: { version: 1, sessionID, directory, anchorID: 'msg_user',
    ...execution, tools: {}, owner: 'owner', executionGeneration: 2, state: 'completed', reason: null, attemptCount: 0, failedID: null, recoveryID: null,
    stepID: 'msg_reply', requestedAt: null, instanceID: 'controller', guardedIDs: [], createdAt: now, cancellationGeneration: 1, revision: 1, updatedAt: now,
    failure: null, failureObserved: false, failureKind: null } }));
  // As in application.js, where the execution host is a later `const` of the same function.
  const runtime = createWebPrimaryRecoveryRuntime({ openCodeClient: client, dataDirectory, isManaged: () => true, mode: 'observe',
    getSessionExecutionHost: () => sessionExecutionHost, getManagedRuntime: () => ({ handleRpc: async () => ({ state: 'clear' }) }),
    getMultiUserRuntime: () => ({ canSessionTokenHashAccess: async () => true }), recordIncident: () => {} });
  let lease = { directory, state: 'published', scope: { sessionID, userMessageID: 'msg_user', messageID: 'msg_reply', callID: 'call_shell' },
    nativeShellJob: { jobID: 'sh_1', notificationID: 'msg_notice', deliveredID: 'msg_notice' } };
  const sessionExecutionHost = { runtime: { nativeAdmissionState: async () => ({ held: false, reverting: false, revision: 1 }), executionOutcomes: async () => [] },
    nativeShellJobReceipt: async () => ({ lease, receipt: { terminated: true, confined: true } }) };
  await runtime.initialize?.();
  cleanup.push(() => runtime.drain?.());
  await runtime.helloNative({ instanceID: 'controller', policyVersion: 1 }, { authorize: async () => {}, isCurrent: () => true });
  const prepare = () => runtime.nativeStreamContinuation({ action: 'prepare', sessionID, directory, instanceID: 'controller', configurationDigest: 'd'.repeat(64),
    permitSha256: 'c'.repeat(64), execution, requestID: 'request' }, async () => {});
  expect(await prepare()).toBe(true);
  lease = { ...lease, state: 'active' };
  await expect(prepare()).rejects.toMatchObject({ code: 'native_stream_continuation_fenced' });
});
