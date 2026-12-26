import { expect, test } from 'vitest';
import { createNativeInterviewOwner } from './native-interview-owner.js';
import { NATIVE_PROCESS_LIMITS } from './native-process-protocol.js';

const options = count => {
  const call = () => undefined;
  return { locations: Array.from({ length: count }, (_, index) => ({ directory: `/project-${index}` })),
    originals: { createInterviewService: call, createInterviewHandler: call, resolveExistingInterviewPath: call,
      InterviewDocumentOwnershipError: Error, InterviewPatchApplyError: Error, InterviewPatchRequiredError: Error },
    captureInterviewAuthorization: call, captureInterviewUIAuthorization: call, captureInterviewEventAuthorization: call,
    executeDocument: call, baseURL: call, openBrowser: call, runtime: { messages: call, continue: call, notify: call, rename: call } };
};

test('the interview owner takes as many projects as one launch', () => {
  let refusal;
  try { createNativeInterviewOwner(options(NATIVE_PROCESS_LIMITS.locations)); } catch (cause) { refusal = cause.code; }
  expect(refusal).not.toBe('native_interview_owner_required');
  expect(() => createNativeInterviewOwner(options(NATIVE_PROCESS_LIMITS.locations + 1))).toThrow('native_interview_owner_required');
});
