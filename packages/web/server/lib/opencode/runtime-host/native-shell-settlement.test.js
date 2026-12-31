import { expect, test } from 'vitest';
import { createNativeAdmissionOwner } from './native-admission-owner.js';
import { unpublishedShellMessage } from './native-shell-completion.js';

for (const row of [
  { state: 'published', cancelled: false, exitCode: 0, expected: 'completed' },
  { state: 'published', cancelled: false, exitCode: 2, expected: 'error' },
  { state: 'published', cancelled: false, exitCode: 0, expected: 'completed', partial: true },
  { state: 'cancelled', cancelled: true, exitCode: 137, expected: 'cancelled' },
  { state: 'cancelled', cancelled: false, exitCode: 137, expected: 'error' },
]) test(`background shell projects ${row.expected} from its host receipt`, async () => {
  const directory = '/project', sessionID = 'ses_root', jobID = 'job_shell', id = 'msg_notice', command = 'fixture';
  const lease = { state: row.state, token: 'lease', scope: { sessionID }, nativeShellJob: { jobID, notificationID: id, command },
    ...(row.partial ? { result: { outcome: 'partial', conflicts: [{ path: 'conflict.txt' }] } } : {}) };
  const owner = createNativeAdmissionOwner({ directory, ownerID: 'fixture', getSession: async id => ({ id, directory }),
    runtime: { registerNativeSession: async () => {}, nativeAdmissionState: async () => ({ revision: 0, held: false }) },
    authorizeOperation: async () => {}, getShellJobReceipt: async () => ({ lease,
      receipt: { terminated: true, confined: true, cancelled: row.cancelled, exitCode: row.exitCode } }) });
  const nativeJob = { id: jobID, type: 'shell', status: 'completed', title: command, notificationID: id, output: 'partial output' };
  const input = { id, sessionID, description: command, nativeJob, noticesAhead: true, metadata: { jobID, shellID: jobID },
    text: `<background-result kind="shell" id="${jobID}" state="completed" command="${command}">\npartial output\n</background-result>` };
  try {
    const permit = await owner.handleRpc('native.admission.authorize', { operation: 'session.synthetic', sessionID, messageID: id, input });
    const sealed = await owner.handleRpc('native.admission.sealSynthetic', { permit, input });
    expect(sealed.state).toBe(row.expected);
    expect(sealed.exit).toBe(row.exitCode);
    expect(sealed.nativeShellText).toContain(`state="${row.expected}"`);
    expect(sealed.nativeShellText).toContain('partial output');
    if (row.partial) { expect(sealed.nativeShellText).toContain('conflict.txt'); expect(sealed.publication).toEqual({ outcome: 'partial', conflicts: ['conflict.txt'] }); }
    await expect(owner.handleRpc('native.admission.sealSynthetic', { permit, input: { ...input, text: 'forged' } })).rejects.toMatchObject({ code: 'native_completion_capability_required' });
  } finally { owner.dispose(); }
});

test('a command that ended by itself, but whose files were refused, says so in its notice', async () => {
  const directory = '/project', sessionID = 'ses_root', jobID = 'job_shell', id = 'msg_notice', command = 'fixture';
  const lease = { state: 'cancelled', token: 'lease', scope: { sessionID }, nativeShellJob: { jobID, notificationID: id, command } };
  const owner = createNativeAdmissionOwner({ directory, ownerID: 'fixture', getSession: async id => ({ id, directory }),
    runtime: { registerNativeSession: async () => {}, nativeAdmissionState: async () => ({ revision: 0, held: false }) },
    authorizeOperation: async () => {}, getShellJobReceipt: async () => ({ lease, receipt: { terminated: true, confined: true, cancelled: false, exitCode: 0 } }) });
  const notice = async output => {
    const nativeJob = { id: jobID, type: 'shell', status: 'completed', title: command, notificationID: id, output };
    const input = { id, sessionID, description: command, nativeJob, noticesAhead: true, metadata: { jobID, shellID: jobID },
      text: `<background-result kind="shell" id="${jobID}" state="completed" command="${command}">\n${output ?? 'Command completed'}\n</background-result>` };
    const permit = await owner.handleRpc('native.admission.authorize', { operation: 'session.synthetic', sessionID, messageID: id, input });
    return (await owner.handleRpc('native.admission.sealSynthetic', { permit, input })).nativeShellText;
  };
  try {
    expect(unpublishedShellMessage({ code: 'opencode_not_found', exitCode: 0 })).toContain('the message that started it was undone');
    const named = unpublishedShellMessage({ code: 'native_session_access_revoked', exitCode: 0 });
    expect(named).toContain('access to this session ended while it ran (native_session_access_revoked)');
    // The controller already named the reason; it is not said twice. A notice rebuilt without it still says what happened.
    const texts = [await notice(`done\n\n${named}`), await notice('done'), await notice(undefined)];
    expect(texts[0]).toContain(`\ndone\n\n${named}\n<`);
    for (const text of texts) {
      expect(text).toContain('state="error"'); expect(text).not.toContain('undefined');
      expect(text.split('were not brought into the project')).toHaveLength(2);
    }
  } finally { owner.dispose(); }
});

test('background completion refuses uncertain or unconfined termination', async () => {
  const directory = '/project', sessionID = 'ses_root', jobID = 'job_shell', id = 'msg_notice', command = 'fixture';
  const lease = { state: 'published', token: 'lease', scope: { sessionID }, nativeShellJob: { jobID, notificationID: id, command } };
  let receipt;
  const owner = createNativeAdmissionOwner({ directory, ownerID: 'fixture', getSession: async id => ({ id, directory }),
    runtime: { registerNativeSession: async () => {}, nativeAdmissionState: async () => ({ revision: 0, held: false }) },
    authorizeOperation: async () => {}, getShellJobReceipt: async () => ({ lease, receipt }) });
  const nativeJob = { id: jobID, type: 'shell', status: 'completed', title: command, notificationID: id, output: 'partial' };
  const input = { id, sessionID, description: command, nativeJob, noticesAhead: true, metadata: { jobID, shellID: jobID },
    text: `<background-result kind="shell" id="${jobID}" state="completed" command="${command}">\npartial\n</background-result>` };
  try {
    for (receipt of [undefined, { terminated: false, confined: true }, { terminated: true, confined: false }])
      await expect(owner.handleRpc('native.admission.authorize', { operation: 'session.synthetic', sessionID, messageID: id, input }))
        .rejects.toMatchObject({ code: 'native_completion_receipt_invalid' });
  } finally { owner.dispose(); }
});

test('a Compact may take a waiting notice along only when no step is coming for it', async () => {
  const directory = '/project', sessionID = 'ses_root', ended = { state: 'published' }, stopped = { state: 'cancelled', stoppedBy: 'operator' };
  const ask = async ({ record, leases, input = {} }) => {
    const owner = createNativeAdmissionOwner({ directory, ownerID: 'fixture', getSession: async () => { throw new Error('asked under the inbox lock'); },
      runtime: { registerNativeSession: async () => {},
        nativeShellJob: async ({ jobID }) => { if (!leases[jobID]) throw Object.assign(new Error('gone'), { code: 'execution_reverted' }); return leases[jobID]; } },
      authorizeOperation: async () => {}, readQueuedPrimaryRecord: async () => record });
    try { return await owner.handleRpc('native.admission.noStepOwed', { sessionID, directory, jobIDs: Object.keys(leases), ...input }); }
    finally { owner.dispose(); }
  };
  for (const state of ['cancelled', 'needs_attention', 'superseded']) expect(await ask({ record: { state }, leases: { job_1: ended } })).toBe(true);
  expect(await ask({ record: { state: 'completed' }, leases: { job_1: stopped } })).toBe(true);
  expect(await ask({ record: { state: 'completed' }, leases: { job_1: undefined } })).toBe(true);
  // One notice whose step is coming keeps all of them.
  for (const record of [{ state: 'completed' }, { state: 'observing' }, undefined]) expect(await ask({ record, leases: { job_1: stopped, job_2: ended } })).toBe(false);
  for (const jobIDs of [[], ['not valid'], 'job_1']) await expect(ask({ record: { state: 'cancelled' }, leases: {}, input: { jobIDs } })).rejects.toMatchObject({ code: 'native_notice_scope_invalid' });
});
