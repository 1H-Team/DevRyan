#!/usr/bin/env node
// The local half of E3-x: the shipped updater's functions (byte-identical in v2.0.14 and here) run in this process on
// a real test DMG, and its installer hands over to the UNPACKAGED test program. No app bundle is started, nothing is
// registered with Launch Services, and everything lives in one scratch folder that is removed at the end.
//
//   node rehearse.mjs --binary <e3x-app> --installed 2.0.14 --out <report.json> [--timeout-ms 5000] [--case <name>]
//
// Substituted: the downloaded file is copied, not fetched; the installed app is a stand-in with the same shape; the
// installer runs here and not in a helper process; its launch starts the program outside a bundle; its 120 s are shorter.
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { parseArgs } from 'node:util';
import { createMacDmgInstaller } from '../../packages/electron/desktop-updater-macos.mjs';
import { processStart, readUpdateIntent, runDesktopUpdateInstall, mutateUpdateIntent } from '../../packages/electron/desktop-update-install.mjs';
import { verifyUpdateCandidateArtifacts } from '../../packages/web/server/lib/opencode/runtime-host/native-artifacts.js';
import { buildBundle, buildDmg, CASES, sourcesFromRepository } from './bundle.mjs';
import { EXPECTED, TEST_VERSION, describeStart } from './plan.mjs';

const { values } = parseArgs({ options: { binary: { type: 'string' }, installed: { type: 'string' }, out: { type: 'string' }, case: { type: 'string' }, 'timeout-ms': { type: 'string', default: '5000' } } });
if (![values.binary, values.out].every(value => value && path.isAbsolute(value)) || !/^\d+\.\d+\.\d+$/.test(values.installed ?? '')) throw new Error('--binary, --installed and --out are needed');
const startupTimeoutMs = Number(values['timeout-ms']);
const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'e3x-rehearsal-')));
const children = new Set(), report = { installed: values.installed, startupTimeoutMs, cases: {} };
const errorCode = error => error.code ?? error.message;

async function rehearse(scenario) {
  const home = path.join(root, scenario), applications = path.join(home, 'Applications'), userData = path.join(home, 'electron-profile');
  const cache = path.join(userData, 'updates'), target = path.join(applications, 'DevRyan.app');
  await fs.mkdir(applications, { recursive: true }); await fs.mkdir(cache, { recursive: true, mode: 0o700 });
  await fs.writeFile(path.join(userData, 'e3x-disposable'), '');
  await fs.writeFile(path.join(userData, 'e3x-no-window'), '');
  const sources = sourcesFromRepository();
  await buildBundle({ binary: values.binary, version: values.installed, scenario: 'accept', out: applications, sources });
  const candidate = await buildBundle({ binary: values.binary, version: TEST_VERSION, scenario, out: path.join(home, 'build'), sources });
  const built = await buildDmg({ app: candidate, version: TEST_VERSION, out: path.join(home, 'build') });
  const file = path.join(cache, path.basename(built.dmg));
  await fs.rename(built.dmg, file); await fs.chmod(file, 0o600);
  const update = { version: TEST_VERSION, sha256: built.sha256, size: built.size };
  const roots = [applications], intentPath = path.join(cache, 'install-intent.json');
  const environment = { PATH: '/usr/bin:/bin', HOME: home, DEVRYAN_ELECTRON_USER_DATA_DIR: userData };
  const startProgram = args => {
    const child = spawn(values.binary, ['--target', target, '--case', scenario, ...args], { env: environment, stdio: 'ignore' });
    children.add(child);
    child.exited = new Promise(resolve => child.once('exit', (code, signal) => { children.delete(child); resolve(signal ?? code); }));
    return child;
  };
  // What a start of the installed version does with the update that is on disk: main.mjs calls these two in this order.
  const startInstalledVersion = async () => {
    const installer = createMacDmgInstaller({ installedBundle: target, currentVersion: values.installed, cacheDirectory: cache, roots,
      verifyNativeArtifacts: verifyUpdateCandidateArtifacts, trashItem: item => fs.rm(item, { recursive: true }) });
    let begin = 'ok', accept = null;
    try { await installer.beginStartup(undefined); } catch (error) { begin = errorCode(error); }
    if (begin === 'ok') { accept = 'ok'; try { await installer.acceptStartup(); } catch (error) { accept = errorCode(error); } }
    return { begin, accept, means: describeStart({ begin, accept }) };
  };

  const installer = createMacDmgInstaller({ installedBundle: target, currentVersion: values.installed, cacheDirectory: cache, roots, verifyNativeArtifacts: verifyUpdateCandidateArtifacts });
  const preparedAt = performance.now();
  const { nonce } = await installer.prepare({ file, update });
  const result = { dmg: { bytes: built.size }, prepareMs: Math.round(performance.now() - preparedAt), launches: [] };
  const phases = [], began = Date.now();
  let phase = null;
  const watch = setInterval(() => { void readUpdateIntent(intentPath, roots).then(intent => { if (intent.phase !== phase) phases.push({ ms: Date.now() - began, phase: phase = intent.phase }); }, () => {}); }, 50);
  let child = null;
  try {
    result.outcome = await runDesktopUpdateInstall(intentPath, { roots, startupTimeoutMs,
      renameExclusive: async (from, to) => { if (await fs.lstat(to).catch(() => null)) throw new Error('exists'); await fs.rename(from, to); },
      swapApplications: async (left, right) => { const aside = `${left}.aside`; await fs.rename(left, aside); await fs.rename(right, left); await fs.rename(aside, right); },
      // This process stands in for the old app, which has left; the candidate is waited for as in the product.
      ownerExited: async (pid, start, timeout) => { if (pid === process.pid) return true; const end = Date.now() + timeout; do { if (await processStart(pid) !== start) return true; await new Promise(resolve => setTimeout(resolve, 100)); } while (Date.now() < end); return false; },
      launch: async (bundle, attempt) => { result.launches.push(phase); if (result.launches.length === 1) child = startProgram([`--devryan-update-attempt=${attempt}`]); } });
  } catch (error) { result.outcome = `error ${errorCode(error)}`; }
  clearInterval(watch);
  const intent = await readUpdateIntent(intentPath, roots);
  Object.assign(result, { phase: intent.phase, errorCode: intent.errorCode ?? null, phases, installed: await version(target) });
  // The installer runs in this process here; when it has ended, no helper is alive.
  await mutateUpdateIntent(intentPath, nonce, [intent.phase], { helperPID: 2 ** 22, helperStart: 'gone' }, roots);
  child?.kill('SIGTERM'); await child?.exited;
  const log = async () => (await fs.readFile(path.join(userData, 'e3x-app.jsonl'), 'utf8').catch(() => '')).split('\n').filter(Boolean).map(line => JSON.parse(line));
  result.program = (await log()).map(row => ({ ms: row.ms, event: row.event }));

  // The way back. The installed version is put in place of whatever is there, as dragging it from its DMG does.
  const putBack = async () => {
    if (result.installed === values.installed) return;
    await fs.rm(target, { recursive: true }); await fs.rm(path.join(home, 'back'), { recursive: true, force: true });
    await fs.rename(await buildBundle({ binary: values.binary, version: values.installed, scenario: 'accept', out: path.join(home, 'back'), sources }), target);
  };
  const kept = path.join(home, 'intent.json');
  await fs.copyFile(intentPath, kept);
  if (scenario === 'accept') {
    // First the ordinary second start of the new app, which clears the update; then once more without it.
    const stage = intent.stage, spare = path.join(home, 'stage-spare');
    await fs.cp(stage, spare, { recursive: true, verbatimSymlinks: true });
    const second = startProgram([]);
    for (let i = 0; i < 100 && await fs.lstat(intentPath).catch(() => null); i += 1) await new Promise(resolve => setTimeout(resolve, 50));
    second.kill('SIGTERM'); await second.exited;
    result.secondStart = { event: (await log()).filter(row => row.event.startsWith('finalize')).at(-1)?.detail ?? null, intentLeft: Boolean(await fs.lstat(intentPath).catch(() => null)), stageLeft: Boolean(await fs.lstat(stage).catch(() => null)) };
    await putBack();
    result.wayBackAfterSecondStart = await startInstalledVersion();
    await fs.copyFile(kept, intentPath); await fs.chmod(intentPath, 0o600);
  } else await putBack();
  result.wayBack = await startInstalledVersion();
  await fs.rm(intentPath, { force: true });
  result.wayBackWithoutIntent = await startInstalledVersion();
  result.asExpected = result.phase === EXPECTED[scenario].phase && result.installed === (EXPECTED[scenario].installed === 'new' ? TEST_VERSION : values.installed)
    && result.wayBack.means === EXPECTED[scenario].wayBack;
  return result;
}
const version = async app => JSON.parse(await fs.readFile(path.join(app, 'Contents/Resources/e3x.json'), 'utf8')).version;

try {
  const list = values.case ? [values.case] : CASES;
  for (const scenario of list) {
    const started = Date.now();
    try { report.cases[scenario] = await rehearse(scenario); } catch (error) { report.cases[scenario] = { error: String(error.stack ?? error) }; }
    console.log(JSON.stringify({ case: scenario, seconds: (Date.now() - started) / 1000, ...report.cases[scenario] }));
    await fs.rm(path.join(root, scenario), { recursive: true, force: true });
  }
  report.passed = Object.values(report.cases).every(row => row.asExpected === true);
} finally {
  for (const child of children) child.kill('SIGKILL');
  await fs.rm(root, { recursive: true, force: true });
  await fs.writeFile(values.out, `${JSON.stringify(report, null, 2)}\n`);
}
process.exitCode = report.passed ? 0 : 1;
