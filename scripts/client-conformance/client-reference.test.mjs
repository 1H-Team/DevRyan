// Self-test of the client engine conformance harness's frozen reference
// (client-reference.mjs, package X6b-r): the pin files and how a test pin may
// only add to the tracked ones; the grouping of families by where their
// TypeScript is; a checkout of HEAD, what it holds (the port map copy, the
// linked dependencies) and that it goes on close, on a failure, on an exit and
// on SIGINT and SIGTERM, leaving no worktree registered and no directory; one
// checkout per process, reused by a child through the environment; and the
// readers' `reference-pin` check, which catches a pinned family recorded from
// the working tree. No product test runs here (the product recording from a
// pin is the full suite's and the package's gate).
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, describe, test } from 'node:test';
import {
  CLIENT_REFERENCE_FILE, CLIENT_REFERENCE_FILE_VARIABLE, CLIENT_REFERENCE_VARIABLE, clientPins, clientReference, closeClientReferences, openClientReference,
  pinGroups, PRODUCT_PORT_MAP_PATH, readPinFile, REPOSITORY_ROOT,
} from './client-reference.mjs';
import { referenceProblems } from './replay.mjs';

const MODULE = path.join(REPOSITORY_ROOT, 'scripts', 'client-conformance', 'client-reference.mjs');
const HEAD = execFileSync('git', ['rev-parse', 'HEAD'], { cwd: REPOSITORY_ROOT }).toString().trim();
const worktrees = () => execFileSync('git', ['worktree', 'list', '--porcelain'], { cwd: REPOSITORY_ROOT }).toString().split('\n').filter((line) => line.startsWith('worktree ')).map((line) => line.slice(9));
const scratch = mkdtempSync(path.join(realpathSync(os.tmpdir()), 'devryan-client-reference-test-'));
after(() => { closeClientReferences(); rmSync(scratch, { recursive: true, force: true }); });

const pinFile = (name, document) => {
  const file = path.join(scratch, name);
  writeFileSync(file, typeof document === 'string' ? document : JSON.stringify(document));
  return file;
};

describe('pins', () => {
  test('the tracked pin file reads, and every pin is a full commit', () => {
    const pins = readPinFile(CLIENT_REFERENCE_FILE);
    for (const commit of Object.values(pins)) assert.match(commit, /^[0-9a-f]{40}$/);
  });

  test('a pin file must be version 1 with full commits', () => {
    assert.throws(() => readPinFile(pinFile('bad-version.json', { version: 2, pins: {} })), /a pin file is/);
    assert.throws(() => readPinFile(pinFile('bad-commit.json', { version: 1, pins: { reducer: 'abc123' } })), /full 40-character commit/);
    assert.throws(() => readPinFile(pinFile('bad-json.json', '{')), /not a pin file/);
  });

  test('a test pin file may add a pin, never move a tracked one', () => {
    const tracked = pinFile('tracked.json', { version: 1, pins: { reducer: 'a'.repeat(40) } });
    const adds = pinFile('adds.json', { version: 1, pins: { 'part-delta': HEAD, reducer: 'a'.repeat(40) } });
    const moves = pinFile('moves.json', { version: 1, pins: { reducer: 'b'.repeat(40) } });
    assert.deepEqual({ ...clientPins({ file: tracked, env: {} }) }, { reducer: 'a'.repeat(40) });
    assert.deepEqual({ ...clientPins({ file: tracked, env: { [CLIENT_REFERENCE_FILE_VARIABLE]: adds } }) }, { reducer: 'a'.repeat(40), 'part-delta': HEAD });
    assert.throws(() => clientPins({ file: tracked, env: { [CLIENT_REFERENCE_FILE_VARIABLE]: moves } }), /never move one/);
  });

  test('families are grouped by source: the working tree first, then each commit', () => {
    const all = ['a', 'b', 'c', 'd'];
    assert.deepEqual(pinGroups(all, { pins: {} }), [{ commit: null, families: all }]);
    const pins = { b: 'f'.repeat(40), d: '1'.repeat(40) };
    assert.deepEqual(pinGroups(all, { pins }), [{ commit: null, families: ['a', 'c'] }, { commit: '1'.repeat(40), families: ['d'] }, { commit: 'f'.repeat(40), families: ['b'] }]);
    assert.deepEqual(pinGroups(all, { pins, families: ['b'] }), [{ commit: 'f'.repeat(40), families: ['b'] }]);
    assert.throws(() => pinGroups(all, { pins: { e: HEAD } }), /pins e, which is not a family/);
  });
});

describe('a checkout of HEAD', () => {
  test('holds packages/ui, the port map copy and linked dependencies, and goes on close', () => {
    const reference = openClientReference({ commit: HEAD });
    try {
      assert.equal(reference.owned, true);
      assert.ok(worktrees().includes(reference.root), 'registered as a worktree');
      assert.equal(execFileSync('git', ['-C', reference.root, 'rev-parse', 'HEAD']).toString().trim(), HEAD);
      assert.ok(existsSync(path.join(reference.uiDir, 'bunfig.toml')) && existsSync(path.join(reference.root, 'scripts', 'test-isolation-preload.mjs')), 'packages/ui and the preload its bunfig names');
      assert.equal(readFileSync(reference.portMapFile, 'utf8'), readFileSync(path.join(REPOSITORY_ROOT, PRODUCT_PORT_MAP_PATH), 'utf8'), 'the working tree\'s port map, byte for byte');
      // A workspace package resolves to the checkout's copy; a third-party one to the working tree's install.
      assert.equal(realpathSync(path.join(reference.uiDir, 'node_modules', '@devryan', 'shared-runtime')), realpathSync(path.join(reference.root, 'packages', 'shared-runtime')));
      assert.ok(realpathSync(path.join(reference.uiDir, 'node_modules', 'zustand')).startsWith(realpathSync(path.join(REPOSITORY_ROOT, 'node_modules')) + path.sep));
      assert.ok(!existsSync(path.join(reference.root, 'scripts', 'client-conformance', 'recorder.mjs')), 'the harness is the working tree\'s, never the pin\'s');
    } finally {
      reference.close();
    }
    assert.ok(!worktrees().includes(reference.root), 'no worktree registered');
    assert.ok(!existsSync(path.dirname(reference.root)), 'its directory removed');
  });

  test('a commit not in the history fails before anything is made', () => {
    const before = worktrees();
    assert.throws(() => openClientReference({ commit: '0'.repeat(40) }), /is not in the local history/);
    assert.deepEqual(worktrees(), before);
  });

  test('one checkout per process; a child reuses it through the environment and leaves it', () => {
    const env = {};
    const first = clientReference(HEAD, { env });
    assert.equal(clientReference(HEAD, { env }), first);
    assert.deepEqual(JSON.parse(env[CLIENT_REFERENCE_VARIABLE]), { [HEAD]: first.root });
    const child = execFileSync(process.execPath, ['--input-type=module', '-e', `const m = await import(${JSON.stringify(MODULE)}); const r = m.clientReference(${JSON.stringify(HEAD)}); console.log(JSON.stringify({ root: r.root, owned: r.owned }));`],
      { env: { ...process.env, ...env } }).toString().trim();
    assert.deepEqual(JSON.parse(child), { root: first.root, owned: false });
    assert.ok(worktrees().includes(first.root), 'the child left the parent\'s checkout');
    closeClientReferences({ env });
    assert.equal(env[CLIENT_REFERENCE_VARIABLE], undefined);
    assert.ok(!worktrees().includes(first.root) && !existsSync(first.root));
  });
});

/** Runs a child that opens a checkout of HEAD and then does `then`; resolves its exit and the checkout it made. */
function child(then, signal = null) {
  const code = `const m = await import(${JSON.stringify(MODULE)}); const r = m.clientReference(${JSON.stringify(HEAD)}); console.log(r.root); ${then}`;
  return new Promise((resolve) => {
    const env = { ...process.env };
    delete env[CLIENT_REFERENCE_VARIABLE];
    const proc = spawn(process.execPath, ['--input-type=module', '-e', code], { env, stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    proc.stdout.on('data', (chunk) => {
      out += chunk;
      if (signal && out.includes('\n')) proc.kill(signal);
    });
    proc.on('close', (status, killed) => resolve({ status, killed, root: out.split('\n')[0] }));
  });
}

describe('no checkout is left', () => {
  for (const [label, then, signal, expected] of [
    ['when the process exits', '', null, 0],
    ['when it fails', 'throw new Error("planned failure");', null, 1],
    ['on SIGINT', 'setTimeout(() => {}, 60000);', 'SIGINT', 130],
    ['on SIGTERM', 'setTimeout(() => {}, 60000);', 'SIGTERM', 143],
  ]) {
    test(label, { timeout: 60000 }, async () => {
      const run = await child(then, signal);
      assert.equal(run.status, expected);
      assert.match(run.root, /devryan-client-reference/);
      assert.ok(!worktrees().includes(run.root), 'no worktree registered');
      assert.ok(!existsSync(path.dirname(run.root)), 'no directory left');
    });
  }
});

describe('the readers\' reference-pin check', () => {
  const manifest = (references) => ({ families: { 'part-delta': {}, reducer: {} }, ...(references ? { references } : {}) });
  test('nothing pinned, nothing recorded from a reference: no problem', () => {
    assert.deepEqual(referenceProblems(manifest(null), {}), []);
  });
  test('a pinned family recorded from its pin: no problem', () => {
    assert.deepEqual(referenceProblems(manifest({ 'part-delta': HEAD }), { 'part-delta': HEAD }), []);
  });
  test('planted: a pinned family recorded from the working tree is caught', () => {
    const problems = referenceProblems(manifest(null), { 'part-delta': HEAD });
    assert.deepEqual(problems.map((problem) => problem.check), ['reference-pin']);
    assert.match(problems[0].detail, /family part-delta is pinned at .* but was recorded from the working tree/);
  });
  test('planted: a family recorded from another commit, or from a commit no pin names, is caught', () => {
    assert.deepEqual(referenceProblems(manifest({ 'part-delta': 'a'.repeat(40) }), { 'part-delta': HEAD }).map((problem) => problem.check), ['reference-pin']);
    assert.deepEqual(referenceProblems(manifest({ reducer: HEAD }), {}).map((problem) => problem.check), ['reference-pin']);
  });
  test('a family not asked for is not judged', () => {
    assert.deepEqual(referenceProblems(manifest(null), { 'part-delta': HEAD }, { families: ['reducer'] }), []);
  });
});
