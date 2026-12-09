#!/usr/bin/env node
// The random-pair differential of the ledger's text diff, by hand: this tree's
// `mutationDiff` (the Rust core) against `javascriptMutationDiff` of the
// reference commit (scripts/perf/ledger-diff-reference.mjs, checked out as a
// git worktree under the OS temp dir and removed afterwards). R2's shapes
// (packages/harness-runtime/native/ledger-core/tests/mutation-diff-shapes.mjs):
// seeded random pairs for a time budget, budgets that run out inside the
// second recursive call, every small pair exhaustively, and the 8 MiB limit.
// The per-push guarantee is the frozen reference
// (lib/session-mutation-text.reference.test.js); this runs open-ended.
//
//   <runtime> scripts/perf/mutation-diff-differential.mjs [--ms 60000] [--pairs 1000] [--seed 20261111] [--extended]
//     [--reference <checkout of the reference commit>] [--out <report.json>]
//   --extended adds pairs of 4 to 64 KiB and R0's exhaustive lengths ('ab' to 8, 'abc' to 5; about 6.3 million
//   comparisons). <runtime> is Electron's Node, node or bun. Exits 1 on any difference, or when a call was not
//   answered by the Rust core.
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { openLedgerDiffReference } from './ledger-diff-reference.mjs';
import { MUTATION_DIFF_WORK_BUDGET, mutationDiff, mutationDiffPaths } from '../../packages/harness-runtime/lib/session-mutation-text.js';
import { LEDGER_CORE_RETAINED_MEMORY_BYTES, ledgerCore } from '../../packages/harness-runtime/lib/ledger-core.js';
import { DIFFERENTIAL_SEED, EXHAUSTIVE_BUDGETS, EXHAUSTIVE_SETS, describeChanges, exhaustiveStrings, limitCases, pairKinds, randomPairs, sameResult, secondCallCases }
  from '../../packages/harness-runtime/native/ledger-core/tests/mutation-diff-shapes.mjs';

export function parseDifferentialArgs(argv) {
  const options = { ms: 60_000, pairs: 1_000, seed: DIFFERENTIAL_SEED, extended: false, reference: null, out: null };
  for (let index = 0; index < argv.length; index += 1) {
    const flag = argv[index];
    const value = () => {
      const next = argv[index + 1];
      if (next === undefined || next.startsWith('--')) throw new Error(`${flag} requires a value`);
      index += 1; return next;
    };
    const count = () => { const parsed = Number(value()); if (!Number.isSafeInteger(parsed) || parsed < 1) throw new Error(`${flag} must be a positive integer`); return parsed; };
    if (flag === '--ms') options.ms = count();
    else if (flag === '--pairs') options.pairs = count();
    else if (flag === '--seed') options.seed = count();
    else if (flag === '--extended') options.extended = true;
    else if (flag === '--reference') options.reference = path.resolve(value());
    else if (flag === '--out') options.out = path.resolve(value());
    else throw new Error(`Unknown option ${flag}`);
  }
  return options;
}

export async function runDifferential(options) {
  const reference = await openLedgerDiffReference({ reference: options.reference, owner: 'scripts/perf/mutation-diff-differential.mjs' });
  const previous = process.env.DEVRYAN_LEDGER_RUST;
  process.env.DEVRYAN_LEDGER_RUST = '1';
  const started = performance.now();
  const report = { runtime: process.versions.electron ? `electron-node ${process.version}` : process.versions.bun ? `bun ${process.versions.bun}` : `node ${process.version}`,
    reference: reference.commit, seed: options.seed, extended: options.extended, loadStart: os.loadavg(), parts: {} };
  try {
    const javascript = reference.javascriptMutationDiff;
    const part = (name) => (report.parts[name] = { compared: 0, rust: 0, early: 0, unanswered: 0, mismatches: [] });
    const compare = (state, label, before, after, budget) => {
      const options_ = budget === undefined ? undefined : { budget };
      const expected = javascript(before, after, options_);
      const start = mutationDiffPaths();
      const actual = mutationDiff(before, after, options_);
      const end = mutationDiffPaths();
      state.compared += 1;
      if (end.rust !== start.rust) state.rust += 1;
      else if (end.early !== start.early) state.early += 1;
      else state.unanswered += 1;
      if (!sameResult(expected, actual) && state.mismatches.length < 20) {
        state.mismatches.push({ label, budget, before: Buffer.from(before, 'latin1').toString('base64').slice(0, 400),
          after: Buffer.from(after, 'latin1').toString('base64').slice(0, 400), expected: describeChanges(expected), actual: describeChanges(actual) });
      }
    };

    const random = part('random');
    const cover = { pairs: 0, oneAsciiSide: 0, fourByteShared: 0, unrelated: 0, emptySide: 0, earlyExit: 0, large: 0 };
    const pairs = randomPairs(options.seed, { large: options.extended, workBudget: MUTATION_DIFF_WORK_BUDGET });
    const randomStarted = performance.now();
    while (cover.pairs < options.pairs || performance.now() - randomStarted < options.ms) {
      const pair = pairs.next();
      const kinds = pairKinds(pair.before, pair.after);
      cover.pairs += 1;
      for (const kind of ['oneAsciiSide', 'fourByteShared', 'emptySide']) if (kinds[kind]) cover[kind] += 1;
      if (pair.unrelated) cover.unrelated += 1;
      if (pair.tail) cover.earlyExit += 1;
      if (pair.large) cover.large += 1;
      for (const [name, budget] of pair.budgets) compare(random, `seed ${options.seed} pair ${pair.index} budget ${name}`, pair.before, pair.after, budget);
    }
    random.cover = cover;

    const windowState = part('second-call');
    const windowStarted = performance.now();
    const windows = secondCallCases((before, after, budgetOptions) => javascript(before, after, budgetOptions),
      { seed: options.seed ^ 0x5eed, until: () => performance.now() - windowStarted < Math.max(1_000, options.ms / 2) });
    for (const entry of windows.cases) for (const budget of entry.budgets) compare(windowState, `${entry.label} budget ${budget}`, entry.before, entry.after, budget);
    Object.assign(windowState, { windows: windows.windows, inWindow: windows.cases.reduce((sum, entry) => sum + entry.inWindow.length, 0) });

    const exhaustive = part('exhaustive');
    const sets = options.extended ? EXHAUSTIVE_SETS.extended : EXHAUSTIVE_SETS.regular;
    for (const [alphabet, length] of sets) {
      const all = exhaustiveStrings(alphabet, length);
      for (const before of all) for (const after of all) for (const budget of EXHAUSTIVE_BUDGETS) compare(exhaustive, `exhaustive ${alphabet} budget ${budget}`, before, after, budget);
    }
    exhaustive.sets = sets;

    const limit = part('limit');
    for (const entry of limitCases(MUTATION_DIFF_WORK_BUDGET)) compare(limit, entry.name, entry.before, entry.after, entry.budget);
    limit.retainedBytes = ledgerCore.inspect().memoryBytes;
  } finally {
    if (previous === undefined) delete process.env.DEVRYAN_LEDGER_RUST; else process.env.DEVRYAN_LEDGER_RUST = previous;
    reference.close();
  }
  report.elapsedMs = Math.round(performance.now() - started);
  report.loadEnd = os.loadavg();
  const parts = Object.values(report.parts);
  report.failed = parts.some((state) => state.mismatches.length || state.unanswered) || report.parts.limit.retainedBytes > LEDGER_CORE_RETAINED_MEMORY_BYTES
    || report.parts['second-call'].windows <= 10 || report.parts['second-call'].inWindow <= 10
    || Object.entries(report.parts.random.cover).some(([name, count]) => count === 0 && (name !== 'large' || options.extended));
  return report;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const options = parseDifferentialArgs(process.argv.slice(2));
  const report = await runDifferential(options);
  const json = JSON.stringify(report, null, 2);
  if (options.out) await fs.writeFile(options.out, `${json}\n`);
  console.log(json);
  if (report.failed) process.exitCode = 1;
}
