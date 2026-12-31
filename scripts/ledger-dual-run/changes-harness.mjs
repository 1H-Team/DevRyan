// The change-runtime mode of the dual run (`dual-run-harness.mjs
// --service=changes`, plan package X2d-1, design file 36 §3): each scenario
// is recorded at the seam of the reference session change runtime
// (changes-recorder.mjs) and replayed against the change service's line
// protocol (changes-process.mjs: arm A; the native service later), each run on
// a fresh twin of the scenario's fixture at the same stage path; crash points
// run twice and the two recoveries are compared; a contention row puts two
// service processes on one store; planted differences must each be caught by
// the check that names them; the census and the coverage report close the
// run, which fails on a method, observer or crash point never exercised.
import { spawn } from 'node:child_process';
import { cpSync, existsSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import fs from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { decodeValue } from './dual-run-codec.mjs';
import { freshStage, parkStage } from './dual-run.mjs';
import { armEnvironment, shimEnvironment } from './dual-run-runner.mjs';
import { CHECKS, compareCalls, compareRuns, createDifferences, gitCensus, snapshotRun } from './changes-compare.mjs';
import { CHANGES_PROCESS, ChangeServiceProcess, recordedCalls, replayChanges } from './changes-replay.mjs';
import { CHANGE_SCENARIOS, CRASH_POINTS, STORE, applyFx, changeOptions, changeScenario } from './changes-scenarios.mjs';
import { CHANGE_OBSERVERS, OPEN_METHOD } from './changes-service.mjs';
import { PORTED_METHODS, runChangeSegments, runChangeSegmentsBack } from './changes-segments.mjs';
import { CHANGE_RULES, REMOVED_METHODS, codeUnitRelease, createRuleJudge } from './release-rules.mjs';
import { changesReferenceLib, releaseSelected } from '../ledger-native/ledger-reference.mjs';
import { provisionLedger } from '../ledger-native/host-fixture.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const RECORDER = path.join(here, 'changes-recorder.mjs');
const EMPTY_TREE = '4b825dc642cb6eb9a060e54bf8d69288fbee4904';
/** Replays of a concurrent scenario made to meet the recording's commit order. */
export const CONCURRENT_ATTEMPTS = 10;
const wait = (ms) => new Promise((resolve) => { setTimeout(resolve, ms); });
const summarize = (differences, limit = 6) => differences.slice(0, limit).map((difference) => `${difference.check} | ${difference.where} | ${JSON.stringify(difference.detail).slice(0, 300)}`);

/**
 * Planted differences (file 36 §6, X2d-1): each a copy of the reference with
 * one change, the scenario that exposes it and the check that must name it.
 */
export const CHANGE_PLANTS = Object.freeze([
  { id: 'json-key-order', check: 'store-records', scenario: 'S1', file: 'session-changes.js', what: 'an operation record written with its keys in another order',
    old: 'const value = { ...op }; delete value.changes;', new: 'const { id: recordID, ...rest } = op; const value = { ...rest, id: recordID }; delete value.changes;' },
  { id: 'locale-order', check: 'store-records', scenario: 'S2', file: 'session-changes-receipts.js', what: 'receipt patches in the locale\'s order (the receipt fingerprint)',
    old: 'const byFile = (left, right) => left.file < right.file ? -1 : left.file > right.file ? 1 : 0;', new: 'const byFile = (left, right) => left.file.localeCompare(right.file);' },
  { id: 'stat-cache-unflushed', check: 'storage-files', scenario: 'S1', file: 'session-changes-snapshot.js', what: 'a stat-cache page never flushed',
    old: '  const tree = await makeChangeTree(repo, entries(), { deadline });\n  await cache.flush();', new: '  const tree = await makeChangeTree(repo, entries(), { deadline });' },
  { id: 'diff-page-boundary', check: 'call-result', scenario: 'S6', file: 'session-changes.js', what: 'a diff page one byte longer',
    old: 'let start = 0, length = Math.min(DIFF_BYTES, bytesRead);', new: 'let start = 0, length = Math.min(DIFF_BYTES + 1, bytesRead);' },
  { id: 'restore-before-verify', check: 'callbacks', scenario: 'S7', file: 'session-changes.js', what: 'restore writes (restoreOwned) before it verifies the proof',
    old: "    if (!options.restoreOwned) throw failure('mutation_runtime_unsupported');\n    const selection = await serialize(directory, async () => {",
    new: "    if (!options.restoreOwned) throw failure('mutation_runtime_unsupported');\n    await options.restoreOwned({ directory: requested, sessionID: rootSessionID, revision, redo, calls: [], proof: restoreProof });\n    const selection = await serialize(directory, async () => {" },
  { id: 'extra-hash-object', check: 'git-census', scenario: 'S1', file: 'session-changes-snapshot.js', what: 'one more hash-object per captured file',
    old: '      const regular = observed.filter((entry) => entry.stat.isFile() && !entry.oid);',
    new: "      const regular = observed.filter((entry) => entry.stat.isFile() && !entry.oid);\n      for (const entry of regular) await repo.run(['hash-object', '--no-filters', path.join(repo.directory, entry.file)]);" },
]);

/** A copy of `libDir` with one plant applied, under the run root. */
export function buildPlant(workspace, plant, libDir) {
  const target = path.join(workspace.dir, 'plants', plant.id, 'lib');
  cpSync(libDir, target, { recursive: true });
  const file = path.join(target, plant.file), source = readFileSync(file, 'utf8');
  if (source.split(plant.old).length !== 2) throw new Error(`plant ${plant.id}: its anchor is not found exactly once in ${plant.file}`);
  writeFileSync(file, source.replace(plant.old, plant.new));
  return target;
}

// ------------------------------------------------------------------ runs
/** A run's shim logs, emptied: the shim appends, and a replayed label (a concurrent scenario's retries) starts again. */
const logFiles = (workspace, label) => {
  const logs = { git: path.join(workspace.dir, 'audit', `${label}.git`), census: path.join(workspace.dir, 'audit', `${label}.census`) };
  for (const file of Object.values(logs)) rmSync(file, { force: true });
  return logs;
};
/** The environment of a service or recorder on `stage`: the arm's, the git shim first on PATH, the change store's lock folder. */
export function serviceEnvironment(workspace, stage, { logs, crash, sleeper, extra = {} } = {}) {
  const shim = shimEnvironment({ bin: workspace.bin, log: logs?.git, census: logs?.census, crash: crash?.ref ? crash.ref : undefined });
  return armEnvironment(stage, { ...shim, LEDGER_DUAL_RUN_GIT_LOCK_DIR: path.join(stage, STORE, 'locks'),
    ...(crash?.command ? { LEDGER_DUAL_RUN_GIT_CRASH_COMMAND: crash.command } : {}),
    ...(sleeper ? { CHANGES_SLEEPER_PID: String(sleeper) } : {}), ...extra });
}

const runRecorder = (stage, env, job) => new Promise((resolve, reject) => {
  const child = spawn(process.execPath, [RECORDER], { cwd: stage, env: { ...env, CHANGES_RECORDER: JSON.stringify({ stage, ...job }) }, stdio: ['ignore', 'inherit', 'inherit'] });
  child.on('error', reject);
  child.on('exit', (code) => (code === 0 ? resolve() : reject(new Error(`changes recorder (${job.mode} ${job.scenario}) exited ${code}`))));
});

/** Builds a scenario's fixture once at the stage path, then keeps it aside; `place(stage)` clones it into a stage. */
export async function prepareChangeFixture(workspace, scenario, { libDir, sleeper }) {
  const template = path.join(workspace.dir, 'fixtures', scenario.id);
  await fs.rm(template, { recursive: true, force: true });
  await fs.mkdir(template, { recursive: true, mode: 0o700 });
  const stage = await freshStage(workspace);
  const tools = { prepareStore: (name) => runRecorder(stage, serviceEnvironment(workspace, stage, { sleeper }), { mode: 'fixture', scenario: name, libDir }) };
  await scenario.fixture(stage, tools);
  for (const name of await fs.readdir(stage)) if (!['home', 'tmp'].includes(name)) await fs.rename(path.join(stage, name), path.join(template, name));
  return { template, place: async (target) => { for (const name of await fs.readdir(template)) cpSync(path.join(template, name), path.join(target, name), { recursive: true, verbatimSymlinks: true, preserveTimestamps: true }); } };
}

/** Records a scenario on a fresh twin: `{ recording, dir, logs }`. */
export async function recordChanges(workspace, scenario, fixture, { libDir, sleeper, label = `${scenario.id}-record` }) {
  const stage = await freshStage(workspace);
  await fixture.place(stage);
  const logs = logFiles(workspace, label), out = path.join(workspace.dir, 'audit', `${label}.json`);
  await fs.mkdir(path.dirname(out), { recursive: true });
  await runRecorder(stage, serviceEnvironment(workspace, stage, { logs, sleeper }), { mode: 'record', scenario: scenario.id, out, libDir });
  const recording = JSON.parse(readFileSync(out, 'utf8'));
  const dir = await parkStage(workspace, label);
  return { recording, dir, logs, stage, pids: [recording.servicePid] };
}

/** Replays a recording on a fresh twin: `{ run, dir, logs, pids }`. */
export async function replayOn(workspace, scenario, fixture, recording, { label, libDir, command, args, crash, sleeper }) {
  const stage = await freshStage(workspace);
  await fixture.place(stage);
  const logs = logFiles(workspace, label);
  const env = serviceEnvironment(workspace, stage, { logs, crash: crash?.env, sleeper });
  const run = await replayChanges({ stage, recording, scenario, env, libDir, command, args, crash: crash && { seq: crash.seq, armFile: crash.armFile } });
  const dir = await parkStage(workspace, label);
  return { run, dir, logs, stage, pids: run.pids };
}

const recordingOutcomes = (recording) => Object.fromEntries(recordedCalls(recording).map((call) => [call.seq,
  { ok: call.ok, ...(call.ok ? { value: call.value } : { error: call.error }), steps: call.steps, callbacks: call.callbacks, streams: call.streams }]));
const callLabel = (recording) => { const calls = new Map(recordedCalls(recording).map((call) => [String(call.seq), call])); return (seq) => `#${seq} ${calls.get(String(seq))?.method ?? '?'}`; };

/**
 * Compares two runs of one recording (each `{ calls, dir, logs, pids, methods }`;
 * `methods` compared when both name them: every one of the first run's must be
 * in the second). `plant` changes the second run's `{ calls, methods, state }`
 * first (a rule's planted defect, release-rules.mjs).
 */
export async function compareChangeRuns({ recording, first, second, crashed = false, plant }) {
  const differences = createDifferences();
  const a = await snapshotRun(first.dir, { pids: first.pids }), b = await snapshotRun(second.dir, { pids: second.pids });
  if (plant) {
    second = { ...second, calls: structuredClone(second.calls), methods: second.methods && [...second.methods] };
    const [{ state } = { state: new Map() }] = b.repositories.values();
    plant({ calls: second.calls, methods: second.methods, state });
  }
  compareCalls(first.calls, second.calls, differences, { label: callLabel(recording) });
  if (first.methods && second.methods) {
    const missing = [OPEN_METHOD, ...first.methods.map((method) => `changes.${method}`)].filter((method) => !second.methods.includes(method)).map((method) => method.replace(/^changes\./, ''));
    if (missing.length) differences.add('call-result', 'ready', { missing });
  }
  const extra = compareRuns({ a, b, differences, crashed, logs: { stage: recording.stage, a: first.logs, b: second.logs } });
  return { differences: differences.list, snapshots: { a, b }, ...extra };
}

/**
 * A row's comparison for the rule judge (release-rules.mjs): the candidate
 * against the release's run (`plain`), or against the code-unit release's
 * (`ordered()`, run once, when asked for).
 */
export function ruleComparison({ recording, plain, candidate, ordered, crashed = false }) {
  let second = null;
  const orderedRun = async () => (second ??= await ordered());
  const compare = async ({ ordered: byCodeUnit, plant }) => (await compareChangeRuns({ recording, crashed, plant, second: candidate,
    first: byCodeUnit ? { ...await orderedRun(), methods: plain.methods } : plain })).differences;
  compare.referencesDiffer = async () => (await compareChangeRuns({ recording, crashed, first: { ...plain, methods: undefined }, second: await orderedRun() })).differences.length > 0;
  return compare;
}

// ------------------------------------------------------------------ census
/** Every change error code in the runtime's source (`failure('…')`, `changeError('…')`). */
export async function errorCodes(libDir) {
  const codes = new Set();
  for (const name of (await fs.readdir(libDir)).filter((file) => /^session-changes(-[a-z]+)?\.js$/.test(file) && !file.includes('host') && !file.includes('tools'))) {
    const source = await fs.readFile(path.join(libDir, name), 'utf8');
    for (const match of source.matchAll(/(?:failure|changeError)\('([a-z_]+)'/g)) codes.add(match[1]);
  }
  return [...codes].sort();
}
const add = (counts, key, by = 1) => { counts[key] = (counts[key] ?? 0) + by; };
/** One scenario's census from its recording and the first run's snapshot and logs. */
export function censusOf(recording, snapshot, logs) {
  const census = { calls: {}, refused: {}, callbacks: {}, errors: {}, git: gitCensus(logs.census), refs: {}, store: {}, files: {}, restores: 0 };
  for (const call of recordedCalls(recording)) {
    add(call.ok ? census.calls : census.refused, call.method);
    if (!call.ok && call.error?.code) add(census.errors, call.error.code);
    for (const callback of call.callbacks ?? []) {
      add(census.callbacks, callback.observer);
      if (callback.observer === 'restoreOwned') census.restores += 1;
      const code = decodeValue(callback.args)?.[0]?.code;
      if (callback.observer === 'onDiagnostic' && typeof code === 'string') add(census.errors, code);
    }
  }
  for (const line of readFileSync(logs.git, 'utf8').split('\n').filter((entry) => entry.startsWith('after\t'))) {
    const ref = / update-ref (?:-d )?(\S+)/.exec(line)?.[1] ?? '?';
    add(census.refs, ref === 'refs/devryan/state' ? 'state moves' : ref.startsWith('refs/devryan/trees/') ? (line.includes(' -d ') ? 'tree refs deleted' : 'tree refs created') : ref);
  }
  for (const repository of snapshot.repositories.values()) for (const key of repository.state.keys()) add(census.store, key.split('/')[0]);
  for (const [relative, entry] of snapshot.files) {
    if (entry.type !== 'file' || !relative.startsWith(`${STORE}/`)) continue;
    add(census.files, /\/stat-cache\//.test(relative) ? 'stat-cache pages' : /\/diffs\//.test(relative) ? 'diff files' : /^store\/records\//.test(relative) ? 'V1 records'
      : /^store\/locks\//.test(relative) ? 'locks left' : /\/git\//.test(relative) ? 'git files' : 'other');
  }
  return census;
}
const mergeCounts = (target, source) => { for (const [key, value] of Object.entries(source)) add(target, key, value); };

// ------------------------------------------------------------------ suites
/** The C10 flow: the holder stopped inside the lock by the shim, a second process waits, the holder is killed, the second reclaims. */
async function replayHeld(workspace, scenario, fixture, recording, { label, libDir, command, args, point, target }) {
  const stage = await freshStage(workspace);
  await fixture.place(stage);
  const logs = logFiles(workspace, label), marker = path.join(workspace.dir, 'audit', `${label}.marker`), armFile = path.join(workspace.dir, 'audit', `${label}.armed`);
  const env = serviceEnvironment(workspace, stage, { logs, crash: { ref: { phase: point.shim.phase, nth: point.shim.nth, action: 'hold', marker, armFile } } });
  const options = decodeValue(recording.options);
  const holder = await ChangeServiceProcess.start({ stage, env, libDir, command, args, scenario, streams: recording.streams });
  // The pids the store records: the ledger child each reported (the product transport's arm), or its own.
  const pidsOf = (service) => service.servicePids ?? [service.pid];
  await holder.call(0, OPEN_METHOD, [options], target.clock);
  const calls = {};
  let held = null, contender = null, waited = null;
  for (const entry of recording.entries) {
    const calls_ = entry.kind === 'call' ? [entry] : entry.kind === 'group' ? entry.calls : [];
    if (entry.kind === 'fx') { await applyFx(stage, entry); continue; }
    for (const call of calls_) {
      const service = contender ?? holder;
      if (call.seq === target.seq) {
        writeFileSync(armFile, '');
        held = holder.call(call.seq, `changes.${call.method}`, decodeValue(call.args), call.clock, Object.keys(call.streams ?? {}));
        for (let index = 0; index < 200 && !existsSync(marker); index += 1) await wait(50);
        contender = await ChangeServiceProcess.start({ stage, env, libDir, command, args, scenario, streams: recording.streams });
        await contender.call(0, OPEN_METHOD, [options], call.clock);
        const directory = decodeValue(call.args)[0].directory;
        let settled = false;
        const contending = contender.call('contender', 'changes.registerSession', [{ directory, sessionID: 'contender' }], call.clock + 1).then((outcome) => { settled = true; return outcome; });
        await wait(1_500);
        waited = !settled;
        for (const pid of holder.servicePids ?? []) { try { process.kill(pid, 'SIGKILL'); } catch { /* already gone */ } }
        await holder.kill();
        calls[call.seq] = await held;
        calls.contender = await contending;
        continue;
      }
      calls[call.seq] = await service.call(call.seq, `changes.${call.method}`, decodeValue(call.args), call.clock, Object.keys(call.streams ?? {}));
    }
  }
  await contender?.close();
  await holder.kill();
  const dir = await parkStage(workspace, label), pids = [holder, ...(contender ? [contender] : [])].flatMap(pidsOf);
  return { run: { calls, pids }, dir, logs, pids, reached: existsSync(marker), waited };
}

/** Two service processes capture on one project at once: both commit, every state move under its mover's lock. */
async function contentionRow(workspace, scenario, fixture, { libDir, command, args }) {
  const stage = await freshStage(workspace);
  await fixture.place(stage);
  const logs = logFiles(workspace, 'contention');
  const env = serviceEnvironment(workspace, stage, { logs });
  const options = changeOptions(scenario, stage);
  const start = () => ChangeServiceProcess.start({ stage, env, libDir, command, args, scenario, streams: {} });
  const services = [await start(), await start()];
  for (const service of services) await service.call(0, OPEN_METHOD, [options], 1);
  const directory = path.join(stage, 'p1'), failures = [];
  let id = 1;
  for (let round = 0; round < 4; round += 1) {
    const begins = await Promise.all(services.map((service, index) => service.call(id++, 'changes.begin', [{ directory, sessionID: `s${index}`, messageID: 'm1', callID: `c${round}`, tool: 'bash' }], 1_800_000_000_000 + id)));
    await fs.writeFile(path.join(directory, `round-${round}.txt`), `${round}\n`);
    const finishes = await Promise.all(services.map((service, index) => service.call(id++, 'changes.finish', [{ directory, sessionID: `s${index}`, messageID: 'm1', callID: `c${round}` }], 1_800_000_000_000 + id)));
    for (const outcome of [...begins, ...finishes]) if (!outcome.ok) failures.push(outcome.error);
  }
  const pids = services.map((service) => service.pid);
  for (const service of services) await service.close();
  const dir = await parkStage(workspace, 'contention');
  const snapshot = await snapshotRun(dir, { pids });
  const { refMovesOf } = await import('./changes-compare.mjs');
  const { oracle } = refMovesOf(logs.git, stage, snapshot);
  let operations = 0, fsck = true;
  for (const repository of snapshot.repositories.values()) {
    operations += [...repository.state.keys()].filter((key) => key.startsWith('operations/')).length;
    // The reference pins the empty tree (refs/devryan/trees/<empty>) without writing it: fsck's only accepted finding.
    fsck &&= repository.fsck.code === 0 || repository.fsck.output.split('\n').every((line) => line === `missing tree ${EMPTY_TREE}`);
  }
  return { failures, oracle, operations, expected: 8, fsck };
}

/**
 * Runs the mode. `scenarios` (ids or names; default all), `suites` of
 * 'scenarios', 'crash', 'contention', 'plants', and 'segments' (asked for by
 * name: the segment replay of changes-segments.mjs on its scenarios, S1,
 * S3, S6, S10, S11, S12 and S13 unless `scenarios` names others, at every
 * cut or `cuts`), 'segments-back' (by name too; the previous release reads what the arm wrote);
 * `implementation` the arm
 * (`{ name, libDir } | { name, command, args }`, default arm A on the reference).
 * Returns `{ rows, census, coverage, passed }`.
 */
export async function runChangesMode({ workspace, scenarios: names, suites = ['scenarios', 'crash', 'contention', 'plants'], plants: plantIDs, crashPoints: pointIDs,
  cuts, implementation, log = () => {} }) {
  const libDir = changesReferenceLib();
  const arm = implementation ?? { name: 'js-process', libDir };
  const scenarios = names ? names.map(changeScenario) : [...CHANGE_SCENARIOS];
  let segmentsCompared = null;
  const rows = [], census = { total: { calls: {}, refused: {}, callbacks: {}, errors: {}, git: {}, refs: {}, store: {}, files: {}, restores: 0 }, scenarios: {} };
  const judge = createRuleJudge(CHANGE_RULES, { log }), orderedLib = () => (judge.active ? codeUnitRelease(workspace, libDir) : null);
  const compared = new Map(), observersSeen = new Set(), recordings = new Map(), fixtures = new Map();
  let sleeper = null;
  const needsSleeper = () => {
    if (sleeper) return sleeper.pid;
    sleeper = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1 << 30)'], { stdio: 'ignore' });
    return sleeper.pid;
  };
  const fixtureOf = async (scenario) => {
    if (!fixtures.has(scenario.id)) fixtures.set(scenario.id, await prepareChangeFixture(workspace, scenario, { libDir, sleeper: scenario.sleeper ? needsSleeper() : null }));
    return fixtures.get(scenario.id);
  };
  const recordingOf = async (scenario) => {
    if (!recordings.has(scenario.id)) recordings.set(scenario.id, await recordChanges(workspace, scenario, await fixtureOf(scenario), { libDir, sleeper: scenario.sleeper ? needsSleeper() : null }));
    return recordings.get(scenario.id);
  };
  // The same scenario recorded by the release with its paths in code-unit order: what the arm itself would have recorded (segments-back).
  const orderedRecordings = new Map();
  const orderedRecordingOf = async (scenario) => {
    if (!orderedRecordings.has(scenario.id)) orderedRecordings.set(scenario.id, await recordChanges(workspace, scenario, await fixtureOf(scenario), { libDir: orderedLib(), sleeper: scenario.sleeper ? needsSleeper() : null, label: `${scenario.id}-record-ordered` }));
    return orderedRecordings.get(scenario.id);
  };
  try {
    if (suites.includes('scenarios')) {
      for (const scenario of scenarios) {
        const started = Date.now();
        const recorded = await recordingOf(scenario);
        // Calls issued together on one directory race for its queue: a concurrent scenario's replay
        // is compared when its ref moves came in the recording's order, replayed up to CONCURRENT_ATTEMPTS times.
        let replayed, result, attempts = 0, orderMatched = true;
        for (;;) {
          attempts += 1;
          replayed = await replayOn(workspace, scenario, await fixtureOf(scenario), recorded.recording, { label: `${scenario.id}-${arm.name}`, libDir: arm.libDir, command: arm.command, args: arm.args, sleeper: sleeper?.pid });
          result = await compareChangeRuns({ recording: recorded.recording, first: { calls: recordingOutcomes(recorded.recording), dir: recorded.dir, logs: recorded.logs, pids: recorded.pids, methods: recorded.recording.methods },
            second: { calls: replayed.run.calls, dir: replayed.dir, logs: replayed.logs, pids: replayed.pids, methods: replayed.run.methods } });
          orderMatched = !result.differences.some((difference) => difference.check === 'ref-moves');
          if (!scenario.concurrent || orderMatched || attempts >= CONCURRENT_ATTEMPTS) break;
        }
        const name = `${scenario.id} ${scenario.name}`;
        const judged = await judge.judge({ name, observers: decodeValue(recorded.recording.options).observers, crashed: false, concurrent: scenario.concurrent === true },
          ruleComparison({ recording: recorded.recording, plain: { calls: recordingOutcomes(recorded.recording), dir: recorded.dir, logs: recorded.logs, pids: recorded.pids, methods: recorded.recording.methods },
            candidate: { calls: replayed.run.calls, dir: replayed.dir, logs: replayed.logs, pids: replayed.pids, methods: replayed.run.methods },
            ordered: async () => { const { run, dir, logs, pids } = await replayOn(workspace, scenario, await fixtureOf(scenario), recorded.recording, { label: `${scenario.id}-ordered`, libDir: orderedLib(), sleeper: sleeper?.pid }); return { calls: run.calls, dir, logs, pids }; } }));
        result.differences = judged.differences;
        const calls = recordedCalls(recorded.recording);
        if (result.differences.length === 0) for (const call of calls) if (call.ok) { compared.set(call.method, [...(compared.get(call.method) ?? []), scenario.id]); }
        for (const call of calls) for (const callback of call.callbacks ?? []) observersSeen.add(callback.observer);
        const scenarioCensus = censusOf(recorded.recording, result.snapshots.a, recorded.logs);
        census.scenarios[scenario.id] = scenarioCensus;
        for (const key of ['calls', 'refused', 'callbacks', 'errors', 'git', 'refs', 'store', 'files']) mergeCounts(census.total[key], scenarioCensus[key]);
        census.total.restores += scenarioCensus.restores;
        const outcome = !result.differences.length ? (judged.rules.length ? 'intended' : 'passed') : scenario.concurrent && !orderMatched ? 'inconclusive' : 'failed';
        const row = { suite: 'scenarios', name, rules: judged.rules, implementation: arm.name, outcome, attempts,
          calls: calls.length, differences: result.differences, ms: Date.now() - started };
        rows.push(row);
        log(`${row.outcome.padEnd(6)} ${row.name.padEnd(20)} ${arm.name}: ${row.calls} calls, ${row.differences.length} differences${row.rules.length ? ` beyond ${row.rules.join(', ')}` : ''}${scenario.concurrent ? `, ${attempts} replay${attempts > 1 ? 's' : ''}` : ''} (${row.ms} ms)`);
        for (const line of summarize(row.differences)) log(`         ${line}`);
      }
    }
    if (suites.includes('crash')) {
      for (const point of CRASH_POINTS.filter((entry) => !pointIDs || pointIDs.includes(entry.id))) {
        if (point.waived) { rows.push({ suite: 'crash', name: point.id, outcome: 'waived', reason: point.waived }); log(`waived ${point.id}: ${point.waived}`); continue; }
        const started = Date.now();
        const scenario = changeScenario(point.scenario);
        const recorded = await recordingOf(scenario), fixture = await fixtureOf(scenario);
        const target = recordedCalls(recorded.recording).filter((call) => call.method === point.method)[point.nth - 1];
        if (!target) throw new Error(`${point.id}: ${point.scenario} has no call ${point.method} #${point.nth}`);
        const twins = [];
        for (const twin of ['x', 'y']) {
          const label = `${point.id}-${twin}`;
          if (point.hold) { twins.push(await replayHeld(workspace, scenario, fixture, recorded.recording, { label, libDir: arm.libDir, command: arm.command, args: arm.args, point, target })); continue; }
          const marker = path.join(workspace.dir, 'audit', `${label}.marker`), armFile = path.join(workspace.dir, 'audit', `${label}.armed`);
          const env = point.shim.command ? { command: `${point.shim.command} ${point.shim.nth} ${marker} ${armFile}` }
            : { ref: { phase: point.shim.phase, nth: point.shim.nth, action: 'kill', marker, armFile, ref: point.shim.ref ?? 'refs/devryan/state' } };
          const replayed = await replayOn(workspace, scenario, fixture, recorded.recording, { label, libDir: arm.libDir, command: arm.command, args: arm.args, crash: { seq: target.seq, armFile, env }, sleeper: sleeper?.pid });
          twins.push({ ...replayed, reached: existsSync(marker) });
        }
        const result = await compareChangeRuns({ recording: recorded.recording, first: { calls: twins[0].run.calls, dir: twins[0].dir, logs: twins[0].logs, pids: twins[0].pids },
          second: { calls: twins[1].run.calls, dir: twins[1].dir, logs: twins[1].logs, pids: twins[1].pids }, crashed: true });
        const reached = twins.every((twin) => twin.reached), problems = [];
        if (!reached) problems.push('the crash point was not reached in both runs');
        if (point.hold && !twins.every((twin) => twin.waited)) problems.push('the contender did not wait while the holder lived');
        if (point.hold && !twins.every((twin) => twin.run.calls.contender?.ok)) problems.push('the contender did not reclaim the dead holder\'s lock');
        const differences = result.differences.filter((difference) => difference.check !== 'lock-oracle' || !point.hold || !difference.detail.includes('lock absent'));
        const row = { suite: 'crash', name: `${point.id} ${point.what}`, outcome: problems.length || differences.length ? 'failed' : 'passed', reached, problems, differences, ms: Date.now() - started };
        rows.push(row);
        log(`${row.outcome.padEnd(6)} ${point.id.padEnd(4)} ${point.what}: ${reached ? 'reached' : 'NOT reached'}, ${differences.length} differences${problems.length ? `; ${problems.join('; ')}` : ''} (${row.ms} ms)`);
        for (const line of summarize(differences)) log(`         ${line}`);
      }
    }
    if (suites.includes('contention')) {
      const scenario = changeScenario('S13');
      const result = await contentionRow(workspace, scenario, await fixtureOf(scenario), { libDir: arm.libDir, command: arm.command, args: arm.args });
      const passed = !result.failures.length && !result.oracle.length && result.operations === result.expected && result.fsck;
      rows.push({ suite: 'contention', name: 'two service processes on one store', outcome: passed ? 'passed' : 'failed', ...result });
      log(`${passed ? 'passed' : 'failed'} contention: ${result.operations}/${result.expected} operations committed, ${result.oracle.length} lock-oracle findings, ${result.failures.length} failed calls, fsck ${result.fsck ? 'clean' : 'FAILED'}`);
      for (const finding of result.oracle.slice(0, 6)) log(`         ${finding}`);
    }
    const context = { workspace, libDir, orderedLib, judge, ruleComparison, fixtureOf, recordingOf, orderedRecordingOf, logFiles, serviceEnvironment, compareChangeRuns, sleeper: () => sleeper?.pid };
    if (suites.includes('segments-back')) {
      if (!judge.active) throw new TypeError('--suite=segments-back needs LEDGER_REFERENCE_SELECT=release: the previous release is the reader');
      rows.push(...await runChangeSegmentsBack(context, { scenarios: names, cuts, arm, log }));
    }
    if (suites.includes('segments')) {
      const result = await runChangeSegments(context, { scenarios: names, cuts, crashPoints: pointIDs, arm, log });
      rows.push(...result.rows);
      segmentsCompared = result.compared;
    }
    if (suites.includes('plants')) {
      for (const plant of CHANGE_PLANTS.filter((entry) => !plantIDs || plantIDs.includes(entry.id))) {
        const started = Date.now();
        const scenario = changeScenario(plant.scenario);
        const recorded = await recordingOf(scenario);
        const plantLib = buildPlant(workspace, plant, libDir);
        const replayed = await replayOn(workspace, scenario, await fixtureOf(scenario), recorded.recording, { label: `${scenario.id}-plant-${plant.id}`, libDir: plantLib, sleeper: sleeper?.pid });
        const result = await compareChangeRuns({ recording: recorded.recording, first: { calls: recordingOutcomes(recorded.recording), dir: recorded.dir, logs: recorded.logs, pids: recorded.pids },
          second: { calls: replayed.run.calls, dir: replayed.dir, logs: replayed.logs, pids: replayed.pids } });
        const caught = result.differences.some((difference) => difference.check === plant.check);
        const checks = [...new Set(result.differences.map((difference) => difference.check))];
        rows.push({ suite: 'plants', name: plant.id, outcome: caught ? 'passed' : 'failed', check: plant.check, checks, ms: Date.now() - started });
        log(`${caught ? 'passed' : 'failed'} plant ${plant.id}: ${plant.what}; ${caught ? 'caught by' : 'NOT caught by'} ${plant.check} (checks reporting: ${checks.join(', ') || 'none'}) (${Date.now() - started} ms)`);
      }
    }
  } finally {
    sleeper?.kill('SIGKILL');
  }
  // Coverage: every method compared successfully, every observer called, every crash point reached.
  const coverage = { methods: {}, observers: {}, crashPoints: {}, errors: null, gaps: [] };
  if (suites.includes('scenarios')) {
    const lib = await import('./changes-service.mjs').then(async ({ loadChangeLib, runtimeMethods }) => runtimeMethods(await loadChangeLib(libDir)));
    const removed = judge.active ? REMOVED_METHODS : [];
    for (const method of lib) {
      if (removed.includes(method)) { coverage.removed = { ...coverage.removed, [method]: CHANGE_RULES.find((rule) => rule.id === 'legacy-methods-removed').reason }; continue; }
      coverage.methods[method] = compared.get(method) ?? [];
      if (!compared.has(method)) coverage.gaps.push(`method ${method}: no successful call compared`);
    }
    for (const observer of CHANGE_OBSERVERS) {
      coverage.observers[observer] = observersSeen.has(observer);
      if (!observersSeen.has(observer)) coverage.gaps.push(`observer ${observer}: never called`);
    }
    const codes = await errorCodes(libDir);
    coverage.errors = { reached: codes.filter((code) => census.total.errors[code]), unreached: codes.filter((code) => !census.total.errors[code]), total: codes.length };
  }
  if (segmentsCompared) {
    // Without `scenarios` named, every ported method must have been compared after a cut.
    coverage.segments = Object.fromEntries(PORTED_METHODS.map((method) => [method, segmentsCompared.get(method)?.length ?? 0]));
    if (!names) for (const method of PORTED_METHODS) if (!segmentsCompared.has(method)) coverage.gaps.push(`segments: method ${method}: no successful call compared after a cut`);
    const refused = rows.filter((row) => row.suite === 'segments' && row.refused.length);
    if (refused.length) log(`segments: ${refused.length} rows not judged: calls refused as not ported (${refused.map((row) => row.name).join(', ')})`);
  }
  if (suites.includes('crash')) {
    for (const row of rows.filter((entry) => entry.suite === 'crash')) coverage.crashPoints[row.name.split(' ')[0]] = row.outcome === 'waived' ? 'waived' : row.reached ? 'reached' : 'not reached';
    for (const [id, state] of Object.entries(coverage.crashPoints)) if (state === 'not reached') coverage.gaps.push(`crash point ${id} not reached`);
  }
  // A rule an unfiltered run of its suites never used is an error, as is a planted defect a rule let through.
  const expected = !judge.active || names || cuts || !arm.product ? [] : CHANGE_RULES.filter((rule) => rule.suites.some((suite) => suites.includes(suite))).map((rule) => rule.id);
  const intended = judge.finish(expected);
  coverage.gaps.push(...intended.problems);
  const failed = rows.filter((row) => row.outcome === 'failed').length, inconclusive = rows.filter((row) => row.outcome === 'inconclusive').length;
  return { rows, census, coverage, intended: intended.used, checks: CHECKS, passed: failed === 0 && inconclusive === 0 && coverage.gaps.length === 0,
    counts: { passed: rows.filter((row) => row.outcome === 'passed').length, intended: rows.filter((row) => row.outcome === 'intended').length, failed, inconclusive, waived: rows.filter((row) => row.outcome === 'waived').length } };
}

/**
 * The product transport's arm (`--product-host=<test-hooks devryan-ledger>`,
 * plan package X2d-4): the JavaScript process arm (changes-process.mjs) on
 * the working tree's lib with `--native=`, so each call goes through
 * `createNativeSessionChangeService` on a ledger owner, as the change host
 * makes them, to the ledger process (`--runtime=ledger`: both services,
 * as the product starts it; a launcher with the provenance the owner checks).
 */
export async function productHostArm(workspace, binary) {
  const launcher = await provisionLedger({ dir: path.join(workspace.dir, 'product-ledger'), binary: path.resolve(binary), args: ['--runtime=ledger'] });
  const productLib = path.resolve(here, '../../packages/harness-runtime/lib');
  return { name: `product-host:${path.basename(binary)}`, product: true, args: [CHANGES_PROCESS, productLib, `--native=${launcher}`] };
}

/** `dual-run-harness.mjs --service=changes`: prints the rows, census and coverage; exit 0 only when everything passed and nothing is uncovered. */
export async function changesMain({ workspace, option, log = (line) => console.log(line) }) {
  if (option('implementation') && option('product-host')) throw new TypeError('--implementation and --product-host name two arms; give one');
  const implementation = option('product-host') ? await productHostArm(workspace, option('product-host'))
    : option('implementation') ? { name: path.basename(option('implementation')), command: path.resolve(option('implementation')), args: ['--runtime=changes'] } : undefined;
  const report = await runChangesMode({ workspace, log, scenarios: option('scenario')?.split(','), suites: option('suite')?.split(','),
    plants: option('plant')?.split(','), crashPoints: option('crash')?.split(','), cuts: option('cuts')?.split(',').map(Number),
    implementation });
  const { total } = report.census;
  log(`census: calls ${JSON.stringify(total.calls)}`);
  log(`census: refused ${JSON.stringify(total.refused)}`);
  log(`census: callbacks ${JSON.stringify(total.callbacks)}; restores ${total.restores}`);
  log(`census: git ${JSON.stringify(total.git)}`);
  log(`census: refs ${JSON.stringify(total.refs)}; store keys ${JSON.stringify(total.store)}; files ${JSON.stringify(total.files)}`);
  if (report.coverage.errors) log(`census: error codes reached ${report.coverage.errors.reached.length}/${report.coverage.errors.total}; not reached: ${report.coverage.errors.unreached.join(', ')}`);
  const methods = Object.values(report.coverage.methods);
  log(`coverage: ${methods.filter((entry) => entry.length).length}/${methods.length} methods compared${Object.keys(report.coverage.removed ?? {}).length ? ` (and ${Object.keys(report.coverage.removed).join(', ')} removed: ${Object.values(report.coverage.removed)[0]})` : ''}; observers ${Object.entries(report.coverage.observers).map(([name, seen]) => `${name}${seen ? '' : ' (never)'}`).join(', ')}; crash points ${JSON.stringify(report.coverage.crashPoints)}`);
  for (const [id, used] of Object.entries(report.intended)) log(`intended, by rule ${id}: ${used.length} rows (${CHANGE_RULES.find((rule) => rule.id === id).reason})`);
  for (const gap of report.coverage.gaps) log(`coverage gap: ${gap}`);
  if (option('json')) await fs.writeFile(option('json'), `${JSON.stringify(report, (key, value) => (key === 'snapshots' ? undefined : value), 2)}\n`);
  log(`change dual run: ${report.passed ? 'passed' : 'FAILED'} (${report.counts.passed} passed, ${releaseSelected() ? `${report.counts.intended} intended, by rule, ` : ''}${report.counts.failed} failed, ${report.counts.inconclusive} inconclusive, ${report.counts.waived} waived; ${report.coverage.gaps.length} coverage gaps)`);
  return report;
}
