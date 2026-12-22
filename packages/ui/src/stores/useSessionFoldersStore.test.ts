import { describe, expect, test } from 'bun:test';

import { useSessionFoldersStore, type SessionFolder } from './useSessionFoldersStore';
import { getSafeStorage } from './utils/safeStorage';

// Characterization (C17): pins what the session folders store does today,
// quirks included. Written to be recordable by the client conformance
// harness: no hooks, every test resets the store in its own body, folders are
// seeded through setState, and the persisted copy is read back only through
// the safe storage. With no window (the test environment), nothing is written
// to disk; the local copy is written by a 300 ms timer.

const FOLDERS_KEY = 'oc.sessions.folders';
const COLLAPSED_KEY = 'oc.sessions.folderCollapse';

const folder = (id: string, sessionIds: string[] = [], parentId: string | null = null): SessionFolder => ({
  id,
  name: `Folder ${id}`,
  sessionIds,
  createdAt: 1,
  parentId,
});

const reset = (foldersMap: Record<string, SessionFolder[]> = {}, collapsed: string[] = []) => {
  useSessionFoldersStore.setState({ foldersMap, collapsedFolderIds: new Set(collapsed) });
};

const folders = (scope: string) => useSessionFoldersStore.getState().getFoldersForScope(scope);

const sessionsOf = (scope: string) => Object.fromEntries(folders(scope).map((entry) => [entry.id, entry.sessionIds]));

const collapsed = () => [...useSessionFoldersStore.getState().collapsedFolderIds];

describe('session folders store characterization (C17)', () => {
  test('a new folder gets a drawn UUID, the clock, a trimmed name and no parent', () => {
    reset();
    const created = useSessionFoldersStore.getState().createFolder('/repo', '  Work  ');
    expect(created.id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
    expect(created.name).toBe('Work');
    expect(created.sessionIds).toEqual([]);
    expect(created.parentId).toBeNull();
    expect(typeof created.createdAt).toBe('number');
    expect(folders('/repo')).toEqual([created]);
  });

  test('a blank name becomes New folder and a parent is kept', () => {
    reset({ '/repo': [folder('f1')] });
    const created = useSessionFoldersStore.getState().createFolder('/repo', '   ', 'f1');
    expect(created.name).toBe('New folder');
    expect(created.parentId).toBe('f1');
    expect(folders('/repo').map((entry) => entry.id)).toEqual(['f1', created.id]);
  });

  test('an empty scope key is accepted by create but reads as no folders', () => {
    reset();
    useSessionFoldersStore.getState().createFolder('', 'Loose');
    expect(Object.keys(useSessionFoldersStore.getState().foldersMap)).toEqual(['']);
    expect(folders('')).toEqual([]);
  });

  test('a rename trims, and a blank name or an unknown scope is ignored', () => {
    reset({ '/repo': [folder('f1'), folder('f2')] });
    const store = useSessionFoldersStore.getState();
    store.renameFolder('/repo', 'f1', '  Renamed ');
    expect(folders('/repo').map((entry) => entry.name)).toEqual(['Renamed', 'Folder f2']);
    const before = useSessionFoldersStore.getState();
    store.renameFolder('/repo', 'f2', '   ');
    store.renameFolder('/other', 'f2', 'X');
    expect(useSessionFoldersStore.getState()).toBe(before);
  });

  test('renaming an unknown folder still writes a new folders map', () => {
    reset({ '/repo': [folder('f1')] });
    const before = useSessionFoldersStore.getState().foldersMap;
    useSessionFoldersStore.getState().renameFolder('/repo', 'missing', 'X');
    const after = useSessionFoldersStore.getState().foldersMap;
    expect(after).not.toBe(before);
    expect(after['/repo']).not.toBe(before['/repo']);
    expect(after['/repo']?.[0]).toBe(before['/repo']?.[0]);
  });

  test('deleting a folder deletes its sub-folders at every depth and their collapsed marks', () => {
    reset(
      { '/repo': [folder('root'), folder('child', [], 'root'), folder('grand', [], 'child'), folder('other')] },
      ['child', 'other', 'grand'],
    );
    useSessionFoldersStore.getState().deleteFolder('/repo', 'root');
    expect(folders('/repo').map((entry) => entry.id)).toEqual(['other']);
    expect(collapsed()).toEqual(['other']);
  });

  test('a sub-folder listed before its parent is still found by the repeated sweep', () => {
    reset({ '/repo': [folder('grand', [], 'child'), folder('child', [], 'root'), folder('root'), folder('keep')] });
    useSessionFoldersStore.getState().deleteFolder('/repo', 'root');
    expect(folders('/repo').map((entry) => entry.id)).toEqual(['keep']);
  });

  test('deleting with no collapsed folder leaves the collapsed set itself', () => {
    reset({ '/repo': [folder('f1')] }, ['elsewhere']);
    const before = useSessionFoldersStore.getState().collapsedFolderIds;
    useSessionFoldersStore.getState().deleteFolder('/repo', 'f1');
    expect(useSessionFoldersStore.getState().collapsedFolderIds).toBe(before);
    expect(folders('/repo')).toEqual([]);
    expect('/repo' in useSessionFoldersStore.getState().foldersMap).toBe(true);
  });

  test('adding a session moves it out of any other folder of the scope', () => {
    reset({ '/repo': [folder('f1', ['s1', 's2']), folder('f2', ['s3'])] });
    useSessionFoldersStore.getState().addSessionToFolder('/repo', 'f2', 's1');
    expect(sessionsOf('/repo')).toEqual({ f1: ['s2'], f2: ['s3', 's1'] });
  });

  test('adding a session already in the folder moves it to the end', () => {
    reset({ '/repo': [folder('f1', ['s1', 's2'])] });
    useSessionFoldersStore.getState().addSessionToFolder('/repo', 'f1', 's1');
    expect(sessionsOf('/repo')).toEqual({ f1: ['s2', 's1'] });
  });

  test('adding to an unknown folder only removes the session from the others', () => {
    reset({ '/repo': [folder('f1', ['s1'])] });
    useSessionFoldersStore.getState().addSessionToFolder('/repo', 'missing', 's1');
    expect(sessionsOf('/repo')).toEqual({ f1: [] });
  });

  test('adding with an empty argument or an unknown scope is ignored', () => {
    reset({ '/repo': [folder('f1', ['s1'])] });
    const before = useSessionFoldersStore.getState();
    before.addSessionToFolder('', 'f1', 's2');
    before.addSessionToFolder('/repo', '', 's2');
    before.addSessionToFolder('/repo', 'f1', '');
    before.addSessionToFolder('/other', 'f1', 's2');
    expect(useSessionFoldersStore.getState()).toBe(before);
  });

  test('adding many sessions drops empty ids and duplicates in first-seen order', () => {
    reset({ '/repo': [folder('f1', ['s1']), folder('f2', ['s2', 's9'])] });
    useSessionFoldersStore.getState().addSessionsToFolder('/repo', 'f1', ['s2', '', 's3', 's2', 's1']);
    expect(sessionsOf('/repo')).toEqual({ f1: ['s2', 's3', 's1'], f2: ['s9'] });
  });

  test('adding only empty ids or none is ignored', () => {
    reset({ '/repo': [folder('f1', ['s1'])] });
    const before = useSessionFoldersStore.getState();
    before.addSessionsToFolder('/repo', 'f1', ['', '']);
    before.addSessionsToFolder('/repo', 'f1', []);
    expect(useSessionFoldersStore.getState()).toBe(before);
  });

  test('removing a session from its folder, and nothing when it is in none', () => {
    reset({ '/repo': [folder('f1', ['s1', 's2']), folder('f2', ['s3'])] });
    const store = useSessionFoldersStore.getState();
    store.removeSessionFromFolder('/repo', 's1');
    expect(sessionsOf('/repo')).toEqual({ f1: ['s2'], f2: ['s3'] });
    const before = useSessionFoldersStore.getState();
    store.removeSessionFromFolder('/repo', 'nope');
    expect(useSessionFoldersStore.getState()).toBe(before);
  });

  test('removing many sessions touches only the folders that held one', () => {
    reset({ '/repo': [folder('f1', ['s1', 's2']), folder('f2', ['s3'])] });
    const untouched = folders('/repo')[1];
    useSessionFoldersStore.getState().removeSessionsFromFolders('/repo', ['s2', 's4', '']);
    expect(sessionsOf('/repo')).toEqual({ f1: ['s1'], f2: ['s3'] });
    expect(folders('/repo')[1]).toBe(untouched);
    const before = useSessionFoldersStore.getState();
    useSessionFoldersStore.getState().removeSessionsFromFolders('/repo', ['s4']);
    expect(useSessionFoldersStore.getState()).toBe(before);
  });

  test('a collapse toggles any id, folder or not', () => {
    reset({ '/repo': [folder('f1')] });
    const store = useSessionFoldersStore.getState();
    store.toggleFolderCollapse('f1');
    store.toggleFolderCollapse('not-a-folder');
    expect(collapsed()).toEqual(['f1', 'not-a-folder']);
    store.toggleFolderCollapse('f1');
    expect(collapsed()).toEqual(['not-a-folder']);
  });

  test('a cleanup keeps only existing sessions and leaves empty folders in a normal scope', () => {
    reset({ '/repo': [folder('f1', ['s1', 'gone']), folder('f2', ['gone2'])] }, ['f2']);
    useSessionFoldersStore.getState().cleanupSessions('/repo', new Set(['s1']));
    expect(sessionsOf('/repo')).toEqual({ f1: ['s1'], f2: [] });
    expect(collapsed()).toEqual(['f2']);
  });

  test('a cleanup in an archived scope prunes empty folders and their collapsed marks', () => {
    reset({ '__archived__:/repo': [folder('f1', ['s1', 'gone']), folder('f2', ['gone2']), folder('f3')] }, ['f2', 'f3', 'x']);
    useSessionFoldersStore.getState().cleanupSessions('__archived__:/repo', new Set(['s1']));
    expect(sessionsOf('__archived__:/repo')).toEqual({ f1: ['s1'] });
    expect(collapsed()).toEqual(['x']);
  });

  test('a cleanup that changes nothing keeps the state', () => {
    reset({ '/repo': [folder('f1', ['s1'])], '/empty': [] });
    const before = useSessionFoldersStore.getState();
    before.cleanupSessions('/repo', new Set(['s1']));
    before.cleanupSessions('/empty', new Set());
    before.cleanupSessions('', new Set());
    expect(useSessionFoldersStore.getState()).toBe(before);
  });

  test('the folder of a session is the first folder that lists it', () => {
    reset({ '/repo': [folder('f1', ['s1']), folder('f2', ['s1', 's2'])] });
    const store = useSessionFoldersStore.getState();
    expect(store.getSessionFolderId('/repo', 's1')).toBe('f1');
    expect(store.getSessionFolderId('/repo', 's2')).toBe('f2');
    expect(store.getSessionFolderId('/repo', 's3')).toBeNull();
    expect(store.getSessionFolderId('/other', 's1')).toBeNull();
    expect(store.getSessionFolderId('', 's1')).toBeNull();
  });

  test('changes reach the local copy only after the write timer', async () => {
    reset({ '/repo': [folder('f1', ['s1'])] });
    const storage = getSafeStorage();
    storage.removeItem(FOLDERS_KEY);
    storage.removeItem(COLLAPSED_KEY);
    useSessionFoldersStore.getState().toggleFolderCollapse('f1');
    useSessionFoldersStore.getState().renameFolder('/repo', 'f1', 'Saved');
    expect(storage.getItem(FOLDERS_KEY)).toBeNull();
    await new Promise((resolve) => setTimeout(resolve, 350));
    expect(JSON.parse(storage.getItem(FOLDERS_KEY)!)).toEqual({
      '/repo': [{ id: 'f1', name: 'Saved', sessionIds: ['s1'], createdAt: 1, parentId: null }],
    });
    expect(JSON.parse(storage.getItem(COLLAPSED_KEY)!)).toEqual(['f1']);
  });
});
