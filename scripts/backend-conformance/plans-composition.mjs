// The `plans` group's dependencies as the server composes them (BH10; BH8 "Why plans is not a
// leaf"). The registrar (lib/plans/routes.js) is handed eight dependencies by the feature routes
// (feature-routes-runtime.js, the group table's `group-call`); application.js fills them. The one
// that leaves the group, `readCanonicalPlanIdentity`, is the server's own task-context host
// (lib/opencode/harness-task-context.js, createHarnessTaskContextHost) composed here with the
// server's own factories, and only the seams that reach OpenCode or the native runtime scripted:
//
//   OpenCode host     the server's createOpenCodeClient and createPrivilegedOpenCodeClient with the
//                     server's deps (application.js `openCodeClientDeps`), whose runtime identity names
//                     the scripted stub `opencode` (generation 2, a fixed epoch and version): every
//                     request the reference's client makes reaches the stub and is answered by the script.
//   native runtime    each native function the path calls is a stand-in that asks the scripted stub
//                     `native` (`POST /<name>` with the arguments as JSON; the answer `{"value": ...}`, or a
//                     non-200 answer `{"error": {"message", "fields"}}` thrown as an Error with those fields):
//                     readPrimaryRecord, nativeStreamContinuationReceipts, verifyPlanSourceSettled,
//                     getRegisteredProjects (the settings file, read by the server through
//                     readSettingsFromDiskMigrated), and withNativeWebOperation (the native admission
//                     owner's wrapper around every OpenCode request; for a GET it checks that the
//                     controller is ready and runs the request). A stand-in answers only what the script
//                     says; it holds no state and reads nothing of the machine.
//   static seams      the client's live event projector is null (a server whose event stream has not
//                     started: the client reads everything from the host), the OpenCode auth headers are
//                     a fixed harness value (the native runtime's token in the server), isManaged is
//                     false (the group host's multi-user runtime is not enabled: no Supabase), and
//                     compactionAnchorEnabled is the server's own expression.
//   off the path      every other option the server passes (managed runtime, read-only invocation, the
//                     sanitizer, plan owner keys, the archive index, prompt admission, the multi-user
//                     runtime's ownership checks, which serve managed principals only) is a stand-in that
//                     asks `native` at `/off-path/<name>`, which no script answers: a call is the loud
//                     problem `stub-unscripted` of its step, never a silent value.
//   sinks             publishEvent (emitSyntheticOpenCodeEvent) and every harnessRuntime.record call (the
//                     route's recordPlanDiagnostic, the host's recordDiagnostic, the client's) are the
//                     hub's channels `event` and `diagnostic`, in call order.
//
// Why the reference stays the server's: the route, the host, both clients, the v2 projection, the
// canonical-source validation and the plan storage are the server's modules, composed with the options
// application.js passes (each pinned by its text: plans-seams.mjs, checked by the composition drift
// check), and only the functions listed above are replaced; each replaced function is a stand-in whose
// every answer is in the scenario's script and whose every call is recorded and compared.
import path from 'node:path';
import fs from 'node:fs';
import { pathToFileURL } from 'node:url';
import { SERVER_ROOT } from './edge.mjs';
import { offPath, standIn } from './stand-ins.mjs';

const fromServer = (relative) => import(pathToFileURL(path.join(SERVER_ROOT, relative)).href);
const [{ createOpenCodeClient }, { createPrivilegedOpenCodeClient }, { createHarnessTaskContextHost }] = await Promise.all([
  fromServer('lib/opencode/opencode-client/index.js'), fromServer('lib/opencode/opencode-client/privileged.js'), fromServer('lib/opencode/harness-task-context.js'),
]);

/** The OpenCode runtime identity the clients are given (the stub's address; the rest fixed). */
export const OPENCODE_IDENTITY = Object.freeze({ generation: 2, epoch: 1, version: '2.2.6' });
/** The auth headers the server's native runtime gives the clients: a fixed harness value here (not a secret). */
export const OPENCODE_AUTH_HEADERS = Object.freeze({ Authorization: 'Basic aGFybmVzczpub3QtYS1zZWNyZXQ=' });
/** Native functions on the plans path, each a scripted stand-in (POST /<name> on the native stub). */
export const SCRIPTED_NATIVE = Object.freeze(['readPrimaryRecord', 'nativeStreamContinuationReceipts', 'verifyPlanSourceSettled', 'getRegisteredProjects', 'withNativeWebOperation']);
/** Options the server passes that the plans path never calls (a call is `stub-unscripted`). */
export const OFF_PATH = Object.freeze(['buildOpenCodeUrl', 'getOpenCodeAuthHeaders', 'readOnlyInvocation', 'getManagedRuntime', 'sanitizeText', 'sessionOwnerKey', 'resolveOwnedPlanContext',
  'nativeArchive', 'getAdmission', 'removeNativeSession', 'ownsSession', 'resolveOwnedSessionPlanContext']);

/**
 * The registrar's dependencies (groups.mjs `plans.dependencies`): `dataRoot` the harness data root,
 * `hub(channel)` the recorder of a hub channel, `stubs` the scripted stubs' addresses (`opencode`, `native`).
 */
export function plansDependencies({ dataRoot, hub, stubs = {} }) {
  const nativeUrl = stubs.native ?? 'http://127.0.0.1:9';
  const native = Object.fromEntries(SCRIPTED_NATIVE.map((name) => [name, standIn(nativeUrl, name)]));
  const off = Object.fromEntries(OFF_PATH.map((name) => [name, offPath(nativeUrl, name)]));
  const record = (entry) => hub('diagnostic')(entry); // harnessRuntime.record
  const emitSyntheticOpenCodeEvent = (event, options) => hub('event')({ event, options });
  // application.js `getOpenCodeRuntime`, `openCodeClientDeps` and `openCodeClient`, with the native bundle's wrapper.
  const getOpenCodeRuntime = () => ({ ...OPENCODE_IDENTITY, baseUrl: stubs.opencode ?? '', paths: {} });
  const openCodeClientDeps = {
    getRuntime: getOpenCodeRuntime,
    getAuthHeaders: () => ({ ...OPENCODE_AUTH_HEADERS }),
    projector: () => null,
    recordDiagnostic: (payload) => record({ type: 'lifecycle', event: 'opencode_client', payload }),
    nativeArchive: off.nativeArchive,
    withNativeWebOperation: async (spec, action) => { await native.withNativeWebOperation(spec); return action(); },
    removeNativeSession: off.removeNativeSession,
  };
  const openCodeClient = createOpenCodeClient({ ...openCodeClientDeps, getAdmission: off.getAdmission });
  // native-runtime-owner.js: `privileged` from options.clientDependencies (application.js passes openCodeClientDeps).
  const privileged = createPrivilegedOpenCodeClient(openCodeClientDeps);
  const harnessTaskContext = createHarnessTaskContextHost({
    openCodeClient,
    dataDirectory: dataRoot, buildOpenCodeUrl: off.buildOpenCodeUrl, getOpenCodeAuthHeaders: off.getOpenCodeAuthHeaders,
    readPrimaryRecord: (sessionID) => native.readPrimaryRecord(sessionID),
    nativeStreamContinuationReceipts: (sessionID, objectiveID) => native.nativeStreamContinuationReceipts(sessionID, objectiveID),
    // native-runtime-owner.js `readCanonicalPlanSequence` (privileged is always made here: the native bundle's composition).
    readCanonicalPlanSequence: (input) => privileged.readCanonicalPlanSequence(input.sessionID, { directory: input.directory, timeoutMs: 5000 }),
    readOnlyInvocation: off.readOnlyInvocation,
    verifyPlanSourceSettled: (input) => native.verifyPlanSourceSettled(input),
    getManagedRuntime: off.getManagedRuntime,
    sanitizeText: off.sanitizeText,
    recordDiagnostic: record,
    compactionAnchorEnabled: process.env.DEVRYAN_COMPACTION_ANCHOR !== '0',
    sessionOwnerKey: off.sessionOwnerKey,
    isManaged: () => false,
    resolveOwnedPlanContext: off.resolveOwnedPlanContext,
    getRegisteredProjects: () => native.getRegisteredProjects(),
    publishEvent: emitSyntheticOpenCodeEvent,
  });
  // feature-routes-runtime.js's registerSessionPlanRoutes call, as application.js fills it.
  return {
    dataDirectory: dataRoot,
    fsPromises: fs.promises,
    path,
    ownsSession: off.ownsSession,
    resolveOwnedSessionPlanContext: off.resolveOwnedSessionPlanContext,
    publishEvent: emitSyntheticOpenCodeEvent,
    recordDiagnostic: record,
    readCanonicalPlanIdentity: (input) => harnessTaskContext.readCanonicalPlanIdentity(input),
  };
}

