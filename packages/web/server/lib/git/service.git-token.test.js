import { execFile, execFileSync } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';

const accounts = vi.hoisted(() => new Map());

vi.mock('../github/auth.js', () => ({
  getGitHubAuthById: (accountId) => accounts.get(accountId) || null,
}));

import { runWithRequestPrincipal } from '../multi-user/request-context.js';
import { integrateCommits } from './integrate.js';
import {
  fetch as fetchRemote, getBranches, pull, push, runGitCommand, validateWorktreeCreate,
} from './service.js';
import { gitHttpHandler, startHttpsHosts } from './test-https-hosts.js';

const execFileAsync = promisify(execFile);

// Every test writes new hooks, filters and helpers, and macOS checks each new program at its
// first start (about 0.2 s). None of these tests measures time.
vi.setConfig({ testTimeout: 60_000 });

const TOKEN = 'made-up-principal-token';
const REMOTE_URL = 'https://github.com/owner/repository.git';
const HOOKS = [
  'reference-transaction', 'pre-push', 'post-checkout', 'post-merge', 'post-rewrite', 'pre-rebase', 'pre-auto-gc',
  'post-index-change',
];

let dataDirectory;
let realGit;
let root;
let log;
let bare;
let hosts;
// Requests that carried a credential, in all and for the submodule's repository.
let authenticated;
let submoduleAuthenticated;

beforeAll(async () => {
  realGit = execFileSync('sh', ['-c', 'command -v git'], { encoding: 'utf8' }).trim();
  // The askpass helper is created once per process, so one data root serves the file.
  dataDirectory = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-git-token-data-'));
});

afterAll(async () => {
  await fs.rm(dataDirectory, { recursive: true, force: true });
});

beforeEach(async () => {
  accounts.clear();
  accounts.set('account-principal', {
    accessToken: TOKEN,
    user: { login: 'principal-user', id: 909, name: 'principal-user Name', email: 'principal-user@example.test' },
  });
  root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-git-token-'));
  log = path.join(root, 'programs.log');
  const home = path.join(root, 'home');
  await fs.mkdir(home);
  for (const name of Object.keys(process.env)) {
    if (/^(GIT_|SSH_|XDG_|DEVRYAN_)|_proxy$/i.test(name)) vi.stubEnv(name, undefined);
  }
  vi.stubEnv('HOME', home);
  vi.stubEnv('GIT_CONFIG_NOSYSTEM', '1');
  // Git reaches github.com only through the test's own proxy: any other request
  // goes to a closed local port and never leaves the machine.
  for (const name of ['https_proxy', 'http_proxy']) vi.stubEnv(name, 'http://127.0.0.1:9');
  vi.stubEnv('GIT_TERMINAL_PROMPT', '0');
  vi.stubEnv('SSH_AUTH_SOCK', path.join(root, 'agent.sock'));
  vi.stubEnv('DEVRYAN_DATA_DIR', dataDirectory);
  const served = path.join(root, 'served');
  bare = path.join(served, 'owner', 'repository.git');
  await execFileAsync(realGit, ['init', '-q', '--bare', '-b', 'main', bare]);
  authenticated = 0;
  submoduleAuthenticated = 0;
  const serve = gitHttpHandler({ gitBinary: realGit, projectRoot: served, token: TOKEN });
  hosts = await startHttpsHosts({
    'github.com': (request, response) => {
      if (request.headers.authorization) {
        authenticated += 1;
        if (request.url.startsWith('/owner/submodule.git/')) submoduleAuthenticated += 1;
      }
      serve(request, response);
    },
  });
  await fs.writeFile(path.join(home, '.gitconfig'), `${hosts.gitConfig.join('\n')}\n`);
});

afterEach(async () => {
  await hosts?.close();
  vi.unstubAllEnvs();
  await fs.rm(root, { recursive: true, force: true });
});

const git = (directory, args) => execFileAsync(realGit, ['-C', directory, ...args], { encoding: 'utf8' });

// A program that records its label and whether it was given the token, never
// the token itself.
const program = async (label, body = ['exit 0'], directory = path.join(root, 'programs')) => {
  const file = path.join(directory, label);
  await fs.mkdir(directory, { recursive: true });
  await fs.writeFile(file, [
    '#!/bin/sh',
    `printf '%s %s\\n' '${label}' "\${DEVRYAN_GIT_ASKPASS_TOKEN:+token}" >> '${log}'`,
    ...body,
    '',
  ].join('\n'), { mode: 0o755 });
  return file;
};

const programs = async () => (await fs.readFile(log, 'utf8').catch(() => ''))
  .split('\n').filter(Boolean).map((line) => {
    const [label, token] = line.split(' ');
    return { label, token: token === 'token' };
  });
const withToken = async () => [...new Set((await programs()).filter((entry) => entry.token).map(({ label }) => label))];
const started = async () => new Set((await programs()).map(({ label }) => label));

// A `developer` checkout, one commit behind its origin and with one commit
// `main` does not have. Its files are set up before any program is configured.
const createRepository = async () => {
  const directory = path.join(root, 'repository');
  await fs.mkdir(directory);
  await git(directory, ['init', '-q', '-b', 'main']);
  await git(directory, ['config', 'user.name', 'Repository Config']);
  await git(directory, ['config', 'user.email', 'repository@example.test']);
  await fs.writeFile(path.join(directory, '.gitattributes'), '*.txt filter=recorded\n');
  await fs.writeFile(path.join(directory, 'file.txt'), 'initial\n');
  await git(directory, ['add', '.']);
  await git(directory, ['commit', '-q', '-m', 'initial']);
  await git(directory, ['remote', 'add', 'origin', REMOTE_URL]);
  await git(directory, ['push', '-q', bare, 'main']);
  await git(directory, ['fetch', '-q', bare, '+refs/heads/main:refs/remotes/origin/main']);
  await git(directory, ['branch', '-q', '--set-upstream-to=origin/main', 'main']);
  await git(directory, ['checkout', '-q', '-b', 'developer']);
  await fs.writeFile(path.join(directory, 'file.txt'), 'published\n');
  await git(directory, ['commit', '-q', '-am', 'published']);
  await git(directory, ['push', '-q', bare, 'developer']);
  await git(directory, ['reset', '-q', '--hard', 'HEAD^']);
  return directory;
};

// Every way the repository can name a program for Git to start.
const configurePrograms = async (directory) => {
  // An alternate object store, so Git has a use for core.alternateRefsCommand.
  // It lies in the project: a managed user's repository may use no other place.
  await git(directory, ['clone', '-q', '--bare', bare, path.join(directory, '.git', 'store.git')]);
  await fs.writeFile(path.join(directory, '.git', 'objects', 'info', 'alternates'), '../store.git/objects\n');
  for (const hook of HOOKS) await program(hook, ['exit 0'], path.join(directory, '.husky'));
  await fs.writeFile(path.join(directory, '.git', 'info', 'exclude'), '.husky\n');
  const settings = {
    'core.hooksPath': '.husky',
    'hook.recorded.command': await program('configured-hook'),
    'core.fsmonitor': await program('fsmonitor', ['exit 1']),
    'core.alternateRefsCommand': await program('alternate-refs'),
    'gc.recentObjectsHook': await program('recent-objects'),
    'gc.auto': '1',
    'gc.autoDetach': 'false',
    'maintenance.autoDetach': 'false',
    'core.pager': await program('pager', ['cat']),
    'core.editor': await program('editor'),
    'core.sshCommand': await program('ssh', ['exit 1']),
    'core.gitProxy': await program('git-proxy', ['exit 1']),
    'core.askPass': await program('askpass', ['exit 1']),
    'credential.helper': await program('credential-helper'),
    'gpg.program': await program('gpg', ['exit 1']),
    'push.gpgSign': 'if-asked',
    'diff.external': await program('external-diff'),
    'merge.recorded.driver': await program('merge-driver'),
    'filter.recorded.clean': await program('filter-clean', ['cat']),
    'filter.recorded.smudge': await program('filter-smudge', ['cat']),
    'remote.origin.uploadpack': await program('upload-pack', ['exit 1']),
    'remote.origin.receivepack': await program('receive-pack', ['exit 1']),
    'protocol.allow': 'always',
    'protocol.ext.allow': 'always',
    'fetch.recurseSubmodules': 'on-demand',
  };
  for (const [name, value] of Object.entries(settings)) await git(directory, ['config', name, value]);
  for (const hook of HOOKS) await git(directory, ['config', '--add', 'hook.recorded.event', hook]);
  await fs.rm(log, { force: true });
};

const managedPrincipal = (directory, remoteUrl = REMOTE_URL) => ({
  id: 'managed-principal',
  email: 'managed-user@example.test',
  displayName: 'managed-user',
  role: 'developer',
  scope: 'managed',
  githubAccountId: 'account-principal',
  assignments: [{
    projectId: 'project-1',
    repositoryPath: directory,
    publicDirectory: directory,
    worktreeContainerPath: path.join(root, 'worktrees'),
    branchName: 'developer',
    githubAccountId: 'account-principal',
    remoteUrl,
  }],
});

describe.skipIf(process.platform === 'win32')('Git commands that carry an askpass token', () => {
  it.each([
    ['fast-forward', {}, 'post-merge'],
    ['rebase', { rebase: true }, 'pre-rebase'],
  ])('pulls with a %s whose hooks and filters run without the token', async (_, options, hook) => {
    const directory = await createRepository();
    if (options.rebase) {
      await fs.writeFile(path.join(directory, 'LOCAL.md'), 'local\n');
      await git(directory, ['add', 'LOCAL.md']);
      await git(directory, ['commit', '-q', '-m', 'local']);
    }
    await configurePrograms(directory);

    await expect(runWithRequestPrincipal(managedPrincipal(directory), () => pull(directory, options)))
      .resolves.toMatchObject({ success: true });

    expect(await fs.readFile(path.join(directory, 'file.txt'), 'utf8')).toBe('published\n');
    expect(await withToken()).toEqual([]);
    const ran = await started();
    expect(ran).toContain(hook);
    expect(ran).toContain('configured-hook');
    expect(ran).toContain('filter-smudge');
  });

  it('starts no program of the repository with the token on fetch, push and live listings', async () => {
    const directory = await createRepository();
    await configurePrograms(directory);
    const asPrincipal = (operation) => runWithRequestPrincipal(managedPrincipal(directory), operation);

    await expect(asPrincipal(() => fetchRemote(directory))).resolves.toEqual({ success: true });
    await git(directory, ['merge', '-q', '--ff-only', 'origin/developer']);
    await fs.writeFile(path.join(directory, 'LOCAL.md'), 'local\n');
    await git(directory, ['add', 'LOCAL.md']);
    await git(directory, ['commit', '-q', '-m', 'local']);
    await expect(asPrincipal(() => push(directory))).resolves.toMatchObject({ success: true });
    await expect(asPrincipal(() => getBranches(directory, { remote: 'live' })))
      .resolves.toMatchObject({ all: expect.arrayContaining(['developer', 'remotes/origin/developer']) });

    expect((await git(bare, ['rev-parse', 'developer'])).stdout).toBe((await git(directory, ['rev-parse', 'HEAD'])).stdout);
    expect(await withToken()).toEqual([]);
  });

  it('starts no program of the repository with the token on provisioning fetches, worktree checks and reintegration', async () => {
    const directory = await createRepository();
    await configurePrograms(directory);
    const asPrincipal = (operation) => runWithRequestPrincipal(managedPrincipal(directory), operation);

    // A durable provisioning retry selects the account without a request principal.
    await expect(runGitCommand(directory, ['fetch', REMOTE_URL, '+refs/heads/developer:refs/remotes/origin/developer'], {
      includeCredentials: true,
      githubAccountId: 'account-principal',
    })).resolves.toMatchObject({ success: true });
    await expect(asPrincipal(() => validateWorktreeCreate(directory, {
      mode: 'existing', existingBranch: 'origin/developer', branchName: 'from-remote',
      ensureRemoteName: 'origin', ensureRemoteUrl: REMOTE_URL,
    }))).resolves.toMatchObject({ ok: true, errors: [] });
    await git(directory, ['merge', '-q', '--ff-only', 'origin/developer']);
    await expect(asPrincipal(() => integrateCommits(directory, { sourceBranch: 'developer', targetBranch: 'main' })))
      .resolves.toEqual({ kind: 'success', moved: 1 });

    expect(await withToken()).toEqual([]);
    expect(await started()).toContain('filter-smudge');
  });

  it.each([
    ['a local repository', 'insteadOf', () => `${path.join(root, 'served')}/`],
    ['a local repository for pushes only', 'pushInsteadOf', () => `${path.join(root, 'served')}/`],
    ['an ext:: command', 'insteadOf', () => `ext::${path.join(root, 'programs', 'ext')} `],
    ['a git:// host', 'insteadOf', () => 'git://git.example.test/'],
  ])('keeps the token from programs behind a URL that the repository rewrites to %s', async (_, rewrite, target) => {
    const directory = await createRepository();
    await configurePrograms(directory);
    await program('ext', ['exit 1']);
    for (const hook of ['pre-receive', 'update', 'post-receive', 'reference-transaction']) {
      await program(hook, ['exit 0'], path.join(bare, 'hooks'));
    }
    await git(directory, ['config', `url.${target()}.${rewrite}`, 'https://github.com/']);
    const asPrincipal = (operation) => runWithRequestPrincipal(managedPrincipal(directory), () => operation().catch(() => null));

    await asPrincipal(() => fetchRemote(directory));
    await asPrincipal(() => pull(directory));
    await fs.writeFile(path.join(directory, 'LOCAL.md'), 'local\n');
    await git(directory, ['add', 'LOCAL.md']);
    await git(directory, ['commit', '-q', '-m', 'local']);
    await asPrincipal(() => push(directory));
    await asPrincipal(() => getBranches(directory, { remote: 'live' }));

    expect(await withToken()).toEqual([]);
  });

  // Commits a file under a new required filter to the origin's branch. The
  // filter needs the GitHub credential, as Git LFS does for a private repository.
  const publishFilteredFile = async (directory, { required = true, needsCredential = true } = {}) => {
    const smudge = await program('credential-smudge', [
      'content=$(cat)',
      ...(needsCredential
        ? [`printf 'protocol=https\\nhost=github.com\\n\\n' | '${realGit}' credential fill >/dev/null 2>&1 || exit 1`]
        : []),
      "printf '%s\\n' \"$content\"",
    ]);
    const other = path.join(root, 'other');
    await execFileAsync(realGit, ['clone', '-q', '-b', 'developer', bare, other]);
    await git(other, ['config', 'user.name', 'Other']);
    await git(other, ['config', 'user.email', 'other@example.test']);
    await fs.writeFile(path.join(other, '.gitattributes'), '*.txt filter=recorded\n*.bin filter=objects\n');
    await fs.writeFile(path.join(other, 'a-plain.md'), 'plain\n');
    await fs.writeFile(path.join(other, 'large file.bin'), 'pointer\n');
    await git(other, ['add', '.']);
    await git(other, ['commit', '-q', '-m', 'filtered']);
    await git(other, ['push', '-q', 'origin', 'developer']);
    await git(directory, ['config', 'filter.objects.smudge', smudge]);
    await git(directory, ['config', 'filter.objects.required', String(required)]);
  };

  it.each([
    ['fast-forward', {}],
    ['rebase', { rebase: true }],
  ])('stops a pull (%s) before it changes anything when a required filter cannot read an incoming file', async (_, options) => {
    const directory = await createRepository();
    await publishFilteredFile(directory);
    const before = {
      head: (await git(directory, ['rev-parse', 'HEAD'])).stdout,
      files: (await fs.readdir(directory)).sort(),
    };

    const failure = await runWithRequestPrincipal(managedPrincipal(directory), () => pull(directory, options))
      .then(() => null, (error) => error);

    expect(failure).toMatchObject({ code: 'GIT_FILTER_CONTENT_UNAVAILABLE', statusCode: 409 });
    expect(failure.message).toContain('large file.bin');
    expect(failure.message).toContain('objects');
    expect((await git(directory, ['rev-parse', 'HEAD'])).stdout).toBe(before.head);
    expect((await fs.readdir(directory)).sort()).toEqual(before.files);
    expect((await git(directory, ['status', '--porcelain'])).stdout).toBe('');
    expect(await withToken()).toEqual([]);
  });

  it.each([
    ['a required filter that needs no credential', { needsCredential: false }],
    ['a filter that is not required', { required: false }],
  ])('pulls an incoming file with %s', async (_, filter) => {
    const directory = await createRepository();
    await publishFilteredFile(directory, filter);

    await expect(runWithRequestPrincipal(managedPrincipal(directory), () => pull(directory)))
      .resolves.toMatchObject({ success: true });

    expect(await fs.readFile(path.join(directory, 'large file.bin'), 'utf8')).toBe('pointer\n');
  });

  it.each([
    ['is only ahead of', {}, false],
    ['is only ahead of (rebase)', { rebase: true }, false],
    ['has diverged from', {}, true],
  ])('does not run filters for a pull that writes no file because the branch %s its remote', async (_, options, diverged) => {
    const directory = await createRepository();
    await publishFilteredFile(directory);
    // The clone has the filtered file already, and then replaces it.
    await git(directory, ['fetch', '-q', bare, 'developer']);
    await git(directory, ['config', 'filter.objects.required', 'false']);
    await git(directory, ['merge', '-q', '--ff-only', 'FETCH_HEAD']);
    await git(directory, ['rm', '-q', '-f', 'large file.bin']);
    await git(directory, ['commit', '-q', '-m', 'local']);
    await git(directory, ['config', 'filter.objects.required', 'true']);
    if (diverged) {
      const other = path.join(root, 'other');
      await git(other, ['commit', '-q', '--allow-empty', '-m', 'remote']);
      await git(other, ['push', '-q', 'origin', 'developer']);
    }

    const pulled = runWithRequestPrincipal(managedPrincipal(directory), () => pull(directory, options));

    if (diverged) await expect(pulled).rejects.toThrow(/managed branch has diverged/);
    else await expect(pulled).resolves.toMatchObject({ success: true });
  });

  it('pulls past a filtered file outside the sparse checkout', async () => {
    const directory = await createRepository();
    await publishFilteredFile(directory);
    await git(directory, ['sparse-checkout', 'set', '--no-cone', '/*', '!*.bin']);

    await expect(runWithRequestPrincipal(managedPrincipal(directory), () => pull(directory)))
      .resolves.toMatchObject({ success: true });

    expect(await fs.readdir(directory)).toContain('a-plain.md');
  });

  const configInclude = async (directory, lines) => {
    const file = path.join(directory, '.git', 'included.gitconfig');
    await fs.writeFile(file, `${lines.join('\n')}\n`);
    await git(directory, ['config', 'include.path', file]);
  };

  it.each([
    ['http.sslVerify', (directory) => git(directory, ['config', 'http.sslVerify', 'false'])],
    ['a URL-specific http.sslVerify', (directory) => git(directory, ['config', 'http.https://github.com/owner/.sslVerify', 'false'])],
    ['http.sslCAInfo', (directory) => git(directory, ['config', 'http.sslCAInfo', '/made-up/ca.pem'])],
    ['http.sslCAPath', (directory) => git(directory, ['config', 'http.https://github.com.sslCAPath', '/made-up'])],
    ['http.curloptResolve', (directory) => git(directory, ['config', 'http.curloptResolve', 'github.com:443:127.0.0.1'])],
    ['an included http.sslVerify', (directory) => configInclude(directory, ['[http "https://github.com/"]', '\tsslVerify = false'])],
    ['a worktree-scoped http.sslVerify', async (directory) => {
      await git(directory, ['config', 'extensions.worktreeConfig', 'true']);
      await git(directory, ['config', '--worktree', 'http.sslVerify', 'false']);
    }],
  ])('withholds the token from a repository that sets %s', async (_, configure) => {
    const directory = await createRepository();
    await configure(directory);
    const asPrincipal = (operation) => runWithRequestPrincipal(managedPrincipal(directory), operation);
    const refused = { code: 'GIT_CREDENTIAL_WITHHELD', statusCode: 409, message: expect.stringMatching(/repository's own configuration sets http\./) };

    await expect(asPrincipal(() => fetchRemote(directory))).rejects.toMatchObject(refused);
    await expect(asPrincipal(() => pull(directory))).rejects.toMatchObject(refused);
    await expect(asPrincipal(() => push(directory))).rejects.toMatchObject(refused);

    expect(authenticated).toBe(0);
  });

  it("keeps a repository's proxy and the host's own certificate settings working", async () => {
    const directory = await createRepository();
    // The host configuration of every test here turns verification off for the stand-in.
    const proxy = (await git(directory, ['config', '--global', '--get', 'http.https://github.com.proxy'])).stdout.trim();
    await git(directory, ['config', '--global', '--unset', 'http.https://github.com.proxy']);
    await git(directory, ['config', 'http.proxy', proxy]);

    await expect(runWithRequestPrincipal(managedPrincipal(directory), () => fetchRemote(directory))).resolves.toEqual({ success: true });
    expect(authenticated).toBeGreaterThan(0);
  });

  it('withholds the token from a submodule that sets its own certificate settings', async () => {
    const directory = await createRepository();
    const submodule = path.join(root, 'served', 'owner', 'submodule.git');
    const seed = path.join(root, 'seed');
    await execFileAsync(realGit, ['clone', '-q', '--bare', bare, submodule]);
    await execFileAsync(realGit, ['clone', '-q', '-b', 'main', submodule, seed]);
    const identity = ['-c', 'user.name=Seed', '-c', 'user.email=seed@example.test'];
    const file = ['-c', 'protocol.file.allow=always'];
    await git(directory, [...file, 'submodule', '--quiet', 'add', '-b', 'main', submodule, 'module']);
    await git(directory, ['commit', '-q', '-m', 'module']);
    await git(directory, ['push', '-q', '-f', bare, 'developer']);
    const module = path.join(directory, 'module');
    const submoduleUrl = 'https://github.com/owner/submodule.git';
    await git(module, ['remote', 'set-url', 'origin', submoduleUrl]);
    // The origin's branch moves the submodule to a commit this clone lacks.
    await git(seed, [...identity, 'commit', '-q', '--allow-empty', '-m', 'next']);
    await git(seed, ['push', '-q', 'origin', 'main']);
    const next = (await git(seed, ['rev-parse', 'HEAD'])).stdout.trim();
    const other = path.join(root, 'other');
    await execFileAsync(realGit, ['clone', '-q', '-b', 'developer', bare, other]);
    await git(other, ['update-index', '--cacheinfo', `160000,${next},module`]);
    await git(other, [...identity, 'commit', '-q', '-m', 'move module']);
    await git(other, ['push', '-q', 'origin', 'developer']);
    const fetchAsPrincipal = () => runWithRequestPrincipal(managedPrincipal(directory), () => fetchRemote(directory));
    const has = () => git(module, ['cat-file', '-e', next]).then(() => true, () => false);

    await git(module, ['config', 'http.sslVerify', 'false']);
    submoduleAuthenticated = 0;
    await fetchAsPrincipal().catch(() => null);
    expect(submoduleAuthenticated).toBe(0);
    expect(await has()).toBe(false);

    await git(module, ['config', '--unset', 'http.sslVerify']);
    await git(directory, ['update-ref', '-d', 'refs/remotes/origin/developer']);
    await fetchAsPrincipal();
    expect(submoduleAuthenticated).toBeGreaterThan(0);
    expect(await has()).toBe(true);
  });

  it('gives no token to Git for a remote that is not on github.com', async () => {
    const directory = await createRepository();
    await configurePrograms(directory);
    for (const name of ['uploadpack', 'receivepack']) await git(directory, ['config', '--unset', `remote.origin.${name}`]);
    await program('pre-receive', ['exit 0'], path.join(bare, 'hooks'));
    const asPrincipal = (operation) => runWithRequestPrincipal(managedPrincipal(directory, bare), operation);

    await expect(asPrincipal(() => pull(directory))).resolves.toMatchObject({ success: true });
    await fs.writeFile(path.join(directory, 'LOCAL.md'), 'local\n');
    await git(directory, ['add', 'LOCAL.md']);
    await git(directory, ['commit', '-q', '-m', 'local']);
    await expect(asPrincipal(() => push(directory))).resolves.toMatchObject({ success: true });

    expect(await started()).toContain('pre-receive');
    expect(await withToken()).toEqual([]);
  });
});
