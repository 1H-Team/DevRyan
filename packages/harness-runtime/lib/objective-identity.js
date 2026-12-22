import { isNativeStatusRecord } from '../../shared-runtime/lib/native-message-status.js';
// Native history stays authoritative. Only these typed maintenance records
// preserve an existing objective; ordinary synthetic user requests do not.
export const isNativeCompactionRecord = (record) => record?.info?.role === 'user'
  && Array.isArray(record.parts) && record.parts.some((part) => part?.type === 'compaction'
    || (part?.type === 'text' && part.synthetic === true && part.metadata?.compaction_continue === true));

export const currentObjectiveUser = (record) => record.activeUserID ?? record.recoveryID ?? record.continuationID ?? record.anchorID;

export const isManagedMaintenancePrompt = (body) => {
  if (!Array.isArray(body?.parts)) return false;
  if (body.parts.some((part) => part?.type === 'text' && part.synthetic === true
    && (part.text?.startsWith('[devryan-plan-action:v1] ') || part.text?.startsWith('[openchamber-plan-action:v1] ')))) return false;
  return isNativeCompactionRecord({ info: { role: 'user' }, parts: body.parts })
    || body.parts.some((part) => part?.type === 'text' && part.synthetic === true && typeof part.text === 'string'
      && (/^\[devryan-provider-recovery:v1:[^\]\r\n]+\]/.test(part.text)
        || part.text.startsWith('[devryan-open-todo-continuation:v1]\n')
        || part.text.startsWith('[devryan-managed-result-ready:v1]\n')));
};

export const observesNativeContinuation = (record, observation, userMessageID, owned = isNativeCompactionRecord) => {
  if (!observation?.complete || observation.session?.id !== record.sessionID
    || observation.session.directory !== record.directory || observation.session.parentID
    || observation.session.time?.archived || !Array.isArray(observation.messages)) return false;
  const users = observation.messages.filter((message) => message.info?.role === 'user' && !isNativeStatusRecord(message));
  const previous = users.findIndex((message) => message.info.id === currentObjectiveUser(record));
  if (previous < 0 || !users.some((message) => message.info.id === record.anchorID)
    || users.at(-1)?.info.id !== userMessageID || previous === users.length - 1) return false;
  return users.slice(previous + 1).every(owned);
};

/** Core continues its own reply twice in a row for either reason, then fails the turn itself. */
const MAX_RUNNER_CONTINUATIONS = 2;
/** Replies that end for the two reasons in turn never fill core's count, so both together have a limit of their own.
 * A reply that ends in any other way (tool calls, a finished text) starts this count again. */
export const MAX_RUNNER_CONTINUATION_ROW = 4;
const settledReply = (message, finish) => message.info.finish === finish && !message.info.error && Boolean(message.info.time?.completed);
/** The reply each kind of continuation follows. */
const CONTINUED_REPLY = {
  'empty-response': (message) => settledReply(message, 'stop')
    && !(message.parts ?? []).some((part) => part.type === 'tool' || (part.type === 'text' && Boolean(part.text?.trim()))),
  'output-limit': (message) => settledReply(message, 'length'),
};
export const isRunnerContinuationKind = (kind) => Object.hasOwn(CONTINUED_REPLY, kind);

/**
 * Core's own continuation of a reply that ended without visible output or at the output limit belongs
 * to the same turn. `continuation` names the message the native host saw the runner publish; text and
 * history alone never prove one.
 */
export const observesRunnerContinuation = (record, observation, userMessageID, continuation) => {
  if (!isRunnerContinuationKind(continuation?.kind) || (record.runnerContinuations ?? 0) >= MAX_RUNNER_CONTINUATION_ROW) return false;
  const isContinuation = (message) => message.info.id === continuation.userMessageID && Boolean(message.parts?.length)
    && message.parts.every((part) => part.type === 'text' && part.synthetic === true);
  if (!observesNativeContinuation(record, observation, userMessageID,
    (message) => isContinuation(message) || isNativeCompactionRecord(message))) return false;
  const continued = observation.messages.findIndex((message) => message.info?.role === 'user' && isContinuation(message));
  if (continued < 0) return false;
  // The turn's earlier continuations carry the same text; any other message starts core's count again.
  const textOf = (message) => (message.parts ?? []).map((part) => part.text ?? '').join('');
  const repeated = textOf(observation.messages[continued]);
  let count = 0, previous;
  for (const message of observation.messages.slice(0, continued).reverse()) {
    if (message.info?.role === 'user' && textOf(message) !== repeated && !isNativeCompactionRecord(message)) break;
    if (message.info?.role !== 'assistant' || message.info.summary === true) continue;
    if (!CONTINUED_REPLY[continuation.kind](message)) break;
    previous ??= message.info.id;
    count += 1;
  }
  return count >= 1 && count <= MAX_RUNNER_CONTINUATIONS && previous === record.stepID;
};
