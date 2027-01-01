import { afterEach, expect, test } from 'vitest';
import fs from 'node:fs/promises';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { git } from '../../../../../harness-runtime/lib/session-changes-git.js';
import { openChangeStore, changeKey } from '../../../../../harness-runtime/lib/session-changes-store.js';
import { readSessionExecutionReceipt } from '../../../../../harness-runtime/lib/session-execution.js';
import { ledgerHosts } from '../../../../../harness-runtime/test/ledger-hosts.js';
import { isRebootRecoveredLease } from '../../../../../harness-runtime/lib/session-reboot-recovery.js';
import { saveRollbackIntent } from './bundle-rollback-intent.js';
import { readRunningBoot, settleStoppedRuntimeAtStartup } from './native-bundle-stopped-runtime.js';
import { recoverAbandonedControlLeases } from './native-bundle-lease-recovery.js';
import { recoverStoppedBundleManagedTasks } from './native-bundle-task-recovery.js';
import { controllersDirectory } from './native-controller-record.js';
import { removeStoppedBundles, rollbackIntent, stoppedBundle } from './native-stopped-bundle.fixture.js';

const ledgers = ledgerHosts(), children = [];
afterEach(async () => {
  for (const child of children.splice(0)) child.kill('SIGKILL');
  await ledgers.close(); await removeStoppedBundles();
});
const BOOT = '10000000-0000-4000-8000-000000000001', NEXT = '20000000-0000-4000-8000-000000000002', log = { info() {} };
// Every folder without a boot is older than this start of the computer.
const RESTARTED = { id: NEXT, startedAt: Date.now() + 86_400_000 };
const RECEIPT = { terminated: true, confined: true, cancelled: true, exitCode: 137 };
const settle = (f, boot = {}) => settleStoppedRuntimeAtStartup({ controlRoot: f.controlRoot, log, readBoot: async () => ({ id: BOOT, startedAt: null, ...boot }) });
const ended = () => spawnSync(process.execPath, ['-e', '']).pid;
const stranger = () => { const child = spawn(process.execPath, ['-e', 'setInterval(()=>{},1000)'], { stdio: 'ignore' }); children.push(child); return child.pid; };
const aside = async f => (await fs.readdir(path.join(f.controlRoot, 'recovery', 'set-aside')).catch(() => [])).sort();
const asideFile = (f, name) => path.join(f.controlRoot, 'recovery', 'set-aside', name);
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
    expect(await aside(f)).toEqual(['managed-opencode-processes.json-1']);
    expect(await fs.readFile(asideFile(f, 'managed-opencode-processes.json-1'), 'utf8')).toBe(text);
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

test('the folders of this boot all stay, and a clock set back does not turn it into an earlier one', async () => {
  const f = await stoppedBundle(), command = await lease(f); await fs.rm(path.dirname(f.receiptFile), { recursive: true });
  const current = await folder(f, { boot: BOOT, receipt: JSON.stringify(RECEIPT) });
  await new Promise(resolve => { setTimeout(resolve, 20); }); // The others are newer by time.
  for (let index = 0; index < 40; index++) await folder(f, { boot: NEXT, receipt: JSON.stringify(RECEIPT) });
  for (let start = 0; start < 2; start++) {
    expect(await settle(f)).toMatchObject({ restartRequired: true, restarted: false });
    expect(await fs.readdir(controllersDirectory(f.launch))).toContain(path.basename(current));
  }
  await expect(readSessionExecutionReceipt(command.value)).rejects.toMatchObject({ code: 'mutation_termination_unconfirmed' });
});

test('ended controller folders of earlier boots go, except the newest, the unproven and the one a rollback names', async () => {
  const f = await stoppedBundle(); await fs.rm(path.dirname(f.receiptFile), { recursive: true });
  const named = await folder(f, { boot: NEXT, receipt: JSON.stringify(RECEIPT) }), unproven = await folder(f, { boot: BOOT, receipt: '' }), earlier = await folder(f, { boot: NEXT, receipt: JSON.stringify(RECEIPT) });
  for (let index = 0; index < 1100; index++) await folder(f, { boot: NEXT, receipt: JSON.stringify(RECEIPT) });
  await new Promise(resolve => { setTimeout(resolve, 20); });
  const newest = await folder(f, { boot: NEXT, receipt: JSON.stringify(RECEIPT) });
  await fs.writeFile(path.join(controllersDirectory(f.launch), '.DS_Store'), '');
  await fs.mkdir(path.join(f.controlRoot, 'rollback'), { mode: 0o700 }); const intent = rollbackIntent(path.basename(named)), selection = path.join(f.controlRoot, 'selection.json');
  await saveRollbackIntent(f.controlRoot, intent);
  expect(await settle(f)).toEqual({ status: 'held' });
  expect(await fs.readdir(controllersDirectory(f.launch))).toHaveLength(1105);
  // One that was taken back: this bundle runs on, and the file still names its proof.
  await saveRollbackIntent(f.controlRoot, { ...intent, state: 'resumed', resumeRevision: 3 });
  await fs.writeFile(selection, JSON.stringify({ ...await json(selection), revision: 4 }), { mode: 0o600 });
  expect(await settle(f)).toMatchObject({ restartRequired: true });
  const left = (await fs.readdir(controllersDirectory(f.launch))).filter(name => name !== '.DS_Store');
  expect(left).toHaveLength(34);
  for (const kept of [unproven, newest, named]) expect(left).toContain(path.basename(kept));
  expect(left).not.toContain(path.basename(earlier));
  expect(await settle(f, { id: '30000000-0000-4000-8000-000000000003' })).toMatchObject({ restartRequired: false });
  expect(await recoverStoppedBundleManagedTasks(f)).toEqual({ status: 'recovered' });
});

test('the computer\'s start is known only from two clocks that agree', async () => {
  const read = (kernel, first, id = BOOT) => readRunningBoot({ readID: async () => id, readKernel: async () => kernel, readFirst: async () => first });
  expect(await read(1_000_000_000, 1_000_060_000)).toEqual({ id: BOOT, startedAt: 1_000_000_000 });
  for (const [kernel, first] of [[1_000_000_000, 1_000_180_000], [1_000_180_000, 1_000_000_000], [NaN, 1_000_000_000], [1_000_000_000, null], [0, 0]])
    expect(await read(kernel, first)).toEqual({ id: BOOT, startedAt: null });
  expect(await read(1_000_000_000, 1_000_000_000, null)).toEqual({ id: null, startedAt: null });
  expect(await readRunningBoot({ readID: async () => BOOT, readKernel: async () => { throw Error('no sysctl'); }, readFirst: async () => 1 })).toEqual({ id: BOOT, startedAt: null });
});

test('a folder whose times were lowered does not count as one of an earlier boot', async () => {
  const f = await stoppedBundle(), old = new Date('2020-01-01'); await fs.writeFile(f.receiptFile, '');
  await fs.utimes(path.dirname(f.receiptFile), old, old);
  expect(await settle(f, { startedAt: Date.now() - 3_600_000 })).toMatchObject({ restartRequired: true, restarted: false });
  expect(await fs.readFile(f.receiptFile, 'utf8')).toBe('');
});

test('what two clocks have proven once stays proven, although completing a receipt changes its folder', async () => {
  const f = await stoppedBundle(); await fs.writeFile(f.receiptFile, '');
  const startedAt = (await fs.lstat(path.dirname(f.receiptFile))).ctimeMs + 5 * 60_000 + 20;
  await new Promise(resolve => { setTimeout(resolve, 60); });
  for (let start = 0; start < 2; start++) expect(await settle(f, { startedAt })).toMatchObject({ restartRequired: false, restarted: true });
});

test('a receipt that says something is set aside before another one takes its place', async () => {
  const unconfirmed = JSON.stringify({ terminated: true, confined: false, cancelled: false, exitCode: 0 });
  const f = await stoppedBundle(), directory = await folder(f, { boot: BOOT, receipt: unconfirmed }); await lease(f, {}, '{"terminated":tr');
  expect(await settle(f, RESTARTED)).toMatchObject({ restartRequired: false });
  expect(await json(path.join(directory, 'termination.json'))).toEqual(RECEIPT);
  expect(await aside(f)).toEqual(['receipt-1', 'receipt-2']);
  expect(await Promise.all(['receipt-1', 'receipt-2'].map(name => fs.readFile(asideFile(f, name), 'utf8')))).toEqual([unconfirmed, '{"terminated":tr']);
});

test('a change history cut off before its first record is set aside, one that holds something or has a living owner is kept', async () => {
  const f = await stoppedBundle(), storage = path.join(f.launch.webDataDirectory, 'harness', 'session-mutations');
  const store = async (name, { initialized = true, view = false, ref = false, owner } = {}) => {
    const root = path.join(storage, changeKey(name)); await fs.mkdir(root, { recursive: true });
    if (initialized) await git(root, ['init', '--bare', '--quiet', path.join(root, 'git')]);
    if (view) await fs.mkdir(path.join(root, 'views', randomUUID()), { recursive: true });
    if (ref) { await fs.mkdir(path.join(root, 'git', 'refs', 'devryan'), { recursive: true }); await fs.writeFile(path.join(root, 'git', 'refs', 'devryan', 'state'), ''); }
    if (owner !== undefined) await fs.writeFile(path.join(root, 'owner.lock'), owner && JSON.stringify({ ownerToken: 'a', pid: owner, createdAt: Date.now() }));
    return path.basename(root);
  };
  await store('/no-git', { initialized: false }); await store('/ended-owner', { owner: ended() });
  const lost = path.join(storage, await store('/lost-references'));
  const object = (await git(lost, ['--git-dir', path.join(lost, 'git'), 'hash-object', '-w', '--stdin'], { input: 'kept' })).toString().trim();
  const kept = [await store('/view', { view: true }), await store('/lost-reference', { ref: true }), await store('/alive', { owner: process.pid })];
  const halfLocked = await store('/half-written-lock', { owner: '' });
  const command = await lease(f); kept.push(path.basename(command.root));
  expect(await settle(f)).toMatchObject({ status: 'settled' });
  expect((await fs.readdir(storage)).sort()).toEqual([...kept, halfLocked].sort());
  expect(await settle(f, RESTARTED)).toMatchObject({ status: 'settled' });
  expect((await fs.readdir(storage)).sort()).toEqual(kept.sort());
  const names = await aside(f); expect(names).toEqual([1, 2, 3, 4].map(number => `change-history-${number}`));
  const contents = await Promise.all(names.map(name => git(f.root, ['--git-dir', path.join(asideFile(f, name), 'git'), 'cat-file', 'blob', object]).then(String, () => null)));
  expect(contents.filter(Boolean)).toEqual(['kept']);
});

test('of what is set aside the last sixteen of each kind stay', async () => {
  const f = await stoppedBundle(), command = await lease(f), file = path.join(path.dirname(command.value.viewDirectory), 'termination.json');
  await fs.mkdir(path.join(f.controlRoot, 'recovery', 'set-aside'), { recursive: true, mode: 0o700 }); await fs.writeFile(asideFile(f, 'change-history-1'), '');
  for (let index = 1; index <= 18; index++) { await fs.writeFile(file, `cut off ${index}`); await settle(f, RESTARTED); }
  expect(await aside(f)).toEqual(['change-history-1', ...Array.from({ length: 16 }, (_, index) => `receipt-${index + 3}`)].sort());
  expect(await fs.readFile(asideFile(f, 'receipt-18'), 'utf8')).toBe('cut off 18');
});

test('a running task and an open command without any controller folder are settled by the restart after the first start that saw them', async () => {
  const f = await stoppedBundle(), command = await lease(f); await fs.rm(controllersDirectory(f.launch), { recursive: true });
  for (let start = 0; start < 2; start++) {
    expect(await settle(f, { startedAt: Date.now() + 3_600_000 })).toMatchObject({ restartRequired: true, restarted: false });
    await expect(recoverStoppedBundleManagedTasks(f)).rejects.toThrow();
  }
  expect(await settle(f, { id: NEXT })).toMatchObject({ restartRequired: false, restarted: true });
  expect(await recoverLeases(f)).toEqual({ status: 'recovered' });
  expect((await command.read()).state).toBe('cancelled');
  expect(await recoverStoppedBundleManagedTasks(f)).toEqual({ status: 'recovered' });
});

test('something foreign among the controller folders holds a running task only until the computer has restarted', async () => {
  const f = await stoppedBundle(), foreign = path.join(controllersDirectory(f.launch), 'copy of a folder'); await fs.mkdir(foreign);
  expect(await settle(f)).toMatchObject({ restartRequired: true });
  await expect(recoverStoppedBundleManagedTasks(f)).rejects.toMatchObject({ code: 'bundle_task_stop_unverified' });
  expect(await settle(f, { id: NEXT })).toMatchObject({ restartRequired: false });
  expect(await aside(f)).toEqual(['foreign-controller-1']);
  expect(await recoverStoppedBundleManagedTasks(f)).toEqual({ status: 'recovered' });
});

test('a command whose view is outside its store is settled as uncertain by a restart, without touching that place', async () => {
  for (const change of [{}, { state: 'cancelled', cleanupPending: true }]) {
    const f = await stoppedBundle(), outside = path.join(f.root, 'elsewhere', 'worktree'), command = await lease(f, { viewDirectory: outside, ...change });
    const ref = ['--git-dir', path.join(command.root, 'git')];
    const head = (await git(command.root, [...ref, 'rev-parse', 'refs/devryan/state'])).toString().trim();
    await git(command.root, [...ref, 'update-ref', `refs/devryan/leases/${command.value.token}`, head]);
    expect(await settle(f)).toMatchObject({ restartRequired: true });
    expect(await command.read()).toEqual(command.value);
    expect(await settle(f, { id: NEXT })).toMatchObject({ restartRequired: false });
    const settled = await command.read();
    expect(settled).toMatchObject({ state: 'cancelled', cleaned: true, cleanupPending: false, viewDirectory: path.join(command.root, 'views', command.value.token, 'worktree') });
    expect(isRebootRecoveredLease(settled)).toBe(change.state === undefined);
    expect(await json(asideFile(f, 'command-record-1'))).toEqual(command.value);
    expect(await fs.readdir(path.dirname(outside))).toEqual(expect.arrayContaining(['termination.json', 'worktree']));
    expect((await git(command.root, [...ref, 'for-each-ref', '--format=%(refname)', 'refs/devryan/leases'])).toString()).toBe('');
    expect(await recoverLeases(f)).toEqual({ status: 'clean' });
    expect(await recoverStoppedBundleManagedTasks(f)).toEqual({ status: 'recovered' });
  }
});

test('an ended command whose view was not cleared yet asks for no restart, since it holds nothing back', async () => {
  for (const change of [{}, { viewDirectory: '/elsewhere/view/worktree' }]) {
    const f = await stoppedBundle(); await fs.rm(path.dirname(f.receiptFile), { recursive: true }); await folder(f, { boot: BOOT, receipt: JSON.stringify(RECEIPT) });
    const command = await lease(f, { state: 'cancelled' }, '');
    if (change.viewDirectory) { const store = await openChangeStore(command.root, path.join(command.root, 'git')); store.set(`leases/${changeKey(command.value.token)}.json`, { ...command.value, ...change }); await store.commit(); }
    expect(await settle(f)).toMatchObject({ status: 'settled', restartRequired: false });
  }
});

test('a run that ended while it was still copying the view of a tool call leaves nothing that holds the start', async () => {
  const f = await stoppedBundle(), command = await lease(f, { state: 'preparing', executionKind: undefined }, null);
  expect(await settle(f)).toMatchObject({ restartRequired: false });
  expect(await recoverLeases(f)).toEqual({ status: 'recovered' });
  expect((await command.read()).state).toBe('cancelled');
});
