import { execFile } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import http from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { createRecordStore } from '@devryan/harness-runtime';
import express from 'express';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import request from '../../test-supertest.js';
import { withoutAddressUser, withoutAddressUsers } from './remote-address.js';
import { registerGitRoutes } from './routes.js';
import { configureWorktreeBootstrapRuntime } from './service.js';

const execFileAsync = promisify(execFile);
const TOKEN = 'test-token-value';
let root;
let directory;
let app;
let host;
let address;

const git = (...args) => execFileAsync('git', args, { cwd: directory });
const send = (method, route, values) => {
  const call = request(app)[method](`/api/git/${route}`);
  return method === 'get' ? call.query({ directory, ...values }) : call.query({ directory }).send(values);
};
const storedAddress = async (name) => (await git('config', '--get-all', `remote.${name}.url`)).stdout.trim();

beforeEach(async () => {
  root = await mkdtemp(path.join(tmpdir(), 'devryan-git-address-'));
  directory = path.join(root, 'repository');
  for (const [name, folder] of [
    ['HOME', 'home'], ['XDG_CONFIG_HOME', 'config'], ['XDG_DATA_HOME', 'data'],
    ['XDG_CACHE_HOME', 'cache'], ['XDG_STATE_HOME', 'state'],
  ]) {
    await mkdir(path.join(root, folder));
    vi.stubEnv(name, path.join(root, folder));
  }
  vi.stubEnv('GIT_TERMINAL_PROMPT', '0');
  await mkdir(directory);
  await git('init', '-b', 'main');
  await git('config', 'user.name', 'Test');
  await git('config', 'user.email', 'test@example.com');
  await writeFile(path.join(directory, 'file.txt'), 'one\n');
  await git('add', 'file.txt');
  await git('commit', '-m', 'one');

  // A host that answers only with the token, as user name or as password.
  const hosted = path.join(root, 'hosted.git');
  await execFileAsync('git', ['init', '-q', '--bare', hosted]);
  await git('push', '-q', hosted, 'main:main', 'main:topic');
  await execFileAsync('git', ['update-server-info'], { cwd: hosted });
  host = http.createServer(async (req, res) => {
    const sent = Buffer.from(String(req.headers.authorization || '').replace(/^Basic /, ''), 'base64').toString();
    if (!sent.split(':').includes(TOKEN)) {
      res.writeHead(401, { 'WWW-Authenticate': 'Basic realm="test"' }).end();
      return;
    }
    const { pathname } = new URL(req.url, 'http://host');
    const content = await readFile(path.join(root, pathname)).catch(() => null);
    res.writeHead(content ? 200 : 404).end(content ?? undefined);
  });
  await new Promise((resolve) => host.listen(0, '127.0.0.1', resolve));
  address = (user = '') => `http://${user}127.0.0.1:${host.address().port}/hosted.git`;

  app = express();
  app.use(express.json());
  registerGitRoutes(app);
  vi.spyOn(console, 'error').mockImplementation(() => {});
  vi.spyOn(console, 'warn').mockImplementation(() => {});
});

afterEach(async () => {
  host.closeAllConnections();
  await new Promise((resolve) => host.close(resolve));
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
  await rm(root, { recursive: true, force: true });
});

describe('remote addresses in answers', () => {
  it('removes the user part of web addresses and keeps account names', () => {
    for (const [stored, shown] of [
      [`https://${TOKEN}@host.example/a/b.git`, 'https://host.example/a/b.git'],
      [`https://user:${TOKEN}@host.example/a/b.git`, 'https://host.example/a/b.git'],
      [`HTTPS://user:p@ss ${TOKEN}@host.example:8443`, 'HTTPS://host.example:8443'],
      ['https://host.example/a/@scope/b', 'https://host.example/a/@scope/b'],
      ['git@host.example:a/b.git', 'git@host.example:a/b.git'],
      ['ssh://git@host.example/a/b.git', 'ssh://git@host.example/a/b.git'],
      ['/srv/a@b.git', '/srv/a@b.git'],
    ]) expect(withoutAddressUser(stored)).toBe(shown);
    expect(withoutAddressUsers({ error: `failed: 'https://${TOKEN}@one.example/' and\nhttp://u:${TOKEN}@two.example`, list: [1, null, true] }))
      .toEqual({ error: "failed: 'https://one.example/' and\nhttp://two.example", list: [1, null, true] });
  });

  it('answers with addresses that hold no user part and leaves the stored ones', async () => {
    const stored = {
      token: `https://${TOKEN}@host.example/a/b.git`, password: `https://user:${TOKEN}@host.example/a/b.git`,
      scp: 'git@host.example:a/b.git', ssh: 'ssh://git@host.example/a/b.git',
    };
    for (const [name, url] of Object.entries(stored)) await git('remote', 'add', name, url);
    const shown = { ...stored, token: 'https://host.example/a/b.git', password: 'https://host.example/a/b.git' };
    const { body } = await send('get', 'remotes');
    expect(Object.fromEntries(body.map(({ name, fetchUrl, pushUrl }) => [name, [fetchUrl, pushUrl]])))
      .toEqual(Object.fromEntries(Object.entries(shown).map(([name, url]) => [name, [url, url]])));
    for (const [name, url] of Object.entries(shown)) {
      expect((await send('get', 'remote-url', { remote: name })).body).toEqual({ url });
      expect(await storedAddress(name)).toBe(stored[name]);
    }
    expect((await send('get', 'remote-url', { remote: 'none' })).body).toEqual({ url: null });
  });

  it('keeps the user part out of error texts and the commit list, and file contents as they are', async () => {
    const refused = address(`other-${TOKEN}@`);
    await git('remote', 'add', 'origin', refused);
    for (const [route, values] of [['fetch', { remote: 'origin' }], ['pull', { remote: 'origin' }], ['push', { remote: 'origin', branch: 'main' }]]) {
      const response = await send('post', route, values);
      expect(response.status, route).toBeGreaterThanOrEqual(400);
      expect(response.text, route).not.toContain(TOKEN);
    }
    const hook = path.join(directory, '.git', 'hooks', 'pre-commit');
    await mkdir(path.dirname(hook), { recursive: true });
    await writeFile(hook, '#!/bin/sh\ngit remote get-url origin >&2\nexit 1\n', { mode: 0o755 });
    const committed = await send('post', 'commit', { message: 'two', addAll: true });
    expect(committed.status).toBe(500);
    expect(committed.body.error).toContain(address());
    expect(committed.text).not.toContain(TOKEN);
    await rm(hook);
    await writeFile(path.join(directory, 'file.txt'), `${refused}\n`);
    expect((await send('get', 'file-diff', { path: 'file.txt' })).body.modified).toBe(`${refused}\n`);
    expect((await send('get', 'diff', { path: 'file.txt' })).body.diff).toContain(`+${refused}`);
    await git('commit', '-am', `Merge ${refused}`);
    expect((await send('get', 'log')).body.all[0].message).toBe(`Merge ${address()}`);
  }, 30_000);

  it.each([`${TOKEN}:x@`, `someone:${TOKEN}@`])('recognises a remote stored with a user part (%s)', async (user) => {
    const runtime = configureWorktreeBootstrapRuntime({ store: createRecordStore({ directory: path.join(root, 'operations') }) });
    const values = (branchName, ensureRemoteUrl) => ({
      mode: 'new', branchName, startRef: 'pr-someone/topic', ensureRemoteName: 'pr-someone', ensureRemoteUrl,
    });
    // The first request brings the full address, later ones what the server showed.
    for (const [branchName, url] of [['one', address(user)], ['two', address()]]) {
      expect((await send('post', 'worktrees/validate', values(branchName, url))).body).toMatchObject({ ok: true, errors: [] });
      const created = await send('post', 'worktrees', values(branchName, url));
      expect(created.status, created.text).toBe(200);
      const answers = [created, await send('get', `worktrees/operations/${created.body.operationId}`), await send('get', 'worktrees/operations')];
      await runtime.queue(created.body.operationId);
      await runtime.drain();
      answers.push(await send('get', 'worktrees/bootstrap-status', { directory: created.body.path }));
      expect(answers[3].body.operationId).toBe(created.body.operationId);
      for (const answer of answers) expect(answer.text).not.toContain(TOKEN);
      expect(await storedAddress('pr-someone')).toBe(address(user));
    }
    // The same for a branch that exists on the remote.
    const existing = { mode: 'existing', existingBranch: 'remotes/pr-someone/topic', branchName: 'three', ensureRemoteName: 'pr-someone', ensureRemoteUrl: address() };
    expect((await send('post', 'worktrees/validate', existing)).body).toMatchObject({ ok: true });

    const other = await send('post', 'worktrees', values('four', address().replace('hosted', 'other')));
    expect(other.status).toBe(400);
    expect(await storedAddress('pr-someone')).toBe(address(user));
  }, 60_000);
});
