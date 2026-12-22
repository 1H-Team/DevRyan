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
  keys(): Promise<string[]>
  read(key: string): Promise<string | null>
  /** The value if it can be had without waiting. */
  readNow(key: string): string | null | undefined
}

export type PageStateTransport = {
  /** Digests of the copied items by key. */
  list(profile: string): Promise<Map<string, string>>
  /** `refused`: this value will not be taken. `failed`: this item failed, others may not. Throws when nothing can be sent. */
  write(profile: string, key: string, value: string | null, options?: { leaving: boolean }): Promise<"saved" | "refused" | "failed">
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  Boolean(value) && typeof value === "object" && !Array.isArray(value)

const hex = (bytes: Uint8Array): string => Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("")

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
  let copied = new Map<string, string | undefined>()
  let profile: string | null = null
  let compare = true
  let sending: string | null = null
  let failures = 0
  let timer: ReturnType<typeof setTimeout> | undefined
  let running: Promise<void> | null = null
  let stopped = false

  const schedule = (delay: number): void => {
    if (!stopped && timer === undefined) timer = setTimeout(() => { timer = undefined; void flush() }, delay)
  }

  const copyItem = async (id: string, key: string): Promise<boolean> => {
    const value = await source.read(key)
    const digest = value === null ? undefined : await digestOf(value)
    if (value === null ? !copied.has(key) : digest !== undefined && copied.get(key) === digest) return true
    const outcome = await transport.write(id, key, value)
    if (outcome === "failed") return false
    // A refused value is not offered again until it changes or the page starts anew.
    if (value === null) copied.delete(key)
    else copied.set(key, digest)
    return true
  }

  const copyPending = async (): Promise<boolean> => {
    const id = source.profile()
    if (!id) return false
    if (id !== profile || compare) {
      compare = true
      const [listed, keys] = [await transport.list(id), await source.keys()]
      profile = id
      copied = new Map(listed)
      for (const key of [...keys, ...listed.keys()]) pending.add(key)
      compare = false
    }
    const failed: string[] = []
    for (const key of [...pending]) {
      if (!isCurrent()) return true
      pending.delete(key)
      sending = key
      try {
        if (!await copyItem(id, key)) failed.push(key)
      } catch (error) {
        pending.add(key)
        for (const other of failed) pending.add(other)
        throw error
      } finally {
        sending = null
      }
    }
    for (const key of failed) pending.add(key)
    return failed.length === 0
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
      return false
    }).then((complete) => {
      running = null
      failures = complete ? 0 : failures + 1
      if (!complete) schedule(Math.min(retryMs * 2 ** (failures - 1), maximumRetryMs))
      else if (pending.size > 0) schedule(pauseMs)
    })
    return running
  }

  return {
    flush,
    /** Notes a change; it is copied after the pause together with others. */
    mark: (key: string): void => {
      pending.add(key)
      if (!running) schedule(pauseMs)
    },
    /** The page is closing: small changes go out in requests that outlive it. The rest waits for the next start. */
    leave: (): void => {
      if (stopped || !isCurrent()) return
      const id = source.profile()
      if (!id) return
      let bytes = 0
      for (const key of new Set([...pending, ...(sending === null ? [] : [sending])])) {
        const value = source.readNow(key)
        if (value === undefined) continue
        const size = new TextEncoder().encode(JSON.stringify({ key, value })).length
        if (bytes + size > LEAVING_BYTES) continue
        bytes += size
        void transport.write(id, key, value, { leaving: true }).catch(() => {})
      }
    },
    stop: (): void => {
      stopped = true
      clearTimeout(timer)
    },
  }
}

export const createPageStateTransport = (principal: string): PageStateTransport => {
  const send = async (path: string, init: RequestInit = {}): Promise<Response> => fetch(`${PATH}/${path}`, {
    cache: "no-store",
    signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
    ...init,
    // The server refuses the request if another user has signed in since this page was loaded.
    headers: { Accept: "application/json", "X-DevRyan-State-Owner": encodeURIComponent(principal), ...init.headers },
  })
  return {
    list: async (profile) => {
      const response = await send(profile)
      // An older server may answer with its page.
      const body: unknown = response.ok ? await response.json() : null
      if (!isRecord(body) || !Array.isArray(body.items)) throw new Error("Page state cannot be copied now")
      return new Map(body.items.flatMap((item: unknown): Array<[string, string]> =>
        isRecord(item) && typeof item.key === "string" && typeof item.digest === "string" ? [[item.key, item.digest]] : []))
    },
    write: async (profile, key, value, { leaving } = { leaving: false }) => {
      const response = await send(profile, {
        method: "POST",
        headers: { "Content-Type": "application/json", "X-DevRyan-CSRF": "1" },
        body: JSON.stringify({ key, value }),
        keepalive: leaving,
      })
      if (response.status === 204) return "saved"
      if (response.status === 400 || response.status === 413) return "refused"
      if (response.status >= 500) return "failed"
      throw new Error("Page state cannot be copied now")
    },
  }
}

/** Of the UI store only the shortcuts belong to the person; the rest is the layout of this window. */
const shortcutsOf = (stored: string): string | null => {
  try {
    const parsed: unknown = JSON.parse(stored)
    const overrides = isRecord(parsed) && isRecord(parsed.state) ? parsed.state.shortcutOverrides : undefined
    return isRecord(parsed) && isRecord(overrides) && Object.keys(overrides).length > 0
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
      for (const key of await listComposerAttachmentKeys()) keys.add(ATTACHMENTS + key.slice(attachmentPrefix.length))
      return [...keys]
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
  subscribeComposerAttachmentChanges((key) => {
    if (key.startsWith(attachmentPrefix)) copy.mark(ATTACHMENTS + key.slice(attachmentPrefix.length))
  })
  // Another window of this profile changed the storage both share.
  window.addEventListener("storage", (event) => {
    if (event.storageArea === window.localStorage && event.key?.startsWith(prefix)) mark(event.key.slice(prefix.length))
  })
  document.addEventListener("visibilitychange", () => { if (document.visibilityState === "hidden") void copy.flush() })
  window.addEventListener("pagehide", copy.leave)
  void copy.flush()
}
