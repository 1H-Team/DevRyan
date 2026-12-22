// The `global-agents-md` group's dependencies as the server composes them (BH12). The registrar
// (lib/opencode/global-agents-md-routes.js) is handed `{ runtime }` by registerOpenCodeRoutes
// (lib/opencode/routes.js, the group's third table in composition-drift.mjs), which creates the runtime
// with the server's createGlobalAgentsMdRuntime:
//
//   agentsMdPath      path.join(OPENCODE_CONFIG_DIR, 'AGENTS.md'), OPENCODE_CONFIG_DIR imported from the
//                     server's lib/opencode/shared.js: without a runtime bundle binding (the launcher's
//                     initializeRuntimeBundleBinding never runs in a harness process) it is
//                     <HOME>/.config/opencode, under the HOME the harness gives the arm (a tracked root).
//   refreshRuntime    the server's markConfigChange: createConfigChangeMarker over createConfigApplyCoordinator
//                     (@devryan/shared-runtime) with the options application.js passes, re-stated here and
//                     pinned by their printed text (agents-md-seams.mjs):
//                       getRuntimeMode          isExternalOpenCode || ENV_SKIP_OPENCODE_START ? 'external' : 'managed'
//                       getActiveSessionCount   the server's count of non-idle entries in the session runtime's
//                                               activity snapshot: 0 here, the value of a server whose session
//                                               runtime has seen no activity (no OpenCode event stream started:
//                                               the cold state, as plans' projector is null)
//                       getAuthoritativeActiveSessionCount, applyChanges
//                                               off the path: only the coordinator's apply and acknowledge run
//                                               them (the config apply routes, another group); a call throws
//                       getCanForceRestart      the server's getCurrentCanForceConfigRestart over the product's
//                                               request-context store (the principal envelope), the group host's
//                                               multi-user runtime not enabled
//   isEditable        !isExternalOpenCode(), the feature routes' `() => isExternalOpenCode || ENV_SKIP_OPENCODE_START`
//                     (application.js; `let isExternalOpenCode = false`, set true only when the server finds an
//                     external OpenCode at startup, which a harness process never starts).
//
// The coordinator keeps its revision and pending changes in memory, one per process: a restart starts it
// again, as the server's does. Nothing else of the server is replaced.
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { SERVER_ROOT, importFromServer } from './edge.mjs';

const fromServer = (relative) => import(pathToFileURL(path.join(SERVER_ROOT, relative)).href);
const [{ OPENCODE_CONFIG_DIR }, { createGlobalAgentsMdRuntime }, { getRequestPrincipal }, sharedRuntime] = await Promise.all([
  fromServer('lib/opencode/shared.js'), fromServer('lib/opencode/global-agents-md-runtime.js'), fromServer('lib/multi-user/request-context.js'), importFromServer('@devryan/shared-runtime'),
]);
const { createConfigApplyCoordinator, createConfigChangeMarker } = sharedRuntime;

/** A function the server passes that this group's path never calls: a call throws (loud in the answer). */
const offPath = (name) => () => { throw new Error(`harness: ${name} is off the global AGENTS.md path`); };

/** The registrar's dependencies (groups.mjs `global-agents-md.dependencies`). */
export function agentsMdDependencies() {
  // application.js
  const isExternalOpenCode = false;
  const ENV_SKIP_OPENCODE_START = process.env.OPENCODE_SKIP_START === 'true' || process.env.DEVRYAN_SKIP_OPENCODE_START === 'true';
  const multiUserRuntime = { enabled: false };
  const getActiveSessionCount = () => 0;
  const canForceConfigRestart = (principal) => (principal?.scope === 'local-admin' || principal?.role === 'admin');
  const getCurrentCanForceConfigRestart = () => {
    const principal = getRequestPrincipal();
    if (principal) return canForceConfigRestart(principal);
    return multiUserRuntime?.enabled !== true;
  };
  const configApplyCoordinator = createConfigApplyCoordinator({
    getRuntimeMode: () => (isExternalOpenCode || ENV_SKIP_OPENCODE_START ? 'external' : 'managed'),
    getActiveSessionCount,
    getAuthoritativeActiveSessionCount: offPath('getAuthoritativeActiveSessionCount'),
    applyChanges: offPath('applyChanges'),
  });
  const markConfigChange = createConfigChangeMarker({ coordinator: configApplyCoordinator, getCanForceRestart: getCurrentCanForceConfigRestart });
  // The feature routes' isExternalOpenCode (application.js passes it to createFeatureRoutesRuntime).
  const isExternalOpenCodeOption = () => isExternalOpenCode || ENV_SKIP_OPENCODE_START;
  // lib/opencode/routes.js registerOpenCodeRoutes
  const globalAgentsMdRuntime = createGlobalAgentsMdRuntime({
    agentsMdPath: path.join(OPENCODE_CONFIG_DIR, 'AGENTS.md'),
    refreshRuntime: ({ changed } = {}) => markConfigChange('global behavior (AGENTS.md) updated', {}, changed !== false),
    isEditable: () => !isExternalOpenCodeOption(),
  });
  return { runtime: globalAgentsMdRuntime };
}
