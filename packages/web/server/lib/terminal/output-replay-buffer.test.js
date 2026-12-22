import { describe, expect, it } from 'vitest';

import {
  TERMINAL_OUTPUT_REPLAY_MAX_BYTES,
  appendTerminalOutputReplayChunk,
  createTerminalOutputReplayBuffer,
  listTerminalOutputReplayChunksSince,
  readTerminalOutputReplay,
} from './output-replay-buffer.js';

describe('terminal output replay buffer', () => {
  it('starts empty', () => {
    const bufferState = createTerminalOutputReplayBuffer();
    expect(bufferState).toMatchObject({ chunks: [], totalBytes: 0, nextId: 1 });
  });

  it('appends chunks with incrementing ids', () => {
    const bufferState = createTerminalOutputReplayBuffer();
    const first = appendTerminalOutputReplayChunk(bufferState, 'prompt> ');
    const second = appendTerminalOutputReplayChunk(bufferState, 'ls\r\n');

    expect(first).toEqual({ id: 1, data: 'prompt> ', bytes: 8 });
    expect(second).toEqual({ id: 2, data: 'ls\r\n', bytes: 4 });
  });

  it('lists chunks after a replay cursor', () => {
    const bufferState = createTerminalOutputReplayBuffer();
    appendTerminalOutputReplayChunk(bufferState, 'prompt> ');
    appendTerminalOutputReplayChunk(bufferState, 'ls\r\n');
    appendTerminalOutputReplayChunk(bufferState, 'file.txt\r\n');

    expect(listTerminalOutputReplayChunksSince(bufferState, 1).map((chunk) => chunk.data)).toEqual([
      'ls\r\n',
      'file.txt\r\n',
    ]);
  });

  it('trims old chunks beyond max bytes', () => {
    const bufferState = createTerminalOutputReplayBuffer();
    appendTerminalOutputReplayChunk(bufferState, '1234', 8);
    appendTerminalOutputReplayChunk(bufferState, '5678', 8);
    appendTerminalOutputReplayChunk(bufferState, '90', 8);

    expect(bufferState.chunks.map((chunk) => chunk.data)).toEqual(['5678', '90']);
    expect(bufferState.totalBytes).toBe(6);
  });

  it('trims oversized single chunks to the configured max bytes', () => {
    const bufferState = createTerminalOutputReplayBuffer();
    const chunk = appendTerminalOutputReplayChunk(bufferState, 'abcdefghij', 4);

    expect(chunk?.data).toBe('ghij');
    expect(chunk?.bytes).toBe(4);
    expect(bufferState.totalBytes).toBe(4);
  });

  it('does not split multibyte characters when trimming oversized chunks', () => {
    const bufferState = createTerminalOutputReplayBuffer();
    const chunk = appendTerminalOutputReplayChunk(bufferState, '🙂x', 2);

    expect(chunk?.data).toBe('x');
    expect(chunk?.bytes).toBe(1);
    expect(bufferState.totalBytes).toBe(1);
  });

  it('uses the default max bytes when not provided', () => {
    const bufferState = createTerminalOutputReplayBuffer();
    const chunk = appendTerminalOutputReplayChunk(bufferState, 'ok');

    expect(chunk?.bytes).toBe(2);
    expect(TERMINAL_OUTPUT_REPLAY_MAX_BYTES).toBe(64 * 1024);
  });

  it('tells a client that missed output it no longer has, and leaves one that did not alone', () => {
    const state = createTerminalOutputReplayBuffer();
    for (const data of ['1234', '5678', '90']) appendTerminalOutputReplayChunk(state, data, 8);
    expect(readTerminalOutputReplay(state, 1)).toEqual({ cut: false, chunks: [{ id: 2, data: '5678', bytes: 4 }, { id: 3, data: '90', bytes: 2 }] });
    expect(readTerminalOutputReplay(state, 3)).toEqual({ cut: false, chunks: [] });
    const missed = readTerminalOutputReplay(state, 0);
    expect(missed.cut).toBe(true);
    expect(missed.chunks.map((chunk) => chunk.id)).toEqual([2, 3]);
    // Asking changes nothing.
    expect(state.chunks[0].data).toBe('5678');
  });

  const cutAfter = (...lost) => {
    const state = createTerminalOutputReplayBuffer();
    for (const data of lost) appendTerminalOutputReplayChunk(state, data, 4096);
    appendTerminalOutputReplayChunk(state, 'k'.repeat(4096), 4096);
    const { chunks: [first], cut } = readTerminalOutputReplay(state);
    expect(cut).toBe(true);
    return first.data.slice(0, -4096);
  };
  const say = (text) => text.replaceAll('\x1b', '^');

  it('starts a cut replay with the modes of the output that is gone, however it was split', () => {
    const modes = '\x1b[?1049h\x1b[?1h\x1b=\x1b[?1002;1006h\x1b[?2004h\x1b[?25l';
    for (let at = 0; at <= modes.length; at += 1) {
      const prefix = say(cutAfter(modes.slice(0, at), modes.slice(at)));
      for (const on of ['?1047h', '?1h', '?1002h', '?1006h', '?2004h', '?25l']) expect(prefix).toContain(`^[${on}`);
      expect(prefix).toContain('^[?1000l');
      expect(prefix.endsWith('^=')).toBe(true);
    }
  });

  it('forgets modes that were switched off or reset', () => {
    for (const end of ['\x1b[?1049l\x1b[?1l\x1b[?2004l', '\x1bc']) {
      const prefix = say(cutAfter('\x1b[?1049h\x1b[?1h\x1b[?2004h', end));
      for (const off of ['?1047l', '?1l', '?2004l', '?25h']) expect(prefix).toContain(`^[${off}`);
    }
  });

  it('completes a sequence of which only the start is gone', () => {
    expect(say(cutAfter('text\x1b[38;5;'))).toMatch(/\^>\^\[38;5;$/);
    expect(say(cutAfter('text\x1b]0;tit'))).toMatch(/\^>\^\]0;tit$/);
    expect(say(cutAfter('text\x1b[31mred'))).toMatch(/\^>$/);
  });
});
