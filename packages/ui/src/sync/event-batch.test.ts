import { expect, test } from "bun:test"
import type { Event } from "@opencode-ai/sdk/v2/client"
import { ChildStoreManager } from "./child-store"
import { applyDirectoryEvent } from "./event-reducer"
import { applyStreamingEventBatch, createEventDraft } from "./event-batch"

const delta = (delta: string): Event => ({ id: `e-${delta}`, type: "message.part.delta", properties: { sessionID: "s", messageID: "m", partID: "p", field: "text", delta } })
test("stream batches copy the map once, notify once, preserve old snapshots and flush before barriers", () => {
  const manager = new ChildStoreManager()
  const store = manager.ensureChild("/a", { bootstrap: false })
  store.setState({
    message: { s: [{ id: "m", sessionID: "s", role: "user", time: { created: 1 }, agent: "test", model: { providerID: "test", modelID: "test" } }] },
    session_status: { s: { type: "busy" } },
    part: { m: [{ id: "p", messageID: "m", sessionID: "s", type: "text", text: "" }] },
  })
  const initial = store.getState()
  let commits = 0
  store.subscribe(() => commits++)
  const ownedMaps = new Set()
  const observed: string[] = []
  const events: Event[] = [delta("a"), delta("b"), delta("c"), { id: "idle", type: "session.idle", properties: { sessionID: "s" } }, delta("d")]
  applyStreamingEventBatch({ events, resolveStore: () => store, resolveSession: () => "s", apply: (event, batch) => {
    if (event.type === "session.idle") observed.push(JSON.stringify(store.getState().part.m))
    const target = batch?.staged ?? store
    const draft = batch ? batch.draft(target.getState(), event) : createEventDraft(target.getState(), event)
    if (batch) ownedMaps.add(draft.part)
    if (applyDirectoryEvent(draft, event)) target.setState(draft)
  } })
  expect(commits).toBe(3)
  expect(ownedMaps.size).toBe(1)
  expect(observed[0]).toContain('"text":"abc"')
  expect(store.getState().part.m?.[0]).toMatchObject({ text: "abcd" })
  expect(initial.part.m?.[0]).toMatchObject({ text: "" })
  expect(store.getState().message).toBe(initial.message)
  manager.disposeAll()
})

test("message.updated copies the part map when completing an assistant normalizes its stored parts", async () => {
  const { changedPartMessages } = await import("./part-change-hints")
  const { createStore } = await import("zustand/vanilla")
  const { INITIAL_STATE } = await import("./types")
  type State = import("./types").State
  const diagnosticSuffix = '\nSkipped malformed tool call "edit": Invalid arguments for tool "edit": missing required: old_string.'
  const assistant = { id: "m", sessionID: "s", role: "assistant", time: { created: 1 }, parentID: "u", modelID: "x", providerID: "y", mode: "build", agent: "build", path: { cwd: "/", root: "/" }, cost: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } } } as const
  const stored = { id: "p", messageID: "m", sessionID: "s", type: "text", text: `before${diagnosticSuffix}` } as const
  const store = createStore<State>(() => ({ ...INITIAL_STATE, message: { s: [assistant] }, part: { m: [stored] }, session_status: { s: { type: "idle" } } }) as State)
  const previous = store.getState()
  const event = { id: "done", type: "message.updated", properties: { sessionID: "s", info: { ...assistant, finish: "stop", time: { created: 1, completed: 2 } } } } as unknown as Event
  const draft = createEventDraft(previous, event)
  expect(applyDirectoryEvent(draft, event)).toBe(true)
  store.setState(draft)
  // The normalized parts are a new member of a new map; the published state keeps its own.
  expect(store.getState().part).not.toBe(previous.part)
  expect(previous.part.m?.[0]).toBe(stored)
  expect(store.getState().part.m?.[0]).toMatchObject({ text: "before" })
  expect([...changedPartMessages(store.getState(), previous)]).toEqual(["m"])
})
