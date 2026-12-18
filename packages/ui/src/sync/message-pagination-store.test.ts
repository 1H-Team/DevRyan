import { beforeEach, describe, expect, test } from "bun:test"
import {
  DEFAULT_SESSION_MESSAGE_PAGINATION,
  clearSessionMessagePagination,
  clearSessionMessagePaginationDirectory,
  getSessionMessagePagination,
  getSessionMessagePaginationStoreForTest,
  isSessionMessageLoadCurrent,
  resetSessionMessagePaginationStoreForTest,
  runSessionMessageLoad,
  setSessionMessagePagination,
} from "./message-pagination-store"

const deferred = () => {
  let resolve!: () => void
  const promise = new Promise<void>((nextResolve) => {
    resolve = nextResolve
  })
  return { promise, resolve }
}

describe("shared session message pagination", () => {
  beforeEach(() => resetSessionMessagePaginationStoreForTest())

  test("preserves a session leaf for no-op and unrelated updates", () => {
    const first = setSessionMessagePagination("/repo/a/", "session-a", {
      initialized: true,
      cursor: "older-a",
    })
    const noOp = setSessionMessagePagination("/repo/a", "session-a", {
      initialized: true,
      cursor: "older-a",
    })
    setSessionMessagePagination("/repo/a", "session-b", { loading: true })

    expect(noOp).toBe(first)
    expect(getSessionMessagePagination("/repo/a", "session-a")).toBe(first)
  })

  test("coalesces concurrent loads for the same directory and session", async () => {
    const gate = deferred()
    let calls = 0
    const start = () => runSessionMessageLoad({
      directory: "/repo/a",
      sessionID: "session-a",
      task: async (token) => {
        calls += 1
        expect(isSessionMessageLoadCurrent("/repo/a", "session-a", token)).toBe(true)
        await gate.promise
        return true
      },
    })

    const first = start()
    const second = start()
    expect(second).toBe(first)
    await Promise.resolve()
    expect(calls).toBe(1)

    gate.resolve()
    expect(await first).toBe(true)
    expect(await second).toBe(true)
  })

  test("session cleanup invalidates a late load without touching siblings", async () => {
    const gate = deferred()
    let capturedToken = 0
    const pending = runSessionMessageLoad({
      directory: "/repo/a",
      sessionID: "session-a",
      task: async (token) => {
        capturedToken = token
        await gate.promise
        return isSessionMessageLoadCurrent("/repo/a", "session-a", token)
      },
    })
    setSessionMessagePagination("/repo/a", "session-a", { loading: true })
    const sibling = setSessionMessagePagination("/repo/a", "session-b", { initialized: true })
    await Promise.resolve()

    clearSessionMessagePagination("/repo/a", ["session-a"])
    expect(isSessionMessageLoadCurrent("/repo/a", "session-a", capturedToken)).toBe(false)
    expect(getSessionMessagePagination("/repo/a", "session-a")).toBe(DEFAULT_SESSION_MESSAGE_PAGINATION)
    expect(getSessionMessagePagination("/repo/a", "session-b")).toBe(sibling)

    gate.resolve()
    expect(await pending).toBe(false)
  })

  test("directory cleanup releases only that directory", () => {
    setSessionMessagePagination("/repo/a", "session-a", { initialized: true })
    const retained = setSessionMessagePagination("/repo/b", "session-b", { initialized: true })

    clearSessionMessagePaginationDirectory("/repo/a/")

    expect(getSessionMessagePagination("/repo/a", "session-a")).toBe(DEFAULT_SESSION_MESSAGE_PAGINATION)
    expect(getSessionMessagePagination("/repo/b", "session-b")).toBe(retained)
    expect(getSessionMessagePaginationStoreForTest().getState().byKey.size).toBe(1)
  })
})

// Characterization (CT1), written to be recordable: no beforeEach hook (its
// expression body is a proper tail call with no frame, and its reset moves the
// module state outside the case), each test resets in its own body, and only
// synchronous exports are called (runSessionMessageLoad's task would be a test
// function until the port map declares it).
describe("message pagination store characterization (CT1)", () => {
  test("an unknown session reads the frozen default", () => {
    resetSessionMessagePaginationStoreForTest()
    expect(getSessionMessagePagination("/repo/a", "s1")).toBe(DEFAULT_SESSION_MESSAGE_PAGINATION)
    expect(Object.isFrozen(DEFAULT_SESSION_MESSAGE_PAGINATION)).toBe(true)
  })

  test("directories are trimmed, use slashes and drop trailing slashes in the key", () => {
    resetSessionMessagePaginationStoreForTest()
    const written = setSessionMessagePagination("  C:\\repo\\a\\\\ ", "s1", { initialized: true })
    expect(getSessionMessagePagination("C:/repo/a", "s1")).toBe(written)
    expect(getSessionMessagePagination("/", "s1")).toBe(DEFAULT_SESSION_MESSAGE_PAGINATION)
    const root = setSessionMessagePagination("///", "s1", { cursor: "r" })
    expect(getSessionMessagePagination("/", "s1")).toBe(root)
  })

  test("a patch that changes nothing returns the current value and writes nothing", () => {
    resetSessionMessagePaginationStoreForTest()
    const before = getSessionMessagePaginationStoreForTest().getState()
    expect(setSessionMessagePagination("/repo/a", "s1", { limit: 200 })).toBe(DEFAULT_SESSION_MESSAGE_PAGINATION)
    expect(getSessionMessagePaginationStoreForTest().getState()).toBe(before)
  })

  test("clearing sessions skips empty ids and keeps the state when nothing is stored", () => {
    resetSessionMessagePaginationStoreForTest()
    setSessionMessagePagination("/repo/a", "s1", { loading: true })
    const before = getSessionMessagePaginationStoreForTest().getState()
    clearSessionMessagePagination("/repo/a", ["", "unknown"])
    expect(getSessionMessagePaginationStoreForTest().getState()).toBe(before)
    clearSessionMessagePagination("/repo/a", ["s1"])
    expect(getSessionMessagePagination("/repo/a", "s1")).toBe(DEFAULT_SESSION_MESSAGE_PAGINATION)
  })

  test("clearing a directory keeps a directory that only shares its prefix", () => {
    resetSessionMessagePaginationStoreForTest()
    setSessionMessagePagination("/repo/a", "s1", { cursor: "a" })
    const sibling = setSessionMessagePagination("/repo/ab", "s1", { cursor: "ab" })
    clearSessionMessagePaginationDirectory("/repo/a/")
    expect(getSessionMessagePagination("/repo/a", "s1")).toBe(DEFAULT_SESSION_MESSAGE_PAGINATION)
    expect(getSessionMessagePagination("/repo/ab", "s1")).toBe(sibling)
  })
})
