// The route groups the backend conformance harness can host (BH1; design
// file 31 §2.1, §9 "Next groups"). Each entry names the group's real
// registrar, the edge profile in front of it (edge.mjs), the source files
// that count as the group's, the dependencies the real server hands the
// registrar (the composition table pins where the server makes that call),
// handler factories whose functions count as the group's wherever they are
// registered, and declared background work. A new group is a new entry here
// and a span table in the composition drift module; the host and the tap do
// not change.
import fs from 'node:fs';
import path from 'node:path';

let plansComposition = null;
let agentsMdComposition = null;
let themesComposition = null;
let imageAssetsComposition = null;

export const GROUPS = Object.freeze({
  'magic-prompts': Object.freeze({
    edge: 'web-api',
    registrar: Object.freeze({ module: 'packages/web/server/lib/magic-prompts/routes.js', export: 'registerMagicPromptRoutes' }),
    // Handlers live in the registrar file; the runtime they call is the group's too.
    files: Object.freeze(['packages/web/server/lib/magic-prompts/routes.js', 'packages/web/server/lib/magic-prompts/runtime.js']),
    // The server's feature-routes call passes these; the data root is the harness's.
    dependencies: ({ dataRoot }) => ({ fsPromises: fs.promises, path, devryanDataDir: dataRoot }),
    // Values for route parameters in the reach check's probe requests.
    parameterValues: Object.freeze({ id: 'git.pr.generate.visible' }),
    handlerFactories: Object.freeze([]),
    // Work the group starts on purpose and does not wait for, each with why (none for this group).
    declaredBackground: Object.freeze([]),
    // Its Rust candidate (rust-candidate.mjs): the crate under packages/native/crates/ and its binary.
    rust: Object.freeze({ crate: 'devryan-route-magic-prompts', dir: 'route-magic-prompts' }),
  }),
  'session-folders': Object.freeze({
    edge: 'web-api',
    registrar: Object.freeze({ module: 'packages/web/server/lib/session-folders/routes.js', export: 'registerSessionFoldersRoutes' }),
    // The handlers and their save queue live in the registrar file. The stale temporary-file cleanup it calls is
    // harness-runtime's (an import by package name, outside the group's files): its rule is judged by the rows of
    // the temporary-files scenario, not by census code items.
    files: Object.freeze(['packages/web/server/lib/session-folders/routes.js']),
    dependencies: ({ dataRoot }) => ({ fsPromises: fs.promises, path, devryanDataDir: dataRoot }),
    parameterValues: Object.freeze({}),
    handlerFactories: Object.freeze([]),
    declaredBackground: Object.freeze([]),
    rust: Object.freeze({ crate: 'devryan-route-session-folders', dir: 'route-session-folders' }),
  }),
  // BH10: the first group that reaches the OpenCode host and the native runtime. Its identity reader is the
  // server's task-context host with the OpenCode host and the native functions scripted (plans-composition.mjs);
  // its scenarios carry scripts for the stubs `opencode` and `native` (scripted-stub.mjs).
  plans: Object.freeze({
    edge: 'web-api',
    registrar: Object.freeze({ module: 'packages/web/server/lib/plans/routes.js', export: 'registerSessionPlanRoutes' }),
    // The handlers in routes.js; the storage (path, read, write, the lock and the version check) in revisions.js.
    files: Object.freeze(['packages/web/server/lib/plans/routes.js', 'packages/web/server/lib/plans/revisions.js']),
    // Two pure helpers revisions.js imports: the project id (a shared product helper); the storage id comes by package name.
    outsideModules: Object.freeze(['packages/web/server/lib/projects/project-id.js']),
    // The composition imports the server's modules; `prepare` loads it once a host has started its block coverage
    // (a function compiled before has no block counters), and `dependencies` needs it loaded.
    prepare: async () => { plansComposition ??= await import('./plans-composition.mjs'); },
    dependencies: ({ dataRoot, hub = () => () => {}, stubs = {} }) => {
      if (!plansComposition) throw new Error('groups: the plans group\'s dependencies need its prepare() first');
      return plansComposition.plansDependencies({ dataRoot, hub, stubs });
    },
    parameterValues: Object.freeze({ sessionID: 'ses_plan1', sourceMessageID: 'msg_a1' }),
    handlerFactories: Object.freeze([]),
    declaredBackground: Object.freeze([]),
    // The scripted stubs its scenarios name (each scenario's script says what they answer).
    scriptedStubs: Object.freeze(['opencode', 'native']),
    // The two layers application.js mounts inline on /api/session paths before the group (edge.mjs, opt-in steps).
    edgeSteps: Object.freeze(['session-create-trace', 'session-routes']),
    // What those layers write in the data root at every start: the primary recovery runtime's owner lock (a pid and a
    // time inside) and its folders. The edge's, never the group's (rule edge-files).
    // A path ending in / stands for everything under it (the lock is written through a temporary file).
    edgeFiles: Object.freeze(['harness', 'harness/provider-recovery', 'harness/provider-recovery/']),
    // Its Rust candidate (BH11): the route, the identity reader and the client path, on BH9's storage core. `inputs`:
    // the crates and the ledger files it compiles in besides the shared ones (rust-candidate.mjs).
    rust: Object.freeze({
      crate: 'devryan-route-plans',
      dir: 'route-plans',
      inputs: Object.freeze([
        'packages/native/crates/plans-store',
        'packages/native/crates/js-layer',
        'packages/harness-runtime/native/ledger-core/src/js',
        'packages/harness-runtime/native/ledger/ledger-native/src/js.rs',
        'packages/harness-runtime/native/ledger/ledger-io/src/fs.rs',
        'packages/harness-runtime/native/ledger/ledger-io/src/path.rs',
        'packages/harness-runtime/native/ledger/ledger-io/src/atomic.rs',
      ]),
    }),
  }),
  // BH12: the global AGENTS.md editor (GET and PUT /api/behavior/agents-md), registered inside registerOpenCodeRoutes.
  // Its file is <HOME>/.config/opencode/AGENTS.md (the arm's HOME); a save marks a configuration change on the
  // server's apply coordinator (agents-md-composition.mjs), whose status the answer carries.
  'global-agents-md': Object.freeze({
    edge: 'web-api',
    registrar: Object.freeze({ module: 'packages/web/server/lib/opencode/global-agents-md-routes.js', export: 'registerGlobalAgentsMdRoutes' }),
    // The handlers and the runtime they call. The apply coordinator (@devryan/shared-runtime) is outside the group's
    // files: its marking and status are judged by the rows (revision, state, scopes, changedAt), not by census items.
    files: Object.freeze(['packages/web/server/lib/opencode/global-agents-md-routes.js', 'packages/web/server/lib/opencode/global-agents-md-runtime.js']),
    prepare: async () => { agentsMdComposition ??= await import('./agents-md-composition.mjs'); },
    dependencies: () => {
      if (!agentsMdComposition) throw new Error('groups: the global-agents-md group\'s dependencies need its prepare() first');
      return agentsMdComposition.agentsMdDependencies();
    },
    parameterValues: Object.freeze({}),
    handlerFactories: Object.freeze([]),
    declaredBackground: Object.freeze([]),
    rust: Object.freeze({ crate: 'devryan-route-global-agents-md', dir: 'route-global-agents-md' }),
  }),
  // BH14: the custom themes list (GET /api/config/themes): the theme files of <config root>/themes read, parsed,
  // checked and answered (themes-composition.mjs; the config root is under the arm's HOME). Its registrar,
  // registerSettingsUtilityRoutes, lives in lib/opencode/core-routes.js beside the edge's own registrars, so that
  // file is the group's only inside that function (`spans`, group-spans.mjs).
  themes: Object.freeze({
    edge: 'web-api',
    registrar: Object.freeze({ module: 'packages/web/server/lib/opencode/core-routes.js', export: 'registerSettingsUtilityRoutes' }),
    files: Object.freeze(['packages/web/server/lib/opencode/core-routes.js', 'packages/web/server/lib/opencode/theme-runtime.js']),
    spans: Object.freeze({ 'packages/web/server/lib/opencode/core-routes.js': Object.freeze(['registerSettingsUtilityRoutes']) }),
    prepare: async () => { themesComposition ??= await import('./themes-composition.mjs'); },
    dependencies: () => {
      if (!themesComposition) throw new Error('groups: the themes group\'s dependencies need its prepare() first');
      return themesComposition.themesDependencies();
    },
    parameterValues: Object.freeze({}),
    handlerFactories: Object.freeze([]),
    declaredBackground: Object.freeze([]),
    rust: Object.freeze({ crate: 'devryan-route-themes', dir: 'route-themes' }),
  }),
  // BH15: the assistant image preparation (POST /api/devryan/sessions/:sessionId/image-assets/prepare): the message
  // read from OpenCode (scripted, as for plans), its image references parsed (@devryan/shared-runtime, outside the
  // group's files: judged by the rows), each requested local file checked on the arm's file system (the workspace
  // the scripted message names and the arm's TMPDIR, both under the arm's HOME) and answered as a raw-file URL, a
  // file outside the workspace with a grant token (the scenario's supplied UUIDs, image-assets-composition.mjs).
  // The group is a runtime the feature routes make and then register (`register`).
  'image-assets': Object.freeze({
    edge: 'web-api',
    registrar: Object.freeze({ module: 'packages/web/server/lib/image-assets/runtime.js', export: 'createImageAssetsRuntime' }),
    // feature-routes-runtime.js: `const imageAssetsRuntime = createImageAssetsRuntime({...}); imageAssetsRuntime.registerRoutes(app);`
    register: (createImageAssetsRuntime, app, dependencies) => createImageAssetsRuntime(dependencies).registerRoutes(app),
    files: Object.freeze(['packages/web/server/lib/image-assets/runtime.js']),
    // The client seam's two helpers (the generation check and an error's status); the client itself is the server's.
    outsideModules: Object.freeze(['packages/web/server/lib/opencode/opencode-client-seam.js']),
    prepare: async () => { imageAssetsComposition ??= await import('./image-assets-composition.mjs'); },
    dependencies: ({ hub = () => () => {}, stubs = {} }) => {
      if (!imageAssetsComposition) throw new Error('groups: the image-assets group\'s dependencies need its prepare() first');
      return imageAssetsComposition.imageAssetsDependencies({ hub, stubs });
    },
    parameterValues: Object.freeze({ sessionId: 'ses_image1' }),
    handlerFactories: Object.freeze([]),
    declaredBackground: Object.freeze([]),
    scriptedStubs: Object.freeze(['opencode', 'native']),
    rust: Object.freeze({
      crate: 'devryan-route-image-assets',
      dir: 'route-image-assets',
      // devryan-route-plans (the client's requester pieces and the v1 projection) and everything it compiles in.
      inputs: Object.freeze([
        'packages/native/crates/route-plans',
        'packages/native/crates/plans-store',
        'packages/native/crates/js-layer',
        'packages/harness-runtime/native/ledger-core/src/js',
        'packages/harness-runtime/native/ledger/ledger-native/src/js.rs',
        'packages/harness-runtime/native/ledger/ledger-io/src/fs.rs',
        'packages/harness-runtime/native/ledger/ledger-io/src/path.rs',
        'packages/harness-runtime/native/ledger/ledger-io/src/atomic.rs',
      ]),
    }),
  }),
});

/** How a group's registrar export is called: `registrar(app, dependencies)`, or the group's own `register`. */
export const registerGroup = (group, registrar, app, dependencies) => (typeof group.register === 'function' ? group.register(registrar, app, dependencies) : registrar(app, dependencies));

/** A group entry, or null. */
export const groupNamed = (name, table = GROUPS) => (Object.hasOwn(table, name) ? table[name] : null);
