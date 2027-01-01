import { afterEach, expect, test } from 'vitest';
import fs from 'node:fs/promises';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { git } from '../../../../../harness-runtime/lib/session-changes-git.js';
import { openChangeStore, changeKey } from '../../../../../harness-runtime/lib/session-changes-store.js';
import { readSessionExecutionReceipt } from '../../../../../harness-runtime/lib/session-execution.js';
import { ledgerHosts } from '../../../../../harness-runtime/test/ledger-hosts.js';
import { settleStoppedRuntimeAtStartup } from './native-bundle-stopped-runtime.js';
import { recoverAbandonedControlLeases } from './native-bundle-lease-recovery.js';
import { recoverStoppedBundleManagedTasks } from './native-bundle-task-recovery.js';
import { controllersDirectory } from './native-controller-record.js';
import { removeStoppedBundles, stoppedBundle } from './native-stopped-bundle.fixture.js';

const ledgers = ledgerHosts(), children = [];
afterEach(async () => {
  for (const child of children.splice(0)) child.kill('SIGKILL');
  await ledgers.close(); await removeStoppedBundles();
});
const BOOT = '10000000-0000-4000-8000-000000000001', NEXT = '20000000-0000-4000-8000-000000000002', log = { info() {} };
const RECEIPT = { terminated: true, confined: true, cancelled: true, exitCode: 137 };
const settle = (f, boot = {}) => settleStoppedRuntimeAtStartup({ controlRoot: f.controlRoot, log, readBoot: async () => ({ id: BOOT, startedAt: null, ...boot }) });
const ended = () => spawnSync(process.execPath, ['-e', '']).pid;
const stranger = () => { const child = spawn(process.execPath, ['-e', 'setInterval(()=>{},1000)'], { stdio: 'ignore' }); children.push(child); return child.pid; };
const registryFile = f => path.join(f.launch.global.state, 'managed-opencode-processes.json');
const register = (f, entry, name) => fs.writeFile(name ? path.join(f.launch.global.state, name) : registryFile(f),
  JSON.stringify({ version: 2, processes: [{ port: 1, binary: '/fixture/launcher', startedAt: 1, ...entry }] }));
const json = async file => JSON.parse(await fs.readFile(file, 'utf8'));
const folder = async (f, { boot, receipt } = {}) => {
  const directory = path.join(controllersDirectory(f.launch), randomUUID()); await fs.mkdir(directory, { mode: 0o700 });
  if (boot) await fs.writeFile(path.join(directory, 'boot.json'), JSON.stringify({ boot }));
  if (receipt !== undefined) await fs.writeFile(path.join(directory, 'termination.json'), receipt, { mode: 0o600 });
  return directory;
};
/** A command that was running: its launcher opened the receipt and never wrote it. */
async function lease(f, change = {}, receipt = '') {
  const root = path.join(f.launch.webDataDirectory, 'harness', 'session-mutations', changeKey(f.project));
  await fs.mkdir(root, { recursive: true, mode: 0o700 }); await git(root, ['init', '--bare', '--quiet', path.join(root, 'git')]);
  const token = randomUUID(), key = `leases/${changeKey(token)}.json`;
  const value = { token, ownerID: randomUUID(), state: 'ready', executionKind: 'process', directory: f.project, projectDirectory: f.project, generation: 0,
    scope: { sessionID: 'session', messageID: 'message', userMessageID: 'user', callID: 'call' }, reservedAt: Date.now(),
    viewDirectory: path.join(root, 'views', token, 'worktree'), cleaned: false, cleanupPending: false, ...change };
  await fs.mkdir(value.viewDirectory, { recursive: true, mode: 0o700 });
  if (receipt !== null) await fs.writeFile(path.join(path.dirname(value.viewDirectory), 'termination.json'), receipt, { mode: 0o600 });
  const open = () => openChangeStore(root, path.join(root, 'git')), db = await open();
  db.set('meta.json', { version: 1, directory: f.project, sequence: 0 }); db.set(key, value); await db.commit();
  return { root, value, read: async () => (await open()).get(key) };
}
const recoverLeases = f => recoverAbandonedControlLeases({ launch: f.launch, createRuntime: ledgers.create ?? undefined,
  ownerLost: async () => true, verifyArtifacts: async () => ({ controller: f.launch.controllerBinary }) });

test('a crash leaves its controller in the process registry, which keeps nothing back once its supervisor has written the receipt', async () => {
  const f = await stoppedBundle();
  await register(f, { ownerPid: ended(), childPid: ended() });
  expect(await settle(f)).toMatchObject({ status: 'settled', restartRequired: false });
  expect((await json(registryFile(f))).processes).toEqual([]);
  expect(await recoverStoppedBundleManagedTasks(f)).toEqual({ status: 'recovered' });
  expect((await f.read()).tasks.find(task => task.taskId === f.running.taskId)?.status).toBe('interrupted');
});

test('a number given to another program neither blocks the start nor ends that program', async () => {
  const f = await stoppedBundle(), orchestration = path.join(path.dirname(f.ledgerFile), 'owner.lock'), pid = stranger(), past = new Date(Date.now() - 3_600_000);
  await register(f, { ownerPid: ended(), childPid: pid });
  await register(f, { ownerPid: ended(), childPid: pid, providerInstanceID: randomUUID() }, 'managed-native-provider-processes.json');
  await fs.writeFile(orchestration, JSON.stringify({ version: 1, pid, token: randomUUID(), acquiredAt: +past })); await fs.utimes(orchestration, past, past);
  const recovery = path.join(f.launch.webDataDirectory, 'harness', 'provider-recovery'); await fs.mkdir(recovery, { recursive: true });
  await fs.writeFile(path.join(recovery, 'runtime-owner.lock'), JSON.stringify({ ownerToken: 'a', pid, createdAt: +past }));
  expect(await settle(f)).toMatchObject({ status: 'settled', restartRequired: false });
  expect(await recoverStoppedBundleManagedTasks(f)).toEqual({ status: 'recovered' });
  expect(await fs.readdir(recovery)).toEqual([]);
  expect(() => process.kill(pid, 0)).not.toThrow();
});

test('a live owner keeps everything, whatever its registry entry says about its start', async () => {
  const f = await stoppedBundle(), controller = stranger(), directory = await folder(f, { boot: NEXT, receipt: '' });
  await fs.writeFile(path.join(path.dirname(f.ledgerFile), 'owner.lock'), JSON.stringify({ version: 1, pid: process.pid, token: randomUUID(), acquiredAt: Date.now() }));
  await register(f, { ownerPid: process.pid, ownerStartTime: 'Thu Jan 1 00:00:00 1970', childPid: controller, binary: process.execPath });
  const before = await fs.readFile(registryFile(f), 'utf8');
  expect(await settle(f)).toEqual({ status: 'owned' });
  expect(await fs.readFile(registryFile(f), 'utf8')).toBe(before);
  expect(await fs.readFile(path.join(directory, 'termination.json'), 'utf8')).toBe('');
  expect(() => process.kill(controller, 0)).not.toThrow();
  await expect(recoverStoppedBundleManagedTasks(f)).rejects.toMatchObject({ code: 'bundle_upgrade_owner_active' });
});

test('a registry that cannot be read is kept and refused until the computer has restarted', async () => {
  for (const text of ['{"version":2,"proc', '', JSON.stringify({ version: 2, processes: [{ childPid: 7 }] })]) {
    const f = await stoppedBundle(); await fs.writeFile(registryFile(f), text);
    for (let start = 0; start < 2; start++) await expect(settle(f)).rejects.toMatchObject({ code: 'bundle_restart_required' });
    expect(await fs.readFile(registryFile(f), 'utf8')).toBe(text);
    expect(await settle(f, { id: NEXT })).toMatchObject({ status: 'settled', restartRequired: false });
    expect((await fs.readdir(f.launch.global.state)).filter(name => name.startsWith('managed-opencode-processes.json.unreadable-'))).toHaveLength(1);
    expect(await recoverStoppedBundleManagedTasks(f)).toEqual({ status: 'recovered' });
  }
});

test('receipts the launcher never finished hold in the same boot, and a restart of the computer settles task and command', async () => {
  const f = await stoppedBundle(), directory = await folder(f, { boot: BOOT, receipt: '' }), command = await lease(f);
  await fs.rm(path.dirname(f.receiptFile), { recursive: true });
  for (let start = 0; start < 2; start++) {
    expect(await settle(f)).toMatchObject({ restartRequired: true });
    await expect(recoverStoppedBundleManagedTasks(f)).rejects.toMatchObject({ code: 'bundle_task_stop_unverified' });
    expect((await command.read()).state).toBe('ready');
  }
  // No boot identity is no proof.
  expect(await settle(f, { id: null })).toMatchObject({ restartRequired: true });
  expect(await settle(f, { id: NEXT })).toMatchObject({ restartRequired: false, restarted: true });
  expect(await json(path.join(directory, 'termination.json'))).toEqual(RECEIPT);
  expect(await readSessionExecutionReceipt(command.value)).toEqual(RECEIPT);
  expect(await recoverLeases(f)).toEqual({ status: 'recovered' });
  expect(await command.read()).toMatchObject({ state: 'cancelled', cleaned: true });
  expect(await recoverStoppedBundleManagedTasks(f)).toEqual({ status: 'recovered' });
});

test('a controller that ran in this boot keeps an unfinished command of it, also beside folders of earlier boots', async () => {
  const f = await stoppedBundle(), old = await folder(f, { boot: NEXT, receipt: '' }), command = await lease(f);
  await fs.rm(path.dirname(f.receiptFile), { recursive: true }); await folder(f, { boot: BOOT, receipt: JSON.stringify(RECEIPT) });
  expect(await settle(f)).toMatchObject({ restartRequired: true, restarted: false });
  expect(await json(path.join(old, 'termination.json'))).toEqual(RECEIPT);
  await expect(readSessionExecutionReceipt(command.value)).rejects.toMatchObject({ code: 'mutation_termination_unconfirmed' });
});

test('a folder without a boot is proven by two agreeing clocks or by the restart after the first start that saw it', async () => {
  const f = await stoppedBundle(), now = Date.now(); await fs.writeFile(f.receiptFile, '');
  const boot = path.join(path.dirname(f.receiptFile), 'boot.json');
  // Younger than this boot, too close to it, or clocks that disagree: seen in this boot.
  for (const startedAt of [now - 3_600_000, now + 60_000, null]) {
    await fs.rm(boot, { force: true });
    expect(await settle(f, { startedAt })).toMatchObject({ restartRequired: true });
    expect(await json(boot)).toEqual({ boot: BOOT, observed: true });
  }
  // Once seen, no clock overrules it.
  expect(await settle(f, { startedAt: now + 3_600_000 })).toMatchObject({ restartRequired: true });
  await fs.rm(boot);
  expect(await settle(f, { startedAt: now + 3_600_000 })).toMatchObject({ restartRequired: false, restarted: true });
  expect(await json(f.receiptFile)).toEqual(RECEIPT);

  const later = await stoppedBundle(); await fs.writeFile(later.receiptFile, '');
  expect(await settle(later)).toMatchObject({ restartRequired: true });
  expect(await settle(later, { id: NEXT })).toMatchObject({ restartRequired: false });
});

test('old ended controller folders go, the newest and every unproven one stay', async () => {
  const f = await stoppedBundle(); await fs.rm(path.dirname(f.receiptFile), { recursive: true });
  const unproven = await folder(f, { boot: BOOT, receipt: '' }), earlier = await folder(f, { boot: NEXT });
  for (let index = 0; index < 1100; index++) await folder(f, { boot: BOOT, receipt: JSON.stringify(RECEIPT) });
  const newest = await folder(f, { boot: BOOT, receipt: JSON.stringify(RECEIPT) });
  await fs.writeFile(path.join(controllersDirectory(f.launch), '.DS_Store'), '');
  expect(await settle(f)).toMatchObject({ restartRequired: true });
  const left = (await fs.readdir(controllersDirectory(f.launch))).filter(name => name !== '.DS_Store');
  expect(left).toHaveLength(33); expect(left).toContain(path.basename(unproven)); expect(left).toContain(path.basename(newest));
  expect(left).not.toContain(path.basename(earlier));
  expect(await settle(f, { id: NEXT })).toMatchObject({ restartRequired: false });
  expect(await recoverStoppedBundleManagedTasks(f)).toEqual({ status: 'recovered' });
});

test('a change history cut off before its first record is made anew, one that holds something is kept', async () => {
  const f = await stoppedBundle(), storage = path.join(f.launch.webDataDirectory, 'harness', 'session-mutations');
  const store = async (name, { initialized = true, view = false, ref = false } = {}) => {
    const root = path.join(storage, changeKey(name)); await fs.mkdir(root, { recursive: true });
    if (initialized) await git(root, ['init', '--bare', '--quiet', path.join(root, 'git')]);
    if (view) await fs.mkdir(path.join(root, 'views', randomUUID()), { recursive: true });
    if (ref) { await fs.mkdir(path.join(root, 'git', 'refs', 'devryan'), { recursive: true }); await fs.writeFile(path.join(root, 'git', 'refs', 'devryan', 'state'), ''); }
    return path.basename(root);
  };
  await store('/no-git', { initialized: false }); await store('/no-record');
  const kept = [await store('/view', { view: true }), await store('/lost-reference', { ref: true })];
  const command = await lease(f); kept.push(path.basename(command.root));
  expect(await settle(f, { id: NEXT })).toMatchObject({ status: 'settled' });
  expect((await fs.readdir(storage)).sort()).toEqual(kept.sort());
});

test('a run that ended while it was still copying the view of a tool call leaves nothing that holds the start', async () => {
  const f = await stoppedBundle(), command = await lease(f, { state: 'preparing', executionKind: undefined }, null);
  expect(await settle(f)).toMatchObject({ restartRequired: false });
  expect(await recoverLeases(f)).toEqual({ status: 'recovered' });
  expect((await command.read()).state).toBe('cancelled');
});
