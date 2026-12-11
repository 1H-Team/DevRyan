// The inputs that judge the ledger's text diff (`mutationDiff`, answered by
// the Rust core) against the JavaScript diff it replaced: R2's differential
// shapes (reports/R2.md §3), shared by the frozen vectors' generator
// (generate-mutation-diff-reference.mjs) and the by-hand differential
// (scripts/perf/mutation-diff-differential.mjs). Nothing here diffs; where a
// shape needs a diff to place its budgets, the caller passes the reference.
// Texts are latin1 byte strings.
import { isUtf8 } from 'node:buffer';

export const DIFFERENTIAL_SEED = 20261111;
/** session-mutation-files.js GRANULAR_TEXT_BYTES: the largest text the ledger diffs. */
export const GRANULAR_TEXT_BYTES = 8 * 1024 * 1024;

export const latin1 = (utf8) => Buffer.from(utf8, 'utf8').toString('latin1');

/** xorshift32: a small, seedable generator independent of Math.random. */
export function generator(seed) {
  let state = (seed >>> 0) || 1;
  const random = () => { state ^= state << 13; state >>>= 0; state ^= state >>> 17; state ^= state << 5; state >>>= 0; return state / 4294967296; };
  const int = (limit) => Math.floor(random() * limit);
  const pick = (list) => list[int(list.length)];
  return { random, int, pick };
}

export const ASCII = [[...'ab'], [...'abc\n'], [...'abcdefgh \n'], [...'aab'], [...'ab\n\t {}();']];
// Four-byte code points sharing their leading bytes: U+1F600-1F602 (F0 9F 98 8x),
// U+1F680-1F681 (F0 9F 9A 8x), U+10000-10001 (F0 90 80 8x).
export const FOUR_BYTE = ['😀', '😁', '😂', '🚀', '🚁', '𐀀', '𐀁'].map(latin1);
const WIDE = ['é', 'è', 'ê', '中', '丸', '丹', '😀', '😁', '😂', '🚀', '🚁', '𐀀', '𐀁'].map(latin1);
export const NON_ASCII = [['a', 'b', '\n', ...WIDE], ['a', ...FOUR_BYTE], FOUR_BYTE, ['a', ...['é', 'è'].map(latin1)], ['a', 'b', ...['中', '丸'].map(latin1)]];
const ALPHABETS = [...ASCII, ...NON_ASCII];
const NON_ASCII_BYTE = /[\x80-\xff]/;

/** Same kinds, same texts, nothing else on any change. */
export function sameResult(expected, actual) {
  return expected.length === actual.length && expected.every((change, index) => {
    const other = actual[index];
    return Object.keys(other).join() === 'kind,text' && Object.keys(change).join() === 'kind,text' && change.kind === other.kind && change.text === other.text;
  });
}
export const describeChanges = (changes) => changes.map((change) => `${change.kind}:${change.text.length}`).join(' ');

/** What a pair exercises, for the coverage checks. */
export function pairKinds(before, after) {
  return {
    oneAsciiSide: NON_ASCII_BYTE.test(before) !== NON_ASCII_BYTE.test(after),
    fourByteShared: FOUR_BYTE.filter((unit) => before.includes(unit) || after.includes(unit)).length >= 2,
    emptySide: !before || !after,
    earlyExit: before === after || [before, after].some((text) => text.includes('\0') || !isUtf8(Buffer.from(text, 'latin1'))),
  };
}

/**
 * R2's random pairs: mostly short, so a budget runs out in every part of the
 * recursion; some longer; with `large`, also edits of 4 to 64 KiB. Unrelated
 * pairs, edits, one ASCII side against a non-ASCII side, empty sides, and a few
 * NUL or invalid UTF-8 tails. Each pair carries its budgets as [name, budget]
 * (budget undefined: the caller's default). `next()` returns the next pair.
 */
export function randomPairs(seed = DIFFERENTIAL_SEED, { large = false, workBudget }) {
  const { random, int, pick } = generator(seed);
  const make = (pieces, length) => Array.from({ length }, () => pick(pieces));
  const edit = (units, pieces) => {
    const result = [...units];
    for (let k = 0, n = 1 + int(6); k < n; k += 1) result.splice(int(result.length + 1), int(4), ...make(pieces, int(5)));
    return result;
  };
  let index = 0;
  const next = () => {
    const roll = random();
    const length = roll < 0.85 ? int(48) : roll < 0.99 || !large ? int(400) : 4096 + int(60_000);
    // A large pair is an edit: unrelated large texts only spend the budget.
    const shape = length >= 4096 ? 1 + int(3) : int(4);
    let aPieces = pick(ALPHABETS), bPieces = aPieces;
    if (shape === 3) { aPieces = pick(ASCII); bPieces = pick(NON_ASCII); if (random() < 0.5) [aPieces, bPieces] = [bPieces, aPieces]; }
    let a = make(aPieces, length);
    let b = shape === 0 ? make(bPieces, int(length + 8)) : edit(a, bPieces);
    if (random() < 0.04) { if (random() < 0.5) a = []; else b = []; }
    let before = a.join(''), after = b.join('');
    let tail = false;
    if (random() < 0.01) { if (random() < 0.5) before += '\0'; else after += '\xc3'; tail = true; }
    const total = before.length + after.length;
    const budgets = [['default', undefined], ['zero', 0], ['one', 1], ['small', 2 + int(30)],
      ['random', 1 + int(Math.min(Math.max(1, total * total / 4), 2 * workBudget))]];
    if (random() < 0.05) budgets.push(['negative', -1 - int(10)]);
    const pair = { index, before, after, budgets, unrelated: shape === 0, large: length >= 4096, tail };
    index += 1;
    return pair;
  };
  return { next };
}

/**
 * Budgets that run out inside the second recursive call: before = A1 + SEP +
 * A2, after = B1 + SEP + B2, with SEP a run of a unit neither half uses, so the
 * top-level split falls inside SEP. A budget that leaves the first half as an
 * unlimited diff has it, keeps SEP equal and still changes the result ran out
 * inside the second call. `reference(before, after, options)` is the
 * JavaScript diff. Returns { cases: [{ label, before, after, budgets, inWindow }], windows }.
 */
export function secondCallCases(reference, { seed = DIFFERENTIAL_SEED ^ 0x5eed, attempts = 400, until = () => true } = {}) {
  const { int, pick } = generator(seed);
  const separator = 'Z'.repeat(32);
  const unlimited = { budget: Number.MAX_SAFE_INTEGER };
  const spans = (changes) => {
    let x = 0, y = 0;
    return changes.map(({ kind, text }) => {
      const span = { kind, x, y, length: text.length };
      if (kind !== 'insert') x += text.length;
      if (kind !== 'delete') y += text.length;
      return span;
    });
  };
  const left = (changes, X, Y) => spans(changes).filter((span) => span.x + (span.kind === 'insert' ? 0 : span.length) <= X
    && span.y + (span.kind === 'delete' ? 0 : span.length) <= Y && !(span.kind === 'equal' && span.x + span.length > X));
  const sameSpans = (p, q) => p.length === q.length && p.every((span, index) => Object.entries(span).every(([key, value]) => q[index][key] === value));
  const keepsSeparator = (changes, X) => spans(changes).some((span) => span.kind === 'equal' && span.x <= X && span.x + span.length >= X + separator.length);
  const cases = [];
  let windows = 0;
  for (let attempt = 0; attempt < attempts && until(); attempt += 1) {
    const pieces = pick([[...'ab'], [...'ab\n'], ['a', ...FOUR_BYTE.slice(0, 3)], [...'abc']]);
    const make = (length) => Array.from({ length }, () => pick(pieces)).join('');
    const a1 = make(4 + int(8)), cut = int(a1.length + 1);
    const b1 = `${a1.slice(0, cut)}c${a1.slice(cut)}`;
    const a2 = make(30 + int(60)), b2 = make(30 + int(60));
    const before = `${a1}${separator}${a2}`, after = `${b1}${separator}${b2}`;
    const full = reference(before, after, unlimited);
    const X = a1.length, Y = b1.length;
    const fullLeft = left(full, X, Y);
    if (!keepsSeparator(full, X) || !fullLeft.some((span) => span.kind === 'insert')) continue;
    const leftDone = (budget) => { const changes = reference(before, after, { budget }); return keepsSeparator(changes, X) && sameSpans(left(changes, X, Y), fullLeft); };
    const complete = (budget) => sameResult(full, reference(before, after, { budget }));
    // Smallest budgets at which the first half is done and the whole diff is
    // done (both monotone in the budget), by doubling then bisection.
    const smallest = (predicate) => {
      let high = 1;
      while (!predicate(high)) high *= 2;
      let low = Math.floor(high / 2);
      while (low + 1 < high) { const middle = Math.floor((low + high) / 2); if (predicate(middle)) high = middle; else low = middle; }
      return high;
    };
    const leftAt = smallest(leftDone), fullAt = smallest(complete);
    if (leftAt >= fullAt) continue;
    windows += 1;
    const budgets = [...new Set([leftAt, leftAt + 1, fullAt - 1, fullAt, leftAt + int(fullAt - leftAt)])];
    const inWindow = budgets.filter((budget) => budget < fullAt && leftDone(budget) && !complete(budget));
    cases.push({ label: `second call ${attempt}`, before, after, budgets, inWindow });
  }
  return { cases, windows };
}

/** Every string over `alphabet` up to `length` units, shortest first. */
export function exhaustiveStrings(alphabet, length) {
  const out = [''];
  let layer = [''];
  for (let size = 1; size <= length; size += 1) { layer = layer.flatMap((text) => [...alphabet].map((unit) => text + unit)); out.push(...layer); }
  return out;
}
/** R2's exhaustive search: every pair over these alphabets and lengths, under these budgets (undefined: the default). */
export const EXHAUSTIVE_SETS = Object.freeze({ regular: Object.freeze([['ab', 4], ['abc', 3]]), extended: Object.freeze([['ab', 8], ['abc', 5]]) });
export const EXHAUSTIVE_BUDGETS = Object.freeze([undefined, 0, 1, 2, 3, 4, 5, 6, 8, 10, 13, 17, 22, 30, 40, 60]);

/**
 * Texts at and near the 8 MiB granular limit, by name: exactly 8 MiB of ASCII
 * against one byte under it (two edits far apart), non-ASCII at 8 MiB - 3
 * bytes (four-byte code points sharing leading bytes) against 8 MiB - 1,
 * empty against 8 MiB - 3, and budget 1 on the largest pair. Built on demand:
 * the frozen vectors name them instead of holding 64 MiB of text.
 */
export function limitCases(workBudget) {
  const line = (index) => `  const value${index % 997} = compute(${index}); // line ${index}\n`;
  let ascii = '';
  for (let index = 0; ascii.length < GRANULAR_TEXT_BYTES; index += 1) ascii += line(index);
  ascii = ascii.slice(0, GRANULAR_TEXT_BYTES);
  const at = (text, fraction, insert, remove = 0) => { const offset = text.indexOf('\n', Math.floor(text.length * fraction)) + 1; return text.slice(0, offset) + insert + text.slice(offset + remove); };
  const nearAscii = at(at(ascii, 0.9, 'inserted one\n', 14), 0.1, '', 1);
  if (nearAscii.length !== GRANULAR_TEXT_BYTES - 2) throw new Error('limitCases: the near-limit ASCII text changed shape');
  const prefix = latin1('// café 😀😁 🚀\n');
  const wide = (prefix + ascii).slice(0, GRANULAR_TEXT_BYTES - 3);
  const wideAfter = at(at(wide, 0.5, latin1('  😂 é\n')), 0.95, latin1('  😁\n'));
  return [
    { name: '8 MiB ASCII', before: ascii, after: `${nearAscii.slice(0, GRANULAR_TEXT_BYTES - 1)}\n`, budget: workBudget },
    { name: '8 MiB non-ASCII', before: wide, after: wideAfter.slice(0, GRANULAR_TEXT_BYTES - 1), budget: undefined },
    { name: '8 MiB against empty', before: '', after: wide, budget: undefined },
    { name: '8 MiB budget 1', before: ascii, after: nearAscii, budget: 1 },
  ];
}

/**
 * The loader's instance-reuse shapes (lib/ledger-core.test.js): an edit near
 * each end of a repeated line, at 32 KiB, 256 KiB (an instance below the 8 MiB
 * memory cap is kept) and 2 MiB (one past it is dropped), at the default budget.
 */
export function loaderCases() {
  const line = 'const value = ledger.run(text);\n';
  const edited = (text) => `${text.slice(0, 1000)}X${text.slice(1001, text.length - 1000)}Y${text.slice(text.length - 999)}`;
  return [32 * 1024, 256 * 1024, 2 * 1024 * 1024].map((size) => {
    const before = line.repeat(size / line.length);
    return { name: `loader ${size / 1024} KiB`, before, after: edited(before), budget: undefined };
  });
}

/** Every shape the frozen vectors name instead of holding, by name. */
export function namedShapes(workBudget) {
  return new Map([...limitCases(workBudget), ...loaderCases()].map((entry) => [entry.name, entry]));
}
