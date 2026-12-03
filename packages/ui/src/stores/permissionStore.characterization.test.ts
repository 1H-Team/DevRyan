// Characterization tests of the permission store (C22, decision CD5): they
// pin today's behaviour for what the store's own test (three files, one with a
// beforeEach hook) leaves out: the guards on an empty session id, inheritance
// through the lineage, the pending merge from the sync stores and the API, the
// server mirror's per-session chain, the persisted copy, the stored copy the
// module hydrates while it loads (through its merge; no session in it is
// enabled, so its rehydration hook mirrors nothing), and the default applied
// to a new root session. Each test resets the store in its own body (no
// hooks), seeds the rows through setState, installs its own fetch and keeps
// one mirror request in flight at a time.
import { describe, expect, mock, spyOn, test } from 'bun:test'
import type { Session } from '@opencode-ai/sdk/v2/client'

import { opencodeClient } from '@/lib/opencode/client'
import { sessionEvents } from '@/lib/sessionEvents'
import { getSafeStorage } from './utils/safeStorage'

const respondCalls: Array<{ sessionID: string; requestID: string; reply: string }> = []
const listCalls: Array<{ directories?: Array<string | null | undefined> }> = []
const fetchBodies: unknown[] = []
let sessions: Session[] = []
let permissionMap: Record<string, Array<{ id: string; sessionID?: string } | null>> = {}
let pendingFromApi: Array<{ id?: string; sessionID?: string }> = []
let pendingFails = false
let respondFails = false
let currentDirectory = ' /repo '
let directoryOf: Record<string, string | null> = {}

mock.module('@/sync/sync-refs', () => ({
  getAllSyncSessions: () => sessions,
  getSyncChildStores: () => ({ children: new Map([['/repo', { getState: () => ({ permission: permissionMap }) }]]) }),
}))
mock.module('@/sync/session-actions', () => ({
  respondToPermission: async (sessionID: string, requestID: string, reply: string) => {
    respondCalls.push({ sessionID, requestID, reply })
    if (respondFails) throw new Error('reply refused')
  },
}))
mock.module('@/sync/session-ui-store', () => ({
  useSessionUIStore: { getState: () => ({ getDirectoryForSession: (id: string) => directoryOf[id] ?? null }) },
}))

const storage = getSafeStorage()
const KEY = 'permission-store'
// A stored copy the module hydrates while it loads, through its merge: legacy directory keys mapped to their session
// unless the session has a key of its own, a legacy wildcard key dropped, every value coerced. None is enabled, so the
// rehydration hook mirrors nothing while the module loads.
storage.setItem(KEY, JSON.stringify({
  state: {
    autoAccept: { ses_h1: 'FALSE ', ses_h2: 0, '/repo/ses_h2': true, '/repo/ses_h3': 'no', '/repo/*': true, 'dir/': 2 },
    defaultAutoAccept: 'True',
  },
  version: 0,
}))
const { usePermissionStore } = await import('./permissionStore')
const hydrated = usePermissionStore.getState()

// The client's two members the store uses answer as each test sets them.
spyOn(opencodeClient, 'getDirectory').mockImplementation(() => currentDirectory)
spyOn(opencodeClient, 'listPendingPermissions').mockImplementation(async (options?: { directories?: Array<string | null | undefined> }) => {
  listCalls.push(options ?? {})
  if (pendingFails) throw new Error('pending list unavailable')
  return pendingFromApi as Awaited<ReturnType<typeof opencodeClient.listPendingPermissions>>
})

const session = (id: string, parentID?: string) => ({ id, ...(parentID ? { parentID } : {}), title: id, time: { created: 1, updated: 1 } }) as Session

/** A fetch that answers 204 at once and keeps each body. */
const answeringFetch = () => {
  globalThis.fetch = mock((_input: RequestInfo | URL, init?: RequestInit) => {
    fetchBodies.push(typeof init?.body === 'string' ? JSON.parse(init.body) : init?.body)
    return Promise.resolve(new Response(null, { status: 204 }))
  }) as unknown as typeof fetch
}

const reset = (autoAccept: Record<string, boolean> = {}, defaultAutoAccept = false) => {
  respondCalls.length = 0
  listCalls.length = 0
  fetchBodies.length = 0
  sessions = [session('ses_a')]
  permissionMap = {}
  pendingFromApi = []
  pendingFails = false
  respondFails = false
  currentDirectory = ' /repo '
  directoryOf = {}
  answeringFetch()
  usePermissionStore.setState({ autoAccept, defaultAutoAccept })
}

const wait = () => new Promise<void>((resolve) => { setTimeout(resolve, 0) })

describe('permission store characterization (C22)', () => {
  test('an empty session id is never auto-accepting and every action on it does nothing', async () => {
    reset({ '': true })
    expect(usePermissionStore.getState().isSessionAutoAccepting('')).toBe(false)
    await usePermissionStore.getState().setSessionAutoAccept('', true)
    await usePermissionStore.getState().clearSessionAutoAccept('')
    usePermissionStore.setState({ defaultAutoAccept: true })
    await usePermissionStore.getState().applyDefaultAutoAccept('')
    expect(usePermissionStore.getState().autoAccept).toEqual({ '': true })
    expect(fetchBodies).toEqual([])
  })

  test('a session inherits auto-accept from its nearest ancestor that has a setting', () => {
    reset({ ses_root: true, ses_mid: false })
    sessions = [session('ses_root'), session('ses_mid', 'ses_root'), session('ses_leaf', 'ses_mid'), session('ses_other', 'ses_root')]
    expect(usePermissionStore.getState().isSessionAutoAccepting('ses_leaf')).toBe(false)
    expect(usePermissionStore.getState().isSessionAutoAccepting('ses_other')).toBe(true)
    expect(usePermissionStore.getState().isSessionAutoAccepting('ses_unknown')).toBe(false)
  })

  test('setting the default to its current value keeps the state object', () => {
    reset({}, true)
    const before = usePermissionStore.getState()
    usePermissionStore.getState().setDefaultAutoAccept(true)
    expect(usePermissionStore.getState()).toBe(before)
    usePermissionStore.getState().setDefaultAutoAccept(false)
    expect(usePermissionStore.getState().defaultAutoAccept).toBe(false)
  })

  test('clearing a session with no setting sends nothing', async () => {
    reset({ ses_a: false })
    await usePermissionStore.getState().clearSessionAutoAccept('ses_b')
    expect(fetchBodies).toEqual([])
    await usePermissionStore.getState().clearSessionAutoAccept('ses_a')
    expect(usePermissionStore.getState().autoAccept).toEqual({})
    expect(fetchBodies).toEqual([{ sessionId: 'ses_a', enabled: false }])
  })

  test('enabling asks the API for the trimmed, distinct directories of the session, its tree and the client', async () => {
    reset()
    sessions = [session('ses_a'), session('ses_b', 'ses_a')]
    directoryOf = { ses_a: '/repo', ses_b: ' /worktree ' }
    await usePermissionStore.getState().setSessionAutoAccept('ses_a', true)
    expect(listCalls).toEqual([{ directories: ['/repo', '/worktree'] }])
  })

  test('enabling answers once each pending permission of the tree, the sync stores first, the API overriding by id', async () => {
    reset()
    sessions = [session('ses_a'), session('ses_b', 'ses_a'), session('ses_c')]
    permissionMap = {
      ses_a: [{ id: 'perm_1' }, null, { id: '' }],
      ses_b: [{ id: 'perm_2', sessionID: 'ses_b' }],
      ses_c: [{ id: 'perm_3', sessionID: 'ses_c' }],
    }
    pendingFromApi = [
      { id: 'perm_2', sessionID: 'ses_a' },
      { id: 'perm_4', sessionID: 'ses_b' },
      { id: 'perm_5' },
      { id: 'perm_6', sessionID: 'ses_c' },
    ]
    await usePermissionStore.getState().setSessionAutoAccept('ses_a', true)
    expect(respondCalls).toEqual([
      { sessionID: 'ses_a', requestID: 'perm_1', reply: 'once' },
      { sessionID: 'ses_a', requestID: 'perm_2', reply: 'once' },
      { sessionID: 'ses_b', requestID: 'perm_4', reply: 'once' },
    ])
    expect(usePermissionStore.getState().autoAccept).toEqual({ ses_a: true })
  })

  test('a failing reply is swallowed and the others are still sent', async () => {
    reset()
    permissionMap = { ses_a: [{ id: 'perm_1' }, { id: 'perm_2' }] }
    respondFails = true
    await usePermissionStore.getState().setSessionAutoAccept('ses_a', true)
    expect(respondCalls.map((call) => call.requestID)).toEqual(['perm_1', 'perm_2'])
  })

  test('a session the sync sessions do not know mirrors itself alone', async () => {
    reset()
    sessions = []
    await usePermissionStore.getState().setSessionAutoAccept('ses_lost', false)
    expect(fetchBodies).toEqual([{ sessionId: 'ses_lost', enabled: false }])
    expect(usePermissionStore.getState().autoAccept).toEqual({ ses_lost: false })
  })

  test('a failed mirror post is swallowed', async () => {
    reset()
    globalThis.fetch = mock((_input: RequestInfo | URL, init?: RequestInit) => {
      fetchBodies.push(typeof init?.body === 'string' ? JSON.parse(init.body) : init?.body)
      return Promise.reject(new Error('offline'))
    }) as unknown as typeof fetch
    await usePermissionStore.getState().setSessionAutoAccept('ses_a', false)
    await wait()
    expect(fetchBodies).toEqual([{ sessionId: 'ses_a', enabled: false }])
    expect(usePermissionStore.getState().autoAccept).toEqual({ ses_a: false })
  })

  test('the mirror posts a change of a session only after the one before it settles', async () => {
    reset()
    const resolvers: Array<() => void> = []
    globalThis.fetch = mock((_input: RequestInfo | URL, init?: RequestInit) => {
      fetchBodies.push(typeof init?.body === 'string' ? JSON.parse(init.body) : init?.body)
      return new Promise<Response>((resolve) => { resolvers.push(() => resolve(new Response(null, { status: 204 }))) })
    }) as unknown as typeof fetch
    await usePermissionStore.getState().setSessionAutoAccept('ses_a', false)
    const cleared = usePermissionStore.getState().clearSessionAutoAccept('ses_a')
    await wait()
    expect(fetchBodies).toEqual([{ sessionId: 'ses_a', enabled: false }])
    resolvers[0]?.()
    await wait()
    expect(fetchBodies).toEqual([{ sessionId: 'ses_a', enabled: false }, { sessionId: 'ses_a', enabled: false }])
    resolvers[1]?.()
    await cleared
    await wait()
    expect(usePermissionStore.getState().autoAccept).toEqual({})
  })

  test('the persisted copy holds the auto-accept map and the default, version 0', () => {
    reset()
    usePermissionStore.setState({ autoAccept: { ses_a: true, ses_b: false }, defaultAutoAccept: true })
    expect(JSON.parse(storage.getItem(KEY) ?? 'null')).toEqual({ state: { autoAccept: { ses_a: true, ses_b: false }, defaultAutoAccept: true }, version: 0 })
  })

  test('a new root session gets the default when it is on, and nothing when it is off', async () => {
    reset()
    sessionEvents.notifyRootSessionCreated('ses_a')
    await wait()
    expect(usePermissionStore.getState().autoAccept).toEqual({})
    usePermissionStore.getState().setDefaultAutoAccept(true)
    sessionEvents.notifyRootSessionCreated('ses_a')
    await wait()
    expect(usePermissionStore.getState().autoAccept).toEqual({ ses_a: true })
    expect(fetchBodies).toEqual([{ sessionId: 'ses_a', enabled: true }])
  })

  test('the stored copy the module hydrated at load went through its merge', () => {
    expect(hydrated.autoAccept).toEqual({ ses_h1: false, ses_h2: false, ses_h3: false, 'dir/': false })
    expect(Object.keys(hydrated.autoAccept)).toEqual(['ses_h1', 'ses_h2', 'ses_h3', 'dir/'])
    expect(hydrated.defaultAutoAccept).toBe(true)
  })

})
