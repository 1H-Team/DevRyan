export interface ArtifactDiagnostic {
  stage: 'manifest' | 'inventory' | 'payload' | 'signature' | 'reviewed_asset' | 'launcher';
  reason: 'manifest_missing' | 'manifest_invalid' | 'unsupported_platform' | 'digest_mismatch'
    | 'payload_missing' | 'payload_invalid' | 'mode_mismatch' | 'signature_failure' | 'reviewed_asset_mismatch' | 'launcher_rejected';
  purpose: 'current' | 'bundle-source' | 'bundle-rollback' | 'update-candidate';
  artifact?: string;
}
export function parseArtifactDiagnostic(value: unknown): ArtifactDiagnostic | undefined;
export function artifactDiagnostic(error: unknown): ArtifactDiagnostic | undefined;
export function describeArtifactFailure(value: unknown): string;
export function describeStartupCode(code: unknown): string | undefined;
export function describeReferenceFailure(error: unknown): string;
export function startupFailureDetail(error: unknown): { ledger: string; key: string } | { ledger: string; leases: Array<{ token: string; state: string; kind: string; cleanupPending: boolean }> } | undefined;
export function startupFailureCode(error: unknown): string;
export function startupDiagnosticSummary(error: unknown): string;
