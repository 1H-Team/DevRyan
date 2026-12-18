import type { SessionMutationRuntime, createSessionMutationRuntime } from './session-mutations.js';
export const SESSION_MUTATION_METHODS: readonly (keyof SessionMutationRuntime)[];
/** Diagnostics of the native ledger process: whether it runs, the host's outstanding calls, and its resident and peak resident memory in MB. */
export interface SessionMutationWorkerStatus { running: boolean; pendingCalls: number; heapUsedMB: number | null; heapTotalMB: number | null }
/** The process owner of `devryan-ledger` (native-ledger-owner.js): one child for every service attached to it. */
export interface NativeLedgerOwner {
  readonly pid: number | null;
  readonly closed: boolean;
  /** Releases every service's share and ends the child (a composition's shutdown); no process starts again. Idempotent. */
  close(): Promise<void>;
}
/** An owner for one composition's two hosts, given the ledger's storage directory (absolute), so either host's first call starts the shared `devryan-ledger` child. */
export function createNativeLedgerOwnerFor(storage: string): NativeLedgerOwner;
/** The session mutation runtime behind the native ledger process `devryan-ledger`, always: there is no inline ledger. Throws TypeError `mutation_host_option_unsupported` for `gitRunner`. `ledgerOwner` shares the process with the session change host; without one the host has an owner of its own. */
export function createSessionMutationHost(options: Parameters<typeof createSessionMutationRuntime>[0] & { ledgerOwner?: NativeLedgerOwner }): SessionMutationRuntime & { close: () => Promise<void>; workerStatus: () => Promise<SessionMutationWorkerStatus> };
