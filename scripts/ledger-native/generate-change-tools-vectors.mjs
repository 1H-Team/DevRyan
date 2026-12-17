#!/usr/bin/env node
// Writes the vectors of the change runtime's tool helpers (plan package
// X2d-3c): what `sessionChangePatchFiles` and `classifySessionChangeTool` of
// `session-changes-tools.js` answer, taken from the change runtime's
// reference commit (CHANGES_REFERENCE_COMMIT; the two modules read with `git
// show`, never from the working tree), for every input shape the module's
// own tests and the change-mode scenarios give, a fixed set of edge cases,
// and a seeded generated set, written as a Rust source
// (`ledger-native/src/change_tools_vectors.rs`, a test-only module: the
// workspace holds only Rust sources, as `methods.rs` is generated).
// `cargo test` holds the Rust copies (`change_tools.rs`) to it;
// scripts/build-ledger-native.test.mjs regenerates it from the reference
// with no Rust and fails when it differs.
//
//   node scripts/ledger-native/generate-change-tools-vectors.mjs           write
//   node scripts/ledger-native/generate-change-tools-vectors.mjs --check   fail unless the file is what the reference writes
//
// The vectors are one raw string, one JSON value per line. The first is the header `{ generator, commit,
// seed }`; each other is `{ fn: 'classify', input?, output }` or `{ fn:
// 'patchFiles', patch?, fallback?, output }` (a missing input is
// `undefined`).
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { CHANGES_REFERENCE_COMMIT, assertLedgerReference } from './ledger-reference.mjs';
import { electronNodeRelaunch } from './reference-runtime.mjs';

const repositoryRoot = fileURLToPath(new URL('../..', import.meta.url));
export const CHANGE_TOOLS_VECTORS_FILE = path.join(repositoryRoot, 'packages/harness-runtime/native/ledger/ledger-native/src/change_tools_vectors.rs');
export const CHANGE_TOOLS_VECTOR_SEED = 20261211;
const MODULES = ['session-changes-tools.js', 'session-tool-effects.js'];

/**
 * The reference's `session-changes-tools.js`, imported from a scratch copy of
 * the two modules at `commit` (removed before this returns).
 */
export async function referenceToolsModule({ commit = CHANGES_REFERENCE_COMMIT } = {}) {
  assertLedgerReference({ commit, repo: repositoryRoot });
  const dir = mkdtempSync(path.join(os.tmpdir(), 'devryan-change-tools-vectors-'));
  try {
    writeFileSync(path.join(dir, 'package.json'), '{"type":"module"}\n');
    for (const name of MODULES) {
      writeFileSync(path.join(dir, name), execFileSync('git', ['-C', repositoryRoot, 'show', `${commit}:packages/harness-runtime/lib/${name}`]));
    }
    return await import(pathToFileURL(path.join(dir, 'session-changes-tools.js')).href);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

// mulberry32: a small deterministic generator, so the file is reproducible.
function random(seed) {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let value = Math.imul(state ^ (state >>> 15), 1 | state);
    value = (value + Math.imul(value ^ (value >>> 7), 61 | value)) ^ value;
    return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
  };
}
const pick = (next, items) => items[Math.floor(next() * items.length)];

const patch = (file, from, to) => `--- a/${file}\n+++ b/${file}\n@@ -1 +1 @@\n-${from}\n+${to}\n`;
const addPatch = (file, line) => `--- /dev/null\n+++ b/${file}\n@@ -0,0 +1 @@\n+${line}\n`;
const deletePatch = (file, line) => `--- a/${file}\n+++ /dev/null\n@@ -1 +0,0 @@\n-${line}\n`;

/** Tool names: the module's own lists, its tests', the scenarios', their spellings, other values. */
function toolInputs(tools, next) {
  const names = [...tools.SESSION_CHANGE_READ_ONLY_TOOLS,
    'edit', 'write', 'apply_patch', 'multiedit', 'create', 'file_write', 'str_replace', 'str_replace_based_edit_tool',
    'multi_edit', 'oc_edit', 'oc_write', 'oc_apply_patch', 'oc_multiedit', 'edit_file', 'file_edit', 'write_file', 'create_file',
    'applypatch', 'patch', 'apply_diff', 'file_patch',
    // session-changes-attribution.test.js, the scenarios, the host
    'readToolCall', 'applyPatchToolCall', 'MultiEdit', 'mcp_custom.edit', 'bash', 'task', 'cursor_sdk', 'Read', 'todoWrite', 'oc-edit',
    'multi edit', 'applyPatch', '', 'devryan_document', 'devryan_plan_read', 'council_session'];
  const spellings = [];
  for (const name of names) {
    spellings.push(name, name.toUpperCase(), name.replace(/_/g, '-'), name.replace(/_/g, ' '),
      name.replace(/_([a-z])/g, (_, letter) => letter.toUpperCase()), `${name}ToolCall`, `${name}_tool_call`, `${name}Tool_Call`, ` ${name}\t`);
  }
  const edges = ['tool_call', 'toolcall', '_tool_call', 'readTool_call', 'read_toolcall', 'readtoolcalltoolcall', 'a1B', 'aBC', 'ABc', 'x9Y',
    'İstanbul', 'ΑΣ', 'ΣΑΣ', 'ß', 'ﬁle', 'read write', 'oc edit', 'edit　file', 'r﻿ead', 'e dit', '\uD800edit', 'edit\uDC00',
    'Ä_edit', 'édit', '😀edit', 'edit--file', 'edit -  file', 'oc__edit', '-edit-', 'EDIT_FILE', 'Edit_File', 'eDiT'];
  const generated = [];
  const alphabet = ['a', 'b', 'e', 'd', 'i', 't', 'r', 'o', 'c', 'l', 'A', 'E', 'T', 'R', 'O', '1', '9', '_', '-', ' ', '\t', 'é', 'Σ', 'İ', '😀', ' ', ' '];
  for (let index = 0; index < 400; index += 1) {
    const base = next() < 0.5 ? pick(next, names) : '';
    let text = base;
    for (let count = Math.floor(next() * 6); count > 0; count -= 1) {
      const at = Math.floor(next() * (text.length + 1));
      text = text.slice(0, at) + pick(next, alphabet) + text.slice(at);
    }
    if (next() < 0.2) text += pick(next, ['ToolCall', 'tool_call', 'Toolcall', '_toolCall']);
    generated.push(text);
  }
  return [...new Set([...spellings, ...edges, ...generated])].map((input) => ({ input }))
    .concat([{}, { input: null }, { input: 1 }, { input: true }, { input: ['edit'] }, { input: { tool: 'edit' } }]);
}

/** Patches: the scenarios' and the tests', fixed edge cases, then a generated set. */
function patchInputs(next) {
  const cases = [
    // changes-scenarios.mjs (S2, S5)
    { patch: patch('Zeta.txt', 'z', 'Z'), fallback: 'Zeta.txt' }, { patch: patch('alpha.md', 'a', 'A'), fallback: 'alpha.md' },
    { patch: patch('_under.txt', 'u', 'U'), fallback: '_under.txt' }, { patch: addPatch('added.txt', 'added'), fallback: 'added.txt' },
    { patch: deletePatch('deleted.txt', 'gone'), fallback: 'deleted.txt' }, { patch: '--- a/old.txt\n+++ b/new.txt\n@@ -1 +1 @@\n-x\n+y\n', fallback: 'new.txt' },
    { patch: 'not a patch', fallback: 'm.txt' }, { patch: patch('seg.txt', 's0', 's1'), fallback: 'seg.txt' },
    // session-changes-attribution.test.js, session-changes-scale.test.js
    { patch: '--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1 @@\n-only one\n+new\n' }, { patch: '--- a/a.txt\n+++ b/a.txt\n@@ -1 +1,2 @@\n-base\n+one\n+two\n', fallback: 'a.txt' },
    { patch: '--- a/patch.txt\n+++ b/patch.txt\n@@ -1 +1 @@\n-other\n+second\n', fallback: 'patch.txt' },
    { patch: `--- a/patch.txt\n+++ b/patch.txt\n@@ -1 +1,40 @@\n-old\n${Array.from({ length: 40 }, (_, index) => `+line ${index}\n`).join('')}`, fallback: 'patch.txt' },
    // Edge cases
    {}, { patch: null }, { patch: '' }, { patch: 1 }, { patch: ['--- a/a\n+++ b/a\n@@ -1 +1 @@\n-a\n+b\n'] },
    { patch: '@@ -1 +1 @@\n-a\n+b\n' }, { patch: '@@ -1 +1 @@\n-a\n+b\n', fallback: 'f.txt' }, { patch: '@@ -1 +1 @@\n-a\n+b\n', fallback: 7 },
    { patch: '@@ -1 +1 @@\n-a\n+b\n', fallback: '' }, { patch: '@@ -1 +1 @@\n-a\n+b\n', fallback: { path: 'x' } },
    { patch: '--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\r\n-a\n+b\n' }, { patch: '--- a/a.txt\r\n+++ b/a.txt\r\n@@ -1 +1 @@\n-a\n+b\n' },
    { patch: '--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@ function x()\n-a\n+b\n' }, { patch: '--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@ x y\n-a\n+b\n' },
    { patch: '--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n\\ No newline at end of file\n+b\n\\ No newline at end of file\n' },
    { patch: '--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+b\n\\ No newline at end of file' },
    { patch: '--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+b\n\\ No newline at end of file\n\\ No newline at end of file\n' },
    { patch: '--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+b\nextra\n' }, { patch: '--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n' },
    { patch: '--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+b\n+c\n' }, { patch: '--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n' },
    { patch: '--- a/a.txt\n+++ b/a.txt\n@@ -1,0 +1,0 @@\n' }, { patch: '--- a/a.txt\n+++ b/a.txt\n' }, { patch: '--- a/a.txt\n' },
    { patch: '--- /dev/null\n+++ /dev/null\n@@ -0,0 +0,0 @@\n' }, { patch: '--- "a/sp ace.txt"\n+++ "b/sp ace.txt"\n@@ -1 +1 @@\n-a\n+b\n' },
    { patch: '--- "a/qu\\"ote\\u00e9.txt"\n+++ "b/qu\\"ote\\u00e9.txt"\n@@ -1 +1 @@\n-a\n+b\n' }, { patch: '--- "a/bad\n+++ "b/bad\n@@ -1 +1 @@\n-a\n+b\n' },
    { patch: '--- "/dev/null"\n+++ b/x\n@@ -0,0 +1 @@\n+x\n' }, { patch: '--- a/a.txt\t2026-01-01 00:00:00\n+++ b/a.txt\t2026-01-02\n@@ -1 +1 @@\n-a\n+b\n' },
    { patch: '--- a.txt\n+++ a.txt\n@@ -1 +1 @@\n-a\n+b\n' }, { patch: '--- b/a/b.txt\n+++ a/b/a.txt\n@@ -1 +1 @@\n-a\n+b\n' },
    { patch: 'diff --git a/a.txt b/a.txt\nindex 1234567..89abcde 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+b\n' },
    { patch: 'diff --git a/x b/y\nsimilarity index 90%\nrename from x\nrename to y\n--- a/x\n+++ b/y\n@@ -1 +1 @@\n-a\n+b\n' },
    { patch: 'diff --git a/x b/x\nold mode 100644\nnew mode 100755\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n' },
    { patch: 'diff --git a/n b/n\nnew file mode 100644\n--- /dev/null\n+++ b/n\n@@ -0,0 +1,2 @@\n+1\n+2\n' },
    { patch: 'diff --git a/d b/d\ndeleted file mode 100644\n--- a/d\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-1\n-2\n' },
    { patch: 'Index: a.txt\n===================================================================\n--- a.txt\n+++ a.txt\n@@ -1 +1 @@\n-a\n+b\n' },
    { patch: 'Index: a.txt\n===\r\n--- a.txt\n+++ a.txt\n@@ -1 +1 @@\n-a\n+b\n' }, { patch: 'new file mode\n--- a\n+++ b\n@@ -1 +1 @@\n-a\n+b\n' },
    { patch: `--- a/a\n+++ b/a\n@@ -1 +1 @@\n-a\n+b\n--- a/b\n+++ b/b\n@@ -1 +1 @@\n-c\n+d\n` },
    { patch: `--- a/a\n+++ b/a\n@@ -1 +1 @@\n-a\n+b\n@@ -5 +5 @@\n-c\n+d\n` }, { patch: `--- a/a\n+++ b/a\n@@ -1 +1 @@\n-a\n+b\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-c\n+d\n` },
    { patch: '--- a/a\n+++ b/a\n@@ -99999999999999999999 +1 @@\n-a\n+b\n' }, { patch: '--- a/a\n+++ b/a\n@@ -1,99999999999999999999 +1 @@\n-a\n+b\n' },
    { patch: '--- a/a\n+++ b/a\n@@ -9007199254740991 +9007199254740991 @@\n-a\n+b\n' }, { patch: '--- a/a\n+++ b/a\n@@ -1 +1\n-a\n+b\n' },
    { patch: '--- a/a\n+++ b/a\n@@ -１ +1 @@\n-a\n+b\n' }, { patch: '--- a/a\n+++ b/a\n@@ -1, +1 @@\n-a\n+b\n' },
    { patch: '--- a/a\n+++ b/a\n@@ -1 +1 @@\n a\n' }, { patch: '--- a/a\n+++ b/a\n@@ -1 +1 @@\n\n' }, { patch: '--- a/a\n+++ b/a\n\n@@ -1 +1 @@\n-a\n+b\n' },
    { patch: '\n\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-a\n+b\n\n\n' }, { patch: '--- a/a\n+++ b/a\n@@ -1 +1 @@\n-a\n+b\n=====\n' },
    { patch: '--- a/a\n+++ b/a\n@@ -1 +1 @@\n-a\n+b\n--- \n' }, { patch: '--- a/naïve 漢字 😀.txt\n+++ b/naïve 漢字 😀.txt\n@@ -1 +1 @@\n-ä\n+😀\n' },
    { patch: '--- a/\uD800x\n+++ b/\uD800x\n@@ -1 +1 @@\n-a\n+b\n' }, { patch: '--- a/a\n+++ b/a\n@@ -1 +1 @@\n-a b\n+b\n' },
    { patch: '+++ b/a\n--- a/a\n@@ -1 +1 @@\n-a\n+b\n' }, { patch: '--- a/a\n+++ b/a\n@@ -0,0 +1 @@\n+x\n', fallback: 'other' },
  ];
  // Generated: well-formed patches of a few files and hunks, some then damaged.
  const names = ['a.txt', 'dir/b.md', 'sp ace.txt', 'é.txt', '_u.txt', 'Z.txt', '/dev/null'];
  const contents = ['a', 'b', '', ' x', '-y', '+z', '\\ No newline at end of file', 'ä', '\t', '@@ x'];
  const damages = [
    (lines) => lines.slice(0, Math.max(0, lines.length - 1)),
    (lines) => [...lines, pick(next, contents)],
    (lines) => { const copy = [...lines]; copy.splice(Math.floor(next() * (copy.length + 1)), 0, pick(next, ['', 'junk', 'index 0..1', '=====', '\\ No newline at end of file', '--- a/q', '+++ b/q'])); return copy; },
    (lines) => lines.map((line) => (next() < 0.1 ? `${line}\r` : line)),
    (lines) => lines.map((line) => line.replace(/@@ -(\d+)/, (_, digits) => `@@ -${Number(digits) + 1}`)),
    (lines) => lines.map((line) => line.replace(/,(\d+) @@/, (_, digits) => `,${Math.max(0, Number(digits) - 1)} @@`)),
  ];
  for (let index = 0; index < 600; index += 1) {
    const lines = [];
    for (let file = 1 + Math.floor(next() * 3); file > 0; file -= 1) {
      if (next() < 0.3) lines.push('diff --git a/x b/x');
      const from = pick(next, names), to = next() < 0.7 ? from : pick(next, names);
      lines.push(`--- ${from === '/dev/null' ? from : `a/${from}`}`, `+++ ${to === '/dev/null' ? to : `b/${to}`}`);
      for (let hunk = 1 + Math.floor(next() * 2); hunk > 0; hunk -= 1) {
        const kinds = Array.from({ length: Math.floor(next() * 5) }, () => pick(next, [' ', '-', '+']));
        const old = kinds.filter((kind) => kind !== '+').length, now = kinds.filter((kind) => kind !== '-').length;
        const start = 1 + Math.floor(next() * 9);
        lines.push(`@@ -${start}${old === 1 && next() < 0.5 ? '' : `,${old}`} +${start}${now === 1 && next() < 0.5 ? '' : `,${now}`} @@${next() < 0.3 ? ' context' : ''}`);
        for (const kind of kinds) lines.push(`${kind}${pick(next, contents)}`);
        if (next() < 0.1) lines.push('\\ No newline at end of file');
      }
    }
    let result = lines;
    if (next() < 0.4) result = pick(next, damages)(result);
    const text = result.join('\n') + (next() < 0.8 ? '\n' : '');
    const fallback = next() < 0.3 ? pick(next, [null, 'fallback.txt', '']) : undefined;
    cases.push(fallback === undefined ? { patch: text } : { patch: text, fallback });
  }
  return cases;
}

/** `text` as a Rust raw string literal: more `#` than any run after a quote in it. */
function rawString(text) {
  let longest = 0;
  for (const match of text.matchAll(/"(#+)/g)) longest = Math.max(longest, match[1].length);
  const hashes = '#'.repeat(longest + 1);
  return `r${hashes}"${text}"${hashes}`;
}

/** The vector module's text for `tools` (the reference module). */
export function renderChangeToolsVectors(tools, { commit = CHANGES_REFERENCE_COMMIT } = {}) {
  const next = random(CHANGE_TOOLS_VECTOR_SEED);
  const lines = [JSON.stringify({ generator: 'scripts/ledger-native/generate-change-tools-vectors.mjs', commit, seed: CHANGE_TOOLS_VECTOR_SEED })];
  for (const entry of toolInputs(tools, next)) {
    lines.push(JSON.stringify({ fn: 'classify', ...entry, output: tools.classifySessionChangeTool(entry.input) }));
  }
  for (const entry of patchInputs(next)) {
    const output = 'fallback' in entry ? tools.sessionChangePatchFiles(entry.patch, entry.fallback) : tools.sessionChangePatchFiles(entry.patch);
    lines.push(JSON.stringify({ fn: 'patchFiles', ...entry, output }));
  }
  return [
    '//! The vectors of `classifySessionChangeTool` and `sessionChangePatchFiles`',
    '//! (`session-changes-tools.js` at the change runtime\'s reference commit),',
    '//! one JSON value per line, the header first. Generated by',
    '//! `node scripts/ledger-native/generate-change-tools-vectors.mjs`; the build',
    '//! script\'s contract test fails when it is stale. Do not edit. Test-only:',
    '//! `change_tools.rs` holds its port to every line.',
    '#![forbid(unsafe_code)]',
    '',
    `pub(crate) const VECTORS: &str = ${rawString(`${lines.join('\n')}\n`)};`,
    '',
  ].join('\n');
}

/** The tracked file's text: the reference's modules rendered (scripts/build-ledger-native.test.mjs calls this under Electron's Node). */
export async function renderReferenceChangeToolsVectors() {
  return renderChangeToolsVectors(await referenceToolsModule());
}

// Under Electron's Node, the runtime the ledger's JavaScript ran in: started from another Node, it runs itself again there.
if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const relaunched = electronNodeRelaunch(fileURLToPath(import.meta.url));
  if (relaunched !== null) process.exitCode = relaunched;
  else {
    const text = await renderReferenceChangeToolsVectors();
    if (process.argv.includes('--check')) {
      if (readFileSync(CHANGE_TOOLS_VECTORS_FILE, 'utf8') !== text) {
        console.error(`${path.relative(repositoryRoot, CHANGE_TOOLS_VECTORS_FILE)} is not what the reference writes; regenerate it with node scripts/ledger-native/generate-change-tools-vectors.mjs`);
        process.exit(1);
      }
      console.log('change tools vectors: the file is what the reference writes');
    } else {
      writeFileSync(CHANGE_TOOLS_VECTORS_FILE, text);
      console.log(`wrote ${path.relative(repositoryRoot, CHANGE_TOOLS_VECTORS_FILE)} (${text.split('\n').filter((line) => line.startsWith('{"fn":')).length} vectors)`);
    }
  }
}
