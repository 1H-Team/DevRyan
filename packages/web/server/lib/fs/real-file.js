// Opens a file that was checked by its real path, and only while it is still
// that file: a link put anywhere into the path since then is refused.
import fs from 'node:fs/promises';
import { constants } from 'node:fs';
import path from 'node:path';

import { isDirectoryAllowed, isLimitedPrincipal } from '../multi-user/path-translation.js';
import { getRequestPrincipal } from '../multi-user/request-context.js';

// macOS: no link in any part of the path. Node has no name for it.
const O_NOFOLLOW_ANY = 0x20000000;

const denied = () => Object.assign(new Error('Access to file denied'), { code: 'EACCES', status: 403, statusCode: 403 });

const isStillAt = async (handle, file, platform) => {
  if (platform === 'linux') {
    // The kernel's own name for what was opened.
    const opened = await fs.readlink(`/proc/self/fd/${handle.fd}`).catch(() => null);
    if (opened !== null) return opened === file;
  }
  const [real, now, opened] = await Promise.all([fs.realpath(file), fs.lstat(file, { bigint: true }), handle.stat({ bigint: true })]);
  return real === file && now.dev === opened.dev && now.ino === opened.ino;
};

const openOnce = async (file, platform) => {
  const handle = await fs.open(file, constants.O_RDONLY | (constants.O_NONBLOCK ?? 0) | (constants.O_NOFOLLOW ?? 0))
    .catch((error) => { throw error.code === 'ELOOP' ? denied() : error; });
  try {
    if (!await isStillAt(handle, file, platform)) throw denied();
    return handle;
  } catch (error) {
    await handle.close();
    throw error;
  }
};

/** `file` is what `realpath` gave for it, or for its folder. Answers an open handle, for the caller to close. */
export const openRealFile = async (file, platform = process.platform) => {
  if (platform === 'darwin') {
    return fs.open(file, constants.O_RDONLY | constants.O_NONBLOCK | O_NOFOLLOW_ANY)
      .catch((error) => { throw error.code === 'ELOOP' ? denied() : error; });
  }
  // An editor saves by putting a new file in the old one's place, and then the
  // file that was opened has lost its name. The new one passes the same check.
  return openOnce(file, platform).catch((error) => {
    if (error.code !== 'EACCES' || error.status !== 403) throw error;
    return openOnce(file, platform);
  });
};

export const readRealFile = async (file, platform) => {
  const handle = await openRealFile(file, platform);
  try {
    return await handle.readFile();
  } finally {
    await handle.close();
  }
};

const sameFile = (left, right) => left.dev === right.dev && left.ino === right.ino;

// The place is for the system only: an error names the folder as its caller did.
const naming = (error, place, folder) => {
  if (!error || typeof error !== 'object' || place === folder) return error;
  // No digit after it: that would be another folder's number.
  const name = new RegExp(`${place.replaceAll('.', '\\.')}(?!\\d)`, 'g');
  for (const key of ['message', 'stack', 'path', 'dest', 'stdout', 'stderr']) {
    if (typeof error[key] === 'string' && error[key].includes(place)) error[key] = error[key].replace(name, () => folder);
  }
  return error;
};

const isLink = (file) => fs.lstat(file).then((found) => found.isSymbolicLink(), () => false);

const openFolderHere = async (folder, platform) => {
  const flags = constants.O_RDONLY | constants.O_DIRECTORY;
  if (platform !== 'darwin') {
    const handle = await fs.open(folder, flags | constants.O_NOFOLLOW)
      // Linux says of a link, too, that it is no folder.
      .catch(async (error) => { throw error.code === 'ELOOP' || (error.code === 'ENOTDIR' && await isLink(folder)) ? denied() : error; });
    if (await isStillAt(handle, folder, platform).catch(() => false)) return handle;
    await handle.close();
    throw denied();
  }
  return fs.open(folder, flags | O_NOFOLLOW_ANY).catch((error) => { throw error.code === 'ELOOP' ? denied() : error; });
};

// `handle` stays open until `close`.
const placeOf = async (handle, text, { platform, lasting }) => {
  const close = () => handle.close();
  try {
    const opened = await handle.stat({ bigint: true });
    // The system's own name for the folder. Not every kind of volume has one.
    const place = platform === 'darwin' ? `/.vol/${opened.dev}/${opened.ino}`
      : platform === 'linux' && !lasting ? `/proc/self/fd/${handle.fd}` : null;
    const known = place !== null && await fs.stat(place, { bigint: true }).then((found) => sameFile(found, opened), () => false);
    return { place: known ? place : text, close };
  } catch (error) {
    await close();
    throw error;
  }
};

/**
 * Opens `folder` for a limited person and answers `place`, a path to exactly the
 * folder that was opened: whatever takes its name later, `place` stays with it.
 * No part of `folder` may be a link, unless it leads into the person's projects.
 * For anybody else, and where the system has no such path, `place` is `folder`.
 * `place` holds until `close`; `lasting` asks for one that needs no open file.
 */
export const openRealFolder = async (folder, { principal = getRequestPrincipal(), platform = process.platform, lasting = false } = {}) => {
  if (!isLimitedPrincipal(principal) || platform === 'win32') return { place: folder, close: async () => {} };
  const text = path.resolve(folder);
  const handle = await openFolderHere(text, platform).catch(async (error) => {
    if (error.status !== 403) throw error;
    const real = await fs.realpath(text).catch(() => text);
    if (real === text || !await isDirectoryAllowed(principal, real)) throw denied();
    return openFolderHere(real, platform);
  });
  return placeOf(handle, text, { platform, lasting });
};

/** Runs `work` with the `place` of `folder` (see `openRealFolder`). An error names `folder`, never the place. */
export const withRealFolder = async (folder, work, options) => {
  const { place, close } = await openRealFolder(folder, options);
  try {
    return await work(place);
  } catch (error) {
    throw naming(error, place, path.resolve(folder));
  } finally {
    await close();
  }
};

// `place` is an opened folder, so only the new name itself could be a link.
const insideNewFolders = async (place, [name, ...names], work, { platform = process.platform } = {}) => {
  if (name === undefined) return work(place);
  const folder = path.join(place, name);
  await fs.mkdir(folder).catch((error) => { if (error.code !== 'EEXIST') throw error; });
  const handle = await fs.open(folder, constants.O_RDONLY | constants.O_DIRECTORY | constants.O_NOFOLLOW)
    .catch((error) => { throw error.code === 'ELOOP' || error.code === 'ENOTDIR' ? denied() : error; });
  const inner = await placeOf(handle, folder, { platform });
  try {
    return await insideNewFolders(inner.place, names, work, { platform });
  } catch (error) {
    throw naming(error, inner.place, folder);
  } finally {
    await inner.close();
  }
};

/**
 * Runs `work` with the place of the file or folder `target`, reached through its
 * opened parent folder. With `create`, missing parent folders are made first,
 * one at a time, each inside the one before.
 */
export const withRealParent = async (target, work, { create = false, ...options } = {}) => {
  const parent = path.dirname(target);
  const name = path.basename(target);
  if (create && isLimitedPrincipal(options.principal ?? getRequestPrincipal()) && process.platform !== 'win32') {
    const missing = [];
    let folder = parent;
    while (!await fs.lstat(folder).catch((error) => { if (error.code !== 'ENOENT') throw error; })) {
      missing.unshift(path.basename(folder));
      folder = path.dirname(folder);
    }
    return withRealFolder(folder, (place) => insideNewFolders(place, missing, (last) => work(path.join(last, name)), options), options);
  }
  if (create) await fs.mkdir(parent, { recursive: true });
  return withRealFolder(parent, (place) => work(path.join(place, name)), options);
};
