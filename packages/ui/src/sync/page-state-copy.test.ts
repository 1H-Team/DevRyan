import { afterEach, beforeEach, describe, expect, test } from "bun:test"
import { createHash } from "node:crypto"

const values = new Map<string, string>()
let quota = Number.POSITIVE_INFINITY
const localStorage: Storage = {
  getItem: (key) => values.get(key) ?? null,
  setItem: (key, value) => {
    if (value.length > quota) throw new DOMException("full", "QuotaExceededError")
    values.set(key, String(value))
  },
  removeItem: (key) => { values.delete(key) },
  clear: () => { values.clear() },
  key: (index) => [...values.keys()][index] ?? null,
  get length() { return values.size },
}
values.set("devryan.auth.principalId", "user-a")
const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
const pageWindow = { localStorage, location: { origin: "http://127.0.0.1:3901" } }
Object.defineProperty(globalThis, "window", { configurable: true, value: pageWindow })
const { createPageStateCopy, createPageStateSource, createPageStateTransport, isCopiedKey } = await import("./page-state-copy")
const attachments = await import("./composer-attachment-storage")
const { getSafeStorage, subscribeSafeStorageChanges } = await import("@/stores/utils/safeStorage")
if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)

const PREFIX = "devryan.user.user-a:"
const PROFILE = `${PREFIX}devryan.page-state-profile`
const sha256 = (value: string): string => createHash("sha256").update(value).digest("hex")

/** The routes of `packages/web/server/lib/page-state`, with the ways a server can fail. */
const createServer = () => {
  let items = new Map<string, string>()
  const orders = new Map<string, number>()
  const missed = new Set<string>()
  const requests: Array<{ method: string; key?: string; owner: string | null; order?: number; origin?: string }> = []
  const server = {
    requests,
    missed,
    orders,
    profiles: new Set<string>(),
    answer: null as null | ((method: string, key?: string, missed?: boolean) => Response | null | Promise<Response | null>),
    get items() { return Object.fromEntries(items) },
    snapshot: () => new Map(items),
    restore: (from: Map<string, string>) => { items = new Map(from); orders.clear() },
    writes: () => requests.filter((request) => request.method === "POST").length,
    fetch: async (input: string, init: RequestInit = {}): Promise<Response> => {
      const method = init.method ?? "GET"
      const body = typeof init.body === "string" ? JSON.parse(init.body) as { key: string; value: string | null; missed?: boolean; order: number; origin: string } : null
      requests.push({ method, key: body?.key, order: body?.order, origin: body?.origin, owner: new Headers(init.headers).get("X-DevRyan-State-Owner") })
      const special = await server.answer?.(method, body?.key, body?.missed)
      if (special) return special
      server.profiles.add(input.split("/").at(-1) ?? "")
      if (!body) {
        return Response.json({ order: Math.max(0, ...orders.values()), items: [...new Set([...items.keys(), ...missed])].map((key) => ({
          key, ...(items.has(key) ? { digest: sha256(items.get(key) ?? "") } : {}), ...(missed.has(key) ? { missedSince: 1 } : {}) })) })
      }
      const current = orders.get(body.key) ?? 0
      if (body.order <= current) return Response.json({ code: "stale", order: current }, { status: 412 })
      orders.set(body.key, body.order)
      if (body.missed) { missed.add(body.key); return new Response(null, { status: 204 }) }
      missed.delete(body.key)
      if (body.value === null) items.delete(body.key)
      else items.set(body.key, body.value)
      return new Response(null, { status: 204 })
    },
  }
  return server
}

let server: ReturnType<typeof createServer>
let files: Map<string, unknown>
const previousFetch = globalThis.fetch
beforeEach(() => {
  Object.defineProperty(globalThis, "window", { configurable: true, value: pageWindow })
  quota = Number.POSITIVE_INFINITY
  values.clear()
  server = createServer()
  globalThis.fetch = ((input: string, init?: RequestInit) => server.fetch(input, init)) as typeof fetch
  files = new Map()
  attachments.setComposerAttachmentPersistenceForTests({
    read: async (key) => files.get(key), write: async (key, records) => { files.set(key, records) },
    remove: async (key) => { files.delete(key) }, keys: async () => [...files.keys()],
  })
})
const open: Array<{ stop: () => void }> = []
afterEach(() => {
  for (const copy of open.splice(0)) copy.stop()
  globalThis.fetch = previousFetch
  attachments.setComposerAttachmentPersistenceForTests(null)
  if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
  else Reflect.deleteProperty(globalThis, "window")
})

const start = (options: Partial<Parameters<typeof createPageStateCopy>[0]> = {}) => {
  const copy = createPageStateCopy({
    source: createPageStateSource(), transport: createPageStateTransport("user-a"), isCurrent: () => true,
    pauseMs: 60_000, retryMs: 60_000, ...options,
  })
  open.push(copy)
  return copy
}
const until = async (condition: () => boolean): Promise<void> => {
  for (let waited = 0; waited < 400 && !condition(); waited += 1) await new Promise((resolve) => setTimeout(resolve, 5))
  expect(condition()).toBe(true)
}
const queue = (text: string) => JSON.stringify({ state: { queuedMessages: { ses_1: [{ id: "q", content: text }] } }, version: 0 })
const fill = () => {
  values.set(`${PREFIX}devryan_chat_input_draft_ses_1`, "unsent höhe 🙂")
  values.set(`${PREFIX}devryan_chat_confirmed_mentions_ses_1`, '["builder"]')
  values.set(`${PREFIX}message-queue-store`, queue("wait"))
  values.set(`${PREFIX}oc.sessions.pinned`, '["ses_1"]')
  values.set(`${PREFIX}ui-store`, JSON.stringify({ state: { sidebarWidth: 300, shortcutOverrides: { open: "mod+k" } }, version: 7 }))
  values.set(`${PREFIX}voiceInputDeviceId`, "hardware")
  values.set("devryan.user.user-b:devryan_chat_input_draft_ses_1", "of another user")
  files.set("user-a:session:ses_1", [{ id: "f", dataUrl: "data:text/plain;base64,eA==" }])
  files.set("user-b:session:ses_1", [{ id: "g", dataUrl: "data:," }])
}
const expected = {
  devryan_chat_input_draft_ses_1: "unsent höhe 🙂",
  devryan_chat_confirmed_mentions_ses_1: '["builder"]',
  "message-queue-store": queue("wait"),
  "oc.sessions.pinned": '["ses_1"]',
  "ui-store": '{"state":{"shortcutOverrides":{"open":"mod+k"}},"version":7}',
  "composer-attachments/session:ses_1": '[{"id":"f","dataUrl":"data:text/plain;base64,eA=="}]',
}

describe("page state copy", () => {
  test("copies this user's state and only that, and nothing again when nothing changed", async () => {
    fill()
    await start().flush()
    expect(server.items).toEqual(expected)
    expect(server.requests.every((request) => request.owner === "user-a")).toBe(true)
    const writes = server.writes()
    await start().flush()
    expect(server.writes()).toBe(writes)
    expect(server.profiles.size).toBe(1)
  })

  test("copies a change and a removal, in one go after the pause", async () => {
    fill()
    const copy = start({ pauseMs: 20 })
    await copy.flush()
    const before = server.writes()
    for (const text of ["a", "ab", "abc"]) {
      values.set(`${PREFIX}devryan_chat_input_draft_ses_1`, text)
      copy.mark("devryan_chat_input_draft_ses_1")
    }
    files.clear()
    copy.mark("composer-attachments/session:ses_1")
    expect(server.writes()).toBe(before)
    await until(() => server.writes() === before + 2)
    expect(server.items.devryan_chat_input_draft_ses_1).toBe("abc")
    expect("composer-attachments/session:ses_1" in server.items).toBe(false)
  })

  const pageStorage = () => JSON.stringify([[...values], [...files]])
  const answers: Record<string, () => Response | Promise<Response>> = {
    "an old server without the route": () => new Response("Not found", { status: 404 }),
    "an old server that answers with its page": () => new Response("<!doctype html>", { headers: { "Content-Type": "text/html" } }),
    "a session that ended": () => new Response("{}", { status: 401 }),
    "another user": () => new Response("{}", { status: 409 }),
    "a failing disk": () => new Response("{}", { status: 500 }),
    "a damaged answer": () => Response.json({ items: "x" }),
    "an answer cut off": () => new Response(new ReadableStream({ start: (controller) => { controller.enqueue(new TextEncoder().encode('{"items":[')); controller.error(new Error("cut")) } })),
    "no connection": () => Promise.reject(new TypeError("fetch failed")),
  }
  for (const [name, answer] of Object.entries(answers)) {
    test(`${name}: the page's storage stays as it is, and the copy is complete once the server is well`, async () => {
      fill()
      values.set(PROFILE, "11111111-1111-4111-8111-111111111111")
      const before = pageStorage()
      server.answer = answer
      const copy = start({ retryMs: 10 })
      await copy.flush()
      await until(() => server.requests.length > 2)
      expect(pageStorage()).toBe(before)
      server.answer = null
      await until(() => Object.keys(server.items).length === 6)
      expect(server.items).toEqual(expected)
      expect(pageStorage()).toBe(before)
    })
  }

  test("one item that fails or is refused holds up no other", async () => {
    fill()
    server.answer = (method, key, missed) => method !== "POST" || missed ? null
      : key === "message-queue-store" ? new Response("{}", { status: 500 })
        : key === "oc.sessions.pinned" ? new Response("{}", { status: 413 }) : null
    const copy = start({ retryMs: 10 })
    await copy.flush()
    expect(Object.keys(server.items)).toHaveLength(4)
    expect([...server.missed]).toEqual(["oc.sessions.pinned"])
    server.answer = null
    await until(() => server.items["message-queue-store"] === queue("wait"))
    values.set(`${PREFIX}oc.sessions.pinned`, "[]")
    copy.mark("oc.sessions.pinned")
    await copy.flush()
    expect(server.items["oc.sessions.pinned"]).toBe("[]")
    expect(server.missed.size).toBe(0)
  })

  test("an item that keeps failing does not slow down the others", async () => {
    fill()
    server.answer = (method, key) => method === "POST" && key === "message-queue-store" ? new Response("{}", { status: 500 }) : null
    const copy = start({ pauseMs: 10, retryMs: 60_000 })
    await copy.flush()
    values.set(`${PREFIX}oc.sessions.pinned`, "[]")
    copy.mark("oc.sessions.pinned")
    await until(() => server.items["oc.sessions.pinned"] === "[]")
    expect(server.requests.filter((request) => request.key === "message-queue-store")).toHaveLength(1)
  })

  test("a refused value is offered again at the next start", async () => {
    fill()
    server.answer = (method, key, missed) => method === "POST" && key === "oc.sessions.pinned" && !missed ? new Response("{}", { status: 413 }) : null
    await start().flush()
    server.answer = null
    await start().flush()
    expect(server.items).toEqual(expected)
    expect(server.missed.size).toBe(0)
  })

  test("a removal reaches a copy that another window made", async () => {
    fill()
    files.delete("user-a:session:ses_1")
    const [a, b] = [start(), start()]
    await a.flush()
    await b.flush()
    const key = "composer-attachments/session:ses_1"
    files.set("user-a:session:ses_1", [{ id: "one" }])
    b.mark(key)
    await b.flush()
    files.delete("user-a:session:ses_1")
    a.mark(key, true)
    await a.flush()
    expect(key in server.items).toBe(false)
    // And one that this window copied, another replaced, and this one put back.
    files.set("user-a:session:ses_1", [{ id: "one" }])
    a.mark(key)
    await a.flush()
    files.set("user-a:session:ses_1", [{ id: "two" }])
    b.mark(key)
    await b.flush()
    files.set("user-a:session:ses_1", [{ id: "one" }])
    a.mark(key)
    await a.flush()
    expect(server.items[key]).toBe('[{"id":"one"}]')
  })

  test("numbers rise although the clock was set back, and a late answer is read anew", async () => {
    fill()
    await start().flush()
    const future = Date.now() + 1_000_000_000
    server.orders.set("devryan_chat_input_draft_ses_1", future)
    const [a, b] = [start(), start()]
    await a.flush()
    await b.flush()
    const key = "devryan_chat_input_draft_ses_1"
    for (const [copy, text] of [[a, "one"], [a, "two"], [b, "three"], [a, "four"]] as const) {
      values.set(PREFIX + key, text)
      copy.mark(key)
      await copy.flush()
      expect(server.items[key]).toBe(text)
    }
    expect(server.orders.get(key)).toBeGreaterThan(future)
    expect(server.requests.filter((request) => request.method === "POST").every((request) => request.origin === "http://127.0.0.1:3901")).toBe(true)
  })

  test("the closing page's words win over its own earlier request", async () => {
    fill()
    const copy = start()
    await copy.flush()
    const key = "devryan_chat_input_draft_ses_1"
    let release = () => {}
    server.answer = (method) => {
      if (method !== "POST") return null
      server.answer = null
      return new Promise<null>((resolve) => { release = () => resolve(null) })
    }
    values.set(PREFIX + key, "earlier")
    copy.mark(key)
    const slow = copy.flush()
    await until(() => server.answer === null)
    values.set(PREFIX + key, "last words")
    copy.mark(key)
    copy.leave()
    await until(() => server.items[key] === "last words")
    copy.stop()
    release()
    await slow
    expect(server.items[key]).toBe("last words")
  })

  test("attachments that cannot be read are not taken for removed, and hold up nothing else", async () => {
    fill()
    await start().flush()
    values.set(`${PREFIX}oc.sessions.pinned`, "[]")
    attachments.setComposerAttachmentPersistenceForTests({ read: () => Promise.reject(new Error("broken")), write: async () => {}, remove: async () => {}, keys: () => Promise.reject(new Error("broken")) })
    const copy = start()
    await copy.flush()
    copy.mark("composer-attachments/session:ses_1")
    await copy.flush()
    expect(server.items).toEqual({ ...expected, "oc.sessions.pinned": "[]" })
  })

  test("waits longer after each failure", async () => {
    fill()
    server.answer = () => new Response("{}", { status: 500 })
    await start({ retryMs: 40 }).flush()
    await new Promise((resolve) => setTimeout(resolve, 400))
    // At 0, 40, 120 and 280 ms.
    expect(server.requests.length).toBeLessThan(5)
    expect(server.requests.length).toBeGreaterThan(1)
  })

  test("a restored backup, and a time with an older version, end in the page's present state", async () => {
    fill()
    await start().flush()
    const backup = server.snapshot()
    // The older version sent the queued message and typed something else, without copying.
    values.set(`${PREFIX}message-queue-store`, queue("another"))
    values.set(`${PREFIX}devryan_chat_input_draft_ses_2`, "new")
    values.delete(`${PREFIX}devryan_chat_input_draft_ses_1`)
    const before = [...values]
    await start().flush()
    const present = server.items
    expect(present["message-queue-store"]).toBe(queue("another"))
    expect(present.devryan_chat_input_draft_ses_2).toBe("new")
    expect("devryan_chat_input_draft_ses_1" in present).toBe(false)
    server.restore(backup)
    await start().flush()
    expect(server.items).toEqual(present)
    server.restore(new Map())
    await start().flush()
    expect(server.items).toEqual(present)
    expect([...values]).toEqual(before)
  })

  test("two windows of one profile end with what their common storage holds", async () => {
    fill()
    const [a, b] = [start(), start()]
    await Promise.all([a.flush(), b.flush()])
    let release = () => {}
    server.answer = (method) => {
      if (method !== "POST") return null
      server.answer = null
      return new Promise<Response>((resolve) => { release = () => resolve(new Response("{}", { status: 500 })) })
    }
    const key = "devryan_chat_input_draft_ses_1"
    values.set(PREFIX + key, "first")
    a.mark(key)
    const slow = a.flush()
    await until(() => server.answer === null)
    values.set(PREFIX + key, "second")
    for (const copy of [a, b]) copy.mark(key)
    await b.flush()
    release()
    await slow
    await a.flush()
    expect(server.items[key]).toBe("second")
    expect(server.profiles.size).toBe(1)
  })

  test("a full page storage does not empty the copy", async () => {
    fill()
    const copy = start()
    await copy.flush()
    quota = 5
    getSafeStorage().setItem("devryan_chat_input_draft_ses_1", "only in memory")
    for (const key of ["devryan_chat_input_draft_ses_1", "message-queue-store"]) copy.mark(key)
    await copy.flush()
    expect(server.items).toEqual({ ...expected, devryan_chat_input_draft_ses_1: "only in memory" })
    getSafeStorage().removeItem("devryan_chat_input_draft_ses_1")
  })

  test("without a place to keep the profile id nothing is copied", async () => {
    quota = 5
    await start().flush()
    expect(server.requests).toEqual([])
  })

  test("a closing page sends its small changes at once", async () => {
    fill()
    const copy = start()
    await copy.flush()
    values.set(`${PREFIX}devryan_chat_input_draft_ses_1`, "last words")
    values.set(`${PREFIX}message-queue-store`, queue("x".repeat(70_000)))
    copy.mark("message-queue-store")
    copy.mark("devryan_chat_input_draft_ses_1")
    files.delete("user-a:session:ses_1")
    copy.mark("composer-attachments/session:ses_1", true)
    copy.leave()
    await until(() => server.items.devryan_chat_input_draft_ses_1 === "last words")
    expect("composer-attachments/session:ses_1" in server.items).toBe(false)
    expect(server.items["message-queue-store"]).toBe(queue("wait"))
    await start().flush()
    expect(server.items["message-queue-store"]).toBe(queue("x".repeat(70_000)))
  })

  test("a page whose user changed sends nothing", async () => {
    fill()
    const copy = start({ isCurrent: () => false })
    await copy.flush()
    copy.mark("oc.sessions.pinned")
    copy.leave()
    expect(server.requests).toEqual([])
  })

  test("writers report their changes by the key they use", async () => {
    const seen: string[] = []
    const broken = () => { throw new Error("listener") }
    const stops = [subscribeSafeStorageChanges(broken), attachments.subscribeComposerAttachmentChanges(broken),
      subscribeSafeStorageChanges((key) => { seen.push(key) }), attachments.subscribeComposerAttachmentChanges((key, removed) => { seen.push(`${key} ${removed}`) })]
    getSafeStorage().setItem("message-queue-store", "{}")
    getSafeStorage().removeItem("message-queue-store")
    await attachments.writeComposerAttachmentsAtKey("user-a:session:ses_1", [{ id: "f", file: new File([], "f"), dataUrl: "data:,", mimeType: "text/plain", filename: "f", size: 0, source: "local" }])
    await attachments.removeComposerAttachmentsAtKey("user-a:session:ses_1")
    for (const stop of stops) stop()
    getSafeStorage().removeItem("message-queue-store")
    expect(seen).toEqual(["message-queue-store", "message-queue-store", "user-a:session:ses_1 false", "user-a:session:ses_1 true"])
    expect(["devryan_chat_drafts", "devryan_chat_input_draft_draft_1", "speechRate"].every(isCopiedKey)).toBe(true)
    expect(["voiceInputDeviceId", "oc.sessions.expandedParents", "devryan.page-state-profile"].some(isCopiedKey)).toBe(false)
  })
})
