// What a terminal's shell is started with, through the real pty backends: the
// environment the runtime resolved, and nothing else of the server's.
// Each backend runs in a server process of its own (pty-environment.fixture.mjs).
import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, expect, it } from 'vitest';

const fixture = fileURLToPath(new URL('./pty-environment.fixture.mjs', import.meta.url));
const roots = [];
afterEach(() => { for (const root of roots.splice(0)) fs.rmSync(root, { recursive: true, force: true }); });

const ALLOWED = ['PATH', 'HOME', 'USER', 'LOGNAME', 'SHELL', 'TMPDIR', 'TMP', 'TEMP', 'LANG'];
/** What /bin/sh and its `env` child set, and what the runtime sets for every terminal. */
const OWN = ['PWD', 'OLDPWD', 'SHLVL', '_', 'TERM', 'COLORTERM', 'LC_CTYPE', '__CF_USER_TEXT_ENCODING'];

const run = async (runtime, ...options) => {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-pty-environment-')));
  roots.push(dir);
  // All made up but the paths: a failure prints these, so nothing of the machine's own environment may be in them.
  const env = { PATH: process.env.PATH, HOME: dir, TMPDIR: dir, USER: 'nobody', LOGNAME: 'nobody', SHELL: '/bin/sh', LANG: 'C', LC_TIME: 'C',
    DEVRYAN_DATA_DIR: dir, MADE_UP_MARKER: 'server-only', BASH_ENV: '/nonexistent/bash-env', ENV: '/nonexistent/env', BASH_XTRACEFD: '9' };
  const output = await new Promise((resolve, reject) => {
    execFile(runtime, [fixture, dir, ...options], { env, timeout: 60_000, killSignal: 'SIGKILL' }, (error, stdout, stderr) => {
      if (error) reject(new Error(`${error.message}\n${stdout}\n${stderr}`)); else resolve(stdout);
    });
  });
  return { ...JSON.parse(fs.readFileSync(path.join(dir, 'report.json'), 'utf8')), output };
};
const without = (env, names) => Object.fromEntries(Object.entries(env).filter(([name]) => !names.includes(name)));

describe('the environment of a terminal', () => {
  it.each([['bun-pty', 'bun'], ['node-pty', process.execPath]])('is the resolved one alone, for a managed user and for the owner (%s)', async (backend, runtime) => {
    const { managed, restarted, owner, server, unchanged, output } = await run(runtime);
    expect(output).toContain(`Using ${backend} for terminal sessions`);
    expect(server.MADE_UP_MARKER).toBe('server-only');

    const allowed = Object.fromEntries(Object.entries(server).filter(([name]) => ALLOWED.includes(name) || name.startsWith('LC_')));
    for (const { env } of [managed, restarted]) expect(without(env, OWN)).toEqual(without(allowed, OWN));

    // The owner keeps everything but the three that would run or redirect code in the shell.
    expect(without(owner.env, OWN)).toEqual(without(server, [...OWN, 'BASH_ENV', 'ENV', 'BASH_XTRACEFD']));
    // Opening a terminal changes nothing for the server.
    expect(unchanged).toBe(true);
  }, 90_000);

  it('a managed terminal is refused where bun-pty cannot be kept from the server\'s environment', async () => {
    const { managed, restarted, owner } = await run('bun', '--no-isolation');
    for (const refused of [managed, restarted]) {
      expect(refused).toEqual({ status: 500, error: 'Terminals for managed users are unavailable: this server cannot keep its own environment out of them.' });
    }
    expect(owner.sessionId).toBeTruthy();
  }, 90_000);
});
