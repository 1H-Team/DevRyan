import { createNativeSessionMutationHost, locateNativeLedger } from './session-mutation-native.js';
import { createSessionMutationRuntime } from './session-mutations.js';

// The session mutation runtime behind its host: the same methods, results and
// errors as createSessionMutationRuntime, with ledger work out of the host's
// process. Wherever the ledger does not run inline (below), the host starts
// the native ledger process `devryan-ledger` (session-mutation-native.js), a
// supervised child with no JavaScript fallback: a binary that is missing or
// fails its checks, a failed start and a crash loop are fatal errors the host
// journals once and every later call reports. In the 2026-10-24 live QA, two
// parallel editing subagents drove the Electron main thread to 231% CPU while
// it also served UI IPC and SSE; the ledger's work and memory now live in its
// own process.
//
// Each call carries the caller's execution context (deadline, cancellation,
// journal reports, progress meter, summary steps); the ledger process runs it
// in an equivalent context and forwards progress and steps back, so
// admission, idle and stall timers see remote work exactly like local work.
// Functions in an input (a native permit guard, a removal's `beforeCommit`)
// and the observers run here; result streams (receipt bytes) are pulled on
// demand. `onWorkerStall` observes stalls of 1 s or more of the ledger's own
// event loop (`stallClock: { tickMs, stallMs }` tunes that clock for tests);
// inline, the host's stall clock already covers the ledger.
//
// If the ledger process exits, pending calls fail with
// `mutation_runtime_unavailable` and the next call starts a new process;
// durable recovery runs under the next lock, as after a host crash. The
// process takes `owner.lock` under its own pid, so a dead process's lock is
// reclaimed by the next owner at its next retry. A Git child the dead process
// started can outlive it and still run under the next owner; the state ref
// moves only by compare-and-swap, so a late child makes one call fail and
// cannot corrupt the ledger, the same exposure as after a host crash.
//
// Inline (the JavaScript ledger on the host's own loop, until plan package
// X2w moves these paths): DEVRYAN_LEDGER_WORKER=0, Windows, a Windows owner
// or launcher, or an injected Git runner (tests). Under Bun (development
// servers and `bun test`) the runtime stays inline unless
// DEVRYAN_LEDGER_WORKER=1.
export const SESSION_MUTATION_METHODS = Object.freeze(['projectDirectories', 'projectDirectory', 'assertAdmission', 'registerNativeSession',
  'nativeAdmissionState', 'holdNativeAdmission', 'releaseNativeAdmission', 'recoverNativeTransientHolds', 'beginNativeRemoval',
  'recoverNativeRemovalOwnership', 'abandonQuietNativeRemoval', 'nativeRetentionHolds', 'commitNativeRemoval', 'prepareNativeRemovalMembers',
  'nativeRemoval', 'nativeRemovals', 'stageNativeRemovalMember', 'acknowledgeNativeRemoval', 'completeNativeRemoval', 'deferNativeContinuation',
  'nativeContinuations', 'nativeShellContinuations', 'nativeExecutionContinuations', 'nativeTransactionHolds', 'acknowledgeNativeContinuation',
  'bindNativeShellJob', 'nativeShellJob', 'bindNativeShellNotification', 'acknowledgeNativeShellCompletion', 'registerPrompt', 'reservePromptBoundary', 'pendingPromptBoundary', 'registerChild', 'prewarmView',
  'reserve', 'prepare', 'warm', 'begin', 'admitDirect', 'finishDirect', 'claimLease', 'finish', 'cleanupLease', 'executionReceipt', 'aliasCalls',
  'prepareRevert', 'prepareRedo', 'previewFileRestore', 'prepareFileRestore', 'settleRevert', 'leaseForCall', 'transaction', 'updateTransaction', 'pendingTransactions',
  'capturedSessionState', 'restoreForeign', 'cancelLease', 'cancelUnstartedCall', 'activeLeases', 'pendingCleanup', 'executionOutcomes',
  'viewFreshness', 'maintainLedger', 'drain']);

/** False when the ledger runs inline; true when the host starts the native ledger process. */
export const sessionMutationWorkerEnabled = (options = {}) => {
  const setting = process.env.DEVRYAN_LEDGER_WORKER;
  if (setting === '0' || process.platform === 'win32' || options.windowsOwner || options.windowsLauncher || options.gitRunner) return false;
  return setting === '1' || !process.versions.bun;
};

export function createSessionMutationHost(options = {}) {
  if (!sessionMutationWorkerEnabled(options)) return createSessionMutationRuntime(options);
  return createNativeSessionMutationHost(options, { methods: SESSION_MUTATION_METHODS, location: locateNativeLedger() });
}
