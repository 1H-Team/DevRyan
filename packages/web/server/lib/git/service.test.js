import { chmod, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { tmpdir } from 'node:os';
import { afterEach, describe, expect, it, vi } from 'vitest';
import simpleGit from 'simple-git';
import { createRecordStore } from '@devryan/harness-runtime';
import { collectCommitMessageContext } from './commit-message-context.js';
import { runWithRequestPrincipal } from '../multi-user/request-context.js';

const testGitHubAccounts = vi.hoisted(() => new Map());

vi.mock('../github/auth.js', async (importOriginal) => {
  const original = await importOriginal();
  return {
    ...original,
    getGitHubAuthById: (accountId) => (
      testGitHubAccounts.has(accountId) ? testGitHubAccounts.get(accountId) : original.getGitHubAuthById(accountId)
    ),
  };
});

import {
  applyHunk,
  buildGitEnv,
  canonicalizeWorktreeState,
  commit,
  configureWorktreeBootstrapRuntime,
  getBranches,
  getDiff,
  getLog,
  getRemotes,
  getRemoteUrl,
  getStatus,
  getWorktrees,
  getWorktreeBootstrapStatus,
  previewWorktreeCreate,
  isInsideOrSameDirectory,
  isGitRepository,
  resolveBaseRefForLog,
  stageFile,
  unstageFile,
} from './service.js';

const tempDirs = [];

afterEach(async () => {
  vi.restoreAllMocks();
  await Promise.all(tempDirs.splice(0).map((directory) => rm(directory, { recursive: true, force: true })));
});

describe('isInsideOrSameDirectory', () => {
  it('treats identical and nested paths as inside the parent', () => {
    expect(isInsideOrSameDirectory('/data/worktree', '/data/worktree')).toBe(true);
    expect(isInsideOrSameDirectory('/data/worktree', '/data/worktree/proj/feature')).toBe(true);
  });

  it('treats outside, sibling-prefix, and traversal paths as not inside', () => {
    expect(isInsideOrSameDirectory('/data/worktree', '/data/other')).toBe(false);
    expect(isInsideOrSameDirectory('/data/worktree', '/etc/passwd')).toBe(false);
    expect(isInsideOrSameDirectory('/data/worktree', '/data/worktree-evil')).toBe(false);
    expect(isInsideOrSameDirectory('', '/data/worktree')).toBe(false);
    expect(isInsideOrSameDirectory('/data/worktree', '')).toBe(false);
  });
});

describe('background Git environment', () => {
  it('disables optional index locks only when requested', async () => {
    await expect(buildGitEnv(null, { optionalLocks: false })).resolves.toMatchObject({
      GIT_OPTIONAL_LOCKS: '0',
    });
  });
});

describe('getRemotes', () => {
  it('returns an empty remote list for non-git directories without logging noise', async () => {
    const directory = await mkdtemp(join(tmpdir(), 'devryan-non-git-'));
    tempDirs.push(directory);
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => {});

    await expect(getRemotes(directory)).resolves.toEqual([]);
    expect(consoleError).not.toHaveBeenCalled();
  });
});

describe('getWorktrees', () => {
  it('uses the DevRyan prefix for new worktree branches', async () => {
    const directory = await mkdtemp(join(tmpdir(), 'devryan-worktree-branch-'));
    tempDirs.push(directory);
    const git = simpleGit(directory);
    await git.init();
    await git.addConfig('user.name', 'DevRyan Test');
    await git.addConfig('user.email', 'devryan@example.com');
    await writeFile(join(directory, 'tracked.txt'), 'initial\n');
    await git.add('tracked.txt');
    await git.commit('initial commit');
    // Preview creates OpenCode's worktree folder (<data>/opencode/worktree/<project id>):
    // its data folder is this test's own, never the account's ~/.local/share/opencode.
    const dataHome = await mkdtemp(join(tmpdir(), 'devryan-worktree-data-'));
    tempDirs.push(dataHome);
    vi.stubEnv('XDG_DATA_HOME', dataHome);
    const worktreeRoot = join(await realpath(dataHome), 'opencode', 'worktree');

    try {
      const preview = await previewWorktreeCreate(directory, { worktreeName: 'feature' });
      expect(preview).toMatchObject({ branch: 'devryan/feature' });
      // The preview's directory is not created; its project folder is, inside the test's data folder.
      expect(dirname(await realpath(dirname(preview.path)))).toBe(worktreeRoot);
    } finally {
      vi.unstubAllEnvs();
    }
  });

  it('distinguishes failed discovery from a successful empty non-Git directory', async () => {
    const directory = await mkdtemp(join(tmpdir(), 'devryan-worktree-discovery-'));
    tempDirs.push(directory);
    expect(await getWorktrees(directory, { strict: true })).toEqual([]);
    await writeFile(join(directory, '.git'), 'gitdir: missing-git-directory\n');
    await expect(getWorktrees(directory, { strict: true })).rejects.toThrow();
  });

  it('does not return worktree registrations Git marks as prunable', async () => {
    const directory = await mkdtemp(join(tmpdir(), 'devryan-worktrees-'));
    const staleWorktree = `${directory}-stale`;
    tempDirs.push(directory, staleWorktree);
    const git = simpleGit(directory);
    await git.init();
    await git.addConfig('user.name', 'DevRyan Test');
    await git.addConfig('user.email', 'devryan@example.com');
    await writeFile(join(directory, 'tracked.txt'), 'initial\n');
    await git.add('tracked.txt');
    await git.commit('initial commit');
    await git.raw(['worktree', 'add', '-b', 'stale-branch', staleWorktree]);
    await rm(staleWorktree, { recursive: true, force: true });

    const worktrees = await getWorktrees(directory);

    expect(worktrees.some((worktree) => worktree.path === staleWorktree)).toBe(false);
    expect(worktrees).toHaveLength(1);
  });
});

describe('worktree bootstrap compatibility status', () => {
  it('treats an existing non-Git workspace as not applicable and a missing directory as absent', async () => {
    const directory = await mkdtemp(join(tmpdir(), 'devryan-bootstrap-workspace-'));
    tempDirs.push(directory);
    const runtime = configureWorktreeBootstrapRuntime({
      store: createRecordStore({
        directory: join(directory, 'operations'),
      }),
    });

    await expect(getWorktreeBootstrapStatus(directory)).resolves.toMatchObject({
      directory,
      status: 'not_applicable',
    });
    await expect(getWorktreeBootstrapStatus(join(directory, 'missing'))).rejects.toMatchObject({
      code: 'WORKTREE_NOT_FOUND',
      statusCode: 404,
    });
    await runtime.drain();
  });

  it('preserves user edits when a populated worktree bootstrap is replayed', async () => {
    const directory = await mkdtemp(join(tmpdir(), 'devryan-bootstrap-replay-'));
    tempDirs.push(directory);
    const git = simpleGit(directory);
    await git.init();
    await git.addConfig('user.name', 'DevRyan Test');
    await git.addConfig('user.email', 'devryan@example.com');
    await writeFile(join(directory, 'tracked.txt'), 'initial\n');
    await git.add('tracked.txt');
    await git.commit('initial commit');

    const runtime = configureWorktreeBootstrapRuntime({
      store: createRecordStore({ directory: join(directory, '.operations') }),
    });
    const { receipt } = await runtime.beginOperation({
      idempotencyKey: 'replay-preserves-edit',
      directory,
    });
    await runtime.executeStage(receipt.operationId, 'prepare_remote', async () => undefined);
    await runtime.executeStage(receipt.operationId, 'create_worktree', async () => undefined);
    await runtime.executeStage(receipt.operationId, 'sync_project_metadata', async () => undefined);
    await writeFile(join(directory, 'tracked.txt'), 'user edit\n');

    await runtime.queue(receipt.operationId);
    await runtime.drain();

    expect(await readFile(join(directory, 'tracked.txt'), 'utf8')).toBe('user edit\n');
    expect(await runtime.getReceipt(receipt.operationId)).toMatchObject({ status: 'ready' });
  });

  it('populates a newly created no-checkout worktree before treating it as replay-safe', async () => {
    const parent = await mkdtemp(join(tmpdir(), 'devryan-bootstrap-populate-'));
    tempDirs.push(parent);
    const repository = join(parent, 'repository');
    const worktree = join(parent, 'worktree');
    await mkdir(repository);
    const git = simpleGit(repository);
    await git.init();
    await git.addConfig('user.name', 'DevRyan Test');
    await git.addConfig('user.email', 'devryan@example.com');
    await writeFile(join(repository, 'tracked.txt'), 'initial\n');
    await git.add('tracked.txt');
    await git.commit('initial commit');
    await git.raw(['worktree', 'add', '--no-checkout', '-b', 'populate-test', worktree]);

    const runtime = configureWorktreeBootstrapRuntime({
      store: createRecordStore({ directory: join(parent, '.operations') }),
    });
    const { receipt } = await runtime.beginOperation({
      idempotencyKey: 'populate-no-checkout',
      directory: worktree,
    });
    await runtime.executeStage(receipt.operationId, 'prepare_remote', async () => undefined);
    await runtime.executeStage(receipt.operationId, 'create_worktree', async () => undefined);
    await runtime.executeStage(receipt.operationId, 'sync_project_metadata', async () => undefined);

    await runtime.queue(receipt.operationId);
    await runtime.drain();

    expect(await readFile(join(worktree, 'tracked.txt'), 'utf8')).toBe('initial\n');
    expect(await runtime.getReceipt(receipt.operationId)).toMatchObject({ status: 'ready' });
  });

  it.skipIf(process.platform === 'win32')('runs a populated worktree post-checkout hook exactly once', async () => {
    const directory = await mkdtemp(join(tmpdir(), 'devryan-bootstrap-hook-'));
    tempDirs.push(directory);
    const git = simpleGit(directory);
    await git.init();
    await git.addConfig('user.name', 'DevRyan Test');
    await git.addConfig('user.email', 'devryan@example.com');
    await writeFile(
      join(directory, '.git', 'config'),
      '\n[core]\n\thooksPath = .git/hooks\n',
      { flag: 'a' },
    );
    await writeFile(join(directory, 'tracked.txt'), 'initial\n');
    await git.add('tracked.txt');
    await git.commit('initial commit');
    const hookPath = join(directory, '.git', 'hooks', 'post-checkout');
    await writeFile(hookPath, [
      '#!/bin/sh',
      'printf "%s\\n%s\\n%s\\n%s\\n" "$PWD" "$1" "$2" "$3" > "$PWD/hook-result.txt"',
      '',
    ].join('\n'));
    await chmod(hookPath, 0o700);

    const runtime = configureWorktreeBootstrapRuntime({
      store: createRecordStore({ directory: join(directory, '.operations') }),
    });
    const { receipt } = await runtime.beginOperation({
      idempotencyKey: 'standard-post-checkout-hook',
      directory,
    });
    await runtime.executeStage(receipt.operationId, 'prepare_remote', async () => undefined);
    await runtime.executeStage(receipt.operationId, 'create_worktree', async () => undefined);
    await runtime.executeStage(receipt.operationId, 'sync_project_metadata', async () => undefined);
    await runtime.queue(receipt.operationId);
    await runtime.queue(receipt.operationId);
    await runtime.drain();

    const head = (await git.revparse(['HEAD'])).trim();
    expect((await readFile(join(directory, 'hook-result.txt'), 'utf8')).trim().split('\n')).toEqual([
      await realpath(directory),
      '0000000000000000000000000000000000000000',
      head,
      '1',
    ]);
    expect(await runtime.getReceipt(receipt.operationId)).toMatchObject({
      status: 'ready',
      stages: {
        run_post_checkout_hook: {
          status: 'completed',
          output: { presence: true, exitStatus: 0 },
        },
      },
    });
  });
});

describe('file staging', () => {
  const createRepo = async () => {
    const directory = await mkdtemp(join(tmpdir(), 'devryan-git-service-'));
    tempDirs.push(directory);
    const git = simpleGit(directory);
    await git.init();
    await git.addConfig('user.name', 'DevRyan Test');
    await git.addConfig('user.email', 'devryan@example.com');
    await writeFile(join(directory, 'tracked.txt'), 'initial\n');
    await git.add('tracked.txt');
    await git.commit('initial commit');
    return { directory, git };
  };

  it('collects commit context for tracked and multiple new files without changing the index', async () => {
    const { directory, git } = await createRepo();
    await writeFile(join(directory, 'tracked.txt'), 'staged content\n');
    await git.add('tracked.txt');
    await writeFile(join(directory, 'tracked.txt'), 'unstaged content\n');
    await writeFile(join(directory, 'new-a.ts'), 'export const first = true;\n');
    await writeFile(join(directory, 'new-b.ts'), 'export const second = true;\n');
    await writeFile(join(directory, 'unselected.ts'), 'must not enter the prompt\n');
    const indexBefore = await readFile(join(directory, '.git', 'index'));
    const dependencies = { directory, getStatus, getLog, getDiff };
    const result = await collectCommitMessageContext({
      ...dependencies, selectedFiles: ['tracked.txt', 'new-a.ts', 'new-b.ts'],
    });
    expect(result.context.patch).toContain('+export const first = true;');
    expect(result.context.patch).toContain('+export const second = true;');
    expect(result.context.patch).toContain('+staged content');
    expect(result.context.patch).toContain('+unstaged content');
    expect(result.context.patch).not.toContain('must not enter the prompt');
    const staged = await collectCommitMessageContext({
      ...dependencies, selectedFiles: ['tracked.txt'], stagedOnly: true,
    });
    expect(staged.context.patch).toContain('+staged content');
    expect(staged.context.patch).not.toContain('unstaged content');
    expect(await readFile(join(directory, '.git', 'index'))).toEqual(indexBefore);
  });

  it('stages and unstages a modified file', async () => {
    const { directory } = await createRepo();
    await writeFile(join(directory, 'tracked.txt'), 'changed\n');

    await stageFile(directory, 'tracked.txt');
    let status = await getStatus(directory);
    expect(status.files).toContainEqual({ path: 'tracked.txt', index: 'M', working_dir: ' ' });

    await unstageFile(directory, 'tracked.txt');
    status = await getStatus(directory);
    expect(status.files).toContainEqual({ path: 'tracked.txt', index: ' ', working_dir: 'M' });
  });

  it('applies a valid hunk with the stricter repository client contract', async () => {
    const { directory, git } = await createRepo();
    await writeFile(join(directory, 'tracked.txt'), 'changed\n');
    const patch = await git.diff(['--', 'tracked.txt']);

    await applyHunk(directory, 'tracked.txt', { patch, action: 'stage' });

    const status = await git.status();
    expect(status.files).toContainEqual(expect.objectContaining({
      path: 'tracked.txt',
      index: 'M',
      working_dir: ' ',
    }));
  });

  it('commits only staged files when stagedOnly is requested', async () => {
    const { directory, git } = await createRepo();
    await writeFile(join(directory, 'tracked.txt'), 'staged\n');
    await writeFile(join(directory, 'unstaged.txt'), 'untracked\n');

    await stageFile(directory, 'tracked.txt');
    await commit(directory, 'commit staged file', {
      files: ['tracked.txt'],
      stagedOnly: true,
    });

    const committedFiles = await git.raw(['show', '--name-only', '--format=', 'HEAD']);
    expect(committedFiles.trim().split('\n')).toEqual(['tracked.txt']);

    const status = await getStatus(directory);
    expect(status.files).toContainEqual({ path: 'unstaged.txt', index: '?', working_dir: '?' });
    expect(status.files.some((file) => file.path === 'tracked.txt')).toBe(false);
  });
});

describe('project directory isolation', () => {
  it('rejects an empty directory before constructing a repository client', async () => {
    await expect(getRemoteUrl('')).rejects.toThrow('Git directory is required');
  });

  it('does not inherit repository context from an ancestor directory', async () => {
    const repository = await mkdtemp(join(tmpdir(), 'devryan-git-parent-'));
    tempDirs.push(repository);
    await simpleGit(repository).init();
    const nestedProject = join(repository, 'nested-project');
    await mkdir(nestedProject);

    await expect(isGitRepository(nestedProject)).resolves.toBe(false);
    await expect(getStatus(nestedProject)).rejects.toMatchObject({
      code: 'GIT_REPOSITORY_CONTEXT_MISMATCH',
    });
  });

  it('reports missing project directories as non-repositories and rejects status collection', async () => {
    const parent = await mkdtemp(join(tmpdir(), 'devryan-git-missing-'));
    tempDirs.push(parent);
    const missing = join(parent, 'deleted-project');
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => {});

    await expect(isGitRepository(missing)).resolves.toBe(false);
    await expect(getStatus(missing)).rejects.toMatchObject({ code: 'ENOENT' });
    expect(consoleError).not.toHaveBeenCalled();
  });
});

describe('git status remote divergence without upstream tracking', () => {
  const createRepo = async () => {
    const directory = await mkdtemp(join(tmpdir(), 'devryan-git-status-'));
    tempDirs.push(directory);
    const git = simpleGit(directory);
    await git.init();
    await git.addConfig('user.name', 'DevRyan Test');
    await git.addConfig('user.email', 'devryan@example.com');
    await git.checkoutLocalBranch('main');
    await writeFile(join(directory, 'tracked.txt'), 'base\n');
    await git.add('tracked.txt');
    await git.commit('base commit');
    return { directory, git };
  };

  it('reports pullable commits from the same-named origin branch when no upstream is configured', async () => {
    const { directory, git } = await createRepo();
    const baseHash = (await git.revparse(['HEAD'])).trim();
    await git.checkoutLocalBranch('remote-main');
    await writeFile(join(directory, 'tracked.txt'), 'base\nremote\n');
    await git.add('tracked.txt');
    await git.commit('remote commit');
    const remoteHash = (await git.revparse(['HEAD'])).trim();
    await git.checkout('main');
    await git.raw(['reset', '--hard', baseHash]);
    await git.raw(['update-ref', 'refs/remotes/origin/main', remoteHash]);

    const status = await getStatus(directory);

    expect(status.tracking).toBeNull();
    expect(status.ahead).toBe(0);
    expect(status.behind).toBe(1);
  });

  it('does not report origin main as pullable for unrelated untracked feature branches', async () => {
    const { directory, git } = await createRepo();
    const baseHash = (await git.revparse(['HEAD'])).trim();
    await git.checkoutLocalBranch('remote-main');
    await writeFile(join(directory, 'tracked.txt'), 'base\nremote\n');
    await git.add('tracked.txt');
    await git.commit('remote commit');
    const remoteHash = (await git.revparse(['HEAD'])).trim();
    await git.checkout('main');
    await git.raw(['reset', '--hard', baseHash]);
    await git.raw(['update-ref', 'refs/remotes/origin/main', remoteHash]);
    await git.checkoutLocalBranch('feature');
    await writeFile(join(directory, 'tracked.txt'), 'base\nfeature\n');
    await git.add('tracked.txt');
    await git.commit('feature commit');

    const status = await getStatus(directory);

    expect(status.tracking).toBeNull();
    expect(status.ahead).toBe(1);
    expect(status.behind).toBe(0);
  });
});

describe('git log base ref resolution', () => {
  it('prefers a local base ref over origin when both exist', async () => {
    const checkedRefs = [];
    const result = await resolveBaseRefForLog('main', async (ref) => {
      checkedRefs.push(ref);
      return ref === 'refs/heads/main' || ref === 'refs/remotes/origin/main';
    });

    expect(result).toBe('main');
    expect(checkedRefs).toEqual(['refs/heads/main']);
  });

  it('falls back to origin base ref when the local ref is absent', async () => {
    const result = await resolveBaseRefForLog('main', async (ref) => ref === 'refs/remotes/origin/main');

    expect(result).toBe('origin/main');
  });

  it('uses a remote-only origin base for custom log ranges', async () => {
    const directory = await mkdtemp(join(tmpdir(), 'devryan-git-log-'));
    tempDirs.push(directory);
    const git = simpleGit(directory);
    await git.init();
    await git.addConfig('user.name', 'DevRyan Test');
    await git.addConfig('user.email', 'devryan@example.com');
    await git.checkoutLocalBranch('main');
    await writeFile(join(directory, 'tracked.txt'), 'base\n');
    await git.add('tracked.txt');
    await git.commit('base commit');
    const baseHash = (await git.revparse(['HEAD'])).trim();
    await git.checkoutLocalBranch('feature');
    await writeFile(join(directory, 'tracked.txt'), 'base\nfeature\n');
    await git.add('tracked.txt');
    await git.commit('feature commit');
    await git.raw(['update-ref', 'refs/remotes/origin/main', baseHash]);
    await git.raw(['branch', '-D', 'main']);

    const log = await getLog(directory, { from: 'main', to: 'HEAD' });

    expect(log.all.map((entry) => entry.message)).toEqual(['feature commit']);
  });
});

describe('git branch listing', () => {
  const createRepo = async () => {
    const directory = await mkdtemp(join(tmpdir(), 'devryan-git-branches-'));
    tempDirs.push(directory);
    const git = simpleGit(directory);
    await git.init();
    await git.addConfig('user.name', 'DevRyan Test');
    await git.addConfig('user.email', 'devryan@example.com');
    await git.checkoutLocalBranch('main');
    await writeFile(join(directory, 'tracked.txt'), 'base\n');
    await git.add('tracked.txt');
    await git.commit('base commit');
    return { directory, git };
  };

  it('returns an empty branch list for non-git directories without logging noise', async () => {
    const directory = await mkdtemp(join(tmpdir(), 'devryan-non-git-branches-'));
    tempDirs.push(directory);
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => {});

    await expect(getBranches(directory)).resolves.toEqual({
      all: [],
      current: null,
      branches: {},
    });
    expect(consoleError).not.toHaveBeenCalled();
  });

  it('preserves local remote-tracking branches when the remote cannot be probed', async () => {
    const { directory, git } = await createRepo();
    const head = (await git.revparse(['HEAD'])).trim();
    await git.raw(['update-ref', 'refs/remotes/origin/main', head]);
    await git.raw(['symbolic-ref', 'refs/remotes/origin/HEAD', 'refs/remotes/origin/main']);
    await git.raw(['remote', 'add', 'origin', join(tmpdir(), 'devryan-missing-remote')]);

    const branches = await getBranches(directory, { remote: 'live' });

    expect(branches.all).toContain('main');
    expect(branches.all).toContain('remotes/origin/main');
    expect(branches.all).not.toContain('remotes/origin/HEAD');
  });

  // The upload-pack wrapper records every remote probe, so an absent record
  // proves no remote operation ran.
  const createProbedRemote = async () => {
    const { directory, git } = await createRepo();
    const root = await mkdtemp(join(tmpdir(), 'devryan-git-branches-remote-'));
    tempDirs.push(root);
    const remoteDirectory = join(root, 'remote.git');
    const probeLog = join(root, 'probes.log');
    const wrapper = join(root, 'upload-pack.sh');
    await simpleGit(root).raw(['init', '--bare', remoteDirectory]);
    await writeFile(wrapper, [
      '#!/bin/sh',
      `echo probe >> '${probeLog}'`,
      'exec git upload-pack "$@"',
      '',
    ].join('\n'));
    await chmod(wrapper, 0o700);
    await git.raw(['remote', 'add', 'origin', remoteDirectory]);
    await git.raw(['push', 'origin', 'main']);
    const head = (await git.revparse(['HEAD'])).trim();
    await git.raw(['update-ref', 'refs/remotes/origin/gone', head]);
    await git.raw(['symbolic-ref', 'refs/remotes/origin/HEAD', 'refs/remotes/origin/main']);
    await simpleGit({ baseDir: directory, unsafe: { allowUnsafePack: true } })
      .addConfig('remote.origin.uploadpack', wrapper);
    const readProbes = async () => readFile(probeLog, 'utf8')
      .then((text) => text.trim().split('\n'))
      .catch((error) => (error?.code === 'ENOENT' ? [] : Promise.reject(error)));
    return { directory, root, readProbes };
  };

  it('lists routine branches from local refs without probing remotes', async () => {
    const { directory, readProbes } = await createProbedRemote();

    const branches = await getBranches(directory);
    const explicitLocal = await getBranches(directory, { remote: 'local' });

    expect(branches.all).toEqual(expect.arrayContaining(['main', 'remotes/origin/main', 'remotes/origin/gone']));
    expect(branches.all).not.toContain('remotes/origin/HEAD');
    expect(branches.current).toBe('main');
    expect(explicitLocal.all).toEqual(branches.all);
    expect(await readProbes()).toEqual([]);
  });

  it('verifies remote-tracking refs with credentials only in live mode', async () => {
    const { directory, root, readProbes } = await createProbedRemote();
    const originalDataDirectory = process.env.DEVRYAN_DATA_DIR;
    const dataDirectory = join(root, 'data');
    const askPassHelper = join(dataDirectory, 'runtime', 'git-askpass');
    const askPassHelperExists = () => readFile(askPassHelper).then(() => true, () => false);
    process.env.DEVRYAN_DATA_DIR = dataDirectory;
    testGitHubAccounts.set('branch-listing-account', {
      accessToken: 'branch-listing-test-token',
      user: { login: 'branch-lister', id: 404, name: 'Branch Lister', email: 'branch-lister@example.test' },
    });
    const managedPrincipal = {
      id: 'branch-lister',
      email: 'branch-lister@example.test',
      displayName: 'branch-lister',
      role: 'developer',
      scope: 'managed',
      githubAccountId: 'branch-listing-account',
      assignments: [{ repositoryPath: directory, githubAccountId: 'branch-listing-account' }],
    };

    try {
      const local = await runWithRequestPrincipal(managedPrincipal, () => getBranches(directory));
      expect(local.all).toContain('remotes/origin/gone');
      expect(await readProbes()).toEqual([]);
      expect(await askPassHelperExists()).toBe(false);

      const live = await runWithRequestPrincipal(managedPrincipal, () => getBranches(directory, { remote: 'live' }));
      expect(live.all).toEqual(expect.arrayContaining(['main', 'remotes/origin/main']));
      expect(live.all).not.toContain('remotes/origin/gone');
      expect(live.all).not.toContain('remotes/origin/HEAD');
      expect(await readProbes()).toEqual(['probe']);
      expect(await askPassHelperExists()).toBe(true);
    } finally {
      testGitHubAccounts.delete('branch-listing-account');
      if (originalDataDirectory === undefined) delete process.env.DEVRYAN_DATA_DIR;
      else process.env.DEVRYAN_DATA_DIR = originalDataDirectory;
    }
  });
});

describe('worktree canonicalization', () => {
  const createRepo = async () => {
    const directory = await mkdtemp(join(tmpdir(), 'devryan-git-canonical-'));
    tempDirs.push(directory);
    const git = simpleGit(directory);
    await git.init();
    await git.addConfig('user.name', 'DevRyan Test');
    await git.addConfig('user.email', 'devryan@example.com');
    await git.checkoutLocalBranch('main');
    await writeFile(join(directory, 'tracked.txt'), 'base\n');
    await git.add('tracked.txt');
    await git.commit('base commit');
    return { directory, git };
  };

  it('uses the primary repository top-level as the canonical worktree root', async () => {
    const { directory } = await createRepo();
    const expectedDirectory = await realpath(directory);

    const canonical = await canonicalizeWorktreeState(directory);

    expect(canonical).toMatchObject({
      worktreeRoot: expectedDirectory,
      cwd: expectedDirectory,
      branch: 'main',
      headState: 'branch',
      worktreeStatus: 'ready',
      degraded: false,
    });
  });

  it('uses the primary repository top-level when canonicalized from a nested directory', async () => {
    const { directory } = await createRepo();
    const nestedDirectory = join(directory, 'src', 'nested');
    await mkdir(nestedDirectory, { recursive: true });
    const expectedDirectory = await realpath(directory);

    const canonical = await canonicalizeWorktreeState(nestedDirectory);

    expect(canonical).toMatchObject({
      worktreeRoot: expectedDirectory,
      cwd: expectedDirectory,
      branch: 'main',
      headState: 'branch',
      worktreeStatus: 'ready',
      degraded: false,
    });
  });

  it('uses a linked worktree top-level as the canonical worktree root', async () => {
    const { git } = await createRepo();
    const worktreeParent = await mkdtemp(join(tmpdir(), 'devryan-linked-worktree-'));
    tempDirs.push(worktreeParent);
    const worktreeDirectory = join(worktreeParent, 'feature');
    await git.raw(['worktree', 'add', '-b', 'feature', worktreeDirectory]);
    const expectedDirectory = await realpath(worktreeDirectory);

    const canonical = await canonicalizeWorktreeState(worktreeDirectory);

    expect(canonical).toMatchObject({
      worktreeRoot: expectedDirectory,
      cwd: expectedDirectory,
      branch: 'feature',
      headState: 'branch',
      worktreeStatus: 'ready',
      degraded: false,
    });
  });
});
