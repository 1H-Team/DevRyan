// Characterization tests of the assistant text flattener (C29, decision CD5):
// they pin what the copy-text test leaves out: the content fallback, parts
// that are not text, blank parts, and blank lines inside one part.
import { describe, expect, test } from 'bun:test'
import type { Part } from '@opencode-ai/sdk/v2'

import { flattenAssistantTextParts } from './messageText'

describe('flattenAssistantTextParts', () => {
  test('reads text, else content, trims each part and collapses blank lines', () => {
    const parts = [
      { type: 'text', text: '  first\n\n\n  second  ' },
      { type: 'reasoning', text: 'hidden' },
      null,
      { type: 'text', content: 'from content' },
      { type: 'text', text: '', content: 'content after empty text' },
      { type: 'text', text: '   ' },
      { type: 'tool', text: 'tool text' },
      { type: 'text', text: 'line\n \t\n \nlast' },
    ] as unknown as Part[]
    expect(flattenAssistantTextParts(parts)).toBe('first\n  second\nfrom content\ncontent after empty text\nline\nlast')
    expect(flattenAssistantTextParts([])).toBe('')
    expect(flattenAssistantTextParts([{ type: 'text' }] as unknown as Part[])).toBe('')
  })

  test('text wins over content, and a blank last part adds no separator', () => {
    expect(flattenAssistantTextParts([
      { type: 'text', text: 'text wins', content: 'content loses' },
      { type: 'text', text: '  ', content: '' },
    ] as unknown as Part[])).toBe('text wins')
  })
})
