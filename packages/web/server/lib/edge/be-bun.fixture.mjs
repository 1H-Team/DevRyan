// Run by be-bun.test.js with BUN_BE_BUN=1, on Bun and on Node, as an app starts
// the server on the bundled controller: loads the server's first module, then
// starts each kind of process the server starts, through the server's own code,
// with a program that writes down the environment it got.
//   <runtime> be-bun.fixture.mjs <dir>
import '../../be-bun.js';
import { execFile } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { EventEmitter } from 'node:events';
import fs from 'node:fs';
import path from 'node:path';

const dir = process.argv[2];
// And what the edge set for this process, which readEdgeChild takes out before it reads the secrets.
const { readEdgeChild } = await import('./child.js');
let refused = null;
try { readEdgeChild({ env: process.env, read: () => '' }); } catch (error) { refused = error.code; }
if (refused !== 'edge_secrets_malformed') throw new Error(`readEdgeChild: ${refused}`);
const dump = (name) => {
  const file = path.join(dir, name);
  fs.writeFileSync(file, `#!/bin/sh\n/usr/bin/env > "${file}.part" && mv "${file}.part" "${file}.env"\n`, { mode: 0o700 });
  return file;
};
const written = async (name) => {
  for (let tries = 0; tries < 400; tries += 1) {
    if (fs.existsSync(path.join(dir, `${name}.env`))) return;
    await new Promise((resolve) => { setTimeout(resolve, 25); });
  }
  throw new Error(`${name} was not started`);
};

const { createNativeControllerProcess } = await import('../opencode/runtime-host/native-process.js');
const hash = 'a'.repeat(64);
const globals = Object.fromEntries(['home', 'data', 'config', 'state', 'cache', 'bin', 'log', 'repos', 'tmp'].map((name) => [name, path.join(dir, 'global', name)]));
await createNativeControllerProcess({ binary: dump('host'), cwd: dir, environment: { PATH: process.env.PATH }, timeoutMs: 10_000, boot: {
  protocol: 1, type: 'boot', bundleID: 'fixture', instanceID: randomUUID(), buildId: hash, manifestSha256: hash, databasePath: path.join(dir, 'opencode.db'),
  globals, directory: dir, locations: [{ directory: dir, readRoots: [dir], protectedRoots: [] }], bridge: { url: 'http://127.0.0.1:1', token: 'c'.repeat(64) }, httpToken: 'd'.repeat(64),
  configuration: {}, reviewedPlugins: [], migrationEvidence: { path: path.join(dir, 'migration.json'), sha256: hash }, catalogRequirements: { agents: [], plugins: [], tools: [], models: [] },
} }).catch((error) => { if (!fs.existsSync(path.join(dir, 'host.env'))) throw error; });
await written('host');

const { startNativeLedgerProcess } = await import('@devryan/harness-runtime/lib/native-ledger-owner.js');
await startNativeLedgerProcess({ binary: dump('ledger'), workerData: {}, build: 'fixture', methods: [], onMessage() {}, onExit() {} });
await written('ledger');

const { createCursorSdkRuntime } = await import('@devryan/cursor-sdk-runtime');
const cursor = createCursorSdkRuntime({ storageDir: path.join(dir, 'cursor-storage'), nodeBinary: dump('cursor'), useNodeWorkerForPrompts: true, resolveApiKey: () => 'fixture',
  logger: {}, loadSdk: async () => { throw new Error('offline'); } });
void cursor.generateTitle({ text: 'title', directory: dir }).catch(() => {});
await written('cursor');

const { buildGitEnv } = await import('../git/service.js');
const env = await buildGitEnv(dir);
await new Promise((resolve, reject) => { execFile(dump('git'), { env }, (error) => { if (error) reject(error); else resolve(); }); });
await written('git');

const { createTerminalRuntime } = await import('../terminal/runtime.js');
process.env.DEVRYAN_TERMINAL_SHELL = dump('terminal');
const routes = new Map();
const route = (method) => (url, handler) => { routes.set(`${method} ${url}`, handler); };
const terminals = createTerminalRuntime({ app: { get: route('GET'), post: route('POST'), delete: route('DELETE'), use() {} }, server: new EventEmitter(),
  express: { text: () => () => {} }, fs, path, uiAuthController: null, buildAugmentedPath: () => process.env.PATH, searchPathFor: () => null,
  isExecutable: (file) => file === process.env.DEVRYAN_TERMINAL_SHELL, isRequestOriginAllowed: async () => true, rejectWebSocketUpgrade() {},
  TERMINAL_INPUT_WS_HEARTBEAT_INTERVAL_MS: 30_000, TERMINAL_INPUT_WS_REBIND_WINDOW_MS: 1_000, TERMINAL_INPUT_WS_MAX_REBINDS_PER_WINDOW: 3 });
let failed = null;
const res = { status() { return res; }, json(body) { failed = body.error ?? null; } };
await routes.get('POST /api/terminal/create')({ body: { cwd: dir, cols: 80, rows: 24 } }, res);
if (failed) throw new Error(failed);
await written('terminal');
await terminals.shutdown();
fs.writeFileSync(path.join(dir, 'done'), '');
process.exit(0);
