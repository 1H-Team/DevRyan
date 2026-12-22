import crypto from 'node:crypto';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';

import { createProjectIdFromPath } from '../projects/project-id.js';
import { createSettingsRuntime } from './settings-runtime.js';

const createRuntime = (initialSettings, { projectIconStore } = {}) => {
  const settingsPath = '/tmp/devryan/settings.json';
  const writtenFiles = new Map();
  let settings = { ...initialSettings };

  const fsPromises = {
    readFile: vi.fn(async (filePath) => {
      if (filePath === settingsPath) {
        return JSON.stringify(settings);
      }
      const value = writtenFiles.get(filePath);
      if (typeof value === 'string') {
        return value;
      }
      const error = new Error('missing file');
      error.code = 'ENOENT';
      throw error;
    }),
    writeFile: vi.fn(async (filePath, value) => {
      writtenFiles.set(filePath, value);
    }),
    rename: vi.fn(async (from, to) => {
      const value = writtenFiles.get(from);
      writtenFiles.delete(from);
      writtenFiles.set(to, value);
      if (to === settingsPath) {
        settings = JSON.parse(value);
      }
    }),
    mkdir: vi.fn(async () => {}),
    readdir: vi.fn(async () => {
      const error = new Error('missing directory');
      error.code = 'ENOENT';
      throw error;
    }),
    access: vi.fn(async () => {
      const error = new Error('missing file');
      error.code = 'ENOENT';
      throw error;
    }),
    rm: vi.fn(async () => {}),
    stat: vi.fn(async () => {
      const error = new Error('operation not permitted');
      error.code = 'EPERM';
      throw error;
    }),
  };

  const runtime = createSettingsRuntime({
    fsPromises,
    path,
    crypto,
    SETTINGS_FILE_PATH: settingsPath,
    sanitizeProjects: (projects) => Array.isArray(projects) ? projects : undefined,
    sanitizeSettingsUpdate: (changes) => changes && typeof changes === 'object' ? { ...changes } : {},
    mergePersistedSettings: (current, changes) => ({ ...current, ...changes }),
    normalizeSettingsPaths: (value) => ({ settings: value, changed: false }),
    normalizeStringArray: (value) => Array.isArray(value) ? value : [],
    formatSettingsResponse: (value) => value,
    resolveDirectoryCandidate: (value) => value,
    normalizeManagedRemoteTunnelHostname: (value) => value,
    normalizeManagedRemoteTunnelPresets: (value) => value,
    normalizeManagedRemoteTunnelPresetTokens: (value) => value,
    syncManagedRemoteTunnelConfigWithPresets: vi.fn(async () => {}),
    upsertManagedRemoteTunnelToken: vi.fn(async () => {}),
    projectIconStore,
  });

  return { runtime, fsPromises, getSettings: () => settings };
};

describe('settings runtime', () => {
  it('holds new operations while an admitted migrating read finishes all writes', async () => {
    const { runtime, fsPromises } = createRuntime({});
    const read = fsPromises.readFile.getMockImplementation();
    const started = Promise.withResolvers(), release = Promise.withResolvers();
    fsPromises.readFile.mockImplementationOnce(async (...args) => {
      started.resolve(); await release.promise; return read(...args);
    });
    const reading = runtime.readSettingsFromDiskMigrated();
    await started.promise;
    const draining = runtime.holdForCheckpoint();
    expect(runtime.holdForCheckpoint()).toBe(draining);
    let drained = false; void draining.then(() => { drained = true; });
    await expect(runtime.readSettingsFromDiskMigrated()).rejects.toMatchObject({ code: 'settings_checkpoint_held' });
    await expect(runtime.persistSettings({ chatWidth: 500 })).rejects.toMatchObject({ code: 'settings_checkpoint_held' });
    await expect(runtime.writeSettingsToDisk({})).rejects.toMatchObject({ code: 'settings_checkpoint_held' });
    expect(drained).toBe(false);
    release.resolve(); await reading; await draining;
    expect(fsPromises.rename).toHaveBeenCalled();
    expect(drained).toBe(true);
  });

  it('keeps checkpoint held when an admitted durable write fails', async () => {
    const { runtime, fsPromises } = createRuntime({});
    const started = Promise.withResolvers(), release = Promise.withResolvers();
    fsPromises.rename.mockImplementationOnce(async () => {
      started.resolve(); await release.promise;
      throw Object.assign(new Error('disk full'), { code: 'ENOSPC' });
    });
    const writing = runtime.persistSettings({ chatWidth: 500 });
    await started.promise;
    const draining = runtime.holdForCheckpoint();
    const checks = [expect(writing).rejects.toMatchObject({ code: 'ENOSPC' }),
      expect(draining).rejects.toMatchObject({ code: 'ENOSPC' })];
    release.resolve(); await Promise.all(checks);
    await expect(runtime.persistSettings({ chatWidth: 700 })).rejects.toMatchObject({ code: 'settings_checkpoint_held' });
    expect(runtime.holdForCheckpoint()).toBe(draining);
  });

  it('updateSettings changes the file under the same lock as persistSettings, and only a file it could read', async () => {
    const { runtime, fsPromises, getSettings } = createRuntime({ chatWidth: 1, desktopHosts: [] });
    const [result] = await Promise.all([
      runtime.updateSettings(async (settings) => { await Promise.resolve(); settings.desktopHosts = ['a']; return 'done'; }),
      runtime.persistSettings({ chatWidth: 2 }),
    ]);
    expect(result).toBe('done');
    expect(getSettings()).toMatchObject({ chatWidth: 2, desktopHosts: ['a'] });
    await expect(runtime.updateSettings(() => { throw new Error('no'); })).rejects.toThrow('no');
    fsPromises.readFile.mockResolvedValueOnce('{ half');
    await expect(runtime.updateSettings((settings) => { settings.chatWidth = 3; })).rejects.toMatchObject({ code: 'settings_unreadable' });
    expect(getSettings()).toMatchObject({ chatWidth: 2, desktopHosts: ['a'] });
    fsPromises.readFile.mockRejectedValueOnce(Object.assign(new Error('missing'), { code: 'ENOENT' }));
    await runtime.updateSettings((settings) => { settings.chatWidth = 4; });
    expect(getSettings()).toEqual({ chatWidth: 4 });
  });

  it('recovers its write chain after a failed save so later saves still persist', async () => {
    const { runtime, fsPromises } = createRuntime({});
    vi.spyOn(console, 'warn').mockImplementation(() => {});
    fsPromises.rename.mockRejectedValueOnce(Object.assign(new Error('disk full'), { code: 'ENOSPC' }));

    await expect(runtime.persistSettings({ chatWidth: 500 })).rejects.toMatchObject({ code: 'ENOSPC' });
    await expect(runtime.persistSettings({ chatWidth: 700 })).resolves.toMatchObject({ chatWidth: 700 });
    expect(await runtime.readSettingsFromDisk()).toMatchObject({ chatWidth: 700 });
    await expect(runtime.holdForCheckpoint()).resolves.toBeUndefined();
  });

  it('removes its temporary file when a settings write fails', async () => {
    const { runtime, fsPromises } = createRuntime({});
    fsPromises.rename.mockRejectedValueOnce(Object.assign(new Error('disk full'), { code: 'ENOSPC' }));
    vi.spyOn(console, 'warn').mockImplementation(() => {});

    await expect(runtime.writeSettingsToDisk({ themeId: 'x' })).rejects.toMatchObject({ code: 'ENOSPC' });

    const temporary = fsPromises.writeFile.mock.calls.at(-1)[0];
    expect(temporary).toMatch(/^\/tmp\/devryan\/settings\.json\.tmp-\d+-\d+-[a-z0-9]+$/);
    expect(fsPromises.rm).toHaveBeenCalledWith(temporary, { force: true });
  });

  it('sweeps only stale leaked settings temporary files, once per runtime', async () => {
    const { runtime, fsPromises } = createRuntime({});
    const entry = (name, isFile = true) => ({ name, isFile: () => isFile });
    const directory = '/tmp/devryan';
    fsPromises.readdir.mockImplementation(async (target) => {
      if (target !== directory) throw Object.assign(new Error('missing directory'), { code: 'ENOENT' });
      return [
        entry('settings.json.tmp-11-1-stale1'),
        entry('settings.json.tmp-12-2-fresh1'),
        entry('settings.json.tmp-13-3-dir001', false),
        entry('other.json.tmp-14-4-other1'),
      ];
    });
    fsPromises.stat.mockImplementation(async (target) => ({
      mtimeMs: target.endsWith('stale1') ? Date.now() - 2 * 24 * 60 * 60 * 1000 : Date.now(),
    }));

    await runtime.writeSettingsToDisk({ themeId: 'a' });
    await runtime.writeSettingsToDisk({ themeId: 'b' });

    const removed = fsPromises.rm.mock.calls.map(([target]) => target);
    expect(removed).toEqual([path.join(directory, 'settings.json.tmp-11-1-stale1')]);
    expect(fsPromises.readdir.mock.calls.filter(([target]) => target === directory)).toHaveLength(1);
  });

  it('restores manifest-backed project icon metadata while reading settings after an update', async () => {
    const projectPath = '/tmp/project';
    const project = { id: createProjectIdFromPath(projectPath), path: projectPath, iconImage: null };
    const restoredIcon = { mime: 'image/png', updatedAt: 1234, source: 'custom' };
    const projectIconStore = {
      reconcileProjects: vi.fn(async (projects) => ({
        projects: projects.map((entry) => ({ ...entry, iconImage: restoredIcon })),
        changed: true,
      })),
    };
    const { runtime } = createRuntime({ projects: [project], activeProjectId: project.id }, { projectIconStore });

    const updated = await runtime.readSettingsFromDiskMigrated();

    expect(projectIconStore.reconcileProjects).toHaveBeenCalledWith([project]);
    expect(updated.projects[0].iconImage).toEqual(restoredIcon);
  });

  it('migrates legacy Default IDs to dedicated DevRyan theme IDs once', async () => {
    const { runtime } = createRuntime({
      themeId: 'onedarkpro-light',
      themeVariant: 'light',
      lightThemeId: 'onedarkpro-light',
      darkThemeId: 'carbonfox-dark',
    });

    const updated = await runtime.readSettingsFromDiskMigrated();

    expect(updated).toMatchObject({
      themeId: 'devryan-default-light',
      lightThemeId: 'devryan-default-light',
      darkThemeId: 'devryan-default-dark',
      themeCatalogVersion: 3,
    });
  });

  it('migrates removed theme IDs from the previous catalog version', async () => {
    const { runtime } = createRuntime({
      themeId: 'onedarkpro-light',
      themeVariant: 'light',
      lightThemeId: 'onedarkpro-light',
      darkThemeId: 'onedarkpro-dark',
      themeCatalogVersion: 2,
    });

    const updated = await runtime.readSettingsFromDiskMigrated();

    expect(updated).toMatchObject({
      themeId: 'devryan-default-light',
      lightThemeId: 'devryan-default-light',
      darkThemeId: 'devryan-default-dark',
      themeCatalogVersion: 3,
    });
  });

  it('uses the dedicated Default IDs when expanding legacy single-theme settings', async () => {
    const { runtime } = createRuntime({ themeVariant: 'dark' });

    const updated = await runtime.readSettingsFromDiskMigrated();

    expect(updated.lightThemeId).toBe('devryan-default-light');
    expect(updated.darkThemeId).toBe('devryan-default-dark');
  });

  it('migrates the legacy wide chat layout setting to a numeric width', async () => {
    const { runtime } = createRuntime({ wideChatLayoutEnabled: true });

    const updated = await runtime.readSettingsFromDiskMigrated();

    expect(updated.chatWidth).toBe(1024);
    expect(updated).not.toHaveProperty('wideChatLayoutEnabled');
  });

  it('migrates legacy lastDirectory without statting the protected path', async () => {
    const projectPath = '/Users/test/Documents/LegacyProject';
    const projectId = createProjectIdFromPath(projectPath);
    const { runtime, fsPromises } = createRuntime({ lastDirectory: projectPath });

    const updated = await runtime.readSettingsFromDiskMigrated();

    expect(updated.projects).toEqual([
      {
        id: projectId,
        path: projectPath,
        addedAt: expect.any(Number),
        lastOpenedAt: expect.any(Number),
      },
    ]);
    expect(updated.activeProjectId).toBe(projectId);
    expect(fsPromises.stat).not.toHaveBeenCalled();
  });

  it('does not turn a forgotten (empty) lastDirectory back into a project', async () => {
    const { runtime } = createRuntime({ lastDirectory: '', projects: [] });

    const updated = await runtime.readSettingsFromDiskMigrated();

    expect(updated.projects).toEqual([]);
    expect(updated.activeProjectId).toBeUndefined();
  });

  it('does not stat existing project paths when saving unrelated settings', async () => {
    const projectPath = '/Users/test/Documents/ProtectedProject';
    const projectId = createProjectIdFromPath(projectPath);
    const { runtime, fsPromises } = createRuntime({
      projects: [{ id: projectId, path: projectPath, addedAt: 1, lastOpenedAt: 1 }],
      activeProjectId: projectId,
    });

    const updated = await runtime.persistSettings({ themeId: 'dark-default' });

    expect(updated.projects).toEqual([{ id: projectId, path: projectPath, addedAt: 1, lastOpenedAt: 1 }]);
    expect(updated.themeId).toBe('dark-default');
    expect(fsPromises.stat).not.toHaveBeenCalled();
  });

  it('adds Plan Ready notification defaults without replacing customized templates', async () => {
    const completion = { title: 'Custom completion', message: 'Finished {session_name}' };
    const question = { title: 'Custom question', message: '{last_message}' };
    const { runtime } = createRuntime({
      notifyOnCompletion: false,
      notificationTemplates: { completion, question },
    });

    const updated = await runtime.readSettingsFromDiskMigrated();

    expect(updated.notifyOnPlanReady).toBe(true);
    expect(updated.notifyOnCompletion).toBe(false);
    expect(updated.notifyOnSubtasks).toBe(false);
    expect(updated.notificationTemplates).toMatchObject({
      completion,
      question,
      planReady: { title: 'Plan ready', message: 'A plan is ready for review' },
    });
  });

  it.each([
    { title: '{agent_name} is ready', message: '{model_name} completed the task' },
    { title: '{agent_name} is ready', message: '{last_message}' },
  ])('migrates the exact legacy completion template $title / $message', async (completion) => {
    const { runtime } = createRuntime({
      notificationTemplates: { completion },
    });

    const updated = await runtime.readSettingsFromDiskMigrated();

    expect(updated.notificationTemplates.completion).toEqual({
      title: 'Session complete',
      message: '{session_name} is ready to review',
    });
  });

  it('preserves an existing subagent preference and customized completion template', async () => {
    const completion = { title: 'Build is done.', message: '{session_name} has completed' };
    const { runtime } = createRuntime({
      notifyOnSubtasks: true,
      notificationTemplates: { completion },
    });

    const updated = await runtime.readSettingsFromDiskMigrated();

    expect(updated.notifyOnSubtasks).toBe(true);
    expect(updated.notificationTemplates.completion).toEqual(completion);
  });
});
