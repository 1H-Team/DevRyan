// The composition tables against the server's own files, text only, for every
// group: the scripts suite's part of the composition check, run when a table changes (the web suite's
// composition-tables.test.js runs it when the server does) (the reach, layer
// stack and probes need the real server: composition.full.test.mjs and every
// harness run). It reads packages/web/server/application.js,
// lib/opencode/feature-routes-runtime.js, lib/opencode/startup-pipeline-runtime.js,
// lib/opencode/routes.js and the files the groups' seams pin. A failure here means a
// statement changed: read it again, then update its entry with the digest of
//   node scripts/test-isolation-guard.mjs node scripts/backend-conformance/composition-drift.mjs --group=<name> --draft
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';
import { applicationTableFor, checkComposition, GROUP_TABLES, groupTablesOf } from './composition-drift.mjs';
import { checkSpan } from './composition.mjs';
import { SERVER_ROOT } from './edge.mjs';
import { GROUPS } from './groups.mjs';

const names = Object.keys(GROUP_TABLES);

describe('the composition tables, as text', () => {
  test('there is one for every group', () => { assert.deepEqual([...names].sort(), Object.keys(GROUPS).sort()); });

  for (const name of names) {
    test(`${name} matches the server's files, and planted: one entry changed does not`, async () => {
      assert.deepEqual(await checkComposition({ name, group: GROUPS[name], textOnly: true }), []);
      for (const table of [applicationTableFor(GROUPS[name]), ...groupTablesOf(name)]) {
        const text = fs.readFileSync(path.join(SERVER_ROOT, table.file), 'utf8');
        const at = table.entries.findIndex((entry) => entry.class === 'composed');
        const digest = '0'.repeat(16);
        const entries = table.entries.map((entry, index) => (index === at ? { ...entry, digest } : entry));
        const { problems } = checkSpan({ table: { ...table, entries }, text });
        assert.ok(problems.length > 0, `${table.file}: the changed entry went unnoticed`);
      }
    });
  }
});
