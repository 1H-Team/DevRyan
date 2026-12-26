// Measures the app against the real server and the real native runtime:
//   node packages/app/qa/measure.mjs [--runs 3] [--picture FILE] [--crowd]
// Needs the native runtime (`bun scripts/build-native-runtime.mjs`), the edge
// and the app built with `--release --features driver` (DEVRYAN_APP_BINARY).
// Each run has a new profile with a loopback provider, so it is a first start,
// followed by a second start on the same profile. One JSON line per start.
// With --crowd the second start has 2,000 sessions in 10 projects, written into
// the profile's own database, and is scrolled, searched and sent 200 events a
// second for a minute; so is a start that shows 30 projects of a stand-in
// server (crowd.mjs); its frames are timed when the app is also built with
// `--features rune/frame-profile`.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { App, frontPid, until } from './drive.mjs';
import { crowdServer, sendEvents } from './crowd.mjs';
import { alive, ask, edgeOf, family, makeSession, pause, ps, server, withProfile } from './real-server.mjs';

const option = (name) => { const at = process.argv.indexOf(name); return at < 0 ? undefined : process.argv[at + 1]; };
/** What the system charges the processes with, in MiB. */
const footprint = (pids) => pids.reduce((sum, pid) => {
  const [, amount, unit] = /phys_footprint: ([\d.]+) (KB|MB|GB)/.exec(execFileSync('/usr/bin/footprint', [String(pid)], { encoding: 'utf8' })) ?? [];
  return sum + Number(amount ?? NaN) * { KB: 1 / 1024, MB: 1, GB: 1024 }[unit ?? 'MB'];
}, 0);
const cpuSeconds = (pids) => pids.reduce((sum, pid) => {
  const [seconds, minutes, hours = 0] = ps('-o', 'time=', '-p', String(pid)).split(':').reverse().map(Number);
  return sum + seconds + minutes * 60 + hours * 3600;
}, 0);
// The real server does not start OpenCode for 20 projects or more, whose configurations are too large together for it.
const CROWD = { sessions: 2_000, projects: 30, startable: Number(option('--projects') ?? 10), perSecond: 200, seconds: 60 };

/** Fills the stopped server's database and settings: copies of the one session it has, in projects of their own. */
function fillCrowd(root) {
  const files = fs.readdirSync(root, { recursive: true }).map((file) => path.join(root, file));
  const bundle = files.find((file) => file.endsWith('bundles/candidate/descriptor.json'));
  const { launch } = JSON.parse(fs.readFileSync(bundle, 'utf8'));
  const database = new DatabaseSync(launch.opencodeDatabasePath);
  const [row] = database.prepare('SELECT * FROM session_v2 LIMIT 1').all();
  const columns = Object.keys(row);
  const insert = database.prepare(`INSERT INTO session_v2 (${columns.map((name) => `"${name}"`).join(',')}) VALUES (${columns.map(() => '?').join(',')})`);
  const projects = Array.from({ length: CROWD.startable }, (_, index) => ({ id: `crowd-${index}`, path: path.join(root, 'crowd', `project-${index}`) }));
  projects.forEach(({ path: directory }) => fs.mkdirSync(directory, { recursive: true }));
  database.exec('BEGIN');
  for (let index = 0; index < CROWD.sessions; index += 1) {
    const own = { id: `${row.id.slice(0, -5)}${String(index).padStart(5, '0')}`, slug: `crowd-${index}`, directory: projects[index % CROWD.startable].path,
      title: `Session ${index} about ${['parsers', 'the build', 'a flaky test', 'colours'][index % 4]}`, time_created: row.time_created - index * 60_000, time_updated: row.time_updated - index * 60_000 };
    insert.run(...columns.map((name) => own[name] ?? row[name]));
  }
  database.prepare('DELETE FROM session_v2 WHERE id = ?').run(row.id);
  database.exec('COMMIT');
  database.close();
  const file = path.join(launch.webDataDirectory, 'settings.json');
  fs.writeFileSync(file, JSON.stringify({ ...JSON.parse(fs.readFileSync(file, 'utf8')), projects, activeProjectId: projects[0].id, lastDirectory: projects[0].path }));
}

const share = (values, part) => Number((values.toSorted((a, b) => a - b)[Math.min(values.length - 1, Math.floor(values.length * part))] ?? NaN).toFixed(2));

/** Scrolls, types, and holds the event rate; what each cost. */
async function workCrowd(app, log, listed, send) {
  const lines = () => (fs.existsSync(log) ? fs.readFileSync(log, 'utf8').split('\n').filter(Boolean).map((line) => JSON.parse(line)) : []);
  // Each frame's work on the window's thread: everything but the wait for the screen's next drawable.
  const frames = async (work) => {
    const from = lines().length;
    await work();
    const cost = lines().slice(from).map((line) => (line.total - line.acquire + line.input + line.wake) / 1e6);
    return { frames: cost.length, p50: share(cost, 0.5), p95: share(cost, 0.95), worst: share(cost, 1) };
  };
  const input = (events) => app.inspector.call('input', { events, paced: true, timeout: 30 });
  const wheel = (dy) => Array.from({ length: 240 }, (_, index) => ({ t: index / 60, type: 'wheel', key: 'sessions', dy }));
  const scroll = await frames(async () => { await input(wheel(-60)); await input(wheel(60)); });
  await app.press('session-search');
  const typing = await frames(async () => {
    for (let round = 0; round < 5; round += 1) {
      await input([...'flaky test'].map((text, index) => ({ t: index / 10, type: 'type', text })));
      await input(Array.from({ length: 10 }, (_, index) => ({ t: index / 10, type: 'key', name: 'Backspace' })));
    }
  });
  // The last event is about the first session in view.
  const first = listed.find((session) => session.directory.endsWith('/project-0'));
  const sessions = [...listed.filter((session) => session !== first).slice(0, 39), first];
  const [cpu, title] = [cpuSeconds([app.process.pid]), 'The last of the events'];
  let sent;
  const events = await frames(async () => { sent = await send({ ...CROWD, sessions, title }); });
  const cpuPercent = Number(((cpuSeconds([app.process.pid]) - cpu) / (sent.ms / 1000) * 100).toFixed(1));
  await app.sees(title, 10_000);
  const appMiBAfter = Math.round(footprint([app.process.pid]));
  return { scroll, typing, events: { ...sent, ...events, cpuPercent }, appMiBAfter, first: first.title, last: title };
}

async function workRealCrowd(app, root, log) {
  const listed = await ask(app, '/api/experimental/session?archived=true&limit=200');
  const { first, last, ...result } = await workCrowd(app, log, listed, async (wanted) => {
    fs.writeFileSync(path.join(root, 'pump.new'), JSON.stringify(wanted));
    fs.renameSync(path.join(root, 'pump.new'), path.join(root, 'pump.json'));
    await until('the events', () => fs.existsSync(path.join(root, 'pump.done')), 120_000);
    return JSON.parse(fs.readFileSync(path.join(root, 'pump.done'), 'utf8'));
  });
  // What those events said is nowhere on disk: after a restart the list is what the server has.
  const killed = Date.now();
  process.kill(edgeOf(app), 'SIGKILL');
  await until('the server\'s own title', async () => {
    const words = await app.words();
    return words.some((text) => text.includes(first)) && !words.some((text) => text.includes(last));
  }, 180_000);
  return { ...result, restartedMs: Date.now() - killed };
}

/** The whole crowd, from a stand-in for another machine's server: no OpenCode, no edge. */
async function remoteCrowd(label) {
  const [root, remote] = [fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'dra-qa-'))), await crowdServer(CROWD.sessions, CROWD.projects)];
  const [data, log] = [path.join(root, '.config/devryan'), path.join(root, 'frames.jsonl')];
  fs.mkdirSync(data, { recursive: true, mode: 0o700 });
  fs.writeFileSync(path.join(data, 'settings.json'), JSON.stringify({ desktopDefaultHostId: 'crowd', desktopHosts: [{ id: 'crowd', label: 'Crowd', url: remote.url }] }));
  const app = await App.open({ env: { RUNE_FRAME_LOG: log } }, { root });
  try {
    await until('the sessions', () => app.milestones.sessions, 30_000);
    await app.sees('project-0', 5_000);
    const { first: _first, last: _last, ...result } = await workCrowd(app, log, remote.sessions.slice(0, 200), (wanted) => sendEvents(wanted, remote.publish));
    console.log(JSON.stringify({ start: label, listAfterSignInMs: app.milestones.sessions[0] - remote.signedIn, ...result }));
  } finally {
    await app.end();
    await remote.end();
  }
}

async function start(label, root, env, { picture, shows, then, work, args = [] }) {
  const app = await App.open(server(env, args), { root, keep: true });
  let pids = [];
  try {
    await until('the sessions', () => app.milestones.sessions, 180_000)
      .catch(async (error) => { throw new Error(`${error.message}; the window has ${JSON.stringify(await app.words())}, reached ${Object.keys(app.milestones)}`, { cause: error }); });
    await app.sees(shows, 5_000);
    if (picture) await app.picture(path.resolve(picture));
    const focus = frontPid() === app.process.pid;
    await pause(15_000);
    pids = family(app.process.pid);
    const before = [cpuSeconds([app.process.pid]), cpuSeconds(pids)];
    await pause(20_000);
    const cpu = [cpuSeconds([app.process.pid]), cpuSeconds(pids)].map((after, at) => Number(((after - before[at]) / 20 * 100).toFixed(2)));
    const ms = (name) => app.milestones[name] && app.milestones[name][0] - app.started;
    const result = { start: label, firstFrameMs: ms('first-frame'), signedInMs: ms('signed-in'), openCodeMs: ms('opencode-ready'), sessionsMs: ms('sessions'), shown: shows, tookFocus: focus,
      appMiB: Math.round(footprint([app.process.pid])), treeMiB: Math.round(footprint(pids)), processes: pids.length, idleCpuPercentApp: cpu[0], idleCpuPercentTree: cpu[1] };
    Object.assign(result, await work?.(app));
    await then?.(app);
    pids = family(app.process.pid);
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
  if (process.argv.includes('--crowd')) await remoteCrowd(`${index} remote crowd`);
  await withProfile('app-measure', async ({ root, workspace, env }) => {
    const last = { picture: index === 1 ? option('--picture') : undefined };
    const make = (count) => async (app) => { for (let at = 1; at <= count; at += 1) await makeSession(app, workspace, `Session ${at}`); };
    const crowd = process.argv.includes('--crowd');
    await start(`${index} first`, root, env, { shows: 'No chats', then: make(crowd ? 1 : 3) });
    if (!crowd) return start(`${index} second`, root, env, { ...last, shows: 'Session 3' });
    fillCrowd(root);
    const log = path.join(root, 'frames.jsonl');
    return start(`${index} crowd`, root, { ...env, RUNE_FRAME_LOG: log }, { ...last, shows: 'project-0', work: (app) => workRealCrowd(app, root, log),
      args: ['--import', new URL(`event-pump.mjs?${encodeURIComponent(root)}`, import.meta.url).href] });
  });
}
