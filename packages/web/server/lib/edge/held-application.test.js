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
  execFile(process.execPath, [fixture, root, failure], { env: { ...process.env, HOME: root }, timeout: 60_000, killSignal: 'SIGKILL', maxBuffer: 8 * 1024 * 1024 }, (error, stdout, stderr) => {
    const line = stdout.split('\n').find((text) => text.startsWith('RESULT '));
    if (error || !line) reject(new Error(`the fixture ended with ${error?.signal ?? error?.code ?? 'no result'}\n${stdout}\n${stderr}`));
    else resolve(JSON.parse(line.slice('RESULT '.length)));
  });
});

const summary = (code) => JSON.stringify({ code }, null, 2);
const SECOND = { ready: true, scheduled: 1, status: 200 };

describe('the application behind an edge that does not open', () => {
  it.each(['edge_exited', 'edge_open_refused', 'edge_open_timeout'])('%s: never says ready, starts no scheduler, leaves nothing, and the next start works', async (code) => {
    const { first, second, journal } = await run(code);
    expect(first).toEqual({ code, cause: null, summary: summary(code), cleanup: { state: 'released', code: null },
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

  it.each(['Starting local services…', 'Loading local access policy…'])('an edge that dies during "%s" fails the start as edge_exited, not as the listen it broke', async (phase) => {
    const { first, second, journal } = await run(phase);
    expect(first).toMatchObject({ code: 'edge_exited', cause: expect.stringMatching(/^(EACCES|ENOENT)$/), summary: summary('edge_exited'),
      cleanup: { state: 'released' }, scheduled: 0, edgeAlive: false, directory: false, listeners: 0 });
    expect(second).toEqual(SECOND);
    expect(journal).toEqual([{ code: null, signal: 'SIGKILL' }]);
  }, 90_000);

  it('an edge that died before another step failed is the reason of the failed start', async () => {
    const { first, second, journal } = await run('step');
    // The step's own error stays the cause; the copied diagnostics carry the code alone.
    expect(first).toMatchObject({ code: 'edge_exited', cause: 'fixture_step_failed', summary: summary('edge_exited'),
      cleanup: { state: 'released' }, scheduled: 0, edgeAlive: false, directory: false, listeners: 0 });
    expect(second).toEqual(SECOND);
    expect(journal).toEqual([{ code: null, signal: 'SIGKILL' }]);
  }, 90_000);

  it('a step that fails with a living edge keeps its own error and journals no exit', async () => {
    const { first, second, journal } = await run('step-alone');
    expect(first).toMatchObject({ code: 'fixture_step_failed', cause: null, summary: summary('opencode_startup_failed'),
      cleanup: { state: 'released' }, scheduled: 0, edgeAlive: false, directory: false, listeners: 0 });
    expect(second).toEqual(SECOND);
    expect(journal).toEqual([]);
  }, 90_000);
});

describe('the programs the application starts for itself', () => {
  it.skipIf(process.platform === 'win32')("see none of the server's launch secrets, except the one name cloudflared reads", async () => {
    const programs = await run('environments');
    const label = ({ program, args }) => (program === 'devryan-edge' ? `${program} ${args.split(' ')[0]}`
      : program === 'git' && args.includes('cat-file') ? 'git cat-file' : program === 'sh' && args.startsWith('-c read -r _') ? 'watchdog' : program === 'node' ? 'cloudflared' : args.startsWith('--owner-lock') ? 'owner keeper' : program);
    const labels = programs.map(label);
    for (const expected of ['devryan-edge serve', 'devryan-edge tune-upstream', 'devryan-ledger', 'git cat-file', 'watchdog', 'owner keeper', 'cloudflared']) expect(labels).toContain(expected);
    // The look from outside worked for the ones that run for as long as the server does.
    for (const long of ['devryan-edge serve', 'devryan-ledger', 'owner keeper', 'cloudflared']) expect(programs.find((program) => label(program) === long)).toMatchObject({ running: true, looked: true });
    // The owner's login shell, asked for the owner's settings, runs the owner's own startup files.
    const own = programs.filter(({ args }) => args !== '-lic env -0');
    expect(own.filter(({ secrets }) => secrets.length > 0).map((program) => [label(program), program.secrets])).toEqual([['cloudflared', ['TUNNEL_TOKEN']]]);
  }, 90_000);
});
