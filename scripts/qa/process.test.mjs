import assert from 'node:assert/strict';
import { once } from 'node:events';
import { execFile } from 'node:child_process';
import path from 'node:path';
import { promisify } from 'node:util';
import { it } from 'node:test';
import { startOwnedProcess } from './process.mjs';
import { createQaProcessOwnership } from './process-ownership.mjs';

const until = async predicate => {
  const deadline = Date.now() + 5000;
  while (Date.now() < deadline) {
    if (await predicate()) return;
    await new Promise(resolve => setTimeout(resolve, 20));
  }
  throw new Error('Timed out waiting for owned-process evidence');
};

it('OS snapshots exclude only their own actual observer process', async () => {
  // Instrument the real promisified spawn in a disposable Node process, before
  // loading the snapshot module. No process rows or executable are substituted.
  const script = `
    const cp = await import('node:child_process');
    const {promisify} = await import('node:util');
    const {syncBuiltinESMExports} = await import('node:module');
    const original = cp.default.execFile;
    const originalAsync = promisify(original);
    const observerPids = [];
    const wrapped = (...args) => original(...args);
    wrapped[promisify.custom] = (...args) => {
      const observation = originalAsync(...args);
      observerPids.push(observation.child.pid);
      return observation;
    };
    cp.default.execFile = wrapped;
    syncBuiltinESMExports();
    const {readQaProcessSnapshot} = await import(${JSON.stringify(new URL('./process-ownership.mjs', import.meta.url).href)});
    const neighbour = cp.spawn(process.execPath, ['-e', 'setInterval(()=>{},1000)']);
    try {
      await new Promise(resolve => neighbour.once('spawn', resolve));
      const snapshot = await readQaProcessSnapshot();
      console.log(JSON.stringify({observerPids, pids:snapshot.map(row=>row.pid), rootPid:process.pid, neighbourPid:neighbour.pid}));
    } finally {
      const stopped = new Promise(resolve => neighbour.once('exit', resolve));
      neighbour.kill(); await stopped;
    }
  `;
  const { stdout } = await promisify(execFile)(process.execPath, ['--input-type=module', '-e', script], { timeout: 10_000 });
  const evidence = JSON.parse(stdout);
  assert.equal(evidence.observerPids.length, 1);
  assert.ok(Number.isSafeInteger(evidence.observerPids[0]));
  assert.equal(evidence.pids.includes(evidence.observerPids[0]), false);
  assert.ok(evidence.pids.includes(evidence.rootPid));
  assert.ok(evidence.pids.includes(evidence.neighbourPid), 'Another real child remains visible');
});

it('names a signalled process by its executable alone, never its arguments, title or environment', async () => {
  // The child rewrites its own title, which macOS reports as `ps -o comm`; the kernel's name (ucomm) is the executable's.
  const code = `const {spawn}=require('node:child_process');
    const child=spawn(process.execPath,['-e','process.title="fixture --token=synthetic/secret-title";console.log("titled");setInterval(()=>{},1000)','synthetic-argument'],
      {detached:true,stdio:['ignore','inherit','ignore'],env:{SYNTHETIC_SECRET:'synthetic-environment'}});
    setInterval(()=>{},1000);child.unref();`;
  const owner = startOwnedProcess(process.execPath, ['-e', code], {});
  try {
    await until(() => owner.getLog().includes('titled') && owner.getCleanupEvidence().observedProcesses.length === 2);
    const exited = once(owner.child, 'exit');
    owner.child.kill('SIGKILL'); await exited;
    const { signals, observedProcesses } = await owner.stop();
    assert.equal(signals.length, 1);
    assert.deepEqual(Object.keys(signals[0]), ['pid', 'startIdentity', 'signal', 'name']);
    if (process.platform === 'darwin') assert.equal(signals[0].name, path.basename(process.execPath));
    assert.doesNotMatch(JSON.stringify(signals), /synthetic|secret|token/);
    assert.ok(observedProcesses.every(row => !('name' in row)), 'only what was signalled is named');
  } finally { await owner.stop(); }
});

it('stops only the child group it owns and tolerates repeated cleanup', async () => {
  const first = startOwnedProcess(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], {});
  const second = startOwnedProcess(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], {});
  try {
    await Promise.all([once(first.child, 'spawn'), once(second.child, 'spawn')]);
    await first.stop();
    await first.stop();
    assert.doesNotThrow(() => second.check());
    assert.throws(() => first.check(), /exited/);
  } finally { await Promise.all([first.stop(), second.stop()]); }
});

it('retains and stops a detached native descendant after its wrapper has exited', async () => {
  const code = `const {spawn}=require('node:child_process');
    const native=spawn(process.execPath,['-e','setInterval(()=>{},1000)'],{detached:true,stdio:'ignore'});
    console.log(native.pid);setInterval(()=>{},1000);`;
  const owner = startOwnedProcess(process.execPath, ['-e', code], {});
  const neighbour = startOwnedProcess(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], {});
  let nativePid;
  try {
    await until(() => {
      nativePid = Number(owner.getLog().trim());
      return nativePid > 0 && owner.getCleanupEvidence().observedProcesses.some(row => row.pid === nativePid);
    });
    const exited = once(owner.child, 'exit');
    owner.child.kill('SIGTERM'); await exited;
    assert.doesNotThrow(() => process.kill(nativePid, 0), 'The separately detached child survives the wrapper exit');
    const evidence = await owner.stop();
    assert.deepEqual(evidence.remainingProcessIds, []);
    assert.equal(evidence.trackingClosed, true);
    assert.ok(evidence.observedProcesses.some(row => row.pid === nativePid));
    assert.doesNotThrow(() => neighbour.check(), 'An unrelated owned tree must remain alive');
    await owner.auditStopped();
    await assert.rejects(async () => process.kill(nativePid, 0), error => error.code === 'ESRCH');
  } finally {
    await Promise.all([owner.stop(), neighbour.stop()]);
  }
});

it('retained start identities reject PID reuse and final audit fails for live descendants', async () => {
  const child = { pid: 12345, exitCode: null, signalCode: null };
  let rows = [{ pid: child.pid, parentPid: process.pid, startIdentity: 'root-1', running: true },
    { pid: 12346, parentPid: child.pid, startIdentity: 'native-1', running: true },
    { pid: 12347, parentPid: 12346, startIdentity: 'language-1', running: true }];
  const signalled = [];
  const ownership = createQaProcessOwnership(child, { intervalMs: 60000, readSnapshot: async () => rows,
    signal: (pid, kind) => { signalled.push({ pid, kind }); rows = rows.filter(row => row.pid !== pid); } });
  try {
    await ownership.refresh();
    child.exitCode = 0;
    rows = [{ pid: 12346, parentPid: 1, startIdentity: 'native-1', running: true },
      { pid: 12347, parentPid: 12346, startIdentity: 'language-1', running: true }];
    await assert.rejects(ownership.auditStopped(), /owned processes remain/);
    rows = [{ pid: 12346, parentPid: 1, startIdentity: 'unrelated-reused-pid', running: true },
      { pid: 12347, parentPid: 1, startIdentity: 'language-1', running: true }];
    await ownership.terminateRemaining();
    assert.deepEqual(signalled, [{ pid: 12347, kind: 'SIGTERM' }]);
    assert.equal(rows[0].startIdentity, 'unrelated-reused-pid');
    assert.deepEqual((await ownership.auditStopped()).remainingProcessIds, []);
  } finally { await ownership.closeTracking(); }
});

it('a signalled process carries the name of its latest snapshot, or null when the system gave none', async () => {
  const child = { pid: 12345, exitCode: null, signalCode: null };
  let rows = [{ pid: child.pid, parentPid: process.pid, startIdentity: 'root-1', running: true, name: 'app' },
    { pid: 12346, parentPid: child.pid, startIdentity: 'forked-1', running: true, name: 'app' },
    { pid: 12347, parentPid: child.pid, startIdentity: 'nameless-1', running: true }];
  const ownership = createQaProcessOwnership(child, { intervalMs: 60000, readSnapshot: async () => rows,
    signal: pid => { rows = rows.filter(row => row.pid !== pid); } });
  try {
    await ownership.refresh();
    child.exitCode = 0;
    // The fork was first seen before its exec.
    rows = [{ ...rows[1], parentPid: 1, name: 'gpgconf' }, { ...rows[2], parentPid: 1 }];
    await ownership.terminateRemaining();
    assert.deepEqual(ownership.getEvidence().signals.map(row => [row.pid, row.signal, row.name]), [[12346, 'SIGTERM', 'gpgconf'], [12347, 'SIGTERM', null]]);
  } finally { await ownership.closeTracking(); }
});

it('an OS observation gap cannot be reported as successful cleanup even after recovery', async () => {
  const child = { pid: 12345, exitCode: null, signalCode: null };
  let fail = false;
  let rows = [{ pid: child.pid, parentPid: process.pid, startIdentity: 'root-1', running: true }];
  const ownership = createQaProcessOwnership(child, { intervalMs: 60000, readSnapshot: async () => {
    if (fail) throw new Error('OS enumeration unavailable');
    return rows;
  } });
  try {
    await ownership.refresh(); fail = true;
    await assert.rejects(ownership.refresh(), /observation failed/);
    fail = false; child.exitCode = 0; rows = [];
    await assert.rejects(ownership.auditStopped(), /observation is incomplete/);
    assert.ok(ownership.getEvidence().observationErrors.length > 0);
  } finally { await ownership.closeTracking(); }
});
