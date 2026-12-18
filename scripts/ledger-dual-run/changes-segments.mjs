// Segment replay of the change mode (`dual-run-harness.mjs --service=changes
// --suite=segments`, plan packages X2d-3a to X2d-3d): the native change
// service, which ports the runtime's read path, session change capture,
// receipts and executions, and summaries, restore and deletion (every method),
// takes over a change store the JavaScript wrote, as dual-run-segments.mjs does for the mutation ledger.
//
// A recording is replayed by arm A (changes-process.mjs on the reference) up
// to a cut; there a restart hands the stage to the candidate, which replays
// only the ported calls of the rest of the recording (PORTED_METHODS), with
// the file actions. The reference is the same derived list replayed by arm A
// on both sides of the cut. Both runs are compared as the change mode
// compares a replay: every call after the cut (result, error field by field,
// steps, callbacks, input streams), every file of the stage, the store's
// records, every reachable Git object, refs and the state ref's history with
// the lock oracle, and the Git commands each side started (the git shim's
// census). Cut 0 is the full replay of the read calls (no prefix). A crash
// point whose call is in the rest of a cut is replayed with the crash on both
// sides (the reference's recovery against the candidate's).
//
// A call after the cut that the candidate refuses as not ported
// (`session_changes_unavailable` caused by `change_method_unimplemented`) is
// not judged: it is counted, left out of the call comparison, and its row is
// inconclusive (never passed), with whatever else differed listed. Calls
// issued together on one directory race for its queue: a row of a concurrent
// scenario (S13) is compared when its ref moves came in the reference's
// order and each store's state was listed (`ls-tree`) at the same points
// between those moves (a read racing a write moves no ref: S13's findCall
// against registerSession lists the state once or twice by which entered the
// queue first, X2d-3c), both twins run again up to
// SEGMENT_CONCURRENT_ATTEMPTS times, and a row whose order never matched is
// inconclusive.
import { existsSync } from 'node:fs';
import path from 'node:path';
import { readGitCensus } from './dual-run-git-shim.mjs';
import { freshStage, parkStage } from './dual-run.mjs';
import { recordedCalls, replayChanges } from './changes-replay.mjs';
import { CRASH_POINTS, changeScenario } from './changes-scenarios.mjs';

/** The read path the native change service ports (plan package X2d-3a). */
export const READ_PATH_METHODS = Object.freeze(['registerSession', 'findCall', 'historyState', 'unresolvedHistory', 'summaryPage', 'diff']);
/** Session change capture, ported by plan package X2d-3b. */
export const CAPTURE_METHODS = Object.freeze(['begin', 'finish', 'observe', 'settleHistoricalCall', 'drain']);
/** Receipts and executions, ported by plan package X2d-3c. */
export const RECEIPT_METHODS = Object.freeze(['recordReceipt', 'recordReceipts', 'importHistorical', 'recordExecution']);
/** Summaries, restore and deletion, ported by plan package X2d-3d: with them, every method of the runtime. */
export const SUMMARY_METHODS = Object.freeze(['summarize', 'previewRestore', 'restore', 'deleteSession']);
/** Every method the native change service ports: what a segment replays after its cut. */
export const PORTED_METHODS = Object.freeze([...READ_PATH_METHODS, ...CAPTURE_METHODS, ...RECEIPT_METHODS, ...SUMMARY_METHODS]);
const PORTED = new Set(PORTED_METHODS);
/** The scenarios the segment suite runs by default: the read path's (file 36 §3, X2d-3a), capture's (X2d-3b), receipts' and executions' (X2d-3c), and summaries', restore's and deletion's (X2d-3d). */
export const SEGMENT_SCENARIOS = Object.freeze(['S1', 'S2', 'S3', 'S4', 'S5', 'S6', 'S7', 'S8', 'S9', 'S10', 'S11', 'S12', 'S13', 'S14']);
/** Runs of a concurrent scenario's segment row made to meet the reference's ref order (the scenarios suite's CONCURRENT_ATTEMPTS). */
export const SEGMENT_CONCURRENT_ATTEMPTS = 10;
/** The refusal of a method the candidate does not port. */
export const UNPORTED_CAUSE = 'change_method_unimplemented';

/** Whether an outcome is the candidate's refusal of a method it does not port. */
export const refusedAsUnported = (outcome) => outcome?.ok === false && outcome.error?.code === 'session_changes_unavailable' && outcome.error?.cause?.code === UNPORTED_CAUSE;

/** The entries of a recording up to `cut` (every kind), and the rest: file actions and ported calls only (a group keeps its ported calls). */
export function deriveSegment(recording, cut) {
  const rest = [];
  for (const entry of recording.entries.slice(cut)) {
    if (entry.kind === 'fx') rest.push(entry);
    else if (entry.kind === 'call') { if (PORTED.has(entry.method)) rest.push(entry); }
    else if (entry.kind === 'group') {
      const calls = entry.calls.filter((call) => PORTED.has(call.method));
      if (calls.length) rest.push({ ...entry, calls });
    }
  }
  return { prefix: { ...recording, entries: recording.entries.slice(0, cut) }, rest: { ...recording, entries: rest } };
}

/** The cuts of a recording: 0 and after each call or group, those whose rest holds a ported call. */
export function segmentCuts(recording) {
  const cuts = [];
  for (let cut = 0; cut <= recording.entries.length; cut += 1) {
    if (cut > 0 && recording.entries[cut - 1].kind === 'fx') continue;
    if (recordedCalls(deriveSegment(recording, cut).rest).length) cuts.push(cut);
  }
  return cuts;
}

/**
 * One segment run on a fresh twin: arm A replays the prefix, a restart, then
 * `arm` replays the rest (`crash`: `{ seq, armFile, env }`, armed in the rest).
 * Returns `{ calls, dir, logs, pids, methods }` (the rest's calls only).
 */
async function segmentRun(context, scenario, recording, cut, { label, arm, crash }) {
  const { workspace, libDir, fixtureOf, logFiles, serviceEnvironment, sleeper } = context;
  const { prefix, rest } = deriveSegment(recording, cut);
  const stage = await freshStage(workspace);
  await (await fixtureOf(scenario)).place(stage);
  const logs = logFiles(workspace, label);
  const env = serviceEnvironment(workspace, stage, { logs, crash: crash?.env, sleeper: sleeper() });
  const pids = [];
  if (prefix.entries.length) {
    const first = await replayChanges({ stage, recording: prefix, scenario, env, libDir });
    pids.push(...first.pids);
  }
  const second = await replayChanges({ stage, recording: rest, scenario, env, libDir: arm.libDir, command: arm.command, args: arm.args,
    crash: crash && { seq: crash.seq, armFile: crash.armFile } });
  pids.push(...second.pids);
  const dir = await parkStage(workspace, label);
  return { calls: second.calls, dir, logs, pids, methods: second.methods };
}

/**
 * Each repository's state listings and state moves in order, from a run's
 * Git census: `list` for an `ls-tree`, `move` for an `update-ref` of
 * `refs/devryan/state`. Two runs whose queues served racing calls in the
 * same order give the same lists.
 */
export function storeOrder(censusFile) {
  const order = {};
  for (const words of readGitCensus(censusFile)) {
    const at = words.indexOf('--git-dir');
    if (at < 0) continue;
    const command = words.slice(at + 2).find((word) => !word.startsWith('-'));
    const step = command === 'ls-tree' ? 'list' : command === 'update-ref' && words.includes('refs/devryan/state') ? 'move' : null;
    if (!step) continue;
    const repository = path.basename(path.dirname(words[at + 1]));
    (order[repository] ??= []).push(step);
  }
  // By repository name: two directories' calls interleave in either order.
  return Object.fromEntries(Object.entries(order).sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0)));
}

/** Compares a reference and a candidate segment run; refused calls are counted and left out. */
async function judge(context, recording, reference, candidate, { crashed = false } = {}) {
  const refused = Object.keys(candidate.calls).filter((seq) => refusedAsUnported(candidate.calls[seq]));
  const keep = (calls) => Object.fromEntries(Object.entries(calls).filter(([seq]) => !refused.includes(seq)));
  const result = await context.compareChangeRuns({ recording, crashed, first: { ...reference, calls: keep(reference.calls) }, second: { ...candidate, calls: keep(candidate.calls) } });
  return { refused, differences: result.differences };
}

/**
 * The segment suite: for each scenario, each cut (or `cuts`), the reference
 * and the candidate (`arm`); then each crash point of those scenarios at
 * each cut whose rest holds its call. Returns `{ rows, compared }`
 * (`compared`: method → rows where a successful call of it was compared).
 */
export async function runChangeSegments(context, { scenarios, cuts: wanted, crashPoints: pointIDs, arm, log }) {
  const rows = [], compared = new Map();
  const ids = (scenarios ?? SEGMENT_SCENARIOS).map((name) => changeScenario(name).id);
  const note = (row, recording, reference) => {
    if (row.outcome !== 'passed') return;
    const calls = new Map(recordedCalls(recording).map((call) => [String(call.seq), call.method]));
    for (const [seq, outcome] of Object.entries(reference.calls)) if (outcome.ok) compared.set(calls.get(seq), [...(compared.get(calls.get(seq)) ?? []), row.name]);
  };
  const report = (row) => {
    rows.push(row);
    log(`${row.outcome.padEnd(6)} ${row.name.padEnd(24)} ${arm.name}: ${row.calls} calls after the cut, ${row.differences.length} differences${row.refused.length ? `, ${row.refused.length} refused as not ported (not judged)` : ''}${row.problems?.length ? `; ${row.problems.join('; ')}` : ''} (${row.ms} ms)`);
    for (const difference of row.differences.slice(0, 6)) log(`         ${difference.check} | ${difference.where} | ${JSON.stringify(difference.detail).slice(0, 300)}`);
  };
  for (const id of ids) {
    const scenario = changeScenario(id);
    const recording = (await context.recordingOf(scenario)).recording;
    const cuts = segmentCuts(recording).filter((cut) => !wanted || wanted.includes(cut));
    for (const cut of cuts) {
      const started = Date.now();
      let reference, refused, differences, attempts = 0, orderMatched = true;
      for (;;) {
        attempts += 1;
        reference = await segmentRun(context, scenario, recording, cut, { label: `${id}@${cut}-reference`, arm: { name: 'js-process', libDir: context.libDir } });
        const candidate = await segmentRun(context, scenario, recording, cut, { label: `${id}@${cut}-${arm.name}`, arm });
        ({ refused, differences } = await judge(context, recording, reference, candidate));
        orderMatched = !differences.some((difference) => difference.check === 'ref-moves')
          && (!scenario.concurrent || JSON.stringify(storeOrder(reference.logs.census)) === JSON.stringify(storeOrder(candidate.logs.census)));
        if (!scenario.concurrent || orderMatched || attempts >= SEGMENT_CONCURRENT_ATTEMPTS) break;
      }
      const outcome = differences.length ? (scenario.concurrent && !orderMatched ? 'inconclusive' : 'failed') : refused.length ? 'inconclusive' : 'passed';
      const row = { suite: 'segments', name: `${id}@${cut}`, implementation: arm.name, outcome, cut, calls: Object.keys(reference.calls).length, refused, differences, ms: Date.now() - started,
        ...(scenario.concurrent ? { attempts } : {}) };
      note(row, recording, reference);
      report(row);
    }
    for (const point of CRASH_POINTS.filter((entry) => entry.scenario === id && !entry.waived && !entry.hold && (!pointIDs || pointIDs.includes(entry.id)))) {
      const target = recordedCalls(recording).filter((call) => call.method === point.method)[point.nth - 1];
      if (!target || !PORTED.has(point.method)) continue;
      for (const cut of cuts.filter((entry) => recordedCalls(deriveSegment(recording, entry).rest).some((call) => call.seq === target.seq))) {
        const started = Date.now();
        const twins = [];
        for (const [twin, side] of [['reference', { name: 'js-process', libDir: context.libDir }], [arm.name, arm]]) {
          const label = `${point.id}@${cut}-${twin}`;
          const marker = path.join(context.workspace.dir, 'audit', `${label}.marker`), armFile = path.join(context.workspace.dir, 'audit', `${label}.armed`);
          const env = point.shim.command ? { command: `${point.shim.command} ${point.shim.nth} ${marker} ${armFile}` }
            : { ref: { phase: point.shim.phase, nth: point.shim.nth, action: 'kill', marker, armFile, ref: point.shim.ref ?? 'refs/devryan/state' } };
          const run = await segmentRun(context, scenario, recording, cut, { label, arm: side, crash: { seq: target.seq, armFile, env } });
          twins.push({ ...run, reached: existsSync(marker) });
          // A cut whose rest never reaches the crash point on the reference (its call fails earlier, the
          // writes it needs being before the cut and left out) has no crash to compare: no row.
          if (twin === 'reference' && !twins[0].reached) break;
        }
        if (!twins[0].reached) { log(`skipped ${point.id}@${cut}: the reference does not reach the crash point after this cut`); continue; }
        const { refused, differences } = await judge(context, recording, twins[0], twins[1], { crashed: true });
        const problems = twins.every((twin) => twin.reached) ? [] : ['the crash point was not reached on both sides'];
        const outcome = differences.length || problems.length ? 'failed' : refused.length ? 'inconclusive' : 'passed';
        report({ suite: 'segments', name: `${point.id}@${cut}`, implementation: arm.name, outcome, cut, crash: point.id, reached: !problems.length, problems,
          calls: Object.keys(twins[0].calls).length, refused, differences, ms: Date.now() - started });
      }
    }
  }
  return { rows, compared };
}
