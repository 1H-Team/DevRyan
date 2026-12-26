// Select composition only after the launcher has provisioned, verified and bound
// the native bundle; no composition or store owner is imported before that.
import './be-bun.js';
// Then: adopt OPENCHAMBER_* aliases before any module reads its environment.
import '@devryan/shared-runtime/node/adopt-legacy-environment.js';
import { fileURLToPath } from 'node:url';
import { receiveEdgeEnvironment } from './lib/edge/child-secrets.js';
import { hasShell, recordServer, waitForPreviousServer } from './lib/edge/previous-server.js';
import { openStartReport, reportStartPhase } from './lib/edge/start-report.js';
import { receiveLaunchSecrets } from './lib/launch-secrets.js';
import { settleLoginShellEnv } from './lib/opencode/login-shell-env.js';
import { setStartupPhaseListener, startStartupTiming } from './lib/opencode/startup-timing.js';

// An app that owns this server through its edge hears how the start goes, and why it failed.
if (openStartReport()) setStartupPhaseListener(reportStartPhase);
// Before anything reads a setting: `devryan serve` sends the secrets over IPC, an
// app through the edge on descriptor 3. Before the wait below too, which may take
// longer than the launcher and the server wait here.
await receiveLaunchSecrets();
// Started by an app from Finder: the user's own environment, which may name the
// data root. Before the app's secrets, so that the shell is not started with
// them in its environment, and what the app sent wins over what the shell says.
if (hasShell()) await settleLoginShellEnv();
receiveEdgeEnvironment();
// Started again by an app whose last server may still be closing: its owners go first.
if (hasShell()) await waitForPreviousServer({ onWait: () => reportStartPhase('previous_server') });

// Electron main runs the data-root migration itself, before its own readers.
if (!process.versions.electron) {
  const { migrateDataRootAtStartup } = await import('./lib/opencode/runtime-host/data-root-startup.js');
  await migrateDataRootAtStartup();
}
if (hasShell()) {
  // One runtime per data root. Electron main claims it for the server it hosts; here the server does, for as long as it lives.
  const { createRuntimeServiceCoordinator } = await import('./lib/edge/data-root-owner.js');
  const { resolveDevRyanDataRoot } = await import('@devryan/shared-runtime/node/data-root.js');
  const owner = await createRuntimeServiceCoordinator({
    dataDirectory: resolveDevRyanDataRoot(),
    onDiagnostic: (detail) => console.warn('[runtime-service] owner recovery', JSON.stringify(detail)),
  });
  await owner.acquire({ timeoutMs: 45_000 });
  recordServer();
}

if (process.env.DEVRYAN_RUNTIME_MODE && process.env.DEVRYAN_RUNTIME_MODE !== 'native') {
  throw Object.assign(new Error('Unsupported DevRyan runtime mode'), { code: 'runtime_mode_invalid' });
}
let application;
const finishPreparation = startStartupTiming('bundle_preparation');
let binding;
try {
  const { prepareNativeRuntimeEntry } = await import('./lib/opencode/runtime-host/runtime-entry-bootstrap.js');
  binding = await prepareNativeRuntimeEntry();
  finishPreparation();
} catch (error) { finishPreparation('failed'); throw error; }
const finishImport = startStartupTiming('application_import');
try {
  application = binding.admission === 'held' || binding.selection.reconciliationRequired
    ? await import('./lib/opencode/runtime-host/runtime-bundle-recovery.js')
    : await import('./application.js');
  finishImport();
} catch (error) { finishImport('failed'); throw error; }
export const { gracefulShutdown, setupProxy, restartOpenCode, startWebUiServer, parseArgs } = application;
application.runWebCliEntry(fileURLToPath(import.meta.url));
