// The product host and its ledger process (plan packages L3i and X2b): the
// host of session-mutation-host.js runs the ledger in devryan-ledger
// (session-mutation-native.js), with no worker and no fallback, wherever the
// ledger does not run inline. The host tests run on it whole
// (scripts/ledger-native/host-tests.mjs); the rest is what only a process
// has: the binary located once, inline hosts starting nothing, the binary's
// checks and each start failure as a fatal error journaled once and reported
// by every later call, restarts after a kill mid-call, inside a callback or
// at a point of the owner lock, a dead process's owner lock reclaimed (also
// between two hosts), the crash-loop limit as a fatal error, any default
// locale, and no process left behind. The binaries are LEDGER_NATIVE_LEDGER
// and LEDGER_NATIVE_LEDGER_HOOKS (the verify sets them) or built here.
// Protocol 2 (X2d-2): the session change service on the same process, one
// owner shared by both hosts (native-ledger-owner.js), answered by the
// test-hooks build's stub change service from a script: `changes.open`
// first and again after a restart, every host observer answered, input
// streams pulled, returned early and aborted, the owner's fatal failure and
// an exit shared by both services, and the child ended by the last share
// (the stub serves an open that carries `script`). X2d-3a to X2d-3d: the product
// build serves every change method (read path, capture, receipts and executions, summaries, restore, deletion); with
// the registry given the ledger's storage (provideNativeLedgerStorage), the
// change service starts the child alone, either host shares the other's
// process, and the shared fate holds for a process the change call started.
// `LEDGER_NATIVE_HOST_LIB` runs the tests against a copy of the product's lib
// (host-planted.mjs plants bugs in one).
import assert from 'node:assert/strict';
import { AsyncLocalStorage } from 'node:async_hooks';
import { execFile, execFileSync, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { appendFileSync, chmodSync, existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import process from 'node:process';
import { after, before, describe, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { promisify } from 'node:util';

import { LEDGER_HOOKS_VARIABLE, LEDGER_VARIABLE, buildLedgerBinaries, writeLedgerProvenance } from '../build-ledger-native.mjs';
import { provisionLedger, writeLauncher } from './host-fixture.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repository = path.resolve(here, '../..');
const lib = process.env.LEDGER_NATIVE_HOST_LIB ? path.resolve(process.env.LEDGER_NATIVE_HOST_LIB) : path.join(repository, 'packages/harness-runtime/lib');
const hostURL = pathToFileURL(path.join(lib, 'session-mutation-host.js')).href;
const { createSessionMutationHost } = await import(hostURL);
const transport = await import(pathToFileURL(path.join(lib, 'session-mutation-native.js')).href);
const { createNativeSessionChangeService } = await import(pathToFileURL(path.join(lib, 'session-change-native.js')).href);
const { withExecutionAdmission } = await import(pathToFileURL(path.join(lib, 'execution-admission.js')).href);
const preload = path.join(repository, 'scripts/test-isolation-preload.mjs');
const fake = path.join(here, 'host-fake-ledger.mjs');
const execute = promisify(execFile);

let dispose = () => {};
let plain = null, hooks = null, place = null;
before(async () => {
  let built = process.env[LEDGER_VARIABLE], builtHooks = process.env[LEDGER_HOOKS_VARIABLE];
  if (!built || !builtHooks) ({ binaries: { plain: built, hooks: builtHooks }, dispose } = buildLedgerBinaries());
  for (const binary of [built, builtHooks]) assert.ok(existsSync(binary), `${binary} does not exist; build it with: node scripts/build-ledger-native.mjs --verify`);
  // Inside the test's private HOME: the isolation preload admits a path variable only there.
  place = mkdtempSync(path.join(process.env.HOME, 'ledger-native-host-'));
  plain = await provisionLedger({ dir: path.join(place, 'plain'), binary: built });
  // The test-hooks build serving the ledger: its crash points (LEDGER_DUAL_RUN_CRASH) stop it at a named step.
  hooks = await provisionLedger({ dir: path.join(place, 'hooks'), binary: builtHooks, args: ['--runtime=ledger'] });
});
after(() => { if (place) rmSync(place, { recursive: true, force: true }); dispose(); });

/** Runs `action` with these variables set (undefined: removed), then restores them. */
const withEnv = (vars, action) => {
  const saved = Object.fromEntries(Object.keys(vars).map((name) => [name, process.env[name]]));
  const apply = (values) => { for (const [name, value] of Object.entries(values)) { if (value === undefined) delete process.env[name]; else process.env[name] = value; } };
  apply(vars);
  try { return action(); } finally { apply(saved); }
};
/** A host created with `binary` named; the environment is restored right after, so no call reads the name. */
const nativeHost = (options, binary = plain) => {
  const journal = [];
  const host = withEnv({ DEVRYAN_LEDGER_NATIVE_PATH: binary },
    () => createSessionMutationHost({ ...options, onDiagnostic: (record) => { journal.push(record); options.onDiagnostic?.(record); } }));
  return { host, journal, native: () => journal.filter((record) => record.phase === 'ledger_native') };
};
/** The record a fatal failure journals, once. */
const fatalRecord = (code, detail = {}) => ({ phase: 'ledger_native', state: 'failed', code, fatal: true, ...detail });
/** The records of an owner whose every start fails with `code`: three failed starts, then the limit. */
const failedStartRecords = (code) => [...Array(3).fill({ phase: 'ledger_native', state: 'failed', code }), fatalRecord('ledger_native_crash_loop', { exits: 3, windowMs: 600_000 })];
/** What every call of a host that failed fatally with `code` answers. */
const fatalAnswer = (code) => ({ ok: false, code: 'mutation_runtime_unavailable', status: 503, cause: code, message: 'mutation_runtime_unavailable' });

const processes = () => execFileSync('ps', ['-A', '-o', 'pid=,ppid=,command='], { encoding: 'utf8' }).split('\n').map((line) => line.trim().match(/^(\d+)\s+(\d+)\s+(.*)$/))
  .filter(Boolean).map(([, pid, ppid, command]) => ({ pid: Number(pid), ppid: Number(ppid), command }));
/** Live children of this process started from `dir` (a ledger copy or launcher there). */
const ledgerPids = (dir = place) => processes().filter((row) => row.ppid === process.pid && row.command.includes(dir)).map((row) => row.pid);
const alive = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };
const until = async (check, what, ms = 10_000) => {
  const deadline = Date.now() + ms;
  for (;;) { const value = check(); if (value) return value; if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`); await new Promise((resolve) => setTimeout(resolve, 5)); }
};
const within = (promise, ms, what) => {
  let timer;
  return Promise.race([promise, new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(`${what} did not settle within ${ms} ms`)), ms); })]).finally(() => clearTimeout(timer));
};
const settle = (promise) => promise.then((value) => ({ ok: true, value }), (error) => ({ ok: false, code: error.code, status: error.status, cause: error.cause?.code, message: error.message }));

const project = async (files = 3) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-native-host-'));
  const directory = path.join(root, 'project'), storage = path.join(root, 'private');
  await fs.mkdir(directory);
  await execute('git', ['init', '--quiet', directory]);
  for (let index = 0; index < files; index += 1) {
    await fs.mkdir(path.join(directory, `d${index % 4}`), { recursive: true });
    await fs.writeFile(path.join(directory, `d${index % 4}`, `f${index}.txt`), `line ${index}\n`);
  }
  return { root, directory, storage, remove: () => fs.rm(root, { recursive: true, force: true }) };
};
const scope = (fixture, callID, user = 'u1') => ({ directory: fixture.directory, sessionID: 's', userMessageID: user, messageID: `${user}-assistant`, callID });
/** One confined edit published, with its receipt bytes: the files and bytes it returns. */
const edit = async (host, fixture, callID, text = 'edited\n') => {
  const lease = await host.begin(scope(fixture, callID, `u-${callID}`));
  await host.claimLease({ directory: fixture.directory, token: lease.token, kind: 'process' });
  await fs.appendFile(path.join(lease.viewDirectory, 'd0', 'f0.txt'), text);
  await fs.writeFile(path.join(path.dirname(lease.viewDirectory), 'termination.json'),
    JSON.stringify({ terminated: true, confined: true, exitCode: 0, cancelled: false }), { flag: 'wx', mode: 0o600 });
  const published = await host.finish({ directory: fixture.directory, token: lease.token });
  const receipt = await host.executionReceipt({ directory: fixture.directory, token: lease.token });
  const bytes = [];
  for (const file of receipt.files) { const chunks = []; for await (const chunk of file.after.byteStream) chunks.push(chunk); bytes.push(Buffer.concat(chunks).toString()); }
  await host.cleanupLease({ directory: fixture.directory, token: lease.token });
  return { files: published.files, bytes };
};
// The ledger's owner lock (a first call may die holding it before the ledger's Git directory exists).
const lockPath = (storage) => { for (const name of readdirSync(storage)) if (existsSync(path.join(storage, name, 'owner.lock'))) return path.join(storage, name, 'owner.lock'); return null; };
const readLock = (storage) => { try { return JSON.parse(readFileSync(lockPath(storage), 'utf8')); } catch { return null; } };
/** A launcher in its own folder under the test's place, with provenance. */
const launcher = (name, command, args, { before: prelude = '', build = 'ledger+launcher' } = {}) => {
  const dir = mkdtempSync(path.join(place, `${name}-`));
  const target = writeLauncher(path.join(dir, 'devryan-ledger'), command, args, { before: prelude });
  writeLedgerProvenance(target, { build });
  return target;
};

describe('the native transport', () => {
  test('the host answers on its ledger process; the binary is located once, when the host is created', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const { host, native } = nativeHost({ directory: fixture.storage });
    // Read at the first start or per call, the location would now name a missing binary.
    process.env.DEVRYAN_LEDGER_NATIVE_PATH = path.join(place, 'absent', 'devryan-ledger');
    t.after(() => { delete process.env.DEVRYAN_LEDGER_NATIVE_PATH; });
    assert.deepEqual(await host.projectDirectories(), []);
    const [pid] = ledgerPids(path.dirname(plain));
    assert.ok(pid, 'a devryan-ledger child of this process');
    assert.deepEqual(await edit(host, fixture, 'edit'), { files: [{ path: 'd0/f0.txt', status: 'modified' }], bytes: ['line 0\nedited\n'] });
    assert.deepEqual(ledgerPids(path.dirname(plain)), [pid], 'every call on the one process');
    const status = await host.workerStatus();
    assert.deepEqual(Object.keys(status), ['running', 'pendingCalls', 'heapUsedMB', 'heapTotalMB']);
    assert.equal(status.running, true);
    assert.equal(status.pendingCalls, 0);
    assert.ok(Number.isInteger(status.heapUsedMB) && status.heapUsedMB > 0 && status.heapTotalMB >= status.heapUsedMB, JSON.stringify(status));
    assert.deepEqual(native(), []);
    await host.close();
    assert.equal(alive(pid), false, 'close() ends the process');
    assert.equal((await host.workerStatus()).running, false);
    await assert.rejects(host.projectDirectories(), (error) => error.code === 'mutation_runtime_unavailable' && error.status === 503);
  });

  test('under Bun too the host runs devryan-ledger, journals no failure and leaves no process; an injected Git runner is refused', async (t) => {
    // Before X2w a Bun host, DEVRYAN_LEDGER_WORKER=0 and an injected Git runner kept the JavaScript ledger inline.
    const fixture = await project();
    t.after(fixture.remove);
    const script = path.join(fixture.root, 'bun-host.mjs');
    writeFileSync(script, `
      import { execFileSync } from 'node:child_process';
      import { appendFileSync, writeFileSync } from 'node:fs';
      import path from 'node:path';
      const [hostURL, storage, directory] = process.argv.slice(2);
      const { createSessionMutationHost } = await import(hostURL);
      const journal = [];
      const host = createSessionMutationHost({ directory: storage, onDiagnostic: (record) => journal.push([record.phase, record.state, record.code ?? null]) });
      const scope = { directory, sessionID: 's', userMessageID: 'u', messageID: 'u-a', callID: 'c' };
      await host.projectDirectories();
      const rows = execFileSync('ps', ['-A', '-o', 'pid=,ppid=,command='], { encoding: 'utf8' }).split('\\n').map((line) => line.trim().split(/\\s+/));
      const child = rows.find((row) => Number(row[1]) === process.pid && row.slice(2).join(' ').includes('devryan-ledger'));
      const lease = await host.begin(scope);
      await host.claimLease({ directory, token: lease.token, kind: 'process' });
      appendFileSync(path.join(lease.viewDirectory, 'd0', 'f0.txt'), 'edited\\n');
      writeFileSync(path.join(path.dirname(lease.viewDirectory), 'termination.json'), JSON.stringify({ terminated: true, confined: true, exitCode: 0, cancelled: false }), { flag: 'wx', mode: 0o600 });
      const finished = await host.finish({ directory, token: lease.token });
      await host.cleanupLease({ directory, token: lease.token });
      await host.close();
      let alive = true;
      try { process.kill(Number(child?.[0]), 0); } catch { alive = false; }
      console.log(JSON.stringify({ bun: typeof process.versions.bun === 'string', ledger: child?.[2] ?? null, alive,
        native: journal.filter(([phase]) => phase === 'ledger_native'), files: finished.files }));`);
    const env = { ...process.env, DEVRYAN_LEDGER_NATIVE_PATH: plain };
    const { stdout } = await execute('bun', [script, hostURL, path.join(fixture.root, 'private-bun'), fixture.directory], { env, timeout: 120_000 })
      .catch((error) => { throw new Error(`the Bun host child failed: ${error.stderr || error.message}`); });
    assert.deepEqual(JSON.parse(stdout.trim().split('\n').at(-1)), { bun: true, ledger: plain, alive: false, native: [], files: [{ path: 'd0/f0.txt', status: 'modified' }] });
    // A Git runner reaches only the JavaScript ledger: refused, never silently dropped.
    assert.throws(() => withEnv({ DEVRYAN_LEDGER_NATIVE_PATH: plain }, () => createSessionMutationHost({ directory: fixture.storage, gitRunner: {} })),
      (error) => error instanceof TypeError && error.code === 'mutation_host_option_unsupported');
  });

  test('the ledger process writes nothing to its host\'s stderr, on its calls or when the host closes it (the end of its stdin), as the worker wrote nothing (X2b-fix 4)', async (t) => {
    // The product build: the host's stderr is inherited, and the native graphs assert their server's stderr is empty.
    const fixture = await project();
    t.after(fixture.remove);
    const script = path.join(fixture.root, 'quiet-host.mjs');
    writeFileSync(script, `
      const [hostURL, storage, directory] = process.argv.slice(2);
      const { createSessionMutationHost } = await import(hostURL);
      const host = createSessionMutationHost({ directory: storage });
      await host.projectDirectories();
      await host.registerPrompt({ directory, sessionID: 's', userMessageID: 'u' });
      await host.close();
      console.log('done');`);
    const env = { ...process.env, DEVRYAN_LEDGER_NATIVE_PATH: plain };
    const { stdout, stderr } = await execute(process.execPath, [script, hostURL, path.join(fixture.root, 'private-quiet'), fixture.directory], { env, timeout: 120_000 });
    assert.equal(stdout.trim(), 'done');
    assert.equal(stderr, '');
  });

  test('a process killed in the middle of a call fails it with mutation_runtime_unavailable; the next call starts a new process', async (t) => {
    const fixture = await project(400);
    t.after(fixture.remove);
    const { host, native } = nativeHost({ directory: fixture.storage });
    t.after(() => host.close());
    await host.projectDirectories();
    const [first] = ledgerPids(path.dirname(plain));
    const building = settle(host.begin(scope(fixture, 'killed')));
    process.kill(first, 'SIGKILL');
    assert.deepEqual(await building, { ok: false, code: 'mutation_runtime_unavailable', status: 503, cause: 'worker_exit', message: 'mutation_runtime_unavailable' });
    assert.deepEqual(native(), [{ phase: 'ledger_native', state: 'failed', code: 'ledger_native_exit', signal: 'SIGKILL' }]);
    const lease = await host.begin(scope(fixture, 'next'));
    assert.equal(lease.state, 'ready');
    assert.equal(await fs.readFile(path.join(lease.viewDirectory, 'd3', 'f399.txt'), 'utf8'), 'line 399\n');
    const [second] = ledgerPids(path.dirname(plain));
    assert.ok(second && second !== first, 'a new process');
    assert.equal(native().length, 1);
  });

  test('a process killed inside a callback while it holds owner.lock: the next call reclaims the lock, and the dead call\'s late answer never reaches the new process', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const { host, native } = nativeHost({ directory: fixture.storage });
    t.after(() => host.close());
    await host.registerPrompt({ directory: fixture.directory, sessionID: 's', userMessageID: 'u1' });
    const { revision } = await host.nativeAdmissionState({ directory: fixture.directory, sessionID: 's' });
    let openGate, killed = null, dyingChecks = 0;
    const gate = new Promise((resolve) => { openGate = resolve; });
    // The dying call's guard: once the lock names its process, kill it. Its
    // answer (a refusal) is sent only when the next process waits on the
    // callback of the same number (each process numbers its callbacks from
    // 1, and each call here is its process's only caller), so an answer sent
    // to the wrong process would be taken for that one.
    const dying = { admissionRevision: revision, assertCurrent: async () => {
      dyingChecks += 1;
      const owner = readLock(fixture.storage);
      if (killed || !owner) return;
      const [pid] = ledgerPids(path.dirname(plain));
      if (owner.pid !== pid) return;
      killed = { pid, owner, at: dyingChecks };
      process.kill(pid, 'SIGKILL');
      await gate;
      throw Object.assign(new Error('stale_answer'), { code: 'stale_answer' });
    } };
    const first = await settle(host.cancelUnstartedCall({ ...scope(fixture, 'dying'), requireAbsent: true, guard: dying }));
    assert.ok(killed, 'the guard ran while the process held owner.lock');
    assert.notEqual(killed.owner.pid, process.pid, 'the native process\'s lock names its own pid, not the host\'s');
    assert.deepEqual([first.ok, first.code, first.cause], [false, 'mutation_runtime_unavailable', 'worker_exit']);
    assert.deepEqual(readLock(fixture.storage), killed.owner, 'the dead process\'s lock is still there');
    let checks = 0;
    const next = { admissionRevision: revision, assertCurrent: async () => {
      checks += 1;
      if (checks === killed.at) { openGate(); await new Promise((resolve) => setTimeout(resolve, 100)); }
    } };
    const started = Date.now();
    const second = await settle(host.cancelUnstartedCall({ ...scope(fixture, 'next'), requireAbsent: true, guard: next }));
    openGate();
    assert.equal(second.ok, true, JSON.stringify(second));
    assert.ok(checks >= 3 && checks >= killed.at, `the next call reached the callback the dead one died in (${checks} checks, died at ${killed.at})`);
    assert.ok(Date.now() - started < 10_000, `the dead owner's lock was reclaimed at a retry, not after the 30 s lock timeout (${Date.now() - started} ms)`);
    assert.equal(readLock(fixture.storage), null, 'no lock left behind');
    assert.deepEqual(native(), [{ phase: 'ledger_native', state: 'failed', code: 'ledger_native_exit', signal: 'SIGKILL' }]);
    const outcomes = await host.executionOutcomes({ directory: fixture.directory, sessionID: 's', calls: [{ messageID: 'u1-assistant', callID: 'next' }] });
    assert.deepEqual(outcomes.map((row) => row.outcome), ['never_started']);
  });

  // Replaces the worker's owner-lock tests (scripts/harness-session-mutation-host.test.mjs before X2b): the process dies at each
  // stage of its owner lock, stopped by the test-hooks build's own crash points (LEDGER_DUAL_RUN_CRASH, read when it starts).
  for (const { point, holds } of [{ point: 'owner-lock:before' }, { point: 'owner-lock:after', holds: true }, { point: 'project-write:before', holds: true }]) {
    test(`a process killed at ${point} leaves no lock once the next call ran; the next call through the same host succeeds`, async (t) => {
      const fixture = await project();
      t.after(fixture.remove);
      const marker = path.join(place, `crash-${randomUUID()}`);
      const { host, native } = withEnv({ LEDGER_DUAL_RUN_CRASH: JSON.stringify({ point, nth: 1, marker }) }, () => {
        const created = nativeHost({ directory: fixture.storage }, hooks);
        // The first process starts here, with the crash point in its environment; a restart reads the restored one.
        return { ...created, started: created.host.projectDirectories() };
      });
      t.after(() => host.close());
      let died;
      if (point === 'project-write:before') {
        const lease = await host.begin(scope(fixture, 'edit', 'u-edit'));
        await host.claimLease({ directory: fixture.directory, token: lease.token, kind: 'process' });
        await fs.appendFile(path.join(lease.viewDirectory, 'd0', 'f0.txt'), 'edited\n');
        await fs.writeFile(path.join(path.dirname(lease.viewDirectory), 'termination.json'),
          JSON.stringify({ terminated: true, confined: true, exitCode: 0, cancelled: false }), { flag: 'wx', mode: 0o600 });
        died = await settle(host.finish({ directory: fixture.directory, token: lease.token }));
      } else died = await settle(host.begin(scope(fixture, 'dies')));
      const reached = JSON.parse(readFileSync(marker, 'utf8'));
      assert.equal(reached.point, point);
      assert.deepEqual([died.ok, died.code, died.cause], [false, 'mutation_runtime_unavailable', 'worker_exit'], JSON.stringify(died));
      const left = readLock(fixture.storage);
      if (holds) assert.equal(left?.pid, reached.pid, 'the dead process\'s lock names the process, not its host');
      const started = Date.now();
      const next = await settle(host.begin(scope(fixture, 'next')));
      assert.equal(next.ok, true, JSON.stringify(next));
      assert.ok(Date.now() - started < 10_000, `reclaimed at a retry, not after the 30 s lock timeout (${Date.now() - started} ms)`);
      assert.equal(readLock(fixture.storage), null, 'no lock left behind');
      assert.deepEqual(native(), [{ phase: 'ledger_native', state: 'failed', code: 'ledger_native_exit', signal: 'SIGKILL' }]);
    });
  }

  test('two hosts on one ledger: the lock a dead process of one host left is reclaimed by the other host\'s call', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const marker = path.join(place, `crash-${randomUUID()}`);
    const first = withEnv({ LEDGER_DUAL_RUN_CRASH: JSON.stringify({ point: 'owner-lock:after', nth: 1, marker }) }, () => {
      const created = nativeHost({ directory: fixture.storage }, hooks);
      created.host.projectDirectories();
      return created;
    });
    const second = nativeHost({ directory: fixture.storage }, hooks);
    t.after(() => Promise.all([first.host.close(), second.host.close()]));
    await second.host.projectDirectories();
    const died = await settle(first.host.begin(scope(fixture, 'dies')));
    assert.deepEqual([died.ok, died.cause], [false, 'worker_exit'], JSON.stringify(died));
    const reached = JSON.parse(readFileSync(marker, 'utf8'));
    assert.equal(readLock(fixture.storage)?.pid, reached.pid, 'the dead process of the first host holds the lock');
    const started = Date.now();
    const next = await settle(second.host.begin(scope(fixture, 'other-host')));
    assert.equal(next.ok, true, JSON.stringify(next));
    assert.ok(Date.now() - started < 10_000, `${Date.now() - started} ms`);
    assert.equal(readLock(fixture.storage), null);
    assert.deepEqual(second.native(), [], 'the second host\'s process lives on');
    assert.equal((await settle(first.host.begin(scope(fixture, 'first-again')))).ok, true, 'the first host restarts its process');
  });

  test('concurrent calls each run their own input guards, in their own caller\'s context', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const { host, native } = nativeHost({ directory: fixture.storage });
    t.after(() => host.close());
    const caller = new AsyncLocalStorage();
    await host.registerPrompt({ directory: fixture.directory, sessionID: 's', userMessageID: 'u1' });
    const { revision } = await host.nativeAdmissionState({ directory: fixture.directory, sessionID: 's' });
    const seen = { a: [], b: [] };
    const guard = (label) => ({ admissionRevision: revision, assertCurrent: async () => {
      seen[label].push(caller.getStore());
      if (caller.getStore() !== label) throw Object.assign(new Error('native_permit_revoked'), { code: 'native_permit_revoked' });
      await new Promise((resolve) => setTimeout(resolve, 2));
    } });
    const [a, b] = await Promise.all(['a', 'b'].map((label) => caller.run(label, () => settle(host.cancelUnstartedCall({ ...scope(fixture, `call-${label}`), requireAbsent: true, guard: guard(label) })))));
    assert.deepEqual([a.ok, b.ok], [true, true], JSON.stringify({ a, b }));
    assert.ok(seen.a.length >= 3 && seen.a.every((store) => store === 'a'), JSON.stringify(seen));
    assert.ok(seen.b.length >= 3 && seen.b.every((store) => store === 'b'), JSON.stringify(seen));
    assert.deepEqual(native(), []);
  });

  test('a process that exits before ready is a fatal error at its third start: reported by every call, never started again', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const counter = path.join(place, `starts-${randomUUID()}`);
    const binary = launcher('exits', '/bin/false', [], { before: `echo start >> '${counter}'\nexit 3\n` });
    const { host, native } = nativeHost({ directory: fixture.storage }, binary);
    t.after(() => host.close());
    // Calls made while a start runs wait for it and for the next ones, then report the limit.
    const waiting = await Promise.all([settle(host.projectDirectories()), settle(host.begin(scope(fixture, 'edit')))]);
    assert.deepEqual(waiting, [fatalAnswer('ledger_native_crash_loop'), fatalAnswer('ledger_native_crash_loop')]);
    for (let index = 0; index < 3; index += 1) assert.deepEqual(await settle(host.projectDirectories()), fatalAnswer('ledger_native_crash_loop'));
    assert.equal(readFileSync(counter, 'utf8'), 'start\n'.repeat(3), 'three starts in the host\'s life');
    assert.deepEqual(native(), failedStartRecords('ledger_native_exit'));
    const error = await host.projectDirectories().catch((failure) => failure);
    assert.match(error.cause.message, /devryan-ledger failed: ledger_native_crash_loop/);
    assert.deepEqual(await host.workerStatus(), { running: false, pendingCalls: 0, heapUsedMB: null, heapTotalMB: null });
    assert.deepEqual(ledgerPids(path.dirname(binary)), []);
    assert.equal(existsSync(fixture.storage), false, 'no ledger was written by anything');
  });

  // `protocol`: a protocol 1 binary (before the change service) is refused; `changes`: a binary missing one `changes.*` name is (X2d-2).
  for (const [mode, code] of [['protocol', 'ledger_native_protocol'], ['build', 'ledger_native_build'], ['methods', 'ledger_native_methods'],
    ['changes', 'ledger_native_methods'], ['corrupt', 'ledger_native_corrupt'], ['chatty', 'ledger_native_handshake']]) {
    test(`a handshake that fails (${mode}) is refused: ${code}, a fatal error every call reports`, async (t) => {
      const fixture = await project();
      t.after(fixture.remove);
      const binary = launcher(mode, process.execPath, [fake, mode, 'ledger+fake-methods'], { build: ['methods', 'changes'].includes(mode) ? 'ledger+fake-methods' : 'ledger+launcher' });
      const { host, native } = nativeHost({ directory: fixture.storage, nativeReadyTimeoutMs: 30_000 }, binary);
      t.after(() => host.close());
      // Bounded: a handshake that wrongly passes leaves the call with a fake that never answers.
      assert.deepEqual(await within(settle(host.projectDirectories()), 20_000, 'the call on the refused start'), fatalAnswer(code));
      assert.deepEqual(await settle(host.projectDirectories()), fatalAnswer(code));
      assert.deepEqual(native(), [fatalRecord(code)]);
      await until(() => ledgerPids(path.dirname(binary)).length === 0, 'the refused process to end');
    });
  }

  test('a process that is never ready is started three times, then a fatal error every call reports', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const binary = launcher('hang', process.execPath, [fake, 'hang', 'ledger+fake-methods']);
    const { host, native } = nativeHost({ directory: fixture.storage, nativeReadyTimeoutMs: 500 }, binary);
    t.after(() => host.close());
    for (let index = 0; index < 2; index += 1) {
      assert.deepEqual(await within(settle(host.projectDirectories()), 20_000, 'the call on the starts never ready'), fatalAnswer('ledger_native_crash_loop'));
    }
    assert.deepEqual(native(), failedStartRecords('ledger_native_ready_timeout'));
    await until(() => ledgerPids(path.dirname(binary)).length === 0, 'the refused processes to end');
  });

  test('every start passes the handshake again: a restart into a process that answers another build is a fatal error', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const real = path.join(path.dirname(plain), 'devryan-ledger');
    const build = JSON.parse(readFileSync(`${plain}.json`, 'utf8')).build;
    const binary = launcher('restart', real, [], { build });
    const { host, native } = nativeHost({ directory: fixture.storage }, binary);
    t.after(() => host.close());
    await host.projectDirectories();
    const [pid] = ledgerPids(path.dirname(plain));
    assert.ok(pid);
    // The same file now starts a process with another identity (selection hashed it once, before the first start).
    writeLauncher(binary, process.execPath, [fake, 'build']);
    process.kill(pid, 'SIGKILL');
    await until(() => native().length === 1, 'the exit to be journaled');
    const answered = await within(settle(host.projectDirectories()), 20_000, 'the call after the restart');
    assert.deepEqual(answered, fatalAnswer('ledger_native_build'));
    assert.deepEqual(native(), [{ phase: 'ledger_native', state: 'failed', code: 'ledger_native_exit', signal: 'SIGKILL' }, fatalRecord('ledger_native_build')]);
    assert.deepEqual(await settle(host.projectDirectories()), fatalAnswer('ledger_native_build'));
    await until(() => ledgerPids(path.dirname(binary)).length === 0, 'the refused process to end');
  });

  test('the selection checks refuse a missing, unexecutable, unprovenanced or altered binary', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const valid = launcher('valid', '/bin/false', []);
    const altered = launcher('altered', '/bin/false', []);
    appendFileSync(altered, '# changed after its provenance\n');
    const unexecutable = launcher('unexecutable', '/bin/false', []);
    chmodSync(unexecutable, 0o644);
    const unprovenanced = launcher('unprovenanced', '/bin/false', []);
    rmSync(`${unprovenanced}.json`);
    // A protocol 1 provenance: a binary from before the change service (X2d-2).
    const badProtocol = launcher('protocol1', '/bin/false', []);
    writeFileSync(`${badProtocol}.json`, JSON.stringify({ ...JSON.parse(readFileSync(`${badProtocol}.json`, 'utf8')), protocol: 1 }));
    const hooks = launcher('hooks', '/bin/false', [], { build: 'ledger+hooks+x' });
    const unported = launcher('unported', '/bin/false', [], { build: 'unported+x' });
    const eligibility = (binary, source = 'test', platform = 'darwin') => transport.nativeLedgerEligibility({ binary, source }, { platform }).code ?? 'ok';
    assert.equal(eligibility(valid), 'ok');
    assert.equal(eligibility(path.join(place, 'absent')), 'ledger_native_missing');
    assert.equal(eligibility(unexecutable), 'ledger_native_missing');
    assert.equal(eligibility(unprovenanced), 'ledger_native_provenance');
    assert.equal(eligibility(altered), 'ledger_native_hash');
    assert.equal(eligibility(badProtocol), 'ledger_native_protocol');
    assert.equal(eligibility(unported), 'ledger_native_build');
    assert.equal(eligibility(hooks), 'ok', 'a test may name a test-hooks build');
    assert.equal(eligibility(hooks, 'packaged'), 'ledger_native_build', 'the packaged binary is never a test-hooks build');
    assert.equal(eligibility(valid, 'packaged', 'linux'), 'ok', 'Linux is a product platform (devryan serve under Node)');
    assert.equal(eligibility(valid, 'test', 'linux'), 'ok');
    assert.equal(eligibility(valid, 'test', 'win32'), 'ledger_native_platform');
    assert.equal(eligibility(valid, 'packaged', 'freebsd'), 'ledger_native_platform');
    // Through a host: refused once, a fatal error every call reports, no process started.
    for (const [binary, code] of [[path.join(place, 'absent'), 'ledger_native_missing'], [altered, 'ledger_native_hash'], [unprovenanced, 'ledger_native_provenance'],
      [badProtocol, 'ledger_native_protocol'], [unported, 'ledger_native_build']]) {
      const storage = path.join(fixture.root, `private-${code}`);
      const { host, native } = nativeHost({ directory: storage }, binary);
      for (let index = 0; index < 3; index += 1) assert.deepEqual(await settle(host.projectDirectories()), fatalAnswer(code));
      assert.deepEqual(native(), [fatalRecord(code)]);
      assert.equal(existsSync(storage), false, `${code}: nothing wrote a ledger`);
      await host.close();
    }
    const refused = transport.nativeLedgerEligibility({ binary: valid, source: 'packaged' }, { platform: 'freebsd' });
    assert.deepEqual(refused, { ok: false, code: 'ledger_native_platform', detail: { platform: 'freebsd' } });
    // The packaged location: lib/native/devryan-ledger beside the host module, its provenance beside it.
    const packaged = transport.locateNativeLedger({});
    assert.equal(packaged.source, 'packaged');
    assert.equal(packaged.binary, path.join(lib, 'native', 'devryan-ledger'));
    assert.deepEqual(transport.locateNativeLedger({ DEVRYAN_LEDGER_NATIVE_PATH: valid }), { binary: valid, source: 'test' });
  });

  test('any default locale: a host whose default collation is Danish starts its ledger process (decision D25: both ledgers order by code unit)', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const script = `const { createSessionMutationHost } = await import(${JSON.stringify(hostURL)});
      const journal = [];
      const host = createSessionMutationHost({ directory: process.argv[1], onDiagnostic: (record) => journal.push(record) });
      const directories = await host.projectDirectories();
      const status = await host.workerStatus();
      await host.close();
      console.log(JSON.stringify({ locale: new Intl.Collator().resolvedOptions().locale, directories, running: status.running, journal: journal.filter((record) => record.phase === 'ledger_native') }));`;
    const { stdout } = await execute(process.execPath, ['--input-type=module', '-e', script, fixture.storage],
      { env: { ...process.env, LC_ALL: 'da_DK.UTF-8', LANG: 'da_DK.UTF-8', DEVRYAN_LEDGER_NATIVE_PATH: plain }, timeout: 120_000 });
    const result = JSON.parse(stdout.trim().split('\n').at(-1));
    assert.match(result.locale, /^da/);
    assert.deepEqual({ ...result, locale: undefined }, { locale: undefined, directories: [], running: true, journal: [] });
  });

  test('three exits of a started process within ten minutes: the next start is refused, a fatal error every call reports', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const { host, native } = nativeHost({ directory: fixture.storage });
    t.after(() => host.close());
    for (let round = 1; round <= 3; round += 1) {
      await host.projectDirectories();
      const [pid] = ledgerPids(path.dirname(plain));
      process.kill(pid, 'SIGKILL');
      await until(() => native().length === round, `exit ${round} to be journaled`);
    }
    const crashLoop = fatalAnswer('ledger_native_crash_loop');
    assert.deepEqual(await settle(host.begin(scope(fixture, 'after'))), crashLoop);
    assert.deepEqual(await settle(host.projectDirectories()), crashLoop);
    assert.deepEqual(native().map((record) => record.code), ['ledger_native_exit', 'ledger_native_exit', 'ledger_native_exit', 'ledger_native_crash_loop']);
    assert.deepEqual(native().at(-1), fatalRecord('ledger_native_crash_loop', { exits: 3, windowMs: 600_000 }));
    assert.deepEqual(ledgerPids(path.dirname(plain)), [], 'no fourth process');
  });

  test('nothing is left running: a host process that exits, or is killed, takes its ledger process with it', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const script = (ending) => `const { execFileSync } = await import('node:child_process');
      const { createSessionMutationHost } = await import(${JSON.stringify(hostURL)});
      const host = createSessionMutationHost({ directory: process.argv[1] });
      await host.projectDirectories();
      const rows = execFileSync('ps', ['-A', '-o', 'pid=,ppid=,command='], { encoding: 'utf8' }).split('\\n').map((line) => line.trim().split(/\\s+/));
      const child = rows.find((row) => Number(row[1]) === process.pid && row.slice(2).join(' ').includes('devryan-ledger'));
      console.log(JSON.stringify({ pid: Number(child?.[0]) }));
      ${ending}`;
    for (const ending of ['process.exit(0);', 'setInterval(() => {}, 1000);']) {
      const host = spawn(process.execPath, ['--input-type=module', '-e', script(ending), fixture.storage],
        { env: { ...process.env, DEVRYAN_LEDGER_NATIVE_PATH: plain }, stdio: ['ignore', 'pipe', 'inherit'] });
      let output = '';
      host.stdout.on('data', (chunk) => { output += chunk; });
      const pid = await until(() => { try { return JSON.parse(output.split('\n')[0]).pid; } catch { return null; } }, 'the host child to report its ledger process', 60_000);
      assert.ok(Number.isInteger(pid) && pid > 0);
      if (ending.startsWith('setInterval')) host.kill('SIGKILL');
      await until(() => !alive(pid), `ledger process ${pid} to end after its host ${ending.startsWith('process.exit') ? 'exited' : 'was killed'}`, 5_000);
    }
  });

  test('the host tests pass on the ledger process', async () => {
    // A test runner of its own (node:test marks its children's environment).
    const env = { ...process.env, DEVRYAN_LEDGER_NATIVE_PATH: plain };
    delete env.NODE_TEST_CONTEXT;
    const { stdout } = await execute(process.execPath, [`--import=${pathToFileURL(preload).href}`, '--test', '--test-reporter=tap', path.join(here, 'host-tests.mjs')],
      { cwd: repository, env, timeout: 900_000, maxBuffer: 64 * 1024 * 1024 })
      .catch((error) => { throw new Error(`the host tests failed on the ledger process:\n${error.stdout}\n${error.stderr}`); });
    const count = (name) => Number(stdout.match(new RegExp(`^\\s*# ${name} (\\d+)$`, 'm'))?.[1]);
    assert.ok(count('tests') >= 9 && count('pass') === count('tests'), stdout.slice(-2000));
    assert.equal(count('fail'), 0);
    assert.equal(count('skipped'), 0);
  });

  test('the ledger\'s fault-injection tests pass on the test-hooks build (X2b-fix 6)', async () => {
    // Bun's runner, with the repository's bunfig preload, as the suites the tests came from.
    const env = { ...process.env, DEVRYAN_LEDGER_NATIVE_PATH: hooks };
    delete env.NODE_TEST_CONTEXT;
    const { stdout, stderr } = await execute('bun', ['test', './scripts/ledger-native/host-fault-tests.mjs'],
      { cwd: repository, env, timeout: 900_000, maxBuffer: 64 * 1024 * 1024 })
      .catch((error) => { throw new Error(`the fault tests failed on the test-hooks ledger:\n${error.stdout}\n${error.stderr}`); });
    const output = `${stdout}\n${stderr}`;
    const count = (name) => Number(output.match(new RegExp(`^\\s*(\\d+) ${name}$`, 'm'))?.[1] ?? 0);
    assert.equal(count('pass'), 16, output.slice(-2000));
    assert.equal(count('fail'), 0, output.slice(-2000));
    assert.equal(count('skip'), 0, output.slice(-2000));
  });
});

// The session change service on the ledger process (plan package X2d-2).
describe('the change service on the shared ledger process', () => {
  const location = (binary) => ({ binary, source: 'test' });
  /** A mutation host and a change service on one owner of `binary`; the host journals the owner's records. */
  const shared = (fixture, binary, changeOptions = {}) => {
    const owner = transport.privateNativeLedgerOwner(location(binary));
    const journal = [];
    const host = createSessionMutationHost({ directory: fixture.storage, ledgerOwner: owner, onDiagnostic: (record) => journal.push(record) });
    const changes = createNativeSessionChangeService({ directory: path.join(fixture.root, 'changes'), ...changeOptions }, { owner });
    return { owner, host, changes, native: () => journal.filter((record) => record.phase === 'ledger_native'), close: () => Promise.all([changes.close(), host.close()]) };
  };
  const changeFatal = (code) => ({ ok: false, code: 'session_changes_unavailable', status: 503, cause: code, message: 'session_changes_unavailable' });

  test('a change call before changes.open is refused by the process: session_changes_unavailable (503)', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const owner = transport.privateNativeLedgerOwner(location(hooks));
    // A service that never opens: every change call reaches the process unopened.
    // The mutation runtime's storage starts the process (the owner's workerData, which the mutation host gives).
    const raw = owner.attach({ name: 'raw', workerData: { directory: fixture.storage, observers: {} },
      unavailable: () => Object.assign(new Error('raw_unavailable'), { code: 'raw_unavailable' }) });
    t.after(() => raw.release());
    for (const method of ['changes.diff', 'changes.begin']) {
      const refused = await settle(raw.invoke(method, [{ sessionID: 's' }]));
      assert.deepEqual([refused.ok, refused.code, refused.status], [false, 'session_changes_unavailable', 503], JSON.stringify(refused));
    }
    // An open without a directory is refused too, and opens nothing.
    const invalid = await settle(raw.invoke('changes.open', [{ observers: {} }]));
    assert.deepEqual([invalid.code, invalid.status], ['invalid_change_directory', 400]);
    assert.equal((await settle(raw.invoke('changes.diff', [{}]))).code, 'session_changes_unavailable');
    assert.deepEqual(await raw.invoke('changes.open', [{ directory: fixture.root, observers: {}, script: {} }]), undefined);
    assert.deepEqual(await raw.invoke('changes.open', [{ directory: fixture.root, observers: {}, script: {} }]), undefined, 'idempotent');
    assert.deepEqual(await raw.invoke('changes.diff', [{ sessionID: 's' }]), [{ sessionID: 's' }], 'the stub answers a method its script does not name with its arguments');
  });

  test('the product build serves every change method: the read path, capture, receipts and executions, summaries, restore and deletion', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const { host, changes, native, close } = shared(fixture, plain);
    t.after(close);
    assert.deepEqual(await host.projectDirectories(), []);
    // The read path is the runtime's: its own refusal of a call without a directory, then real answers.
    const invalid = await changes.diff({ sessionID: 's' }).catch((error) => error);
    assert.deepEqual([invalid.code, invalid.status], ['invalid_change_directory', 400]);
    assert.equal(await changes.registerSession({ directory: fixture.directory, sessionID: 's' }), undefined);
    assert.equal(await changes.findCall({ directory: fixture.directory, sessionID: 's', callID: 'none' }), null);
    assert.deepEqual(await changes.unresolvedHistory({ directory: fixture.directory, sessionID: 's' }), { messages: [], more: false });
    // Capture is the runtime's too (plan package X2d-3b): the same refusal without a directory, a missing capture recorded, drain.
    const unscoped = await changes.begin({ sessionID: 's' }).catch((error) => error);
    assert.deepEqual([unscoped.code, unscoped.status], ['invalid_change_directory', 400]);
    assert.equal(await changes.finish({ directory: fixture.directory, sessionID: 's', messageID: 'm', callID: 'none' }), undefined);
    assert.equal(await changes.settleHistoricalCall({ directory: fixture.directory, sessionID: 's', callID: 'none' }), undefined);
    assert.equal(await changes.drain(), undefined);
    // Receipts and executions are the runtime's too (plan package X2d-3c): the batch check, a receipt recorded, an empty
    // import, an execution of a read-only tool skipped, and recordExecution's refusal without a directory.
    const unchecked = await changes.recordReceipt({ sessionID: 's' }).catch((error) => error);
    assert.deepEqual([unchecked.code, unchecked.status], ['invalid_change_receipt', 400]);
    assert.equal(await changes.recordReceipt({ directory: fixture.directory, sessionID: 's', messageID: 'm', callID: 'r', files: [{ path: 'receipt.txt', before: null, after: 'r\n' }] }), undefined);
    assert.equal(await changes.importHistorical([]), undefined);
    assert.equal(await changes.recordExecution({ directory: fixture.directory, sessionID: 's', messageID: 'm', callID: 'e', tool: 'read', phase: 'tool', state: 'completed' }), undefined);
    const undirected = await changes.recordExecution({ sessionID: 's' }).catch((error) => error);
    assert.deepEqual([undirected.code, undirected.status], ['invalid_change_directory', 400]);
    // Summaries, restore and deletion are the runtime's too (plan package X2d-3d): every change method is served.
    const unsummarized = await changes.summarize({ rootSessionID: 's' }).catch((error) => error);
    assert.deepEqual([unsummarized.code, unsummarized.status], ['invalid_change_directory', 400]);
    const summary = await changes.summarize({ directory: fixture.directory, rootSessionID: 's' });
    assert.equal(summary.rootSessionID, 's');
    assert.match(summary.revision, /^[a-f0-9]{64}$/);
    assert.equal((await changes.previewRestore({ directory: fixture.directory, rootSessionID: 's', summary })).revision, summary.revision);
    const unrestored = await changes.restore({ rootSessionID: 's' }).catch((error) => error);
    assert.deepEqual([unrestored.code, unrestored.status], ['invalid_change_directory', 400]);
    assert.equal(await changes.deleteSession('nobody'), undefined);
    assert.deepEqual(native(), []);
  });

  // The composition gives the registry the ledger's storage before either host is built (plan package X2d-3a).
  const withStorage = (t, fixture) => {
    transport.resetNativeLedgerStorage();
    transport.provideNativeLedgerStorage(fixture.storage);
    t.after(() => transport.resetNativeLedgerStorage());
    assert.throws(() => transport.provideNativeLedgerStorage(fixture.root), (error) => error.code === 'ledger_owner_conflict');
    assert.throws(() => transport.provideNativeLedgerStorage('relative'), TypeError);
    transport.provideNativeLedgerStorage(fixture.storage);
    return transport.processNativeLedgerOwner(location(plain));
  };
  const readCall = (changes, fixture) => changes.findCall({ directory: fixture.directory, sessionID: 's', callID: 'none' });

  test('with the registry given the storage, a change call starts the process alone and the mutation host then shares it', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const owner = withStorage(t, fixture);
    const changes = createNativeSessionChangeService({ directory: path.join(fixture.root, 'changes') }, { owner });
    t.after(() => changes.close());
    assert.equal(await readCall(changes, fixture), null);
    const pid = owner.pid;
    assert.ok(alive(pid), 'the change service started the process');
    const host = createSessionMutationHost({ directory: fixture.storage, ledgerOwner: owner });
    t.after(() => host.close());
    assert.deepEqual(await host.projectDirectories(), []);
    assert.equal(owner.pid, pid, 'one process for both services');
    assert.equal(await readCall(changes, fixture), null);
    await host.close();
    await changes.close();
    await until(() => !alive(pid), 'the process to end with the last share');
  });

  test('with the registry given the storage, the mutation host starts the process and a change call then shares it', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const owner = withStorage(t, fixture);
    const host = createSessionMutationHost({ directory: fixture.storage, ledgerOwner: owner });
    t.after(() => host.close());
    assert.deepEqual(await host.projectDirectories(), []);
    const pid = owner.pid;
    const changes = createNativeSessionChangeService({ directory: path.join(fixture.root, 'changes') }, { owner });
    t.after(() => changes.close());
    assert.equal(await readCall(changes, fixture), null);
    assert.equal(owner.pid, pid, 'one process for both services');
    await changes.close();
    await host.close();
    await until(() => !alive(pid), 'the process to end with the last share');
  });

  test('a process the change service started alone keeps the shared fate: its crash loop is fatal for both services', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const owner = withStorage(t, fixture);
    const journal = [];
    const changes = createNativeSessionChangeService({ directory: path.join(fixture.root, 'changes') }, { owner });
    const host = createSessionMutationHost({ directory: fixture.storage, ledgerOwner: owner, onDiagnostic: (record) => journal.push(record) });
    t.after(() => Promise.all([changes.close(), host.close()]));
    const native = () => journal.filter((record) => record.phase === 'ledger_native');
    for (let round = 1; round <= 3; round += 1) {
      // Every generation is started by a change call.
      assert.equal(await readCall(changes, fixture), null);
      process.kill(owner.pid, 'SIGKILL');
      await until(() => native().length === round, `exit ${round} to be journaled`);
    }
    assert.deepEqual(await settle(readCall(changes, fixture)), changeFatal('ledger_native_crash_loop'));
    assert.deepEqual(await settle(host.projectDirectories()), fatalAnswer('ledger_native_crash_loop'));
    assert.deepEqual(native().map((record) => record.code), ['ledger_native_exit', 'ledger_native_exit', 'ledger_native_exit', 'ledger_native_crash_loop']);
  });

  test('both services share one process: every host observer is answered, and the process ends only when the last share is released', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const seen = [];
    const { owner, host, changes, native } = shared(fixture, hooks, {
      onDiagnostic: (record) => { seen.push(['onDiagnostic', record]); return 'noted'; },
      onChange: (change) => { seen.push(['onChange', change]); return 'changed'; },
      previewOwned: async (proof) => { seen.push(['previewOwned', proof]); return { owned: true }; },
      restoreOwned: async (proof) => { seen.push(['restoreOwned', proof]); await new Promise((resolve) => setTimeout(resolve, 5)); return 'restored'; },
      script: { begin: [
        { op: 'emit', observer: 'changes.onDiagnostic', payload: { stage: 'begin' }, as: 'diagnostic' },
        { op: 'emit', observer: 'changes.onChange', payload: { kind: 'edit' }, as: 'change' },
        { op: 'emit', observer: 'changes.previewOwned', payload: { proof: 1 }, as: 'preview' },
        { op: 'emit', observer: 'changes.restoreOwned', payload: { proof: 2 }, as: 'restore' },
        { op: 'return', value: { $stub: 'regs' } },
      ] },
    });
    assert.deepEqual(await host.projectDirectories(), []);
    const { pid } = owner;
    assert.ok(alive(pid));
    assert.deepEqual(await changes.begin({ sessionID: 's' }), { args: [{ sessionID: 's' }], diagnostic: 'noted', change: 'changed', preview: { owned: true }, restore: 'restored' });
    assert.deepEqual(seen, [['onDiagnostic', { stage: 'begin' }], ['onChange', { kind: 'edit' }], ['previewOwned', { proof: 1 }], ['restoreOwned', { proof: 2 }]]);
    assert.equal(owner.pid, pid, 'one process serves both');
    assert.equal((await changes.workerStatus()).running, true);
    // The change service's release leaves the mutation host's process running.
    await changes.close();
    assert.equal(alive(pid), true);
    assert.deepEqual(await host.projectDirectories(), []);
    assert.equal((await settle(changes.diff({}))).code, 'session_changes_unavailable', 'a released service answers nothing');
    // The last share's release ends it.
    await host.close();
    await until(() => !alive(pid), 'the process to end after the last release');
    assert.equal((await settle(host.projectDirectories())).code, 'mutation_runtime_unavailable');
    assert.deepEqual(native(), []);
  });

  test('one owner per host process: both hosts take the same one, another binary is refused, and a new owner follows the last release', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const first = transport.processNativeLedgerOwner(location(hooks));
    assert.equal(transport.processNativeLedgerOwner(location(hooks)), first);
    assert.throws(() => transport.processNativeLedgerOwner(location(plain)), (error) => error.code === 'ledger_owner_conflict');
    const host = createSessionMutationHost({ directory: fixture.storage, ledgerOwner: first });
    const changes = createNativeSessionChangeService({ directory: path.join(fixture.root, 'changes'), script: {} }, { owner: first });
    assert.throws(() => createNativeSessionChangeService({ directory: fixture.root }, { owner: first }), (error) => error.code === 'ledger_owner_service_taken');
    assert.throws(() => createNativeSessionChangeService({ directory: fixture.root }, {}), (error) => error.code === 'ledger_owner_required');
    await host.projectDirectories();
    assert.deepEqual(await changes.diff({ a: 1 }), [{ a: 1 }]);
    const pid = first.pid;
    await host.close();
    assert.equal(first.closed, false);
    assert.equal(transport.processNativeLedgerOwner(location(hooks)), first, 'still the process\'s owner while a share remains');
    await changes.close();
    assert.equal(first.closed, true);
    await until(() => !alive(pid), 'the process to end');
    const next = transport.processNativeLedgerOwner(location(plain));
    assert.notEqual(next, first);
    const again = createSessionMutationHost({ directory: fixture.storage, ledgerOwner: next });
    assert.deepEqual(await again.projectDirectories(), []);
    await again.close();
  });

  test('a fatal owner error fails both services with the same cause, journaled once', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const counter = path.join(place, `starts-${randomUUID()}`);
    const binary = launcher('exits-shared', '/bin/false', [], { before: `echo start >> '${counter}'\nexit 3\n` });
    const { host, changes, native, close } = shared(fixture, binary);
    t.after(close);
    const answered = await Promise.all([settle(changes.diff({})), settle(host.projectDirectories()), settle(changes.begin({}))]);
    assert.deepEqual(answered, [changeFatal('ledger_native_crash_loop'), fatalAnswer('ledger_native_crash_loop'), changeFatal('ledger_native_crash_loop')]);
    const [mutation, change] = await Promise.all([host.projectDirectories().catch((error) => error), changes.summarize({}).catch((error) => error)]);
    assert.equal(mutation.cause, change.cause, 'one cause, the owner\'s');
    assert.match(change.cause.message, /devryan-ledger failed: ledger_native_crash_loop/);
    assert.deepEqual(native(), failedStartRecords('ledger_native_exit'));
    assert.equal(readFileSync(counter, 'utf8'), 'start\n'.repeat(3), 'the same three starts for both services');
    assert.deepEqual(await changes.workerStatus(), { running: false, pendingCalls: 0, heapUsedMB: null, heapTotalMB: null });
  });

  test('a crash loop is fatal for both services', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const { owner, host, changes, native, close } = shared(fixture, hooks, { script: {} });
    t.after(close);
    for (let round = 1; round <= 3; round += 1) {
      assert.deepEqual(await (round % 2 ? changes.diff({ round }) : host.projectDirectories()), round % 2 ? [{ round }] : []);
      process.kill(owner.pid, 'SIGKILL');
      await until(() => native().length === round, `exit ${round} to be journaled`);
    }
    assert.deepEqual(await settle(changes.diff({})), changeFatal('ledger_native_crash_loop'));
    assert.deepEqual(await settle(host.projectDirectories()), fatalAnswer('ledger_native_crash_loop'));
    assert.deepEqual(native().map((record) => record.code), ['ledger_native_exit', 'ledger_native_exit', 'ledger_native_exit', 'ledger_native_crash_loop']);
  });

  test('an exit with calls of both services in flight fails them all (worker_exit); the next call restarts the process and opens the change service again', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const { owner, host, changes, native, close } = shared(fixture, hooks, { script: { diff: [{ op: 'await', gate: 'never' }] } });
    t.after(close);
    await host.registerPrompt({ directory: fixture.directory, sessionID: 's', userMessageID: 'u1' });
    const { revision } = await host.nativeAdmissionState({ directory: fixture.directory, sessionID: 's' });
    const before = await host.projectDirectories();
    let entered, hold;
    const inGuard = new Promise((resolve) => { entered = resolve; });
    const held = new Promise((resolve) => { hold = resolve; });
    t.after(() => hold());
    const guard = { admissionRevision: revision, assertCurrent: async () => { entered(); await held; } };
    const mutation = settle(host.cancelUnstartedCall({ ...scope(fixture, 'in-flight'), requireAbsent: true, guard }));
    const change = settle(changes.diff({ waits: true }));
    await inGuard;
    await until(() => owner.pid && true, 'the process');
    const first = owner.pid;
    assert.equal((await changes.workerStatus()).pendingCalls, 2);
    process.kill(first, 'SIGKILL');
    assert.deepEqual(await mutation, { ok: false, code: 'mutation_runtime_unavailable', status: 503, cause: 'worker_exit', message: 'mutation_runtime_unavailable' });
    assert.deepEqual(await change, { ok: false, code: 'session_changes_unavailable', status: 503, cause: 'worker_exit', message: 'session_changes_unavailable' });
    assert.deepEqual(native(), [{ phase: 'ledger_native', state: 'failed', code: 'ledger_native_exit', signal: 'SIGKILL' }]);
    // A change call first after the restart: refused unless the service was opened again on the new process.
    assert.deepEqual(await changes.summarize({ after: 'restart' }), [{ after: 'restart' }]);
    assert.ok(owner.pid && owner.pid !== first, 'a new process');
    assert.deepEqual(await host.projectDirectories(), before, 'the mutation host answers on the new process too');
    assert.equal(native().length, 1);
  });

  test('input streams: pulled on demand with the producer\'s chunks, returned early by the service, and abandoned on abort', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const { changes, close } = shared(fixture, hooks, { script: {
      recordReceipts: [{ op: 'drain', stream: { $stub: 'arg', index: 0, path: ['files'] }, deep: true, as: 'files' }, { op: 'return', value: { $stub: 'reg', name: 'files' } }],
      recordReceipt: [{ op: 'drain', stream: { $stub: 'arg', index: 0, path: ['files'] }, limit: 1, as: 'files' }, { op: 'return', value: { $stub: 'reg', name: 'files' } }],
      recordExecution: [{ op: 'drain', stream: { $stub: 'arg', index: 0, path: ['files'] }, signal: true, as: 'files' }],
    } });
    t.after(close);
    // Pull: each item and each nested byte stream, with the producer's chunk boundaries.
    const produced = [];
    async function* bytes(name, chunks) { for (const chunk of chunks) { produced.push(`${name}:${chunk}`); yield Buffer.from(chunk); } }
    async function* files() { produced.push('a'); yield { path: 'a', byteStream: bytes('a', ['he', 'llo']) }; produced.push('b'); yield { path: 'b', byteStream: bytes('b', ['']) }; }
    const pulled = await changes.recordReceipts({ files: files() });
    assert.deepEqual(pulled.map((file) => ({ path: file.path, chunks: file.byteStream.map((chunk) => Buffer.from(chunk).toString()) })),
      [{ path: 'a', chunks: ['he', 'llo'] }, { path: 'b', chunks: [''] }]);
    assert.deepEqual(produced, ['a', 'a:he', 'a:llo', 'b', 'b:']);
    // Early return: the service stops after one item; the producer's return() runs and nothing more is produced.
    let made = 0, returned = false;
    async function* many() { try { for (;;) { made += 1; yield { n: made }; } } finally { returned = true; } }
    assert.deepEqual(await changes.recordReceipt({ files: many() }), [{ n: 1 }]);
    await until(() => returned, 'the producer to be returned');
    assert.equal(made, 1, 'pulled on demand: one item made');
    // Abort: a pull still waiting when the caller cancels; the call fails with the reason and the producer is returned.
    let asked, closedEarly = false;
    const waiting = new Promise((resolve) => { asked = resolve; });
    const stalled = { [Symbol.asyncIterator]() { return this; }, next() { asked(); return new Promise(() => {}); }, return() { closedEarly = true; return Promise.resolve({ done: true }); } };
    const controller = new AbortController();
    const input = { directory: fixture.directory, sessionID: 's', userMessageID: 'u', messageID: 'u-assistant', callID: 'aborted' };
    const aborted = withExecutionAdmission(input, () => changes.recordExecution({ files: stalled }), { signal: controller.signal, timeoutMs: 60_000 });
    await waiting;
    controller.abort(Object.assign(new Error('cancelled'), { code: 'execution_cancelled' }));
    await assert.rejects(aborted, (error) => error.code === 'execution_cancelled');
    await until(() => closedEarly, 'the stalled producer to be returned');
    // A failing producer fails the service's read with its error.
    const failing = (async function* () { yield { n: 1 }; throw Object.assign(new Error('producer failed'), { code: 'producer_failed' }); })();
    await assert.rejects(changes.recordReceipts({ files: failing }), (error) => error.code === 'producer_failed');
    assert.deepEqual(await changes.diff({ still: 'serving' }), [{ still: 'serving' }]);
  });
});
