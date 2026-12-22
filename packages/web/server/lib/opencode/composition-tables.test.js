// The backend conformance harness re-states how the server composes its routes.
// An edit to application.js, feature-routes-runtime.js or
// startup-pipeline-runtime.js must update that table in the same change; this
// suite runs with every such edit, which the scripts suite (its own test:
// scripts/backend-conformance/composition-drift.test.mjs) does not in fast
// validate. Text only: no server is started.
import { expect, it } from 'vitest';
import { checkComposition, GROUP_TABLES } from '../../../../../scripts/backend-conformance/composition-drift.mjs';
import { GROUPS } from '../../../../../scripts/backend-conformance/groups.mjs';

it.each(Object.keys(GROUP_TABLES))('the composition table of %s matches the server (docs/TESTING.md: composition-drift.mjs --draft lists the digests)', async (name) => {
  expect(await checkComposition({ name, group: GROUPS[name], textOnly: true })).toEqual([]);
});
