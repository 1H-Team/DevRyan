// Self-test of the change-runtime mode of the dual run (plan package X2d-1;
// changes-harness.mjs): three scenarios recorded at the reference runtime's
// seam and replayed against arm A (changes-process.mjs) with no difference
// allowed, then each planted difference (CHANGE_PLANTS) replayed against the
// recordings (S2 recorded for its plant) and caught by the check that names it; plus the masking
// of volatile values. The full run is
// `node scripts/ledger-dual-run/dual-run-harness.mjs --service=changes` (docs/TESTING.md).
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { createWorkspace } from './dual-run.mjs';
import { maskText, pidNamer } from './changes-compare.mjs';
import { CHANGE_PLANTS, runChangesMode } from './changes-harness.mjs';

let workspace, report;
const lines = [];
before(async () => {
  workspace = createWorkspace({ owner: 'ledger-dual-run (changes self-test)' });
  report = await runChangesMode({ workspace, scenarios: ['S1', 'S6', 'S7'], suites: ['scenarios', 'plants'], log: (line) => lines.push(line) });
});
// A subset leaves methods uncovered by design: the rows decide.
after(() => workspace?.finish(report && report.counts.failed === 0 && report.counts.inconclusive === 0 ? 'passed' : 'failed'));

test('arm A replays each recording with no difference', () => {
  const rows = report.rows.filter((row) => row.suite === 'scenarios');
  assert.equal(rows.length, 3);
  for (const row of rows) assert.equal(row.outcome, 'passed', `${row.name}: ${JSON.stringify(row.differences.slice(0, 3))}\n${lines.join('\n')}`);
});

test('every planted difference is caught by the check that names it', () => {
  const rows = report.rows.filter((row) => row.suite === 'plants');
  assert.deepEqual(rows.map((row) => row.name).sort(), CHANGE_PLANTS.map((plant) => plant.id).sort());
  for (const row of rows) assert.ok(row.checks.includes(row.check), `${row.name} was not caught by ${row.check} (reported: ${row.checks.join(', ') || 'nothing'})`);
});

test('the observers the recordings reach are all called', () => {
  assert.deepEqual(report.coverage.observers, { onDiagnostic: true, onChange: true, previewOwned: true, restoreOwned: true });
});

test('volatile values are masked, everything else is kept byte for byte', () => {
  const name = pidNamer([4242, 4343]);
  assert.equal(maskText('{"id":"x","ownerPID":4242,"state":"pending"}', name), '{"id":"x","ownerPID":"<service 1>","state":"pending"}');
  assert.equal(maskText('{"ownerPID":4343}', name), '{"ownerPID":"<service 2>"}');
  assert.equal(maskText('{"ownerPID":77}', name), '{"ownerPID":"<pid 77>"}');
  assert.equal(maskText('{"ownerToken":"abc123","pid":1,"createdAt":5}', name), '{"ownerToken":"<token>","pid":"<pid 1>","createdAt":5}');
  assert.equal(maskText('{"a.txt":{"signature":"16777232:123:33188:6:1700000000000000000:1700000000000000001","oid":"ff"}}', name),
    '{"a.txt":{"signature":"<stat mode=33188 size=6>","oid":"ff"}}');
  // Key order is kept: the masked texts of two orders differ.
  assert.notEqual(maskText('{"id":"x","ownerPID":4242}', name), maskText('{"ownerPID":4242,"id":"x"}', name));
});
