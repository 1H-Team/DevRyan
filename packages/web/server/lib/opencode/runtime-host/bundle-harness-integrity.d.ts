import type { ProjectMapping } from './bundle-migration-inventory.js';
import type { VerifiedBundleContinuation } from './bundle-owned-continuations.js';
export interface BundleHarnessRef { readonly directory: string; readonly ref: string; readonly oid: string }
export interface BundleHarnessInventory {readonly refs:readonly BundleHarnessRef[];readonly sessionReferences:readonly string[];readonly messageReferences:readonly string[]}
export interface BundleHarnessOptions {
  readonly gitRunner?:{git:typeof import('../../../../../harness-runtime/lib/session-changes-git.js').git;gitTokens:typeof import('../../../../../harness-runtime/lib/session-changes-git.js').gitTokens;gitRecords:typeof import('../../../../../harness-runtime/lib/session-changes-git.js').gitRecords};
  readonly projectMap?: readonly ProjectMapping[]; readonly relocate?: boolean; readonly checkpointID?: string;
  readonly sessionIDs?: readonly string[]; readonly messageIDs?: readonly string[]; readonly sourceWebDataDirectory?: string;
  readonly nativeUsers?: readonly { readonly id:string; readonly sessionID:string; readonly fingerprint:string }[];
  readonly verifiedCancellations?: readonly {readonly id:string;readonly sessionID:string;readonly directory:string;readonly payloadHash:string}[];
  readonly archivedSessionIDs?: readonly string[];
  readonly preservedRefs?: { readonly checkpointID: string; readonly refs: readonly BundleHarnessRef[] };
  readonly verifiedContinuations?: readonly VerifiedBundleContinuation[];
}
export function inspectBundleHarness(webDataDirectory:string,options?:BundleHarnessOptions):Promise<BundleHarnessInventory>;
