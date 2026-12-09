// mutationDiff against the frozen reference: what the JavaScript diff of the
// reference commit (scripts/perf/ledger-diff-reference.mjs) answered for R2's
// differential shapes and for real file pairs from the repository's history,
// stored in native/ledger-core/tests/mutation-diff-reference.jsonl.gz. Needs
// neither cargo nor the JavaScript diff: the Rust core answers through the
// tracked WebAssembly module, and the path counters prove it did. The open-ended
// checks (time-sized random pairs, R0's exhaustive search, the history replay)
// run by hand against a checkout of the reference commit:
// scripts/perf/mutation-diff-differential.mjs and mutation-diff-history-replay.mjs.
import { afterAll, beforeAll, describe, expect, test } from 'bun:test';

import { LEDGER_CORE_RETAINED_MEMORY_BYTES, ledgerCore } from './ledger-core.js';
import { GRANULAR_TEXT_BYTES } from './session-mutation-files.js';
import { MUTATION_DIFF_WORK_BUDGET, javascriptMutationDiff, mutationDiff, mutationDiffPaths } from './session-mutation-text.js';
import { LEDGER_DIFF_REFERENCE_COMMIT } from '../../../scripts/perf/ledger-diff-reference.mjs';
import { REFERENCE_COUNTS, readReference } from '../native/ledger-core/tests/generate-mutation-diff-reference.mjs';
import { EXHAUSTIVE_BUDGETS, EXHAUSTIVE_SETS, GRANULAR_TEXT_BYTES as SHAPE_LIMIT, describeChanges, exhaustiveStrings, namedShapes, pairKinds, sameResult }
  from '../native/ledger-core/tests/mutation-diff-shapes.mjs';

const SWITCH = 'DEVRYAN_LEDGER_RUST';
let previous;
beforeAll(() => { previous = process.env[SWITCH]; process.env[SWITCH] = '1'; });
afterAll(() => { if (previous === undefined) delete process.env[SWITCH]; else process.env[SWITCH] = previous; });

const KINDS = ['equal', 'delete', 'insert'];
const { header, lines } = readReference();
const group = (name) => lines.filter((line) => line.group === name);

/** The reference's changes, rebuilt from its flat pairs by slicing the two texts. */
function expectedChanges(before, after, pairs) {
  const changes = [];
  for (let index = 0, x = 0, y = 0; index < pairs.length; index += 2) {
    const kind = KINDS[pairs[index]], bytes = pairs[index + 1];
    if (kind === 'insert') { changes.push({ kind, text: after.slice(y, y + bytes) }); y += bytes; }
    else { changes.push({ kind, text: before.slice(x, x + bytes) }); x += bytes; if (kind === 'equal') y += bytes; }
  }
  return changes;
}

/** Runs every result of `entries` through mutationDiff; returns the counts and the first mismatches. */
function check(entries, texts = (entry) => [entry.before, entry.after]) {
  const state = { compared: 0, rust: 0, early: 0, javascript: 0, mismatches: [] };
  for (const entry of entries) {
    const [before, after] = texts(entry);
    for (const [budget, pairs] of entry.results) {
      const expected = expectedChanges(before, after, pairs);
      const start = mutationDiffPaths();
      const actual = budget === null ? mutationDiff(before, after) : mutationDiff(before, after, { budget });
      const end = mutationDiffPaths();
      state.compared += 1;
      state.rust += end.rust - start.rust;
      state.early += end.early - start.early;
      state.javascript += end.javascript - start.javascript;
      if (!sameResult(expected, actual) && state.mismatches.length < 20) {
        state.mismatches.push({ group: entry.group, name: entry.name, budget, expected: describeChanges(expected), actual: describeChanges(actual) });
      }
    }
  }
  return state;
}

describe('mutationDiff equals the frozen JavaScript reference', () => {
  test('the reference names its commit and covers every R2 shape', () => {
    expect(header.reference).toEqual({ commit: LEDGER_DIFF_REFERENCE_COMMIT, function: 'javascriptMutationDiff', module: 'packages/harness-runtime/lib/session-mutation-text.js' });
    const counts = {};
    for (const line of lines) counts[line.group] = (counts[line.group] ?? 0) + 1;
    expect(header.counts).toEqual(counts);
    const exhaustive = EXHAUSTIVE_SETS.regular.reduce((sum, [alphabet, length]) => sum + exhaustiveStrings(alphabet, length).length ** 2, 0);
    expect(counts).toMatchObject({ random: REFERENCE_COUNTS.random, large: REFERENCE_COUNTS.large, exhaustive, limit: 4, loader: 3,
      history: Object.values(REFERENCE_COUNTS.history).reduce((sum, count) => sum + count, 0) });
    // The kinds of input R2's random generator is meant to reach, and its budgets.
    const random = [...group('random'), ...group('large')];
    const cover = { oneAsciiSide: 0, fourByteShared: 0, unrelated: 0, emptySide: 0, tail: 0, zero: 0, one: 0, negative: 0, default: 0, product: 0 };
    for (const line of random) {
      const kinds = pairKinds(line.before, line.after);
      for (const kind of ['oneAsciiSide', 'fourByteShared', 'emptySide']) if (kinds[kind]) cover[kind] += 1;
      if (line.unrelated) cover.unrelated += 1;
      if (line.tail) cover.tail += 1;
      for (const [budget] of line.results) {
        if (budget === 0) cover.zero += 1;
        else if (budget === 1) cover.one += 1;
        else if (budget === null) cover.default += 1;
        else if (budget < 0) cover.negative += 1;
      }
    }
    // The product budget, explicitly, on the 8 MiB pair; unrelated texts at the default work budget.
    cover.product = group('limit').filter((line) => line.results.some(([budget]) => budget === MUTATION_DIFF_WORK_BUDGET)).length;
    expect(Object.entries(cover).filter(([, count]) => count === 0).map(([name]) => name)).toEqual([]);
    expect(group('large').every((line) => line.before.length + line.after.length >= 4096)).toBe(true);
    // Budgets that run out inside the second recursive call.
    const windows = group('window');
    expect(windows.length).toBeGreaterThan(10);
    expect(windows.reduce((sum, line) => sum + line.inWindow.length, 0)).toBeGreaterThan(10);
    // Real file pairs: ASCII, non-ASCII, early exits (binary or invalid UTF-8) and one empty side.
    const history = {};
    for (const line of group('history')) { const kind = line.name.split(' ')[0]; history[kind] = (history[kind] ?? 0) + 1; }
    expect(history).toEqual(REFERENCE_COUNTS.history);
    expect(SHAPE_LIMIT).toBe(GRANULAR_TEXT_BYTES);
    expect(EXHAUSTIVE_BUDGETS[0]).toBeUndefined();
  });

  test('the reference is what the JavaScript diff of this tree answers', () => {
    // True at the reference commit only: the cutover deletes the JavaScript diff.
    const mismatches = [];
    const shapes = namedShapes(MUTATION_DIFF_WORK_BUDGET);
    for (const line of lines) {
      const { before, after } = typeof line.before === 'string' ? line : shapes.get(line.name);
      for (const [budget, pairs] of line.results) {
        const actual = budget === null ? javascriptMutationDiff(before, after) : javascriptMutationDiff(before, after, { budget });
        if (!sameResult(expectedChanges(before, after, pairs), actual) && mismatches.length < 20) mismatches.push(`${line.group} ${line.name} ${budget}`);
      }
    }
    expect(mismatches).toEqual([]);
  }, 300_000);

  for (const name of ['random', 'large', 'window', 'exhaustive', 'history']) {
    test(`${name} pairs`, () => {
      const state = check(group(name));
      if (state.mismatches.length) console.log(JSON.stringify({ reference: name, ...state }));
      expect(state.mismatches).toEqual([]);
      expect(state.javascript).toBe(0);
      expect(state.rust + state.early).toBe(state.compared);
      expect(state.rust).toBeGreaterThan(name === 'window' ? state.compared - 1 : state.compared * 0.5);
    }, 120_000);
  }

  test('texts at and near the 8 MiB granular limit and the loader\'s sizes, and nothing large retained', () => {
    const shapes = namedShapes(MUTATION_DIFF_WORK_BUDGET);
    const state = check([...group('limit'), ...group('loader')], (line) => { const entry = shapes.get(line.name); return [entry.before, entry.after]; });
    expect(state.mismatches).toEqual([]);
    expect(state.javascript).toBe(0);
    expect(state.rust).toBe(state.compared);
    expect(state.compared).toBe(7);
    // The instance an 8 MiB call grew is dropped, never kept.
    expect(ledgerCore.inspect().memoryBytes).toBeLessThanOrEqual(LEDGER_CORE_RETAINED_MEMORY_BYTES);
  }, 300_000);
});
