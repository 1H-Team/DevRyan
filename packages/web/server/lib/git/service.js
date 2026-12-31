import { simpleGit } from 'simple-git';
import { backgroundGitSignal, createGitReadCoordinator } from './read-coordinator.js';
import { assertCommitName, assertGitValue, assertOptionalCommitName, assertOptionalGitValue, assertWorktreeAddArgs, gitFlags, invalidArgument } from './arguments.js';
import { openRealFile, readRealFile, withRealFolder } from '../fs/real-file.js';
import { explainMissingObject, isPartialCloneError } from './partial-clone.js';
import { diffPathspecs, hasLimitedAccess, projectPathspecs, realProjectFolder, resolveProjectPath } from './project-path.js';
import { assertProjectRepository } from './project-repository.js';
import { withoutAddressUser, withoutAddressUsers } from './remote-address.js';
import { parsePushResult, pushHookFailureDetails, pushHookFailureSummary, pushRejectedMessage, scrubGitOutput } from './push-result.js';
import { currentHunkPatch } from './hunk-validation.js';
import { withGitIndexQueue } from './index-queue.js';
import { boundedUntracked, fileStatusVersion, parseNumstat } from './status-details.js';
import { readGitOperationState, assertGitRemoteReady, gitStateError } from './operation-state.js';
import { AsyncLocalStorage } from 'node:async_hooks';
import crypto from 'node:crypto';
import fs from 'fs';
import path from 'path';
import os from 'os';
import { execFile, spawn } from 'child_process';
import { inspect, promisify } from 'util';

import {
  GIT_CONFIGURED_HOOKS_ARGS,
  GIT_READ_DIFF_FLAGS,
  disabledConfiguredHooks,
  gitReadEnv,
  createPostCheckoutHookRunner,
  createWorktreeBootstrapRuntime,
  UNKNOWN_WORKTREE_OWNER,
} from '@devryan/harness-runtime';
import { populateWorktreeWithLockRecovery } from './worktree-lock-recovery.js';
import { withIndexLockRetry, withIndexLockRetryResult } from './index-lock-retry.js';
import { managedGitProcessEnv } from '../managed-process-env.js';
import { normalizeLogicalBranchName } from '../multi-user/branch-target.js';
import { getRequestPrincipal } from '../multi-user/request-context.js';
import { getGitHubAuthById } from '../github/auth.js';
import { resolveDevRyanDataRoot } from '@devryan/shared-runtime/node/data-root.js';
import { withoutLaunchSecrets } from '@devryan/shared-runtime/lib/launch-secret-names.js';

const fsp = fs.promises;
const execFileAsync = promisify(execFile);
const gpgconfCandidates = ['gpgconf', '/opt/homebrew/bin/gpgconf', '/usr/local/bin/gpgconf'];
let resolvedGitBinary = null;
let worktreeBootstrapRuntime = null;
let worktreeBootstrapInitialization = null;
let gitAskPassHelperPromise = null;

const isExecutableFile = (candidate) => {
  if (typeof candidate !== 'string' || candidate.trim().length === 0) {
    return false;
  }
  try {
    const stat = fs.statSync(candidate);
    if (!stat.isFile()) {
      return false;
    }
    if (process.platform === 'win32') {
      const ext = path.extname(candidate).toLowerCase();
      return ext.length === 0 || ext === '.exe' || ext === '.cmd' || ext === '.bat' || ext === '.com';
    }
    fs.accessSync(candidate, fs.constants.X_OK);
    return true;
  } catch {
    return false;
  }
};

const normalizeGitExecutableCandidate = (candidate) => {
  if (typeof candidate !== 'string') {
    return null;
  }
  const trimmed = candidate.trim();
  if (!trimmed) {
    return null;
  }

  const ext = path.extname(trimmed).toLowerCase();
  if (ext === '.cmd' || ext === '.bat' || ext === '.com') {
    const exeCandidate = trimmed.slice(0, -ext.length) + '.exe';
    if (isExecutableFile(exeCandidate)) {
      return exeCandidate;
    }
  }

  return trimmed;
};

const listPathExecutableCandidates = (binaryName) => {
  const currentPath = process.env.PATH || '';
  const seen = new Set();
  const matches = [];
  for (const segment of currentPath.split(path.delimiter)) {
    const dir = typeof segment === 'string' ? segment.trim() : '';
    if (!dir || seen.has(dir)) {
      continue;
    }
    seen.add(dir);
    matches.push(path.join(dir, binaryName));
  }
  return matches;
};

const listWindowsGitInstallCandidates = () => {
  const roots = [
    process.env.ProgramFiles,
    process.env['ProgramFiles(x86)'],
    process.env.LocalAppData,
  ]
    .map((value) => (typeof value === 'string' ? value.trim() : ''))
    .filter(Boolean);

  const candidates = [];
  for (const root of roots) {
    candidates.push(path.join(root, 'Git', 'cmd', 'git.exe'));
    candidates.push(path.join(root, 'Git', 'bin', 'git.exe'));
    candidates.push(path.join(root, 'Git', 'mingw64', 'bin', 'git.exe'));
    candidates.push(path.join(root, 'Programs', 'Git', 'cmd', 'git.exe'));
    candidates.push(path.join(root, 'Programs', 'Git', 'bin', 'git.exe'));
  }
  return candidates;
};

const resolveGitBinary = () => {
  if (process.platform !== 'win32') {
    return 'git';
  }
  if (resolvedGitBinary) {
    return resolvedGitBinary;
  }

  const explicit = [process.env.GIT_BINARY, process.env.DEVRYAN_GIT_BINARY]
    .map((value) => (typeof value === 'string' ? value.trim() : ''))
    .filter(Boolean);
  for (const candidate of explicit) {
    if (isExecutableFile(candidate)) {
      resolvedGitBinary = candidate;
      return resolvedGitBinary;
    }
  }

  const discovered = [
    ...listPathExecutableCandidates('git.exe'),
    ...listPathExecutableCandidates('git'),
    ...listWindowsGitInstallCandidates(),
  ]
    .map(normalizeGitExecutableCandidate)
    .filter(Boolean)
    .filter((candidate) => isExecutableFile(candidate));

  const preferredExe = discovered.find((candidate) => candidate.toLowerCase().endsWith('.exe'));
  resolvedGitBinary = preferredExe || discovered[0] || 'git.exe';
  return resolvedGitBinary;
};

const getGitBinary = () => resolveGitBinary();

/**
 * Escape an SSH key path for use in core.sshCommand.
 * Handles Windows/Unix differences and prevents command injection.
 */
function escapeSshKeyPath(sshKeyPath) {
  const isWindows = process.platform === 'win32';
  
  // Normalize path first on Windows (convert backslashes to forward slashes)
  let normalizedPath = sshKeyPath;
  if (isWindows) {
    normalizedPath = sshKeyPath.replace(/\\/g, '/');
  }
  
  // Validate: reject paths with characters that could enable injection
  // Allow only alphanumeric, path separators, dots, dashes, underscores, spaces, and colons (for Windows drives)
  // Note: backslash is not in this list since we've already normalized Windows paths
  const dangerousChars = /[`$!"';&|<>(){}[\]*?#~]/;
  if (dangerousChars.test(normalizedPath)) {
    throw new Error(`SSH key path contains invalid characters: ${sshKeyPath}`);
  }

  if (isWindows) {
    // On Windows, Git (via MSYS/MinGW) expects Unix-style paths
    // Convert "C:/path" to "/c/path" for MSYS compatibility
    let unixPath = normalizedPath;
    const driveMatch = unixPath.match(/^([A-Za-z]):\//);
    if (driveMatch) {
      unixPath = `/${driveMatch[1].toLowerCase()}${unixPath.slice(2)}`;
    }
    
    // Use single quotes for the path (prevents shell interpretation)
    return `'${unixPath}'`;
  } else {
    // On Unix, use single quotes and escape any single quotes in the path
    // Single quotes prevent all shell interpretation except for single quotes themselves
    const escaped = normalizedPath.replace(/'/g, "'\\''");
    return `'${escaped}'`;
  }
}

/**
 * Build the SSH command string for git config
 */
function buildSshCommand(sshKeyPath) {
  const escapedPath = escapeSshKeyPath(sshKeyPath);
  return `ssh -i ${escapedPath} -o IdentitiesOnly=yes`;
}

const isSocketPath = async (candidate) => {
  if (!candidate || typeof candidate !== 'string') {
    return false;
  }
  try {
    const stat = await fsp.stat(candidate);
    return typeof stat.isSocket === 'function' && stat.isSocket();
  } catch {
    return false;
  }
};

const resolveSshAuthSock = async () => {
  const existing = (process.env.SSH_AUTH_SOCK || '').trim();
  if (existing) {
    return existing;
  }

  if (process.platform === 'win32') {
    return null;
  }

  const gpgSock = path.join(os.homedir(), '.gnupg', 'S.gpg-agent.ssh');
  if (await isSocketPath(gpgSock)) {
    return gpgSock;
  }

  const runGpgconf = async (args) => {
    for (const candidate of gpgconfCandidates) {
      try {
        const { stdout } = await execFileAsync(candidate, args, { env: withoutLaunchSecrets(process.env) });
        return String(stdout || '');
      } catch {
        continue;
      }
    }
    return '';
  };

  const candidate = (await runGpgconf(['--list-dirs', 'agent-ssh-socket'])).trim();
  if (candidate && await isSocketPath(candidate)) {
    return candidate;
  }

  if (candidate) {
    await runGpgconf(['--launch', 'gpg-agent']);
    const retried = (await runGpgconf(['--list-dirs', 'agent-ssh-socket'])).trim();
    if (retried && await isSocketPath(retried)) {
      return retried;
    }
  }

  return null;
};

const resolveManagedGitAssignment = (directory) => {
  const principal = getRequestPrincipal();
  if (principal?.scope !== 'managed') return { principal: null, assignment: null };
  const directoryPath = normalizeDirectoryPath(directory);
  const assignment = principal.assignments?.find((entry) => {
    if (!directoryPath) return false;
    const candidate = path.resolve(directoryPath);
    return [entry.repositoryPath, entry.worktreeContainerPath]
      .filter((value) => typeof value === 'string' && value.trim())
      .some((value) => {
        const root = path.resolve(value);
        const relative = path.relative(root, candidate);
        return relative === '' || (!relative.startsWith('..') && !path.isAbsolute(relative));
      });
  }) || null;
  return { principal, assignment };
};

const assertBranchCreationAllowed = () => {
  const principal = getRequestPrincipal();
  if (principal?.scope === 'managed' && principal.policy?.createBranches !== true) {
    const error = new Error('Branch creation is disabled by policy');
    error.statusCode = 403;
    error.code = 'BRANCH_CREATION_DISABLED';
    throw error;
  }
};

const assertManagedMutationBranch = async (directory) => {
  const { principal, assignment } = resolveManagedGitAssignment(directory);
  if (!principal) return null;
  if (!assignment) throw new Error('Directory is not assigned to this user');
  return assignment;
};

const validateManagedSourceRef = async (directory, value) => {
  const candidate = assertGitValue(String(value || '').trim(), 'Git source ref');
  if (!candidate || /[\s\\]/.test(candidate)) {
    throw new Error('Invalid Git source ref');
  }
  const verified = await runGitCommand(directory, ['rev-parse', '--verify', '--quiet', `${candidate}^{commit}`]);
  if (!verified.success) throw new Error('Git source ref does not exist');
  return candidate;
};

const getCheckedOutBranch = async (git) => {
  const branch = String(await git.raw(['symbolic-ref', '--quiet', '--short', 'HEAD'])).trim();
  if (!branch) throw new Error('Git operation requires a checked-out branch');
  return assertGitValue(branch, 'Branch');
};

const normalizeManagedBranchName = (value) => String(value || '')
  .trim()
  .replace(/^refs\/heads\//, '')
  .replace(/^heads\//, '')
  .replace(/^refs\/remotes\/[^/]+\//, '')
  .replace(/^remotes\/[^/]+\//, '');

const normalizeManagedFetchBranch = async (directory, value) => {
  const branch = assertGitValue(normalizeManagedBranchName(value), 'Branch');
  if (!branch) {
    throw new Error('Invalid Git branch for fetch');
  }
  const valid = await runGitCommand(directory, ['check-ref-format', `refs/heads/${branch}`]);
  if (!valid.success) {
    throw new Error('Invalid Git branch for fetch');
  }
  return branch;
};

const managedRemote = (assignment) => assertGitValue(assignment.remoteUrl || 'origin', 'Remote');

const managedAssignmentsShareProject = (left, right) => {
  if (left?.projectId && right?.projectId) return left.projectId === right.projectId;
  if (!left?.repositoryPath || !right?.repositoryPath) return false;
  return path.resolve(left.repositoryPath) === path.resolve(right.repositoryPath);
};

const assertManagedFetchBranchAllowed = async ({ directory, principal, assignment, currentBranch, requestedBranch }) => {
  const branch = requestedBranch
    ? await normalizeManagedFetchBranch(directory, requestedBranch)
    : currentBranch;
  if (branch === currentBranch || principal.role === 'admin') return branch;

  const granted = (principal.assignments || []).some((candidate) => (
    managedAssignmentsShareProject(assignment, candidate)
    && normalizeManagedBranchName(candidate.branchName) === branch
  ));
  if (!granted) {
    throw new Error('Managed workspaces may only fetch the checked-out branch or another assigned branch');
  }
  return branch;
};

// DevRyan's askpass helper. Git runs it with one prompt, such as
// `Username for 'https://github.com': `, naming the URL the credential is for
// after any `insteadOf` rewrite or redirect. It answers only Git's username
// and password prompts for https://github.com (the host in any letter case,
// with no port), with `x-access-token` and DEVRYAN_GIT_ASKPASS_TOKEN, and
// fails every other prompt, so the token never reaches another host, a proxy
// or a plain-HTTP URL. With credential.useHttpPath the prompt also names the
// path. Neither the username nor the path may contain `@`: Git versions that
// print the username in prompts undecoded would otherwise let one such as
// `x-access-token@github.com/x` pass for github.com. The Windows helper
// answers only `Username for 'https://github.com': ` and
// `Password for 'https://x-access-token@github.com': `, in any letter case.
//
// Before it answers, the helper asks Git which scope sets the certificate and
// address settings below, in the repository that Git is contacting github.com
// for (a submodule's own during a recursive fetch). It fails when that
// repository sets one, because such a setting can put another server behind
// the name github.com.
const TOKEN_REFUSED_SETTINGS = '^http\\.(.*\\.)?(sslverify|sslcainfo|sslcapath|curloptresolve)$';

const GIT_ASKPASS_HELPER_SOURCE = [
  '#!/bin/sh',
  '[ -n "${DEVRYAN_GIT_ASKPASS_TOKEN:-}" ] || exit 1',
  'case $1 in',
  `  "Username for '"*"': ") answer=x-access-token; url=\${1#"Username for '"} ;;`,
  `  "Password for '"*"': ") answer=$DEVRYAN_GIT_ASKPASS_TOKEN; url=\${1#"Password for '"} ;;`,
  '  *) exit 1 ;;',
  'esac',
  `url=\${url%"': "}`,
  'case $url in https://*) url=${url#https://} ;; *) exit 1 ;; esac',
  'authority=${url%%/*}',
  'case ${url#"$authority"} in *@*) exit 1 ;; esac',
  'case $authority in',
  '  [Gg][Ii][Tt][Hh][Uu][Bb].[Cc][Oo][Mm]) ;;',
  "  *@[Gg][Ii][Tt][Hh][Uu][Bb].[Cc][Oo][Mm]) case ${authority%@*} in ''|*@*) exit 1 ;; esac ;;",
  '  *) exit 1 ;;',
  'esac',
  `settings=$(git config --show-scope --name-only --get-regexp '${TOKEN_REFUSED_SETTINGS}' 2>/dev/null)`,
  '[ $? -le 1 ] || exit 1',
  'case "|$settings" in',
  `  '|local'*|'|worktree'*|*'`,
  `local'*|*'`,
  `worktree'*) echo "The GitHub account was not used: the repository's own configuration sets http certificate or address settings." >&2; exit 1 ;;`,
  'esac',
  `printf '%s\\n' "$answer"`,
  '',
].join('\n');

const GIT_ASKPASS_HELPER_WINDOWS_SOURCE = [
  '@echo off',
  'setlocal DisableDelayedExpansion',
  'set "request=%~1"',
  'setlocal EnableDelayedExpansion',
  'if not defined DEVRYAN_GIT_ASKPASS_TOKEN exit /b 1',
  `if /I "!request!"=="Username for 'https://github.com': " (echo x-access-token& exit /b 0)`,
  `if /I "!request!"=="Password for 'https://x-access-token@github.com': " (echo !DEVRYAN_GIT_ASKPASS_TOKEN!& exit /b 0)`,
  'exit /b 1',
  '',
].join('\r\n');

const ensureGitAskPassHelper = async () => {
  if (gitAskPassHelperPromise) return gitAskPassHelperPromise;
  gitAskPassHelperPromise = (async () => {
    const dataDirectory = resolveDevRyanDataRoot();
    const runtimeDirectory = path.join(dataDirectory, 'runtime');
    await fsp.mkdir(runtimeDirectory, { recursive: true, mode: 0o700 });
    if (process.platform === 'win32') {
      const helperPath = path.join(runtimeDirectory, 'git-askpass.cmd');
      await fsp.writeFile(helperPath, GIT_ASKPASS_HELPER_WINDOWS_SOURCE, { encoding: 'utf8', mode: 0o700 });
      return helperPath;
    }
    const helperPath = path.join(runtimeDirectory, 'git-askpass');
    await fsp.writeFile(helperPath, GIT_ASKPASS_HELPER_SOURCE, { encoding: 'utf8', mode: 0o700 });
    await fsp.chmod(helperPath, 0o700);
    return helperPath;
  })().catch((error) => {
    gitAskPassHelperPromise = null;
    throw error;
  });
  return gitAskPassHelperPromise;
};

// `git -c credential.helper= -c core.askPass= -c protocol.ssh.allow=never`, in
// the variable that carries `-c` settings to Git's own children such as
// git-remote-https. The empty helper clears every configured one (system,
// global, URL-scoped, repository); the empty core.askPass also stops Git
// falling back to SSH_ASKPASS. Git refuses the SSH transport after any URL
// rewrite, so ssh never starts with the host's agent, keys or SSH config.
// simple-git refuses `-c` arguments and GIT_CONFIG_COUNT pairs that name
// credential.helper or protocol.*.allow unless allowUnsafeCredentialHelper or
// allowUnsafeProtocolOverride is set, which would allow them in every
// argument; this variable has its own option below.
const ISOLATED_CREDENTIAL_CONFIG = "'credential.helper=' 'core.askPass=' 'protocol.ssh.allow=never'";

// Events of the hooks a network command, its maintenance or a clone can run.
const TOKEN_COMMAND_HOOK_EVENTS = [
  'reference-transaction', 'pre-push', 'post-checkout', 'post-merge', 'post-rewrite', 'pre-auto-gc', 'post-index-change',
];

// `-c` settings for a Git command that carries the token: Git starts no
// program that the repository names. `:` is the shell's no-op. Automatic
// maintenance (gc.recentObjectsHook) is left to the next command without the
// token. Transports are limited by GIT_ALLOW_PROTOCOL below, which no
// configuration can widen.
const TOKEN_COMMAND_CONFIG = [
  'core.hooksPath=/dev/null',
  ...TOKEN_COMMAND_HOOK_EVENTS.map((event) => `hook.${event}.enabled=false`),
  'core.fsmonitor=false',
  'core.alternateRefsCommand=:',
  'maintenance.auto=false',
  'gc.auto=0',
  'push.gpgSign=false',
  // The Windows askpass helper cannot check a submodule's own settings.
  ...(process.platform === 'win32' ? ['fetch.recurseSubmodules=false', 'push.recurseSubmodules=no'] : []),
].map((setting) => `'${setting}'`).join(' ');

// A command's output, also when it fails, while the environment is still being built.
// A folder that cannot be opened is not a failure of the command, and is reported.
const readGitOutput = (directory, args, env) => withRealFolder(directory, (cwd) => (
  execFileAsync(getGitBinary(), args, { cwd, env: { ...env, GIT_NO_LAZY_FETCH: '1' }, windowsHide: true })
    .then(({ stdout }) => stdout, (error) => String(error?.stdout || ''))
    .then((stdout) => stdout.replace(/\n$/, ''))
));

// The host's own folder, where only global settings are read, needs no check.
const inGitFolder = (directory, work, options) => (
  directory === globalGitDirectory ? work(directory) : withRealFolder(directory, work, options)
);

// Reads a repository's settings while its environment is still being built.
const readGitSettings = async (directory, args, env) => {
  const cwd = normalizeDirectoryPath(directory);
  const signal = backgroundGitSignal();
  try {
    const { stdout } = await inGitFolder(cwd && fs.existsSync(cwd) ? cwd : globalGitDirectory, (place) => execFileAsync(getGitBinary(), args, {
      cwd: place, env: { ...env, GIT_NO_LAZY_FETCH: '1' }, windowsHide: true, timeout: 10_000,
      ...(signal ? { signal, killSignal: 'SIGKILL' } : {}),
    }));
    return String(stdout || '');
  } catch {
    return '';
  }
};

// Whether `remote` (a name or URL; empty for the current branch's own) is on
// github.com over HTTPS after the configured URL rewrites. The askpass helper
// answers for no other host, so Git gets no token for one. Without a `remote`
// the token is attached and Git may still use only HTTPS.
const isTokenRemote = async (directory, remote, env) => {
  if (remote === undefined) return true;
  const url = await readGitSettings(directory, ['ls-remote', '--get-url', ...(remote ? ['--', remote] : [])], env);
  return /^https:\/\/(?:[^/@]*@)?github\.com\//i.test(url.trim());
};

// Refuses the token to a repository whose own configuration decides which
// certificate or address stands for github.com (see the askpass helper, which
// checks again when Git asks for the credential). The host's settings, and a
// repository's proxy, keep working: Git verifies github.com's certificate
// through a proxy. A clone has no repository yet, so it passes no directory.
const assertTokenSettingsAllowed = async (directory, env) => {
  const cwd = normalizeDirectoryPath(directory);
  if (!cwd || !fs.existsSync(cwd)) return;
  const refuse = (reason) => {
    throw createGitOperationError(`The GitHub account was not used: ${reason}`, 'GIT_CREDENTIAL_WITHHELD', 409);
  };
  let output = '';
  try {
    ({ stdout: output } = await withRealFolder(cwd, (place) => execFileAsync(
      getGitBinary(),
      ['config', '--null', '--show-scope', '--name-only', '--get-regexp', TOKEN_REFUSED_SETTINGS],
      { cwd: place, env, windowsHide: true, timeout: 10_000 },
    )));
  } catch (error) {
    // 1: no such setting.
    if (error?.code !== 1) refuse('Git could not read the repository\'s configuration.');
  }
  const fields = String(output || '').split('\0');
  for (let index = 0; index + 1 < fields.length; index += 2) {
    if (fields[index] !== 'local' && fields[index] !== 'worktree') continue;
    const setting = fields[index + 1].slice(fields[index + 1].lastIndexOf('.') + 1);
    refuse(`the repository's own configuration sets http.${setting}. Remove it there, or set it for the whole host.`);
  }
};

// The hooks defined in configuration. Git 2.54 runs those although
// core.hooksPath is empty, and does not know the per-event switches above.
const listConfiguredHooks = (directory, env) => readGitSettings(directory, GIT_CONFIGURED_HOOKS_ARGS, env);

// Set while a worktree operation that a managed user owns runs without that
// user's request, such as a retry after a restart.
const managedOwnerWork = new AsyncLocalStorage();

// `includeCredentials` attaches the account's token. Only a command that talks
// to a remote may ask for it, and names that `remote`; what follows (merge,
// rebase, checkout, ref updates) runs in an environment without it, where the
// repository's hooks and filters run as usual.
//
// `read` is for a command that only reads: no program that the repository
// names, except its clean filters, starts (`gitReadEnv`). Every function that
// shows a repository passes it, and its diffs pass GIT_READ_DIFF_FLAGS.
export const buildGitEnv = async (
  directory = null,
  { includeCredentials = false, githubAccountId = null, read = false, remote } = {},
) => {
  const { principal } = resolveManagedGitAssignment(directory);
  const managed = Boolean(principal) || managedOwnerWork.getStore() === true;
  const selectedAccountId = principal
    ? principal.githubAccountId || null
    : githubAccountId || null;
  const auth = selectedAccountId ? getGitHubAuthById(selectedAccountId) : null;
  const token = includeCredentials ? auth?.accessToken || null : null;
  // Repository code (hooks, filters) and setup commands see what Git sees.
  const env = managed || token ? managedGitProcessEnv(process.env) : { ...process.env };
  // Git sees an askpass token only when this call attaches one below.
  delete env.DEVRYAN_GIT_ASKPASS_TOKEN;
  await assertProjectRepository(directory, (args) => readGitOutput(directory, args, env));
  if (principal) {
    const authorName = auth?.user?.name || auth?.user?.login || principal.displayName || principal.email;
    const authorEmail = auth?.user?.email
      || (auth?.user?.id && auth?.user?.login
        ? `${auth.user.id}+${auth.user.login}@users.noreply.github.com`
        : principal.email);
    if (authorName) {
      env.GIT_AUTHOR_NAME = authorName;
      env.GIT_COMMITTER_NAME = authorName;
    }
    if (authorEmail) {
      env.GIT_AUTHOR_EMAIL = authorEmail;
      env.GIT_COMMITTER_EMAIL = authorEmail;
    }
  }
  if (managed || token) {
    // Git asks every configured credential helper before askpass, and then
    // hands the credential that worked to each helper's `store`. Managed Git,
    // and Git that DevRyan gives a token, runs without helpers, `core.askPass`,
    // inherited askpass programs, terminal prompts and the SSH transport, so
    // only the token attached below can authenticate.
    env.GIT_TERMINAL_PROMPT = '0';
    env.GIT_CONFIG_PARAMETERS = [env.GIT_CONFIG_PARAMETERS, ISOLATED_CREDENTIAL_CONFIG].filter(Boolean).join(' ');
    // An inherited protocol allow-list replaces Git's protocol.*.allow
    // settings, so it loses `ssh` and keeps the rest.
    if (typeof env.GIT_ALLOW_PROTOCOL === 'string') {
      env.GIT_ALLOW_PROTOCOL = env.GIT_ALLOW_PROTOCOL.split(':').filter((name) => name !== 'ssh').join(':');
    }
  }
  if (token) {
    // Read before the token is attached: these commands never carry it.
    const attach = await isTokenRemote(directory, remote, env);
    if (attach) await assertTokenSettingsAllowed(directory, env);
    const configuredHooks = attach ? disabledConfiguredHooks(await listConfiguredHooks(directory, env)) : [];
    // Without the token the helper refuses every prompt.
    env.GIT_ASKPASS = await ensureGitAskPassHelper();
    if (attach) {
      env.GIT_CONFIG_PARAMETERS = [env.GIT_CONFIG_PARAMETERS, TOKEN_COMMAND_CONFIG, ...configuredHooks].join(' ');
      env.GIT_ALLOW_PROTOCOL = typeof env.GIT_ALLOW_PROTOCOL === 'string'
        ? env.GIT_ALLOW_PROTOCOL.split(':').filter((name) => name === 'https').join(':')
        : 'https';
      env.DEVRYAN_GIT_ASKPASS_TOKEN = token;
    }
  }
  // Managed Git refuses SSH, so it is given no agent.
  if (!managed && !token && (!env.SSH_AUTH_SOCK || !env.SSH_AUTH_SOCK.trim())) {
    const resolved = await resolveSshAuthSock();
    if (resolved) {
      env.SSH_AUTH_SOCK = resolved;
    }
  }
  return read ? gitReadEnv(env, await listConfiguredHooks(directory, env)) : env;
};

// simple-git refuses to start Git with any of these variables in the child
// environment unless the matching `unsafe` option is set (simple-git 4.0.1,
// names compared case-insensitively), and with any `GIT_*` variable that
// `allowEnvironment` does not name.
// Inherited ones have always reached Git, so each one present enables only its
// own option; GIT_ASKPASS is also the helper buildGitEnv attaches for managed
// credentials, and GIT_CONFIG_PARAMETERS carries their isolation.
const SCREENED_GIT_ENV_OPTIONS = new Map([
  ['editor', 'allowUnsafeEditor'],
  ['git_editor', 'allowUnsafeEditor'],
  ['git_sequence_editor', 'allowUnsafeEditor'],
  ['git_askpass', 'allowUnsafeAskPass'],
  ['ssh_askpass', 'allowUnsafeAskPass'],
  ['git_config', 'allowUnsafeConfigPaths'],
  ['git_config_global', 'allowUnsafeConfigPaths'],
  ['git_config_system', 'allowUnsafeConfigPaths'],
  ['git_exec_path', 'allowUnsafeExec'],
  ['prefix', 'allowUnsafeConfigPaths'],
  ['git_config_count', 'allowUnsafeConfigEnvCount'],
  ['git_config_parameters', 'allowUnsafeConfigEnvCount'],
  ['git_external_diff', 'allowUnsafeDiffExternal'],
  ['git_pager', 'allowUnsafePager'],
  ['pager', 'allowUnsafePager'],
  ['git_proxy_command', 'allowUnsafeGitProxy'],
  ['git_template_dir', 'allowUnsafeTemplateDir'],
  ['git_ssh', 'allowUnsafeSshCommand'],
  ['git_ssh_command', 'allowUnsafeSshCommand'],
]);

const screenedGitEnvOptions = (env) => Object.fromEntries(Object.keys(env)
  .map((name) => SCREENED_GIT_ENV_OPTIONS.get(name.trim().toLowerCase()))
  .filter(Boolean)
  .map((option) => [option, true]));

// simple-git's debug output (DEBUG=simple-git*) prints each child's spawn
// options; the environment renders as variable names, never values. Enumerable,
// because simple-git spreads the environment into a copy and prints that.
const withRedactedInspection = (env) => Object.defineProperty(env, inspect.custom, {
  enumerable: true,
  value: () => `[Git environment: ${Object.keys(env).sort().join(', ')}]`,
});

const createGit = async (directory, options = {}) => {
  const directoryPath = normalizeDirectoryPath(directory);
  if (!directoryPath) {
    throw new TypeError('Git directory is required');
  }
  const env = await buildGitEnv(directoryPath, options);
  const signal = backgroundGitSignal();
  signal?.throwIfAborted();
  const spawnOptions = { windowsHide: true, ...(signal ? { signal, killSignal: 'SIGKILL' } : {}) };
  const binary = getGitBinary();
  const hasCustomBinary = typeof binary === 'string' && binary.trim() && binary !== 'git' && binary !== 'git.exe';
  const unsafe = {
    ...screenedGitEnvOptions(env),
    ...(hasCustomBinary ? { allowUnsafeCustomBinary: true } : {}),
    ...(options.nonInteractiveEditor ? { allowUnsafeEditor: true } : {}),
    // setLocalIdentity sets and unsets these keys with fixed or validated values.
    ...(options.authConfigWrites ? { allowUnsafeSshCommand: true, allowUnsafeCredentialHelper: true } : {}),
    // Otherwise the user's hooks could not shorten options; arguments.js keeps request values from becoming one.
    allowAbbreviatedOptions: true,
  };
  // simple-git starts Git later, once or more often.
  const baseDir = await inGitFolder(directoryPath, (place) => place, { lasting: true });
  // simple-git ignores an `env` option. Only `.env()` reaches the child, and it
  // replaces the child's environment, so it is given the complete set.
  const git = simpleGit({
    baseDir,
    spawnOptions,
    binary,
    unsafe,
    // buildGitEnv decides what Git sees; GIT_EDITOR is set per call.
    allowEnvironment: [...Object.keys(env), 'GIT_EDITOR'],
    ...(signal ? { abort: signal } : {}),
  }).env(withRedactedInspection(env));
  if (options.read) {
    for (const name of ['raw', 'branch', 'log', 'status']) {
      const run = git[name].bind(git);
      git[name] = (...args) => run(...args).catch(async (error) => {
        throw await explainReadFailure(directoryPath, error?.message, env) ?? error;
      });
    }
  }
  return git;
};

// The error for a read that failed because a partial clone lacks what it needs;
// null for any other failure.
const explainReadFailure = (directory, message, env) => explainMissingObject(
  message, (args) => readGitOutput(directory, args, env),
);

const globalGitDirectory = [os.homedir(), os.tmpdir(), process.cwd()]
  .find((candidate) => candidate && fs.existsSync(candidate));

const createGlobalConfigGit = () => createGit(globalGitDirectory, { read: true });

const normalizeDirectoryPath = (value) => {
  if (typeof value !== 'string') {
    return value;
  }

  const trimmed = value.trim();
  // The trimmed text names another folder, which nobody checked. The gate refuses such a path in a request;
  // this one came from Git itself, for example from its list of worktrees.
  if (trimmed !== value && hasLimitedAccess()) {
    throw Object.assign(new Error('Directory is outside your assigned workspace'), { statusCode: 403 });
  }
  if (!trimmed) {
    return trimmed;
  }

  if (trimmed === '~') {
    return os.homedir();
  }

  if (trimmed.startsWith('~/') || trimmed.startsWith('~\\')) {
    return path.join(os.homedir(), trimmed.slice(2));
  }

  return trimmed;
};

const cleanBranchName = (branch) => {
  if (!branch) {
    return branch;
  }
  if (branch.startsWith('refs/heads/')) {
    return branch.substring('refs/heads/'.length);
  }
  if (branch.startsWith('heads/')) {
    return branch.substring('heads/'.length);
  }
  if (branch.startsWith('refs/')) {
    return branch.substring('refs/'.length);
  }
  return branch;
};

const OPENCODE_ADJECTIVES = [
  'brave',
  'calm',
  'clever',
  'cosmic',
  'crisp',
  'curious',
  'eager',
  'gentle',
  'glowing',
  'happy',
  'hidden',
  'jolly',
  'kind',
  'lucky',
  'mighty',
  'misty',
  'neon',
  'nimble',
  'playful',
  'proud',
  'quick',
  'quiet',
  'shiny',
  'silent',
  'stellar',
  'sunny',
  'swift',
  'tidy',
  'witty',
];

const OPENCODE_NOUNS = [
  'cabin',
  'cactus',
  'canyon',
  'circuit',
  'comet',
  'eagle',
  'engine',
  'falcon',
  'forest',
  'garden',
  'harbor',
  'island',
  'knight',
  'lagoon',
  'meadow',
  'moon',
  'mountain',
  'nebula',
  'orchid',
  'otter',
  'panda',
  'pixel',
  'planet',
  'river',
  'rocket',
  'sailor',
  'squid',
  'star',
  'tiger',
  'wizard',
  'wolf',
];

const OPENCODE_WORKTREE_ATTEMPTS = 26;

export const getOpenCodeDataPath = () => {
  const xdgDataHome = process.env.XDG_DATA_HOME || path.join(os.homedir(), '.local', 'share');
  return path.join(xdgDataHome, 'opencode');
};

const pickRandom = (values) => values[Math.floor(Math.random() * values.length)];

const generateOpenCodeRandomName = () => `${pickRandom(OPENCODE_ADJECTIVES)}-${pickRandom(OPENCODE_NOUNS)}`;

const slugWorktreeName = (value) => {
  return String(value || '')
    .trim()
    .replace(/^refs\/heads\//, '')
    .replace(/^heads\//, '')
    .replace(/\s+/g, '-')
    .replace(/^\/+|\/+$/g, '')
    .split('/').join('-')
    .replace(/[^A-Za-z0-9._-]+/g, '-')
    .replace(/-+/g, '-')
    .replace(/^-+/, '')
    .replace(/-+$/, '')
    .slice(0, 80);
};

// `raw` is the form with NUL after every line and after every entry, so a line
// break in a folder's name stays a part of that name.
const parseWorktreeList = (raw) => String(raw || '').split('\0\0').map((record) => {
  const entry = {};
  for (const line of record.split('\0')) {
    const [name] = line.split(' ', 1);
    const value = line.slice(name.length + 1);
    if (name === 'worktree') entry.worktree = value;
    else if (name === 'HEAD') entry.head = value;
    else if (name === 'branch') Object.assign(entry, { branchRef: value, branch: cleanBranchName(value) });
    else if (name === 'prunable') entry.prunable = true;
  }
  return entry;
}).filter((entry) => entry.worktree);

/** The repository's worktrees, or an error. Git knows `-z` from 2.36; the plain
 * list of an older Git serves only those who may see every folder anyway. */
export const listWorktreeEntries = async (directory) => {
  const list = ['worktree', 'list', '--porcelain'];
  const result = await runGitCommand(directory, [...list, '-z'], { read: true });
  if (result.exitCode === 129 && !hasLimitedAccess()) {
    const plain = await runGitCommandOrThrow(directory, list, 'Failed to list git worktrees', { read: true });
    return parseWorktreeList(plain.stdout.replaceAll('\n', '\0'));
  }
  if (!result.success) throw gitCommandError(result, 'Failed to list git worktrees');
  return parseWorktreeList(result.stdout);
};

const canonicalPath = async (input) => {
  const absolutePath = path.resolve(input);
  const realPath = await fsp.realpath(absolutePath).catch(() => absolutePath);
  const normalized = path.normalize(realPath);
  return process.platform === 'win32' ? normalized.toLowerCase() : normalized;
};

// True when `child` is the same directory as `parent` or nested inside it.
// Inputs are expected to be canonicalized (see canonicalPath) so the path.relative
// comparison is reliable across symlinks/casing.
export const isInsideOrSameDirectory = (parent, child) => {
  if (typeof parent !== 'string' || typeof child !== 'string' || !parent || !child) {
    return false;
  }
  if (parent === child) {
    return true;
  }
  const relative = path.relative(parent, child);
  return Boolean(relative) && !relative.startsWith('..') && !path.isAbsolute(relative);
};

const checkPathExists = async (targetPath) => {
  try {
    await fsp.stat(targetPath);
    return true;
  } catch {
    return false;
  }
};

const normalizeStartRef = (value) => {
  const trimmed = String(value || '').trim();
  if (!trimmed) {
    return 'HEAD';
  }
  return trimmed;
};

const parseRemoteBranchRef = (value) => {
  const trimmed = String(value || '').trim();
  if (!trimmed) {
    return null;
  }

  if (trimmed.startsWith('refs/remotes/')) {
    assertGitValue(trimmed, 'Remote branch');
    const rest = trimmed.substring('refs/remotes/'.length);
    const slashIndex = rest.indexOf('/');
    if (slashIndex <= 0 || slashIndex === rest.length - 1) {
      return null;
    }
    return {
      remote: rest.slice(0, slashIndex),
      branch: rest.slice(slashIndex + 1),
      remoteRef: rest,
      fullRef: `refs/remotes/${rest}`,
    };
  }

  if (trimmed.startsWith('remotes/')) {
    return parseRemoteBranchRef(`refs/${trimmed}`);
  }

  const slashIndex = trimmed.indexOf('/');
  if (slashIndex <= 0 || slashIndex === trimmed.length - 1) {
    return null;
  }

  return {
    remote: trimmed.slice(0, slashIndex),
    branch: trimmed.slice(slashIndex + 1),
    remoteRef: trimmed,
    fullRef: `refs/remotes/${trimmed}`,
  };
};

const resolveRemoteBranchRef = async (primaryWorktree, value) => {
  const raw = String(value || '').trim();
  const parsed = parseRemoteBranchRef(raw);
  if (!parsed) {
    return null;
  }

  if (raw.startsWith('refs/remotes/') || raw.startsWith('remotes/')) {
    return parsed;
  }

  const localRef = `refs/heads/${raw}`;
  const localExists = await runGitCommand(primaryWorktree, ['show-ref', '--verify', '--quiet', localRef], { read: true });
  if (localExists.success) {
    return null;
  }

  return parsed;
};

const normalizeUpstreamTarget = (remote, branch) => {
  const remoteName = String(remote || '').trim();
  const branchName = String(branch || '').trim();
  if (!remoteName || !branchName) {
    return null;
  }
  return {
    remote: assertGitValue(remoteName, 'Upstream remote'),
    branch: branchName,
    full: `${remoteName}/${branchName}`,
  };
};

const parseGitErrorText = (error) => {
  const stderr = typeof error?.stderr === 'string' ? error.stderr : '';
  const stdout = typeof error?.stdout === 'string' ? error.stdout : '';
  const message = typeof error?.message === 'string' ? error.message : '';
  return [stderr, stdout, message]
    .map((chunk) => String(chunk || '').trim())
    .filter(Boolean)
    .join('\n')
    .trim();
};

const GIT_CONFLICT_PATTERN = /conflict|could not apply|automatic merge failed|needs merge|could not write index|unmerged|you have unmerged files|middle of a merge|fix conflicts/i;
const GIT_DIVERGENCE_PATTERN = /not possible to fast-forward|cannot fast-forward|divergent branches|branches have diverged/i;

const isGitConflictError = (error) => GIT_CONFLICT_PATTERN.test(parseGitErrorText(error));

const readConflictResult = async (git) => {
  const status = await git.status().catch(() => ({ conflicted: [] }));
  return {
    success: false,
    conflict: true,
    conflictFiles: status.conflicted || [],
  };
};

const createGitOperationError = (message, code, statusCode, conflictFiles = []) => Object.assign(
  new Error(message),
  { code, statusCode, conflictFiles },
);

const isNotGitRepositoryError = (error) => {
  const text = parseGitErrorText(error);
  return /not a git repository/i.test(text);
};

export const isMissingDirectoryError = (error, directory) => {
  const directoryPath = normalizeDirectoryPath(directory);
  if (directoryPath && !fs.existsSync(directoryPath)) {
    return true;
  }

  const text = parseGitErrorText(error);
  return error?.code === 'ENOENT'
    || /cannot (?:change to|chdir to).*no such file or directory/i.test(text)
    || /no such file or directory.*(?:working directory|cwd)/i.test(text);
};

export const runGitCommand = async (cwd, args, options = {}) => withIndexLockRetryResult(async () => {
  try {
    const signal = backgroundGitSignal();
    signal?.throwIfAborted();
    const env = await buildGitEnv(cwd, options);
    const { stdout, stderr } = await withRealFolder(cwd, async (place) => {
      const command = execFileAsync(getGitBinary(), args, {
        cwd: place, env, windowsHide: true, maxBuffer: 20 * 1024 * 1024,
        ...(signal ? { signal, killSignal: 'SIGKILL' } : {}),
      });
      const closed = new Promise((resolve) => command.child.once('close', resolve));
      try { return await command; } finally { await closed; }
    });
    return {
      success: true,
      exitCode: 0,
      stdout: String(stdout || ''),
      stderr: String(stderr || ''),
    };
  } catch (error) {
    const missing = options.read
      ? await explainReadFailure(cwd, parseGitErrorText(error), await buildGitEnv(cwd, options).catch(() => process.env))
      : null;
    if (missing) {
      return { success: false, exitCode: 128, stdout: '', stderr: missing.message, message: missing.message, code: missing.code, statusCode: missing.statusCode };
    }
    return {
      success: false,
      exitCode: typeof error?.code === 'number' ? error.code : 1,
      stdout: String(error?.stdout || ''),
      stderr: String(error?.stderr || ''),
      message: parseGitErrorText(error),
      // DevRyan refused the command itself.
      ...(error?.statusCode ? { code: error.code, statusCode: error.statusCode } : {}),
    };
  }
});

const gitCommandError = (result, fallbackMessage) => Object.assign(
  new Error(withoutAddressUsers(result.message) || fallbackMessage || 'Git command failed'),
  result.statusCode ? { code: result.code, statusCode: result.statusCode } : {},
);

export const runGitCommandOrThrow = async (cwd, args, fallbackMessage, options = {}) => {
  const result = await runGitCommand(cwd, args, options);
  if (!result.success) {
    throw gitCommandError(result, fallbackMessage);
  }
  return result;
};

export const ensureOpenCodeProjectId = async (primaryWorktree) => {
  const gitDir = path.join(primaryWorktree, '.git');
  const idFile = path.join(gitDir, 'opencode');
  const existing = await fsp.readFile(idFile, 'utf8').then((value) => value.trim()).catch(() => '');
  if (existing) {
    return existing;
  }

  const rootsResult = await runGitCommandOrThrow(
    primaryWorktree,
    ['rev-list', '--max-parents=0', '--all'],
    'Failed to resolve repository roots',
    { read: true },
  );

  const roots = rootsResult.stdout
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean)
    .sort((a, b) => a.localeCompare(b));

  const projectId = roots[0] || '';
  if (!projectId) {
    throw new Error('Failed to derive OpenCode project ID');
  }

  await fsp.mkdir(gitDir, { recursive: true }).catch(() => undefined);
  await fsp.writeFile(idFile, projectId, 'utf8').catch(() => undefined);

  return projectId;
};

// The work tree of `directory` and the folder that holds its repository's data.
const resolveWorktreeRoots = async (directory) => {
  const directoryPath = normalizeDirectoryPath(directory);
  if (!directoryPath) {
    throw new Error('Directory is required');
  }
  const ask = async (cwd, option, message) => {
    const { stdout } = await runGitCommandOrThrow(cwd, ['rev-parse', option], message, { read: true });
    const answer = stdout.replace(/\n$/, '');
    if (!answer) throw new Error(message);
    return path.resolve(cwd, answer);
  };
  const sandbox = await ask(directoryPath, '--show-toplevel', 'Failed to resolve git top-level directory');
  const commonDir = await ask(sandbox, '--git-common-dir', 'Failed to resolve git common directory');
  return { sandbox, primaryWorktree: path.dirname(commonDir) };
};

const resolveWorktreeProjectContext = async (directory) => {
  const { sandbox, primaryWorktree } = await resolveWorktreeRoots(directory);
  const projectID = await ensureOpenCodeProjectId(primaryWorktree);
  const worktreeRoot = path.join(getOpenCodeDataPath(), 'worktree', projectID);

  return {
    projectID,
    sandbox,
    primaryWorktree,
    worktreeRoot,
  };
};

const resolveWorktreeNameCandidates = (baseName) => {
  const normalizedBase = slugWorktreeName(baseName || '');
  if (!normalizedBase) {
    return Array.from({ length: OPENCODE_WORKTREE_ATTEMPTS }, () => generateOpenCodeRandomName());
  }
  return Array.from({ length: OPENCODE_WORKTREE_ATTEMPTS }, (_, index) => {
    if (index === 0) {
      return normalizedBase;
    }
    return `${normalizedBase}-${generateOpenCodeRandomName()}`;
  });
};

const resolveCandidateDirectory = async (worktreeRoot, preferredName, explicitBranchName, primaryWorktree) => {
  const candidates = resolveWorktreeNameCandidates(preferredName);

  for (const name of candidates) {
    const directory = path.join(worktreeRoot, name);
    if (await checkPathExists(directory)) {
      continue;
    }

    if (explicitBranchName) {
      return { name, directory, branch: explicitBranchName };
    }

    const branch = `devryan/${name}`;
    const branchRef = `refs/heads/${branch}`;
    const branchExists = await runGitCommand(primaryWorktree, ['show-ref', '--verify', '--quiet', branchRef], { read: true });
    if (branchExists.success) {
      continue;
    }

    return { name, directory, branch };
  }

  throw new Error('Failed to generate a unique worktree name');
};

const resolveBranchForExistingMode = async (primaryWorktree, existingBranch, preferredBranchName) => {
  const requested = String(existingBranch || '').trim();
  if (!requested) {
    throw new Error('existingBranch is required in existing mode');
  }

  const normalizedLocal = cleanBranchName(requested);
  const localRef = `refs/heads/${normalizedLocal}`;
  const localExists = await runGitCommand(primaryWorktree, ['show-ref', '--verify', '--quiet', localRef], { read: true });
  if (localExists.success) {
    return {
      localBranch: normalizedLocal,
      checkoutRef: normalizedLocal,
      createLocalBranch: false,
      remoteRef: null,
    };
  }

  const remoteRef = parseRemoteBranchRef(requested);
  if (!remoteRef) {
    throw new Error(`Branch not found: ${requested}`);
  }

  const remoteExists = await runGitCommand(primaryWorktree, ['show-ref', '--verify', '--quiet', remoteRef.fullRef], { read: true });
  if (!remoteExists.success) {
    await fetchRemoteBranchRef(primaryWorktree, remoteRef.remote, remoteRef.branch).catch(() => undefined);
    const recheck = await runGitCommand(primaryWorktree, ['show-ref', '--verify', '--quiet', remoteRef.fullRef], { read: true });
    if (!recheck.success) {
      throw new Error(`Remote branch not found: ${requested}`);
    }
  }

  const localBranch = cleanBranchName(preferredBranchName || remoteRef.branch || requested);
  if (!localBranch) {
    throw new Error('Failed to resolve local branch name for existing branch worktree');
  }

  return {
    localBranch,
    checkoutRef: remoteRef.remoteRef,
    createLocalBranch: true,
    remoteRef,
  };
};

const findBranchInUse = async (primaryWorktree, localBranchName) => {
  if (!localBranchName) {
    return null;
  }
  const entries = await listWorktreeEntries(primaryWorktree);
  const targetRef = `refs/heads/${localBranchName}`;
  const targetClean = cleanBranchName(targetRef);
  return entries.find((entry) => {
    const entryRef = String(entry.branchRef || '').trim();
    const entryClean = cleanBranchName(entryRef || entry.branch || '');
    return entryRef === targetRef || entryClean === targetClean;
  }) || null;
};

const runWorktreeStartCommand = async (directory, command) => {
  const text = String(command || '').trim();
  if (!text) {
    return { success: true };
  }

  if (process.platform === 'win32') {
    const result = await execFileAsync('cmd', ['/c', text], {
      cwd: directory,
      env: await buildGitEnv(),
      windowsHide: true,
      maxBuffer: 20 * 1024 * 1024,
    }).then(({ stdout, stderr }) => ({ success: true, stdout, stderr })).catch((error) => ({
      success: false,
      stdout: error?.stdout,
      stderr: error?.stderr,
      message: parseGitErrorText(error),
    }));
    return result;
  }

  const result = await execFileAsync('bash', ['-lc', text], {
    cwd: directory,
    env: await buildGitEnv(),
    maxBuffer: 20 * 1024 * 1024,
  }).then(({ stdout, stderr }) => ({ success: true, stdout, stderr })).catch((error) => ({
    success: false,
    stdout: error?.stdout,
    stderr: error?.stderr,
    message: parseGitErrorText(error),
  }));
  return result;
};

const loadProjectStartCommand = async (projectID) => {
  const storagePath = path.join(getOpenCodeDataPath(), 'storage', 'project', `${projectID}.json`);
  try {
    const raw = await fsp.readFile(storagePath, 'utf8');
    const parsed = JSON.parse(raw);
    const start = typeof parsed?.commands?.start === 'string' ? parsed.commands.start.trim() : '';
    return start || '';
  } catch {
    return '';
  }
};

const getProjectStoragePath = (projectID) => {
  return path.join(getOpenCodeDataPath(), 'storage', 'project', `${projectID}.json`);
};

const updateProjectSandboxes = async (projectID, primaryWorktree, updater) => {
  const storagePath = getProjectStoragePath(projectID);
  await fsp.mkdir(path.dirname(storagePath), { recursive: true });

  const now = Date.now();
  const base = {
    id: projectID,
    worktree: primaryWorktree,
    vcs: 'git',
    sandboxes: [],
    time: {
      created: now,
      updated: now,
    },
  };

  const parsed = await fsp.readFile(storagePath, 'utf8').then((raw) => JSON.parse(raw)).catch(() => null);
  const current = parsed && typeof parsed === 'object' ? { ...base, ...parsed } : base;
  current.id = String(current.id || projectID);
  current.worktree = String(current.worktree || primaryWorktree);
  current.vcs = current.vcs || 'git';
  current.sandboxes = Array.isArray(current.sandboxes)
    ? current.sandboxes.map((entry) => String(entry || '').trim()).filter(Boolean)
    : [];
  const createdAt = Number(current?.time?.created);
  current.time = {
    created: Number.isFinite(createdAt) && createdAt > 0 ? createdAt : now,
    updated: now,
  };

  updater(current);

  current.sandboxes = [...new Set(
    (Array.isArray(current.sandboxes) ? current.sandboxes : [])
      .map((entry) => String(entry || '').trim())
      .filter(Boolean)
  )];

  await fsp.writeFile(storagePath, `${JSON.stringify(current, null, 2)}\n`, 'utf8');

};

const syncProjectSandboxAdd = async (projectID, primaryWorktree, sandboxPath) => {
  const sandbox = String(sandboxPath || '').trim();
  if (!sandbox) {
    return;
  }
  await updateProjectSandboxes(projectID, primaryWorktree, (project) => {
    if (!project.sandboxes.includes(sandbox)) {
      project.sandboxes.push(sandbox);
    }
  });
};

const syncProjectSandboxRemove = async (projectID, primaryWorktree, sandboxPath) => {
  const sandbox = String(sandboxPath || '').trim();
  if (!sandbox) {
    return;
  }
  await updateProjectSandboxes(projectID, primaryWorktree, (project) => {
    project.sandboxes = project.sandboxes.filter((entry) => entry !== sandbox);
  });
};

const setupFailureMessage = (result, fallback) => (
  String(result?.message || result?.stderr || result?.stdout || fallback).trim()
);

const requireWorktreeBootstrapRuntime = async () => {
  if (!worktreeBootstrapRuntime || !worktreeBootstrapInitialization) {
    throw new Error('Worktree bootstrap runtime is not configured');
  }
  await worktreeBootstrapInitialization;
  return worktreeBootstrapRuntime;
};

// Each effect runs for the user who owns its receipt. The receipt says whether
// that user was a managed one; its ownerId does not, because a local owner can
// have any id. A receipt without the field is the owner's.
const withReceiptOwner = (effects) => Object.fromEntries(Object.entries(effects).map(([name, effect]) => [
  name,
  (receipt, ...rest) => (receipt?.metadata?.managedOwner === true || receipt?.ownerId === UNKNOWN_WORKTREE_OWNER
    ? managedOwnerWork.run(true, () => effect(receipt, ...rest))
    : effect(receipt, ...rest)),
]));

export const configureWorktreeBootstrapRuntime = (options = {}) => {
  if (!options.store) {
    throw new TypeError('Worktree bootstrap record store is required');
  }
  const postCheckoutHookRunner = createPostCheckoutHookRunner({
    getGitBinary,
    getEnv: (directory) => buildGitEnv(directory),
  });
  worktreeBootstrapRuntime = createWorktreeBootstrapRuntime({
    store: options.store,
    onTransition: options.onTransition,
    effects: withReceiptOwner({
      worktreeExists: async (directory) => {
        try {
          const stat = await fsp.stat(directory);
          return stat.isDirectory();
        } catch {
          return false;
        }
      },
      prepare_remote: async (receipt) => {
        const metadata = receipt.metadata || {};
        const remoteRule = recordedRemoteRule(receipt);
        if (remoteRule.projectRemoteOnly) {
          assertProjectRemote(metadata.fetchRemote, metadata.setUpstream && metadata.upstreamRemote);
        }
        if (metadata.ensureRemoteName && metadata.ensureRemoteUrl) {
          await ensureRemoteWithUrl(
            metadata.primaryWorktree,
            metadata.ensureRemoteName,
            metadata.ensureRemoteUrl,
            remoteRule,
          );
        }
        if (metadata.fetchRemote && metadata.fetchBranch) {
          await fetchRemoteBranchRef(
            metadata.primaryWorktree,
            metadata.fetchRemote,
            metadata.fetchBranch,
            metadata.githubAccountId || null,
            metadata.fetchRemoteUrl || '',
          );
        }
      },
      create_worktree: async (receipt) => {
        const metadata = receipt.metadata || {};
        const existing = await runGitCommand(receipt.directory, ['rev-parse', '--is-inside-work-tree']);
        if (existing.success) return;
        if (!Array.isArray(metadata.worktreeAddArgs) || !metadata.primaryWorktree) {
          throw new Error('Worktree creation metadata is incomplete');
        }
        await runGitCommandOrThrow(
          metadata.primaryWorktree,
          assertWorktreeAddArgs(metadata.worktreeAddArgs),
          'Failed to create git worktree',
        );
      },
      sync_project_metadata: async (receipt) => {
        const metadata = receipt.metadata || {};
        await syncProjectSandboxAdd(
          metadata.projectID,
          metadata.primaryWorktree,
          receipt.directory,
        );
      },
      populate_worktree: async (receipt) => {
        const head = await runGitCommand(receipt.directory, ['rev-parse', '--verify', 'HEAD']);
        const status = await runGitCommand(
          receipt.directory,
          ['status', '--porcelain'],
          { read: true },
        );
        if (head.success && status.success) {
          const index = await runGitCommand(receipt.directory, ['ls-files', '--stage']);
          // `worktree add --no-checkout` creates a valid HEAD but leaves the
          // index empty. Any indexed tree means checkout already happened, so
          // a replay must preserve the current files and local edits.
          if (!index.success || String(index.stdout || '').trim()) return;
        }
        await populateWorktreeWithLockRecovery(receipt.directory, { runGitCommandOrThrow });
      },
      run_post_checkout_hook: async (receipt) => postCheckoutHookRunner.run(receipt.directory),
      configure_upstream: async (receipt) => {
        const metadata = receipt.metadata || {};
        if (!metadata.setUpstream) return;
        await applyUpstreamConfiguration({
          primaryWorktree: metadata.primaryWorktree,
          worktreeDirectory: receipt.directory,
          localBranch: metadata.localBranch,
          setUpstream: metadata.setUpstream,
          upstreamRemote: metadata.upstreamRemote,
          upstreamBranch: metadata.upstreamBranch,
          ensureRemoteName: metadata.ensureRemoteName,
          ensureRemoteUrl: metadata.ensureRemoteUrl,
          fetchRemoteUrl: metadata.fetchRemoteUrl,
          githubAccountId: metadata.githubAccountId,
          remoteRule: recordedRemoteRule(receipt),
        });
      },
      run_project_setup: async (receipt) => {
        const projectStart = await loadProjectStartCommand(receipt.metadata?.projectID);
        if (!projectStart) return;
        const result = await runWorktreeStartCommand(receipt.directory, projectStart);
        if (!result.success) {
          throw new Error(setupFailureMessage(result, 'Project setup command failed'));
        }
      },
      run_requested_setup: async (receipt) => {
        const command = String(receipt.metadata?.startCommand || '').trim();
        if (!command) return;
        const result = await runWorktreeStartCommand(receipt.directory, command);
        if (!result.success) {
          throw new Error(setupFailureMessage(result, 'Requested setup command failed'));
        }
      },
    }),
  });
  worktreeBootstrapInitialization = worktreeBootstrapRuntime
    .initialize();
  return worktreeBootstrapRuntime;
};

const PROJECT_REMOTE = 'origin';

// Administrators run the host; everyone else works with their project's own remote.
const usesProjectRemoteOnly = () => {
  const principal = getRequestPrincipal();
  return principal?.scope === 'managed' && principal.role !== 'admin';
};

const otherRemoteError = () => invalidArgument(
  'Worktrees can only use this project\'s own remote. Ask an administrator for a worktree from another repository, such as a fork.',
);

const assertProjectRemote = (...names) => {
  if (names.some((name) => name && name !== PROJECT_REMOTE)) throw otherRemoteError();
};

// The address as it is stored: `remote get-url` applies the host's URL rewrites.
const readRemoteUrl = async (primaryWorktree, name) => {
  const stored = await runGitCommand(primaryWorktree, ['config', '--null', '--get-all', `remote.${name}.url`], { read: true });
  const [url] = String(stored.stdout || '').split('\0');
  if (stored.success && url.trim()) return url.trim();
  const known = await runGitCommand(primaryWorktree, ['remote', 'get-url', name], { read: true });
  return known.success ? String(known.stdout || '').trim() : null;
};

// Decides on the remote a worktree request brings along, before anything
// changes. An existing remote keeps its address: other branches use it too.
// The page knows an address without its user part, so that part never makes a
// difference. Returns whether the remote is still to be added, and what to ask
// for its branches: the remote's name when only the stored address has all parts.
const checkWorktreeRemote = async (primaryWorktree, remoteName, remoteUrl, { projectRemoteOnly, assignedUrl = null }) => {
  const name = String(remoteName || '').trim();
  const url = String(remoteUrl || '').trim();
  if (projectRemoteOnly) assertProjectRemote(name);
  if (!name || !url) return { adds: false, target: url };
  assertGitValue(name, 'Remote');
  assertGitValue(url, 'Remote URL');
  const current = await readRemoteUrl(primaryWorktree, name);
  if (current === url) return { adds: false, target: url };
  if (current !== null && withoutAddressUser(current) === withoutAddressUser(url)) return { adds: false, target: name };
  if (projectRemoteOnly) {
    if (current === null || url !== assignedUrl) throw otherRemoteError();
    return { adds: false, target: url };
  }
  if (current !== null) {
    throw invalidArgument(`The remote "${name}" already exists with another address. Rename or remove it, then try again.`);
  }
  return { adds: true, target: url };
};

// The same decision for the remote fields of a worktree request.
const checkWorktreeRequestRemote = (directory, primaryWorktree, input) => checkWorktreeRemote(
  primaryWorktree,
  input?.ensureRemoteName,
  input?.ensureRemoteUrl,
  {
    projectRemoteOnly: usesProjectRemoteOnly(),
    assignedUrl: resolveManagedGitAssignment(directory).assignment?.remoteUrl || null,
  },
);

const ensureRemoteWithUrl = async (primaryWorktree, remoteName, remoteUrl, options) => {
  if (!(await checkWorktreeRemote(primaryWorktree, remoteName, remoteUrl, options)).adds) return;
  await runGitCommandOrThrow(
    primaryWorktree,
    ['remote', 'add', String(remoteName).trim(), String(remoteUrl).trim()],
    'Failed to add git remote',
  );
};

// A stored operation runs without its request, so the record says whose rule
// applies. A record from before the fields existed is restricted, unless it says
// that it is the local administrator's.
const recordedRemoteRule = ({ metadata, ownerId }) => ({
  projectRemoteOnly: (metadata?.managedOwner ?? ownerId !== 'local-admin') && metadata?.projectRemoteOnly !== false,
});

const fetchRemoteBranchRef = async (
  primaryWorktree,
  remoteName,
  branchName,
  githubAccountId = null,
  remoteUrl = '',
) => {
  const remote = String(remoteName || '').trim();
  const branch = String(branchName || '').trim();
  const fetchTarget = String(remoteUrl || '').trim() || remote;
  if (!remote || !branch) {
    return;
  }

  assertGitValue(fetchTarget, 'Remote');
  const refspec = `+refs/heads/${branch}:refs/remotes/${remote}/${branch}`;
  await runGitCommandOrThrow(
    primaryWorktree,
    ['fetch', fetchTarget, refspec],
    `Failed to fetch ${remote}/${branch}`,
    { includeCredentials: true, githubAccountId, remote: fetchTarget },
  );
};

const checkRemoteBranchExists = async (primaryWorktree, remoteName, branchName, remoteUrl = '') => {
  const remote = String(remoteName || '').trim();
  const branch = String(branchName || '').trim();
  const url = String(remoteUrl || '').trim();
  if (!remote || !branch) {
    return { success: false, found: false };
  }

  const target = assertGitValue(url || remote, 'Remote');
  const lsRemote = await runGitCommand(
    primaryWorktree,
    ['ls-remote', '--heads', target, `refs/heads/${branch}`],
    { includeCredentials: true, remote: target, read: true },
  );
  if (!lsRemote.success) {
    return { success: false, found: false };
  }

  return {
    success: true,
    found: Boolean(String(lsRemote.stdout || '').trim()),
  };
};

const setBranchTrackingFallback = async (worktreeDirectory, localBranch, upstream) => {
  await runGitCommandOrThrow(
    worktreeDirectory,
    ['config', `branch.${localBranch}.remote`, upstream.remote],
    `Failed to set branch.${localBranch}.remote`
  );
  await runGitCommandOrThrow(
    worktreeDirectory,
    ['config', `branch.${localBranch}.merge`, `refs/heads/${upstream.branch}`],
    `Failed to set branch.${localBranch}.merge`
  );
};

const applyUpstreamConfiguration = async (args) => {
  const {
    primaryWorktree,
    worktreeDirectory,
    localBranch,
    setUpstream,
    upstreamRemote,
    upstreamBranch,
    ensureRemoteName,
    ensureRemoteUrl,
    fetchRemoteUrl,
    githubAccountId,
    remoteRule,
  } = args;

  if (!setUpstream) {
    return;
  }

  if (ensureRemoteName && ensureRemoteUrl) {
    await ensureRemoteWithUrl(primaryWorktree, ensureRemoteName, ensureRemoteUrl, remoteRule);
  }

  const upstream = normalizeUpstreamTarget(upstreamRemote, upstreamBranch);
  if (!upstream || !localBranch) {
    return;
  }

  let fetched = true;
  try {
    await fetchRemoteBranchRef(
      primaryWorktree,
      upstream.remote,
      upstream.branch,
      githubAccountId || null,
      fetchRemoteUrl,
    );
  } catch {
    fetched = false;
  }

  if (fetched) {
    await runGitCommandOrThrow(
      worktreeDirectory,
      ['branch', `--set-upstream-to=${upstream.full}`, localBranch],
      `Failed to set upstream to ${upstream.full}`
    );
    return;
  }

  await setBranchTrackingFallback(worktreeDirectory, localBranch, upstream);
};

export async function isGitRepository(directory) {
  const directoryPath = normalizeDirectoryPath(directory);
  if (!directoryPath || !fs.existsSync(directoryPath)) {
    return false;
  }

  const result = await runGitCommand(directoryPath, ['rev-parse', '--show-toplevel'], { read: true });
  if (!result.success || !String(result.stdout || '').trim()) {
    return false;
  }

  const [requestedDirectory, repositoryRoot] = await Promise.all([
    canonicalPath(directoryPath),
    canonicalPath(path.resolve(directoryPath, String(result.stdout).trim())),
  ]);
  return requestedDirectory === repositoryRoot;
}

const isInsideGitWorktree = async (directory) => {
  const directoryPath = normalizeDirectoryPath(directory);
  if (!directoryPath || !fs.existsSync(directoryPath)) return false;
  const result = await runGitCommand(directoryPath, ['rev-parse', '--is-inside-work-tree'], { read: true });
  return result.success && String(result.stdout || '').trim() === 'true';
};

export async function getGlobalIdentity() {
  const git = await createGlobalConfigGit();

  try {
    const userName = await git.getConfig('user.name', 'global').catch(() => null);
    const userEmail = await git.getConfig('user.email', 'global').catch(() => null);
    const sshCommand = await git.getConfig('core.sshCommand', 'global').catch(() => null);

    return {
      userName: userName?.value || null,
      userEmail: userEmail?.value || null,
      sshCommand: sshCommand?.value || null
    };
  } catch (error) {
    console.error('Failed to get global Git identity:', error);
    return {
      userName: null,
      userEmail: null,
      sshCommand: null
    };
  }
}

// The address with all parts, for the server's own use.
export async function getRemoteUrl(directory, remoteName = 'origin') {
  const git = await createGit(directory, { read: true });

  try {
    const url = await git.remote(['get-url', assertGitValue(remoteName, 'Remote')]);
    return url?.trim() || null;
  } catch {
    return null;
  }
}

export async function getCurrentIdentity(directory) {
  const git = await createGit(directory, { read: true });

  try {

    const userName = await git.getConfig('user.name', 'local').catch(() =>
      git.getConfig('user.name', 'global')
    );

    const userEmail = await git.getConfig('user.email', 'local').catch(() =>
      git.getConfig('user.email', 'global')
    );

    const sshCommand = await git.getConfig('core.sshCommand', 'local').catch(() =>
      git.getConfig('core.sshCommand', 'global')
    );

    return {
      userName: userName?.value || null,
      userEmail: userEmail?.value || null,
      sshCommand: sshCommand?.value || null
    };
  } catch (error) {
    console.error('Failed to get current Git identity:', error);
    return {
      userName: null,
      userEmail: null,
      sshCommand: null
    };
  }
}

export async function hasLocalIdentity(directory) {
  const git = await createGit(directory, { read: true });

  try {
    const localName = await git.getConfig('user.name', 'local').catch(() => null);
    const localEmail = await git.getConfig('user.email', 'local').catch(() => null);
    return Boolean(localName?.value || localEmail?.value);
  } catch {
    return false;
  }
}

export async function setLocalIdentity(directory, profile) {
  const git = await createGit(directory, { authConfigWrites: true });

  try {
    const authType = profile.authType || 'ssh';
    // Built before any write, so a refused key path leaves the config unchanged.
    const sshCommand = authType === 'ssh' && profile.sshKey ? buildSshCommand(profile.sshKey) : null;

    assertOptionalGitValue(profile.userName, 'User name');
    assertOptionalGitValue(profile.userEmail, 'User email');
    await git.addConfig('user.name', profile.userName, false, 'local');
    await git.addConfig('user.email', profile.userEmail, false, 'local');

    if (sshCommand) {
      await git.addConfig(
        'core.sshCommand',
        sshCommand,
        false,
        'local'
      );
      await git.raw(['config', '--local', '--unset', 'credential.helper']).catch(() => {});
    } else if (authType === 'token' && profile.host) {
      await git.addConfig(
        'credential.helper',
        'store',
        false,
        'local'
      );
      await git.raw(['config', '--local', '--unset', 'core.sshCommand']).catch(() => {});
    }

    return true;
  } catch (error) {
    console.error('Failed to set Git identity:', error);
    throw error;
  }
}

const coordinateStatus = createGitReadCoordinator();
export async function getBackgroundStatus(directory, options = {}) {
  const root = await realProjectFolder(normalizeDirectoryPath(directory));
  return coordinateStatus(JSON.stringify([root, options.mode === 'light' ? 'light' : 'full']),
    () => getStatus(root, { ...options, background: true }));
}

export async function getStatus(directory, options = {}) {
  const directoryPath = normalizeDirectoryPath(directory);
  const lightMode = options.mode === 'light';

  try {
    const directoryStat = await fsp.stat(directoryPath);
    if (!directoryStat.isDirectory()) {
      throw new Error('Git directory must be a directory');
    }

    const repositoryRootResult = await runGitCommand(directoryPath, ['rev-parse', '--show-toplevel'], { read: true });
    if (!repositoryRootResult.success || !String(repositoryRootResult.stdout || '').trim()) {
      if (!fs.existsSync(directoryPath)) {
        throw Object.assign(new Error(`Git directory no longer exists: ${directoryPath}`), { code: 'ENOENT' });
      }
      throw Object.assign(
        new Error(repositoryRootResult.message || `Not a Git repository: ${directoryPath}`),
        { code: 'GIT_NOT_REPOSITORY' },
      );
    }

    const [requestedDirectory, repositoryRoot] = await Promise.all([
      canonicalPath(directoryPath),
      canonicalPath(path.resolve(directoryPath, String(repositoryRootResult.stdout).trim())),
    ]);
    if (requestedDirectory !== repositoryRoot) {
      throw Object.assign(
        new Error(`Not a Git repository for the requested project directory: ${directoryPath}`),
        { code: 'GIT_REPOSITORY_CONTEXT_MISMATCH' },
      );
    }

    // Status is collected in the background throughout the UI. Git normally
    // refreshes and rewrites the index during status, which can collide with a
    // simultaneous checkout/reset. Disable only those optional writes while
    // preserving the status result itself.
    const git = await createGit(directoryPath, { read: true });
    const signal = backgroundGitSignal();
    const status = await git.status(options.background ? ['-uno'] : ['-uall']);
    const untracked = options.background ? await boundedUntracked({ binary: getGitBinary(), directory: directoryPath,
      env: await buildGitEnv(directoryPath, { read: true }), signal }) : null;
    if (untracked) for (const file of untracked.names) status.files.push({ path: file, index: '?', working_dir: '?' });


    // Light mode: skip numstat + new-file line counting for faster response
    const [stagedStatsRaw, workingStatsRaw] = lightMode
      ? ['', '']
      : await Promise.all([
          git.raw(['diff', ...GIT_READ_DIFF_FLAGS, '--cached', '--numstat', '-z']).catch(() => ''),
          git.raw(['diff', ...GIT_READ_DIFF_FLAGS, '--numstat', '-z']).catch(() => ''),
        ]);

    const stagedStats = parseNumstat(stagedStatsRaw), unstagedStats = parseNumstat(workingStatsRaw);
    const diffStats = {};
    for (const stats of [stagedStats, unstagedStats]) for (const [file, count] of Object.entries(stats)) {
      const previous = diffStats[file] ?? { insertions: 0, deletions: 0 };
      diffStats[file] = { insertions: previous.insertions + count.insertions, deletions: previous.deletions + count.deletions };
    }

    const MAX_NEW_FILE_STATS = 200;
    const MAX_NEW_FILE_STAT_SIZE = 1024 * 1024;
    const newFileStats = [];

    if (!lightMode) {
      const realDirectory = await realProjectFolder(directoryPath);
      for (const file of status.files) {
        signal?.throwIfAborted();
        if (newFileStats.length >= MAX_NEW_FILE_STATS) {
          break;
        }

        const working = (file.working_dir || '').trim();
        const indexStatus = (file.index || '').trim();
        const statusCode = working || indexStatus;

        if (statusCode !== '?' && statusCode !== 'A') {
          continue;
        }

        const existing = diffStats[file.path];
        if (existing && existing.insertions > 0) {
          continue;
        }

        try {
          const absolutePath = path.join(realDirectory, file.path);
          const stat = await fsp.lstat(absolutePath);
          if (stat.isSymbolicLink()) {
            // Git stores a link as one line, the path it names.
            newFileStats.push({ path: file.path, insertions: 1, deletions: 0 });
            continue;
          }
          if (!stat.isFile() || stat.size > MAX_NEW_FILE_STAT_SIZE) {
            continue;
          }

          const buffer = await readRealFile(absolutePath);
          if (buffer.indexOf(0) !== -1) {
            newFileStats.push({
              path: file.path,
              insertions: existing?.insertions ?? 0,
              deletions: existing?.deletions ?? 0,
            });
            continue;
          }

          const normalized = buffer.toString('utf8').replace(/\r\n/g, '\n');
          if (!normalized.length) {
            newFileStats.push({
              path: file.path,
              insertions: 0,
              deletions: 0,
            });
            continue;
          }

          const segments = normalized.split('\n');
          if (normalized.endsWith('\n')) {
            segments.pop();
          }

          const lineCount = segments.length;
          newFileStats.push({
            path: file.path,
            insertions: lineCount,
            deletions: 0,
          });
        } catch (error) {
          if (error?.code !== 'ENOENT') {
            console.warn('Failed to estimate diff stats for new file', file.path, error);
          }
        }
      }
    }

    for (const entry of newFileStats) {
      diffStats[entry.path] = { insertions: entry.insertions, deletions: entry.deletions };
      const file = status.files.find((item) => item.path === entry.path);
      if (file?.index === '?') unstagedStats[entry.path] = diffStats[entry.path];
    }

    const selectBaseRefForUnpublished = async (currentBranch) => {
      const candidates = [];
      const normalizedCurrentBranch = String(currentBranch || '').trim();
      const addCandidate = (ref, countsPullableBehind = false) => {
        if (!ref || ref.startsWith('-') || candidates.some((candidate) => candidate.ref === ref)) {
          return;
        }
        candidates.push({ ref, countsPullableBehind });
      };

      if (normalizedCurrentBranch && normalizedCurrentBranch !== 'HEAD') {
        addCandidate(`origin/${normalizedCurrentBranch}`, true);
      }

      const originHead = await git
        .raw(['symbolic-ref', '-q', 'refs/remotes/origin/HEAD'])
        .then((value) => String(value || '').trim())
        .catch(() => '');

      if (originHead) {
        // "refs/remotes/origin/main" -> "origin/main"
        const originHeadRef = originHead.replace(/^refs\/remotes\//, '');
        const originHeadBranch = originHeadRef.startsWith('origin/')
          ? originHeadRef.slice('origin/'.length)
          : originHeadRef;
        addCandidate(originHeadRef, Boolean(normalizedCurrentBranch && originHeadBranch === normalizedCurrentBranch));
      }

      addCandidate('origin/main', normalizedCurrentBranch === 'main');
      addCandidate('origin/master', normalizedCurrentBranch === 'master');
      addCandidate('main');
      addCandidate('master');

      for (const candidate of candidates) {
        const exists = await git
          .raw(['rev-parse', '--verify', candidate.ref])
          .then((value) => String(value || '').trim())
          .catch(() => '');
        if (exists) return candidate;
      }

      return null;
    };

    const tracking = status.tracking || null;
    let ahead = status.ahead;
    let behind = status.behind;

    // When no upstream is configured (common for new worktree branches), Git doesn't report ahead/behind.
    // We still want to show the number of unpublished commits to the user.
    // Light mode skips this — the basic ahead/behind from git status is sufficient for polling.
    if (!lightMode && !tracking && status.current) {
      const baseRef = await selectBaseRefForUnpublished(status.current);
      if (baseRef) {
        const divergenceRaw = await git
          .raw(['rev-list', '--left-right', '--count', `${baseRef.ref}...HEAD`])
          .then((value) => String(value || '').trim())
          .catch(() => '');
        const [behindRaw, aheadRaw] = divergenceRaw.split(/\s+/);
        const aheadCount = parseInt(aheadRaw, 10);
        const behindCount = parseInt(behindRaw, 10);
        if (Number.isFinite(aheadCount)) {
          ahead = aheadCount;
          behind = baseRef.countsPullableBehind && Number.isFinite(behindCount) ? behindCount : 0;
        }
      }
    }

    const { mergeInProgress, rebaseInProgress, headState } = await readGitOperationState(git);
    const indexPath = String(await git.raw(['rev-parse', '--git-path', 'index'])).trim();
    const indexVersion = await fileStatusVersion(directoryPath, indexPath);
    const fileVersions = {};
    for (const file of status.files) {
      signal?.throwIfAborted();
      fileVersions[file.path] = `${indexVersion}/${await fileStatusVersion(directoryPath, file.path)}`;
    }
    signal?.throwIfAborted();

    return {
      current: status.current,
      headState,
      tracking,
      ahead,
      behind,
      files: status.files.map((f) => ({
        path: f.path,
        index: f.index,
        working_dir: f.working_dir,
      })),
      isClean: status.isClean() && !untracked?.names.length && !untracked?.truncated,
      ...(untracked ? { untrackedTruncated: untracked.truncated, untrackedLimit: 2000 } : {}),
      fileVersions,
      diffStats: lightMode ? undefined : diffStats,
      stagedStats: lightMode ? undefined : stagedStats,
      unstagedStats: lightMode ? undefined : unstagedStats,
      mergeInProgress,
      rebaseInProgress,
    };
  } catch (error) {
    backgroundGitSignal()?.throwIfAborted();
    if (!isNotGitRepositoryError(error) && !isMissingDirectoryError(error, directoryPath)) {
      console.error('Failed to get Git status:', error);
    }
    throw error;
  }
}

// The diff of a file that Git does not track yet. Git gets the content that was
// read at the checked path, and never opens the file by its name. It goes through
// the file's own filters and attributes, into an index and an object store of
// this diff's own.
const diffNewFile = async (directoryPath, { relative, real }, flags) => {
  const entry = await fsp.lstat(real);
  const isLink = entry.isSymbolicLink();
  if (!isLink && !entry.isFile()) throw new Error('This folder has no file that Git tracks');
  const content = isLink ? await fsp.readlink(real, { encoding: 'buffer' }) : await readRealFile(real);
  let mode = '100644';
  if (isLink) mode = '120000';
  else if (entry.mode & 0o100) mode = '100755';
  const folder = await fsp.mkdtemp(path.join(os.tmpdir(), 'devryan-new-file-'));
  try {
    const env = {
      ...await buildGitEnv(directoryPath, { read: true }),
      GIT_INDEX_FILE: path.join(folder, 'index'),
      GIT_OBJECT_DIRECTORY: folder,
    };
    const run = (args, input = '') => gitWithInput(
      directoryPath, ['-c', 'core.splitIndex=false', '-c', 'core.safecrlf=false', ...args], input, env,
    );
    const prefix = (await run(['rev-parse', '--show-prefix'])).replace(/\n$/, '');
    const blob = (await run(['hash-object', '-w', '--stdin', ...(isLink ? [] : ['--path', relative])], content)).trim();
    const emptyTree = (await run(['hash-object', '-t', 'tree', '--stdin'])).trim();
    await run(['update-index', '--add', '-z', '--index-info'], `${mode} ${blob}\t${prefix}${relative.split(path.sep).join('/')}\0`);
    return await run(['diff', ...GIT_READ_DIFF_FLAGS, ...flags, '--cached', '--relative', emptyTree]);
  } finally {
    await fsp.rm(folder, { recursive: true, force: true });
  }
};

export async function getDiff(directory, { path, paths, staged = false, contextLines = 3 } = {}) {
  const git = await createGit(directory, { read: true });

  try {
    const args = ['diff', '--no-color', ...GIT_READ_DIFF_FLAGS, '--no-renames', '--src-prefix=a/', '--dst-prefix=b/'];

    if (typeof contextLines === 'number' && !Number.isNaN(contextLines)) {
      args.push(`-U${Math.max(0, contextLines)}`);
    }

    if (staged) {
      args.push('--cached');
    }

    const requestedPaths = Array.isArray(paths)
      ? paths.filter((value) => typeof value === 'string' && value.trim()).map((value) => value.trim())
      : path ? [path] : [];
    const selectedPaths = [];
    for (const value of requestedPaths) selectedPaths.push(await resolveProjectPath(normalizeDirectoryPath(directory), value));
    args.push('--', ...await diffPathspecs(normalizeDirectoryPath(directory), selectedPaths.map(({ pathspec }) => pathspec)));

    const diff = await git.raw(args);
    if (diff && diff.trim().length > 0) {
      return diff;
    }

    if (staged || selectedPaths.length !== 1) {
      return diff;
    }

    const [singlePath] = selectedPaths;

    try {
      await git.raw(['ls-files', '--error-unmatch', '--', singlePath.pathspec]);
      return diff;
    } catch {
      return await diffNewFile(normalizeDirectoryPath(directory), singlePath, [
        '--no-color',
        ...(typeof contextLines === 'number' && !Number.isNaN(contextLines) ? [`-U${Math.max(0, contextLines)}`] : []),
      ]);
    }
  } catch (cause) {
    const error = explainTooLarge(cause);
    console.error('Failed to get Git diff:', error);
    throw error;
  }
}

export async function getRangeDiff(directory, { base, head, path, contextLines = 3 } = {}) {
  const git = await createGit(directory, { read: true });
  const baseRef = typeof base === 'string' ? base.trim() : '';
  const headRef = typeof head === 'string' ? head.trim() : '';
  if (!baseRef || !headRef) {
    throw new Error('base and head are required');
  }
  assertCommitName(baseRef, 'Base');
  assertCommitName(headRef, 'Head');

  // Prefer remote-tracking base ref so merged commits don't reappear
  // when local base branch is stale (common when user stays on feature branch).
  let resolvedBase = baseRef;
  const originCandidate = `refs/remotes/origin/${baseRef}`;
  try {
    const verified = await git.raw(['rev-parse', '--verify', originCandidate]);
    if (verified && verified.trim()) {
      resolvedBase = `origin/${baseRef}`;
    }
  } catch {
    // ignore
  }

  const args = ['diff', '--no-color', ...GIT_READ_DIFF_FLAGS, '--no-renames', '--src-prefix=a/', '--dst-prefix=b/'];
  if (typeof contextLines === 'number' && !Number.isNaN(contextLines)) {
    args.push(`-U${Math.max(0, contextLines)}`);
  }
  args.push('--end-of-options', `${resolvedBase}...${headRef}`);
  args.push(
    '--',
    ...await diffPathspecs(
      normalizeDirectoryPath(directory),
      path ? [(await resolveProjectPath(normalizeDirectoryPath(directory), path)).pathspec] : [],
    ),
  );
  const diff = await git.raw(args);
  return diff;
}

const IMAGE_EXTENSIONS = ['png', 'jpg', 'jpeg', 'gif', 'svg', 'webp', 'ico', 'bmp', 'avif'];

const BINARY_SNIFF_BYTES = 8192;

function isImageFile(filePath) {
  const ext = filePath.split('.').pop()?.toLowerCase();
  return IMAGE_EXTENSIONS.includes(ext || '');
}

function getImageMimeType(filePath) {
  const ext = filePath.split('.').pop()?.toLowerCase();
  const mimeMap = {
    'png': 'image/png',
    'jpg': 'image/jpeg',
    'jpeg': 'image/jpeg',
    'gif': 'image/gif',
    'svg': 'image/svg+xml',
    'webp': 'image/webp',
    'ico': 'image/x-icon',
    'bmp': 'image/bmp',
    'avif': 'image/avif',
  };
  return mimeMap[ext] || 'application/octet-stream';
}

const parseIsBinaryFromNumstat = (raw) => {
  const text = String(raw || '').trim();
  if (!text) {
    return false;
  }

  // Expected format: <added>\t<deleted>\t<path>
  const firstLine = text.split('\n').map((line) => line.trim()).find(Boolean) || '';
  const [added, deleted] = firstLine.split('\t');
  return added === '-' || deleted === '-';
};

const looksBinaryBySniff = async (realPath) => {
  try {
    const handle = await openRealFile(realPath);
    try {
      const buffer = Buffer.alloc(BINARY_SNIFF_BYTES);
      const { bytesRead } = await handle.read(buffer, 0, BINARY_SNIFF_BYTES, 0);
      if (bytesRead <= 0) {
        return false;
      }
      return buffer.subarray(0, bytesRead).includes(0);
    } finally {
      await handle.close();
    }
  } catch {
    return false;
  }
};

const isBinaryDiff = async (directoryPath, target, staged) => {
  const { pathspec } = target;
  // Fast path: ask git for numstat. For binary, it returns "-\t-\t<path>".
  const args = ['diff', ...GIT_READ_DIFF_FLAGS, '--numstat', '-z'];
  if (staged) {
    args.push('--cached');
  }
  args.push('--', pathspec);

  const result = await runGitCommand(directoryPath, args, { read: true });
  if (parseIsBinaryFromNumstat(result.stdout)) {
    return true;
  }

  // Fallback for untracked files (diff output is empty)
  if (!staged) {
    const tracked = await runGitCommand(directoryPath, ['ls-files', '--error-unmatch', '--', pathspec], { read: true }).then((r) => r.success);
    if (!tracked) {
      const added = await diffNewFile(directoryPath, target, ['--numstat']).catch(() => '');
      if (parseIsBinaryFromNumstat(added)) return true;
    }
  }

  return false;
};

export async function getFileDiff(directory, { path: filePath, staged = false } = {}) {
  if (!directory || !filePath) {
    throw new Error('directory and path are required for getFileDiff');
  }

  const directoryPath = normalizeDirectoryPath(directory);
  const target = await resolveProjectPath(directoryPath, filePath);
  // Git stores a link as the path it names, and so does this view.
  const link = await fsp.readlink(target.absolute).catch(() => null);
  // `./` makes Git read the path from the project's folder, not the repository's.
  const headFile = `HEAD:./${target.relative}`;
  const git = await createGit(directoryPath, { read: true });
  const isImage = isImageFile(filePath);
  const mimeType = isImage ? getImageMimeType(filePath) : null;

  if (!isImage) {
    const isBinaryBySniff = link === null && await looksBinaryBySniff(target.real);
    const isBinary = isBinaryBySniff || (await isBinaryDiff(directoryPath, target, staged));
    if (isBinary) {
      return {
        original: '',
        modified: '',
        path: filePath,
        isBinary: true,
      };
    }
  }

  let original = '';
  try {
    if (isImage) {
      // For images, use git show with raw output and convert to base64
      try {
        const env = await buildGitEnv(directoryPath, { read: true });
        const { stdout } = await withRealFolder(directoryPath, (cwd) => execFileAsync(getGitBinary(), ['show', headFile], {
          cwd,
          env,
          encoding: 'buffer',
          windowsHide: true,
          maxBuffer: 50 * 1024 * 1024, // 50MB max
        }));
        if (stdout && stdout.length > 0) {
          original = `data:${mimeType};base64,${stdout.toString('base64')}`;
        }
      } catch (error) {
        const env = await buildGitEnv(directoryPath, { read: true });
        const missing = await explainReadFailure(directoryPath, parseGitErrorText(error), env);
        if (missing) throw missing;
        original = '';
      }
    } else {
      original = await git.raw(['show', headFile]);
    }
  } catch (error) {
    // A file that is not in the last commit has no earlier side.
    if (isPartialCloneError(error)) throw error;
    original = '';
  }

  let modified = '';
  try {
    if (link !== null) {
      modified = isImage ? `data:${mimeType};base64,${Buffer.from(link).toString('base64')}` : link;
    } else if ((await fsp.lstat(target.real)).isFile()) {
      if (isImage) {
        // For images, read as binary and convert to data URL
        const buffer = await readRealFile(target.real);
        modified = `data:${mimeType};base64,${buffer.toString('base64')}`;
      } else {
        modified = (await readRealFile(target.real)).toString('utf8');
      }
    }
  } catch (error) {
    if (error && typeof error === 'object' && error.code === 'ENOENT') {
      modified = '';
    } else {
      console.error('Failed to read modified file contents for diff:', error);
      throw error;
    }
  }

  return {
    original,
    modified,
    path: filePath,
    isBinary: false,
  };
}

async function revertFileUnlocked(directory, filePath) {
  const directoryPath = normalizeDirectoryPath(directory);
  const { relative, pathspec } = await resolveProjectPath(directoryPath, filePath);
  if (relative === '.') throw invalidArgument('Choose a file or folder inside the project to revert');
  const git = await createGit(directoryPath);
  await assertManagedMutationBranch(directoryPath, git);

  const isTracked = await git
    .raw(['ls-files', '--error-unmatch', '--', pathspec])
    .then(() => true)
    .catch(() => false);

  if (!isTracked) {
    // Only Git removes files here: it keeps a repository inside the project,
    // and when it cannot read the index, "untracked" is not known to be true.
    await git.raw(['clean', '-f', '-d', '--', pathspec]);
    return;
  }

  try {
    await withIndexLockRetry(() => git.raw(['restore', '--staged', '--', pathspec]));
  } catch {
    await withIndexLockRetry(() => git.raw(['reset', 'HEAD', '--', pathspec])).catch(() => {});
  }

  try {
    await withIndexLockRetry(() => git.raw(['restore', '--', pathspec]));
  } catch {
    try {
      await withIndexLockRetry(() => git.raw(['checkout', '--', pathspec]));
    } catch (fallbackError) {
      console.error('Failed to revert git file:', fallbackError);
      throw fallbackError;
    }
  }
}

async function stageFileUnlocked(directory, filePath) {
  const directoryPath = normalizeDirectoryPath(directory);
  const git = await createGit(directoryPath);
  await assertManagedMutationBranch(directoryPath, git);
  const { pathspec } = await resolveProjectPath(directoryPath, filePath);
  await withIndexLockRetry(() => git.raw(['add', '--', pathspec]));
}

async function unstageFileUnlocked(directory, filePath) {
  const directoryPath = normalizeDirectoryPath(directory);
  const git = await createGit(directoryPath);
  await assertManagedMutationBranch(directoryPath, git);
  const { pathspec } = await resolveProjectPath(directoryPath, filePath);

  try {
    await withIndexLockRetry(() => git.raw(['restore', '--staged', '--', pathspec]));
  } catch {
    await withIndexLockRetry(() => git.raw(['reset', 'HEAD', '--', pathspec]));
  }
}

const HUNK_ACTION_FLAGS = {
  stage: ['--cached'],
  unstage: ['--cached', '--reverse'],
  discard: ['--reverse'],
};

const writeTempPatchFile = async (patch) => {
  const tmpPath = path.join(os.tmpdir(), `devryan-hunk-${Date.now()}-${Math.random().toString(36).slice(2)}.patch`);
  await fsp.writeFile(tmpPath, patch, 'utf8');
  return tmpPath;
};

// Stage / unstage / discard a single diff hunk by applying a one-hunk patch with
// `git apply` (--cached / --reverse matrix). A `--check` dry-run first surfaces a
// clear "no longer applies" error if the index drifted.
async function applyHunkUnlocked(directory, filePath, options = {}) {
  const action = options?.action;
  if (!action || !HUNK_ACTION_FLAGS[action]) {
    throw new Error('Invalid hunk action');
  }
  const patch = typeof options?.patch === 'string' ? options.patch : '';
  if (!patch.trim()) {
    throw new Error('patch is required to apply a hunk');
  }
  if (!/^@@\s/m.test(patch)) {
    throw new Error('patch does not contain a hunk header');
  }

  const directoryPath = normalizeDirectoryPath(directory);
  if (path.isAbsolute(filePath)) throw invalidArgument('Invalid file path');
  const { pathspec } = await resolveProjectPath(directoryPath, filePath);
  const git = await createGit(directoryPath);
  await assertManagedMutationBranch(directoryPath, git);

  const current = await git.raw(['diff', '--no-color', '--no-ext-diff', '--no-textconv', '--no-renames',
    '--src-prefix=a/', '--dst-prefix=b/', '-U3', ...(action === 'unstage' ? ['--cached'] : []), '--', pathspec]);
  const canonicalPatch = currentHunkPatch(current, patch);

  const flags = HUNK_ACTION_FLAGS[action];
  let tmpPath = null;
  try {
    tmpPath = await writeTempPatchFile(canonicalPatch);

    try {
      await git.raw(['apply', ...flags, '--check', tmpPath]);
    } catch (checkError) {
      const text = parseGitErrorText(checkError);
      throw new Error(
        text
          ? `Hunk no longer applies — refresh and try again.\n${text}`
          : 'Hunk no longer applies — refresh and try again.'
      );
    }

    await withIndexLockRetry(() => git.raw(['apply', ...flags, tmpPath]));
  } finally {
    if (tmpPath) {
      await fsp.rm(tmpPath, { force: true }).catch(() => {});
    }
  }
}

const FILTERED_NAMES_SHOWN = 5;

// Runs Git with `input` and discards its output, which can be whole files.
const runGitDiscardingOutput = async (directory, args, input) => {
  const env = await buildGitEnv(directory);
  return withRealFolder(directory, (cwd) => new Promise((resolve, reject) => {
    const child = spawn(getGitBinary(), args, { cwd, env, windowsHide: true, stdio: ['pipe', 'ignore', 'ignore'] });
    child.once('error', reject);
    child.once('close', (code) => resolve(code === 0));
    // Git exits before it reads everything when a filter fails.
    child.stdin.on('error', () => {});
    child.stdin.end(input);
  }));
};

// What a view answers when a file does not fit into the answer of Git.
const explainTooLarge = (error) => (error?.code === 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER'
  ? createGitOperationError('This file is too large to show here.', 'GIT_FILE_TOO_LARGE', 413)
  : error);

const gitWithInput = async (directory, args, input, env) => {
  const environment = env ?? await buildGitEnv(directory);
  return withRealFolder(directory, async (cwd) => {
    const command = execFileAsync(getGitBinary(), args, {
      cwd, env: environment, windowsHide: true, maxBuffer: 64 * 1024 * 1024,
    });
    command.child.stdin.on('error', () => {});
    command.child.stdin.end(input);
    return String((await command).stdout || '');
  });
};

// A required filter that cannot produce a file (Git LFS without a credential
// for a private repository) makes Git stop a merge or rebase half way, with
// some files already written. Filters get no token, so the files that `target`
// brings in run through their filters first, before anything is changed. What
// Git LFS downloads for this check stays in its store for the merge.
const assertIncomingFilesReadable = async (directory, target, { rebase }) => {
  const cwd = normalizeDirectoryPath(directory);
  const required = await runGitCommand(cwd, ['config', '--null', '--type=bool', '--get-regexp', '^filter\\..*\\.required$']);
  const drivers = new Set(required.stdout.split('\0')
    .filter((entry) => entry.endsWith('\ntrue'))
    .map((entry) => entry.slice('filter.'.length, -'.required\ntrue'.length)));
  if (drivers.size === 0) return;

  // An up-to-date branch gets no file, and Git itself refuses to fast-forward
  // a diverged one before it writes any.
  if ((await runGitCommand(cwd, ['merge-base', '--is-ancestor', target, 'HEAD'])).success) return;
  if (!rebase && !(await runGitCommand(cwd, ['merge-base', '--is-ancestor', 'HEAD', target])).success) return;

  const changed = await runGitCommandOrThrow(cwd, [
    'diff-tree', '-r', '-z', '--raw', '--no-abbrev', '--no-renames', '--diff-filter=d', 'HEAD', target,
  ], 'Failed to list incoming files');
  const fields = changed.stdout.split('\0');
  const objects = new Map();
  for (let index = 0; index + 1 < fields.length; index += 2) {
    const [, mode, , object] = fields[index].split(' ');
    if (mode === '100644' || mode === '100755') objects.set(fields[index + 1], object);
  }
  if (objects.size === 0) return;

  // The attributes that apply are the incoming ones. Git before 2.41 cannot
  // read them from a commit and uses the checked-out ones.
  const source = (await runGitCommand(cwd, [`--attr-source=${target}`, 'rev-parse', 'HEAD'])).success
    ? [`--attr-source=${target}`] : [];
  const attributes = (await gitWithInput(cwd, [...source, 'check-attr', '--stdin', '-z', 'filter'], [...objects.keys(), ''].join('\0')))
    .split('\0');
  let filtered = [];
  for (let index = 0; index + 2 < attributes.length; index += 3) {
    if (drivers.has(attributes[index + 2])) filtered.push({ file: attributes[index], driver: attributes[index + 2] });
  }
  if (filtered.length === 0) return;

  // Files outside a sparse checkout are not written, so no filter runs for them.
  const sparse = await runGitCommand(cwd, ['config', '--type=bool', '--get', 'core.sparseCheckout']);
  if (sparse.stdout.trim() === 'true') {
    const inside = await gitWithInput(cwd, ['sparse-checkout', 'check-rules', '-z'], [...filtered.map(({ file }) => file), ''].join('\0'))
      .then((output) => new Set(output.split('\0')), () => null);
    // Git before 2.41 cannot say which files these are.
    if (!inside) return;
    filtered = filtered.filter(({ file }) => inside.has(file));
  }

  // One request per line, so a name with a line break is left to the merge.
  const requests = filtered.filter(({ file }) => !file.includes('\n')).map(({ file }) => `${objects.get(file)} ${file}\n`);
  if (requests.length === 0) return;
  if (await runGitDiscardingOutput(cwd, [...source, 'cat-file', '--filters', '--batch'], requests.join(''))) return;

  const names = filtered.slice(0, FILTERED_NAMES_SHOWN).map(({ file }) => file).join(', ');
  const more = filtered.length > FILTERED_NAMES_SHOWN ? ` and ${filtered.length - FILTERED_NAMES_SHOWN} more` : '';
  throw createGitOperationError(
    `Nothing was pulled: the ${[...new Set(filtered.map(({ driver }) => driver))].join(', ')} filter could not read the incoming `
    + `files it handles (${names}${more}). DevRyan gives filters no GitHub credential. If these are Git LFS files, `
    + 'run `git lfs fetch` for this branch on the host, then pull again.',
    'GIT_FILTER_CONTENT_UNAVAILABLE',
    409,
  );
};

async function pullUnlocked(directory, options = {}) {
  const git = await createGit(directory);
  await assertGitRemoteReady(git);
  const { principal, assignment } = resolveManagedGitAssignment(directory);
  if (principal) {
    await assertManagedMutationBranch(directory, git);
    const currentBranch = await getCheckedOutBranch(git);
    if (options.remote && options.remote !== 'origin') throw new Error('Managed workspaces may only pull from origin');
    if (options.branch && cleanBranchName(options.branch) !== currentBranch) {
      throw new Error('Managed workspaces may only pull the checked-out branch');
    }
    try {
      const remote = managedRemote(assignment);
      const network = await createGit(directory, { includeCredentials: true, remote });
      await network.raw(['fetch', remote, `refs/heads/${currentBranch}:refs/remotes/origin/${currentBranch}`]);
      await assertIncomingFilesReadable(directory, `refs/remotes/origin/${currentBranch}`, { rebase: options.rebase === true });
      if (options.rebase === true) await git.raw(['rebase', `origin/${currentBranch}`]);
      else await git.raw(['merge', '--ff-only', `origin/${currentBranch}`]);
      return { success: true, summary: {}, files: [], insertions: 0, deletions: 0 };
    } catch (error) {
      if (error?.code === 'GIT_FILTER_CONTENT_UNAVAILABLE') throw error;
      if (isGitConflictError(error)) {
        return {
          ...(await readConflictResult(git)),
          summary: {},
          files: [],
          insertions: 0,
          deletions: 0,
        };
      }
      if (GIT_DIVERGENCE_PATTERN.test(parseGitErrorText(error))) {
        throw createGitOperationError(
          'The managed branch has diverged from its remote branch. Rebase or merge it before pulling again.',
          'GIT_DIVERGED',
          409,
        );
      }
      throw error;
    }
  }
  assertOptionalGitValue(options.remote, 'Remote');
  assertOptionalGitValue(options.branch, 'Branch');
  const pullOptions = gitFlags('pull', options.options);
  if (options.rebase === true) pullOptions.push('--rebase');

  try {
    const result = await git.pull(
      options.remote || 'origin',
      options.branch,
      pullOptions
    );

    return {
      success: true,
      summary: result.summary,
      files: result.files,
      insertions: result.insertions,
      deletions: result.deletions
    };
  } catch (error) {
    console.error('Failed to pull:', error);
    throw error;
  }
}

export async function listStashes(directory) {
  const git = await createGit(directory, { read: true });
  const output = await git.raw(['stash', 'list', '--format=%gd%x1f%gs%x1f%cr%x1f%H']);
  return String(output || '')
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => {
      const [ref = '', message = '', relativeTime = '', hash = ''] = line.split('\x1f');
      return { ref, message, relativeTime, hash };
    })
    .filter((entry) => entry.ref);
}

export async function countStashFiles(directory, refs = []) {
  const git = await createGit(directory, { read: true });
  const uniqueRefs = Array.from(new Set((Array.isArray(refs) ? refs : []).map((ref) => String(ref || '').trim()).filter(Boolean)));
  const counts = {};
  const concurrency = 4;
  let cursor = 0;

  const worker = async () => {
    while (cursor < uniqueRefs.length) {
      const ref = uniqueRefs[cursor++];
      if (!ref) continue;
      try {
        const names = await git.raw(['stash', 'show', '--name-only', assertGitValue(ref, 'Stash')]);
        counts[ref] = String(names || '').split('\n').map((line) => line.trim()).filter(Boolean).length;
      } catch {
        counts[ref] = 0;
      }
    }
  };

  await Promise.all(Array.from({ length: Math.min(concurrency, uniqueRefs.length) }, () => worker()));
  return counts;
}
async function stashPushUnlocked(directory, options = {}) {
  const git = await createGit(directory);
  const message = typeof options.message === 'string' && options.message.trim()
    ? options.message.trim()
    : `DevRyan stash ${new Date().toISOString()}`;
  try {
    const output = await withIndexLockRetry(
      () => git.raw(['stash', 'push', '--include-untracked', '-m', message]),
    );
    return {
      success: true,
      created: !/no local changes/i.test(String(output || '')),
      message,
      output: String(output || '').trim(),
    };
  } catch (error) {
    if (isGitConflictError(error)) {
      const conflict = await readConflictResult(git);
      throw createGitOperationError(
        'Resolve merge conflicts before continuing',
        'GIT_UNMERGED_INDEX',
        409,
        conflict.conflictFiles,
      );
    }
    throw error;
  }
}

const stashRef = (options) => assertGitValue(
  typeof options.ref === 'string' && options.ref.trim() ? options.ref.trim() : 'stash@{0}',
  'Stash',
);

async function stashApplyUnlocked(directory, options = {}) {
  const git = await createGit(directory);
  const ref = stashRef(options);
  await withIndexLockRetry(() => git.raw(['stash', 'apply', ref]));
  return { success: true, ref };
}

export async function stashDrop(directory, options = {}) {
  const git = await createGit(directory);
  const ref = stashRef(options);
  await withIndexLockRetry(() => git.raw(['stash', 'drop', ref]));
  return { success: true, ref };
}

async function stashPopUnlocked(directory, options = {}) {
  const ref = stashRef(options);
  await stashApply(directory, { ref });
  await stashDrop(directory, { ref });
  return { success: true, ref };
}

const PUSH_STDOUT_MAX = 1024 * 1024;

const pushRejectedError = (result) => Object.assign(
  gitStateError('GIT_PUSH_REJECTED', pushRejectedMessage(result.rejected)),
  { rejected: result.rejected, pushed: result.pushed },
);

const pushFailedError = (log) => {
  const details = pushHookFailureDetails(log);
  const summary = pushHookFailureSummary(log) || details.split('\n')[0] || 'Unable to contact the remote';
  return Object.assign(
    new Error(`Push failed: ${scrubGitOutput(summary).slice(0, 160)}`),
    { code: 'GIT_PUSH_FAILED', statusCode: 500, details },
  );
};

// Keep porcelain stdout on failure so rejected refs remain distinguishable
// from transport errors. All app pushes skip local pre-push hooks.
async function runPush(git, args, directory) {
  let stdout = '';
  let stderr = '';
  git.outputHandler((_command, out, err, commandArgs) => {
    if (!commandArgs.includes('--porcelain')) return;
    out.on('data', (chunk) => { if (stdout.length < PUSH_STDOUT_MAX) stdout += String(chunk); });
    err.on('data', (chunk) => { if (stderr.length < PUSH_STDOUT_MAX) stderr += String(chunk); });
  });
  let output;
  try {
    output = await git.raw(['push', '--porcelain', ...args, '--no-verify']);
  } catch (error) {
    const partial = parsePushResult(stdout, directory);
    if (partial.rejected.length) throw pushRejectedError(partial);
    const captured = [stderr, stdout].filter(Boolean).join('\n');
    const log = captured || parseGitErrorText(error);
    throw pushFailedError(log);
  } finally {
    git.outputHandler(undefined);
  }
  const result = parsePushResult(output, directory);
  if (!result.success) throw pushRejectedError(result);
  return result;
}

export async function push(directory, options = {}) {
  const git = await createGit(directory);
  await assertGitRemoteReady(git);
  const { principal, assignment } = resolveManagedGitAssignment(directory);
  if (principal) {
    await assertManagedMutationBranch(directory, git);
    const currentBranch = await getCheckedOutBranch(git);
    if (!principal.githubAccountId || !getGitHubAuthById(principal.githubAccountId)) {
      throw new Error('The assigned GitHub account is not connected on this host');
    }
    if (options.remote && options.remote !== 'origin') throw new Error('Managed workspaces may only push to origin');
    if (options.branch && cleanBranchName(options.branch) !== currentBranch) {
      throw new Error('Managed workspaces may only push the checked-out branch');
    }
    const remote = managedRemote(assignment);
    const network = await createGit(directory, { includeCredentials: true, remote });
    const result = await runPush(network, [
      remote,
      `refs/heads/${currentBranch}:refs/heads/${currentBranch}`,
    ], directory);
    // Pushing to a URL does not update the remote-tracking ref; sync it so
    // status/log reflect the push without requiring a fetch.
    try {
      const pushedSha = (await git.raw(['rev-parse', `refs/heads/${currentBranch}`])).trim();
      if (pushedSha) {
        await git.raw(['update-ref', `refs/remotes/origin/${currentBranch}`, pushedSha]);
      }
    } catch {
      // Best effort: a failed tracking-ref update only delays UI freshness.
    }
    // Keep the managed API's branch label; pushed[] retains exact porcelain refs.
    return { ...result, ref: currentBranch };
  }

  const branch = await getCheckedOutBranch(git);
  const config = async (key) => String(await git.raw(['config', '--get', key]).catch(() => '')).trim();
  const [upstreamRemote, pushRemote, pushDefault, remotes] = await Promise.all([
    branch ? config(`branch.${branch}.remote`) : '',
    branch ? config(`branch.${branch}.pushRemote`) : '',
    config('remote.pushDefault'),
    git.getRemotes(),
  ]);
  const remote = String(options.remote || '').trim()
    || pushRemote
    || pushDefault
    || upstreamRemote
    || remotes.find((entry) => entry.name === 'origin')?.name
    || (remotes.length === 1 ? remotes[0].name : '');
  if (!remote) throw gitStateError('GIT_PUSH_REMOTE_REQUIRED', 'Choose a push remote for this repository.');
  assertGitValue(remote, 'Remote');
  assertOptionalGitValue(options.branch, 'Branch');
  const flags = gitFlags('push', options.options);
  try {
    return await runPush(git, [...flags, remote, ...(options.branch ? [options.branch] : [])], directory);
  } catch (error) {
    // Only the first publication of a branch may add upstream configuration.
    // Other failures retain their original error and never select a new remote.
    if (error?.code === 'GIT_PUSH_REJECTED' || options.branch || !branch
      || !/has no upstream|no upstream branch/i.test(parseGitErrorText(error))) throw error;
    return runPush(git, [...flags, '--set-upstream', remote, branch], directory);
  }
}

export async function deleteRemoteBranch(directory, options = {}) {
  const { branch, remote } = options;
  if (!branch) {
    throw new Error('branch is required to delete remote branch');
  }

  const git = await createGit(directory);
  const targetBranch = branch.startsWith('refs/heads/')
    ? branch.substring('refs/heads/'.length)
    : branch;
  const remoteName = assertGitValue(remote || 'origin', 'Remote');

  try {
    await runPush(git, [remoteName, `:${targetBranch}`], directory);
    return { success: true };
  } catch (error) {
    console.error('Failed to delete remote branch:', error);
    throw error;
  }
}

export async function fetch(directory, options = {}) {
  const git = await createGit(directory);
  const { principal, assignment } = resolveManagedGitAssignment(directory);
  if (principal) {
    await assertManagedMutationBranch(directory, git);
    const currentBranch = await getCheckedOutBranch(git);
    if (options.remote && options.remote !== 'origin') throw new Error('Managed workspaces may only fetch from origin');
    const fetchBranch = await assertManagedFetchBranchAllowed({
      directory,
      principal,
      assignment,
      currentBranch,
      requestedBranch: options.branch,
    });
    const remote = managedRemote(assignment);
    const network = await createGit(directory, { includeCredentials: true, remote });
    await network.raw([
      'fetch',
      remote,
      `refs/heads/${fetchBranch}:refs/remotes/origin/${fetchBranch}`,
    ]);
    return { success: true };
  }

  assertOptionalGitValue(options.remote, 'Remote');
  assertOptionalGitValue(options.branch, 'Branch');
  const fetchOptions = gitFlags('fetch', options.options);

  try {
    await git.fetch(
      options.remote || 'origin',
      options.branch,
      fetchOptions
    );

    return { success: true };
  } catch (error) {
    console.error('Failed to fetch:', error);
    throw error;
  }
}

async function commitUnlocked(directory, message, options = {}) {
  const git = await createGit(directory);

  try {
    await assertManagedMutationBranch(directory, git);
    const requestedFiles = Array.isArray(options.files)
      ? options.files
        .map((value) => String(value || '').trim())
        .filter(Boolean)
      : [];
    const pathspecs = new Map();
    for (const file of requestedFiles) {
      pathspecs.set(file, (await resolveProjectPath(normalizeDirectoryPath(directory), file)).pathspec);
    }
    let filesToCommit = requestedFiles;

    if (options.stagedOnly) {
      filesToCommit = [];
    } else if (options.addAll) {
      await withIndexLockRetry(() => git.add('.'));
    } else if (requestedFiles.length > 0) {
      const status = await git.status();
      const fileStatusByPath = new Map(status.files.map((file) => [file.path, file]));
      filesToCommit = requestedFiles.filter((filePath) => fileStatusByPath.has(filePath));

      if (filesToCommit.length === 0) {
        throw new Error('No selected files are available to commit. Refresh git status and try again.');
      }

      const filesNeedingAdd = filesToCommit.filter((filePath) => {
        const fileStatus = fileStatusByPath.get(filePath);
        if (!fileStatus) {
          return false;
        }

        const alreadyFullyStaged = fileStatus.index !== ' ' && fileStatus.working_dir === ' ';
        return !alreadyFullyStaged;
      });

      if (filesNeedingAdd.length > 0) {
        await withIndexLockRetry(() => git.raw(['add', '--', ...filesNeedingAdd.map((file) => pathspecs.get(file))]));
      }
    }

    const commitArgs =
      !options.addAll && filesToCommit.length > 0
        ? filesToCommit.map((file) => pathspecs.get(file))
        : undefined;

    let result;
    try {
      // simple-git writes the options last, so the files go with them, after `--`.
      result = await withIndexLockRetry(() => git.commit(message, undefined, [
        ...(options.amend ? ['--amend'] : []),
        ...(commitArgs ? ['--', ...commitArgs] : []),
      ]));
    } catch (error) {
      const gitErrorText = parseGitErrorText(error);
      const isPathspecError = gitErrorText.includes('pathspec') && gitErrorText.includes('did not match any files');
      if (!isPathspecError || !commitArgs || commitArgs.length === 0) {
        throw error;
      }

      // Fallback for deleted/stale selections: commit currently staged changes.
      result = options.amend
        ? await git.commit(message, undefined, ['--amend'])
        : await git.commit(message);
    }

    return {
      success: true,
      commit: result.commit,
      branch: result.branch,
      summary: result.summary
    };
  } catch (error) {
    if (isGitConflictError(error)) {
      const conflict = await readConflictResult(git);
      throw createGitOperationError(
        'Resolve merge conflicts before continuing',
        'GIT_UNMERGED_INDEX',
        409,
        conflict.conflictFiles,
      );
    }
    console.error('Failed to commit:', error);
    throw error;
  }
}

// Routine listings ('local') read refs only: no credentials and no network.
// 'live' verifies remote-tracking refs with `ls-remote --heads` per remote; it
// never fetches.
export async function getBranches(directory, { remote = 'local' } = {}) {
  const live = remote === 'live';
  const git = await createGit(directory, { read: true });

  try {
    const result = await git.branch();

    const allBranches = result.all;
    const remoteBranches = parseRemoteBranches(allBranches.filter(branch => branch.startsWith('remotes/')));
    const activeRemoteBranches = live
      ? await filterActiveRemoteBranches(directory, git, remoteBranches)
      : remoteBranches.map(({ remoteBranch }) => remoteBranch);

    const filteredAll = [
      ...allBranches.filter(branch => !branch.startsWith('remotes/')),
      ...activeRemoteBranches
    ];

    return {
      all: filteredAll,
      current: result.current,
      branches: result.branches
    };
  } catch (error) {
    if (isNotGitRepositoryError(error)) {
      return {
        all: [],
        current: null,
        branches: {}
      };
    }
    console.error('Failed to get branches:', error);
    throw error;
  }
}

// Remote-tracking refs as { remoteBranch, remoteName, branchName }, without the
// symbolic `remotes/<remote>/HEAD` pointer.
function parseRemoteBranches(remoteBranches) {
  return remoteBranches
    .map((remoteBranch) => {
      const match = remoteBranch.match(/^remotes\/([^/]+)\/(.+)$/);
      if (!match) {
        return null;
      }
      return {
        remoteBranch,
        remoteName: match[1],
        branchName: match[2],
      };
    })
    .filter(Boolean)
    .filter(({ branchName }) => branchName !== 'HEAD');
}

async function filterActiveRemoteBranches(directory, git, parsedRemoteBranches) {
  const { principal } = resolveManagedGitAssignment(directory);
  try {
    const remotes = await git.getRemotes();
    const branchesByRemote = new Map();

    await Promise.all(remotes.map(async (remote) => {
      try {
        const network = principal
          ? await createGit(directory, { includeCredentials: true, remote: remote.name, read: true })
          : git;
        const lsRemoteResult = await network.raw(['ls-remote', '--heads', assertGitValue(remote.name, 'Remote')]);
        const actualRemoteBranches = new Set();
        const lines = lsRemoteResult.trim().split('\n');
        for (const line of lines) {
          if (line.includes('\trefs/heads/')) {
            const branchName = line.split('\t')[1].replace('refs/heads/', '');
            actualRemoteBranches.add(branchName);
          }
        }
        branchesByRemote.set(remote.name, actualRemoteBranches);
      } catch {
        // Keep local remote-tracking refs when a remote cannot be verified.
      }
    }));

    return parsedRemoteBranches
      .filter(({ remoteName, branchName }) => {
        if (!branchesByRemote.has(remoteName)) {
          return true;
        }
        return branchesByRemote.get(remoteName).has(branchName);
      })
      .map(({ remoteBranch }) => remoteBranch);
  } catch (error) {
    console.warn('Failed to filter active remote branches, returning all:', error.message);
    return parsedRemoteBranches.map(({ remoteBranch }) => remoteBranch);
  }
}

async function createBranchUnlocked(directory, branchName, options = {}) {
  assertBranchCreationAllowed();
  assertGitValue(branchName, 'Branch');
  assertOptionalGitValue(options.startPoint, 'Start point');
  const git = await createGit(directory);

  try {
    await git.checkoutBranch(branchName, options.startPoint || 'HEAD');
    return { success: true, branch: branchName };
  } catch (error) {
    console.error('Failed to create branch:', error);
    throw error;
  }
}

async function checkoutBranchUnlocked(directory, branchName) {
  assertGitValue(branchName, 'Branch');
  const git = await createGit(directory);

  try {
    await withIndexLockRetry(() => git.raw(['checkout', branchName, '--']));
    return { success: true, branch: branchName };
  } catch (error) {
    console.error('Failed to checkout branch:', error);
    throw error;
  }
}

export async function getWorktrees(directory, { strict = false } = {}) {
  const directoryPath = normalizeDirectoryPath(directory);
  if (!directoryPath || !fs.existsSync(directoryPath) || !fs.existsSync(path.join(directoryPath, '.git'))) {
    return [];
  }
  try {
    return (await listWorktreeEntries(directoryPath))
      .filter((entry) => !entry.prunable && entry.worktree && fs.existsSync(entry.worktree))
      .map((entry) => ({
        head: entry.head || '',
        name: path.basename(entry.worktree || ''),
        branch: entry.branch || '',
        path: entry.worktree,
      }));
  } catch (error) {
    if (strict) throw error;
    console.warn('Failed to list worktrees, returning empty list:', error?.message || error);
    return [];
  }
}

/** Linked worktrees this app created (under OpenCode's worktree root); the
 * native runtime admits these as locations of their registered project. */
export async function listManagedWorktrees(directory) {
  const root = path.join(getOpenCodeDataPath(), 'worktree') + path.sep;
  return (await getWorktrees(directory)).map((entry) => entry.path).filter((worktree) => worktree.startsWith(root));
}

export async function getPrimaryWorktreeRoot(directory) {
  return (await resolveWorktreeRoots(directory)).primaryWorktree;
}

const assertWorktreeInput = (input) => {
  for (const name of ['branchName', 'startRef', 'existingBranch', 'ensureRemoteName', 'ensureRemoteUrl', 'upstreamRemote', 'upstreamBranch']) {
    assertGitValue(String(input?.[name] || ''), name);
  }
};

export async function validateWorktreeCreate(directory, input = {}) {
  const mode = input?.mode === 'existing' ? 'existing' : 'new';
  const errors = [];

  try {
    assertWorktreeInput(input);
    const context = await resolveWorktreeProjectContext(directory);
    const preferredBranchName = cleanBranchName(String(input?.branchName || '').trim());
    const startRef = normalizeStartRef(input?.startRef);
    const ensureRemoteName = String(input?.ensureRemoteName || '').trim();
    const ensureRemoteUrl = String(input?.ensureRemoteUrl || '').trim();
    const requestedRef = await resolveRemoteBranchRef(
      context.primaryWorktree,
      mode === 'existing' ? input?.existingBranch : startRef,
    );
    if (usesProjectRemoteOnly()) assertProjectRemote(requestedRef?.remote, input?.setUpstream && input?.upstreamRemote);
    const { target: remoteTarget } = await checkWorktreeRequestRemote(directory, context.primaryWorktree, input);

    let localBranch = '';
    let inferredUpstream = null;

    if (mode === 'existing') {
      try {
        const requestedExistingBranch = String(input?.existingBranch || '').trim();
        const parsedExistingRemote = requestedRef;
        if (parsedExistingRemote && ensureRemoteName && ensureRemoteUrl && ensureRemoteName === parsedExistingRemote.remote) {
          const lsRemote = await runGitCommand(
            context.primaryWorktree,
            ['ls-remote', '--heads', remoteTarget, `refs/heads/${parsedExistingRemote.branch}`],
            { includeCredentials: true, remote: remoteTarget, read: true },
          );
          if (!lsRemote.success) {
            throw new Error(`Unable to query remote ${ensureRemoteName}`);
          }
          if (!String(lsRemote.stdout || '').trim()) {
            throw new Error(`Remote branch not found: ${parsedExistingRemote.remoteRef}`);
          }
          localBranch = cleanBranchName(preferredBranchName || parsedExistingRemote.branch);
          inferredUpstream = {
            remote: parsedExistingRemote.remote,
            branch: parsedExistingRemote.branch,
          };
        } else {
          const resolved = await resolveBranchForExistingMode(context.primaryWorktree, requestedExistingBranch, preferredBranchName);
          localBranch = resolved.localBranch || '';
          if (resolved.remoteRef) {
            inferredUpstream = {
              remote: resolved.remoteRef.remote,
              branch: resolved.remoteRef.branch,
            };
          }
        }
      } catch (error) {
        errors.push({
          code: 'branch_not_found',
          message: error instanceof Error ? error.message : 'Existing branch not found',
        });
      }
    } else {
      if (preferredBranchName) {
        const exists = await runGitCommand(context.primaryWorktree, ['show-ref', '--verify', '--quiet', `refs/heads/${preferredBranchName}`], { read: true });
        if (exists.success) {
          errors.push({
            code: 'branch_exists',
            message: `Branch already exists: ${preferredBranchName}`,
          });
        }
        localBranch = preferredBranchName;
      }

      const parsedRemoteRef = requestedRef;
      if (startRef && startRef !== 'HEAD') {
        if (parsedRemoteRef && ensureRemoteName && ensureRemoteUrl && ensureRemoteName === parsedRemoteRef.remote) {
          const remoteCheck = await checkRemoteBranchExists(
            context.primaryWorktree,
            parsedRemoteRef.remote,
            parsedRemoteRef.branch,
            remoteTarget
          );
          if (!remoteCheck.success) {
            errors.push({
              code: 'remote_unreachable',
              message: `Unable to query remote ${ensureRemoteName}`,
            });
          } else if (!remoteCheck.found) {
            errors.push({
              code: 'start_ref_not_found',
              message: `Remote branch not found: ${parsedRemoteRef.remoteRef}`,
            });
          }
        } else if (parsedRemoteRef) {
          const remoteCheck = await checkRemoteBranchExists(
            context.primaryWorktree,
            parsedRemoteRef.remote,
            parsedRemoteRef.branch
          );
          if (!remoteCheck.success) {
            errors.push({
              code: 'remote_unreachable',
              message: `Unable to query remote ${parsedRemoteRef.remote}`,
            });
          } else if (!remoteCheck.found) {
            errors.push({
              code: 'start_ref_not_found',
              message: `Remote branch not found: ${parsedRemoteRef.remoteRef}`,
            });
          }
        } else {
          const startRefExists = await runGitCommand(context.primaryWorktree, ['rev-parse', '--verify', '--quiet', startRef], { read: true });
          if (!startRefExists.success) {
            errors.push({
              code: 'start_ref_not_found',
              message: `Start ref not found: ${startRef}`,
            });
          }
        }
      }

      if (parsedRemoteRef) {
        inferredUpstream = {
          remote: parsedRemoteRef.remote,
          branch: parsedRemoteRef.branch,
        };
      }
    }

    if (localBranch) {
      assertGitValue(localBranch, 'Branch');
      const inUse = await findBranchInUse(context.primaryWorktree, localBranch);
      if (inUse) {
        errors.push({
          code: 'branch_in_use',
          message: `Branch is already checked out in ${inUse.worktree}`,
        });
      }
    }

    if ((ensureRemoteName && !ensureRemoteUrl) || (!ensureRemoteName && ensureRemoteUrl)) {
      errors.push({
        code: 'invalid_remote_config',
        message: 'Both ensureRemoteName and ensureRemoteUrl are required together',
      });
    }

    const shouldSetUpstream = Boolean(input?.setUpstream);
    if (shouldSetUpstream) {
      const upstreamRemote = String(input?.upstreamRemote || inferredUpstream?.remote || '').trim();
      const upstreamBranch = String(input?.upstreamBranch || inferredUpstream?.branch || '').trim();

      if (!upstreamRemote || !upstreamBranch) {
        errors.push({
          code: 'upstream_incomplete',
          message: 'upstreamRemote and upstreamBranch are required when setUpstream is true',
        });
      } else {
        const remoteExists = await runGitCommand(context.primaryWorktree, ['remote', 'get-url', upstreamRemote], { read: true });
        if (!remoteExists.success && (!ensureRemoteName || ensureRemoteName !== upstreamRemote)) {
          errors.push({
            code: 'remote_not_found',
            message: `Remote not found: ${upstreamRemote}`,
          });
        }
      }
    }

    return {
      ok: errors.length === 0,
      errors,
      resolved: {
        mode,
        localBranch: localBranch || null,
      },
    };
  } catch (error) {
    return {
      ok: false,
      errors: [{
        code: 'validation_failed',
        message: error instanceof Error ? error.message : 'Failed to validate worktree creation',
      }],
    };
  }
}

export async function previewWorktreeCreate(directory, input = {}) {
  const mode = input?.mode === 'existing' ? 'existing' : 'new';
  assertWorktreeInput(input);
  const context = await resolveWorktreeProjectContext(directory);

  const preferredName = String(input?.worktreeName || input?.name || '').trim();
  const preferredBranchName = cleanBranchName(String(input?.branchName || '').trim());
  const candidate = await resolveCandidateDirectory(
    context.worktreeRoot,
    preferredName,
    mode === 'new' && preferredBranchName ? preferredBranchName : '',
    context.primaryWorktree
  );

  return {
    name: candidate.name,
    branch: mode === 'new' ? candidate.branch : preferredBranchName,
    path: candidate.directory,
  };
}

const buildWorktreeCreationMetadata = async ({
  directory,
  mode,
  context,
  candidate,
  input,
  preferredBranchName,
  startRef,
  ensureRemoteName,
  ensureRemoteUrl,
}) => {
  const worktreeAddArgs = ['worktree', 'add', '--no-checkout'];
  let localBranch = '';
  let inferredUpstream = null;
  let fetchRemote = '';
  let fetchBranch = '';

  if (mode === 'existing') {
    const requestedExistingBranch = String(input?.existingBranch || '').trim();
    if (!requestedExistingBranch) {
      throw new Error('existingBranch is required in existing mode');
    }
    const normalizedLocal = cleanBranchName(requestedExistingBranch);
    const localExists = await runGitCommand(
      context.primaryWorktree,
      ['show-ref', '--verify', '--quiet', `refs/heads/${normalizedLocal}`],
    );
    if (localExists.success) {
      localBranch = normalizedLocal;
      worktreeAddArgs.push(candidate.directory, normalizedLocal);
    } else {
      const remoteRef = await resolveRemoteBranchRef(
        context.primaryWorktree,
        requestedExistingBranch,
      );
      if (!remoteRef) {
        throw new Error(`Branch not found: ${requestedExistingBranch}`);
      }
      localBranch = cleanBranchName(
        preferredBranchName || remoteRef.branch || requestedExistingBranch,
      );
      if (!localBranch) {
        throw new Error('Failed to resolve local branch name for existing branch worktree');
      }
      const remoteExists = await runGitCommand(
        context.primaryWorktree,
        ['show-ref', '--verify', '--quiet', remoteRef.fullRef],
      );
      if (
        !remoteExists.success
        || (
          ensureRemoteName
          && ensureRemoteUrl
          && remoteRef.remote === ensureRemoteName
        )
      ) {
        fetchRemote = remoteRef.remote;
        fetchBranch = remoteRef.branch;
      }
      worktreeAddArgs.push('-b', localBranch, candidate.directory, remoteRef.remoteRef);
      inferredUpstream = {
        remote: remoteRef.remote,
        branch: remoteRef.branch,
      };
    }
  } else {
    localBranch = candidate.branch;
    if (!localBranch) {
      throw new Error('Failed to resolve branch name for new worktree');
    }
    const branchExists = await runGitCommand(
      context.primaryWorktree,
      ['show-ref', '--verify', '--quiet', `refs/heads/${localBranch}`],
    );
    if (branchExists.success) {
      throw new Error(`Branch already exists: ${localBranch}`);
    }
    worktreeAddArgs.push('-b', localBranch, candidate.directory);
    if (startRef && startRef !== 'HEAD') worktreeAddArgs.push(startRef);
    const parsedRemoteStartRef = await resolveRemoteBranchRef(context.primaryWorktree, startRef);
    if (parsedRemoteStartRef) {
      fetchRemote = parsedRemoteStartRef.remote;
      fetchBranch = parsedRemoteStartRef.branch;
      inferredUpstream = {
        remote: parsedRemoteStartRef.remote,
        branch: parsedRemoteStartRef.branch,
      };
    }
  }

  assertGitValue(localBranch, 'Branch');
  const projectRemoteOnly = usesProjectRemoteOnly();
  if (projectRemoteOnly) assertProjectRemote(fetchRemote, inferredUpstream?.remote, input?.setUpstream && input?.upstreamRemote);
  const { adds: addsRemote } = await checkWorktreeRequestRemote(directory, context.primaryWorktree, input);

  const inUse = await findBranchInUse(context.primaryWorktree, localBranch);
  if (inUse) {
    throw new Error(`Branch is already checked out in ${inUse.worktree}`);
  }
  const setUpstream = Boolean(input?.setUpstream);
  return {
    mode,
    projectID: context.projectID,
    primaryWorktree: context.primaryWorktree,
    candidateName: candidate.name,
    worktreeAddArgs,
    localBranch,
    fetchRemote,
    fetchBranch,
    setUpstream,
    upstreamRemote: String(input?.upstreamRemote || inferredUpstream?.remote || '').trim(),
    upstreamBranch: String(input?.upstreamBranch || inferredUpstream?.branch || '').trim(),
    ensureRemoteName: addsRemote ? ensureRemoteName : '',
    ensureRemoteUrl: addsRemote ? ensureRemoteUrl : '',
    startCommand: String(input?.startCommand || '').trim(),
    inferredUpstream,
    managedOwner: getRequestPrincipal()?.scope === 'managed',
    projectRemoteOnly,
  };
};

export async function createWorktree(directory, input = {}) {
  const mode = input?.mode === 'existing' ? 'existing' : 'new';
  if (mode === 'new') assertBranchCreationAllowed();
  assertWorktreeInput(input);
  const context = await resolveWorktreeProjectContext(directory);
  const bootstrapRuntime = await requireWorktreeBootstrapRuntime();

  const preferredName = String(input?.worktreeName || input?.name || '').trim();
  const preferredBranchName = cleanBranchName(String(input?.branchName || '').trim());
  const startRef = normalizeStartRef(input?.startRef);
  const ensureRemoteName = String(input?.ensureRemoteName || '').trim();
  const ensureRemoteUrl = String(input?.ensureRemoteUrl || '').trim();
  const idempotencyKey = String(input?.idempotencyKey || '').trim()
    || `worktree_${crypto.randomUUID().replaceAll('-', '')}`;
  const fingerprint = bootstrapRuntime.fingerprint({
    ...input,
    idempotencyKey: undefined,
    primaryWorktree: context.primaryWorktree,
  });
  let existingReceipt = await bootstrapRuntime.getByIdempotency(idempotencyKey);
  let candidate = null;
  let metadata = null;
  if (!existingReceipt) {
    try {
      candidate = await resolveCandidateDirectory(
        context.worktreeRoot,
        preferredName,
        mode === 'new' && preferredBranchName ? preferredBranchName : '',
        context.primaryWorktree,
      );
      metadata = await buildWorktreeCreationMetadata({
        directory,
        mode,
        context,
        candidate,
        input,
        preferredBranchName,
        startRef,
        ensureRemoteName,
        ensureRemoteUrl,
      });
    } catch (error) {
      existingReceipt = await bootstrapRuntime.getByIdempotency(idempotencyKey);
      if (!existingReceipt) throw error;
    }
  }
  const begun = await bootstrapRuntime.beginOperation({
    idempotencyKey,
    fingerprint,
    ownerId: String((!hasLimitedAccess() && input?.ownerId) || getRequestPrincipal()?.id || 'local-admin'),
    directory: existingReceipt?.directory ?? candidate?.directory,
    ...(metadata ? { metadata } : {}),
  });
  const operationId = begun.receipt.operationId;
  if (begun.replay && begun.receipt.result) {
    return {
      ...begun.receipt.result,
      name: String(
        begun.receipt.result.name
        || begun.receipt.metadata?.candidateName
        || path.basename(begun.receipt.directory),
      ),
      operationId,
      bootstrap: begun.receipt,
    };
  }
  if (
    begun.replay
    && ['failed', 'needs_attention', 'removed'].includes(begun.receipt.status)
  ) {
    const error = new Error(
      begun.receipt.error || `Worktree operation is ${begun.receipt.status}`,
    );
    error.operationId = operationId;
    error.bootstrap = begun.receipt;
    throw error;
  }
  const worktreeDirectory = begun.receipt.directory;

  try {
    await bootstrapRuntime.executeStage(operationId, 'prepare_remote');
    await bootstrapRuntime.executeStage(operationId, 'create_worktree');
    await bootstrapRuntime.executeStage(operationId, 'sync_project_metadata');

  const headResult = await runGitCommand(worktreeDirectory, ['rev-parse', 'HEAD']);
  const head = String(headResult.stdout || '').trim();
  const result = {
    head,
    name: String(begun.receipt.metadata?.candidateName || path.basename(worktreeDirectory)),
    branch: String(begun.receipt.metadata?.localBranch || ''),
    path: worktreeDirectory,
  };
  await bootstrapRuntime.setResult(operationId, result);
  void bootstrapRuntime.queue(operationId);
  return {
    ...result,
    operationId,
    bootstrap: await bootstrapRuntime.getReceipt(operationId),
  };
  } catch (cause) {
    const current = await bootstrapRuntime.getReceipt(operationId).catch(() => null);
    const bootstrap = current && ['failed', 'needs_attention', 'removed'].includes(current.status)
      ? current
      : await bootstrapRuntime.fail(operationId, cause);
    const error = cause instanceof Error ? cause : new Error(String(cause));
    error.operationId = operationId;
    error.bootstrap = bootstrap;
    throw error;
  }
}

export async function getWorktreeBootstrapStatus(directory) {
  const runtime = await requireWorktreeBootstrapRuntime();
  return withoutAddressUsers(await runtime.getByDirectory(directory));
}

// Somebody with limited access knows the operations of assigned projects only,
// and their own in a project that is a folder of a larger repository.
const canReachOperation = async ({ directory, ownerId, metadata }) => {
  if (!hasLimitedAccess()) return true;
  if (resolveManagedGitAssignment(directory).assignment) return true;
  const { id, assignments = [] } = getRequestPrincipal();
  if (!id || ownerId !== id || !metadata?.primaryWorktree) return false;
  const primary = await canonicalPath(metadata.primaryWorktree);
  const projects = await Promise.all(assignments.map((entry) => canonicalPath(entry.repositoryPath)));
  return projects.some((project) => isInsideOrSameDirectory(primary, project));
};

const readOperation = async (runtime, operationId) => {
  const receipt = await runtime.getReceipt(operationId);
  if (await canReachOperation(receipt)) return receipt;
  // The same answer as for an operation that does not exist.
  throw Object.assign(new Error('Worktree bootstrap operation not found'), {
    code: 'WORKTREE_OPERATION_NOT_FOUND', statusCode: 404,
  });
};

// Trying again is starting it: the same branch, remotes and commands have to be
// open to whoever asks now, not only to whoever asked first.
const assertOperationAllowed = async (receipt) => {
  if (receipt.metadata?.mode === 'new') assertBranchCreationAllowed();
  if (!hasLimitedAccess()) return;
  const metadata = receipt.metadata ?? {};
  const [first, second, , start] = (metadata.worktreeAddArgs ?? []).slice(3);
  const base = normalizeLogicalBranchName(metadata.inferredUpstream?.branch || (first === '-b' ? start : second));
  const branches = (getRequestPrincipal().assignments ?? []).map((entry) => normalizeLogicalBranchName(entry.branchName));
  if (base && base !== 'HEAD' && !branches.includes(base)) {
    throw Object.assign(new Error('Worktrees can only be created from an assigned branch'), { statusCode: 403 });
  }
  if (recordedRemoteRule(receipt).projectRemoteOnly) return;
  if (metadata.startCommand || metadata.ensureRemoteUrl) {
    throw Object.assign(new Error('An administrator started this operation. Ask them to try it again.'), { statusCode: 403 });
  }
  assertProjectRemote(metadata.fetchRemote, metadata.setUpstream && metadata.upstreamRemote);
};

export async function getWorktreeBootstrapOperation(operationId) {
  const runtime = await requireWorktreeBootstrapRuntime();
  return withoutAddressUsers(await readOperation(runtime, operationId));
}

export async function listActiveWorktreeBootstrapOperations() {
  const runtime = await requireWorktreeBootstrapRuntime();
  const operations = await runtime.listActive();
  const reachable = await Promise.all(operations.map(canReachOperation));
  return withoutAddressUsers(operations.filter((_, index) => reachable[index]));
}

export async function retryWorktreeBootstrapOperation(operationId) {
  const runtime = await requireWorktreeBootstrapRuntime();
  await assertOperationAllowed(await readOperation(runtime, operationId));
  return withoutAddressUsers(await runtime.retry(operationId));
}

const removeWorktreeNow = async (directory, input, targetDirectory, bootstrapRuntime) => {
  const context = await resolveWorktreeProjectContext(directory);
  const deleteLocalBranch = input?.deleteLocalBranch === true;

  const targetCanonical = await canonicalPath(targetDirectory);
  const primaryCanonical = await canonicalPath(context.primaryWorktree);
  if (targetCanonical === primaryCanonical) {
    throw new Error('Cannot remove the primary workspace');
  }
  const worktreeRootCanonical = await canonicalPath(context.worktreeRoot);

  const entries = await listWorktreeEntries(context.primaryWorktree);
  const matchedEntry = await (async () => {
    for (const entry of entries) {
      if (!entry?.worktree) {
        continue;
      }
      const entryCanonical = await canonicalPath(entry.worktree);
      if (entryCanonical === targetCanonical) {
        return entry;
      }
    }
    return null;
  })();

  if (!matchedEntry?.worktree) {
    // The directory is not a registered git worktree (orphaned metadata). Only
    // delete it from disk when it lives INSIDE the managed worktree root —
    // never the root itself, and never an arbitrary path outside it. Unmanaged
    // orphans are forgotten (metadata cleaned up below) without touching disk.
    const isManagedOrphan = targetCanonical !== worktreeRootCanonical
      && isInsideOrSameDirectory(worktreeRootCanonical, targetCanonical);

    const targetExists = await checkPathExists(targetDirectory);
    if (targetExists && isManagedOrphan) {
      await fsp.rm(targetDirectory, { recursive: true, force: true });
    }

    try {
      await syncProjectSandboxRemove(context.projectID, context.primaryWorktree, targetDirectory);
    } catch (error) {
      console.warn('Failed to sync OpenCode sandbox metadata (remove):', error instanceof Error ? error.message : String(error));
    }

    await bootstrapRuntime.markRemoved(targetDirectory);

    return { removedPath: targetCanonical };
  }

  await runGitCommandOrThrow(
    context.primaryWorktree,
    ['worktree', 'remove', '--force', '--', matchedEntry.worktree],
    'Failed to remove git worktree'
  );

  if (deleteLocalBranch) {
    const branchName = cleanBranchName(String(matchedEntry.branchRef || matchedEntry.branch || '').trim());
    if (branchName) {
      await runGitCommandOrThrow(
        context.primaryWorktree,
        ['branch', '-D', '--', branchName],
        `Failed to delete local branch ${branchName}`
      );
    }
  }

  try {
    await syncProjectSandboxRemove(context.projectID, context.primaryWorktree, matchedEntry.worktree);
  } catch (error) {
    console.warn('Failed to sync OpenCode sandbox metadata (remove):', error instanceof Error ? error.message : String(error));
  }

  await bootstrapRuntime.markRemoved(matchedEntry.worktree);

  return { removedPath: await canonicalPath(matchedEntry.worktree) };
};

export async function removeWorktree(directory, input = {}) {
  const targetDirectory = normalizeDirectoryPath(input?.directory);
  if (!targetDirectory) {
    throw new Error('Worktree directory is required');
  }
  const bootstrapRuntime = await requireWorktreeBootstrapRuntime();
  return bootstrapRuntime.runDirectoryMaintenance(
    targetDirectory,
    () => removeWorktreeNow(directory, input, targetDirectory, bootstrapRuntime),
  );
}

export async function deleteBranch(directory, branch, options = {}) {
  const git = await createGit(directory);

  try {
    assertGitValue(branch, 'Branch');
    const branchName = branch.startsWith('refs/heads/')
      ? branch.substring('refs/heads/'.length)
      : branch;
    const args = ['branch', options.force ? '-D' : '-d', '--', branchName];
    await git.raw(args);
    return { success: true };
  } catch (error) {
    console.error('Failed to delete branch:', error);
    throw error;
  }
}

export async function resolveBaseRefForLog(from, checkRef) {
  const baseRef = typeof from === 'string' ? from.trim() : '';
  if (!baseRef) {
    return baseRef;
  }

  if (baseRef.startsWith('origin/') || baseRef.startsWith('refs/remotes/')) {
    return baseRef;
  }

  const baseBranch = baseRef.startsWith('refs/heads/')
    ? baseRef.substring('refs/heads/'.length)
    : baseRef;

  if (await checkRef(`refs/heads/${baseBranch}`)) {
    return baseRef;
  }

  if (await checkRef(`refs/tags/${baseRef}`)) {
    return baseRef;
  }

  const originCandidate = `refs/remotes/origin/${baseBranch}`;
  if (await checkRef(originCandidate)) {
    return `origin/${baseBranch}`;
  }

  if (await checkRef(baseRef)) {
    return baseRef;
  }

  return baseRef;
}

export async function getLog(directory, options = {}) {
  for (const name of ['from', 'to']) assertOptionalCommitName(options[name], name);
  const pathspecs = options.file
    ? [(await resolveProjectPath(normalizeDirectoryPath(directory), options.file)).pathspec]
    : await projectPathspecs(normalizeDirectoryPath(directory));
  const git = await createGit(directory, { read: true });

  try {
    const maxCount = options.maxCount || 50;
    const isDefaultCurrentBranchLog = !options.from && !options.to && !options.file;

    // Per-commit sync status is only meaningful for the default log range
    // (current branch's HEAD vs. its upstream). When a custom range is
    // requested we skip the extra plumbing and leave the fields undefined.
    let hasUpstream = false;
    let headHash = null;
    let upstream = null;
    let upstreamHash = null;
    let mergeBaseHash = null;
    let remoteHashes = null;

    if (isDefaultCurrentBranchLog) {
      try {
        headHash = (await git.raw(['rev-parse', 'HEAD'])).trim() || null;
      } catch {
        headHash = null;
      }

      if (headHash) {
        try {
          upstream = assertOptionalGitValue(
            (await git.raw(['rev-parse', '--abbrev-ref', '@{upstream}'])).trim() || null,
            'Upstream',
          );
        } catch {
          upstream = null;
        }

        if (upstream) {
          try {
            upstreamHash = (await git.raw(['rev-parse', upstream])).trim() || null;
            mergeBaseHash = (await git.raw(['merge-base', 'HEAD', upstream])).trim() || null;
            const revList = await git.raw(['rev-list', `--max-count=${maxCount}`, '--end-of-options', upstream]);
            remoteHashes = new Set(
              revList
                .split('\n')
                .map((line) => line.trim())
                .filter(Boolean)
            );
            hasUpstream = true;
          } catch {
            upstreamHash = null;
            mergeBaseHash = null;
            remoteHashes = null;
            hasUpstream = false;
          }
        }
	      }
	    }

    const checkRef = async (ref) => {
      try {
        await git.raw(['rev-parse', '--verify', ref]);
        return true;
      } catch {
        return false;
      }
    };
    const resolvedFrom = options.from
      ? await resolveBaseRefForLog(options.from, checkRef)
      : '';

    const revisionArgs = [];
    if (options.from && options.to) {
      revisionArgs.push(`${resolvedFrom}..${options.to}`);
    } else if (options.from) {
      revisionArgs.push(`${resolvedFrom}..HEAD`);
    } else if (options.to) {
      revisionArgs.push(options.to);
    } else if (hasUpstream && upstream) {
      // Include both tips so remote-only commits remain visible when local is
      // behind. Plain `HEAD` would hide the current `origin/main` position.
      revisionArgs.push('HEAD', upstream);
    }

    const logArgs = [
      'log',
      `--max-count=${maxCount}`,
      '--date=iso',
      '--pretty=format:%x1e%H%x1f%an%x1f%ae%x1f%ad%x1f%s',
      '--shortstat',
      ...GIT_READ_DIFF_FLAGS,
      '--end-of-options',
      ...revisionArgs
    ];

    if (pathspecs.length) {
      logArgs.push('--', ...pathspecs);
    }

    const rawLog = await git.raw(logArgs);
    const records = rawLog
      .split('\x1e')
      .map((entry) => entry.trim())
      .filter(Boolean);

    const entries = records.map((record) => {
      const lines = record.split('\n').filter((line) => line.trim().length > 0);
      const header = lines.shift() || '';
      const [hash, authorName, authorEmail, date, message] = header.split('\x1f');

      let filesChanged = 0;
      let insertions = 0;
      let deletions = 0;

      lines.forEach((line) => {
        const filesMatch = line.match(/(\d+)\s+files?\s+changed/);
        const insertMatch = line.match(/(\d+)\s+insertions?\(\+\)/);
        const deleteMatch = line.match(/(\d+)\s+deletions?\(-\)/);

        if (filesMatch) {
          filesChanged = parseInt(filesMatch[1], 10);
        }
        if (insertMatch) {
          insertions = parseInt(insertMatch[1], 10);
        }
        if (deleteMatch) {
          deletions = parseInt(deleteMatch[1], 10);
        }
      });

      return {
        hash,
        date: date || '',
        message: message || '',
        refs: '',
        body: '',
        author_name: authorName || '',
        author_email: authorEmail || '',
        filesChanged,
        insertions,
        deletions
      };
    }).filter((entry) => entry.hash);

    const resolveTotal = async () => {
      if (options.file) {
	        const baseLog = await git.log({
	          maxCount,
	          from: resolvedFrom || options.from,
	          to: options.to,
	          file: pathspecs[0]
	        });
        return baseLog.total;
      }

      const countArgs = ['rev-list', '--count', '--end-of-options', ...(revisionArgs.length ? revisionArgs : ['HEAD']), '--', ...pathspecs];

      const rawCount = await git.raw(countArgs);
      const parsedCount = parseInt(rawCount.trim(), 10);
      return Number.isFinite(parsedCount) ? parsedCount : entries.length;
    };

    const merged = entries.map((entry) => {
      const base = {
        hash: entry.hash,
        date: entry.date,
        message: entry.message,
        refs: entry.refs || '',
        body: entry.body || '',
        author_name: entry.author_name,
        author_email: entry.author_email,
        filesChanged: entry.filesChanged,
        insertions: entry.insertions,
        deletions: entry.deletions
      };

      if (!hasUpstream) {
        return {
          ...base,
          isHead: headHash ? entry.hash === headHash : false,
          isRemoteHead: false
        };
      }

      return {
        ...base,
        syncStatus: remoteHashes && remoteHashes.has(entry.hash) ? 'remote' : 'local',
        isHead: headHash ? entry.hash === headHash : false,
        isRemoteHead: upstreamHash ? entry.hash === upstreamHash : false,
        isSyncPoint: mergeBaseHash ? entry.hash === mergeBaseHash : false
      };
    });

    return {
      all: merged,
      latest: merged[0] || null,
      total: await resolveTotal(),
      hasUpstream
    };
  } catch (error) {
    console.error('Failed to get log:', error);
    throw error;
  }
}

export async function isLinkedWorktree(directory) {
  const git = await createGit(directory, { read: true });
  try {
    const [gitDir, gitCommonDir] = await Promise.all([
      git.raw(['rev-parse', '--git-dir']).then((output) => output.trim()),
      git.raw(['rev-parse', '--git-common-dir']).then((output) => output.trim())
    ]);
    return gitDir !== gitCommonDir;
  } catch (error) {
    console.error('Failed to determine worktree type:', error);
    return false;
  }
}

export async function validateWorktreeDirectory(directory, worktreeRoot) {
  const directoryPath = normalizeDirectoryPath(directory);
  const rootPath = normalizeDirectoryPath(worktreeRoot);

  if (!directoryPath || !rootPath) {
    return {
      valid: false,
      insideWorktreeRoot: false,
      resolvedWorktreeRoot: null,
      resolvedCwd: null,
    };
  }

  const isRepo = await isInsideGitWorktree(directoryPath);
  if (!isRepo) {
    return {
      valid: false,
      insideWorktreeRoot: false,
      resolvedWorktreeRoot: null,
      resolvedCwd: null,
    };
  }

  const resolvedCwd = await canonicalPath(directoryPath);
  const resolvedRoot = await canonicalPath(rootPath);

  const inside = resolvedCwd.startsWith(resolvedRoot + path.sep) || resolvedCwd === resolvedRoot;

  return {
    valid: true,
    insideWorktreeRoot: inside,
    resolvedWorktreeRoot: resolvedRoot,
    resolvedCwd,
  };
}

export async function canonicalizeWorktreeState(directory) {
  const directoryPath = normalizeDirectoryPath(directory);

  if (!directoryPath) {
    return {
      worktreeRoot: null,
      cwd: null,
      branch: null,
      headState: 'detached',
      worktreeStatus: 'not-a-repo',
      legacy: false,
      degraded: false,
      attentionReason: null,
    };
  }

  const isRepo = await isInsideGitWorktree(directoryPath);
  if (!isRepo) {
    return {
      worktreeRoot: null,
      cwd: null,
      branch: null,
      headState: 'detached',
      worktreeStatus: 'not-a-repo',
      legacy: false,
      degraded: false,
      attentionReason: null,
    };
  }

  let cwd = await canonicalPath(directoryPath);
  const git = await createGit(directoryPath, { read: true });

  let worktreeRoot = null;
  let worktreeStatus = 'ready';

  try {
    const context = await resolveWorktreeProjectContext(directoryPath);
    const topLevel = await canonicalPath(context.sandbox);
    worktreeRoot = topLevel;
    cwd = topLevel;
  } catch {
    worktreeStatus = 'invalid';
    const topLevel = await git.raw(['rev-parse', '--show-toplevel']).then((value) => String(value || '').trim()).catch(() => '');
    if (topLevel) {
      const canonicalTopLevel = await canonicalPath(path.resolve(directoryPath, topLevel));
      worktreeRoot = canonicalTopLevel;
      cwd = canonicalTopLevel;
    }
  }

  const operationState = await readGitOperationState(git);
  const { headState, attentionReason } = operationState;
  const branch = headState === 'detached'
    ? operationState.head?.slice(0, 7) ?? null
    : operationState.branch;

  return {
    worktreeRoot,
    cwd,
    branch,
    headState,
    worktreeStatus,
    legacy: false,
    degraded: false,
    attentionReason,
  };
}

export async function getCommitFiles(directory, commitHash) {
  assertCommitName(commitHash, 'Commit');
  const git = await createGit(directory, { read: true });

  try {
    const commit = (await git.raw(['rev-parse', '--verify', `${commitHash}^{commit}`])).trim();
    const pathspecs = await projectPathspecs(normalizeDirectoryPath(directory));

    const numstatRaw = await git.raw([
      'show',
      '--numstat',
      ...GIT_READ_DIFF_FLAGS,
      '--format=',
      '--end-of-options',
      commit,
      '--',
      ...pathspecs,
    ]);

    const files = [];
    const lines = numstatRaw.trim().split('\n').filter(Boolean);

    for (const line of lines) {
      const parts = line.split('\t');
      if (parts.length < 3) continue;

      const [insertionsRaw, deletionsRaw, ...pathParts] = parts;
      const filePath = pathParts.join('\t');
      if (!filePath) continue;

      const insertions = insertionsRaw === '-' ? 0 : parseInt(insertionsRaw, 10) || 0;
      const deletions = deletionsRaw === '-' ? 0 : parseInt(deletionsRaw, 10) || 0;
      const isBinary = insertionsRaw === '-' && deletionsRaw === '-';

      let changeType = 'M';
      let displayPath = filePath;

      if (filePath.includes(' => ')) {
        changeType = 'R';

        const match = filePath.match(/(?:\{[^}]*\s=>\s[^}]*\}|.*\s=>\s.*)/);
        if (match) {
          displayPath = filePath;
        }
      }

      files.push({
        path: displayPath,
        insertions,
        deletions,
        isBinary,
        changeType
      });
    }

    const nameStatusRaw = await git.raw([
      'show',
      '--name-status',
      ...GIT_READ_DIFF_FLAGS,
      '--format=',
      '--end-of-options',
      commit,
      '--',
      ...pathspecs,
    ]).catch(() => '');

    const statusMap = new Map();
    const statusLines = nameStatusRaw.trim().split('\n').filter(Boolean);
    for (const line of statusLines) {
      const match = line.match(/^([AMDRC])\d*\t(.+)$/);
      if (match) {
        const [, status, path] = match;
        statusMap.set(path, status);
      }
    }

    for (const file of files) {
      const basePath = file.path.includes(' => ')
        ? file.path.split(' => ').pop()?.replace(/[{}]/g, '') || file.path
        : file.path;

      const status = statusMap.get(basePath) || statusMap.get(file.path);
      if (status) {
        file.changeType = status;
      }
    }

    return { files };
  } catch (error) {
    console.error('Failed to get commit files:', error);
    throw error;
  }
}

export async function renameBranch(directory, oldName, newName) {
  for (const name of [oldName, newName]) {
    assertGitValue(name, 'Branch');
  }
  const git = await createGit(directory);

  try {
    const normalizedOldName = cleanBranchName(String(oldName || '').trim());
    const normalizedNewName = cleanBranchName(String(newName || '').trim());

    const previousRemote = await git
      .raw(['config', '--get', `branch.${normalizedOldName}.remote`])
      .then((value) => String(value || '').trim())
      .catch(() => '');
    const previousMerge = await git
      .raw(['config', '--get', `branch.${normalizedOldName}.merge`])
      .then((value) => String(value || '').trim())
      .catch(() => '');

    assertOptionalGitValue(previousRemote, 'Upstream remote');
    // Use git branch -m command to rename the branch
    await git.raw(['branch', '-m', '--', oldName, newName]);

    if (previousRemote && previousMerge && normalizedNewName) {
      const previousMergeBranch = cleanBranchName(previousMerge);
      const nextMergeBranch =
        previousMergeBranch === normalizedOldName
          ? normalizedNewName
          : previousMergeBranch;
      const upstream = normalizeUpstreamTarget(previousRemote, nextMergeBranch);

      if (upstream) {
        try {
          await runGitCommandOrThrow(
            directory,
            ['branch', `--set-upstream-to=${upstream.full}`, normalizedNewName],
            `Failed to set upstream to ${upstream.full}`
          );
        } catch {
          await setBranchTrackingFallback(directory, normalizedNewName, upstream);
        }
      }
    }

    return { success: true, branch: newName };
  } catch (error) {
    console.error('Failed to rename branch:', error);
    throw error;
  }
}

export async function getRemotes(directory) {
  const git = await createGit(directory, { read: true });

  try {
    const remotes = await git.getRemotes(true);
    
    const { principal } = resolveManagedGitAssignment(directory);
    return remotes
      .filter((remote) => !principal || principal.role === 'admin' || remote.name === 'origin')
      .map((remote) => ({
      name: remote.name,
      fetchUrl: withoutAddressUser(remote.refs.fetch),
      pushUrl: withoutAddressUser(remote.refs.push)
    }));
  } catch (error) {
    if (isNotGitRepositoryError(error)) {
      return [];
    }
    console.error('Failed to get remotes:', error);
    throw error;
  }
}

export async function removeRemote(directory, options = {}) {
  const remoteName = String(options.remote || '').trim();
  if (!remoteName) {
    throw new Error('remote is required to remove a remote');
  }
  if (remoteName === 'origin') {
    throw new Error('Cannot remove origin remote');
  }
  assertGitValue(remoteName, 'Remote');

  const git = await createGit(directory);

  try {
    await git.removeRemote(remoteName);
    return { success: true };
  } catch (error) {
    console.error('Failed to remove remote:', error);
    throw error;
  }
}

async function rebaseUnlocked(directory, options = {}) {
  const git = await createGit(directory);

  try {
    let { onto } = options;
    if (!onto) {
      throw new Error('onto parameter is required for rebase');
    }
    assertGitValue(onto, 'Rebase target');
    const assignment = await assertManagedMutationBranch(directory, git);
    if (assignment) onto = await validateManagedSourceRef(directory, onto);

    await assertGitRemoteReady(git);
    await git.rebase([onto]);
    if ((await readGitOperationState(git)).rebaseInProgress) {
      throw gitStateError('GIT_REBASE_IN_PROGRESS', 'The rebase is still in progress. Review its current step before continuing.');
    }

    return {
      success: true,
      conflict: false
    };
  } catch (error) {
    if (isGitConflictError(error)) return readConflictResult(git);

    console.error('Failed to rebase:', error);
    throw error;
  }
}

async function abortRebaseUnlocked(directory) {
  const git = await createGit(directory);

  try {
    await assertManagedMutationBranch(directory, git);
    await git.rebase(['--abort']);
    return { success: true };
  } catch (error) {
    console.error('Failed to abort rebase:', error);
    throw error;
  }
}

async function mergeUnlocked(directory, options = {}) {
  const git = await createGit(directory);

  try {
    let { branch } = options;
    if (!branch) {
      throw new Error('branch parameter is required for merge');
    }
    assertGitValue(branch, 'Merge source');
    const assignment = await assertManagedMutationBranch(directory, git);
    if (assignment) branch = await validateManagedSourceRef(directory, branch);

    await git.merge([branch]);

    return {
      success: true,
      conflict: false
    };
  } catch (error) {
    if (isGitConflictError(error)) return readConflictResult(git);

    console.error('Failed to merge:', error);
    throw error;
  }
}

async function abortMergeUnlocked(directory) {
  const git = await createGit(directory);

  try {
    await assertManagedMutationBranch(directory, git);
    await git.merge(['--abort']);
    return { success: true };
  } catch (error) {
    console.error('Failed to abort merge:', error);
    throw error;
  }
}

async function continueRebaseUnlocked(directory) {
  const git = await createGit(normalizeDirectoryPath(directory), { nonInteractiveEditor: true });
  await assertManagedMutationBranch(directory, git);
  try {
    await git.env('GIT_EDITOR', 'true').rebase(['--continue']);
  } catch (error) {
    if (isGitConflictError(error)) return readConflictResult(git);
    // Empty commits require an explicit user decision; never silently skip a
    // patch or reinterpret a failed Git command as successful completion.
    throw error;
  }
  const state = await readGitOperationState(git);
  if (state.rebaseInProgress) {
    const status = await git.status();
    if (status.conflicted.length > 0) return readConflictResult(git);
    throw gitStateError('GIT_REBASE_IN_PROGRESS', 'The rebase is still in progress. Review its current step before continuing.');
  }
  return { success: true, conflict: false };
}

async function continueMergeUnlocked(directory) {
  const directoryPath = normalizeDirectoryPath(directory);
  const git = await createGit(directoryPath, { nonInteractiveEditor: true });

  try {
    await assertManagedMutationBranch(directoryPath, git);
    // Check if there are still unmerged files
    const status = await git.status();
    if (status.conflicted && status.conflicted.length > 0) {
      return {
        success: false,
        conflict: true,
        conflictFiles: status.conflicted
      };
    }

    // For merge, we commit after resolving conflicts
    // Use --no-edit to use the default merge commit message
    await git.env('GIT_EDITOR', 'true').commit([], { '--no-edit': null });
    return { success: true, conflict: false };
  } catch (error) {
    const errorMessage = String(error?.message || error || '').toLowerCase();
    const isConflict = isGitConflictError(error);

    if (isConflict) {
      const status = await git.status().catch(() => ({ conflicted: [] }));
      return {
        success: false,
        conflict: true,
        conflictFiles: status.conflicted || []
      };
    }

    // "nothing to commit" can happen if all conflicts resolved to one side
    if (errorMessage.includes('nothing to commit') || errorMessage.includes('no changes added')) {
      // The merge is effectively complete (all changes already committed or no changes needed)
      return { success: true, conflict: false };
    }

    console.error('Failed to continue merge:', error);
    throw error;
  }
}

export async function getConflictDetails(directory) {
  const directoryPath = normalizeDirectoryPath(directory);
  const git = await createGit(directoryPath, { read: true });

  try {
    // Get git status --porcelain
    const scope = ['--', ...await diffPathspecs(directoryPath)];
    // An empty answer would read as "nothing to resolve".
    const orEmpty = (error) => { if (isPartialCloneError(error)) throw error; return ''; };
    const statusPorcelain = await git.raw(['status', '--porcelain', ...scope]).catch(orEmpty);

    // Get unmerged files
    const unmergedFilesRaw = await git.raw(['diff', ...GIT_READ_DIFF_FLAGS, '--name-only', '--diff-filter=U', ...scope]).catch(orEmpty);
    const unmergedFiles = unmergedFilesRaw
      .split('\n')
      .map((line) => line.trim())
      .filter(Boolean);

    // Get current diff
    const diff = await git.raw(['diff', ...GIT_READ_DIFF_FLAGS, ...scope]).catch(orEmpty);

    const state = await readGitOperationState(git);
    const operation = state.rebaseInProgress ? 'rebase' : 'merge';
    let headInfo = '';
    if (state.rebaseInProgress) {
      headInfo = state.rebaseHead
        ? `REBASE_HEAD: ${state.rebaseHead}`
        : `Rebasing ${state.rebaseInProgress.headName} onto ${state.rebaseInProgress.onto}`;
    } else if (state.mergeInProgress) {
      // Git lists every conflict of the repository in the message's comments.
      const message = scope.length > 1
        ? state.mergeMessage.split('\n').filter((line) => !line.startsWith('#')).join('\n')
        : state.mergeMessage;
      headInfo = `MERGE_HEAD: ${state.mergeHead}\n${message}`;
    }

    return {
      statusPorcelain: statusPorcelain.trim(),
      unmergedFiles,
      diff: diff.trim(),
      headInfo: headInfo.trim(),
      operation,
    };
  } catch (error) {
    console.error('Failed to get conflict details:', error);
    throw error;
  }
}

export const revertFile = (directory, ...args) => withGitIndexQueue(directory, () => revertFileUnlocked(directory, ...args));

export const stageFile = (directory, ...args) => withGitIndexQueue(directory, () => stageFileUnlocked(directory, ...args));

export const unstageFile = (directory, ...args) => withGitIndexQueue(directory, () => unstageFileUnlocked(directory, ...args));

export const applyHunk = (directory, ...args) => withGitIndexQueue(directory, () => applyHunkUnlocked(directory, ...args));

export const pull = (directory, ...args) => withGitIndexQueue(directory, () => pullUnlocked(directory, ...args));

export const stashPush = (directory, ...args) => withGitIndexQueue(directory, () => stashPushUnlocked(directory, ...args));

export const stashApply = (directory, ...args) => withGitIndexQueue(directory, () => stashApplyUnlocked(directory, ...args));

export const stashPop = (directory, ...args) => withGitIndexQueue(directory, () => stashPopUnlocked(directory, ...args));

export const commit = (directory, ...args) => withGitIndexQueue(directory, () => commitUnlocked(directory, ...args));

export const createBranch = (directory, ...args) => withGitIndexQueue(directory, () => createBranchUnlocked(directory, ...args));

export const checkoutBranch = (directory, ...args) => withGitIndexQueue(directory, () => checkoutBranchUnlocked(directory, ...args));

export const rebase = (directory, ...args) => withGitIndexQueue(directory, () => rebaseUnlocked(directory, ...args));

export const abortRebase = (directory, ...args) => withGitIndexQueue(directory, () => abortRebaseUnlocked(directory, ...args));

export const merge = (directory, ...args) => withGitIndexQueue(directory, () => mergeUnlocked(directory, ...args));

export const abortMerge = (directory, ...args) => withGitIndexQueue(directory, () => abortMergeUnlocked(directory, ...args));

export const continueRebase = (directory, ...args) => withGitIndexQueue(directory, () => continueRebaseUnlocked(directory, ...args));

export const continueMerge = (directory, ...args) => withGitIndexQueue(directory, () => continueMergeUnlocked(directory, ...args));
