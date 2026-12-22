// Run by held-application.test.js in its own process: the server's real
// application.js behind its real held edge, on a synthetic runtime bundle in the
// directory given (no native controller: OpenCode's start is deferred).
//   node held-application.fixture.mjs <root> <failure>
// The first start's edge fails as <failure> says; the second start is left alone.
// Prints one `RESULT {...}` line. Nothing calls process.exit: the process ends
// only when both starts have released everything that keeps it alive.
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { registerHooks } from 'node:module';
import path from 'node:path';
import { gunzipSync } from 'node:zlib';

const [root, failure] = process.argv.slice(2);
const server = new URL('../../', import.meta.url);
const state = { failing: true, scheduled: 0, edge: null, dir: null, closes: 0 };
globalThis.__heldApplication = state;
// Nothing here may leave this machine (application.js checks its Zen model in the background).
globalThis.fetch = async () => { throw new Error('offline'); };

const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const write = (file, bytes) => { fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 }); fs.writeFileSync(file, bytes, { mode: 0o600 }); };

function writeBundle() {
  const controlRoot = path.join(root, 'control');
  const at = (...parts) => path.join(controlRoot, 'bundles', 'selected', ...parts);
  const project = path.join(root, 'project');
  fs.mkdirSync(project, { recursive: true });
  const launch = {
    opencodeDatabasePath: at('opencode', 'opencode.db'), webDataDirectory: at('web-data'), webConfigDirectory: at('config', 'devryan'),
    opencodeConfigDirectory: at('config', 'opencode'), reviewedNativeConfigPath: at('config', 'reviewed-native.json'),
    reviewedPluginManifestPath: at('config', 'reviewed-plugins.json'), controllerBinary: path.join(root, 'controller'),
    writerBinary: path.join(root, 'writer'), artifactManifestPath: path.join(root, 'native-bundle.json'), artifactManifestSha256: 'a'.repeat(64),
    global: Object.fromEntries(['home', 'data', 'state', 'cache', 'bin', 'log', 'repos', 'tmp'].map((name) => [name, at('global', name)])),
  };
  launch.global.config = launch.opencodeConfigDirectory;
  for (const dir of [launch.webDataDirectory, launch.webConfigDirectory, ...Object.values(launch.global)]) fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  write(launch.opencodeDatabasePath, '');
  for (const file of [launch.reviewedNativeConfigPath, launch.reviewedPluginManifestPath, at('sources', 'migration.json')]) write(file, '{}');
  const descriptor = JSON.stringify({ schema: 1, bundleID: 'selected', generation: 2, createdAt: 1, launch,
    projectMap: [{ sourceDirectory: project, targetDirectory: project, mode: 'identity' }],
    checkpoint: { checkpointID: 'checkpoint', ownerID: 'owner', generation: 2, settledAt: 1, databasePath: launch.opencodeDatabasePath,
      webDataDirectory: launch.webDataDirectory, webConfigDirectory: launch.webConfigDirectory, opencodeConfigDirectory: launch.opencodeConfigDirectory },
    preparedManifestPath: at('prepared.json'), migrationReceiptPath: at('sources', 'migration.json') });
  write(at('descriptor.json'), descriptor);
  const prepared = JSON.stringify({ schema: 1, bundleID: 'selected', checkpointID: 'checkpoint', descriptorSha256: hash(descriptor) });
  write(at('prepared.json'), prepared);
  write(path.join(controlRoot, 'selection.json'), JSON.stringify({ schema: 1, revision: 1, selectedBundleID: 'selected', previousBundleID: null,
    transition: 'activate', reconciliationRequired: false, preparedManifestSha256: hash(prepared) }));
  state.loadBundle = async ({ binding, launcher, verify }) => ({
    descriptor: binding.descriptor, controlRoot, verify, launcher, configuration: {}, catalogRequirements: {}, reviewedPlugins: [],
    artifacts: { launcher, controller: launch.controllerBinary, writer: launch.writerBinary,
      manifest: { opencodeVersion: (await import(new URL('lib/opencode/readiness-probe.js', server))).resolveExpectedOpenCodeVersion(2), buildId: 'fixture', inputs: { nativeRegistrations: [], reviewedPlugins: [] } } },
    locations: [{ directory: project, readRoots: [project] }], prepareLocations: async () => [{ directory: project }], refreshLocations: async () => {},
  });
  return { controlRoot, data: launch.webDataDirectory };
}

// The two owners the application imports that need a signed native build, or are watched here.
const application = new URL('application.js', server).href;
const wrapped = new Map([
  [new URL('lib/opencode/runtime-host/native-runtime-owner.js', server).href, (real) => `
    import * as real from ${real};
    export * from ${real};
    const state = globalThis.__heldApplication;
    export const createRuntimeBundleVerifier = () => async () => ({});
    export const loadNativeRuntimeBundle = (options) => state.loadBundle(options);
    export const createNativeRuntimeOwner = (options) => {
      const owner = real.createNativeRuntimeOwner(options);
      return Object.create(owner, { start: { value: (...args) => { state.onNativeStart?.(); return owner.start(...args); } }, close: { value: async () => {
        state.closes += 1;
        if (state.refuseClose) { state.refuseClose = false; throw Object.assign(new Error('refused'), { code: 'bundle_execution_unsettled' }); }
        await owner.close();
      } } });
    };`],
  [new URL('lib/scheduled-tasks/runtime.js', server).href, (real) => `
    import * as real from ${real};
    export * from ${real};
    const state = globalThis.__heldApplication;
    export const createScheduledTasksRuntime = (options) => {
      const runtime = real.createScheduledTasksRuntime(options);
      return { ...runtime, start: async () => { state.scheduled += 1; await state.onScheduled?.(); return runtime.start(); } };
    };`],
]);
registerHooks({
  resolve(specifier, context, next) {
    const resolved = next(specifier, context);
    return context.parentURL === application && wrapped.has(resolved.url) ? { ...resolved, url: `${resolved.url}?watched` } : resolved;
  },
  load(url, context, next) {
    const real = url.endsWith('?watched') ? url.slice(0, -'?watched'.length) : null;
    return real && wrapped.has(real) ? { format: 'module', shortCircuit: true, source: wrapped.get(real)(JSON.stringify(real)) } : next(url, context);
  },
});

const bundle = writeBundle();
process.env.DEVRYAN_RUNTIME_BUNDLE_ROOT = bundle.controlRoot;
const { initializeRuntimeBundleBinding } = await import(new URL('lib/opencode/runtime-host/runtime-bundle-binding.js', server));
initializeRuntimeBundleBinding();
const { spawnHeldEdge, startBehindEdge } = await import('./held.js');
const { startWebUiServer } = await import(application);
const { startupDiagnosticSummary } = await import('@devryan/shared-runtime/startup-diagnostics.js');

const alive = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };
const kill = () => new Promise((resolve) => { state.edge.once('exit', () => resolve()); state.edge.kill('SIGKILL'); });
/** What the edge does with `go`; in the other cases it opens. */
const onGo = {
  edge_exited: () => { void kill(); },
  edge_open_refused: (forward) => forward('go nonsense\n'),
  edge_open_timeout: () => {},
}[failure] ?? ((forward, line) => forward(line));
if (failure === 'late') {
  state.refuseClose = true;
  state.onScheduled = async () => { if (state.failing) await kill(); };
}
// Another step of the start fails after the edge opened: OpenCode's, which is not deferred then.
const step = failure.startsWith('step');
if (step) {
  state.onNativeStart = () => {
    if (failure === 'step') {
      state.edge.kill('SIGKILL');
      // The edge is dead (a zombie to ps) before the step fails, and this process has not heard of it: no event runs until the throw.
      while (!spawnSync('/bin/ps', ['-o', 'stat=', '-p', String(state.edge.pid)], { encoding: 'utf8' }).stdout.trim().startsWith('Z'));
    }
    throw Object.assign(new Error('the step failed with s3cret-value'), { code: 'fixture_step_failed' });
  };
}
const spawnEdge = (options) => spawnHeldEdge({ ...options, ...(failure === 'edge_open_timeout' ? { openTimeoutMs: 100 } : {}), spawnProcess: (...args) => {
  state.dir = options.dir;
  const child = spawn(...args);
  const write = child.stdin.write.bind(child.stdin);
  child.stdin.write = (line, ...rest) => (String(line).startsWith('go') ? (onGo(write, line), true) : write(line, ...rest));
  state.edge = child;
  return child;
} });

const phases = [];
const options = { host: '127.0.0.1', port: 0, deferOpenCodeStartup: true, attachSignals: false, onOpenCodeStartupStatus: (text) => {
  phases.push(text);
  if (state.failing && text === failure) state.edge.kill('SIGKILL');
} };
const result = {};
let refused = null;
try { await startBehindEdge(startWebUiServer, { ...options, deferOpenCodeStartup: !step }, { spawnEdge }); } catch (error) { refused = error; }
state.failing = false;
result.first = { code: refused?.code ?? null, cause: refused?.cause?.code ?? null, summary: startupDiagnosticSummary(refused), cleanup: refused?.startupCleanup ?? null, phases: phases.splice(0), scheduled: state.scheduled,
  edgeAlive: alive(state.edge.pid), directory: fs.existsSync(state.dir),
  listeners: process.getActiveResourcesInfo().filter((name) => /ServerWrap$/.test(name)).length };
state.scheduled = 0;
try {
  const handle = await startBehindEdge(startWebUiServer, options);
  const { default: http } = await import('node:http');
  const status = await new Promise((resolve, reject) => { http.get({ host: '127.0.0.1', port: handle.getPort(), path: '/health', agent: false }, (res) => { res.resume(); resolve(res.statusCode); }).on('error', reject); });
  result.second = { ready: phases.includes('DevRyan is ready.'), scheduled: state.scheduled, status };
  await handle.stop();
} catch (error) { result.second = { code: error.code ?? String(error) }; }
const journal = [];
for (const entry of fs.readdirSync(bundle.data, { recursive: true, withFileTypes: true })) {
  if (!entry.isFile() || !/\.ndjson(\.gz)?$/.test(entry.name)) continue;
  const bytes = fs.readFileSync(path.join(entry.parentPath, entry.name));
  for (const line of (entry.name.endsWith('.gz') ? gunzipSync(bytes) : bytes).toString('utf8').split('\n')) {
    if (line.includes('"edge_exited"')) journal.push(JSON.parse(line).payload);
  }
}
result.journal = journal;
process.stdout.write(`RESULT ${JSON.stringify(result)}\n`);
