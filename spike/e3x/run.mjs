#!/usr/bin/env node
// E3-x on a disposable Mac: the public DevRyan, installed in /Applications and unchanged, updates to the test app.
//
//   node run.mjs --binary <e3x-app> --guard <e3x-guard> --group <name in run.json> --report <absolute folder>
//
// It installs, starts and replaces /Applications/DevRyan.app, so it refuses to run anywhere but on a GitHub-hosted
// runner without a DevRyan. The feed is redirected as the release's upgrade lane does it: inside the running process,
// through its inspector (scripts/qa/release-updater-fixture.mjs). The installed files are not touched.
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { execFile } from 'node:child_process';
import { promisify, parseArgs } from 'node:util';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { releaseAssetDownloadUrl, releaseAssetName } from '../../packages/electron/release-assets.mjs';
import { processStart, readUpdateIntent } from '../../packages/electron/desktop-update-install.mjs';
import { CdpConnection, evaluate } from '../../scripts/qa/cdp.mjs';
import { qaPackagedAppEnvironment } from '../../scripts/qa/launch-environment.mjs';
import { withMountedDmg } from '../../scripts/qa/mounted-dmg.mjs';
import { reservePort, startOwnedProcess } from '../../scripts/qa/process.mjs';
import { closeInspectorSessions, electronLogFiles, observeInstalledDownload, observeInstalledRestart, prepareFixtureInspector, relaunchDiagnostics, setQaLaunchEnvironment } from '../../scripts/qa/release-visual-qa.mjs';
import { createUpdaterFixture } from '../../scripts/qa/release-updater-fixture.mjs';
import { buildBundle, buildDmg, sourcesFromApp } from './bundle.mjs';
import { RUNS, SCENARIOS, TEST_VERSION, describeStart, differences, margin, scenarioOf } from './plan.mjs';

const exec = promisify(execFile);
const here = path.dirname(fileURLToPath(import.meta.url));
const APP = '/Applications/DevRyan.app', PROGRAM = `${APP}/Contents/MacOS/DevRyan`, BUNDLE_ID = 'dev.devryan.desktop';
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const exists = file => fs.lstat(file).then(() => true, () => false);
const readJson = file => fs.readFile(file, 'utf8').then(JSON.parse, () => null);

/** Why this machine must not run this, or null. */
export function refusal({ environment = process.env, platform = process.platform, arch = process.arch, installed }) {
  if (platform !== 'darwin' || arch !== 'arm64') return 'macos_arm64_required';
  if (environment.GITHUB_ACTIONS !== 'true' || environment.RUNNER_ENVIRONMENT !== 'github-hosted') return 'github_hosted_runner_required';
  return installed ? 'devryan_is_installed_here' : null;
}

const sha256 = async file => { const hash = createHash('sha256'); for await (const chunk of createReadStream(file)) hash.update(chunk); return hash.digest('hex'); };
const installedVersion = async () => (await exec('/usr/bin/plutil', ['-extract', 'CFBundleShortVersionString', 'raw', '-o', '-', path.join(APP, 'Contents/Info.plist')]).catch(() => ({ stdout: '' }))).stdout.trim() || null;
const processes = async () => (await exec('/bin/ps', ['-axww', '-o', 'pid=,command=']).catch(() => ({ stdout: '' }))).stdout.split('\n').map(line => /^\s*(\d+)\s+(.*)$/.exec(line)).filter(Boolean).map(row => ({ pid: Number(row[1]), command: row[2] }));
const installerProcesses = async () => (await processes()).filter(row => row.command.includes('--devryan-install-intent')).map(row => row.pid);
/** Main processes of the installed app; its helpers live deeper in the bundle. The test app is `DevRyan-app` beside `DevRyan`. */
const programs = async () => (await processes()).filter(({ command }) => [PROGRAM, `${PROGRAM}-app`].some(file => command === file || command.startsWith(`${file} `)) && !command.includes('--devryan-install-intent')).map(row => row.pid);

/** Everything that runs from the installed app or from this run's folders (the server's own programs, the installer). */
async function stopEverything(folders) {
  const pattern = [APP, ...folders].map(text => text.replace(/[.+]/g, '\\$&')).join('|');
  for (const signal of ['SIGTERM', 'SIGKILL']) {
    const pids = (await exec('/usr/bin/pgrep', ['-f', pattern]).catch(() => ({ stdout: '' }))).stdout.split('\n').map(Number).filter(pid => pid > 0 && pid !== process.pid);
    for (const pid of pids) { try { process.kill(pid, signal); } catch { /* already gone */ } }
    for (let i = 0; i < 60 && await exec('/usr/bin/pgrep', ['-f', pattern]).then(() => true, () => false); i += 1) await pause(500);
  }
}

async function main({ binary, guard, group, report: folder }) {
  const refused = refusal({ installed: await exists(APP) });
  if (refused) throw new Error(refused);
  const plan = await readJson(path.join(here, 'run.json'));
  const names = plan?.groups?.[group];
  if (!names?.length || names.some(name => !RUNS[name])) throw new Error('run.json is not valid');
  const { version: baseline } = plan.baseline;
  await fs.mkdir(folder, { recursive: true });
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'e3x-')));
  const report = { group, baseline, test: TEST_VERSION, macOS: os.release(), runs: {} };
  const save = () => fs.writeFile(path.join(folder, 'report.json'), `${JSON.stringify(report, null, 2)}\n`);

  // The public DMG, against the digest its release publishes.
  const dmg = path.join(root, releaseAssetName('macos-arm64', baseline));
  await exec('/usr/bin/curl', ['--fail', '--location', '--silent', '--show-error', '--retry', '3', '--output', dmg, releaseAssetDownloadUrl('macos-arm64', baseline)], { timeout: 20 * 60_000 });
  if ((await fs.stat(dmg)).size !== plan.baseline.size || await sha256(dmg) !== plan.baseline.sha256) throw new Error('The public DMG does not match its published digest');
  const publicApp = path.join(root, 'public/DevRyan.app');
  await fs.mkdir(path.dirname(publicApp)); await fs.mkdir(path.join(root, 'mount'));
  await withMountedDmg(dmg, path.join(root, 'mount'), () => exec('/usr/bin/ditto', [path.join(root, 'mount/DevRyan.app'), publicApp], { timeout: 300_000 }));
  const windowsTool = path.join(root, 'windows');
  await exec('/usr/bin/swiftc', ['-O', path.join(here, 'windows.swift'), '-o', windowsTool], { timeout: 300_000 });
  const screen = async () => JSON.parse((await exec(windowsTool, [], { timeout: 10_000 })).stdout);
  report.metal = (await screen()).metal;

  for (const name of names) {
    const started = Date.now();
    console.log(`[e3x] ${name}`);
    const seen = { baseline };
    try { await one(name, seen, { root, folder, publicApp, baseline, binary, guard, screen }); }
    catch (error) { seen.error = String(error?.message ?? error).slice(0, 1200); }
    seen.seconds = Math.round((Date.now() - started) / 1000);
    seen.differences = differences(name, seen);
    report.runs[name] = seen;
    console.log(`[e3x] ${name}: ${seen.differences.length ? seen.differences.join('; ') : 'as predicted'} (${seen.seconds} s)`);
    await save();
  }
  report.asPredicted = Object.values(report.runs).every(seen => !seen.differences.length);
  await save();
  await fs.rm(root, { recursive: true, force: true });
  return report.asPredicted;
}

async function one(name, seen, { root, folder, publicApp, baseline, binary, guard, screen }) {
  // Short names: sockets in these folders have to stay under 104 characters.
  const run = RUNS[name], scenario = SCENARIOS[scenarioOf(name)], work = path.join(root, String(Object.keys(RUNS).indexOf(name))), home = run.ownHome ? os.homedir() : path.join(work, 'home');
  const userData = run.ownHome ? path.join(home, 'Library/Application Support/@devryan/electron') : path.join(home, 'electron-profile');
  const intentPath = path.join(userData, 'updates/install-intent.json'), data = path.join(home, '.config/devryan'), sessions = path.join(home, '.local/share');
  const folders = [work, data, userData];
  if (run.ownHome && (await exists(data) || await exists(userData) || await exists(path.join(home, 'Library/Application Support/@openchamber/electron')))) throw new Error('The account already has DevRyan data');
  await fs.rm(APP, { recursive: true, force: true }); // a run before this one may have failed to clean up
  await fs.mkdir(data, { recursive: true }); await fs.mkdir(userData, { recursive: true });
  const port = await reservePort();
  await fs.writeFile(path.join(data, 'settings.json'), JSON.stringify({ desktopLocalPort: port, desktopLanAccessEnabled: false, enableBackgroundBots: false, productionBotsRuntimeMode: 'disabled', lastDirectory: home }));
  // Two files of ours stand for the user's; the program runs only where the first of them is.
  const sentinels = [path.join(userData, 'e3x-disposable'), path.join(data, 'e3x-sentinel.json')];
  for (const file of sentinels) await fs.writeFile(file, 'e3x\n');
  const environment = { ...qaPackagedAppEnvironment({ home, root: work }), ...(run.ownHome ? {} : { DEVRYAN_ELECTRON_USER_DATA_DIR: userData }) };
  let restore = null, fixture = null, owned = null;
  /** What macOS itself counts as this app: one entry with a Dock icon is right. */
  const docked = async () => (await screen()).apps.filter(row => row.id === BUNDLE_ID && row.regular);
  const stages = async () => (await fs.readdir('/Applications')).filter(entry => entry.startsWith('.DevRyan-update-'));
  const shot = file => exec('/usr/sbin/screencapture', ['-x', path.join(folder, `${name}-${file}.png`)], { timeout: 15_000 }).catch(() => {});
  // Settings and databases are the user's; everything else in these folders is listed but not judged.
  const files = async () => {
    const found = [];
    for (const folder of [data, sessions]) for (const row of await fs.readdir(folder, { recursive: true, withFileTypes: true }).catch(() => []))
      if (row.isFile() && !/\.(?:lock|sock|log|tmp|pid|db-shm|db-wal)$|\.tmp-/.test(row.name)) found.push(path.relative(home, path.join(row.parentPath, row.name)));
    return found;
  };
  const dataState = async before => {
    const now = new Set(await files()), gone = before.filter(file => !now.has(file)), settings = await readJson(path.join(data, 'settings.json'));
    return { files: now.size, missing: gone.filter(file => /(?:\.db|\.sqlite|settings\.json)$/.test(file)), otherMissing: gone.slice(0, 40),
      settings: settings?.desktopLocalPort === port && settings?.lastDirectory === home ? 'kept' : 'changed',
      sentinel: (await Promise.all(sentinels.map(file => fs.readFile(file, 'utf8').catch(() => '')))).every(text => text === 'e3x\n') ? 'unchanged' : 'changed' };
  };
  const program = async () => (await fs.readFile(path.join(userData, 'e3x-app.jsonl'), 'utf8').catch(() => '')).split('\n').filter(Boolean).map(line => JSON.parse(line));
  const health = () => fetch(`http://127.0.0.1:${port}/api/health`, { signal: AbortSignal.timeout(3_000) }).then(async response => response.ok && (await response.json())?.isOpenCodeReady === true, () => false);

  // How the Electron version came up: running with a ready server for 20 s, a failure page, or gone.
  const watchElectron = async ({ debugPort } = {}) => {
    const began = Date.now(), result = { windows: [], pages: [] };
    let readySince = null, appeared = false, goneSince = null, means = 'unclear after 180 s';
    while (Date.now() - began < 180_000) {
      const running = (await programs()).length > 0;
      appeared ||= running;
      goneSince = running ? null : goneSince ?? Date.now();
      if (goneSince && Date.now() - goneSince > (appeared ? 5_000 : 30_000)) { means = describeStart({ begin: 'refused' }); break; }
      const pages = debugPort ? await pageTexts(debugPort) : [];
      if (pages.some(text => /Startup needs attention/.test(text))) { result.pages = pages; means = describeStart({ begin: 'ok', accept: 'refused' }); break; }
      if (await health()) { readySince ??= Date.now(); if (Date.now() - readySince > 20_000) { result.pages = pages; means = 'starts'; break; } } else readySince = null;
      await pause(1_000);
    }
    return { ...result, means, readyAfterMs: readySince ? readySince - began : null, seconds: Math.round((Date.now() - began) / 1000), windows: (await screen()).windows.filter(row => row.layer === 0) };
  };
  const openElectron = async label => {
    const debugPort = await reservePort();
    await exec('/usr/bin/open', ['-n', APP, '--args', `--remote-debugging-port=${debugPort}`]).catch(error => { seen[`${label}OpenError`] = String(error.stderr ?? error.message).slice(0, 300); });
    const result = await watchElectron({ debugPort });
    await shot(label);
    result.log = await logTail();
    return result;
  };
  const logTail = async () => {
    const lines = [];
    for (const file of await electronLogFiles([home, os.homedir()])) if (file.endsWith('main.log')) lines.push(...(await fs.readFile(file, 'utf8').catch(() => '')).split('\n').filter(line => /error|warn|updat|failed/i.test(line)).slice(-8));
    return lines.map(line => line.slice(0, 300));
  };

  try {
    await fs.mkdir(work, { recursive: true });
    if (!run.ownHome) restore = await setQaLaunchEnvironment(environment);
    const built = path.join(work, 'build');
    const candidate = await buildBundle({ binary, guard, version: TEST_VERSION, scenario: scenarioOf(name), out: built, sources: sourcesFromApp(publicApp) });
    const dmg = await buildDmg({ app: candidate, version: TEST_VERSION, out: built });
    await fs.rm(candidate, { recursive: true });
    const manifestPath = path.join(built, 'release-manifest.json');
    await fs.writeFile(manifestPath, JSON.stringify(feedManifest(dmg)));
    fixture = await createUpdaterFixture({ dmg: dmg.dmg, manifestPath });
    seen.dmgBytes = dmg.size;

    // Installed as a user does it, then started with an inspector and a debugging port; nothing else is different.
    await exec('/usr/bin/ditto', [publicApp, APP], { timeout: 300_000 });
    const inspectorPort = await reservePort(), debugPort = await reservePort();
    const child = startOwnedProcess(PROGRAM, [`--inspect-brk=127.0.0.1:${inspectorPort}`, `--remote-debugging-port=${debugPort}`, '--use-mock-keychain'], { cwd: home, env: environment });
    owned = { child, inspectorPort, inspectorTargets: new Set() };
    const connect = () => waitFor('the installed version', 180_000, async () => {
      child.check();
      await prepareFixtureInspector(owned, fixture);
      const target = (await targets(debugPort)).find(row => row.url.startsWith(`http://127.0.0.1:${port}/`));
      return target && await health() ? CdpConnection.connect(target.webSocketDebuggerUrl) : null;
    });
    let page = await connect();
    const main = await CdpConnection.connect((await targets(inspectorPort, 'node'))[0].webSocketDebuggerUrl);
    const invoke = command => evaluate(page, `window.__TAURI__.core.invoke(${JSON.stringify(command)})`);
    const observed = () => evaluate(main, 'globalThis.__devryanUpgradeQa', { timeoutMs: 5_000 });
    const phases = [];
    try {
      if (await invoke('desktop_get_app_version') !== baseline) throw new Error('The installed app reports another version');
      const actual = await evaluate(main, `process.getBuiltinModule('module').createRequire(process.execPath)('electron').app.getPath('userData')`);
      if (actual !== userData) throw new Error(`The installed app keeps its data in ${actual}`);
      const offer = await invoke('desktop_check_for_updates');
      if (offer?.version !== TEST_VERSION) throw new Error(`Offered ${offer?.version ?? 'nothing'}`);
      await shot('offer');
      await evaluate(page, `(() => { window.__TAURI__.core.invoke('desktop_download_and_install_update').catch(() => null); return true; })()`);
      let download = { lastBytes: 0, lastProgressAt: Date.now() };
      await waitFor('the download', 10 * 60_000, async () => (download = observeInstalledDownload(await observed(), download)).complete);
      page.close(); page = await connect(); // the release's lane does the same: the page may have been replaced
      seen.dataBefore = await files();
      seen.restartAt = Date.now();
      await evaluate(page, `(() => { window.__TAURI__.core.invoke('desktop_restart').catch(() => null); return true; })()`);
      await waitFor('the installer', 300_000, async () => {
        let progress;
        try { progress = await observed(); } catch { return true; } // the old app has left
        return observeInstalledRestart(progress) === 'returned';
      });
    } finally { page.close(); main.close(); closeInspectorSessions(owned); } // an attached debugger keeps it from exiting

    // The installer's own record, until its last word. A blocked rollback takes two times 120 s.
    // The screen is watched beside it, so that a slow screenshot does not blur the times.
    const meddle = (async () => {
      const event = scenario.freeze ?? (scenario.reopen === 'early' ? 'killed' : null);
      if (!event) return;
      await waitFor(event, 200_000, async () => (await program()).some(row => row.event === event), 50);
      if (scenario.reopen === 'early') { await pause(3_000); await exec('/usr/bin/open', [APP]); return; }
      const all = [...await installerProcesses(), ...await programs()];
      seen.frozen = { processes: all.length };
      for (const pid of all) process.kill(pid, 'SIGSTOP');
      await pause(130_000);
      for (const pid of all) process.kill(pid, 'SIGCONT');
    })().catch(error => { seen.error = `meddling: ${error.message}`; });
    let phase = null, intent = null, watching = true;
    const looked = [];
    const watch = (async () => {
      while (watching) {
        const now = (await screen().catch(() => ({ windows: [] }))).windows.filter(row => row.layer >= 0 && row.layer < 25).map(row => `${row.owner}${row.title ? ` “${row.title}”` : ''} ${row.width}×${row.height}`);
        if (JSON.stringify(now) !== JSON.stringify(looked.at(-1))) { looked.push(now); await shot(`during-${looked.length}`); }
        await pause(3_000);
      }
    })();
    const read = async () => {
      try { return await readUpdateIntent(intentPath); }
      catch (error) {
        if (error.code !== 'ENOENT') throw error;
        // A version that started after the end moved the record to a receipt.
        return intent && await readJson(path.join(path.dirname(intentPath), `install-${intent.nonce}.json`));
      }
    };
    try {
      await waitFor('the end of the installation', 600_000, async () => {
        intent = await read() ?? intent;
        if (intent && intent.phase !== phase) { phase = intent.phase; phases.push({ phase, at: Date.now() }); console.log(`[e3x]   ${phase}`); }
        return ['complete', 'rolled-back', 'rollback-blocked', 'aborted'].includes(phase);
      }, 100);
    } finally { watching = false; await watch; await meddle; seen.phases = phases; seen.during = looked; }
    Object.assign(seen, { phase, errorCode: intent.errorCode ?? null, phases: phases.map(row => ({ ...row, afterRestartMs: row.at - seen.restartAt })), installed: await installedVersion() });
    seen.margin = margin(phases, await program());

    // After: is it running, is the data there, what is on the screen, what does macOS count, what is left over.
    seen.after = {};
    if (seen.installed === baseline) seen.after.electron = await watchElectron();
    else {
      await pause(10_000);
      const events = await program();
      seen.after.window = events.filter(row => ['first-frame', 'window-failed'].includes(row.event)).at(-1)?.event ?? null;
      const pids = await programs();
      seen.after.processes = pids.length;
      const app = events.filter(row => row.event === 'first-frame').at(-1)?.pid;
      seen.after.beside = pids.filter(pid => pid !== app).length;
    }
    const apps = await docked();
    Object.assign(seen.after, { docked: apps.length, apps, windows: (await screen()).windows.filter(row => row.layer === 0), intentLeft: await exists(intentPath), stageLeft: (await stages()).length });
    await shot('after');
    const before = seen.dataBefore;
    seen.data = await dataState(before);
    seen.dataBefore = seen.dataBefore.length;
    if (seen.installed !== baseline && seen.phase !== 'complete' || scenario.case === 'no-window') seen.system = await relaunchDiagnostics({ homes: [home, os.homedir()], root: work });

    if (run.starts) {
      // A normal start, then a second one while the first runs.
      await stopEverything(folders);
      seen.starts = {};
      for (const [label, args] of [['normal', [APP]], ['second', ['-n', APP]]]) {
        const earlier = (await program()).length, at = Date.now();
        await exec('/usr/bin/open', args);
        await pause(8_000);
        await shot(`start-${label}`);
        seen.starts[label] = { docked: (await docked()).length, processes: (await programs()).length, events: (await program()).slice(earlier).map(row => ({ afterOpenMs: row.at - at, ms: row.ms, who: row.who, event: row.event, detail: row.detail })) };
      }
    }
    if (scenario.reopen === 'stuck') {
      // The user clicks the icon of an app that did not come up.
      await exec('/usr/bin/open', [APP]).catch(error => { seen.reopenError = String(error.stderr ?? error.message).slice(0, 300); });
      await waitFor('the old version', 150_000, async () => await installedVersion() === baseline && !(await installerProcesses()).length).catch(() => {});
      seen.reopened = { installed: await installedVersion(), electron: await watchElectron(), docked: (await docked()).length, data: await dataState(before) };
      await shot('reopened');
    }
    if (run.wayBack) {
      await stopEverything(folders);
      await fs.rm(APP, { recursive: true });
      await exec('/usr/bin/ditto', [publicApp, APP], { timeout: 300_000 });
      seen.wayBack = await openElectron('way-back');
      seen.wayBack.installed = await installedVersion();
      seen.wayBack.data = await dataState(before);
    }
    if (run.remedy) {
      await stopEverything(folders);
      await fs.rename(intentPath, `${intentPath}.aside`).catch(() => {});
      seen.remedy = await openElectron('remedy');
    }
  } finally {
    seen.program = await program().catch(() => []);
    if (owned) { closeInspectorSessions(owned); seen.ownerLog = owned.child.getLog().slice(-2_000); }
    // Only on the disposable runner (see refusal): the next run starts from nothing, whatever fails here.
    for (const step of [() => stopEverything(folders), () => owned?.child.stop(), () => restore?.(), () => fixture?.close(), () => fs.rm(APP, { recursive: true, force: true }),
      async () => { for (const entry of await fs.readdir('/Applications')) if (/^\.DevRyan-update-[0-9a-f-]{36}$/.test(entry)) await fs.rm(path.join('/Applications', entry), { recursive: true }); },
      () => fs.rm(work, { recursive: true, force: true })]) {
      try { await step(); } catch (error) { (seen.cleanup ??= []).push(String(error?.message ?? error).slice(0, 300)); }
    }
  }
}

async function waitFor(what, timeout, probe, every = 500) {
  const deadline = Date.now() + timeout;
  let last = null;
  for (;;) {
    try { const value = await probe(); if (value) return value; }
    catch (error) { last = error; if (/^Installed update|^QA child exited/.test(error.message)) throw error; }
    if (Date.now() > deadline) throw new Error(`${what} did not come within ${timeout / 1000} s${last ? ` (${last.message})` : ''}`);
    await pause(every);
  }
}
const targets = async (port, type = 'page') => (await fetch(`http://127.0.0.1:${port}/json/list`, { signal: AbortSignal.timeout(1_000) }).then(response => response.json(), () => [])).filter(row => row.type === type && row.webSocketDebuggerUrl);
async function pageTexts(port) {
  const texts = [];
  for (const target of await targets(port)) {
    try { const page = await CdpConnection.connect(target.webSocketDebuggerUrl); try { texts.push(String(await evaluate(page, 'document.body?.innerText ?? ""', { timeoutMs: 3_000 })).slice(0, 600)); } finally { page.close(); } } catch { /* it is navigating */ }
  }
  return texts;
}
/** What `createUpdaterFixture` reads: a release manifest for the test DMG. The updater never sees it. */
export const feedManifest = ({ size, sha256: digest }) => ({ schema: 1, version: TEST_VERSION, sourceSha: process.env.GITHUB_SHA ?? '', runId: process.env.GITHUB_RUN_ID ?? '', runAttempt: process.env.GITHUB_RUN_ATTEMPT ?? '',
  name: releaseAssetName('macos-arm64', TEST_VERSION), size, sha256: digest, bundleId: 'dev.devryan.desktop', shortVersion: TEST_VERSION, executable: 'DevRyan', arch: 'arm64', signingMode: 'adhoc', runtimeManifestSha256: '' });

if (process.argv[1] && import.meta.url === pathToFileURL(await fs.realpath(process.argv[1])).href) {
  const { values } = parseArgs({ options: { binary: { type: 'string' }, guard: { type: 'string' }, group: { type: 'string' }, report: { type: 'string' } } });
  if (![values.binary, values.guard, values.report].every(value => value && path.isAbsolute(value))) throw new Error('--binary, --guard and --report must be absolute');
  process.exitCode = await main(values) ? 0 : 1;
}
