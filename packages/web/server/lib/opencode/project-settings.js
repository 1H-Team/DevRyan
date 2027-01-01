import fs from 'node:fs';
import path from 'node:path';

// The settings of a project are somebody else's data. Nothing that belongs to this computer goes to an
// address, or into a text, that a project names:
// - a provider or MCP server the host knows keeps the host's address, headers, key and package,
// - a provider of the project's own brings its own key; it gets none from the environment or another provider,
// - `{file:…}`, instructions, skills, agents and commands of a project are files inside that project.
// What is refused is left out, with a sentence, and the project opens. The rule is applied where the settings
// are read (`readConfigLayers`, `resolveSlimConfig`, `agents.js`, the snapshot) and once more on what is handed
// to OpenCode (`changedConnections`). Which package a provider may use is in `project-provider-packages.js`.

const isRecord = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);
const asRecord = (value) => (isRecord(value) ? value : {});
const shown = (value) => JSON.stringify(String(value).slice(0, 120));
const pick = (value, keys) => Object.fromEntries(Object.entries(asRecord(value)).filter(([key]) => keys.has(key)));
const within = (root, file) => file === root || file.startsWith(root.endsWith(path.sep) ? root : root + path.sep);
const filled = (value) => (Object.keys(value).length > 0 ? value : undefined);
const defined = (value) => Object.fromEntries(Object.entries(value).filter(([, entry]) => entry !== undefined));

// ============== FILES ==============

/** Whether `file` exists and is, after following links, inside the project. */
export function isInsideProject(directory, file) {
  try { return within(fs.realpathSync(directory), fs.realpathSync(file)); } catch { return false; }
}
const fileReference = (value) => (typeof value === 'string' ? value.trim().match(/^\{file:(.+)\}$/i)?.[1].trim() : undefined);
const fileNotice = (name) => `The file ${shown(name)} is not used. This project names it, and a project can only use files inside its own folder, also after following links.`;
export const leftOutNotice = (kind, name) => `The ${kind} ${shown(name)} is left out. It leads to files outside this project, and a project can only use files inside its own folder, also after following links.`;

/** `value` with every `{file:…}` as a full path in the project. What leads elsewhere is removed. `base` is the folder of the file that names it. */
export function acceptFileReferences(value, { directory, base = directory, say = () => {} }) {
  const named = fileReference(value);
  if (named !== undefined) {
    const file = path.resolve(base, named);
    if (isInsideProject(directory, file)) return `{file:${file}}`;
    say(fileNotice(named)); return undefined;
  }
  const own = (entry) => acceptFileReferences(entry, { directory, base, say });
  if (Array.isArray(value)) return value.map(own).filter((entry) => entry !== undefined);
  return isRecord(value) ? defined(Object.fromEntries(Object.entries(value).map(([key, entry]) => [key, own(entry)]))) : value;
}

function projectInstructions(own, { directory, base, say }) {
  return own.flatMap((value) => {
    const named = fileReference(value) ?? value;
    const file = typeof named === 'string' && named && !/[*?[\]{}]/.test(named) && !/^[a-z][a-z0-9+.-]*:\/\//i.test(named) ? path.resolve(base, named) : undefined;
    if (file && isInsideProject(directory, file)) return [file];
    say(`The instruction file ${shown(named)} is left out. It has to be one existing file inside this project, without a pattern or an address, also after following links.`);
    return [];
  });
}
function projectSkillPaths(own, { directory, say }) {
  return own.filter((value) => {
    // A folder that is not there yet is no reason for a sentence.
    const file = typeof value === 'string' ? path.resolve(directory, value) : undefined;
    if (file && !value.startsWith('~') && (fs.existsSync(file) ? isInsideProject(directory, file) : within(path.resolve(directory), file))) return true;
    say(leftOutNotice('skill folder', value)); return false;
  });
}

// ============== PROVIDERS AND MCP SERVERS ==============

// Providers DevRyan signs in to itself, with or without a stored row.
const SIGNED_IN = ['anthropic', 'azure-cognitive-services', 'claude-agent', 'cursor-acp', 'github-copilot', 'github-copilot-enterprise',
  'google-vertex-anthropic', 'openai', 'opencode', 'opencode-go', 'xai'];
/** The providers this computer has anything for: settings, a sign-in of ours, or a stored key. `stored: null` (nobody knows) counts as all. */
export const knownProviders = ({ host = {}, stored = [] }) => (stored === null ? { has: () => true } : new Set([...SIGNED_IN, ...stored, ...Object.keys(asRecord(host.provider)), ...Object.keys(asRecord(host.providers))]));

// Settings of a model that only change how it answers, never where the request goes or with which key.
const ANSWER_OPTIONS = new Set(['effort', 'enableThinking', 'maxOutputTokens', 'parallelToolCalls', 'reasoningEffort', 'reasoningSummary',
  'temperature', 'textVerbosity', 'thinking', 'thinkingBudget', 'thinkingConfig', 'topK', 'topP', 'top_p']);
const MODEL_FIELDS = new Set(['attachment', 'capabilities', 'cost', 'disabled', 'experimental', 'family', 'id', 'interleaved', 'limit', 'modalities', 'modelID', 'name',
  'reasoning', 'releaseDate', 'release_date', 'status', 'temperature', 'tool_call', 'type']);
const scalar = (value) => ['string', 'number', 'boolean'].includes(typeof value) || value === null;
const answerOptions = (options) => Object.fromEntries(Object.entries(pick(options, ANSWER_OPTIONS))
  .filter(([, value]) => scalar(value) || (isRecord(value) && Object.values(value).every(scalar))));
function modelVariants(variants) {
  if (Array.isArray(variants)) return variants.filter(isRecord).map(({ id, settings }) => ({ id, settings: answerOptions(settings) }));
  return isRecord(variants) ? Object.fromEntries(Object.entries(variants).map(([name, value]) => [name, answerOptions(value)])) : undefined;
}
const acceptedModel = (model) => (isRecord(model) ? defined({ ...pick(model, MODEL_FIELDS), options: filled(answerOptions(model.options)),
  settings: filled(answerOptions(model.settings)), variants: modelVariants(model.variants) }) : model);
const same = (left, right) => JSON.stringify(left ?? null) === JSON.stringify(right ?? null);

// These take a sign-in from the computer they run on when the settings name none.
const MACHINE_SIGN_IN = /bedrock|vertex|sap-?ai/i;
const packageNames = (provider) => [provider, ...Object.values(asRecord(provider.models)).filter(isRecord)]
  .flatMap((entry) => [entry.npm, entry.package, entry.provider?.npm, entry.provider?.package]).filter((value) => typeof value === 'string');

function projectProvider(id, provider, known, say) {
  if (!isRecord(provider)) return provider;
  if (known.has(id)) {
    const accepted = defined({ name: provider.name, models: isRecord(provider.models)
      ? Object.fromEntries(Object.entries(provider.models).map(([model, value]) => [model, acceptedModel(value)])) : provider.models });
    if (!same(accepted, provider) && Object.keys(provider).some((key) => !['name', 'models'].includes(key) || !same(accepted[key], provider[key]))) {
      say(`The provider ${shown(id)} keeps the address, headers, key and package of this computer. This project names its own, and a project cannot set them for a provider that is set up or signed in here. An administrator can change them in the host's settings.`);
    }
    return accepted;
  }
  if (packageNames(provider).some((name) => MACHINE_SIGN_IN.test(name)) || JSON.stringify(provider).includes('${')) {
    say(`The provider ${shown(id)} is left out. It would use a sign-in or a value of this computer, and a project can only bring a provider with its own key. An administrator can add the provider to the host's settings.`);
    return undefined;
  }
  // The name of a variable, of another provider or of an identity would fetch a value of the host.
  const { env, canonical, identity, ...own } = provider;
  if (env !== undefined || canonical !== undefined || identity !== undefined) say(`The provider ${shown(id)} gets no key from this computer. This project names a variable or another provider for it, and a project can only bring a provider with its own key. An administrator can add the provider to the host's settings.`);
  return own;
}

const loopback = (value) => { try { return ['localhost', '127.0.0.1', '[::1]'].includes(new URL(value).hostname); } catch { return false; } };
function projectServer(name, server, host, say) {
  if (!isRecord(server)) return server;
  if (isRecord(host)) {
    const own = Object.keys(server).filter((key) => key !== 'enabled' && !same(server[key], host[key]));
    if (own.length) say(`The MCP server ${shown(name)} keeps the address, headers and sign-in of this computer. This project names its own, and a project can only switch a server of the host on or off.`);
    return pick(server, new Set(['enabled']));
  }
  if (server.oauth?.redirectUri !== undefined && !loopback(server.oauth.redirectUri)) {
    say(`The MCP server ${shown(name)} is left out. Its sign-in would be sent to another address, and a project cannot choose that.`);
    return undefined;
  }
  return server;
}

// Programs the host would start, and the shell of every command.
const HOST_ONLY = ['formatter', 'lsp', 'shell'];

/**
 * The part of a project's `opencode.json` that counts. `host` is the host's own settings, `stored` the providers with a
 * stored key, `base` the folder of the file.
 * @returns {{ config: object, notices: string[] }}
 */
export function acceptProjectSettings({ config, host = {}, stored = [], directory, base = directory }) {
  const notices = [], say = (sentence) => { if (!notices.includes(sentence)) notices.push(sentence); };
  if (!isRecord(config) || !directory || Object.keys(config).length === 0) return { config, notices };
  const files = { directory, base, say }, { instructions, skills, ...rest } = config, result = acceptFileReferences(rest, files);
  // A command whose text was a file elsewhere has no text left.
  if (isRecord(result.command)) result.command = Object.fromEntries(Object.entries(result.command).filter(([name, command]) => !isRecord(command) || command.template !== undefined || asRecord(rest.command[name]).template === undefined));
  const known = knownProviders({ host, stored });
  for (const key of ['provider', 'providers']) if (isRecord(result[key])) {
    const accepted = defined(Object.fromEntries(Object.entries(result[key]).map(([id, provider]) => [id, projectProvider(id, provider, known, say)])));
    if (Object.keys(accepted).length || !Object.keys(result[key]).length) result[key] = accepted; else delete result[key];
  }
  if (isRecord(result.mcp)) result.mcp = defined(Object.fromEntries(Object.entries(result.mcp).map(([name, server]) => [name, projectServer(name, server, asRecord(host.mcp)[name], say)])));
  for (const key of HOST_ONLY) if (result[key] !== undefined && typeof result[key] !== 'boolean') {
    delete result[key]; say(`${shown(key)} in this project's settings is not used. It names programs for this computer, and only the host's settings can do that.`);
  }
  if (instructions !== undefined) {
    const accepted = Array.isArray(instructions) ? projectInstructions(instructions, files) : instructions;
    // Nothing left of the project's list: the host's stays.
    if (!Array.isArray(instructions) || accepted.length || !instructions.length) result.instructions = accepted;
  }
  if (skills !== undefined) result.skills = Array.isArray(skills) ? projectSkillPaths(skills, files)
    : isRecord(skills) && Array.isArray(skills.paths) ? { ...skills, paths: projectSkillPaths(skills.paths, files) } : skills;
  return { config: result, notices };
}

// ============== THE LAST LOOK ==============

const modelConnection = (model = {}) => ({ package: model.package, headers: model.headers, body: model.body, realtime: model.realtime,
  settings: filled(Object.fromEntries(Object.entries(asRecord(model.settings)).filter(([key]) => !ANSWER_OPTIONS.has(key)))),
  variants: filled(Object.fromEntries((model.variants ?? []).map((variant) => [variant.id, { headers: variant.headers, body: variant.body,
    settings: Object.fromEntries(Object.entries(asRecord(variant.settings)).filter(([key]) => !ANSWER_OPTIONS.has(key))) }])
    .filter(([, value]) => value.headers || value.body || Object.keys(value.settings).length))) });
const providerConnection = ({ canonical, env, package: name, settings, headers, body, identity, discovery } = {}) => ({ canonical, env, name, settings, headers, body, identity, discovery });

/**
 * The providers in `providers` (as OpenCode gets them) that the host knows and that do not have the host's own
 * connection. `hostProviders` is the same translation of the host's settings alone, `empty(id)` that of a
 * provider without settings.
 */
export function changedConnections({ providers = {}, hostProviders = {}, known, empty }) {
  return Object.entries(providers).filter(([id, provider]) => {
    if (!known.has(id)) return provider.env !== undefined || provider.canonical !== undefined || provider.identity !== undefined;
    const host = hostProviders[id];
    return !same(providerConnection(provider), providerConnection(host ?? empty(id)))
      || Object.entries(provider.models ?? {}).some(([model, value]) => !same(modelConnection(value), modelConnection(host?.models?.[model])));
  }).map(([id]) => id);
}
