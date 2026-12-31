import crypto from 'node:crypto';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import express from 'express';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import request from '../../test-supertest.js';
import { runWithRequestPrincipal } from '../multi-user/request-context.js';
import { registerFsRoutes } from './routes.js';

const SERVER_ONLY = ['ACME_INTERNAL_SETTING', 'DEVRYAN_UI_PASSWORD', 'SSH_AUTH_SOCK', 'OPENAI_API_KEY'];
let root;

beforeEach(async () => {
  root = await fs.promises.realpath(await fs.promises.mkdtemp(path.join(os.tmpdir(), 'devryan-managed-exec-')));
  for (const name of SERVER_ONLY) vi.stubEnv(name, 'made-up');
  vi.stubEnv('SHELL', '/bin/sh');
  vi.stubEnv('NODE_EXTRA_CA_CERTS', '/made-up/ca.pem');
  for (const name of ['https_proxy', 'http_proxy']) vi.stubEnv(name, 'http://127.0.0.1:9');
});

afterEach(async () => {
  vi.unstubAllEnvs();
  await fs.promises.rm(root, { recursive: true, force: true });
});

const createApp = (principal) => {
  const app = express();
  app.use(express.json());
  app.use((_req, _res, next) => runWithRequestPrincipal(principal, next));
  registerFsRoutes(app, {
    os, path, spawn, crypto,
    fsPromises: fs.promises,
    normalizeDirectoryPath: (value) => value,
    resolveProjectDirectory: async () => ({ directory: root }),
    buildAugmentedPath: () => `${process.env.PATH}:/made-up/augmented`,
    resolveGitBinaryForSpawn: () => 'git',
    devryanUserConfigRoot: path.join(root, 'config'),
  });
  return app;
};

// Only an administrator gets this far; a managed one still starts from the managed environment.
const managed = { id: 'managed-principal', role: 'admin', scope: 'managed', assignments: [] };
const owner = { id: '4f5c1f0e-6f0b-4a55-9a57-0d8f0f6f2a11', role: 'admin', scope: 'local-admin', assignments: [] };

describe.skipIf(process.platform === 'win32')('the environment of /api/fs/exec', () => {
  it.each([
    ['a managed user', managed, false, []],
    ['a managed user, in the background', managed, true, []],
    ['the owner', owner, false, SERVER_ONLY],
    ['no request principal', null, false, SERVER_ONLY],
  ])('gives the command of %s the server settings it may see', async (_, principal, background, visible) => {
    const app = createApp(principal);
    // Prints names, never values.
    const command = [...SERVER_ONLY, 'PATH', 'HOME', 'https_proxy', 'NODE_EXTRA_CA_CERTS']
      .map((name) => `[ -n "\${${name}+set}" ] && echo ${name}`).concat('case "$PATH" in *:/made-up/augmented) echo augmented;; esac').join('; ');

    const started = await request(app).post('/api/fs/exec').send({ cwd: root, commands: [command], background });
    let { body } = started;
    if (background) {
      await vi.waitFor(async () => {
        ({ body } = await request(app).get(`/api/fs/exec/${started.body.jobId}`));
        expect(body.status).toBe('done');
      });
    }

    expect(body.results[0].stdout.split('\n')).toEqual([...visible, 'PATH', 'HOME', 'https_proxy', 'NODE_EXTRA_CA_CERTS', 'augmented']);
  });
});
