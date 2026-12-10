import crypto from 'node:crypto';
import fs from 'node:fs/promises';
import path from 'node:path';
import { git, gitTokens, changeError, readGitObject } from './session-changes-git.js';

// The host's reader of a ledger's Git store (a mutation ledger under
// `harness/session-mutations/<key>/git`), by Git plumbing alone: the startup
// readers (bundle verification, lease and reboot recovery) and the QA
// diagnostic read what `devryan-ledger` left on disk without the JavaScript
// change store (`session-changes-store.js`). It answers what `openChangeStore`
// answers for the calls those readers make: `get`, `entries`, `list`,
// `records`, `exists`, `tree`, and the two writes they make while no ledger
// owner runs (bundle relocation and reboot recovery): `set` and `commit`.
//
// The store is a Git tree of JSON blobs, one per key (`<prefix>/<name>.json`);
// the ref (`refs/devryan/state`, or a lease's snapshot ref) names the tree
// itself. A list is a run of page blobs under its prefix, each a JSON array,
// in key order. Values are read through the persistent `cat-file` reader;
// listings through `ls-tree`; a commit through a private index
// (`read-tree`, `hash-object`, `update-index`, `write-tree`) and a
// compare-and-swap `update-ref`. Git's recursive listing order is the keys'
// byte order, which for valid keys (ASCII) is their code-unit order, so rows
// come out in the order the store gave.

/** The key a ledger stores a value under: SHA-256 hex. */
export const changeKey = (value) => crypto.createHash('sha256').update(value).digest('hex');

const STATE_REF = 'refs/devryan/state';
const OID = /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/;
const MAX_RECORD_BYTES = 512 * 1024;
const validKey = (key) => typeof key === 'string' && /^[a-zA-Z0-9/_-]+\.json$/.test(key)
  && !key.split('/').some((part) => !part || part === '..');
// One `ls-tree -l -z` row: `<mode> <type> <oid> <size>\t<path>`.
const parseRow = (row) => {
  const tab = row.indexOf('\t'), fields = row.slice(0, tab).trim().split(/\s+/);
  return { key: row.slice(tab + 1), oid: fields[2], size: Number(fields[3]) };
};

/**
 * Opens the store of the ledger rooted at `cwd` (Git directory `gitDir`) at
 * `ref`, as it is when opened. Errors are the store's: `invalid_change_record`
 * (409) for an invalid key or ref or a key that names a tree, 503 for a stored
 * row that is not a blob or is over 512 KiB, `change_record_too_large` (503)
 * for a value over 512 KiB; Git failures are the Git runner's.
 */
export async function openLedgerReader(cwd, gitDir, { ref = STATE_REF } = {}) {
  if (ref !== STATE_REF && !/^refs\/devryan\/leases\/[a-f0-9-]{36}$/.test(ref)) throw changeError('invalid_change_record');
  const args = ['--git-dir', gitDir];
  const run = (command, options) => git(cwd, [...args, ...command], options);
  const listRows = (command) => gitTokens(cwd, [...args, ...command]);
  const readObject = (name) => readGitObject(cwd, args, name);
  // `update-ref` replaces a loose ref atomically: read it without a process.
  // Absent (packed or not yet created) or unexpected content asks Git.
  const loose = await fs.readFile(path.resolve(cwd, gitDir, ...ref.split('/')), 'utf8').then((value) => value.trim(), (cause) => {
    if (['ENOENT', 'ENOTDIR'].includes(cause.code)) return null; throw cause;
  });
  let tree = (loose && OID.test(loose) ? loose : (await run(['for-each-ref', '--format=%(objectname)', ref])).toString().trim()) || null;
  // Staged writes (key → JSON text) and the JSON last read from the current
  // tree (null: absent): rewriting a value unchanged stages nothing.
  const pending = new Map(), baseline = new Map();

  const get = async (key) => {
    if (!validKey(key)) throw changeError('invalid_change_record');
    if (pending.has(key)) return JSON.parse(pending.get(key));
    const found = tree ? await readObject(`${tree}:${key}`) : null;
    if (!found) { baseline.set(key, null); return null; }
    if (found.type !== 'blob') throw changeError('invalid_change_record');
    const value = found.data.toString();
    baseline.set(key, value);
    return JSON.parse(value);
  };
  // Row values, read 256 at a time; every row is a blob of at most 512 KiB.
  const values = async function* (rows) {
    let batch = [];
    const flush = async () => {
      const found = await Promise.all(batch.map((row) => readObject(row.oid)));
      const result = batch.map((row, index) => {
        if (found[index]?.type !== 'blob') throw changeError('invalid_change_record', 503);
        return { key: row.key, oid: row.oid, value: JSON.parse(found[index].data.toString()) };
      });
      batch = [];
      return result;
    };
    for await (const row of rows) {
      if (!Number.isSafeInteger(row.size) || row.size < 0 || row.size > MAX_RECORD_BYTES) throw changeError('invalid_change_record', 503);
      batch.push(row);
      if (batch.length >= 256) yield* await flush();
    }
    if (batch.length) yield* await flush();
  };
  /** `{ key, oid, value }` under `prefix/` in key order, then staged writes under it (`{ key, value }`). */
  const entries = async function* (prefix) {
    if (tree) {
      const rows = async function* () {
        for await (const row of listRows(['--literal-pathspecs', 'ls-tree', '-r', '-l', '-z', tree, '--', `${prefix}/`])) {
          const parsed = parseRow(row);
          if (!pending.has(parsed.key)) yield parsed;
        }
      };
      yield* values(rows());
    }
    const start = `${prefix}/`;
    const staged = [...pending].filter(([key]) => key.startsWith(start)).sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0);
    for (const [key, data] of staged) yield { key, value: JSON.parse(data) };
  };
  /** The values of the list pages under `prefix/`, in order. */
  const list = async function* (prefix) {
    for await (const { value } of entries(prefix)) {
      if (!Array.isArray(value)) throw changeError('invalid_change_record');
      yield* value;
    }
  };
  /**
   * Every row of `snapshot` (the opened tree by default) as `{ key, oid, value }`,
   * staged writes ignored; `include(key)` chooses the rows to read. The listing
   * is drained before any value is read.
   */
  const records = async function* (snapshot = tree, { include } = {}) {
    if (!snapshot) return;
    const rows = [];
    for await (const row of listRows(['ls-tree', '-r', '-l', '-z', snapshot])) {
      const parsed = parseRow(row);
      if (!include || include(parsed.key)) rows.push(parsed);
    }
    for await (const row of values(rows)) {
      if (snapshot === tree && !pending.has(row.key)) baseline.set(row.key, JSON.stringify(row.value));
      yield row;
    }
  };
  const set = (key, value) => {
    if (!validKey(key)) throw changeError('invalid_change_record');
    const data = JSON.stringify(value);
    if (Buffer.byteLength(data) > MAX_RECORD_BYTES) throw changeError('change_record_too_large', 503);
    if (!pending.has(key) && baseline.has(key) && baseline.get(key) === data) return;
    pending.set(key, data);
  };
  // Builds the staged tree in a private index next to the Git directory, then
  // moves the ref from the opened tree to it (compare-and-swap: a ref moved
  // meanwhile fails the commit). A tree equal to the opened one moves nothing.
  const commit = async () => {
    if (!pending.size) return;
    const oidLength = tree?.length ?? ((await run(['rev-parse', '--show-object-format'])).toString().trim() === 'sha256' ? 64 : 40);
    const index = path.join(path.dirname(gitDir), `${crypto.randomUUID()}.metadata-index`), staged = `${index}.blobs`;
    const env = { GIT_INDEX_FILE: index };
    try {
      await run(['read-tree', ...(tree ? [tree] : ['--empty'])], { env });
      const updates = async function* () {
        const entries = [...pending];
        await fs.mkdir(staged, { recursive: true, mode: 0o700 });
        for (let start = 0; start < entries.length; start += 128) {
          const batch = entries.slice(start, start + 128), files = batch.map((_, offset) => path.join(staged, String(offset)));
          for (let at = 0; at < batch.length; at += 16) await Promise.all(batch.slice(at, at + 16)
            .map(([, data], offset) => fs.writeFile(files[at + offset], data, { mode: 0o600 })));
          const oids = (await run(['hash-object', '-w', '--no-filters', '--stdin-paths'], {
            input: `${files.map((file) => JSON.stringify(file)).join('\n')}\n`,
          })).toString().trim().split('\n');
          if (oids.length !== batch.length || !oids.every((oid) => oid.length === oidLength && OID.test(oid))) throw changeError('invalid_change_record', 503);
          for (const [offset, [key]] of batch.entries()) yield `100644 ${oids[offset]}\t${key}\0`;
        }
      };
      await run(['update-index', '-z', '--index-info'], { env, input: updates(), timeoutMs: 120_000 });
      const next = (await run(['write-tree'], { env })).toString().trim();
      if (next !== tree) await run(['update-ref', ref, next, tree ?? '0'.repeat(oidLength)]);
      tree = next;
      for (const [key, data] of pending) baseline.set(key, data);
      pending.clear();
    } finally {
      await fs.rm(staged, { recursive: true, force: true });
      await fs.rm(index, { force: true });
      await fs.rm(`${index}.lock`, { force: true });
    }
  };
  return { get, entries, list, records, set, commit, get tree() { return tree; }, get exists() { return tree !== null; } };
}
