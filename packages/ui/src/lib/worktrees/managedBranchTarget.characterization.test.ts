// Characterization tests of the managed branch target request (C29, decision
// CD5): every caller's test mocks the module, so these call it directly over
// a stubbed global fetch: the request it sends, the two accepted statuses, and
// the error text for each refusal (server message, server error, the default
// with the HTTP status) including a body that is not JSON.
import { describe, expect, mock, test } from 'bun:test'

import { ensureManagedBranchTarget } from './managedBranchTarget'

const requests: Array<{ url: string; init: unknown }> = []
let answer: () => Promise<{ ok: boolean; status: number; json: () => Promise<unknown> }> = async () => ({ ok: true, status: 200, json: async () => ({}) })

globalThis.fetch = mock(async (input: RequestInfo | URL, init?: RequestInit) => {
  requests.push({ url: String(input), init })
  return answer()
}) as unknown as typeof fetch

const respond = (ok: boolean, status: number, payload: unknown) => {
  answer = async () => ({
    ok,
    status,
    json: typeof payload === 'function' ? payload as () => Promise<unknown> : async () => payload,
  })
}

const input = { projectId: 'proj/one two', branchName: 'feature/x', idempotencyKey: 'key-1' }

describe('ensureManagedBranchTarget', () => {
  test('posts the branch and key, and answers a success or a pending target as the server sent it', async () => {
    requests.length = 0
    respond(true, 200, { status: 'success', source: 'worktree', branchName: 'feature/x', directory: '/w/x', extra: 1 })
    expect(await ensureManagedBranchTarget(input)).toEqual({ status: 'success', source: 'worktree', branchName: 'feature/x', directory: '/w/x', extra: 1 } as never)
    respond(true, 202, { status: 'pending', source: 'created', branchName: 'feature/x', directory: '/w/x', operationId: 'op-1' })
    expect((await ensureManagedBranchTarget(input)).operationId).toBe('op-1')
    expect(requests).toEqual([0, 1].map(() => ({
      url: '/api/projects/proj%2Fone%20two/branch-target',
      init: {
        method: 'POST',
        headers: { Accept: 'application/json', 'Content-Type': 'application/json', 'X-DevRyan-CSRF': '1' },
        body: '{"branchName":"feature/x","idempotencyKey":"key-1"}',
      },
    })))
  })

  test('refuses a failed response, an unknown status or a missing directory, with the best message', async () => {
    respond(false, 409, { status: 'success', directory: '/w', message: 'branch is locked', error: 'conflict' })
    await expect(ensureManagedBranchTarget(input)).rejects.toThrow('branch is locked')
    respond(true, 200, { status: 'done', directory: '/w', error: 'unexpected status' })
    await expect(ensureManagedBranchTarget(input)).rejects.toThrow('unexpected status')
    respond(true, 200, { status: 'success', directory: '' })
    await expect(ensureManagedBranchTarget(input)).rejects.toThrow('Failed to prepare branch target (200)')
    respond(false, 502, () => Promise.reject(new SyntaxError('Unexpected token <')))
    await expect(ensureManagedBranchTarget(input)).rejects.toThrow('Failed to prepare branch target (502)')
    answer = async () => { throw new TypeError('network down') }
    await expect(ensureManagedBranchTarget(input)).rejects.toThrow('network down')
  })
})
