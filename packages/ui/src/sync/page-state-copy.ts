import {
  getPersistedComposerAttachmentKey,
  listComposerAttachmentKeys,
  readStoredComposerAttachments,
  subscribeComposerAttachmentChanges,
} from "./composer-attachment-storage"
import {
  getPrincipalStorageKey,
  getSafeStorage,
  getStoragePrincipal,
  subscribeSafeStorageChanges,
} from "@/stores/utils/safeStorage"

/*
 * Copies what only this desktop page stores to the server, one way, so that the next desktop app can read it once.
 * The page never reads a copied value back and nothing waits for the copy. See sync/DOCUMENTATION.md.
 */

const PATH = "/api/page-state"
const PROFILE_KEY = "devryan.page-state-profile"
const PROFILE_ID = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/
const ATTACHMENTS = "composer-attachments/"
const UI_STORE = "ui-store"
const REQUEST_TIMEOUT_MS = 120_000
// Browsers cap the bodies of requests that outlive the page at 64 KiB together.
const LEAVING_BYTES = 60_000
// The number and the origin beside the value.
const ENVELOPE_BYTES = 400

const COPIED_KEYS = new Set([
  "devryan_chat_drafts",
  "message-queue-store",
  "devryan-inline-comment-drafts",
  "manual-browser-tabs-store",
  "oc.sessions.pinned",
  "oc.sessions.groupCollapse",
  "oc.sessions.groupOrder",
  UI_STORE,
  "voiceProvider", "speechRate", "speechPitch", "speechVolume", "sayVoice", "browserVoice", "openaiVoice",
  "openaiCompatibleUrl", "openaiCompatibleVoice", "openaiCompatibleTtsModel", "showMessageTTSButtons",
  "voiceModeEnabled", "voicePlaybackEnabled", "summarizeMessageTTS", "summarizeCharacterThreshold", "summarizeMaxLength",
])
const COPIED_PREFIXES = ["devryan_chat_input_draft_", "devryan_chat_confirmed_mentions_"]
export const isCopiedKey = (key: string): boolean =>
  COPIED_KEYS.has(key) || COPIED_PREFIXES.some((prefix) => key.startsWith(prefix))

export type PageStateSource = {
  /** The id of this page profile, or null while it cannot be kept. */
  profile(): string | null
  /** `complete`: false when some storage could not be read. */
  keys(): Promise<{ keys: string[]; complete: boolean }>
  read(key: string): Promise<string | null>
  /** The value if it can be had without waiting. */
  readNow(key: string): string | null | undefined
}

type PageStateChange = { key: string; value: string | null } | { key: string; missed: true }
type PageStateAnswer = { status: "saved" | "refused" | "failed" } | { status: "stale"; order: number }

export type PageStateTransport = {
  /** All known keys, with the digest of those whose present value is copied, and the highest number used. */
  list(profile: string): Promise<{ digests: Map<string, string | undefined>; order: number }>
  /** `refused`: this value will not be taken. `failed`: this item failed, others may not. Throws when nothing can be sent. */
  write(profile: string, change: PageStateChange, order: number, options?: { leaving: boolean }): Promise<PageStateAnswer>
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  Boolean(value) && typeof value === "object" && !Array.isArray(value)

const hex = (bytes: Uint8Array): string => Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("")

class PageStateUnreachableError extends Error {}

/** Undefined on a page without Web Crypto (plain HTTP to another host): then every value counts as changed. */
const digestOf = async (value: string): Promise<string | undefined> =>
  globalThis.crypto?.subtle ? hex(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(value)))) : undefined

export const createPageStateCopy = ({ source, transport, isCurrent, pauseMs = 2_000, retryMs = 5_000, maximumRetryMs = 300_000 }: {
  source: PageStateSource
  transport: PageStateTransport
  isCurrent: () => boolean
  pauseMs?: number
  retryMs?: number
  maximumRetryMs?: number
}) => {
  const pending = new Set<string>()
  // Pending because this page changed them, not because of a comparison.
  const marked = new Set<string>()
  const failed = new Set<string>()
  // Attachments whose last change here was a removal.
  const removed = new Set<string>()
  let copied = new Map<string, string | undefined>()
  let profile: string | null = null
  let compare = true
  let unreachable = false
  let sending: string | null = null
  let failures = 0
  let lastOrder = 0
  let timer: ReturnType<typeof setTimeout> | undefined
  let retryTimer: ReturnType<typeof setTimeout> | undefined
  let running: Promise<void> | null = null
  let stopped = false

  const schedule = (): void => {
    if (!stopped && !unreachable && timer === undefined) timer = setTimeout(() => { void flush() }, pauseMs)
  }
  const retry = (again: { compare: boolean }): void => {
    failures += 1
    if (stopped) return
    clearTimeout(retryTimer)
    retryTimer = setTimeout(() => {
      retryTimer = undefined
      if (again.compare) compare = true
      void flush()
    }, Math.min(retryMs * 2 ** (failures - 1), maximumRetryMs))
  }

  /** While a retry waits, failed items wait with it and hold up no other. */
  const retryDue = (): boolean => retryTimer === undefined

  /** The clock keeps windows of one profile in step; the last number seen keeps the order when it was set back. */
  const nextOrder = (): number => {
    lastOrder = Math.max(Date.now(), lastOrder + 1)
    return lastOrder
  }

  /** False when it has to be tried again. */
  const copyItem = async (id: string, key: string, changedHere: boolean): Promise<boolean> => {
    for (let attempt = 0; attempt < 3; attempt += 1) {
      // Before reading: a window that reads later has the later number.
      const order = nextOrder()
      const value = await source.read(key)
      const digest = value === null ? undefined : await digestOf(value)
      // Another window may have replaced a copied attachment without this one hearing of it.
      const mayDiffer = changedHere && key.startsWith(ATTACHMENTS)
      if (digest !== undefined && !mayDiffer && copied.get(key) === digest) return true
      let answer = await transport.write(id, { key, value }, order)
      if (answer.status === "refused" && value !== null) {
        // The value from before must not pass for the present one. This one is offered again when it changes or the page restarts.
        answer = await transport.write(id, { key, missed: true }, nextOrder())
      }
      if (answer.status === "failed") return false
      if (answer.status !== "stale") {
        copied.set(key, digest)
        return true
      }
      lastOrder = Math.max(lastOrder, answer.order)
    }
    return false
  }

  const copyPending = async (): Promise<void> => {
    const id = source.profile()
    if (!id) throw new Error("The page profile has no id")
    let complete = true
    if (id !== profile || compare) {
      compare = true
      const listed = await transport.list(id)
      const present = await source.keys()
      profile = id
      copied = listed.digests
      lastOrder = Math.max(lastOrder, listed.order)
      for (const key of [...present.keys, ...copied.keys()]) pending.add(key)
      compare = false
      complete = present.complete
    }
    if (retryDue()) for (const key of failed) pending.add(key)
    for (const key of [...pending]) {
      if (!isCurrent()) return
      pending.delete(key)
      const changedHere = marked.delete(key)
      failed.delete(key)
      sending = key
      let done = false
      try {
        done = await copyItem(id, key, changedHere).catch((error: unknown) => {
          if (error instanceof PageStateUnreachableError) throw error
          return false
        })
      } finally {
        if (!done) {
          failed.add(key)
          if (changedHere) marked.add(key)
        }
        sending = null
      }
    }
    unreachable = false
    if (failed.size === 0 && complete) failures = 0
    else if (retryDue()) retry({ compare: !complete })
  }

  /** Copies what changed now. Never rejects: a failure is tried again later, with growing pauses. */
  const flush = (): Promise<void> => {
    if (running) return running
    if (stopped || !isCurrent()) return Promise.resolve()
    clearTimeout(timer)
    timer = undefined
    running = copyPending().catch(() => {
      // The server may have been replaced meanwhile, so everything is compared again.
      compare = true
      unreachable = true
      retry({ compare: true })
    }).then(() => {
      running = null
      if (pending.size > 0) schedule()
    })
    return running
  }

  return {
    flush,
    /** Notes a change; it is copied after the pause together with others. */
    mark: (key: string, isRemoval = false): void => {
      pending.add(key)
      marked.add(key)
      if (isRemoval) removed.add(key)
      else removed.delete(key)
      if (!running) schedule()
    },
    /** The page is closing: small changes go out in requests that outlive it. The rest waits for the next start. */
    leave: (): void => {
      if (stopped || !isCurrent()) return
      const id = source.profile()
      if (!id) return
      let bytes = 0
      for (const key of new Set([...pending, ...failed, ...(sending === null ? [] : [sending])])) {
        const order = nextOrder()
        const value = source.readNow(key) ?? (key.startsWith(ATTACHMENTS) && !removed.has(key) ? undefined : null)
        if (value === undefined) continue
        const size = new TextEncoder().encode(JSON.stringify({ key, value })).length + ENVELOPE_BYTES
        if (bytes + size > LEAVING_BYTES) continue
        bytes += size
        void transport.write(id, { key, value }, order, { leaving: true }).catch(() => {})
      }
    },
    stop: (): void => {
      stopped = true
      clearTimeout(timer)
      clearTimeout(retryTimer)
    },
  }
}

export const createPageStateTransport = (principal: string): PageStateTransport => {
  const send = (path: string, init: RequestInit = {}): Promise<Response> => fetch(`${PATH}/${path}`, {
    cache: "no-store",
    signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
    ...init,
    // The server refuses the request if another user has signed in since this page was loaded.
    headers: { Accept: "application/json", "X-DevRyan-State-Owner": encodeURIComponent(principal), ...init.headers },
  }).catch(() => { throw new PageStateUnreachableError() })
  return {
    list: async (profile) => {
      const response = await send(profile)
      // An older server may answer with its page.
      const body: unknown = response.ok ? await response.json() : null
      if (!isRecord(body) || !Array.isArray(body.items) || typeof body.order !== "number") throw new PageStateUnreachableError()
      return {
        order: body.order,
        digests: new Map(body.items.flatMap((item: unknown): Array<[string, string | undefined]> => isRecord(item) && typeof item.key === "string"
          ? [[item.key, typeof item.digest === "string" && item.missedSince === undefined ? item.digest : undefined]] : [])),
      }
    },
    write: async (profile, change, order, { leaving } = { leaving: false }) => {
      const response = await send(profile, {
        method: "POST",
        headers: { "Content-Type": "application/json", "X-DevRyan-CSRF": "1" },
        body: JSON.stringify({ ...change, order, origin: window.location.origin }),
        keepalive: leaving,
      })
      if (response.status === 204) return { status: "saved" }
      if (response.status === 400 || response.status === 413) return { status: "refused" }
      if (response.status === 412) {
        const body: unknown = await response.json().catch(() => null)
        return isRecord(body) && typeof body.order === "number" ? { status: "stale", order: body.order } : { status: "failed" }
      }
      if (response.status >= 500) return { status: "failed" }
      throw new PageStateUnreachableError()
    },
  }
}

/** Of the UI store only the shortcuts belong to the person; the rest is the layout of this window. */
const shortcutsOf = (stored: string): string | null => {
  try {
    const parsed: unknown = JSON.parse(stored)
    const overrides = isRecord(parsed) && isRecord(parsed.state) ? parsed.state.shortcutOverrides : undefined
    return isRecord(parsed) && isRecord(overrides)
      ? JSON.stringify({ state: { shortcutOverrides: overrides }, version: parsed.version }) : null
  } catch {
    return null
  }
}

const newProfileId = (): string => {
  const digits = hex(crypto.getRandomValues(new Uint8Array(16)))
  return digits.replace(/^(.{8})(.{4})(.{4})(.{4})(.{12})$/, "$1-$2-$3-$4-$5")
}

/** Reads this page's storage. It writes one thing only, the profile's id. */
export const createPageStateSource = (): PageStateSource => {
  const storage = getSafeStorage()
  const physical = window.localStorage
  const prefix = getPrincipalStorageKey("")
  // After a failed write the safe storage serves memory only. What is still on disk is then read there.
  const stored = (key: string): string | null => storage.getItem(key) ?? physical.getItem(prefix + key)
  const readNow = (key: string): string | null | undefined => {
    if (key.startsWith(ATTACHMENTS)) return undefined
    const value = stored(key)
    return value !== null && key === UI_STORE ? shortcutsOf(value) : value
  }
  return {
    readNow,
    profile: () => {
      const present = physical.getItem(prefix + PROFILE_KEY)
      if (present && PROFILE_ID.test(present)) return present
      const created = newProfileId()
      try {
        physical.setItem(prefix + PROFILE_KEY, created)
      } catch {
        return null
      }
      return physical.getItem(prefix + PROFILE_KEY)
    },
    // A value that is only in memory was written by this page, which noted it then.
    keys: async () => {
      const keys = new Set<string>()
      for (let index = 0; index < physical.length; index += 1) {
        const key = physical.key(index)
        if (key?.startsWith(prefix) && isCopiedKey(key.slice(prefix.length))) keys.add(key.slice(prefix.length))
      }
      const attachmentPrefix = getPersistedComposerAttachmentKey("")
      const attachments = await listComposerAttachmentKeys().catch(() => null)
      for (const key of attachments ?? []) keys.add(ATTACHMENTS + key.slice(attachmentPrefix.length))
      return { keys: [...keys], complete: attachments !== null }
    },
    read: async (key) => {
      const now = readNow(key)
      if (now !== undefined) return now
      const records = await readStoredComposerAttachments(getPersistedComposerAttachmentKey(key.slice(ATTACHMENTS.length)))
      return Array.isArray(records) && records.length > 0 ? JSON.stringify(records) : null
    },
  }
}

let started = false

/** Called once after sign-in, in the desktop app only. */
export const startPageStateCopy = (): void => {
  const principal = getStoragePrincipal()
  if (started || principal === "anonymous") return
  started = true
  const copy = createPageStateCopy({
    source: createPageStateSource(),
    transport: createPageStateTransport(principal),
    isCurrent: () => getStoragePrincipal() === principal,
  })
  const prefix = getPrincipalStorageKey("")
  const attachmentPrefix = getPersistedComposerAttachmentKey("")
  const mark = (key: string): void => { if (isCopiedKey(key)) copy.mark(key) }
  subscribeSafeStorageChanges(mark)
  subscribeComposerAttachmentChanges((key, removed) => {
    if (key.startsWith(attachmentPrefix)) copy.mark(ATTACHMENTS + key.slice(attachmentPrefix.length), removed)
  })
  // Another window of this profile changed the storage both share.
  window.addEventListener("storage", (event) => {
    if (event.storageArea === window.localStorage && event.key?.startsWith(prefix)) mark(event.key.slice(prefix.length))
  })
  document.addEventListener("visibilitychange", () => { if (document.visibilityState === "hidden") void copy.flush() })
  window.addEventListener("pagehide", copy.leave)
  void copy.flush()
}
