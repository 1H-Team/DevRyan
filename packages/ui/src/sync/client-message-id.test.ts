import { describe, expect, spyOn, test } from 'bun:test';

import { createClientMessageId } from './client-message-id';

describe('createClientMessageId', () => {
  test('creates unique OpenCode-compatible IDs in sortable generation order', () => {
    const first = createClientMessageId('msg');
    const second = createClientMessageId('msg');

    expect(/^msg_[0-9a-f]{12}[0-9A-Za-z]{14}$/.test(first)).toBe(true);
    expect(/^msg_[0-9a-f]{12}[0-9A-Za-z]{14}$/.test(second)).toBe(true);
    expect(first === second).toBe(false);
    expect(first < second).toBe(true);
  });
});

describe('createClientMessageId characterization (CT1)', () => {
  test('the counter restarts at 1 when the timestamp changes', () => {
    const times = [1_000, 1_000, 2_000];
    const now = spyOn(Date, 'now').mockImplementation(() => times.shift() ?? 2_000);
    try {
      const hexOf = (id: string) => id.slice(4, 16);
      const sortable = (timestamp: number, counter: number) => (timestamp * 0x1000 + counter).toString(16).padStart(12, '0');
      expect(hexOf(createClientMessageId('msg'))).toBe(sortable(1_000, 1));
      expect(hexOf(createClientMessageId('msg'))).toBe(sortable(1_000, 2));
      expect(hexOf(createClientMessageId('prt'))).toBe(sortable(2_000, 1));
    } finally {
      now.mockRestore();
    }
  });
});
