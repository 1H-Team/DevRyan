// The pins of the pwa-static group's re-stated seams (BH16, pwa-static-composition.mjs): the server statements the
// composition re-states, each by its printed text (composition.mjs). Checked by the composition drift check of the
// group (composition-drift.mjs GROUP_SEAMS), apart from the tables so that loading them does not load the TypeScript
// printer.
import fs from 'node:fs';
import path from 'node:path';
import { SERVER_ROOT } from './edge.mjs';
import { namedTexts } from './composition.mjs';

/**
 * The server statements this composition re-states, pinned by their printed text (composition.mjs):
 * a change to any of them is composition drift of the group until this file is reviewed.
 */
export const SEAM_PINS = Object.freeze([
  Object.freeze({ file: 'application.js', declaration: 'staticRoutesRuntime', digest: '394ae1fbaf95abaa', reason: 'the group\'s runtime and the dependencies application.js gives it' }),
  Object.freeze({ file: 'application.js', declaration: 'openCodeClientDeps', digest: '08b2d9b49196638f', reason: 'the client\'s deps (runtime identity, auth headers, projector, diagnostics, archive index, the native wrapper)' }),
  Object.freeze({ file: 'application.js', declaration: 'openCodeClient', digest: '9098e82e32c585df', reason: 'the public client from those deps' }),
  Object.freeze({ file: 'application.js', declaration: 'getOpenCodeAuthHeaders', digest: '1d0feed3a1f3f725', reason: 'the auth headers come from the native runtime with a bundle (a fixed harness value here)' }),
  Object.freeze({ file: 'application.js', declaration: 'settingsNormalizationRuntime', digest: 'dd54af7eedf4be6f', reason: 'the normalization runtime: os, the runtime HOME, path, the process and the tunnel TTLs' }),
  Object.freeze({ file: 'application.js', declaration: 'settingsHelpers', digest: 'b251fbc832aa8c62', reason: 'the settings helpers and what they are made from' }),
  Object.freeze({ file: 'application.js', declaration: 'settingsRuntime', digest: 'cd8ab367ebd2ad40', reason: 'the settings runtime and its dependencies' }),
  Object.freeze({ file: 'application.js', declaration: 'projectIconStore', digest: 'ec6b0a79acd7b5d7', reason: 'the project icon store on the data folder' }),
  Object.freeze({ file: 'application.js', declaration: 'projectDirectoryRuntime', digest: 'b6f1dd264d378f6a', reason: 'the project directory runtime (its default directory is openCodeWorkingDirectory)' }),
  Object.freeze({ file: 'application.js', declaration: 'SETTINGS_FILE_PATH', digest: 'ae1015d8395a4fb5', reason: '<data folder>/settings.json' }),
  Object.freeze({ file: 'application.js', declaration: 'DEVRYAN_DATA_DIR', digest: '2f8c4879d489ca2a', reason: 'the data folder (the harness data root here)' }),
  Object.freeze({ file: 'application.js', declaration: 'readSettingsFromDiskMigrated', digest: '314c9e5d21c94b35', reason: 'the reader the group gets' }),
  Object.freeze({ file: 'application.js', declaration: 'resolveProjectDirectory', digest: 'a1fedb21858a9a55', reason: 'the directory resolver the group gets' }),
  Object.freeze({ file: 'application.js', declaration: 'normalizePwaAppName', digest: 'df73171acd051363', reason: 'the helpers\' name normalizer' }),
  Object.freeze({ file: 'application.js', declaration: 'normalizePwaOrientation', digest: '58a9ee321cd7b98b', reason: 'the helpers\' orientation normalizer' }),
  Object.freeze({ file: 'application.js', declaration: 'openCodeWorkingDirectory', digest: 'a15945d751d7d497', reason: 'the default directory, from the HMR state (os.homedir() until the native bundle names a location)' }),
  Object.freeze({ file: 'application.js', declaration: 'fs', digest: 'efe173bd171f6a00', reason: 'node:fs' }),
  Object.freeze({ file: 'application.js', declaration: 'fsPromises', digest: '64dccf27632b2046', reason: 'fs.promises' }),
  Object.freeze({ file: 'application.js', declaration: 'path', digest: '3fc2db591253a5d5', reason: 'node:path' }),
  Object.freeze({ file: 'application.js', declaration: 'os', digest: '934e2ac91912190a', reason: 'node:os (homedir() reads HOME: the arm\'s)' }),
  Object.freeze({ file: 'application.js', declaration: 'crypto', digest: 'f27471efe3c357eb', reason: 'node:crypto (the icon store\'s SHA-1)' }),
  Object.freeze({ file: 'application.js', declaration: 'express', digest: 'c25cf86a5391bc26', reason: 'the product\'s express (express.static)' }),
  Object.freeze({ file: 'application.js', declaration: '__dirname', digest: 'c193f1748daf9f5e', reason: 'application.js\'s folder (the default dist folder is beside it)' }),
  Object.freeze({ file: 'application.js', declaration: 'TUNNEL_BOOTSTRAP_TTL_DEFAULT_MS', digest: '44f81898bcbf92df', reason: 're-stated' }),
  Object.freeze({ file: 'application.js', declaration: 'TUNNEL_BOOTSTRAP_TTL_MIN_MS', digest: '0f46c54ba9cd717a', reason: 're-stated' }),
  Object.freeze({ file: 'application.js', declaration: 'TUNNEL_BOOTSTRAP_TTL_MAX_MS', digest: '07003c3210633784', reason: 're-stated' }),
  Object.freeze({ file: 'application.js', declaration: 'TUNNEL_SESSION_TTL_DEFAULT_MS', digest: 'c306ff8096c11ad2', reason: 're-stated' }),
  Object.freeze({ file: 'application.js', declaration: 'TUNNEL_SESSION_TTL_MIN_MS', digest: 'aea52d34c736b374', reason: 're-stated' }),
  Object.freeze({ file: 'application.js', declaration: 'TUNNEL_SESSION_TTL_MAX_MS', digest: '74efeb50daa99f17', reason: 're-stated' }),
  Object.freeze({ file: 'application.js', declaration: 'normalizePathForPersistence', digest: '2b231e2bccea816c', reason: 'the normalization runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'normalizeDirectoryPath', digest: '3607406afc6a1a1d', reason: 'the normalization runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'normalizeStringArray', digest: 'a586c4ec9a27a307', reason: 'the normalization runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'sanitizeProjects', digest: '18d8d0e505b9eec5', reason: 'the normalization runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'normalizeSettingsPaths', digest: '3b315d26123bbfd2', reason: 'the normalization runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'normalizeManagedRemoteTunnelHostname', digest: 'fdf00239276f70cb', reason: 'the normalization runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'normalizeManagedRemoteTunnelPresets', digest: '3660324cbcea4369', reason: 'the normalization runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'normalizeManagedRemoteTunnelPresetTokens', digest: 'ef7b81717e4b47d5', reason: 'the normalization runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'normalizeTunnelBootstrapTtlMs', digest: '4789f6aa9d280a78', reason: 'the normalization runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'normalizeTunnelSessionTtlMs', digest: 'ab69bce5f90d219c', reason: 'the normalization runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'sanitizeTypographySizesPartial', digest: '1748427394d0f416', reason: 'the normalization runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'sanitizeModelRefs', digest: '0564a58b197272a5', reason: 'the normalization runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'sanitizeSkillCatalogs', digest: 'f91d0d0aa557a86a', reason: 'the normalization runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'sanitizeHiddenSkills', digest: 'ec5c062fdf1df898', reason: 'the normalization runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'sanitizeSettingsUpdate', digest: 'ed81e31a4ec7f45c', reason: 'the helpers\'' }),
  Object.freeze({ file: 'application.js', declaration: 'mergePersistedSettings', digest: 'c7507ee2d31d702d', reason: 'the helpers\'' }),
  Object.freeze({ file: 'application.js', declaration: 'formatSettingsResponse', digest: '9c9e2fcb4e01d899', reason: 'the helpers\'' }),
  Object.freeze({ file: 'application.js', declaration: 'resolveDirectoryCandidate', digest: 'b9f082dd6cc5367b', reason: 'the directory runtime\'s' }),
  Object.freeze({ file: 'application.js', declaration: 'syncManagedRemoteTunnelConfigWithPresets', digest: '78144890cd17b599', reason: 'called by persistSettings only (an off-path stand-in here)' }),
  Object.freeze({ file: 'application.js', declaration: 'upsertManagedRemoteTunnelToken', digest: '8e024bd6695648bd', reason: 'called by persistSettings only (an off-path stand-in here)' }),
  Object.freeze({ file: 'lib/opencode/runtime-host/runtime-bundle-binding.js', declaration: 'getRuntimeHome', digest: '88d299b52c91f004', reason: 'the runtime HOME: os.homedir() without a selected runtime bundle' }),
  Object.freeze({ file: 'lib/opencode/hmr-state-runtime.js', declaration: 'getOrCreateHmrState', digest: '0d763ca9157b8e0f', reason: 'a fresh HMR state holds openCodeWorkingDirectory: os.homedir()' }),
]);

/** Problems of the pins against the server's files (empty when every pinned statement is there once, unchanged). */
export function seamDrift({ serverRoot = SERVER_ROOT, readFile = (file) => fs.readFileSync(file, 'utf8') } = {}) {
  const problems = [];
  const byFile = new Map();
  for (const pin of SEAM_PINS) { if (!byFile.has(pin.file)) byFile.set(pin.file, []); byFile.get(pin.file).push(pin); }
  for (const [file, pins] of byFile) {
    let text;
    try { text = readFile(path.join(serverRoot, file)); } catch (error) { problems.push(`pwa-static seams: ${file} cannot be read (${error.code ?? error.message})`); continue; }
    const found = namedTexts(file, text, { declarations: pins.filter((pin) => pin.declaration).map((pin) => pin.declaration), properties: pins.filter((pin) => pin.property).map((pin) => pin.property) });
    for (const pin of pins) {
      const key = pin.declaration ?? `.${pin.property}`;
      const list = found[key] ?? [];
      if (list.length !== 1) problems.push(`pwa-static seams: ${file}: ${pin.declaration ? `the declaration of ${pin.declaration}` : `the property ${pin.property}`} is found ${list.length} times, not once (${pin.reason})`);
      else if (list[0].digest !== pin.digest) problems.push(`pwa-static seams: ${file}: ${key} changed (digest ${list[0].digest}, pinned ${pin.digest}): ${pin.reason}; review pwa-static-composition.mjs`);
    }
  }
  return problems;
}
