#!/usr/bin/env node
// The host-channel recorder (X5-0, H1; docs/TESTING.md, "Host-channel recordings"):
// runs a target that starts OpenCode hosts with the tap preloaded (tap.mjs), one
// or more times, each into its own folder of one run root; then compares the
// first two recordings (compare.mjs) and takes the census of all of them
// (census.mjs).
//
//   node scripts/test-isolation-guard.mjs node scripts/host-channels/record.mjs \
//     --target=package|live [--runs=<n>] [--artifact-root=<dir>] [--report=<file>] [--keep-artifacts] [-- <target arguments>]
//
// Targets:
//   package  scripts/verify-opencode-v2-package.mjs (every package lane that starts a compiled host),
//            with the target arguments after `--` (for example `--managed-jobs`)
//   live     scripts/host-channels/live-session.mjs: one session on an isolated host (the server's
//            own composition through startServer) with the deterministic loopback model
// The artifact root (default packages/web/runtime/darwin-arm64, the runtime this checkout builds)
// is cloned for each run under .cache/host-channels/<run>/ (the package verifier and the profile
// preparation accept only repository-owned artifacts) and removed with the run.
//
// It refuses (exit 64, nothing written) outside the test isolation guard. The run root is
// <os tmpdir>/devryan-host-channels/run-*, removed on every outcome unless --keep-artifacts or
// DEVRYAN_KEEP_ARTIFACTS=1. Exit 0: every target run passed, and with two or more runs the
// first two compared without a difference other than an explained one (compare.mjs
// EXPLAINED_CHECKS, each printed as `EXPLAINED`) and every planted bug was caught; 1: a difference or a failed target run; 2: a
// recording the comparer could not judge (a channel not armed, an unreadable recording); 64:
// refused. `--report` writes the comparison and the census as JSON (outside the run root).
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import { RunRefused, createBackendRun } from '../backend-conformance/run-scratch.mjs';
import { cloneTree, scratchParent } from '../qa/run-root.mjs';
import { ISOLATION_ROOT_VARIABLE } from '../test-isolation-check.mjs';
import { compareRecordings, differenceLine, isExplained, readRecording } from './compare.mjs';
import { censusOf, censusLines } from './census.mjs';
import { runPlants } from './plants.mjs';
import { TAP_SETUP_VARIABLE } from './tap.mjs';

const repository = fs.realpathSync(path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..'));
const TAP = path.join(repository, 'scripts/host-channels/tap.mjs');
export const SCRATCH_FAMILY = 'host-channels';
const TARGETS = Object.freeze({
  package: (artifactRoot, extra) => [path.join(repository, 'scripts/verify-opencode-v2-package.mjs'), '--artifact-root', artifactRoot, ...extra],
  live: (artifactRoot, extra) => [path.join(repository, 'scripts/host-channels/live-session.mjs'), '--artifact-root', artifactRoot, ...extra],
});
const log = (line) => process.stderr.write(`[host-channels] ${line}\n`);

function parse(argv) {
  const separator = argv.indexOf('--');
  const own = separator === -1 ? argv : argv.slice(0, separator);
  const extra = separator === -1 ? [] : argv.slice(separator + 1);
  const { values } = parseArgs({ args: own, options: { target: { type: 'string' }, runs: { type: 'string', default: '2' }, 'artifact-root': { type: 'string' },
    report: { type: 'string' }, 'keep-artifacts': { type: 'boolean', default: false } } });
  if (!Object.hasOwn(TARGETS, values.target ?? '')) throw new Error(`--target must be one of ${Object.keys(TARGETS).join(', ')}`);
  if (!/^[1-9]$/.test(values.runs)) throw new Error('--runs must be 1 to 9');
  return { target: values.target, runs: Number(values.runs), artifactRoot: path.resolve(values['artifact-root'] ?? path.join(repository, 'packages/web/runtime/darwin-arm64')),
    report: values.report ? path.resolve(values.report) : null, keepArtifacts: values['keep-artifacts'], extra };
}

/** Runs the target once with the tap; resolves with its exit and the folder its recordings are in. */
function recordOnce({ run, index, target, artifactRoot, extra, children }) {
  const outDir = run.makeDirectory(`recording-${index}`);
  const setup = run.writeFile(`tap-setup-${index}.json`, JSON.stringify({ v: 1, outDir, isolationRoot: process.env[ISOLATION_ROOT_VARIABLE] }));
  const logFile = run.openNew(`target-${index}.log`);
  // The setup rides on the tap's URL too: a child the target forks inherits `--import` but not, through a launch environment, the variable.
  const tapUrl = `${pathToFileURL(TAP).href}?setup=${encodeURIComponent(setup)}`;
  const args = [`--import=${tapUrl}`, ...TARGETS[target](artifactRoot, extra)];
  log(`run ${index}: node --import=<tap> ${args.slice(1).map((arg) => path.relative(repository, arg) || arg).join(' ')}`);
  const started = Date.now();
  const child = spawn(process.execPath, args, { cwd: repository, env: { ...process.env, [TAP_SETUP_VARIABLE]: setup }, stdio: ['ignore', logFile.fd, logFile.fd] });
  children.add(child);
  return new Promise((resolve) => {
    child.once('error', (error) => { children.delete(child); fs.closeSync(logFile.fd); resolve({ index, outDir, code: null, signal: null, error: String(error.message), ms: Date.now() - started, log: logFile.path }); });
    child.once('exit', (code, signal) => { children.delete(child); fs.closeSync(logFile.fd); resolve({ index, outDir, code, signal, ms: Date.now() - started, log: logFile.path }); });
  });
}

const tail = (file, bytes = 4000) => { try { const text = fs.readFileSync(file, 'utf8'); return text.slice(-bytes); } catch { return ''; } };

export async function main(argv = process.argv.slice(2)) {
  let options;
  try { options = parse(argv); } catch (error) { log(error.message); return 64; }
  const children = new Set();
  const external = [];
  const cacheParent = path.join(repository, '.cache', 'host-channels');
  // The clone parent goes with its last clone, so a run leaves no new scratch in .cache/ (validate checks it).
  const removeExternal = () => {
    for (const target of external.splice(0)) fs.rmSync(target, { recursive: true, force: true });
    try { fs.rmdirSync(cacheParent); } catch (error) { if (error?.code !== 'ENOENT' && error?.code !== 'ENOTEMPTY') throw error; }
  };
  let run;
  try {
    run = createBackendRun({ owner: 'host-channels', parent: scratchParent(SCRATCH_FAMILY), keepArtifacts: options.keepArtifacts,
      onInterrupt: () => { for (const child of children) child.kill('SIGTERM'); removeExternal(); } });
  } catch (error) {
    if (error instanceof RunRefused) { log(error.message); return 64; }
    throw error;
  }
  let status = 'failed';
  try {
    fs.mkdirSync(cacheParent, { recursive: true, mode: 0o700 });
    const runs = [];
    for (let index = 1; index <= options.runs; index += 1) {
      // Every run uses the same clone path (made and removed in turn), so the runtime's paths are equal in each recording.
      const artifactRoot = path.join(cacheParent, `${path.basename(run.dir)}-artifacts`);
      external.push(artifactRoot);
      cloneTree(options.artifactRoot, artifactRoot);
      const outcome = await recordOnce({ run, index, target: options.target, artifactRoot, extra: options.extra, children });
      log(`run ${index}: exit ${outcome.code ?? outcome.signal} after ${Math.round(outcome.ms / 1000)} s`);
      if (outcome.code !== 0) log(`run ${index} log tail:\n${tail(outcome.log)}`);
      fs.rmSync(artifactRoot, { recursive: true, force: true });
      external.splice(external.indexOf(artifactRoot), 1);
      runs.push(outcome);
    }
    const recordings = runs.map((outcome) => readRecording(outcome.outDir));
    const census = censusOf(recordings);
    for (const line of censusLines(census)) process.stdout.write(`${line}\n`);
    let comparison = null;
    let plants = [];
    if (recordings.length >= 2) {
      comparison = compareRecordings(recordings[0], recordings[1]);
      const explained = comparison.differences.filter(isExplained);
      for (const difference of comparison.differences) process.stdout.write(`${isExplained(difference) ? 'EXPLAINED' : 'DIFFERENCE'} ${differenceLine(difference)}\n`);
      for (const problem of comparison.problems) process.stdout.write(`PROBLEM ${problem}\n`);
      process.stdout.write(`compared: ${comparison.compared} records, ${comparison.differences.length - explained.length} differences, ${explained.length} explained (read-moment), ${comparison.problems.length} problems\n`);
      plants = runPlants(recordings[0], recordings[1], comparison);
      for (const plant of plants) process.stdout.write(`PLANT ${plant.id}: ${!plant.applicable ? 'not applicable (nothing to plant in)' : plant.caught ? `caught by ${plant.check}` : `NOT caught (checks ${plant.checks.join(', ') || 'none'})`}${plant.where ? ` [${plant.where}]` : ''}\n`);
    }
    if (options.report) fs.writeFileSync(options.report, `${JSON.stringify({ target: options.target, runs: runs.map(({ outDir: _outDir, log: _log, ...rest }) => rest), census, comparison, plants }, null, 1)}\n`, { mode: 0o600 });
    const failedRun = runs.some((outcome) => outcome.code !== 0);
    const missedPlant = plants.some((plant) => plant.applicable && !plant.caught);
    const unexplained = comparison ? comparison.differences.filter((difference) => !isExplained(difference)).length : 0;
    status = failedRun || unexplained || missedPlant ? 'failed' : comparison?.problems.length ? 'failed' : 'passed';
    if (comparison?.problems.length && !failedRun && !unexplained) return finish(run, status, 2, removeExternal);
    return finish(run, status, status === 'passed' ? 0 : 1, removeExternal);
  } catch (error) {
    log(String(error?.stack ?? error));
    return finish(run, 'failed', 2, removeExternal);
  }
}

function finish(run, status, code, removeExternal) {
  removeExternal();
  run.finish(status);
  return code;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) process.exitCode = await main();
