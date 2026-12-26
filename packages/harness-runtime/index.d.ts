export type * from './lib/session-mutation-host.js';
export { NATIVE_LEDGER_SETTINGS, createNativeLedgerOwnerFor, createSessionMutationHost } from './lib/session-mutation-host.js';
export type { NativeLedgerOwner } from './lib/session-mutation-host.js';
export * from './lib/session-revert-coordinator.js';

export interface HarnessPaths {
  harnessDir: string;
  commandDeadlineDir: string;
  worktreeOpsDir: string;
  journalDir: string;
  evidenceDir: string;
}

export function createHarnessPaths(options: { rootDir: string }): HarnessPaths;

export interface CommandDeadlineFingerprint {
  sessionID: string;
  messageID: string;
  partID: string;
  callID: string;
  tool: 'bash' | 'shell';
}

export interface CommandDeadlineRecord {
  version: 2;
  fingerprint: CommandDeadlineFingerprint;
  directory: string;
  /** `registered`: from the execution owner; `observed`: from parts; `legacy`: a version 1 record. */
  source: 'registered' | 'observed' | 'legacy';
  /** `candidate`: a streaming call, never cancelled and never persisted. */
  phase: 'candidate' | 'active' | 'recovering' | 'unresolved';
  startedAt: number;
  /** Start plus the effective timeout; the watchdog fires at `deadlineAt + grace`. */
  deadlineAt: number;
  requestedTimeoutMs: number | null;
  effectiveTimeoutMs: number | null;
  abortRequestedAt: number | null;
  nextCheckAt: number | null;
  checks: number;
}

export interface CommandDeadlineTiming {
  source: CommandDeadlineRecord['source'];
  startedAt: number;
  deadlineAt?: number;
  watchdogAt?: number;
  effectiveTimeoutMs?: number;
  requestedTimeoutMs?: number;
  graceMs: number;
  elapsedMs?: number;
}

export interface CommandDeadlineRecoveryStatus {
  activeCount: number;
  candidateCount: number;
  recoveredCount: number;
  unresolvedCount: number;
  lastOutcome: 'recovered' | 'cleared' | 'unresolved' | null;
  lastError: string | null;
  updatedAt: number | null;
}

export const DEFAULT_COMMAND_TIMEOUT_MS: 240000;
export const MAX_COMMAND_TIMEOUT_MS: 3600000;
export const COMMAND_DEADLINE_GRACE_MS: 30000;
export const COMMAND_ABORT_CONFIRMATION_MS: 10000;
export const COMMAND_DISCOVERY_DELAY_MS: 5000;
export const COMMAND_DISCOVERY_MAX_DELAY_MS: 60000;
export const COMMAND_CANDIDATE_MAX_AGE_MS: 1800000;
export const COMMAND_PUBLISHING_RECHECK_MS: 30000;

export function normalizeCommandTimeout(value: unknown): number;
export function validateCommandDeadlineRecord(value: unknown): CommandDeadlineRecord;

export interface CommandDeadlineRegistration {
  fingerprint: CommandDeadlineFingerprint;
  directory: string;
  startedAt: number;
  requestedTimeoutMs?: number | null;
  /** The timeout the native shell enforces; 0 or absent (a background job) is not watched. */
  effectiveTimeoutMs?: number | null;
}

export interface CommandDeadlineController {
  initialize(): Promise<void>;
  observe(payload: unknown, directory?: string | null): Promise<boolean>;
  register(input: CommandDeadlineRegistration): Promise<boolean>;
  reconcile(): Promise<void>;
  getStatus(): CommandDeadlineRecoveryStatus;
  drain(): Promise<void>;
}

export function createCommandDeadlineController(options: {
  store: RecordStore<CommandDeadlineRecord>;
  fetchMessage(input: CommandDeadlineFingerprint & { directory: string }): Promise<unknown>;
  abortSession(input: { sessionID: string; directory: string }): Promise<unknown>;
  publishPart?(input: { record: CommandDeadlineRecord; part: unknown }): unknown;
  /** `true`: terminated; `'publishing'`: already exited and still publishing (re-checked, never aborted). */
  cancelCommand?(input: { directory: string; fingerprint: CommandDeadlineFingerprint; reason: 'command_deadline_exceeded';
    timing: CommandDeadlineTiming }): Promise<boolean | 'publishing'>;
  listActiveSessions?(input: { directory: string }): Promise<Array<string | { sessionID?: string; sessionId?: string }>>;
  restartManagedRuntime?(input: { sessionID: string; directory: string }): Promise<unknown>;
  isExternalRuntime?(): boolean | Promise<boolean>;
  recordIncident?(incident: Record<string, unknown>): unknown;
  sanitizeError?(error: string): string;
  now?: () => number;
  setTimeout?: typeof setTimeout;
  clearTimeout?: typeof clearTimeout;
  wait?: (milliseconds: number) => Promise<void>;
  graceMs?: number;
  confirmationMs?: number;
  confirmationPollMs?: number;
  discoveryDelayMs?: number;
  discoveryMaxDelayMs?: number;
  candidateMaxAgeMs?: number;
  publishingRecheckMs?: number;
}): CommandDeadlineController;

export interface PromptAdmissionBlock {
  name: string;
  code: string;
  error: string;
  retryAfterSeconds: number;
}

export interface PromptAdmissionController {
  markReady(): void;
  beginDrain(): void;
  acquireHold(
    name: string,
    block?: Partial<Omit<PromptAdmissionBlock, 'name'>>,
  ): () => boolean;
  isReady(): boolean;
  isAccepting(): boolean;
  getBlock(): PromptAdmissionBlock | null;
}

export function createPromptAdmissionController(): PromptAdmissionController;

export function cleanupStaleAtomicFiles(
  filePath: string,
  options?: { staleAfterMs?: number; now?: () => number; fs?: unknown },
): Promise<number>;

export function writeFileAtomic(
  filePath: string,
  data: string | Uint8Array,
  options?: {
    mode?: number;
    directoryMode?: number;
    encoding?: BufferEncoding;
    staleTmpAgeMs?: number;
    now?: () => number;
    randomId?: () => string;
    fs?: unknown;
    onProgress?(input: { phase: string; state: 'started' | 'completed' }): void;
  },
): Promise<void>;

export function writeFileAtomicSync(
  filePath: string,
  data: string | Uint8Array,
  options?: {
    mode?: number;
    encoding?: BufferEncoding;
    now?: () => number;
    randomId?: () => string;
    fs?: unknown;
  },
): void;

export function withCrossProcessFileLock<T>(
  lockPath: string,
  callback: (ownershipSignal?: AbortSignal) => Promise<T> | T,
  options?: {
    timeoutMs?: number;
    retryMs?: number;
    malformedStaleMs?: number;
    now?: () => number;
    wait?: (milliseconds: number) => Promise<void>;
    randomToken?: () => string;
    isProcessAlive?: (pid: number) => boolean;
    signal?: AbortSignal;
    fs?: unknown;
  },
): Promise<T>;

export function readJsonGuarded<T = unknown>(
  filePath: string,
  options?: {
    maxBytes?: number;
    validate?: (value: unknown) => T;
    quarantineDir?: string;
    onQuarantine?: (input: { filePath: string; quarantinedPath: string; error: unknown }) => void;
    now?: () => number;
    randomId?: () => string;
    fs?: unknown;
  },
): Promise<T | null>;

export interface RecordStore<TRecord> {
  directory: string;
  initialize(): Promise<void>;
  readRecord(key: string): Promise<TRecord | null>;
  writeRecord(key: string, record: TRecord): Promise<TRecord>;
  deleteRecord(key: string): Promise<void>;
  listRecords(): Promise<Array<{ key: string; record: TRecord }>>;
  reconcile(
    reconciler: (record: TRecord, key: string) => Promise<TRecord | null | undefined> | TRecord | null | undefined,
  ): Promise<Array<{ key: string; action: string; record?: TRecord }>>;
  drain(): Promise<void>;
  getDiagnostics(): {
    directory: string;
    initialized: boolean;
    pendingWrites: number;
    quarantineCount: number;
  };
}

export function createRecordStore<TRecord>(options: {
  directory: string;
  version?: number;
  validateRecord?: (record: unknown, key: string) => TRecord;
  maxReadBytes?: number;
  logger?: Pick<Console, 'warn'>;
  fs?: unknown;
}): RecordStore<TRecord>;

export type TurnLifecycleEventType =
  | 'turn_started'
  | 'assistant_message_started'
  | 'tool_completed'
  | 'turn_completed'
  | 'turn_aborted'
  | 'turn_failed'
  | 'session_idle';

export interface TurnLifecycleEvent {
  type: TurnLifecycleEventType;
  turnID: string | null;
  sessionID: string | null;
  userMessageID: string | null;
  assistantMessageID: string | null;
  directory: string | null;
  at: number;
  [key: string]: unknown;
}

export interface LifecycleTracker {
  processEvent(payload: unknown): void;
  recordPromptAccepted(input: {
    sessionID?: string;
    sessionId?: string;
    messageID?: string;
    messageId?: string;
    directory?: string;
  }): unknown;
  /** Settles the active turn as `aborted` (reason `abort_requested`) at its idle. */
  recordAbortRequested(input: { sessionID?: string; sessionId?: string }): boolean;
  withdrawAbortRequest(input: { sessionID?: string; sessionId?: string }): void;
  /** Settles the active turn as `failed` (reason `runtime_exit`) at its idle. */
  recordRuntimeInterrupted(input: { sessionID?: string; sessionId?: string }): boolean;
  subscribe(listener: (event: TurnLifecycleEvent) => void): () => void;
  getActiveTurn(sessionID: string): Record<string, unknown> | null;
}

export function createLifecycleTracker(options?: {
  clock?: () => number;
  onTurnEvent?: (event: TurnLifecycleEvent) => void;
  maxRetainedTurns?: number;
  maxCompletedTools?: number;
}): LifecycleTracker;

export interface PostCheckoutHookResult {
  presence: boolean;
  exitStatus: number;
  durationMs: number;
}

export interface PostCheckoutHookRunner {
  run(directory: string): Promise<PostCheckoutHookResult>;
}

export function createPostCheckoutHookRunner(options?: {
  gitBinary?: string;
  getGitBinary?: () => string;
  getEnv?: (directory: string) => Promise<NodeJS.ProcessEnv> | NodeJS.ProcessEnv;
  hookTimeoutMs?: number;
  commandTimeoutMs?: number;
  maxOutputBytes?: number;
  maxFailureExcerptBytes?: number;
  now?: () => number;
}): PostCheckoutHookRunner;

export type WorktreeBootstrapStage =
  | 'prepare_remote'
  | 'create_worktree'
  | 'sync_project_metadata'
  | 'populate_worktree'
  | 'run_post_checkout_hook'
  | 'configure_upstream'
  | 'run_project_setup'
  | 'run_requested_setup'
  | 'complete';

export type WorktreeBootstrapStatus =
  | 'queued'
  | 'running'
  | 'ready'
  | 'ready_with_warnings'
  | 'failed'
  | 'needs_attention'
  | 'removed'
  | 'not_applicable';

export interface WorktreeBootstrapReceipt {
  version: 3;
  ownerId: string;
  operationId: string | null;
  idempotencyKey: string | null;
  fingerprint: string | null;
  directory: string;
  stage: WorktreeBootstrapStage;
  status: WorktreeBootstrapStatus;
  stages: Partial<Record<WorktreeBootstrapStage, {
    status: 'queued' | 'running' | 'completed' | 'warning' | 'failed' | 'needs_attention' | 'skipped';
    startedAt: number | null;
    finishedAt: number | null;
    error: string | null;
    output?: unknown;
  }>>;
  attempt: number;
  tombstone: boolean;
  supersededAt?: number | null;
  warnings: Array<{ stage: WorktreeBootstrapStage; message: string; at: number }>;
  error: string | null;
  metadata: Record<string, unknown>;
  result: Record<string, unknown> | null;
  createdAt: number | null;
  updatedAt: number;
}

export function validateWorktreeBootstrapReceipt(value: unknown): WorktreeBootstrapReceipt;

export interface WorktreeBootstrapRuntime {
  initialize(): Promise<void>;
  beginOperation(input: {
    idempotencyKey?: string;
    fingerprint?: string;
    request?: unknown;
    operationId?: string;
    directory: string;
    ownerId?: string;
    metadata?: Record<string, unknown>;
    result?: Record<string, unknown>;
    supersedeTerminal?: boolean;
  }): Promise<{ receipt: WorktreeBootstrapReceipt; replay: boolean }>;
  executeStage(
    operationId: string,
    stage: WorktreeBootstrapStage,
    effect?: (receipt: WorktreeBootstrapReceipt) => Promise<unknown> | unknown,
    options?: { skip?: boolean; failure?: 'warning' | 'failed' | 'needs_attention' },
  ): Promise<WorktreeBootstrapReceipt>;
  updateMetadata(operationId: string, patch: Record<string, unknown>): Promise<WorktreeBootstrapReceipt>;
  setResult(operationId: string, result: Record<string, unknown>): Promise<WorktreeBootstrapReceipt>;
  queue(operationId: string): Promise<WorktreeBootstrapReceipt>;
  complete(operationId: string): Promise<WorktreeBootstrapReceipt>;
  retry(operationId: string): Promise<WorktreeBootstrapReceipt>;
  fail(
    operationId: string,
    error: unknown,
    status?: 'failed' | 'needs_attention',
  ): Promise<WorktreeBootstrapReceipt>;
  markRemoved(directory: string): Promise<WorktreeBootstrapReceipt | null>;
  runDirectoryMaintenance<Result>(directory: string, effect: () => Promise<Result> | Result): Promise<Result>;
  getReceipt(operationId: string): Promise<WorktreeBootstrapReceipt>;
  getByIdempotency(idempotencyKey: string): Promise<WorktreeBootstrapReceipt | null>;
  getByDirectory(directory: string): Promise<WorktreeBootstrapReceipt>;
  listActive(): Promise<WorktreeBootstrapReceipt[]>;
  reconcileOnStartup(): Promise<string[]>;
  prune(): Promise<number>;
  drain(): Promise<void>;
  fingerprint(value: unknown): string;
}

/** The owner of a record from version 1, which did not say. */
export const UNKNOWN_WORKTREE_OWNER: string;

export function createWorktreeBootstrapRuntime(options: {
  store: RecordStore<WorktreeBootstrapReceipt>;
  effects?: Partial<Record<WorktreeBootstrapStage, (receipt: WorktreeBootstrapReceipt) => Promise<unknown> | unknown>> & {
    now?: () => number;
    worktreeExists?: (directory: string) => Promise<boolean> | boolean;
  };
  retentionMs?: number;
  maxOperations?: number;
  onTransition?: (receipt: WorktreeBootstrapReceipt) => void;
}): WorktreeBootstrapRuntime;

export interface DiagnosticSanitizer {
  sanitizeRecord(record: unknown): Record<string, unknown>;
  sanitizeText(value: string): string;
  sanitizeContextText(value: string): string;
  sanitizeExportValue(value: unknown): unknown;
  addKnownSecret(value: string): void;
  addPathMapping(path: string, placeholder: string): void;
  addWorktreeRoot(path: string): void;
  recordFailure(): void;
  getReport(): Record<string, unknown>;
}

export function createDiagnosticSanitizer(options?: {
  knownSecrets?: string[];
  homeDir?: string;
  dataDir?: string;
  worktreeRoots?: string[];
  pathMappings?: Array<{ path: string; placeholder: string }>;
}): DiagnosticSanitizer;

export interface DiagnosticsStatus {
  enabled: true;
  directory: string;
  diskBytes: number;
  maxBytes: number;
  segmentCount: number;
  sessionCount: number;
  queuedRecords: number;
  writtenRecords: number;
  gapRecords: number;
  lastError: string | null;
  commandDeadlineRecovery?: CommandDeadlineRecoveryStatus | null;
}

export interface JournalSessionManifest {
  version: 1;
  sessionID: string | null;
  parentID: string | null;
  title: string | null;
  directory: string | null;
  runtime: string;
  firstAt: number;
  lastAt: number;
  recordCounts: Record<string, number>;
  eventCounts: Record<string, number>;
  errorCount: number;
  gapCount: number;
  trimmedDeltas: number;
  coalescedParts: number;
  coalescedSessionUpdates: number;
  models: string[];
  chunkCount: number;
  bytes: number;
  rebuilt: boolean;
}

export interface DiagnosticJournal {
  initialize(): Promise<void>;
  enqueue(record: unknown): boolean;
  flush(options?: { rotate?: boolean }): Promise<void>;
  close(): Promise<void>;
  drain(options?: { rotate?: boolean }): Promise<void>;
  prune(): Promise<void>;
  listSegmentPaths(): Promise<string[]>;
  iterateRecords(options?: { segmentPaths?: string[] }): AsyncIterable<Record<string, unknown>>;
  readRecords(): Promise<Record<string, unknown>[]>;
  readBlob(relativePath: string): Promise<string>;
  listSessionManifests(): Promise<JournalSessionManifest[]>;
  getStatus(): Promise<DiagnosticsStatus>;
  clear(options?: { since?: number }): Promise<DiagnosticsStatus>;
}

export function createDiagnosticJournal(options: {
  directory: string;
  sanitizer: DiagnosticSanitizer;
  runtime?: string;
  maxQueue?: number;
  maxSegmentBytes?: number;
  maxBytes?: number;
  maxAgeMs?: number;
  blobThresholdBytes?: number;
  maxOpenWriters?: number;
  trim?: boolean;
  trimDebounceMs?: number;
  trimMaxEntries?: number;
  trimMaxBytes?: number;
  now?: () => number;
  fs?: unknown;
  createReadStream?: (path: string, options?: unknown) => NodeJS.ReadableStream;
}): DiagnosticJournal;

export function resolveRecordSessionID(record: unknown): string;

export function resolveSessionRelation(record: unknown): {
  sessionID: string;
  parentID: string;
} | null;

export interface JournalTrimStats {
  trimmedDeltas: number;
  coalescedParts: number;
  coalescedSessionUpdates: number;
  coalescedRuntimeSyncs: number;
  coalescedDiagnostics: number;
  trimmedHeartbeats: number;
}

export function createJournalTrimmer(options?: {
  now?: () => number;
  /** One `server.heartbeat` is kept per interval (default 5 minutes). */ heartbeatIntervalMs?: number;
  onFlush?: (records: Record<string, unknown>[]) => void;
  debounceMs?: number;
  maxEntries?: number;
  maxBytes?: number;
}): {
  admit(record: Record<string, unknown>): Record<string, unknown>[];
  flushAll(): Record<string, unknown>[];
  flushSession(sessionID: string): Record<string, unknown>[];
  stats(): Record<string, JournalTrimStats>;
  reset(): void;
};

export interface DiagnosticsExportScope {
  scope: 'runtime' | 'task';
  sessionID?: string;
  directory?: string;
}

export interface UsageMetric { known: number; unknown: number; total: number | null }
export interface UsageSummary {
  observations: number;
  tokens: Record<keyof import('../shared-runtime/lib/usage-observation.js').UsageTokens, UsageMetric>;
  cacheReadTokenRatio: number | null; requestHitRate: number | null;
  ratioCoverage: { known: number; unknown: number };
  requests: { observed: number; knownCacheUsage: number; hits: number; unknownCacheUsage: number };
  responseModelCoverage: number; modelMismatches: number; costs: Record<string, UsageMetric>;
  requestDurationMs: UsageMetric; timeToFirstTokenMs: UsageMetric; interRequestGapMs: UsageMetric; observedSpanMs: number | null;
}
export interface UsageCohorts { all: UsageSummary; byPurpose: Record<string, UsageSummary>; byUse: Record<string, UsageSummary>; helpers: UsageSummary; helperInputShare: number | null }
export interface UsageContinuity {
  compared: number; unknown: number; breaks: number; breaksWithinWarmGap: number; lostPrefixTokensWithinWarmGap: number;
  explicitStreams: number; implicitStreams: number;
}
export interface UsageReportV1 {
  version: 1; source: 'retained-journal'; incomplete: boolean;
  coverage: { retained: number; omitted: number; omittedRoots: number; journalGaps: number; duplicates: number; cumulativeGaps: number; conflicts: number; unsettled: number; attributionConflicts: number };
  roots: Array<{ rootSessionID: string; runtime: UsageCohorts; provider: UsageCohorts;
    continuity: { runtime: UsageContinuity; provider: UsageContinuity }; observedTaskSpanMs: number | null; routes: Array<{ identity: Array<string | null>; bySource: Record<string, UsageSummary> }> }>;
  limitations: string[]; observations: import('../shared-runtime/lib/usage-observation.js').UsageObservationV1[];
}
export function createUsageCollector(options?: { maxObservations?: number; maxBytes?: number }): { add(record: unknown): void; finish(): UsageReportV1 };

export interface HarnessTraceMeasurement {
  observed: number;
  unknown: number;
  total: number | null;
}

export interface HarnessTraceRoot {
  rootSessionId: string;
  measurements: Record<string, HarnessTraceMeasurement>;
  retrievedPages: number;
  projections: Array<{ beforeBytes: number | null; projectedBytes: number | null; dynamicBytes: number | null }>;
  objectiveDurations: Array<{ anchorID: string; state: string | null; durationMs: number | null }>;
  totalObjectiveCriticalPathMs: number | null;
  wireFirstResponseMs: null;
  costProvenance: 'native-runtime-reported' | 'unavailable';
}

export interface HarnessChromeTrace {
  traceEvents: Array<{
    ph: 'M' | 'X' | 'I' | 's' | 'f';
    name: string;
    pid: number;
    tid: number;
    cat?: string;
    ts?: number;
    dur?: number;
    id?: string;
    s?: 't';
    bp?: 'e';
    args?: Record<string, string | number | null>;
  }>;
  displayTimeUnit: 'ms';
  metadata: {
    schemaVersion: 1;
    product: 'DevRyan';
    source: 'retained-journal';
    sourceRecords: number;
    omittedRecords: number;
    omittedEvents: number;
    incomplete: boolean;
    measurementScope: string;
    roots: HarnessTraceRoot[];
  };
}

export function createHarnessTraceCollector(options?: { maxEvents?: number; maxBytes?: number }): {
  add(record: Record<string, unknown>): void;
  finish(): HarnessChromeTrace;
};

export interface DiagnosticsExportBundle {
  fileName: string;
  manifest: Record<string, unknown>;
  redactionReport: Record<string, unknown>;
  files: Array<{
    name: string;
    data?: string;
    openStream?: () => NodeJS.ReadableStream;
  }>;
}

export function createDiagnosticsExport(options: {
  journal: DiagnosticJournal;
  sanitizer?: DiagnosticSanitizer;
  scope: DiagnosticsExportScope;
  receipts?: WorktreeBootstrapReceipt[];
  evidence?: EvidenceRecord[];
  now?: () => number;
}): Promise<DiagnosticsExportBundle>;

export function writeDiagnosticsZip(
  bundle: DiagnosticsExportBundle,
  options: {
    createArchive: () => {
      addBuffer(data: Buffer, name: string, options?: unknown): void;
      addReadStream(stream: NodeJS.ReadableStream, name: string, options?: unknown): void;
      end(): void;
    };
  },
): Promise<unknown>;

export interface EvidenceCapture {
  phase: 'before' | 'after';
  directory: string;
  ref: string;
  commit: string;
  tree: string;
  head: string | null;
  parent: string | null;
  contended: boolean;
  reusedTree?: boolean;
  createdAt: number;
}

export interface EvidenceGitRuntime {
  captureBefore(input: {
    directory: string;
    sessionID: string;
    turnID: string;
    signal?: AbortSignal;
  }): Promise<EvidenceCapture>;
  captureAfter(input: {
    directory: string;
    sessionID: string;
    turnID: string;
    beforeCommit: string;
    beforeTree?: string;
    beforeHead?: string | null;
    signal?: AbortSignal;
  }): Promise<EvidenceCapture>;
  diffSummary(input: {
    directory: string;
    beforeCommit: string;
    afterCommit: string;
    signal?: AbortSignal;
  }): Promise<string>;
  diffFile(input: {
    directory: string;
    beforeCommit: string;
    afterCommit: string;
    file: string;
    beforeFile?: string;
    signal?: AbortSignal;
  }): Promise<string>;
  fileMetadata(input: {
    directory: string;
    beforeCommit: string;
    afterCommit: string;
    file: string;
    beforeFile?: string;
    signal?: AbortSignal;
  }): Promise<{
    size: number;
    beforeSize: number | null;
    afterSize: number | null;
    sha256: string;
    gitBlob: string;
    source: 'before' | 'after';
  }>;
  deleteRef(input: { directory: string; ref: string; signal?: AbortSignal }): Promise<void>;
}

/** Flags for every diff, log or show of a Git command that only reads. */
export const GIT_READ_DIFF_FLAGS: readonly string[];
/** Arguments that list the hooks defined in configuration, for `gitReadEnv`. */
export const GIT_CONFIGURED_HOOKS_ARGS: readonly string[];
/** `GIT_CONFIG_PARAMETERS` entries that switch off each listed hook. */
export function disabledConfiguredHooks(listed: string): string[];
/** The environment for a Git command that only reads: Git starts no program the
 * repository names, except its clean filters. */
export function gitReadEnv(env: NodeJS.ProcessEnv, listedHooks?: string): NodeJS.ProcessEnv;

export function createEvidenceGitRuntime(options: {
  directory: string;
  timeoutMs?: number;
  now?: () => number;
  fs?: unknown;
  exec?: (input: Record<string, unknown>) => Promise<{ stdout: string; stderr: string }>;
  /** The environment Git starts from; the process's own by default. */
  getEnv?: () => NodeJS.ProcessEnv;
}): EvidenceGitRuntime;

export interface EvidenceRecord {
  version: 1;
  checkpointID: string;
  directory: string;
  projectDirectory: string;
  sessionID: string;
  turnID: string;
  userMessageID: string | null;
  status: 'capturing_before' | 'capturing_after' | 'complete' | 'gap';
  before: EvidenceCapture | null;
  after: EvidenceCapture | null;
  contended: boolean;
  gapReason: string | null;
  createdAt: number;
  updatedAt: number;
}

export function validateEvidenceRecord(value: unknown): EvidenceRecord;

export interface EvidenceLedger {
  initialize(): Promise<void>;
  begin(input: Partial<EvidenceRecord> & {
    directory: string;
    sessionID: string;
    turnID: string;
  }): Promise<EvidenceRecord>;
  setBefore(checkpointID: string, capture: EvidenceCapture): Promise<EvidenceRecord>;
  settle(checkpointID: string, capture: EvidenceCapture): Promise<EvidenceRecord>;
  markGap(checkpointID: string, reason: string): Promise<EvidenceRecord>;
  get(checkpointID: string): Promise<EvidenceRecord | null>;
  listBySession(input?: {
    sessionID?: string;
    directory?: string;
    userMessageID?: string;
  }): Promise<EvidenceRecord[]>;
  clearDirectory(directory: string): Promise<number>;
  clearProject(projectDirectory: string): Promise<number>;
  deleteSession(sessionID: string): Promise<number>;
  reconcile(reconciler: (record: EvidenceRecord) => Promise<void> | void): Promise<void>;
  prune(): Promise<number>;
  drain(): Promise<void>;
}

export function createEvidenceLedger(options: {
  store: RecordStore<EvidenceRecord>;
  now?: () => number;
  retentionMs?: number;
  maxTurnsPerRepository?: number;
  onTransition?: (record: EvidenceRecord) => void;
  deleteRef?: (input: { directory: string; ref: string }) => Promise<void>;
}): EvidenceLedger;

export interface TurnEvidenceRuntime {
  initialize(): Promise<void>;
  processLifecycleEvent(event: TurnLifecycleEvent): void;
  listBySession(input?: {
    sessionID?: string;
    directory?: string;
    userMessageID?: string;
  }): Promise<EvidenceRecord[]>;
  listPublicBySession(input?: {
    sessionID?: string;
    directory?: string;
    userMessageID?: string;
  }): Promise<Array<{
    checkpointID: string;
    directory: string;
    sessionID: string;
    turnID: string;
    userMessageID: string | null;
    status: EvidenceRecord['status'];
    contended: boolean;
    gapReason: string | null;
    createdAt: number;
    updatedAt: number;
  }>>;
  getDiff(checkpointID: string, file?: string): Promise<Record<string, unknown>>;
  clearDirectory(directory: string): Promise<number>;
  clearProject(projectDirectory: string): Promise<number>;
  deleteSession(sessionID: string): Promise<number>;
  beginDrain(): void;
  drain(): Promise<void>;
}

export function createTurnEvidenceRuntime(options: {
  ledger: EvidenceLedger;
  git: EvidenceGitRuntime;
  isEnabled(directory: string): Promise<boolean> | boolean;
  resolveProjectDirectory?(directory: string): Promise<string> | string;
  resolveSessionState?(record: EvidenceRecord): Promise<'busy' | 'running' | 'idle' | 'unknown'>;
  onGap?(input: Record<string, unknown>): void;
}): TurnEvidenceRuntime;

export function parseEvidenceNumstat(raw: string): Array<{
  path: string;
  additions: number | null;
  deletions: number | null;
  binary: boolean;
}>;

export function toPublicEvidenceRecord(record: EvidenceRecord): Record<string, unknown>;
export type PrimaryRecoveryState = 'observing' | 'stopping' | 'reconciling' | 'recovery_reserved' | 'recovering' | 'completed' | 'needs_attention' | 'cancelled' | 'superseded';
export interface RecoveredInputIdentity { revision: string; messageID: string; payloadHash: string }
export type RecoveredInputType = 'user' | 'synthetic' | 'compaction' | 'move';
export interface RecoveredInputDescriptor {
  messageID: string; payloadHash: string; type: RecoveredInputType; delivery: 'queue' | 'steer';
  location: 'queued' | 'promoted'; preview: string; attachmentCount: number;
  canResume: boolean; canDiscard: boolean; reason: string | null;
}
export interface RecoveredInputSnapshot {
  revision: string; state: 'paused' | 'resuming' | 'discarding'; inputs: RecoveredInputDescriptor[];
}
export interface RecoveredInputDetails {
  messageID: string; payloadHash: string; type: RecoveredInputType; delivery: 'queue' | 'steer';
  location: 'queued' | 'promoted'; text: string;
  files: Array<{ uri: string; name?: string; mime?: string }>;
  agents?: Array<{ name: string }>; skills?: Array<{ id: string; name: string }>;
}
/** Native constructor-owned paused inventory; never supplied by a plugin or renderer. */
export interface RecoveredInputOwner {
  /** Constructor-only live dispatch status proof; never grants execution. */
  isRecoveryDispatchPending?(record: PrimaryRecoveryExecutionRecord, liveDispatch?: { readonly itemHash?: string }): Promise<boolean>;
  has(sessionID: string): boolean;
  snapshot(sessionID: string): Promise<RecoveredInputSnapshot | undefined>;
  details(sessionID: string, input: RecoveredInputIdentity): Promise<RecoveredInputDetails>;
  action(sessionID: string, action: 'resume-input' | 'discard-input', input: RecoveredInputIdentity,
    context: { owner?: string | null }): Promise<unknown>;
}
export interface RecoveredInputAdoption {
  sessionID: string; messageID: string; payloadHash: string; recordRevision: number; cancellationGeneration: number;
  previousOwner: string | null; owner: string | null; instanceID: string; enqueuedSeq: number; delivery: 'queue' | 'steer';
}
export interface RecoveredInputDiscardRequest {
  sessionID: string; messageID: string; payloadHash: string; recordRevision: number; cancellationGeneration: number;
  previousOwner: string | null; type: RecoveredInputType; delivery: 'queue' | 'steer'; enqueuedSeq: number;
}
export interface RecoveredInputDiscardSettlement {
  sessionID: string; messageID: string; payloadHash: string; enqueuedSeq: number; eventID: string; eventSeq: number;
}
export interface PrimaryRecoverySnapshot {
  schemaVersion: 1;
  mode: 'off' | 'observe' | 'enforce';
  supported: boolean;
  enforced: boolean;
  progressTimeoutMs: number | false;
  /** The host may still send its one native transport continuation for this turn. */
  automaticRecoveryPending?: boolean;
  stopConfirmed?: boolean;
  /** Controller SSE updates only the record; inventory is confirmed by a full host snapshot. */
  recoveredInputPartial?: true;
  recoveredInput?: RecoveredInputSnapshot;
  record: null | {
    sessionID: string; anchorID: string; failedID: string | null; recoveryID: string | null;
    collectionIssue?: { taskId: string; code: string } | null;
    state: PrimaryRecoveryState; revision: number; attemptCount: number; maxAttempts: 1;
    readOnly: boolean; providerID: string; modelID: string; agent: string; variant: string | null;
    reason: string | null; updatedAt: number; failureKind: string | null; failureObserved?: boolean;
    progress: { policy: 'report-only'; lastUsefulAt: number | null; counts: Partial<Record<ObjectiveProgressKind, number>>; relevance: string };
  };
}
export interface NativeFallbackExecution {providerID:string;modelID:string;agent:string;variant:string}
export interface NativeHelloOwner {authorize():Promise<void>;isCurrent():boolean}
export interface NativeFallbackAttempt {traceID:string;spanID:string}
export interface NativeFallbackWitness {attempt:NativeFallbackAttempt;permitSha256:string}
export interface NativeFallbackPending extends NativeFallbackWitness {
  instanceID:string;cancellationGeneration:number;previousStepID:string|null;currentExecution:NativeFallbackExecution;
}
export type NativeFallbackIdentity = {sessionID:string;userMessageID:string;instanceID:string;currentExecution:NativeFallbackExecution}
  & ({assistantMessageID:string;attempt?:NativeFallbackAttempt;permitSha256?:string}
    | {assistantMessageID:null;previousStepID:string|null;attempt:NativeFallbackAttempt;permitSha256:string});
export interface NativeFallbackOwner {authorize():Promise<void>;choose(state:{tried:string[];exhaustion:0|1|2}):Promise<{tried:readonly string[];exhaustion:0|1|2;execution?:NativeFallbackExecution}>}
export interface NativeStreamReservation extends NativeFallbackWitness {
  instanceID:string;configurationDigest:string;cancellationGeneration:number;anchorID:string;objectiveID:string;
  sourceUserMessageID:string;previousStepID:string;requestID:string;outputEventID:string;fingerprint:string;toolPolicySha256:string;
  reservedAt:number;preparedAt?:number;
  eventID?:string;eventSeq?:number;userMessageID?:string;syntheticFingerprint?:string;preparedRequestID?:string;successorAttempt?:NativeFallbackAttempt;
}
export interface NativeStreamTransition {
  action:'prepare'|'send'|'reserve'|'confirm'|'bind'|'progress';sessionID:string;directory:string;instanceID:string;configurationDigest:string;
  permitSha256:string;requestID:string;execution:NativeFallbackExecution;attempt?:NativeFallbackAttempt;outputEventID?:string;
  assistantMessageID?:string;fingerprint?:string;eventID?:string;eventSeq?:number;userMessageID?:string;observedUnits?:number;
}
export interface NativeStreamContinuationReceipt extends NativeStreamReservation {assistantMessageID:string;ordinal:1|2}
export interface PrimaryRecoveryController {
  /** Constructor-owned bounded native interrupted-stream continuation; no public action protocol. */
  nativeStreamContinuation(input:NativeStreamTransition,authorize:()=>Promise<void>):Promise<boolean>;
  /** Saved constructor proof; caller must authorize the read and verify canonical message identities. */
  nativeStreamContinuationReceipts(sessionID:string,objectiveID:string):Promise<NativeStreamContinuationReceipt[]>;
  /** Completed canonical leaf disposal under the committed native removal owner decision only. */
  discardNativeStreamContinuationReceipts(input:{directory:string;sessions:readonly string[]},authorize:()=>Promise<void>):Promise<void>;
  /** Original accepted-item commit pins status proof in existing live dispatch state. */
  bindNativeRecoveryDispatchInput(input:{sessionID:string;messageID:string;instanceID:string;itemHash:string}):void;
  /** Constructor-only restart inspection/adoption/disposition; absent from plugin actions. */
  nativeStartupRecords(): Promise<PrimaryRecoveryExecutionRecord[]>;
  adoptRecoveredInput(input: RecoveredInputAdoption, authorizeWrite: () => Promise<void>): Promise<PrimaryRecoveryExecutionRecord | null>;
  requestRecoveredInputDiscard(input: RecoveredInputDiscardRequest, authorizeWrite: () => Promise<void>): Promise<PrimaryRecoveryExecutionRecord | null>;
  settleRecoveredInputDiscard(input: RecoveredInputDiscardSettlement, authorizeWrite: () => Promise<void>): Promise<PrimaryRecoveryExecutionRecord | null>;
  /** Trusted native retry hook only; canonical settlement owns the single recovery dispatch. */
  reserveNativeFallback(input:NativeFallbackIdentity,owner:NativeFallbackOwner):Promise<{reserved:boolean;record:PrimaryRecoveryExecutionRecord}>;
  captureNativeRecoveryDispatch(input:{sessionID:string;directory:string;messageID:string;instanceID?:string}):Promise<{record:PrimaryRecoveryExecutionRecord;prompt:NonNullable<PrimaryRecoveryExecutionRecord['recoveryPrompt']>;recheck:()=>Promise<void>}>;
  /** Constructor-only native continuation reservation and original owner reauthorization. */
  reserveNativeContinuation(input: Record<string, unknown>, prompt: NativePrimaryContinuationPrompt): Promise<unknown>;
  pendingNativeContinuations(input: {directory:string}): Promise<Array<{sessionID:string;directory:string;messageID:string}>>;
  settleMissingNativeContinuation(input: {sessionID:string;directory:string;messageID:string;revision:number;instanceID:string}, assertMissing: () => Promise<void>): Promise<unknown>;
  captureNativeContinuationDispatch(input: {sessionID:string;directory:string;messageID:string;instanceID?:string}): Promise<{
    record: PrimaryRecoveryExecutionRecord; prompt: NativePrimaryContinuationPrompt; recheck:()=>Promise<void>}>;
  /** Trusted host-only adoption at canonical native Step.Started; absent from plugin/HTTP actions. */
  adoptOwnedNativeContinuation(input: { sessionID: string; userMessageID: string; assistantMessageID: string; instanceID: string;
    execution: { providerID: string; modelID: string; agent: string; variant?: string | null };nativeAttempt?:NativeFallbackAttempt;nativePermitSha256?:string;
    /** The message core's runner itself published to continue a reply that had no visible output or hit the output limit. */
    continuation?: { kind: 'empty-response' | 'output-limit'; userMessageID: string } }): Promise<PrimaryRecoveryExecutionRecord>;
  markPromptDispatchUncertain(input: { sessionID: string; messageID: string }): Promise<unknown>;
  observeProgress(input: { sessionID: string; messageID?: string; taskCreatedAt?: number; kind: ObjectiveProgressKind; identity: string }): Promise<unknown>;
  readRecord(sessionID: string): Promise<PrimaryRecoveryExecutionRecord | null>;
  initialize(): Promise<void>;
  drain(): Promise<void>;
  observe(payload: unknown): void;
  reconcile(): Promise<void>;
  getSnapshot(sessionID: string): Promise<PrimaryRecoverySnapshot>;
  control(sessionID: string, action: string, expectedRevision?: number): Promise<PrimaryRecoverySnapshot>;
  plugin(input: Record<string, unknown>, authorizeRejectionWrite?: () => Promise<void>, nativePrompt?: NativePrimaryContinuationPrompt, nativeHelloOwner?: NativeHelloOwner): Promise<unknown>;
  /** Private native observation; the original caller is rechecked immediately before durable rejection counts change. */
  recordRejection(input: Record<string, unknown>, authorizeWrite: () => Promise<void>): Promise<unknown>;
}
export interface NativePrimaryContinuationPrompt {
  messageID:string;agent:string;model:{providerID:string;modelID:string};variant:string;tools:Record<string,boolean>;objectiveID:string;
  parts:Array<{type:'text';text:string;synthetic:true}>;
}
export interface NativePromptSelectionReceipt {
  sessionID: string; messageID: string; directory: string; parentID?: string;
  body: Record<string, unknown>; objectiveID?: string; queuedAfterChildren?: boolean;
  execution: { providerID: string; modelID: string; agent: string; variant: string } | null;
}
export interface PrimaryRecoveryHost extends PrimaryRecoveryController {
  setRecoveredInputOwner(adapter: RecoveredInputOwner): void;
  /** External owner recheck only; no native observation or execution. */
  authorizeRecoveredInputOwner(record: PrimaryRecoveryExecutionRecord): Promise<void>;
  /** Private native Step handoff; canonical pinned version only, not runtime readiness or recovery support. */
  helloNative(input: { policyVersion: 1; instanceID: string }, owner?: NativeHelloOwner): Promise<unknown>;
  captureNativePromptAdmission(sessionID:string):Promise<()=>Promise<void>>;
  requiresNativePromptSelection(): boolean;
  markNativePromptUncertain(receipt: NativePromptSelectionReceipt): Promise<unknown>;
  admitNativePrompt(receipt: NativePromptSelectionReceipt, context?: { owner?: string | null; objectiveID?: string; sessionID?:string; authorizeWrite?:()=>Promise<void> }): Promise<void>;
  withPromptAdmissionContext<T>(method: string, rawPath: string, context: { owner?: string | null }, action: () => T): T;
  handleRequest(method: string, path: string, body: unknown, context?: { owner?: string | null }): Promise<null | { status: number; body: unknown }>;
}
/** Required native transport supplied by the web/Electron host. */
export interface HarnessOpenCodeReadOptions {
  beforePromptDispatch?(receipt: NativePromptSelectionReceipt, context?: {authorizeWrite:()=>Promise<void>}): Promise<void>;
  onPromptDispatchFailure?(receipt: NativePromptSelectionReceipt): Promise<unknown>;
  directory?: string;
  signal?: AbortSignal;
  timeoutMs?: number;
  /** Applied while streaming each upstream response, before full buffering. */
  maxResponseBytes?: number;
  /** Chunk bytes are increments; end bytes are the total released by that response. */
  onResponseRead?(event: { phase: 'start' | 'chunk' | 'end'; bytes: number }): void;
}
export interface HarnessOpenCodeClient {
  generation(): 2;
  sessions: {
    get(id: string, options?: HarnessOpenCodeReadOptions): Promise<unknown>;
    children(id: string, options?: HarnessOpenCodeReadOptions): Promise<unknown>;
    status(query?: { directory?: string }, options?: HarnessOpenCodeReadOptions): Promise<unknown>;
    messages(id: string, page?: { limit?: number; before?: string }, options?: HarnessOpenCodeReadOptions): Promise<{ records: unknown[]; cursor?: string }>;
    message(id: string, messageID: string, options?: HarnessOpenCodeReadOptions): Promise<unknown>;
    todo(id: string, options?: HarnessOpenCodeReadOptions): Promise<unknown>;
    abort(id: string, options?: HarnessOpenCodeReadOptions): Promise<unknown>;
  };
  interaction: {
    permissions: { list(query?: { directory?: string }, options?: HarnessOpenCodeReadOptions): Promise<unknown> };
    questions: { list(query?: { directory?: string }, options?: HarnessOpenCodeReadOptions): Promise<unknown> };
  };
  catalog: { tools(query?: { directory?: string }, options?: HarnessOpenCodeReadOptions): Promise<{ ids: string[] } | null> };
  prompts: { prompt(id: string, body: unknown, options?: HarnessOpenCodeReadOptions): Promise<unknown> };
  health: {
    probe(options?: HarnessOpenCodeReadOptions): Promise<{ ready: boolean; version: string | null }>;
    runtimeInfo(options?: HarnessOpenCodeReadOptions): Promise<{ version: string | null }>;
  };
}
export interface PrimaryRecoveryHostOptions {
  /** Constructor-owned original pinned Slim classifier; absent means native fallback cannot be reserved. */
  isNativeFallbackError?(error:unknown):boolean;
  /** Existing native dispatch owner must issue fresh exact recovery-message authority after settlement. */
  dispatchNativeRecovery?(record:PrimaryRecoveryExecutionRecord,prompt:NonNullable<PrimaryRecoveryExecutionRecord['recoveryPrompt']>):Promise<unknown>;
  openCodeClient: HarnessOpenCodeClient | (() => HarnessOpenCodeClient | null);
  executionOutcomes?: (input: { directory: string; sessionID: string; calls: Array<{ messageID: string; callID: string; tool?: string }> }) => Promise<Array<{
    sessionID: string; messageID: string; callID: string; outcome: 'never_started' | 'finished' | 'uncertain';
    effect?: 'read-only'; coveredBy?: string;
  }>>;
  classifyFailure?(error: unknown): string | null;
  dataDirectory: string;
  mode?: 'off' | 'observe' | 'enforce';
  anthropicMode?: 'off' | 'observe' | 'enforce';
  isAnthropicConformant?(record: PrimaryRecoveryExecutionRecord, runtimeVersion: string | undefined): boolean;
  progressTimeoutMs?: number | false;
  isManaged(): boolean;
  authorize(record: { owner: string | null; sessionID: string; directory: string }): Promise<boolean>;
  managedBarrier(sessionID: string): Promise<unknown>;
  cancelDescendants?(sessionID: string): Promise<void>;
  publishEvent?(event: unknown, options?: { directory: string }): void | Promise<void>;
  recordIncident?(incident: { event: string; sessionID?: string; messageID?: string; [key: string]: unknown }): void;
  verifyRecoveredCollection?(record: PrimaryRecoveryExecutionRecord, collection: { taskId: string; claimantId: string }): Promise<unknown>;
  /** Complete canonical chain and actual ledger/termination proof; caller metadata grants no authority. */
  verifyOwnedNativeContinuation?(record: PrimaryRecoveryExecutionRecord, observation: unknown, targetUserID: string): Promise<{ kind: 'native-shell' } | null>;
}
export function createPrimaryRecoveryHost(options: PrimaryRecoveryHostOptions): PrimaryRecoveryHost;
export interface SessionChangeIdentity {
  directory: string; sessionID: string; messageID?: string; callID?: string;
  userMessageID?: string; parentID?: string | null; paths?: string[]; captureDeadline?: number;
  source?: string; tool?: string;
}
export type SessionChangeEvidenceKind = 'snapshot' | 'exact';
export type SessionChangeFileContent = string | null | { oid: string; mode: '100644' | '100755' | '120000' }
  | { bytes: Uint8Array; mode: string };
export type SessionChangeFileReceipt = { path: string; oldPath?: string | null } & (
  { before: SessionChangeFileContent; after: SessionChangeFileContent; patch?: never }
  | { patch: string; before?: never; after?: never }
);
export type SessionChangeReceipt = SessionChangeIdentity & {
  messageID: string; callID: string; createdAt?: number; complete?: boolean; publicationSequence?: number;
  files: Iterable<SessionChangeFileReceipt> | AsyncIterable<SessionChangeFileReceipt>;
};
export type SessionChangeExecution = {
  directory: string; sessionID: string; messageID?: string; userMessageID?: string;
  phase: 'tool' | 'stream-gap' | 'run-settled' | 'interrupted'; callID?: string; parentCallID?: string;
  tool?: string; state?: 'running' | 'completed' | 'error' | 'cancelled'; path?: string;
  metadata?: { diff?: string }; createdAt?: number; captureFailed?: boolean;
};
export interface SessionChangeDiagnostic {
  code: string; phase: string; sessionID: string; callID?: string; source?: string; evidence?: SessionChangeEvidenceKind;
  hasChanges?: boolean;
  /** A failed Git step: its subcommand and a bounded failure class (`timeout`, `lock`, `corrupt`, `no_space`, `exit_<code>`, ...). */
  command?: string; failure?: string;
}
export interface SessionChangePage {
  nextCursor: string | null; previousCursor: string | null; pageIndex: number;
}
export type SessionChangeRestoreEligibility = { state: 'candidate'; action: 'undo' | 'redo' }
  | { state: 'unavailable'; reasons: string[] } | { state: 'unknown' };
/** Cached display metadata never authorizes a restore; POST preview supplies the proof. */
export type SessionChangeProjection = Omit<Partial<SessionChangeSummary>, 'restoreProof'> & {
  rootSessionID: string; directory: string; files: SessionChangeSummary['files'];
  projectionState: 'ready' | 'refreshing' | 'missing'; generatedAt: number | null;
  restoreEligibility: SessionChangeRestoreEligibility;
};
export interface SessionChangeSummary extends SessionChangePage {
  fileCount: number; additions?: number; deletions?: number;
  rootSessionID: string; directory: string; worktreeDirectory: string; worktreeID: string; revision: string;
  coverage: 'complete' | 'partial'; reasons: string[]; sessionCount: number;
  reconciliationState: 'pending' | 'settled';
  attributionVersion: number; totalsMode: 'net' | 'recorded'; restoreAvailable: boolean; restoreReasons: string[]; restoreProof?: { version: 1; digest: string };
  firstUserMessageID: string | null; hasUnattributedMutations: boolean; undone?: boolean;
  files: Array<{ path: string; oldPath: string | null; status: 'added' | 'deleted' | 'modified' | 'renamed';
    additions: number | null; deletions: number | null; sessions: string[]; reviewMode: 'net' | 'segments'; segmentCount: number }>;
}
export function isSessionChangeProofEligible(summary: SessionChangeSummary): boolean;
/** Whether the session change runtime's `observe` acts on this event (a tool part that reached `completed` or `error`, or `session.deleted`); the host forwards only these. */
export function sessionChangeObserves(event: unknown): boolean;
export interface SessionChangeRuntime {
  begin(input: SessionChangeIdentity & { messageID: string; callID: string }): Promise<void>;
  finish(input: SessionChangeIdentity & { callID: string }): Promise<void>;
  recordReceipt(input: SessionChangeReceipt): Promise<void>;
  /** Trusted in-process batch; all receipts must belong to the same project. */
  recordReceipts(inputs: SessionChangeReceipt[]): Promise<void>;
  recordExecution(input: SessionChangeExecution & { parentID?: string | null; receipt?: ReturnType<typeof sessionChangeReceipt> }): Promise<void>;
  findCall(input: SessionChangeIdentity & { callID: string }): Promise<string | null>;
  unresolvedHistory(input: SessionChangeIdentity & { cursor?: string | null }): Promise<{ messages: Array<{ id: string; cursor: string }>; more: boolean }>;
  settleHistoricalCall(input: SessionChangeIdentity & { callID: string }): Promise<void>;
  registerSession(input: SessionChangeIdentity): Promise<void>;
  importHistorical(inputs: Array<SessionChangeReceipt & { createdAt: number }>): Promise<void>;
  summarize(input: { directory: string; rootSessionID: string; sessions?: Array<{ id: string }>;
    firstUserMessageID?: string | null; coverageReasons?: string[];
    expectedCalls?: Array<{ sessionID: string; callID: string }>;
    hiddenMessages?: Array<{ sessionID: string; messageID: string }>;
    reverts?: Array<{ sessionID: string; messageID: string }>;
    /** Calls whose confined command still runs: `background_running` instead of `missing_capture`. */
    activeCalls?: Array<{ sessionID: string; callID: string }> }): Promise<SessionChangeSummary>;
  summaryPage(input: { directory: string; rootSessionID: string; revision: string; cursor?: string | null }): Promise<SessionChangeSummary>;
  diff(input: { directory: string; rootSessionID: string; revision: string; file: string; cursor?: string | null; segment?: number | string | null }): Promise<SessionChangePage & {
    rootSessionID: string; revision: string; path: string; patch: string; totalBytes: number;
    reviewMode: 'net' | 'segments'; segmentIndex: number | null; segmentCount: number;
    segment: { sessionID: string; messageID: string; callID: string; source: string } | null;
  }>;
  /** Undo or Redo through `restoreOwned` (the mutation ledger); a runtime built without it refuses with `mutation_runtime_unsupported`. */
  restore(input: { directory: string; rootSessionID: string; revision: string; redo?: boolean; restoreProof?: { version: 1; digest: string } }): Promise<{ undone: boolean }>;
  previewRestore(input: { directory: string; rootSessionID: string; summary: SessionChangeSummary }): Promise<SessionChangeSummary>;
  deleteSession(sessionID: string): Promise<void>;
  observe(event: unknown, directory?: string | null): Promise<void>;
  drain(): Promise<void>;
}
export interface SessionOwnedRestoreRequest { directory: string; sessionID: string; revision: string; redo: boolean;
  calls: Array<{ sessionID: string; messageID: string; callID: string }>;
  proof?: { version: 1; digest: string } }
export function createSessionChangeRuntime(options: { directory: string;
  previewOwned?: (input: SessionOwnedRestoreRequest) => Promise<{ version: 1; digest: string }>;
  restoreOwned?: (input: SessionOwnedRestoreRequest & { proof: { version: 1; digest: string } }) => Promise<unknown>;
  maxRevisions?: number; maintenanceEvery?: number; maintenanceLooseObjects?: number;
  onDiagnostic?: (event: SessionChangeDiagnostic) => void | Promise<void>;
  onChange?: (scope: { directory: string; sessionID: string }) => void | Promise<void> }): SessionChangeRuntime;
export interface SessionChangeHost {
  recordReceipt(input: SessionChangeReceipt): Promise<unknown>;
  /** Trusted in-process batch, never exposed through the HTTP/plugin bridge. */
  recordReceipts(inputs: SessionChangeReceipt[]): Promise<void>;
  acceptExecution(input: SessionChangeExecution): Promise<{ acknowledged: true }>;
  plugin(input: Record<string, unknown>): Promise<unknown>;
  /** Private native observation; the original caller is rechecked immediately before durable rejection counts change. */
  recordRejection(input: Record<string, unknown>, authorizeWrite: () => Promise<void>): Promise<unknown>;
  handleRequest(method: string, path: string, body?: unknown, context?: { signal?: AbortSignal }): Promise<null | { status: number; body: unknown }>;
  getReadDiagnostics(): { active: number; queued: number; scopes: number; activeResponses: number; responseBytes: number; peakResponseBytes: number };
  observe(event: unknown, directory?: string | null): Promise<void>;
  drain(): Promise<void>;
}
export function createSessionChangeHost(options: Pick<PrimaryRecoveryHostOptions, 'dataDirectory' | 'publishEvent' | 'openCodeClient' | 'executionOutcomes'> & {
  /** The ledger process owner shared with the session mutation host (createNativeLedgerOwnerFor); without one the host has an owner of its own. */
  ledgerOwner?: import('./lib/session-mutation-host.js').NativeLedgerOwner;
  previewOwned?: (input: SessionOwnedRestoreRequest) => Promise<{ version: 1; digest: string }>;
  restoreOwned?: (input: SessionOwnedRestoreRequest & { proof: { version: 1; digest: string } }) => Promise<unknown>;
  onDiagnostic?: (event: SessionChangeDiagnostic) => void | Promise<void>;
  reconcileExecutionReceipts?: (scope: { directory: string; sessionID: string }) => Promise<{ pending: boolean; reasons: string[] }>;
  /** Call IDs of the session whose confined command is still running (reported as `background_running`). */
  activeExecutionCalls?: (scope: { directory: string; sessionID: string }) => readonly string[] | Promise<readonly string[]>;
}): SessionChangeHost;
export const SESSION_CHANGE_READ_ONLY_TOOLS: readonly string[];
export function normalizeSessionChangeTool(value: unknown): string;
export function classifySessionChangeTool(value: unknown): 'read-only' | 'file' | 'execution';
export function isSyntheticSessionChange(part: unknown): boolean;
export function sessionChangeCapturePaths(part: unknown): string[] | null;
export function sessionChangeReceipt(part: unknown): { files: SessionChangeFileReceipt[]; complete: boolean; tool: string } | null;
export function sessionChangePatchFiles(patch: unknown, fallbackPath?: string | null): Array<{
  path: string; oldPath: string | null; status: 'added' | 'modified' | 'deleted' | 'renamed'; patch: string; additions: number; deletions: number;
}>;
export function createPrimaryRecoveryManagedAdapter(rpc: (request: { method: string; params: Record<string, unknown> }) => Promise<unknown>): Pick<PrimaryRecoveryHostOptions, 'managedBarrier' | 'cancelDescendants' | 'verifyRecoveredCollection'>;
export const PROVIDER_RECOVERY_POLICY_VERSION: 1;
export const PROVIDER_PROGRESS_TIMEOUT_MS: number;
export const RECOVERY_READ_TOOLS: readonly string[];
export const RECOVERY_CONTINUATION: string;
export function isPrimaryRecoveryProvider(providerID: unknown): providerID is 'openai' | 'anthropic';
export function primaryRecoveryMode(providerID: unknown, options: Pick<PrimaryRecoveryHostOptions, 'mode' | 'anthropicMode'>): 'off' | 'observe' | 'enforce';
export function classifyPrimaryTransportError(error: unknown, runtimeVersion: string): null | { kind: string; source: string };
export const NATIVE_TRANSPORT_RECOVERY_OPENCODE_VERSIONS: readonly string[];
export function isNativeTransportRecoveryRuntimeVersion(version: unknown): boolean;
export function recoveryPlanMode(observation: unknown, userIDs: readonly string[]): { planMode: boolean; preface: string | null };
export function nativeTransportContinuation(plan: { planMode: boolean; preface: string | null }): {
  parts: Array<{ type: 'text'; text: string; synthetic: true }>; planMode?: true };
export function nativeTransportRecoveryMode(providerID: unknown, options: Pick<PrimaryRecoveryHostOptions, 'mode' | 'anthropicMode'>): 'off' | 'observe' | 'enforce';
export interface PrimaryRecoveryExecutionRecord {
  recoveredInput?: { inputID: string; payloadHash: string; enqueuedSeq: number; delivery: 'queue' | 'steer'; phase: 'adopted' };
  recoveredInputDispositions?: Array<{ inputID: string; payloadHash: string; enqueuedSeq: number;
    type: RecoveredInputType; delivery: 'queue' | 'steer' } & ({ phase: 'requested' } | { phase: 'cancelled'; eventID: string; eventSeq: number })>;
  stepID:string|null;requestedAt:number|null;instanceID:string|null;
  nativeStepWitness?:NativeFallbackWitness;
  nativeFallback?:{userMessageID:string;tried:readonly string[];exhaustion:0|1|2;execution?:NativeFallbackExecution}
    & ({stepID:string;pending?:never}|{stepID:null;pending:NativeFallbackPending});
  recoveryExecution?:NativeFallbackExecution;
  /** Set when the recovery is the host's native transport continuation with the record's own selection. */
  recoveryKind?:'native_transport';
  recoveryPrompt?:{messageID:string;model:{providerID:string;modelID:string};agent:string;variant:string;parts:readonly unknown[];tools:Record<string,boolean>;planMode?:true};
  ownedNativeContinuation?: { kind: 'native-shell' | 'native-compaction' | 'native-stream'; sourceUserMessageID: string; userMessageID: string; assistantMessageID: string };
  /** Core's own continuations of empty or cut replies in a row, up to now; absent for none. */
  runnerContinuations?: number;
  nativeStream?:{consumed:number;pending?:NativeStreamReservation;committed?:NativeStreamReservation};
  nativeStreamReceipts?:NativeStreamContinuationReceipt[];
  rejections?: ObjectiveRejection[]; progress?: ObjectiveProgress; failureKind?: string | null;
  continuationID?: string; activeUserID?: string; recoverySourceUserID?: string; todoContinuationCount?: number;
  nativeContinuation?: {messageID:string;sourceUserMessageID:string;sourceAssistantMessageID:string;cancellationGeneration:number;
    kind:'builder_todo'|'orchestrator_todo'|'collect'|'verification';prompt:NativePrimaryContinuationPrompt};
  /** The objective an explicit continuation continued; compaction re-anchors to it. */ objectiveID?: string;
  builderTodoGuard?: { taskSetHash: string; progressHash: string; stagnantCount: number; progressCounts: Partial<Record<ObjectiveProgressKind, number>> };
  sessionID: string; directory: string; anchorID: string; providerID: string; modelID: string;
  agent: string; variant: string | null; tools: Record<string, boolean>; owner: string | null;
  recoveryID: string | null; failedID: string | null; state: PrimaryRecoveryState; attemptCount: number;
  cancellationGeneration: number; reason?: string | null;
  /** Native accepted effective tuple, distinct from original request intent. */
  executionGeneration?: 2;
  revision: number; guardedIDs: string[]; createdAt: number; updatedAt: number;
}
export function createPrimaryRecoveryController(options: {
  isNativeFallbackError?:PrimaryRecoveryHostOptions['isNativeFallbackError'];
  classifyFailure?(error: unknown): string | null;
  directory: string; mode?: 'off' | 'observe' | 'enforce'; progressTimeoutMs?: number | false;
  anthropicMode?: PrimaryRecoveryHostOptions['anthropicMode'];
  isAnthropicConformant?: PrimaryRecoveryHostOptions['isAnthropicConformant'];
  isManaged(): boolean;
  verifyRecoveredCollection?: PrimaryRecoveryHostOptions['verifyRecoveredCollection'];
  verifyOwnedNativeContinuation?: PrimaryRecoveryHostOptions['verifyOwnedNativeContinuation'];
  /** Status-only live native dispatch proof; cannot authorize admission. */
  isNativeRecoveryDispatchPending?: (record: PrimaryRecoveryExecutionRecord, liveDispatch?: { readonly itemHash?: string }) => Promise<boolean>;
  authorize(record: PrimaryRecoveryExecutionRecord): Promise<boolean>;
  observeTurn(record: PrimaryRecoveryExecutionRecord, options?: { signal: AbortSignal; includeTodos?: boolean; includeExecutionOutcomes?: boolean }): Promise<unknown>;
  abortSession(record: PrimaryRecoveryExecutionRecord): Promise<unknown>;
  promptSession(record: PrimaryRecoveryExecutionRecord, body: unknown): Promise<unknown>;
  publishEvent?: PrimaryRecoveryHostOptions['publishEvent'];
  recordIncident?: PrimaryRecoveryHostOptions['recordIncident'];
  now?(): number; wait?(ms: number): Promise<void>; pollMs?: number; settlementMs?: number;
  createMessageID?(): string;
  getToolPolicy?(record: PrimaryRecoveryExecutionRecord): Promise<{ toolIDs: string[]; allowedReadTools: string[] }>;
}): PrimaryRecoveryController & {
  admit(input: { sessionID: string; directory: string; primary: boolean; owner?: string | null; body: unknown; executionGeneration?: 2 }, authorizeWrite?:()=>Promise<void>): Promise<unknown>;
  readRecord(sessionID: string): Promise<PrimaryRecoveryExecutionRecord | null>;
};

export interface TaskContextMessage {
  info: { id: string; sessionID?: string; role: string };
  parts: Array<{ type: string; text?: string; synthetic?: boolean; metadata?: Record<string, unknown> }>;
}
export interface TaskContextSession { id: string; directory: string; parentID?: string; time?: { archived?: number } }
export interface ProjectDecision {
  id: string; statement: string;
  source: { sessionID: string; messageID: string; kind: 'canonical-user-quote' };
  state: 'active' | 'superseded'; paths: string[]; contentHash: string | null;
  createdAt: number; validUntil: number | null; supersedes: string | null; supersededBy?: string;
  validity?: 'active' | 'stale' | 'expired' | 'superseded';
}
export interface TaskContextInterfaceRef { taskId: string; checkName: string; paths: string[]; contentHash: string }
export interface TaskContextPlanRef { sourceMessageId: string; version: string; phase: string; paths: string[]; contentHash: string }
export interface TaskContextChild {
  taskId: string; rootSessionId: string; childSessionId: string | null; status: string; failureReason?: string | null;
  approvedPlanRef?: TaskContextPlanRef; taskPrerequisites?: TaskContextInterfaceRef[];
  waitingReason?: { kind: 'capacity' | 'system_pressure' | 'prerequisites'; activeCount: number; limit: number | null; since: number } | null;
  requiredChecks?: Array<{ name: string }>;
  requiredCheckReceipts?: Array<{ name: string; status: 'passed' | 'failed' | 'not-observed'; callId: string; messageId: string }>;
}
export interface TaskContextEnvelope { taskId: string; rootSessionId: string; envelopeId: string; action: string | null; autoResume?: { state: string; nextAttemptAt: number | null } | null }
export interface TaskContextVerificationCheck {
  name: string; status: 'pending' | 'passed' | 'failed' | 'blocked' | 'skipped' | 'waived'; reason: string;
  coverage: { kind: 'declared-files'; paths: string[]; contentHash: string | null };
  source?: { kind: 'objective'; objectiveId: string } | { kind: 'task'; taskId: string };
  evidence: { callId: string; messageId: string | null; exitCode: number | null; observedAt: number; checkedContentHash: string | null } | null;
}
export interface TaskContextVerification {
  objectiveId: string; ready: boolean; status: 'pending' | 'passed' | 'failed' | 'blocked' | 'skipped' | 'waived'; checks: TaskContextVerificationCheck[];
}
export interface TaskCheckpoint {
  schemaVersion: 1; kind: 'task'; sessionID: string; projectKey: string; updatedAt: number;
  anchor: { messageID: string; objective: string; complete: boolean; reference: { sessionID: string; messageID: string } };
  selectedPlan: { sourceSessionId: string; sourceMessageId: string; planIndex: number; projectDirectory?: string } | null;
  decisions: ProjectDecision[];
  verification: (TaskContextVerification & { coverage: { returned: number; total: number; complete: boolean } }) | null;
  unresolvedWork: Array<{ id: string | null; status: string; content: string }>;
  children: Array<{ taskId: string; childSessionId: string | null; status: string; envelopeId: string | null; action: string | null;
    failureReason: string | null; recovery: { state: string; nextAttemptAt: number | null } | null;
    approvedPlanRef?: TaskContextPlanRef; taskPrerequisites?: TaskContextInterfaceRef[]; waitingReason?: NonNullable<TaskContextChild['waitingReason']>;
    checks: Array<{ name: string; status: 'failed' | 'not-observed'; lastObservation: string; callId: string | null; messageId: string | null }> }>;
  childCoverage: { returned: number; total: number; complete: boolean };
  recovery: { state: string; reason: string | null; attemptCount: number; todoContinuationCount: number; cancellationGeneration: number; readOnly: boolean; activeUserID: string } | null;
  nextAction: { kind: 'retrieve-objective' | 'continue-current-objective'; messageID: string } | { kind: 'inspect-managed-barrier'; rootSessionId: string };
  authority: string;
}
export interface ProjectContextRecord { schemaVersion: 1; kind: 'project'; projectKey: string; updatedAt: number; decisions: ProjectDecision[] }
export type TaskContextRecord = TaskCheckpoint | ProjectContextRecord;
export interface TaskContextScope { session: TaskContextSession; projectDirectory: string; projectIdentity: string; projectKey?: string }
export interface TaskContextState {
  anchor: TaskContextMessage; primary?: PrimaryRecoveryExecutionRecord | null; tasks?: TaskContextChild[]; envelopes?: TaskContextEnvelope[];
  todos?: Array<{ id?: string; status: string; content: string }>; verification?: TaskContextVerification;
}
export interface TaskContextRequest { sessionID: string; directory: string; query?: string }
export function validateTaskContextRecord(record: unknown): TaskContextRecord;
export function planReference(record: TaskContextMessage): TaskCheckpoint['selectedPlan'];
export const COMPACTION_ANCHOR_TAG: '[devryan-compaction-anchor:v1]';
export function formatCompactionAnchor(checkpoint: TaskCheckpoint, options?: { planPath?: string | null; planOutline?: string | null }): string;
export function formatChildCompactionAnchor(assignmentText: string): string;
export function deriveTaskCheckpoint(input: TaskContextState & { session: TaskContextSession; projectKey: string; now?: number; sanitizeText?(value: string): string; decisions?: ProjectDecision[] }): TaskCheckpoint;
export function createTaskContextRuntime(options: {
  authorizeWrite?(input: { action: 'checkpoint' | 'remember_decision' | 'prune'; sessionID: string; directory: string }): Promise<void>;
  dataDirectory: string; store?: RecordStore<TaskContextRecord>; now?(): number; logger?: Pick<Console, 'warn'>;
  sanitizeText?(value: string): string; recordDiagnostic?(entry: Record<string, unknown>): unknown;
  withLock?<T>(key: string, run: () => Promise<T>): Promise<T>;
  readScope(input: TaskContextRequest): Promise<TaskContextScope>;
  readTaskState(scope: TaskContextScope): Promise<TaskContextState>;
  readMessage(input: TaskContextRequest & { messageID: string }): Promise<TaskContextMessage>;
  fingerprintFiles(directory: string, paths: string[]): Promise<string | null>;
  /** The delegated brief for compaction; maxBytes bounds the complete UTF-8 text including rules and encoded JSON. */
  readChildAssignment?(input: TaskContextRequest & { maxBytes: number }): Promise<string | null>;
  /** The approved plan file and a bounded heading/list outline. */
  readPlanOutline?(input: { plan: NonNullable<TaskCheckpoint['selectedPlan']>; context: TaskContextScope }): Promise<{ path: string; outline: string | null } | null>;
}): {
  checkpoint(input: TaskContextRequest): Promise<{ available: true; checkpoint: TaskCheckpoint } | { available: false; reason: string }>;
  compactionAnchor(input: TaskContextRequest): Promise<{ available: true; kind: 'root' | 'child'; text: string } | { available: false; reason: string }>;
  rememberDecision(input: TaskContextRequest & { statement: string; sourceMessageID: string; paths?: string[]; validUntil?: number | null; supersedes?: string }): Promise<ProjectDecision>;
  decisions(input: TaskContextRequest): Promise<ProjectDecision[]>;
  drain(): Promise<void>;
};

export type ObjectiveProgressKind = 'tool-evidence' | 'child-completed' | 'artifact-changed' | 'required-check';
export interface ObjectiveProgress { lastUsefulAt: number; counts: Partial<Record<ObjectiveProgressKind, number>>; seen: string[] }
export interface ObjectiveRejection { fingerprint: string; reason: 'tool_input_invalid' | 'binary_read_blocked'; count: number; callIDs: string[]; lastObservedAt: number }
export function validateObjectiveRejections(value?: unknown): ObjectiveRejection[];
export function validateObjectiveProgress(value: unknown): void;
export function applyObjectiveRejection(previous: ObjectiveRejection[] | undefined, input: { fingerprint: string; reason: ObjectiveRejection['reason']; callID: string; at: number }): { receipts: ObjectiveRejection[]; state: 'blocked' | 'duplicate' | 'tracking-capacity' | 'corrective-replan' | 'correct-input'; count: number | null };
export function applyObjectiveProgress(previous: ObjectiveProgress | undefined, input: { kind: ObjectiveProgressKind; fingerprint: string; at: number }): ObjectiveProgress;
export function projectObjectiveProgress(value: ObjectiveProgress | undefined): { policy: 'report-only'; lastUsefulAt: number | null; counts: Partial<Record<ObjectiveProgressKind, number>>; relevance: string };

export const DATA_ROOT_MIGRATION_MARKER: '.devryan-migration.json';
export type DataRootMigrationOutcome = 'explicit' | 'unsupported_platform' | 'none' | 'current' | 'linked'
  | 'migrated' | 'merged' | 'deferred' | 'kept_in_place';
export interface DataRootMigrationResult {
  outcome: DataRootMigrationOutcome;
  root?: string;
  code?: string;
  conflicts?: string[];
  conflictDirectory?: string | null;
}
export function isLegacyDataRootBusy(legacy: string, options?: { fs?: unknown; isAlive?: (pid: number) => boolean }): Promise<boolean>;
export function migrateLegacyDataRoot(options?: {
  env?: Record<string, string | undefined>;
  home?: string;
  platform?: NodeJS.Platform;
  fs?: unknown;
  now?: () => Date;
  isBusy?: (legacy: string) => Promise<boolean>;
  lockOptions?: Record<string, unknown>;
}): Promise<DataRootMigrationResult>;
