import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { randomUUID, createHash } from 'node:crypto';
import { decodeLedgerSnapshot } from '@devryan/orchestration-runtime';

// A selected bundle as a run with one running and one queued task leaves it.
const roots = [];
export const removeStoppedBundles = () => Promise.all(roots.splice(0).map(root => fs.rm(root, { recursive: true, force: true })));
const hash = bytes => createHash('sha256').update(bytes).digest('hex');

export async function stoppedBundle() {
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-bundle-task-recovery-'))); roots.push(root);
  const controlRoot = path.join(root, 'control'), bundleRoot = path.join(controlRoot, 'bundles', 'selected');
  const launch = { opencodeDatabasePath: path.join(bundleRoot, 'opencode', 'opencode.db'), webDataDirectory: path.join(bundleRoot, 'web-data'),
    webConfigDirectory: path.join(bundleRoot, 'config', 'openchamber'), opencodeConfigDirectory: path.join(bundleRoot, 'config', 'opencode'),
    reviewedNativeConfigPath: path.join(bundleRoot, 'config', 'reviewed-native.json'), reviewedPluginManifestPath: path.join(bundleRoot, 'config', 'reviewed-plugins.json'),
    controllerBinary: path.join(root, 'controller'), writerBinary: path.join(root, 'writer'),
    artifactManifestPath: path.join(root, 'native-bundle.json'), artifactManifestSha256: 'a'.repeat(64), global: {} };
  for (const key of ['home', 'data', 'state', 'cache', 'bin', 'log', 'repos', 'tmp']) launch.global[key] = path.join(bundleRoot, 'global', key);
  launch.global.config = launch.opencodeConfigDirectory;
  for (const directory of [launch.webDataDirectory, launch.webConfigDirectory, ...Object.values(launch.global)]) await fs.mkdir(directory, { recursive: true, mode: 0o700 });
  const project = path.join(root, 'project'); await fs.mkdir(project);
  const descriptor = { schema: 1, bundleID: 'selected', generation: 2, createdAt: 1, launch,
    projectMap: [{ sourceDirectory: project, targetDirectory: project, mode: 'identity' }],
    checkpoint: { checkpointID: 'checkpoint', ownerID: 'owner', generation: 2, settledAt: 1, databasePath: launch.opencodeDatabasePath,
      webDataDirectory: launch.webDataDirectory, webConfigDirectory: launch.webConfigDirectory, opencodeConfigDirectory: launch.opencodeConfigDirectory },
    preparedManifestPath: path.join(bundleRoot, 'prepared.json'), migrationReceiptPath: path.join(bundleRoot, 'sources', 'migration.json') };
  for (const file of [launch.opencodeDatabasePath, launch.reviewedNativeConfigPath, launch.reviewedPluginManifestPath, descriptor.migrationReceiptPath]) {
    await fs.mkdir(path.dirname(file), { recursive: true }); await fs.writeFile(file, '{}');
  }
  const descriptorBytes = JSON.stringify(descriptor); await fs.writeFile(path.join(bundleRoot, 'descriptor.json'), descriptorBytes);
  const preparedBytes = JSON.stringify({ schema: 1, bundleID: 'selected', checkpointID: 'checkpoint', descriptorSha256: hash(descriptorBytes) });
  await fs.writeFile(descriptor.preparedManifestPath, preparedBytes);
  await fs.writeFile(path.join(controlRoot, 'selection.json'), JSON.stringify({ schema: 1, revision: 1, selectedBundleID: 'selected', previousBundleID: null,
    transition: 'activate', reconciliationRequired: false, preparedManifestSha256: hash(preparedBytes) }), { mode: 0o600 });
  const controllerDirectory = path.join(bundleRoot, '.native-controller', randomUUID());
  await fs.mkdir(controllerDirectory, { recursive: true, mode: 0o700 });
  const receiptFile = path.join(controllerDirectory, 'termination.json');
  await fs.writeFile(receiptFile, JSON.stringify({ terminated: true, confined: true, cancelled: true, exitCode: 130 }), { mode: 0o600 });
  const golden = JSON.parse(await fs.readFile(new URL('../../../../../orchestration-runtime/fixtures/ledger-current.json', import.meta.url), 'utf8'));
  const running = { ...golden.tasks[0], status: 'running', leaseToken: 'dvr_lease_stopped', finishedAt: null, attempt: 2, executionKind: 'resume' };
  const queued = { ...running, taskId: 'dvr_task_queued', idempotencyKey: 'queued', sequence: 2, status: 'queued', leaseToken: null,
    childSessionId: null, startedAt: null, executionKind: 'start', attempt: 1 };
  const ledgerFile = path.join(launch.webDataDirectory, 'orchestration', 'ledger.json');
  await fs.mkdir(path.dirname(ledgerFile), { recursive: true });
  await fs.writeFile(ledgerFile, JSON.stringify({ version: 1, tasks: [running, queued], resultEnvelopes: [] }));
  const before = await fs.readFile(ledgerFile, 'utf8');
  return { root, project, controlRoot, launch, running, receiptFile, ledgerFile, before,
    read: async () => decodeLedgerSnapshot(JSON.parse(await fs.readFile(ledgerFile, 'utf8'))) };
}
