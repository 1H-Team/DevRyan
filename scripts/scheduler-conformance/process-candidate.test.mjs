// Self-test of the process candidate (process-candidate.mjs, process-run.mjs;
// plan package OR2), with no Rust: one recording of F1-fanout-1 (made here,
// never tracked) replayed against fake scheduler processes that speak the
// protocol (toy/process-fake.mjs). Checked: a process that refuses every case
// makes every case `not-ported`, never a pass, and the run exits 2, never 0; a
// process that speaks another protocol version, ends without an answer or
// answers with a line that is no JSON makes the case `different` by
// `candidate-process` and the run exits 1; and the run's judgement on fixed
// results (every case reproduced: 0; one refused: 2; one different: 1;
// nothing: 2); a member key that is a symbol (protocol version 2): one named by
// its description reaches the host as a read of that symbol (one the recording
// never read, so the case is inconclusive in the free read mode), one the tag
// cannot name is a protocol failure; the engine is taken from the recording's header, and a
// recording that names none is refused before any process starts. The Rust candidate's own run is the manual command in
// docs/TESTING.md (no CI lane builds it).
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { after, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { withDeadline } from './bounded.mjs';
import { recordQuick } from './closure.mjs';
import { judgeProcessRun, RecordingEngineError, recordingEngine, runProcess } from './process-run.mjs';
import { createScratch } from './record.mjs';
import { prepareCopy } from './replay.mjs';
import { EXIT, readContainer } from './trace.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const FAKE = path.join(HERE, 'toy', 'process-fake.mjs');
const TESTS = 5;
const DEADLINE_MS = 120_000;
const scratch = createScratch('scheduler-conformance-process-candidate-test');
let passed = 0;
let files;
let copyDir;

before(async () => {
  const recorded = await withDeadline(recordQuick({ workDir: path.join(scratch.dir, 'record'), scenarios: ['F1-fanout-1'] }), DEADLINE_MS, 'the recording of F1-fanout-1');
  assert.deepEqual(recorded.problems, []);
  files = recorded.scenarios;
  copyDir = prepareCopy(scratch.dir);
});
after(() => { scratch.finish(passed === TESTS ? 'passed' : 'failed'); });

const fakeRun = (mode) => withDeadline(runProcess({ files, copyDir, command: process.execPath, args: [FAKE, mode] }), DEADLINE_MS, `the replay against the fake process (${mode})`);

test('a process that refuses every case: every case not-ported, the run exit 2', async () => {
  const results = await fakeRun('refuse');
  assert.equal(results.length, 1);
  assert.equal(results[0].outcome, 'not-ported');
  assert.equal(results[0].check, 'not-ported');
  assert.match(results[0].detail, /the fake refuses every case/);
  const judged = judgeProcessRun(results);
  assert.equal(judged.code, EXIT.inconclusive);
  assert.deepEqual(judged.members, { initialize: { 'not-ported': 1 }, submit: { 'not-ported': 1 } });
  passed += 1;
});

test('a process that breaks the protocol: the case different by candidate-process, the run exit 1', async () => {
  for (const mode of ['version', 'exit', 'garbage']) {
    const results = await fakeRun(mode);
    assert.equal(results[0].outcome, 'different', mode);
    assert.equal(results[0].check, 'candidate-process', mode);
    assert.equal(judgeProcessRun(results).code, EXIT.fail, mode);
  }
  passed += 1;
});

test('a symbol member key: a named one is a read of that symbol, an unnamed one a protocol failure', async () => {
  const named = await fakeRun('symbol-named');
  assert.equal(named[0].outcome, 'inconclusive');
  assert.equal(named[0].check, 'option-unread');
  assert.match(named[0].detail, /Symbol\(fake-key\)/);
  const unnamed = await fakeRun('symbol-unnamed');
  assert.equal(unnamed[0].outcome, 'different');
  assert.equal(unnamed[0].check, 'candidate-process');
  assert.match(unnamed[0].detail, /cannot name/);
  passed += 1;
});

test('the run\'s judgement: 0 only when every case was judged and none differs', () => {
  const result = (outcome) => ({ id: `case ${outcome}`, outcome, members: ['submit'] });
  assert.equal(judgeProcessRun([result('reproduced'), result('partial')]).code, EXIT.pass);
  assert.equal(judgeProcessRun([result('reproduced'), result('not-ported')]).code, EXIT.inconclusive);
  assert.equal(judgeProcessRun([result('reproduced'), result('inconclusive')]).code, EXIT.inconclusive);
  assert.equal(judgeProcessRun([result('reproduced'), result('not-ported'), result('different')]).code, EXIT.fail);
  assert.equal(judgeProcessRun([]).code, EXIT.inconclusive);
  assert.equal(judgeProcessRun([result('partial')]).code, EXIT.inconclusive);
  passed += 1;
});

test('the engine comes from the recording; a recording that names none is refused', async () => {
  const [file] = files;
  assert.equal(recordingEngine(readContainer(readFileSync(file, 'utf8')).header, file), 'javascriptcore');
  assert.throws(() => recordingEngine({}, 'a header'), RecordingEngineError);
  assert.equal(recordingEngine({ node: '24.22.0', electron: '44.9.3' }, 'a header'), 'v8');
  assert.throws(() => recordingEngine({ bun: '1.4.4', node: '24.22.0' }, 'a header'), RecordingEngineError);
  assert.throws(() => recordingEngine({ bun: '' }, 'a header'), RecordingEngineError);
  const [head, ...rest] = readFileSync(file, 'utf8').split('\n');
  const { bun: _bun, ...without } = JSON.parse(head);
  const stripped = path.join(scratch.dir, 'no-engine.ndjson');
  writeFileSync(stripped, [JSON.stringify(without), ...rest].join('\n'));
  await assert.rejects(runProcess({ files: [stripped], copyDir, command: process.execPath, args: [FAKE, 'refuse'] }), RecordingEngineError);
  passed += 1;
});
