// For somebody with limited access, the repository that Git finds in a folder
// has to be the project's own, with all its data: a `.git` file, `core.worktree`,
// a link, a list of further object stores or an included configuration file
// inside the project may name any place on the disk.
import fsp from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

import { assignedFolder, hasLimitedAccess, repositoryFolder } from './project-path.js';

const contains = (folder, file) => {
  const relative = path.relative(folder, file);
  return relative !== '..' && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative);
};
const real = (file) => fsp.realpath(file).catch(() => null);

const refused = (message = 'The Git repository of this folder is outside your project. Ask an administrator.') => Object.assign(
  new Error(message), { code: 'GIT_REPOSITORY_OUTSIDE_PROJECT', statusCode: 403 },
);

// Git data outside the project belongs to it only when that data names the
// project's folder itself, as the data of a linked worktree or a submodule does.
const assertNamesFolder = async (gitFolder, commonFolder, folder, git) => {
  const worktree = await fsp.readFile(path.join(gitFolder, 'gitdir'), 'utf8').catch(() => null);
  if (worktree !== null) {
    if (path.dirname(path.dirname(gitFolder)) !== commonFolder) throw refused();
    const place = await real(path.dirname(path.resolve(gitFolder, worktree.trim())));
    if (place === folder) return;
    throw refused(place === null
      ? 'This worktree was moved, and its repository still has the old place. Run `git worktree repair` in it, then try again.'
      : undefined);
  }
  const submodule = await git(['config', '--file', path.join(gitFolder, 'config'), '--get', 'core.worktree']);
  if (gitFolder !== commonFolder || submodule === ''
    || await real(path.resolve(gitFolder, submodule)) !== folder) throw refused();
};

// Folders of Git's data that a view reads. Of the others, `hooks` is shown
// nowhere, and the data of other worktrees and submodules is checked in those.
const READ_FOLDERS = new Set(['objects', 'refs', 'logs', 'info', 'reftable', 'rebase-merge', 'rebase-apply', 'sequencer']);

// Throws unless everything that Git reads for this repository lies in `roots`.
const assertOwnData = async (gitFolder, commonFolder, roots, git) => {
  const seen = new Set();
  const stores = new Set();
  const own = async (file) => {
    // A place that does not exist yet counts by its name.
    const place = await real(file) ?? path.resolve(path.dirname(file), await fsp.readlink(file).catch(() => file));
    if (!roots.some((root) => contains(root, place))) {
      throw refused('This Git repository uses data from outside your project. Ask an administrator.');
    }
    return place;
  };
  const first = (place) => !seen.has(place) && Boolean(seen.add(place));
  const lines = async (file) => (await fsp.readFile(file, 'utf8').catch(() => '')).split('\n').filter((line) => line.trim());

  const checkFolder = async (folder, isTop = false) => {
    if (!first(folder)) return;
    const entries = await fsp.readdir(folder, { withFileTypes: true }).catch((error) => {
      // Git may be tidying up, and a link may name a file.
      if (error.code === 'ENOENT' || error.code === 'ENOTDIR') return [];
      throw error;
    });
    await Promise.all(entries.map(async (entry) => {
      const file = path.join(folder, entry.name);
      if (isTop && entry.name === 'hooks') return;
      const isLink = entry.isSymbolicLink();
      const place = isLink ? await own(file) : file;
      if ((isLink || entry.isDirectory()) && (!isTop || READ_FOLDERS.has(entry.name))) await checkFolder(place);
    }));
  };
  const checkObjects = async (objects) => {
    if (stores.has(objects)) return;
    stores.add(objects);
    await checkFolder(objects);
    if ((await lines(path.join(objects, 'info', 'http-alternates'))).length) await own(path.parse(objects).root);
    for (const line of await lines(path.join(objects, 'info', 'alternates'))) {
      if (line.startsWith('#')) continue;
      // Git also reads a quoted form, which it never writes for a common name.
      await checkObjects(await own(line.startsWith('"') ? path.parse(objects).root : path.resolve(objects, line)));
    }
  };
  const checkSettings = async (file) => {
    if (!first(file) || !/\[\s*include/i.test((await lines(file)).join('\n'))) return;
    const listed = await git(['config', '--file', file, '--null', '--get-regexp', '^include(if\\..*)?\\.path$']);
    for (const entry of listed.split('\0').filter(Boolean)) {
      const name = entry.slice(entry.indexOf('\n') + 1).replace(/^~(?=\/)/, os.homedir());
      await checkSettings(await own(/^[~%]/.test(name) ? path.parse(file).root : path.resolve(path.dirname(file), name)));
    }
  };

  await Promise.all([gitFolder, commonFolder].map((folder) => checkFolder(folder, true)));
  await checkObjects(await own(path.join(commonFolder, 'objects')));
  await checkSettings(path.join(commonFolder, 'config'));
  await checkSettings(path.join(gitFolder, 'config.worktree'));
};

/** Throws a 403 error unless the repository of `directory` belongs to the
 * project. `git` runs a command there and answers its output, also when it fails. */
export const assertProjectRepository = async (directory, git) => {
  if (!directory || !hasLimitedAccess()) return;
  const home = await real(path.resolve(directory));
  const assigned = home && await assignedFolder(home);
  if (!assigned) return;
  const [gitPath, commonPath, topPath] = (await git([
    'rev-parse', '--absolute-git-dir', '--git-common-dir', '--show-toplevel',
  ])).split('\n');
  // Not a repository: the command itself says so.
  if (!gitPath || !commonPath) return;
  const [gitFolder, commonFolder, top] = await Promise.all([
    real(gitPath), real(path.resolve(home, commonPath)), topPath ? real(topPath) : null,
  ]);
  const found = await repositoryFolder(home);
  if (!gitFolder || !commonFolder || (topPath && top !== found)) throw refused();
  const roots = [assigned];
  if (!contains(assigned, gitFolder) || !contains(assigned, commonFolder)) {
    if (!found) throw refused();
    // The project may be a folder of the repository that was assigned with it.
    if (found === assigned || !contains(found, assigned)) await assertNamesFolder(gitFolder, commonFolder, found, git);
    roots.push(found, gitFolder, commonFolder);
    // The main work tree of a linked one: its configuration may include a file there.
    if (path.basename(commonFolder) === '.git') roots.push(path.dirname(commonFolder));
  }
  await assertOwnData(gitFolder, commonFolder, roots, git);
};
