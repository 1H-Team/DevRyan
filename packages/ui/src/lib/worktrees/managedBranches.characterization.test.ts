// Characterization tests of the managed branch helpers (C29, decision CD5):
// they pin what the module's own test leaves out: the ref prefixes the name
// normalizer strips (and the ones it keeps), the trailing separators the path
// comparison drops, projects without branches, and branch rows whose name is
// not a string.
import { describe, expect, test } from 'bun:test'

import type { ProjectEntry } from '@/lib/api/types'
import type { WorktreeMetadata } from '@/types/worktree'
import {
  filterBranchBackedWorktrees,
  filterBranchNamesByGrantedBranches,
  filterWorktreesByGrantedBranches,
  isManagedBranchGranted,
  normalizeManagedBranchName,
} from './managedBranches'

const project = (branches: unknown, path = '/repo'): ProjectEntry => ({ id: 'p', path, branches } as unknown as ProjectEntry)
const worktree = (branch: string | undefined, path: string, headState?: string): WorktreeMetadata => ({
  source: 'sdk',
  path,
  projectDirectory: '/repo',
  branch,
  label: branch || 'detached',
  ...(headState ? { headState } : {}),
} as unknown as WorktreeMetadata)

describe('normalizeManagedBranchName', () => {
  test('strips one heads or remotes prefix after trimming, each rule once and in order', () => {
    expect([
      '  refs/heads/feature  ',
      'heads/feature',
      'refs/remotes/origin/feature',
      'remotes/upstream/feature/x',
      'refs/heads/heads/feature',
      'refs/heads/refs/remotes/origin/main',
      'refs/tags/v1',
      'origin/feature',
      'refs/remotes/feature',
      'remotes//feature',
      '',
      '   ',
      'feature',
    ].map(normalizeManagedBranchName)).toEqual([
      'feature',
      'feature',
      'feature',
      'feature/x',
      'feature',
      'main',
      'refs/tags/v1',
      'origin/feature',
      'refs/remotes/feature',
      'remotes//feature',
      '',
      '',
      'feature',
    ])
  })
})

describe('isManagedBranchGranted and filterBranchNamesByGrantedBranches', () => {
  test('a project without branches grants nothing; non-string and empty names are skipped', () => {
    expect(isManagedBranchGranted(project(undefined), 'main')).toBe(false)
    expect(isManagedBranchGranted(project([{ name: 42 }, null, { name: '' }, { name: 'refs/heads/dev' }]), 'dev')).toBe(true)
    expect(isManagedBranchGranted(project([{ name: 'dev' }]), null)).toBe(false)
    expect(isManagedBranchGranted(project([{ name: 'dev' }]), undefined)).toBe(false)
    expect(isManagedBranchGranted(project([{ name: 'dev' }]), ' remotes/origin/dev ')).toBe(true)
    expect(filterBranchNamesByGrantedBranches(
      ['main', 'refs/heads/dev', 'origin/dev', 'dev', 'other'],
      project([{ name: 'heads/dev' }, { name: 'main' }]),
    )).toEqual(['main', 'refs/heads/dev', 'dev'])
    expect(filterBranchNamesByGrantedBranches(['main'], project(null))).toEqual([])
  })
})

describe('filterBranchBackedWorktrees', () => {
  test('drops detached heads and rows whose branch normalizes to nothing', () => {
    const kept = worktree('feature', '/w/feature', 'branch')
    expect(filterBranchBackedWorktrees([
      kept,
      worktree('main', '/w/main', 'detached'),
      worktree(undefined, '/w/none'),
      worktree('refs/heads/', '/w/empty'),
      worktree('  ', '/w/blank'),
    ])).toEqual([kept])
  })
})

describe('filterWorktreesByGrantedBranches', () => {
  test('visible directories match with trailing separators dropped, never the project root', () => {
    const owned = worktree('generated/one', '/worktrees/owned\\')
    expect(filterWorktreesByGrantedBranches([
      owned,
      worktree('private', '/repo/'),
      worktree('other', '/worktrees/other//'),
      worktree('granted', '/anywhere'),
    ], project([{ name: 'granted' }], '/repo//'), new Set(['/worktrees/owned/', '/repo', '/worktrees/other'])).map((entry) => entry.path))
      .toEqual(['/worktrees/owned\\', '/worktrees/other//', '/anywhere'])
    expect(filterWorktreesByGrantedBranches([worktree('x', '/w/x')], project([]))).toEqual([])
  })
})
