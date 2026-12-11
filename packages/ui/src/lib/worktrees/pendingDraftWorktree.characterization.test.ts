// Characterization tests of the pending draft worktree requests (C29,
// decision CD5): the module is only reached through the worktree session
// creator's test, whose cases another module drives. These call it directly:
// the id it draws, resolving and rejecting once, a waiter taken before the
// answer, unknown ids, and a rejection with no waiter. Each test leaves no
// request behind.
import { describe, expect, test } from 'bun:test'

import {
  createPendingDraftWorktreeRequest,
  hasPendingDraftWorktreeRequest,
  rejectPendingDraftWorktreeRequest,
  resolvePendingDraftWorktreeRequest,
  waitForPendingDraftWorktreeRequest,
} from './pendingDraftWorktree'

describe('pending draft worktree requests', () => {
  test('an id from the clock and a draw; a waiter taken before the answer gets the directory once', async () => {
    const id = createPendingDraftWorktreeRequest()
    expect(id).toMatch(/^worktree_\d+_[0-9a-z]{1,6}$/)
    expect(hasPendingDraftWorktreeRequest(id)).toBe(true)
    const waiter = waitForPendingDraftWorktreeRequest(id)
    expect(waitForPendingDraftWorktreeRequest(id)).toBe(waiter)
    resolvePendingDraftWorktreeRequest(id, '/worktrees/one')
    expect(hasPendingDraftWorktreeRequest(id)).toBe(false)
    expect(await waiter).toBe('/worktrees/one')
    resolvePendingDraftWorktreeRequest(id, '/worktrees/two')
    rejectPendingDraftWorktreeRequest(id, new Error('late'))
    await expect(waitForPendingDraftWorktreeRequest(id)).rejects.toThrow('Pending worktree request not found')
  })

  test('a rejection reaches the waiter; one with no waiter is swallowed', async () => {
    const first = createPendingDraftWorktreeRequest()
    const second = createPendingDraftWorktreeRequest()
    expect(first).not.toBe(second)
    const waiter = waitForPendingDraftWorktreeRequest(first)
    rejectPendingDraftWorktreeRequest(first, new Error('branch target failed'))
    await expect(waiter).rejects.toThrow('branch target failed')
    rejectPendingDraftWorktreeRequest(second, new Error('nobody waits'))
    expect(hasPendingDraftWorktreeRequest(second)).toBe(false)
    expect(hasPendingDraftWorktreeRequest(null)).toBe(false)
    expect(hasPendingDraftWorktreeRequest(undefined)).toBe(false)
    expect(hasPendingDraftWorktreeRequest('')).toBe(false)
  })
})
