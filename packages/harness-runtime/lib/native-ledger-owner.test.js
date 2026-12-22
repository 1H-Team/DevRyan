import { afterEach, beforeEach, expect, setDefaultTimeout, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { chmodSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { withExecutionAdmission } from './execution-admission.js';
import { createNativeLedgerOwner } from './native-ledger-owner.js';

// Every start is a real process; a loaded machine can take seconds for one.
setDefaultTimeout(60_000);

// A ledger process whose starts fail in a given order: `plan` names one mode
// per start ('exit' before ready, 'hang' never ready, another protocol, or
// 'serve'; the last repeats). Every start and every call it receives is
// appended to a log. The real process is covered by scripts/ledger-native.
let root, owner;
beforeEach(() => { root = mkdtempSync(path.join(os.tmpdir(), 'ledger-owner-')); });
afterEach(async () => { await owner?.close(); owner = undefined; rmSync(root, { recursive: true, force: true }); });

const lines = (name) => { const file = path.join(root, name); return existsSync(file) ? readFileSync(file, 'utf8').trim().split('\n').filter(Boolean) : []; };
const ledger = (plan) => {
  const binary = path.join(root, 'devryan-ledger'), script = path.join(root, 'fake.mjs');
  writeFileSync(script, `
    import { appendFileSync, readFileSync } from 'node:fs';
    import { createInterface } from 'node:readline';
    const root = ${JSON.stringify(root)}, plan = ${JSON.stringify(plan)};
    appendFileSync(root + '/starts', 'start\\n');
    const mode = plan[Math.min(readFileSync(root + '/starts', 'utf8').trim().split('\\n').length, plan.length) - 1];
    if (mode === 'exit') process.exit(3);
    const say = (message) => process.stdout.write(JSON.stringify(message) + '\\n');
    createInterface({ input: process.stdin }).on('line', (line) => {
      const message = JSON.parse(line);
      if (message.type === 'init' && mode !== 'hang') say({ type: 'ready', methods: ['read'], protocol: mode === 'protocol' ? 1 : 2, build: 'ledger+fake' });
      if (message.type === 'call') { appendFileSync(root + '/calls', message.method + ' ' + message.id + '\\n'); say({ type: 'result', id: message.id, failed: false, value: 'answered' }); }
    }).on('close', () => process.exit(0));
  `);
  const text = `#!/bin/sh\nexec '${process.execPath}' '${script}'\n`;
  writeFileSync(binary, text);
  chmodSync(binary, 0o755);
  writeFileSync(`${binary}.json`, JSON.stringify({ schemaVersion: 1, protocol: 2, build: 'ledger+fake', bytes: Buffer.byteLength(text), sha256: createHash('sha256').update(text).digest('hex') }));
  return binary;
};
const attach = (binary, readyTimeoutMs = 30_000) => {
  const journal = [];
  owner = createNativeLedgerOwner({ location: { binary, source: 'test' }, methods: ['read'] });
  const share = owner.attach({ name: 'mutation', readyTimeoutMs, workerData: {}, journal: (record) => journal.push(record),
    unavailable: (cause) => Object.assign(new Error('mutation_runtime_unavailable', cause ? { cause } : undefined), { code: 'mutation_runtime_unavailable', status: 503 }) });
  return { share, journal };
};
const settle = (promise) => promise.then((value) => value, (error) => `${error.code}: ${error.cause?.code}`);

test('an exit before ready is not the end: the calls that waited get the next process, each once', async () => {
  const { share, journal } = attach(ledger(['exit', 'serve']));
  expect(await Promise.all([1, 2, 3].map(() => settle(share.invoke('read', {}))))).toEqual(['answered', 'answered', 'answered']);
  expect(lines('starts')).toHaveLength(2);
  expect(lines('calls').sort()).toEqual(['read 1', 'read 2', 'read 3']);
  expect(journal).toEqual([{ phase: 'ledger_native', state: 'failed', code: 'ledger_native_exit' }]);
});

test('a start that is never ready is not the end either', async () => {
  const { share, journal } = attach(ledger(['hang', 'serve']), 4_000);
  expect(await settle(share.invoke('read', {}))).toBe('answered');
  expect(lines('calls')).toEqual(['read 1']);
  expect(journal).toEqual([{ phase: 'ledger_native', state: 'failed', code: 'ledger_native_ready_timeout' }]);
});

test('failed starts count against the crash limit: every waiting call then gets the error and nothing starts again', async () => {
  const { share, journal } = attach(ledger(['exit']));
  const failed = 'mutation_runtime_unavailable: ledger_native_crash_loop';
  expect(await Promise.all([settle(share.invoke('read', {})), settle(share.invoke('read', {}))])).toEqual([failed, failed]);
  expect(await settle(share.invoke('read', {}))).toBe(failed);
  expect(lines('starts')).toHaveLength(3);
  expect(lines('calls')).toEqual([]);
  expect(journal.map((record) => record.code)).toEqual(['ledger_native_exit', 'ledger_native_exit', 'ledger_native_exit', 'ledger_native_crash_loop']);
  expect(journal.map((record) => record.fatal === true)).toEqual([false, false, false, true]);
});

test('exits of a started process and failed starts share one limit', async () => {
  const { share, journal } = attach(ledger(['serve', 'exit']));
  expect(await settle(share.invoke('read', {}))).toBe('answered');
  process.kill(owner.pid, 'SIGKILL');
  while (!journal.length) await new Promise((resolve) => setTimeout(resolve, 5));
  expect(await settle(share.invoke('read', {}))).toBe('mutation_runtime_unavailable: ledger_native_crash_loop');
  expect(lines('starts')).toHaveLength(3);
});

test('a process that can never serve is fatal at its first start', async () => {
  const { share, journal } = attach(ledger(['protocol', 'serve']));
  expect(await settle(share.invoke('read', {}))).toBe('mutation_runtime_unavailable: ledger_native_protocol');
  expect(await settle(share.invoke('read', {}))).toBe('mutation_runtime_unavailable: ledger_native_protocol');
  expect(lines('starts')).toHaveLength(1);
  expect(journal).toEqual([{ phase: 'ledger_native', state: 'failed', code: 'ledger_native_protocol', fatal: true }]);
  await owner.close();
  const binary = ledger(['serve']);
  chmodSync(binary, 0o644);
  const unexecutable = attach(binary);
  expect(await settle(unexecutable.share.invoke('read', {}))).toBe('mutation_runtime_unavailable: ledger_native_missing');
  expect(lines('starts')).toHaveLength(1);
});

test('closing the owner while a start is retried settles the waiting call', async () => {
  const { share } = attach(ledger(['exit', 'hang']));
  const waiting = settle(share.invoke('read', {}));
  while (lines('starts').length < 2) await new Promise((resolve) => setTimeout(resolve, 5));
  await owner.close();
  expect(await waiting).toBe('mutation_runtime_unavailable: undefined');
  expect(lines('starts')).toHaveLength(2);
});

test('a waiting call its caller aborts is never sent to the process a retry started', async () => {
  const { share } = attach(ledger(['exit', 'serve']));
  const controller = new AbortController();
  const waiting = settle(withExecutionAdmission({}, () => share.invoke('read', {}), { signal: controller.signal }));
  controller.abort(Object.assign(new Error('stopped'), { code: 'stopped' }));
  expect(await waiting).toBe('stopped: undefined');
  await share.invoke('read', {});
  expect(lines('calls')).toHaveLength(1);
});
