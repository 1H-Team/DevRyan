import { execFile } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import express from 'express';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import request from '../../test-supertest.js';
import { runWithRequestPrincipal } from '../multi-user/request-context.js';
import { getIntegrateConflictDetails, integrateCommits } from './integrate.js';
import { registerGitRoutes } from './routes.js';
import {
  getCommitFiles, getConflictDetails, getDiff, getFileDiff, getLog, getRangeDiff, getStatus, stageFile,
} from './service.js';

const execFileAsync = promisify(execFile);
const git = async (directory, ...args) => (await execFileAsync('git', args, { cwd: directory })).stdout.trim();

let root;
let repository;
let project;

const principal = (role, assigned = project) => ({
  id: 'someone', email: 'someone@example.test', displayName: 'someone', role, scope: 'managed', githubAccountId: null,
  assignments: [{
    projectId: 'project', repositoryPath: assigned, publicDirectory: assigned, worktreeContainerPath: path.join(root, 'worktrees'),
    branchName: 'main', githubAccountId: null, remoteUrl: null,
  }],
});
const as = (role, operation, assigned) => (role === 'owner' ? operation() : runWithRequestPrincipal(principal(role, assigned), operation));
const write = async (file, text) => {
  await fs.mkdir(path.dirname(path.join(repository, file)), { recursive: true });
  await fs.writeFile(path.join(repository, file), text);
};

beforeEach(async () => {
  root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-project-repository-')));
  repository = path.join(root, 'repository');
  project = path.join(repository, 'app');
  for (const name of Object.keys(process.env)) if (/^(GIT_|XDG_)/.test(name)) vi.stubEnv(name, undefined);
  for (const folder of ['home', 'worktrees', 'repository']) await fs.mkdir(path.join(root, folder));
  vi.stubEnv('HOME', path.join(root, 'home'));
  vi.stubEnv('GIT_CONFIG_NOSYSTEM', '1');
  await fs.writeFile(path.join(root, 'home', '.gitconfig'), '[user]\n\tname = Test\n\temail = test@example.test\n[init]\n\tdefaultBranch = main\n');
  await git(repository, 'init', '-q');
  await write('app/mine.txt', 'mine one\n');
  await write('other/theirs.txt', 'theirs one\n');
  await git(repository, 'add', '.');
  await git(repository, 'commit', '-qm', 'both');
  vi.spyOn(console, 'error').mockImplementation(() => {});
});

afterEach(async () => {
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
  await fs.rm(root, { recursive: true, force: true });
});

describe.each([['developer', false], ['senior_developer', false], ['admin', true], ['owner', true]])('a project in a folder of a repository, for: %s', (role, whole) => {
  const check = (value, mine = 'mine') => {
    const text = typeof value === 'string' ? value : JSON.stringify(value);
    expect(text).toContain(mine);
    expect(text.includes('theirs')).toBe(whole);
  };

  it('shows the changes, commits and history of the project', async () => {
    await write('app/mine.txt', 'mine two\n');
    await git(repository, 'commit', '-qam', 'mine only');
    await write('other/theirs.txt', 'theirs two\n');
    await git(repository, 'commit', '-qam', 'theirs only');
    await write('app/mine.txt', 'mine three\n');
    await write('other/theirs.txt', 'theirs three\n');
    await git(repository, 'commit', '-qam', 'both again');
    await write('app/mine.txt', 'mine four\n');
    await write('other/theirs.txt', 'theirs four\n');

    check(await as(role, () => getDiff(project)));
    check(await as(role, () => getRangeDiff(project, { base: 'HEAD~3', head: 'HEAD' })));
    check(await as(role, () => getCommitFiles(project, 'HEAD')));
    check(await as(role, () => getLog(project)));
    expect((await as(role, () => getLog(project))).total).toBe(whole ? 4 : 3);
    check(await as(role, () => getConflictDetails(project)));
    await git(repository, 'add', '.');
    check(await as(role, () => getDiff(project, { staged: true })));
    // Everybody gets the same answer for a path, and none for the status of a folder.
    expect(await as(role, () => getDiff(project, { path: 'mine.txt', staged: true }))).toContain('+mine four');
    await expect(as(role, () => getStatus(project))).rejects.toMatchObject({ code: 'GIT_REPOSITORY_CONTEXT_MISMATCH' });
  });

  it('shows the conflicts of a merge in the project', async () => {
    await git(repository, 'checkout', '-qb', 'side');
    await write('app/mine.txt', 'mine side\n');
    await write('other/theirs.txt', 'theirs side\n');
    await git(repository, 'commit', '-qam', 'side');
    await git(repository, 'checkout', '-q', 'main');
    await write('app/mine.txt', 'mine main\n');
    await write('other/theirs.txt', 'theirs main\n');
    await git(repository, 'commit', '-qam', 'main');
    await git(repository, 'merge', '-q', 'side').catch(() => {});

    const details = await as(role, () => getConflictDetails(project));
    check(details);
    expect(details.headInfo).toContain("Merge branch 'side'");
    await git(repository, 'merge', '--abort');

    const integrated = await as(role, () => integrateCommits(project, { sourceBranch: 'side', targetBranch: 'main' }));
    expect(integrated.kind).toBe('conflict');
    check(integrated.details);
    check(await as(role, () => getIntegrateConflictDetails(project, integrated.state)));
  });

  it('describes a pull request from the project', async () => {
    await git(repository, 'checkout', '-qb', 'side');
    await write('app/mine.txt', 'mine side\n');
    await write('other/theirs.txt', 'theirs side\n');
    await git(repository, 'commit', '-qam', 'side');
    const prompts = [];
    const app = express();
    app.use(express.json(), (_req, _res, next) => as(role, next));
    registerGitRoutes(app, {
      resolveHelperSelection: async () => ({ providerID: 'opencode', modelID: 'made-up', selectionMode: 'configured' }),
      generatePullRequestDescription: async ({ prompt }) => { prompts.push(prompt); return { title: 'Title', body: 'Body' }; },
    });
    const response = await request(app).post('/api/git/pr-description').query({ directory: project })
      .send({ base: 'main', head: 'side', prompt: 'Describe it' });
    expect(prompts, response.text).toHaveLength(1);
    check(prompts[0]);
  });
});

it('keeps the whole history for a project that is a whole repository', async () => {
  await git(repository, 'commit', '--allow-empty', '-qm', 'an empty commit');
  const log = await as('developer', () => getLog(repository), repository);
  expect(log.all.map((entry) => entry.message)).toEqual(['an empty commit', 'both']);
});

describe('the repository of a folder', () => {
  let elsewhere;
  beforeEach(async () => {
    elsewhere = path.join(root, 'elsewhere');
    await fs.mkdir(elsewhere);
    await git(elsewhere, 'init', '-q');
    await fs.writeFile(path.join(elsewhere, 'theirs.txt'), 'theirs one\n');
    await git(elsewhere, 'add', '.');
    await git(elsewhere, 'commit', '-qm', 'theirs');
  });

  const reads = (directory) => [
    () => getFileDiff(directory, { path: 'theirs.txt' }), () => getDiff(directory, { path: '.' }), () => getLog(directory),
    () => getCommitFiles(directory, 'HEAD'), () => getConflictDetails(directory), () => stageFile(directory, 'theirs.txt'),
  ];
  const expectRefused = async (directory) => {
    for (const read of reads(directory)) {
      await expect(as('developer', read, repository)).rejects.toMatchObject({ code: 'GIT_REPOSITORY_OUTSIDE_PROJECT', statusCode: 403 });
    }
  };

  it('is refused when a .git file, a link or shared data names another place', async () => {
    const nested = path.join(repository, 'nested');
    await fs.mkdir(nested);
    await fs.writeFile(path.join(nested, '.git'), `gitdir: ${elsewhere}/.git\n`);
    await expectRefused(nested);
    expect((await as('admin', () => getLog(nested), repository)).total).toBe(1);

    await fs.rm(path.join(nested, '.git'));
    await fs.symlink(path.join(elsewhere, '.git'), path.join(nested, '.git'));
    await expectRefused(nested);

    await fs.rm(path.join(nested, '.git'));
    await fs.mkdir(path.join(nested, '.git'));
    await fs.writeFile(path.join(nested, '.git', 'HEAD'), 'ref: refs/heads/main\n');
    await fs.writeFile(path.join(nested, '.git', 'commondir'), `${elsewhere}/.git\n`);
    await expectRefused(nested);
  });

  it('is refused when its work tree is another place', async () => {
    await git(repository, 'config', 'core.worktree', root);
    await expectRefused(repository);
  });

  it.each(['developer', 'senior_developer'])('is accepted for a %s in a linked worktree, a submodule and a repository inside the project', async (role) => {
    const linked = path.join(root, 'worktrees', 'linked');
    await git(repository, 'worktree', 'add', '-q', '-b', 'linked', linked);
    await git(repository, '-c', 'protocol.file.allow=always', 'submodule', '--quiet', 'add', elsewhere, 'app/module');
    const nested = path.join(project, 'nested');
    await fs.mkdir(nested);
    await git(nested, 'init', '-q');
    await git(nested, 'commit', '-q', '--allow-empty', '-m', 'nested');
    for (const directory of [linked, path.join(project, 'module'), nested, project, repository]) {
      for (const assigned of directory === repository ? [repository] : [repository, project]) {
        expect((await as(role, () => getLog(directory), assigned)).total, `${directory} in ${assigned}`).toBe(1);
      }
    }
    // The assigned folder may itself be a linked worktree or a submodule.
    const second = path.join(root, 'second');
    await git(repository, 'worktree', 'add', '-q', '-b', 'second', second);
    for (const directory of [second, path.join(project, 'module')]) {
      expect((await as(role, () => getLog(directory), directory)).total).toBe(1);
    }
  });
});

describe('a commit', () => {
  it('is the only thing that a view of commits accepts', async () => {
    await git(repository, 'tag', '-am', 'tagged', 'v1');
    for (const name of ['HEAD', 'main', 'v1', await git(repository, 'rev-parse', '--short', 'HEAD')]) {
      expect((await getCommitFiles(repository, name)).files.map((file) => file.path)).toEqual(['app/mine.txt', 'other/theirs.txt']);
    }
    for (const read of [
      (name) => getCommitFiles(repository, name), (name) => getLog(repository, { to: name }), (name) => getLog(repository, { from: name }),
      (name) => getRangeDiff(repository, { base: name, head: 'main' }), (name) => getRangeDiff(repository, { base: 'main', head: name }),
    ]) {
      for (const name of ['HEAD:app/mine.txt', ':app/mine.txt', 'HEAD:']) {
        await expect(read(name)).rejects.toMatchObject({ code: 'GIT_INVALID_ARGUMENT', statusCode: 400 });
      }
    }
    await expect(getCommitFiles(repository, await git(repository, 'rev-parse', 'HEAD:app/mine.txt'))).rejects.toThrow();
  });
});

describe('the diff of a file that Git does not track', () => {
  it('is what Git shows for it', async () => {
    await git(repository, 'config', 'filter.upper.clean', 'tr a-z A-Z');
    await write('.gitattributes', '*.lock -diff\n*.crlf text eol=crlf\n*.up filter=upper\n');
    const files = ['app/plain.txt', 'app/é b.txt', 'app/yarn.lock', 'app/lines.crlf', 'app/some.up', 'app/no-end', 'app/binary'];
    await write('app/plain.txt', 'one\ntwo\n');
    await write('app/é b.txt', 'one\n');
    await write('app/yarn.lock', 'one\n');
    await write('app/lines.crlf', 'one\r\ntwo\r\n');
    await write('app/some.up', 'one\n');
    await write('app/no-end', 'one');
    await write('app/binary', 'one\0two');
    await write('app/run', '#!/bin/sh\n');
    await fs.chmod(path.join(project, 'run'), 0o755);
    await fs.symlink('../elsewhere.txt', path.join(project, 'link'));
    await write('elsewhere.txt', 'x\n');
    const before = await git(repository, 'count-objects');
    for (const file of [...files, 'app/run', 'app/link']) {
      const expected = await execFileAsync('git', ['diff', '--no-color', '-U3', '--no-index', '--', '/dev/null', file], { cwd: repository })
        .catch((error) => error);
      expect(await getDiff(repository, { path: file }), file).toBe(expected.stdout);
    }
    expect(await getDiff(project, { path: 'plain.txt' })).toContain('+++ b/plain.txt');
    expect(await getFileDiff(repository, { path: 'app/yarn.lock' })).toMatchObject({ isBinary: true });
    expect(await getFileDiff(repository, { path: 'app/plain.txt' })).toMatchObject({ isBinary: false, modified: 'one\ntwo\n' });
    expect(await git(repository, 'count-objects')).toBe(before);
  });

  it('shows a link to a folder as the link', async () => {
    await fs.mkdir(path.join(root, 'folder'));
    await fs.writeFile(path.join(root, 'folder', 'null'), 'made-up-value\n');
    await fs.symlink(path.join(root, 'folder'), path.join(repository, 'link'));
    const diff = await getDiff(repository, { path: 'link' });
    expect(diff).toContain('+++ b/link\n');
    expect(diff).toContain(`+${path.join(root, 'folder')}\n`);
    expect(diff).not.toContain('made-up-value');
  });

  it.each([['the diff', getDiff], ['both sides', getFileDiff]])('does not follow a folder that became a link after the check: %s', async (_, read) => {
    const outside = path.join(root, 'outside');
    await fs.mkdir(outside);
    await fs.writeFile(path.join(outside, 'new.txt'), 'made-up-value\n');
    await write('folder/new.txt', 'mine\n');
    // This Git swaps the folder just before the first command that looks for the file.
    const realGit = path.join((await execFileAsync('git', ['--exec-path'])).stdout.trim(), 'git');
    const folder = path.join(repository, 'folder');
    await fs.mkdir(path.join(root, 'bin'));
    await fs.writeFile(path.join(root, 'bin', 'git'), `#!/bin/sh\ncase "$*" in *--no-index*|*error-unmatch*) if [ ! -L '${folder}' ]; then mv '${folder}' '${root}/before'; ln -s '${outside}' '${folder}'; fi;; esac\nexec '${realGit}' "$@"\n`, { mode: 0o755 });
    vi.stubEnv('PATH', `${path.join(root, 'bin')}:${process.env.PATH}`);
    const answer = await as('developer', () => read(repository, { path: 'folder/new.txt' }), repository).catch(String);
    expect((await fs.lstat(folder)).isSymbolicLink()).toBe(true);
    expect(JSON.stringify(answer)).not.toContain('made-up-value');
  });
});
