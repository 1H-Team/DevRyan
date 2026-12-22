import { describe, expect, test } from "bun:test"
import type { Message, Part } from "@opencode-ai/sdk/v2/client"
import { detectTurnCompletedCandidate } from "./turn-completion-detection"
import type { State } from "./types"

const userMessage = (id: string, created: number): Message => ({
  id,
  role: "user",
  sessionID: "ses_1",
  time: { created },
} as Message)

const assistantMessage = (id: string, created: number, completed?: number): Message => ({
  id,
  role: "assistant",
  sessionID: "ses_1",
  time: completed ? { created, completed } : { created },
} as Message)

const textPart = (messageID: string, text: string): Part => ({
  id: `${messageID}_part`,
  sessionID: "ses_1",
  messageID,
  type: "text",
  text,
} as Part)

const stateWithMessages = (
  messages: Message[],
  part: Pick<State, "part">["part"] = {},
): Pick<State, "message" | "part" | "question" | "session" | "todo" | "revert_transaction"> => ({
  message: { ses_1: messages },
  part,
  question: {},
  session: [],
  todo: {},
  revert_transaction: {},
})

describe("detectTurnCompletedCandidate", () => {
  test("a completed compaction summary is maintenance, not a completed turn", () => {
    const summary = { ...assistantMessage("msg_summary", 2, 3), summary: true, mode: "compaction" } as Message
    const state = stateWithMessages([userMessage("msg_compact", 1), summary], {
      msg_summary: [textPart("msg_summary", "## Objective anchor\nContinue the plan.")],
    })
    expect(detectTurnCompletedCandidate({
      sessionID: "ses_1", state, isRecordedPlanModeUserMessage: () => false, planEntry: null,
    })).toBeNull()
  })

  test("returns the completed assistant response for ordinary non-plan work", () => {
    const state = stateWithMessages([
      userMessage("msg_user", 1),
      assistantMessage("msg_assistant", 2, 3),
    ], {
      msg_assistant: [textPart("msg_assistant", "Done.")],
    })

    expect(detectTurnCompletedCandidate({
      sessionID: "ses_1",
      state,
      isRecordedPlanModeUserMessage: () => false,
      planEntry: null,
    })).toEqual({
      sessionID: "ses_1",
      originatingUserMessageId: "msg_user",
      completedMessageId: "msg_assistant",
    })
  })

  test("does not classify incomplete assistant work as completed", () => {
    const state = stateWithMessages([
      userMessage("msg_user", 1),
      assistantMessage("msg_assistant", 2),
    ])

    expect(detectTurnCompletedCandidate({
      sessionID: "ses_1",
      state,
      isRecordedPlanModeUserMessage: () => false,
      planEntry: null,
    })).toBeNull()
  })

  test("does not complete an older answer after a newer user turn arrives", () => {
    const state = stateWithMessages([userMessage("msg_user", 1), assistantMessage("msg_assistant", 2, 3), userMessage("msg_new", 4)])
    expect(detectTurnCompletedCandidate({ sessionID: "ses_1", state, isRecordedPlanModeUserMessage: () => false })).toBeNull()
  })

  test("does not attribute an old answer to a later synthetic wake", () => {
    const oldAnswer = { ...assistantMessage("msg_assistant", 3, 4), parentID: "msg_user" } as Message
    const parts = { msg_assistant: [textPart("msg_assistant", "Done.")] }
    const state = stateWithMessages([userMessage("msg_user", 1), userMessage("msg_wake", 2), oldAnswer], parts)
    expect(detectTurnCompletedCandidate({ sessionID: "ses_1", state, isRecordedPlanModeUserMessage: () => false })).toBeNull()
    const current = { ...oldAnswer, parentID: "msg_wake" } as Message
    expect(detectTurnCompletedCandidate({ sessionID: "ses_1", state: stateWithMessages([userMessage("msg_user", 1), userMessage("msg_wake", 2), current], parts), isRecordedPlanModeUserMessage: () => false }))
      .toMatchObject({ originatingUserMessageId: "msg_wake", completedMessageId: "msg_assistant" })
  })

  const openTodoState = (agent: string) => ({
    ...stateWithMessages([
      userMessage("msg_user", 1),
      { ...assistantMessage("msg_assistant", 2, 3), agent } as Message,
    ], {
      msg_assistant: [textPart("msg_assistant", "Stopped: verification is blocked.")],
    }),
    todo: {
      ses_1: [
        { content: "Task 1", priority: "medium", status: "completed" },
        { content: "Task 2", priority: "medium", status: "in_progress" },
        { content: "Task 3", priority: "medium", status: "pending" },
      ],
    },
  }) as Pick<State, "message" | "part" | "question" | "session" | "todo" | "revert_transaction">

  test("a final response that leaves blocked todos open still completes the turn", () => {
    expect(detectTurnCompletedCandidate({
      sessionID: "ses_1",
      state: openTodoState("orchestrator"),
      isRecordedPlanModeUserMessage: () => false,
      planEntry: null,
    })).toEqual({
      sessionID: "ses_1",
      originatingUserMessageId: "msg_user",
      completedMessageId: "msg_assistant",
    })
  })

  test("Builder open todos are not a completion because the runtime re-prompts Builder", () => {
    expect(detectTurnCompletedCandidate({
      sessionID: "ses_1",
      state: openTodoState("builder"),
      isRecordedPlanModeUserMessage: () => false,
      planEntry: null,
    })).toBeNull()
  })

  test("excludes plan proposal turns from generic completion", () => {
    const state = stateWithMessages([
      userMessage("msg_plan_user", 1),
      assistantMessage("msg_plan_assistant", 2, 3),
    ])

    expect(detectTurnCompletedCandidate({
      sessionID: "ses_1",
      state,
      isRecordedPlanModeUserMessage: (messageId) => messageId === "msg_plan_user",
      planEntry: { state: "proposed", sourceMessageId: "msg_plan_assistant" },
    })).toBeNull()
  })

  test("excludes plan implementation turns from generic completion", () => {
    const state = stateWithMessages([
      userMessage("msg_impl_user", 1),
      assistantMessage("msg_impl_assistant", 2, 3),
    ])

    expect(detectTurnCompletedCandidate({
      sessionID: "ses_1",
      state,
      isRecordedPlanModeUserMessage: () => false,
      planEntry: {
        state: "implementing",
        sourceMessageId: "msg_plan_assistant",
        implementationMessageId: "msg_impl_user",
      },
    })).toBeNull()
  })

  test("ignores completed work when the session is waiting on a question", () => {
    const state = {
      ...stateWithMessages([
        userMessage("msg_user", 1),
        assistantMessage("msg_assistant", 2, 3),
      ]),
      question: { ses_1: [{ id: "q_1", sessionID: "ses_1", questions: [] }] },
    } as Pick<State, "message" | "part" | "question" | "session" | "todo" | "revert_transaction">

    expect(detectTurnCompletedCandidate({
      sessionID: "ses_1",
      state,
      isRecordedPlanModeUserMessage: () => false,
      planEntry: null,
    })).toBeNull()
  })
})

describe("detectTurnCompletedCandidate characterization (CT1)", () => {
  const ordinary = () => stateWithMessages([
    userMessage("msg_user", 1),
    assistantMessage("msg_assistant", 2, 3),
  ], {
    msg_assistant: [textPart("msg_assistant", "Done.")],
  })
  const detect = (
    state: ReturnType<typeof stateWithMessages>,
    options: { recorded?: boolean; planEntry?: { state: "proposed" | "implementing" | "completed"; sourceMessageId?: string; implementationMessageId?: string } } = {},
  ) => detectTurnCompletedCandidate({
    sessionID: "ses_1",
    state,
    isRecordedPlanModeUserMessage: () => options.recorded === true,
    planEntry: options.planEntry ?? null,
  })

  test("a pending question holds completion", () => {
    const state = { ...ordinary(), question: { ses_1: [{ id: "que_1" }] as unknown as State["question"][string] } }
    expect(detect(state)).toBeNull()
  })

  test("a later user message holds completion", () => {
    const state = stateWithMessages([
      userMessage("msg_user", 1),
      assistantMessage("msg_assistant", 2, 3),
      userMessage("msg_next", 4),
    ], {
      msg_assistant: [textPart("msg_assistant", "Done.")],
    })
    expect(detect(state)).toBeNull()
  })

  test("the plan source is no ordinary completion", () => {
    expect(detect(ordinary(), { planEntry: { state: "proposed", sourceMessageId: "msg_assistant" } })).toBeNull()
  })

  test("a recorded plan-mode turn is no ordinary completion", () => {
    expect(detect(ordinary(), { recorded: true })).toBeNull()
  })

  test("a plan implementation turn is no ordinary completion", () => {
    expect(detect(ordinary(), { planEntry: { state: "implementing", sourceMessageId: "msg_plan", implementationMessageId: "msg_user" } })).toBeNull()
  })
})
