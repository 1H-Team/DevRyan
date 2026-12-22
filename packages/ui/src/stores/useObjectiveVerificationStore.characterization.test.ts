import { describe, expect, test } from 'bun:test'

import { managedOrchestrationApi } from '@/lib/orchestrationApi'
import { objectiveVerificationKey, useObjectiveVerificationStore } from './useObjectiveVerificationStore'

// Characterization (C19): the objective verification store's keys, its entry states, which answers it refuses, the
// coalescing of a pending read and the 256-entry bound. Each test resets the store and the API member it answers
// through in its own body; no hooks, no promise the test settles by hand.

type Api = typeof managedOrchestrationApi.getObjectiveVerification

const original = managedOrchestrationApi.getObjectiveVerification
const define = (fn: Api) => {
  Object.defineProperty(managedOrchestrationApi, 'getObjectiveVerification', { configurable: true, writable: true, value: fn })
}
const answer = (fn: Api) => {
  useObjectiveVerificationStore.setState({ entries: {} })
  define(fn)
}
const restore = () => define(original)
const entry = (sessionId = 'ses_root', directory = '/project') =>
  useObjectiveVerificationStore.getState().entries[objectiveVerificationKey(sessionId, directory)]

const verification = (objectiveId: string) => ({ objectiveId, observedAt: 1, checks: [], ready: true, status: 'passed' })

describe('objective verification store characterization (C19)', () => {
  test('a key is the JSON of the session and the directory', () => {
    expect(objectiveVerificationKey('ses_1', '/repo')).toBe('["ses_1","/repo"]')
    expect(objectiveVerificationKey('', '')).toBe('["",""]')
  })

  test('a proof without verification is confirmed, and the request carries the scope', async () => {
    let seen: unknown = null
    answer(async (scope) => {
      seen = { rootSessionId: scope.rootSessionId, directory: scope.directory, expected: scope.expectedObjectiveId, origin: scope.originatingMessageId }
      return { objectiveId: 'msg_1', verification: null }
    })
    const promise = useObjectiveVerificationStore.getState().refresh('ses_root', '/project')
    expect(entry()).toEqual({ status: 'loading', proof: null })
    expect(await promise).toEqual({ objectiveId: 'msg_1', verification: null })
    expect(entry()).toEqual({ status: 'confirmed', proof: { objectiveId: 'msg_1', verification: null } })
    expect(seen).toEqual({ rootSessionId: 'ses_root', directory: '/project', expected: undefined, origin: undefined })
    restore()
  })

  test('a decoded verification of the same objective is kept with the proof', async () => {
    answer(async () => ({ objectiveId: 'msg_2', verification: verification('msg_2') }))
    const proof = await useObjectiveVerificationStore.getState().refresh('ses_root', '/project', { expectedObjectiveId: 'msg_2' })
    expect(proof?.objectiveId).toBe('msg_2')
    expect(proof?.verification?.objectiveId).toBe('msg_2')
    expect(entry()?.status).toBe('confirmed')
    restore()
  })

  test('a verification of another objective, or one that does not decode, is an error', async () => {
    answer(async () => ({ objectiveId: 'msg_3', verification: verification('msg_other') }))
    expect(await useObjectiveVerificationStore.getState().refresh('ses_root', '/project')).toBeNull()
    expect(entry()).toEqual({ status: 'error', proof: null })
    define(async () => ({ objectiveId: 'msg_3', verification: { checks: 'no' } }))
    expect(await useObjectiveVerificationStore.getState().refresh('ses_root', '/project')).toBeNull()
    expect(entry()?.status).toBe('error')
    restore()
  })

  test('an error keeps the proof the entry had', async () => {
    answer(async () => ({ objectiveId: 'msg_4', verification: null }))
    await useObjectiveVerificationStore.getState().refresh('ses_root', '/project')
    define(async () => { throw new Error('offline') })
    const promise = useObjectiveVerificationStore.getState().refresh('ses_root', '/project')
    expect(entry()).toEqual({ status: 'loading', proof: { objectiveId: 'msg_4', verification: null } })
    expect(await promise).toBeNull()
    expect(entry()).toEqual({ status: 'error', proof: { objectiveId: 'msg_4', verification: null } })
    restore()
  })

  test('answers that are no record, have no objective or an empty one are errors', async () => {
    for (const value of [null, [], 'msg', { objectiveId: '' }, { objectiveId: 7, verification: null }, { verification: null }]) {
      answer(async () => value)
      expect(await useObjectiveVerificationStore.getState().refresh('ses_root', '/project')).toBeNull()
      expect(entry()?.status).toBe('error')
    }
    restore()
  })

  test('an answer with no verification member is decoded, not taken as none', async () => {
    answer(async () => ({ objectiveId: 'msg_5' }))
    expect(await useObjectiveVerificationStore.getState().refresh('ses_root', '/project')).toBeNull()
    expect(entry()?.status).toBe('error')
    restore()
  })

  test('an expected objective or an originating message must match the answer', async () => {
    answer(async () => ({ objectiveId: 'msg_6', originatingMessageId: 'msg_wake', verification: null }))
    const store = useObjectiveVerificationStore.getState()
    expect(await store.refresh('ses_root', '/project', { expectedObjectiveId: 'msg_other' })).toBeNull()
    expect(await store.refresh('ses_root', '/project', { originatingMessageId: 'msg_other' })).toBeNull()
    expect(await store.refresh('ses_root', '/project', { expectedObjectiveId: 'msg_6', originatingMessageId: 'msg_wake' }))
      .toEqual({ objectiveId: 'msg_6', verification: null })
    restore()
  })

  test('without the API member the refresh is an error', async () => {
    answer(undefined)
    expect(await useObjectiveVerificationStore.getState().refresh('ses_root', '/project')).toBeNull()
    expect(entry()).toEqual({ status: 'error', proof: null })
    restore()
  })

  test('a second plain refresh while one is pending gets the same promise', async () => {
    let calls = 0
    answer(() => {
      calls += 1
      return new Promise((resolve) => { setTimeout(() => resolve({ objectiveId: 'msg_7', verification: null }), 1) })
    })
    const store = useObjectiveVerificationStore.getState()
    const first = store.refresh('ses_root', '/project')
    await Promise.resolve()
    const second = store.refresh('ses_root', '/project')
    expect(second).toBe(first)
    expect(await first).toEqual({ objectiveId: 'msg_7', verification: null })
    expect(calls).toBe(1)
    restore()
  })

  test('a forced or scoped refresh starts its own request, and the older answer is dropped', async () => {
    const answers = [
      { objectiveId: 'msg_old', verification: null },
      { objectiveId: 'msg_scoped', originatingMessageId: 'msg_wake', verification: null },
      { objectiveId: 'msg_new', verification: null },
    ]
    let calls = 0
    answer(() => {
      const value = answers[calls]
      calls += 1
      return new Promise((resolve) => { setTimeout(() => resolve(value), 4 - calls) })
    })
    const store = useObjectiveVerificationStore.getState()
    const older = store.refresh('ses_root', '/project')
    await Promise.resolve()
    const scoped = store.refresh('ses_root', '/project', { originatingMessageId: 'msg_wake' })
    expect(scoped).not.toBe(older)
    await Promise.resolve()
    const forced = store.refresh('ses_root', '/project', { force: true })
    expect(forced).not.toBe(scoped)
    expect(await forced).toEqual({ objectiveId: 'msg_new', verification: null })
    expect(await scoped).toBeNull()
    expect(await older).toBeNull()
    expect(entry()).toEqual({ status: 'confirmed', proof: { objectiveId: 'msg_new', verification: null } })
    expect(calls).toBe(3)
    restore()
  })

  test('the entries are bounded to 256, dropping the oldest other key', async () => {
    const entries: Record<string, { status: 'confirmed'; proof: null }> = {}
    for (let index = 0; index < 256; index += 1) entries[JSON.stringify([`ses_${index}`, '/project'])] = { status: 'confirmed', proof: null }
    answer(async () => ({ objectiveId: 'msg_8', verification: null }))
    useObjectiveVerificationStore.setState({ entries })
    await useObjectiveVerificationStore.getState().refresh('ses_new', '/project')
    const keys = Object.keys(useObjectiveVerificationStore.getState().entries)
    expect(keys.length).toBe(256)
    expect(keys[0]).toBe(objectiveVerificationKey('ses_1', '/project'))
    expect(keys[255]).toBe(objectiveVerificationKey('ses_new', '/project'))
    restore()
  })
})
