// Toy tests of the replayer's persisted store (toy-stored.mjs, package
// C17): the replayer's self-test records them and replays the recording. Each
// test starts from the state the one before left, so a case replayed alone is
// seeded, and the seed's own write to the storage is no effect of the case.
// The shell module the store imports is loaded first, by this file, so the
// store's module loads with the shell already there (package C17). The test
// stores a copy in the storage before the store's module loads, which it
// hydrates from (package C23).
import { describe, expect, test } from 'bun:test';
import { storeBeforeOpen } from './toy-loaded-host.mjs';
import { label } from './toy-relay.mjs';
import { addNoteViaRef } from './toy-store-host.mjs';
import { shellStorage } from './toy-shell.mjs';

storeBeforeOpen('toy-persisted', 'notes', JSON.stringify({ notes: [' x ', ''], version: 1 }));
const { notesStore } = await import('./toy-stored.mjs');

describe('toy persisted', () => {
  test('every set writes the state to the storage the module took while it loaded, which held the stored copy merged (package C23)', () => {
    expect(notesStore.getState().notes).toEqual(['x']);
    notesStore.getState().add('a');
    expect(notesStore.getState().notes).toEqual(['x', 'a']);
    expect(shellStorage.name).toBe('shell');
  });

  test('a case replayed alone is seeded through the persisting setState, and only its own writes are effects', () => {
    notesStore.getState().add('b');
    expect(notesStore.getState().notes).toEqual(['x', 'a', 'b']);
  });

  test('a set that changes nothing still writes', () => {
    notesStore.setState({ notes: ['c'] });
    notesStore.getState().clear();
    notesStore.getState().clear();
    expect(notesStore.getState().notes).toEqual([]);
  });

  // Package C34: the store the module handed a port while it loaded is its store wrapper, so a module no family maps
  // calling its action through that ref is a pass-through call of the family (its line flagged state-moved), not family
  // code outside any chain (the whole case flagged outside-chain): the relay case beside it stays recorded.
  test('an action called through the store the module handed a port while it loaded is a pass-through call (unrecordable: state-moved), the relay case stays recorded', () => {
    notesStore.getState().add('own');
    expect(label(' ref ')).toEqual({ text: 'ref', units: 5 });
    addNoteViaRef('via');
    expect(notesStore.getState().notes).toEqual(['own', 'via']);
  });
});
