import { execFile, spawn } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import express from 'express';
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';

import { gitReadEnv } from '@devryan/harness-runtime';
import request from '../../test-supertest.js';
import { registerFsRoutes } from '../fs/routes.js';
import { createFsSearchRuntime } from '../fs/search.js';
import { ledgerProcessEnv } from '../harness/ledger-environment.js';
import { runWithRequestPrincipal } from '../multi-user/request-context.js';
import { registerGitRoutes } from './routes.js';
import {
  buildGitEnv, countStashFiles, getBackgroundStatus, getBranches, getCommitFiles, getConflictDetails, getDiff, getFileDiff,
  getLog, getRangeDiff, getRemotes, getStatus, getWorktrees, listStashes, stageFile,
} from './service.js';

const execFileAsync = promisify(execFile);
const git = async (directory, ...args) => (await execFileAsync('git', args, { cwd: directory })).stdout.trim();

let root;
let log;
let directory;

const program = async (label, body = 'exit 0') => {
  const file = path.join(root, 'programs', label);
  await fs.mkdir(path.dirname(file), { recursive: true });
  await fs.writeFile(file, `#!/bin/sh\necho '${label}' >> '${log}'\n${body}\n`, { mode: 0o755 });
  return file;
};
const started = async () => [...new Set((await fs.readFile(log, 'utf8').catch(() => '')).split('\n').filter(Boolean))].sort();

// A submodule, or the repository itself, whose configuration names a program
// for every setting that a read-only command looks at.
const configurePrograms = async (target, prefix) => {
  await git(target, 'config', 'diff.external', await program(`${prefix}external-diff`));
  await git(target, 'config', 'diff.driver.command', await program(`${prefix}diff-driver`));
  await git(target, 'config', 'diff.converted.textconv', await program(`${prefix}textconv`, 'cat "$1"'));
  await git(target, 'config', 'filter.recorded.clean', await program(`${prefix}clean`, 'cat'));
  await git(target, 'config', 'gpg.program', await program(`${prefix}gpg`));
  await git(target, 'config', 'log.showSignature', 'true');
  await git(target, 'config', 'diff.submodule', 'diff');
  // The name holds what Git's quoting of settings has to survive.
  const name = "hook.it's=configured";
  await git(target, 'config', `${name}.command`, await program(`${prefix}configured-hook`));
  await git(target, 'config', `${name}.event`, 'post-index-change');
  const hooks = path.join(root, 'programs', `${prefix}hooks`);
  await program(`${prefix}hooks/post-index-change`);
  await git(target, 'config', 'core.hooksPath', hooks);
  // Last: Git starts it for the commands above too.
  await git(target, 'config', 'core.fsmonitor', await program(`${prefix}fsmonitor`, 'exit 1'));
};

const signHead = async () => {
  const [headers, message] = (await execFileAsync('git', ['cat-file', 'commit', 'HEAD'], { cwd: directory })).stdout.split(/\n\n([^]*)/);
  const file = path.join(root, 'signed-commit');
  await fs.writeFile(file, `${headers}\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n made-up\n -----END PGP SIGNATURE-----\n\n${message}`);
  await git(directory, 'update-ref', 'HEAD', await git(directory, 'hash-object', '-t', 'commit', '-w', file));
};

// One repository for all: a read changes nothing in it, and the tests that do come last.
beforeAll(async () => {
  root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-read-programs-')));
  log = path.join(root, 'programs.log');
  directory = path.join(root, 'repository');
  const home = path.join(root, 'home');
  await fs.mkdir(home);
  for (const name of Object.keys(process.env)) if (/^(GIT_|XDG_)/.test(name)) vi.stubEnv(name, undefined);
  vi.stubEnv('HOME', home);
  vi.stubEnv('GIT_CONFIG_NOSYSTEM', '1');
  vi.stubEnv('DEVRYAN_DATA_DIR', path.join(root, 'data'));
  await fs.writeFile(path.join(home, '.gitconfig'), '[user]\n\tname = Test\n\temail = test@example.test\n[init]\n\tdefaultBranch = main\n[protocol "file"]\n\tallow = always\n');

  const library = path.join(root, 'library');
  await fs.mkdir(library);
  await git(library, 'init', '-q');
  await fs.writeFile(path.join(library, 'inner.txt'), 'base\n');
  await git(library, 'add', '.');
  await git(library, 'commit', '-qm', 'library');

  await fs.mkdir(directory);
  await git(directory, 'init', '-q');
  await fs.writeFile(path.join(directory, '.gitattributes'),
    'driver.txt diff=driver\nconverted.txt diff=converted\nfiltered.txt filter=recorded\n');
  for (const name of ['driver.txt', 'converted.txt', 'filtered.txt', 'plain.txt', 'same.txt']) {
    await fs.writeFile(path.join(directory, name), 'base\n');
  }
  await fs.writeFile(path.join(directory, 'image.png'), 'not really an image');
  await git(directory, 'add', '.');
  await git(directory, 'commit', '-qm', 'base');
  await git(directory, 'branch', 'base');
  await git(directory, 'submodule', '--quiet', 'add', library, 'module');
  for (const name of ['driver.txt', 'converted.txt', 'plain.txt']) await fs.writeFile(path.join(directory, name), 'second\n');
  await git(directory, 'commit', '-qam', 'second');
  await signHead();
  await fs.writeFile(path.join(directory, 'plain.txt'), 'stashed\n');
  await git(directory, 'stash', 'push', '-q');

  // Staged, changed, untracked, and touched without a change.
  await fs.writeFile(path.join(directory, 'plain.txt'), 'staged\n');
  await git(directory, 'add', 'plain.txt');
  for (const name of ['driver.txt', 'converted.txt', 'filtered.txt', 'image.png', path.join('module', 'inner.txt')]) {
    await fs.writeFile(path.join(directory, name), 'changed\n');
  }
  await fs.writeFile(path.join(directory, 'new.txt'), 'new\n');
  const later = new Date(Date.now() + 5_000);
  await fs.utimes(path.join(directory, 'same.txt'), later, later);

  await configurePrograms(path.join(directory, 'module'), 'module-');
  await configurePrograms(directory, '');
}, 60_000);

beforeEach(() => fs.rm(log, { force: true }));

afterAll(async () => {
  vi.unstubAllEnvs();
  await fs.rm(root, { recursive: true, force: true });
});

const app = () => {
  const server = express();
  registerFsRoutes(server, {
    os, path, fsPromises: fs, spawn,
    crypto: { randomUUID: () => 'read-programs-job' },
    normalizeDirectoryPath: (value) => value,
    resolveProjectDirectory: async () => ({ directory }),
    buildAugmentedPath: (value) => value,
    resolveGitBinaryForSpawn: () => 'git',
    devryanUserConfigRoot: path.join(root, 'config'),
  });
  registerGitRoutes(server);
  return server;
};

const managed = () => ({
  id: 'managed-principal', email: 'managed-user@example.test', displayName: 'managed-user', role: 'admin', scope: 'managed',
  githubAccountId: null,
  assignments: [{
    projectId: 'project-1', repositoryPath: directory, publicDirectory: directory, worktreeContainerPath: path.join(root, 'worktrees'),
    branchName: 'main', githubAccountId: null, remoteUrl: null,
  }],
});

// What each read gives to show it read something, and whether it compares
// file contents, for which Git needs the repository's clean filters.
const READS = [
  ['the full status', () => getStatus(directory), (result) => expect(result.files.map((file) => file.path)).toContain('new.txt'), true],
  ['the light status', () => getStatus(directory, { mode: 'light' }), (result) => expect(result.isClean).toBe(false), false],
  ['the background status', () => getBackgroundStatus(directory), (result) => expect(result.isClean).toBe(false), true],
  ['the diff of the work tree', () => getDiff(directory), (result) => expect(result).toContain('+changed'), true],
  ['the diff of a file', () => getDiff(directory, { path: 'converted.txt' }), (result) => expect(result).toContain('+changed'), false],
  ['the diff of the index', () => getDiff(directory, { staged: true }), (result) => expect(result).toContain('+staged'), false],
  ['the diff of an untracked file', () => getDiff(directory, { path: 'new.txt' }), (result) => expect(result).toContain('+new'), false],
  ['the diff of a range', () => getRangeDiff(directory, { base: 'base', head: 'main' }), (result) => expect(result).toContain('+second'), false],
  ['both sides of a file', () => getFileDiff(directory, { path: 'driver.txt' }), (result) => expect(result).toMatchObject({ original: 'second\n', modified: 'changed\n' }), false],
  ['both sides of an untracked file', () => getFileDiff(directory, { path: 'new.txt' }), (result) => expect(result.modified).toBe('new\n'), false],
  ['both sides of an image', () => getFileDiff(directory, { path: 'image.png' }), (result) => expect(result.original).toMatch(/^data:image/), false],
  ['the details of a conflict', () => getConflictDetails(directory), (result) => expect(result.diff).toContain('+changed'), true],
  ['the log', () => getLog(directory), (result) => expect(result.all.map((entry) => entry.message)).toContain('second'), false],
  ['the files of a commit', () => getCommitFiles(directory, 'HEAD'), (result) => expect(result.files.length).toBeGreaterThan(2), false],
  ['the stashes', () => listStashes(directory), (result) => expect(result).toHaveLength(1), false],
  ['the files of a stash', () => countStashFiles(directory, ['stash@{0}']), (result) => expect(result).toEqual({ 'stash@{0}': 1 }), false],
  ['the branches', () => getBranches(directory), (result) => expect(result.all).toContain('base'), false],
  ['the remotes', () => getRemotes(directory), (result) => expect(result).toEqual([]), false],
  ['the worktrees', () => getWorktrees(directory), (result) => expect(result).toHaveLength(1), false],
  ['a listed directory', async () => (await request(app()).get('/api/fs/list').query({ path: directory, respectGitignore: 'true' }).expect(200)).body,
    (result) => expect(JSON.stringify(result)).toContain('new.txt'), false],
  ['a file search', () => createFsSearchRuntime({ fsPromises: fs, path, spawn, resolveGitBinaryForSpawn: () => 'git' })
    .searchFilesystemFiles(directory, { limit: 10, query: 'new', includeHidden: false, respectGitignore: true }),
  (result) => expect(JSON.stringify(result)).toContain('new.txt'), false],
];

describe.skipIf(process.platform === 'win32')('programs a repository names', () => {
  describe.each([
    ['the owner', (operation) => operation()],
    ['a managed user', (operation) => runWithRequestPrincipal(managed(), operation)],
  ])('for %s', (_, asUser) => {
    it.each(READS)('are not started by %s, except clean filters', async (_name, read, check, comparesContents) => {
      const result = await asUser(read);
      const programs = await started();

      check(result);
      expect(programs.filter((label) => !(comparesContents && /^(module-)?clean$/.test(label)))).toEqual([]);
    });
  });

  it('keep the settings the host passes to Git for a read', async () => {
    vi.stubEnv('GIT_CONFIG_PARAMETERS', "'core.quotePath=false'");

    const env = await buildGitEnv(directory, { read: true });
    vi.stubEnv('GIT_CONFIG_PARAMETERS', undefined);

    const read = async (key) => (await execFileAsync('git', ['config', '--get', key], { cwd: directory, env })).stdout.trim();
    expect(await read('core.quotePath')).toBe('false');
    expect(await read("hook.it's=configured.enabled")).toBe('false');
    expect(await read('core.hooksPath')).toBe('/dev/null');
  });

  it('are not started for a hook configured since the hooks were listed, by a Git that has a switch for its event', async () => {
    const [, major, minor] = /(\d+)\.(\d+)/.exec(await git(directory, '--version'));
    const hasSwitch = Number(major) > 2 || Number(minor) > 54;
    const later = new Date(Date.now() + 7_000);
    await fs.utimes(path.join(directory, 'same.txt'), later, later);

    await execFileAsync('git', ['diff', '--stat'], { cwd: directory, env: gitReadEnv(process.env) });

    expect((await started()).includes('configured-hook')).toBe(!hasSwitch);
  });

  it.each([['the owner', false], ['managed users', true]])('are not started by the Git of the file history for %s', async (_, isManaged) => {
    const env = ledgerProcessEnv(isManaged);
    await execFileAsync('git', ['ls-files', '--cached', '--others', '--exclude-standard'], { cwd: directory, env });
    await execFileAsync('git', ['check-ignore', '--', 'new.txt'], { cwd: directory, env }).catch((error) => expect(error.code).toBe(1));

    expect(await started()).toEqual([]);
  });

  it('are started by a change the user asks for', async () => {
    await stageFile(directory, 'filtered.txt');

    expect(await started()).toEqual(expect.arrayContaining(['clean', 'configured-hook', 'fsmonitor', 'hooks/post-index-change']));
  });

  it('keep a file unchanged that a filter from the user\'s own configuration stores elsewhere', async () => {
    // A stand-in for Git LFS, set up as `git lfs install` does it.
    const store = path.join(root, 'store');
    const clean = await program('store-clean', `cat > '${store}'; echo "pointer $(git hash-object '${store}')"`);
    const smudge = await program('store-smudge', `cat > /dev/null; cat '${store}'`);
    await fs.appendFile(path.join(root, 'home', '.gitconfig'),
      `[filter "store"]\n\tclean = '${clean}'\n\tsmudge = '${smudge}'\n\trequired = true\n`);
    await fs.appendFile(path.join(directory, '.gitattributes'), '*.bin filter=store diff=store merge=store -text\n');
    const file = path.join(directory, 'large.bin');
    await fs.writeFile(file, 'large\n');
    await git(directory, 'add', 'large.bin');
    await git(directory, 'commit', '-qm', 'large', 'large.bin');
    expect(await git(directory, 'cat-file', 'blob', 'HEAD:large.bin')).toMatch(/^pointer /);
    const status = async () => (await getStatus(directory)).files.map((entry) => entry.path);
    const later = new Date(Date.now() + 9_000);
    await fs.utimes(file, later, later);

    expect(await status()).not.toContain('large.bin');
    expect(await getDiff(directory, { path: 'large.bin' })).toBe('');
    await fs.writeFile(file, 'larger\n');
    expect(await status()).toContain('large.bin');
    expect(await getDiff(directory, { path: 'large.bin' })).toMatch(/-pointer .*\n\+pointer /);
  });
});
