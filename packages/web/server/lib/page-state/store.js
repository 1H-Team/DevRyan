import crypto from 'node:crypto';
import fs from 'node:fs/promises';
import path from 'node:path';

import { writeFileAtomic } from '@devryan/harness-runtime';

const DEFAULT_LIMITS = Object.freeze({
  // The JSON body that carries an item is limited to 50 MB.
  itemBytes: 45 * 1024 * 1024,
  profileBytes: 512 * 1024 * 1024,
  profileItems: 2000,
  profiles: 20,
});
const MAX_KEY_LENGTH = 1024;
// The first line of an item file; the key in it is at most 1024 characters, escaped at most six bytes each.
const MAX_HEADER_BYTES = 8 * 1024;
const PROFILE_ID = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/;
const ITEM_FILE = /^[a-f0-9]{64}\.item$/;
const PROFILE_FILE = 'profile.json';

const sha256 = (value) => crypto.createHash('sha256').update(value).digest('hex');
const isKey = (key) => typeof key === 'string' && key.length > 0 && key.length <= MAX_KEY_LENGTH;
const absent = (fallback) => (error) => {
  if (error?.code === 'ENOENT') return fallback;
  throw error;
};

const parseHeader = (line) => {
  try {
    const header = JSON.parse(line);
    return isKey(header?.key) && typeof header.digest === 'string' && Number.isSafeInteger(header.bytes)
      && Number.isSafeInteger(header.savedAt) ? header : null;
  } catch {
    return null;
  }
};

/** Reads only the first line, so that listing does not read attachments. Null when the file is damaged or cut off. */
const readHeader = async (file) => {
  const handle = await fs.open(file, 'r');
  try {
    const { buffer, bytesRead } = await handle.read(Buffer.alloc(MAX_HEADER_BYTES), 0, MAX_HEADER_BYTES, 0);
    const end = buffer.subarray(0, bytesRead).indexOf(10);
    const header = end < 0 ? null : parseHeader(buffer.toString('utf8', 0, end));
    return header && (await handle.stat()).size === end + 1 + header.bytes ? header : null;
  } finally {
    await handle.close();
  }
};

/**
 * Copies of the state that desktop pages keep in their own storage: `<user>/<profile>/<item>`, names as digests. Each
 * item file describes itself and is replaced atomically. Nothing refers to another file, so a damaged one is lost alone
 * and written again by the page's next comparison.
 */
export const createPageStateStore = ({ root, limits: overrides = {}, writeFile = writeFileAtomic, now = Date.now }) => {
  const limits = { ...DEFAULT_LIMITS, ...overrides };
  const queues = new Map();
  const userDirectory = (userId) => path.join(root, sha256(userId));

  const serialize = (userId, action) => {
    if (typeof userId !== 'string' || !userId) return Promise.reject(new Error('Page state needs a user'));
    const directory = userDirectory(userId);
    const run = (queues.get(directory) ?? Promise.resolve()).then(() => action(directory));
    const settled = run.catch(() => {}).then(() => {
      if (queues.get(directory) === settled) queues.delete(directory);
    });
    queues.set(directory, settled);
    return run;
  };

  const itemNames = async (directory) => (await fs.readdir(directory).catch(absent([]))).filter((name) => ITEM_FILE.test(name));

  const listItems = async (directory) => {
    const items = [];
    for (const name of await itemNames(directory)) {
      const header = await readHeader(path.join(directory, name)).catch(() => null);
      if (header && name === `${sha256(header.key)}.item`) items.push(header);
    }
    return items;
  };

  const changedAt = async (directory) => {
    try {
      const { changedAt: time } = JSON.parse(await fs.readFile(path.join(directory, PROFILE_FILE), 'utf8'));
      if (Number.isSafeInteger(time)) return time;
    } catch { /* Missing or damaged: its items know their own times. */ }
    return Math.max(0, ...(await listItems(directory)).map((item) => item.savedAt));
  };

  const listProfiles = async (directory) => {
    const profiles = [];
    for (const id of (await fs.readdir(directory).catch(absent([]))).filter((name) => PROFILE_ID.test(name))) {
      profiles.push({ id, changedAt: await changedAt(path.join(directory, id)) });
    }
    return profiles.sort((left, right) => right.changedAt - left.changedAt);
  };

  const isFull = async (directory, name, bytes) => {
    const others = (await itemNames(directory)).filter((other) => other !== name);
    if (others.length >= limits.profileItems) return true;
    let total = bytes;
    for (const other of others) total += (await fs.stat(path.join(directory, other))).size;
    return total > limits.profileBytes;
  };

  return {
    /** Newest first. */
    profiles: (userId) => serialize(userId, listProfiles),

    list: (userId, profile) => (PROFILE_ID.test(profile)
      ? serialize(userId, (directory) => listItems(path.join(directory, profile))) : Promise.resolve([])),

    /** The value, or null when the item is absent or damaged. */
    read: (userId, profile, key) => (PROFILE_ID.test(profile) && isKey(key)
      ? serialize(userId, async (directory) => {
        const content = await fs.readFile(path.join(directory, profile, `${sha256(key)}.item`)).catch(absent(null));
        const end = content?.indexOf(10) ?? -1;
        const header = end < 0 ? null : parseHeader(content.toString('utf8', 0, end));
        const value = content?.subarray(end + 1);
        return header?.key === key && header.digest === sha256(value) ? value.toString('utf8') : null;
      }) : Promise.resolve(null)),

    /** Replaces one item; `null` removes it. */
    write: (userId, profile, key, value) => {
      if (typeof profile !== 'string' || !PROFILE_ID.test(profile) || !isKey(key) || (value !== null && typeof value !== 'string')) {
        return Promise.resolve('invalid');
      }
      const content = value === null ? null : Buffer.from(value, 'utf8');
      if (content && content.length > limits.itemBytes) return Promise.resolve('too-large');
      return serialize(userId, async (userRoot) => {
        const directory = path.join(userRoot, profile);
        const name = `${sha256(key)}.item`;
        const file = path.join(directory, name);
        const present = await readHeader(file).catch(() => null);
        if (content) {
          const digest = sha256(content);
          if (present?.key === key && present.digest === digest) return 'saved';
          if (await isFull(directory, name, content.length)) return 'full';
          const profiles = await listProfiles(userRoot);
          if (!profiles.some(({ id }) => id === profile)) {
            for (const { id } of profiles.slice(limits.profiles - 1)) await fs.rm(path.join(userRoot, id), { recursive: true, force: true });
          }
          const header = JSON.stringify({ key, digest, bytes: content.length, savedAt: now() });
          await writeFile(file, Buffer.concat([Buffer.from(`${header}\n`), content]));
        } else {
          const removed = await fs.rm(file).then(() => true, absent(false));
          if (!removed) return 'saved';
        }
        await writeFile(path.join(directory, PROFILE_FILE), JSON.stringify({ changedAt: now() }));
        return 'saved';
      });
    },
  };
};
