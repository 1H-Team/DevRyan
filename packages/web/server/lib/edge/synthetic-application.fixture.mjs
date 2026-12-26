// Test support: what the server's real application.js needs to start without a
// native build: a synthetic runtime bundle in a directory of the test's own,
// and the owners that need a signed controller replaced or watched.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { registerHooks } from 'node:module';
import path from 'node:path';

export const server = new URL('../../', import.meta.url);

const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const save = (file, bytes) => { fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 }); fs.writeFileSync(file, bytes, { mode: 0o600 }); };

/**
 * Writes the bundle under `root`; `state.loadBundle` then answers
 * `loadNativeRuntimeBundle` for it. Returns its control root and data folder.
 * With `existing`, the bundle an earlier process wrote there is left as it is.
 */
export function writeBundle(root, state, { existing = false } = {}) {
  const write = existing ? () => {} : save;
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
export const application = new URL('application.js', server).href;
const wrapped = new Map([
  [new URL('lib/opencode/runtime-host/native-runtime-owner.js', server).href, (real) => `
    import * as real from ${real};
    export * from ${real};
    const state = globalThis.__heldApplication;
    export const createRuntimeBundleVerifier = () => async () => ({});
    export const loadNativeRuntimeBundle = (options) => state.loadBundle(options);
    export const createNativeRuntimeOwner = (options) => {
      const owner = real.createNativeRuntimeOwner(options);
      return Object.create(owner, { start: { value: (...args) => { state.onNativeStart?.(); return state.holdNativeStart ? new Promise(() => {}) : owner.start(...args); } }, close: { value: async () => {
        state.closes += 1;
        if (state.refuseCloses > 0) { state.refuseCloses -= 1; throw Object.assign(new Error('refused'), { code: 'bundle_execution_unsettled' }); }
        await state.onClose?.();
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
/** Loads application.js with those owners wrapped: what they do is counted in, and steered by, `state`. */
export function watchApplication(state) {
  globalThis.__heldApplication = state;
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
}
