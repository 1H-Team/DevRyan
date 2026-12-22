// Run by held-application.test.js in its own process: the server's real
// application.js behind its real held edge, on a synthetic runtime bundle in the
// directory given (no native controller: OpenCode's start is deferred).
//   node held-application.fixture.mjs <root> <failure>
// The first start's edge fails as <failure> says; the second start is left alone.
// Prints one `RESULT {...}` line. Nothing calls process.exit: the process ends
// only when both starts have released everything that keeps it alive.
// With `environments` nothing fails: it starts once, with made-up secrets in
// the server's environment, and reports what every program it starts sees.
import childProcess, { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { registerHooks, syncBuiltinESMExports } from 'node:module';
import path from 'node:path';
import { gunzipSync } from 'node:zlib';

const [root, failure] = process.argv.slice(2);
const server = new URL('../../', import.meta.url);
const state = { failing: true, scheduled: 0, edge: null, dir: null, closes: 0 };
globalThis.__heldApplication = state;
// Nothing here may leave this machine (application.js checks its Zen model in the background).
// With `serve` a made-up Supabase (DEVRYAN_SUPABASE_URL) answers every query with no rows.
globalThis.fetch = async (url) => {
  const supabase = failure === 'serve' && process.env.DEVRYAN_SUPABASE_URL;
  if (supabase && String(url).startsWith(`${supabase}/`)) return Response.json([]);
  throw new Error('offline');
};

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

// What the application imports that needs a signed native build, or is watched here.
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
  [import.meta.resolve('@devryan/harness-runtime'), (real) => `
    import * as real from ${real};
    export * from ${real};
    export const createSessionChangeHost = (...args) => (globalThis.__heldApplication.changes = real.createSessionChangeHost(...args));`],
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

// Every program this process starts, with the names of its environment: asynchronous starts all pass
// ChildProcess.prototype.spawn, whatever function was called.
const started = [];
if (failure === 'environments') {
  const names = (pairs) => pairs.map((pair) => pair.slice(0, pair.indexOf('=')));
  const { ChildProcess } = childProcess;
  const start = ChildProcess.prototype.spawn;
  ChildProcess.prototype.spawn = function spawnRecorded(options) {
    const result = start.call(this, options);
    started.push({ program: path.basename(options.file), args: options.args.slice(1).join(' ').slice(0, 400), pid: this.pid, names: names(options.envPairs) });
    return result;
  };
  for (const name of ['spawnSync', 'execFileSync']) {
    const real = childProcess[name];
    childProcess[name] = (file, args, options) => {
      started.push({ program: path.basename(file), args: Array.isArray(args) ? args.join(' ').slice(0, 400) : '', names: Object.keys((Array.isArray(args) ? options : args)?.env ?? process.env) });
      return real(file, args, options);
    };
  }
  syncBuiltinESMExports();
}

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
if (failure === 'environments') {
  const secrets = { DEVRYAN_UI_PASSWORD: 'made-up-ui-value', ACME_TOKEN: 'made-up-token-value', TUNNEL_TOKEN: 'made-up-tunnel-value' };
  Object.assign(process.env, secrets, { ACME_SETTING: 'made-up-plain-value' });
  const handle = await startBehindEdge(startWebUiServer, { host: '127.0.0.1', port: 0, deferOpenCodeStartup: true, attachSignals: false });
  // The ledger as the application wired it, the change history's own Git, and cloudflared with a stand-in for its binary.
  const { git, readGitObject } = await import('@devryan/harness-runtime/lib/session-changes-git.js');
  const { spawnCloudflared } = await import(new URL('lib/cloudflare-tunnel.js', server));
  const repository = path.join(root, 'repository');
  fs.mkdirSync(repository);
  const own = ['--git-dir', path.join(repository, '.git')];
  await git(repository, ['init', '-q']);
  await git(repository, [...own, 'config', 'user.name', 'Test']);
  await git(repository, [...own, 'config', 'user.email', 'test@example.invalid']);
  await git(repository, [...own, 'commit', '-q', '--allow-empty', '-m', 'base']);
  await state.changes.summarize({ directory: repository, rootSessionID: 'ses_1', sessions: [] });
  await readGitObject(repository, own, 'HEAD^{tree}');
  const { createExecutionHostOwner } = await import('@devryan/harness-runtime/lib/execution-host-owner.js');
  const { executionArtifacts } = await import(new URL('lib/opencode/execution-artifacts.js', server));
  // The launcher is built for macOS only; elsewhere a program that answers as it does stands in for it.
  let { launcher } = executionArtifacts();
  if (!fs.existsSync(launcher)) {
    launcher = path.join(root, 'owner-keeper');
    fs.writeFileSync(launcher, `#!${process.execPath}\nprocess.stdout.write('owned\\n'); process.stdin.resume().on('end', () => process.exit(0));\n`, { mode: 0o700 });
  }
  const keeper = await createExecutionHostOwner({ directory: path.join(root, 'owners'), launcher });
  const tunnel = spawnCloudflared(['-e', 'setInterval(() => {}, 1000)'], {}, process.execPath);
  // What another process of this system user sees; macOS hides it for its own programs.
  const visible = (pid) => (process.platform === 'linux' ? fs.readFileSync(`/proc/${pid}/environ`, 'utf8')
    : spawnSync('/bin/ps', ['-E', '-ww', '-o', 'command=', '-p', String(pid)], { encoding: 'utf8', env: {} }).stdout);
  const shown = started.splice(0).map(({ pid, names, ...program }) => {
    const text = pid && alive(pid) ? visible(pid) : '';
    return { ...program, running: Boolean(pid && alive(pid)), looked: text.includes('made-up-plain-value'),
      secrets: Object.keys(secrets).filter((name) => names.includes(name) || text.includes(secrets[name])) };
  });
  tunnel.kill('SIGKILL');
  await keeper.close();
  await handle.stop();
  process.stdout.write(`RESULT ${JSON.stringify(shown)}\n`);
  process.exit(0);
}
// With `serve` nothing fails either: it starts once, says where, and serves until its input ends.
if (failure === 'serve') {
  const handle = await startBehindEdge(startWebUiServer, { host: '127.0.0.1', port: 0, deferOpenCodeStartup: true, attachSignals: false, uiPassword: process.env.DEVRYAN_UI_PASSWORD });
  process.stdout.write(`SERVING ${handle.getPort()}\n`);
  for await (const _ of process.stdin);
  await handle.stop();
  process.exit(0);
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
