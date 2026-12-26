import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { NATIVE_LEDGER_SETTINGS, gitReadEnv } from '@devryan/harness-runtime';
import { configuredAsManaged, ledgerProcessEnv } from './ledger-environment.js';

let root;
beforeEach(async () => {
  root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-ledger-env-'));
  for (const prefix of ['', 'DEVRYAN_']) {
    for (const name of ['URL', 'PUBLISHABLE_KEY', 'ANON_KEY', 'SECRET_KEY', 'SERVICE_ROLE_KEY']) vi.stubEnv(`${prefix}SUPABASE_${name}`, undefined);
  }
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await fs.rm(root, { recursive: true, force: true });
});

const env = {
  PATH: '/usr/bin', HOME: '/made-up', HTTPS_PROXY: 'http://127.0.0.1:9', DEVRYAN_LEDGER_PACK: '0',
  ACME_INTERNAL_SETTING: 'made-up', DEVRYAN_UI_PASSWORD: 'made-up', SSH_AUTH_SOCK: '/made-up',
};

describe('the environment of devryan-ledger', () => {
  it("is the server's without its launch secrets for the owner, with every setting the ledger reads", () => {
    const { DEVRYAN_UI_PASSWORD: _secret, ...rest } = env;
    const settings = Object.fromEntries(NATIVE_LEDGER_SETTINGS.map((name) => [name, '0']));
    expect(ledgerProcessEnv(false, { ...env, ...settings })).toEqual(gitReadEnv({ ...rest, ...settings }));
  });

  it.each([['managed users', true], ['a mode not known', undefined]])("holds managed Git's list and the ledger's settings for %s", (_, managed) => {
    expect(Object.keys(ledgerProcessEnv(managed, env)).sort()).toEqual(['DEVRYAN_LEDGER_PACK', 'GIT_CONFIG_PARAMETERS', 'GIT_NO_LAZY_FETCH', 'GIT_OPTIONAL_LOCKS', 'HOME', 'HTTPS_PROXY', 'PATH']);
  });

  it('follows the configured mode before the multi-user runtime is up', async () => {
    const write = (name, value) => fs.writeFile(path.join(root, name), JSON.stringify(value), { mode: 0o600 });
    expect(configuredAsManaged(root)).toBe(false);
    await write('supabase.json', { url: 'http://127.0.0.1:9', publishableKey: 'made-up', secretKey: 'made-up' });
    expect(configuredAsManaged(root)).toBe(true);
    await write('supabase.json', { url: 'http://127.0.0.1:9' });
    expect(configuredAsManaged(root)).toBe(true);
  });
});
