// The composition table of the real server and its drift check (BH1; the
// fix round's decisions 1 and 2). The group host re-states the server's
// composition (edge.mjs); this file says, statement by statement, what the
// re-statement covers, and checks the server's files against it.
//
// The span of application.js runs from `const app = express();` to the end of
// the feature-routes call; the span of feature-routes-runtime.js runs through
// its registerRoutes body up to the group's own call. Every statement there
// that mentions the app, the HTTP server or the edge's state (or any alias
// assigned from them), and every binding a classified statement reads, is an
// entry below, pinned by its text as printed without comments:
//   composed        the group host composes it (its `step` is an EDGE_STEPS id)
//   not-applicable  it installs layers that do not apply to the group's paths,
//                   proven by the reach check (reach.mjs, by the router's own matching)
//   no-request      it touches no request
// Names a classified statement reads from outside the span are pinned in
// `definitions`. Any unclassified statement, changed text or changed order
// is drift (composition.mjs). A run on a drifted composition judges nothing:
// it is inconclusive (exit 2) and names each statement.
//
// The self-test never loads this file: it proves the detector on synthetic
// compositions, so an edit to the server's composition neither selects nor
// fails it. The real files are checked by every harness run and by
//   node scripts/test-isolation-guard.mjs node scripts/backend-conformance/composition-drift.mjs --group=<name> [--text-only] [--server-root=<dir>]
// which exits 0 when the composition matches, 2 on drift, 64 when refused.
// When the table must change: read the new statement, decide its class (and,
// for a composed one, change edge.mjs to match), then replace its digest; the
// draft printed with --draft lists every statement and digest as they are now.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { checkSpan, draftTable } from './composition.mjs';
import { SERVER_ROOT, stepsFor } from './edge.mjs';
import { GROUPS } from './groups.mjs';
import { slottedEntries } from './group-window.mjs';

const entry = (cls, step, digest, text, reads, reason) => Object.freeze({ class: cls, ...(step ? { step } : {}), digest, text, reads: Object.freeze(reads), reason });
/** A statement not applicable to most groups that a group opting in to edge step `step` composes (BH10; applicationTableFor). */
const optIn = (base, composed) => Object.freeze({ ...base, composedFor: Object.freeze(composed) });
const def = (digests, reads, reason, text) => Object.freeze({ digests: Object.freeze(digests), reads: Object.freeze(reads), reason, text });

/** application.js: the edge in front of every group, from the app to the feature-routes call. */
export const APPLICATION_TABLE = Object.freeze({
  file: 'application.js',
  spec: Object.freeze({ start: 'const app = express();', endCall: 'featureRoutesRuntime.registerRoutes' }),
  roots: Object.freeze(['app', 'server', 'expressApp', 'multiUserRuntime', 'tunnelAuthController', 'bootstrapRuntime', 'uiAuthController']),
  entries: Object.freeze([
    entry("composed", "express-app", "0ba021d569ddf3ab", "const app = express();", ["express"], "the host creates its app with the product's express"),
    entry("composed", "legacy-path", "cecc4cfbe7ec768d", "app.use(legacyApiPathRewrite);", ["legacyApiPathRewrite"], "composed as is"),
    entry("composed", "bundle-admission", "1d6f08e0e59eadb6", "app.use(bundleAdmission.middleware);", ["bundleAdmission"], "composed: a fresh admission gate, as the server creates it"),
    entry("composed", "runtime-instance", "214e06add2f269aa", "const runtimeInstanceId = crypto.randomUUID();", [], "the host draws its own instance id the same way"),
    entry("composed", "trust-proxy", "c117ba93e7ea3ac6", "app.set('trust proxy', true);", [], "composed as is"),
    entry("composed", "indexing-policy", "7599b5c28164a7cf", "registerIndexingPolicy(app);", ["registerIndexingPolicy"], "composed as is"),
    entry("composed", "no-store", "3ad0615577db6d89", "app.use(dynamicNoStoreMiddleware);", ["dynamicNoStoreMiddleware"], "composed as is"),
    entry("composed", "compression", "9b3ce0445e42a0ab", "app.use(compression({ filter: (req, res) => { if (shouldSkipCompression(req, res)) return …", ["compression","shouldSkipCompression"], "composed with the same filter and threshold"),
    entry("no-request", null, "a8bb70d344141f61", "expressApp = app;", [], "keeps the app for later use; every later use of the alias in the span is a relevant statement"),
    entry("composed", "http-server", "db3311a9095a6eb6", "server = edgeOptions ? createEdgeServer(app, { key: edgeOptions.key, onRefused: reason => console.warn(`[edge] request refused: ${reason}`) }) : http.createServer(app);", ["edgeOptions","createEdgeServer","http"], "composed as the server starts without the edge option: http.createServer(app). Behind the edge (X4b) the server is createEdgeServer(app), which only gates every request on the edge's signed facts before the same app runs; the group host has no edge in front, so it composes the plain server"),
    entry("composed", "multi-user-runtime", "17d93a27629b2a65", "const multiUserRuntimePromise = createMultiUserRuntime({ dataDirectory: DEVRYAN_DATA_DIR, …", ["createMultiUserRuntime","DEVRYAN_DATA_DIR"], "composed on the harness data root; its fetch, tunnel config and broadcast callbacks are absent dependencies (they serve managed principals and Supabase only)"),
    entry("composed", "multi-user-runtime", "95df7fd4e444f26c", "const [nextMultiUserRuntime, sayTTSCapability] = await Promise.all([ multiUserRuntimePromi…", ["multiUserRuntimePromise"], "the runtime the edge uses (sayTTSCapability serves the TTS routes only)"),
    entry("composed", "multi-user-runtime", "cb0bddcab1c37aad", "multiUserRuntime = nextMultiUserRuntime;", ["nextMultiUserRuntime"], "the runtime the edge uses"),
    entry("composed", "tunnel-auth-initialize", "46511a8cfdff7e28", "await tunnelAuthController.initialize({ connection: multiUserRuntime.connection, passwordP…", ["tunnelAuthController","multiUserRuntime","configuredUiPassword"], "composed with passwordProtected false: the web composition without a UI password"),
    entry("no-request", null, "0dc13b945b07761c", "if (!startupTunnelRequest) { const resumeProfile = tunnelAuthController.getResumeProfile()…", [], "chooses a tunnel to resume at startup; touches no request"),
    entry("composed", "local-owner-bootstrap", "12244ede7c08a929", "registerLocalOwnerBootstrap(app, { dataDirectory: DEVRYAN_DATA_DIR, connection: multiUserR…", ["registerLocalOwnerBootstrap","DEVRYAN_DATA_DIR","multiUserRuntime"], "composed on the harness data root"),
    entry("composed", "tunnel-boundary", "4ed9071e605bbe29", "registerTunnelAccessBoundary(app, server, { controller: tunnelAuthController, connection: …", ["registerTunnelAccessBoundary","server","tunnelAuthController","multiUserRuntime","runtimeInstanceId"], "composed; declared difference: getRuntimeReady answers true (the host has no OpenCode)"),
    entry("composed", "supabase-boundary", "31714d3cc7909cb6", "const getConnectionActiveRequests = attachSupabaseConnectionBoundary(app, server, multiUse…", ["attachSupabaseConnectionBoundary","server","multiUserRuntime","hasTunnelBoundaryAuthorization"], "composed as is"),
    entry("no-request", null, "2c30357a2d3ac014", "if (multiUserRuntime.enabled) { console.log('Supabase multi-user identity and policy enfor…", [], "a startup log line"),
    entry("no-request", null, "caa76373eab7085f", "pushRuntime.setSessionVisibilityFilter((tokenHash, sessionId) => (multiUserRuntime.canSess…", [], "filters push notifications; touches no request"),
    entry("no-request", null, "1f2d37c9d3bb8483", "browserLeaseRuntime = createBrowserLeaseRuntime({ openCodeClient, getDiscoveryToken: typeo…", [], "creates the browser lease runtime; its routes are attached by the private capability steps, which install no layer on the group's paths (reach check)"),
    entry("no-request", null, "1507807398c94f83", "browserObservationRuntime = createBrowserObservationRuntime({ getLeaseRecords: () => brows…", [], "creates the browser observation runtime; its routes are registered by a not-applicable statement below"),
    entry("composed", "base-routes", "a52f805be8da6a95", "const uiPassword = typeof options.uiPassword === 'string' ? options.uiPassword : null;", [], "composed as null: the web composition without a UI password"),
    entry("composed", "base-routes", "1c377b07a914f643", "const bootstrapResult = bootstrapRuntime.setupBaseRoutes(app, { process, openchamberVersio…", ["bootstrapRuntime","DEVRYAN_VERBOSE_REQUEST_LOGS","uiPassword","tunnelAuthController","multiUserRuntime","server","fs","path","DEVRYAN_DATA_DIR","runtimeInstanceId"], "composed with these dependencies real and the rest absent (they serve other paths); registerPrivateCapabilityRoutes is not passed: its registrars install no layer on the group's paths (reach check)"),
    entry("not-applicable", null, "2c484ad57c866ad6", "registerRuntimeBundleLifecycleRoutes(app, { lifecycle: runtimeBundleLifecycle, isAdministr…", ["registerRuntimeBundleLifecycleRoutes"], "registers the runtime bundle routes only; the reach check proves none of its layers applies to the group's paths"),
    entry("composed", "base-routes", "e1fbc103ca1dbea7", "uiAuthController = bootstrapResult.uiAuthController;", ["bootstrapResult"], "the host keeps the UI auth controller the same way"),
    entry("not-applicable", null, "8d318a3f0a64be6b", "app.get('/api/diagnostics/execution-runtime', (_req, res) => res.json({ state: executionRe…", [], "registers one diagnostics route only; the reach check proves none of its layers applies to the group's paths"),
    entry("composed", "execution-readiness", "f239fcb91c046233", "app.use(executionReadinessMiddleware(executionReadiness));", ["executionReadinessMiddleware","executionReadiness"], "composed with the state of a verified bundle (active, no diagnostic)"),
    entry("not-applicable", null, "cb342e40ebea129a", "app.use('/api/devryan/interviews', async (req, res, next) => { if (!nativeRuntime) return …", [], "registers a mount on /api/devryan/interviews only; the reach check proves none of its layers applies to the group's paths"),
    optIn(entry("not-applicable", null, "8dcecdf37eca6af6", "app.use('/api/session', (req, res, next) => { if (isSessionCreateRequest(req)) { const tra…", [], "registers a mount on /api/session only; the reach check proves none of its layers applies to the group's paths"),
      { step: 'session-create-trace', reads: ['isSessionCreateRequest', 'beginSessionCreationTrace', 'harnessRuntime'], reason: 'composed for a group on /api/session paths (edge.mjs, opt-in): the creation trace, with the server\'s harness runtime on the harness data root' }),
    entry("composed", "multi-user-routes", "0b4fd808abeec2ad", "multiUserRuntime.registerRoutes(app, { openCodeClient, isSessionCreationRestarting: () => …", ["multiUserRuntime"], "composed; its dependencies are absent (they serve managed sessions only)"),
    entry("not-applicable", null, "0ec9f32185b70d93", "browserObservationRuntime.registerRoutes(app);", [], "registers the browser observation routes only; the reach check proves none of its layers applies to the group's paths"),
    entry("not-applicable", null, "ce7814c9ebd5e54f", "app.use('/api/devryan/session/:sessionID/changes', express.json({ limit: '16kb' }), async …", [], "registers a mount on /api/devryan/session/:sessionID/changes only; the reach check proves none of its layers applies to the group's paths"),
    optIn(entry("not-applicable", null, "964a11e95c35eb9d", "app.use('/api/session/:sessionID', express.json({ limit: '50mb', verify: (req, _res, buf) …", [], "registers a mount on /api/session/:sessionID only; the reach check proves none of its layers applies to the group's paths"),
      { step: 'session-routes', reads: ['express', 'harnessRuntime', 'primaryRecoveryRuntime'], reason: 'composed for a group on /api/session/:sessionID paths (edge.mjs, opt-in): the session JSON parser, the control journal and the primary recovery middleware (its dependencies beyond the request absent)' }),
    entry("not-applicable", null, "ca1b50ad34f02c5f", "app.use('/api/session/:sessionID/prompt_async', express.json({ limit: '50mb', verify: (req…", [], "registers a mount on /api/session/:sessionID/prompt_async only; the reach check proves none of its layers applies to the group's paths"),
    entry("not-applicable", null, "6ce80a02bb10db30", "registerDiagnosticsRoutes(app, { runtime: harnessRuntime, getEvidenceRecords: (scope) => e…", ["registerDiagnosticsRoutes"], "registers the diagnostics routes only; the reach check proves none of its layers applies to the group's paths"),
    entry("not-applicable", null, "a3d17a26a167447f", "registerMemoryDebugRoutes(app, { getAppMetrics: typeof options.getAppMetrics === 'function…", ["registerMemoryDebugRoutes"], "registers the memory debug routes only; the reach check proves none of its layers applies to the group's paths"),
    entry("not-applicable", null, "e2fe57d4aa85f581", "registerEvidenceRoutes(app, { runtime: evidenceRuntime });", ["registerEvidenceRoutes"], "registers the evidence routes only; the reach check proves none of its layers applies to the group's paths"),
    entry("no-request", null, "f2ec6d5346ca0b33", "const resolveManagedAgentExecutionForOwner = (params) => { if (typeof multiUserRuntime.res…", [], "a resolver for managed agent execution; touches no request"),
    entry("no-request", null, "a2f9d45badbae4af", "managedOrchestrationRuntime = createWebManagedOrchestrationRuntime({ openCodeClient, onReq…", [], "creates the orchestration runtime; its routes are registered by a not-applicable statement below"),
    entry("no-request", null, "12b1d3098e857c8e", "setAgentPromptPolicySource(() => managedOrchestrationRuntime?.getHarnessPolicies?.() ?? nu…", [], "agent prompt policy; touches no request"),
    entry("no-request", null, "33c9bde33eed8a2c", "const retention = createSessionRetention({ openCodeClient, getNativeRuntime: () => nativeR…", [], "creates session retention; its routes are registered by a not-applicable statement below"),
    entry("not-applicable", null, "0ac26b825a3bf854", "registerSessionRetentionRoutes(app, { retention, gate: sessionActivityGate });", ["registerSessionRetentionRoutes"], "registers the session retention routes only; the reach check proves none of its layers applies to the group's paths"),
    entry("not-applicable", null, "bce172ee20c9660b", "registerManagedOrchestrationRoutes(app, { runtime: managedOrchestrationRuntime, express, a…", ["registerManagedOrchestrationRoutes"], "registers the managed orchestration routes only; the reach check proves none of its layers applies to the group's paths"),
    entry("not-applicable", null, "56de23bd66cbf077", "const tunnelRuntimeContext = tunnelWiringRuntime.initialize(app, port, { runtimeInstanceId…", ["tunnelWiringRuntime"], "registers the tunnel wiring routes only; the reach check proves none of its layers applies to the group's paths"),
    entry("no-request", null, "cf22572d231e101f", "const { tunnelService, startTunnelWithNormalizedRequest } = tunnelRuntimeContext;", [], "keeps the tunnel service for startup"),
    entry("not-applicable", null, "658000631e4a59c1", "registerTurnTimingRoutes(app, turnTimingRuntime, { authorize: async (req, sessionId) => { …", ["registerTurnTimingRoutes"], "registers the turn timing routes only; the reach check proves none of its layers applies to the group's paths"),
    entry("not-applicable", null, "e5d1d70e7e8762a3", "registerAgentRuntimeWarmupRoute(app, agentRuntimeWarmup);", ["registerAgentRuntimeWarmupRoute"], "registers one warmup route only; the reach check proves none of its layers applies to the group's paths"),
    entry("not-applicable", null, "e1028b7c8661dfa2", "registerHarnessPreflightRoute(app, createHarnessPreflight({ openCodeClient, getAgents: ({ …", ["registerHarnessPreflightRoute"], "registers one preflight route only; the reach check proves none of its layers applies to the group's paths"),
    entry("composed", "group", "302a28441dfea0bc", "await featureRoutesRuntime.registerRoutes(app, { openCodeClient, recordDiagnostic: (entry)…", ["featureRoutesRuntime","fsPromises","path","DEVRYAN_DATA_DIR"], "the group slot: the feature routes registrar, whose span up to the group's own call is the second table"),
    entry("no-request", null, "95521a7ecd8f7ec2", "const localInstanceStatusRuntime = createLocalInstanceStatusRuntime({ net, URL });", ["createLocalInstanceStatusRuntime"], "creates the local instance status runtime; its routes are attached after the group by a not-applicable statement below"),
    entry("no-request", null, "b6985f00acabdff8", "const projectPreviewInstancesRuntime = createProjectPreviewInstancesRuntime({ crypto, fs, …", ["createProjectPreviewInstancesRuntime"], "creates the project preview instances runtime; its routes are attached after the group by a not-applicable statement below"),
    entry("no-request", null, "79bf3709aa29aab4", "const previewProxyRuntime = createPreviewProxyRuntime({ crypto, URL, createProxyMiddleware…", ["createPreviewProxyRuntime"], "creates the preview proxy runtime; its routes are attached after the group by a not-applicable statement below"),
    entry("no-request", null, "817f6d66d473a088", "projectPreviewInstancesRuntime.setGrantRemovalHandler(({ id }) => { previewProxyRuntime.re…", [], "connects two preview runtimes; touches no request"),
    entry("not-applicable", null, "df44c25329089e4a", "projectPreviewInstancesRuntime.attach(app, { express, uiAuthController, isRequestOriginAll…", ["projectPreviewInstancesRuntime"], "registered after the group's call: Express runs it for the group's paths only when the group passes a request on, which the group host answers with its tail stand-in (599, kind tail)"),
    entry("not-applicable", null, "ccf1e7239fadc307", "previewProxyRuntime.attach(app, { server, express, uiAuthController, isRequestOriginAllowe…", ["previewProxyRuntime"], "registered after the group's call: Express runs it for the group's paths only when the group passes a request on, which the group host answers with its tail stand-in (599, kind tail)"),
    entry("not-applicable", null, "7aba0ec2cca7853b", "localInstanceStatusRuntime.attach(app, { express, uiAuthController, isRequestOriginAllowed…", ["localInstanceStatusRuntime"], "registered after the group's call: Express runs it for the group's paths only when the group passes a request on, which the group host answers with its tail stand-in (599, kind tail)"),
    entry("no-request", null, "d219705ab2361a05", "server.once('close', () => { void openAiOAuthBridge.close().catch(() => undefined); void P…", [], "cleanup when the server closes; touches no request"),
    entry("not-applicable", null, "4b9b7f8dfac1c141", "const startupPipelineResult = await startupPipelineRuntime.run({ openCodeClient, app, serv…", ["startupPipelineRuntime"], "the startup pipeline: static, proxy and websocket layers after the group, then listening. " + "registered after the group's call: Express runs it for the group's paths only when the group passes a request on, which the group host answers with its tail stand-in (599, kind tail)"),
    entry("no-request", null, "05ad4dec5a754714", "terminalRuntime = startupPipelineResult.terminalRuntime;", [], "keeps the terminal runtime the startup pipeline made"),
    entry("no-request", null, "3d226da357084ed1", "messageStreamRuntime = startupPipelineResult.messageStreamRuntime;", [], "keeps the message stream runtime the startup pipeline made"),
    entry("no-request", null, "2e4d4c152e6b7066", "multiUserRuntime.connection?.configureDriver({ pauseAdmissions: () => scheduledTasksRuntim…", [], "configures the Supabase connection driver; touches no request"),
    entry("no-request", null, "c6aad90f18f45cd7", "return { runtimeBundle: runtimeBundleLifecycle, issueLocalOwnerSession: async () => { if (…", [], "the host handle returned to the caller; what the caller does with the app is outside this file (docs/TESTING.md, the drift check's limits)"),
  ]),
  definitions: Object.freeze({
    DEVRYAN_DATA_DIR: def(["2f8c4879d489ca2a"], ["resolveDevRyanDataRoot"], "the data root; the host substitutes the harness data root", "const DEVRYAN_DATA_DIR = resolveDevRyanDataRoot();"),
    DEVRYAN_VERBOSE_REQUEST_LOGS: def(["229766b54099f254"], ["isEnvFlagEnabled"], "re-stated in the host", "const DEVRYAN_VERBOSE_REQUEST_LOGS = isEnvFlagEnabled(process.env.DEVR"),
    attachSupabaseConnectionBoundary: def(["c3fff60f6532c076"], [], "imported from the module the host imports", "import { attachSupabaseConnectionBoundary, registerSupabaseConnectionR"),
    bootstrapRuntime: def(["11e0f8b93267c9dd"], ["createBootstrapRuntime","createUiAuth","registerServerStatusRoutes","registerCommonRequestMiddleware","registerAuthAndAccessRoutes","registerTtsRoutes","registerNotificationRoutes","registerDevRyanRoutes","express"], "re-stated in the host with the same registrars", "const bootstrapRuntime = createBootstrapRuntime({ createUiAuth, regist"),
    bundleAdmission: def(["a61f7dc972a6048b"], ["createRuntimeBundleAdmissionGate"], "a gate created without options, as the host creates it", "const bundleAdmission = createRuntimeBundleAdmissionGate();"),
    compression: def(["c9ad00f000b7701a"], [], "the product's compression", "import compression from 'compression';"),
    configuredUiPassword: def(["0464f2a920585216"], [], "the UI password option; the host composes without one", "const configuredUiPassword = typeof options.uiPassword === 'string' ? "),
    createMultiUserRuntime: def(["22ab8b89366d0e6c"], [], "imported from the module the host imports", "import { createMultiUserRuntime, getRequestPrincipal } from './lib/mul"),
    dynamicNoStoreMiddleware: def(["c253b5010c91d5a0"], [], "imported from the module the host imports", "import { dynamicNoStoreMiddleware } from './lib/http-cache-policy.js';"),
    executionReadiness: def(["dc0bb352a70bff00"], [], "the readiness of a verified bundle; the host composes its state (active, no diagnostic)", "const executionReadiness = { state: 'active', diagnostic: null, compan"),
    executionReadinessMiddleware: def(["c8da95ef25a2b488"], [], "imported from the module the host imports", "import { executionArtifacts, executionReadinessMiddleware } from './li"),
    express: def(["c25cf86a5391bc26"], [], "the product's express", "import express from 'express';"),
    featureRoutesRuntime: def(["b75e75eefd95969a"], ["createFeatureRoutesRuntime"], "the feature routes runtime", "const featureRoutesRuntime = createFeatureRoutesRuntime({ clientReload"),
    fs: def(["efe173bd171f6a00"], [], "node:fs", "import fs from 'fs';"),
    fsPromises: def(["64dccf27632b2046"], ["fs"], "the host passes fs.promises", "const fsPromises = fs.promises;"),
    hasTunnelBoundaryAuthorization: def(["7f12dafa506a9f5e"], [], "imported from the module the host imports", "import { createTunnelAccessControl as createTunnelAuth, registerTunnel"),
    http: def(["104e5b4f1df3462c"], [], "node:http", "import http from 'http';"),
    createEdgeServer: def(["58df519dd7463398"], [], "the edge facts gate (X4b); the host never reaches it: it composes without the edge option", "import { createEdgeServer } from './lib/security/edge-facts.js';"),
    edgeOptions: def(["5ada3b23bcf05e71"], [], "the edge start option, null unless the server listens behind the Rust edge; the host composes without it", "let edgeOptions = null;"),
    legacyApiPathRewrite: def(["209cd3a1c5535222"], [], "imported from the module the host imports", "import { legacyApiPathRewrite } from './lib/legacy-api-path.js';"),
    path: def(["3fc2db591253a5d5"], [], "node:path", "import path from 'path';"),
    registerIndexingPolicy: def(["b2d71807c5c9959f"], [], "imported from the module the host imports", "import { registerIndexingPolicy } from './lib/indexing-policy.js';"),
    registerLocalOwnerBootstrap: def(["900a3ae798dc044d"], [], "imported from the module the host imports", "import { registerLocalOwnerBootstrap } from './lib/multi-user/local-ow"),
    registerTunnelAccessBoundary: def(["7f12dafa506a9f5e"], [], "imported from the module the host imports", "import { createTunnelAccessControl as createTunnelAuth, registerTunnel"),
    shouldSkipCompression: def(["e2702a4f7f04be07"], ["createCompressionPolicy","shouldSkipApiCompression"], "re-stated in the host with the same argument", "const { shouldSkipCompression } = createCompressionPolicy({ shouldSkip"),
    tunnelAuthController: def(["21187bd8d4a87559"], ["createTunnelAuth"], "created without options, as the host creates it", "const tunnelAuthController = createTunnelAuth();"),
    resolveDevRyanDataRoot: def(["0eb8661b62a14d56"], [], "the data root resolver the host replaces by the harness data root", "import { resolveDevRyanDataRoot } from '@devryan/shared-runtime/node/d"),
    isEnvFlagEnabled: def(["4e9b4666c5ac1e15"], [], "re-stated in the host", "const isEnvFlagEnabled = (value) => { if (value === true || value === "),
    createBootstrapRuntime: def(["d1318afd15ae9cc2"], [], "imported from the module the host imports", "import { createBootstrapRuntime } from './lib/opencode/bootstrap-runti"),
    createUiAuth: def(["f9777367b6764ecc"], [], "imported from the module the host imports", "import { createUiAuth } from './lib/ui-auth/ui-auth.js';"),
    registerServerStatusRoutes: def(["34faed7a3f23d3e3"], [], "imported from the module the host imports", "import { registerAuthAndAccessRoutes, registerCommonRequestMiddleware,"),
    registerCommonRequestMiddleware: def(["34faed7a3f23d3e3"], [], "imported from the module the host imports", "import { registerAuthAndAccessRoutes, registerCommonRequestMiddleware,"),
    registerAuthAndAccessRoutes: def(["34faed7a3f23d3e3"], [], "imported from the module the host imports", "import { registerAuthAndAccessRoutes, registerCommonRequestMiddleware,"),
    registerTtsRoutes: def(["16b46579d62a9e29"], [], "imported from the module the host imports", "import { registerTtsRoutes } from './lib/tts/routes.js';"),
    registerNotificationRoutes: def(["a31f3220724d4bd2"], [], "imported from the module the host imports", "import { registerNotificationRoutes } from './lib/notifications/routes"),
    registerDevRyanRoutes: def(["92fcd5f0f6032829"], [], "imported from the module the host imports", "import { registerDevRyanRoutes } from './lib/opencode/devryan-routes.j"),
    createRuntimeBundleAdmissionGate: def(["d812b83c923c4201"], [], "imported from the module the host imports", "import { createRuntimeBundleLifecycle, createRuntimeBundleAdmissionGat"),
    createFeatureRoutesRuntime: def(["d2397a0d4a5ec5d6"], [], "imported from the module whose span is the second table", "import { createFeatureRoutesRuntime } from './lib/opencode/feature-rou"),
    createCompressionPolicy: def(["44d5eae17a210a3c"], [], "imported from the module the host imports", "import { createCompressionPolicy } from './lib/http-compression-policy"),
    shouldSkipApiCompression: def(["22a746e6b83ed000"], ["isEnvFlagEnabled","isEnvFlagDisabled"], "re-stated in the host", "const shouldSkipApiCompression = () => { if (isEnvFlagEnabled(process."),
    createTunnelAuth: def(["7f12dafa506a9f5e"], [], "imported from the module the host imports", "import { createTunnelAccessControl as createTunnelAuth, registerTunnel"),
    isEnvFlagDisabled: def(["719cab2b14d1cc9e"], [], "re-stated in the host", "const isEnvFlagDisabled = (value) => { if (value === false || value =="),
    createProjectPreviewInstancesRuntime: def(["af4294cf2c37c30c"], [], "the registrar's module, pinned: the reach check reads the census, which imports its own copy of it", "import { createProjectPreviewInstancesRuntime } from './lib/preview/pr"),
    createPreviewProxyRuntime: def(["9bf4c40a986857b1"], [], "the registrar's module, pinned: the reach check reads the census, which imports its own copy of it", "import { classifyPreviewRequestScope, createPreviewProxyRuntime } from"),
    createLocalInstanceStatusRuntime: def(["826f9566c9ebd1cf"], [], "the registrar's module, pinned: the reach check reads the census, which imports its own copy of it", "import { createLocalInstanceStatusRuntime } from './lib/preview/local-"),
    registerAgentRuntimeWarmupRoute: def(["4bd7a99114eeec6d"], [], "the registrar's module, pinned: the reach check reads the census, which imports its own copy of it", "import { createAgentRuntimeWarmup, registerAgentRuntimeWarmupRoute } f"),
    registerDiagnosticsRoutes: def(["2c8d72ca4921e78d"], [], "the registrar's module, pinned: the reach check reads the census, which imports its own copy of it", "import { registerDiagnosticsRoutes } from './lib/diagnostics/routes.js"),
    registerEvidenceRoutes: def(["0007768b0e4efc77"], [], "the registrar's module, pinned: the reach check reads the census, which imports its own copy of it", "import { registerEvidenceRoutes } from './lib/evidence/routes.js';"),
    registerHarnessPreflightRoute: def(["24c52be884888a9f"], [], "the registrar's module, pinned: the reach check reads the census, which imports its own copy of it", "import { createHarnessPreflight, registerHarnessPreflightRoute } from "),
    registerManagedOrchestrationRoutes: def(["7cfcfee0e483e041"], [], "the registrar's module, pinned: the reach check reads the census, which imports its own copy of it", "import { registerManagedOrchestrationRoutes, captureRequiredCheckUserA"),
    registerMemoryDebugRoutes: def(["f43db226f45f1dec"], [], "the registrar's module, pinned: the reach check reads the census, which imports its own copy of it", "import { registerMemoryDebugRoutes } from './lib/debug/memory-routes.j"),
    registerRuntimeBundleLifecycleRoutes: def(["d812b83c923c4201"], [], "the registrar's module, pinned: the reach check reads the census, which imports its own copy of it", "import { createRuntimeBundleLifecycle, createRuntimeBundleAdmissionGat"),
    registerSessionRetentionRoutes: def(["3e22120790f95db3"], [], "the registrar's module, pinned: the reach check reads the census, which imports its own copy of it", "import { createSessionRetention, registerSessionRetentionRoutes } from"),
    registerTurnTimingRoutes: def(["6117a48603913759"], [], "the registrar's module, pinned: the reach check reads the census, which imports its own copy of it", "import { createTurnTimingRuntime, registerTurnTimingRoutes } from './l"),
    startupPipelineRuntime: def(["3dd2b2e15eb8959e"], ["createStartupPipelineRuntime"], "the startup pipeline runtime", "const startupPipelineRuntime = createStartupPipelineRuntime({ createTe"),
    tunnelWiringRuntime: def(["619372e2f15f3f68"], ["createTunnelWiringRuntime"], "the tunnel wiring runtime", "const tunnelWiringRuntime = createTunnelWiringRuntime({ crypto, URL, t"),
    createStartupPipelineRuntime: def(["a982e641cbedf6e8"], [], "the registrar's module, pinned: the reach check reads the census, which imports its own copy of it", "import { createStartupPipelineRuntime } from './lib/opencode/startup-p"),
    createTunnelWiringRuntime: def(["4359dfd726734889"], [], "the registrar's module, pinned: the reach check reads the census, which imports its own copy of it", "import { createTunnelWiringRuntime } from './lib/opencode/tunnel-wirin"),
  }),
});

// feature-routes-runtime.js: one list of its statements for every group. Each registrar call is the group's
// own call (composed) in the table of the group it registers, and not applicable in every other group's table:
// before that group's call, the reach check proves none of its layers applies to the group's paths; after it,
// Express runs it for the group's paths only when the group passes a request on (the tail stand-in).
const registrarDefinition = (digest, text) => Object.freeze({ digest, text });
const FEATURE_ROUTES = Object.freeze({
  file: 'lib/opencode/feature-routes-runtime.js',
  statements: Object.freeze([
    { class: 'composed', step: 'group', digest: '9b2798acd017f291', text: 'const { crypto, fs, os, path, fsPromises, spawn, resolveGitBinaryForSpawn, createFsSearchR…', reads: ['routeDependencies'], reason: 'the dependencies the group\'s call reads' },
    { registrar: 'registerSettingsUtilityRoutes', routes: 'the settings utility routes', digest: '2a12ac760744fb44', text: 'registerSettingsUtilityRoutes(app, { readCustomThemesFromDisk, });', groupReads: ['readCustomThemesFromDisk'] },
    { registrar: 'registerConfigApplyRoutes', routes: 'the config apply routes', digest: '63e9d91868057add', text: 'registerConfigApplyRoutes(app, { coordinator: configApplyCoordinator, markConfigChange, ca…' },
    { registrar: 'registerOpenCodeRoutes', routes: 'the OpenCode routes', digest: '3565cf7c6cca8688', text: 'registerOpenCodeRoutes(app, { openCodeClient, recordDiagnostic: routeDependencies.recordDi…', groupReads: ['markConfigChange', 'isExternalOpenCode'] },
    { registrar: 'registerProjectIconRoutes', routes: 'the project icon routes', digest: '13944067baab9018', text: 'registerProjectIconRoutes(app, { fsPromises, path, crypto, devryanDataDir, projectIconStor…', groupReads: ['fsPromises', 'path', 'crypto', 'devryanDataDir', 'projectIconStore', 'sanitizeProjects', 'readSettingsFromDiskMigrated', 'persistSettings', 'createFsSearchRuntime', 'spawn', 'resolveGitBinaryForSpawn', 'resolveManagedProject'] },
    { registrar: 'registerScheduledTaskRoutes', routes: 'the scheduled task routes', digest: 'e50ddb0673378db9', text: 'registerScheduledTaskRoutes(app, { readSettingsFromDiskMigrated, sanitizeProjects, project…' },
    { registrar: 'registerReadonlyPluginRoutes', routes: 'the read-only plugin routes', digest: '423ee6dbb68f1b7f', text: 'registerReadonlyPluginRoutes(app, { resolveOptionalProjectDirectory, listPlugins: pluginRe…' },
    { registrar: 'registerConfigEntityRoutes', routes: 'the config entity routes', digest: '1aa62910ee82ecf1', text: 'registerConfigEntityRoutes(app, { readAgentModelCatalog: directory => openCodeClient.catal…' },
    { registrar: 'registerSkillRoutes', routes: 'the skill routes', digest: 'dc421942d49f8241', text: 'registerSkillRoutes(app, { openCodeClient, fs, path, os, resolveProjectDirectory, resolveO…' },
    { registrar: 'registerQuotaRoutes', routes: 'the quota routes', digest: 'bd33e1f3827e9632', text: 'registerQuotaRoutes(app, { recordDiagnostic: routeDependencies.recordDiagnostic, getNative…' },
    { registrar: 'registerGitHubRoutes', routes: 'the GitHub routes', digest: '2366bd5207e03324', text: 'registerGitHubRoutes(app);' },
    { registrar: 'registerProcessesRoutes', routes: 'the processes routes', digest: '227f1dde2639c163', text: 'registerProcessesRoutes(app, { runtime: processesRuntime });' },
    { registrar: 'registerGitRoutes', routes: 'the git routes', digest: 'd30020001a02f13b', text: 'registerGitRoutes(app, { openCodeClient, generateHelperText, resolveHelperSelection, curso…' },
    { registrar: 'registerMagicPromptRoutes', routes: 'the magic prompt routes', digest: 'da21242b613e57e7', text: 'registerMagicPromptRoutes(app, { fsPromises, path, devryanDataDir, });', groupReads: ['fsPromises', 'path', 'devryanDataDir'] },
    { registrar: 'registerSessionFoldersRoutes', routes: 'the session folder routes', digest: 'd9f166918827ed58', text: 'registerSessionFoldersRoutes(app, { fsPromises, path, devryanDataDir, });', groupReads: ['fsPromises', 'path', 'devryanDataDir'] },
    { registrar: 'registerSessionPlanRoutes', routes: 'the session plan routes', digest: '63ad587c7369a090', text: 'registerSessionPlanRoutes(app, { dataDirectory: devryanDataDir, fsPromises, path, ownsSess…', groupReads: ['devryanDataDir', 'fsPromises', 'path', 'ownsSession', 'resolveOwnedSessionPlanContext', 'emitSyntheticOpenCodeEvent', 'recordPlanDiagnostic', 'readCanonicalPlanIdentity'] },
    // BH15: the image assets group's runtime is made by this statement and its routes registered by the next; in that
    // group's table both are composed (image-assets-composition.mjs re-states the creation), in every other table the
    // creation touches no request and the registration is not applicable.
    { class: 'no-request', composedFor: 'imageAssetsRuntime.registerRoutes', digest: 'faea4d13595beabc', text: 'const imageAssetsRuntime = createImageAssetsRuntime({ openCodeClient, fsPromises, path, os…', reads: ['createImageAssetsRuntime'], groupReads: ['openCodeClient', 'fsPromises', 'path', 'os', 'crypto', 'buildOpenCodeUrl', 'getOpenCodeAuthHeaders', 'ownsSession'], reason: (after) => `creates the image assets runtime; its routes are registered ${after ? 'after' : 'before'} the group by a not-applicable statement below` },
    { through: 'imageAssetsRuntime', creator: 'createImageAssetsRuntime', routes: 'the image assets routes', digest: '8d5d6b01f6ca7848', text: 'imageAssetsRuntime.registerRoutes(app);' },
    { registrar: 'registerFsRoutes', routes: 'the fs routes', digest: '7d78e1dc6fb88bcc', text: 'registerFsRoutes(app, { os, path, fsPromises, spawn, crypto, normalizeDirectoryPath, resol…' },
  ]),
  // Each registrar's import (a not-applicable call's definition decides which module the reach check reads).
  registrars: Object.freeze({
    createImageAssetsRuntime: registrarDefinition('ab0c53379ffcf6da', "import { createImageAssetsRuntime } from '../image-assets/runtime.js';"),
    registerConfigApplyRoutes: registrarDefinition('4d72f502bbed2f99', "import { registerConfigApplyRoutes } from './config-apply-runtime.js';"),
    registerConfigEntityRoutes: registrarDefinition('9071d283143201c1', "import { registerConfigEntityRoutes } from './config-entity-routes.js'"),
    registerFsRoutes: registrarDefinition('7120b61a0676e254', "import { registerFsRoutes } from '../fs/routes.js';"),
    registerGitHubRoutes: registrarDefinition('9cf76418e9b2951d', "import { registerGitHubRoutes } from '../github/routes.js';"),
    registerGitRoutes: registrarDefinition('9ff1af7009b6a596', "import { registerGitRoutes } from '../git/routes.js';"),
    registerMagicPromptRoutes: registrarDefinition('a3047d3c7290e132', "import { registerMagicPromptRoutes } from '../magic-prompts/routes.js'"),
    registerOpenCodeRoutes: registrarDefinition('d91ec94ac32364c8', "import { registerOpenCodeRoutes } from './routes.js';"),
    registerProcessesRoutes: registrarDefinition('b407af537289a714', "import { registerProcessesRoutes } from '../processes/routes.js';"),
    registerProjectIconRoutes: registrarDefinition('b5f2c0d3d1830efe', "import { registerProjectIconRoutes } from './project-icon-routes.js';"),
    registerQuotaRoutes: registrarDefinition('4e032753e7854a7d', "import { registerQuotaRoutes } from '../quota/routes.js';"),
    registerReadonlyPluginRoutes: registrarDefinition('925a677222456b41', "import { createPluginReadModel, registerReadonlyPluginRoutes } from '."),
    registerScheduledTaskRoutes: registrarDefinition('dda8ea11ff1679bf', "import { registerScheduledTaskRoutes } from '../scheduled-tasks/routes"),
    registerSessionFoldersRoutes: registrarDefinition('43cddbd6656da7d5', "import { registerSessionFoldersRoutes } from '../session-folders/route"),
    registerSessionPlanRoutes: registrarDefinition('2365845dc276b991', "import { registerSessionPlanRoutes } from '../plans/routes.js';"),
    registerSettingsUtilityRoutes: registrarDefinition('5f9023eea8a76969', "import { registerSettingsUtilityRoutes } from './core-routes.js';"),
    registerSkillRoutes: registrarDefinition('24dff5c71e62496e', "import { registerSkillRoutes } from './skill-routes.js';"),
  }),
  definitions: Object.freeze({
    routeDependencies: def(['66648dcc399c6914'], [], 'the parameter the server\'s call fills', 'routeDependencies'),
  }),
});
/** Definitions the opt-in statements read, pinned only in the table of a group that composes them. */
const OPT_IN_DEFINITIONS = Object.freeze({
  isSessionCreateRequest: def(['d034f165c78cfdc2'], [], 'imported from the module the host imports', "import { beginSessionCreationTrace, isSessionCreateRequest } from './lib/opencode/session-creation.js';"),
  beginSessionCreationTrace: def(['d034f165c78cfdc2'], [], 'imported from the module the host imports', "import { beginSessionCreationTrace, isSessionCreateRequest } from './lib/opencode/session-creation.js';"),
  harnessRuntime: def(['7aa19dea62cc194f'], ['createWebHarnessRuntime'], 'the host creates it the same way on the harness data root, with no known secrets (the guard\'s environment carries none the record could leak)', 'const harnessRuntime = createWebHarnessRuntime({ dataDirectory: DEVRYAN_DATA_DIR, runtime:'),
  createWebHarnessRuntime: def(['8bdd5d1ef0a7709c'], [], 'imported from the module the host imports', "import { createWebHarnessRuntime, createManagedOperatorStopPreparation } from './lib/harne"),
  primaryRecoveryRuntime: def(['ab28e991ebe7b73c'], ['createWebPrimaryRecoveryRuntime'], 'the host creates it on the harness data root; what it reaches beyond the request is absent (on the group\'s paths its middleware answers nothing itself and runs the next layer)', 'const primaryRecoveryRuntime = createWebPrimaryRecoveryRuntime({ openCodeClient, ...(nativ'),
  createWebPrimaryRecoveryRuntime: def(['013d9751f543cb97'], [], 'imported from the module the host imports', "import { createWebPrimaryRecoveryRuntime } from './lib/harness/provider-recovery.js';"),
});

/** application.js's table for one group: the opt-in statements its `edgeSteps` name are composed, with what they read pinned. */
export function applicationTableFor(group) {
  const chosen = new Set(group?.edgeSteps ?? []);
  // BH16: a group composed after the feature routes (`slot`, group-window.mjs).
  const base = group?.slot ? slottedEntries(APPLICATION_TABLE.entries, group.slot, { make: (cls, step, item, reason) => entry(cls, step, item.digest, item.text, item.reads, reason), before: BEFORE_GROUP, after: AFTER_GROUP, ...(group.slotReason ? { slotReason: group.slotReason } : {}) }) : APPLICATION_TABLE.entries;
  const entries = base.map((item) => (item.composedFor && chosen.has(item.composedFor.step) ? entry('composed', item.composedFor.step, item.digest, item.text, item.composedFor.reads, item.composedFor.reason) : item));
  const reads = new Set(APPLICATION_TABLE.entries.filter((item) => item.composedFor && chosen.has(item.composedFor.step)).flatMap((item) => item.composedFor.reads));
  for (const name of [...reads]) for (const next of OPT_IN_DEFINITIONS[name]?.reads ?? []) reads.add(next);
  const extra = Object.fromEntries(Object.entries(OPT_IN_DEFINITIONS).filter(([name]) => reads.has(name)));
  return Object.freeze({ ...APPLICATION_TABLE, entries: Object.freeze(entries), definitions: Object.freeze({ ...APPLICATION_TABLE.definitions, ...extra }) });
}

const BEFORE_GROUP = (routes) => `registers ${routes} only; the reach check proves none of its layers applies to the group's paths`;
const AFTER_GROUP = 'registered after the group\'s call: Express runs it for the group\'s paths only when the group passes a request on, which the group host answers with its tail stand-in (599, kind tail)';

/**
 * The table of feature-routes-runtime.js for the group whose registrar is `call`: that call composed (the
 * group's own, `group-call`), every other call not applicable by its place before or after it.
 */
export function featureRoutesTable(call) {
  // A group's call is a registrar's, or (BH15) `<runtime>.registerRoutes` of a runtime a statement before it makes.
  const at = FEATURE_ROUTES.statements.findIndex((statement) => statement.registrar === call || (statement.through && `${statement.through}.registerRoutes` === call));
  if (at < 0) throw new Error(`composition: no registrar call ${call} in the feature routes table`);
  const entries = FEATURE_ROUTES.statements.map((statement, index) => {
    if (statement.composedFor === call) return entry('composed', 'group-call', statement.digest, statement.text, [...statement.reads, ...(statement.groupReads ?? [])], 'the group\'s runtime, re-stated by the group\'s composition');
    if (!statement.registrar && !statement.through) return entry(statement.class, statement.step ?? null, statement.digest, statement.text, statement.reads, typeof statement.reason === 'function' ? statement.reason(index > at) : statement.reason);
    if (index === at) return entry('composed', 'group-call', statement.digest, statement.text, statement.registrar ? [statement.registrar, ...(statement.groupReads ?? [])] : [statement.through], 'the group\'s own call, composed by the group table');
    return entry('not-applicable', null, statement.digest, statement.text, [statement.registrar ?? statement.through], index < at ? BEFORE_GROUP(statement.routes) : AFTER_GROUP);
  });
  // The definitions in one fixed order, the pilot's literal table's: the group's own registrar, the parameter, then
  // every other registrar by name. composition.mjs reports pinned definitions no statement reads in this order, so
  // a table's problem lines come out in the same order on every run and for every group.
  const ownName = FEATURE_ROUTES.statements[at].registrar ?? FEATURE_ROUTES.statements[at].creator;
  const own = FEATURE_ROUTES.registrars[ownName];
  const definitions = { [ownName]: def([own.digest], [], 'imported from the registrar the group table names', own.text), ...FEATURE_ROUTES.definitions };
  for (const [name, { digest, text }] of Object.entries(FEATURE_ROUTES.registrars).filter(([name]) => name !== ownName).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))) {
    definitions[name] = def([digest], [], 'the registrar\'s module, pinned: the reach check reads the census, which imports its own copy of it', text);
  }
  return Object.freeze({
    file: FEATURE_ROUTES.file,
    spec: Object.freeze({ functionNamed: 'registerRoutes', endCall: call }),
    roots: 'first-parameter',
    entries: Object.freeze(entries),
    definitions: Object.freeze(definitions),
  });
}

/**
 * lib/opencode/routes.js, registerOpenCodeRoutes up to the global AGENTS.md registrar's call (BH12): the group's
 * own call and the statement that makes its runtime are composed (agents-md-composition.mjs); every layer before
 * it is not applicable (the reach check), every statement that touches no request is classified so.
 */
const OPENCODE_ROUTES_TABLE = Object.freeze({
  file: 'lib/opencode/routes.js',
  spec: Object.freeze({ functionNamed: 'registerOpenCodeRoutes', endCall: 'registerGlobalAgentsMdRoutes' }),
  roots: 'first-parameter',
  entries: Object.freeze([
    entry('composed', 'group-call', '8b1170909651f65a', 'const { getOpenCodeResolutionSnapshot, openCodeUpdateCheckFetch, formatSettingsResponse, readSettingsFromDisk, …', ['dependencies'], 'the dependencies the group\'s runtime reads (markConfigChange, isExternalOpenCode; no injected runtime: the feature routes pass none)'),
    entry('composed', 'group-call', 'c5a514c4f2c4cee0', 'const globalAgentsMdRuntime = injectedGlobalAgentsMdRuntime || createGlobalAgentsMdRuntime({ agentsMdPath: pat…', ['injectedGlobalAgentsMdRuntime', 'createGlobalAgentsMdRuntime', 'OPENCODE_CONFIG_DIR', 'path', 'markConfigChange', 'isExternalOpenCode'], 'the group\'s runtime: re-stated in agents-md-composition.mjs'),
    entry('not-applicable', null, '82048901cf28b048', "registerQuestionRoutes(app, { openCodeClient, cursorSdkRuntime, buildOpenCodeUrl, getOpenC…", ['registerQuestionRoutes'], BEFORE_GROUP('the question routes')),
    entry('composed', 'group-call', 'b198946782dbea2f', "registerGlobalAgentsMdRoutes(app, { runtime: globalAgentsMdRuntime });", ['registerGlobalAgentsMdRoutes', 'globalAgentsMdRuntime'], 'the group\'s own call, with the runtime agents-md-composition.mjs makes as the statement before it does'),
    entry('not-applicable', null, '40e75a1cc538f030', "app.put('/api/auth/:providerId', async (req, res, next) => { const providerId = typeof req…", [], AFTER_GROUP),
    entry('not-applicable', null, 'fbba4b63f1887da9', "app.get('/api/config/settings', async (_req, res) => { try { const settings = await readSe…", [], AFTER_GROUP),
    entry('not-applicable', null, '0d99bfaa077ea42e', "app.get('/api/config/opencode-resolution', async (_req, res) => { try { const settings = a…", [], AFTER_GROUP),
    entry('not-applicable', null, '692764841206f26e', "app.get('/api/config/opencode-update-check', createOpenCodeUpdateCheckHandler({ fetchImpl:…", [], AFTER_GROUP),
    entry('not-applicable', null, 'd4d3482262a08b95', "app.put('/api/config/settings', async (req, res) => { console.log('[API:PUT /api/config/se…", [], AFTER_GROUP),
    entry('not-applicable', null, '1f0267f42a8f82b4', "app.post('/api/mcp/auth/pending', express.json({ limit: '16kb' }), async (req, res) => { t…", [], AFTER_GROUP),
    entry('not-applicable', null, 'f868a991fa8652d5', "app.get('/api/mcp/auth/pending', async (req, res) => { try { pruneExpiredPendingMcpAuthCon…", [], AFTER_GROUP),
    entry('not-applicable', null, 'd017bc470ac7b010', "app.delete('/api/mcp/auth/pending', async (req, res) => { try { const state = normalizePen…", [], AFTER_GROUP),
    entry('not-applicable', null, '6017ba1c026a17bf', "app.use('/api/provider/openai/oauth', (req, res, next) => { if (!isDirectLocalRequest(req)…", [], AFTER_GROUP),
    entry('not-applicable', null, 'ee516b21cf8ec09d', "app.get('/api/provider/cursor-acp/runtime-status', async (req, res) => { try { if (!cursor…", [], AFTER_GROUP),
    entry('not-applicable', null, 'a8e3f5d8e417d2f4', "app.post('/api/provider/cursor-acp/session-prewarm', async (req, res) => { try { if (!curs…", [], AFTER_GROUP),
    entry('not-applicable', null, '33628162ca6d5c2a', "app.post('/api/provider/cursor-acp/configure', async (req, res) => { try { if (!cursorSdkR…", [], AFTER_GROUP),
    entry('not-applicable', null, 'ebd22dd5bdae6394', "app.get('/api/session', async (req, res, next) => { try { const directory = await resolveR…", [], AFTER_GROUP),
    entry('not-applicable', null, 'a5c1237152fdca12', "app.get('/api/config/providers', async (req, res) => { let upstreamPayload = { providers: …", [], AFTER_GROUP),
    entry('not-applicable', null, 'b756e3b2cb71da04', "app.get('/api/session/status', async (req, res) => { try { const client = resolveGen2OpenC…", [], AFTER_GROUP),
    entry('not-applicable', null, '3efca6dc2216f5d5', "app.post('/api/session/:sessionID/prompt_async', (req, _res, next) => { if (req.body && ty…", [], AFTER_GROUP),
    entry('not-applicable', null, '2528b8b62249c4c4', "app.post('/api/session/:sessionID/prompt_async', async (req, res, next) => { const session…", [], AFTER_GROUP),
    entry('not-applicable', null, 'f1ec836df689fbba', "app.post('/api/session/:sessionID/prompt_async', async (req, res, next) => { try { if (!cu…", [], AFTER_GROUP),
    entry('not-applicable', null, 'c159de8027f7b697', "app.post('/api/session/:sessionID/abort', async (req, res, next) => { try { if (!cursorSdk…", [], AFTER_GROUP),
    entry('not-applicable', null, '54d947b54bb5560b', "app.delete('/api/session/:sessionID', (req, res, next) => { const { sessionID } = req.para…", [], AFTER_GROUP),
    entry('not-applicable', null, '6a858cab83490ae2', "app.patch('/api/session/:sessionID', async (req, res, next) => { try { const client = reso…", [], AFTER_GROUP),
    entry('not-applicable', null, '703d2e58a9827bd5', "app.all('/api/session/:sessionID/message', async (req, res, next) => { try { const client …", [], AFTER_GROUP),
    entry('not-applicable', null, '9dacf8415ad287a5', "app.get('/api/provider/cursor-acp/usage-auth/status', async (_req, res) => { try { return …", [], AFTER_GROUP),
    entry('not-applicable', null, 'be6b054ec3d1ae3e', "app.put('/api/provider/cursor-acp/usage-auth', async (req, res) => { try { const sessionTo…", [], AFTER_GROUP),
    entry('not-applicable', null, 'bb063292c8bf07b3', "app.delete('/api/provider/cursor-acp/usage-auth', async (_req, res) => { try { const { rea…", [], AFTER_GROUP),
    entry('not-applicable', null, 'cbb709fa53eb138e', "app.get('/api/provider/:providerId/source', async (req, res) => { try { const { providerId…", [], AFTER_GROUP),
    entry('not-applicable', null, 'c2c7c8c1fb8c0eb8', "app.delete('/api/provider/:providerId/auth', async (req, res, next) => { try { const { pro…", [], AFTER_GROUP),
    entry('not-applicable', null, '120bcfdf7a595cea', "app.post('/api/opencode/directory', async (req, res) => { try { const requestedPath = type…", [], AFTER_GROUP),
  ]),
  definitions: Object.freeze({
    dependencies: def(['2188dfc2d889b532'], [], 'the parameter the feature routes\' call fills', 'dependencies'),
    registerGlobalAgentsMdRoutes: def(['d19558c54c83226c'], [], 'imported from the registrar the group table names', "import { registerGlobalAgentsMdRoutes } from './global-agents-md-routes.js';"),
    registerQuestionRoutes: def(['b1b6fcc4ff188623'], [], 'the registrar\'s module, pinned: the reach check reads the census, which imports its own copy of it', "import { registerQuestionRoutes } from './question-routes.js';"),
    createGlobalAgentsMdRuntime: def(['ad9904e2edb18db1'], [], 'imported from the module the composition imports', "import { createGlobalAgentsMdRuntime } from './global-agents-md-runtime.js';"),
    OPENCODE_CONFIG_DIR: def(['d27d7de457a9c494'], [], 'imported from the module the composition imports (shared.js, without a runtime bundle binding: <HOME>/.config/opencode)', "import { OPENCODE_CONFIG_DIR } from './shared.js';"),
    path: def(['3fc2db591253a5d5'], [], 'node:path', "import path from 'path';"),
  }),
});

/**
 * lib/opencode/startup-pipeline-runtime.js, `run` up to the static routes' call (BH16): every layer before it is not
 * applicable (the reach check), every statement that touches no request is classified so; what follows the call
 * opens the listener.
 */
const STARTUP_PIPELINE_TABLE = Object.freeze({
  file: 'lib/opencode/startup-pipeline-runtime.js',
  spec: Object.freeze({ functionNamed: 'run', endCall: 'staticRoutesRuntime.registerStaticRoutes' }),
  roots: 'first-parameter',
  entries: Object.freeze([
    entry('no-request', null, '5f5f0784dde3e6a3', 'const { app, server, express, fs, path, uiAuthController, buildAugmentedPath, searchPathFor…', [], 'names the options the pipeline was given; every later use of them in the span is a classified statement'),
    entry('not-applicable', null, 'd5bf975eaca23d2a', 'const terminalRuntime = createTerminalRuntime({ app, server, express, fs, path, uiAuthContr…', ['createTerminalRuntime'], BEFORE_GROUP('the terminal routes')),
    entry('no-request', null, '87e4e0d6809d025f', 'const messageStreamRuntime = createMessageStreamWsRuntime({ server, uiAuthController, isRe…', ['createMessageStreamWsRuntime'], 'attaches the message stream to the server\'s upgrade event only; an HTTP request to the group never reaches it'),
    entry('not-applicable', null, 'a7fc16dc77df5639', 'if (globalEventHub) { const v2SseHandler = createOpenCodeV2SseHandler({ globalMessageStream…', [], BEFORE_GROUP('GET /api/global/event')),
    entry('not-applicable', null, 'e36004e39bbdc452', 'setupProxy(app);', [], BEFORE_GROUP('the OpenCode proxy on /api')),
    entry('no-request', null, '2e4be48b3cf54a59', 'scheduleOpenCodeApiDetection();', [], 'schedules the OpenCode API detection; touches no request'),
    entry('composed', 'group-call', '30dc31e05392874b', 'staticRoutesRuntime.registerStaticRoutes(app);', [], 'the group\'s own call, with the runtime pwa-static-composition.mjs makes as application.js makes it'),
    entry('no-request', null, '38a1d238f29c5ffb', 'const serverStartupRuntime = createServerStartupRuntime({ process, crypto, server, normali…', ['createServerStartupRuntime'], 'creates the listener and tunnel startup runtime; touches no request'),
    entry('no-request', null, '3cc316fa4c2babee', 'const bindHost = serverStartupRuntime.resolveBindHost(host);', [], 'the address to listen on'),
    entry('no-request', null, '080e07b92b7fae0e', 'const startupResult = await serverStartupRuntime.startListeningAndMaybeTunnel({ port, bin…', [], 'opens the listener (the group host listens on its own loopback port; behind the edge, X4b, the edge\'s private socket); installs no layer'),
    entry('no-request', null, 'b8e19b4494a4c6d5', 'tunnelRuntimeContext.setActivePort(startupResult.activePort);', [], 'records the port; touches no request'),
    entry('no-request', null, 'a91bd60de3096632', 'serverStartupRuntime.attachProcessHandlers({ attachSignals });', [], 'process signal handlers; touch no request'),
    entry('no-request', null, 'ec28ad5bfc9e50d4', 'return { terminalRuntime, messageStreamRuntime, };', [], 'the runtimes returned to application.js'),
  ]),
  definitions: Object.freeze({
    createTerminalRuntime: def(['b9400fa338f338b3'], [], 'the runtime factories application.js gives the pipeline, pinned: the reach check reads the census, which composes its own', "const { createTerminalRuntime, createMessageStreamWsRuntime, createSer"),
    createMessageStreamWsRuntime: def(['b9400fa338f338b3'], [], 'the runtime factories application.js gives the pipeline, pinned: the reach check reads the census, which composes its own', "const { createTerminalRuntime, createMessageStreamWsRuntime, createSer"),
    createServerStartupRuntime: def(['b9400fa338f338b3'], [], 'the runtime factories application.js gives the pipeline, pinned: the reach check reads the census, which composes its own', "const { createTerminalRuntime, createMessageStreamWsRuntime, createSer"),
  }),
});

/** feature-routes-runtime.js up to each group's own call, per group (groups.mjs names each group's registrar). */
export const GROUP_TABLES = Object.freeze({
  'magic-prompts': featureRoutesTable('registerMagicPromptRoutes'),
  'session-folders': featureRoutesTable('registerSessionFoldersRoutes'),
  plans: featureRoutesTable('registerSessionPlanRoutes'),
  // BH12: the group's call is inside registerOpenCodeRoutes: the feature routes up to that call, then that function
  // up to the group's own call (a third table, agents-md-seams.mjs).
  'global-agents-md': Object.freeze([featureRoutesTable('registerOpenCodeRoutes'), OPENCODE_ROUTES_TABLE]),
  // BH14: the first registrar call of the feature routes; its dependency comes from application.js (themes-seams.mjs).
  themes: featureRoutesTable('registerSettingsUtilityRoutes'),
  // BH15: the runtime the feature routes make, then its registerRoutes; the runtime's dependencies come from
  // application.js (image-assets-seams.mjs).
  'image-assets': featureRoutesTable('imageAssetsRuntime.registerRoutes'),
  // BH16: after the feature routes: the startup pipeline's run up to the group's call (the application table's slot);
  // the runtime and its dependencies come from application.js (pwa-static-seams.mjs).
  'pwa-static': Object.freeze([STARTUP_PIPELINE_TABLE]),
  // BH17: a registrar call of the feature routes; its dependencies come from application.js (project-icons-seams.mjs).
  'project-icons': featureRoutesTable('registerProjectIconRoutes'),
  // BH18: application.js calls the registrar itself (the application table's slot is the group's own call): no
  // second span; the runtime and its dependencies come from application.js (evidence-seams.mjs).
  evidence: Object.freeze([]),
});
/** The tables of a group, in order after application.js's (one, or several when the group's call is nested). */
export const groupTablesOf = (group) => (Object.hasOwn(GROUP_TABLES, group) ? [GROUP_TABLES[group]].flat() : []);
/** Per group, the pins of the seams its composition re-states outside the two spans (a function of the server root returning problems). */
export const GROUP_SEAMS = Object.freeze({
  plans: async ({ serverRoot, readFile }) => (await import('./plans-seams.mjs')).seamDrift({ serverRoot, readFile }),
  'global-agents-md': async ({ serverRoot, readFile }) => (await import('./agents-md-seams.mjs')).seamDrift({ serverRoot, readFile }),
  themes: async ({ serverRoot, readFile }) => (await import('./themes-seams.mjs')).seamDrift({ serverRoot, readFile }),
  'image-assets': async ({ serverRoot, readFile }) => (await import('./image-assets-seams.mjs')).seamDrift({ serverRoot, readFile }),
  'pwa-static': async ({ serverRoot, readFile }) => (await import('./pwa-static-seams.mjs')).seamDrift({ serverRoot, readFile }),
  'project-icons': async ({ serverRoot, readFile }) => (await import('./project-icons-seams.mjs')).seamDrift({ serverRoot, readFile }),
  evidence: async ({ serverRoot, readFile }) => (await import('./evidence-seams.mjs')).seamDrift({ serverRoot, readFile }),
});

/** The composed steps of a table, in order, each once. */
export const composedSteps = (table) => table.entries.filter((item) => item.class === 'composed').map((item) => item.step).filter((step, index, all) => step !== all[index - 1]);

/**
 * Problems of the re-statement against the server's files as text: the two
 * spans, their definitions, and the composed steps against EDGE_STEPS.
 * `serverRoot` is the server directory to read (a scratch copy for a planted
 * check). Empty when the composition matches the table.
 */
export async function compositionSeamDrift({ group, serverRoot = SERVER_ROOT, readFile = (file) => fs.readFileSync(file, 'utf8') }) {
  return Object.hasOwn(GROUP_SEAMS, group) ? GROUP_SEAMS[group]({ serverRoot, readFile }) : [];
}
export function compositionTextDrift({ group, serverRoot = SERVER_ROOT, readFile = (file) => fs.readFileSync(file, 'utf8'), groupEntry = GROUPS[group] }) {
  const problems = [];
  const groupTables = groupTablesOf(group);
  if (!Object.hasOwn(GROUP_TABLES, group)) return [`no composition table for group ${group}`];
  const applicationTable = applicationTableFor(groupEntry);
  for (const table of [applicationTable, ...groupTables]) {
    let text;
    try { text = readFile(path.join(serverRoot, table.file)); } catch (error) { problems.push(`${table.file}: cannot be read (${error.code ?? error.message})`); continue; }
    problems.push(...checkSpan({ table, text }).problems);
  }
  const steps = composedSteps(applicationTable);
  const hostSteps = stepsFor(groupEntry).map((step) => step.id);
  if (JSON.stringify(steps) !== JSON.stringify(hostSteps)) problems.push(`table: the composed steps of application.js are ${steps.join(', ')}; the group host composes ${hostSteps.join(', ')}`);
  return problems;
}

/** The statements of each span as they are now, with digests (for re-reviewing the table). */
export function compositionDraft({ group, serverRoot = SERVER_ROOT }) {
  return [applicationTableFor(GROUPS[group]), ...groupTablesOf(group)].map((table) => ({ file: table.file, statements: draftTable({ table, text: fs.readFileSync(path.join(serverRoot, table.file), 'utf8') }) }));
}

/** The probes' expectations must be the server's own text (the statements the table classifies as those steps). */
export function expectationProblems({ expected, serverRoot = SERVER_ROOT, readFile = (file) => fs.readFileSync(file, 'utf8') }) {
  const problems = [];
  let statements;
  try { statements = checkSpan({ table: APPLICATION_TABLE, text: readFile(path.join(serverRoot, APPLICATION_TABLE.file)) }).statements; } catch { return problems; }
  const text = (step) => statements.filter((statement) => statement.entry?.step === step).map((statement) => statement.text).join(' ');
  if (!text('compression').includes(`threshold: ${expected.compressionThreshold}`)) problems.push(`probes: the compression probe expects threshold ${expected.compressionThreshold}; the server's compression statement does not say so`);
  if (!text('trust-proxy').includes(`app.set('trust proxy', ${expected.trustProxy})`)) problems.push(`probes: the trust proxy probe expects ${expected.trustProxy}; the server's statement does not say so`);
  return problems;
}

/**
 * The whole composition check of a harness run (decisions 1-4): the server's
 * text against the table, the census's reach and layer stack against the
 * group host, and the edge probes against a toy host. `run` is the run root
 * (run-scratch.mjs). Returns problems; any problem makes the run inconclusive.
 */
export async function checkComposition({ run, name, group, textOnly = false, serverRoot = SERVER_ROOT, log = () => {} }) {
  const problems = [...compositionTextDrift({ group: name, serverRoot }), ...await compositionSeamDrift({ group: name, serverRoot })].map((problem) => `composition: ${problem}`);
  const { EXPECTED } = await import('./edge-probes.mjs');
  problems.push(...expectationProblems({ expected: EXPECTED, serverRoot }));
  log(`composition: text ${problems.length ? `${problems.length} problems` : 'matches the table'}`);
  if (textOnly) return problems;
  const [{ runCensus }, { layerStackProblems, reachProblems }, { startGroupHost }, { edgeProbeProblems }, { GROUPS: TOY_GROUPS }] = await Promise.all([
    import('./census.mjs'), import('./reach.mjs'), import('./host-launch.mjs'), import('./edge-probes.mjs'), import('./toy/toy-groups.mjs'),
  ]);
  const census = await runCensus({ dataDirectory: run.makeDirectory('composition/census') });
  const reach = await reachProblems({ group, census, values: group.parameterValues ?? {} });
  problems.push(...reach);
  log(`composition: reach ${reach.length ? `${reach.length} problems` : 'clean'}`);
  const host = await startGroupHost({ run, name, group, label: 'composition/host' });
  try {
    const { body } = await host.control('/registrations');
    const stack = await layerStackProblems({ group, census, hostRegistrations: body.registrations, values: group.parameterValues ?? {} });
    problems.push(...stack);
    log(`composition: layer stack ${stack.length ? `${stack.length} problems` : 'equals the census'}`);
  } finally { await host.stop(); }
  const toy = await startGroupHost({ run, name: 'toy', group: TOY_GROUPS.toy, label: 'composition/toy', table: path.join(path.dirname(fileURLToPath(import.meta.url)), 'toy/toy-groups.mjs') });
  try {
    const probed = await edgeProbeProblems({ port: toy.ready.listen });
    problems.push(...probed.problems);
    log(`composition: ${probed.probes.length} edge probes, ${probed.problems.length} problems`);
  } finally { await toy.stop(); }
  return problems;
}

const USAGE = 'usage: composition-drift.mjs --group=<name> [--text-only] [--server-root=<dir>] [--draft] [--keep-artifacts]';
export const EXIT = Object.freeze({ matches: 0, drift: 2, refused: 64 });

async function main(argv = process.argv.slice(2)) {
  const { isolationRefusal, createBackendRun, RunRefused } = await import('./run-scratch.mjs');
  const { GROUPS } = await import('./groups.mjs');
  const refusal = isolationRefusal();
  if (refusal) { process.stderr.write(`composition drift: ${refusal}\n`); return EXIT.refused; }
  const options = { textOnly: false, draft: false, serverRoot: SERVER_ROOT, group: null };
  for (const argument of argv) {
    if (argument === '--text-only') options.textOnly = true;
    else if (argument === '--draft') options.draft = true;
    else if (argument === '--keep-artifacts') continue;
    else if (/^--group=.+$/.test(argument)) options.group = argument.slice(8);
    else if (/^--server-root=.+$/.test(argument)) options.serverRoot = path.resolve(argument.slice(14));
    else { process.stderr.write(`composition drift: unknown option ${argument}\n${USAGE}\n`); return EXIT.refused; }
  }
  if (!options.group || !Object.hasOwn(GROUPS, options.group) || !Object.hasOwn(GROUP_TABLES, options.group)) { process.stderr.write(`composition drift: --group must name a group with a composition table (${Object.keys(GROUP_TABLES).join(', ')})\n${USAGE}\n`); return EXIT.refused; }
  if (options.draft) {
    for (const part of compositionDraft({ group: options.group, serverRoot: options.serverRoot })) {
      console.log(`# ${part.file}`);
      for (const statement of part.statements) console.log(`${statement.digest} line ${statement.line} ${statement.entry ? `[${statement.entry.class}${statement.entry.step ? ` ${statement.entry.step}` : ''}]` : '[UNCLASSIFIED]'} ${statement.text.slice(0, 160)}`);
    }
    return EXIT.matches;
  }
  if (options.textOnly) {
    const problems = await checkComposition({ name: options.group, group: GROUPS[options.group], textOnly: true, serverRoot: options.serverRoot });
    for (const problem of problems) console.log(`DRIFT ${problem}`);
    console.log(`composition drift (${options.group}, text): ${problems.length ? `DRIFT, ${problems.length} problems` : 'matches the table'} exit ${problems.length ? EXIT.drift : EXIT.matches}`);
    return problems.length ? EXIT.drift : EXIT.matches;
  }
  let run;
  try { run = createBackendRun({ owner: 'backend-conformance-composition', keepArtifacts: argv.includes('--keep-artifacts') }); } catch (error) {
    if (error instanceof RunRefused) { process.stderr.write(`composition drift: ${error.message}\n`); return EXIT.refused; }
    throw error;
  }
  let exit = EXIT.drift;
  try {
    const problems = await checkComposition({ run, name: options.group, group: GROUPS[options.group], serverRoot: options.serverRoot, log: (line) => console.log(line) });
    for (const problem of problems) console.log(`DRIFT ${problem}`);
    exit = problems.length ? EXIT.drift : EXIT.matches;
    console.log(`composition drift (${options.group}): ${problems.length ? `DRIFT, ${problems.length} problems` : 'matches'} exit ${exit}`);
    return exit;
  } catch (error) {
    console.log(`composition drift (${options.group}): the check could not complete: ${error.stack ?? error}`);
    return EXIT.drift;
  } finally { run.finish(exit === EXIT.matches ? 'passed' : 'failed'); }
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  process.exitCode = await main();
  process.exit();
}
