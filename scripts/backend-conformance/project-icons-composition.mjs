// The `project-icons` group's dependencies as the server composes them (BH17). The registrar, registerProjectIconRoutes
// (lib/opencode/project-icon-routes.js), is called by the feature routes (lib/opencode/feature-routes-runtime.js) with
//
//   { fsPromises, path, crypto, devryanDataDir, projectIconStore, sanitizeProjects, readSettingsFromDiskMigrated,
//     persistSettings, createFsSearchRuntime, spawn, resolveGitBinaryForSpawn, resolveManagedProject }
//
// all taken from application.js's routeDependencies:
//
//   fsPromises, path, crypto   fs.promises, node:path and node:crypto (the icon file names are SHA-1 of project ids).
//   devryanDataDir             DEVRYAN_DATA_DIR, the harness data root here (as for magic-prompts: the declared
//                              difference); the icons live in <data root>/project-icons.
//   projectIconStore           createProjectIconStore({ fsPromises, path, crypto, dataDirectory: DEVRYAN_DATA_DIR }),
//                              the group's own store (a group file): the routes' replaceIcon, deleteIcon and resolveIcon,
//                              and the settings migrations' migrateProjectId and reconcileProjects.
//   sanitizeProjects, readSettingsFromDiskMigrated, persistSettings
//                              the server's settings runtime (settings-runtime.js) on <DEVRYAN_DATA_DIR>/settings.json
//                              with the dependencies application.js gives it, as pwa-static-composition.mjs composes it:
//                              the settings normalization runtime (the runtime HOME is os.homedir(), the arm's), the
//                              settings helpers made from it, the project directory runtime's resolveDirectoryCandidate,
//                              and the same project icon store. The managed tunnel config functions are called by
//                              persistSettings only when the changes carry tunnel presets or tokens, which the icon
//                              routes' changes ({ projects }) never do: stand-ins that throw if called.
//   createFsSearchRuntime      lib/fs/search.js's factory (createFsSearchRuntimeFactory). The discover route searches
//                              with respectGitignore: false, so the factory's `git check-ignore` child is never started
//                              on this path; spawn is child_process's own, and resolveGitBinaryForSpawn (the OpenCode
//                              environment runtime's, which reads the login shell's PATH) is a stand-in that throws
//                              if called (a call would be a 500 or a changed answer, compared like any other).
//   resolveManagedProject      multiUserRuntime.resolveManagedProject?.bind(multiUserRuntime): the group host's
//                              multi-user runtime is the disabled one (no Supabase), which has no resolveManagedProject,
//                              so the routes get undefined and every project is a settings project
//                              (lib/multi-user/runtime.js: only the enabled runtime defines it).
//
// Each re-stated server statement is pinned by its printed text (project-icons-seams.mjs).
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawn } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { SERVER_ROOT } from './edge.mjs';

const fromServer = (relative) => import(pathToFileURL(path.join(SERVER_ROOT, relative)).href);
const [
  { createSettingsNormalizationRuntime },
  { createSettingsHelpers },
  { createSettingsRuntime },
  { createProjectIconStore },
  { createProjectDirectoryRuntime },
  { createFsSearchRuntime: createFsSearchRuntimeFactory },
  { normalizeOptionalPath, normalizeTunnelMode, normalizeTunnelProvider },
] = await Promise.all([
  fromServer('lib/opencode/settings-normalization-runtime.js'),
  fromServer('lib/opencode/settings-helpers.js'),
  fromServer('lib/opencode/settings-runtime.js'),
  fromServer('lib/opencode/project-icon-store.js'),
  fromServer('lib/opencode/project-directory-runtime.js'),
  fromServer('lib/fs/search.js'),
  fromServer('lib/tunnels/types.js'),
]);

/** application.js's tunnel TTL constants (the normalization runtime's; re-stated as they are). */
const TTL = Object.freeze({
  tunnelBootstrapTtlDefaultMs: 30 * 60 * 1000,
  tunnelBootstrapTtlMinMs: 60 * 1000,
  tunnelBootstrapTtlMaxMs: 24 * 60 * 60 * 1000,
  tunnelSessionTtlDefaultMs: 8 * 60 * 60 * 1000,
  tunnelSessionTtlMinMs: 5 * 60 * 1000,
  tunnelSessionTtlMaxMs: 30 * 24 * 60 * 60 * 1000,
});
/** Functions the server passes that this path never calls: a call throws (an answer that differs, never silence). */
const offPath = (name) => () => { throw new Error(`harness: ${name} is off the project icon routes' path`); };

/** The registrar's dependencies (groups.mjs `project-icons.dependencies`): `dataRoot` the data folder. */
export function projectIconsDependencies({ dataRoot }) {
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
    resolveDirectoryCandidate: (...args) => projectDirectoryRuntime.resolveDirectoryCandidate(...args),
    normalizeManagedRemoteTunnelHostname: normalization.normalizeManagedRemoteTunnelHostname,
    normalizeManagedRemoteTunnelPresets: normalization.normalizeManagedRemoteTunnelPresets,
    normalizeManagedRemoteTunnelPresetTokens: normalization.normalizeManagedRemoteTunnelPresetTokens,
    syncManagedRemoteTunnelConfigWithPresets: offPath('syncManagedRemoteTunnelConfigWithPresets'),
    upsertManagedRemoteTunnelToken: offPath('upsertManagedRemoteTunnelToken'),
    projectIconStore,
  });
  readSettingsFromDiskMigrated = (...args) => settingsRuntime.readSettingsFromDiskMigrated(...args);
  const persistSettings = (...args) => settingsRuntime.persistSettings(...args);
  const sanitizeProjects = (...args) => normalization.sanitizeProjects(...args);
  // The disabled multi-user runtime (no Supabase) has no resolveManagedProject: application.js binds `undefined`.
  const multiUserRuntime = {};
  // lib/opencode/feature-routes-runtime.js registerRoutes: registerProjectIconRoutes(app, { ... }).
  return {
    fsPromises: fs.promises,
    path,
    crypto,
    devryanDataDir: DEVRYAN_DATA_DIR,
    projectIconStore,
    sanitizeProjects,
    readSettingsFromDiskMigrated,
    persistSettings,
    createFsSearchRuntime: createFsSearchRuntimeFactory,
    spawn,
    resolveGitBinaryForSpawn: offPath('resolveGitBinaryForSpawn'),
    resolveManagedProject: multiUserRuntime.resolveManagedProject?.bind(multiUserRuntime),
  };
}
