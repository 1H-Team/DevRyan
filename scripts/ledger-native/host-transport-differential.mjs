// The product host on the native transport (plan package L3i): with
// DEVRYAN_LEDGER_NATIVE=1 the host of session-mutation-host.js runs the
// ledger in devryan-ledger (session-mutation-native.js) instead of its
// worker thread. The host tests run on that transport whole
// (scripts/harness-session-mutation-host.test.mjs with
// LEDGER_NATIVE_HOST_TRANSPORT=native); the rest is what only a process
// has: the switch read once, nothing loaded or started with it off, the
// binary's selection checks and each start failure falling back to the
// worker for the host's life, restarts after a kill mid-call or inside a
// callback, a dead process's owner lock reclaimed, the crash-loop limit, and
// no process left behind. The binary is LEDGER_NATIVE_LEDGER (the verify
// sets it) or built here. `LEDGER_NATIVE_HOST_LIB` runs the tests against a
// copy of the product's lib (host-planted.mjs plants bugs in one).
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

import { LEDGER_VARIABLE, buildLedgerBinaries, writeLedgerProvenance } from '../build-ledger-native.mjs';
import { provisionLedger, writeLauncher } from './host-fixture.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repository = path.resolve(here, '../..');
const lib = process.env.LEDGER_NATIVE_HOST_LIB ? path.resolve(process.env.LEDGER_NATIVE_HOST_LIB) : path.join(repository, 'packages/harness-runtime/lib');
const hostURL = pathToFileURL(path.join(lib, 'session-mutation-host.js')).href;
const { createSessionMutationHost } = await import(hostURL);
const transport = await import(pathToFileURL(path.join(lib, 'session-mutation-native.js')).href);
const preload = path.join(repository, 'scripts/test-isolation-preload.mjs');
const fake = path.join(here, 'host-fake-ledger.mjs');
const execute = promisify(execFile);

let dispose = () => {};
let plain = null, place = null;
before(async () => {
  let built = process.env[LEDGER_VARIABLE];
  if (!built) ({ binaries: { plain: built }, dispose } = buildLedgerBinaries());
  assert.ok(existsSync(built), `${built} does not exist; build it with: node scripts/build-ledger-native.mjs --verify`);
  // Inside the test's private HOME: the isolation preload admits a path variable only there.
  place = mkdtempSync(path.join(process.env.HOME, 'ledger-native-host-'));
  plain = await provisionLedger({ dir: path.join(place, 'plain'), binary: built });
});
after(() => { if (place) rmSync(place, { recursive: true, force: true }); dispose(); });

/** Runs `action` with these variables set (undefined: removed), then restores them. */
const withEnv = (vars, action) => {
  const saved = Object.fromEntries(Object.keys(vars).map((name) => [name, process.env[name]]));
  const apply = (values) => { for (const [name, value] of Object.entries(values)) { if (value === undefined) delete process.env[name]; else process.env[name] = value; } };
  apply(vars);
  try { return action(); } finally { apply(saved); }
};
/** A host created with the switch on and `binary` named; the environment is restored right after, so every call runs with the switch unset. */
const nativeHost = (options, binary = plain) => {
  const journal = [];
  const host = withEnv({ DEVRYAN_LEDGER_NATIVE: '1', DEVRYAN_LEDGER_NATIVE_PATH: binary },
    () => createSessionMutationHost({ ...options, onDiagnostic: (record) => { journal.push(record); options.onDiagnostic?.(record); } }));
  return { host, journal, native: () => journal.filter((record) => record.phase === 'ledger_native') };
};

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
const lockPath = (storage) => { for (const name of readdirSync(storage)) if (existsSync(path.join(storage, name, 'git'))) return path.join(storage, name, 'owner.lock'); return null; };
const readLock = (storage) => { try { return JSON.parse(readFileSync(lockPath(storage), 'utf8')); } catch { return null; } };
/** A launcher in its own folder under the test's place, with provenance. */
const launcher = (name, command, args, { before: prelude = '', build = 'ledger+launcher' } = {}) => {
  const dir = mkdtempSync(path.join(place, `${name}-`));
  const target = writeLauncher(path.join(dir, 'devryan-ledger'), command, args, { before: prelude });
  writeLedgerProvenance(target, { build });
  return target;
};

describe('the native transport', () => {
  test('the host answers on the native process; the switch and the binary are read once, when the host is created', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const { host, native } = nativeHost({ directory: fixture.storage });
    // Read per call, either would now send the host to the worker or to a missing binary.
    process.env.DEVRYAN_LEDGER_NATIVE = '0';
    process.env.DEVRYAN_LEDGER_NATIVE_PATH = path.join(place, 'absent', 'devryan-ledger');
    t.after(() => { delete process.env.DEVRYAN_LEDGER_NATIVE; delete process.env.DEVRYAN_LEDGER_NATIVE_PATH; });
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

  test('with the switch off the host never loads the transport or starts a process, and journals as before', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const child = `
      import childProcess from 'node:child_process';
      import { appendFileSync, writeFileSync } from 'node:fs';
      import { registerHooks, syncBuiltinESMExports } from 'node:module';
      import path from 'node:path';
      const [hostURL, storage, directory] = process.argv.slice(1);
      const loaded = [], spawned = [];
      registerHooks({ resolve: (specifier, context, next) => { const resolved = next(specifier, context); loaded.push(resolved.url); return resolved; } });
      const spawnReal = childProcess.spawn;
      childProcess.spawn = (command, ...rest) => { spawned.push(String(command)); return spawnReal(command, ...rest); };
      syncBuiltinESMExports();
      const { createSessionMutationHost } = await import(hostURL);
      // A server's event loop is always alive; the worker host's heap query on an idle (unreferenced) worker needs one.
      const alive = setInterval(() => {}, 1000);
      const journal = [];
      const host = createSessionMutationHost({ directory: storage, onDiagnostic: (record) => journal.push([record.phase, record.state, record.code ?? null]) });
      // Set after the host was created: never read again.
      process.env.DEVRYAN_LEDGER_NATIVE = '1';
      const scope = { directory, sessionID: 's', userMessageID: 'u', messageID: 'u-a', callID: 'c' };
      await host.projectDirectories();
      const lease = await host.begin(scope);
      await host.claimLease({ directory, token: lease.token, kind: 'process' });
      appendFileSync(path.join(lease.viewDirectory, 'd0', 'f0.txt'), 'edited\\n');
      writeFileSync(path.join(path.dirname(lease.viewDirectory), 'termination.json'), JSON.stringify({ terminated: true, confined: true, exitCode: 0, cancelled: false }), { flag: 'wx', mode: 0o600 });
      const finished = await host.finish({ directory, token: lease.token });
      await host.cleanupLease({ directory, token: lease.token });
      const status = await host.workerStatus();
      await host.close();
      clearInterval(alive);
      console.log(JSON.stringify({ loaded: loaded.filter((url) => /session-mutation-(?:native|line)\\.js$/.test(url)), spawned, journal: journal.filter(([phase]) => phase !== 'preparation'),
        statusKeys: Object.keys(status), files: finished.files }));`;
    const runs = {};
    for (const [label, value] of [['unset', undefined], ['0', '0'], ['true', 'true']]) {
      const storage = path.join(fixture.root, `private-${label}`);
      await execute('git', ['-C', fixture.directory, 'checkout', '--quiet', '--', '.']).catch(() => {});
      await fs.writeFile(path.join(fixture.directory, 'd0', 'f0.txt'), 'line 0\n');
      const env = { ...process.env, DEVRYAN_LEDGER_WORKER: '1', DEVRYAN_LEDGER_NATIVE_PATH: plain };
      if (value === undefined) delete env.DEVRYAN_LEDGER_NATIVE; else env.DEVRYAN_LEDGER_NATIVE = value;
      const { stdout } = await execute(process.execPath, ['--input-type=module', '-e', child, hostURL, storage, fixture.directory], { env, timeout: 120_000 })
        .catch((error) => { throw new Error(`the ${label} host child failed: ${error.stderr || error.message}`); });
      runs[label] = JSON.parse(stdout.trim().split('\n').at(-1));
    }
    for (const [label, run] of Object.entries(runs)) {
      assert.deepEqual(run.loaded, [], `${label}: the native transport and its codec were loaded`);
      assert.deepEqual(run.spawned, [], `${label}: the host process started a child`);
      assert.deepEqual(run.statusKeys, ['running', 'pendingCalls', 'heapUsedMB', 'heapTotalMB'], label);
      assert.deepEqual(run.files, [{ path: 'd0/f0.txt', status: 'modified' }], label);
      assert.ok(!run.journal.some(([phase]) => phase === 'ledger_native'), `${label}: ${JSON.stringify(run.journal)}`);
      assert.deepEqual(run.journal, runs.unset.journal, `${label}: the same journal records as with the switch unset`);
    }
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
    const { host, native, journal } = nativeHost({ directory: fixture.storage });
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
    // The worker path's host-side release (lock fix b921be05) never runs here: it could only match a lock naming this process.
    assert.ok(!journal.some((record) => record.code === 'worker_lock_released'));
    const outcomes = await host.executionOutcomes({ directory: fixture.directory, sessionID: 's', calls: [{ messageID: 'u1-assistant', callID: 'next' }] });
    assert.deepEqual(outcomes.map((row) => row.outcome), ['never_started']);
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

  test('a process that exits before ready makes the host use the worker for its whole life, journaled once', async (t) => {
    const fixture = await project();
    t.after(fixture.remove);
    const counter = path.join(place, `starts-${randomUUID()}`);
    const binary = launcher('exits', '/bin/false', [], { before: `echo start >> '${counter}'\nexit 3\n` });
    const { host, native } = nativeHost({ directory: fixture.storage }, binary);
    t.after(() => host.close());
    assert.deepEqual(await host.projectDirectories(), []);
    assert.deepEqual(await edit(host, fixture, 'edit'), { files: [{ path: 'd0/f0.txt', status: 'modified' }], bytes: ['line 0\nedited\n'] });
    for (let index = 0; index < 3; index += 1) await host.projectDirectories();
    assert.equal(readFileSync(counter, 'utf8'), 'start\n', 'one start in the host\'s life');
    assert.deepEqual(native(), [{ phase: 'ledger_native', state: 'fallback', code: 'ledger_native_exit' }]);
    assert.equal((await host.workerStatus()).running, true, 'the worker runs');
    assert.deepEqual(ledgerPids(path.dirname(binary)), []);
  });

  for (const [mode, code] of [['protocol', 'ledger_native_protocol'], ['build', 'ledger_native_build'], ['methods', 'ledger_native_methods'],
    ['corrupt', 'ledger_native_corrupt'], ['chatty', 'ledger_native_handshake'], ['hang', 'ledger_native_ready_timeout']]) {
    test(`a handshake that fails (${mode}) is refused: ${code}, and the worker serves every call`, async (t) => {
      const fixture = await project();
      t.after(fixture.remove);
      const binary = launcher(mode, process.execPath, [fake, mode, 'ledger+fake-methods'], { build: mode === 'methods' ? 'ledger+fake-methods' : 'ledger+launcher' });
      // A short wait only where nothing ever answers: a loaded machine can take seconds to start Node.
      const { host, native } = nativeHost({ directory: fixture.storage, nativeReadyTimeoutMs: mode === 'hang' ? 500 : 30_000 }, binary);
      t.after(() => host.close());
      assert.deepEqual(await host.projectDirectories(), []);
      await host.projectDirectories();
      assert.deepEqual(native(), [{ phase: 'ledger_native', state: 'fallback', code }]);
      await until(() => ledgerPids(path.dirname(binary)).length === 0, 'the refused process to end');
    });
  }

  test('every start passes the handshake again: a restart into a process that answers another build falls back', async (t) => {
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
    assert.deepEqual(answered, { ok: true, value: [] });
    assert.deepEqual(native().map((record) => record.code), ['ledger_native_exit', 'ledger_native_build']);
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
    const badProtocol = launcher('protocol2', '/bin/false', []);
    writeFileSync(`${badProtocol}.json`, JSON.stringify({ ...JSON.parse(readFileSync(`${badProtocol}.json`, 'utf8')), protocol: 2 }));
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
    assert.equal(eligibility(valid, 'packaged', 'linux'), 'ledger_native_platform');
    assert.equal(eligibility(valid, 'test', 'linux'), 'ok');
    assert.equal(eligibility(valid, 'test', 'win32'), 'ledger_native_platform');
    // Through a host: refused once, served by the worker.
    for (const [binary, code] of [[path.join(place, 'absent'), 'ledger_native_missing'], [altered, 'ledger_native_hash']]) {
      const { host, native } = nativeHost({ directory: path.join(fixture.root, `private-${code}`) }, binary);
      for (let index = 0; index < 3; index += 1) assert.deepEqual(await host.projectDirectories(), []);
      assert.deepEqual(native(), [{ phase: 'ledger_native', state: 'fallback', code }]);
      await host.close();
    }
    // The packaged location: lib/native/devryan-ledger beside the host module, its provenance beside it.
    const packaged = transport.locateNativeLedger({});
    assert.equal(packaged.source, 'packaged');
    assert.equal(packaged.binary, path.join(lib, 'native', 'devryan-ledger'));
    assert.deepEqual(transport.locateNativeLedger({ DEVRYAN_LEDGER_NATIVE_PATH: valid }), { binary: valid, source: 'test' });
  });

  test('decision D25: a default collation that orders the ledger key sample unlike code units keeps the worker', async (t) => {
    const sample = transport.ledgerKeySample();
    // X2a deleted the crate's tracked copy; the host's copy is held to code-unit order (below) and its size.
    assert.equal(sample.length, 1_867);
    assert.deepEqual(transport.collationMatchesCodeUnits(sample, new Intl.Collator('en').compare), { ok: true });
    const danish = transport.collationMatchesCodeUnits(sample, new Intl.Collator('da').compare);
    assert.equal(danish.ok, false);
    assert.equal(danish.reason, 'collation');
    assert.deepEqual(transport.collationMatchesCodeUnits(['b', 'a']), { ok: false, reason: 'sample_unordered' });
    // A host process whose default locale is Danish.
    const fixture = await project();
    t.after(fixture.remove);
    const script = `const { createSessionMutationHost } = await import(${JSON.stringify(hostURL)});
      const journal = [];
      const host = createSessionMutationHost({ directory: process.argv[1], onDiagnostic: (record) => journal.push(record) });
      const directories = await host.projectDirectories();
      await host.close();
      console.log(JSON.stringify({ directories, journal: journal.filter((record) => record.phase === 'ledger_native') }));`;
    const { stdout } = await execute(process.execPath, ['--input-type=module', '-e', script, fixture.storage],
      { env: { ...process.env, LC_ALL: 'da_DK.UTF-8', LANG: 'da_DK.UTF-8', DEVRYAN_LEDGER_WORKER: '1', DEVRYAN_LEDGER_NATIVE: '1', DEVRYAN_LEDGER_NATIVE_PATH: plain }, timeout: 120_000 });
    const result = JSON.parse(stdout.trim().split('\n').at(-1));
    assert.deepEqual(result.directories, []);
    assert.equal(result.journal.length, 1, JSON.stringify(result.journal));
    assert.equal(result.journal[0].code, 'ledger_native_collation');
    assert.match(result.journal[0].locale, /^da/);
  });

  test('three exits of a started process within ten minutes: the next start uses the worker for the host\'s life', async (t) => {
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
    assert.deepEqual(await edit(host, fixture, 'after'), { files: [{ path: 'd0/f0.txt', status: 'modified' }], bytes: ['line 0\nedited\n'] });
    assert.deepEqual(native().map((record) => record.code), ['ledger_native_exit', 'ledger_native_exit', 'ledger_native_exit', 'ledger_native_crash_loop']);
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
        { env: { ...process.env, DEVRYAN_LEDGER_WORKER: '1', DEVRYAN_LEDGER_NATIVE: '1', DEVRYAN_LEDGER_NATIVE_PATH: plain }, stdio: ['ignore', 'pipe', 'inherit'] });
      let output = '';
      host.stdout.on('data', (chunk) => { output += chunk; });
      const pid = await until(() => { try { return JSON.parse(output.split('\n')[0]).pid; } catch { return null; } }, 'the host child to report its ledger process', 60_000);
      assert.ok(Number.isInteger(pid) && pid > 0);
      if (ending.startsWith('setInterval')) host.kill('SIGKILL');
      await until(() => !alive(pid), `ledger process ${pid} to end after its host ${ending.startsWith('process.exit') ? 'exited' : 'was killed'}`, 5_000);
    }
  });

  test('the host tests pass on the native transport', async () => {
    // A test runner of its own (node:test marks its children's environment).
    const env = { ...process.env, LEDGER_NATIVE_HOST_TRANSPORT: 'native', DEVRYAN_LEDGER_NATIVE: '1', DEVRYAN_LEDGER_NATIVE_PATH: plain };
    delete env.NODE_TEST_CONTEXT;
    const { stdout } = await execute(process.execPath, [`--import=${pathToFileURL(preload).href}`, '--test', '--test-reporter=tap', path.join(repository, 'scripts/harness-session-mutation-host.test.mjs')],
      { cwd: repository, env, timeout: 900_000, maxBuffer: 64 * 1024 * 1024 })
      .catch((error) => { throw new Error(`the host tests failed on the native transport:\n${error.stdout}\n${error.stderr}`); });
    const count = (name) => Number(stdout.match(new RegExp(`^\\s*# ${name} (\\d+)$`, 'm'))?.[1]);
    assert.ok(count('tests') >= 15 && count('pass') === count('tests'), stdout.slice(-2000));
    assert.equal(count('fail'), 0);
    assert.equal(count('skipped'), 0);
  });
});
