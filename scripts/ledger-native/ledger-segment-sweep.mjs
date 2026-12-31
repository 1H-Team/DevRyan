// The extended run's segment replay (outside the gate): every scenario, the
// cross-read ledger, the aged-profile corpus and every crash point's ledger,
// three cuts per recording (the first, the middle and the last), against
// devryan-ledger's test-hooks build serving the ledger (LEDGER_NATIVE_LEDGER_HOOKS,
// `--runtime=ledger`): the product's ledger following the identifier
// protocol, since a warm after a cut creates documents whose identifiers
// order later records. Every row must pass: a call the native process does
// not judge, a concurrent prefix that never committed alike, or a difference
// fails it. Every cut of every recording is the manual command
// `node scripts/ledger-dual-run/dual-run-segment-sweep.mjs --implementation=native-hooks:<path>`.
import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { after, before, test } from 'node:test';

import { LEDGER_HOOKS_VARIABLE, buildLedgerBinaries } from '../build-ledger-native.mjs';
import { createWorkspace } from '../ledger-dual-run/dual-run.mjs';
import { runSegmentSuites } from '../ledger-dual-run/dual-run-segment-sweep.mjs';
import { ledgerRules } from '../ledger-dual-run/dual-run-segments.mjs';

let binary = process.env[LEDGER_HOOKS_VARIABLE];
let dispose = () => {};
let workspace = null;
let status = 'failed';
before(() => {
  if (!binary) ({ binaries: { hooks: binary }, dispose } = buildLedgerBinaries());
  assert.ok(existsSync(binary), `${binary} does not exist`);
  workspace = createWorkspace({ owner: 'ledger-segment-sweep' });
});
after(() => { workspace?.finish(status); dispose(); });

test('segment replay: every recording at three cuts, the native process answering every read-only call after the cut', { timeout: 3_600_000 }, async () => {
  const lines = [];
  const report = await runSegmentSuites({ workspace, implementation: { name: `native-hooks:${path.basename(binary)}`, endpoint: { kind: 'process', command: binary, args: ['--runtime=ledger'] } },
    cuts: 'ends', log: (line) => { lines.push(line); process.stdout.write(`# ${line}\n`); } });
  const { totals } = report;
  process.stdout.write(`# segment replay (${process.platform} ${process.arch}): ${totals.scenarios} recordings, ${totals.cuts} cuts, ${totals.compared} calls compared after the cut, ${totals.notJudged} not judged\n`);
  // `intended`: covered whole by a rule of release-rules.mjs, judged byte for byte against a reference changed only there.
  const bad = report.rows.filter((row) => !['passed', 'intended'].includes(row.outcome));
  assert.equal(bad.length, 0, bad.map((row) => `${row.name}: ${row.outcome}; not judged: ${row.notJudged.join(', ') || 'none'}\n${row.differences.slice(0, 8).map((difference) => `  ${difference.category} | ${difference.where} | ${JSON.stringify(difference.detail)}`).join('\n')}`).join('\n'));
  const intended = ledgerRules.finish(['same-place']);
  assert.deepEqual(intended.problems, []);
  assert.deepEqual(Object.keys(intended.used), ['same-place']);
  assert.ok(totals.compared > 0);
  status = 'passed';
});
