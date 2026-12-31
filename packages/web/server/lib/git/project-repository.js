// For somebody with limited access, the repository that Git finds in a folder
// has to be the project's own, with all its data: a `.git` file, `core.worktree`,
// a link, a list of further object stores or an included configuration file
// inside the project may name any place on the disk.
import fsp from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

import { assignedFolder, hasLimitedAccess, realProjectFolder, repositoryFolder } from './project-path.js';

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
// nowhere, and the data of submodules is checked in those.
const READ_FOLDERS = ['objects', 'refs', 'logs', 'info', 'reftable', 'rebase-merge', 'rebase-apply', 'sequencer'];

// Throws unless everything that Git reads for this repository lies in `roots`.
const assertOwnData = async (gitFolder, commonFolder, roots, git) => {
  const walked = new Set();
  const stores = new Set();
  const settings = new Set();
  const outside = () => refused('This Git repository uses data from outside your project. Ask an administrator.');
  const first = (set, value) => !set.has(value) && Boolean(set.add(value));
  const own = async (file) => {
    // A place that does not exist yet counts by its name. A name that is not
    // text cannot be compared with what Git opens.
    const place = await real(file) ?? path.resolve(path.dirname(file), await fsp.readlink(file).catch(() => file));
    if (`${file}${place}`.includes('\uFFFD') || !roots.some((root) => contains(root, place))) throw outside();
    return place;
  };
  // Where a link to a folder ends. Git's own data never continues in another
  // part of itself, and a folder above it would be read as something it is not.
  const ownFolder = async (link) => {
    const place = await own(link);
    const isFolder = await fsp.stat(place).then((entry) => entry.isDirectory(), () => false);
    if (isFolder && [gitFolder, commonFolder].some((data) => contains(data, place) || contains(place, data))) throw outside();
    return isFolder ? place : null;
  };
  const entriesOf = async (folder) => {
    const entries = await fsp.readdir(folder, { withFileTypes: true }).catch((error) => {
      // Git may be tidying up.
      if (error.code === 'ENOENT' || error.code === 'ENOTDIR') return [];
      throw error;
    });
    if (entries.some((entry) => entry.name.includes('\uFFFD'))) throw outside();
    return entries;
  };

  // Everything below `folder`, without an exception, so once is enough.
  const checkAll = async (folder) => {
    if (!first(walked, folder)) return;
    await Promise.all((await entriesOf(folder)).map(async (entry) => {
      const file = path.join(folder, entry.name);
      const next = entry.isSymbolicLink() ? await ownFolder(file) : entry.isDirectory() && file;
      if (next) await checkAll(next);
    }));
  };
  // A folder that Git opens by this name, whatever its spelling on the disk is.
  const checkNamed = async (file) => {
    const entry = await fsp.lstat(file).catch(() => null);
    const place = entry?.isSymbolicLink() ? await ownFolder(file) : entry?.isDirectory() && await own(file);
    if (place) await checkAll(place);
  };
  const checkData = async (folder) => {
    const links = (await entriesOf(folder)).filter((entry) => entry.isSymbolicLink() && entry.name.toLowerCase() !== 'hooks');
    await Promise.all([
      ...links.map((entry) => ownFolder(path.join(folder, entry.name))),
      ...READ_FOLDERS.map((name) => checkNamed(path.join(folder, name))),
    ]);
  };
  const text = (file) => fsp.readFile(file, 'utf8').catch(() => '');
  const checkObjects = async (objects) => {
    if (!first(stores, objects)) return;
    await checkAll(objects);
    if ((await text(path.join(objects, 'info', 'http-alternates'))).trim()) throw outside();
    for (const line of (await text(path.join(objects, 'info', 'alternates'))).split('\n')) {
      if (!line || line.startsWith('#')) continue;
      // Git also reads a quoted form, which it never writes for a common name.
      if (line.startsWith('"')) throw outside();
      const store = await own(path.resolve(objects, line));
      if (contains(store, gitFolder) || contains(store, commonFolder)) throw outside();
      await checkObjects(store);
    }
  };
  const checkSettings = async (file) => {
    if (!first(settings, file) || !/\[\s*include/i.test(await text(file))) return;
    const listed = await git(['config', '--file', file, '--null', '--get-regexp', '^include(if\\..*)?\\.path$']);
    for (const entry of listed.split('\0').filter(Boolean)) {
      const name = entry.slice(entry.indexOf('\n') + 1).replace(/^~(?=\/)/, os.homedir());
      if (/^[~%]/.test(name)) throw outside();
      await checkSettings(await own(path.resolve(path.dirname(file), name)));
    }
  };

  await Promise.all([...new Set([gitFolder, commonFolder])].map(checkData));
  // Git also reads what the other worktrees of the repository have checked out.
  const worktrees = path.join(commonFolder, 'worktrees');
  await Promise.all((await entriesOf(worktrees)).map(async (entry) => {
    const file = path.join(worktrees, entry.name);
    const place = entry.isSymbolicLink() ? await ownFolder(file) : entry.isDirectory() && file;
    if (place) await checkData(place);
  }));
  await checkObjects(await own(path.join(commonFolder, 'objects')));
  await checkSettings(path.join(commonFolder, 'config'));
  await checkSettings(path.join(gitFolder, 'config.worktree'));
};

/** Throws a 403 error unless the repository of `directory` belongs to the
 * project. `git` runs a command there and answers its output, also when it fails. */
export const assertProjectRepository = async (directory, git) => {
  if (!directory || !hasLimitedAccess()) return;
  const home = await realProjectFolder(directory);
  const assigned = await assignedFolder(home);
  if (!assigned) return;
  const answer = await git(['rev-parse', '--is-inside-work-tree', '--absolute-git-dir', '--git-common-dir', '--show-toplevel']);
  // Not a repository: the command itself says so.
  if (!answer) return;
  // Without a work tree there is no top. A line break in a name would shift the
  // values, and a name that is not text cannot be compared.
  const [hasTop, gitPath, commonPath, topPath, ...rest] = answer.split('\n');
  if (!gitPath || !commonPath || rest.length || (hasTop === 'true') !== Boolean(topPath) || answer.includes('\uFFFD')) throw refused();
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
