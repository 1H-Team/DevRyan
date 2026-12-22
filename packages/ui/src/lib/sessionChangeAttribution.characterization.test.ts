import { describe, expect, test } from 'bun:test'
import type { Message, Part, Session } from '@opencode-ai/sdk/v2/client'

import { areSessionChangeAttributionsEqual, projectSessionChangeAttribution } from './sessionChangeAttribution'
import { INITIAL_STATE, type State } from '@/sync/types'

// Characterization (C18): what the projection does today with tool names, paths, statuses and the equality the
// attribution store keeps its Map by, quirks included. Each test builds its state in its body.

const assistant = (id: string): Message => ({
  id,
  sessionID: 'ses_1',
  role: 'assistant',
  time: { created: 1, completed: 2 },
} as Message)

const tool = (id: string, name: string, state: Record<string, unknown>, extra: Record<string, unknown> = {}): Part => ({
  id,
  sessionID: 'ses_1',
  messageID: 'msg_1',
  type: 'tool',
  tool: name,
  state: { status: 'completed', ...state },
  ...extra,
} as unknown as Part)

const stateOf = (parts: Part[], session?: Partial<Session>): State => ({
  ...INITIAL_STATE,
  session: [{ id: 'ses_1', title: 'Session', time: { created: 1, updated: 2 }, ...session } as Session],
  message: { ses_1: [assistant('msg_1')] },
  part: { msg_1: parts },
})

describe('session change attribution characterization (C18)', () => {
  test('a dotted tool name keeps its last segment and a call-number suffix is dropped', () => {
    const result = projectSessionChangeAttribution(stateOf([
      tool('p1', 'functions.edit:3', { input: { path: 'src/a.ts' } }),
    ]), 'ses_1', '/repo')
    expect(result).toEqual({ paths: ['src/a.ts'], hasUnattributedMutations: false })
  })

  test('camel case, hyphens and spaces become snake case before the file tools are matched', () => {
    const result = projectSessionChangeAttribution(stateOf([
      tool('p1', 'StrReplace', { input: { path: 'src/a.ts' } }),
      tool('p2', 'multi-edit', { input: { path: 'src/b.ts' } }),
      tool('p3', 'File Write', { input: { path: 'src/c.ts' } }),
    ]), 'ses_1', '/repo')
    expect(result).toEqual({ paths: ['src/a.ts', 'src/c.ts'], hasUnattributedMutations: false })
  })

  test('provider aliases name the file tools and the shell', () => {
    expect(projectSessionChangeAttribution(stateOf([
      tool('p1', 'edit_file', { input: { path: 'src/a.ts' } }),
      tool('p2', 'oc_write', { input: { path: 'src/b.ts' } }),
    ]), 'ses_1', '/repo')).toEqual({ paths: ['src/a.ts', 'src/b.ts'], hasUnattributedMutations: false })
    expect(projectSessionChangeAttribution(stateOf([
      tool('p1', 'shell_command', { input: { command: 'touch x' } }),
    ]), 'ses_1', '/repo')).toEqual({ paths: [], hasUnattributedMutations: true })
  })

  test('an absolute path is matched against the directory without regard to case, and needs the slash after it', () => {
    expect(projectSessionChangeAttribution(stateOf([
      tool('p1', 'edit', { input: { path: '/REPO/src/a.ts' } }),
    ]), 'ses_1', '/Repo/')).toEqual({ paths: ['src/a.ts'], hasUnattributedMutations: false })
    expect(projectSessionChangeAttribution(stateOf([
      tool('p1', 'edit', { input: { path: '/repository/src/a.ts' } }),
    ]), 'ses_1', '/repo')).toEqual({ paths: [], hasUnattributedMutations: true })
  })

  test('a windows path is made forward slashes and a root directory rejects every absolute path', () => {
    expect(projectSessionChangeAttribution(stateOf([
      tool('p1', 'write', { input: { filePath: 'C:\\Repo\\src\\a.ts' } }),
    ]), 'ses_1', 'c:\\repo')).toEqual({ paths: ['src/a.ts'], hasUnattributedMutations: false })
    expect(projectSessionChangeAttribution(stateOf([
      tool('p1', 'write', { input: { filePath: '/src/a.ts' } }),
      tool('p2', 'write', { input: { filePath: 'src//b.ts/' } }),
    ]), 'ses_1', '/')).toEqual({ paths: ['src/b.ts'], hasUnattributedMutations: true })
  })

  test('paths that climb out of the directory are dropped', () => {
    const result = projectSessionChangeAttribution(stateOf([
      tool('p1', 'edit', { input: { path: '../outside.ts' } }),
      tool('p2', 'edit', { input: { path: 'src/../../escape.ts' } }),
      tool('p3', 'edit', { input: { path: './' } }),
    ]), 'ses_1', '/repo')
    expect(result).toEqual({ paths: [], hasUnattributedMutations: true })
  })

  test('unified diff headers name files, except /dev/null', () => {
    const result = projectSessionChangeAttribution(stateOf([
      tool('p1', 'apply_patch', { input: { diff: '--- /dev/null\n+++ b/src/new.ts\n@@\n+x\n--- a/src/old.ts  \n+++ /dev/null' } }),
    ]), 'ses_1', '/repo')
    expect(result).toEqual({ paths: ['src/new.ts', 'src/old.ts'], hasUnattributedMutations: false })
    // Inside /dev, /dev/null would be the path `null` if it were not dropped first.
    expect(projectSessionChangeAttribution(stateOf([
      tool('p1', 'apply_patch', { input: { diff: '--- /dev/null\n+++ b/src/new.ts' } }),
    ]), 'ses_1', '/dev')).toEqual({ paths: ['src/new.ts'], hasUnattributedMutations: false })
  })

  test('the metadata names paths too: its own keys, its file list, its file diff and its results', () => {
    const result = projectSessionChangeAttribution(stateOf([
      tool('p1', 'edit', {
        input: {},
        metadata: {
          filePath: 'src/meta.ts',
          files: [{ relativePath: 'src/listed.ts' }, 'src/ignored.ts', null],
          filediff: { file: 'src/diff.ts' },
          results: [{ filediff: { target_file: 'src/result.ts' } }, { filediff: 'src/no.ts' }],
        },
      }),
      tool('p2', 'write', {}, { input: { movePath: 'src/top-level.ts' }, metadata: { filename: 'src/top-meta.ts' } }),
    ]), 'ses_1', '/repo')
    expect(result).toEqual({
      paths: ['src/diff.ts', 'src/listed.ts', 'src/meta.ts', 'src/result.ts', 'src/top-level.ts', 'src/top-meta.ts'],
      hasUnattributedMutations: false,
    })
  })

  test('complete, completed and done count in any case; running and pending do not', () => {
    const result = projectSessionChangeAttribution(stateOf([
      tool('p1', 'edit', { status: 'DONE', input: { path: 'src/done.ts' } }),
      tool('p2', 'edit', { status: ' Complete ', input: { path: 'src/complete.ts' } }),
      tool('p3', 'edit', { status: 'running', input: { path: 'src/running.ts' } }),
      tool('p4', 'edit', { status: 'pending', input: { path: 'src/pending.ts' } }),
    ]), 'ses_1', '/repo')
    expect(result).toEqual({ paths: ['src/complete.ts', 'src/done.ts'], hasUnattributedMutations: false })
  })

  test('a revert marker that names no message hides nothing, and an empty one is ignored', () => {
    expect(projectSessionChangeAttribution(stateOf([
      tool('p1', 'edit', { input: { path: 'src/a.ts' } }),
    ], { revert: { messageID: 'msg_unknown' } } as Partial<Session>), 'ses_1', '/repo'))
      .toEqual({ paths: ['src/a.ts'], hasUnattributedMutations: false })
    expect(projectSessionChangeAttribution(stateOf([
      tool('p1', 'edit', { input: { path: 'src/a.ts' } }),
    ], { revert: { messageID: '' } } as Partial<Session>), 'ses_1', '/repo'))
      .toEqual({ paths: ['src/a.ts'], hasUnattributedMutations: false })
  })

  test('nothing changed is the one empty attribution, the same object each time', () => {
    const first = projectSessionChangeAttribution(stateOf([]), 'ses_1', '/repo')
    const second = projectSessionChangeAttribution(stateOf([]), '', '/repo')
    expect(first).toBe(second)
    expect(first).toEqual({ paths: [], hasUnattributedMutations: false })
  })

  test('equality compares the flag and every path in order; a missing left side equals an empty right side', () => {
    const empty = { paths: [], hasUnattributedMutations: false }
    expect(areSessionChangeAttributionsEqual(undefined, empty)).toBe(true)
    expect(areSessionChangeAttributionsEqual(undefined, { paths: [], hasUnattributedMutations: true })).toBe(false)
    expect(areSessionChangeAttributionsEqual(undefined, { paths: ['a'], hasUnattributedMutations: false })).toBe(false)
    expect(areSessionChangeAttributionsEqual(
      { paths: ['a'], hasUnattributedMutations: true },
      { paths: ['a'], hasUnattributedMutations: false },
    )).toBe(false)
    expect(areSessionChangeAttributionsEqual(
      { paths: ['a', 'b'], hasUnattributedMutations: false },
      { paths: ['a', 'c'], hasUnattributedMutations: false },
    )).toBe(false)
    expect(areSessionChangeAttributionsEqual(
      { paths: ['a', 'b'], hasUnattributedMutations: false },
      { paths: ['a', 'b'], hasUnattributedMutations: false },
    )).toBe(true)
    expect(areSessionChangeAttributionsEqual(
      { paths: ['a'], hasUnattributedMutations: false },
      { paths: ['a', 'b'], hasUnattributedMutations: false },
    )).toBe(false)
  })
})
