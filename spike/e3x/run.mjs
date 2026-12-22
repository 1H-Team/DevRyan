#!/usr/bin/env node
// E3-x on a disposable Mac: the public DevRyan, installed in /Applications and unchanged, updates to the test app.
//
//   node run.mjs --binary <e3x-app> --report <absolute folder>        (reads run.json beside this file)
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
import { RUNS, TEST_VERSION, describeStart, differences, margin } from './plan.mjs';

const exec = promisify(execFile);
const here = path.dirname(fileURLToPath(import.meta.url));
const APP = '/Applications/DevRyan.app', PROGRAM = `${APP}/Contents/MacOS/DevRyan`;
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
/** Main processes of the installed app; its helpers live deeper in the bundle. */
const programs = async () => (await exec('/bin/ps', ['-axww', '-o', 'pid=,command=']).catch(() => ({ stdout: '' }))).stdout.split('\n')
  .map(line => /^\s*(\d+)\s+(.*)$/.exec(line)).filter(row => row && (row[2] === PROGRAM || row[2].startsWith(`${PROGRAM} `)) && !row[2].includes('--devryan-install-intent')).map(row => Number(row[1]));

/** Everything that runs from the installed app or from this run's data folder (the server's own programs). */
async function stopEverything(data) {
  const pattern = [APP, data].map(text => text.replace(/[.+]/g, '\\$&')).join('|');
  for (const signal of ['SIGTERM', 'SIGKILL']) {
    const pids = (await exec('/usr/bin/pgrep', ['-f', pattern]).catch(() => ({ stdout: '' }))).stdout.split('\n').map(Number).filter(pid => pid > 0 && pid !== process.pid);
    for (const pid of pids) { try { process.kill(pid, signal); } catch { /* already gone */ } }
    for (let i = 0; i < 60 && await exec('/usr/bin/pgrep', ['-f', pattern]).then(() => true, () => false); i += 1) await pause(500);
  }
}

async function main({ binary, report: folder }) {
  const refused = refusal({ installed: await exists(APP) });
  if (refused) throw new Error(refused);
  const plan = await readJson(path.join(here, 'run.json'));
  if (!plan || plan.runs.some(name => !RUNS[name])) throw new Error('run.json is not valid');
  const { version: baseline } = plan.baseline;
  await fs.mkdir(folder, { recursive: true });
  const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'e3x-')));
  const report = { baseline, test: TEST_VERSION, macOS: os.release(), runs: {} };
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

  for (const name of plan.runs) {
    const started = Date.now();
    console.log(`[e3x] ${name}`);
    const seen = { baseline };
    try { await one(name, seen, { root, folder, publicApp, baseline, binary, screen }); }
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

async function one(name, seen, { root, folder, publicApp, baseline, binary, screen }) {
  const run = RUNS[name], work = path.join(root, name), home = run.ownHome ? os.homedir() : path.join(work, 'home');
  const userData = run.ownHome ? path.join(home, 'Library/Application Support/@devryan/electron') : path.join(home, 'electron-profile');
  const intentPath = path.join(userData, 'updates/install-intent.json'), data = path.join(home, '.config/devryan');
  if (run.ownHome && (await exists(data) || await exists(userData) || await exists(path.join(home, 'Library/Application Support/@openchamber/electron')))) throw new Error('The account already has DevRyan data');
  await fs.mkdir(data, { recursive: true }); await fs.mkdir(userData, { recursive: true });
  const port = await reservePort();
  await fs.writeFile(path.join(data, 'settings.json'), JSON.stringify({ desktopLocalPort: port, desktopLanAccessEnabled: false, enableBackgroundBots: false, productionBotsRuntimeMode: 'disabled', lastDirectory: home }));
  // Two files of ours stand for the user's; the program runs only where the first of them is.
  const sentinels = [path.join(userData, 'e3x-disposable'), path.join(data, 'e3x-sentinel.json')];
  for (const file of sentinels) await fs.writeFile(file, 'e3x\n');
  const environment = { ...qaPackagedAppEnvironment({ home, root: work }), ...(run.ownHome ? {} : { DEVRYAN_ELECTRON_USER_DATA_DIR: userData }) };
  let restore = null, fixture = null, owned = null;
  const shot = file => exec('/usr/sbin/screencapture', ['-x', path.join(folder, `${name}-${file}.png`)], { timeout: 15_000 }).catch(() => {});
  const files = async () => (await fs.readdir(data, { recursive: true, withFileTypes: true })).filter(row => row.isFile()).map(row => path.relative(data, path.join(row.parentPath ?? row.path, row.name)))
    // Locks, sockets, logs and temporary files come and go in any restart.
    .filter(file => !/\.(?:lock|sock|log|tmp|pid|db-shm|db-wal)\b|\.tmp-/.test(file));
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
    const candidate = await buildBundle({ binary, version: TEST_VERSION, scenario: run.scenario, out: built, sources: sourcesFromApp(publicApp) });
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
    const page = await waitFor('the installed version', 180_000, async () => {
      child.check();
      await prepareFixtureInspector(owned, fixture);
      const target = (await targets(debugPort)).find(row => row.url.startsWith(`http://127.0.0.1:${port}/`));
      return target && await health() ? CdpConnection.connect(target.webSocketDebuggerUrl) : null;
    });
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
    let phase = null, intent = null;
    const looked = [];
    await waitFor('the installer to finish', 600_000, async () => {
      intent = await readUpdateIntent(intentPath).catch(error => { if (error.code === 'ENOENT') return null; throw error; });
      if (intent && intent.phase !== phase) { phase = intent.phase; phases.push({ phase, at: Date.now() }); console.log(`[e3x]   ${phase}`); }
      if (Date.now() - (looked.at(-1)?.at ?? 0) > 5_000) {
        const now = (await screen()).windows.filter(row => row.layer >= 0 && row.layer < 25).map(row => `${row.owner}${row.title ? ` “${row.title}”` : ''} ${row.width}×${row.height}`);
        if (JSON.stringify(now) !== JSON.stringify(looked.at(-1)?.windows)) { looked.push({ at: Date.now(), windows: now }); await shot(`during-${looked.length}`); }
        else looked.at(-1).at = Date.now();
      }
      return ['complete', 'rolled-back', 'rollback-blocked', 'aborted'].includes(phase);
    }, 100);
    Object.assign(seen, { phase, errorCode: intent.errorCode ?? null, phases: phases.map(row => ({ ...row, afterRestartMs: row.at - seen.restartAt })), during: looked.map(row => row.windows), installed: await installedVersion() });
    seen.stage = (await fs.readdir('/Applications')).filter(entry => entry.startsWith('.DevRyan-update-'));
    seen.margin = margin(phases, await program());

    // After: is it running, is the data there, what is on the screen.
    seen.after = {};
    if (seen.installed === baseline) seen.after.electron = await watchElectron();
    else {
      await pause(10_000);
      const events = await program();
      seen.after.window = events.filter(row => ['first-frame', 'window-failed'].includes(row.event)).at(-1)?.event ?? null;
      seen.after.processes = await Promise.all((await programs()).map(async pid => ({ pid, start: await processStart(pid) })));
      seen.after.windows = (await screen()).windows.filter(row => row.layer === 0);
    }
    await shot('after');
    const now = new Set(await files());
    seen.data = { files: now.size, missing: seen.dataBefore.filter(file => !now.has(file)), sentinel: (await Promise.all(sentinels.map(file => fs.readFile(file, 'utf8').catch(() => '')))).every(text => text === 'e3x\n') ? 'unchanged' : 'changed' };
    seen.dataBefore = seen.dataBefore.length;
    if (seen.installed !== baseline && seen.phase !== 'complete' || run.scenario === 'no-window') seen.system = await relaunchDiagnostics({ homes: [home, os.homedir()], root: work });

    if (run.secondStart) {
      await stopEverything(data);
      const before = (await program()).length;
      await exec('/usr/bin/open', [APP]).catch(error => { seen.secondStartError = String(error.stderr ?? error.message).slice(0, 300); });
      await pause(15_000);
      await shot('second-start');
      seen.secondStart = { events: (await program()).slice(before).map(row => ({ ms: row.ms, event: row.event, detail: row.detail })), running: (await programs()).length, windows: (await screen()).windows.filter(row => row.layer === 0),
        intentLeft: await exists(intentPath), stageLeft: (await fs.readdir('/Applications')).filter(entry => entry.startsWith('.DevRyan-update-')).length };
    }
    if (run.wayBack) {
      await stopEverything(data);
      await fs.rm(APP, { recursive: true });
      await exec('/usr/bin/ditto', [publicApp, APP], { timeout: 300_000 });
      seen.wayBack = await openElectron('way-back');
      seen.wayBack.installed = await installedVersion();
    }
    if (run.remedy) {
      await stopEverything(data);
      await fs.rename(intentPath, `${intentPath}.aside`).catch(() => {});
      seen.remedy = await openElectron('remedy');
    }
  } finally {
    seen.program = await program().catch(() => []);
    if (owned) { closeInspectorSessions(owned); seen.ownerLog = owned.child.getLog().slice(-2_000); }
    await stopEverything(data);
    await owned?.child.stop().catch(() => {});
    await restore?.();
    await fixture?.close();
    // Only on the disposable runner (see refusal): the next run starts from nothing.
    await fs.rm(APP, { recursive: true, force: true });
    for (const entry of await fs.readdir('/Applications')) if (/^\.DevRyan-update-[0-9a-f-]{36}$/.test(entry)) await fs.rm(path.join('/Applications', entry), { recursive: true });
    await fs.rm(work, { recursive: true, force: true });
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
  const { values } = parseArgs({ options: { binary: { type: 'string' }, report: { type: 'string' } } });
  if (![values.binary, values.report].every(value => value && path.isAbsolute(value))) throw new Error('--binary and --report must be absolute');
  process.exitCode = await main(values) ? 0 : 1;
}
