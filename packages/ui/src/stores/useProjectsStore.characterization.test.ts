// Characterization tests of the projects store (C25, decision CD5): they pin
// today's behaviour for what the store's own test (the managed projection,
// the alphabetical sort, the integrate temp paths) leaves out: path
// validation, adding, removing, activating, renaming and reordering projects,
// the metadata edits with the managed guard and the managed rollback, the
// three icon flows over the global fetch, the managed assignment sync, and the
// settings sync with its sanitisation, its label migration and its race guard.
// Each test resets the store in its own body (no hooks): the reset puts the
// local administrator back, seeds the rows through setState and empties every
// log. The settings sync sorts only the first time the module runs it, so the
// tests hand it lists already in order, or check the order of a later sync.
import { describe, expect, mock, spyOn, test } from 'bun:test'

import { setAuthPrincipal, type AuthAssignment, type AuthPrincipal } from '@/lib/authSession'
import type { ProjectEntry } from '@/lib/api/types'
import type { DesktopSettings } from '@/lib/desktop'
import { opencodeClient } from '@/lib/opencode/client'

const settingsUpdates: Array<Record<string, unknown>> = []
const managedUpdates: Array<{ id: string; patch: Record<string, unknown> }> = []
let managedAnswer: () => Promise<void> = async () => {}
const directoriesSet: string[] = []
const directoryMoves: unknown[][] = []
const toasts: unknown[][] = []
const drafts: string[] = []
const fetches: Array<{ url: string; method: unknown; body: unknown }> = []
let fetchAnswer: () => Promise<{ ok: boolean; json: () => Promise<unknown> }> = async () => ({ ok: true, json: async () => ({}) })

const actualPersistenceModule = await import('@/lib/persistence')
mock.module('@/lib/persistence', () => ({
  ...actualPersistenceModule,
  updateDesktopSettings: async (changes: Record<string, unknown>) => { settingsUpdates.push(changes) },
}))
mock.module('@/lib/managedProjectsApi', () => ({
  updateManagedProject: (id: string, patch: Record<string, unknown>) => {
    managedUpdates.push({ id, patch })
    return managedAnswer()
  },
}))
// The directory store is a stub: its home is what the test sets, and its two moves are logged.
const directory = {
  homeDirectory: '/Users/c25-directory',
  setDirectory: (path: string, options?: unknown) => { directoryMoves.push(['setDirectory', path, options]) },
  goHome: async () => { directoryMoves.push(['goHome']) },
}
mock.module('@/stores/useDirectoryStore', () => ({ useDirectoryStore: { getState: () => directory } }))
spyOn(opencodeClient, 'setDirectory').mockImplementation((directory: string | undefined) => { directoriesSet.push(String(directory)) })

const {
  isIntegrateTempProjectPath,
  normalizeGeneratedProjectLabels,
  projectManagedAssignments,
  sortProjectsAlphabetically,
  useProjectsStore,
} = await import('./useProjectsStore')
const { toast } = await import('@/components/ui')
spyOn(toast, 'error').mockImplementation(((...args: unknown[]) => { toasts.push(args); return 0 }) as typeof toast.error)
const { useSessionUIStore } = await import('@/sync/session-ui-store')
const { getSafeStorage } = await import('./utils/safeStorage')
const storage = getSafeStorage()

globalThis.fetch = mock(async (input: RequestInfo | URL, init?: RequestInit) => {
  fetches.push({ url: String(input), method: init?.method, body: typeof init?.body === 'string' ? JSON.parse(init.body) : init?.body })
  return fetchAnswer()
}) as unknown as typeof fetch

const policy = {
  settingsPages: [], settingsPermissions: {} as AuthPrincipal['policy']['settingsPermissions'],
  files: true, terminal: true, browser: true, createWorktrees: true, createBranches: true, manageProjects: false,
  manageUsers: false, manageGlobalSettings: false, manageGit: true, push: true, github: true,
}

const principal = (role: AuthPrincipal['role'], assignments: AuthAssignment[] = []): AuthPrincipal => ({
  id: `c25-${role}`,
  email: null,
  displayName: role,
  role,
  scope: 'managed',
  policy,
  assignments,
})

const assignment = (overrides: Partial<AuthAssignment> & Pick<AuthAssignment, 'projectId' | 'publicDirectory'>): AuthAssignment => ({
  label: '',
  branchName: '',
  githubAccountId: null,
  isDefault: false,
  ...overrides,
})

const project = (id: string, path: string, extra: Partial<ProjectEntry> = {}): ProjectEntry => ({ id, path, ...extra })

/** The local administrator, `projects` with `active`, nothing stored, every log empty, every answer a success. */
const reset = (projects: ProjectEntry[] = [], active: string | null = null) => {
  setAuthPrincipal(null)
  storage.removeItem('homeDirectory')
  useProjectsStore.setState({ projects, activeProjectId: active })
  settingsUpdates.length = 0
  managedUpdates.length = 0
  managedAnswer = async () => {}
  directoriesSet.length = 0
  directoryMoves.length = 0
  toasts.length = 0
  drafts.length = 0
  fetches.length = 0
  fetchAnswer = async () => ({ ok: true, json: async () => ({}) })
}

const answer = (ok: boolean, payload: unknown | (() => Promise<unknown>)) => {
  fetchAnswer = async () => ({ ok, json: typeof payload === 'function' ? payload as () => Promise<unknown> : async () => payload })
}

const settle = () => new Promise<void>((resolve) => setTimeout(resolve, 0))

const ids = () => useProjectsStore.getState().projects.map((entry) => entry.id)
const stored = () => JSON.parse(storage.getItem('projects') ?? 'null') as ProjectEntry[] | null

describe('projects store characterization (C25)', () => {
  test('validateProjectPath refuses a blank or non-string path and normalizes the rest', () => {
    reset()
    const { validateProjectPath } = useProjectsStore.getState()
    expect(validateProjectPath('   ')).toEqual({ ok: false, reason: 'Provide a directory path.' })
    expect(validateProjectPath(42 as unknown as string)).toEqual({ ok: false, reason: 'Provide a directory path.' })
    expect(validateProjectPath(' C:\\work\\repo\\\\ ')).toEqual({ ok: true, normalizedPath: 'C:/work/repo' })
    expect(validateProjectPath('/')).toEqual({ ok: true, normalizedPath: '/' })
    expect(validateProjectPath('//')).toEqual({ ok: false, reason: 'Directory path cannot be empty.' })
  })

  test('validateProjectPath expands a leading ~ with the directory store home when none is stored', () => {
    reset()
    expect(useProjectsStore.getState().validateProjectPath(' ~/repo ')).toEqual({ ok: true, normalizedPath: '/Users/c25-directory/repo' })
  })

  test('validateProjectPath expands a leading ~ with the stored home, and leaves ~user alone', () => {
    reset()
    storage.setItem('homeDirectory', '/Users/c25')
    const { validateProjectPath } = useProjectsStore.getState()
    expect(validateProjectPath('~')).toEqual({ ok: true, normalizedPath: '/Users/c25' })
    expect(validateProjectPath('~/work/app/')).toEqual({ ok: true, normalizedPath: '/Users/c25/work/app' })
    expect(validateProjectPath('~\\work')).toEqual({ ok: true, normalizedPath: '/Users/c25/work' })
    expect(validateProjectPath('~other/x')).toEqual({ ok: true, normalizedPath: '~other/x' })
  })

  test('addProject adds a project with its exact basename, the least used colour and the clock, and activates it', async () => {
    reset([
      project('a', '/work/a', { color: 'keyword' }),
      project('b', '/work/b', { color: 'string' }),
      project('c', '/work/c', { color: 'number' }),
      project('d', '/work/d', { color: 'type' }),
      project('e', '/work/e', { color: 'constant' }),
      project('f', '/work/f', { color: 'comment' }),
      project('g', '/work/g', { color: 'error' }),
      project('h', '/work/h', { color: 'primary' }),
      project('x', '/work/x', { color: 'not-a-colour' }),
    ], 'a')
    const before = Date.now()
    const entry = useProjectsStore.getState().addProject('  /work/my_API-v2/  ')
    expect(entry?.path).toBe('/work/my_API-v2')
    expect(entry?.label).toBe('my_API-v2')
    expect(entry?.color).toBe('success')
    expect(entry?.id).toBe('path_L3dvcmsvbXlfQVBJLXYy')
    expect(entry?.addedAt ?? Number.NaN).toBeGreaterThan(before - 1)
    const state = useProjectsStore.getState()
    expect(state.activeProjectId).toBe(entry?.id ?? null)
    expect(state.projects.at(-1)?.lastOpenedAt ?? Number.NaN).toBeGreaterThan((entry?.addedAt ?? Number.NaN) - 1)
    expect(directoriesSet).toEqual(['/work/my_API-v2'])
    expect(directoryMoves).toEqual([['setDirectory', '/work/my_API-v2', { showOverlay: false }]])
    expect(settingsUpdates).toHaveLength(1)
    expect(fetches).toEqual([{ url: '/api/projects/path_L3dvcmsvbXlfQVBJLXYy/icon/discover', method: 'POST', body: { force: false } }])
    await settle()
  })

  test('addProject takes a trimmed label, and a path already listed activates that project', async () => {
    reset([project('a', '/work/a', { label: 'A' }), project('b', '/work/b', { label: 'B' })], 'a')
    expect(useProjectsStore.getState().addProject('/work/b/')).toEqual(project('b', '/work/b', { label: 'B' }))
    expect(useProjectsStore.getState().activeProjectId).toBe('b')
    const entry = useProjectsStore.getState().addProject('/work/ünï code', { label: '  Custom  ' })
    expect(entry?.label).toBe('Custom')
    expect(entry?.id).toBe('path_L3dvcmsvw7xuw68gY29kZQ')
    expect(useProjectsStore.getState().addProject('   ')).toBeNull()
    expect(ids()).toEqual(['a', 'b', 'path_L3dvcmsvw7xuw68gY29kZQ'])
    await settle()
  })

  test('removeProject drops the project and its worktrees, and moves to the first project when it was active', () => {
    reset([project('a', '/work/a'), project('b', '/work/b\\'), project('c', '/work/c')], 'b')
    useProjectsStore.getState().removeProject('b')
    expect(ids()).toEqual(['a', 'c'])
    expect(useProjectsStore.getState().activeProjectId).toBe('a')
    expect(directoriesSet).toEqual(['/work/a'])
    expect(directoryMoves).toEqual([['setDirectory', '/work/a', { showOverlay: false }]])
    expect(settingsUpdates).toEqual([{ projects: [project('a', '/work/a'), project('c', '/work/c')], activeProjectId: 'a' }])
    expect(storage.getItem('activeProjectId')).toBe('a')
  })

  test('removeProject keeps another active project, and removing the last one goes home', async () => {
    reset([project('a', '/work/a'), project('b', '/work/b')], 'a')
    useProjectsStore.getState().removeProject('b')
    expect(useProjectsStore.getState().activeProjectId).toBe('a')
    useProjectsStore.getState().removeProject('a')
    await settle()
    useProjectsStore.getState().removeProject('missing')
    expect(useProjectsStore.getState().projects).toEqual([])
    expect(useProjectsStore.getState().activeProjectId).toBeNull()
    expect(storage.getItem('activeProjectId')).toBeNull()
    expect(directoryMoves).toEqual([
      ['setDirectory', '/work/a', { showOverlay: false }],
      ['goHome'],
      ['goHome'],
    ])
    expect(settingsUpdates.at(-1)).toEqual({ projects: [], activeProjectId: undefined })
  })

  test('setActiveProject stamps the project, stores it and moves the directory; the active or an unknown id is a no-op', () => {
    reset([project('a', '/work/a'), project('b', '/work/b')], 'a')
    useProjectsStore.getState().setActiveProject('a')
    useProjectsStore.getState().setActiveProject('missing')
    expect(settingsUpdates).toEqual([])
    const before = Date.now()
    useProjectsStore.getState().setActiveProject('b')
    const state = useProjectsStore.getState()
    expect(state.activeProjectId).toBe('b')
    expect(state.projects[1]?.lastOpenedAt ?? Number.NaN).toBeGreaterThan(before - 1)
    expect(state.projects[0]).toEqual(project('a', '/work/a'))
    expect(directoriesSet).toEqual(['/work/b'])
    expect(stored()?.map((entry) => entry.id)).toEqual(['a', 'b'])
    expect(storage.getItem('activeProjectId')).toBe('b')
  })

  test('setActiveProjectIdOnly stamps and stores the project without moving the directory', () => {
    reset([project('a', '/work/a'), project('b', '/work/b')], 'a')
    useProjectsStore.getState().setActiveProjectIdOnly('a')
    useProjectsStore.getState().setActiveProjectIdOnly('missing')
    useProjectsStore.getState().setActiveProjectIdOnly('b')
    expect(useProjectsStore.getState().activeProjectId).toBe('b')
    expect(typeof useProjectsStore.getState().projects[1]?.lastOpenedAt).toBe('number')
    expect(directoriesSet).toEqual([])
    expect(directoryMoves).toEqual([])
    expect(settingsUpdates).toHaveLength(1)
  })

  test('a managed developer with no admin role writes no desktop settings', () => {
    reset([project('a', '/work/a'), project('b', '/work/b')], 'a')
    setAuthPrincipal(principal('developer'))
    useProjectsStore.getState().setActiveProjectIdOnly('b')
    useProjectsStore.getState().reorderProjects(0, 1)
    expect(settingsUpdates).toEqual([])
    expect(stored()?.map((entry) => entry.id)).toEqual(['b', 'a'])
    setAuthPrincipal(null)
  })

  test('renameProject trims the label and ignores a blank one', () => {
    reset([project('a', '/work/a', { label: 'Old' })], 'a')
    useProjectsStore.getState().renameProject('a', '   ')
    expect(settingsUpdates).toEqual([])
    useProjectsStore.getState().renameProject('a', '  New name ')
    expect(useProjectsStore.getState().projects[0]?.label).toBe('New name')
    expect(settingsUpdates).toEqual([{ projects: [project('a', '/work/a', { label: 'New name' })], activeProjectId: 'a' }])
  })

  test('updateProjectMeta sets the icon and colour, lower-cases a hex background and drops any other, and keeps a blank label', () => {
    reset([project('a', '/work/a', { label: 'A' }), project('b', '/work/b')], 'b')
    const { updateProjectMeta } = useProjectsStore.getState()
    updateProjectMeta('a', { label: '  ', icon: 'rocket', color: null, iconBackground: ' #ABCDEF ' })
    expect(useProjectsStore.getState().projects[0]).toEqual(project('a', '/work/a', { label: 'A', icon: 'rocket', color: null, iconBackground: '#abcdef' }))
    updateProjectMeta('a', { iconBackground: '#12' })
    expect(useProjectsStore.getState().projects[0]?.iconBackground).toBeNull()
    updateProjectMeta('a', { iconBackground: '#a1B' })
    expect(useProjectsStore.getState().projects[0]?.iconBackground).toBe('#a1b')
    updateProjectMeta('missing', { label: 'x' })
    expect(settingsUpdates).toHaveLength(3)
    expect(managedUpdates).toEqual([])
  })

  test('updateProjectMeta refuses a managed developer with the admin-only toast', () => {
    reset([project('a', '/work/a', { label: 'A' })], 'a')
    setAuthPrincipal(principal('developer'))
    useProjectsStore.getState().updateProjectMeta('a', { label: 'B' })
    useProjectsStore.getState().renameProject('a', 'C')
    expect(useProjectsStore.getState().projects[0]?.label).toBe('A')
    expect(toasts).toEqual([['Only Administrators Can Edit Project Details'], ['Only Administrators Can Edit Project Details']])
    setAuthPrincipal(null)
  })

  test('a managed admin edit caches the change and sends the patch to the managed projects API', async () => {
    reset([project('a', '/work/a', { label: 'A', color: 'keyword' })], 'a')
    setAuthPrincipal(principal('admin'))
    useProjectsStore.getState().updateProjectMeta('a', { label: ' B ', color: 'string' })
    await settle()
    expect(useProjectsStore.getState().projects[0]).toEqual(project('a', '/work/a', { label: 'B', color: 'string' }))
    expect(managedUpdates).toEqual([{ id: 'a', patch: { label: ' B ', color: 'string' } }])
    expect(settingsUpdates).toEqual([])
    expect(stored()?.[0]?.label).toBe('B')
    expect(toasts).toEqual([])
    setAuthPrincipal(null)
  })

  test('a rejected managed edit rolls back only the edited fields and shows the failure', async () => {
    reset([project('a', '/work/a', { label: 'A', icon: 'code', iconBackground: '#000000' }), project('b', '/work/b')], 'a')
    setAuthPrincipal(principal('admin'))
    managedAnswer = async () => { throw new Error('denied by policy') }
    useProjectsStore.getState().updateProjectMeta('a', { label: 'B', iconBackground: '#FFFFFF' })
    expect(useProjectsStore.getState().projects[0]?.iconBackground).toBe('#ffffff')
    await settle()
    expect(useProjectsStore.getState().projects[0]).toEqual(project('a', '/work/a', { label: 'A', icon: 'code', iconBackground: '#000000' }))
    expect(stored()?.[0]?.label).toBe('A')
    expect(toasts).toEqual([['Failed to Save Project Details', { description: 'denied by policy' }]])
    setAuthPrincipal(null)
  })

  test('a managed edit rejected with no Error shows its text', async () => {
    reset([project('a', '/work/a', { color: 'keyword' })], 'a')
    setAuthPrincipal(principal('admin'))
    managedAnswer = () => Promise.reject('offline')
    useProjectsStore.getState().updateProjectMeta('a', { color: 'error' })
    await settle()
    expect(useProjectsStore.getState().projects[0]?.color).toBe('keyword')
    expect(toasts).toEqual([['Failed to Save Project Details', { description: 'offline' }]])
    setAuthPrincipal(null)
  })

  test('reorderProjects moves one project and ignores an index out of range or no move', () => {
    reset([project('a', '/a'), project('b', '/b'), project('c', '/c')], 'a')
    const { reorderProjects } = useProjectsStore.getState()
    reorderProjects(-1, 0)
    reorderProjects(0, 3)
    reorderProjects(1, 1)
    expect(settingsUpdates).toEqual([])
    reorderProjects(0, 2)
    expect(ids()).toEqual(['b', 'c', 'a'])
    reorderProjects(2, 0)
    expect(ids()).toEqual(['a', 'b', 'c'])
    expect(settingsUpdates).toHaveLength(2)
  })

  test('getActiveProject answers the active project, or null', () => {
    reset([project('a', '/a'), project('b', '/b')], 'b')
    expect(useProjectsStore.getState().getActiveProject()).toEqual(project('b', '/b'))
    reset([project('a', '/a')], 'gone')
    expect(useProjectsStore.getState().getActiveProject()).toBeNull()
    reset([project('a', '/a')], null)
    expect(useProjectsStore.getState().getActiveProject()).toBeNull()
  })

  test('uploadProjectIcon refuses a managed developer, an unknown type, an empty file and a file over 5 MB', async () => {
    reset([project('a', '/a')], 'a')
    const { uploadProjectIcon } = useProjectsStore.getState()
    const file = (name: string, type: string, size: number) => ({ name, type, size }) as unknown as File
    expect(await uploadProjectIcon('a', file('icon.gif', 'image/gif', 10))).toEqual({ ok: false, error: 'Only PNG, JPEG, and SVG are supported' })
    expect(await uploadProjectIcon('a', file('icon.PNG', '', 0))).toEqual({ ok: false, error: 'Icon file is empty' })
    expect(await uploadProjectIcon('a', file('icon.jpeg', '', Number.NaN))).toEqual({ ok: false, error: 'Icon file is empty' })
    expect(await uploadProjectIcon('a', file('x', ' IMAGE/SVG+XML ', 5 * 1024 * 1024 + 1))).toEqual({ ok: false, error: 'Icon exceeds size limit (5 MB)' })
    setAuthPrincipal(principal('developer'))
    expect(await uploadProjectIcon('a', file('icon.png', 'image/png', 10))).toEqual({ ok: false, error: 'Only Administrators Can Edit Project Details' })
    setAuthPrincipal(null)
    expect(fetches).toEqual([])
  })

  test('removeProjectIcon takes the answered project icon, or the answered settings', async () => {
    reset([project('a b', '/work/a', { iconImage: { mime: 'image/png', updatedAt: 5, source: 'custom' } }), project('c', '/work/c')], 'c')
    answer(true, { project: { id: 'a b', path: '/elsewhere' } })
    expect(await useProjectsStore.getState().removeProjectIcon('a b')).toEqual({ ok: true })
    expect(fetches).toEqual([{ url: '/api/projects/a%20b/icon', method: 'DELETE', body: undefined }])
    expect(useProjectsStore.getState().projects[0]).toEqual(project('a b', '/work/a', { iconImage: null }))
    expect(stored()?.[0]?.iconImage).toBeNull()
    answer(true, { settings: { projects: [project('a b', '/work/a', { icon: 'star' }), project('c', '/work/c')], activeProjectId: 'c' } })
    expect(await useProjectsStore.getState().removeProjectIcon('a b')).toEqual({ ok: true })
    expect(useProjectsStore.getState().projects).toEqual([project('a b', '/work/a', { icon: 'star' }), project('c', '/work/c')])
    answer(true, null)
    expect(await useProjectsStore.getState().removeProjectIcon('a b')).toEqual({ ok: true })
  })

  test('removeProjectIcon answers the server error, the default error, or what fetch threw', async () => {
    reset([project('a', '/a')], 'a')
    answer(false, { error: 'icon locked' })
    expect(await useProjectsStore.getState().removeProjectIcon('a')).toEqual({ ok: false, error: 'icon locked' })
    answer(false, async () => { throw new Error('not json') })
    expect(await useProjectsStore.getState().removeProjectIcon('a')).toEqual({ ok: false, error: 'Failed to remove project icon' })
    fetchAnswer = async () => { throw new Error('network down') }
    expect(await useProjectsStore.getState().removeProjectIcon('a')).toEqual({ ok: false, error: 'network down' })
    fetchAnswer = () => Promise.reject(new Error(''))
    expect(await useProjectsStore.getState().removeProjectIcon('a')).toEqual({ ok: false, error: 'Failed to remove project icon' })
    setAuthPrincipal(principal('developer'))
    expect(await useProjectsStore.getState().removeProjectIcon('a')).toEqual({ ok: false, error: 'Only Administrators Can Edit Project Details' })
    setAuthPrincipal(null)
    expect(fetches).toHaveLength(4)
  })

  test('discoverProjectIcon sends force, answers skipped and its reason, and takes the answered icon', async () => {
    reset([project('a', '/a'), project('b', '/b')], 'a')
    const iconImage = { mime: 'image/svg+xml', updatedAt: 7, source: 'auto' as const }
    answer(true, { skipped: true, reason: 'custom icon kept', project: { id: 'a', path: '/a', iconImage } })
    expect(await useProjectsStore.getState().discoverProjectIcon('a', { force: true })).toEqual({ ok: true, skipped: true, reason: 'custom icon kept' })
    expect(fetches).toEqual([{ url: '/api/projects/a/icon/discover', method: 'POST', body: { force: true } }])
    expect(useProjectsStore.getState().projects[0]).toEqual(project('a', '/a', { iconImage }))
    answer(true, { skipped: 'yes', reason: 3 })
    expect(await useProjectsStore.getState().discoverProjectIcon('b')).toEqual({ ok: true, skipped: false, reason: undefined })
    answer(false, { error: '' })
    expect(await useProjectsStore.getState().discoverProjectIcon('b')).toEqual({ ok: false, error: 'Failed to discover project icon' })
    answer(false, { error: 'no icon found' })
    expect(await useProjectsStore.getState().discoverProjectIcon('b')).toEqual({ ok: false, error: 'no icon found' })
    fetchAnswer = async () => { throw 'aborted' }
    expect(await useProjectsStore.getState().discoverProjectIcon('b')).toEqual({ ok: false, error: 'aborted' })
  })

  test('synchronizeFromSettings sanitizes the settings list: paths, ids, duplicates, temp paths and every optional field', () => {
    reset([project('old', '/old')], 'old')
    storage.setItem('homeDirectory', '/Users/c25')
    useProjectsStore.getState().synchronizeFromSettings({
      projects: [
        null,
        { id: 'blank', path: '   ' },
        { id: ' a ', path: ' ~/work/a/ ', label: ' Alpha ', icon: ' star ', color: ' error ', iconBackground: '#ABC', addedAt: 3, lastOpenedAt: -1, sidebarCollapsed: true, iconImage: { mime: ' image/png ', updatedAt: 12.6, source: 'custom' } },
        { id: 'a', path: '/elsewhere' },
        { id: 'dup-path', path: '/Users/c25/work/a' },
        { path: '/work/b', branches: [{ name: ' main ', directory: '/work/b/' }, { name: 'main', directory: '/work/b' }, { name: '', directory: '/x' }, { name: 'dev', directory: '/work/b-dev', isDefault: false }, 5], iconImage: null, iconBackground: null, addedAt: Number.POSITIVE_INFINITY },
        { id: 'tmp', path: '/tmp/devryan-integrate-abc' },
        { id: 'c', path: '/work/c', label: '   ', iconImage: { mime: 'x', updatedAt: 0, source: 'auto' }, iconBackground: 'red', branches: [], sidebarCollapsed: 'yes' },
      ] as unknown as ProjectEntry[],
      activeProjectId: '  a ',
    } as DesktopSettings)
    expect(useProjectsStore.getState().projects).toEqual([
      { id: 'a', path: '/Users/c25/work/a', label: 'Alpha', icon: 'star', iconImage: { mime: 'image/png', updatedAt: 13, source: 'custom' }, color: 'error', iconBackground: '#abc', addedAt: 3, sidebarCollapsed: true },
      { id: 'path_L3dvcmsvYg', path: '/work/b', branches: [{ name: 'main', directory: '/work/b' }, { name: 'dev', directory: '/work/b-dev', isDefault: false }], iconImage: null, iconBackground: null },
      { id: 'c', path: '/work/c' },
    ])
    expect(useProjectsStore.getState().activeProjectId).toBe('a')
    expect(directoriesSet).toEqual(['/Users/c25/work/a'])
    expect(settingsUpdates).toEqual([])
    expect(stored()?.map((entry) => entry.id)).toEqual(['a', 'path_L3dvcmsvYg', 'c'])
  })

  test('synchronizeFromSettings migrates legacy generated labels and writes them back to the settings', () => {
    reset([], null)
    useProjectsStore.getState().synchronizeFromSettings({
      projects: [
        project('api', '/work/my_API-v2', { label: 'My API V2' }),
        project('ssh', '/work/.ssh', { label: '.Ssh' }),
        project('root', '/', { label: 'Root' }),
      ],
      activeProjectId: 'missing',
    } as DesktopSettings)
    expect(useProjectsStore.getState().projects.map((entry) => entry.label).sort()).toEqual(['.ssh', 'Root', 'my_API-v2'])
    expect(useProjectsStore.getState().activeProjectId).toBe('missing')
    expect(settingsUpdates).toHaveLength(1)
    expect(directoriesSet).toEqual([])
  })

  test('synchronizeFromSettings sorts no list after its first sync, and an unchanged list changes nothing', () => {
    reset([], null)
    const sorted = [project('a', '/a', { label: 'alpha 2' }), project('b', '/b', { label: 'Alpha 10' })]
    useProjectsStore.getState().synchronizeFromSettings({ projects: sorted, activeProjectId: 'a' } as DesktopSettings)
    expect(ids()).toEqual(['a', 'b'])
    const unsorted = [project('z', '/z', { label: 'zulu' }), project('y', '/y', { label: 'Yankee' })]
    useProjectsStore.getState().synchronizeFromSettings({ projects: unsorted, activeProjectId: 'y' } as DesktopSettings)
    expect(ids()).toEqual(['z', 'y'])
    expect(directoriesSet).toEqual(['/a', '/y'])
    const before = useProjectsStore.getState().projects
    useProjectsStore.getState().synchronizeFromSettings({ projects: unsorted, activeProjectId: ' y ' } as DesktopSettings)
    expect(useProjectsStore.getState().projects).toBe(before)
    expect(directoriesSet).toEqual(['/a', '/y'])
  })

  test('synchronizeFromSettings keeps a cached list when the settings answer none, taking only an active project it holds', () => {
    reset([project('a', '/a'), project('b', '/b')], 'a')
    useProjectsStore.getState().synchronizeFromSettings({ projects: [], activeProjectId: 'gone' } as DesktopSettings)
    expect(useProjectsStore.getState().activeProjectId).toBe('a')
    useProjectsStore.getState().synchronizeFromSettings({ activeProjectId: 'b' } as DesktopSettings)
    expect(ids()).toEqual(['a', 'b'])
    expect(useProjectsStore.getState().activeProjectId).toBe('b')
    expect(storage.getItem('activeProjectId')).toBe('b')
    useProjectsStore.getState().synchronizeFromSettings({ projects: [], activeProjectId: '  ' } as DesktopSettings)
    expect(useProjectsStore.getState().activeProjectId).toBeNull()
    expect(ids()).toEqual(['a', 'b'])
    expect(directoriesSet).toEqual([])
    expect(settingsUpdates).toEqual([])
  })

  test('a managed developer settings sync projects the assignments over the settings and reselects the current draft', async () => {
    reset([project('p1', '/cached/p1', { lastOpenedAt: 4, color: 'error' })], null)
    // The reselect is observed through the store's own state, not spyOn on a getState() object: bun's spyOn does not
    // reach through a Proxy, and the conformance recorder hands the test a Proxy view of the store's state.
    const selectNewSessionDraft = useSessionUIStore.getState().selectNewSessionDraft
    useSessionUIStore.setState({ currentDraftId: 'c25-draft', selectNewSessionDraft: (draftId: string) => { drafts.push(draftId) } })
    setAuthPrincipal(principal('developer', [
      assignment({ projectId: 'p1', publicDirectory: '/projects/p1/main', label: 'One', branchName: 'main', isDefault: true }),
      assignment({ projectId: ' ', publicDirectory: '/projects/p2/', label: '' }),
    ]))
    useProjectsStore.getState().synchronizeFromSettings({ projects: [project('host', '/Users/admin/host')], activeProjectId: 'host' } as DesktopSettings)
    expect(useProjectsStore.getState().projects).toEqual([
      { lastOpenedAt: 4, color: 'error', id: 'p1', path: '/projects/p1/main', label: 'One', branches: [{ name: 'main', directory: '/projects/p1/main', isDefault: true }] },
      { id: 'path_L3Byb2plY3RzL3Ay', path: '/projects/p2', label: 'p2' },
    ])
    expect(useProjectsStore.getState().activeProjectId).toBe('p1')
    expect(directoriesSet).toEqual(['/projects/p1/main'])
    expect(settingsUpdates).toEqual([])
    expect(drafts).toEqual([])
    await settle()
    expect(drafts).toEqual(['c25-draft'])
    useSessionUIStore.setState({ currentDraftId: null, selectNewSessionDraft })
    setAuthPrincipal(null)
  })

  test('a managed developer settings sync with no assignments empties the list and keeps the settings active id', () => {
    reset([project('a', '/a')], 'a')
    setAuthPrincipal(principal('developer'))
    useProjectsStore.getState().synchronizeFromSettings({ projects: [project('a', '/a')], activeProjectId: 'a' } as DesktopSettings)
    expect(useProjectsStore.getState().projects).toEqual([])
    expect(useProjectsStore.getState().activeProjectId).toBe('a')
    expect(directoriesSet).toEqual([])
    setAuthPrincipal(null)
  })

  test('synchronizeManagedAssignments ignores an admin, and applies a changed projection once', () => {
    reset([project('a', '/a')], 'a')
    const developer = principal('developer', [assignment({ projectId: 'p', publicDirectory: '/projects/p', label: 'P' })])
    useProjectsStore.getState().synchronizeManagedAssignments({ ...developer, role: 'admin' })
    useProjectsStore.getState().synchronizeManagedAssignments({ ...developer, scope: 'local-admin' } as AuthPrincipal)
    expect(ids()).toEqual(['a'])
    useProjectsStore.getState().synchronizeManagedAssignments(developer)
    expect(useProjectsStore.getState().projects).toEqual([{ id: 'p', path: '/projects/p', label: 'P' }])
    expect(useProjectsStore.getState().activeProjectId).toBe('p')
    const before = useProjectsStore.getState().projects
    useProjectsStore.getState().synchronizeManagedAssignments(developer)
    expect(useProjectsStore.getState().projects).toBe(before)
    expect(directoriesSet).toEqual([])
    expect(settingsUpdates).toEqual([])
  })

  test('the managed projection keeps a project with no usable directory out and falls back to the first project', () => {
    const result = projectManagedAssignments({
      assignments: [
        assignment({ projectId: 'none', publicDirectory: '   ', isDefault: true }),
        assignment({ projectId: 'b', publicDirectory: '/projects/b', label: '  ', branchName: ' dev ' }),
        assignment({ projectId: 'a', publicDirectory: '/projects/a', label: 'a', icon: null, color: 'string', iconBackground: null }),
      ],
    }, [project('b', '/elsewhere', { label: 'Kept', icon: 'code', iconBackground: '#111111', sidebarCollapsed: false, addedAt: 2 })])
    expect(result).toEqual({
      projects: [
        { id: 'a', path: '/projects/a', label: 'a', color: 'string' },
        { addedAt: 2, sidebarCollapsed: false, icon: 'code', iconBackground: '#111111', id: 'b', path: '/projects/b', label: 'Kept', branches: [{ name: 'dev', directory: '/projects/b', isDefault: false }] },
      ],
      activeProjectId: 'a',
    })
    expect(projectManagedAssignments({ assignments: [] })).toEqual({ projects: [], activeProjectId: null })
  })

  test('the alphabetical sort compares display names numerically and without case, then paths', () => {
    const sorted = sortProjectsAlphabetically([
      project('p10', '/x/b', { label: 'item10' }),
      project('p2', '/x/a', { label: 'Item2' }),
      project('p02b', '/x/c', { label: 'item02' }),
      project('root', '/'),
      project('blank', '/work/zz', { label: '  ' }),
      project('dash', '/x/d', { label: 'item-1' }),
      project('dup', '/x/a', { label: 'ITEM2' }),
    ])
    expect(sorted.map((entry) => entry.id)).toEqual(['dash', 'p2', 'dup', 'p02b', 'p10', 'root', 'blank'])
  })

  test('the label migration and the temp path check normalize paths first', () => {
    storage.setItem('homeDirectory', '/Users/c25')
    expect(isIntegrateTempProjectPath('~/devryan-integrate-x/')).toBe(true)
    expect(isIntegrateTempProjectPath('  ')).toBe(false)
    expect(isIntegrateTempProjectPath('/devryan-integrate')).toBe(false)
    const result = normalizeGeneratedProjectLabels([project('a', '~/my-app', { label: 'My App' }), project('b', '/x/abc', { label: 'Abc' })])
    expect(result.changed).toBe(true)
    expect(result.projects.map((entry) => entry.label)).toEqual(['my-app', 'abc'])
    storage.removeItem('homeDirectory')
  })
})
