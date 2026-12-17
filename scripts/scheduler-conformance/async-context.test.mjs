// The host's async context and the job order across the scheduler core's boundary (plan package X3b-2c, protocol
// version 7): the job-order programs of async-context.mjs under Electron's Node, on the JavaScript scheduler (the
// reference) and on the Rust core through the product's shell, under option A (each subject's calls in order and
// store) and option B (`interleave`: the whole order across tasks and the caller too). Two plants must fail them: a
// shell that drops the snapshot it takes per delivery (the second of two concurrent submissions then runs in the
// first one's store), and option B with each step draining the core's whole queue (option A's order again).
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
const STEP_LINE = "    try { exchange({ t: 'step' }); } catch { /* reported once; every member throws it from now on */ }\n";

const scratch = mkdtempSync(path.join(os.tmpdir(), 'scheduler-async-context-'));
after(() => { rmSync(path.join(scratch), { recursive: true, force: true }); });

function run(arm, extra = []) {
  const { status, signal, stdout, stderr } = runInElectronNode(PROGRAM, ['--arm', arm, ...extra]);
  assert.equal(status, 0, `the ${arm} arm ended ${status ?? signal}:\n${stderr.slice(-4000)}`);
  const result = JSON.parse(stdout.trim().split('\n').at(-1));
  assert.ok(result.runtime.electron, 'the programs ran under Electron\'s Node');
  return result;
}

/** The shell with `line` replaced by `by` (a plant), importing its neighbours where they are. */
function plantedShell(name, line, by) {
  const source = readFileSync(SHELL, 'utf8');
  assert.equal(source.split(line).length, 2, `the plant ${name}'s anchor is one line of the shell`);
  const dir = pathToFileURL(path.dirname(SHELL)).href;
  const planted = source.replace(line, by)
    .replaceAll("from './", `from '${dir}/`)
    .replaceAll('import.meta.url', JSON.stringify(pathToFileURL(SHELL).href));
  const file = path.join(scratch, `scheduler-core.${name}.mjs`);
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

// Finding (X3b-2c, open for X3b-3): under option B a promise settled across the boundary reaches its awaiter one job
// later than in JavaScript, both ways: a member's promise through the core's settlement observer and then the
// shell's promise; a port's promise through the shell's answer reaction and then the core's await. Where the caller
// chains reactions on the scheduler's promises, the core's own work therefore runs earlier relative to the caller's.
// The first difference it makes is pinned here, exactly; the cutover needs it gone (OD-X3-2's condition).
const SETTLEMENT_LAG = 'host-jobs-among-the-scheduler-s: call 24 across tasks is ["persistence","save",null] where the JavaScript scheduler\'s is ["caller G","microtask",null]';

test('under option B the core runs them in the JavaScript scheduler\'s order across tasks and the caller as well, but for the settlement lag', () => {
  assert.deepEqual(contextProblems(run('core-b'), reference, { exact: true }), [SETTLEMENT_LAG]);
});

test('option A\'s order is not the JavaScript scheduler\'s across tasks, and a step that drains the whole queue fails option B', () => {
  assert.ok(contextProblems(run('core'), reference, { exact: true }).length > 0, 'option A differs across tasks (OD-X3-2\'s condition)');
  const problems = contextProblems(run('core-b', ['--shell', plantedShell('step-drains', STEP_LINE, STEP_LINE.replace("t: 'step'", "t: 'run'"))]), reference, { exact: true });
  assert.ok(problems.some((problem) => / across tasks is /.test(problem) && problem !== SETTLEMENT_LAG), problems.join('\n'));
});

test('a shell that drops the snapshot per delivery fails the programs', () => {
  const problems = contextProblems(run('core', ['--shell', plantedShell('snapshot-dropped', SNAPSHOT_LINE, '')]), reference);
  assert.ok(problems.length > 0, 'the plant is caught');
  assert.ok(problems.some((problem) => /^concurrent-submissions: B resolveExecutionBackend ran in "A"/.test(problem)), problems.join('\n'));
});
