#!/usr/bin/env node
// The local half of E3-x: the shipped updater's functions (byte-identical in v2.0.14 and here) run on a real test DMG,
// and its installer, as a process of its own, hands over to the UNPACKAGED test programs. No app bundle is started,
// nothing is registered with Launch Services, and everything lives in one scratch folder that is removed at the end.
//
//   node rehearse.mjs --binary <e3x-app> --guard <e3x-guard> --installed 2.0.14 --out <report.json> [--case <name>] [--window]
//
// Without --window the app says it has drawn and opens nothing; with it, its window opens behind the others.
// Substituted: the downloaded file is copied, not fetched; the installed app is a stand-in with the same shape; what
// stand-in-installer.mjs says; the limits (installer 120 s, first frame 60 s, settling 5 s) are 8 s, 4 s and 1.5 s.
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { execFile, spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { parseArgs, promisify } from 'node:util';
import { createMacDmgInstaller } from '../../packages/electron/desktop-updater-macos.mjs';
import { readUpdateIntent } from '../../packages/electron/desktop-update-install.mjs';
import { verifyUpdateCandidateArtifacts } from '../../packages/web/server/lib/opencode/runtime-host/native-artifacts.js';
import { buildBundle, buildDmg, sourcesFromRepository } from './bundle.mjs';
import { SCENARIOS, TEST_VERSION, describeStart, expectedEnd } from './plan.mjs';

const { values } = parseArgs({ options: { binary: { type: 'string' }, guard: { type: 'string' }, installed: { type: 'string' }, out: { type: 'string' }, case: { type: 'string', multiple: true }, window: { type: 'boolean' } } });
if (![values.binary, values.guard, values.out].every(value => value && path.isAbsolute(value)) || !/^\d+\.\d+\.\d+$/.test(values.installed ?? '')) throw new Error('--binary, --guard, --installed and --out are needed');
const exec = promisify(execFile), here = path.dirname(fileURLToPath(import.meta.url));
const startupTimeoutMs = 8_000, frameLimitMs = 4_000, settleMs = 1_500;
const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'e3x-rehearsal-')));
const report = { installed: values.installed, startupTimeoutMs, frameLimitMs, settleMs, cases: {} };
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const exists = file => fs.lstat(file).then(() => true, () => false);
const rows = async file => (await fs.readFile(file, 'utf8').catch(() => '')).split('\n').filter(Boolean).map(line => JSON.parse(line));
const until = async (what, limit, probe, every = 50) => { for (const end = Date.now() + limit; ;) { const value = await probe(); if (value) return value; if (Date.now() > end) throw new Error(`${what} did not come`); await pause(every); } };
/** Every process of this rehearsal's folder, by what is on its command line. */
const running = async folder => (await exec('/bin/ps', ['-axww', '-o', 'pid=,command='])).stdout.split('\n').map(line => /^\s*(\d+)\s+(.*)$/.exec(line))
  .filter(row => row?.[2].includes(folder) && Number(row[1]) !== process.pid).map(row => ({ pid: Number(row[1]), command: row[2] }));

async function rehearse(scenario) {
  const plan = SCENARIOS[scenario] ?? SCENARIOS.accept;
  const home = path.join(root, scenario), applications = path.join(home, 'Applications'), userData = path.join(home, 'electron-profile');
  const cache = path.join(userData, 'updates'), target = path.join(applications, 'DevRyan.app'), intentPath = path.join(cache, 'install-intent.json');
  await fs.mkdir(applications, { recursive: true }); await fs.mkdir(cache, { recursive: true, mode: 0o700 });
  await fs.writeFile(path.join(userData, 'e3x-disposable'), '');
  if (!values.window) await fs.writeFile(path.join(userData, 'e3x-no-window'), '');
  const build = (version, name, out) => buildBundle({ binary: values.binary, guard: values.guard, version, scenario: name, out, sources: sourcesFromRepository() });
  const program = plan.guardian ? values.guard : values.binary;
  const environment = { PATH: `${path.dirname(process.execPath)}:/usr/bin:/bin`, HOME: home, DEVRYAN_ELECTRON_USER_DATA_DIR: userData, E3X_APP: values.binary,
    E3X_INSTALLER: path.join(here, 'stand-in-installer.mjs'), E3X_FRAME_LIMIT_MS: String(frameLimitMs), E3X_SETTLE_MS: String(settleMs), E3X_TOO_LATE_MS: '7000' };
  await fs.writeFile(path.join(home, 'stand-in.json'), JSON.stringify({ roots: [applications], startupTimeoutMs, program, newVersion: TEST_VERSION }));
  const events = () => rows(path.join(userData, 'e3x-app.jsonl')), installerEvents = () => rows(path.join(home, 'installer.jsonl'));
  const openApp = () => { const child = spawn(program, ['--target', target], { env: environment, detached: true, stdio: 'ignore' }); return new Promise(resolve => child.once('exit', (code, signal) => resolve(signal ?? code))); };
  const stopApps = async () => { for (const signal of ['SIGTERM', 'SIGKILL']) { for (const { pid } of await running(target)) { try { process.kill(pid, signal); } catch { /* gone */ } } await pause(300); } };

  if (scenario === 'normal') { // no update at all
    await build(TEST_VERSION, 'accept', applications);
    const exits = [], first = openApp().then(code => exits.push(code));
    await until('the first app', 5_000, async () => (await events()).some(row => row.event === 'window-skipped'));
    const at = Date.now(), second = await openApp(), secondMs = Date.now() - at, apps = await running(target), log = await events();
    await stopApps(); await first;
    const third = openApp();
    const again = await until('a start after a kill', 5_000, async () => (await events()).filter(row => row.event === 'window-skipped').length === 2);
    await stopApps(); await third;
    const result = { launcherUs: log.find(row => row.event === 'become-app').detail.afterUs, samePid: new Set(log.filter(row => ['become-app', 'start'].includes(row.event)).map(row => row.pid)).size === 1,
      second: { code: second, ms: secondMs, processes: apps.length }, startsAfterKill: again, filesLeft: (await fs.readdir(userData)).sort() };
    return { ...result, asExpected: result.samePid && second === 0 && apps.length === 1 };
  }

  await build(values.installed, 'control-accept', applications);
  const built = await buildDmg({ app: await build(TEST_VERSION, scenario, path.join(home, 'build')), version: TEST_VERSION, out: path.join(home, 'build') });
  const file = path.join(cache, path.basename(built.dmg));
  await fs.rename(built.dmg, file); await fs.chmod(file, 0o600);
  const shipped = extra => createMacDmgInstaller({ installedBundle: target, currentVersion: values.installed, cacheDirectory: cache, roots: [applications], verifyNativeArtifacts: verifyUpdateCandidateArtifacts, ...extra });
  const { nonce } = await shipped().prepare({ file, update: { version: TEST_VERSION, sha256: built.sha256, size: built.size } });
  // launchPrepared puts the installer's program there; the guard checks its hash before it resumes it.
  await fs.mkdir(path.join(cache, `installer-${nonce}`), { mode: 0o700 });
  await fs.copyFile(path.join(here, '../../packages/electron/desktop-update-install.mjs'), path.join(cache, `installer-${nonce}/desktop-update-install.mjs`));

  const phases = [], began = Date.now();
  const watch = setInterval(() => { void readUpdateIntent(intentPath, [applications]).then(({ phase }) => { if (phase !== phases.at(-1)?.phase) phases.push({ ms: Date.now() - began, phase }); }, () => {}); }, 50);
  const installer = spawn(environment.E3X_INSTALLER, ['--devryan-install-intent', intentPath], { env: environment, stdio: ['ignore', 'ignore', 'inherit'] });
  const ended = new Promise(resolve => installer.once('exit', resolve));
  if (plan.freeze) {
    await until(plan.freeze, 15_000, async () => (await events()).some(row => plan.freeze === 'app-start' ? row.who === 'app' : row.event === plan.freeze), 10);
    process.kill(installer.pid, 'SIGSTOP');
    const all = [installer.pid, ...(await running(target)).map(row => row.pid)];
    for (const pid of all) process.kill(pid, 'SIGSTOP');
    await pause(startupTimeoutMs + 2_000);
    for (const pid of all) process.kill(pid, 'SIGCONT');
  }
  if (plan.reopen === 'early') { await until('the kill', 15_000, async () => (await events()).some(row => row.event === 'killed')); await pause(1_000); void openApp(); }
  await ended;
  const receipt = path.join(cache, `install-${nonce}.json`);
  const last = async () => JSON.parse(await fs.readFile(await exists(intentPath) ? intentPath : receipt, 'utf8'));
  const result = { phase: (await last()).phase, errorCode: (await last()).errorCode ?? null, installed: await version(target) };
  const end = expectedEnd(scenario, result.phase);
  if (plan.guardian && end.installed === 'new' && plan.reopen !== 'stuck') await until('the clean-up', 15_000, async () => !await exists(intentPath)).catch(() => {});
  result.asked = (await installerEvents()).filter(row => row.event === 'launch').map(row => row.version);
  await pause(300);
  result.left = { processes: (await running(target)).length, intent: await exists(intentPath), stage: (await fs.readdir(applications)).filter(name => name.startsWith('.DevRyan')).length };

  // What a start of the old version does with what is on disk: main.mjs calls these two in this order.
  const startOld = async attempt => {
    const old = shipped({ trashItem: item => fs.rm(item, { recursive: true }) });
    let begin = 'ok', accept = null;
    try { await old.beginStartup(attempt); } catch (error) { begin = error.code ?? error.message; }
    if (begin === 'ok') { accept = 'ok'; try { await old.acceptStartup(); } catch (error) { accept = error.code ?? error.message; } }
    return { begin, accept, means: describeStart({ begin, accept }) };
  };
  if (plan.reopen === 'stuck') {
    const code = await openApp();
    await until('the old version', 30_000, async () => (await installerEvents()).filter(row => row.event === 'ended').length === 2);
    result.reopened = { code, phase: (await last()).phase, installed: await version(target), asked: (await installerEvents()).filter(row => row.event === 'launch').map(row => row.version).at(-1), start: await startOld(nonce), processes: (await running(target)).length };
  } else {
    await stopApps();
    // The old version is put in place of whatever is there, as dragging it from its DMG does; after a rollback it is there.
    if (result.installed !== values.installed) { await fs.rm(target, { recursive: true }); await fs.rename(await build(values.installed, 'control-accept', path.join(home, 'back')), target); }
    result.wayBack = await startOld(result.installed === values.installed ? nonce : undefined);
  }
  clearInterval(watch);
  result.phases = phases;
  result.program = (await events()).map(({ at, who, event, detail }) => ({ ms: at - began, who, event, ...(typeof detail === 'string' ? { detail } : {}) })).filter(row => row.event !== 'update');
  result.asExpected = result.phase === end.phase && result.installed === (end.installed === 'new' ? TEST_VERSION : values.installed)
    && (plan.reopen === 'stuck' ? result.reopened.installed === values.installed && result.reopened.start.means === 'starts' && result.reopened.asked === values.installed && result.reopened.processes === 0 : result.wayBack.means === end.wayBack)
    && (!plan.guardian || end.wayBack !== 'starts' || end.installed !== 'new' || !result.left.intent && !result.left.stage && result.left.processes === 1)
    && (!plan.guardian || end.phase !== 'rolled-back' || result.left.processes === 0 && result.asked.at(-1) === values.installed);
  return result;
}
const version = async app => JSON.parse(await fs.readFile(path.join(app, 'Contents/Resources/e3x.json'), 'utf8')).version;

try {
  for (const scenario of values.case ?? ['normal', ...Object.keys(SCENARIOS)]) {
    const started = Date.now();
    try { report.cases[scenario] = await rehearse(scenario); } catch (error) { report.cases[scenario] = { error: String(error.stack ?? error), log: await rows(path.join(root, scenario, 'electron-profile/e3x-app.jsonl')) }; }
    console.log(JSON.stringify({ case: scenario, seconds: Math.round((Date.now() - started) / 1000), ...report.cases[scenario] }));
    for (const { pid } of await running(path.join(root, scenario))) { try { process.kill(pid, 'SIGCONT'); process.kill(pid, 'SIGKILL'); } catch { /* gone */ } }
    await fs.rm(path.join(root, scenario), { recursive: true, force: true });
  }
  report.passed = Object.values(report.cases).every(row => row.asExpected === true);
} finally {
  for (const { pid } of await running(root)) { try { process.kill(pid, 'SIGKILL'); } catch { /* gone */ } }
  await fs.rm(root, { recursive: true, force: true });
  await fs.writeFile(values.out, `${JSON.stringify(report, null, 2)}\n`);
}
process.exitCode = report.passed ? 0 : 1;
