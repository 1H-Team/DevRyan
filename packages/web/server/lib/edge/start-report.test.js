// What a server tells its app while it starts, on the descriptor its ready line goes to.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

let dir;
beforeEach(() => { dir = fs.mkdtempSync(path.join(os.tmpdir(), 'devryan-start-report-')); });
afterEach(() => { fs.rmSync(dir, { recursive: true, force: true }); });

/** Runs `body` as an entry module, as server/index.js is, with descriptor 4 on a file. */
const run = (body, env = { DEVRYAN_EDGE_SHELL: '1' }) => {
  const file = path.join(dir, 'ready');
  const entry = path.join(dir, 'entry.mjs');
  const report = new URL('./start-report.js', import.meta.url).href;
  fs.writeFileSync(entry, `import { moveStartReport, openStartReport, reportStartPhase } from ${JSON.stringify(report)};\nopenStartReport();\n${body}\n`);
  const fd = fs.openSync(file, 'w');
  const { DEVRYAN_EDGE_SHELL: _own, ...inherited } = process.env;
  const child = spawnSync(process.execPath, [entry], { env: { ...inherited, ...env }, stdio: ['ignore', 'ignore', 'pipe', 'ignore', fd] });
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

  it('names an error without a code, and reports nothing after the ready line', () => {
    expect(run(`setImmediate(() => { throw new Error('boom'); });`).lines).toEqual([{ event: 'failed', code: 'server_start_failed', message: 'boom' }]);
    expect(run(`moveStartReport(null); reportStartPhase('late'); throw new Error('later');`).lines).toEqual([]);
  });

  it('is silent without an app', () => {
    expect(run(`reportStartPhase('application_import'); throw new Error('boom');`, {}).lines).toEqual([]);
  });
});
