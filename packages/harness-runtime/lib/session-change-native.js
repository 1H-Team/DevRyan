// The session change service's table on the native ledger process
// (design file 36, section 2): the change runtime's methods as
// `changes.<method>` calls on the process the owner runs
// (native-ledger-owner.js), shared with the session mutation runtime when
// both are given the same owner. Since plan package X2d-4 it is the
// product's change runtime: the change host (session-changes-host.js) builds
// it on the composition's owner, with no switch and no fallback to the
// JavaScript runtime (which stays in the tree as the dual run's reference
// until X2d-5). Its pending captures are owned by the process's pid, so an
// exit of the process interrupts them (decision OD-8).
//
// `changes.open {directory, <numeric options>, observers}` is sent first on
// each process (each generation of the owner) before any other change call,
// and again after a restart; it is idempotent. The process refuses a change
// call before it with `session_changes_unavailable` (503). The runtime's
// constructor callbacks are host observers, `changes.onDiagnostic`,
// `changes.onChange`, `changes.previewOwned` and `changes.restoreOwned`,
// called through `callback {target: {observer, cause}}` and answered with
// their values (`observers.<name>: true` in `changes.open` names the ones
// this host has). An async iterable in a call's input (a receipt's `files`,
// a file's `byteStream`) is an input stream the process pulls
// (`input-pull` / `input-chunk` / `input-return`).
//
// Shared fate (decisions OD-1 and OD-5): when the owner fails fatally,
// every change call rejects with `session_changes_unavailable` (503) whose
// cause is the owner's (`devryan-ledger failed: <code>`), as mutation calls
// reject with `mutation_runtime_unavailable`; an exit fails the calls in
// flight with cause `worker_exit`, and the next call restarts the process
// and opens the service again.

/** The change service's calls are named `changes.<method>`. */
export const CHANGE_SERVICE_PREFIX = 'changes.';
/** The first change call of each process generation. */
export const CHANGE_OPEN_METHOD = 'changes.open';
/**
 * The change runtime's methods (createSessionChangeRuntime of the change
 * reference, CHANGES_REFERENCE_COMMIT, sorted). The build script's contract
 * test holds this list, and devryan-ledger's, equal to the reference.
 */
export const SESSION_CHANGE_RUNTIME_METHODS = Object.freeze(['begin', 'deleteSession', 'diff', 'drain', 'findCall', 'finish', 'historyState',
  'importHistorical', 'observe', 'previewRestore', 'recordExecution', 'recordReceipt', 'recordReceipts', 'registerSession', 'restore',
  'settleHistoricalCall', 'summarize', 'summaryPage', 'unresolvedHistory']);
/** Every change method `ready` lists: `changes.open`, then each runtime method under the prefix. */
export const SESSION_CHANGE_METHODS = Object.freeze([CHANGE_OPEN_METHOD, ...SESSION_CHANGE_RUNTIME_METHODS.map((method) => `${CHANGE_SERVICE_PREFIX}${method}`)]);
/** The runtime's constructor callbacks, host observers named `changes.<name>`. */
export const SESSION_CHANGE_OBSERVERS = Object.freeze(['onDiagnostic', 'onChange', 'previewOwned', 'restoreOwned']);
/** The numeric options `changes.open` carries besides `directory`. */
export const SESSION_CHANGE_OPTIONS = Object.freeze(['maintenanceEvery', 'maintenanceLooseObjects', 'maxRevisions']);

const unavailable = (cause) => Object.assign(new Error('session_changes_unavailable', cause ? { cause } : undefined),
  { code: 'session_changes_unavailable', status: 503 });

/**
 * The change service on `owner`'s process. `options` are the runtime's:
 * `directory`, the numeric options, the four callbacks; `script` (test-only)
 * is passed to `changes.open` for the test-hooks build's stub service.
 * Returns the runtime's methods, `workerStatus()` and `close()` (releases
 * this service's share).
 */
export function createNativeSessionChangeService(options, { owner }) {
  if (!owner?.attach) throw Object.assign(new TypeError('The native change service needs a ledger owner'), { code: 'ledger_owner_required' });
  const open = {
    directory: options.directory,
    ...Object.fromEntries(SESSION_CHANGE_OPTIONS.filter((name) => options[name] !== undefined).map((name) => [name, options[name]])),
    observers: Object.fromEntries(SESSION_CHANGE_OBSERVERS.map((name) => [name, typeof options[name] === 'function'])),
    ...(options.script !== undefined ? { script: options.script } : {}),
  };
  // The process this service was opened on, and the open in flight.
  let opened = null, opening = null;
  const share = owner.attach({
    name: 'changes',
    unavailable,
    observers: Object.fromEntries(SESSION_CHANGE_OBSERVERS.map((name) => [`${CHANGE_SERVICE_PREFIX}${name}`, options[name]])),
    journal: typeof options.onJournal === 'function' ? options.onJournal : undefined,
    // `changes.open` before the first change call on each process: null once it was opened there.
    prepare(current, endpoint) {
      if (opened === endpoint) return null;
      if (opening?.endpoint === endpoint) return opening.promise;
      const promise = current.callOn(endpoint, CHANGE_OPEN_METHOD, [open]).then(
        () => { if (opening?.endpoint === endpoint) { opened = endpoint; opening = null; } },
        (error) => { if (opening?.endpoint === endpoint) opening = null; throw error; });
      opening = { endpoint, promise };
      return promise;
    },
  });
  const service = Object.fromEntries(SESSION_CHANGE_RUNTIME_METHODS.map((method) =>
    [method, (...args) => share.invoke(`${CHANGE_SERVICE_PREFIX}${method}`, args, { streams: true })]));
  service.workerStatus = () => share.status();
  service.close = () => share.release();
  return service;
}
