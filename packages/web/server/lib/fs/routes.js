import { resolveDevRyanDataRoot } from '@devryan/shared-runtime/node/data-root.js';
import { readVersionedFile, writeVersionedFile } from './file-versions.js';
import { openRealFile, readRealFile, withRealFolder, withRealParent } from './real-file.js';
import { isDirectoryAllowed, isLimitedPrincipal } from '../multi-user/path-translation.js';
import { createDeterministicGitReadCache } from './git-read-cache.js';
import { createFsWatchHandler, createFsWatchHub, FS_WATCH_MAX_DIRECTORIES } from './watch.js';
import { isProtectedDotenvPath, shouldHideProtectedDotenv } from '../multi-user/dotenv-visibility.js';
import { withoutAddressUsers } from '../git/remote-address.js';
import { sshCommandKeyPath } from '../git/ssh-command.js';
import { managedGitProcessEnv } from '../managed-process-env.js';
import { getRequestPrincipal, requireUnlimitedAccess } from '../multi-user/request-context.js';
import { withoutLaunchSecrets } from '@devryan/shared-runtime/lib/launch-secret-names.js';

const EXEC_JOB_TTL_MS = 30 * 60 * 1000;
const IMAGE_ASSET_GRANT_EXTENSIONS = new Set(['.png', '.jpg', '.jpeg', '.gif', '.webp']);

const createCommandTimeoutMs = () => {
  const raw = Number(process.env.DEVRYAN_FS_EXEC_TIMEOUT_MS);
  if (Number.isFinite(raw) && raw > 0) return raw;
  return 5 * 60 * 1000;
};

const isPathWithinRoot = (resolvedPath, rootPath, path, os) => {
  const resolvedRoot = path.resolve(rootPath || os.homedir());
  const relative = path.relative(resolvedRoot, resolvedPath);
  if (relative.startsWith('..') || path.isAbsolute(relative)) {
    return false;
  }
  return true;
};

const resolveWorkspacePath = ({ targetPath, baseDirectory, path, os, normalizeDirectoryPath, devryanUserConfigRoot }) => {
  const normalized = normalizeDirectoryPath(targetPath);
  if (!normalized || typeof normalized !== 'string') {
    return { ok: false, error: 'Path is required' };
  }

  const resolved = path.resolve(normalized);
  const resolvedBase = path.resolve(baseDirectory || os.homedir());

  if (isPathWithinRoot(resolved, resolvedBase, path, os)) {
    return { ok: true, base: resolvedBase, resolved };
  }

  if (isPathWithinRoot(resolved, devryanUserConfigRoot, path, os)) {
    return { ok: true, base: path.resolve(devryanUserConfigRoot), resolved };
  }

  return { ok: false, error: 'Path is outside of active workspace' };
};

const resolveWorkspacePathFromWorktrees = async ({ targetPath, baseDirectory, path, os, normalizeDirectoryPath }) => {
  const normalized = normalizeDirectoryPath(targetPath);
  if (!normalized || typeof normalized !== 'string') {
    return { ok: false, error: 'Path is required' };
  }

  const resolved = path.resolve(normalized);
  const resolvedBase = path.resolve(baseDirectory || os.homedir());

  try {
    const { getWorktrees } = await import('../git/index.js');
    const worktrees = await getWorktrees(resolvedBase);

    for (const worktree of worktrees) {
      const candidatePath = typeof worktree?.path === 'string'
        ? worktree.path
        : (typeof worktree?.worktree === 'string' ? worktree.worktree : '');
      const candidate = normalizeDirectoryPath(candidatePath);
      if (!candidate) {
        continue;
      }
      const candidateResolved = path.resolve(candidate);
      if (isPathWithinRoot(resolved, candidateResolved, path, os)) {
        return { ok: true, base: candidateResolved, resolved };
      }
    }
  } catch (error) {
    console.warn('Failed to resolve worktree roots:', error);
  }

  return { ok: false, error: 'Path is outside of active workspace' };
};

const resolveWorkspacePathFromContext = async ({ req, targetPath, resolveProjectDirectory, path, os, normalizeDirectoryPath, devryanUserConfigRoot }) => {
  const resolvedProject = await resolveProjectDirectory(req);
  if (!resolvedProject.directory) {
    return { ok: false, error: resolvedProject.error || 'Active workspace is required' };
  }

  const resolved = resolveWorkspacePath({
    targetPath,
    baseDirectory: resolvedProject.directory,
    path,
    os,
    normalizeDirectoryPath,
    devryanUserConfigRoot,
  });
  if (resolved.ok || resolved.error !== 'Path is outside of active workspace') {
    return resolved;
  }

  return resolveWorkspacePathFromWorktrees({
    targetPath,
    baseDirectory: resolvedProject.directory,
    path,
    os,
    normalizeDirectoryPath,
  });
};

const deriveCloneDirectoryName = (remoteUrl) => {
  const remote = typeof remoteUrl === 'string' ? remoteUrl.trim() : '';
  if (!remote) return '';
  const withoutQuery = remote.split(/[?#]/, 1)[0] || remote;
  const match = withoutQuery.match(/([^/:]+?)(?:\.git)?\/?$/);
  return match?.[1]?.trim() || '';
};

const resolveCloneGitIdentity = async (gitIdentityId) => {
  const id = typeof gitIdentityId === 'string' ? gitIdentityId.trim() : '';
  if (!id) return null;
  const { getProfile, getGlobalIdentity } = await import('../git/index.js');
  if (id === 'global') {
    const globalIdentity = await getGlobalIdentity();
    if (!globalIdentity?.userName || !globalIdentity?.userEmail) return null;
    return {
      id: 'global',
      name: 'Global Identity',
      userName: globalIdentity.userName,
      userEmail: globalIdentity.userEmail,
      // None when the global command does more than name a key.
      sshKey: sshCommandKeyPath(globalIdentity.sshCommand),
    };
  }
  return getProfile(id) || null;
};

const escapeCloneSshKeyPath = (sshKeyPath) => {
  const raw = String(sshKeyPath || '').trim();
  if (!raw) return '';
  const normalized = process.platform === 'win32' ? raw.replace(/\\/g, '/') : raw;
  const dangerousChars = /[`$!"';&|<>(){}[\]*?#~]/;
  if (dangerousChars.test(normalized)) {
    throw new Error(`SSH key path contains invalid characters: ${raw}`);
  }
  if (process.platform === 'win32') {
    const driveMatch = normalized.match(/^([A-Za-z]):\//);
    const unixPath = driveMatch ? `/${driveMatch[1].toLowerCase()}${normalized.slice(2)}` : normalized;
    return `'${unixPath}'`;
  }
  return `'${normalized.replace(/'/g, "'\\''")}'`;
};

const CANONICAL_ESCAPE_ERROR = 'Access denied';
const SYMLINK_PATH_ERROR = 'Symlink paths are not allowed';

const resolveCanonicalBase = async (policyBase, fsPromises, path) => {
  try {
    return await fsPromises.realpath(policyBase);
  } catch {
    return path.resolve(policyBase);
  }
};

const appendMissingTail = (canonicalParent, missingSegments, path) => {
  let result = canonicalParent;
  for (const segment of missingSegments) {
    result = path.join(result, segment);
  }
  return result;
};

const resolveCanonicalPathUnchecked = async (resolvedPath, fsPromises, path) => {
  const resolved = path.resolve(resolvedPath);
  try {
    return await fsPromises.realpath(resolved);
  } catch (error) {
    if (!error || error.code !== 'ENOENT') {
      throw error;
    }
  }

  let current = resolved;
  const missing = [];
  const parsed = path.parse(resolved);
  const stopAt = parsed.root;

  while (current !== stopAt) {
    try {
      const canonicalParent = await fsPromises.realpath(current);
      return appendMissingTail(canonicalParent, missing, path);
    } catch (innerError) {
      if (!innerError || innerError.code !== 'ENOENT') {
        throw innerError;
      }
      missing.unshift(path.basename(current));
      const parent = path.dirname(current);
      if (parent === current) {
        throw innerError;
      }
      current = parent;
    }
  }

  throw Object.assign(new Error('Failed to resolve path'), { code: 'ENOENT' });
};

const resolveCanonicalTargetPath = async ({ resolvedPath, canonicalBase, fsPromises, path, os }) => {
  try {
    const canonical = await resolveCanonicalPathUnchecked(resolvedPath, fsPromises, path);
    if (!isPathWithinRoot(canonical, canonicalBase, path, os)) {
      return { ok: false, status: 403, error: CANONICAL_ESCAPE_ERROR };
    }
    return { ok: true, canonical };
  } catch (error) {
    if (error && error.code === 'ENOENT') {
      return { ok: false, status: 403, error: CANONICAL_ESCAPE_ERROR };
    }
    throw error;
  }
};

const rejectSymlinkComponentsInPrefix = async (targetPath, fsPromises, path) => {
  const resolved = path.resolve(targetPath);
  const parsed = path.parse(resolved);
  const segments = path.relative(parsed.root, resolved).split(path.sep).filter(Boolean);

  let current = parsed.root;
  for (const segment of segments) {
    current = path.join(current, segment);
    try {
      const stat = await fsPromises.lstat(current);
      if (stat.isSymbolicLink()) {
        return { ok: false, status: 403, error: SYMLINK_PATH_ERROR };
      }
    } catch (error) {
      if (error && error.code === 'ENOENT') {
        break;
      }
      throw error;
    }
  }
  return { ok: true };
};

const resolveMutationPathFromContext = async ({
  req,
  targetPath,
  resolveProjectDirectory,
  path,
  os,
  normalizeDirectoryPath,
  devryanUserConfigRoot,
  fsPromises,
}) => {
  const lexical = await resolveWorkspacePathFromContext({
    req,
    targetPath,
    resolveProjectDirectory,
    path,
    os,
    normalizeDirectoryPath,
    devryanUserConfigRoot,
  });

  if (!lexical.ok) {
    return { ok: false, status: 400, error: lexical.error };
  }

  const canonicalBase = await resolveCanonicalBase(lexical.base, fsPromises, path);
  const canonical = await resolveCanonicalTargetPath({
    resolvedPath: lexical.resolved,
    canonicalBase,
    fsPromises,
    path,
    os,
  });

  if (!canonical.ok) {
    return canonical;
  }
  // The project folder's own name may have led elsewhere since the access gate looked.
  if (!await isDirectoryAllowed(req.principal, canonical.canonical)) {
    return { ok: false, status: 403, error: CANONICAL_ESCAPE_ERROR };
  }

  return {
    ok: true,
    resolved: canonical.canonical,
    base: lexical.base,
    canonicalBase,
  };
};

const isLexicallyWithinRoot = (candidatePath, rootPath, pathModule) => {
  const resolvedCandidate = pathModule.resolve(candidatePath);
  const resolvedRoot = pathModule.resolve(rootPath);
  const relative = pathModule.relative(resolvedRoot, resolvedCandidate);
  return relative === '' || (!relative.startsWith('..') && !pathModule.isAbsolute(relative));
};

const resolveOutsideMkdirPath = async ({ dirPath, path, normalizeDirectoryPath, fsPromises, workspaceBase }) => {
  const normalized = normalizeDirectoryPath(dirPath);
  if (!normalized || typeof normalized !== 'string') {
    return { ok: false, status: 400, error: 'Path is required' };
  }

  const resolved = path.resolve(normalized);
  if (workspaceBase && isLexicallyWithinRoot(resolved, workspaceBase, path)) {
    const symlinkCheck = await rejectSymlinkComponentsInPrefix(resolved, fsPromises, path);
    if (!symlinkCheck.ok) {
      return symlinkCheck;
    }
  }

  try {
    const canonical = await resolveCanonicalPathUnchecked(resolved, fsPromises, path);
    return { ok: true, resolved: canonical };
  } catch {
    return { ok: false, status: 403, error: CANONICAL_ESCAPE_ERROR };
  }
};

const resolveExecCwdFromContext = async ({
  req,
  cwd,
  resolveProjectDirectory,
  path,
  os,
  normalizeDirectoryPath,
  devryanUserConfigRoot,
  fsPromises,
}) => {
  const lexical = await resolveWorkspacePathFromContext({
    req,
    targetPath: cwd,
    resolveProjectDirectory,
    path,
    os,
    normalizeDirectoryPath,
    devryanUserConfigRoot,
  });

  if (!lexical.ok) {
    return { ok: false, status: 400, error: lexical.error };
  }

  const canonicalBase = await resolveCanonicalBase(lexical.base, fsPromises, path);

  try {
    const canonical = await fsPromises.realpath(lexical.resolved);
    if (!isPathWithinRoot(canonical, canonicalBase, path, os)) {
      return { ok: false, status: 403, error: CANONICAL_ESCAPE_ERROR };
    }

    const stats = await fsPromises.stat(canonical);
    if (!stats.isDirectory()) {
      return { ok: false, status: 400, error: 'Specified cwd is not a directory' };
    }

    return { ok: true, resolvedCwd: canonical };
  } catch (error) {
    if (error && error.code === 'ENOENT') {
      return { ok: false, status: 400, error: 'Working directory not found' };
    }
    throw error;
  }
};

const resolveReadPathFromContext = async ({ req, targetPath, resolveProjectDirectory, path, os, normalizeDirectoryPath, devryanUserConfigRoot }) => {
  if (req.query?.allowOutsideWorkspace === 'true') {
    const normalized = normalizeDirectoryPath(targetPath);
    if (!normalized || typeof normalized !== 'string') {
      return { ok: false, error: 'Path is required' };
    }
    const resolved = path.resolve(normalized);
    return { ok: true, base: path.dirname(resolved), resolved };
  }

  return resolveWorkspacePathFromContext({
    req,
    targetPath,
    resolveProjectDirectory,
    path,
    os,
    normalizeDirectoryPath,
    devryanUserConfigRoot,
  });
};

const WATCH_SCOPE_INVALID = 'fs_watch_scope_invalid';

const statOrNull = async (target, fsPromises) => {
  try {
    return await fsPromises.stat(target);
  } catch (error) {
    if (error && (error.code === 'ENOENT' || error.code === 'ENOTDIR')) return null;
    throw error;
  }
};

/**
 * Authorize a whole `GET /api/fs/watch` scope or reject it. `directory` is the
 * scalar the managed path middleware translates; `expanded` and `selected` are
 * relative to it. The root gets the read-route confinement without
 * `allowOutsideWorkspace`, and every entry must stay inside the canonical root
 * with no symlink component. Missing entries are allowed and watched once they
 * appear; an entry of the wrong type rejects the scope.
 */
const resolveWatchScopeFromContext = async ({
  req, resolveProjectDirectory, path, os, normalizeDirectoryPath, devryanUserConfigRoot, fsPromises,
}) => {
  const params = new URL(req.url || '/', 'http://127.0.0.1').searchParams;
  const directoryValues = params.getAll('directory');
  const expanded = params.getAll('expanded');
  const selectedValues = params.getAll('selected');
  const directory = directoryValues.length === 1 ? directoryValues[0].trim() : '';
  if (!directory || selectedValues.length > 1) {
    return { ok: false, status: 400, error: 'A single watch directory is required', code: WATCH_SCOPE_INVALID };
  }
  if (expanded.length + 1 > FS_WATCH_MAX_DIRECTORIES) {
    return { ok: false, status: 400, error: 'Too many watched directories', code: 'fs_watch_scope_too_large' };
  }

  const lexical = await resolveWorkspacePathFromContext({
    req, targetPath: directory, resolveProjectDirectory, path, os, normalizeDirectoryPath, devryanUserConfigRoot,
  });
  if (!lexical.ok) return { ok: false, status: 400, error: lexical.error };
  const canonicalBase = await resolveCanonicalBase(lexical.base, fsPromises, path);
  const rootResult = await resolveCanonicalTargetPath({ resolvedPath: lexical.resolved, canonicalBase, fsPromises, path, os });
  if (!rootResult.ok) return rootResult;
  const root = rootResult.canonical;
  const rootStats = await statOrNull(root, fsPromises);
  if (!rootStats) return { ok: false, status: 404, error: 'Directory not found' };
  if (!rootStats.isDirectory()) return { ok: false, status: 400, error: 'Specified path is not a directory' };

  const hideDotenv = shouldHideProtectedDotenv(req.principal);
  const resolveEntry = async (relative) => {
    if (typeof relative !== 'string' || relative.includes('\0') || relative.startsWith('/') || relative.startsWith('\\')
      || path.isAbsolute(relative) || /^[A-Za-z]:/.test(relative)) {
      return { ok: false, status: 400, error: 'Watch entries must be relative to the directory', code: WATCH_SCOPE_INVALID };
    }
    const segments = relative.split('/').filter((segment) => segment && segment !== '.');
    if (segments.includes('..')) return { ok: false, status: 403, error: CANONICAL_ESCAPE_ERROR };
    const target = path.join(root, ...segments);
    if (!isLexicallyWithinRoot(target, root, path)) return { ok: false, status: 403, error: CANONICAL_ESCAPE_ERROR };
    const symlinkCheck = await rejectSymlinkComponentsInPrefix(target, fsPromises, path);
    if (!symlinkCheck.ok) return symlinkCheck;
    const canonical = await resolveCanonicalTargetPath({ resolvedPath: target, canonicalBase: root, fsPromises, path, os });
    if (!canonical.ok) return canonical;
    if (hideDotenv && (isProtectedDotenvPath(relative) || isProtectedDotenvPath(canonical.canonical))) {
      return { ok: false, status: 404, error: 'File not found' };
    }
    return { ok: true, canonical: canonical.canonical, stats: await statOrNull(canonical.canonical, fsPromises) };
  };

  const watches = new Map();
  const watchFor = (target) => {
    let entry = watches.get(target);
    if (!entry) {
      entry = { directory: target, slots: [], selectedBasename: null };
      watches.set(target, entry);
    }
    return entry;
  };
  watchFor(root).slots.push({ kind: 'root' });
  for (const [index, relative] of expanded.entries()) {
    const resolved = await resolveEntry(relative);
    if (!resolved.ok) return resolved;
    if (resolved.stats && !resolved.stats.isDirectory()) {
      return { ok: false, status: 400, error: 'Expanded entries must be directories', code: WATCH_SCOPE_INVALID };
    }
    watchFor(resolved.canonical).slots.push({ kind: 'expanded', index });
  }
  if (selectedValues.length === 1) {
    const resolved = await resolveEntry(selectedValues[0]);
    if (!resolved.ok) return resolved;
    if (resolved.canonical === root) {
      return { ok: false, status: 400, error: 'The selected entry must be a file', code: WATCH_SCOPE_INVALID };
    }
    if (resolved.stats && !resolved.stats.isFile()) {
      return { ok: false, status: 400, error: 'Specified path is not a file', code: WATCH_SCOPE_INVALID };
    }
    // Watch the parent, never the file: an atomic save replaces the file's inode.
    watchFor(path.dirname(resolved.canonical)).selectedBasename = path.basename(resolved.canonical);
  }
  if (watches.size > FS_WATCH_MAX_DIRECTORIES) {
    return { ok: false, status: 400, error: 'Too many watched directories', code: 'fs_watch_scope_too_large' };
  }
  return { ok: true, root, watches: [...watches.values()] };
};

const normalizeHeaderAsciiFileName = (fileName) => {
  const ascii = String(fileName || 'file')
    .normalize('NFKD')
    .replace(/[\u0300-\u036f]/g, '')
    .replace(/[^\x20-\x7E]/g, '')
    .replace(/["\\;]/g, '_')
    .trim();
  return ascii || 'file';
};

const formatContentDispositionAttachment = (fileName) => {
  const fallback = normalizeHeaderAsciiFileName(fileName);
  const encoded = encodeURIComponent(String(fileName || fallback))
    .replace(/['()]/g, (char) => `%${char.charCodeAt(0).toString(16).toUpperCase()}`);
  return `attachment; filename="${fallback}"; filename*=UTF-8''${encoded}`;
};

const runCommandInDirectory = ({ shell, shellFlag, command, resolvedCwd, spawn, buildAugmentedPath, commandTimeoutMs }) => {
  return new Promise((resolve) => {
    let stdout = '';
    let stderr = '';
    let timedOut = false;

    const envPath = buildAugmentedPath();
    // A managed user's command sees what that user's Git and terminal see.
    const base = getRequestPrincipal()?.scope === 'managed' ? managedGitProcessEnv(process.env) : process.env;
    const execEnv = { ...base, PATH: envPath };

    const child = spawn(shell, [shellFlag, command], {
      cwd: resolvedCwd,
      env: execEnv,
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    });

    const timeout = setTimeout(() => {
      timedOut = true;
      try {
        child.kill('SIGKILL');
      } catch {
      }
    }, commandTimeoutMs);

    child.stdout?.on('data', (chunk) => {
      stdout += chunk.toString();
    });

    child.stderr?.on('data', (chunk) => {
      stderr += chunk.toString();
    });

    child.on('error', (error) => {
      clearTimeout(timeout);
      resolve({
        command,
        success: false,
        exitCode: undefined,
        stdout: stdout.trim(),
        stderr: stderr.trim(),
        error: (error && error.message) || 'Command execution failed',
      });
    });

    child.on('close', (code, signal) => {
      clearTimeout(timeout);
      const exitCode = typeof code === 'number' ? code : undefined;
      const base = {
        command,
        success: exitCode === 0 && !timedOut,
        exitCode,
        stdout: stdout.trim(),
        stderr: stderr.trim(),
      };

      if (timedOut) {
        resolve({
          ...base,
          success: false,
          error: `Command timed out after ${commandTimeoutMs}ms` + (signal ? ` (${signal})` : ''),
        });
        return;
      }

      resolve(base);
    });
  });
};

export const registerFsRoutes = (app, dependencies) => {
  const {
    os,
    path,
    fsPromises,
    spawn,
    crypto,
    normalizeDirectoryPath,
    resolveProjectDirectory,
    buildAugmentedPath,
    resolveGitBinaryForSpawn,
    devryanUserConfigRoot,
    authorizeImageAssetGrant,
    fsWatch = {},
  } = dependencies;

  const execJobs = new Map();
  const commandTimeoutMs = createCommandTimeoutMs();
  const deterministicGitReadCache = createDeterministicGitReadCache({ path });

  const pruneExecJobs = () => {
    const now = Date.now();
    for (const [jobId, job] of execJobs.entries()) {
      if (!job || typeof job !== 'object') {
        execJobs.delete(jobId);
        continue;
      }
      const updatedAt = typeof job.updatedAt === 'number' ? job.updatedAt : 0;
      if (updatedAt && now - updatedAt > EXEC_JOB_TTL_MS) {
        execJobs.delete(jobId);
      }
    }
  };

  const runExecJob = async (job) => {
    job.status = 'running';
    job.updatedAt = Date.now();

    const results = [];
    for (const command of job.commands) {
      if (typeof command !== 'string' || !command.trim()) {
        results.push({ command, success: false, error: 'Invalid command' });
        continue;
      }

      try {
        const execute = () => runCommandInDirectory({
          shell: job.shell,
          shellFlag: job.shellFlag,
          command,
          resolvedCwd: job.resolvedCwd,
          spawn,
          buildAugmentedPath,
          commandTimeoutMs,
        });
        const result = job.enableDeterministicGitReadCache
          ? await deterministicGitReadCache.run({
            command,
            resolvedCwd: job.resolvedCwd,
            execute,
          })
          : await execute();
        results.push(result);
      } catch (error) {
        results.push({
          command,
          success: false,
          error: (error && error.message) || 'Command execution failed',
        });
      }

      job.results = results;
      job.updatedAt = Date.now();
    }

    job.results = results;
    job.success = results.every((r) => r.success);
    job.status = 'done';
    job.finishedAt = Date.now();
    job.updatedAt = Date.now();
  };

  app.get('/api/fs/home', async (req, res) => {
    try {
      if (isLimitedPrincipal(req.principal)) {
        // Their world is the project: neither the host's home folder nor the runtime's settings folder.
        const { directory } = await resolveProjectDirectory(req);
        if (!directory) return res.status(403).json({ error: 'Access to directory denied' });
        return res.json({ home: directory, configDirectory: null });
      }
      const home = os.homedir();
      if (!home || typeof home !== 'string' || home.length === 0) {
        return res.status(500).json({ error: 'Failed to resolve home directory' });
      }
      return res.json({ home, configDirectory: devryanUserConfigRoot ?? resolveDevRyanDataRoot({ env: {}, home }) });
    } catch (error) {
      console.error('Failed to resolve home directory:', error);
      return res.status(500).json({ error: (error && error.message) || 'Failed to resolve home directory' });
    }
  });

  // Cookie-authenticated SSE; `fsWatch` overrides exist for tests only.
  const { hub: injectedWatchHub, ...watchHandlerOptions } = fsWatch;
  app.get('/api/fs/watch', createFsWatchHandler({
    hub: injectedWatchHub ?? createFsWatchHub({ fsPromises }),
    authorizeScope: (req) => resolveWatchScopeFromContext({
      req, resolveProjectDirectory, path, os, normalizeDirectoryPath, devryanUserConfigRoot, fsPromises,
    }),
    ...watchHandlerOptions,
  }));

  app.post('/api/fs/mkdir', async (req, res) => {
    try {
      const { path: dirPath, allowOutsideWorkspace } = req.body ?? {};
      if (typeof dirPath !== 'string' || !dirPath.trim()) {
        return res.status(400).json({ error: 'Path is required' });
      }

      let resolvedPath = '';
      if (allowOutsideWorkspace) {
        const resolvedProject = await resolveProjectDirectory(req);
        const resolved = await resolveOutsideMkdirPath({
          dirPath,
          path,
          normalizeDirectoryPath,
          fsPromises,
          workspaceBase: resolvedProject.directory,
        });
        if (!resolved.ok) {
          return res.status(resolved.status).json({ error: resolved.error });
        }
        resolvedPath = resolved.resolved;
      } else {
        const resolved = await resolveMutationPathFromContext({
          req,
          targetPath: dirPath,
          resolveProjectDirectory,
          path,
          os,
          normalizeDirectoryPath,
          devryanUserConfigRoot,
          fsPromises,
        });
        if (!resolved.ok) {
          return res.status(resolved.status).json({ error: resolved.error });
        }
        resolvedPath = resolved.resolved;
      }

      if (!await isDirectoryAllowed(req.principal, resolvedPath)) return res.status(403).json({ error: CANONICAL_ESCAPE_ERROR });
      await withRealParent(resolvedPath, (place) => fsPromises.mkdir(place, { recursive: true }), { principal: req.principal, create: true });
      return res.json({ success: true, path: resolvedPath });
    } catch (error) {
      if (error?.status === 403) return res.status(403).json({ error: CANONICAL_ESCAPE_ERROR });
      console.error('Failed to create directory:', error);
      return res.status(500).json({ error: error.message || 'Failed to create directory' });
    }
  });

  app.post('/api/fs/clone', requireUnlimitedAccess, async (req, res) => {
    try {
      const { remoteUrl, destinationPath, gitIdentityId } = req.body ?? {};
      const remote = typeof remoteUrl === 'string' ? remoteUrl.trim() : '';
      const destination = typeof destinationPath === 'string' ? destinationPath.trim() : '';
      if (!remote) {
        return res.status(400).json({ error: 'Repository URL is required' });
      }
      if (!destination) {
        return res.status(400).json({ error: 'Destination path is required' });
      }

      let resolvedDestination = path.resolve(normalizeDirectoryPath(destination));
      let parentPath = path.dirname(resolvedDestination);
      let directoryName = path.basename(resolvedDestination);

      const cloneIntoDestinationDirectory = destination.endsWith('/') || destination.endsWith('\\');
      if (cloneIntoDestinationDirectory) {
        const inferredName = deriveCloneDirectoryName(remote);
        if (!inferredName) {
          return res.status(400).json({ error: 'Could not infer repository directory name from URL' });
        }
        parentPath = resolvedDestination;
        directoryName = inferredName;
        resolvedDestination = path.join(parentPath, directoryName);
      } else {
        try {
          const stat = await fsPromises.stat(resolvedDestination);
          if (stat.isDirectory()) {
            const inferredName = deriveCloneDirectoryName(remote);
            if (!inferredName) {
              return res.status(400).json({ error: 'Could not infer repository directory name from URL' });
            }
            parentPath = resolvedDestination;
            directoryName = inferredName;
            resolvedDestination = path.join(parentPath, directoryName);
          }
        } catch (error) {
          if (!error || error.code !== 'ENOENT') {
            throw error;
          }
        }
      }
      if (!directoryName || directoryName === '.' || directoryName === '..') {
        return res.status(400).json({ error: 'Destination path must include a directory name' });
      }

      const identity = await resolveCloneGitIdentity(gitIdentityId);
      const gitArgs = ['clone', '--', remote, directoryName];
      const sshKeyPath = typeof identity?.sshKey === 'string' ? identity.sshKey.trim() : '';
      if (sshKeyPath) {
        gitArgs.unshift(`core.sshCommand=ssh -i ${escapeCloneSshKeyPath(sshKeyPath)} -o IdentitiesOnly=yes -o BatchMode=yes -o StrictHostKeyChecking=accept-new`);
        gitArgs.unshift('-c');
      }
      // The Git service's environment: a managed principal's clone runs without
      // the host's credential helpers and askpass programs, with only its own
      // GitHub account's token, and Git that carries the token starts no hook.
      const { buildGitEnv } = await import('../git/index.js');
      const gitEnv = await buildGitEnv(null, { includeCredentials: true, remote });

      await fsPromises.mkdir(parentPath, { recursive: true });
      try {
        await fsPromises.access(resolvedDestination);
        return res.status(409).json({ error: 'Destination path already exists' });
      } catch (error) {
        if (!error || error.code !== 'ENOENT') {
          throw error;
        }
      }

      const runCloneGit = (args, cwd, env) => new Promise((resolve, reject) => {
        const child = spawn(resolveGitBinaryForSpawn(), args, {
          cwd,
          windowsHide: true,
          stdio: ['ignore', 'pipe', 'pipe'],
          env: {
            ...env,
            PATH: buildAugmentedPath ? buildAugmentedPath(env.PATH || '') : env.PATH,
            GIT_TERMINAL_PROMPT: '0',
          },
        });

        let stdout = '';
        let stderr = '';
        child.stdout.on('data', (data) => { stdout += data.toString(); });
        child.stderr.on('data', (data) => { stderr += data.toString(); });
        child.on('error', reject);
        child.on('close', (code) => {
          const combined = `${stdout}\n${stderr}`.trim();
          if (code === 0) {
            resolve(combined);
            return;
          }
          const message = combined || `git clone failed with exit code ${code}`;
          reject(new Error(message));
        });
      });
      const output = await runCloneGit(gitArgs, parentPath, gitEnv);

      if (gitEnv.DEVRYAN_GIT_ASKPASS_TOKEN) {
        // The host's post-checkout hook, which the clone skipped, runs as Git
        // runs it after a clone, without the token. An empty repository has no
        // checkout.
        try {
          const hookEnv = await buildGitEnv(resolvedDestination);
          const head = await runCloneGit(['rev-parse', '--verify', '--quiet', 'HEAD'], resolvedDestination, hookEnv).catch(() => '');
          if (head) {
            await runCloneGit(
              ['hook', 'run', '--ignore-missing', 'post-checkout', '--', '0'.repeat(head.length), head, '1'],
              resolvedDestination,
              hookEnv,
            );
          }
        } catch (error) {
          console.warn('The post-checkout hook failed after clone:', error);
        }
      }

      if (identity?.userName && identity?.userEmail) {
        try {
          const { setLocalIdentity } = await import('../git/index.js');
          await setLocalIdentity(resolvedDestination, identity);
        } catch (error) {
          console.warn('Failed to apply git identity after clone:', error);
        }
      }

      return res.json({ success: true, path: resolvedDestination, output: withoutAddressUsers(output) });
    } catch (error) {
      console.error('Failed to clone repository:', error);
      return res.status(500).json({ error: withoutAddressUsers(error.message) || 'Failed to clone repository' });
    }
  });

  app.get('/api/fs/stat', async (req, res) => {
    const filePath = typeof req.query.path === 'string' ? req.query.path.trim() : '';
    const optional = req.query.optional === 'true';
    if (!filePath) {
      return res.status(400).json({ error: 'Path is required' });
    }

    const optionalMiss = () => res.json({
      path: normalizeDirectoryPath(filePath) || filePath,
      exists: false,
      isFile: false,
      size: 0,
    });

    try {
      const resolved = await resolveReadPathFromContext({
        req,
        targetPath: filePath,
        resolveProjectDirectory,
        path,
        os,
        normalizeDirectoryPath,
        devryanUserConfigRoot,
      });
      if (!resolved.ok) {
        if (optional) {
          return optionalMiss();
        }
        return res.status(400).json({ error: resolved.error });
      }

      const [canonicalPath, canonicalBase] = await Promise.all([
        fsPromises.realpath(resolved.resolved),
        fsPromises.realpath(resolved.base).catch(() => path.resolve(resolved.base)),
      ]);

      if (!isPathWithinRoot(canonicalPath, canonicalBase, path, os) || !await isDirectoryAllowed(req.principal, canonicalPath)) {
        if (optional) {
          return optionalMiss();
        }
        return res.status(403).json({ error: 'Access to file denied' });
      }

      const stats = await withRealParent(canonicalPath, (place) => (
        isLimitedPrincipal(req.principal) ? fsPromises.lstat(place) : fsPromises.stat(place)
      ), { principal: req.principal });
      if (!stats.isFile()) {
        if (optional) {
          return optionalMiss();
        }
        return res.status(400).json({ error: 'Specified path is not a file' });
      }

      return res.json({ path: canonicalPath, exists: true, isFile: true, size: stats.size, mtimeMs: stats.mtimeMs, ctimeMs: stats.ctimeMs });
    } catch (error) {
      const err = error;
      if (err && typeof err === 'object' && err.code === 'ENOENT') {
        if (optional) {
          return optionalMiss();
        }
        return res.status(404).json({ error: 'File not found' });
      }
      if (err && typeof err === 'object' && err.code === 'EACCES') {
        if (optional) {
          return optionalMiss();
        }
        return res.status(403).json({ error: 'Access to file denied' });
      }
      console.error('Failed to stat file:', error);
      return res.status(500).json({ error: (error && error.message) || 'Failed to stat file' });
    }
  });

  app.get('/api/fs/read', async (req, res) => {
    const filePath = typeof req.query.path === 'string' ? req.query.path.trim() : '';
    const optional = req.query.optional === 'true';
    if (!filePath) {
      return res.status(400).json({ error: 'Path is required' });
    }

    try {
      const resolved = await resolveReadPathFromContext({
        req,
        targetPath: filePath,
        resolveProjectDirectory,
        path,
        os,
        normalizeDirectoryPath,
        devryanUserConfigRoot,
      });
      if (!resolved.ok) {
        return res.status(400).json({ error: resolved.error });
      }

      const [canonicalPath, canonicalBase] = await Promise.all([
        fsPromises.realpath(resolved.resolved),
        fsPromises.realpath(resolved.base).catch(() => path.resolve(resolved.base)),
      ]);

      if (!isPathWithinRoot(canonicalPath, canonicalBase, path, os) || !await isDirectoryAllowed(req.principal, canonicalPath)) {
        return res.status(403).json({ error: 'Access to file denied' });
      }

      const stats = await fsPromises.stat(canonicalPath);
      if (!stats.isFile()) {
        return res.status(400).json({ error: 'Specified path is not a file' });
      }

      const result = await readVersionedFile(canonicalPath, { open: openRealFile });
      res.set('X-DevRyan-File-Version', result.version);
      res.set('X-DevRyan-File-Complete', result.complete ? '1' : '0');
      return res.type('text/plain').send(result.bytes.toString('utf8'));
    } catch (error) {
      const err = error;
      if (err && typeof err === 'object' && err.code === 'ENOENT') {
        if (optional) {
          return res.type('text/plain').send('');
        }
        return res.status(404).json({ error: 'File not found' });
      }
      if (err && typeof err === 'object' && err.code === 'EACCES') {
        return res.status(403).json({ error: 'Access to file denied' });
      }
      console.error('Failed to read file:', error);
      return res.status(500).json({ error: (error && error.message) || 'Failed to read file' });
    }
  });

  app.get('/api/fs/raw', async (req, res) => {
    const filePath = typeof req.query.path === 'string' ? req.query.path.trim() : '';
    const assetGrant = typeof req.query.assetGrant === 'string' ? req.query.assetGrant.trim() : '';
    if (!filePath) {
      return res.status(400).json({ error: 'Path is required' });
    }

    try {
      let canonicalPath;
      if (assetGrant) {
        canonicalPath = await fsPromises.realpath(path.resolve(filePath));
        if (!IMAGE_ASSET_GRANT_EXTENSIONS.has(path.extname(canonicalPath).toLowerCase())) {
          return res.status(403).json({ error: 'Image asset grant does not allow this format' });
        }
        const authorized = typeof authorizeImageAssetGrant === 'function'
          && await authorizeImageAssetGrant({
            token: assetGrant,
            principal: req.principal,
            canonicalPath,
          });
        if (!authorized) {
          return res.status(403).json({ error: 'Image asset grant is invalid or expired' });
        }
      } else {
        const resolved = await resolveReadPathFromContext({
          req,
          targetPath: filePath,
          resolveProjectDirectory,
          path,
          os,
          normalizeDirectoryPath,
          devryanUserConfigRoot,
        });
        if (!resolved.ok) {
          return res.status(400).json({ error: resolved.error });
        }

        const [resolvedCanonicalPath, canonicalBase] = await Promise.all([
          fsPromises.realpath(resolved.resolved),
          fsPromises.realpath(resolved.base).catch(() => path.resolve(resolved.base)),
        ]);
        if (!isPathWithinRoot(resolvedCanonicalPath, canonicalBase, path, os) || !await isDirectoryAllowed(req.principal, resolvedCanonicalPath)) {
          return res.status(403).json({ error: 'Access to file denied' });
        }
        canonicalPath = resolvedCanonicalPath;
      }

      const stats = await fsPromises.stat(canonicalPath);
      if (!stats.isFile()) {
        return res.status(400).json({ error: 'Specified path is not a file' });
      }

      const ext = path.extname(canonicalPath).toLowerCase();
      const mimeMap = {
        '.png': 'image/png',
        '.jpg': 'image/jpeg',
        '.jpeg': 'image/jpeg',
        '.gif': 'image/gif',
        '.svg': 'image/svg+xml',
        '.webp': 'image/webp',
        '.ico': 'image/x-icon',
        '.bmp': 'image/bmp',
        '.avif': 'image/avif',
      };
      const mimeType = mimeMap[ext] || 'application/octet-stream';

      const download = req.query.download === 'true';
      if (download) {
        const fileName = path.basename(canonicalPath);
        res.setHeader('Content-Disposition', formatContentDispositionAttachment(fileName));
      }

      const content = await readRealFile(canonicalPath);
      res.setHeader('Cache-Control', 'no-store');
      return res.type(mimeType).send(content);
    } catch (error) {
      const err = error;
      if (err && typeof err === 'object' && err.code === 'ENOENT') {
        return res.status(404).json({ error: 'File not found' });
      }
      if (err && typeof err === 'object' && err.code === 'EACCES') {
        return res.status(403).json({ error: 'Access to file denied' });
      }
      console.error('Failed to read raw file:', error);
      return res.status(500).json({ error: (error && error.message) || 'Failed to read file' });
    }
  });

  app.post('/api/fs/write', async (req, res) => {
    const { path: filePath, content, expectedVersion } = req.body || {};
    if (!filePath || typeof filePath !== 'string') {
      return res.status(400).json({ error: 'Path is required' });
    }
    if (typeof content !== 'string') {
      return res.status(400).json({ error: 'Content is required' });
    }

    try {
      const resolved = await resolveMutationPathFromContext({
        req,
        targetPath: filePath,
        resolveProjectDirectory,
        path,
        os,
        normalizeDirectoryPath,
        devryanUserConfigRoot,
        fsPromises,
      });
      if (!resolved.ok) {
        return res.status(resolved.status).json({ error: resolved.error });
      }

      const version = await withRealParent(resolved.resolved, (place) => writeVersionedFile(place, content, expectedVersion, {
        name: resolved.resolved, noFollow: isLimitedPrincipal(req.principal),
      }), { principal: req.principal, create: true });
      return res.json({ success: true, path: resolved.resolved, version });
    } catch (error) {
      // ELOOP: a link stands where the file should be.
      if (error?.code === 'EACCES' || error?.code === 'ELOOP') {
        return res.status(403).json({ error: 'Access denied' });
      }
      if (error?.code === 'FILE_VERSION_CONFLICT') return res.status(409).json({ code: error.code, error: error.message });
      console.error('Failed to write file:', error);
      return res.status(500).json({ error: (error && error.message) || 'Failed to write file' });
    }
  });

  app.post('/api/fs/delete', async (req, res) => {
    const { path: targetPath } = req.body || {};
    if (!targetPath || typeof targetPath !== 'string') {
      return res.status(400).json({ error: 'Path is required' });
    }

    try {
      const resolved = await resolveMutationPathFromContext({
        req,
        targetPath,
        resolveProjectDirectory,
        path,
        os,
        normalizeDirectoryPath,
        devryanUserConfigRoot,
        fsPromises,
      });
      if (!resolved.ok) {
        return res.status(resolved.status).json({ error: resolved.error });
      }

      await withRealParent(resolved.resolved, (place) => fsPromises.rm(place, { recursive: true, force: true }), { principal: req.principal })
        // Nothing to delete is no failure.
        .catch((error) => { if (error.code !== 'ENOENT') throw error; });
      return res.json({ success: true, path: resolved.resolved });
    } catch (error) {
      const err = error;
      if (err && typeof err === 'object' && err.code === 'ENOENT') {
        return res.status(404).json({ error: 'File or directory not found' });
      }
      if (err && typeof err === 'object' && err.code === 'EACCES') {
        return res.status(403).json({ error: 'Access denied' });
      }
      console.error('Failed to delete path:', error);
      return res.status(500).json({ error: (error && error.message) || 'Failed to delete path' });
    }
  });

  app.post('/api/fs/rename', async (req, res) => {
    const { oldPath, newPath } = req.body || {};
    if (!oldPath || typeof oldPath !== 'string') {
      return res.status(400).json({ error: 'oldPath is required' });
    }
    if (!newPath || typeof newPath !== 'string') {
      return res.status(400).json({ error: 'newPath is required' });
    }

    try {
      const resolvedOld = await resolveMutationPathFromContext({
        req,
        targetPath: oldPath,
        resolveProjectDirectory,
        path,
        os,
        normalizeDirectoryPath,
        devryanUserConfigRoot,
        fsPromises,
      });
      if (!resolvedOld.ok) {
        return res.status(resolvedOld.status).json({ error: resolvedOld.error });
      }

      const resolvedNew = await resolveMutationPathFromContext({
        req,
        targetPath: newPath,
        resolveProjectDirectory,
        path,
        os,
        normalizeDirectoryPath,
        devryanUserConfigRoot,
        fsPromises,
      });
      if (!resolvedNew.ok) {
        return res.status(resolvedNew.status).json({ error: resolvedNew.error });
      }

      if (resolvedOld.canonicalBase !== resolvedNew.canonicalBase) {
        return res.status(400).json({ error: 'Source and destination must share the same workspace root' });
      }

      await withRealParent(resolvedOld.resolved, (from) => (
        withRealParent(resolvedNew.resolved, (to) => fsPromises.rename(from, to), { principal: req.principal })
      ), { principal: req.principal });
      return res.json({ success: true, path: resolvedNew.resolved });
    } catch (error) {
      const err = error;
      if (err && typeof err === 'object' && err.code === 'ENOENT') {
        return res.status(404).json({ error: 'Source path not found' });
      }
      if (err && typeof err === 'object' && err.code === 'EACCES') {
        return res.status(403).json({ error: 'Access denied' });
      }
      console.error('Failed to rename path:', error);
      return res.status(500).json({ error: (error && error.message) || 'Failed to rename path' });
    }
  });

  app.post('/api/fs/reveal', async (req, res) => {
    const { path: targetPath } = req.body || {};
    if (!targetPath || typeof targetPath !== 'string') {
      return res.status(400).json({ error: 'Path is required' });
    }

    try {
      const resolved = path.resolve(targetPath.trim());
      await fsPromises.access(resolved);

      const platform = process.platform;
      if (platform === 'darwin') {
        const stat = await fsPromises.stat(resolved);
        if (stat.isDirectory()) {
          spawn('open', [resolved], { env: withoutLaunchSecrets(process.env), windowsHide: true, stdio: 'ignore', detached: true }).unref();
        } else {
          spawn('open', ['-R', resolved], { env: withoutLaunchSecrets(process.env), windowsHide: true, stdio: 'ignore', detached: true }).unref();
        }
      } else if (platform === 'win32') {
        const stat = await fsPromises.stat(resolved);
        const escapedPath = resolved.replace(/'/g, "''");
        const explorerArg = stat.isDirectory() ? escapedPath : `/select,${escapedPath}`;
        const command = `Start-Process -FilePath explorer.exe -ArgumentList '${explorerArg}'`;
        await new Promise((resolve, reject) => {
          const child = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', command], {
            env: withoutLaunchSecrets(process.env),
            windowsHide: true,
            stdio: 'ignore',
          });
          child.once('error', reject);
          child.once('exit', (code) => {
            if (code === 0) {
              resolve();
              return;
            }
            reject(new Error(`Explorer launch failed with code ${code ?? 'unknown'}`));
          });
        });
      } else {
        const stat = await fsPromises.stat(resolved);
        const dir = stat.isDirectory() ? resolved : path.dirname(resolved);
        spawn('xdg-open', [dir], { env: withoutLaunchSecrets(process.env), windowsHide: true, stdio: 'ignore', detached: true }).unref();
      }

      return res.json({ success: true, path: resolved });
    } catch (error) {
      const err = error;
      if (err && typeof err === 'object' && err.code === 'ENOENT') {
        return res.status(404).json({ error: 'Path not found' });
      }
      console.error('Failed to reveal path:', error);
      return res.status(500).json({ error: (error && error.message) || 'Failed to reveal path' });
    }
  });

  app.post('/api/fs/exec', requireUnlimitedAccess, async (req, res) => {
    const { commands, cwd, background } = req.body || {};
    if (!Array.isArray(commands) || commands.length === 0) {
      return res.status(400).json({ error: 'Commands array is required' });
    }
    if (!cwd || typeof cwd !== 'string') {
      return res.status(400).json({ error: 'Working directory (cwd) is required' });
    }

    pruneExecJobs();

    try {
      const resolvedCwdResult = await resolveExecCwdFromContext({
        req,
        cwd,
        resolveProjectDirectory,
        path,
        os,
        normalizeDirectoryPath,
        devryanUserConfigRoot,
        fsPromises,
      });
      if (!resolvedCwdResult.ok) {
        return res.status(resolvedCwdResult.status).json({ error: resolvedCwdResult.error });
      }

      const resolvedCwd = resolvedCwdResult.resolvedCwd;
      const shell = process.env.SHELL || (process.platform === 'win32' ? 'cmd.exe' : '/bin/sh');
      const shellFlag = process.platform === 'win32' ? '/c' : '-c';

      const jobId = crypto.randomUUID();
      const job = {
        jobId,
        status: 'queued',
        success: null,
        commands,
        resolvedCwd,
        shell,
        shellFlag,
        results: [],
        startedAt: Date.now(),
        finishedAt: null,
        updatedAt: Date.now(),
        enableDeterministicGitReadCache: background !== true && commands.length === 1,
      };

      execJobs.set(jobId, job);

      const isBackground = background === true;
      if (isBackground) {
        void runExecJob(job).catch((error) => {
          job.status = 'done';
          job.success = false;
          job.results = Array.isArray(job.results) ? job.results : [];
          job.results.push({
            command: '',
            success: false,
            error: (error && error.message) || 'Command execution failed',
          });
          job.finishedAt = Date.now();
          job.updatedAt = Date.now();
        });

        return res.status(202).json({
          jobId,
          status: 'running',
        });
      }

      await runExecJob(job);
      return res.json({
        jobId,
        status: job.status,
        success: job.success === true,
        results: job.results,
      });
    } catch (error) {
      console.error('Failed to execute commands:', error);
      return res.status(500).json({ error: (error && error.message) || 'Failed to execute commands' });
    }
  });

  app.get('/api/fs/exec/:jobId', requireUnlimitedAccess, (req, res) => {
    const jobId = typeof req.params?.jobId === 'string' ? req.params.jobId : '';
    if (!jobId) {
      return res.status(400).json({ error: 'Job id is required' });
    }

    pruneExecJobs();

    const job = execJobs.get(jobId);
    if (!job) {
      return res.status(404).json({ error: 'Job not found' });
    }

    job.updatedAt = Date.now();
    return res.json({
      jobId: job.jobId,
      status: job.status,
      success: job.success === true,
      results: Array.isArray(job.results) ? job.results : [],
    });
  });

  app.get('/api/fs/list', async (req, res) => {
    let rawPath = typeof req.query.path === 'string' ? req.query.path.trim() : '';
    if (!rawPath) {
      // Only somebody who may see the whole host starts at its home folder.
      const limited = isLimitedPrincipal(req.principal);
      rawPath = limited ? (await resolveProjectDirectory(req)).directory : os.homedir();
      if (!rawPath) return res.status(403).json({ error: 'Access to directory denied' });
    }
    const respectGitignore = req.query.respectGitignore === 'true';
    let resolvedPath = '';

    const isPlansDirectory = (value) => {
      if (!value || typeof value !== 'string') return false;
      const normalized = value.replace(/\\/g, '/').replace(/\/+$/, '');
      return normalized.endsWith('/.opencode/plans') || normalized.endsWith('.opencode/plans');
    };

    try {
      resolvedPath = path.resolve(normalizeDirectoryPath(rawPath));

      // What is listed is the folder that was opened, whatever takes its name meanwhile.
      return await withRealFolder(resolvedPath, async (place) => {
        const stats = await fsPromises.stat(place);
        if (!stats.isDirectory()) {
          return res.status(400).json({ error: 'Specified path is not a directory' });
        }

        const dirents = await fsPromises.readdir(place, { withFileTypes: true });
        const ignoredPaths = new Set();
        if (respectGitignore) {
          try {
            const pathsToCheck = dirents.map((d) => d.name);
            if (pathsToCheck.length > 0) {
              try {
                const { buildGitEnv } = await import('../git/index.js');
                const gitEnv = await buildGitEnv(resolvedPath, { read: true });
                const result = await new Promise((resolve) => {
                  const child = spawn(resolveGitBinaryForSpawn(), ['check-ignore', '--', ...pathsToCheck], {
                    cwd: place,
                    env: gitEnv,
                    windowsHide: true,
                    stdio: ['ignore', 'pipe', 'pipe'],
                  });

                  let stdout = '';
                  child.stdout.on('data', (data) => { stdout += data.toString(); });
                  child.on('close', () => resolve(stdout));
                  child.on('error', () => resolve(''));
                });

                result.split('\n').filter(Boolean).forEach((name) => {
                  const fullPath = path.join(resolvedPath, name.trim());
                  ignoredPaths.add(fullPath);
                });
              } catch {
              }
            }
          } catch {
          }
        }

        const entries = await Promise.all(
          dirents.map(async (dirent) => {
            const entryPath = path.join(resolvedPath, dirent.name);
            if (respectGitignore && ignoredPaths.has(entryPath)) {
              return null;
            }

            let isDirectory = dirent.isDirectory();
            const isSymbolicLink = dirent.isSymbolicLink();

            if (!isDirectory && isSymbolicLink) {
              try {
                const linkStats = await fsPromises.stat(path.join(place, dirent.name));
                isDirectory = linkStats.isDirectory();
              } catch {
                isDirectory = false;
              }
            }

            return {
              name: dirent.name,
              path: entryPath,
              isDirectory,
              isFile: dirent.isFile(),
              isSymbolicLink,
            };
          })
        );

        return res.json({
          path: resolvedPath,
          entries: entries.filter(Boolean),
        });
      }, { principal: req.principal });
    } catch (error) {
      const err = error;
      const code = err && typeof err === 'object' && 'code' in err ? err.code : undefined;
      const isPlansPath = code === 'ENOENT' && (isPlansDirectory(resolvedPath) || isPlansDirectory(rawPath));
      if (code === 'ENOTDIR') return res.status(400).json({ error: 'Specified path is not a directory' });
      if (code !== 'ENOENT') {
        console.error('Failed to list directory:', error);
      }
      if (code === 'ENOENT') {
        if (isPlansPath) {
          return res.json({ path: resolvedPath || rawPath, entries: [] });
        }
        return res.status(404).json({ error: 'Directory not found' });
      }
      if (code === 'EACCES') {
        return res.status(403).json({ error: 'Access to directory denied' });
      }
      return res.status(500).json({ error: (error && error.message) || 'Failed to list directory' });
    }
  });
};
