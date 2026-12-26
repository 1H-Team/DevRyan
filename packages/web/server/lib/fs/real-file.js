// Opens a file that was checked by its real path, and only while it is still
// that file: a link put anywhere into the path since then is refused.
import fs from 'node:fs/promises';
import { constants } from 'node:fs';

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
