#!/usr/bin/env node
// Writes mutation-diff-reference.jsonl.gz beside this file: what the
// JavaScript diff (`javascriptMutationDiff`, taken from the reference commit,
// scripts/perf/ledger-diff-reference.mjs) answers for R2's differential shapes
// and for a sample of real file pairs from the repository's history.
// `scripts/build-ledger-core.mjs --verify` holds the Rust core to it: it
// unpacks the file with `--replay <file>` (no reference checkout) into the
// binary form tests/diff_corpus.rs reads. Frozen: it is written once, at the
// reference commit; `--check` (by hand) regenerates it from a fresh checkout
// of that commit and fails on any difference.
//
//   node packages/harness-runtime/native/ledger-core/tests/generate-mutation-diff-reference.mjs [--check] [--reference <checkout>] | --replay <file>
//
// Gzipped JSON lines. The first line is the header ({ reference, generator,
// counts }); every other line is one input pair:
//   { group, name, before, after, results: [[budget, pairs], ...] }
// `before`/`after` are latin1 byte strings, or { shape: <name> } for the
// large texts of mutation-diff-shapes.mjs `namedShapes` (built on demand);
// `budget` null means mutationDiff's default (no options); `pairs` is the
// edit script as flat [kind, bytes, ...] (0 equal, 1 delete, 2 insert), as in
// vectors.tsv. Groups: random, large, window (budgets that run out inside the
// second recursive call; `inWindow` lists those that do), exhaustive, limit
// (8 MiB), loader (the retired WebAssembly loader's instance-reuse sizes), history (default budget; `commit` and `file` name the change).
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { isUtf8 } from 'node:buffer';
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { gunzipSync, gzipSync } from 'node:zlib';
import { LEDGER_DIFF_REFERENCE_COMMIT, openLedgerDiffReference } from '../../../../../scripts/perf/ledger-diff-reference.mjs';
import { DIFFERENTIAL_SEED, EXHAUSTIVE_BUDGETS, EXHAUSTIVE_SETS, exhaustiveStrings, limitCases, loaderCases, namedShapes, randomPairs, secondCallCases } from './mutation-diff-shapes.mjs';

export const REFERENCE_FILE = fileURLToPath(new URL('./mutation-diff-reference.jsonl.gz', import.meta.url));
const repositoryRoot = fileURLToPath(new URL('../../../../../', import.meta.url));
export const KIND_CODES = Object.freeze({ equal: 0, delete: 1, insert: 2 });
/** Sizes of the frozen sample, chosen so the file stays well under 2 MB (see the header). */
/** `MUTATION_DIFF_WORK_BUDGET` of ledger-core/src/text/apply.rs, the diff's default budget (`null` in the file). */
const DEFAULT_BUDGET = 4_000_000;
export const REFERENCE_COUNTS = Object.freeze({ random: 3000, large: 12, attempts: 400, history: { ascii: 150, nonAscii: 40, early: 1, emptySide: 8 }, historyMaxBytes: 32 * 1024 });

const flat = (changes) => changes.flatMap(({ kind, text }) => [KIND_CODES[kind], text.length]);

/** Distinct (old, new) blob pairs of every commit reachable from `commit`, against its first parent, with their paths. */
function historyChanges(commit) {
  const git = (args, input) => execFileSync('git', ['-C', repositoryRoot, ...args], { maxBuffer: 1 << 30, input });
  const commits = git(['rev-list', '--parents', commit]).toString().trim().split('\n').map((line) => line.split(' '));
  const seen = new Map();
  for (const [id, parent] of commits) {
    const raw = git(['diff-tree', '-r', '-z', '--no-renames', '--no-commit-id', ...(parent ? [parent, id] : ['--root', id])]).toString('latin1').split('\0').filter(Boolean);
    for (let index = 0; index + 1 < raw.length; index += 2) {
      const [oldMode, newMode, oldId, newId] = raw[index].slice(1).split(' ');
      if (oldMode === '160000' || newMode === '160000') continue;
      const key = `${oldId}:${newId}`;
      if (!seen.has(key)) seen.set(key, { commit: id, file: Buffer.from(raw[index + 1], 'latin1').toString('utf8'), oldId, newId });
    }
  }
  // A fixed order that does not depend on how history was walked.
  const order = (change) => createHash('sha256').update(`${change.oldId}:${change.newId}`).digest('hex');
  return { git, changes: [...seen.values()].map((change) => ({ ...change, order: order(change) })).sort((x, y) => (x.order < y.order ? -1 : 1)) };
}

function historySample(commit) {
  const { git, changes } = historyChanges(commit);
  const EMPTY = /^0+$/;
  const ids = [...new Set(changes.flatMap((change) => [change.oldId, change.newId]).filter((id) => !EMPTY.test(id)))];
  const sizes = new Map(git(['cat-file', '--batch-check'], `${ids.join('\n')}\n`).toString().trim().split('\n').map((line) => {
    const [id, , size] = line.split(' ');
    return [id, Number(size)];
  }));
  const size = (id) => (EMPTY.test(id) ? 0 : sizes.get(id));
  const quota = { ...REFERENCE_COUNTS.history };
  const picked = [];
  const fits = changes.filter((change) => size(change.oldId) <= REFERENCE_COUNTS.historyMaxBytes && size(change.newId) <= REFERENCE_COUNTS.historyMaxBytes);
  // Blobs in batches ("<id> blob <size>\n<bytes>\n" each), candidates in their fixed order.
  const read = (wanted) => {
    const output = git(['cat-file', '--batch'], `${wanted.join('\n')}\n`);
    const blobs = new Map();
    for (let offset = 0, index = 0; index < wanted.length; index += 1) {
      const end = output.indexOf(10, offset);
      const bytes = Number(output.subarray(offset, end).toString().split(' ')[2]);
      blobs.set(wanted[index], output.subarray(end + 1, end + 1 + bytes));
      offset = end + 1 + bytes + 1;
    }
    return blobs;
  };
  for (let start = 0; start < fits.length && Object.values(quota).some((left) => left > 0); start += 256) {
    const batch = fits.slice(start, start + 256);
    const blobs = read([...new Set(batch.flatMap((change) => [change.oldId, change.newId]).filter((id) => !EMPTY.test(id)))]);
    for (const change of batch) {
      const before = EMPTY.test(change.oldId) ? Buffer.alloc(0) : blobs.get(change.oldId);
      const after = EMPTY.test(change.newId) ? Buffer.alloc(0) : blobs.get(change.newId);
      const kind = !before.length || !after.length ? 'emptySide'
        : [before, after].some((bytes) => bytes.includes(0) || !isUtf8(bytes)) ? 'early'
          : [before, after].some((bytes) => bytes.some((byte) => byte > 0x7f)) ? 'nonAscii' : 'ascii';
      if (!quota[kind]) continue;
      quota[kind] -= 1;
      picked.push({ ...change, kind, before: before.toString('latin1'), after: after.toString('latin1') });
    }
  }
  if (Object.values(quota).some((left) => left > 0)) throw new Error(`The history of ${commit} has too few file pairs for the sample: ${JSON.stringify(quota)} short`);
  return picked;
}

/** Every line of the reference file, as objects, from `reference` (javascriptMutationDiff). */
export function referenceLines(reference, workBudget, commit) {
  const diff = (before, after, budget) => flat(budget === undefined ? reference(before, after) : reference(before, after, { budget }));
  const lines = [];
  const add = (group, name, before, after, budgets, extra = {}) => {
    lines.push({ group, name, before, after, results: budgets.map((budget) => [budget ?? null, diff(before, after, budget)]), ...extra });
  };
  const random = randomPairs(DIFFERENTIAL_SEED, { workBudget });
  for (let index = 0; index < REFERENCE_COUNTS.random; index += 1) {
    const pair = random.next();
    add('random', `seed ${DIFFERENTIAL_SEED} pair ${pair.index}`, pair.before, pair.after, pair.budgets.map(([, budget]) => budget),
      { unrelated: pair.unrelated, tail: pair.tail });
  }
  // R2's extended run's large edits (4 to 64 KiB), drawn from their own seed.
  const large = randomPairs(DIFFERENTIAL_SEED + 1, { large: true, workBudget });
  for (let found = 0, index = 0; found < REFERENCE_COUNTS.large; index += 1) {
    if (index > 100_000) throw new Error('randomPairs drew too few large pairs');
    const pair = large.next();
    if (!pair.large) continue;
    found += 1;
    add('large', `seed ${DIFFERENTIAL_SEED + 1} pair ${pair.index}`, pair.before, pair.after, pair.budgets.map(([, budget]) => budget));
  }
  const windows = secondCallCases((before, after, options) => reference(before, after, options), { attempts: REFERENCE_COUNTS.attempts });
  for (const entry of windows.cases) add('window', entry.label, entry.before, entry.after, entry.budgets, { inWindow: entry.inWindow });
  for (const [alphabet, length] of EXHAUSTIVE_SETS.regular) {
    const all = exhaustiveStrings(alphabet, length);
    for (const before of all) for (const after of all) add('exhaustive', `${alphabet}`, before, after, EXHAUSTIVE_BUDGETS);
  }
  for (const [groupName, entries] of [['limit', limitCases(workBudget)], ['loader', loaderCases()]]) {
    for (const entry of entries) {
      lines.push({ group: groupName, name: entry.name, before: { shape: entry.name }, after: { shape: entry.name }, results: [[entry.budget ?? null, diff(entry.before, entry.after, entry.budget)]] });
    }
  }
  for (const change of historySample(commit)) {
    add('history', `${change.kind} ${change.oldId.slice(0, 12)}..${change.newId.slice(0, 12)}`, change.before, change.after, [undefined], { commit: change.commit, file: change.file });
  }
  return lines;
}

export function renderReference(lines, commit) {
  const counts = {};
  for (const line of lines) counts[line.group] = (counts[line.group] ?? 0) + 1;
  const header = { reference: { commit, function: 'javascriptMutationDiff', module: 'packages/harness-runtime/lib/session-mutation-text.js' },
    generator: 'packages/harness-runtime/native/ledger-core/tests/generate-mutation-diff-reference.mjs (a git worktree of the reference commit; R2 differential shapes, seed 20261111, and a hash-ordered sample of the history reachable from the reference commit)',
    counts };
  return gzipSync(`${[header, ...lines].map((line) => JSON.stringify(line)).join('\n')}\n`, { level: 9 });
}

/** The reference file as { header, lines }. */
export function readReference(file = REFERENCE_FILE) {
  const [header, ...lines] = gunzipSync(readFileSync(file)).toString('utf8').split('\n').filter(Boolean).map((line) => JSON.parse(line));
  return { header, lines };
}

/**
 * The reference file as tests/diff_corpus.rs reads it (the layout is in its
 * header): every pair with its texts built, every budget and answer. Fails
 * when the file holds other pairs than its header counts.
 */
export function replayCorpus({ header, lines } = readReference()) {
  const counts = {};
  for (const line of lines) counts[line.group] = (counts[line.group] ?? 0) + 1;
  if (JSON.stringify(counts) !== JSON.stringify(header.counts)) throw new Error(`${REFERENCE_FILE} holds ${JSON.stringify(counts)}, its header counts ${JSON.stringify(header.counts)}`);
  const shapes = namedShapes(DEFAULT_BUDGET), parts = [];
  const word = (value) => { const bytes = Buffer.alloc(4); bytes.writeUInt32LE(value); parts.push(bytes); };
  const blob = (bytes) => { word(bytes.length); parts.push(bytes); };
  word(lines.length);
  for (const { group, name, before, after, results } of lines) {
    const text = (value, side) => Buffer.from(typeof value === 'string' ? value : shapes.get(value.shape)[side], 'latin1');
    blob(Buffer.from(`${group}: ${name}`)); blob(text(before, 'before')); blob(text(after, 'after'));
    word(results.length);
    for (const [budget, pairs] of results) {
      const bytes = Buffer.alloc(8); bytes.writeBigInt64LE(BigInt(budget ?? DEFAULT_BUDGET)); parts.push(bytes);
      word(pairs.length);
      parts.push(Buffer.from(Uint32Array.from(pairs).buffer));
    }
  }
  return Buffer.concat(parts);
}

if (process.argv[1] && process.argv.includes('--replay') && fileURLToPath(import.meta.url) === path.resolve(process.argv[1])) {
  const file = process.argv[process.argv.indexOf('--replay') + 1];
  if (!file) throw new Error('--replay needs the file to write');
  writeFileSync(file, replayCorpus());
} else if (process.argv[1] && fileURLToPath(import.meta.url) === path.resolve(process.argv[1])) {
  const argv = process.argv.slice(2);
  const at = argv.indexOf('--reference');
  const reference = await openLedgerDiffReference({ reference: at >= 0 ? argv[at + 1] : null, owner: 'generate-mutation-diff-reference.mjs' });
  try {
    const { MUTATION_DIFF_WORK_BUDGET } = reference.text;
    const commit = reference.commit ?? LEDGER_DIFF_REFERENCE_COMMIT;
    const rendered = renderReference(referenceLines(reference.javascriptMutationDiff, MUTATION_DIFF_WORK_BUDGET, commit), commit);
    if (argv.includes('--check')) {
      const current = readFileSync(REFERENCE_FILE);
      if (!current.equals(rendered)) { console.error(`${REFERENCE_FILE} is not what the reference ${commit} writes`); process.exitCode = 1; }
      else console.log(`${REFERENCE_FILE} matches the reference ${commit}`);
    } else {
      writeFileSync(REFERENCE_FILE, rendered);
      console.log(`Wrote ${rendered.length} bytes to ${REFERENCE_FILE}`);
    }
  } finally { reference.close(); }
}
