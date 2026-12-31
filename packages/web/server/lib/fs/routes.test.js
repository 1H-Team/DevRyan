import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import express from 'express';
import request from '../../test-supertest.js';
import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';
import { EventEmitter } from 'events';
import { mkdtemp, mkdir, writeFile, symlink, rm, readFile, access } from 'fs/promises';

import { registerFsRoutes } from './routes.js';

const createApp = ({ workspace, configRoot, spawn = vi.fn(), authorizeImageAssetGrant, principal } = {}) => {
  const app = express();
  app.use(express.json());
  app.use((req, _res, next) => {
    const principalId = req.headers['x-test-principal'];
    if (typeof principalId === 'string') req.principal = { id: principalId, scope: 'managed' };
    if (principal) req.principal = principal;
    next();
  });
  let jobCounter = 0;
  registerFsRoutes(app, {
    os,
    path,
    fsPromises: fs.promises,
    spawn,
    crypto: { randomUUID: () => `test-job-id-${++jobCounter}` },
    normalizeDirectoryPath: (value) => value,
    resolveProjectDirectory: async () => ({ directory: workspace }),
    buildAugmentedPath: () => process.env.PATH || '',
    resolveGitBinaryForSpawn: () => 'git',
    devryanUserConfigRoot: configRoot,
    authorizeImageAssetGrant,
  });
  return app;
};

const createDirectoryAwareApp = ({ workspace, configRoot, alternateWorkspace }) => {
  const app = express();
  app.use(express.json());
  registerFsRoutes(app, {
    os,
    path,
    fsPromises: fs.promises,
    spawn: vi.fn(),
    crypto: { randomUUID: () => 'test-job-id' },
    normalizeDirectoryPath: (value) => value,
    resolveProjectDirectory: async (req) => {
      const requested = typeof req.query?.directory === 'string'
        ? req.query.directory
        : (typeof req.body?.directory === 'string' ? req.body.directory : '');
      if (requested === alternateWorkspace) {
        return { directory: alternateWorkspace };
      }
      return { directory: workspace };
    },
    buildAugmentedPath: () => process.env.PATH || '',
    resolveGitBinaryForSpawn: () => 'git',
    devryanUserConfigRoot: configRoot,
  });
  return app;
};

const createExecSpawn = ({ exitCode = 0, stdout = '', stderr = '', delayMs = 0 } = {}) => {
  return vi.fn(() => {
    const child = new EventEmitter();
    child.stdout = new EventEmitter();
    child.stderr = new EventEmitter();
    child.kill = vi.fn(() => {
      child.emit('close', null, 'SIGKILL');
    });

    setTimeout(() => {
      if (stdout) child.stdout.emit('data', Buffer.from(stdout));
      if (stderr) child.stderr.emit('data', Buffer.from(stderr));
      child.emit('close', exitCode, null);
    }, delayMs);

    return child;
  });
};

describe('fs mutation routes', () => {
  let workspace = '';
  let outsideDir = '';
  let configRoot = '';
  let cleanup = [];
  let originalGitReadCacheTtl;

  beforeEach(async () => {
    originalGitReadCacheTtl = process.env.DEVRYAN_GIT_READ_CACHE_TTL_MS;
    delete process.env.DEVRYAN_GIT_READ_CACHE_TTL_MS;
    workspace = await mkdtemp(path.join(os.tmpdir(), 'devryan-fs-workspace-'));
    outsideDir = await mkdtemp(path.join(os.tmpdir(), 'devryan-fs-outside-'));
    configRoot = await mkdtemp(path.join(os.tmpdir(), 'devryan-fs-config-'));
    cleanup = [workspace, outsideDir, configRoot];
  });

  afterEach(async () => {
    if (originalGitReadCacheTtl === undefined) {
      delete process.env.DEVRYAN_GIT_READ_CACHE_TTL_MS;
    } else {
      process.env.DEVRYAN_GIT_READ_CACHE_TTL_MS = originalGitReadCacheTtl;
    }
    await Promise.all(cleanup.map((dir) => rm(dir, { recursive: true, force: true })));
  });

  it('rejects default mkdir outside the workspace', async () => {
    const target = path.join(outsideDir, 'nested');
    const response = await request(createApp({ workspace, configRoot }))
      .post('/api/fs/mkdir')
      .send({ path: target });

    expect(response.status).toBe(400);
    expect(response.body.error).toMatch(/outside of active workspace/i);
    await expect(access(target)).rejects.toThrow();
  });

  it('rejects default mkdir through a workspace symlink to outside', async () => {
    const linkPath = path.join(workspace, 'escape-link');
    await symlink(outsideDir, linkPath);
    const target = path.join(linkPath, 'nested');

    const response = await request(createApp({ workspace, configRoot }))
      .post('/api/fs/mkdir')
      .send({ path: target });

    expect(response.status).toBe(403);
    expect(response.body.error).toBe('Access denied');
    await expect(access(target)).rejects.toThrow();
  });

  it('allows allowOutsideWorkspace mkdir for direct outside paths', async () => {
    const target = path.join(outsideDir, 'allowed-outside');
    const response = await request(createApp({ workspace, configRoot }))
      .post('/api/fs/mkdir')
      .send({ path: target, allowOutsideWorkspace: true });

    expect(response.status).toBe(200);
    expect(response.body.success).toBe(true);
    const canonicalTarget = await fs.promises.realpath(target);
    expect(response.body.path).toBe(canonicalTarget);
    const stat = await fs.promises.stat(canonicalTarget);
    expect(stat.isDirectory()).toBe(true);
  });

  it('rejects allowOutsideWorkspace mkdir through workspace symlink prefixes', async () => {
    const linkPath = path.join(workspace, 'escape-link');
    await symlink(outsideDir, linkPath);
    const target = path.join(linkPath, 'blocked-outside');

    const response = await request(createApp({ workspace, configRoot }))
      .post('/api/fs/mkdir')
      .send({ path: target, allowOutsideWorkspace: true });

    expect(response.status).toBe(403);
    expect(response.body.error).toBe('Symlink paths are not allowed');
    await expect(access(target)).rejects.toThrow();
  });

  it('rejects write/delete/rename through workspace symlinks without mutating outside files', async () => {
    const outsideFile = path.join(outsideDir, 'victim.txt');
    await writeFile(outsideFile, 'untouched', 'utf8');

    const linkDir = path.join(workspace, 'link-dir');
    await symlink(outsideDir, linkDir);

    const writeTarget = path.join(linkDir, 'written.txt');
    const deleteTarget = path.join(linkDir, 'victim.txt');
    const renameOld = path.join(linkDir, 'victim.txt');
    const renameNew = path.join(linkDir, 'renamed.txt');

    const app = createApp({ workspace, configRoot });

    const writeResponse = await request(app)
      .post('/api/fs/write')
      .send({ path: writeTarget, content: 'escaped' });
    expect(writeResponse.status).toBe(403);

    const deleteResponse = await request(app)
      .post('/api/fs/delete')
      .send({ path: deleteTarget });
    expect(deleteResponse.status).toBe(403);

    const renameResponse = await request(app)
      .post('/api/fs/rename')
      .send({ oldPath: renameOld, newPath: renameNew });
    expect(renameResponse.status).toBe(403);

    expect(await readFile(outsideFile, 'utf8')).toBe('untouched');
    await expect(access(writeTarget)).rejects.toThrow();
    await expect(access(renameNew)).rejects.toThrow();
  });

  it('rejects exec cwd through workspace symlinks before spawning', async () => {
    const linkPath = path.join(workspace, 'exec-link');
    await symlink(outsideDir, linkPath);
    const spawn = vi.fn();

    const response = await request(createApp({ workspace, configRoot, spawn }))
      .post('/api/fs/exec')
      .send({ cwd: linkPath, commands: ['echo hi'] });

    expect(response.status).toBe(403);
    expect(spawn).not.toHaveBeenCalled();
  });

  it('allows config-root mutation', async () => {
    await mkdir(configRoot, { recursive: true });
    const configFile = path.join(configRoot, 'settings.json');
    const content = '{"enabled":true}';

    const response = await request(createApp({ workspace, configRoot }))
      .post('/api/fs/write')
      .send({ path: configFile, content });

    expect(response.status).toBe(200);
    expect(await readFile(configFile, 'utf8')).toBe(content);
  });

  it('reports the runtime config root for project config creation, writes and reads', async () => {
    const app = createApp({ workspace, configRoot });
    const homeResponse = await request(app).get('/api/fs/home');
    expect(homeResponse.status).toBe(200);
    expect(homeResponse.body).toEqual({ home: os.homedir(), configDirectory: configRoot });

    const projectsDirectory = path.join(homeResponse.body.configDirectory, 'projects');
    const configFile = path.join(projectsDirectory, 'project-actions.json');
    const content = JSON.stringify({ projectActions: [{ id: 'run', name: 'Run', command: 'bun run dev' }] });
    const mkdirResponse = await request(app).post('/api/fs/mkdir').send({ path: projectsDirectory });
    expect(mkdirResponse.status).toBe(200);
    const writeResponse = await request(app).post('/api/fs/write').send({ path: configFile, content });
    expect(writeResponse.status).toBe(200);
    const readResponse = await request(app).get('/api/fs/read').query({ path: configFile });
    expect(readResponse.status).toBe(200);
    expect(readResponse.text).toBe(content);
    expect(await readFile(configFile, 'utf8')).toBe(content);
  });

  it('rejects writes through config-root symlinks to outside', async () => {
    const linkPath = path.join(configRoot, 'projects');
    await symlink(outsideDir, linkPath);
    const response = await request(createApp({ workspace, configRoot }))
      .post('/api/fs/write')
      .send({ path: path.join(linkPath, 'actions.json'), content: '{}' });

    expect(response.status).toBe(403);
    await expect(access(path.join(outsideDir, 'actions.json'))).rejects.toThrow();
  });

  it('returns an optional stat miss without logging failed-resource statuses', async () => {
    const missingFile = path.join(workspace, 'missing.ts');

    const response = await request(createApp({ workspace, configRoot }))
      .get('/api/fs/stat')
      .query({ path: missingFile, optional: 'true' });

    expect(response.status).toBe(200);
    expect(response.body).toEqual({
      path: missingFile,
      exists: false,
      isFile: false,
      size: 0,
    });
  });

  it('keeps non-optional stat misses as 404 errors', async () => {
    const missingFile = path.join(workspace, 'missing.ts');

    const response = await request(createApp({ workspace, configRoot }))
      .get('/api/fs/stat')
      .query({ path: missingFile });

    expect(response.status).toBe(404);
  });

  it('returns an optional stat miss for paths outside the active workspace', async () => {
    const outsideFile = path.join(outsideDir, 'outside.ts');

    const response = await request(createApp({ workspace, configRoot }))
      .get('/api/fs/stat')
      .query({ path: outsideFile, optional: 'true' });

    expect(response.status).toBe(200);
    expect(response.body).toEqual({
      path: outsideFile,
      exists: false,
      isFile: false,
      size: 0,
    });
  });

  it('uses the request directory when reading and statting files', async () => {
    const alternateWorkspace = await mkdtemp(path.join(os.tmpdir(), 'devryan-fs-alt-workspace-'));
    cleanup.push(alternateWorkspace);
    const target = path.join(alternateWorkspace, 'selected.txt');
    await writeFile(target, 'from alternate', 'utf8');
    const app = createDirectoryAwareApp({ workspace, configRoot, alternateWorkspace });

    const readResponse = await request(app)
      .get('/api/fs/read')
      .query({ path: target, directory: alternateWorkspace });
    expect(readResponse.status).toBe(200);
    expect(readResponse.text).toBe('from alternate');

    const statResponse = await request(app)
      .get('/api/fs/stat')
      .query({ path: target, directory: alternateWorkspace });
    expect(statResponse.status).toBe(200);
    expect(statResponse.body.path).toBe(await fs.promises.realpath(target));
    expect(statResponse.body.exists).toBe(true);
  });

  it('serves raw downloads with RFC 5987 filenames for non-latin names', async () => {
    const fileName = 'résumé-資料.txt';
    const target = path.join(workspace, fileName);
    await writeFile(target, 'download me', 'utf8');

    const response = await request(createApp({ workspace, configRoot }))
      .get('/api/fs/raw')
      .query({ path: target, download: 'true' });

    expect(response.status).toBe(200);
    expect(response.headers['content-disposition']).toContain('attachment;');
    expect(response.headers['content-disposition']).toContain('filename="resume-.txt"');
    expect(response.headers['content-disposition']).toContain("filename*=UTF-8''r%C3%A9sum%C3%A9-%E8%B3%87%E6%96%99.txt");
  });

  it.each(['read', 'raw'])('refuses a file whose folder became a link after the check: %s', async (route) => {
    const folder = path.join(workspace, 'folder');
    const target = path.join(folder, 'a.txt');
    await mkdir(folder);
    await writeFile(target, 'mine', 'utf8');
    await writeFile(path.join(outsideDir, 'a.txt'), 'elsewhere', 'utf8');
    const app = createApp({ workspace, configRoot });
    const read = () => request(app).get(`/api/fs/${route}`).query({ path: target });
    expect((await read()).status).toBe(200);
    const { stat, rename } = fs.promises;
    const spy = vi.spyOn(fs.promises, 'stat').mockImplementationOnce(async (...args) => {
      const stats = await stat(...args);
      await rename(folder, path.join(workspace, 'before'));
      await symlink(outsideDir, folder);
      return stats;
    });
    const response = await read();
    spy.mockRestore();
    expect(response.status).toBe(403);
    expect(await readFile(target, 'utf8')).toBe('elsewhere');
    expect(String(response.text ?? response.body)).not.toContain('elsewhere');
  });

  it('serves only the exact path and principal accepted by an assistant image grant', async () => {
    const target = path.join(outsideDir, 'generated.png');
    await writeFile(target, Buffer.from([1, 2, 3]));
    const canonicalTarget = await fs.promises.realpath(target);
    const authorizeImageAssetGrant = vi.fn(async ({ token, principal, canonicalPath }) => (
      token === 'valid-grant'
      && principal?.id === 'user-1'
      && canonicalPath === canonicalTarget
    ));
    const app = createApp({ workspace, configRoot, authorizeImageAssetGrant });

    const success = await request(app)
      .get('/api/fs/raw')
      .set('x-test-principal', 'user-1')
      .query({ path: target, assetGrant: 'valid-grant' });
    expect(success.status).toBe(200);
    expect(success.body).toEqual(Buffer.from([1, 2, 3]));

    const wrongPrincipal = await request(app)
      .get('/api/fs/raw')
      .set('x-test-principal', 'user-2')
      .query({ path: target, assetGrant: 'valid-grant' });
    expect(wrongPrincipal.status).toBe(403);
    expect(authorizeImageAssetGrant).toHaveBeenCalledTimes(2);
  });

  it('never allows an SVG through an assistant image grant', async () => {
    const target = path.join(outsideDir, 'generated.svg');
    await writeFile(target, '<svg xmlns="http://www.w3.org/2000/svg"/>', 'utf8');
    const authorizeImageAssetGrant = vi.fn(async () => true);

    const response = await request(createApp({ workspace, configRoot, authorizeImageAssetGrant }))
      .get('/api/fs/raw')
      .set('x-test-principal', 'user-1')
      .query({ path: target, assetGrant: 'valid-grant' });

    expect(response.status).toBe(403);
    expect(authorizeImageAssetGrant).not.toHaveBeenCalled();
  });

  it('caches repeated foreground allowlisted git read commands by cwd', async () => {
    const spawn = createExecSpawn({ stdout: path.join(workspace, '.git') });
    const app = createApp({ workspace, configRoot, spawn });

    const first = await request(app)
      .post('/api/fs/exec')
      .send({ cwd: workspace, commands: ['git rev-parse --absolute-git-dir'] });
    const second = await request(app)
      .post('/api/fs/exec')
      .send({ cwd: workspace, commands: ['git rev-parse --absolute-git-dir'] });

    expect(first.status).toBe(200);
    expect(second.status).toBe(200);
    expect(first.body.results[0].stdout).toBe(path.join(workspace, '.git'));
    expect(second.body.results[0].stdout).toBe(path.join(workspace, '.git'));
    expect(spawn).toHaveBeenCalledTimes(1);
  });

  it('keeps separate git read cache entries per cwd', async () => {
    const firstDir = path.join(workspace, 'one');
    const secondDir = path.join(workspace, 'two');
    await mkdir(firstDir);
    await mkdir(secondDir);
    const spawn = createExecSpawn({ stdout: path.join(workspace, '.git') });
    const app = createApp({ workspace, configRoot, spawn });

    await request(app)
      .post('/api/fs/exec')
      .send({ cwd: firstDir, commands: ['git rev-parse --absolute-git-dir'] });
    await request(app)
      .post('/api/fs/exec')
      .send({ cwd: secondDir, commands: ['git rev-parse --absolute-git-dir'] });

    expect(spawn).toHaveBeenCalledTimes(2);
  });

  it('does not cache failed git read commands', async () => {
    const spawn = createExecSpawn({ exitCode: 1, stderr: 'not a git repo' });
    const app = createApp({ workspace, configRoot, spawn });

    await request(app)
      .post('/api/fs/exec')
      .send({ cwd: workspace, commands: ['git rev-parse --absolute-git-dir'] });
    await request(app)
      .post('/api/fs/exec')
      .send({ cwd: workspace, commands: ['git rev-parse --absolute-git-dir'] });

    expect(spawn).toHaveBeenCalledTimes(2);
  });

  it('does not cache non-allowlisted commands', async () => {
    const spawn = createExecSpawn({ stdout: 'M package.json' });
    const app = createApp({ workspace, configRoot, spawn });

    await request(app)
      .post('/api/fs/exec')
      .send({ cwd: workspace, commands: ['git status --porcelain'] });
    await request(app)
      .post('/api/fs/exec')
      .send({ cwd: workspace, commands: ['git status --porcelain'] });

    expect(spawn).toHaveBeenCalledTimes(2);
  });

  it('disables git read caching when the TTL is zero', async () => {
    process.env.DEVRYAN_GIT_READ_CACHE_TTL_MS = '0';
    const spawn = createExecSpawn({ stdout: path.join(workspace, '.git') });
    const app = createApp({ workspace, configRoot, spawn });

    await request(app)
      .post('/api/fs/exec')
      .send({ cwd: workspace, commands: ['git rev-parse --absolute-git-dir'] });
    await request(app)
      .post('/api/fs/exec')
      .send({ cwd: workspace, commands: ['git rev-parse --absolute-git-dir'] });

    expect(spawn).toHaveBeenCalledTimes(2);
  });

  it('dedupes concurrent identical allowlisted git reads', async () => {
    const spawn = createExecSpawn({ stdout: path.join(workspace, '.git'), delayMs: 20 });
    const app = createApp({ workspace, configRoot, spawn });

    const [first, second] = await Promise.all([
      request(app)
        .post('/api/fs/exec')
        .send({ cwd: workspace, commands: ['git rev-parse --absolute-git-dir'] }),
      request(app)
        .post('/api/fs/exec')
        .send({ cwd: workspace, commands: ['git rev-parse --absolute-git-dir'] }),
    ]);

    expect(first.status).toBe(200);
    expect(second.status).toBe(200);
    expect(spawn).toHaveBeenCalledTimes(1);
  });
});

describe.skipIf(process.platform === 'win32')('failures of a limited person\'s file routes', () => {
  let root, project, app;
  beforeEach(async () => {
    root = await fs.promises.realpath(await mkdtemp(path.join(os.tmpdir(), 'devryan-fs-names-')));
    project = path.join(root, 'project');
    await mkdir(path.join(project, 'folder', 'full'), { recursive: true });
    await writeFile(path.join(project, 'folder', 'a.txt'), 'mine\n');
    await symlink(path.join(project, 'folder', 'gone.txt'), path.join(project, 'folder', 'dangling'));
    const principal = { id: 'user-1', scope: 'managed', role: 'developer', assignments: [{ repositoryPath: project, publicDirectory: project }] };
    app = createApp({ workspace: project, configRoot: path.join(root, 'config'), principal });
    vi.spyOn(console, 'error').mockImplementation(() => {});
  });
  afterEach(async () => {
    vi.restoreAllMocks();
    await rm(root, { recursive: true, force: true });
  });
  const send = (route, body) => request(app).post(`/api/fs/${route}`).send(body);
  const inProject = (...names) => path.join(project, 'folder', ...names);
  const expectOwnNames = (answer, name) => {
    expect.soft(answer.text).not.toMatch(/\.vol|proc\/self/);
    if (name) expect.soft(answer.body.error).toContain(`'${name}'`);
  };

  it('name the path that was asked for, never the one it was reached by', async () => {
    for (const [route, body, name] of [
      ['mkdir', { path: inProject('a.txt') }, inProject('a.txt')],
      ['mkdir', { path: inProject('a.txt', 'deep') }, inProject('a.txt', 'deep')],
      ['write', { path: inProject('full'), content: 'x' }, inProject('full')],
      ['write', { path: inProject('a.txt', 'deep'), content: 'x' }, inProject('a.txt', 'deep')],
      ['rename', { oldPath: inProject('a.txt'), newPath: inProject('full') }, inProject('full')],
    ]) {
      const answer = await send(route, body);
      expect.soft(answer.status, `${route} ${name}`).toBe(500);
      expectOwnNames(answer, name);
    }
  });

  it('name it also when the folder goes away or cannot be emptied', async () => {
    const writeNow = fs.promises.writeFile;
    vi.spyOn(fs.promises, 'writeFile').mockImplementationOnce(async (...args) => {
      await rm(inProject(), { recursive: true });
      return writeNow(...args);
    });
    const written = await send('write', { path: inProject('new.txt'), content: 'x' });
    expect(written.status).toBe(500);
    expectOwnNames(written, inProject('new.txt'));

    vi.spyOn(fs.promises, 'rm').mockImplementationOnce(async (place) => fs.promises.rmdir(place));
    await mkdir(inProject('full'), { recursive: true });
    await writeFile(inProject('full', 'b.txt'), 'x');
    const deleted = await send('delete', { path: inProject('full') });
    expect(deleted.status).toBe(500);
    expectOwnNames(deleted, inProject('full'));
  });

  it('refuses to write through a link that leads nowhere', async () => {
    for (const expectedVersion of [undefined, 'a'.repeat(64)]) {
      const answer = await send('write', { path: inProject('dangling'), content: 'x', expectedVersion });
      expect.soft(answer.status).toBe(403);
      expectOwnNames(answer);
    }
    await expect(access(inProject('gone.txt'))).rejects.toMatchObject({ code: 'ENOENT' });
  });

  it('lists no file', async () => {
    for (const name of [inProject('a.txt'), inProject('a.txt', 'deep')]) {
      const answer = await request(app).get('/api/fs/list').query({ path: name });
      expect.soft(answer.status, name).toBe(400);
      expect.soft(answer.body).toEqual({ error: 'Specified path is not a directory' });
    }
  });
});
