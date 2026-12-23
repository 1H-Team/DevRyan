import { mkdir, mkdtemp, realpath, rename, rm, symlink, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, expect, it } from 'vitest';
import { readVersionedFile } from './file-versions.js';
import { openRealFile, readRealFile } from './real-file.js';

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
