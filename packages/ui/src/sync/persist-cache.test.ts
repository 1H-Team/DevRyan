import { describe, expect, spyOn, test } from 'bun:test';
import type { Session, VcsInfo } from '@opencode-ai/sdk/v2/client';
import { getSafeStorage } from '@/stores/utils/safeStorage';
import {
  persistIcon,
  persistProjectMeta,
  persistSessions,
  persistVcs,
  readDirCache,
} from './persist-cache';
import type { ProjectMeta } from './types';

// Characterization (CT1): pins what the persisted directory caches do today.
// Without a window the safe storage is in memory; each test uses its own
// directory so no test reads another's keys.

const session = (id: string): Session => ({ id, title: id, time: { created: 1, updated: 1 } } as Session);

describe('persist-cache', () => {
  test('an unknown directory reads as all undefined', () => {
    expect(readDirCache('/persist-cache/unknown')).toEqual({
      vcs: undefined,
      projectMeta: undefined,
      icon: undefined,
      sessions: undefined,
    });
  });

  test('each cache round-trips through JSON under a key of the directory head and its hash', () => {
    const directory = '/Users/dev/project-alpha';
    const vcs = { branch: 'main' } as VcsInfo;
    const meta = { name: 'Alpha' } as ProjectMeta;
    persistVcs(directory, vcs);
    persistProjectMeta(directory, meta);
    persistIcon(directory, 'data:image/png;base64,AAAA');
    persistSessions(directory, [session('ses_1')]);

    expect(readDirCache(directory)).toEqual({
      vcs,
      projectMeta: meta,
      icon: 'data:image/png;base64,AAAA',
      sessions: [session('ses_1')],
    });
    const storage = getSafeStorage();
    expect(storage.getItem('oc.dir._Users_dev_p.gwqssm.vcs')).toBe('{"branch":"main"}');
    expect(storage.getItem('oc.dir._Users_dev_p.gwqssm.projectMeta')).toBe('{"name":"Alpha"}');
    expect(storage.getItem('oc.dir._Users_dev_p.gwqssm.icon')).toBe('"data:image/png;base64,AAAA"');
    expect(storage.getItem('oc.dir._Users_dev_p.gwqssm.sessions')).toBe(JSON.stringify([session('ses_1')]));
  });

  test('writing undefined removes the cache entry', () => {
    const directory = '/tmp/x';
    persistVcs(directory, { branch: 'feature' } as VcsInfo);
    persistIcon(directory, 'icon');
    persistProjectMeta(directory, { name: 'X' } as ProjectMeta);
    persistVcs(directory, undefined);
    persistIcon(directory, undefined);
    persistProjectMeta(directory, undefined);
    expect(getSafeStorage().getItem('oc.dir._tmp_x.o2wb75.vcs')).toBeNull();
    expect(readDirCache(directory).vcs).toBeUndefined();
    expect(readDirCache(directory).icon).toBeUndefined();
    expect(readDirCache(directory).projectMeta).toBeUndefined();
  });

  test('an empty or missing session list removes the sessions entry', () => {
    const directory = '/persist-cache/empty-sessions';
    persistSessions(directory, [session('ses_1')]);
    persistSessions(directory, []);
    expect(readDirCache(directory).sessions).toBeUndefined();
    persistSessions(directory, [session('ses_1')]);
    persistSessions(directory, undefined);
    expect(readDirCache(directory).sessions).toBeUndefined();
  });

  test('a list of at most 50 sessions is written in its own order', () => {
    const directory = '/persist-cache/fifty';
    const sessions = Array.from({ length: 50 }, (_, index) => session(`ses_${String(index).padStart(2, '0')}`)).reverse();
    sessions.unshift(sessions.pop() as Session);
    persistSessions(directory, sessions);
    expect(readDirCache(directory).sessions?.map((entry) => entry.id)).toEqual(sessions.map((entry) => entry.id));
  });

  test('a list over 50 keeps the 50 greatest ids, greatest first, without reordering the caller list', () => {
    const directory = '/persist-cache/capped';
    const sessions = Array.from({ length: 60 }, (_, index) => session(`ses_${String(index).padStart(2, '0')}`));
    const before = sessions.map((entry) => entry.id);
    persistSessions(directory, sessions);
    const persisted = readDirCache(directory).sessions?.map((entry) => entry.id);
    expect(persisted).toHaveLength(50);
    expect(persisted?.[0]).toBe('ses_59');
    expect(persisted?.[49]).toBe('ses_10');
    expect(sessions.map((entry) => entry.id)).toEqual(before);
  });

  test('ids compare by code units when capping', () => {
    const directory = '/persist-cache/code-units';
    const sessions = [
      ...Array.from({ length: 50 }, (_, index) => session(`ses_${String(index).padStart(2, '0')}`)),
      session('ses_B'),
      session('ses_a'),
    ];
    persistSessions(directory, sessions);
    const persisted = readDirCache(directory).sessions?.map((entry) => entry.id);
    expect(persisted?.slice(0, 2)).toEqual(['ses_a', 'ses_B']);
    expect(persisted).not.toContain('ses_01');
  });

  test('an unparsable entry and an empty string read as undefined', () => {
    const directory = '/tmp/x';
    getSafeStorage().setItem('oc.dir._tmp_x.o2wb75.sessions', '{not json');
    getSafeStorage().setItem('oc.dir._tmp_x.o2wb75.icon', '');
    expect(readDirCache(directory).sessions).toBeUndefined();
    expect(readDirCache(directory).icon).toBeUndefined();
  });

  test('a storage write that throws is ignored', () => {
    const directory = '/persist-cache/quota';
    const setItem = spyOn(getSafeStorage(), 'setItem').mockImplementation(() => {
      throw new Error('QuotaExceededError');
    });
    try {
      expect(() => persistVcs(directory, { branch: 'main' } as VcsInfo)).not.toThrow();
    } finally {
      setItem.mockRestore();
    }
    expect(readDirCache(directory).vcs).toBeUndefined();
  });

  test('a storage read that throws reads as undefined', () => {
    const directory = '/persist-cache/read-throws';
    persistIcon(directory, 'icon');
    const getItem = spyOn(getSafeStorage(), 'getItem').mockImplementation(() => {
      throw new Error('SecurityError');
    });
    try {
      expect(readDirCache(directory).icon).toBeUndefined();
    } finally {
      getItem.mockRestore();
    }
    expect(readDirCache(directory).icon).toBe('icon');
  });
});
