#!/usr/bin/env node
// Planted bugs in the Rust scheduler core: each entry changes one thing in the
// crate's Rust (a launch a job early or late, a save skipped or added, two
// inputs swapped, an await merged or split, a timer delay off by one, a retry
// timer added, object identity lost), and the scheduler conformance harness
// must report the named scenario (or a case of the named test file)
// `different` by the named replay check or comparer rule. The run copies the workspace's three crates and the ledger
// sources the JavaScript layer compiles by path into a private scratch folder
// under the OS temp dir (removed on success, failure and interruption;
// --keep-artifacts keeps it), records the scenarios and test files once, builds the
// candidate (cargo on PATH, the pinned toolchain) unchanged and then once per
// bug, and replays the recording against each build. One cargo build or one
// replay at a time.
//
//   node packages/native/crates/scheduler-core/tests/scheduler-core-planted-bugs.mjs [--only <id>,...] [--wasm] [--keep-artifacts]
//
// `--wasm` builds each copy as the WebAssembly module instead (crates/scheduler-core-wasm, release, as the
// product's) and replays through the in-process channel with `eager` on, as the product's shell runs the core
// (plan package X3b).
//
// Exit code 1 when a planted bug survives (or is caught by another check or in
// another scenario than the one named), when the unchanged build does not
// reproduce every scenario, or when a planting site no longer exists.
import { spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createRunRoot, scratchParent } from '../../../../../scripts/qa/run-root.mjs';
import { recordQuick } from '../../../../../scripts/scheduler-conformance/closure.mjs';
import { runProcess, wasmChannel } from '../../../../../scripts/scheduler-conformance/process-run.mjs';
import { prepareCopy } from '../../../../../scripts/scheduler-conformance/replay.mjs';
import { MODULE_PLANTED_BUGS, PLANT_SCENARIOS, PLANT_TESTS, PLANTED_BUGS, PROCESS_TRANSPORT_PLANTS, plantFile, plantingProblems } from './scheduler-core-plants.mjs';

const REPOSITORY_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..', '..', '..', '..');
const NATIVE = path.join(REPOSITORY_ROOT, 'packages', 'native');
const CRATE = path.join(NATIVE, 'crates', 'scheduler-core');

export { PLANT_SCENARIOS, PLANT_TESTS, PLANTED_BUGS, plantingProblems };

/** Whether a plant run caught the bug where it is expected: the named scenario `different` by the named check or rule. */
export function judgePlant(results, expected) {
  const [scenario, check] = expected.split(':');
  // A scenario by its name; a test file by its file name (any of its cases).
  const named = (result) => (scenario.endsWith('.test.js') ? result.id.includes(`${scenario}:`) : result.id.includes(` ${scenario} #`));
  const matches = (result) => named(result) && result.outcome === 'different';
  const hit = results.find((result) => matches(result) && (result.check === check || result.rule === check)) ?? results.find(matches);
  const caught = Boolean(hit && (hit.check === check || hit.rule === check));
  const different = results.filter((result) => result.outcome === 'different').map((result) => `${/ (\S+(?: crash at save \d+ \w+)?) #\d+$/.exec(result.id)?.[1] ?? result.id}: ${result.check}${result.rule ? `/${result.rule}` : ''}`);
  return { caught, hit: hit ? `${hit.check}${hit.rule ? `/${hit.rule}` : ''} at #${hit.at}, comparer rules ${hit.compare?.rules?.join(',') || 'none'}` : null, different };
}

async function main() {
  const argv = process.argv.slice(2);
  const onlyAt = argv.indexOf('--only');
  const only = onlyAt >= 0 ? new Set(argv[onlyAt + 1].split(',')) : null;
  const wasm = argv.includes('--wasm');
  const problems = plantingProblems();
  if (problems.length) throw new Error(problems.join('\n'));
  const run = createRunRoot({ parent: scratchParent('qa'), prefix: 'scheduler-core-planted-', owner: 'scheduler-core-planted-bugs' });
  let status = 'failed';
  try {
    const root = path.join(run.dir, 'repo');
    const workspace = path.join(root, 'packages', 'native');
    mkdirSync(path.join(workspace, 'crates'), { recursive: true });
    for (const file of ['Cargo.lock', 'rust-toolchain.toml']) cpSync(path.join(NATIVE, file), path.join(workspace, file));
    const manifest = readFileSync(path.join(NATIVE, 'Cargo.toml'), 'utf8').replace(/^members = \[[^\]]*\]/m, `members = ["crates/js-layer", "crates/scheduler-policy", "crates/scheduler-core"${wasm ? ', "crates/scheduler-core-wasm"' : ''}]`);
    writeFileSync(path.join(workspace, 'Cargo.toml'), manifest);
    for (const crate of ['js-layer', 'scheduler-policy', ...(wasm ? ['scheduler-core-wasm'] : [])]) cpSync(path.join(NATIVE, 'crates', crate), path.join(workspace, 'crates', crate), { recursive: true, filter: (source) => !source.includes(`${path.sep}tests${path.sep}vectors`) });
    for (const source of ['ledger-core/src/js', 'ledger/ledger-native/src/js.rs']) {
      cpSync(path.join(REPOSITORY_ROOT, 'packages', 'harness-runtime', 'native', source), path.join(root, 'packages', 'harness-runtime', 'native', source), { recursive: true });
    }
    const copy = path.join(workspace, 'crates', 'scheduler-core');
    cpSync(CRATE, copy, { recursive: true });
    const target = path.join(run.dir, 'target');
    const binary = path.join(target, 'debug', 'scheduler-candidate');
    const module = path.join(target, 'wasm32-unknown-unknown', 'release', 'devryan_scheduler_core_wasm.wasm');
    const args = wasm
      ? ['build', '--offline', '--quiet', '--release', '--target', 'wasm32-unknown-unknown', '-p', 'devryan-scheduler-core-wasm', '--lib']
      : ['build', '--offline', '--quiet', '-p', 'devryan-scheduler-core', '--bin', 'scheduler-candidate'];
    const build = () => spawnSync('cargo', args, { cwd: workspace, encoding: 'utf8', env: { ...process.env, CARGO_TARGET_DIR: target } });
    const baselineBuild = build();
    if (baselineBuild.status !== 0) throw new Error(`the unmodified copy does not build:\n${baselineBuild.stderr.slice(0, 3000)}`);
    const recorded = await recordQuick({ workDir: path.join(run.dir, 'record'), scenarios: [...PLANT_SCENARIOS], tests: [...PLANT_TESTS] });
    if (recorded.problems.length || recorded.scenarios.length !== 1 || recorded.tests.length !== PLANT_TESTS.length) throw new Error(`the scenarios and tests did not record: ${recorded.problems.join('; ')}`);
    const copyDir = prepareCopy(run.dir);
    const replay = () => runProcess({ files: [...recorded.scenarios, ...recorded.tests], copyDir, ...(wasm ? { channel: wasmChannel(module), eager: true } : { command: binary }) });
    const baseline = await replay();
    const scenarioCases = baseline.filter((result) => result.id.includes('scenarios.corpus'));
    // Plant scenarios refused later than what they plant (F10, F11: acknowledgeResult, confirmAgentHandoff) are compared up to their refusal.
    const failing = baseline.filter((result) => result.outcome === 'different' || result.outcome === 'inconclusive');
    if (scenarioCases.length !== PLANT_SCENARIOS.length || failing.length) throw new Error(`the unmodified build fails a plant case: ${failing.map((result) => `${result.id}: ${result.outcome} ${result.detail ?? ''}`).join('; ') || `${scenarioCases.length} scenario cases`}`);
    const tally = {};
    for (const result of baseline) tally[result.outcome] = (tally[result.outcome] ?? 0) + 1;
    console.log(`baseline: ${baseline.length} cases (${Object.entries(tally).map(([outcome, count]) => `${count} ${outcome}`).join(', ')}), none different`);
    const survivors = [];
    let ran = 0;
    // Under --wasm the process transport's plants are planted in the module's boundary instead.
    const plants = wasm
      ? [...PLANTED_BUGS.filter(([id]) => !PROCESS_TRANSPORT_PLANTS.has(id)).map((plant) => [...plant, path.join(copy, 'src')]),
        ...MODULE_PLANTED_BUGS.map((plant) => [...plant, path.join(workspace, 'crates', 'scheduler-core-wasm', 'src')])]
      : PLANTED_BUGS.map((plant) => [...plant, path.join(copy, 'src')]);
    for (const [id, file, find, replacement, expected, sourceDir] of plants) {
      if (only && !only.has(id)) continue;
      ran += 1;
      const planted = sourceDir === path.join(copy, 'src') ? path.join(sourceDir, plantFile(file)) : path.join(sourceDir, file);
      const original = readFileSync(planted, 'utf8');
      writeFileSync(planted, original.replace(find, () => replacement));
      let built;
      let results = [];
      try {
        built = build();
        if (built.status === 0) results = await replay();
      } finally {
        writeFileSync(planted, original);
      }
      if (built.status !== 0) throw new Error(`${id}: the planted copy does not build:\n${built.stderr.slice(0, 3000)}`);
      const judged = judgePlant(results, expected);
      console.log(`${judged.caught ? 'caught  ' : 'SURVIVED'} ${id} (expected ${expected}; ${judged.hit ? `${expected.split(':')[0]}: ${judged.hit}` : 'not different there'}; different: ${judged.different.join(', ') || 'none'})`);
      if (!judged.caught) survivors.push(id);
    }
    if (survivors.length) throw new Error(`planted bugs not caught where named: ${survivors.join(', ')}`);
    console.log(`Every planted bug is caught where named (${ran}).`);
    status = 'passed';
  } finally {
    run.finish(status);
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { await main(); } catch (error) { console.error(error instanceof Error ? error.message : String(error)); process.exitCode = 1; }
}
