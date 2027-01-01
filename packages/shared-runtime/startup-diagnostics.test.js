import { expect, test } from 'bun:test';
import { artifactDiagnostic, parseArtifactDiagnostic, startupDiagnosticSummary, describeArtifactFailure, describeReferenceFailure, describeStartupCode } from './startup-diagnostics.js';

const diagnostic = { stage: 'payload', reason: 'digest_mismatch', artifact: 'DevRyan-native-controller', purpose: 'current' };
test('startup diagnostics retain only bounded labels and packaged basenames', () => {
  expect(parseArtifactDiagnostic({ ...diagnostic, secret: 'private' })).toEqual(diagnostic);
  for (const artifact of ['/private/account', '../DevRyan-token', 'DevRyan-a\nsecret', 'DevRyan-' + 'a'.repeat(129)]) {
    expect(parseArtifactDiagnostic({ ...diagnostic, artifact })).toEqual({ stage: 'payload', reason: 'digest_mismatch', purpose: 'current' });
  }
  for (const field of ['stage', 'reason', 'purpose']) expect(parseArtifactDiagnostic({ ...diagnostic, [field]: 'secret' })).toBeUndefined();
  expect(artifactDiagnostic({ cause: { diagnostic } })).toEqual(diagnostic);
  const summary = startupDiagnosticSummary({ code: 'native_runtime_artifacts_unverified', diagnostic, attempt: 2, message: 'token', stack: '/private' });
  expect(JSON.parse(summary)).toEqual({ code: 'native_runtime_artifacts_unverified', diagnostic, attempt: 2 });
  expect(startupDiagnosticSummary({ code: '/private/token', attempt: -1 })).not.toContain('private');
  expect(describeArtifactFailure(diagnostic)).toContain('does not match');
});

test('a refusal names its ledger and leases by identifier only', () => {
  const detail = { ledger: '8a7eca4fb393', secret: 'private', leases: [{ token: 'ac1af5a2-b846-40d3-80fb-a50fbbbadd2d', state: 'ready', kind: 'process', cleanupPending: false, scope: { text: 'private' } },
    { token: '/private/path', state: 'ready', kind: 'process' }] };
  const summary = startupDiagnosticSummary({ code: 'bundle_execution_unsettled', cause: { detail } });
  expect(JSON.parse(summary)).toEqual({ code: 'bundle_execution_unsettled',
    detail: { ledger: '8a7eca4fb393', leases: [{ token: 'ac1af5a2-b846-40d3-80fb-a50fbbbadd2d', state: 'ready', kind: 'process', cleanupPending: false }] } });
  expect(summary).not.toContain('private');
  expect(JSON.parse(startupDiagnosticSummary({ code: 'bundle_execution_unsettled', detail: { ledger: '../x', leases: [] } }))).toEqual({ code: 'bundle_execution_unsettled' });
});

test('a lost reference names its ledger and record key by identifier only', () => {
  const key = 'transactions/8052fc42b36dd8f448d427eae5be5e1c570a17c6dec524285d3e2c7bed826357.json';
  const error = { code: 'bundle_message_reference_lost', detail: { ledger: '8a7eca4fb393', key, text: 'private' } };
  expect(JSON.parse(startupDiagnosticSummary(error))).toEqual({ code: 'bundle_message_reference_lost', detail: { ledger: '8a7eca4fb393', key } });
  expect(describeReferenceFailure(error)).toContain(`Record: 8a7eca4fb393/${key}.`);
  for (const bad of ['../secret', '/private/token', 'a\nb'])
    expect(JSON.parse(startupDiagnosticSummary({ code: 'bundle_message_reference_lost', detail: { ledger: '8a7eca4fb393', key: bad } })))
      .toEqual({ code: 'bundle_message_reference_lost' });
  expect(describeReferenceFailure({ code: 'bundle_message_reference_lost' })).not.toContain('Record:');
});

test('edge and ledger codes reach the copied diagnostics, and only their codes', () => {
  for (const code of ['edge_native_missing', 'edge_native_hash', 'edge_ready_timeout', 'ledger_native_exit', 'ledger_native_crash_loop'])
    expect(JSON.parse(startupDiagnosticSummary({ code, message: '/private/token', stack: '/private/stack', path: '/private/path' }))).toEqual({ code });
  for (const code of ['edge_/private/token', 'edge_native missing', 'edge_', 'EDGE_NATIVE', 'ledger_native_exit\n/private', 'ledger_' + 'a'.repeat(101), 'xedge_native_missing', 'EADDRINUSE'])
    expect(JSON.parse(startupDiagnosticSummary({ code }))).toEqual({ code: 'opencode_startup_failed' });
  // The ledger's own code is the cause of the error its calls reject with; no other cause is read.
  const cause = { code: 'ledger_native_hash', message: '/private/token' };
  expect(JSON.parse(startupDiagnosticSummary({ code: 'mutation_runtime_unavailable', cause }))).toEqual({ code: 'ledger_native_hash' });
  for (const code of ['worker_exit', 'ledger_/private/token', 'native_other'])
    expect(JSON.parse(startupDiagnosticSummary({ code: 'mutation_runtime_unavailable', cause: { code } }))).toEqual({ code: 'opencode_startup_failed' });
});

test('a start that a person can repair is explained without its internal code', () => {
  for (const code of ['native_configuration_snapshot_too_large', 'native_skill_catalog_too_large', 'native_text_sources_too_large', 'native_configuration_sources_too_large'])
    expect(describeStartupCode(code)).toMatch(/^(?!.*native_)[A-Z].*then try again\. Your existing data has not been reset\.$/);
  for (const code of ['bundle_restart_required', 'bundle_execution_unsettled', 'bundle_task_unsettled', 'bundle_upgrade_owner_active', 'bundle_reboot_recovery_changed'])
    expect(describeStartupCode(code)).toMatch(/^(?!.*bundle_)[A-Z].*(?:[Rr]estart your Mac|then try again).*\. Your existing data has not been reset\.$/);
  // A restart helps only where the next start can settle what is left; where it may not, the sentence says what else to do.
  for (const code of ['bundle_restart_required', 'bundle_execution_unsettled', 'bundle_task_unsettled'])
    expect(describeStartupCode(code)).toMatch(/second restart, copy the diagnostics and report it\./);
  expect(describeStartupCode('migration_revert_pending')).toMatch(/^(?!.*[Rr]estart).*copy the diagnostics and report it\. Your existing data/);
  for (const other of ['native_process_failed', 'toString', undefined, 7]) expect(describeStartupCode(other)).toBeUndefined();
});
