import { execFile, spawn } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { LAUNCH_SECRETS_VARIABLE, answerLaunchSecrets, splitLaunchSecrets } from './launch-secrets.js';

const execFileAsync = promisify(execFile);
const MODULE = pathToFileURL(path.join(import.meta.dirname, 'launch-secrets.js')).href;
const SECRETS = {
  DEVRYAN_UI_PASSWORD: 'made-up-ui-value', SUPABASE_SECRET_KEY: 'made-up-key-value', OPENAI_API_KEY: 'made-up-api-value',
  ACME_DATABASE_URL: 'postgres://user:made-up-url-value@127.0.0.1:9/db',
};
const PLAIN = { DEVRYAN_PORT: '0', HTTPS_PROXY: 'http://user:made-up@127.0.0.1:9', ACME_SETTING: 'made-up-plain-value' };

let root;
let child;
beforeEach(async () => { root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-launch-secrets-')); });
afterEach(async () => {
  if (child && child.exitCode === null && child.signalCode === null) {
    const closed = new Promise((resolve) => child.once('close', resolve));
    child.kill('SIGKILL');
    await closed;
  }
  child = undefined;
  await fs.rm(root, { recursive: true, force: true });
});

// A process that receives its secrets as the server does, then reports the
// environment its later modules see and stays alive.
const start = async (env, options = '') => {
  const script = path.join(root, 'server.mjs');
  await fs.writeFile(script, `
    import { receiveLaunchSecrets } from ${JSON.stringify(MODULE)};
    await receiveLaunchSecrets(process${options});
    process.send({ type: 'environment', env: { ...process.env } });
    setInterval(() => {}, 1000);
  `);
  child = spawn(process.execPath, [script], { env, stdio: ['ignore', 'ignore', 'pipe', 'ipc'] });
  return child;
};
const reported = (process) => new Promise((resolve, reject) => {
  process.on('message', (message) => { if (message.type === 'environment') resolve(message.env); });
  process.on('exit', (code) => reject(new Error(`exit ${code}`)));
});
const environmentFromOutside = async (pid) => (process.platform === 'linux'
  ? fs.readFile(`/proc/${pid}/environ`, 'utf8')
  : (await execFileAsync('/bin/ps', ['-E', '-ww', '-o', 'command=', '-p', String(pid)])).stdout);

describe('the secrets of a background server', () => {
  it('are left out of the environment it starts with', () => {
    const { env, secrets } = splitLaunchSecrets({ PATH: '/usr/bin', ...PLAIN, ...SECRETS });

    expect(Object.keys(secrets).sort()).toEqual(Object.keys(SECRETS).sort());
    expect(env).toEqual({ PATH: '/usr/bin', ...PLAIN, [LAUNCH_SECRETS_VARIABLE]: 'ipc' });
    expect(splitLaunchSecrets(PLAIN)).toEqual({ env: PLAIN, secrets: {} });
  });

  it.skipIf(process.platform === 'win32')('reach its settings, and not a look at the process from outside', async () => {
    const { env, secrets } = splitLaunchSecrets({ PATH: process.env.PATH, ...PLAIN, ...SECRETS });
    const server = await start(env);
    answerLaunchSecrets(server, secrets);

    const seen = await reported(server);
    const outside = await environmentFromOutside(server.pid);

    expect(seen).toMatchObject({ ...PLAIN, ...SECRETS });
    expect(seen[LAUNCH_SECRETS_VARIABLE]).toBeUndefined();
    // The look works: it shows the plain setting.
    expect(outside).toContain(PLAIN.ACME_SETTING);
    for (const value of ['made-up-ui-value', 'made-up-key-value', 'made-up-api-value', 'made-up-url-value']) expect(outside).not.toContain(value);
  });

  it('are not waited for when the server is started any other way', async () => {
    const seen = await reported(await start({ PATH: process.env.PATH, ...SECRETS }));

    expect(seen).toMatchObject(SECRETS);
  });

  it('are never waited for in a server the edge started, whatever the edge inherited', async () => {
    const seen = await reported(await start({ PATH: process.env.PATH, [LAUNCH_SECRETS_VARIABLE]: 'ipc', DEVRYAN_EDGE_DIR: '/edge' }));

    expect(seen.DEVRYAN_EDGE_DIR).toBe('/edge');
    expect(seen[LAUNCH_SECRETS_VARIABLE]).toBeUndefined();
  });

  it('stop the start when the launcher goes away or never answers', async () => {
    const env = { PATH: process.env.PATH, [LAUNCH_SECRETS_VARIABLE]: 'ipc' };
    const left = await start(env);
    const failure = expect(reported(left)).rejects.toThrow('exit 1');
    left.disconnect();
    await failure;
    await expect(reported(await start(env, ', { timeoutMs: 50 }'))).rejects.toThrow('exit 1');
  });
});
