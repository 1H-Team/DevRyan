import fs from 'node:fs/promises';
import path from 'node:path';

// What a start takes out of its way after a crash is never deleted at once. It
// waits here, outside every bundle and everything a check reads, as
// `<kind>-<number>`; of each kind the last few stay.
const RETAINED_PER_KIND = 16;
export const setAsideDirectory = controlRoot => path.join(controlRoot, 'recovery', 'set-aside');

const numbers = async (directory, kind) => (await fs.readdir(directory)).flatMap(name => {
  const match = /^(.+)-(\d{1,12})$/.exec(name); return match?.[1] === kind ? [Number(match[2])] : [];
}).sort((a, b) => b - a);

/** Calls `place` with a free name; a number, not a time, orders them, so a clock set back loses nothing. */
async function keep(controlRoot, kind, place) {
  const directory = setAsideDirectory(controlRoot);
  for (const folder of [path.dirname(directory), directory]) await fs.mkdir(folder, { mode: 0o700 }).catch(error => { if (error.code !== 'EEXIST') throw error; });
  if (await fs.realpath(directory) !== directory) throw Object.assign(Error('bundle_path_invalid'), { code: 'bundle_path_invalid', status: 503 });
  const present = await numbers(directory, kind);
  await place(path.join(directory, `${kind}-${(present[0] ?? 0) + 1}`));
  for (const number of present.slice(RETAINED_PER_KIND - 1)) await fs.rm(path.join(directory, `${kind}-${number}`), { recursive: true, force: true });
}

/** Moves a file or folder of the same volume, whole or not at all. */
export const setAside = (controlRoot, kind, source) => keep(controlRoot, kind, target => fs.rename(source, target));
export const keepRecord = (controlRoot, kind, value) => keep(controlRoot, kind, target => fs.writeFile(target, `${JSON.stringify(value)}\n`, { mode: 0o600, flag: 'wx' }));
