import { describe, expect, it } from 'vitest';
import { managedCursorWorkerEnv, managedGitProcessEnv } from './managed-process-env.js';

describe('managedCursorWorkerEnv', () => {
  it("adds what the worker reads to managed Git's list, and nothing else", () => {
    const env = Object.fromEntries([
      'PATH', 'HOME', 'https_proxy', 'NODE_EXTRA_CA_CERTS', 'CURSOR_RIPGREP_PATH', 'DEVRYAN_CURSOR_SETTING_SOURCES',
      'CURSOR_API_KEY', 'DEVRYAN_UI_PASSWORD', 'NODE_OPTIONS', 'SSH_AUTH_SOCK', 'ACME_INTERNAL_SETTING',
    ].map((name) => [name, 'made-up']));

    expect(Object.keys(managedGitProcessEnv(env))).toEqual(['PATH', 'HOME', 'https_proxy']);
    expect(Object.keys(managedCursorWorkerEnv(env))).toEqual([
      'PATH', 'HOME', 'https_proxy', 'NODE_EXTRA_CA_CERTS', 'CURSOR_RIPGREP_PATH', 'DEVRYAN_CURSOR_SETTING_SOURCES',
    ]);
  });
});
