// Run by pty-environment.test.js, on Bun (bun-pty) and on Node (node-pty):
// opens terminals through the server's own runtime with a shell that writes
// down the environment it was started with.
//   <runtime> pty-environment.fixture.mjs <dir> [--no-isolation]
import { EventEmitter } from 'node:events';
import fs from 'node:fs';
import path from 'node:path';
import { createNativeEnvironmentIsolation } from './native-environment.js';
import { createTerminalRuntime } from './runtime.js';

const dir = process.argv[2];
const routes = new Map();
const route = (method) => (url, handler) => { routes.set(`${method} ${url}`, handler); };
const shell = path.join(dir, 'shell');
// One variable a line: none here has a line break in it.
fs.writeFileSync(shell, `#!/bin/sh\n/usr/bin/env > "${dir}/env.part" && mv "${dir}/env.part" "${dir}/env"\n`, { mode: 0o700 });
process.env.DEVRYAN_TERMINAL_SHELL = shell;

const runtime = createTerminalRuntime({ app: { get: route('GET'), post: route('POST'), delete: route('DELETE'), use() {} }, server: new EventEmitter(),
  express: { text: () => () => {} }, fs, path, uiAuthController: null, buildAugmentedPath: () => process.env.PATH, searchPathFor: () => null,
  isExecutable: (file) => file === shell, isRequestOriginAllowed: async () => true, rejectWebSocketUpgrade() {},
  ...(process.argv.includes('--no-isolation') ? { isolateNativeEnvironment: () => null } : {}),
  TERMINAL_INPUT_WS_HEARTBEAT_INTERVAL_MS: 30_000, TERMINAL_INPUT_WS_REBIND_WINDOW_MS: 1_000, TERMINAL_INPUT_WS_MAX_REBINDS_PER_WINDOW: 3 });

const open = async (url, params, principal) => {
  let answer = null;
  let status = 200;
  const res = { status(code) { status = code; return res; }, json(body) { answer = body; } };
  await routes.get(`POST ${url}`)({ params, principal, body: { cwd: dir, cols: 80, rows: 24 } }, res);
  if (status !== 200) return { status, error: answer.error };
  const file = path.join(dir, 'env');
  for (let tries = 0; !fs.existsSync(file); tries += 1) {
    if (tries > 400) throw new Error('the shell did not start');
    await new Promise((resolve) => { setTimeout(resolve, 25); });
  }
  const lines = fs.readFileSync(file, 'utf8').trimEnd().split('\n');
  fs.rmSync(file);
  return { sessionId: answer.sessionId, env: Object.fromEntries(lines.map((line) => [line.slice(0, line.indexOf('=')), line.slice(line.indexOf('=') + 1)])) };
};
const managed = { id: 'developer', scope: 'managed' };
const before = { ...process.env };
const first = await open('/api/terminal/create', {}, managed);
const again = await open('/api/terminal/:sessionId/restart', { sessionId: first.sessionId }, managed);
const owner = await open('/api/terminal/create', {}, undefined);
await runtime.shutdown();
// A new one checks that getenv answers, so the C environment is back.
const restored = !process.versions.bun || createNativeEnvironmentIsolation() !== null;
fs.writeFileSync(path.join(dir, 'report.json'), JSON.stringify({ managed: first, restarted: again, owner, server: before, unchanged: restored && JSON.stringify(before) === JSON.stringify({ ...process.env }) }));
process.exit(0);
