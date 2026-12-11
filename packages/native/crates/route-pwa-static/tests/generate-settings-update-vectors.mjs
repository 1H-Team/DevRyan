// Writes settings-update-vectors.json beside this file: the server's own settings update path, composed as
// scripts/backend-conformance/project-icons-composition.mjs composes it, run on fixed inputs:
//
//   - `sanitize`: settings-helpers.js `sanitizeSettingsUpdate(payload)` and `formatSettingsResponse(payload)`;
//   - `persist`: settings-runtime.js `persistSettings(changes)` over a seeded settings file in a fresh data folder
//     (the file written and the answer).
//
// HOME is the fixed /home/harness (the runtime's `homeDirectory`, and `os.homedir()` for normalizeOptionalPath through
// $HOME), the working directory is `/` (path.resolve of a relative path), so the output depends on nothing of this
// machine. Each value is recorded twice: `JSON.stringify` (the wire) and `describe` (JSON with `undefined` members and
// -0 written out, which JSON drops); a text over 16 KiB is recorded as `sha1:<hex of its UTF-8>:<UTF-16 length>`, and an
// input's runs of 100 or more of one ASCII letter as `@@<letter>*<count>@@`, to keep the file small. The Rust test (settings_update_vectors.rs) reads the checked-in file; this script
// is needed only to regenerate it:
//
//   node packages/native/crates/route-pwa-static/tests/generate-settings-update-vectors.mjs
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import crypto from 'node:crypto';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { electronNodeRelaunch } from '../../../../../scripts/ledger-native/reference-runtime.mjs';

// Run under Electron's Node, the runtime the product's server runs in: from any other Node this script runs itself
// again there (before it changes HOME and its working directory).
const relaunched = electronNodeRelaunch(fileURLToPath(import.meta.url));
if (relaunched !== null) process.exit(relaunched);

const HOME = '/home/harness';
process.env.HOME = HOME;
process.chdir('/');

const here = path.dirname(fileURLToPath(import.meta.url));
const SERVER_ROOT = path.resolve(here, '../../../../web/server');
const fromServer = (relative) => import(pathToFileURL(path.join(SERVER_ROOT, relative)).href);
const [
  { createSettingsNormalizationRuntime },
  { createSettingsHelpers },
  { createSettingsRuntime },
  { createProjectIconStore },
  { createProjectDirectoryRuntime },
  { normalizeOptionalPath, normalizeTunnelMode, normalizeTunnelProvider },
] = await Promise.all([
  fromServer('lib/opencode/settings-normalization-runtime.js'),
  fromServer('lib/opencode/settings-helpers.js'),
  fromServer('lib/opencode/settings-runtime.js'),
  fromServer('lib/opencode/project-icon-store.js'),
  fromServer('lib/opencode/project-directory-runtime.js'),
  fromServer('lib/tunnels/types.js'),
]);
if (os.homedir() !== HOME) throw new Error(`os.homedir() is ${os.homedir()}, not ${HOME}`);

// project-icons-composition.mjs's TTL constants and stand-ins.
const TTL = Object.freeze({
  tunnelBootstrapTtlDefaultMs: 30 * 60 * 1000,
  tunnelBootstrapTtlMinMs: 60 * 1000,
  tunnelBootstrapTtlMaxMs: 24 * 60 * 60 * 1000,
  tunnelSessionTtlDefaultMs: 8 * 60 * 60 * 1000,
  tunnelSessionTtlMinMs: 5 * 60 * 1000,
  tunnelSessionTtlMaxMs: 30 * 24 * 60 * 60 * 1000,
});
const offPath = (name) => () => { throw new Error(`harness: ${name} is off the project icon routes' path`); };

const normalization = createSettingsNormalizationRuntime({ os, homeDirectory: HOME, path, processLike: process, ...TTL });
const helpers = createSettingsHelpers({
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

const persistRuntime = (dataRoot) => {
  const projectIconStore = createProjectIconStore({ fsPromises: fs.promises, path, crypto, dataDirectory: dataRoot });
  let readSettingsFromDiskMigrated = null;
  const projectDirectoryRuntime = createProjectDirectoryRuntime({
    fsPromises: fs.promises,
    path,
    normalizeDirectoryPath: normalization.normalizeDirectoryPath,
    getReadSettingsFromDiskMigrated: () => readSettingsFromDiskMigrated,
    sanitizeProjects: normalization.sanitizeProjects,
    getDefaultDirectory: () => HOME,
  });
  const runtime = createSettingsRuntime({
    fsPromises: fs.promises,
    path,
    crypto,
    SETTINGS_FILE_PATH: path.join(dataRoot, 'settings.json'),
    sanitizeProjects: normalization.sanitizeProjects,
    sanitizeSettingsUpdate: helpers.sanitizeSettingsUpdate,
    mergePersistedSettings: helpers.mergePersistedSettings,
    normalizeSettingsPaths: normalization.normalizeSettingsPaths,
    normalizeStringArray: normalization.normalizeStringArray,
    formatSettingsResponse: helpers.formatSettingsResponse,
    resolveDirectoryCandidate: (...args) => projectDirectoryRuntime.resolveDirectoryCandidate(...args),
    normalizeManagedRemoteTunnelHostname: normalization.normalizeManagedRemoteTunnelHostname,
    normalizeManagedRemoteTunnelPresets: normalization.normalizeManagedRemoteTunnelPresets,
    normalizeManagedRemoteTunnelPresetTokens: normalization.normalizeManagedRemoteTunnelPresetTokens,
    syncManagedRemoteTunnelConfigWithPresets: offPath('syncManagedRemoteTunnelConfigWithPresets'),
    upsertManagedRemoteTunnelToken: offPath('upsertManagedRemoteTunnelToken'),
    projectIconStore,
  });
  readSettingsFromDiskMigrated = (...args) => runtime.readSettingsFromDiskMigrated(...args);
  return runtime;
};

/** JSON, with `undefined` (members and elements) and -0 written out. */
const describe = (value) => {
  if (value === undefined) return 'undefined';
  if (value === null) return 'null';
  if (typeof value === 'number') return Object.is(value, -0) ? '-0' : String(value);
  if (typeof value === 'boolean') return String(value);
  if (typeof value === 'string') return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map(describe).join(',')}]`;
  return `{${Object.keys(value).map((key) => `${JSON.stringify(key)}:${describe(value[key])}`).join(',')}}`;
};
const digest = (text) => (text.length > 16384
  ? `sha1:${crypto.createHash('sha1').update(text).digest('hex')}:${text.length}`
  : text);
const compact = (text) => text.replace(/([A-Za-z])\1{99,}/g, (run, letter) => `@@${letter}*${run.length}@@`);
const outcome = (run) => {
  try {
    const value = run();
    return { json: digest(JSON.stringify(value)), describe: digest(describe(value)) };
  } catch (error) {
    return { throws: error.message };
  }
};

// ---------------------------------------------------------------- the sanitize cases
// A case is [name, payload]: an object (written with JSON.stringify) or a JSON text (for -0 and exact numbers).
const lone = '\ud800';
const emoji = '\u{1F600}';
const longText = (unit, length) => unit.repeat(length);
const sixtyThree = longText('a', 63);
const ws = ' \t\n\u00a0\u3000\ufeff\u2028\u2029\u000b\u000c';
const fields = (keys, value) => Object.fromEntries(keys.map((key) => [key, value]));

const BOOLEAN_KEYS = [
  'useSystemTheme', 'desktopLanAccessEnabled', 'desktopKeepAwakeEnabled', 'agentBrowserControlEnabled', 'showReasoningTraces',
  'showTextJustificationActivity', 'showDeletionDialog', 'nativeNotificationsEnabled', 'notifyOnSubtasks', 'notifyOnCompletion',
  'notifyOnPlanReady', 'notifyOnError', 'notifyOnQuestion', 'notifyOnPermission', 'summarizeLastMessage', 'usageAutoRefresh',
  'usageShowPredValues', 'autoDeleteEnabled', 'sessionRetentionArchivedOnly', 'defaultPlanMode', 'queueModeEnabled',
  'autoCreateWorktree', 'gitmojiEnabled', 'defaultFileViewerPreview', 'inputSpellcheckEnabled', 'showToolFileIcons',
  'showExpandedBashTools', 'showExpandedEditTools', 'stickyUserHeader', 'showSplitAssistantMessageActions',
  'directoryShowHidden', 'filesViewShowGitignored', 'reportUsage', 'responseStyleEnabled',
];
const NUMBER_KEYS = [
  'summaryThreshold', 'summaryLength', 'maxLastMessageLength', 'usageRefreshIntervalMs', 'autoDeleteAfterDays',
  'tunnelBootstrapTtlMs', 'tunnelSessionTtlMs', 'fontSize', 'chatWidth', 'terminalFontSize', 'padding', 'cornerRadius',
  'inputBarOffset', 'messageLimit', 'sttSilenceThresholdDb', 'sttSilenceHoldMs', 'themeCatalogVersion',
  'favoriteModelsUpdatedAt', 'hiddenModelsUpdatedAt',
];
const TEXT_KEYS = [
  'themeId', 'lightThemeId', 'darkThemeId', 'splashBgLight', 'splashFgLight', 'splashBgDark', 'splashFgDark',
  'lastDirectory', 'homeDirectory', 'opencodeBinary', 'activeProjectId', 'uiFont', 'monoFont', 'markdownDisplayMode',
  'githubClientId', 'githubScopes', 'defaultModel', 'defaultVariant', 'defaultAgent', 'defaultGitIdentityId', 'zenModel',
  'gitProviderId', 'gitModelId', 'openInAppId', 'managedRemoteTunnelSelectedPresetId', 'managedRemoteTunnelToken',
  'pwaAppName', 'globalBehaviorPrompt', 'responseStyleCustomInstructions', 'sttServerUrl', 'sttModel', 'wasmSttModel',
  'sttLanguage', 'tunnelProvider', 'tunnelMode',
];
const MODE_FIELDS = {
  themeVariant: ['light', 'dark'],
  notificationMode: ['always', 'hidden-only'],
  usageDisplayMode: ['usage', 'remaining'],
  sessionRetentionAction: ['archive', 'delete'],
  tunnelMode: ['quick', 'managed-remote', 'managed-local'],
  pwaOrientation: ['system', 'portrait', 'landscape'],
  mobileKeyboardMode: ['native', 'resize-content'],
  toolCallExpansion: ['collapsed', 'activity', 'detailed', 'changes'],
  timeFormatPreference: ['auto', '12h', '24h'],
  weekStartPreference: ['auto', 'sunday', 'monday'],
  chatRenderMode: ['sorted', 'live'],
  messageStreamTransport: ['auto', 'ws', 'sse'],
  activityRenderMode: ['collapsed', 'summary'],
  mermaidRenderingMode: ['svg', 'ascii'],
  userMessageRenderingMode: ['markdown', 'plain'],
  diffLayoutPreference: ['dynamic', 'inline', 'side-by-side'],
  diffViewMode: ['single', 'stacked'],
  gitChangesViewMode: ['flat', 'tree'],
  sttProvider: ['browser', 'server', 'macos', 'wasm'],
  responseStylePreset: ['actions', 'concise', 'detailed', 'mentor', 'pushback', 'noFiller', 'matchEnergy', 'warmPeer', 'custom'],
  tunnelProvider: ['cloudflare'],
};

const sanitizeCases = [
  ['not an object: null', null],
  ['not an object: string', 'text'],
  ['not an object: number', 5],
  ['not an object: true', true],
  ['an array', [1, 2]],
  ['an empty object', {}],
  ['unknown keys only', { nothing: 1, __proto__x: 2 }],
  ['a __proto__ member', '{"__proto__":{"themeId":"x"},"themeId":"kept"}'],
  ['booleans true', fields(BOOLEAN_KEYS, true)],
  ['booleans false', fields(BOOLEAN_KEYS, false)],
  ['booleans as strings', fields(BOOLEAN_KEYS, 'true')],
  ['booleans as numbers', fields(BOOLEAN_KEYS, 1)],
  ['numbers zero', fields(NUMBER_KEYS, 0)],
  ['numbers negative zero', `{${NUMBER_KEYS.map((key) => `"${key}":-0`).join(',')}}`],
  ['numbers small negative', fields(NUMBER_KEYS, -0.3)],
  ['numbers negative', fields(NUMBER_KEYS, -12345.5)],
  ['numbers half', fields(NUMBER_KEYS, 2.5)],
  ['numbers minus half', fields(NUMBER_KEYS, -2.5)],
  ['numbers fractional', fields(NUMBER_KEYS, 47.49999999999999)],
  ['numbers mid', fields(NUMBER_KEYS, 777.5)],
  ['numbers large', fields(NUMBER_KEYS, 1e300)],
  ['numbers very negative', fields(NUMBER_KEYS, -1e300)],
  ['numbers above safe', `{${NUMBER_KEYS.map((key) => `"${key}":9007199254740993`).join(',')}}`],
  ['numbers at safe', `{${NUMBER_KEYS.map((key) => `"${key}":9007199254740991`).join(',')}}`],
  ['numbers tiny', fields(NUMBER_KEYS, 5e-324)],
  ['numbers in range', {
    summaryThreshold: 12.4, summaryLength: 99.5, maxLastMessageLength: 250, usageRefreshIntervalMs: 61234.5,
    autoDeleteAfterDays: 30.5, tunnelBootstrapTtlMs: 120000.4, tunnelSessionTtlMs: 600000.5, fontSize: 99.5, chatWidth: 1000,
    terminalFontSize: 13.5, padding: 120.49, cornerRadius: 7.5, inputBarOffset: 33.3, messageLimit: 200.5,
    sttSilenceThresholdDb: -45.25, sttSilenceHoldMs: 1500.75, themeCatalogVersion: 3, favoriteModelsUpdatedAt: 1700000000000,
    hiddenModelsUpdatedAt: 1.5,
  }],
  ['chat widths', { chatWidth: 655 }],
  ['chat width rounding up', { chatWidth: 1399.99 }],
  ['chat width at step half', { chatWidth: 648 }],
  ['numbers as strings', fields(NUMBER_KEYS, '12')],
  ['numbers as null', fields(NUMBER_KEYS, null)],
  ['texts plain', fields(TEXT_KEYS, 'value')],
  ['texts padded', fields(TEXT_KEYS, `${ws}value${ws}`)],
  ['texts empty', fields(TEXT_KEYS, '')],
  ['texts white space only', fields(TEXT_KEYS, ws)],
  ['texts as numbers', fields(TEXT_KEYS, 7)],
  ['texts as null', fields(TEXT_KEYS, null)],
  ['texts with a lone surrogate', fields(TEXT_KEYS, ` a${lone}b `)],
  ['texts as arrays', fields(TEXT_KEYS, ['a'])],
  ...Object.entries(MODE_FIELDS).flatMap(([key, values]) => [
    ...values.map((value) => [`mode ${key} ${value} padded`, { [key]: `${ws}${value} ` }]),
    [`mode ${key} upper case`, { [key]: values[0].toUpperCase() }],
    [`mode ${key} unknown`, { [key]: 'other' }],
    [`mode ${key} empty`, { [key]: '' }],
    [`mode ${key} not a string`, { [key]: 1 }],
  ]),
  ['modes exact', Object.fromEntries(Object.entries(MODE_FIELDS).map(([key, values]) => [key, values[values.length - 1]]))],
  ['tunnel mode unicode lower case', { tunnelMode: 'QUİCK', tunnelProvider: 'CLOUDFLARE' }],
  ['tunnel mode lower cases', { tunnelMode: ' Managed-Remote ', tunnelProvider: ' Cloud ' }],
  ['last directory empty kept', { lastDirectory: '' }],
  ['last directory blank dropped', { lastDirectory: '   ' }],
  ['paths with tilde', {
    lastDirectory: '~', homeDirectory: ' ~/projects/../work ', opencodeBinary: '~\\bin\\opencode',
  }],
  ['paths relative and absolute', {
    lastDirectory: 'relative/dir ', homeDirectory: '/abs//dir/', opencodeBinary: '  ',
  }],
  ['tilde forms', { lastDirectory: '~user/x', homeDirectory: '~/', opencodeBinary: '~' }],
  ['directory arrays', {
    approvedDirectories: ['~/a', ' /b ', '', '   ', 5, null, '/b', '~/a', 'rel', '~'],
    pinnedDirectories: ['/x', '/x', '~/y', ' ', {}, '/z/'],
    securityScopedBookmarks: ['bm1', '', 'bm1', 3, ' bm2 '],
    usageDropdownProviders: ['openai', 'openai', '', 'anthropic', null],
  }],
  ['directory arrays not arrays', {
    approvedDirectories: '/a', pinnedDirectories: { 0: '/x' }, securityScopedBookmarks: null, usageDropdownProviders: 'x',
  }],
  ['directory arrays empty', { approvedDirectories: [], pinnedDirectories: [], securityScopedBookmarks: [], usageDropdownProviders: [] }],
  ['projects', {
    projects: [
      { id: ' p1 ', path: ' ~/code/one/ ', label: ' One ', icon: ' i ', iconBackground: ' #ABCDEF ', color: ' red ', addedAt: 5, lastOpenedAt: 6.5, sidebarCollapsed: true },
      { id: 'p2', path: '/code/two', iconBackground: null, iconImage: null, addedAt: -1, lastOpenedAt: '7' },
      { id: 'p3', path: '/code/three', iconImage: { mime: ' image/png ', updatedAt: 1700000000000.6, source: 'custom' }, iconBackground: '#abcd' },
      { id: 'p4', path: '/code/four', iconImage: { mime: 'image/png', updatedAt: 0.4, source: 'auto' } },
      { id: 'p5', path: '/code/five', iconImage: { mime: 'image/png', updatedAt: 9, source: 'other' }, sidebarCollapsed: 'yes' },
      { id: 'p1', path: '/code/dup-id' },
      { id: 'p6', path: '/code/two' },
      { id: '', path: '/code/no-id' },
      { id: 'p7', path: '   ' },
      { id: 'p8', path: 'relative' },
      null, 'text', [1],
      { id: 'p9', path: '/code/nine', iconImage: ['x'], iconBackground: 'blue' },
    ],
  }],
  ['projects not an array', { projects: { id: 'p', path: '/x' } }],
  ['projects empty', { projects: [] }],
  ['active project id', { activeProjectId: ' p1 ' }],
  ['notification templates', {
    notificationTemplates: {
      completion: { title: 'T', message: 'M', extra: 1 },
      planReady: { title: '', message: '' },
      error: { title: 'only title' },
      question: null,
      permission: 'text',
      subtask: { title: 5, message: 'm' },
      unknown: { title: 't', message: 'm' },
    },
  }],
  ['notification templates none valid', { notificationTemplates: { completion: {} } }],
  ['notification templates an array', { notificationTemplates: [{ title: 't', message: 'm' }] }],
  ['notification templates not an object', { notificationTemplates: 'x' }],
  ['tunnel bootstrap null', { tunnelBootstrapTtlMs: null, managedLocalTunnelConfigPath: null, managedRemoteTunnelToken: null }],
  ['tunnel ttl bounds', { tunnelBootstrapTtlMs: 59999.4, tunnelSessionTtlMs: 2592000000.6 }],
  ['local tunnel config path inside home', { managedLocalTunnelConfigPath: ' ~/cloudflared/config.yml ' }],
  ['local tunnel config path home itself', { managedLocalTunnelConfigPath: '~' }],
  ['local tunnel config path absolute in home', { managedLocalTunnelConfigPath: '/home/harness/x/../y' }],
  ['local tunnel config path tilde slash', { managedLocalTunnelConfigPath: '~/' }],
  ['local tunnel config path blank', { managedLocalTunnelConfigPath: '   ' }],
  ['local tunnel config path outside home', { managedLocalTunnelConfigPath: '/etc/cloudflared.yml' }],
  ['local tunnel config path escaping home', { managedLocalTunnelConfigPath: '~/../other' }],
  ['local tunnel config path home prefix', { managedLocalTunnelConfigPath: '/home/harnessed/x' }],
  ['local tunnel config path relative', { managedLocalTunnelConfigPath: 'home/harness/x' }],
  ['local tunnel config path not a string', { managedLocalTunnelConfigPath: 5 }],
  ['remote tunnel hostnames', { managedRemoteTunnelHostname: ' HTTPS://User:Pw@Tunnel.Example.COM:8443/path?q ' }],
  ['remote tunnel hostname bare', { managedRemoteTunnelHostname: 'Sub.Example.com' }],
  ['remote tunnel hostname invalid', { managedRemoteTunnelHostname: 'http://' }],
  ['remote tunnel hostname blank', { managedRemoteTunnelHostname: '  ' }],
  ['remote tunnel hostname bad scheme', { managedRemoteTunnelHostname: '1x://host' }],
  ['remote tunnel hostname ipv6', { managedRemoteTunnelHostname: 'https://[::1]:80/' }],
  ['remote tunnel hostname file url', { managedRemoteTunnelHostname: 'file:///etc/hosts' }],
  ['remote tunnel hostname not a string', { managedRemoteTunnelHostname: 5 }],
  ['remote tunnel token padded', { managedRemoteTunnelToken: '  tok  ' }],
  ['tunnel presets', {
    managedRemoteTunnelPresets: [
      { id: ' a ', name: ' A ', hostname: 'A.example.com', originPort: 8080 },
      { id: 'b', name: 'B', hostname: 'https://b.example.com', originPort: 80 },
      { id: 'c', name: 'C', hostname: 'c.example.com', originPort: 65536 },
      { id: 'd', name: 'D', hostname: 'd.example.com', originPort: 1024.5 },
      { id: 'e', name: 'E', hostname: 'a.example.com', originPort: 4000 },
      { id: 'a', name: 'dup', hostname: 'f.example.com' },
      { id: 'g', name: '', hostname: 'g.example.com' },
      { id: 'h', name: 'H', hostname: '' },
      { id: 'i', name: 'I', hostname: 'i.example.com', originPort: '3001' },
      { id: 'j', name: 'J', hostname: 'j.example.com', originPort: 65535 },
      null, 'x', [],
    ],
    managedRemoteTunnelPresetTokens: { ' a ': ' t1 ', b: '', c: '  ', 3: 'num', __proto__x: 'p', d: 5, '': 'empty' },
  }],
  ['tunnel presets empty', { managedRemoteTunnelPresets: [], managedRemoteTunnelPresetTokens: {} }],
  ['tunnel presets not arrays', { managedRemoteTunnelPresets: {}, managedRemoteTunnelPresetTokens: ['t'] }],
  ['tunnel preset token __proto__', '{"managedRemoteTunnelPresetTokens":{"__proto__":"t","b":"u"}}'],
  ['selected preset blank', { managedRemoteTunnelSelectedPresetId: '   ' }],
  ['typography sizes', { typographySizes: { markdown: '1rem', code: '', uiHeader: 5, uiLabel: ' x ', meta: 'm', micro: 'mi', other: 'o' } }],
  ['typography sizes none valid', { typographySizes: { markdown: '' } }],
  ['typography sizes an array', { typographySizes: ['1rem'] }],
  ['typography sizes not an object', { typographySizes: '1rem' }],
  ['helper model selection full', { helperModelSelection: { providerID: 'opencode', modelID: 'm-1', variant: 'high', revision: 'r1' } }],
  ['helper model selection no variant', { helperModelSelection: { revision: 'r', modelID: 'm', providerID: 'p' } }],
  ['helper model selection extra key', { helperModelSelection: { providerID: 'p', modelID: 'm', revision: 'r', extra: 1 } }],
  ['helper model selection null variant', { helperModelSelection: { providerID: 'p', modelID: 'm', revision: 'r', variant: null } }],
  ['helper model selection empty variant', { helperModelSelection: { providerID: 'p', modelID: 'm', revision: 'r', variant: '' } }],
  ['helper model selection missing revision', { helperModelSelection: { providerID: 'p', modelID: 'm' } }],
  ['helper model selection with space', { helperModelSelection: { providerID: 'p', modelID: 'm m', revision: 'r' } }],
  ['helper model selection with del', { helperModelSelection: { providerID: 'p', modelID: 'm\u007f', revision: 'r' } }],
  ['helper model selection with nbsp', { helperModelSelection: { providerID: 'p', modelID: 'm\u00a0', revision: 'r' } }],
  ['helper model selection 256', { helperModelSelection: { providerID: longText('p', 256), modelID: 'm', revision: 'r' } }],
  ['helper model selection 257', { helperModelSelection: { providerID: longText('p', 257), modelID: 'm', revision: 'r' } }],
  ['helper model selection an array', { helperModelSelection: ['p'] }],
  ['helper model selection index key', { helperModelSelection: { 0: 'x', providerID: 'p', modelID: 'm', revision: 'r' } }],
  ['helper model selection __proto__ key', '{"helperModelSelection":{"__proto__":{},"providerID":"p","modelID":"m","revision":"r"}}'],
  ['helper model selection not a string', { helperModelSelection: { providerID: 1, modelID: 'm', revision: 'r' } }],
  ['model refs', {
    favoriteModels: [
      { providerID: ' openai ', modelID: ' gpt ' }, { providerID: 'openai', modelID: 'gpt' }, { providerID: 'a/b', modelID: 'c' },
      { providerID: 'a', modelID: 'b/c' }, { providerID: '', modelID: 'x' }, { providerID: 'x' }, null, 'p/m', ['openai', 'gpt'],
      { providerID: 'p', modelID: 'm', extra: true },
    ],
    hiddenModels: [],
    recentModels: 'x',
  }],
  ['model refs over their limits', {
    favoriteModels: Array.from({ length: 70 }, (_, index) => ({ providerID: 'p', modelID: `m${index}` })),
    recentModels: Array.from({ length: 20 }, (_, index) => ({ providerID: 'p', modelID: `m${index % 18}` })),
    hiddenModels: Array.from({ length: 2050 }, (_, index) => ({ providerID: 'p', modelID: `m${index}` })),
  }],
  ['skill catalogs', {
    skillCatalogs: [
      { id: ' c1 ', label: ' L ', source: ' https://x ', subpath: ' sub ', gitIdentityId: ' g ' },
      { id: 'c1', label: 'dup', source: 's' },
      { id: 'c2', label: 'L2', source: 's2', subpath: '  ', gitIdentityId: 5 },
      { id: 'c3', label: '', source: 's' },
      { id: 'c4', label: 'L', source: '' },
      null, 'c5', [],
    ],
  }],
  ['skill catalogs not an array', { skillCatalogs: { id: 'c' } }],
  ['hidden skills', {
    hiddenSkills: [
      { name: ' s1 ', path: ' ~/skills/s1/ ', scope: 'user', source: 'claude' },
      { name: 's2', path: '/skills/s2', scope: 'project', source: 'agents', extra: 1 },
      { name: 's3', path: '/skills/s2', scope: 'user' },
      { name: 's4', path: 'relative/s4', scope: 'other', source: 'opencode' },
      { name: 's5', path: '/skills/s5', scope: 'USER', source: 'other' },
      { name: '', path: '/skills/s6' },
      { name: 's7', path: '  ' },
      { name: 's8', path: '/skills/s8/../s9//' },
      null, 'x',
    ],
  }],
  ['hidden skills not an array', { hiddenSkills: 'x' }],
  ['usage string lists', {
    usageSelectedModels: { openai: ['gpt', '', 5, 'gpt'], empty: [], none: ['', null], notArray: 'gpt', 2: ['two'], 1: ['one'] },
    usageCollapsedFamilies: { anthropic: ['claude'], x: {} },
    usageExpandedFamilies: ['first', ['second'], ['', 'third']],
  }],
  ['usage string lists __proto__', '{"usageSelectedModels":{"__proto__":["x"],"a":["y"]},"usageCollapsedFamilies":{"__proto__":["z"]},"usageExpandedFamilies":{"10":["ten"],"9":["nine"],"b":["bee"]}}'],
  ['usage string lists not objects', { usageSelectedModels: 'x', usageCollapsedFamilies: null, usageExpandedFamilies: 5 }],
  ['usage model groups', {
    usageModelGroups: {
      openai: {
        customGroups: [
          { id: 'g1', label: 'Group 1', models: ['a', 5, 'b', ''], order: 2 },
          { id: `${sixtyThree}${emoji}tail`, label: longText('L', 130), models: 'x', order: '3' },
          { id: 'g3', label: 'G3', models: Array.from({ length: 505 }, (_, index) => `m${index}`), order: -0.5 },
          { id: 5, label: 'bad id' },
          { id: 'g4' },
          null, 'g5', [],
        ],
        modelAssignments: { a: 'g1', b: 5, c: '', 7: 'g3' },
        renamedGroups: { g1: longText('R', 140), g2: null, g3: '' },
      },
      empty: {},
      onlyBad: { customGroups: [{ id: 1 }], modelAssignments: { a: 1 }, renamedGroups: { a: 1 } },
      notObjectConfig: 'text',
      numberConfig: 5,
      arrayConfig: [{ customGroups: [] }],
      assignmentsArray: { modelAssignments: ['g1', 2], renamedGroups: ['r'] },
      assignmentsString: { modelAssignments: 'x', renamedGroups: 'y', customGroups: 'z' },
    },
  }],
  ['usage model groups __proto__ keys', '{"usageModelGroups":{"__proto__":{"customGroups":[{"id":"x","label":"y"}]},"p":{"modelAssignments":{"__proto__":"g","m":"g"},"renamedGroups":{"__proto__":"r"}}}}'],
  ['usage model groups null config', { usageModelGroups: { first: { renamedGroups: { a: 'b' } }, broken: null } }],
  ['usage model groups an array', { usageModelGroups: [{ renamedGroups: { a: 'b' } }] }],
  ['usage model groups array with null', { usageModelGroups: [null] }],
  ['usage model groups not an object', { usageModelGroups: 'x' }],
  ['bounded texts at their limits', {
    sttServerUrl: ` ${longText('u', 2048)} `, sttModel: longText('m', 256), wasmSttModel: longText('w', 256), sttLanguage: longText('l', 64),
    responseStyleCustomInstructions: longText('c', 50000),
  }],
  ['bounded texts over their limits', {
    sttServerUrl: longText('u', 2049), sttModel: longText('m', 257), wasmSttModel: longText('w', 257), sttLanguage: longText('l', 65),
    responseStyleCustomInstructions: longText('c', 50001),
  }],
  ['behavior prompt at the limit', { globalBehaviorPrompt: longText('g', 1024 * 1024) }],
  ['behavior prompt over the limit', { globalBehaviorPrompt: longText('g', 1024 * 1024 + 1) }],
  ['pwa names', { pwaAppName: `${ws}My${ws}${ws}App${ws}` }],
  ['pwa name long', { pwaAppName: `${sixtyThree}${emoji}rest` }],
  ['pwa name blank', { pwaAppName: ws, pwaOrientation: ' sideways ' }],
  ['wide chat for the response', { wideChatLayoutEnabled: true }],
  ['wide chat with a width', { wideChatLayoutEnabled: true, chatWidth: 700 }],
  ['wide chat not true', { wideChatLayoutEnabled: 'true' }],
  ['response token flags', { managedRemoteTunnelToken: ' t ', showReasoningTraces: 'x' }],
  ['response token blank', { managedRemoteTunnelToken: '   ' }],
  ['strings with unicode white space only', fields(['githubClientId', 'defaultModel', 'splashBgDark', 'notificationMode'], '\u2003\u205f\u180e')],
  ['response style preset not exact', { responseStylePreset: ' concise ' }],
  ['a full settings file', {
    themeId: 'flexoki-dark', themeVariant: 'dark', useSystemTheme: true, lightThemeId: 'devryan-default-light', darkThemeId: 'devryan-default-dark',
    themeCatalogVersion: 3, lastDirectory: '/code/one', approvedDirectories: ['/code/one', '/code/two'], securityScopedBookmarks: [],
    projects: [{ id: 'path_L2NvZGUvb25l', path: '/code/one', addedAt: 1, lastOpenedAt: 2 }], activeProjectId: 'path_L2NvZGUvb25l',
    notificationTemplates: { completion: { title: 'Session complete', message: '{session_name} is ready to review' } },
    typographySizes: { markdown: '1rem' }, defaultModel: 'openai/gpt', pwaAppName: 'DevRyan', pwaOrientation: 'portrait',
    mobileKeyboardMode: 'resize-content', chatWidth: 1024, fontSize: 100, managedRemoteTunnelToken: 'secret',
    helperModelSelection: { providerID: 'opencode', modelID: 'deepseek-v4.1-flash', revision: 'default' },
    unknownStoredKey: { nested: true },
  }],
];

const sanitize = sanitizeCases.map(([name, payload]) => {
  const input = typeof payload === 'string' && /^[[{]/.test(payload) ? payload : JSON.stringify(payload);
  const parsed = () => JSON.parse(input);
  return {
    name,
    input: compact(input),
    sanitize: outcome(() => helpers.sanitizeSettingsUpdate(parsed())),
    format: outcome(() => helpers.formatSettingsResponse(parsed())),
  };
});

// ---------------------------------------------------------------- the persist cases
// A case: [name, seed file text or null, changes]. The data folder is fresh for each, so each runs on its own runtime.
const persistCases = [
  ['no file, projects added', null, {
    projects: [
      { id: 'legacy-1', path: '/code/one', label: 'One', addedAt: 1 },
      { id: 'path_L2NvZGUvdHdv', path: '/code/two/', iconBackground: '#FFF' },
    ],
  }],
  ['legacy ids migrated, active id kept through the map', JSON.stringify({
    themeId: 'kept', activeProjectId: 'legacy-2', approvedDirectories: ['/old'], defaultModel: 'stored/model',
    projects: [{ id: 'legacy-1', path: '/code/one' }],
  }), {
    projects: [{ id: 'legacy-1', path: '/code/one' }, { id: 'legacy-2', path: '/code/two' }],
    activeProjectId: 'legacy-2',
    defaultModel: '   ',
  }],
  ['active id not found switches to the first', JSON.stringify({ activeProjectId: 'gone', projects: [] }), {
    projects: [{ id: 'path_L2NvZGUvb25l', path: '/code/one' }],
  }],
  ['projects removed clears the active id', JSON.stringify({
    activeProjectId: 'path_L2NvZGUvb25l', projects: [{ id: 'path_L2NvZGUvb25l', path: '/code/one' }], lastDirectory: '/code/one',
  }), { projects: [], lastDirectory: '' }],
  ['stored paths normalized', JSON.stringify({
    lastDirectory: ' ~/code ', homeDirectory: '~', approvedDirectories: ['~/a', '~/a', ' /b '], pinnedDirectories: ['~/p'],
    projects: [{ id: 'x', path: '~/code/x/' }], wideChatLayoutEnabled: true, typographySizes: { markdown: 'a', code: 'b' },
    notificationTemplates: { error: { title: 'E', message: 'M' } },
  }), { typographySizes: { code: 'c' }, notificationTemplates: { question: { title: 'Q', message: 'M' } } }],
  ['chat width drops the wide chat flag', JSON.stringify({ wideChatLayoutEnabled: true, chatWidth: 800 }), { chatWidth: 1100 }],
  ['an invalid file is replaced', '{ not json', { themeId: 'new' }],
  ['a file holding an array', '[1,2]', { themeId: 'new' }],
  ['a file holding null', 'null', { useSystemTheme: false }],
  ['changes not an object', JSON.stringify({ themeId: 'kept' }), 'text'],
  ['changes with undefined members', JSON.stringify({ defaultModel: 'a/b', zenModel: 'z', pwaAppName: 'Old' }), {
    defaultModel: '', zenModel: ' ', pwaAppName: '  ', managedRemoteTunnelSelectedPresetId: '',
  }],
  ['tunnel presets reach the sync stand-in', null, { managedRemoteTunnelPresets: [] }],
  ['tunnel tokens without presets', JSON.stringify({ managedRemoteTunnelPresets: [{ id: 'other', name: 'O', hostname: 'o.example.com', originPort: 3000 }] }), {
    managedRemoteTunnelPresetTokens: { a: 't' },
  }],
  ['tunnel tokens reach the upsert stand-in', JSON.stringify({ managedRemoteTunnelPresets: [{ id: 'a', name: 'A', hostname: 'a.example.com', originPort: 3000 }] }), {
    managedRemoteTunnelPresetTokens: { a: 't' },
  }],
  ['tunnel tokens with stored presets not an array', JSON.stringify({ managedRemoteTunnelPresets: { a: 1 } }), {
    managedRemoteTunnelPresetTokens: { a: 't' },
  }],
  ['tunnel tokens with a null stored preset', JSON.stringify({ managedRemoteTunnelPresets: [null] }), {
    managedRemoteTunnelPresetTokens: { a: 't' },
  }],
  ['a config path outside home throws before the write', JSON.stringify({ themeId: 'kept' }), { managedLocalTunnelConfigPath: '/etc/x' }],
  ['a stored config path outside home throws after the write', JSON.stringify({ managedLocalTunnelConfigPath: '/etc/x' }), { themeId: 'new' }],
  ['the response leaves the token out', JSON.stringify({ managedRemoteTunnelToken: 'secret' }), { managedRemoteTunnelToken: ' new ' }],
];

const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'settings-update-vectors-'));
const persist = [];
const log = console.log;
const warn = console.warn;
try {
  console.log = () => {};
  console.warn = () => {};
  for (const [index, [name, seed, changes]] of persistCases.entries()) {
    const dataRoot = path.join(scratch, String(index));
    fs.mkdirSync(dataRoot);
    const settingsPath = path.join(dataRoot, 'settings.json');
    if (seed !== null) fs.writeFileSync(settingsPath, seed);
    const runtime = persistRuntime(dataRoot);
    let answer;
    try {
      const value = await runtime.persistSettings(changes);
      answer = { json: digest(JSON.stringify(value)), describe: digest(describe(value)) };
    } catch (error) {
      answer = { throws: error.message };
    }
    const file = fs.existsSync(settingsPath) ? fs.readFileSync(settingsPath, 'utf8') : null;
    persist.push({ name, seed, changes: JSON.stringify(changes), answer, file });
  }
} finally {
  console.log = log;
  console.warn = warn;
  fs.rmSync(scratch, { recursive: true, force: true });
}

const out = path.join(here, 'settings-update-vectors.json');
fs.writeFileSync(out, `${JSON.stringify({ home: HOME, cwd: '/', sanitize, persist }, null, 1)}\n`);
log(`${sanitize.length} sanitize cases, ${persist.length} persist cases -> ${path.relative(process.cwd(), out)}`);
