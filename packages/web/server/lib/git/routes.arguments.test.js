import { execFile } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import express from 'express';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import request from '../../test-supertest.js';
import { registerGitRoutes } from './routes.js';

const execFileAsync = promisify(execFile);
let root;
let directory;
let output;
let trace;
let app;

const git = (...args) => execFileAsync('git', args, { cwd: directory });

beforeEach(async () => {
  root = await mkdtemp(path.join(tmpdir(), 'devryan-git-arguments-'));
  directory = path.join(root, 'repository');
  output = path.join(root, 'output');
  trace = path.join(root, 'trace');
  await mkdir(directory);
  await git('init', '-b', 'main');
  await git('config', 'user.name', 'Test');
  await git('config', 'user.email', 'test@example.com');
  await writeFile(path.join(directory, 'file.txt'), 'one\n');
  await git('add', 'file.txt');
  await git('commit', '-m', 'one');
  app = express();
  app.use(express.json());
  registerGitRoutes(app);
  vi.spyOn(console, 'error').mockImplementation(() => {});
  vi.spyOn(console, 'warn').mockImplementation(() => {});
  vi.stubEnv('GIT_TRACE2_EVENT', trace);
});

afterEach(async () => {
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
  await rm(root, { recursive: true, force: true });
});

const send = (method, url, values) => {
  const call = request(app)[method](url);
  return method === 'get'
    ? call.query({ directory, ...values })
    : call.query({ directory }).send(values);
};

// Every Git command started since the last call, as argument lists.
const startedCommands = async () => {
  const text = await readFile(trace, 'utf8').catch(() => '');
  await rm(trace, { force: true });
  return text.split('\n').filter(Boolean).map((line) => JSON.parse(line))
    .filter((event) => event.event === 'start').map((event) => event.argv);
};

// The value stands where Git reads options: before `--`, and not as a message.
const readsAsOption = (argv, value) => argv
  .slice(0, argv.includes('--') ? argv.indexOf('--') : undefined)
  .some((argument, index, all) => argument.trim().startsWith(value) && all[index - 1] !== '-m');

describe('Git values from requests', () => {
  const option = () => `--output=${output}`;

  it.each([
    ['get', '/api/git/log', () => ({ from: option() })],
    ['get', '/api/git/log', () => ({ to: option() })],
    ['get', '/api/git/log', () => ({ from: 'HEAD', to: option() })],
    ['get', '/api/git/commit-files', () => ({ hash: option() })],
    ['get', '/api/git/commit-files', () => ({ hash: ['HEAD', option()] })],
    ['get', '/api/git/commit-files', () => ({ hash: 'HEAD\nmain' })],
    ['post', '/api/git/pr-description', () => ({ base: option(), head: 'main', prompt: 'text' })],
    ['post', '/api/git/pr-description', () => ({ base: 'main', head: option(), prompt: 'text' })],
    ['post', '/api/git/integrate/plan', () => ({ sourceBranch: option(), targetBranch: 'main' })],
    ['post', '/api/git/integrate/start', () => ({ plan: { sourceBranch: 'main', targetBranch: option() } })],
    ['post', '/api/git/pull', () => ({ remote: option() })],
    ['post', '/api/git/pull', () => ({ branch: option() })],
    ['post', '/api/git/pull', () => ({ options: [option()] })],
    ['post', '/api/git/pull', () => ({ rebase: true, options: { '--output': output } })],
    ['post', '/api/git/push', () => ({ remote: option() })],
    ['post', '/api/git/push', () => ({ remote: 'origin', branch: option() })],
    ['post', '/api/git/push', () => ({ remote: 'origin', options: { '--output': output } })],
    ['post', '/api/git/fetch', () => ({ remote: option() })],
    ['post', '/api/git/fetch', () => ({ remote: 'origin', branch: option() })],
    ['post', '/api/git/fetch', () => ({ options: [option()] })],
    ['post', '/api/git/stash/apply', () => ({ ref: option() })],
    ['post', '/api/git/stash/pop', () => ({ ref: option() })],
    ['post', '/api/git/stash/drop', () => ({ ref: option() })],
    ['delete', '/api/git/remotes', () => ({ remote: option() })],
    ['post', '/api/git/rebase', () => ({ onto: option() })],
    ['post', '/api/git/merge', () => ({ branch: option() })],
    ['post', '/api/git/branches', () => ({ name: option() })],
    ['post', '/api/git/branches', () => ({ name: 'next', startPoint: option() })],
    ['delete', '/api/git/branches', () => ({ branch: option() })],
    ['delete', '/api/git/branches', () => ({ branch: `refs/heads/${option()}` })],
    ['put', '/api/git/branches/rename', () => ({ oldName: option(), newName: 'next' })],
    ['put', '/api/git/branches/rename', () => ({ oldName: 'main', newName: option() })],
    ['delete', '/api/git/remote-branches', () => ({ branch: 'next', remote: option() })],
    ['post', '/api/git/checkout', () => ({ branch: option() })],
    ['post', '/api/git/worktrees', () => ({ branchName: option() })],
    ['post', '/api/git/worktrees', () => ({ branchName: 'next', startRef: option() })],
    ['post', '/api/git/worktrees', () => ({ mode: 'existing', existingBranch: option() })],
    ['post', '/api/git/worktrees', () => ({ mode: 'existing', existingBranch: `refs/remotes/${option()}` })],
    ['post', '/api/git/worktrees', () => ({ branchName: 'next', ensureRemoteName: option(), ensureRemoteUrl: 'x' })],
    ['post', '/api/git/worktrees', () => ({ branchName: 'next', ensureRemoteName: 'x', ensureRemoteUrl: option() })],
    ['post', '/api/git/worktrees', () => ({ branchName: 'next', setUpstream: true, upstreamRemote: option(), upstreamBranch: 'x' })],
    ['post', '/api/git/worktrees/preview', () => ({ branchName: option() })],
  ])('refuses an option-like value: %s %s (%#)', async (method, url, values) => {
    const response = await send(method, url, values());
    expect(response.status).toBe(400);
    expect(response.body.error).toMatch(/may not (start with "-"|contain control characters)|must be text|is not supported/);
    for (const argv of await startedCommands()) expect(readsAsOption(argv, '--output')).toBe(false);
    expect(existsSync(output)).toBe(false);
  });

  it('keeps ordinary values working', async () => {
    const hash = (await git('rev-parse', 'HEAD')).stdout.trim();
    const files = await send('get', '/api/git/commit-files', { hash }).expect(200);
    expect(files.body.files).toMatchObject([{ path: 'file.txt', insertions: 1 }]);
    expect((await send('get', '/api/git/log', { to: 'main' }).expect(200)).body.total).toBe(1);
    expect((await send('get', '/api/git/log', { file: 'file.txt' }).expect(200)).body.total).toBe(1);
    await send('post', '/api/git/branches', { name: 'topic/one', startPoint: 'main' }).expect(200);
    await send('put', '/api/git/branches/rename', { oldName: 'topic/one', newName: 'topic/two' }).expect(200);
    await send('post', '/api/git/checkout', { branch: 'main' }).expect(200);
    await send('delete', '/api/git/branches', { branch: 'refs/heads/topic/two' }).expect(200);
    expect((await git('branch', '--format=%(refname:short)')).stdout.trim()).toBe('main');
  });

  it('treats a file name that starts with a dash as a path', async () => {
    const name = '--output=file';
    await writeFile(path.join(directory, name), 'one\n');
    await send('post', '/api/git/commit', { message: 'add', files: [name] }).expect(200);
    await writeFile(path.join(directory, name), 'two\n');
    await send('post', '/api/git/commit', { message: 'amend', files: [name], amend: true }).expect(200);
    expect((await git('show', `HEAD:${name}`)).stdout).toBe('two\n');
    expect((await git('rev-list', '--count', 'HEAD')).stdout.trim()).toBe('2');
    await writeFile(path.join(directory, name), 'three\n');
    expect((await send('get', '/api/git/diff', { path: name }).expect(200)).body.diff).toContain('+three');
    await send('post', '/api/git/revert', { path: name }).expect(200);
    expect(await readFile(path.join(directory, name), 'utf8')).toBe('two\n');
  });

  it('refuses an option-like upstream remote before it renames a branch', async () => {
    await git('config', 'branch.main.remote', '--output=x');
    await git('config', 'branch.main.merge', 'refs/heads/main');
    await send('put', '/api/git/branches/rename', { oldName: 'main', newName: 'next' }).expect(400);
    expect((await git('branch', '--format=%(refname:short)')).stdout.trim()).toBe('main');
  });

  // Reads the route table and the parameter names each handler uses, so a new
  // route is covered without being listed here.
  it('never hands a request value to Git as an option, for every registered route', async () => {
    const service = await readFile(new URL('./service.js', import.meta.url), 'utf8');
    const namesIn = (source, pattern) => [...source.matchAll(pattern)].flatMap((match) => match[1].split(','))
      .map((name) => name.trim().split(/[\s:=]/)[0]).filter(Boolean);
    const usedNames = (source) => [
      ...namesIn(source, /(?:options|input)\??\.(\w+)/g),
      ...namesIn(source, /\{([^{}]*)\} = (?:options|input)\b/g),
    ];
    // The option names one service function uses; worktree functions share theirs.
    const passedOn = (name) => {
      if (/worktree/i.test(name)) return usedNames(service).filter((option) => new RegExp(`input\\?\\.${option}\\b`).test(service));
      const start = service.search(new RegExp(`function ${name}(?:Unlocked)?\\(`));
      return start < 0 ? [] : usedNames(service.slice(start, service.indexOf('\n}\n', start)));
    };
    const defaults = { path: 'file.txt', message: 'text', prompt: 'text', patch: 'text', action: 'stage', remote: 'origin', files: ['file.txt'] };
    const routes = app.router.stack.filter((layer) => layer.route?.path.startsWith?.('/api/git/')
      && !/identit|credentials/.test(layer.route.path));
    let commands = 0;
    for (const { route } of routes) {
      const handler = String(route.stack.at(-1).handle);
      const names = new Set([
        ...namesIn(handler, /req\.(?:query|body)\??\.(\w+)/g),
        ...namesIn(handler, /const \{([^{}]*)\} = req\.(?:query|body)/g),
        ...(/\(directory, (?:req\.body|options)/.test(handler)
          ? namesIn(handler, /const \{([^{}]*)\} = await getGitLibraries/g).flatMap(passedOn) : []),
      ]);
      names.delete('directory');
      const benign = Object.fromEntries([...names].map((name) => [name, defaults[name] ?? 'main']));
      for (const name of names) {
        const value = `--output=${output}`;
        const values = { ...benign, [name]: name === 'refs' ? [value] : value };
        await send(Object.keys(route.methods)[0], route.path.replace(/:\w+/g, 'x'), values);
        const started = await startedCommands();
        commands += started.length;
        expect(started.filter((argv) => readsAsOption(argv, '--output')), `${route.path} ${name}`).toEqual([]);
      }
    }
    expect(routes.length).toBeGreaterThan(30);
    expect(commands).toBeGreaterThan(routes.length);
    expect(existsSync(output)).toBe(false);
  }, 120_000);
});
