import fs from 'node:fs/promises';
import path from 'node:path';
import { createManagedTaskScheduler, decodeLedgerSnapshot } from '@devryan/orchestration-runtime';
import { createAtomicManagedOrchestrationLedger } from '../../orchestration/atomic-ledger.js';
import { assertNoLiveOwner } from './native-bundle-startup-upgrade.js';
import { assertSelectedBundleLeasesSettled } from './native-bundle-lease-recovery.js';
import { captureRollbackRegistries } from './bundle-rollback-intent.js';
import { RECEIPT_FILE, controllerEnded, controllersDirectory } from './native-controller-record.js';
import { readRuntimeBundleBinding } from './runtime-bundle-binding.js';
import { readBundleJSON } from './bundle-migration-inventory.js';

const fail = () => Object.assign(Error('bundle_task_stop_unverified'), { code: 'bundle_task_stop_unverified', status: 503 });
const active = task => ['starting', 'running', 'cancelling'].includes(task.status);

// PID absence supplements this proof; it cannot replace the supervisor's
// acknowledgement that the entire confined controller group has terminated.
async function assertControllerReceipts(launch) {
  const root = controllersDirectory(launch);
  if (await fs.realpath(root) !== root) throw fail();
  const instances = await fs.readdir(root, { withFileTypes: true });
  if (!instances.some(instance => instance.isDirectory()) || instances.length > 1024) throw fail();
  for (const instance of instances) {
    if (instance.isFile()) continue; // Finder's .DS_Store is no controller.
    if (!instance.isDirectory() || !/^[a-f0-9-]{32,64}$/.test(instance.name)) throw fail();
    const directory = path.join(root, instance.name);
    await fs.lstat(path.join(directory, RECEIPT_FILE)); // A missing receipt keeps its own code.
    if (await fs.realpath(directory) !== directory || !await controllerEnded(directory)) throw fail();
  }
}

/** Inside bootstrap.lock, after native lease recovery, before strict bundle
 * verification. The temporary scheduler only loads and settles; it has no
 * provider transport and never activates queued work or recovery prompts. */
export async function recoverStoppedBundleManagedTasks({ controlRoot, launch, logger = console }) {
  let snapshot;
  try { snapshot = decodeLedgerSnapshot(await readBundleJSON(path.join(launch.webDataDirectory, 'orchestration', 'ledger.json')), { requireResultEnvelopes: false }); }
  catch (error) { if (error.code === 'ENOENT') return { status: 'clean' }; throw error; }
  if (!snapshot.tasks.some(active)) return { status: 'clean' };

  await assertNoLiveOwner(launch);
  const assertPhysicalStop = async () => {
    await assertControllerReceipts(launch);
    await captureRollbackRegistries(launch.global.state);
    await assertSelectedBundleLeasesSettled({ controlRoot, unfinished: true });
  };
  await assertPhysicalStop();
  const ledger = createAtomicManagedOrchestrationLedger({ dataDirectory: launch.webDataDirectory, logger });
  let scheduler;
  try {
    await ledger.acquireOwnership();
    const assertStopped = async () => {
      await ledger.verifyOwnership();
      await assertPhysicalStop();
    };
    const noExecution = async () => { throw fail(); };
    scheduler = createManagedTaskScheduler({
      executor: { start: noExecution, resume: noExecution, reconcile: noExecution, observe: noExecution },
      persistence: {
        load: async () => { await assertStopped(); return ledger.load(); },
        save: async (value, observation) => { await assertStopped(); return ledger.save(value, observation); },
        // Released native-job proofs share the ledger's commit protocol; this
        // settling scheduler loads and keeps them exactly as the runtime does.
        loadNativeJobProofShards: async () => { await assertStopped(); return ledger.loadNativeJobProofShards(); },
        putNativeJobProofShard: async (shard, text) => { await assertStopped(); return ledger.putNativeJobProofShard(shard, text); },
        removeNativeJobProofShard: async (shard) => { await assertStopped(); return ledger.removeNativeJobProofShard(shard); },
      },
      logger,
    });
    await scheduler.recoverStoppedRuntime(assertStopped);
    return { status: 'recovered' };
  } finally {
    try { await scheduler?.shutdown(); }
    finally { await ledger.releaseOwnership(); }
  }
}

export async function recoverSelectedBundleTasksAtStartup({ controlRoot, log = console }) {
  try {
    const binding = readRuntimeBundleBinding({ DEVRYAN_RUNTIME_BUNDLE_ROOT: controlRoot }, { allowHeldInspection: true });
    if (binding.admission === 'held' || binding.selection.reconciliationRequired) return { status: 'held' };
    const result = await recoverStoppedBundleManagedTasks({ controlRoot, launch: binding.descriptor.launch, logger: log });
    if (result.status === 'recovered') log.info?.('[runtime-bundle] settled managed tasks after verified native termination');
    return result;
  } catch (error) {
    const code = /^[a-z][a-z0-9_]{1,100}$/.test(error?.code ?? '') ? error.code : 'bundle_task_stop_unverified';
    log.warn?.(`[runtime-bundle] managed task recovery refused: ${code}`);
    return { status: 'failed', code };
  }
}
