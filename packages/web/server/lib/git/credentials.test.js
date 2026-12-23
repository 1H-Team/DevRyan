import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { afterEach, expect, it, vi } from 'vitest';
import { discoverGitCredentials } from './credentials.js';

let home;
afterEach(async () => {
  vi.restoreAllMocks();
  await fs.rm(home, { recursive: true, force: true });
});

it('lists the entries that name a user, and never a token as one', async () => {
  home = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-credentials-'));
  vi.spyOn(os, 'homedir').mockReturnValue(home);
  expect(discoverGitCredentials()).toEqual([]);
  await fs.writeFile(path.join(home, '.git-credentials'), [
    'https://someone:made-up@git.example.test',
    'https://someone:made-up@git.example.test',
    'https://other:made-up@git.example.test/owner/repository.git',
    'https://made-up-alone@git.example.test',
    'https://made-up-first:@git.example.test',
    'https://made-up-basic:x-oauth-basic@git.example.test',
    `https://ghp_${'a'.repeat(36)}:x@git.example.test`,
    'no address',
  ].join('\n'));
  expect(discoverGitCredentials()).toEqual([
    { host: 'git.example.test', username: 'someone' },
    { host: 'git.example.test/owner/repository.git', username: 'other' },
  ]);
});
