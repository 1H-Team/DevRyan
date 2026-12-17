// The host-channel comparer's self-test (X5-0), in memory: two recordings that
// differ only in what the rules cover compare equal; a changed value, and each
// planted harness bug, is reported by its named check.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { CHECKS, compareRecordings, isExplained, windowTimes } from './compare.mjs';
import { censusOf, staticInventory } from './census.mjs';
import { PLANTS, runPlants } from './plants.mjs';

/** One recording of a small controller story; `variant` picks the volatile values. */
function recording(variant, { pollCount = 2, tweak = (records) => records } = {}) {
  const v = variant;
  const ses = (n) => `ses_${String(v)}${String(n).repeat(25)}`.slice(0, 29);
  const base = 1_800_000_000_000 + v * 3_600_000;
  const token = `${'t'.repeat(40)}${v}`;
  const port = 40000 + v;
  const records = [
    { kind: 'tap', format: 1, pid: 1000 + v, node: 'v26', argv: ['/x/verify.mjs'], armed: ['stdio', 'http', 'events', 'bridge', 'writer'], sql: ['node:sqlite'] },
    { channel: 'stdio', kind: 'spawn', lane: 'c1', mode: 'serve', argv: ['/r/DevRyan-native-controller', 'serve', '--native-instance', `${'a'.repeat(31)}${v}`], pid: 2000 + v },
    { channel: 'stdio', kind: 'in', lane: 'c1', line: { type: 'boot', instanceID: `${'a'.repeat(31)}${v}`, httpToken: token, bridge: { url: `http://127.0.0.1:${port + 1}/rpc`, token: `${token}b` },
      databasePath: `/tmp/package-AbC${v}xY/bundles/b/opencode/opencode.db` } },
    { channel: 'stdio', kind: 'out', lane: 'c1', line: { type: 'bound', url: `http://127.0.0.1:${port}`, port } },
    { channel: 'writer', kind: 'file', lane: 'c1', bundle: `/tmp/package-AbC${v}xY/bundles/b`, phase: 'start', files: { 'descriptor.json': { size: 2, sha256: 'f'.repeat(64) } } },
    { channel: 'stdio', kind: 'in', lane: 'c1', line: { protocol: 1, id: '1', action: 'open' } },
    { channel: 'stdio', kind: 'out', lane: 'c1', line: { protocol: 1, id: '1', ok: true } },
    { channel: 'stdio', kind: 'in', lane: 'c1', line: { protocol: 1, id: '2', action: 'wake-owned', sessionID: ses(1), permit: 'p' } },
    { channel: 'stdio', kind: 'out', lane: 'c1', line: { protocol: 1, id: '2', ok: true } },
    { channel: 'stdio', kind: 'in', lane: 'c1', line: { protocol: 1, id: '3', action: 'wake-owned', sessionID: ses(1), permit: 'q' } },
    { channel: 'stdio', kind: 'out', lane: 'c1', line: { protocol: 1, id: '3', ok: true } },
    { channel: 'http', kind: 'request', lane: 'h1', controller: 'c1', method: 'POST', path: '/api/session', headers: [['authorization', `Bearer ${token}`]], body: '{"title":"x"}' },
    { channel: 'http', kind: 'response', lane: 'h1', status: 200, headers: [], body: JSON.stringify({ id: ses(1), time: { created: base + 10 } }) },
    ...Array.from({ length: pollCount }, () => [
      { channel: 'http', kind: 'request', lane: 'hp', controller: 'c1', method: 'GET', path: `/api/session/${ses(1)}/message`, headers: [], body: '' },
      { channel: 'http', kind: 'response', lane: 'hp', status: 200, headers: [], body: '[]' },
    ]).flat(),
    { channel: 'events', kind: 'open', lane: 'e1', controller: 'c1', path: '/api/event', headers: [] },
    { channel: 'events', kind: 'event', lane: 'e1', event: null, id: null, data: { type: 'session.status', properties: { sessionID: ses(1), status: 'busy' } } },
    { channel: 'bridge', kind: 'call', lane: 'b1', controller: 'c1', port: port + 1, method: 'native.observation', params: { sessionID: ses(1), at: base + 20 }, status: 200, response: { ok: true, result: null }, durationMs: 3 + v },
    { channel: 'writer', kind: 'spawn', lane: 'w1', mode: 'tool', argv: ['/r/DevRyan-native-writer'], pid: 3000 + v },
    { channel: 'writer', kind: 'in', lane: 'w1', line: { tool: 'write', sessionID: ses(1), callID: `call_${'z'.repeat(23)}${v}` } },
    { channel: 'writer', kind: 'out', lane: 'w1', line: { type: 'result', ok: true } },
    { channel: 'writer', kind: 'sql', driver: 'node:sqlite', db: `/tmp/package-AbC${v}xY/bundles/b/opencode/opencode.db`, method: 'all', sql: 'SELECT id FROM session_v2 WHERE id=?', params: [ses(1)], rows: [{ id: ses(1) }] },
    { channel: 'writer', kind: 'sql', driver: 'node:sqlite', db: `/tmp/package-AbC${v}xY/bundles/b/opencode/opencode.db`, method: 'all', sql: 'SELECT 1 FROM session_pending LIMIT 1', params: [], rows: [] },
    { channel: 'stdio', kind: 'exit', lane: 'c1', code: 0, signal: null },
  ];
  const tweaked = tweak(records);
  const counts = Object.fromEntries(['stdio', 'http', 'events', 'bridge', 'writer'].map((channel) => [channel, tweaked.filter((record) => record.channel === channel).length]));
  const all = [...tweaked, { kind: 'end', counts }].map((record, index) => ({ seq: index + 1, t: index * 10, w: base + index * 10, ...record }));
  return { dir: `/rec-${v}`, processes: [{ file: `tap-${1000 + v}.ndjson`, records: all, unreadable: [] }] };
}

test('the rules: identifiers, ports, tokens, pids, temporary folders, times and repeated polls compare equal', () => {
  const result = compareRecordings(recording(1), recording(2, { pollCount: 5 }));
  assert.deepEqual(result.differences, []);
  assert.ok(result.compared > 15);
  assert.ok(result.repeats.length >= 1);
});

test('a changed value is a value difference; a changed row is an SQL difference', () => {
  const changed = compareRecordings(recording(1), recording(2, { tweak: (records) => records.map((record) => (record.kind === 'out' && record.line?.id === '2' ? { ...record, line: { ...record.line, ok: false } } : record)) }));
  assert.deepEqual(changed.differences.map((difference) => difference.check), ['value']);
  const row = compareRecordings(recording(1), recording(2, { tweak: (records) => records.map((record) => (record.kind === 'sql' && record.sql.includes('session_pending') ? { ...record, rows: [{ 1: 1 }] } : record)) }));
  assert.deepEqual(row.differences.map((difference) => difference.check), ['sql-statements']);
});

test('what runs concurrently may interleave: commands of other actions, polls that saw another moment (explained), identifiers met in another order', () => {
  // The open command moves after the wake commands (another stream), and the session poll saw an extra, earlier state.
  const moved = (records) => {
    const out = records.filter((record) => record.line?.id !== '1');
    const at = out.findIndex((record) => record.channel === 'http');
    out.splice(at, 0, ...records.filter((record) => record.line?.id === '1'));
    return out;
  };
  const result = compareRecordings(recording(1), recording(2, { pollCount: 3, tweak: moved }));
  assert.deepEqual(result.differences, []);
  const polled = compareRecordings(recording(1), recording(2, { tweak: (records) => records.map((record) => (record.kind === 'response' && record.lane === 'hp' ? { ...record, body: '[{"x":1}]' } : record)) }));
  assert.deepEqual(polled.differences.map((difference) => difference.check), ['read-moment']);
  assert.ok(polled.differences.every(isExplained));
});

test('times are windowed only inside the process\'s window', () => {
  assert.equal(windowTimes(1_800_000_000_500, { from: 1_800_000_000_000, to: 1_800_000_001_000, span: 1000 }, 'createdAt'), '⟨time⟩');
  assert.equal(windowTimes(1_700_000_000_000, { from: 1_800_000_000_000, to: 1_800_000_001_000, span: 1000 }, 'createdAt'), 1_700_000_000_000);
  assert.equal(windowTimes(1_800_000_000_500, { from: 1_800_000_000_000, to: 1_800_000_001_000, span: 1000 }, 'count'), 1_800_000_000_500);
});

test('each planted harness bug is caught by its named check', () => {
  const results = runPlants(recording(1), recording(2));
  assert.deepEqual(results.map((plant) => plant.id), PLANTS.map((plant) => plant.id));
  for (const plant of results) {
    assert.ok(Object.hasOwn(CHECKS, plant.check), `${plant.id} names an unknown check`);
    assert.equal(plant.applicable, true, `${plant.id} found nothing to plant in`);
    assert.equal(plant.caught, true, `${plant.id} was not caught by ${plant.check} (checks ${plant.checks})`);
  }
});

test('the census counts per channel against the static inventory', () => {
  const inventory = staticInventory();
  assert.equal(inventory.stdioActions.length, 34);
  assert.ok(inventory.eventTypes.handled.length >= 50);
  const census = censusOf([recording(1)], inventory);
  assert.deepEqual(census.stdio.actions, { open: 1, 'wake-owned': 2 });
  assert.equal(census.stdio.actionsNeverSent.length, 32);
  assert.deepEqual(census.http.routes, { 'GET /api/session/{sessionID}/message': 2, 'POST /api/session': 1 });
  assert.deepEqual(census.events.types, { 'session.status': 1 });
  assert.deepEqual(census.bridge.methods, { 'native.observation': 1 });
  assert.equal(census.writer.sqlStatements, 2);
});
