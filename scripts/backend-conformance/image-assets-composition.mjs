// The `image-assets` group's dependencies as the server composes them (BH15). The group is not a
// registrar function: feature-routes-runtime.js makes its runtime,
//
//   const imageAssetsRuntime = createImageAssetsRuntime({ openCodeClient, fsPromises, path, os, crypto,
//     buildOpenCodeUrl, getOpenCodeAuthHeaders, ownsSession });
//   imageAssetsRuntime.registerRoutes(app);
//
// (groups.mjs `register` says so), with these names filled by application.js:
//
//   openCodeClient     the server's createOpenCodeClient with the deps of application.js `openCodeClientDeps`
//                      (as plans-composition.mjs composes them for the plans group): the runtime identity names
//                      the scripted stub `opencode` (generation 2, a fixed epoch and version), the auth headers are
//                      a fixed harness value, the projector is null (a server whose event stream has not started),
//                      the client's diagnostics go to the hub's channel `diagnostic`, and the native owner's
//                      withNativeWebOperation is a scripted stand-in on stub `native` (stand-ins.mjs). The
//                      archive index, the native session removal and the admission are off the path.
//   fsPromises, path   fs.promises and node:path, as application.js imports them.
//   os                 node:os itself. Its tmpdir() reads TMPDIR on every call; the scenarios give each arm a
//                      TMPDIR under the arm's HOME (scenarios/image-assets.mjs `environment`), so the temporary
//                      root is a supplied path of the arm (rule S), never the machine's.
//   crypto             a stand-in for node:crypto: the group calls only crypto.randomUUID() (a grant token); here
//                      it returns, in order, the UUIDs the scenario supplies (supplied values of kind token, the
//                      same on every arm; DEVRYAN_HARNESS_RANDOM_UUIDS). No other member exists (a call to one is
//                      a TypeError the route answers 502: loud), and a call past the list throws (loud).
//   ownsSession        multiUserRuntime.ownsSession?.bind(multiUserRuntime): the group host's multi-user runtime is
//                      not enabled (no Supabase), whose ownsSession answers true for every principal
//                      (lib/multi-user/runtime.js, the disabled runtime's `ownsSession: async () => true`).
//   buildOpenCodeUrl, getOpenCodeAuthHeaders
//                      passed but never read by createImageAssetsRuntime: off-path stand-ins (a call asks the
//                      native stub at /off-path/<name>, which no script answers: stub-unscripted).
//
// Each re-stated server statement is pinned by its printed text (image-assets-seams.mjs).
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { SERVER_ROOT } from './edge.mjs';
import { offPath, standIn } from './stand-ins.mjs';

const fromServer = (relative) => import(pathToFileURL(path.join(SERVER_ROOT, relative)).href);
const [{ createOpenCodeClient }] = await Promise.all([fromServer('lib/opencode/opencode-client/index.js')]);

/** The OpenCode runtime identity the client is given (the stub's address; the rest fixed, as for plans). */
export const OPENCODE_IDENTITY = Object.freeze({ generation: 2, epoch: 1, version: '2.2.6' });
/** The auth headers the server's native runtime gives the client: a fixed harness value here (not a secret). */
export const OPENCODE_AUTH_HEADERS = Object.freeze({ Authorization: 'Basic aGFybmVzczpub3QtYS1zZWNyZXQ=' });
/** The variable that carries the scenario's supplied UUIDs (comma-separated, in the order the group asks). */
export const RANDOM_UUIDS_VARIABLE = 'DEVRYAN_HARNESS_RANDOM_UUIDS';
/** Options the server passes that the image-assets path never calls (a call is `stub-unscripted`). */
export const OFF_PATH = Object.freeze(['buildOpenCodeUrl', 'getOpenCodeAuthHeaders', 'nativeArchive', 'getAdmission', 'removeNativeSession']);

/** The harness's node:crypto for this group: randomUUID() answers the supplied UUIDs in order. */
export function suppliedCrypto(env = process.env) {
  const list = String(env[RANDOM_UUIDS_VARIABLE] ?? '').split(',').filter(Boolean);
  let next = 0;
  return Object.freeze({
    randomUUID() {
      if (next >= list.length) throw new Error(`harness: crypto.randomUUID() was called more often than the scenario supplied UUIDs (${list.length})`);
      const value = list[next];
      next += 1;
      return value;
    },
  });
}

/** The group's dependencies (groups.mjs `image-assets.dependencies`): `hub(channel)` the hub's recorder, `stubs` the scripted stubs. */
export function imageAssetsDependencies({ hub, stubs = {} }) {
  const nativeUrl = stubs.native ?? 'http://127.0.0.1:9';
  const withNativeWebOperation = standIn(nativeUrl, 'withNativeWebOperation');
  const off = Object.fromEntries(OFF_PATH.map((name) => [name, offPath(nativeUrl, name)]));
  const record = (entry) => hub('diagnostic')(entry); // harnessRuntime.record
  // application.js `getOpenCodeRuntime`, `openCodeClientDeps` (with a native bundle) and `openCodeClient`.
  const getOpenCodeRuntime = () => ({ ...OPENCODE_IDENTITY, baseUrl: stubs.opencode ?? '', paths: {} });
  const openCodeClientDeps = {
    getRuntime: getOpenCodeRuntime,
    getAuthHeaders: () => ({ ...OPENCODE_AUTH_HEADERS }),
    projector: () => null,
    recordDiagnostic: (payload) => record({ type: 'lifecycle', event: 'opencode_client', payload }),
    nativeArchive: off.nativeArchive,
    withNativeWebOperation: async (spec, action) => { await withNativeWebOperation(spec); return action(); },
    removeNativeSession: off.removeNativeSession,
  };
  const openCodeClient = createOpenCodeClient({ ...openCodeClientDeps, getAdmission: off.getAdmission });
  // The disabled multi-user runtime's ownsSession (lib/multi-user/runtime.js), bound as application.js binds it.
  const multiUserRuntime = { ownsSession: async () => true };
  // feature-routes-runtime.js's createImageAssetsRuntime call, as application.js fills it.
  return {
    openCodeClient,
    fsPromises: fs.promises,
    path,
    os,
    crypto: suppliedCrypto(),
    buildOpenCodeUrl: off.buildOpenCodeUrl,
    getOpenCodeAuthHeaders: off.getOpenCodeAuthHeaders,
    ownsSession: multiUserRuntime.ownsSession?.bind(multiUserRuntime),
  };
}
