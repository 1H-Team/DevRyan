import { describe, expect, it } from 'vitest';
import { managedCursorWorkerEnv, managedGitProcessEnv } from './managed-process-env.js';

describe('managedGitProcessEnv', () => {
  it("keeps the paths of a company's certificate authority, for Git and for managed commands", () => {
    const names = ['NODE_EXTRA_CA_CERTS', 'REQUESTS_CA_BUNDLE', 'PIP_CERT', 'SSL_CERT_FILE', 'SSL_CERT_DIR', 'CURL_CA_BUNDLE'];
    const env = Object.fromEntries([...names, 'npm_config_registry', 'PIP_INDEX_URL'].map((name) => [name, '/made-up']));

    expect(Object.keys(managedGitProcessEnv(env))).toEqual(names);
  });
});

describe('managedCursorWorkerEnv', () => {
  it("adds what the worker reads to managed Git's list, and nothing else", () => {
    const env = Object.fromEntries([
      'PATH', 'HOME', 'https_proxy', 'NODE_EXTRA_CA_CERTS', 'CURSOR_RIPGREP_PATH', 'DEVRYAN_CURSOR_SETTING_SOURCES',
      'CURSOR_API_KEY', 'DEVRYAN_UI_PASSWORD', 'NODE_OPTIONS', 'SSH_AUTH_SOCK', 'ACME_INTERNAL_SETTING',
    ].map((name) => [name, 'made-up']));

    expect(Object.keys(managedGitProcessEnv(env))).toEqual(['PATH', 'HOME', 'https_proxy', 'NODE_EXTRA_CA_CERTS']);
    expect(Object.keys(managedCursorWorkerEnv(env))).toEqual([
      'PATH', 'HOME', 'https_proxy', 'NODE_EXTRA_CA_CERTS', 'CURSOR_RIPGREP_PATH', 'DEVRYAN_CURSOR_SETTING_SOURCES',
    ]);
  });
});
