import { isNativeStatusRecord } from '../../shared-runtime/lib/native-message-status.js';
import { isUpstreamStallEnvelope, isUpstreamStallText } from '../../shared-runtime/lib/upstream-stall.js';
import { validateBuilderTodoGuard, validateObjectiveProgress, validateObjectiveRejections } from './objective-progress.js';
import { currentObjectiveUser, isNativeCompactionRecord } from './objective-identity.js';

// Deliberately narrower than the presentation/error-wording classifier.
export const PROVIDER_RECOVERY_POLICY_VERSION = 1;
export const PROVIDER_PROGRESS_TIMEOUT_MS = 300_000;
export const RECOVERY_READ_TOOLS = Object.freeze(['read', 'glob', 'grep']);
export const RECOVERY_CONTINUATION = 'Continue from the existing progress and completed tool results. This automatic recovery is read-only. Do not repeat completed actions. Finish the response, or explain what requires explicit user continuation.';
// OpenCode versions whose plugin hooks, request preparation, tool registry and
// lossy `UnknownError` timeout shape were verified for automatic primary
// recovery (docs/PROVIDER_RECOVERY.md). Extend only with transport and hook
// conformance evidence. The host target pin is independent of this allow-list.
export const PROVIDER_RECOVERY_SUPPORTED_OPENCODE_VERSIONS = Object.freeze(['1.18.25', '1.18.26', '1.18.27', '1.18.29', '1.18.30', '1.18.31', '1.18.32', '1.18.33']);
// Native Step/continuation ownership has separate conformance from legacy
// transport recovery. Keep exact canonical versions for retained rollback.
export const NATIVE_PRIMARY_SUPPORTED_OPENCODE_VERSIONS = Object.freeze(['2.0.20', '2.0.24', '2.0.26', '2.0.30', '2.0.32','2.1.0','2.1.2','2.1.3','2.1.4','2.2.0','2.2.1','2.2.2','2.2.5','2.2.6','2.6.1','2.6.6']);
export const isNativePrimaryRuntimeVersion = version => NATIVE_PRIMARY_SUPPORTED_OPENCODE_VERSIONS.includes(version);
// Native transport class: the host's single read-only continuation after a
// bound native primary Step finalizes with a typed transient transport failure.
// It reuses the reviewed native recovery dispatch of model fallback, and the
// typed `provider.transport`/`provider.timeout` errors OpenCode 2.1 reports.
export const NATIVE_TRANSPORT_RECOVERY_OPENCODE_VERSIONS = Object.freeze(['2.1.0','2.1.2','2.1.3','2.1.4','2.2.0','2.2.1','2.2.2','2.2.5','2.2.6','2.6.1','2.6.6']);
export const isNativeTransportRecoveryRuntimeVersion = version => NATIVE_TRANSPORT_RECOVERY_OPENCODE_VERSIONS.includes(version);
// The bundled companion runtime is a pinned upstream release plus DevRyan's
// execution patch, which does not touch provider transport; it reports
// `<upstream>-devryan.<n>` and is compatible exactly as its upstream base.
const COMPANION_RUNTIME_VERSION = /^(\d+\.\d+\.\d+)-devryan\.\d+$/;
export const providerRecoveryBaseVersion = (version) => (
  typeof version === 'string' ? version.match(COMPANION_RUNTIME_VERSION)?.[1] ?? version : null
);
export const isProviderRecoverySupportedRuntimeVersion = (version) => (
  PROVIDER_RECOVERY_SUPPORTED_OPENCODE_VERSIONS.includes(providerRecoveryBaseVersion(version))
);

// Claude transport/tool conformance must be established by the composing host.
// A requested enforce mode alone never authorizes an unverified integration.
export const isPrimaryRecoveryProvider = (providerID) => ['openai', 'anthropic'].includes(providerID);
export const primaryRecoveryMode = (providerID, options) => providerID === 'anthropic'
  ? options.anthropicMode ?? options.mode ?? 'enforce'
  : options.mode ?? 'observe';
// The native transport class continues only after a finalized failure; it never
// aborts or watches a live stream, so it runs unless the host mode for that
// provider is explicitly `off` or `observe` (the documented rollback switch).
export const nativeTransportRecoveryMode = (providerID, options) => (providerID === 'anthropic'
  ? options.anthropicMode ?? options.mode : options.mode) ?? 'enforce';

export const recoveryError = (code, statusCode = 409) => Object.assign(
  new Error(code.replaceAll('_', ' ')), { code, statusCode },
);

export function classifyPrimaryTransportError(error, runtimeVersion) {
  if (!error || typeof error !== 'object') return null;
  const name = String(error.name ?? '');
  const code = String(error.code ?? error.data?.code ?? '');
  const message = String(error.data?.message ?? error.message ?? '');
  const status = error.statusCode ?? error.status ?? error.data?.statusCode;
  if (Number.isInteger(status) && status >= 400 && status < 500) return null;
  if (/auth|certificate|cert_|quota|policy|model.?not.?found|abort|cancel|usage.?limit/i.test(`${name} ${code} ${message}`)) return null;
  // Unrecognized envelopes cannot authorize recovery.
  if (name === 'UnknownError' && isProviderRecoverySupportedRuntimeVersion(runtimeVersion) && isUpstreamStallEnvelope(message)) {
    return { kind: 'chunk_timeout', source: 'upstream_timeout_envelope' };
  }
  // Native 2.x reformats the same Meridian SSE error event as `<type>: <message>`.
  if (name === 'APIError' && isNativePrimaryRuntimeVersion(runtimeVersion) && isUpstreamStallText(message)) {
    return { kind: 'chunk_timeout', source: 'upstream_timeout_text' };
  }
  // OpenCode 2.1 types its provider failures. Only the transport and timeout
  // types, without a provider error code (usage, auth and model codes), qualify.
  if (name === 'APIError' && isNativePrimaryRuntimeVersion(runtimeVersion) && error.data?.providerCode === undefined) {
    if (error.data?.v2Type === 'provider.transport') return { kind: 'connection_reset', source: 'native_error_type' };
    if (error.data?.v2Type === 'provider.timeout') return { kind: 'request_timeout', source: 'native_error_type' };
  }
  const codes = {
    ETIMEDOUT: 'request_timeout', ECONNRESET: 'connection_reset', EPIPE: 'connection_reset',
    UND_ERR_HEADERS_TIMEOUT: 'header_timeout', UND_ERR_SOCKET: 'connection_reset',
  };
  if (codes[code]) return { kind: codes[code], source: 'transport_code' };
  if (name === 'TimeoutError') return { kind: 'request_timeout', source: 'error_type' };
  if (name === 'ProviderHeaderTimeoutError') return { kind: 'header_timeout', source: 'error_type' };
  if (name === 'ProviderResponseStreamError' && message === 'SSE read timed out') {
    return { kind: 'chunk_timeout', source: 'error_type' };
  }
  if (isProviderRecoverySupportedRuntimeVersion(runtimeVersion) && name === 'UnknownError' && message === 'The operation timed out.') {
    return { kind: 'request_timeout', source: `opencode_${providerRecoveryBaseVersion(runtimeVersion)}_compatibility` };
  }
  return null;
}

const nativeStreamHash=value=>typeof value==='string'&&/^[a-f0-9]{64}$/.test(value);
const nativeStreamReservationValid=p=>p&&['instanceID','configurationDigest','permitSha256','cancellationGeneration','anchorID','objectiveID','sourceUserMessageID',
      'previousStepID','attempt','requestID','outputEventID','fingerprint','toolPolicySha256','reservedAt'].every(key=>Object.hasOwn(p,key))
      &&Object.keys(p).every(key=>['instanceID','configurationDigest','permitSha256','cancellationGeneration','anchorID','objectiveID','sourceUserMessageID',
        'previousStepID','attempt','requestID','outputEventID','fingerprint','toolPolicySha256','eventID','eventSeq','userMessageID','syntheticFingerprint',
        'preparedRequestID','successorAttempt','assistantMessageID','ordinal','reservedAt','preparedAt'].includes(key))
      &&['configurationDigest','permitSha256','fingerprint','toolPolicySha256'].every(key=>nativeStreamHash(p[key]))
      &&['anchorID','objectiveID','sourceUserMessageID','previousStepID'].every(key=>/^msg_[A-Za-z0-9]+$/.test(p[key]??''))
      &&/^evt_[A-Za-z0-9]+$/.test(p.outputEventID??'')&&typeof p.instanceID==='string'&&p.instanceID.length>0&&p.instanceID.length<=256
      &&typeof p.requestID==='string'&&p.requestID.length>0&&p.requestID.length<=256
      &&Number.isSafeInteger(p.cancellationGeneration)&&p.cancellationGeneration>=0
      &&Number.isFinite(p.reservedAt)&&p.reservedAt>=0&&(p.preparedAt===undefined||Number.isFinite(p.preparedAt)&&p.preparedAt>=p.reservedAt)
      &&p.attempt&&Object.keys(p.attempt).length===2&&['traceID','spanID'].every(key=>/^[a-f0-9]{1,128}$/.test(p.attempt[key]??''))
      &&(p.eventID===undefined?p.eventSeq===undefined&&p.userMessageID===undefined&&p.syntheticFingerprint===undefined
        :/^evt_[A-Za-z0-9]+$/.test(p.eventID)&&Number.isSafeInteger(p.eventSeq)&&p.eventSeq>=1&&/^msg_[A-Za-z0-9]+$/.test(p.userMessageID??'')&&nativeStreamHash(p.syntheticFingerprint))
      &&(p.successorAttempt===undefined||Object.keys(p.successorAttempt).length===2&&['traceID','spanID'].every(key=>/^[a-f0-9]{1,128}$/.test(p.successorAttempt[key]??'')));
const validNativeStreamReceipts=receipts=>Array.isArray(receipts)&&receipts.length<=2&&new Set(receipts.map(item=>item?.eventID)).size===receipts.length
  &&receipts.every(item=>nativeStreamReservationValid(item)&&Number.isFinite(item.preparedAt)&&item.eventID&&item.successorAttempt&&typeof item.preparedRequestID==='string'
    &&item.preparedRequestID.length>0&&item.preparedRequestID.length<=256&&/^msg_[A-Za-z0-9]+$/.test(item.assistantMessageID??'')&&[1,2].includes(item.ordinal));
export function validateNativeStreamReceiptRecord(value){
  if(!value||Object.keys(value).length!==5||!['sessionID','directory','objectiveID','consumed','receipts'].every(key=>Object.hasOwn(value,key))
    ||!/^ses_[A-Za-z0-9]+$/.test(value.sessionID??'')||typeof value.directory!=='string'||!value.directory||value.directory.includes('\0')
    ||!/^msg_[A-Za-z0-9]+$/.test(value.objectiveID??'')||!Number.isSafeInteger(value.consumed)||value.consumed<0||value.consumed>2
    ||!validNativeStreamReceipts(value.receipts)||value.receipts.length>value.consumed
    ||value.receipts.some(receipt=>receipt.objectiveID!==value.objectiveID))throw recoveryError('invalid_native_stream_continuation');
  return value;
}

export function validatePrimaryRecoveryRecord(value) {
  const hash=value=>typeof value==='string'&&/^[a-f0-9]{64}$/.test(value);
  const stream=value?.nativeStream;
  if(stream!==undefined){
    if(value.executionGeneration!==2||!stream||Object.keys(stream).some(key=>!['consumed','pending','committed'].includes(key))
      ||!Number.isSafeInteger(stream.consumed)||stream.consumed<0||stream.consumed>2||stream.consumed+Number(Boolean(stream.pending))>2
      ||stream.pending&&(!nativeStreamReservationValid(stream.pending)||stream.committed||stream.pending.preparedAt!==undefined||stream.pending.preparedRequestID!==undefined||stream.pending.successorAttempt!==undefined||stream.pending.assistantMessageID!==undefined||stream.pending.ordinal!==undefined)
      ||stream.committed&&(!nativeStreamReservationValid(stream.committed)||!Number.isFinite(stream.committed.preparedAt)||!stream.committed.eventID||typeof stream.committed.preparedRequestID!=='string'
        ||!stream.committed.preparedRequestID||stream.consumed<1||stream.committed.assistantMessageID!==undefined||stream.committed.ordinal!==undefined))throw recoveryError('invalid_native_stream_continuation');
  }
  if(value?.nativeStreamReceipts!==undefined&&!validNativeStreamReceipts(value.nativeStreamReceipts))throw recoveryError('invalid_native_stream_continuation');
  const input=value?.recoveredInput;
  if(input!==undefined&&(!input||Object.keys(input).some(key=>!['inputID','payloadHash','enqueuedSeq','delivery','phase'].includes(key))
    || !/^msg_[A-Za-z0-9]+$/.test(input.inputID??'')||!hash(input.payloadHash)||!Number.isSafeInteger(input.enqueuedSeq)
    ||input.enqueuedSeq<0||!['queue','steer'].includes(input.delivery)||input.phase!=='adopted'))throw recoveryError('invalid_recovered_input');
  const dispositions=value?.recoveredInputDispositions;
  if(dispositions!==undefined&&(!Array.isArray(dispositions)||dispositions.length>128
    ||new Set(dispositions.map(item=>item?.inputID)).size!==dispositions.length
    ||dispositions.some(item=>!item||Object.keys(item).some(key=>!['inputID','payloadHash','enqueuedSeq','type','delivery','phase','eventID','eventSeq'].includes(key))
      ||!/^msg_[A-Za-z0-9]+$/.test(item.inputID??'')||!hash(item.payloadHash)||!Number.isSafeInteger(item.enqueuedSeq)||item.enqueuedSeq<0
      ||!['user','synthetic','compaction','move'].includes(item.type)||!['queue','steer'].includes(item.delivery)
      ||!['requested','cancelled'].includes(item.phase)||item.phase==='requested'&&(item.eventID!==undefined||item.eventSeq!==undefined)||item.phase==='cancelled'&&(!/^evt_[A-Za-z0-9]+$/.test(item.eventID??'')
        ||!Number.isSafeInteger(item.eventSeq)||item.eventSeq<=item.enqueuedSeq))))throw recoveryError('invalid_recovered_input_disposition');
  const fallback = value?.nativeFallback;
  const validExecution = execution => execution && ['providerID','modelID','agent','variant'].every(key => typeof execution[key] === 'string' && execution[key].length > 0 && execution[key].length <= 256) && execution.agent === value.agent;
  const validWitness = witness => witness && Object.keys(witness).every(key => ['attempt','permitSha256'].includes(key))
    && witness.attempt && Object.keys(witness.attempt).length === 2
    && ['traceID','spanID'].every(key => typeof witness.attempt[key] === 'string' && /^[a-f0-9]{1,128}$/.test(witness.attempt[key]))
    && typeof witness.permitSha256 === 'string' && /^[a-f0-9]{64}$/.test(witness.permitSha256);
  const pendingChoice = fallback?.pending;
  if (value?.nativeStepWitness !== undefined && (value.executionGeneration !== 2 || !validWitness(value.nativeStepWitness))) throw recoveryError('invalid_native_fallback');
  if (pendingChoice !== undefined && (!pendingChoice || fallback.stepID !== null
    || Object.keys(pendingChoice).some(key => !['instanceID','cancellationGeneration','previousStepID','attempt','permitSha256','currentExecution'].includes(key))
    || !validWitness({attempt:pendingChoice.attempt,permitSha256:pendingChoice.permitSha256})
    || typeof pendingChoice.instanceID !== 'string' || !pendingChoice.instanceID || pendingChoice.instanceID.length > 256
    || !Number.isSafeInteger(pendingChoice.cancellationGeneration) || pendingChoice.cancellationGeneration < 0
    || pendingChoice.previousStepID !== null && !/^msg_[a-zA-Z0-9]+$/.test(pendingChoice.previousStepID ?? '')
    || !validExecution(pendingChoice.currentExecution)
    || ['providerID','modelID','agent','variant'].some(key => pendingChoice.currentExecution[key] !== value[key]) || value.recoveryID || value.recoveryExecution)) throw recoveryError('invalid_native_fallback');
  if (fallback !== undefined && (value.executionGeneration !== 2 || !fallback || !(pendingChoice ? fallback.stepID === null : /^msg_[a-zA-Z0-9]+$/.test(fallback.stepID ?? ''))
    || !/^msg_[a-zA-Z0-9]+$/.test(fallback.userMessageID ?? '') || !Array.isArray(fallback.tried) || fallback.tried.length > 128
    || fallback.tried.some(item => typeof item !== 'string' || item.length > 512) || ![0,1,2].includes(fallback.exhaustion)
    || (fallback.execution !== undefined && !validExecution(fallback.execution)))) throw recoveryError('invalid_native_fallback');
  // A native transport continuation repeats the record's own selection; a
  // native fallback recovery uses the fallback's.
  if (value?.recoveryKind !== undefined && (value.recoveryKind !== 'native_transport' || value.executionGeneration !== 2
    || fallback !== undefined || !value.recoveryID || value.recoveryExecution === undefined)) throw recoveryError('invalid_native_transport_recovery');
  const recoveryExecution = value?.recoveryKind === 'native_transport'
    ? { providerID: value.providerID, modelID: value.modelID, agent: value.agent, variant: value.variant } : fallback?.execution;
  if (value?.recoveryExecution !== undefined && (value.executionGeneration !== 2 || !value.recoveryID || !validExecution(value.recoveryExecution)
    || JSON.stringify(value.recoveryExecution) !== JSON.stringify(recoveryExecution)
    || value.recoveryPrompt?.messageID !== value.recoveryID || value.recoveryPrompt?.model?.providerID !== value.recoveryExecution.providerID
    || value.recoveryPrompt?.model?.modelID !== value.recoveryExecution.modelID || value.recoveryPrompt?.agent !== value.agent
    || value.recoveryPrompt?.variant !== value.recoveryExecution.variant || !Array.isArray(value.recoveryPrompt?.parts)
    || !value.recoveryPrompt?.tools || Object.values(value.recoveryPrompt.tools).some(item=>typeof item!=='boolean')
    || Buffer.byteLength(JSON.stringify(value.recoveryPrompt))>64*1024)) throw recoveryError('invalid_native_fallback');
  const pending = value?.nativeContinuation;
  if (pending !== undefined && (!pending || value.executionGeneration !== 2
    || pending.messageID !== value.continuationID || !/^msg_[a-zA-Z0-9]+$/.test(pending.messageID ?? '')
    || !/^msg_[a-zA-Z0-9]+$/.test(pending.sourceUserMessageID ?? '')
    || !/^msg_[a-zA-Z0-9]+$/.test(pending.sourceAssistantMessageID ?? '')
    || !Number.isSafeInteger(pending.cancellationGeneration) || pending.cancellationGeneration < 0
    || !['builder_todo','orchestrator_todo','collect','verification'].includes(pending.kind)
    || pending.prompt?.messageID !== pending.messageID || pending.prompt.agent !== value.agent
    || pending.prompt.model?.providerID !== value.providerID || pending.prompt.model?.modelID !== value.modelID
    || pending.prompt.variant !== value.variant || pending.prompt.objectiveID !== (value.objectiveID ?? value.anchorID)
    || JSON.stringify(pending.prompt.tools) !== JSON.stringify(value.tools)
    || !Array.isArray(pending.prompt.parts) || !pending.prompt.parts.length
    || pending.prompt.parts.some(part => part?.type !== 'text' || part.synthetic !== true || typeof part.text !== 'string')
    || Buffer.byteLength(JSON.stringify(pending.prompt)) > 64 * 1024)) throw recoveryError('invalid_native_primary_continuation');
  if (value?.executionGeneration !== undefined && (value.executionGeneration !== 2
    || typeof value.variant !== 'string' || value.variant.length === 0)) throw recoveryError('invalid_recovery_execution_selection');
  const owned = value?.ownedNativeContinuation;
  if (owned !== undefined && (!owned || !['native-shell', 'native-compaction','native-stream'].includes(owned.kind)
    || !/^msg_[a-zA-Z0-9]+$/.test(owned.sourceUserMessageID ?? '') || !/^msg_[a-zA-Z0-9]+$/.test(owned.userMessageID ?? '')
    || !/^msg_[a-zA-Z0-9]+$/.test(owned.assistantMessageID ?? ''))) throw recoveryError('invalid_native_continuation');
  const validWake = wake => wake && /^dvr_task_[a-zA-Z0-9]+$/.test(wake.taskId)
    && /^dvr_result_[a-zA-Z0-9_]+$/.test(wake.envelopeId) && /^msg_[a-zA-Z0-9]+$/.test(wake.messageID)
    && Number.isFinite(wake.reservedAt) && Number.isSafeInteger(wake.generation) && wake.generation >= 0;
  if (value?.collectionWake !== undefined && !validWake(value.collectionWake)) throw recoveryError('invalid_collection_wake');
  if (value?.collectionWakes !== undefined && (!Array.isArray(value.collectionWakes) || value.collectionWakes.length > 256
    || value.collectionWakes.some(wake => !validWake(wake))
    || new Set(value.collectionWakes.map(wake => `${wake.generation}:${wake.taskId}`)).size !== value.collectionWakes.length)) throw recoveryError('invalid_collection_wake');
  const issue = value?.collectionIssue;
  if (issue !== undefined && issue !== null && (!/^dvr_task_[a-zA-Z0-9]+$/.test(issue.taskId)
    || !['managed_continuation_fenced', 'managed_continuation_blocked', 'managed_objective_mismatch',
      'managed_collection_unverified', 'managed_collection_delivery_unconfirmed'].includes(issue.code))) throw recoveryError('invalid_collection_issue');
  validateObjectiveRejections(value?.rejections);
  validateObjectiveProgress(value?.progress);
  validateBuilderTodoGuard(value?.builderTodoGuard);
  if (value?.failureKind !== undefined && value.failureKind !== null && !['provider_transport', 'provider_usage_limit', 'provider_authentication', 'provider_prompt_rejected', 'model_unavailable', 'deadline_exceeded'].includes(value.failureKind)) throw recoveryError('invalid_recovery_failure_kind');
  if (!value || value.version !== 1 || typeof value !== 'object') throw recoveryError('invalid_recovery_record');
  for (const key of ['sessionID', 'anchorID', 'directory', 'providerID', 'modelID', 'agent', 'state']) {
    if (typeof value[key] !== 'string' || !value[key] || (key !== 'directory' && value[key].length > 256)) throw recoveryError('invalid_recovery_record');
  }
  if (!Number.isSafeInteger(value.revision) || value.revision < 1
    || (value.todoContinuationCount !== undefined && (!Number.isSafeInteger(value.todoContinuationCount)
      || value.todoContinuationCount < 0 || value.todoContinuationCount > 12))
    || (value.runnerContinuations !== undefined && (!Number.isSafeInteger(value.runnerContinuations) || value.runnerContinuations < 0))
    || (value.continuationID !== undefined && !/^msg_[a-zA-Z0-9]+$/.test(value.continuationID))
    || (value.activeUserID !== undefined && !/^msg_[a-zA-Z0-9]+$/.test(value.activeUserID))
    || (value.recoverySourceUserID !== undefined && !/^msg_[a-zA-Z0-9]+$/.test(value.recoverySourceUserID))
    || (value.objectiveID !== undefined && !/^msg_[a-zA-Z0-9]+$/.test(value.objectiveID))
    || ![0, 1].includes(value.attemptCount) || !Number.isFinite(value.updatedAt)
    || !Number.isFinite(value.createdAt) || !Array.isArray(value.guardedIDs)
    || value.guardedIDs.some((id) => typeof id !== 'string')
    || !['observing', 'stopping', 'reconciling', 'recovery_reserved', 'recovering', 'completed', 'needs_attention', 'cancelled', 'superseded'].includes(value.state)
    || !value.tools || typeof value.tools !== 'object'
    || Object.values(value.tools).some((enabled) => typeof enabled !== 'boolean')
    || (value.allowedReadTools !== undefined && (!Array.isArray(value.allowedReadTools)
      || value.allowedReadTools.some((tool) => !RECOVERY_READ_TOOLS.includes(tool))))
    || (value.attemptCount === 1 && typeof value.recoveryID !== 'string')
    || (['recovery_reserved', 'recovering'].includes(value.state) && value.attemptCount !== 1)
    || (value.recoveryID && (value.attemptCount !== 1 || !value.guardedIDs.includes(value.recoveryID)))) throw recoveryError('invalid_recovery_record');
  return value;
}

// The UI's plan-mode preface (`buildPlanModeSyntheticInstruction`) and the
// projected `devryanPlanMode` metadata both mark a plan turn.
const PLAN_MODE_PREFACE = 'User has requested to enter plan mode';
const PLAN_MODE_PREFACE_MAX_BYTES = 8 * 1024;
/** Plan marking of the first plan-mode user among `userIDs` in the canonical transcript. */
export function recoveryPlanMode(observation, userIDs) {
  for (const id of userIDs) {
    const message = observation?.messages?.find(item => item.info?.id === id && item.info.role === 'user');
    if (!message) continue;
    const preface = (message.parts ?? []).find(part => part?.type === 'text' && part.synthetic === true
      && typeof part.text === 'string' && part.text.trimStart().startsWith(PLAN_MODE_PREFACE));
    if (!preface && message.info.metadata?.devryanPlanMode !== true) continue;
    const text = preface && Buffer.byteLength(preface.text) <= PLAN_MODE_PREFACE_MAX_BYTES ? preface.text : null;
    return { planMode: true, preface: text === null ? null : text.endsWith('\n') ? text : `${text}\n` };
  }
  return { planMode: false, preface: null };
}
/** Body fields of the native transport continuation: synthetic parts, plus plan marking for a plan turn. */
export const nativeTransportContinuation = (plan) => ({
  parts: [...(plan.preface ? [{ type: 'text', text: plan.preface, synthetic: true }] : []),
    { type: 'text', text: RECOVERY_CONTINUATION, synthetic: true }],
  ...(plan.planMode ? { planMode: true } : {}),
});

// All records from the anchor to the current tail are required, not a UI page.
export function inspectRecoveryTurn(record, observation, { allowSettledToolFailures = false } = {}) {
  if (!observation || observation.session?.id !== record.sessionID || observation.session.parentID
    || observation.session.directory !== record.directory || observation.session.time?.archived
    || !Array.isArray(observation.messages) || observation.complete !== true
    || !['idle', 'busy', 'retry'].includes(observation.status)) throw recoveryError('invalid_recovery_observation');
  const messages = observation.messages;
  const anchorIndex = messages.findIndex((m) => m.info?.id === record.anchorID && m.info.role === 'user');
  if (anchorIndex < 0) throw recoveryError('recovery_anchor_unavailable');
  const tail = messages.slice(anchorIndex);
  const expectedUser = currentObjectiveUser(record);
  const users = tail.filter((m) => m.info.role === 'user' && !isNativeStatusRecord(m) && (!isNativeCompactionRecord(m) || m.info.id === expectedUser));
  const currentUser = users.at(-1)?.info.id;
  const originalUser = record.recoverySourceUserID ?? record.activeUserID ?? record.continuationID ?? record.anchorID;
  const recoveryAccepted = Boolean(record.recoveryID && currentUser === expectedUser);
  const superseded = currentUser !== expectedUser && !(record.recoveryID && currentUser === originalUser);
  const assistants = tail.filter((m) => m.info.role === 'assistant' && m.info.parentID === expectedUser);
  const last = assistants.at(-1);
  const failed = record.failedID ? tail.find((m) => m.info.id === record.failedID
    && m.info.role === 'assistant' && m.info.parentID === originalUser) : last;
  // Terminal errors on tools may hide an applied side effect: automatic recovery
  // must not decide its outcome from an error label.
  const unresolved = tail.some(message => (message.parts ?? []).some(p => p.type === 'tool'
    && p.state?.status !== 'completed'
    && !(allowSettledToolFailures && p.state?.status === 'error'
      && observation.executionOutcomes?.some(receipt => receipt.sessionID === record.sessionID
        && receipt.messageID === message.info.id && receipt.callID === p.callID
        && ['never_started', 'finished'].includes(receipt.outcome)))));
  const hasWork = tail.some((m) => m.info.role === 'assistant' && (m.parts ?? []).some((p) => (
    p.type === 'tool' || p.type === 'patch'
    || (['text', 'reasoning'].includes(p.type) && Boolean(p.text?.trim()))
  )));
  const settled = observation.status === 'idle' && !observation.blocked && !unresolved
    && Boolean(last?.info.time?.completed) && last.info.parentID === expectedUser
    && (!record.failedID || Boolean(failed?.info.time?.completed));
  const originalParts = tail[0].parts.filter((p) => !p.synthetic && ['text', 'file'].includes(p.type))
    .map((p) => p.type === 'text' ? { type: 'text', text: p.text } : {
      type: 'file', mime: p.mime, filename: p.filename, url: p.url,
    });
  const safeAttachments = originalParts.every((p) => p.type !== 'file' || /^(file:\/\/\/|data:)/.test(p.url ?? ''));
  return { superseded, recoveryAccepted, currentUser, last, failed, settled, unresolved, hasWork,
    recoveryParts: hasWork ? [{ type: 'text', text: RECOVERY_CONTINUATION }] : safeAttachments ? originalParts : [] };
}
