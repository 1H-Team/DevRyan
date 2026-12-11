// Characterization tests of three stateless handlers of the sync-context
// engine (C28, decision CD5): they pin today's behaviour for what the
// module's own tests leave out or cover only where they cannot be recorded
// (the foreground handlers are tested in a file that mocks modules, the
// notification handler by one plan-lifecycle test): the notification
// handler's payload checks, its plan-ready ingestion, its native delivery
// gates and its default delivery through the registered runtime APIs; the
// foreground recovery handlers with and without a visibility reader; and the
// managed task recovery root of an idle event. Each test seeds what the
// handler reads (the session UI store, the registered runtime APIs) in its
// own body (no hooks), before the handler's first call.
import { describe, expect, test } from "bun:test"
import type { Event, SessionStatus } from "@opencode-ai/sdk/v2/client"

import { registerRuntimeAPIs } from "@/contexts/runtimeAPIRegistry"
import type { RuntimeAPIs } from "@/lib/api/types"
import {
  createForegroundRecoveryHandlers,
  getManagedTaskRecoveryRootForIdleEvent,
  handleUserNotificationEvent,
} from "./sync-context"
import { useSessionUIStore } from "./session-ui-store"

type Delivered = { title?: string; body?: string; tag?: string }

const notification = (properties: Record<string, unknown>) => ({ type: "devryan:notification", properties })

const resetPlanIndicators = () => {
  useSessionUIStore.setState({ sessionPlanIndicator: new Map(), sessionPlanAvailable: new Map(), sessionCompletionIndicator: new Map() })
}

describe("handleUserNotificationEvent", () => {
  test("ignores payloads that are no DevRyan notification with properties", () => {
    const delivered: Delivered[] = []
    const notify = (payload: Delivered) => { delivered.push(payload) }
    for (const payload of [null, undefined, "devryan:notification", 7, {}, { type: "other", properties: { title: "t" } }, { type: "devryan:notification" }, { type: "devryan:notification", properties: null }, { type: "devryan:notification", properties: "title" }]) {
      handleUserNotificationEvent(payload, { isFocused: () => false, notify })
    }
    expect(delivered).toEqual([])
  })

  test("a plan-ready notification marks the plan proposed with trimmed ids, even when delivery is gated", () => {
    resetPlanIndicators()
    const delivered: Delivered[] = []
    handleUserNotificationEvent(notification({
      kind: "plan-ready",
      sessionId: "  ses_plan  ",
      sourceMessageId: " msg_plan ",
      title: "Plan ready",
      requireHidden: true,
    }), { isFocused: () => true, notify: (payload) => { delivered.push(payload) } })
    expect(delivered).toEqual([])
    expect(useSessionUIStore.getState().sessionPlanIndicator.get("ses_plan")).toEqual({ state: "proposed", sourceMessageId: "msg_plan" })
    expect(useSessionUIStore.getState().sessionPlanAvailable.get("ses_plan")).toBe(true)
  })

  test("a plan-ready notification with a blank or missing id leaves the store alone and still delivers", () => {
    resetPlanIndicators()
    const delivered: Delivered[] = []
    const notify = (payload: Delivered) => { delivered.push(payload) }
    handleUserNotificationEvent(notification({ kind: "plan-ready", sessionId: "   ", sourceMessageId: "msg_a", body: "one" }), { notify })
    handleUserNotificationEvent(notification({ kind: "plan-ready", sessionId: "ses_b", sourceMessageId: 4, body: "two" }), { notify })
    handleUserNotificationEvent(notification({ kind: "plan-ready", sourceMessageId: "msg_c", body: "three" }), { notify })
    expect(useSessionUIStore.getState().sessionPlanIndicator.size).toBe(0)
    expect(delivered).toEqual([
      { title: undefined, body: "one", tag: undefined },
      { title: undefined, body: "two", tag: undefined },
      { title: undefined, body: "three", tag: undefined },
    ])
  })

  test("native delivery: stdout-active and focused hidden-only notifications are held, others delivered", () => {
    const delivered: Delivered[] = []
    const notify = (payload: Delivered) => { delivered.push(payload) }
    const focusedReads: string[] = []
    const focused = (value: boolean) => () => { focusedReads.push(String(value)); return value }
    handleUserNotificationEvent(notification({ title: "held", desktopStdoutActive: true }), { isFocused: focused(false), notify })
    handleUserNotificationEvent(notification({ title: "focused", requireHidden: true }), { isFocused: focused(true), notify })
    handleUserNotificationEvent(notification({ title: "hidden", body: "b", tag: "t", requireHidden: true }), { isFocused: focused(false), notify })
    handleUserNotificationEvent(notification({ title: "shown while focused", requireHidden: false }), { isFocused: focused(true), notify })
    handleUserNotificationEvent(notification({ title: 5, body: ["b"], tag: "only tag" }), { isFocused: focused(false), notify })
    handleUserNotificationEvent(notification({ title: "", body: "", tag: "empty" }), { isFocused: focused(false), notify })
    expect(focusedReads).toEqual(["true", "false", "true", "false", "false"])
    expect(delivered).toEqual([
      { title: "hidden", body: "b", tag: "t" },
      { title: "shown while focused", body: undefined, tag: undefined },
    ])
  })

  test("without a notify option, delivery goes to the registered runtime APIs, and nowhere when none is registered", () => {
    const delivered: Delivered[] = []
    registerRuntimeAPIs({
      notifications: {
        notifyAgentCompletion: async (payload?: Delivered) => {
          delivered.push(payload ?? {})
          return true
        },
      },
    } as unknown as RuntimeAPIs)
    try {
      handleUserNotificationEvent(notification({ title: "to the host", tag: "host" }), { isFocused: () => false })
    } finally {
      registerRuntimeAPIs(null)
    }
    handleUserNotificationEvent(notification({ title: "to nobody" }), { isFocused: () => false })
    expect(delivered).toEqual([{ title: "to the host", body: undefined, tag: "host" }])
  })

  test("without an isFocused option and no document, a hidden-only notification is delivered", () => {
    const delivered: Delivered[] = []
    handleUserNotificationEvent(notification({ title: "no document", requireHidden: true }), { notify: (payload) => { delivered.push(payload) } })
    expect(delivered).toEqual([{ title: "no document", body: undefined, tag: undefined }])
  })
})

describe("createForegroundRecoveryHandlers", () => {
  test("a visibility change recovers only when visible; a window focus always does", () => {
    const states: Array<DocumentVisibilityState | undefined> = ["hidden", "visible", undefined, "visible"]
    const recoveries: number[] = []
    let reads = 0
    const handlers = createForegroundRecoveryHandlers(() => { recoveries.push(reads) }, () => states[reads++])
    handlers.onVisibilityChange()
    handlers.onVisibilityChange()
    handlers.onWindowFocus()
    handlers.onVisibilityChange()
    handlers.onVisibilityChange()
    expect(reads).toBe(4)
    expect(recoveries).toEqual([2, 2, 4])
  })

  test("without a visibility reader and no document, only a window focus recovers", () => {
    let recoveries = 0
    const handlers = createForegroundRecoveryHandlers(() => { recoveries += 1 })
    handlers.onVisibilityChange()
    expect(recoveries).toBe(0)
    handlers.onWindowFocus()
    handlers.onWindowFocus()
    expect(recoveries).toBe(2)
  })
})

describe("getManagedTaskRecoveryRootForIdleEvent", () => {
  const status = (sessionID: unknown, type: string): Event => ({ id: `evt_${type}`, type: "session.status", properties: { sessionID, status: { type } as SessionStatus } }) as Event

  test("asks for active tasks only for an idle event with a session id", () => {
    const asked: string[] = []
    const active = (root: string) => { asked.push(root); return root !== "ses_quiet" }
    expect(getManagedTaskRecoveryRootForIdleEvent(status("ses_root", "idle"), active)).toBe("ses_root")
    expect(getManagedTaskRecoveryRootForIdleEvent(status("ses_quiet", "idle"), active)).toBeNull()
    expect(getManagedTaskRecoveryRootForIdleEvent(status("ses_root", "busy"), active)).toBeNull()
    expect(getManagedTaskRecoveryRootForIdleEvent(status("ses_root", "retry"), active)).toBeNull()
    expect(getManagedTaskRecoveryRootForIdleEvent(status("", "idle"), active)).toBeNull()
    expect(getManagedTaskRecoveryRootForIdleEvent(status(7, "idle"), active)).toBeNull()
    expect(getManagedTaskRecoveryRootForIdleEvent({ id: "evt_idle", type: "session.idle", properties: { sessionID: "ses_idle" } } as Event, active)).toBe("ses_idle")
    expect(getManagedTaskRecoveryRootForIdleEvent({ id: "evt_other", type: "session.updated", properties: { info: { id: "ses_root" } } } as unknown as Event, active)).toBeNull()
    expect(asked).toEqual(["ses_root", "ses_quiet", "ses_idle"])
  })
})
