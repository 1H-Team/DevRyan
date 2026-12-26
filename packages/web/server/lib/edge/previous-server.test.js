// A restart on the same data root after the edge or the app died: the new
// server waits for the old one, which is still shutting down, instead of
// meeting its owner lock.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { hasShell, PREVIOUS_SERVER_FILE, recordServer, waitForPreviousServer } from './previous-server.js';

let dataRoot;
const children = [];
beforeEach(() => { dataRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-previous-server-')); });
afterEach(() => {
  for (const child of children.splice(0)) child.kill('SIGKILL');
  fs.rmSync(dataRoot, { recursive: true, force: true });
});
const log = { info: vi.fn(), warn: vi.fn() };
const old = () => {
  const child = spawn('/bin/sleep', ['60'], { stdio: 'ignore' });
  children.push(child);
  return child;
};

describe('a server started for an app', () => {
  it('is one its edge started, and never Electron', () => {
    const env = { DEVRYAN_EDGE_SHELL: '1', DEVRYAN_EDGE_DIR: '/edge' };
    expect(hasShell(env, {})).toBe(true);
    expect(hasShell({ DEVRYAN_EDGE_DIR: '/edge' }, {})).toBe(false);
    // Set by hand or by a login shell: no edge started this process.
    expect(hasShell({ DEVRYAN_EDGE_SHELL: '1' }, {})).toBe(false);
    expect(hasShell(env, { electron: '44.0.0' })).toBe(false);
  });
});

describe('the previous server of an app', () => {
  it('is waited for until its process is gone', async () => {
    const child = old();
    recordServer({ dataRoot, pid: child.pid, log });
    let settled = false;
    const waiting = waitForPreviousServer({ dataRoot, log }).then((outcome) => { settled = true; return outcome; });
    await new Promise((resolve) => { setTimeout(resolve, 300); });
    expect(settled).toBe(false);
    child.kill('SIGKILL');
    expect(await waiting).toBe('settled');
  });

  it('holds up nothing when there is none, when it has gone, or when its pid is another process now', async () => {
    expect(await waitForPreviousServer({ dataRoot, log })).toBe('none');
    const child = old();
    const file = path.join(dataRoot, PREVIOUS_SERVER_FILE);
    recordServer({ dataRoot, pid: child.pid, log });
    expect(fs.statSync(file).mode & 0o777).toBe(0o600);
    fs.writeFileSync(file, JSON.stringify({ ...JSON.parse(fs.readFileSync(file, 'utf8')), startTime: 'another time' }));
    expect(await waitForPreviousServer({ dataRoot, log })).toBe('none');
    recordServer({ dataRoot, pid: child.pid, log });
    child.kill('SIGKILL');
    await new Promise((resolve) => { child.once('exit', resolve); });
    expect(await waitForPreviousServer({ dataRoot, log })).toBe('none');
    for (const bytes of ['', '{', '[]', '{"pid":-1}', `{"pid":${process.pid}}`]) {
      fs.writeFileSync(file, bytes);
      expect(await waitForPreviousServer({ dataRoot, log })).toBe('none');
    }
  });

  it('is waited for a bounded time only: the owner checks then decide as they do today', async () => {
    recordServer({ dataRoot, pid: old().pid, log });
    expect(await waitForPreviousServer({ dataRoot, log, limitMs: 200 })).toBe('still_running');
  });

  it('is known again in another time zone', async () => {
    const zone = process.env.TZ;
    try {
      process.env.TZ = 'America/New_York';
      recordServer({ dataRoot, pid: old().pid, log });
      process.env.TZ = 'Asia/Tokyo';
      expect(await waitForPreviousServer({ dataRoot, log, limitMs: 100 })).toBe('still_running');
    } finally {
      if (zone === undefined) delete process.env.TZ; else process.env.TZ = zone;
    }
  });

  it('stays on record when a later server gives up on it: that one is not the owner', async () => {
    const first = old();
    recordServer({ dataRoot, pid: first.pid, log });
    expect(await waitForPreviousServer({ dataRoot, log, limitMs: 100 })).toBe('still_running');
    const loser = old();
    recordServer({ dataRoot, pid: loser.pid, log });
    loser.kill('SIGKILL');
    // A third start still finds the first.
    expect(await waitForPreviousServer({ dataRoot, log, limitMs: 100 })).toBe('still_running');
    first.kill('SIGKILL');
    await new Promise((resolve) => { first.once('exit', resolve); });
    const next = old();
    recordServer({ dataRoot, pid: next.pid, log });
    expect(await waitForPreviousServer({ dataRoot, log, limitMs: 100 })).toBe('still_running');
  });

  it('a record that cannot be written stops no start', () => {
    fs.rmSync(dataRoot, { recursive: true });
    fs.writeFileSync(dataRoot, '');
    const warn = vi.fn();
    expect(() => recordServer({ dataRoot, log: { warn } })).not.toThrow();
    expect(warn).toHaveBeenCalledOnce();
  });
});
