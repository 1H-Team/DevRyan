import { describe, expect, it } from 'vitest';

import os from 'node:os';
import path from 'node:path';
import { createSettingsHelpers, HIDDEN_MODEL_REFS_LIMIT } from './settings-helpers.js';
import { createSettingsNormalizationRuntime } from './settings-normalization-runtime.js';

const createTestHelpers = (overrides = {}) => createSettingsHelpers({
  normalizePathForPersistence: (value) => value,
  normalizeDirectoryPath: (value) => value,
  normalizeTunnelBootstrapTtlMs: (value) => value,
  normalizeTunnelSessionTtlMs: (value) => value,
  normalizeTunnelProvider: (value) => value,
  normalizeTunnelMode: (value) => value,
  normalizeOptionalPath: (value) => value,
  normalizeManagedRemoteTunnelHostname: (value) => value,
  normalizeManagedRemoteTunnelPresets: () => undefined,
  normalizeManagedRemoteTunnelPresetTokens: () => undefined,
  sanitizeTypographySizesPartial: () => undefined,
  normalizeStringArray: (input) => input,
  sanitizeModelRefs: () => undefined,
  sanitizeSkillCatalogs: () => undefined,
  sanitizeHiddenSkills: (input) => Array.isArray(input) ? input : undefined,
  sanitizeProjects: () => undefined,
  ...overrides,
});

describe('settings helpers', () => {
  it('persists only supported session retention actions on write and read-back', () => {
    const helpers = createTestHelpers();

    for (const sessionRetentionAction of ['archive', 'delete']) {
      const sanitized = helpers.sanitizeSettingsUpdate({
        sessionRetentionAction,
        autoDeleteEnabled: true,
      });
      expect(sanitized).toEqual({ sessionRetentionAction, autoDeleteEnabled: true });
      expect(helpers.formatSettingsResponse(sanitized)).toMatchObject({
        sessionRetentionAction,
        autoDeleteEnabled: true,
      });
    }

    expect(helpers.sanitizeSettingsUpdate({
      sessionRetentionAction: 'keep',
      autoDeleteEnabled: false,
    })).toEqual({ autoDeleteEnabled: false });
  });

  it('reports stored tunnel tokens without returning them', () => {
    const helpers = createTestHelpers({ normalizeManagedRemoteTunnelPresetTokens: (value) => value });
    const stored = {
      managedRemoteTunnelToken: 'fake-host-tunnel-token',
      managedRemoteTunnelPresetTokens: { production: 'fake-preset-tunnel-token' },
    };
    expect(helpers.sanitizeSettingsUpdate(stored)).toEqual(stored);
    const response = helpers.formatSettingsResponse(stored);
    expect(response.hasManagedRemoteTunnelToken).toBe(true);
    expect(JSON.stringify(response)).not.toContain('fake-');
  });

  it('keeps an empty lastDirectory so removing the last project forgets it', () => {
    const helpers = createTestHelpers();

    expect(helpers.sanitizeSettingsUpdate({ lastDirectory: '' })).toEqual({ lastDirectory: '' });
    expect(helpers.mergePersistedSettings({ lastDirectory: '/Users/tester/project' }, { lastDirectory: '' }))
      .toMatchObject({ lastDirectory: '' });
    expect(helpers.sanitizeSettingsUpdate({ lastDirectory: '/Users/tester/other' })).toEqual({ lastDirectory: '/Users/tester/other' });
    expect(helpers.sanitizeSettingsUpdate({ lastDirectory: 42 })).toEqual({});
  });

  it('accepts a non-negative theme catalog version', () => {
    const helpers = createTestHelpers();

    expect(helpers.sanitizeSettingsUpdate({ themeCatalogVersion: 2 })).toEqual({
      themeCatalogVersion: 2,
    });
    expect(helpers.sanitizeSettingsUpdate({ themeCatalogVersion: -1 })).toEqual({});
    expect(helpers.sanitizeSettingsUpdate({ themeCatalogVersion: 2.5 })).toEqual({});
  });

  it('accepts messageStreamTransport as a persisted shared setting', () => {
    const helpers = createTestHelpers();

    expect(helpers.sanitizeSettingsUpdate({ messageStreamTransport: 'ws' })).toEqual({
      messageStreamTransport: 'ws',
    });
    expect(helpers.sanitizeSettingsUpdate({ messageStreamTransport: 'sse' })).toEqual({
      messageStreamTransport: 'sse',
    });
    expect(helpers.sanitizeSettingsUpdate({ messageStreamTransport: 'auto' })).toEqual({
      messageStreamTransport: 'auto',
    });
  });

  it('accepts rationale-depth presets while keeping legacy values readable', () => {
    const helpers = createTestHelpers();

    for (const responseStylePreset of [
      'actions',
      'concise',
      'detailed',
      'mentor',
      'pushback',
      'noFiller',
      'matchEnergy',
      'warmPeer',
      'custom',
    ]) {
      expect(helpers.sanitizeSettingsUpdate({ responseStylePreset })).toEqual({ responseStylePreset });
    }
    expect(helpers.sanitizeSettingsUpdate({ responseStylePreset: 'provider' })).toEqual({});
  });

  it('rejects invalid messageStreamTransport values', () => {
    const helpers = createTestHelpers();

    expect(helpers.sanitizeSettingsUpdate({ messageStreamTransport: 'websocket' })).toEqual({});
  });

  it('accepts desktopLanAccessEnabled as a persisted shared setting', () => {
    const helpers = createTestHelpers();

    expect(helpers.sanitizeSettingsUpdate({ desktopLanAccessEnabled: true })).toEqual({
      desktopLanAccessEnabled: true,
    });
    expect(helpers.sanitizeSettingsUpdate({ desktopLanAccessEnabled: false })).toEqual({
      desktopLanAccessEnabled: false,
    });
  });

  it('accepts desktopKeepAwakeEnabled as a persisted shared setting', () => {
    const helpers = createTestHelpers();

    expect(helpers.sanitizeSettingsUpdate({ desktopKeepAwakeEnabled: true })).toEqual({
      desktopKeepAwakeEnabled: true,
    });
    expect(helpers.sanitizeSettingsUpdate({ desktopKeepAwakeEnabled: false })).toEqual({
      desktopKeepAwakeEnabled: false,
    });
    expect(helpers.sanitizeSettingsUpdate({ desktopKeepAwakeEnabled: 'true' })).toEqual({});
  });

  it('sanitizes Plan Ready notification preferences and templates', () => {
    const helpers = createTestHelpers();
    const result = helpers.sanitizeSettingsUpdate({
      notifyOnPlanReady: false,
      notificationTemplates: {
        planReady: { title: 'Review plan', message: '{last_message}' },
        completion: { title: 123, message: 'invalid' },
        unknown: { title: 'Unknown', message: 'Unknown' },
      },
    });

    expect(result).toEqual({
      notifyOnPlanReady: false,
      notificationTemplates: {
        planReady: { title: 'Review plan', message: '{last_message}' },
      },
    });
    expect(helpers.sanitizeSettingsUpdate({ notifyOnPlanReady: 'false' })).toEqual({});
  });

  it('sanitizes Permissions Needed preferences and templates', () => {
    const helpers = createTestHelpers();

    expect(helpers.sanitizeSettingsUpdate({
      notifyOnPermission: false,
      notificationTemplates: {
        permission: { title: 'Permissions needed', message: 'Folder: {last_message}' },
      },
    })).toEqual({
      notifyOnPermission: false,
      notificationTemplates: {
        permission: { title: 'Permissions needed', message: 'Folder: {last_message}' },
      },
    });
    expect(helpers.sanitizeSettingsUpdate({ notifyOnPermission: 'false' })).toEqual({});
  });

  it('accepts hiddenSkills as a persisted shared setting', () => {
    const helpers = createTestHelpers();
    const hiddenSkills = [
      {
        name: 'lint-helper',
        path: '/Users/example/.config/opencode/skills/lint-helper/SKILL.md',
        scope: 'user',
        source: 'opencode',
      },
    ];

    expect(helpers.sanitizeSettingsUpdate({ hiddenSkills })).toEqual({
      hiddenSkills,
    });
  });

  it('accepts hiddenModels as a persisted shared setting', () => {
    const hiddenModels = [
      { providerID: 'anthropic', modelID: 'claude-3-5-sonnet' },
      { providerID: 'openai', modelID: 'gpt-4o' },
    ];
    const calls = [];
    const helpers = createTestHelpers({
      sanitizeModelRefs: (input, limit) => {
        calls.push({ input, limit });
        return input === hiddenModels ? hiddenModels : undefined;
      },
    });

    expect(helpers.sanitizeSettingsUpdate({ hiddenModels })).toEqual({
      hiddenModels,
    });
    expect(calls).toContainEqual({ input: hiddenModels, limit: HIDDEN_MODEL_REFS_LIMIT });
  });

  it('keeps more than 64 distinct hidden model refs through the real sanitizer (save and read-back)', () => {
    const { sanitizeModelRefs } = createSettingsNormalizationRuntime({ os, path, processLike: process });
    const helpers = createTestHelpers({ sanitizeModelRefs });
    const hiddenModels = Array.from({ length: 150 }, (_, index) => ({ providerID: `p${index % 3}`, modelID: `m${index}` }));
    const saved = helpers.sanitizeSettingsUpdate({ hiddenModels });
    expect(saved.hiddenModels).toHaveLength(150);
    expect(helpers.sanitizeSettingsUpdate({ hiddenModels: [...saved.hiddenModels, { providerID: 'p9', modelID: 'extra' }] }).hiddenModels)
      .toHaveLength(151);
  });

  it('accepts non-negative integer model preference timestamps', () => {
    const helpers = createTestHelpers();

    expect(helpers.sanitizeSettingsUpdate({
      favoriteModelsUpdatedAt: 123,
      hiddenModelsUpdatedAt: 0,
    })).toEqual({
      favoriteModelsUpdatedAt: 123,
      hiddenModelsUpdatedAt: 0,
    });
  });

  it('rejects invalid model preference timestamps', () => {
    const helpers = createTestHelpers();

    expect(helpers.sanitizeSettingsUpdate({
      favoriteModelsUpdatedAt: -1,
      hiddenModelsUpdatedAt: 1.5,
    })).toEqual({});
  });

  it('persists the typed helper tuple and revision independently of notification and legacy Git fields', () => {
    const helpers = createTestHelpers();
    const helperModelSelection = { providerID: 'anthropic', modelID: 'chosen', revision: 'saved-revision' };
    expect(helpers.sanitizeSettingsUpdate({ helperModelSelection })).toEqual({ helperModelSelection });
    expect(helpers.sanitizeSettingsUpdate({ helperModelSelection: { ...helperModelSelection, variant: 'low' } }))
      .toEqual({ helperModelSelection: { ...helperModelSelection, variant: 'low' } });
    for (const invalid of [{ ...helperModelSelection, variant: '' }, { ...helperModelSelection, variant: 'two words' },
      { ...helperModelSelection, reasoning: 'low' }, { providerID: 'opencode', modelID: 'chosen' }]) {
      expect(helpers.sanitizeSettingsUpdate({ helperModelSelection: invalid })).toEqual({});
    }
  });

  it('accepts defaultPlanMode as a persisted shared setting', () => {
    const helpers = createTestHelpers();

    expect(helpers.sanitizeSettingsUpdate({ defaultPlanMode: true })).toEqual({
      defaultPlanMode: true,
    });
    expect(helpers.sanitizeSettingsUpdate({ defaultPlanMode: false })).toEqual({
      defaultPlanMode: false,
    });
    expect(helpers.sanitizeSettingsUpdate({ defaultPlanMode: 'true' })).toEqual({});
  });

  it('accepts mobileKeyboardMode as a persisted shared setting', () => {
    const helpers = createTestHelpers();

    expect(helpers.sanitizeSettingsUpdate({ mobileKeyboardMode: 'native' })).toEqual({
      mobileKeyboardMode: 'native',
    });
    expect(helpers.sanitizeSettingsUpdate({ mobileKeyboardMode: 'resize-content' })).toEqual({
      mobileKeyboardMode: 'resize-content',
    });
    expect(helpers.sanitizeSettingsUpdate({ mobileKeyboardMode: ' resize-content ' })).toEqual({
      mobileKeyboardMode: 'resize-content',
    });
  });

  it('rejects invalid mobileKeyboardMode values', () => {
    const helpers = createTestHelpers();

    expect(helpers.sanitizeSettingsUpdate({ mobileKeyboardMode: 'fixed-layout' })).toEqual({});
  });

  it('accepts local voice input provider values and rejects unknown providers', () => {
    const helpers = createTestHelpers();

    expect(helpers.sanitizeSettingsUpdate({ sttProvider: 'wasm' })).toEqual({ sttProvider: 'wasm' });
    expect(helpers.sanitizeSettingsUpdate({ sttProvider: 'remote-vendor' })).toEqual({});
  });

  it('sanitizes chat width and migrates the legacy wide layout setting', () => {
    const helpers = createTestHelpers();

    expect(helpers.sanitizeSettingsUpdate({ chatWidth: 1028 })).toEqual({ chatWidth: 1024 });
    expect(helpers.sanitizeSettingsUpdate({ chatWidth: 2000 })).toEqual({ chatWidth: 1408 });
    expect(helpers.sanitizeSettingsUpdate({ chatWidth: '1024' })).toEqual({});

    const migratedResponse = helpers.formatSettingsResponse({ wideChatLayoutEnabled: true });
    expect(migratedResponse.chatWidth).toBe(1024);
    expect(migratedResponse).not.toHaveProperty('wideChatLayoutEnabled');

    const persisted = helpers.mergePersistedSettings(
      { wideChatLayoutEnabled: true },
      { chatWidth: 1024 },
    );
    expect(persisted.chatWidth).toBe(1024);
    expect(persisted).not.toHaveProperty('wideChatLayoutEnabled');
  });
});
