import type { OpencodeClient, PermissionRequest, Project, QuestionRequest, SessionStatus } from "@opencode-ai/sdk/v2/client"
import { filterSessionStatusSnapshotThroughAbortGuard } from "./abort-retry-guard"
import { isTransientError, retry } from "./retry"
import { describeStartupCode } from "@devryan/shared-runtime/startup-diagnostics.js"
import { parseStartupHealth } from "@/lib/startup/health"
import { directoryBootstrapRequest } from "./directory-bootstrap-request"
import { requestSignature } from "./request-signature"
import { settleStreamingSessions } from "./streaming"
import type { GlobalState, State } from "./types"

const cmp = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0)
const QUESTION_PARTIAL_HEADER = "x-devryan-question-partial"

/** The server runs, but this project is not open because of something in its own files. */
const PROJECT_LEFT_OUT = "native_project_left_out"
const isProjectLeftOut = (error: unknown) => (error as { code?: unknown } | undefined)?.code === PROJECT_LEFT_OUT

/**
 * SDK returns `{ data, error, response }` without throwing on non-2xx.
 * The silent `x.data!` / `x.data ?? []` pattern lets HTTP 5xx warmup
 * errors become empty state. Wrap into a real Error so retry() fires.
 */
function unwrap<T>(
  result: { data?: T; error?: unknown; response?: { status?: number } },
  name: string,
): T {
  if (result.error) {
    const rawError = result.error
    const status = result.response?.status
    const body = typeof rawError === "object" && rawError !== null
      ? rawError as { message?: unknown; error?: unknown; code?: unknown }
      : undefined
    const message = body?.message !== undefined ? String(body.message)
      : typeof body?.error === "string" ? body.error : String(rawError)
    // Written for the person; the name of the request would only confuse.
    const err = isProjectLeftOut(body) ? Object.assign(new Error(message), { code: PROJECT_LEFT_OUT })
      : new Error(`${name} failed${status ? ` (${status})` : ""}: ${message}`)
    if (status !== undefined) {
      ;(err as Error & { status?: number }).status = status
    }
    throw err
  }
  if (result.data === undefined) {
    // No error + no data: ambiguous, treat as transient so retry fires.
    const err = new Error(`${name} returned no data`)
    ;(err as Error & { status?: number }).status = 503
    throw err
  }
  return result.data
}

function groupBySession<T extends { id: string; sessionID: string }>(input: T[]) {
  return input.reduce<Record<string, T[]>>((acc, item) => {
    if (!item?.id || !item.sessionID) return acc
    const list = acc[item.sessionID]
    if (list) list.push(item)
    else acc[item.sessionID] = [item]
    return acc
  }, {})
}

function projectID(directory: string, projects: Project[]) {
  return projects.find(
    (project) => project.worktree === directory || project.sandboxes?.includes(directory),
  )?.id
}

export async function syncQuestionSnapshot(input: {
  directory: string
  sdk: OpencodeClient
  getState: () => State
  set: (patch: Partial<State>) => void
}) {
  const { directory, sdk, getState, set } = input
  const before = getState()
  const x = await sdk.question.list(directory ? { directory } : undefined)
  if (x.error) {
    const status = x.response?.status
    const err = new Error(`question.list failed${status ? ` (${status})` : ""}: ${String(x.error)}`)
    if (status !== undefined) (err as Error & { status?: number }).status = status
    throw err
  }

  const partialSource = x.response?.headers?.get(QUESTION_PARTIAL_HEADER)
  const grouped = groupBySession(
    (x.data ?? []).filter((q): q is QuestionRequest => !!q?.id && !!q.sessionID),
  )
  const current = getState()
  const merged = { ...current.question }
  for (const [sessionID, questions] of Object.entries(grouped)) {
    // A reply or a new question received after this fetch started wins over
    // the snapshot, including an asked/replied cycle with the same empty IDs.
    if (current.question[sessionID] !== before.question[sessionID]) continue
    if (partialSource) {
      const byID = new Map((current.question[sessionID] ?? []).map((question) => [question.id, question]))
      for (const question of questions) byID.set(question.id, question)
      merged[sessionID] = [...byID.values()].sort((a, b) => cmp(a.id, b.id))
      continue
    }
    merged[sessionID] = questions
      .filter((q) => !!q?.id)
      .sort((a, b) => cmp(a.id, b.id))
  }
  if (!partialSource) {
    for (const sessionID of Object.keys(before.question)) {
      if (grouped[sessionID]) continue
      if (current.question[sessionID] !== before.question[sessionID]) continue
      delete merged[sessionID]
    }
  }
  set({ question: merged })

  if (partialSource) {
    const err = new Error(`question.list returned a partial snapshot (${partialSource} unavailable)`)
    ;(err as Error & { status?: number }).status = 503
    throw err
  }
}

// ---------------------------------------------------------------------------
// Bootstrap global state
// ---------------------------------------------------------------------------

export async function bootstrapGlobal(
  sdk: OpencodeClient,
  set: (patch: Partial<GlobalState>) => void,
  signal?: AbortSignal,
): Promise<{ ready: boolean; retryable: boolean; error?: string }> {
  signal?.throwIfAborted()
  const publish = (patch: Partial<GlobalState>) => { if (!signal?.aborted) set(patch) }
  const results = await Promise.allSettled([
    retry(() => sdk.path.get(undefined, { signal }).then((x) => publish({ path: unwrap(x, "path.get") }))),
    retry(() => sdk.global.config.get({ signal }).then((x) => publish({ config: unwrap(x, "global.config.get") }))),
    retry(() =>
      sdk.project.list(undefined, { signal }).then((x) => {
        const data = unwrap(x, "project.list")
        const projects = data
          .filter((p): p is Project => !!p?.id)
          .filter((p) => !!p.worktree && !p.worktree.includes("opencode-test"))
          .sort((a, b) => cmp(a.id, b.id))
        publish({ projects })
      }),
    ),
    retry(() => sdk.provider.list(undefined, { signal }).then((x) => publish({ providers: unwrap(x, "provider.list") }))),
  ])

  signal?.throwIfAborted()
  const errors = results
    .filter((r): r is PromiseRejectedResult => r.status === "rejected")
    .map((r) => r.reason)

  // A partial bootstrap is not ready either: native readiness can change
  // between the health gate and these requests. Only a terminal health state wins.
  if (errors.length > 0) {
    let message = errors[0] instanceof Error ? errors[0].message : String(errors[0])
    let hasAuthoritativeHealthFailure = false
    try {
      const healthRes = await fetch("/health", { signal: signal ? AbortSignal.any([signal, AbortSignal.timeout(4000)]) : AbortSignal.timeout(4000) })
      if (healthRes.ok) {
        const health = await healthRes.json()
        const startup = parseStartupHealth(health)?.startup
        if (startup?.state === "failed") {
          message = describeStartupCode(startup.code) || startup.code || "OpenCode could not start"
          hasAuthoritativeHealthFailure = true
        } else if (!startup && health.lastOpenCodeError) {
          message = health.lastOpenCodeError
          hasAuthoritativeHealthFailure = true
        } else if (!startup && health.openCodeRunning === false) {
          message = "OpenCode process is not running"
          hasAuthoritativeHealthFailure = true
        }
      }
    } catch {
      // health endpoint itself unreachable — use the original error
    }
    signal?.throwIfAborted()
    if (!hasAuthoritativeHealthFailure && errors.every(isTransientError)) {
      console.warn("[bootstrap] global bootstrap transient failure; retrying", message)
      publish({ ready: false, error: undefined })
      return { ready: false, retryable: true, error: message }
    }
    console.error("[bootstrap] global bootstrap failed", errors[0])
    publish({ ready: true, error: { type: "init", message } })
    return { ready: false, retryable: false, error: message }
  } else {
    publish({ ready: true, error: undefined })
    return { ready: true, retryable: false }
  }
}

// ---------------------------------------------------------------------------
// Bootstrap per-directory state
// ---------------------------------------------------------------------------

export async function bootstrapDirectory(input: {
  directory: string
  sdk: OpencodeClient
  getState: () => State
  set: (patch: Partial<State>) => void
  global: {
    config: Record<string, unknown>
    projects: Project[]
    providers: { all: unknown[]; connected: unknown[]; default: Record<string, unknown> }
  }
  signal?: AbortSignal
  loadSessions: (directory: string, signal: AbortSignal) => Promise<void> | void
}) {
  const { directory, sdk, getState, global: g } = input
  const set = (patch: Partial<State>) => { if (!input.signal?.aborted) input.set(patch) }
  if (input.signal?.aborted) return
  set({ bootstrapError: undefined })
  const state = getState()
  const loading = state.status !== "complete"

  // Seed from global state while we fetch directory-specific data
  const seededProject = projectID(directory, g.projects)
  if (seededProject) set({ project: seededProject })
  if (state.provider.all.length === 0 && g.providers.all.length > 0) {
    set({ provider: g.providers as State["provider"] })
  }
  if (Object.keys(state.config ?? {}).length === 0 && Object.keys(g.config ?? {}).length > 0) {
    set({ config: g.config as State["config"] })
  }
  if (loading) set({ status: "partial" })

  // ---------------------------------------------------------------------------
  // Phase 1: Critical path — block until these resolve so the UI can render.
  // These are the minimum data needed to show a functional chat interface.
  // ---------------------------------------------------------------------------
  set({ sessionListStatus: "loading", sessionListError: undefined })
  const request = <T>(name: Parameters<typeof directoryBootstrapRequest>[0], work: (signal: AbortSignal) => Promise<T>) =>
    directoryBootstrapRequest(name, work, { signal: input.signal })
  const statusBefore = getState().session_status
  // Attach the rejection handler immediately while independent directory requests run.
  const sessions = request("sessions", signal => Promise.resolve(input.loadSessions(directory, signal)))
    .then(() => ({ ok: true as const }), error => {
      const message = error instanceof Error ? error.message : String(error)
      set({ sessionListStatus: "error", sessionListError: message, bootstrapError: message })
      return { ok: false as const }
    })
  const phase1Results = await Promise.allSettled([
    seededProject
      ? Promise.resolve()
      : request("project", signal => sdk.project.current({ directory }, { signal }).then(x => unwrap(x, "project.current")))
        .then(data => set({ project: data.id })),
    request("providers", signal => sdk.provider.list({ directory }, { signal }).then(x => unwrap(x, "provider.list")))
      .then(provider => set({ provider })),
    request("config", signal => sdk.config.get({ directory }, { signal }).then(x => unwrap(x, "config.get")))
      .then(config => set({ config })),
    request("path", signal => sdk.path.get({ directory }, { signal }).then(x => unwrap(x, "path.get")))
      .then(data => {
        set({ path: data })
        const next = projectID(data.directory ?? directory, g.projects)
        if (next) set({ project: next })
      }),
    request("status", signal => sdk.session.status({ directory }, { signal }).then(x => unwrap(x, "session.status")))
      .then(statuses => {
        if (input.signal?.aborted) return
        const current = getState().session_status
        const merged = { ...filterSessionStatusSnapshotThroughAbortGuard(statuses) }
        // Live changes received during this snapshot win, including removal.
        for (const id of new Set([...Object.keys(statusBefore), ...Object.keys(current)])) {
          if (current[id] === statusBefore[id]) continue
          if (current[id]) merged[id] = current[id]
          else delete merged[id]
        }
        set({ session_status: merged })
      }),
  ])
  if (input.signal?.aborted) return

  const phase1Errors = phase1Results
    .filter((r): r is PromiseRejectedResult => r.status === "rejected")
    .map((r) => r.reason)

  // Nothing of a project that is not open can be loaded, and trying again changes nothing. The app goes on
  // without it, so that its person can read why (OpenCodeProfileNotices) and use or add another project.
  if (phase1Errors.some(isProjectLeftOut)) {
    await sessions
    set({ status: "complete", bootstrapError: undefined, sessionListStatus: "ready", sessionListError: undefined })
    return
  }

  // path.get and session.status have no global-state fallback.
  // If either fails, the UI cannot safely advance to "complete".
  const [, , , pathResult, sessionStatusResult] = phase1Results
  const criticalPhase1Failed =
    pathResult.status === "rejected" || sessionStatusResult.status === "rejected"

  if (phase1Errors.length === phase1Results.length || criticalPhase1Failed) {
    console.error(`[bootstrap] directory bootstrap failed for ${directory}`, phase1Errors[0])
    const error = phase1Errors[0]
    set({ bootstrapError: error instanceof Error ? error.message : String(error) })
    return
  }

  // ---------------------------------------------------------------------------
  // Recover interactive questions and permissions while sessions finish.
  // ---------------------------------------------------------------------------
  void Promise.allSettled([
    retry(() => syncQuestionSnapshot({ directory, sdk, getState, set })),
    retry(async () => {
      const before = getState()
      const beforeSignatures = new Map(
        Object.entries(before.permission ?? {}).map(([sessionID, permissions]) => [sessionID, requestSignature(permissions)]),
      )
      const x = await sdk.permission.list(directory ? { directory } : undefined)
      if (x.error) {
        const status = (x as { response?: { status?: number } }).response?.status
        const err = new Error(`permission.list failed${status ? ` (${status})` : ""}: ${String(x.error)}`)
        if (status !== undefined) (err as Error & { status?: number }).status = status
        throw err
      }
      const grouped = groupBySession(
        (x.data ?? []).filter((perm): perm is PermissionRequest => !!perm?.id && !!perm?.sessionID),
      )
      const current = getState()
      const merged = { ...current.permission }
      for (const [sessionID, perms] of Object.entries(grouped)) {
        merged[sessionID] = perms
          .filter((p) => !!p?.id)
          .sort((a, b) => cmp(a.id, b.id))
      }
      for (const sessionID of beforeSignatures.keys()) {
        if (grouped[sessionID]) continue
        const beforeSignature = beforeSignatures.get(sessionID) ?? ""
        const currentSignature = requestSignature(current.permission[sessionID])
        if (currentSignature !== beforeSignature) continue
        delete merged[sessionID]
      }
      set({ permission: merged })
    }),
  ]).then((results) => {
    const errors = results
      .filter((r): r is PromiseRejectedResult => r.status === "rejected")
      .map((r) => r.reason)
    if (errors.length) {
      console.error(`[bootstrap] deferred phase failed for ${directory}`, errors[0])
    }
  })

  // ---------------------------------------------------------------------------
  // Join the first session list before declaring directory readiness.
  // Empty history is valid, but only after a successful session.list response.
  // ---------------------------------------------------------------------------
  try {
    const sessionResult = await sessions
    if (input.signal?.aborted || !sessionResult.ok) return
    const loadedState = getState()
    let reconciledStatuses = loadedState.session_status
    const materializedIdleSessionIds: string[] = []
    for (const session of loadedState.session) {
      if (!session?.id || Object.hasOwn(reconciledStatuses, session.id)) continue
      if (reconciledStatuses === loadedState.session_status) {
        reconciledStatuses = { ...loadedState.session_status }
      }
      reconciledStatuses[session.id] = { type: "idle" } as SessionStatus
      materializedIdleSessionIds.push(session.id)
    }
    settleStreamingSessions(materializedIdleSessionIds)
    set({
      status: "complete",
      sessionListStatus: "ready",
      sessionListError: undefined,
      ...(reconciledStatuses === loadedState.session_status
        ? {}
        : { session_status: reconciledStatuses }),
    })
    void Promise.allSettled([
      retry(() => sdk.app.agents({ directory }, { signal: input.signal }).then(x => set({ agent: unwrap(x, "app.agents") }))),
      retry(() => sdk.lsp.status({ directory }, { signal: input.signal }).then(x => set({ lsp: unwrap(x, "lsp.status") }))),
      retry(() => sdk.vcs.get({ directory }, { signal: input.signal }).then(x => {
        if (x.error) throw new Error(`vcs.get failed: ${String(x.error)}`)
        set({ vcs: x.data ?? getState().vcs })
      })),
    ])
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err)
    console.error(`[bootstrap] session load failed for ${directory}`, err)
    set({ sessionListStatus: "error", sessionListError: message })
  }
}
