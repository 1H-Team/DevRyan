// For somebody with limited access, the repository that Git finds in a folder
// has to be the project's own: a `.git` file or `core.worktree` inside the
// project may name any place on the disk.
import fsp from 'node:fs/promises';
import path from 'node:path';

import { assignedFolder, hasLimitedAccess, repositoryFolder } from './project-path.js';

const contains = (folder, file) => {
  const relative = path.relative(folder, file);
  return relative !== '..' && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative);
};
const real = (file) => fsp.realpath(file).catch(() => null);

const refused = () => Object.assign(
  new Error('The Git repository of this folder is outside your project. Ask an administrator.'),
  { code: 'GIT_REPOSITORY_OUTSIDE_PROJECT', statusCode: 403 },
);

// Git data outside the project belongs to it only when that data names the
// project's folder itself, as the data of a linked worktree or a submodule does.
const namesFolder = async (gitFolder, commonFolder, folder, git) => {
  const worktree = await fsp.readFile(path.join(gitFolder, 'gitdir'), 'utf8').catch(() => null);
  if (worktree !== null) {
    return path.dirname(path.dirname(gitFolder)) === commonFolder
      && await real(path.dirname(path.resolve(gitFolder, worktree.trim()))) === folder;
  }
  const submodule = await git(['config', '--file', path.join(gitFolder, 'config'), '--get', 'core.worktree']);
  return gitFolder === commonFolder && submodule !== ''
    && await real(path.resolve(gitFolder, submodule)) === folder;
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
  if (contains(assigned, gitFolder) && contains(assigned, commonFolder)) return;
  // The project is a folder of the repository that was assigned with it.
  if (found && found !== assigned && contains(found, assigned)) return;
  if (found && await namesFolder(gitFolder, commonFolder, found, git)) return;
  throw refused();
};
