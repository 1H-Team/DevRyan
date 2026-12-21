const stages = new Set(['manifest', 'inventory', 'payload', 'signature', 'reviewed_asset', 'launcher']);
const reasons = new Set(['manifest_missing', 'manifest_invalid', 'unsupported_platform', 'digest_mismatch',
  'payload_missing', 'payload_invalid', 'mode_mismatch', 'signature_failure', 'reviewed_asset_mismatch', 'launcher_rejected']);
const purposes = new Set(['current', 'bundle-source', 'bundle-rollback', 'update-candidate']);

/** Only finite labels and a packaged basename may cross the startup boundary. */
export function parseArtifactDiagnostic(value) {
  if (!value || typeof value !== 'object' || !stages.has(value.stage) || !reasons.has(value.reason)
    || !purposes.has(value.purpose)) return undefined;
  return { stage: value.stage, reason: value.reason, purpose: value.purpose,
    ...(typeof value.artifact === 'string' && /^(?:native-bundle\.json|DevRyan-[A-Za-z0-9._-]{1,128})$/.test(value.artifact)
      ? { artifact: value.artifact } : {}) };
}

export function artifactDiagnostic(error) {
  return parseArtifactDiagnostic(error?.diagnostic) ?? parseArtifactDiagnostic(error?.cause?.diagnostic);
}

/** Identifiers only: which ledger and leases or record a refusal named, never their contents. */
export function startupFailureDetail(error) {
  const detail = error?.detail ?? error?.cause?.detail, label = value => typeof value === 'string' && /^[A-Za-z0-9._-]{1,64}$/.test(value);
  if (!detail || typeof detail !== 'object' || !label(detail.ledger)) return undefined;
  if (typeof detail.key === 'string' && /^[A-Za-z0-9_-][A-Za-z0-9._/-]{0,159}$/.test(detail.key) && !detail.key.split('/').some(part => part === '' || part === '..'))
    return { ledger: detail.ledger, key: detail.key };
  if (!Array.isArray(detail.leases)) return undefined;
  return { ledger: detail.ledger, leases: detail.leases.slice(0, 8).filter(row => row && label(row.token) && label(row.state) && label(row.kind))
    .map(row => ({ token: row.token, state: row.state, kind: row.kind, cleanupPending: row.cleanupPending === true })) };
}

/** The public code of a failed start: the startup status and the copied diagnostics share this rule. */
export function startupFailureCode(error) {
  const matches = (value, pattern) => typeof value === 'string' && pattern.test(value);
  // A failed ledger process reaches startup as the cause of its service's unavailable error.
  return matches(error?.code, /^(?:native|opencode|bundle|runtime|edge|ledger)_[a-z0-9_]{1,100}$/) ? error.code
    : matches(error?.cause?.code, /^ledger_[a-z0-9_]{1,100}$/) ? error.cause.code : 'opencode_startup_failed';
}

export function startupDiagnosticSummary(error) {
  const code = startupFailureCode(error);
  const diagnostic = artifactDiagnostic(error), detail = startupFailureDetail(error);
  return JSON.stringify({ code, ...(Number.isSafeInteger(error?.attempt) && error.attempt >= 0 ? { attempt: error.attempt } : {}),
    ...(diagnostic ? { diagnostic } : {}), ...(detail ? { detail } : {}) }, null, 2);
}

const explanations = {
  manifest_missing: 'A required runtime manifest is missing.',
  manifest_invalid: 'The runtime manifest is invalid or incompatible.',
  unsupported_platform: 'The runtime was built for a different platform or architecture.',
  digest_mismatch: 'A runtime file does not match its verified contents.',
  payload_missing: 'A required runtime file is missing.',
  payload_invalid: 'A runtime file has an invalid location or file type.',
  mode_mismatch: 'A runtime file has incorrect permissions.',
  signature_failure: 'A runtime code signature could not be verified.',
  reviewed_asset_mismatch: 'A bundled runtime component does not match its approved version.',
  launcher_rejected: 'The runtime execution launcher could not be verified.',
};

/** A saved record names a session or message that no longer exists. */
export function describeReferenceFailure(error) {
  const detail = startupFailureDetail(error), record = detail?.key ? ` Record: ${detail.ledger}/${detail.key}.` : '';
  return `DevRyan found a saved record that refers to a deleted session or message, so it did not start.${record} Install the latest DevRyan update. Your existing data has not been reset.`;
}

export function describeArtifactFailure(value) {
  const diagnostic = parseArtifactDiagnostic(value);
  return diagnostic ? `${explanations[diagnostic.reason]}${diagnostic.artifact ? ` File: ${diagnostic.artifact}.` : ''} Your existing data has not been reset.`
    : 'The runtime files could not be verified. Your existing data has not been reset.';
}
