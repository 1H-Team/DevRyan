// Toy tests of the replayer's persisted store (toy-stored.mjs, package
// C17): the replayer's self-test records them and replays the recording. Each
// test starts from the state the one before left, so a case replayed alone is
// seeded, and the seed's own write to the storage is no effect of the case.
// The shell module the store imports is loaded first, by this file, so the
// store's module loads with the shell already there (package C17).
import { describe, expect, test } from 'bun:test';
import { shellStorage } from './toy-shell.mjs';
import { notesStore } from './toy-stored.mjs';

describe('toy persisted', () => {
  test('every set writes the state to the storage the module took while it loaded', () => {
    notesStore.getState().add('a');
    expect(notesStore.getState().notes).toEqual(['a']);
    expect(shellStorage.name).toBe('shell');
  });

  test('a case replayed alone is seeded through the persisting setState, and only its own writes are effects', () => {
    notesStore.getState().add('b');
    expect(notesStore.getState().notes).toEqual(['a', 'b']);
  });

  test('a set that changes nothing still writes', () => {
    notesStore.setState({ notes: ['c'] });
    notesStore.getState().clear();
    notesStore.getState().clear();
    expect(notesStore.getState().notes).toEqual([]);
  });
});
