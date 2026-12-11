// Characterization tests of the sync-context engine's message records selectors (C27, decision CD5): they pin
// today's behaviour for what the records' own tests leave out: the messages an effective revert hides (the session's
// revert and a revert transaction), suspended part updates, which text parts count as context usage, and the filtered
// part array a part array keeps across snapshots built anew. Each test builds its own state; nothing is shared.
import { describe, expect, test } from "bun:test"
import type { Message, Part, Session } from "@opencode-ai/sdk/v2"

import { buildSessionMessageRecordsSnapshot } from "./sync-context"
import { INITIAL_STATE, type State } from "./types"

const SESSION = "ses_records"

const message = (id: string, role: "user" | "assistant"): Message => ({
  id, sessionID: SESSION, role, time: { created: 1 },
} as unknown as Message)
const part = (id: string, messageID: string, fields: Record<string, unknown>): Part => ({ id, messageID, ...fields } as unknown as Part)
const session = (revert?: { messageID: string }): Session => ({
  id: SESSION, title: "records", time: { created: 1, updated: 1 }, ...(revert ? { revert } : {}),
} as unknown as Session)

const messages = [message("msg_1", "user"), message("msg_2", "assistant"), message("msg_3", "user"), message("msg_4", "assistant")]
const stateWith = (overrides: Partial<State> = {}): State => ({
  ...INITIAL_STATE,
  session: [session()],
  message: { [SESSION]: messages },
  part: {
    msg_1: [part("prt_1", "msg_1", { type: "text", text: "one" })],
    msg_2: [part("prt_2", "msg_2", { type: "text", text: "two" })],
    msg_3: [part("prt_3", "msg_3", { type: "text", text: "three" })],
    msg_4: [part("prt_4", "msg_4", { type: "text", text: "four" })],
  },
  ...overrides,
})

describe("session message records characterization (C27)", () => {
  test("a session revert hides its message and the ones after it, and the same state keeps the snapshot", () => {
    const state = stateWith({ session: [session({ messageID: "msg_3" })] })
    const first = buildSessionMessageRecordsSnapshot(state, SESSION)
    expect(first.revertMessageID).toBe("msg_3")
    expect(first.visibleMessages.map((entry) => entry.id)).toEqual(["msg_1", "msg_2"])
    expect(first.sourceMessages).toBe(messages)
    expect(first.list.map((record) => record.info.id)).toEqual(["msg_1", "msg_2"])
    expect([...first.byId.keys()]).toEqual(["msg_1", "msg_2"])

    const again = buildSessionMessageRecordsSnapshot({ ...state }, SESSION, first)
    expect(again).toBe(first)
  })

  test("a revert transaction that has not failed wins over the session's revert; a failed one does not", () => {
    const pending = stateWith({
      session: [session({ messageID: "msg_4" })],
      revert_transaction: { [SESSION]: { messageID: "msg_2", version: 1, status: "pending", startedAt: 1 } },
    })
    const hidden = buildSessionMessageRecordsSnapshot(pending, SESSION)
    expect(hidden.revertMessageID).toBe("msg_2")
    expect(hidden.visibleMessages.map((entry) => entry.id)).toEqual(["msg_1"])

    const failed = stateWith({
      session: [session({ messageID: "msg_4" })],
      revert_transaction: { [SESSION]: { messageID: "msg_2", version: 1, status: "failed", startedAt: 1 } },
    })
    const fallback = buildSessionMessageRecordsSnapshot(failed, SESSION)
    expect(fallback.revertMessageID).toBe("msg_4")
    expect(fallback.visibleMessages.map((entry) => entry.id)).toEqual(["msg_1", "msg_2", "msg_3"])
  })

  test("suspended part updates keep each record's previous parts", () => {
    const state = stateWith()
    const first = buildSessionMessageRecordsSnapshot(state, SESSION)
    const changed = stateWith({ part: { ...state.part, msg_4: [part("prt_4", "msg_4", { type: "text", text: "four, streaming" })] } })

    const suspended = buildSessionMessageRecordsSnapshot(changed, SESSION, first, { suspendPartUpdates: true })
    expect(suspended).toBe(first)

    const live = buildSessionMessageRecordsSnapshot(changed, SESSION, first)
    expect(live).not.toBe(first)
    expect(live.list[3]!.parts[0]).toMatchObject({ text: "four, streaming" })
    expect(live.list[0]).toBe(first.list[0])
  })

  test("context usage counts a /compact text part however it is padded, and a part's content when its text is no string", () => {
    const parts = [
      part("prt_a", "msg_2", { type: "text", text: "  /compact \n" }),
      part("prt_b", "msg_2", { type: "text", content: "/compact" }),
      part("prt_c", "msg_2", { type: "text", text: "/compact now" }),
      part("prt_d", "msg_2", { type: "reasoning", text: "/compact" }),
      part("prt_e", "msg_2", { type: "step-finish" }),
    ]
    const state = stateWith({ part: { ...stateWith().part, msg_2: parts } })
    const snapshot = buildSessionMessageRecordsSnapshot(state, SESSION, undefined, { contextUsagePartsOnly: true })
    expect(snapshot.list[1]!.parts.map((entry) => entry.id)).toEqual(["prt_a", "prt_b", "prt_e"])
    expect(snapshot.list[0]!.parts).toEqual([])
  })

  test("a part array filtered once hands back the same filtered array to a snapshot built anew", () => {
    const state = stateWith({ part: { ...stateWith().part, msg_2: [part("prt_s", "msg_2", { type: "step-finish" })] } })
    const first = buildSessionMessageRecordsSnapshot(state, SESSION, undefined, { contextUsagePartsOnly: true })
    const second = buildSessionMessageRecordsSnapshot(state, SESSION, undefined, { contextUsagePartsOnly: true })
    expect(second).not.toBe(first)
    expect(second.list[1]!.parts).toBe(first.list[1]!.parts)
    expect(second.list[0]!.parts).toBe(first.list[0]!.parts)
  })
})
