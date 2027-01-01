import fs from 'fs';
import path from 'path';
import os from 'os';
import yaml from 'yaml';
import { writeFileAtomicSync } from '@devryan/harness-runtime/lib/atomic-file.js';
import { InvalidJsoncError, isInvalidJsoncError, parseConfigJsonc, removeJsoncKeyPaths } from './jsonc-config.js';
import { acceptProviderPackages, namedProviderPackages } from './project-provider-packages.js';
import { acceptProjectSettings } from './project-settings.js';
import { selectedRuntimeBundle, getRuntimeHome } from './runtime-host/runtime-bundle-binding.js';

// ============== PATH CONSTANTS ==============

const OPENCODE_CONFIG_DIR = selectedRuntimeBundle?.descriptor.launch.opencodeConfigDirectory ?? path.join(os.homedir(), '.config', 'opencode');
const AGENT_DIR = path.join(OPENCODE_CONFIG_DIR, 'agents');
const COMMAND_DIR = path.join(OPENCODE_CONFIG_DIR, 'commands');
const SKILL_DIR = path.join(OPENCODE_CONFIG_DIR, 'skills');
const CONFIG_FILE = path.join(OPENCODE_CONFIG_DIR, 'config.json');
const CUSTOM_CONFIG_FILE = process.env.OPENCODE_CONFIG
  ? path.resolve(process.env.OPENCODE_CONFIG)
  : null;
const PROMPT_FILE_PATTERN = /^\{file:(.+)\}$/i;

// ============== SCOPE TYPE CONSTANTS ==============

const AGENT_SCOPE = {
  USER: 'user',
  PROJECT: 'project',
  PACKAGED: 'packaged'
};

const COMMAND_SCOPE = {
  USER: 'user',
  PROJECT: 'project'
};

const SKILL_SCOPE = {
  USER: 'user',
  PROJECT: 'project'
};

// ============== SKILL SOURCE ALLOW-LIST ==============

// DevRyan intentionally excludes the `claude` skill source (~/.claude/skills and
// project .claude/skills). External skill roots that are still scanned live here;
// to re-enable a source, add it back in both places below.
const ALLOWED_EXTERNAL_SKILL_ROOTS = [
  { dirName: '.agents', source: 'agents' },
  // { dirName: '.claude', source: 'claude' },  // excluded in DevRyan
];

const ALLOWED_SKILL_SOURCES = new Set(['opencode', 'agents']);

const isAllowedSkillSource = (source) => ALLOWED_SKILL_SOURCES.has(source);

// ============== DIRECTORY OPERATIONS ==============

function ensureDirs() {
  if (!fs.existsSync(OPENCODE_CONFIG_DIR)) {
    fs.mkdirSync(OPENCODE_CONFIG_DIR, { recursive: true });
  }
  if (!fs.existsSync(AGENT_DIR)) {
    fs.mkdirSync(AGENT_DIR, { recursive: true });
  }
  if (!fs.existsSync(COMMAND_DIR)) {
    fs.mkdirSync(COMMAND_DIR, { recursive: true });
  }
  if (!fs.existsSync(SKILL_DIR)) {
    fs.mkdirSync(SKILL_DIR, { recursive: true });
  }
}

// ============== MARKDOWN FILE OPERATIONS ==============

// A start reads the same agent and skill files again for every project. The key is
// the text itself, so a changed file is parsed anew; each caller gets its own copy.
const parsedFrontmatter = new Map();
function parseFrontmatter(text) {
  let parsed = parsedFrontmatter.get(text);
  if (parsed === undefined) {
    parsed = yaml.parse(text) || {};
    if (parsedFrontmatter.size >= 512) parsedFrontmatter.clear();
    parsedFrontmatter.set(text, parsed);
  }
  return structuredClone(parsed);
}

const MAX_MD_FILE_BYTES = 4 * 1024 * 1024;

function parseMdFile(filePath) {
  const content = readBoundedConfigText(filePath, MAX_MD_FILE_BYTES);
  const match = content.match(/^---\r?\n([\s\S]*?)\r?\n---\r?\n([\s\S]*)$/);

  if (!match) {
    return { frontmatter: {}, body: content.trim() };
  }

  let frontmatter = {};
  try {
    frontmatter = parseFrontmatter(match[1]);
  } catch (error) {
    console.warn(`Failed to parse markdown frontmatter ${filePath}, treating as empty:`, error);
    frontmatter = {};
  }

  const body = match[2].trim();
  return { frontmatter, body };
}

function writeMdFile(filePath, frontmatter, body) {
  try {
    const cleanedFrontmatter = Object.fromEntries(
      Object.entries(frontmatter).filter(([, value]) => value != null)
    );
    const yamlStr = yaml.stringify(cleanedFrontmatter);
    const content = `---\n${yamlStr}---\n\n${body}`;
    // OpenCode watches its agent and command folders, so a rewrite must not
    // expose a half-written file.
    writeFileAtomicSync(filePath, content);
    console.log(`Successfully wrote markdown file: ${filePath}`);
  } catch (error) {
    console.error(`Failed to write markdown file ${filePath}:`, error);
    throw new Error('Failed to write agent markdown file');
  }
}

// ============== CONFIG FILE OPERATIONS ==============

function getProjectConfigCandidates(workingDirectory) {
  if (!workingDirectory) return [];
  return [
    path.join(workingDirectory, 'opencode.json'),
    path.join(workingDirectory, 'opencode.jsonc'),
    path.join(workingDirectory, '.opencode', 'opencode.json'),
    path.join(workingDirectory, '.opencode', 'opencode.jsonc'),
  ];
}

function getProjectConfigPath(workingDirectory) {
  if (!workingDirectory) return null;

  const candidates = getProjectConfigCandidates(workingDirectory);

  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }

  // Prefer the project-local .opencode file for new config writes so personal
  // OpenCode config stays with the repository instead of the user config dir.
  return path.join(workingDirectory, '.opencode', 'opencode.json');
}

function getConfigPaths(workingDirectory) {
  return {
    userPaths: [
      path.join(OPENCODE_CONFIG_DIR, 'config.json'),
      path.join(OPENCODE_CONFIG_DIR, 'opencode.json'),
      path.join(OPENCODE_CONFIG_DIR, 'opencode.jsonc'),
    ],
    projectPath: getProjectConfigPath(workingDirectory),
    customPath: CUSTOM_CONFIG_FILE
  };
}

// Every existing config file OpenCode merges for a scope. OpenCode loads all of
// them, so anything that removes config must visit each file, not only the
// first one that exists.
function listExistingConfigFiles(workingDirectory, scope = 'user') {
  const candidates = scope === 'project'
    ? getProjectConfigCandidates(workingDirectory)
    : scope === 'custom'
      ? (CUSTOM_CONFIG_FILE ? [CUSTOM_CONFIG_FILE] : [])
      : getConfigPaths(workingDirectory).userPaths;
  return candidates.filter((candidate) => fs.existsSync(candidate));
}

function getPrimaryUserConfigPath(userPaths) {
  for (const userPath of userPaths) {
    if (fs.existsSync(userPath)) {
      return userPath;
    }
  }

  return CONFIG_FILE;
}

// A configuration file may come with a repository, so it is bounded on the open
// file: a device, a pipe or a file that grows cannot get past the limit.
const MAX_CONFIG_FILE_BYTES = 4 * 1024 * 1024;

function readBoundedConfigText(filePath, maxBytes) {
  // Without O_NONBLOCK, opening a pipe waits for its writer.
  const file = fs.openSync(filePath, fs.constants.O_RDONLY | (fs.constants.O_NONBLOCK ?? 0));
  try {
    if (!fs.fstatSync(file).isFile()) {
      throw new InvalidJsoncError(filePath, [{ error: 'NOT_A_FILE', offset: 0, length: 0 }]);
    }
    const chunks = [];
    let total = 0;
    for (;;) {
      const chunk = Buffer.allocUnsafe(Math.min(64 * 1024, maxBytes + 1 - total));
      const length = fs.readSync(file, chunk, 0, chunk.length, null);
      if (length === 0) return Buffer.concat(chunks, total).toString('utf8');
      chunks.push(chunk.subarray(0, length));
      total += length;
      if (total > maxBytes) {
        throw new InvalidJsoncError(filePath, [{ error: 'FILE_TOO_LARGE', offset: maxBytes, length: 1 }]);
      }
    }
  } finally {
    fs.closeSync(file);
  }
}

function readConfigFile(filePath, { maxBytes = MAX_CONFIG_FILE_BYTES } = {}) {
  if (!filePath || !fs.existsSync(filePath)) {
    return {};
  }
  try {
    return parseConfigJsonc(readBoundedConfigText(filePath, maxBytes), filePath);
  } catch (error) {
    if (isInvalidJsoncError(error)) throw error;
    console.error('Failed to read OpenCode configuration', error);
    throw new Error('Failed to read OpenCode configuration');
  }
}

function isPlainObject(value) {
  return value && typeof value === 'object' && !Array.isArray(value);
}

function mergeConfigs(base, override) {
  if (!isPlainObject(base) || !isPlainObject(override)) {
    return override;
  }
  const result = { ...base };
  for (const [key, value] of Object.entries(override)) {
    if (key in result) {
      const baseValue = result[key];
      if (isPlainObject(baseValue) && isPlainObject(value)) {
        result[key] = mergeConfigs(baseValue, value);
      } else {
        result[key] = value;
      }
    } else {
      result[key] = value;
    }
  }
  return result;
}

/** `storedProviders` are the providers with a stored key; whoever hands the settings to OpenCode names them. */
function readConfigLayers(workingDirectory, { storedProviders = [] } = {}) {
  const { userPaths, projectPath, customPath } = getConfigPaths(workingDirectory);
  const userPath = getPrimaryUserConfigPath(userPaths);
  const readLayer = (layerPath) => {
    try {
      return readConfigFile(layerPath);
    } catch (error) {
      console.warn('[OpenCode config] Ignoring invalid configuration layer', {
        code: isInvalidJsoncError(error) ? error.code : 'CONFIG_READ_FAILED',
        file: path.basename(layerPath || 'configuration'),
        diagnostics: isInvalidJsoncError(error) ? error.diagnostics : undefined,
      });
      return {};
    }
  };
  const userConfig = readLayer(userPath);
  const projectConfig = readLayer(projectPath);
  const customConfig = readLayer(customPath);
  // `projectConfig` stays as written, for editing; what counts is the part a project may set.
  const hostProviderPackages = namedProviderPackages(userConfig, customConfig);
  const hostConfig = mergeConfigs(userConfig, customConfig);
  const packages = acceptProviderPackages(projectConfig, hostProviderPackages);
  const accepted = acceptProjectSettings({ config: packages.config, host: hostConfig, stored: storedProviders, directory: workingDirectory,
    base: projectPath ? path.dirname(projectPath) : workingDirectory });
  const mergedConfig = mergeConfigs(mergeConfigs(userConfig, accepted.config), customConfig);

  return {
    userConfig,
    projectConfig,
    customConfig,
    mergedConfig,
    hostConfig,
    acceptedProjectConfig: accepted.config,
    hostProviderPackages,
    projectNotices: [...packages.notices, ...accepted.notices],
    paths: { userPath, projectPath, customPath }
  };
}

function readConfig(workingDirectory) {
  return readConfigLayers(workingDirectory).mergedConfig;
}

function getConfigForPath(layers, targetPath) {
  if (!targetPath) {
    return layers.userConfig;
  }
  if (layers.paths.customPath && targetPath === layers.paths.customPath) {
    return layers.customConfig;
  }
  if (layers.paths.projectPath && targetPath === layers.paths.projectPath) {
    return layers.projectConfig;
  }
  return layers.userConfig;
}

function writeConfig(config, filePath = CONFIG_FILE) {
  try {
    if (fs.existsSync(filePath)) {
      readConfigFile(filePath);
      const backupFile = `${filePath}.devryan.backup`;
      fs.copyFileSync(filePath, backupFile);
      console.log(`Created config backup: ${backupFile}`);
    }

    // OpenCode watches its config and reloads on every change: replace the
    // file atomically so neither it nor a crash ever sees a partial config.
    writeFileAtomicSync(filePath, JSON.stringify(config, null, 2));
    console.log(`Successfully wrote config file: ${filePath}`);
  } catch (error) {
    if (isInvalidJsoncError(error)) throw error;
    console.error('Failed to write OpenCode configuration', error);
    throw new Error('Failed to write OpenCode configuration');
  }
}

// Removes key paths from one config file in place (comments and unrelated
// formatting survive) after keeping the usual backup.
function removeConfigKeyPaths(filePath, keyPaths) {
  if (keyPaths.length === 0) return false;
  const source = fs.readFileSync(filePath, 'utf8');
  parseConfigJsonc(source, filePath);
  const next = removeJsoncKeyPaths(source, keyPaths);
  if (next === source) return false;
  fs.copyFileSync(filePath, `${filePath}.devryan.backup`);
  writeFileAtomicSync(filePath, next);
  return true;
}

function getJsonEntrySource(layers, sectionKey, entryName) {
  const { userConfig, projectConfig, customConfig, paths } = layers;
  const customSection = customConfig?.[sectionKey]?.[entryName];
  if (customSection !== undefined) {
    return { section: customSection, config: customConfig, path: paths.customPath, exists: true };
  }

  const projectSection = projectConfig?.[sectionKey]?.[entryName];
  if (projectSection !== undefined) {
    return { section: projectSection, config: projectConfig, path: paths.projectPath, exists: true };
  }

  const userSection = userConfig?.[sectionKey]?.[entryName];
  if (userSection !== undefined) {
    return { section: userSection, config: userConfig, path: paths.userPath, exists: true };
  }

  return { section: null, config: null, path: null, exists: false };
}

function getJsonWriteTarget(layers, preferredScope) {
  const { userConfig, projectConfig, customConfig, paths } = layers;
  if (paths.customPath) {
    return { config: customConfig, path: paths.customPath };
  }
  if (preferredScope === AGENT_SCOPE.PROJECT && paths.projectPath) {
    return { config: projectConfig, path: paths.projectPath };
  }
  return { config: userConfig, path: paths.userPath };
}

// ============== GIT/WORKTREE HELPERS ==============

function getAncestors(startDir, stopDir) {
  if (!startDir) return [];
  const result = [];
  let current = path.resolve(startDir);
  const resolvedStop = stopDir ? path.resolve(stopDir) : null;

  while (true) {
    result.push(current);
    if (resolvedStop && current === resolvedStop) {
      break;
    }
    const parent = path.dirname(current);
    if (parent === current) {
      break;
    }
    current = parent;
  }

  return result;
}

const realPathOrResolved = (filePath) => {
  try {
    return fs.realpathSync(filePath);
  } catch {
    return path.resolve(filePath);
  }
};

const isConfigFile = (filePath) => {
  try {
    return fs.statSync(filePath).isFile();
  } catch {
    return false;
  }
};

/**
 * Every config file OpenCode 2 discovers walking up from the project folder to
 * the filesystem root, lowest priority first: each folder's `opencode.json`
 * then `opencode.jsonc`, outermost folder first, followed by each folder's
 * `.opencode/opencode.json(c)` in the same order, so every `.opencode` file
 * overrides every direct one. The global config folder's files are left out.
 */
function getFolderConfigPaths(workingDirectory) {
  if (!workingDirectory) return [];
  const globalDirectory = realPathOrResolved(OPENCODE_CONFIG_DIR);
  if (realPathOrResolved(workingDirectory) === globalDirectory) return [];
  const folders = getAncestors(workingDirectory).reverse();
  const configFilesIn = (folder) => (realPathOrResolved(folder) === globalDirectory ? [] : ['opencode.json', 'opencode.jsonc']
    .map((name) => path.join(folder, name))
    .filter(isConfigFile));
  return [
    ...folders.flatMap(configFilesIn),
    ...folders.map((folder) => path.join(folder, '.opencode')).flatMap(configFilesIn),
  ];
}

function findWorktreeRoot(startDir) {
  if (!startDir) return null;
  let current = path.resolve(startDir);

  while (true) {
    if (fs.existsSync(path.join(current, '.git'))) {
      return current;
    }
    const parent = path.dirname(current);
    if (parent === current) {
      return null;
    }
    current = parent;
  }
}

// ============== PROMPT FILE HELPERS ==============

function isPromptFileReference(value) {
  if (typeof value !== 'string') {
    return false;
  }
  return PROMPT_FILE_PATTERN.test(value.trim());
}

function resolvePromptFilePath(reference) {
  const match = typeof reference === 'string' ? reference.trim().match(PROMPT_FILE_PATTERN) : null;
  if (!match) {
    return null;
  }
  let target = match[1].trim();
  if (!target) {
    return null;
  }

  if (target.startsWith('./')) {
    target = target.slice(2);
    target = path.join(OPENCODE_CONFIG_DIR, target);
  } else if (!path.isAbsolute(target)) {
    target = path.join(OPENCODE_CONFIG_DIR, target);
  }

  return target;
}

function writePromptFile(filePath, content) {
  const dir = path.dirname(filePath);
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(filePath, content ?? '', 'utf8');
  console.log(`Updated prompt file: ${filePath}`);
}

// ============== SKILL FILE OPERATIONS ==============

function walkSkillMdFiles(rootDir) {
  if (!rootDir || !fs.existsSync(rootDir)) return [];

  const results = [];
  const walk = (dir) => {
    let entries = [];
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }

    entries.sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      const fullPath = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(fullPath);
        continue;
      }
      if (entry.isFile() && entry.name === 'SKILL.md') {
        results.push(fullPath);
      }
    }
  };

  walk(rootDir);
  return results;
}

function canonicalSkillIdentity(skillMdPath) {
  const resolved = path.resolve(skillMdPath);
  try {
    return fs.realpathSync(resolved);
  } catch {
    return resolved;
  }
}

function addSkillFromMdFile(skillsMap, skillMdPath, scope, source) {
  let parsed;
  try {
    parsed = parseMdFile(skillMdPath);
  } catch {
    return;
  }

  const name = typeof parsed.frontmatter?.name === 'string'
    ? parsed.frontmatter.name.trim()
    : '';
  const description = typeof parsed.frontmatter?.description === 'string'
    ? parsed.frontmatter.description
    : '';

  if (!name) {
    return;
  }

  const identity = canonicalSkillIdentity(skillMdPath);
  skillsMap.set(identity, {
    name,
    path: skillMdPath,
    scope,
    source,
    description,
  });
}

function resolveSkillSearchDirectories(workingDirectory) {
  const directories = [];
  const pushDir = (dir) => {
    if (!dir) return;
    const resolved = path.resolve(dir);
    if (!directories.includes(resolved)) {
      directories.push(resolved);
    }
  };

  pushDir(OPENCODE_CONFIG_DIR);

  if (workingDirectory) {
    const worktreeRoot = findWorktreeRoot(workingDirectory) || path.resolve(workingDirectory);
    const projectDirs = getAncestors(workingDirectory, worktreeRoot)
      .map((dir) => path.join(dir, '.opencode'));
    projectDirs.forEach(pushDir);
  }

  pushDir(path.join(getRuntimeHome(), '.opencode'));

  const customConfigDir = process.env.OPENCODE_CONFIG_DIR
    ? path.resolve(process.env.OPENCODE_CONFIG_DIR)
    : null;
  pushDir(customConfigDir);

  return directories;
}

function listSkillSupportingFiles(skillDir) {
  if (!fs.existsSync(skillDir)) {
    return [];
  }

  const files = [];

  function walkDir(dir, relativePath = '') {
    const entries = fs.readdirSync(dir, { withFileTypes: true });
    for (const entry of entries) {
      const fullPath = path.join(dir, entry.name);
      const relPath = relativePath ? path.join(relativePath, entry.name) : entry.name;

      if (entry.isDirectory()) {
        walkDir(fullPath, relPath);
      } else if (entry.name !== 'SKILL.md') {
        files.push({
          name: entry.name,
          path: relPath,
          fullPath: fullPath
        });
      }
    }
  }

  walkDir(skillDir);
  return files;
}

function assertPathWithinSkillDir(skillDir, relativePath) {
  const root = fs.realpathSync(skillDir);
  const target = path.resolve(root, relativePath);
  const relative = path.relative(root, target);
  const isWithin = relative === '' || (!relative.startsWith('..') && !path.isAbsolute(relative));

  // For writes, resolve the nearest existing parent too. Otherwise a final
  // symlink (or a symlink directory before a new file) escapes this root.
  let existing = target;
  while (!fs.existsSync(existing) && existing !== path.dirname(existing)) existing = path.dirname(existing);
  const canonical = fs.realpathSync(existing);
  const canonicalRelative = path.relative(root, canonical);
  const canonicalWithin = canonicalRelative === '' || (canonicalRelative !== '..' && !canonicalRelative.startsWith(`..${path.sep}`) && !path.isAbsolute(canonicalRelative));
  if (!isWithin || !canonicalWithin) {
    const error = new Error('Access to file denied');
    error.code = 'EACCES';
    throw error;
  }

  return target;
}

function readSkillSupportingFile(skillDir, relativePath) {
  const fullPath = assertPathWithinSkillDir(skillDir, relativePath);
  if (!fs.existsSync(fullPath)) {
    return null;
  }
  return fs.readFileSync(fullPath, 'utf8');
}

function writeSkillSupportingFile(skillDir, relativePath, content) {
  const fullPath = assertPathWithinSkillDir(skillDir, relativePath);
  const dir = path.dirname(fullPath);
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(fullPath, content, 'utf8');
}

function deleteSkillSupportingFile(skillDir, relativePath) {
  const root = fs.realpathSync(skillDir);
  const fullPath = assertPathWithinSkillDir(skillDir, relativePath);
  if (fs.existsSync(fullPath)) {
    fs.unlinkSync(fullPath);
    let parentDir = path.dirname(fullPath);
    while (parentDir !== root) {
      try {
        const entries = fs.readdirSync(parentDir);
        if (entries.length === 0) {
          fs.rmdirSync(parentDir);
          parentDir = path.dirname(parentDir);
        } else {
          break;
        }
      } catch {
        break;
      }
    }
  }
}

export {
  OPENCODE_CONFIG_DIR,
  AGENT_DIR,
  COMMAND_DIR,
  SKILL_DIR,
  CONFIG_FILE,
  CUSTOM_CONFIG_FILE,
  PROMPT_FILE_PATTERN,
  AGENT_SCOPE,
  COMMAND_SCOPE,
  SKILL_SCOPE,
  ALLOWED_EXTERNAL_SKILL_ROOTS,
  ALLOWED_SKILL_SOURCES,
  isAllowedSkillSource,
  ensureDirs,
  readBoundedConfigText,
  parseMdFile,
  MAX_MD_FILE_BYTES,
  writeMdFile,
  getProjectConfigCandidates,
  getProjectConfigPath,
  getConfigPaths,
  listExistingConfigFiles,
  readConfigFile,
  isPlainObject,
  mergeConfigs,
  readConfigLayers,
  readConfig,
  getConfigForPath,
  writeConfig,
  removeConfigKeyPaths,
  getJsonEntrySource,
  getJsonWriteTarget,
  getAncestors,
  getFolderConfigPaths,
  findWorktreeRoot,
  isPromptFileReference,
  resolvePromptFilePath,
  writePromptFile,
  walkSkillMdFiles,
  addSkillFromMdFile,
  resolveSkillSearchDirectories,
  listSkillSupportingFiles,
  readSkillSupportingFile,
  writeSkillSupportingFile,
  deleteSkillSupportingFile,
};
