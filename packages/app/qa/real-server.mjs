// The real server entry on the real native runtime, in a profile of its own
// with a loopback provider, for what a stand-in cannot show. Needs the native
// runtime (`bun scripts/build-native-runtime.mjs`) and the edge.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createQaHostLaunchEnvironment } from '../../../scripts/qa/launch-environment.mjs';
import { prepareRuntimeUiProfile } from '../../../scripts/qa/native-backend-ui-diagnostic.mjs';
import { cloneTree, createRunRoot, scratchParent } from '../../../scripts/qa/run-root.mjs';
import { EDGE } from './drive.mjs';

export const repository = fs.realpathSync(fileURLToPath(new URL('../../../', import.meta.url)));
export const pause = (ms) => new Promise((resolve) => { setTimeout(resolve, ms); });
export const ps = (...args) => execFileSync('/bin/ps', args, { encoding: 'utf8' }).trim();

/** `pid` and everything below it. */
export function family(pid) {
  const rows = ps('-axo', 'pid=,ppid=').split('\n').map((line) => line.trim().split(/\s+/).map(Number));
  const found = [pid];
  for (let at = 0; at < found.length; at += 1) found.push(...rows.filter(([, parent]) => parent === found[at]).map(([child]) => child));
  return found;
}
export const alive = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };

export const edgeOf = (app) => family(app.process.pid).find((pid) => ps('-ww', '-o', 'command=', '-p', String(pid)).startsWith(`${EDGE} serve`));

export function originOf(app) {
  const edge = edgeOf(app);
  const listening = execFileSync('/usr/sbin/lsof', ['-nP', '-a', '-p', String(edge), '-iTCP', '-sTCP:LISTEN', '-Fn'], { encoding: 'utf8' });
  return `http://127.0.0.1:${/^n127\.0\.0\.1:(\d+)$/m.exec(listening)[1]}`;
}

/** A request to the app's server as a local client of it makes one. */
export async function ask(app, path, method = 'GET', body) {
  const origin = originOf(app);
  const answer = await fetch(`${origin}${path}`, { method, headers: { 'content-type': 'application/json', origin, 'X-DevRyan-CSRF': '1' }, body: body && JSON.stringify(body) });
  const text = await answer.text();
  if (!answer.ok) throw new Error(`${method} ${path}: ${answer.status} ${text.slice(0, 300)}`);
  return text ? JSON.parse(text) : undefined;
}
export const makeSession = (app, workspace, title) => ask(app, `/api/session?directory=${encodeURIComponent(workspace)}`, 'POST', { title });

/** What `App.open` starts: the server of `env`, with Node's own arguments before its entry. */
export const server = (env, args = []) => ({ program: process.execPath, args: [...args, path.join(repository, 'packages/web/server/index.js')], env });

/** Runs `work({ root, workspace, env })` on a new profile and removes it. */
export async function withProfile(name, work, provider = {}) {
  const run = createRunRoot({ parent: scratchParent('qa'), prefix: `${name}-`, owner: name });
  let profile;
  let status = 'failed';
  try {
    const workspace = path.join(run.dir, 'workspace');
    fs.mkdirSync(workspace, { mode: 0o700 });
    execFileSync('git', ['init', '--quiet', workspace]);
    const cache = path.join(repository, '.cache', name);
    fs.mkdirSync(cache, { recursive: true, mode: 0o700 });
    const artifactRoot = run.own(path.join(cache, path.basename(run.dir)));
    cloneTree(path.join(repository, 'packages/web/runtime/darwin-arm64'), artifactRoot);
    profile = await prepareRuntimeUiProfile({ cell: { transport: 'runtime-fixture' }, runtimeRoot: path.join(run.dir, 'runtime'), workspace, targetGeneration: 2, artifactRoot,
      runScope: run.scope, fixtureResponder: () => ({ items: [{ type: 'textDelta', text: 'ok' }], reason: 'stop' }), ...provider });
    await work({ root: run.dir, workspace, env: createQaHostLaunchEnvironment(profile.env, { DEVRYAN_DIST_DIR: path.join(repository, 'packages/web/dist') }) });
    status = 'passed';
  } finally {
    await profile?.close?.();
    run.finish(status);
    for (const directory of [`.cache/${name}`, '.cache']) try { fs.rmdirSync(path.join(repository, directory)); } catch { /* not empty, or gone */ }
  }
}
