// Characterization tests of the directory store (C22, decision CD5): they pin
// today's behaviour for what the store's own test (three cases of the home
// fallback, reset by a beforeEach hook) leaves out: path resolution,
// history moves, recovery of a missing directory, the home refresh and its
// fallbacks, the home synchronisation, and the managed-account guard on the
// settings write. Each test resets the store in its own body (no hooks): the
// reset synchronises the home (which also sets the module's cached home) and
// seeds the rows through setState. The home answers are set per test.
import { describe, expect, mock, spyOn, test } from 'bun:test'

import { setAuthPrincipal, type AuthPrincipal } from '@/lib/authSession'
import { opencodeClient } from '@/lib/opencode/client'

const HOME = '/Users/char'
const directoriesSet: string[] = []
const settingsUpdates: Array<Record<string, string>> = []
const invalidated: Array<string | null | undefined> = []
const homeAnswers: {
  filesystem: () => Promise<string | null>
  system: () => Promise<{ homeDirectory: string }>
  desktop: () => Promise<string | null>
} = {
  filesystem: async () => HOME,
  system: async () => ({ homeDirectory: HOME }),
  desktop: async () => null,
}
let invalidateFails = false

const actualDesktopModule = await import('@/lib/desktop')
mock.module('@/lib/desktop', () => ({
  ...actualDesktopModule,
  getDesktopHomeDirectory: () => homeAnswers.desktop(),
}))
const actualPersistenceModule = await import('@/lib/persistence')
mock.module('@/lib/persistence', () => ({
  ...actualPersistenceModule,
  updateDesktopSettings: async (changes: Record<string, string>) => { settingsUpdates.push(changes) },
}))
mock.module('@/stores/useFileSearchStore', () => ({
  useFileSearchStore: {
    getState: () => ({
      invalidateDirectory: (scope?: string | null) => {
        if (invalidateFails) throw new Error('search cache unavailable')
        invalidated.push(scope)
      },
    }),
  },
}))

// The client's three members the store uses answer as the test sets them; spies, set before the store loads, so its
// load-time setDirectory goes through them too.
spyOn(opencodeClient, 'setDirectory').mockImplementation((directory: string | undefined) => { directoriesSet.push(String(directory)) })
spyOn(opencodeClient, 'getFilesystemHome').mockImplementation(() => homeAnswers.filesystem())
spyOn(opencodeClient, 'getSystemInfo').mockImplementation(() => homeAnswers.system())
const { getSafeStorage } = await import('./utils/safeStorage')
const { useDirectoryStore } = await import('./useDirectoryStore')
const storage = getSafeStorage()

const managedDeveloper: AuthPrincipal = {
  id: 'c22-managed-developer',
  email: null,
  displayName: 'Developer',
  role: 'developer',
  scope: 'managed',
  policy: {
    settingsPages: [], settingsPermissions: {} as AuthPrincipal['policy']['settingsPermissions'],
    files: true, terminal: true, browser: true, createWorktrees: true, createBranches: true, manageProjects: false,
    manageUsers: false, manageGlobalSettings: false, manageGit: true, push: true, github: true,
  },
  assignments: [],
}

/** The store at `current` with `history`, the home known and ready, nothing stored, every log empty. */
const reset = (current = HOME, history: string[] = [current], index = history.length - 1) => {
  homeAnswers.filesystem = async () => HOME
  homeAnswers.system = async () => ({ homeDirectory: HOME })
  homeAnswers.desktop = async () => null
  invalidateFails = false
  setAuthPrincipal(null)
  storage.removeItem('lastDirectory')
  useDirectoryStore.getState().synchronizeHomeDirectory(HOME)
  useDirectoryStore.setState({
    currentDirectory: current,
    directoryHistory: history,
    historyIndex: index,
    homeDirectory: HOME,
    hasPersistedDirectory: false,
    isHomeReady: true,
    isSwitchingDirectory: false,
  })
  directoriesSet.length = 0
  settingsUpdates.length = 0
  invalidated.length = 0
}

/** The test's client members back to the real ones (the spies stay, answering as the test sets them). */
const end = () => {
  setAuthPrincipal(null)
}

const state = () => {
  const { currentDirectory, directoryHistory, historyIndex, homeDirectory, hasPersistedDirectory, isHomeReady } = useDirectoryStore.getState()
  return { currentDirectory, directoryHistory, historyIndex, homeDirectory, hasPersistedDirectory, isHomeReady }
}

describe('directory store characterization (C22)', () => {
  test('setDirectory expands a leading ~ with the home and keeps every other path as given, trimmed', () => {
    reset()
    useDirectoryStore.getState().setDirectory('  ~/projects/app  ')
    expect(state().currentDirectory).toBe(`${HOME}/projects/app`)
    useDirectoryStore.getState().setDirectory('~')
    expect(state().currentDirectory).toBe(HOME)
    useDirectoryStore.getState().setDirectory('~other/x')
    expect(state().currentDirectory).toBe('~other/x')
    useDirectoryStore.getState().setDirectory('~\\work')
    expect(state().currentDirectory).toBe(`${HOME}/work`)
    expect(directoriesSet).toEqual([`${HOME}/projects/app`, HOME, '~other/x', `${HOME}/work`])
    end()
  })

  test('setDirectory turns backslashes into slashes, upper-cases a drive letter and drops trailing slashes but a bare root', () => {
    reset()
    useDirectoryStore.getState().setDirectory('c:\\work\\repo\\\\')
    expect(state().currentDirectory).toBe('C:/work/repo')
    useDirectoryStore.getState().setDirectory('/srv//')
    expect(state().currentDirectory).toBe('/srv')
    useDirectoryStore.getState().setDirectory('/')
    expect(state().currentDirectory).toBe('/')
    end()
  })

  test('setDirectory accepts an empty path and stores it', () => {
    reset()
    useDirectoryStore.getState().setDirectory('   ')
    expect(state().currentDirectory).toBe('')
    expect(storage.getItem('lastDirectory')).toBe('')
    expect(settingsUpdates).toEqual([{ lastDirectory: '' }])
    end()
  })

  test('setDirectory drops the forward history, stores the directory and writes the settings', () => {
    reset('/b', ['/a', '/b', '/c'], 1)
    useDirectoryStore.getState().setDirectory('/d')
    expect(state()).toEqual({ currentDirectory: '/d', directoryHistory: ['/a', '/b', '/d'], historyIndex: 2, homeDirectory: HOME, hasPersistedDirectory: true, isHomeReady: true })
    expect(storage.getItem('lastDirectory')).toBe('/d')
    expect(settingsUpdates).toEqual([{ lastDirectory: '/d' }])
    expect(invalidated).toEqual([undefined])
    end()
  })

  test('setDirectory to the current directory still adds a history entry', () => {
    reset('/a', ['/a'])
    useDirectoryStore.getState().setDirectory('/a')
    expect(state().directoryHistory).toEqual(['/a', '/a'])
    end()
  })

  test('a managed account that is no admin never writes the settings; the storage is still written', () => {
    reset()
    setAuthPrincipal(managedDeveloper)
    useDirectoryStore.getState().setDirectory('/managed/repo')
    expect(storage.getItem('lastDirectory')).toBe('/managed/repo')
    expect(settingsUpdates).toEqual([])
    setAuthPrincipal({ ...managedDeveloper, role: 'admin' })
    useDirectoryStore.getState().setDirectory('/managed/other')
    expect(settingsUpdates).toEqual([{ lastDirectory: '/managed/other' }])
    setAuthPrincipal(null)
    end()
  })

  test('a failing search cache invalidation is swallowed and the move still happens', () => {
    reset()
    invalidateFails = true
    useDirectoryStore.getState().setDirectory('/after-failure')
    expect(state().currentDirectory).toBe('/after-failure')
    expect(directoriesSet).toEqual(['/after-failure'])
    invalidateFails = false
    end()
  })

  test('goBack and goForward move through the history and stop at either end', () => {
    reset('/b', ['/a', '/b', '/c'], 1)
    useDirectoryStore.getState().goBack()
    expect(state()).toMatchObject({ currentDirectory: '/a', historyIndex: 0, hasPersistedDirectory: true })
    useDirectoryStore.getState().goBack()
    expect(state().historyIndex).toBe(0)
    useDirectoryStore.getState().goForward()
    useDirectoryStore.getState().goForward()
    expect(state()).toMatchObject({ currentDirectory: '/c', historyIndex: 2 })
    useDirectoryStore.getState().goForward()
    expect(state().historyIndex).toBe(2)
    expect(directoriesSet).toEqual(['/a', '/b', '/c'])
    expect(settingsUpdates).toEqual([{ lastDirectory: '/a' }, { lastDirectory: '/b' }, { lastDirectory: '/c' }])
    expect(storage.getItem('lastDirectory')).toBe('/c')
    end()
  })

  test('goToParent climbs one level, reaches the root and stops at the home or the root', () => {
    reset('/srv/app/src')
    useDirectoryStore.getState().goToParent()
    expect(state().currentDirectory).toBe('/srv/app')
    useDirectoryStore.getState().goToParent()
    useDirectoryStore.getState().goToParent()
    expect(state().currentDirectory).toBe('/')
    useDirectoryStore.getState().goToParent()
    expect(state().directoryHistory).toEqual(['/srv/app/src', '/srv/app', '/srv', '/'])
    reset(HOME)
    useDirectoryStore.getState().goToParent()
    expect(state().directoryHistory).toEqual([HOME])
    end()
  })

  test('goToParent of a path with no slash goes to the cached home; one with a trailing slash drops it first', () => {
    reset('relative')
    useDirectoryStore.getState().goToParent()
    expect(state().currentDirectory).toBe(HOME)
    reset('/srv/app/')
    useDirectoryStore.getState().goToParent()
    expect(state().currentDirectory).toBe('/srv')
    end()
  })

  test('recoverMissingDirectory moves off the current directory only when it is the missing one', () => {
    reset('/gone', ['/a', '/gone', '/b', '/gone'], 3)
    expect(useDirectoryStore.getState().recoverMissingDirectory('/elsewhere', '/a')).toBe(false)
    expect(directoriesSet).toEqual([])
    expect(useDirectoryStore.getState().recoverMissingDirectory('/gone/', '~/fallback')).toBe(true)
    expect(state()).toEqual({ currentDirectory: `${HOME}/fallback`, directoryHistory: ['/a', '/b', `${HOME}/fallback`], historyIndex: 2, homeDirectory: HOME, hasPersistedDirectory: true, isHomeReady: true })
    expect(invalidated).toEqual(['/gone', `${HOME}/fallback`])
    expect(storage.getItem('lastDirectory')).toBe(`${HOME}/fallback`)
    expect(settingsUpdates).toEqual([{ lastDirectory: `${HOME}/fallback` }])
    end()
  })

  test('recoverMissingDirectory refuses an empty missing or fallback path', () => {
    reset('/gone')
    expect(useDirectoryStore.getState().recoverMissingDirectory('', '/a')).toBe(false)
    expect(useDirectoryStore.getState().recoverMissingDirectory('/gone', '  ')).toBe(false)
    expect(state().currentDirectory).toBe('/gone')
    end()
  })

  test('goHome keeps the history when the home is already current and forgets the stored directory', async () => {
    reset(HOME, ['/a', HOME], 1)
    storage.setItem('lastDirectory', HOME)
    await useDirectoryStore.getState().goHome()
    expect(state()).toEqual({ currentDirectory: HOME, directoryHistory: ['/a', HOME], historyIndex: 1, homeDirectory: HOME, hasPersistedDirectory: false, isHomeReady: true })
    expect(storage.getItem('lastDirectory')).toBeNull()
    expect(settingsUpdates).toEqual([{ lastDirectory: '' }])
    end()
  })

  test('refreshHomeDirectory takes the filesystem home without its trailing slash and synchronises the store', async () => {
    reset('/', ['/'])
    homeAnswers.filesystem = async () => '/Users/fresh/'
    await useDirectoryStore.getState().refreshHomeDirectory()
    expect(state()).toEqual({ currentDirectory: '/Users/fresh', directoryHistory: ['/Users/fresh'], historyIndex: 0, homeDirectory: '/Users/fresh', hasPersistedDirectory: false, isHomeReady: true })
    expect(settingsUpdates).toEqual([{ homeDirectory: '/Users/fresh' }, { homeDirectory: '/Users/fresh' }])
    expect(storage.getItem('lastDirectory')).toBeNull()
    end()
  })

  test('refreshHomeDirectory skips a root or empty answer and a failing source, warning for the failure', async () => {
    reset('/work', ['/work'])
    homeAnswers.filesystem = async () => '/'
    homeAnswers.system = async () => { throw new Error('system info unavailable') }
    homeAnswers.desktop = async () => 'D:\\Users\\desk\\'
    await useDirectoryStore.getState().refreshHomeDirectory()
    expect(state()).toMatchObject({ currentDirectory: '/work', homeDirectory: 'D:/Users/desk', isHomeReady: true })
    expect(settingsUpdates).toEqual([{ homeDirectory: 'D:/Users/desk' }, { homeDirectory: 'D:/Users/desk' }])
    end()
  })

  test('synchronizeHomeDirectory with the same home only marks it ready', () => {
    reset('/work', ['/work'])
    useDirectoryStore.setState({ isHomeReady: false })
    useDirectoryStore.getState().synchronizeHomeDirectory(HOME)
    expect(state()).toMatchObject({ currentDirectory: '/work', isHomeReady: true })
    expect(settingsUpdates).toEqual([])
    end()
  })

  test('synchronizeHomeDirectory expands ~ entries with the new home and stores the current directory it rewrote', () => {
    reset('~/repo', ['/a', '~/repo'], 1)
    storage.setItem('lastDirectory', '~/repo')
    useDirectoryStore.getState().synchronizeHomeDirectory('/Users/next')
    expect(state()).toEqual({ currentDirectory: '/Users/next/repo', directoryHistory: ['/a', '/Users/next/repo'], historyIndex: 1, homeDirectory: '/Users/next', hasPersistedDirectory: true, isHomeReady: true })
    expect(directoriesSet).toEqual(['/Users/next/repo'])
    expect(storage.getItem('lastDirectory')).toBe('/Users/next/repo')
    expect(settingsUpdates).toEqual([{ lastDirectory: '/Users/next/repo' }, { homeDirectory: '/Users/next' }])
    end()
  })

  test('synchronizeHomeDirectory to the root marks the home not ready and moves nothing', () => {
    reset('/', ['/'])
    useDirectoryStore.setState({ homeDirectory: '/old' })
    useDirectoryStore.getState().synchronizeHomeDirectory('/')
    expect(state()).toEqual({ currentDirectory: '/', directoryHistory: ['/'], historyIndex: 0, homeDirectory: '/', hasPersistedDirectory: false, isHomeReady: false })
    expect(directoriesSet).toEqual([])
    expect(settingsUpdates).toEqual([{ homeDirectory: '/' }])
    end()
  })
})
