import crypto from 'node:crypto';
import fs from 'node:fs/promises';
import path from 'node:path';

import { writeFileAtomic } from '@devryan/harness-runtime';

const DEFAULT_LIMITS = Object.freeze({
  // The JSON body that carries an item is limited to 50 MB.
  itemBytes: 45 * 1024 * 1024,
  profileBytes: 512 * 1024 * 1024,
  profileItems: 2000,
  userBytes: 1024 * 1024 * 1024,
  profiles: 20,
});
const MAX_KEY_LENGTH = 1024;
// The first line of an item file; the key in it is at most 1024 characters, escaped at most six bytes each.
const MAX_HEADER_BYTES = 8 * 1024;
const PROFILE_ID = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/;
const ITEM_FILE = /^[a-f0-9]{64}\.item$/;
const NOTE_FILE = /^[a-f0-9]{64}\.note$/;
const PROFILE_FILE = 'profile.json';
const MAX_ORIGIN_LENGTH = 300;
// Far longer than a request can be under way.
const REMOVAL_KEPT_MS = 60 * 60 * 1000;

const sha256 = (value) => crypto.createHash('sha256').update(value).digest('hex');
const isKey = (key) => typeof key === 'string' && key.length > 0 && key.length <= MAX_KEY_LENGTH;
const isOrder = (order) => Number.isSafeInteger(order) && order > 0 && order <= 2 ** 52;
const absent = (fallback) => (error) => {
  if (error?.code === 'ENOENT') return fallback;
  throw error;
};

const parseHeader = (line) => {
  try {
    const header = JSON.parse(line);
    return isKey(header?.key) && typeof header.digest === 'string' && Number.isSafeInteger(header.bytes)
      && Number.isSafeInteger(header.savedAt) && isOrder(header.order) ? header : null;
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
 * What is known of a key besides its value: it was removed, or it changed since and could not be copied (`missed`).
 * A note older than the item beside it is left over from an interrupted change and does not count.
 */
const readNote = async (file) => {
  try {
    const note = JSON.parse(await fs.readFile(file, 'utf8'));
    return isKey(note?.key) && isOrder(note.order) && Number.isSafeInteger(note.at)
      && (note.state === 'removed' || note.state === 'missed') ? note : null;
  } catch {
    return null;
  }
};
const standing = (header, note) => {
  const valid = note && !(header && header.order > note.order) ? note : null;
  return { header: valid?.state === 'removed' ? null : header, note: valid, order: Math.max(header?.order ?? 0, note?.order ?? 0) };
};

/**
 * Copies of the state that desktop pages keep in their own storage: `<user>/<profile>/<item>`, names as digests. Each
 * item file describes itself and is replaced atomically, with a note beside it when there is more to say. No other file is
 * involved, so a damaged one is lost alone. Every write has a number that rises per profile; one that comes late is refused.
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

  const names = async (directory, pattern) => (await fs.readdir(directory).catch(absent([]))).filter((name) => pattern.test(name));

  const stateOf = async (directory, stem) => standing(
    await readHeader(path.join(directory, `${stem}.item`)).catch(() => null),
    await readNote(path.join(directory, `${stem}.note`)),
  );

  const listItems = async (directory) => {
    const stems = new Set([...await names(directory, ITEM_FILE), ...await names(directory, NOTE_FILE)].map((name) => name.slice(0, 64)));
    const items = [];
    let order = 0;
    for (const stem of stems) {
      const { header, note, order: own } = await stateOf(directory, stem);
      const key = header?.key ?? note?.key;
      if (!key || sha256(key) !== stem) continue;
      order = Math.max(order, own);
      if (note?.state === 'removed') {
        if (now() - note.at > REMOVAL_KEPT_MS) {
          await fs.rm(path.join(directory, `${stem}.item`), { force: true })
            .then(() => fs.rm(path.join(directory, `${stem}.note`), { force: true })).catch(() => {});
        }
        continue;
      }
      items.push({
        key,
        ...(header ? { digest: header.digest, bytes: header.bytes, savedAt: header.savedAt } : {}),
        ...(note ? { missedSince: note.at } : {}),
      });
    }
    return { items, order };
  };

  const profileOf = async (directory, id) => {
    let known = {};
    try {
      known = JSON.parse(await fs.readFile(path.join(directory, PROFILE_FILE), 'utf8')) ?? {};
    } catch { /* Missing or damaged: the items know their own times. */ }
    return {
      id,
      changedAt: Number.isSafeInteger(known.changedAt) ? known.changedAt
        : Math.max(0, ...(await listItems(directory)).items.map((item) => item.savedAt ?? item.missedSince)),
      origin: typeof known.origin === 'string' ? known.origin : null,
      local: typeof known.local === 'boolean' ? known.local : null,
    };
  };

  const profileIds = async (directory) => names(directory, PROFILE_ID);

  const listProfiles = async (directory) => {
    const profiles = [];
    for (const id of await profileIds(directory)) profiles.push(await profileOf(path.join(directory, id), id));
    return profiles.sort((left, right) => right.changedAt - left.changedAt);
  };

  const isFull = async (userRoot, profile, name, bytes) => {
    let total = bytes;
    for (const id of new Set([profile, ...await profileIds(userRoot)])) {
      const directory = path.join(userRoot, id);
      const others = (await names(directory, ITEM_FILE)).filter((other) => id !== profile || other !== name);
      let size = 0;
      for (const other of others) size += (await fs.stat(path.join(directory, other))).size;
      if (id === profile && (others.length >= limits.profileItems || size + bytes > limits.profileBytes)) return true;
      total += size;
    }
    return total > limits.userBytes;
  };

  return {
    /** Newest first. */
    profiles: (userId) => serialize(userId, listProfiles),

    /** `order` is the highest number used in this profile. `missedSince`: the key changed then and is not copied since. */
    list: (userId, profile) => (PROFILE_ID.test(profile)
      ? serialize(userId, (directory) => listItems(path.join(directory, profile))) : Promise.resolve({ items: [], order: 0 })),

    /** `{ value, missedSince? }`, or null when the item is absent or damaged. */
    read: (userId, profile, key) => (PROFILE_ID.test(profile) && isKey(key)
      ? serialize(userId, async (userRoot) => {
        const directory = path.join(userRoot, profile);
        const { header, note } = await stateOf(directory, sha256(key));
        if (!header) return null;
        const content = await fs.readFile(path.join(directory, `${sha256(key)}.item`));
        const value = content.subarray(content.indexOf(10) + 1);
        if (header.key !== key || header.digest !== sha256(value)) return null;
        return { value: value.toString('utf8'), ...(note ? { missedSince: note.at } : {}) };
      }) : Promise.resolve(null)),

    /**
     * Replaces one item; the value `null` removes it, `missed` marks it as changed but not copied. `order` must exceed
     * that of every write to the key so far, otherwise the answer is `stale` with the number to exceed. `source` says
     * where the page is: its `origin`, and whether it is on this computer (`local`).
     */
    write: async (userId, profile, { key, value, missed = false, order }, source = {}) => {
      if (typeof profile !== 'string' || !PROFILE_ID.test(profile) || !isKey(key) || !isOrder(order)
        || (missed ? missed !== true : value !== null && typeof value !== 'string')) return { status: 'invalid' };
      const content = missed || value === null ? null : Buffer.from(value, 'utf8');
      if (content && content.length > limits.itemBytes) return { status: 'too-large' };
      return serialize(userId, async (userRoot) => {
        const directory = path.join(userRoot, profile);
        const stem = sha256(key);
        const [item, note] = [path.join(directory, `${stem}.item`), path.join(directory, `${stem}.note`)];
        const before = await stateOf(directory, stem);
        if (order <= before.order) return { status: 'stale', order: before.order };
        const ids = await profileIds(userRoot);
        const known = ids.includes(profile);
        if (!known && !missed && !content) return { status: 'saved' };
        if (content && await isFull(userRoot, profile, `${stem}.item`, content.length)) return { status: 'full' };
        const mayNote = Boolean(before.note) || (await names(directory, NOTE_FILE)).length < limits.profileItems;
        if (missed && !mayNote) return { status: 'full' };
        if (!known && ids.length >= limits.profiles) {
          for (const { id } of (await listProfiles(userRoot)).slice(limits.profiles - 1)) {
            await fs.rm(path.join(userRoot, id), { recursive: true, force: true });
          }
        }
        // The first file written decides; the second only tidies up.
        if (content) {
          const header = JSON.stringify({ key, digest: sha256(content), bytes: content.length, savedAt: now(), order });
          await writeFile(item, Buffer.concat([Buffer.from(`${header}\n`), content]));
          await fs.rm(note, { force: true });
        } else {
          const at = missed && before.note?.state === 'missed' ? before.note.at : now();
          if (mayNote) await writeFile(note, JSON.stringify({ key, state: missed ? 'missed' : 'removed', order, at }));
          if (!missed) await fs.rm(item, { force: true });
        }
        const origin = typeof source.origin === 'string' && source.origin.length <= MAX_ORIGIN_LENGTH ? source.origin : undefined;
        await writeFile(path.join(directory, PROFILE_FILE), JSON.stringify({ changedAt: now(), origin, local: source.local }));
        return { status: 'saved' };
      });
    },
  };
};
