import { execFile, execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { UNKNOWN_WORKTREE_OWNER, createRecordStore } from '@devryan/harness-runtime';
import express from 'express';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';

const accounts = vi.hoisted(() => new Map());

vi.mock('../github/auth.js', () => ({
  getGitHubAuthById: (accountId) => accounts.get(accountId) || null,
}));

import request from '../../test-supertest.js';
import { registerFsRoutes } from '../fs/routes.js';
import { createFsSearchRuntime } from '../fs/search.js';
import { managedGitProcessEnv, managedProcessEnv } from '../managed-process-env.js';
import { runWithRequestPrincipal } from '../multi-user/request-context.js';
import {
  buildGitEnv, commit, configureWorktreeBootstrapRuntime, createWorktree, getFileDiff, getStatus,
  getWorktreeBootstrapOperation, pull, stageFile,
} from './service.js';

const execFileAsync = promisify(execFile);

// Made-up server settings: names a list of known secrets would miss included.
const SERVER_ONLY = [
  'DATABASE_URL', 'OPENAI_API_KEY', 'DEVRYAN_ORCHESTRATION_TOKEN', 'OPENCODE_SERVER_PASSWORD', 'ACME_INTERNAL_SETTING',
  'GIT_CONFIG_COUNT', 'GIT_CONFIG_KEY_0', 'GIT_CONFIG_VALUE_0', 'GIT_ACME_SETTING', 'SSH_AUTH_SOCK',
];
const FOR_GIT = {
  LC_ALL: 'C', TZ: 'UTC', XDG_CACHE_HOME: '/made-up/cache', https_proxy: 'http://127.0.0.1:9', NO_PROXY: 'example.test',
  SSL_CERT_FILE: '/made-up/ca.pem', GIT_SSL_CAINFO: '/made-up/git-ca.pem', GIT_CONFIG_NOSYSTEM: '1',
};

let dataDirectory;
let realGit;
let root;
let log;

beforeAll(async () => {
  realGit = execFileSync('sh', ['-c', 'command -v git'], { encoding: 'utf8' }).trim();
  dataDirectory = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-managed-env-data-'));
});

afterAll(async () => {
  await fs.rm(dataDirectory, { recursive: true, force: true });
});

beforeEach(async () => {
  accounts.clear();
  root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-managed-env-'));
  log = path.join(root, 'names.log');
  const home = path.join(root, 'home');
  await fs.mkdir(home);
  for (const name of Object.keys(process.env)) {
    if (/^(GIT_|SSH_|XDG_|DEVRYAN_)|_proxy$/i.test(name)) vi.stubEnv(name, undefined);
  }
  vi.stubEnv('HOME', home);
  vi.stubEnv('DEVRYAN_DATA_DIR', dataDirectory);
  for (const [name, value] of Object.entries(FOR_GIT)) vi.stubEnv(name, value);
  for (const name of SERVER_ONLY) vi.stubEnv(name, 'made-up');
  vi.stubEnv('GIT_CONFIG_COUNT', '1');
  vi.stubEnv('GIT_CONFIG_KEY_0', 'acme.setting');
});

afterEach(async () => {
  vi.unstubAllEnvs();
  await fs.rm(root, { recursive: true, force: true });
});

const git = (directory, args) => execFileAsync(realGit, ['-C', directory, ...args], { encoding: 'utf8' });

// A program that records its label and the server-only names it can see.
const program = async (label, body = ['exit 0']) => {
  const file = path.join(root, 'programs', label);
  await fs.mkdir(path.dirname(file), { recursive: true });
  await fs.writeFile(file, [
    '#!/bin/sh',
    ...SERVER_ONLY.map((name) => `[ -n "\${${name}+x}" ] && found="$found ${name}"`),
    `printf '%s:%s\\n' '${label}' "$found" >> '${log}'`,
    ...body,
    '',
  ].join('\n'), { mode: 0o755 });
  return file;
};

const started = async () => (await fs.readFile(log, 'utf8').catch(() => ''))
  .split('\n').filter(Boolean).map((line) => {
    const [label, names] = line.split(':');
    return { label, names: names.trim().split(' ').filter(Boolean) };
  });
const labels = async () => [...new Set((await started()).map(({ label }) => label))];
const leaked = async () => (await started()).filter(({ names }) => names.length > 0);

const createRepository = async () => {
  const directory = path.join(root, 'repository');
  const origin = path.join(root, 'origin.git');
  await fs.mkdir(directory);
  await execFileAsync(realGit, ['init', '-q', '--bare', origin]);
  await git(directory, ['init', '-q', '-b', 'developer']);
  await git(directory, ['config', 'user.name', 'Repository Config']);
  await git(directory, ['config', 'user.email', 'repository@example.test']);
  await fs.writeFile(path.join(directory, '.gitattributes'), '*.txt filter=recorded\n');
  await fs.writeFile(path.join(directory, 'file.txt'), 'initial\n');
  await fs.writeFile(path.join(directory, 'image.png'), 'not really an image');
  await git(directory, ['add', '.']);
  await git(directory, ['commit', '-q', '-m', 'initial']);
  await git(directory, ['remote', 'add', 'origin', origin]);
  await fs.writeFile(path.join(directory, 'file.txt'), 'published\n');
  await git(directory, ['commit', '-q', '-am', 'published']);
  await git(directory, ['push', '-q', 'origin', 'developer']);
  await git(directory, ['reset', '-q', '--hard', 'HEAD^']);
  for (const hook of ['pre-commit', 'post-merge', 'post-checkout']) {
    await program(hook);
  }
  await git(directory, ['config', 'core.hooksPath', path.join(root, 'programs')]);
  await git(directory, ['config', 'core.fsmonitor', await program('fsmonitor', ['exit 1'])]);
  await git(directory, ['config', 'filter.recorded.clean', await program('filter-clean', ['cat'])]);
  await git(directory, ['config', 'filter.recorded.smudge', await program('filter-smudge', ['cat'])]);
  await fs.rm(log, { force: true });
  return directory;
};

const managedPrincipal = (directory) => ({
  id: 'managed-principal',
  email: 'managed-user@example.test',
  displayName: 'managed-user',
  role: 'admin',
  scope: 'managed',
  githubAccountId: null,
  assignments: [{
    projectId: 'project-1',
    repositoryPath: directory,
    publicDirectory: directory,
    worktreeContainerPath: path.join(root, 'worktrees'),
    branchName: 'developer',
    githubAccountId: null,
    remoteUrl: null,
  }],
});

const work = async (directory) => {
  await getStatus(directory);
  await pull(directory, { remote: 'origin', branch: 'developer' });
  await fs.writeFile(path.join(directory, 'file.txt'), 'changed\n');
  await stageFile(directory, 'file.txt');
  await commit(directory, 'work', { stagedOnly: true });
  await getFileDiff(directory, { path: 'image.png' });
};

describe.skipIf(process.platform === 'win32')('managed Git environment', () => {
  it("gives the repository's programs none of the server's own variables", async () => {
    const directory = await createRepository();

    await runWithRequestPrincipal(managedPrincipal(directory), () => work(directory));

    expect(await labels()).toEqual(expect.arrayContaining(['fsmonitor', 'post-merge', 'pre-commit', 'filter-clean', 'filter-smudge']));
    expect(await leaked()).toEqual([]);
  });

  it("leaves the owner's Git with the server's environment", async () => {
    const directory = await createRepository();

    await work(directory);

    const hook = (await started()).find(({ label }) => label === 'pre-commit');
    expect(hook.names).toEqual(expect.arrayContaining(SERVER_ONLY));
  });

  it('keeps what Git needs and adds no SSH agent', async () => {
    const directory = await createRepository();
    vi.stubEnv('GIT_CONFIG_PARAMETERS', "'core.quotepath=false'");

    const env = await runWithRequestPrincipal(managedPrincipal(directory), () => buildGitEnv(directory));

    expect(env).toMatchObject({ ...FOR_GIT, PATH: process.env.PATH, HOME: process.env.HOME, GIT_AUTHOR_NAME: 'managed-user' });
    expect(env.GIT_CONFIG_PARAMETERS).toContain("'core.quotepath=false'");
    expect(Object.keys(env).filter((name) => SERVER_ONLY.includes(name))).toEqual([]);
  });

  it('keeps the safe.directory pairs of GIT_CONFIG_COUNT and drops the others', async () => {
    const directory = await createRepository();
    const pairs = [['acme.setting', 'made-up'], ['safe.directory', '/made-up/first'], ['http.extraHeader', 'made-up'], ['Safe.Directory', directory]];
    vi.stubEnv('GIT_CONFIG_COUNT', String(pairs.length));
    for (const [index, [key, value]] of pairs.entries()) {
      vi.stubEnv(`GIT_CONFIG_KEY_${index}`, key);
      vi.stubEnv(`GIT_CONFIG_VALUE_${index}`, value);
    }
    const asPrincipal = (operation) => runWithRequestPrincipal(managedPrincipal(directory), operation);

    const env = await asPrincipal(() => buildGitEnv(directory));

    const { stdout } = await execFileAsync(realGit, ['-C', directory, 'config', '--get-all', 'safe.directory'], { env });
    expect(stdout.trim().split('\n')).toEqual(['/made-up/first', directory]);
    expect(Object.entries(env).filter(([name]) => /^GIT_CONFIG_(COUNT|KEY_|VALUE_)/.test(name))).toEqual([
      ['GIT_CONFIG_COUNT', '2'],
      ['GIT_CONFIG_KEY_0', 'safe.directory'], ['GIT_CONFIG_VALUE_0', '/made-up/first'],
      ['GIT_CONFIG_KEY_1', 'safe.directory'], ['GIT_CONFIG_VALUE_1', directory],
    ]);
    // Through simple-git, which screens such pairs.
    await expect(asPrincipal(() => getStatus(directory))).resolves.toMatchObject({ current: 'developer' });
  });

  it("starts from the terminal's list and adds what Windows needs only there", () => {
    const names = Object.keys(managedProcessEnv(process.env));
    expect(names).toEqual(expect.arrayContaining(['PATH', 'HOME', 'LC_ALL']));
    expect(names).not.toContain('XDG_CACHE_HOME');
    expect(Object.keys(managedGitProcessEnv(process.env))).toEqual(expect.arrayContaining(names));

    const windows = { Path: 'C:\\Windows', SystemRoot: 'C:\\Windows', ACME_INTERNAL_SETTING: 'made-up' };
    expect(Object.keys(managedGitProcessEnv(windows, 'win32'))).toEqual(['Path', 'SystemRoot']);
    expect(managedGitProcessEnv(windows, 'darwin')).toEqual({});
  });

  it('lists and searches files for a managed user without handing Git the server environment', async () => {
    const directory = await createRepository();
    const principal = managedPrincipal(directory);
    // Git starts no program of the repository here, so Git itself records what it sees.
    const recordedGit = await program('git', [`exec '${realGit}' "$@"`]);
    const app = express();
    app.use((_request, _response, next) => runWithRequestPrincipal(principal, next));
    registerFsRoutes(app, {
      os,
      path,
      fsPromises: fs,
      spawn,
      crypto: { randomUUID: () => 'managed-env-job' },
      normalizeDirectoryPath: (value) => value,
      resolveProjectDirectory: async () => ({ directory }),
      buildAugmentedPath: (value) => value,
      resolveGitBinaryForSpawn: () => recordedGit,
      devryanUserConfigRoot: path.join(root, 'config'),
    });
    await request(app).get('/api/fs/list').query({ path: directory, respectGitignore: 'true' }).expect(200);
    expect(await labels()).toEqual(['git']);
    expect(await leaked()).toEqual([]);

    await fs.rm(log);
    const search = createFsSearchRuntime({ fsPromises: fs, path, spawn, resolveGitBinaryForSpawn: () => recordedGit });
    await runWithRequestPrincipal(principal, () => (
      search.searchFilesystemFiles(directory, { limit: 10, query: 'file', includeHidden: false, respectGitignore: true })
    ));
    expect(await labels()).toEqual(['git']);
    expect(await leaked()).toEqual([]);
  });

  // The id of a local owner whose host has Supabase disconnected is a random UUID.
  const localOwner = { id: '4f5c1f0e-6f0b-4a55-9a57-0d8f0f6f2a11', role: 'admin', scope: 'local-admin', assignments: [] };

  // Creates a worktree through the service, as the request of `principal`.
  const createOwnedWorktree = async (directory, principal, input = {}) => {
    vi.stubEnv('XDG_DATA_HOME', path.join(root, 'data'));
    bootstrap = configureWorktreeBootstrapRuntime({
      store: createRecordStore({ directory: path.join(root, 'operations') }),
    });
    return runWithRequestPrincipal(principal, () => createWorktree(directory, {
      mode: 'new', branchName: 'setup', worktreeName: 'setup', ...input,
    }));
  };
  // The service queues the stages itself; the last record is written after the
  // status is final, so the runtime is drained before the directory goes.
  let bootstrap;
  const settled = async (operationId) => {
    await vi.waitFor(async () => {
      expect((await getWorktreeBootstrapOperation(operationId)).status).toMatch(/^(ready|failed|needs_attention)$/);
    }, { timeout: 12_000, interval: 50 });
    await bootstrap.drain();
    return getWorktreeBootstrapOperation(operationId);
  };

  it.each([
    ['the disconnected local owner', () => localOwner, true],
    ['no request principal', () => null, true],
    ['a managed user', (directory) => ({ ...managedPrincipal(directory), policy: { createBranches: true } }), false],
  ])('runs the post-checkout hook and setup command of a worktree for %s', async (_, principalOf, seesServer) => {
    const directory = await createRepository();
    const startCommand = await program('setup');

    const { operationId } = await createOwnedWorktree(directory, principalOf(directory), { startCommand });

    expect(await settled(operationId)).toMatchObject({ status: 'ready' });
    for (const label of ['post-checkout', 'setup']) {
      const names = (await started()).filter((entry) => entry.label === label).at(-1)?.names;
      expect(names).toEqual(seesServer ? expect.arrayContaining(SERVER_ONLY.filter((name) => name !== 'SSH_AUTH_SOCK')) : []);
    }
  });

  it('creates a worktree from an SSH remote for the disconnected local owner', async () => {
    const directory = await createRepository();
    const ssh = path.join(root, 'programs', 'ssh');
    await fs.writeFile(ssh, `#!/bin/sh\nshift\nwhile [ "$1" = "-o" ]; do shift 2; done\nexec '${realGit}' upload-pack '${path.join(root, 'origin.git')}'\n`, { mode: 0o755 });
    vi.stubEnv('GIT_SSH', ssh);
    vi.stubEnv('GIT_SSH_VARIANT', 'simple');
    await git(directory, ['remote', 'set-url', 'origin', 'git@git.example.test:owner/repository.git']);
    await git(directory, ['fetch', '-q', 'origin']);
    await git(path.join(root, 'origin.git'), ['branch', 'other', 'developer']);

    const { operationId } = await createOwnedWorktree(directory, localOwner, {
      mode: 'existing', existingBranch: 'origin/other', branchName: 'other',
    });

    expect(await settled(operationId)).toMatchObject({ status: 'ready', metadata: { fetchRemote: 'origin' } });
  });

  it.each([
    ['records a managed owner', { managedOwner: true }, false],
    ['was written before the field existed', {}, true],
  ])('resumes a worktree operation whose receipt %s without a request', async (_, metadata, seesServer) => {
    const directory = await createRepository();
    const setup = await program('setup');
    const runtime = configureWorktreeBootstrapRuntime({
      store: createRecordStore({ directory: path.join(root, 'operations') }),
    });
    const { receipt } = await runtime.beginOperation({
      idempotencyKey: 'managed-env-resumed',
      ownerId: localOwner.id,
      directory,
      metadata: { startCommand: setup, ...metadata },
    });
    for (const stage of ['prepare_remote', 'create_worktree', 'sync_project_metadata']) {
      await runtime.executeStage(receipt.operationId, stage, async () => undefined);
    }

    await runtime.queue(receipt.operationId);
    await runtime.drain();

    expect(await runtime.getReceipt(receipt.operationId)).toMatchObject({ status: 'ready' });
    expect(await labels()).toEqual(expect.arrayContaining(['post-checkout', 'setup']));
    expect((await leaked()).length > 0).toBe(seesServer);
  });

  it.each([
    ['of a managed user from before the field existed', 'someone', {}, false],
    ['of a managed user', 'someone', { managedOwner: true, projectRemoteOnly: true }, false],
    ['of the local administrator from before the field existed', 'local-admin', {}, true],
    ['of a user the record does not name', UNKNOWN_WORKTREE_OWNER, {}, false],
    ['of a local owner with another id', 'someone', { managedOwner: false, projectRemoteOnly: false }, true],
  ])('a receipt %s may name a further remote: %s %o %s', async (_, ownerId, metadata, allowed) => {
    const directory = await createRepository();
    const runtime = configureWorktreeBootstrapRuntime({ store: createRecordStore({ directory: path.join(root, 'operations') }) });
    const { receipt } = await runtime.beginOperation({
      idempotencyKey: 'further-remote', ownerId, directory,
      metadata: { primaryWorktree: directory, ensureRemoteName: 'further', ensureRemoteUrl: path.join(root, 'origin.git'), fetchRemote: 'further', ...metadata },
    });
    await runtime.queue(receipt.operationId);
    await runtime.drain();
    const { stdout } = await git(directory, ['remote']);
    expect(stdout.split('\n').includes('further')).toBe(allowed);
  });
});
