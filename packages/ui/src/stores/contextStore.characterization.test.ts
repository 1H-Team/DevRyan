// Characterization tests of the context store (C27, decision CD5): they pin
// today's behaviour for what the store's own test (the deferred usage cleanup
// and the usage migration) leaves out: the stored copy the module hydrates
// while it loads (an older version through the store's migrate, then its
// merge, then written back), the persisted copy every set writes, the model,
// agent, agent model and variant selections, the context usage read, update,
// initialisation and token polling, and the edit modes with the global
// fallback. Each test resets the store in its own body (no hooks) and seeds
// the rows through setState; the token polls run on fake timers, which the
// test advances.
import { describe, expect, jest, test } from 'bun:test'

import type { EditPermissionMode, SessionContextUsage } from './types/sessionTypes'
import { getSafeStorage } from './utils/safeStorage'
import { resolveModelContextCapacity } from './utils/modelContextCapacity'

const storage = getSafeStorage()
const KEY = 'context-store'
// A stored copy of version 1, which the module migrates (the usage rows through migratePersistedContextUsage, a row
// that is no object dropped), merges into Maps and writes back as version 2 while it loads.
storage.setItem(KEY, JSON.stringify({
  state: {
    sessionModelSelections: [['ses_h', { providerId: 'openai', modelId: 'gpt-5.5' }]],
    sessionAgentSelections: [['ses_h', 'builder']],
    sessionAgentModelSelections: [['ses_h', [['builder', { providerId: 'anthropic', modelId: 'claude' }]]]],
    sessionAgentModelVariantSelections: [['ses_h', [['builder', [['anthropic/claude', 'high'], ['openai/gpt', null]]]]]],
    currentAgentContext: [['ses_h', 'builder']],
    sessionContextUsage: [
      ['ses_h', { totalTokens: 900, capacityLimit: 1_000, lastOutputTokens: 7, updatedAt: 5 }],
      ['ses_gone', 0],
    ],
    sessionAgentEditModes: [['ses_h', [['builder', 'full']]], ['__global__', [['planner', 'allow']]]],
    hasHydrated: false,
    extra: 'kept',
  },
  version: 1,
}))
const { migratePersistedContextUsage, useContextStore } = await import('./contextStore')
const hydrated = useContextStore.getState()
const writtenAtLoad = storage.getItem(KEY)

const state = () => useContextStore.getState()
const reset = () => {
  useContextStore.setState({
    sessionModelSelections: new Map(),
    sessionAgentSelections: new Map(),
    sessionAgentModelSelections: new Map(),
    sessionAgentModelVariantSelections: new Map(),
    currentAgentContext: new Map(),
    sessionContextUsage: new Map(),
    sessionAgentEditModes: new Map(),
  })
}
const stored = () => JSON.parse(storage.getItem(KEY) ?? 'null')

type Message = { info: Record<string, unknown>; parts: unknown[] }
const assistant = (id: string, input: number, extra: Record<string, unknown> = {}): Message => ({
  info: {
    id,
    sessionID: 'ses_a',
    role: 'assistant',
    tokens: { input, output: input > 0 ? 3 : 0, reasoning: 0, cache: { read: 0, write: 0 } },
    time: { created: 100, completed: 200 },
    ...extra,
  },
  parts: [],
})
const user = (id: string): Message => ({ info: { id, sessionID: 'ses_a', role: 'user', time: { created: 50 } }, parts: [] })
const capacity = resolveModelContextCapacity({ limit: { context: 1_000 } })
const usageOf = (messages: Message[]) => {
  reset()
  state().updateSessionContextUsage('ses_a', capacity, new Map([['ses_a', messages]]))
  return state().sessionContextUsage.get('ses_a') as SessionContextUsage
}

describe('context store characterization (C27)', () => {
  test('the stored copy of an older version is migrated, merged into Maps and written back while the module loads', () => {
    expect(hydrated.hasHydrated).toBe(true)
    expect(hydrated.sessionModelSelections.get('ses_h')).toEqual({ providerId: 'openai', modelId: 'gpt-5.5' })
    expect(hydrated.sessionAgentSelections.get('ses_h')).toBe('builder')
    expect(hydrated.sessionAgentModelSelections.get('ses_h')?.get('builder')).toEqual({ providerId: 'anthropic', modelId: 'claude' })
    expect(hydrated.sessionAgentModelVariantSelections.get('ses_h')?.get('builder')?.get('anthropic/claude')).toBe('high')
    expect(hydrated.sessionAgentModelVariantSelections.get('ses_h')?.get('builder')?.get('openai/gpt')).toBeNull()
    expect(hydrated.currentAgentContext.get('ses_h')).toBe('builder')
    expect(hydrated.sessionAgentEditModes.get('__global__')?.get('planner')).toBe('allow')
    expect([...hydrated.sessionContextUsage.keys()]).toEqual(['ses_h'])
    const usage = hydrated.sessionContextUsage.get('ses_h')
    expect(usage?.activeInputTokens).toBe(900)
    expect(usage?.percentage).toBe(90)
    expect(usage?.tokenBreakdown.total).toBe(900)
    expect(usage?.source).toBe('message-fallback')
    expect((hydrated as unknown as Record<string, unknown>).extra).toBe('kept')
    const written = JSON.parse(writtenAtLoad ?? 'null')
    expect(written.version).toBe(2)
    expect(written.state.sessionAgentEditModes).toEqual([['ses_h', [['builder', 'full']]], ['__global__', [['planner', 'allow']]]])
    expect(written.state.sessionContextUsage[0][1].activeInputTokens).toBe(900)
    expect('hasHydrated' in written.state).toBe(false)
  })

  test('a model selection is saved per session and read back, a missing one as null, and the copy is written', () => {
    reset()
    const before = state().sessionModelSelections
    state().saveSessionModelSelection('ses_a', 'openai', 'gpt-5.5')
    expect(before.size).toBe(0)
    expect(state().getSessionModelSelection('ses_a')).toEqual({ providerId: 'openai', modelId: 'gpt-5.5' })
    expect(state().getSessionModelSelection('ses_b')).toBeNull()
    state().saveSessionModelSelection('ses_a', 'anthropic', 'claude')
    expect(state().getSessionModelSelection('ses_a')).toEqual({ providerId: 'anthropic', modelId: 'claude' })
    expect(stored()).toEqual({
      state: {
        sessionModelSelections: [['ses_a', { providerId: 'anthropic', modelId: 'claude' }]],
        sessionAgentSelections: [],
        sessionAgentModelSelections: [],
        sessionAgentModelVariantSelections: [],
        currentAgentContext: [],
        sessionContextUsage: [],
        sessionAgentEditModes: [],
      },
      version: 2,
    })
  })

  test('an agent selection is the current agent too, and an empty one reads back as null', () => {
    reset()
    state().saveSessionAgentSelection('ses_a', 'builder')
    expect(state().getSessionAgentSelection('ses_a')).toBe('builder')
    expect(state().getCurrentAgent('ses_a')).toBe('builder')
    state().saveSessionAgentSelection('ses_a', '')
    expect(state().getSessionAgentSelection('ses_a')).toBeNull()
    expect(state().getCurrentAgent('ses_a')).toBe('')
    expect(state().getSessionAgentSelection('ses_b')).toBeNull()
    expect(state().getCurrentAgent('ses_b')).toBeUndefined()
  })

  test('an agent model is saved per session and agent in copied Maps', () => {
    reset()
    state().saveAgentModelForSession('ses_a', 'builder', 'openai', 'gpt-5.5')
    const first = state().sessionAgentModelSelections.get('ses_a')
    state().saveAgentModelForSession('ses_a', 'planner', 'anthropic', 'claude')
    state().saveAgentModelForSession('ses_a', 'builder', 'openai', 'gpt-5.4')
    expect(first?.size).toBe(1)
    expect(first?.get('builder')).toEqual({ providerId: 'openai', modelId: 'gpt-5.5' })
    expect(state().getAgentModelForSession('ses_a', 'builder')).toEqual({ providerId: 'openai', modelId: 'gpt-5.4' })
    expect(state().getAgentModelForSession('ses_a', 'planner')).toEqual({ providerId: 'anthropic', modelId: 'claude' })
    expect(state().getAgentModelForSession('ses_a', 'other')).toBeNull()
    expect(state().getAgentModelForSession('ses_b', 'builder')).toBeNull()
    expect(stored().state.sessionAgentModelSelections).toEqual([['ses_a', [
      ['builder', { providerId: 'openai', modelId: 'gpt-5.4' }],
      ['planner', { providerId: 'anthropic', modelId: 'claude' }],
    ]]])
  })

  test('a variant is kept per session, agent and model; null is a value and undefined removes it up the tree', () => {
    reset()
    state().saveAgentModelVariantForSession('ses_a', 'builder', 'openai', 'gpt-5.5', 'high')
    state().saveAgentModelVariantForSession('ses_a', 'builder', 'openai', 'gpt-5.4', null)
    state().saveAgentModelVariantForSession('ses_a', 'planner', 'openai', 'gpt-5.5', 'low')
    expect(state().getAgentModelVariantForSession('ses_a', 'builder', 'openai', 'gpt-5.5')).toBe('high')
    expect(state().getAgentModelVariantForSession('ses_a', 'builder', 'openai', 'gpt-5.4')).toBeNull()
    expect(state().getAgentModelVariantForSession('ses_a', 'builder', 'openai', 'gpt-4')).toBeUndefined()
    expect(state().getAgentModelVariantForSession('ses_a', 'other', 'openai', 'gpt-5.5')).toBeUndefined()
    expect(state().getAgentModelVariantForSession('ses_b', 'builder', 'openai', 'gpt-5.5')).toBeUndefined()
    expect(stored().state.sessionAgentModelVariantSelections).toEqual([['ses_a', [
      ['builder', [['openai/gpt-5.5', 'high'], ['openai/gpt-5.4', null]]],
      ['planner', [['openai/gpt-5.5', 'low']]],
    ]]])

    state().saveAgentModelVariantForSession('ses_a', 'builder', 'openai', 'gpt-5.5', undefined)
    expect([...(state().sessionAgentModelVariantSelections.get('ses_a')?.get('builder')?.keys() ?? [])]).toEqual(['openai/gpt-5.4'])
    state().saveAgentModelVariantForSession('ses_a', 'builder', 'openai', 'gpt-5.4', undefined)
    expect([...(state().sessionAgentModelVariantSelections.get('ses_a')?.keys() ?? [])]).toEqual(['planner'])
    state().saveAgentModelVariantForSession('ses_a', 'planner', 'openai', 'gpt-5.5', undefined)
    expect(state().sessionAgentModelVariantSelections.has('ses_a')).toBe(false)
    state().saveAgentModelVariantForSession('ses_c', 'builder', 'openai', 'gpt-5.5', undefined)
    expect(state().sessionAgentModelVariantSelections.size).toBe(0)
  })

  test('a usage update writes the usage of the newest assistant message, and an equal one keeps the Map', () => {
    reset()
    const before = state().sessionContextUsage
    state().updateSessionContextUsage('ses_a', capacity, new Map([['ses_a', [user('msg_u')]]]))
    state().updateSessionContextUsage('ses_b', capacity, new Map())
    expect(state().sessionContextUsage).toBe(before)

    const messages = new Map([['ses_a', [user('msg_u'), assistant('msg_1', 400)]]])
    state().updateSessionContextUsage('ses_a', capacity, messages)
    const written = state().sessionContextUsage
    expect(written.get('ses_a')).toMatchObject({ activeInputTokens: 400, percentage: 40, lastMessageId: 'msg_1', updatedAt: 200, lastOutputTokens: 3 })
    state().updateSessionContextUsage('ses_a', capacity, messages)
    expect(state().sessionContextUsage).toBe(written)
    expect(stored().state.sessionContextUsage[0][0]).toBe('ses_a')
  })

  test('initialising a usage updates only a session with none or with no active input', () => {
    reset()
    const first = new Map([['ses_a', [assistant('msg_1', 400)]]])
    const second = new Map([['ses_a', [assistant('msg_1', 400), assistant('msg_2', 600)]]])
    state().initializeSessionContextUsage('ses_a', capacity, first)
    expect(state().sessionContextUsage.get('ses_a')?.activeInputTokens).toBe(400)
    state().initializeSessionContextUsage('ses_a', capacity, second)
    expect(state().sessionContextUsage.get('ses_a')?.activeInputTokens).toBe(400)

    const empty = { ...usageOf([assistant('msg_1', 400)]), activeInputTokens: 0 }
    useContextStore.setState({ sessionContextUsage: new Map([['ses_a', empty]]) })
    state().initializeSessionContextUsage('ses_a', capacity, second)
    expect(state().sessionContextUsage.get('ses_a')?.activeInputTokens).toBe(600)
  })

  test('a usage read answers the computed usage at once and stores it a microtask later', async () => {
    reset()
    expect(state().getContextUsage('', capacity, new Map())).toBeNull()
    expect(state().getContextUsage('ses_a', capacity, new Map())).toBeNull()

    const messages = new Map([['ses_a', [assistant('msg_1', 250)]]])
    const answered = state().getContextUsage('ses_a', capacity, messages)
    expect(answered?.activeInputTokens).toBe(250)
    expect(state().sessionContextUsage.has('ses_a')).toBe(false)
    await Promise.resolve()
    expect(state().sessionContextUsage.get('ses_a')).toBe(answered)

    const cached = state().sessionContextUsage.get('ses_a')
    expect(state().getContextUsage('ses_a', capacity, messages)).toBe(cached)
    expect(state().getContextUsage('ses_a', capacity, new Map([['ses_a', [user('msg_u')]]]))).toBe(cached)
  })

  test('two reads in one turn store the last usage, and a read of a usage equal to the stored one stores nothing', async () => {
    reset()
    state().getContextUsage('ses_a', capacity, new Map([['ses_a', [assistant('msg_1', 100)]]]))
    state().getContextUsage('ses_a', capacity, new Map([['ses_a', [assistant('msg_1', 100), assistant('msg_2', 300)]]]))
    await Promise.resolve()
    expect(state().sessionContextUsage.get('ses_a')?.activeInputTokens).toBe(300)
    const kept = state().sessionContextUsage
    state().getContextUsage('ses_a', capacity, new Map([['ses_a', [assistant('msg_1', 100), assistant('msg_2', 300)]]]))
    await Promise.resolve()
    expect(state().sessionContextUsage).toBe(kept)
  })

  test('a token poll waits two seconds, then updates the usage of an assistant message with tokens', () => {
    reset()
    jest.useFakeTimers()
    try {
      // The messages are read at each attempt; the test never changes them (a change the engine cannot see as input).
      const messages = new Map([['ses_a', [user('msg_0'), assistant('msg_1', 500)]]])
      state().pollForTokenUpdates('ses_a', 'msg_1', messages, 3)
      jest.advanceTimersByTime(1_999)
      expect(state().sessionContextUsage.has('ses_a')).toBe(false)
      jest.advanceTimersByTime(1)
      expect(state().sessionContextUsage.get('ses_a')).toMatchObject({ activeInputTokens: 500, capacityBasis: 'unavailable', percentage: null })
      jest.advanceTimersByTime(5_000)
    } finally {
      jest.useRealTimers()
    }
  })

  test('a token poll retries every second up to its attempts and gives up on a message with no tokens, a user message or none', () => {
    reset()
    jest.useFakeTimers()
    try {
      const messages = new Map([['ses_a', [assistant('msg_1', 0), user('msg_2')]]])
      state().pollForTokenUpdates('ses_a', 'msg_1', messages, 3)
      state().pollForTokenUpdates('ses_a', 'msg_2', messages, 1)
      state().pollForTokenUpdates('ses_a', 'msg_none', messages)
      jest.advanceTimersByTime(2_000)
      jest.advanceTimersByTime(1_000)
      jest.advanceTimersByTime(1_000)
      expect(state().sessionContextUsage.has('ses_a')).toBe(false)
      jest.advanceTimersByTime(8_000)
      expect(state().sessionContextUsage.has('ses_a')).toBe(false)
    } finally {
      jest.useRealTimers()
    }
  })

  test('clearing a session stops its token poll', () => {
    reset()
    jest.useFakeTimers()
    try {
      const messages = new Map([['ses_b', [assistant('msg_2', 500)]]])
      state().pollForTokenUpdates('ses_b', 'msg_2', messages)
      state().clearSessionContext('ses_b')
      jest.advanceTimersByTime(5_000)
      expect(state().sessionContextUsage.has('ses_b')).toBe(false)
    } finally {
      jest.useRealTimers()
    }
  })

  test('an edit mode is the session override, then the global one, then the default', () => {
    reset()
    useContextStore.setState({
      sessionAgentEditModes: new Map([
        ['ses_a', new Map<string, EditPermissionMode>([['builder', 'full']])],
        ['__global__', new Map<string, EditPermissionMode>([['builder', 'allow'], ['planner', 'deny']])],
      ]),
    })
    expect(state().getSessionAgentEditMode('ses_a', 'builder')).toBe('full')
    expect(state().getSessionAgentEditMode('ses_b', 'builder')).toBe('allow')
    expect(state().getSessionAgentEditMode('ses_b', 'planner', 'ask')).toBe('deny')
    expect(state().getSessionAgentEditMode('ses_b', 'other')).toBe('ask')
    expect(state().getSessionAgentEditMode('ses_b', 'other', 'full')).toBe('full')
    expect(state().getSessionAgentEditMode('', 'builder', 'allow')).toBe('allow')
    expect(state().getSessionAgentEditMode('ses_a', undefined)).toBe('ask')
    expect(state().getSessionAgentEditMode('__global__', 'builder')).toBe('allow')
  })

  test('setting an edit mode keeps only a mode other than the default, and refuses deny and unknown modes', () => {
    reset()
    state().setSessionAgentEditMode('ses_a', 'builder', 'full')
    state().setSessionAgentEditMode('ses_a', 'planner', 'allow', 'ask')
    expect(state().sessionAgentEditModes.get('ses_a')?.get('builder')).toBe('full')
    const before = state().sessionAgentEditModes
    state().setSessionAgentEditMode('', 'builder', 'full')
    state().setSessionAgentEditMode('ses_a', undefined, 'full')
    state().setSessionAgentEditMode('ses_a', 'builder', 'deny')
    state().setSessionAgentEditMode('ses_a', 'builder', 'allow', 'deny')
    state().setSessionAgentEditMode('ses_a', 'builder', 'sometimes' as never)
    expect(state().sessionAgentEditModes).toBe(before)

    state().setSessionAgentEditMode('ses_a', 'builder', 'ask')
    expect([...(state().sessionAgentEditModes.get('ses_a')?.keys() ?? [])]).toEqual(['planner'])
    state().setSessionAgentEditMode('ses_a', 'planner', 'full', 'full')
    expect(state().sessionAgentEditModes.has('ses_a')).toBe(false)
    expect(stored().state.sessionAgentEditModes).toEqual([])
  })

  test('toggling an edit mode steps ask, allow, full and back, from the global mode when the session has none', () => {
    reset()
    state().toggleSessionAgentEditMode('ses_a', 'builder')
    expect(state().getSessionAgentEditMode('ses_a', 'builder')).toBe('allow')
    state().toggleSessionAgentEditMode('ses_a', 'builder')
    expect(state().getSessionAgentEditMode('ses_a', 'builder')).toBe('full')
    state().toggleSessionAgentEditMode('ses_a', 'builder')
    expect(state().sessionAgentEditModes.has('ses_a')).toBe(false)

    useContextStore.setState({ sessionAgentEditModes: new Map([['__global__', new Map<string, EditPermissionMode>([['builder', 'full']])]]) })
    state().toggleSessionAgentEditMode('ses_a', 'builder')
    expect(state().sessionAgentEditModes.get('ses_a')).toBeUndefined()
    expect(state().getSessionAgentEditMode('ses_a', 'builder')).toBe('full')
    state().toggleSessionAgentEditMode('ses_a', 'builder', 'allow')
    expect(state().sessionAgentEditModes.get('ses_a')?.get('builder')).toBe('ask')

    const before = state().sessionAgentEditModes
    state().toggleSessionAgentEditMode('ses_a', 'builder', 'deny')
    state().toggleSessionAgentEditMode('', 'builder')
    state().toggleSessionAgentEditMode('ses_a', undefined)
    expect(state().sessionAgentEditModes).toBe(before)
  })

  test('clearing a session removes it from every Map, and an empty or the global id clears nothing', () => {
    reset()
    state().saveSessionModelSelection('ses_a', 'openai', 'gpt-5.5')
    state().saveSessionAgentSelection('ses_a', 'builder')
    state().saveAgentModelForSession('ses_a', 'builder', 'openai', 'gpt-5.5')
    state().saveAgentModelVariantForSession('ses_a', 'builder', 'openai', 'gpt-5.5', 'high')
    state().setSessionAgentEditMode('ses_a', 'builder', 'full')
    state().setSessionAgentEditMode('__global__', 'builder', 'allow')
    state().updateSessionContextUsage('ses_a', capacity, new Map([['ses_a', [assistant('msg_1', 400)]]]))
    state().saveSessionModelSelection('ses_b', 'openai', 'gpt-5.4')

    const before = state()
    state().clearSessionContext('')
    state().clearSessionContext('__global__')
    state().clearSessionContext('ses_none')
    expect(state()).toBe(before)

    state().clearSessionContext('ses_a')
    const next = state()
    expect([...next.sessionModelSelections.keys()]).toEqual(['ses_b'])
    expect(next.sessionAgentSelections.size).toBe(0)
    expect(next.sessionAgentModelSelections.size).toBe(0)
    expect(next.sessionAgentModelVariantSelections.size).toBe(0)
    expect(next.currentAgentContext.size).toBe(0)
    expect(next.sessionContextUsage.size).toBe(0)
    expect([...next.sessionAgentEditModes.keys()]).toEqual(['__global__'])
  })
  test('migrating a usage drops the legacy totals and gives each related session its active input', () => {
    const migrated = migratePersistedContextUsage({
      totalTokens: 50,
      relatedSubagentTotalTokens: 70,
      capacityLimit: 0,
      percentage: 12,
      relatedSubagentSessions: [
        { sessionId: 'ses_child_a', totalTokens: 30 },
        { sessionId: 'ses_child_b', activeInputTokens: 20, totalTokens: 99 },
        { sessionId: 'ses_child_c' },
      ],
    })
    expect(migrated?.activeInputTokens).toBe(50)
    expect(migrated?.percentage).toBe(12)
    expect(migrated?.relatedSubagentSessions).toEqual([
      { sessionId: 'ses_child_a', activeInputTokens: 30 },
      { sessionId: 'ses_child_b', activeInputTokens: 20 },
      { sessionId: 'ses_child_c', activeInputTokens: 0 },
    ])
    const record = migrated as unknown as Record<string, unknown>
    expect('totalTokens' in record).toBe(false)
    expect('relatedSubagentTotalTokens' in record).toBe(false)
    expect(migratePersistedContextUsage(null)).toBeNull()
    expect(migratePersistedContextUsage('usage')).toBeNull()
  })
})
