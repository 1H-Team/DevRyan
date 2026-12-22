// Select composition only after the launcher has provisioned, verified and bound
// the native bundle; no composition or store owner is imported before that.
import './be-bun.js';
// Then: adopt OPENCHAMBER_* aliases before any module reads its environment.
import '@devryan/shared-runtime/node/adopt-legacy-environment.js';
import { fileURLToPath } from 'node:url';
import { hasShell, recordServer, waitForPreviousServer } from './lib/edge/previous-server.js';
import { startStartupTiming } from './lib/opencode/startup-timing.js';

// Started again by an app whose last server may still be closing: its owners go first.
if (hasShell()) await waitForPreviousServer();

// Electron main runs the data-root migration itself, before its own readers.
if (!process.versions.electron) {
  const { migrateDataRootAtStartup } = await import('./lib/opencode/runtime-host/data-root-startup.js');
  await migrateDataRootAtStartup();
}
if (hasShell()) recordServer();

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
