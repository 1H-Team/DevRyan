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
import { finishNativeBundleRebootRecoveryAtStartup, supersedeNativeBundleRebootRecovery } from './native-bundle-reboot-recovery.js';
import { RECEIPT_FILE, controllerBoot, controllerEnded, controllersDirectory, recordControllerBoot } from './native-controller-record.js';
import { processStartedAt, reclaimReusedLock } from './native-setup-local-owners.js';
import { readRuntimeBundleBinding } from './runtime-bundle-binding.js';

const exec = promisify(execFile);
const fail = (code, cause) => Object.assign(new Error(code, { cause }), { code, status: 503 });
const REGISTRIES = ['managed-opencode-processes.json', 'managed-native-provider-processes.json'];
const INSTANCE = /^[a-f0-9-]{32,64}$/, LEDGER = /^[a-f0-9]{64}$/;
// Two clocks that name the same start of the computer, and a folder that is older than it.
const BOOT_CLOCK_TOLERANCE_MS = 2 * 60_000, EARLIER_BOOT_MARGIN_MS = 5 * 60_000;
// The orchestration owner renews its lock every 10 s (atomic-ledger.js).
const OWNER_SILENT_MS = 45_000, PID_REUSE_TOLERANCE_MS = 2_000;
const RETAINED_CONTROLLERS = 32;
// What the launcher writes for a command it had to kill.
const ENDED_BY_RESTART = { terminated: true, confined: true, cancelled: true, exitCode: 137 };

const unlessMissing = value => error => { if (error.code === 'ENOENT') return value; throw error; };

/** The running system: its boot session and when it started, in wall-clock time.
 * `startedAt` is null unless the kernel's own boot time and the start time of
 * process 1 agree: the first follows every change of the clock, the second keeps
 * what the clock said at the boot, so after a clock change neither is trusted. */
export async function readRunningBoot() {
  const id = await readBootSessionId();
  let startedAt = null;
  if (id && process.platform === 'darwin') try {
    const { stdout } = await exec('/usr/sbin/sysctl', ['-n', 'kern.boottime'], { timeout: 2000, maxBuffer: 1024, env: withoutLaunchSecrets(process.env) });
    const kernel = Number(/\bsec = (\d{9,11})\b/.exec(stdout)?.[1]) * 1000, first = processStartedAt(1);
    if (Number.isFinite(kernel) && first !== null && Math.abs(kernel - first) <= BOOT_CLOCK_TOLERANCE_MS) startedAt = Math.min(kernel, first);
  } catch { /* The boot session alone still proves a later restart. */ }
  return { id, startedAt };
}

const parsed = text => { try { return JSON.parse(text); } catch { return undefined; } };

async function readControllers(launch, boot) {
  const root = controllersDirectory(launch);
  const names = await fs.readdir(root, { withFileTypes: true }).catch(unlessMissing([]));
  if (names.length && await fs.realpath(root) !== root) throw fail('bundle_path_invalid');
  const controllers = [];
  for (const entry of names) {
    if (!entry.isDirectory() || !INSTANCE.test(entry.name)) continue;
    const directory = path.join(root, entry.name), startedAt = (await fs.lstat(directory)).birthtimeMs;
    const recorded = await controllerBoot(directory);
    controllers.push({ name: entry.name, directory, startedAt, recorded: recorded !== undefined, ended: await controllerEnded(directory),
      earlierBoot: recorded !== undefined ? Boolean(boot.id) && recorded !== boot.id : beforeBoot(boot, startedAt) });
  }
  return controllers;
}
const beforeBoot = (boot, time) => boot.startedAt !== null && time < boot.startedAt - EARLIER_BOOT_MARGIN_MS;

/** Beside the receipt stays who wrote it: not the launcher, but a start in a later boot. */
async function replaceReceipt(directory, boot) {
  await fs.writeFile(path.join(directory, 'ended-by-restart.json'), `${JSON.stringify({ startedIn: boot.id })}\n`, { mode: 0o600 });
  const file = path.join(directory, RECEIPT_FILE), temporary = `${file}.${randomUUID()}.tmp`;
  const handle = await fs.open(temporary, 'wx', 0o600);
  try { await handle.writeFile(`${JSON.stringify(ENDED_BY_RESTART)}\n`); await handle.sync(); } finally { await handle.close(); }
  await fs.rename(temporary, file);
}

/** Process leases that wait for a receipt their launcher never finished. */
async function leasesWithoutReceipt(launch) {
  const rows = [];
  let ledgers; try { ledgers = await readBundleLeaseInventory(launch, { unfinished: true }); }
  catch { return rows; } // A history that cannot be read is refused by name in the verification.
  for (const ledger of ledgers) for (const { value: lease } of ledger.records) {
    if (lease.executionKind !== 'process' || lease.cancelledBeforeStart || ['published', 'cancelled'].includes(lease.state) && lease.cleaned && !lease.cleanupPending) continue;
    const directory = path.dirname(lease.viewDirectory ?? ''), views = path.join(ledger.root, 'views');
    if (!path.isAbsolute(directory) || directory === views || !containsPath(views, directory)
      || await fs.realpath(directory).catch(unlessMissing(null)) !== directory) continue;
    try { await readSessionExecutionReceipt(lease); } catch { rows.push(directory); }
  }
  return rows;
}

/** `free` (no lock, or its holder has ended), `reused` (its number belongs to a
 * process that started after the lock's last renewal), `unreadable` or `held`. */
async function orchestrationOwner(launch) {
  const file = path.join(launch.webDataDirectory, 'orchestration', 'owner.lock');
  let stat, text;
  try { stat = await fs.lstat(file); text = await fs.readFile(file, 'utf8'); }
  catch (error) { if (error.code === 'ENOENT') return { state: 'free' }; throw error; }
  const pid = parsed(text)?.pid;
  if (!Number.isSafeInteger(pid) || pid <= 0) return { state: 'unreadable', file, time: stat.mtimeMs };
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

/** A change history that never reached its first commit names no message and no
 * lease: a run that ended in between leaves a folder every check refuses. One
 * with any record, or a view that a command may have written to, is kept. */
async function removeUnstartedLedgers(launch) {
  const storage = path.join(launch.webDataDirectory, 'harness', 'session-mutations');
  let removed = 0;
  for (const entry of await fs.readdir(storage, { withFileTypes: true }).catch(unlessMissing([]))) {
    if (!entry.isDirectory() || !LEDGER.test(entry.name)) continue;
    const root = path.join(storage, entry.name), git = path.join(root, 'git');
    if (await fs.realpath(root) !== root) continue;
    if (await fs.lstat(path.join(git, 'refs', 'devryan')).catch(unlessMissing(null))) continue;
    if ((await fs.readFile(path.join(git, 'packed-refs'), 'utf8').catch(unlessMissing(''))).includes('refs/devryan/')) continue;
    if ((await fs.readdir(path.join(root, 'views')).catch(unlessMissing([]))).length) continue;
    await fs.rm(root, { recursive: true });
    removed++;
  }
  return removed;
}

/** Every launch leaves one folder. Ended ones are evidence for nobody but a
 * diagnosis, except the newest (they tell in which boot this bundle last ran)
 * and the one an unfinished rollback names. */
async function removeEndedControllers(controlRoot, controllers) {
  const rollback = readRollbackIntentSync(controlRoot)?.settlement.controller.instanceID;
  const old = controllers.toSorted((a, b) => b.startedAt - a.startedAt).slice(RETAINED_CONTROLLERS).filter(row => row.ended && row.name !== rollback);
  for (const row of old) await fs.rm(row.directory, { recursive: true });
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
 * the next restart proves it. Receipts that were never finished are then completed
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
  const boot = await readBoot(), controllers = await readControllers(launch, boot);
  const restarted = time => controllers.length ? controllers.every(row => row.earlierBoot) : beforeBoot(boot, time);
  const report = [];
  const mark = async () => {
    for (const row of controllers) if (!row.recorded && !row.earlierBoot) await recordControllerBoot(row.directory, { observed: true, id: boot.id });
  };
  const setAside = async (file, time) => {
    if (!restarted(time)) { await mark(); throw fail('bundle_restart_required'); }
    await fs.rename(file, `${file}.unreadable-${randomUUID()}`);
    report.push(`set aside an unreadable ${path.basename(file)}`);
  };

  if (owner.state === 'unreadable') await setAside(owner.file, owner.time);
  if (owner.state === 'reused') await fs.rm(owner.file, { force: true });
  await reclaimLocks({ controlRoot, launch });
  for (const name of REGISTRIES) {
    const registryPath = path.join(launch.global.state, name);
    const stat = await fs.lstat(registryPath).catch(unlessMissing(null));
    if (!stat) continue;
    const value = parsed(await fs.readFile(registryPath, 'utf8'));
    const entries = isRecord(value) && Array.isArray(value.processes) ? value.processes : null;
    if (!entries || entries.some(row => !isRecord(row) || ![row.childPid, row.ownerPid].every(pid => Number.isSafeInteger(pid) && pid > 0))) await setAside(registryPath, stat.mtimeMs);
    else if (entries.length) await reapOrphanedManagedOpenCodeProcesses({ registryPath });
  }
  const unstarted = await removeUnstartedLedgers(launch);
  if (unstarted) report.push(`removed ${unstarted} change histories without a record`);

  try { await finish(); }
  catch (error) {
    if (error.code !== 'bundle_reboot_recovery_changed' || !controllers.length || !restarted()) throw error;
    await supersedeNativeBundleRebootRecovery(controlRoot);
    report.push('retired a prepared recovery whose evidence has changed');
  }

  const open = controllers.filter(row => !row.ended), leases = await leasesWithoutReceipt(launch);
  let restartRequired = false;
  if (open.length || leases.length) {
    if (controllers.length && restarted()) {
      for (const directory of [...open.map(row => row.directory), ...leases]) await replaceReceipt(directory, boot);
      for (const row of open) row.ended = true;
      report.push(`a restart of the computer ended ${open.length} controllers and ${leases.length} commands`);
    } else {
      // Controllers of an earlier boot are proven one by one.
      for (const row of open.filter(row => row.earlierBoot)) { await replaceReceipt(row.directory, boot); row.ended = true; }
      await mark();
      restartRequired = leases.length > 0 || open.some(row => !row.ended);
    }
  }
  const cleared = await removeEndedControllers(controlRoot, controllers);
  if (cleared) report.push(`removed ${cleared} old controller folders`);
  if (report.length) log.info?.(`[runtime-bundle] after a run that did not end by itself: ${report.join('; ')}`);
  return { status: 'settled', restartRequired, restarted: controllers.length > 0 && restarted() };
}
