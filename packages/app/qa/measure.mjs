// Measures the app against the real server and the real native runtime:
//   node packages/app/qa/measure.mjs [--runs 3] [--picture FILE.png]
// Needs the native runtime (`bun scripts/build-native-runtime.mjs`), the edge
// and the app built with `--release --features driver` (DEVRYAN_APP_BINARY).
// Each run has a new profile with a loopback provider, so it is a first start,
// followed by a second start on the same profile. One JSON line per start.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createQaHostLaunchEnvironment } from '../../../scripts/qa/launch-environment.mjs';
import { prepareRuntimeUiProfile } from '../../../scripts/qa/native-backend-ui-diagnostic.mjs';
import { cloneTree, createRunRoot, scratchParent } from '../../../scripts/qa/run-root.mjs';
import { App, EDGE, frontPid, until } from './drive.mjs';

const repository = fs.realpathSync(fileURLToPath(new URL('../../../', import.meta.url)));
const option = (name) => { const at = process.argv.indexOf(name); return at < 0 ? undefined : process.argv[at + 1]; };
const pause = (ms) => new Promise((resolve) => { setTimeout(resolve, ms); });
const ps = (...args) => execFileSync('/bin/ps', args, { encoding: 'utf8' }).trim();

/** `pid` and everything below it. */
function family(pid) {
  const rows = ps('-axo', 'pid=,ppid=').split('\n').map((line) => line.trim().split(/\s+/).map(Number));
  const found = [pid];
  for (let at = 0; at < found.length; at += 1) found.push(...rows.filter(([, parent]) => parent === found[at]).map(([child]) => child));
  return found;
}
/** What the system charges the processes with, in MiB. */
const footprint = (pids) => pids.reduce((sum, pid) => {
  const [, amount, unit] = /phys_footprint: ([\d.]+) (KB|MB|GB)/.exec(execFileSync('/usr/bin/footprint', [String(pid)], { encoding: 'utf8' })) ?? [];
  return sum + Number(amount ?? NaN) * { KB: 1 / 1024, MB: 1, GB: 1024 }[unit ?? 'MB'];
}, 0);
const cpuSeconds = (pids) => pids.reduce((sum, pid) => {
  const [seconds, minutes, hours = 0] = ps('-o', 'time=', '-p', String(pid)).split(':').reverse().map(Number);
  return sum + seconds + minutes * 60 + hours * 3600;
}, 0);
const alive = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };

/** Makes `count` sessions as a local client of this server does, for the next start to count. */
async function makeSessions(app, workspace, count) {
  const edge = family(app.process.pid).find((pid) => ps('-ww', '-o', 'command=', '-p', String(pid)).startsWith(`${EDGE} serve`));
  const listening = execFileSync('/usr/sbin/lsof', ['-nP', '-a', '-p', String(edge), '-iTCP', '-sTCP:LISTEN', '-Fn'], { encoding: 'utf8' });
  const origin = `http://127.0.0.1:${/^n127\.0\.0\.1:(\d+)$/m.exec(listening)[1]}`;
  for (let index = 1; index <= count; index += 1) {
    const answer = await fetch(`${origin}/api/session?directory=${encodeURIComponent(workspace)}`, {
      method: 'POST', headers: { 'content-type': 'application/json', origin, 'X-DevRyan-CSRF': '1' }, body: JSON.stringify({ title: `Session ${index}` }) });
    if (!answer.ok) throw new Error(`the server made no session: ${answer.status} ${(await answer.text()).slice(0, 300)}`);
  }
}

async function start(label, root, env, { picture, shows, then }) {
  const app = await App.open({ program: process.execPath, args: [path.join(repository, 'packages/web/server/index.js')], env }, { root, keep: true });
  let pids = [];
  try {
    await until('the sessions', () => app.milestones.sessions, 180_000);
    await app.sees(shows, 5_000);
    if (picture) await app.picture(path.resolve(picture));
    const focus = frontPid() === app.process.pid;
    await pause(15_000);
    pids = family(app.process.pid);
    const before = [cpuSeconds([app.process.pid]), cpuSeconds(pids)];
    await pause(20_000);
    const cpu = [cpuSeconds([app.process.pid]), cpuSeconds(pids)].map((after, at) => Number(((after - before[at]) / 20 * 100).toFixed(2)));
    const ms = (name) => app.milestones[name][0] - app.started;
    const result = { start: label, firstFrameMs: ms('first-frame'), signedInMs: ms('signed-in'), sessionsMs: ms('sessions'), shown: shows, tookFocus: focus,
      appMiB: Math.round(footprint([app.process.pid])), treeMiB: Math.round(footprint(pids)), processes: pids.length, idleCpuPercentApp: cpu[0], idleCpuPercentTree: cpu[1] };
    await then?.(app);
    const stopping = Date.now();
    app.process.kill('SIGTERM');
    const ended = await app.exit();
    await until('the end of every process', () => !pids.some(alive), 60_000);
    console.log(JSON.stringify({ ...result, exit: ended.code, quitMs: Date.now() - stopping }));
  } catch (error) {
    throw new Error(`${error.message}\n${app.log.slice(-4000)}`, { cause: error });
  } finally {
    await app.end();
    for (const pid of pids.filter(alive)) process.kill(pid, 'SIGKILL');
  }
}

for (let index = 1; index <= Number(option('--runs') ?? 3); index += 1) {
  const run = createRunRoot({ parent: scratchParent('qa'), prefix: 'app-measure-', owner: 'app-measure' });
  let profile;
  let status = 'failed';
  try {
    const workspace = path.join(run.dir, 'workspace');
    fs.mkdirSync(workspace, { mode: 0o700 });
    execFileSync('git', ['init', '--quiet', workspace]);
    const cache = path.join(repository, '.cache', 'app-measure');
    fs.mkdirSync(cache, { recursive: true, mode: 0o700 });
    const artifactRoot = run.own(path.join(cache, path.basename(run.dir)));
    cloneTree(path.join(repository, 'packages/web/runtime/darwin-arm64'), artifactRoot);
    profile = await prepareRuntimeUiProfile({ cell: { transport: 'runtime-fixture' }, runtimeRoot: path.join(run.dir, 'runtime'), workspace, targetGeneration: 2, artifactRoot,
      runScope: run.scope, fixtureResponder: () => ({ items: [{ type: 'textDelta', text: 'ok' }], reason: 'stop' }) });
    const env = createQaHostLaunchEnvironment(profile.env, { DEVRYAN_DIST_DIR: path.join(repository, 'packages/web/dist') });
    await start(`${index} first`, run.dir, env, { shows: '0 sessions', then: (app) => makeSessions(app, workspace, 3) });
    await start(`${index} second`, run.dir, env, { shows: '3 sessions', picture: index === 1 ? option('--picture') : undefined });
    status = 'passed';
  } finally {
    await profile?.close?.();
    run.finish(status);
    for (const directory of ['.cache/app-measure', '.cache']) try { fs.rmdirSync(path.join(repository, directory)); } catch { /* not empty, or gone */ }
  }
}
