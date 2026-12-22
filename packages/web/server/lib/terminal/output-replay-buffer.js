import { createTerminalModes, terminalModesPrefix, trackTerminalModes } from './terminal-modes.js';

// Intentional divergence from upstream: trimming an oversized replay chunk walks code points from the
// end so it never splits a UTF-8 sequence, trading constant-time byte slicing for correctness.
export const TERMINAL_OUTPUT_REPLAY_MAX_BYTES = 64 * 1024;

const trimTerminalOutputChunkToMaxBytes = (data, maxBytes) => {
  if (typeof data !== 'string' || data.length === 0) {
    return '';
  }

  const bytes = Buffer.byteLength(data, 'utf8');
  if (bytes <= maxBytes) {
    return data;
  }

  const kept = [];
  let trimmedBytes = 0;
  const characters = Array.from(data);
  for (let index = characters.length - 1; index >= 0; index -= 1) {
    const character = characters[index];
    const characterBytes = Buffer.byteLength(character, 'utf8');
    if (trimmedBytes + characterBytes > maxBytes) {
      break;
    }
    kept.push(character);
    trimmedBytes += characterBytes;
  }

  return kept.reverse().join('');
};

export const createTerminalOutputReplayBuffer = () => ({
  chunks: [],
  totalBytes: 0,
  nextId: 1,
  // The newest chunk of which anything was thrown away, and the modes at the place where the kept output starts.
  lostThroughId: 0,
  modes: createTerminalModes(),
});

export const appendTerminalOutputReplayChunk = (bufferState, data, maxBytes = TERMINAL_OUTPUT_REPLAY_MAX_BYTES) => {
  if (!bufferState || typeof bufferState !== 'object') {
    return null;
  }

  if (typeof data !== 'string' || data.length === 0) {
    return null;
  }

  const id = bufferState.nextId;
  const keptData = trimTerminalOutputChunkToMaxBytes(data, maxBytes);
  const bytes = Buffer.byteLength(keptData, 'utf8');
  bufferState.nextId += 1;
  bufferState.totalBytes += bytes;

  while (bufferState.totalBytes > maxBytes && bufferState.chunks.length > 0) {
    const removedChunk = bufferState.chunks.shift();
    bufferState.totalBytes -= removedChunk.bytes;
    bufferState.lostThroughId = removedChunk.id;
    trackTerminalModes(bufferState.modes, removedChunk.data);
  }

  if (keptData.length < data.length) {
    bufferState.lostThroughId = id;
    trackTerminalModes(bufferState.modes, data.slice(0, data.length - keptData.length));
  }

  const chunk = { id, data: keptData, bytes };
  bufferState.chunks.push(chunk);
  return chunk;
};

/**
 * What a client that has everything up to `lastSeenId` still needs. `cut` says that it missed output which is no
 * longer here; the first chunk then begins with the modes in force at that place.
 */
export const readTerminalOutputReplay = (bufferState, lastSeenId = 0) => {
  const chunks = listTerminalOutputReplayChunksSince(bufferState, lastSeenId);
  const cut = lastSeenId < bufferState.lostThroughId;
  if (cut && chunks.length > 0) {
    chunks[0] = { ...chunks[0], data: terminalModesPrefix(bufferState.modes) + chunks[0].data };
  }
  return { chunks, cut };
};

export const listTerminalOutputReplayChunksSince = (bufferState, lastSeenId = 0) => {
  if (!bufferState || typeof bufferState !== 'object' || !Array.isArray(bufferState.chunks)) {
    return [];
  }

  return bufferState.chunks.filter((chunk) => chunk.id > lastSeenId);
};
