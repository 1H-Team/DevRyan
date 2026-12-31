import fs, { mkdir, mkdtemp, realpath, rename, rm, symlink, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { readVersionedFile } from './file-versions.js';
import { openRealFile, openRealFolder, readRealFile, withRealParent } from './real-file.js';

let root;
let file;
beforeEach(async () => {
  root = await realpath(await mkdtemp(path.join(os.tmpdir(), 'devryan-real-file-')));
  for (const folder of ['project', 'project/folder', 'elsewhere']) await mkdir(path.join(root, folder));
  file = path.join(root, 'project', 'folder', 'a.txt');
  await writeFile(file, 'mine\n');
  await writeFile(path.join(root, 'elsewhere', 'a.txt'), 'other\n');
});
afterEach(() => rm(root, { recursive: true, force: true }));

// Each system's way; the last one stands for a system with neither.
const PLATFORMS = [...new Set([process.platform, 'linux', 'other'])];

it.each(PLATFORMS)('reads a file at its real path (%s)', async (platform) => {
  expect(String(await readRealFile(file, platform))).toBe('mine\n');
  await expect(readRealFile(path.join(root, 'project', 'none.txt'), platform)).rejects.toMatchObject({ code: 'ENOENT' });
});

it.each(PLATFORMS)('refuses a path that a link was put into (%s)', async (platform) => {
  await rm(file);
  await symlink(path.join(root, 'elsewhere', 'a.txt'), file);
  await expect(readRealFile(file, platform)).rejects.toMatchObject({ code: 'EACCES', statusCode: 403 });
  await rename(path.join(root, 'project', 'folder'), path.join(root, 'project', 'before'));
  await symlink(path.join(root, 'elsewhere'), path.join(root, 'project', 'folder'));
  await expect(readRealFile(file, platform)).rejects.toMatchObject({ code: 'EACCES', statusCode: 403 });
  await expect(readVersionedFile(file, { open: (name) => openRealFile(name, platform) })).rejects.toMatchObject({ code: 'EACCES' });
});

// An editor's save, just after the file was opened. macOS opens in one step.
it.each(PLATFORMS.filter((name) => name !== 'darwin'))('reads the new file when one takes its place meanwhile (%s)', async (platform) => {
  const open = fs.open;
  const spy = vi.spyOn(fs, 'open').mockImplementation(async (...args) => {
    const handle = await open(...args);
    spy.mockRestore();
    await writeFile(`${file}.new`, 'saved\n');
    await rename(`${file}.new`, file);
    return handle;
  });
  expect(String(await readRealFile(file, platform))).toBe('saved\n');
});

const limited = () => ({ scope: 'managed', role: 'developer', assignments: [{ repositoryPath: path.join(root, 'project') }] });
const FOLDER_PLATFORMS = [...new Set([process.platform, 'other'])].filter((name) => name !== 'win32');

it.skipIf(!['darwin', 'linux'].includes(process.platform))('stays in the folder it opened when a link takes its name', async () => {
  const folder = path.join(root, 'project', 'folder');
  const { place, close } = await openRealFolder(folder, { principal: limited() });
  await rename(folder, path.join(root, 'project', 'aside'));
  await symlink(path.join(root, 'elsewhere'), folder);
  expect(await fs.readFile(path.join(place, 'a.txt'), 'utf8')).toBe('mine\n');
  await close();
});

it.each(FOLDER_PLATFORMS)('opens a link only when it leads into the own projects (%s)', async (platform) => {
  const options = { principal: limited(), platform };
  await symlink(path.join(root, 'elsewhere'), path.join(root, 'project', 'away'));
  await symlink(path.join(root, 'project', 'folder'), path.join(root, 'project', 'near'));
  await expect(openRealFolder(path.join(root, 'project', 'away'), options)).rejects.toMatchObject({ code: 'EACCES', statusCode: 403 });
  await expect(openRealFolder(path.join(root, 'project', 'none'), options)).rejects.toMatchObject({ code: 'ENOENT' });
  const { place, close } = await openRealFolder(path.join(root, 'project', 'near'), options);
  expect(await fs.readFile(path.join(place, 'a.txt'), 'utf8')).toBe('mine\n');
  await close();
  // Nobody else is confined to a project.
  const anybody = await openRealFolder(path.join(root, 'project', 'away'), { principal: null, platform });
  expect(anybody.place).toBe(path.join(root, 'project', 'away'));
  await anybody.close();
});

it('makes missing folders one inside the other, and none through a link that appears meanwhile', async () => {
  const project = path.join(root, 'project');
  const target = (name) => path.join(project, name, 'deep', 'b.txt');
  const options = { principal: limited(), create: true };
  await withRealParent(target('new'), (place) => writeFile(place, 'made\n'), options);
  expect(await fs.readFile(target('new'), 'utf8')).toBe('made\n');
  const make = fs.mkdir;
  const spy = vi.spyOn(fs, 'mkdir').mockImplementation(async (folder, ...rest) => {
    spy.mockRestore();
    await symlink(path.join(root, 'elsewhere'), path.join(project, 'late'));
    return make(folder, ...rest);
  });
  await expect(withRealParent(target('late'), (place) => writeFile(place, 'made\n'), options)).rejects.toMatchObject({ code: 'EACCES' });
  expect(await fs.readdir(path.join(root, 'elsewhere'))).toEqual(['a.txt']);
});
