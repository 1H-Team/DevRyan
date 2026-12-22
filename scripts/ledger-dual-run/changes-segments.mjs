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
import { decodeValue } from './dual-run-codec.mjs';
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
export const SEGMENT_SCENARIOS = Object.freeze(['S1', 'S2', 'S3', 'S4', 'S5', 'S6', 'S7', 'S8', 'S9', 'S10', 'S11', 'S12', 'S13', 'S14', 'S16']);
/** The scenarios the way back runs by default: receipts, a turn undone and redone (plain and mixed names), and deletion. */
export const BACK_SCENARIOS = Object.freeze(['S2', 'S7', 'S9', 'S16']);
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
 * (or `writer`, another arm)
 * `arm` replays the rest (`crash`: `{ seq, armFile, env }`, armed in the rest).
 * Returns `{ calls, dir, logs, pids, methods }` (the rest's calls only).
 */
async function segmentRun(context, scenario, recording, cut, { label, arm, crash, writer = { libDir: context.libDir } }) {
  const { workspace, fixtureOf, logFiles, serviceEnvironment, sleeper } = context;
  const { prefix, rest } = deriveSegment(recording, cut);
  const stage = await freshStage(workspace);
  await (await fixtureOf(scenario)).place(stage);
  const logs = logFiles(workspace, label);
  const env = serviceEnvironment(workspace, stage, { logs, crash: crash?.env, sleeper: sleeper() });
  const pids = [];
  if (prefix.entries.length) {
    const first = await replayChanges({ stage, recording: prefix, scenario, env, libDir: writer.libDir, command: writer.command, args: writer.args });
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

/**
 * Compares a reference and a candidate segment run; refused calls are counted
 * and left out. With `row` and the previous release as the reference, the
 * intended differences are judged by rule (release-rules.mjs); `ordered()`
 * runs the reference again with the code-unit release after the cut.
 */
async function judge(context, recording, reference, candidate, { crashed = false, concurrent = false, row, ordered } = {}) {
  const refused = Object.keys(candidate.calls).filter((seq) => refusedAsUnported(candidate.calls[seq]));
  const keep = (calls) => Object.fromEntries(Object.entries(calls).filter(([seq]) => !refused.includes(seq)));
  // The segment suite compares calls, not the method lists (the scenarios suite does).
  const plain = { ...reference, calls: keep(reference.calls), methods: undefined }, second = { ...candidate, calls: keep(candidate.calls), methods: undefined };
  if (row && context.judge.active) {
    const judged = await context.judge.judge({ name: row, observers: decodeValue(recording.options).observers, crashed, concurrent },
      context.ruleComparison({ recording, crashed, plain, candidate: second, ordered: async () => { const run = await ordered(); return { ...run, calls: keep(run.calls) }; } }));
    return { refused, ...judged };
  }
  const result = await context.compareChangeRuns({ recording, crashed, first: plain, second });
  return { refused, rules: [], differences: result.differences };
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
    if (!['passed', 'intended'].includes(row.outcome)) return;
    const calls = new Map(recordedCalls(recording).map((call) => [String(call.seq), call.method]));
    for (const [seq, outcome] of Object.entries(reference.calls)) if (outcome.ok) compared.set(calls.get(seq), [...(compared.get(calls.get(seq)) ?? []), row.name]);
  };
  const report = (row) => {
    rows.push(row);
    log(`${row.outcome.padEnd(6)} ${row.name.padEnd(24)} ${arm.name}: ${row.calls} calls after the cut, ${row.differences.length} differences${row.rules?.length ? ` beyond ${row.rules.join(', ')}` : ''}${row.refused.length ? `, ${row.refused.length} refused as not ported (not judged)` : ''}${row.problems?.length ? `; ${row.problems.join('; ')}` : ''} (${row.ms} ms)`);
    for (const difference of row.differences.slice(0, 6)) log(`         ${difference.check} | ${difference.where} | ${JSON.stringify(difference.detail).slice(0, 300)}`);
  };
  for (const id of ids) {
    const scenario = changeScenario(id);
    const recording = (await context.recordingOf(scenario)).recording;
    const cuts = segmentCuts(recording).filter((cut) => !wanted || wanted.includes(cut));
    for (const cut of cuts) {
      const started = Date.now();
      let reference, refused, rules, differences, attempts = 0, orderMatched = true;
      for (;;) {
        attempts += 1;
        reference = await segmentRun(context, scenario, recording, cut, { label: `${id}@${cut}-reference`, arm: { name: 'js-process', libDir: context.libDir } });
        const candidate = await segmentRun(context, scenario, recording, cut, { label: `${id}@${cut}-${arm.name}`, arm });
        ({ refused, rules, differences } = await judge(context, recording, reference, candidate, { row: `${id}@${cut}`, concurrent: scenario.concurrent === true,
          ordered: () => segmentRun(context, scenario, recording, cut, { label: `${id}@${cut}-ordered`, arm: { name: 'ordered', libDir: context.orderedLib() } }) }));
        orderMatched = !differences.some((difference) => difference.check === 'ref-moves')
          && (!scenario.concurrent || JSON.stringify(storeOrder(reference.logs.census)) === JSON.stringify(storeOrder(candidate.logs.census)));
        if (!scenario.concurrent || orderMatched || attempts >= SEGMENT_CONCURRENT_ATTEMPTS) break;
      }
      const outcome = differences.length ? (scenario.concurrent && !orderMatched ? 'inconclusive' : 'failed') : refused.length ? 'inconclusive' : rules.length ? 'intended' : 'passed';
      const row = { suite: 'segments', name: `${id}@${cut}`, implementation: arm.name, outcome, cut, calls: Object.keys(reference.calls).length, refused, rules, differences, ms: Date.now() - started,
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
        const crashAt = (label) => {
          const marker = path.join(context.workspace.dir, 'audit', `${label}.marker`), armFile = path.join(context.workspace.dir, 'audit', `${label}.armed`);
          const env = point.shim.command ? { command: `${point.shim.command} ${point.shim.nth} ${marker} ${armFile}` }
            : { ref: { phase: point.shim.phase, nth: point.shim.nth, action: 'kill', marker, armFile, ref: point.shim.ref ?? 'refs/devryan/state' } };
          return { marker, crash: { seq: target.seq, armFile, env } };
        };
        for (const [twin, side] of [['reference', { name: 'js-process', libDir: context.libDir }], [arm.name, arm]]) {
          const label = `${point.id}@${cut}-${twin}`;
          const { marker, crash } = crashAt(label);
          const run = await segmentRun(context, scenario, recording, cut, { label, arm: side, crash });
          twins.push({ ...run, reached: existsSync(marker) });
          // A cut whose rest never reaches the crash point on the reference (its call fails earlier, the
          // writes it needs being before the cut and left out) has no crash to compare: no row.
          if (twin === 'reference' && !twins[0].reached) break;
        }
        if (!twins[0].reached) { log(`skipped ${point.id}@${cut}: the reference does not reach the crash point after this cut`); continue; }
        const { refused, rules, differences } = await judge(context, recording, twins[0], twins[1], { crashed: true, row: `${point.id}@${cut}`,
          ordered: () => segmentRun(context, scenario, recording, cut, { label: `${point.id}@${cut}-ordered`, arm: { name: 'ordered', libDir: context.orderedLib() }, crash: crashAt(`${point.id}@${cut}-ordered`).crash }) });
        const problems = twins.every((twin) => twin.reached) ? [] : ['the crash point was not reached on both sides'];
        const outcome = differences.length || problems.length ? 'failed' : refused.length ? 'inconclusive' : rules.length ? 'intended' : 'passed';
        report({ suite: 'segments', name: `${point.id}@${cut}`, implementation: arm.name, outcome, cut, crash: point.id, reached: !problems.length, problems,
          calls: Object.keys(twins[0].calls).length, refused, rules, differences, ms: Date.now() - started });
      }
    }
  }
  return { rows, compared };
}

/** Whether a receipt taken before the cut holds several patches: their order enters its fingerprint, and so its turn's revision. */
const ordersPaths = (recording, cut) => recordedCalls({ entries: recording.entries.slice(0, cut) }).some((call) => /^(recordReceipts?|importHistorical)$/.test(call.method)
  && [decodeValue(call.args)[0]].flat().some((receipt) => Array.isArray(receipt?.files) && receipt.files.filter((file) => typeof file.patch === 'string').length > 1));

/**
 * The way back (plan package M1-U): `arm` writes a change store up to each
 * cut and the previous release, as it shipped, reads and continues it. Where a
 * receipt whose paths have an order was taken before the cut, the recording
 * and the writer it is compared with are the release's with its paths in
 * code-unit order (the revisions `arm`'s own user would hold); before that,
 * the release's as it shipped. Every call the recording answered must be answered after
 * the cut too: agreeing on a refusal is no way back.
 */
export async function runChangeSegmentsBack(context, { scenarios, cuts: wanted, arm, log }) {
  const rows = [];
  for (const id of (scenarios ?? BACK_SCENARIOS).map((name) => changeScenario(name).id)) {
    const scenario = changeScenario(id), { recording: plain } = await context.recordingOf(scenario);
    for (const cut of segmentCuts(plain).filter((entry) => entry > 0 && (!wanted || wanted.includes(entry)))) {
      const started = Date.now(), release = { name: 'release', libDir: context.libDir }, ordered = ordersPaths(plain, cut);
      const recording = ordered ? (await context.orderedRecordingOf(scenario)).recording : plain;
      const answered = new Map(recordedCalls(recording).map((call) => [String(call.seq), call]));
      const reference = await segmentRun(context, scenario, recording, cut, { label: `${id}@${cut}-back-reference`, arm: release, writer: { libDir: ordered ? context.orderedLib() : context.libDir } });
      const candidate = await segmentRun(context, scenario, recording, cut, { label: `${id}@${cut}-back`, arm: release, writer: arm });
      const { differences } = await context.compareChangeRuns({ recording, first: { ...reference, methods: undefined }, second: { ...candidate, methods: undefined } });
      const problems = Object.entries(candidate.calls).filter(([seq, outcome]) => answered.get(seq).ok && !outcome.ok)
        .map(([seq, outcome]) => `#${seq} ${answered.get(seq).method} refused (${outcome.error.code})`);
      const row = { suite: 'segments-back', name: `${id}@${cut} back`, implementation: arm.name, outcome: differences.length || problems.length ? 'failed' : 'passed', cut,
        calls: Object.keys(candidate.calls).length, refused: [], problems, differences, ms: Date.now() - started };
      rows.push(row);
      log(`${row.outcome.padEnd(6)} ${row.name.padEnd(24)} ${arm.name}: ${row.calls} calls by the release after the cut, ${differences.length} differences${problems.length ? `; ${problems.join('; ')}` : ''} (${row.ms} ms)`);
      for (const difference of differences.slice(0, 6)) log(`         ${difference.check} | ${difference.where} | ${JSON.stringify(difference.detail).slice(0, 300)}`);
    }
  }
  return rows;
}
