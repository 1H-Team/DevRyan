#!/usr/bin/env node
// The `regex` pseudo-family of the client-engine differential (package C10,
// decision CD3): the Rust client engine's regular expressions
// (packages/native/crates/client-engine/src/js/regex) against V8 (Electron's
// Node, decision CD2), on
//
// - every product pattern of the census (`regex-census.mjs`'s tracked list),
//   each with inputs from random walks over the pattern's syntax that make
//   it match, mutations of those (deletions, insertions, duplications, case
//   flips, units of the edge set: every `\s` member, U+0085, U+2028/9,
//   U+FEFF, U+00A0, `\r\n`, lone and paired surrogates, astral characters,
//   `$` and backtick), strings of the fixtures and random strings;
// - the grammar fuzz: random patterns of the whole subset, each with inputs
//   made the same way.
//
// Each (pattern, input) is a probe: `exec` at several `lastIndex` values,
// `test`, `match`, `matchAll`, `replace` with a probing template and with a
// function, `replaceAll`, `split` with three limits and `search`, answered
// as one JSON line by the V8 arm (this file, `--arm`, under Electron's Node)
// and by the Rust runner (`client-engine-runner --regex-probe`,
// src/regex_probe.rs), and the two lines compared. Deterministic: the same
// seed gives the same probes on every runtime.
//
//   node client-differential.mjs --families=regex [--calls=N] [--fuzz=N] [--fuzz-inputs=N] [--seed=S]
//        [--arms=v8,rust[,jsc]] [--runner=<binary>] [--batch=N] [--plant=<id>] [--json=<file>] [--show=N]
//   node regex-generators.mjs --vectors            write the tracked vectors (V8's answers)
//   node regex-generators.mjs --vectors-check      regenerate them under V8 and compare (exit 1 if stale)
//   node regex-generators.mjs --vectors-inputs     compare only the inputs (no JavaScript engine runs)
//   node regex-generators.mjs --plants[=a,b]       run each regex plant of the runner on the vectors, then on the
//                                                  differential where the vectors miss it (exit 1 if one escapes)
//
// One child process at a time (the V8 arm, then the Rust runner, per batch);
// scratch in the OS temp directory, removed on pass, failure and
// interruption. Exit 0 when Rust agrees with V8 on every probe, 1 on a
// disagreement (or an escaped plant), 3 when an arm failed, 64 usage.
import { createHash } from 'node:crypto';
import { spawn } from 'node:child_process';
import { closeSync, existsSync, openSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { rngOf } from './client-generators.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..', '..');
const CENSUS_FILE = path.join(ROOT, 'packages', 'native', 'crates', 'client-engine', 'tests', 'regex-census.json');
const CLIENT_VECTOR_DIR = path.join(ROOT, 'packages', 'native', 'crates', 'client-engine-runner', 'tests', 'client-vectors');
export const VECTOR_FILE = path.join(ROOT, 'packages', 'native', 'crates', 'client-engine-runner', 'tests', 'regex-vectors.ndjson');
export const VECTOR_FORMAT = 'devryan-regex-vectors@1';
export const VECTOR_SEED = 20261201;
/** Vectors: inputs per product pattern, fuzz patterns and inputs per fuzz pattern. */
export const VECTOR_COUNTS = Object.freeze({ product: 6, fuzz: 360, fuzzInputs: 4 });
const DEFAULT_RUNNER = path.join(ROOT, 'packages', 'native', 'target', 'release', 'client-engine-runner');
const CHILD_DEADLINE_MS = 10 * 60 * 1000;
/** The probe's replacement template (`regex_probe::PROBE_TEMPLATE`). */
export const PROBE_TEMPLATE = '[$&|$1|$2|$`|$\'|$$|$10|$01|$00|$0|$<|$]';

// ---------------------------------------------------------------- the probe
const lastIndexes = (length) => [...new Set([0, 1, Math.floor(length / 2), length, length + 1])];
const found = (match) => [match.index, [...match].map((item) => (item === undefined ? null : item))];
const thrown = (error) => ({ throws: error?.constructor?.name ?? '?' });

/** One probe in this runtime: the answer `regex_probe::answer` gives in Rust, member for member. */
export function probe({ source, flags, input }) {
  try { new RegExp(source, flags); } catch (error) { return { refused: `${error?.constructor?.name}: ${error?.message}` }; }
  const fresh = () => new RegExp(source, flags);
  const out = {};
  out.exec = lastIndexes(input.length).map((lastIndex) => { const pattern = fresh(); pattern.lastIndex = lastIndex; const match = pattern.exec(input); return [lastIndex, match ? found(match) : null, pattern.lastIndex]; });
  { const pattern = fresh(); const passed = pattern.test(input); out.test = [passed, pattern.lastIndex]; }
  { const pattern = fresh(); const match = input.match(pattern); out.match = [pattern.global ? match : match ? found(match) : null, pattern.lastIndex]; }
  try { const pattern = fresh(); pattern.lastIndex = 1; out.matchAll = [...input.matchAll(pattern)].map(found); } catch (error) { out.matchAll = thrown(error); }
  try { out.replace = input.replace(fresh(), PROBE_TEMPLATE); } catch (error) { out.replace = thrown(error); }
  try { out.replaceFunction = input.replace(fresh(), (...args) => `<${args.map((arg) => (arg === undefined ? '~' : String(arg))).join('|')}>`); } catch (error) { out.replaceFunction = thrown(error); }
  try { out.replaceAll = input.replaceAll(fresh(), PROBE_TEMPLATE); } catch (error) { out.replaceAll = thrown(error); }
  { const pattern = fresh(); out.split = [undefined, 1, 2].map((limit) => input.split(pattern, limit).map((piece) => (piece === undefined ? null : piece))); }
  { const pattern = fresh(); pattern.lastIndex = 1; out.search = [input.search(pattern), pattern.lastIndex]; }
  return out;
}

// --------------------------------------------------- the subset, for walking
/** A small parser of the subset, for generating inputs (the Rust parser is the judge of what is inside it). */
export function parsePattern(source, flags) {
  let at = 0;
  let groups = 0;
  const ignoreCase = flags.includes('i');
  const peek = () => source[at];
  const SPACE = [[9, 13], [32, 32], [0xa0, 0xa0], [0x1680, 0x1680], [0x2000, 0x200a], [0x2028, 0x2029], [0x202f, 0x202f], [0x205f, 0x205f], [0x3000, 0x3000], [0xfeff, 0xfeff]];
  const WORD = [[48, 57], [65, 90], [95, 95], [97, 122]];
  const classEscape = (letter) => ({ d: { ranges: [[48, 57]], neg: false }, D: { ranges: [[48, 57]], neg: true }, s: { ranges: SPACE, neg: false }, S: { ranges: SPACE, neg: true }, w: { ranges: WORD, neg: false }, W: { ranges: WORD, neg: true } })[letter];
  const escape = () => {
    const letter = source[at++];
    const cls = classEscape(letter);
    if (cls) return { set: cls };
    if (letter === 'n') return { unit: 10 };
    if (letter === 'r') return { unit: 13 };
    if (letter === 't') return { unit: 9 };
    if (letter === 'u') { const value = parseInt(source.slice(at, at + 4), 16); at += 4; return { unit: value }; }
    if (letter === 'x') { const value = parseInt(source.slice(at, at + 2), 16); at += 2; return { unit: value }; }
    if (letter === 'p') { at += 4; return { set: { ranges: [[0, 31], [127, 159]], neg: false } }; }
    return { unit: letter.charCodeAt(0) };
  };
  const disjunction = () => {
    const items = [alternative()];
    while (peek() === '|') { at += 1; items.push(alternative()); }
    return items.length === 1 ? items[0] : { t: 'alt', items };
  };
  const alternative = () => {
    const items = [];
    while (at < source.length && peek() !== '|' && peek() !== ')') items.push(term());
    return { t: 'cat', items };
  };
  const term = () => {
    const c = source[at++];
    let atom;
    if (c === '^') return { t: 'assert', k: 'start' };
    if (c === '$') return { t: 'assert', k: 'end' };
    if (c === '(') {
      let node;
      if (source.startsWith('?:', at)) { at += 2; node = { t: 'group', node: disjunction() }; }
      else if (source.startsWith('?=', at) || source.startsWith('?!', at)) { const neg = source[at + 1] === '!'; at += 2; node = { t: 'look', neg, node: disjunction() }; }
      else { groups += 1; node = { t: 'group', cap: groups, node: disjunction() }; }
      at += 1;
      if (node.t === 'look') return node;
      atom = node;
    } else if (c === '.') atom = { t: 'set', ranges: [[10, 10], [13, 13], [0x2028, 0x2029]], neg: true };
    else if (c === '[') {
      const neg = peek() === '^';
      if (neg) at += 1;
      const ranges = [];
      while (at < source.length && peek() !== ']') {
        let first;
        if (peek() === '\\') { at += 1; first = escape(); } else first = { unit: source.charCodeAt(at++) };
        if (peek() === '-' && source[at + 1] !== ']' && first.unit !== undefined) {
          at += 1;
          let last;
          if (peek() === '\\') { at += 1; last = escape(); } else last = { unit: source.charCodeAt(at++) };
          ranges.push([first.unit, last.unit ?? first.unit]);
        } else if (first.set) {
          if (first.set.neg) ranges.push(['neg', first.set.ranges]); else ranges.push(...first.set.ranges);
        } else ranges.push([first.unit, first.unit]);
      }
      at += 1;
      atom = { t: 'set', ranges, neg };
    } else if (c === '\\') {
      if (peek() === 'b' || peek() === 'B') { at += 1; return { t: 'assert', k: source[at - 1] }; }
      const escaped = escape();
      atom = escaped.set ? { t: 'set', ranges: escaped.set.ranges, neg: escaped.set.neg } : { t: 'unit', c: escaped.unit };
    } else atom = { t: 'unit', c: c.charCodeAt(0) };
    const q = peek();
    let min; let max;
    if (q === '*') { min = 0; max = Infinity; at += 1; }
    else if (q === '+') { min = 1; max = Infinity; at += 1; }
    else if (q === '?') { min = 0; max = 1; at += 1; }
    else if (q === '{') {
      const close = source.indexOf('}', at);
      const [a, b] = source.slice(at + 1, close).split(',');
      min = Number(a); max = b === undefined ? min : b === '' ? Infinity : Number(b);
      at = close + 1;
    } else return atom;
    if (peek() === '?') at += 1;
    return { t: 'rep', node: atom, min, max };
  };
  const node = disjunction();
  return { node, ignoreCase };
}

const POOL_OUTSIDE = ['a', 'Z', '0', ' ', '\n', '\r', '-', '_', '.', '/', '\\', '"', '`', '$', 'é', ' ', ' ', '﻿', '\u0085', '\ud83d', '\ude00', '😀', '\u0000', '\u001f', '\u007f', 'ſ', 'ı', 'K', '٣'];
function memberOf(r, set) {
  const flat = [];
  for (const range of set.ranges) {
    if (range[0] === 'neg') continue;
    flat.push(range);
  }
  const inside = (code) => flat.some(([low, high]) => code >= low && code <= high);
  if (!set.neg && flat.length && !r.chance(0.08)) {
    const [low, high] = r.pick(flat);
    const span = Math.min(high - low, 200);
    return String.fromCharCode(low + r.int(span + 1));
  }
  const outside = POOL_OUTSIDE.filter((unit) => unit.length === 1 && !inside(unit.charCodeAt(0)));
  return outside.length ? r.pick(outside) : r.pick(POOL_OUTSIDE);
}

/** A string the pattern likely matches: a random walk over its tree. */
export function walk(r, parsed) {
  const out = [];
  const visit = (node, depth) => {
    switch (node.t) {
      case 'unit': {
        let text = String.fromCharCode(node.c);
        if (parsed.ignoreCase && r.chance(0.5)) text = r.chance(0.5) ? text.toUpperCase() : text.toLowerCase();
        out.push(text);
        break;
      }
      case 'set': out.push(memberOf(r, node)); break;
      case 'assert': if (node.k === 'b' && r.chance(0.3)) out.push(r.pick([' ', '.', '-'])); break;
      case 'look': if (!node.neg && r.chance(0.5)) visit(node.node, depth + 1); break;
      case 'group': visit(node.node, depth + 1); break;
      case 'cat': for (const item of node.items) visit(item, depth + 1); break;
      case 'alt': visit(r.pick(node.items), depth + 1); break;
      case 'rep': {
        const top = Math.min(node.max, node.min + (depth > 3 ? 1 : 3));
        const count = node.min + r.int(Math.max(0, top - node.min) + 1);
        for (let index = 0; index < count && out.length < 400; index += 1) visit(node.node, depth + 1);
        break;
      }
      default: break;
    }
  };
  visit(parsed.node, 0);
  return out.join('');
}

// --------------------------------------------------------------- the inputs
export const EDGE_UNITS = Object.freeze([
  '\t', '\n', '\v', '\f', '\r', ' ', ' ', ' ', ' ', ' ', ' ', ' ', ' ', ' ', ' ', '　', '﻿',
  '\u0085', '᠎', '​', '\r\n', '\ud800', '\udbff', '\udc00', '\udfff', '\ud83d', '\ude00', '😀', '\u{10FFFF}', '\u{1D400}',
  '$', '`', "'", '$&', '$1', '$$', 'a', 'A', 'z', 'Z', '_', '0', '9', '٣', 'ſ', 'ı', 'İ', 'K', 'é', 'É', 'σ', 'Σ', 'ς', '-', '.', '/', '\\', '#', '*', '<', '>', '"', '“', '”', '‘', '’', '\u0000', '\u001f', '\u007f', '\u009f',
]);

function mutate(r, text) {
  const units = [...text];
  const k = r.int(6);
  const at = units.length ? r.int(units.length + 1) : 0;
  if (k === 0 && units.length) units.splice(r.int(units.length), 1);
  else if (k === 1) units.splice(at, 0, r.pick(EDGE_UNITS));
  else if (k === 2 && units.length) { const start = r.int(units.length); const end = Math.min(units.length, start + 1 + r.int(4)); units.splice(end, 0, ...units.slice(start, end)); }
  else if (k === 3 && units.length) { const index = r.int(units.length); units[index] = r.chance(0.5) ? units[index].toUpperCase() : units[index].toLowerCase(); }
  else if (k === 4 && units.length) units[r.int(units.length)] = r.pick(EDGE_UNITS);
  else units.splice(at, 0, r.pick(EDGE_UNITS), r.pick(EDGE_UNITS));
  return units.join('');
}

export function randomInput(r, max = 16) {
  let out = '';
  const n = r.int(max + 1);
  for (let index = 0; index < n; index += 1) out += r.chance(0.6) ? r.pick(['a', 'b', 'c', 'x', 'A', ' ', '-', '_', '1', '/', '.']) : r.pick(EDGE_UNITS);
  return out;
}

/** Strings of the fixtures: every string of 1 to 80 units in the tracked client-engine vectors (sorted, deduplicated). */
export function fixtureStrings() {
  if (!existsSync(CLIENT_VECTOR_DIR)) return [];
  const out = new Set();
  const visit = (node) => {
    if (typeof node === 'string') { if (node.length >= 1 && node.length <= 80) out.add(node); return; }
    if (node === null || typeof node !== 'object') return;
    for (const value of Array.isArray(node) ? node : Object.values(node)) visit(value);
  };
  for (const name of readdirSync(CLIENT_VECTOR_DIR).filter((item) => item.endsWith('.ndjson')).sort()) {
    for (const line of readFileSync(path.join(CLIENT_VECTOR_DIR, name), 'utf8').split('\n').filter(Boolean)) visit(JSON.parse(line).args);
  }
  return [...out].sort();
}

/** `count` inputs for a pattern: walks, mutations of walks, fixture strings and random strings, deduplicated. */
export function inputsFor(r, parsed, count, fixtures, max = 24) {
  const out = new Set();
  let tries = 0;
  while (out.size < count && tries < count * 8) {
    tries += 1;
    const k = r.int(10);
    let text;
    if (k < 4) text = walk(r, parsed);
    else if (k < 7) { text = walk(r, parsed); for (let index = r.int(3); index >= 0; index -= 1) text = mutate(r, text); }
    else if (k < 8 && fixtures.length) text = r.chance(0.5) ? r.pick(fixtures) : mutate(r, r.pick(fixtures));
    else if (k < 9) text = walk(r, parsed) + randomInput(r, 4) + walk(r, parsed);
    else text = randomInput(r);
    if (text.length > max) text = text.slice(0, max);
    out.add(text);
  }
  return [...out];
}

// ------------------------------------------------------- the grammar fuzz
/** A random pattern of the subset: `{ source, flags }`. */
export function randomPattern(r) {
  const flags = r.pick(['', '', '', 'g', 'g', 'i', 'gi', 'gi', 'u']);
  const unicode = flags.includes('u');
  const ignoreCase = flags.includes('i');
  let groups = 0;
  const literal = () => {
    const pool = ['a', 'b', 'c', 'x', 'A', 'B', '0', '1', '_', '-', ' ', ',', ':', '#', '\\.', '\\$', '\\/', '\\(', '\\)', '\\[', '\\*', '\\+', '\\?', '\\|', '\\{', '\\}', '\\\\', '\\n', '\\r', '\\t', '\\x41', '\\x7e', '\\u0061', '\\u2028', '\\u00a0', 'é', '“', '’', '\\u0085', '😀'];
    for (;;) {
      const pick = r.pick(pool);
      if (ignoreCase && (/[^\x00-\x7f]/.test(pick) || /\\u(?:2028|00a0|0085)/.test(pick))) continue;
      if (unicode && (pick === '😀')) continue;
      return pick;
    }
  };
  const classItem = () => {
    const k = r.int(6);
    if (k === 0) return r.pick(['a-c', 'A-Z', '0-9', 'a-z', 'x-z', '\\u0000-\\u001f', '!-/', ' -~']);
    if (k === 1) return r.pick(unicode ? ['\\d', '\\s', '\\w', '\\p{Cc}'] : ['\\d', '\\s', '\\w', '\\D', '\\S', '\\W']);
    const unit = literal();
    return unit === '-' ? '\\-' : unit;
  };
  // Each piece is `[text, quantified]`: whether it holds a quantifier. A group holding one gets only a bounded outer
  // quantifier (at most two iterations), so no fuzz pattern backtracks exponentially in V8 (the classic nested
  // shapes are in CLASSIC_PATTERNS, on short inputs).
  const atom = (depth) => {
    const k = r.int(depth > 2 ? 7 : 10);
    if (k < 3) return [literal(), false];
    if (k === 3) return [unicode ? r.pick(['\\d', '\\s', '\\w', '\\p{Cc}']) : r.pick(['.', '\\d', '\\s', '\\w', '\\D', '\\S', '\\W']), false];
    if (k === 4 || k === 5) {
      const neg = !unicode && r.chance(0.3);
      const items = Array.from({ length: 1 + r.int(3) }, classItem).join('');
      return [`[${neg ? '^' : ''}${items}${r.chance(0.1) ? '-' : ''}]`, false];
    }
    if (k === 6) return [r.pick(['^', '$', '\\b', '\\B']), false];
    if (k === 7) { groups += 1; const [inner, q] = disjunction(depth + 1); return [`(${inner})`, q]; }
    if (k === 8) { const [inner, q] = disjunction(depth + 1); return [`(?:${inner})`, q]; }
    const [inner, q] = disjunction(depth + 1);
    return [`(?${r.pick(['=', '!'])}${inner})`, q];
  };
  const quantified = (depth) => {
    const [text, inner] = atom(depth);
    if (/^(?:\^|\$|\\b|\\B|\(\?[=!])/.test(text) || !r.chance(0.45)) return [text, inner];
    const n = r.int(3);
    const q = inner ? r.pick(['?', '{1}', '{0,2}', '{1,2}', '{2}']) : r.pick(['*', '+', '?', `{${n}}`, `{${n},}`, `{${n},${n + r.int(3)}}`]);
    return [text + q + (r.chance(0.3) ? '?' : ''), true];
  };
  const alternative = (depth) => {
    const pieces = Array.from({ length: r.int(depth > 2 ? 3 : 5) }, () => quantified(depth));
    return [pieces.map(([text]) => text).join(''), pieces.some(([, q]) => q)];
  };
  const disjunction = (depth) => {
    const pieces = Array.from({ length: 1 + (r.chance(0.3) ? 1 + r.int(2) : 0) }, () => alternative(depth));
    return [pieces.map(([text]) => text).join('|'), pieces.some(([, q]) => q)];
  };
  const [source] = disjunction(0);
  return { source, flags, groups };
}

/** Nested quantifiers the bounded fuzz does not make: capture resets and empty iterations, on inputs of at most 12. */
export const CLASSIC_PATTERNS = Object.freeze([
  ['(a*)*', ''], ['(a*)+', ''], ['(a*)*b', ''], ['(a|b*)*', 'g'], ['(?:a?)*?', 'g'], ['(z)((a+)?(b+)?(c))*', ''], ['((a)|b)+', ''],
  ['(?:(a)|b)*', 'g'], ['(.*?)*x', ''], ['(a?)+?b', ''], ['(?:(a)|(b)|c)+', 'g'], ['((a)|(b))*?c', ''], ['(a{0,2}){2,3}', ''],
  ['(?:a|())*', ''], ['(()|a)*b', ''], ['(?:(?=(a))a)*', ''], ['(?:(?!(a))b)+', 'g'], ['(\\b|a)*', 'g'], ['(^|a)+', ''],
  ['([ab]*?)(b)?(c)', 'g'], ['(a*?)*?', 'g'], ['(?:x(a)?)+', 'gi'],
  // Assertion-only and dot patterns: where a match may start inside a surrogate pair, and line terminators.
  ['\\B', 'u'], ['\\b', 'u'], ['(?!a)\\B', 'u'], ['$|\\B', 'u'], ['.+', ''], ['^.*$', 'g'], ['a.c', 'i'],
]);
/** Inputs every classic pattern is also probed on: astral characters, a lone surrogate and line terminators. */
const CLASSIC_INPUTS = Object.freeze(['a😀b', '😀', ' 😀a', 'a\rb', 'x\u2028y\r\n', 'abc\ud83d']);

// ------------------------------------------------------------ the probes
function productPatterns() {
  const census = JSON.parse(readFileSync(CENSUS_FILE, 'utf8'));
  const seen = new Set();
  const out = [];
  for (const site of census.sites) {
    if (site.unresolved) continue;
    const key = `${site.flags}/${site.source}`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push({ source: site.source, flags: site.flags, from: site.file });
  }
  return out;
}

/** The probes: per product pattern `calls` inputs, then `fuzz` random patterns with `fuzzInputs` each. */
export function probes({ seed, calls, fuzz, fuzzInputs, fixtures = fixtureStrings() }) {
  const r = rngOf(seed);
  const out = [];
  for (const pattern of productPatterns()) {
    const parsed = parsePattern(pattern.source, pattern.flags);
    for (const input of inputsFor(r, parsed, calls, fixtures, 160)) out.push({ source: pattern.source, flags: pattern.flags, input, kind: 'product' });
  }
  for (const [source, flags] of fuzz ? CLASSIC_PATTERNS : []) {
    const parsed = parsePattern(source, flags);
    for (const input of new Set([...CLASSIC_INPUTS, ...inputsFor(r, parsed, fuzzInputs, fixtures, 12)])) out.push({ source, flags, input, kind: 'classic' });
  }
  for (let index = 0; index < fuzz; index += 1) {
    const pattern = randomPattern(r);
    let parsed;
    try { new RegExp(pattern.source, pattern.flags); parsed = parsePattern(pattern.source, pattern.flags); } catch { index -= 1; continue; }
    for (const input of inputsFor(r, parsed, fuzzInputs, fixtures, 16)) out.push({ source: pattern.source, flags: pattern.flags, input, kind: 'fuzz' });
  }
  return out;
}

// -------------------------------------------------------------- the arms
function runChild(name, command, args, { input, output, env = {} }) {
  return new Promise((resolve) => {
    const { GITHUB_ACTIONS: _hosted, ...inherited } = process.env;
    const stdin = openSync(input, 'r');
    const stdout = openSync(output, 'w');
    const child = spawn(command, args, { cwd: ROOT, env: { ...inherited, TZ: 'UTC', LANG: 'C', LC_ALL: 'C', ...env }, stdio: [stdin, stdout, 'pipe'] });
    let stderr = '';
    child.stderr.setEncoding('utf8');
    child.stderr.on('data', (chunk) => { stderr = (stderr + chunk).slice(-8000); });
    const timer = setTimeout(() => { stderr += `\n${name} passed its deadline and was killed`; child.kill('SIGKILL'); }, CHILD_DEADLINE_MS);
    let settled = false;
    const done = (code, extra = '') => { if (settled) return; settled = true; clearTimeout(timer); closeSync(stdin); closeSync(stdout); resolve({ code, stderr: stderr + extra }); };
    child.on('close', (code, signal) => done(code ?? (signal ? 128 : 1)));
    child.on('error', (error) => done(127, `\n${name}: ${error.message}`));
  });
}

/** The arms' commands: V8 (Electron's Node, or this Node where Electron is absent) and JavaScriptCore (Bun). */
export async function regexRuntimes() {
  const { referenceRuntime } = await import(pathToFileURL(path.join(ROOT, 'scripts', 'ledger-native', 'reference-runtime.mjs')).href);
  const v8 = referenceRuntime();
  return { v8: { command: v8.command, env: { ...v8.env }, description: v8.description, electron: v8.electron, label: v8.electron ? `V8 (Electron ${v8.versions.electron}'s Node v${v8.versions.node})` : `V8 (this Node v${v8.versions.node}: Electron is absent)` }, jsc: { command: 'bun', env: {}, description: 'Bun (JavaScriptCore)' } };
}

/** Answers `requests` with one arm: a JavaScript runtime running `--arm`, or the Rust runner. */
export async function answers(arm, requests, { dir, runtime, runner = DEFAULT_RUNNER, plant }) {
  const input = path.join(dir, `regex.${arm}.input.ndjson`);
  const output = path.join(dir, `regex.${arm}.output.ndjson`);
  writeFileSync(input, `${requests.map(({ source, flags, input: text }) => JSON.stringify({ source, flags, input: text })).join('\n')}\n`);
  const ran = arm === 'rust'
    ? await runChild('the Rust runner', runner, ['--regex-probe', ...(plant ? [`--plant=${plant}`] : [])], { input, output })
    : await runChild(`the ${arm} arm`, runtime.command, [fileURLToPath(import.meta.url), '--arm'], { input, output, env: runtime.env });
  if (ran.code !== 0) throw new Error(`the ${arm} arm exited ${ran.code}: ${ran.stderr.trim().slice(-2000)}`);
  const lines = readFileSync(output, 'utf8').split('\n').filter(Boolean);
  if (lines.length !== requests.length) throw new Error(`the ${arm} arm answered ${lines.length} of ${requests.length} probes`);
  return lines.map((line) => JSON.stringify(JSON.parse(line)));
}

/** Which method a pair of answers first differs in. */
export function differingPart(left, right) {
  const a = JSON.parse(left);
  const b = JSON.parse(right);
  if (a.refused !== undefined || b.refused !== undefined) return a.refused !== undefined && b.refused !== undefined ? 'both-refused' : a.refused !== undefined ? 'v8-refused' : 'rust-refused';
  return Object.keys(a).find((key) => JSON.stringify(a[key]) !== JSON.stringify(b[key])) ?? 'order';
}

function armMain() {
  const lines = readFileSync(0, 'utf8').split('\n').filter(Boolean);
  const out = lines.map((line) => JSON.stringify(probe(JSON.parse(line))));
  process.stdout.write(`${out.join('\n')}\n`);
}

// ------------------------------------------------------- the differential
async function scratchDir(name, keep) {
  const { createScratch } = await import(pathToFileURL(path.join(HERE, 'record.mjs')).href);
  return createScratch(name, { keepArtifacts: keep });
}

/** `client-differential.mjs --families=regex`. */
export async function regexDifferential(options) {
  const seed = Number(options.seed ?? 1);
  const calls = Number(options.calls ?? 40);
  const fuzz = Number(options.fuzz ?? 2000);
  const fuzzInputs = Number(options['fuzz-inputs'] ?? 30);
  const batch = Number(options.batch ?? 2000);
  const show = Number(options.show ?? 5);
  const arms = String(options.arms ?? 'v8,rust').split(',');
  if (![seed, calls, fuzz, fuzzInputs, batch].every(Number.isInteger) || batch < 1 || !arms.includes('v8') || !arms.every((arm) => ['v8', 'rust', 'jsc'].includes(arm))) {
    console.error('client-differential --families=regex: --seed, --calls, --fuzz, --fuzz-inputs and --batch are integers; --arms is v8 with rust and/or jsc');
    return 64;
  }
  const scratch = await scratchDir('regex-differential', options['keep-artifacts'] === true);
  let status = 'failed';
  try {
    const runtimes = await regexRuntimes();
    console.log(`v8 arm: ${runtimes.v8.description}${arms.includes('jsc') ? `; jsc arm: ${runtimes.jsc.description}` : ''}${arms.includes('rust') ? `; rust arm: ${options.runner ?? DEFAULT_RUNNER}${options.plant ? ` with --plant=${options.plant}` : ''}` : ''}`);
    const all = probes({ seed, calls, fuzz, fuzzInputs });
    const report = { seed, calls, fuzz, fuzzInputs, runtime: runtimes.v8.description, kinds: {}, rustVsV8: {}, v8VsJsc: {}, examples: { rustVsV8: [], v8VsJsc: [] } };
    for (let start = 0; start < all.length; start += batch) {
      const slice = all.slice(start, start + batch);
      const v8 = await answers('v8', slice, { dir: scratch.dir, runtime: runtimes.v8 });
      const rust = arms.includes('rust') ? await answers('rust', slice, { dir: scratch.dir, runner: options.runner, plant: options.plant }) : null;
      const jsc = arms.includes('jsc') ? await answers('jsc', slice, { dir: scratch.dir, runtime: runtimes.jsc }) : null;
      slice.forEach((request, at) => {
        const row = (report.kinds[request.kind] ??= { probes: 0, patterns: new Set(), rustVsV8: 0, v8VsJsc: 0, refused: 0 });
        row.probes += 1;
        row.patterns.add(`${request.flags}/${request.source}`);
        const tally = (bucket, examples, other, name) => {
          if (v8[at] === other) return;
          const part = differingPart(v8[at], other);
          if (part === 'rust-refused') row.refused += 1;
          bucket[part] = (bucket[part] ?? 0) + 1;
          row[name] += 1;
          if (examples.filter((item) => item.part === part).length < show) examples.push({ part, ...request, v8: JSON.parse(v8[at]), other: JSON.parse(other) });
        };
        if (rust) tally(report.rustVsV8, report.examples.rustVsV8, rust[at], 'rustVsV8');
        if (jsc) tally(report.v8VsJsc, report.examples.v8VsJsc, jsc[at], 'v8VsJsc');
      });
    }
    for (const [kind, row] of Object.entries(report.kinds)) {
      row.patterns = row.patterns.size;
      console.log(`regex ${kind}: ${row.patterns} patterns, ${row.probes} probes; rust against v8: ${arms.includes('rust') ? `${row.rustVsV8} differ (${row.refused} refused by the subset)` : 'not run'}${arms.includes('jsc') ? `; v8 against jsc: ${row.v8VsJsc} differ` : ''}`);
    }
    const summary = (bucket) => Object.entries(bucket).map(([part, count]) => `${part} ${count}`).join(', ') || 'none';
    if (arms.includes('rust')) console.log(`rust against v8 by method: ${summary(report.rustVsV8)}`);
    if (arms.includes('jsc')) console.log(`v8 against jsc by method: ${summary(report.v8VsJsc)}`);
    for (const example of report.examples.rustVsV8.slice(0, show)) console.log(`  rust/v8 ${example.part}: /${example.source}/${example.flags} on ${JSON.stringify(example.input)}`);
    for (const example of report.examples.v8VsJsc.slice(0, show)) console.log(`  v8/jsc ${example.part}: /${example.source}/${example.flags} on ${JSON.stringify(example.input)}`);
    if (options.json) writeFileSync(options.json, `${JSON.stringify(report, null, 2)}\n`);
    const defects = Object.values(report.rustVsV8).reduce((sum, count) => sum + count, 0);
    console.log(`regex differential: ${all.length} probes; ${defects} Rust disagreements with V8; exit ${defects ? 1 : 0}`);
    status = defects ? 'failed' : 'passed';
    return defects ? 1 : 0;
  } catch (error) {
    console.error(`regex differential: ${error.stack ?? error}`);
    return 3;
  } finally {
    scratch.finish(status);
  }
}

// ------------------------------------------------------------ the vectors
export const vectorProbes = () => probes({ seed: VECTOR_SEED, calls: VECTOR_COUNTS.product, fuzz: VECTOR_COUNTS.fuzz, fuzzInputs: VECTOR_COUNTS.fuzzInputs });
export const requestLine = ({ source, flags, input }) => JSON.stringify({ source, flags, input });
export const inputsDigest = (requests) => createHash('sha256').update(requests.map(requestLine).join('\n')).digest('hex');

/** The tracked vectors: `{ header, rows: [{ source, flags, input, answer }] }`. */
export function readVectors(file = VECTOR_FILE) {
  const [first, ...rest] = readFileSync(file, 'utf8').split('\n').filter(Boolean);
  return { header: JSON.parse(first), rows: rest.map((line) => JSON.parse(line)) };
}

async function writeOrCheckVectors(mode) {
  const requests = vectorProbes();
  if (mode === 'inputs') {
    const { header, rows } = readVectors();
    const stale = header.format !== VECTOR_FORMAT || header.seed !== VECTOR_SEED || header.inputs !== inputsDigest(requests) || rows.length !== requests.length;
    console.log(`regex vectors: ${requests.length} probes; the tracked inputs are ${stale ? 'STALE: node scripts/client-conformance/regex-generators.mjs --vectors' : 'in step'}`);
    return stale ? 1 : 0;
  }
  const scratch = await scratchDir('regex-vectors', false);
  let status = 'failed';
  try {
    const runtimes = await regexRuntimes();
    const v8 = await answers('v8', requests, { dir: scratch.dir, runtime: runtimes.v8 });
    const engine = runtimes.v8.label;
    const header = { format: VECTOR_FORMAT, seed: VECTOR_SEED, counts: VECTOR_COUNTS, engine, template: PROBE_TEMPLATE, probes: requests.length, inputs: inputsDigest(requests) };
    const lines = requests.map((request, at) => JSON.stringify({ source: request.source, flags: request.flags, input: request.input, answer: JSON.parse(v8[at]) }));
    if (mode === 'check') {
      const { rows } = readVectors();
      const first = lines.findIndex((line, at) => JSON.stringify(rows[at]) !== line);
      console.log(`regex vectors: ${first === -1 && rows.length === lines.length ? 'the tracked answers are what V8 answers' : `STALE from probe ${first}: node scripts/client-conformance/regex-generators.mjs --vectors`}`);
      status = 'passed';
      return first === -1 && rows.length === lines.length ? 0 : 1;
    }
    writeFileSync(VECTOR_FILE, `${JSON.stringify(header)}\n${lines.join('\n')}\n`);
    console.log(`regex vectors: ${requests.length} probes written to ${path.relative(ROOT, VECTOR_FILE)} (${engine})`);
    status = 'passed';
    return 0;
  } finally {
    scratch.finish(status);
  }
}

/** Each regex plant of the runner: caught by the vectors, else by the differential (product and fuzz). */
async function scorePlants(wanted, { runner = DEFAULT_RUNNER, fuzz = 600 } = {}) {
  const { spawnSync } = await import('node:child_process');
  const listed = spawnSync(runner, ['--plants'], { encoding: 'utf8' });
  if (listed.status !== 0) throw new Error(`${runner} --plants exited ${listed.status}`);
  const plants = listed.stdout.split('\n').filter(Boolean).map((line) => line.split('\t')).filter(([id, family]) => family === 'regex' && (!wanted || wanted.includes(id)));
  const { rows } = readVectors();
  const scratch = await scratchDir('regex-plants', false);
  let status = 'failed';
  const results = [];
  try {
    const expected = rows.map((row) => JSON.stringify(row.answer));
    const control = await answers('rust', rows, { dir: scratch.dir, runner });
    const controlDiffers = control.filter((line, at) => line !== expected[at]).length;
    if (controlDiffers) throw new Error(`the unplanted runner differs from the vectors on ${controlDiffers} probes`);
    let differential = null;
    for (const [id, , change] of plants) {
      const rust = await answers('rust', rows, { dir: scratch.dir, runner, plant: id });
      const caught = rust.findIndex((line, at) => line !== expected[at]);
      if (caught !== -1) { results.push({ id, change, by: 'vectors', count: rust.filter((line, at) => line !== expected[at]).length, first: rows[caught] }); continue; }
      if (!differential) {
        const runtimes = await regexRuntimes();
        const requests = probes({ seed: 7, calls: 30, fuzz, fuzzInputs: 20 });
        differential = { requests, v8: await answers('v8', requests, { dir: scratch.dir, runtime: runtimes.v8 }) };
      }
      const planted = await answers('rust', differential.requests, { dir: scratch.dir, runner, plant: id });
      const at = planted.findIndex((line, index) => line !== differential.v8[index]);
      results.push({ id, change, by: at === -1 ? null : 'differential', count: planted.filter((line, index) => line !== differential.v8[index]).length, first: at === -1 ? null : differential.requests[at] });
    }
    for (const result of results) console.log(`plant ${result.id}: ${result.by ? `caught by the ${result.by} (${result.count} probes, first /${result.first.source}/${result.first.flags} on ${JSON.stringify(result.first.input)})` : 'ESCAPED'} - ${result.change}`);
    const escaped = results.filter((result) => !result.by);
    console.log(`regex plants: ${results.length - escaped.length} of ${results.length} caught (${results.filter((result) => result.by === 'vectors').length} by the vectors, ${results.filter((result) => result.by === 'differential').length} by the differential only)`);
    status = 'passed';
    return escaped.length ? 1 : 0;
  } finally {
    scratch.finish(status);
  }
}

async function main(argv) {
  const options = Object.fromEntries(argv.map((arg) => { const [key, ...rest] = arg.replace(/^--/, '').split('='); return [key, rest.length ? rest.join('=') : true]; }));
  if (options.arm) { armMain(); return 0; }
  if (options.vectors) return writeOrCheckVectors('write');
  if (options['vectors-check']) return writeOrCheckVectors('check');
  if (options['vectors-inputs']) return writeOrCheckVectors('inputs');
  if (options.plants) return scorePlants(options.plants === true ? null : String(options.plants).split(','), { runner: options.runner });
  console.error('usage: regex-generators.mjs --vectors | --vectors-check | --vectors-inputs | --plants[=a,b] [--runner=<binary>]; the differential is client-differential.mjs --families=regex');
  return 64;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) process.exitCode = await main(process.argv.slice(2));
