// Empty Git repositories for tests, written from one per-process template.
// `git init` costs a process spawn (~15 ms); writing the template's few
// files costs about as much as copying them, which matters for suites that
// create a repository per test.
//
// The template is held in memory: the directory `git init` made it in is
// read and removed before the first repository is written, so nothing is
// left in the temp dir however the process ends (an exit hook does not run
// under every test runner: `bun test` left these behind, X2d-4 review M5).
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, readdirSync, rmSync, statSync } from 'node:fs';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

let template;

/** `[{ path, directory: true } | { path, bytes, mode }]` of a `.git` directory, parents first. */
const readTree = (root, relative = '') => readdirSync(path.join(root, relative), { withFileTypes: true })
  .sort((a, b) => a.name.localeCompare(b.name))
  .flatMap((entry) => {
    const name = path.join(relative, entry.name);
    if (entry.isDirectory()) return [{ path: name, directory: true }, ...readTree(root, name)];
    if (!entry.isFile()) throw new Error(`Unexpected ${name} in the Git template`);
    return [{ path: name, bytes: readFileSync(path.join(root, name)), mode: statSync(path.join(root, name)).mode & 0o777 }];
  });

/** The template's entries, made once per process; its directory is gone before this returns. */
export function templateEntries() {
  if (template) return template;
  const root = mkdtempSync(path.join(os.tmpdir(), 'devryan-git-template-'));
  try {
    // No hook samples or description: only what `git init` needs to make a repository.
    execFileSync('git', ['init', '--quiet', '--template=', root], { stdio: 'ignore' });
    template = readTree(path.join(root, '.git'));
  } finally { rmSync(root, { recursive: true, force: true }); }
  return template;
}

/** Make `directory` (created if missing) an empty Git repository, as `git init --quiet` would. */
export async function initGitRepository(directory) {
  const entries = templateEntries();
  const git = path.join(directory, '.git');
  await fs.mkdir(git, { recursive: true });
  for (const entry of entries) {
    const target = path.join(git, entry.path);
    if (entry.directory) await fs.mkdir(target);
    else await fs.writeFile(target, entry.bytes, { mode: entry.mode, flag: 'wx' });
  }
  return directory;
}
