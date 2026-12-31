import { classifyManagedTaskFailure } from '@devryan/orchestration-runtime';
import crypto from 'node:crypto';
import { createNativeShellContinuationVerifier } from '../opencode/runtime-host/native-shell-continuation.js';
import { createPrimaryRecoveryHost, createPrimaryRecoveryManagedAdapter } from '@devryan/harness-runtime';

const ownerHash = (req) => {
  const cookie = String(req.headers?.cookie ?? '').split(';').map((value) => value.trim())
    .find((value) => value.startsWith('oc_app_session='));
  if (!cookie) return null;
  try {
    return crypto.createHash('sha256').update(decodeURIComponent(cookie.slice('oc_app_session='.length))).digest('hex');
  } catch { return null; }
};

/** `getSessionExecutionHost` is read when it is needed: the execution host is built after this runtime. */
export function createWebPrimaryRecoveryRuntime(options) {
  if (typeof options.getSessionExecutionHost !== 'function') throw new TypeError('The session execution host is required');
  const host = createPrimaryRecoveryHost({ ...options,
    executionOutcomes: (input) => options.getSessionExecutionHost().runtime.executionOutcomes(input),
    // Without this proof the notice of a background command that ended is never answered.
    verifyOwnedNativeContinuation: createNativeShellContinuationVerifier({
      runtime: { nativeAdmissionState: (input) => options.getSessionExecutionHost().runtime.nativeAdmissionState(input) },
      getShellJobReceipt: (input) => options.getSessionExecutionHost().nativeShellJobReceipt(input),
      readMessage: ({ sessionID, messageID, directory }) => (typeof options.openCodeClient === 'function' ? options.openCodeClient() : options.openCodeClient)
        .sessions.message(sessionID, messageID, { directory, allowNotFound: true, withoutTurn: true, timeoutMs: 4000 }) }),
    classifyFailure: (error) => classifyManagedTaskFailure(`${error?.name ?? ''}: ${error?.data?.message ?? error?.message ?? ''}`),
    ...createPrimaryRecoveryManagedAdapter((request) => options.getManagedRuntime().handleRpc(request)),
    authorize: (record) => options.getMultiUserRuntime()?.canSessionTokenHashAccess(record.owner, record.sessionID) ?? false,
  });
  return { ...host,
    middleware: async (req, res, next) => {
      const result = await host.handleRequest(req.method, req.originalUrl, req.body, { owner: ownerHash(req) });
      if (result) { res.status(result.status).json(result.body); return; }
      return host.withPromptAdmissionContext(req.method, req.originalUrl, { owner: ownerHash(req) }, next);
    },
  };
}
