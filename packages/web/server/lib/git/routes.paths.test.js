import { execFileSync } from 'node:child_process';
import { existsSync, promises, realpathSync } from 'node:fs';
import { lstat, mkdir, mkdtemp, readFile, rename, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import express from 'express';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import request from '../../test-supertest.js';
import { registerGitRoutes } from './routes.js';

// The project is a folder of a larger repository, so "outside" is both the
// rest of that repository and the rest of the disk.
let root;
let repository;
let project;
let app;

const git = (...args) => execFileSync('git', args, { cwd: repository, encoding: 'utf8' });
const inRoot = (...parts) => path.join(root, ...parts);

beforeEach(async () => {
  root = realpathSync(await mkdtemp(path.join(tmpdir(), 'devryan-git-paths-')));
  repository = inRoot('repository');
  project = path.join(repository, 'app');
  for (const [name, folder] of [
    ['HOME', 'home'], ['XDG_CONFIG_HOME', 'config'], ['XDG_DATA_HOME', 'data'],
    ['XDG_CACHE_HOME', 'cache'], ['XDG_STATE_HOME', 'state'],
  ]) {
    await mkdir(inRoot(folder));
    vi.stubEnv(name, inRoot(folder));
  }
  await mkdir(project, { recursive: true });
  await mkdir(inRoot('folder'));
  await writeFile(inRoot('outside.txt'), 'elsewhere\n');
  await writeFile(inRoot('folder', 'inner.txt'), 'elsewhere\n');
  git('init', '-qb', 'main');
  git('config', 'user.name', 'Test');
  git('config', 'user.email', 'test@example.com');
  git('config', 'test.value', 'elsewhere');
  await writeFile(path.join(repository, 'top.txt'), 'elsewhere one\n');
  await writeFile(path.join(project, 'file.txt'), 'one\n');
  await writeFile(path.join(project, 'gone.txt'), 'gone\n');
  await symlink(inRoot('outside.txt'), path.join(project, 'tracked-link'));
  git('add', '.');
  git('commit', '-qm', 'one');
  await writeFile(path.join(repository, 'top.txt'), 'elsewhere two\n');
  await writeFile(path.join(repository, 'new.txt'), 'elsewhere new\n');
  await writeFile(path.join(project, 'file.txt'), 'two\n');
  await rm(path.join(project, 'gone.txt'));
  await symlink(inRoot('outside.txt'), path.join(project, 'link'));
  await symlink(inRoot('folder'), path.join(project, 'folder-link'));
  await symlink('../.git', path.join(project, 'git-link'));
  app = express();
  app.use(express.json());
  registerGitRoutes(app);
  vi.spyOn(console, 'error').mockImplementation(() => {});
  vi.spyOn(console, 'warn').mockImplementation(() => {});
});

afterEach(async () => {
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
  await rm(root, { recursive: true, force: true });
});

const send = (method, url, values, directory = project) => {
  const call = request(app)[method](`/api/git/${url}`);
  return method === 'get' ? call.query({ directory, ...values }) : call.query({ directory }).send(values);
};

const outsideState = async () => [
  ...await Promise.all(['outside.txt', 'folder/inner.txt', 'repository/top.txt', 'repository/new.txt']
    .map((name) => readFile(inRoot(name), 'utf8').catch(() => null))),
  git('diff', '--cached', '--name-only', '--', 'top.txt', 'new.txt'),
  git('log', '--format=', '--name-only', '--', 'top.txt', 'new.txt'),
];

const ROUTES = [
  ['get', 'diff', (file) => ({ path: file })],
  ['get', 'diff', (file) => ({ path: file, staged: 'true' })],
  ['get', 'file-diff', (file) => ({ path: file })],
  ['get', 'log', (file) => ({ file })],
  ['post', 'stage', (file) => ({ path: file })],
  ['post', 'unstage', (file) => ({ path: file })],
  ['post', 'revert', (file) => ({ path: file })],
  ['post', 'apply-hunk', (file) => ({ path: file, action: 'stage', patch: '@@ -1 +1 @@\n-elsewhere one\n+elsewhere two\n' })],
  ['post', 'commit', (file) => ({ message: 'text', files: ['file.txt', file] })],
];

describe('Git paths from requests', () => {
  it.each(ROUTES)('stay inside the project: %s %s (%#)', async (method, url, values) => {
    const before = await outsideState();
    for (const file of [
      '..', '../top.txt', '../new.txt', '../../outside.txt', 'folder/../../top.txt', inRoot('outside.txt'),
      'folder-link/inner.txt', 'git-link/config', '.git/config', 'nested/.GIT/config', '../.git/config',
    ]) {
      const response = await send(method, url, values(file));
      expect(response.status, file).toBe(400);
      expect(JSON.stringify(response.body), file).not.toContain('elsewhere');
    }
    // A name is only a name: pattern characters and links reach nothing else.
    for (const file of [':/', ':(top)top.txt', ':(top)new.txt', ':(top,glob)*.txt', ':!nothing', 'link', 'tracked-link', 'folder-link/']) {
      const response = await send(method, url, values(file));
      expect(JSON.stringify(response.body), file).not.toContain('elsewhere');
    }
    expect(await outsideState()).toEqual(before);
  }, 60_000);

  it('refuses a project folder that is the data of a repository', async () => {
    await symlink(path.join(repository, '.git'), inRoot('git-data'));
    const upper = existsSync(path.join(repository, '.GIT')) ? [path.join(repository, '.GIT')] : [];
    for (const directory of [path.join(repository, '.git'), ...upper, path.join(repository, '.git/refs'), inRoot('git-data')]) {
      for (const [method, url, values] of ROUTES) {
        for (const file of ['config', '../config', 'heads/main', '.']) {
          const response = await send(method, url, values(file), directory);
          expect(response.status, `${url} ${directory} ${file}`).toBe(400);
          expect(JSON.stringify(response.body)).not.toContain('elsewhere');
        }
      }
    }
    expect(git('config', 'test.value').trim()).toBe('elsewhere');
  }, 60_000);

  it('works in a linked worktree', async () => {
    const worktree = inRoot('linked');
    git('worktree', 'add', '-q', '-b', 'linked', worktree);
    await writeFile(path.join(worktree, 'app/file.txt'), 'two\n');
    for (const [directory, file] of [[worktree, 'app/file.txt'], [path.join(worktree, 'app'), 'file.txt']]) {
      expect((await send('get', 'file-diff', { path: file }, directory).expect(200)).body).toMatchObject({ original: 'one\n', modified: 'two\n' });
      await send('post', 'stage', { path: file }, directory).expect(200);
    }
    expect((await send('get', 'file-diff', { path: '.git' }, worktree)).status).toBe(400);
  });

  it('refuses a selected file that leads out of the project for a commit message', async () => {
    await symlink(inRoot('folder'), path.join(repository, 'folder-link'));
    // After 1.5 s the route goes on with the file names alone, which a busy machine reaches before the refusal.
    const later = globalThis.setTimeout;
    vi.spyOn(globalThis, 'setTimeout').mockImplementation((run, ms, ...rest) => (ms === 1_500 ? undefined : later(run, ms, ...rest)));
    const response = await send('post', 'commit-message/draft', { selectedFiles: ['folder-link/inner.txt'] }, repository);
    expect(response.status).toBe(400);
  });

  it('shows and restores files of a project inside a larger repository', async () => {
    expect((await send('get', 'file-diff', { path: 'file.txt' }).expect(200)).body).toMatchObject({ original: 'one\n', modified: 'two\n' });
    expect((await send('get', 'file-diff', { path: 'gone.txt' }).expect(200)).body).toMatchObject({ original: 'gone\n', modified: '' });
    expect((await send('get', 'file-diff', { path: 'link' }).expect(200)).body).toMatchObject({ original: '', modified: inRoot('outside.txt') });
    expect((await send('get', 'diff', { path: path.join(project, 'file.txt') }).expect(200)).body.diff).toContain('+two');
    expect((await send('get', 'log', { file: 'gone.txt' }).expect(200)).body.total).toBe(1);
    await send('post', 'stage', { path: 'gone.txt' }).expect(200);
    await send('post', 'unstage', { path: 'gone.txt' }).expect(200);
    await send('post', 'revert', { path: 'gone.txt' }).expect(200);
    expect(await readFile(path.join(project, 'gone.txt'), 'utf8')).toBe('gone\n');
    await send('post', 'revert', { path: 'link' }).expect(200);
    await expect(lstat(path.join(project, 'link'))).rejects.toThrow('ENOENT');
  });

  it('works with a deleted file whose folder is gone', async () => {
    await mkdir(path.join(project, 'deep/er'), { recursive: true });
    await writeFile(path.join(project, 'deep/er/file.txt'), 'deep\n');
    git('add', 'app/deep');
    git('commit', '-qm', 'deep');
    await rm(path.join(project, 'deep'), { recursive: true });
    expect((await send('get', 'file-diff', { path: 'deep/er/file.txt' }).expect(200)).body.original).toBe('deep\n');
    await send('post', 'stage', { path: 'deep/er/file.txt' }).expect(200);
    expect(git('diff', '--cached', '--name-only').trim()).toBe('app/deep/er/file.txt');
  });

  it('stages and commits a file by its exact name', async () => {
    git('checkout', '--', '.');
    for (const name of [':!z', ':(top)y', '*.txt']) await writeFile(path.join(repository, name), 'text\n');
    await send('post', 'stage', { path: ':(top)y' }, repository).expect(200);
    expect(git('diff', '--cached', '--name-only').trim()).toBe(':(top)y');
    await send('post', 'unstage', { path: ':(top)y' }, repository).expect(200);
    await send('post', 'commit', { message: 'one name', files: [':!z', '*.txt'] }, repository).expect(200);
    expect(git('show', '--format=', '--name-only').trim().split('\n').sort()).toEqual(['*.txt', ':!z']);
  });

  it.each(['.', './', 'sub/..', '/'])('never reverts the whole project: %s', async (file) => {
    const response = await send('post', 'revert', { path: file === '/' ? repository : file }, repository);
    expect(response.status).toBe(400);
    expect(await readFile(path.join(project, 'file.txt'), 'utf8')).toBe('two\n');
  });

  it('keeps files when Git cannot clean them, and a repository inside the project', async () => {
    const nested = path.join(repository, 'nested');
    await mkdir(nested);
    execFileSync('git', ['init', '-q'], { cwd: nested });
    await writeFile(path.join(nested, 'work.txt'), 'work\n');
    await send('post', 'revert', { path: 'nested' }, repository);
    expect(existsSync(path.join(nested, 'work.txt'))).toBe(true);
    await writeFile(path.join(repository, '.git/index'), 'not an index');
    for (const file of ['nested', 'app', 'new.txt']) {
      expect((await send('post', 'revert', { path: file }, repository)).status).toBe(500);
    }
    expect(existsSync(path.join(nested, '.git'))).toBe(true);
    expect(existsSync(path.join(nested, 'work.txt'))).toBe(true);
    expect(existsSync(path.join(project, 'file.txt'))).toBe(true);
    expect(existsSync(path.join(repository, 'new.txt'))).toBe(true);
  });

  it('switches to a branch and never restores a file instead', async () => {
    git('branch', 'next');
    for (const branch of ['.', 'file.txt', 'app']) {
      expect((await send('post', 'checkout', { branch })).status).not.toBe(200);
    }
    expect(await readFile(path.join(project, 'file.txt'), 'utf8')).toBe('two\n');
    await send('post', 'checkout', { branch: 'next' }).expect(200);
    expect(git('branch', '--show-current').trim()).toBe('next');
  });

  it('does not read a file whose folder became a link after the check', async () => {
    const folder = path.join(project, 'swapped');
    await mkdir(folder);
    await writeFile(path.join(folder, 'inner.txt'), 'mine\n');
    expect((await send('get', 'file-diff', { path: 'swapped/inner.txt' })).body).toMatchObject({ modified: 'mine\n' });
    const { lstat: original } = promises;
    const spy = vi.spyOn(promises, 'lstat').mockImplementation(async (file, ...rest) => {
      const stats = await original(file, ...rest);
      if (file === path.join(folder, 'inner.txt')) {
        spy.mockRestore();
        await rename(folder, path.join(project, 'before'));
        await symlink(inRoot('folder'), folder);
      }
      return stats;
    });
    const response = await send('get', 'file-diff', { path: 'swapped/inner.txt' });
    expect(await readFile(path.join(folder, 'inner.txt'), 'utf8')).toBe('elsewhere\n');
    expect(response.status).toBeGreaterThanOrEqual(400);
    expect(response.text).not.toContain('elsewhere');
  });

  it('counts a new link as the one line that Git stores', async () => {
    await writeFile(inRoot('outside.txt'), 'elsewhere\n'.repeat(7));
    const { body } = await send('get', 'status', {}, repository);
    expect(body.diffStats['app/link']).toMatchObject({ insertions: 1, deletions: 0 });
  });
});
