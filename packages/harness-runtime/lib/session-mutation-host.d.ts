import type { SessionMutationRuntime, createSessionMutationRuntime } from './session-mutations.js';
export const SESSION_MUTATION_METHODS: readonly (keyof SessionMutationRuntime)[];
/** False when the runtime must run inline (DEVRYAN_LEDGER_WORKER=0, Windows, a Windows owner or launcher, an injected Git runner, or Bun without DEVRYAN_LEDGER_WORKER=1); true when the host starts the native ledger process. */
export function sessionMutationWorkerEnabled(options?: Parameters<typeof createSessionMutationRuntime>[0] | Record<string, unknown>): boolean;
/** Diagnostics of the native ledger process: whether it runs, the host's outstanding calls, and its resident and peak resident memory in MB. */
export interface SessionMutationWorkerStatus { running: boolean; pendingCalls: number; heapUsedMB: number | null; heapTotalMB: number | null }
/** The session mutation runtime behind the native ledger process `devryan-ledger`; inline where the ledger runs inline. */
export function createSessionMutationHost(options: Parameters<typeof createSessionMutationRuntime>[0]): SessionMutationRuntime & { close?: () => Promise<void>; workerStatus?: () => Promise<SessionMutationWorkerStatus> };
