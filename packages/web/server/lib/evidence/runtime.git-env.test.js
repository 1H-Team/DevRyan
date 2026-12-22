import { execFile } from 'node:child_process';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { createWebEvidenceRuntime } from './runtime.js';

const execFileAsync = promisify(execFile);
let root;

beforeEach(async () => {
  root = await fs.mkdtemp(path.join(os.tmpdir(), 'devryan-evidence-env-'));
  vi.stubEnv('ACME_INTERNAL_SETTING', 'made-up');
});

afterEach(async () => {
  vi.unstubAllEnvs();
  await fs.rm(root, { recursive: true, force: true });
});

describe.skipIf(process.platform === 'win32')('turn evidence Git environment', () => {
  it.each([
    ['the owner', () => false, 'visible'],
    ['managed users', () => true, 'hidden'],
    ['a host whose mode is not known yet', () => undefined, 'hidden'],
  ])('leaves the server settings %s may see to a clean filter', async (_, isManaged, expected) => {
    const directory = path.join(root, 'repository');
    const log = path.join(root, 'clean.log');
    const clean = path.join(root, 'clean');
    await fs.mkdir(directory);
    const git = (args) => execFileAsync('git', args, { cwd: directory });
    await git(['init', '-q']);
    await fs.writeFile(clean, `#!/bin/sh\nif [ "\${ACME_INTERNAL_SETTING+set}" ]; then echo visible; else echo hidden; fi >> '${log}'\ncat\n`, { mode: 0o755 });
    await git(['config', 'filter.recorded.clean', clean]);
    await fs.writeFile(path.join(directory, '.gitattributes'), '*.txt filter=recorded\n');
    await fs.writeFile(path.join(directory, 'file.txt'), 'content\n');
    const runtime = createWebEvidenceRuntime({
      evidenceDirectory: path.join(root, 'evidence'),
      projectConfigRuntime: { getEvidenceCheckpoints: async () => ({ enabled: true }) },
      isManaged,
    });
    await runtime.initialize();

    runtime.processLifecycleEvent({ type: 'turn_started', directory, sessionID: 'ses_1', turnID: 'turn_1' });
    await runtime.drain();

    const lines = (await fs.readFile(log, 'utf8')).trim().split('\n');
    expect(new Set(lines)).toEqual(new Set([expected]));
  });
});
