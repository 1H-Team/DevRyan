import fs from 'node:fs/promises';
import path from 'node:path';
import { createHash, randomBytes } from 'node:crypto';
import { createRuntimeBundleLifecycle, nativeUpgradeBundleID } from './runtime-bundle-lifecycle.js';
import { readRuntimeBundleBinding } from './runtime-bundle-binding.js';
import { isStaleRebindClone } from './runtime-bundle.js';
import { recordStartupBundleUpgradeFailure } from './bundle-startup-upgrade-status.js';
import { isNativePrimaryRuntimeVersion } from '../../../../../harness-runtime/lib/provider-recovery-policy.js';
import { recordStartupFindings } from './startup-notices.js';
import { artifactDiagnostic } from '@devryan/shared-runtime/startup-diagnostics.js';
import { readNativeRuntimeManifest } from './native-artifacts.js';
import { isProcessRunning, readManagedOpenCodeRegistry, readProcessStartTime,
  reapOrphanedManagedOpenCodeProcesses } from '../managed-process-registry.js';
import { resolveQaTargetOpenCodeVersion } from '../version-policy.js';
import { assertSelectedBundleLeasesSettled } from './native-bundle-lease-recovery.js';

const fail = code => Object.assign(new Error(code), { code, status: 503 });
const hash = bytes => createHash('sha256').update(bytes).digest('hex');
// Any finite code is kept: collapsing it hid which check refused.
const finiteCode = error => /^[a-z][a-z0-9_]{1,100}$/.test(error?.code ?? '') ? error.code : 'bundle_startup_upgrade_failed';
const exists = async file => {
  try { await fs.lstat(file); return true; }
  catch (error) { if (error.code === 'ENOENT' || error.code === 'ENOTDIR') return false; throw error; }
};
const release = value => /^(\d+)\.(\d+)\.(\d+)(?:-|$)/.exec(value ?? '')?.slice(1).map(Number) ?? null;
const newer = (left, right) => {
  const a = release(left), b = release(right);
  if (!a || !b) return false;
  for (let index = 0; index < 3; index++) if (a[index] !== b[index]) return a[index] > b[index];
  return false;
};

/** Reads only the version and digest that decide whether to attempt the
 * upgrade. The lifecycle verifies both artifact sets before using either. */
const readManifest = async (file, purpose = 'current') => {
  const { bytes, manifest } = await readNativeRuntimeManifest(file, purpose);
  return { version: typeof manifest?.opencodeVersion === 'string' ? manifest.opencodeVersion : null, sha256: hash(bytes), claudeBaseManifestSha256: manifest.claudeBaseManifestSha256 };
};

const registryOptions = launch => ({ registryPath: path.join(launch.global.state, 'managed-opencode-processes.json') });
const ownerAlive = record => {
  if (!isProcessRunning(record.ownerPid)) return false;
  const started = record.ownerStartTime ? readProcessStartTime(record.ownerPid) : null;
  return started === null || started === record.ownerStartTime;
};

/** No other process may own the source bundle: no live owner or controller in
 * its managed-process registry and no live holder of its orchestration lock. */
export const assertNoLiveOwner = async launch => {
  for (const record of readManagedOpenCodeRegistry(registryOptions(launch))) {
    if (ownerAlive(record) || isProcessRunning(record.childPid)) throw fail('bundle_upgrade_owner_active');
  }
  let owner;
  try { owner = JSON.parse(await fs.readFile(path.join(launch.webDataDirectory, 'orchestration', 'owner.lock'), 'utf8')); }
  catch (error) { if (error.code === 'ENOENT') return; throw fail('bundle_upgrade_owner_active'); }
  if (!Number.isSafeInteger(owner?.pid) || owner.pid <= 0 || isProcessRunning(owner.pid)) throw fail('bundle_upgrade_owner_active');
};

/** Removes the copy an earlier start left for this revision, finished or not. The
 * previous runtime may have worked since, so a leftover copy is never selected: it
 * would lose that work, or repeat a refusal whose cause is gone. A candidate named
 * for the current revision is never the selected bundle or a rollback target. */
const sweepLeftoverCandidate = async (controlRoot, bundleID, selection) => {
  const bundles = path.join(controlRoot, 'bundles'), root = path.join(bundles, bundleID);
  if (!await exists(root)) return;
  if ([selection.selectedBundleID, selection.previousBundleID].includes(bundleID)) throw fail('bundle_candidate_selected');
  const stat = await fs.lstat(root);
  if (!stat.isDirectory() || stat.isSymbolicLink() || await fs.realpath(root) !== root) throw fail('bundle_path_invalid');
  // Never remove in place: an interrupted removal leaves only a sibling the next launch sweeps.
  const stale = path.join(bundles, `.stale-${randomBytes(8).toString('hex')}`);
  await fs.rename(root, stale);
  await fs.rm(stale, { recursive: true });
};

/** Cold upgrade of the selected bundle at startup, inside the bootstrap lock and
 * before any data owner, controller or admission exists. It runs only when the
 * selected artifact differs from this application's pinned artifact, and it
 * never downgrades OpenCode. When the OpenCode version and core digest are
 * unchanged the lifecycle rebinds the selected bundle to the new artifacts in
 * place, without a data copy, and journals the previous launch for rollback.
 * Otherwise it performs the verified clone, credential capture and selector CAS,
 * and keeps the previous bundle as the rollback target. A failure leaves the
 * selection unchanged and is recorded, never thrown. When the selected runtime
 * is an older reviewed native release, this process runs it instead of the pin
 * and the upgrade retries at the next start. */
export async function upgradeSelectedNativeBundleAtStartup({ controlRoot, env = process.env, artifactDirectory,
  verifyArtifacts, credentialProcess, createLifecycle = createRuntimeBundleLifecycle, log = console }) {
  let upgradeStartedAt, selectedVersion = null, expected;
  recordStartupBundleUpgradeFailure(null);
  const refused = (code, error) => {
    const retained = expected && newer(expected, selectedVersion) && isNativePrimaryRuntimeVersion(selectedVersion) ? selectedVersion : null;
    recordStartupBundleUpgradeFailure(code, error, retained);
    recordStartupFindings('bundle_upgrade', [{ code, scope: 'upgrade', key: error?.detail?.cause ?? 'not-applied' }], {});
    const diagnostic = artifactDiagnostic(error);
    log.warn?.(`[runtime-bundle] startup upgrade not applied: ${code}${error?.detail ? ` ${JSON.stringify(error.detail)}` : ''}`);
    if (upgradeStartedAt !== undefined) log.warn?.('[runtime-bundle] startup phase', {
      phase: 'bundle_upgrade', outcome: 'failed', elapsedMs: Date.now() - upgradeStartedAt, code, ...(diagnostic ? { diagnostic } : {}),
    });
    return { status: 'failed', code, ...(diagnostic ? { diagnostic } : {}) };
  };
  try { expected = resolveQaTargetOpenCodeVersion(env).version; } catch { return { status: 'skipped' }; }
  try {
    const binding = readRuntimeBundleBinding({ DEVRYAN_RUNTIME_BUNDLE_ROOT: controlRoot }, { allowHeldInspection: true });
    if (binding.admission === 'held' || binding.selection.reconciliationRequired) return { status: 'held' };
    const launch = binding.descriptor.launch;
    const selected = await readManifest(launch.artifactManifestPath, 'bundle-source');
    selectedVersion = selected?.version ?? null;
    if (selected?.version === expected && binding.selection.transition === 'rollback') return { status: 'current' };
    const shipped = await readManifest(path.join(artifactDirectory, 'native-bundle.json'));
    // A cloned bundle rebound without resealing its clone proof cannot boot; the
    // lifecycle restores its journaled launch and upgrades it again.
    const staleClone = await isStaleRebindClone(controlRoot, binding.descriptor, binding.selection);
    if (!staleClone && selected?.version === expected && (selected.sha256 === shipped?.sha256 || selected.claudeBaseManifestSha256 === shipped?.sha256)) return { status: 'current' };
    if (shipped?.version !== expected) return refused('bundle_upgrade_unavailable');
    if (newer(selected?.version, expected)) return refused('bundle_runtime_newer_than_application');
    upgradeStartedAt = Date.now();
    // The next controller launch reaps dead owners' orphans anyway; a live owner is never touched.
    const reaped = await reapOrphanedManagedOpenCodeProcesses(registryOptions(launch));
    if (reaped.kept.length || reaped.reaped.some(entry => !entry.terminated)) throw fail('bundle_upgrade_owner_active');
    await assertNoLiveOwner(launch);
    await assertSelectedBundleLeasesSettled({ controlRoot });
    await sweepLeftoverCandidate(controlRoot, nativeUpgradeBundleID(shipped.sha256, binding.selection.revision), binding.selection);
    const lifecycle = createLifecycle({ binding, neverStarted: true, getController: () => null,
      closeAdmission: async () => {}, assertAdmissionClosed: () => assertNoLiveOwner(launch),
      stopProducers: async () => {}, drainStores: async () => {}, executionHost: { drain: async () => {} },
      artifactDirectory, verifyArtifacts, credentialProcess });
    const result = await lifecycle.upgrade({ expectedRevision: binding.selection.revision });
    const mode = result.mode === 'rebind' ? 'rebind' : 'clone';
    log.info?.(mode === 'rebind'
      ? `[runtime-bundle] rebound the selected runtime to new artifacts at OpenCode ${shipped.version} without a data copy`
      : `[runtime-bundle] upgraded the selected runtime from OpenCode ${selected?.version ?? 'unknown'} to ${shipped.version}`);
    log.info?.('[runtime-bundle] startup phase', { phase: 'bundle_upgrade', outcome: 'completed', mode, elapsedMs: Date.now() - upgradeStartedAt });
    return { status: 'upgraded', mode, revision: result.revision, from: selected?.version ?? null, to: shipped.version };
  } catch (error) {
    return refused(finiteCode(error), error);
  }
}
