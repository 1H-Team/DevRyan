// Characterization tests of the session tree changes store (C21): they pin
// today's behaviour for the paths the store's own tests reach only in cases
// the conformance recorder cannot record (a test reading a port itself, three
// reads answered in one turn), and for the exports no recorded case calls. Each
// test resets the store in its own body (no hooks), keeps one read in flight at
// a time, and makes any ScopedRevertError inside the fetcher.
import { describe, expect, test } from 'bun:test'

import { setAuthPrincipal, type AuthPrincipal } from '@/lib/authSession'
import { ScopedRevertError, type SessionTreeChanges } from '@/lib/opencode/client'
import { sessionEvents } from '@/lib/sessionEvents'
import {
  clearDirectorySessionTreeChanges,
  clearSessionTreeChanges,
  getSessionTreeChangesKey,
  observeSessionTreeActivity,
  observeSessionTreeMembers,
  refreshSessionTreeChanges,
  requestSessionTreeChangesRefresh,
  resetSessionTreeChanges,
  setSessionTreeChangesDebounceForTests,
  setSessionTreeChangesFetcher,
  subscribeSessionTreeChanges,
  useSessionTreeChangesStore,
  type SessionTreeChangesFetcher,
} from './useSessionTreeChangesStore'

const DEBOUNCE_MS = 5

const changes = (overrides: Partial<SessionTreeChanges> = {}): SessionTreeChanges => ({
  files: [],
  sessionCount: 0,
  hasUnattributedMutations: false,
  firstUserMessageID: null,
  rootSessionID: 'ses_root',
  ...overrides,
})

const file = (path: string, sessions = ['ses_root']) => ({ path, status: 'modified' as const, additions: 1, deletions: 0, sessions })

const wait = (ms: number) => new Promise<void>((resolve) => { setTimeout(resolve, ms) })

const begin = (fetcher: SessionTreeChangesFetcher) => {
  resetSessionTreeChanges()
  setSessionTreeChangesDebounceForTests(DEBOUNCE_MS)
  setSessionTreeChangesFetcher(fetcher)
}

const end = () => {
  resetSessionTreeChanges()
  setSessionTreeChangesFetcher(null)
  setSessionTreeChangesDebounceForTests(null)
}

const entryOf = (directory: string, root: string) => useSessionTreeChangesStore.getState().entries.get(getSessionTreeChangesKey(directory, root))

const otherPrincipal: AuthPrincipal = {
  id: 'c21-other-account',
  email: null,
  displayName: 'Other',
  role: 'admin',
  scope: 'local-admin',
  policy: {
    settingsPages: ['*'], settingsPermissions: {} as AuthPrincipal['policy']['settingsPermissions'],
    files: true, terminal: true, browser: true, createWorktrees: true, createBranches: true, manageProjects: true,
    manageUsers: true, manageGlobalSettings: true, manageGit: true, push: true, github: true,
  },
  assignments: [],
}

describe('session tree changes store characterization (C21)', () => {
  test('keys trim the directory, turn backslashes into slashes and keep a bare root as "/"', () => {
    const tail = (directory: string) => JSON.parse(getSessionTreeChangesKey(directory, 'ses_1')).slice(2)
    expect(tail('  /repo//  ')).toEqual(['/repo', 'ses_1'])
    expect(tail('C:\\repo\\')).toEqual(['C:/repo', 'ses_1'])
    expect(tail('/')).toEqual(['/', 'ses_1'])
    expect(tail('   ')).toEqual(['/', 'ses_1'])
  })

  test('an empty directory or root session makes every export a no-op', async () => {
    const calls: string[] = []
    begin((root) => { calls.push(root); return Promise.resolve(changes({ rootSessionID: root })) })
    await refreshSessionTreeChanges('', 'ses_root')
    await refreshSessionTreeChanges('/repo', '')
    requestSessionTreeChangesRefresh('', 'ses_root', { immediate: true })
    observeSessionTreeActivity('/repo', '', false)
    subscribeSessionTreeChanges('', 'ses_root')()
    clearSessionTreeChanges('', 'ses_root')
    clearDirectorySessionTreeChanges('')
    await wait(DEBOUNCE_MS * 3)
    expect(calls).toEqual([])
    expect(useSessionTreeChangesStore.getState().entries.size).toBe(0)
    end()
  })

  test('an immediate request reads at once and a plain one after the debounce', async () => {
    const calls: string[] = []
    begin((root) => { calls.push(root); return Promise.resolve(changes({ rootSessionID: root, revision: `r${calls.length}` })) })
    requestSessionTreeChangesRefresh('/repo', 'ses_root', { immediate: true })
    expect(calls).toEqual(['ses_root'])
    await wait(0)
    expect(entryOf('/repo', 'ses_root')?.revision).toBe('r1')
    requestSessionTreeChangesRefresh('/repo', 'ses_root')
    expect(calls).toHaveLength(1)
    await wait(DEBOUNCE_MS * 4)
    expect(calls).toHaveLength(2)
    expect(entryOf('/repo', 'ses_root')?.revision).toBe('r2')
    end()
  })

  test('a hint for a member session refreshes its tree, one for an unknown session does not', async () => {
    const calls: string[] = []
    begin((root) => { calls.push(root); return Promise.resolve(changes({ rootSessionID: root, coverage: 'complete' })) })
    const release = subscribeSessionTreeChanges('/repo', 'ses_root')
    await wait(0)
    observeSessionTreeMembers('/repo', 'ses_root', ['ses_child'])
    calls.length = 0
    sessionEvents.requestGitRefresh({ directory: '/repo', sessionChanges: true, sessionID: 'ses_stranger' })
    await wait(DEBOUNCE_MS * 4)
    expect(calls).toEqual([])
    sessionEvents.requestGitRefresh({ directory: '/repo/', sessionChanges: true, sessionID: 'ses_child' })
    await wait(DEBOUNCE_MS * 4)
    expect(calls).toEqual(['ses_root'])
    sessionEvents.requestGitRefresh({ directory: '/elsewhere' })
    await wait(DEBOUNCE_MS * 4)
    expect(calls).toEqual(['ses_root'])
    release()
    end()
  })

  test('a working to idle edge schedules a refresh, idle to idle and idle to working do not', async () => {
    const calls: string[] = []
    begin((root) => { calls.push(root); return Promise.resolve(changes({ rootSessionID: root })) })
    observeSessionTreeActivity('/repo', 'ses_root', false)
    observeSessionTreeActivity('/repo', 'ses_root', false)
    observeSessionTreeActivity('/repo', 'ses_root', true)
    await wait(DEBOUNCE_MS * 4)
    expect(calls).toEqual([])
    observeSessionTreeActivity('/repo', 'ses_root', false)
    await wait(DEBOUNCE_MS * 4)
    expect(calls).toEqual(['ses_root'])
    end()
  })

  test('a reset drops entries and cancels a pending refresh', async () => {
    const calls: string[] = []
    begin((root) => { calls.push(root); return Promise.resolve(changes({ rootSessionID: root, files: [file('a.ts')] })) })
    await refreshSessionTreeChanges('/repo', 'ses_root')
    expect(entryOf('/repo', 'ses_root')?.files.map((item) => item.path)).toEqual(['a.ts'])
    requestSessionTreeChangesRefresh('/repo', 'ses_root')
    resetSessionTreeChanges()
    await wait(DEBOUNCE_MS * 4)
    expect(calls).toHaveLength(1)
    expect(useSessionTreeChangesStore.getState().entries.size).toBe(0)
    end()
  })

  test('clearing a directory cancels a pending refresh that has no entry yet', async () => {
    const calls: string[] = []
    begin((root) => { calls.push(root); return Promise.resolve(changes({ rootSessionID: root })) })
    requestSessionTreeChangesRefresh('/repo', 'ses_a')
    requestSessionTreeChangesRefresh('/other', 'ses_b', { delayMs: DEBOUNCE_MS })
    clearDirectorySessionTreeChanges('/repo/')
    await wait(DEBOUNCE_MS * 4)
    expect(calls).toEqual(['ses_b'])
    end()
  })

  test('a second subscriber keeps the key live after the first releases, and a release runs once', async () => {
    const calls: string[] = []
    begin((root) => { calls.push(root); return Promise.resolve(changes({ rootSessionID: root, projectionState: 'missing' })) })
    const first = subscribeSessionTreeChanges('/repo', 'ses_root')
    await wait(0)
    const second = subscribeSessionTreeChanges('/repo', 'ses_root')
    expect(calls).toHaveLength(1)
    first()
    first()
    await wait(DEBOUNCE_MS * 2)
    expect(calls.length).toBeGreaterThan(1)
    second()
    const settled = calls.length
    await wait(DEBOUNCE_MS * 8)
    expect(calls).toHaveLength(settled)
    end()
  })

  test('a pending projection retries while subscribed and stops once settled', async () => {
    let answers = 0
    begin((root) => {
      answers += 1
      return Promise.resolve(changes({ rootSessionID: root, revision: `r${answers}`, reasons: answers < 3 ? ['capture_pending'] : [] }))
    })
    const release = subscribeSessionTreeChanges('/repo', 'ses_root')
    for (let round = 0; round < 40 && answers < 3; round += 1) await wait(DEBOUNCE_MS)
    await wait(DEBOUNCE_MS * 2)
    expect(answers).toBe(3)
    await wait(DEBOUNCE_MS * 6)
    expect(answers).toBe(3)
    expect(entryOf('/repo', 'ses_root')?.revision).toBe('r3')
    release()
    end()
  })

  test('a 503 restart error retries while subscribed and keeps the rows until a success', async () => {
    let answers = 0
    begin((root) => {
      answers += 1
      if (answers === 2) return Promise.reject(new ScopedRevertError('restart', { status: 503 }))
      return Promise.resolve(changes({ rootSessionID: root, revision: `r${answers}`, files: [file(`f${answers}.ts`)] }))
    })
    const release = subscribeSessionTreeChanges('/repo', 'ses_root')
    await wait(0)
    const rows = entryOf('/repo', 'ses_root')?.files
    await refreshSessionTreeChanges('/repo', 'ses_root')
    expect(entryOf('/repo', 'ses_root')?.files).toBe(rows)
    expect(entryOf('/repo', 'ses_root')?.error).toBeNull()
    for (let round = 0; round < 40 && answers < 3; round += 1) await wait(DEBOUNCE_MS)
    await wait(DEBOUNCE_MS)
    expect(entryOf('/repo', 'ses_root')?.revision).toBe('r3')
    release()
    end()
  })

  test('an error without a subscriber is stored with its message, a thrown string too', async () => {
    let answers = 0
    begin(() => {
      answers += 1
      return Promise.reject(answers === 1 ? new ScopedRevertError('restart', { status: 503 }) : 'plain failure')
    })
    await refreshSessionTreeChanges('/repo', 'ses_root')
    expect(entryOf('/repo', 'ses_root')?.error).toBe('restart')
    await refreshSessionTreeChanges('/repo', 'ses_root')
    expect(entryOf('/repo', 'ses_root')?.error).toBe('plain failure')
    expect(entryOf('/repo', 'ses_root')?.loading).toBe(false)
    end()
  })

  test('unchanged files keep the previous array, changed ones replace it', async () => {
    let answers = 0
    begin((root) => {
      answers += 1
      return Promise.resolve(changes({ rootSessionID: root, files: answers < 3 ? [file('a.ts')] : [file('a.ts', ['ses_root', 'ses_child'])] }))
    })
    await refreshSessionTreeChanges('/repo', 'ses_root')
    const first = entryOf('/repo', 'ses_root')?.files
    await refreshSessionTreeChanges('/repo', 'ses_root')
    expect(entryOf('/repo', 'ses_root')?.files).toBe(first)
    await refreshSessionTreeChanges('/repo', 'ses_root')
    expect(entryOf('/repo', 'ses_root')?.files).not.toBe(first)
    end()
  })

  test('the store keeps at most 128 entries, dropping the oldest first', async () => {
    begin((root) => Promise.resolve(changes({ rootSessionID: root })))
    for (let index = 0; index < 130; index += 1) await refreshSessionTreeChanges('/repo', `ses_${index}`)
    const keys = [...useSessionTreeChangesStore.getState().entries.keys()].map((key) => JSON.parse(key)[3])
    expect(keys).toHaveLength(128)
    expect(keys[0]).toBe('ses_2')
    expect(keys[127]).toBe('ses_129')
    end()
  })

  test('changing the account drops every entry and a read answered after it writes nothing', async () => {
    let finish!: (value: SessionTreeChanges) => void
    begin(() => new Promise<SessionTreeChanges>((resolve) => { finish = resolve }))
    const read = refreshSessionTreeChanges('/repo', 'ses_root')
    expect(entryOf('/repo', 'ses_root')?.loading).toBe(true)
    try {
      setAuthPrincipal(otherPrincipal)
      expect(useSessionTreeChangesStore.getState().entries.size).toBe(0)
      finish(changes({ files: [file('private.ts')] }))
      await read
      expect(useSessionTreeChangesStore.getState().entries.size).toBe(0)
    } finally {
      setAuthPrincipal(null)
    }
    end()
  })
})
