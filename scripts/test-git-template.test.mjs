import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';

import { initGitRepository } from './test-git-template.mjs';

test('template copies are independent, working repositories', async () => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'devryan-git-template-test-'));
  try {
    const [first, second] = await Promise.all(['one', 'two'].map((name) => initGitRepository(path.join(root, name))));
    const git = (cwd, ...args) => execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@example.invalid', ...args], { cwd, encoding: 'utf8' }).trim();
    assert.equal(git(first, 'rev-parse', '--show-toplevel'), execFileSync('realpath', [first], { encoding: 'utf8' }).trim());
    writeFileSync(path.join(first, 'a.txt'), 'a\n');
    git(first, 'add', 'a.txt');
    git(first, 'commit', '--quiet', '-m', 'a');
    assert.equal(git(first, 'rev-list', '--count', 'HEAD'), '1');
    assert.throws(() => git(second, 'rev-parse', 'HEAD'));
    assert.equal(git(second, 'status', '--porcelain'), '');
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('the template leaves nothing in the temp dir, even when the process is killed', () => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'devryan-git-template-test-'));
  try {
    const temporary = path.join(root, 'tmp');
    mkdirSync(temporary);
    const module = new URL('./test-git-template.mjs', import.meta.url).href;
    // SIGKILL runs no exit hook, as a killed or interrupted test runner does not.
    const script = `const { initGitRepository } = await import(${JSON.stringify(module)});
      await initGitRepository(${JSON.stringify(path.join(root, 'repo'))});
      process.kill(process.pid, 'SIGKILL');`;
    const run = spawnSync(process.execPath, ['--input-type=module', '-e', script], { encoding: 'utf8', env: { ...process.env, TMPDIR: temporary } });
    assert.equal(run.signal, 'SIGKILL', run.stderr);
    assert.deepEqual(readdirSync(temporary), []);
    assert.equal(execFileSync('git', ['rev-parse', '--git-dir'], { cwd: path.join(root, 'repo'), encoding: 'utf8' }).trim(), '.git');
  } finally { rmSync(root, { recursive: true, force: true }); }
});
