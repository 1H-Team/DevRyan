// The rule for a path that a request names: it lies inside the project's
// folder, by real path, and that folder is not a repository's own data. Every
// function of the Git service that takes such a path resolves it here and uses
// only what comes back.
import fsp from 'node:fs/promises';
import path from 'node:path';

import { isProtectedDotenvPath, shouldHideProtectedDotenv } from '../multi-user/dotenv-visibility.js';
import { isDirectoryAllowed, isLimitedPrincipal } from '../multi-user/path-translation.js';
import { getRequestPrincipal } from '../multi-user/request-context.js';
import { invalidArgument } from './arguments.js';

const isInside = (relative) => relative !== '..' && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative);
const isGitData = (relative) => relative.split(path.sep).some((name) => name.toLowerCase() === '.git');

// A deleted file's folders may be gone too, so this starts at the nearest one
// that exists. A link that leads nowhere is not a missing folder.
const realFolder = async (folder) => {
  try {
    return await fsp.realpath(folder);
  } catch (error) {
    if (error?.code !== 'ENOENT' && error?.code !== 'ENOTDIR') throw error;
    if (await fsp.lstat(folder).then((entry) => entry.isSymbolicLink(), () => false)) throw error;
    const parent = path.dirname(folder);
    if (parent === folder) throw error;
    return path.join(await realFolder(parent), path.basename(folder));
  }
};

/**
 * The real path of a project's folder. The access gate handed on a real path, so
 * for somebody with limited access a link in it was put there since, and may
 * only lead into their own projects.
 */
export const realProjectFolder = async (directory) => {
  const project = path.resolve(directory);
  const home = await fsp.realpath(project);
  if (home !== project && !await isDirectoryAllowed(getRequestPrincipal(), home)) {
    throw Object.assign(new Error('The folder is outside your project'), { code: 'GIT_REPOSITORY_OUTSIDE_PROJECT', statusCode: 403 });
  }
  return home;
};

/**
 * Resolves `filePath` against the project's folder, or throws a 400 error.
 * `relative` is the plain path, `pathspec` the same path for Git's arguments
 * (a name is only a name, never a pattern), `absolute` its place on disk and
 * `real` the same place by its folder's real path. The last part may be a
 * symbolic link: Git handles the link itself. Read the file only from `real`,
 * with ../fs/real-file.js, which refuses a link.
 */
export const resolveProjectPath = async (directory, filePath) => {
  if (typeof filePath !== 'string' || !filePath || filePath.includes('\0')) throw invalidArgument('Invalid file path');
  const project = path.resolve(directory);
  const absolute = path.resolve(project, filePath);
  const relative = path.relative(project, absolute);
  let inside = isInside(relative) && !isGitData(relative);
  let real = absolute;
  if (inside) {
    try {
      const home = await realProjectFolder(project);
      const folder = relative ? await realFolder(path.dirname(absolute)) : home;
      const place = path.relative(home, folder);
      inside = isInside(place) && !isGitData(place) && !isGitData(home);
      real = relative ? path.join(folder, path.basename(absolute)) : home;
    } catch {
      // A project folder that is gone is reported by the Git command itself.
      inside = !relative;
    }
  }
  if (!inside) throw invalidArgument('The path is outside the project');
  if (shouldHideProtectedDotenv(getRequestPrincipal()) && isProtectedDotenvPath(relative)) {
    throw Object.assign(new Error('File not found'), { code: 'GIT_INVALID_ARGUMENT', statusCode: 404 });
  }
  const name = relative || '.';
  return { absolute, real, relative: name, pathspec: `:(literal)${name}` };
};

/** Whether somebody works only with the projects an administrator assigned. */
export const hasLimitedAccess = (principal = getRequestPrincipal()) => isLimitedPrincipal(principal);

// A repository's data, by Git's own rule: a valid HEAD, `objects` and `refs`.
// Other programs keep files in a `.git` folder too: DevRyan and OpenCode write a
// project's id to `.git/opencode`, also in a project that is a plain folder.
const isGitFolder = async (folder) => {
  const head = path.join(folder, 'HEAD');
  const target = await fsp.readlink(head).catch(() => null);
  const text = target === null ? await fsp.readFile(head, 'utf8').catch(() => '') : `ref: ${target}`;
  if (!/^(?:ref:\s*refs\/|[0-9a-f]{40})/i.test(text)) return false;
  const common = await fsp.readFile(path.join(folder, 'commondir'), 'utf8').catch(() => '.');
  const isFolder = (name) => fsp.stat(path.resolve(folder, common.replace(/[\r\n]+$/, ''), name)).then((entry) => entry.isDirectory(), () => false);
  return await isFolder('objects') && await isFolder('refs');
};

/** The nearest folder, from `folder` (a real path) upwards, that Git takes for
 * the top of a repository. Git looks no further than a `.git` file. */
export const repositoryFolder = async (folder) => {
  const data = path.join(folder, '.git');
  const entry = await fsp.stat(data).catch(() => null);
  if (entry?.isFile() || (entry?.isDirectory() && await isGitFolder(data))) return folder;
  const parent = path.dirname(folder);
  return parent === folder ? null : repositoryFolder(parent);
};

const assignedFolders = async () => {
  const folders = (getRequestPrincipal()?.assignments ?? [])
    .flatMap((entry) => [entry.repositoryPath, entry.worktreeContainerPath])
    .filter((value) => typeof value === 'string' && value.trim());
  const real = await Promise.all(folders.map((folder) => fsp.realpath(folder).catch(() => null)));
  return real.filter(Boolean).sort((left, right) => left.length - right.length);
};

/** The real path of the assigned folder that holds `directory`, which is a real
 * path too, for somebody with limited access; null when none does. */
export const assignedFolder = async (directory) => (
  (await assignedFolders()).find((folder) => isInside(path.relative(folder, directory))) ?? null
);

/**
 * The pathspecs that keep a command about a whole repository inside the project,
 * for somebody with limited access whose project is a folder of a larger
 * repository. Nobody else gets any, so their history and diffs stay whole. They
 * start at the repository's top, so they also hold in its other work trees. For a
 * folder above their projects, such as that top, they name those projects.
 */
export const projectPathspecs = async (directory) => {
  if (!hasLimitedAccess()) return [];
  const home = await realProjectFolder(directory);
  const repository = await repositoryFolder(home);
  if (!repository) return [];
  const own = await assignedFolder(home);
  const projects = own ? [own] : (await assignedFolders()).filter((folder) => isInside(path.relative(home, folder)));
  return projects.map((folder) => path.relative(repository, folder))
    .filter((place) => place && isInside(place))
    .map((place) => `:(top,literal)${place.split(path.sep).join('/')}`);
};

/**
 * What goes after `--` in every diff or status: the `selected` paths, or the
 * whole project, without the environment files that a role must not see.
 */
export const diffPathspecs = async (directory, selected = []) => [
  ...(selected.length ? selected : await projectPathspecs(directory)),
  ...(shouldHideProtectedDotenv(getRequestPrincipal())
    ? ['.env', '.env.*'].map((name) => `:(top,exclude,icase,glob)**/${name}`)
    : []),
];
