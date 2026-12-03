import { describe, expect, test } from 'bun:test'
import type { Message, Part, Session } from '@opencode-ai/sdk/v2/client'

import { INITIAL_STATE, type State } from '@/sync/types'
import {
  clearDirectorySessionChangeAttributions,
  clearSessionChangeAttribution,
  getSessionChangeAttributionKey,
  reconcileSessionChangeAttribution,
  useSessionChangeAttributionStore,
} from './useSessionChangeAttributionStore'

// Characterization (C18): the attribution store's keys, when it keeps its Map and what each clear removes. Each test
// resets the store in its own body.

const stateOf = (sessionID: string, path: string, status = 'completed'): State => ({
  ...INITIAL_STATE,
  session: [{ id: sessionID, title: 'Session', time: { created: 1, updated: 2 } } as Session],
  message: { [sessionID]: [{ id: `msg_${sessionID}`, sessionID, role: 'assistant', time: { created: 1, completed: 2 } } as Message] },
  part: {
    [`msg_${sessionID}`]: [{
      id: `prt_${sessionID}`,
      sessionID,
      messageID: `msg_${sessionID}`,
      type: 'tool',
      tool: 'edit',
      state: { status, input: { path } },
    } as unknown as Part],
  },
})

const reset = () => useSessionChangeAttributionStore.setState({ entries: new Map() })
const entries = () => useSessionChangeAttributionStore.getState().entries

describe('session change attribution store characterization (C18)', () => {
  test('a key is the normalized directory, a NUL and the session', () => {
    expect(getSessionChangeAttributionKey(' C:\\repo\\ ', 'ses_1')).toBe('C:/repo\0ses_1')
    expect(getSessionChangeAttributionKey('///', 'ses_1')).toBe('/\0ses_1')
    expect(getSessionChangeAttributionKey('/repo//', '')).toBe('/repo\0')
  })

  test('an empty directory or session does nothing', () => {
    reset()
    const before = entries()
    reconcileSessionChangeAttribution('', 'ses_1', stateOf('ses_1', 'src/a.ts'))
    reconcileSessionChangeAttribution('/repo', '', stateOf('ses_1', 'src/a.ts'))
    clearSessionChangeAttribution('', 'ses_1')
    clearDirectorySessionChangeAttributions('')
    expect(entries()).toBe(before)
  })

  test('a reconcile that finds nothing removes the entry, and keeps the Map when there was none', () => {
    reset()
    const empty = entries()
    reconcileSessionChangeAttribution('/repo', 'ses_1', stateOf('ses_1', 'src/a.ts', 'running'))
    expect(entries()).toBe(empty)

    reconcileSessionChangeAttribution('/repo/', 'ses_1', stateOf('ses_1', 'src/a.ts'))
    expect(entries().get('/repo\0ses_1')).toEqual({ paths: ['src/a.ts'], hasUnattributedMutations: false })

    reconcileSessionChangeAttribution('/repo', 'ses_1', stateOf('ses_1', 'src/a.ts', 'running'))
    expect(entries().size).toBe(0)
  })

  test('clearing a session that has no entry keeps the Map', () => {
    reset()
    reconcileSessionChangeAttribution('/repo', 'ses_1', stateOf('ses_1', 'src/a.ts'))
    const before = entries()
    clearSessionChangeAttribution('/repo', 'ses_2')
    expect(entries()).toBe(before)
    clearSessionChangeAttribution('\\repo\\', 'ses_1')
    expect(entries().size).toBe(0)
  })

  test('a directory clear removes every session of that directory and no other directory that shares its prefix', () => {
    reset()
    reconcileSessionChangeAttribution('/repo', 'ses_1', stateOf('ses_1', 'src/a.ts'))
    reconcileSessionChangeAttribution('/repo', 'ses_2', stateOf('ses_2', 'src/b.ts'))
    reconcileSessionChangeAttribution('/repo2', 'ses_3', stateOf('ses_3', 'src/c.ts'))
    const before = entries()
    clearDirectorySessionChangeAttributions('/elsewhere')
    expect(entries()).toBe(before)

    clearDirectorySessionChangeAttributions('/repo/')
    expect([...entries().keys()]).toEqual(['/repo2\0ses_3'])
  })
})
