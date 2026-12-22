import { beforeEach, describe, expect, test } from "bun:test"
import {
  captureSessionPrefetchRevision,
  clearSessionPrefetchDirectory,
  getSessionPrefetch,
  getSessionPrefetchCacheSizesForTest,
  isSessionPrefetchCurrent,
  resetSessionPrefetchCacheForTest,
  runSessionPrefetch,
  setSessionPrefetch,
} from "./session-prefetch-cache"

const deferred = () => {
  let resolve!: () => void
  const promise = new Promise<void>((nextResolve) => {
    resolve = nextResolve
  })
  return { promise, resolve }
}

describe("session prefetch directory disposal", () => {
  beforeEach(() => resetSessionPrefetchCacheForTest())

  test("clears cache, in-flight markers, and revisions without stale repopulation", async () => {
    const gate = deferred()
    const pending = runSessionPrefetch({
      directory: "/repo/a",
      sessionID: "session-a",
      task: async (revision) => {
        await gate.promise
        setSessionPrefetch({
          directory: "/repo/a",
          sessionID: "session-a",
          limit: 200,
          complete: true,
          revision,
        })
        return undefined
      },
    })
    setSessionPrefetch({
      directory: "/repo/b",
      sessionID: "session-b",
      limit: 200,
      complete: true,
    })

    expect(getSessionPrefetchCacheSizesForTest()).toEqual({ cache: 1, inflight: 1, revisions: 1 })
    clearSessionPrefetchDirectory("/repo/a")
    expect(getSessionPrefetchCacheSizesForTest()).toEqual({ cache: 1, inflight: 0, revisions: 0 })

    gate.resolve()
    await pending
    expect(getSessionPrefetch("/repo/a", "session-a")).toBe(undefined)
    expect(getSessionPrefetch("/repo/b", "session-b")?.complete).toBe(true)
    expect(getSessionPrefetchCacheSizesForTest()).toEqual({ cache: 1, inflight: 0, revisions: 0 })
  })

  test("removes completed revision bookkeeping", async () => {
    await runSessionPrefetch({
      directory: "/repo/a",
      sessionID: "session-a",
      task: async (revision) => {
        expect(isSessionPrefetchCurrent("/repo/a", "session-a", revision)).toBe(true)
        return undefined
      },
    })

    expect(getSessionPrefetchCacheSizesForTest()).toEqual({ cache: 0, inflight: 0, revisions: 0 })
  })

  test("invalidates a captured revision across directory disposal", () => {
    const revision = captureSessionPrefetchRevision("/repo/a", "session-a")
    expect(isSessionPrefetchCurrent("/repo/a", "session-a", revision)).toBe(true)
    clearSessionPrefetchDirectory("/repo/a")
    expect(isSessionPrefetchCurrent("/repo/a", "session-a", revision)).toBe(false)
  })

  test("returns all retained counts to zero after 100 directory cycles", () => {
    for (let index = 0; index < 100; index += 1) {
      const directory = `/repo/cycle-${index}`
      setSessionPrefetch({ directory, sessionID: `session-${index}`, limit: 200, complete: true })
      clearSessionPrefetchDirectory(directory)
    }

    expect(getSessionPrefetchCacheSizesForTest()).toEqual({ cache: 0, inflight: 0, revisions: 0 })
  })
})

// Characterization (CT1), written to be recordable: no beforeEach hook (its
// expression body is a proper tail call with no frame, and its reset moves the
// module state outside the case), each test resets in its own body, and only
// synchronous exports are called (runSessionPrefetch's task would be a test
// function until the port map declares it).
describe("session prefetch cache characterization (CT1)", () => {
  test("revisions are captured once per session and count up across sessions", () => {
    resetSessionPrefetchCacheForTest()
    expect(captureSessionPrefetchRevision("/repo/a", "s1")).toBe(1)
    expect(captureSessionPrefetchRevision("/repo/a", "s1")).toBe(1)
    expect(captureSessionPrefetchRevision("/repo/a", "s2")).toBe(2)
    expect(isSessionPrefetchCurrent("/repo/a", "s1", 1)).toBe(true)
    expect(isSessionPrefetchCurrent("/repo/a", "s1", 2)).toBe(false)
  })

  test("a set with the current revision writes the cache and retires the revision", () => {
    resetSessionPrefetchCacheForTest()
    const revision = captureSessionPrefetchRevision("/repo/a", "s1")
    expect(setSessionPrefetch({ directory: "/repo/a", sessionID: "s1", limit: 50, cursor: "c", complete: false, at: 7, revision })).toBe(true)
    expect(getSessionPrefetch("/repo/a", "s1")).toEqual({ limit: 50, cursor: "c", complete: false, at: 7 })
    expect(isSessionPrefetchCurrent("/repo/a", "s1", revision)).toBe(false)
    expect(getSessionPrefetchCacheSizesForTest()).toEqual({ cache: 1, inflight: 0, revisions: 0 })
  })

  test("a set with a stale revision writes nothing", () => {
    resetSessionPrefetchCacheForTest()
    captureSessionPrefetchRevision("/repo/a", "s1")
    expect(setSessionPrefetch({ directory: "/repo/a", sessionID: "s1", limit: 50, complete: true, at: 1, revision: 99 })).toBe(false)
    expect(getSessionPrefetch("/repo/a", "s1")).toBeUndefined()
  })

  test("a set without a revision always writes", () => {
    resetSessionPrefetchCacheForTest()
    expect(setSessionPrefetch({ directory: "/repo/a", sessionID: "s1", limit: 10, complete: true, at: 3 })).toBe(true)
    expect(getSessionPrefetch("/repo/a", "s1")).toEqual({ limit: 10, cursor: undefined, complete: true, at: 3 })
  })

  test("clearing a directory leaves a directory that only shares its prefix", () => {
    resetSessionPrefetchCacheForTest()
    setSessionPrefetch({ directory: "/repo/a", sessionID: "s1", limit: 10, complete: true, at: 3 })
    setSessionPrefetch({ directory: "/repo/ab", sessionID: "s1", limit: 10, complete: true, at: 3 })
    captureSessionPrefetchRevision("/repo/a", "s2")
    clearSessionPrefetchDirectory("/repo/a")
    expect(getSessionPrefetch("/repo/a", "s1")).toBeUndefined()
    expect(getSessionPrefetch("/repo/ab", "s1")?.limit).toBe(10)
    expect(getSessionPrefetchCacheSizesForTest()).toEqual({ cache: 1, inflight: 0, revisions: 0 })
  })
})
