import { execFile } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import express from 'express';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import request from '../../test-supertest.js';
import { runWithRequestPrincipal } from '../multi-user/request-context.js';
import { computeIntegratePlan } from './integrate.js';
import { registerGitRoutes } from './routes.js';
import {
  canonicalizeWorktreeState, checkoutBranch, countStashFiles, getBackgroundStatus, getBranches, getCommitFiles, getConflictDetails, getDiff, getFileDiff,
  getLog, getRangeDiff, getStatus,
} from './service.js';

const execFileAsync = promisify(execFile);
const git = async (directory, ...args) => (await execFileAsync('git', args, { cwd: directory })).stdout.trim();

let root;
let log;
let source;
let repository;

const developer = () => ({
  id: 'someone', email: 'someone@example.test', displayName: 'someone', role: 'developer', scope: 'managed', githubAccountId: null,
  policy: { createBranches: true },
  assignments: [{
    projectId: 'project', repositoryPath: repository, publicDirectory: repository, worktreeContainerPath: path.join(root, 'worktrees'),
    branchName: 'main', githubAccountId: null, remoteUrl: null,
  }],
});
const started = async () => [...new Set((await fs.readFile(log, 'utf8').catch(() => '')).split('\n').filter(Boolean))];
const program = async (name) => {
  const file = path.join(root, name);
  await fs.writeFile(file, `#!/bin/sh\necho '${name}' >> '${log}'\nexit 1\n`, { mode: 0o755 });
  return file;
};

beforeEach(async () => {
  root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-partial-clone-')));
  log = path.join(root, 'programs.log');
  source = path.join(root, 'source');
  repository = path.join(root, 'repository');
  for (const name of Object.keys(process.env)) if (/^(GIT_|XDG_)/.test(name)) vi.stubEnv(name, undefined);
  for (const folder of ['home', 'source']) await fs.mkdir(path.join(root, folder));
  vi.stubEnv('HOME', path.join(root, 'home'));
  vi.stubEnv('GIT_CONFIG_NOSYSTEM', '1');
  await fs.writeFile(path.join(root, 'home', '.gitconfig'), '[user]\n\tname = Test\n\temail = test@example.test\n[init]\n\tdefaultBranch = main\n[protocol "file"]\n\tallow = always\n');
  await git(source, 'init', '-q');
  await git(source, 'config', 'uploadpack.allowFilter', 'true');
  await git(source, 'config', 'uploadpack.allowAnySHA1InWant', 'true');
  for (const text of ['one', 'two', 'three']) {
    await fs.writeFile(path.join(source, 'a.txt'), `${text}\n`);
    await git(source, 'add', '.');
    await git(source, 'commit', '-qm', text);
  }
  await git(source, 'branch', 'old', 'HEAD~2');
  await git(source, 'checkout', '-qb', 'side', 'HEAD~1');
  await fs.writeFile(path.join(source, 'a.txt'), 'side\n');
  await git(source, 'commit', '-qam', 'side');
  await git(source, 'checkout', '-q', 'main');
  // The clone has the files of its own checkout and no earlier ones.
  await git(root, 'clone', '-q', '--filter=blob:none', `file://${source}`, repository);
  await git(repository, 'branch', '-q', 'side', 'origin/side');
  vi.spyOn(console, 'error').mockImplementation(() => {});
});

afterEach(async () => {
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
  await fs.rm(root, { recursive: true, force: true });
});

const NEEDS_EARLIER_FILES = [
  ['the diff of a range', () => getRangeDiff(repository, { base: 'main~1', head: 'main' })],
  ['the log', () => getLog(repository)],
  ['the files of a commit', () => getCommitFiles(repository, 'HEAD')],
  ['the plan to move commits', () => computeIntegratePlan(repository, { sourceBranch: 'side', targetBranch: 'main' })],
];
const NEEDS_CURRENT_FILES = [
  ['the diff', () => getDiff(repository)],
  ['both sides of a file', () => getFileDiff(repository, { path: 'a.txt' })],
  ['the details of a conflict', () => getConflictDetails(repository)],
];
const NEEDS_NONE = [
  ['the status', () => getStatus(repository)],
  ['the light status', () => getStatus(repository, { mode: 'light' })],
  ['the background status', () => getBackgroundStatus(repository)],
  ['the branches', () => getBranches(repository)],
  ['the files of a stash', () => countStashFiles(repository, ['main'])],
];
const removeCurrentFile = async () => {
  await git(repository, 'repack', '-adq');
  const missing = await git(repository, 'rev-parse', 'HEAD:a.txt');
  const packs = path.join(repository, '.git/objects/pack');
  const kept = path.join(root, 'kept');
  await fs.rename(packs, kept);
  await fs.mkdir(packs);
  for (const name of (await fs.readdir(kept)).filter((entry) => entry.endsWith('.pack'))) {
    await execFileAsync('sh', ['-c', `git unpack-objects -q < '${path.join(kept, name)}'`], { cwd: repository });
  }
  await fs.rm(path.join(repository, '.git/objects', missing.slice(0, 2), missing.slice(2)));
};

describe.each([
  ['the owner', (operation) => operation()],
  ['a developer', (operation) => runWithRequestPrincipal(developer(), operation)],
])('a partial clone, for %s', (_, as) => {
  it.each(['uploadpack', 'ext', 'sshCommand', 'gitProxy'])('is read without starting its remote: %s', async (kind) => {
    await removeCurrentFile();
    await fs.writeFile(path.join(repository, 'a.txt'), 'four\n');
    const file = await program(kind);
    const address = { uploadpack: source, ext: `ext::${file}`, sshCommand: 'ssh://example.test/x', gitProxy: 'git://example.test/x' }[kind];
    await git(repository, 'config', 'remote.origin.url', address);
    if (kind === 'uploadpack') await git(repository, 'config', 'remote.origin.uploadpack', file);
    if (kind === 'ext') await git(repository, 'config', 'protocol.ext.allow', 'always');
    if (kind === 'sshCommand') await git(repository, 'config', 'core.sshCommand', file);
    if (kind === 'gitProxy') await git(repository, 'config', 'core.gitProxy', file);
    for (const [name, read] of [...NEEDS_EARLIER_FILES, ...NEEDS_CURRENT_FILES]) {
      await expect(as(read), name).rejects.toMatchObject({ code: 'GIT_PARTIAL_CLONE', statusCode: 409 });
    }
    for (const [, read] of NEEDS_NONE) await as(read);
    expect(await started()).toEqual([]);
  }, 60_000);

  it('says in plain words what is missing, and shows what is there', async () => {
    const app = express();
    app.use(express.json(), (_req, _res, next) => as(next));
    registerGitRoutes(app);
    for (const [url, values] of [['commit-files', { hash: 'HEAD' }], ['log', {}]]) {
      const { status, body } = await request(app).get(`/api/git/${url}`).query({ directory: repository, ...values });
      expect({ status, error: body.error }).toEqual({ status: 409, error: expect.stringMatching(/^This is a partial clone.*in a terminal/) });
      expect(body.error).not.toMatch(/fatal|[0-9a-f]{40}/);
    }
    const pullRequest = await request(app).post('/api/git/pr-description').query({ directory: repository }).send({ base: 'main~1', head: 'main', prompt: 'x' });
    expect(pullRequest.body).toMatchObject({ code: 'GIT_PARTIAL_CLONE' });

    await fs.writeFile(path.join(repository, 'a.txt'), 'four\n');
    expect(await as(() => getDiff(repository))).toContain('+four');

    // Git loads the rest in a terminal, and DevRyan then shows it.
    await git(repository, 'log', '--shortstat');
    expect((await as(() => getCommitFiles(repository, 'HEAD'))).files).toMatchObject([{ path: 'a.txt', insertions: 1, deletions: 1 }]);
  });

  it('still loads what a command that changes files needs', async () => {
    await as(() => checkoutBranch(repository, 'old'));
    expect(await fs.readFile(path.join(repository, 'a.txt'), 'utf8')).toBe('one\n');
  });
});

it('does not take a damaged repository for a partial clone', async () => {
  await git(repository, 'log', '--shortstat');
  await git(repository, 'config', '--unset', 'remote.origin.promisor');
  await git(repository, 'config', '--unset', 'remote.origin.partialclonefilter');
  await git(repository, 'config', '--unset', 'extensions.partialClone').catch(() => {});
  await fs.rm(path.join(repository, '.git/objects/pack'), { recursive: true });
  await expect(getCommitFiles(repository, 'HEAD')).rejects.not.toMatchObject({ code: 'GIT_PARTIAL_CLONE' });
});

it('lists branches and the state of the work tree without starting the remote', async () => {
  await git(repository, 'checkout', '-qb', 'gone');
  await git(repository, 'commit', '-q', '--allow-empty', '-m', 'gone');
  const tip = await git(repository, 'rev-parse', 'HEAD');
  await git(repository, 'checkout', '-q', 'main');
  await fs.rm(path.join(repository, '.git', 'objects', tip.slice(0, 2), tip.slice(2)));
  await git(repository, 'config', 'remote.origin.uploadpack', await program('uploadpack'));
  // Git leaves out a branch whose commit is missing; a partial clone has every commit.
  expect((await getBranches(repository)).all).toEqual(expect.arrayContaining(['main', 'side']));
  expect((await runWithRequestPrincipal(developer(), () => getBranches(repository))).current).toBe('main');
  expect(await canonicalizeWorktreeState(repository)).toMatchObject({ branch: 'main', headState: 'branch' });
  expect(await started()).toEqual([]);
});
