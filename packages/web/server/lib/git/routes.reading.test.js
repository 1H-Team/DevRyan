import { execFile } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { createRecordStore } from '@devryan/harness-runtime';
import express from 'express';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import request from '../../test-supertest.js';
import { runWithRequestPrincipal } from '../multi-user/request-context.js';
import { registerGitRoutes } from './routes.js';
import { configureWorktreeBootstrapRuntime } from './service.js';

const execFileAsync = promisify(execFile);
const git = async (directory, ...args) => (await execFileAsync('git', args, { cwd: directory })).stdout.trim();

let root;
let repository;
let log;

// Every route of the Git service that only reads, with the requests that reach
// all its Git commands. A new route belongs here or to CHANGES.
const READS = {
  'GET identities': [{}],
  'GET global-identity': [{}],
  'GET discover-credentials': [{}],
  'GET check': [{}],
  'GET remote-url': [{}],
  'GET current-identity': [{}],
  'GET has-local-identity': [{}],
  'GET status': [{}, { mode: 'light' }],
  'GET diff': [{ path: 'a.txt' }, { path: 'new.txt' }, { path: 'a.txt', staged: 'true' }],
  'GET file-diff': [{ path: 'a.txt' }, { path: 'new.txt' }, { path: 'image.png' }],
  'GET stashes': [{}],
  'POST stashes/file-counts': [{ refs: ['stash@{0}'] }],
  'GET remotes': [{}],
  'POST integrate/plan': [{ sourceBranch: 'side', targetBranch: 'main' }],
  'POST integrate/in-progress': [{ state: 'STATE' }],
  'POST integrate/conflict-details': [{ state: 'STATE' }],
  'GET conflict-details': [{}],
  'POST commit-message': [{ context: { selectedFiles: ['a.txt'] } }],
  'POST commit-message/draft': [{ selectedFiles: ['a.txt'] }],
  'POST pr-description': [{ base: 'main', head: 'side', prompt: 'Describe it' }],
  'POST branch-name': [{}],
  'GET branches': [{}, { remote: 'live' }],
  'GET worktrees': [{}],
  'GET worktree-root': [{}],
  'POST worktrees/validate': [
    { mode: 'new', branchName: 'next', startRef: 'main' }, { mode: 'new', branchName: 'next', startRef: 'remotes/origin/main' },
    { mode: 'existing', existingBranch: 'side' }, { mode: 'existing', existingBranch: 'remotes/origin/side', setUpstream: true },
    { mode: 'new', branchName: 'next', startRef: 'remotes/origin/main', ensureRemoteName: 'origin', ensureRemoteUrl: 'ORIGIN' },
    { mode: 'existing', existingBranch: 'remotes/origin/side', ensureRemoteName: 'origin', ensureRemoteUrl: 'ORIGIN' },
  ],
  'POST worktrees/preview': [{ mode: 'new' }],
  'GET worktrees/bootstrap-status': [{}],
  'GET worktrees/operations/:operationId': [{}],
  'GET worktrees/operations': [{}],
  'GET worktree-type': [{}],
  'POST validate-directory': [{ directory: 'REPOSITORY', worktreeRoot: 'REPOSITORY' }],
  'POST canonicalize-worktree-state': [{ directory: 'REPOSITORY' }],
  'GET log': [{}, { file: 'a.txt' }, { from: 'main~1', to: 'main' }],
  'GET commit-files': [{ hash: 'HEAD' }],
};
const CHANGES = [
  'POST identities', 'PUT identities/:id', 'DELETE identities/:id', 'POST set-identity', 'POST revert', 'POST stage', 'POST unstage',
  'POST apply-hunk', 'POST pull', 'POST push', 'POST stash', 'POST stash/apply', 'POST stash/pop', 'POST stash/drop', 'POST fetch',
  'DELETE remotes', 'POST rebase', 'POST rebase/abort', 'POST merge', 'POST merge/abort', 'POST rebase/continue', 'POST merge/continue',
  'POST integrate/start', 'POST integrate/abort', 'POST integrate/continue', 'POST commit', 'POST branches', 'DELETE branches',
  'PUT branches/rename', 'DELETE remote-branches', 'POST checkout', 'POST worktrees', 'POST worktrees/operations/:operationId/retry',
  'DELETE worktrees',
];

const createApp = (role) => {
  const app = express();
  const routes = [];
  for (const method of ['get', 'post', 'put', 'delete', 'patch']) {
    const add = app[method].bind(app);
    app[method] = (route, ...handlers) => {
      if (handlers.length) routes.push(`${method.toUpperCase()} ${route.replace('/api/git/', '')}`);
      return add(route, ...handlers);
    };
  }
  app.use(express.json(), (_req, _res, next) => (role === 'owner' ? next() : runWithRequestPrincipal({
    id: 'someone', email: 'someone@example.test', displayName: 'someone', role, scope: 'managed', githubAccountId: null,
    policy: { createBranches: true, createWorktrees: true },
    assignments: [{
      projectId: 'project', repositoryPath: repository, publicDirectory: repository, worktreeContainerPath: path.join(root, 'worktrees'),
      branchName: 'main', githubAccountId: null, remoteUrl: null,
    }],
  }, next)));
  registerGitRoutes(app, {
    resolveHelperSelection: async () => ({ providerID: 'opencode', modelID: 'made-up', selectionMode: 'configured' }),
    generateCommitMessage: async () => ({ subject: 'Subject', highlights: [] }),
    generatePullRequestDescription: async () => ({ title: 'Title', body: 'Body' }),
  });
  return { app, routes };
};

beforeEach(async () => {
  root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-reading-routes-')));
  repository = path.join(root, 'repository');
  log = path.join(root, 'commands.log');
  for (const name of Object.keys(process.env)) if (/^(GIT_|XDG_)/.test(name)) vi.stubEnv(name, undefined);
  for (const folder of ['home', 'data', 'repository', 'worktrees', 'bin']) await fs.mkdir(path.join(root, folder));
  vi.stubEnv('HOME', path.join(root, 'home'));
  vi.stubEnv('XDG_DATA_HOME', path.join(root, 'data'));
  vi.stubEnv('GIT_CONFIG_NOSYSTEM', '1');
  await fs.writeFile(path.join(root, 'home', '.gitconfig'), '[user]\n\tname = Test\n\temail = test@example.test\n[init]\n\tdefaultBranch = main\n');
  await git(repository, 'init', '-q');
  const write = (name, text) => fs.writeFile(path.join(repository, name), text);
  await write('image.png', 'one');
  for (const text of ['one', 'two']) {
    await write('a.txt', `${text}\n`);
    await git(repository, 'add', '.');
    await git(repository, 'commit', '-qm', text);
  }
  await git(repository, 'checkout', '-qb', 'side');
  await write('a.txt', 'side\n');
  await git(repository, 'commit', '-qam', 'side');
  await git(root, 'clone', '-q', '--bare', repository, 'origin.git');
  await git(repository, 'checkout', '-q', 'main');
  await write('a.txt', 'main\n');
  await git(repository, 'commit', '-qam', 'main');
  await git(repository, 'remote', 'add', 'origin', path.join(root, 'origin.git'));
  await git(repository, 'fetch', '-q', 'origin');
  await write('a.txt', 'stashed\n');
  await git(repository, 'stash', '-q');
  await write('a.txt', 'changed\n');
  await write('new.txt', 'new\n');
  configureWorktreeBootstrapRuntime({ store: createRecordStore({ directory: path.join(root, 'operations') }) });
  // Records every Git command that the server starts, and whether it may load objects.
  const realGit = path.join((await execFileAsync('git', ['--exec-path'])).stdout.trim(), 'git');
  await fs.writeFile(path.join(root, 'bin', 'git'), `#!/bin/sh\nprintf '%s %s\\n' "\${GIT_NO_LAZY_FETCH-loads}" "$(echo "$*" | tr '\\n' ' ')" >> '${log}'\nexec '${realGit}' "$@"\n`, { mode: 0o755 });
  vi.stubEnv('PATH', `${path.join(root, 'bin')}:${process.env.PATH}`);
  for (const name of ['error', 'warn', 'log']) vi.spyOn(console, name).mockImplementation(() => {});
});

afterEach(async () => {
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
  await fs.rm(root, { recursive: true, force: true });
});

describe('the Git routes that only read', () => {
  it('are all named here', () => {
    expect(createApp('owner').routes.sort()).toEqual([...Object.keys(READS), ...CHANGES].sort());
  });

  it.each(['owner', 'developer'])('start no Git command that may load objects from a remote, for: %s', async (role) => {
    const { app } = createApp(role);
    const query = { directory: repository };
    const started = await request(app).post('/api/git/integrate/start').query(query).send({ plan: { sourceBranch: 'side', targetBranch: 'main' } });
    expect(started.body.kind, started.text).toBe('conflict');
    const values = { STATE: started.body.state, REPOSITORY: repository, ORIGIN: path.join(root, 'origin.git') };
    const loading = [];
    const silent = [];
    for (const [route, inputs] of Object.entries(READS)) {
      const [method, name] = route.split(' ');
      for (const input of inputs) {
        await fs.rm(log, { force: true });
        const body = Object.fromEntries(Object.entries(input).map(([key, value]) => [key, values[value] ?? value]));
        const url = `/api/git/${name.replace(':operationId', 'worktree_unknown')}`;
        const response = await (method === 'GET' ? request(app).get(url).query({ ...query, ...body }) : request(app).post(url).query(query).send(body));
        const commands = (await fs.readFile(log, 'utf8').catch(() => '')).split('\n').filter(Boolean);
        for (const command of commands) if (!command.startsWith('1 ')) loading.push(`${route}: ${command}`);
        if (response.status !== 200 || !commands.length) silent.push(`${route} ${response.status}`);
      }
    }
    expect(loading).toEqual([]);
    // Nothing for Git to do here. Every other request has to get as far as its answer.
    expect(silent).toEqual([
      'GET identities 200', 'GET discover-credentials 200', 'POST commit-message 200', 'POST branch-name 400',
      'GET worktrees/bootstrap-status 200', 'GET worktrees/operations/:operationId 404', 'GET worktrees/operations 200',
    ]);
    await request(app).post('/api/git/integrate/abort').query(query).send({ state: values.STATE });
  }, 60_000);
});
