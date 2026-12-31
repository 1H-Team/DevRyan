import { createHash } from 'node:crypto';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { afterEach, expect, it } from 'vitest';
import { createWebPrimaryRecoveryRuntime } from './provider-recovery.js';
import { createOpenCodeClient } from '../opencode/opencode-client/index.js';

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

it.each([3, 150, 1500])('tells of a command from %i messages before the present prompt, at the same cost', async (between) => {
  const dataDirectory = await fs.mkdtemp(path.join(os.tmpdir(), 'web-primary-recovery-'));
  cleanup.push(() => fs.rm(dataDirectory, { recursive: true, force: true }));
  const sessionID = 'ses_root', directory = '/project';
  const execution = { providerID: 'fixture', modelID: 'model', agent: 'build', variant: 'default' };
  const user = id => ({ id, type: 'user', text: id, files: [], agents: [], references: [], time: { created: 1 } });
  const reply = (id, content) => ({ id, type: 'assistant', agent: 'build', model: { providerID: 'fixture', id: 'model', variant: 'default' }, content, finish: 'stop',
    time: { created: 2, completed: 3 } });
  const say = [{ type: 'text', text: 'Done.' }];
  const rows = [user('msg_early'), reply('msg_call', [{ type: 'tool', id: 'call_shell', name: 'shell', time: { created: 2, ran: 2, completed: 3 },
    state: { status: 'completed', input: { command: 'sleep 60' }, content: [{ type: 'text', text: 'started' }], structured: {} } }]),
  ...Array.from({ length: between }, (_, index) => index % 2 ? reply(`msg_old${index}`, say) : user(`msg_old${index}`)),
  user('msg_user'), reply('msg_reply', say),
  { id: 'msg_notice', type: 'synthetic', sessionID, text: 'ended', metadata: { source: 'shell', jobID: 'sh_1', shellID: 'sh_1' }, time: { created: 4 } }];
  const requests = [];
  const native = createOpenCodeClient({ getRuntime: () => ({ generation: 2, baseUrl: 'http://127.0.0.1:1', epoch: 1, authorization: 'Bearer fixture' }), fetchImpl: async (url) => {
    const target = new URL(url), { pathname } = target; requests.push(pathname);
    if (pathname === `/api/session/${sessionID}`) return Response.json({ data: { id: sessionID, projectID: 'p', title: 't', location: { directory }, cost: 0,
      tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, time: { created: 1, updated: 1 } } });
    if (pathname === `/api/session/${sessionID}/message`) {
      const end = Number(target.searchParams.get('cursor') ?? rows.length), start = Math.max(0, end - Number(target.searchParams.get('limit')));
      return Response.json({ data: rows.slice(start, end).reverse(), cursor: start > 0 ? { next: String(start) } : {} });
    }
    const row = rows.find(item => pathname === `/api/session/${sessionID}/message/${item.id}`);
    return row ? Response.json({ data: row }) : Response.json({ _tag: 'MessageNotFoundError' }, { status: 404 });
  } });
  const client = { generation: () => 2, sessions: { ...native.sessions, status: async () => ({}) }, health: { runtimeInfo: async () => ({ version: '2.6.6' }) },
    interaction: { permissions: { list: async () => [] }, questions: { list: async () => [] } } };
  const now = Date.now(), key = createHash('sha256').update(sessionID).digest('hex');
  const records = path.join(dataDirectory, 'harness', 'provider-recovery');
  await fs.mkdir(records, { recursive: true });
  await fs.writeFile(path.join(records, `${key}.json`), JSON.stringify({ version: 1, key, record: { version: 1, sessionID, directory, anchorID: 'msg_user',
    ...execution, tools: {}, owner: 'owner', executionGeneration: 2, state: 'completed', reason: null, attemptCount: 0, failedID: null, recoveryID: null,
    stepID: 'msg_reply', requestedAt: null, instanceID: 'controller', guardedIDs: [], createdAt: now, cancellationGeneration: 1, revision: 1, updatedAt: now,
    failure: null, failureObserved: false, failureKind: null } }));
  const lease = { directory, state: 'published', scope: { sessionID, userMessageID: 'msg_early', messageID: 'msg_call', callID: 'call_shell' },
    nativeShellJob: { jobID: 'sh_1', notificationID: 'msg_notice', deliveredID: 'msg_notice' } };
  const runtime = createWebPrimaryRecoveryRuntime({ openCodeClient: client, dataDirectory, isManaged: () => true, mode: 'observe',
    getSessionExecutionHost: () => ({ runtime: { nativeAdmissionState: async () => ({ held: false, reverting: false, revision: 1 }), executionOutcomes: async () => [] },
      nativeShellJobReceipt: async () => ({ lease, receipt: { terminated: true, confined: true } }) }),
    getManagedRuntime: () => ({ handleRpc: async () => ({ state: 'clear' }) }),
    getMultiUserRuntime: () => ({ canSessionTokenHashAccess: async () => true }), recordIncident: () => {} });
  await runtime.initialize?.();
  cleanup.push(() => runtime.drain?.());
  await runtime.helloNative({ instanceID: 'controller', policyVersion: 1 }, { authorize: async () => {}, isCurrent: () => true });
  const prepare = () => runtime.nativeStreamContinuation({ action: 'prepare', sessionID, directory, instanceID: 'controller', configurationDigest: 'd'.repeat(64),
    permitSha256: 'c'.repeat(64), execution, requestID: 'request' }, async () => {});
  requests.length = 0;
  expect(await prepare()).toBe(true);
  expect(requests.filter(item => item.endsWith('/message')).length).toBeLessThanOrEqual(2);
  expect(requests.filter(item => item.includes('/message/'))).toEqual([`/api/session/${sessionID}/message/msg_early`, `/api/session/${sessionID}/message/msg_call`].filter(() => between > 3));
  // Undone since: neither message is in the session any more.
  rows.splice(0, 2);
  await expect(prepare()).rejects.toMatchObject({ code: 'native_stream_continuation_fenced' });
});
