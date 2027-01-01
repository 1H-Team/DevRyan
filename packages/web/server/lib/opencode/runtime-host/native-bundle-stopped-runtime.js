import fs from 'node:fs/promises';
import path from 'node:path';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { randomUUID } from 'node:crypto';
import { withoutLaunchSecrets } from '@devryan/shared-runtime/lib/launch-secret-names.js';
import { readSessionExecutionReceipt } from '../../../../../harness-runtime/lib/session-execution.js';
import { readBootSessionId } from '../../edge/data-root-owner.js';
import { isProcessRunning, reapOrphanedManagedOpenCodeProcesses } from '../managed-process-registry.js';
import { containsPath, isRecord } from './bundle-migration-inventory.js';
import { readRollbackIntentSync } from './bundle-rollback-intent.js';
import { readBundleLeaseInventory } from './native-bundle-lease-recovery.js';
import { finishNativeBundleRebootRecoveryAtStartup, settleUnreachableCommandsAfterRestart, supersedeNativeBundleRebootRecovery } from './native-bundle-reboot-recovery.js';
import { keepRecord, setAside } from './native-bundle-set-aside.js';
import { RECEIPT_FILE, controllerBoot, controllerEnded, controllersDirectory, recordControllerBoot } from './native-controller-record.js';
import { processStartedAt, reclaimReusedLock } from './native-setup-local-owners.js';
import { readRuntimeBundleBinding } from './runtime-bundle-binding.js';

const exec = promisify(execFile);
const fail = (code, cause) => Object.assign(new Error(code, { cause }), { code, status: 503 });
const REGISTRIES = ['managed-opencode-processes.json', 'managed-native-provider-processes.json'];
const UUID = /^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/i, INSTANCE = /^[a-f0-9-]{32,64}$/, LEDGER = /^[a-f0-9]{64}$/;
// Two clocks that name the same start of the computer, and a folder that is older than it.
const BOOT_CLOCK_TOLERANCE_MS = 2 * 60_000, EARLIER_BOOT_MARGIN_MS = 5 * 60_000;
// The orchestration owner renews its lock every 10 s (atomic-ledger.js).
const OWNER_SILENT_MS = 45_000, PID_REUSE_TOLERANCE_MS = 2_000;
const RETAINED_CONTROLLERS = 32;
// What the launcher writes for a command it had to kill.
const ENDED_BY_RESTART = { terminated: true, confined: true, cancelled: true, exitCode: 137 };

const unlessMissing = value => error => { if (error.code === 'ENOENT') return value; throw error; };

const kernelStartedAt = async () => {
  if (process.platform !== 'darwin') return null;
  const { stdout } = await exec('/usr/sbin/sysctl', ['-n', 'kern.boottime'], { timeout: 2000, maxBuffer: 1024, env: withoutLaunchSecrets(process.env) });
  return Number(/\bsec = (\d{9,11})\b/.exec(stdout)?.[1]) * 1000;
};
const firstProcessStartedAt = async () => process.platform === 'darwin' ? processStartedAt(1) : null;

/** The running system: its boot session and when it started, in wall-clock time.
 * `startedAt` is null unless the kernel's own boot time and the start time of
 * process 1 agree: the first follows every change of the clock, the second keeps
 * what the clock said at the boot, so after a clock change neither is trusted. */
export async function readRunningBoot({ readID = readBootSessionId, readKernel = kernelStartedAt, readFirst = firstProcessStartedAt } = {}) {
  const id = await readID();
  let startedAt = null;
  if (id) try {
    const clocks = [await readKernel(), await readFirst()];
    if (clocks.every(time => Number.isFinite(time) && time > 0) && Math.abs(clocks[0] - clocks[1]) <= BOOT_CLOCK_TOLERANCE_MS) startedAt = Math.min(...clocks);
  } catch { /* The boot session alone still proves a later restart. */ }
  return { id, startedAt };
}

const parsed = text => { try { return JSON.parse(text); } catch { return undefined; } };

async function readControllers(launch, boot) {
  const root = controllersDirectory(launch);
  const names = await fs.readdir(root, { withFileTypes: true }).catch(unlessMissing([]));
  if (names.length && await fs.realpath(root) !== root) throw fail('bundle_path_invalid');
  const controllers = [], foreign = [];
  for (const entry of names) {
    if (entry.isFile()) continue; // Finder's .DS_Store is no controller.
    if (!entry.isDirectory() || !INSTANCE.test(entry.name)) { foreign.push(path.join(root, entry.name)); continue; }
    // The time of the last change, which no program can set: a birth time follows
    // a lowered modification time, and some file systems keep none.
    const directory = path.join(root, entry.name), startedAt = (await fs.lstat(directory)).ctimeMs;
    const recorded = await controllerBoot(directory);
    controllers.push({ name: entry.name, directory, startedAt, boot: recorded, recorded: recorded !== undefined, ended: await controllerEnded(directory),
      earlierBoot: recorded !== undefined ? Boolean(boot.id) && recorded !== boot.id : beforeBoot(boot, startedAt) });
  }
  return { controllers, foreign };
}
const beforeBoot = (boot, time) => boot.startedAt !== null && Number.isFinite(time) && time > 0 && time < boot.startedAt - EARLIER_BOOT_MARGIN_MS;

/** Beside the receipt stays who wrote it: not the launcher, but a start in a later
 * boot. A receipt that says something else than a finished one is kept aside. */
async function replaceReceipt(controlRoot, directory, boot) {
  await fs.writeFile(path.join(directory, 'ended-by-restart.json'), `${JSON.stringify({ startedIn: boot.id })}\n`, { mode: 0o600 });
  const file = path.join(directory, RECEIPT_FILE), temporary = `${file}.${randomUUID()}.tmp`;
  const old = await fs.lstat(file).catch(unlessMissing(null));
  if (old && (!old.isFile() || old.size > 0)) await setAside(controlRoot, 'receipt', file);
  const handle = await fs.open(temporary, 'wx', 0o600);
  try { await handle.writeFile(`${JSON.stringify(ENDED_BY_RESTART)}\n`); await handle.sync(); } finally { await handle.close(); }
  await fs.rename(temporary, file);
}
async function endController(controlRoot, row, boot) {
  // Writing into the folder makes it look new, so what was just proven is recorded first.
  if (!row.recorded) await recordControllerBoot(row.directory, { observed: true, id: `before ${boot.id}` });
  await replaceReceipt(controlRoot, row.directory, boot);
  row.ended = true;
}

/** Process leases that wait for a receipt their launcher never finished, by the
 * folder of the receipt. `unreachable` are those whose view is outside their store.
 * `holding` says that one of them keeps the start back: the verification refuses an
 * open command, never an ended one whose view was not cleared yet. */
async function leasesWithoutReceipt(launch) {
  const waiting = [], unreachable = []; let holding = false;
  let ledgers; try { ledgers = await readBundleLeaseInventory(launch, { unfinished: true }); }
  catch { return { waiting, unreachable, holding }; } // A history that cannot be read is refused by name in the verification.
  for (const ledger of ledgers) for (const { key, value: lease } of ledger.records) {
    if (lease.executionKind !== 'process' || lease.cancelledBeforeStart || ['published', 'cancelled'].includes(lease.state) && lease.cleaned && !lease.cleanupPending) continue;
    const open = !['published', 'cancelled'].includes(lease.state) || Boolean(lease.cleanupPending);
    const directory = path.dirname(lease.viewDirectory ?? ''), views = path.join(ledger.root, 'views');
    if (!path.isAbsolute(directory) || directory === views || !containsPath(views, directory)) { unreachable.push({ root: ledger.root, key }); holding ||= open; continue; }
    if (await fs.realpath(directory).catch(unlessMissing(null)) !== directory) continue;
    try { await readSessionExecutionReceipt(lease); } catch { waiting.push(directory); holding ||= open; }
  }
  return { waiting, unreachable, holding };
}

async function hasActiveTasks(launch) {
  const tasks = parsed(await fs.readFile(path.join(launch.webDataDirectory, 'orchestration', 'ledger.json'), 'utf8').catch(unlessMissing('')))?.tasks;
  return Array.isArray(tasks) && tasks.some(task => ['starting', 'running', 'cancelling'].includes(task?.status));
}

/** `free` (no lock, or its holder has ended), `reused` (its number belongs to a
 * process that started after the lock's last renewal), `unreadable` or `held`. */
async function orchestrationOwner(launch) {
  const file = path.join(launch.webDataDirectory, 'orchestration', 'owner.lock');
  let stat, text;
  try { stat = await fs.lstat(file); text = await fs.readFile(file, 'utf8'); }
  catch (error) { if (error.code === 'ENOENT') return { state: 'free' }; throw error; }
  const pid = parsed(text)?.pid;
  if (!Number.isSafeInteger(pid) || pid <= 0) return { state: 'unreadable', file, time: stat.ctimeMs };
  if (!isProcessRunning(pid)) return { state: 'free' };
  let started = null; try { started = processStartedAt(pid); } catch { /* Counts as its holder. */ }
  return { state: started !== null && started > stat.mtimeMs + PID_REUSE_TOLERANCE_MS && Date.now() - stat.mtimeMs > OWNER_SILENT_MS ? 'reused' : 'held', file };
}

/** Locks whose holder is named by number only. One that now belongs to another
 * program would keep the start waiting for a process that has nothing to do with it. */
async function reclaimLocks({ controlRoot, launch }) {
  const harness = path.join(launch.webDataDirectory, 'harness'), storage = path.join(harness, 'session-mutations');
  const locks = [path.join(controlRoot, 'selection.lock')];
  for (const directory of [path.join(harness, 'provider-recovery'), path.join(harness, 'context')])
    for (const name of await fs.readdir(directory).catch(unlessMissing([]))) if (name.endsWith('.lock')) locks.push(path.join(directory, name));
  for (const name of await fs.readdir(storage).catch(unlessMissing([]))) if (LEDGER.test(name)) locks.push(path.join(storage, name, 'owner.lock'));
  for (const lock of locks) await reclaimReusedLock(lock);
}

/** A change history without a reference names no message and no lease: a run
 * that ended before its first commit leaves a folder every check refuses. It is
 * set aside, since a damaged one looks the same and may still hold contents. One
 * with any record, a view that a command may have written to, or an owner that
 * may be alive stays. */
async function setUnstartedLedgersAside(controlRoot, launch, restarted) {
  const storage = path.join(launch.webDataDirectory, 'harness', 'session-mutations');
  let moved = 0;
  for (const entry of await fs.readdir(storage, { withFileTypes: true }).catch(unlessMissing([]))) {
    if (!entry.isDirectory() || !LEDGER.test(entry.name)) continue;
    const root = path.join(storage, entry.name), git = path.join(root, 'git');
    if (await fs.realpath(root) !== root) continue;
    if (await fs.lstat(path.join(git, 'refs', 'devryan')).catch(unlessMissing(null))) continue;
    if ((await fs.readFile(path.join(git, 'packed-refs'), 'utf8').catch(unlessMissing(''))).includes('refs/devryan/')) continue;
    if ((await fs.readdir(path.join(root, 'views')).catch(unlessMissing([]))).length) continue;
    const lock = await fs.readFile(path.join(root, 'owner.lock'), 'utf8').catch(unlessMissing(null)), pid = lock === null ? null : parsed(lock)?.pid;
    if (lock !== null && (Number.isSafeInteger(pid) && pid > 0 ? isProcessRunning(pid) : !restarted)) continue;
    await setAside(controlRoot, 'change-history', root);
    moved++;
  }
  return moved;
}

/** Every launch leaves one folder. Ended ones of earlier boots are evidence for
 * nobody but a diagnosis, except the one an unfinished rollback names. Those of
 * this boot all stay, whatever their time says: they alone tell the next start
 * that the computer has not restarted since. */
async function removeEndedControllers(controlRoot, controllers) {
  const rollback = readRollbackIntentSync(controlRoot)?.settlement.controller.instanceID, cleared = path.join(controlRoot, 'recovery', 'cleared');
  // Out of the folder first and then deleted: one that lost only its boot would hold the next start.
  await fs.rm(cleared, { recursive: true, force: true });
  const old = controllers.filter(row => row.earlierBoot).sort((a, b) => b.startedAt - a.startedAt).slice(RETAINED_CONTROLLERS)
    .filter(row => row.ended && row.name !== rollback);
  if (!old.length) return 0;
  await fs.mkdir(cleared, { recursive: true, mode: 0o700 });
  for (const row of old) await fs.rename(row.directory, path.join(cleared, row.name));
  await fs.rm(cleared, { recursive: true });
  return old.length;
}

/** What a run that did not end by itself left in the way of the next start, in
 * one place, inside bootstrap.lock and before any recovery reads it. Nothing is
 * touched while another DevRyan holds this bundle (`held`).
 *
 * A restart of the computer proves that every process from before it has ended.
 * It counts only when every controller folder of the bundle belongs to an earlier
 * boot: each launch makes its folder first, so nothing of this bundle can then
 * have run in the current one. A folder carries its boot (`boot.json`). One from
 * a version that wrote none counts as earlier when it is clearly older than this
 * boot by two clocks that agree; otherwise it is marked as seen in this boot, and
 * the next restart proves it. A bundle without any folder gets one that says so.
 * Receipts that were never finished are then completed
 * as killed commands, and the ordinary recovery settles them. Without that proof
 * they stay as they are, and `restartRequired` says that only a restart helps.
 * A recovery prepared from the failure page is finished first: its fence covers
 * the receipts. One whose evidence has changed gives way to the proof above. */
export async function settleStoppedRuntimeAtStartup({ controlRoot, log = console, readBoot = readRunningBoot,
  finishPrepared = finishNativeBundleRebootRecoveryAtStartup, verifyArtifacts }) {
  const binding = readRuntimeBundleBinding({ DEVRYAN_RUNTIME_BUNDLE_ROOT: controlRoot }, { allowHeldInspection: true });
  if (binding.admission === 'held' || binding.selection.reconciliationRequired) return { status: 'held' };
  const launch = binding.descriptor.launch, owner = await orchestrationOwner(launch);
  const finish = () => finishPrepared({ controlRoot, ...verifyArtifacts ? { verifyArtifacts } : {} });
  if (owner.state === 'held') { await finish(); return { status: 'owned' }; }
  const boot = await readBoot(), { controllers, foreign } = await readControllers(launch, boot);
  const restarted = time => controllers.length ? controllers.every(row => row.earlierBoot) : beforeBoot(boot, time);
  const report = [];
  const mark = async () => {
    if (!controllers.length && boot.id) {
      const directory = path.join(controllersDirectory(launch), randomUUID());
      await fs.mkdir(directory, { recursive: true, mode: 0o700 });
      await recordControllerBoot(directory, { observed: true, id: boot.id });
    }
    for (const row of controllers) if (!row.recorded && !row.earlierBoot) await recordControllerBoot(row.directory, { observed: true, id: boot.id });
  };
  const setUnreadableAside = async (file, time) => {
    if (!restarted(time)) { await mark(); throw fail('bundle_restart_required'); }
    await setAside(controlRoot, path.basename(file), file);
    report.push(`set aside an unreadable ${path.basename(file)}`);
  };

  if (owner.state === 'unreadable') await setUnreadableAside(owner.file, owner.time);
  if (owner.state === 'reused') await fs.rm(owner.file, { force: true });
  await reclaimLocks({ controlRoot, launch });
  for (const name of REGISTRIES) {
    const registryPath = path.join(launch.global.state, name);
    const stat = await fs.lstat(registryPath).catch(unlessMissing(null));
    if (!stat) continue;
    const value = parsed(await fs.readFile(registryPath, 'utf8'));
    const entries = isRecord(value) && Array.isArray(value.processes) ? value.processes : null;
    if (!entries || entries.some(row => !isRecord(row) || ![row.childPid, row.ownerPid].every(pid => Number.isSafeInteger(pid) && pid > 0))) await setUnreadableAside(registryPath, stat.ctimeMs);
    else if (entries.length) await reapOrphanedManagedOpenCodeProcesses({ registryPath });
  }
  const unstarted = await setUnstartedLedgersAside(controlRoot, launch, controllers.length > 0 && restarted());
  if (unstarted) report.push(`set aside ${unstarted} change histories without a record`);

  try { await finish(); }
  catch (error) {
    if (error.code !== 'bundle_reboot_recovery_changed' || !controllers.length || !restarted()) throw error;
    await supersedeNativeBundleRebootRecovery(controlRoot);
    report.push('retired a prepared recovery whose evidence has changed');
  }

  const open = controllers.filter(row => !row.ended), { waiting, unreachable, holding } = await leasesWithoutReceipt(launch);
  // A running task needs the receipts of every controller, and here one cannot be named.
  const unproven = (!controllers.length || foreign.length > 0) && await hasActiveTasks(launch);
  let restartRequired = false;
  if (open.length || waiting.length || unreachable.length || unproven) {
    if (controllers.length && restarted()) {
      for (const row of open) await endController(controlRoot, row, boot);
      for (const directory of waiting) await replaceReceipt(controlRoot, directory, boot);
      for (const directory of unproven ? foreign : []) await setAside(controlRoot, 'foreign-controller', directory);
      if (unreachable.length) await settleUnreachableCommandsAfterRestart({ launch, commands: unreachable, currentBoot: boot.id,
        previousBoot: controllers.map(row => row.boot).find(id => UUID.test(id)), keep: record => keepRecord(controlRoot, 'command-record', record) });
      report.push(`a restart of the computer ended ${open.length} controllers and ${waiting.length + unreachable.length} commands`);
    } else {
      // Controllers of an earlier boot are proven one by one.
      for (const row of open.filter(row => row.earlierBoot)) await endController(controlRoot, row, boot);
      await mark();
      restartRequired = holding || unproven || open.some(row => !row.ended);
    }
  }
  const cleared = await removeEndedControllers(controlRoot, controllers);
  if (cleared) report.push(`removed ${cleared} old controller folders`);
  if (report.length) log.info?.(`[runtime-bundle] after a run that did not end by itself: ${report.join('; ')}`);
  return { status: 'settled', restartRequired, restarted: controllers.length > 0 && restarted() };
}
