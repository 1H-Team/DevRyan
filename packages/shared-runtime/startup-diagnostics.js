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

// A start that a person's own files or project list prevents: the cause and the way out.
const KEPT = 'Your existing data has not been reset.';
const SKILL_FOLDERS = 'the skills folders (~/.config/opencode/skills, ~/.agents/skills, and .opencode/skills in a project)';
const ownSettings = {
  native_configuration_snapshot_too_large: `Your agents, skills and instructions are together too large for OpenCode to load. Make them smaller or remove some from ${SKILL_FOLDERS}, then try again.`,
  native_skill_catalog_too_large: `There are more than 256 skills for one project. Remove some from ${SKILL_FOLDERS}, then try again.`,
  native_skill_too_large: `A SKILL.md file is larger than 4 MB. Make it smaller or remove it from ${SKILL_FOLDERS}, then try again.`,
  native_skill_resources_too_large: `The files of one skill are too large or too many (more than 4 MB each, 64 MB together, or 512 files). Remove some from ${SKILL_FOLDERS}, then try again.`,
  native_text_source_too_large: 'An instruction or prompt file named in your OpenCode settings is larger than 1 MB. Make it smaller, then try again.',
  native_text_sources_too_large: 'The instruction and prompt files named in your OpenCode settings are together larger than 4 MB, or more than 256. Remove some, then try again.',
  native_configuration_sources_too_large: `There are more than 8192 files in your OpenCode settings and ${SKILL_FOLDERS}. Remove what you do not use, then try again.`,
  native_mcp_configuration_unqualified: 'An MCP server in your OpenCode settings cannot be used: only remote servers (http or https) are supported. Turn off or remove local MCP servers in opencode.json, then try again.',
  native_process_boot_timeout: 'OpenCode did not start in time. Close other programs that keep this computer busy, then try again.',
};

// A start after a run that did not end by itself: a crash, a forced quit, a power cut.
const UNFINISHED = 'Work from the last run could not be closed. Restart your Mac, then open DevRyan. If this message is still there after a second restart, copy the diagnostics and report it.';
const DAMAGED = 'A file that DevRyan saved in the last run is damaged or incomplete. Install the latest DevRyan, then try again. If this message stays, copy the diagnostics and report it.';
const afterCrash = {
  bundle_restart_required: 'DevRyan did not end normally, and a command it had started may still be running. Restart your Mac, then open DevRyan. If this message is still there after a second restart, copy the diagnostics and report it.',
  bundle_upgrade_owner_active: 'Another DevRyan is using the same data. Quit it, then try again.',
  bundle_execution_unsettled: UNFINISHED,
  bundle_task_unsettled: UNFINISHED,
  migration_revert_pending: 'An undo or redo stopped halfway, and this version cannot finish it. Install the latest DevRyan, then try again. If this message stays, copy the diagnostics and report it.',
  bundle_execution_path_unknown: UNFINISHED,
  bundle_reboot_identity_unavailable: UNFINISHED,
  bundle_reboot_recovery_changed: 'The saved work changed after the recovery was prepared. Prepare it once more, then restart your Mac.',
  bundle_materialization_pending: DAMAGED,
  bundle_harness_layout_invalid: DAMAGED,
  bundle_harness_record_invalid: DAMAGED,
  bundle_task_ledger_invalid: DAMAGED,
  bundle_document_invalid: DAMAGED,
};

/** The sentence for a startup code that a person can act on, or undefined. */
export const describeStartupCode = code => {
  const text = [ownSettings, afterCrash].find(table => typeof code === 'string' && Object.hasOwn(table, code))?.[code];
  return text && `${text} ${KEPT}`;
};

export function describeArtifactFailure(value) {
  const diagnostic = parseArtifactDiagnostic(value);
  return diagnostic ? `${explanations[diagnostic.reason]}${diagnostic.artifact ? ` File: ${diagnostic.artifact}.` : ''} Your existing data has not been reset.`
    : 'The runtime files could not be verified. Your existing data has not been reset.';
}
