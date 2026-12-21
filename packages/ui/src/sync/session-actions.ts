import { assertRuntimeFeatureAvailable } from '@/lib/opencode/runtime-capabilities';
import { getRetentionNavigationRevision, type SelectionOptions } from '@/lib/sessionRetention';
/**
 * Session actions — SDK-calling operations for session management.
 * Replaces the action methods from the old useSessionStore.
 */

import type { OpencodeClient, Session, Message, Part, SessionStatus, UserMessage } from "@opencode-ai/sdk/v2/client"
import type { StoreApi } from "zustand"
import { Binary } from "./binary"
import {
  getSessionComposerRevision,
  useInputStore,
  type RestoredAttachment,
} from "./input-store"
import { getSessionComposerTargetKey } from "./composer-target"
import type { ChildStoreManager, DirectoryStore } from "./child-store"
import { InputSubscriptionUnavailableError, opencodeClient } from "@/lib/opencode/client"
import {
  beginGlobalSessionMembershipMutation,
  queueGlobalSessionsRefreshAfterMutation,
  settleGlobalSessionMembershipMutation,
  useGlobalSessionsStore,
} from "@/stores/useGlobalSessionsStore"
import { useConfigStore } from "@/stores/useConfigStore"
import { getSessionUIStore, getSyncLiveQuestionCountAnyDirectory, registerSessionDirectory } from "./sync-refs"
import { useSelectionStore } from "./selection-store"
import { registerGitGenerationSession } from "@/lib/git/gitGenerationSessions"
import { isSyntheticPart } from "@/lib/messages/synthetic"
import { materializeSessionSnapshots } from "./materialization"
import { stripMessageDiffSnapshots } from "./sanitize"
import {
  updateSessionUserActivityFromMessage,
  updateSessionUserActivityFromMessages,
} from "./session-user-activity"
import { postTurnTimingMark, streamDebugMark } from "@/stores/utils/streamDebug"
import { markArchived, markUnarchived } from "./session-materializer"
import type { RevertTransaction } from "./revert-transactions"
import {
  beginCommittedRevertResend,
  endCommittedRevertResend,
} from "./revert-transactions"
import { hasMessageRecordInfo, unwrapMessageRecordsResult } from "./message-fetch"
import { isSessionWorkingFromState } from "./session-working"
import { isSafeCreationRestart, runSessionCreation } from './session-creation'
import { isQuestionOrphanedError } from "./question-orphan"
import { abortSourceHeaders, type AbortSource } from "./abort-source"
import { isTransientError, retry } from "./retry"
import { getSdkErrorMessage } from "@/lib/opencode/sdk-error"
import { resolveRuntimeCapability } from "@/lib/opencode/runtime-capabilities"
import { useManagedOrchestrationStore } from "@/stores/useManagedOrchestrationStore"
import { createClientMessageId } from "./client-message-id"
import { useProviderRecoveryStore } from "@/stores/useProviderRecoveryStore"
import {
  clearAbortGuard,
  registerManualAbortGuard,
  setAbortGuardExecutor,
} from "./abort-retry-guard"
import {
  areSessionRecordsEqual,
  isStrictlyOlderSession,
  mergeSessionLifecycle,
  retainSessionLifecycle,
} from "./session-recency"
import { decodeDisplaySession } from "./display-session"
import { mergeSessionPreservingMeaningfulTitle } from "@/lib/sessionTitles"
import { formatMessage, useI18nStore, type I18nKey, type I18nParams } from "@/lib/i18n/store"
import { sessionEvents } from "@/lib/sessionEvents"
import { refreshSessionTreeChanges } from "@/stores/useSessionTreeChangesStore"
import type { ScopedRevertFile, ScopedRevertSessionTarget, ScopedSessionRevertResult } from "@/lib/opencode/client"

const MESSAGE_REFETCH_LIMIT = 200
const MESSAGE_REFETCH_SKIP_PARTS = new Set(["patch", "step-start", "step-finish"])
const BULK_SESSION_MUTATION_CONCURRENCY = 6
// Archive/unarchive PATCHes are idempotent, so transient runtime unavailability
// (OpenCode restart, proxy socket hang-up, retention-gate 409) is retried
// instead of surfacing as a failed archive. After an OpenCode crash the proxy
// fails fast (503 retryable) for ~9s until the restart is noticed, and the
// runtime is back after ~18s; 9 attempts back off across ~23.5s, and the late
// attempts are additionally held by the server's readiness hold.
const SESSION_ARCHIVE_MUTATION_ATTEMPTS = 9
const REMOVAL_ABORT_TIMEOUT_MS = 5_000
const DEFAULT_SESSION_ARCHIVE_TIMING = {
  connectionGraceMs: 15_000,
  retryDelayMs: 500,
  retryMaxDelayMs: 4_000,
}
let sessionArchiveTiming = DEFAULT_SESSION_ARCHIVE_TIMING
export function setSessionArchiveTimingForTests(overrides: Partial<typeof DEFAULT_SESSION_ARCHIVE_TIMING> | null): void {
  sessionArchiveTiming = overrides ? { ...DEFAULT_SESSION_ARCHIVE_TIMING, ...overrides } : DEFAULT_SESSION_ARCHIVE_TIMING
}
const QUEUED_SEND_INTERRUPT_IDLE_WAIT_MS = 300
const QUEUED_SEND_INTERRUPT_IDLE_POLL_MS = 25
let revertTransactionVersion = 0
type UnexpectedAbortReconcileOwner = {
  promise: Promise<void>
  token: symbol
}
const unexpectedAbortReconcileInFlight = new Map<string, UnexpectedAbortReconcileOwner>()
const failedRevertReconcileOwners = new Map<string, symbol>()

const unexpectedAbortReconcileKey = (directory: string | undefined, sessionId: string): string => (
  `${directory ?? ""}\0${sessionId}`
)

function createAbortError(): Error {
  if (typeof DOMException !== "undefined") {
    return new DOMException("Aborted", "AbortError")
  }
  const error = new Error("Aborted")
  error.name = "AbortError"
  return error
}

function throwIfAborted(signal?: AbortSignal): void {
  if (signal?.aborted) {
    throw createAbortError()
  }
}

// Reference set by SyncProvider — allows actions to access SDK and stores
let _sdk: OpencodeClient | null = null
let _childStores: ChildStoreManager | null = null
let _getDirectory: () => string = () => ""
let _optimisticAdd: ((input: { sessionID: string; message: Message; parts: Part[]; directory?: string | null }) => void) | null = null
let _optimisticRemove: ((input: { sessionID: string; messageID: string; directory?: string | null }) => void) | null = null

export function setActionRefs(
  sdk: OpencodeClient,
  childStores: ChildStoreManager,
  getDirectory: () => string,
) {
  _sdk = sdk
  _childStores = childStores
  _getDirectory = getDirectory
}

export function clearActionRefs(childStores: ChildStoreManager): boolean {
  if (_childStores !== childStores) return false
  _sdk = null
  _childStores = null
  _getDirectory = () => ""
  _optimisticAdd = null
  _optimisticRemove = null
  failedRevertReconcileOwners.clear()
  return true
}

export function releaseSessionActionDirectory(directory: string): void {
  if (!directory) return
  const prefix = `${directory}\0`
  for (const key of unexpectedAbortReconcileInFlight.keys()) {
    if (key.startsWith(prefix)) {
      unexpectedAbortReconcileInFlight.delete(key)
    }
  }
  for (const key of failedRevertReconcileOwners.keys()) {
    if (key.startsWith(prefix)) {
      failedRevertReconcileOwners.delete(key)
    }
  }
}

export function releaseSessionActionSession(directory: string, sessionId: string): void {
  if (!directory || !sessionId) return
  unexpectedAbortReconcileInFlight.delete(unexpectedAbortReconcileKey(directory, sessionId))
  failedRevertReconcileOwners.delete(unexpectedAbortReconcileKey(directory, sessionId))
}

export function setOptimisticRefs(
  add: (input: { sessionID: string; message: Message; parts: Part[]; directory?: string | null }) => void,
  remove: (input: { sessionID: string; messageID: string; directory?: string | null }) => void,
) {
  _optimisticAdd = add
  _optimisticRemove = remove
}

function sdk() {
  if (!_sdk) throw new Error("SDK not initialized — is SyncProvider mounted?")
  return _sdk
}

// Re-abort executor for the abort-retry guard: when a stopped session's
// server-side retry loop fires another attempt, the guard re-issues abort at
// the moment it can actually take effect (an in-flight request exists).
setAbortGuardExecutor(async (sessionId, directory) => {
  if (!_sdk) return
  const targetDirectory = directory || getSessionDirectory(sessionId)
  // A live question means a turn is waiting on the user; re-aborting would kill
  // it and orphan the question. Orphans left by the stopped turn itself do not
  // count, so zombie retry attempts are still cancelled.
  if (getSyncLiveQuestionCountAnyDirectory(sessionId) > 0) return
  postAbortRequestedMark(sessionId, targetDirectory)
  await _sdk.session.abort(
    { sessionID: sessionId, directory: targetDirectory },
    abortSourceHeaders("abort_guard"),
  )
})

function directoryStore(directory?: string) {
  if (!_childStores) throw new Error("Child stores not initialized")
  const d = directory || _getDirectory()
  if (!d) throw new Error("No current directory")
  return _childStores.ensureChild(d)
}

function dir() {
  return _getDirectory() || undefined
}

function connectionLostError(): Error {
  const { hasEverConnected, lastDisconnectReason, localServerStopped } = useConfigStore.getState()
  if (localServerStopped) {
    const { dictionary } = useI18nStore.getState()
    return new Error(`${formatMessage(dictionary, "connection.localServerStopped.title")}. ${formatMessage(dictionary, "connection.localServerStopped.description")}`)
  }
  const suffix = lastDisconnectReason
    ? ` (${lastDisconnectReason})`
    : hasEverConnected
      ? ""
      : " (never connected)"
  return new Error(`Connection lost${suffix}. Please wait for reconnection.`)
}

// Wait briefly for the pipeline to re-establish connection before failing a
// send. Transient reconnects (heartbeat race, WS→SSE fallback, brief network
// blip) otherwise surface as a hard "Connection lost" toast even though the
// pipeline recovers within a second. While waiting, run bounded health probes
// inside the same grace window so stale disconnected state can recover quickly.
const CONNECTION_GRACE_MS = 2000
export async function waitForConnectionOrThrow(graceMs: number = CONNECTION_GRACE_MS): Promise<void> {
  const deadline = Date.now() + graceMs
  while (Date.now() < deadline) {
    if (useConfigStore.getState().isConnected) return
    const remainingMs = deadline - Date.now()
    if (remainingMs <= 0) break
    if (await useConfigStore.getState().probeConnection({ timeoutMs: Math.min(500, remainingMs) })) return
    const sleepMs = Math.min(100, deadline - Date.now())
    if (sleepMs > 0) {
      await new Promise((resolve) => setTimeout(resolve, sleepMs))
    }
  }
  throw connectionLostError()
}

function getSessionDirectory(sessionId: string): string | undefined {
  return getSessionUIStore().getState().getDirectoryForSession(sessionId) || dir()
}

const mirrorSessionIntoDirectoryStore = (session: Session, directory: string | undefined): void => {
  if (!directory || !_childStores) return
  const store = _childStores.children.get(directory)
  if (!store) return

  store.setState((state) => {
    const result = Binary.search(state.session, session.id, (candidate) => candidate.id)
    if (result.found) {
      const current = state.session[result.index]
      const merged = isStrictlyOlderSession(session, current)
        ? retainSessionLifecycle(mergeSessionPreservingMeaningfulTitle(session, current), session)
        : mergeSessionLifecycle(current, mergeSessionPreservingMeaningfulTitle(current, {
            ...current,
            ...session,
            time: { ...current.time, ...session.time },
          } as Session))
      if (areSessionRecordsEqual(current, merged)) return state
      const next = [...state.session]
      next[result.index] = merged
      return { session: next }
    }

    const next = [...state.session]
    next.splice(result.index, 0, session)
    return {
      session: next,
      ...(!session.parentID ? { sessionTotal: state.sessionTotal + 1 } : {}),
    }
  })
}

function getSessionStatusForAction(sessionId: string, directoryOverride?: string) {
  try {
    return directoryStore(directoryOverride).getState().session_status[sessionId]
  } catch {
    return undefined
  }
}

function hasPendingSessionRevert(store: StoreApi<DirectoryStore>, sessionId: string): boolean {
  return store.getState().revert_transaction[sessionId]?.status === "pending"
}

export function assertSessionRevertMutationAllowed(
  sessionId: string,
  directoryOverride: string | undefined,
  mutation: "send" | "undo" | "redo",
): void {
  const store = directoryStore(directoryOverride)
  if (!hasPendingSessionRevert(store, sessionId)) return
  throw new Error(`Cannot ${mutation} while this chat is being reverted`)
}

async function waitForSessionIdleAfterQueuedInterrupt(sessionId: string, directoryOverride?: string): Promise<void> {
  const deadline = Date.now() + QUEUED_SEND_INTERRUPT_IDLE_WAIT_MS
  while (Date.now() < deadline) {
    const status = getSessionStatusForAction(sessionId, directoryOverride)
    if (!status || status.type === "idle") return

    const sleepMs = Math.min(QUEUED_SEND_INTERRUPT_IDLE_POLL_MS, Math.max(0, deadline - Date.now()))
    if (sleepMs <= 0) return
    await new Promise((resolve) => setTimeout(resolve, sleepMs))
  }
}

function getLatestAssistantMessageId(sessionId: string, directoryOverride?: string): string | undefined {
  try {
    const messages = directoryStore(directoryOverride).getState().message[sessionId] ?? []
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      const message = messages[index]
      if (message?.role === "assistant" && typeof message.id === "string" && message.id.length > 0) {
        return message.id
      }
    }
  } catch {
    return undefined
  }
  return undefined
}

function getRestorableText(parts: Part[]): string {
  const textParts = parts.filter((part) => part.type === "text" && !isSyntheticPart(part))
  return textParts
    .map((part: Record<string, unknown>) => (part as { text?: string }).text || (part as { content?: string }).content || "")
    .join("\n")
    .trim()
}

function getRestorableFileAttachments(parts: Part[]): RestoredAttachment[] {
  const attachments: RestoredAttachment[] = []
  for (const part of parts) {
    if (part.type !== "file" || isSyntheticPart(part)) continue
    const record = part as Record<string, unknown>
    const url = typeof record.url === "string" ? record.url.trim() : ""
    const filename = typeof record.filename === "string" ? record.filename.trim() : ""
    if (!url || !filename) continue
    const mimeType = typeof record.mime === "string" && record.mime.trim()
      ? record.mime.trim()
      : "application/octet-stream"
    attachments.push({ url, mimeType, filename })
  }
  return attachments
}

function restoreUserMessageInput(sessionId: string, parts: Part[], messageText: string): void {
  const attachments = getRestorableFileAttachments(parts)
  if (!messageText && attachments.length === 0) return

  const input = useInputStore.getState()
  input.replaceRestoredAttachmentsForTarget(getSessionComposerTargetKey(sessionId), attachments)
  if (messageText) {
    input.setPendingInputText(messageText, "replace")
  }
}

function queueRevertedUserMessageInput(
  sessionId: string,
  parts: Part[],
  messageText: string,
  expectedComposerRevision: number,
): void {
  const attachments = getRestorableFileAttachments(parts)
  if (!messageText && attachments.length === 0) return
  useInputStore.getState().queueRestoredInput({
    sessionId,
    text: messageText,
    attachments,
    expectedComposerRevision,
  })
}

type AbortDisplayReason = "manual" | "steered"

function markSessionAbort(sessionId: string, reason: AbortDisplayReason, messageId?: string): void {
  getSessionUIStore().setState((state) => {
    const flags = new Map(state.sessionAbortFlags)
    const record: { timestamp: number; acknowledged: boolean; reason: AbortDisplayReason; id?: string } = {
      reason,
      timestamp: Date.now(),
      acknowledged: false,
    }
    if (messageId) {
      record.id = messageId
    }
    flags.set(sessionId, record)
    return { sessionAbortFlags: flags }
  })
}

function markManualAbort(sessionId: string, messageId?: string): void {
  markSessionAbort(sessionId, "manual", messageId)
}

function postAbortRequestedMark(sessionId: string, directory?: string): void {
  postTurnTimingMark({
    sessionId,
    assistantMessageId: getLatestAssistantMessageId(sessionId, directory),
    mark: "cursor_abort_requested",
    directory,
    metadata: { source: "user_abort" },
  })
}

type RevertCommitRollback = {
  sessionIndex: number
  previousRevert: Session["revert"] | undefined
  hadPreviousRevert: boolean
  previousTransaction: RevertTransaction | undefined
  committedMessageID?: string
}

function commitRevertBeforeNewSend(
  store: StoreApi<DirectoryStore>,
  sessionId: string,
): RevertCommitRollback | null {
  const state = store.getState()
  const sessionIndex = state.session.findIndex((session) => session.id === sessionId)
  const session = sessionIndex >= 0
    ? state.session[sessionIndex] as Session & { revert?: unknown }
    : undefined
  const hadPreviousRevert = Boolean(session && Object.prototype.hasOwnProperty.call(session, "revert"))
  const previousRevert = session?.revert
  const previousTransaction = state.revert_transaction[sessionId]

  if (!hadPreviousRevert && !previousTransaction) {
    return null
  }

  const patch: Partial<DirectoryStore> = {}
  if (sessionIndex >= 0 && hadPreviousRevert) {
    const sessions = [...state.session]
    const nextSession = { ...sessions[sessionIndex] } as Session & { revert?: unknown }
    delete nextSession.revert
    sessions[sessionIndex] = nextSession
    patch.session = sessions
  }

  if (previousTransaction) {
    const revertTransactions = { ...state.revert_transaction }
    delete revertTransactions[sessionId]
    patch.revert_transaction = revertTransactions
  }

  store.setState(patch)

  return {
    sessionIndex,
    previousRevert,
    hadPreviousRevert,
    previousTransaction,
    committedMessageID: previousTransaction?.messageID
      ?? (typeof previousRevert?.messageID === "string" ? previousRevert.messageID : undefined),
  }
}

function rollbackRevertCommit(
  store: StoreApi<DirectoryStore>,
  sessionId: string,
  rollback: RevertCommitRollback | null,
): void {
  if (!rollback) {
    return
  }

  const state = store.getState()
  const currentTransaction = state.revert_transaction[sessionId]
  if (currentTransaction && currentTransaction !== rollback.previousTransaction) {
    return
  }
  const patch: Partial<DirectoryStore> = {}
  if (rollback.sessionIndex >= 0 && state.session[rollback.sessionIndex]?.id === sessionId) {
    const sessions = [...state.session]
    const restored = { ...sessions[rollback.sessionIndex] } as Session & { revert?: unknown }
    if (rollback.hadPreviousRevert) {
      restored.revert = rollback.previousRevert
    } else {
      delete restored.revert
    }
    sessions[rollback.sessionIndex] = restored
    patch.session = sessions
  }

  const revertTransactions = { ...state.revert_transaction }
  if (rollback.previousTransaction) {
    revertTransactions[sessionId] = rollback.previousTransaction
  } else {
    delete revertTransactions[sessionId]
  }
  patch.revert_transaction = revertTransactions

  store.setState(patch)
}

type OptimisticSessionRemovalSnapshot = {
  directory: string
  session: Session[]
}

type OptimisticSessionUnarchiveEntry = {
  sessionId: string
  original: Session
  optimistic: Session
}

type OptimisticSessionUnarchiveSnapshot = {
  directory: string
  entries: OptimisticSessionUnarchiveEntry[]
}

export type SessionMutationFailure = {
  sessionId: string
  message: string
  status?: number
  code?: string
  retryable?: boolean
}
export type DeleteSessionsResult = {
  deletedIds: string[]
  failedIds: string[]
  failures: SessionMutationFailure[]
}
export type ArchiveSessionsResult = {
  archivedIds: string[]
  failedIds: string[]
  failures: SessionMutationFailure[]
}
export type UnarchiveSessionsResult = {
  unarchivedIds: string[]
  failedIds: string[]
  failures: SessionMutationFailure[]
}
type SessionWithHierarchy = Session & {
  parentID?: string | null
  directory?: string | null
  project?: { worktree?: string | null } | null
}

async function runWithConcurrency<T, R>(
  items: T[],
  concurrency: number,
  worker: (item: T) => Promise<R>,
): Promise<R[]> {
  const results: R[] = new Array(items.length)
  let nextIndex = 0

  const workers = Array.from({ length: Math.min(concurrency, items.length) }, async () => {
    while (nextIndex < items.length) {
      const index = nextIndex
      nextIndex += 1
      results[index] = await worker(items[index])
    }
  })

  await Promise.all(workers)
  return results
}

const uniqueSessionIds = (sessionIds: Iterable<string>): string[] => {
  const ids: string[] = []
  const seen = new Set<string>()
  for (const id of sessionIds) {
    if (!id || seen.has(id)) {
      continue
    }
    seen.add(id)
    ids.push(id)
  }
  return ids
}

function getSessionDirectoryFromSnapshot(session: Session): string | null {
  const snapshot = session as SessionWithHierarchy
  return snapshot.directory ?? snapshot.project?.worktree ?? null
}

function collectKnownSessionHierarchy(): {
  sessions: Session[]
  directoryById: Map<string, string>
} {
  const sessionsById = new Map<string, Session>()
  const directoryById = new Map<string, string>()

  const addSession = (session: Session, directory?: string | null) => {
    if (!sessionsById.has(session.id)) {
      sessionsById.set(session.id, session)
    }
    const snapshotDirectory = getSessionDirectoryFromSnapshot(session)
    const resolvedDirectory = directory ?? snapshotDirectory
    if (resolvedDirectory && !directoryById.has(session.id)) {
      directoryById.set(session.id, resolvedDirectory)
    }
  }

  if (_childStores) {
    for (const [directory, store] of _childStores.children) {
      for (const session of store.getState().session) {
        addSession(session, directory)
      }
    }
  }

  const globalState = useGlobalSessionsStore.getState()
  for (const session of globalState.activeSessions ?? []) {
    addSession(session)
  }
  for (const session of globalState.archivedSessions ?? []) {
    addSession(session)
  }

  return { sessions: Array.from(sessionsById.values()), directoryById }
}

export function getSessionIdsWithDescendants(sessionIds: string[]): string[] {
  const selectedIds = uniqueSessionIds(sessionIds)
  if (selectedIds.length === 0) {
    return []
  }

  // Keep the hierarchy lookup in the sync layer instead of the sidebar so all
  // session-switch paths share the same loaded-session source of truth.
  const { sessions } = collectKnownSessionHierarchy()
  const childrenByParentId = new Map<string, string[]>()
  for (const session of sessions) {
    const parentID = (session as SessionWithHierarchy).parentID
    if (!parentID) {
      continue
    }
    const children = childrenByParentId.get(parentID) ?? []
    children.push(session.id)
    childrenByParentId.set(parentID, children)
  }

  const expandedIds: string[] = []
  const seen = new Set<string>()
  const visiting = new Set<string>()
  const visit = (sessionId: string) => {
    if (seen.has(sessionId)) {
      return
    }
    expandedIds.push(sessionId)
    seen.add(sessionId)
    if (visiting.has(sessionId)) {
      return
    }
    visiting.add(sessionId)
    for (const childId of childrenByParentId.get(sessionId) ?? []) {
      visit(childId)
    }
    visiting.delete(sessionId)
  }

  for (const sessionId of selectedIds) {
    visit(sessionId)
  }

  return expandedIds
}

function expandSessionIdsWithDescendants(sessionIds: string[]): {
  ids: string[]
  directoryById: Map<string, string>
} {
  const ids = getSessionIdsWithDescendants(sessionIds)
  if (ids.length === 0) {
    return { ids: [], directoryById: new Map() }
  }

  const { directoryById } = collectKnownSessionHierarchy()
  return { ids, directoryById }
}

function getSessionDepths(sessionIds: Iterable<string>): Map<string, number> {
  const idSet = new Set(sessionIds)
  if (idSet.size === 0) {
    return new Map()
  }

  const { sessions } = collectKnownSessionHierarchy()
  const parentById = new Map<string, string>()
  for (const session of sessions) {
    const parentID = (session as SessionWithHierarchy).parentID
    if (parentID) {
      parentById.set(session.id, parentID)
    }
  }

  const depthById = new Map<string, number>()
  const resolveDepth = (sessionId: string, visiting: Set<string>): number => {
    const cached = depthById.get(sessionId)
    if (cached !== undefined) {
      return cached
    }
    if (visiting.has(sessionId)) {
      return 0
    }

    visiting.add(sessionId)
    const parentID = parentById.get(sessionId)
    const depth = parentID ? resolveDepth(parentID, visiting) + 1 : 0
    visiting.delete(sessionId)
    depthById.set(sessionId, depth)
    return depth
  }

  for (const sessionId of idSet) {
    resolveDepth(sessionId, new Set())
  }

  return depthById
}

function getKnownSessionSnapshots(sessionIds: Iterable<string>): Session[] {
  const idSet = new Set(sessionIds)
  if (idSet.size === 0) {
    return []
  }

  const { sessions } = collectKnownSessionHierarchy()
  const snapshots: Session[] = []
  const seen = new Set<string>()
  for (const session of sessions) {
    if (!idSet.has(session.id) || seen.has(session.id)) {
      continue
    }
    seen.add(session.id)
    snapshots.push(session)
  }
  return snapshots
}

function filterSnapshotsById(snapshots: Session[], ids: Iterable<string>): Session[] {
  const idSet = new Set(ids)
  if (idSet.size === 0) {
    return []
  }
  return snapshots.filter((session) => idSet.has(session.id))
}

function markSnapshotUnarchived(session: Session): Session {
  const time = { ...session.time }
  delete time.archived
  return { ...session, time }
}

function markSnapshotsUnarchived(snapshots: Session[]): Session[] {
  return snapshots.map(markSnapshotUnarchived)
}

function getSessionDirectoryForMutation(sessionId: string, knownDirectoryById?: Map<string, string>): string | undefined {
  return knownDirectoryById?.get(sessionId) ?? getSessionDirectory(sessionId)
}

function optimisticallyUnarchiveDirectorySessions(
  sessionIds: string[],
  knownDirectoryById: Map<string, string | undefined>,
): OptimisticSessionUnarchiveSnapshot[] {
  if (!_childStores || sessionIds.length === 0) {
    return []
  }

  const pendingIds = new Set(sessionIds)
  const idsByDirectory = new Map<string, Set<string>>()
  const snapshots: OptimisticSessionUnarchiveSnapshot[] = []

  for (const sessionId of sessionIds) {
    const directory = knownDirectoryById.get(sessionId)
    if (!directory) {
      continue
    }
    const ids = idsByDirectory.get(directory) ?? new Set<string>()
    ids.add(sessionId)
    idsByDirectory.set(directory, ids)
  }

  const unarchiveInDirectory = (directory: string, ids: Set<string>) => {
    const store = _childStores?.children.get(directory)
    if (!store || ids.size === 0) {
      return
    }

    const current = store.getState().session
    let next = current
    const entries: OptimisticSessionUnarchiveEntry[] = []

    for (let index = 0; index < current.length; index += 1) {
      const session = current[index]
      if (!ids.has(session.id)) {
        continue
      }

      pendingIds.delete(session.id)
      if (!session.time?.archived) {
        continue
      }

      if (next === current) {
        next = [...current]
      }
      const optimistic = markSnapshotUnarchived(session)
      next[index] = optimistic
      entries.push({ sessionId: session.id, original: session, optimistic })
    }

    if (next === current) {
      return
    }

    store.setState({ session: next })
    snapshots.push({ directory, entries })
  }

  for (const [directory, ids] of idsByDirectory) {
    unarchiveInDirectory(directory, ids)
  }

  if (pendingIds.size > 0) {
    for (const [directory, store] of _childStores.children) {
      const idsInDirectory = new Set<string>()
      for (const session of store.getState().session) {
        if (pendingIds.has(session.id)) {
          idsInDirectory.add(session.id)
        }
      }
      unarchiveInDirectory(directory, idsInDirectory)
      if (pendingIds.size === 0) {
        break
      }
    }
  }

  return snapshots
}

function restoreOptimisticallyUnarchivedDirectorySessions(
  snapshots: OptimisticSessionUnarchiveSnapshot[],
  sessionIds: Iterable<string>,
): void {
  if (!_childStores || snapshots.length === 0) {
    return
  }

  const ids = new Set(sessionIds)
  if (ids.size === 0) {
    return
  }

  for (const snapshot of snapshots) {
    const store: StoreApi<DirectoryStore> | undefined = _childStores.children.get(snapshot.directory)
    if (!store) {
      continue
    }

    const current: Session[] = store.getState().session
    let next = current
    for (const entry of snapshot.entries) {
      if (!ids.has(entry.sessionId)) {
        continue
      }
      const index = current.findIndex((session) => session.id === entry.sessionId)
      if (index < 0 || current[index] !== entry.optimistic) {
        continue
      }
      if (next === current) {
        next = [...current]
      }
      next[index] = entry.original
    }

    if (next !== current) {
      store.setState({ session: next })
    }
  }
}

function optimisticRemoveSessions(
  sessionIds: string[],
  knownDirectoryById?: Map<string, string>,
): OptimisticSessionRemovalSnapshot[] {
  if (!_childStores || sessionIds.length === 0) {
    return []
  }

  const pendingIds = new Set(sessionIds)
  const snapshots: OptimisticSessionRemovalSnapshot[] = []
  const idsByDirectory = new Map<string, Set<string>>()

  for (const sessionId of sessionIds) {
    const directory = getSessionDirectoryForMutation(sessionId, knownDirectoryById) || _getDirectory()
    if (!directory) {
      continue
    }
    const ids = idsByDirectory.get(directory) ?? new Set<string>()
    ids.add(sessionId)
    idsByDirectory.set(directory, ids)
  }

  const removeFromDirectory = (directory: string, ids: Set<string>) => {
    if (ids.size === 0) {
      return
    }
    const store = _childStores?.ensureChild(directory)
    if (!store) {
      return
    }
    const current = store.getState().session
    const next = current.filter((session) => !ids.has(session.id))
    if (next.length === current.length) {
      return
    }
    snapshots.push({ directory, session: current })
    for (const session of current) {
      if (ids.has(session.id)) {
        pendingIds.delete(session.id)
      }
    }
    store.setState({ session: next })
  }

  for (const [directory, ids] of idsByDirectory) {
    try {
      removeFromDirectory(directory, ids)
    } catch {
      // A child store can disappear during directory changes. Fall through to
      // the cross-store search below so rollback remains best-effort.
    }
  }

  if (pendingIds.size > 0) {
    for (const [directory, store] of _childStores.children.entries()) {
      const idsInDirectory = new Set<string>()
      const current = store.getState().session
      for (const session of current) {
        if (pendingIds.has(session.id)) {
          idsInDirectory.add(session.id)
        }
      }
      if (idsInDirectory.size === 0) {
        continue
      }
      removeFromDirectory(directory, idsInDirectory)
      if (pendingIds.size === 0) {
        break
      }
    }
  }

  return snapshots
}

function restoreOptimisticallyRemovedSessions(
  snapshots: OptimisticSessionRemovalSnapshot[],
  sessionIds: Iterable<string>,
) {
  if (!_childStores || snapshots.length === 0) {
    return
  }

  const ids = new Set(sessionIds)
  if (ids.size === 0) {
    return
  }

  for (const snapshot of snapshots) {
    const sessionsToRestore = snapshot.session.filter((session) => ids.has(session.id))
    if (sessionsToRestore.length === 0) {
      continue
    }

    try {
      const store = _childStores.ensureChild(snapshot.directory)
      const next = [...store.getState().session]
      let changed = false
      for (const session of sessionsToRestore) {
        const result = Binary.search(next, session.id, (candidate) => candidate.id)
        if (result.found) {
          continue
        }
        Binary.insert(next, session, (candidate) => candidate.id)
        changed = true
      }
      if (changed) {
        store.setState({ session: next })
      }
    } catch {
      // The directory store may have been disposed since the optimistic update.
      // Authoritative sync/global refresh will repair that state.
    }
  }
}

async function mutateSessionsInParallel(
  sessionIds: string[],
  mutate: (sessionId: string) => Promise<void>,
  logLabel: string,
): Promise<{ successfulIds: string[]; failedIds: string[]; failures: SessionMutationFailure[] }> {
  const results = await runWithConcurrency(
    sessionIds,
    BULK_SESSION_MUTATION_CONCURRENCY,
    async (sessionId) => {
      try {
        await mutate(sessionId)
        return { sessionId, ok: true as const }
      } catch (error) {
        console.error(`[session-actions] ${logLabel} failed for ${sessionId}`, error)
        return {
          sessionId,
          ok: false as const,
          failure: createSessionMutationFailure(sessionId, error),
        }
      }
    },
  )

  const successfulIds: string[] = []
  const failedIds: string[] = []
  const failures: SessionMutationFailure[] = []
  for (const result of results) {
    if (result.ok) {
      successfulIds.push(result.sessionId)
    } else {
      failedIds.push(result.sessionId)
      failures.push(result.failure)
    }
  }
  return { successfulIds, failedIds, failures }
}

async function abortWorkingSessionsBeforeRemoval(
  sessionIds: string[],
  knownDirectoryById?: Map<string, string>,
  source: AbortSource = "session_removal",
): Promise<void> {
  if (!_childStores || sessionIds.length === 0) {
    return
  }

  const depthById = getSessionDepths(sessionIds)
  const idsByDepth = new Map<number, string[]>()
  for (const sessionId of sessionIds) {
    const depth = depthById.get(sessionId) ?? 0
    const ids = idsByDepth.get(depth) ?? []
    ids.push(sessionId)
    idsByDepth.set(depth, ids)
  }

  const depths = Array.from(idsByDepth.keys()).sort((a, b) => b - a)
  for (const depth of depths) {
    for (const sessionId of idsByDepth.get(depth) ?? []) {
      const directory = getSessionDirectoryForMutation(sessionId, knownDirectoryById)
      if (!directory) {
        continue
      }

      let store: StoreApi<DirectoryStore>
      try {
        store = directoryStore(directory)
      } catch {
        continue
      }

      const state = store.getState()
      const status = state.session_status[sessionId]
      const isWorking = isSessionWorkingFromState({
        status,
        permissions: state.permission[sessionId] ?? [],
        messages: state.message[sessionId] ?? [],
      })
      if (!isWorking) {
        continue
      }

      try {
        postAbortRequestedMark(sessionId, directory)
        registerManualAbortGuard(sessionId, directory, status)
        // Best-effort: a hung abort must not stall the archive/delete behind it.
        await sdk().session.abort({ sessionID: sessionId, directory }, {
          signal: AbortSignal.timeout(REMOVAL_ABORT_TIMEOUT_MS),
          ...abortSourceHeaders(source),
        })
        markManualAbort(sessionId, getLatestAssistantMessageId(sessionId, directory))
      } catch (error) {
        clearAbortGuard(sessionId)
        console.error(`[session-actions] abort before removal failed for ${sessionId}`, error)
      }
    }
  }
}

async function mutateSessionsInDepthOrder(
  sessionIds: string[],
  depthById: Map<string, number>,
  mutate: (sessionId: string) => Promise<void>,
  logLabel: string,
): Promise<{ successfulIds: string[]; failedIds: string[]; failures: SessionMutationFailure[] }> {
  const idsByDepth = new Map<number, string[]>()
  for (const sessionId of sessionIds) {
    const depth = depthById.get(sessionId) ?? 0
    const ids = idsByDepth.get(depth) ?? []
    ids.push(sessionId)
    idsByDepth.set(depth, ids)
  }

  const successful = new Set<string>()
  const failed = new Set<string>()
  const failuresById = new Map<string, SessionMutationFailure>()
  const depths = Array.from(idsByDepth.keys()).sort((a, b) => b - a)
  for (const depth of depths) {
    const idsAtDepth = idsByDepth.get(depth) ?? []
    const result = await mutateSessionsInParallel(idsAtDepth, mutate, logLabel)
    result.successfulIds.forEach((sessionId) => successful.add(sessionId))
    result.failedIds.forEach((sessionId) => failed.add(sessionId))
    result.failures.forEach((failure) => failuresById.set(failure.sessionId, failure))
  }

  return {
    successfulIds: sessionIds.filter((sessionId) => successful.has(sessionId)),
    failedIds: sessionIds.filter((sessionId) => failed.has(sessionId)),
    failures: sessionIds.flatMap((sessionId) => {
      const failure = failuresById.get(sessionId)
      return failure ? [failure] : []
    }),
  }
}

function getSessionReplyClient(sessionId?: string): OpencodeClient {
  const directory = sessionId
    ? getSessionUIStore().getState().getDirectoryForSession(sessionId)
    : null
  if (directory) {
    return opencodeClient.getScopedSdkClient(directory)
  }
  return sdk()
}

function resolveDirectoryForBlockingRequest(
  type: "permission" | "question",
  sessionId: string,
  requestId: string,
): string | null {
  const stores = _childStores
  if (!stores || !requestId) {
    return null
  }

  for (const [directory, store] of stores.children) {
    const state = store.getState()
    const requestMap = type === "permission" ? state.permission : state.question
    for (const requests of Object.values(requestMap) as Array<Array<{ id: string }> | undefined>) {
      if (requests?.some((request) => request.id === requestId)) {
        return directory
      }
    }
  }

  const sessionDirectory = getSessionUIStore().getState().getDirectoryForSession(sessionId)
  if (sessionDirectory) {
    return sessionDirectory
  }

  for (const [directory, store] of stores.children) {
    const state = store.getState()
    if (
      state.session.some((session) => session.id === sessionId)
      || Object.prototype.hasOwnProperty.call(state.message, sessionId)
      || Object.prototype.hasOwnProperty.call(state.session_status ?? {}, sessionId)
      || Object.prototype.hasOwnProperty.call(state.permission ?? {}, sessionId)
      || Object.prototype.hasOwnProperty.call(state.question ?? {}, sessionId)
    ) {
      return directory
    }
  }

  return null
}

function getRequestReplyClient(
  type: "permission" | "question",
  sessionId: string,
  requestId: string,
): OpencodeClient {
  const requestDirectory = resolveDirectoryForBlockingRequest(type, sessionId, requestId)
  if (requestDirectory) {
    return opencodeClient.getScopedSdkClient(requestDirectory)
  }
  return getSessionReplyClient(sessionId)
}

function getQuestionReplyTarget(
  sessionId: string,
  requestId: string,
): { client: OpencodeClient; directory: string | undefined } {
  const directory = resolveDirectoryForBlockingRequest("question", sessionId, requestId)
    || getSessionDirectory(sessionId)
    || dir()
  return {
    client: directory ? opencodeClient.getScopedSdkClient(directory) : sdk(),
    directory,
  }
}

// ---------------------------------------------------------------------------
// Session CRUD
// ---------------------------------------------------------------------------

let lastCreateSessionError: unknown = null

export function consumeLastCreateSessionError(): unknown {
  const error = lastCreateSessionError
  lastCreateSessionError = null
  return error
}

type SessionCreatePayload = {
  directory?: string
  title?: string
  parentID?: string
}

type SessionCreateResult = {
  data?: Session | null
  error?: unknown
  response?: {
    status?: number
  }
}

function readErrorStatus(error: unknown): number | undefined {
  if (!error || typeof error !== "object") {
    return undefined
  }
  const candidate = error as {
    status?: unknown
    response?: { status?: unknown }
    cause?: { status?: unknown; response?: { status?: unknown } }
  }
  const status = candidate.status
    ?? candidate.response?.status
    ?? candidate.cause?.status
    ?? candidate.cause?.response?.status
  return typeof status === "number" ? status : undefined
}

function stringifyErrorMessage(error: unknown): string {
  if (error instanceof Error && error.message) {
    return error.message
  }
  // Server error bodies are shaped `{ error: "…" }` — getSdkErrorMessage reads
  // nested `.error`/`.message` and never renders "[object Object]".
  return getSdkErrorMessage(error)
}

function createSessionMutationFailure(sessionId: string, error: unknown): SessionMutationFailure {
  const status = readErrorStatus(error)
  const details = error && typeof error === "object" ? error : undefined
  return {
    sessionId,
    message: stringifyErrorMessage(error),
    ...(status !== undefined ? { status } : {}),
    ...(details && "code" in details && typeof details.code === "string" ? { code: details.code } : {}),
    ...(details && "retryable" in details && typeof details.retryable === "boolean" ? { retryable: details.retryable } : {}),
  }
}

export function createSessionCreateError(error: unknown, status?: number): Error {
  return createSdkMutationError("session.create", error, status)
}

// Normalize a resolved SDK error body into an Error that keeps the HTTP status
// and the server's code/retryable/restarting hints for retry classification.
function createSdkMutationError(label: string, error: unknown, status?: number): Error {
  const message = stringifyErrorMessage(error)
  const formatted = new Error(status ? `${label} failed (${status}): ${message}` : `${label} failed: ${message}`)
  if (status !== undefined) {
    (formatted as Error & { status?: number }).status = status
  }
  if (error && typeof error === "object") {
    const details = error as { code?: unknown; retryable?: unknown; restarting?: unknown }
    const annotated = formatted as Error & {
      code?: string
      retryable?: boolean
      restarting?: boolean
    }
    if (typeof details.code === "string") annotated.code = details.code
    if (typeof details.retryable === "boolean") annotated.retryable = details.retryable
    if (typeof details.restarting === "boolean") annotated.restarting = details.restarting
  }
  return formatted
}

function isRetryableSessionMutationError(error: unknown): boolean {
  if (error && typeof error === "object" && (error as { retryable?: unknown }).retryable === false) {
    return false
  }
  if (isTransientError(error)) {
    return true
  }
  if (!error || typeof error !== "object") {
    return false
  }
  const details = error as { status?: unknown; retryable?: unknown; restarting?: unknown }
  if (details.restarting === true || details.retryable === true) {
    return true
  }
  // 409 is the companion retention gate (`session_retention_in_progress`).
  return details.status === 408 || details.status === 409 || details.status === 423 || details.status === 429
}

async function updateSessionArchivedTime(
  sessionId: string,
  directory: string | undefined,
  archived: number,
  label: "archive" | "unarchive",
): Promise<void> {
  await retry(
    async () => {
      const result = await sdk().session.update(
        { sessionID: sessionId, directory, time: { archived } },
      ) as { error?: unknown; response?: { status?: number } }
      if (result?.error !== undefined && result.error !== null) {
        throw createSdkMutationError(label, result.error, result.response?.status ?? readErrorStatus(result.error))
      }
    },
    {
      attempts: SESSION_ARCHIVE_MUTATION_ATTEMPTS,
      delay: sessionArchiveTiming.retryDelayMs,
      factor: 2,
      maxDelay: sessionArchiveTiming.retryMaxDelayMs,
      retryIf: isRetryableSessionMutationError,
    },
  )
}

// Ids whose parent is part of the same cascade. These were pulled in by the
// hierarchy, so stale state for them (already archived, already deleted) must
// not fail the archive of the session the user actually acted on.
function getCascadeDescendantIds(ids: string[]): Set<string> {
  const idSet = new Set(ids)
  const descendants = new Set<string>()
  for (const session of getKnownSessionSnapshots(ids)) {
    const parentID = (session as SessionWithHierarchy).parentID
    if (parentID && idSet.has(parentID)) {
      descendants.add(session.id)
    }
  }
  return descendants
}

export function isTransientSessionCreateError(error: unknown): boolean {
  return isSafeCreationRestart(error)
}

async function createSessionViaSdk(payload: SessionCreatePayload, signal: AbortSignal, attemptId?: string, deadlineAt?: number): Promise<Session> {
  const result = await sdk().session.create(payload, { signal,
    ...(attemptId ? { headers: { 'X-DevRyan-Creation-Attempt': attemptId,
      'X-DevRyan-Creation-Budget-Ms': String(Math.max(1, (deadlineAt ?? Date.now() + 120_000) - Date.now())) } } : {}),
  }) as SessionCreateResult
  if (result.error) {
    throw createSessionCreateError(result.error, result.response?.status ?? readErrorStatus(result.error))
  }
  if (!result.data || typeof result.data.id !== 'string' || !result.data.id) {
    throw createSessionCreateError("returned no data", result.response?.status)
  }
  return result.data
}

export async function createSession(
  title?: string,
  directoryOverride?: string | null,
  parentID?: string | null,
  navigation?: SelectionOptions,
): Promise<Session | null> {
  const expectedNavigationRevision = navigation?.expectedNavigationRevision ?? getRetentionNavigationRevision()
  const session = await createSessionRecord(title, directoryOverride, parentID)
  if (!session) return null

  const sessionDirectory = directoryOverride ?? (session as { directory?: string }).directory ?? null
  getSessionUIStore().getState().setCurrentSession(session.id, sessionDirectory, { ...navigation, expectedNavigationRevision })
  return session
}

export async function createSessionRecord(
  title?: string,
  directoryOverride?: string | null,
  parentID?: string | null,
  options?: { isGitGenerationSession?: boolean; isDraftPrewarmSession?: boolean; signal?: AbortSignal;
    attemptId?: string; deadlineAt?: number; throwOnError?: boolean; onLateSuccess?: (session: Session) => void },
): Promise<Session | null> {
  try {
    lastCreateSessionError = null
    const session = await runSessionCreation(
      (signal) => createSessionViaSdk({
        directory: directoryOverride ?? dir(),
        title,
        parentID: parentID ?? undefined,
      }, signal, options?.attemptId, options?.deadlineAt),
      {
        signal: options?.signal,
        deadlineAt: options?.deadlineAt,
        onLateSuccess: options?.onLateSuccess,
      },
    )

    const sessionDirectory = directoryOverride ?? (session as { directory?: string }).directory ?? null
    // Register hidden-session intent BEFORE upserting into the global store so
    // sidebar/list selectors that filter on `isGitGenerationSession` never see
    // the session even for a frame.
    const isHiddenCreatedSession = options?.isGitGenerationSession === true || options?.isDraftPrewarmSession === true
    if (options?.isGitGenerationSession) {
      registerGitGenerationSession(session.id)
      const removalDirectory = sessionDirectory ?? directoryOverride ?? dir()
      optimisticRemoveSessions(
        [session.id],
        removalDirectory ? new Map([[session.id, removalDirectory]]) : undefined,
      )
    }

    // Pre-populate routing index so SSE events arriving before session.created
    // can be routed to the correct child store.
    if (sessionDirectory) {
      registerSessionDirectory(session.id, sessionDirectory)
      getSessionUIStore().getState().setSessionDirectory(session.id, sessionDirectory)
    }
    getSessionUIStore().getState().markSessionAsDevRyanCreated(session.id)
    if (!isHiddenCreatedSession) {
      useGlobalSessionsStore.getState().upsertSession(session)
    }
    if (!parentID && !options?.isGitGenerationSession) {
      sessionEvents.notifyRootSessionCreated(session.id)
    }
    return session
  } catch (error) {
    if (options?.throwOnError) throw error
    lastCreateSessionError = error
    console.error("[session-actions] createSession failed", error)
    return null
  }
}

// eslint-disable-next-line @typescript-eslint/no-unused-vars
export async function deleteSession(sessionId: string, _options?: Record<string, unknown>): Promise<boolean> {
  const result = await deleteSessions([sessionId])
  return result.deletedIds.includes(sessionId)
}

export async function deleteSessions(sessionIds: string[]): Promise<DeleteSessionsResult> {
  let expectedNavigationRevision = getRetentionNavigationRevision()
  // Deletion cascades like archive/unarchive so parent deletes cannot leave
  // hidden child sessions behind, including when invoked from archived search.
  const { ids, directoryById: knownDirectoryById } = expandSessionIdsWithDescendants(sessionIds)
  if (ids.length === 0) {
    return { deletedIds: [], failedIds: [], failures: [] }
  }

  if (!useConfigStore.getState().isConnected) {
    try {
      await waitForConnectionOrThrow()
    } catch (error) {
      return {
        deletedIds: [],
        failedIds: ids,
        failures: ids.map((sessionId) => createSessionMutationFailure(sessionId, error)),
      }
    }
  }

  const directoryById = new Map(ids.map((sessionId) => [sessionId, getSessionDirectoryForMutation(sessionId, knownDirectoryById)]))
  const depthById = getSessionDepths(ids)
  const sessionSnapshots = getKnownSessionSnapshots(ids)
  await abortWorkingSessionsBeforeRemoval(ids, knownDirectoryById)
  const membershipMutation = beginGlobalSessionMembershipMutation({
    kind: "delete",
    sessionIds: ids,
  })
  const removalSnapshots = optimisticRemoveSessions(ids, knownDirectoryById)
  const ui = getSessionUIStore().getState()
  const previousCurrentSessionId = ui.currentSessionId
  const previousCurrentDirectory = previousCurrentSessionId ? directoryById.get(previousCurrentSessionId) : undefined
  const mayRestoreSelection = !ui.pendingSessionId && expectedNavigationRevision === getRetentionNavigationRevision()
  for (const id of ids) ui.invalidateSessionSelection(id)
  if (mayRestoreSelection) expectedNavigationRevision = getRetentionNavigationRevision()

  const { successfulIds, failedIds, failures } = await mutateSessionsInDepthOrder(
    ids,
    depthById,
    async (sessionId) => {
      await sdk().session.delete(
        { sessionID: sessionId, directory: directoryById.get(sessionId) },
        { throwOnError: true },
      )
    },
    "deleteSession",
  )

  settleGlobalSessionMembershipMutation(membershipMutation, { successfulIds, failedIds })
  restoreOptimisticallyRemovedSessions(removalSnapshots, failedIds)
  useGlobalSessionsStore.getState().restoreSessions(filterSnapshotsById(sessionSnapshots, failedIds))
  if (mayRestoreSelection && previousCurrentSessionId && failedIds.includes(previousCurrentSessionId)) {
    getSessionUIStore().getState().setCurrentSession(previousCurrentSessionId, previousCurrentDirectory ?? null, { expectedNavigationRevision })
  }
  if (successfulIds.length > 0) {
    void queueGlobalSessionsRefreshAfterMutation()
  }

  return { deletedIds: successfulIds, failedIds, failures }
}

/** Delete a session specifying which directory it lives in. Used by agent groups for cross-directory deletes. */
export async function deleteSessionInDirectory(sessionId: string, directory: string): Promise<boolean> {
  if (!_childStores) return false
  await abortWorkingSessionsBeforeRemoval([sessionId], new Map([[sessionId, directory]]))
  const sessionSnapshots = getKnownSessionSnapshots([sessionId])
  const membershipMutation = beginGlobalSessionMembershipMutation({
    kind: "delete",
    sessionIds: [sessionId],
  })
  const store = _childStores.ensureChild(directory)
  const current = store.getState()
  const sessions = [...current.session]
  const result = Binary.search(sessions, sessionId, (s) => s.id)
  let snapshot: Session[] | null = null
  if (result.found) {
    snapshot = current.session
    sessions.splice(result.index, 1)
    store.setState({ session: sessions })
  }
  const ui = getSessionUIStore().getState()
  ui.invalidateSessionSelection(sessionId)
  try {
    await sdk().session.delete(
      { sessionID: sessionId, directory },
      { throwOnError: true },
    )
    settleGlobalSessionMembershipMutation(membershipMutation, {
      successfulIds: [sessionId],
      failedIds: [],
    })
    void queueGlobalSessionsRefreshAfterMutation()
    return true
  } catch (error) {
    console.error("[session-actions] deleteSessionInDirectory failed", error)
    settleGlobalSessionMembershipMutation(membershipMutation, {
      successfulIds: [],
      failedIds: [sessionId],
    })
    if (snapshot) {
      restoreOptimisticallyRemovedSessions([{ directory, session: snapshot }], [sessionId])
    }
    useGlobalSessionsStore.getState().restoreSessions(sessionSnapshots)
    return false
  }
}

export async function archiveSession(sessionId: string): Promise<boolean> {
  const result = await archiveSessions([sessionId])
  return result.archivedIds.includes(sessionId)
}

export async function archiveSessions(sessionIds: string[]): Promise<ArchiveSessionsResult> {
  let expectedNavigationRevision = getRetentionNavigationRevision()
  const { ids: expandedIds, directoryById: knownDirectoryById } = expandSessionIdsWithDescendants(sessionIds)
  const cascadeDescendantIds = getCascadeDescendantIds(expandedIds)
  // A descendant that is already archived needs no request; re-archiving it
  // only adds another chance to fail the whole cascade.
  const alreadyArchivedDescendantIds = new Set(
    getKnownSessionSnapshots(expandedIds)
      .filter((session) => cascadeDescendantIds.has(session.id) && Boolean(session.time?.archived))
      .map((session) => session.id),
  )
  const ids = expandedIds.filter((sessionId) => !alreadyArchivedDescendantIds.has(sessionId))
  if (ids.length === 0) {
    return { archivedIds: [], failedIds: [], failures: [] }
  }

  if (!useConfigStore.getState().isConnected) {
    try {
      await waitForConnectionOrThrow(sessionArchiveTiming.connectionGraceMs)
    } catch (error) {
      const failures = ids.map((sessionId) => createSessionMutationFailure(sessionId, error))
      console.error("[session-actions] archiveSessions skipped: connection unavailable", error)
      return { archivedIds: [], failedIds: ids, failures }
    }
  }

  const archivedAt = Date.now()
  const directoryById = new Map(ids.map((sessionId) => [sessionId, getSessionDirectoryForMutation(sessionId, knownDirectoryById)]))
  const sessionSnapshots = getKnownSessionSnapshots(ids)
  await abortWorkingSessionsBeforeRemoval(ids, knownDirectoryById)
  const membershipMutation = beginGlobalSessionMembershipMutation({
    kind: "archive",
    sessionIds: ids,
    snapshots: sessionSnapshots,
    archivedAt,
  })
  const removalSnapshots = optimisticRemoveSessions(ids, knownDirectoryById)
  const ui = getSessionUIStore().getState()
  const previousCurrentSessionId = ui.currentSessionId
  const previousCurrentDirectory = previousCurrentSessionId ? directoryById.get(previousCurrentSessionId) : undefined
  const mayRestoreSelection = !ui.pendingSessionId && expectedNavigationRevision === getRetentionNavigationRevision()
  for (const id of ids) ui.invalidateSessionSelection(id)
  if (mayRestoreSelection) expectedNavigationRevision = getRetentionNavigationRevision()

  const { successfulIds, failedIds, failures } = await mutateSessionsInParallel(
    ids,
    async (sessionId) => {
      try {
        await updateSessionArchivedTime(sessionId, directoryById.get(sessionId), archivedAt, "archive")
      } catch (error) {
        // A cascaded child the runtime no longer has is already out of the
        // active list; the post-mutation global refresh reconciles it.
        if (cascadeDescendantIds.has(sessionId) && readErrorStatus(error) === 404) {
          return
        }
        throw error
      }
    },
    "archiveSession",
  )

  settleGlobalSessionMembershipMutation(membershipMutation, { successfulIds, failedIds })
  if (successfulIds.length > 0) {
    for (const sessionId of successfulIds) {
      markArchived(sessionId, directoryById.get(sessionId))
    }
  }
  restoreOptimisticallyRemovedSessions(removalSnapshots, failedIds)
  useGlobalSessionsStore.getState().restoreSessions(filterSnapshotsById(sessionSnapshots, failedIds))
  if (mayRestoreSelection && previousCurrentSessionId && failedIds.includes(previousCurrentSessionId)) {
    getSessionUIStore().getState().setCurrentSession(previousCurrentSessionId, previousCurrentDirectory ?? null, { expectedNavigationRevision })
  }
  if (successfulIds.length > 0) {
    void queueGlobalSessionsRefreshAfterMutation()
  }

  return { archivedIds: successfulIds, failedIds, failures }
}

export async function unarchiveSession(sessionId: string): Promise<boolean> {
  const result = await unarchiveSessions([sessionId])
  return result.unarchivedIds.includes(sessionId)
}

export async function unarchiveSessions(sessionIds: string[]): Promise<UnarchiveSessionsResult> {
  // Unarchive cascades for the same reason archive does: parent/child sessions
  // should return to the active sidebar as a coherent expandable hierarchy.
  const { ids, directoryById: knownDirectoryById } = expandSessionIdsWithDescendants(sessionIds)
  if (ids.length === 0) {
    return { unarchivedIds: [], failedIds: [], failures: [] }
  }

  const directoryById = new Map(ids.map((sessionId) => [sessionId, getSessionDirectoryForMutation(sessionId, knownDirectoryById)]))
  const sessionSnapshots = getKnownSessionSnapshots(ids)
  const optimisticUnarchivedSnapshots = markSnapshotsUnarchived(sessionSnapshots)
  const optimisticIds = new Set(optimisticUnarchivedSnapshots.map((session) => session.id))
  const membershipMutation = beginGlobalSessionMembershipMutation({
    kind: "unarchive",
    sessionIds: ids,
    snapshots: sessionSnapshots,
  })
  const optimisticDirectorySnapshots = optimisticallyUnarchiveDirectorySessions(ids, directoryById)
  const { successfulIds, failedIds, failures } = await mutateSessionsInParallel(
    ids,
    (sessionId) => updateSessionArchivedTime(sessionId, directoryById.get(sessionId), 0, "unarchive"),
    "unarchiveSession",
  )

  settleGlobalSessionMembershipMutation(membershipMutation, { successfulIds, failedIds })
  if (successfulIds.length > 0) {
    for (const sessionId of successfulIds) {
      markUnarchived(sessionId, directoryById.get(sessionId))
    }
  }
  if (failedIds.length > 0) {
    restoreOptimisticallyUnarchivedDirectorySessions(optimisticDirectorySnapshots, failedIds)
    const failedOptimisticIds = failedIds.filter((sessionId) => optimisticIds.has(sessionId))
    useGlobalSessionsStore.getState().removeSessions(failedOptimisticIds)
    useGlobalSessionsStore.getState().restoreSessions(filterSnapshotsById(sessionSnapshots, failedIds))
  }
  if (successfulIds.length > 0) {
    void queueGlobalSessionsRefreshAfterMutation()
  }

  return { unarchivedIds: successfulIds, failedIds, failures }
}

export async function updateSessionTitle(sessionId: string, title: string): Promise<void> {
  const sessionDirectory = getSessionDirectory(sessionId)
  const result = await sdk().session.update({ sessionID: sessionId, directory: sessionDirectory, title })
  const updatedSession = decodeDisplaySession(result.data)
  if (updatedSession) {
    mirrorSessionIntoDirectoryStore(updatedSession, sessionDirectory)
    useGlobalSessionsStore.getState().upsertSession(updatedSession)
  }
}

export async function shareSession(sessionId: string): Promise<Session | null> {
  // Gen 2 has no share route (DESIGN C.5); report failure without a request.
  if (!(await resolveRuntimeCapability("share"))) return null
  const sessionDirectory = getSessionDirectory(sessionId)
  const result = await sdk().session.share({ sessionID: sessionId, directory: sessionDirectory })
  if (result.data) {
    useGlobalSessionsStore.getState().upsertSession(result.data)
  }
  return result.data ?? null
}

export async function unshareSession(sessionId: string): Promise<Session | null> {
  if (!(await resolveRuntimeCapability("share"))) return null
  const sessionDirectory = getSessionDirectory(sessionId)
  const result = await sdk().session.unshare({ sessionID: sessionId, directory: sessionDirectory })
  if (result.data) {
    useGlobalSessionsStore.getState().upsertSession(result.data)
  }
  return result.data ?? null
}

// ---------------------------------------------------------------------------
// Optimistic message send — insert user message before API call, rollback on error
// ---------------------------------------------------------------------------

/**
 * Wraps an async send operation with optimistic user-message insertion.
 * Uses SessionHistory's optimistic infrastructure — message + parts are inserted
 * into the store AND registered in the shadow Map. mergeOptimisticPage
 * handles deduplication when the server echoes back the real message.
 */
export async function optimisticSend(input: {
  sessionId: string
  content: string
  providerID: string
  modelID: string
  agent?: string
  variant?: string | null
  planMode?: boolean
  files?: Array<{ type: "file"; mime: string; url: string; filename: string }>
  directory?: string | null
  includeAssistantPlaceholder?: boolean
  /**
   * Extra text parts the transport sends alongside `content`. Synthetic ones
   * are mirrored into the optimistic message so marker-driven detection (the
   * plan-implementation request) sees them from the first render instead of
   * only once the server echoes the message back.
   */
  additionalParts?: Array<{ text: string; synthetic?: boolean }>
  /**
   * Awaited after the optimistic insert and right before `send`. A steered /
   * queued send passes the gate from `beginQueuedSendInterrupt` so the user
   * message appears at click time while the bounded abort settles.
   */
  awaitTransportGate?: () => Promise<void>
  /** The actual API call — receives the optimistic messageID so the server can use the same ID */
  send: (messageID: string) => Promise<void>
  onMessageID?: (messageID: string) => void
  onMessageRollback?: (messageID: string) => void
  signal?: AbortSignal
  preserveProviderRecovery?: boolean
  messageID?: string
}): Promise<void> {
  if (!_optimisticAdd || !_optimisticRemove) {
    throw new Error("Optimistic refs not set — is SyncProvider mounted?")
  }

  throwIfAborted(input.signal)
  await waitForConnectionOrThrow()
  throwIfAborted(input.signal)

  const messageDirectory = input.directory || getSessionUIStore().getState().getDirectoryForSession(input.sessionId) || dir()
  if (messageDirectory) {
    // The UI-selected directory owns this session even when a provider emits
    // events from an equivalent execution worktree or filesystem alias.
    registerSessionDirectory(input.sessionId, messageDirectory)
    getSessionUIStore().getState().setSessionDirectory(input.sessionId, messageDirectory)
  }
  const storeForMessage = directoryStore(messageDirectory)
  assertSessionRevertMutationAllowed(input.sessionId, messageDirectory, "send")
  const messageID = input.messageID ?? createClientMessageId("msg")
  const textPartId = createClientMessageId("prt")

  const optimisticParts: Part[] = [
    { id: textPartId, type: "text", text: input.content } as Part,
  ]
  if (input.files) {
    for (const f of input.files) {
      optimisticParts.push({ id: createClientMessageId("prt"), type: "file", mime: f.mime, url: f.url, filename: f.filename } as Part)
    }
  }
  // Include the plan-mode synthetic instruction part so plan-card detection
  // ([isPlanModeUserMessage]) succeeds even if the recorded-plan-mode Set or
  // the optimistic `openchamberPlanMode` metadata don't survive (server may
  // not echo client-only metadata, persisted Set may be stale on reload).
  if (input.planMode === true) {
    optimisticParts.push({
      id: createClientMessageId("prt"),
      type: "text",
      text: "User has requested to enter plan mode.",
      synthetic: true,
    } as unknown as Part)
  }
  for (const part of input.additionalParts ?? []) {
    if (part.synthetic !== true) continue
    const text = typeof part.text === "string" ? part.text : ""
    if (text.length === 0) continue
    optimisticParts.push({
      id: createClientMessageId("prt"),
      type: "text",
      text,
      synthetic: true,
    } as unknown as Part)
  }

  const optimisticMessage = {
    id: messageID,
    role: "user" as const,
    sessionID: input.sessionId,
    parentID: "",
    modelID: input.modelID,
    providerID: input.providerID,
    system: "",
    agent: input.agent ?? "",
    model: {
      providerID: input.providerID,
      modelID: input.modelID,
      // Match native user records before the echo arrives so restoration keeps
      // the captured thinking choice. Empty string is explicit provider default.
      ...(input.variant !== undefined ? { variant: input.variant === null ? "" : input.variant } : {}),
    } satisfies UserMessage["model"],
    metadata: input.planMode === true ? { devryanPlanMode: true } as Record<string, unknown> : {} as Record<string, unknown>,
    time: { created: Date.now() },
  } as unknown as Message
  const assistantPlaceholderID = `${messageID}_assistant`
  const optimisticAssistantMessage = input.includeAssistantPlaceholder === true
    ? {
        id: assistantPlaceholderID,
        role: "assistant" as const,
        sessionID: input.sessionId,
        parentID: messageID,
        modelID: input.modelID,
        providerID: input.providerID,
        system: "",
        agent: input.agent ?? "",
        model: { providerID: input.providerID, modelID: input.modelID },
        metadata: { optimisticAssistantPlaceholder: true } as Record<string, unknown>,
        time: { created: Date.now() + 1 },
      } as unknown as Message
    : null

  input.onMessageID?.(messageID)

  const revertRollback = commitRevertBeforeNewSend(storeForMessage, input.sessionId)
  beginCommittedRevertResend(input.sessionId, revertRollback?.committedMessageID)

  // Insert into store + register in shadow Map (for mergeOptimisticPage cleanup)
  _optimisticAdd({
    sessionID: input.sessionId,
    message: optimisticMessage,
    parts: optimisticParts,
    directory: messageDirectory,
  })
  if (optimisticAssistantMessage) {
    _optimisticAdd({
      sessionID: input.sessionId,
      message: optimisticAssistantMessage,
      parts: [],
      directory: messageDirectory,
    })
  }
  streamDebugMark("first-reply-optimistic-message-inserted", {
    sessionId: input.sessionId,
    messageID,
    directory: messageDirectory,
  })
  postTurnTimingMark({
    sessionId: input.sessionId,
    messageId: messageID,
    mark: "send_started",
    directory: messageDirectory,
    metadata: {
      providerID: input.providerID,
      modelID: input.modelID,
      agent: input.agent ?? null,
      planMode: input.planMode === true,
    },
  })

  // The transport edge owns sidebar recency. Queued prompts reach this point
  // only when FIFO dispatch actually starts, and assistant activity never
  // mutates this projection.
  storeForMessage.setState((state) => {
    const draft = { ...state, session_user_activity: state.session_user_activity }
    if (!updateSessionUserActivityFromMessage(draft, optimisticMessage)) return state
    return { session_user_activity: draft.session_user_activity }
  })

  // A new user-initiated turn supersedes any pending stop-during-retry guard —
  // its busy/retry statuses are authoritative again and must not be re-aborted.
  clearAbortGuard(input.sessionId)
  if (!input.preserveProviderRecovery) {
    useProviderRecoveryStore.getState().clearRecovery(input.sessionId)
  }

  // Set busy status
  const current = storeForMessage.getState()
  const statusBeforeSend = current.session_status[input.sessionId]
  storeForMessage.setState({
    session_status: {
      ...current.session_status,
      [input.sessionId]: { type: "busy" as const },
    },
  })

  let transportGateFailed = false
  try {
    throwIfAborted(input.signal)
    if (input.awaitTransportGate) {
      try {
        await input.awaitTransportGate()
      } catch (error) {
        transportGateFailed = true
        throw error
      }
      throwIfAborted(input.signal)
    }
    const manualSelection = useSelectionStore.getState().getSessionModelSelectionIntent(input.sessionId)
    await input.send(messageID)
    // A queued older selection or a new pick while transport is pending must
    // not release the composer's newer explicit intent. Failures keep it too.
    useSelectionStore.getState().consumeSessionModelSelectionIntent(input.sessionId, manualSelection, input)
  } catch (error) {
    if (error instanceof InputSubscriptionUnavailableError && error.knownBeforeTransport) transportGateFailed = true
    // Rollback via optimistic infrastructure
    if (optimisticAssistantMessage) {
      _optimisticRemove({
        sessionID: input.sessionId,
        messageID: assistantPlaceholderID,
        directory: messageDirectory,
      })
    }
    _optimisticRemove({
      sessionID: input.sessionId,
      messageID,
      directory: messageDirectory,
    })
    input.onMessageRollback?.(messageID)
    rollbackRevertCommit(storeForMessage, input.sessionId, revertRollback)
    storeForMessage.setState((state) => {
      const draft = { ...state, session_user_activity: state.session_user_activity }
      if (!updateSessionUserActivityFromMessages(draft, input.sessionId)) return state
      return { session_user_activity: draft.session_user_activity }
    })
    const s = storeForMessage.getState()
    storeForMessage.setState({
      session_status: {
        ...s.session_status,
        // A failed transport gate means the prompt was never posted and the
        // interrupt did not go through: the session is still in its pre-click
        // state, so restore that instead of masking a live busy/retry with idle.
        [input.sessionId]: transportGateFailed && statusBeforeSend
          ? statusBeforeSend
          : error instanceof InputSubscriptionUnavailableError && !error.knownBeforeTransport
            ? s.session_status[input.sessionId] ?? { type: "busy" as const }
            : { type: "idle" as const },
      },
    })
    throw error
  } finally {
    endCommittedRevertResend(input.sessionId, revertRollback?.committedMessageID)
  }
}

// ---------------------------------------------------------------------------
// Abort
// ---------------------------------------------------------------------------

async function cancelActiveManagedSubtasks(rootSessionId: string): Promise<boolean> {
  const state = useManagedOrchestrationStore.getState()
  const taskIds = state.taskIdsByRootId[rootSessionId] ?? []
  const activeTasks = taskIds
    .map((taskId) => state.tasksById[taskId])
    .filter((task) => task && (task.status === "queued" || task.status === "starting" || task.status === "running"))
  const activeTaskIds = new Set(activeTasks.map((task) => task.taskId))
  const cascadeRoots = activeTasks.filter((task) => !task.parentTaskId || !activeTaskIds.has(task.parentTaskId))

  const results = await Promise.allSettled(cascadeRoots.map((task) => state.cancelTask(task.taskId, {
    cascade: true,
    reason: "Parent session stopped",
  })))
  const actionsSucceeded = results.every((result, index) => {
    if (result.status === "rejected") {
      console.error("[session-actions] managed subtask cancellation failed", result.reason)
      return false
    }
    // Store actions retain their error for the task card instead of rejecting.
    return !useManagedOrchestrationStore.getState().actionErrorByTaskId[cascadeRoots[index].taskId]
  })
  const latest = useManagedOrchestrationStore.getState()
  return actionsSucceeded && !(latest.taskIdsByRootId[rootSessionId] ?? []).some(taskId => {
    const task = latest.tasksById[taskId]
    return task && (task.status === "queued" || task.status === "starting" || task.status === "running")
  })
}

export const ABORT_CONFIRM_TIMEOUT_MS = 8_000

export async function abortCurrentOperationConfirmed(
  sessionId: string,
  statusHint?: SessionStatus,
  timeoutMs: number = ABORT_CONFIRM_TIMEOUT_MS,
  source?: AbortSource,
): Promise<boolean> {
  if (!sessionId) return false
  const sessionDirectory = getSessionDirectory(sessionId)
  const status = statusHint ?? getSessionStatusForAction(sessionId, sessionDirectory)
  getSessionUIStore().getState().abortPendingSend?.(sessionId)
  // Dispatch both immediately; confirmation covers the entire stopped tree.
  const subtaskCancellation = cancelActiveManagedSubtasks(sessionId)
  let parentConfirmed = false
  let watchdogTimer: ReturnType<typeof setTimeout> | undefined
  try {
    postAbortRequestedMark(sessionId, sessionDirectory)
    registerManualAbortGuard(sessionId, sessionDirectory, status)
    const watchdog = new Promise<never>((_resolve, reject) => {
      watchdogTimer = setTimeout(() => {
        reject(new Error("Session abort timed out"))
      }, timeoutMs)
    })
    const result = await Promise.race([
      sdk().session.abort(
        { sessionID: sessionId, directory: sessionDirectory },
        { throwOnError: true, ...abortSourceHeaders(source) },
      ),
      watchdog,
    ])
    if (!result.data) {
      throw new Error("OpenCode did not confirm the session abort")
    }
    parentConfirmed = true
    markManualAbort(sessionId, getLatestAssistantMessageId(sessionId, sessionDirectory))
    getSessionUIStore().getState().clearSessionTurnCompletion(sessionId)
    forceSessionIdleAfterManualAbort(
      sessionId,
      sessionDirectory,
      status?.type === "retry",
    )
    const subtasksConfirmed = await Promise.race([subtaskCancellation, watchdog])
    if (!subtasksConfirmed) throw new Error("Managed subtask cancellation was not confirmed")
    return true
  } catch (error) {
    // A child failure must not undo an already-confirmed parent interrupt.
    if (!parentConfirmed) clearAbortGuard(sessionId)
    getSessionUIStore().getState().clearSessionStopping?.(sessionId)
    console.error("[session-actions] abort failed", error)
    void import("@/components/ui").then(({ toast }) => {
      toast.error(parentConfirmed
        ? "The parent session stopped, but some subtasks could not be confirmed stopped. Try Stop again."
        : "Couldn't stop the session — it may still be running. Try again.")
    })
    return false
  } finally {
    if (watchdogTimer !== undefined) clearTimeout(watchdogTimer)
  }
}

export async function abortCurrentOperation(sessionId: string, source?: AbortSource): Promise<void> {
  await abortCurrentOperationConfirmed(sessionId, undefined, undefined, source)
}

/**
 * After a manual abort, OpenCode never emits an idle status while the session
 * sits in a provider retry loop (out of usage / rate limit) — abort during the
 * backoff sleep is ignored upstream. Optimistically settle a `retry` status to
 * idle so the UI unlocks; the abort-retry guard keeps stale `retry` statuses
 * from resurrecting it and cancels the loop server-side when the next attempt
 * fires. If the abort began during `retry`, also settle a `busy` state raced in
 * by the next attempt before the abort acknowledgement. Plain aborts that
 * began while `busy` are left alone: the server confirms those with an
 * authoritative idle event.
 */
function forceSessionIdleAfterManualAbort(
  sessionId: string,
  directoryOverride?: string,
  startedFromRetry = false,
): void {
  let store: StoreApi<DirectoryStore>
  try {
    store = directoryStore(directoryOverride)
  } catch {
    return
  }

  store.setState((current) => {
    const status = current.session_status[sessionId]
    if (
      status?.type !== "retry"
      && !(startedFromRetry && status?.type === "busy")
    ) {
      return current
    }
    return {
      session_status: {
        ...current.session_status,
        [sessionId]: { type: "idle" as const },
      },
    }
  })
}

export async function interruptCurrentOperationForQueuedSend(sessionId: string): Promise<void> {
  await interruptCurrentOperationForSteeredSend(sessionId)
}

/**
 * Upper bound on the steered abort. OpenCode normally acknowledges an abort
 * within a few hundred milliseconds; when it does not (a hung provider stream,
 * a stalled proxy), the steered send must not wait forever. Shorter than
 * ABORT_CONFIRM_TIMEOUT_MS because a steered send races against a prompt the
 * user has already clicked to send.
 */
export const STEERED_ABORT_TIMEOUT_MS = 4_000

export async function interruptCurrentOperationForSteeredSend(
  sessionId: string,
  timeoutMs: number = STEERED_ABORT_TIMEOUT_MS,
): Promise<void> {
  if (!sessionId) return
  const sessionDirectory = getSessionDirectory(sessionId)
  const status = getSessionStatusForAction(sessionId, sessionDirectory)
  // Root idle does not prove that its descendants have stopped.
  const subtaskCancellation = cancelActiveManagedSubtasks(sessionId)
  const parentWasActive = status?.type !== "idle"
  let parentConfirmed = !parentWasActive
  let watchdogTimer: ReturnType<typeof setTimeout> | undefined
  if (parentWasActive) {
    postAbortRequestedMark(sessionId, sessionDirectory)
    registerManualAbortGuard(sessionId, sessionDirectory, status)
  }
  try {
    const watchdog = new Promise<never>((_resolve, reject) => {
      watchdogTimer = setTimeout(() => reject(new Error("Session abort timed out")), timeoutMs)
    })
    if (parentWasActive) {
      const result = await Promise.race([
        sdk().session.abort(
          { sessionID: sessionId, directory: sessionDirectory },
          { throwOnError: true, ...abortSourceHeaders("steered_send") },
        ),
        watchdog,
      ])
      if (!result.data) throw new Error("OpenCode did not confirm the session abort")
      parentConfirmed = true
      markSessionAbort(sessionId, "steered", getLatestAssistantMessageId(sessionId, sessionDirectory))
      forceSessionIdleAfterManualAbort(sessionId, sessionDirectory)
    }
    if (!await Promise.race([subtaskCancellation, watchdog])) {
      throw new Error("Managed subtask cancellation was not confirmed")
    }
    if (parentWasActive) await Promise.race([
      waitForSessionIdleAfterQueuedInterrupt(sessionId, sessionDirectory), watchdog,
    ])
  } catch (error) {
    if (!parentConfirmed) clearAbortGuard(sessionId)
    throw error
  } finally {
    if (watchdogTimer !== undefined) clearTimeout(watchdogTimer)
  }
}

/**
 * Starts the interrupt for a queued / steered send and returns the transport
 * gate the send awaits right before posting its prompt. The connection check
 * and the bounded abort run together, in the background: the caller inserts
 * the optimistic user message at click time while they settle, and OpenCode
 * still never receives the prompt during an abort. A rejected gate (abort
 * failed or timed out, connection lost) makes the send roll its optimistic
 * message back through its normal failure path.
 */
export function beginQueuedSendInterrupt(
  sessionId: string,
  timeoutMs: number = STEERED_ABORT_TIMEOUT_MS,
): () => Promise<void> {
  const gate = Promise.all([
    waitForConnectionOrThrow(),
    interruptCurrentOperationForSteeredSend(sessionId, timeoutMs),
  ]).then(() => undefined)
  // The send observes the rejection when it awaits the gate; keep an early
  // rejection from surfacing as an unhandled promise in the meantime.
  gate.catch(() => {})
  return () => gate
}

// ---------------------------------------------------------------------------
// Permissions
// ---------------------------------------------------------------------------

export async function respondToPermission(
  sessionId: string,
  requestId: string,
  response: "once" | "always" | "reject",
): Promise<void> {
  await waitForConnectionOrThrow()
  const directory = resolveDirectoryForBlockingRequest("permission", sessionId, requestId)
    || getSessionDirectory(sessionId)
    || dir()
  const result = await getRequestReplyClient("permission", sessionId, requestId).permission.reply({
    requestID: requestId,
    reply: response,
    ...(directory ? { directory } : {}),
  })
  if (!result.data) {
    throw new Error("Permission reply failed")
  }
}

export async function dismissPermission(
  sessionId: string,
  requestId: string,
): Promise<void> {
  await waitForConnectionOrThrow()
  const directory = resolveDirectoryForBlockingRequest("permission", sessionId, requestId)
    || getSessionDirectory(sessionId)
    || dir()
  const result = await getRequestReplyClient("permission", sessionId, requestId).permission.reply({
    requestID: requestId,
    reply: "reject",
    ...(directory ? { directory } : {}),
  })
  if (!result.data) {
    throw new Error("Permission dismissal failed")
  }
}

// ---------------------------------------------------------------------------
// Questions
// ---------------------------------------------------------------------------

const SLOW_QUESTION_REPLY_WARN_MS = 1000

function clearConfirmedQuestion(directory: string | undefined, sessionId: string, requestId: string) {
  const store = directory ? _childStores?.children.get(directory) : undefined
  if (!store) return
  store.setState((state) => {
    const questions = state.question[sessionId]
    if (!questions?.some((question) => question.id === requestId)) return state
    return {
      question: {
        ...state.question,
        [sessionId]: questions.filter((question) => question.id !== requestId),
      },
    }
  })
}

/** The server refused a reply because the question's turn already stopped. */
export class QuestionOrphanedError extends Error {
  readonly sessionId: string
  readonly requestId: string

  constructor(sessionId: string, requestId: string) {
    super("This question's turn already stopped")
    this.name = "QuestionOrphanedError"
    this.sessionId = sessionId
    this.requestId = requestId
  }
}

/**
 * Removes a question whose turn already stopped. The upstream rejection is
 * best-effort cleanup — the tool call it belonged to no longer exists — so the
 * local card is cleared even when it fails.
 */
export async function discardOrphanedQuestion(sessionId: string, requestId: string): Promise<void> {
  const { client, directory } = getQuestionReplyTarget(sessionId, requestId)
  try {
    await client.question.reject({
      requestID: requestId,
      ...(directory ? { directory } : {}),
    })
  } catch (error) {
    console.warn(`[question] discarding orphaned ${sessionId}/${requestId} failed:`, error)
  } finally {
    clearConfirmedQuestion(directory, sessionId, requestId)
  }
}

export async function respondToQuestion(
  sessionId: string,
  requestId: string,
  answers: string[] | string[][],
): Promise<void> {
  const { client, directory } = getQuestionReplyTarget(sessionId, requestId)
  const startedAt = performance.now()
  try {
    const result = await client.question.reply({
      requestID: requestId,
      answers: answers as Array<Array<string>>,
      ...(directory ? { directory } : {}),
    })
    if (isQuestionOrphanedError(result.error)) {
      throw new QuestionOrphanedError(sessionId, requestId)
    }
    if (!result.data) {
      throw new Error("Question reply failed")
    }
    clearConfirmedQuestion(directory, sessionId, requestId)
  } finally {
    const elapsed = Math.round(performance.now() - startedAt)
    if (elapsed >= SLOW_QUESTION_REPLY_WARN_MS) {
      console.warn(`[question] reply ${sessionId}/${requestId} took ${elapsed}ms`)
    }
  }
}

export async function rejectQuestion(
  sessionId: string,
  requestId: string,
): Promise<void> {
  const { client, directory } = getQuestionReplyTarget(sessionId, requestId)
  const startedAt = performance.now()
  try {
    const result = await client.question.reject({
      requestID: requestId,
      ...(directory ? { directory } : {}),
    })
    if (!result.data) {
      throw new Error("Question rejection failed")
    }
    clearConfirmedQuestion(directory, sessionId, requestId)
  } finally {
    const elapsed = Math.round(performance.now() - startedAt)
    if (elapsed >= SLOW_QUESTION_REPLY_WARN_MS) {
      console.warn(`[question] reject ${sessionId}/${requestId} took ${elapsed}ms`)
    }
  }
}

// ---------------------------------------------------------------------------
// Message history
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Session-tree revert helpers
//
// One rule for every chat revert control: a revert always spans the session
// tree of the prompt — the root session plus every sub-agent session that
// worked for it — back to a point in the chat. Other sessions' work is never
// touched.
// ---------------------------------------------------------------------------

const REVERT_TREE_IDLE_WAIT_MS = 8_000
const REVERT_TREE_IDLE_POLL_MS = 50

export type RevertToMessageOptions = {
  /**
   * Redo step: restore the previous revert first, then revert to `messageId`
   * inside the same client transaction.
   */
  unrevertFirst?: boolean
}

type RevertTree = {
  rootSessionId: string
  ids: string[]
  directoryById: Map<string, string>
}

type RevertErrorLike = Error & {
  code?: string
  status?: number
  files?: ScopedRevertFile[]
  sessions?: ScopedRevertSessionTarget[]
}

const translate = (key: I18nKey, params?: I18nParams): string =>
  formatMessage(useI18nStore.getState().dictionary, key, params)

const formatFileCount = (count: number): string =>
  translate(count === 1 ? "chat.sessionChanges.count.fileSingle" : "chat.sessionChanges.count.filePlural", { count })

const formatSessionCount = (count: number): string =>
  translate(count === 1 ? "chat.sessionChanges.count.sessionSingle" : "chat.sessionChanges.count.sessionPlural", { count })

/** Walk `parentID` up through every known session until the root. */
export function resolveRootSessionId(sessionId: string): string {
  const { sessions } = collectKnownSessionHierarchy()
  const parentById = new Map<string, string>()
  for (const session of sessions) {
    const parentID = (session as SessionWithHierarchy).parentID
    if (parentID) parentById.set(session.id, parentID)
  }
  const visited = new Set<string>([sessionId])
  let current = sessionId
  for (;;) {
    const parentID = parentById.get(current)
    if (!parentID || visited.has(parentID)) return current
    visited.add(parentID)
    current = parentID
  }
}

function collectRevertTree(sessionId: string): RevertTree {
  const rootSessionId = resolveRootSessionId(sessionId)
  const { directoryById } = collectKnownSessionHierarchy()
  const ids = getSessionIdsWithDescendants([rootSessionId])
  if (!ids.includes(rootSessionId)) ids.unshift(rootSessionId)
  return { rootSessionId, ids, directoryById }
}

// The live session status is the only signal the server will ever flip after
// an abort; message heuristics (a trailing assistant message without a
// completion stamp) would keep the wait spinning on a session that is not
// actually running.
function isTreeSessionSettled(sessionId: string, directory: string | undefined): boolean {
  if (!directory) return true
  let store: StoreApi<DirectoryStore>
  try {
    store = directoryStore(directory)
  } catch {
    return true
  }
  const status = store.getState().session_status[sessionId]
  return !status || status.type === "idle"
}

/** Poll (bounded) until every session in the tree reports idle. */
async function waitForSessionTreeIdle(tree: RevertTree, fallbackDirectory: string | undefined): Promise<boolean> {
  const directoryFor = (id: string) => tree.directoryById.get(id) ?? fallbackDirectory
  const deadline = Date.now() + REVERT_TREE_IDLE_WAIT_MS
  for (;;) {
    if (tree.ids.every((id) => isTreeSessionSettled(id, directoryFor(id)))) return true
    if (Date.now() >= deadline) return false
    await new Promise((resolve) => setTimeout(resolve, REVERT_TREE_IDLE_POLL_MS))
  }
}

/**
 * Abort every working session in the tree (deepest first) and wait for the
 * statuses to settle, so the server never rewrites files under a generation
 * that is still streaming tool calls.
 */
async function abortSessionTreeBeforeRevert(tree: RevertTree, fallbackDirectory: string | undefined): Promise<void> {
  const directoryFor = (id: string) => tree.directoryById.get(id) ?? fallbackDirectory
  const working = tree.ids.filter((id) => !isTreeSessionSettled(id, directoryFor(id)))
  if (working.length === 0) return

  const knownDirectoryById = new Map<string, string>()
  for (const id of tree.ids) {
    const directory = directoryFor(id)
    if (directory) knownDirectoryById.set(id, directory)
  }

  await abortWorkingSessionsBeforeRemoval(working, knownDirectoryById, "revert")
  await waitForSessionTreeIdle(tree, fallbackDirectory)
}

async function withLegacyRevertCancellation<T>(
  operation: () => Promise<T>,
  tree: RevertTree,
  directory: string | undefined,
): Promise<T> {
  try {
    return await operation()
  } catch (error) {
    // Captured execution owns precise dispatch ancestry and cancellation on the
    // server. Only the legacy route asks the UI to stop its known tree first.
    if (!error || typeof error !== "object" || !("code" in error) || error.code !== "session_busy") throw error
    await abortSessionTreeBeforeRevert(tree, directory)
    return operation()
  }
}

/** Copy every revert marker the server applied onto the local session records. */
function applyRevertedSessionMarkers(
  sessions: Session[],
  reverted: ScopedRevertSessionTarget[],
  skipSessionId: string,
): boolean {
  let changed = false
  for (const target of reverted) {
    if (!target.id || !target.targetMessageID || target.id === skipSessionId) continue
    const index = sessions.findIndex((session) => session.id === target.id)
    if (index < 0) continue
    const existing = (sessions[index] as Session & { revert?: { messageID?: string } }).revert
    if (existing?.messageID === target.targetMessageID) continue
    sessions[index] = { ...sessions[index], revert: { messageID: target.targetMessageID } } as Session
    changed = true
  }
  return changed
}

/** Map a scoped revert failure to the copy the user should read. */
export function describeScopedRevertFailure(error: unknown): string | null {
  const candidate = error as RevertErrorLike | null
  if (!candidate || typeof candidate !== "object") return null
  const code = typeof candidate.code === "string" ? candidate.code : undefined
  const file = candidate.files?.[0]?.path
  switch (code) {
    case "mutation_runtime_unsupported":
    case "mutation_platform_unsupported":
      return translate("chat.sessionChanges.error.runtimeUnsupported")
    case "mutation_history_unavailable":
      return translate("chat.sessionChanges.error.historyUnavailable")
    case "mutation_history_captured":
      return translate("chat.sessionChanges.error.companionOwned")
    case "mutation_recovery_pending":
      return translate("chat.sessionChanges.error.companionRecoveryPending")
    case "mutation_cancellation_failed":
    case "mutation_termination_unconfirmed":
      return translate("chat.sessionChanges.error.terminationUnconfirmed")
    case "mutation_recovery_required":
    case "mutation_recovery_failed":
      return translate("chat.sessionChanges.error.recoveryRequired")
    case "activity_unverified":
    case "session_directory_mismatch":
      return translate("chat.sessionChanges.error.activityUnverified")
    case "directory_busy":
      return translate("chat.sessionChanges.error.directoryBusy")
    case "session_busy":
      return translate("chat.sessionChanges.error.sessionBusy")
    case "working_tree_changed":
      return translate("chat.sessionChanges.error.workingTreeChanged")
    case "ambiguous_hunk":
      return translate("chat.sessionChanges.error.ambiguousHunk", { file: file ?? translate("chat.sessionChanges.error.unknownFile") })
    case "binary_diff_unsupported":
      return translate("chat.sessionChanges.error.binaryDiffUnsupported", { file: file ?? translate("chat.sessionChanges.error.unknownFile") })
    case "redo_unavailable":
      return translate("chat.sessionChanges.toast.nothingToRedo")
    case "SCOPED_REVERT_TIMEOUT":
      return translate("chat.sessionChanges.error.timeout")
    default:
      return null
  }
}

/**
 * Callers toast `error.message`, so the mapped copy travels on the error
 * itself. `code`, `files`, and `sessions` are preserved for callers that
 * branch on them.
 */
export function toUserFacingRevertError(error: unknown): unknown {
  const message = describeScopedRevertFailure(error)
  if (!message) return error
  const source = error as RevertErrorLike
  if (source.message === message) return error
  const mapped = new Error(message) as RevertErrorLike
  mapped.name = source.name
  mapped.code = source.code
  mapped.status = source.status
  mapped.files = source.files
  mapped.sessions = source.sessions
  return mapped
}

export const isRevertErrorCode = (error: unknown, code: string): boolean =>
  Boolean(error) && typeof error === "object" && (error as RevertErrorLike).code === code

/**
 * Label for the alternative to a Revert that could not confirm termination:
 * the work may still be settling, but forking from the message starts a new
 * session with the prompt restored. Null when Revert failed for another reason.
 */
export function revertForkFallbackLabel(error: unknown): string | null {
  return isRevertErrorCode(error, "mutation_cancellation_failed") || isRevertErrorCode(error, "mutation_termination_unconfirmed")
    ? translate("chat.sessionChanges.action.forkAndEdit")
    : null
}

function announcePartialMutation(result: { outcome?: 'partial'; conflicts?: Array<{ path: string }> }, redo = false): boolean {
  if (result.outcome !== 'partial') return false
  void import("@/components/ui").then(({ toast }) => toast.warning(translate(
    redo ? "chat.sessionChanges.toast.partialRedo" : "chat.sessionChanges.toast.partialRevert",
    { files: result.conflicts?.map((entry) => entry.path).join(", ") || translate("chat.sessionChanges.error.unknownFile") },
  ))).catch(() => undefined)
  return true
}

function announceRevertOutcome(result: ScopedSessionRevertResult): void {
  if (announcePartialMutation(result)) return
  const fileCount = result.reverted.files.length
  const sessionCount = Math.max(1, new Set(result.reverted.sessions.map((entry) => entry.id)).size)
  const failedVerification = result.verification && result.verification.ok === false
    ? result.verification.files?.[0]?.path ?? result.reverted.files[0]?.path
    : undefined
  void import("sonner").then(({ toast }) => {
    if (failedVerification !== undefined) {
      toast.warning(translate("chat.sessionChanges.error.verificationFailed", {
        file: failedVerification || translate("chat.sessionChanges.error.unknownFile"),
      }))
      return
    }
    if (fileCount === 0) {
      toast.success(translate("chat.sessionChanges.toast.revertedNoFiles"))
      return
    }
    toast.success(translate("chat.sessionChanges.toast.reverted", {
      files: formatFileCount(fileCount),
      sessions: formatSessionCount(sessionCount),
    }))
  }).catch(() => undefined)
}

function settleSessionTreeAfterRevert(directory: string | undefined, rootSessionId: string): void {
  if (!directory) return
  void refreshSessionTreeChanges(directory, rootSessionId).catch(() => undefined)
  sessionEvents.requestGitRefresh({ directory })
}

/**
 * Revert to a specific user message.
 *
 * 1. Resolve the known tree for optimistic coordination and legacy compatibility
 * 2. Extract text from the target message for prompt restoration
 * 3. Optimistically set revert marker so messages hide immediately
 * 4. Call DevRyan's tree-scoped session revert and merge returned session
 * 5. Queue a session- and revision-owned composer restoration after acknowledgement
 */
export async function revertToMessage(
  sessionId: string,
  messageId: string,
  options: RevertToMessageOptions = {},
): Promise<void> {
  assertRuntimeFeatureAvailable('revert');
  if (!messageId) {
    throw new Error("messageID is required")
  }

  const sessionDirectory = getSessionDirectory(sessionId)
  const store = directoryStore(sessionDirectory)
  const state = store.getState()

  const activeTransaction = state.revert_transaction[sessionId]
  if (activeTransaction && activeTransaction.status === "pending") {
    return
  }

  // The tree is fixed before the optimistic marker lands so a child that
  // finishes mid-flight cannot slip out of the abort set.
  const tree = collectRevertTree(sessionId)
  const { rootSessionId } = tree
  for (const treeSessionId of tree.ids) {
    if (treeSessionId !== sessionId && hasPendingSessionRevert(store, treeSessionId)) {
      return
    }
  }

  // Extract message text for prompt restoration (only non-synthetic text parts —
  // the server adds file content as synthetic text parts that should not be restored)
  const messages = state.message[sessionId] ?? []
  const targetMsg = messages.find((m) => m.id === messageId)
  const targetIndex = messages.findIndex((m) => m.id === messageId)
  if (targetIndex < 0) {
    throw new Error("Cannot revert: target message was not found")
  }
  let messageText = ""
  let targetParts: Part[] = []
  if (targetMsg && targetMsg.role === "user") {
    targetParts = state.part[messageId] ?? []
    messageText = getRestorableText(targetParts)
  }
  const expectedComposerRevision = getSessionComposerRevision(sessionId)

  // Optimistically remove reverted messages + set marker. The transaction is
  // committed before aborting any in-flight generation so abort-triggered SSE
  // cannot resurrect the suffix while the scoped revert request is pending.
  const prevRevert = (() => {
    const s = state.session.find((s) => s.id === sessionId)
    return (s as Session & { revert?: unknown })?.revert
  })()
  const prevTransaction = state.revert_transaction[sessionId]
  const sessions = [...state.session]
  const sessionIdx = sessions.findIndex((s) => s.id === sessionId)

  // Remove messages at and after the revert point from the store
  const prevMessages = state.message[sessionId] ?? []
  const prevPart = { ...state.part }
  const keptMessages = prevMessages.slice(0, targetIndex)
  const removedMessages = prevMessages.slice(targetIndex)
  const removedParts = Object.fromEntries(removedMessages.map((m) => [m.id, state.part[m.id] ?? []]))
  for (const m of removedMessages) {
    delete prevPart[m.id]
  }

  const transaction: RevertTransaction = {
    messageID: messageId,
    hiddenMessageIDs: new Set(removedMessages.map((message) => message.id)),
    version: ++revertTransactionVersion,
    status: "pending",
    startedAt: Date.now(),
  }

  const patch: Record<string, unknown> = {
    message: { ...state.message, [sessionId]: keptMessages },
    part: prevPart,
    revert_transaction: { ...state.revert_transaction, [sessionId]: transaction },
  }

  if (sessionIdx >= 0) {
    sessions[sessionIdx] = { ...sessions[sessionIdx], revert: { messageID: messageId } } as Session
    patch.session = sessions
  }

  store.setState(patch)
  store.setState((nextState) => {
    const draft = { ...nextState, session_user_activity: nextState.session_user_activity }
    if (!updateSessionUserActivityFromMessages(draft, sessionId)) return nextState
    return { session_user_activity: draft.session_user_activity }
  })
  // Call SDK and merge authoritative result into store
  try {
    if (options.unrevertFirst) {
      // Redo: put the working tree back first, then rewind to the new point.
      // Both requests share one client transaction so the suffix stays hidden
      // (and can be rolled back) as a unit.
      const restored = await withLegacyRevertCancellation(
        () => opencodeClient.unrevertSessionScoped(sessionId, sessionDirectory), tree, sessionDirectory,
      )
      if (restored) announcePartialMutation(restored, true)
    }
    const result = await withLegacyRevertCancellation(() => opencodeClient.revertSessionScoped(sessionId, messageId, sessionDirectory, {
      scope: "tree",
      rootSessionId,
    }), tree, sessionDirectory)
    if (result) {
      const current = store.getState()
      const currentTransaction = current.revert_transaction[sessionId]
      if (!currentTransaction || currentTransaction.version !== transaction.version) return
      const updated = [...current.session]
      const idx = updated.findIndex((s) => s.id === sessionId)
      const nextRevertTransactions = {
        ...current.revert_transaction,
        [sessionId]: { ...currentTransaction, status: "confirmed", serverAcknowledged: true } as RevertTransaction,
      }
      let sessionsChanged = false
      if (idx >= 0 && result.session) {
        updated[idx] = result.session
        sessionsChanged = true
      }
      if (applyRevertedSessionMarkers(updated, result.reverted.sessions, sessionId)) {
        sessionsChanged = true
      }
      if (sessionsChanged) {
        store.setState({
          session: updated,
          revert_transaction: nextRevertTransactions,
        })
      } else {
        store.setState({ revert_transaction: nextRevertTransactions })
      }
      // Restore reverted message text and non-synthetic file attachments only
      // after the safe scoped revert is acknowledged. If the server rejects the
      // revert, the visible messages and the user's existing draft stay aligned.
      queueRevertedUserMessageInput(sessionId, targetParts, messageText, expectedComposerRevision)
      announceRevertOutcome(result)
      settleSessionTreeAfterRevert(sessionDirectory, rootSessionId)
    }
  } catch (rawError) {
    const err = toUserFacingRevertError(rawError)
    // Rollback: restore removed messages + revert marker
    const current = store.getState()
    const currentTransaction = current.revert_transaction[sessionId]
    if (!currentTransaction || currentTransaction.version !== transaction.version) {
      throw err
    }
    const rollback = [...current.session]
    const idx = rollback.findIndex((s) => s.id === sessionId)
    if (idx >= 0) {
      rollback[idx] = { ...rollback[idx], revert: prevRevert } as Session
    }
    const revertTransactions = { ...current.revert_transaction }
    if (prevTransaction) {
      revertTransactions[sessionId] = prevTransaction
    } else {
      delete revertTransactions[sessionId]
    }
    store.setState({
      session: rollback,
      revert_transaction: revertTransactions,
      message: { ...current.message, [sessionId]: prevMessages },
      part: { ...current.part, ...removedParts },
    })
    store.setState((nextState) => {
      const draft = { ...nextState, session_user_activity: nextState.session_user_activity }
      if (!updateSessionUserActivityFromMessages(draft, sessionId)) return nextState
      return { session_user_activity: draft.session_user_activity }
    })
    // The pending transaction intentionally suppresses suffix events. A second
    // client can add a message while even an initially idle revert is in
    // flight, so every failed revert launches a bounded authoritative refresh.
    // It is deliberately detached: rollback and the user-facing error must not
    // wait for a slow message fetch.
    scheduleFailedRevertReconciliation({
      sessionId,
      directory: sessionDirectory,
      expectedTransaction: prevTransaction,
      store,
    })
    throw err
  }
}

function scheduleFailedRevertReconciliation({
  sessionId,
  directory,
  expectedTransaction,
  store,
}: {
  sessionId: string
  directory?: string
  expectedTransaction: RevertTransaction | undefined
  store: StoreApi<DirectoryStore>
}): void {
  const key = unexpectedAbortReconcileKey(directory, sessionId)
  const token = Symbol(key)
  failedRevertReconcileOwners.set(key, token)

  void refetchSessionMessages(sessionId, directory, () => {
    if (failedRevertReconcileOwners.get(key) !== token) return false
    const currentTransaction = store.getState().revert_transaction[sessionId]
    return expectedTransaction
      ? currentTransaction?.version === expectedTransaction.version
      : currentTransaction === undefined
  }).catch(() => undefined).finally(() => {
    if (failedRevertReconcileOwners.get(key) === token) {
      failedRevertReconcileOwners.delete(key)
    }
  })
}

export async function refetchSessionMessages(
  sessionId: string,
  directoryOverride?: string,
  isCurrent: () => boolean = () => true,
): Promise<void> {
  const store = directoryStore(directoryOverride)
  const directory = directoryOverride || dir()
  const result = await sdk().session.messages({ sessionID: sessionId, directory, limit: MESSAGE_REFETCH_LIMIT })
  if (!isCurrent()) return
  const records = unwrapMessageRecordsResult(result).filter(hasMessageRecordInfo)
  if (records.length === 0) return

  store.setState((state) => {
    const materialized = materializeSessionSnapshots(
      state,
      sessionId,
      records.map((record) => ({
        info: stripMessageDiffSnapshots(record.info),
        parts: record.parts ?? [],
      })),
      { skipPartTypes: MESSAGE_REFETCH_SKIP_PARTS },
    )
    const draft = {
      ...state,
      message: materialized.message,
      part: materialized.part,
      session_user_activity: state.session_user_activity,
    }
    const activityChanged = updateSessionUserActivityFromMessages(draft, sessionId)
    return {
      ...(materialized.sessionsChanged && materialized.session ? { session: materialized.session } : {}),
      message: materialized.message,
      part: materialized.part,
      ...(activityChanged ? { session_user_activity: draft.session_user_activity } : {}),
    }
  })
}

export function reconcileUnexpectedAbort(sessionId: string, directoryOverride?: string): Promise<void> {
  const sessionDirectory = directoryOverride ?? getSessionDirectory(sessionId)
  const store = directoryStore(sessionDirectory)
  const state = store.getState()
  if (
    !state.session.some((session) => session.id === sessionId)
    && !Object.prototype.hasOwnProperty.call(state.message, sessionId)
  ) {
    return Promise.resolve()
  }

  const key = unexpectedAbortReconcileKey(sessionDirectory, sessionId)
  const existing = unexpectedAbortReconcileInFlight.get(key)
  if (existing) return existing.promise

  const token = Symbol(key)
  const promise = refetchSessionMessages(
    sessionId,
    sessionDirectory,
    () => unexpectedAbortReconcileInFlight.get(key)?.token === token,
  ).finally(() => {
    if (unexpectedAbortReconcileInFlight.get(key)?.token === token) {
      unexpectedAbortReconcileInFlight.delete(key)
    }
  })
  unexpectedAbortReconcileInFlight.set(key, { promise, token })
  return promise
}

/**
 * Session Undo: revert the root session's tree back to its first user message.
 * The first user message comes from the changes endpoint (the server's view of
 * the tree), falling back to the first user message in the local list.
 */
export async function undoSession(sessionId: string): Promise<void> {
  const rootSessionId = resolveRootSessionId(sessionId)
  const directory = getSessionDirectory(rootSessionId)
  const store = directoryStore(directory)

  assertSessionRevertMutationAllowed(rootSessionId, directory, "undo")

  let firstUserMessageID: string | undefined
  try {
    const changes = await opencodeClient.getSessionTreeChanges(rootSessionId, directory)
    firstUserMessageID = changes.firstUserMessageID ?? undefined
  } catch {
    // The local message list is the fallback source of truth.
  }

  const localFirstUserMessage = () => (store.getState().message[rootSessionId] ?? []).find((message) => message.role === "user")

  if (firstUserMessageID) {
    const known = (store.getState().message[rootSessionId] ?? []).some((message) => message.id === firstUserMessageID)
    if (!known) {
      try {
        await refetchSessionMessages(rootSessionId, directory)
      } catch {
        // Fall through to the local fallback below.
      }
      const stillMissing = !(store.getState().message[rootSessionId] ?? []).some((message) => message.id === firstUserMessageID)
      if (stillMissing) firstUserMessageID = undefined
    }
  }

  if (!firstUserMessageID) {
    firstUserMessageID = localFirstUserMessage()?.id
  }
  if (!firstUserMessageID) {
    throw new Error(translate("chat.sessionChanges.error.nothingToUndo"))
  }

  await revertToMessage(rootSessionId, firstUserMessageID)
}

/**
 * Unrevert — restore all previously reverted messages and files.
 * Aborts the session if busy, calls the tree-scoped unrevert, merges result.
 * `redo_unavailable` is not an error for the user: it toasts "Nothing to redo".
 */
export async function unrevertSession(sessionId: string): Promise<void> {
  assertRuntimeFeatureAvailable('revert');
  const sessionDirectory = getSessionDirectory(sessionId)
  const store = directoryStore(sessionDirectory)
  const state = store.getState()

  assertSessionRevertMutationAllowed(sessionId, sessionDirectory, "redo")

  // Abort if busy
  const status = state.session_status[sessionId]
  if (status && status.type !== "idle") {
    try {
      registerManualAbortGuard(sessionId, sessionDirectory, status)
      await sdk().session.abort(
        { sessionID: sessionId, directory: sessionDirectory },
        abortSourceHeaders("redo"),
      )
    } catch {
      // ignore abort errors; the abort never reached the server, so stop
      // masking live status.
      clearAbortGuard(sessionId)
    }
  }

  let result: Awaited<ReturnType<typeof opencodeClient.unrevertSessionScoped>>
  try {
    result = await opencodeClient.unrevertSessionScoped(sessionId, sessionDirectory)
  } catch (rawError) {
    if (isRevertErrorCode(rawError, "redo_unavailable")) {
      void import("sonner").then(({ toast }) => {
        toast.info(translate("chat.sessionChanges.toast.nothingToRedo"))
      }).catch(() => undefined)
      return
    }
    throw toUserFacingRevertError(rawError)
  }

  if (result?.session) {
    const current = store.getState()
    const sessions = [...current.session]
    const revertTransactions = { ...current.revert_transaction }
    delete revertTransactions[sessionId]
    const idx = sessions.findIndex((s) => s.id === sessionId)
    if (idx >= 0) {
      sessions[idx] = result.session
      store.setState({ session: sessions, revert_transaction: revertTransactions })
    } else {
      store.setState({ revert_transaction: revertTransactions })
    }
  }
  await refetchSessionMessages(sessionId, sessionDirectory)
  const restoredCount = result?.restored.length ?? 0
  if (!announcePartialMutation(result, true) && restoredCount > 0) {
    void import("sonner").then(({ toast }) => {
      toast.success(translate("chat.sessionChanges.toast.restored", { files: formatFileCount(restoredCount) }))
    }).catch(() => undefined)
  }
  settleSessionTreeAfterRevert(sessionDirectory, resolveRootSessionId(sessionId))
}

/**
 * Fork from a user message.
 *
 * 1. Extract text from the message for input restoration
 * 2. Call SDK session.fork()
 * 3. Insert the new session into the child store (so sidebar updates immediately)
 * 4. Switch to new session and set pending input text
 */
export async function forkFromMessage(sessionId: string, messageId: string): Promise<void> {
  const expectedNavigationRevision = getRetentionNavigationRevision()
  const sessionDirectory = getSessionDirectory(sessionId)
  const store = directoryStore(sessionDirectory)
  const state = store.getState()

  // Extract message text for input restoration (only non-synthetic text parts —
  // the server adds file content as synthetic text parts that should not be restored)
  const parts = state.part[messageId] ?? []
  const sourceMessage = (state.message[sessionId] ?? []).find((message) => message.id === messageId)
  const shouldRestoreInput = sourceMessage?.role !== "assistant"
  const messageText = shouldRestoreInput ? getRestorableText(parts) : ""

  const result = await sdk().session.fork({ sessionID: sessionId, directory: sessionDirectory, messageID: messageId })
  // The fork's native provenance (`fork`) survives decoding; its parentID stays null.
  const forkedSession = decodeDisplaySession(result.data)
  if (!forkedSession) return

  // Insert new session into child store so sidebar updates immediately
  const current = store.getState()
  const sessions = [...current.session]
  const searchResult = Binary.search(sessions, forkedSession.id, (s) => s.id)
  if (!searchResult.found) {
    sessions.splice(searchResult.index, 0, forkedSession)
    store.setState({ session: sessions })
  }

  // Switch to new session
  getSessionUIStore().getState().setCurrentSession(forkedSession.id, sessionDirectory, {
    expectedNavigationRevision,
    onApplied: () => { if (shouldRestoreInput) restoreUserMessageInput(forkedSession.id, parts, messageText) },
  })
}
