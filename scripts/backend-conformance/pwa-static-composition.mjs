// The `pwa-static` group's dependencies as the server composes them (BH16). The group is the last thing the
// server composes: startup-pipeline-runtime.js `run` calls `staticRoutesRuntime.registerStaticRoutes(app)` after
// the feature routes, the preview runtimes, the terminal and message-stream runtimes, `/api/global/event` and the
// OpenCode proxy (`setupProxy`, mounted on /api), and application.js makes the runtime with
//
//   const staticRoutesRuntime = createStaticRoutesRuntime({ openCodeClient, fs, path, process, __dirname, express,
//     resolveProjectDirectory, readSettingsFromDiskMigrated, normalizePwaAppName, normalizePwaOrientation });
//
// (groups.mjs `register` says so), with these names filled by application.js:
//
//   openCodeClient     the server's gen-2 client, composed as for image-assets (image-assets-composition.mjs): the
//                      scripted stub `opencode`, a fixed identity and auth headers, diagnostics on hub channel
//                      `diagnostic`, the native wrapper a scripted stand-in on stub `native`.
//   fs, path, process  node:fs, node:path and the process itself: `process.env.DEVRYAN_DIST_DIR` is read once, when
//                      the routes are registered (the scenarios give each arm one under its HOME, `environment`).
//   __dirname          application.js's own folder (packages/web/server): the dist folder without the variable is
//                      packages/web/dist of this checkout.
//   express            the product's express (express.static is serve-static).
//   readSettingsFromDiskMigrated
//                      the server's settings runtime (settings-runtime.js) on `<DEVRYAN_DATA_DIR>/settings.json`, with
//                      the dependencies application.js gives it: the settings normalization runtime (os, the runtime
//                      HOME, path, the process; without a runtime bundle the HOME is os.homedir(), the arm's), the
//                      settings helpers made from it, and the project icon store on the same data folder. The data
//                      folder is the harness data root (as for magic-prompts: the declared difference). The managed
//                      tunnel config functions are only called by persistSettings, off this path: stand-ins that ask
//                      the native stub (no script answers them: stub-unscripted, loud).
//   resolveProjectDirectory
//                      the server's project directory runtime over the same settings reader; its default directory
//                      is `openCodeWorkingDirectory`, which a fresh server holds as os.homedir() until the native
//                      bundle names its first location (declared difference: the host has no native bundle, so the
//                      arm's HOME, a supplied path).
//   normalizePwaAppName, normalizePwaOrientation
//                      the settings helpers' own.
//
// Each re-stated server statement is pinned by its printed text (pwa-static-seams.mjs).
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import crypto from 'node:crypto';
import { pathToFileURL } from 'node:url';
import { SERVER_ROOT, importFromServer } from './edge.mjs';
import { OPENCODE_AUTH_HEADERS, OPENCODE_IDENTITY } from './image-assets-composition.mjs';
import { offPath, standIn } from './stand-ins.mjs';

const fromServer = (relative) => import(pathToFileURL(path.join(SERVER_ROOT, relative)).href);
const [
  { createOpenCodeClient },
  { createSettingsNormalizationRuntime },
  { createSettingsHelpers },
  { createSettingsRuntime },
  { createProjectIconStore },
  { createProjectDirectoryRuntime },
  { normalizeOptionalPath, normalizeTunnelMode, normalizeTunnelProvider },
] = await Promise.all([
  fromServer('lib/opencode/opencode-client/index.js'),
  fromServer('lib/opencode/settings-normalization-runtime.js'),
  fromServer('lib/opencode/settings-helpers.js'),
  fromServer('lib/opencode/settings-runtime.js'),
  fromServer('lib/opencode/project-icon-store.js'),
  fromServer('lib/opencode/project-directory-runtime.js'),
  fromServer('lib/tunnels/types.js'),
]);
const express = await importFromServer('express');

/** Options the server passes that this path never calls (a call is `stub-unscripted`). */
export const OFF_PATH = Object.freeze(['nativeArchive', 'getAdmission', 'removeNativeSession', 'syncManagedRemoteTunnelConfigWithPresets', 'upsertManagedRemoteTunnelToken']);
/** application.js's tunnel TTL constants (the normalization runtime's; off this path, re-stated as they are). */
const TTL = Object.freeze({
  tunnelBootstrapTtlDefaultMs: 30 * 60 * 1000,
  tunnelBootstrapTtlMinMs: 60 * 1000,
  tunnelBootstrapTtlMaxMs: 24 * 60 * 60 * 1000,
  tunnelSessionTtlDefaultMs: 8 * 60 * 60 * 1000,
  tunnelSessionTtlMinMs: 5 * 60 * 1000,
  tunnelSessionTtlMaxMs: 30 * 24 * 60 * 60 * 1000,
});

/** The group's dependencies (groups.mjs `pwa-static.dependencies`): `dataRoot` the data folder, `hub(channel)` the hub's recorder, `stubs` the scripted stubs. */
export function pwaStaticDependencies({ dataRoot, hub, stubs = {} }) {
  const nativeUrl = stubs.native ?? 'http://127.0.0.1:9';
  const withNativeWebOperation = standIn(nativeUrl, 'withNativeWebOperation');
  const off = Object.fromEntries(OFF_PATH.map((name) => [name, offPath(nativeUrl, name)]));
  const record = (entry) => hub('diagnostic')(entry); // harnessRuntime.record
  // application.js `getOpenCodeRuntime`, `openCodeClientDeps` and `openCodeClient` (as image-assets-composition.mjs).
  const getOpenCodeRuntime = () => ({ ...OPENCODE_IDENTITY, baseUrl: stubs.opencode ?? '', paths: {} });
  const openCodeClient = createOpenCodeClient({
    getRuntime: getOpenCodeRuntime,
    getAuthHeaders: () => ({ ...OPENCODE_AUTH_HEADERS }),
    projector: () => null,
    recordDiagnostic: (payload) => record({ type: 'lifecycle', event: 'opencode_client', payload }),
    nativeArchive: off.nativeArchive,
    withNativeWebOperation: async (spec, action) => { await withNativeWebOperation(spec); return action(); },
    removeNativeSession: off.removeNativeSession,
    getAdmission: off.getAdmission,
  });
  // application.js: the settings normalization runtime (getRuntimeHome() is os.homedir() without a runtime bundle).
  const settingsNormalizationRuntime = createSettingsNormalizationRuntime({ os, homeDirectory: os.homedir(), path, processLike: process, ...TTL });
  const normalization = settingsNormalizationRuntime;
  const settingsHelpers = createSettingsHelpers({
    normalizePathForPersistence: normalization.normalizePathForPersistence,
    normalizeDirectoryPath: normalization.normalizeDirectoryPath,
    normalizeTunnelBootstrapTtlMs: normalization.normalizeTunnelBootstrapTtlMs,
    normalizeTunnelSessionTtlMs: normalization.normalizeTunnelSessionTtlMs,
    normalizeTunnelProvider,
    normalizeTunnelMode,
    normalizeOptionalPath,
    normalizeManagedRemoteTunnelHostname: normalization.normalizeManagedRemoteTunnelHostname,
    normalizeManagedRemoteTunnelPresets: normalization.normalizeManagedRemoteTunnelPresets,
    normalizeManagedRemoteTunnelPresetTokens: normalization.normalizeManagedRemoteTunnelPresetTokens,
    sanitizeTypographySizesPartial: normalization.sanitizeTypographySizesPartial,
    normalizeStringArray: normalization.normalizeStringArray,
    sanitizeModelRefs: normalization.sanitizeModelRefs,
    sanitizeSkillCatalogs: normalization.sanitizeSkillCatalogs,
    sanitizeHiddenSkills: normalization.sanitizeHiddenSkills,
    sanitizeProjects: normalization.sanitizeProjects,
  });
  const DEVRYAN_DATA_DIR = dataRoot;
  const SETTINGS_FILE_PATH = path.join(DEVRYAN_DATA_DIR, 'settings.json');
  const projectIconStore = createProjectIconStore({ fsPromises: fs.promises, path, crypto, dataDirectory: DEVRYAN_DATA_DIR });
  // The working directory a fresh server starts with (hmr-state-runtime.js: os.homedir()).
  const openCodeWorkingDirectory = os.homedir();
  let readSettingsFromDiskMigrated = null;
  const projectDirectoryRuntime = createProjectDirectoryRuntime({
    fsPromises: fs.promises,
    path,
    normalizeDirectoryPath: normalization.normalizeDirectoryPath,
    getReadSettingsFromDiskMigrated: () => readSettingsFromDiskMigrated,
    sanitizeProjects: normalization.sanitizeProjects,
    getDefaultDirectory: () => openCodeWorkingDirectory,
  });
  const settingsRuntime = createSettingsRuntime({
    fsPromises: fs.promises,
    path,
    crypto,
    SETTINGS_FILE_PATH,
    sanitizeProjects: normalization.sanitizeProjects,
    sanitizeSettingsUpdate: settingsHelpers.sanitizeSettingsUpdate,
    mergePersistedSettings: settingsHelpers.mergePersistedSettings,
    normalizeSettingsPaths: normalization.normalizeSettingsPaths,
    normalizeStringArray: normalization.normalizeStringArray,
    formatSettingsResponse: settingsHelpers.formatSettingsResponse,
    resolveDirectoryCandidate: projectDirectoryRuntime.resolveDirectoryCandidate,
    normalizeManagedRemoteTunnelHostname: normalization.normalizeManagedRemoteTunnelHostname,
    normalizeManagedRemoteTunnelPresets: normalization.normalizeManagedRemoteTunnelPresets,
    normalizeManagedRemoteTunnelPresetTokens: normalization.normalizeManagedRemoteTunnelPresetTokens,
    syncManagedRemoteTunnelConfigWithPresets: off.syncManagedRemoteTunnelConfigWithPresets,
    upsertManagedRemoteTunnelToken: off.upsertManagedRemoteTunnelToken,
    projectIconStore,
  });
  readSettingsFromDiskMigrated = (...args) => settingsRuntime.readSettingsFromDiskMigrated(...args);
  // application.js's createStaticRoutesRuntime call.
  return {
    openCodeClient,
    fs,
    path,
    process,
    __dirname: SERVER_ROOT,
    express,
    resolveProjectDirectory: (...args) => projectDirectoryRuntime.resolveProjectDirectory(...args),
    readSettingsFromDiskMigrated,
    normalizePwaAppName: (...args) => settingsHelpers.normalizePwaAppName(...args),
    normalizePwaOrientation: (...args) => settingsHelpers.normalizePwaOrientation(...args),
  };
}
