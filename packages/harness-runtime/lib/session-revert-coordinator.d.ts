import type { MutationFile, MutationTarget, SessionMutationRuntime } from './session-mutation-host.js';

export interface MutationSession {
  id: string;
  directory: string;
  revert?: { messageID: string; partID?: string; fileRestore?: boolean };
  [key: string]: unknown;
}
export interface MutationSessionReference { directory: string; sessionID: string }
export interface MutationTerminationRequest { directory: string; sessions: string[]; transactionID: string }
export interface MutationTerminationReceipt { terminated: true; sessions: string[] }
export interface SessionRevertCoordinator {
  revert(input: MutationSessionReference & { messageID: string; scope?: 'tree' | 'session' }): Promise<MutationSession & {
    session: MutationSession;
    reverted: { files: MutationFile[]; sessions: MutationTarget[] };
    verification: { ok: true; transactionID: string };
    redoAvailable: boolean;
    outcome?: 'partial'; conflicts?: Array<{ path: string }>;
  }>;
  redo(input: MutationSessionReference): Promise<MutationSession & {
    session: MutationSession; restored: MutationFile[]; sessions: Array<{ id: string }>;
    verification: { ok: true; transactionID: string };
    outcome?: 'partial'; conflicts?: Array<{ path: string }>;
  }>;
  recover(input: { directory: string }): Promise<void>;
  restoreFiles(input: MutationSessionReference & { revision: string; redo?: boolean;
    calls: Array<{ sessionID: string; callID: string; messageID: string }>; proof: { version: 1; digest: string } }): Promise<{
    files: MutationFile[]; sessions: MutationTarget[]; redoAvailable: boolean;
  }>;
}
export function createSessionRevertCoordinator(options: {
  directory: string;
  runtime: SessionMutationRuntime;
  conversation: {
    capabilities(input: { directory: string }): Promise<{ conversationOnlyRevert?: number }>;
    get(input: MutationSessionReference): Promise<MutationSession>;
    revert(input: MutationSessionReference & { messageID: string; partID?: string; files: false; transactionID: string }): Promise<MutationSession>;
    unrevert(input: MutationSessionReference & { transactionID: string }): Promise<MutationSession>;
    /** Refuses a session whose conversation cannot change now; called before anything durable or irreversible happens. */
    assertOpen?(input: MutationSessionReference): Promise<void>;
    /** Called only after the durable transaction has committed or cancelled. */
    releaseHolds?(input: MutationTerminationRequest): Promise<void>;
    recoverHolds?(input: { directory: string }): Promise<void>;
    /** Required with `legacy`: direct children and one message for adopted conversations. */
    children?(input: MutationSessionReference): Promise<Array<{ id: string }>>;
    message?(input: MutationSessionReference & { messageID: string }): Promise<{ info: { id: string; role: string; time: { created: number } } }>;
  };
  /** Conversations that ran without the ledger: their Revert is refused with
   * `mutation_history_unavailable`, and `recover` refuses while an adoption
   * record a v1 release wrote is unfinished. */
  legacy?: boolean;
  executions: {
    isConfined(input: { directory: string }): Promise<boolean>;
    cancelAndWait(input: MutationTerminationRequest): Promise<MutationTerminationReceipt>;
  };
  onDiagnostic?(event: { event: 'session_revert'; transactionID: string; sessionID?: string; messageID?: string; phase: string; code?: string; errorID?: string }): void | Promise<void>;
}): SessionRevertCoordinator;
