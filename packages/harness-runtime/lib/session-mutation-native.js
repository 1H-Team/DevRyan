// The session mutation runtime in the native ledger process `devryan-ledger`
// (research file 28, section 1.2): the mutation service's table, the only
// ledger behind the host of session-mutation-host.js wherever the ledger
// does not run inline: the same 64 methods, messages, results, errors,
// callbacks, streams, journal records, progress and summary steps as the
// JavaScript runtime.
//
// The process, its checks, the handshake, the fatal rules and the routing
// of every message belong to the process owner (native-ledger-owner.js),
// which this host shares with the session change service when both are
// given the same owner (`ledgerOwner`, from processNativeLedgerOwner); a host
// built without one gets a private owner, as before protocol 2. The
// mutation service supplies the process's `init.workerData` (its storage
// directory, tuning and which observers it has), its observers (`onChange`,
// `onMaterialize`, `onDiagnostic`, `onLockTiming`, `onWorkerStall`), the
// owner's journal (`onDiagnostic`, `ledger_native` records) and its error:
// every call the process cannot serve rejects with
// `mutation_runtime_unavailable` (503), its cause `worker_exit` after an
// exit or `devryan-ledger failed: <code>` after a fatal failure of the
// owner. `close()` releases this host's share; the process ends with the
// last share.
import { SESSION_CHANGE_METHODS } from './session-change-native.js';
import { createNativeLedgerOwner, locateNativeLedger, nativeLedgerFatalCause, sharedNativeLedgerOwner } from './native-ledger-owner.js';

export {
  NATIVE_LEDGER_CRASH_LIMIT, NATIVE_LEDGER_CRASH_WINDOW_MS, NATIVE_LEDGER_PATH_VARIABLE, NATIVE_LEDGER_PROTOCOL, NATIVE_LEDGER_READY_TIMEOUT_MS,
  locateNativeLedger, nativeLedgerEligibility, provideNativeLedgerStorage, resetNativeLedgerStorage, startNativeLedgerProcess,
} from './native-ledger-owner.js';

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

/** Every method a protocol 2 `ready` must list: the mutation service's, then the change service's. */
export const NATIVE_LEDGER_METHODS = Object.freeze([...SESSION_MUTATION_METHODS, ...SESSION_CHANGE_METHODS]);

/**
 * An owner of its own (a host built without a shared one). `storage`, the
 * ledger's storage directory, lets the change service start the process
 * alone (as the registry's storage does, provideNativeLedgerStorage).
 */
export const privateNativeLedgerOwner = (location = locateNativeLedger(), storage = undefined, { getEnv } = {}) =>
  createNativeLedgerOwner({ location, methods: NATIVE_LEDGER_METHODS, getEnv, ...(storage !== undefined ? { storage } : {}) });
/**
 * One owner for the hosts of one composition (the web host's session
 * mutation host and session change host): an owner of its own with the
 * ledger's storage, so either host's first call starts the shared child.
 * `getEnv`: the environment of that child (createNativeLedgerOwner).
 */
export const createNativeLedgerOwnerFor = (storage, location = locateNativeLedger(), options = {}) => privateNativeLedgerOwner(location, storage, options);
/** The owner both hosts of this process share (the binary located by its first caller). */
export const processNativeLedgerOwner = (location = locateNativeLedger()) => sharedNativeLedgerOwner({ location, methods: NATIVE_LEDGER_METHODS });

const unavailable = (cause) => Object.assign(new Error('mutation_runtime_unavailable', cause ? { cause } : undefined),
  { code: 'mutation_runtime_unavailable', status: 503 });

/**
 * The error every call of a host whose ledger failed fatally rejects with:
 * `mutation_runtime_unavailable` (503), its cause the failure's code
 * (`ledger_native_<cause>`) and detail.
 */
export const nativeLedgerFailure = (code, detail = {}) => unavailable(nativeLedgerFatalCause(code, detail));

/**
 * The host on the native transport. `methods` is SESSION_MUTATION_METHODS.
 * `location` is what the host read when it was created
 * (locateNativeLedger), so nothing here reads the environment per call;
 * `options.ledgerOwner` (processNativeLedgerOwner) shares the process with
 * the change service, else the host has an owner of its own.
 */
export function createNativeSessionMutationHost(options, { methods, location }) {
  const { onChange, onMaterialize, onDiagnostic, onLockTiming, onWorkerStall } = options;
  const observers = { onChange, onMaterialize, onDiagnostic, onLockTiming, onWorkerStall };
  const readyTimeoutMs = Number.isFinite(options.nativeReadyTimeoutMs) && options.nativeReadyTimeoutMs > 0 ? options.nativeReadyTimeoutMs : undefined;
  const workerData = {
    directory: options.directory,
    ...(options.maintenance ? { maintenance: options.maintenance } : {}),
    ...(options.batching ? { batching: options.batching } : {}),
    ...(options.complexity ? { complexity: options.complexity } : {}),
    ...(options.stallClock ? { stallClock: options.stallClock } : {}),
    observers: Object.fromEntries(Object.entries(observers).map(([name, fn]) => [name, typeof fn === 'function'])),
  };
  const owner = options.ledgerOwner ?? privateNativeLedgerOwner(location);
  const share = owner.attach({
    name: 'mutations',
    unavailable,
    observers,
    journal: typeof onDiagnostic === 'function' ? onDiagnostic : undefined,
    workerData,
    // Test-only: the `node:fs` calls of the ledger that `fsFaults.on({ op, path })`
    // decides before they run (it throws: the call fails with that error; it
    // returns an object: `statfs` reports those fields; else the call runs).
    fsFaults: options.fsFaults,
    readyTimeoutMs,
  });
  const host = Object.fromEntries(methods.map((method) => [method, (...args) => share.invoke(method, args)]));
  host.workerStatus = () => share.status();
  // Tests and host shutdown: releases this host's share (the last one stops the process); later calls fail.
  host.close = () => share.release();
  return host;
}
