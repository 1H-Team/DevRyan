// The `evidence` group's dependencies as the server composes them (BH18). The registrar, registerEvidenceRoutes
// (lib/evidence/routes.js), is called by application.js itself, after the harness initialization it awaits:
//
//   registerEvidenceRoutes(app, { runtime: evidenceRuntime });      (after `await harnessInitialization;`)
//
// with the runtime application.js makes:
//
//   DEVRYAN_USER_CONFIG_ROOT     selectedRuntimeBundle?.descriptor.launch.webConfigDirectory
//                                ?? resolveDevRyanDataRoot({ env: {} }): <HOME>/.config/devryan without a runtime
//                                bundle binding (as for themes), under the arm's HOME.
//   DEVRYAN_PROJECTS_CONFIG_DIR  path.join(DEVRYAN_USER_CONFIG_ROOT, 'projects')
//   projectConfigRuntime         createProjectConfigRuntime({ fsPromises, path, projectsDirPath })
//   harnessRuntime.paths         createHarnessPaths({ rootDir: DEVRYAN_DATA_DIR }) (createWebHarnessRuntime): the
//                                evidence folder is <data root>/harness/evidence.
//   evidenceRuntime              createWebEvidenceRuntime({ evidenceDirectory, projectConfigRuntime,
//                                isManaged, getSessionActivity, journal, runtime, logger: console })
//   harnessRuntime.initialize()  among other stores, evidenceRuntime.initialize(): the ledger loads its records,
//                                reconciles those still capturing and prunes (git update-ref -d for a pruned record's
//                                refs). The registrar is called only once it has settled.
//
// Declared differences, each a state of a server that has just started:
//   getSessionActivity           sessionRuntime.getSessionActivitySnapshot()[id] ?? null on a session runtime that has
//                                seen no session yet: always null, so the reconcile keeps every capturing record
//                                active ('unknown'); the idle settlement and the gap it may mark are never reached.
//   journal                      the harness journal: enqueued only by the ledger's transitions (begin, setBefore,
//                                settle, markGap), which no route and no 'unknown' reconcile reaches: a stand-in
//                                that throws if called.
//   isManaged                    the multi-user runtime's `enabled`: false, a host without multi-user mode, so Git
//                                gets the harness process's environment.
//   runtime                      process.env.DEVRYAN_RUNTIME || 'web': written only into journal entries.
// The lifecycle events (turn_started, …) and OpenCode's session.deleted come from the server's other runtimes, not
// from a request: they are not part of the group's contract here.
//
// Each re-stated server statement is pinned by its printed text (evidence-seams.mjs).
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { SERVER_ROOT, importFromServer } from './edge.mjs';

const fromServer = (relative) => import(pathToFileURL(path.join(SERVER_ROOT, relative)).href);
const [{ createWebEvidenceRuntime }, { createProjectConfigRuntime }, { selectedRuntimeBundle }, { resolveDevRyanDataRoot }, { createHarnessPaths }] = await Promise.all([
  fromServer('lib/evidence/runtime.js'),
  fromServer('lib/projects/project-config.js'),
  fromServer('lib/opencode/runtime-host/runtime-bundle-binding.js'),
  importFromServer('@devryan/shared-runtime/node/data-root.js'),
  importFromServer('@devryan/harness-runtime'),
]);

/** Functions the server passes that this composition never calls: a call throws (an answer that differs, never silence). */
const offPath = (name) => () => { throw new Error(`harness: ${name} is off the evidence routes' path`); };

/**
 * The registrar's dependencies (groups.mjs `evidence.dependencies`): `{ runtime }` as application.js passes it. The
 * runtime's share of harnessRuntime.initialize() is started by `initializeEvidence(dependencies)`, which groups.mjs
 * `evidence.register` awaits before it calls the registrar (making the dependencies starts nothing).
 */
export function evidenceDependencies({ dataRoot }) {
  const fsPromises = fs.promises;
  const DEVRYAN_DATA_DIR = dataRoot;
  const DEVRYAN_USER_CONFIG_ROOT = selectedRuntimeBundle?.descriptor.launch.webConfigDirectory ?? resolveDevRyanDataRoot({ env: {} });
  const DEVRYAN_PROJECTS_CONFIG_DIR = path.join(DEVRYAN_USER_CONFIG_ROOT, 'projects');
  const paths = createHarnessPaths({ rootDir: DEVRYAN_DATA_DIR });
  const projectConfigRuntime = createProjectConfigRuntime({
    fsPromises,
    path,
    projectsDirPath: DEVRYAN_PROJECTS_CONFIG_DIR,
  });
  const sessionActivitySnapshot = {};
  const evidenceRuntime = createWebEvidenceRuntime({
    evidenceDirectory: paths.evidenceDir,
    projectConfigRuntime,
    isManaged: () => false,
    getSessionActivity: (sessionID) => sessionActivitySnapshot[sessionID] ?? null,
    journal: { enqueue: offPath('journal.enqueue') },
    runtime: process.env.DEVRYAN_RUNTIME || 'web',
    logger: console,
  });
  return { runtime: evidenceRuntime };
}

/** harnessRuntime.initialize()'s evidence part: the ledger's load, reconcile and prune. */
export const initializeEvidence = (dependencies) => dependencies.runtime.initialize();
