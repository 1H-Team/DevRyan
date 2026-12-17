// The host's async context and the job order across the scheduler core's boundary (plan package X3b-2c, protocol
// version 7): the job-order programs of async-context.mjs under Electron's Node, on the JavaScript scheduler (the
// reference) and on the Rust core through the product's shell, under option A (each subject's calls in order and
// store) and option B (`interleave`: the whole order across tasks and the caller too). Plants must fail them: a
// shell that drops the snapshot it takes per delivery (the second of two concurrent submissions then runs in the
// first one's store); option B with each step draining the core's whole queue (option A's order again); option B
// with one job put back between a promise's settlement on one side and its awaiter on the other (X3b-2d); and a shell
// that makes a promise per call of a member that returns one promise twice, or puts a job before a promise settled
// when the call returned (the X3b-2d review's findings 1 and 3).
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

// Finding (X3b-2d), option A only: where the caller chains `then` links on one member and `Promise.all` over all of
// them, option A (the core's whole queue drained in one V8 job) reorders the caller's own reactions, not only its
// order against the core's. Option B has no such difference (below); the cutover takes option B (OD-X3-2).
const OPTION_A_CALLER_ORDER = 'promise-all-over-members: caller\'s call 3 is ["all submitted",null] where the JavaScript scheduler\'s is ["then L then then",null]';
// The same finding for a promise the scheduler settled before the call returned (a second `initialize`): option A
// observes it in the core's drain, after the caller's first microtask link; option B hands it over settled.
const OPTION_A_SETTLED_AT_RETURN = 'settled-at-return: caller\'s call 1 is ["n1",null] where the JavaScript scheduler\'s is ["initialize again",null]';

test('the core in process runs every port, option and control call in the store the JavaScript scheduler does', () => {
  assert.deepEqual(contextProblems(run('core'), reference), [OPTION_A_CALLER_ORDER, OPTION_A_SETTLED_AT_RETURN]);
  assert.deepEqual(contextProblems(run('core-b'), reference), []);
});

// Under option B a promise settled across the boundary reaches its awaiter in the job the JavaScript scheduler's
// would (X3b-2d; X3b-2c pinned the one-job lag here): a member's promise settles the shell's in the same instant (a
// watch in the core, no observer job), and a port's answer runs the core's awaiters in the shell's own reaction job
// (`settle_in_place`). The programs that chain on members (`then` chains, `await` in the caller, `Promise.all` over
// members, a member awaited inside a port call) must equal the JavaScript scheduler call for call, with no expected
// difference (OD-X3-2's condition for the cutover).
test('under option B the core runs them in the JavaScript scheduler\'s order across tasks and the caller as well', () => {
  assert.deepEqual(contextProblems(run('core-b'), reference, { exact: true }), []);
});

// Each plant brings the extra job back in one direction; each must fail the exact order.
const MEMBER_SETTLE_LINE = "        if (request.outcome === 'reject') entry.reject(value); else entry.resolve(value);\n";
const PORT_ANSWER_LINE = "      Promise.resolve(result).then(answer('resolve'), answer('reject'));\n";

test('a job between a member\'s settlement and the shell\'s promise, or between a port\'s and the core\'s await, fails option B', () => {
  const member = contextProblems(run('core-b', ['--shell', plantedShell('member-lag', MEMBER_SETTLE_LINE,
    `        queueMicrotask(() => { if (request.outcome === 'reject') entry.reject(value); else entry.resolve(value); });\n`)]), reference, { exact: true });
  assert.ok(member.some((problem) => / across tasks is /.test(problem)), member.join('\n'));
  const port = contextProblems(run('core-b', ['--shell', plantedShell('port-lag', PORT_ANSWER_LINE,
    "      Promise.resolve(result).then((value) => value, (reason) => { throw reason; }).then(answer('resolve'), answer('reject'));\n")]), reference, { exact: true });
  assert.ok(port.some((problem) => / across tasks is /.test(problem)), port.join('\n'));
});

// X3b-2d review findings 1 and 3: a shell that makes a promise for each call of a member that returns one promise
// twice (`shutdown`), and one that puts a job before a promise the core settled before the call returned.
const KNOWN_PROMISE_LINE = '      const known = result.p === undefined ? undefined : promises.get(result.p)?.deref();\n';
const SETTLED_RESOLVE_LINE = "      if (result.settled === 'resolve') made = Promise.resolve(value);\n";

test('a promise per call of a member that returns one promise, or a job before one settled at return, fails option B', () => {
  const shared = contextProblems(run('core-b', ['--shell', plantedShell('promise-per-call', KNOWN_PROMISE_LINE, '      const known = undefined;\n')]), reference, { exact: true });
  assert.ok(shared.some((problem) => /^shared-promise: /.test(problem)), shared.join('\n'));
  const settled = contextProblems(run('core-b', ['--shell', plantedShell('settled-lag', SETTLED_RESOLVE_LINE,
    "      if (result.settled === 'resolve') made = Promise.resolve().then(() => value);\n")]), reference, { exact: true });
  assert.ok(settled.some((problem) => /^settled-at-return: call \d+ across tasks is /.test(problem)), settled.join('\n'));
});

test('option A\'s order is not the JavaScript scheduler\'s across tasks, and a step that drains the whole queue fails option B', () => {
  assert.ok(contextProblems(run('core'), reference, { exact: true }).length > 0, 'option A differs across tasks (OD-X3-2\'s condition)');
  const problems = contextProblems(run('core-b', ['--shell', plantedShell('step-drains', STEP_LINE, STEP_LINE.replace("t: 'step'", "t: 'run'"))]), reference, { exact: true });
  assert.ok(problems.some((problem) => / across tasks is /.test(problem)), problems.join('\n'));
});

test('a shell that drops the snapshot per delivery fails the programs', () => {
  const problems = contextProblems(run('core', ['--shell', plantedShell('snapshot-dropped', SNAPSHOT_LINE, '')]), reference);
  assert.ok(problems.length > 0, 'the plant is caught');
  assert.ok(problems.some((problem) => /^concurrent-submissions: B resolveExecutionBackend ran in "A"/.test(problem)), problems.join('\n'));
});
