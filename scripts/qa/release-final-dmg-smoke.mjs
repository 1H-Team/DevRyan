// Observational rollout: the immutable release DMG on a disposable macOS runner.
// No paid model requests, source repackaging or access to an installed profile.
// The packaged-app job (.github/workflows/packaged-app.yml) runs it on the DMG it
// builds; each check below is graded and logged by name (SMOKE_CHECKS).
import fs from 'node:fs/promises';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { fileURLToPath } from 'node:url';
import { createRunRoot, scratchParent } from './run-root.mjs';
import { reservePort, startOwnedProcess } from './process.mjs';
import { qaPackagedAppProfileEnvironment } from './launch-environment.mjs';
import { createQaUiDriver } from './ui-driver.mjs';
import { boundedDiagnostic } from './release-qualification-failure.mjs';
import { runUnderOpenCodeNode } from './opencode-node.mjs';

const execute = promisify(execFile);

/**
 * Every graded check, in the order the log names them. A check whose native
 * process this tree's packaged-app config does not require (a tree without
 * devryan-edge or devryan-ledger) is recorded as 'not-required' and passes.
 */
export const SMOKE_CHECKS = Object.freeze(['prerequisites', 'oneDmg', 'sizeCeilings', 'nativeArtifacts', 'signatures', 'ready', 'composer',
  'controller', 'edge', 'rendererSubmitted', 'rendererResponse', 'toolRoundTrip', 'ledger', 'screenshot', 'restart', 'quit', 'stopped']);
const passes = value => value === true || value === 'not-required';
export function gradeFinalDmgSmoke(evidence) {
  const failures = SMOKE_CHECKS.filter(name => !passes(evidence?.[name]));
  return { passed: failures.length === 0, failures };
}

// The shipped title helper's own instruction. Pinned to the fixture model, it
// receives the tool-proof request as untrusted data; it gets a fixed title so
// the tool responder only ever sees the session's own turns.
export const TITLE_HELPER_PROMPT = 'Generate a concise title for this coding session.';
export function createSmokeResponder(toolResponder) {
  return request => {
    const user = request.body.messages?.findLast(row => row.role === 'user');
    const text = typeof user?.content === 'string' ? user.content : (user?.content ?? []).filter(part => part.type === 'text').map(part => part.text).join('\n');
    if (text.startsWith(TITLE_HELPER_PROMPT) && !request.body.tools?.length) return { items: [{ type: 'textDelta', text: 'Synthetic final DMG smoke' }], reason: 'stop' };
    return toolResponder(request);
  };
}

/**
 * Private profile settings. Electron starts in HOME, so the workspace is a
 * native location only as a registered project, as when a user adds it. The
 * helper model is pinned to the fixture so title generation never reaches the
 * default hosted model.
 */
export function smokeSettings({ port, workspace, tuple }) {
  return { desktopLocalPort: port, desktopLanAccessEnabled: false,
    lastDirectory: workspace,
    projects: [{ id: 'final-dmg-smoke', path: workspace, label: 'Final DMG smoke' }], activeProjectId: 'final-dmg-smoke',
    helperModelSelection: { providerID: tuple.providerID, modelID: tuple.modelID, revision: 'final-dmg-smoke' },
    agentModelSelections: { builder: { providerId: tuple.providerID, modelId: tuple.modelID, variant: tuple.variant } },
    defaultAgent: 'builder', defaultModel: `${tuple.providerID}/${tuple.modelID}` };
}

/** The mounted app on the run's private HOME, XDG, temp and Electron profile, with a mock keychain. */
export function finalDmgSmokeLaunch({ mount, home, root, debugPort }, baseEnvironment = process.env) {
  const env = qaPackagedAppProfileEnvironment({ home, root }, baseEnvironment);
  return { binary: path.join(mount, 'DevRyan.app/Contents/MacOS/DevRyan'), env,
    args: [`--remote-debugging-port=${debugPort}`, `--user-data-dir=${env.DEVRYAN_ELECTRON_USER_DATA_DIR}`, '--use-mock-keychain'] };
}

/**
 * The packaged agent configuration of the private profile, beside its
 * opencode.json in ~/.config/opencode, where first launch seeds the native
 * bundle from (native-setup-seed.js): every packaged role, Council's members
 * included, on the loopback fixture. Without it the packaged Builder keeps its
 * shipped hosted model and the composer never reaches the fixture (the
 * failure that retired this smoke from the release workflow).
 */
export function smokeAgentFiles(overrides) {
  const pinned = Object.fromEntries(Object.entries(overrides).map(([name, value]) => [name, { model: value.model, variant: value.variant }]));
  return { 'devryan-agents.json': JSON.stringify({ preset: 'qa', presets: { qa: pinned }, agents: pinned }),
    '.devryan/config.json': JSON.stringify({ agentOverrides: overrides }) };
}

/**
 * The native artifacts this tree's packaged-app config requires with their
 * provenance (`<binary>.json`, or `<module>.json` for a `.wasm`), as
 * `{ id, path, provenance, executable }` with Resources-relative paths.
 */
export function requiredNativeArtifacts(config) {
  // A tree without required files (main before the Rust ledger) has none.
  const rules = config.required ?? [], required = new Map(rules.map(rule => [rule.path, rule.id]));
  return rules.filter(rule => !rule.path.endsWith('.json') && required.has(rule.path.replace(/\.wasm$/, '') + '.json'))
    .map(rule => ({ id: rule.id, path: rule.path, provenance: rule.path.replace(/\.wasm$/, '') + '.json', executable: !rule.path.endsWith('.wasm') }));
}

/** Each artifact's bytes against its provenance: name, size and SHA-256. */
export async function verifyNativeProvenance(resourcesRoot, artifacts) {
  const rows = [];
  for (const artifact of artifacts) {
    const row = { id: artifact.id, name: path.posix.basename(artifact.path), ok: false };
    try {
      const bytes = await fs.readFile(path.join(resourcesRoot, ...artifact.path.split('/')));
      const provenance = JSON.parse(await fs.readFile(path.join(resourcesRoot, ...artifact.provenance.split('/')), 'utf8'));
      row.bytes = bytes.length; row.sha256 = createHash('sha256').update(bytes).digest('hex');
      const named = provenance?.binary ?? provenance?.module;
      row.problem = named !== row.name ? 'provenance_names_another_file' : provenance.bytes !== row.bytes ? 'provenance_size_mismatch'
        : provenance.sha256 !== row.sha256 ? 'provenance_sha256_mismatch' : undefined;
      row.ok = row.problem === undefined;
    } catch (error) { row.problem = error?.code === 'ENOENT' ? 'missing' : 'unreadable'; }
    rows.push(row);
  }
  return rows;
}

// The app's main process is the bundle executable DevRyan; the bundled OpenCode controller and its writer are
// DevRyan-native-controller and DevRyan-native-writer (scripts/build-native-runtime.mjs).
const NATIVE_PROCESSES = Object.freeze({ DevRyan: 'main', 'devryan-edge': 'edge', 'devryan-ledger': 'ledger',
  'DevRyan-native-controller': 'controller', 'DevRyan-native-writer': 'writer' });
/** The roles a quit must end by itself; a Chromium helper still exiting is recorded, not graded. */
export const GRADED_QUIT_ROLES = Object.freeze(['main', 'edge', 'ledger', 'controller', 'writer']);
/**
 * `ps -axo pid=,ppid=,comm=` rows (comm is the executable path, never the
 * arguments) whose executable lies under one of `roots`: the mounted app and
 * the run's private profile. Each is classified by its executable name.
 */
export function classifyAppProcesses(psOutput, roots) {
  const rows = [];
  for (const line of psOutput.split('\n')) {
    const match = /^\s*(\d+)\s+(\d+)\s+(\/.*\S)\s*$/.exec(line);
    if (!match) continue;
    const executable = match[3], root = roots.find(prefix => executable.startsWith(prefix + '/'));
    if (!root) continue;
    rows.push({ pid: Number(match[1]), parentPid: Number(match[2]), role: NATIVE_PROCESSES[path.posix.basename(executable)] ?? 'other',
      executable: `<root${roots.indexOf(root)}>${executable.slice(root.length)}` });
  }
  return rows;
}

/** `lsof -Fpc` output as `[{ pid, command }]`. */
export function parseListeners(lsofOutput) {
  const listeners = [];
  for (const line of lsofOutput.split('\n')) {
    if (line.startsWith('p')) listeners.push({ pid: Number(line.slice(1)), command: null });
    else if (line.startsWith('c') && listeners.length) listeners.at(-1).command = line.slice(1);
  }
  return listeners.filter(row => Number.isSafeInteger(row.pid));
}

/**
 * The one-DMG contract on the build output: the release scope names exactly
 * one asset, and the output holds exactly that one DMG.
 */
export function oneDmgContract(names, expected) {
  const dmgs = names.filter(name => name.endsWith('.dmg')).sort();
  return { passed: expected.length === 1 && dmgs.length === 1 && dmgs[0] === expected[0], dmgs, expected: [...expected] };
}

/**
 * Every quit of the run (before the restart and at the end) was the app's own:
 * neither the main process nor its native processes (GRADED_QUIT_ROLES) needed
 * a signal from the harness after the SIGINT the app handles as Quit, and
 * nothing ran from the run root afterwards (what did is killed and recorded).
 * A Chromium helper still exiting when the harness looked may be signalled; it
 * is recorded, not graded. No quit observed is no evidence.
 */
export function quitsClean(quits) {
  return quits.length > 0 && quits.every(row => Array.isArray(row.signalled) && Array.isArray(row.left) && row.left.length === 0
    && !row.signalled.some(role => GRADED_QUIT_ROLES.includes(role) || role === 'unknown'));
}

/** Every required native artifact matched its provenance and the native runtime's inventory verified. */
export function nativeArtifactsPassed(artifacts, provenance, runtime) {
  return provenance.length === artifacts.length && artifacts.every(artifact => provenance.some(row => row.id === artifact.id && row.ok === true))
    && runtime?.ok === true;
}

/** devryan-edge owns every listener on the app's port, and the health route answers 200 with status ok through it. */
export function edgePassed({ listeners, status, body }) {
  return Array.isArray(listeners) && listeners.length > 0 && listeners.every(row => row.edge === true) && status === 200 && body?.status === 'ok';
}

/** The edit was published (the tool round trip) while devryan-ledger ran from the run root. */
export function ledgerPassed({ required, toolRoundTrip, ledgers }) {
  if (!required) return 'not-required';
  return toolRoundTrip === true && Array.isArray(ledgers) && ledgers.length > 0;
}

/** After the restart: ready, the composer shown, the same completed assistant row, and the edge listening again. */
export function restartPassed({ ready, composer, kept, expected, edgeRequired, edge }) {
  return ready === true && composer === true && typeof expected === 'string' && kept === expected && (!edgeRequired || edge === true);
}

/** One line per graded check for the job log, each by name. */
export function smokeChecklist(report) {
  return SMOKE_CHECKS.map(name => `${report?.[name] === 'not-required' ? 'SKIP' : passes(report?.[name]) ? 'PASS' : 'FAIL'} ${name}`
    + (report?.[name] === 'not-required' ? ': not required by this tree\'s packaged-app config' : ''));
}

export { boundedDiagnostic };

const SAFE_TOKEN = /^[A-Za-z0-9_.:/-]{1,64}$/;
/** Numbers, booleans and short identifier-like strings only, `depth` levels deep, at most 40 keys or 20 items each. */
export function safeFields(value, depth = 2) {
  if (typeof value === 'number' || typeof value === 'boolean' || value === null) return value;
  if (typeof value === 'string') return SAFE_TOKEN.test(value) ? value : undefined;
  if (!value || typeof value !== 'object' || depth === 0) return undefined;
  if (Array.isArray(value)) return value.slice(0, 20).map(item => safeFields(item, depth - 1) ?? null);
  const kept = {};
  for (const [key, item] of Object.entries(value).slice(0, 40)) {
    const safe = safeFields(item, depth - 1);
    if (safe !== undefined && SAFE_TOKEN.test(key)) kept[key] = safe;
  }
  return kept;
}

/** Journal gap count and the last runtime records' identifiers, from the private profile after shutdown. */
async function journalExcerpt(home) {
  const { collectJournalPaths, readRecordsFromPaths } = await import('../journal.mjs');
  const control = path.join(home, '.local/state/devryan/runtime-bundles');
  const selection = JSON.parse(await fs.readFile(path.join(control, 'selection.json'), 'utf8'));
  const descriptor = JSON.parse(await fs.readFile(path.join(control, 'bundles', selection.selectedBundleID, 'descriptor.json'), 'utf8'));
  const journal = path.join(descriptor.launch.webDataDirectory, 'harness/journal');
  const recent = []; let records = 0, gaps = 0;
  for await (const record of readRecordsFromPaths(await collectJournalPaths(journal))) {
    records += 1;
    if (record?.type === 'gap') gaps += 1;
    if (['lifecycle', 'control', 'connection', 'gap', 'log'].includes(record?.type)) {
      recent.push(safeFields({ type: record.type, ...Object.fromEntries(['action', 'event', 'code', 'reason', 'stage', 'source', 'level']
        .map(key => [key, record.payload?.[key] ?? record[key]])) }, 1));
      if (recent.length > 25) recent.shift();
    }
  }
  return { records, gaps, recent };
}

export async function smokeFinalDmg({ dmg, report, timeoutMs = 120000 }) {
  if (!path.isAbsolute(dmg || '') || !path.isAbsolute(report || '') || !Number.isSafeInteger(timeoutMs) || timeoutMs < 10000 || timeoutMs > 180000) throw new Error('Absolute --dmg and --report paths and a bounded timeout are required');
  const evidence = { schemaVersion: 2, kind: 'release-final-dmg-smoke', sourceRevision: process.env.GITHUB_SHA ?? null,
    runID: process.env.GITHUB_RUN_ID ?? null, runAttempt: process.env.GITHUB_RUN_ATTEMPT ?? null,
    ...Object.fromEntries(SMOKE_CHECKS.map(name => [name, false])), phase: 'prerequisites', observational: true };
  let root, app, start, cdp, provider, sessionID, home, workspace, evaluate, port, mounted = false, edgeRequired = false, ledgerRequired = false;
  const quits = [];
  const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
  const capture = async (connection, name) => {
    const shot = await connection.send('Page.captureScreenshot', { format: 'png' }, { timeoutMs: 5000 });
    await fs.mkdir(path.dirname(report), { recursive: true });
    await fs.writeFile(path.join(path.dirname(report), name), Buffer.from(shot.data, 'base64'));
  };
  // Processes whose executable lies in the run root: the mounted app and everything its private profile holds.
  const appProcesses = async () => classifyAppProcesses((await execute('/bin/ps', ['-axo', 'pid=,ppid=,comm='],
    { env: { ...process.env, LC_ALL: 'C' }, timeout: 5000, maxBuffer: 8 * 1024 * 1024 })).stdout, [root.dir]);
  // The listener on the app's port must be devryan-edge, and it must answer.
  const checkEdge = async () => {
    const processes = await appProcesses(), edges = new Set(processes.filter(row => row.role === 'edge').map(row => row.pid));
    const listed = await execute('/usr/sbin/lsof', ['-nP', '-a', `-iTCP:${port}`, '-sTCP:LISTEN', '-Fpc'], { timeout: 5000 }).catch(error => ({ stdout: error?.stdout ?? '' }));
    const listeners = parseListeners(listed.stdout).map(row => ({ command: row.command, edge: edges.has(row.pid) }));
    const answer = await fetch(`http://127.0.0.1:${port}/api/health`, { signal: AbortSignal.timeout(5000) })
      .then(async response => ({ status: response.status, body: await response.json().catch(() => null) }), () => ({ status: null, body: null }));
    const observed = { listeners, status: answer.status, body: safeFields(answer.body, 1) };
    return { ...observed, ok: edgePassed(observed) };
  };
  const waitReady = async deadline => {
    const { CdpConnection } = await import('./cdp.mjs');
    let observed = null;
    while (Date.now() < deadline) {
      app.check();
      try {
        if (!cdp) {
          const targets = await (await fetch(`http://127.0.0.1:${evidence.debugPort}/json/list`, { signal: AbortSignal.timeout(1000) })).json();
          const target = targets.find(row => row.type === 'page' && /^http:\/\/127\.0\.0\.1:\d+\//.test(row.url) && row.webSocketDebuggerUrl);
          if (target) cdp = await CdpConnection.connect(target.webSocketDebuggerUrl);
        }
        if (cdp) {
          observed = await evaluate(cdp, `(async()=>{const r=await fetch('/api/health');const h=await r.json();return {ready:r.ok&&h.isOpenCodeReady===true,
            composer:[...document.querySelectorAll('[contenteditable="true"],textarea')].some(e=>{const b=e.getBoundingClientRect();return b.width>0&&b.height>0;})};})()`, { timeoutMs: 5000 });
          if (observed?.ready === true && observed?.composer === true) break;
        }
      } catch { cdp?.close(); cdp = null; }
      await sleep(250);
    }
    return { ready: observed?.ready === true, composer: observed?.composer === true };
  };
  // A quit is clean when the app's own shutdown ended every process: no
  // descendant needed a signal and nothing runs from the run root afterwards.
  const quitApp = async () => {
    const owned = app; app = null;
    cdp?.close(); cdp = null;
    // Roles before the quit, so a signal the harness had to send is attributed.
    const roles = new Map((await appProcesses().catch(() => [])).map(row => [row.pid, row.role]));
    if (owned.child.pid) roles.set(owned.child.pid, 'main');
    let cleanup;
    try { cleanup = await owned.stop(); } catch (error) { quits.push({ stopFailed: true }); throw error; }
    let left = [];
    for (const deadline = Date.now() + 15000; ;) {
      left = await appProcesses();
      if (!left.length || Date.now() >= deadline) break;
      await sleep(250);
    }
    // Whatever still runs from the run root is killed here, and recorded: the quit is not clean.
    for (const row of left) { try { process.kill(row.pid, 'SIGKILL'); } catch { /* already gone */ } }
    quits.push({ signalled: cleanup.signals.map(row => roles.get(row.pid) ?? 'unknown'), left: left.map(row => row.role),
      killed: left.map(row => row.role), exitCode: cleanup.exitCode, exitSignal: cleanup.exitSignal });
  };
  try {
    // A local invocation must never register a production app or inspect a user's keychain.
    if (process.platform !== 'darwin' || process.arch !== 'arm64' || process.env.GITHUB_ACTIONS !== 'true') throw new Error('disposable_runner_required');
    const consoleUser = (await execute('/usr/bin/stat', ['-f', '%u', '/dev/console'], { timeout: 5000 })).stdout.trim();
    await execute('/bin/launchctl', ['print', `gui/${process.getuid()}`], { timeout: 5000, maxBuffer: 1024 * 1024 });
    if (consoleUser !== String(process.getuid())) throw new Error('gui_console_unavailable');
    evidence.prerequisites = true;
    root = createRunRoot({ parent: scratchParent('release-dmg-smoke'), owner: 'release-final-dmg-smoke', onInterrupt: async () => {
      cdp?.close();
      try { await app?.stop(); } finally {
        await provider?.close().catch(() => {});
        if (mounted) await execute('/usr/bin/hdiutil', ['detach', path.join(root.dir, 'mount'), '-force'], { timeout: 15000 }).catch(() => {});
        await fs.mkdir(path.dirname(report), { recursive: true });
        await fs.writeFile(report, JSON.stringify({ ...evidence, passed: false, phase: 'interrupted', failures: ['interrupted'] }, null, 2) + '\n');
      }
    } });
    home = path.join(root.dir, 'home'); workspace = path.join(root.dir, 'workspace'); const mount = path.join(root.dir, 'mount');
    for (const directory of [home, workspace, mount]) await fs.mkdir(directory, { recursive: true });
    evidence.dmgSha256 = createHash('sha256').update(await fs.readFile(dmg)).digest('hex');
    evidence.phase = 'mount';
    await execute('/usr/bin/hdiutil', ['attach', '-readonly', '-nobrowse', '-mountpoint', mount, dmg], { timeout: 30000 });
    mounted = true;
    const appPath = path.join(mount, 'DevRyan.app'), resources = path.join(appPath, 'Contents/Resources');
    const { checkPackagedApp, loadPackagedAppConfig } = await import('../check-packaged-app.mjs');
    const config = await loadPackagedAppConfig();
    // The one-DMG contract: the build output holds exactly the release's one asset name for the packaged version.
    evidence.phase = 'one-dmg';
    const { releaseAssetNames } = await import('../../packages/electron/release-assets.mjs');
    const info = JSON.parse((await execute('/usr/bin/plutil', ['-convert', 'json', '-o', '-', path.join(appPath, 'Contents/Info.plist')], { timeout: 10000 })).stdout);
    evidence.oneDmgDetail = oneDmgContract(await fs.readdir(path.dirname(dmg)), releaseAssetNames('desktop-macos-arm64', info.CFBundleShortVersionString));
    evidence.oneDmg = evidence.oneDmgDetail.passed;
    // The shipped bytes against the packaged-app config: forbidden content, required files and the size ceilings.
    evidence.phase = 'size-ceilings';
    const packaged = checkPackagedApp({ appPath, config, arch: 'arm64' });
    evidence.sizes = { sizes: packaged.sizes, ceiling: packaged.ceiling, oversized: packaged.oversized,
      violations: packaged.violations.map(row => row.id), missing: (packaged.missing ?? []).map(row => row.id) };
    evidence.sizeCeilings = packaged.ok;
    // Every native binary and module the config requires, against its provenance, and the native runtime's inventory.
    evidence.phase = 'native-artifacts';
    const artifacts = requiredNativeArtifacts(config);
    edgeRequired = artifacts.some(row => row.id === 'edge-native-binary'); ledgerRequired = artifacts.some(row => row.id === 'ledger-native-binary');
    const provenance = await verifyNativeProvenance(resources, artifacts);
    const { verifySupportedRevertRuntimeArtifacts } = await import('../verify-revert-runtime-artifacts.mjs');
    const runtime = await verifySupportedRevertRuntimeArtifacts({ directory: path.join(resources, 'revert-runtime') })
      .then(() => ({ ok: true }), error => ({ ok: false, problem: boundedDiagnostic(error?.message, root.dir) }));
    evidence.native = { artifacts: provenance, runtime };
    evidence.nativeArtifacts = nativeArtifactsPassed(artifacts, provenance, runtime);
    evidence.phase = 'signatures';
    const signed = [];
    for (const target of [appPath, ...artifacts.filter(row => row.executable).map(row => path.join(resources, ...row.path.split('/')))]) {
      const args = target === appPath ? ['--verify', '--deep', '--strict', target] : ['--verify', '--strict', target];
      signed.push({ target: target === appPath ? 'DevRyan.app --deep' : path.basename(target),
        ok: await execute('/usr/bin/codesign', args, { timeout: 300000 }).then(() => true, () => false) });
    }
    evidence.signatureDetail = signed;
    evidence.signatures = signed.every(row => row.ok);
    port = await reservePort(); evidence.debugPort = await reservePort();
    const { createRuntimeUiProvider, createRuntimeUiResponder, runtimeUiAgentOverrides, runtimeUiConfiguration, runtimeUiToolPrompt, runtimeUiTuple } = await import('./native-backend-ui-diagnostic.mjs');
    provider = await createRuntimeUiProvider({ generation: 2, directory: workspace, packetDelayMs: 0,
      fixtureResponder: createSmokeResponder(createRuntimeUiResponder({ generation: 2, directory: workspace })) });
    const configuration = runtimeUiConfiguration(provider.baseURL);
    const configDirectory = path.join(home, '.config/opencode');
    await fs.mkdir(configDirectory, { recursive: true });
    // Ordinary imported custom-provider and agent configuration, not a QA runtime hook.
    await fs.writeFile(path.join(configDirectory, 'opencode.json'), JSON.stringify(configuration));
    for (const [file, bytes] of Object.entries(smokeAgentFiles(runtimeUiAgentOverrides()))) {
      await fs.mkdir(path.dirname(path.join(configDirectory, file)), { recursive: true });
      await fs.writeFile(path.join(configDirectory, file), bytes);
    }
    await fs.mkdir(path.join(workspace, 'src'));
    await fs.writeFile(path.join(workspace, 'src/tasks.mjs'), 'export const tasks = [];\n');
    const data = path.join(home, '.config/devryan');
    await fs.mkdir(data, { recursive: true });
    await fs.writeFile(path.join(data, 'settings.json'), JSON.stringify(smokeSettings({ port, workspace, tuple: runtimeUiTuple })));
    const launch = finalDmgSmokeLaunch({ mount, home, root: root.dir, debugPort: evidence.debugPort }), { env } = launch;
    await execute('/usr/bin/git', ['init', '--quiet', '--initial-branch=main', '--template='], { cwd: workspace, env, timeout: 10000 });
    evidence.phase = 'first-ready';
    start = () => startOwnedProcess(launch.binary, launch.args, { cwd: workspace, env });
    app = start();
    evaluate = (await import('./cdp.mjs')).evaluate;
    Object.assign(evidence, await waitReady(Date.now() + timeoutMs));
    if (evidence.ready && evidence.composer) {
      await capture(cdp, 'first-ready.png');
      // The bundled OpenCode controller started (health reports it ready) and runs from the app's own artifacts.
      evidence.phase = 'controller';
      evidence.processes = (await appProcesses()).filter(row => row.role !== 'other').map(({ role, executable }) => ({ role, executable }));
      evidence.controller = evidence.processes.some(row => row.role === 'controller');
      evidence.phase = 'edge';
      evidence.edgeDetail = await checkEdge();
      evidence.edge = edgeRequired ? evidence.edgeDetail.ok : 'not-required';
      evidence.phase = 'renderer-submit';
      const ui = createQaUiDriver(cdp, { timeoutMs: 60000, checkAlive: () => { app.check(); provider.check(); } });
      // Native input and the shipped Send control exercise React's ordinary
      // composer/session/subscription path. API requests below only observe it.
      await ui.send(runtimeUiToolPrompt);
      evidence.rendererSubmitted = true;
      sessionID = await ui.waitExpression('UI-created session', `new URL(location.href).searchParams.get('session')`);
      evidence.sessionCreated = true;
      evidence.phase = 'tool-round-trip';
      const completedRow = `(async()=>{const r=await fetch('/api/session/'+encodeURIComponent(${JSON.stringify(sessionID)})+'/message?directory='+encodeURIComponent(${JSON.stringify(workspace)}));
          if(!r.ok)return false;const rows=await r.json();const parts=rows.flatMap(row=>row.parts??[]);
          const final=rows.find(row=>row.info?.role==='assistant'&&row.info?.time?.completed&&row.parts?.some(p=>p.type==='text'&&p.text?.includes('DevRyan tools complete.')));
          return final&&rows.some(row=>row.info?.role==='user'&&row.parts?.some(p=>p.type==='text'&&p.text===${JSON.stringify(runtimeUiToolPrompt)}))
            && ['read','write'].every(tool=>parts.some(p=>p.type==='tool'&&p.tool===tool&&p.state?.status==='completed'))?final.info.id:null;})()`;
      let responseMessageID = null;
      const toolDeadline = Date.now() + 60000;
      while (Date.now() < toolDeadline) {
        app.check(); provider.check();
        const completed = await evaluate(cdp, completedRow, { timeoutMs: 5000 });
        if (completed) {
          evidence.toolRoundTrip = await fs.readFile(path.join(workspace, 'runtime-ui-proof.txt'), 'utf8').catch(() => '') === 'DevRyan actual backend publication\n';
          if (evidence.toolRoundTrip) { responseMessageID = completed; break; }
        }
        await sleep(250);
      }
      if (!evidence.toolRoundTrip) evidence.errorCode = 'fixture_tool_round_trip_incomplete';
      // The write was published through the native ledger: devryan-ledger ran from the package for this edit.
      evidence.phase = 'ledger';
      const ledgers = (await appProcesses()).filter(row => row.role === 'ledger');
      evidence.ledgerProcesses = ledgers.map(row => row.executable);
      evidence.ledger = ledgerPassed({ required: ledgerRequired, toolRoundTrip: evidence.toolRoundTrip, ledgers });
      if (responseMessageID) {
        evidence.phase = 'renderer-response';
        // The user's prompt contains the final phrase too: require the actual
        // completed assistant row to be visible, not a body-wide text match.
        await ui.waitVisibleText('DevRyan tools complete.', `[data-message-id=${JSON.stringify(responseMessageID)}]`);
        evidence.rendererResponse = true;
      }
      evidence.phase = 'screenshot';
      await capture(cdp, 'conversation.png');
      evidence.screenshot = true;
      if (responseMessageID) {
        // Quit, start again on the same profile: ready, the conversation kept, the edge listening again.
        evidence.phase = 'restart';
        await quitApp();
        app = start();
        const again = await waitReady(Date.now() + timeoutMs);
        const kept = again.ready ? await evaluate(cdp, completedRow, { timeoutMs: 5000 }) : null;
        const edgeAgain = again.ready ? await checkEdge() : { ok: false };
        evidence.restartDetail = { ...again, sessionKept: kept === responseMessageID, edge: edgeAgain.ok };
        evidence.restart = restartPassed({ ...again, kept, expected: responseMessageID, edgeRequired, edge: edgeAgain.ok });
        if (evidence.restart) await capture(cdp, 'restarted.png');
      }
    }
  } catch (error) {
    evidence.errorCode = ['disposable_runner_required', 'gui_console_unavailable'].includes(error.message) ? error.message
      : evidence.phase === 'tool-round-trip' ? 'fixture_tool_round_trip_failed' : `release_dmg_${evidence.phase.replaceAll('-', '_')}_failed`;
    evidence.error = { name: boundedDiagnostic(error?.name), code: boundedDiagnostic(error?.code ?? ''), message: boundedDiagnostic(error?.message, root?.dir) };
  } finally {
    const failed = !SMOKE_CHECKS.filter(name => !['quit', 'stopped'].includes(name)).every(name => passes(evidence[name]));
    if (cdp && failed) {
      // Bounded evidence from the still-running app: what it showed, the session's
      // turns and tool states, and its diagnostic counters.
      try { await capture(cdp, 'failure.png'); evidence.failureScreenshot = true; } catch { evidence.failureScreenshot = false; }
      evidence.diagnostics = await evaluate(cdp, `(async()=>{const out={};
        const status=await fetch('/api/diagnostics/status').catch(()=>null);out.diagnosticsStatus=status?.status??null;
        if(status?.ok)out.diagnostics=await status.json().catch(()=>null);
        const id=${JSON.stringify(sessionID ?? null)};
        if(id){const r=await fetch('/api/session/'+encodeURIComponent(id)+'/message?directory='+encodeURIComponent(${JSON.stringify(workspace ?? '')})).catch(()=>null);
          out.messagesStatus=r?.status??null;
          if(r?.ok){const rows=await r.json();out.messages=rows.slice(-12).map(row=>({role:row.info?.role,completed:Boolean(row.info?.time?.completed),
            error:row.info?.error?.name??null,parts:(row.parts??[]).slice(0,20).map(p=>p.type==='tool'?'tool:'+p.tool+':'+p.state?.status:p.type)}));}}
        return out;})()`, { timeoutMs: 5000 }).then(value => safeFields(value, 4)).catch(error => ({ unavailable: boundedDiagnostic(error?.message, root?.dir) }));
    }
    cdp?.close();
    evidence.lastPhase = evidence.phase;
    evidence.phase = 'cleanup';
    const cleanupFailures = [];
    try { if (app) { await quitApp(); evidence.stopped = true; } } catch (error) { cleanupFailures.push({ step: 'app', message: boundedDiagnostic(error?.message, root?.dir) }); }
    evidence.quits = quits;
    evidence.quit = quitsClean(quits);
    if (provider) {
      // close() rethrows a failure the fixture recorded during the run; that is
      // round-trip evidence, not a cleanup failure.
      let recorded = null;
      try { provider.check(); } catch (error) { recorded = error; }
      evidence.providerRequests = provider.observations.length;
      evidence.providerErrors = [...new Set(provider.observations.map(row => row.error).filter(Boolean))].map(code => boundedDiagnostic(code)).slice(0, 10);
      if (recorded) evidence.providerFailure = boundedDiagnostic(recorded.code ?? recorded.message, root?.dir);
      try { await provider.close(); } catch (error) { if (!recorded) cleanupFailures.push({ step: 'provider', message: boundedDiagnostic(error?.code ?? error?.message, root?.dir) }); }
    }
    if (mounted) {
      try { await execute('/usr/bin/hdiutil', ['detach', path.join(root.dir, 'mount'), '-force'], { timeout: 15000 }); }
      catch (error) { cleanupFailures.push({ step: 'detach', code: error?.code ?? null, message: boundedDiagnostic(error?.stderr || error?.message, root?.dir) }); }
    }
    if (failed && home) evidence.journal = await journalExcerpt(home).catch(error => ({ unavailable: boundedDiagnostic(error?.code ?? error?.message, root?.dir) }));
    if (cleanupFailures.length) { evidence.cleanupFailed = true; evidence.cleanupFailures = cleanupFailures; }
    Object.assign(evidence, gradeFinalDmgSmoke(evidence));
    if (evidence.cleanupFailed) { evidence.passed = false; evidence.failures.push('cleanup'); }
    evidence.phase = 'complete';
    await fs.mkdir(path.dirname(report), { recursive: true });
    await fs.writeFile(report, JSON.stringify(evidence, null, 2) + '\n');
    root?.finish(evidence.passed ? 'passed' : 'failed');
  }
  return evidence;
}

/**
 * One line for the job log and summary. Until the gate variable is set the
 * smoke is quarantined: a failure is a tracked defect that does not block
 * publication, reported as a warning rather than a red job.
 */
export function smokeSummary(report, { gated = false } = {}) {
  if (report?.passed === true) return { level: 'notice', text: `Final-DMG smoke passed for sha256:${report.dmgSha256 ?? 'unknown'}.` };
  const failures = (report?.failures ?? []).join(', ') || 'no report';
  const code = /^[a-z_]{1,64}$/.test(report?.errorCode ?? '') ? report.errorCode : null;
  const detail = [code, report?.error?.message && boundedDiagnostic(report.error.message)].filter(Boolean).join(': ');
  const reason = `${failures}${detail ? ` (${detail})` : ''}`;
  return gated ? { level: 'error', text: `Final-DMG smoke failed: ${reason}. Publication is blocked.` }
    : { level: 'warning', text: `Final-DMG smoke is quarantined as a tracked defect (docs/RELEASE_PIPELINE.md, "Final-DMG smoke"); it failed: ${reason}. Publication is not blocked.` };
}

/**
 * The command-line entry: its exit code. The diagnostic it loads imports OpenCode 2.6, which a
 * Node 22 runner cannot parse, so it re-runs under Electron's Node and exits with that run's code.
 */
export async function runFinalDmgSmokeEntry(args, { rerun = runUnderOpenCodeNode, smoke = smokeFinalDmg,
  write = text => process.stdout.write(text), script = fileURLToPath(import.meta.url) } = {}) {
  if (args.length !== 4 || args[0] !== '--dmg' || args[2] !== '--report') throw new Error('Usage: release-final-dmg-smoke.mjs --dmg <absolute DMG> --report <absolute JSON>');
  const rerunCode = rerun(script, args);
  if (rerunCode !== null) return rerunCode;
  const result = await smoke({ dmg: args[1], report: args[3] });
  for (const line of smokeChecklist(result)) write(`[final-dmg-smoke] ${line}\n`);
  write(JSON.stringify({ passed: result.passed, failures: result.failures }) + '\n');
  return result.passed ? 0 : 1;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url) && process.argv[2] === '--summary') {
  const report = await fs.readFile(process.argv[3] ?? '', 'utf8').then(JSON.parse, () => null);
  const { level, text } = smokeSummary(report, { gated: process.env.DEVRYAN_FINAL_DMG_SMOKE_GATE === 'qualified-3-runs' });
  console.log(`::${level}::${text}`);
  if (process.env.GITHUB_STEP_SUMMARY) await fs.appendFile(process.env.GITHUB_STEP_SUMMARY, `### Final-DMG smoke\n\n${text}\n`);
} else if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = await runFinalDmgSmokeEntry(process.argv.slice(2));
}
