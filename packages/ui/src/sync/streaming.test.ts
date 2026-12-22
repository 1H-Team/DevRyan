import { beforeEach, describe, expect, test } from "bun:test"
import type { Message, Part, SessionStatus } from "@opencode-ai/sdk/v2/client"
import { registerManualAbortGuard, resetAbortGuardState } from "./abort-retry-guard"
import { INITIAL_STATE, type State } from "./types"
import { MAX_COMPLETED_STREAM_STATES, settleStreamingSessions, updateStreamingState, useStreamingStore } from "./streaming"

const message = (id: string, role: "user" | "assistant", completed?: number): Message => ({
  id,
  role,
  time: completed === undefined ? { created: 1 } : { created: 1, completed },
} as unknown as Message)

const terminalAssistantMessage = (id: string, finish: string): Message => ({
  id,
  role: "assistant",
  finish,
  time: { created: 1 },
} as unknown as Message)

const completedToolCallsAssistantMessage = (id: string): Message => ({
  id,
  role: "assistant",
  finish: "tool-calls",
  time: { created: 1, completed: 2 },
} as unknown as Message)

const toolPart = (messageID: string, status = "completed"): Part => ({
  id: `${messageID}_tool`,
  sessionID: "ses_1",
  messageID,
  type: "tool",
  tool: "write",
  state: {
    status,
    time: status === "completed" ? { start: 1, end: 2 } : { start: 1 },
  },
} as unknown as Part)

const stateWithMessages = (
  messages: Message[],
  status: SessionStatus = { type: "busy" } as SessionStatus,
  part: State["part"] = {},
): State => ({
  ...INITIAL_STATE,
  session_status: {
    ses_1: status,
  },
  message: {
    ses_1: messages,
  },
  part,
})

describe("updateStreamingState", () => {
  beforeEach(() => {
    resetAbortGuardState()
    useStreamingStore.setState({
      streamingMessageIds: new Map(),
      messageStreamStates: new Map(),
    })
  })

  test("does not mark a previous assistant message as streaming during a new user turn", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ]))
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")

    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
      message("msg_user_2", "user"),
    ]))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBeNull()
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.phase).toBe("completed")
  })

  test("tracks the trailing assistant message once it appears", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ]))
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
      message("msg_user_2", "user"),
    ]))
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBeNull()

    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
      message("msg_user_2", "user"),
      message("msg_assistant_2", "assistant"),
    ]))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_2")
  })

  test("settles an active streaming message on authoritative idle", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ]))
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")

    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ], { type: "idle" } as SessionStatus))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBeNull()
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.phase).toBe("completed")
  })

  test("keeps a tracked active assistant stream through retry status", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ]))
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")

    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ], { type: "retry", attempt: 1, message: "retrying", next: 2 } as SessionStatus))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.phase).toBe("streaming")
  })

  test("completes a tracked assistant stream when guarded idle follows a manual retry abort", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ]))
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")

    registerManualAbortGuard("ses_1")
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ], { type: "idle" } as SessionStatus))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBeNull()
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.phase).toBe("completed")
  })

  test("completes a tracked assistant stream when a new user turn becomes trailing after idle", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ]))
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")

    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
      message("msg_user_2", "user"),
    ], { type: "idle" } as SessionStatus))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBeNull()
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.phase).toBe("completed")
  })

  test("completes the streaming message when idle arrives after message completion", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ]))
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")

    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant", 2),
    ], { type: "idle" } as SessionStatus))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBeNull()
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.phase).toBe("completed")
  })

  test("keeps the streaming message active when terminal metadata arrives before idle", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ]))
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")

    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      terminalAssistantMessage("msg_assistant_1", "cancelled"),
    ], { type: "busy" } as SessionStatus))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.phase).toBe("streaming")
  })

  test("keeps intermediate tool-call assistant finishes streaming while the session remains busy", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ]))
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")

    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      terminalAssistantMessage("msg_assistant_1", "tool-calls"),
    ], { type: "busy" } as SessionStatus))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.phase).toBe("streaming")
  })

  test("settles a completed tool-call assistant on authoritative idle", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ]))
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")

    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      completedToolCallsAssistantMessage("msg_assistant_1"),
    ], { type: "idle" } as SessionStatus, {
      msg_assistant_1: [toolPart("msg_assistant_1", "running")],
    }))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBeNull()
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.phase).toBe("completed")
  })

  test("completes a tool-call assistant stream after its tool finalizes and status is idle", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ]))
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")

    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      completedToolCallsAssistantMessage("msg_assistant_1"),
    ], { type: "idle" } as SessionStatus, {
      msg_assistant_1: [toolPart("msg_assistant_1", "completed")],
    }))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBeNull()
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.phase).toBe("completed")
  })

  test("keeps a completed tool-call assistant streaming between tools while status is busy", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ]))
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")

    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      completedToolCallsAssistantMessage("msg_assistant_1"),
    ], { type: "busy" } as SessionStatus, {
      msg_assistant_1: [toolPart("msg_assistant_1", "completed")],
    }))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.phase).toBe("streaming")
  })

  test("does not replace a tool-call assistant with a trailing empty assistant shell", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      terminalAssistantMessage("msg_assistant_1", "tool-calls"),
      message("msg_assistant_empty", "assistant"),
    ], { type: "busy" } as SessionStatus, {
      msg_assistant_1: [toolPart("msg_assistant_1")],
      msg_assistant_empty: [],
    }))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.phase).toBe("streaming")
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_empty")).toBe(undefined)
  })

  test("completes the streaming message when idle arrives after a terminal finish", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ]))
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")

    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      terminalAssistantMessage("msg_assistant_1", "stop"),
    ], { type: "idle" } as SessionStatus))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBeNull()
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.phase).toBe("completed")
  })

  test("uses trailing incomplete assistant as a narrow fallback when status is missing", () => {
    updateStreamingState({
      ...INITIAL_STATE,
      session_status: {},
      message: {
        ses_1: [
          message("msg_user_1", "user"),
          message("msg_assistant_1", "assistant"),
        ],
      },
    })

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")
  })

  test("does not override explicit idle status with the incomplete-assistant fallback", () => {
    updateStreamingState(stateWithMessages([
      message("msg_user_1", "user"),
      message("msg_assistant_1", "assistant"),
    ], { type: "idle" } as SessionStatus))

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe(undefined)
  })

  test("settles a tracked stream when bootstrap authoritatively materializes idle", () => {
    updateStreamingState({
      ...INITIAL_STATE,
      session_status: {},
      message: {
        ses_1: [
          message("msg_user_1", "user"),
          message("msg_assistant_1", "assistant"),
        ],
      },
    })
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBe("msg_assistant_1")

    settleStreamingSessions(["ses_1"], 123)

    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBeNull()
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.phase).toBe("completed")
    expect(useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")?.completedAt).toBe(123)
  })

  test("copies no lifecycle map on an emission that changes nothing", () => {
    const busy = stateWithMessages([message("msg_user_1", "user"), message("msg_assistant_1", "assistant")], { type: "busy" } as SessionStatus, {
      msg_assistant_1: [toolPart("msg_assistant_1", "running")],
    })
    updateStreamingState(busy)
    const lifecycles = useStreamingStore.getState().messageStreamStates

    const OriginalMap = globalThis.Map
    let copies = 0
    class CountingMap<K, V> extends OriginalMap<K, V> {
      constructor(entries?: readonly (readonly [K, V])[] | Map<K, V> | null) {
        super(entries)
        if (entries instanceof OriginalMap) copies += 1
      }
    }
    globalThis.Map = CountingMap as MapConstructor
    try {
      for (let index = 0; index < 100; index += 1) updateStreamingState({ ...busy })
    } finally {
      globalThis.Map = OriginalMap
    }

    expect(copies).toBe(0)
    expect(useStreamingStore.getState().messageStreamStates).toBe(lifecycles)
  })

  test("retains only a bounded tail of completed lifecycles", () => {
    for (let index = 0; index < MAX_COMPLETED_STREAM_STATES * 3; index += 1) {
      const assistantId = `msg_assistant_${index}`
      const messages = [message(`msg_user_${index}`, "user"), message(assistantId, "assistant")]
      updateStreamingState(stateWithMessages(messages, { type: "busy" } as SessionStatus, { [assistantId]: [toolPart(assistantId, "running")] }))
      updateStreamingState(stateWithMessages(messages, { type: "idle" } as SessionStatus))
    }

    const lifecycles = useStreamingStore.getState().messageStreamStates
    expect(lifecycles.size).toBe(MAX_COMPLETED_STREAM_STATES)
    expect([...lifecycles.values()].every((lifecycle) => lifecycle.phase === "completed")).toBe(true)
    // The newest completions are the ones kept.
    expect(lifecycles.has(`msg_assistant_${MAX_COMPLETED_STREAM_STATES * 3 - 1}`)).toBe(true)
    expect(lifecycles.has("msg_assistant_0")).toBe(false)
  })

  test("drops completed lifecycles past their retention while keeping the live stream", () => {
    useStreamingStore.setState({
      streamingMessageIds: new Map(),
      messageStreamStates: new Map([["msg_old", { phase: "completed", startedAt: 1, lastUpdateAt: 1, completedAt: 1 }]]),
    })
    updateStreamingState(stateWithMessages([message("msg_user_1", "user"), message("msg_assistant_1", "assistant")], { type: "busy" } as SessionStatus, {
      msg_assistant_1: [toolPart("msg_assistant_1", "running")],
    }))

    const lifecycles = useStreamingStore.getState().messageStreamStates
    expect(lifecycles.has("msg_old")).toBe(false)
    expect(lifecycles.get("msg_assistant_1")?.phase).toBe("streaming")
  })
})

describe("streaming lifecycle characterization (CT1)", () => {
  beforeEach(() => {
    resetAbortGuardState()
    useStreamingStore.setState({
      streamingMessageIds: new Map(),
      messageStreamStates: new Map(),
    })
  })

  test("settling prunes the oldest completed lifecycles beyond the retained tail", () => {
    const states = new Map<string, { phase: "completed" | "streaming"; startedAt: number; lastUpdateAt: number; completedAt?: number }>()
    for (let index = 1; index <= MAX_COMPLETED_STREAM_STATES + 1; index += 1) {
      states.set(`msg_done_${index}`, { phase: "completed", startedAt: index, lastUpdateAt: index, completedAt: index })
    }
    states.set("msg_live", { phase: "streaming", startedAt: 1, lastUpdateAt: 1 })
    useStreamingStore.setState({ streamingMessageIds: new Map([["ses_1", "msg_live"]]), messageStreamStates: states })

    settleStreamingSessions(["ses_1"], MAX_COMPLETED_STREAM_STATES + 10)

    const lifecycles = useStreamingStore.getState().messageStreamStates
    expect(lifecycles.size).toBe(MAX_COMPLETED_STREAM_STATES)
    expect(lifecycles.has("msg_done_1")).toBe(false)
    expect(lifecycles.has("msg_done_2")).toBe(false)
    expect(lifecycles.has(`msg_done_${MAX_COMPLETED_STREAM_STATES + 1}`)).toBe(true)
    expect(lifecycles.get("msg_live")?.completedAt).toBe(MAX_COMPLETED_STREAM_STATES + 10)
  })

  test("settling an already completed lifecycle keeps its completion time", () => {
    useStreamingStore.setState({
      streamingMessageIds: new Map([["ses_1", "msg_done"]]),
      messageStreamStates: new Map([["msg_done", { phase: "completed", startedAt: 1, lastUpdateAt: 5, completedAt: 10 }]]),
    })
    settleStreamingSessions(["ses_1"], 99)
    expect(useStreamingStore.getState().streamingMessageIds.get("ses_1")).toBeNull()
    expect(useStreamingStore.getState().messageStreamStates.get("msg_done")?.completedAt).toBe(10)
  })

  test("a message that streams again keeps its first start time", () => {
    useStreamingStore.setState({
      streamingMessageIds: new Map(),
      messageStreamStates: new Map([["msg_assistant_1", { phase: "completed", startedAt: 5, lastUpdateAt: 6, completedAt: 7 }]]),
    })
    updateStreamingState(stateWithMessages([message("msg_user_1", "user"), message("msg_assistant_1", "assistant")], { type: "busy" } as SessionStatus, {
      msg_assistant_1: [toolPart("msg_assistant_1", "running")],
    }))
    const lifecycle = useStreamingStore.getState().messageStreamStates.get("msg_assistant_1")
    expect(lifecycle?.phase).toBe("streaming")
    expect(lifecycle?.startedAt).toBe(5)
  })
})
