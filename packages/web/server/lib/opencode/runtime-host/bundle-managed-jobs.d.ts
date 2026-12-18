import type { MigrationDatabase } from './bundle-migration-inventory.js';
export function verifyBundleManagedJobs(input: {
  readonly db: MigrationDatabase;
  readonly webDataDirectory: string;
  readonly targetManifest?: { readonly compiledContracts?: readonly string[] };
}): Promise<void>;
