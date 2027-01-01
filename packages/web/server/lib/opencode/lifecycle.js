import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { formatPackagedAgentSyncConflicts } from './packaged-agent-sync.js';
import { buildVisibleSkillPolicy } from './skill-policy.js';
import { migrateLegacyAgentsConfig, resolveSlimConfig } from './slim-config.js';
import { probe as probeOpenCodeRuntime, resolveExpectedOpenCodeVersion } from './readiness-probe.js';
import { isNativeOpenCodeVersion } from './version-policy.js';
import { projectFaultCode, projectFaultReason } from './runtime-host/project-faults.js';
import { readStartupBundleUpgradeFailure, readStartupBundleUpgradeDiagnostic } from './runtime-host/bundle-startup-upgrade-status.js';
import { artifactDiagnostic, describeArtifactFailure, describeStartupCode, startupFailureCode } from '@devryan/shared-runtime/startup-diagnostics.js';

const unavailable=(code='native_runtime_bundle_required')=>Object.assign(new Error(code==='native_runtime_owner_mismatch'?'Inherited runtime process requires a fresh server owner':'Verified native runtime bundle required'),{code,status:503});
// Readiness would refuse this runtime with version_mismatch; startup normally
// upgrades it first (runtime-host/native-bundle-startup-upgrade.js).
const upgradeRequired=(version,expected)=>{
  const failure=readStartupBundleUpgradeFailure();
  const diagnostic=readStartupBundleUpgradeDiagnostic();
  if(failure==='native_runtime_artifacts_unverified')return Object.assign(new Error(describeArtifactFailure(diagnostic)),{code:failure,status:503,...diagnostic?{diagnostic}:{}});
  return Object.assign(new Error(`Native runtime OpenCode ${version} must be upgraded to ${expected}${failure?`; the startup upgrade did not complete (${failure})`:''}. Restart DevRyan to retry the upgrade.`),{code:'bundle_upgrade_required',status:503});
};
function normalizeWorkingDirectoryCandidate(value) {
  if (typeof value !== 'string') {
    return null;
  }
  const trimmed = value.trim();
  if (!trimmed) {
    return null;
  }
  return path.resolve(trimmed);
}

function isExistingDirectory(candidate) {
  try {
    return Boolean(candidate) && fs.statSync(candidate).isDirectory();
  } catch {
    return false;
  }
}

function resolveManagedWorkingDirectoryFromSettings(settings, fallbackDirectory, sanitizeProjects) {
  const candidates = [];
  const lastDirectory = normalizeWorkingDirectoryCandidate(settings?.lastDirectory);
  if (lastDirectory) {
    candidates.push(lastDirectory);
  }

  const projects = typeof sanitizeProjects === 'function'
    ? sanitizeProjects(settings?.projects)
    : (Array.isArray(settings?.projects) ? settings.projects : []);
  const activeProjectId = typeof settings?.activeProjectId === 'string' ? settings.activeProjectId : '';
  const activeProject = Array.isArray(projects)
    ? projects.find((project) => project?.id === activeProjectId)
    : null;
  const activeProjectDirectory = normalizeWorkingDirectoryCandidate(activeProject?.path);
  if (activeProjectDirectory) {
    candidates.push(activeProjectDirectory);
  }

  if (Array.isArray(projects)) {
    for (const project of projects) {
      const projectDirectory = normalizeWorkingDirectoryCandidate(project?.path);
      if (projectDirectory) {
        candidates.push(projectDirectory);
      }
    }
  }

  for (const candidate of candidates) {
    if (isExistingDirectory(candidate)) {
      return candidate;
    }
  }

  return normalizeWorkingDirectoryCandidate(fallbackDirectory) || os.homedir();
}

/** Lifecycle never discovers or starts an ambient OpenCode executable. */
export const createOpenCodeLifecycleRuntime = (deps) => {
  const {state,env={},syncToHmrState=()=>{},syncFromHmrState=()=>{},buildOpenCodeUrl,getOpenCodeAuthHeaders=()=>({}),
    setOpenCodePort=port=>{state.openCodePort=port;},setDetectedOpenCodeApiPrefix=()=>{},setupProxy=()=>{},ensureOpenCodeApiPrefix=()=>{},
    pauseManagedBrowserLeases=async()=>null,resumeManagedBrowserLeases=async()=>{},getActiveSessionCount=()=>0,
    syncPackagedAgents=async()=>({changed:false}),syncRuntimeAgentOverlays=async()=>({changed:false}),
    readSettingsFromDisk=async()=>({}),
    sanitizeProjects=value=>Array.isArray(value)?value:[],sanitizeHiddenSkills=value=>Array.isArray(value)?value:[],discoverSkills=()=>[],
    resolveSlimConfiguration=resolveSlimConfig,migrateAgentsConfiguration=migrateLegacyAgentsConfig,
    withManagedRuntimeRestart=action=>action(),
    onOpenCodeRestarted=()=>{},onStartupStatus=()=>{},assertExecutionReady=()=>{},getNativeRuntime=()=>null,getRuntimeBundle=()=>null,
    probeOpenCodeReadiness=probeOpenCodeRuntime,healthCheckIntervalMs=15000} = deps;
  const assertNative = () => {
    const native=getNativeRuntime(),bundle=getRuntimeBundle();
    if(!native||bundle?.descriptor.generation!==2||env.ENV_SKIP_OPENCODE_START||env.ENV_CONFIGURED_OPENCODE_HOST)throw unavailable();
    return {native,bundle};
  };
  const emitStartupStatus=text=>onStartupStatus(text);
  state.openCodeStartup ??= { state: 'idle', attempt: 0, code: null };
  let readinessWindow;
  const isStartupReadinessPending = () => Boolean(readinessWindow
    && readinessWindow.pending
    && state.openCodeStartup.state === 'starting' && state.openCodeStartup.attempt === readinessWindow.attempt
    && Date.now() < readinessWindow.deadline);
  const assertCurrentStartup = (attempt) => {
    if (state.openCodeStartup.attempt !== attempt) {
      throw Object.assign(new Error('OpenCode startup was superseded'), { code: 'opencode_startup_superseded' });
    }
  };
  const runStartup = async (operation) => {
    const attempt = state.openCodeStartup.attempt + 1;
    state.openCodeStartup = { state: 'starting', attempt, code: null };
    state.lastOpenCodeError = null;
    state.isOpenCodeReady = false;
    const window = { attempt, deadline: Date.now() + 20_000, pending: true };
    readinessWindow = window;
    try {
      const result = await operation(attempt);
      assertCurrentStartup(attempt);
      if (state.openCodeStartup.attempt === attempt) {
        state.openCodeStartup = { state: 'ready', attempt, code: null };
      }
      return result;
    } catch (error) {
      if (state.openCodeStartup.attempt === attempt) {
        const code = startupFailureCode({ code: error?.code ?? error?.message, cause: error?.cause });
        const diagnostic = artifactDiagnostic(error);
        state.openCodeStartup = { state: 'failed', attempt, code, ...(diagnostic ? { diagnostic } : {}) };
        state.isOpenCodeReady = false;
        state.lastOpenCodeError = diagnostic ? describeArtifactFailure(diagnostic) : describeStartupCode(code) ?? error?.message ?? code;
        syncToHmrState();
      }
      throw error;
    } finally {
      window.pending = false;
    }
  };
  let startupPromise;
  const startStartup = (operation) => {
    if (startupPromise) return startupPromise;
    // Publish ownership before configuration callbacks can request another start.
    const pending = runStartup(attempt => Promise.resolve().then(() => operation(attempt)))
      .finally(() => { if (startupPromise === pending) startupPromise = null; });
    startupPromise = pending;
    return pending;
  };
  const waitForPendingStartup = () => state.currentRestartPromise ?? startupPromise ?? Promise.resolve();
  // A fault in the files of the project that is open must not stop the start: the agents are then prepared
  // without that project. A fault in the host's own settings shows in the second run too and still stops it.
  const withoutFaultyProject = async (directory, prepare) => {
    try {
      return await prepare(directory);
    } catch (error) {
      if (!directory) throw error;
      const result = await prepare(null);
      console.warn(`[OpenCode] The agents are prepared without the settings of the open project: ${projectFaultReason(projectFaultCode(error))}`);
      return result;
    }
  };
  const prepareAgentRuntimeConfig = async () => {
    let settings = {};
    try {
      settings = await readSettingsFromDisk();
    } catch {
      settings = {};
    }

    const resolvedWorkingDirectory = resolveManagedWorkingDirectoryFromSettings(
      settings,
      state.openCodeWorkingDirectory,
      sanitizeProjects
    );
    const hiddenSkills = sanitizeHiddenSkills(settings?.hiddenSkills) || [];
    const skills = await withoutFaultyProject(resolvedWorkingDirectory, discoverSkills);
    const skillPolicy = buildVisibleSkillPolicy({ skills, hiddenSkills });
    // Renames the former plugin's config file once; it never throws or blocks startup.
    migrateAgentsConfiguration();
    const slimConfig = await withoutFaultyProject(resolvedWorkingDirectory, directory => resolveSlimConfiguration(directory));
    return { workingDirectory: resolvedWorkingDirectory, slimConfig, skillPolicy, packagedOptions: {
      agentOverrides: {},
      skillPolicy,
    } };
  };
  const getPackagedAgentPrompts = async () => {
    const { packagedOptions } = await prepareAgentRuntimeConfig();
    return { prompts: (await syncPackagedAgents({ ...packagedOptions, dryRun: true })).prompts ?? [] };
  };
  const restorePackagedAgentPrompt = async ({ name, expectedHash } = {}) => {
    if (typeof name !== 'string' || !/^[a-zA-Z0-9_-]{1,128}$/.test(name)
      || typeof expectedHash !== 'string' || !/^[a-f0-9]{64}$/.test(expectedHash)) {
      throw Object.assign(new Error('A packaged agent name and its current revision are required'), { status: 400 });
    }
    const { packagedOptions } = await prepareAgentRuntimeConfig();
    const result = await syncPackagedAgents({ ...packagedOptions, restoreAgentNames: [name],
      expectedAgentHashes: { [name]: expectedHash }, restoreOnly: true });
    return { changed: result.changed, backups: result.restored ?? [] };
  };
  const syncManagedAgentRuntimeConfig = async (attempt = state.openCodeStartup.attempt) => {
    const { workingDirectory, slimConfig, skillPolicy, packagedOptions } = await prepareAgentRuntimeConfig();
    assertCurrentStartup(attempt);
    if (workingDirectory !== state.openCodeWorkingDirectory) {
      state.openCodeWorkingDirectory = workingDirectory;
      syncToHmrState();
    }
    const packagedResult = await syncPackagedAgents(packagedOptions);
    assertCurrentStartup(attempt);
    const conflicts = Array.isArray(packagedResult?.conflicts) ? packagedResult.conflicts : [];
    if (conflicts.length > 0) {
      const message = formatPackagedAgentSyncConflicts(conflicts)
        || 'Packaged agent sync conflict';
      console.warn(`[OpenCode] ${message} Continuing with existing runtime agent files.`);
    }
    const overlayResult = await withoutFaultyProject(state.openCodeWorkingDirectory,
      directory => syncRuntimeAgentOverlays({ workingDirectory: directory, skillPolicy }));
    assertCurrentStartup(attempt);

    if (packagedResult?.changed) {
      console.log('[OpenCode] Synced packaged agents', {
        written: packagedResult.written ?? [],
        updated: packagedResult.updated ?? [],
        removed: packagedResult.removed ?? [],
      });
    }

    if (overlayResult?.changed) {
      console.log('[OpenCode] Synced runtime agent overlays', {
        written: overlayResult.written ?? [],
        updated: overlayResult.updated ?? [],
        removed: overlayResult.removed ?? [],
        targetConfigDirectory: overlayResult.targetConfigDirectory ?? null,
      });
    }

    return {
      changed: Boolean(packagedResult?.changed || overlayResult?.changed),
      conflicts,
      packaged: packagedResult ?? { changed: false, conflicts: [] },
      overlays: overlayResult ?? { changed: false, targetConfigDirectory: null },
      targetConfigDirectory: overlayResult?.targetConfigDirectory ?? null,
      slimPreset: slimConfig.activePreset || null,
      slimConfigDirectory: slimConfig.configDirectory,
      runtimeApplied: true,
      requiresReload: true,
    };
  };

  const waitForRuntimeReadiness = async ({ generation, timeoutMs, intervalMs, describe, attempt = state.openCodeStartup.attempt }) => {
    const deadline = Date.now() + timeoutMs;
    let last = null;
    do {
      try {
        last = await probeOpenCodeReadiness({
          generation,
          baseUrl: buildOpenCodeUrl('/', ''),
          headers: getOpenCodeAuthHeaders(),
          timeoutMs: Math.max(1, Math.min(3000, deadline - Date.now())),
        });
      } catch {
        last = { ready: false, reason: 'unreachable' };
      }
      assertCurrentStartup(attempt);
      if (last.ready) {
        state.openCodeGeneration = last.generation;
        if (last.version) state.openCodeVersion = last.version;
        return last;
      }
      // An invalid generation declaration never becomes ready.
      if (last.reason === 'generation_invalid') break;
      if (Date.now() >= deadline) break;
      await new Promise((resolve) => setTimeout(resolve, intervalMs));
    } while (Date.now() < deadline);

    const reason = last?.reason ?? 'timeout';
    assertCurrentStartup(attempt);
    const error = new Error(describe(reason));
    error.code = 'opencode_runtime_not_ready';
    error.reason = reason;
    state.isOpenCodeReady = false;
    state.lastOpenCodeError = error.message;
    throw error;
  };

  const waitForOpenCodeReady=async(timeoutMs=20000,intervalMs=400,attempt=state.openCodeStartup.attempt)=>{
    assertNative();if(!state.openCodePort)throw unavailable();
    await waitForRuntimeReadiness({generation:2,timeoutMs,intervalMs,attempt,describe:reason=>`Native runtime is not ready: ${reason}`});
    assertCurrentStartup(attempt);
    state.isOpenCodeReady=true;state.lastOpenCodeError=null;state.openCodeNotReadySince=0;syncToHmrState();
  };
  const waitForAgentPresence=async(agentName,timeoutMs=15000,intervalMs=300)=>{
    assertNative();await waitForRuntimeReadiness({generation:2,timeoutMs,intervalMs,describe:reason=>`Agent "${agentName}" runtime catalog is not ready: ${reason}`});
  };
  const launchOpenCode=async(attempt)=>{
    state.isOpenCodeReady=false;assertExecutionReady();const {native,bundle}=assertNative();
    assertCurrentStartup(attempt);
    if (!isNativeOpenCodeVersion(bundle.version)) throw unavailable();
    // An invalid QA override is left for the readiness probe to report.
    let expectedVersion=null;try{expectedVersion=resolveExpectedOpenCodeVersion(2);}catch{}
    // A refused upgrade leaves a runtime that meets the pin, or the retained older reviewed one
    // the pin then names for this process; it launches and the upgrade retries next start.
    if(expectedVersion&&bundle.version!==expectedVersion)throw upgradeRequired(bundle.version,expectedVersion);
    state.openCodeWorkingDirectory=bundle.descriptor.projectMap[0].targetDirectory;
    state.openCodeGeneration=2;state.isExternalOpenCode=false;
    const instance=await native.start({ beforeConfiguration: async () => {
      assertCurrentStartup(attempt);
      await syncManagedAgentRuntimeConfig(attempt);assertCurrentStartup(attempt);emitStartupStatus('Starting the verified native runtime…');
    } });assertCurrentStartup(attempt);state.openCodeProcess=instance;state.openCodeVersion=bundle.version;
    state.openCodeBaseUrl=instance.url;setOpenCodePort(instance.port);setDetectedOpenCodeApiPrefix('');syncToHmrState();
    await waitForOpenCodeReady(20000,400,attempt);assertCurrentStartup(attempt);return instance;
  };
  const startOpenCode=()=>state.currentRestartPromise??startStartup(launchOpenCode);
  let pausedBrowserLeases;
  let browserLeasesPaused=false;
  let restartRecoveryRequired=false;
  const restartOpenCode=async()=>{
    if(state.isShuttingDown)return;if(state.currentRestartPromise)return state.currentRestartPromise;
    const restartStartedAt=Date.now();
    // Publish the promise before any injected operation can fail synchronously.
    const pendingStartup = startupPromise;
    state.currentRestartPromise=Promise.resolve().then(async()=>{
      // A restart may recover a failed boot, but must never invalidate its native callback.
      await pendingStartup?.catch(()=>{});
      if(state.isShuttingDown)return;
      return withManagedRuntimeRestart(() => startStartup(async(attempt)=>{
      state.isRestartingOpenCode=true;state.isOpenCodeReady=false;state.openCodeNotReadySince=Date.now();
      try{
        assertNative();
        if(!browserLeasesPaused){pausedBrowserLeases=await pauseManagedBrowserLeases('opencode_restart');browserLeasesPaused=true;}
        if(state.openCodeProcess){if(state.openCodeProcess.hasExited())await state.openCodeProcess.killForRecovery();else await state.openCodeProcess.close();}
        state.openCodeProcess=null;state.openCodePort=null;syncToHmrState();
        await launchOpenCode(attempt);if(state.expressApp){setupProxy(state.expressApp);ensureOpenCodeApiPrefix();}
        await onOpenCodeRestarted({restartStartedAt});
        await resumeManagedBrowserLeases(pausedBrowserLeases);
        browserLeasesPaused=false;pausedBrowserLeases=undefined;restartRecoveryRequired=false;
        // The first start may have failed, or was still finishing: nothing else would notice this process ending.
        if(!state.healthCheckInterval)startHealthMonitoring(healthCheckIntervalMs);
      }catch(error){restartRecoveryRequired=true;state.lastOpenCodeError=error.message;state.isOpenCodeReady=false;throw error;}
      finally{state.isRestartingOpenCode=false;syncToHmrState();}
      }));
    }).finally(()=>{state.currentRestartPromise=null;});return state.currentRestartPromise;
  };
  const bootstrapOpenCodeAtStartup=()=>state.currentRestartPromise??startStartup(async(attempt)=>{
    const {native,bundle}=assertNative();syncFromHmrState();state.isOpenCodeReady=false;
    // A process inherited from an older module has no authority in this owner.
    if(state.openCodeProcess&&!state.openCodeProcess.hasExited()){
      if(state.openCodeGeneration!==2||state.openCodeVersion!==bundle.version||native.isReady?.()!==true){
        const error=unavailable('native_runtime_owner_mismatch');state.lastOpenCodeError=error.message;syncToHmrState();throw error;
      }
      await waitForOpenCodeReady(20000,400,attempt);return;
    }
    return launchOpenCode(attempt);
  });
  let failures=0;
  const triggerHealthCheck=async()=>{
    if(state.isShuttingDown||state.isRestartingOpenCode)return;
    if(restartRecoveryRequired){await restartOpenCode();return;}
    if(!state.openCodeProcess)return;
    if(state.openCodeProcess.hasExited()){await restartOpenCode();return;}
    const attempt=state.openCodeStartup.attempt;
    const result=await probeOpenCodeReadiness({generation:2,baseUrl:buildOpenCodeUrl('/',''),headers:getOpenCodeAuthHeaders(),signal:AbortSignal.timeout(5000)}).catch(()=>({ready:false}));
    if(state.openCodeStartup.attempt!==attempt)return;
    state.openCodeProbe={checkedAt:Date.now(),succeeded:result.ready===true};
    if(result.ready){failures=0;return;}if(getActiveSessionCount()>0)return;
    const configured=Number(process.env.DEVRYAN_HEALTH_RESTART_FAILURES),limit=Number.isSafeInteger(configured)&&configured>=1&&configured<=10?configured:3;
    if(++failures>=limit){failures=0;await restartOpenCode();}
  };
  const startHealthMonitoring=interval=>{clearInterval(state.healthCheckInterval);state.healthCheckInterval=setInterval(()=>{void triggerHealthCheck().catch(error=>{state.lastOpenCodeError=error.message;});},interval);};
  const applyOpenCodeConfigChanges = async ({ scopes = [], changes = [] } = {}) => {
    const options = [...changes]
      .reverse()
      .map((entry) => entry?.metadata)
      .find((metadata) => metadata && typeof metadata === 'object') || {};
    const { agentName, expectedAgentModelRef, expectedAgentVariant } = options;
    const agentReadyTimeoutMs = Number.isFinite(options.agentReadyTimeoutMs) && options.agentReadyTimeoutMs > 0
      ? Math.trunc(options.agentReadyTimeoutMs)
      : 15000;
    const agentReadyIntervalMs = Number.isFinite(options.agentReadyIntervalMs) && options.agentReadyIntervalMs > 0
      ? Math.trunc(options.agentReadyIntervalMs)
      : 300;

    console.log(`Applying saved OpenCode configuration scopes: ${scopes.join(', ') || 'runtime'}`);
    await restartOpenCode();
    const attempt = state.openCodeStartup.attempt;

    try {
      await waitForOpenCodeReady();
      assertCurrentStartup(attempt);
      state.isOpenCodeReady = true;
      state.openCodeNotReadySince = 0;

      if (agentName) {
        await waitForAgentPresence(agentName, agentReadyTimeoutMs, agentReadyIntervalMs, {
          expectedAgentModelRef,
          ...(Object.prototype.hasOwnProperty.call(options, 'expectedAgentVariant') ? { expectedAgentVariant } : {}),
        });
      }

      assertCurrentStartup(attempt);
      state.isOpenCodeReady = true;
      state.openCodeNotReadySince = 0;
      return {
        runtimeApplied: true,
        requiresReload: false,
      };
    } catch (error) {
      assertCurrentStartup(attempt);
      state.isOpenCodeReady = false;
      state.openCodeNotReadySince = Date.now();
      console.error('Failed to apply saved OpenCode configuration:', error.message);
      throw error;
    }
  };

  return {startOpenCode,restartOpenCode,waitForPendingStartup,waitForOpenCodeReady,waitForAgentPresence,isStartupReadinessPending,applyOpenCodeConfigChanges,
    syncManagedAgentRuntimeConfig,getPackagedAgentPrompts,restorePackagedAgentPrompt,
    bootstrapOpenCodeAtStartup,startHealthMonitoring,triggerHealthCheck};
};
