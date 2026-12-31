import { isNativeStatusRecord } from '../../../../../shared-runtime/lib/native-message-status.js';
import { currentObjectiveUser, isNativeCompactionRecord } from '@devryan/harness-runtime/lib/objective-identity.js';

/** Metadata locates a job; only the current ledger and real receipt prove it.
 * `readMessage` reads one message of the session by its ID, or null: the observation ends at the record's own prompt. */
export function createNativeShellContinuationVerifier({ runtime, getShellJobReceipt, readMessage }) {
  return async (record, observation, targetUserID) => {
    const session = observation?.session, messages = observation?.messages;
    if (observation?.complete !== true || session?.id !== record.sessionID || session.directory !== record.directory
      || session.parentID || session.time?.archived || session.revert || !Array.isArray(messages) || messages.length > 10_000) return null;
    const ids = new Set();
    for (const message of messages) {
      if (typeof message.info?.id !== 'string' || message.info.sessionID !== record.sessionID
        || ids.has(message.info.id) || !['user', 'assistant'].includes(message.info.role)) return null;
      ids.add(message.info.id);
    }
    const anchor = messages.findIndex(message => message.info.id === record.anchorID && message.info.role === 'user' && !isNativeStatusRecord(message));
    const users = messages.slice(anchor).filter(message => message.info.role === 'user' && !isNativeStatusRecord(message));
    // The record adopted everything up to the message it answers now, each with a proof of its own. Only what came after it is open.
    const answered = users.findIndex(message => message.info.id === currentObjectiveUser(record));
    if (anchor < 0 || answered < 0 || users.at(-1).info.id !== targetUserID) return null;
    const scope = { directory: record.directory, sessionID: record.sessionID };
    const before = await runtime.nativeAdmissionState(scope);
    if (before.held || before.reverting) return null;
    let shell = false;
    for (const user of users.slice(answered + 1)) {
      const metadata = user.info.metadata;
      if (isNativeCompactionRecord(user) || user.info.id === record.recoveryID || user.info.id === record.continuationID) continue;
      if (metadata?.source !== 'shell' || typeof metadata.jobID !== 'string' || metadata.shellID !== metadata.jobID) return null;
      const { lease, receipt } = await getShellJobReceipt({ ...scope, jobID: metadata.jobID });
      const job = lease?.nativeShellJob;
      if (lease?.directory !== record.directory || lease.scope?.sessionID !== record.sessionID
        || !['published', 'cancelled'].includes(lease.state) || receipt?.terminated !== true || receipt.confined !== true
        || job?.jobID !== metadata.jobID || job.notificationID !== user.info.id || job.deliveredID !== user.info.id) return null;
      // The command may belong to an earlier prompt than the record's: that prompt and the call under it have to be in this
      // history, so an undone one proves nothing. The step itself always runs as the record says, never as that prompt did.
      const promptIndex = messages.findIndex(message => message.info.id === lease.scope.userMessageID);
      const sourceIndex = messages.findIndex(message => message.info.id === lease.scope.messageID);
      // What the observation does not hold is older than all of it, at any distance, so it is read by its ID. The ledger took the
      // command only under its native parent, and history before the present end never changes: nothing else is walked for it.
      if (promptIndex >= 0 && sourceIndex <= promptIndex || sourceIndex >= messages.indexOf(user)) return null;
      const read = async id => {
        const message = await readMessage({ ...scope, messageID: id });
        return message?.info?.id === id && message.info.sessionID === record.sessionID ? message : undefined;
      };
      const prompt = promptIndex >= 0 ? messages[promptIndex] : await read(lease.scope.userMessageID);
      const source = sourceIndex >= 0 ? messages[sourceIndex] : await read(lease.scope.messageID);
      if (prompt?.info.role !== 'user' || isNativeStatusRecord(prompt) || source?.info.role !== 'assistant'
        || sourceIndex >= 0 && (source.info.parentID !== lease.scope.userMessageID || source.turnOwnership?.source !== 'native-sequence'
          || source.turnOwnership.userMessageID !== lease.scope.userMessageID)
        || !source.parts?.some(part => part.type === 'tool' && part.callID === lease.scope.callID && part.tool === 'bash'
          && ['completed', 'error'].includes(part.state?.status))) return null;
      shell = true;
    }
    // A hold/Revert racing the proof invalidates the whole observation.
    const after = await runtime.nativeAdmissionState(scope);
    return shell && !after.held && !after.reverting && after.revision === before.revision ? { kind: 'native-shell' } : null;
  };
}
