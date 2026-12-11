import type { SessionMutationRuntime, createSessionMutationRuntime } from './session-mutations.js';
export const SESSION_MUTATION_METHODS: readonly (keyof SessionMutationRuntime)[];
/** Diagnostics of the native ledger process: whether it runs, the host's outstanding calls, and its resident and peak resident memory in MB. */
export interface SessionMutationWorkerStatus { running: boolean; pendingCalls: number; heapUsedMB: number | null; heapTotalMB: number | null }
/** The session mutation runtime behind the native ledger process `devryan-ledger`, always: there is no inline ledger. Throws TypeError `mutation_host_option_unsupported` for `gitRunner`. */
export function createSessionMutationHost(options: Parameters<typeof createSessionMutationRuntime>[0]): SessionMutationRuntime & { close: () => Promise<void>; workerStatus: () => Promise<SessionMutationWorkerStatus> };
