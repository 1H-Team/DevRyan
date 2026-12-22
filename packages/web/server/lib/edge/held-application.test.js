// A start whose edge does not open, through the server's real application.js and
// the real devryan-edge, in a process of its own (held-application.fixture.mjs).
import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, expect, it } from 'vitest';

const fixture = fileURLToPath(new URL('./held-application.fixture.mjs', import.meta.url));
const roots = [];
afterEach(() => { for (const root of roots.splice(0)) fs.rmSync(root, { recursive: true, force: true }); });

/** Resolves once the fixture's process ended by itself; one something keeps alive is killed and fails. */
const run = (failure) => new Promise((resolve, reject) => {
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-held-application-')));
  roots.push(root);
  execFile(process.execPath, [fixture, root, failure], { timeout: 60_000, killSignal: 'SIGKILL', maxBuffer: 8 * 1024 * 1024 }, (error, stdout, stderr) => {
    const line = stdout.split('\n').find((text) => text.startsWith('RESULT '));
    if (error || !line) reject(new Error(`the fixture ended with ${error?.signal ?? error?.code ?? 'no result'}\n${stdout}\n${stderr}`));
    else resolve(JSON.parse(line.slice('RESULT '.length)));
  });
});

const SECOND = { ready: true, scheduled: 1, status: 200 };

describe('the application behind an edge that does not open', () => {
  it.each(['edge_exited', 'edge_open_refused', 'edge_open_timeout'])('%s: never says ready, starts no scheduler, leaves nothing, and the next start works', async (code) => {
    const { first, second, journal } = await run(code);
    expect(first).toEqual({ code, cleanup: { state: 'released', code: null },
      phases: ['Starting local services…', 'Loading local access policy…', 'Opening DevRyan…'],
      scheduled: 0, edgeAlive: false, directory: false, listeners: 0 });
    expect(second).toEqual(SECOND);
    // Only an edge that exited is journaled as one, once.
    expect(journal).toEqual(code === 'edge_exited' ? [{ code: null, signal: 'SIGKILL' }] : []);
  }, 90_000);

  it('an edge that dies after it opened, before the start is done: not ready, and a refused stop does not block the next start', async () => {
    const { first, second, journal } = await run('late');
    expect(first).toMatchObject({ code: 'edge_exited', cleanup: { state: 'retained', code: 'bundle_execution_unsettled' }, edgeAlive: false, directory: false });
    expect(first.phases).not.toContain('DevRyan is ready.');
    expect(second).toEqual(SECOND);
    expect(journal).toEqual([{ code: null, signal: 'SIGKILL' }]);
  }, 90_000);
});
