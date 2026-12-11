import { describe, expect, test } from "bun:test"
import type { Message, PermissionRequest, QuestionRequest } from "@opencode-ai/sdk/v2/client"
import {
  canDisposeDirectory,
  hasPendingBlockingRequests,
  pickDirectoriesToEvict,
} from "../eviction"
import { dropSessionCaches, getProtectedSessionCacheIds, pickSessionCacheEvictions } from "../session-cache"
import { INITIAL_STATE, type DirState, type State } from "../types"

const DAY_MS = 24 * 60 * 60 * 1000

function buildState(overrides: Partial<State> = {}): State {
  return {
    ...INITIAL_STATE,
    question: {},
    permission: {},
    ...overrides,
  }
}

function buildQuestion(overrides: Partial<QuestionRequest> = {}): QuestionRequest {
  return {
    id: "que_1",
    sessionID: "ses_1",
    questions: [{ question: "Continue?", header: "Q", options: [{ label: "Yes", description: "" }] }],
    ...overrides,
  } as QuestionRequest
}

function buildPermission(overrides: Partial<PermissionRequest> = {}): PermissionRequest {
  return {
    id: "perm_1",
    sessionID: "ses_1",
    permission: "bash",
    patterns: [],
    metadata: {},
    always: [],
    ...overrides,
  } as PermissionRequest
}

describe("hasPendingBlockingRequests", () => {
  test("returns false on undefined or empty state", () => {
    expect(hasPendingBlockingRequests(undefined)).toBe(false)
    expect(hasPendingBlockingRequests(buildState())).toBe(false)
  })

  test("returns true when at least one session has a pending question", () => {
    const state = buildState({ question: { ses_a: [buildQuestion()] } })
    expect(hasPendingBlockingRequests(state)).toBe(true)
  })

  test("returns true when at least one session has a pending permission", () => {
    const state = buildState({ permission: { ses_a: [buildPermission()] } })
    expect(hasPendingBlockingRequests(state)).toBe(true)
  })

  test("treats empty arrays under a session key as no pending work", () => {
    const state = buildState({ question: { ses_a: [] }, permission: { ses_b: [] } })
    expect(hasPendingBlockingRequests(state)).toBe(false)
  })
})

describe("pickDirectoriesToEvict", () => {
  test("does not evict an idle directory that has a pending question", () => {
    const stores = ["/idle-with-question", "/idle-empty"]
    const state = new Map<string, DirState>([
      ["/idle-with-question", { lastAccessAt: 0 }],
      ["/idle-empty", { lastAccessAt: 0 }],
    ])
    const list = pickDirectoriesToEvict({
      stores,
      state,
      pins: new Set(),
      max: 30,
      ttl: 1000,
      now: DAY_MS,
      hasPendingBlockingRequests: (dir) => dir === "/idle-with-question",
    })
    expect(list).toEqual(["/idle-empty"])
  })

  test("never includes a directory with pending blocking requests even under overflow pressure", () => {
    const stores = ["/active", "/overflow-with-permission", "/old-empty"]
    const state = new Map<string, DirState>([
      ["/active", { lastAccessAt: DAY_MS }],
      ["/overflow-with-permission", { lastAccessAt: DAY_MS - 100_000 }],
      ["/old-empty", { lastAccessAt: 0 }],
    ])
    const list = pickDirectoriesToEvict({
      stores,
      state,
      pins: new Set(),
      max: 1,
      ttl: 60_000,
      now: DAY_MS,
      hasPendingBlockingRequests: (dir) => dir === "/overflow-with-permission",
    })
    expect(list).not.toContain("/overflow-with-permission")
    expect(list).toContain("/old-empty")
  })

  test("falls back to legacy behavior when no predicate is provided", () => {
    const stores = ["/idle"]
    const state = new Map<string, DirState>([["/idle", { lastAccessAt: 0 }]])
    const list = pickDirectoriesToEvict({
      stores,
      state,
      pins: new Set(),
      max: 30,
      ttl: 1000,
      now: DAY_MS,
    })
    expect(list).toEqual(["/idle"])
  })
})

describe("canDisposeDirectory", () => {
  const baseInput = {
    directory: "/repo",
    hasStore: true,
    pinned: false,
    booting: false,
    loadingSessions: false,
    hasPendingBlockingRequests: false,
  }

  test("refuses to dispose a directory holding pending blocking requests", () => {
    expect(canDisposeDirectory({ ...baseInput, hasPendingBlockingRequests: true })).toBe(false)
  })

  test("permits disposal when no blocking requests are pending", () => {
    expect(canDisposeDirectory(baseInput)).toBe(true)
  })
})

describe("session cache eviction", () => {
  test("protects live and blocking sessions from per-directory cache eviction", () => {
    const protectedIds = getProtectedSessionCacheIds({
      session_status: {
        ses_busy: { type: "busy" },
        ses_idle: { type: "idle" },
      },
      session_diff: {},
      todo: {},
      message: {
        ses_streaming: [{ id: "msg_1", role: "assistant", time: { created: 1 } } as Message],
      },
      part: {},
      permission: {
        ses_permission: [buildPermission({ sessionID: "ses_permission" })],
      },
      question: {
        ses_question: [buildQuestion({ sessionID: "ses_question" })],
      },
    })

    expect(protectedIds).toEqual(new Set(["ses_busy", "ses_streaming", "ses_permission", "ses_question"]))

    const seen = new Set(["ses_old", "ses_busy", "ses_permission", "ses_question", "ses_streaming", "ses_current"])
    const evicted = pickSessionCacheEvictions({
      seen,
      keep: "ses_current",
      preserve: protectedIds,
      limit: 2,
    })

    expect(evicted).toEqual(["ses_old"])
    expect(seen.has("ses_busy")).toBe(true)
    expect(seen.has("ses_permission")).toBe(true)
    expect(seen.has("ses_question")).toBe(true)
    expect(seen.has("ses_streaming")).toBe(true)
  })
})

describe("eviction characterization (CT1)", () => {
  const plan = (overrides: Partial<Parameters<typeof pickDirectoriesToEvict>[0]>) => ({
    stores: [] as string[],
    state: new Map<string, DirState>(),
    pins: new Set<string>(),
    max: 30,
    ttl: 1000,
    now: DAY_MS,
    ...overrides,
  })

  test("a pinned idle directory is never evicted", () => {
    const list = pickDirectoriesToEvict(plan({
      stores: ["/pinned", "/free"],
      state: new Map([["/pinned", { lastAccessAt: 0 }], ["/free", { lastAccessAt: 0 }]]),
      pins: new Set(["/pinned"]),
    }))
    expect(list).toEqual(["/free"])
  })

  test("a directory idle exactly the ttl is evicted", () => {
    const list = pickDirectoriesToEvict(plan({
      stores: ["/edge"],
      state: new Map([["/edge", { lastAccessAt: 1_000 }]]),
      ttl: 1_000,
      now: 2_000,
    }))
    expect(list).toEqual(["/edge"])
  })

  test("overflow evicts only as many fresh directories as exceed the maximum, oldest first", () => {
    const list = pickDirectoriesToEvict(plan({
      stores: ["/a", "/b", "/c"],
      state: new Map([["/a", { lastAccessAt: 3 }], ["/b", { lastAccessAt: 1 }], ["/c", { lastAccessAt: 2 }]]),
      max: 2,
      ttl: 60_000,
      now: 10,
    }))
    expect(list).toEqual(["/b"])
  })

  test("a booting directory cannot be disposed", () => {
    expect(canDisposeDirectory({
      directory: "/repo",
      hasStore: true,
      pinned: false,
      booting: true,
      loadingSessions: false,
      hasPendingBlockingRequests: false,
    })).toBe(false)
  })
})

describe("session cache characterization (CT1)", () => {
  test("pickSessionCacheEvictions moves the kept session to the newest place and evicts the oldest down to the limit", () => {
    const seen = new Set(["a", "b", "c", "d"])
    expect(pickSessionCacheEvictions({ seen, keep: "a", limit: 2 })).toEqual(["b", "c"])
    expect([...seen]).toEqual(["d", "a"])
  })

  test("pickSessionCacheEvictions keeps exactly the limit", () => {
    const seen = new Set(["a", "b", "c"])
    expect(pickSessionCacheEvictions({ seen, keep: "c", limit: 2 })).toEqual(["a"])
    expect([...seen]).toEqual(["b", "c"])
  })

  test("dropSessionCaches deletes the dropped sessions and the parts of their messages", () => {
    const store = {
      session_status: { s1: { type: "idle" as const }, s2: { type: "idle" as const } },
      session_diff: { s1: [] },
      todo: { s1: [] },
      message: {
        s1: [{ id: "m1", sessionID: "s1", role: "user", time: { created: 1 } } as Message],
        s2: [{ id: "m2", sessionID: "s2", role: "user", time: { created: 1 } } as Message],
      },
      part: { m1: [], m2: [], other: [{ id: "p", sessionID: "s1", messageID: "x", type: "text", text: "" }] },
      permission: { s1: [] },
      question: { s1: [] },
    } as unknown as Parameters<typeof dropSessionCaches>[0]
    dropSessionCaches(store, ["s1", ""])
    expect(Object.keys(store.message)).toEqual(["s2"])
    expect(Object.keys(store.part)).toEqual(["m2"])
    expect(Object.keys(store.session_status)).toEqual(["s2"])
    expect(Object.keys(store.todo)).toEqual([])
  })
})
