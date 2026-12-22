/** Failed drain preserves partial content and uses assistant info.error. */
export type CursorStreamPartialCode = 'CURSOR_STREAM_DRAIN_TIMEOUT' | 'CURSOR_STREAM_QUEUE_OVERFLOW' | 'CURSOR_STREAM_DRAIN_FAILED' | 'CURSOR_STREAM_FINAL_TIMEOUT' | 'CURSOR_STREAM_STALE_GENERATION' | 'CURSOR_STREAM_FINAL_ASSOCIATION_INVALID';
export type CursorStreamPartialError = { name: 'CursorStreamPartialError'; message: `Cursor stream incomplete (${CursorStreamPartialCode}).` };

/** Consumption across an SDK run; reasoning is already included in output. */
export type CursorTokenUsage = {
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  totalTokens: number;
  reasoningTokens?: number;
};
/** Additive assistant info.cursorUsage and cursor.usage journal metadata.
 * A snapshot can be partial; reported does not mean settled billing.
 * Message.tokens retains the last reported SDK turn measurement. */
export type CursorRunUsageObservation = {
  schemaVersion: 1;
  scope: 'run';
  source: 'sdk-run-result' | 'sdk-run-snapshot';
  availability: 'reported' | 'unavailable';
  agentID: string;
  runID: string;
  requestID: string;
  status: 'running' | 'finished' | 'error' | 'cancelled' | 'unknown';
  model: CursorSdkModelSelection | null;
  tokens: CursorTokenUsage | null;
};

export type CursorRuntimeStatus = {
  providerId: string;
  bridge: { kind: 'cursor-sdk' };
  capabilities: Readonly<{ supported: true; code: null } | { supported: false; code: 'cursor_platform_unsupported' }>;
  sdkAuthConfigured: boolean;
  authSource?: 'native-credential';
  authObservation?: 'unknown';
  usageAuthConfigured: boolean;
  ripgrepConfigured?: boolean;
  ripgrepSource?: 'explicit' | 'electron-resources' | 'package' | 'path' | 'unsupported' | 'missing';
  ripgrepUsable?: boolean;
  ripgrepResolvedSource?: 'explicit' | 'electron-resources' | 'package' | 'path' | 'unsupported' | 'missing';
  ripgrepConfigureSupported?: boolean;
  workerMode?: 'direct' | 'node-worker' | 'persistent-node-worker';
  workerReady?: boolean;
  workerRestarts?: number;
  activeRuns: number;
  modelsSource: 'sdk' | 'fallback' | 'unavailable';
  modelCount?: number;
  modelsRefreshing?: boolean;
  lastModelRefreshStartedAt?: number | null;
  lastModelRefreshCompletedAt?: number | null;
  lastModelRefreshDurationMs?: number | null;
  lastModelRefreshReason?: string | null;
  lastModelRefreshTimedOut?: boolean;
  lastModelRefreshError?: string | null;
  lastWorkerTiming?: {
    sessionID?: string;
    messageID?: string | null;
    runtime?: 'node-worker' | 'persistent-node-worker';
    spawnedAt?: number;
    firstEventAt?: number | null;
    startupDurationMs?: number | null;
    exitAt?: number | null;
    exitCode?: number | null;
    signal?: string | null;
  } | null;
  lastError?: string | null;
  lastCancellation?: {
    sessionID: string;
    assistantMessageID: string;
    source: 'user_abort' | 'model_boundary' | 'provider_or_runtime';
    finalStatus: string;
    at: number;
  } | null;
  lastPostTaskEmptyFinish?: {
    sessionID: string;
    assistantMessageID: string;
    at: number;
  } | null;
};

export type CursorModelCapabilities = {
  attachment: boolean;
  input: {
    text: boolean;
    audio: boolean;
    image: boolean;
    video: boolean;
    pdf: boolean;
  };
  output: {
    text: boolean;
    audio: boolean;
    image: boolean;
    video: boolean;
    pdf: boolean;
  };
};

export type CursorModelRecord = {
  id: string;
  name: string;
  description?: string;
  limit?: {
    context?: number;
  };
  options?: {
    cursorSdkModel?: {
      id: string;
      params?: Array<{ id: string; value: string }>;
    };
  };
  variants?: Record<string, {
    limit?: {
      context?: number;
    };
    cursorSdkModel?: {
      id: string;
      params?: Array<{ id: string; value: string }>;
    };
  }>;
  capabilities: CursorModelCapabilities;
};

export type CursorSdkModelSelection = {
  id: string;
  params?: Array<{ id: string; value: string }>;
};

export type CursorSdkAgentDefinition = {
  description: string;
  prompt: string;
  model?: CursorSdkModelSelection | 'inherit';
};

export type CursorSdkAgentDefinitions = Record<string, CursorSdkAgentDefinition>;

export type CursorQuestionRequest = {
  id: string;
  sessionID: string;
  questions: Array<{
    header: string;
    question: string;
    options: Array<{ label: string; description: string }>;
    multiple?: boolean;
  }>;
  tool?: {
    messageID: string;
    callID: string;
  };
};

export type CursorSdkRuntime = {
  reconcileSessionChanges(scope: { sessionID: string; directory: string }): Promise<{ pending: boolean; reasons: string[] }>;
  getRuntimeStatus(): CursorRuntimeStatus;
  verifyConnection(scope?:{directory?:string}): Promise<CursorRuntimeStatus & { ok: boolean; configured: boolean }>;
  prewarm(): Promise<CursorRuntimeStatus & { ok: boolean; configured: boolean }>;
  prewarmSession(input: {
    sessionID: string;
    directory?: string | null;
    modelID?: string | null;
    variant?: string | null;
    agent?: string | null;
    messageID?: string | null;
  }): Promise<{ ok: boolean; agentID?: string; cacheHit?: boolean; error?: string }>;
  getVirtualProvider(scope?: {directory?:string}): Promise<{ id: string; name: string; models: Record<string, CursorModelRecord> }>;
  getCachedVirtualProvider(): { id: string; name: string; models: Record<string, CursorModelRecord> };
  getDeclaredVirtualProvider(): { id: string; name: string; models: Record<string, CursorModelRecord> };
  refreshVirtualProvider(options?: { force?: boolean; reason?: string; timeoutMs?: number; directory?:string; signal?:AbortSignal }): Promise<{ id: string; name: string; models: Record<string, CursorModelRecord> }>;
  validateModelSelection(input: { directory?: string; modelID: string; variant?: string | null; signal?: AbortSignal; onFailure?: (failure: { reason: string }) => void }): Promise<boolean | null>;
  generateText(input: { titleHelper?: boolean; helperAgent?:'devryan-title'|'devryan-commit'|'devryan-pr'|'devryan-branch'; selectionMode?:'configured'|'active'; selectionRevision?:string; text: string; directory: string; sessionID?: string; modelID: string; variant?: string; signal?: AbortSignal; timeoutMs?: number }): Promise<string | null>;
  generateTitle(input: {
    text: string;
    directory?: string | null;
    sessionID?: string | null;
  }): Promise<string | null>;
  handlePromptAsync(input: {
    sessionID: string;
    body: Record<string, unknown>;
    directory?: string | null;
  }): Promise<{ handled: boolean; status?: number; body?: Record<string, unknown> }>;
  getSessionStatus(): Record<string, { type: string }>;
  listPendingQuestions(options?: { directory?: string | null }): CursorQuestionRequest[];
  replyToQuestion(requestID: string, answers: string[][]): Promise<boolean>;
  rejectQuestion(requestID: string): Promise<boolean>;
  abortSession(sessionID: string): Promise<boolean>;
  abortAndWait(sessionID: string): Promise<{ terminated: true; sessions: string[] }>;
  getSessionMessages(sessionID: string): Promise<Array<{ info: Record<string, unknown>; parts: Record<string, unknown>[] }>>;
  deleteSessionState(sessionID: string): Promise<boolean>;
  dispose(): Promise<void>;
};

export type CursorAbortOutcome = Readonly<{ sessionID: string; terminated: boolean; transcriptPersisted: boolean }>;
/** Reads constructor-owned physical settlement evidence from an abort failure. */
export function readCursorAbortOutcome(error: unknown): CursorAbortOutcome | null;

export type WorkspaceDiffFile = {
  relativePath: string;
  filePath: string;
  additions: number;
  deletions: number;
  patch: string;
};

export function filterWorkspaceDiffFilesAgainstBaseline(baselineDiff: string, currentDiff: string): WorkspaceDiffFile[];
export const MAX_UNTRACKED_FILE_BYTES: number;
export function resetUntrackedDiffCacheForTests(): void;
export function defaultGetWorkspaceDiff(directory: string, env?: NodeJS.ProcessEnv): Promise<string>;

export const CURSOR_PROVIDER_ID: 'cursor-acp';
export function getCursorSdkApiKey(options?: { env?: Record<string, unknown>; readAuth?: () => CursorAuthFile }): string | null;
export function isCursorUsageAuthConfigured(auth: CursorAuthFile): boolean;
export function saveCursorSdkAuth(options: {
  readAuth: () => CursorAuthFile;
  writeAuth: (auth: CursorAuthFile) => void;
  key: string;
  type?: string;
}): void;
export function clearCursorSdkAuth(options: {
  readAuth: () => CursorAuthFile;
  writeAuth: (auth: CursorAuthFile) => void;
}): boolean;
export function resolveCursorSdkWorkerRuntimeConfig(options?: {
  env?: Record<string, unknown>;
  hasInjectedLoadSdk?: boolean;
  isBunRuntime?: boolean;
  isElectronRuntime?: boolean;
  execPath?: string;
  resourcesPath?: string;
  nodeBinaryEnv?: string;
  requestedNodeBinary?: string;
  requestedUseNodeWorkerForPrompts?: boolean;
  requestedWorkerCwd?: string;
  requestedWorkerEnv?: Record<string, unknown>;
  workerPath?: string;
  ripgrepPath?: string;
}): {
  useNodeWorkerForPrompts: boolean;
  nodeBinary: string;
  workerCwd: string;
  workerEnv: Record<string, string>;
};
export interface CursorPresentationProgress {
  provider: 'cursor'; ownerID: string; sessionID: string; generation: string; sequence: number;
  objectiveID: string; assistantID: string; stepID: null; attemptID: null;
  phase: 'finalizing' | 'cleared'; progress: number;
}
export function createCursorSdkRuntime(options: Record<string, unknown> & {
  /** What each worker process, and so the agent's commands, and the Git that compares the workspace sees of the host's environment; the host's own by default. */
  getWorkerEnvironment?: () => NodeJS.ProcessEnv;
  /** Trusted presentation observer only; cannot grant execution authority. */
  onPresentationProgress?: (input: CursorPresentationProgress) => void;
  onPresentationOwnerRetired?: (ownerID: string) => void;
  /** Constructor-only host identity; defaults to the actual process. */
  platform?: NodeJS.Platform;
  arch?: string;
  /** Native hosts resolve the current selected key for each operation. No
   * compatibility auth or environment fallback runs when this is supplied. */
  resolveApiKey?: (input:
    | { kind: 'prompt'; sessionID: string; directory: string; userMessageID: string;
      assistantMessageID: string; agent: string; modelID: string; variant?: string }
    | { kind: 'title'; directory?: string | null; sessionID?: string | null }
    | { kind: 'catalog' | 'verify'; directory?:string }
    | { kind: 'prewarm'; directory?: string; sessionID?: string }
  ) => Promise<string | null>;
  ownedReadOnly?: <A>(input:{kind:'title'|'text'|'catalog'|'verify';directory?:string;sessionID?:string;signal?:AbortSignal;modelID?:string;variant?:string;helperAgent?:'devryan-title'|'devryan-commit'|'devryan-pr'|'devryan-branch';selectionMode?:'configured'|'active';selectionRevision?:string},action:()=>Promise<A>)=>Promise<A>;
  nativeWarming?: false;
  recordDiagnostic?: (entry: { type: 'lifecycle'; event: 'cursor_catalog'; directory?: string;
    payload: { phase: 'key_resolved' | 'worker_started' | 'worker_result' | 'settled'; startedAt: number; elapsedMs: number;
      outcome?: 'completed' | 'cancelled' | 'timeout' | 'failed' } }
    | { type: 'lifecycle'; event: 'cursor_persistence'; sessionID: string; directory: string;
      payload: { phase: 'failed' | 'sdk_queued' | 'sdk_started' | 'sdk_owner_started' | 'sdk_owner_returned' | 'sdk_stored' | 'sdk_settled' | 'sdk_failed';
        userMessageID: string; assistantMessageID: string; startedAt?: number; elapsedMs?: number; reason?: string } }) => void;
  /** Retain the admitted caller through actual execution and persistence settlement. */
  ownedPrompt?: (input: { sessionID: string; directory: string; userMessageID: string;
    assistantMessageID: string; agent: string; modelID: string; variant?: string;
    modelSelection: CursorSdkModelSelection }) => Promise<{
      readonly readOnly?: boolean;
      run<A>(action: () => Promise<A>): Promise<A>; close(): Promise<void>;
    }>;
  onTitleUsageObservation?: (input: {
    sessionID: string | null; directory: string; observation: CursorRunUsageObservation;
  }) => void;
  onUsageObservation?: (input: {
    sessionID: string; messageID: string; userMessageID: string; directory: string;
    observation: CursorRunUsageObservation;
  }) => void;
  onSessionChangeExecution?: (input: {
    directory: string; sessionID: string; messageID?: string; userMessageID?: string;
    phase: 'tool' | 'stream-gap' | 'run-settled' | 'interrupted'; callID?: string; parentCallID?: string;
    tool?: string; state?: 'running' | 'completed' | 'error' | 'cancelled'; path?: string;
    metadata?: { diff?: string }; createdAt?: number; captureFailed?: boolean;
  }) => Promise<{ acknowledged: true }>;
  ripgrepPath?: string;
  resolveAgentPrompt?: (input: { agent?: string; directory?: string | null }) => Promise<string> | string;
  resolveAgentDefinitions?: (input: {
    agent?: string;
    selectedAgent?: string;
    directory?: string | null;
    modelID?: string;
    modelSelection?: CursorSdkModelSelection | null;
    resolveModelSelection?: (input: {
      modelID?: string | null;
      variant?: string | null;
    }) => Promise<CursorSdkModelSelection | null | undefined> | CursorSdkModelSelection | null | undefined;
  }) => Promise<CursorSdkAgentDefinitions | null | undefined> | CursorSdkAgentDefinitions | null | undefined;
}): CursorSdkRuntime;
export type CursorAuthFile = Record<string, Record<string, unknown>>;
