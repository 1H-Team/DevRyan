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
  ensureOpenCodeProjectId, getBranches, getCommitFiles, getConflictDetails, getDiff, getFileDiff, getLog, getRangeDiff, getStatus,
  getWorktrees, stageFile,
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
  // What signing in does for every assigned project: it writes `.git/opencode` there.
  await ensureOpenCodeProjectId(project);
  expect(await fs.readdir(path.join(project, '.git'))).toEqual(['opencode']);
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

  it('shows the conflicts of moved commits through the routes, which work at the top of the repository', async () => {
    await git(repository, 'checkout', '-qb', 'side');
    await write('app/mine.txt', 'mine side\n');
    await write('other/theirs.txt', 'theirs side\n');
    await git(repository, 'commit', '-qam', 'side');
    await git(repository, 'checkout', '-q', 'main');
    await write('app/mine.txt', 'mine main\n');
    await write('other/theirs.txt', 'theirs main\n');
    await git(repository, 'commit', '-qam', 'main');
    const app = express();
    app.use(express.json(), (_req, _res, next) => as(role, next));
    registerGitRoutes(app);
    const send = async (route, body) => {
      const response = await request(app).post(`/api/git/integrate/${route}`).query({ directory: project }).send(body);
      expect(response.status, response.text).toBe(200);
      return response.body;
    };
    const started = await send('start', { plan: await send('plan', { sourceBranch: 'side', targetBranch: 'main' }) });
    expect(started.kind).toBe('conflict');
    const { state } = started;
    check(started.details);
    check(await send('conflict-details', { state }));
    check((await send('continue', { state })).details);
    // The top of the repository is no project of theirs, so it shows their projects only.
    check(await as(role, () => getIntegrateConflictDetails(repository, state)));
    await send('abort', { state });
    await write('app/mine.txt', 'mine now\n');
    await write('other/theirs.txt', 'theirs now\n');
    check(await as(role, () => getDiff(repository)));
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
  const expectRefused = async (directory, assigned = repository) => {
    for (const read of reads(directory)) {
      await expect(as('developer', read, assigned)).rejects.toMatchObject({ code: 'GIT_REPOSITORY_OUTSIDE_PROJECT', statusCode: 403 });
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

  // Every way in which Git's data can continue at another place.
  const link = async (nested, name) => {
    const file = path.join(nested, '.git', name);
    await fs.rm(file, { recursive: true, force: true });
    await fs.symlink(path.join(elsewhere, '.git', name), file);
  };
  const objects = () => path.join(elsewhere, '.git', 'objects');
  const inPlace = async (nested, name, target) => {
    const file = path.join(nested, '.git', name);
    await fs.rm(file, { recursive: true, force: true });
    await fs.symlink(target, file);
  };
  const append = (nested, name, text) => fs.appendFile(path.join(nested, '.git', name), text);
  it.each([
    ['a link in place of refs', (nested) => link(nested, 'refs')],
    ['a link in place of a folder in refs', (nested) => link(nested, 'refs/heads')],
    ['a link in place of a branch', (nested) => link(nested, 'refs/heads/main')],
    ['a link in place of objects', (nested) => link(nested, 'objects')],
    ['a link in place of a folder in objects', (nested) => link(nested, 'objects/pack')],
    ['a link in place of an object', async (nested) => {
      const tree = await git(elsewhere, 'rev-parse', 'HEAD^{tree}');
      await fs.mkdir(path.join(nested, '.git/objects', tree.slice(0, 2)), { recursive: true });
      await link(nested, `objects/${tree.slice(0, 2)}/${tree.slice(2)}`);
    }],
    ['a link in place of packed-refs', (nested) => link(nested, 'packed-refs')],
    ['a link in place of logs', (nested) => link(nested, 'logs')],
    ['a link in place of config', (nested) => link(nested, 'config')],
    ['a link in place of a message', (nested) => link(nested, 'MERGE_MSG')],
    ['a link over a folder of the project', async (nested) => {
      await fs.mkdir(path.join(project, 'between'));
      await fs.symlink(path.join(elsewhere, '.git/refs/heads'), path.join(project, 'between', 'heads'));
      await fs.rm(path.join(nested, '.git/refs'), { recursive: true });
      await fs.symlink(path.join(project, 'between'), path.join(nested, '.git/refs'));
    }],
    ['objects and refs that are the Git folder itself', async (nested) => {
      for (const name of ['objects', 'refs']) await inPlace(nested, name, '.');
      await fs.mkdir(path.join(nested, '.git/heads'));
      await fs.symlink(path.join(elsewhere, '.git/refs/heads/main'), path.join(nested, '.git/heads/main'));
      for (const name of (await fs.readdir(objects())).filter((entry) => /^..$/.test(entry))) {
        await fs.mkdir(path.join(nested, '.git', name));
        for (const file of await fs.readdir(path.join(objects(), name))) {
          await fs.symlink(path.join(objects(), name, file), path.join(nested, '.git', name, file));
        }
      }
      expect(await git(nested, 'log', '--format=%s')).toBe('theirs');
    }],
    ['logs that are the Git folder itself', (nested) => inPlace(nested, 'logs', '.')],
    ['refs that are the objects', (nested) => inPlace(nested, 'refs', 'objects')],
    ['objects that are the refs', (nested) => inPlace(nested, 'objects', 'refs')],
    ['refs that are another folder of the Git folder', async (nested) => {
      await fs.mkdir(path.join(nested, '.git/more'));
      await fs.symlink(path.join(elsewhere, '.git/refs/heads'), path.join(nested, '.git/more/heads'));
      await inPlace(nested, 'refs', 'more');
    }],
    ['refs that are the project', (nested) => inPlace(nested, 'refs', project)],
    ['objects that are the folder of the repository', (nested) => inPlace(nested, 'objects', '..')],
    ['a folder in refs that is the Git folder', (nested) => inPlace(nested, 'refs/more', '../..')],
    ['a folder in refs that is refs again', (nested) => inPlace(nested, 'refs/more', '..')],
    ['a folder in objects that is the Git folder', (nested) => inPlace(nested, 'objects/pack', '../..')],
    ['a store that is the Git folder', (nested) => append(nested, 'objects/info/alternates', `${path.join(nested, '.git')}\n`)],
    ['another object store', (nested) => append(nested, 'objects/info/alternates', `${objects()}\n`)],
    ['another object store by a relative path', (nested) => append(nested, 'objects/info/alternates', `# a remark\n${path.relative(path.join(nested, '.git/objects'), objects())}\n`)],
    ['another object store in quotes', (nested) => append(nested, 'objects/info/alternates', `"${objects()}"\n`)],
    ['another object store of a store in the project', async (nested) => {
      const store = path.join(project, 'store');
      await fs.mkdir(path.join(store, 'info'), { recursive: true });
      await fs.writeFile(path.join(store, 'info/alternates'), `${objects()}\n`);
      await append(nested, 'objects/info/alternates', `${store}\n`);
    }],
    ['a link in a store in the project', async (nested) => {
      await fs.mkdir(path.join(project, 'store'));
      await fs.symlink(path.join(objects(), 'pack'), path.join(project, 'store/pack'));
      await append(nested, 'objects/info/alternates', `${path.join(project, 'store')}\n`);
    }],
    ['an object store on a server', (nested) => append(nested, 'objects/info/http-alternates', 'https://example.test/objects\n')],
    ['an included configuration file', (nested) => append(nested, 'config', `[include]\n\tpath = ${elsewhere}/.git/config\n`)],
    ['one that is included on a condition', (nested) => append(nested, 'config', `[IncludeIf "onbranch:main"]\n\tpath = ${elsewhere}/.git/config\n`)],
    ['one of the home folder', (nested) => append(nested, 'config', '[include]\n\tpath = ~/other\n')],
    ['one that a file in the project includes', async (nested) => {
      await fs.writeFile(path.join(project, 'shared.config'), `[include]\n\tpath = ${elsewhere}/.git/config\n`);
      await append(nested, 'config', '[include]\n\tpath = ../../shared.config\n');
    }],
  ])('is refused with %s', async (_, prepare) => {
    const nested = path.join(project, 'nested');
    await fs.mkdir(path.join(nested, 'folder'), { recursive: true });
    await git(nested, 'init', '-q');
    await git(nested, 'commit', '-q', '--allow-empty', '-m', 'nested');
    await fs.mkdir(path.join(nested, '.git/logs'), { recursive: true });
    await prepare(nested);
    await expectRefused(nested, project);
    await expectRefused(path.join(nested, 'folder'), project);
    // Nobody else is asked for more than Git itself needs.
    await as('admin', () => getLog(nested), project).catch((error) => expect(error.code).not.toBe('GIT_REPOSITORY_OUTSIDE_PROJECT'));
  });

  it('is refused when the names of its folders have a line break', async () => {
    const nested = path.join(project, 'nested');
    const data = path.join(project, 'a\nb', 'data');
    const common = `${nested}\nmore`;
    for (const folder of [data, common, path.join(nested, 'b/data/objects'), path.join(project, 'a/objects')]) {
      await fs.mkdir(folder, { recursive: true });
    }
    await fs.writeFile(path.join(nested, '.git'), `gitdir: ${data}\n`);
    await fs.writeFile(path.join(data, 'HEAD'), 'ref: refs/heads/main\n');
    await fs.writeFile(path.join(data, 'commondir'), `${common}\n`);
    for (const name of ['objects', 'refs']) await fs.symlink(path.join(elsewhere, '.git', name), path.join(common, name));
    await fs.writeFile(path.join(common, 'config'), '[core]\n\trepositoryformatversion = 0\n\tbare = false\n');
    expect(await git(nested, 'log', '--format=%s')).toBe('theirs');
    await expectRefused(nested, project);
  });

  it('lists a worktree with line breaks in its name as one', async () => {
    const linked = path.join(root, `linked\n\nworktree ${elsewhere}`);
    await git(repository, 'worktree', 'add', '-q', '-b', 'linked', linked);
    for (const role of ['developer', 'owner']) {
      const listed = await as(role, () => getWorktrees(repository, { strict: true }), repository);
      expect(listed.map((entry) => [entry.path, entry.branch])).toEqual([[repository, 'main'], [linked, 'linked']]);
    }
  });

  it('is accepted with links, stores and included files inside the project', async () => {
    const nested = path.join(project, 'nested');
    await fs.mkdir(nested);
    await git(nested, 'init', '-q');
    await git(nested, 'commit', '-q', '--allow-empty', '-m', 'nested');
    await fs.mkdir(path.join(project, 'store'));
    await append(nested, 'objects/info/alternates', `${path.join(project, 'store')}\n`);
    await fs.writeFile(path.join(project, 'shared.config'), '[user]\n\tname = Shared\n');
    await append(nested, 'config', '[include]\n\tpath = ../../shared.config\n');
    await fs.rename(path.join(nested, '.git/logs'), path.join(project, 'logs'));
    await fs.symlink('../../logs', path.join(nested, '.git/logs'));
    // Hooks are programs, and no view shows them.
    await fs.symlink(path.join(elsewhere, 'theirs.txt'), path.join(nested, '.git/hooks/pre-commit'));
    expect((await as('developer', () => getLog(nested))).total).toBe(1);
    // The project's repository may include a file of its own top.
    await fs.writeFile(path.join(repository, '.gitconfig'), '[user]\n\tname = Shared\n');
    await append(repository, 'config', '[include]\n\tpath = ../.gitconfig\n');
    const linked = path.join(root, 'linked');
    await git(repository, 'worktree', 'add', '-q', '-b', 'linked', linked);
    for (const directory of [project, repository, linked]) {
      expect((await as('developer', () => getLog(directory), directory)).total).toBe(1);
    }
  });

  it.each(['developer', 'senior_developer', 'admin'])('is accepted in every common set-up for: %s', async (role) => {
    const add = async (directory, name, from = repository, ...args) => {
      await git(from, ...args, 'worktree', 'add', '-q', '-b', name, directory);
      return directory;
    };
    const at = (...names) => path.join(root, ...names);
    await git(repository, '-c', 'protocol.file.allow=always', 'submodule', '--quiet', 'add', elsewhere, 'app/module');
    await git(repository, 'commit', '-qm', 'module');
    const module = path.join(project, 'module');
    const nested = path.join(project, 'nested');
    await fs.mkdir(nested);
    await git(nested, 'init', '-q');
    await git(nested, 'commit', '-q', '--allow-empty', '-m', 'nested');
    const linked = await add(at('linked'), 'linked');
    await git(linked, '-c', 'protocol.file.allow=always', 'submodule', '--quiet', 'update', '--init');
    await fs.mkdir(at('bare'));
    await git(root, 'clone', '-q', '--bare', elsewhere, at('bare', '.bare'));
    await fs.writeFile(at('bare', '.git'), 'gitdir: ./.bare\n');
    await git(at('bare'), 'worktree', 'add', '-q', at('bare', 'main'), 'main');
    await fs.symlink(repository, at('alias'));
    await fs.mkdir(path.join(repository, 'empty/.git'), { recursive: true });
    const setUps = [
      ['the whole repository', repository, repository, 2],
      ['a folder of it', project, project, 2],
      ['a folder below the project', path.join(project, 'module', '..'), project, 2],
      ['a folder with an empty .git', path.join(repository, 'empty'), repository, 2],
      ['a worktree in the folder for them', await add(at('worktrees', 'one'), 'one'), project, 2],
      ['a worktree elsewhere', linked, linked, 2],
      ['a worktree inside the project', await add(path.join(project, 'inside'), 'inside'), project, 2],
      ['a worktree with relative paths', await add(at('relative'), 'relative', repository, '-c', 'worktree.useRelativePaths=true'), at('relative'), 2],
      ['a submodule', module, project, 1],
      ['a submodule as the project', module, module, 1],
      ['a submodule in a worktree', path.join(linked, 'app/module'), linked, 1],
      ['a worktree of a submodule', await add(at('of-module'), 'of-module', module), at('of-module'), 1],
      ['a repository in the project', nested, project, 1],
      ['a worktree beside its bare repository', at('bare', 'main'), at('bare', 'main'), 1],
      ['the folder of a bare repository and its worktrees', at('bare'), at('bare'), 1],
      ['a worktree in that folder', at('bare', 'main'), at('bare'), 1],
      ['a project behind a link', at('alias'), at('alias'), 2],
      ['a folder behind that link', at('alias', 'app'), at('alias', 'app'), 2],
    ];
    const answers = {};
    for (const [name, directory, assigned] of setUps) {
      // The id is written there too, at every sign-in.
      await ensureOpenCodeProjectId(assigned).catch(() => {});
      await as(role, async () => {
        answers[name] = (await getLog(directory)).total;
        await getBranches(directory);
        if (directory !== at('bare')) await getDiff(directory);
      }, assigned).catch((error) => { answers[name] = String(error); });
    }
    expect(answers).toEqual(Object.fromEntries(setUps.map(([name, , , total]) => [name, total])));
  }, 60_000);

  it('names the command for a worktree that was moved', async () => {
    const before = path.join(root, 'worktrees', 'before');
    const after = path.join(root, 'worktrees', 'after');
    await git(repository, 'worktree', 'add', '-q', '-b', 'moved', before);
    await fs.rename(before, after);
    await expect(as('developer', () => getLog(after))).rejects.toMatchObject({
      code: 'GIT_REPOSITORY_OUTSIDE_PROJECT', message: expect.stringContaining('git worktree repair'),
    });
    await git(after, 'worktree', 'repair');
    expect((await as('developer', () => getLog(after))).total).toBe(1);
  });

  it('is refused by every route with the same status', async () => {
    const nested = path.join(project, 'nested');
    await fs.mkdir(nested);
    await fs.writeFile(path.join(nested, '.git'), `gitdir: ${elsewhere}/.git\n`);
    const app = express();
    app.use(express.json(), (_req, _res, next) => as('developer', next));
    registerGitRoutes(app);
    vi.spyOn(console, 'warn').mockImplementation(() => {});
    for (const [method, route, values] of [
      ['get', 'log'], ['get', 'diff', { path: 'theirs.txt' }], ['get', 'file-diff', { path: 'theirs.txt' }], ['get', 'commit-files', { hash: 'HEAD' }],
      ['get', 'conflict-details'], ['get', 'branches'], ['get', 'worktrees'], ['get', 'worktree-root'], ['get', 'remotes'], ['get', 'stashes'],
      ['post', 'integrate/plan', { sourceBranch: 'side', targetBranch: 'main' }],
    ]) {
      const call = request(app)[method](`/api/git/${route}`).query({ directory: nested, ...(method === 'get' ? values : {}) });
      const response = await (method === 'get' ? call : call.send(values));
      expect(response.status, `${route} ${response.text}`).toBe(403);
      expect(response.text).not.toContain(root);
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

  it('says when it is too large', async () => {
    await fs.writeFile(path.join(repository, 'large.txt'), 'a line of made-up text\n'.repeat(3_200_000));
    await expect(getDiff(repository, { path: 'large.txt' })).rejects.toMatchObject({
      code: 'GIT_FILE_TOO_LARGE', statusCode: 413, message: 'This file is too large to show here.',
    });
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
