// What a server tells its app while it starts, on the descriptor its ready line goes to.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { describeStartupCode } from '@devryan/shared-runtime/startup-diagnostics.js';

let dir;
beforeEach(() => { dir = fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-start-report-')); });
afterEach(() => { fs.rmSync(dir, { recursive: true, force: true }); });

/** Runs `body` as an entry module, as server/index.js is, with descriptor 4 on a file. */
const run = (body, env = {}) => {
  const file = path.join(dir, 'ready');
  const entry = path.join(dir, 'entry.mjs');
  const report = new URL('./start-report.js', import.meta.url).href;
  fs.writeFileSync(entry, `import { moveStartReport, openStartReport, reportStartPhase } from ${JSON.stringify(report)};\nopenStartReport();\n${body}\n`);
  const fd = fs.openSync(file, 'w');
  const child = spawnSync(process.execPath, [entry], { env: { ...process.env, DEVRYAN_EDGE_SHELL: '1', DEVRYAN_EDGE_DIR: dir, ...env }, stdio: ['ignore', 'ignore', 'pipe', 'ignore', fd] });
  fs.closeSync(fd);
  return { status: child.status, stderr: String(child.stderr), lines: fs.readFileSync(file, 'utf8').split('\n').filter(Boolean).map((line) => JSON.parse(line)) };
};

describe('the start report', () => {
  it('carries each phase, then why the entry failed, and leaves the failure as it was', () => {
    const { status, stderr, lines } = run(`reportStartPhase('application_import');
      await Promise.reject(Object.assign(new Error('The bundle does not verify'), { code: 'bundle_rebind_failed' }));`);
    expect(lines).toEqual([
      { event: 'phase', phase: 'application_import' },
      { event: 'failed', code: 'bundle_rebind_failed', message: 'The bundle does not verify' },
    ]);
    expect(status).toBe(1);
    expect(stderr).toContain('bundle_rebind_failed');
  });

  it('explains a runtime that does not verify, and a record without its session', () => {
    const says = (code, fields) => run(`throw Object.assign(new Error('${code}'), ${JSON.stringify({ code, ...fields })});`).lines;
    const diagnostic = { stage: 'payload', reason: 'digest_mismatch', purpose: 'current', artifact: 'DevRyan-controller' };
    expect(says('native_runtime_artifacts_unverified', { diagnostic })).toEqual([{
      event: 'failed', code: 'native_runtime_artifacts_unverified',
      message: 'A runtime file does not match its verified contents. File: DevRyan-controller. Your existing data has not been reset.',
    }]);
    for (const code of ['bundle_message_reference_lost', 'bundle_session_reference_lost']) {
      expect(says(code, { detail: { ledger: 'tasks', key: 'targets/one' } })).toEqual([{
        event: 'failed', code,
        message: 'DevRyan found a saved record that refers to a deleted session or message, so it did not start. Record: tasks/targets/one. Install the latest DevRyan update. Your existing data has not been reset.',
      }]);
    }
  });

  it('says what a person can do about a start their own files prevent', () => {
    const { lines } = run(`throw Object.assign(new Error('native_skill_too_large: /Users/someone/x'), { code: 'native_skill_too_large' });`);
    expect(lines).toEqual([{ event: 'failed', code: 'native_skill_too_large', message: describeStartupCode('native_skill_too_large') }]);
    expect(lines[0].message).toContain('Make it smaller or remove it');
  });

  it('names an error without a code, and reports nothing after the ready line', () => {
    expect(run(`setImmediate(() => { throw new Error('boom'); });`).lines).toEqual([{ event: 'failed', code: 'server_start_failed', message: 'boom' }]);
    expect(run(`moveStartReport(null); reportStartPhase('late'); throw new Error('later');`).lines).toEqual([]);
  });

  it('sends no secret, no home folder and nothing a file holds', () => {
    const says = (body, env) => run(body, env).lines.at(-1).message;
    expect(says(`throw new Error('EACCES: ' + process.env.HOME + '/data/x, asked with ' + process.env.ACME_TOKEN);`, { HOME: '/Users/someone', ACME_TOKEN: 'made-up' }))
      .toBe('EACCES: <HOME>/data/x, asked with [REDACTED]:known');
    expect(says(`throw new Error('password=made-up-word');`)).toBe('[REDACTED]:credential_assignment');
    // Node and Bun quote what they could not parse; a caller may put its own words around it.
    for (const text of ['made-up', '{"key":"made-up" "more"}', '{"key":made-up}', '["made-up",%]']) {
      const message = says(`try { JSON.parse(${JSON.stringify(text)}); } catch (error) { throw new Error('settings.json: ' + error.message); }`);
      expect(message).toMatch(/^settings\.json: .*JSON/);
      expect(message).not.toMatch(/made|up"|more/);
    }
    for (const quoted of ['Unexpected token \'m\', ..."key":"made-up"... is not valid JSON', '"made-up" is not valid JSON', 'JSON Parse error: Unexpected identifier "made"']) {
      expect(says(`throw new SyntaxError(${JSON.stringify(quoted)});`)).toBe('not valid JSON');
    }
  });

  it('cuts a long message at a whole character', () => {
    const { message } = run(`throw new Error('a'.repeat(1999) + '\u{1f600}\u{1f600}' + '\ud83d');`).lines[0];
    expect(message).toBe(`${'a'.repeat(1999)}\u{1f600}`);
    expect(run(`throw new Error('half \ud83d');`).lines[0].message).toBe('half \ufffd');
  });

  it('carries the code of what the error was caused by', () => {
    expect(run(`throw new Error('unavailable', { cause: Object.assign(new Error('x'), { code: 'ledger_exited' }) });`).lines)
      .toEqual([{ event: 'failed', code: 'ledger_exited', message: 'unavailable' }]);
  });

  it('follows its descriptor, and never writes into what takes the number', () => {
    const child = new URL('./child.js', import.meta.url).href;
    const other = path.join(dir, 'other');
    const { status, stderr, lines } = run(`import fs from 'node:fs';
      import { readEdgeChild } from ${JSON.stringify(child)};
      const taken = () => { fs.openSync(${JSON.stringify(other)}, 'a'); };
      const { edge } = readEdgeChild({ read: () => JSON.stringify({ key: Buffer.alloc(32).toString('base64') }), awaitOpen: async () => {} });
      for (let count = 0; count < 20; count += 1) taken();
      reportStartPhase('moved');
      await edge.ready(null);
      for (let count = 0; count < 20; count += 1) taken();
      reportStartPhase('late');`, { DEVRYAN_EDGE_PUBLIC_HOST: '127.0.0.1', DEVRYAN_EDGE_PUBLIC_PORT: '4000', DEVRYAN_EDGE_LISTEN_HOST: '127.0.0.1' });
    expect([status, stderr]).toEqual([0, '']);
    expect(lines).toEqual([{ event: 'phase', phase: 'moved' }, { event: 'ready' }]);
    expect(fs.readFileSync(other, 'utf8')).toBe('');
  });

  it('is silent without an app', () => {
    expect(run(`reportStartPhase('application_import'); throw new Error('boom');`, { DEVRYAN_EDGE_SHELL: '' }).lines).toEqual([]);
  });
});
