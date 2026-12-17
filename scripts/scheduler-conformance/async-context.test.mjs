// The host's async context across the scheduler core's boundary (plan package X3b-2c, protocol version 7): the
// job-order programs of async-context.mjs under Electron's Node, on the JavaScript scheduler (the reference) and on
// the Rust core through the product's shell, and a planted shell that drops the snapshot it takes per delivery,
// which must fail them (the second of two concurrent submissions then runs in the first one's store).
//
//   node --import=./scripts/test-isolation-preload.mjs --test scripts/scheduler-conformance/async-context.test.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { runInElectronNode } from '../ledger-native/reference-runtime.mjs';
import { contextProblems, PROGRAMS } from './async-context.mjs';

const PROGRAM = fileURLToPath(new URL('./async-context.mjs', import.meta.url));
const SHELL = fileURLToPath(new URL('../../packages/orchestration-runtime/scheduler-core.js', import.meta.url));
const SNAPSHOT_LINE = "    message.ctx = { $: 'x', id: hold(AsyncLocalStorage.snapshot()), what: 'context' };\n";

const scratch = mkdtempSync(path.join(os.tmpdir(), 'scheduler-async-context-'));
after(() => { rmSync(path.join(scratch), { recursive: true, force: true }); });

function run(arm, extra = []) {
  const { status, signal, stdout, stderr } = runInElectronNode(PROGRAM, ['--arm', arm, ...extra]);
  assert.equal(status, 0, `the ${arm} arm ended ${status ?? signal}:\n${stderr.slice(-4000)}`);
  const result = JSON.parse(stdout.trim().split('\n').at(-1));
  assert.ok(result.runtime.electron, 'the programs ran under Electron\'s Node');
  return result;
}

/** The shell with the snapshot per delivery dropped, importing its neighbours where they are. */
function plantedShell() {
  const source = readFileSync(SHELL, 'utf8');
  assert.equal(source.split(SNAPSHOT_LINE).length, 2, 'the plant\'s anchor is the shell\'s one snapshot line');
  const dir = pathToFileURL(path.dirname(SHELL)).href;
  const planted = source.replace(SNAPSHOT_LINE, '')
    .replaceAll("from './", `from '${dir}/`)
    .replaceAll('import.meta.url', JSON.stringify(pathToFileURL(SHELL).href));
  const file = path.join(scratch, 'scheduler-core.snapshot-dropped.mjs');
  writeFileSync(file, planted);
  return file;
}

const reference = run('js');

test('the reference runs each submission\'s calls in its own store', () => {
  assert.deepEqual(Object.keys(reference.programs), Object.keys(PROGRAMS));
  for (const seen of Object.values(reference.programs)) assert.ok(seen.length > 10, 'the programs reach the scheduler\'s ports');
  assert.deepEqual(contextProblems(reference, reference), []);
});

test('the core in process runs every port, option and control call in the store the JavaScript scheduler does', () => {
  assert.deepEqual(contextProblems(run('core'), reference), []);
});

test('a shell that drops the snapshot per delivery fails the programs', () => {
  const problems = contextProblems(run('core', ['--shell', plantedShell()]), reference);
  assert.ok(problems.length > 0, 'the plant is caught');
  assert.ok(problems.some((problem) => /^concurrent-submissions: B resolveExecutionBackend ran in "A"/.test(problem)), problems.join('\n'));
});
