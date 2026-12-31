// The login shell of a server an app started, asked before anything reads the
// data root: real shells, each with a made-up HOME and environment.
import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, expect, it } from 'vitest';
import { isProcessRunning } from './managed-process-registry.js';
import { readLoginShellEnv, settleLoginShellEnv } from './login-shell-env.js';

const fixture = fileURLToPath(new URL('./login-shell-env.fixture.mjs', import.meta.url));
const roots = [];
afterEach(() => { for (const root of roots.splice(0)) fs.rmSync(root, { recursive: true, force: true }); });

const homeWith = (profile) => {
  const home = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-login-shell-')));
  roots.push(home);
  fs.writeFileSync(path.join(home, '.profile'), profile);
  return { home, env: { HOME: home, PATH: '/usr/bin:/bin', SHELL: '/bin/sh' } };
};
const only = ['/bin/sh'];

describe('a login shell asked before the start', () => {
  it('settles the PATH and the data root, whatever the profile prints', async () => {
    const { home, env } = homeWith(`echo "welcome"; printf 'A=noise\\n'\nexport PATH="${'/opt/tools/bin'}:$PATH" DEVRYAN_DATA_DIR="$HOME/data" MULTI='one
two=three'\n`);
    const lines = [];
    const snapshot = await settleLoginShellEnv({ env, log: { info: (line) => lines.push(line), warn: (line) => lines.push(line) } });
    expect(env.PATH.split(':')[0]).toBe('/opt/tools/bin');
    expect(env.DEVRYAN_DATA_DIR).toBe(path.join(home, 'data'));
    expect(env.MULTI).toBe('one\ntwo=three');
    expect(env.A).toBeUndefined();
    expect(snapshot.MULTI).toBe(env.MULTI);
    for (const name of ['PWD', 'OLDPWD', 'SHLVL', '_']) expect(env, name).not.toHaveProperty(name);
    expect(lines.join('\n')).not.toContain(home);
  });

  it('never returns what the filter refuses, names it once and keeps what the app set', async () => {
    const { env } = homeWith('export OPENCODE_HOST=http://secret.invalid DEVRYAN_RUNTIME_BUNDLE_ROOT=/secret/bundles DEVRYAN_DEFAULT_CONFIG_ROOT=/secret/config DEVRYAN_HOST=0.0.0.0 KEPT=secret-kept\n');
    Object.assign(env, { DEVRYAN_PACKAGED_DESKTOP: '1', DEVRYAN_HOST: '127.0.0.1' });
    const lines = [];
    const snapshot = await settleLoginShellEnv({ env, log: { info: (line) => lines.push(line) } });
    const refused = ['DEVRYAN_DEFAULT_CONFIG_ROOT', 'DEVRYAN_RUNTIME_BUNDLE_ROOT', 'OPENCODE_HOST'];
    for (const name of refused) { expect(env).not.toHaveProperty(name); expect(snapshot).not.toHaveProperty(name); }
    expect(env.DEVRYAN_HOST).toBe('127.0.0.1');
    expect(env.KEPT).toBe('secret-kept');
    expect(lines.filter((line) => line.includes(refused.join(', ')))).toHaveLength(1);
    expect(lines.join('\n')).not.toMatch(/secret/);
  });

  it('ends a profile that hangs, with what it started, and starts with what it has', async () => {
    const { home, env } = homeWith('sleep 60 & echo $! > "$HOME/pid"; wait\n');
    const before = { ...env };
    const began = performance.now();
    const lines = [];
    expect(await settleLoginShellEnv({ env, limitMs: 600, log: { warn: (line) => lines.push(line) } })).toBeNull();
    expect(performance.now() - began).toBeLessThan(5_000);
    expect(env).toEqual(before);
    expect(lines).toHaveLength(1);
    const pid = Number(fs.readFileSync(path.join(home, 'pid'), 'utf8'));
    await expect.poll(() => isProcessRunning(pid)).toBe(false);
  });

  it('does not wait for what a profile leaves running with its output open', async () => {
    const { home, env } = homeWith('sleep 60 & echo $! > "$HOME/pid"\nexport FOUND=yes\n');
    const began = performance.now();
    expect(await readLoginShellEnv({ env, shells: only, limitMs: 20_000 })).toMatchObject({ outcome: 'read', values: { FOUND: 'yes' } });
    expect(performance.now() - began).toBeLessThan(10_000);
    process.kill(Number(fs.readFileSync(path.join(home, 'pid'), 'utf8')));
  });

  it('asks the next shell when one is missing or broken, all within one limit', async () => {
    const { home, env } = homeWith('export FOUND=yes\n');
    const broken = path.join(home, 'broken');
    fs.writeFileSync(broken, '#!/bin/sh\necho partial\nsleep 3 &\nexit 3\n', { mode: 0o700 });
    expect(await readLoginShellEnv({ env, shells: ['/no/such/shell', broken, '/bin/sh'] })).toMatchObject({ outcome: 'read', values: { FOUND: 'yes' } });
    expect(await readLoginShellEnv({ env, shells: ['/no/such/shell', broken] })).toEqual({ outcome: 'failed', values: null });
  });

  // The app's server runs on Bun; the edge's secrets wait on descriptor 3 meanwhile.
  it.each([['Bun', 'bun'], ['Node', process.execPath]])('shows the profile neither the edge\'s variables nor its descriptors (%s)', async (_name, runtime) => {
    const { home, env } = homeWith('/usr/bin/env > "$HOME/seen"; (cat <&3 >> "$HOME/seen") 2>/dev/null; export FOUND=yes\n');
    const output = await new Promise((resolve, reject) => {
      const child = execFile('/bin/sh', ['-c', 'exec "$0" "$@" 3<&0 </dev/null', runtime, fixture],
        { env: { ...env, PATH: process.env.PATH, DEVRYAN_EDGE_DIR: '/edge', DEVRYAN_EDGE_SHELL: '1' }, timeout: 30_000 },
        (error, stdout, stderr) => { if (error) reject(new Error(`${error.message}\n${stderr}`)); else resolve(stdout); });
      child.stdin.end('descriptor-secret');
    });
    // The secret is still there for the server, and the application asks no second time.
    expect(JSON.parse(output.trim().split('\n').at(-1))).toEqual({ found: 'yes', secret: 'descriptor-secret', kept: true, edge: '1' });
    expect(fs.readFileSync(path.join(home, 'seen'), 'utf8')).not.toMatch(/DEVRYAN_EDGE_|descriptor-secret/);
  }, 40_000);

  it('is asked by the entry of a server an app owns, before the data root is read', () => {
    const entry = fs.readFileSync(new URL('../../index.js', import.meta.url), 'utf8');
    const order = ['await settleLoginShellEnv()', 'await waitForPreviousServer()', 'await migrateDataRootAtStartup()', 'await prepareNativeRuntimeEntry()'].map((step) => entry.indexOf(step));
    expect(order[0]).toBeGreaterThan(0);
    expect(order).toEqual([...order].sort((a, b) => a - b));
  });
});
