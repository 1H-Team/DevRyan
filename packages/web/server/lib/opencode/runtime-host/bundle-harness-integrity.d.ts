import type { ProjectMapping, WaitingShellNotice } from './bundle-migration-inventory.js';
import type { VerifiedBundleContinuation } from './bundle-owned-continuations.js';
export interface BundleHarnessRef { readonly directory: string; readonly ref: string; readonly oid: string }
export interface BundleHarnessInventory {readonly refs:readonly BundleHarnessRef[];readonly sessionReferences:readonly string[];readonly messageReferences:readonly string[];readonly lost?:LostBundleReferences}
/** Sessions and messages that settled ledger records name and the database no longer has. */
export interface LostBundleReferences {readonly sessions:readonly string[];readonly messages:readonly string[]}
export interface BundleHarnessOptions {
  readonly lost?: 'report' | LostBundleReferences;
  readonly projectMap?: readonly ProjectMapping[]; readonly relocate?: boolean; readonly checkpointID?: string;
  readonly sessionIDs?: readonly string[]; readonly messageIDs?: readonly string[]; readonly sourceWebDataDirectory?: string;
  readonly nativeUsers?: readonly { readonly id:string; readonly sessionID:string; readonly fingerprint:string }[];
  readonly verifiedCancellations?: readonly {readonly id:string;readonly sessionID:string;readonly directory:string;readonly payloadHash:string}[];
  readonly archivedSessionIDs?: readonly string[];
  /** Waiting notices a clone leaves behind; one that no settled lease confirms refuses. */
  readonly shellNotices?: readonly WaitingShellNotice[];
  readonly preservedRefs?: { readonly checkpointID: string; readonly refs: readonly BundleHarnessRef[] };
  readonly verifiedContinuations?: readonly VerifiedBundleContinuation[];
}
export function inspectBundleHarness(webDataDirectory:string,options?:BundleHarnessOptions):Promise<BundleHarnessInventory>;
