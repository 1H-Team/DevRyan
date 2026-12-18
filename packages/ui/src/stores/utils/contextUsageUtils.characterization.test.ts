import { describe, expect, test } from "bun:test"
import type { Message } from "@opencode-ai/sdk/v2"
import type { SessionContextUsage } from "@/stores/types/sessionTypes"
import {
  attachRelatedSubagentContextUsage,
  buildContextUsageFromProviderSnapshot,
  buildContextUsageFromTokenBreakdown,
  getContextUsageFromMessages,
  getContextUsageRequestState,
  getProviderContextUsageFromMessages,
  getSubagentContextUsageForSession,
  isSameSessionContextUsage,
  type ContextUsageMessage,
} from "./contextUsageUtils"
import { resolveModelContextCapacity, UNAVAILABLE_MODEL_CONTEXT_CAPACITY } from "./modelContextCapacity"

// Characterization tests (C20): what the context usage helpers do today, quirks included. Each test builds its own
// inputs and passes explicit times, so no test reads the clock.

const message = (value: Record<string, unknown>): Message => value as unknown as Message
const withParts = (info: Record<string, unknown>, parts: Array<Record<string, unknown>>): ContextUsageMessage => (
  { info: message(info), parts: parts as never }
)

const usage = (overrides: Partial<SessionContextUsage> = {}): SessionContextUsage => ({
  activeInputTokens: 100,
  lastOutputTokens: 10,
  source: "message-fallback",
  updatedAt: 5,
  percentage: 10,
  capacityLimit: 1_000,
  capacityBasis: "context",
  inputLimit: null,
  contextLimit: 1_000,
  outputLimit: null,
  tokenBreakdown: { input: 100, output: 10, reasoning: 0, cacheRead: 0, cacheWrite: 0, total: 100 },
  hasTokenBreakdown: true,
  ...overrides,
})

describe("model context capacity characterization (C20)", () => {
  test("an input limit equal to the context limit is the capacity", () => {
    expect(resolveModelContextCapacity({ limit: { input: 500, context: 500 } })).toEqual({
      capacityLimit: 500,
      capacityBasis: "input",
      inputLimit: 500,
      contextLimit: 500,
      outputLimit: null,
    })
  })

  test("zero, negative and infinite limits are unavailable; an output-only model keeps its output limit", () => {
    expect(resolveModelContextCapacity({ limit: { input: 0, context: -1, output: Number.POSITIVE_INFINITY } }))
      .toBe(UNAVAILABLE_MODEL_CONTEXT_CAPACITY)
    const outputOnly = resolveModelContextCapacity({ limit: { output: 4_096 } })
    expect(outputOnly).not.toBe(UNAVAILABLE_MODEL_CONTEXT_CAPACITY)
    expect(outputOnly).toEqual({
      capacityLimit: null,
      capacityBasis: "unavailable",
      inputLimit: null,
      contextLimit: null,
      outputLimit: 4_096,
    })
  })

  test("an array is no record: its limit is not read", () => {
    const model = Object.assign([], { limit: { context: 8_000 } })
    expect(resolveModelContextCapacity(model)).toBe(UNAVAILABLE_MODEL_CONTEXT_CAPACITY)
    expect(resolveModelContextCapacity({ limit: Object.assign([], { context: 8_000 }) })).toBe(UNAVAILABLE_MODEL_CONTEXT_CAPACITY)
  })

  test("the variant name is trimmed; an unknown or blank variant falls back to the model", () => {
    const model = { limit: { context: 1_000 }, variants: { fast: { limit: { context: 2_000 } } } }
    expect(resolveModelContextCapacity(model, "  fast ").capacityLimit).toBe(2_000)
    expect(resolveModelContextCapacity(model, "slow").capacityLimit).toBe(1_000)
    expect(resolveModelContextCapacity(model, "   ").capacityLimit).toBe(1_000)
    expect(resolveModelContextCapacity(model, null).capacityLimit).toBe(1_000)
  })

  test("preferring the context window without one keeps the input rule", () => {
    expect(resolveModelContextCapacity({ limit: { input: 300 } }, undefined, { preferContext: true })).toEqual({
      capacityLimit: 300,
      capacityBasis: "input",
      inputLimit: 300,
      contextLimit: null,
      outputLimit: null,
    })
  })
})

describe("token breakdown characterization (C20)", () => {
  test("token counts are rounded half up, and fractions below a half of a token are zero", () => {
    const result = getContextUsageFromMessages([
      message({ id: "a", role: "assistant", time: { created: 1 }, tokens: { input: 2.5, output: 1.4, reasoning: 0.4, cache: { read: 0.5, write: 3.49 } } }),
    ], resolveModelContextCapacity({ limit: { context: 100 } }))
    expect(result?.tokenBreakdown).toEqual({ input: 3, output: 1, reasoning: 0, cacheRead: 1, cacheWrite: 3, total: 7 })
    expect(result?.activeInputTokens).toBe(7)
  })

  test("a number of tokens is the total only; a cache that is no object counts nothing", () => {
    const fromNumber = getContextUsageFromMessages([
      message({ id: "a", role: "assistant", time: { completed: 9 }, tokens: 42.6 }),
    ], resolveModelContextCapacity({ limit: { context: 100 } }))
    expect(fromNumber?.tokenBreakdown).toEqual({ input: 0, output: 0, reasoning: 0, cacheRead: 0, cacheWrite: 0, total: 43 })
    expect(fromNumber?.hasTokenBreakdown).toBe(false)

    const stringCache = getContextUsageFromMessages([
      message({ id: "b", role: "assistant", time: { completed: 9 }, tokens: { input: 5, cache: "10" } }),
    ], resolveModelContextCapacity({ limit: { context: 100 } }))
    expect(stringCache?.tokenBreakdown.cacheRead).toBe(0)
    expect(stringCache?.activeInputTokens).toBe(5)
  })

  test("of several measured step-finish parts the newest wins; other part types are not read", () => {
    const result = getContextUsageFromMessages([
      withParts({ id: "a", role: "assistant", time: { completed: 3 } }, [
        { id: "p1", type: "step-finish", tokens: { input: 10 } },
        { id: "p2", type: "step-finish", tokens: { input: 20 } },
        { id: "p3", type: "text", tokens: { input: 99 } },
      ]),
    ], resolveModelContextCapacity({ limit: { context: 100 } }))
    expect(result?.activeInputTokens).toBe(20)
  })
})

describe("context usage from messages characterization (C20)", () => {
  test("a /compact text with spaces around it is a boundary; content counts when text is no string", () => {
    const capacity = resolveModelContextCapacity({ limit: { context: 1_000 } })
    const spaced = getContextUsageFromMessages([
      withParts({ id: "old", role: "assistant", time: { completed: 1 }, tokens: { input: 900 } }, []),
      withParts({ id: "compact", role: "user" }, [{ id: "t", type: "text", text: "  /compact \n" }]),
    ], capacity)
    expect(spaced).toBeNull()

    const fromContent = getContextUsageRequestState([
      withParts({ id: "old", role: "assistant", tokens: { input: 900 } }, []),
      withParts({ id: "compact-content", role: "user" }, [{ id: "t", type: "text", text: 7, content: "/compact" }]),
    ])
    expect(fromContent).toEqual({ providerID: null, lastMessageId: null, activeInputTokens: 0, compactionBoundaryId: "compact-content" })
  })

  test("the request state names the newest measured assistant, its provider and the boundary", () => {
    expect(getContextUsageRequestState([
      withParts({ id: "boundary", role: "user" }, [{ id: "c", type: "compaction" }]),
      withParts({ id: "a1", role: "assistant", providerID: "openai", tokens: { input: 40, cache: { read: 2, write: 3 } } }, []),
      withParts({ id: "a2", role: "assistant", providerID: 7, tokens: { input: 0 } }, []),
      withParts({ id: "a3", role: "user", tokens: { input: 70 } }, []),
    ])).toEqual({ providerID: "openai", lastMessageId: "a1", activeInputTokens: 45, compactionBoundaryId: "boundary" })

    expect(getContextUsageRequestState([])).toEqual({
      providerID: null,
      lastMessageId: null,
      activeInputTokens: 0,
      compactionBoundaryId: null,
    })
  })

  test("the completion time wins over the creation time; a missing id leaves lastMessageId present but undefined", () => {
    const result = getContextUsageFromMessages([
      message({ role: "assistant", providerID: "", time: { created: 10, completed: 20 }, tokens: { input: 50 } }),
    ], resolveModelContextCapacity({ limit: { context: 200 } }))
    expect(result?.updatedAt).toBe(20)
    expect(Object.keys(result ?? {})).not.toContain("providerID")
    expect(Object.keys(result ?? {})).toContain("lastMessageId")
    expect(result?.lastMessageId).toBeUndefined()
    expect(result?.percentage).toBe(25)
  })

  test("a provider's model is matched by id with the message's variant", () => {
    const providers = [
      { id: "p", models: [{ id: "other", limit: { context: 50 } }, { id: "m", limit: { context: 100 }, variants: { big: { limit: { context: 400 } } } }] },
    ]
    const result = getProviderContextUsageFromMessages([
      message({ id: "a", role: "assistant", providerID: "p", modelID: "m", variant: "big", time: { completed: 1 }, tokens: { input: 100 } }),
    ], providers)
    expect(result?.capacityLimit).toBe(400)
    expect(result?.percentage).toBe(25)

    const unknown = getProviderContextUsageFromMessages([
      message({ id: "a", role: "assistant", providerID: "p", modelID: "missing", time: { completed: 1 }, tokens: { input: 100 } }),
    ], providers)
    expect(unknown?.capacityBasis).toBe("unavailable")
    expect(unknown?.percentage).toBeNull()
  })
})

describe("context usage builders characterization (C20)", () => {
  test("a breakdown's active input becomes its total; processed input and the provider are optional", () => {
    const built = buildContextUsageFromTokenBreakdown(
      { input: 10, output: 4, reasoning: 0, cacheRead: 5, cacheWrite: 0, total: 999 },
      resolveModelContextCapacity({ limit: { input: 60, context: 100 } }),
      "m1",
      undefined,
      77,
      "",
    )
    expect(built).toEqual({
      activeInputTokens: 15,
      lastOutputTokens: 4,
      source: "message-fallback",
      updatedAt: 77,
      percentage: 25,
      capacityLimit: 60,
      capacityBasis: "input",
      inputLimit: 60,
      contextLimit: 100,
      outputLimit: null,
      lastMessageId: "m1",
      tokenBreakdown: { input: 10, output: 4, reasoning: 0, cacheRead: 5, cacheWrite: 0, total: 15 },
      hasTokenBreakdown: true,
    })
    expect(Object.keys(built)).not.toContain("processedInputTokens")

    const totalOnly = buildContextUsageFromTokenBreakdown(
      { input: 0, output: 0, reasoning: 0, cacheRead: 0, cacheWrite: 0, total: 30 },
      UNAVAILABLE_MODEL_CONTEXT_CAPACITY,
      undefined,
      0,
      1,
      "openai",
    )
    expect(totalOnly.providerID).toBe("openai")
    expect(totalOnly.processedInputTokens).toBe(0)
    expect(totalOnly.activeInputTokens).toBe(30)
    expect(totalOnly.hasTokenBreakdown).toBe(false)
    expect(totalOnly.percentage).toBeNull()
  })

  test("a provider snapshot keeps the fallback's capacity, provider, reasoning and sub-agent rows", () => {
    const rows = [{
      sessionId: "child",
      activeInputTokens: 5,
      capacityLimit: null,
      capacityBasis: "unavailable" as const,
      inputLimit: null,
      contextLimit: null,
      outputLimit: null,
      percentage: null,
    }]
    const fallback = usage({
      providerID: "anthropic",
      processedInputTokens: 0,
      lastMessageId: "m9",
      tokenBreakdown: { input: 1, output: 1, reasoning: 6, cacheRead: 0, cacheWrite: 0, total: 1 },
      relatedSubagentSessions: rows,
      relatedSubagentActiveInputTokens: 5,
    })
    const snapshot = { inputTokens: 100, cacheReadTokens: 300, cacheWriteTokens: 100, activeInputTokens: 500, lastOutputTokens: 20, fetchedAt: 1234 }
    const result = buildContextUsageFromProviderSnapshot(snapshot, fallback)
    expect(result).toEqual({
      providerID: "anthropic",
      activeInputTokens: 500,
      lastOutputTokens: 20,
      processedInputTokens: 0,
      source: "meridian",
      updatedAt: 1234,
      percentage: 50,
      capacityLimit: 1_000,
      capacityBasis: "context",
      inputLimit: null,
      contextLimit: 1_000,
      outputLimit: null,
      lastMessageId: "m9",
      tokenBreakdown: { input: 100, output: 20, reasoning: 6, cacheRead: 300, cacheWrite: 100, total: 500 },
      hasTokenBreakdown: true,
      relatedSubagentSessions: rows,
      relatedSubagentActiveInputTokens: 5,
    })
    expect(result.relatedSubagentSessions).toBe(rows)

    const bare = buildContextUsageFromProviderSnapshot(snapshot, null)
    expect(bare.capacityBasis).toBe("unavailable")
    expect(bare.percentage).toBeNull()
    expect(bare.tokenBreakdown.reasoning).toBe(0)
    expect(Object.keys(bare)).not.toContain("providerID")
    expect(Object.keys(bare)).not.toContain("lastMessageId")
  })
})

describe("sub-agent context usage characterization (C20)", () => {
  test("a session listed twice and a cycle back to the root are visited once; blank titles are dropped", () => {
    const calls: string[] = []
    const result = getSubagentContextUsageForSession(
      "root",
      [
        { id: "a", parentID: "root", title: "  " },
        { id: "a", parentID: "root", title: "Again" },
        { id: "root", parentID: "a" },
        { id: "b", parentID: "a", title: " Child B " },
        { parentID: "root", title: "No id" },
      ],
      (sessionId) => {
        calls.push(sessionId)
        return sessionId === "b"
          ? [message({ id: "bm", role: "assistant", time: { completed: 2 }, tokens: { input: 40, output: 2 } })]
          : []
      },
      [],
    )
    expect(calls).toEqual(["a", "b"])
    expect(result.activeInputTokens).toBe(40)
    expect(result.sessions).toEqual([
      {
        sessionId: "a",
        activeInputTokens: 0,
        capacityLimit: null,
        capacityBasis: "unavailable",
        inputLimit: null,
        contextLimit: null,
        outputLimit: null,
        percentage: null,
        parentSessionId: "root",
        depth: 0,
        hasData: false,
      },
      {
        sessionId: "b",
        title: "Child B",
        activeInputTokens: 40,
        processedInputTokens: 40,
        capacityLimit: null,
        capacityBasis: "unavailable",
        inputLimit: null,
        contextLimit: null,
        outputLimit: null,
        percentage: null,
        lastMessageId: "bm",
        parentSessionId: "a",
        depth: 1,
        hasData: true,
        tokenBreakdown: { input: 40, output: 2, reasoning: 0, cacheRead: 0, cacheWrite: 0, total: 40 },
      },
    ])
  })

  test("no root or no sessions gives an empty tree without reading messages", () => {
    const read = () => {
      throw new Error("not read")
    }
    expect(getSubagentContextUsageForSession("", [{ id: "a", parentID: "" }], read, [])).toEqual({ sessions: [], activeInputTokens: 0 })
    expect(getSubagentContextUsageForSession("root", [], read, [])).toEqual({ sessions: [], activeInputTokens: 0 })
  })

  test("attaching an empty tree hands back the usage itself; a tree overwrites earlier rows in place", () => {
    const base = usage()
    expect(attachRelatedSubagentContextUsage(base, { sessions: [], activeInputTokens: 0 })).toBe(base)

    const earlier: SessionContextUsage = { relatedSubagentSessions: [], ...usage() }
    const rows = [{
      sessionId: "c",
      activeInputTokens: 1,
      capacityLimit: null,
      capacityBasis: "unavailable" as const,
      inputLimit: null,
      contextLimit: null,
      outputLimit: null,
      percentage: null,
    }]
    const attached = attachRelatedSubagentContextUsage(earlier, { sessions: rows, activeInputTokens: 1 })
    expect(attached.relatedSubagentSessions).toBe(rows)
    const keys = Object.keys(attached)
    expect(keys[0]).toBe("relatedSubagentSessions")
    expect(keys.at(-1)).toBe("relatedSubagentActiveInputTokens")
  })
})

describe("context usage equality characterization (C20)", () => {
  test("usages differing in the update time, a missing provider or a breakdown member differ; empty defaults match", () => {
    const base = usage()
    expect(isSameSessionContextUsage(base, usage({ updatedAt: 6 }))).toBe(false)
    expect(isSameSessionContextUsage(base, usage({ providerID: "" }))).toBe(true)
    expect(isSameSessionContextUsage(base, usage({ processedInputTokens: 0 }))).toBe(true)
    expect(isSameSessionContextUsage(base, usage({ lastMessageId: "" }))).toBe(true)
    expect(isSameSessionContextUsage(base, usage({ tokenBreakdown: { ...base.tokenBreakdown, reasoning: 1 } }))).toBe(false)
    expect(isSameSessionContextUsage(base, null)).toBe(false)
    expect(isSameSessionContextUsage(undefined, undefined)).toBe(true)
  })

  test("sub-agent rows are compared member by member, their totals included", () => {
    const row = {
      sessionId: "c",
      activeInputTokens: 1,
      capacityLimit: null,
      capacityBasis: "unavailable" as const,
      inputLimit: null,
      contextLimit: null,
      outputLimit: null,
      percentage: null,
      tokenBreakdown: { input: 1, output: 0, reasoning: 0, cacheRead: 0, cacheWrite: 0, total: 1 },
    }
    const left = usage({ relatedSubagentSessions: [row] })
    expect(isSameSessionContextUsage(left, usage({ relatedSubagentSessions: [{ ...row }] }))).toBe(true)
    expect(isSameSessionContextUsage(left, usage({ relatedSubagentSessions: [{ ...row, tokenBreakdown: { ...row.tokenBreakdown, total: 2 } }] }))).toBe(false)
    expect(isSameSessionContextUsage(left, usage({ relatedSubagentSessions: [{ ...row, title: "" }] }))).toBe(true)
    expect(isSameSessionContextUsage(left, usage({ relatedSubagentSessions: [{ ...row, depth: 1 }] }))).toBe(false)
    expect(isSameSessionContextUsage(left, usage({ relatedSubagentSessions: [{ ...row, hasData: true }] }))).toBe(true)
    expect(isSameSessionContextUsage(left, usage())).toBe(false)
  })
})
